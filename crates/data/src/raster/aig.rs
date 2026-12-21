//! Arc/Info binary grids ("ESRI GRID", a folder of `.adf` files), integer cells, read natively on the
//! desktop (#4633, piece 1).
//!
//! The layout is the one GDAL's AIG driver reads (`frmts/aigrid`, MIT licensed: `aigopen.c` and
//! `gridlib.c`, which describe each file and block type); no code was copied from it, and the
//! CCITT decoder GDAL carries for type 0xFF is not followed here. All numbers are big-endian.
//!
//! - `hdr.adf` (308 bytes): `GRID1…`; the cell type (1 integer, 2 floating point) at byte 16; at 20 a
//!   flag that is 0 when the blocks are compressed; the cell size (two `f64`) at 256 and 264; the blocks
//!   per tile row and column at 288 and 292; the block width and height at 296 and 304.
//! - `dblbnd.adf`: four `f64`, the lower-left and upper-right corners.
//! - A grid is cut into tiles of `blocks per row × block width` by `blocks per column × block height` cells,
//!   one pair of files for each: `w001001.adf` and its block index `w001001x.adf` for the tile in the first
//!   row and column, `w001000` for the second row, `z001001` for the third (`w{column}001`, `w{column}000`,
//!   `z{column}{row - 1}`, the numbers in three digits from 1).
//! - A block index starts with the bytes `00 00 27 0A FF FF`, holds its length in 16-bit words at byte 24, and
//!   from byte 100 an (offset, size) pair of words for each block, numbered along the tile's rows.
//! - A block in the data file is its size in words, then a type byte, the length of its minimum (0–4) and the
//!   minimum, then its cells as the type says: constant (0x00), raw at 1, 4, 8, 16 or 32 bits (0x01, 0x04, 0x08,
//!   0x10, 0x20), or runs (0xDF, 0xD7, 0xCF, 0xE0, 0xF0, 0xF8/0xFC), each cell added to the minimum. A grid whose
//!   header says its blocks aren't compressed holds raw 32-bit cells with no type byte. An empty block (size 0) and
//!   the no-data runs are no data (-2147483647).
//!
//! Not read yet, and refused rather than read wrongly: CCITT blocks (0xFF), floating-point grids, a grid with
//! a tile file missing, one whose bounds aren't longitude/latitude (`prj.adf` isn't read), and one past
//! [`max_samples`].

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use super::{ColorHint, Crs, GeoTransform, Raster, max_samples};
use crate::loss::{LossCode, Note};
use crate::{DataError, Result};

/// What a no-data cell holds in the file: GDAL's aigrid driver calls it `ESRI_GRID_NO_DATA`.
const NODATA: i32 = -2_147_483_647;
/// [`NODATA`] as the grid holds it: an `f32` has no -2147483647, so it is the nearest, -2147483648. The raster
/// declares this one, so the cells and the declared no-data are the same number.
const NODATA_F32: f32 = NODATA as f32;
/// The size of `hdr.adf`.
const HDR_LEN: usize = 308;
/// The most cells one block may hold (a block is 256 × 4 in practice).
const MAX_BLOCK_CELLS: usize = 1 << 20;
/// The most tile columns a grid may have (three digits in `w001001.adf`..`w999001.adf`).
const MAX_TILES_X: usize = 999;
/// The most tile rows a grid may have (`w…001`, `w…000`, then `z…001`..`z…999`).
const MAX_TILES_Y: usize = 1_001;
/// The most tile files one grid may have (GDAL's limit too: their names hold three digits).
const MAX_TILES: usize = 1_000_000;
/// The largest block a file can give: 65,535 words.
const MAX_BLOCK_BYTES: u64 = 65_535 * 2;
/// The largest block index read (8 bytes a block).
#[cfg(not(target_arch = "wasm32"))]
const MAX_INDEX_BYTES: u64 = 64 << 20;
/// The first bytes of a block index.
const INDEX_MAGIC: [u8; 6] = [0, 0, 0x27, 0x0A, 0xFF, 0xFF];
/// How far past ±180° and ±90° bounds may lie and still be longitude/latitude (rounding in the file).
const EDGE: f64 = 1e-6;
/// How many cells the blocks read may hold for each cell of the grid, over a floor of [`DECODE_FLOOR`]: a block is
/// decoded whole, and a header may make blocks of a megacell for one cell of the grid.
const DECODE_FACTOR: usize = 64;
/// The cells of blocks a grid may decode whatever its size (a few hundred milliseconds of work).
const DECODE_FLOOR: usize = 1 << 26;

/// What a tile's data file can be read from.
pub trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

/// One tile's two files.
pub struct Tile {
    /// The block index (`w001001x.adf`), whole.
    pub index: Vec<u8>,
    /// The blocks (`w001001.adf`).
    pub data: Box<dyn ReadSeek>,
}

fn bad(m: impl std::fmt::Display) -> DataError {
    DataError::Format(format!("Arc/Info grid: {m}"))
}

fn be_i32(b: &[u8], at: usize) -> Option<i32> {
    Some(i32::from_be_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn be_f64(b: &[u8], at: usize) -> Option<f64> {
    Some(f64::from_be_bytes(b.get(at..at.checked_add(8)?)?.try_into().ok()?))
}

/// A header's block shape and cell size.
struct Header {
    compressed: bool,
    blocks_x: usize,
    blocks_y: usize,
    block_w: usize,
    block_h: usize,
    cell_x: f64,
    cell_y: f64,
}

fn parse_header(hdr: &[u8]) -> Result<Header> {
    if hdr.len() < HDR_LEN {
        return Err(bad(format!("hdr.adf is {} bytes, not its {HDR_LEN}", hdr.len())));
    }
    if !hdr.starts_with(b"GRID1") {
        return Err(bad("hdr.adf doesn't start with GRID1"));
    }
    match be_i32(hdr, 16) {
        Some(1) => {}
        Some(2) => {
            return Err(bad("floating-point grids aren't read yet; convert it to GeoTIFF (gdal_translate) and add that"));
        }
        _ => return Err(bad("hdr.adf gives a cell type that isn't integer or floating point")),
    }
    let size = |at: usize| be_i32(hdr, at).and_then(|v| usize::try_from(v).ok()).filter(|v| *v > 0);
    let unusable = || bad("the cell size, block size or bounds in its header are not usable");
    let (blocks_x, blocks_y, block_w, block_h) = (size(288), size(292), size(296), size(304));
    let (Some(blocks_x), Some(blocks_y), Some(block_w), Some(block_h)) = (blocks_x, blocks_y, block_w, block_h) else {
        return Err(unusable());
    };
    let (cell_x, cell_y) = (be_f64(hdr, 256).unwrap_or(f64::NAN), be_f64(hdr, 264).unwrap_or(f64::NAN));
    let cells_ok = |c: f64| c.is_finite() && c > 0.0;
    if !cells_ok(cell_x) || !cells_ok(cell_y) || block_w.checked_mul(block_h).is_none_or(|n| n > MAX_BLOCK_CELLS) {
        return Err(unusable());
    }
    // A tile's cells must be countable too.
    if blocks_x.checked_mul(block_w).is_none() || blocks_y.checked_mul(block_h).is_none() || blocks_x.checked_mul(blocks_y).is_none() {
        return Err(unusable());
    }
    Ok(Header { compressed: be_i32(hdr, 20) == Some(0), blocks_x, blocks_y, block_w, block_h, cell_x, cell_y })
}

/// The base name of the files of the tile in column `i`, row `j` (from 0): `w001001`, `w001000`, `z001001`.
fn tile_stem(i: usize, j: usize) -> String {
    match j {
        0 => format!("w{:03}001", i + 1),
        1 => format!("w{:03}000", i + 1),
        _ => format!("z{:03}{:03}", i + 1, j - 1),
    }
}

/// A block index's entries (8 bytes a block, from byte 100) once its magic and length are checked: the bytes
/// are kept as they are and read by [`entry`], so the index costs its own size and no more.
fn index_entries<'a>(index: &'a [u8], file: &str) -> Result<&'a [u8]> {
    if !index.starts_with(&INDEX_MAGIC) {
        return Err(bad(format!("{file} isn't a block index (its first bytes are wrong)")));
    }
    let words = be_i32(index, 24).and_then(|w| u64::try_from(w).ok());
    let declared = words
        .and_then(|w| w.checked_mul(2))
        .filter(|n| *n >= 100)
        .ok_or_else(|| bad(format!("{file} gives a length that isn't a block index's")))?;
    if declared > index.len() as u64 {
        return Err(bad(format!("{file} is {} bytes, but says it holds {declared}", index.len())));
    }
    Ok(index.get(100..usize::try_from(declared).unwrap_or(0)).unwrap_or_default())
}

