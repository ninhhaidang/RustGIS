//! A cloud-optimised GeoTIFF as a raster layer's pixels, read in place: the same raster a file
//! gives, its symbology, statistics and tools alike, without downloading it.
//!
//! A layer holds an [`overview`]: every band of the finest overview that fits a budget, which its
//! statistics, histograms and tools read, as a file too large to hold whole is opened from an
//! overview. Drawn zoomed in past it, the part in view is read at the level the view needs as a
//! [`window`], a level's tiles at a time, from the tiles kept or fetched by range; the map draws
//! again as they land.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use rustgis_data::raster::{ColorHint, Raster};
use web_time::Instant;

use super::{AT_ONCE, BUDGET, Bands, Info, RETRY, TileState, get_tile, split, tiles, with_info};

/// The most samples (every band) of the overview a layer holds.
pub const OVERVIEW_SAMPLES: usize = if cfg!(target_arch = "wasm32") { 1 << 20 } else { 2 << 20 };
/// The most chunks read for it.
const OVERVIEW_CHUNKS: usize = 512;
/// The most chunks of the coarsest level, held when no level fits [`OVERVIEW_SAMPLES`] (a file
/// with few or no overviews); its samples are bounded by half the tiles kept.
const FALLBACK_CHUNKS: usize = 4096;
/// The most samples of one band of a view's window (a large screen's worth, and more).
pub const WINDOW_SAMPLES: usize = 16 << 20;

/// The level a layer holds as its overview: the finest whose every band fits [`OVERVIEW_SAMPLES`]
/// in at most [`OVERVIEW_CHUNKS`] chunks, else the coarsest when it fits half the tiles kept in at
/// most [`FALLBACK_CHUNKS`]; `None` when not even that does (a large image without overviews).
pub fn overview_level(info: &Info) -> Option<usize> {
    overview_choice(info).ok()
}

/// Why no image can be held within the overview limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverviewRefusal {
    NoImage,
    NoOverviews,
    IncompleteScan,
    CoarsestTooLarge { width: u32, height: u32, bands: usize },
}

pub fn overview_choice(info: &Info) -> Result<usize, OverviewRefusal> {
    let layout = &info.layout;
    let bands = layout.bands.max(1);
    let planes = if layout.planar { bands } else { 1 };
    // Samples decoded, whole tiles (an edge tile's padding too), and chunks read.
    let size = |l: &rustgis_data::raster::cog::Level| {
        let tile = (l.tile_width as usize).saturating_mul(l.tile_height as usize);
        let samples = (l.tiles() as usize).saturating_mul(tile).saturating_mul(bands);
        (samples, (l.tiles() as usize).saturating_mul(planes))
    };
    layout
        .levels
        .iter()
        .position(|l| {
            let (samples, chunks) = size(l);
            samples <= OVERVIEW_SAMPLES && chunks <= OVERVIEW_CHUNKS
        })
        .or_else(|| {
            let last = layout.levels.len().checked_sub(1)?;
            let (samples, chunks) = size(layout.levels.get(last)?);
            (samples <= BUDGET / 2 && chunks <= FALLBACK_CHUNKS).then_some(last)
        })
        .ok_or_else(|| match layout.levels.last() {
            None => OverviewRefusal::NoImage,
            Some(_) if !layout.scan_complete => OverviewRefusal::IncompleteScan,
            Some(_) if layout.levels.len() == 1 && !layout.discarded_overviews => OverviewRefusal::NoOverviews,
            Some(l) => OverviewRefusal::CoarsestTooLarge { width: l.width, height: l.height, bands },
        })
}

/// Chooses a level for the native uncached hold. The existing small-level choices also
/// work for a local read. Larger coarsest overviews use the loader's separate output budget,
/// since their decoded tiles will never occupy the drawing cache.
#[cfg(not(target_arch = "wasm32"))]
pub fn local_overview_choice(info: &Info) -> Result<usize, OverviewRefusal> {
    if !info.layout.scan_complete {
        return Err(OverviewRefusal::IncompleteScan);
    }
    overview_choice(info).or_else(|reason| {
        let levels = &info.layout.levels;
        let index = levels.len().saturating_sub(1);
        let planes = if info.layout.planar { info.layout.bands.max(1) } else { 1 };
        levels
            .get(index)
            .filter(|level| index > 0 && (level.tiles() as usize).saturating_mul(planes) <= FALLBACK_CHUNKS)
            .map(|_| index)
            .ok_or(reason)
    })
}

/// Reads a file's overview (see [`overview_level`]) as a raster, every band, then calls `done`.
/// The raster says it is an overview of the full image when it is one.
pub fn overview(url: &str, done: Box<dyn FnOnce(Result<Raster, String>) + Send>) {
    let file = split(url).0.to_string();
    // The read's Cancel (a layer's overview read installs one as it starts it), looked at before
    // each batch of tiles: the header may land later, on another thread.
    #[cfg(not(target_arch = "wasm32"))]
    let probe = rustgis_data::progress::current();
    #[cfg(target_arch = "wasm32")]
    let probe: Option<Arc<dyn rustgis_data::progress::Probe>> = None;
    #[cfg(not(target_arch = "wasm32"))]
    if super::is_local_file(&file) {
        return local_overview(file, done);
    }
    let f = file.clone();
    with_info(
        &file,
        Box::new(move |r| match r {
            Ok(info) => read_overview(info, f, probe, done),
            Err(e) => done(Err(e)),
        }),
    );
}

#[cfg(not(target_arch = "wasm32"))]
fn local_overview(path: String, done: Box<dyn FnOnce(Result<Raster, String>) + Send>) {
    spawn_local_overview(
        path,
        |path| {
            super::area::info_blocking(path).and_then(|info| super::drawn(info, false)).and_then(|info| local_overview_blocking(path, info))
        },
        done,
    );
}

/// Reads a complete local overview asynchronously from the header Add Data admitted.
/// `settle` handles any fallback on that same worker, before reporting completion.
#[cfg(not(target_arch = "wasm32"))]
pub fn local_overview_for_header<T: Send + 'static>(
    path: String,
    info: Arc<Info>,
    settle: impl FnOnce(Result<Raster, String>) -> Result<T, String> + Send + 'static,
    done: Box<dyn FnOnce(Result<T, String>) + Send>,
) {
    spawn_local_overview(path, |path| settle(local_overview_blocking(path, info)), done);
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn_local_overview<T: Send + 'static>(
    path: String,
    read: impl FnOnce(&str) -> Result<T, String> + Send + 'static,
    done: Box<dyn FnOnce(Result<T, String>) + Send>,
) {
    use rustgis_data::progress;
    let ceiling = crate::cache::ceiling_for(&path);
    if let Err(error) = super::local_read_allowed(&path, ceiling) {
        done(Err(error));
        return;
    }
    let still = crate::cache::current_still();
    let probe = progress::current();
    // The file is read under the open guard of the run that asked, as its header is (#4005).
    let guard = rustgis_data::open_guard::current();
    let done = Arc::new(Mutex::new(Some(done)));
    let worker = done.clone();
    let started = std::thread::Builder::new().name("TIFF overview".into()).spawn(move || {
        rustgis_data::open_guard::with_guard(guard, || {
            crate::cache::with_optional_still(still, || {
                let _probe = progress::install(probe);
                let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let answer = read(&path);
                    crate::cache::check_still(&crate::cache::current_still()).and(answer)
                }))
                .unwrap_or_else(|_| Err(format!("{path}: reading the TIFF overview panicked")));
                if let Some(done) = worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    done(answer);
                }
            })
        });
    });
    if let Err(error) = started
        && let Some(done) = done.lock().unwrap_or_else(|e| e.into_inner()).take()
    {
        crate::cache::caller_callback(done)(Err(format!("could not start reading the TIFF overview: {error}")));
    }
}

/// [`overview`], waited for (natively; at most two minutes).
#[cfg(not(target_arch = "wasm32"))]
pub fn overview_blocking(url: &str) -> Result<Raster, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    overview(url, Box::new(move |r| tx.send(r).unwrap_or_default()));
    rx.recv_timeout(rustgis_data::raster::IN_PLACE_WAIT).map_err(|_| format!("{}: no answer in two minutes", split(url).0))?
}

