//! Cloud-optimised GeoTIFF writing: a tiled, Deflate-compressed GeoTIFF with overviews (averaged,
//! or a pixel taken for classes), laid out so a reader can fetch the header with one request and
//! then any tile with another.
//!
//! The file starts with every image's directory (the full image first, then each overview), then
//! the tag arrays they point to, then the tiles of the smallest overview up to the full image's,
//! each image's tiles in row order. That is the layout GDAL's validator asks of a COG. The
//! directories' sizes depend only on the tile counts, so they are written first with empty tile
//! tables, and the tables are filled in once the tiles' places are known.
//!
//! Memory: the raster is read in place. A tile is gathered from the bands and compressed on its
//! own, and only a few tiles a thread are held before they are written, so no second copy of the
//! pixels is made, and each overview tile is made straight from the full image (a block of
//! 2ⁿ × 2ⁿ pixels), so no pyramid is kept. The price is time: every overview level reads the
//! whole full image again, so writing takes about as many passes over the pixels as there are
//! levels, where building each level from the one before would take about 1⅓ but hold a second
//! copy.
//!
//! Tiles are compressed with Deflate after a predictor that makes neighbouring samples alike: the
//! floating-point one for floats, differences along the row for whole numbers. After it, the
//! samples are mostly a few small values and runs, which a code table and runs compress about as
//! well as a full match search, several times as fast ([`super::deflate`]). Classes (a palette's
//! indexes, a few whole numbers) take no predictor and `miniz_oxide`'s default level: their codes
//! don't change smoothly, so differences make them no smaller, and their repeats across rows and
//! in patterns need the match search, which at any level runs quickly on their long runs.
//!
//! On the desktop the tiles are made on several threads ([`crate::threads::max`]) while one thread
//! writes them in their order, so the file is the same as one thread writes, byte for byte; in the
//! browser they are made one after another.
//!
//! Classic TIFF is used when the file can't pass 4 GiB even with every tile left uncompressed,
//! BigTIFF otherwise.
//!
//! The untiled GeoTIFF ([`super::geotiff::write`]) is written here too, by [`write_strips`]: one
//! image in strips of rows, with the same predictors, Deflate effort and threads, and no overviews.
//!
//! Alpha: a float file's alpha is opaque at 1, so the alpha of an integer raster written as floats
//! is divided by its opaque value (255 for bytes), as the untiled writer does.

use std::io::{Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::Path;

use super::geotiff::{GeoKeys, alpha_below_bytes, alpha_byte_hits_no_data, every_band, fits_bytes, geo_keys, whole_cells};
use super::{ColorHint, Raster};
use crate::capped::Limit;
use crate::{DataError, Result};

/// Pixels along a tile's sides, in the full image and in every overview.
pub const TILE: u32 = 512;
/// The most images (full and overviews) written; 2³¹ pixels across needs far fewer.
const MAX_LEVELS: usize = 32;

fn err(e: impl std::fmt::Display) -> DataError {
    DataError::Format(format!("COG: {e}"))
}

fn missing_georeferencing(detail: String) -> DataError {
    DataError::MissingGeoreferencing(format!("COG: {detail}"))
}

/// An error of the untiled writer ([`write_strips`]).
fn strip_err(e: impl std::fmt::Display) -> DataError {
    DataError::Format(format!("GeoTIFF: {e}"))
}

/// Which TIFF flavour to write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flavour {
    /// Classic when the file can't pass 4 GiB, else BigTIFF.
    Auto,
    Classic,
    Big,
}

/// What was written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CogInfo {
    pub big: bool,
    /// The full image's size, then each overview's.
    pub levels: Vec<(u32, u32)>,
    /// File size in bytes.
    pub bytes: u64,
}

/// The pixel type of every sample in a written GeoTIFF or COG.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelType {
    UInt8,
    Int16,
    UInt16,
    Int32,
    Float32,
    Float64,
}

impl PixelType {
    /// Every supported export pixel type.
    pub const ALL: [PixelType; 6] = [Self::UInt8, Self::Int16, Self::UInt16, Self::Int32, Self::Float32, Self::Float64];

    /// Parses a pixel type name, ignoring surrounding whitespace and ASCII case.
    pub fn parse(name: &str) -> Option<PixelType> {
        let trimmed = name.trim();
        Self::ALL.into_iter().find(|t| t.name().eq_ignore_ascii_case(trimmed))
    }

    /// Canonical GDAL / RustGIS name of this pixel type.
    pub const fn name(self) -> &'static str {
        match self {
            Self::UInt8 => "UInt8",
            Self::Int16 => "Int16",
            Self::UInt16 => "UInt16",
            Self::Int32 => "Int32",
            Self::Float32 => "Float32",
            Self::Float64 => "Float64",
        }
    }

    /// Bytes per sample.
    pub(super) const fn bytes(self) -> usize {
        match self {
            Self::UInt8 => 1,
            Self::Int16 | Self::UInt16 => 2,
            Self::Int32 | Self::Float32 => 4,
            Self::Float64 => 8,
        }
    }

    /// BitsPerSample and SampleFormat (1 unsigned int, 2 signed int, 3 IEEE float).
    pub(super) const fn tiff_type(self) -> (u16, u16) {
        match self {
            Self::UInt8 => (8, 1),
            Self::Int16 => (16, 2),
            Self::UInt16 => (16, 1),
            Self::Int32 => (32, 2),
            Self::Float32 => (32, 3),
            Self::Float64 => (64, 3),
        }
    }

    /// Whether this type holds floating-point samples.
    pub const fn is_float(self) -> bool {
        matches!(self, Self::Float32 | Self::Float64)
    }

    /// Whether this type holds signed integer samples.
    pub const fn is_signed_int(self) -> bool {
        matches!(self, Self::Int16 | Self::Int32)
    }

    /// Exact inclusive range of an integer pixel type, or `None` for floats.
    pub const fn int_range(self) -> Option<(f64, f64)> {
        match self {
            Self::UInt8 => Some((0.0, 255.0)),
            Self::Int16 => Some((-32_768.0, 32_767.0)),
            Self::UInt16 => Some((0.0, 65_535.0)),
            Self::Int32 => Some((-2_147_483_648.0, 2_147_483_647.0)),
            Self::Float32 | Self::Float64 => None,
        }
    }

    /// Opaque alpha value for this pixel type.
    pub(super) const fn alpha_max(self) -> f32 {
        match self {
            Self::UInt8 => 255.0,
            Self::Int16 => 32_767.0,
            Self::UInt16 => 65_535.0,
            Self::Int32 => 2_147_483_647.0,
            Self::Float32 | Self::Float64 => 1.0,
        }
    }

    /// Whether this pixel type can hold `v` as a NoData value.
    pub fn holds_nodata(self, v: f64) -> bool {
        if !v.is_finite() {
            return false;
        }
        match self.int_range() {
            Some((lo, hi)) => v.fract() == 0.0 && (lo..=hi).contains(&v),
            None => match self {
                Self::Float32 => (v as f32).is_finite(),
                Self::Float64 => true,
                _ => false,
            },
        }
    }

    /// Error message explaining why `v` cannot be held as NoData by this pixel type.
    pub fn nodata_refusal(self, v: f64) -> String {
        match self {
            Self::UInt8 => format!("noData {v} does not fit UInt8 (whole numbers 0 to 255)"),
            Self::Int16 => format!("noData {v} does not fit Int16 (whole numbers -32768 to 32767)"),
            Self::UInt16 => format!("noData {v} does not fit UInt16 (whole numbers 0 to 65535)"),
            Self::Int32 => format!("noData {v} does not fit Int32 (whole numbers -2147483648 to 2147483647)"),
            Self::Float32 => format!("noData {v} does not fit Float32 (finite 32-bit floating-point numbers)"),
            Self::Float64 => format!("noData {v} must be a finite number"),
        }
    }

    /// Converts a valid finite `f32` cell to this type's numeric value (rounded to nearest and
    /// clipped to range for integer types; widened for Float64).
    pub(super) fn convert_valid(self, v: f32) -> f64 {
        self.convert_value(f64::from(v))
    }

    /// [`Self::convert_valid`] of a value already widened to `f64` (a rescaled alpha).
    pub(super) fn convert_value(self, d: f64) -> f64 {
        match self.int_range() {
            Some((lo, hi)) => d.round().clamp(lo, hi),
            None => d,
        }
    }

    /// Appends `v` encoded in little-endian bytes for this pixel type.
    pub(super) fn write_sample(self, v: f64, out: &mut Vec<u8>) {
        match self {
            Self::UInt8 => out.push(v as u8),
            Self::Int16 => out.extend_from_slice(&(v as i16).to_le_bytes()),
            Self::UInt16 => out.extend_from_slice(&(v as u16).to_le_bytes()),
            Self::Int32 => out.extend_from_slice(&(v as i32).to_le_bytes()),
            Self::Float32 => out.extend_from_slice(&(v as f32).to_le_bytes()),
            Self::Float64 => out.extend_from_slice(&v.to_le_bytes()),
        }
    }

    /// Formats a NoData value for the `GDAL_NODATA` ASCII tag.
    pub(super) fn format_nodata_tag(self, v: f64) -> String {
        if self.int_range().is_some() {
            (v as i64).to_string()
        } else if v == 0.0 {
            "0".to_string()
        } else {
            v.to_string()
        }
    }
}

pub(super) type Sample = PixelType;

/// Alpha `v` on the source's 0..=`src` scale moved to an integer target's 0..=`dst` scale, in
/// `f64` so the planner and the writers convert it alike, and whether it lay outside 0..=`src`
/// (clamped, so counted as clipped).
pub(super) fn rescale_alpha(v: f64, src: f32, dst: f32) -> (f64, bool) {
    let unit = v / f64::from(src);
    (unit.clamp(0.0, 1.0) * f64::from(dst), !(0.0..=1.0).contains(&unit))
}

/// Explicit pixel-type and NoData choices when exporting a GeoTIFF or COG.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ExportOptions {
    pub data_type: Option<PixelType>,
    pub nodata: Option<f64>,
}

/// What fitting a raster's values and NoData to an export pixel type did.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportSummary {
    pub data_type: PixelType,
    /// 0-based band indices written into the file.
    pub bands: Vec<usize>,
    /// Valid cells across the written bands.
    pub valid_cells: u64,
    /// Valid cells rounded to the nearest whole number (inside the type's range).
    pub rounded_cells: u64,
    /// Largest rounding delta among rounded (non-clipped) cells.
    pub max_round: f64,
    /// Valid cells clipped to the type's range ends.
    pub clipped_cells: u64,
    /// The layer's original NoData value, if any.
    pub original_nodata: Option<f64>,
    /// The NoData value written into the file, if any.
    pub written_nodata: Option<f64>,
    /// Whether the writer chose or dropped NoData automatically to fit the type.
    pub nodata_fitted: bool,
    /// Whether the caller passed `noData` explicitly.
    pub nodata_explicit: bool,
    /// Valid converted cells that read back (as RustGIS reads, in 32-bit floats) equal to
    /// `written_nodata` (possible only with explicit `noData`).
    pub nodata_collisions: u64,
    /// Whether any written cell has no value (so the file marks empty cells, with NoData or NaN).
    pub empty_cells: bool,
    /// Colour cells equal to the layer's NoData written as colours, because alpha marks the empty
    /// pixels instead (no NoData value is written then).
    pub nodata_as_colour: u64,
}

/// Priority fallback candidates for Int32 NoData (all exact in `f32` except `i32::MAX`, checked in order).
const INT32_CANDIDATES: [i32; 7] = [i32::MIN, i32::MAX, -9999, -99999, -999999, -16_777_216, 0];
/// Start of a 65,536-value Int32 fallback window whose values are all exact in `f32`.
const INT32_FALLBACK_BASE: i32 = -16_777_216;
/// Priority fallback candidates for Float32 and Float64 NoData when the layer's NoData can't be kept.
const FLOAT32_CANDIDATES: [f32; 4] = [-3.4e38, -9999.0, -1e38, 0.0];

/// Whether two output samples read back as the same value: RustGIS reads every pixel type into
/// 32-bit floats, so an Int32 above 2^24 or a Float64 can alias a different neighbour.
fn reads_equal(a: f64, b: f64) -> bool {
    (a as f32) == (b as f32)
}

/// Scans `bands` of `r` once (with Cancel checks and at most 8 KiB of occupancy state) to count
/// rounded and clipped cells and pick or validate the NoData value for `target`.
pub(super) fn plan_export(
    r: &Raster,
    bands: &[usize],
    alpha_band: Option<usize>,
    alpha_replaces_nodata: bool,
    target: PixelType,
    explicit_nodata: Option<f64>,
    wrap_err: fn(String) -> DataError,
) -> Result<ExportSummary> {
    if let Some(nd) = explicit_nodata {
        if alpha_replaces_nodata {
            return Err(wrap_err("a GeoTIFF with an alpha channel uses alpha for empty pixels, not noData".into()));
        }
        if !target.holds_nodata(nd) {
            return Err(wrap_err(target.nodata_refusal(nd)));
        }
    }
    let src_opaque = super::alpha_max(&r.data_type);
    let dst_opaque = target.alpha_max();
    let scale_alpha = alpha_band.is_some() && src_opaque != dst_opaque;
    let float_target = target.is_float();
    let track_auto = !alpha_replaces_nodata && explicit_nodata.is_none();

    let mut used_u8 = [0u64; 4];
    let mut used_16 =
        if track_auto && matches!(target, PixelType::UInt16 | PixelType::Int16 | PixelType::Int32) { vec![0u64; 1024] } else { Vec::new() };
    let mut orig_hit = false;
    let orig_fits = r.nodata.filter(|&d| target.holds_nodata(d));
    let mut i32_cand_hit = [false; INT32_CANDIDATES.len()];
    let mut f32_cand_hit = [false; FLOAT32_CANDIDATES.len()];

    let mut valid_cells = 0u64;
    let mut rounded_cells = 0u64;
    let mut max_round = 0.0f64;
    let mut clipped_cells = 0u64;
    let mut has_invalid = false;
    let mut nodata_collisions = 0u64;
    let mut seen = 0usize;
    let mut nodata_as_colour = 0u64;
    // The colour (or grey) bands alpha marks: a pixel with one of them empty is written see-through.
    let colour: Vec<&[f32]> = if alpha_replaces_nodata {
        bands.iter().filter(|&&b| alpha_band != Some(b)).filter_map(|&b| r.bands.get(b)).map(|b| b.data.as_slice()).collect()
    } else {
        Vec::new()
    };

    for &bi in bands {
        let band = r.bands.get(bi).ok_or_else(|| wrap_err(format!("the raster has no band {}", bi + 1)))?;
        let is_alpha = alpha_band == Some(bi);
        // Floats written as floats, with no alpha and a no-data value to find: nothing is rounded
        // or clipped, so only what is used is looked for, a run at a time.
        if float_target && track_auto && alpha_band.is_none() {
            let orig = orig_fits.map_or(f32::NAN, |o| o as f32);
            let cands = FLOAT32_CANDIDATES.map(|c| f64::from(c) as f32);
            for run in band.data.chunks(1 << 20) {
                crate::progress::check()?;
                let (mut valid, mut at_orig, mut at_cand) = (0u32, false, [false; FLOAT32_CANDIDATES.len()]);
                for &v in run {
                    let ok = r.is_valid(v);
                    valid += u32::from(ok);
                    at_orig |= ok & (v == orig);
                    for (hit, c) in at_cand.iter_mut().zip(&cands) {
                        *hit |= ok & (v == *c);
                    }
                }
                valid_cells += u64::from(valid);
                has_invalid |= (valid as usize) < run.len();
                orig_hit |= at_orig;
                f32_cand_hit.iter_mut().zip(at_cand).for_each(|(a, b)| *a |= b);
            }
            continue;
        }
        for (i, &v) in band.data.iter().enumerate() {
            if seen.is_multiple_of(1 << 20) {
                crate::progress::check()?;
            }
            seen += 1;
            let valid = if alpha_replaces_nodata && !is_alpha { v.is_finite() } else { r.is_valid(v) };
            if !valid {
                has_invalid = true;
                continue;
            }
            if alpha_replaces_nodata && !is_alpha && !r.is_valid(v) {
                nodata_as_colour += 1;
            }
            // Alpha over an empty colour cell is written 0 (see-through), as the writers do: nothing
            // of it is rounded or clipped.
            if is_alpha && colour.iter().any(|c| c.get(i).is_some_and(|x| !x.is_finite())) {
                valid_cells += 1;
                continue;
            }
            valid_cells += 1;
            // As the writers convert it: a float file's alpha divided in `f32` (unclamped, as
            // before), an integer file's rescaled by [`rescale_alpha`].
            let (d, alpha_clipped) = if is_alpha && scale_alpha {
                if float_target { (f64::from(v / src_opaque), false) } else { rescale_alpha(f64::from(v), src_opaque, dst_opaque) }
            } else {
                (f64::from(v), false)
            };
            let out_val = if let Some((lo, hi)) = target.int_range() {
                let rounded = d.round();
                let clamped = rounded.clamp(lo, hi);
                if alpha_clipped || clamped != rounded {
                    clipped_cells += 1;
                } else if rounded != d {
                    rounded_cells += 1;
                    let diff = (rounded - d).abs();
                    if diff > max_round {
                        max_round = diff;
                    }
                }
                clamped
            } else {
                d
            };
            if let Some(nd) = explicit_nodata {
                if reads_equal(out_val, nd) {
                    nodata_collisions += 1;
                }
            } else if track_auto {
                match target {
                    PixelType::UInt8 => {
                        let idx = out_val as usize;
                        if let Some(word) = used_u8.get_mut(idx / 64) {
                            *word |= 1u64 << (idx % 64);
                        }
                    }
                    PixelType::UInt16 => {
                        let idx = out_val as usize;
                        if let Some(word) = used_16.get_mut(idx / 64) {
                            *word |= 1u64 << (idx % 64);
                        }
                    }
                    PixelType::Int16 => {
                        let idx = (out_val as i32 - i32::from(i16::MIN)) as usize;
                        if let Some(word) = used_16.get_mut(idx / 64) {
                            *word |= 1u64 << (idx % 64);
                        }
                    }
                    PixelType::Int32 => {
                        let iv = out_val as i32;
                        if orig_fits.is_some_and(|o| reads_equal(o, out_val)) {
                            orig_hit = true;
                        }
                        for (hit, &cand) in i32_cand_hit.iter_mut().zip(&INT32_CANDIDATES) {
                            if reads_equal(f64::from(cand), out_val) {
                                *hit = true;
                            }
                        }
                        if (INT32_FALLBACK_BASE..INT32_FALLBACK_BASE + 65_536).contains(&iv) {
                            let idx = (iv - INT32_FALLBACK_BASE) as usize;
                            if let Some(word) = used_16.get_mut(idx / 64) {
                                *word |= 1u64 << (idx % 64);
                            }
                        }
                    }
                    PixelType::Float32 | PixelType::Float64 => {
                        if orig_fits.is_some_and(|o| reads_equal(o, out_val)) {
                            orig_hit = true;
                        }
                        for (hit, &cand) in f32_cand_hit.iter_mut().zip(&FLOAT32_CANDIDATES) {
                            if reads_equal(f64::from(cand), out_val) {
                                *hit = true;
                            }
                        }
                    }
                }
            }
        }
    }

    let bit_used = |bits: &[u64], idx: usize| bits.get(idx / 64).is_some_and(|w| (w >> (idx % 64)) & 1 == 1);
    let orig_used = |orig: f64| -> bool {
        match target {
            PixelType::UInt8 => bit_used(&used_u8, orig as usize),
            PixelType::UInt16 => bit_used(&used_16, orig as usize),
            PixelType::Int16 => bit_used(&used_16, (orig as i32 - i32::from(i16::MIN)) as usize),
            PixelType::Int32 | PixelType::Float32 | PixelType::Float64 => orig_hit,
        }
    };

    let (written_nodata, nodata_fitted) = if alpha_replaces_nodata {
        (None, false)
    } else if let Some(nd) = explicit_nodata {
        (Some(if nd == 0.0 { 0.0 } else { nd }), false)
    } else if r.nodata.is_none() && !has_invalid {
        (None, false)
    } else if let Some(orig) = orig_fits.filter(|&o| !orig_used(o)) {
        (Some(if orig == 0.0 { 0.0 } else { orig }), false)
    } else if target.is_float() && r.nodata.is_none() {
        // Float types keep NaN for empty pixels when no numeric NoData was declared.
        (None, false)
    } else {
        let chosen = match target {
            PixelType::UInt8 => {
                if !bit_used(&used_u8, 0) {
                    Some(0.0)
                } else if !bit_used(&used_u8, 255) {
                    Some(255.0)
                } else {
                    (1..=254usize).rev().find(|&i| !bit_used(&used_u8, i)).map(|i| i as f64)
                }
            }
            PixelType::UInt16 => {
                if !bit_used(&used_16, 0) {
                    Some(0.0)
                } else if !bit_used(&used_16, 65_535) {
                    Some(65_535.0)
                } else {
                    (1..=65_534usize).rev().find(|&i| !bit_used(&used_16, i)).map(|i| i as f64)
                }
            }
            PixelType::Int16 => {
                let free = |v: i16| !bit_used(&used_16, (i32::from(v) - i32::from(i16::MIN)) as usize);
                [i16::MIN, i16::MAX, -9999, 0]
                    .into_iter()
                    .find(|&v| free(v))
                    .or_else(|| (i16::MIN..=i16::MAX).find(|&v| free(v)))
                    .map(f64::from)
            }
            PixelType::Int32 => INT32_CANDIDATES
                .iter()
                .zip(&i32_cand_hit)
                .find(|&(_, &hit)| !hit)
                .map(|(&c, _)| f64::from(c))
                .or_else(|| (0..65_536usize).find(|&i| !bit_used(&used_16, i)).map(|i| f64::from(INT32_FALLBACK_BASE + i as i32))),
            // Every candidate used: empty cells are NaN (below).
            PixelType::Float32 | PixelType::Float64 => {
                FLOAT32_CANDIDATES.iter().zip(&f32_cand_hit).find(|&(_, &hit)| !hit).map(|(&c, _)| f64::from(c))
            }
        };
        match chosen {
            Some(c) => (Some(c), true),
            None if target.is_float() || !has_invalid => (None, true),
            None => {
                // Int32 looks only at a few candidates and a window of 65,536 values, not all 2^32.
                let what = if target == PixelType::Int32 {
                    "the Int32 values tried for NoData are all used by valid cells".to_string()
                } else {
                    format!("all {} values are used by valid cells, so none is left for NoData", target.name())
                };
                return Err(wrap_err(format!("{what}; pass \"noData\" to choose one or export a wider dataType")));
            }
        }
    };

    Ok(ExportSummary {
        data_type: target,
        bands: bands.to_vec(),
        valid_cells,
        rounded_cells,
        max_round,
        clipped_cells,
        original_nodata: r.nodata,
        written_nodata,
        nodata_fitted,
        nodata_explicit: explicit_nodata.is_some(),
        nodata_collisions,
        empty_cells: has_invalid,
        nodata_as_colour,
    })
}

/// Whether a band holds classes: it names them, or holds a few distinct values. Their codes don't
/// change smoothly, so they take no predictor (see the module's notes).
pub(super) fn few_classes(b: &super::Band) -> bool {
    !b.classes.is_empty() || b.stats.categories.as_ref().is_some_and(|c| c.len() <= 64)
}

/// Whether a band of a few whole numbers, unnamed, written as bytes in rows of `w`, compresses
/// as well as values (differences, [`super::deflate`]) as it does as classes (no predictor, a match
/// search), within 5%: tried on up to 64 rows (no more than 1 MiB), up to eight runs of rows
/// across it. A hillshade of gentle terrain has a few dozen shades that change most pixels: as
/// values it comes out a quarter smaller and twenty times as fast. Classes in patches, or in a
/// pattern, stay classes. Only how the band is compressed follows from this, not what it is.
pub(super) fn steps(r: &Raster, b: &super::Band, w: usize, written_nodata: Option<f64>) -> bool {
    let rows = if w == 0 || !b.classes.is_empty() { 0 } else { b.data.len() / w };
    // Skip bands whose single row already exceeds 1 MiB, so planning never allocates wide-row
    // scratch before the strip writer checks the job's memory allowance.
    let take = ((1usize << 20) / w.max(1)).min(64).min(rows);
    if take == 0 {
        return false;
    }
    let groups = take.div_ceil(8);
    let run = take / groups;
    let mut raw = Vec::with_capacity(groups * run * w);
    let fill = written_nodata.map_or(0, |d| d as u8);
    for g in 0..groups {
        let y = if groups > 1 { g * (rows - run) / (groups - 1) } else { 0 };
        let cells = b.data.get(y * w..(y + run) * w).unwrap_or_default();
        raw.extend(cells.iter().map(|v| if r.is_valid(*v) { v.round().clamp(0.0, 255.0) as u8 } else { fill }));
    }
    let mut scratch = super::deflate::Scratch::default();
    let classes =
        super::deflate::compress_zlib(&raw, super::deflate::Layout { line: w, predictor: 1, sample_bytes: 1 }, &mut scratch).len();
    let mut row = Vec::new();
    predict_rows(&mut raw, w, 1, Sample::UInt8, 2, &mut row);
    let values = super::deflate::compress_zlib(&raw, super::deflate::Layout { line: w, predictor: 2, sample_bytes: 1 }, &mut scratch).len();
    (values as u64).saturating_mul(20) <= (classes as u64).saturating_mul(21)
}

/// Whether a band is compressed as classes: named classes, or a few whole numbers that don't
/// compress as well as values ([`steps`], tried only on bytes).
pub(super) fn compressed_as_classes(r: &Raster, b: &super::Band, w: usize, bytes: bool, written_nodata: Option<f64>) -> bool {
    !b.classes.is_empty() || (few_classes(b) && !(bytes && steps(r, b, w, written_nodata)))
}

/// What goes into the file: which bands, as what.
struct Plan {
    bands: Vec<usize>,
    sample: Sample,
    rgb: bool,
    /// Which of `bands` is alpha, if one is.
    alpha: Option<usize>,
    /// The no-data value written into the file (for whole-number samples, and float samples).
    nodata: Option<f64>,
    /// The colour table of a palette raster, whose pixels are indexes.
    palette: Option<Vec<[u8; 4]>>,
    /// Classes (a palette's, or few whole numbers): overviews take a pixel, never an average.
    categorical: bool,
    /// Classes of a few whole numbers that compress as well as values ([`steps`]): written with a
    /// predictor.
    stepped: bool,
    /// Grey with 0 as white ([`Raster::white_is_zero`]).
    white_is_zero: bool,
    /// Rescale alpha to an integer sample's opaque value: for an explicit `dataType` or `noData`
    /// ([`plan_with`]), and for a float raster's colour or grey alpha; otherwise the default
    /// keeps alpha as it was written before.
    scale_alpha: bool,
}