/// Block `id`'s (offset, size) in bytes, from [`index_entries`]; `None` past the last block.
fn entry(entries: &[u8], id: usize) -> Option<(u64, u64)> {
    let e = entries.get(id.checked_mul(8)?..)?.get(..8)?;
    let word = |at: usize| e.get(at..at + 4).and_then(|b| <[u8; 4]>::try_from(b).ok()).map_or(0, u32::from_be_bytes);
    Some((u64::from(word(0)) * 2, u64::from(word(4)) * 2))
}

/// Why a block isn't read.
enum Refused {
    Corrupt(&'static str),
    Type(u8),
}

const EARLY: Refused = Refused::Corrupt("it ends early");
const LONG: Refused = Refused::Corrupt("a run is longer than the block");
const NO_RUN: Refused = Refused::Corrupt("it holds a run of no cells");

fn be32(b: &[u8]) -> i32 {
    <[u8; 4]>::try_from(b).map_or(0, i32::from_be_bytes)
}

fn be16(b: &[u8]) -> i32 {
    <[u8; 2]>::try_from(b).map_or(0, |v| i32::from(u16::from_be_bytes(v)))
}

/// A block's minimum from its 0–4 bytes: signed, however many there are.
fn minimum(bytes: &[u8]) -> i32 {
    let value = bytes.iter().fold(0u32, |v, b| (v << 8) | u32::from(*b));
    match bytes.len() {
        0 => 0,
        4 => value as i32,
        n if bytes.first().is_some_and(|b| *b >= 0x80) => (i64::from(value) - (1i64 << (8 * n))) as i32,
        _ => value as i32,
    }
}

/// Fills `out` (a block's cells) from a block's bytes after its size word.
fn decode(payload: &[u8], compressed: bool, out: &mut [i32]) -> std::result::Result<(), Refused> {
    let cells = out.len();
    let short = Refused::Corrupt("it is shorter than its cells");
    if !compressed {
        let body = payload.get(..cells * 4).ok_or(short)?;
        for (o, c) in out.iter_mut().zip(body.as_chunks::<4>().0) {
            *o = be32(c);
        }
        return Ok(());
    }
    let (&magic, rest) = payload.split_first().ok_or(EARLY)?;
    let (&min_len, rest) = rest.split_first().ok_or(EARLY)?;
    if min_len > 4 {
        return Err(Refused::Corrupt("its minimum is longer than 4 bytes"));
    }
    let (min_bytes, body) = rest.split_at_checked(usize::from(min_len)).ok_or(EARLY)?;
    let min = minimum(min_bytes);
    match magic {
        0x00 => out.fill(min),
        0x01 => {
            let body = body.get(..cells.div_ceil(8)).ok_or(short)?;
            for (i, o) in out.iter_mut().enumerate() {
                let bit = body.get(i >> 3).is_some_and(|b| b & (0x80 >> (i & 7)) != 0);
                *o = min.wrapping_add(i32::from(bit));
            }
        }
        0x04 => {
            let body = body.get(..cells.div_ceil(2)).ok_or(short)?;
            for (i, o) in out.iter_mut().enumerate() {
                let byte = body.get(i >> 1).copied().unwrap_or(0);
                *o = min.wrapping_add(i32::from(if i % 2 == 0 { byte >> 4 } else { byte & 0xF }));
            }
        }
        0x08 => {
            let body = body.get(..cells).ok_or(short)?;
            for (o, b) in out.iter_mut().zip(body) {
                *o = min.wrapping_add(i32::from(*b));
            }
        }
        0x10 => {
            let body = body.get(..cells * 2).ok_or(short)?;
            for (o, c) in out.iter_mut().zip(body.as_chunks::<2>().0) {
                *o = min.wrapping_add(be16(c));
            }
        }
        0x20 => {
            let body = body.get(..cells * 4).ok_or(short)?;
            for (o, c) in out.iter_mut().zip(body.as_chunks::<4>().0) {
                *o = min.wrapping_add(be32(c));
            }
        }
        0xDF | 0xD7 | 0xCF | 0xE0 | 0xF0 | 0xF8 | 0xFC => runs(magic, min, body, out)?,
        other => return Err(Refused::Type(other)),
    }
    Ok(())
}

/// The run-length types: a marker byte, then what the type puts after it.
fn runs(magic: u8, min: i32, body: &[u8], out: &mut [i32]) -> std::result::Result<(), Refused> {
    let cells = out.len();
    let (mut at, mut filled) = (0usize, 0usize);
    while filled < cells {
        let marker = usize::from(*body.get(at).ok_or(EARLY)?);
        at += 1;
        let (count, value) = match magic {
            // A repeated value of 4, 2 or 1 bytes.
            0xE0 | 0xF0 | 0xF8 | 0xFC => {
                let width = match magic {
                    0xE0 => 4,
                    0xF0 => 2,
                    _ => 1,
                };
                let v = body.get(at..at + width).ok_or(EARLY)?;
                at += width;
                let raw = match width {
                    4 => be32(v),
                    2 => be16(v),
                    _ => i32::from(v.first().copied().unwrap_or(0)),
                };
                (marker, Some(min.wrapping_add(raw)))
            }
            _ if marker > 128 => (256 - marker, Some(NODATA)),
            _ if marker == 128 => return Err(Refused::Corrupt("it holds a run marker that isn't one")),
            // Below 128: repeats of the minimum (0xDF), or that many literal 8-bit (0xD7) or 16-bit (0xCF) cells.
            0xDF => (marker, Some(min)),
            _ => (marker, None),
        };
        // A run of no cells takes input and gives no cells, so the cells decoded wouldn't bound the work a block asks (index
        // entries may share a payload): refused. (GDAL's loop over such a run does nothing; a writer never makes one.)
        if count == 0 {
            return Err(NO_RUN);
        }
        let span = out.get_mut(filled..filled + count).ok_or(LONG)?;
        match value {
            Some(v) => span.fill(v),
            None => {
                let width = if magic == 0xD7 { 1 } else { 2 };
                let lits = body.get(at..at + count * width).ok_or(EARLY)?;
                at += count * width;
                for (o, c) in span.iter_mut().zip(lits.chunks_exact(width)) {
                    *o = min.wrapping_add(if width == 1 { i32::from(c.first().copied().unwrap_or(0)) } else { be16(c) });
                }
            }
        }
        filled += count;
    }
    Ok(())
}

/// The blocks of the tile in column `ti`, row `tj` that hold some of the grid's cells (`w` × `ht`): across and down.
fn needed_blocks(h: &Header, w: usize, ht: usize, ti: usize, tj: usize) -> (usize, usize) {
    let across = w.saturating_sub(ti.saturating_mul(h.blocks_x * h.block_w)).div_ceil(h.block_w).min(h.blocks_x);
    let down = ht.saturating_sub(tj.saturating_mul(h.blocks_y * h.block_h)).div_ceil(h.block_h).min(h.blocks_y);
    (across, down)
}

/// Reads the grid whose `hdr.adf` and `dblbnd.adf` are `hdr` and `bounds`, naming it `name`. `tiles` gives a
/// tile's files by its column and row (from 0), `None` for a tile whose files aren't there.
///
/// Cancel is looked at between blocks, which are at most a megacell. One thread: decoding a block takes a few
/// nanoseconds a cell, less than the file takes to read. Memory: the grid at 4 bytes a cell (no second copy),
/// a tile's block index as its file holds it (8 bytes a block, at most 64 MiB, read by entry), and one block.
pub fn read(name: &str, hdr: &[u8], bounds: &[u8], tiles: &mut dyn FnMut(usize, usize) -> Result<Option<Tile>>) -> Result<Raster> {
    read_limited(name, hdr, bounds, tiles, max_samples())
}

/// [`read`], holding at most `max` cells.
fn read_limited(
    name: &str,
    hdr: &[u8],
    bounds: &[u8],
    tiles: &mut dyn FnMut(usize, usize) -> Result<Option<Tile>>,
    max: usize,
) -> Result<Raster> {
    let h = parse_header(hdr)?;
    let corner = |at: usize| be_f64(bounds, at).filter(|v| v.is_finite());
    let (Some(llx), Some(lly), Some(urx), Some(ury)) = (corner(0), corner(8), corner(16), corner(24)) else {
        return Err(bad("the cell size, block size or bounds in its header are not usable"));
    };
    if urx <= llx || ury <= lly {
        return Err(bad("the cell size, block size or bounds in its header are not usable"));
    }
    // The cells across and down, as GDAL counts them (a half cell of slack).
    let across = ((urx - llx + 0.5 * h.cell_x) / h.cell_x).floor();
    let down = ((ury - lly + 0.5 * h.cell_y) / h.cell_y).floor();
    if !(across >= 1.0 && down >= 1.0) {
        return Err(bad("the cell size, block size or bounds in its header are not usable"));
    }
    let too_large = || {
        bad(format!(
            "{} × {} cells is more than RustGIS holds at once ({max}); clip it first (gdal_translate -srcwin) and add the part",
            across as u64, down as u64
        ))
    };
    if across > f64::from(u32::MAX) || down > f64::from(u32::MAX) {
        return Err(too_large());
    }
    let (w, ht) = (across as usize, down as usize);
    w.checked_mul(ht).filter(|n| *n <= max).ok_or_else(too_large)?;
    // Bounds that aren't longitude/latitude need the grid's own system (prj.adf), which isn't read yet.
    if !(llx >= -180.0 - EDGE && urx <= 180.0 + EDGE && lly >= -90.0 - EDGE && ury <= 90.0 + EDGE) {
        return Err(bad(
            "its coordinate system (prj.adf) isn't read yet and its bounds aren't longitude/latitude; convert it to GeoTIFF (gdal_translate) and add that",
        ));
    }
    let (tile_w, tile_h) = (h.blocks_x * h.block_w, h.blocks_y * h.block_h);
    let (tiles_x, tiles_y) = (w.div_ceil(tile_w), ht.div_ceil(tile_h));
    if tiles_x > MAX_TILES_X || tiles_y > MAX_TILES_Y || tiles_x.checked_mul(tiles_y).is_none_or(|t| t > MAX_TILES) {
        return Err(bad("it has more tile files than a grid can"));
    }
    let mut data = super::filled::<f32>(w, ht, NODATA_F32)?;
    let mut total = 0usize;
    for tj in 0..tiles_y {
        for ti in 0..tiles_x {
            let (bx, by) = needed_blocks(&h, w, ht, ti, tj);
            total = total.saturating_add(bx * by);
        }
    }
    crate::progress::begin(total);
    crate::progress::check()?;
    let mut rounded = 0u64;
    // The cells of the blocks decoded so far, against what a grid of this size is allowed: a block that is empty is
    // not decoded, and one that is has all its cells decoded, those past the grid's edge too.
    let (mut decoded, budget) = (0usize, w.saturating_mul(ht).saturating_mul(DECODE_FACTOR).max(DECODE_FLOOR));
    let mut cells = vec![0i32; h.block_w * h.block_h];
    let mut buf: Vec<u8> = Vec::new();
    for tj in 0..tiles_y {
        for ti in 0..tiles_x {
            let stem = tile_stem(ti, tj);
            let Some(Tile { index, data: mut file }) = tiles(ti, tj)? else {
                return Err(bad(format!("tile file {stem}.adf is missing")));
            };
            let index_name = format!("{stem}x.adf");
            let data_name = format!("{stem}.adf");
            let entries = index_entries(&index, &index_name)?;
            let data_len = file.seek(SeekFrom::End(0))?;
            let (nx, ny) = needed_blocks(&h, w, ht, ti, tj);
            for by in 0..ny {
                for bx in 0..nx {
                    crate::progress::step(1)?;
                    let id = bx + by * h.blocks_x;
                    let (offset, size) =
                        entry(entries, id).ok_or_else(|| bad(format!("{index_name} has no entry for block {id} of {data_name}")))?;
                    let refuse = |why: &str| bad(format!("block {id} of {data_name} is corrupt ({why})"));
                    // An empty block is all no data, which the grid already is.
                    if size == 0 {
                        continue;
                    }
                    decoded = decoded.saturating_add(h.block_w * h.block_h);
                    if decoded > budget {
                        return Err(bad(
                            "its blocks hold far more cells than the grid (most of each lies outside it); decoding them would take more work than a grid of its size should, so it isn't read",
                        ));
                    }
                    if size > MAX_BLOCK_BYTES {
                        return Err(refuse("its size is more than a block can hold"));
                    }
                    if offset.checked_add(size + 2).is_none_or(|end| end > data_len) {
                        return Err(bad(format!("{index_name} points past the end of {data_name} (block {id})")));
                    }
                    file.seek(SeekFrom::Start(offset))?;
                    buf.clear();
                    buf.resize(size as usize + 2, 0);
                    file.read_exact(&mut buf)?;
                    let words = be16(buf.get(..2).unwrap_or_default()) as u64;
                    if words * 2 != size {
                        return Err(refuse("its size disagrees with the index"));
                    }
                    let payload = buf.get(2..).unwrap_or_default();
                    match decode(payload, h.compressed, &mut cells) {
                        Ok(()) => {}
                        Err(Refused::Corrupt(why)) => return Err(refuse(why)),
                        Err(Refused::Type(t)) => {
                            let kind = if t == 0xFF { "CCITT compression" } else { "an unknown type" };
                            return Err(bad(format!("block {id} of {data_name} uses type 0x{t:02X}, which isn't read yet ({kind})")));
                        }
                    }
                    // Into the grid, the cells of the block inside it.
                    let (col0, row0) = (ti * tile_w + bx * h.block_w, tj * tile_h + by * h.block_h);
                    for r in 0..h.block_h {
                        let row = row0 + r;
                        if row >= ht {
                            break;
                        }
                        for c in 0..h.block_w.min(w.saturating_sub(col0)) {
                            let Some(v) = cells.get(r * h.block_w + c).copied() else { continue };
                            let f = v as f32;
                            // The no-data value is a value of the file's, which reads as the same 32-bit float as
                            // some others near it: one of those would be taken for no data, so it is not read.
                            if v != NODATA && f == NODATA_F32 {
                                return Err(bad(format!(
                                    "a cell holds {v}, too close to the grid's no-data value ({NODATA}) to tell from it once read as a 32-bit float; convert it to GeoTIFF (gdal_translate) and add that"
                                )));
                            }
                            if v != NODATA && f as i64 != i64::from(v) {
                                rounded += 1;
                            }
                            if let Some(slot) = data.get_mut(row * w + col0 + c) {
                                *slot = f;
                            }
                        }
                    }
                }
            }
        }
    }
    let gt = GeoTransform { origin_x: llx, origin_y: ury, pixel_width: h.cell_x, pixel_height: -h.cell_y };
    let mut r = Raster::new(name, w as u32, ht as u32, vec![data], gt, Crs::LonLat, Some(f64::from(NODATA_F32)), ColorHint::Gray, "Int32")?;
    r.crs_assumed = true;
    r.lost.push(Note::loss(
        LossCode::AssumedCrs,
        format!(
            "{}; this format takes no \"crs\": if the grid isn't WGS 84, convert it to GeoTIFF (gdal_translate) and add that",
            super::assumed_wgs84_note("RustGIS doesn't read an Arc/Info grid's prj.adf yet, so its coordinate system is unknown")
        ),
    ));
    if rounded > 0 {
        r.rounded = vec![rounded];
    }
    Ok(r)
}

/// An I/O failure at `path`, said with the path ([`DataError::Io`] keeps the system's cause and its code).
#[cfg(not(target_arch = "wasm32"))]
fn io_at(error: std::io::Error, path: &Path) -> DataError {
    DataError::Io(crate::error::io_with_context(error, path.display()))
}

/// The file of `dir` named `name` (lower case), however its case is written (a grid copied through some systems
/// has its files in upper case): the exact name, then the name in capitals, each a look at that one path; only then
/// the folder's entries one at a time, none kept, with Cancel looked at as it goes.
/// `Ok(None)` only when there is no such file: a folder or entry the system won't let it look at is an error
/// naming the path, not a missing file.
#[cfg(not(target_arch = "wasm32"))]
fn find_file(dir: &Path, name: &str) -> Result<Option<PathBuf>> {
    use std::io::ErrorKind;
    let is_file = |path: &Path| match std::fs::metadata(path) {
        Ok(m) => Ok(m.is_file()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_at(e, path)),
    };
    for spelling in [name.to_string(), name.to_ascii_uppercase()] {
        let path = dir.join(spelling);
        if is_file(&path)? {
            return Ok(Some(path));
        }
    }
    for (seen, entry) in std::fs::read_dir(dir).map_err(|e| io_at(e, dir))?.enumerate() {
        if seen % 256 == 0 {
            crate::progress::check()?;
        }
        let entry = entry.map_err(|e| io_at(e, dir))?;
        if entry.file_name().to_str().is_some_and(|n| n.eq_ignore_ascii_case(name)) && is_file(&entry.path())? {
            return Ok(Some(entry.path()));
        }
    }
    Ok(None)
}

/// The `hdr.adf` of the grid `path` is: that file when `path` is one (named so in any case), or the one in the
/// folder `path`, which is looked for by its two usual spellings (`hdr.adf`, `HDR.ADF`) and no other: a few stats,
/// not a look through the folder, since this decides where Add Data sends a path before any reading is done.
/// A folder that is a Zarr store ([`super::zarr::is_store`]) or a File Geodatabase ([`crate::filegdb::is_geodatabase`]) is not a grid by its folder, though a file in it named `hdr.adf` is.
/// `None` for anything else, and for a folder that can't be looked into (`read_dir` then says why).
#[cfg(not(target_arch = "wasm32"))]
pub fn grid_header(path: &Path) -> Option<PathBuf> {
    if path.is_dir() {
        // A Zarr store or a File Geodatabase is what it is, whatever else is in its folder: its own route (variable and scale,
        // dataset and layer) comes first.
        let header = ["hdr.adf", "HDR.ADF"].iter().map(|name| path.join(name)).find(|header| header.is_file());
        return header.filter(|_| !super::zarr::is_store(path) && !crate::filegdb::is_geodatabase(path));
    }
    let is_header = path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case("hdr.adf"));
    (is_header && path.is_file()).then(|| path.to_path_buf())
}

