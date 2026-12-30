//! HDF4 and HDF-EOS2 files (`.hdf`), such as MODIS land products, read natively through terrio's
//! HDF4 reader (#396) on the desktop, on phones and in the browser.
//!
//! `.hdf` names HDF5 files too, so a file is told by its first bytes ([`is_hdf4`]); an HDF5 one is
//! read as before ([`super::gdal`]). A file holds several rasters (fields of its grids, or its
//! scientific datasets and images), named as GDAL names them: a layer keeps the short name of the
//! one it reads, as one GDAL converts does, so projects saved either way open the same raster.
//!
//! Memory: the grid it gives, 4 bytes a cell kept (`f32`), and beside it one strip of rows
//! ([`STRIP_SAMPLES`]), or of a chunk of the file ([`CHUNK_BYTES`]). A file held in memory (an
//! upload, the browser) is copied for the reader each time it is opened, one copy at a time; a file
//! on disk is read by range.

use std::collections::HashSet;
use std::path::Path;

use terrio::raster::RasterData;
use terrio::{LazyRaster, Window, WindowOptions};

use super::{ColorHint, Crs, GeoTransform, Raster, assumed_wgs84_note, looks_geographic, max_samples, pam, step_within, wraps};
use crate::loss::{LossCode, Note};
use crate::{DataError, Result};

/// The first bytes of every HDF4 file.
const SIGNATURE: [u8; 4] = [0x0e, 0x03, 0x13, 0x01];
/// Samples read at a time, unless one row of the file's chunks holds more.
const STRIP_SAMPLES: usize = 4 << 20;
/// Most bytes of samples, as the file stores them, read at a time for the sake of whole chunks: a
/// field compressed whole is one chunk. Past it a chunk is decoded once for each strip of it.
const CHUNK_BYTES: usize = 256 << 20;
/// Most bands read, as many as a `.aux.xml` may describe ([`pam`]): each takes memory of its own
/// however few cells it has, and a small file can declare any number.
const MAX_BANDS: usize = 65_536;
/// The first bytes of an HDF5 file.
const HDF5_SIGNATURE: &[u8] = b"\x89HDF\r\n\x1a\n";
/// Most names listed in a message.
const NAMED: usize = 20;
/// Most parts left out that a message describes, each with its reason.
const LEFT_OUT_NAMED: usize = 5;
/// Most characters of each: a name in the file can be 65,535 bytes long.
const LEFT_OUT_TEXT: usize = 200;
/// Where a band's scale, offset and name come from, for what is said of them.
const ATTRIBUTES: &str = "its HDF4 attributes";

/// Whether a file starting with `bytes` is an HDF4 file.
pub fn is_hdf4(bytes: &[u8]) -> bool {
    bytes.starts_with(&SIGNATURE)
}

/// Whether a file name is one HDF4 files have (`.hdf`), which HDF5 files have too.
pub fn is_hdf_name(name: &str) -> bool {
    Path::new(name).extension().is_some_and(|e| e.eq_ignore_ascii_case("hdf"))
}

/// Whether `path` is an HDF4 file on disk: a regular file named `.hdf` with HDF4's first bytes. One
/// the run's guard refuses isn't opened to tell: it counts as one, and reading it says why.
#[cfg(not(target_arch = "wasm32"))]
pub fn is_hdf4_file(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0; 4];
    is_hdf_name(&path.to_string_lossy())
        && path.metadata().is_ok_and(|m| m.is_file())
        && (crate::open_guard::check(path).is_err()
            || (std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut head)).is_ok() && is_hdf4(&head)))
}

fn bad(e: impl std::fmt::Display) -> DataError {
    DataError::Format(format!("HDF4: {e}"))
}

/// A raster of an HDF4 file, with the name a layer keeps to read it again.
pub struct Read {
    pub raster: Raster,
    pub subdataset: Option<String>,
}

/// Reads a file on disk: its raster `layer` (by short or full name; the first when none is given),
/// in the coordinate system `crs` when the file doesn't say its own.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_path(path: &Path, layer: Option<&str>, crs: Option<&str>) -> Result<Read> {
    crate::provenance::path(path);
    let full = std::path::absolute(path)?;
    let full = full.to_str().ok_or_else(|| bad(format!("{}: the path is not valid UTF-8", path.display())))?;
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("raster");
    let mut read = read(stem, full, layer, crs, |name| {
        // Opened by path, and again for a chosen raster: the run's guard is asked each time.
        crate::open_guard::check(Path::new(full))?;
        terrio::hdf4::open(name.unwrap_or(full)).map_err(bad)
    })?;
    read.raster.source = Some(path.display().to_string());
    Ok(read)
}

/// [`read_path`] for a file held in memory, `file_name` its name.
pub fn read_bytes(file_name: &str, bytes: &[u8], layer: Option<&str>, crs: Option<&str>) -> Result<Read> {
    if bytes.starts_with(HDF5_SIGNATURE) {
        return Err(DataError::Unsupported(
            "an HDF5 file isn't read from an upload or a link: add it by its path on the desktop, with GDAL installed".into(),
        ));
    }
    if !is_hdf4(bytes) {
        return Err(bad("this isn't an HDF4 file"));
    }
    read(stem_of(file_name), file_name, layer, crs, |name| terrio::hdf4::open_bytes(bytes.to_vec(), name.unwrap_or(file_name)).map_err(bad))
}

