//! A raster made a block at a time from a large raster file read in place (#2865). A command that
//! works cell by cell, or over a cell's neighbours (an index, a raster function), reads its input
//! a block of tiles at a time, at the file's full size, where reading it whole would read the
//! finest level of it that fits; one over its neighbours reads each block with a margin of the
//! cells around it. A result that fits
//! is held and saved with the project as any other; one too large to hold is written a row of
//! tiles at a time to a tiled GeoTIFF in the project's results folder
//! ([`rustgis_data::raster::cogwrite::TileStream`]), which its layer then reads in place, as a
//! large file added from this computer is read: what is held at once is a few blocks and a few
//! rows of tiles, whatever the raster's size.
//!
//! The results folder is the one project format 2 writes tool results to (#1853, piece 5): beside
//! the saved project, named after it (`Survey.rgis.data` for `Survey.rgis`), or in RustGIS's own
//! folder for a project not saved yet; the result says where its file went. Only the desktop
//! reads files in place, so none of this is built for the browser.

use std::path::{Path, PathBuf};

use rustgis_analysis::rasterops::NODATA;
use rustgis_data::raster::{ColorHint, Part, Raster, cogwrite, pam};
use serde_json::Value;

use super::workflows::{Input, Made};
use crate::Session;

/// A block loop's read/computation text or an owned writer failure. The callbacks
/// that write files retain the latter until the output adapter supplies its recovery advice.
pub(crate) enum BlockError {
    Text(String),
    Data(rustgis_data::DataError),
}

impl From<String> for BlockError {
    fn from(error: String) -> Self {
        Self::Text(error)
    }
}

impl BlockError {
    pub(crate) fn into_data(self) -> rustgis_data::DataError {
        match self {
            Self::Text(error) => rustgis_data::DataError::of_conversion(error),
            Self::Data(error) => error,
        }
    }
}

/// Columns of a block: with the tiles' rows ([`cogwrite::TILE`]), 2 million pixels, a few tens of
/// megabytes for an image of a few bands.
const BLOCK_COLUMNS: u32 = if cfg!(test) { 384 } else { 4096 };

/// The columns and rows of a block ([`BLOCK_COLUMNS`], and the tiles' rows).
pub(crate) const BLOCK: (u32, u32) = (BLOCK_COLUMNS, cogwrite::TILE);

/// The most samples, tiles' padding included, of the overview the result's layer holds: what a
/// layer reading a file in place holds of it (`rustgis_tiles::cog::raster::overview_level`), so
/// it holds the same overview once the project is opened again.
const OVERVIEW_SAMPLES: usize = if cfg!(test) { 1 << 16 } else { 2 << 20 };
// Outside tests the writer keeps the overview the reader picks (the tests lower the writer's).
#[cfg(not(test))]
const _: () = assert!(OVERVIEW_SAMPLES == crate::render::rustgis_tiles::cog::raster::OVERVIEW_SAMPLES);

/// The cells around a block a raster function reads with it (`function`): none for one that works
/// cell by cell, one for one over a cell's eight neighbours. `None` for one that doesn't work in
/// blocks (a resample, onto another grid).
pub(crate) fn function_halo(function: &str) -> Option<u32> {
    match function {
        "ndvi" | "bandMath" | "remap" | "threshold" => Some(0),
        "slope" | "aspect" | "hillshade" => Some(1),
        _ => None,
    }
}

pub(crate) use super::workflows::chain_has_multi_input;

/// The cells around a block a chain of raster functions (`steps`) over `primary` reads with it:
/// what each step reads, added, as each works on the one before. `None` when a step doesn't work
/// in blocks; when any step reads another raster ([`chain_has_multi_input`]); when it remaps or
/// thresholds after a step over neighbours, as its ranges would then be tested on a block's margin
/// too, whose cells are made from fewer neighbours than in the whole raster; or when a slope in
/// percent, whose cells past Float32's range are counted where they're kept, isn't its last step.
pub(crate) fn chain_halo(steps: &[Value], primary: &str, legacy_raster_name: Option<&str>) -> Option<u32> {
    if chain_has_multi_input(steps, primary, legacy_raster_name) {
        return None;
    }
    let function = |st: &Value| st.get("function").and_then(Value::as_str).unwrap_or_default().to_string();
    let after = steps.iter().skip_while(|st| function_halo(&function(st)) == Some(0));
    if after.into_iter().any(|st| matches!(function(st).as_str(), "remap" | "threshold")) {
        return None;
    }
    let percent = |st: &Value| function(st) == "slope" && st.get("units").and_then(Value::as_str) == Some("percent");
    if steps.iter().rev().skip(1).any(percent) {
        return None;
    }
    steps.iter().try_fold(0u32, |h, st| Some(h + function_halo(&function(st))?))
}

/// Whether command `id` with `params` over `input` works in blocks over a large file, and makes
/// one band: Indices, Classification Tools, and Raster Functions and the Function Editor whose
/// functions do ([`function_halo`], [`chain_halo`]), excluding multi-input chains.
fn in_blocks(id: &str, params: &Value, input: &Input) -> bool {
    match id {
        "raster.index" | "raster.classifySupervised" => true,
        "raster.function" => params.get("function").and_then(Value::as_str).and_then(function_halo).is_some(),
        "raster.functionChain" => params
            .get("steps")
            .and_then(Value::as_array)
            .is_some_and(|s| !s.is_empty() && chain_halo(s, input.layer_name(), Some(&input.held().name)).is_some()),
        _ => false,
    }
}

/// The plan to make a raster a block at a time ([`plan`]): its input, what the result is called,
/// and, for a result too large to hold, the folder its file goes in.
pub(crate) struct Blocks {
    input: Input,
    /// The input layer's name, and its file.
    layer: String,
    path: String,
    /// The result's name.
    out: String,
    folder: Option<PathBuf>,
    /// The full image's columns and rows.
    full: (u32, u32),
    /// The cells around each block read with it ([`Blocks::with_halo`]).
    halo: u32,
    /// The no-data value its first block was read with, shared with its [`Blocks::reading`].
    nodata: Nodata,
}

/// The no-data value of a run's first block, which every other block it reads must have: a
/// sidecar beside the file changed while it runs would give later blocks another. Shared by a
/// plan and the reading it gives, so a command that reads the file twice (training, then
/// classifying) reads it with one value.
type Nodata = std::sync::Arc<std::sync::OnceLock<Option<u64>>>;

/// What a raster made a block at a time is: its band's name (none: the band's number); whether
/// it is a hillshade's whole numbers 1 to 255, held and written as bytes with 0 for no value
/// ([`rustgis_analysis::rasterops::derive_hillshade`]), rather than floats; whether it holds
/// classes (a remap's, a threshold's), whose overviews take a pixel rather than an average; and,
/// for a function whose values can pass a float's range (a slope in percent), what to say of the
/// cells that do, an error counting them.
#[derive(Default)]
pub(crate) struct Shape {
    pub(crate) band: Option<String>,
    pub(crate) bytes: bool,
    pub(crate) classes: bool,
    pub(crate) overflow: Option<&'static str>,
}