/// The folder of the grid `path` is: `path` itself, or the folder of its `hdr.adf` ([`grid_header`]).
#[cfg(not(target_arch = "wasm32"))]
pub fn grid_dir(path: &Path) -> Option<PathBuf> {
    let header = grid_header(path)?;
    if path.is_dir() {
        return Some(path.to_path_buf());
    }
    Some(header.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")).to_path_buf())
}

/// The browser has no folders to look into.
#[cfg(target_arch = "wasm32")]
pub fn grid_dir(_: &Path) -> Option<PathBuf> {
    None
}

/// What the grid `path` is read from, and what a layer made of it is saved with: its folder, or, when reading the folder
/// would not take the header `path` names (`Hdr.Adf` alone in its folder, or `HDR.ADF` beside a `hdr.adf` that is read
/// first), that `hdr.adf` itself. `None` when `path` isn't a grid ([`grid_header`]).
#[cfg(not(target_arch = "wasm32"))]
pub fn source_path(path: &Path) -> Option<PathBuf> {
    let header = grid_header(path)?;
    let dir = grid_dir(path)?;
    let found = grid_header(&dir);
    let same = |a: &Path, b: &Path| a.file_name() == b.file_name();
    Some(if found.as_deref().is_some_and(|found| same(found, &header)) { dir } else { header })
}

/// The browser has no folders to look into.
#[cfg(target_arch = "wasm32")]
pub fn source_path(_: &Path) -> Option<PathBuf> {
    None
}

/// Whether `path` is an Arc/Info grid's folder or its `hdr.adf` ([`grid_header`]); never in the browser.
pub fn is_grid_path(path: &str) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    return grid_header(Path::new(path)).is_some();
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        false
    }
}