/// A header-only drawing grid: one transparent cell per band spanning the full image.
/// Its bands carry the source's metadata and a provisional display range.
pub fn display_grid(path: &str, info: &Info, scaled: bool) -> Result<Raster, String> {
    let layout = &info.layout;
    let full = layout.levels.first().ok_or("the GeoTIFF has no image")?;
    let mut transform = layout.transform;
    transform.pixel_width *= f64::from(full.width);
    transform.pixel_height *= f64::from(full.height);
    let mut raster = Raster::unmeasured(
        file_name(path),
        1,
        1,
        vec![vec![f32::NAN]; layout.bands],
        transform,
        layout.crs,
        layout.nodata,
        layout.color.clone(),
        layout.data_type,
    )
    .map_err(|e| e.to_string())?;
    raster.overview = Some((full.width, full.height));
    rustgis_data::raster::cog::describe_overview(&mut raster, path, layout, 0, Vec::new());
    // What scaling applied, said as `physical_units` says it of the overview: a preview whose
    // overview never lands says it from here.
    if scaled {
        let (applied, _) = raster.to_physical_counted();
        raster.lost.extend(applied.into_iter().map(rustgis_data::loss::Note::plain));
    }
    let range = match layout.sample_bits {
        Some(bits @ (1 | 2 | 4)) => (0.0, f32::from((1u16 << bits) - 1)),
        _ => super::type_range(layout, false),
    };
    #[cfg(not(target_arch = "wasm32"))]
    let sidecar = info.revision.get().and_then(|revision| revision.pam.parsed());
    #[cfg(target_arch = "wasm32")]
    let sidecar: Option<Arc<rustgis_data::raster::pam::Pam>> = None;
    for (i, band) in raster.bands.iter_mut().enumerate() {
        let stored = sidecar
            .as_deref()
            .and_then(|p| p.band(i + 1))
            .and_then(|b| b.stats)
            .or_else(|| layout.described.as_ref().and_then(|p| p.band(i + 1)).and_then(|b| b.stats));
        let (mut min, mut max) = stored.map_or((f64::from(range.0), f64::from(range.1)), |s| (s.min, s.max));
        if let Some(scale) = raster.applied_scales.get(i).copied().flatten() {
            min = min * scale.scale + scale.offset;
            max = max * scale.scale + scale.offset;
        }
        band.stats.min = min.min(max);
        band.stats.max = min.max(max);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(revision) = info.revision.get() {
        let file = std::path::Path::new(path);
        rustgis_data::provenance::path(file);
        revision.pam.record_inputs(file);
        raster.set_source_revision(revision.file.clone());
        raster.set_pam_snapshot(revision.pam.clone());
    }
    Ok(raster)
}

/// Reads the overview from the exact local header that passed admission. Looking it up a
/// second time could use a replacement file whose layout has not passed that check.
#[cfg(not(target_arch = "wasm32"))]
pub fn local_overview_blocking(path: &str, info: Arc<Info>) -> Result<Raster, String> {
    super::local_read_allowed(path, crate::cache::ceiling_for(path))?;
    crate::cache::check_still(&crate::cache::current_still())?;
    rustgis_data::progress::check().map_err(|error| error.to_string())?;
    let revision = info.revision.get().ok_or("the local TIFF header has no verified file revision")?;
    if !revision.current(path) {
        super::retire_local(path, &info);
        return Err(format!("{path}: {}", super::LOCAL_CHANGED));
    }
    let level = local_overview_choice(&info).map_err(|reason| format!("{path}: {}", overview_error(&info, reason)))?;
    let path_on_disk = std::path::Path::new(path);
    let hold = rustgis_data::raster::cog::hold_local_level(path_on_disk, &revision.file, &info.header, &info.layout, level);
    rustgis_data::progress::check().map_err(|error| error.to_string())?;
    if hold.is_err() && !revision.current(path) {
        super::retire_local(path, &info);
        return Err(format!("{path}: {}", super::LOCAL_CHANGED));
    }
    let hold = hold.map_err(|error| format!("{path}: {error}"))?;
    let mut raster =
        hold.into_raster(&file_name(path), path, &info.layout, level, revision.file.clone()).map_err(|error| format!("{path}: {error}"))?;
    rustgis_data::progress::check().map_err(|error| error.to_string())?;
    if !revision.current(path) {
        super::retire_local(path, &info);
        return Err(format!("{path}: {}", super::LOCAL_CHANGED));
    }
    revision.pam.record_inputs(path_on_disk);
    raster.set_pam_snapshot(revision.pam.clone());
    crate::cache::check_still(&crate::cache::current_still())?;
    info.remote.check().map_err(|error| format!("{path}: {error}"))?;
    Ok(raster)
}

fn overview_error(info: &Info, reason: OverviewRefusal) -> String {
    match reason {
        OverviewRefusal::NoImage => "the GeoTIFF has no image".to_string(),
        OverviewRefusal::NoOverviews => {
            "the GeoTIFF has no overviews and the full image is too large to hold. Add smaller overviews to read it in place".to_string()
        }
        OverviewRefusal::IncompleteScan => {
            info.layout.scan_stop_reason().unwrap_or("the TIFF image directory scan ended before a usable overview was found").to_string()
        }
        OverviewRefusal::CoarsestTooLarge { width, height, bands } => format!(
            "the smallest usable image ({width} × {height}, {bands} bands) exceeds the in-place overview limit. Use a smaller area or a coarser overview"
        ),
    }
}

/// Reads the level a layer holds ([`overview_level`]), every band, its tiles asked for together,
/// as a raster with what the header says of it. The shared cache verifies remote ranges.
fn read_overview(
    info: Arc<Info>,
    url: String,
    probe: Option<Arc<dyn rustgis_data::progress::Probe>>,
    done: Box<dyn FnOnce(Result<Raster, String>) + Send>,
) {
    let level = match overview_choice(&info) {
        Ok(level) => level,
        Err(reason) => {
            done(Err(format!("{url}: {}", overview_error(&info, reason))));
            return;
        }
    };
    let Some(l) = info.layout.levels.get(level) else {
        done(Err(format!("{url}: no such overview")));
        return;
    };
    let bands: Vec<usize> = (0..info.layout.bands.max(1)).collect();
    let planes = if info.layout.planar { bands.len() } else { 1 };
    let Some(n) = l.tiles().checked_mul(u32::try_from(planes).unwrap_or(u32::MAX)) else {
        done(Err(format!("{url}: too many tiles")));
        return;
    };
    let (w, h) = (l.width, l.height);
    let i = info.clone();
    let stop = probe.map(|probe| -> super::Stop { Arc::new(move || probe.cancelled()) });
    super::fetch_all_until(
        info,
        url.clone(),
        level,
        (0..n).collect(),
        stop,
        Box::new(move |r| {
            done(r.and_then(|got| {
                let (data, _) = assemble(&i, level, (0, w), (0, h), &bands, |c| got.get(c as usize).cloned());
                let l = i.layout.levels.get(level).ok_or("no such overview")?;
                let mut r = Raster::new(
                    file_name(&url),
                    w,
                    h,
                    data,
                    i.layout.transform_of(l),
                    i.layout.crs,
                    i.layout.nodata,
                    i.layout.color.clone(),
                    i.layout.data_type,
                )
                .map_err(|e| format!("{url}: {e}"))?;
                // The values `f32` rounded as the overview's tiles were decoded, by band, as the
                // whole-file reader counts them for the overview it reads: said when the layer is
                // added.
                // Only a tile's pixels inside the image count: an edge tile's padding isn't held.
                let (tw, th, across) = (l.tile_width.max(1), l.tile_height.max(1), l.across().max(1));
                let rounded: Vec<u64> = bands
                    .iter()
                    .map(|&b| {
                        let mut n = 0u64;
                        for tile in 0..l.tiles() {
                            let Some((c, at)) = i.layout.chunk(l, tile, b) else { continue };
                            let Some(t) = got.get(c as usize).filter(|t| t.may_round(at)) else { continue };
                            let (x0, y0) = ((tile % across).saturating_mul(tw), (tile / across).saturating_mul(th));
                            let (cols, rows) = (tw.min(w.saturating_sub(x0)), th.min(h.saturating_sub(y0)));
                            for y in 0..rows {
                                for x in 0..cols {
                                    n += u64::from(t.rounded_at(at, (y * tw + x) as usize));
                                }
                            }
                        }
                        n
                    })
                    .collect();
                rustgis_data::raster::cog::describe_overview(&mut r, &url, &i.layout, level, rounded);
                Ok(r)
            }))
        }),
    );
}

/// A file's name, from its address (without its query).
fn file_name(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url).trim_end_matches('/');
    path.rsplit(['/', '\\']).next().filter(|n| !n.is_empty()).unwrap_or("raster").to_string()
}