/// The subdataset of `raster`, just read from the file `file_name` held in memory: its name after
/// the file's ([`read`] names it so).
pub fn subdataset_of(file_name: &str, raster: &Raster) -> Option<String> {
    raster.name.strip_prefix(stem_of(file_name))?.strip_prefix(' ').map(str::to_string)
}

fn stem_of(file_name: &str) -> &str {
    Path::new(file_name).file_stem().and_then(|s| s.to_str()).unwrap_or("raster")
}

/// The part of a raster's full name after its file's (`"MOD Grid":yx`), which is one raster's alone.
fn tail(name: &str) -> &str {
    name.split_once('"').and_then(|(_, rest)| rest.split_once("\":")).map_or(name, |(_, tail)| tail)
}

fn short(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name).trim_matches('"')
}

/// What terrio left out of a file as it opened it, which it says only as warnings, kept for the
/// thread: a dataset that is damaged, or of a type it doesn't know, isn't in the file's list.
#[derive(Default)]
struct LeftOut {
    /// What was left out and why, the datasets and images apart from the rest (an attribute, a
    /// group). Each once: a file is opened again for a chosen raster.
    datasets: Vec<String>,
    parts: Vec<String>,
    /// What else it said.
    said: Vec<String>,
}

impl LeftOut {
    /// Takes the warnings of the opening of `file` just made on this thread.
    fn take(&mut self, file: &str) {
        let mut seen: HashSet<String> = self.datasets.iter().chain(&self.parts).chain(&self.said).cloned().collect();
        for warning in terrio::warnings::take() {
            let text = warning.strip_prefix(file).and_then(|w| w.strip_prefix(": ")).unwrap_or(&warning).to_string();
            if !seen.insert(text.clone()) {
                continue;
            }
            let list = match text.contains(" was left out: ") {
                true if text.starts_with("the dataset ") || text.starts_with("the image ") => &mut self.datasets,
                true => &mut self.parts,
                false => &mut self.said,
            };
            list.push(text);
        }
    }

    /// One notice for each kind, with its count.
    fn notes(&self) -> Vec<Note> {
        let of = |list: &[String], what: &str| {
            let short = |t: &String| match t.char_indices().nth(LEFT_OUT_TEXT) {
                Some((end, _)) => format!("{}…", t.get(..end).unwrap_or_default()),
                None => t.clone(),
            };
            let shown = list.iter().take(LEFT_OUT_NAMED).map(short).collect::<Vec<_>>().join("; ");
            let more = list.len().saturating_sub(LEFT_OUT_NAMED);
            let more = if more > 0 { format!("; and {more} more") } else { String::new() };
            (!list.is_empty()).then(|| format!("{what}: {shown}{more}"))
        };
        let datasets = of(&self.datasets, &format!("{} variable(s) of the file couldn't be read", self.datasets.len()));
        let parts = of(&self.parts, &format!("{} part(s) of the file that describe its variables couldn't be read", self.parts.len()));
        let lost = [datasets, parts].into_iter().flatten().map(|t| Note::loss(LossCode::DroppedFeature, t));
        lost.chain(of(&self.said, "of the file's structure").map(Note::plain)).collect()
    }

    /// `e`, with the datasets left out: one of them may be the `layer` asked for, which is then the
    /// first described.
    fn explain(&mut self, e: DataError, layer: Option<&str>) -> DataError {
        if let Some(layer) = layer {
            let named = [format!("the dataset \"{}\" ", short(layer.trim())), format!("the image \"{}\" ", short(layer.trim()))];
            let asked = |t: &String| named.iter().any(|n| t.get(..n.len()).is_some_and(|start| start.eq_ignore_ascii_case(n)));
            self.datasets.sort_by_key(|t| !asked(t));
        }
        match (e, self.datasets.is_empty()) {
            (DataError::Format(e), false) => {
                let why: Vec<String> = self.notes().into_iter().take(1).map(|n| n.text).collect();
                DataError::Format(format!("{e}; {}", why.join("")))
            }
            (e, _) => e,
        }
    }
}

/// Reads `layer` of `file`, the name `open` gives it when it opens it alone.
fn read(stem: &str, file: &str, layer: Option<&str>, crs: Option<&str>, open: impl Fn(Option<&str>) -> Result<LazyRaster>) -> Result<Read> {
    let mut left_out = LeftOut::default();
    let mut read = read_noting(stem, layer, crs, |name| {
        // What an earlier read on this thread left there isn't this file's.
        drop(terrio::warnings::take());
        let opened = open(name);
        left_out.take(file);
        opened
    })
    .map_err(|e| left_out.explain(e, layer))?;
    read.raster.lost.extend(left_out.notes());
    Ok(read)
}