/// Reads the grid `path` is, the folder or the `hdr.adf` of one ([`grid_header`]); `None` when it is neither.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_path(path: &Path) -> Option<Result<Raster>> {
    let header = grid_header(path)?;
    Some(if path.is_dir() { read_dir(path) } else { read_header(&header) })
}

/// A file of at most `cap` bytes, whole.
#[cfg(not(target_arch = "wasm32"))]
fn slurp(path: &Path, cap: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    crate::provenance::open(path).map_err(|e| io_at(e, path))?.take(cap + 1).read_to_end(&mut bytes).map_err(|e| io_at(e, path))?;
    if bytes.len() as u64 > cap {
        let file = path.file_name().and_then(|n| n.to_str()).unwrap_or("a file");
        return Err(bad(format!("{file} is larger than {cap} bytes")));
    }
    Ok(bytes)
}

/// Reads the grid in the folder `dir`, named for the folder, from its `hdr.adf` (`hdr.adf` before `HDR.ADF`, else
/// the one in another case). Each tile's files are opened when its blocks are read; see [`read`] for what it holds.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_dir(dir: &Path) -> Result<Raster> {
    let header = find_file(dir, "hdr.adf")?.ok_or_else(|| bad("hdr.adf is missing"))?;
    read_files(dir, &header)
}

/// Reads the grid whose `hdr.adf` is `header`, named for its folder: the header named, not another spelling of it
/// that is in the folder too.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_header(header: &Path) -> Result<Raster> {
    let dir = header.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    read_files(dir, header)
}