impl Shape {
    /// The value a cell with none takes, and the type its values are held as.
    fn nodata(&self) -> (f32, &'static str) {
        if self.bytes { (0.0, "UInt8") } else { (NODATA, "Float32") }
    }

    /// How its file stores its band.
    fn samples(&self) -> cogwrite::Samples {
        match (self.bytes, self.classes) {
            (true, _) => cogwrite::Samples::Hillshade,
            (false, true) => cogwrite::Samples::Classes,
            (false, false) => cogwrite::Samples::Floats,
        }
    }
}

/// The most samples a cell-by-cell command reads whole of a file, and holds of a result:
/// [`rustgis_data::raster::samples_floor`], what any desktop (or any phone) reads whole, or under test what
/// [`BLOCKS_PAST`] sets on this thread. Not the computer's own limit, which follows what it has
/// free: the permission check and the run decide the same way however that changes between them.
fn whole_limit() -> usize {
    #[cfg(test)]
    if let Some(max) = BLOCKS_PAST.with(std::cell::Cell::get) {
        return max;
    }
    rustgis_data::raster::samples_floor()
}

#[cfg(test)]
thread_local! {
    /// [`whole_limit`]'s limit on this thread, under test: no small fixture reaches the real one.
    pub(crate) static BLOCKS_PAST: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// The full size of `input`'s file, when it is a layer read in place from a file that a run
/// can't read whole at that size: its samples' bytes as read, 8 a sample (64-bit samples, which
/// the overview held may not say it has), past the 4 a sample of what a run reads whole, as the
/// GeoTIFF reader decides it.
pub(crate) fn too_large(input: &Input) -> Option<(u32, u32)> {
    input.file()?;
    let held = input.held();
    let full = held.overview?;
    let samples = u64::from(full.0).saturating_mul(u64::from(full.1)).saturating_mul(held.band_count().max(1) as u64);
    (samples.saturating_mul(8) > (whole_limit() as u64).saturating_mul(4)).then_some(full)
}

/// Whether a result of `samples` samples is held as any other, rather than written to a file
/// ([`written`]): one made from blocks of a larger file that only works held (a resample's) is
/// made so only then.
pub(crate) fn holds(samples: u64) -> bool {
    samples <= whole_limit() as u64
}

/// Whether a result `full` pixels in size, one band, is too large to hold: it is then written to
/// a file and read in place, as a file that size added from this computer is.
fn written(full: (u32, u32)) -> bool {
    u64::from(full.0).saturating_mul(u64::from(full.1)) > whole_limit() as u64
}

/// Whether command `id` with `params` writes its result to a file in the results folder: a
/// command that works in blocks ([`in_blocks`]) over a layer too large to read whole, whose
/// result is too large to hold, or a resample of such a layer whose result is ([`holds`]) and
/// can be written ([`streams`]). The permission check adds that it writes files. It doesn't ask
/// whether the memory or a results folder is there now. When either isn't, the run reads the file
/// as before, and the check has asked for more than the run needed.
pub(crate) fn writes_file(context: &impl super::InputSource, id: &str, params: &Value) -> bool {
    let resample = id == "raster.process" && params.get("operation").and_then(Value::as_str) == Some("resample");
    let clip = id == "raster.process" && params.get("operation").and_then(Value::as_str) == Some("clip");
    if !clip
        && !resample
        && !matches!(id, "raster.project" | "raster.index" | "raster.classifySupervised" | "raster.function" | "raster.functionChain")
    {
        return false;
    }
    // The layer as the run finds it: by its name, its id, or its id as text.
    let Ok(name) = super::imagery::raster_name(context.input_context().map(), params) else { return false };
    let Ok(input) = Input::of(context, name) else { return false };
    if clip {
        return project_candidate(&input).is_some_and(|reading| super::imagery::clip_may_write(&reading, params));
    }
    if id == "raster.project" {
        // The source can change between permission planning and execution.
        return project_candidate(&input).is_some();
    }
    if id == "raster.function"
        && params.get("function").and_then(Value::as_str) == Some("bandMath")
        && super::workflows::band_math_blocks::may_write(context, &input, params)
    {
        return true;
    }
    if !resample && !in_blocks(id, params, &input) {
        return false;
    }
    let Some((full, bands)) = too_large(&input).map(|full| (full, input.held().band_count())) else {
        return false;
    };
    match resample {
        // A factor the run refuses is planned as writing, so the check asks (or refuses) rather than
        // not; the run then refuses the factor, naming it, before any work.
        true => super::imagery::resample_factor(params).map_or(true, |k| !holds(resample_samples(full, k, bands)) && streams(bands)),
        false => written(full),
    }
}

/// Whether a result of `bands` bands can be written a row of tiles at a time
/// ([`cogwrite::TileStream::most_bands`]).
pub(crate) fn streams(bands: usize) -> bool {
    bands <= cogwrite::TileStream::<std::io::Cursor<Vec<u8>>>::most_bands()
}

/// A resample by `factor` of a raster `full` in size: the factor used (never coarser than the
/// raster itself), and the result's columns and rows, its trailing ones short of a full block
/// left out.
pub(crate) fn resample_size(full: (u32, u32), factor: u32) -> (u32, u32, u32) {
    let k = factor.min(full.0.min(full.1)).max(1);
    (k, (full.0 / k).max(1), (full.1 / k).max(1))
}

/// The samples of a resample by `factor` of a raster `full` in size, of `bands` bands.
pub(crate) fn resample_samples(full: (u32, u32), factor: u32, bands: usize) -> u64 {
    let (_, w, h) = resample_size(full, factor);
    u64::from(w).saturating_mul(u64::from(h)).saturating_mul(bands as u64)
}

/// The plan to make `out` from `input` a block at a time, when `input` is a layer read in place
/// from a file too large to read whole at its full size ([`too_large`]); `None` otherwise, and
/// the command reads its input as before. A step of a script that nobody can stop while it runs
/// (the app's, which runs on its window's thread) is refused, as is a result too large to hold
/// when this computer gives no folder to write it to.
pub(crate) fn plan(s: &Session, input: &Input, out: &str) -> Result<Option<Blocks>, String> {
    let (Some(full), Some((layer, path))) = (too_large(input), input.file()) else { return Ok(None) };
    if s.steps_running > 0 && s.on_window_thread {
        return Err(format!(
            "{layer}: its full {} × {} pixels are made a block at a time, which a script step can't do without holding the window: run it on its own",
            full.0, full.1
        ));
    }
    let folder = match written(full) {
        true => Some(results_folder(s)?),
        false => None,
    };
    Ok(Some(Blocks {
        input: input.clone(),
        layer: layer.to_string(),
        path: path.to_string(),
        out: out.to_string(),
        folder,
        full,
        halo: 0,
        nodata: Nodata::default(),
    }))
}

/// The full size of `input`'s file when a command reads it a block at a time ([`plan`]), for one
/// whose result is held whatever its size (a resample's, smaller than the file): `None` when the
/// file isn't too large to read whole at its full size. The command that goes on to read it so
/// asks [`Reading::refused_in_script`] first, as [`plan`] does.
pub(crate) fn plan_read(input: &Input) -> Option<Reading> {
    let (full, (layer, path)) = (too_large(input)?, input.file()?);
    Some(Reading {
        input: input.clone(),
        layer: layer.to_string(),
        path: path.to_string(),
        full,
        nodata: Nodata::default(),
        stored_wide: std::cell::OnceCell::new(),
    })
}

/// A local TIFF that could make a file when Project Raster reads its original grid.
pub(crate) fn project_candidate(input: &Input) -> Option<Reading> {
    let (layer, path) = input.file()?;
    let full = input.held().overview?;
    let tiff = Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("tif") || s.eq_ignore_ascii_case("tiff"));
    tiff.then(|| Reading::of(input, layer, path, full))
}