fn read_noting(
    stem: &str,
    layer: Option<&str>,
    crs: Option<&str>,
    mut open: impl FnMut(Option<&str>) -> Result<LazyRaster>,
) -> Result<Read> {
    crate::progress::check()?;
    let layer = layer.map(str::trim).filter(|l| !l.is_empty());
    // The file alone opens as its first raster, and lists them all.
    let mut source = open(None)?;
    let names: Vec<String> = source.subdatasets().into_iter().map(|s| s.name).collect();
    // A short name two rasters share (a field in the 500 m and the 1 km grid) needs its grid's too.
    let label = |name: &str| {
        let shared = names.iter().filter(|n| short(n).eq_ignore_ascii_case(short(name))).count() > 1;
        if shared { tail(name) } else { short(name) }.to_string()
    };
    let listed = |names: &mut dyn Iterator<Item = &String>, count: usize| {
        let shown: Vec<String> = names.take(NAMED).map(|n| label(n)).collect();
        let more = count.saturating_sub(shown.len());
        format!("{}{}", shown.join(", "), if more > 0 { format!(", and {more} more") } else { String::new() })
    };
    let picked = match layer {
        Some(l) if names.is_empty() => return Err(bad(format!("no subdataset '{l}': the file is one raster"))),
        Some(l) => Some(
            names
                .iter()
                .find(|n| *n == l || tail(n) == l)
                .or_else(|| names.iter().find(|n| short(n).eq_ignore_ascii_case(l)))
                .ok_or_else(|| bad(format!("no subdataset '{l}' (it has: {})", listed(&mut names.iter(), names.len()))))?,
        ),
        None => names.first(),
    };
    if let Some(name) = picked {
        // Before the next is opened: it holds a copy of a file in memory.
        drop(source);
        source = open(Some(name))?;
    }
    let mut raster = grid(stem, &mut source, crs)?;
    let subdataset = picked.map(|n| label(n));
    if let Some(s) = &subdataset {
        raster.name = format!("{stem} {s}");
    }
    let others = names.len().saturating_sub(1);
    // Projects saved when GDAL read these files keep the short name alone, and GDAL took the first too.
    if let (Some(l), Some(read)) = (layer, picked)
        && *read != l
        && tail(read) != l
        && names.iter().filter(|n| short(n).eq_ignore_ascii_case(l)).count() > 1
    {
        let mut same = names.iter().filter(|n| *n != read && short(n).eq_ignore_ascii_case(l));
        let count = same.clone().count();
        raster.lost.push(format!(
            "{} variables are named '{l}': read {}, the first; for another give its grid's name too ({})",
            count + 1,
            label(read),
            listed(&mut same, count)
        ));
    }
    if layer.is_none() && others > 0 {
        let mut rest = names.iter().filter(|n| Some(*n) != picked);
        raster.lost.push(format!("it has {others} more variables ({}): add one with \"layer\"", listed(&mut rest, others)));
    }
    Ok(Read { raster, subdataset })
}

/// The system of a raster whose edges are `extent` (west, south, east, north), whether it is
/// assumed, and what reading it said. `given` is used only where the file doesn't say its own.
fn system(source: &LazyRaster, given: Option<&str>, extent: [f64; 4]) -> Result<(Crs, bool, Vec<Note>)> {
    let own = source.crs();
    // MODIS's grids are drawn on a sphere, with latitudes and longitudes that are WGS 84's: nothing
    // is off for want of a datum shift.
    let sphere = own.proj4.as_deref().and_then(super::planetary::proj4_axes).is_some_and(|(a, b)| a == b);
    let own = match (own.epsg.and_then(Crs::from_epsg), own.wkt, own.proj4) {
        (Some(crs), ..) => Some((crs, Vec::new())),
        (None, Some(wkt), _) => Some(super::wkt::read_wkt_noted(&wkt).map_err(DataError::Format)?),
        (None, None, Some(proj)) => Some((Crs::parse(&proj).map_err(DataError::Format)?, Vec::new())),
        (None, None, None) => None,
    };
    let given = given.map(str::trim).filter(|c| !c.is_empty()).map(super::ascii_crs).transpose()?;
    match (own, given) {
        (Some((own, mut notes)), given) => {
            if sphere {
                notes.retain(|n| n.loss != Some(LossCode::ApproximatedDatum));
            }
            if let Some((given, _)) = given.filter(|(g, _)| *g != own) {
                notes.push(Note::plain(super::crs_set_aside(given, own)));
            }
            Ok((own, false, notes))
        }
        (None, Some((given, note))) => Ok((given, false, note.into_iter().collect())),
        (None, None) if looks_geographic(extent) => {
            let text = format!("{} (give \"crs\" if not)", assumed_wgs84_note("it doesn't say its coordinate system"));
            Ok((Crs::LonLat, true, vec![Note::loss(LossCode::AssumedCrs, text)]))
        }
        (None, None) => Err(bad("the raster doesn't say its coordinate system: give it (\"crs\", such as EPSG:32633)")),
    }
}