/// Whether band `b` holds whole numbers of a 16-bit type, and its no-data value (if any) is one.
/// Listens for Cancel.
fn fits_shorts(r: &Raster, b: usize) -> Result<bool> {
    let Some(band) = r.bands.get(b) else { return Ok(false) };
    let s = &band.stats;
    let nodata_ok = r.nodata.is_none_or(|d| (0.0..=65_535.0).contains(&d) && d.fract() == 0.0);
    let stats_fit = r.data_type == "UInt16" && nodata_ok && ((s.min >= 0.0 && s.max <= 65_535.0) || s.count == 0);
    Ok(stats_fit && whole_cells(r, b, 65_535.0)?)
}

/// Chooses the file's samples like [`super::geotiff::write`] does, except for a colour cell with
/// no value under an opaque alpha: it is written see-through here (its alpha 0), not as floats
/// there. A colour raster's colour bands are written (as bytes when they are bytes, alpha kept),
/// otherwise `band` alone. 16-bit rasters stay 16-bit, and a grey byte raster is written as bytes
/// when no pixel needs a no-data value the bytes can't hold. Grey with alpha keeps both bands; a palette raster keeps its colour table.
fn plan(r: &Raster, band: usize) -> Result<Plan> {
    plan_inner(r, band, true)
}

/// The no-data value of `r` when whole-number samples up to `max` hold it.
fn int_nodata(r: &Raster, max: f64) -> Option<f64> {
    r.nodata.filter(|d| (0.0..=max).contains(d) && d.fract() == 0.0).map(|d| f64::from(d as u16))
}

/// The whole-number type of a set of bands: 16-bit when that is what they are, else bytes; none
/// when they are written as floats.
fn sample_of(r: &Raster, bands: &[usize]) -> Result<Option<Sample>> {
    Ok(if r.data_type == "UInt16" && every_band(bands, |b| fits_shorts(r, b))? {
        Some(Sample::UInt16)
    } else if every_band(bands, |b| fits_bytes(r, b))? {
        Some(Sample::UInt8)
    } else {
        None
    })
}

/// `bands` of `r` as a colour image: red, green and blue first, the last one alpha with
/// `has_alpha`.
fn colour_plan(r: &Raster, bands: Vec<usize>, has_alpha: bool) -> Result<Plan> {
    let color_bands = bands.get(..bands.len().saturating_sub(usize::from(has_alpha))).unwrap_or_default();
    let mut plan = Plan {
        sample: Sample::Float32,
        rgb: true,
        alpha: has_alpha.then_some(color_bands.len()),
        nodata: r.nodata,
        palette: None,
        categorical: false,
        stepped: false,
        white_is_zero: false,
        scale_alpha: false,
        bands: Vec::new(),
    };
    // Written as whole numbers, a float or signed byte raster's alpha moves to their scale.
    let moves_alpha = has_alpha && alpha_below_bytes(r);
    // An alpha band that can't share the colour bands' type keeps its place in a float file rather
    // than being dropped.
    let mut whole = sample_of(r, &bands)?;
    if whole.is_some()
        && moves_alpha
        && let Some(a) = bands.last()
        && alpha_byte_hits_no_data(r, *a)?
    {
        whole = None;
    }
    if let Some(sample) = whole {
        let nodata = int_nodata(r, if sample == Sample::UInt8 { 255.0 } else { 65_535.0 });
        // Pixels with no value need a way to say so: alpha (see-through, in tile_samples), or a
        // no-data value the samples hold. Otherwise they are written as floats, with NaN.
        let n = r.width as usize * r.height as usize;
        let holes = color_bands.iter().any(|b| r.bands.get(*b).is_some_and(|band| band.stats.count < n));
        if has_alpha || !holes || nodata.is_some() {
            (plan.sample, plan.nodata, plan.scale_alpha) = (sample, nodata, moves_alpha);
        }
    }
    plan.bands = bands;
    Ok(plan)
}

fn plan_inner(r: &Raster, band: usize, probe_steps: bool) -> Result<Plan> {
    let int_nodata = |max: f64| int_nodata(r, max);
    let sample_of = |bands: &[usize]| sample_of(r, bands);
    if matches!(r.color, ColorHint::Rgb { .. }) && r.bands.len() >= 3 {
        // A fourth band is alpha only when the raster says so (RGB and near-infrared isn't).
        let has_alpha = r.bands.len() >= 4 && matches!(r.color, ColorHint::Rgb { alpha: true });
        let rgbi = r.bands.len() == 4 && !has_alpha;
        return colour_plan(r, (0..if has_alpha || rgbi { 4 } else { 3 }).collect(), has_alpha);
    }
    if matches!(r.color, ColorHint::GrayAlpha) && r.bands.len() >= 2 {
        // As [`colour_plan`]: the alpha moves to the whole numbers' scale.
        let moves_alpha = alpha_below_bytes(r);
        let mut whole = sample_of(&[0, 1])?;
        if whole.is_some() && moves_alpha && alpha_byte_hits_no_data(r, 1)? {
            whole = None;
        }
        let sample = whole.unwrap_or(Sample::Float32);
        let max = if sample == Sample::UInt8 { 255.0 } else { 65_535.0 };
        let nodata = if sample.is_float() { r.nodata } else { int_nodata(max) };
        return Ok(Plan {
            bands: vec![0, 1],
            sample,
            rgb: false,
            alpha: Some(1),
            nodata,
            palette: None,
            categorical: false,
            stepped: false,
            white_is_zero: r.white_is_zero,
            scale_alpha: moves_alpha && !sample.is_float(),
        });
    }
    let b = r.bands.get(band).ok_or_else(|| err(format!("the raster has no band {}", band + 1)))?;
    if let ColorHint::Palette(colors) = &r.color {
        // Whole numbers (the band's categories), not just a byte type: an index of 1.5 isn't a class.
        let whole = b.stats.categories.is_some() || b.stats.count == 0;
        if band != 0 || !whole || !fits_bytes(r, 0)? {
            return Err(err("a palette raster's indexes must be whole numbers from 0 to 255 to keep its colour table"));
        }
        // Pixels with no value (a warp's collar) take an index the raster doesn't use, as its
        // no-data value, so no class is invented for them.
        let n = r.width as usize * r.height as usize;
        let unused = || (0..=255u16).find(|v| !b.stats.categories.as_ref().is_some_and(|c| c.contains(&f64::from(*v)))).map(f64::from);
        let nodata = int_nodata(255.0).or_else(|| if b.stats.count < n { unused() } else { None });
        if nodata.is_none() && b.stats.count < n {
            return Err(err("the palette's 256 indexes are all used, so none is left for the cells with no value"));
        }
        return Ok(Plan {
            bands: vec![0],
            sample: Sample::UInt8,
            rgb: false,
            alpha: None,
            nodata,
            palette: Some(colors.clone()),
            categorical: true,
            stepped: false,
            white_is_zero: false,
            scale_alpha: false,
        });
    }
    let all_valid = b.stats.count == r.width as usize * r.height as usize;
    let sample = match sample_of(&[band])? {
        Some(Sample::UInt8) if r.data_type == "UInt8" && (int_nodata(255.0).is_some() || all_valid) => Sample::UInt8,
        Some(Sample::UInt16) if int_nodata(65_535.0).is_some() || all_valid => Sample::UInt16,
        _ => Sample::Float32,
    };
    let max = if sample == Sample::UInt8 { 255.0 } else { 65_535.0 };
    let nodata = if sample.is_float() { r.nodata } else { int_nodata(max) };
    // A few distinct whole numbers are classes; photographs and rasters with a range are not.
    let categorical = !b.classes.is_empty() || (!sample.is_float() && few_classes(b));
    let stepped = probe_steps && categorical && sample == Sample::UInt8 && steps(r, b, r.width as usize, nodata);
    Ok(Plan {
        bands: vec![band],
        sample,
        rgb: false,
        alpha: None,
        nodata,
        palette: None,
        categorical,
        stepped,
        white_is_zero: r.white_is_zero,
        scale_alpha: false,
    })
}

/// Builds a COG [`Plan`] for an explicit `dataType` or `noData` choice, returning both the plan
/// and its [`ExportSummary`].
fn plan_with(r: &Raster, band: usize, options: ExportOptions) -> Result<(Plan, ExportSummary)> {
    let default_target = || -> Result<PixelType> { Ok(plan_inner(r, band, false)?.sample) };
    if matches!(r.color, ColorHint::Rgb { .. }) && r.bands.len() >= 3 {
        let has_alpha = r.bands.len() >= 4 && matches!(r.color, ColorHint::Rgb { alpha: true });
        let rgbi = r.bands.len() == 4 && !has_alpha;
        let bands: Vec<usize> = (0..if has_alpha || rgbi { 4 } else { 3 }).collect();
        let target = match options.data_type {
            Some(dt) => dt,
            None => default_target()?,
        };
        if has_alpha && target.is_signed_int() {
            return Err(err(format!(
                "a raster with an alpha channel cannot be exported as {} (use UInt8, UInt16, Float32 or Float64)",
                target.name()
            )));
        }
        let alpha = has_alpha.then_some(3);
        let summary = plan_export(r, &bands, alpha, has_alpha, target, options.nodata, err)?;
        return Ok((
            Plan {
                bands,
                sample: target,
                rgb: true,
                alpha,
                nodata: summary.written_nodata,
                palette: None,
                categorical: false,
                stepped: false,
                white_is_zero: false,
                scale_alpha: true,
            },
            summary,
        ));
    }
    if matches!(r.color, ColorHint::GrayAlpha) && r.bands.len() >= 2 {
        let target = match options.data_type {
            Some(dt) => dt,
            None => default_target()?,
        };
        if target.is_signed_int() {
            return Err(err(format!(
                "a raster with an alpha channel cannot be exported as {} (use UInt8, UInt16, Float32 or Float64)",
                target.name()
            )));
        }
        let bands = vec![0, 1];
        let summary = plan_export(r, &bands, Some(1), true, target, options.nodata, err)?;
        return Ok((
            Plan {
                bands,
                sample: target,
                rgb: false,
                alpha: Some(1),
                nodata: summary.written_nodata,
                palette: None,
                categorical: false,
                stepped: false,
                white_is_zero: r.white_is_zero,
                scale_alpha: true,
            },
            summary,
        ));
    }
    let b = r.bands.get(band).ok_or_else(|| err(format!("the raster has no band {}", band + 1)))?;
    if let ColorHint::Palette(colors) = &r.color {
        // As [`plan`]: an index past 255 (a 16-bit palette's) or of 1.5 has no place in a byte's
        // table. A raster not measured yet (no statistics) has its cells looked at instead.
        let byte_index = |v: &f32| !r.is_valid(*v) || (v.fract() == 0.0 && (0.0..=255.0).contains(v));
        let measured_whole = || -> Result<bool> {
            for chunk in b.data.chunks(1 << 20) {
                crate::progress::check()?;
                if !chunk.iter().all(byte_index) {
                    return Ok(false);
                }
            }
            Ok(true)
        };
        let whole = b.stats.categories.is_some() || (b.stats.count == 0 && measured_whole()?);
        if band != 0 || !whole || !fits_bytes(r, 0)? {
            return Err(err("a palette raster's indexes must be whole numbers from 0 to 255 to keep its colour table"));
        }
        let target = options.data_type.unwrap_or(PixelType::UInt8);
        if target != PixelType::UInt8 {
            return Err(err(format!("a palette raster keeps its colour table only as UInt8, not {}", target.name())));
        }
        let summary = plan_export(r, &[0], None, false, PixelType::UInt8, options.nodata, err)?;
        return Ok((
            Plan {
                bands: vec![0],
                sample: PixelType::UInt8,
                rgb: false,
                alpha: None,
                nodata: summary.written_nodata,
                palette: Some(colors.clone()),
                categorical: true,
                stepped: false,
                white_is_zero: false,
                scale_alpha: true,
            },
            summary,
        ));
    }
    let target = match options.data_type {
        Some(dt) => dt,
        None => default_target()?,
    };
    let bands = vec![band];
    let summary = plan_export(r, &bands, None, false, target, options.nodata, err)?;
    let categorical = !b.classes.is_empty() || (!target.is_float() && few_classes(b));
    let stepped = categorical && target == Sample::UInt8 && steps(r, b, r.width as usize, summary.written_nodata);
    Ok((
        Plan {
            bands,
            sample: target,
            rgb: false,
            alpha: None,
            nodata: summary.written_nodata,
            palette: None,
            categorical,
            stepped,
            white_is_zero: r.white_is_zero,
            scale_alpha: true,
        },
        summary,
    ))
}

/// The bands [`write`] keeps of `r` with `band` asked for, 0-based: the colour bands, grey and
/// alpha, or `band` alone; an error when it can't write `r`.
pub fn bands_written(r: &Raster, band: usize) -> Result<Vec<usize>> {
    // Only a palette raster is refused for its values.
    if matches!(r.color, ColorHint::Palette(_)) {
        return plan_inner(r, band, false).map(|p| p.bands);
    }
    written_bands(r, band)
}

/// One image of the file: the full one (factor 1) or an overview.
struct Level {
    w: u32,
    h: u32,
    /// Full-image pixels along a side of one of this image's pixels.
    factor: usize,
    across: u32,
    down: u32,
}

impl Level {
    fn new(w: u32, h: u32, factor: usize) -> Level {
        Level { w, h, factor, across: w.div_ceil(TILE), down: h.div_ceil(TILE) }
    }
    fn tiles(&self) -> usize {
        self.across as usize * self.down as usize
    }
}

/// The mean of the pixels of `plan`'s bands in the block of the full image that pixel (`ox`, `oy`)
/// of a level with `factor` covers (the middle pixel, for classes); NaN where none is valid. A band
/// with alpha is weighted by it, so see-through pixels don't darken the colours of an overview.
fn block(r: &Raster, plan: &Plan, factor: usize, ox: usize, oy: usize, out: &mut [f32]) {
    let (w, h) = (r.width as usize, r.height as usize);
    let (x0, y0) = (ox * factor, oy * factor);
    let (x1, y1) = ((x0 + factor).min(w), (y0 + factor).min(h));
    // With an alpha band, alpha says which pixels have no value: a colour channel that equals the
    // no-data value (a black red channel, with no-data 0) is a real colour.
    // The alpha sample itself is valid as the raster says: an alpha equal to the no-data value
    // is drawn see-through on the map, so it becomes NaN here and is written as 0.
    let valid_in = |s: usize, v: f32| if plan.alpha.is_some_and(|a| a != s) { v.is_finite() } else { r.is_valid(v) };
    if factor == 1 || plan.categorical {
        // Classes are never averaged: an overview takes the pixel in the middle of its block.
        let (x, y) = (x0 + (x1 - x0) / 2, y0 + (y1 - y0) / 2);
        for (s, (o, &b)) in out.iter_mut().zip(&plan.bands).enumerate() {
            let v = r.bands.get(b).and_then(|band| band.data.get(y * w + x)).copied().unwrap_or(f32::NAN);
            *o = if valid_in(s, v) { v } else { f32::NAN };
        }
        return;
    }
    let alpha = plan.alpha.and_then(|a| r.bands.get(*plan.bands.get(a)?)).map(|b| b.data.as_slice());
    // A float alpha is opaque from 1 up, so each is clamped before the mean, or a see-through cell
    // beside an alpha of 255 would average to opaque, whatever type the file holds.
    let float_alpha = super::alpha_max(&r.data_type) == 1.0;
    let (least, most) = if float_alpha { (0.0, 1.0) } else { (f32::NEG_INFINITY, f32::INFINITY) };
    for (s, (o, &b)) in out.iter_mut().zip(&plan.bands).enumerate() {
        let Some(data) = r.bands.get(b).map(|b| &b.data) else {
            *o = f32::NAN;
            continue;
        };
        let weighted = alpha.filter(|_| plan.alpha != Some(s));
        let (mut sum, mut weight) = (0.0f64, 0.0f64);
        for y in y0..y1 {
            let (Some(row), arow) = (data.get(y * w + x0..y * w + x1), weighted.and_then(|a| a.get(y * w + x0..y * w + x1))) else {
                continue;
            };
            for (i, &v) in row.iter().enumerate() {
                // An alpha with no value is see-through: it counts as 0 and stays in the mean, so
                // a block half of it comes out half opaque, not opaque.
                let is_alpha = plan.alpha == Some(s);
                let v = match (is_alpha, r.is_valid(v)) {
                    (false, _) => v,
                    (true, true) => v.clamp(least, most),
                    (true, false) => 0.0,
                };
                if !is_alpha && !valid_in(s, v) {
                    continue;
                }
                let k = match arow {
                    Some(a) => a.get(i).copied().filter(|a| r.is_valid(*a)).map_or(0.0, |a| f64::from(a.clamp(least, most))),
                    None => 1.0,
                };
                sum += f64::from(v) * k;
                weight += k;
            }
        }
        *o = if weight > 0.0 { (sum / weight) as f32 } else { f32::NAN };
    }
}

/// The cells of a row of an overview of one band with no alpha, as [`block`] makes each: working
/// space kept from row to row.
#[derive(Default)]
struct RowMeans {
    sums: Vec<(f64, u32)>,
    out: Vec<f32>,
}

impl RowMeans {
    /// Row `oy`'s cells `cells`, inside the overview, of a level with `factor` of `data`, `r`'s band.
    /// Each cell's pixels are added in [`block`]'s order (by rows, left to right), so its mean is
    /// the same to the bit; NaN where none is valid.
    fn of(&mut self, r: &Raster, data: &[f32], categorical: bool, factor: usize, cells: Range<usize>, oy: usize) -> &[f32] {
        let (w, h) = (r.width as usize, r.height as usize);
        let (y0, y1) = (oy * factor, (oy * factor + factor).min(h));
        let (x0, x1) = (cells.start * factor, (cells.end * factor).min(w));
        let line = |y: usize| data.get(y * w + x0..y * w + x1).unwrap_or_default();
        self.out.clear();
        if factor == 1 || categorical {
            // The pixel in the middle of each block.
            let row = line(y0 + y1.saturating_sub(y0) / 2);
            let middle = |b: &[f32]| b.get(b.len() / 2).copied().filter(|v| r.is_valid(*v)).unwrap_or(f32::NAN);
            self.out.extend(row.chunks(factor).map(middle));
        } else {
            self.sums.clear();
            self.sums.resize(cells.len(), (0.0, 0));
            for y in y0..y1 {
                for ((sum, n), run) in self.sums.iter_mut().zip(line(y).chunks(factor)) {
                    for &v in run {
                        if r.is_valid(v) {
                            *sum += f64::from(v);
                            *n += 1;
                        }
                    }
                }
            }
            self.out.extend(self.sums.iter().map(|&(sum, n)| if n > 0 { (sum / f64::from(n)) as f32 } else { f32::NAN }));
        }
        &self.out
    }
}

/// A tile's samples, uncompressed and interleaved. Pixels past the image's edge, and pixels with
/// no valid value, are the no-data value (0 for bytes, NaN for floats, when there is none).
fn tile_samples(r: &Raster, plan: &Plan, lv: &Level, tx: u32, ty: u32) -> Vec<u8> {
    let spp = plan.bands.len();
    let t = TILE as usize;
    let bps = plan.sample.bytes();
    let mut raw = Vec::with_capacity(t * t * spp * bps);
    let pad = plan.nodata.unwrap_or(if plan.sample.is_float() { f64::NAN } else { 0.0 });
    let src_opaque = super::alpha_max(&r.data_type);
    let dst_opaque = plan.sample.alpha_max();
    let rescale = plan.scale_alpha && !plan.sample.is_float() && src_opaque != dst_opaque;
    // One Float32 band with no alpha is what its cells are, or their means, written as they are;
    // with a type chosen for the file, a mean that comes to its no-data value moves off it below.
    if let (Sample::Float32, None, [b], false) =
        (plan.sample, plan.alpha, plan.bands.as_slice(), plan.scale_alpha && plan.nodata.is_some() && lv.factor > 1)
        && let Some(band) = r.bands.get(*b)
    {
        let mut means = RowMeans::default();
        let ox = tx as usize * t;
        let across = (lv.w as usize).saturating_sub(ox).min(t);
        for oy in (0..t).map(|y| ty as usize * t + y) {
            let row = if oy < lv.h as usize { means.of(r, &band.data, plan.categorical, lv.factor, ox..ox + across, oy) } else { &[] };
            raw.extend(row.iter().flat_map(|v| if v.is_nan() { pad as f32 } else { *v }.to_le_bytes()));
            raw.extend(std::iter::repeat_n((pad as f32).to_le_bytes(), t - row.len()).flatten());
        }
        return raw;
    }
    let mut px = vec![f32::NAN; spp];
    for y in 0..t {
        let oy = ty as usize * t + y;
        for x in 0..t {
            let ox = tx as usize * t + x;
            if oy < lv.h as usize && ox < lv.w as usize {
                block(r, plan, lv.factor, ox, oy, &mut px);
            } else {
                px.fill(f32::NAN);
            }
            // A colour with no value is see-through, never a black pixel that reads as real; so is
            // an alpha with no value (NaN from [`block`], as the alpha equals the no-data value).
            if let Some(a) = plan.alpha
                && px.iter().any(|v| v.is_nan())
                && let Some(alpha) = px.get_mut(a)
            {
                *alpha = 0.0;
            }
            // A float file's alpha is opaque at 1: an integer raster's is divided by its opaque value.
            if plan.sample.is_float()
                && src_opaque != dst_opaque
                && let Some(alpha) = plan.alpha.and_then(|a| px.get_mut(a))
            {
                *alpha /= src_opaque;
            }
            for (s, v) in px.iter().enumerate() {
                let out_val = if v.is_nan() {
                    pad
                } else if rescale && plan.alpha == Some(s) {
                    // An explicit integer type: alpha moved to its opaque value, as `plan_export` counts it.
                    plan.sample.convert_value(rescale_alpha(f64::from(*v), src_opaque, dst_opaque).0)
                } else {
                    let out = plan.sample.convert_valid(*v);
                    // On the typed path only (the default keeps its overviews as before): an
                    // overview's mean can come to a no-data value fitted inside the full image's
                    // range, so it takes the nearest value that reads back as another, and the
                    // overview doesn't read as empty there. Classes are never averaged, and with
                    // alpha, alpha marks the empty pixels.
                    match (plan.nodata, plan.sample.int_range()) {
                        (Some(nd), Some((lo, hi)))
                            if plan.scale_alpha && !plan.categorical && plan.alpha.is_none() && lv.factor > 1 && out == nd =>
                        {
                            let step = |dir: f64| {
                                let mut v = nd + dir;
                                while reads_equal(v, nd) && (lo..=hi).contains(&v) {
                                    v += dir;
                                }
                                v
                            };
                            let up = step(1.0);
                            if up <= hi && !reads_equal(up, nd) { up } else { step(-1.0) }
                        }
                        // A float mean equal to NoData takes the next float up that reads back as another.
                        (Some(nd), None)
                            if plan.scale_alpha && !plan.categorical && plan.alpha.is_none() && lv.factor > 1 && reads_equal(out, nd) =>
                        {
                            let up = (nd as f32).next_up();
                            f64::from(if up.is_finite() { up } else { (nd as f32).next_down() })
                        }
                        _ => out,
                    }
                };
                plan.sample.write_sample(out_val, &mut raw);
            }
        }
    }
    raw
}

/// The TIFF predictor `plan`'s tiles are written with: none (1) for classes that repeat,
/// differences along the row (2) for whole numbers, the floating-point one (3) for floats.
fn predictor(plan: &Plan) -> u16 {
    predictor_of(plan.sample, plan.categorical && !plan.stepped)
}

/// The TIFF predictor for samples of type `sample`: none (1) for classes, differences along the row
/// (2) for whole numbers, the floating-point one (3) for floats.
fn predictor_of(sample: Sample, classes: bool) -> u16 {
    if classes {
        return 1;
    }
    if sample.is_float() { 3 } else { 2 }
}

/// Applies `plan`'s predictor to a tile's samples (as [`tile_samples`] makes them); `row` is
/// scratch space for the floating-point predictor's reordering.
fn predict(raw: &mut [u8], plan: &Plan, row: &mut Vec<u8>) {
    let line = TILE as usize * plan.bands.len() * plan.sample.bytes();
    predict_rows(raw, line, plan.bands.len(), plan.sample, predictor(plan), row);
}

