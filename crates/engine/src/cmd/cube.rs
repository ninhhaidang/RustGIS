//! Data cubes (opengeos/RustGIS#579): rasters on one grid at a series of dates, whatever they come
//! from, and the trend of each cell over them.
//!
//! A [`TimeCube`] gives its dates and the slice at each one. The sources:
//! - a Zarr variable with a time dimension (#554), read a slice at a time;
//! - a stack of raster layers, each a date (from the `dates` given, or found in the layer's name
//!   or file), those on another grid than the first's resampled onto it as they are read;
//! - a raster layer of several bands, each a date (from `dates`, or the bands' names: the
//!   descriptions GDAL writes in the file or its `.aux.xml`).
//!
//! `cube.trend` reads the slices into one block, cell by date, and works out each cell's trend
//! with [`rustgis_analysis::trend`]: Sen's slope and the modified Mann–Kendall test.
//! `cube.reduce` folds the slices into running totals as they are read: a statistic over time,
//! for the whole period or a year (or a month of the year) at a time.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use rustgis_analysis::rasterops;
use rustgis_analysis::trend::{self, Test};
use rustgis_data::raster::{self, Raster};
use serde_json::{Value, json};

use super::ps;
use crate::{CmdResult, CommandSpec as C, Session};

pub fn commands() -> Vec<C> {
    vec![C::new("cube.trend", "Trend Analysis", "Analyze › Workflows", trend_cmd).inputs(cube_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network).with(crate::policy::Effect::Files)).params(
        r#"{"cube"?: an entry of cube.catalog (its STAC API, collection, band, cell size and cloud cap, or its Zarr store and variable) | "layers"?: [raster layers, a date each; one on another grid is resampled (nearest) onto the first's] | "layer"?: a Zarr layer (or "path" | "url", "variable", "index", "crs" as for zarr.reduce) or a raster of several bands, a date each (default: the active layer) | "collection": a STAC collection (read in place over an area, in pieces when large; with url, asset, bbox, maxCloud, cellSize and resampling below, and "start", "end"; in the web app the call answers {"pending": true, "summary": n} and the layers are added once read, with progress and Cancel in the status bar; there, items whose files need signed addresses are refused and a public bucket's region is the one its address names, never probed), "url"?: the collection's STAC API (as for stac.addCube), "asset"?: the collection's band, such as NDVI ("assets", several bands, is cube.reduce's: a trend refuses it), "mask"?: a collection's quality band (as for cube.reduce), "bbox"?: [w, s, e, n] | "view" (the collection's area), "maxCloud"?: a collection's cloud cover cap, "cellSize"?: a collection's cell size in the files' units (the overview level nearest it is read; a GeoTIFF in strips without one near it takes it with "resampling": "average"), "resampling"?: "nearest" (default: that overview's pixels as stored) | "average" (each cell the mean of the full images' pixels in it, which reads them), "band"?: 1-based (a stack's band), "dates"?: [dates] (a stack's or the bands' dates, in their order; default: read from the layers' names or files, or the bands' names), "start"?, "end"?: dates (a whole number from 1000 to 9999 is a year; an end given as a year or a month takes all of it), "months"?: [1–12] (one season across years), "test"?: "hamedRao" (default) | "yueWang" | "seasonal" | "original", "seasons"?: parts of a year for the seasonal test (default 12), "alpha"?: 0.05 (above 0, below 0.5), "minValid"?: dates a cell needs (default: half of them, at least 4; the seasonal test also needs 4 in seasons of two or more), "per"?: "year" (default) | "decade", "name"?: text, "ran"?: (internal: a trend the app has worked out), "anonymous"?: bool (read without any saved login, S3 connection or implicit credentials)} → four raster layers: Sen's slope, the test's Z and p-value, and the slope where p < alpha"#,
    )
    .read_ahead(TRENDING, true, trend_ahead)
    .opens(open_login),
    C::new("cube.reduce", "Summarise a Data Cube over Time", "Analyze › Workflows", reduce_cmd).inputs(cube_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network).with(crate::policy::Effect::Files)).params(
        r#"{"cube"?: an entry of cube.catalog (as for cube.trend) | "layers"?: [raster layers, a date each; one on another grid is resampled (nearest) onto the first's] | "layer"?: a Zarr layer or a raster of several bands, a date each (default: the active layer) | "path"?: a Zarr store's folder | "url"?: a Zarr store's address, or a STAC collection's API (as for stac.addCube) | "collection": a STAC collection (read in place over an area, in pieces when large; with url, asset, bbox, maxCloud, cellSize and resampling below, and "start", "end"; in the web app the call answers {"pending": true, "summary": n} and the layers are added once read, with progress and Cancel in the status bar; there, items whose files need signed addresses are refused and a public bucket's region is the one its address names, never probed), "variable"?, "index"?, "crs"?: a Zarr variable's (as for zarr.reduce), "asset"?: the collection's band, such as NDVI, "assets"?: [2–16 of the collection's bands, such as ["B04", "B03", "B02"]] (instead of asset, for mean, median, first or firstDate: one layer a group with a band for each, drawn as RGB when three (firstDate: one band, the date all of them were taken at); a cell goes in at a date only with a value in every band, and median takes each cell's bands from one date, the one whose bands' sum is the middle (the lower of two); items without all of them are left out), "mask"?: {"asset": the items' quality band, such as SCL, Fmask, qa_pixel or CMASK, and one of "keep": [classes] | "drop": [classes] | "bits": {"set"?: [bits on], "unset"?: [bits off]} (bits 0–63)} (a collection's: a cell is taken at a date only where the same item's quality band lets it through, read onto the band's grid by nearest neighbour; items without it are left out), "bbox"?: [w, s, e, n] | "view" (the collection's area), "maxCloud"?: a collection's cloud cover cap, "cellSize"?: a collection's cell size in the files' units (the overview level nearest it is read; a GeoTIFF in strips without one near it takes it with "resampling": "average"), "resampling"?: "nearest" (default) | "average" (as for cube.trend), "band"?: 1-based (a stack's band), "dates"?: [dates] (a stack's or the bands' dates, in their order; default: read from the layers' names or files, or the bands' names), "stat": "mean"|"median"|"min"|"max"|"sum"|"std" (the population standard deviation, n)|"count"|"countAbove"|"first" (the value at the cell's first date with one, in "order": the best pixel)|"firstDate" (the date of the value first takes, as days since 1970-01-01, its legend the dates)|"mode" or "majority" (a categorical cube's most frequent class; the least of those tied)|"modeCount" (how many dates had the mode)|"variety" (how many classes)|"changes" (how many times the class changed from one valued date to the next)|"longestRun" (the class of the longest run of dates in one class; the least of those tied)|"longestRunLength" (how many dates that run lasted)|"frequency" (a layer for each class met: its count of dates)|"countIn" (how many dates in the classes given), "order"?: first's and firstDate's order of the dates: "clear" (the default with a mask: by the share of the area the mask lets through, the clearest first) | "date" (the default without one: the earliest first) | "-date" (the latest first), "above"?: number (countAbove's threshold), "classes"?: [whole numbers 0–255, at most 256] (countIn's classes), "by"?: "all" (default: one layer) | "year" (a layer for each calendar year) | "month" (a layer for each month of the year, across years), "start"?, "end"?: dates (as for cube.trend), "months"?: [1–12] (a season across years), "minValid"?: 0–1 (a cell with a smaller share of its group's dates is left empty; default 0), "name"?: text, "ran"?: (internal: a summary the app has worked out), "anonymous"?: bool (read without any saved login, S3 connection or implicit credentials)} → raster layers of the statistic, one for each group (frequency: one for each class of each group)"#,
    )
    .read_ahead(SUMMARISING, true, reduce_ahead)
    .opens(open_login)]
}

/// The most cell values a cube is read into at once (cells × dates): 64 million, 256 MB, on the
/// desktop; 16 million, 64 MB, in the browser's smaller memory. A run also takes, on each of its
/// threads (the shared count on the desktop, by default up to 16, one in the browser), a cell's Sen
/// slopes at a time (dates² ⁄ 2: at most 16 MB at [`MAX_DATES`], so up to 256 MB more at the peak
/// on 16 threads; more threads are taken only as the threads' scratch budget holds them), freed
/// cell by cell; and its
/// four outputs, four values a cell, made once the block is dropped.
pub const MAX_VALUES: u64 = if cfg!(target_arch = "wasm32") { WEB_MAX_VALUES } else { 64_000_000 };
/// [`MAX_VALUES`] in the browser.
const WEB_MAX_VALUES: u64 = 16_000_000;
/// The most pairs of dates a trend compares in all (cells × dates² ⁄ 2), which bounds the time
/// Sen's slope takes: far fewer in the browser, which works them out on one thread. At the cap a
/// run can take minutes on the desktop, which the app runs on threads with progress and Cancel;
/// `cube.trend` worked out where it's called (a script, the assistant, an MCP client) takes
/// [`MAX_WAITED_PAIRS`], but where only a shell waits on it (`rustgis-cli run`:
/// [`Session::long_runs`](crate::Session::long_runs)) it takes this.
pub const MAX_PAIRS: u64 = if cfg!(target_arch = "wasm32") { WEB_MAX_PAIRS } else { 20_000_000_000 };
/// [`MAX_PAIRS`] in the browser.
const WEB_MAX_PAIRS: u64 = 50_000_000;
/// The most pairs a trend worked out where it's called compares (`cube.trend` without `ran`: a
/// script, the assistant, an MCP client), which waits for it with no Cancel: a tenth of the app's
/// on the desktop. The browser works every trend out where it's called, within its own lower cap.
pub const MAX_WAITED_PAIRS: u64 = if cfg!(target_arch = "wasm32") { MAX_PAIRS } else { MAX_PAIRS / 10 };
/// The most dates a cube is read at.
pub const MAX_DATES: usize = 2_000;

/// Rasters on one grid at a series of dates.
pub trait TimeCube: Send + Sync {
    /// The dates, in milliseconds since 1970, in the cube's order.
    fn dates(&self) -> &[f64];
    /// The slice at date `i`: a raster and the band holding the values, or `None` for a date
    /// with nothing written (a Zarr step never written), which has no value for any cell.
    fn slice(&self, i: usize) -> Result<Option<(Arc<Raster>, usize)>, String>;
    /// What the cube holds, for the outputs' names.
    fn label(&self) -> String;
    /// The credits of the map's layers the slices `steps` are read from, each once, which a summary
    /// of those keeps (#5081); none for a cube read from an address.
    fn credits(&self, _steps: &[usize]) -> Vec<String> {
        Vec::new()
    }
    /// The steps taken when no period is asked for (a following Zarr layer's), as a range.
    fn period(&self) -> (usize, usize) {
        (0, self.dates().len())
    }
    /// The pieces it is read in, each a band of rows of the whole grid from the top: one for a cube
    /// read whole. A cube too large for one block of [`MAX_VALUES`] (a STAC collection over a
    /// state) is worked out piece by piece, each within it.
    fn pieces(&self) -> usize {
        1
    }
    /// Date `i`'s slice, piece `piece` of it (the whole slice for a cube read whole).
    fn slice_of(&self, i: usize, piece: usize) -> Result<Option<(Arc<Raster>, usize)>, String> {
        let _ = piece;
        self.slice(i)
    }
    /// Date `i`'s piece `piece` for first and firstDate, leaving out what can't change it:
    /// `decided(c)` says whether cell `c` of the piece (row by row) already holds the value of a
    /// date ranked before this one, which this date's can't replace. A cube that can tell where a
    /// date could fill a cell before reading its values (a STAC cube, by its items' masks) doesn't
    /// read an item that could fill none, its cells left empty; the others read the whole slice.
    fn first_slice_of(
        &self,
        i: usize,
        piece: usize,
        decided: &(dyn Fn(usize) -> bool + Sync),
    ) -> Result<Option<(Arc<Raster>, usize)>, String> {
        let _ = decided;
        self.slice_of(i, piece)
    }
    /// The whole grid's columns and rows, when known before any slice is read (a STAC cube's area),
    /// so a run too long is refused before it reads.
    fn size(&self) -> Option<(usize, usize)> {
        None
    }
    /// How many dates are read at once: files read over the network wait mostly on it. Up to
    /// about twice as many slices are held at a time (one in each reader's hands, as many waiting
    /// to be placed), so a cube with more than one reader keeps its slices small: a STAC cube's are a
    /// million pixels at most, about 4 MB each.
    fn readers(&self) -> usize {
        1
    }
    /// Why the run read nothing, asked once every slice is read: a cube none of whose files met
    /// the area (a STAC cube's), so its outputs would be empty. `None` when something was read.
    fn nothing_read(&self) -> Option<String> {
        None
    }
    /// What reading its slices said (a shift a Zarr store's system doesn't apply, …), once each,
    /// asked once every slice is read: the outputs are on their grid, so it is said of them too.
    /// A stack's slices are layers, whose notices were said when they were added.
    fn lost(&self) -> Vec<rustgis_data::loss::Note> {
        Vec::new()
    }
    /// Whether its dates are masked by a quality band (a STAC collection's `"mask"`), so each
    /// has a clear share ([`TimeCube::clear_share`]).
    fn masked(&self) -> bool {
        false
    }
    /// Date `i`'s clear share of the area, 0 to 1: the part its quality band lets through.
    /// `None` for a cube with no mask. `cancel` stops it within its reads.
    fn clear_share(&self, i: usize, cancel: &AtomicBool) -> Result<Option<f64>, String> {
        let _ = (i, cancel);
        Ok(None)
    }
    /// The bands a slice holds, when several (a STAC collection's `"assets"`), from the slice's
    /// band on: empty for a cube of one band.
    fn assets(&self) -> &[String] {
        &[]
    }
    /// Its reads with callbacks, for the browser, which can't wait for a read (#3883): a STAC
    /// cube's. `None` for a cube whose slices are had at once (a stack of layers), which a run
    /// reads in turn.
    fn with_callbacks(self: Arc<Self>) -> Option<Arc<dyn CubeCallbacks>> {
        None
    }
}

/// What a run given back later is handed: its result, or why it couldn't be had.
pub type Then<T> = Box<dyn FnOnce(Result<T, String>) + Send>;

/// The Cancel of a run with callbacks ([`Stop`](super::stac::Stop)).
pub use super::stac::Stop;

/// A cube's reads with callbacks ([`TimeCube::with_callbacks`], #3883): those of
/// [`TimeCube::slice_of`], [`TimeCube::first_slice_of`] and [`TimeCube::clear_share`], each
/// answered later. Once `stop` is set, nothing more is asked for and the read ends as "cancelled".
pub trait CubeCallbacks: Send + Sync {
    /// Date `i`'s piece `piece`, leaving out the cells `decided` says (first's), when given.
    fn read_slice(
        self: Arc<Self>,
        i: usize,
        piece: usize,
        decided: Option<Box<dyn Fn(usize) -> bool + Send + Sync>>,
        stop: Arc<Stop>,
        done: Then<Option<(Arc<Raster>, usize)>>,
    );
    /// Date `i`'s clear share of the area.
    fn clear_share(self: Arc<Self>, i: usize, stop: Arc<Stop>, done: Then<Option<f64>>);
}

/// Reads `count` things one after another with callbacks (#3883): `read(k, then)` asks for the
/// `k`th, and once it answers `place(k, got)` takes it, then the next is asked for. A read answered
/// at once is taken in place, without nesting. `done` gets the first error, or "cancelled" once
/// `stop` is set (nothing more is asked for then).
fn each_with_callbacks<T: Send + 'static>(
    count: usize,
    stop: Arc<Stop>,
    read: Box<dyn FnMut(usize, Then<T>) + Send>,
    place: Box<dyn FnMut(usize, T) -> Result<(), String> + Send>,
    done: Then<()>,
) {
    let each = Arc::new(std::sync::Mutex::new(Each {
        k: 0,
        count,
        read: Some(read),
        place,
        got: None,
        waiting: false,
        driving: true,
        done: Some(done),
    }));
    drive_each(&each, &stop);
}

/// A run's `pieces` pieces read with callbacks one after another (#3883): `piece(p, fold, then)`
/// reads piece `p` into `fold` and gives it back. Taken by [`each_with_callbacks`], so a piece
/// whose reads all answer at once (none of its files meets the area, or they are cached) doesn't
/// start the next from within its own end, however many pieces there are. `done` gets the fold
/// once every piece is read.
fn pieces_with_callbacks<F: Send + 'static>(
    pieces: usize,
    fold: F,
    stop: Arc<Stop>,
    mut piece: Box<dyn FnMut(usize, F, Then<F>) + Send>,
    done: Then<F>,
) {
    let held = Arc::new(std::sync::Mutex::new(Some(fold)));
    let take = |h: &std::sync::Mutex<Option<F>>| h.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
    let lent = held.clone();
    each_with_callbacks(
        pieces,
        stop,
        Box::new(move |p, then: Then<()>| {
            let Some(fold) = take(&lent) else { return then(Err("the run ended".into())) };
            let back = lent.clone();
            piece(
                p,
                fold,
                Box::new(move |r| {
                    then(r.map(|fold| {
                        *back.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(fold);
                    }))
                }),
            );
        }),
        Box::new(|_, ()| Ok(())),
        Box::new(move |r| done(r.and_then(|()| take(&held).ok_or_else(|| "the run ended".to_string())))),
    );
}

/// [`each_with_callbacks`] under way.
struct Each<T> {
    /// The read under way, or the next.
    k: usize,
    count: usize,
    /// Let go while a read is asked for, so the lock isn't held across it.
    read: Option<Box<dyn FnMut(usize, Then<T>) + Send>>,
    place: Box<dyn FnMut(usize, T) -> Result<(), String> + Send>,
    /// The read under way's answer, once it has come.
    got: Option<Result<T, String>>,
    waiting: bool,
    /// Someone is taking the steps: an answer that comes then only leaves itself for them.
    driving: bool,
    done: Option<Then<()>>,
}

/// Takes [`Each`]'s steps until a read is under way or it ends.
fn drive_each<T: Send + 'static>(each: &Arc<std::sync::Mutex<Each<T>>>, stop: &Arc<Stop>) {
    let lock = || each.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let end = |mut st: std::sync::MutexGuard<'_, Each<T>>, r: Result<(), String>| {
        let done = st.done.take();
        drop(st);
        if let Some(done) = done {
            done(r);
        }
    };
    loop {
        let mut st = lock();
        if let Some(got) = st.got.take() {
            st.waiting = false;
            let k = st.k;
            let placed = got.and_then(|t| (st.place)(k, t));
            if let Err(e) = placed {
                return end(st, Err(if stop.is_stopped() { "cancelled".into() } else { e }));
            }
            st.k += 1;
        }
        if st.waiting {
            // Its answer takes the next step.
            st.driving = false;
            return;
        }
        if st.done.is_none() {
            return;
        }
        if stop.is_stopped() {
            return end(st, Err("cancelled".into()));
        }
        if st.k >= st.count {
            return end(st, Ok(()));
        }
        let k = st.k;
        st.waiting = true;
        let Some(mut read) = st.read.take() else { return end(st, Err("a read was asked for twice".into())) };
        drop(st);
        let (me, heard) = (each.clone(), stop.clone());
        read(
            k,
            Box::new(move |got| {
                let mut st = me.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                st.got = Some(got);
                let take = !st.driving;
                st.driving = true;
                drop(st);
                if take {
                    drive_each(&me, &heard);
                }
            }),
        );
        lock().read = Some(read);
    }
}

/// [`cube_from`] with callbacks (#3883): a STAC collection's cube built with its reads answered
/// later ([`stac_cube_with_callbacks`](super::stac::stac_cube_with_callbacks)), `done` given it and
/// what building it had to say, a warning or not each; any other cube is had at once.
pub fn cube_with_callbacks(
    s: &mut Session,
    p: &Value,
    needs: Needs,
    stop: Arc<Stop>,
    done: Then<(Arc<dyn TimeCube>, Vec<(String, bool)>)>,
) {
    match cube_asked(s, p, needs) {
        Ok(asked) => told(done, |said, done| asked.build(stop, said, done)),
        Err(e) => done(Err(e)),
    }
}

/// A cube asked for (#3883): what building it reads from the session, read before anything else
/// is, so it can be built later without the session. A stack's or a Zarr store's is had at once.
pub(crate) enum CubeAsked {
    Had(Arc<dyn TimeCube>),
    #[cfg(not(target_arch = "wasm32"))]
    Zarr(Box<super::zarr::CubeAsked>, Needs, Vec<String>),
    Collection(Box<super::stac::CubePlan>),
}

/// The cube `p` asks for, as [`cube_from`] reads it, a STAC collection's left to build
/// ([`CubeAsked::build`]).
pub(crate) fn cube_asked(s: &mut Session, p: &Value, needs: Needs) -> Result<CubeAsked, String> {
    date_list(p)?;
    match cube_choice(s, p)? {
        CubeChoice::Collection => {}
        #[cfg(not(target_arch = "wasm32"))]
        CubeChoice::Zarr { layer } => {
            of_collections_only(p, false, needs)?;
            return Ok(CubeAsked::Zarr(Box::new(super::zarr::cube_asked(s, p)?), needs, layer_credits(s, layer)));
        }
        _ => return Ok(CubeAsked::Had(cube_from(s, p, needs)?.into())),
    }
    many_bands(p, needs)?;
    Ok(CubeAsked::Collection(Box::new(super::stac::stac_cube_asked(s, p)?)))
}

impl CubeAsked {
    /// The cube, a collection's built with callbacks ([`cube_with_callbacks`]), what building it
    /// says put in `said` as it is said.
    pub(crate) fn build(self, stop: Arc<Stop>, said: Said, done: Then<Arc<dyn TimeCube>>) {
        match self {
            CubeAsked::Had(cube) => done(Ok(cube)),
            #[cfg(not(target_arch = "wasm32"))]
            CubeAsked::Zarr(asked, needs, credits) => done(zarr_cube(*asked, needs, credits).map(Into::into)),
            CubeAsked::Collection(plan) => {
                plan.build_with_callbacks(stop, said, Box::new(move |r| done(r.map(|cube| Arc::new(cube) as Arc<dyn TimeCube>))))
            }
        }
    }

    /// The cube, its store's metadata, or its collection's search and headers, waited for here: on
    /// a thread of its own, whose Cancel it looks at between them. What building it says is put in
    /// `said`.
    #[cfg(not(target_arch = "wasm32"))]
    fn wait(self, said: &mut Vec<(String, bool)>) -> Result<Arc<dyn TimeCube>, String> {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        match self {
            CubeAsked::Had(cube) => Ok(cube),
            CubeAsked::Zarr(asked, needs, credits) => Ok(zarr_cube(*asked, needs, credits)?.into()),
            CubeAsked::Collection(plan) => Ok(Arc::new(plan.build_waiting(&mut |text, warning| said.push((text, warning)))?)),
        }
    }
}

/// What a run with callbacks made: its outputs and how many dates it read. What building its cube
/// had to say goes to [`Planned::said`].
pub(crate) type Ran = (Vec<Raster>, usize);

/// The most bytes a run of `command` with callbacks can make its layers hold in the browser,
/// known before its cube is, at the browser's caps (whichever build asks, as tests take the
/// browser's path natively): a summary's outputs within half its [`MAX_VALUES`] (its
/// [`MAX_REDUCED`]), a trend's four within the cells its fewest dates' pairs (4 dates, 6 pairs a
/// cell) allow under its [`MAX_PAIRS`].
pub(crate) fn most_output_bytes(command: &str) -> u64 {
    if command == "cube.trend" {
        output_bytes((WEB_MAX_PAIRS / 6).saturating_mul(OUTPUTS as u64))
    } else {
        output_bytes(WEB_MAX_VALUES / 2)
    }
}

/// A run with callbacks' plan, known once its cube is built: its steps, for a progress bar, and
/// about the bytes its layers will hold (0 until then).
#[derive(Default)]
pub(crate) struct Planned {
    pub(crate) total: AtomicUsize,
    pub(crate) bytes: std::sync::atomic::AtomicU64,
    /// What must agree to the run once its bytes are known, before any slice is read: the
    /// browser's room for plugins' summaries ([`plugin_summary`](super::plugins::summary)).
    pub(crate) admit: std::sync::OnceLock<Box<dyn Fn(u64) -> Result<(), String> + Send + Sync>>,
    /// Where what building the cube said goes, as soon as it is built, apart from the run's result:
    /// said once whether the run then lands, fails, is cancelled or is let go (#4465).
    pub(crate) said: Said,
}

/// What builds of cubes run with callbacks said, a warning or not each, waiting to be said.
pub(crate) type Said = Arc<std::sync::Mutex<Vec<(String, bool)>>>;

/// `start` given a [`Said`] of its own and a `done` that gives `done` its result with what was
/// said: for those who take what a build said with its result.
fn told<T: 'static>(done: Then<(T, Vec<(String, bool)>)>, start: impl FnOnce(Said, Then<T>)) {
    let said = Said::default();
    let kept = said.clone();
    start(said, Box::new(move |r| done(r.map(|t| (t, std::mem::take(&mut *kept.lock().unwrap_or_else(|e| e.into_inner())))))));
}