/// Reads the raster `source` opened, every `step`-th row and column of one too large to hold.
fn grid(stem: &str, source: &mut LazyRaster, crs: Option<&str>) -> Result<Raster> {
    let (cols, rows, bands) = (source.width(), source.height(), source.band_count());
    if cols == 0 || rows == 0 || bands == 0 {
        return Err(bad("the raster has no cells"));
    }
    if bands > MAX_BANDS {
        return Err(bad(format!("the raster has {bands} bands, more than the {MAX_BANDS} read")));
    }
    if !source.has_geo_transform() {
        return Err(bad("the raster isn't georeferenced: it has no grid (a swath, or a plain array)"));
    }
    let [west, dx, rx, north, ry, dy] = source.geo_transform();
    if rx != 0.0 || ry != 0.0 {
        return Err(bad("the raster's grid is rotated, which isn't read"));
    }
    let (east, south) = (west + dx * cols as f64, north + dy * rows as f64);
    let extent = [west.min(east), south.min(north), west.max(east), south.max(north)];
    let (crs, assumed, notes) = system(source, crs, extent)?;
    if crs.is_geographic() && wraps(extent, Some(dx.abs())) {
        return Err(bad("the raster's longitudes run from 0 to 360, which isn't read"));
    }
    let sample = source.data_type().size_bytes();
    let block = source.block_size().unwrap_or((cols, 1));
    let most = crate::memory::planned(CHUNK_BYTES, max_samples().saturating_mul(8), 1);
    held_at_once(cols.saturating_mul(bands).max(block.0.saturating_mul(block.1)).saturating_mul(sample), most)?;
    let step = step_for(cols, rows, bands, max_samples()).ok_or_else(|| bad("the raster is too large to open"))?;
    let (width, height) = (cols.div_ceil(step), rows.div_ceil(step));
    let size = |n: usize| u32::try_from(n).map_err(|_| bad("the raster is too large to open"));
    let nodata = source.nodata();
    let mut data = Vec::with_capacity(bands);
    for _ in 0..bands {
        data.push(super::grid::<f32>(width, height)?);
    }
    let mut rounded = vec![0u64; bands];
    // Whole rows of the file's chunks at a time, so none is decoded twice.
    let chunk = block.1.clamp(1, rows.max(1));
    let strip = strip_rows(cols.saturating_mul(bands), chunk, sample);
    crate::progress::begin(rows);
    let mut top = 0;
    while top < rows {
        let n = strip.min(rows - top);
        crate::progress::check()?;
        let read = source.read_window(Window::new(0, top, cols, n), &WindowOptions::default()).map_err(bad)?;
        let count = cols * n;
        for (b, (out, rounded)) in data.iter_mut().zip(&mut rounded).enumerate() {
            let kept = Kept { from: b * count, cols, top, rows: n, step };
            *rounded += kept.push(&read.raster.data, nodata, out)?;
        }
        crate::progress::step(n)?;
        top += n;
    }
    let palette = source.band_color_table(1).to_vec();
    let meta = source.band_metadata();
    let red = meta.first().and_then(|m| m.color_interp.as_deref()) == Some("Red");
    let color = match bands {
        1 if !palette.is_empty() => ColorHint::Palette(palette),
        3 if red => ColorHint::Rgb { alpha: false },
        _ => ColorHint::Gray,
    };
    let k = step as f64;
    let transform = GeoTransform { origin_x: west, origin_y: north, pixel_width: dx * k, pixel_height: dy * k };
    let mut r = Raster::new(stem, size(width)?, size(height)?, data, transform, crs, nodata, color, type_name(source))?;
    if step > 1 {
        r.overview = Some((size(cols)?, size(rows)?));
        r.step = u32::try_from(step).unwrap_or(1);
    }
    r.crs_assumed = assumed;
    r.lost.extend(notes);
    if rounded.iter().any(|n| *n > 0) {
        r.rounded = rounded;
    }
    let bands = (1..).zip(source.band_metadata()).map(|(band, m)| pam::PamBand {
        band,
        description: m.description.clone(),
        scale: m.scale,
        offset: m.offset,
        ..Default::default()
    });
    r.apply_pam(&pam::Pam { bands: bands.collect(), ..Default::default() }, ATTRIBUTES);
    Ok(r)
}

/// A sample type's name, as the other readers write it.
fn type_name(source: &LazyRaster) -> &'static str {
    use terrio::DataType as T;
    match source.data_type() {
        T::U8 => "UInt8",
        T::I8 => "Int8",
        T::U16 => "UInt16",
        T::I16 => "Int16",
        T::U32 => "UInt32",
        T::I32 => "Int32",
        T::U64 => "UInt64",
        T::I64 => "Int64",
        T::F32 => "Float32",
        T::F64 => "Float64",
    }
}

/// The step at which `bands` bands of `cols` × `rows` samples fit in `max` samples between them.
fn step_for(cols: usize, rows: usize, bands: usize, max: usize) -> Option<usize> {
    step_within(cols, rows, max / bands.max(1))
}

/// Refuses a raster of which one row, or one block of the file, takes `bytes` when `most` are
/// planned for: neither is read in parts, and a small file can declare any size.
fn held_at_once(bytes: usize, most: usize) -> Result<()> {
    if bytes <= most {
        return Ok(());
    }
    let mb = |n: usize| n.div_ceil(1_000_000);
    Err(bad(format!(
        "one row or block of the raster takes {} MB, more than the {} MB there is room for: convert it to a tiled GeoTIFF, or split it",
        mb(bytes),
        mb(most)
    )))
}

/// The rows read at a time, of `width` samples of `size` bytes, from a file whose chunks have
/// `chunk` rows.
fn strip_rows(width: usize, chunk: usize, size: usize) -> usize {
    let (width, chunk) = (width.max(1), chunk.max(1));
    ((STRIP_SAMPLES / width / chunk).max(1) * chunk).min((CHUNK_BYTES / size.max(1) / width).max(1))
}