/// Applies `predictor` to rows of `line` bytes each, `spp` samples of type `sample` to a pixel, one
/// row at a time; `row` is scratch space for differencing and the floating-point predictor's
/// reordering.
fn predict_rows(raw: &mut [u8], line: usize, spp: usize, sample: Sample, predictor: u16, row: &mut Vec<u8>) {
    let size = sample.bytes();
    // An image with no columns has no rows to predict (and `chunks_exact_mut` takes no zero).
    if line == 0 || predictor == 1 {
        return;
    }
    match (predictor, sample) {
        (2, Sample::UInt8) => {
            if row.len() < line {
                row.resize(line, 0);
            }
            let tmp = row.get_mut(..line).unwrap_or_default();
            let tail = line.saturating_sub(spp);
            for l in raw.chunks_exact_mut(line) {
                tmp.copy_from_slice(l);
                if let (Some(dst), Some(cur), Some(prev)) = (l.get_mut(spp..), tmp.get(spp..), tmp.get(..tail)) {
                    for (d, (&c, &p)) in dst.iter_mut().zip(cur.iter().zip(prev)) {
                        *d = c.wrapping_sub(p);
                    }
                }
            }
        }
        (2, Sample::UInt16 | Sample::Int16) => {
            for l in raw.chunks_exact_mut(line) {
                // Each 16-bit sample less the one a pixel before it, wrapping; last first, so each
                // takes away a value not yet changed.
                for i in (spp..l.len() / 2).rev() {
                    let word =
                        |s: &[u8], j: usize| s.get(2 * j..2 * j + 2).map_or(0, |b| u16::from_le_bytes(b.try_into().unwrap_or([0; 2])));
                    let v = word(l, i).wrapping_sub(word(l, i - spp));
                    if let Some(b) = l.get_mut(2 * i..2 * i + 2) {
                        b.copy_from_slice(&v.to_le_bytes());
                    }
                }
            }
        }
        (2, Sample::Int32) => {
            for l in raw.chunks_exact_mut(line) {
                // Each 32-bit sample less the one a pixel before it, wrapping; last first.
                for i in (spp..l.len() / 4).rev() {
                    let word =
                        |s: &[u8], j: usize| s.get(4 * j..4 * j + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap_or([0; 4])));
                    let v = word(l, i).wrapping_sub(word(l, i - spp));
                    if let Some(b) = l.get_mut(4 * i..4 * i + 4) {
                        b.copy_from_slice(&v.to_le_bytes());
                    }
                }
            }
        }
        (3, Sample::Float32) => {
            // The row's bytes regrouped by significance into 4 planes (MSB first), then differenced
            // directly back into `l` (TIFF Technical Note 3).
            let n = line / 4;
            if row.len() < line {
                row.resize(line, 0);
            }
            let tmp = row.get_mut(..line).unwrap_or_default();
            let tail = line.saturating_sub(spp);
            for l in raw.chunks_exact_mut(line) {
                let (p0, rest) = tmp.split_at_mut(n);
                let (p1, rest) = rest.split_at_mut(n);
                let (p2, p3) = rest.split_at_mut(n);
                for ((((&s, o0), o1), o2), o3) in l.as_chunks::<4>().0.iter().zip(p0).zip(p1).zip(p2).zip(p3) {
                    *o0 = s[3];
                    *o1 = s[2];
                    *o2 = s[1];
                    *o3 = s[0];
                }
                if let (Some(hd), Some(hs)) = (l.get_mut(..spp), tmp.get(..spp)) {
                    hd.copy_from_slice(hs);
                }
                if let (Some(dst), Some(cur), Some(prev)) = (l.get_mut(spp..), tmp.get(spp..), tmp.get(..tail)) {
                    for (d, (&c, &p)) in dst.iter_mut().zip(cur.iter().zip(prev)) {
                        *d = c.wrapping_sub(p);
                    }
                }
            }
        }
        (3, _) => {
            // General floating-point predictor (Float64): regroup by significance, then difference
            // directly back into `l` (TIFF Technical Note 3).
            let n = line / size;
            if row.len() < line {
                row.resize(line, 0);
            }
            let tmp = row.get_mut(..line).unwrap_or_default();
            let tail = line.saturating_sub(spp);
            for l in raw.chunks_exact_mut(line) {
                for (i, sample) in l.chunks_exact(size).enumerate() {
                    // Samples are little-endian: the last byte is the most significant.
                    for (k, b) in sample.iter().rev().enumerate() {
                        if let Some(o) = tmp.get_mut(k * n + i) {
                            *o = *b;
                        }
                    }
                }
                if let (Some(hd), Some(hs)) = (l.get_mut(..spp), tmp.get(..spp)) {
                    hd.copy_from_slice(hs);
                }
                if let (Some(dst), Some(cur), Some(prev)) = (l.get_mut(spp..), tmp.get(spp..), tmp.get(..tail)) {
                    for (d, (&c, &p)) in dst.iter_mut().zip(cur.iter().zip(prev)) {
                        *d = c.wrapping_sub(p);
                    }
                }
            }
        }
        _ => {}
    }
}

// TIFF field types.
const ASCII: u16 = 2;
const SHORT: u16 = 3;
const LONG: u16 = 4;
const DOUBLE: u16 = 12;
const LONG8: u16 = 16;

/// A directory entry; `patch` marks a tile (or strip) table, filled in after they are written.
pub(super) struct Entry {
    tag: u16,
    ty: u16,
    count: u64,
    data: Vec<u8>,
    patch: Option<bool>,
}

/// An entry of 16-bit values.
pub(super) fn shorts(tag: u16, v: &[u16]) -> Entry {
    Entry { tag, ty: SHORT, count: v.len() as u64, data: v.iter().flat_map(|x| x.to_le_bytes()).collect(), patch: None }
}

/// An entry of one 32-bit value.
pub(super) fn long(tag: u16, v: u32) -> Entry {
    Entry { tag, ty: LONG, count: 1, data: v.to_le_bytes().to_vec(), patch: None }
}

/// An entry of 64-bit floats.
pub(super) fn doubles(tag: u16, v: &[f64]) -> Entry {
    Entry { tag, ty: DOUBLE, count: v.len() as u64, data: v.iter().flat_map(|x| x.to_le_bytes()).collect(), patch: None }
}

/// An entry of text, NUL-terminated as TIFF ASCII is.
pub(super) fn ascii(tag: u16, s: &str) -> Entry {
    let mut data = s.as_bytes().to_vec();
    data.push(0);
    Entry { tag, ty: ASCII, count: data.len() as u64, data, patch: None }
}

/// A tile table of `n` zeros (offsets, or byte counts), to patch.
fn table(tag: u16, n: usize, big: bool, counts: bool) -> Entry {
    let width = if big { 8 } else { 4 };
    Entry { tag, ty: if big { LONG8 } else { LONG }, count: n as u64, data: vec![0; n * width], patch: Some(counts) }
}

/// The directory of image `i` (0 is the full one), entries in tag order. Georeferencing is on the
/// full image only, as GDAL writes it.
fn entries(r: &Raster, plan: &Plan, lv: &Level, first: bool, geo: &GeoKeys, big: bool) -> Vec<Entry> {
    let spp = plan.bands.len();
    let (bits, format) = plan.sample.tiff_type();
    let mut e = Vec::new();
    if !first {
        e.push(long(254, 1));
    }
    e.push(long(256, lv.w));
    e.push(long(257, lv.h));
    e.push(shorts(258, &vec![bits; spp]));
    e.push(shorts(259, &[8]));
    e.push(shorts(
        262,
        &[if plan.palette.is_some() {
            3
        } else if plan.rgb {
            2
        } else if plan.white_is_zero {
            0
        } else {
            1
        }],
    ));
    e.push(shorts(277, &[spp as u16]));
    e.push(shorts(284, &[1]));
    e.push(shorts(317, &[predictor(plan)]));
    if let Some(colors) = &plan.palette {
        e.push(color_map(colors));
    }
    e.push(long(322, TILE));
    e.push(long(323, TILE));
    e.push(table(324, lv.tiles(), big, false));
    e.push(table(325, lv.tiles(), big, true));
    // Samples past the colour or grey ones: alpha, or nothing said of them (an RGB and
    // near-infrared image's fourth, a stream's further bands).
    let base = if plan.rgb { 3 } else { 1 };
    if spp > base {
        let extra: Vec<u16> = (base..spp).map(|i| if plan.alpha == Some(i) { 2 } else { 0 }).collect();
        e.push(shorts(338, &extra));
    }
    e.push(shorts(339, &vec![format; spp]));
    if first {
        let n = r.width as usize * r.height as usize;
        let nodata = match (plan.sample.is_float(), plan.nodata) {
            // Alpha says which pixels have no value; a no-data tag would make readers that apply it
            // per channel take a real colour (a black red channel) for an empty one.
            _ if plan.alpha.is_some() => None,
            (false, nd) => nd.map(|d| plan.sample.format_nodata_tag(d)),
            (true, Some(d)) => Some(plan.sample.format_nodata_tag(d)),
            // NaN marks the pixels with no value; say so for readers that don't assume it.
            (true, None) => plan.bands.iter().any(|b| r.bands.get(*b).is_some_and(|b| b.stats.count < n)).then(|| "nan".to_string()),
        };
        e.extend(geo_entries(r, geo, &plan.bands, nodata));
    }
    e
}

/// The full image's tags past its layout, in tag order: who holds the rights, where it lies, the
/// names of the bands written as samples (`written`) and the first one's class names, and
/// `nodata`, the value that marks pixels with none.
pub(super) fn geo_entries(r: &Raster, geo: &GeoKeys, written: &[usize], nodata: Option<String>) -> Vec<Entry> {
    let mut e = Vec::new();
    if let Some(c) = r.copyright.as_deref().map(super::tag_text).filter(|c| !c.is_empty()) {
        e.push(ascii(33432, &c));
    }
    let gt = r.transform;
    e.push(doubles(33550, &[gt.pixel_width.abs(), gt.pixel_height.abs(), 0.0]));
    e.push(doubles(33922, &[0.0, 0.0, 0.0, gt.origin_x, gt.origin_y, 0.0]));
    e.push(shorts(34735, &geo.keys));
    if let Some(d) = &geo.custom {
        if !d.doubles.is_empty() {
            e.push(doubles(34736, &d.doubles));
        }
        if !d.ascii.is_empty() {
            e.push(ascii(34737, &d.ascii));
        }
    }
    // The written bands' names and the first one's class names, so a reopened window keeps them (a
    // band keeping its number has no name to write).
    if let Some(xml) = super::gdal_metadata_of(r, written) {
        e.push(ascii(42112, &xml));
    }
    if let Some(nd) = nodata {
        e.push(ascii(42113, &nd));
    }
    e
}

/// Where a tile table's values go in the file.
struct Patch {
    level: usize,
    counts: bool,
    at: u64,
}

/// The file up to its first tile, and where the tile tables are.
struct Head {
    bytes: Vec<u8>,
    patches: Vec<Patch>,
}

/// Lays out the header, every directory (chained, one after another), then their out-of-line values.
fn build_head(levels: &[Vec<Entry>], big: bool) -> Head {
    let hdr = if big { 16u64 } else { 8 };
    let inline = if big { 8 } else { 4 };
    let ifd_len = |n: usize| -> u64 { if big { 8 + 20 * n as u64 + 8 } else { 2 + 12 * n as u64 + 4 } };
    let mut starts = Vec::with_capacity(levels.len());
    let mut cursor = hdr;
    for l in levels {
        starts.push(cursor);
        cursor += ifd_len(l.len());
    }
    let ext_base = cursor;
    let mut out = Vec::new();
    if big {
        out.extend_from_slice(&[b'I', b'I', 43, 0, 8, 0, 0, 0]);
        out.extend_from_slice(&starts.first().copied().unwrap_or(0).to_le_bytes());
    } else {
        out.extend_from_slice(&[b'I', b'I', 42, 0]);
        out.extend_from_slice(&(starts.first().copied().unwrap_or(0) as u32).to_le_bytes());
    }
    let mut ext: Vec<u8> = Vec::new();
    let mut patches = Vec::new();
    for (i, l) in levels.iter().enumerate() {
        if big {
            out.extend_from_slice(&(l.len() as u64).to_le_bytes());
        } else {
            out.extend_from_slice(&(l.len() as u16).to_le_bytes());
        }
        for e in l {
            out.extend_from_slice(&e.tag.to_le_bytes());
            out.extend_from_slice(&e.ty.to_le_bytes());
            if big {
                out.extend_from_slice(&e.count.to_le_bytes());
            } else {
                out.extend_from_slice(&(e.count as u32).to_le_bytes());
            }
            let value_at = out.len() as u64;
            let at = if e.data.len() <= inline {
                out.extend_from_slice(&e.data);
                out.resize(out.len() + (inline - e.data.len()), 0);
                value_at
            } else {
                if ext.len() % 2 == 1 {
                    ext.push(0);
                }
                let off = ext_base + ext.len() as u64;
                ext.extend_from_slice(&e.data);
                if big {
                    out.extend_from_slice(&off.to_le_bytes());
                } else {
                    out.extend_from_slice(&(off as u32).to_le_bytes());
                }
                off
            };
            if let Some(counts) = e.patch {
                patches.push(Patch { level: i, counts, at });
            }
        }
        let next = starts.get(i + 1).copied().unwrap_or(0);
        if big {
            out.extend_from_slice(&next.to_le_bytes());
        } else {
            out.extend_from_slice(&(next as u32).to_le_bytes());
        }
    }
    out.extend_from_slice(&ext);
    // Tiles start on an 8-byte boundary.
    out.resize(out.len().next_multiple_of(8), 0);
    Head { bytes: out, patches }
}

/// Whether `r` lies on the ground as a GeoTIFF's tags can say it.
fn check_placed(r: &Raster) -> Result<()> {
    // A scan's place is only where it was laid on the view: not coordinates to write into a file.
    r.require_coordinates().map_err(missing_georeferencing)?;
    let gt = r.transform;
    if gt.pixel_height > 0.0 || gt.pixel_width < 0.0 {
        return Err(err("only north-up rasters can be exported for now"));
    }
    Ok(())
}

/// Writes a raster as a cloud-optimised GeoTIFF into `out` (which must be empty: offsets are from
/// its start). `band` (0-based) is the band of a raster that isn't a colour one.
pub fn write_to<W: Write + Seek>(r: &Raster, band: usize, flavour: Flavour, out: &mut W) -> Result<CogInfo> {
    check_placed(r)?;
    let plan = plan(r, band)?;
    write_plan_to(r, &plan, flavour, out)
}

/// [`write_to`] with an explicit pixel type and/or NoData value, returning the file info and the
/// conversion summary.
pub fn write_to_as<W: Write + Seek>(
    r: &Raster,
    band: usize,
    options: ExportOptions,
    flavour: Flavour,
    out: &mut W,
) -> Result<(CogInfo, ExportSummary)> {
    check_placed(r)?;
    let (plan, summary) = plan_with(r, band, options)?;
    let info = write_plan_to(r, &plan, flavour, out)?;
    Ok((info, summary))
}

fn write_plan_to<W: Write + Seek>(r: &Raster, plan: &Plan, flavour: Flavour, out: &mut W) -> Result<CogInfo> {
    let geo = geo_keys(r)?;
    let spp = plan.bands.len();
    let bps = plan.sample.bytes();

    let mut levels = vec![Level::new(r.width, r.height, 1)];
    while let Some(last) = levels.last().filter(|l| l.w.max(l.h) > TILE) {
        if levels.len() >= MAX_LEVELS {
            return Err(err("too many overviews"));
        }
        let (w, h, f) = (last.w.div_ceil(2), last.h.div_ceil(2), last.factor * 2);
        levels.push(Level::new(w, h, f));
    }

    let layout = super::deflate::Layout { line: TILE as usize * spp * bps, predictor: predictor(plan), sample_bytes: bps };
    // The worst a file can come to: every tile uncompressed plus worst-case Deflate framing,
    // headers and tile tables.
    let tiles: usize = levels.iter().map(Level::tiles).sum();
    let raw = (tiles as u64).saturating_mul((TILE as u64 * TILE as u64) * (spp * bps) as u64);
    let overhead = super::deflate::worst_overhead(tiles as u64, raw, (tiles as u64).saturating_mul(u64::from(TILE)), layout);
    let worst = raw.saturating_add(overhead).saturating_add(tiles as u64 * 64).saturating_add(1 << 20);
    let big = match flavour {
        Flavour::Auto => worst >= u64::from(u32::MAX),
        Flavour::Classic => false,
        Flavour::Big => true,
    };

    let ifds: Vec<Vec<Entry>> = levels.iter().enumerate().map(|(i, lv)| entries(r, plan, lv, i == 0, &geo, big)).collect();
    let head = build_head(&ifds, big);
    out.seek(SeekFrom::Start(0))?;
    out.write_all(&head.bytes)?;
    let mut pos = head.bytes.len() as u64;

    // Smallest overview first, the full image last; each in row order.
    let order: Vec<(usize, u32, u32)> = levels
        .iter()
        .enumerate()
        .rev()
        .flat_map(|(i, lv)| (0..lv.down).flat_map(move |ty| (0..lv.across).map(move |tx| (i, tx, ty))))
        .collect();
    let mut places: Vec<Vec<(u64, u64)>> = vec![Vec::new(); levels.len()];
    let tile_bytes = (TILE as usize * TILE as usize).saturating_mul(spp * bps);
    in_order(
        order.len(),
        tile_bytes,
        err,
        || (Vec::new(), super::deflate::Scratch::default()),
        |(row, def), k| {
            let (i, tx, ty) = order.get(k).copied().ok_or_else(|| err("a tile past the image"))?;
            let lv = levels.get(i).ok_or_else(|| err("a tile past the image"))?;
            let mut raw = tile_samples(r, plan, lv, tx, ty);
            predict(&mut raw, plan, row);
            Ok(super::deflate::compress_zlib(&raw, layout, def))
        },
        |k, zipped| {
            if !big && pos + zipped.len() as u64 > u64::from(u32::MAX) {
                return Err(err("the file is too large for classic TIFF"));
            }
            out.write_all(&zipped)?;
            if let Some(p) = order.get(k).and_then(|(i, _, _)| places.get_mut(*i)) {
                p.push((pos, zipped.len() as u64));
            }
            pos += zipped.len() as u64;
            Ok(())
        },
    )?;

    fill_tables(out, &head.patches, &places, big, pos, err)?;
    Ok(CogInfo { big, levels: levels.iter().map(|l| (l.w, l.h)).collect(), bytes: pos })
}

/// Fills in the tile (or strip) tables of `patches` with where each piece of image `level` went in
/// the file and how long it is (`places`), then moves `out` back to the file's end, `end`.
fn fill_tables<W: Write + Seek>(
    out: &mut W,
    patches: &[Patch],
    places: &[Vec<(u64, u64)>],
    big: bool,
    end: u64,
    err: fn(String) -> DataError,
) -> Result<()> {
    for p in patches {
        let Some(pieces) = places.get(p.level) else { continue };
        let mut bytes = Vec::with_capacity(pieces.len() * 8);
        for (off, len) in pieces {
            let v = if p.counts { *len } else { *off };
            if big {
                bytes.extend_from_slice(&v.to_le_bytes());
            } else {
                bytes.extend_from_slice(&u32::try_from(v).map_err(|e| err(e.to_string()))?.to_le_bytes());
            }
        }
        out.seek(SeekFrom::Start(p.at))?;
        out.write_all(&bytes)?;
    }
    out.seek(SeekFrom::Start(end))?;
    Ok(())
}

/// An untiled image for [`write_strips`]: how its pixels are laid out, and its other tags (from
/// [`geo_entries`], and any more), in any order.
pub(super) struct Strips {
    pub w: u32,
    pub h: u32,
    /// Samples to a pixel, interleaved.
    pub spp: u16,
    pub sample: Sample,
    /// PhotometricInterpretation: 1 for grey (0 when 0 is white), 2 for RGB, 3 for a palette, whose
    /// colours are among the `tags` ([`color_map`]).
    pub photometric: u16,
    /// The ExtraSamples values of the samples past the grey or colour ones (none to leave it out).
    pub extra: Vec<u16>,
    /// Classes: no predictor, and the default Deflate effort (see the module's notes).
    pub classes: bool,
    pub tags: Vec<Entry>,
}

/// The ColorMap of a palette image of bytes: reds, then greens, then blues, 256 of each, as 16-bit
/// intensities.
pub(super) fn color_map(colors: &[[u8; 4]]) -> Entry {
    let map: Vec<u16> = (0..3).flat_map(|c| (0..256).map(move |i| colors.get(i).map_or(0, |rgba| u16::from(rgba[c]) * 257))).collect();
    shorts(320, &map)
}

/// Uncompressed bytes a strip holds at most, as whole rows (one row when a row is longer): enough
/// for Deflate to find what repeats, small enough to hold one strip at a time.
const STRIP_BYTES: u64 = 1 << 20;

/// The scratch memory one strip takes at least while it is made: its samples (`per_strip` rows of
/// `line` bytes), the predictor's copy of a row, and the compressed copy, about the size of the
/// samples (Deflate's expansion is small).
fn row_scratch(line: usize, per_strip: usize) -> u64 {
    let samples = (line as u64).saturating_mul(per_strip as u64);
    samples.saturating_mul(2).saturating_add(line as u64)
}

/// Refuses an image whose strip needs more scratch memory ([`row_scratch`]) than `plan` bytes, what
/// one job may hold now ([`crate::memory::share`]); `None` (the memory isn't known) refuses nothing.
/// [`in_order`] limits the threads by [`crate::memory::thread_scratch`] but always allows one, and a
/// strip can't hold part of a row, so a row too wide for the memory is refused here, before the
/// strip's buffers are allocated ahead of what the capped output sees.
fn row_scratch_fits(line: usize, per_strip: usize, plan: Option<u64>) -> Result<()> {
    let need = row_scratch(line, per_strip);
    match plan {
        Some(plan) if need > plan => {
            use crate::io::size_said;
            Err(strip_err(format!(
                "one row of this raster is {} of samples and writing a strip of it takes about {} with its copies, more than the {} the write can plan for now; export fewer bands or a smaller raster",
                size_said(line as u64, true),
                size_said(need, true),
                size_said(plan, false)
            )))
        }
        _ => Ok(()),
    }
}

/// Writes an untiled TIFF of one image into `out` (which must be empty: offsets are from its
/// start): its directory and tags, then its strips, each made by `rows` (which appends the
/// samples of a range of rows, interleaved and little-endian), run through the predictor and
/// compressed with Deflate, on several threads on the desktop ([`in_order`]). Classic TIFF when
/// the file can't pass 4 GiB, BigTIFF otherwise. It counts the strips as its progress, and a
/// cancelled run stops it within the few strips being made. An image whose one row is too wide for
/// the memory a job may plan for is refused before anything is written ([`row_scratch_fits`]).
pub(super) fn write_strips<W: Write + Seek>(
    img: Strips,
    out: &mut W,
    rows: impl Fn(Range<usize>, &mut Vec<u8>) -> Result<()> + Sync,
) -> Result<()> {
    if img.w == 0 || img.h == 0 {
        return Err(strip_err("the raster has no pixels to write"));
    }
    let spp = usize::from(img.spp);
    let line = img.w as usize * spp * img.sample.bytes();
    let per_strip = (STRIP_BYTES / (line as u64).max(1)).clamp(1, u64::from(img.h.max(1))) as u32;
    let strips = img.h.div_ceil(per_strip) as usize;
    let predictor = predictor_of(img.sample, img.classes);
    // Before the head goes out, so a refused write leaves `out` as it was. Never below one thread's
    // scratch, which `in_order` grants anyway: a process holding most of the memory still writes
    // ordinary strips.
    let plan = crate::memory::share(crate::memory::physical(), crate::memory::held(), crate::memory::available())
        .map(|plan| plan.max(crate::memory::thread_scratch() as u64));
    row_scratch_fits(line, per_strip as usize, plan)?;

    let layout = super::deflate::Layout { line, predictor, sample_bytes: img.sample.bytes() };
    // The worst a file can come to: every strip uncompressed plus worst-case Deflate framing,
    // headers, strip tables and the other tags.
    let raw = (line as u64).saturating_mul(u64::from(img.h));
    let tags: u64 = img.tags.iter().map(|e| e.data.len() as u64).sum();
    let overhead = super::deflate::worst_overhead(strips as u64, raw, u64::from(img.h), layout);
    let worst = raw.saturating_add(overhead).saturating_add(strips as u64 * 64).saturating_add(tags).saturating_add(1 << 20);
    let big = worst >= u64::from(u32::MAX);

    let (bits, format) = img.sample.tiff_type();
    let mut e = vec![
        long(256, img.w),
        long(257, img.h),
        shorts(258, &vec![bits; spp]),
        shorts(259, &[8]),
        shorts(262, &[img.photometric]),
        table(273, strips, big, false),
        shorts(277, &[img.spp]),
        long(278, per_strip),
        table(279, strips, big, true),
        shorts(284, &[1]),
        shorts(317, &[predictor]),
        shorts(339, &vec![format; spp]),
    ];
    if !img.extra.is_empty() {
        e.push(shorts(338, &img.extra));
    }
    e.extend(img.tags);
    // A directory's entries go in tag order.
    e.sort_by_key(|e| e.tag);
    let head = build_head(&[e], big);
    out.seek(SeekFrom::Start(0))?;
    out.write_all(&head.bytes)?;
    let mut pos = head.bytes.len() as u64;

    let mut places = vec![Vec::with_capacity(strips)];
    let (h, per_strip) = (img.h as usize, per_strip as usize);
    in_order(
        strips,
        line.saturating_mul(per_strip),
        strip_err,
        || (Vec::new(), Vec::new(), super::deflate::Scratch::default()),
        |(raw, row, def), k| {
            let y = k * per_strip;
            raw.clear();
            rows(y..(y + per_strip).min(h), raw)?;
            predict_rows(raw, line, spp, img.sample, predictor, row);
            Ok(super::deflate::compress_zlib(raw, layout, def))
        },
        |_, zipped| {
            if !big && pos + zipped.len() as u64 > u64::from(u32::MAX) {
                return Err(strip_err("the file is too large for classic TIFF"));
            }
            out.write_all(&zipped)?;
            if let Some(p) = places.first_mut() {
                p.push((pos, zipped.len() as u64));
            }
            pos += zipped.len() as u64;
            Ok(())
        },
    )?;
    fill_tables(out, &head.patches, &places, big, pos, strip_err)
}

/// Makes `count` pieces of a file (tiles or strips, each about `bytes` uncompressed) with `make`
/// and hands each to `put` in their order, with its index. `make` gets the scratch its thread
/// made with `scratch` once; `err` words a failure of the threads. Every piece stands alone, so
/// on the desktop, with more than one piece, they are made on several threads
/// ([`crate::threads::max`], fewer when [`crate::memory::thread_scratch`] can't hold their pieces)
/// while this thread writes them: the same file as one thread makes, byte for byte. In the browser
/// they are made one after another.
///
/// It counts the pieces as its progress, and a cancelled run stops it within the few pieces being
/// made ([`AHEAD`] a thread). The first error in the pieces' order comes back, as on one thread.
fn in_order<S>(
    count: usize,
    bytes: usize,
    err: fn(String) -> DataError,
    scratch: impl Fn() -> S + Sync,
    make: impl Fn(&mut S, usize) -> Result<Vec<u8>> + Sync,
    put: impl FnMut(usize, Vec<u8>) -> Result<()>,
) -> Result<()> {
    crate::progress::begin(count);
    // A piece being made holds about twice its bytes (its samples and their compressed copy), and
    // each waiting to be written up to its bytes again.
    let affordable = 1 + crate::memory::thread_scratch() / bytes.saturating_mul(2 + AHEAD).max(1);
    let threads = crate::threads::for_items(count).min(affordable);
    if threads > 1 {
        return in_order_parallel(count, threads, err, scratch, make, put);
    }
    one_by_one(count, err, scratch, make, put)?;
    // A cancel that came while the last piece was made stops the write too.
    crate::progress::check()
}

/// [`in_order`] on this thread alone: each piece made, then written, before the next.
fn one_by_one<S>(
    count: usize,
    err: fn(String) -> DataError,
    scratch: impl Fn() -> S,
    make: impl Fn(&mut S, usize) -> Result<Vec<u8>>,
    mut put: impl FnMut(usize, Vec<u8>) -> Result<()>,
) -> Result<()> {
    let mut s = scratch();
    for k in 0..count {
        crate::progress::step(1)?;
        put(k, caught(&make, &mut s, k, err).0?)?;
    }
    Ok(())
}

/// Piece `k` from `make`, a panic in it as an error, so the write fails the same way on any number
/// of threads; and whether it panicked, after which `s` may be half changed.
fn caught<S>(
    make: impl Fn(&mut S, usize) -> Result<Vec<u8>>,
    s: &mut S,
    k: usize,
    err: fn(String) -> DataError,
) -> (Result<Vec<u8>>, bool) {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| make(s, k))) {
        Ok(made) => (made, false),
        Err(_) => (Err(err("a piece of the image couldn't be made".into())), true),
    }
}