impl Planned {
    /// The run's steps and the bytes its layers will hold, now its cube is built: an error when
    /// what must agree to it ([`Planned::admit`]) refuses them.
    pub(crate) fn known(&self, total: usize, bytes: u64) -> Result<(), String> {
        self.total.store(total, Ordering::Relaxed);
        self.bytes.store(bytes, Ordering::Relaxed);
        self.admit.get().map_or(Ok(()), |admit| admit(bytes))
    }
}

/// Whether `"assets"`, several bands, can be asked of a collection's cube for `needs`: a summary's,
/// not a trend's.
fn many_bands(p: &Value, needs: Needs) -> Result<(), String> {
    if p.get("assets").is_some_and(|a| !a.is_null()) && needs.ordered {
        return Err(format!("a {} is of one band: give \"asset\", not \"assets\"", needs.what));
    }
    Ok(())
}

/// `outputs` with what reading the cube's slices said ([`TimeCube::lost`]) on the first of them:
/// said once for the run, not once a layer.
fn with_lost(outputs: Result<Vec<Raster>, String>, cube: &dyn TimeCube) -> Result<Vec<Raster>, String> {
    let mut outputs = outputs?;
    if let Some(first) = outputs.first_mut() {
        first.lost = cube.lost().into();
    }
    Ok(outputs)
}

/// A stack of rasters (or a raster's bands), a date each.
pub struct Stack {
    /// Each date's raster and band.
    items: Vec<(f64, Arc<Raster>, usize)>,
    dates: Vec<f64>,
    label: String,
    /// The grid the slices are put on, for a stack of layers on more than one: the first layer's.
    /// Each slice on another is resampled onto it (nearest neighbour, as Raster Functions ›
    /// Resample does) as it is read, so only one is held at a time.
    grid: Option<Arc<Raster>>,
    /// Each slice's layer's credits, in the slices' order.
    credits: Vec<Vec<String>>,
}

impl Stack {
    /// Sorted by date.
    fn new(mut items: Vec<(f64, Arc<Raster>, usize)>, label: String) -> Stack {
        items.sort_by(|a, b| a.0.total_cmp(&b.0));
        let dates = items.iter().map(|i| i.0).collect();
        Stack { items, dates, label, grid: None, credits: Vec::new() }
    }

    /// With each slice's date and its layer's credits, put in the slices' order.
    fn credited(mut self, mut credits: Vec<(f64, Vec<String>)>) -> Stack {
        credits.sort_by(|a, b| a.0.total_cmp(&b.0));
        self.credits = credits.into_iter().map(|c| c.1).collect();
        self
    }
}

impl TimeCube for Stack {
    fn dates(&self) -> &[f64] {
        &self.dates
    }
    fn slice(&self, i: usize) -> Result<Option<(Arc<Raster>, usize)>, String> {
        let (_, r, b) = self.items.get(i).ok_or_else(|| format!("no date {i}"))?;
        match &self.grid {
            Some(g) if !one_grid(g, r) => {
                let values = rasterops::resample_to(r, *b, g)?;
                Ok(Some((Arc::new(rasterops::derive(g, &r.name, vec![values])?), 0)))
            }
            _ => Ok(Some((r.clone(), *b))),
        }
    }
    fn label(&self) -> String {
        self.label.clone()
    }
    fn credits(&self, steps: &[usize]) -> Vec<String> {
        rustgis_map::distinct_credits(steps.iter().filter_map(|&i| self.credits.get(i)).flatten().map(String::as_str))
    }
    /// The grid the slices are put on, known before any is read (or resampled).
    fn size(&self) -> Option<(usize, usize)> {
        let g = self.grid.as_ref().or_else(|| self.items.first().map(|(_, r, _)| r))?;
        Some((g.width as usize, g.height as usize))
    }
}

/// A Zarr variable along its time dimension, what reading its slices said, once each, and the credits
/// of the layer it is read for.
#[cfg(not(target_arch = "wasm32"))]
struct ZarrCube(super::zarr::ZarrCube, std::sync::Mutex<Vec<rustgis_data::loss::Note>>, Vec<String>);

#[cfg(not(target_arch = "wasm32"))]
impl TimeCube for ZarrCube {
    fn dates(&self) -> &[f64] {
        &self.0.zt.dates
    }
    fn slice(&self, i: usize) -> Result<Option<(Arc<Raster>, usize)>, String> {
        // A slice already kept is used; the others are read without being kept, so a trend over
        // many dates doesn't push out the slices a layer following the slider holds. A step
        // never written is `None`: no value that date, as the Zarr summary takes it.
        let zt = &self.0.zt;
        let r = match super::zarr::kept_slice(&super::zarr::slice_key_for(zt, i, self.0.anonymous)) {
            Some(r) => r,
            None => match super::zarr::read_slice_with(zt, i, self.0.anonymous)? {
                Some(r) => Arc::new(r),
                None => return Ok(None),
            },
        };
        // A poisoned lock still holds the notices said so far.
        let mut lost = self.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for l in &r.lost {
            if !lost.contains(l) {
                lost.push(l.clone());
            }
        }
        Ok(Some((r, 0)))
    }
    fn lost(&self) -> Vec<rustgis_data::loss::Note> {
        self.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }
    fn label(&self) -> String {
        self.0.zt.variable.clone()
    }
    fn credits(&self, _steps: &[usize]) -> Vec<String> {
        self.2.clone()
    }
    fn period(&self) -> (usize, usize) {
        self.0.period
    }
}

/// A date written in a name: `2024-06-01` (or with `_`, `.` or nothing between), MODIS's
/// `A2024153` (year and day of the year), `2024-06`, or a year alone. Milliseconds since 1970.
pub fn date_in_text(text: &str) -> Option<f64> {
    let b = text.as_bytes();
    let digits = |from: usize, n: usize| -> Option<u32> {
        let s = text.get(from..from + n)?;
        s.bytes().all(|c| c.is_ascii_digit()).then(|| s.parse().ok()).flatten()
    };
    // Digits at `i` not run on from a digit before.
    let before = |i: usize| i.checked_sub(1).and_then(|j| b.get(j)).copied();
    let starts = |i: usize| !before(i).is_some_and(|c| c.is_ascii_digit());
    let ends = |i: usize| !b.get(i).is_some_and(u8::is_ascii_digit);
    let day = |y: u32, m: u32, d: u32| {
        ((1800..=2200).contains(&y) && (1..=12).contains(&m) && (1..=31).contains(&d))
            .then(|| rustgis_data::time::parse_text(&format!("{y:04}-{m:02}-{d:02}")))
            .flatten()
    };
    // MODIS: A + year + day of the year.
    for (i, c) in b.iter().enumerate() {
        if *c == b'A'
            && ends(i + 8)
            && let (Some(y), Some(doy)) = (digits(i + 1, 4), digits(i + 5, 3))
            && (1..=366).contains(&doy)
            && let Some(jan1) = day(y, 1, 1)
        {
            return Some(jan1 + f64::from(doy - 1) * 86_400_000.0);
        }
    }
    // A year alone, only once no fuller date is found anywhere in the text, and only standing
    // apart (not `res2000` or `v2015`, which name something else).
    let mut bare = None;
    let apart = |i: usize| !before(i).is_some_and(|c| c.is_ascii_alphanumeric()) && !b.get(i + 4).is_some_and(u8::is_ascii_alphanumeric);
    for i in 0..b.len() {
        if !starts(i) {
            continue;
        }
        let Some(y) = digits(i, 4) else { continue };
        // Year, month and day, with one separator or none.
        let sep = b.get(i + 4).copied().filter(|c| matches!(c, b'-' | b'_' | b'.'));
        let at = i + 4 + usize::from(sep.is_some());
        if let Some(m) = digits(at, 2) {
            let next = at + 2;
            let dsep = if sep.is_some() { b.get(next).copied().filter(|c| Some(*c) == sep) } else { None };
            let dat = next + usize::from(dsep.is_some());
            if (sep.is_none() || dsep.is_some())
                && let Some(d) = digits(dat, 2)
                && ends(dat + 2)
                && let Some(ms) = day(y, m, d)
            {
                return Some(ms);
            }
            if sep.is_some()
                && ends(next)
                && let Some(ms) = day(y, m, 1)
            {
                return Some(ms);
            }
        }
        if bare.is_none()
            && ends(i + 4)
            && apart(i)
            && let Some(ms) = day(y, 1, 1)
        {
            bare = Some(ms);
        }
    }
    bare
}

fn date_list(p: &Value) -> Result<Option<Vec<f64>>, String> {
    match p.get("dates").filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| rustgis_data::time::parse_input(v).ok_or_else(|| format!("{v} isn't a date")))
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
        Some(_) => Err("dates is a list of dates".into()),
    }
}

/// What a run asks of its cube, and its name in what it says: a trend needs a few dates and a
/// Zarr axis in time order (the test's sign and count follow it); a summary takes two dates or more
/// in any order (a raster of one band is no cube, and one date has nothing to summarise).
#[derive(Clone, Copy, Debug)]
pub struct Needs {
    pub what: &'static str,
    pub min_dates: usize,
    pub ordered: bool,
}

/// What `cube.trend` asks of its cube.
pub const TREND: Needs = Needs { what: "trend", min_dates: trend::MIN_VALUES, ordered: true };
/// What `cube.reduce` asks of its cube.
pub const SUMMARY: Needs = Needs { what: "summary", min_dates: 2, ordered: false };

/// Refuses what only a STAC collection's cube takes, when `p` asks for another's.
fn of_collections_only(p: &Value, collection: bool, needs: Needs) -> Result<(), String> {
    // A mask is the same item's quality asset: only a STAC collection's items have one.
    if p.get("mask").is_some_and(|m| !m.is_null()) && !collection {
        return Err("mask is read from a STAC collection's items (\"collection\"), each date's from its own item".into());
    }
    // Several bands are a STAC collection's items' assets, summarised together; a trend is of one.
    many_bands(p, needs)?;
    if p.get("assets").is_some_and(|a| !a.is_null()) && !collection {
        return Err("assets are a STAC collection's bands (\"collection\"), read from the same items".into());
    }
    Ok(())
}

/// The cube of a Zarr variable asked for, its store's metadata and dates read.
#[cfg(not(target_arch = "wasm32"))]
fn zarr_cube(asked: super::zarr::CubeAsked, needs: Needs, credits: Vec<String>) -> Result<Box<dyn TimeCube>, String> {
    let cube = asked.read()?;
    // A trend takes the steps in time order: an axis out of order (descending) or with a
    // date twice would turn the test's sign or count a date twice. A summary doesn't mind.
    if needs.ordered && !cube.zt.dates.windows(2).all(|w| w[0] < w[1]) {
        return Err(format!(
            "{}'s time axis isn't in increasing order without repeats, so a trend can't be read from it",
            cube.zt.variable
        ));
    }
    Ok(Box::new(ZarrCube(cube, std::sync::Mutex::default(), credits)))
}

/// The credits of the map's layer `id`, for what is made from it.
fn layer_credits(s: &Session, id: Option<u32>) -> Vec<String> {
    let layer = id.and_then(|id| s.map().layer(id));
    layer.map(|l| l.credits_shown().into_iter().map(str::to_string).collect()).unwrap_or_default()
}

/// The cube a command's parameters name: a stack of layers, a Zarr variable, or a raster's bands.
pub fn cube_from(s: &mut Session, p: &Value, needs: Needs) -> Result<Box<dyn TimeCube>, String> {
    let dates = date_list(p)?;
    let what = needs.what;
    let choice = cube_choice(s, p)?;
    of_collections_only(p, matches!(choice, CubeChoice::Collection), needs)?;
    if let CubeChoice::Layers(list) = choice {
        let list = list.as_array().ok_or("layers is a list of raster layers")?;
        if list.len() < needs.min_dates {
            return Err(format!("a {what}'s stack needs {} layers or more, a date each", needs.min_dates));
        }
        // At most a run's dates, refused before each is looked up and checked against the others.
        if list.len() > MAX_DATES {
            return Err(format!("{} layers; a {what} takes {MAX_DATES} dates at most", list.len()));
        }
        if dates.as_ref().is_some_and(|d| d.len() != list.len()) {
            return Err("dates has a date for each layer, in their order".into());
        }
        let band = band_index(p)?;
        let mut items = Vec::with_capacity(list.len());
        let mut label = String::new();
        // The first layer's grid, which the others are put on.
        let mut first: Option<Arc<Raster>> = None;
        let mut grids = false;
        let mut sources = Vec::with_capacity(list.len());
        for (k, v) in list.iter().enumerate() {
            let id = s.layer_id(&json!({ "layer": v }))?;
            let l = s.map().layer(id).ok_or("no such layer")?;
            let r = super::raster::pixels_of(l.raster.as_ref(), &l.name, "building a time cube from the held grid", || {
                format!("{} isn't a raster read into the map", l.name)
            })?;
            if band >= r.bands.len() {
                return Err(format!("{} has {} bands", l.name, r.bands.len()));
            }
            let date = match &dates {
                Some(d) => d.get(k).copied().ok_or("dates has a date for each layer, in their order")?,
                None => date_of(&l.name, l.raster.as_ref().and_then(|r| r.path.as_deref()))
                    .ok_or_else(|| format!("no date in the name of {}: give \"dates\"", l.name))?,
            };
            if label.is_empty() {
                label = l.name.clone();
            }
            // A layer on another grid is resampled through longitude/latitude, so both need
            // coordinates (a scan not yet georeferenced has none).
            match &first {
                None => first = Some(r.clone()),
                Some(g) if !one_grid(g, &r) => {
                    g.require_coordinates_coded()?;
                    r.require_coordinates_coded()?;
                    // One that misses the first's area entirely would be a date with no value.
                    if !g.extent().intersects(&r.extent()) {
                        return Err(format!("{} lies outside the first layer's area, whose grid the stack is put on", l.name));
                    }
                    grids = true;
                }
                Some(_) => {}
            }
            // One layer a date: two on a day would count as two ordered values in the test.
            if items.iter().any(|(d, ..): &(f64, _, usize)| *d == date) {
                return Err(format!(
                    "{} and another layer have the same date ({}): one layer a date",
                    l.name,
                    rustgis_data::time::format(date, "YYYY-MM-DD")
                ));
            }
            sources.push((id, l.name.as_str()));
            items.push((date, r, band));
        }
        // In a stack with mixed grids, the first layer supplies the output grid even when
        // its date is excluded. Otherwise only the selected dates contribute pixels.
        let input_dates: Vec<_> = items.iter().map(|(date, _, _)| *date).collect();
        let credits = input_dates.iter().zip(&sources).map(|(date, &(id, _))| (*date, layer_credits(s, Some(id)))).collect();
        if let Ok(selected) = steps(&input_dates, (0, input_dates.len()), p) {
            let used = grids.then_some(0).into_iter().chain(selected).filter_map(|i| {
                let &(id, name) = sources.get(i)?;
                let (_, raster, _) = items.get(i)?;
                Some((id, name, raster.as_ref()))
            });
            if let Some(message) = super::raster::overview_inputs(used) {
                s.notify_loss(rustgis_data::loss::LossCode::ApproximatedOverview, message);
            }
        }
        let mut stack = Stack::new(items, common_label(&label)).credited(credits);
        stack.grid = first.filter(|_| grids);
        return Ok(Box::new(stack));
    }
    // Branch choice was captured without opening a collection/store.
    if matches!(choice, CubeChoice::Collection) {
        #[cfg(target_arch = "wasm32")]
        return Err(format!("in the web app, a STAC collection's {what} can't be worked out yet (the desktop app can)"));
        #[cfg(not(target_arch = "wasm32"))]
        return Ok(Box::new(super::stac::stac_cube(s, p)?));
    }
    if let CubeChoice::Zarr { layer } = choice {
        // The web app reads no Zarr store along its time axis yet: said, not taken for bands.
        #[cfg(target_arch = "wasm32")]
        {
            let _ = layer;
            return Err(format!("in the web app, a Zarr variable's {what} can't be worked out yet (the desktop app can)"));
        }
        #[cfg(not(target_arch = "wasm32"))]
        return zarr_cube(super::zarr::cube_asked(s, p)?, needs, layer_credits(s, layer));
    }
    let id = s.layer_id(p)?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    let r = super::raster::pixels_of(l.raster.as_ref(), &l.name, "building a time cube from the held grid", || {
        format!("{} isn't a raster", l.name)
    })?;
    if r.bands.len() < needs.min_dates {
        return Err(format!(
            "{} has {} band(s): a {what}'s cube is a raster of {} bands or more (a date each), a Zarr variable with a time dimension, or \"layers\"",
            l.name,
            r.bands.len(),
            needs.min_dates
        ));
    }
    if dates.as_ref().is_some_and(|d| d.len() != r.bands.len()) {
        return Err(format!("dates has a date for each of the {} bands", r.bands.len()));
    }
    let mut items = Vec::with_capacity(r.bands.len());
    for (b, band) in r.bands.iter().enumerate() {
        let date = match &dates {
            Some(d) => d.get(b).copied().ok_or("dates has a date for each band, in their order")?,
            None => {
                date_in_text(&band.name).ok_or_else(|| format!("band {} ({}) has no date in its name: give \"dates\"", b + 1, band.name))?
            }
        };
        // One band a date, as one layer a date in a stack.
        if items.iter().any(|(d, ..): &(f64, _, usize)| *d == date) {
            return Err(format!(
                "band {} and another band have the same date ({}): one band a date",
                b + 1,
                rustgis_data::time::format(date, "YYYY-MM-DD")
            ));
        }
        items.push((date, r.clone(), b));
    }
    let credits = items.iter().map(|(date, ..)| (*date, layer_credits(s, Some(id)))).collect();
    let stack = Stack::new(items, l.name.clone()).credited(credits);
    if let Some(message) = super::raster::overview_inputs([((), l.name.as_str(), r.as_ref())]) {
        s.notify_loss(rustgis_data::loss::LossCode::ApproximatedOverview, message);
    }
    Ok(Box::new(stack))
}

/// A stack's layer's date when no `dates` are given: the one in its name, or else in its file's
/// own name, not its folders' (`/data/2020/ndvi_a.tif` would date them all).
fn date_of(name: &str, path: Option<&str>) -> Option<f64> {
    date_in_text(name).or_else(|| {
        let file = std::path::Path::new(path?).file_name()?;
        date_in_text(&file.to_string_lossy())
    })
}

/// The date a stack takes raster layer `layer` at when no `dates` are given, for the Workflows
/// pane's list of layers.
pub fn layer_date(s: &Session, layer: &str) -> Option<f64> {
    let l = s.map().layer(s.layer_id(&json!({ "layer": layer })).ok()?)?;
    date_of(&l.name, l.raster.as_ref().and_then(|r| r.path.as_deref()))
}

fn band_index(p: &Value) -> Result<usize, String> {
    match p.get("band").filter(|v| !v.is_null()) {
        None => Ok(0),
        Some(v) => v.as_u64().filter(|b| *b >= 1).map(|b| b as usize - 1).ok_or_else(|| "band is a number from 1".into()),
    }
}

/// A name with its date taken out (`NDVI_2024-06-01` → `NDVI`, `MOD13Q1.A2024153` → `MOD13Q1`),
/// for the outputs' names: cut where the date [`date_in_text`] finds begins, so a product name with
/// digits of its own keeps them.
fn common_label(name: &str) -> String {
    // The date's start: the last place from which the same date is still found (past it, the date
    // is gone or another). Names are short; a long one takes the simpler cut below.
    if let Some(date) = date_in_text(name).filter(|_| name.len() <= 512) {
        let start = name.char_indices().map(|(i, _)| i).take_while(|i| date_in_text(&name[*i..]) == Some(date)).last().unwrap_or(0);
        let cut = name[..start].trim_end_matches(['_', '-', ' ', '.']);
        if !cut.is_empty() {
            return cut.to_string();
        }
    }
    let lead: String = name.chars().take_while(|c| !c.is_ascii_digit()).collect();
    // MODIS dates its files `A2024153` (year and day of the year): that A goes with the date; any
    // other final A is the name's own (`NDVI_BETA2020`).
    let modis = lead.ends_with('A') && name[lead.len()..].chars().take_while(char::is_ascii_digit).count() == 7;
    let cut = if modis { &lead[..lead.len() - 1] } else { lead.as_str() };
    let cut = cut.trim_end_matches(['_', '-', ' ', '.']);
    if cut.is_empty() { name.to_string() } else { cut.to_string() }
}

/// A date's season among `m` in its calendar year (UTC): its month for 12, otherwise its part of
/// the year by day, so a composite on the same day each year (16-day ones, 23 a year) keeps its
/// season from year to year (a day near a season's edge can move by one in a leap year).
pub fn season_of(ms: f64, m: u32) -> usize {
    let m = m.max(1) as usize;
    let month = rustgis_data::time::format(ms, "MM").parse::<usize>().unwrap_or(1);
    if m == 12 {
        return month.clamp(1, 12) - 1;
    }
    let year = rustgis_data::time::format(ms, "YYYY");
    let start = rustgis_data::time::parse_text(&format!("{year}-01-01")).unwrap_or(ms);
    let next = year
        .parse::<i64>()
        .ok()
        .and_then(|y| rustgis_data::time::parse_text(&format!("{:04}-01-01", y + 1)))
        .unwrap_or(start + 365.0 * 86_400_000.0);
    let fraction = ((ms - start) / (next - start).max(1.0)).clamp(0.0, 1.0);
    ((fraction * m as f64).floor() as usize).min(m - 1)
}

/// The dates of a cube a run takes: those between `start` and `end` and in `months`, or, with
/// no period given, the cube's own `period` of steps (a following Zarr layer's).
pub fn steps(dates: &[f64], period: (usize, usize), p: &Value) -> Result<Vec<usize>, String> {
    let date = |k: &str| -> Result<Option<f64>, String> {
        match p.get(k).filter(|v| !v.is_null()) {
            None => Ok(None),
            Some(v) => rustgis_data::time::parse_input(v)
                .map(Some)
                .ok_or_else(|| format!("{k} is a date (2015-06-01, a year, or milliseconds since 1970)")),
        }
    };
    let months = months(p)?;
    // An end given as a year or a month takes all of it, as a STAC search's does: "end": "2024"
    // keeps 2024's last dates.
    let end = match p.get("end").filter(|v| !v.is_null()).and_then(super::stac::period_after) {
        Some(after) => Some(after - 1.0),
        None => date("end")?,
    };
    let start = date("start")?;
    let (lo, hi) = match (start, end) {
        (None, None) => (period.0.min(dates.len()), period.1.min(dates.len())),
        _ => (0, dates.len()),
    };
    let month = |d: f64| rustgis_data::time::format(d, "MM").parse::<u32>().unwrap_or(0);
    let out: Vec<usize> = (lo..hi)
        .filter(|i| {
            let d = dates.get(*i).copied().unwrap_or(f64::NAN);
            start.is_none_or(|a| d >= a) && end.is_none_or(|z| d <= z) && (months.is_empty() || months.contains(&month(d)))
        })
        .collect();
    if out.is_empty() {
        return Err("no date of the cube falls in the period (and months) asked for".into());
    }
    Ok(out)
}

/// The `months` a run keeps (1 to 12; none for every month): the one reading of the parameter,
/// for the steps and for the outputs' names.
pub(crate) fn months(p: &Value) -> Result<Vec<u32>, String> {
    match p.get("months").filter(|v| !v.is_null()) {
        None => Ok(Vec::new()),
        Some(Value::Array(a)) => a
            .iter()
            .map(|m| {
                m.as_u64().filter(|m| (1..=12).contains(m)).map(|m| m as u32).ok_or_else(|| "months are numbers from 1 to 12".to_string())
            })
            .collect(),
        Some(_) => Err("months is a list of months (1–12)".into()),
    }
}

/// What a trend writes for each cell.
const OUTPUTS: usize = 4;

/// The parts a run's cells count for on a progress bar.
const CELL_PARTS: usize = 100;

/// A trend over a cube, prepared on the session and computed anywhere with [`TrendRun::run`]:
/// the desktop app runs it on a thread of its own, with progress and Cancel.
pub struct TrendRun {
    cube: Arc<dyn TimeCube>,
    steps: Vec<usize>,
    test: Test,
    alpha: f64,
    min_valid: Option<usize>,
    /// Years in the slope's unit (1, or 10 for a decade).
    per: f64,
    /// The outputs' names start with this.
    pub name: String,
    /// The most pairs it compares: [`MAX_PAIRS`] on the app's threads, with Cancel; fewer for a
    /// call that waits for it ([`MAX_WAITED_PAIRS`]).
    max_pairs: u64,
}