/// Which samples of a strip a band keeps: the strip's `rows` rows start at the file's row `top`,
/// and the band's samples at `from`.
struct Kept {
    from: usize,
    cols: usize,
    top: usize,
    rows: usize,
    step: usize,
}

impl Kept {
    /// Adds the band's samples kept to `out`, and counts those `f32` doesn't hold.
    fn push(&self, data: &RasterData, nodata: Option<f64>, out: &mut Vec<f32>) -> Result<u64> {
        match data {
            RasterData::U8(v) => self.samples(v, out, |v| (f32::from(v), true)),
            RasterData::I8(v) => self.samples(v, out, |v| (f32::from(v), true)),
            RasterData::U16(v) => self.samples(v, out, |v| (f32::from(v), true)),
            RasterData::I16(v) => self.samples(v, out, |v| (f32::from(v), true)),
            RasterData::F32(v) => self.samples(v, out, |v| (v, true)),
            RasterData::U32(v) => self.samples(v, out, |v| narrowed(f64::from(v), nodata)),
            RasterData::I32(v) => self.samples(v, out, |v| narrowed(f64::from(v), nodata)),
            RasterData::F64(v) => self.samples(v, out, |v| narrowed(v, nodata)),
            RasterData::U64(v) => self.samples(v, out, |v| (v as f32, (v as f32) as u128 == u128::from(v) || Some(v as f64) == nodata)),
            RasterData::I64(v) => self.samples(v, out, |v| (v as f32, (v as f32) as i128 == i128::from(v) || Some(v as f64) == nodata)),
        }
    }

    fn samples<T: Copy>(&self, all: &[T], out: &mut Vec<f32>, value: impl Fn(T) -> (f32, bool)) -> Result<u64> {
        let short = || bad("the raster holds fewer cells than its size says");
        let band = all.get(self.from..).and_then(|v| v.get(..self.cols * self.rows)).ok_or_else(short)?;
        let mut rounded = 0;
        for (row, line) in (self.top..).zip(band.chunks_exact(self.cols.max(1))) {
            if row % self.step == 0 {
                out.extend(line.iter().step_by(self.step).map(|v| {
                    let (v, held) = value(*v);
                    rounded += u64::from(!held);
                    v
                }));
            }
        }
        Ok(rounded)
    }
}

