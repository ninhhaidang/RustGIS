//! A PNG written a row at a time (ISO/IEC 15948), for a picture whose file is held to a limit
//! ([`crate::capped::Limit`]): it goes into the file as it is compressed, so neither a second copy
//! of its pixels nor its compressed stream is held beside it.

use std::io::{Error, ErrorKind, Write};

use flate2::write::ZlibEncoder;
use flate2::{Compression, Crc};

use crate::capped::{Limit, write_pieces};

/// The bytes of a pixel: red, green, blue and alpha, 8 bits each.
const PIXEL: usize = 4;
const MAX_CHUNK_LEN: usize = 0x7fff_ffff;

/// Writes an 8-bit RGBA picture of `width` × `height` pixels to `out` as a PNG. `row` is asked
/// for each row in turn from the top, and fills it with its pixels' red, green, blue and alpha,
/// the colours not multiplied by the alpha. It stops at the first write `out` refuses, and
/// between rows on Cancel.
pub fn write_rgba<W: Write + ?Sized>(out: &mut W, width: u32, height: u32, mut row: impl FnMut(&mut [u8])) -> std::io::Result<()> {
    let bytes = usize::try_from(width)
        .ok()
        .and_then(|w| w.checked_mul(PIXEL))
        .filter(|bytes| *bytes > 0 && *bytes < usize::MAX && height > 0)
        .ok_or_else(|| Error::from(ErrorKind::InvalidInput))?;
    out.write_all(b"\x89PNG\r\n\x1a\n")?;
    let mut header = Vec::with_capacity(13);
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    // 8 bits a channel, colour with alpha, then the one compression, filter and no interlacing.
    header.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(out, b"IHDR", &header)?;
    // The rows make one zlib stream, cut into data chunks as it comes out.
    let mut data = ZlibEncoder::new(ImageData(&mut *out), Compression::default());
    // This row and the one above it (zero above the first), and the smallest filtered form of the
    // row so far beside the one being tried, each behind its filter's number.
    let (mut line, mut above) = (vec![0; bytes], vec![0; bytes]);
    let (mut best, mut tried) = (vec![0; bytes + 1], vec![0; bytes + 1]);
    for _ in 0..height {
        crate::progress::check().map_err(|e| Error::other(e.to_string()))?;
        row(&mut line);
        filter(&line, &above, &mut best, &mut tried, &[0, 1, 2, 3, 4], false);
        data.write_all(&best)?;
        std::mem::swap(&mut line, &mut above);
    }
    data.finish()?;
    chunk(out, b"IEND", &[])
}

/// Writes the same PNG bytes as the default `png` encoder used by tiny-skia, asking for one row
/// at a time and allocating each row and the compressed output fallibly. Unlike [`write_rgba`],
/// this buffers the compressed image so it can write the IDAT chunks that encoder writes,
/// and does not stop for Cancel, as that encoder does not.
pub fn write_rgba_compatible<W: Write + ?Sized>(
    out: &mut W,
    width: u32,
    height: u32,
    mut row: impl FnMut(&mut [u8]),
) -> std::io::Result<()> {
    write_rgba_compatible_with_chunk_len(out, width, height, &mut row, MAX_CHUNK_LEN)
}

fn write_rgba_compatible_with_chunk_len<W: Write + ?Sized>(
    out: &mut W,
    width: u32,
    height: u32,
    row: &mut impl FnMut(&mut [u8]),
    chunk_len: usize,
) -> std::io::Result<()> {
    let bytes = usize::try_from(width)
        .ok()
        .and_then(|w| w.checked_mul(PIXEL))
        .filter(|bytes| *bytes > 0 && height > 0)
        .ok_or_else(|| Error::from(ErrorKind::InvalidInput))?;
    out.write_all(b"\x89PNG\r\n\x1a\n")?;
    let mut header = [0; 13];
    header[..4].copy_from_slice(&width.to_be_bytes());
    header[4..8].copy_from_slice(&height.to_be_bytes());
    header[8..].copy_from_slice(&[8, 6, 0, 0, 0]);
    chunk(out, b"IHDR", &header)?;

    let (mut line, mut above) = (zeroed(bytes)?, zeroed(bytes)?);
    let (mut best, mut tried) = (zeroed(bytes)?, zeroed(bytes)?);
    let compressed_limit = Limit::none();
    let mut data = ZlibEncoder::new(compressed_limit.buffer(), Compression::default());
    for _ in 0..height {
        row(&mut line);
        let kind = filter(&line, &above, &mut best, &mut tried, &[2, 1, 3, 4], true);
        data.write_all(&[kind])?;
        data.write_all(&best)?;
        std::mem::swap(&mut line, &mut above);
    }
    let compressed = data.finish()?.into_inner();
    image_data_chunks(out, &compressed, chunk_len)?;
    chunk(out, b"IEND", &[])
}

