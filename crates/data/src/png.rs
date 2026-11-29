//! A PNG written a row at a time (ISO/IEC 15948), for a picture whose file is held to a limit
//! ([`crate::capped::Limit`]): it goes into the file as it is compressed, so neither a second copy
//! of its pixels nor its compressed stream is held beside it.

use std::io::{Error, ErrorKind, Write};

use flate2::write::ZlibEncoder;
use flate2::{Compression, Crc};

use crate::capped::write_pieces;

/// The bytes of a pixel: red, green, blue and alpha, 8 bits each.
const PIXEL: usize = 4;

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
        filter(&line, &above, &mut best, &mut tried);
        data.write_all(&best)?;
        std::mem::swap(&mut line, &mut above);
    }
    data.finish()?;
    chunk(out, b"IEND", &[])
}

/// A chunk: its length, its four-letter kind, `data`, and the CRC-32 of the kind and the data.
fn chunk<W: Write + ?Sized>(out: &mut W, kind: &[u8; 4], data: &[u8]) -> std::io::Result<()> {
    let length = u32::try_from(data.len()).map_err(|_| Error::from(ErrorKind::InvalidInput))?;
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

/// Leaves in `best`, behind its filter's number, the filtered form of `line` (under `above`) that
/// is likely to compress smallest: the one whose bytes, taken as signed, sum to the least, as the
/// PNG specification suggests. `tried` is room for the others.
fn filter(line: &[u8], above: &[u8], best: &mut Vec<u8>, tried: &mut Vec<u8>) {
    let mut least = u64::MAX;
    for kind in 0..5 {
        if let Some((number, filtered)) = tried.split_first_mut() {
            *number = kind;
            match kind {
                0 => predicted(line, above, filtered, |_, _, _| 0),
                1 => predicted(line, above, filtered, |left, _, _| left),
                2 => predicted(line, above, filtered, |_, up, _| up),
                // The mean of the two, rounded down, without their sum.
                3 => predicted(line, above, filtered, |left, up, _| (left & up) + ((left ^ up) >> 1)),
                _ => predicted(line, above, filtered, paeth),
            }
            // In pieces whose sums fit 32 bits, which add faster.
            let sum = filtered
                .chunks(1 << 16)
                .map(|piece| u64::from(piece.iter().map(|b| u32::from((*b).min(b.wrapping_neg()))).sum::<u32>()))
                .sum();
            if sum < least {
                least = sum;
                std::mem::swap(best, tried);
            }
        }
    }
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