/// The full-resolution tile size for Project Raster. Inspect the source on the worker,
/// since a striped TIFF keeps using the held grid.
pub(crate) fn project_read(reading: &Reading) -> Result<Option<(u32, u32)>, String> {
    reading
        .input
        .open_guard()
        .with(|| rustgis_data::raster::tiled_chunk_size(Path::new(&reading.path)))
        .ok_or_else(|| "the TIFF's tile size could not be read".to_string())
}

/// Whether the work can plan for `need` bytes more: within what a job may take now
/// ([`rustgis_data::memory::share`], with what RustGIS holds and the computer has free), or, where
/// that isn't known, within the floor's worth of samples.
pub(crate) fn affordable(need: u64) -> bool {
    need <= available()
}

/// The capacity of a block job before it reserves its output and working buffers.
pub(crate) fn available() -> u64 {
    use rustgis_data::memory;
    #[cfg(test)]
    if let Some(max) = AFFORDS.with(std::cell::Cell::get) {
        return max;
    }
    memory::share(memory::physical(), memory::held(), memory::available())
        .unwrap_or((rustgis_data::raster::samples_floor() as u64).saturating_mul(4))
}

#[cfg(test)]
thread_local! {
    /// What [`affordable`] lets a run plan for on this thread, under test: a computer short of
    /// memory, which no test can make.
    pub(crate) static AFFORDS: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// A large file read in place, read a block at a time by a command that makes its own result
/// ([`plan_read`]): its layer's input, name and file, and its full size.
pub(crate) struct Reading {
    input: Input,
    layer: String,
    path: String,
    full: (u32, u32),
    nodata: Nodata,
    /// Whether its file stores 64-bit samples, read from its header when first asked
    /// ([`Reading::part_fits`]).
    stored_wide: std::cell::OnceCell<bool>,
}

impl Reading {
    /// `input`'s file `path`, `full` columns and rows, read a block at a time whatever its size.
    pub(crate) fn of(input: &Input, layer: &str, path: &str, full: (u32, u32)) -> Reading {
        Reading {
            input: input.clone(),
            layer: layer.to_string(),
            path: path.to_string(),
            full,
            nodata: Nodata::default(),
            stored_wide: std::cell::OnceCell::new(),
        }
    }

    /// An error for a step of a script on the app's window thread, which reading the file a block
    /// at a time would hold, as [`plan`] refuses one.
    pub(crate) fn refused_in_script(&self, s: &Session) -> Result<(), String> {
        if s.steps_running > 0 && s.on_window_thread {
            return Err(format!(
                "{}: its full {} × {} pixels are read a block at a time, which a script step can't do without holding the window: run it on its own",
                self.layer, self.full.0, self.full.1
            ));
        }
        Ok(())
    }

    /// Check the layer's kept guard and revision before a block reader inspects its header.
    pub(crate) fn check_original(&self) -> Result<(), String> {
        let path = Path::new(&self.path);
        self.input.open_guard().check(path).map_err(|e| format!("{}: {e}", self.layer))?;
        self.held().check_original_file(path).map_err(|e| format!("{}: {e}", self.layer))
    }

    /// The file's full columns and rows.
    pub(crate) fn full(&self) -> (u32, u32) {
        self.full
    }

    /// Whether a part of `cols` × `rows` of the file is read at its full size: its samples, every
    /// band's, within what a part read takes ([`rustgis_data::raster::max_samples`]), a 64-bit
    /// sample counted twice, as it is decoded at its size before it is held as a float. A layer in
    /// physical units holds Float32 whatever its file stores, so its file's header says the width
    /// (read once; a header that can't be read is counted as 64-bit).
    pub(crate) fn part_fits(&self, cols: u32, rows: u32) -> bool {
        let held = self.input.held();
        let wide_held = matches!(held.data_type.as_str(), "Float64" | "Int64" | "UInt64");
        let wide_stored = || {
            !held.applied_scales.is_empty()
                && *self.stored_wide.get_or_init(|| {
                    let bits = self.input.open_guard().with(|| rustgis_data::raster::stored_sample_bits(Path::new(&self.path)));
                    bits.is_none_or(|b| b >= 64)
                })
        };
        let wide: u64 = if wide_held || wide_stored() { 2 } else { 1 };
        let samples = u64::from(cols).saturating_mul(u64::from(rows)).saturating_mul(held.band_count().max(1) as u64).saturating_mul(wide);
        let limit = rustgis_data::raster::max_samples();
        #[cfg(test)]
        let limit = super::gp::PART_SAMPLES.with(std::cell::Cell::get).unwrap_or(limit);
        samples <= limit as u64
    }

    /// The columns and rows of its file's tiles (a strip's: the image's width), which a block
    /// read decodes whole; `None` when they can't be read.
    pub(crate) fn chunk(&self) -> Option<(u32, u32)> {
        self.input.open_guard().with(|| rustgis_data::raster::chunk_size(Path::new(&self.path)))
    }

    /// The input layer's name.
    pub(crate) fn layer(&self) -> &str {
        &self.layer
    }

    /// The raster the layer holds: the file's overview, with its bands, extent and system.
    pub(crate) fn held(&self) -> &Raster {
        self.input.held()
    }

    /// The file's full grid, as a read of all of it places it: from a part of one pixel.
    pub(crate) fn grid(&self) -> Result<rustgis_data::raster::GeoTransform, String> {
        let source = Source { input: &self.input, layer: &self.layer, path: &self.path, full: self.full, nodata: &self.nodata };
        Ok(source.block((0, 1), (0, 1))?.0.grid.0)
    }

    /// The full-resolution grid from metadata alone, before a sweep reads its first tile.
    pub(crate) fn window_grid(&self) -> Result<rustgis_data::raster::GeoTransform, String> {
        self.input
            .open_guard()
            .with(|| {
                let path = Path::new(&self.path);
                let file = rustgis_data::provenance::open(path).map_err(|e| e.to_string())?;
                let (grid, width, height) = self.held().read_original_window_grid(&file, path)?;
                if (width, height) != self.full {
                    return Err("The TIFF dimensions changed. Use Reload Data and retry.".into());
                }
                Ok(grid)
            })
            .map_err(|e: String| format!("{}: {e}", self.layer))
    }

    /// One full-resolution window with its position and memory holding.
    pub(crate) fn window(&self, [x0, y0, x1, y1]: [u32; 4]) -> Result<super::gp::TiledPart, String> {
        let source = Source { input: &self.input, layer: &self.layer, path: &self.path, full: self.full, nodata: &self.nodata };
        source.read_block((x0, x1), (y0, y1), true)
    }

    /// A temporary window whose consumers only use its pixels and metadata.
    pub(crate) fn unmeasured_window(&self, [x0, y0, x1, y1]: [u32; 4]) -> Result<super::gp::TiledPart, String> {
        let source = Source { input: &self.input, layer: &self.layer, path: &self.path, full: self.full, nodata: &self.nodata };
        source.read_block((x0, x1), (y0, y1), false)
    }

    /// Reads the blocks of columns `cols` and rows `rows` (half-open, at the full size), each of
    /// `size` columns and rows from their start, in turn, and gives each to `each` with its
    /// columns and rows: at the file's full size, holding all of them, counted as the run's
    /// progress (its own steps not), Cancel looked at between them. Gives how many values were
    /// rounded as they were read.
    pub(crate) fn each_block<E: From<String>>(
        &self,
        cols: (u32, u32),
        rows: (u32, u32),
        size: (u32, u32),
        mut each: impl FnMut((u32, u32), (u32, u32), &rustgis_data::raster::PartRead) -> Result<(), E>,
    ) -> Result<u64, E> {
        let source = Source { input: &self.input, layer: &self.layer, path: &self.path, full: self.full, nodata: &self.nodata };
        let (bw, bh) = (size.0.max(1), size.1.max(1));
        let (across, down) = (cols.1.saturating_sub(cols.0).div_ceil(bw), rows.1.saturating_sub(rows.0).div_ceil(bh));
        rustgis_data::progress::begin((across as usize).saturating_mul(down as usize));
        let mut rounded = 0u64;
        for by in 0..down {
            let (r0, r1) = (rows.0 + by * bh, (rows.0 + (by + 1) * bh).min(rows.1));
            for bx in 0..across {
                let (c0, c1) = (cols.0 + bx * bw, (cols.0 + (bx + 1) * bw).min(cols.1));
                rustgis_analysis::control::uncounted(|| -> Result<_, E> {
                    let (read, _count, _) = source.block((c0, c1), (r0, r1))?;
                    rounded = rounded.saturating_add(read.raster.rounded.iter().sum::<u64>());
                    each((c0, c1), (r0, r1), &read)
                })?;
                rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
            }
        }
        Ok(rounded)
    }
}

/// The file name, before its extension, of a result called `name`: its safe form
/// ([`super::items::safe`]), cut at a character's end to 200 bytes so that with a number, the
/// extension and the name it is written under first it stays within the 255 bytes a file name
/// can have.
fn stem(name: &str) -> String {
    let safe = super::items::safe(name);
    let end = safe.char_indices().map(|(i, c)| i + c.len_utf8()).take_while(|end| *end <= 200).last().unwrap_or(0);
    safe.get(..end).unwrap_or_default().to_string()
}

/// Makes the results folder `folder` (and the folders it is in): whether this call made it, rather
/// than finding it there.
fn make_folder(folder: &Path) -> Result<bool, String> {
    if let Some(parent) = folder.parent() {
        std::fs::create_dir_all(parent).map_err(|e| super::exports::io_error(&e, parent.display()))?;
    }
    match std::fs::create_dir(folder) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(super::exports::io_error(&e, folder.display())),
    }
}