/// The chunks a window of a level needs, of the bands given (each band of a tile its own chunk
/// when they are stored apart, else one chunk a tile).
fn chunks_of(info: &Info, level: usize, cols: (u32, u32), rows: (u32, u32), bands: &[usize]) -> HashSet<u32> {
    let mut chunks = HashSet::new();
    let Some(l) = info.layout.levels.get(level) else { return chunks };
    let (tw, th) = (l.tile_width.max(1), l.tile_height.max(1));
    for ty in rows.0 / th..rows.1.min(l.height).div_ceil(th) {
        for tx in cols.0 / tw..cols.1.min(l.width).div_ceil(tw) {
            // A level too large for `u32` to count its tiles (a hostile header) has none past it.
            let Some(tile) = ty.checked_mul(l.across()).and_then(|t| t.checked_add(tx)) else { continue };
            for &b in bands {
                if let Some((c, _)) = info.layout.chunk(l, tile, b) {
                    chunks.insert(c);
                }
            }
        }
    }
    chunks
}

/// Whether a window of a level (see [`window`]) fits the tiles kept: at most half of them, so the
/// tiles of the level before stay while its own arrive. One that doesn't is read from a coarser
/// level.
pub fn fits(url: &str, level: usize, cols: (u32, u32), rows: (u32, u32), bands: &[usize]) -> bool {
    let Ok(Some(info)) = super::info(split(url).0) else {
        return true;
    };
    fits_with_info(&info, url, level, cols, rows, bands)
}

/// Tests the view against the same header used to choose its level and read its tiles.
pub fn fits_with_info(info: &Info, url: &str, level: usize, cols: (u32, u32), rows: (u32, u32), bands: &[usize]) -> bool {
    fits_ranges_with_info(info, url, level, &[cols], rows, bands)
}

/// Tests all the pieces of one view against one cache budget. A view that wraps at the seam
/// supplies two column ranges; a tile column touched by both is charged once.
pub fn fits_ranges_with_info(info: &Info, url: &str, level: usize, cols: &[(u32, u32)], rows: (u32, u32), bands: &[usize]) -> bool {
    let Some(l) = info.layout.levels.get(level) else {
        return false;
    };
    let (first, second) = match cols {
        [first] => (*first, (0, 0)),
        [first, second] => (*first, *second),
        _ => return false,
    };
    let len = |(lo, hi): (u32, u32)| hi.saturating_sub(lo) as usize;
    let width = len(first).max(len(second));
    if width.saturating_mul(len(rows)) > WINDOW_SAMPLES {
        return false;
    }
    // Count the in-bounds columns and rows before allocating any keys.
    let axis = |(lo, hi): (u32, u32), size: u32, step: u32| {
        let hi = hi.min(size);
        let step = step.max(1);
        if lo < hi { (lo / step, hi.div_ceil(step)) } else { (0, 0) }
    };
    let first = axis(first, l.width, l.tile_width);
    let second = axis(second, l.width, l.tile_width);
    let shared = len((first.0.max(second.0), first.1.min(second.1)));
    let columns = (len(first) - shared).saturating_add(len(second));
    let rows = len(axis(rows, l.height, l.tile_height));
    // A chunky tile supplies all bands; a planar tile supplies one distinct band.
    let planes = if info.layout.planar { bands.iter().collect::<HashSet<_>>().len() } else { usize::from(!bands.is_empty()) };
    let n = columns.saturating_mul(rows).saturating_mul(planes);
    let decoded = info.estimated_decoded_tile_bytes(l);
    n.saturating_mul(super::cache_entry_bytes(split(url).0, decoded)) <= super::tile_budget() / 2
}

/// The part of a level in view, as [`window`] has it now.
#[derive(Debug, Default)]
pub struct Window {
    /// Its pixels (NaN where a tile hasn't arrived); `None` before the file's header has.
    pub raster: Option<Raster>,
    /// Tiles (or the header) are still on their way: the map draws again as they land.
    pub pending: bool,
    /// Tiles in it couldn't be read lately (other levels stand in for them, and they are asked
    /// for again when their wait is over).
    pub failed: bool,
    /// The scale and offset of each band read, in the order asked for, as the header the window
    /// was read with gives them ([`rustgis_data::raster::cog::layout_scalings`]): `None` for a band
    /// without one. A reader putting its values in physical units scales by these, so a file
    /// rewritten since its layer was read is drawn as it now says.
    pub scalings: Vec<Option<rustgis_data::raster::pam::Scaling>>,
}

/// Tiles whose read failed lately, and until when they aren't asked for again ([`RETRY`] after, or
/// as long as their server asked to be left), so a map drawn again and again doesn't ask for them
/// each time. A cooldown belongs to its header, so neither an earlier failure nor a late old
/// completion suppresses tiles of a replacement. The map is drawn again when the wait ends.
type FailedKey = (String, usize, u32, u64);
pub(super) fn failed() -> &'static Mutex<HashMap<FailedKey, Instant>> {
    static F: OnceLock<Mutex<HashMap<FailedKey, Instant>>> = OnceLock::new();
    F.get_or_init(Mutex::default)
}

/// The most failed tiles remembered.
const MAX_FAILED: usize = 4096;

/// What a tile's arrival leaves: the map draws again. One that failed is remembered until its
/// wait is over (a minute, or what its server's `Retry-After` said), the map asked to draw again
/// then; a dropped or retired read is no resource failure (see [`crate::cache::keep_failure`]):
/// not remembered, it is asked for again when it is drawn next, and the tiles that
/// pushed it out draw the map as they land.
fn tile_landed(key: FailedKey, r: &Result<Bands, String>) {
    match r {
        Err(e)
            if e == super::REACH_CHANGED
                || super::revision_changed(e)
                || !crate::cache::keep_failure(e, &crate::cache::current_still()) =>
        {
            return;
        }
        Err(e) => {
            let until = Instant::now() + crate::cache::retry_wait(e, RETRY);
            remember_failed(&mut failed().lock().unwrap_or_else(|e| e.into_inner()), key, until);
            crate::cache::notify_at(until);
        }
        Ok(_) => {}
    }
    crate::cache::notify();
}

/// How many tiles of level `level` of a file have been asked for and not forgotten (kept, or on
/// their way): for tests of how a window asks for them.
#[doc(hidden)]
pub fn asked(file: &str, level: usize) -> usize {
    let t = tiles().lock().unwrap_or_else(|e| e.into_inner());
    t.map.iter().filter(|((u, l, _), s)| u == file && *l == level && matches!(s, TileState::Ready(..) | TileState::Loading(..))).count()
}

/// The ready chunks protected for this file, for renderer tests.
#[cfg(feature = "testing")]
#[doc(hidden)]
pub fn protected(file: &str, level: usize) -> HashSet<u32> {
    let t = tiles().lock().unwrap_or_else(|e| e.into_inner());
    t.map
        .iter()
        .filter_map(|(key, state)| match state {
            TileState::Ready(_, _, _, _, header) if key.0 == file && key.1 == level && t.is_visible(key, *header) => Some(key.2),
            _ => None,
        })
        .collect()
}

/// Forgets the failed tiles of `file` (`None`: of every file), so they are asked for at once: a
/// login or a connection changed (see [`crate::cache::forget`] and [`crate::cache::clear`]).
pub(super) fn forget_failed(file: Option<&str>) {
    forget_failed_in(&mut failed().lock().unwrap_or_else(|e| e.into_inner()), file);
}

/// Forgets the failed tiles of every file `of` picks.
pub(super) fn forget_failed_where(of: impl Fn(&str) -> bool) {
    failed().lock().unwrap_or_else(|e| e.into_inner()).retain(|(u, ..), _| !of(u));
}

fn forget_failed_in(f: &mut HashMap<FailedKey, Instant>, file: Option<&str>) {
    match file {
        None => f.clear(),
        Some(file) => f.retain(|(u, ..), _| u != file),
    }
}