impl TrendRun {
    /// About the bytes its four outputs hold once made, with their GeoTIFFs: all of them, for a
    /// cube that knows its size, as the run doesn't cap its outputs (only its pairs); when it
    /// doesn't, those of a block of [`MAX_VALUES`] cells.
    pub fn output_bytes(&self) -> u64 {
        let cells = self.cube.size().map_or(MAX_VALUES, |(w, h)| (w as u64).saturating_mul(h as u64));
        output_bytes(cells.saturating_mul(OUTPUTS as u64))
    }

    /// The work, for a progress bar: the slices read (every piece's), then the cells worked out,
    /// in [`CELL_PARTS`] parts.
    pub fn total(&self) -> usize {
        self.steps.len() * self.cube.pieces().max(1) + CELL_PARTS
    }

    /// The pairs of dates one cell compares: all of them, or for the seasonal test only those of
    /// a season (`seasons`, a step's season each), which is what bounds its time.
    fn pairs_per_cell(&self, seasons: &[usize]) -> u64 {
        let n = self.steps.len() as u64;
        match self.test {
            Test::Seasonal(_) => {
                let mut by: std::collections::HashMap<usize, u64> = std::collections::HashMap::new();
                for s in seasons {
                    *by.entry(*s).or_default() += 1;
                }
                by.values().map(|k| k * k.saturating_sub(1) / 2).sum()
            }
            _ => n * n.saturating_sub(1) / 2,
        }
    }

    /// How many dates it reads.
    pub fn dates(&self) -> usize {
        self.steps.len()
    }

    /// Reads the slices into one block, cell by date, then works each cell's trend out on as
    /// many threads as there are cores; a cube read in pieces ([`TimeCube::pieces`]) does so piece
    /// by piece, the outputs put together row by row. `done` counts the slices read, and the last
    /// unit once the cells are done; `cancel` stops it between slices or rows.
    pub fn run(&self, cancel: &AtomicBool, done: &AtomicUsize) -> Result<Vec<Raster>, String> {
        let mut fold = self.fold()?;
        for piece in 0..self.cube.pieces().max(1) {
            let mut block = PieceBlock::default();
            read_slices(self.cube.as_ref(), &self.steps, piece, cancel, false, &mut |k, slice| {
                self.place(&fold, &mut block, k, slice, done)
            })?;
            self.end_piece(&mut fold, piece, block, cancel, done)?;
        }
        self.outputs(fold, done)
    }

    /// [`TrendRun::run`] with callbacks, for the browser, which can't wait for a read (#3883):
    /// the same fold, each piece's slices read one after another through the cube's reads with
    /// callbacks ([`TimeCube::with_callbacks`]) and its cells worked out once they are in, `done`
    /// given the outputs. `progress` counts as `run`'s `done` does. Once `stop` is set nothing more
    /// is asked for, and `done` gets "cancelled". A cube whose slices are had at once is run here.
    /// Working a piece's cells out is one step that Cancel stops between its cells, on as many
    /// threads as `run` takes. In the browser that step is one turn on its one thread, with no
    /// break for the page in it: [`MAX_PAIRS`]' lower cap there (50 million pairs of dates in all)
    /// is what bounds it.
    pub fn run_with_callbacks(self: Arc<Self>, stop: Arc<Stop>, progress: Arc<AtomicUsize>, done: Then<Vec<Raster>>) {
        let Some(reads) = self.cube.clone().with_callbacks() else {
            return done(self.run(stop.flag(), &progress));
        };
        let fold = match self.fold() {
            Ok(fold) => fold,
            Err(e) => return done(Err(e)),
        };
        let (run, heard, counted) = (self.clone(), stop.clone(), progress.clone());
        pieces_with_callbacks(
            self.cube.pieces().max(1),
            fold,
            stop,
            Box::new(move |piece, fold, then| {
                run.clone().piece_with_callbacks(reads.clone(), fold, piece, heard.clone(), counted.clone(), then)
            }),
            Box::new(move |r| done(r.and_then(|fold| self.outputs(fold, &progress)))),
        );
    }

    /// Piece `piece` read with callbacks ([`TrendRun::run_with_callbacks`]), and its cells worked
    /// out: `done` given the fold back.
    fn piece_with_callbacks(
        self: Arc<Self>,
        reads: Arc<dyn CubeCallbacks>,
        fold: TrendFold,
        piece: usize,
        stop: Arc<Stop>,
        progress: Arc<AtomicUsize>,
        done: Then<TrendFold>,
    ) {
        let held = Arc::new(std::sync::Mutex::new(Some((fold, PieceBlock::default()))));
        let (run, asked, heard) = (self.clone(), reads.clone(), stop.clone());
        let (placing, counted, kept) = (self.clone(), progress.clone(), held.clone());
        each_with_callbacks(
            self.steps.len(),
            stop.clone(),
            Box::new(move |k, got| {
                let i = run.steps.get(k).copied().unwrap_or(0);
                asked.clone().read_slice(i, piece, None, heard.clone(), got);
            }),
            Box::new(move |k, slice| {
                let mut g = kept.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let Some((fold, at)) = g.as_mut() else { return Err("the run ended".into()) };
                placing.place(fold, at, k, slice, &counted)
            }),
            Box::new(move |r| {
                let taken = held.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
                let Some((mut fold, at)) = taken else { return done(Err("the run ended".into())) };
                done(r.and_then(|()| self.end_piece(&mut fold, piece, at, stop.flag(), &progress)).map(|()| fold));
            }),
        );
    }

    /// Why a run of `cells` cells is too long, comparing `per_cell` pairs of dates a cell.
    fn too_long(&self, per_cell: u64, cells: usize) -> Option<String> {
        let pairs = (cells as u64).saturating_mul(per_cell);
        (pairs > self.max_pairs).then(|| {
            let how = if self.max_pairs < MAX_PAIRS { " (or run it from the Workflows pane, which can take more)" } else { "" };
            format!(
                "{cells} cells × {} dates is too long a run: take a smaller area, a coarser cell size or fewer dates{how}",
                self.steps.len()
            )
        })
    }

    /// The fold's start (#3883): the dates' times and seasons; a cube that knows its size is
    /// refused before it reads anything, one read whole (a stack, whose slices may be resampled) by
    /// its values too, which a cube read in pieces checks piece by piece.
    fn fold(&self) -> Result<TrendFold, String> {
        let n = self.steps.len();
        // Times in the slope's unit.
        let year = 365.2425 * 86_400_000.0 * self.per;
        let date = |i: usize| self.cube.dates().get(i).copied().unwrap_or(f64::NAN);
        let times: Vec<f64> = self.steps.iter().map(|i| date(*i) / year).collect();
        // The seasonal test's seasons, from each date's place in its calendar year.
        let seasons: Vec<usize> = match self.test {
            Test::Seasonal(m) => self.steps.iter().map(|i| season_of(date(*i), m)).collect(),
            _ => Vec::new(),
        };
        let per_cell = self.pairs_per_cell(&seasons);
        let whole = self.cube.size().map(|(w, h)| w.saturating_mul(h));
        if let Some(e) = whole.and_then(|cells| self.too_long(per_cell, cells)) {
            return Err(e);
        }
        if let Some(e) = whole.filter(|_| self.cube.pieces() <= 1).and_then(|cells| too_many_values(cells, n)) {
            return Err(e);
        }
        let need = self.min_valid.unwrap_or((n / 2).max(trend::MIN_VALUES)).max(trend::MIN_VALUES);
        Ok(TrendFold { times, seasons, per_cell, whole, need, stitch: Stitch::default(), bands: Default::default(), cells_done: 0 })
    }

    /// Step `k`'s piece put in the piece's block, cell by date (a date with nothing written leaves
    /// its cells empty); the run's length checked on the first slice when the cube didn't know its
    /// size. `done` counts it.
    fn place(
        &self,
        fold: &TrendFold,
        at: &mut PieceBlock,
        k: usize,
        slice: Option<(Arc<Raster>, usize)>,
        done: &AtomicUsize,
    ) -> Result<(), String> {
        let n = self.steps.len();
        let i = self.steps.get(k).copied().unwrap_or(0);
        let Some((r, b)) = slice else {
            count(done);
            return Ok(());
        };
        let vals = &r.bands.get(b).ok_or("the slice has no such band")?.data;
        match &at.grid {
            None => {
                at.cells = vals.len();
                if let Some(e) = too_many_values(at.cells, n) {
                    return Err(e);
                }
                if let Some(e) = fold.whole.is_none().then(|| self.too_long(fold.per_cell, at.cells)).flatten() {
                    return Err(e);
                }
                // Reserved first: a block the machine can't hold is an error, not a crash (#1291).
                at.block = raster::filled(at.cells, n, f32::NAN).map_err(|e| e.to_string())?;
                at.grid = Some(r.clone());
            }
            Some(g) => off_grid(self.cube.as_ref(), i, g, &r)?,
        }
        let nodata = r.nodata.map(|v| v as f32);
        for (c, v) in vals.iter().enumerate().take(at.cells) {
            if v.is_finite()
                && Some(*v) != nodata
                && let Some(slot) = at.block.get_mut(c * n + k)
            {
                *slot = *v;
            }
        }
        count(done);
        Ok(())
    }

    /// A piece's slices all read: each of its cells' trend worked out, and put below the pieces'
    /// before.
    fn end_piece(&self, fold: &mut TrendFold, piece: usize, at: PieceBlock, cancel: &AtomicBool, done: &AtomicUsize) -> Result<(), String> {
        let PieceBlock { grid, block, cells } = at;
        let grid = grid.ok_or("no date to read")?;
        fold.stitch.check(&grid)?;
        // Progress through all the cells: a part of the bar every `tick` cells.
        let tick = fold.whole.unwrap_or(cells).div_ceil(CELL_PARTS).max(1);
        let part = self.work_out(&block, cells, fold.cells_done, tick, fold.need, &fold.times, &fold.seasons, cancel, done)?;
        // The values are read: their block goes before the next piece's is read.
        drop(block);
        // Their full length when the cube knows it, so they don't grow by doubling: once the
        // first piece is worked out, so a run cancelled or refused before then hasn't taken it.
        if let (0, Some(total)) = (piece, fold.whole) {
            for band in &mut fold.bands {
                reserve(band, total)?;
            }
        }
        for (k, band) in fold.bands.iter_mut().enumerate() {
            band.extend(part.chunks(OUTPUTS).map(|o| o.get(k).copied().unwrap_or(f32::NAN)));
        }
        fold.cells_done += cells;
        fold.stitch.add(grid);
        Ok(())
    }

    /// The four outputs once every piece is worked out.
    fn outputs(&self, fold: TrendFold, done: &AtomicUsize) -> Result<Vec<Raster>, String> {
        let TrendFold { stitch, bands, .. } = fold;
        let (grid, height) = stitch.whole()?;
        if let Some(e) = self.cube.nothing_read() {
            return Err(e);
        }
        done.store(self.total(), Ordering::Relaxed);
        let unit = if self.per == 10.0 { "decade" } else { "year" };
        let names = [
            format!("{} Sen slope per {unit}", self.name),
            format!("{} Z ({})", self.name, self.test.code()),
            format!("{} p-value ({})", self.name, self.test.code()),
            format!("{} significant slope per {unit} (p < {})", self.name, self.alpha),
        ];
        let outputs = names
            .into_iter()
            .zip(bands)
            .map(|(name, band)| {
                Raster::new(name, grid.width, height, vec![band], grid.transform, grid.crs, None, raster::ColorHint::Gray, "Float32")
                    .map_err(|e| e.to_string())
            })
            .collect();
        with_lost(outputs, self.cube.as_ref())
    }

    /// Each cell's trend in `block` (cells × dates), worked out on as many threads as there are
    /// cores: its four outputs a cell. `first` is the block's first cell among all of the run's,
    /// so progress is counted over the whole grid.
    fn work_out(
        &self,
        block: &[f32],
        cells: usize,
        first: usize,
        tick: usize,
        need: usize,
        times: &[f64],
        seasons: &[usize],
        cancel: &AtomicBool,
        done: &AtomicUsize,
    ) -> Result<Vec<f32>, String> {
        let n = self.steps.len();
        let mut out = raster::filled(cells, OUTPUTS, f32::NAN).map_err(|e| e.to_string())?;
        let stopped = AtomicBool::new(false);
        // Cancel is looked at after about the same work whatever the dates: a cell compares n²⁄2
        // pairs, so every 4096 cells for a short series, every cell for a long one.
        let every = (4_000_000 / (n * n).max(1)).clamp(1, 4096);
        // `first`: the part's first cell among all of them, so the parts are counted over the
        // whole grid, not again from 0 on each thread.
        let work = |first: usize, block: &[f32], out: &mut [f32]| {
            let mut ys = vec![0.0f64; n];
            // Sen's slopes, one buffer per thread, cleared cell by cell rather than made anew.
            let mut slopes: Vec<f64> = Vec::new();
            for (c, (vals, o)) in block.chunks(n).zip(out.chunks_mut(OUTPUTS)).enumerate() {
                if first + c > 0 && (first + c).is_multiple_of(tick) {
                    count(done);
                }
                if c % every == 0 && (is_cancelled(cancel) || stopped.load(Ordering::Relaxed)) {
                    stopped.store(true, Ordering::Relaxed);
                    return;
                }
                for (y, v) in ys.iter_mut().zip(vals) {
                    *y = f64::from(*v);
                }
                if vals.iter().filter(|v| v.is_finite()).count() < need {
                    continue;
                }
                let found = match self.test {
                    Test::Seasonal(_) => trend::trend_seasonal_with(times, &ys, seasons, self.alpha, &mut slopes),
                    test => trend::trend_with(times, &ys, test, self.alpha, &mut slopes),
                };
                if let Some(t) = found
                    && let [slope, z, p, significant, ..] = o
                {
                    *slope = t.slope as f32;
                    *z = t.z as f32;
                    *p = t.p as f32;
                    *significant = if t.p < self.alpha { t.slope as f32 } else { f32::NAN };
                }
            }
        };
        // On the desktop, the cells in as many parts as the shared thread count; the browser has no
        // threads, so there they are worked out here.
        #[cfg(not(target_arch = "wasm32"))]
        {
            // Each thread holds a cell's Sen slopes, `n² ⁄ 2` of them, as 8-byte floats: beyond one
            // thread's, no more than the threads' scratch budget, so a high thread setting doesn't
            // multiply the peak (16 threads at the most dates fit the smallest budget).
            let slopes = n.saturating_mul(n).saturating_mul(4).max(1);
            let threads = rustgis_data::threads::max().min(1 + rustgis_analysis::scratch_budget() / slopes);
            let part = cells.div_ceil(threads).max(1);
            // No more threads than there are parts (10 cells on 8 threads make 5).
            let threads = cells.div_ceil(part);
            // The parts are taken from a list, by the threads started and by this one, so a
            // thread the OS refuses leaves no part undone (and costs speed, not the run).
            let parts = std::sync::Mutex::new(block.chunks(part * n).zip(out.chunks_mut(part * OUTPUTS)).enumerate().collect::<Vec<_>>());
            let take = || {
                loop {
                    // The lock is let go before the part is worked out.
                    let next = parts.lock().unwrap_or_else(|e| e.into_inner()).pop();
                    let Some((k, (block, out))) = next else { break };
                    work(first + k * part, block, out);
                }
            };
            std::thread::scope(|scope| {
                for _ in 1..threads {
                    let probe = rustgis_data::progress::current();
                    let take = &take;
                    let _ = std::thread::Builder::new().spawn_scoped(scope, move || {
                        let _progress = rustgis_data::progress::install(probe);
                        take()
                    });
                }
                take();
            });
        }
        #[cfg(target_arch = "wasm32")]
        work(first, block, &mut out);
        if stopped.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        Ok(out)
    }
}

/// A trend's fold over its pieces (#3883): what stays from one piece to the next, taken by the
/// run waiting ([`TrendRun::run`]) and with callbacks ([`TrendRun::run_with_callbacks`]).
struct TrendFold {
    times: Vec<f64>,
    seasons: Vec<usize>,
    /// The pairs of dates a cell compares.
    per_cell: u64,
    whole: Option<usize>,
    /// The values a cell needs for a trend.
    need: usize,
    stitch: Stitch,
    /// The four outputs, a band each, filled piece by piece (never held interleaved whole).
    bands: [Vec<f32>; OUTPUTS],
    cells_done: usize,
}

/// A piece's slices read into a block, cell by date: its first slice (its grid), and its cells.
#[derive(Default)]
struct PieceBlock {
    grid: Option<Arc<Raster>>,
    block: Vec<f32>,
    cells: usize,
}

/// Why a block of `cells` × `n` dates is too large to read at once ([`MAX_VALUES`]), if it is.
fn too_many_values(cells: usize, n: usize) -> Option<String> {
    let values = (cells as u64).saturating_mul(n as u64);
    (values > MAX_VALUES)
        .then(|| format!("{cells} cells × {n} dates is {values} values, more than {MAX_VALUES}: take a smaller area or fewer dates"))
}

/// Reads piece `piece` of each of `steps`' slices and hands it to `place` with its place among the
/// steps: in their order when read one at a time, as they come when the cube's
/// [`TimeCube::readers`] read several at once. `cancel` stops it between slices.
fn read_slices(
    cube: &dyn TimeCube,
    steps: &[usize],
    piece: usize,
    cancel: &AtomicBool,
    in_order: bool,
    place: &mut dyn FnMut(usize, Option<(Arc<Raster>, usize)>) -> Result<(), String>,
) -> Result<(), String> {
    read_each(cube, steps.len(), cancel, in_order, &|k| cube.slice_of(steps.get(k).copied().unwrap_or(0), piece), place)
}

/// Whether a run is to stop: its own `cancel`, or the Cancel of the background read it is.
fn is_cancelled(cancel: &AtomicBool) -> bool {
    cancel.load(Ordering::Relaxed) || rustgis_data::progress::check().is_err()
}

/// Counts one more of a run's steps, for its pane and for the background read it is (whose Cancel
/// [`is_cancelled`] sees).
fn count(done: &AtomicUsize) {
    done.fetch_add(1, Ordering::Relaxed);
    let _ = rustgis_data::progress::step(1);
}

/// Reads something of each of `count` steps with `read`, given the step's place (a slice, a clear
/// share), and hands it to `place` with that place, as [`read_slices`] says: asked for in their
/// places' order.
fn read_each<T: Send>(
    cube: &dyn TimeCube,
    count: usize,
    cancel: &AtomicBool,
    in_order: bool,
    read: &(dyn Fn(usize) -> Result<T, String> + Sync),
    place: &mut dyn FnMut(usize, T) -> Result<(), String>,
) -> Result<(), String> {
    // One at a time in the browser, which has no threads to read on, and where the slices must come
    // in their order (`in_order`): several readers place them as they are read, and one slow read
    // lets the others run ahead of it.
    let readers = if cfg!(target_arch = "wasm32") || in_order { 1 } else { cube.readers().clamp(1, 16).min(count.max(1)) };
    let in_turn = |place: &mut dyn FnMut(usize, T) -> Result<(), String>| -> Result<(), String> {
        for k in 0..count {
            if is_cancelled(cancel) {
                return Err("cancelled".into());
            }
            place(k, rustgis_data::progress::without_counting(|| read(k))?)?;
        }
        Ok(())
    };
    if readers == 1 {
        in_turn(place)?;
    } else {
        // Several dates read at once, placed here as they come; a few wait at most, so the
        // slices held stay a handful. An error (or Cancel) drops the receiver, which stops the
        // readers at their next date. A reader in a read when that happens finishes it first:
        // on a stalled server the scope waits out its timeout (two minutes, `cog`'s blocking
        // reads have no cancel hook), so Cancel can take that long to return.
        #[cfg(not(target_arch = "wasm32"))]
        {
            let next = AtomicUsize::new(0);
            let capture = rustgis_data::diagnostics::Capture::current();
            let still = crate::render::rustgis_tiles::cache::current_still();
            std::thread::scope(|scope| -> Result<(), String> {
                let (tx, rx) = std::sync::mpsc::sync_channel::<(usize, Result<T, String>)>(readers);
                let mut started = 0;
                for _ in 0..readers {
                    let (tx, next) = (tx.clone(), &next);
                    let capture = &capture;
                    let still = still.clone();
                    let probe = rustgis_data::progress::current();
                    let reader = std::thread::Builder::new().spawn_scoped(scope, move || {
                        let _progress = rustgis_data::progress::install(probe);
                        crate::render::rustgis_tiles::cache::with_optional_still(still, || {
                            let _diagnostic_scope = capture.enter();
                            loop {
                                let k = next.fetch_add(1, Ordering::Relaxed);
                                if k >= count || is_cancelled(cancel) {
                                    break;
                                }
                                if tx.send((k, rustgis_data::progress::without_counting(|| read(k)))).is_err() {
                                    break;
                                }
                            }
                        })
                    });
                    started += usize::from(reader.is_ok());
                }
                drop(tx);
                // A thread the system refuses costs speed: with none, the dates are read here, in turn.
                if started == 0 {
                    return in_turn(&mut *place);
                }
                for (k, read) in rx {
                    if is_cancelled(cancel) {
                        return Err("cancelled".into());
                    }
                    place(k, read?)?;
                }
                Ok(())
            })?;
        }
    }
    // Cancel stops the readers, which ends their dates early without an error: the slices are
    // only partly read, so the run stops here rather than work out what it has.
    if is_cancelled(cancel) {
        return Err("cancelled".into());
    }
    Ok(())
}

/// Whether rasters `a` and `b` are on one grid: the same size and coordinate system, and
/// [`same_grid`].
fn one_grid(a: &Raster, b: &Raster) -> bool {
    (a.width, a.height, a.crs) == (b.width, b.height, b.crs) && same_grid(&a.transform, &b.transform)
}

/// Refuses slice `r`, at date `i`, when it isn't on the grid of the run's first slice `g`.
fn off_grid(cube: &dyn TimeCube, i: usize, g: &Raster, r: &Raster) -> Result<(), String> {
    if one_grid(g, r) {
        return Ok(());
    }
    Err(format!(
        "the slice at {} is {} × {} on another grid than the first ({} × {}): put them on one grid first (Raster Functions › Resample)",
        rustgis_data::time::format(cube.dates().get(i).copied().unwrap_or(f64::NAN), "YYYY-MM-DD"),
        r.width,
        r.height,
        g.width,
        g.height
    ))
}

/// A run's pieces put together row by row, under the first piece's georeferencing.
#[derive(Default)]
struct Stitch {
    first: Option<Arc<Raster>>,
    rows: usize,
}

impl Stitch {
    /// Whether the next piece follows on from those above it: on the first's columns, pixel size
    /// and coordinate system, its top on the row after theirs.
    fn check(&self, grid: &Raster) -> Result<(), String> {
        let Some(f) = &self.first else { return Ok(()) };
        let near = |a: f64, b: f64| (a - b).abs() <= f.transform.pixel_width.abs() * 1e-3;
        let (a, b) = (&f.transform, &grid.transform);
        let top = a.origin_y + self.rows as f64 * a.pixel_height;
        if (f.width, f.crs) != (grid.width, grid.crs)
            || !near(a.origin_x, b.origin_x)
            || !near(top, b.origin_y)
            || !near(a.pixel_width, b.pixel_width)
            || !near(a.pixel_height, b.pixel_height)
        {
            return Err("the cube's pieces aren't one grid".into());
        }
        Ok(())
    }

    /// The next piece, below the others.
    fn add(&mut self, grid: Arc<Raster>) {
        self.rows += grid.height as usize;
        self.first.get_or_insert(grid);
    }

    /// The whole grid: the first piece's georeferencing, and the rows of them all.
    fn whole(self) -> Result<(Arc<Raster>, u32), String> {
        let grid = self.first.ok_or("no date to read")?;
        Ok((grid, u32::try_from(self.rows).map_err(|_| "too many rows")?))
    }
}

/// Prepares `cube.trend`: the cube, the dates, the test and its options checked.
pub fn trend_start(s: &mut Session, p: &Value) -> Result<TrendRun, String> {
    let ask = trend_ask(p)?;
    let cube = cube_from(s, &ask.p, TREND)?.into();
    ask.run_of(cube)
}

/// [`trend_start`] with callbacks (#3883): a STAC collection's cube built with callbacks
/// ([`cube_with_callbacks`]), `done` given the run and what building it had to say. The browser
/// can't wait for a collection's search and headers.
pub fn trend_start_with_callbacks(s: &mut Session, p: &Value, stop: Arc<Stop>, done: Then<(TrendRun, Vec<(String, bool)>)>) {
    match trend_asked(s, p) {
        Ok(asked) => told(done, |said, done| asked.start(stop, said, done)),
        Err(e) => done(Err(e)),
    }
}

/// `cube.trend` asked for (#3883): its parameters and what its cube reads from the session, read
/// before anything else is, so the run can start later without the session.
pub(crate) struct TrendAsked {
    ask: TrendAsk,
    cube: CubeAsked,
}