/// The project's results folder: beside the saved project, named after its file
/// (`Survey.rgis.data`), or in RustGIS's own folder for one not saved yet. `None` when the
/// computer gives none.
fn folder(s: &Session) -> Option<PathBuf> {
    match s.path.as_deref() {
        Some(project) => {
            let name = project.file_name().and_then(|n| n.to_str()).unwrap_or("Project");
            Some(project.parent().unwrap_or(Path::new(".")).join(format!("{name}.data")))
        }
        None => rustgis_data::dirs::app_data_dir().map(|d| d.join("results")),
    }
}

impl Blocks {
    /// The input layer's file read a block at a time ([`Reading::each_block`]), as by this plan.
    pub(crate) fn reading(&self) -> Reading {
        Reading {
            input: self.input.clone(),
            layer: self.layer.clone(),
            path: self.path.clone(),
            full: self.full,
            nodata: self.nodata.clone(),
            stored_wide: std::cell::OnceCell::new(),
        }
    }

    /// The plan reading `halo` cells around each block with it, for work over a cell's
    /// neighbours: a block's cells are made from the cells around them as from the whole raster's.
    pub(crate) fn with_halo(mut self, halo: u32) -> Blocks {
        self.halo = halo;
        self
    }

    /// Makes the raster: `cells` turns a block of the input (all its bands, at the file's full
    /// size) into the result's values for its cells, row by row, `NODATA` for none. Each block is
    /// read and made in turn, counted as the run's progress, Cancel looked at between them. A
    /// result too large to hold is written a row of tiles at a time beside its place in the
    /// results folder, and put there as the layer is added, which reads it in place; a run
    /// cancelled, failed or never added leaves no file behind, nor the results folder when it made
    /// it (not the folders around it, the project's own when it is saved) while
    /// nothing else is in it (one another run wrote into too can stay, empty, once both their
    /// results are gone).
    /// It is of `shape`: a hillshade's values below 1 have no value, as a whole hillshade's.
    pub(crate) fn run(
        self,
        cells: impl Fn(&Raster, &rustgis_geom::Extent) -> Result<Vec<f32>, String>,
        shape: Shape,
    ) -> Result<Made, String> {
        self.run_window(|r, ground, _| cells(r, ground), shape)
    }