/// Remembers a failed tile until `until`. With [`MAX_FAILED`] already, those whose wait is over go
/// first; failing that, the one whose wait ends soonest (asked for again a little early, once)
/// makes room, rather than the new one, which would be asked for again at each draw, whatever its
/// server asked for.
fn remember_failed(f: &mut HashMap<FailedKey, Instant>, key: FailedKey, until: Instant) {
    if f.len() >= MAX_FAILED && !f.contains_key(&key) {
        let now = Instant::now();
        f.retain(|_, at| now < *at);
        if f.len() >= MAX_FAILED
            && let Some(soonest) = f.iter().min_by_key(|(_, at)| **at).map(|(k, _)| k.clone())
        {
            f.remove(&soonest);
        }
    }
    f.insert(key, until);
}

/// The columns `cols` and rows `rows` (half-open, in the level's pixels) of level `level` of a
/// file, bands `bands` (0-based, in that order, as the raster's bands), coloured as `color` says:
/// from the tiles kept, without waiting. Those missing are fetched (each once at a time, and
/// [`AT_ONCE`] of them at a time: the rest as the map draws again); the tile cache's generation
/// goes up as each lands, so the map is drawn again.
pub fn window(url: &str, level: usize, cols: (u32, u32), rows: (u32, u32), bands: &[usize], color: ColorHint) -> Result<Window, String> {
    let file = split(url).0;
    let Some(info) = super::info(file)? else { return Ok(Window { raster: None, pending: true, failed: false, scalings: Vec::new() }) };
    window_with_info(&info, file, level, cols, rows, bands, color)
}

/// Gives the screen's local tiles priority over unrelated reads. A view that wraps at
/// the longitude seam supplies both column ranges together.
/// Retiring a remote header invalidates its rendered tiles, but its decoded tiles age
/// out of this cache. Keep remote tiles evictable so a retired version cannot retain priority.
pub fn protect_window(info: &Info, url: &str, level: usize, cols: &[(u32, u32)], rows: (u32, u32), bands: &[usize]) {
    let file = split(url).0;
    if !info.uses_stored_tiles()
        || crate::cache::check_still(&crate::cache::current_still()).is_err()
        || !info.reach.within(crate::cache::ceiling_for(file))
        || crate::logins::check(file).is_err()
        || !fits_ranges_with_info(info, file, level, cols, rows, bands)
    {
        return;
    }
    let chunks = cols
        .iter()
        .map(|&cols| chunks_of(info, level, cols, rows, bands))
        .reduce(|mut first, second| {
            first.extend(second);
            first
        })
        .unwrap_or_default();
    let mut t = tiles().lock().unwrap_or_else(|e| e.into_inner());
    // Retirement invalidates the header before taking this lock to drop its tiles.
    if info.remote.check().is_ok() {
        t.show(file, super::Visible { header: info.id, level, chunks });
    }
}

/// Assembles a window from the verified header that supplied the view's geometry.
pub fn window_with_info(
    info: &Arc<Info>,
    url: &str,
    level: usize,
    cols: (u32, u32),
    rows: (u32, u32),
    bands: &[usize],
    color: ColorHint,
) -> Result<Window, String> {
    window_for_display(info, url, level, cols, rows, bands, color, None)
}

/// A screen preview only needs a buffer when something is ready to draw. It can sample a
/// tile at a smaller size when several of its pixels fit inside one screen pixel.
#[expect(clippy::too_many_arguments, reason = "the drawing window plus its sampling stride and shared request budget")]
pub fn preview_window(
    info: &Arc<Info>,
    url: &str,
    level: usize,
    cols: (u32, u32),
    rows: (u32, u32),
    bands: &[usize],
    color: ColorHint,
    stride: u32,
    requests: &mut usize,
) -> Result<Window, String> {
    window_for_display(info, url, level, cols, rows, bands, color, Some((stride.max(1), requests)))
}

/// The number of new chunks that a screen preview can queue per frame, shared by all its windows.
pub const PREVIEW_REQUESTS: usize = AT_ONCE;

#[expect(clippy::too_many_arguments, reason = "the drawing window plus its optional preview settings")]
fn window_for_display(
    info: &Arc<Info>,
    url: &str,
    level: usize,
    cols: (u32, u32),
    rows: (u32, u32),
    bands: &[usize],
    color: ColorHint,
    preview: Option<(u32, &mut usize)>,
) -> Result<Window, String> {
    let file = split(url).0;
    let still = crate::cache::current_still();
    crate::cache::check_still(&still)?;
    crate::logins::check(file).map_err(str::to_string)?;
    if !info.reach.within(crate::cache::ceiling_for(file)) {
        return Err(super::REACH_CHANGED.into());
    }
    info.remote.check()?;
    let l = info.layout.levels.get(level).ok_or("no such overview")?;
    let (c0, c1) = (cols.0.min(l.width), cols.1.min(l.width));
    let (r0, r1) = (rows.0.min(l.height), rows.1.min(l.height));
    if c0 >= c1 || r0 >= r1 || bands.is_empty() {
        return Ok(Window::default());
    }
    if let Some(b) = bands.iter().find(|b| **b >= info.layout.bands.max(1)) {
        return Err(format!("the GeoTIFF has {} bands, not {}", info.layout.bands, b.saturating_add(1)));
    }
    if !fits_with_info(info, file, level, (c0, c1), (r0, r1), bands) {
        return Err("the view is too large a part of the GeoTIFF to read at once".into());
    }
    // The chunks the window needs: those kept (marked as used, so they stay), and the others
    // asked for.
    let chunks = chunks_of(info, level, (c0, c1), (r0, r1), bands);
    let mut kept: HashMap<u32, Bands> = HashMap::new();
    let mut ask = Vec::new();
    {
        let mut t = tiles().lock().unwrap_or_else(|e| e.into_inner());
        // Recheck retirement under the cache lock before using the header's tiles.
        info.remote.check()?;
        for &c in &chunks {
            let key = (file.to_string(), level, c);
            match t.used(&key, info.reach, info.id) {
                Some(b) => {
                    kept.insert(c, b);
                }
                None if matches!(t.map.get(&key), Some(super::TileState::Loading(..))) => {}
                None => ask.push(c),
            }
        }
    }
    let waiting: bool;
    {
        let mut f = failed().lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        f.retain(|_, until| now < *until);
        // Those failed lately wait; the map draws again when the first may be asked for.
        let mut next: Option<Instant> = None;
        ask.retain(|c| match f.get(&(file.to_string(), level, *c, info.id)) {
            Some(until) => {
                next = Some(next.map_or(*until, |n| n.min(*until)));
                false
            }
            None => true,
        });
        if let Some(at) = next {
            crate::cache::notify_at(at);
        }
        waiting = next.is_some();
    }
    // Asked for `AT_ONCE` at a time (half the fetch queue, as a joint read asks): a view of small
    // tiles needing more would push its own first requests out of the queue, to ask for them all
    // again at the next draw. The rest are asked for as the map draws again (a tile landing draws
    // it), and are on their way till then.
    let is_preview = preview.is_some();
    let mut window_requests = AT_ONCE;
    let (stride, requests) = preview.unwrap_or((1, &mut window_requests));
    let asked = ask.len().min(*requests);
    *requests -= asked;
    for c in ask.into_iter().take(asked) {
        let key = (file.to_string(), level, c, info.id);
        get_tile(info.clone(), file.to_string(), level, c, Box::new(move |r| tile_landed(key, &r)));
        // A tile the file leaves out (a sparse file's) is kept at once: not waited for.
        if let Some(b) = tiles().lock().unwrap_or_else(|e| e.into_inner()).used(&(file.to_string(), level, c), info.reach, info.id) {
            kept.insert(c, b);
        }
    }
    // The tiles still missing are on their way (asked for, or to be asked for at the next draw;
    // the map draws again as they land) or failed lately (not waited for: the map would wait for
    // them for nothing; asked for again when their wait is over).
    let missing: Vec<u32> = chunks.iter().copied().filter(|c| !kept.contains_key(c)).collect();
    let (pending, waiting) = {
        let f = failed().lock().unwrap_or_else(|e| e.into_inner());
        let failed_now = |c: &u32| f.contains_key(&(file.to_string(), level, *c, info.id));
        (missing.iter().any(|c| !failed_now(c)), waiting || missing.iter().any(failed_now))
    };
    if is_preview && kept.is_empty() {
        return Ok(Window { pending, failed: waiting, ..Window::default() });
    }
    let size = [c1 - c0, r1 - r0];
    let [width, height] = size.map(|n| n.div_ceil(stride));
    let data = if stride > 1 {
        sample_preview(info, l, [c0, r0], size, [width, height], bands, &kept)
    } else {
        let (mut data, gaps) = assemble(info, level, (c0, c1), (r0, r1), bands, |c| kept.get(&c).cloned());
        // Until they arrive, its missing tiles show the levels kept (the one zoomed from), not holes.
        if !gaps.is_empty() {
            // The tiles kept, looked up one at a time: the cache isn't held while the gaps fill.
            let kept =
                |o: usize, c: u32| tiles().lock().unwrap_or_else(|e| e.into_inner()).used(&(file.to_string(), o, c), info.reach, info.id);
            stand_in(info, level, (c0, c1), (r0, r1), bands, &mut data, &gaps, kept);
        }
        data
    };
    let t = info.layout.transform_of(l);
    let transform = rustgis_data::raster::GeoTransform {
        origin_x: t.origin_x + f64::from(c0) * t.pixel_width,
        origin_y: t.origin_y + f64::from(r0) * t.pixel_height,
        pixel_width: t.pixel_width * (f64::from(c1 - c0) / f64::from(width)),
        pixel_height: t.pixel_height * (f64::from(r1 - r0) / f64::from(height)),
    };
    let mut raster = Raster::unmeasured(
        file_name(file),
        width,
        height,
        data,
        transform,
        info.layout.crs,
        info.layout.nodata,
        color,
        info.layout.data_type,
    )
    .map_err(|e| e.to_string())?;
    raster.white_is_zero = info.layout.white_is_zero;
    raster.sample_bits = info.layout.sample_bits;
    info.remote.check()?;
    crate::cache::check_still(&still)?;
    let all = rustgis_data::raster::cog::layout_scalings(&info.layout);
    let scalings = bands.iter().map(|b| all.get(*b).copied().flatten()).collect();
    Ok(Window { raster: Some(raster), pending, failed: waiting, scalings })
}