/// Reads `cube.trend`'s parameters and asks for its cube ([`cube_asked`]).
pub(crate) fn trend_asked(s: &mut Session, p: &Value) -> Result<TrendAsked, String> {
    let ask = trend_ask(p)?;
    let p = ask.p.clone();
    Ok(TrendAsked { cube: cube_asked(s, &p, TREND)?, ask })
}

impl TrendAsked {
    /// Builds the cube with callbacks: `done` given the run, what building it says put in `said` as
    /// it is said, so a build that then fails keeps it.
    pub(crate) fn start(self, stop: Arc<Stop>, said: Said, done: Then<TrendRun>) {
        let ask = self.ask;
        self.cube.build(stop, said, Box::new(move |r| done(r.and_then(|cube| ask.run_of(cube)))));
    }

    /// Builds the cube and runs the trend with callbacks ([`TrendRun::run_with_callbacks`]):
    /// once the run is had, `planned` set to its steps and the bytes its layers will hold; `progress`
    /// counted as it reads.
    pub(crate) fn run_with_callbacks(self, stop: Arc<Stop>, progress: Arc<AtomicUsize>, planned: Arc<Planned>, done: Then<Ran>) {
        let heard = stop.clone();
        self.start(
            stop,
            planned.said.clone(),
            Box::new(move |r| match r {
                Err(e) => done(Err(e)),
                Ok(run) => {
                    if let Err(e) = planned.known(run.total(), run.output_bytes()) {
                        return done(Err(e));
                    }
                    let dates = run.dates();
                    Arc::new(run).run_with_callbacks(heard, progress, Box::new(move |out| done(out.map(|rasters| (rasters, dates)))));
                }
            }),
        );
    }
}

/// `cube.trend`'s parameters, read before its cube.
struct TrendAsk {
    /// The parameters, with a catalogue entry's ([`with_entry`](super::cube_catalog::with_entry)).
    p: Value,
    test: Test,
    alpha: f64,
    min_valid: Option<usize>,
    per: f64,
}

/// Reads `cube.trend`'s parameters: the test and its options checked.
fn trend_ask(p: &Value) -> Result<TrendAsk, String> {
    let merged = super::cube_catalog::with_entry(p)?;
    let p: &Value = &merged;
    // Read for the seasonal test only: another test leaves it alone, whatever it holds.
    let seasonal = ps(p, "test").and_then(|t| Test::parse(t, 12)).is_some_and(|t| matches!(t, Test::Seasonal(_)));
    let seasons = match p.get("seasons").filter(|v| seasonal && !v.is_null()) {
        None => 12,
        Some(v) => v.as_u64().filter(|m| (2..=366).contains(m)).ok_or("seasons is a number from 2 to 366")? as u32,
    };
    let test = match ps(p, "test") {
        None => Test::HamedRao,
        Some(t) => Test::parse(t, seasons).ok_or_else(|| format!("unknown test '{t}' (hamedRao, yueWang, seasonal or original)"))?,
    };
    let alpha = match p.get("alpha").filter(|v| !v.is_null()) {
        None => 0.05,
        Some(v) => v.as_f64().filter(|a| *a > 0.0 && *a < 0.5).ok_or("alpha is a level between 0 and 0.5, such as 0.05")?,
    };
    let min_valid = match p.get("minValid").filter(|v| !v.is_null()) {
        None => None,
        Some(v) => Some(v.as_u64().filter(|m| *m >= 1).ok_or("minValid is a number of dates")? as usize),
    };
    let per = match ps(p, "per").map(str::trim) {
        None | Some("") | Some("year") => 1.0,
        Some("decade") => 10.0,
        Some(x) => return Err(format!("per is year or decade, not {x}")),
    };
    Ok(TrendAsk { p: merged.into_owned(), test, alpha, min_valid, per })
}

impl TrendAsk {
    /// The run over `cube`: its dates checked and the outputs named.
    fn run_of(self, cube: Arc<dyn TimeCube>) -> Result<TrendRun, String> {
        let TrendAsk { p, test, alpha, min_valid, per } = self;
        let p = &p;
        let period = cube.period();
        let steps = steps(cube.dates(), period, p)?;
        if steps.len() < trend::MIN_VALUES {
            return Err(format!("{} dates; a trend needs {} or more", steps.len(), trend::MIN_VALUES));
        }
        if steps.len() > MAX_DATES {
            return Err(format!("{} dates; a trend takes {MAX_DATES} at most: take a shorter period", steps.len()));
        }
        // More valid dates asked for than there are would leave every cell out.
        if let Some(m) = min_valid.filter(|m| *m > steps.len()) {
            return Err(format!("minValid is {m}, more than the {} dates", steps.len()));
        }
        let day = |i: usize| rustgis_data::time::format(cube.dates().get(i).copied().unwrap_or(f64::NAN), "YYYY-MM-DD");
        let (a, z) = (steps.first().copied().unwrap_or(0), steps.last().copied().unwrap_or(0));
        let label = format!("{} {}–{}", cube.label(), day(a), day(z));
        let name = match ps(p, "name").map(str::trim).filter(|n| !n.is_empty()) {
            Some(n) => super::within("name", "the outputs' name", n, 200)?,
            None => label,
        };
        Ok(TrendRun { cube, steps, test, alpha, min_valid, per, name, max_pairs: MAX_PAIRS })
    }
}

/// Whether two slices' grids are one: origins and pixel sizes within a thousandth of a pixel, so
/// files written apart (an ulp off) still stack.
pub(crate) fn same_grid(a: &rustgis_data::raster::GeoTransform, b: &rustgis_data::raster::GeoTransform) -> bool {
    let (w, h) = (a.pixel_width.abs().max(f64::MIN_POSITIVE), a.pixel_height.abs().max(f64::MIN_POSITIVE));
    let near = |x: f64, y: f64, unit: f64| (x - y).abs() <= unit * 1e-3;
    near(a.origin_x, b.origin_x, w)
        && near(a.origin_y, b.origin_y, h)
        && near(a.pixel_width, b.pixel_width, w)
        && near(a.pixel_height, b.pixel_height, h)
}

/// Keeps a trend worked out elsewhere (its layers and how many dates) in this session, for
/// `cube.trend` with `"ran"`: the id returned ([`land_for`]).
pub fn land(s: &mut Session, rasters: Vec<Raster>, dates: usize) -> u64 {
    land_for(s, "cube.trend", rasters, dates)
}

/// Keeps what `command` (`cube.trend` or `cube.reduce`) worked out elsewhere (its layers and how
/// many dates) in this session, for that command with `"ran"`: the id returned. Only that command
/// takes it. The last two are kept (a trend's are four full rasters), and another project opened
/// doesn't see them. Summaries the web app read ([`keep_made`]) aren't counted among them.
pub fn land_for(s: &mut Session, command: &'static str, rasters: Vec<Raster>, dates: usize) -> u64 {
    s.next_pending = s.next_pending.wrapping_add(1);
    let rasters_kept = s.work.trend_results.iter().filter(|(.., k)| matches!(k, Kept::Rasters(..))).count();
    if rasters_kept >= 2
        && let Some(at) = s.work.trend_results.iter().position(|(.., k)| matches!(k, Kept::Rasters(..)))
    {
        s.work.trend_results.remove(at);
    }
    s.work.trend_results.push((s.next_pending, command, Kept::Rasters(rasters, dates)));
    s.next_pending
}

/// What `command` with `"ran"` adds: rasters worked out elsewhere and how many dates, or a summary
/// read off the frame whose layers are made ([`plugins::summary`](super::plugins::summary)).
pub(crate) enum Kept {
    Rasters(Vec<Raster>, usize),
    Made(super::plugins::summary::Summary, Box<super::plugins::summary::DirectOwner>),
}

/// Keeps a summary the web app read for `command` ([`Session::cube_summaries_landed`]), for that
/// command with `"ran"`: the id returned, as [`land_for`] gives. Every one a poll returns is kept
/// until it is added, or until the next poll lets go of those nobody added; none pushes out
/// another.
/// It keeps whose it is (`owner`), checked again when it is added.
pub(crate) fn keep_made(
    s: &mut Session,
    command: &'static str,
    made: super::plugins::summary::Summary,
    owner: super::plugins::summary::DirectOwner,
) -> u64 {
    s.next_pending = s.next_pending.wrapping_add(1);
    s.work.trend_results.push((s.next_pending, command, Kept::Made(made, Box::new(owner))));
    s.next_pending
}

/// `command` with `"ran"` (`p`'s, not null): the layers the app worked out for it added, if they
/// are still kept, never worked out again here, which would block. `None` without `"ran"`.
fn ran_added(s: &mut Session, command: &str, p: &Value) -> Option<CmdResult> {
    let ran = p.get("ran").filter(|v| !v.is_null())?;
    let what = if command == "cube.trend" { "trend" } else { "summary" };
    Some((|| {
        if !s.policy_user() {
            return Err(format!("internal {what} results are reserved for the app"));
        }
        let id = ran.as_u64().ok_or("ran is the number of a run the app worked out")?;
        let at = s
            .work
            .trend_results
            .iter()
            .position(|(k, c, ..)| *k == id && *c == command)
            .ok_or_else(|| format!("that {what} is no longer kept: run it again"))?;
        match s.work.trend_results.remove(at).2 {
            Kept::Rasters(rasters, dates) => add_outputs(s, rasters, dates),
            // Its caller's authority and its map checked again as it is added (#4510).
            Kept::Made(made, owner) => {
                owner.check(s).map_err(|why| format!("{command}: {why}"))?;
                made.add(s)
            }
        }
    })())
}

/// What a trend or a summary is called while it runs on the thread of a read.
const TRENDING: &str = "Trend Analysis";
const SUMMARISING: &str = "Summarise a Data Cube over Time";

/// A trend or summary worked out on a read's thread: its layers, their GeoTIFFs written, with the
/// number of dates, or why there are none; and what building its cube said.
#[cfg(not(target_arch = "wasm32"))]
struct Worked {
    made: Result<(Vec<(String, rustgis_map::raster::RasterLayer)>, usize), String>,
    said: Vec<(String, bool)>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Worked {
    /// Builds the cube, then runs `run` of it: the outputs, and how many dates.
    fn of(cube: CubeAsked, run: impl FnOnce(Arc<dyn TimeCube>) -> Result<(Vec<Raster>, usize), String>) -> Worked {
        let mut said = Vec::new();
        let made = cube.wait(&mut said).and_then(run).and_then(|(rasters, dates)| {
            let mut layers = Vec::with_capacity(rasters.len());
            for r in rasters {
                // Writing one GeoTIFF is one step.
                rustgis_data::progress::check().map_err(|e| e.to_string())?;
                layers.push(output_layer(r)?);
            }
            Ok((layers, dates))
        });
        Worked { made, said }
    }

    /// The layers added, when `command`'s read (called `name`) made them.
    fn land(s: &mut Session, name: &str) -> Option<CmdResult> {
        let Worked { made, said } = super::reads::take(s, name)?;
        for (text, warning) in said {
            if warning { s.warn(text) } else { s.notify(text, false) }
        }
        Some(made.and_then(|(layers, dates)| add_output_layers(s, &layers, dates)))
    }
}

/// Whether a trend or summary asked for with `p` is worked out on a read's thread: not one the app
/// already worked out (`ran`).
#[cfg(not(target_arch = "wasm32"))]
fn works_ahead(p: &Value) -> bool {
    p.get("ran").is_none_or(Value::is_null)
}

/// Opens the login a STAC collection's cube sends, as its preparation would, before the accounts
/// it is bound to are recorded. The other cubes' preparations send no web login.
#[cfg(not(target_arch = "wasm32"))]
fn open_login(s: &mut Session, p: &Value) -> Result<(), String> {
    // This runs again as a read lands, with what was read placed: nothing is left to open, and an
    // entry gone from the hosted list by then mustn't turn that away.
    let landing = [TRENDING, SUMMARISING].iter().any(|name| super::reads::peek::<Worked>(s, name).is_some());
    if landing || !works_ahead(p) {
        return Ok(());
    }
    let p = super::cube_catalog::with_entry(p)?;
    // The preparation's own choice (`layers` comes first); one it can't make is its to refuse.
    if matches!(cube_choice(s, &p), Ok(CubeChoice::Collection)) {
        super::stac::open_login(s, &p)?;
    }
    Ok(())
}

#[cfg(target_arch = "wasm32")]
use super::reads::no_open as open_login;

#[cfg(not(target_arch = "wasm32"))]
fn trend_ahead(s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    if !works_ahead(p) {
        return Ok(Default::default());
    }
    let TrendAsked { ask, cube } = trend_asked(s, p)?;
    Ok(Some(super::reads::ahead(TRENDING, TRENDING.into(), move || {
        Worked::of(cube, |cube| {
            let run = ask.run_of(cube)?;
            rustgis_data::progress::begin(run.total());
            Ok((run.run(&AtomicBool::new(false), &AtomicUsize::new(0))?, run.dates()))
        })
    }))
    .into())
}

#[cfg(not(target_arch = "wasm32"))]
fn reduce_ahead(s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    if !works_ahead(p) {
        return Ok(Default::default());
    }
    let ReduceAsked { ask, cube } = reduce_asked(s, p)?;
    Ok(Some(super::reads::ahead(SUMMARISING, SUMMARISING.into(), move || {
        Worked::of(cube, |cube| {
            let run = ask.run_of(cube)?;
            rustgis_data::progress::begin(run.total());
            Ok((run.run(&AtomicBool::new(false), &AtomicUsize::new(0))?, run.dates()))
        })
    }))
    .into())
}

#[cfg(target_arch = "wasm32")]
use super::reads::{no_read as trend_ahead, no_read as reduce_ahead};

/// `cube.trend`: the trend worked out on a read's thread, the one the app worked out (`ran`), or
/// one computed here (blocking); its four layers added, kept in the project as GeoTIFFs.
fn trend_cmd(s: &mut Session, p: &Value) -> CmdResult {
    // A run the app worked out: added if it is still kept (the last few are), never worked out
    // again here, which would block.
    if let Some(added) = ran_added(s, "cube.trend", p) {
        return added;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(added) = Worked::land(s, TRENDING) {
        return added;
    }
    // A plugin's command the app runs reads a STAC collection off the frame (#3183), with the
    // panes' bound, as the Workflows pane's thread does.
    if let Some(left) = super::plugins::summary::left(s, "cube.trend", p, |s| {
        // Where the app has no thread to wait on (the browser), run with callbacks once kept.
        if s.cubes_with_callbacks {
            let asked = trend_asked(s, p)?;
            return Ok(super::plugins::summary::Work::with_callbacks(move |stop, progress, planned, done| {
                asked.run_with_callbacks(stop, progress, planned, done)
            }));
        }
        let run = trend_start(s, p)?;
        Ok(super::plugins::summary::Work::new(run.total(), run.dates(), run.output_bytes(), move |cancel, done| run.run(cancel, done)))
    }) {
        return left;
    }
    // Asked for directly in the web app, a collection's is read with callbacks, the call answering
    // that it is pending (#3883).
    if let Some(pending) = super::plugins::summary::direct(s, "cube.trend", p, |s| {
        let asked = trend_asked(s, p)?;
        Ok(super::plugins::summary::Work::with_callbacks(move |stop, progress, planned, done| {
            asked.run_with_callbacks(stop, progress, planned, done)
        }))
    }) {
        return pending;
    }
    // Worked out here, waited for with no Cancel: in the app (a script, the assistant) and Python a
    // run of seconds, not minutes; where only a shell waits on it (`rustgis-cli run`), the panes'
    // bound, its progress told.
    let mut run = trend_start(s, p)?;
    run.max_pairs = if s.long_runs.is_some() { MAX_PAIRS } else { MAX_WAITED_PAIRS };
    let dates = run.steps.len();
    let rasters = run_here(s.long_runs, "cube.trend", run.total(), |cancel, done| run.run(cancel, done))?;
    let added = add_outputs(s, rasters, dates);
    told_end(s.long_runs, "cube.trend", added)
}

/// A run worked out where it's called: on a thread of its own telling its progress where only a
/// shell waits on it ([`Session::long_runs`](crate::Session::long_runs)), here
/// otherwise (and always in the browser, which has no threads). Its end is told by
/// [`told_end`], once the command has added what it made.
fn run_here<T: Send>(
    long_runs: Option<fn(&str, f64)>,
    what: &str,
    total: usize,
    work: impl FnOnce(&AtomicBool, &AtomicUsize) -> Result<T, String> + Send,
) -> Result<T, String> {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(tell) = long_runs {
        return run_telling(what, total, tell, work);
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (long_runs, what, total);
    work(&AtomicBool::new(false), &AtomicUsize::new(0))
}

/// A long command's result, its end (a share of 1) told first when it succeeded: after its layers
/// were added, so a failure to add them isn't told as done.
fn told_end(long_runs: Option<fn(&str, f64)>, what: &str, r: CmdResult) -> CmdResult {
    if r.is_ok()
        && let Some(tell) = long_runs
    {
        tell(what, 1.0);
    }
    r
}

/// A long run on a thread of its own, its progress told every half second when it has moved by a
/// percent, up to 99% (its outputs are still being made, and added, when every slice is read).
#[cfg(not(target_arch = "wasm32"))]
fn run_telling<T: Send>(
    what: &str,
    total: usize,
    tell: fn(&str, f64),
    work: impl FnOnce(&AtomicBool, &AtomicUsize) -> Result<T, String> + Send,
) -> Result<T, String> {
    use std::sync::mpsc::{RecvTimeoutError, channel};
    let (cancel, done) = (AtomicBool::new(false), AtomicUsize::new(0));
    let total = total.max(1);
    let capture = rustgis_data::diagnostics::Capture::current();
    let still = crate::render::rustgis_tiles::cache::current_still();
    // Taken by the worker, or here when the system refuses it a thread.
    let held = std::sync::Mutex::new(Some(work));
    let take = || held.lock().unwrap_or_else(|e| e.into_inner()).take();
    std::thread::scope(|scope| {
        let (sent, ended) = channel();
        let (c, d) = (&cancel, &done);
        let worker = std::thread::Builder::new().spawn_scoped(scope, move || {
            crate::render::rustgis_tiles::cache::with_optional_still(still, || {
                let _diagnostic_scope = capture.enter();
                if let Some(work) = take() {
                    let _ = sent.send(work(c, d));
                }
            })
        });
        // A thread the system refuses costs the progress told, not the run: it runs here.
        let Ok(worker) = worker else {
            return take().map_or_else(|| Err(format!("{what} failed unexpectedly")), |work| work(c, d));
        };
        let mut told = usize::MAX;
        // Waited for, not polled, so a short run returns as soon as it ends.
        let r = loop {
            match ended.recv_timeout(std::time::Duration::from_millis(500)) {
                Ok(r) => break Some(r),
                Err(RecvTimeoutError::Timeout) => {
                    let percent = (done.load(Ordering::Relaxed).min(total) * 100 / total).min(99);
                    if percent != told {
                        told = percent;
                        tell(what, percent as f64 / 100.0);
                    }
                }
                // The worker panicked before it sent anything.
                Err(RecvTimeoutError::Disconnected) => break None,
            }
        };
        // Joined here, so its panic is taken and said, not raised again when the scope ends.
        match (r, worker.join()) {
            (Some(r), _) => r,
            (None, Err(panic)) => {
                let why = panic.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| panic.downcast_ref::<String>().cloned());
                Err(match why {
                    Some(why) => format!("{what} failed unexpectedly: {why}"),
                    None => format!("{what} failed unexpectedly"),
                })
            }
            (None, Ok(())) => Err(format!("{what} failed unexpectedly")),
        }
    })
}

/// About the bytes `values` output cells hold as a raster (4 bytes each) and as its GeoTIFF.
fn output_bytes(values: u64) -> u64 {
    values.saturating_mul(8)
}

/// Adds a trend's (or a summary's) layers, each as a GeoTIFF the project keeps.
pub fn add_outputs(s: &mut Session, rasters: Vec<Raster>, dates: usize) -> CmdResult {
    add_each(s, rasters.into_iter().map(output_layer), dates)
}

/// A trend's (or a summary's) output as the layer it adds, with its name: its GeoTIFF written, so
/// it is made on any thread.
pub(crate) fn output_layer(mut r: Raster) -> Result<(String, rustgis_map::raster::RasterLayer), String> {
    let name = r.name.clone();
    let tif = raster::geotiff::write_all(&r).map_err(|e| e.to_string())?;
    // The file's credit is what its tag holds, as when the project is opened again: the text it
    // can't hold is the layer's ([`add_output`]).
    r.copyright = r.copyright.as_deref().map(raster::tag_text).filter(|c| !c.is_empty());
    let file: String = name.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect();
    let named = class_values(&r);
    let mut layer = rustgis_map::raster::RasterLayer::from_written(r, format!("{file}.tif"), tif);
    // Named classes (firstDate's dates): a colour each for every value held, from the
    // earliest, labelled by its name (a day before 1970, unnamed, by its number).
    if !named.is_empty() && named.len() <= rustgis_map::raster::MAX_UNIQUE_VALUES {
        let ramp = rustgis_map::color::Ramp::Viridis;
        let values = named.iter().enumerate().map(|(k, v)| (*v, ramp.pick(k, named.len()))).collect();
        layer.style.renderer =
            rustgis_map::raster::RasterRenderer::UniqueValues { band: 0, ramp, values, class_labels: Default::default() };
        layer.style.stretch = rustgis_map::raster::Stretch::None;
        layer.style.resampling = rustgis_map::raster::Resampling::Nearest;
    }
    Ok((name, layer))
}

/// Adds layers [`output_layer`] made (a summary read off the frame, #3183), sharing their pixels
/// and GeoTIFFs with whatever holds them.
pub(crate) fn add_output_layers(s: &mut Session, made: &[(String, rustgis_map::raster::RasterLayer)], dates: usize) -> CmdResult {
    add_each(s, made.iter().cloned().map(Ok), dates)
}

/// Adds each output in turn. What changed in the credits of those added is said also when a later
/// one can't be made or added.
pub(crate) fn add_each(
    s: &mut Session,
    outputs: impl Iterator<Item = Result<(String, rustgis_map::raster::RasterLayer), String>>,
    dates: usize,
) -> CmdResult {
    let mut layers = Vec::new();
    let mut each = outputs.map(|made| made.and_then(|(name, layer)| add_output(s, &name, layer)));
    let added = each.try_for_each(|id| id.map(|id| layers.push(id)));
    drop(each);
    say_credits_changed(s, &layers);
    added.map(|()| json!({ "layers": layers, "dates": dates }))
}

/// A summary with the credits of the layers it is made from, written in its GeoTIFF.
fn with_credits(mut r: Raster, credits: Vec<String>) -> Raster {
    r.copyright = rustgis_map::join_credits(&credits);
    r.credits = credits;
    r
}

/// Adds one of them and gives its id. Of a summary's credits the layer keeps which several there
/// are, and the text its GeoTIFF can't hold as it is (a TIFF tag is ASCII), so the project opened
/// again shows them whole.
fn add_output(s: &mut Session, name: &str, layer: rustgis_map::raster::RasterLayer) -> Result<Value, String> {
    let credits = layer.preview_ok("the credits it was made with").map(|r| r.credits.clone()).unwrap_or_default();
    let id = super::raster::add_raster(s, name, layer)?["layer"].clone();
    if let Some(l) = id.as_u64().and_then(|id| u32::try_from(id).ok()).and_then(|id| s.map_mut().layer_mut(id)) {
        l.credit = rustgis_map::join_credits(&credits).filter(|c| raster::tag_text(c) != *c);
        if credits.len() > 1 {
            l.credit_sources = credits;
        }
    }
    Ok(id)
}

/// Says what the GeoTIFFs of the outputs `ids` changed of their credits, as Export Raster does: once
/// a run, with the first one's changes and how many more there are. The layers show them whole.
fn say_credits_changed(s: &mut Session, ids: &[Value]) {
    let layers = ids.iter().filter_map(|id| s.map().layer(u32::try_from(id.as_u64()?).ok()?));
    // One of them has a credit on the layer only where its tag can't hold it as it is.
    let mut changed = layers.filter_map(|l| Some((l.name.clone(), raster::tag_text_loss(l.credit.as_deref()?)?)));
    let Some((name, note)) = changed.next() else { return };
    let named = match changed.count() {
        0 => name,
        more => format!("{name} and {more} more"),
    };
    s.say(note.map_text(|text| format!("{named}: in the GeoTIFF kept with the project, {text}; the layer's credit is whole")));
}

/// The values held by a raster's first band when it names its classes (firstDate's dates), in
/// order, named or not; none when it names none. Only distinct values are kept, and no more than
/// one past what a Unique Values renderer draws, so a large layer of few dates takes no copy of
/// its cells.
fn class_values(r: &Raster) -> Vec<f64> {
    let Some(b) = r.bands.first().filter(|b| b.classes.iter().any(|n| !n.is_empty())) else { return Vec::new() };
    let mut held = std::collections::HashSet::new();
    for v in b.data.iter().filter(|v| v.is_finite()) {
        if held.insert(v.to_bits()) && held.len() > rustgis_map::raster::MAX_UNIQUE_VALUES {
            break;
        }
    }
    let mut held: Vec<f64> = held.into_iter().map(|v| f64::from(f32::from_bits(v))).collect();
    held.sort_by(f64::total_cmp);
    held
}

// --- A summary over time of any cube -------------------------------------------------------------

/// What a summary over time takes from each cell's values (`cube.reduce`, `zarr.reduce`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stat {
    Mean,
    Min,
    Max,
    Sum,
    Std,
    Count,
    /// How many of the values are above the threshold.
    CountAbove(f64),
    /// A categorical cube's most frequent class (the least of those tied).
    Mode,
    /// How many classes a cell had.
    Variety,
    /// How many times a cell's class changed from one valued date to the next, in date order.
    Changes,
    /// How many of the values are one of these classes, 0 to 255 (a bit each).
    CountIn([u64; 4]),
    /// How many dates had the most frequent class (the mode's count).
    ModeCount,
    /// The class of the longest run of dates with one class, in date order (the least of those
    /// tied).
    LongestRun,
    /// How many dates the longest run lasted.
    LongestRunLength,
    /// How many dates had each class: an output for each class met.
    Frequency,
    /// The middle value (the mean of the two middle ones, for an even count).
    Median,
    /// The value at the first date with one, in the run's order ([`Order`]): the best pixel.
    First,
    /// The date of the value first takes, as days since 1970-01-01 (which `f32` holds exactly).
    FirstDate,
}

impl Stat {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Stat::Mean => "mean",
            Stat::Min => "min",
            Stat::Max => "max",
            Stat::Sum => "sum",
            Stat::Std => "std",
            Stat::Count => "count",
            Stat::CountAbove(_) => "countAbove",
            Stat::Mode => "mode",
            Stat::Variety => "variety",
            Stat::Changes => "changes",
            Stat::CountIn(_) => "countIn",
            Stat::ModeCount => "modeCount",
            Stat::LongestRun => "longestRun",
            Stat::LongestRunLength => "longestRunLength",
            Stat::Frequency => "frequency",
            Stat::Median => "median",
            Stat::First => "first",
            Stat::FirstDate => "firstDate",
        }
    }

    /// Whether it takes each cell's value at its best-ranked date ([`Order`]): first and firstDate.
    pub(crate) fn picks_first(self) -> bool {
        matches!(self, Stat::First | Stat::FirstDate)
    }

    /// Whether it takes the values as classes (whole numbers), as of a land-cover map.
    pub(crate) fn categorical(self) -> bool {
        matches!(
            self,
            Stat::Mode
                | Stat::Variety
                | Stat::Changes
                | Stat::CountIn(_)
                | Stat::ModeCount
                | Stat::LongestRun
                | Stat::LongestRunLength
                | Stat::Frequency
        )
    }

    /// Whether it compares each date with the one before, so its dates must come in date order.
    pub(crate) fn in_order(self) -> bool {
        matches!(self, Stat::Changes | Stat::LongestRun | Stat::LongestRunLength)
    }

    /// Whether it follows each cell's runs of dates in one class.
    fn runs(self) -> bool {
        matches!(self, Stat::LongestRun | Stat::LongestRunLength)
    }

    /// Whether it counts each class met in each cell.
    fn counts_classes(self) -> bool {
        matches!(self, Stat::Mode | Stat::Variety | Stat::ModeCount | Stat::Frequency)
    }

    /// The statistic asked for: `stat`, countAbove's threshold (`above`) and countIn's classes
    /// (`classes`).
    pub(crate) fn parse(p: &Value) -> Result<Stat, String> {
        const STATS: &str = "mean, median, min, max, sum, std, count, countAbove, first, firstDate, mode (or majority), modeCount, variety, changes, longestRun, longestRunLength, frequency or countIn";
        Ok(match ps(p, "stat").map(str::trim).ok_or_else(|| format!("stat is required ({STATS})"))? {
            x if x.eq_ignore_ascii_case("mean") => Stat::Mean,
            x if x.eq_ignore_ascii_case("min") || x.eq_ignore_ascii_case("minimum") => Stat::Min,
            x if x.eq_ignore_ascii_case("max") || x.eq_ignore_ascii_case("maximum") => Stat::Max,
            x if x.eq_ignore_ascii_case("sum") => Stat::Sum,
            x if x.eq_ignore_ascii_case("std") => Stat::Std,
            x if x.eq_ignore_ascii_case("count") => Stat::Count,
            x if x.eq_ignore_ascii_case("countAbove") => {
                Stat::CountAbove(super::f(p, "above").ok_or("countAbove takes \"above\", the threshold")?)
            }
            x if x.eq_ignore_ascii_case("mode") || x.eq_ignore_ascii_case("majority") => Stat::Mode,
            x if x.eq_ignore_ascii_case("variety") => Stat::Variety,
            x if x.eq_ignore_ascii_case("changes") => Stat::Changes,
            x if x.eq_ignore_ascii_case("countIn") => Stat::CountIn(classes(p)?),
            x if x.eq_ignore_ascii_case("modeCount") => Stat::ModeCount,
            x if x.eq_ignore_ascii_case("longestRun") => Stat::LongestRun,
            x if x.eq_ignore_ascii_case("longestRunLength") => Stat::LongestRunLength,
            x if x.eq_ignore_ascii_case("frequency") => Stat::Frequency,
            x if x.eq_ignore_ascii_case("median") => Stat::Median,
            x if x.eq_ignore_ascii_case("first") => Stat::First,
            x if x.eq_ignore_ascii_case("firstDate") => Stat::FirstDate,
            x => return Err(format!("unknown stat '{x}' ({STATS})")),
        })
    }
}