    /// Like run, exposing the kept rectangle in each block's grid so diagnostics do not
    /// count disposable margin cells again.
    pub(crate) fn run_window(
        self,
        cells: impl Fn(&Raster, &rustgis_geom::Extent, [usize; 4]) -> Result<Vec<f32>, String>,
        shape: Shape,
    ) -> Result<Made, String> {
        let Blocks { input, layer, path, out, folder, full, halo, nodata: first } = self;
        let (nodata, kind) = shape.nodata();
        let cells = |r: &Raster, ground: &rustgis_geom::Extent, core: [usize; 4]| -> Result<Vec<f32>, String> {
            let mut v = cells(r, ground, core)?;
            if shape.bytes {
                v.iter_mut().filter(|v| !v.is_finite() || **v < 1.0).for_each(|v| *v = 0.0);
            }
            Ok(v)
        };
        // A margin read with each block reads its cells twice or more: a count of those rounded
        // is at most that.
        let note = |rounded: u64| super::gp::ReadNote::rounded(&layer, rounded).at_most(halo > 0);
        let named = |mut r: Raster| {
            if let (Some(b), Some(name)) = (r.bands.first_mut(), &shape.band) {
                b.name.clone_from(name);
            }
            r
        };
        let (fw, fh) = full;
        let tile = cogwrite::TILE;
        // What a row of blocks holds of the result and of its file's levels as they are written,
        // and the tables of the file's tiles: planned before any of it is set aside.
        let row_bytes = u64::from(fw).saturating_mul(u64::from(tile)).saturating_mul(4);
        let need = match &folder {
            // The row of blocks made, and the file's levels' rows waiting to be written (less
            // than a row each way, two at most at the full size, half that at the next level…),
            // the tables of its tiles, and the overview kept.
            Some(_) => stream_peak(fw, fh, 1).saturating_add(row_bytes),
            None => u64::from(fw).saturating_mul(u64::from(fh)).saturating_mul(4).saturating_add(row_bytes),
        };
        // Within what any run of rasters plans for ([`rustgis_data::raster::max_samples`]),
        // floor included, as a whole read plans.
        if need > (rustgis_data::raster::max_samples() as u64).saturating_mul(8) {
            return Err(format!(
                "{layer}: making it a block at a time at its full {fw} × {fh} needs {} MB at once, more than this computer can give now: clip it to a smaller area first",
                need >> 20
            ));
        }
        // A taller strip shares the source tile rows at the halo boundary. Limit the extra
        // output storage to 64 MiB and keep the ordinary strip when it would be too expensive.
        let taller = need.saturating_add(row_bytes);
        let use_taller = halo == 1 && input.held().band_count() == 1 && fh > tile && row_bytes <= 64 << 20 && affordable(taller);
        let (strip_rows, need) = if use_taller { (tile * 2, taller) } else { (tile, need) };
        let _held = rustgis_data::memory::Holding::of(need);
        let blocks = Source { input: &input, layer: &layer, path: &path, full, nodata: &first };
        // The kept cells whose values pass a float's range (none for most functions): counted in
        // the rows made, which hold no margin, so a margin's cell, made from too few neighbours,
        // isn't counted.
        let over = std::cell::Cell::new(0u64);
        let count = |rows: &[f32]| {
            if shape.overflow.is_some() {
                over.set(over.get() + rows.iter().filter(|v| v.is_infinite()).count() as u64);
            }
        };
        let overflowed = || match shape.overflow {
            Some(what) if over.get() > 0 => Err(format!("{layer}: {} {what}", over.get())),
            _ => Ok(()),
        };
        let Some(folder) = folder else {
            // A result that fits: held whole, made a block at a time.
            let mut whole = rustgis_analysis::rasterops::new_band(fw as usize, fh as usize, nodata)?;
            let (grid, crs, rounded) = blocks.each_row::<String>(&cells, halo, strip_rows, |r0, rows, _| {
                count(rows);
                let at = r0 as usize * fw as usize;
                if let Some(d) = whole.get_mut(at..at + rows.len()) {
                    d.copy_from_slice(rows);
                }
                Ok(())
            })?;
            overflowed()?;
            let r = Raster::new(out.clone(), fw, fh, vec![whole], grid, crs, Some(f64::from(nodata)), ColorHint::Gray, kind)
                .map_err(|e| e.to_string())?;
            let r = named(r);
            let notes = super::gp::tiled_read_notes(&[note(rounded)], "its");
            let then: super::workflows::Then = Box::new(move |s: &mut Session, _: &mut Value| {
                for note in notes {
                    s.say(note);
                }
            });
            return super::workflows::made_then(r, None, Some(then));
        };
        let (dest, staged, (info, overview, rounded)) = write_new(&folder, &out, |w| {
            let (mut sink, mut stream) = (Some(w), None);
            let (_, _, rounded) = blocks
                .each_row::<BlockError>(&cells, halo, strip_rows, |_, rows, (grid, crs)| {
                    count(rows);
                    // Placed on the file's full grid, as a read of all of it places it.
                    if stream.is_none() {
                        let t =
                            Raster::new(out.clone(), 1, 1, vec![vec![nodata]], grid, crs, Some(f64::from(nodata)), ColorHint::Gray, kind)
                                .map_err(|e| e.to_string())?;
                        let t = named(t);
                        let w = sink.take().ok_or_else(|| "the result's file was started twice".to_string())?;
                        stream = Some(self::stream(&t, fw, fh, shape.samples(), w).map_err(BlockError::Data)?);
                    }
                    stream.as_mut().map_or(Ok(()), |s: &mut cogwrite::TileStream<_>| s.put(rows).map_err(BlockError::Data))
                })
                // A Cancel stays one; a writer's error keeps its cause.
                .map_err(BlockError::into_data)?;
            let (info, overview) = stream.ok_or_else(|| rustgis_data::DataError::Format(format!("{layer}: it has no pixels")))?.finish()?;
            Ok((info, overview, rounded))
        })?;
        // Refused, its file goes with it.
        overflowed()?;
        let (w, h) = info.levels.first().copied().unwrap_or_default();
        let made = format!("made a block at a time from {layer} at its full {w} × {h}");
        file_layer(out, &dest, staged, overview, &made, super::gp::tiled_read_notes(&[note(rounded)], "its"))
    }
}

/// A stream of a raster `w` × `h` in size, of `template`'s bands, place and no-data, into `out`,
/// keeping the overview the layer that reads its file holds ([`OVERVIEW_SAMPLES`]).
pub(crate) fn stream<'a, W: std::io::Write + std::io::Seek>(
    template: &Raster,
    w: u32,
    h: u32,
    samples: cogwrite::Samples,
    out: &'a mut W,
) -> rustgis_data::Result<cogwrite::TileStream<'a, W>> {
    Ok(cogwrite::TileStream::new(template, w, h, samples, out)?.keeping(OVERVIEW_SAMPLES))
}

/// The most bytes a [`stream`] of a raster `w` × `h` of `bands` bands holds at once, given its
/// rows a row of tiles at a time.
pub(crate) fn stream_peak(w: u32, h: u32, bands: usize) -> u64 {
    cogwrite::TileStream::<std::io::Cursor<Vec<u8>>>::peak(w, h, bands, OVERVIEW_SAMPLES)
}

/// The project's results folder for a result too large to hold ([`folder`]), or an error saying
/// to save the project first when the computer gives none.
pub(crate) fn results_folder(s: &Session) -> Result<PathBuf, String> {
    folder(s).ok_or_else(|| "this computer gives RustGIS no folder to write the result to: save the project first".to_string())
}

/// Writes a result called `out` to a new file in `folder` (made when it isn't there), under the
/// first of its names with neither a TIFF nor a PAM companion (`out.tif`, `out 2.tif`, …):
/// the TIFF name is reserved before `write` writes it, so two runs never take the same one.
/// The file is staged beside its destination and installed as the layer is added ([`file_layer`]).
/// A run cancelled, failed or never added
/// leaves no file behind, nor the folder when this made it (not the folders around it, the
/// project's own when it is saved) while nothing else is in it (one another run wrote into too can
/// stay, empty, once both their results are gone).
pub(crate) fn write_new<T>(
    folder: &Path,
    out: &str,
    mut write: impl FnMut(&mut std::io::BufWriter<std::fs::File>) -> Result<T, rustgis_data::DataError>,
) -> Result<(PathBuf, rustgis_data::io::StagedWrite, T), String> {
    // A folder this run makes goes again with a result never added, while nothing else is in
    // it; one already there stays, whatever is in it.
    let mut made_folder = make_folder(folder)?;
    let (mut i, mut remade) = (1u32, 0);
    let stem = stem(out);
    while i < 10_000 {
        let dest = folder.join(if i == 1 { format!("{stem}.tif") } else { format!("{stem} {i}.tif") });
        let staged = pam::Revision::of(&dest).map_err(rustgis_data::DataError::Io).and_then(|revision| {
            if revision != pam::Revision::embedded_only() {
                return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists).into());
            }
            rustgis_data::io::stage_streamed_new(&dest, made_folder.then_some(folder), &mut write)
        });
        match staged {
            Err(rustgis_data::DataError::Io(e)) if e.kind() == std::io::ErrorKind::AlreadyExists => i += 1,
            // Another run's result, never added, took the folder it made with it meanwhile:
            // made again (this run's now, if it makes it), the same name tried again.
            Err(rustgis_data::DataError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound && !folder.exists() && remade < 8 => {
                made_folder = make_folder(folder)?;
                remade += 1;
            }
            Err(e) => {
                if made_folder {
                    let _ = std::fs::remove_dir(folder);
                }
                return Err(write_error(&e, dest.display()));
            }
            Ok((staged, value)) => return Ok((dest, staged, value)),
        }
    }
    Err(format!("{}: every TIFF or .aux.xml name for {out} is taken. Choose a different output name", folder.display()))
}