#[cfg(not(target_arch = "wasm32"))]
fn read_files(dir: &Path, header: &Path) -> Result<Raster> {
    let name = std::path::absolute(dir)
        .ok()
        .and_then(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string))
        .unwrap_or_else(|| "grid".to_string());
    let find = |file: &str| find_file(dir, file);
    let hdr = slurp(header, 4096)?;
    let bounds = slurp(&find("dblbnd.adf")?.ok_or_else(|| bad("dblbnd.adf, which holds its bounds, is missing"))?, 4096)?;
    let mut tiles = |i: usize, j: usize| -> Result<Option<Tile>> {
        let stem = tile_stem(i, j).to_ascii_lowercase();
        let Some(data) = find(&format!("{stem}.adf"))? else { return Ok(None) };
        let index = find(&format!("{stem}x.adf"))?.ok_or_else(|| bad(format!("{stem}x.adf, the block index of {stem}.adf, is missing")))?;
        let file = crate::provenance::open(&data).map_err(|e| io_at(e, &data))?;
        Ok(Some(Tile { index: slurp(&index, MAX_INDEX_BYTES)?, data: Box::new(file) }))
    };
    let mut r = read(&name, &hdr, &bounds, &mut tiles)?;
    let has_vat_adf = find("vat.adf")?.is_some();
    // Only direct stats for `<grid>.vat.dbf` beside the folder, never scanning its parent directory.
    let vat_dbf = std::path::absolute(dir).ok().and_then(|abs| {
        let parent = abs.parent()?;
        let folder = abs.file_name()?.to_str()?;
        [format!("{folder}.vat.dbf"), format!("{folder}.VAT.DBF")]
            .into_iter()
            .find(|cand| std::fs::metadata(parent.join(cand)).is_ok_and(|m| m.is_file()))
    });
    let vat_files: Vec<String> = has_vat_adf.then(|| "vat.adf".to_string()).into_iter().chain(vat_dbf).collect();
    if !vat_files.is_empty() {
        r.lost.push(Note::loss(
            LossCode::DroppedValueTable,
            format!(
                "RustGIS doesn't read an Arc/Info grid's value attribute table ({}) yet, so only its integer cell values were loaded",
                vat_files.join(" and ")
            ),
        ));
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::io::Cursor;

    const N: Option<i32> = None;

    /// A folder under the system's temporary one, removed when it goes out of scope (a test that fails too).
    #[cfg(not(target_arch = "wasm32"))]
    struct TempDir(PathBuf);

    #[cfg(not(target_arch = "wasm32"))]
    impl TempDir {
        fn new(prefix: &str) -> TempDir {
            let dir = std::env::temp_dir().join(format!("{prefix}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    impl Drop for TempDir {
        fn drop(&mut self) {
            // A test may have taken the folder's permissions away.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
            }
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// `hdr.adf` for blocks of `bw` × `bh`, `bx` × `by` of them to a tile.
    fn header(cell: f64, (bx, by, bw, bh): (i32, i32, i32, i32), compressed: bool, cell_type: i32) -> Vec<u8> {
        let mut h = vec![0u8; HDR_LEN];
        h[..8].copy_from_slice(b"GRID1.2\0");
        h[16..20].copy_from_slice(&cell_type.to_be_bytes());
        h[20..24].copy_from_slice(&i32::from(!compressed).to_be_bytes());
        h[256..264].copy_from_slice(&cell.to_be_bytes());
        h[264..272].copy_from_slice(&cell.to_be_bytes());
        for (at, v) in [(288, bx), (292, by), (296, bw), (304, bh)] {
            h[at..at + 4].copy_from_slice(&v.to_be_bytes());
        }
        h
    }

    fn bounds(b: [f64; 4]) -> Vec<u8> {
        b.iter().flat_map(|v| v.to_be_bytes()).collect()
    }

    /// A block's payload: its type, its minimum's bytes, then `body`.
    fn payload(magic: u8, min: &[u8], body: &[u8]) -> Vec<u8> {
        let mut p = vec![magic, min.len() as u8];
        p.extend_from_slice(min);
        p.extend_from_slice(body);
        p
    }

    /// A tile's index and data files from its blocks' payloads (`None`: an empty block).
    fn tile_files(blocks: &[Option<Vec<u8>>]) -> (Vec<u8>, Vec<u8>) {
        let mut data = vec![0u8; 100];
        let mut entries = Vec::new();
        for b in blocks {
            match b {
                None => entries.extend_from_slice(&[0u8; 8]),
                Some(p) => {
                    let mut p = p.clone();
                    if p.len() % 2 == 1 {
                        p.push(0);
                    }
                    let words = (p.len() / 2) as u32;
                    entries.extend_from_slice(&((data.len() / 2) as u32).to_be_bytes());
                    entries.extend_from_slice(&words.to_be_bytes());
                    data.extend_from_slice(&(words as u16).to_be_bytes());
                    data.extend_from_slice(&p);
                }
            }
        }
        let mut index = vec![0u8; 100];
        index[..6].copy_from_slice(&INDEX_MAGIC);
        index.extend_from_slice(&entries);
        let words = (index.len() / 2) as i32;
        index[24..28].copy_from_slice(&words.to_be_bytes());
        (index, data)
    }

    /// A grid's files in memory.
    #[derive(Clone)]
    struct Files {
        hdr: Vec<u8>,
        bounds: Vec<u8>,
        tiles: HashMap<(usize, usize), (Vec<u8>, Vec<u8>)>,
    }

    impl Files {
        fn read(&self, max: usize) -> Result<Raster> {
            let mut tiles = |i: usize, j: usize| {
                Ok(self.tiles.get(&(i, j)).map(|(index, data)| Tile { index: index.clone(), data: Box::new(Cursor::new(data.clone())) }))
            };
            read_limited("grid", &self.hdr, &self.bounds, &mut tiles, max)
        }
    }

    /// 16 × 6 cells of 0.5° from 10°E, 40°N: blocks of 4 × 2, two to a tile row, so 2 × 3 tiles of one row of
    /// two blocks, one block of every supported type (the last tile's second block is empty).
    fn every_type() -> (Files, Vec<[Option<i32>; 8]>) {
        let s = Some;
        let cases: Vec<(Option<Vec<u8>>, [Option<i32>; 8])> = vec![
            (Some(payload(0x00, &[0xFD], &[])), [s(-3); 8]),
            (Some(payload(0x08, &[100], &[0, 1, 2, 3, 4, 5, 6, 255])), [s(100), s(101), s(102), s(103), s(104), s(105), s(106), s(355)]),
            (
                Some(payload(0x10, &[], &[3, 232, 7, 208, 0, 3, 0, 4, 0, 5, 0, 6, 0, 7, 255, 255])),
                [s(1000), s(2000), s(3), s(4), s(5), s(6), s(7), s(65535)],
            ),
            (Some(payload(0x04, &[10], &[0x12, 0x34, 0x56, 0x7F])), [s(11), s(12), s(13), s(14), s(15), s(16), s(17), s(25)]),
            (Some(payload(0x01, &[5], &[0b1010_0101])), [s(6), s(5), s(6), s(5), s(5), s(6), s(5), s(6)]),
            (
                Some(payload(
                    0x20,
                    &[],
                    &[100_000i32, -100_000, 16_777_217, 2, 3, 4, 5, 6].iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<u8>>(),
                )),
                [s(100_000), s(-100_000), s(16_777_217), s(2), s(3), s(4), s(5), s(6)],
            ),
            (Some(payload(0xD7, &[20], &[3, 1, 2, 3, 5, 4, 5, 6, 7, 8])), [s(21), s(22), s(23), s(24), s(25), s(26), s(27), s(28)]),
            (Some(payload(0xDF, &[9], &[3, 253, 2])), [s(9), s(9), s(9), N, N, N, s(9), s(9)]),
            (Some(payload(0xE0, &[2], &[3, 0, 0, 1, 0, 5, 0, 0, 0, 7])), [s(258), s(258), s(258), s(9), s(9), s(9), s(9), s(9)]),
            (Some(payload(0xF0, &[1], &[4, 1, 0, 4, 0, 5])), [s(257), s(257), s(257), s(257), s(6), s(6), s(6), s(6)]),
            (Some(payload(0xFC, &[], &[2, 200, 6, 7])), [s(200), s(200), s(7), s(7), s(7), s(7), s(7), s(7)]),
            (None, [N; 8]),
        ];
        let mut tiles = HashMap::new();
        for (t, pair) in cases.chunks(2).enumerate() {
            let blocks: Vec<Option<Vec<u8>>> = pair.iter().map(|(p, _)| p.clone()).collect();
            tiles.insert((t % 2, t / 2), tile_files(&blocks));
        }
        let files = Files { hdr: header(0.5, (2, 1, 4, 2), true, 1), bounds: bounds([10.0, 40.0, 18.0, 43.0]), tiles };
        (files, cases.into_iter().map(|(_, e)| e).collect())
    }

    #[test]
    fn reads_a_grid_of_every_block_type() {
        let (files, expected) = every_type();
        let r = files.read(1 << 20).unwrap();
        assert_eq!((r.width, r.height, r.crs, r.nodata, r.data_type.as_str()), (16, 6, Crs::LonLat, Some(-2147483648.0), "Int32"));
        let t = r.transform;
        assert_eq!((t.origin_x, t.origin_y, t.pixel_width, t.pixel_height), (10.0, 43.0, 0.5, -0.5), "upper left, rows run south");
        for row in 0..6i64 {
            for col in 0..16i64 {
                // A tile is 8 cells wide and 2 high; a block 4 wide.
                let block = ((row / 2) * 2 + col / 8) * 2 + (col % 8) / 4;
                let want = expected.get(block as usize).and_then(|b| b.get(((row % 2) * 4 + col % 4) as usize)).copied().flatten();
                let got = r.value(0, col, row);
                // Past 2^24 a cell is the nearest f32.
                assert_eq!(got, want.map(|v| v as f32), "cell {col},{row} of block {block}");
            }
        }
        // One notice, the assumed system; the one cell that doesn't fit an f32 is counted.
        assert_eq!(r.lost.len(), 1, "{:?}", r.lost);
        assert_eq!(r.lost[0].loss, Some(LossCode::AssumedCrs));
        assert!(
            r.lost[0].text.contains("prj.adf")
                && r.lost[0].text.contains("so it's read as WGS 84")
                && r.lost[0].text.contains("takes no \"crs\""),
            "{:?}",
            r.lost
        );
        assert!(r.crs_assumed);
        assert_eq!(r.rounded, vec![1]);
    }

    #[test]
    fn a_grid_not_compressed_holds_raw_32_bit_cells() {
        let body: Vec<u8> = [1i32, -2, 3, 4, 5, 6, 7, 8].iter().flat_map(|v| v.to_be_bytes()).collect();
        let files = Files {
            hdr: header(1.0, (1, 1, 4, 2), false, 1),
            bounds: bounds([0.0, 0.0, 4.0, 2.0]),
            tiles: HashMap::from([((0, 0), tile_files(&[Some(body)]))]),
        };
        let r = files.read(100).unwrap();
        assert_eq!((r.value(0, 0, 0), r.value(0, 1, 0), r.value(0, 3, 1)), (Some(1.0), Some(-2.0), Some(8.0)));
    }

    #[test]
    fn tile_files_are_named_by_row_and_column() {
        assert_eq!(tile_stem(0, 0), "w001001");
        assert_eq!(tile_stem(1, 0), "w002001");
        assert_eq!(tile_stem(0, 1), "w001000");
        assert_eq!(tile_stem(0, 2), "z001001");
        assert_eq!(tile_stem(11, 4), "z012003");
    }

    #[test]
    fn ccitt_float_and_unknown_blocks_are_refused_by_name() {
        let one = |p: Vec<u8>| Files {
            hdr: header(1.0, (1, 1, 4, 2), true, 1),
            bounds: bounds([0.0, 0.0, 4.0, 2.0]),
            tiles: HashMap::from([((0, 0), tile_files(&[Some(p)]))]),
        };
        let e = one(payload(0xFF, &[0], &[1, 2, 3])).read(100).unwrap_err().to_string();
        assert_eq!(e, "Arc/Info grid: block 0 of w001001.adf uses type 0xFF, which isn't read yet (CCITT compression)");
        let e = one(payload(0x77, &[0], &[])).read(100).unwrap_err().to_string();
        assert_eq!(e, "Arc/Info grid: block 0 of w001001.adf uses type 0x77, which isn't read yet (an unknown type)");
        let mut float = one(payload(0, &[0], &[]));
        float.hdr = header(1.0, (1, 1, 4, 2), true, 2);
        let e = float.read(100).unwrap_err().to_string();
        assert_eq!(e, "Arc/Info grid: floating-point grids aren't read yet; convert it to GeoTIFF (gdal_translate) and add that");
    }

    #[test]
    fn a_missing_tile_file_and_a_run_too_long_are_errors() {
        let (mut files, _) = every_type();
        files.tiles.remove(&(1, 1));
        let e = files.read(1 << 20).unwrap_err().to_string();
        assert_eq!(e, "Arc/Info grid: tile file w002000.adf is missing");
        let long = Files {
            hdr: header(1.0, (1, 1, 4, 2), true, 1),
            bounds: bounds([0.0, 0.0, 4.0, 2.0]),
            tiles: HashMap::from([((0, 0), tile_files(&[Some(payload(0xDF, &[0], &[100, 100]))]))]),
        };
        let e = long.read(100).unwrap_err().to_string();
        assert_eq!(e, "Arc/Info grid: block 0 of w001001.adf is corrupt (a run is longer than the block)");
    }

    /// A run of no cells takes input and gives none, so the cells decoded can't bound the work it asks: every run type
    /// refuses it, though the run after it is a good one.
    #[test]
    fn a_run_of_no_cells_is_refused_for_every_run_type() {
        // (type, what its zero marker is followed by, a good run of the block's 8 cells)
        let cases: [(u8, &[u8], Vec<u8>); 7] = [
            (0xDF, &[], vec![8]),
            (0xD7, &[], [&[8u8][..], &[1; 8]].concat()),
            (0xCF, &[], [&[8u8][..], &[0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1]].concat()),
            (0xE0, &[0, 0, 0, 1], vec![8, 0, 0, 0, 1]),
            (0xF0, &[0, 1], vec![8, 0, 1]),
            (0xF8, &[1], vec![8, 1]),
            (0xFC, &[1], vec![8, 1]),
        ];
        for (magic, operand, good) in cases {
            let mut body = vec![0u8];
            body.extend_from_slice(operand);
            body.extend_from_slice(&good);
            let files = Files {
                hdr: header(1.0, (1, 1, 4, 2), true, 1),
                bounds: bounds([0.0, 0.0, 4.0, 2.0]),
                tiles: HashMap::from([((0, 0), tile_files(&[Some(payload(magic, &[0], &body))]))]),
            };
            let e = files.read(100).unwrap_err().to_string();
            assert_eq!(e, "Arc/Info grid: block 0 of w001001.adf is corrupt (it holds a run of no cells)", "type {magic:#x}");
        }
    }

    #[test]
    fn bounds_past_longitude_latitude_and_sizes_past_the_budget_are_refused() {
        let (mut files, _) = every_type();
        files.bounds = bounds([500_000.0, 4_000_000.0, 500_008.0, 4_000_003.0]);
        files.hdr = header(0.5, (2, 1, 4, 2), true, 1);
        let e = files.read(1 << 20).unwrap_err().to_string();
        assert!(e.contains("prj.adf") && e.contains("aren't longitude/latitude"), "{e}");
        let (files, _) = every_type();
        let e = files.read(95).unwrap_err().to_string();
        assert!(e.starts_with("Arc/Info grid: 16 × 6 cells is more than RustGIS holds at once (95); clip it first"), "{e}");
        // A header or bounds claiming the impossible is refused before anything is reserved.
        let mut huge = files.clone();
        huge.bounds = bounds([-180.0, -90.0, 180.0, 90.0]);
        huge.hdr = header(1e-300, (2, 1, 4, 2), true, 1);
        assert!(huge.read(1 << 20).unwrap_err().to_string().contains("more than RustGIS holds"));
        for (cell, shape) in [
            (0.0, (2, 1, 4, 2)),
            (-1.0, (2, 1, 4, 2)),
            (f64::NAN, (2, 1, 4, 2)),
            (f64::INFINITY, (2, 1, 4, 2)),
            (0.5, (0, 1, 4, 2)),
            (0.5, (2, 1, -4, 2)),
            (0.5, (2, 1, 1 << 20, 1 << 20)),
            (0.5, (i32::MAX, i32::MAX, i32::MAX, i32::MAX)),
        ] {
            let mut f = files.clone();
            f.hdr = header(cell, shape, true, 1);
            assert!(f.read(1 << 20).is_err(), "{cell} {shape:?}");
        }
        for b in [[f64::NAN, 40.0, 18.0, 43.0], [10.0, 40.0, 10.0, 43.0], [18.0, 40.0, 10.0, 43.0], [10.0, 40.0, f64::INFINITY, 43.0]] {
            let mut f = files.clone();
            f.bounds = bounds(b);
            assert!(f.read(1 << 20).is_err(), "{b:?}");
        }
        for empty in [Vec::new(), vec![0u8; 10]] {
            let mut f = files.clone();
            f.hdr = empty.clone();
            assert!(f.read(1 << 20).is_err());
            let mut f = files.clone();
            f.bounds = empty;
            assert!(f.read(1 << 20).is_err());
        }
    }

    #[test]
    fn a_damaged_grid_is_an_error_or_a_grid_never_a_panic() {
        let (files, _) = every_type();
        let max = 10_000;
        // Every file cut at every length, and every byte set to other values.
        let mut variants = Vec::new();
        let names: Vec<(usize, usize)> = files.tiles.keys().copied().collect();
        for part in 0..2 + 2 * names.len() {
            let bytes = |f: &Files| -> Vec<u8> {
                match part {
                    0 => f.hdr.clone(),
                    1 => f.bounds.clone(),
                    p => {
                        let tile = f.tiles.get(&names[(p - 2) / 2]).cloned().unwrap_or_default();
                        if (p - 2) % 2 == 0 { tile.0 } else { tile.1 }
                    }
                }
            };
            let put = |f: &mut Files, v: Vec<u8>| match part {
                0 => f.hdr = v,
                1 => f.bounds = v,
                p => {
                    if let Some(t) = f.tiles.get_mut(&names[(p - 2) / 2]) {
                        if (p - 2) % 2 == 0 {
                            t.0 = v;
                        } else {
                            t.1 = v;
                        }
                    }
                }
            };
            let original = bytes(&files);
            for cut in 0..original.len() {
                let mut f = files.clone();
                put(&mut f, original.get(..cut).unwrap_or_default().to_vec());
                variants.push(f);
            }
            for at in 0..original.len() {
                for value in [0x00, 0x7F, 0xFF] {
                    let mut v = original.clone();
                    if let Some(b) = v.get_mut(at) {
                        *b = value;
                    }
                    let mut f = files.clone();
                    put(&mut f, v);
                    variants.push(f);
                }
            }
        }
        assert!(variants.len() > 3000);
        for f in variants {
            // Ok or an error: reaching here at all is the test.
            let _ = f.read(max);
        }
    }

    #[test]
    fn a_clean_grid_says_only_where_it_is_placed() {
        let files = Files {
            hdr: header(1.0, (1, 1, 4, 2), true, 1),
            bounds: bounds([0.0, 0.0, 4.0, 2.0]),
            tiles: HashMap::from([((0, 0), tile_files(&[Some(payload(0x00, &[7], &[]))]))]),
        };
        let r = files.read(100).unwrap();
        assert_eq!(r.lost.len(), 1);
        assert_eq!((r.rounded.len(), r.value(0, 3, 1)), (0, Some(7.0)));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_folder_or_its_header_is_a_grid() {
        let guard = TempDir::new("rustgis-aig-dir");
        let root = guard.0.clone();
        let dir = root.join("Grid");
        std::fs::create_dir_all(&dir).unwrap();
        let other = root.join("plain");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("hdr.txt"), b"x").unwrap();
        std::fs::write(root.join("a.asc"), b"x").unwrap();
        assert!(!is_grid_path(&dir.to_string_lossy()), "no header yet");
        let (files, _) = every_type();
        std::fs::write(dir.join("HDR.ADF"), &files.hdr).unwrap();
        std::fs::write(dir.join("DBLBND.ADF"), &files.bounds).unwrap();
        for ((i, j), (index, data)) in &files.tiles {
            let stem = tile_stem(*i, *j).to_ascii_uppercase();
            std::fs::write(dir.join(format!("{stem}X.ADF")), index).unwrap();
            std::fs::write(dir.join(format!("{stem}.ADF")), data).unwrap();
        }
        assert!(is_grid_path(&dir.to_string_lossy()) && is_grid_path(&dir.join("HDR.ADF").to_string_lossy()));
        assert_eq!(grid_dir(&dir.join("HDR.ADF")), Some(dir.clone()));
        for no in [other.clone(), root.join("a.asc"), root.join("missing"), root.join("plain").join("hdr.txt")] {
            assert!(!is_grid_path(&no.to_string_lossy()), "{no:?}");
        }
        // Read from disk, in upper-case names, as it reads in memory; the layer is named for the folder.
        let r = read_dir(&dir).unwrap();
        assert_eq!((r.name.as_str(), r.width, r.height, r.value(0, 0, 0)), ("Grid", 16, 6, Some(-3.0)));
        let r = crate::raster::read_path(&dir.join("HDR.ADF")).unwrap();
        assert_eq!(r.name, "Grid");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_layer_or_crs_given_for_a_grid_is_said_to_be_ignored() {
        let guard = TempDir::new("rustgis-aig-ignored");
        let (files, _) = every_type();
        std::fs::write(guard.0.join("hdr.adf"), &files.hdr).unwrap();
        let grid = guard.0.to_string_lossy().into_owned();
        const GRID: &str =
            "an Arc/Info grid holds one band, and its coordinates are read as WGS 84 longitude/latitude (its prj.adf isn't read yet)";
        let said = |layer, crs| crate::raster::elevation_ignores_path(&grid, layer, crs);
        assert_eq!(said(Some("1"), Some("EPSG:4326")), Some(format!("the \"layer\" and \"crs\" given are ignored: {GRID}")));
        assert_eq!(said(Some("1"), None), Some(format!("the \"layer\" given is ignored: {GRID}")));
        assert_eq!(said(None, Some("EPSG:4326")), Some(format!("the \"crs\" given is ignored: {GRID}")));
        assert_eq!(said(Some(" "), Some("")), None);
        assert_eq!(said(None, None), None);
        // The name-only helper stays independent of local grid folders (for uploads and byte imports).
        assert_eq!(crate::raster::elevation_ignores(&grid, Some("1"), Some("EPSG:4326")), None);
        // Another path, folder or file, is no grid: it says nothing of them, as before.
        let other = TempDir::new("rustgis-aig-plain");
        for name in [other.0.to_string_lossy().into_owned(), "dem.tif".to_string(), other.0.join("hdr.adf").to_string_lossy().into_owned()]
        {
            assert_eq!(crate::raster::elevation_ignores_path(&name, Some("1"), Some("EPSG:4326")), None, "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_looked_into_is_an_error_naming_it_not_a_missing_file() {
        use std::os::unix::fs::PermissionsExt;
        let guard = TempDir::new("rustgis-aig-denied");
        let (files, _) = every_type();
        std::fs::write(guard.0.join("hdr.adf"), &files.hdr).unwrap();
        std::fs::set_permissions(&guard.0, std::fs::Permissions::from_mode(0o000)).unwrap();
        // The owner of a folder root can look into anyway: nothing to test there.
        if std::fs::read_dir(&guard.0).is_ok() {
            return;
        }
        let e = read_dir(&guard.0).unwrap_err().to_string();
        assert!(e.contains(&*guard.0.to_string_lossy()), "{e}");
        assert!(!e.contains("missing"), "{e}");
        // Only looking at it to tell if it is a grid says nothing: it isn't one that can be read.
        assert!(!is_grid_path(&guard.0.to_string_lossy()));
    }

    #[test]
    fn a_cell_holding_the_files_no_data_value_is_no_data() {
        // The value ESRI writes for no data, in a raw 32-bit block among others.
        let body: Vec<u8> = [NODATA, 5, 6, 7, 8, 9, 10, 11].iter().flat_map(|v| v.to_be_bytes()).collect();
        let files = Files {
            hdr: header(1.0, (1, 1, 4, 2), true, 1),
            bounds: bounds([0.0, 0.0, 4.0, 2.0]),
            tiles: HashMap::from([((0, 0), tile_files(&[Some(payload(0x20, &[], &body))]))]),
        };
        let r = files.read(100).unwrap();
        assert_eq!((r.value(0, 0, 0), r.value(0, 1, 0), r.value(0, 3, 1)), (None, Some(5.0), Some(11.0)));
        assert_eq!(r.nodata, Some(f64::from(NODATA as f32)));
        assert!(r.rounded.is_empty(), "no-data cells are not counted as rounded: {:?}", r.rounded);
    }

    /// The files of `files` written into `dir`, named in lower case or in capitals.
    #[cfg(not(target_arch = "wasm32"))]
    fn write_files(dir: &Path, files: &Files, capitals: bool) {
        std::fs::create_dir_all(dir).unwrap();
        let named = |name: String| if capitals { name.to_ascii_uppercase() } else { name };
        std::fs::write(dir.join(named("hdr.adf".into())), &files.hdr).unwrap();
        std::fs::write(dir.join(named("dblbnd.adf".into())), &files.bounds).unwrap();
        for ((i, j), (index, data)) in &files.tiles {
            let stem = tile_stem(*i, *j);
            std::fs::write(dir.join(named(format!("{stem}x.adf"))), index).unwrap();
            std::fs::write(dir.join(named(format!("{stem}.adf"))), data).unwrap();
        }
    }

    /// One 4 x 2 block of the constant `v`: a grid of one cell value.
    fn constant(v: u8) -> Files {
        Files {
            hdr: header(1.0, (1, 1, 4, 2), true, 1),
            bounds: bounds([0.0, 0.0, 4.0, 2.0]),
            tiles: HashMap::from([((0, 0), tile_files(&[Some(payload(0x00, &[v], &[]))]))]),
        }
    }

    #[test]
    fn a_valid_cell_that_rounds_to_the_no_data_value_is_refused_not_hidden_as_no_data() {
        // -2147483646 is a value, not the file's no data (-2147483647), yet both are the same f32.
        let cells = |first: i32| -> Files {
            let body: Vec<u8> = [first, NODATA, 6, 7, 8, 9, 10, 11].iter().flat_map(|v| v.to_be_bytes()).collect();
            Files {
                hdr: header(1.0, (1, 1, 4, 2), true, 1),
                bounds: bounds([0.0, 0.0, 4.0, 2.0]),
                tiles: HashMap::from([((0, 0), tile_files(&[Some(payload(0x20, &[], &body))]))]),
            }
        };
        let e = cells(-2_147_483_646).read(100).unwrap_err().to_string();
        assert!(e.contains("-2147483646") && e.contains("no-data"), "{e}");
        // The grid with only the file's own no data and ordinary values still reads.
        let r = cells(-5).read(100).unwrap();
        assert_eq!((r.value(0, 0, 0), r.value(0, 1, 0)), (Some(-5.0), None));
    }

    #[test]
    fn blocks_padded_far_past_the_grid_are_not_decoded_without_bound() {
        // 100 x 1 cells in blocks of 1 x 1,048,576: each of the 100 blocks would decode a megacell for one cell.
        let hdr = header(1.0, (100, 1, 1, 1 << 20), true, 1);
        let grid = |block: Option<Vec<u8>>| Files {
            hdr: hdr.clone(),
            bounds: bounds([0.0, 0.0, 100.0, 1.0]),
            tiles: HashMap::from([((0, 0), tile_files(&vec![block; 100]))]),
        };
        let e = grid(Some(payload(0x00, &[3], &[]))).read(1 << 20).unwrap_err().to_string();
        assert!(e.contains("more work") && e.contains("blocks"), "{e}");
        // Blocks with no cells (an empty block is all no data) cost nothing: they are not decoded.
        let r = grid(None).read(1 << 20).unwrap();
        assert_eq!((r.width, r.height, r.value(0, 99, 0)), (100, 1, None));
        // A grid whose blocks fit it is not near the bound.
        assert_eq!(constant(4).read(100).unwrap().value(0, 3, 1), Some(4.0));
    }

    /// A grid whose folder or `hdr.adf` is given by capitals: the header named is the one read, whatever else is there.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_header_named_is_the_header_read() {
        let guard = TempDir::new("rustgis-aig-named");
        let dir = guard.0.join("Grid");
        write_files(&dir, &constant(7), true);
        // A stale lower-case header beside it (an unreadable one: a floating-point grid).
        std::fs::write(dir.join("hdr.adf"), header(1.0, (1, 1, 4, 2), true, 2)).unwrap();
        if std::fs::read(dir.join("HDR.ADF")).is_ok_and(|b| b != constant(7).hdr) {
            return; // A case-insensitive file system holds one file under both names.
        }
        let named = crate::raster::read_path(&dir.join("HDR.ADF")).unwrap();
        assert_eq!(named.value(0, 0, 0), Some(7.0));
        // The folder as it always was: the lower-case header first.
        let e = crate::raster::read_path(&dir).unwrap_err().to_string();
        assert!(e.contains("floating-point"), "{e}");
    }

    /// A folder or header is a grid before any suffix in its name sends it to another reader.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_grid_folder_is_read_whatever_its_name_ends_in() {
        let guard = TempDir::new("rustgis-aig-names");
        for name in
            ["rain.json", "rain.geojson", "x.gpkg", "x.gdb", "rain.ctl", "elevation.parquet", "x.zarr", "x.tif", "x.jpg", "x.png", "x.pdf"]
        {
            let dir = guard.0.join(name);
            write_files(&dir, &constant(7), false);
            for (path, how) in [(dir.clone(), "folder"), (dir.join("hdr.adf"), "header")] {
                let r = crate::raster::read_path(&path).unwrap_or_else(|e| panic!("{name} {how}: {e}"));
                assert_eq!(r.value(0, 0, 0), Some(7.0), "{name} {how}");
                let r = crate::raster::read_path_with(&path, None, None).unwrap_or_else(|e| panic!("{name} {how} with: {e}"));
                assert_eq!(r.value(0, 0, 0), Some(7.0), "{name} {how} with");
            }
            // A layer given for it is said to be ignored as a grid's, not a GrADS descriptor's or an elevation file's.
            let said = crate::raster::elevation_ignores_path(&dir.to_string_lossy(), Some("1"), None);
            assert!(said.as_deref().is_some_and(|s| s.contains("Arc/Info grid")), "{name}: {said:?}");
            // The name-only helper stays independent of local grid folders (for byte/upload imports).
            let name_only = crate::raster::elevation_ignores(&dir.to_string_lossy(), Some("1"), None);
            assert!(name_only.as_deref().is_none_or(|s| !s.contains("Arc/Info grid")), "{name}: {name_only:?}");
        }
    }

    /// Looking for the header is a stat of its two usual spellings, not a look through the folder.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn telling_a_grid_folder_does_not_scan_the_folder() {
        let guard = TempDir::new("rustgis-aig-cheap");
        let dir = guard.0.join("Grid");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Hdr.Adf"), &constant(1).hdr).unwrap();
        // Another spelling is not found without a scan: the folder is not looked through for it.
        if std::fs::metadata(dir.join("hdr.adf")).is_err() {
            assert!(!is_grid_path(&dir.to_string_lossy()));
        }
        std::fs::write(dir.join("hdr.adf"), &constant(1).hdr).unwrap();
        assert!(is_grid_path(&dir.to_string_lossy()));
    }

    /// A grid is read and saved by its folder, unless reading the folder wouldn't take the header that was named.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_grid_is_saved_by_its_folder_unless_the_folder_would_not_read_the_header_named() {
        let guard = TempDir::new("rustgis-aig-source");
        let plain = guard.0.join("plain");
        write_files(&plain, &constant(7), false);
        assert_eq!(source_path(&plain), Some(plain.clone()));
        assert_eq!(source_path(&plain.join("hdr.adf")), Some(plain.clone()));
        assert_eq!(source_path(&guard.0), None);
        // A header the folder isn't looked through for stays the source: it is the one that is read.
        let odd = guard.0.join("odd");
        write_files(&odd, &constant(7), false);
        std::fs::rename(odd.join("hdr.adf"), odd.join("Hdr.Adf")).unwrap();
        if std::fs::metadata(odd.join("hdr.adf")).is_err() {
            assert_eq!(source_path(&odd.join("Hdr.Adf")), Some(odd.join("Hdr.Adf")));
            assert_eq!(source_path(&odd), None);
            assert_eq!(crate::raster::read_path(&odd.join("Hdr.Adf")).unwrap().value(0, 0, 0), Some(7.0));
        }
        let both = guard.0.join("both");
        write_files(&both, &constant(7), false);
        std::fs::write(both.join("HDR.ADF"), &constant(7).hdr).unwrap();
        if std::fs::read_dir(&both).unwrap().count() == 5 {
            assert_eq!(source_path(&both.join("HDR.ADF")), Some(both.join("HDR.ADF")));
            assert_eq!(source_path(&both.join("hdr.adf")), Some(both.clone()));
        }
    }

    /// A Zarr store that also holds an `hdr.adf` is a Zarr store by its folder (its variable and scale are read as before);
    /// the header named on its own is still a grid.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_zarr_store_is_not_a_grid_by_its_folder() {
        let guard = TempDir::new("rustgis-aig-zarr");
        let dir = guard.0.join("cube.zarr");
        write_files(&dir, &constant(7), false);
        assert!(is_grid_path(&dir.to_string_lossy()));
        std::fs::write(dir.join("zarr.json"), "{}").unwrap();
        assert!(!is_grid_path(&dir.to_string_lossy()));
        assert!(grid_header(&dir).is_none() && source_path(&dir).is_none());
        assert!(is_grid_path(&dir.join("hdr.adf").to_string_lossy()));
    }

    /// The reader a caller that can't check a grid's files uses never takes the grid route: in its own dispatch, a folder
    /// named like a raster is "not a regular file" whatever it holds, however it came to hold it.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_reader_for_callers_that_cannot_check_a_grid_never_reads_one() {
        let guard = TempDir::new("rustgis-aig-nogrid");
        let dir = guard.0.join("x.tif");
        write_files(&dir, &constant(7), false);
        assert_eq!(crate::raster::read_path(&dir).unwrap().value(0, 0, 0), Some(7.0));
        for e in [
            crate::raster::read_file_path(&dir).unwrap_err().to_string(),
            crate::raster::read_file_path_with(&dir, None, None).unwrap_err().to_string(),
        ] {
            assert!(e.contains("not a regular file"), "{e}");
        }
        // The header on its own is no raster file either (`adf` has no reader there).
        assert!(crate::raster::read_file_path(&dir.join("hdr.adf")).is_err());
    }

    /// A File Geodatabase that also holds an `hdr.adf` is a geodatabase by its folder; the header named on its own is a grid.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_file_geodatabase_is_not_a_grid_by_its_folder() {
        let guard = TempDir::new("rustgis-aig-gdb");
        let dir = guard.0.join("data.gdb");
        write_files(&dir, &constant(7), false);
        assert!(is_grid_path(&dir.to_string_lossy()));
        std::fs::write(dir.join("a00000001.gdbtable"), "x").unwrap();
        assert!(!is_grid_path(&dir.to_string_lossy()));
        assert!(grid_header(&dir).is_none() && source_path(&dir).is_none());
        assert!(is_grid_path(&dir.join("hdr.adf").to_string_lossy()));
    }

    #[test]
    fn bounds_a_rounding_past_the_edge_are_still_degrees() {
        let grid = |urx: f64| Files {
            hdr: header(1.0, (1, 1, 4, 2), true, 1),
            bounds: bounds([176.0, 0.0, urx, 2.0]),
            tiles: HashMap::from([((0, 0), tile_files(&[Some(payload(0x00, &[7], &[]))]))]),
        };
        let r = grid(180.000_000_1).read(100).unwrap();
        assert_eq!((r.width, r.height, r.value(0, 3, 1)), (4, 2, Some(7.0)));
        let e = grid(180.001).read(100).unwrap_err().to_string();
        assert!(e.contains("aren't longitude/latitude"), "{e}");
    }

    #[test]
    fn tile_counts_past_three_digit_names_are_refused() {
        // 1,000 tile columns (1x1 blocks) would need a 4-digit tile name (`w1000001`).
        let wide = Files { hdr: header(0.01, (1, 1, 1, 1), true, 1), bounds: bounds([0.0, 0.0, 10.0, 0.01]), tiles: HashMap::new() };
        let e = wide.read(10_000).unwrap_err().to_string();
        assert!(e.contains("more tile files"), "{e}");
        // 1,002 tile rows would need a 4-digit row number (`z0011000`).
        let tall = Files { hdr: header(0.01, (1, 1, 1, 1), true, 1), bounds: bounds([0.0, 0.0, 0.01, 10.02]), tiles: HashMap::new() };
        let e = tall.read(10_000).unwrap_err().to_string();
        assert!(e.contains("more tile files"), "{e}");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_value_attribute_table_gives_a_dropped_value_table_notice() {
        let guard = TempDir::new("rustgis-aig-vat");
        let dir = guard.0.join("koppen");
        write_files(&dir, &constant(5), false);
        // Clean grid: no DroppedValueTable notice.
        let clean = read_dir(&dir).unwrap();
        assert!(clean.lost.iter().all(|n| n.loss != Some(LossCode::DroppedValueTable)), "{:?}", clean.lost);
        // `vat.adf` inside the folder: one DroppedValueTable notice naming it.
        std::fs::write(dir.join("vat.adf"), b"vat").unwrap();
        let with_adf = read_dir(&dir).unwrap();
        let notes: Vec<_> = with_adf.lost.iter().filter(|n| n.loss == Some(LossCode::DroppedValueTable)).collect();
        assert_eq!(notes.len(), 1, "{:?}", with_adf.lost);
        assert!(notes[0].as_str().contains("vat.adf"), "{}", notes[0].as_str());
        // `<grid>.vat.dbf` beside the folder too: still one notice naming both.
        let dbf = guard.0.join("koppen.vat.dbf");
        std::fs::write(&dbf, b"dbf").unwrap();
        let with_both = read_dir(&dir).unwrap();
        let notes: Vec<_> = with_both.lost.iter().filter(|n| n.loss == Some(LossCode::DroppedValueTable)).collect();
        assert_eq!(notes.len(), 1, "{:?}", with_both.lost);
        assert!(notes[0].as_str().contains("vat.adf") && notes[0].as_str().contains("koppen.vat.dbf"), "{}", notes[0].as_str());
        // Only `<grid>.vat.dbf` beside the folder: one notice naming it.
        std::fs::remove_file(dir.join("vat.adf")).unwrap();
        let with_dbf = read_dir(&dir).unwrap();
        let notes: Vec<_> = with_dbf.lost.iter().filter(|n| n.loss == Some(LossCode::DroppedValueTable)).collect();
        assert_eq!(notes.len(), 1, "{:?}", with_dbf.lost);
        assert!(notes[0].as_str().contains("koppen.vat.dbf") && !notes[0].as_str().contains("vat.adf"), "{}", notes[0].as_str());
    }
}
