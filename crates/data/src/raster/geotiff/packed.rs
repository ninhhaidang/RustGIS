//! Packed integer TIFF strips and tiles that tiff 0.11 cannot decode.

use std::io::{Read, Seek, SeekFrom};

use tiff::decoder::{ChunkType, Decoder, DecodingResult};
use tiff::tags::{ByteOrder, Tag};

use super::{Chunks, err, refuse_packed, samples};
use crate::Result;
use crate::raster::{decoded, lerc, lzw, mask};

pub(super) fn wide(bits: u16) -> bool {
    matches!(bits, 9..=15 | 17..=31)
}

pub(super) fn chunk<R: Read + Seek>(
    dec: &mut Decoder<R>,
    index: u32,
    table: &mut lerc::Table<'_>,
    bits: u16,
    limit: usize,
) -> Result<DecodingResult> {
    let compression = refuse_packed(dec, bits)?;
    let predictor = dec.find_tag_unsigned::<u16>(Tag::Predictor).map_err(err)?.unwrap_or(1);
    if predictor != 1 {
        return Err(err(format!("predictor {predictor} isn't supported for {bits}-bit samples")));
    }
    let order = dec.find_tag_unsigned::<u16>(Tag::FillOrder).map_err(err)?.unwrap_or(1);
    if !matches!(order, 1 | 2) {
        return Err(err(format!("invalid TIFF FillOrder {order}")));
    }
    let (w, h) = dec.dimensions().map_err(err)?;
    let planar = dec.find_tag_unsigned::<u16>(Tag::PlanarConfiguration).map_err(err)? == Some(2);
    let bands = samples(dec);
    let chunks = Chunks::new(dec, w, h, bands, planar);
    let too_large = || err("a packed strip or tile is too large to read");
    let plane = chunks.per_plane.max(1);
    if index / plane >= chunks.planes as u32 {
        return Err(err("no such packed strip or tile"));
    }
    let (_, _, cols, rows) = chunks.span(index % plane);
    let tiled = matches!(dec.get_chunk_type(), ChunkType::Tile);
    let stored_rows = if tiled { u64::from(chunks.ch) } else { rows };
    let row_samples = u64::from(chunks.cw) * chunks.samples as u64;
    let row_bytes = row_samples.saturating_mul(u64::from(bits)).div_ceil(8);
    let bounded = |n: u64| usize::try_from(n).ok().filter(|n| *n > 0 && *n <= limit).ok_or_else(too_large);
    let need = bounded(row_bytes.saturating_mul(stored_rows))?;
    let cols = cols * chunks.samples as u64;
    let bytes_per_sample = if bits < 16 { 2 } else { 4 };
    let len = bounded(cols.saturating_mul(rows).saturating_mul(bytes_per_sample))? / bytes_per_sample as usize;
    let (offset, count) = table.get(dec, tiled, index).map_err(|_| err("no such packed strip or tile"))?;
    if offset == 0 {
        return Err(err("a packed strip or tile has no data offset"));
    }
    let count = if compression == 1 && count == 0 { need as u64 } else { count };
    bounded(count)?;
    let reverse_bits = order == 2;
    let reverse_triplets = bits == 24 && dec.byte_order() == ByteOrder::BigEndian;
    let r = dec.inner();
    r.seek(SeekFrom::Start(offset)).map_err(err)?;
    let mut raw = payload(r.take(count), compression, count as usize, need)?;
    if reverse_bits {
        raw.iter_mut().for_each(|byte| *byte = byte.reverse_bits());
    }
    // GDAL/libtiff swaps 24-bit words for big-endian files. Other packed widths here are
    // bit streams, most significant bit first, independent of the IFD's byte order.
    if reverse_triplets {
        let (words, _) = raw.as_chunks_mut::<3>();
        for word in words {
            word.reverse();
        }
    }
    let lines = raw.chunks_exact(row_bytes as usize).take(rows as usize);
    if bits < 16 {
        let mut out = reserve(len)?;
        for line in lines {
            crate::progress::check()?;
            out.extend(words(line, bits).take(cols as usize).map(|v| v as u16));
        }
        Ok(DecodingResult::U16(out))
    } else {
        let mut out = reserve(len)?;
        for line in lines {
            crate::progress::check()?;
            out.extend(words(line, bits).take(cols as usize));
        }
        Ok(DecodingResult::U32(out))
    }
}

fn reserve<T>(len: usize) -> Result<Vec<T>> {
    let mut out = Vec::new();
    out.try_reserve_exact(len).map_err(|_| err("not enough memory for a packed strip or tile"))?;
    Ok(out)
}

fn payload(input: impl Read, compression: u16, count: usize, need: usize) -> Result<Vec<u8>> {
    let what = "GeoTIFF: packed strip or tile";
    let out = match compression {
        8 | 32946 => decoded::read(flate2::read::ZlibDecoder::new(input), need, what)?,
        50000 => decoded::read(ruzstd::decoding::StreamingDecoder::new(input).map_err(err)?, need, what)?,
        1 | 5 | 32773 => {
            let encoded = decoded::read(input, count, what)?;
            if encoded.len() != count {
                return Err(err("a packed strip or tile is cut short"));
            }
            match compression {
                1 => encoded,
                5 => lzw::decode(&encoded, need + 1),
                // PackBits, the only remaining compression in this arm.
                _ => mask::packbits(&encoded, need + 1),
            }
        }
        _ => return Err(err(format!("compression {compression} isn't supported for packed integer samples"))),
    };
    if out.len() != need {
        return Err(err(format!("a packed strip or tile has {} decoded bytes, expected {need}", out.len())));
    }
    Ok(out)
}

/// A row starts on a byte. The caller stops at the last sample, before any padding bits.
fn words(line: &[u8], bits: u16) -> impl Iterator<Item = u32> + '_ {
    let (mut bytes, mut held, mut available) = (line.iter(), 0u64, 0u16);
    let mask = (1u64 << bits) - 1;
    std::iter::from_fn(move || {
        while available < bits {
            held = (held << 8) | u64::from(*bytes.next()?);
            available += 8;
        }
        available -= bits;
        Some(((held >> available) & mask) as u32)
    })
}