/// Preserve a block planner's coded refusal through the staged writer and its cleanup.
pub(crate) fn write_error(e: &rustgis_data::DataError, dest: impl std::fmt::Display) -> String {
    use rustgis_data::DataError;
    match e {
        DataError::Cancelled => e.to_string(),
        DataError::Format(text) if rustgis_data::error::ErrorCode::from_message(text).is_some() => text.clone(),
        _ => super::exports::data_error(e, dest),
    }
}

/// The layer `out` reading its file `dest` in place, holding `overview` of it, the file staged
/// to be put there as it is added: says it was `made` (how) and written there, then `notes`, and
/// its answer gives the file's `path`.
pub(crate) fn file_layer(
    out: String,
    dest: &Path,
    staged: rustgis_data::io::StagedWrite,
    overview: Option<Raster>,
    made: &str,
    notes: Vec<rustgis_data::loss::Note>,
) -> Result<Made, String> {
    file_layer_with_info(out, dest, staged, overview, made, notes.into_iter().map(|n| (n, false)).collect(), None, None)
}

pub(crate) fn file_layer_with_info(
    out: String,
    dest: &Path,
    staged: rustgis_data::io::StagedWrite,
    overview: Option<Raster>,
    made: &str,
    notes: Vec<(rustgis_data::loss::Note, bool)>,
    info: Option<Value>,
    after: Option<super::workflows::Then>,
) -> Result<Made, String> {
    rustgis_data::progress::check().map_err(|e| e.to_string())?;
    // The layer holds an overview of the file, as one added from it would.
    let overview = overview.ok_or("the result's overview wasn't kept")?;
    let file = dest.display().to_string();
    let rl = rustgis_map::RasterLayer::tiled_file(overview, file.clone());
    let mut said =
        vec![(rustgis_data::loss::Note::plain(format!("{out}: {made}, and written to {file}, where the layer reads it from")), false)];
    said.extend(notes);
    let said_on_error = info.as_ref().map_or_else(Vec::new, |_| said.iter().map(|(n, _)| n.text.clone()).collect());
    let then: super::workflows::Then = Box::new(move |s: &mut Session, v: &mut Value| {
        for (note, warning) in said {
            if warning {
                s.say_warning(note);
            } else {
                s.say(note);
            }
        }
        if let Some(o) = v.as_object_mut() {
            o.insert("path".into(), Value::String(file));
        }
        if let Some(after) = after {
            after(s, v);
        }
    });
    Ok(super::workflows::made_layer(out, rl, info, Some(then)).committing(staged, said_on_error))
}

/// A file read a block at a time ([`Source::each_row`]): the layer's input, name and file, and
/// the file's full size.
struct Source<'a> {
    input: &'a Input,
    layer: &'a str,
    path: &'a str,
    full: (u32, u32),
    /// The no-data value the run's first block was read with, which every other one must have.
    nodata: &'a Nodata,
}

impl Source<'_> {
    /// `part` of the file, read at its full size, holding all of columns `cols` and rows `rows`,
    /// with where it lies on the full grid, and its count in [`rustgis_data::memory::held`].
    fn block(&self, cols: (u32, u32), rows: (u32, u32)) -> Result<super::gp::TiledPart, String> {
        let (read, count, lost) = self.read_block(cols, rows, true)?;
        super::workflows::scaled_in_run(self.layer, lost, read.raster.rounded_some.contains(&true));
        Ok((read, count, lost))
    }

    fn read_block(&self, cols: (u32, u32), rows: (u32, u32), measure: bool) -> Result<super::gp::TiledPart, String> {
        let mut part = Part::pixels(cols, rows, self.full).ok_or_else(|| format!("{}: a block of no pixels", self.layer))?;
        if !measure {
            part = part.without_statistics();
        }
        let (read, count, lost) = super::gp::read_tiled_part(self.layer, self.path, part, 1, self.input.held(), self.input.open_guard())?
            .ok_or_else(|| {
            format!("{}: its file can't be read in blocks: it isn't the file the layer was read from any more (Reload Data)", self.layer)
        })?;
        let r = &read.raster;
        // One no-data value for every block of a run ([`Nodata`]).
        let nodata = r.nodata.map(f64::to_bits);
        if *self.nodata.get_or_init(|| nodata) != nodata {
            return Err(format!("{}: its no-data value changed while it was read (Reload Data)", self.layer));
        }
        let (ax, ay) = read.at;
        if r.overview.is_some() || ax > cols.0 || ay > rows.0 || ax + r.width < cols.1 || ay + r.height < rows.1 {
            return Err(format!("{}: a block of its file couldn't be read at its full size", self.layer));
        }
        Ok((read, count, lost))
    }

    /// Makes the result a row of blocks at a time: `cells` makes each block's values (read with
    /// `halo` cells around it, whose values it makes too, and which are left out), and `row`
    /// is given each full row of blocks (its first row, its rows of the full width, and the
    /// file's full grid and system) as it is made. Each block is counted as the run's progress, its own steps not
    /// ([`rustgis_analysis::control::uncounted`]), and Cancel is looked at between them. Gives the
    /// full grid, its system, and how many values were rounded as they were read.
    fn each_row<E: From<String>>(
        &self,
        cells: &impl Fn(&Raster, &rustgis_geom::Extent, [usize; 4]) -> Result<Vec<f32>, String>,
        halo: u32,
        strip_rows: u32,
        mut row: impl FnMut(u32, &[f32], (rustgis_data::raster::GeoTransform, rustgis_data::raster::Crs)) -> Result<(), E>,
    ) -> Result<(rustgis_data::raster::GeoTransform, rustgis_data::raster::Crs, u64), E> {
        let (fw, fh) = self.full;
        let (across, down) = (fw.div_ceil(BLOCK_COLUMNS), fh.div_ceil(strip_rows));
        rustgis_data::progress::begin((across as usize).saturating_mul(down as usize));
        let (mut rounded, mut placed) = (0u64, None);
        for by in 0..down {
            let r0 = by * strip_rows;
            let r1 = r0.saturating_add(strip_rows).min(fh);
            let mut rows = rustgis_analysis::rasterops::new_band(fw as usize, (r1 - r0) as usize, NODATA)?;
            for bx in 0..across {
                let (c0, c1) = (bx * BLOCK_COLUMNS, ((bx + 1) * BLOCK_COLUMNS).min(fw));
                // The block's own steps don't count: the run counts blocks.
                // The block's count in what is held lasts until its values are copied into the row.
                let ((read, _count, _), values) = rustgis_analysis::control::uncounted(|| -> Result<_, String> {
                    // With the cells around it, within the image.
                    let around = |(a, b): (u32, u32), n: u32| (a.saturating_sub(halo), b.saturating_add(halo).min(n));
                    let read = self.block(around((c0, c1), fw), around((r0, r1), fh))?;
                    let (ax, ay) = read.0.at;
                    let core = [(c0 - ax) as usize, (r0 - ay) as usize, (c1 - ax) as usize, (r1 - ay) as usize];
                    let values = cells(&read.0.raster, &read.0.bounds, core)?;
                    Ok((read, values))
                })?;
                let r = &read.raster;
                let (ax, ay) = read.at;
                if values.len() != r.width as usize * r.height as usize {
                    return Err(format!("{}: a block's values aren't its pixels", self.layer).into());
                }
                placed.get_or_insert((read.grid.0, r.crs));
                rounded = rounded.saturating_add(r.rounded.iter().sum::<u64>());
                let pw = r.width as usize;
                for y in r0..r1 {
                    let src = (y - ay) as usize * pw + (c0 - ax) as usize;
                    let dst = (y - r0) as usize * fw as usize + c0 as usize;
                    let n = (c1 - c0) as usize;
                    let (Some(s), Some(d)) = (values.get(src..src + n), rows.get_mut(dst..dst + n)) else {
                        return Err(format!("{}: a block's values don't fit its place in the result", self.layer).into());
                    };
                    d.copy_from_slice(s);
                }
                rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
            }
            let placed = placed.ok_or_else(|| format!("{}: it has no pixels", self.layer))?;
            row(r0, &rows, placed)?;
        }
        let (grid, crs) = placed.ok_or_else(|| format!("{}: it has no pixels", self.layer))?;
        Ok((grid, crs, rounded))
    }
}