/// The pieces a thread of [`in_order`] may make ahead of the one being written: enough that the
/// threads rarely wait for a slow piece, few enough that the pieces waiting stay small.
const AHEAD: usize = 2;

/// [`in_order`] on `threads` threads besides this one, which writes. A thread takes the next piece
/// unless it is more than [`AHEAD`] a thread past the one to write next, so a slow piece holds up
/// only that many. A piece's panic comes back as an error in its place. A thread the OS refuses
/// costs speed, not the write; when it refuses all of them, this thread makes the pieces itself.
fn in_order_parallel<S>(
    count: usize,
    threads: usize,
    err: fn(String) -> DataError,
    scratch: impl Fn() -> S + Sync,
    make: impl Fn(&mut S, usize) -> Result<Vec<u8>> + Sync,
    mut put: impl FnMut(usize, Vec<u8>) -> Result<()>,
) -> Result<()> {
    use std::collections::BTreeMap;
    use std::sync::{Condvar, Mutex, mpsc};

    /// The next piece to take, the next to write, and whether to stop taking pieces.
    struct Turn {
        next: usize,
        written: usize,
        stop: bool,
    }
    let ahead = threads.saturating_mul(AHEAD);
    let turn = Mutex::new(Turn { next: 0, written: 0, stop: false });
    let moved = Condvar::new();
    let failed = || err("a piece of the image couldn't be made".into());
    // Takes the next piece once it is no more than `ahead` past the one to write; None to stop.
    let take = || -> Option<usize> {
        let mut t = turn.lock().ok()?;
        while !t.stop && t.next < count && t.next >= t.written.saturating_add(ahead) {
            t = moved.wait(t).ok()?;
        }
        if t.stop || t.next >= count {
            return None;
        }
        t.next += 1;
        Some(t.next - 1)
    };
    /// Stops the threads when dropped, however the writing ends: done, an error, or a panic in
    /// `put`, which would otherwise leave them waiting for the writer for good, and the scope
    /// waiting for them.
    struct Stop<'a>(&'a Mutex<Turn>, &'a Condvar);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            if let Ok(mut t) = self.0.lock() {
                t.stop = true;
            }
            self.1.notify_all();
        }
    }

    std::thread::scope(|scope| {
        let (tx, rx) = mpsc::channel::<(usize, Result<Vec<u8>>)>();
        let work = |tx: mpsc::Sender<(usize, Result<Vec<u8>>)>| {
            let mut s = scratch();
            while let Some(k) = take() {
                let (made, panicked) = caught(&make, &mut s, k, err);
                // A thread whose piece panicked stops: its scratch may be half changed.
                if tx.send((k, made)).is_err() || panicked {
                    break;
                }
            }
        };
        let started = (0..threads)
            .filter_map(|_| {
                let tx = tx.clone();
                std::thread::Builder::new().spawn_scoped(scope, move || work(tx)).ok()
            })
            .count();
        drop(tx);
        // The threads finish the pieces they are making and take no more; the scope waits for them.
        let _stop = Stop(&turn, &moved);
        (|| -> Result<()> {
            if started == 0 {
                return one_by_one(count, err, &scratch, &make, &mut put);
            }
            // Pieces made before the ones ahead of them, by their index.
            let mut waiting = BTreeMap::new();
            for k in 0..count {
                let piece = loop {
                    if let Some(p) = waiting.remove(&k) {
                        break p;
                    }
                    // Every thread gone before piece `k` came: one panicked outside a piece.
                    let (i, p) = rx.recv().map_err(|_| failed())?;
                    waiting.insert(i, p);
                };
                crate::progress::step(1)?;
                put(k, piece?)?;
                if let Ok(mut t) = turn.lock() {
                    t.written = k + 1;
                }
                moved.notify_all();
            }
            Ok(())
        })()
    })?;
    // A cancel that came while the last piece was made stops the write too.
    crate::progress::check()
}

/// The bands [`write`] and [`write_file`] write of `r` given `band`, when they can write it
/// ([`bands_written`] says whether they can). The colours and the number of bands say which, so no
/// cell is read and Cancel isn't looked at: an export asks this for its note once the file is there.
pub fn written_bands(r: &Raster, band: usize) -> Result<Vec<usize>> {
    let bands =
        if matches!(r.color, ColorHint::GrayAlpha) && r.bands.len() >= 2 { vec![0, 1] } else { super::geotiff::written_bands(r, band) };
    if bands.iter().any(|b| *b >= r.bands.len()) {
        return Err(err(format!("the raster has no band {}", band + 1)));
    }
    Ok(bands)
}

/// Whether [`write`] and [`write_file`] write `r`'s samples, given `band`, as floating point.
pub fn writes_floats(r: &Raster, band: usize) -> Result<bool> {
    Ok(matches!(plan(r, band)?.sample, Sample::Float32 | Sample::Float64))
}

/// A raster as the bytes of a cloud-optimised GeoTIFF (for the browser, which downloads them).
pub fn write(r: &Raster, band: usize) -> Result<Vec<u8>> {
    write_with_info(r, band).map(|(bytes, _)| bytes)
}

/// [`write`], also saying how the file is laid out, as [`write_file`] does.
pub fn write_with_info(r: &Raster, band: usize) -> Result<(Vec<u8>, CogInfo)> {
    write_with_info_within(r, band, &Limit::none())
}

/// [`write_with_info`] within `limit`: refused as soon as the file would pass it.
pub fn write_with_info_within(r: &Raster, band: usize, limit: &Limit) -> Result<(Vec<u8>, CogInfo)> {
    let mut out = limit.buffer();
    let info = write_to(r, band, Flavour::Auto, &mut out);
    limit.whole(info.map(|info| (out.into_inner(), info)))
}

/// [`write`] with explicit pixel-type / NoData options.
pub fn write_as(r: &Raster, band: usize, options: ExportOptions) -> Result<(Vec<u8>, ExportSummary)> {
    let (bytes, _, summary) = write_with_info_as_within(r, band, options, &Limit::none())?;
    Ok((bytes, summary))
}

/// [`write_with_info_within`] with explicit pixel-type / NoData options.
pub fn write_with_info_as_within(
    r: &Raster,
    band: usize,
    options: ExportOptions,
    limit: &Limit,
) -> Result<(Vec<u8>, CogInfo, ExportSummary)> {
    let mut out = limit.buffer();
    let made = write_to_as(r, band, options, Flavour::Auto, &mut out);
    limit.whole(made.map(|(info, summary)| (out.into_inner(), info, summary)))
}

/// Writes a cloud-optimised GeoTIFF to `path` through a temporary file beside it, synced and
/// renamed into place, so an interrupted write never truncates an existing file.
pub fn write_file(r: &Raster, band: usize, path: &Path) -> Result<CogInfo> {
    write_file_with(path, |w| write_to(r, band, Flavour::Auto, w))
}

/// Writes `bands` of `r` to `path` as [`write_file`] does, as the red, green and blue of a colour
/// image, in that order, then its alpha when there are four. They are read where they are, so no
/// band is copied.
pub fn write_file_rgb(r: &Raster, bands: &[usize], path: &Path) -> Result<CogInfo> {
    if !matches!(bands.len(), 3 | 4) || bands.iter().any(|b| *b >= r.bands.len()) {
        return Err(err("a colour image needs three bands of the raster, or four with its alpha"));
    }
    check_placed(r)?;
    write_file_with(path, |w| write_plan_to(r, &colour_plan(r, bands.to_vec(), bands.len() > 3)?, Flavour::Auto, w))
}

/// [`write_file`] with explicit pixel-type / NoData options.
pub fn write_file_as(r: &Raster, band: usize, options: ExportOptions, path: &Path) -> Result<(CogInfo, ExportSummary)> {
    write_file_with(path, |w| write_to_as(r, band, options, Flavour::Auto, w))
}

fn write_file_with<T>(path: &Path, encode: impl FnOnce(&mut std::io::BufWriter<std::fs::File>) -> Result<T>) -> Result<T> {
    // A destination a run's admission let through is checked again as it is written (#4005).
    crate::open_guard::check(path)?;
    let tmp = crate::io::temp_beside(path)?;
    let res = (|| -> Result<T> {
        let f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        let mut w = std::io::BufWriter::with_capacity(1 << 20, f);
        let info = encode(&mut w)?;
        let f = w.into_inner().map_err(|e| DataError::from(e.into_error()))?;
        f.sync_all()?;
        drop(f);
        // A cancel that came while it was written leaves the file there before as it was. This is
        // the last look: the rename commits the file, and a Cancel after it finds it written.
        crate::progress::check()?;
        crate::io::rename_file(&tmp, path)?;
        crate::io::sync_folder(path);
        Ok(info)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

/// [`write_file`]'s file, written and synced beside `path` but not yet in its place: the caller
/// installs it ([`crate::io::StagedWrite::commit`]) once nothing can cancel the result any more,
/// and dropping it leaves `path` as it was.
pub fn write_staged(r: &Raster, band: usize, path: &Path) -> Result<(CogInfo, crate::io::StagedWrite)> {
    let (staged, info) = crate::io::stage_streamed(path, |w| write_to(r, band, Flavour::Auto, w))?;
    // The last look while it is written: a Cancel that came meanwhile leaves `path` as it was.
    crate::progress::check()?;
    Ok((info, staged))
}

/// A tiled GeoTIFF of 32-bit floats, one band or several, written a row of tiles at a time, for a
/// raster made in pieces too large to hold whole (#2865). The caller gives the full image's rows,
/// top to bottom, in as many calls as it likes ([`TileStream::put`], [`TileStream::put_bands`]);
/// each full row of tiles is compressed and written as it is complete, and the rows of the
/// overviews are made from it as they go, each level averaging two by two the pixels of the one
/// before (the pixels with a value among the four, as [`write_to`] averages, but from the level
/// before rather than the full image, and each band by itself). Its layout is a tiled GeoTIFF's,
/// every level's directory first: not a cloud-optimised one, whose tiles go smallest level first,
/// but one this computer's reader reads in place.
///
/// Memory: at most two rows of tiles of each level wait to be written, about
/// `width × TILE × 4 × 2 × 4 / 3` bytes a band, and a few compressed tiles a thread.
pub struct TileStream<'a, W: Write + Seek> {
    out: &'a mut W,
    levels: Vec<Level>,
    /// What the file holds: its bands, their type, colour and alpha.
    plan: Plan,
    /// Each level's rows given and not yet written as a row of tiles, a band each, its width each.
    pending: Vec<Vec<Vec<f32>>>,
    /// How many rows of each level have been given.
    given: Vec<u64>,
    places: Vec<Vec<(u64, u64)>>,
    patches: Vec<Patch>,
    big: bool,
    pos: u64,
    /// The value of a pixel with none as the file holds it, written for pixels past the image's
    /// edge too.
    nodata: f32,
    /// The value of a pixel with none as it is given (the template's), which the overviews are
    /// made with: the file's, unless alpha says which pixels have one ([`Holding`]).
    given_nodata: f32,
    /// The alpha band, which says which pixels have a value, and the value it is opaque at (an
    /// integer template's, which a float file holds divided by it, opaque at 1, as [`write_to`]
    /// writes it).
    alpha_scale: Option<(usize, f32)>,
    /// Whole numbers 1 to 255 written as bytes, 0 for no value ([`Samples::Hillshade`]); floats
    /// otherwise.
    bytes: bool,
    /// Per-band categorical flag: bands whose overviews take a pixel ([`Samples::Classes`], a
    /// colour table's indexes, or named classes) rather than averaging.
    classes: Vec<bool>,
    /// A pixel with no value was given that the file's whole numbers can't mark.
    unheld: bool,
    /// The level kept as it is written ([`TileStream::keeping`]), and its rows so far, a band each.
    kept: Option<(usize, Vec<Vec<f32>>)>,
    /// What the kept level is made into: the template's name, bands' names, place, colour and
    /// no-data.
    template: Raster,
}

/// What a [`TileStream`]'s bands hold, which decides how they are stored and how their overviews
/// are made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Samples {
    /// Measures, as 32-bit floats; an overview pixel is the mean of the four it covers.
    Floats,
    /// Classes (a remap's, a threshold's), as 32-bit floats; an overview pixel takes one of the
    /// four it covers, never an average no class has, as [`write_to`] makes a classes' overview.
    Classes,
    /// A hillshade's whole numbers 1 to 255, as bytes with 0 for no value; averaged, which never
    /// gives 0 (no value) from pixels that have one. One band only.
    Hillshade,
    /// The template's own pixel type (bytes, 16-bit whole numbers, else 32-bit floats) and, for
    /// one byte band with a colour table, that table; a copy of a raster file. As for
    /// [`Samples::Floats`], overviews of a colour table's indexes or named classes take a pixel. A whole-number stream with no no-data value of its type refuses a pixel with
    /// none ([`TileStream::needs_floats`]).
    Source,
}

impl<'a, W: Write + Seek> TileStream<'a, W> {
    /// A stream of a `width` × `height` raster of `samples` into `out` (which must be empty:
    /// offsets are from its start), placed, named and with the no-data value of `template`, and
    /// with as many bands as it has (their names, its colour: red, green and blue for an RGB
    /// template of three or four bands, the fourth alpha when it says so; grey and alpha; else
    /// grey, further bands saying nothing of what they are), its transform's corner and pixel
    /// size, its system and rights holder; its own pixels and size aren't written. A template
    /// without a no-data value marks pixels with none NaN; a hillshade's no-data is 0.
    pub fn new(template: &Raster, width: u32, height: u32, samples: Samples, out: &'a mut W) -> Result<TileStream<'a, W>> {
        template.require_coordinates().map_err(missing_georeferencing)?;
        let gt = template.transform;
        if gt.pixel_height > 0.0 || gt.pixel_width < 0.0 {
            return Err(err("only north-up rasters can be exported for now"));
        }
        if width == 0 || height == 0 {
            return Err(err("the raster has no pixels to write"));
        }
        let n = template.bands.len().max(1);
        let bytes = samples == Samples::Hillshade;
        if bytes && template.nodata != Some(0.0) {
            return Err(err("a hillshade's pixels with no value are 0"));
        }
        if bytes && n > 1 {
            return Err(err("a hillshade has one band"));
        }
        // A class overview picks a pixel band by band, which for several bands could pick one
        // pixel's colour and another's alpha.
        if samples == Samples::Classes && n > 1 {
            return Err(err("classes are written one band at a time"));
        }
        if n > Self::most_bands() {
            return Err(err(format!(
                "its {n} bands make tiles of {} MB, more than a reader takes: at most {} bands are written a row of tiles at a time",
                (n as u64 * u64::from(TILE) * u64::from(TILE) * 4) >> 20,
                Self::most_bands()
            )));
        }
        let mut classes = vec![samples == Samples::Classes; n];
        let mut plan = stream_plan(bytes, samples == Samples::Classes, template.nodata, n, &template.color, template.white_is_zero);
        let whole_numbers = match (samples, template.data_type.as_str()) {
            (Samples::Source, "UInt8") => Some(Sample::UInt8),
            (Samples::Source, "UInt16") => Some(Sample::UInt16),
            (Samples::Source, "Int16") => Some(Sample::Int16),
            _ => None,
        };
        if let Some(sample) = whole_numbers {
            plan.sample = sample;
            plan.nodata = template.nodata.filter(|d| sample.holds_nodata(*d));
            if let (ColorHint::Palette(colors), Sample::UInt8, 1) = (&template.color, sample, n) {
                plan.palette = Some(colors.clone());
            }
        }
        // A copied or float raster's named classes and colour indexes are codes too, as
        // [`write_to`] takes them: their overviews pick one, never an average between two. Not
        // beside alpha or colours, which a pick band by band could mismatch.
        if matches!(samples, Samples::Source | Samples::Floats) && plan.alpha.is_none() && !plan.rgb {
            let palette = matches!(template.color, ColorHint::Palette(_));
            for (b, cat) in classes.iter_mut().enumerate() {
                if (palette && b == 0) || template.bands.get(b).is_some_and(|band| !band.classes.is_empty()) {
                    *cat = true;
                }
            }
            if classes.iter().all(|&c| c) {
                plan.categorical = true;
            }
        }
        // With alpha, alpha says which pixels have a value, as [`write_to`] writes it: no no-data
        // value is written, a pixel with none is see-through, its colours what they are (a black
        // one stays black), and an integer template's alpha is held on a float's scale, opaque
        // at 1. Further bands mark a value with none NaN.
        let opaque = super::alpha_max(&template.data_type);
        // A whole-number file keeps its alpha as it is.
        let alpha_scale = plan.alpha.filter(|_| !bytes).map(|a| (a, if whole_numbers.is_some() { 1.0 } else { opaque }));
        let file_nodata = match (alpha_scale, whole_numbers) {
            (Some(_), _) => None,
            (None, Some(_)) => plan.nodata,
            (None, None) => template.nodata,
        };
        let geo = geo_keys(template)?;
        let mut levels = vec![Level::new(width, height, 1)];
        while let Some(last) = levels.last().filter(|l| l.w.max(l.h) > TILE) {
            if levels.len() >= MAX_LEVELS {
                return Err(err("too many overviews"));
            }
            let (w, h, f) = (last.w.div_ceil(2), last.h.div_ceil(2), last.factor * 2);
            levels.push(Level::new(w, h, f));
        }
        let tiles: usize = levels.iter().map(Level::tiles).sum();
        let bps = plan.sample.bytes();
        let layout = super::deflate::Layout { line: TILE as usize * n * bps, predictor: predictor(&plan), sample_bytes: bps };
        // The worst a file can come to, as [`write_to`] reckons it.
        let raw = (tiles as u64).saturating_mul(u64::from(TILE) * u64::from(TILE) * bps as u64).saturating_mul(n as u64);
        let overhead = super::deflate::worst_overhead(tiles as u64, raw, (tiles as u64).saturating_mul(u64::from(TILE)), layout);
        let worst = raw.saturating_add(overhead).saturating_add(tiles as u64 * 64).saturating_add(1 << 20);
        let big = worst >= u64::from(u32::MAX);
        // A header past what a reader takes at a file's start couldn't be read in place: its
        // tiles' tables alone, an offset and a count each, refused before they are made.
        let table_bytes = (tiles as u64).saturating_mul(if big { 16 } else { 8 });
        if table_bytes > super::cog::MAX_HEADER {
            return Err(err(format!(
                "its tables of {tiles} tiles ({} MB) are more than a reader takes at a file's start: clip it to a smaller area first",
                table_bytes >> 20
            )));
        }
        let given_nodata = template.nodata.map_or(f32::NAN, |d| d as f32);
        let nodata = file_nodata.map_or(f32::NAN, |d| d as f32);
        let ifds: Vec<Vec<Entry>> = levels
            .iter()
            .enumerate()
            .map(|(i, lv)| {
                let mut e = entries(template, &plan, lv, i == 0, &geo, big);
                if i == 0 {
                    // What marks a pixel with none: the template's value, else NaN (its own
                    // pixels, which `entries` looks at, aren't the stream's); with alpha, alpha.
                    e.retain(|e| e.tag != 42113);
                    if alpha_scale.is_none() && (whole_numbers.is_none() || file_nodata.is_some()) {
                        e.push(ascii(42113, &file_nodata.map_or_else(|| "nan".to_string(), |d| d.to_string())));
                    }
                }
                e
            })
            .collect();
        let head = build_head(&ifds, big);
        // A header past what a reader takes at its start couldn't be read in place.
        if head.bytes.len() as u64 > super::cog::MAX_HEADER {
            return Err(err(format!(
                "its tables of {tiles} tiles ({} MB) are more than a reader takes at a file's start: clip it to a smaller area first",
                head.bytes.len() >> 20
            )));
        }
        out.seek(SeekFrom::Start(0))?;
        out.write_all(&head.bytes)?;
        let count = levels.len();
        Ok(TileStream {
            out,
            pos: head.bytes.len() as u64,
            places: levels.iter().map(|l| Vec::with_capacity(l.tiles())).collect(),
            levels,
            plan,
            pending: vec![vec![Vec::new(); n]; count],
            given: vec![0; count],
            patches: head.patches,
            big,
            nodata,
            given_nodata,
            alpha_scale,
            bytes,
            classes,
            unheld: false,
            kept: None,
            template: template.clone(),
        })
    }

    /// Whether rows were refused because they hold a pixel with no value that the file's whole
    /// numbers can't mark ([`Samples::Source`]): write them as [`Samples::Floats`] instead.
    pub fn needs_floats(&self) -> bool {
        self.unheld
    }

    /// How many bands it writes.
    fn bands(&self) -> usize {
        self.plan.bands.len()
    }

    /// The most bands a stream writes: their samples interleaved in a tile within what a reader
    /// decodes of one (`cog::MAX_TILE_BYTES`).
    pub fn most_bands() -> usize {
        super::cog::MAX_TILE_BYTES / (TILE as usize * TILE as usize * 4)
    }

    /// The level [`TileStream::keeping`] keeps of `levels` with `samples`: the finest whose tiles
    /// hold at most that many samples of `bands` bands, padding counted, else the coarsest.
    fn kept_level(levels: &[Level], bands: usize, samples: usize) -> usize {
        let tile = TILE as usize * TILE as usize * bands.max(1);
        levels.iter().position(|l| l.tiles().saturating_mul(tile) <= samples).unwrap_or(levels.len().saturating_sub(1))
    }

    /// How a pixel's value of a band is held in the file ([`Holding`]).
    fn holding(&self) -> Holding {
        Holding { given: self.given_nodata, nodata: self.nodata, alpha: self.alpha_scale }
    }

    /// Keeps, as it is written, the finest level whose tiles hold at most `samples` samples, every
    /// band's and their padding counted (the coarsest when none does), which
    /// [`TileStream::finish`] gives as a raster: an overview of the file to hold, the one a layer
    /// reading the file in place picks with the same budget, without reading it back.
    pub fn keeping(mut self, samples: usize) -> TileStream<'a, W> {
        let level = Self::kept_level(&self.levels, self.bands(), samples);
        self.kept = Some((level, vec![Vec::new(); self.bands()]));
        self
    }

    /// The most bytes a stream of a `width` × `height` image of `bands` bands holds at once,
    /// keeping an overview of at most `kept` samples ([`TileStream::keeping`]), given its rows a
    /// row of tiles at a time: each level's rows waiting for their row of tiles (none at the full
    /// size, which is written from the rows given; less than a row of tiles of each level after
    /// it, and the rows made for it), the tiles' tables, the overview kept, and the tiles being
    /// compressed.
    pub fn peak(width: u32, height: u32, bands: usize, kept: usize) -> u64 {
        let bands = bands.max(1) as u64;
        let row = u64::from(width).saturating_mul(u64::from(TILE)).saturating_mul(4).saturating_mul(bands);
        // The tiles of every level, each with an offset and a count of 8 bytes, held three times
        // as the header is laid out, and once more where each tile went.
        let (mut levels, (mut w, mut h)) = (Vec::new(), (width, height));
        loop {
            levels.push(Level::new(w, h, 1));
            if w.max(h) <= TILE || levels.len() >= MAX_LEVELS {
                break;
            }
            (w, h) = (w.div_ceil(2), h.div_ceil(2));
        }
        let tiles = levels.iter().map(|l| l.tiles() as u64).fold(0u64, u64::saturating_add);
        // The level kept, as many samples as it has (the coarsest can pass `kept`).
        let kept = levels
            .get(Self::kept_level(&levels, bands as usize, kept))
            .map_or(0, |l| (l.w as u64).saturating_mul(u64::from(l.h)).saturating_mul(bands));
        // Rows waiting at each level after the first: at most a row of tiles of that level and the
        // half-size rows just made for it, each level half as wide as the one before, so two
        // full-width rows hold them all.
        let rows = row.saturating_mul(2);
        let tables = tiles.saturating_mul(64);
        let tile = (u64::from(TILE) * u64::from(TILE) * 4).saturating_mul(bands);
        // No more tiles are made at once than a row of them has.
        let workers = (crate::threads::max() as u64).min(u64::from(width.div_ceil(TILE)).max(1));
        let compressing = workers.saturating_mul(tile.saturating_mul(2 + AHEAD as u64));
        rows.saturating_add(tables).saturating_add(kept.saturating_mul(4)).saturating_add(compressing)
    }

    /// The full image's next rows of its one band, whole rows of its width, top to bottom: each
    /// row of tiles they complete is written, and its overviews' rows made. More rows than the
    /// image has are an error, as is a stream of several bands.
    pub fn put(&mut self, rows: &[f32]) -> Result<()> {
        if self.bands() != 1 {
            return Err(err(format!("a stream of {} bands is given them all at once (put_bands)", self.bands())));
        }
        self.put_level(0, &[rows])
    }

    /// [`TileStream::put`] of every band: the same rows of each, in the bands' order.
    pub fn put_bands(&mut self, bands: &[&[f32]]) -> Result<()> {
        self.put_level(0, bands)
    }

    /// [`TileStream::put_bands`] at level `i`.
    fn put_level(&mut self, i: usize, rows: &[&[f32]]) -> Result<()> {
        let Some(lv) = self.levels.get(i) else { return Ok(()) };
        let w = lv.w as usize;
        let len = rows.first().map_or(0, |r| r.len());
        if rows.len() != self.bands() || rows.iter().any(|r| r.len() != len) {
            return Err(err(format!("the same rows of each of its {} bands must be given", self.bands())));
        }
        if !len.is_multiple_of(w) {
            return Err(err("rows must be whole rows of the image's width"));
        }
        // Whole numbers with no no-data value (and no alpha) have no way to say a pixel is empty.
        // Alpha marks the colour bands before it, not the bands after. Only the full image is
        // looked at: an overview is made from its values.
        if i == 0 && !self.plan.sample.is_float() && !self.bytes && self.nodata.is_nan() {
            let unmarked = self.alpha_scale.map_or(0, |(a, _)| a + 1);
            let empty = rows.iter().skip(unmarked).any(|r| r.iter().any(|v| v.is_nan() || *v == self.given_nodata));
            if empty {
                self.unheld = true;
                return Err(err("a pixel with no value can't be marked in this pixel type"));
            }
        }
        let count = (len / w) as u64;
        let given = self.given.get(i).copied().unwrap_or(0).saturating_add(count);
        if given > u64::from(lv.h) {
            return Err(err(format!("more than the image's {} rows were given", lv.h)));
        }
        if let Some(g) = self.given.get_mut(i) {
            *g = given;
        }
        if let Some((_, kept)) = self.kept.as_mut().filter(|(level, _)| *level == i) {
            // Set aside whole at its first rows, as planned ([`TileStream::peak`]), not grown.
            let whole = w.saturating_mul(lv.h as usize);
            for (k, r) in kept.iter_mut().zip(rows) {
                k.try_reserve_exact(whole.max(k.len() + r.len()) - k.len()).map_err(|_| err("too little memory for the overview kept"))?;
                k.extend_from_slice(r);
            }
        }
        let tile_rows = TILE as usize * w;
        // Taken while its rows are written, which give the next level its own.
        let mut pending = self.pending.get_mut(i).map(std::mem::take).unwrap_or_default();
        pending.resize_with(rows.len(), Vec::new);
        let held = |pending: &[Vec<f32>]| pending.first().map_or(0, Vec::len);
        let add = |pending: &mut [Vec<f32>], from: usize, to: usize| -> Result<()> {
            for (p, r) in pending.iter_mut().zip(rows) {
                let part = r.get(from..to).unwrap_or_default();
                p.try_reserve(part.len()).map_err(|_| err("too little memory for the rows of a level waiting to be written"))?;
                p.extend_from_slice(part);
            }
            Ok(())
        };
        let mut at = 0;
        // A row of tiles begun: finished from the rows given, and written.
        if held(&pending) > 0 {
            let to = tile_rows.saturating_sub(held(&pending)).min(len);
            add(&mut pending, 0, to)?;
            at = to;
            if held(&pending) == tile_rows {
                let row: Vec<&[f32]> = pending.iter().map(Vec::as_slice).collect();
                self.write_row(i, &row)?;
                pending.iter_mut().for_each(Vec::clear);
            }
        }
        // Whole rows of tiles are written from the rows given, not copied first.
        while held(&pending) == 0 && len - at >= tile_rows {
            let row: Vec<&[f32]> = rows.iter().map(|r| r.get(at..at + tile_rows).unwrap_or_default()).collect();
            self.write_row(i, &row)?;
            at += tile_rows;
        }
        add(&mut pending, at, len)?;
        if let Some(p) = self.pending.get_mut(i) {
            *p = pending;
        }
        Ok(())
    }

    /// Writes `rows` (at most [`TILE`] of level `i`'s rows of each band, the last row of tiles
    /// when fewer) as the level's next row of tiles, then gives the next level their average two
    /// by two.
    fn write_row(&mut self, i: usize, rows: &[&[f32]]) -> Result<()> {
        let Some(lv) = self.levels.get(i) else { return Ok(()) };
        let (w, across) = (lv.w as usize, lv.across as usize);
        let (t, given, bytes, spp, holding) = (TILE as usize, self.given_nodata, self.bytes, self.bands(), self.holding());
        // The full image's values, or a classes' overview's, which picks a pixel: a value with
        // none there is one.
        let classes = &self.classes;
        let size = self.plan.sample.bytes();
        let line = t * spp * size;
        let (sample, predictor) = (self.plan.sample, predictor(&self.plan));
        let layout = super::deflate::Layout { line, predictor, sample_bytes: size };
        let make = |(raw, scratch, def): &mut (Vec<u8>, Vec<u8>, super::deflate::Scratch), tx: usize| -> Result<Vec<u8>> {
            raw.clear();
            raw.reserve(t * t * spp * size);
            if sample == Sample::Float32
                && holding.alpha.is_none()
                && let [band] = rows
            {
                // The float stream's usual case needs neither interleaving nor a conversion
                // through f64. Keep the same missing sample and right/bottom tile padding.
                let left = tx * t;
                let width = w.saturating_sub(left).min(t);
                let none = (f64::from(holding.nodata) as f32).to_le_bytes();
                raw.resize(t * t * 4, 0);
                let mut output = raw.chunks_exact_mut(t * 4);
                for (src, dst) in band.chunks_exact(w).take(t).zip(output.by_ref()) {
                    let src = src.get(left..left + width).unwrap_or_default();
                    let (pixels, padding) = dst.as_chunks_mut::<4>().0.split_at_mut(src.len());
                    for (&value, slot) in src.iter().zip(pixels) {
                        *slot = if value.is_nan() || value == given { none } else { value.to_le_bytes() };
                    }
                    padding.fill(none);
                }
                for row in output {
                    row.as_chunks_mut::<4>().0.fill(none);
                }
            } else {
                for y in 0..t {
                    for x in 0..t {
                        let col = tx * t + x;
                        for (b, band) in rows.iter().enumerate() {
                            let full = i == 0 || classes.get(b).copied().unwrap_or(false);
                            let v = if col < w { band.get(y * w + col).copied().unwrap_or(given) } else { given };
                            sample.write_sample(holding.sample(b, v, full, bytes, sample), raw);
                        }
                    }
                }
            }
            predict_rows(raw, line, spp, sample, predictor, scratch);
            Ok(super::deflate::compress_zlib(raw, layout, def))
        };
        let (big, out, pos, places) = (self.big, &mut *self.out, &mut self.pos, &mut self.places);
        // The run's progress counts the caller's pieces, not these tiles.
        crate::progress::without_counting(|| {
            in_order(
                across,
                t * t * spp * size,
                err,
                || (Vec::new(), Vec::new(), super::deflate::Scratch::default()),
                make,
                |_, zipped| {
                    if !big && *pos + zipped.len() as u64 > u64::from(u32::MAX) {
                        return Err(err("the file is too large for classic TIFF"));
                    }
                    out.write_all(&zipped)?;
                    if let Some(p) = places.get_mut(i) {
                        p.push((*pos, zipped.len() as u64));
                    }
                    *pos += zipped.len() as u64;
                    Ok(())
                },
            )
        })?;
        // The next level's rows: each the average of two of these (the last alone when they are
        // odd), two pixels across at a time, each band by itself.
        if i + 1 < self.levels.len() {
            // Colours before an alpha band weighted by it; the rest by themselves.
            let alpha = self.alpha_scale.and_then(|(a, _)| rows.get(a).copied().map(|r| (a, r)));
            let half: Vec<Vec<f32>> = rows
                .iter()
                .enumerate()
                .map(|(b, r)| match alpha {
                    _ if self.classes.get(b).copied().unwrap_or(false) => pick_rows(r, w, given),
                    Some((a, ar)) if b < a => average_by_alpha(r, ar, w, given, if i == 0 { given } else { f32::NAN }),
                    // A see-through pixel's alpha is 0, which an overview's averages in.
                    Some((a, _)) if b == a => {
                        // Only the full image's alpha can be given without a value: an overview's
                        // is a mean of alphas, whatever it comes to.
                        let seen: Vec<f32> = r.iter().map(|v| if v.is_nan() || (i == 0 && *v == given) { 0.0 } else { *v }).collect();
                        average_rows(&seen, w, f32::NAN)
                    }
                    _ => average_rows(r, w, given),
                })
                .collect();
            let half: Vec<&[f32]> = half.iter().map(Vec::as_slice).collect();
            self.put_level(i + 1, &half)?;
        }
        Ok(())
    }

    /// Writes what is left of each level once every row is given, and fills in the tile tables:
    /// what was written, and the level kept ([`TileStream::keeping`]), placed as a reader of the
    /// file places it, with `overview` the full image's size when it is coarser.
    pub fn finish(mut self) -> Result<(CogInfo, Option<Raster>)> {
        if self.given.first().copied() != self.levels.first().map(|l| u64::from(l.h)) {
            return Err(err("the image's rows weren't all given"));
        }
        for i in 0..self.levels.len() {
            let rest = self.pending.get_mut(i).map(std::mem::take).unwrap_or_default();
            if rest.first().is_some_and(|r| !r.is_empty()) {
                let row: Vec<&[f32]> = rest.iter().map(Vec::as_slice).collect();
                self.write_row(i, &row)?;
            }
        }
        for (lv, p) in self.levels.iter().zip(&self.places) {
            if p.len() != lv.tiles() {
                return Err(err(format!("{} of the {} tiles of a level were written", p.len(), lv.tiles())));
            }
        }
        fill_tables(self.out, &self.patches, &self.places, self.big, self.pos, err)?;
        let info = CogInfo { big: self.big, levels: self.levels.iter().map(|l| (l.w, l.h)).collect(), bytes: self.pos };
        let holding = self.holding();
        let (Some((level, data)), Some(full)) = (self.kept, self.levels.first()) else { return Ok((info, None)) };
        let Some(lv) = self.levels.get(level) else { return Ok((info, None)) };
        let t = &self.template;
        // A reader of the file spreads a coarser level over the full image's ground.
        let (sx, sy) = (f64::from(full.w) / f64::from(lv.w.max(1)), f64::from(full.h) / f64::from(lv.h.max(1)));
        let gt =
            super::GeoTransform { pixel_width: t.transform.pixel_width * sx, pixel_height: t.transform.pixel_height * sy, ..t.transform };
        // As the file holds it: bytes rounded as they were written, an integer template's alpha
        // on a float's scale, no-data as the file says it.
        let mut data = data;
        for (b, band) in data.iter_mut().enumerate() {
            let full = level == 0 || self.classes.get(b).copied().unwrap_or(false);
            band.iter_mut().for_each(|v| *v = holding.sample(b, *v, full, self.bytes, self.plan.sample) as f32);
        }
        let kind = self.plan.sample.name();
        let nodata = (self.alpha_scale.is_none() && !self.nodata.is_nan()).then_some(f64::from(self.nodata)).and(t.nodata);
        let color = match (&t.color, self.plan.rgb, &self.plan.palette) {
            (_, _, Some(colors)) => ColorHint::Palette(colors.clone()),
            (ColorHint::Rgb { .. }, true, _) => ColorHint::Rgb { alpha: self.plan.alpha.is_some() },
            (ColorHint::GrayAlpha, false, _) if self.plan.alpha.is_some() => ColorHint::GrayAlpha,
            _ => ColorHint::Gray,
        };
        let mut r = Raster::new(t.name.clone(), lv.w, lv.h, data, gt, t.crs, nodata, color, kind)?;
        if level > 0 {
            r.overview = Some((full.w, full.h));
        }
        r.copyright.clone_from(&t.copyright);
        r.white_is_zero = self.plan.white_is_zero;
        r.sample_bits = t.sample_bits;
        for (b, tb) in r.bands.iter_mut().zip(&t.bands) {
            b.copy_identity_from(tb);
            b.classes.clone_from(&tb.classes);
        }
        Ok((info, Some(r)))
    }
}

/// What a [`TileStream`] writes: `n` bands of 32-bit floats, or with `bytes` one band of bytes
/// whose no-data value is `nodata`; averaged in its overviews unless `categorical` (classes, which
/// keep predictor 1 and pick a pixel in overviews). Red, green and blue come first for an RGB
/// `color` of three bands or more (the fourth alpha when it says so), grey and alpha first for grey
/// and alpha, else grey (0 as white with `white_is_zero`), the further bands nothing in particular.
fn stream_plan(bytes: bool, categorical: bool, nodata: Option<f64>, n: usize, color: &ColorHint, white_is_zero: bool) -> Plan {
    let (sample, nodata) = match bytes {
        true => (Sample::UInt8, nodata.filter(|d| (0.0..=255.0).contains(d)).map(|d| f64::from(d as u16))),
        false => (Sample::Float32, nodata),
    };
    let (rgb, alpha) = match color {
        ColorHint::Rgb { alpha } if n >= 3 => (true, (*alpha && n >= 4).then_some(3)),
        ColorHint::GrayAlpha if n >= 2 => (false, Some(1)),
        _ => (false, None),
    };
    Plan {
        bands: (0..n).collect(),
        sample,
        rgb,
        alpha,
        nodata,
        palette: None,
        categorical,
        stepped: false,
        white_is_zero,
        scale_alpha: false,
    }
}

/// How a [`TileStream`] holds a pixel's value in its file: `given` (the template's no-data, or
/// NaN) and NaN as `nodata`, the file's. With `alpha` (its band, and the value it is opaque at),
/// alpha says which pixels have a value instead: its own values divided by that value, 0 (see
/// through) for a pixel with none; the colour bands before it as they are, a black one black;
/// further bands NaN for a value with none.
#[derive(Clone, Copy)]
struct Holding {
    given: f32,
    nodata: f32,
    alpha: Option<(usize, f32)>,
}

impl Holding {
    /// The numeric sample shared by the file writer and the retained raster.
    fn sample(&self, b: usize, v: f32, full: bool, bytes: bool, sample: Sample) -> f64 {
        let mut out = sample.convert_valid(self.of(b, v, full));
        // Move a valid overview mean off the reserved whole-number NoData code.
        if !full
            && !bytes
            && !v.is_nan()
            && v != self.given
            && self.nodata == out as f32
            && let Some((_, hi)) = sample.int_range()
        {
            out += if out < hi { 1.0 } else { -1.0 };
        }
        out
    }

    /// Band `b`'s value `v` as the file holds it, of the full image when `full`: an overview's
    /// alpha is a mean of alphas, a pixel with none already 0, whatever value it comes to.
    fn of(&self, b: usize, v: f32, full: bool) -> f32 {
        let none = v.is_nan() || v == self.given;
        match self.alpha {
            None if none => self.nodata,
            None => v,
            Some((a, _)) if b == a && (v.is_nan() || (full && none)) => 0.0,
            Some((a, opaque)) if b == a => v / opaque,
            Some((a, _)) if b < a => v,
            Some(_) if none => f32::NAN,
            Some(_) => v,
        }
    }
}

/// `rows` of `w` pixels of a colour band made half the size each way as [`average_rows`] makes
/// them, each pixel weighted by `alpha`'s (the same rows of the alpha band, `alpha_none` marking
/// one with none, which counts for nothing), so see-through pixels don't darken an overview's
/// colours; the plain mean where all four are see-through.
fn average_by_alpha(rows: &[f32], alpha: &[f32], w: usize, nodata: f32, alpha_none: f32) -> Vec<f32> {
    let h = rows.len() / w.max(1);
    let (hw, hh) = (w.div_ceil(2), h.div_ceil(2));
    let valid = |v: f32| v.is_finite() && v != alpha_none;
    let mut out = Vec::with_capacity(hw * hh);
    for y in 0..hh {
        for x in 0..hw {
            let (mut sum, mut weight) = (0.0f64, 0.0f64);
            for (dy, dx) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                let (yy, xx) = (2 * y + dy, 2 * x + dx);
                if yy < h
                    && xx < w
                    && let (Some(&v), Some(&a)) = (rows.get(yy * w + xx), alpha.get(yy * w + xx))
                    // Alpha says whether a colour has a value: a black one is black.
                    && v.is_finite()
                    && valid(a)
                    && a > 0.0
                {
                    sum += f64::from(v) * f64::from(a);
                    weight += f64::from(a);
                }
            }
            if weight > 0.0 {
                out.push((sum / weight) as f32);
                continue;
            }
            // All four see-through: the plain mean of those with a value, as [`average_rows`].
            let (mut plain, mut n) = (0.0f64, 0u32);
            for (dy, dx) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                let (yy, xx) = (2 * y + dy, 2 * x + dx);
                if yy < h
                    && xx < w
                    && let Some(&v) = rows.get(yy * w + xx)
                    && v.is_finite()
                    && v != nodata
                {
                    plain += f64::from(v);
                    n += 1;
                }
            }
            out.push(if n > 0 { (plain / f64::from(n)) as f32 } else { nodata });
        }
    }
    out
}