/// countIn's classes (`classes`): whole numbers from 0 to 255, as a land-cover map's codes are.
fn classes(p: &Value) -> Result<[u64; 4], String> {
    const NEED: &str = "countIn takes \"classes\", the classes to count: [whole numbers from 0 to 255]";
    let list = p.get("classes").and_then(Value::as_array).filter(|l| !l.is_empty()).ok_or(NEED)?;
    let mut set = [0u64; 4];
    if list.len() > 256 {
        return Err(NEED.into());
    }
    for v in list {
        let c = v.as_f64().filter(|c| c.fract() == 0.0 && (0.0..=255.0).contains(c)).ok_or(NEED)? as usize;
        if let Some(word) = set.get_mut(c / 64) {
            *word |= 1 << (c % 64);
        }
    }
    Ok(set)
}

/// The most classes a categorical summary tells apart in a run of cells: more is no land-cover map.
pub const MAX_CLASSES: usize = 1000;

/// The share of its dates a cell needs for a summary's value (`minValid`, 0 to 1; 0 by default).
pub(crate) fn min_share(p: &Value) -> Result<f64, String> {
    match p.get("minValid").filter(|v| !v.is_null()) {
        None => Ok(0.0),
        Some(v) => v.as_f64().filter(|v| (0.0..=1.0).contains(v)).ok_or_else(|| "minValid is a share from 0 to 1".into()),
    }
}

/// A summary's running totals over a run of cells, only those its statistic needs: each cell's
/// count of values, one running value (the mean, the least, the most, the sum, a count, or the
/// changes so far) and, for std, the squared deviations (Welford's method); for changes, each
/// cell's last class; for the longest run (its class or length), its last class, the run it is
/// in and the longest so far; for mode, modeCount, variety and frequency, each class's count in each cell. 4 to 20 bytes
/// a cell, and 2 more for each class those four have met.
pub(crate) struct Totals {
    stat: Stat,
    n: Vec<u32>,
    acc: Vec<f64>,
    m2: Vec<f64>,
    /// Changes and the longest run: each cell's class at its last valued date.
    last: Vec<f32>,
    /// The longest run: each cell's run of dates in its last class, and its longest run's class
    /// and length so far.
    run: Vec<u16>,
    longest: Vec<(f32, u16)>,
    /// Mode, modeCount, variety and frequency: the classes met, in order, and each one's count in
    /// each cell.
    classes: Vec<f32>,
    counts: Vec<Vec<u16>>,
    /// Why the values can't be summarised as classes, at the first that can't.
    refused: Option<String>,
    /// Median: each cell's values, `per` a cell (its group's dates), in the order they came.
    values: Vec<f32>,
    per: usize,
    /// First and firstDate: each cell's value's rank so far (`acc` the value, or for firstDate
    /// its date's day), and the rank of the date being added ([`Totals::at`]).
    rank: Vec<u32>,
    at: u32,
}

#[cfg(test)]
thread_local! {
    /// For tests: the totals open on this thread, and the most open at once.
    pub(crate) static OPEN_TOTALS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
    /// For tests: first's groups' best ranks held on this thread, and the most held at once.
    pub(crate) static OPEN_RANKS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

#[cfg(test)]
impl Drop for Totals {
    fn drop(&mut self) {
        OPEN_TOTALS.with(|o| o.set((o.get().0.saturating_sub(1), o.get().1)));
    }
}

impl Totals {
    /// Totals for `cells` cells over up to `dates` dates (the median holds them all), their memory
    /// reserved first: totals the machine can't hold are an error, not a crash (#1291).
    pub(crate) fn new(stat: Stat, cells: usize, dates: usize) -> Result<Totals, String> {
        fn each<T: Clone>(cells: usize, v: T) -> Result<Vec<T>, String> {
            let mut out = Vec::new();
            reserve(&mut out, cells)?;
            out.resize(cells, v);
            Ok(out)
        }
        let acc = match stat {
            Stat::Count
            | Stat::Mode
            | Stat::Variety
            | Stat::ModeCount
            | Stat::LongestRun
            | Stat::LongestRunLength
            | Stat::Frequency
            | Stat::Median => Vec::new(),
            Stat::Min => each(cells, f64::INFINITY)?,
            Stat::Max => each(cells, f64::NEG_INFINITY)?,
            _ => each(cells, 0.0)?,
        };
        let m2 = if matches!(stat, Stat::Std) { each(cells, 0.0)? } else { Vec::new() };
        let last = if stat.in_order() { each(cells, f32::NAN)? } else { Vec::new() };
        let (run, longest) = if stat.runs() { (each(cells, 0)?, each(cells, (f32::NAN, 0))?) } else { (Vec::new(), Vec::new()) };
        let values = if stat == Stat::Median {
            each(
                cells.checked_mul(dates).ok_or_else(|| format!("not enough memory for the values of {cells} cells × {dates} dates"))?,
                f32::NAN,
            )?
        } else {
            Vec::new()
        };
        let rank = if stat.picks_first() { each(cells, u32::MAX)? } else { Vec::new() };
        Ok(Totals {
            stat,
            n: each(cells, 0)?,
            acc,
            m2,
            last,
            run,
            longest,
            classes: Vec::new(),
            counts: Vec::new(),
            refused: None,
            values,
            per: dates,
            rank,
            at: 0,
        })
        .inspect(|_| {
            #[cfg(test)]
            OPEN_TOTALS.with(|o| o.set((o.get().0 + 1, o.get().1.max(o.get().0 + 1))));
        })
    }

    /// How many class counts it holds: its cells × the classes it has met.
    pub(crate) fn held(&self) -> u64 {
        (self.classes.len() as u64).saturating_mul(self.n.len() as u64)
    }

    /// Why the values can't be summarised as classes: one that isn't a whole number, or more
    /// classes than [`MAX_CLASSES`] or than the run's cells × classes cap ([`MAX_VALUES`]).
    pub(crate) fn refused(&self) -> Option<&str> {
        self.refused.as_deref()
    }

    /// How many cells it totals.
    pub(crate) fn cells(&self) -> usize {
        self.n.len()
    }

    /// The rank of the date whose values come next, for first and firstDate: the lowest rank's
    /// value is kept.
    pub(crate) fn at(&mut self, rank: u32) {
        self.at = rank;
    }

    /// Cell `c`'s next value, a finite one; a categorical statistic's in date order.
    pub(crate) fn add(&mut self, c: usize, v: f64) {
        if self.refused.is_some() || c >= self.n.len() {
            return;
        }
        if self.stat.categorical() && v.fract() != 0.0 {
            self.refused = Some(format!("{v} isn't a class: {} takes whole numbers, as a land-cover map's", self.stat.code()));
            return;
        }
        if self.stat.counts_classes() && !self.count_class(c, v as f32) {
            return;
        }
        let Some(k) = self.n.get_mut(c) else { return };
        *k += 1;
        let nth = *k;
        if self.stat.runs() {
            self.extend_run(c, v as f32);
            return;
        }
        if self.stat == Stat::Median {
            if nth as usize <= self.per
                && let Some(slot) = self.values.get_mut(c * self.per + nth as usize - 1)
            {
                *slot = v as f32;
            }
            return;
        }
        if self.stat.picks_first() {
            if let (Some(r), Some(a)) = (self.rank.get_mut(c), self.acc.get_mut(c))
                && self.at < *r
            {
                (*r, *a) = (self.at, v);
            }
            return;
        }
        let k = f64::from(nth);
        let (Some(a), m) = (self.acc.get_mut(c), self.m2.get_mut(c)) else { return };
        match self.stat {
            Stat::Mean | Stat::Std => {
                let d = v - *a;
                *a += d / k;
                if let Some(m) = m {
                    *m += d * (v - *a);
                }
            }
            Stat::Min => *a = a.min(v),
            Stat::Max => *a = a.max(v),
            Stat::Sum => *a += v,
            Stat::CountAbove(t) if v > t => *a += 1.0,
            Stat::CountIn(set) if in_classes(&set, v) => *a += 1.0,
            Stat::Changes => {
                if let Some(last) = self.last.get_mut(c) {
                    if last.is_finite() && *last != v as f32 {
                        *a += 1.0;
                    }
                    *last = v as f32;
                }
            }
            Stat::CountAbove(_)
            | Stat::CountIn(_)
            | Stat::Count
            | Stat::Mode
            | Stat::Variety
            | Stat::ModeCount
            | Stat::LongestRun
            | Stat::LongestRunLength
            | Stat::Frequency
            | Stat::Median
            | Stat::First
            | Stat::FirstDate => {}
        }
    }

    /// Cell `c`'s run of dates in one class, with class `v` next: one date longer in the same class,
    /// a new run of one in another; the longest so far kept, the least class of those tied.
    fn extend_run(&mut self, c: usize, v: f32) {
        let (Some(last), Some(run), Some((class, length))) = (self.last.get_mut(c), self.run.get_mut(c), self.longest.get_mut(c)) else {
            return;
        };
        *run = if *last == v { run.saturating_add(1) } else { 1 };
        *last = v;
        if *run > *length || (*run == *length && v < *class) {
            (*class, *length) = (v, *run);
        }
    }

    /// Counts class `v` in cell `c`, a class met for the first time taking a count for every
    /// cell; false, and said, past the classes' caps.
    fn count_class(&mut self, c: usize, v: f32) -> bool {
        let at = match self.classes.binary_search_by(|x| x.total_cmp(&v)) {
            Ok(at) => at,
            Err(at) => {
                let cells = self.n.len();
                let held = (self.classes.len() as u64 + 1).saturating_mul(cells as u64);
                let cap = class_cap(self.stat);
                if self.classes.len() >= MAX_CLASSES || held > cap {
                    self.refused = Some(format!(
                        "more than {} classes in {cells} cells: {} takes a categorical raster (a land-cover map), up to {MAX_CLASSES} classes and {cap} cells × classes; take a smaller area",
                        self.classes.len(),
                        self.stat.code()
                    ));
                    return false;
                }
                self.classes.insert(at, v);
                self.counts.insert(at, vec![0; cells]);
                at
            }
        };
        if let Some(n) = self.counts.get_mut(at).and_then(|counts| counts.get_mut(c)) {
            *n = n.saturating_add(1);
        }
        true
    }

    /// Each cell's statistic over `dates` dates: empty with fewer values than `min_share` of them,
    /// except that with no share asked for a count is 0 where a cell never had a value.
    pub(crate) fn finish(&self, min_share: f64, dates: usize) -> Vec<f32> {
        let need = (min_share.clamp(0.0, 1.0) * dates as f64 - 1e-9).ceil().max(1.0) as u32;
        let count = self.counts_zero();
        let mut middle: Vec<f32> = Vec::new();
        self.n
            .iter()
            .enumerate()
            .map(|(c, k)| {
                if *k < need && !(count && min_share == 0.0) {
                    return f32::NAN;
                }
                let a = self.acc.get(c).copied().unwrap_or(f64::NAN);
                (match self.stat {
                    Stat::Std => (self.m2.get(c).copied().unwrap_or(f64::NAN) / f64::from((*k).max(1))).sqrt(),
                    Stat::Count => f64::from(*k),
                    Stat::Variety => self.counts.iter().filter(|n| n.get(c).is_some_and(|n| *n > 0)).count() as f64,
                    Stat::Mode => self.mode(c).map_or(f64::NAN, |(_, class)| f64::from(class)),
                    Stat::ModeCount => self.mode(c).map_or(0.0, |(n, _)| f64::from(n)),
                    Stat::LongestRun => self.longest.get(c).map_or(f64::NAN, |(class, _)| f64::from(*class)),
                    Stat::LongestRunLength => self.longest.get(c).map_or(0.0, |(_, length)| f64::from(*length)),
                    Stat::Median => {
                        let from = c * self.per;
                        middle.clear();
                        middle.extend_from_slice(self.values.get(from..from + (*k as usize).min(self.per)).unwrap_or_default());
                        median(&mut middle)
                    }
                    _ => a,
                }) as f32
            })
            .collect()
    }

    /// Whether a cell with no value counts 0 (with no share asked for) rather than none: a count's.
    fn counts_zero(&self) -> bool {
        matches!(
            self.stat,
            Stat::Count
                | Stat::CountAbove(_)
                | Stat::CountIn(_)
                | Stat::Changes
                | Stat::Variety
                | Stat::ModeCount
                | Stat::LongestRunLength
                | Stat::Frequency
        )
    }

    /// Cell `c`'s most frequent class and its count: the least of the classes tied, as they are in
    /// order.
    fn mode(&self, c: usize) -> Option<(u16, f32)> {
        let mut best: Option<(u16, f32)> = None;
        for (class, counts) in self.classes.iter().zip(&self.counts) {
            let n = counts.get(c).copied().unwrap_or(0);
            if n > 0 && best.is_none_or(|(most, _)| n > most) {
                best = Some((n, *class));
            }
        }
        best
    }

    /// The outputs, as columns of cells: one for the statistic (keyed `None`), or, for frequency,
    /// one for each class met, in order, each cell's count of dates in it.
    pub(crate) fn columns(&self, min_share: f64, dates: usize) -> Vec<(Option<f32>, Vec<f32>)> {
        if self.stat != Stat::Frequency {
            return vec![(None, self.finish(min_share, dates))];
        }
        let mask = self.mask(min_share, dates);
        self.classes
            .iter()
            .zip(&self.counts)
            .map(|(class, counts)| (Some(*class), mask.iter().zip(counts).map(|(m, n)| m + f32::from(*n)).collect()))
            .collect()
    }

    /// Each cell's value in a class's column where it never had that class: 0, or none where it
    /// has fewer values than `min_share` of its dates (a count's rule).
    pub(crate) fn mask(&self, min_share: f64, dates: usize) -> Vec<f32> {
        let need = (min_share.clamp(0.0, 1.0) * dates as f64 - 1e-9).ceil().max(1.0) as u32;
        self.n.iter().map(|k| if *k < need && min_share != 0.0 { f32::NAN } else { 0.0 }).collect()
    }
}

/// The middle of `v` (the mean of the two middle values for an even count), reordering it; NaN
/// when empty.
fn median(v: &mut [f32]) -> f64 {
    let n = v.len();
    if n == 0 {
        return f64::NAN;
    }
    let (_, upper, _) = v.select_nth_unstable_by(n / 2, f32::total_cmp);
    let upper = f64::from(*upper);
    if n % 2 == 1 {
        return upper;
    }
    let lower = v[..n / 2].iter().copied().fold(f32::NEG_INFINITY, f32::max);
    (f64::from(lower) + upper) / 2.0
}

/// Whether class `v` is one of countIn's.
fn in_classes(set: &[u64; 4], v: f64) -> bool {
    (0.0..=255.0).contains(&v) && set.get(v as usize / 64).is_some_and(|w| w >> (v as usize % 64) & 1 == 1)
}

/// The most values a summary's outputs hold (cells × outputs): 32 million on the desktop, 8
/// million in the browser, checked before reading when the cube knows its size and as the pieces
/// are read when it doesn't. Its running totals are a piece's at a time and only for the groups
/// whose dates are being read: one year's in a summary by year read one date at a time (those of
/// the dates in flight with several readers), but every month's in one by month. They take 4 bytes
/// a cell for count, 12 for mean, min, max, sum, countAbove and countIn, 16 for changes and the
/// longest run (its class or length) and 20 for std, so a summary by month at the cap holds up to five times its outputs'
/// 4 bytes a value: some 640 MB for std on the desktop. Mode, modeCount, variety and frequency take
/// 4 bytes a cell and 2 more for each class met, the cells × classes of the groups being read at
/// most [`MAX_VALUES`] in all (128 MB of counts; for frequency [`MAX_REDUCED`], its outputs' cap),
/// checked as each slice is placed. Frequency's outputs are a column for each class of each group, all within
/// this cap. A STAC cube is read in pieces whose cells × dates stay within [`MAX_VALUES`], so a long
/// series keeps each piece's totals small.
pub const MAX_REDUCED: u64 = MAX_VALUES / 2;

/// How a summary groups its dates: one output for them all, one for each calendar year, or one for
/// each month of the year across the years (a climatology).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum By {
    All,
    Year,
    Month,
}

/// The order in which first takes a cell's dates: by their clear share of the area (a masked
/// cube's, the clearest first), by date, or latest first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Order {
    Clear,
    Date,
    Latest,
}

/// A summary over time of any cube (#579), prepared on the session and computed anywhere with
/// [`ReduceRun::run`]: the slices folded into running totals as they are read, so a long period
/// takes no more memory than a short one.
pub struct ReduceRun {
    cube: Arc<dyn TimeCube>,
    steps: Vec<usize>,
    stat: Stat,
    min_share: f64,
    /// Each step's group, an index into `groups`.
    group_of: Vec<usize>,
    /// Each group's output name and how many of the steps it has.
    groups: Vec<(String, usize)>,
    /// First's order of the dates.
    order: Order,
}

impl ReduceRun {
    /// About the bytes its outputs hold once made, with their GeoTIFFs: a band for each group and
    /// asset (firstDate's one date for all the assets, as [`ReduceRun::run`] makes them); the most
    /// a run can make ([`MAX_REDUCED`] values) when the cube doesn't know its size, or for
    /// frequency, whose classes aren't known before it is read.
    pub fn output_bytes(&self) -> u64 {
        let per = if self.stat == Stat::FirstDate { 1 } else { self.cube.assets().len().max(1) };
        let slots = (self.groups.len() * per) as u64;
        let cells = self.cube.size().filter(|_| self.stat != Stat::Frequency).map(|(w, h)| (w as u64).saturating_mul(h as u64));
        output_bytes(cells.map_or(MAX_REDUCED, |c| c.saturating_mul(slots).min(MAX_REDUCED)))
    }

    /// The work, for a progress bar: the slices read, every piece's, and the dates' clear shares
    /// when first takes them in that order.
    pub fn total(&self) -> usize {
        self.steps.len() * self.cube.pieces().max(1) + if self.ranks_clear() { self.steps.len() } else { 0 }
    }

    /// Whether the dates are ranked by their clear share, read before the slices.
    fn ranks_clear(&self) -> bool {
        self.stat.picks_first() && self.order == Order::Clear
    }

    /// Each step's rank for first, 0 the first taken: in date order, latest first, or by the clear
    /// share of the area (read here, each date's masks, as many at once as the cube reads slices),
    /// the clearest first and the earliest of those tied.
    fn ranks(&self, cancel: &AtomicBool, done: &AtomicUsize) -> Result<Vec<u32>, String> {
        if self.order != Order::Clear {
            return Ok(self.rank_by(&[]));
        }
        let mut share = vec![0.0f64; self.steps.len()];
        let cube = self.cube.as_ref();
        let steps = &self.steps;
        read_each(cube, steps.len(), cancel, false, &|k| cube.clear_share(steps.get(k).copied().unwrap_or(0), cancel), &mut |k, got| {
            if let Some(s) = share.get_mut(k) {
                *s = got.unwrap_or(0.0);
            }
            count(done);
            Ok(())
        })?;
        Ok(self.rank_by(&share))
    }