/// `v` as `f32`, and whether that holds it (a no-data value isn't one the raster gives).
fn narrowed(v: f64, nodata: Option<f64>) -> (f32, bool) {
    let f = v as f32;
    (f, v.is_nan() || f64::from(f) == v || nodata == Some(v))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRIDS: &[u8] = include_bytes!("../../tests/data/hdf4/grids.hdf");

    fn grid(layer: &str) -> Raster {
        read_bytes("grids.hdf", GRIDS, Some(layer), None).unwrap().raster
    }

    fn texts(r: &Raster) -> Vec<&str> {
        r.lost.texts().collect()
    }

    #[test]
    fn the_first_field_is_read_and_the_others_named() {
        let read = read_bytes("grids.hdf", GRIDS, None, None).unwrap();
        let r = &read.raster;
        assert_eq!((read.subdataset.as_deref(), r.name.as_str(), r.width, r.height), (Some("yx"), "grids yx", 12, 10));
        // Each cell holds its own number, from the north-west along the rows.
        assert_eq!(r.bands[0].data, (0..120).map(|n| n as f32).collect::<Vec<_>>());
        let said = texts(r);
        assert!(said.iter().any(|t| t.starts_with("it has 11 more variables (xy, byx,")), "{said:?}");
        // A sinusoidal system.
        assert!(!r.crs_assumed && !r.crs.is_geographic(), "{:?}", r.crs);
    }

    /// `grids.hdf` with the type of its first dataset (`yx`) one that doesn't exist.
    fn damaged() -> Vec<u8> {
        let mut data = GRIDS.to_vec();
        // The type's record, where the directory says it is.
        assert_eq!((&data[850..862], &data[47541..47545]), (&[0, 106, 0, 126, 0, 0, 0xb9, 0xb5, 0, 0, 0, 4][..], &[1, 22, 16, 1][..]));
        data[47542] = 99;
        data
    }

    #[test]
    fn a_damaged_variable_left_out_is_said_once() {
        let left_out = |r: &Raster| -> Vec<String> {
            r.lost.iter().filter(|n| n.loss == Some(LossCode::DroppedFeature)).map(|n| n.text.clone()).collect()
        };
        let data = damaged();
        for (layer, name) in [(None, "xy"), (Some("ll"), "ll")] {
            let read = read_bytes("grids.hdf", &data, layer, None).unwrap();
            assert_eq!(read.subdataset.as_deref(), Some(name));
            let said = left_out(&read.raster);
            assert!(
                matches!(&said[..], [t] if t.starts_with("1 variable(s)") && t.contains("the dataset \"yx\" was left out")),
                "{said:?}"
            );
            // A file with nothing wrong, read next on the same thread, says nothing of the kind.
            assert_eq!(left_out(&read_bytes("grids.hdf", GRIDS, layer, None).unwrap().raster), [""; 0]);
        }
        // Asked for by name, it isn't just missing.
        let e = read_bytes("grids.hdf", &data, Some("yx"), None).err().unwrap().to_string();
        assert!(e.contains("no subdataset 'yx'") && e.contains("\"yx\" was left out"), "{e}");
    }

    #[test]
    fn what_is_left_out_is_counted_and_shortened() {
        let datasets = (0..7).map(|n| format!("the dataset \"{n}{}\" was left out: no", "é".repeat(60_000))).collect();
        let left_out = LeftOut { datasets, parts: vec!["the attribute \"a\" was left out: no".into()], said: Vec::new() };
        let notes = left_out.notes();
        assert!(notes.len() == 2 && notes.iter().all(|n| n.loss == Some(LossCode::DroppedFeature) && n.text.len() < 3_000), "{notes:?}");
        assert!(notes[0].text.starts_with("7 variable(s)") && notes[0].text.ends_with("and 2 more"), "{notes:?}");
        assert!(LeftOut::default().notes().is_empty());
        // The one asked for is described, however many there are.
        let datasets = (0..7).map(|n| format!("the dataset \"v{n}\" was left out: no {n}")).collect();
        let mut left_out = LeftOut { datasets, ..LeftOut::default() };
        let e = left_out.explain(bad("no subdataset"), Some("\"MOD Grid\":V6")).to_string();
        assert!(e.contains("couldn't be read: the dataset \"v6\" was left out: no 6; the dataset \"v0\""), "{e}");
    }

    /// Each field keeps its grid's name: 200,000 letters by 10,000 fields would be over 12 GB, of a
    /// file under 1 MB.
    #[test]
    fn a_long_grid_name_of_many_fields_is_refused() {
        let field = "OBJECT=F\nDataFieldName=\"yx\"\nDimList=(\"YDim\",\"XDim\")\nEND_OBJECT=F\n".repeat(10_000);
        let text = format!(
            "GROUP=GridStructure\nGROUP=G\nGridName=\"{}\"\nXDim=12\nYDim=10\nGROUP=DataField\n{field}END_GROUP=DataField\nEND_GROUP=G\nEND_GROUP=GridStructure\nEND\n",
            "p".repeat(200_000)
        );
        // Put at the end of the file, 32,000 bytes a record, in place of the structure it has.
        let (mut data, records) = (GRIDS.to_vec(), text.len().div_ceil(32_000));
        assert_eq!(data[1726..1730], [0x07, 0xab, 0, 162]);
        let (start, len) = (data.len() as u32, 32_000 * records);
        data[1730..1734].copy_from_slice(&start.to_be_bytes());
        data[1734..1738].copy_from_slice(&(len as u32).to_be_bytes());
        data[81503..81507].copy_from_slice(&(records as u32).to_be_bytes());
        data.extend(text.as_bytes());
        data.resize(GRIDS.len() + len, 0);
        let e = read_bytes("grids.hdf", &data, None, None).err().unwrap().to_string();
        assert!(e.contains("repeats names"), "{e}");
    }

    #[test]
    fn a_field_is_picked_by_name_and_two_of_one_name_by_their_grids() {
        let bands = grid("yxb");
        assert_eq!((bands.bands.len(), bands.bands[2].data[1]), (3, 5.0));
        assert!(!texts(&bands).iter().any(|t| t.contains("more variables")));
        assert_eq!(grid("MERGED A").bands[0].data.len(), 120);
        for (name, utm) in [("\"Zone 18\":u", true), ("\"Equal area\":u", false)] {
            let read = read_bytes("grids.hdf", GRIDS, Some(name), None).unwrap();
            assert_eq!(read.subdataset.as_deref(), Some(name));
            assert_eq!(Some(read.raster.crs) == Crs::from_epsg(32618), utm, "{name}");
            assert!(!texts(&read.raster).iter().any(|t| t.contains("are named")), "{name}");
        }
        let either = read_bytes("grids.hdf", GRIDS, Some("u"), None).unwrap();
        let said = texts(&either.raster);
        assert!(said.iter().any(|t| t.starts_with("2 variables are named 'u': read \"")), "{said:?}");
        assert!(!texts(&bands).iter().any(|t| t.contains("are named")));
        assert_eq!(grid("ll").crs, Crs::LonLat);
        let e = read_bytes("grids.hdf", GRIDS, Some("ndvi"), None).err().unwrap().to_string();
        assert!(e.contains("no subdataset 'ndvi'") && e.contains("yx, xy"), "{e}");
    }

    /// MODIS's own sphere (no code names its ellipsoid) approximates nothing; the fixture's grid as
    /// it is names Clarke 1866, with no shift to WGS 84, and that is said.
    #[test]
    fn a_sphere_loses_no_datum_shift_and_an_old_ellipsoid_does() {
        let (code, own) = (b"\t\tSphereCode=0\n", b"\tSphereCode=-1\n");
        let mut modis = GRIDS.to_vec();
        let found: Vec<usize> = (0..modis.len() - code.len()).filter(|i| modis[*i..].starts_with(code)).collect();
        assert!(!found.is_empty());
        for i in found {
            modis[i..i + own.len()].copy_from_slice(own);
        }
        // Not the band's scale, which is still to be applied here.
        let approximated = |r: &Raster| r.lost.iter().any(|n| n.loss == Some(LossCode::ApproximatedDatum));
        let sphere = read_bytes("grids.hdf", &modis, Some("yx"), None).unwrap().raster;
        assert!(!approximated(&sphere));
        // The south-west corner of the grid: 30° N on that sphere.
        let corner = sphere.crs.transformer().unwrap().to_lonlat(sphere.transform.to_world(0.0, 10.0)).unwrap();
        assert!((corner.y - 30.0).abs() < 1e-6, "{corner:?}");
        assert!(approximated(&grid("yx")));
    }

    #[test]
    fn a_field_of_four_dimensions_gives_all_its_bands() {
        let r = grid("bayx");
        assert_eq!((r.bands.len(), r.bands[11].data[0]), (12, 1320.0));
    }

    /// A field stored a column at a time is laid out by its dimensions' names (GDAL reads it as if
    /// stored by rows), and its fill value, text that is no number, is no no-data value.
    #[test]
    fn a_field_stored_by_columns_is_read_by_rows() {
        let r = grid("xy");
        let want: Vec<f32> = (0..10).flat_map(|y| (0..12).map(move |x| (x * 10 + y) as f32)).collect();
        assert_eq!((&r.bands[0].data, r.nodata), (&want, None));
    }

    #[test]
    fn a_file_that_is_cut_or_is_not_hdf4_is_refused() {
        for end in [0, 4, 100, GRIDS.len() / 2] {
            assert!(read_bytes("grids.hdf", &GRIDS[..end], None, None).is_err(), "cut at {end} bytes");
        }
        let e = read_bytes("a.hdf", b"\x89HDF\r\n\x1a\n", None, None).err().unwrap().to_string();
        assert!(e.contains("HDF5"), "{e}");
        let e = read_bytes("a.hdf", b"some text", None, None).err().unwrap().to_string();
        assert!(e.contains("isn't an HDF4 file") && !e.contains("HDF5"), "{e}");
    }

    /// A name in capitals is the same file, whichever way it is read.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_name_in_capitals_is_read_here_too() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("GRIDS.HDF");
        std::fs::write(&path, GRIDS).unwrap();
        assert!(is_hdf4_file(&path));
        let read = super::super::read_path(&path).unwrap();
        assert_eq!((read.name.as_str(), &read.bands[0].data), ("GRIDS yx", &grid("yx").bands[0].data));
    }

    /// A file in a folder the run may not read is refused, by GDAL's route too, and one outside it
    /// is read.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_file_the_run_may_not_open_is_refused() {
        use crate::open_guard::{Guard, with_guard};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("grids.hdf");
        std::fs::write(&path, GRIDS).unwrap();
        let guard = |root: std::path::PathBuf| Some(Guard::new(vec![root], std::slice::from_ref(&path), "run it yourself"));
        for layer in [None, Some("ll")] {
            let read = || super::super::read_hdf4(&path, layer, None);
            let e = with_guard(guard(dir.path().canonicalize().unwrap()), read).err().unwrap();
            assert!(matches!(&e, DataError::Io(e) if crate::open_guard::refusal(e)), "{e}");
            assert!(with_guard(guard(dir.path().join("elsewhere")), read).is_ok());
        }
        // Nor is it opened to tell what it is, whatever it holds.
        std::fs::write(&path, HDF5_SIGNATURE).unwrap();
        assert!(!is_hdf4_file(&path));
        let refused = |read: &dyn Fn() -> Result<Raster>| {
            let e = with_guard(guard(dir.path().canonicalize().unwrap()), read).err().unwrap();
            assert!(matches!(&e, DataError::Io(e) if crate::open_guard::refusal(e)), "{e}");
        };
        refused(&|| super::super::read_path(&path));
        refused(&|| super::super::read_path_with(&path, Some("ll"), None));
    }

    /// Whole chunks at a time, but not a whole field that is one chunk, however large.
    #[test]
    fn strips_are_bounded_whatever_the_chunks() {
        assert_eq!(strip_rows(1200, 100, 2), 3400);
        assert_eq!(strip_rows(4800, 4800, 2), 4800);
        // The same bytes whatever the samples' type.
        assert_eq!([1, 2, 4, 8].map(|size| strip_rows(40_000, 40_000, size)), [6710, 3355, 1677, 838]);
        assert_eq!((strip_rows(0, 0, 0), strip_rows(usize::MAX, usize::MAX, 8)), (STRIP_SAMPLES, 1));
    }

    #[test]
    fn a_raster_of_too_many_bands_is_refused() {
        // The sizes of `byx`: 3 bands of 10 rows and 12 columns.
        let sizes = |bands: u32| [&[0, 3][..], &bands.to_be_bytes(), &[0, 0, 0, 10, 0, 0, 0, 12]].concat();
        let mut data = GRIDS.to_vec();
        // Where the directory's record of them (tag 701) is.
        let at = 47_923;
        assert_eq!(data[at..at + 14], sizes(3));
        data[at..at + 14].copy_from_slice(&sizes(65_537));
        let e = read_bytes("grids.hdf", &data, Some("byx"), None).err().unwrap().to_string();
        assert!(e.contains("65537 bands"), "{e}");
    }

    #[test]
    fn a_row_or_block_too_large_to_hold_is_refused() {
        assert!(held_at_once(CHUNK_BYTES, CHUNK_BYTES).is_ok());
        let e = held_at_once(2_000_000_000, CHUNK_BYTES).unwrap_err().to_string();
        assert!(e.contains("2000 MB") && e.contains("tiled GeoTIFF"), "{e}");
    }

    /// Every band is kept at the same step, so narrow rows of many bands count each band whole.
    #[test]
    fn the_bands_kept_fit_the_budget_between_them() {
        for (cols, rows, bands, max) in [(1, 1000, 1000, 10_000), (3, 100, 7, 500), (100, 100, 1, 10_000), (100, 100, 3, 10_000)] {
            let k = step_for(cols, rows, bands, max).unwrap();
            assert!(cols.div_ceil(k) * rows.div_ceil(k) * bands <= max, "{cols} x {rows} x {bands}: {k}");
        }
        assert_eq!((step_for(100, 100, 1, 10_000), step_for(1, 1, 5, 4)), (Some(1), None));
    }

    #[test]
    fn a_strip_without_columns_is_no_crash() {
        let mut out = Vec::new();
        let kept = Kept { from: 0, cols: 0, top: 0, rows: 3, step: 1 };
        assert_eq!((kept.push(&RasterData::U8(Vec::new()), None, &mut out).unwrap(), out.len()), (0, 0));
    }

    #[test]
    fn a_grid_past_the_limit_keeps_every_other_cell() {
        let all: Vec<i16> = (0..60).collect();
        let mut out = Vec::new();
        let mut rounded = 0;
        for (top, rows) in [(0, 3), (3, 3)] {
            let data = RasterData::I16(all[top * 10..(top + rows) * 10].to_vec());
            rounded += Kept { from: 0, cols: 10, top, rows, step: 2 }.push(&data, None, &mut out).unwrap();
        }
        let want: Vec<f32> = [0, 2, 4].iter().flat_map(|r| (0..10).step_by(2).map(move |c| (r * 10 + c) as f32)).collect();
        assert_eq!((out, rounded), (want, 0));
    }

    #[test]
    fn values_f32_does_not_hold_are_counted() {
        let data = RasterData::I32(vec![16_777_217, 5, -2_147_483_647, 16_777_219]);
        let mut out = Vec::new();
        let kept = Kept { from: 0, cols: 4, top: 0, rows: 1, step: 1 };
        assert_eq!(kept.push(&data, Some(-2_147_483_647.0), &mut out).unwrap(), 2);
        assert!(kept.push(&RasterData::U8(vec![1]), None, &mut out).is_err());
    }

    /// The file on disk reads as its bytes do, through this reader alone.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_file_reads_as_its_bytes_do() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/hdf4/grids.hdf");
        for layer in [None, Some("ybx"), Some("\"Zone 18\":u")] {
            // Not through `read_hdf4`, which would have GDAL read what this reader can't.
            let file = read_path(&path, layer, None).unwrap().raster;
            let held = read_bytes("grids.hdf", GRIDS, layer, None).unwrap().raster;
            assert_eq!((&file.name, file.transform, file.crs, file.nodata), (&held.name, held.transform, held.crs, held.nodata));
            assert!(file.bands.iter().zip(&held.bands).all(|(a, b)| a.data == b.data));
        }
    }

    /// GDAL's reading of each field, where it runs with its HDF4 driver.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn fields_read_as_gdal_reads_them() {
        use super::super::gdal;
        if !gdal::test_runs().unwrap() {
            return;
        }
        // CI's GDAL is built without the driver; one that has it must read the file.
        let gdalinfo = crate::source::external::program("RUSTGIS_GDAL_BIN", "gdalinfo").unwrap();
        let formats = std::process::Command::new(gdalinfo).arg("--formats").output().unwrap();
        assert!(formats.status.success(), "{formats:?}");
        if !String::from_utf8_lossy(&formats.stdout).contains("HDF4Image") {
            return;
        }
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/hdf4/grids.hdf");
        // Not "xy" ([`a_field_stored_by_columns_is_read_by_rows`]), nor "bayx", whose four dimensions
        // are all read here and three of twelve bands by GDAL.
        for layer in ["yx", "byx", "ybx", "merged b", "ll"] {
            let want = super::super::read_converted(&path, &gdal::convert(&path, Some(layer), None).unwrap()).unwrap();
            let got = grid(layer);
            assert_eq!((got.width, got.height, got.bands.len()), (want.width, want.height, want.bands.len()), "{layer}");
            assert_eq!(got.nodata, want.nodata, "{layer}");
            assert!(got.bands.iter().zip(&want.bands).all(|(a, b)| a.data == b.data), "{layer}");
            let near = |a: f64, b: f64| (a - b).abs() <= 1e-6 * b.abs().max(1.0);
            assert!(
                near(got.transform.origin_x, want.transform.origin_x) && near(got.transform.pixel_height, want.transform.pixel_height),
                "{layer}"
            );
            // The same place on the ground, whichever way each writes the system.
            let place = |r: &Raster| r.crs.transformer().unwrap().to_lonlat(r.transform.to_world(5.0, 5.0)).unwrap();
            let (a, b) = (place(&got), place(&want));
            assert!((a.x - b.x).abs() < 1e-9 && (a.y - b.y).abs() < 1e-9, "{layer}: {a:?} against {b:?}");
        }
    }
}