/// `rows` of `w` pixels made half the size each way, for classes: each pixel the first of the up to
/// four it covers that has a finite value (not `nodata`), row by row, else `nodata`: always a
/// class one of them is, never one between them.
fn pick_rows(rows: &[f32], w: usize, nodata: f32) -> Vec<f32> {
    let h = rows.len() / w.max(1);
    let (hw, hh) = (w.div_ceil(2), h.div_ceil(2));
    let valid = |v: f32| v.is_finite() && v != nodata;
    let mut out = Vec::with_capacity(hw * hh);
    for y in 0..hh {
        for x in 0..hw {
            let first = [(0, 0), (0, 1), (1, 0), (1, 1)]
                .into_iter()
                .filter(|(dy, dx)| 2 * y + dy < h && 2 * x + dx < w)
                .filter_map(|(dy, dx)| rows.get((2 * y + dy) * w + 2 * x + dx).copied())
                .find(|v| valid(*v));
            out.push(first.unwrap_or(nodata));
        }
    }
    out
}

/// `rows` of `w` pixels made half the size each way: each pixel the mean of the up to four it
/// covers that have a finite value (not `nodata`), else `nodata`; an odd last row or column
/// covers itself alone. A mean that comes to `nodata` is the next value from it, so it isn't taken
/// for a pixel with none.
fn average_rows(rows: &[f32], w: usize, nodata: f32) -> Vec<f32> {
    let h = rows.len() / w.max(1);
    let hw = w.div_ceil(2);
    let mut out = Vec::with_capacity(hw * h.div_ceil(2));
    if w == 0 {
        return out;
    }
    for pair in rows.chunks(w * 2) {
        let (top, bottom) = pair.split_at(pair.len().min(w));
        for (x, top) in top.chunks(2).enumerate() {
            let bottom = bottom.get(x * 2..(x * 2 + 2).min(bottom.len())).unwrap_or_default();
            let (mut sum, mut n) = (0.0f64, 0u32);
            for &v in top.iter().chain(bottom) {
                if v.is_finite() && v != nodata {
                    sum += f64::from(v);
                    n += 1;
                }
            }
            let mean = (sum / f64::from(n.max(1))) as f32;
            out.push(match n {
                0 => nodata,
                _ if mean != nodata => mean,
                _ if mean < f32::MAX => mean.next_up(),
                _ => mean.next_down(),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use tiff::decoder::{Decoder, DecodingResult};
    use tiff::tags::Tag;

    use super::*;
    use crate::raster::{Crs, GeoTransform, geotiff};

    fn utm(w: u32, h: u32, bands: Vec<Vec<f32>>, color: ColorHint, data_type: &str, nodata: Option<f64>) -> Raster {
        let gt = GeoTransform { origin_x: 500_000.0, origin_y: 4_000_000.0, pixel_width: 30.0, pixel_height: -30.0 };
        Raster::new("t", w, h, bands, gt, Crs::from_epsg(32617).unwrap(), nodata, color, data_type).unwrap()
    }

    /// The default COG moves a float alpha to the bytes' scale, as the untiled writer does (#6402).
    #[test]
    fn a_float_or_signed_byte_alpha_keeps_its_opacity() {
        for (kind, alpha, nodata) in [
            ("Float32", [1.0, 0.0, 1.0], None),
            ("Float32", [255.0, 0.0, 128.0], None),
            ("Float32", [1.0, 0.0, 1.0], Some(255.0)),
            ("Int8", [127.0, 0.0, 64.0], None),
            ("Int8", [127.0, 0.0, 64.0], Some(255.0)),
        ] {
            let source = crate::raster::alpha_max(kind);
            let bands = vec![vec![10.0, 20.0, 30.0], vec![40.0; 3], vec![50.0; 3], alpha.to_vec()];
            let r = utm(3, 1, bands, ColorHint::Rgb { alpha: true }, kind, nodata);
            let back = geotiff::read(Cursor::new(write(&r, 0).unwrap()), "back").unwrap();
            let opacity =
                |r: &Raster, i: usize| ((r.bands[3].data[i] / crate::raster::alpha_max(&r.data_type)).clamp(0.0, 1.0) * 255.0).round();
            for i in 0..3 {
                assert_eq!(back.bands[0].data[i], r.bands[0].data[i], "{kind} {alpha:?} {nodata:?}");
                assert_eq!(opacity(&back, i), opacity(&r, i), "{kind} {alpha:?} {nodata:?}");
            }
            // Grey with alpha is planned apart from colour.
            let r = utm(3, 1, vec![vec![10.0, 20.0, 30.0], alpha.to_vec()], ColorHint::GrayAlpha, kind, nodata);
            let back = geotiff::read(Cursor::new(write(&r, 0).unwrap()), "back").unwrap();
            let opaque = crate::raster::alpha_max(&back.data_type);
            for (i, a) in alpha.iter().enumerate() {
                assert_eq!(
                    (back.bands[1].data[i] / opaque * 255.0).round(),
                    ((a / source).min(1.0) * 255.0).round(),
                    "grey {kind} {alpha:?} {nodata:?}"
                );
            }
        }
    }

    /// An overview's alpha is the mean of what is drawn: an alpha of 255 counts as opaque, 1. So
    /// too in a float file, kept where an opacity byte would be the no-data value.
    #[test]
    fn an_overview_averages_float_alpha_as_drawn() {
        let n = 514 * 2;
        let overview = |opaque: f32, nodata| {
            let alpha: Vec<f32> = (0..n).map(|i| if i % 2 == 0 { opaque } else { 0.0 }).collect();
            let bands = vec![vec![10.0; n], vec![40.0; n], vec![50.0; n], alpha];
            let r = utm(514, 2, bands, ColorHint::Rgb { alpha: true }, "Float32", nodata);
            let mut decoder = Decoder::new(Cursor::new(write(&r, 0).unwrap())).unwrap();
            decoder.next_image().unwrap();
            decoder.read_chunk(0).unwrap()
        };
        let DecodingResult::U8(tile) = overview(255.0, None) else { panic!("byte samples") };
        assert_eq!(tile[..4], [10, 40, 50, 128]);
        let DecodingResult::F32(tile) = overview(254.0, Some(255.0)) else { panic!("float samples") };
        assert_eq!(tile[..4], [10.0, 40.0, 50.0, 0.5]);
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Refuse {
        Write(usize),
        Seek(usize),
    }

    struct RefusingWriter {
        bytes: Cursor<Vec<u8>>,
        refuse: Option<Refuse>,
        writes: usize,
        seeks: usize,
    }

    impl RefusingWriter {
        fn check(&self, operation: Refuse) -> std::io::Result<()> {
            if self.refuse == Some(operation) {
                return Err(std::io::Error::new(std::io::ErrorKind::StorageFull, "writer storage refusal"));
            }
            Ok(())
        }
    }

    impl Write for RefusingWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.writes += 1;
            self.check(Refuse::Write(self.writes))?;
            self.bytes.write(bytes)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Seek for RefusingWriter {
        fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
            self.seeks += 1;
            self.check(Refuse::Seek(self.seeks))?;
            self.bytes.seek(position)
        }
    }

    #[test]
    fn an_empty_colour_selection_with_alpha_has_no_bands() {
        let r = utm(1, 1, vec![vec![0.0]], ColorHint::Gray, "UInt8", None);
        assert!(colour_plan(&r, Vec::new(), true).unwrap().bands.is_empty());
    }

    /// Bands picked for a colour image go in the order given, the fourth as alpha, and one may be
    /// given twice; what isn't three bands of the raster is refused.
    #[test]
    fn a_colour_image_of_picked_bands_has_them_in_the_order_given() {
        let bands = (0..5).map(|b| vec![b as f32 * 10.0 + 5.0; 4]).collect();
        let r = utm(2, 2, bands, ColorHint::Gray, "UInt8", None);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.tif");
        for (picked, alpha) in [(vec![2, 0, 1], false), (vec![1, 1, 1], false), (vec![4, 2, 0, 3], true)] {
            write_file_rgb(&r, &picked, &path).unwrap();
            let back = geotiff::read(std::fs::File::open(&path).unwrap(), "s.tif").unwrap();
            assert_eq!((&back.color, back.data_type.as_str()), (&ColorHint::Rgb { alpha }, "UInt8"), "{picked:?}");
            let firsts: Vec<f32> = back.bands.iter().map(|b| b.data[0]).collect();
            assert_eq!(firsts, picked.iter().map(|b| *b as f32 * 10.0 + 5.0).collect::<Vec<_>>());
        }
        // Too few, one the raster doesn't have, and a fifth, which has no place in a colour image.
        for refused in [&[0, 1][..], &[0, 1, 5], &[0, 1, 2, 3, 4]] {
            assert!(write_file_rgb(&r, refused, &path).is_err(), "{refused:?}");
        }
    }

    #[test]
    fn writer_io_causes_survive_headers_pixels_and_tables() {
        use crate::error::ErrorCode;

        let r = utm(2, 2, vec![vec![1.25, 2.5, 3.75, 4.0]], ColorHint::Gray, "Float32", None);
        for writer in ["cog", "typed cog", "stream", "strips"] {
            let encode = |out: &mut RefusingWriter| -> Result<()> {
                match writer {
                    "cog" => write_to(&r, 0, Flavour::Classic, out).map(|_| ()),
                    "typed cog" => write_to_as(&r, 0, ExportOptions::default(), Flavour::Classic, out).map(|_| ()),
                    "stream" => {
                        let mut stream = TileStream::new(&r, 2, 2, Samples::Floats, out)?;
                        stream.put(&r.bands[0].data)?;
                        stream.finish().map(|_| ())
                    }
                    _ => write_strips(
                        Strips {
                            w: 2,
                            h: 2,
                            spp: 1,
                            sample: Sample::Float32,
                            photometric: 1,
                            extra: Vec::new(),
                            classes: false,
                            tags: Vec::new(),
                        },
                        out,
                        |rows, bytes| {
                            bytes.extend(r.bands[0].data[rows.start * 2..rows.end * 2].iter().flat_map(|v| v.to_le_bytes()));
                            Ok(())
                        },
                    ),
                }
            };
            let mut out = RefusingWriter { bytes: Cursor::new(Vec::new()), refuse: None, writes: 0, seeks: 0 };
            encode(&mut out).unwrap();
            let seeks = out.seeks;
            let mut dec = Decoder::new(Cursor::new(out.bytes.into_inner())).unwrap();
            assert_eq!(dec.dimensions().unwrap(), (2, 2), "{writer}");
            let DecodingResult::F32(pixels) = dec.read_image().unwrap() else { panic!("{writer}: expected float pixels") };
            assert_eq!(pixels, vec![1.25, 2.5, 3.75, 4.0], "{writer}");

            // First seek/header write, pixel write, table patch and final seek back to the end.
            for refuse in [Refuse::Seek(1), Refuse::Write(1), Refuse::Write(2), Refuse::Write(3), Refuse::Seek(seeks)] {
                let mut out = RefusingWriter { bytes: Cursor::new(Vec::new()), refuse: Some(refuse), writes: 0, seeks: 0 };
                let error = encode(&mut out).unwrap_err();
                assert_eq!(error.code(), Some(ErrorCode::StorageFull), "{writer}, {refuse:?}: {error}");
                let DataError::Io(cause) = error else { panic!("{writer}, {refuse:?}: lost I/O cause") };
                assert_eq!(cause.kind(), std::io::ErrorKind::StorageFull);
                assert_eq!(cause.to_string(), "writer storage refusal");
            }
        }
    }

    /// An alpha cell equal to the no-data value is drawn see-through on the map, so the COG
    /// writes it with alpha 0; the other cells keep their opacity.
    #[test]
    fn an_alpha_cell_holding_no_data_is_written_see_through() {
        let bands = vec![vec![100.0, -200.0, 300.0], vec![5.0; 3], vec![6.0; 3], vec![32767.0, 16384.0, 32766.0]];
        let r = utm(3, 1, bands, ColorHint::Rgb { alpha: true }, "Int16", Some(32767.0));
        let back = geotiff::read(Cursor::new(write(&r, 0).unwrap()), "back").unwrap();
        let opacity = |r: &Raster, i: usize| {
            let a = r.bands[3].data[i];
            if r.is_valid(a) { ((a / crate::raster::alpha_max(&r.data_type)).clamp(0.0, 1.0) * 255.0).round() } else { 0.0 }
        };
        assert_eq!(opacity(&back, 0), 0.0, "{:?}", back.bands[3].data);
        assert_eq!((opacity(&back, 1), opacity(&back, 2)), (opacity(&r, 1), opacity(&r, 2)), "{:?}", back.bands[3].data);
        assert!(opacity(&back, 2) > 250.0);
    }

    /// An overview's alpha counts a cell whose alpha is the no-data value as see-through (0): a
    /// block half of them is half opaque, not opaque.
    #[test]
    fn an_overview_counts_a_no_data_alpha_as_see_through() {
        let bands = vec![vec![10.0; 4], vec![20.0; 4], vec![30.0; 4], vec![0.0, 255.0, 0.0, 255.0]];
        let r = utm(2, 2, bands, ColorHint::Rgb { alpha: true }, "UInt8", Some(0.0));
        let p = plan(&r, 0).unwrap();
        assert_eq!(p.alpha, Some(3));
        let mut out = vec![0.0; p.bands.len()];
        block(&r, &p, 2, 0, 0, &mut out);
        assert!((out[3] - 127.5).abs() < 1.0, "{out:?}");
    }

    /// The tiles of a band of floats, made row by row, hold what [`block`] gives for each cell, to
    /// the bit: at every level, past the image's edges, over empty cells, for means and classes.
    #[test]
    fn a_float_bands_tiles_are_its_blocks() {
        let (w, h) = (1301u32, 647u32);
        let mut x = 0x9e37_79b9u32;
        let data: Vec<f32> = (0..w * h)
            .map(|i| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                match x % 11 {
                    0 => f32::NAN,
                    1 => -9999.0,
                    2 if i > 400_000 => f32::INFINITY,
                    3 => -0.0,
                    // A corner with no value at all.
                    _ if i % w > 1200 && i / w > 500 => f32::NAN,
                    _ => (x >> 8) as f32 * 1e-3 - 5000.0,
                }
            })
            .collect();
        for nodata in [None, Some(-9999.0)] {
            let r = utm(w, h, vec![data.clone()], ColorHint::Gray, "Float32", nodata);
            for (categorical, factor) in [(false, 1), (false, 2), (false, 4), (false, 8), (true, 1), (true, 2), (true, 8)] {
                let p = Plan { categorical, ..plan(&r, 0).unwrap() };
                assert_eq!((p.sample, p.nodata), (Sample::Float32, nodata));
                let lv = Level::new(w.div_ceil(factor), h.div_ceil(factor), factor as usize);
                for (tx, ty) in (0..lv.down).flat_map(|ty| (0..lv.across).map(move |tx| (tx, ty))) {
                    let made = tile_samples(&r, &p, &lv, tx, ty);
                    let mut want = Vec::new();
                    for (y, x) in (0..TILE).flat_map(|y| (0..TILE).map(move |x| (ty * TILE + y, tx * TILE + x))) {
                        let mut px = [f32::NAN];
                        if y < lv.h && x < lv.w {
                            block(&r, &p, lv.factor, x as usize, y as usize, &mut px);
                        }
                        let v = if px[0].is_nan() { nodata.unwrap_or(f64::NAN) as f32 } else { px[0] };
                        want.extend(v.to_le_bytes());
                    }
                    assert!(made == want, "tile {tx} {ty} by {factor}, classes {categorical}, no-data {nodata:?}");
                }
            }
        }
    }

    #[test]
    fn retained_integer_overview_avoids_nodata_collision() {
        let w = TILE + 2;
        let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
        let template = Raster::new("t", 1, 1, vec![vec![0.0]], gt, Crs::LonLat, Some(0.0), ColorHint::Gray, "Int16").unwrap();
        let mut cells = vec![0.0; 2 * w as usize];
        for row in cells.chunks_exact_mut(w as usize) {
            row[..2].copy_from_slice(&[-1.0, 1.0]);
        }
        let mut out = Cursor::new(Vec::new());
        let mut stream = TileStream::new(&template, w, 2, Samples::Source, &mut out).unwrap().keeping(TILE as usize * TILE as usize);
        stream.put(&cells).unwrap();
        let (_, kept) = stream.finish().unwrap();
        let kept = kept.unwrap();
        let reader = geotiff::reader(Cursor::new(out.into_inner())).unwrap();
        let written = geotiff::read_limited(reader, "t", w.div_ceil(2) as usize, None).unwrap();
        assert_eq!(kept.overview, Some((w, 2)));
        assert_eq!(kept.bands[0].data, written.bands[0].data);
        assert_eq!(kept.value(0, 0, 0), Some(1.0));
        assert_eq!(kept.value(0, 1, 0), None);
    }

    /// A [`Samples::Source`] stream writes the template's own type, and refuses a pixel with no
    /// value that whole numbers without a no-data value can't mark.
    #[test]
    fn a_source_stream_keeps_the_templates_pixel_type() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
        let template =
            |kind: &str, nodata| Raster::new("t", 3, 2, vec![vec![1.0; 6]], gt, Crs::LonLat, nodata, ColorHint::Gray, kind).unwrap();
        for (kind, nodata, values) in
            [("UInt16", Some(65535.0), vec![0.0, 1.0, 40000.0, 65535.0, 2.0, 3.0]), ("Int16", None, vec![-5.0, 1.0, 2.0, 3.0, 4.0, 5.0])]
        {
            let mut out = Cursor::new(Vec::new());
            let mut stream = TileStream::new(&template(kind, nodata), 3, 2, Samples::Source, &mut out).unwrap();
            stream.put(&values).unwrap();
            stream.finish().unwrap();
            let read = geotiff::read(Cursor::new(out.into_inner()), "t").unwrap();
            assert_eq!((read.data_type.as_str(), read.nodata), (kind, nodata));
            assert_eq!(*read.bands[0].data, values);
        }
        let mut out = Cursor::new(Vec::new());
        let mut stream = TileStream::new(&template("Int16", None), 3, 2, Samples::Source, &mut out).unwrap();
        assert!(stream.put(&[1.0, f32::NAN, 2.0, 3.0, 4.0, 5.0]).is_err());
        assert!(stream.needs_floats());

        // Alpha marks the grey band before it, not a band after it: that one needs floats.
        let grey_alpha = Raster::new("t", 3, 2, vec![vec![1.0; 6]; 3], gt, Crs::LonLat, Some(99.0), ColorHint::GrayAlpha, "UInt8").unwrap();
        let (opaque, plain, holed) = (vec![255.0; 6], vec![1.0; 6], vec![1.0, 99.0, 2.0, 3.0, 4.0, 5.0]);
        let mut out = Cursor::new(Vec::new());
        let mut stream = TileStream::new(&grey_alpha, 3, 2, Samples::Source, &mut out).unwrap();
        stream.put_bands(&[&holed, &opaque, &plain]).unwrap();
        stream.finish().unwrap();
        let mut out = Cursor::new(Vec::new());
        let mut stream = TileStream::new(&grey_alpha, 3, 2, Samples::Source, &mut out).unwrap();
        assert!(stream.put_bands(&[&plain, &opaque, &holed]).is_err());
        assert!(stream.needs_floats());
    }

    /// An overview's mean that comes to the no-data value of a whole-number file, or past it at a
    /// coarser level, stays a value; four pixels with none stay without.
    #[test]
    fn an_overview_mean_equal_to_no_data_is_not_empty() {
        let (w, h) = (1100u32, 1100u32);
        let data: Vec<f32> = (0..h)
            .flat_map(|y| {
                (0..w).map(move |x| {
                    if x < 4 && y < 4 {
                        0.0
                    } else if x % 2 == 0 {
                        -1.0
                    } else {
                        1.0
                    }
                })
            })
            .collect();
        let template = utm(1, 1, vec![vec![0.0]], ColorHint::Gray, "Int16", Some(0.0));
        let mut out = Cursor::new(Vec::new());
        let mut stream = TileStream::new(&template, w, h, Samples::Source, &mut out).unwrap();
        stream.put(&data).unwrap();
        stream.finish().unwrap();
        let bytes = out.into_inner();
        for (lw, lh, empty) in [(550u32, 550u32, 2), (275, 275, 1)] {
            let level = geotiff::read_limited(geotiff::reader(Cursor::new(&bytes)).unwrap(), "o", (lw * lh) as usize, None).unwrap();
            assert_eq!((level.width, level.height), (lw, lh));
            for y in 0..i64::from(lh) {
                for x in 0..i64::from(lw) {
                    assert_eq!(level.value(0, x, y).is_none(), x < empty && y < empty, "{lw}: {x},{y}");
                }
            }
        }
    }

    /// An overview's pixel is the mean of the pixels with a value it covers: none, NaN or infinite
    /// left out, an odd last row or column covering itself alone, and no-data where it covers
    /// none with one.
    #[test]
    fn overview_rows_average_the_pixels_with_a_value() {
        let nd = -9999.0;
        assert_eq!(average_rows(&[1.0, f32::NAN, 5.0], 3, nd), [1.0, 5.0]);
        assert_eq!(average_rows(&[f32::INFINITY, 2.0, 4.0, 6.0], 2, nd), [4.0]);
        assert_eq!(average_rows(&[nd, f32::NAN, 3.0, 8.0, nd, nd], 3, nd), [8.0, 3.0]);
        assert_eq!(average_rows(&[nd, nd, 1.0, 3.0], 2, nd), [2.0]);
        assert_eq!(average_rows(&[nd, f32::NEG_INFINITY], 2, nd), [nd]);
    }

    /// A copy's or a float stream's named classes and colour indexes take a pixel in overviews,
    /// as [`write_to`] takes them, and keep the stream's pixel type.
    #[test]
    fn a_stream_of_class_codes_picks_one_in_its_overviews() {
        let (w, h) = (1100u32, 2u32);
        let data: Vec<f32> = (0..w * h).map(|i| if (i % w).is_multiple_of(2) { 1.0 } else { 3.0 }).collect();
        let mut named = utm(1, 1, vec![vec![1.0]], ColorHint::Gray, "UInt8", None);
        named.bands[0].classes = vec![String::new(), "Water".into(), String::new(), "Land".into()];
        let table = utm(1, 1, vec![vec![1.0]], ColorHint::Palette(vec![[0, 0, 0, 255]; 256]), "UInt8", None);
        for (template, samples, kind) in
            [(&named, Samples::Source, "UInt8"), (&named, Samples::Floats, "Float32"), (&table, Samples::Floats, "Float32")]
        {
            let mut out = Cursor::new(Vec::new());
            let mut stream = TileStream::new(template, w, h, samples, &mut out).unwrap();
            stream.put(&data).unwrap();
            stream.finish().unwrap();
            let bytes = out.into_inner();
            let level = geotiff::read_limited(geotiff::reader(Cursor::new(&bytes)).unwrap(), "o", 550, None).unwrap();
            assert_eq!((level.width, level.height, level.data_type.as_str()), (550, 1, kind));
            assert!(level.bands[0].data.iter().all(|v| *v == 1.0), "{kind}: a code of the four, not their mean");
        }
        // Per-band categorical sampling: class names on band 1 must not stop band 2 from averaging.
        let continuous: Vec<f32> = (0..w * h).map(|i| if (i % w).is_multiple_of(2) { 10.0 } else { 20.0 }).collect();
        let mut mixed = utm(1, 1, vec![vec![1.0], vec![10.0]], ColorHint::Gray, "UInt8", None);
        mixed.bands[0].classes = vec![String::new(), "Water".into(), String::new(), "Land".into()];
        let mut out = Cursor::new(Vec::new());
        let mut stream = TileStream::new(&mixed, w, h, Samples::Source, &mut out).unwrap();
        stream.put_bands(&[data.as_slice(), continuous.as_slice()]).unwrap();
        stream.finish().unwrap();
        let bytes = out.into_inner();
        let level = geotiff::read_limited(geotiff::reader(Cursor::new(&bytes)).unwrap(), "o", 1100, None).unwrap();
        assert_eq!((level.width, level.height, level.bands.len()), (550, 1, 2));
        assert!(level.bands[0].data.iter().all(|v| *v == 1.0), "named-class band picks a pixel");
        assert!(level.bands[1].data.iter().all(|v| *v == 15.0), "unnamed continuous band averages");
    }

    /// A classes' overview pixel is a class one of its four pixels is, the first with a value,
    /// never an average between two.
    #[test]
    fn overview_rows_of_classes_take_a_class() {
        let nd = -9999.0;
        assert_eq!(pick_rows(&[1.0, 3.0, 3.0, 1.0], 2, nd), [1.0]);
        assert_eq!(pick_rows(&[nd, f32::NAN, 2.0, 1.0], 2, nd), [2.0]);
        assert_eq!(pick_rows(&[nd, nd, 4.0, nd, nd, nd], 3, nd), [nd, 4.0]);
    }

    /// A hillshade's template (bytes, no-data 0) is streamed as bytes: it reads
    /// back as `UInt8`, whole numbers, its no-data kept, and the overview kept is bytes too.
    #[test]
    fn a_stream_of_bytes_is_written_as_bytes() {
        let (w, h) = (700u32, 600u32);
        let value = |x: u32, y: u32| if (x + y).is_multiple_of(53) { 0.0 } else { f32::from(((x * 3 + y) % 254 + 1) as u8) };
        let data: Vec<f32> = (0..h).flat_map(|y| (0..w).map(move |x| value(x, y))).collect();
        let template = utm(1, 1, vec![vec![0.0]], ColorHint::Gray, "UInt8", Some(0.0));
        let mut out = Cursor::new(Vec::new());
        let mut stream = TileStream::new(&template, w, h, Samples::Hillshade, &mut out).unwrap().keeping(1 << 18);
        stream.put(&data).unwrap();
        let (info, kept) = stream.finish().unwrap();
        assert_eq!(info.levels, vec![(700, 600), (350, 300)]);
        let kept = kept.unwrap();
        assert_eq!((kept.width, kept.data_type.as_str(), kept.nodata), (350, "UInt8", Some(0.0)));
        assert!(kept.bands[0].data.iter().all(|v| v.fract() == 0.0 && (0.0..=255.0).contains(v)));
        let back = geotiff::read(Cursor::new(out.into_inner()), "back").unwrap();
        assert_eq!((back.width, back.height, back.data_type.as_str(), back.nodata), (w, h, "UInt8", Some(0.0)));
        for y in 0..h {
            for x in 0..w {
                let v = value(x, y);
                assert_eq!(back.value(0, i64::from(x), i64::from(y)), (v != 0.0).then_some(v), "{x},{y}");
            }
        }
    }

    /// A raster streamed in pieces of uneven rows (#2865) reads back pixel for pixel, its no-data
    /// value kept, and each overview the average two by two of the level before; the layout's
    /// reader finds every level.
    #[test]
    fn a_streamed_raster_reads_back_with_its_overviews() {
        let (w, h) = (1300u32, 1100u32);
        let value = |x: u32, y: u32| if (x * 7 + y * 3).is_multiple_of(97) { f32::NAN } else { (x as f32) * 0.5 - (y as f32) * 0.25 };
        let data: Vec<f32> = (0..h).flat_map(|y| (0..w).map(move |x| value(x, y))).collect();
        let template = utm(1, 1, vec![vec![0.0]], ColorHint::Gray, "Float32", Some(-9999.0));
        let write = |threads| {
            crate::threads::within_share(threads, usize::MAX, || {
                let mut out = Cursor::new(Vec::new());
                let mut stream = TileStream::new(&template, w, h, Samples::Floats, &mut out).unwrap();
                let mut at = 0usize;
                for rows in [1usize, 300, 511, 7, 281] {
                    let n = rows * w as usize;
                    stream.put(&data[at..at + n]).unwrap();
                    at += n;
                }
                assert!(stream.put(&data[..w as usize]).is_err(), "a row past the image");
                let (info, kept) = stream.finish().unwrap();
                assert_eq!(info.levels, vec![(1300, 1100), (650, 550), (325, 275)]);
                assert!(kept.is_none(), "nothing kept unless asked");
                out.into_inner()
            })
        };
        let bytes = write(4);
        assert!(bytes == write(1), "tile and overview bytes depend on thread count");
        let back = geotiff::read(Cursor::new(&bytes), "back").unwrap();
        assert_eq!((back.width, back.height, back.nodata, back.transform), (w, h, Some(-9999.0), template.transform));
        for y in 0..h {
            for x in 0..w {
                let want = value(x, y);
                let got = back.value(0, i64::from(x), i64::from(y));
                assert_eq!(got, (!want.is_nan()).then_some(want), "{x},{y}");
            }
        }
        // Each overview is its level before averaged two by two.
        let mut before = data.iter().map(|v| if v.is_nan() { -9999.0 } else { *v }).collect::<Vec<f32>>();
        let mut bw = w as usize;
        for (lw, lh) in [(650u32, 550u32), (325, 275)] {
            let want = average_rows(&before, bw, -9999.0);
            let level = geotiff::read_limited(geotiff::reader(Cursor::new(&bytes)).unwrap(), "o", (lw * lh) as usize, None).unwrap();
            assert_eq!((level.width, level.height), (lw, lh));
            assert_eq!(level.bands[0].data, want, "the {lw} × {lh} overview");
            (before, bw) = (want, lw as usize);
        }
        let Ok(crate::raster::cog::Parse::Done(layout)) = crate::raster::cog::layout(&crate::raster::cog::Sparse::default().with(0, bytes))
        else {
            panic!("not a tiled GeoTIFF the reader reads in place");
        };
        assert_eq!(layout.levels.len(), 3);
        // Rows that aren't whole rows, and an image left short, are errors.
        let mut out = Cursor::new(Vec::new());
        let mut stream = TileStream::new(&template, w, h, Samples::Floats, &mut out).unwrap();
        assert!(stream.put(&data[..5]).is_err());
        stream.put(&data[..w as usize]).unwrap();
        assert!(stream.finish().is_err());
    }

    /// A stream of several bands (#2865): an RGB template's three are written as red, green and
    /// blue, five plain ones as grey with four more, each read back pixel for pixel, with its
    /// name, the colour it was given, and its overviews averaged band by band; the overview kept
    /// holds every band. Bands given unevenly are an error.
    #[test]
    fn a_streamed_raster_of_several_bands_reads_back_band_by_band() {
        let (w, h) = (700u32, 600u32);
        let value = |b: usize, x: u32, y: u32| {
            if (x * 7 + y * 3 + b as u32).is_multiple_of(89) { f32::NAN } else { (x as f32) * 0.5 - (y as f32) * 0.25 + b as f32 * 100.0 }
        };
        for (n, color) in [
            (3usize, ColorHint::Rgb { alpha: false }),
            (5, ColorHint::Gray),
            (5, ColorHint::Rgb { alpha: false }),
            (3, ColorHint::GrayAlpha),
        ] {
            let bands: Vec<Vec<f32>> = (0..n).map(|b| (0..h).flat_map(|y| (0..w).map(move |x| value(b, x, y))).collect()).collect();
            let mut template = utm(1, 1, vec![vec![0.0]; n], color.clone(), "Float32", Some(-9999.0));
            template.bands.iter_mut().enumerate().for_each(|(b, band)| {
                band.name = format!("band {b}");
                band.wavelength = Some(500.0 + b as f64);
            });
            let mut out = Cursor::new(Vec::new());
            let mut stream = TileStream::new(&template, w, h, Samples::Floats, &mut out).unwrap().keeping(1 << 20);
            assert!(stream.put(&bands[0][..w as usize]).is_err(), "one band of {n}");
            let mut at = 0usize;
            for rows in [3usize, 509, 88] {
                let m = rows * w as usize;
                let rows: Vec<&[f32]> = bands.iter().map(|b| &b[at..at + m]).collect();
                stream.put_bands(&rows).unwrap();
                at += m;
            }
            let (info, kept) = stream.finish().unwrap();
            assert_eq!(info.levels, vec![(700, 600), (350, 300)], "{n} bands");
            let bytes = out.into_inner();
            let back = geotiff::read(Cursor::new(&bytes), "back").unwrap();
            // With alpha (grey and alpha), alpha says which pixels have a value, so no no-data
            // value is written and the pixels are as the alpha test below has them.
            let alpha = color == ColorHint::GrayAlpha;
            assert_eq!(
                (back.width, back.height, back.nodata, back.band_count(), &back.color),
                (w, h, (!alpha).then_some(-9999.0), n, &color),
                "{n} bands"
            );
            for (b, band) in back.bands.iter().enumerate() {
                assert_eq!(band.name, format!("band {b}"));
                for y in (0..h).filter(|_| !alpha) {
                    for x in 0..w {
                        let want = value(b, x, y);
                        assert_eq!(back.value(b, i64::from(x), i64::from(y)), (!want.is_nan()).then_some(want), "band {b} {x},{y}");
                    }
                }
            }
            let level = geotiff::read_limited(geotiff::reader(Cursor::new(&bytes)).unwrap(), "o", 350 * 300 * n, None).unwrap();
            let kept = kept.unwrap();
            assert_eq!((level.width, level.height, kept.width, kept.height, kept.band_count()), (350, 300, 350, 300, n));
            for (b, data) in bands.iter().enumerate().filter(|_| !alpha) {
                let filled: Vec<f32> = data.iter().map(|v| if v.is_nan() { -9999.0 } else { *v }).collect();
                let want = average_rows(&filled, w as usize, -9999.0);
                assert_eq!(level.bands[b].data, want, "{n} bands: band {b}'s overview");
                assert_eq!(kept.bands[b].data, want, "{n} bands: band {b} kept");
            }
            assert_eq!(kept.color, color);
            assert!(
                kept.bands.iter().enumerate().all(|(b, band)| band.wavelength == Some(500.0 + b as f64)),
                "{n} bands: wavelengths kept"
            );
            // The in-place reader finds every band and the colour too.
            let Ok(crate::raster::cog::Parse::Done(layout)) =
                crate::raster::cog::layout(&crate::raster::cog::Sparse::default().with(0, bytes))
            else {
                panic!("not a tiled GeoTIFF the reader reads in place");
            };
            assert_eq!((layout.bands, &layout.color, layout.levels.len()), (n, &color, 2), "{n} bands in place");
        }
        // With alpha, alpha says which pixels have a value: no no-data value is written, an
        // integer template's alpha is held on a float's scale, opaque at 1, a black pixel's colour
        // (the template's no-data, 0) stays black, a pixel with none is see-through, and an
        // overview's colours are weighted by alpha, a see-through pixel's counting for nothing.
        let (w, h) = (600u32, 600u32);
        let mut rgba = utm(1, 1, vec![vec![0.0]; 4], ColorHint::Rgb { alpha: true }, "UInt8", Some(0.0));
        rgba.bands.iter_mut().for_each(|b| b.name = String::new());
        let mut out = Cursor::new(Vec::new());
        let mut stream = TileStream::new(&rgba, w, h, Samples::Floats, &mut out).unwrap().keeping(1 << 20);
        let px = (w * h) as usize;
        let (mut red, mut colour, mut alpha) = (vec![50.0f32; px], vec![50.0f32; px], vec![255.0f32; px]);
        alpha[0] = 128.0;
        red[1] = 0.0;
        let at = |x: usize, y: usize| y * w as usize + x;
        for x in [2, 3] {
            (red[at(x, 2)], colour[at(x, 2)]) = (200.0, 200.0);
            (red[at(x, 3)], colour[at(x, 3)], alpha[at(x, 3)]) = (0.0, 0.0, 0.0);
        }
        stream.put_bands(&[&red, &colour, &colour, &alpha]).unwrap();
        let (_, kept) = stream.finish().unwrap();
        let back = geotiff::read(Cursor::new(out.into_inner()), "back").unwrap();
        assert_eq!((&back.color, back.nodata), (&ColorHint::Rgb { alpha: true }, None));
        assert_eq!((back.value(3, 1, 0), back.value(3, 0, 0), back.value(0, 1, 0)), (Some(1.0), Some(128.0 / 255.0), Some(0.0)));
        let kept = kept.unwrap();
        assert_eq!((kept.width, kept.nodata, &kept.color), (300, None, &ColorHint::Rgb { alpha: true }));
        let one = |b: usize, x: usize, y: usize| kept.bands[b].data[y * 300 + x];
        let corner = ((128.0f64 + 3.0 * 255.0) / 4.0) as f32 / 255.0;
        let red_corner = ((50.0 * 128.0 + 50.0 * 255.0 * 2.0) / (128.0 + 255.0 * 3.0)) as f32;
        assert_eq!((one(3, 0, 0), one(0, 0, 0), one(3, 2, 0)), (corner, red_corner, 1.0));
        assert_eq!((one(0, 1, 1), one(3, 1, 1)), (200.0, 0.5), "see-through pixels darken nothing and halve alpha");
        // An overview's alpha is a mean of alphas, kept whatever it comes to: one of 64 and 192 is
        // 128, the template's no-data value here, and still half see-through.
        let mut rgba = utm(1, 1, vec![vec![0.0]; 4], ColorHint::Rgb { alpha: true }, "UInt8", Some(128.0));
        rgba.bands.iter_mut().for_each(|b| b.name = String::new());
        let mut out = Cursor::new(Vec::new());
        let mut stream = TileStream::new(&rgba, w, h, Samples::Floats, &mut out).unwrap().keeping(1 << 20);
        let checker: Vec<f32> = (0..px).map(|i| if (i % w as usize + i / w as usize).is_multiple_of(2) { 64.0 } else { 192.0 }).collect();
        let colour = vec![50.0f32; px];
        stream.put_bands(&[&colour, &colour, &colour, &checker]).unwrap();
        let (_, kept) = stream.finish().unwrap();
        let bytes = out.into_inner();
        let level = geotiff::read_limited(geotiff::reader(Cursor::new(&bytes)).unwrap(), "o", 300 * 300 * 4, None).unwrap();
        assert_eq!(level.width, 300);
        assert!(level.bands[3].data.iter().all(|a| *a == 128.0 / 255.0), "the file's overview");
        assert!(kept.unwrap().bands[3].data.iter().all(|a| *a == 128.0 / 255.0), "the overview kept");
        // More bands than a reader decodes a tile of are refused; the plan counts the overview
        // kept, the coarsest level when none fits.
        let many = utm(1, 1, vec![vec![0.0]; TileStream::<Cursor<Vec<u8>>>::most_bands() + 1], ColorHint::Gray, "Float32", None);
        assert!(TileStream::new(&many, 10, 10, Samples::Floats, &mut Cursor::new(Vec::new())).is_err());
        let peak = |kept: usize| TileStream::<Cursor<Vec<u8>>>::peak(2048, 2048, 32, kept);
        assert_eq!(peak(0), peak(512 * 512 * 32), "the 512 × 512 level kept either way");
        // A hillshade is one band.
        let shade = utm(1, 1, vec![vec![0.0]; 2], ColorHint::Gray, "UInt8", Some(0.0));
        assert!(TileStream::new(&shade, 10, 10, Samples::Hillshade, &mut Cursor::new(Vec::new())).is_err());
    }

    /// 3000 × 2000 colour pixels: red rises across, green down, blue is a checker of 2 × 2 blocks.
    fn big_rgb() -> Raster {
        let (w, h) = (3000u32, 2000u32);
        let mut bands = vec![Vec::new(), Vec::new(), Vec::new()];
        for y in 0..h {
            for x in 0..w {
                bands[0].push((x % 256) as f32);
                bands[1].push((y % 256) as f32);
                bands[2].push(if (x / 2 + y / 2) % 2 == 0 { 200.0 } else { 100.0 });
            }
        }
        utm(w, h, bands, ColorHint::Rgb { alpha: false }, "UInt8", None)
    }

    /// What `dec` says about the image it is on: size, tile size, tile offsets, compression.
    fn level(dec: &mut Decoder<Cursor<&[u8]>>) -> ((u32, u32), u32, Vec<u64>, u16) {
        let tw = dec.find_tag_unsigned::<u32>(Tag::TileWidth).unwrap().unwrap();
        let offsets = dec.find_tag_unsigned_vec::<u64>(Tag::TileOffsets).unwrap().unwrap();
        let comp = dec.find_tag_unsigned::<u16>(Tag::Compression).unwrap().unwrap();
        (dec.dimensions().unwrap(), tw, offsets, comp)
    }

    #[test]
    fn layout_is_a_cog() {
        let r = big_rgb();
        let bytes = write(&r, 0).unwrap();
        assert_eq!(&bytes[..4], b"II*\0", "classic TIFF when it fits");
        let mut dec = Decoder::new(Cursor::new(bytes.as_slice())).unwrap();
        let mut levels = Vec::new();
        loop {
            levels.push(level(&mut dec));
            if !dec.more_images() {
                break;
            }
            dec.next_image().unwrap();
        }
        // Each overview half the last, down to one tile.
        let sizes: Vec<_> = levels.iter().map(|l| l.0).collect();
        assert_eq!(sizes, [(3000, 2000), (1500, 1000), (750, 500), (375, 250)]);
        assert!(levels.iter().all(|l| l.1 == 512 && l.3 == 8));
        // Tiles: 6 × 4, 3 × 2, 2 × 1, 1 × 1.
        assert_eq!(levels.iter().map(|l| l.2.len()).collect::<Vec<_>>(), [24, 6, 2, 1]);
        // The smallest overview's tiles come first and the full image's last, each in file order,
        // and every directory lies before the first tile.
        let mut last = 0;
        for l in levels.iter().rev() {
            for o in &l.2 {
                assert!(*o > last, "tiles run forward through the file");
                last = *o;
            }
        }
        let first_tile = levels.last().unwrap().2[0];
        assert!(first_tile < levels[0].2[0]);
        let mut ifds_end = 0usize;
        // The directories chain from byte 8; the last chain pointer is 0.
        let mut at = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        for _ in 0..levels.len() {
            let n = u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap()) as usize;
            ifds_end = at + 2 + 12 * n + 4;
            at = u32::from_le_bytes(bytes[ifds_end - 4..ifds_end].try_into().unwrap()) as usize;
        }
        assert_eq!(at, 0);
        assert!((ifds_end as u64) < first_tile);
    }

    #[test]
    fn reads_back_with_the_same_georeferencing_and_pixels() {
        let r = big_rgb();
        let back = geotiff::read(Cursor::new(write(&r, 0).unwrap()), "back").unwrap();
        assert_eq!((back.width, back.height, back.band_count()), (3000, 2000, 3));
        assert_eq!(back.crs.epsg(), 32617);
        assert_eq!(back.transform, r.transform);
        assert_eq!(back.color, ColorHint::Rgb { alpha: false });
        assert_eq!(back.data_type, "UInt8");
        for (b, x, y) in [(0, 0, 0), (0, 2999, 1999), (1, 1500, 1234), (2, 511, 511), (2, 512, 513), (0, 1024, 7)] {
            assert_eq!(back.value(b, x, y), r.value(b, x, y), "band {b} at {x},{y}");
        }
        // The same pixels, all of them.
        assert!(back.bands.iter().zip(&r.bands).all(|(a, b)| a.data == b.data));
    }

    #[test]
    fn overviews_are_block_averages() {
        let r = big_rgb();
        let bytes = write(&r, 0).unwrap();
        let mut dec = Decoder::new(Cursor::new(bytes.as_slice())).unwrap();
        // Overview 2 (index 2): 750 × 500, a block of 4 × 4 full pixels each.
        dec.seek_to_image(2).unwrap();
        assert_eq!(dec.dimensions().unwrap(), (750, 500));
        let DecodingResult::U8(px) = dec.read_image().unwrap() else { panic!("bytes") };
        let at = |x: usize, y: usize, b: usize| px[(y * 750 + x) * 3 + b];
        // Blue: 2 × 2 blocks alternate 200 and 100, so any 4 × 4 block averages 150.
        assert_eq!(at(10, 10, 2), 150);
        // Red is x mod 256 over x in 4k..4k+4: mean 4k + 1.5 → rounds to 4k + 2 (k = 5 → 21.5 → 22).
        assert_eq!(at(5, 3, 0), 22);
        // Green: y mod 256 over 4j..4j+4 (j = 3 → 13.5 → 14).
        assert_eq!(at(0, 3, 1), 14);
    }

    #[test]
    fn raster_export_review_named_classes_keep_codes_in_float_overviews() {
        let (w, h) = (700u32, 4u32);
        let data = (0..w * h).map(|i| if i % w < 2 { f32::NAN } else { (i % 2) as f32 }).collect();
        let mut r = utm(w, h, vec![data], ColorHint::Gray, "UInt8", None);
        r.bands[0].classes = vec!["Water".into(), "Land".into()];
        let bytes = write(&r, 0).unwrap();
        let ov = geotiff::read_limited(geotiff::reader(Cursor::new(bytes.as_slice())).unwrap(), "o", 1500, None).unwrap();
        assert_eq!((ov.width, ov.height), (350, 2));
        assert_eq!(ov.value(0, 0, 0), None);
        assert!(ov.bands[0].data.iter().all(|v| v.is_nan() || *v == 0.0 || *v == 1.0), "no averaged class codes");
        assert_eq!(ov.bands[0].classes, r.bands[0].classes);
        r.bands[0].classes.clear();
        let bytes = write(&r, 0).unwrap();
        let ov = geotiff::read_limited(geotiff::reader(Cursor::new(bytes.as_slice())).unwrap(), "o", 1500, None).unwrap();
        assert_eq!(ov.value(0, 2, 0), Some(0.5), "continuous float overviews still average");
    }

    #[test]
    fn edges_of_odd_sizes_average_what_is_there() {
        // 1025 × 3 floats: the second overview's last column averages one pixel column, and the
        // one row of the overview below is 1 pixel tall.
        let (w, h) = (1025u32, 3u32);
        let data: Vec<f32> = (0..w * h).map(|i| (i % w) as f32).collect();
        let r = utm(w, h, vec![data], ColorHint::Gray, "Float32", None);
        let bytes = write(&r, 0).unwrap();
        let mut dec = Decoder::new(Cursor::new(bytes.as_slice())).unwrap();
        dec.seek_to_image(1).unwrap();
        assert_eq!(dec.dimensions().unwrap(), (513, 2));
        let DecodingResult::F32(px) = dec.read_image().unwrap() else { panic!("floats") };
        assert_eq!(px[0], 0.5);
        assert_eq!(px[512], 1024.0, "the last column is a lone pixel");
    }

    #[test]
    fn no_data_is_kept_and_skipped_in_averages() {
        let (w, h) = (600u32, 600u32);
        let mut data = vec![10.0f32; (w * h) as usize];
        // The first 2 × 2 block is half no-data; the second wholly.
        data[0] = -9999.0;
        data[1] = -9999.0;
        for i in [2, 3, w as usize + 2, w as usize + 3] {
            data[i] = -9999.0;
        }
        let r = utm(w, h, vec![data], ColorHint::Gray, "Float32", Some(-9999.0));
        let bytes = write(&r, 0).unwrap();
        let back = geotiff::read(Cursor::new(bytes.as_slice()), "b").unwrap();
        assert_eq!(back.nodata, Some(-9999.0));
        assert_eq!(back.value(0, 0, 0), None);
        assert_eq!(back.value(0, 4, 0), Some(10.0));
        let mut dec = Decoder::new(Cursor::new(bytes.as_slice())).unwrap();
        dec.seek_to_image(1).unwrap();
        let DecodingResult::F32(px) = dec.read_image().unwrap() else { panic!("floats") };
        assert_eq!(px[0], 10.0, "half valid: the mean of the valid pixels");
        assert_eq!(px[1], -9999.0, "no valid pixel: no data");
    }

    #[test]
    fn alpha_weights_the_colours_of_overviews() {
        let (w, h) = (600u32, 600u32);
        let n = (w * h) as usize;
        // Opaque white on the left half, see-through black on the right.
        let left = |i: usize| (i % w as usize) < 300;
        let mut bands: Vec<Vec<f32>> = (0..3).map(|_| (0..n).map(|i| if left(i) { 255.0 } else { 0.0 }).collect()).collect();
        bands.push((0..n).map(|i| if left(i) { 255.0 } else { 0.0 }).collect());
        let r = utm(w, h, bands, ColorHint::Rgb { alpha: true }, "UInt8", None);
        let bytes = write(&r, 0).unwrap();
        let back = geotiff::read(Cursor::new(bytes.as_slice()), "b").unwrap();
        assert_eq!((back.band_count(), back.color.clone()), (4, ColorHint::Rgb { alpha: true }));
        let mut dec = Decoder::new(Cursor::new(bytes.as_slice())).unwrap();
        dec.seek_to_image(1).unwrap();
        let DecodingResult::U8(px) = dec.read_image().unwrap() else { panic!("bytes") };
        // The overview's column 150 straddles nothing (300 / 2): colour stays white up to the edge.
        let at = |x: usize| &px[x * 4..x * 4 + 4];
        assert_eq!(at(149), [255, 255, 255, 255]);
        assert_eq!(at(150)[3], 0);
    }

    #[test]
    fn bigtiff_reads_back_the_same() {
        let r = big_rgb();
        let mut out = Cursor::new(Vec::new());
        let info = write_to(&r, 0, Flavour::Big, &mut out).unwrap();
        let bytes = out.into_inner();
        assert!(info.big && info.bytes == bytes.len() as u64);
        assert_eq!(&bytes[..4], b"II+\0");
        let back = geotiff::read(Cursor::new(bytes.as_slice()), "b").unwrap();
        assert!(back.bands.iter().zip(&r.bands).all(|(a, b)| a.data == b.data));
        assert_eq!(back.transform, r.transform);
        let mut dec = Decoder::new(Cursor::new(bytes.as_slice())).unwrap();
        let mut n = 1;
        while dec.more_images() {
            dec.next_image().unwrap();
            n += 1;
        }
        assert_eq!(n, 4);
        // Auto chooses classic for a small file; the classic estimate refuses nothing it can't write.
        assert!(!write_to(&r, 0, Flavour::Auto, &mut Cursor::new(Vec::new())).unwrap().big);
    }

    #[test]
    fn small_and_odd_rasters() {
        // One pixel: one tile, no overviews.
        let r = utm(1, 1, vec![vec![7.0]], ColorHint::Gray, "Float32", None);
        let bytes = write(&r, 0).unwrap();
        let back = geotiff::read(Cursor::new(bytes.as_slice()), "b").unwrap();
        assert_eq!(back.value(0, 0, 0), Some(7.0));
        assert!(!Decoder::new(Cursor::new(bytes.as_slice())).unwrap().more_images());
        // A grey byte raster stays bytes; the band argument picks the band.
        let r = utm(4, 2, vec![vec![1.0; 8], vec![2.0; 8]], ColorHint::Gray, "UInt8", None);
        let back = geotiff::read(Cursor::new(write(&r, 1).unwrap()), "b").unwrap();
        assert_eq!((back.data_type.as_str(), back.value(0, 3, 1)), ("UInt8", Some(2.0)));
        assert!(write(&r, 2).is_err());
        // Pixels with no value and no no-data value need floats.
        let r = utm(2, 1, vec![vec![5.0, f32::NAN]], ColorHint::Gray, "UInt8", None);
        let back = geotiff::read(Cursor::new(write(&r, 0).unwrap()), "b").unwrap();
        assert_eq!((back.data_type.as_str(), back.value(0, 0, 0), back.value(0, 1, 0)), ("Float32", Some(5.0), None));
    }

    #[test]
    fn refuses_what_it_cannot_place() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 0.0, pixel_width: 1.0, pixel_height: 1.0 };
        let r = Raster::new("up", 2, 2, vec![vec![1.0; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        assert!(write(&r, 0).is_err(), "south-up grids are refused, as GeoTIFF export refuses them");
    }

    #[test]
    fn files_are_written_through_a_temporary() {
        let dir = std::env::temp_dir().join(format!("rustgis-cog-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("out.tif");
        let r = big_rgb();
        let info = write_file(&r, 0, &path).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), info.bytes);
        assert_eq!(info.levels.len(), 4);
        // Only the file is left behind.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let back = crate::raster::read_path(&path).unwrap();
        assert_eq!((back.width, back.height), (3000, 2000));
        assert!(write_file(&r, 0, &dir.join("missing").join("x.tif")).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn classes_keep_their_codes_and_colour_table_in_overviews() {
        // Columns alternate 11 and 41: an average would invent 26.
        let (w, h) = (700u32, 700u32);
        let data: Vec<f32> = (0..w * h).map(|i| if i % 2 == 0 { 11.0 } else { 41.0 }).collect();
        let mut colors = vec![[0u8, 0, 0, 255]; 256];
        colors[11] = [200, 10, 10, 255];
        colors[41] = [10, 20, 230, 255];
        let r = utm(w, h, vec![data], ColorHint::Palette(colors.clone()), "UInt8", None);
        let bytes = write(&r, 0).unwrap();
        let back = geotiff::read(Cursor::new(bytes.as_slice()), "b").unwrap();
        assert!(matches!(&back.color, ColorHint::Palette(p) if p.get(11).map(|c| [c[0], c[1], c[2]]) == Some([200, 10, 10])));
        assert_eq!(back.value(0, 1, 0), Some(41.0));
        // The overview that fits 200,000 samples is read: 350 × 350, with its table.
        let ov = geotiff::read_limited(geotiff::reader(Cursor::new(bytes.as_slice())).unwrap(), "o", 200_000, None).unwrap();
        assert_eq!(ov.overview, Some((700, 700)));
        assert!(ov.bands[0].data.iter().all(|v| *v == 11.0 || *v == 41.0), "no invented classes");
        assert!(matches!(&ov.color, ColorHint::Palette(p) if p.get(41).map(|c| c[2]) == Some(230)));
        // A palette raster with holes: they get an unused index as no-data.
        let mut holes = vec![11.0f32; 4];
        holes[1] = f32::NAN;
        let h = utm(2, 2, vec![holes], ColorHint::Palette(vec![[0, 0, 0, 255]; 256]), "UInt8", None);
        let back = geotiff::read(Cursor::new(write(&h, 0).unwrap()), "h").unwrap();
        assert_eq!((back.nodata, back.value(0, 1, 0), back.value(0, 0, 0)), (Some(0.0), None, Some(11.0)));
        // Indexes that are not bytes can't keep a colour table: refused, not invented.
        let bad = utm(2, 1, vec![vec![1.5, 300.0]], ColorHint::Palette(colors), "Float32", None);
        assert!(write(&bad, 0).is_err());
    }

    #[test]
    fn each_kind_of_sample_reads_back_exactly_through_its_predictor() {
        // Wider than a tile, so rows run on into a second one and end in its padding.
        let (w, h) = (700u32, 3u32);
        let n = (w * h) as usize;
        let floats =
            (0..n).map(|i| if i % 97 == 0 { f32::NAN } else { (i as f32 - 1000.0) * 3.7e-4 * if i % 5 == 0 { 1e30 } else { 1.0 } });
        let cases = [
            (utm(w, h, vec![floats.collect()], ColorHint::Gray, "Float32", None), 3),
            (utm(w, h, vec![(0..n).map(|i| (i * 37 % 65_536) as f32).collect()], ColorHint::Gray, "UInt16", None), 2),
            (utm(w, h, vec![(0..n).map(|i| (i * 7 % 256) as f32).collect()], ColorHint::Gray, "UInt8", None), 2),
            // A few classes take no predictor.
            (utm(w, h, vec![(0..n).map(|i| (i % 3) as f32).collect()], ColorHint::Gray, "UInt8", None), 1),
        ];
        for (r, predictor) in cases {
            let bytes = write(&r, 0).unwrap();
            let mut dec = Decoder::new(Cursor::new(bytes.as_slice())).unwrap();
            assert_eq!(dec.find_tag_unsigned::<u16>(Tag::Predictor).unwrap(), Some(predictor), "{}", r.data_type);
            let back = geotiff::read(Cursor::new(bytes), "back").unwrap();
            for (i, v) in r.bands[0].data.iter().enumerate() {
                let (x, y) = ((i % w as usize) as i64, (i / w as usize) as i64);
                let want = if v.is_nan() { None } else { Some(*v) };
                assert_eq!(back.value(0, x, y), want, "{} at ({x}, {y})", r.data_type);
            }
        }
    }

    /// The untiled writer's strips take the same predictors: floats (NaN, negative and very large
    /// values) the floating-point one, RGB bytes differences, every band of `write_all`'s float
    /// samples (colour, alpha and one more) the floating-point one, and a band of a few classes
    /// none, though it is written as floats. Each image runs over more than one strip, and every value of every band reads back
    /// exactly.
    #[test]
    fn untiled_strips_read_back_exactly_through_their_predictor() {
        let (w, h) = (700u32, 600u32);
        let n = (w * h) as usize;
        let floats = |k: usize| -> Vec<f32> {
            (0..n)
                .map(|i| if i % 97 == k { f32::NAN } else { (i as f32 - 1000.0) * 3.7e-4 * if i % 5 == 0 { 1e30 } else { 1.0 } })
                .collect()
        };
        let bytes = |k: usize| -> Vec<f32> { (0..n).map(|i| ((i * 7 + k * 31) % 256) as f32).collect() };
        let classes = || -> Vec<f32> { (0..n).map(|i| (i / 100 % 3) as f32).collect() };
        let five: Vec<Vec<f32>> = (0..5).map(floats).collect();
        let cases = [
            (geotiff::write(&utm(w, h, vec![floats(0)], ColorHint::Gray, "Float32", None), 0).unwrap(), 3, 1),
            (geotiff::write(&utm(w, h, (0..3).map(bytes).collect(), ColorHint::Rgb { alpha: false }, "UInt8", None), 0).unwrap(), 2, 3),
            (geotiff::write_all(&utm(w, h, five, ColorHint::Rgb { alpha: true }, "Float32", None)).unwrap(), 3, 5),
            (geotiff::write(&utm(w, h, vec![classes()], ColorHint::Gray, "Float32", None), 0).unwrap(), 1, 1),
        ];
        for (i, (file, predictor, bands)) in cases.into_iter().enumerate() {
            let mut dec = Decoder::new(Cursor::new(file.as_slice())).unwrap();
            assert_eq!(dec.find_tag_unsigned::<u16>(Tag::Predictor).unwrap(), Some(predictor), "case {i}");
            assert!(dec.find_tag_unsigned_vec::<u64>(Tag::StripOffsets).unwrap().unwrap().len() > 1, "case {i}");
            let back = geotiff::read(Cursor::new(file), "back").unwrap();
            assert_eq!(back.band_count(), bands, "case {i}");
            let want: Vec<Vec<f32>> = match i {
                0 => vec![floats(0)],
                1 => (0..3).map(bytes).collect(),
                2 => (0..5).map(floats).collect(),
                _ => vec![classes()],
            };
            for (b, data) in want.iter().enumerate() {
                for (j, v) in data.iter().enumerate() {
                    let (x, y) = ((j % w as usize) as i64, (j / w as usize) as i64);
                    let got = back.bands[b].data[j];
                    assert!(got == *v || (got.is_nan() && v.is_nan()), "case {i} band {b} at ({x}, {y}): {got} for {v}");
                }
            }
        }
    }

    #[test]
    fn sixteen_bit_and_grey_alpha_keep_their_type() {
        let (w, h) = (600u32, 10u32);
        let n = (w * h) as usize;
        let bands: Vec<Vec<f32>> =
            (0..4).map(|b| (0..n).map(|i| if b == 3 { 255.0 } else { (i % 600) as f32 * 100.0 }).collect()).collect();
        let r = utm(w, h, bands, ColorHint::Rgb { alpha: true }, "UInt16", None);
        let back = geotiff::read(Cursor::new(write(&r, 0).unwrap()), "b").unwrap();
        assert_eq!((back.data_type.as_str(), back.band_count(), back.value(0, 599, 0)), ("UInt16", 4, Some(59_900.0)));
        // Grey with alpha keeps both bands, as bytes.
        let g = utm(2, 1, vec![vec![10.0, 20.0], vec![255.0, 0.0]], ColorHint::GrayAlpha, "UInt8", None);
        let back = geotiff::read(Cursor::new(write(&g, 0).unwrap()), "b").unwrap();
        assert_eq!((back.data_type.as_str(), back.band_count(), back.color.clone()), ("UInt8", 2, ColorHint::GrayAlpha));
        assert_eq!((back.value(1, 0, 0), back.value(1, 1, 0)), (Some(255.0), Some(0.0)));
        // A second band whose extra sample is 0, unspecified data (what GDAL writes on a plain
        // two-band file), is a band, not alpha.
        let mut bytes = write(&g, 0).unwrap();
        let entry = [0x52, 0x01, 3, 0, 1, 0, 0, 0, 2, 0];
        let at = bytes.windows(entry.len()).position(|w| w == entry).unwrap();
        bytes[at + 8] = 0;
        let back = geotiff::read(Cursor::new(bytes), "b").unwrap();
        assert_eq!((back.band_count(), back.color.clone()), (2, ColorHint::Gray));
        // With alpha, a channel equal to the no-data value is a colour: the pixel stays opaque, and
        // overviews average it.
        let bands = vec![vec![0.0; n], vec![100.0; n], vec![200.0; n], vec![255.0; n]];
        let z = utm(w, h, bands, ColorHint::Rgb { alpha: true }, "UInt8", Some(0.0));
        let bytes = write(&z, 0).unwrap();
        // No no-data tag either, so a reader doesn't take the black red channel for an empty one.
        let back = geotiff::read(Cursor::new(bytes.as_slice()), "b").unwrap();
        assert_eq!((back.nodata, back.value(0, 0, 0)), (None, Some(0.0)));
        let mut dec = Decoder::new(Cursor::new(bytes.as_slice())).unwrap();
        let DecodingResult::U8(px) = dec.read_image().unwrap() else { panic!("bytes") };
        assert_eq!(px.get(..4), Some(&[0, 100, 200, 255][..]));
        dec.seek_to_image(1).unwrap();
        let DecodingResult::U8(px) = dec.read_image().unwrap() else { panic!("bytes") };
        assert_eq!(px.get(..4), Some(&[0, 100, 200, 255][..]));
        // Byte colours with a fractional alpha keep the alpha, as floats, rather than dropping it.
        let f = utm(
            2,
            1,
            vec![vec![10.0, 20.0], vec![30.0, 40.0], vec![50.0, 60.0], vec![0.5, 1.0]],
            ColorHint::Rgb { alpha: true },
            "Float32",
            None,
        );
        let back = geotiff::read(Cursor::new(write(&f, 0).unwrap()), "b").unwrap();
        assert_eq!((back.band_count(), back.value(3, 0, 0), back.value(0, 1, 0)), (4, Some(0.5), Some(20.0)));
    }

    #[test]
    fn pixels_with_no_value_stay_without_one() {
        let nan = f32::NAN;
        // Colour bytes with a hole and no alpha or no-data: floats, so the hole is still one.
        let rgb = utm(2, 1, vec![vec![10.0, nan], vec![20.0, nan], vec![30.0, nan]], ColorHint::Rgb { alpha: false }, "UInt8", None);
        let back = geotiff::read(Cursor::new(write(&rgb, 0).unwrap()), "b").unwrap();
        assert_eq!((back.value(0, 0, 0), back.value(0, 1, 0)), (Some(10.0), None));
        // With alpha, a hole in a colour is see-through, and the file stays bytes.
        let rgba = utm(
            2,
            1,
            vec![vec![10.0, nan], vec![20.0, 5.0], vec![30.0, 5.0], vec![255.0, 255.0]],
            ColorHint::Rgb { alpha: true },
            "UInt8",
            None,
        );
        let back = geotiff::read(Cursor::new(write(&rgba, 0).unwrap()), "b").unwrap();
        assert_eq!((back.data_type.as_str(), back.value(3, 0, 0), back.value(3, 1, 0)), ("UInt8", Some(255.0), Some(0.0)));
        // A fourth band the raster doesn't call alpha isn't written as one.
        let rgbi = utm(1, 1, vec![vec![10.0], vec![20.0], vec![30.0], vec![0.0]], ColorHint::Rgb { alpha: false }, "UInt8", None);
        let back = geotiff::read(Cursor::new(write(&rgbi, 0).unwrap()), "b").unwrap();
        assert_eq!((back.band_count(), back.color), (4, ColorHint::Rgb { alpha: false }));
        // Every palette index used and a cell with none: no index is left to mark it, so refused.
        let colors: Vec<[u8; 4]> = (0..=255u8).map(|i| [i, 0, 0, 255]).collect();
        let mut idx: Vec<f32> = (0..=255u8).map(f32::from).collect();
        idx.push(nan);
        let full = utm(257, 1, vec![idx], ColorHint::Palette(colors.clone()), "UInt8", None);
        assert!(write(&full, 0).is_err());
        // An index that isn't a whole number isn't a class, even in a band called UInt8.
        let half = utm(2, 1, vec![vec![1.0, 1.5]], ColorHint::Palette(colors), "UInt8", None);
        assert!(write(&half, 0).is_err());
    }

    #[test]
    fn a_scan_is_not_written() {
        let scan = utm(2, 1, vec![vec![1.0, 2.0]], ColorHint::Gray, "UInt8", None).into_scan().unwrap();
        let mut sink = Cursor::new(Vec::new());
        let errors = [
            ("COG", write(&scan, 0).unwrap_err()),
            ("COG", write_as(&scan, 0, ExportOptions::default()).unwrap_err()),
            ("COG", TileStream::new(&scan, 2, 1, Samples::Floats, &mut sink).err().unwrap()),
            ("GeoTIFF", geotiff::write(&scan, 0).unwrap_err()),
            ("GeoTIFF", geotiff::write_as(&scan, 0, ExportOptions::default()).unwrap_err()),
        ];
        let detail = scan.require_coordinates().unwrap_err();
        for (format, error) in &errors {
            assert_eq!(error.to_string(), format!("{format}: {detail}"));
        }
        assert!(sink.into_inner().is_empty(), "refused before writing a header");
        assert_eq!(errors.map(|(_, error)| error.code()), [Some(crate::error::ErrorCode::MissingGeoreferencing); 5]);
    }

    #[test]
    fn rgbi_writers_keep_nir_without_marking_it_as_alpha() {
        for (dt, factor) in [("UInt8", 1.0), ("UInt16", 100.0), ("Float32", 0.01)] {
            let mut bands: Vec<Vec<f32>> = [200.0, 100.0, 50.0, 0.0].iter().map(|v| vec![v * factor; 16]).collect();
            // Measured NIR next to zeros: a writer that zeroes the band fails.
            if let Some(v) = bands[3].first_mut() {
                *v = 75.0 * factor;
            }
            let r = utm(4, 4, bands, ColorHint::Rgb { alpha: false }, dt, None);
            for bytes in [geotiff::write(&r, 0).unwrap(), write(&r, 0).unwrap()] {
                let back = geotiff::read(Cursor::new(bytes), "rgbi").unwrap();
                assert_eq!(back.band_count(), 4);
                assert_eq!(back.color, ColorHint::Rgb { alpha: false });
                for (b, original) in r.bands.iter().enumerate() {
                    assert_eq!(back.bands[b].data, original.data, "{dt}, band {b}");
                }
            }
            assert_eq!(written_bands(&r, 0).unwrap(), vec![0, 1, 2, 3]);
        }
    }

    #[test]
    fn the_bands_said_written_are_the_bands_written() {
        // Grey (band 2 chosen), grey with alpha, RGB bytes and RGBA floats: what each writer says it
        // writes, which the export note counts, is what it writes.
        let n = 16;
        let grey = |b: usize| vec![0.5 + b as f32; n];
        let bytes = |b: usize| vec![(10 * b) as f32; n];
        let cases = [
            (utm(4, 4, (0..3).map(grey).collect(), ColorHint::Gray, "Float32", None), 1),
            (utm(4, 4, (0..2).map(grey).collect(), ColorHint::GrayAlpha, "Float32", None), 0),
            (utm(4, 4, (0..3).map(bytes).collect(), ColorHint::Rgb { alpha: false }, "UInt8", None), 0),
            (utm(4, 4, (0..4).map(grey).collect(), ColorHint::Rgb { alpha: true }, "Float32", None), 0),
            (utm(4, 4, (0..4).map(bytes).collect(), ColorHint::Rgb { alpha: false }, "UInt8", None), 0),
            (utm(4, 4, (0..5).map(bytes).collect(), ColorHint::Rgb { alpha: false }, "UInt8", None), 0),
            (utm(4, 4, (0..5).map(bytes).collect(), ColorHint::Rgb { alpha: true }, "UInt8", None), 0),
            (utm(4, 4, vec![bytes(1)], ColorHint::Palette(vec![[9, 9, 9, 255]; 256]), "UInt8", None), 0),
        ];
        for (i, (r, band)) in cases.iter().enumerate() {
            assert_eq!(written_bands(r, *band).unwrap(), plan(r, *band).unwrap().bands, "case {i}");
            assert_eq!(bands_written(r, *band).unwrap(), plan(r, *band).unwrap().bands, "case {i}");
            let back = |bytes: Vec<u8>| geotiff::read(Cursor::new(bytes), "back").unwrap().band_count();
            assert_eq!(geotiff::written_bands(r, *band).len(), back(geotiff::write(r, *band).unwrap()), "GeoTIFF, case {i}");
            assert_eq!(written_bands(r, *band).unwrap().len(), back(write(r, *band).unwrap()), "COG, case {i}");
        }
        // Grey with alpha: the COG keeps both bands, the GeoTIFF the chosen one.
        let (alpha, _) = &cases[1];
        assert_eq!((geotiff::written_bands(alpha, 0), written_bands(alpha, 0).unwrap()), (vec![0], vec![0, 1]));
    }

    /// A cancelled GeoTIFF or COG write stops with [`DataError::Cancelled`], the COG leaving no
    /// file; without a probe both are written, and the GeoTIFF writer counts its strips.
    #[test]
    fn a_cancelled_raster_write_stops() {
        use crate::progress::{install, tests::Counted};
        let (w, h) = (1100u32, 1100u32);
        let r = utm(w, h, vec![(0..w * h).map(|i| (i % 997) as f32).collect()], ColorHint::Gray, "Float32", None);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.tif");
        {
            let _g = install(Some(Counted::cancelling_after(2)));
            assert!(matches!(write_file(&r, 0, &path), Err(DataError::Cancelled)));
            // Cancelled before its first strip.
            let _g = install(Some(Counted::cancelling_after(0)));
            assert!(matches!(geotiff::write(&r, 0), Err(DataError::Cancelled)));
        }
        // The GeoTIFF writer counts its strips: 1100 rows of 4400 bytes, 238 to a strip.
        let counted = std::sync::Arc::new(Counted::default());
        {
            let _g = install(Some(counted.clone()));
            assert!(geotiff::write(&r, 0).is_ok());
        }
        use std::sync::atomic::Ordering;
        assert_eq!((counted.done.load(Ordering::Relaxed), counted.total.load(Ordering::Relaxed)), (5, 5));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        write_file(&r, 0, &path).unwrap();
        assert!(geotiff::write(&r, 0).is_ok());
    }

    /// The look for fractions in an 8- or 16-bit raster stops at Cancel, on one thread and on
    /// several, under an alpha too, and never answers for cells it didn't see. Which bands an
    /// export wrote is still said after a Cancel: the file is there by then.
    #[test]
    fn a_cancel_stops_the_look_for_fractions() {
        use crate::progress::{install, tests::Counted};
        let cancelling = |n| install(Some(std::sync::Arc::new(Counted { after_checks: Some(n), ..Default::default() })));
        // 2.25 million cells; the second raster's statistics list its values, so only the cells
        // its alpha hides are looked at.
        let n = 1500 * 1500;
        let many: Vec<f32> = (0..n).map(|i| (i % 300) as f32).collect();
        let grey = utm(1500, 1500, vec![many], ColorHint::Gray, "UInt16", None);
        let listed =
            utm(1500, 1500, vec![vec![7.0; n], (0..n).map(|i| (i % 2) as f32 * 65_535.0).collect()], ColorHint::GrayAlpha, "UInt16", None);
        assert!(grey.bands[0].stats.categories.is_none() && listed.bands[0].stats.categories.is_some());
        for r in [&grey, &listed] {
            for threads in [1, 4] {
                let look = || crate::threads::within_share(threads, usize::MAX, || whole_cells(r, 0, 65_535.0));
                assert!(look().unwrap());
                for checks in [0, 1] {
                    let _g = cancelling(checks);
                    assert!(matches!(look(), Err(DataError::Cancelled)), "{threads} threads, {checks} checks");
                }
            }
            let _g = cancelling(0);
            assert!(matches!(write(r, 0), Err(DataError::Cancelled)));
            assert!(matches!(plan_with(r, 0, ExportOptions::default()), Err(DataError::Cancelled)));
            assert_eq!(written_bands(r, 0).unwrap().len(), r.band_count());
        }
    }

    /// Pieces made on several threads, the later ones sooner, are written in their order; the
    /// first failure in that order comes back, and a piece that panics is an error, not a crash.
    #[test]
    fn pieces_made_on_threads_are_written_in_order() {
        let slow_first = |_: &mut (), k: usize| {
            std::thread::sleep(std::time::Duration::from_millis(((40 - k) % 7) as u64)); // test-wait: finish pieces out of order to exercise ordered writing
            Ok(vec![k as u8])
        };
        let mut written = Vec::new();
        in_order_parallel(
            40,
            4,
            err,
            || (),
            slow_first,
            |k, p| {
                written.push((k, p));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(written, (0..40).map(|k| (k, vec![k as u8])).collect::<Vec<_>>());

        let failing = |_: &mut (), k: usize| match k {
            9 => Err(err("nine")),
            17 => panic!("seventeen"),
            _ => Ok(Vec::new()),
        };
        let mut n = 0;
        let e = in_order_parallel(
            40,
            4,
            err,
            || (),
            failing,
            |_, _| {
                n += 1;
                Ok(())
            },
        );
        assert!(e.unwrap_err().to_string().contains("nine"));
        assert_eq!(n, 9, "the pieces before the failure are written");
        let panics = |_: &mut (), k: usize| if k == 3 { panic!("three") } else { Ok(Vec::new()) };
        let e = in_order_parallel(10, 3, err, || (), panics, |_, _| Ok(()));
        assert!(e.unwrap_err().to_string().contains("couldn't be made"));
        // A panic while a piece is written, with the threads waiting for it, is passed on rather
        // than leaving the write waiting for them.
        let caught_write = std::panic::catch_unwind(|| {
            in_order_parallel(40, 2, err, || (), |_, _| Ok(Vec::new()), |k, _| if k == 0 { panic!("write") } else { Ok(()) })
        });
        assert!(caught_write.is_err());
        // On one thread too (the browser, a one-core machine).
        let e = one_by_one(10, err, || (), panics, |_, _| Ok(()));
        assert!(e.unwrap_err().to_string().contains("couldn't be made"));
    }

    /// One row of a very wide raster with many bands can't be split, so its scratch is checked against
    /// what a job may plan for before anything is written; unknown memory refuses nothing.
    #[test]
    fn a_row_too_wide_for_the_memory_is_refused() {
        const MIB: usize = 1 << 20;
        // 1,048,576 cells of 64 Float32 bands: a row of 256 MiB, one row to a strip.
        let line = 1_048_576 * 64 * 4;
        assert_eq!(line, 256 * MIB);
        assert_eq!(row_scratch(line, 1), 2 * line as u64 + line as u64, "samples, their compressed copy and a predictor row");
        assert_eq!(row_scratch(4000, 262), 2 * 4000 * 262 + 4000, "a strip of several rows");
        assert_eq!(row_scratch(usize::MAX, usize::MAX), u64::MAX, "no overflow");

        let need = row_scratch(line, 1);
        assert!(row_scratch_fits(line, 1, Some(need)).is_ok(), "a row that fits");
        assert!(row_scratch_fits(line, 1, Some(need + 1)).is_ok());
        assert!(row_scratch_fits(line, 1, None).is_ok(), "memory not known: nothing is refused");
        let Err(DataError::Format(said)) = row_scratch_fits(line, 1, Some(need - 1)) else { panic!("a row past the plan is refused") };
        assert_eq!(
            said,
            "GeoTIFF: one row of this raster is 256 MiB of samples and writing a strip of it takes about 768 MiB with its copies, more than the 767 MiB the write can plan for now; export fewer bands or a smaller raster"
        );
        assert!(row_scratch_fits(line, 1, Some(0)).is_err(), "nothing to plan for");
        // An ordinary raster's strip is small beside any plan.
        assert!(row_scratch_fits(700 * 4, 374, Some(128 * MIB as u64)).is_ok());
    }

    /// A cancel that comes while the untiled writer makes its last strip stops the write, rather
    /// than the file being finished as if nothing had happened.
    #[test]
    fn a_cancel_during_the_last_strip_stops_the_untiled_write() {
        use crate::progress::{install, tests::Counted};
        use std::sync::atomic::Ordering;
        let probe = std::sync::Arc::new(Counted::default());
        let _g = install(Some(probe.clone()));
        let img = Strips { w: 4, h: 3, spp: 1, sample: Sample::UInt8, photometric: 1, extra: Vec::new(), classes: false, tags: Vec::new() };
        let res = write_strips(img, &mut Cursor::new(Vec::new()), |rows, buf| {
            if rows.end == 3 {
                probe.cancel.store(true, Ordering::Relaxed);
            }
            buf.extend(std::iter::repeat_n(7u8, rows.len() * 4));
            Ok(())
        });
        assert!(matches!(res, Err(DataError::Cancelled)));
    }

    /// An overview's mean that comes to the NoData value fitted from the full image takes the next
    /// value, so the overview doesn't read as empty where the full image has values.
    #[test]
    fn typed_cog_overview_mean_never_reads_as_nodata() {
        let (w, h) = (514u32, 2u32);
        let mut data: Vec<f32> = (0..w * h).map(|i| ((i % w) % 254) as f32).collect();
        for y in 0..h as usize {
            data[y * w as usize] = f32::NAN;
        }
        data[w as usize + 513] = 255.0;
        // A 2 × 2 block rounding to 253 and 255, whose mean is 254.
        for (i, v) in [(100, 253.25), (101, 254.75), (w as usize + 100, 254.75), (w as usize + 101, 253.25)] {
            data[i] = v;
        }
        let r = utm(w, h, vec![data], ColorHint::Gray, "Float32", None);
        let (bytes, summary) = write_as(&r, 0, ExportOptions { data_type: Some(PixelType::UInt8), nodata: None }).unwrap();
        assert_eq!(summary.written_nodata, Some(254.0));
        let level = geotiff::read_limited(geotiff::reader(Cursor::new(&bytes)).unwrap(), "o", 257, None).unwrap();
        assert_eq!((level.width, level.nodata, level.value(0, 50, 0)), (257, Some(254.0), Some(255.0)));
        // Float32 with NoData 0: a block of 1 and -1 averages to 0, and takes the next float up.
        let mut data: Vec<f32> = (0..w * h).map(|i| 2.0 + (i % w) as f32).collect();
        for (i, v) in [(100, 1.0), (101, -1.0), (w as usize + 100, -1.0), (w as usize + 101, 1.0)] {
            data[i] = v;
        }
        data[0] = 0.0;
        let r = utm(w, h, vec![data], ColorHint::Gray, "Float32", Some(0.0));
        let (bytes, summary) = write_as(&r, 0, ExportOptions { data_type: Some(PixelType::Float32), nodata: None }).unwrap();
        assert_eq!(summary.written_nodata, Some(0.0));
        let level = geotiff::read_limited(geotiff::reader(Cursor::new(&bytes)).unwrap(), "o", 257, None).unwrap();
        assert_eq!(level.value(0, 50, 0), Some(0.0f32.next_up()));
    }

    /// With alpha marking the empty pixels: alpha over an empty colour cell is written 0 and not
    /// counted as rounded, and colour cells equal to the layer's NoData are counted as kept.
    #[test]
    fn typed_alpha_counts_what_the_writers_write() {
        let r = utm(
            2,
            1,
            vec![vec![f32::NAN, 10.0], vec![5.0, 0.0], vec![5.0, 5.0], vec![0.5, 1.0]],
            ColorHint::Rgb { alpha: true },
            "Float32",
            Some(0.0),
        );
        let (_, summary) = write_as(&r, 0, ExportOptions { data_type: Some(PixelType::UInt8), nodata: None }).unwrap();
        assert_eq!((summary.rounded_cells, summary.clipped_cells, summary.nodata_as_colour), (0, 0, 1));
    }

    /// A typed COG of a palette raster refuses an index a byte can't hold rather than clipping it;
    /// a float NoData with every candidate used falls back to NaN and says the cells are empty.
    #[test]
    fn typed_cog_palette_indexes_and_float64_nodata_fit() {
        let colors = vec![[0, 0, 0, 255]; 301];
        let r = utm(2, 1, vec![vec![300.0, 255.0]], ColorHint::Palette(colors), "UInt16", None);
        let e = write_as(&r, 0, ExportOptions { data_type: Some(PixelType::UInt8), nodata: None }).unwrap_err();
        assert!(e.to_string().contains("whole numbers from 0 to 255"), "{e}");
        // Not measured yet: its cells are looked at.
        let colors = vec![[0, 0, 0, 255]; 301];
        let u =
            Raster::unmeasured("u", 2, 1, vec![vec![11.0, 300.0]], r.transform, r.crs, None, ColorHint::Palette(colors), "UInt8").unwrap();
        let e = write_as(&u, 0, ExportOptions { data_type: Some(PixelType::UInt8), nodata: None }).unwrap_err();
        assert!(e.to_string().contains("whole numbers from 0 to 255"), "{e}");
        // Grey, alpha and a further band: alpha can't mark that band's empty cells, so refused.
        let ga = utm(2, 1, vec![vec![1.0, 2.0], vec![255.0, 255.0], vec![f32::NAN, 3.0]], ColorHint::GrayAlpha, "UInt8", None);
        let e = geotiff::write_all_as(&ga, ExportOptions { data_type: Some(PixelType::Float32), nodata: None }).unwrap_err();
        assert!(e.to_string().contains("further bands"), "{e}");
        // NoData 1e300 doesn't fit Float32, and the values tried instead are all used.
        let r = utm(5, 1, vec![vec![-3.4e38, -9999.0, -1e38, 0.0, f32::NAN]], ColorHint::Gray, "Float32", Some(1e300));
        let (_, summary) = write_as(&r, 0, ExportOptions { data_type: Some(PixelType::Float32), nodata: None }).unwrap();
        assert_eq!((summary.written_nodata, summary.nodata_fitted, summary.empty_cells), (None, true, true));
        // An explicit Int32 noData a valid cell reads back as is counted.
        let r = utm(2, 1, vec![vec![16_777_216.0, f32::NAN]], ColorHint::Gray, "Float32", None);
        let (_, summary) = write_as(&r, 0, ExportOptions { data_type: Some(PixelType::Int32), nodata: Some(16_777_217.0) }).unwrap();
        assert_eq!(summary.nodata_collisions, 1);
    }

    /// Every export pixel type (UInt8, Int16, UInt16, Int32, Float32, Float64) round-trips through
    /// the COG writer and its predictor, keeping values at the type's ends and NoData.
    #[test]
    fn cogwrite_every_pixel_type_round_trips_through_its_predictor() {
        // Wider than one 512 px tile so rows cross tile boundaries and exercise the predictor.
        let (w, h) = (600u32, 3u32);
        let n = (w * h) as usize;
        let cases: Vec<(PixelType, Vec<f32>, Option<f64>, u16)> = vec![
            (PixelType::UInt8, (0..n).map(|i| if i == 5 { 0.0 } else { (1 + i % 255) as f32 }).collect(), Some(0.0), 2),
            (
                PixelType::Int16,
                (0..n)
                    .map(|i| match i {
                        0 => -32_768.0,
                        1 => -32_767.0,
                        2 => 32_767.0,
                        3 => 0.0,
                        _ => ((i as i32 * 53) % 65_535 - 32_767) as f32,
                    })
                    .collect(),
                Some(-32_768.0),
                2,
            ),
            (
                PixelType::UInt16,
                (0..n)
                    .map(|i| match i {
                        0 => 0.0,
                        1 => 1.0,
                        2 => 65_535.0,
                        _ => (1 + (i * 97) % 65_535) as f32,
                    })
                    .collect(),
                Some(0.0),
                2,
            ),
            (
                PixelType::Int32,
                (0..n)
                    .map(|i| match i {
                        0 => -2_147_483_648.0,
                        1 => -16_777_216.0,
                        2 => 16_777_216.0,
                        // Largest f32 strictly <= i32::MAX.
                        3 => 2_147_483_520.0,
                        _ => ((i as i32 - 900) * 10_000) as f32,
                    })
                    .collect(),
                Some(-2_147_483_648.0),
                2,
            ),
            (PixelType::Float32, (0..n).map(|i| if i == 4 { -9999.0 } else { (i as f32 - 500.0) * 0.25 }).collect(), Some(-9999.0), 3),
            (PixelType::Float64, (0..n).map(|i| if i == 4 { -9999.0 } else { (i as f32 - 500.0) * 0.125 }).collect(), Some(-9999.0), 3),
        ];
        for (dt, data, nodata, want_predictor) in cases {
            let r = utm(w, h, vec![data.clone()], ColorHint::Gray, "Float32", nodata);
            let (bytes, summary) = write_as(&r, 0, ExportOptions { data_type: Some(dt), nodata: None }).unwrap();
            assert_eq!(summary.data_type, dt);
            assert_eq!((summary.rounded_cells, summary.clipped_cells, summary.nodata_fitted), (0, 0, false), "{dt:?}");
            let mut dec = Decoder::new(Cursor::new(bytes.as_slice())).unwrap();
            assert_eq!(dec.find_tag_unsigned::<u16>(Tag::Predictor).unwrap(), Some(want_predictor), "{dt:?}");
            let (want_bits, want_fmt) = dt.tiff_type();
            assert_eq!(dec.find_tag_unsigned_vec::<u16>(Tag::BitsPerSample).unwrap(), Some(vec![want_bits]), "{dt:?}");
            assert_eq!(dec.find_tag_unsigned_vec::<u16>(Tag::SampleFormat).unwrap(), Some(vec![want_fmt]), "{dt:?}");
            let back = geotiff::read(Cursor::new(bytes), "back").unwrap();
            assert_eq!((back.data_type.as_str(), back.nodata), (dt.name(), nodata), "{dt:?}");
            for (i, &v) in data.iter().enumerate() {
                let (x, y) = ((i % w as usize) as i64, (i / w as usize) as i64);
                let expected = r.is_valid(v).then_some(v);
                assert_eq!(back.value(0, x, y), expected, "{dt:?} at ({x}, {y})");
            }
        }
    }

    #[test]
    fn few_values_that_step_are_differenced_and_classes_are_not() {
        // Forty shades that change most pixels in small steps, without a pattern (a hillshade of
        // gentle terrain), and six classes in patches: both a few whole numbers, so both classes to
        // overviews.
        let (w, h) = (600u32, 500u32);
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut shade = 30i64;
        let shades: Vec<f32> = (0..w * h)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                shade = (shade + (seed % 5) as i64 - 2).clamp(10, 50);
                shade as f32
            })
            .collect();
        let classes: Vec<f32> = (0..w * h).map(|i| ((i % w / 40 + i / w / 20) % 6 + 1) as f32).collect();
        for (data, predictor) in [(shades, 2), (classes, 1)] {
            let r = utm(w, h, vec![data.clone()], ColorHint::Gray, "UInt8", None);
            assert_eq!(steps(&r, &r.bands[0], w as usize, r.nodata), predictor == 2);
            for file in [geotiff::write(&r, 0).unwrap(), write(&r, 0).unwrap()] {
                let mut dec = Decoder::new(Cursor::new(file.as_slice())).unwrap();
                assert_eq!(dec.find_tag_unsigned::<u16>(Tag::Predictor).unwrap(), Some(predictor));
                assert_eq!(geotiff::read(Cursor::new(file), "back").unwrap().bands[0].data, data);
            }
        }
    }

    #[test]
    fn deflate_wide_float_plane_split_and_classes_round_trip() {
        // Wide enough (`line = 1200 * 4 = 4800 >= 4096`) to exercise Float32 predictor-3 plane
        // splitting and multiple strips at 512 KiB per strip.
        let (w, h) = (1200u32, 160u32);
        let n = (w * h) as usize;
        let floats: Vec<f32> = (0..n)
            .map(|i| {
                let (x, y) = ((i % w as usize) as f32, (i / w as usize) as f32);
                if i % 1009 == 0 {
                    -9999.0
                } else {
                    1500.0 + 300.0 * (x / 97.0).sin() * (y / 83.0).cos() + ((i.wrapping_mul(2_654_435_761) >> 24) as f32) * 0.01
                }
            })
            .collect();
        let hillshade: Vec<f32> = (0..n).map(|i| (1 + ((i / 3 + (i / w as usize) * 5) % 255)) as f32).collect();
        let classes_f32: Vec<f32> = (0..n).map(|i| ((i % w as usize / 40 + i / w as usize / 20) % 6 + 1) as f32).collect();
        let constant: Vec<f32> = vec![128.0; n];

        let cases = [
            utm(w, h, vec![floats], ColorHint::Gray, "Float32", Some(-9999.0)),
            utm(w, h, vec![hillshade], ColorHint::Gray, "UInt8", Some(0.0)),
            utm(w, h, vec![classes_f32], ColorHint::Gray, "Float32", None),
            utm(w, h, vec![constant], ColorHint::Gray, "UInt8", None),
        ];

        for (ci, r) in cases.iter().enumerate() {
            let a = geotiff::write_all(r).unwrap();
            let b = geotiff::write_all(r).unwrap();
            assert_eq!(a, b, "untiled case {ci} must be deterministic");
            let back = geotiff::read(Cursor::new(a), "back").unwrap();
            assert_eq!((back.width, back.height, back.data_type.as_str(), back.nodata), (w, h, r.data_type.as_str(), r.nodata));
            assert_eq!(back.bands[0].data.len(), n);
            for (j, (&want, &got)) in r.bands[0].data.iter().zip(&back.bands[0].data).enumerate() {
                assert!(got == want || (got.is_nan() && want.is_nan()), "untiled case {ci} cell {j}: got {got} want {want}");
            }

            let cog_a = write(r, 0).unwrap();
            let cog_b = write(r, 0).unwrap();
            assert_eq!(cog_a, cog_b, "COG case {ci} must be deterministic");
            let cog_back = geotiff::read(Cursor::new(cog_a), "cog").unwrap();
            for (j, (&want, &got)) in r.bands[0].data.iter().zip(&cog_back.bands[0].data).enumerate() {
                assert!(got == want || (got.is_nan() && want.is_nan()), "COG case {ci} cell {j}: got {got} want {want}");
            }
        }
    }

    #[test]
    fn streamed_classes_use_predictor_one_and_round_trip() {
        let (w, h) = (64u32, 64u32);
        let data: Vec<f32> = (0..w * h).map(|i| ((i % w / 8 + i / w / 8) % 5 + 1) as f32).collect();
        let template = utm(1, 1, vec![vec![1.0]], ColorHint::Gray, "Float32", Some(-9999.0));
        let mut out = Cursor::new(Vec::new());
        let mut stream = TileStream::new(&template, w, h, Samples::Classes, &mut out).unwrap();
        stream.put(&data).unwrap();
        stream.finish().unwrap();
        let bytes = out.into_inner();
        let mut dec = Decoder::new(Cursor::new(bytes.as_slice())).unwrap();
        assert_eq!(dec.find_tag_unsigned::<u16>(Tag::Predictor).unwrap(), Some(1));
        assert_eq!(geotiff::read(Cursor::new(bytes), "back").unwrap().bands[0].data, data);
    }
}