    /// Each step's rank for first given the dates' clear shares (`share`, a step's each; read
    /// only for [`Order::Clear`]).
    fn rank_by(&self, share: &[f64]) -> Vec<u32> {
        let date = |k: usize| self.steps.get(k).and_then(|i| self.cube.dates().get(*i)).copied().unwrap_or(f64::NAN);
        let clear = |k: usize| share.get(k).copied().unwrap_or(0.0);
        let mut by: Vec<usize> = (0..self.steps.len()).collect();
        match self.order {
            Order::Date => by.sort_by(|a, b| date(*a).total_cmp(&date(*b))),
            Order::Latest => by.sort_by(|a, b| date(*b).total_cmp(&date(*a))),
            Order::Clear => by.sort_by(|a, b| clear(*b).total_cmp(&clear(*a)).then(date(*a).total_cmp(&date(*b)))),
        }
        let mut rank = vec![0u32; by.len()];
        for (r, k) in by.into_iter().enumerate() {
            rank[k] = u32::try_from(r).unwrap_or(u32::MAX - 1);
        }
        rank
    }

    /// How many dates it reads.
    pub fn dates(&self) -> usize {
        self.steps.len()
    }

    /// Reads the slices piece by piece ([`TimeCube::pieces`]), each folded into its group's
    /// running totals, and puts the pieces' outputs together row by row: a raster for each group
    /// (for frequency, one for each class of each group). `done` counts the slices read; `cancel`
    /// stops it between slices. First and firstDate ask for one group after another, its dates in
    /// rank order (with one group, its best first, alone), and leave out what can't change a cell
    /// ([`ReduceRun::skips`]).
    pub fn run(&self, cancel: &AtomicBool, done: &AtomicUsize) -> Result<Vec<Raster>, String> {
        let mut fold = self.fold()?;
        if self.stat.picks_first() {
            fold.rank = self.ranks(cancel, done)?;
        }
        let cube = self.cube.as_ref();
        for piece in 0..cube.pieces().max(1) {
            // First's: each group's cells' best rank so far, which the readers look at to leave
            // out what can't change a cell. Made with the group's totals and let go with them
            // (once the readers holding it are done); a rank only goes down.
            let best = Best::new(fold.outputs);
            let mut at = PieceFold::new(piece, &fold);
            for wave in self.waves(&fold) {
                // Changes and the longest run compare each date with the one before: read in date order.
                read_each(
                    cube,
                    wave.len(),
                    cancel,
                    self.stat.in_order(),
                    &|j| self.read_asked(self.ask(&fold, &best, wave.get(j).copied().unwrap_or(0)), piece),
                    &mut |j, slice| self.place(&fold, &best, &mut at, wave.get(j).copied().unwrap_or(0), slice, done),
                )?;
            }
            self.end_piece(&mut fold, at)?;
        }
        self.outputs(fold, done)
    }

    /// [`ReduceRun::run`] with callbacks, for the browser, which can't wait for a read (#3883):
    /// the same fold, its dates' clear shares and pieces read one after another through the cube's
    /// reads with callbacks ([`TimeCube::with_callbacks`]), `done` given the outputs. `progress`
    /// counts as `run`'s `done` does. Once `stop` is set nothing more is asked for, and `done` gets
    /// "cancelled". A cube whose slices are had at once is run here, in turn.
    pub fn run_with_callbacks(self: Arc<Self>, stop: Arc<Stop>, progress: Arc<AtomicUsize>, done: Then<Vec<Raster>>) {
        let Some(reads) = self.cube.clone().with_callbacks() else {
            return done(self.run(stop.flag(), &progress));
        };
        let fold = match self.fold() {
            Ok(fold) => fold,
            Err(e) => return done(Err(e)),
        };
        let (run, heard, counted) = (self.clone(), stop.clone(), progress.clone());
        let ranked = reads.clone();
        let then: Then<Vec<u32>> = Box::new(move |rank| match rank {
            Ok(rank) => run.pieces_with_callbacks(ranked, ReduceFold { rank, ..fold }, heard, counted, done),
            Err(e) => done(Err(e)),
        });
        if !(self.stat.picks_first() && self.order == Order::Clear) {
            return then(Ok(self.rank_by(&[])));
        }
        // The dates' clear shares, one after another.
        let share = Arc::new(std::sync::Mutex::new(vec![0.0f64; self.steps.len()]));
        let (run, kept) = (self.clone(), share.clone());
        let heard = stop.clone();
        each_with_callbacks(
            self.steps.len(),
            stop,
            Box::new(move |k, got| {
                let i = run.steps.get(k).copied().unwrap_or(0);
                reads.clone().clear_share(i, heard.clone(), got);
            }),
            Box::new(move |k, got: Option<f64>| {
                if let Some(s) = kept.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_mut(k) {
                    *s = got.unwrap_or(0.0);
                }
                progress.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }),
            Box::new(move |r| {
                let share = std::mem::take(&mut *share.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
                then(r.map(|()| self.rank_by(&share)));
            }),
        );
    }

    /// Every piece read with callbacks, one after another ([`pieces_with_callbacks`]), then the
    /// outputs.
    fn pieces_with_callbacks(
        self: Arc<Self>,
        reads: Arc<dyn CubeCallbacks>,
        fold: ReduceFold,
        stop: Arc<Stop>,
        progress: Arc<AtomicUsize>,
        done: Then<Vec<Raster>>,
    ) {
        let (run, heard, counted) = (self.clone(), stop.clone(), progress.clone());
        pieces_with_callbacks(
            self.cube.pieces().max(1),
            fold,
            stop,
            Box::new(move |piece, fold, then| {
                run.clone().piece_with_callbacks(reads.clone(), fold, piece, heard.clone(), counted.clone(), then)
            }),
            Box::new(move |r| done(r.and_then(|fold| self.outputs(fold, &progress)))),
        );
    }

    /// Piece `piece` read with callbacks ([`ReduceRun::run_with_callbacks`]): its dates in the
    /// order the waiting run asks for them, one after another, each folded as it comes; `done`
    /// given the fold back.
    fn piece_with_callbacks(
        self: Arc<Self>,
        reads: Arc<dyn CubeCallbacks>,
        fold: ReduceFold,
        piece: usize,
        stop: Arc<Stop>,
        progress: Arc<AtomicUsize>,
        done: Then<ReduceFold>,
    ) {
        // The waiting run's waves one after another: its dates in turn.
        let order = Arc::new(self.waves(&fold).concat());
        let best = Arc::new(Best::new(fold.outputs));
        let at = PieceFold::new(piece, &fold);
        let held = Arc::new(std::sync::Mutex::new(Some((fold, at))));
        let take =
            |h: &std::sync::Mutex<Option<(ReduceFold, PieceFold)>>| h.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        let (run, asked, heard, ranks, from, looked) =
            (self.clone(), reads.clone(), stop.clone(), best.clone(), order.clone(), held.clone());
        let (placing, placed, counted, kept) = (self.clone(), best, progress.clone(), held.clone());
        each_with_callbacks(
            order.len(),
            stop.clone(),
            Box::new(move |j, got| {
                let k = from.get(j).copied().unwrap_or(0);
                let ask = match &*looked.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
                    Some((fold, _)) => run.ask(fold, &ranks, k),
                    None => return got(Err("the run ended".into())),
                };
                match ask {
                    Ask::Skip => got(Ok(None)),
                    Ask::Slice(i) => asked.clone().read_slice(i, piece, None, heard.clone(), got),
                    Ask::First(i, ranks, at) => {
                        let decided = move |c: usize| ranks.0.get(c).is_some_and(|r| r.load(Ordering::Relaxed) < at);
                        asked.clone().read_slice(i, piece, Some(Box::new(decided)), heard.clone(), got);
                    }
                }
            }),
            Box::new(move |j, slice| {
                let k = order.get(j).copied().unwrap_or(0);
                let mut g = kept.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let Some((fold, at)) = g.as_mut() else { return Err("the run ended".into()) };
                placing.place(fold, &placed, at, k, slice, &counted)
            }),
            Box::new(move |r| {
                let Some((mut fold, at)) = take(&held) else { return done(Err("the run ended".into())) };
                done(r.and_then(|()| self.end_piece(&mut fold, at)).map(|()| fold));
            }),
        );
    }

    /// The fold's start (#3883): a cube that knows its size is refused before it reads anything.
    fn fold(&self) -> Result<ReduceFold, String> {
        let outputs = self.groups.len();
        // A slot for each band of each group (one band but for "assets"; firstDate's one date for
        // all of them): group `g`'s are `g * per..(g + 1) * per`, folded together so a cell's
        // bands take the same dates.
        let nb = self.cube.assets().len().max(1);
        let per = if self.stat == Stat::FirstDate { 1 } else { nb };
        let slots = outputs * per;
        let whole = self.cube.size().map(|(w, h)| w.saturating_mul(h));
        if let Some(e) = whole.and_then(|cells| too_many_reduced(cells, slots)) {
            return Err(e);
        }
        Ok(ReduceFold {
            rank: Vec::new(),
            skips: self.skips(),
            whole,
            nb,
            per,
            slots,
            outputs,
            frequency: self.stat == Stat::Frequency,
            stitch: Stitch::default(),
            // Each group's columns so far, by class for frequency; and for frequency each group's
            // value where a class is missing, for a class met first in a later piece.
            bands: vec![Vec::new(); slots],
            masks: vec![Vec::new(); slots],
            // The cells of the pieces read so far, for a cube that didn't know its size.
            read_cells: 0,
        })
    }

    /// The steps' places in the waves they are asked for in, for each piece. First's dates are
    /// asked for a group after another, each's in rank order, so the groups open are those of the
    /// dates in flight however the ranks interleave them (one at a time, read in turn), with no
    /// wait between groups; the readers start with the dates likeliest to fill cells. Leaving
    /// dates out with one group, its best-ranked date is read before the rest, so they can be left
    /// out against it rather than read alongside it: over a dry season, the clearest date often
    /// fills every cell. The others' dates are read as asked, in their order.
    fn waves(&self, fold: &ReduceFold) -> Vec<Vec<usize>> {
        let mut order: Vec<usize> = (0..self.steps.len()).collect();
        if self.stat.picks_first() {
            order.sort_by_key(|k| fold.rank.get(*k).copied().unwrap_or(u32::MAX));
            order.sort_by_key(|k| self.group_of.get(*k).copied().unwrap_or(usize::MAX));
        }
        let lead = usize::from(fold.skips && fold.outputs == 1).min(order.len());
        let rest = order.split_off(lead);
        [order, rest].into_iter().filter(|w| !w.is_empty()).collect()
    }

    /// What step `k`'s piece is read as. First's leaves out a date none of whose cells it could
    /// fill: once each of its group's cells holds a better-ranked date's value, an unmasked cube's
    /// date reads nothing (a masked one's is still asked, so that its items' pixels outside their
    /// mask files are counted and said as a read would), and until then the cube leaves out what it
    /// can tell can't fill a cell. The ranks compared, not whether a cell is filled, so a worse
    /// date read first never makes a better one look idle: the outputs are the same whatever order
    /// the dates come in.
    fn ask(&self, fold: &ReduceFold, best: &Best, k: usize) -> Ask {
        let i = self.steps.get(k).copied().unwrap_or(0);
        let ranks = if fold.skips { self.group_of.get(k).and_then(|g| best.of(*g)) } else { None };
        let Some(ranks) = ranks else { return Ask::Slice(i) };
        let at = fold.rank.get(k).copied().unwrap_or(0);
        if !self.cube.masked() && !ranks.0.is_empty() && ranks.0.iter().all(|r| r.load(Ordering::Relaxed) < at) {
            return Ask::Skip;
        }
        Ask::First(i, ranks, at)
    }

    /// A piece asked for ([`ReduceRun::ask`]), read waiting.
    fn read_asked(&self, ask: Ask, piece: usize) -> Result<Option<(Arc<Raster>, usize)>, String> {
        match ask {
            Ask::Skip => Ok(None),
            Ask::Slice(i) => self.cube.slice_of(i, piece),
            Ask::First(i, ranks, at) => {
                self.cube.first_slice_of(i, piece, &|c| ranks.0.get(c).is_some_and(|r| r.load(Ordering::Relaxed) < at))
            }
        }
    }

    /// Step `k`'s piece folded into its group's totals; `done` counts it.
    fn place(
        &self,
        fold: &ReduceFold,
        best: &Best,
        at: &mut PieceFold,
        k: usize,
        slice: Option<(Arc<Raster>, usize)>,
        done: &AtomicUsize,
    ) -> Result<(), String> {
        let (outputs, per, nb) = (fold.outputs, fold.per, fold.nb);
        let g = self.group_of.get(k).copied().filter(|g| *g < outputs).ok_or("a date in no group")?;
        let span = g * per..(g + 1) * per;
        // A date with nothing written (or left out, as it can't change a cell) only lowers
        // the counts.
        if let Some((r, b)) = slice {
            let i = self.steps.get(k).copied().unwrap_or(0);
            let layers: Vec<&[f32]> = (b..b + nb)
                .map(|j| r.bands.get(j).map(|x| x.data.as_slice()).ok_or("the slice has no such band"))
                .collect::<Result<_, _>>()?;
            let vals = layers.first().copied().unwrap_or_default();
            match &at.grid {
                None => {
                    if let Some(e) = too_many_reduced(vals.len(), fold.slots) {
                        return Err(e);
                    }
                    // The median holds every date's value of the piece's cells, each band's.
                    if self.stat == Stat::Median
                        && let Some(e) = too_many_values(vals.len().saturating_mul(nb), self.steps.len())
                    {
                        return Err(e);
                    }
                    at.grid = Some(r.clone());
                }
                Some(first) => off_grid(self.cube.as_ref(), i, first, &r)?,
            }
            let group = at.totals.get_mut(span.clone()).ok_or("a date in no group")?;
            let dates = self.groups.get(g).map_or(0, |(_, d)| *d);
            for slot in group.iter_mut().filter(|t| t.is_none()) {
                *slot = Some(Totals::new(self.stat, vals.len(), dates)?);
            }
            let mut ts: Vec<&mut Totals> = group.iter_mut().flatten().collect();
            let cells = ts.first().map_or(0, |t| t.cells());
            let rank = fold.rank.get(k).copied().unwrap_or(0);
            for t in &mut ts {
                t.at(rank);
            }
            let ranks = match (fold.skips, best.0.get(g)) {
                (true, Some(b)) => {
                    let mut held = b.write().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if held.is_none() {
                        *held = Some(Arc::new(Ranks::new(cells)?));
                    }
                    held.clone()
                }
                _ => None,
            };
            // FirstDate's value: the date's day.
            let day = (self.stat == Stat::FirstDate).then(|| (self.cube.dates().get(i).copied().unwrap_or(f64::NAN) / DAY).floor());
            let nodata = r.nodata.map(|v| v as f32);
            let valued = |v: Option<&f32>| v.is_some_and(|v| v.is_finite() && Some(*v) != nodata);
            // A cell goes in at a date only with a value in every band, so they keep together.
            for c in 0..cells {
                if !layers.iter().all(|l| valued(l.get(c))) {
                    continue;
                }
                match day {
                    Some(day) => ts.iter_mut().for_each(|t| t.add(c, day)),
                    None => {
                        for (t, l) in ts.iter_mut().zip(&layers) {
                            t.add(c, f64::from(l.get(c).copied().unwrap_or(f32::NAN)));
                        }
                    }
                }
                if let Some(b) = ranks.as_ref().and_then(|b| b.0.get(c)) {
                    b.fetch_min(rank, Ordering::Relaxed);
                }
            }
            if let Some(e) = ts.iter().find_map(|t| t.refused()) {
                return Err(e.to_string());
            }
            // The groups being read at once (every month's, by month) share the cap.
            if let Some(e) = classes_over(&at.totals, &at.finished, class_cap(self.stat)) {
                return Err(e);
            }
        }
        let n = at.seen.get_mut(g).ok_or("a date in no group")?;
        *n += 1;
        let dates = self.groups.get(g).map_or(0, |(_, d)| *d);
        if *n >= dates
            && let Some(outs) = finish_group(at.totals.get_mut(span.clone()).unwrap_or_default(), self.min_share, dates, fold.frequency)
        {
            for (out, slot) in outs.into_iter().zip(at.finished.get_mut(span).unwrap_or_default()) {
                *slot = Some(out);
            }
            // Its dates are all read: its ranks go with its totals.
            if let Some(b) = best.0.get(g) {
                *b.write().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            }
            if let Some(e) = classes_over(&at.totals, &at.finished, class_cap(self.stat)) {
                return Err(e);
            }
        }
        count(done);
        Ok(())
    }

    /// A piece's dates all read: each group's outputs for it put below the pieces' before.
    fn end_piece(&self, fold: &mut ReduceFold, at: PieceFold) -> Result<(), String> {
        let PieceFold { piece, grid, mut totals, seen: _, mut finished } = at;
        let (outputs, per, whole, frequency) = (fold.outputs, fold.per, fold.whole, fold.frequency);
        let grid = grid.ok_or("none of the dates in the period has data written")?;
        fold.stitch.check(&grid)?;
        let cells = (grid.width as usize).saturating_mul(grid.height as usize);
        fold.read_cells = fold.read_cells.saturating_add(cells);
        if whole.is_none()
            && let Some(e) = too_many_reduced(fold.read_cells, fold.slots)
        {
            return Err(e);
        }
        let mut pieces = Vec::with_capacity(outputs);
        for g in 0..outputs {
            let dates = self.groups.get(g).map_or(0, |(_, d)| *d);
            let span = g * per..(g + 1) * per;
            let done_before: Vec<_> = finished.get_mut(span.clone()).unwrap_or_default().iter_mut().filter_map(Option::take).collect();
            // A group with no data written in this piece: no values, as its totals would give.
            let outs = if done_before.len() == per {
                done_before
            } else if let Some(outs) = finish_group(totals.get_mut(span.clone()).unwrap_or_default(), self.min_share, dates, frequency) {
                outs
            } else {
                let none = finish(&Totals::new(self.stat, cells, 0)?, self.min_share, dates, frequency);
                vec![none; per]
            };
            pieces.push(outs);
        }
        // Frequency's columns over the whole grid, when the cube knows it, within the outputs' cap
        // before a column of its length is reserved for each class met first in this piece.
        if let Some(whole) = whole {
            let met: usize = pieces
                .iter()
                .flatten()
                .zip(&fold.bands)
                .map(|((columns, _), band)| columns.iter().filter(|(class, _)| !band.iter().any(|(k, _)| k == class)).count())
                .sum();
            let columns = fold.bands.iter().map(Vec::len).sum::<usize>() + met;
            let values = (whole as u64).saturating_mul(columns as u64);
            if values > MAX_REDUCED {
                return Err(format!(
                    "{whole} cells × {columns} classes and groups is {values} values, more than {MAX_REDUCED}: take a smaller area, a coarser cell size or fewer groups"
                ));
            }
        }
        for (g, outs) in pieces.into_iter().enumerate() {
            let span = g * per..(g + 1) * per;
            for ((columns, piece_mask), (band, mask)) in outs
                .into_iter()
                .zip(fold.bands.get_mut(span.clone()).unwrap_or_default().iter_mut().zip(fold.masks.get_mut(span).unwrap_or_default()))
            {
                // Their full length when the cube knows it, so they don't grow by doubling.
                stack_columns(band, mask, columns, &piece_mask, whole)?;
                if let (0, Some(total)) = (piece, whole)
                    && frequency
                {
                    reserve(mask, total)?;
                }
                mask.extend(piece_mask);
            }
        }
        // Frequency's columns are known as they are met: their values within the outputs' cap.
        let columns: usize = fold.bands.iter().map(Vec::len).sum();
        let values = (fold.read_cells as u64).saturating_mul(columns as u64);
        if values > MAX_REDUCED {
            return Err(format!(
                "{} cells × {columns} classes and groups is {values} values, more than {MAX_REDUCED}: take a smaller area, a coarser cell size or fewer groups",
                fold.read_cells
            ));
        }
        fold.stitch.add(grid);
        Ok(())
    }

    /// The run's outputs once every piece is read: a raster for each group (for frequency, one for
    /// each class of each group; with several bands, one a group with a band each).
    fn outputs(&self, fold: ReduceFold, done: &AtomicUsize) -> Result<Vec<Raster>, String> {
        let ReduceFold { stitch, bands, per, .. } = fold;
        let (grid, height) = stitch.whole()?;
        if let Some(e) = self.cube.nothing_read() {
            return Err(e);
        }
        if bands.iter().all(Vec::is_empty) {
            return Err("none of the dates in the period has a class".into());
        }
        done.store(self.total(), Ordering::Relaxed);
        let grid = &grid;
        // Several bands: one raster a group, a band for each asset (drawn as RGB when three).
        if per > 1 {
            let mut slots = bands.into_iter();
            let outputs = self
                .groups
                .iter()
                .enumerate()
                .map(|(g, (name, _))| {
                    let columns: Vec<Vec<f32>> = slots
                        .by_ref()
                        .take(per)
                        .map(|c| c.into_iter().next().map(|(_, b)| b).ok_or_else(|| format!("{name}: a band came out with no values")))
                        .collect::<Result<_, _>>()?;
                    let hint = if per == 3 { raster::ColorHint::Rgb { alpha: false } } else { raster::ColorHint::Gray };
                    let mut r = Raster::new(name.clone(), grid.width, height, columns, grid.transform, grid.crs, None, hint, "Float32")
                        .map_err(|e| e.to_string())?;
                    for (band, asset) in r.bands.iter_mut().zip(self.cube.assets()) {
                        band.name.clone_from(asset);
                    }
                    Ok(with_credits(r, self.credits_of(g)))
                })
                .collect();
            return with_lost(outputs, self.cube.as_ref());
        }
        let outputs = self
            .groups
            .iter()
            .zip(bands)
            .enumerate()
            .flat_map(|(g, ((name, _), columns))| {
                let credits = self.credits_of(g);
                columns.into_iter().map(move |(class, band)| {
                    let name = match class {
                        Some(class) => format!("{name} class {class}"),
                        None => name.clone(),
                    };
                    Raster::new(name, grid.width, height, vec![band], grid.transform, grid.crs, None, raster::ColorHint::Gray, "Float32")
                        .map(|r| with_credits(r, credits.clone()))
                        .map_err(|e| e.to_string())
                })
            })
            .collect();
        let mut outputs = with_lost(outputs, self.cube.as_ref())?;
        if self.stat == Stat::FirstDate {
            name_days(&mut outputs);
        }
        Ok(outputs)
    }

    /// The credits of the layers of group `g`'s dates.
    fn credits_of(&self, g: usize) -> Vec<String> {
        let steps: Vec<usize> = self.steps.iter().zip(&self.group_of).filter(|(_, of)| **of == g).map(|(step, _)| *step).collect();
        self.cube.credits(&steps)
    }

    /// Whether first (or firstDate) leaves out what can't change a cell: a date's piece where each
    /// cell it could fill already holds a better-ranked date's value. Only when a cell needs one
    /// value (`minValid` asks for no more than one of any group's dates), as the dates left out
    /// aren't counted.
    fn skips(&self) -> bool {
        #[cfg(test)]
        if !SKIPS.with(std::cell::Cell::get) {
            return false;
        }
        self.stat.picks_first() && self.groups.iter().all(|(_, dates)| needed(self.min_share, *dates) <= 1)
    }
}

/// Why a summary's outputs, `slots` bands of `cells` cells, are too many values, if they are.
fn too_many_reduced(cells: usize, slots: usize) -> Option<String> {
    let values = (cells as u64).saturating_mul(slots as u64);
    (values > MAX_REDUCED).then(|| {
        format!("{cells} cells × {slots} output bands is {values} values, more than {MAX_REDUCED}: take a smaller area, a coarser cell size or fewer outputs")
    })
}

/// A summary's fold over its pieces (#3883): what stays from one piece to the next, taken by the
/// run waiting ([`ReduceRun::run`]) and with callbacks ([`ReduceRun::run_with_callbacks`]).
struct ReduceFold {
    /// Each step's rank for first ([`ReduceRun::ranks`]); empty for the others.
    rank: Vec<u32>,
    skips: bool,
    /// The whole grid's cells, when the cube knows them.
    whole: Option<usize>,
    nb: usize,
    per: usize,
    slots: usize,
    outputs: usize,
    frequency: bool,
    stitch: Stitch,
    bands: Vec<Columns>,
    masks: Vec<Vec<f32>>,
    read_cells: usize,
}

/// A piece being folded: its grid (its first slice's), each group's totals, made at its first
/// date read and turned into its outputs at its last, and how many of each group's dates are in.
/// Dates are asked for in order: read one at a time they come in order, so a summary by year
/// holds one year's totals at a time; with several readers (a STAC cube's) they come as read, and
/// the groups open are those of the dates in flight, a couple of years' for 16-day composites.
/// First and firstDate ask for a group after another, so they hold those of the dates in flight
/// however their ranks order them. Totals are f64 and the outputs f32, so the order of arrival can
/// move an output's last bit at most, and only then.
struct PieceFold {
    piece: usize,
    grid: Option<Arc<Raster>>,
    totals: Vec<Option<Totals>>,
    seen: Vec<usize>,
    finished: Vec<Option<(Columns, Vec<f32>)>>,
}