/// Sample cell centres across the same ground footprint as the input window.
fn sample_preview(
    info: &Info,
    level: &rustgis_data::raster::cog::Level,
    [c0, r0]: [u32; 2],
    [cols, rows]: [u32; 2],
    [width, height]: [u32; 2],
    bands: &[usize],
    kept: &HashMap<u32, Bands>,
) -> Vec<Vec<f32>> {
    let sample = |i, src, dst| ((f64::from(i) + 0.5) * f64::from(src) / f64::from(dst)) as u32;
    let (tw, th) = (level.tile_width.max(1), level.tile_height.max(1));
    bands
        .iter()
        .map(|&band| {
            (0..height)
                .flat_map(|y| {
                    let row = r0 + sample(y, rows, height);
                    (0..width).map(move |x| {
                        let col = c0 + sample(x, cols, width);
                        let value = (row / th)
                            .checked_mul(level.across())
                            .and_then(|t| t.checked_add(col / tw))
                            .and_then(|tile| info.layout.chunk(level, tile, band))
                            .and_then(|(chunk, at)| kept.get(&chunk)?.value(at, ((row % th) * tw + col % tw) as usize));
                        value.unwrap_or(f32::NAN)
                    })
                })
                .collect()
        })
        .collect()
}

/// A part of a window a chunk not kept leaves empty: the band (its place among those read), and
/// its columns and rows (half-open, in the level's pixels).
struct Gap {
    k: usize,
    cols: (u32, u32),
    rows: (u32, u32),
}

/// Fills the `gaps` of a window of `level` from the other levels' tiles kept, the nearest first
/// (the finer, then the coarser, then further): the level zoomed from stands in for the one zoomed
/// to until its tiles arrive. Only the gaps are filled: a tile's own no-data pixels stay empty.
/// `kept` gives a level's chunk when it is kept (marking it used); nothing is fetched.
fn stand_in(
    info: &Info,
    level: usize,
    cols: (u32, u32),
    rows: (u32, u32),
    bands: &[usize],
    data: &mut [Vec<f32>],
    gaps: &[Gap],
    mut kept: impl FnMut(usize, u32) -> Option<Bands>,
) {
    let levels = &info.layout.levels;
    let Some(l) = levels.get(level) else { return };
    let ww = (cols.1 - cols.0) as usize;
    // The gaps a level kept hasn't filled yet: walked a row at a time, nothing kept per pixel.
    let mut open: Vec<&Gap> = gaps.iter().collect();
    // The other levels, nearest first.
    let others: Vec<usize> =
        (1..levels.len()).flat_map(|d| [level.checked_sub(d), Some(level + d)]).flatten().filter(|o| *o < levels.len()).collect();
    for o in others {
        let Some(ol) = levels.get(o) else { continue };
        let (sx, sy) = (f64::from(ol.width) / f64::from(l.width.max(1)), f64::from(ol.height) / f64::from(l.height.max(1)));
        let (tw, th) = (ol.tile_width.max(1), ol.tile_height.max(1));
        // The chunks of that level found so far (none: not kept).
        let mut found: HashMap<u32, Option<Bands>> = HashMap::new();
        open.retain(|g| {
            let (Some(&b), Some(dst)) = (bands.get(g.k), data.get_mut(g.k)) else { return false };
            // The level's pixel under each column's centre, and the runs of columns in one of its
            // tiles: a tile not kept is passed over a run at a time, not a pixel at a time (#2761).
            let across = |x: u32| (((f64::from(x) + 0.5) * sx) as u32).min(ol.width.saturating_sub(1));
            let columns: Vec<u32> = (g.cols.0..g.cols.1).map(across).collect();
            let runs: Vec<(u32, &[u32], usize)> = columns
                .chunk_by(|a, b| a / tw == b / tw)
                .scan((g.cols.0 - cols.0) as usize, |at, run| {
                    let from = *at;
                    *at += run.len();
                    Some((run.first().map_or(0, |x| x / tw), run, from))
                })
                .collect();
            // Whether a pixel still empty found that level's tile not kept.
            let mut short = false;
            for y in g.rows.0..g.rows.1 {
                let oy = (((f64::from(y) + 0.5) * sy) as u32).min(ol.height.saturating_sub(1));
                let row = (y - rows.0) as usize * ww;
                for (tx, run, from) in &runs {
                    let Some(out) = dst.get_mut(row + from..row + from + run.len()) else { continue };
                    // Filled already: that level isn't asked for these pixels.
                    if !out.iter().any(|v| v.is_nan()) {
                        continue;
                    }
                    let Some((c, at)) = info.layout.chunk(ol, (oy / th) * ol.across() + tx, b) else {
                        short = true;
                        continue;
                    };
                    let chunk = found.entry(c).or_insert_with(|| kept(o, c));
                    let Some(chunk) = chunk else {
                        short = true;
                        continue;
                    };
                    for (v, ox) in out.iter_mut().zip(*run).filter(|(v, _)| v.is_nan()) {
                        match chunk.value(at, ((oy % th) * tw + ox % tw) as usize) {
                            // That level's value, no data included: it is what the image has there.
                            Some(s) => *v = s,
                            None => short = true,
                        }
                    }
                }
            }
            short
        });
        if open.is_empty() {
            return;
        }
    }
}