/// Writes `data` in PNG image-data chunks no longer than `most`.
fn image_data_chunks<W: Write + ?Sized>(out: &mut W, data: &[u8], most: usize) -> std::io::Result<()> {
    if most == 0 || most > MAX_CHUNK_LEN {
        return Err(Error::from(ErrorKind::InvalidInput));
    }
    for data in data.chunks(most) {
        chunk(out, b"IDAT", data)?;
    }
    Ok(())
}

#[cfg(test)]
thread_local! {
    /// Test hook: [`zeroed`] fails for this length, as when memory runs out.
    static FAIL_LEN: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// A zeroed byte buffer whose allocation reports OOM instead of aborting.
fn zeroed(len: usize) -> std::io::Result<Vec<u8>> {
    #[cfg(test)]
    if FAIL_LEN.get() == Some(len) {
        return Err(Error::from(ErrorKind::OutOfMemory));
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| Error::from(ErrorKind::OutOfMemory))?;
    bytes.resize(len, 0);
    Ok(bytes)
}

/// A chunk: its length, its four-letter kind, `data`, and the CRC-32 of the kind and the data.
fn chunk<W: Write + ?Sized>(out: &mut W, kind: &[u8; 4], data: &[u8]) -> std::io::Result<()> {
    if data.len() > MAX_CHUNK_LEN {
        return Err(Error::from(ErrorKind::InvalidInput));
    }
    let length = data.len() as u32;
    out.write_all(&length.to_be_bytes())?;
    out.write_all(kind)?;
    write_pieces(out, data)?;
    let mut crc = Crc::new();
    crc.update(kind);
    crc.update(data);
    out.write_all(&crc.sum().to_be_bytes())
}

/// Writes what it is given to a PNG as image data chunks.
struct ImageData<'a, W: Write + ?Sized>(&'a mut W);

impl<W: Write + ?Sized> Write for ImageData<'_, W> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if !data.is_empty() {
            chunk(self.0, b"IDAT", data)?;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

/// Leaves in `best`, after any prefix it already has, the filtered form of `line` (under `above`)
/// that is likely to compress smallest: the one whose bytes, taken as signed, sum to the least,
/// as the PNG specification suggests. `tried` is room for the others. Returns the filter number.
fn filter(line: &[u8], above: &[u8], best: &mut Vec<u8>, tried: &mut Vec<u8>, kinds: &[u8], later_ties: bool) -> u8 {
    let mut least = u64::MAX;
    let mut chosen = 0;
    let prefix = tried.len().saturating_sub(line.len());
    for &kind in kinds {
        let Some(filtered) = tried.get_mut(prefix..) else { continue };
        match kind {
            0 => predicted(line, above, filtered, |_, _, _| 0),
            1 => predicted(line, above, filtered, |left, _, _| left),
            2 => predicted(line, above, filtered, |_, up, _| up),
            // The mean of the two, rounded down, without their sum.
            3 => predicted(line, above, filtered, |left, up, _| (left & up) + ((left ^ up) >> 1)),
            _ => predicted(line, above, filtered, paeth),
        }
        // In pieces whose sums fit 32 bits, which add faster.
        let sum =
            filtered.chunks(1 << 16).map(|piece| u64::from(piece.iter().map(|b| u32::from((*b).min(b.wrapping_neg()))).sum::<u32>())).sum();
        if sum < least || later_ties && sum == least {
            least = sum;
            chosen = kind;
            std::mem::swap(best, tried);
            if later_ties && sum == 0 {
                break;
            }
        }
    }
    if let Some(number) = best.get_mut(..prefix).and_then(|p| p.first_mut()) {
        *number = chosen;
    }
    chosen
}

/// Writes to `out` each byte of `line` less what `predict` makes of the bytes a pixel to its left,
/// above it, and above that left one; zero for those off the picture's left.
#[inline]
fn predicted(line: &[u8], above: &[u8], out: &mut [u8], predict: impl Fn(u8, u8, u8) -> u8) {
    for ((to, byte), up) in out.iter_mut().zip(line).zip(above).take(PIXEL) {
        *to = byte.wrapping_sub(predict(0, *up, 0));
    }
    let rest = out.iter_mut().skip(PIXEL);
    let right = line.get(PIXEL..).unwrap_or_default().iter().zip(line);
    let upper = above.get(PIXEL..).unwrap_or_default().iter().zip(above);
    for (to, ((byte, left), (up, corner))) in rest.zip(right.zip(upper)) {
        *to = byte.wrapping_sub(predict(*left, *up, *corner));
    }
}