/// A full-resolution window and the bounded reads that visit its blocks left to right in each strip.
pub(crate) struct WindowBlocks {
    pub(crate) cols: std::ops::Range<u32>,
    pub(crate) rows: std::ops::Range<u32>,
    columns: WindowAxis,
    strips: WindowAxis,
}

/// A step along one axis, with the first step shortened to reach a tile boundary.
struct WindowAxis {
    first: u32,
    step: u32,
}

impl WindowAxis {
    fn new(range: &std::ops::Range<u32>, step: u32, tile: u32, aligned: bool) -> Self {
        let first = if aligned && step >= tile { step - range.start % tile } else { step };
        Self { first, step }
    }

    fn ranges(&self, range: &std::ops::Range<u32>) -> impl Iterator<Item = std::ops::Range<u32>> {
        let first_end = range.start.saturating_add(self.first).min(range.end);
        let end = range.end;
        let step = self.step;
        std::iter::once(range.start..first_end)
            .chain((first_end..end).step_by(step as usize).map(move |start| start..start.saturating_add(step).min(end)))
    }

    fn count(&self, len: usize) -> usize {
        1 + len.saturating_sub(self.first as usize).div_ceil(self.step as usize)
    }

    fn decoded(&self, range: &std::ops::Range<u32>, tile: u32, aligned: bool) -> u64 {
        let tile = u64::from(tile);
        let len = u64::from(range.end - range.start);
        let cells = u64::from(self.step).min(len);
        let offset = if aligned && u64::from(self.step) >= tile {
            return u64::from(self.step);
        } else if len <= u64::from(self.first) {
            u64::from(range.start) % tile
        } else {
            tile - 1
        };
        (cells + offset).div_ceil(tile) * tile
    }
}

impl WindowBlocks {
    pub(crate) fn new(
        reading: &Reading,
        chunk: (u32, u32),
        cols: std::ops::Range<u32>,
        rows: std::ops::Range<u32>,
        max_rows: u32,
        reserved: u64,
    ) -> Result<Self, String> {
        use rustgis_data::memory;
        let budget = (memory::planned(rustgis_data::raster::samples_floor().saturating_mul(4), usize::MAX, 1) as u64)
            .saturating_sub(reserved)
            .min(memory::thread_scratch() as u64);
        let bands = reading.held().band_count() as u64;
        let (cw, ch) = chunk;
        if cw == 0 || ch == 0 || cols.is_empty() || rows.is_empty() || max_rows == 0 {
            return Err("the TIFF window or tile has no pixels".into());
        }
        let (w, h) = (cols.end - cols.start, rows.end - rows.start);
        let fits = |width, height, split_cols| {
            let columns = WindowAxis::new(&cols, width, cw, split_cols);
            let strips = WindowAxis::new(&rows, height, ch, true);
            let cells = u64::from(width.min(w)) * u64::from(height.min(h));
            let need = columns
                .decoded(&cols, cw, split_cols)
                .saturating_mul(strips.decoded(&rows, ch, true))
                .saturating_mul(bands)
                .saturating_mul(16)
                .saturating_add(cells);
            (need <= budget && affordable(need) && reading.part_fits(width.min(w), height.min(h))).then_some((columns, strips))
        };
        let mut height = if max_rows >= ch { h.div_ceil(ch).min(max_rows / ch) * ch } else { h.min(max_rows) };
        // Keep full-width strips if they fit with at least one TIFF tile row per read.
        while height > ch && fits(w, height, false).is_none() {
            height = (height / ch).div_ceil(2) * ch;
        }

        let mut width = w;
        let mut split_cols = false;
        loop {
            if let Some((columns, strips)) = fits(width, height, split_cols) {
                return Ok(Self { cols, rows, columns, strips });
            }
            // Split at tile columns before splitting a tile row. Adjacent blocks can then
            // decode disjoint tiles, even if the requested window starts inside a tile.
            if !split_cols || width > cw {
                let tiles = if split_cols { width / cw } else { width.div_ceil(cw) };
                width = tiles.div_ceil(2).saturating_mul(cw);
                split_cols = true;
            } else if height > 1 {
                height = height.div_ceil(2);
            } else if width > 1 {
                width = width.div_ceil(2);
            } else {
                return Err(rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(
                    "A full-resolution TIFF block exceeds the memory budget. Retile the source with smaller tiles or use a smaller area.",
                ));
            }
        }
    }

    pub(crate) fn strips(&self) -> impl Iterator<Item = std::ops::Range<u32>> {
        self.strips.ranges(&self.rows)
    }

    pub(crate) fn columns(&self) -> impl Iterator<Item = std::ops::Range<u32>> {
        self.columns.ranges(&self.cols)
    }