impl PieceFold {
    fn new(piece: usize, fold: &ReduceFold) -> PieceFold {
        PieceFold {
            piece,
            grid: None,
            totals: (0..fold.slots).map(|_| None).collect(),
            seen: vec![0; fold.outputs],
            finished: vec![None; fold.slots],
        }
    }
}

/// First's best rank so far of each group's cells in a piece ([`Ranks`]), which the readers look
/// at while the run places dates.
struct Best(Vec<std::sync::RwLock<Option<Arc<Ranks>>>>);

impl Best {
    fn new(groups: usize) -> Best {
        Best((0..groups).map(|_| std::sync::RwLock::new(None)).collect())
    }
    fn of(&self, g: usize) -> Option<Arc<Ranks>> {
        self.0.get(g).and_then(|b| b.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone())
    }
}

/// What a summary asks of a date's piece ([`ReduceRun::ask`]): nothing (it can't change a cell),
/// the piece, or first's piece leaving out the cells a better-ranked date holds.
enum Ask {
    Skip,
    Slice(usize),
    First(usize, Arc<Ranks>, u32),
}

/// A day in milliseconds.
const DAY: f64 = 86_400_000.0;

/// First's best rank so far of each cell of a group's piece, which the readers look at while the
/// run places dates: 4 bytes a cell, reserved first (#1291).
struct Ranks(Vec<AtomicU32>);

impl Ranks {
    fn new(cells: usize) -> Result<Ranks, String> {
        let mut v = Vec::new();
        reserve(&mut v, cells)?;
        v.extend((0..cells).map(|_| AtomicU32::new(u32::MAX)));
        #[cfg(test)]
        OPEN_RANKS.with(|o| o.set((o.get().0 + 1, o.get().1.max(o.get().0 + 1))));
        Ok(Ranks(v))
    }
}

#[cfg(test)]
impl Drop for Ranks {
    fn drop(&mut self) {
        OPEN_RANKS.with(|o| o.set((o.get().0.saturating_sub(1), o.get().1)));
    }
}

#[cfg(test)]
thread_local! {
    /// Whether first leaves out what can't change a cell, for a test to compare with it off.
    pub(crate) static SKIPS: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// The values a cell needs among `dates` dates for a summary's value, `min_share` of them (at
/// least one).
fn needed(min_share: f64, dates: usize) -> u32 {
    (min_share.clamp(0.0, 1.0) * dates as f64 - 1e-9).ceil().max(1.0) as u32
}

/// The most names firstDate's layers hold in all: a band's names are indexed by day, each date
/// taking the days since 1970 up to it (about 20,000 in 2025), some 24 bytes each.
pub(crate) const MAX_DATE_NAMES: usize = 2_000_000;

/// FirstDate's legends: each layer's dates named ([`day_names`]), in turn while their names keep
/// within [`MAX_DATE_NAMES`]; the layers past it keep their days unnamed, said on the first.
fn name_days(outputs: &mut [Raster]) {
    let (mut held, mut unnamed) = (0usize, 0usize);
    for r in outputs.iter_mut() {
        let Some(b) = r.bands.first_mut() else { continue };
        let names = day_names(&b.data);
        if held + names.len() <= MAX_DATE_NAMES {
            held += names.len();
            b.classes = names;
        } else {
            unnamed += 1;
        }
    }
    let all = outputs.len();
    if unnamed > 0
        && let Some(first) = outputs.first_mut()
    {
        first.lost.push(rustgis_data::loss::Note::loss(
            rustgis_data::loss::LossCode::DroppedOverLimit,
            format!(
                "{unnamed} of the {all} date layers keep their dates unnamed, drawn as a stretch of days since 1970-01-01: naming them all would take more than {MAX_DATE_NAMES} names"
            ),
        ));
    }
}

/// FirstDate's classes, by value: each day held (days since 1970-01-01) named by its date, the
/// others unnamed; a day before 1970 (or after about 3000) is left unnamed, its number its label.
fn day_names(days: &[f32]) -> Vec<String> {
    let last = 376_200.0;
    let held: std::collections::BTreeSet<u32> =
        days.iter().filter(|d| d.is_finite() && **d >= 0.0 && **d <= last && d.fract() == 0.0).map(|d| *d as u32).collect();
    let Some(&top) = held.last() else { return Vec::new() };
    let mut names = vec![String::new(); top as usize + 1];
    for d in held {
        if let Some(n) = names.get_mut(d as usize) {
            *n = rustgis_data::time::format(f64::from(d) * DAY, "YYYY-MM-DD");
        }
    }
    names
}

/// A group's outputs, as columns of cells: one keyed `None`, or frequency's one for each class.
type Columns = Vec<(Option<f32>, Vec<f32>)>;

/// A group's columns from its totals, and for frequency the value of a class it didn't meet.
fn finish(t: &Totals, min_share: f64, dates: usize, frequency: bool) -> (Columns, Vec<f32>) {
    let mask = if frequency { t.mask(min_share, dates) } else { Vec::new() };
    (t.columns(min_share, dates), mask)
}

/// A group's slots' columns (a slot for each band), their totals taken: `None` when the group has
/// none yet. Several bands' median is taken whole ([`median_of_dates`]).
fn finish_group(slots: &mut [Option<Totals>], min_share: f64, dates: usize, frequency: bool) -> Option<Vec<(Columns, Vec<f32>)>> {
    let ts: Vec<Totals> = slots.iter_mut().filter_map(Option::take).collect();
    if ts.is_empty() {
        return None;
    }
    if ts.len() > 1 && ts.first().is_some_and(|t| t.stat == Stat::Median) {
        return Some(median_of_dates(&ts, min_share, dates).into_iter().map(|b| (vec![(None, b)], Vec::new())).collect());
    }
    Some(ts.iter().map(|t| finish(t, min_share, dates, frequency)).collect())
}

/// Several bands' median (`ts`, a band each over the same cells, each cell's values of the same
/// dates in the same order): each cell's bands from one date, the one whose bands' sum is the
/// middle (the lower of the two for an even count; ties by the bands' values), so a cell is
/// one date's pixel rather than each band's own middle, which can mix dates into a colour no
/// date had.
fn median_of_dates(ts: &[Totals], min_share: f64, dates: usize) -> Vec<Vec<f32>> {
    let need = (min_share.clamp(0.0, 1.0) * dates as f64 - 1e-9).ceil().max(1.0) as u32;
    let Some(t0) = ts.first() else { return Vec::new() };
    let per = t0.per;
    let mut out: Vec<Vec<f32>> = ts.iter().map(|_| Vec::with_capacity(t0.n.len())).collect();
    let mut keys: Vec<(f64, usize)> = Vec::new();
    for (c, k) in t0.n.iter().enumerate() {
        let value = |t: &Totals, j: usize| t.values.get(c * per + j).copied().unwrap_or(f32::NAN);
        keys.clear();
        if *k >= need {
            keys.extend((0..(*k as usize).min(per)).map(|j| (ts.iter().map(|t| f64::from(value(t, j))).sum(), j)));
        }
        let pick = keys.len().checked_sub(1).map(|n| n / 2).map(|m| {
            let by = |a: &(f64, usize), b: &(f64, usize)| {
                a.0.total_cmp(&b.0).then_with(|| {
                    ts.iter().map(|t| value(t, a.1).total_cmp(&value(t, b.1))).find(|o| o.is_ne()).unwrap_or(std::cmp::Ordering::Equal)
                })
            };
            keys.select_nth_unstable_by(m, by).1.1
        });
        for (o, t) in out.iter_mut().zip(ts) {
            o.push(pick.map_or(f32::NAN, |j| value(t, j)));
        }
    }
    out
}

/// The most cells × classes the groups being read count at once: [`MAX_VALUES`], or for frequency,
/// whose classes are each an output column, the outputs' cap [`MAX_REDUCED`], so it is refused
/// before its counts and columns are made rather than after.
fn class_cap(stat: Stat) -> u64 {
    if stat == Stat::Frequency { MAX_REDUCED } else { MAX_VALUES }
}

/// Why the class counts of the groups being read (`totals`) are too many: more than `cap` cells ×
/// classes in all, including columns retained by completed groups.
fn classes_over(totals: &[Option<Totals>], finished: &[Option<(Columns, Vec<f32>)>], cap: u64) -> Option<String> {
    let completed = finished
        .iter()
        .flatten()
        .flat_map(|(columns, _)| columns.iter())
        .map(|(_, values)| values.len() as u64)
        .fold(0u64, u64::saturating_add);
    let held = totals.iter().flatten().map(Totals::held).fold(completed, u64::saturating_add);
    (held > cap).then(|| {
        format!(
            "{held} cells × classes across the groups being read, more than {cap}: take a smaller area, a coarser cell size, or a group by year rather than by month"
        )
    })
}

/// Puts a piece's columns under a group's so far, by key: a class the piece didn't meet gets the
/// piece's `piece_mask`, and one met first in this piece the pieces' before it (`mask`). A column
/// made here takes its full length, `whole` cells, when the cube knows it.
fn stack_columns(outs: &mut Columns, mask: &[f32], columns: Columns, piece_mask: &[f32], whole: Option<usize>) -> Result<(), String> {
    let order = |a: &Option<f32>, b: &Option<f32>| match (a, b) {
        (Some(a), Some(b)) => a.total_cmp(b),
        _ => a.is_some().cmp(&b.is_some()),
    };
    let before = outs.first().map_or(mask.len(), |(_, b)| b.len());
    for (key, column) in columns {
        match outs.binary_search_by(|(k, _)| order(k, &key)) {
            Ok(at) => {
                if let Some((_, b)) = outs.get_mut(at) {
                    b.extend(column);
                }
            }
            Err(at) => {
                let mut b = Vec::new();
                reserve(&mut b, whole.unwrap_or(0).max(mask.len() + column.len()))?;
                b.extend_from_slice(mask);
                b.extend(column);
                outs.insert(at, (key, b));
            }
        }
    }
    for (_, b) in outs.iter_mut() {
        if b.len() == before {
            b.extend_from_slice(piece_mask);
        }
    }
    Ok(())
}

/// Room for `cells` more values in `v`, reserved first: outputs the machine can't hold are an
/// error, not a crash (#1291).
fn reserve<T>(v: &mut Vec<T>, cells: usize) -> Result<(), String> {
    v.try_reserve_exact(cells).map_err(|_| format!("not enough memory for the values of {cells} cells"))
}

/// Prepares `cube.reduce`: the cube, the statistic, and the dates of the period (and months)
/// asked for, in their groups.
pub fn reduce_start(s: &mut Session, p: &Value) -> Result<ReduceRun, String> {
    let ask = reduce_ask(p)?;
    let cube = cube_from(s, &ask.p, SUMMARY)?.into();
    ask.run_of(cube)
}

/// [`reduce_start`] with callbacks (#3883): a STAC collection's cube built with callbacks
/// ([`cube_with_callbacks`]), `done` given the run and what building it had to say.
pub fn reduce_start_with_callbacks(s: &mut Session, p: &Value, stop: Arc<Stop>, done: Then<(ReduceRun, Vec<(String, bool)>)>) {
    match reduce_asked(s, p) {
        Ok(asked) => told(done, |said, done| asked.start(stop, said, done)),
        Err(e) => done(Err(e)),
    }
}

/// `cube.reduce` asked for (#3883): its parameters and what its cube reads from the session, read
/// before anything else is, so the run can start later without the session.
pub(crate) struct ReduceAsked {
    ask: ReduceAsk,
    cube: CubeAsked,
}

/// Reads `cube.reduce`'s parameters and asks for its cube ([`cube_asked`]).
pub(crate) fn reduce_asked(s: &mut Session, p: &Value) -> Result<ReduceAsked, String> {
    let ask = reduce_ask(p)?;
    let p = ask.p.clone();
    Ok(ReduceAsked { cube: cube_asked(s, &p, SUMMARY)?, ask })
}

impl ReduceAsked {
    /// Builds the cube with callbacks: `done` given the run, what building it says put in `said` as
    /// it is said, so a build that then fails keeps it.
    pub(crate) fn start(self, stop: Arc<Stop>, said: Said, done: Then<ReduceRun>) {
        let ask = self.ask;
        self.cube.build(stop, said, Box::new(move |r| done(r.and_then(|cube| ask.run_of(cube)))));
    }

    /// Builds the cube and runs the summary with callbacks ([`ReduceRun::run_with_callbacks`]):
    /// once the run is had, `planned` set to its steps and the bytes its layers will hold; `progress`
    /// counted as it reads.
    pub(crate) fn run_with_callbacks(self, stop: Arc<Stop>, progress: Arc<AtomicUsize>, planned: Arc<Planned>, done: Then<Ran>) {
        let heard = stop.clone();
        self.start(
            stop,
            planned.said.clone(),
            Box::new(move |r| match r {
                Err(e) => done(Err(e)),
                Ok(run) => {
                    if let Err(e) = planned.known(run.total(), run.output_bytes()) {
                        return done(Err(e));
                    }
                    let dates = run.dates();
                    Arc::new(run).run_with_callbacks(heard, progress, Box::new(move |out| done(out.map(|rasters| (rasters, dates)))));
                }
            }),
        );
    }
}

/// `cube.reduce`'s parameters, read before its cube.
struct ReduceAsk {
    /// The parameters, with a catalogue entry's ([`with_entry`](super::cube_catalog::with_entry)).
    p: Value,
    stat: Stat,
    min_share: f64,
    by: By,
    order: Option<Order>,
}

/// Reads `cube.reduce`'s parameters: the statistic, the groups and first's order checked.
fn reduce_ask(p: &Value) -> Result<ReduceAsk, String> {
    let merged = super::cube_catalog::with_entry(p)?;
    let p: &Value = &merged;
    let stat = Stat::parse(p)?;
    // Several bands keep a cell's bands together: from the same dates (mean), or one date's.
    if p.get("assets").is_some_and(|a| !a.is_null()) && !matches!(stat, Stat::Mean | Stat::Median | Stat::First | Stat::FirstDate) {
        return Err(format!(
            "assets takes mean, median, first or firstDate, which keep each cell's bands of the same dates, not {}: give one \"asset\" for it",
            stat.code()
        ));
    }
    let min_share = min_share(p)?;
    let by = match ps(p, "by").map(str::trim) {
        None | Some("") => By::All,
        Some(x) if x.eq_ignore_ascii_case("all") => By::All,
        Some(x) if x.eq_ignore_ascii_case("year") => By::Year,
        Some(x) if x.eq_ignore_ascii_case("month") => By::Month,
        Some(x) => return Err(format!("by is all, year or month, not {x}")),
    };
    // First's order, checked before the cube is read; a masked cube's dates by clear share by default.
    let order = match p.get("order").filter(|v| !v.is_null()) {
        None => None,
        Some(_) if !stat.picks_first() => {
            return Err(format!("order is first's and firstDate's (which date a cell takes first), not {}'s", stat.code()));
        }
        Some(v) => Some(match v.as_str().map(str::trim) {
            Some(x) if x.eq_ignore_ascii_case("clear") => Order::Clear,
            Some(x) if x.eq_ignore_ascii_case("date") => Order::Date,
            Some(x) if x.eq_ignore_ascii_case("-date") => Order::Latest,
            _ => return Err(format!("order is clear, date or -date, not {v}")),
        }),
    };
    Ok(ReduceAsk { p: merged.into_owned(), stat, min_share, by, order })
}

impl ReduceAsk {
    /// The run over `cube`: first's order settled, the dates checked and put in their groups.
    fn run_of(self, cube: Arc<dyn TimeCube>) -> Result<ReduceRun, String> {
        let ReduceAsk { p, stat, min_share, by, order } = self;
        let p = &p;
        let order = match order {
            Some(Order::Clear) if !cube.masked() => {
                return Err("order clear ranks the dates by the share of the area their mask lets through: give \"mask\"".into());
            }
            Some(o) => o,
            None if cube.masked() => Order::Clear,
            None => Order::Date,
        };
        let mut steps = steps(cube.dates(), cube.period(), p)?;
        let date = |i: usize| cube.dates().get(i).copied().unwrap_or(f64::NAN);
        // Changes and runs are counted from each date to the next: the dates in order, which a Zarr
        // axis out of order doesn't give.
        if stat.in_order() {
            steps.sort_by(|x, y| date(*x).total_cmp(&date(*y)));
        }
        // A date that can't be read would go to no year or month: said, not put in a group of its own.
        if let Some(&i) = steps.iter().find(|&&i| !date(i).is_finite()) {
            return Err(format!("the cube's date {} can't be read: give the dates (\"dates\")", i + 1));
        }
        let part = |i: usize, f: &str| rustgis_data::time::format(date(i), f).parse::<u32>().unwrap_or(0);
        // Each step's group: its calendar year, its month, or the one group.
        let keys: Vec<u32> = steps
            .iter()
            .map(|&i| match by {
                By::All => 0,
                By::Year => part(i, "YYYY"),
                By::Month => part(i, "MM"),
            })
            .collect();
        let mut found: Vec<u32> = keys.clone();
        found.sort_unstable();
        found.dedup();
        let group_of: Vec<usize> = keys.iter().map(|k| found.binary_search(k).unwrap_or(0)).collect();
        // The outputs' names: the cube's label, the statistic and the period, or the name given.
        let day = |i: usize| rustgis_data::time::format(date(i), "YYYY-MM-DD");
        // The earliest and the latest date, which a Zarr axis out of order doesn't put first and last.
        let earliest = steps.iter().copied().min_by(|x, y| date(*x).total_cmp(&date(*y)));
        let latest = steps.iter().copied().max_by(|x, y| date(*x).total_cmp(&date(*y)));
        let (a, z) = (earliest.unwrap_or(0), latest.unwrap_or(0));
        let months = months(p)?;
        let season = if months.is_empty() {
            String::new()
        } else {
            format!(" (months {})", months.iter().map(u32::to_string).collect::<Vec<_>>().join(","))
        };
        let given = ps(p, "name")
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(|n| super::within("name", "the outputs' name", n, 200))
            .transpose()?;
        let base = format!("{} {}", cube.label(), stat.code());
        let groups = found
            .iter()
            .map(|&key| {
                let name = match (by, &given) {
                    (By::All, Some(n)) => n.clone(),
                    (By::All, None) => format!("{base} {}–{}{season}", day(a), day(z)),
                    (By::Year, Some(n)) => format!("{n} {key}"),
                    (By::Year, None) => format!("{base} {key}{season}"),
                    (By::Month, Some(n)) => format!("{n} month {key:02}"),
                    (By::Month, None) => format!("{base} {}–{} month {key:02}", part(a, "YYYY"), part(z, "YYYY")),
                };
                (name, keys.iter().filter(|k| **k == key).count())
            })
            .collect();
        Ok(ReduceRun { cube, steps, stat, min_share, group_of, groups, order })
    }
}

/// `cube.reduce`: the summary worked out on a read's thread, or computed here (blocking), its
/// progress told where only a shell waits on it (`rustgis-cli run`); its layers added, each kept in
/// the project as a GeoTIFF.
fn reduce_cmd(s: &mut Session, p: &Value) -> CmdResult {
    // A summary the app worked out off the frame (the web app's, #3883): added if it is still
    // kept, never worked out again here.
    if let Some(added) = ran_added(s, "cube.reduce", p) {
        return added;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(added) = Worked::land(s, SUMMARISING) {
        return added;
    }
    // A plugin's command the app runs reads a STAC collection off the frame (#3183).
    if let Some(left) = super::plugins::summary::left(s, "cube.reduce", p, |s| {
        // Where the app has no thread to wait on (the browser), run with callbacks once kept.
        if s.cubes_with_callbacks {
            let asked = reduce_asked(s, p)?;
            return Ok(super::plugins::summary::Work::with_callbacks(move |stop, progress, planned, done| {
                asked.run_with_callbacks(stop, progress, planned, done)
            }));
        }
        let run = reduce_start(s, p)?;
        Ok(super::plugins::summary::Work::new(run.total(), run.dates(), run.output_bytes(), move |cancel, done| run.run(cancel, done)))
    }) {
        return left;
    }
    // Asked for directly in the web app, a collection's is read with callbacks, the call answering
    // that it is pending (#3883).
    if let Some(pending) = super::plugins::summary::direct(s, "cube.reduce", p, |s| {
        let asked = reduce_asked(s, p)?;
        Ok(super::plugins::summary::Work::with_callbacks(move |stop, progress, planned, done| {
            asked.run_with_callbacks(stop, progress, planned, done)
        }))
    }) {
        return pending;
    }
    let run = reduce_start(s, p)?;
    let rasters = run_here(s.long_runs, "cube.reduce", run.total(), |cancel, done| run.run(cancel, done))?;
    let added = add_outputs(s, rasters, run.dates());
    told_end(s.long_runs, "cube.reduce", added)
}

/// The executor's pure precedence, shared before either planning or I/O-capable cube assembly.
#[derive(Clone, Copy)]
enum CubeChoice<'a> {
    Layers(&'a Value),
    Collection,
    Zarr { layer: Option<u32> },
    Bands(u32),
}
/// Purely chooses layer-array, STAC, Zarr or primary-band precedence; it never opens a source.
fn cube_choice<'a>(input: &impl super::InputSource, p: &'a Value) -> Result<CubeChoice<'a>, String> {
    let context = input.input_context();
    let s = &context;
    let given = |k| p.get(k).is_some_and(|v| !v.is_null());
    if let Some(layers) = p.get("layers").filter(|v| !v.is_null()) {
        return Ok(CubeChoice::Layers(layers));
    }
    if given("collection") {
        return Ok(CubeChoice::Collection);
    }
    if given("path") || given("url") {
        return Ok(CubeChoice::Zarr { layer: None });
    }
    let id = s.layer_id(p)?;
    let zarr = s.map().layer(id).and_then(|l| l.raster.as_ref()).is_some_and(rustgis_map::RasterLayer::is_zarr);
    Ok(if zarr { CubeChoice::Zarr { layer: Some(id) } } else { CubeChoice::Bands(id) })
}
/// Binds the chosen in-project cube inputs and leaves explicit external locations in frozen parameters.
fn cube_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let s = input;
    let ids = match cube_choice(input, p)? {
        CubeChoice::Layers(list) => list
            .as_array()
            .ok_or("layers is a list of raster layers")?
            .iter()
            .map(|v| s.layer_id(&json!({"layer":v})))
            .collect::<Result<Vec<_>, _>>()?,
        CubeChoice::Zarr { layer: Some(id) } | CubeChoice::Bands(id) => vec![id],
        CubeChoice::Collection | CubeChoice::Zarr { layer: None } => Vec::new(),
    };
    Ok(super::Inputs::layers(ids.iter().filter_map(|id| s.map().layer(*id)).map(|l| (s.map(), l))))
}