/// The pixels of columns `cols` and rows `rows` (half-open) of a level, bands `bands` in that
/// order, each row by row, from the chunks `chunk` gives (NaN where it gives none), and the gaps
/// the chunks it doesn't give leave.
fn assemble(
    info: &Info,
    level: usize,
    cols: (u32, u32),
    rows: (u32, u32),
    bands: &[usize],
    chunk: impl Fn(u32) -> Option<Bands>,
) -> (Vec<Vec<f32>>, Vec<Gap>) {
    let (ww, wh) = ((cols.1 - cols.0) as usize, (rows.1 - rows.0) as usize);
    let mut out = vec![vec![f32::NAN; ww * wh]; bands.len()];
    let mut gaps = Vec::new();
    let Some(l) = info.layout.levels.get(level) else { return (out, gaps) };
    let (tw, th) = (l.tile_width.max(1), l.tile_height.max(1));
    for ty in rows.0 / th..rows.1.div_ceil(th) {
        for tx in cols.0 / tw..cols.1.div_ceil(tw) {
            // A level too large for `u32` to count its tiles (a hostile header) has none past it:
            // left empty, as a tile the header has no chunk for is.
            let Some(tile) = ty.checked_mul(l.across()).and_then(|t| t.checked_add(tx)) else { continue };
            // The tile's part of the window, in the level's pixels.
            // The tile's end saturates: a width near `u32::MAX` (the header bounds the tiles,
            // not the width) stays a tile, not a wrapped, empty one.
            let (x0, x1) = ((tx * tw).max(cols.0), tx.saturating_add(1).saturating_mul(tw).min(cols.1));
            let (y0, y1) = ((ty * th).max(rows.0), ty.saturating_add(1).saturating_mul(th).min(rows.1));
            for (k, &b) in bands.iter().enumerate() {
                let Some((c, at)) = info.layout.chunk(l, tile, b) else { continue };
                let Some(data) = chunk(c) else {
                    gaps.push(Gap { k, cols: (x0, x1), rows: (y0, y1) });
                    continue;
                };
                let Some(dst) = out.get_mut(k) else { continue };
                for y in y0..y1 {
                    let src = ((y - ty * th) * tw + (x0 - tx * tw)) as usize;
                    let to = (y - rows.0) as usize * ww + (x0 - cols.0) as usize;
                    let n = (x1 - x0) as usize;
                    if let Some(d) = dst.get_mut(to..to + n) {
                        data.copy_values(at, src, d);
                    }
                }
            }
        }
    }
    (out, gaps)
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::super::Tiles;
    use rustgis_data::raster::cog::{Example, Level, Parse, Sparse, example_with, layout};

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn remote_window_accounts_for_long_signed_tile_keys() {
        const CHILD: &str = "RUSTGIS_TEST_REMOTE_CACHE_BUDGET";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "cog::raster::tests::remote_window_accounts_for_long_signed_tile_keys"])
                .env(CHILD, "1")
                .env(rustgis_data::memory::OVERRIDE, (384 << 20).to_string())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success(), "{stdout}{}", String::from_utf8_lossy(&output.stderr));
            assert!(stdout.contains("1 passed"), "{stdout}");
            return;
        }
        assert_eq!(super::super::tile_budget(), 96 << 20);
        // The budget uses the 36,864 entries of this grid. Rejected windows need no TIFF pixels.
        let mut info = info_of(rustgis_data::raster::cog::example(32, 16));
        info.layout.levels[0].width = 3072;
        info.layout.levels[0].height = 3072;
        let info = Arc::new(info);
        let prefix = "https://signed.example/data.tif?token=";
        let file = format!("{prefix}{}", "x".repeat(1600 - prefix.len()));
        assert!(fits_with_info(&info, &file, 0, (0, 1024), (0, 1024), &[0]));
        assert!(!fits_with_info(&info, &file, 0, (0, 3072), (0, 3072), &[0]), "the URL keys alone exceed the cache");
        let rejected = window_with_info(&info, &file, 0, (0, 3072), (0, 3072), &[0], ColorHint::Gray);
        assert!(rejected.is_err_and(|e| e.contains("too large")));
        assert_eq!(asked(&file, 0), 0, "an oversized window must be refused before requesting any tiles");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_seam_window_protects_only_a_fitting_union_of_chunks() {
        const CHILD: &str = "RUSTGIS_TEST_SEAM_CACHE_BUDGET";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "cog::raster::tests::a_seam_window_protects_only_a_fitting_union_of_chunks"])
                .env(CHILD, "1")
                .env(rustgis_data::memory::OVERRIDE, (384 << 20).to_string())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success(), "{stdout}{}", String::from_utf8_lossy(&output.stderr));
            assert!(stdout.contains("1 passed"), "{stdout}");
            return;
        }
        let path = std::env::temp_dir().join(format!("rustgis-cog-visible-seam-{}.tif", std::process::id()));
        let file = example_with(&Example { size: 64, tile: 32, bands: 16, wide: true, global: Some(0.), ..Example::default() });
        std::fs::write(&path, &file).unwrap();
        let mut info = info_of(file);
        info.revision
            .set(super::super::LocalRevision {
                file: rustgis_data::raster::FileRevision::of(&path).unwrap(),
                pam: rustgis_data::raster::pam::Snapshot::capture(&path).unwrap(),
            })
            .unwrap();
        let level = &mut info.layout.levels[0];
        (level.width, level.height, level.tile_width, level.tile_height) = (1024, 1024, 512, 512);
        let url = path.to_str().unwrap();
        let rows = (480, 544);
        assert!(fits_with_info(&info, url, 0, (0, 32), rows, &[0]));
        assert!(fits_with_info(&info, url, 0, (992, 1024), rows, &[0]));
        protect_window(&info, url, 0, &[(0, 32), (992, 1024)], rows, &[0]);
        assert!(!tiles().lock().unwrap().visible.contains_key(url), "the combined seam window is too large to protect");
        // Two ranges touching the same tile column must count that column only once.
        protect_window(&info, url, 0, &[(0, 32), (480, 512)], rows, &[0]);
        let shown = &tiles().lock().unwrap().visible[url].0.chunks;
        assert_eq!(shown, &[0, 2].into_iter().collect());
        std::fs::remove_file(path).unwrap();
    }

    /// A file's info, as reading its header gives it.
    fn info_of(file: Vec<u8>) -> Info {
        let Ok(Parse::Done(layout)) = layout(&Sparse::default().with(0, file)) else { panic!("not a COG") };
        let transformer = layout.crs.transformer().unwrap();
        Info {
            id: super::super::next_header(),
            remote: Arc::default(),
            layout: *layout,
            header: Sparse::default(),
            reach: crate::address::Reach::Local,
            transformer,
            bounds: [0.0; 4],
            merc: [0.0; 4],
            min_zoom: 0,
            max_zoom: 0,
            stretch: Mutex::default(),
            stretching: Mutex::default(),
            stretch_failed: Mutex::default(),
            alpha: None,
            #[cfg(not(target_arch = "wasm32"))]
            revision: std::sync::OnceLock::new(),
            #[cfg(not(target_arch = "wasm32"))]
            kept_for_local_layer: Default::default(),
        }
    }

    /// The overview held is the finest small one; without one, the coarsest if it fits half the
    /// tiles kept; else none, rather than reading a large image whole.
    #[test]
    fn the_overview_held_is_bounded() {
        let mut info = info_of(example_with(&Example { size: 4096, tile: 256, ..Example::default() }));
        // 4096, 2048, 1024 … a side: 1024 a side is a million values.
        assert_eq!(overview_level(&info).and_then(|l| info.layout.levels.get(l)).map(|l| l.width), Some(1024));
        let first = info.layout.levels[0].clone();
        let level = |side: u32| Level { width: side, height: side, ..first.clone() };
        // Only the full image, 4096 a side (16 million values in 256 tiles): held.
        info.layout.levels = vec![level(4096)];
        assert_eq!(overview_level(&info), Some(0));
        // One 20 000 a side (400 million values in 6241 tiles): none.
        info.layout.levels = vec![level(20_000)];
        assert_eq!(overview_choice(&info), Err(OverviewRefusal::NoOverviews));
        info.layout.lost.push(rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::AssumedCrs, "assumed WGS 84"));
        assert_eq!(overview_choice(&info), Err(OverviewRefusal::NoOverviews));
        info.layout.discarded_overviews = true;
        assert_eq!(overview_choice(&info), Err(OverviewRefusal::CoarsestTooLarge { width: 20_000, height: 20_000, bands: 1 }));
        info.layout.discarded_overviews = false;
        info.layout.levels = vec![level(40_000), level(20_000)];
        assert_eq!(overview_choice(&info), Err(OverviewRefusal::CoarsestTooLarge { width: 20_000, height: 20_000, bands: 1 }));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_pam_native_hold_can_choose_a_coarsest_level_larger_than_the_tile_cache_budget() {
        let mut info = info_of(example_with(&Example { size: 32, tile: 16, ..Example::default() }));
        let levels = &mut info.layout.levels;
        levels[0].width = 125_274;
        levels[0].height = 118_107;
        levels[0].tile_width = 512;
        levels[0].tile_height = 512;
        levels[1].width = 3_915;
        levels[1].height = 3_691;
        levels[1].tile_width = 512;
        levels[1].tile_height = 512;
        info.layout.bands = 4;
        assert!(matches!(overview_choice(&info), Err(OverviewRefusal::CoarsestTooLarge { .. })));
        assert_eq!(local_overview_choice(&info), Ok(1));
        info.layout.scan_complete = false;
        assert_eq!(local_overview_choice(&info), Err(OverviewRefusal::IncompleteScan));
    }

    #[test]
    fn no_usable_overview_reports_where_the_scan_stopped() {
        let mut info = info_of(example_with(&Example { size: 64, tile: 16, ..Example::default() }));
        let first = info.layout.levels[0].clone();
        info.layout.levels = (0..32).map(|i| Level { width: 20_064 - i, height: 20_064 - i, ..first.clone() }).collect();
        info.layout.scan_complete = false;
        assert_eq!(overview_level(&info), None);
        const STOPPED: &str = "the scan for overviews stopped at 32 levels: later images aren't read";
        info.layout.lost.push(rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedOverLimit, STOPPED));
        let (tx, rx) = std::sync::mpsc::channel();
        read_overview(Arc::new(info), "scan-limited.tif".to_string(), None, Box::new(move |r| tx.send(r).unwrap()));
        let error = rx.try_recv().unwrap().unwrap_err();
        assert!(error.contains(STOPPED), "{error}");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn local_overview_reports_a_panicking_read_to_its_caller() {
        use rustgis_data::progress::{Probe, install};
        let _turn = crate::cache::turn();
        struct PanicOnRead;
        impl Probe for PanicOnRead {
            fn cancelled(&self) -> bool {
                panic!("test overview worker panic")
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }

        let path = std::env::temp_dir().join(format!("rustgis-cog-overview-panic-{}.tif", std::process::id()));
        std::fs::write(&path, rustgis_data::raster::cog::example(16, 16)).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let probe = install(Some(Arc::new(PanicOnRead)));
        overview(path.to_str().unwrap(), Box::new(move |answer| tx.send(answer).unwrap()));
        drop(probe);
        // test-wait: allow the background read to report its terminal result.
        let answer = rx.recv_timeout(std::time::Duration::from_secs(10));
        super::super::forget_local_file(path.to_str().unwrap());
        std::fs::remove_file(&path).unwrap();
        assert!(answer.unwrap().unwrap_err().contains("reading the TIFF overview panicked"));
    }

    /// A project file may ask a window for any band number (its layer's renderer): the one past
    /// the last `usize` is refused by number, not overflowed.
    #[test]
    fn a_window_of_the_band_past_the_last_usize_is_refused() {
        let _turn = crate::cache::turn();
        let file = "test://past-last-band.tif";
        let info = info_of(example_with(&Example { size: 64, tile: 16, ..Example::default() }));
        super::super::infos()
            .lock()
            .unwrap()
            .insert(file.to_string(), super::super::State::Ready(Arc::new(info), crate::cache::ceiling_for(file)));
        let e = window(file, 0, (0, 16), (0, 16), &[usize::MAX], ColorHint::Gray).unwrap_err();
        assert_eq!(e, format!("the GeoTIFF has 1 bands, not {}", usize::MAX));
    }

    /// A gap takes each pixel from the nearest level kept, whichever of its tiles are, as looking
    /// each pixel up by itself does: across tile edges, in sizes that don't halve evenly (#2761).
    #[test]
    fn stand_ins_take_each_pixel_from_the_nearest_level_kept() {
        let mut info = info_of(example_with(&Example { size: 64, tile: 16, ..Example::default() }));
        let first = info.layout.levels[0].clone();
        let level = |w: u32, h: u32, t: u32| Level { width: w, height: h, tile_width: t, tile_height: t, ..first.clone() };
        info.layout.levels = vec![level(157, 121, 16), level(79, 61, 16), level(40, 31, 8), level(20, 16, 8)];
        // A tile's value says its level, its number and its pixel.
        let value = |o: usize, c: u32, i: u32| (o as u32 * 1_000_000 + c * 1_000 + i) as f32;
        let tile = |o: usize, c: u32| {
            let n = info.layout.levels[o].tile_width.pow(2);
            Bands::new(vec![(0..n).map(|i| value(o, c, i)).collect::<Vec<f32>>()].into())
        };
        for (level, cols, rows) in [(1, (3, 71), (5, 58)), (0, (40, 157), (33, 121)), (2, (0, 40), (1, 31))] {
            for seed in 0..40u32 {
                let has = |o: usize, c: u32| o != level && (c * 31 + o as u32 * 17 + seed * 13) % 5 < seed % 5;
                let kept = |o: usize, c: u32| has(o, c).then(|| tile(o, c));
                let (mut data, gaps) = assemble(&info, level, cols, rows, &[0], |_| None);
                stand_in(&info, level, cols, rows, &[0], &mut data, &gaps, kept);
                let l = &info.layout.levels;
                for (i, got) in data[0].iter().enumerate() {
                    let w = (cols.1 - cols.0) as usize;
                    let (x, y) = (cols.0 + (i % w) as u32, rows.0 + (i / w) as u32);
                    let mut want = f32::NAN;
                    for o in (1..4).flat_map(|d| [level.checked_sub(d), Some(level + d)]).flatten().filter(|o| *o < 4) {
                        let at = |v: u32, from: u32, to: u32| (((f64::from(v) + 0.5) * f64::from(to) / f64::from(from)) as u32).min(to - 1);
                        let (ox, oy, t) = (at(x, l[level].width, l[o].width), at(y, l[level].height, l[o].height), l[o].tile_width);
                        let c = oy / t * l[o].across() + ox / t;
                        if want.is_nan() && has(o, c) {
                            want = value(o, c, oy % t * t + ox % t);
                        }
                    }
                    assert_eq!(got.to_bits(), want.to_bits(), "level {level}, seed {seed}, pixel {x}, {y}");
                }
            }
        }
    }

    /// A window's missing tiles are filled from the level kept, but not its own no-data pixels.
    #[test]
    fn stand_ins_fill_only_the_tiles_missing() {
        let _turn = crate::cache::turn();
        let info = info_of(example_with(&Example { size: 64, tile: 16, ..Example::default() }));
        let file = "test://stand-in.tif";
        // Level 1 (32 a side) kept: its tile 0 is level 0's pixels 0 to 32, all 7.
        let mut t = Tiles::default();
        let _ = t.keep((file.to_string(), 1, 0), Arc::new(vec![vec![7.0; 16 * 16]].into()), crate::address::Reach::Local, info.id);
        // Level 0's tile 0 here, one pixel of it no data; tile 1, right of it, not yet.
        let mut own = vec![3.0; 16 * 16];
        own[16 + 1] = f32::NAN;
        let own: Bands = Arc::new(vec![own].into());
        let (cols, rows) = ((0, 32), (0, 16));
        let (mut data, gaps) = assemble(&info, 0, cols, rows, &[0], |c| (c == 0).then(|| own.clone()));
        assert_eq!(gaps.len(), 1);
        stand_in(&info, 0, cols, rows, &[0], &mut data, &gaps, |o, c| t.used(&(file.to_string(), o, c), info.reach, info.id));
        let at = |x: usize, y: usize| data[0][y * 32 + x];
        assert_eq!((at(0, 0), at(20, 5), at(31, 15)), (3.0, 7.0, 7.0), "tile 1 from level 1");
        assert!(at(1, 1).is_nan(), "tile 0's no-data pixel stays empty");
    }

    /// A full memory of failed tiles makes room for a new one: the one whose wait ends soonest
    /// goes, so every tile failing waits its turn.
    #[test]
    fn failed_tiles_make_room_for_the_newest() {
        let mut f = HashMap::new();
        let now = Instant::now();
        let key = |i: u32| ("https://x.org/a.tif".to_string(), 0usize, i, 0);
        for i in 0..MAX_FAILED as u32 {
            remember_failed(&mut f, key(i), now + std::time::Duration::from_secs(60 + u64::from(i)));
        }
        remember_failed(&mut f, key(u32::MAX), now + std::time::Duration::from_secs(30));
        assert_eq!(f.len(), MAX_FAILED);
        assert!(f.contains_key(&key(u32::MAX)) && !f.contains_key(&key(0)), "the soonest gone, the newest kept");
        // One already remembered is waited for again, nothing else goes.
        remember_failed(&mut f, key(5), now + std::time::Duration::from_secs(90));
        assert!(f.contains_key(&key(1)) && f.len() == MAX_FAILED);
    }

    /// A tile the fetch queue dropped (the view moved on) is no failure: not remembered, so it is
    /// asked for again when it is drawn next; one its server refused is, until its wait is over.
    #[test]
    fn a_dropped_tile_isnt_remembered_as_failed() {
        let _turn = crate::cache::turn();
        let _alarm = crate::cache::alarm_turn();
        let key = |c: u32| ("test://dropped.tif".to_string(), 0usize, c, 0);
        tile_landed(key(1), &Err(crate::cache::DROPPED.to_string()));
        assert!(!failed().lock().unwrap().contains_key(&key(1)));
        tile_landed(key(2), &Err("HTTP 503".to_string()));
        assert!(failed().lock().unwrap().contains_key(&key(2)));
        tile_landed(key(3), &Ok(Arc::new(vec![vec![0.0f32]].into())));
        assert!(!failed().lock().unwrap().contains_key(&key(3)));
        crate::cache::with_still(Arc::new(|| false), || tile_landed(key(4), &Err("HTTP 503".into())));
        assert!(!failed().lock().unwrap().contains_key(&key(4)), "a retired window read must not delay a live caller");
        tile_landed(key(4), &Err("HTTP 503".into()));
        assert!(failed().lock().unwrap().contains_key(&key(4)), "a live server failure still waits before retrying");
        tile_landed(key(5), &Err(super::super::REACH_CHANGED.into()));
        assert!(!failed().lock().unwrap().contains_key(&key(5)), "a policy change retries without a resource cooldown");
    }

    #[test]
    fn a_replaced_header_is_not_a_tile_failure() {
        let _turn = crate::cache::turn();
        let _alarm = crate::cache::alarm_turn();
        let key = ("https://retired-window.example/a.tif".into(), 0, 0, 0);
        tile_landed(key.clone(), &Err(super::super::REMOTE_CHANGED.into()));
        assert!(!failed().lock().unwrap().contains_key(&key), "a replacement's tile must retry immediately");
    }

    /// Failed tiles are forgotten with their file (a login or a connection changed: asked for at
    /// once), and all of them when the cache is cleared.
    #[test]
    fn failed_tiles_are_forgotten_with_their_file() {
        let until = Instant::now() + std::time::Duration::from_secs(60);
        let a = ("test://forgotten-a.tif".to_string(), 0usize, 1u32, 0);
        let b = ("test://forgotten-b.tif".to_string(), 0usize, 1u32, 0);
        let mut f = HashMap::new();
        remember_failed(&mut f, a.clone(), until);
        remember_failed(&mut f, b.clone(), until);
        forget_failed_in(&mut f, Some("test://forgotten-a.tif"));
        assert!(!f.contains_key(&a) && f.contains_key(&b));
        forget_failed_in(&mut f, None);
        assert!(f.is_empty());
    }

    /// A level as wide as `u32` allows (a hostile header): its last tile's end doesn't wrap, so
    /// the window is assembled, its missing tiles gaps. As tall too, its far tiles are more than
    /// `u32` counts: a window there is assembled all the same (empty), and asks for no chunk.
    #[test]
    fn a_window_at_the_far_edge_of_a_huge_level_doesnt_overflow() {
        let mut info = info_of(example_with(&Example { size: 64, tile: 16, ..Example::default() }));
        info.layout.levels[0].width = u32::MAX;
        let (data, gaps) = assemble(&info, 0, (u32::MAX - 15, u32::MAX), (0, 16), &[0], |_| None);
        assert_eq!((data.len(), data[0].len()), (1, 16 * 15));
        assert!(gaps.iter().all(|g| g.cols.0 <= g.cols.1 && g.rows.0 <= g.rows.1));
        info.layout.levels[0].height = u32::MAX;
        let far = ((u32::MAX - 15, u32::MAX), (u32::MAX - 15, u32::MAX));
        let (data, gaps) = assemble(&info, 0, far.0, far.1, &[0], |_| None);
        assert_eq!((data.len(), data[0].len()), (1, 15 * 15));
        assert!(data[0].iter().all(|v| v.is_nan()) && gaps.is_empty());
        assert!(chunks_of(&info, 0, far.0, far.1, &[0]).is_empty());
    }

    #[test]
    fn names_from_addresses() {
        assert_eq!(file_name("https://x.org/a/scene.tif?sig=1"), "scene.tif");
        assert_eq!(file_name("https://api.maxar.com/analytics/v1/raster/ortho/geotiff?function=f"), "geotiff");
        assert_eq!(file_name("https://x.org/"), "x.org");
    }

    /// A small view straddles two full-resolution tiles of a much larger file. Count bytes at
    /// the fetcher so repeated transfers count even if the cache keeps just one copy.
    #[test]
    fn a_cog_window_fetches_only_the_header_and_visible_tiles() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let _turn = crate::cache::turn();
        let url = "https://cog-window-budget.invalid/scene.tif";
        // Signed samples repeat every 100 pixels, so adjacent 256-pixel tiles differ.
        let file = example_with(&Example { size: 1024, tile: 256, int8: true, ..Example::default() });
        let total = file.len();
        let sent = Arc::new(AtomicUsize::new(0));
        let count = sent.clone();
        crate::cache::set_fetcher(move |address, done| {
            let (base, range) = crate::cache::split_range(&address);
            assert_eq!(base, url);
            let part = match range {
                Some((a, b)) => &file[a as usize..((b + 1) as usize).min(file.len())],
                None => file.as_slice(),
            };
            count.fetch_add(part.len(), Ordering::Relaxed);
            done(Ok(part.to_vec()));
        });

        let view = || window(url, 0, (255, 257), (32, 34), &[0], ColorHint::Gray).unwrap();
        // The first draw starts the header read. The fixture answers each fetch immediately.
        let _ = view();
        let result = view();
        super::super::forget_file(url);

        assert!(!result.pending && !result.failed);
        let raster = result.raster.expect("a raster window");
        assert_eq!((raster.width, raster.height), (2, 2));
        assert_eq!(&raster.bands[0].data[..], &[37.0, 38.0, 38.0, 39.0]);
        // A 64 KiB initial header read plus two uncompressed 256 × 256 byte tiles.
        let budget = 192 * 1024;
        let fetched = sent.load(Ordering::Relaxed);
        assert!(fetched <= budget, "fetched {fetched} of {total} bytes for a 2 × 2 view (budget {budget})");
    }

    #[test]
    fn a_window_reloads_ready_tiles_rejected_by_a_template_restriction() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let _turn = crate::cache::turn();
        let file = example_with(&Example { size: 32, tile: 16, ..Example::default() });
        let mut info = info_of(file.clone());
        info.reach = crate::address::Reach::Public;
        let url = "https://cog-window-reload.example/a.tif";
        let key = (url.to_string(), 0, 0);
        super::super::tiles().lock().unwrap().keep(key, Arc::new(vec![vec![99.0; 256]].into()), crate::address::Reach::Local, info.id);
        crate::cache::restrict_to_public("https://cog-window-reload.example/{s}.tif");
        super::super::infos()
            .lock()
            .unwrap()
            .insert(url.to_string(), super::super::State::Ready(Arc::new(info), crate::address::Reach::Public));
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        crate::cache::set_fetcher(move |address, done| {
            count.fetch_add(1, Ordering::Relaxed);
            let (a, b) = crate::cache::split_range(&address).1.unwrap();
            done(Ok(file[a as usize..((b + 1) as usize).min(file.len())].to_vec()));
        });
        let _ = window(url, 0, (0, 16), (0, 16), &[0], ColorHint::Gray).unwrap();
        assert!(asked.load(Ordering::Relaxed) > 0, "a rejected ready tile is queued for replacement");
        let result = window(url, 0, (0, 16), (0, 16), &[0], ColorHint::Gray).unwrap();
        assert!(!result.pending && result.raster.is_some());
        super::super::forget_file(url);
    }
}