/// The Paeth predictor (the PNG specification's): of the bytes left, above and above-left, the one
/// nearest `left + up - corner`, ties going to the left one and then the one above.
fn paeth(left: u8, up: u8, corner: u8) -> u8 {
    let (a, b) = (i16::from(up) - i16::from(corner), i16::from(left) - i16::from(corner));
    let (to_left, to_up, to_corner) = (a.abs(), b.abs(), (a + b).abs());
    if to_left <= to_up && to_left <= to_corner {
        left
    } else if to_up <= to_corner {
        up
    } else {
        corner
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capped::Limit;

    #[test]
    fn an_impossible_row_buffer_reports_out_of_memory() {
        let error = zeroed(usize::MAX).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::OutOfMemory);
    }

    /// The compatible writer's row buffers are reserved without aborting: one that can't be
    /// allocated ends the PNG with an error.
    #[test]
    fn a_compatible_png_whose_row_buffer_cannot_be_allocated_is_an_error() {
        FAIL_LEN.set(Some(7 * PIXEL));
        let mut out = Vec::new();
        let result = write_rgba_compatible(&mut out, 7, 3, |line| line.fill(9));
        FAIL_LEN.set(None);
        assert_eq!(result.map_err(|e| e.kind()), Err(ErrorKind::OutOfMemory));
        let mut out = Vec::new();
        assert!(write_rgba_compatible(&mut out, 7, 3, |line| line.fill(9)).is_ok());
    }

    /// A PNG's chunks after its signature, each checked against its CRC, through IEND.
    fn chunks_of(png: &[u8]) -> Vec<([u8; 4], Vec<u8>)> {
        assert_eq!(png.get(..8), Some(&b"\x89PNG\r\n\x1a\n"[..]));
        let (mut rest, mut chunks) = (&png[8..], Vec::new());
        loop {
            let length = u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
            let (kind, data) = (<[u8; 4]>::try_from(&rest[4..8]).unwrap(), &rest[8..8 + length]);
            let mut crc = Crc::new();
            crc.update(&kind);
            crc.update(data);
            assert_eq!(rest[8 + length..12 + length], crc.sum().to_be_bytes(), "CRC of {kind:?}");
            chunks.push((kind, data.to_vec()));
            rest = &rest[12 + length..];
            if &kind == b"IEND" {
                assert!(rest.is_empty(), "bytes after IEND");
                return chunks;
            }
        }
    }

    /// Split image data is the unsplit stream cut in order into chunks no longer than the limit,
    /// with valid CRCs, including when the limit divides the stream exactly.
    #[test]
    fn a_compatible_png_splits_large_image_data_chunks() {
        let fill = |line: &mut [u8]| line.iter_mut().enumerate().for_each(|(i, b)| *b = (i * 7 % 251) as u8);
        let mut whole = Vec::new();
        write_rgba_compatible(&mut whole, 20, 10, fill).unwrap();
        let whole = chunks_of(&whole);
        let stream: Vec<u8> = whole.iter().filter(|(k, _)| k == b"IDAT").flat_map(|(_, d)| d.clone()).collect();
        assert_eq!(whole.iter().filter(|(k, _)| k == b"IDAT").count(), 1);
        let exact = (2..stream.len()).find(|&n| stream.len().is_multiple_of(n) && stream.len() / n > 1).unwrap();
        for most in [7, exact] {
            let mut out = Vec::new();
            write_rgba_compatible_with_chunk_len(&mut out, 20, 10, &mut { fill }, most).unwrap();
            let chunks = chunks_of(&out);
            let data: Vec<&Vec<u8>> = chunks.iter().filter(|(k, _)| k == b"IDAT").map(|(_, d)| d).collect();
            assert_eq!(data.len(), stream.len().div_ceil(most), "chunk limit {most}");
            assert!(data.iter().all(|d| !d.is_empty() && d.len() <= most), "chunk limit {most}");
            assert_eq!(data.into_iter().flatten().copied().collect::<Vec<u8>>(), stream, "chunk limit {most}");
            let kinds = |c: &[([u8; 4], Vec<u8>)]| c.iter().map(|(k, _)| *k).filter(|k| k != b"IDAT").collect::<Vec<_>>();
            assert_eq!(kinds(&chunks), kinds(&whole));
        }
    }

    /// A picture past its limit is refused as its file passes it, the rows after that never asked
    /// for.
    #[test]
    fn a_png_past_its_limit_stops_asking_for_rows() {
        // Noise, which hardly compresses: 4,000 bytes a row.
        let mut state = 7u32;
        let mut asked = 0;
        let limit = Limit::new(40_000);
        let made = limit.file(|out| {
            write_rgba(out, 1000, 1000, |line| {
                asked += 1;
                line.fill_with(|| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (state >> 24) as u8
                });
            })?;
            Ok(())
        });
        assert!(made.is_err() && limit.passed());
        // The compressor hands on what it makes every few tens of rows.
        assert!(asked < 100, "{asked} rows asked for");
    }
}