#[cfg(test)]
mod tests {
    /// A trend or summary read for a catalog entry gone from the list by the time it lands is
    /// still the one landed; a fresh request looks the entry up.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_landing_trend_does_not_look_its_entry_up_again() {
        let mut s = crate::Session::new(crate::Project::default());
        let p = serde_json::json!({"cube": "no-such-entry", "stat": "mean"});
        for (command, name) in [("cube.trend", super::TRENDING), ("cube.reduce", super::SUMMARISING)] {
            assert!(super::open_login(&mut s, &p).is_err(), "{command}");
            let read = super::Worked { made: Err("what was read".into()), said: Vec::new() };
            let why = super::super::reads::taking(&mut s, name, read, |s| s.run(command, &p)).unwrap_err();
            assert_eq!(why, "what was read", "{command}");
        }
    }

    /// Things read one after another with callbacks (#3883): each placed in turn whether answered
    /// at once or later on another thread, 100,000 answered at once without the stack growing, and
    /// none asked for once cancelled, the run ending as cancelled.
    #[test]
    fn reads_with_callbacks_are_placed_in_turn_and_heard_cancelled() {
        use super::{Stop, Then, each_with_callbacks};
        use std::sync::{Arc, Mutex, mpsc};
        let run = |count: usize, later: bool, stop_at: Option<usize>| {
            let stop = Arc::new(Stop::default());
            let (asked, placed) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
            let (a, p, heard) = (asked.clone(), placed.clone(), stop.clone());
            let (tx, rx) = mpsc::channel();
            each_with_callbacks(
                count,
                stop,
                Box::new(move |k, got: Then<usize>| {
                    a.lock().unwrap().push(k);
                    if stop_at == Some(k) {
                        heard.cancel();
                    }
                    if later {
                        std::thread::Builder::new().spawn(move || got(Ok(k * 2))).unwrap();
                    } else {
                        got(Ok(k * 2));
                    }
                }),
                Box::new(move |k, v| {
                    p.lock().unwrap().push((k, v));
                    Ok(())
                }),
                Box::new(move |r| tx.send(r).unwrap()),
            );
            // test-wait: the answers given on threads of their own
            let r = rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap();
            (r, asked.lock().unwrap().clone(), placed.lock().unwrap().clone())
        };
        for later in [false, true] {
            let (r, asked, placed) = run(50, later, None);
            assert_eq!(r, Ok(()));
            assert_eq!(asked, (0..50).collect::<Vec<_>>());
            assert_eq!(placed, (0..50).map(|k| (k, k * 2)).collect::<Vec<_>>());
            // Cancelled while the third is read: it is placed, none is asked for after it.
            let (r, asked, placed) = run(50, later, Some(2));
            assert_eq!(r, Err("cancelled".to_string()));
            assert_eq!(asked, vec![0, 1, 2]);
            assert_eq!(placed.len(), 3);
        }
        let (r, asked, _) = run(100_000, false, None);
        assert_eq!((r, asked.len()), (Ok(()), 100_000));
    }

    /// A summary of many pieces read with callbacks, each read answered at once (cached files, or
    /// none meeting the area), takes them one after another without nesting each piece in the one
    /// before (#3883): the stack doesn't grow with the pieces, and every cell comes out.
    #[test]
    fn many_pieces_answered_at_once_are_taken_in_turn() {
        use super::{CubeCallbacks, Order, Stat, Stop, Then};
        use std::sync::Arc;
        use std::sync::atomic::AtomicUsize;
        const DATES: [f64; 2] = [0.0, super::DAY];
        const PIECES: usize = 20_000;
        /// Two dates of a column of 20,000 cells, a piece a cell, its value the date's.
        struct Tall;
        impl Tall {
            fn piece(i: usize, piece: usize) -> Result<Option<(Arc<super::Raster>, usize)>, String> {
                let t = rustgis_data::raster::GeoTransform {
                    origin_x: 0.0,
                    origin_y: PIECES as f64 - piece as f64,
                    pixel_width: 1.0,
                    pixel_height: -1.0,
                };
                let r = super::Raster::new(
                    "s",
                    1,
                    1,
                    vec![vec![i as f32 + 1.0]],
                    t,
                    rustgis_data::raster::Crs::LonLat,
                    None,
                    super::raster::ColorHint::Gray,
                    "Float32",
                )
                .map_err(|e| e.to_string())?;
                Ok(Some((Arc::new(r), 0)))
            }
        }
        impl super::TimeCube for Tall {
            fn dates(&self) -> &[f64] {
                &DATES
            }
            fn label(&self) -> String {
                "tall".into()
            }
            fn pieces(&self) -> usize {
                PIECES
            }
            fn slice(&self, i: usize) -> Result<Option<(Arc<super::Raster>, usize)>, String> {
                Tall::piece(i, 0)
            }
            fn slice_of(&self, i: usize, piece: usize) -> Result<Option<(Arc<super::Raster>, usize)>, String> {
                Tall::piece(i, piece)
            }
            fn with_callbacks(self: Arc<Self>) -> Option<Arc<dyn CubeCallbacks>> {
                Some(self)
            }
        }
        impl CubeCallbacks for Tall {
            fn read_slice(
                self: Arc<Self>,
                i: usize,
                piece: usize,
                _: Option<Box<dyn Fn(usize) -> bool + Send + Sync>>,
                _: Arc<Stop>,
                done: Then<Option<(Arc<super::Raster>, usize)>>,
            ) {
                done(Tall::piece(i, piece));
            }
            fn clear_share(self: Arc<Self>, _: usize, _: Arc<Stop>, done: Then<Option<f64>>) {
                done(Ok(None));
            }
        }
        let run = Arc::new(super::ReduceRun {
            cube: Arc::new(Tall),
            steps: vec![0, 1],
            stat: Stat::Mean,
            min_share: 0.0,
            group_of: vec![0; 2],
            groups: vec![("tall".into(), 2)],
            order: Order::Date,
        });
        let (tx, rx) = std::sync::mpsc::channel();
        // On a thread of a small stack: a piece nested in the one before would overflow it.
        std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(move || run.run_with_callbacks(Arc::default(), Arc::new(AtomicUsize::new(0)), Box::new(move |r| tx.send(r).unwrap())))
            .unwrap()
            .join()
            .unwrap();
        let out = rx.recv().unwrap().unwrap();
        assert_eq!((out[0].width, out[0].height), (1, PIECES as u32));
        assert!(out[0].bands[0].data.iter().all(|v| *v == 1.5), "the mean of 1 and 2 in every cell");
    }

    /// Frequency over a cube that knows its size refuses its classes over the whole grid past the
    /// outputs' cap once a piece has met them, before a column the grid's length is reserved for
    /// each: not once the cells read reach the cap, pieces later.
    #[test]
    fn frequency_refuses_its_classes_over_the_whole_grid_before_reserving_them() {
        use super::{Order, Stat};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize};
        const DATES: [f64; 2] = [0.0, super::DAY];
        /// Two dates of 20 million cells, in pieces of a row of 1,000; each row holds classes 1 and 2.
        struct Big;
        impl super::TimeCube for Big {
            fn dates(&self) -> &[f64] {
                &DATES
            }
            fn label(&self) -> String {
                "big".into()
            }
            fn pieces(&self) -> usize {
                2
            }
            fn size(&self) -> Option<(usize, usize)> {
                Some((1000, 20_000))
            }
            fn slice(&self, i: usize) -> Result<Option<(Arc<super::Raster>, usize)>, String> {
                self.slice_of(i, 0)
            }
            fn slice_of(&self, _: usize, piece: usize) -> Result<Option<(Arc<super::Raster>, usize)>, String> {
                let cells = (0..1000).map(|c| (c % 2) as f32 + 1.0).collect();
                let t = rustgis_data::raster::GeoTransform {
                    origin_x: 0.0,
                    origin_y: 20_000.0 - piece as f64,
                    pixel_width: 1.0,
                    pixel_height: -1.0,
                };
                let r = super::Raster::new(
                    "s",
                    1000,
                    1,
                    vec![cells],
                    t,
                    rustgis_data::raster::Crs::LonLat,
                    None,
                    super::raster::ColorHint::Gray,
                    "Float32",
                )
                .map_err(|e| e.to_string())?;
                Ok(Some((Arc::new(r), 0)))
            }
        }
        let run = super::ReduceRun {
            cube: Arc::new(Big),
            steps: vec![0, 1],
            stat: Stat::Frequency,
            min_share: 0.0,
            group_of: vec![0; 2],
            groups: vec![("big".into(), 2)],
            order: Order::Date,
        };
        let done = AtomicUsize::new(0);
        let e = run.run(&AtomicBool::new(false), &done).err().unwrap_or_default();
        assert!(e.starts_with("20000000 cells × 2 classes and groups is 40000000 values"), "{e}");
        assert_eq!(done.load(std::sync::atomic::Ordering::SeqCst), 2, "refused once the first piece is read");
    }

    /// First and firstDate over a cube whose readers deliver the dates out of rank order (the
    /// best date's read the slowest): the same outputs as read one at a time, a date left out
    /// once every cell holds a better one, and the progress bar's total reached.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn first_is_the_same_whatever_order_the_dates_come_in() {
        use super::{Order, Stat};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
        use std::sync::{Arc, Mutex};
        const DATES: [f64; 4] = [0.0, super::DAY, 2.0 * super::DAY, 3.0 * super::DAY];
        /// Four dates of 3 × 1 cells: the first has a value in cells 0 and 1, the second in 1 and
        /// 2, the third everywhere, the fourth in cell 2; date i's values 10 (i + 1) plus the cell.
        struct Cube {
            readers: usize,
            read: Arc<Mutex<Vec<usize>>>,
        }
        impl super::TimeCube for Cube {
            fn dates(&self) -> &[f64] {
                &DATES
            }
            fn label(&self) -> String {
                "stub".into()
            }
            fn readers(&self) -> usize {
                self.readers
            }
            fn slice(&self, i: usize) -> Result<Option<(Arc<super::Raster>, usize)>, String> {
                // The earlier the date, the slower: with several readers the later come first.
                if self.readers > 1 {
                    std::thread::sleep(std::time::Duration::from_millis(40 * (3 - i as u64))); // test-wait: the later dates read first
                }
                self.read.lock().unwrap().push(i);
                let (v, n) = ((10 * (i + 1)) as f32, f32::NAN);
                let cells = [[v, v + 1.0, n], [n, v + 1.0, v + 2.0], [v, v + 1.0, v + 2.0], [n, n, v + 2.0]][i].to_vec();
                let t = rustgis_data::raster::GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
                let r = super::Raster::new(
                    "s",
                    3,
                    1,
                    vec![cells],
                    t,
                    rustgis_data::raster::Crs::LonLat,
                    None,
                    super::raster::ColorHint::Gray,
                    "Float32",
                )
                .map_err(|e| e.to_string())?;
                Ok(Some((Arc::new(r), 0)))
            }
        }
        // The output's cells and the dates read.
        let run = |readers: usize, stat: Stat, order: Order| {
            let read = Arc::new(Mutex::new(Vec::new()));
            let run = super::ReduceRun {
                cube: Arc::new(Cube { readers, read: read.clone() }),
                steps: vec![0, 1, 2, 3],
                stat,
                min_share: 0.0,
                group_of: vec![0; 4],
                groups: vec![("stub".into(), 4)],
                order,
            };
            let done = AtomicUsize::new(0);
            let out = run.run(&AtomicBool::new(false), &done).unwrap();
            assert_eq!(done.load(SeqCst), run.total(), "the progress bar's total");
            let mut read = read.lock().unwrap().clone();
            read.sort_unstable();
            (out[0].bands[0].data.clone(), read)
        };
        for order in [Order::Date, Order::Latest] {
            let (one, read) = run(1, Stat::First, order);
            assert_eq!(one, run(4, Stat::First, order).0, "{order:?}");
            let (dates, _) = run(1, Stat::FirstDate, order);
            assert_eq!(dates, run(4, Stat::FirstDate, order).0, "{order:?}");
            if order == Order::Date {
                // The first two dates fill every cell: the third and fourth are left out.
                assert_eq!(one, [10.0, 11.0, 22.0]);
                assert_eq!(dates, [0.0, 0.0, 1.0]);
                assert_eq!(read, [0, 1]);
            } else {
                // The fourth, then the third, fill every cell: the others are left out.
                assert_eq!(one, [30.0, 31.0, 42.0]);
                assert_eq!(dates, [2.0, 2.0, 3.0]);
                assert_eq!(read, [2, 3]);
            }
        }
    }

    /// A named band's values come back distinct and in order, however many cells hold them, and
    /// no more than one past what a Unique Values renderer draws.
    #[test]
    fn class_values_are_the_distinct_values_up_to_the_renderers_limit() {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let t = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
        let named = |cells: Vec<f32>| {
            let mut r = Raster::new("d", cells.len() as u32, 1, vec![cells], t, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
            r.bands[0].classes = vec!["a".into()];
            r
        };
        let few: Vec<f32> = (0..3000).map(|c| [20.0, -1.0, 5.0, f32::NAN][c % 4]).collect();
        assert_eq!(super::class_values(&named(few)), [-1.0, 5.0, 20.0]);
        let max = rustgis_map::raster::MAX_UNIQUE_VALUES;
        let many: Vec<f32> = (0..max * 4).map(|c| c as f32).collect();
        assert_eq!(super::class_values(&named(many)).len(), max + 1);
        let mut unnamed = named(vec![1.0, 2.0]);
        unnamed.bands[0].classes.clear();
        assert!(super::class_values(&unnamed).is_empty());
    }

    /// First by year holds one year's totals at a time, as the other statistics do, whether its
    /// dates are ranked by date or by a clear share that interleaves the years.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn first_by_year_holds_one_years_totals_at_a_time() {
        use super::{OPEN_RANKS, OPEN_TOTALS, Order, Stat};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize};
        const DATES: [f64; 6] = [0.0, super::DAY, 400.0 * super::DAY, 401.0 * super::DAY, 800.0 * super::DAY, 801.0 * super::DAY];
        /// Six dates, two a year, each with a value in one of two cells; clear shares that rank
        /// them 1, 3, 5, 4, 2, 0, across the years.
        struct Cube;
        impl super::TimeCube for Cube {
            fn dates(&self) -> &[f64] {
                &DATES
            }
            fn label(&self) -> String {
                "stub".into()
            }
            fn masked(&self) -> bool {
                true
            }
            fn clear_share(&self, i: usize, _: &AtomicBool) -> Result<Option<f64>, String> {
                Ok([0.1, 0.9, 0.2, 0.8, 0.3, 0.7].get(i).copied())
            }
            fn slice(&self, i: usize) -> Result<Option<(Arc<super::Raster>, usize)>, String> {
                let v = i as f32;
                let cells = if i.is_multiple_of(2) { vec![v, f32::NAN] } else { vec![f32::NAN, v] };
                let t = rustgis_data::raster::GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
                let r = super::Raster::new(
                    "s",
                    2,
                    1,
                    vec![cells],
                    t,
                    rustgis_data::raster::Crs::LonLat,
                    None,
                    super::raster::ColorHint::Gray,
                    "Float32",
                )
                .map_err(|e| e.to_string())?;
                Ok(Some((Arc::new(r), 0)))
            }
        }
        for (stat, order) in
            [(Stat::Mean, Order::Date), (Stat::First, Order::Date), (Stat::First, Order::Clear), (Stat::FirstDate, Order::Clear)]
        {
            let run = super::ReduceRun {
                cube: Arc::new(Cube),
                steps: (0..6).collect(),
                stat,
                min_share: 0.0,
                group_of: vec![0, 0, 1, 1, 2, 2],
                groups: (0..3).map(|y| (format!("y{y}"), 2)).collect(),
                order,
            };
            OPEN_TOTALS.with(|o| o.set((0, 0)));
            OPEN_RANKS.with(|o| o.set((0, 0)));
            let out = run.run(&AtomicBool::new(false), &AtomicUsize::new(0)).unwrap();
            assert_eq!(out.len(), 3);
            assert_eq!(OPEN_TOTALS.with(|o| o.get().1), 1, "{stat:?} by {order:?}: the most years' totals open at once");
            // First's best ranks too: one year's at a time, let go with its totals.
            assert!(
                OPEN_RANKS.with(|o| o.get().1) <= 1,
                "{stat:?} by {order:?}: {} years' ranks held at once",
                OPEN_RANKS.with(|o| o.get().1)
            );
        }
    }

    /// Both I/O thread hops retain the initiating request context; numeric workers don't need it.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn permission_transport_cube_readers_inherit_run_telling_context() {
        use crate::render::rustgis_tiles::cache;
        use std::sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        };
        struct Cube(AtomicUsize);
        impl super::TimeCube for Cube {
            fn dates(&self) -> &[f64] {
                &[0.0, 1.0]
            }
            fn label(&self) -> String {
                "synthetic".into()
            }
            fn readers(&self) -> usize {
                2
            }
            fn slice(&self, _: usize) -> Result<Option<(Arc<super::Raster>, usize)>, String> {
                self.0.fetch_add(1, SeqCst);
                let still = cache::current_still();
                assert!(still.is_some(), "both run and slice threads must inherit context");
                cache::check_still(&still)?;
                Ok(None)
            }
        }
        let live = Arc::new(AtomicBool::new(true));
        let flag = live.clone();
        let still: cache::Still = Arc::new(move || flag.load(SeqCst));
        let cube = Cube(AtomicUsize::new(0));
        let run = || {
            super::run_telling(
                "synthetic",
                2,
                |_, _| {},
                |cancel, _| {
                    assert!(cache::current_still().is_some(), "run_telling must carry the predicate");
                    super::read_slices(&cube, &[0, 1], 0, cancel, false, &mut |_, _| Ok(()))
                },
            )
        };
        assert!(cache::with_still(still.clone(), run).is_ok());
        live.store(false, SeqCst);
        assert!(cache::with_still(still, run).unwrap_err().contains("cancelled"));
        assert!(cube.0.load(SeqCst) >= 3);
    }
    /// The outputs' names: the date taken out, a MODIS date's A with it, and no other final A.
    #[test]
    fn labels_lose_their_date() {
        assert_eq!(super::common_label("NDVI_2024-06-01"), "NDVI");
        assert_eq!(super::common_label("MOD13Q1.A2024153"), "MOD13Q1");
        assert_eq!(super::common_label("sentinel2_ndvi_2024-06-01"), "sentinel2_ndvi");
        assert_eq!(super::common_label("ndvi.A2024153.h12v10"), "ndvi");
        assert_eq!(super::common_label("NDVI_BETA2020"), "NDVI_BETA");
        assert_eq!(super::common_label("ETA_2020"), "ETA");
    }

    /// Dates in names: a full date anywhere before a year alone; a year only standing apart.
    #[test]
    fn dates_in_names() {
        let day = |d: &str| rustgis_data::time::parse_text(d);
        assert_eq!(super::date_in_text("ndvi_2015-06-01"), day("2015-06-01"));
        assert_eq!(super::date_in_text("res2000_ndvi_20150601"), day("2015-06-01"));
        assert_eq!(super::date_in_text("NDVI 2015"), day("2015-01-01"));
        assert_eq!(super::date_in_text("ndvi_v2015"), None);
        assert_eq!(super::date_in_text("MOD13Q1.A2024153"), day("2024-06-01"));
        // A layer renamed keeps its file's date; a folder's doesn't date it.
        assert_eq!(super::date_of("Sorriso NDVI", Some("/data/MOD13Q1.A2024153.tif")), day("2024-06-01"));
        assert_eq!(super::date_of("ndvi_2015-06-01", Some("/data/MOD13Q1.A2024153.tif")), day("2015-06-01"));
        assert_eq!(super::date_of("ndvi", Some("/data/2020/ndvi_a.tif")), None);
        assert_eq!(super::date_of("ndvi", None), None);
    }

    /// A long run's thread that panics gives an error naming the command and the cause, and its
    /// end is never told.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_long_run_that_panics_says_why() {
        fn tell(_: &str, share: f64) {
            assert!(share < 1.0, "a run that panicked is told as done");
        }
        let e = super::run_telling::<()>("cube.trend", 10, tell, |_, _| panic!("a band out of range")).unwrap_err();
        assert_eq!(e, "cube.trend failed unexpectedly: a band out of range");
        let e = super::run_telling::<()>("cube.reduce", 10, tell, |_, _| std::panic::panic_any(7u8)).unwrap_err();
        assert_eq!(e, "cube.reduce failed unexpectedly");
    }

    /// Slices an ulp apart are one grid; half a pixel apart, another.
    #[test]
    fn grids_within_a_hair_are_one() {
        use rustgis_data::raster::GeoTransform;
        let a = GeoTransform { origin_x: -60.0, origin_y: 5.0, pixel_width: 0.25, pixel_height: -0.25 };
        let hair = GeoTransform { origin_x: -60.0 + 1e-12, ..a };
        let half = GeoTransform { origin_x: -60.125, ..a };
        assert!(super::same_grid(&a, &hair));
        assert!(!super::same_grid(&a, &half));
    }

    /// A stack knows its size before any slice is read: the grid it is put on when its layers' grids
    /// differ, whatever the earliest date's layer is; its first date's otherwise.
    #[test]
    fn a_stack_knows_its_size_before_reading() {
        use super::TimeCube;
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        use std::sync::Arc;
        let gt = GeoTransform { origin_x: -56.0, origin_y: -12.0, pixel_width: 0.01, pixel_height: -0.01 };
        let raster = |w: u32, h: u32| {
            Arc::new(Raster::new("r", w, h, vec![vec![0.0; (w * h) as usize]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap())
        };
        let (grid, early) = (raster(3, 2), raster(6, 4));
        let mut stack = super::Stack::new(vec![(2.0, grid.clone(), 0), (1.0, early, 0)], "r".into());
        assert_eq!(stack.size(), Some((6, 4)), "one grid: the first date's");
        stack.grid = Some(grid);
        assert_eq!(stack.size(), Some((3, 2)), "the grid the slices are put on");
    }

    /// Several readers place a cube's slices as they are read; in order, one reads them, in the
    /// steps' order, however long each read takes.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn slices_asked_in_order_come_in_order() {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        struct Slow(Vec<f64>);
        impl super::TimeCube for Slow {
            fn dates(&self) -> &[f64] {
                &self.0
            }
            fn slice(&self, i: usize) -> Result<Option<(Arc<Raster>, usize)>, String> {
                // The early dates the slowest, so readers that place as they read finish them last.
                std::thread::sleep(std::time::Duration::from_millis(((12 - i.min(12)) * 3) as u64)); // test-wait: finish early cube dates last to exercise result ordering
                let gt = GeoTransform { origin_x: 0.0, origin_y: 0.0, pixel_width: 1.0, pixel_height: -1.0 };
                let r = Raster::new("s", 1, 1, vec![vec![i as f32]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32")
                    .map_err(|e| e.to_string())?;
                Ok(Some((Arc::new(r), 0)))
            }
            fn label(&self) -> String {
                "slow".into()
            }
            fn readers(&self) -> usize {
                8
            }
        }
        let cube = Slow((0..12).map(f64::from).collect());
        let steps: Vec<usize> = (0..12).collect();
        let mut came = Vec::new();
        let read = super::read_slices(&cube, &steps, 0, &AtomicBool::new(false), true, &mut |k, _| {
            came.push(k);
            Ok(())
        });
        assert!(read.is_ok(), "{read:?}");
        assert_eq!(came, steps);
    }

    /// Frequency's columns over pieces: a class met first in a later piece gets the earlier
    /// pieces' mask (0, or none where a cell had too few values), and a class a piece didn't meet
    /// gets that piece's.
    #[test]
    fn a_class_met_in_a_later_piece_is_counted_0_before() {
        let nan = f32::NAN;
        let mut outs = Vec::new();
        let mut mask = Vec::new();
        super::stack_columns(&mut outs, &mask, vec![(Some(3.0), vec![1.0, nan])], &[0.0, nan], None).unwrap();
        mask.extend([0.0, nan]);
        super::stack_columns(&mut outs, &mask, vec![(Some(5.0), vec![4.0])], &[0.0], Some(3)).unwrap();
        let got: Vec<(Option<f32>, String)> = outs.iter().map(|(k, b)| (*k, format!("{b:?}"))).collect();
        assert_eq!(got, vec![(Some(3.0), "[1.0, NaN, 0.0]".to_string()), (Some(5.0), "[0.0, NaN, 4.0]".to_string())]);
        // One output, keyed None, is extended piece after piece.
        let mut one = Vec::new();
        super::stack_columns(&mut one, &[], vec![(None, vec![1.0])], &[], Some(3)).unwrap();
        assert!(one.first().is_some_and(|(_, b)| b.capacity() >= 3), "made at its full length");
        super::stack_columns(&mut one, &[], vec![(None, vec![2.0, 3.0])], &[], Some(3)).unwrap();
        assert_eq!(one, vec![(None, vec![1.0, 2.0, 3.0])]);
    }

    /// Totals and columns the machine can't hold are errors, not crashes (#1291); small ones are
    /// made as before.
    #[test]
    fn totals_and_columns_too_large_to_hold_are_errors() {
        for stat in [super::Stat::Min, super::Stat::Std, super::Stat::Count] {
            let e = super::Totals::new(stat, usize::MAX / 2, 1).err().unwrap_or_default();
            assert!(e.contains("not enough memory"), "{e}");
            assert!(super::Totals::new(stat, 4, 1).is_ok());
        }
        let mut outs = Vec::new();
        let e = super::stack_columns(&mut outs, &[], vec![(Some(1.0), vec![2.0])], &[], Some(usize::MAX / 2)).unwrap_err();
        assert!(e.contains("not enough memory"), "{e}");
        assert!(super::stack_columns(&mut outs, &[], vec![(Some(1.0), vec![2.0])], &[], Some(3)).is_ok());
    }

    /// The class counts of the groups being read share one cap: two groups each within it can be
    /// over it together.
    #[test]
    fn groups_being_read_share_the_class_cap() {
        let group = |classes: &[f64]| {
            let mut t = super::Totals::new(super::Stat::Mode, 10, 1).unwrap();
            for (c, v) in classes.iter().enumerate() {
                t.add(c, *v);
            }
            t
        };
        // 10 cells × 3 classes and 10 × 2: 30 and 20 counts, 50 in all.
        let totals = vec![Some(group(&[1.0, 2.0, 3.0])), None, Some(group(&[1.0, 2.0]))];
        assert!(super::classes_over(&totals, &[], 50).is_none());
        let finished = vec![Some((vec![(Some(1.0), vec![0.0; 20])], Vec::new()))];
        assert!(super::classes_over(&totals, &finished, 70).is_none());
        assert!(super::classes_over(&totals, &finished, 69).is_some(), "finished groups still consume the shared cap");
        let e = super::classes_over(&totals, &[], 49).unwrap_or_default();
        assert!(e.contains("50 cells × classes across the groups being read, more than 49"), "{e}");
    }
}