    pub(crate) fn count(&self) -> usize {
        self.columns.count(self.cols.len()).saturating_mul(self.strips.count(self.rows.len()))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{chain_halo, chain_has_multi_input, in_blocks};
    use crate::Project;
    use crate::Session;
    use crate::cmd::workflows::Input;

    #[test]
    fn wide_tiff_windows_split_columns_without_revisiting_tiles() {
        use super::{AFFORDS, Reading, WindowBlocks};
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        use std::collections::HashSet;

        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("rgb", 1, 1, vec![vec![0.0]; 3], gt, Crs::LonLat, None, ColorHint::Rgb { alpha: false }, "UInt8").unwrap();
        let mut s = Session::new(Project::default());
        s.map_mut().add_raster("rgb", rustgis_map::raster::RasterLayer::from_path(r, "rgb.tif"));
        let input = Input::of(&s, "rgb").unwrap();
        let reading = Reading::of(&input, "rgb", "rgb.tif", (16_384, 16_384));
        let tile = 512;
        let old = AFFORDS.with(|limit| limit.replace(Some(256 << 20)));
        let plan = WindowBlocks::new(&reading, (tile, tile), 11..16_380, 17..16_379, tile, 0);
        AFFORDS.with(|limit| limit.set(old));
        let plan = plan.unwrap();
        assert!(plan.columns().count() > 1);
        assert!(plan.strips().skip(1).take(30).all(|rows| rows.len() == tile as usize));
        let mut seen = HashSet::new();
        let mut blocks = 0;
        for rows in plan.strips() {
            for cols in plan.columns() {
                blocks += 1;
                for y in rows.start / tile..rows.end.div_ceil(tile) {
                    for x in cols.start / tile..cols.end.div_ceil(tile) {
                        assert!(seen.insert((x, y)), "tile ({x}, {y}) was decoded twice");
                    }
                }
            }
        }
        assert_eq!(seen.len(), 32 * 32);
        assert_eq!(plan.count(), blocks);
    }

    #[test]
    fn in_blocks_includes_multi_raster_band_math_but_excludes_multi_input_chains() {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};

        let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("orig", 2, 2, vec![vec![1.0; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let mut s = Session::new(Project::default());
        s.map_mut().add_raster("checks".to_string(), rustgis_map::raster::RasterLayer::from_path(r, "checks.tif".to_string()));
        let input = Input::of(&s, "checks").unwrap();

        let single_chain =
            json!({"layer": "checks", "steps": [{"function": "slope"}, {"function": "bandMath", "expression": "b1 + 'checks'"}]});
        assert!(in_blocks("raster.functionChain", &single_chain, &input));

        let multi_chain =
            json!({"layer": "checks", "steps": [{"function": "slope"}, {"function": "bandMath", "expression": "b1 + 'other'"}]});
        assert!(!in_blocks("raster.functionChain", &multi_chain, &input));

        let single_fn = json!({"layer": "checks", "function": "bandMath", "expression": "b1 + 'checks'"});
        assert!(in_blocks("raster.function", &single_fn, &input));

        let multi_fn = json!({"layer": "checks", "function": "bandMath", "expression": "b1 + 'other'"});
        assert!(in_blocks("raster.function", &multi_fn, &input));
    }

    #[test]
    fn chain_multi_input_eligibility_matches_legacy_and_prev_id_rules() {
        // Legacy chain quoting primary in a later step reads the previous output and stays eligible.
        let legacy_primary = vec![json!({"function": "slope"}), json!({"function": "bandMath", "expression": "b1 + 'checks'"})];
        assert!(!chain_has_multi_input(&legacy_primary, "checks", Some("checks")));
        assert_eq!(chain_halo(&legacy_primary, "checks", Some("checks")), Some(1));

        // Legacy chain on a renamed layer: quoting its held raster name still reads the previous
        // output and stays eligible for block streaming.
        let legacy_renamed =
            vec![json!({"function": "bandMath", "expression": "b1 * 2"}), json!({"function": "bandMath", "expression": "'dem' + 1"})];
        assert!(!chain_has_multi_input(&legacy_renamed, "elevation", Some("dem")));
        assert_eq!(chain_halo(&legacy_renamed, "elevation", Some("dem")), Some(0));

        // Once any step declares `id`, quoting the old raster name is no longer a legacy alias.
        let named_renamed = vec![
            json!({"function": "bandMath", "id": "s", "expression": "b1 * 2"}),
            json!({"function": "bandMath", "expression": "'dem' + 1"}),
        ];
        assert!(chain_has_multi_input(&named_renamed, "elevation", Some("dem")));
        assert_eq!(chain_halo(&named_renamed, "elevation", Some("dem")), None);

        // Legacy chain quoting another layer in a later step is genuinely multi-input.
        let legacy_other = vec![json!({"function": "slope"}), json!({"function": "bandMath", "expression": "b1 + 'other'"})];
        assert!(chain_has_multi_input(&legacy_other, "checks", Some("checks")));
        assert_eq!(chain_halo(&legacy_other, "checks", Some("checks")), None);

        // Quoting the immediately preceding step's `id` stays on the current input and can stream.
        let prev_id =
            vec![json!({"function": "bandMath", "id": "a", "expression": "b1"}), json!({"function": "bandMath", "expression": "'a' * 2"})];
        assert!(!chain_has_multi_input(&prev_id, "checks", Some("checks")));
        assert_eq!(chain_halo(&prev_id, "checks", Some("checks")), Some(0));

        // Explicit `input` naming the immediately preceding step's `id` is single-input like the
        // default and stays eligible to stream in blocks.
        let explicit_prev_input =
            vec![json!({"function": "slope", "id": "s"}), json!({"function": "bandMath", "input": "s", "expression": "b1 * 2"})];
        assert!(!chain_has_multi_input(&explicit_prev_input, "checks", Some("checks")));
        assert_eq!(chain_halo(&explicit_prev_input, "checks", Some("checks")), Some(1));

        // Explicit `input` naming the previous step's `id` still becomes multi-input if its
        // expression quotes another raster.
        let explicit_prev_plus_other =
            vec![json!({"function": "slope", "id": "s"}), json!({"function": "bandMath", "input": "s", "expression": "b1 + 'other'"})];
        assert!(chain_has_multi_input(&explicit_prev_plus_other, "checks", Some("checks")));
        assert_eq!(chain_halo(&explicit_prev_plus_other, "checks", Some("checks")), None);

        // When the chain uses `id`, quoting the primary layer in a later step reads the original layer.
        let named_plus_primary =
            vec![json!({"function": "slope", "id": "s"}), json!({"function": "bandMath", "expression": "'s' + 'checks'"})];
        assert!(chain_has_multi_input(&named_plus_primary, "checks", Some("checks")));
        assert_eq!(chain_halo(&named_plus_primary, "checks", Some("checks")), None);

        // Referencing an earlier step output beyond the immediately preceding step is multi-input.
        let earlier_id = vec![
            json!({"function": "bandMath", "id": "a", "expression": "b1 * 2"}),
            json!({"function": "bandMath", "expression": "b1 + 1"}),
            json!({"function": "bandMath", "expression": "'a' + 1"}),
        ];
        assert!(chain_has_multi_input(&earlier_id, "checks", Some("checks")));
        assert_eq!(chain_halo(&earlier_id, "checks", Some("checks")), None);
    }
}
