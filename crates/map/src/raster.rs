//! Raster layers: a shared raster, where it came from, and how its pixels are coloured.
//!
//! Renderers follow the raster layer's Symbology gallery: Stretch (a colour ramp over one band),
//! RGB (three bands as red, green and blue), Classify (class breaks), Unique Values (one colour per
//! whole-number value), Colormap (the file's colour table) and Shaded Relief (hillshade tinted by
//! elevation). Stretch types, dynamic range adjustment (statistics from the current view),
//! resampling and brightness/contrast/gamma apply on top.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use rustgis_data::raster::{BandStats, ColorHint, LayerPixels, Raster};
use serde::{Deserialize, Serialize};
use web_time::Instant;

use crate::color::{Ramp, Rgba};
use crate::curve::ToneCurve;
use crate::symbology::{ClassMethod, ClassRef, class_breaks, fmt_num, normalize_label};

/// A raster layer's data source and style.
#[derive(Clone, Serialize, Deserialize)]
pub struct RasterLayer {
    /// The file it was read from; reopened when the project loads.
    #[serde(default)]
    pub path: Option<String>,
    /// `path` is a cloud-optimised GeoTIFF's web address, read in place: the layer holds an
    /// overview of it (its statistics, histograms and tools read that), and the map reads the part
    /// in view as it draws (see [`set_in_place_reader`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_place: bool,
    /// Its bands' scales and offsets (GDAL's metadata or a `.aux.xml` sidecar) are applied as its
    /// pixels are read, so its values are in the units the file says they mean
    /// ([`Raster::to_physical`]), read whole or in place (its overview, and what the map and
    /// identify read of the file, [`Raster::applied_scales`]). A layer saved without it (every one
    /// saved before RustGIS read them, and one read in place before it scaled those) keeps the values as
    /// stored.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scaled: bool,
    /// `path` is a file on this computer read in place this session, as a web address's is: a
    /// tiled GeoTIFF too large to hold whole (#2761), found so each time a read of it is waited
    /// for (see [`set_tiled_probe`]); a read not waited for keeps what was found. Never saved: a
    /// project keeps it as the file it is.
    #[serde(skip)]
    pub tiled: bool,
    /// Set once a tiled file's in-place read that isn't waited for has failed and the file is being
    /// read whole off the window instead ([`RasterLayer::begin_in_place_read_or_whole`]): a wait
    /// for it then waits as for any whole read, not the in-place read's two minutes. Shared by
    /// the layer's copies, as the read is.
    #[serde(skip)]
    whole_fallback: Option<Arc<AtomicBool>>,
    /// For a raster read from a file, read in place ([`RasterLayer::tiled`]) or held whole, the
    /// open guard of the run that added it, which each later read of the file runs under: an
    /// agent's admitted run's, none for the user's own (#4005). Never saved: a project opened is
    /// the user's.
    #[serde(skip)]
    pub open_guard: rustgis_data::open_guard::Kept,
    /// The file's own name (for its format) when it is embedded.
    #[serde(default)]
    pub file_name: Option<String>,
    /// The original file, kept in the project when there is no path (a browser upload).
    #[serde(default, skip_serializing_if = "Option::is_none", with = "b64")]
    pub embedded: Option<Arc<Vec<u8>>>,
    /// Only in a saved map: the id of an earlier layer whose embedded file this one shares, written
    /// instead of the file again (see [`shared_files`]). Reading gives it that file and clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedded_same: Option<u32>,
    /// Set when reading found `embedded_same` naming no file it could share (a hand edit: no such
    /// layer, one without a file, or an id two layers have), for the project reader to say as a
    /// loss and clear. Never saved.
    #[serde(skip)]
    pub embedded_lost: bool,
    /// For a raster GDAL reads: the subdataset added (a NetCDF variable), so it is read again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subdataset: Option<String>,
    /// The coordinate system given for a file or store that doesn't say: for a raster GDAL reads
    /// (applied when it's read again from its path), an ASCII grid (path or embedded bytes), and for a Zarr slice (which its series and
    /// summaries read the store with; a slice kept as its GeoTIFF's bytes has it written in).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crs: Option<String>,
    /// A Zarr variable that follows the time slider: its slice is the step the slider shows,
    /// read by the engine as the slider moves (opengeos/RustGIS#554).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_zarr: Option<ZarrTime>,
    /// For a scan with no coordinates: the longitude/latitude box (west, south, east, north) it
    /// was laid over when added, so it is laid there again when the project opens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<[f64; 4]>,
    /// For a scan with a `placement`: the degrees clockwise, as seen on the map, it is turned about the centre of that box
    /// (#5932). The box stays the unturned one; the pixels are the file's, turned and laid over it again as the project opens.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "stored_turn")]
    pub turn: Option<f64>,
    /// The scan was laid out with its JPEG orientation applied. Older projects placed
    /// the stored pixels, even when a mirror or square turn left the size unchanged.
    /// An extent placement embeds the turned pixels and keeps their file grid here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_exif: Option<rustgis_data::raster::ScanExif>,
    /// For a scan fitted to control points and kept adjustable: the fit (the `raster.georeference`
    /// parameters that make it: points, transform, systems, resampling). The layer's file or bytes
    /// stay the scan; its warped pixels are not saved, they are made again from the file as the
    /// project opens (see [`set_georef_applier`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub georef: Option<serde_json::Value>,
    /// For the rows of a box read from a GRIB record (#3055): the record's address, range and box,
    /// saved with the box's cells the layer holds, so a project reopened says which window it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<RowsOf>,
    /// For a raster read from a box of an Earth Engine image (#5550): the image, box and cell size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earth_engine: Option<Arc<crate::tiles::EarthEngineSource>>,
    /// For a GrADS descriptor read from its path: its cells equal to `UNDEF` are kept as values,
    /// with no no-data value (`"undef": false`, #3888), so a read of it again keeps them too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub undef_kept: bool,
    pub style: RasterStyle,
    /// The pixels; `None` when the source couldn't be read.
    #[serde(skip)]
    pub data: Option<LayerPixels>,
    /// The last reload failure; transient, like the decoded pixels.
    #[serde(skip)]
    pub error: Option<String>,
    /// `true` when landed pixels were refused as the other kind than their map's (#1971).
    #[serde(skip)]
    pub kind_refused: bool,
    /// Statistics of the pixels the style's mask leaves, worked out on the first draw.
    #[serde(skip)]
    masked: MaskedStats,
    /// The light its cast shadows leave and the sky it sees, worked out off the frame (see
    /// [`RasterLayer::cast_shadows`] and [`RasterLayer::sky_view`]).
    #[serde(skip)]
    cast: CastLight,
    /// A remote reload shared with render snapshots, never serialized.
    #[serde(skip)]
    opening: Option<RasterRead>,
    /// Transient drawing state of an in-place preview.
    #[serde(skip)]
    overview_display: Option<OverviewDisplay>,
    /// A web address's header-only drawing grid while its overview reads, made once its header
    /// lands and shared by the render copies of the opening.
    #[serde(skip)]
    header_grid: HeaderGrid,
    /// Cancel for the local background hold, shared by all copies of its opening.
    #[serde(skip)]
    overview_progress: Option<Arc<OverviewProgress>>,
    /// The initiating read's runtime lifetime, retained through queued application and retry.
    #[serde(skip)]
    read_still: Option<rustgis_data::source::remote::Still>,
    /// Process-local opening identity; render and undo copies retain it, new reads do not.
    #[serde(skip, default = "next_read_generation")]
    read_generation: u64,
    /// The style is the file's own look once its pixels land (a layer added before they have;
    /// saved with a project saved before they did, so it opens in that look still).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    restyle: bool,
    /// The look its address gave a layer read in place, applied when its pixels land (saved, as
    /// `restyle` is, until they have).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    look: Option<AddressLook>,
    /// What reading its pixels lost has been said (see [`RasterLayer::pixels_unsaid`]).
    #[serde(skip)]
    pixels_said: bool,
    /// Why it couldn't be read in place, as last said (see [`RasterLayer::error_unsaid`]).
    #[serde(skip)]
    error_said: Option<String>,
    /// Its last read was started without waiting ([`RasterLayer::begin_reload`]) and lands later:
    /// its failure is said as one read in place is ([`RasterLayer::error_unsaid`]). Cleared as
    /// another read starts.
    #[serde(skip)]
    background: bool,
    /// The files its read off the window is reading (a whole read, or a tiled file's in place), as
    /// the session log lists them: filled by the reader's thread, and only when the read began
    /// while the command that began it was captured ([`rustgis_data::provenance::active`]).
    #[serde(skip)]
    read_inputs: Option<ReadInputs>,
    /// What that read observed once it landed (with its unique read id), or why it didn't, until
    /// the engine takes it ([`RasterLayer::take_landed_inputs`]).
    #[serde(skip)]
    landed_inputs: Option<(u64, Result<Vec<rustgis_data::provenance::Fingerprint>, String>)>,
    /// When reading its overview in place failed, for the read to be made again once its wait is
    /// over (see [`RasterLayer::read_failure`]).
    #[serde(skip)]
    failed_at: Option<Instant>,
    /// How many reads of its overview in place have failed in a row: each waits longer than the
    /// last (see [`RasterLayer::read_failure`]).
    #[serde(skip)]
    failures: u32,
    /// What reading its pixels left out (`Raster::lost`) has been said (see
    /// [`RasterLayer::lost_unsaid`]).
    #[serde(skip)]
    lost_said: bool,
    /// What its address's look asked for that the file hasn't (bands past its own), said with
    /// what the pixels lost.
    #[serde(skip)]
    look_lost: Option<String>,
    /// A Colormap fallback awaiting its one typed loss notice.
    #[serde(skip)]
    palette_lost: bool,
    /// A new layer's RGB choice and its pending notice.
    #[serde(skip)]
    new_rgb: NewRgb,
    /// Whether its style has been checked by [`RasterLayer::say_stored_values`] since the layer was
    /// opened with a project (one made this session has nothing to check).
    #[serde(skip)]
    values_checked: bool,
    /// Settings of the tile layer this one was opened from that a raster layer hasn't (see
    /// [`RasterLayer::dropped_unsaid`]).
    #[serde(skip)]
    dropped: Vec<&'static str>,
    /// The pixels and the file that `embedded` was written from them as, while both are still the
    /// layer's (see [`RasterLayer::written_file`]): held weakly, so a change to either, which takes
    /// a new allocation, breaks the pairing.
    #[serde(skip)]
    written: Option<(Weak<Raster>, Weak<Vec<u8>>)>,
    /// Runtime flag mirroring [`crate::Layer::anonymous`]: in-place COG overview and tile reads
    /// suppress implicit S3 and web-service credentials when true.
    #[serde(skip)]
    pub anonymous: bool,
}

#[derive(Clone, Copy, Default)]
enum NewRgb {
    #[default]
    Inactive,
    Explicit,
    Assumed([usize; 3]),
}

/// Where the cells of a raster read by rows came from (#3055): a GRIB record's `url`, the
/// octets of its range (`bytes`, first and last, as `layer.addUrl` takes them) and the box read
/// (`bbox`, west, south, east, north in degrees; west greater than east across the antimeridian).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RowsOf {
    pub url: String,
    pub bytes: [u64; 2],
    pub bbox: [f64; 4],
}

/// Called once with a cloud-optimised GeoTIFF's overview, or why it couldn't be read. A reader
/// with a thread of its own calls it while still capturing the files it read there, when its
/// caller was capturing ([`rustgis_data::provenance::current`]).
pub type InPlaceRead = Box<dyn FnOnce(Result<Raster, String>) + Send>;

/// Completes an in-place overview read, with `true` when it fell back to the whole-file reader.
pub type OverviewRead = Box<dyn FnOnce(Result<(Raster, bool), String>) + Send>;

/// Reads the overviews of `layers` read in place and not read yet, all at once: a project of
/// several opens in the time of the slowest, not of them all. Waited for natively when `wait`
/// (at most two minutes in all); otherwise, as always in the browser, they land as the map draws
/// (see [`wait_for_reads`]). Other layers are left as they are. Returns each failure, by its
/// place in `layers`: without waiting, the reads that couldn't start.
pub fn read_together(layers: &mut [&mut RasterLayer], wait: bool) -> Vec<(usize, String)> {
    let mut failed = Vec::new();
    let unread = |l: &RasterLayer| l.reads_in_place() && l.data.is_none() && l.opening.is_none() && l.time_zarr.is_none();
    for (i, l) in layers.iter_mut().enumerate() {
        // Started without waiting: waited for below, together.
        if unread(l)
            && let Err(e) = l.begin_reload()
        {
            failed.push((i, e));
        }
    }
    if wait {
        failed.extend(wait_for_reads(layers));
    }
    failed
}

/// Waits (natively; at most two minutes for all) for the overviews of `layers` being read in
/// place (see [`read_together`]), and for the files read whole off the window as their project
/// opened until they land, installing them. Each wait ends at a Cancel or the project replaced.
/// Returns each failure, by its place in `layers`. In the browser, where nothing may wait, they
/// land as the map draws.
pub fn wait_for_reads(layers: &mut [&mut RasterLayer]) -> Vec<(usize, String)> {
    wait_for_reads_ending(layers).into_iter().map(|u| (u.index, u.why)).collect()
}

/// A raster waited for ([`wait_for_reads_ending`]) that has no pixels: its place in the layers
/// waited for, and why.
#[derive(Debug, Clone)]
pub struct Unread {
    pub index: usize,
    pub why: String,
    /// Whether its read ended without them (failed, or cancelled from the status row), rather
    /// than the wait (a Cancel of the waiter, two minutes gone): the layer is then one whose read
    /// failed, as one that failed before the wait is.
    pub read_failed: bool,
}

/// [`wait_for_reads`], saying which reads ended without their pixels.
pub fn wait_for_reads_ending(layers: &mut [&mut RasterLayer]) -> Vec<Unread> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = layers;
        Vec::new()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let deadline = Instant::now() + rustgis_data::raster::IN_PLACE_WAIT;
        let mut failed = Vec::new();
        for (index, l) in layers.iter_mut().enumerate() {
            if l.reads_off_window()
                && l.opening.is_some()
                && let Err((why, read_failed)) = l.wait_for_read_ending(deadline)
            {
                failed.push(Unread { index, why, read_failed });
            }
        }
        failed
    }
}
type InPlaceReader = Arc<dyn Fn(&str, InPlaceRead) + Send + Sync>;

fn in_place_reader() -> &'static Mutex<Option<InPlaceReader>> {
    static R: std::sync::OnceLock<Mutex<Option<InPlaceReader>>> = std::sync::OnceLock::new();
    R.get_or_init(Mutex::default)
}

/// Sets how a cloud-optimised GeoTIFF's overview is read by its address (the tile cache's reader,
/// which checks addresses and signs requests; this crate does no networking).
pub fn set_in_place_reader(f: impl Fn(&str, InPlaceRead) + Send + Sync + 'static) {
    *in_place_reader().lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(f));
}

type GeorefApplier = Arc<dyn Fn(Raster, &serde_json::Value) -> Result<Raster, String> + Send + Sync>;

fn georef_applier() -> &'static Mutex<Option<GeorefApplier>> {
    static A: std::sync::OnceLock<Mutex<Option<GeorefApplier>>> = std::sync::OnceLock::new();
    A.get_or_init(Mutex::default)
}

/// Sets how a scan is warped onto its control points ([`RasterLayer::georef`]): the engine's, as
/// the warp lives in a crate this one can't depend on. It runs where the scan is read, off the window.
pub fn set_georef_applier(f: impl Fn(Raster, &serde_json::Value) -> Result<Raster, String> + Send + Sync + 'static) {
    *georef_applier().lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(f));
}

fn apply_georef(raster: Raster, fit: &serde_json::Value) -> Result<Raster, String> {
    let apply = georef_applier().lock().unwrap_or_else(|e| e.into_inner()).clone();
    match apply {
        Some(apply) => apply(raster, fit),
        None => Err("this program can't fit a scan to its control points".to_string()),
    }
}

type TiledProbe = Arc<dyn Fn(&str) -> bool + Send + Sync>;

fn tiled_probe() -> &'static Mutex<Option<TiledProbe>> {
    static P: std::sync::OnceLock<Mutex<Option<TiledProbe>>> = std::sync::OnceLock::new();
    P.get_or_init(Mutex::default)
}

/// Sets how a raster file on this computer is found to be read in place rather than held whole
/// ([`RasterLayer::tiled`]): the app's test, which reads the file's header. Without one, every
/// file is read whole.
pub fn set_tiled_probe(f: impl Fn(&str) -> bool + Send + Sync + 'static) {
    *tiled_probe().lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(f));
}

/// Whether `rl` is read in place from its file on this computer: a large tiled GeoTIFF, by the
/// installed probe (which reads the file's header). A scan laid by hand, a page, or a coordinate
/// system given is read whole, as those apply to it.
pub fn reads_in_place_here(rl: &RasterLayer) -> bool {
    !rl.in_place
        && rl.embedded.is_none()
        && rl.subdataset.is_none()
        && rl.crs.is_none()
        && rl.placement.is_none()
        && rl.path.as_deref().is_some_and(probed_tiled)
}

/// Whether the file at `path` is read in place, by the installed probe.
fn probed_tiled(path: &str) -> bool {
    let probe = tiled_probe().lock().unwrap_or_else(|e| e.into_inner()).clone();
    probe.is_some_and(|p| p(path))
}

/// The overview of the file at `path` read in place by the installed reader, waited for
/// (natively; at most two minutes), in physical units when `scaled` ([`physical_units`]); `None`
/// when it can't be read so, or in the browser.
fn read_in_place_now(path: &str, scaled: bool) -> Option<Raster> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (path, scaled);
        None
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use rustgis_data::source::remote;
        let reader = in_place_reader().lock().unwrap_or_else(|e| e.into_inner()).clone()?;
        let still = remote::current_still();
        let (tx, rx) = std::sync::mpsc::channel();
        // With what the reader's thread observed, for the session log (#5265).
        reader(path, Box::new(move |r| tx.send((r, rustgis_data::provenance::current())).unwrap_or_default()));
        // Waited for as `wait_for_read` waits: given up as soon as the read is asked to stop (a
        // Cancel, a project replaced).
        let deadline = Instant::now() + rustgis_data::raster::IN_PLACE_WAIT;
        loop {
            remote::check_still(&still).ok()?;
            match rx.recv_timeout(std::time::Duration::from_millis(10)) {
                Ok((r, seen)) => {
                    return r.ok().map(|mut r| {
                        // Only for pixels given: an error may be answered on this thread.
                        rustgis_data::provenance::record(seen);
                        physical_units(&mut r, scaled);
                        r
                    });
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) if Instant::now() < deadline => {}
                Err(_) => return None,
            }
        }
    }
}

/// The renderer bands' statistics without the masked pixels, and what they were worked out for:
/// the mask, the renderer's bands and the pixels (held weakly, so their address isn't reused).
#[derive(Clone, Default)]
struct MaskedStats(Arc<Mutex<Option<(RasterMask, Vec<usize>, Weak<Raster>, Arc<Vec<BandStats>>)>>>);

/// A completed opening and whether it fell back to a raster held by the ordinary file reader.
type OpenedRaster = (Arc<Raster>, bool);
type OverviewSlot = Mutex<Option<Result<OpenedRaster, String>>>;
type RasterRead = Arc<OverviewSlot>;

/// Next unique id for a captured background read ([`ReadInputs::id`]).
#[cfg(not(target_arch = "wasm32"))]
static NEXT_READ_INPUTS_ID: AtomicU64 = AtomicU64::new(1);

/// The files a read off the window observed, with a unique id for that read so copies of the layer
/// (a duplicated map, a clipboard copy pasted into another project) are told apart and each read is
/// counted once ([`RasterLayer::take_landed_inputs`]).
#[derive(Clone)]
struct ReadInputs {
    id: u64,
    files: Arc<Mutex<Vec<rustgis_data::provenance::Fingerprint>>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl ReadInputs {
    fn new() -> Self {
        Self { id: NEXT_READ_INPUTS_ID.fetch_add(1, Ordering::Relaxed), files: Arc::new(Mutex::new(Vec::new())) }
    }
}

#[derive(Clone)]
enum OverviewDisplay {
    Opening(Arc<Raster>),
    Opened,
    /// The hold failed or was cancelled, and the grid's losses are still to be said.
    Dropped(Arc<Raster>),
    TilesOnly(Arc<Raster>),
}

/// A remote opening's drawing grid and the units it was made in, shared by its copies.
#[derive(Clone, Default)]
struct HeaderGrid(Arc<Mutex<Option<(bool, Arc<Raster>)>>>);

#[derive(Default)]
struct OverviewProgress {
    owner: Weak<OverviewSlot>,
    cancelled: AtomicBool,
    done: AtomicU64,
    total: AtomicU64,
    parent: Option<Arc<dyn rustgis_data::progress::Probe>>,
}

impl rustgis_data::progress::Probe for OverviewProgress {
    fn cancelled(&self) -> bool {
        self.owner.strong_count() == 0 || self.cancelled.load(Ordering::Relaxed) || self.parent.as_ref().is_some_and(|p| p.cancelled())
    }

    fn begin(&self, total: u64) {
        self.done.store(0, Ordering::Relaxed);
        self.total.store(total, Ordering::Relaxed);
    }

    fn advance(&self, n: u64) {
        self.done.fetch_add(n, Ordering::Relaxed);
    }
}

impl std::fmt::Debug for RasterLayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RasterLayer")
            .field("path", &self.path)
            .field("style", &self.style)
            .field("data", &self.data)
            .finish_non_exhaustive()
    }
}

impl RasterLayer {
    /// Whether its `subdataset` is the variable, level and time chosen of a GrADS file. Read from
    /// what the layer keeps and its path's text, both of them: a Zarr store's folder can be named
    /// `.ctl` too, and a GeoPackage's table as a choice is kept.
    pub fn is_grads_pick(&self) -> bool {
        use rustgis_data::raster::grads;
        self.subdataset.as_deref().is_some_and(grads::is_kept_pick) && self.path.as_deref().is_some_and(grads::is_descriptor_name)
    }

    /// Whether it is a Zarr variable: one that follows the time slider, or a slice (`t2m[time=3]`).
    pub fn is_zarr(&self) -> bool {
        self.time_zarr.is_some() || (self.subdataset.as_deref().is_some_and(|d| d.contains('[')) && !self.is_grads_pick())
    }

    /// Whether a captured opening still owns the live source and any deferred address look.
    pub fn same_opening(&self, other: &Self) -> bool {
        self.read_generation == other.read_generation && self.restyle == other.restyle && self.look == other.look
    }

    /// Whether the map reads the part in view as it draws, holding only an overview: a web
    /// address's cloud-optimised GeoTIFF ([`RasterLayer::in_place`]), or a large tiled GeoTIFF on
    /// this computer ([`RasterLayer::tiled`]).
    pub fn reads_in_place(&self) -> bool {
        self.in_place || self.tiled
    }

    /// The files its read off the window observed (with its unique read id), or why it didn't land,
    /// once, for the session log of the command that began it; `None` while it is under way, for a
    /// read begun without capture, and after it was taken.
    pub fn take_landed_inputs(&mut self) -> Option<(u64, Result<Vec<rustgis_data::provenance::Fingerprint>, String>)> {
        self.landed_inputs.take()
    }

    /// Whether a read under way hands the files it reads to the session log when it lands
    /// ([`RasterLayer::take_landed_inputs`]).
    pub fn records_read_inputs(&self) -> bool {
        self.read_inputs.is_some()
    }

    /// The unique id of the captured read currently under way, if any.
    pub fn read_inputs_id(&self) -> Option<u64> {
        self.read_inputs.as_ref().map(|r| r.id)
    }

    /// Lets go of what a read still under way would hand to the session log (its project is being
    /// replaced), returning its unique read id if there was one.
    pub fn abandon_read_inputs(&mut self) -> Option<u64> {
        self.read_inputs.take().map(|r| r.id)
    }

    /// Whether its pixels come from a read that lands later, off the window: one in place
    /// ([`RasterLayer::reads_in_place`]), or a file read whole as its project opened
    /// ([`RasterLayer::begin_reload`]). An export waits for either ([`wait_for_reads`]).
    pub fn reads_off_window(&self) -> bool {
        self.reads_in_place() || self.background
    }

    /// Whether its pixels come from a file on this computer read whole off the window, as its
    /// project opened ([`read_whole_off_frame`]): not read in place.
    #[cfg(not(target_arch = "wasm32"))]
    fn reads_whole_off_window(&self) -> bool {
        self.background && (!self.reads_in_place() || self.whole_fallback.as_ref().is_some_and(|f| f.load(Ordering::Relaxed)))
    }

    /// Returns resident pixels when a reduced-resolution preview is suitable.
    pub fn preview_ok(&self, reason: &'static str) -> Option<&Arc<Raster>> {
        self.data.as_ref().map(|pixels| pixels.preview_ok(reason))
    }

    /// Geometry and band metadata for drawing. While a linked layer has no overview,
    /// the screen draws its source tiles. Value readers use `data` or wait for the hold.
    pub fn drawing_grid(&self) -> Option<&Arc<Raster>> {
        self.preview_ok("map drawing").or(match &self.overview_display {
            Some(OverviewDisplay::Opening(grid) | OverviewDisplay::Dropped(grid) | OverviewDisplay::TilesOnly(grid)) => Some(grid),
            _ => None,
        })
    }

    /// Whether its pixels are still being read: the overview of a layer read in place (a local
    /// preview's or a web address's), or a file read whole off the window as its project opened
    /// ([`RasterLayer::begin_reload`]). Value readers wait for it or say so, rather than finding no
    /// pixels.
    pub fn overview_reading(&self) -> bool {
        self.is_reading()
    }

    /// Whether its pixels are on their way: being read, or read in place and not failed. What the
    /// panes show for a layer with no pixels yet, rather than that they couldn't be read.
    pub fn loading(&self) -> bool {
        self.error.is_none() && (self.reads_in_place() || self.is_reading())
    }

    /// Whether a verified local grid is on the map while its complete overview loads.
    pub fn has_pending_preview(&self) -> bool {
        self.is_reading() && matches!(self.overview_display, Some(OverviewDisplay::Opening(_)))
    }

    /// Waits for its resident pixels on a worker that needs them (for example, a raster export).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn wait_for_overview(&mut self) -> Result<LayerPixels, String> {
        self.wait_for_read(Instant::now() + rustgis_data::raster::IN_PLACE_WAIT)?;
        self.data.clone().ok_or_else(|| self.error.clone().unwrap_or_else(|| "the raster's data couldn't be read".into()))
    }

    /// Installs a read that has landed even while its map isn't being drawn (each frame, see the
    /// engine's `notice_landed_rasters`): a local file's read off the window with Cancel (a
    /// preview's background hold, or a file read whole as its project opened), so a project's
    /// rasters land on maps not shown too, and the status row ends. A web address's overview, and
    /// a download, land as their map draws.
    pub fn poll_preview_hold(&mut self) {
        if self.is_reading() && self.background && !self.in_place {
            self.poll_reload();
        }
    }

    /// Marks an overview that replaced a preview ready for its Add Data notices, once.
    pub fn take_landed_preview(&mut self) -> bool {
        matches!(self.overview_display, Some(OverviewDisplay::Opened)) && self.overview_display.take().is_some()
    }

    /// The drawing grid of a preview whose overview failed or was cancelled, once, for its Add
    /// Data losses: the overview that would have said them won't land.
    pub fn take_dropped_preview(&mut self) -> Option<Arc<Raster>> {
        let Some(OverviewDisplay::Dropped(grid)) = &self.overview_display else { return None };
        let grid = grid.clone();
        self.overview_display = Some(OverviewDisplay::TilesOnly(grid.clone()));
        Some(grid)
    }

    /// A web address's drawing grid while its overview reads: `make` builds it from the header
    /// once that has landed, and later calls (by any copy of this opening) reuse it.
    pub fn header_grid(&self, make: impl FnOnce() -> Option<Raster>) -> Option<Arc<Raster>> {
        let cached =
            |slot: &Option<(bool, Arc<Raster>)>| slot.as_ref().filter(|(scaled, _)| *scaled == self.scaled).map(|(_, g)| g.clone());
        if let Some(grid) = cached(&self.header_grid.0.lock().unwrap_or_else(|e| e.into_inner())) {
            return Some(grid);
        }
        let grid = Arc::new(make()?);
        let mut slot = self.header_grid.0.lock().unwrap_or_else(|e| e.into_inner());
        Some(cached(&slot).unwrap_or_else(|| {
            *slot = Some((self.scaled, grid.clone()));
            grid
        }))
    }

    /// Whether the background overview read offers Cancel, with its count so far.
    pub fn overview_progress(&self) -> Option<(u64, u64)> {
        let progress = self.overview_progress.as_ref()?;
        (self.is_reading() && !progress.cancelled.load(Ordering::Relaxed))
            .then(|| (progress.done.load(Ordering::Relaxed), progress.total.load(Ordering::Relaxed)))
    }

    /// Stops reading the overview. The verified source grid is still available for drawing tiles.
    pub fn cancel_overview(&self) {
        if let Some(progress) = &self.overview_progress {
            progress.cancelled.store(true, Ordering::Relaxed);
        }
    }

    /// The current stand-in's style, using the header's band metadata until pixel statistics
    /// arrive. Keep the pending defaults on the layer so completion and saving use the real look.
    pub fn preview_style(&self, grid: &Raster) -> RasterStyle {
        if !self.restyle {
            return self.style.clone();
        }
        // Set on the layer, not found from its pixels, so it is the stand-in's too.
        let rotation = self.style.rotation;
        if let Some(style) = self.look.as_ref().and_then(|look| RasterStyle::for_look(grid, look)) {
            return RasterStyle { rotation, ..style };
        }
        let defaults = self.pending_defaults();
        let mut style = RasterStyle { rotation, ..RasterStyle::default_with(grid, &defaults) };
        default_rgb_style(&mut style, grid, defaults.stretch, defaults.resampling);
        style
    }

    fn pending_defaults(&self) -> RasterDefaults {
        let (ramp, invert) = match &self.style.renderer {
            RasterRenderer::Stretch { ramp, invert, .. } => (ramp.clone(), *invert),
            _ => (Ramp::gray(), false),
        };
        RasterDefaults { ramp, invert, stretch: self.style.stretch, resampling: self.style.resampling }
    }

    /// Whether a read of its pixels is still under way.
    pub fn is_reading(&self) -> bool {
        self.opening.is_some()
    }

    /// Which read its pixels are from: another each time they are read again, so it tells them apart
    /// where their address, which can be used again, doesn't.
    pub fn read_generation(&self) -> u64 {
        self.read_generation
    }

    /// Whether its style is a placeholder until its pixels land: how it draws, by classes or not,
    /// isn't known yet.
    pub fn awaits_style(&self) -> bool {
        self.restyle
    }

    /// Detaches a fully read replacement from the prior opening's pending reads and notices.
    pub fn reset_replacement_read(&mut self) {
        self.read_generation = next_read_generation();
        self.masked = MaskedStats::default();
        self.cast = CastLight::default();
        self.opening = None;
        self.overview_display = None;
        self.header_grid = HeaderGrid::default();
        self.overview_progress = None;
        self.read_still = None;
        self.restyle = false;
        self.new_rgb = NewRgb::Inactive;
        self.look = None;
        self.pixels_said = false;
        self.error_said = None;
        self.background = false;
        self.whole_fallback = None;
        self.read_inputs = None;
        self.landed_inputs = None;
        self.failed_at = None;
        self.failures = 0;
        self.lost_said = false;
        self.look_lost = None;
        self.dropped.clear();
    }

    /// Reads a replacement without silently changing the renderer or resetting its style.
    pub fn relinked(&self, path: &str, subdataset: Option<&str>) -> Result<RasterLayer, String> {
        // Its own file is read again under the open guard it kept, another under the run's that
        // names it; the new layer keeps the one it was read under (#4005).
        if self.path.as_deref() == Some(path) {
            self.open_guard.with(|| self.relinked_here(path, subdataset))
        } else {
            self.relinked_here(path, subdataset)
        }
    }

    fn relinked_here(&self, path: &str, subdataset: Option<&str>) -> Result<RasterLayer, String> {
        if self.embedded.is_some() {
            return Err("the raster's data is kept in the project: there's no file to repair".into());
        }
        if self.in_place {
            return Err("the raster is read in place by its address: add the address again to change it".into());
        }
        if !crate::paths::is_local(path) {
            return Err("give a raster file or Zarr store on this computer: web addresses aren't repaired here".into());
        }
        // Which grid of a GrADS descriptor was chosen names nothing in another kind of file, nor
        // what was chosen of that (a PDF's page) in a descriptor. A folder named `.ctl` is no
        // descriptor: it is a Zarr store or an Arc/Info grid.
        use rustgis_data::raster::grads;
        let descriptor = grads::is_descriptor_name(path) && !std::path::Path::new(path).is_dir();
        let asked = match subdataset {
            Some(text) if descriptor => grads::Pick::of_text(text).map_err(|e| e.to_string())?.kept(),
            Some(text) => Some(text.to_string()),
            None => self.subdataset.clone().filter(|_| self.is_grads_pick() == descriptor),
        };
        let sub = asked.as_deref();
        // A large tiled GeoTIFF is read in place, as when it was added (#2761): its overview,
        // waited for (a repair or reload reads ahead of the window, natively); read whole when
        // that can't be read after all; in the units the layer had either way.
        let in_place = if sub.is_none() && self.crs.is_none() && self.placement.is_none() && probed_tiled(path) {
            read_in_place_now(path, self.scaled)
        } else {
            None
        };
        let tiled = in_place.is_some();
        let r = match in_place {
            Some(r) => r,
            None => {
                // Not read whole for a read asked to stop (a Cancel, a project replaced).
                rustgis_data::source::remote::check_still(&rustgis_data::source::remote::current_still())?;
                let mut whole = self.read_placed(path, sub, false).map_err(|e| e.with_context(path))?;
                physical_units(&mut whole, self.scaled);
                whole
            }
        };
        self.validate_replacement(&r, path)?;
        let mut style = self.style.clone();
        style.repair(&r);
        // An SRTM tile or DTED file takes no subdataset or coordinate system: the ones the layer
        // had were said to be ignored as it was read, and aren't kept.
        let elevation = rustgis_data::raster::is_elevation_name(path);
        // A GeoTIFF's `"crs"` is kept only while it places the file (#4500).
        let set_aside = rustgis_data::raster::is_tiff_name(path) && !r.crs_given;
        let mut layer = RasterLayer {
            path: Some(path.into()),
            in_place: false,
            // In the units the layer had, read whole or in place.
            scaled: self.scaled,
            tiled,
            whole_fallback: None,
            open_guard: rustgis_data::open_guard::Kept::now(),
            file_name: None,
            embedded: None,
            embedded_same: None,
            embedded_lost: false,
            subdataset: sub.filter(|_| !elevation).map(String::from),
            crs: self.crs.clone().filter(|_| !elevation && !set_aside),
            time_zarr: None,
            placement: self.placement,
            turn: self.placement.and(self.turn),
            scan_exif: self.placement.and(self.scan_exif),
            // Its read applied the fit, so the layer keeps it.
            georef: self.georef.clone(),
            rows: None,
            earth_engine: None,
            // Kept for a GrADS descriptor whose read kept its UNDEF cells: another file has no
            // UNDEF, and one with none to keep (a NaN UNDEF, no cell equal to it) has no choice.
            undef_kept: self.undef_kept
                && rustgis_data::raster::grads::is_descriptor_name(path)
                && rustgis_data::raster::grads::undef_kept_in(&r),
            style,
            data: Some(LayerPixels::new(Arc::new(r))),
            error: None,
            kind_refused: false,
            masked: MaskedStats::default(),
            cast: CastLight::default(),
            header_grid: HeaderGrid::default(),
            opening: None,
            overview_display: None,
            overview_progress: None,
            read_still: None,
            read_generation: next_read_generation(),
            restyle: false,
            look: None,
            pixels_said: false,
            error_said: None,
            background: false,
            read_inputs: None,
            landed_inputs: None,
            failed_at: None,
            failures: 0,
            lost_said: false,
            look_lost: None,
            palette_lost: self.palette_lost,
            new_rgb: NewRgb::Inactive,
            // One opened with its file missing is checked now, with the file found.
            values_checked: self.values_checked,
            dropped: Vec::new(),
            written: None,
            anonymous: false,
        };
        if let Some(data) = layer.preview_ok("reporting source metadata").cloned() {
            layer.say_stored_values(&data);
        }
        Ok(layer)
    }

    /// Checks a fresh candidate without changing the configured renderer or its palette.
    pub fn validate_replacement(&self, r: &Raster, path: &str) -> Result<(), String> {
        let need = self.style.renderer.bands().into_iter().max().map_or(1, |b| b.saturating_add(1));
        if r.band_count() < need {
            return Err(format!(
                "{path} has {} band(s); the layer's style draws band {need}: choose a raster with at least {need} bands",
                r.band_count()
            ));
        }
        if matches!(self.style.renderer, RasterRenderer::Colormap { .. }) && !matches!(r.color, ColorHint::Palette(_)) {
            return Err(format!(
                "{path} has no color palette; the layer's Colormap style uses the file's palette: choose a raster with a color palette"
            ));
        }
        Ok(())
    }

    /// A raster read from a file on disk. Made on the thread of the run that read it, whose open
    /// guard it keeps for the reads of its file later, as a package's or a suite tool's (#4005).
    pub fn from_path(raster: Raster, path: impl Into<String>) -> RasterLayer {
        let style = RasterStyle::default_for(&raster);
        RasterLayer {
            path: Some(path.into()),
            in_place: false,
            scaled: false,
            tiled: false,
            whole_fallback: None,
            open_guard: rustgis_data::open_guard::Kept::now(),
            file_name: None,
            embedded: None,
            embedded_same: None,
            embedded_lost: false,
            subdataset: None,
            crs: None,
            time_zarr: None,
            placement: None,
            turn: None,
            scan_exif: None,
            georef: None,
            rows: None,
            earth_engine: None,
            undef_kept: false,
            style,
            data: Some(LayerPixels::new(Arc::new(raster))),
            error: None,
            kind_refused: false,
            masked: MaskedStats::default(),
            cast: CastLight::default(),
            header_grid: HeaderGrid::default(),
            opening: None,
            overview_display: None,
            overview_progress: None,
            read_still: None,
            read_generation: next_read_generation(),
            restyle: false,
            look: None,
            pixels_said: false,
            error_said: None,
            background: false,
            read_inputs: None,
            landed_inputs: None,
            failed_at: None,
            failures: 0,
            lost_said: false,
            look_lost: None,
            palette_lost: false,
            new_rgb: NewRgb::Inactive,
            values_checked: true,
            dropped: Vec::new(),
            written: None,
            anonymous: false,
        }
    }

    /// A raster from a file's bytes, kept in the project.
    pub fn from_bytes(raster: Raster, file_name: impl Into<String>, bytes: Vec<u8>) -> RasterLayer {
        Self::from_shared(raster, file_name, Arc::new(bytes))
    }

    /// A raster with the file [`rustgis_data::raster::geotiff::write_all`] wrote of it (or
    /// [`rustgis_data::raster::geotiff::write`] of its first band, the same file when that writes every
    /// band), kept in the project: [`RasterLayer::written_file`] gives that file back while neither
    /// changes.
    pub fn from_written(raster: Raster, file_name: impl Into<String>, bytes: Vec<u8>) -> RasterLayer {
        let mapping = raster.scan_mapping();
        let mut layer = Self::from_bytes(raster, file_name, bytes);
        layer.scan_exif = mapping;
        layer.written =
            layer.preview_ok("matching encoded file provenance").map(Arc::downgrade).zip(layer.embedded.as_ref().map(Arc::downgrade));
        layer
    }

    /// The embedded file, when it is the one [`RasterLayer::from_written`] was given for the
    /// pixels the layer holds now: an export that writes every band writes those same bytes.
    pub fn written_file(&self) -> Option<&Arc<Vec<u8>>> {
        let (pixels, file) = self.written.as_ref()?;
        let (data, embedded) = (self.preview_ok("matching encoded file provenance")?, self.embedded.as_ref()?);
        (Weak::as_ptr(pixels) == Arc::as_ptr(data) && Weak::as_ptr(file) == Arc::as_ptr(embedded)).then_some(embedded)
    }

    /// Keeps the original shared allocation used to decode an uploaded raster.
    pub fn from_shared(raster: Raster, file_name: impl Into<String>, bytes: Arc<Vec<u8>>) -> RasterLayer {
        let style = RasterStyle::default_for(&raster);
        RasterLayer {
            path: None,
            in_place: false,
            scaled: false,
            tiled: false,
            whole_fallback: None,
            open_guard: Default::default(),
            file_name: Some(file_name.into()),
            embedded: Some(bytes),
            embedded_same: None,
            embedded_lost: false,
            subdataset: None,
            crs: None,
            time_zarr: None,
            placement: None,
            turn: None,
            scan_exif: None,
            georef: None,
            rows: None,
            earth_engine: None,
            undef_kept: false,
            style,
            data: Some(LayerPixels::new(Arc::new(raster))),
            error: None,
            kind_refused: false,
            masked: MaskedStats::default(),
            cast: CastLight::default(),
            header_grid: HeaderGrid::default(),
            opening: None,
            overview_display: None,
            overview_progress: None,
            read_still: None,
            read_generation: next_read_generation(),
            restyle: false,
            look: None,
            pixels_said: false,
            error_said: None,
            background: false,
            read_inputs: None,
            landed_inputs: None,
            failed_at: None,
            failures: 0,
            lost_said: false,
            look_lost: None,
            palette_lost: false,
            new_rgb: NewRgb::Inactive,
            values_checked: true,
            dropped: Vec::new(),
            written: None,
            anonymous: false,
        }
    }

    /// A cloud-optimised GeoTIFF read in place by its address, its overview `raster` read.
    pub fn in_place(raster: Raster, address: impl Into<String>) -> RasterLayer {
        RasterLayer { in_place: true, open_guard: Default::default(), ..RasterLayer::from_path(raster, address) }
    }

    /// The layer, marked as one whose bands' scales and offsets are applied when it is read again
    /// ([`RasterLayer::scaled`]), as its pixels were when it was added.
    pub fn with_scaled(self, scaled: bool) -> RasterLayer {
        RasterLayer { scaled, ..self }
    }

    /// A large tiled GeoTIFF on this computer read in place ([`RasterLayer::tiled`]), its overview
    /// `raster` read. It keeps the open guard of the run that added it ([`RasterLayer::from_path`]).
    pub fn tiled_file(raster: Raster, path: impl Into<String>) -> RasterLayer {
        RasterLayer { tiled: true, ..RasterLayer::from_path(raster, path) }
    }

    /// A linked raster with a verified grid available for immediate tile drawing. Start its
    /// complete overview on the source's worker, using this opening's lifetime and cancellation.
    /// Made on the thread of the run that added it, whose open guard it keeps.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn opening_tiled(path: String, grid: Raster, scaled: bool, read: impl FnOnce(OverviewRead)) -> RasterLayer {
        let mut layer = RasterLayer::unread_in_place(path).with_scaled(scaled);
        layer.in_place = false;
        layer.tiled = true;
        layer.open_guard = rustgis_data::open_guard::Kept::now();
        layer.start_overview(read, Some(grid));
        layer
    }

    /// A cloud-optimised GeoTIFF read in place by its address, its overview not read yet: drawn,
    /// in its own look, once [`RasterLayer::reload`] (or [`read_together`]) has read it.
    pub fn unread_in_place(address: impl Into<String>) -> RasterLayer {
        RasterLayer {
            path: Some(address.into()),
            in_place: true,
            scaled: false,
            tiled: false,
            whole_fallback: None,
            open_guard: Default::default(),
            file_name: None,
            embedded: None,
            embedded_same: None,
            embedded_lost: false,
            subdataset: None,
            crs: None,
            time_zarr: None,
            placement: None,
            turn: None,
            scan_exif: None,
            georef: None,
            rows: None,
            earth_engine: None,
            undef_kept: false,
            style: RasterStyle::placeholder(),
            data: None,
            error: None,
            kind_refused: false,
            masked: MaskedStats::default(),
            cast: CastLight::default(),
            header_grid: HeaderGrid::default(),
            opening: None,
            overview_display: None,
            overview_progress: None,
            read_still: None,
            read_generation: next_read_generation(),
            restyle: true,
            look: None,
            pixels_said: false,
            error_said: None,
            background: false,
            read_inputs: None,
            landed_inputs: None,
            failed_at: None,
            failures: 0,
            lost_said: false,
            look_lost: None,
            palette_lost: false,
            new_rgb: NewRgb::Inactive,
            values_checked: true,
            dropped: Vec::new(),
            written: None,
            anonymous: false,
        }
    }

    /// Marks the raster layer as read without implicit S3 or saved web-service credentials.
    pub fn with_anonymous(mut self, anonymous: bool) -> RasterLayer {
        self.anonymous = anonymous;
        self
    }

    /// The address passed to the COG reader: wrapped with `rustgis-anonymous:` when `self.anonymous`
    /// is set so lazy overview and tile reads do not sign with an active S3 or web-service login.
    pub fn fetch_address(&self) -> Option<std::borrow::Cow<'_, str>> {
        let path = self.path.as_deref()?;
        // A file on this computer is read as it is: no login reaches it, and its readers don't see
        // through the wrapper.
        let local = !path.contains("://") || path.get(..7).is_some_and(|h| h.eq_ignore_ascii_case("file://"));
        if self.anonymous && !local && !path.starts_with("rustgis-anonymous:") {
            Some(std::borrow::Cow::Owned(format!("rustgis-anonymous:{path}")))
        } else {
            Some(std::borrow::Cow::Borrowed(path))
        }
    }

    /// [`RasterLayer::unread_in_place`], its overview being read: it lands as the map draws
    /// ([`RasterLayer::poll_reload`]), in the browser and on the desktop alike, and failing is
    /// said then (see [`RasterLayer::error_unsaid`]).
    pub fn opening_in_place(address: impl Into<String>) -> RasterLayer {
        let mut layer = RasterLayer::unread_in_place(address);
        let _ = layer.begin_reload();
        layer
    }

    /// The layer in the look its address gives (see [`AddressLook`]): now, when its pixels are
    /// here, else once they land.
    pub fn with_look(mut self, look: AddressLook) -> RasterLayer {
        match self.preview_ok("applying the file's display style").cloned() {
            Some(d) => {
                self.look_lost = RasterStyle::look_lost(&d, &look);
                if let Some(style) = RasterStyle::for_look(&d, &look) {
                    self.set_explicit_style(style);
                }
            }
            None => self.look = Some(look),
        }
        self
    }

    /// Marks the layer as one that couldn't be read, and why (a project opened without the
    /// connection its address needs), for [`RasterLayer::error_unsaid`] to say.
    pub fn fail(&mut self, why: impl Into<String>) {
        self.keep_preview_tiles();
        let why = why.into();
        if let Some(inputs) = self.read_inputs.take() {
            self.landed_inputs.get_or_insert((inputs.id, Err(why.clone())));
        }
        self.error = Some(why);
        self.error_said = None;
        self.failed_at = None;
    }

    /// Starts reading its overview in place by the reader the app installed, which answers later
    /// (installed by [`RasterLayer::poll_reload`] as the map draws, or waited for by
    /// [`RasterLayer::reload`] natively). What it can't start (no address, an address that isn't a
    /// tile layer's, no reader here) is the caller's to say.
    fn begin_in_place_read(&mut self) -> Result<(), String> {
        self.begin_in_place_read_or_whole(false)
    }

    /// [`RasterLayer::begin_in_place_read`]; with `whole`, a large tiled GeoTIFF on this computer
    /// whose in-place read fails on its own (not a read asked to stop) is read whole instead, off
    /// the window ([`read_whole_off_frame`]), as a waited read falls back to reading it whole
    /// ([`RasterLayer::reload`]): so a project the desktop opens needn't wait for such a file to
    /// have it (#4383). It lands as fallen back ([`RasterLayer::land_read`]), no longer tiled.
    fn begin_in_place_read_or_whole(&mut self, whole: bool) -> Result<(), String> {
        use rustgis_data::source::remote;
        let still = remote::current_still();
        remote::check_still(&still)?;
        let Some(address) = self.path.clone() else { return Err("the raster has no source".to_string()) };
        // Checked as a tile layer's address is (http(s) or s3, a host, no control characters): a
        // project edited by hand asks for nothing else. A local file read in place was found so
        // by the probe, and the reader checks its path again.
        if !self.tiled {
            crate::tiles::check_url(&address)?;
        }
        let Some(reader) = in_place_reader().lock().unwrap_or_else(|e| e.into_inner()).clone() else {
            return Err(format!("{address}: can't be read in place here"));
        };
        let fetch = self.fetch_address().map_or(address, std::borrow::Cow::into_owned);
        // A tiled file on this computer keeps what its read observes for the session log, as a
        // file read whole off the window does (#5265).
        #[cfg(not(target_arch = "wasm32"))]
        let inputs = (self.tiled && rustgis_data::provenance::active()).then(ReadInputs::new);
        #[cfg(not(target_arch = "wasm32"))]
        let sink = inputs.as_ref().map(|r| r.files.clone());
        #[cfg(not(target_arch = "wasm32"))]
        if whole && self.tiled && self.embedded.is_none() {
            let (path, scaled, undef_kept) = (fetch.clone(), self.scaled, self.undef_kept);
            let fell_back = Arc::new(AtomicBool::new(false));
            let falling = fell_back.clone();
            self.start_overview(
                |done| {
                    // Taken here, under the read's own Cancel ([`RasterLayer::start_overview`]): the
                    // reader answers on a thread of its own.
                    let context = WholeContext::current();
                    reader(
                        &fetch,
                        Box::new(move |result| {
                            keep_observed(&sink, &result);
                            match result {
                                Err(_) if WholeRead::stopped(&(context.probe.clone(), context.still.clone())).is_none() => {
                                    // A file found tiled has no subdataset, coordinate system or
                                    // placement of its own ([`reads_in_place_here`]).
                                    falling.store(true, Ordering::Relaxed);
                                    let whole: OverviewRead = Box::new(move |read| done(read.map(|(r, _)| (r, true))));
                                    queue_whole_read(context, path, None, None, None, None, undef_kept, scaled, sink, whole);
                                }
                                other => done(other.map(|raster| (raster, false))),
                            }
                        }),
                    )
                },
                None,
            );
            self.whole_fallback = Some(fell_back);
            self.read_inputs = inputs;
            return Ok(());
        }
        #[cfg(target_arch = "wasm32")]
        let _ = whole;
        self.start_overview(
            |done| {
                reader(
                    &fetch,
                    Box::new(move |result| {
                        #[cfg(not(target_arch = "wasm32"))]
                        keep_observed(&sink, &result);
                        done(result.map(|raster| (raster, false)))
                    }),
                )
            },
            None,
        );
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.read_inputs = inputs;
        }
        Ok(())
    }

    fn start_overview(&mut self, read: impl FnOnce(OverviewRead), grid: Option<Raster>) {
        use rustgis_data::source::remote;
        let still = remote::current_still();
        self.data = None;
        let slot = Arc::new(Mutex::new(None));
        let land = Arc::downgrade(&slot);
        self.opening = Some(slot);
        self.read_still = still.clone();
        self.overview_display = grid.map(|grid| OverviewDisplay::Opening(Arc::new(grid)));
        self.header_grid = HeaderGrid::default();
        self.background = true;
        self.whole_fallback = None;
        // Every overview read here offers Cancel, a preview's and one Reload Data or a project
        // opened started (a web address's, a file's read in place without a preview, or a file
        // read whole off the window).
        #[cfg(not(target_arch = "wasm32"))]
        let _probe = {
            let progress =
                Arc::new(OverviewProgress { owner: land.clone(), parent: rustgis_data::progress::current(), ..Default::default() });
            self.overview_progress = Some(progress.clone());
            rustgis_data::progress::install(Some(progress))
        };
        let scaled = self.scaled;
        let progress = self.overview_progress.clone();
        // In physical units when the layer is ([`physical_units`]): here, where the overview
        // landed, off the window natively; its work grows with the overview, not the file.
        read(Box::new(move |result| {
            let result = result.and_then(|(mut r, fallback)| {
                remote::check_still(&still)?;
                #[cfg(not(target_arch = "wasm32"))]
                rustgis_data::progress::check().map_err(|e| e.to_string())?;
                physical_units(&mut r, scaled);
                Ok((Arc::new(r), fallback))
            });
            let result = if progress.is_some_and(|p| p.cancelled.load(Ordering::Relaxed)) {
                Err(rustgis_data::DataError::Cancelled.to_string())
            } else {
                remote::check_still(&still).and(result)
            };
            if let Some(slot) = land.upgrade() {
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
                crate::source::wake();
            }
        }));
    }

    /// Why reading its overview in place failed, when, and how many reads in a row have failed:
    /// for the read to be made again once its wait is over (see [`RasterLayer::read_again`]), as a
    /// tile or a file's header is, waiting longer each time. `None` for a layer with its pixels,
    /// one being read, and one that waits for something other than time (its bucket's connection:
    /// see [`RasterLayer::fail`]).
    pub fn read_failure(&self) -> Option<(&str, Instant, u32)> {
        // A web address's read is made again; a local file's read in place that failed is the
        // file's, which Reload Data reads again, deciding afresh how.
        if !self.in_place || self.data.is_some() || self.opening.is_some() {
            return None;
        }
        Some((self.error.as_deref()?, self.failed_at?, self.failures))
    }

    /// Reads its overview again after a read that failed (see [`RasterLayer::read_failure`]),
    /// without waiting: it lands as the map draws, natively as in the browser (nothing may wait
    /// each frame). The layer keeps its error until then, and failing the same way again isn't
    /// said again.
    pub fn read_again(&mut self) {
        if self.read_failure().is_none() {
            return;
        }
        use rustgis_data::source::remote;
        let still = self.read_still.clone();
        if let Err(e) = remote::check_still(&still) {
            self.fail(e);
            return;
        }
        self.read_generation = next_read_generation();
        if let Err(e) = remote::with_optional_still(still, || self.begin_in_place_read()) {
            self.land(Err(e));
        }
    }

    /// Reads the pixels again from the path or the embedded file (after a project opens). A
    /// layer read in place is waited for natively (at most two minutes), as a file is read;
    /// another layer's S3 or login-wrapped address is downloaded whole, keeping its wrapper. A
    /// layer that follows the time slider is left to the engine, which reads the step shown.
    pub fn reload(&mut self) -> Result<(), String> {
        self.reload_in(true)
    }

    /// Whether its pixels are read from a GeoPackage, whose coverage's scale and offset are
    /// always applied: [`RasterLayer::scaled`] changes nothing there.
    pub fn reads_geopackage(&self) -> bool {
        use rustgis_data::{login_address, s3_address};
        let name = if self.embedded.is_some() {
            self.file_name.as_deref()
        } else {
            // A local file's name may hold the `?` and `#` that end an address's.
            self.path.as_deref().map(|path| {
                let inner = login_address::inner(s3_address::inner(path));
                if inner.contains("://") { inner.split(['?', '#']).next().unwrap_or(inner) } else { inner }
            })
        };
        name.is_some_and(rustgis_data::raster::is_gpkg_name)
    }

    /// The other units its values can be read again in ([`RasterLayer::read_scaled`], `true`:
    /// physical), `None` when there is nothing to switch: unread, no scale or offset that can be
    /// applied, or a GeoPackage's (#3954). `None` too in the browser for a file read from its
    /// address as the map draws, whose new read couldn't be checked before it replaced this one.
    pub fn other_units(&self) -> Option<bool> {
        let data = self.preview_ok("reading scale and offset metadata").filter(|_| !self.reads_geopackage())?;
        if cfg!(target_arch = "wasm32") && self.reads_later_in_browser() {
            return None;
        }
        if data.in_physical_units { Some(false) } else { data.applicable_scales().iter().any(Option::is_some).then_some(true) }
    }

    /// The layer read again from its source with its bands' scales and offsets applied or not
    /// ([`RasterLayer::scaled`], #3954), this one left as it was. Waited for natively, a download
    /// too; in the browser one read by its address has no pixels yet, and lands as the map draws.
    pub fn read_scaled(&self, scaled: bool) -> Result<RasterLayer, String> {
        let mut layer = self.clone().with_scaled(scaled);
        layer.reset_replacement_read();
        self.open_guard.with(|| {
            layer.reload()?;
            #[cfg(not(target_arch = "wasm32"))]
            layer.wait_for_read(Instant::now() + rustgis_data::raster::IN_PLACE_WAIT)?;
            Ok::<(), String>(())
        })?;
        Ok(layer)
    }

    /// Whether [`RasterLayer::reload`] downloads the file through a sign-in or from S3.
    fn downloads_through_wrapper(&self) -> bool {
        self.embedded.is_none()
            && self.path.as_deref().is_some_and(|p| {
                rustgis_data::login_address::is_wrapper(p)
                    || rustgis_data::s3_address::is_wrapper(p)
                    || p.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("s3://"))
            })
    }

    /// Whether the browser's [`RasterLayer::reload`] is still reading as it returns: a file read in
    /// place, or one downloaded through a sign-in or from S3.
    pub fn reads_later_in_browser(&self) -> bool {
        self.time_zarr.is_none() && (self.reads_in_place() || self.downloads_through_wrapper())
    }

    /// [`RasterLayer::reload`] without waiting for a layer read in place: its overview lands as
    /// the map draws ([`RasterLayer::poll_reload`]), natively as in the browser, so a command on
    /// the desktop's own thread isn't held by a slow host. The error is a read that can't start.
    pub fn begin_reload(&mut self) -> Result<(), String> {
        self.reload_in(false)
    }

    fn reload_in(&mut self, wait: bool) -> Result<(), String> {
        if self.time_zarr.is_some() {
            return Ok(());
        }
        use rustgis_data::source::remote;
        let still = remote::current_still();
        remote::check_still(&still)?;
        self.read_generation = next_read_generation();
        self.read_still = still;
        self.opening = None;
        self.overview_display = None;
        self.overview_progress = None;
        self.error = None;
        self.kind_refused = false;
        self.failed_at = None;
        self.failures = 0;
        self.background = false;
        // A reload that discards an in-flight captured read reports why to the open's log entry,
        // without clobbering an already-landed outcome waiting to be collected.
        if let Some(inputs) = self.read_inputs.take() {
            self.landed_inputs.get_or_insert((inputs.id, Err("reloaded before it landed".to_string())));
        }
        // A large tiled GeoTIFF on this computer is read in place, as a web address's is (#2761):
        // asked each time it is read where the read is waited for (the probe reads the file's
        // header), as the file may have been written again since; a read that isn't waited for
        // keeps what was found (a window's open finds it as the project is read, `defers_at_open`
        // in the engine). A waited read falls back to a whole read below when the in-place read
        // fails; one not waited for, off the window ([`RasterLayer::begin_in_place_read_or_whole`]).
        if wait {
            self.tiled = reads_in_place_here(self);
        }
        // Read in place: its overview, by the reader the app installed; waited for natively when
        // asked to (as a file is read), else landing later, as always in the browser. A local
        // file whose overview can't be read so after all is read whole, as it was added.
        if self.reads_in_place() {
            // Not waited for, a tiled file whose in-place read fails is read whole off the window.
            let read = self.begin_in_place_read_or_whole(!wait);
            #[cfg(not(target_arch = "wasm32"))]
            let read = match read {
                // Waited for: what the reader's thread observed is this command's own (#5265),
                // not an open's to add later. Taken first, so landing leaves `landed_inputs` be.
                Ok(()) if wait => {
                    let observed = self.read_inputs.take();
                    let waited = self.wait_for_read(Instant::now() + rustgis_data::raster::IN_PLACE_WAIT);
                    if waited.is_ok()
                        && let Some(observed) = observed
                    {
                        let files = std::mem::take(&mut *observed.files.lock().unwrap_or_else(|e| e.into_inner()));
                        rustgis_data::provenance::record(files);
                    }
                    waited
                }
                other => other,
            };
            #[cfg(target_arch = "wasm32")]
            let _ = wait;
            match read {
                // The in-place reader failing on its own, not a read asked to stop (a Cancel, a
                // project replaced), which the whole read below wouldn't stop for.
                Err(_) if self.tiled && rustgis_data::source::remote::check_still(&self.read_still).is_ok() => {
                    self.tiled = false;
                    // The whole read below is waited for: it says its own failure, not a notice.
                    self.background = !wait;
                    self.opening = None;
                    self.error = None;
                    self.kind_refused = false;
                    self.failed_at = None;
                    self.failures = 0;
                }
                Err(e) => {
                    self.error = Some(e.clone());
                    self.error_said = None;
                    return Err(e);
                }
                Ok(()) => return Ok(()),
            }
        }
        if self.downloads_through_wrapper()
            && let Some(path) = self.path.as_deref()
        {
            let name = rustgis_data::login_address::inner(rustgis_data::s3_address::inner(path))
                .split(['?', '#'])
                .next()
                .unwrap_or("raster.tif")
                .to_string();
            let fetch_path = self.fetch_address().unwrap_or(std::borrow::Cow::Borrowed(path)).into_owned();
            let placement = self.scan_placement();
            let scaled = self.scaled;
            // A PDF's page, read again from the download.
            let page = self.subdataset.clone();
            let crs = self.crs.clone();
            let slot = Arc::new(Mutex::new(None));
            let land = slot.clone();
            let still = self.read_still.clone();
            self.data = None;
            self.opening = Some(slot);
            rustgis_data::source::remote::fetch_whole(
                &fetch_path,
                Box::new(move |result| {
                    let result = remote::check_still(&still)
                        .and(result.map_err(|e| match e {
                            rustgis_data::source::remote::Failed::Other(message) => message,
                            rustgis_data::source::remote::Failed::Network(cause, message) => cause.code().message(message),
                            _ => "The raster could not be downloaded.".to_string(),
                        }))
                        .and_then(|bytes| {
                            rustgis_data::raster::read_shared_page_with_crs(
                                &name,
                                Arc::new(bytes),
                                page.as_deref(),
                                placement.is_none(),
                                crs.as_deref(),
                            )
                            .and_then(|r| placed(r, placement))
                            .map(|mut r| {
                                physical_units(&mut r, scaled);
                                Arc::new(r)
                            })
                            .map_err(|e| read_error(&e, Some(&name)))
                        });
                    *land.lock().unwrap_or_else(|e| e.into_inner()) = Some(result.map(|raster| (raster, false)));
                    crate::source::wake();
                }),
            );
            return Ok(());
        }
        // Not waited for (a project the desktop opens, #4383): the file is read whole off the window
        // ([`read_whole_off_frame`]) and lands as the window draws its frames
        // ([`RasterLayer::poll_preview_hold`]), with the status row's Cancel. Most reads answer it
        // as they go; a few run to their end ([`ReadTurn`]).
        #[cfg(not(target_arch = "wasm32"))]
        if !wait
            && self.embedded.is_none()
            && let Some(path) = self.path.clone()
        {
            let (subdataset, crs, placement, undef_kept) =
                (self.subdataset.clone(), self.crs.clone(), self.scan_placement(), self.undef_kept);
            // Read with them, which says they are ignored; forgotten once the read lands
            // ([`RasterLayer::land`]), so one that fails keeps them, as a waited read does.
            let scaled = self.scaled;
            // The files it reads are kept for the session log when the command that starts it is
            // captured: the reader's thread isn't, so it keeps its own and the landing hands them on.
            let inputs = rustgis_data::provenance::active().then(ReadInputs::new);
            let sink = inputs.as_ref().map(|r| r.files.clone());
            self.start_overview(|done| read_whole_off_frame(path, None, subdataset, crs, placement, undef_kept, scaled, sink, done), None);
            self.read_inputs = inputs;
            return Ok(());
        }
        // A raster the project holds, not waited for (#4383): decoded off the window as a file is,
        // with the same Cancel; it reads no file, so nothing is kept for the session log.
        #[cfg(not(target_arch = "wasm32"))]
        if !wait && let Some(bytes) = self.embedded.clone() {
            let held = HeldFile { bytes, exif: self.scan_exif, named: self.file_name.is_some() };
            let name = self.file_name.clone().unwrap_or_else(|| "raster.tif".to_string());
            let (subdataset, crs, placement, scaled) = (self.subdataset.clone(), self.crs.clone(), self.scan_placement(), self.scaled);
            self.start_overview(|done| read_whole_off_frame(name, Some(held), subdataset, crs, placement, false, scaled, None, done), None);
            return Ok(());
        }
        // A scan goes back where it was laid (a GeoTIFF opened `as` a scan is one again).
        let r = if let Some(bytes) = &self.embedded {
            read_held(
                self.file_name.as_deref().unwrap_or("raster.tif"),
                bytes.clone(),
                self.subdataset.as_deref(),
                self.crs.as_deref(),
                self.scan_placement(),
                self.scan_exif,
            )
        } else if let Some(p) = &self.path {
            self.read_placed(p, self.subdataset.as_deref(), true)
        } else {
            // Kept like any failed read, so the layer is shown as unread.
            let error = "the raster has no source".to_string();
            self.error = Some(error.clone());
            return Err(error);
        };
        match r {
            Ok(mut r) => {
                physical_units(&mut r, self.scaled);
                self.forget_ignored_options(&r);
                self.repair_style(&r);
                self.say_stored_values(&r);
                self.data = Some(LayerPixels::new(Arc::new(r)));
                self.pixels_said = false;
                self.lost_said = false;
                Ok(())
            }
            Err(e) => {
                let name = if self.embedded.is_some() { self.file_name.as_deref() } else { self.path.as_deref() };
                let e = read_error(&e, name);
                self.error = Some(e.clone());
                self.data = None;
                Err(e)
            }
        }
    }

    /// Waits (natively, until `deadline`) for a read under way, then installs it.
    #[cfg(not(target_arch = "wasm32"))]
    fn wait_for_read(&mut self, deadline: Instant) -> Result<(), String> {
        self.wait_for_read_ending(deadline).map_err(|(e, _)| e)
    }

    /// [`RasterLayer::wait_for_read`], saying with an error whether the read ended without its
    /// pixels ([`Unread::read_failed`]) rather than the wait.
    #[cfg(not(target_arch = "wasm32"))]
    fn wait_for_read_ending(&mut self, deadline: Instant) -> Result<(), (String, bool)> {
        let Some(slot) = self.opening.clone() else { return Ok(()) };
        let _waiting = WaitingForRead::new(self.path.as_deref().unwrap_or_default());
        loop {
            rustgis_data::progress::check().map_err(|e| (e.to_string(), false))?;
            if let Err(e) = rustgis_data::source::remote::check_still(&self.read_still) {
                self.opening = None;
                self.fail(e.clone());
                return Err((e, false));
            }
            if self.cancelled_from_status_row() {
                self.settle_cancelled_read();
                return self.error.clone().map_or(Ok(()), |e| Err((e, true)));
            }
            if let Some(result) = slot.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                self.opening = None;
                // A project replaced since the look above ends the wait, not the read: its read
                // answers so, and is no failure of the file's to draw the map without.
                if result.is_err()
                    && let Err(e) = rustgis_data::source::remote::check_still(&self.read_still)
                {
                    self.fail(e.clone());
                    return Err((e, false));
                }
                self.land_read(result);
                return self.error.clone().map_or(Ok(()), |e| Err((e, true)));
            }
            // A file on this computer read whole off the window may wait its turn behind others,
            // or take long on a large file: waited for until it lands, a Cancel or the project
            // replaced, not for a server's answer.
            if Instant::now() >= deadline && !self.reads_whole_off_window() {
                let address = self.path.clone().unwrap_or_default();
                let e = format!("{address}: no answer in two minutes");
                self.opening = None;
                self.land_read(Err(e.clone()));
                return Err((e, false));
            }
            std::thread::sleep(web_time::Duration::from_millis(10));
        }
    }

    /// Its pixels, the first time they are asked for after they landed (added with them, or read
    /// in place later: in the browser, a project, an import), so what reading them lost (a colour
    /// table missing, an overview held) is said once for them.
    pub fn pixels_unsaid(&mut self) -> Option<Arc<Raster>> {
        if self.pixels_said {
            return None;
        }
        let d = self.preview_ok("reporting losses from loading this preview").cloned()?;
        self.pixels_said = true;
        Some(d)
    }

    /// The layer, opened from a tile layer whose `dropped` settings (`"attribution"`, `"legend"`,
    /// `"zoom range"`, `"bounds"`, `"overlay"`) a raster layer hasn't, so they aren't kept: said
    /// once, by [`RasterLayer::dropped_unsaid`].
    pub fn from_tiles_dropping(mut self, dropped: Vec<&'static str>) -> RasterLayer {
        self.dropped = dropped;
        self
    }

    /// The tile layer settings dropped when this layer was opened from one, the first time they
    /// are asked for.
    pub fn dropped_unsaid(&mut self) -> Vec<&'static str> {
        std::mem::take(&mut self.dropped)
    }

    /// Applies an explicit style, including while the source's pixels are still arriving.
    pub(crate) fn set_explicit_style(&mut self, style: RasterStyle) {
        self.style = style;
        self.restyle = false;
        self.new_rgb = NewRgb::Explicit;
    }

    /// Starts a newly added raster in RGB if it still has its original default style.
    pub fn choose_default_rgb(&mut self, defaults: &RasterDefaults) {
        if matches!(self.new_rgb, NewRgb::Explicit) {
            return;
        }
        if let Some(raster) = self.preview_ok("choosing a display style").cloned()
            && self.style == RasterStyle::default_for(&raster)
        {
            self.apply_default_rgb(&raster, defaults.stretch, defaults.resampling);
        } else if self.data.is_none() && self.restyle {
            // The saved placeholder carries the preferences until the raster's kind is known.
            self.style.renderer = RasterRenderer::Stretch { band: 0, ramp: defaults.ramp.clone(), invert: defaults.invert, stops: None };
            self.style.stretch = defaults.stretch;
            self.style.resampling = defaults.resampling;
        }
    }

    fn apply_default_rgb(&mut self, raster: &Raster, stretch: Stretch, resampling: Resampling) {
        if let Some(rgb) = default_rgb_style(&mut self.style, raster, stretch, resampling) {
            self.new_rgb = rgb;
        }
    }

    /// Whether an assumed mapping still needs to be reported after applying any explicit style.
    pub fn assumed_rgb_unsaid(&mut self) -> bool {
        let NewRgb::Assumed([red, green, blue]) = self.new_rgb else { return false };
        self.new_rgb = NewRgb::Inactive;
        matches!(self.style.renderer, RasterRenderer::Rgb { red: r, green: g, blue: b } if (r, g, b) == (red, green, blue))
    }

    /// Whether what reading its pixels lost, or why it failed, has been said ([`Self::lost_unsaid`],
    /// [`Self::error_unsaid`]).
    pub fn has_said_reading(&self) -> bool {
        self.lost_said || self.said_its_error()
    }

    /// Whether the failure it has now was said, not only one before it.
    fn said_its_error(&self) -> bool {
        self.error.is_some() && self.error_said == self.error
    }

    /// `copy`, made of this layer, has said what reading its pixels lost or why it failed: not said
    /// again here, unless it was read again since.
    pub fn reading_said_by(&mut self, copy: &RasterLayer) {
        // One whose read ended meanwhile takes its pixels now: they are said unread until then.
        self.poll_reload();
        let same = match (&self.data, &copy.data) {
            (Some(own), Some(copied)) => {
                let of = "telling whether two layers hold one read";
                Arc::ptr_eq(own.preview_ok(of), copied.preview_ok(of))
            }
            _ => false,
        };
        if same && copy.lost_said {
            self.lost_said = true;
            self.look_lost = None;
            self.palette_lost = false;
        }
        if copy.said_its_error() && self.error == copy.error {
            self.error_said.clone_from(&copy.error_said);
        }
    }

    /// What reading its pixels left out (`Raster::lost`) or repairing its style changed, the
    /// first time it is asked for after they landed, so it is said once: as the layer is added,
    /// as its project opens, or when they land later (the browser).
    pub fn lost_unsaid(&mut self) -> rustgis_data::loss::Notes {
        use rustgis_data::loss::{LossCode, Note, Notes};
        let mut lost = if self.lost_said {
            Notes::new()
        } else {
            self.lost_said = self.data.is_some();
            self.preview_ok("reporting losses from loading this preview").map(|d| d.lost.clone()).unwrap_or_default()
        };
        // A look or repair can change after the pixels' losses were already said.
        lost.extend(self.look_lost.take());
        if std::mem::take(&mut self.palette_lost) {
            lost.push(Note::loss(
                LossCode::ChangedRepaired,
                "its source has no colour table: Colormap was replaced with the source's default renderer; the other symbology settings were kept",
            ));
        }
        lost
    }

    /// Repair without changing the shared pixels, keeping the fallback notice until consumed.
    fn repair_style(&mut self, r: &Raster) {
        self.palette_lost |= matches!(self.style.renderer, RasterRenderer::Colormap { .. }) && !matches!(r.color, ColorHint::Palette(_));
        self.style.repair(r);
    }

    /// Leaves a notice, as a saved layer's pixels are read, when its style names values of a file
    /// whose 0 is white: RustGIS read such values inverted before 0.10, and a project doesn't say
    /// which its style's are. A stretch worked out from the pixels draws as it did.
    fn say_stored_values(&mut self, r: &Raster) {
        if !std::mem::replace(&mut self.values_checked, true) && r.white_is_zero
            && self.style.names_values()
            // Stops came after 0.10 (#4002).
            && self.style.renderer.stops().is_none()
        {
            let said = "its file says 0 is white: RustGIS before 0.10 inverted its values, and they are now read as stored. If its ranges, \
                        classes or mask were set before 0.10, set them again";
            self.look_lost = Some(self.look_lost.take().map_or_else(|| said.to_string(), |l| format!("{l}; {said}")));
        }
    }

    /// Why a layer read in place, or one whose read was started without waiting, couldn't be read,
    /// the first time it is asked for after the read failed or was cancelled, so it is said once (a
    /// project, an import or the browser read it after adding it). A read waited for says its own.
    pub fn error_unsaid(&mut self) -> Option<String> {
        // Without a failure now, one said before is kept, to compare with that of the read it waits
        // for.
        let error = self.error.as_ref().filter(|_| self.reads_in_place() || self.background)?;
        if self.error_said.as_ref() == Some(error) {
            return None;
        }
        self.error_said = Some(error.clone());
        self.error_said.clone()
    }

    /// Keeps the failure `live`, this layer as it was until Undo or a rollback brought this one
    /// back, has said, so the read this one still waits for, or gave up on, isn't said again for
    /// failing the same way.
    pub fn keep_error_said(&mut self, live: &RasterLayer) {
        if self.error_said.is_none() && self.path == live.path && self.subdataset == live.subdataset {
            self.error_said.clone_from(&live.error_said);
        }
    }

    /// Installs a completed remote read; each render copy can observe the same shared result.
    pub(crate) fn poll_reload(&mut self) -> bool {
        let Some(slot) = self.opening.as_ref() else { return false };
        if let Err(e) = rustgis_data::source::remote::check_still(&self.read_still) {
            self.opening = None;
            self.fail(e);
            crate::source::another_frame();
            return false;
        }
        if self.cancelled_from_status_row() {
            self.settle_cancelled_read();
            crate::source::another_frame();
            return false;
        }
        let Some(result) = slot.lock().unwrap_or_else(|e| e.into_inner()).clone() else { return true };
        self.opening = None;
        self.land_read(result);
        // Installed while the map draws: a frame after it says what reading them lost.
        crate::source::another_frame();
        false
    }

    /// Whether the status row's Cancel ([`RasterLayer::cancel_overview`]) asked its read to stop.
    fn cancelled_from_status_row(&self) -> bool {
        self.overview_progress.as_ref().is_some_and(|p| p.cancelled.load(Ordering::Relaxed))
    }

    /// Ends a cancelled read without waiting for its worker, which may be in a decoder that looks
    /// at no Cancel (#4777). The worker keeps its flag set, and what it answers with is dropped.
    fn settle_cancelled_read(&mut self) {
        self.opening = None;
        self.land_read(Err(rustgis_data::DataError::Cancelled.to_string()));
    }

    fn land_read(&mut self, result: Result<OpenedRaster, String>) {
        if self.overview_progress.take().is_some_and(|p| p.cancelled.load(Ordering::Relaxed)) {
            // A raster the project holds has no file for Reload Data to read: the project has it,
            // and opening the project again decodes it (#4383).
            let recovery = if self.in_place {
                "Add the remote address again"
            } else if self.embedded.is_some() {
                "Open the project again"
            } else {
                "Use Reload Data"
            };
            self.fail(format!("Reading the raster overview was cancelled. {recovery} to read it again."));
            return;
        }
        let result = result.map(|(raster, fallback)| {
            if fallback {
                self.tiled = false;
            }
            raster
        });
        self.land(result);
    }

    /// Leaves the verified drawing geometry available when a hold fails. These layers
    /// can still draw source tiles, but the opening and its progress are over.
    fn keep_preview_tiles(&mut self) {
        self.overview_progress = None;
        if let Some(OverviewDisplay::Opening(grid)) = self.overview_display.as_mut() {
            self.overview_display = Some(OverviewDisplay::Dropped(grid.clone()));
        }
    }

    /// Installs pixels read (or why they couldn't be): in the file's own look for a layer added
    /// before they arrived, else in its style, repaired for them.
    fn land(&mut self, result: Result<Arc<Raster>, String>) {
        if let Some(inputs) = self.read_inputs.take() {
            // Copied, not taken: a render copy of this layer lands the same read too.
            self.landed_inputs = Some((
                inputs.id,
                match &result {
                    Ok(_) => Ok(inputs.files.lock().unwrap_or_else(|e| e.into_inner()).clone()),
                    Err(e) => Err(e.clone()),
                },
            ));
        }
        match result {
            Ok(raster) => {
                self.pixels_said = false;
                self.lost_said = false;
                self.forget_ignored_options(&raster);
                let look = self.look.take();
                if let Some(look) = &look {
                    self.look_lost = RasterStyle::look_lost(&raster, look);
                }
                if std::mem::take(&mut self.restyle) {
                    let rotation = self.style.rotation;
                    let look = look.and_then(|look| RasterStyle::for_look(&raster, &look));
                    match look {
                        Some(style) => self.set_explicit_style(style),
                        None => {
                            let defaults = self.pending_defaults();
                            self.style = RasterStyle::default_with(&raster, &defaults);
                            self.apply_default_rgb(&raster, defaults.stretch, defaults.resampling);
                        }
                    }
                    // The look is the file's or its address's; the rotation was set while they were
                    // read (`raster.rotation`), and stays.
                    self.style.rotation = rotation;
                } else {
                    self.repair_style(&raster);
                }
                self.say_stored_values(&raster);
                self.data = Some(LayerPixels::new(raster));
                self.header_grid = HeaderGrid::default();
                if matches!(self.overview_display, Some(OverviewDisplay::Opening(_))) {
                    self.overview_display = Some(OverviewDisplay::Opened);
                }
                self.error = None;
                self.error_said = None;
                self.kind_refused = false;
                self.failed_at = None;
                self.failures = 0;
            }
            Err(error) => {
                self.keep_preview_tiles();
                // A read made again that fails as before (see `read_again`) isn't said again: what
                // was said is kept to compare with.
                self.error = Some(error);
                self.failed_at = Some(Instant::now());
                self.failures = self.failures.saturating_add(1);
            }
        }
    }

    /// Statistics of the renderer's bands (one per band, in its order) without the pixels the
    /// style's mask hides, for the stretch; `None` without a mask. Worked out once (from a sample
    /// of a large raster) and kept until the mask, the bands or the pixels change.
    pub fn masked_stats(&self) -> Option<Arc<Vec<BandStats>>> {
        let r = self.preview_ok("masked statistics for display")?;
        let mask = &self.style.mask;
        if mask.is_empty() {
            return None;
        }
        let bands = self.style.renderer.bands();
        if let Some((m, b, w, stats)) = self.masked.0.lock().ok()?.as_ref()
            && m == mask
            && *b == bands
            && Weak::ptr_eq(w, &Arc::downgrade(r))
        {
            return Some(stats.clone());
        }
        // Worked out without holding the lock.
        let stats = Arc::new(bands.iter().map(|b| mask.stats(r, *b)).collect::<Vec<_>>());
        if let Ok(mut cache) = self.masked.0.lock() {
            *cache = Some((mask.clone(), bands, Arc::downgrade(r), stats.clone()));
        }
        Some(stats)
    }

    /// What a frame draws it from ([`crate::look`]): its settings and its pixels' allocation, which
    /// doesn't keep them. `None` when drawing reads more than it holds: read in place (the part in
    /// view is read as the map draws), still being read, or lit by cast shadows, sky or texture
    /// worked out in the background.
    pub fn look(&self) -> Option<RasterLook> {
        let RasterLayer {
            path,
            in_place,
            // How its pixels were read, which `data` holds.
            scaled: _,
            // Read in place too.
            tiled,
            // How a read under way goes on, not how it draws.
            whole_fallback: _,
            // Who may read its file, not how it draws.
            open_guard: _,
            // Read into `data`, compared itself.
            file_name: _,
            embedded: _,
            embedded_same: _,
            embedded_lost: _,
            subdataset,
            crs,
            time_zarr,
            placement,
            // Applied to the pixels in data.
            turn: _,
            scan_exif: _, // Applied to the pixels in data.
            // Made again from the file as the layer is read, not what draws.
            georef: _,
            // Where its cells came from, not how they draw.
            rows: _,
            earth_engine: _,
            // How its pixels were read, which `data` holds.
            undef_kept: _,
            style,
            data,
            // What it says, not what it draws.
            error: _,
            kind_refused: _,
            // Worked out from the pixels and the style.
            masked: _,
            cast: _,
            opening,
            overview_display: _,
            header_grid: _,
            overview_progress: _,
            // What may stop its read, kept after the read: `opening` says one is under way. Every
            // read keeps one, so a file read off the window would otherwise never be kept drawn.
            read_still: _,
            read_generation: _,
            restyle,
            look,
            pixels_said: _,
            error_said: _,
            background: _,
            read_inputs: _,
            landed_inputs: _,
            failed_at: _,
            failures: _,
            lost_said: _,
            look_lost: _,
            palette_lost: _,
            new_rgb: _,
            values_checked: _,
            dropped: _,
            written: _,
            anonymous: _,
        } = self;
        if *in_place || *tiled || opening.is_some() || self.casts_shadows() {
            return None;
        }
        Some(RasterLook {
            path: path.clone(),
            subdataset: subdataset.clone(),
            crs: crs.clone(),
            time_zarr: time_zarr.clone(),
            placement: *placement,
            style: style.clone(),
            restyle: *restyle,
            look: look.clone(),
            data: Arc::downgrade(data.as_ref()?.preview_ok("comparing drawing allocations")),
        })
    }

    /// Whether it is a scan laid over the view that is read from a file on this computer or held bytes:
    /// what a fit kept on the layer (`keepSource`) is made again from.
    pub fn is_keepable_scan(&self) -> bool {
        // One read at reduced size is not the file's pixels: kept for a fit only when read whole.
        self.placement.is_some()
            && self.data.as_ref().is_none_or(|pixels| pixels.whole().is_some_and(|raster| !raster.in_physical_units))
            && (self.embedded.is_some() || self.path.as_deref().is_some_and(crate::paths::is_local))
    }

    /// The scan as its file reads, laid as it was when added and not yet fitted ([`RasterLayer::georef`]
    /// left out): the pixels its control points are in. Waited for, so for a thread of its own; one read
    /// of the whole file, with no Cancel look inside it (the caller looks before). For a file on this computer
    /// or held bytes: the caller refuses a web address (see [`RasterLayer::is_keepable_scan`]).
    pub fn read_source(&self) -> Result<Raster, String> {
        // Its own file is read again under the open guard it kept, as `relinked` does.
        self.open_guard.with(|| self.read_source_here())
    }

    fn read_source_here(&self) -> Result<Raster, String> {
        let mut source = self.clone();
        source.georef = None;
        // The pixels the control points (and a turn) start from are the file's, not turned.
        source.turn = None;
        let read = if let Some(bytes) = &source.embedded {
            read_held(
                source.file_name.as_deref().unwrap_or("raster.tif"),
                bytes.clone(),
                source.subdataset.as_deref(),
                source.crs.as_deref(),
                source.scan_placement(),
                source.scan_exif,
            )
        } else if let Some(p) = &source.path {
            source.read_placed(p, source.subdataset.as_deref(), true)
        } else {
            return Err("the raster has no source".to_string());
        };
        let name = if source.embedded.is_some() { source.file_name.as_deref() } else { source.path.as_deref() };
        let mut r = read.map_err(|e| read_error(&e, name))?;
        physical_units(&mut r, source.scaled);
        Ok(r)
    }

    /// Whether it is drawn with cast shadows, sky visibility or texture (Shaded Relief with a
    /// shadow, a sky or a texture above 0): its frames are drawn again as they land (see
    /// [`RasterLayer::cast_shadows`]).
    pub fn casts_shadows(&self) -> bool {
        matches!(self.style.renderer, RasterRenderer::ShadedRelief { shadow, sky, texture, adapt, .. } if shadow > 0.0 || sky > 0.0 || texture > 0.0 || adapt > 0.0)
    }

    /// How many wait for its cast shadows, sky or texture now (exports), its copies' too: for tests of what
    /// an export waits for.
    #[doc(hidden)]
    pub fn cast_shadow_waiters(&self) -> usize {
        let Ok(jobs) = self.cast.0.lock() else { return 0 };
        jobs.iter().map(|j| j.work.waiting.load(std::sync::atomic::Ordering::SeqCst)).sum()
    }

    /// How many light jobs it and its copies keep, including finished ones: for tests of whether
    /// drawing started work, without starting any work through the inspection itself.
    #[doc(hidden)]
    pub fn cast_shadow_jobs(&self) -> usize {
        self.cast.0.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// The light its cast shadows leave on each cell (see [`crate::shadow::light`]), when it is
    /// drawn as Shaded Relief with shadows. Worked out once per pixels, band, sun (its softness
    /// too), Z factor and mask and kept: each owner's latest, and a few of suns left, for going back.
    /// `owner` is who draws it (its map's and its layer's live identities, see
    /// [`crate::Layer::instance_id`]; a layer's id repeats from map to map): a new sun from the
    /// same owner stops the work
    /// for its last one, unless something waits for it. Natively it is worked out on a thread of
    /// its own, then `landed` is called (the map asks to be drawn again); with `wait`, as an
    /// export does, this waits for it. The browser, which has one thread, works it out here, for
    /// at most [`crate::shadow::MAX_BROWSER_CELLS`] cells.
    pub fn cast_shadows(&self, wait: bool, owner: (u64, u64), landed: impl FnOnce() + Send + 'static) -> CastShadows {
        let RasterRenderer::ShadedRelief { azimuth, altitude, shadow, shadow_softness, .. } = self.style.renderer else {
            return CastShadows::None;
        };
        let finite = azimuth.is_finite() && altitude.is_finite();
        // The half disc traced, not the setting: none and the default's own value share a grid.
        let soft_edge = crate::shadow::soft_edge(shadow_softness);
        self.light_grid(Grid::Shadows { azimuth, altitude, soft_edge }, shadow > 0.0 && finite, wait, owner, landed)
    }

    /// The share of the sky each cell sees (see [`crate::shadow::sky`]), when it is drawn as
    /// Shaded Relief with a sky above 0: worked out once per pixels, band, Z factor and mask, then
    /// kept, waited for and said as [`RasterLayer::cast_shadows`] has its light (each owner's
    /// latest is kept, whatever its sun).
    pub fn sky_view(&self, wait: bool, owner: (u64, u64), landed: impl FnOnce() + Send + 'static) -> CastShadows {
        let RasterRenderer::ShadedRelief { sky, .. } = self.style.renderer else {
            return CastShadows::None;
        };
        self.light_grid(Grid::Sky, sky > 0.0, wait, owner, landed)
    }

    /// Its texture as a light grid (see [`crate::texture_light::grid`]), when it is drawn as Shaded
    /// Relief with a texture above 0 (#3146): worked out once per pixels and band, then kept,
    /// waited for and said as [`RasterLayer::cast_shadows`] has its light (each owner's latest is
    /// kept). Its alpha and percentiles are the tool's defaults, [`crate::texture_light::ALPHA`],
    /// [`crate::texture_light::LOW_PERCENT`] and [`crate::texture_light::HIGH_PERCENT`].
    pub fn texture_light(&self, wait: bool, owner: (u64, u64), landed: impl FnOnce() + Send + 'static) -> CastShadows {
        let RasterRenderer::ShadedRelief { texture, .. } = self.style.renderer else {
            return CastShadows::None;
        };
        use crate::texture_light::{ALPHA, HIGH_PERCENT, LOW_PERCENT};
        self.light_grid(Grid::Texture { alpha: ALPHA, low: LOW_PERCENT, high: HIGH_PERCENT }, texture > 0.0, wait, owner, landed)
    }

    /// How the light turns on each cell toward the major landforms (see [`crate::adapt::turns`] and
    /// [`crate::adapt::byte_turn`]), when it is drawn as Shaded Relief adapting its light (#3149):
    /// worked out once per pixels, band, mask, sun azimuth and `adapt`, then kept, waited for and
    /// said as [`RasterLayer::cast_shadows`] has its light.
    pub fn light_turns(&self, wait: bool, owner: (u64, u64), landed: impl FnOnce() + Send + 'static) -> CastShadows {
        let RasterRenderer::ShadedRelief { azimuth, adapt, .. } = self.style.renderer else {
            return CastShadows::None;
        };
        // Not a number is none, as everywhere else.
        let adapt = if adapt.is_finite() { adapt.clamp(0.0, crate::adapt::ADAPT_MAX) } else { 0.0 };
        self.light_grid(Grid::Turns { azimuth, adapt }, adapt > 0.0 && azimuth.is_finite(), wait, owner, landed)
    }

    /// The `grid` of [`RasterLayer::cast_shadows`], [`RasterLayer::sky_view`],
    /// [`RasterLayer::texture_light`] or [`RasterLayer::light_turns`], when `on`.
    fn light_grid(&self, grid: Grid, on: bool, wait: bool, owner: (u64, u64), landed: impl FnOnce() + Send + 'static) -> CastShadows {
        let RasterRenderer::ShadedRelief { band, z_factor, .. } = self.style.renderer else {
            return CastShadows::None;
        };
        let Some(r) = self.preview_ok("checking eligibility for relief lighting").filter(|_| on && z_factor.is_finite()) else {
            return CastShadows::None;
        };
        let not_drawn = grid.not_drawn();
        // Read in place, the layer holds an overview; the part in view is read as the map draws.
        if self.reads_in_place() && r.overview.is_some_and(|(w, _)| w > r.width) {
            return CastShadows::Unavailable(format!("{not_drawn}: it is read in place, and only its overview is held"));
        }
        let cells = r.width as usize * r.height as usize;
        if cfg!(target_arch = "wasm32") && cells > crate::shadow::MAX_BROWSER_CELLS {
            return CastShadows::Unavailable(format!(
                "{not_drawn}: in the browser it is worked out for rasters of at most {} cells, and it has {cells}",
                crate::shadow::MAX_BROWSER_CELLS
            ));
        }
        // Traced over the heights smoothed as the relief's light is (#3145), at the size drawn. The
        // texture is of the cells' own heights, whatever the mask and Z factor: its grid is shared.
        let texture = matches!(grid, Grid::Texture { .. });
        let generalize = match self.style.renderer {
            RasterRenderer::ShadedRelief { generalize, .. } if generalize > 0.0 && !texture => generalize.min(GENERALIZE_MAX),
            _ => 0.0,
        };
        // The light's turns read the landforms from heights generalised their own way, without the
        // Z factor: grids of other settings share them (the mask still counts).
        let turns = matches!(grid, Grid::Turns { .. });
        let generalize = if turns { 0.0 } else { generalize };
        let (mask, z_factor) = if texture {
            (RasterMask::default(), 1.0)
        } else if turns {
            (self.style.mask.clone(), 1.0)
        } else {
            (self.style.mask.clone(), z_factor)
        };
        let key = LightKey { band, grid, z_factor, mask, generalize };
        // A generalised relief's shadows and sky, both asked for, each trace its smoothed heights,
        // at once: their memory is planned for both.
        let together = match self.style.renderer {
            RasterRenderer::ShadedRelief { shadow, sky, .. } if shadow > 0.0 && sky > 0.0 => 2,
            _ => 1,
        };
        let mut start = None;
        let work = {
            let Ok(mut jobs) = self.cast.0.lock() else { return CastShadows::None };
            // Grids of pixels no longer held go (their work stops as it is dropped), and so does
            // work stopped part-way (a cancelled run), to be started again.
            jobs.retain(|j| j.pixels.strong_count() > 0 && !j.work.was_stopped(j.key.grid.stopped()));
            let pixels = Arc::downgrade(r);
            let same = |j: &LightJob| j.key == key && Weak::ptr_eq(&j.pixels, &pixels);
            // A grid that failed for a plan of other traces (the sky turned on or off since) is
            // tried again; one that landed is kept.
            jobs.retain(|j| !(same(j) && j.planned_for != together && j.work.failed(j.key.grid.stopped())));
            // One refused for the traces beside it is tried again once they have ended (no work
            // reads its smoothed heights): sooner, it would only be refused again.
            jobs.retain(|j| !(same(j) && j.work.crowded.load(std::sync::atomic::Ordering::Relaxed) && j.smoothing.strong_count() == 0));
            // The same owner's work for another sun, not done and not waited for, is superseded
            // (going back to a sun kept too): it stops, as it is dropped. Grids done are kept, for
            // going back. Its other kind of grid (its sky, or its shadows) is left alone.
            jobs.retain(|j| same(j) || !j.rivals(owner, &key) || j.work.is_done() || j.work.waited());
            match jobs.iter().position(same) {
                Some(i) => {
                    // The latest used last, so the oldest goes first.
                    let mut job = jobs.remove(i);
                    job.owner = owner;
                    let work = job.work.clone();
                    jobs.push(job);
                    // Joining work under way (an export's, another frame's): drawn again when it
                    // lands too.
                    work.on_landing(landed);
                    work
                }
                None => {
                    // Each owner's latest grid is kept: it is what that owner draws, and letting it go
                    // would only have it worked out again, letting another go (a page of more maps,
                    // lit otherwise, than were kept never got its shadows). The grids of suns
                    // owners have left, done and waited for by nothing, are kept for going back: the
                    // oldest goes past a few.
                    let left: Vec<usize> = (0..jobs.len())
                        .filter(|i| {
                            jobs.get(*i).is_some_and(|j| {
                                j.work.is_done() && !j.work.waited() && jobs.iter().skip(i + 1).any(|later| later.rivals(j.owner, &j.key))
                            })
                        })
                        .collect();
                    if left.len() >= KEPT_LIGHTS
                        && let Some(i) = left.first()
                    {
                        jobs.remove(*i);
                    }
                    let work = Arc::new(LightWork::default());
                    work.on_landing(landed);
                    // The smoothed heights of a grid of the same pixels, band, mask and size worked
                    // out or read now, planned for as many traces or more, or new ones.
                    let shares = |j: &LightJob| {
                        Weak::ptr_eq(&j.pixels, &pixels)
                            && j.key.band == key.band
                            && j.key.mask == key.mask
                            && j.key.generalize == key.generalize
                            && j.planned_for >= together
                    };
                    let smoothing = (key.generalize > 0.0)
                        .then(|| jobs.iter().filter(|j| shares(j)).find_map(|j| j.smoothing.upgrade()).unwrap_or_default());
                    let job = LightJob {
                        key: key.clone(),
                        pixels: Arc::downgrade(r),
                        smoothing: smoothing.as_ref().map_or_else(Weak::new, Arc::downgrade),
                        planned_for: together,
                        owner,
                        work: work.clone(),
                    };
                    jobs.push(job);
                    start = Some((r.clone(), key, smoothing));
                    work
                }
            }
        };
        // Started without holding the lock: a thread the system refuses runs it here.
        if let Some((r, key, smoothing)) = start {
            start_light(r, key, work.clone(), together, smoothing);
        }
        work.result(wait)
    }
}

/// [`RasterLayer::cast_shadows`] and [`RasterLayer::sky_view`]: what the map draws its cast
/// shadows, or its sky, with.
#[derive(Clone, Debug, PartialEq)]
pub enum CastShadows {
    /// It casts none (another renderer, or a shadow or sky of 0).
    None,
    /// The light left on each cell, or the sky it sees (0–255), row by row as the pixels are.
    Ready(Arc<Vec<u8>>),
    /// Being worked out: drawn without, and again once it has landed.
    Pending,
    /// Drawn without them, and why.
    Unavailable(String),
}

/// What a light grid is worked out for, besides the pixels.
#[derive(Clone, Debug, PartialEq)]
struct LightKey {
    band: usize,
    grid: Grid,
    z_factor: f64,
    mask: RasterMask,
    /// The generalisation it is traced over the heights smoothed by, in metres (#3145); 0, none.
    generalize: f64,
}

/// Which grid: the light cast shadows leave for a sun, the sky seen, the texture, or the light's
/// turns toward the landforms (#3149).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Grid {
    Shadows {
        azimuth: f64,
        altitude: f64,
        soft_edge: f64,
    },
    Sky,
    /// Its texture shading (#3146), its alpha and the percentiles stretched to 0 and 255.
    Texture {
        alpha: f64,
        low: f64,
        high: f64,
    },
    Turns {
        azimuth: f64,
        adapt: f64,
    },
}

impl Grid {
    /// What the relief is drawn without when there is no grid.
    fn not_drawn(self) -> &'static str {
        match self {
            Grid::Shadows { .. } => "its cast shadows aren't drawn",
            Grid::Sky => "its sky visibility isn't drawn",
            Grid::Texture { .. } => "its texture isn't drawn",
            Grid::Turns { .. } => "its light isn't adapted to the landforms",
        }
    }

    /// Why a grid stopped part-way has none: superseded, or its run cancelled.
    fn stopped(self) -> &'static str {
        match self {
            Grid::Shadows { .. } => "its cast shadows were stopped",
            Grid::Sky => "its sky visibility was stopped",
            Grid::Texture { .. } => "its texture was stopped",
            Grid::Turns { .. } => "its light's adapting to the landforms was stopped",
        }
    }
}

/// A light grid's work, shared with the thread doing it.
#[derive(Default)]
struct LightWork {
    stop: std::sync::atomic::AtomicBool,
    /// The grid, or why there is none, once it is done.
    done: Mutex<Option<Result<Arc<Vec<u8>>, String>>>,
    landed: std::sync::Condvar,
    /// How many wait for it (exports): it is neither superseded nor let go meanwhile.
    waiting: std::sync::atomic::AtomicUsize,
    /// Called once it is done: each frame or page drawn while it was to come asks to be drawn
    /// again (at most [`MAX_LANDINGS`] are kept; the first already redraws them all).
    landings: Mutex<Vec<Box<dyn FnOnce() + Send>>>,
    /// Refused for the traces running beside it on shared smoothed heights: tried again once
    /// they have ended.
    crowded: std::sync::atomic::AtomicBool,
}

/// A generalised relief's smoothed heights, worked out once for the light grids that read them:
/// held while they are worked out, so a grid that reads them meanwhile waits for them.
type SharedSmoothing = Mutex<Option<Shared>>;

/// A generalised relief's smoothed heights, how many traces read them, and how many the memory was
/// planned for together.
struct Shared {
    heights: Arc<Raster>,
    /// The traces reading them now: each counted while it runs (see [`Tracing`]).
    traces: usize,
    planned: usize,
}

/// One trace counted on shared smoothed heights while it runs: it is let go when the trace ends.
struct Tracing<'a>(&'a SharedSmoothing);

impl Drop for Tracing<'_> {
    fn drop(&mut self) {
        if let Some(shared) = self.0.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            shared.traces = shared.traces.saturating_sub(1);
        }
    }
}

/// Why a light grid isn't drawn, after `not_drawn` (see [`Grid::not_drawn`]), for the map and exports.
fn unlit_said(not_drawn: &str, e: crate::shadow::Unlit) -> String {
    use crate::shadow::Unlit;
    let clip = "clip the raster to the area drawn first";
    match e {
        Unlit::Failed => format!("{not_drawn}: working it out failed"),
        Unlit::TooLarge { bytes, limit } => format!(
            "{not_drawn}: smoothing its heights for its generalisation needs {} MiB, more than the {} MiB planned for it: {clip}",
            bytes >> 20,
            limit >> 20
        ),
        Unlit::TurnsTooLarge { bytes, limit } => format!(
            "{not_drawn}: reading its landforms needs {} MiB, more than the {} MiB planned for it: {clip}",
            bytes >> 20,
            limit >> 20
        ),
        Unlit::TraceTooLarge { traces, bytes, limit } => format!(
            "{not_drawn}: its smoothed heights and the {traces} traces reading them need {} MiB, more than the {} MiB planned for them: {clip}",
            bytes >> 20,
            limit >> 20
        ),
        Unlit::Refused(why) => format!("{not_drawn}: {why}"),
        Unlit::Stopped | Unlit::NoMemory => format!("{not_drawn}: there isn't the memory for it"),
    }
}

/// The smoothed heights `cell` holds, or those `smooth` works out, then kept there, its memory
/// planned for `traces` traces (one is this grid's), and this grid's trace counted on them while
/// the [`Tracing`] lives. Only heights are kept: a smoothing stopped with the grid that started it,
/// or refused for that grid's plan, is worked out again by the next grid that reads `cell`, under
/// its own stop and plan. A grid that reads another's heights adds its trace, and past what was
/// planned asks `fit` whether all the traces reading them then fit together, its own and those
/// still running. A grid waiting for another's smoothing looks at its own
/// `stop` meanwhile (a cancelled export that waited for it alone sets it).
fn shared_smoothed<'c>(
    cell: &'c SharedSmoothing,
    stop: &std::sync::atomic::AtomicBool,
    traces: usize,
    smooth: impl FnOnce() -> Result<Raster, crate::shadow::Unlit>,
    fit: impl FnOnce(usize) -> Result<(), crate::shadow::Unlit>,
) -> Result<(Arc<Raster>, Tracing<'c>), crate::shadow::Unlit> {
    // Waited for without blocking: a grid stopped meanwhile (superseded, its export cancelled)
    // stops waiting rather than block until the other's smoothing is done.
    let mut kept = loop {
        match cell.try_lock() {
            Ok(kept) => break kept,
            Err(std::sync::TryLockError::Poisoned(e)) => break e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                #[cfg(test)]
                light_hooks::saw(&format!("waits {cell:p}"));
                if stop.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err(crate::shadow::Unlit::Stopped);
                }
                // Not in the browser: its one thread holds a cell only inside its own smoothing,
                // so it never finds one held. Should it ever (a cell held across a yield), nothing
                // else could run to free it, so it gives up rather than spin and freeze the page.
                #[cfg(target_arch = "wasm32")]
                return Err(crate::shadow::Unlit::Failed);
                #[cfg(not(target_arch = "wasm32"))]
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    };
    if let Some(shared) = kept.as_mut() {
        let together = shared.traces.saturating_add(1);
        if together > shared.planned {
            fit(together)?;
            shared.planned = together;
        }
        shared.traces = together;
        return Ok((shared.heights.clone(), Tracing(cell)));
    }
    let heights = Arc::new(smooth()?);
    *kept = Some(Shared { heights: heights.clone(), traces: 1, planned: traces });
    Ok((heights, Tracing(cell)))
}

/// The most landing calls a light grid's work keeps.
const MAX_LANDINGS: usize = 32;

/// Test hooks for light work, by key so tests running at once don't meet: what was seen (a grid
/// waiting on a shared smoothing, a trace held, a grid done), and traces held after their
/// smoothing until released.
#[cfg(test)]
mod light_hooks {
    use std::sync::{Condvar, Mutex};

    /// How many times each key was seen, and the rasters whose traces are held.
    static SEEN: Mutex<(Vec<(String, usize)>, Vec<String>)> = Mutex::new((Vec::new(), Vec::new()));
    static CHANGED: Condvar = Condvar::new();

    pub(super) fn saw(key: &str) {
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        match seen.0.iter_mut().find(|(k, _)| k == key) {
            Some((_, n)) => *n += 1,
            None => seen.0.push((key.into(), 1)),
        }
        CHANGED.notify_all();
    }

    /// Whether `key` was seen `times` within 5 s.
    pub(super) fn seen(key: &str, times: usize) -> bool {
        let seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        let count = |s: &(Vec<(String, usize)>, Vec<String>)| s.0.iter().find(|(k, _)| k == key).map_or(0, |(_, n)| *n);
        let (seen, _) =
            CHANGED.wait_timeout_while(seen, std::time::Duration::from_secs(5), |s| count(s) < times).unwrap_or_else(|e| e.into_inner());
        count(&seen) >= times
    }

    pub(super) fn hold(name: &str) {
        SEEN.lock().unwrap_or_else(|e| e.into_inner()).1.push(name.into());
    }

    pub(super) fn release(name: &str) {
        SEEN.lock().unwrap_or_else(|e| e.into_inner()).1.retain(|n| n != name);
        CHANGED.notify_all();
    }

    /// Waits while `name`'s traces are held, seen as "held {name}".
    pub(super) fn trace(name: &str) {
        let held = |s: &(Vec<(String, usize)>, Vec<String>)| s.1.iter().any(|n| n == name);
        if !held(&SEEN.lock().unwrap_or_else(|e| e.into_inner())) {
            return;
        }
        saw(&format!("held {name}"));
        let seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        drop(CHANGED.wait_while(seen, |s| held(s)).unwrap_or_else(|e| e.into_inner()));
    }
}

impl LightWork {
    /// Calls `landed` once the work is done; nothing when it is already (the caller has it).
    fn on_landing(&self, landed: impl FnOnce() + Send + 'static) {
        // Checked under the calls' lock, which `land` takes after the work is done: a call is
        // either kept and made, or not needed.
        let Ok(mut calls) = self.landings.lock() else { return };
        if !self.is_done() && calls.len() < MAX_LANDINGS {
            calls.push(Box::new(landed));
        }
    }

    /// Makes the landing calls, once the work is done.
    fn land(&self) {
        let calls = self.landings.lock().map(|mut c| std::mem::take(&mut *c)).unwrap_or_default();
        for call in calls {
            call();
        }
    }

    fn is_done(&self) -> bool {
        self.done.lock().is_ok_and(|d| d.is_some())
    }

    /// Whether it was stopped part-way, rather than done (`stopped` is why, see [`Grid::stopped`]).
    fn was_stopped(&self, stopped: &str) -> bool {
        self.done.lock().is_ok_and(|d| matches!(d.as_ref(), Some(Err(e)) if e == stopped))
    }

    fn waited(&self) -> bool {
        self.waiting.load(std::sync::atomic::Ordering::SeqCst) > 0
    }

    /// Whether it is done with no grid, other than stopped (`stopped`, see [`Grid::stopped`]).
    fn failed(&self, stopped: &str) -> bool {
        self.done.lock().is_ok_and(|d| matches!(d.as_ref(), Some(Err(e)) if e != stopped))
    }

    fn finish(&self, out: Result<Arc<Vec<u8>>, String>) {
        if let Ok(mut done) = self.done.lock() {
            *done = Some(out);
        }
        self.landed.notify_all();
    }

    /// What it has: with `wait`, once it is done, unless the run waiting is cancelled (see
    /// [`rustgis_data::progress`]). A cancelled run that was the only one waiting stops the work
    /// too (the worker has no probe of its own): the map, drawing again, starts it over.
    fn result(&self, wait: bool) -> CastShadows {
        let _waiting = wait.then(|| Waiting::on(&self.waiting));
        let Ok(mut done) = self.done.lock() else { return CastShadows::None };
        while wait && done.is_none() && rustgis_data::progress::check().is_ok() {
            done = match self.landed.wait_timeout(done, std::time::Duration::from_millis(100)) {
                Ok((d, _)) => d,
                Err(_) => return CastShadows::None,
            };
        }
        if wait && done.is_none() && self.waiting.load(std::sync::atomic::Ordering::SeqCst) == 1 {
            self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        match done.as_ref() {
            Some(Ok(grid)) => CastShadows::Ready(grid.clone()),
            Some(Err(why)) => CastShadows::Unavailable(why.clone()),
            None => CastShadows::Pending,
        }
    }
}

/// Counts one waiting for a light grid while it lives.
struct Waiting<'a>(&'a std::sync::atomic::AtomicUsize);

impl<'a> Waiting<'a> {
    fn on(count: &'a std::sync::atomic::AtomicUsize) -> Self {
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Waiting(count)
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The light grid kept for a layer, and the work for it.
struct LightJob {
    key: LightKey,
    /// Held weakly, so their address isn't reused.
    pixels: Weak<Raster>,
    /// A generalised relief's smoothed heights its trace reads, while it is worked out or read: a
    /// grid of the same pixels, band, mask and size started meanwhile reads them too (#3145).
    smoothing: Weak<SharedSmoothing>,
    /// How many traces its memory was planned for (see [`crate::generalize::traced_bytes`]).
    planned_for: usize,
    /// Who drew it last (see [`RasterLayer::cast_shadows`]).
    owner: (u64, u64),
    work: Arc<LightWork>,
}

impl LightJob {
    /// Whether it is `owner`'s grid of the kind `key` is: a sun's light, or the sky.
    fn rivals(&self, owner: (u64, u64), key: &LightKey) -> bool {
        self.owner == owner && std::mem::discriminant(&self.key.grid) == std::mem::discriminant(&key.grid)
    }
}

impl Drop for LightJob {
    /// Replaced, or its layer gone: the work for it stops.
    fn drop(&mut self) {
        self.work.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The light grids kept for a layer and its copies, the latest used last.
#[derive(Clone, Default)]
struct CastLight(Arc<Mutex<Vec<LightJob>>>);

/// The most grids of suns their owners have left that a layer and its copies keep, besides
/// each owner's latest of each kind.
const KEPT_LIGHTS: usize = 3;

/// Held by [`hold_cast_shadows`]: light work waits for it before it traces.
static LIGHT_HOLD: std::sync::RwLock<()> = std::sync::RwLock::new(());

/// Holds every light grid's work before it traces, until the guard is dropped: for tests of what
/// is drawn, and said, while cast shadows are still to come, whatever the computer's speed.
#[doc(hidden)]
pub fn hold_cast_shadows() -> std::sync::RwLockWriteGuard<'static, ()> {
    LIGHT_HOLD.write().unwrap_or_else(|e| e.into_inner())
}

/// Works out a light grid: natively on a thread of its own (here if the system refuses one),
/// in the browser here.
fn start_light(r: Arc<Raster>, key: LightKey, work: Arc<LightWork>, together: usize, smoothing: Option<Arc<SharedSmoothing>>) {
    let run = move || {
        drop(LIGHT_HOLD.read().unwrap_or_else(|e| e.into_inner()));
        let threads = rustgis_data::threads::max();
        let traced = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // A generalised relief's are traced over its smoothed heights, one band with no mask,
            // worked out by the first of its grids to ask, or by the next if that one is stopped or
            // refused for its plan.
            let smoothed = match &smoothing {
                Some(cell) => {
                    let smooth = || crate::generalize::smoothed(&r, key.band, &key.mask, key.generalize, &work.stop, together);
                    // Another grid's heights: all the traces reading them, this one's too.
                    let fit = |traces| crate::generalize::traces_fit(&r, key.generalize, traces);
                    let (heights, tracing) = shared_smoothed(cell, &work.stop, together, smooth, fit)?;
                    #[cfg(test)]
                    light_hooks::trace(&r.name);
                    Some((heights, tracing))
                }
                None => None,
            };
            let unmasked = RasterMask::default();
            let (heights, band, mask) = match &smoothed {
                Some((smoothed, _)) => (smoothed.as_ref(), 0, &unmasked),
                None => (r.as_ref(), key.band, &key.mask),
            };
            match key.grid {
                Grid::Shadows { azimuth, altitude, soft_edge } => {
                    crate::shadow::light(heights, band, mask, azimuth, altitude, soft_edge, key.z_factor, threads, &work.stop)
                }
                Grid::Sky => crate::shadow::sky(heights, band, mask, key.z_factor, threads, &work.stop),
                Grid::Texture { alpha, low, high } => crate::texture_light::grid(heights, band, (alpha, low, high), threads, &work.stop),
                Grid::Turns { azimuth, adapt } => crate::adapt::turns(heights, band, mask, azimuth, adapt, threads, &work.stop),
            }
        }));
        // Let go before it is done: a grid refused beside it is tried again once nothing reads them.
        drop(smoothing);
        let not_drawn = key.grid.not_drawn();
        match traced {
            // Stopped (superseded, or its export cancelled): a frame or page drawn while it was
            // to come is drawn again, and asks for what it draws now.
            Ok(Err(crate::shadow::Unlit::Stopped)) => {
                work.finish(Err(key.grid.stopped().into()));
                work.land();
            }
            Ok(out) => {
                if matches!(out, Err(crate::shadow::Unlit::TraceTooLarge { .. })) {
                    work.crowded.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                work.finish(out.map(Arc::new).map_err(|e| unlit_said(not_drawn, e)));
                work.land();
            }
            // Said, rather than leaving an export waiting.
            Err(_) => {
                work.finish(Err(format!("{not_drawn}: working it out failed")));
                work.land();
            }
        }
        #[cfg(test)]
        light_hooks::saw(&format!("done {}", r.name));
    };
    #[cfg(not(target_arch = "wasm32"))]
    {
        let run = std::sync::Arc::new(Mutex::new(Some(run)));
        let on_thread = run.clone();
        let spawned = std::thread::Builder::new().name("relief light".into()).spawn(move || {
            if let Some(f) = on_thread.lock().ok().and_then(|mut f| f.take()) {
                f();
            }
        });
        if spawned.is_err()
            && let Some(f) = run.lock().ok().and_then(|mut f| f.take())
        {
            f();
        }
    }
    #[cfg(target_arch = "wasm32")]
    run();
}

impl RasterLayer {
    /// The layer's file read again (a project reopened, a source repaired), as it was added.
    ///
    /// - A scan (every raster that opened without coordinates, `"as": "scan"` or not, is laid over
    ///   a placement when added) is read without the world file beside it (#2075), its subdataset
    ///   and coordinate system kept, and laid where it was, a GeoTIFF's own coordinates set aside: a
    ///   world file or `.prj` that turns up later doesn't move it (add it again).
    /// - Any other layer is read as [`rustgis_data::raster::read_path_with`] reads it. When
    ///   `reopening` its own file, one that has no coordinates now (the `.prj` or world file that
    ///   placed it gone) still opens, and says so, rather than being drawn at its stand-in near
    ///   0°, 0° without a word. (A source repaired to another file says nothing of the first.)
    fn read_placed(&self, path: &str, subdataset: Option<&str>, reopening: bool) -> rustgis_data::Result<Raster> {
        read_placed(path, subdataset, self.crs.as_deref(), self.scan_placement(), reopening, self.undef_kept)
    }

    /// Drops the subdataset and coordinate system of an SRTM tile or DTED file read from its path
    /// (a project saved when these files went through GDAL kept them): reading it said they are
    /// ignored, once, and the project saved again leaves them out, so the next open doesn't say it
    /// again.
    fn forget_ignored_options(&mut self, read: &Raster) {
        if self.embedded.is_none() && self.path.as_deref().is_some_and(rustgis_data::raster::is_elevation_name) {
            self.subdataset = None;
            self.crs = None;
        }
        // Only a GrADS descriptor has an UNDEF to keep, and only a read that kept its cells keeps
        // the choice (a NaN UNDEF, or no cell equal to it now, has none); a read that failed
        // doesn't come here, so the layer keeps it.
        if self.undef_kept
            && (!self.path.as_deref().is_some_and(rustgis_data::raster::grads::is_descriptor_name)
                || !rustgis_data::raster::grads::undef_kept_in(read))
        {
            self.undef_kept = false;
        }
        self.forget_set_aside_crs(read);
    }

    /// Drops the `"crs"` a GeoTIFF layer keeps once a read of its file didn't place it by it (#4500):
    /// the file names a usable system of its own now (one put in its place), which the read used and
    /// said set aside the one given, so the project doesn't keep a request its file sets aside.
    fn forget_set_aside_crs(&mut self, read: &Raster) {
        let name = self.file_name.as_deref().or(self.path.as_deref());
        let slice = self.embedded.is_some() && name.is_some_and(|n| is_kept_slice(n, self.subdataset.as_deref()));
        if self.crs.is_some() && !slice && !read.crs_given && name.is_some_and(rustgis_data::raster::is_tiff_name) {
            self.crs = None;
        }
    }
}

/// A failed read of a layer's file as the layer keeps it: one with a code (a missing file, access
/// refused) named by its file and led by its code, as a vector layer's read says it, for the
/// interface to say its plain cause; any other as the reader said it.
fn read_error(e: &rustgis_data::DataError, file: Option<&str>) -> String {
    match file {
        Some(file) if e.code().is_some() => e.with_context(file),
        _ => e.to_string(),
    }
}

/// The box and pixel order used when a scan was added, also for a background read.
#[derive(Clone)]
struct ScanPlacement {
    bbox: [f64; 4],
    /// Degrees clockwise it is turned about the centre of `bbox` ([`RasterLayer::turn`]).
    turn: Option<f64>,
    exif: Option<rustgis_data::raster::ScanExif>,
    /// The fit the scan is warped by once placed ([`RasterLayer::georef`]).
    georef: Option<Arc<serde_json::Value>>,
    /// Its values are read in physical units (their file's scale and offset applied after the read).
    scaled: bool,
}

impl RasterLayer {
    fn scan_placement(&self) -> Option<ScanPlacement> {
        self.placement.map(|bbox| ScanPlacement {
            bbox,
            turn: self.turn,
            exif: self.scan_exif,
            georef: self.georef.clone().map(Arc::new),
            scaled: self.scaled,
        })
    }
}

/// [`RasterLayer::read_placed`] of a layer whose coordinate system is `crs` and placement
/// `placement`, which needs no layer: for a read on a thread of its own too. A GrADS descriptor's
/// cells equal to `UNDEF` are kept as values when `undef_kept` ([`RasterLayer::undef_kept`]).
fn read_placed(
    path: &str,
    subdataset: Option<&str>,
    crs: Option<&str>,
    placement: Option<ScanPlacement>,
    reopening: bool,
    undef_kept: bool,
) -> rustgis_data::Result<Raster> {
    use rustgis_data::raster::{grads, read_path_unplaced, read_path_with};
    let p = std::path::Path::new(path);
    let keep = |mut r: Raster| {
        if undef_kept && grads::is_descriptor_name(path) {
            // One whose UNDEF is no longer finite has none to take: read as it says.
            let _ = grads::keep_undef(&mut r);
        }
        r
    };
    if placement.is_some() {
        return placed(keep(read_path_unplaced(p, subdataset, crs)?), placement);
    }
    let mut r = keep(read_path_with(p, subdataset, crs)?);
    if reopening && !r.georeferenced {
        r.lost.push("it has no coordinates now, though it had them when added: it is drawn at a stand-in place");
    }
    Ok(r)
}

/// Whether a raster held in a file named `name` with a subdataset is a Zarr slice kept as a
/// GeoTIFF, whose `crs` is the one typed for the store (#5540). No other TIFF a project holds has a
/// subdataset: an upload's is a PDF's page or a GeoPackage's table, and only a layer read from its
/// path can be repaired.
fn is_kept_slice(name: &str, subdataset: Option<&str>) -> bool {
    subdataset.is_some() && rustgis_data::raster::is_tiff_name(name)
}

/// A raster the project holds, `bytes` of a file named `name`, decoded as [`RasterLayer::reload`]
/// decodes it: waited for, or off the window as its project opens ([`read_whole_off_frame`]). A
/// scan goes back where it was laid, or in the pixel order its `exif` gives.
fn read_held(
    name: &str,
    bytes: Arc<Vec<u8>>,
    subdataset: Option<&str>,
    crs: Option<&str>,
    placement: Option<ScanPlacement>,
    exif: Option<rustgis_data::raster::ScanExif>,
) -> rustgis_data::Result<Raster> {
    use rustgis_data::raster::Crs;
    let read =
        |crs: Option<&str>| rustgis_data::raster::read_shared_page_with_crs(name, bytes.clone(), subdataset, placement.is_none(), crs);
    // A kept slice names its own system: given the store's too, it would be said set aside. One
    // that doesn't, or is a drawing not typed as one (a project edited by hand), is read in `crs`
    // as any other: a second read, only then.
    let slice = crs.filter(|_| is_kept_slice(name, subdataset)).and_then(|typed| {
        let drawing = |r: &Raster| r.crs == Crs::Engineering && !Crs::parse(typed).is_ok_and(|c| c == Crs::Engineering);
        let mut r = read(None).ok().filter(|r| r.georeferenced && !r.crs_assumed && !drawing(r))?;
        for note in rustgis_data::raster::zarr::kept_crs_notes(&r, typed) {
            if !r.lost.says(note.as_str()) {
                r.lost.push(note);
            }
        }
        Some(r)
    });
    slice.map_or_else(|| read(crs), Ok).and_then(|r| match (placement, exif) {
        (None, Some(mapping)) => r.with_scan_mapping(mapping),
        (placement, _) => placed(r, placement),
    })
}

/// Keeps in `sink` what the in-place reader's thread observed, for a read that gave its pixels.
/// Only then: a reader that can't start answers with an error on the caller's own thread, whose
/// capture holds the whole command's inputs.
#[cfg(not(target_arch = "wasm32"))]
fn keep_observed(sink: &Option<Arc<Mutex<Vec<rustgis_data::provenance::Fingerprint>>>>, read: &Result<Raster, String>) {
    if read.is_ok()
        && let Some(sink) = sink
    {
        *sink.lock().unwrap_or_else(|e| e.into_inner()) = rustgis_data::provenance::current();
    }
}

/// Reads a layer's file whole, as [`RasterLayer::reload`] reads it, off the window
/// ([`RasterLayer::begin_reload`]), answering `done` there: under the caller's progress (its
/// Cancel) and open guard (#4005). Queued for one of at most [`WHOLE_READERS`] threads, however
/// many files a project has. A read asked to stop as it waits (Cancel, its project replaced) is
/// answered so when a reader next looks at the queue, without being read. A thread the system
/// refuses, with none left to read the queue, or a read that panics, answers with an error.
/// `held` is a raster the project holds (#4383): its bytes decoded as [`read_held`] decodes them,
/// named by `path` (its file's own name), and no file read for the session log.
#[cfg(not(target_arch = "wasm32"))]
fn read_whole_off_frame(
    path: String,
    held: Option<HeldFile>,
    subdataset: Option<String>,
    crs: Option<String>,
    placement: Option<ScanPlacement>,
    undef_kept: bool,
    scaled: bool,
    inputs: Option<Arc<Mutex<Vec<rustgis_data::provenance::Fingerprint>>>>,
    done: OverviewRead,
) {
    let context = WholeContext::current();
    queue_whole_read(context, path, held, subdataset, crs, placement, undef_kept, scaled, inputs, done);
}

/// What a whole read off the window runs under: the caller's progress (its Cancel), whether its
/// project is still the one open, and its open guard. Taken where the read is asked for, so a read
/// asked for later from another thread (a tiled file's in-place read that failed, #4383) runs
/// under the same.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone)]
struct WholeContext {
    probe: Option<Arc<dyn rustgis_data::progress::Probe>>,
    still: Option<rustgis_data::source::remote::Still>,
    guard: Option<rustgis_data::open_guard::Guard>,
}

#[cfg(not(target_arch = "wasm32"))]
impl WholeContext {
    /// This thread's.
    fn current() -> Self {
        Self {
            probe: rustgis_data::progress::current(),
            still: rustgis_data::source::remote::current_still(),
            guard: rustgis_data::open_guard::current(),
        }
    }
}

/// A raster the project holds, to be decoded off the window ([`read_whole_off_frame`]).
#[cfg(not(target_arch = "wasm32"))]
struct HeldFile {
    bytes: Arc<Vec<u8>>,
    /// [`RasterLayer::scan_exif`].
    exif: Option<rustgis_data::raster::ScanExif>,
    /// Whether the layer keeps its file's own name ([`RasterLayer::file_name`]), which names a
    /// failed read as a waited read names it.
    named: bool,
}

/// [`read_whole_off_frame`] under `context`.
#[cfg(not(target_arch = "wasm32"))]
fn queue_whole_read(
    context: WholeContext,
    path: String,
    held: Option<HeldFile>,
    subdataset: Option<String>,
    crs: Option<String>,
    placement: Option<ScanPlacement>,
    undef_kept: bool,
    scaled: bool,
    inputs: Option<Arc<Mutex<Vec<rustgis_data::provenance::Fingerprint>>>>,
    done: OverviewRead,
) {
    let WholeContext { probe, still, guard } = context;
    // The read's Cancel, as its decoder and the turn's holder ask it, is also its project replaced:
    // a read whose project went stops and gives its turn up as a cancelled one does.
    let probe = match still.clone() {
        Some(still) => Some(Arc::new(StillStop { probe, still }) as Arc<dyn rustgis_data::progress::Probe>),
        None => probe,
    };
    let start = {
        let mut reads = WholeReads::lock();
        reads.given += 1;
        let id = reads.given;
        reads.queue.push_back(WholeRead {
            id,
            path,
            held,
            subdataset,
            crs,
            placement,
            undef_kept,
            scaled,
            inputs,
            probe,
            still,
            guard,
            done: Some(done),
        });
        let start = reads.readers < WHOLE_READERS;
        if start {
            reads.readers += 1;
        }
        start
    };
    if !start {
        return;
    }
    let started = std::thread::Builder::new().name("Raster read".into()).spawn(WholeReads::read);
    if let Err(error) = started {
        // Answered here when no other thread is left to read them.
        let refused = {
            let mut reads = WholeReads::lock();
            reads.readers = reads.readers.saturating_sub(1);
            if reads.readers == 0 { std::mem::take(&mut reads.queue) } else { std::collections::VecDeque::new() }
        };
        for mut read in refused {
            read.answer(Err(format!("could not start reading the raster: {error}")));
        }
    }
}

/// How many threads read files whole off the window at most ([`read_whole_off_frame`]). One file
/// is read at a time ([`ReadTurn`]), save that a read asked to stop frees the turn at once, and a
/// few readers run to their end even so. The second thread starts the next file then, and answers
/// the reads asked to stop as they wait while the other reads. A third would help only while both
/// are inside reads that run to their end, which is rare and short. A thread each would wait by the
/// hundred for a project of many tiles.
#[cfg(not(target_arch = "wasm32"))]
const WHOLE_READERS: usize = 2;

/// A whole read's Cancel ([`read_whole_off_frame`]): its own, or its project replaced (`still`).
/// Counting goes to its own.
#[cfg(not(target_arch = "wasm32"))]
struct StillStop {
    probe: Option<Arc<dyn rustgis_data::progress::Probe>>,
    still: rustgis_data::source::remote::Still,
}

#[cfg(not(target_arch = "wasm32"))]
impl rustgis_data::progress::Probe for StillStop {
    fn cancelled(&self) -> bool {
        self.probe.as_ref().is_some_and(|p| p.cancelled()) || !(self.still)()
    }

    fn begin(&self, total: u64) {
        if let Some(p) = &self.probe {
            p.begin(total);
        }
    }

    fn advance(&self, n: u64) {
        if let Some(p) = &self.probe {
            p.advance(n);
        }
    }
}

/// A file waiting to be read whole off the window ([`read_whole_off_frame`]).
#[cfg(not(target_arch = "wasm32"))]
struct WholeRead {
    id: u64,
    path: String,
    /// The bytes of a raster the project holds, read rather than `path` ([`read_held`]).
    held: Option<HeldFile>,
    subdataset: Option<String>,
    crs: Option<String>,
    placement: Option<ScanPlacement>,
    /// [`RasterLayer::undef_kept`].
    undef_kept: bool,
    /// Put in physical units as it is read ([`physical_units`]), inside its turn: the scaling
    /// spreads over the user's thread setting too, so it isn't left to run beside the next read.
    scaled: bool,
    /// Where the files it reads are noted, for the session log, when its project's open was captured.
    inputs: Option<Arc<Mutex<Vec<rustgis_data::provenance::Fingerprint>>>>,
    probe: Option<Arc<dyn rustgis_data::progress::Probe>>,
    still: Option<rustgis_data::source::remote::Still>,
    guard: Option<rustgis_data::open_guard::Guard>,
    done: Option<OverviewRead>,
}

/// What a waiting read is asked by: its Cancel, and whether its project is still the one open.
#[cfg(not(target_arch = "wasm32"))]
type Look = (Option<Arc<dyn rustgis_data::progress::Probe>>, Option<rustgis_data::source::remote::Still>);

#[cfg(not(target_arch = "wasm32"))]
impl WholeRead {
    fn look(&self) -> Look {
        (self.probe.clone(), self.still.clone())
    }

    /// Why it isn't to be read: a Cancel, its project replaced.
    fn stopped((probe, still): &Look) -> Option<String> {
        if probe.as_ref().is_some_and(|p| p.cancelled()) {
            return Some(rustgis_data::DataError::Cancelled.to_string());
        }
        rustgis_data::source::remote::check_still(still).err()
    }

    /// Answers it, once. An answer that panics (what lands the read) ends there, not its reader.
    fn answer(&mut self, answer: Result<(Raster, bool), String>) {
        if let Some(done) = self.done.take() {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| done(answer)));
        }
    }

    /// Reads it holding `turn`, and answers, under its Cancel and open guard: what lands it looks
    /// at the Cancel that came as it read.
    fn read(mut self, turn: ReadTurn) {
        let guard = self.guard.take();
        let probe = self.probe.clone();
        rustgis_data::open_guard::with_guard(guard, || {
            let _probe = rustgis_data::progress::install(probe);
            let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _turn = turn;
                rustgis_data::progress::check().map_err(|e| e.to_string())?;
                // Observed on this thread, which the command that began the read doesn't capture:
                // kept whether the read succeeds or not, as what it opened is true either way.
                let capture = self.inputs.is_some().then(rustgis_data::provenance::Capture::start);
                let read = match &self.held {
                    Some(held) => read_held(
                        &self.path,
                        held.bytes.clone(),
                        self.subdataset.as_deref(),
                        self.crs.as_deref(),
                        self.placement.clone(),
                        held.exif,
                    ),
                    None => read_placed(
                        &self.path,
                        self.subdataset.as_deref(),
                        self.crs.as_deref(),
                        self.placement.clone(),
                        true,
                        self.undef_kept,
                    ),
                };
                if let (Some(capture), Some(sink)) = (&capture, &self.inputs) {
                    *sink.lock().unwrap_or_else(|e| e.into_inner()) = capture.inputs();
                }
                let named = self.held.as_ref().is_none_or(|held| held.named);
                let mut r = read.map_err(|e| read_error(&e, named.then_some(self.path.as_str())))?;
                // Scaled holding the turn; once is all it takes, so landing it doesn't scale it again.
                physical_units(&mut r, self.scaled);
                Ok((r, false))
            }))
            .unwrap_or_else(|_| Err(format!("{}: reading the raster panicked", self.path)));
            self.answer(answer);
        });
    }
}

/// Answered even when dropped unread (its reader's thread ended), so nothing waits for it forever.
#[cfg(not(target_arch = "wasm32"))]
impl Drop for WholeRead {
    fn drop(&mut self) {
        self.answer(Err(format!("{}: the raster's read ended before it was read", self.path)));
    }
}

/// The files waiting to be read whole off the window, and how many threads read them.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct WholeReads {
    queue: std::collections::VecDeque<WholeRead>,
    readers: usize,
    given: u64,
}

/// What a reader does next ([`WholeReads::next`]).
#[cfg(not(target_arch = "wasm32"))]
enum Next {
    Read(Box<WholeRead>, ReadTurn),
    Wait,
    End,
}

#[cfg(not(target_arch = "wasm32"))]
impl WholeReads {
    fn lock() -> std::sync::MutexGuard<'static, WholeReads> {
        static Q: std::sync::OnceLock<Mutex<WholeReads>> = std::sync::OnceLock::new();
        Q.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A reader's thread: reads the queue in turn until it is empty.
    fn read() {
        loop {
            let (stopped, next) = Self::next();
            for (mut read, why) in stopped {
                read.answer(Err(why));
            }
            match next {
                Next::Read(read, turn) => (*read).read(turn),
                Next::Wait => ReadTurn::wait(),
                Next::End => return,
            }
        }
    }

    /// The reads asked to stop as they waited, to answer so, and what to do next: read the first
    /// still to read when the turn is free, else wait for it, or end with none left. Their Cancel
    /// is asked with the queue let go, as a probe may take its time.
    fn next() -> (Vec<(WholeRead, String)>, Next) {
        let looks: Vec<(u64, Look)> = Self::lock().queue.iter().map(|r| (r.id, r.look())).collect();
        let stopping: Vec<(u64, String)> = looks.iter().filter_map(|(id, look)| WholeRead::stopped(look).map(|why| (*id, why))).collect();
        let first = looks.into_iter().find(|(id, _)| !stopping.iter().any(|(s, _)| s == id));
        let turn = first.and_then(|(id, (probe, _))| ReadTurn::try_take(probe).map(|turn| (id, turn)));
        let mut reads = Self::lock();
        let mut stopped = Vec::new();
        for (id, why) in stopping {
            if let Some(read) = reads.queue.iter().position(|r| r.id == id).and_then(|i| reads.queue.remove(i)) {
                stopped.push((read, why));
            }
        }
        // A read another reader answered meanwhile gives its turn back, as `turn` drops.
        let read =
            turn.and_then(|(id, turn)| reads.queue.iter().position(|r| r.id == id).and_then(|i| reads.queue.remove(i)).map(|r| (r, turn)));
        let next = match read {
            Some((read, turn)) => Next::Read(Box::new(read), turn),
            None if reads.queue.is_empty() => {
                reads.readers = reads.readers.saturating_sub(1);
                Next::End
            }
            None => Next::Wait,
        };
        (stopped, next)
    }
}

/// The turn to read a file whole off the window ([`read_whole_off_frame`]): one file at a time,
/// as a project's files were read one after another before #4383. A large GeoTIFF's read spreads
/// over the user's thread setting itself (`rustgis_data::threads`), so reading two at once could
/// use more threads than the setting allows. A read waiting its turn answers Cancel. A read asked
/// to stop (Cancel, its project replaced) gives its turn up at once, though it may still run to
/// its end: a few readers don't answer Cancel (HGT, DTED, a GeoTIFF under a million pixels or of
/// one strip, a PNG or JPEG image decoded whole).
#[cfg(not(target_arch = "wasm32"))]
struct ReadTurn(u64);

/// Who holds the turn: its number, and its read's Cancel. How many reads wait for it.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct Turns {
    given: u64,
    holder: Option<(u64, Option<Arc<dyn rustgis_data::progress::Probe>>)>,
    waiting: usize,
}

#[cfg(not(target_arch = "wasm32"))]
impl ReadTurn {
    fn gate() -> &'static (Mutex<Turns>, std::sync::Condvar) {
        static G: std::sync::OnceLock<(Mutex<Turns>, std::sync::Condvar)> = std::sync::OnceLock::new();
        G.get_or_init(Default::default)
    }

    fn turns() -> std::sync::MutexGuard<'static, Turns> {
        Self::gate().0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Takes the turn for the read whose Cancel is this thread's progress, once it is free or its
    /// holder was asked to stop. A read asked to stop isn't given it, free or not.
    fn take() -> Result<ReadTurn, String> {
        let mine = rustgis_data::progress::current();
        loop {
            // Asked before each look at the turn: one given back as this read was cancelled
            // waiting isn't taken, to read its file for nothing.
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            if let Some(turn) = Self::try_take(mine.clone()) {
                return Ok(turn);
            }
            Self::wait();
        }
    }

    /// The turn for the read whose Cancel is `mine`, if it is free or its holder was asked to
    /// stop: one look, without waiting.
    fn try_take(mine: Option<Arc<dyn rustgis_data::progress::Probe>>) -> Option<ReadTurn> {
        // The holder's Cancel is asked with the gate let go: a probe may take its time.
        let holder = Self::turns().holder.clone();
        let free = holder.as_ref().is_none_or(|(_, probe)| probe.as_ref().is_some_and(|p| p.cancelled()));
        let mut turns = Self::turns();
        if !free || turns.holder.as_ref().map(|(n, _)| *n) != holder.map(|(n, _)| n) {
            return None;
        }
        turns.given += 1;
        let n = turns.given;
        turns.holder = Some((n, mine));
        Some(ReadTurn(n))
    }

    /// Waits for the turn to be given back, or a while (its holder may be asked to stop, or a
    /// waiting read): counted among those waiting meanwhile.
    fn wait() {
        let mut turns = Self::turns();
        turns.waiting += 1;
        let (mut turns, _) = Self::gate().1.wait_timeout(turns, web_time::Duration::from_millis(50)).unwrap_or_else(|e| e.into_inner());
        turns.waiting = turns.waiting.saturating_sub(1);
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for ReadTurn {
    fn drop(&mut self) {
        let mut turns = Self::turns();
        // A turn given up and taken since is the new holder's.
        if turns.holder.as_ref().is_some_and(|(n, _)| *n == self.0) {
            turns.holder = None;
        }
        Self::gate().1.notify_all();
    }
}

/// The files whose reads are waited for ([`RasterLayer::wait_for_read`]), one entry a wait.
#[cfg(not(target_arch = "wasm32"))]
static WAITING_FOR_READS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// A wait for the read of one file in [`WAITING_FOR_READS`], until it is dropped.
#[cfg(not(target_arch = "wasm32"))]
struct WaitingForRead(String);

#[cfg(not(target_arch = "wasm32"))]
impl WaitingForRead {
    fn new(path: &str) -> WaitingForRead {
        WAITING_FOR_READS.lock().unwrap_or_else(|e| e.into_inner()).push(path.to_string());
        WaitingForRead(path.to_string())
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for WaitingForRead {
    fn drop(&mut self) {
        let mut waits = WAITING_FOR_READS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = waits.iter().position(|p| *p == self.0) {
            waits.swap_remove(i);
        }
    }
}

/// Whether something waits for the read of the file at `path` (an export's wait, a command's):
/// for tests that let a held read go once its own wait is under way, whatever the computer's
/// speed and whatever other tests wait for meanwhile.
#[cfg(not(target_arch = "wasm32"))]
#[doc(hidden)]
pub fn read_waited_for(path: &str) -> bool {
    WAITING_FOR_READS.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|p| p == path)
}

/// Holds every file read whole off the window before it reads, until the guard is dropped: for
/// tests of what is drawn, and said, while a project's rasters are still being read.
#[cfg(not(target_arch = "wasm32"))]
#[doc(hidden)]
pub fn hold_whole_reads() -> impl Drop + Send {
    let _uncancelled = rustgis_data::progress::install(None);
    ReadTurn::take().unwrap_or(ReadTurn(0))
}

/// Puts `raster`'s values in physical units when `scaled` ([`Raster::to_physical`]), saying what
/// was applied with what reading it left out (a plain notice, not a loss): for a layer whose
/// pixels were read whole. Done where they were read, before they are shared. Gives what scaling
/// took away, which a reader whose raster isn't added as a layer (a tool's) says itself.
pub fn physical_units(raster: &mut Raster, scaled: bool) -> rustgis_data::raster::ScaleCounts {
    if !scaled {
        return rustgis_data::raster::ScaleCounts::default();
    }
    let (applied, counts) = raster.to_physical_counted();
    raster.lost.extend(applied.into_iter().map(rustgis_data::loss::Note::plain));
    counts
}

/// An angle kept from 0 up to 360 (370 is 10, -90 is 270). `rem_euclid` of a tiny negative number is 360 after rounding, which is
/// no turn, so it is 0 here, as is a number that isn't one. The one place a scan's turn is normalised: the command, the saved file,
/// the open-time turn, the capability checks and the Move Scan field all read an angle through it, so a whole round is no turn for
/// every one of them (#5932).
pub fn turn_degrees(degrees: f64) -> f64 {
    // `+ 0.0` makes a `-0.0` a `0.0`, which `rem_euclid` leaves as it is.
    let turn = degrees.rem_euclid(360.0) + 0.0;
    if turn < 360.0 { turn } else { 0.0 }
}

/// A turn read from a project file is hostile input: kept from 0 up to 360, and none for a whole round (0, 360, -720, a tiny
/// negative number that rounds to 360) or a number that isn't one, as the command and the Move Scan field read it (#5932).
fn stored_turn<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    Ok(<Option<f64> as serde::Deserialize>::deserialize(d)?.map(turn_degrees).filter(|t| *t != 0.0))
}

/// Reapplies a scan's placement to pixels read again, without copying their bands.
fn placed(raster: Raster, placement: Option<ScanPlacement>) -> rustgis_data::Result<Raster> {
    match placement {
        Some(ScanPlacement { bbox, turn, exif, georef, scaled }) => {
            // The fit's points are in the file's pixels and the turn is made from them too: a project holding both (only a
            // hand-edited one can) has no one picture to say which comes first.
            if turn.is_some() && georef.is_some() {
                return Err(rustgis_data::DataError::of_conversion(
                    "this scan is both turned and fitted to control points: a scan has one or the other".to_string(),
                ));
            }
            let laid = raster.into_saved_scan(bbox, exif)?;
            let laid = match turn {
                // A whole round is no turn, as the command and the capability read it.
                Some(turn) if turn_degrees(turn) != 0.0 => laid.turn_scan(bbox, turn, rustgis_data::raster::max_samples())?,
                _ => laid,
            };
            match georef {
                // Its file's scale and offset come after the read, so the fit would be made on stored values: not
                // what the Apply (which refuses such a file) warped.
                Some(_) if scaled && laid.has_applicable_scale() => Err(rustgis_data::DataError::of_conversion(
                    "this file gives a scale and offset: a scan fitted to control points is not read in physical units".to_string(),
                )),
                Some(fit) => apply_georef(laid, &fit).map_err(rustgis_data::DataError::of_conversion),
                None => Ok(laid),
            }
        }
        None => Ok(raster),
    }
}

/// The most steps a Zarr layer following the time slider lists (as the slider itself does).
pub const MAX_ZARR_STEPS: usize = crate::time::MAX_STEPS;

/// A Zarr variable that follows the time slider: the store (a folder or a web address), the
/// variable, the other dimensions' fixed steps, and its time dimension's steps as dates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ZarrTime {
    /// The store's folder or web address.
    pub store: String,
    pub variable: String,
    /// The other dimensions' steps (a pressure level), as `layer.addZarr`'s `index`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub index: Vec<(String, u64)>,
    /// The time dimension's name.
    pub dim: String,
    /// The step of `dim` the first of `dates` is (a period chosen from a longer axis).
    #[serde(skip_serializing_if = "is_zero")]
    pub offset: u64,
    /// The steps' dates, milliseconds since 1970 (UTC), in order.
    pub dates: Vec<f64>,
    /// The coordinate system given for a store that doesn't say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crs: Option<String>,
    /// The window of the map's cells each step reads, `[x0, y0, x1, y1]` as `layer.addZarr`'s
    /// `cells` (the ends not included); `None` for the whole map. A project with one requires
    /// `zarr-window`: an older reader would read the whole map at each step.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<[u64; 4]>,
    /// The step whose slice the layer holds (an index into `dates`); `None` when none is.
    #[serde(skip)]
    pub shown: Option<usize>,
    /// Process-local read generation: explicit reload must not reuse old slices or pending reads.
    #[serde(skip, default = "next_read_generation")]
    pub read_generation: u64,
}

/// A process-local identity for a fresh Zarr opening or independent analysis invocation.
pub fn next_read_generation() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Default for ZarrTime {
    fn default() -> Self {
        Self {
            store: String::new(),
            variable: String::new(),
            index: Vec::new(),
            dim: String::new(),
            offset: 0,
            dates: Vec::new(),
            crs: None,
            window: None,
            shown: None,
            read_generation: next_read_generation(),
        }
    }
}

/// Shaded Relief's rock colour on steep slopes (#1913): below `from` degrees of slope the ramp's
/// colour is kept, above `to` it is `color`, and between them the two are blended on a smooth
/// step. The slope is the ground's own, without the Z factor (see [`slope`]).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rock {
    pub from: f64,
    pub to: f64,
    pub color: Rgba,
}

impl Rock {
    /// What a rock turned on without settings is: a light warm grey from 25° to 40°, which a 30 m
    /// DEM reaches on its real scarps (it averages a cliff with its foot).
    pub const DEFAULT: Rock = Rock { from: 25.0, to: 40.0, color: Rgba::rgb(0xB2, 0xAC, 0xA4) };

    /// The share of rock (0 to 1) on a slope of `degrees`: 0 up to `from`, 1 from `to` on, and a
    /// smooth step between them, so no hard outline follows a contour of slope.
    pub fn share(&self, degrees: f64) -> f64 {
        if self.to - self.from <= 0.0 {
            return if degrees >= self.to { 1.0 } else { 0.0 };
        }
        let t = ((degrees - self.from) / (self.to - self.from)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }
}

/// Shaded Relief's rock hachures (#5195): short strokes run downhill from seeds on a jittered grid,
/// on ground steeper than `from` degrees (the ground's own slope, see [`slope`]), as the Swiss
/// draw rock and cliffs. The seeds are `spacing` mm apart on the page at any scale; a stroke ends
/// after `length` mm, or where the slope falls below `from`; `width` is in points, as a symbol's.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, try_from = "HachuresFile")]
pub struct RockHachures {
    /// None follows the rock's `to`, or else [`RockHachures::DEFAULT_FROM`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<f64>,
    pub spacing: f64,
    pub length: f64,
    pub width: f64,
    pub color: Rgba,
}

/// [`RockHachures`] as a file holds it, before its values are checked.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HachuresFile {
    #[serde(default)]
    from: Option<f64>,
    spacing: f64,
    length: f64,
    width: f64,
    color: Rgba,
}

impl TryFrom<HachuresFile> for RockHachures {
    type Error = String;

    fn try_from(h: HachuresFile) -> Result<Self, String> {
        let h = RockHachures { from: h.from, spacing: h.spacing, length: h.length, width: h.width, color: h.color };
        h.check().map(|()| h)
    }
}

impl RockHachures {
    pub const DEFAULT: RockHachures =
        RockHachures { from: None, spacing: 1.2, length: 3.0, width: 0.25, color: Rgba::rgb(0x4A, 0x44, 0x40) };
    /// The slope strokes start from without `from` or a rock colour.
    pub const DEFAULT_FROM: f64 = 40.0;
    /// The ranges taken, each with its key: degrees, millimetres, millimetres, points.
    pub const FROM: (f64, f64) = (0.0, 89.0);
    pub const SPACING: (f64, f64) = (0.5, 50.0);
    pub const LENGTH: (f64, f64) = (0.2, 50.0);
    pub const WIDTH: (f64, f64) = (0.05, 10.0);

    /// The slope, in degrees, strokes are drawn from, with the relief's `rock`.
    pub fn from_degrees(&self, rock: Option<Rock>) -> f64 {
        self.from.unwrap_or_else(|| rock.map_or(Self::DEFAULT_FROM, |r| r.to.min(Self::FROM.1)))
    }

    /// Refuses a value out of its range, by its key.
    pub fn check(&self) -> Result<(), String> {
        let out = |key: &str, v: f64, (lo, hi): (f64, f64)| {
            (!(lo..=hi).contains(&v)).then(|| format!("rockHachures' {key} must be from {lo} to {hi}"))
        };
        [
            self.from.and_then(|v| out("from", v, Self::FROM)),
            out("spacing", self.spacing, Self::SPACING),
            out("length", self.length, Self::LENGTH),
            out("width", self.width, Self::WIDTH),
        ]
        .into_iter()
        .flatten()
        .next()
        .map_or(Ok(()), Err)
    }
}

/// Shaded Relief's detail on flat ground (#3143): each cell's height above the mean height within
/// `size` cells around it (a square `2 × size + 1` cells a side, without its no data, and cut off
/// at the grid's edges unless a whole turn wraps) moves its direct light by [`Flats::shift`], on
/// flat ground only.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Flats {
    pub amount: f64,
    pub size: u32,
}

impl Flats {
    /// What it is turned on without settings: all of it, over 6 cells, which drew a 90 m DEM's
    /// plateau cleanly where 3 was grainy.
    pub const DEFAULT: Flats = Flats { amount: 1.0, size: 6 };
    /// The widest neighbourhood, in cells.
    pub const MAX_SIZE: u32 = 32;
    /// The slope, in degrees, from which ground isn't flat: its light is left as it was.
    pub const SLOPE: f64 = 4.0;

    /// How far (0–255) the direct light of a cell on a slope of `degrees` (the ground's own, see
    /// [`slope`]) moves when it stands `above` its neighbourhood's mean (in the DEM's units):
    /// `amount` (0 to 1) × a weight of 1 on flat ground fading to 0 at [`Flats::SLOPE`] × `40 ×
    /// above` kept within ±80, so a unit of height up (a metre in a DEM in metres) brightens by 40
    /// and a channel darkens. 0 when that isn't a number.
    pub fn shift(&self, degrees: f64, above: f64) -> f64 {
        let w = (1.0 - degrees / Self::SLOPE).clamp(0.0, 1.0);
        let shift = self.amount.clamp(0.0, 1.0) * w * (40.0 * above).clamp(-80.0, 80.0);
        if shift.is_nan() { 0.0 } else { shift }
    }
}

/// The widest a Shaded Relief's generalisation (#3145) is set, in metres: ten kilometres smooths
/// away all but a region's largest landforms.
pub const GENERALIZE_MAX: f64 = 10_000.0;

/// The share of the colour a Shaded Relief slope turned fully from the sun keeps: its `ambient`
/// when set, or else 0.25 (the light of old), and 0.5 with the `balanced` light, which keeps about
/// the old light's contrast (#1977).
pub fn relief_ambient(ambient: Option<f64>, balanced: bool) -> f64 {
    ambient.unwrap_or(if balanced { 0.5 } else { 0.25 }).clamp(0.0, 1.0)
}

/// The most a balanced Shaded Relief light multiplies a colour by, on slopes facing the sun.
const BALANCED_MAX: f64 = 1.3;

/// The light haze a Shaded Relief's aerial perspective mixes low ground's colour toward (#3141):
/// each channel of `#ECECEC`.
pub const AERIAL_HAZE: f64 = 236.0;
/// At a cell's full share of aerial perspective (see [`aerial_share`]), how far its light is pulled
/// toward flat ground's ...
const AERIAL_LIGHT: f64 = 0.7;
/// ... and how far its colour is mixed toward [`AERIAL_HAZE`].
const AERIAL_MIX: f64 = 0.45;

/// The share of a Shaded Relief's aerial perspective a cell gets (#3141): `aerial` (0 to 1) times
/// `(1 − t)^1.5`, `t` being the cell's height on the layer's stretch (0 at its low end, 1 at its high
/// end). The power leaves most of the haze to the plains and most of their relief to the middle
/// heights. 0 for a setting of 0 or less, or not a number; a setting past 1 counts as 1.
pub fn aerial_share(aerial: f64, t: f64) -> f64 {
    if aerial.is_nan() || aerial <= 0.0 {
        return 0.0;
    }
    let low = 1.0 - if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
    (aerial.min(1.0) * low.powf(1.5)).clamp(0.0, 1.0)
}

/// The slope whose gradient a Shaded Relief's terrain type leaves as it is (#3142), in degrees.
pub const TERRAIN_TYPE_PIVOT: f64 = 30.0;
/// The most a Shaded Relief's terrain type multiplies a gradient by, so that nearly flat noise (a
/// surface model's canopy steps) isn't blown up.
pub const TERRAIN_TYPE_MAX_STEEPEN: f64 = 8.0;
/// The smallest gradient a terrain type reshapes from: below it the steepening is at its cap.
const TERRAIN_TYPE_MIN_GRADIENT: f64 = 1e-6;

/// What a Shaded Relief's terrain type (#3142, −1 to 1) multiplies the ground's own `gradient` (the
/// tangent of its slope) by before the light is worked out: `g′ = g₀ × (g / g₀)^p`, with
/// `p = 1 − 0.5 × terrain_type` and `g₀` the tangent of [`TERRAIN_TYPE_PIVOT`], so the factor is
/// `(g / g₀)^(p − 1)`, at most [`TERRAIN_TYPE_MAX_STEEPEN`]. Above 0 gentle slopes are steepened
/// more than steep ones, below 0 steep ground is stressed and gentle ground calmed. 1 for a setting
/// of 0 or not a number (drawn as before); a setting past ±1 counts as ±1.
pub fn terrain_type_factor(terrain_type: f64, gradient: f64) -> f64 {
    if terrain_type.is_nan() || terrain_type == 0.0 {
        return 1.0;
    }
    let p = 1.0 - 0.5 * terrain_type.clamp(-1.0, 1.0);
    let g = if gradient.is_nan() { 0.0 } else { gradient.abs() }.max(TERRAIN_TYPE_MIN_GRADIENT);
    (g / TERRAIN_TYPE_PIVOT.to_radians().tan()).powf(p - 1.0).min(TERRAIN_TYPE_MAX_STEEPEN)
}

/// A Shaded Relief cell's [`hillshade`] with its terrain type (#3142): the gradient reshaped by
/// [`terrain_type_factor`] from the ground's own, then the Z factor. Both of its components are
/// scaled alike, so the aspect, and the light's direction, never change. 0 is [`hillshade`] itself.
pub fn relief_hillshade(z: &[f64; 9], cell_x: f64, cell_y: f64, azimuth: f64, altitude: f64, z_factor: f64, terrain_type: f64) -> u8 {
    if terrain_type.is_nan() || terrain_type == 0.0 {
        return hillshade(z, cell_x, cell_y, azimuth, altitude, z_factor);
    }
    let (dzdx, dzdy) = horn(z, cell_x, cell_y);
    let gradient = dzdx.hypot(dzdy);
    // An infinite gradient stays infinite at any setting: lit as before, where its factor (0) would
    // multiply infinity into a black cell.
    if gradient.is_infinite() {
        return hillshade(z, cell_x, cell_y, azimuth, altitude, z_factor);
    }
    hillshade(z, cell_x, cell_y, azimuth, altitude, z_factor * terrain_type_factor(terrain_type, gradient))
}

fn is_no_light(v: &f64) -> bool {
    *v == 0.0
}

fn is_zero(v: &u64) -> bool {
    *v == 0
}

impl ZarrTime {
    /// The step to show for the slider's window `[from, to)`: the last one in it, `None` when
    /// none falls in it. With the slider off, the first step.
    pub fn step_for(&self, window: Option<(f64, f64)>) -> Option<usize> {
        match window {
            None => (!self.dates.is_empty()).then_some(0),
            Some((from, to)) => self.dates.iter().rposition(|d| *d >= from && *d < to),
        }
    }

    /// The selection of step `i` as `zarr::Selection::parse` reads it: `t2m[time=12,level=3]`,
    /// with `cells=x0:y0:x1:y1` after them for a window.
    pub fn selection(&self, i: usize) -> String {
        let mut parts = vec![format!("{}={}", self.dim, self.offset.saturating_add(i as u64))];
        parts.extend(self.index.iter().filter(|(d, _)| *d != self.dim).map(|(d, v)| format!("{d}={v}")));
        parts.extend(self.window.map(|[x0, y0, x1, y1]| format!("cells={x0}:{y0}:{x1}:{y1}")));
        format!("{}[{}]", self.variable, parts.join(","))
    }

    /// Keeps a loaded layer within bounds: dates finite, in order, at most [`MAX_ZARR_STEPS`];
    /// names of sane length.
    pub fn repair(&mut self) {
        self.dates.truncate(MAX_ZARR_STEPS);
        // Date `i` is step `offset + i`: dates out of order, repeated or not finite (a project
        // edited by hand) can't be matched to steps, so none is followed rather than the wrong one.
        if !self.dates.iter().all(|d| d.is_finite()) || !self.dates.windows(2).all(|w| w[0] < w[1]) {
            self.dates.clear();
        }
        self.index.truncate(32);
        // A window is kept as it is: one a read can't take (a project edited by hand) is refused
        // at each step, never widened to the whole map.
        for t in [&mut self.store, &mut self.variable, &mut self.dim] {
            *t = t.chars().take(4096).collect();
        }
        self.shown = None;
    }
}

pub(crate) mod b64 {
    use std::sync::Arc;

    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &Option<Arc<Vec<u8>>>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Some(b) => s.serialize_some(&base64::engine::general_purpose::STANDARD.encode(b.as_slice())),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Arc<Vec<u8>>>, D::Error> {
        let s: Option<String> = Option::deserialize(d)?;
        // A corrupt embedded file leaves the layer without data rather than failing the project.
        Ok(s.and_then(|s| base64::engine::general_purpose::STANDARD.decode(s.as_bytes()).ok()).map(Arc::new))
    }
}

/// A map's layers with each embedded file written once (#3442): a raster sharing an earlier
/// layer's (the layers of one uploaded PDF) names that layer in `embedded_same` instead, and
/// reading shares the file again. Projects that use it require `raster-shared-files`.
pub(crate) mod shared_files {
    use std::collections::HashMap;
    use std::sync::Arc;

    use serde::ser::SerializeSeq;
    use serde::{Deserialize, Deserializer, Serializer};

    use crate::Layer;

    pub fn serialize<S: Serializer>(layers: &[Layer], s: S) -> Result<S::Ok, S::Error> {
        // A file is shared only through a layer whose id no other layer has: an id two layers have
        // (a project edited by hand or corrupted) can't tell them apart when read, so a file of
        // theirs is written whole.
        let mut ids: HashMap<u32, usize> = HashMap::new();
        for l in layers {
            *ids.entry(l.id).or_default() += 1;
        }
        let mut first = HashMap::new();
        let mut seq = s.serialize_seq(Some(layers.len()))?;
        for layer in layers {
            let file = layer.raster.as_ref().and_then(|r| r.embedded.as_ref());
            match file.and_then(|f| first.get(&Arc::as_ptr(f))) {
                Some(&id) => {
                    let mut same = layer.clone();
                    if let Some(r) = &mut same.raster {
                        (r.embedded, r.embedded_same) = (None, Some(id));
                    }
                    seq.serialize_element(&same)?;
                }
                None => {
                    if let Some(f) = file.filter(|_| ids.get(&layer.id) == Some(&1)) {
                        first.insert(Arc::as_ptr(f), layer.id);
                    }
                    seq.serialize_element(layer)?;
                }
            }
        }
        seq.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Layer>, D::Error> {
        let mut layers = Vec::<Layer>::deserialize(d)?;
        // Only a layer whose id no other layer has lends its file, as `serialize` writes them: an
        // id two layers have (a project edited by hand or corrupted) can't say whose file is meant.
        let mut ids: HashMap<u32, usize> = HashMap::new();
        for l in &layers {
            *ids.entry(l.id).or_default() += 1;
        }
        let files: HashMap<u32, Arc<Vec<u8>>> = layers
            .iter()
            .filter(|l| ids.get(&l.id) == Some(&1))
            .filter_map(|l| Some((l.id, l.raster.as_ref()?.embedded.clone()?)))
            .collect();
        for r in layers.iter_mut().filter_map(|l| l.raster.as_mut()) {
            // One naming a layer without a file, or an id two layers have (a hand edit), is left
            // without data, as a corrupt embedded file is, and marked for the project reader to say.
            if let Some(id) = r.embedded_same.take()
                && r.embedded.is_none()
            {
                r.embedded = files.get(&id).cloned();
                r.embedded_lost = r.embedded.is_none();
            }
        }
        Ok(layers)
    }
}

/// How pixel values map onto the colour range.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Stretch {
    /// Values as they are (0–255 for 8-bit data, otherwise minimum to maximum).
    None,
    MinMax,
    /// Fixed bounds in the data's own units, whatever the layer's statistics. `bands` holds one
    /// `[min, max]` pair per RGB channel when they differ; `min`/`max` are then the red channel's.
    Custom {
        min: f64,
        max: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bands: Option<[[f64; 2]; 3]>,
    },
    /// Clip the lowest and highest percent of pixels.
    PercentClip {
        low: f64,
        high: f64,
    },
    /// Mean ± `n` standard deviations.
    StandardDeviation {
        n: f64,
    },
    /// Spread values evenly over the histogram.
    HistogramEqualize,
}

impl Default for Stretch {
    fn default() -> Self {
        Stretch::PercentClip { low: 0.5, high: 0.5 }
    }
}

impl Stretch {
    /// One pair of bounds for every band.
    pub fn custom(min: f64, max: f64) -> Stretch {
        Stretch::Custom { min, max, bands: None }
    }

    /// A custom stretch with a pair of bounds per RGB channel.
    pub fn custom_bands(bands: [[f64; 2]; 3]) -> Stretch {
        Stretch::Custom { min: bands[0][0], max: bands[0][1], bands: Some(bands) }
    }

    pub const KINDS: [(&'static str, &'static str); 6] = [
        ("none", "None"),
        ("minMax", "Minimum Maximum"),
        ("custom", "Custom Min/Max"),
        ("percentClip", "Percent Clip"),
        ("standardDeviation", "Standard Deviation"),
        ("histogramEqualize", "Histogram Equalize"),
    ];

    pub fn code(&self) -> &'static str {
        match self {
            Stretch::None => "none",
            Stretch::MinMax => "minMax",
            Stretch::Custom { .. } => "custom",
            Stretch::PercentClip { .. } => "percentClip",
            Stretch::StandardDeviation { .. } => "standardDeviation",
            Stretch::HistogramEqualize => "histogramEqualize",
        }
    }

    pub fn label(&self) -> &'static str {
        Stretch::KINDS.iter().find(|(c, _)| *c == self.code()).map(|(_, l)| *l).unwrap_or("Percent Clip")
    }

    /// A stretch by code, with optional parameters (`low`/`high` percent, `n` deviations,
    /// `min`/`max` bounds; a custom stretch missing a bound takes it from `stats`).
    pub fn from_code(
        code: &str,
        low: Option<f64>,
        high: Option<f64>,
        n: Option<f64>,
        min: Option<f64>,
        max: Option<f64>,
        stats: Option<&BandStats>,
    ) -> Option<Stretch> {
        let pct = |v: Option<f64>| Ranged::ClipLow.nearest(v.unwrap_or(0.5));
        Some(match code.trim().to_ascii_lowercase().replace([' ', '_', '-'], "").as_str() {
            "none" => Stretch::None,
            "minmax" | "minimummaximum" => Stretch::MinMax,
            "custom" | "custommin/max" => Stretch::custom(min.or(stats.map(|s| s.min))?, max.or(stats.map(|s| s.max))?),
            "percentclip" => Stretch::PercentClip { low: pct(low), high: pct(high) },
            "standarddeviation" | "stddev" => Stretch::StandardDeviation { n: Ranged::Deviations.nearest(n.unwrap_or(2.0)) },
            "histogramequalize" | "histogramequalization" => Stretch::HistogramEqualize,
            _ => return None,
        })
    }
}

/// A number of a raster's stretch or enhancement that has a range (#4577).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ranged {
    /// A Percent Clip's `low`.
    ClipLow,
    /// A Percent Clip's `high`.
    ClipHigh,
    /// A Standard Deviation's `n`.
    Deviations,
    Brightness,
    Contrast,
    Gamma,
}

/// A value [`RasterStyle::bring_into_range`] changed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BroughtIn {
    pub what: Ranged,
    pub was: f64,
    pub now: f64,
}

impl Ranged {
    /// The least and the most `raster.stretch` and `raster.enhance` take.
    pub fn range(self) -> (f64, f64) {
        match self {
            Ranged::ClipLow | Ranged::ClipHigh => (0.0, 49.0),
            Ranged::Deviations | Ranged::Gamma => (0.1, 10.0),
            Ranged::Brightness | Ranged::Contrast => (-100.0, 100.0),
        }
    }

    /// The value of the range nearest to `v` (not a number stays so).
    pub fn nearest(self, v: f64) -> f64 {
        let (least, most) = self.range();
        v.clamp(least, most)
    }

    /// Sets `v` to the nearest value of the range, or to the default when it isn't a number, and
    /// adds the change to `changed`. A value in range stays as it is.
    fn bring(self, v: &mut f64, changed: &mut Vec<BroughtIn>) {
        let (least, most) = self.range();
        if (least..=most).contains(v) {
            return;
        }
        let default = match self {
            Ranged::ClipLow | Ranged::ClipHigh => 0.5,
            Ranged::Deviations => 2.0,
            Ranged::Brightness | Ranged::Contrast => 0.0,
            Ranged::Gamma => 1.0,
        };
        let now = if v.is_nan() { default } else { self.nearest(*v) };
        changed.push(BroughtIn { what: self, was: *v, now });
        *v = now;
    }
}

/// `v` for a notice: as it is written, and with an exponent when it is very large or very small
/// ("20", "0.1", "1e300"), where all its digits would fill the notice.
pub fn short_num(v: f64) -> String {
    // Added to zero, a negative zero is written without its sign.
    let text = format!("{:?}", v + 0.0);
    text.strip_suffix(".0").map(str::to_string).unwrap_or(text)
}

impl Stretch {
    /// Brings a Percent Clip's ends and a Standard Deviation's `n` into their ranges, adding what
    /// changed to `changed`.
    fn bring_into_range(&mut self, changed: &mut Vec<BroughtIn>) {
        match self {
            Stretch::PercentClip { low, high } => {
                Ranged::ClipLow.bring(low, changed);
                Ranged::ClipHigh.bring(high, changed);
            }
            Stretch::StandardDeviation { n } => Ranged::Deviations.bring(n, changed),
            Stretch::None | Stretch::MinMax | Stretch::Custom { .. } | Stretch::HistogramEqualize => {}
        }
    }
}

/// How screen pixels pick raster values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Resampling {
    /// The nearest pixel: crisp cells, right for categories.
    #[default]
    Nearest,
    /// Blend the four nearest pixels: smooth, for continuous data.
    Bilinear,
}

impl Resampling {
    pub const ALL: [Resampling; 2] = [Resampling::Nearest, Resampling::Bilinear];
    pub fn label(self) -> &'static str {
        match self {
            Resampling::Nearest => "Nearest Neighbor",
            Resampling::Bilinear => "Bilinear",
        }
    }
    pub fn from_name(s: &str) -> Option<Resampling> {
        let s = s.trim().to_ascii_lowercase().replace([' ', '_', '-'], "");
        Resampling::ALL.into_iter().find(|r| {
            let l = r.label().to_ascii_lowercase().replace(' ', "");
            l == s || l.starts_with(&s) || format!("{r:?}").eq_ignore_ascii_case(&s)
        })
    }
}

/// What a raster layer draws.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
#[expect(clippy::large_enum_variant, reason = "A layer holds one renderer, so the relief's many settings stay inline.")]
pub enum RasterRenderer {
    /// One band through a colour ramp.
    Stretch {
        band: usize,
        ramp: Ramp,
        invert: bool,
        /// Colours at fixed values, drawn instead of `ramp`, which waits for them to go (#4002).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stops: Option<RasterStops>,
    },
    /// Three bands as red, green and blue.
    Rgb { red: usize, green: usize, blue: usize },
    /// Class breaks over one band.
    Classify {
        band: usize,
        method: ClassMethod,
        ramp: Ramp,
        breaks: Vec<f64>,
        /// The classes asked for: there can be fewer breaks, as repeated ones are dropped. 0 (a
        /// project from before it was kept) is as many as there are breaks.
        #[serde(default)]
        classes: usize,
        /// Hand-edited legend labels by class index (`0` = lowest) (#889).
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        class_labels: BTreeMap<usize, String>,
        /// Hand-edited colours by class index (`0` = lowest) (#889).
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        class_colors: BTreeMap<usize, Rgba>,
    },
    /// A colour per whole-number value.
    UniqueValues {
        band: usize,
        ramp: Ramp,
        values: Vec<(f64, Rgba)>,
        /// Hand-edited legend labels per pixel value, keyed by [`RasterRenderer::exact_value_key`]
        /// (#889).
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        class_labels: BTreeMap<String, String>,
    },
    /// The file's own colour table, with optional per-index overrides (#889).
    /// When both maps are empty, serializes as `"Colormap"` for compatibility with existing files.
    Colormap {
        /// Hand-edited legend labels by palette index (`0..palette.len()`) (#889).
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        class_labels: BTreeMap<usize, String>,
        /// Hand-edited colours by palette index (`0..palette.len()`) (#889).
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        class_colors: BTreeMap<usize, Rgba>,
    },
    /// Hillshade, optionally tinted by elevation. `shadow` (0 to 1) is how dark the shadows the
    /// terrain casts are drawn (see [`crate::shadow`]); 0, the default, casts none. `sky` (0 to 1)
    /// is how much the share of the sky each cell sees scales its ambient light
    /// ([`crate::shadow::sky`]); 0, the default, leaves it whole. `fill` (0 to 1) is a fill light
    /// from the side opposite the sun, 55° up, that lightens only the slopes turned toward it; 0,
    /// the default, has none. `rock` tints steep slopes toward a rock colour before the lights
    /// shade them (see [`Rock`]); none, the default, keeps the ramp. `ambient` (0 to 1) is the
    /// share of the colour a slope turned fully from the sun keeps; none, the default, is
    /// [`relief_ambient`]'s. `balanced` divides the sun's light by its value on flat ground, so flat
    /// ground keeps the ramp's colour and slopes facing the sun brighten (#1977); off, the default,
    /// lights as before. `shadow_softness` is half the sun's apparent size its cast shadows are
    /// traced with, in degrees ([`crate::shadow::SOFT_EDGE_MIN`] to
    /// [`crate::shadow::SOFT_EDGE_MAX`]): how soft their edges are (#3144); none, the default, is
    /// [`crate::shadow::SOFT_EDGE`]. `aerial` (0 to 1) is its aerial perspective (#3141): low ground,
    /// by the cell's height on the layer's stretch, is lit with less contrast and hazed toward
    /// [`AERIAL_HAZE`] (see [`aerial_share`]); 0, the default, draws it as before. `terrain_type`
    /// (−1 to 1) reshapes each cell's gradient for the sun's light only (#3142, see
    /// [`relief_hillshade`]): above 0 gentle relief shows, below 0 steep ground stands out; 0, the
    /// default, lights as before. Cast shadows, the sky, the fill light and rock keep the ground's
    /// own slope (the smoothed one for the fill light and rock when it is generalised).
    /// `flats` brings out flat ground's detail (#3143, see [`Flats`]); none, the default, lights it
    /// as before. `generalize` (metres, 0 or more) generalises the relief (#3145): every light read
    /// from its slopes (the sun's, the fill light and rock) is worked out from its heights smoothed
    /// with a Gaussian of that size, so small landforms fade and large ones stay. The colour ramp
    /// keeps each cell's own height, and so does flat ground's detail (on the smoothed slope); cast
    /// shadows and the sky are traced over the whole grid smoothed alike (see
    /// [`crate::generalize::smoothed`]). 0, the default, lights as before. `texture` (0 to 1) is how
    /// much its texture shading (#3146, see [`crate::texture_light`]) darkens the sun's light, as
    /// the cast shadows do: valleys dark and ridges light at every scale, from the cells' own
    /// heights (not smoothed, and with no mask); 0, the default, has none.
    ShadedRelief {
        band: usize,
        ramp: Option<Ramp>,
        azimuth: f64,
        altitude: f64,
        z_factor: f64,
        #[serde(default, skip_serializing_if = "is_no_light")]
        shadow: f64,
        #[serde(default, skip_serializing_if = "is_no_light")]
        sky: f64,
        #[serde(default, skip_serializing_if = "is_no_light")]
        texture: f64,
        #[serde(default, skip_serializing_if = "is_no_light")]
        fill: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rock: Option<Rock>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ambient: Option<f64>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        balanced: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shadow_softness: Option<f64>,
        #[serde(default, skip_serializing_if = "is_no_light")]
        aerial: f64,
        #[serde(default, skip_serializing_if = "is_no_light")]
        terrain_type: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        flats: Option<Flats>,
        #[serde(default, skip_serializing_if = "is_no_light")]
        generalize: f64,
        /// The sun's colour (#3772): the direct light's hue, scaled to unit luminance so it changes
        /// the hue, not the brightness, of a grey relief (see [`light_tint`] and `within_white`); none,
        /// white.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sun_color: Option<Rgba>,
        /// The shadow's colour (#3772): the hue of the light from the sky, the ambient light and the
        /// fill light, scaled likewise; none, white.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shadow_color: Option<Rgba>,
        /// How far, at most, the light turns toward the major landforms' faces, in degrees (#3149,
        /// see [`crate::adapt`]); 0, the default, lights everything from `azimuth`.
        #[serde(default, skip_serializing_if = "is_no_light")]
        adapt: f64,
        /// A Z factor that grows with the scale (#4000, see [`ZAdjust`]): the sun's and the fill
        /// light's Z is `z_factor` plus a term worked out from the ground size of a drawn pixel, so
        /// the relief doesn't flatten as the map zooms out. Cast shadows and the sky keep
        /// `z_factor`: their grids are traced once over the whole raster. None, the default, draws
        /// with `z_factor` at every scale.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        z_adjust: Option<ZAdjust>,
        /// The tones of a grey relief (#3997, see [`ReliefTones`]): its shadow, flat ground and
        /// highlight colours, read only without a `ramp`. None, the default, draws the relief from
        /// white as before.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tones: Option<ReliefTones>,
        /// Short downhill strokes on rock and cliffs, drawn over the relief (#5195, see
        /// [`RockHachures`]); none, the default, draws none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rock_hachures: Option<RockHachures>,
        /// Colours at fixed values, drawn instead of `ramp` or white light, which wait for them to
        /// go (#4002).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stops: Option<RasterStops>,
    },
}

/// Colours at fixed values of a band (#4002): a value is drawn in the colour worked out from it,
/// whatever the layer's stretch, so two rasters with the same stops draw a height alike. Between
/// two stops the colour is mixed linearly, or, `stepped`, stays the lower one's; below the first
/// stop it is the first's, and from the last up the last's.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "StopsFile")]
pub struct RasterStops {
    at: Vec<(f64, Rgba)>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    stepped: bool,
}

/// [`RasterStops`] as a file holds them, before they are checked.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StopsFile {
    at: Vec<(f64, Rgba)>,
    #[serde(default)]
    stepped: bool,
}

impl TryFrom<StopsFile> for RasterStops {
    type Error = String;

    fn try_from(f: StopsFile) -> Result<Self, String> {
        RasterStops::new(f.at, f.stepped)
    }
}

impl RasterStops {
    pub const COUNT: std::ops::RangeInclusive<usize> = 2..=64;

    /// Refuses too few or too many stops, a colour that isn't opaque, and values that aren't
    /// ascending as the raster's own numbers (`f32`), which they are compared as.
    pub fn new(at: Vec<(f64, Rgba)>, stepped: bool) -> Result<RasterStops, String> {
        Self::check_count(at.len())?;
        if at.iter().any(|(v, _)| !(*v as f32).is_finite()) {
            return Err("a stop's value must be a finite number a raster can hold".into());
        }
        if let Some([(a, _), (b, _)]) = at.array_windows().find(|[(a, _), (b, _)]| *a as f32 >= *b as f32) {
            return Err(format!("stops must be in ascending order of value: {a} comes before {b}"));
        }
        if at.iter().any(|(_, c)| c.a() != 255) {
            return Err("a stop's colour must be opaque".into());
        }
        Ok(RasterStops { at, stepped })
    }

    /// Refuses a list of `n` stops that is too short or too long ([`Self::COUNT`]).
    pub fn check_count(n: usize) -> Result<(), String> {
        if Self::COUNT.contains(&n) {
            return Ok(());
        }
        Err(format!("stops takes {} to {} stops, not {n}", Self::COUNT.start(), Self::COUNT.end()))
    }

    /// Each stop's value and colour, ascending.
    pub fn at(&self) -> &[(f64, Rgba)] {
        &self.at
    }

    pub fn stepped(&self) -> bool {
        self.stepped
    }

    /// The colour of the value `v`: a stop's own exactly at its value.
    pub fn color(&self, v: f32) -> Rgba {
        let above = self.at.partition_point(|(s, _)| *s as f32 <= v);
        let next = self.at.get(above);
        match (above.checked_sub(1).and_then(|i| self.at.get(i)), next) {
            (Some((_, c)), Some(_)) if self.stepped => *c,
            (Some((lo, a)), Some((hi, b))) => {
                let (lo, hi) = (f64::from(*lo as f32), f64::from(*hi as f32));
                a.lerp(*b, (f64::from(v) - lo) / (hi - lo))
            }
            (Some((_, c)), None) | (None, Some((_, c))) => *c,
            (None, None) => Rgba::rgb(0, 0, 0),
        }
    }
}

/// Shaded Relief's Z factor adjusted to the scale (#4000), as ArcGIS Pro's Hillshade "Adjusted"
/// scaling works it out: `Z = z_factor + pixel^power × factor`, with `pixel` the ground size of a
/// drawn pixel in metres.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ZAdjust {
    pub power: f64,
    pub factor: f64,
}

impl ZAdjust {
    /// ArcGIS Pro's defaults.
    pub const DEFAULT: ZAdjust = ZAdjust { power: 0.664, factor: 0.024 };
    /// The widest settings taken: a power or factor past them only overflows or is a typo.
    pub const MAX_POWER: f64 = 2.0;
    pub const MAX_FACTOR: f64 = 1000.0;

    /// The Z factor to light with where a drawn pixel covers `pixel_m` metres of ground: never
    /// below `base`'s own (the term is not negative), and `base` where the pixel size isn't a
    /// positive number.
    pub fn z_factor(&self, base: f64, pixel_m: f64) -> f64 {
        let term = pixel_m.powf(self.power) * self.factor;
        if pixel_m.is_finite() && pixel_m > 0.0 && term.is_finite() { base + term.max(0.0) } else { base }
    }
}

/// The tones of a grey Shaded Relief (#3997): the colour of its shadows, of flat ground and of its
/// brightest slopes. A cell's light runs the colour from `flat` toward `shadow` as it falls below
/// flat ground's light and toward `highlight` as it rises above it, mixed in linear RGB, so a pair
/// of hues (a blue shadow, a cream highlight) has no grey middle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReliefTones {
    /// The darkest ground: where the light is 0. None: `flat` at a quarter of its brightness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<Rgba>,
    /// Flat ground, drawn exactly whatever the sun's altitude. None: white.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flat: Option<Rgba>,
    /// The brightest ground the light can give. None: white.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight: Option<Rgba>,
}

impl ReliefTones {
    /// The share of `flat`'s brightness a shadow that is not given has.
    pub const SHADOW_SHARE: f64 = 0.25;

    /// The colour for a cell lit by `light`, where flat ground's light is `flat_light` and the
    /// brightest light is `max_light` (the light is first brought within 0 and `max_light`).
    /// Flat ground's own colour is returned as it was given (a light a hair away from it mixes in
    /// too little to change a byte). Where the shadow segment has no width
    /// (flat ground has no light) or the highlight segment has none (flat ground is as bright as
    /// the light gets), the cells it would colour are flat ground's colour.
    pub fn colour(&self, light: f64, flat_light: f64, max_light: f64) -> [u8; 3] {
        let flat = self.flat.map_or([255, 255, 255], |c| [c.0[0], c.0[1], c.0[2]]);
        if !light.is_finite() || !flat_light.is_finite() || !max_light.is_finite() {
            return flat;
        }
        let light = light.clamp(0.0, max_light.max(0.0));
        let (toward, t) = if light < flat_light && flat_light > 0.0 {
            let shadow = match self.shadow {
                Some(c) => linear([c.0[0], c.0[1], c.0[2]]),
                None => linear(flat).map(|v| v * Self::SHADOW_SHARE),
            };
            (shadow, (flat_light - light) / flat_light)
        } else if light > flat_light && max_light > flat_light {
            let highlight = self.highlight.map_or([1.0; 3], |c| linear([c.0[0], c.0[1], c.0[2]]));
            (highlight, (light - flat_light) / (max_light - flat_light))
        } else {
            return flat;
        };
        let (from, t) = (linear(flat), t.clamp(0.0, 1.0));
        let mixed = [0, 1, 2].map(|i| from[i] + (toward[i] - from[i]) * t);
        mixed.map(srgb_byte)
    }
}

/// A colour's channels as linear light, from 0 to 1.
fn linear(c: [u8; 3]) -> [f64; 3] {
    c.map(|v| {
        let s = f64::from(v) / 255.0;
        if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    })
}

/// A channel of linear light (0 to 1) as an sRGB byte.
fn srgb_byte(v: f64) -> u8 {
    let v = v.clamp(0.0, 1.0);
    let s = if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

/// A light's colour as the factor of each channel (red, green, blue), scaled to unit luminance
/// with Rec. 709's weights, so it tints a light without changing its brightness (#3772): white,
/// none or a colour without luminance (black) gives 1 for each.
pub fn light_tint(color: Option<Rgba>) -> [f64; 3] {
    let Some(c) = color else { return [1.0; 3] };
    // A grey has no hue: exactly white light, not 1 plus a rounding error, so it draws as none.
    if c.r() == c.g() && c.g() == c.b() {
        return [1.0; 3];
    }
    let k = [c.r(), c.g(), c.b()].map(|v| f64::from(v) / 255.0);
    let luminance = 0.2126 * k[0] + 0.7152 * k[1] + 0.0722 * k[2];
    if luminance > 0.0 { k.map(|v| v / luminance) } else { [1.0; 3] }
}

impl Serialize for RasterRenderer {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // An unedited Colormap stays the bare string `"Colormap"` so existing files and older
        // readers see the exact representation they always have.
        if matches!(
            self,
            RasterRenderer::Colormap { class_labels, class_colors } if class_labels.is_empty() && class_colors.is_empty()
        ) {
            return serializer.serialize_str("Colormap");
        }
        RasterRenderer::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for RasterRenderer {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = RasterRenderer;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a raster renderer")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                if v == "Colormap" {
                    Ok(RasterRenderer::colormap())
                } else {
                    Err(E::unknown_variant(v, &["Stretch", "Rgb", "Classify", "UniqueValues", "Colormap", "ShadedRelief"]))
                }
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                RasterRenderer::deserialize(serde::de::value::MapAccessDeserializer::new(map))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

impl RasterRenderer {
    pub const KINDS: [(&'static str, &'static str); 6] = [
        ("stretch", "Stretch"),
        ("rgb", "RGB"),
        ("classify", "Classify"),
        ("unique", "Unique Values"),
        ("colormap", "Colormap"),
        ("shadedRelief", "Shaded Relief"),
    ];

    /// A Colormap renderer with no hand-edited overrides.
    pub fn colormap() -> Self {
        RasterRenderer::Colormap { class_labels: BTreeMap::new(), class_colors: BTreeMap::new() }
    }

    /// Exact, lossless string key for a finite pixel value (#889): normalizes `-0.0` to `"0"`
    /// and uses Rust's shortest round-trip float formatting so values like `12000`/`12345` or
    /// `1.234`/`1.2349` never collide.
    pub fn exact_value_key(v: f64) -> String {
        let v = if v == 0.0 { 0.0 } else { v };
        format!("{v}")
    }

    /// Whether this renderer holds any hand-edited class labels or colour overrides that older
    /// readers would drop (#889).
    pub fn has_class_overrides(&self) -> bool {
        match self {
            RasterRenderer::UniqueValues { class_labels, .. } => !class_labels.is_empty(),
            RasterRenderer::Classify { class_labels, class_colors, .. } | RasterRenderer::Colormap { class_labels, class_colors } => {
                !class_labels.is_empty() || !class_colors.is_empty()
            }
            _ => false,
        }
    }

    /// Hand-edited legend label for Unique Values or Colormap pixel `value`, if set.
    pub fn class_label_for_value(&self, value: f64) -> Option<&str> {
        match self {
            RasterRenderer::UniqueValues { class_labels, .. } => class_labels.get(&Self::exact_value_key(value)).map(String::as_str),
            RasterRenderer::Colormap { class_labels, .. } => {
                exact_palette_index(value).and_then(|idx| class_labels.get(&idx).map(String::as_str))
            }
            _ => None,
        }
    }

    /// Hand-edited legend label for Classify class `index`, if set.
    pub fn class_label_for_index(&self, index: usize) -> Option<&str> {
        match self {
            RasterRenderer::Classify { class_labels, .. } => class_labels.get(&index).map(String::as_str),
            _ => None,
        }
    }

    /// The colour drawn for Classify class `index`, taking any hand-edited override over the ramp.
    pub fn classify_color(&self, index: usize) -> Option<Rgba> {
        let RasterRenderer::Classify { ramp, breaks, class_colors, .. } = self else { return None };
        Some(class_colors.get(&index).copied().unwrap_or_else(|| ramp.pick(index, breaks.len())))
    }

    /// The colour drawn for Colormap palette entry `index`, taking any override over `base`.
    pub fn colormap_color(&self, index: usize, base: Rgba) -> Rgba {
        match self {
            RasterRenderer::Colormap { class_colors, .. } => class_colors.get(&index).copied().unwrap_or(base),
            _ => base,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            RasterRenderer::Stretch { .. } => "stretch",
            RasterRenderer::Rgb { .. } => "rgb",
            RasterRenderer::Classify { .. } => "classify",
            RasterRenderer::UniqueValues { .. } => "unique",
            RasterRenderer::Colormap { .. } => "colormap",
            RasterRenderer::ShadedRelief { .. } => "shadedRelief",
        }
    }

    pub fn label(&self) -> &'static str {
        RasterRenderer::KINDS.iter().find(|(c, _)| *c == self.code()).map(|(_, l)| *l).unwrap_or("Stretch")
    }

    /// Whether it draws classes (a colour table, unique values, class breaks), which a legend lists
    /// as the Layers pane does (#1679), rather than a ramp or bands.
    pub fn draws_classes(&self) -> bool {
        matches!(self, RasterRenderer::Classify { .. } | RasterRenderer::UniqueValues { .. } | RasterRenderer::Colormap { .. })
    }

    /// The bands it reads.
    pub fn bands(&self) -> Vec<usize> {
        match self {
            RasterRenderer::Stretch { band, .. }
            | RasterRenderer::Classify { band, .. }
            | RasterRenderer::UniqueValues { band, .. }
            | RasterRenderer::ShadedRelief { band, .. } => vec![*band],
            RasterRenderer::Rgb { red, green, blue } => vec![*red, *green, *blue],
            RasterRenderer::Colormap { .. } => vec![0],
        }
    }

    pub fn ramp(&self) -> Option<Ramp> {
        match self {
            RasterRenderer::Stretch { ramp, .. } | RasterRenderer::Classify { ramp, .. } | RasterRenderer::UniqueValues { ramp, .. } => {
                Some(ramp.clone())
            }
            RasterRenderer::ShadedRelief { ramp, .. } => ramp.clone(),
            _ => None,
        }
    }

    /// The colours at fixed values it draws with (#4002), if it does.
    pub fn stops(&self) -> Option<&RasterStops> {
        match self {
            RasterRenderer::Stretch { stops, .. } | RasterRenderer::ShadedRelief { stops, .. } => stops.as_ref(),
            _ => None,
        }
    }
}

/// Default stretch and resampling for new raster layers, with a colour ramp and inversion for
/// layers drawn as a single-band stretch (`raster.setDefaultStyle`). The app keeps these settings
/// with its preferences. The default is a grey stretch clipping 0.5 % at each end.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RasterDefaults {
    pub ramp: Ramp,
    pub invert: bool,
    /// Never [`Stretch::Custom`]: its bounds are one raster's own units.
    pub stretch: Stretch,
    pub resampling: Resampling,
}

impl Default for RasterDefaults {
    fn default() -> Self {
        RasterDefaults { ramp: Ramp::gray(), invert: false, stretch: Stretch::default(), resampling: Resampling::Nearest }
    }
}

impl RasterDefaults {
    /// Settings read from a file or preference, made safe to use: a custom stretch falls back to
    /// the default one and parameters are brought into what `raster.stretch` accepts. Gives those
    /// it changed too, for the caller to say.
    pub fn sanitized(mut self) -> (RasterDefaults, Vec<BroughtIn>) {
        if matches!(self.stretch, Stretch::Custom { .. }) {
            self.stretch = Stretch::default();
        }
        let mut changed = Vec::new();
        self.stretch.bring_into_range(&mut changed);
        (self, changed)
    }
}

/// Most values given their own colour by Unique Values.
pub const MAX_UNIQUE_VALUES: usize = 256;

/// A raster layer's symbology.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RasterStyle {
    pub renderer: RasterRenderer,
    #[serde(default)]
    pub stretch: Stretch,
    /// Dynamic range adjustment: stretch statistics from the pixels in view.
    #[serde(default)]
    pub dra: bool,
    #[serde(default)]
    pub resampling: Resampling,
    /// −100 to 100.
    #[serde(default)]
    pub brightness: f64,
    /// −100 to 100.
    #[serde(default)]
    pub contrast: f64,
    /// 0.1 to 10; 1 leaves values unchanged.
    #[serde(default = "one")]
    pub gamma: f64,
    /// Display rotation in degrees clockwise, about the raster's centre.
    #[serde(default)]
    pub rotation: f64,
    /// Pixel values drawn as no data, on top of the file's own.
    #[serde(default, skip_serializing_if = "RasterMask::is_empty")]
    pub mask: RasterMask,
    /// A tone curve over the drawn colours (#3148), after the symbology and brightness, contrast
    /// and gamma. Stored only when it changes a tone.
    #[serde(default, skip_serializing_if = "ToneCurve::is_identity")]
    pub curve: ToneCurve,
}

/// Pixel values hidden from view without changing the data: values to treat as no data (a
/// background of 0 or −9999 the file doesn't flag, QA flags, land cover classes), and values
/// outside (or inside) a range.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RasterMask {
    /// Sorted, without repeats (a project's list is sorted as it is read).
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "sorted_values")]
    pub values: Vec<f64>,
    /// Values below `min` or above `max` are hidden; with `inside`, those from `min` to `max`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default)]
    pub inside: bool,
}

/// A mask's finite values, sorted and without repeats.
fn sorted_values<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<f64>, D::Error> {
    let mut v: Vec<f64> = Vec::deserialize(d)?;
    v.retain(|x| x.is_finite());
    v.sort_by(f64::total_cmp);
    v.dedup();
    Ok(v)
}

/// Most pixels a band's masked statistics are worked out from.
const MASK_STATS_SAMPLE: usize = 1 << 22;

impl RasterMask {
    /// Whether nothing is hidden.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty() && self.min.is_none() && self.max.is_none()
    }

    /// Whether the value `v` is hidden. Compared in f32, as the pixels are.
    pub fn hides(&self, v: f32) -> bool {
        // NaN is no data already.
        if self.is_empty() || v.is_nan() {
            return false;
        }
        // The values are sorted, and stay in order in f32 (+ 0.0 makes -0 equal to 0).
        let v = v + 0.0;
        if self.values.binary_search_by(|m| (*m as f32 + 0.0).total_cmp(&v)).is_ok() {
            return true;
        }
        if self.min.is_none() && self.max.is_none() {
            return false;
        }
        let v = v as f64;
        let within = self.min.is_none_or(|lo| v >= lo) && self.max.is_none_or(|hi| v <= hi);
        within == self.inside
    }

    /// Statistics of `band`'s valid pixels that the mask leaves, from a sample of a large band.
    /// A colour band's cells its alpha draws see-through are left out, as the band's own
    /// statistics leave them out (#1810).
    pub fn stats(&self, r: &Raster, band: usize) -> BandStats {
        let Some(b) = r.bands.get(band) else { return BandStats::default() };
        let step = b.data.len().div_ceil(MASK_STATS_SAMPLE).max(1);
        let hidden = r.see_through_cells(band);
        let kept: Vec<f32> = b
            .data
            .iter()
            .enumerate()
            .step_by(step)
            .map(|(i, v)| {
                let shown = r.is_valid(*v) && !self.hides(*v) && !hidden.as_ref().is_some_and(|h| h(i));
                if shown { *v } else { f32::NAN }
            })
            .collect();
        BandStats::from_values(&kept)
    }

    /// The mask's values and range in words, e.g. "0, 255; outside 1 to 100".
    pub fn label(&self) -> String {
        // Exactly, as they were given.
        let num = |v: f64| format!("{v}");
        let mut parts = Vec::new();
        if !self.values.is_empty() {
            parts.push(self.values.iter().map(|v| num(*v)).collect::<Vec<_>>().join(", "));
        }
        let range = match (self.min, self.max) {
            (Some(lo), Some(hi)) => Some(format!("{} {} to {}", if self.inside { "inside" } else { "outside" }, num(lo), num(hi))),
            (Some(lo), None) => Some(format!("{} {}", if self.inside { "≥" } else { "<" }, num(lo))),
            (None, Some(hi)) => Some(format!("{} {}", if self.inside { "≤" } else { ">" }, num(hi))),
            (None, None) => None,
        };
        parts.extend(range);
        parts.join("; ")
    }
}

fn one() -> f64 {
    1.0
}

/// What a frame draws a raster layer from ([`RasterLayer::look`]).
#[derive(Clone, Debug)]
pub struct RasterLook {
    path: Option<String>,
    subdataset: Option<String>,
    crs: Option<String>,
    time_zarr: Option<ZarrTime>,
    placement: Option<[f64; 4]>,
    style: RasterStyle,
    restyle: bool,
    look: Option<AddressLook>,
    /// The pixels, by allocation.
    data: Weak<Raster>,
}

impl RasterLook {
    /// Whether `other` draws as this did.
    pub fn same(&self, other: &RasterLook) -> bool {
        let RasterLook { path, subdataset, crs, time_zarr, placement, style, restyle, look, data } = self;
        *path == other.path
            && *subdataset == other.subdataset
            && *crs == other.crs
            && *time_zarr == other.time_zarr
            && placement.map(|p| p.map(f64::to_bits)) == other.placement.map(|p| p.map(f64::to_bits))
            && *style == other.style
            && *restyle == other.restyle
            && *look == other.look
            && Weak::ptr_eq(data, &other.data)
    }
}

/// The look an address gives a GeoTIFF read in place (`…/scene.tif#bands=5,3,2&range=0,3000`, as
/// tile layers kept it): the bands drawn (from 0; one in grey, or red, green and blue) and a fixed
/// stretch.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AddressLook {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bands: Vec<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<(f64, f64)>,
}

impl RasterStyle {
    /// The style `look` gives `r`: its own look (see [`RasterStyle::default_for`]) with the bands
    /// and stretch the look names (bands it hasn't are left as they are); `None` for a look that
    /// names neither. A palette image stretched by a range, or whose address names bands, is
    /// drawn in grey, as its tile layer was.
    pub fn for_look(r: &Raster, look: &AddressLook) -> Option<RasterStyle> {
        if look.bands.is_empty() && look.range.is_none() {
            return None;
        }
        // Bands the file hasn't: its own look (said by `look_lost`); a palette image in grey, as
        // its tile layer draws one whose address names bands (its colours are of one band alone).
        if Self::look_lost(r, look).is_some() {
            let mut style = RasterStyle::default_for(r);
            if matches!(style.renderer, RasterRenderer::Colormap { .. }) {
                style.renderer = RasterRenderer::Stretch { band: 0, ramp: Ramp::gray(), invert: false, stops: None };
                style.stretch = Stretch::default();
            }
            if let Some((lo, hi)) = look.range {
                style.stretch = Stretch::custom(lo, hi);
            }
            return Some(style);
        }
        let mut style = RasterStyle::default_for(r);
        let n = r.band_count();
        match look.bands[..] {
            [b] if b < n => style.renderer = RasterRenderer::Stretch { band: b, ramp: Ramp::gray(), invert: false, stops: None },
            [red, green, blue] if red < n && green < n && blue < n => style.renderer = RasterRenderer::Rgb { red, green, blue },
            [] if matches!(style.renderer, RasterRenderer::Colormap { .. }) => {
                style.renderer = RasterRenderer::Stretch { band: 0, ramp: Ramp::gray(), invert: false, stops: None };
            }
            _ => {}
        }
        if let Some((lo, hi)) = look.range {
            style.stretch = Stretch::custom(lo, hi);
        }
        Some(style)
    }

    /// What a look asks for that `r` can't draw: bands past its own, or two bands (one is drawn
    /// in grey, three as red, green and blue), so the file's own look is drawn instead; `None`
    /// when the look fits.
    pub fn look_lost(r: &Raster, look: &AddressLook) -> Option<String> {
        let n = r.band_count();
        // A palette image's colours are of one band alone: in grey, as its tile layer drew it.
        let own = if matches!(r.color, ColorHint::Palette(_)) { "drawn in grey" } else { "drawn in its own look" };
        let past: Vec<String> = look.bands.iter().filter(|b| **b >= n).map(|b| b.saturating_add(1).to_string()).collect();
        if !past.is_empty() {
            return Some(format!("its address asks for band(s) {} (from 1), which it hasn't ({n} band(s)): {own}", past.join(", ")));
        }
        // An address written by hand: `map.setTiles` takes one band or three.
        (!matches!(look.bands.len(), 0 | 1 | 3))
            .then(|| format!("its address asks for {} bands; one is drawn in grey, three as red, green and blue: {own}", look.bands.len()))
    }

    /// A style for a layer whose pixels haven't arrived (its own look replaces it when they do).
    pub fn placeholder() -> RasterStyle {
        RasterStyle {
            renderer: RasterRenderer::Stretch { band: 0, ramp: Ramp::gray(), invert: false, stops: None },
            stretch: Stretch::default(),
            dra: false,
            resampling: Resampling::Nearest,
            brightness: 0.0,
            contrast: 0.0,
            gamma: 1.0,
            rotation: 0.0,
            mask: RasterMask::default(),
            curve: ToneCurve::default(),
        }
    }

    /// Whether the style holds values of the raster's own (fixed bounds, classes, a mask), or
    /// lights them as heights: what draws otherwise when the values are the other way round. A
    /// stretch worked out from the pixels draws the same ([`Normalizer::drawn`]).
    pub fn names_values(&self) -> bool {
        !matches!(self.renderer, RasterRenderer::Stretch { stops: None, .. } | RasterRenderer::Rgb { .. })
            || matches!(self.stretch, Stretch::Custom { .. })
            || self.mask != RasterMask::default()
    }

    /// The initial style follows the file's colour table or RGB interpretation. Grey rasters
    /// use RGB for exactly three bands, black and white for one-bit imagery, unique values
    /// for a few categories, or a grey stretch of the first band. New file layers can choose
    /// an RGB mapping from their metadata.
    pub fn default_for(r: &Raster) -> RasterStyle {
        RasterStyle::default_with(r, &RasterDefaults::default())
    }

    /// The default look, with `d` for a single band of continuous values in place of the grey
    /// stretch.
    pub fn default_with(r: &Raster, d: &RasterDefaults) -> RasterStyle {
        let byte_rgb = r.data_type == "UInt8";
        let (renderer, stretch) = match (&r.color, r.sample_bits) {
            (ColorHint::Palette(_), _) => (RasterRenderer::colormap(), Stretch::None),
            (ColorHint::Rgb { .. }, _) if r.band_count() >= 3 => {
                (RasterRenderer::Rgb { red: 0, green: 1, blue: 2 }, if byte_rgb { Stretch::None } else { Stretch::default() })
            }
            (ColorHint::Gray, _) if r.band_count() == 3 => (RasterRenderer::Rgb { red: 0, green: 1, blue: 2 }, Stretch::default()),
            // One-bit grey is black and white, including a scan warped with alpha. Two- and
            // four-bit grey can be classifications, so they keep the usual default below.
            (ColorHint::Gray, Some(1)) if r.band_count() == 1 => {
                (RasterRenderer::Stretch { band: 0, ramp: Ramp::gray(), invert: false, stops: None }, Stretch::MinMax)
            }
            (ColorHint::GrayAlpha, Some(1)) if r.band_count() == 2 => {
                (RasterRenderer::Stretch { band: 0, ramp: Ramp::gray(), invert: false, stops: None }, Stretch::MinMax)
            }
            _ => match r.bands.first().and_then(|b| b.stats.categories.as_ref()).filter(|c| c.len() <= 16 && r.data_type.contains("Int")) {
                Some(_) => (unique_values(r, 0, Ramp::Harbour), Stretch::None),
                None => (RasterRenderer::Stretch { band: 0, ramp: d.ramp.clone(), invert: d.invert, stops: None }, d.stretch),
            },
        };
        let continuous = matches!(renderer, RasterRenderer::Stretch { .. });
        RasterStyle {
            renderer,
            stretch,
            dra: false,
            resampling: if continuous { d.resampling } else { Resampling::Nearest },
            brightness: 0.0,
            contrast: 0.0,
            gamma: 1.0,
            rotation: 0.0,
            mask: RasterMask::default(),
            curve: ToneCurve::default(),
        }
    }

    /// Sets one raster class's colour and/or legend label (#889): by `value` for Unique Values
    /// and Colormap, or by `index` (0 = lowest) for Classify. Returns the class's colour and
    /// legend label as they now are.
    pub fn set_class_style(
        &mut self,
        raster: Option<&Raster>,
        masked_stats: Option<&BandStats>,
        class: &ClassRef,
        color: Option<Rgba>,
        label: Option<&str>,
    ) -> Result<(Rgba, String), String> {
        let label = label.map(normalize_label);
        match (&mut self.renderer, class) {
            (RasterRenderer::UniqueValues { band, values, class_labels, .. }, ClassRef::Value(raw)) => {
                let i = find_unique_value(values, raw).ok_or_else(|| format!("no class with the value '{raw}'"))?;
                let (val, entry_color) = values.get_mut(i).ok_or_else(|| format!("no class with the value '{raw}'"))?;
                let val = *val;
                if let Some(c) = color {
                    *entry_color = c;
                }
                let current_color = *entry_color;
                let key = RasterRenderer::exact_value_key(val);
                let default_label =
                    raster.and_then(|r| r.bands.get(*band)).and_then(|b| b.class_name(val)).map_or_else(|| fmt_num(val), str::to_owned);
                match label {
                    Some(t) if t.is_empty() || t == default_label => {
                        class_labels.remove(&key);
                    }
                    Some(t) => {
                        class_labels.insert(key.clone(), t);
                    }
                    None => {}
                }
                let current_label = class_labels.get(&key).cloned().unwrap_or(default_label);
                Ok((current_color, current_label))
            }
            (RasterRenderer::UniqueValues { .. }, ClassRef::Index(_)) => {
                Err("Unique Values classes are named by their value, not by number".into())
            }
            (RasterRenderer::UniqueValues { .. }, ClassRef::Other) => Err("raster Unique Values has no <all other values> class".into()),
            (RasterRenderer::Colormap { class_labels, class_colors }, ClassRef::Value(raw)) => {
                let r = raster.ok_or("the raster's data hasn't loaded yet")?;
                let ColorHint::Palette(p) = &r.color else {
                    return Err("the raster has no colour table".into());
                };
                let (idx, val) =
                    parse_colormap_index(raw, p.len()).ok_or_else(|| format!("no class with the value '{raw}' in the colour table"))?;
                let base = Rgba(*p.get(idx).ok_or_else(|| format!("no class with the value '{raw}' in the colour table"))?);
                if let Some(c) = color {
                    if c == base {
                        class_colors.remove(&idx);
                    } else {
                        class_colors.insert(idx, c);
                    }
                }
                let current_color = class_colors.get(&idx).copied().unwrap_or(base);
                let default_label = r.bands.first().and_then(|b| b.class_name(val)).map_or_else(|| fmt_num(val), str::to_owned);
                match label {
                    Some(t) if t.is_empty() || t == default_label => {
                        class_labels.remove(&idx);
                    }
                    Some(t) => {
                        class_labels.insert(idx, t);
                    }
                    None => {}
                }
                let current_label = class_labels.get(&idx).cloned().unwrap_or(default_label);
                Ok((current_color, current_label))
            }
            (RasterRenderer::Colormap { .. }, ClassRef::Index(_)) => Err("Colormap classes are named by their value, not by number".into()),
            (RasterRenderer::Colormap { .. }, ClassRef::Other) => Err("Colormap has no <all other values> class".into()),
            (RasterRenderer::Classify { band, method, ramp, breaks, class_labels, class_colors, .. }, ClassRef::Index(i)) => {
                let n = breaks.len();
                let hi = *breaks.get(*i).ok_or_else(|| format!("no class {i}: this renderer has {n} (0 to {})", n.saturating_sub(1)))?;
                let lo = if *i == 0 {
                    masked_stats.or_else(|| raster.and_then(|r| r.bands.get(*band)).map(|b| &b.stats)).map(|s| s.min).unwrap_or(0.0)
                } else {
                    breaks.get(*i - 1).copied().unwrap_or(0.0)
                };
                let default_color = ramp.pick(*i, n);
                if let Some(c) = color {
                    if c == default_color {
                        class_colors.remove(i);
                    } else {
                        class_colors.insert(*i, c);
                    }
                }
                let current_color = class_colors.get(i).copied().unwrap_or(default_color);
                let default_label = classify_range(*method, *i, lo, hi);
                match label {
                    Some(t) if t.is_empty() || t == default_label => {
                        class_labels.remove(i);
                    }
                    Some(t) => {
                        class_labels.insert(*i, t);
                    }
                    None => {}
                }
                let current_label = class_labels.get(i).cloned().unwrap_or(default_label);
                Ok((current_color, current_label))
            }
            (RasterRenderer::Classify { .. }, _) => Err("Classify classes are numbered from 0, the lowest".into()),
            _ => Err("only Unique Values, Colormap and Classify raster layers have classes to style".into()),
        }
    }

    /// Flips a Stretch's colour scheme end for end (#1355). Returns false for other renderers.
    pub fn invert_ramp(&mut self) -> bool {
        match &mut self.renderer {
            // Stops have no direction to turn round.
            RasterRenderer::Stretch { invert, stops: None, .. } => {
                *invert = !*invert;
                true
            }
            _ => false,
        }
    }

    /// Recolours with a colour scheme, which takes over from stops (#4002).
    pub fn set_ramp(&mut self, ramp: Ramp) {
        match &mut self.renderer {
            RasterRenderer::Stretch { ramp: r, stops, .. } => {
                *r = ramp;
                *stops = None;
            }
            RasterRenderer::Classify { ramp: r, class_colors, .. } => {
                *r = ramp;
                class_colors.clear();
            }
            // A ramp colours the relief, which tones would too: they go (#3997).
            RasterRenderer::ShadedRelief { ramp: r, tones, stops, .. } => {
                *r = Some(ramp);
                (*tones, *stops) = (None, None);
            }
            RasterRenderer::UniqueValues { ramp: r, values, .. } => {
                let n = values.len();
                for (i, (_, c)) in values.iter_mut().enumerate() {
                    *c = ramp.pick(i, n);
                }
                *r = ramp;
            }
            RasterRenderer::Rgb { .. } | RasterRenderer::Colormap { .. } => {}
        }
    }

    /// Brings the stretch's percentages or deviations, the brightness, the contrast and the gamma
    /// into the ranges their commands take, giving those it changed (a file can hold any number,
    /// #4577): a Percent Clip whose two cuts meet, or a negative `n`, would draw every cell alike.
    pub fn bring_into_range(&mut self) -> Vec<BroughtIn> {
        let mut changed = Vec::new();
        self.stretch.bring_into_range(&mut changed);
        Ranged::Brightness.bring(&mut self.brightness, &mut changed);
        Ranged::Contrast.bring(&mut self.contrast, &mut changed);
        Ranged::Gamma.bring(&mut self.gamma, &mut changed);
        changed
    }

    /// Keeps band numbers inside the raster and replaces an unavailable Colormap renderer
    /// (after the source changes), preserving the other symbology settings.
    pub fn repair(&mut self, r: &Raster) {
        let last = r.band_count().saturating_sub(1);
        match &mut self.renderer {
            RasterRenderer::Stretch { band, .. }
            | RasterRenderer::Classify { band, .. }
            | RasterRenderer::UniqueValues { band, .. }
            | RasterRenderer::ShadedRelief { band, .. } => *band = (*band).min(last),
            RasterRenderer::Rgb { red, green, blue } => {
                for b in [red, green, blue] {
                    *b = (*b).min(last);
                }
            }
            RasterRenderer::Colormap { .. } => {
                if !matches!(r.color, ColorHint::Palette(_)) {
                    self.renderer = RasterStyle::default_for(r).renderer;
                }
            }
        }
    }
}

/// Converts a non-negative whole-number pixel value into a palette index.
fn exact_palette_index(v: f64) -> Option<usize> {
    if !v.is_finite() || v < 0.0 || v.fract() != 0.0 || v > usize::MAX as f64 {
        return None;
    }
    let idx = v as usize;
    ((idx as f64) == v).then_some(idx)
}

/// Finds a Unique Values entry matching `raw` by exact float value (never by lossy display text).
fn find_unique_value(values: &[(f64, Rgba)], raw: &str) -> Option<usize> {
    let trimmed = raw.trim();
    if let Some(i) = values.iter().position(|(v, _)| RasterRenderer::exact_value_key(*v) == trimmed) {
        return Some(i);
    }
    let parsed = trimmed.parse::<f64>().ok().filter(|v| v.is_finite())?;
    let norm = if parsed == 0.0 { 0.0 } else { parsed };
    values.iter().position(|(v, _)| *v == norm || *v == f64::from(norm as f32))
}

/// Parses a non-negative whole-number palette index within `0..palette_len`.
fn parse_colormap_index(raw: &str, palette_len: usize) -> Option<(usize, f64)> {
    let trimmed = raw.trim();
    let parsed = trimmed.parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0 && v.fract() == 0.0)?;
    let norm = if parsed == 0.0 { 0.0 } else { parsed };
    let idx = exact_palette_index(norm)?;
    (idx < palette_len).then_some((idx, norm))
}

fn sorted_sample_masked(r: &Raster, band: usize, max: usize, mask: &RasterMask) -> Vec<f64> {
    let Some(b) = r.bands.get(band) else { return Vec::new() };
    let step = (b.data.len() / max.max(1)).max(1);
    let mut v: Vec<f64> = b.data.iter().step_by(step).filter(|v| r.is_valid(**v) && !mask.hides(**v)).map(|v| *v as f64).collect();
    v.sort_by(|a, b| a.total_cmp(b));
    v
}

/// A Classify renderer with `classes` breaks.
pub fn classify(r: &Raster, band: usize, classes: usize, method: ClassMethod, ramp: Ramp) -> RasterRenderer {
    classify_masked(r, band, classes, method, ramp, &RasterMask::default())
}

/// [`classify`] over the pixels `mask` leaves.
pub fn classify_masked(r: &Raster, band: usize, classes: usize, method: ClassMethod, ramp: Ramp, mask: &RasterMask) -> RasterRenderer {
    let sorted = sorted_sample_masked(r, band, 50_000, mask);
    let classes = classes.clamp(1, 32);
    RasterRenderer::Classify {
        band,
        method,
        ramp,
        breaks: class_breaks(&sorted, classes, method),
        classes,
        class_labels: BTreeMap::new(),
        class_colors: BTreeMap::new(),
    }
}

/// A Classify renderer on class bounds typed by hand (#4074): the classes' upper bounds, sorted
/// and each once, closed by the band's largest value when they stop short of it, so every pixel
/// has a class. At most 32 classes, that one included. Pixels are held as `f32`, so each bound is
/// taken at the `f32` nearest it: a pixel of 0.1 then falls in the class "≤ 0.1", as the legend
/// says, and not in the next one. A bound beyond `f32`'s range is refused.
pub fn classify_manual(r: &Raster, band: usize, breaks: &[f64], ramp: Ramp) -> Result<RasterRenderer, String> {
    if let Some(far) = breaks.iter().find(|b| b.abs() > f64::from(f32::MAX)) {
        return Err(format!("manual break {far:e} is beyond a raster's values (at most {:e} either way)", f32::MAX));
    }
    let typed: Vec<f64> = breaks.iter().map(|b| f64::from(*b as f32)).collect();
    // The band's statistics, which a raster read in place may take from an overview: a pixel past
    // their largest value is drawn in the last class, as with the other methods.
    let top = r.bands.get(band).map(|b| &b.stats).filter(|s| s.count > 0).map(|s| s.max).filter(|v| v.is_finite());
    let breaks = crate::symbology::manual_bounds_up_to(&typed, f64::is_finite, top, 32, "Classify")?;
    Ok(RasterRenderer::Classify {
        band,
        method: ClassMethod::Manual,
        ramp,
        classes: breaks.len(),
        breaks,
        class_labels: BTreeMap::new(),
        class_colors: BTreeMap::new(),
    })
}

/// A Classify class's legend label when it has none of its own: its range, from `lo` (the band's
/// smallest value for the first class, else the bound before) to its bound `hi`. A manual first
/// class reads "≤ hi": its bound is typed, so the band's smallest value may lie above it.
pub fn classify_range(method: ClassMethod, i: usize, lo: f64, hi: f64) -> String {
    if method == ClassMethod::Manual && i == 0 { format!("≤ {}", fmt_num(hi)) } else { format!("{} – {}", fmt_num(lo), fmt_num(hi)) }
}

/// A Unique Values renderer over a band's distinct whole numbers (at most [`MAX_UNIQUE_VALUES`]).
pub fn unique_values(r: &Raster, band: usize, ramp: Ramp) -> RasterRenderer {
    let cats = r.bands.get(band).and_then(|b| b.stats.categories.clone()).unwrap_or_default();
    let n = cats.len().min(MAX_UNIQUE_VALUES);
    let values = cats.into_iter().take(n).enumerate().map(|(i, v)| (v, ramp.pick(i, n))).collect();
    RasterRenderer::UniqueValues { band, ramp, values, class_labels: BTreeMap::new() }
}

/// Maps a band's values to 0–1 for a stretch.
#[derive(Clone, Debug)]
pub struct Normalizer {
    pub lo: f64,
    pub hi: f64,
    /// Cumulative histogram (0–1) for histogram equalisation, over `lo`..`hi`.
    cdf: Option<Vec<f64>>,
}

impl Normalizer {
    pub fn new(stretch: Stretch, s: &BandStats, data_type: &str) -> Normalizer {
        Normalizer::for_channel(stretch, 0, s, data_type)
    }

    /// The normaliser of renderer channel `channel` (red 0, green 1, blue 2): the same as
    /// [`Normalizer::new`], but a custom stretch with bounds per channel uses that channel's.
    pub fn for_channel(stretch: Stretch, channel: usize, s: &BandStats, data_type: &str) -> Normalizer {
        let (lo, hi) = match stretch {
            Stretch::None if data_type == "UInt8" => (0.0, 255.0),
            Stretch::None | Stretch::MinMax | Stretch::HistogramEqualize => (s.min, s.max),
            // Fixed bounds ignore the statistics, so DRA's view statistics don't move them.
            Stretch::Custom { min, max, bands } => match bands.as_ref().and_then(|b| b.get(channel)) {
                Some([lo, hi]) => (*lo, *hi),
                None => (min, max),
            },
            Stretch::PercentClip { low, high } => (s.percentile(low), s.percentile(100.0 - high)),
            Stretch::StandardDeviation { n } => ((s.mean - n * s.std_dev).max(s.min), (s.mean + n * s.std_dev).min(s.max)),
        };
        let cdf = (stretch == Stretch::HistogramEqualize && !s.histogram.is_empty()).then(|| {
            let total: u64 = s.histogram.iter().sum::<u64>().max(1);
            let mut acc = 0u64;
            s.histogram
                .iter()
                .map(|c| {
                    acc += c;
                    acc as f64 / total as f64
                })
                .collect()
        });
        let (lo, hi) = if lo.is_finite() && hi.is_finite() { (lo, hi) } else { (0.0, 1.0) };
        Normalizer { lo, hi, cdf }
    }

    /// The normaliser `style` draws `r`'s channel `channel` with, from its band's statistics `s`.
    /// Where 0 is white ([`Raster::white_is_zero`]) a stretch's ramp is turned round, and so is
    /// what isn't alike at both ends, so it draws as it would the values mirrored: a percent clip's
    /// low end is the dark one, and equalization counts from the top.
    pub fn drawn(style: &RasterStyle, r: &Raster, channel: usize, s: &BandStats) -> Normalizer {
        let mut n = Normalizer::for_channel(style.stretch, channel, s, &r.data_type);
        // A blank low-bit picture still reaches black or white. Keep MinMax in its saved style
        // so reopening a MinIsWhite file doesn't mistake the default for pre-0.10 custom bounds.
        // A constant outside the sample range (an edited or derived raster keeps the file's
        // sample bits) isn't one of its levels, so it keeps the plain stretch.
        if style.stretch == Stretch::MinMax
            && let Some(bits @ (1 | 2 | 4)) = r.sample_bits
        {
            let top = f64::from((1u32 << bits) - 1);
            if !s.min.is_finite() || !s.max.is_finite() || (s.min == s.max && (0.0..=top).contains(&s.min)) {
                (n.lo, n.hi) = (0.0, top);
            }
        }
        if !r.white_is_zero || !matches!(style.renderer, RasterRenderer::Stretch { .. }) {
            return n;
        }
        if matches!(style.stretch, Stretch::PercentClip { .. }) {
            // From the statistics of the values mirrored about 0: a percentile counts up from the
            // low end, so one counted down isn't another percentage counted up where values tie.
            let mirrored = BandStats {
                min: -s.max,
                max: -s.min,
                mean: -s.mean,
                histogram: s.histogram.iter().rev().copied().collect(),
                categories: None,
                ..*s
            };
            let m = Normalizer::for_channel(style.stretch, channel, &mirrored, &r.data_type);
            (n.lo, n.hi) = (-m.hi, -m.lo);
        }
        if let Some(cdf) = &mut n.cdf {
            // The share of the cells below each bin, not up to it.
            cdf.rotate_right(1);
            if let Some(first) = cdf.first_mut() {
                *first = 0.0;
            }
        }
        n
    }

    /// `v` scaled to 0–1 (clamped).
    pub fn t(&self, v: f64) -> f64 {
        let span = self.hi - self.lo;
        let x = if span > 0.0 { (v - self.lo) / span } else { 0.5 };
        let x = x.clamp(0.0, 1.0);
        match &self.cdf {
            Some(cdf) if !cdf.is_empty() => {
                let i = (x * (cdf.len() - 1) as f64).round() as usize;
                cdf.get(i.min(cdf.len() - 1)).copied().unwrap_or(x)
            }
            _ => x,
        }
    }
}

/// Brightness, contrast and gamma as a lookup table on 0–255 channel values.
pub fn enhancement_lut(brightness: f64, contrast: f64, gamma: f64) -> [u8; 256] {
    let mut lut = [0u8; 256];
    let b = brightness.clamp(-100.0, 100.0) / 100.0 * 255.0;
    let c = contrast.clamp(-100.0, 100.0) / 100.0;
    let k = if c >= 0.0 { 1.0 + c * 3.0 } else { 1.0 + c };
    let g = if gamma.is_finite() { gamma.clamp(0.1, 10.0) } else { 1.0 };
    for (i, out) in lut.iter_mut().enumerate() {
        let x = ((i as f64 - 127.5) * k + 127.5 + b).clamp(0.0, 255.0) / 255.0;
        *out = (x.powf(1.0 / g) * 255.0).round().clamp(0.0, 255.0) as u8;
    }
    lut
}

/// Colours pixel values for one draw of a raster layer.
pub struct Colorizer<'a> {
    style: &'a RasterStyle,
    norms: Vec<Normalizer>,
    /// Each band's byte for the whole values 0–255 (8-bit images), looked up instead of computed.
    bytes: Vec<[u8; 256]>,
    /// Each output channel's (red, green, blue) brightness, contrast and gamma, then its tone
    /// curve (#3148).
    lut: [[u8; 256]; 3],
    plain: bool,
    /// Stretch/relief colours indexed by the input whole numbers 0–255, or Classify's colours.
    /// Indexing by the input keeps the fast path exact even with narrow custom ramp stops.
    ramp_lut: Vec<[u8; 4]>,
    ramp_invert: bool,
    palette: &'a [[u8; 4]],
    /// A Shaded Relief's coloured light (#3772): the sun's tint and the sky's ([`light_tint`]), when
    /// either is set. None draws as white light, today's pixels.
    tint: Option<([f64; 3], [f64; 3])>,
}

impl<'a> Colorizer<'a> {
    /// `view_stats` are statistics of the pixels in view, one per renderer band, for DRA.
    pub fn new(style: &'a RasterStyle, r: &'a Raster, view_stats: Option<&[BandStats]>) -> Colorizer<'a> {
        let bands = style.renderer.bands();
        let norms: Vec<Normalizer> = bands
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let s = view_stats.and_then(|v| v.get(i)).or_else(|| r.bands.get(*b).map(|b| &b.stats));
                s.map(|s| Normalizer::drawn(style, r, i, s)).unwrap_or(Normalizer { lo: 0.0, hi: 1.0, cdf: None })
            })
            .collect();
        let ramp_invert = matches!(&style.renderer, RasterRenderer::Stretch { invert, .. } if *invert != r.white_is_zero);
        let ramp_lut = match &style.renderer {
            r if let Some(stops) = r.stops() => (0..=255u8).map(|i| stops.color(f32::from(i)).0).collect(),
            RasterRenderer::Stretch { ramp, .. } | RasterRenderer::ShadedRelief { ramp: Some(ramp), .. } => norms
                .first()
                .map(|n| {
                    (0..256)
                        .map(|i| {
                            let t = n.t(f64::from(i));
                            ramp.at(if ramp_invert { 1.0 - t } else { t }).0
                        })
                        .collect()
                })
                .unwrap_or_default(),
            // Each class's colour once, not once a cell: past a qualitative ramp's stops a colour
            // is worked out in OKLab (`Ramp::pick`), with hand-edited overrides applied (#889).
            // (No breaks draw every cell in the first colour, as before.)
            RasterRenderer::Classify { breaks, .. } => {
                (0..breaks.len().max(1)).filter_map(|k| style.renderer.classify_color(k).map(|c| c.0)).collect()
            }
            _ => Vec::new(),
        };
        let palette = match &r.color {
            ColorHint::Palette(p) => p.as_slice(),
            _ => &[],
        };
        let plain = style.brightness == 0.0 && style.contrast == 0.0 && (style.gamma - 1.0).abs() < 1e-9 && style.curve.is_identity();
        let bytes = norms.iter().map(|n| std::array::from_fn(|i| Self::normalize(n, i as f32))).collect();
        let tint = match &style.renderer {
            // White light, set or not, takes the plain arithmetic: `#FFFFFF` draws as `null` does.
            RasterRenderer::ShadedRelief { sun_color, shadow_color, .. } => {
                Some((light_tint(*sun_color), light_tint(*shadow_color))).filter(|(sun, sky)| *sun != [1.0; 3] || *sky != [1.0; 3])
            }
            _ => None,
        };
        let lut = style.drawn_luts();
        Colorizer { style, norms, bytes, lut, plain, ramp_lut, ramp_invert, palette, tint }
    }

    fn normalize(n: &Normalizer, v: f32) -> u8 {
        (n.t(v as f64) * 255.0).round() as u8
    }

    fn byte(&self, band: usize, v: f32) -> u8 {
        if (0.0..=255.0).contains(&v)
            && v.fract() == 0.0
            && let Some(b) = self.bytes.get(band).and_then(|l| l.get(v as usize))
        {
            return *b;
        }
        self.norms.get(band).map(|n| Self::normalize(n, v)).unwrap_or(0)
    }

    /// Sample before rounding to output colour channels (#3024). A colour grid indexed by a
    /// rounded stretch position loses stops closer than 1/255; only actual byte inputs are cached.
    /// Stops (#4002) give the colour from the value itself, without the stretch.
    fn ramp_color(&self, ramp: &Ramp, stops: Option<&RasterStops>, v: f32) -> Option<[u8; 4]> {
        if (0.0..=255.0).contains(&v) && v.fract() == 0.0 {
            return self.ramp_lut.get(v as usize).copied();
        }
        if let Some(stops) = stops {
            return Some(stops.color(v).0);
        }
        let t = self.norms.first()?.t(f64::from(v));
        Some(ramp.at(if self.ramp_invert { 1.0 - t } else { t }).0)
    }

    fn enhance(&self, c: [u8; 4]) -> [u8; 4] {
        if self.plain {
            return c;
        }
        let l = |k: usize, x: u8| self.lut.get(k).and_then(|t| t.get(x as usize)).copied().unwrap_or(x);
        [l(0, c[0]), l(1, c[1]), l(2, c[2]), c[3]]
    }

    /// The colour of a pixel from its renderer band values (`NaN` = no data), or `None` for
    /// transparent. `hillshade` (0–255) is used by Shaded Relief.
    pub fn color(&self, vals: &[f32], hillshade: Option<u8>) -> Option<[u8; 4]> {
        self.color_lit(vals, hillshade, None, None, None)
    }

    /// [`Colorizer::color`], with Shaded Relief's ambient light scaled by `sky` (0–255, the
    /// share of it the sky a cell sees leaves, see [`RasterRenderer::ShadedRelief`]'s `sky`),
    /// `fill` (0–255, a share of the colour) added for its fill light (its `fill`), and its colour
    /// moved `rock` (0–255) of the way to its rock colour (its `rock`, see [`Rock::share`]).
    pub fn color_lit(&self, vals: &[f32], hillshade: Option<u8>, sky: Option<u8>, fill: Option<u8>, rock: Option<u8>) -> Option<[u8; 4]> {
        self.unmasked(vals, |vals| self.paint(vals, hillshade, sky, fill, rock, true))
    }

    /// The colour a colour bar shows for `vals` lit by `hillshade`: [`Colorizer::color`]'s, but a
    /// Shaded Relief's aerial perspective (#3141) only hazes it, without pulling its light toward
    /// flat ground's: that lowers the shading's contrast, it isn't a colour of the ramp.
    pub fn key_color(&self, vals: &[f32], hillshade: Option<u8>) -> Option<[u8; 4]> {
        self.unmasked(vals, |vals| self.paint(vals, hillshade, None, None, None, false))
    }

    /// `paint` of `vals`, its masked values as no data.
    fn unmasked(&self, vals: &[f32], paint: impl Fn(&[f32]) -> Option<[u8; 4]>) -> Option<[u8; 4]> {
        // The renderer masks values as it samples them (they arrive as NaN); this is for other callers.
        let mask = &self.style.mask;
        if mask.is_empty() || !vals.iter().any(|v| mask.hides(*v)) {
            return paint(vals);
        }
        // Masked values are no data. The renderer bands are at most three.
        let mut kept = [f32::NAN; 3];
        for (k, v) in kept.iter_mut().zip(vals) {
            if !mask.hides(*v) {
                *k = *v;
            }
        }
        paint(kept.get(..vals.len().min(3)).unwrap_or(&kept))
    }

    /// `pull`: whether aerial perspective pulls the light toward flat ground's (see
    /// [`Colorizer::key_color`]).
    fn paint(
        &self,
        vals: &[f32],
        hillshade: Option<u8>,
        sky: Option<u8>,
        fill: Option<u8>,
        rock: Option<u8>,
        pull: bool,
    ) -> Option<[u8; 4]> {
        let v0 = *vals.first()?;
        let c = match &self.style.renderer {
            RasterRenderer::Rgb { .. } => {
                if vals.iter().take(3).all(|v| v.is_nan()) {
                    return None;
                }
                let g = |i: usize| vals.get(i).filter(|v| !v.is_nan()).map(|v| self.byte(i, *v)).unwrap_or(0);
                [g(0), g(1), g(2), 255]
            }
            _ if v0.is_nan() => return None,
            RasterRenderer::Stretch { ramp, stops, .. } => self.ramp_color(ramp, stops.as_ref(), v0)?,
            RasterRenderer::Classify { breaks, .. } => {
                let k = breaks.iter().position(|b| v0 as f64 <= *b).unwrap_or(breaks.len().saturating_sub(1));
                *self.ramp_lut.get(k)?
            }
            RasterRenderer::UniqueValues { values, .. } => {
                let i = values.binary_search_by(|(v, _)| v.total_cmp(&(v0 as f64))).ok()?;
                values.get(i)?.1.0
            }
            RasterRenderer::Colormap { class_colors, .. } => {
                let i = v0 as i64;
                if i < 0 {
                    return None;
                }
                let idx = i as usize;
                let base = *self.palette.get(idx)?;
                if class_colors.is_empty() { base } else { self.style.renderer.colormap_color(idx, Rgba(base)).0 }
            }
            RasterRenderer::ShadedRelief {
                ramp, rock: steep, azimuth, altitude, ambient: setting, balanced, aerial, tones, stops, ..
            } => {
                let h = hillshade.unwrap_or(180) as f64 / 255.0;
                let base = match (ramp, stops) {
                    (_, Some(stops)) => stops.color(v0).0,
                    (Some(ramp), None) => self.ramp_color(ramp, None, v0)?,
                    (None, None) => [255, 255, 255, 255],
                };
                // Steep ground first takes on the rock colour; the light then shades either.
                let base = match (steep, rock) {
                    (Some(steep), Some(share)) if share > 0 => Rgba(base).lerp(steep.color.with_alpha(255), f64::from(share) / 255.0).0,
                    _ => base,
                };
                // Multiply the tint by the hillshade, keeping some ambient light (less of it where
                // the terrain hides part of the sky), and adding the fill light on its own.
                let share = relief_ambient(*setting, *balanced);
                let a = share * sky.map_or(1.0, |s| f64::from(s) / 255.0);
                let f = fill.map_or(0.0, |f| f64::from(f) / 255.0);
                // Flat ground's hillshade, rounded as the hillshade is: 0 for a sun on the horizon,
                // which lights no flat ground to balance against, so that is lit as unbalanced.
                let flat = (255.0 * altitude.clamp(0.0, 90.0).to_radians().sin()).round();
                let light = |h: f64| {
                    if *balanced && flat > 0.0 {
                        // The sun's light over its value on flat ground: flat ground keeps the
                        // ramp's colour, slopes facing the sun brighten.
                        (a + (1.0 - share) * h * 255.0 / flat).min(BALANCED_MAX)
                    } else {
                        a + (1.0 - share) * h
                    }
                };
                let lit = light(h);
                // Aerial perspective (#3141): low ground's light is pulled toward flat ground's,
                // which lowers its contrast, and its colour mixed toward a light haze.
                let k = aerial_share(*aerial, f64::from(self.byte(0, v0)) / 255.0);
                // Tones (#3997): a grey relief's colour comes from where its light falls between
                // flat ground's and the brightest light the relief gives, not from multiplying
                // white by it. Flat ground's light is that of an open sky (no cell's own sky, no
                // fill light), so flat ground in the open is exactly the flat tone.
                if let (Some(tones), None) = (tones, ramp) {
                    // Flat ground's shade is the hillshade's own (cos of the zenith), which can
                    // round a step from `flat` (sin of the altitude) at 30°: that shade is lit as
                    // `flat` is, so flat ground is exactly the flat tone at any altitude.
                    let flat_shade = hillshade_of_flat_ground(*azimuth, *altitude);
                    let lit = if hillshade == Some(flat_shade) { light(flat / 255.0) } else { lit };
                    let lit = if k > 0.0 && pull { lit + (light(flat / 255.0) - lit) * AERIAL_LIGHT * k } else { lit };
                    let flat_light = if *balanced && flat > 0.0 {
                        (share + (1.0 - share) * 1.0).min(BALANCED_MAX)
                    } else {
                        share + (1.0 - share) * (flat / 255.0)
                    };
                    // The brightest light an open sky and a full hillshade give, which is less
                    // than the balanced light's cap when the sun is high.
                    let max_light = if *balanced && flat > 0.0 { (share + (1.0 - share) * 255.0 / flat).min(BALANCED_MAX) } else { 1.0 };
                    let c = tones.colour(lit + f, flat_light, max_light);
                    // Steep ground takes on the rock colour by its share, as it does the ramp's.
                    let c = match (steep, rock) {
                        (Some(steep), Some(share)) if share > 0 => {
                            Rgba([c[0], c[1], c[2], 255]).lerp(steep.color.with_alpha(255), f64::from(share) / 255.0).0
                        }
                        _ => [c[0], c[1], c[2], 255],
                    };
                    let haze = if k > 0.0 { AERIAL_MIX * k } else { 0.0 };
                    let m = |v: u8| (f64::from(v) + (AERIAL_HAZE - f64::from(v)) * haze).round().clamp(0.0, 255.0) as u8;
                    return Some(self.enhance([m(c[0]), m(c[1]), m(c[2]), 255]));
                }
                // Coloured light (#3772): the direct light (all of the light above the ambient,
                // after the balanced light's cap and the aerial pull) tinted by the sun, the ambient
                // and fill light by the sky. White light takes the plain arithmetic below.
                if let Some((sun_tint, sky_tint)) = self.tint {
                    let lit = if k > 0.0 && pull { lit + (light(flat / 255.0) - lit) * AERIAL_LIGHT * k } else { lit };
                    let (ambient, direct) = (a, lit - a);
                    let haze = if k > 0.0 { AERIAL_MIX * k } else { 0.0 };
                    let lit = |i: usize| {
                        let (to_sun, to_sky) = (sun_tint.get(i).copied().unwrap_or(1.0), sky_tint.get(i).copied().unwrap_or(1.0));
                        let c = f64::from(base.get(i).copied().unwrap_or(255));
                        (c * (ambient * to_sky + direct * to_sun + f * to_sky)).max(0.0)
                    };
                    let v = within_white([lit(0), lit(1), lit(2)]);
                    let m = |v: f64| (v + (AERIAL_HAZE - v) * haze).round().clamp(0.0, 255.0) as u8;
                    return Some(self.enhance([m(v[0]), m(v[1]), m(v[2]), 255]));
                }
                if k > 0.0 {
                    let lit = if pull { lit + (light(flat / 255.0) - lit) * AERIAL_LIGHT * k } else { lit };
                    let haze = AERIAL_MIX * k;
                    let m = |c: u8| {
                        let v = (c as f64 * (lit + f)).clamp(0.0, 255.0);
                        (v + (AERIAL_HAZE - v) * haze).round().clamp(0.0, 255.0) as u8
                    };
                    [m(base[0]), m(base[1]), m(base[2]), 255]
                } else {
                    let m = |c: u8| (c as f64 * (lit + f)).round().clamp(0.0, 255.0) as u8;
                    [m(base[0]), m(base[1]), m(base[2]), 255]
                }
            }
        };
        (c[3] > 0).then(|| self.enhance(c))
    }
}

/// A colour lit past white on some channel (a saturated light's factor is well above 1: blue's for
/// `#0000FF` is about 14) brought within 0 to 255 by pulling it toward the grey of its own Rec. 709
/// luminance, as far as needed and no further, so it keeps its brightness where clipping each
/// channel would lose it (#3772). A colour brighter than white is white, as white light clips it:
/// where the light is brightest, a strongly coloured sun washes out to white, since brightness is
/// kept before hue (`#0000FF` in full sun on a white relief is white, at hillshade 200 a pale blue).
fn within_white(v: [f64; 3]) -> [f64; 3] {
    let most = v[0].max(v[1]).max(v[2]);
    if most <= 255.0 {
        return v;
    }
    let y = 0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2];
    if y >= 255.0 {
        return [255.0; 3];
    }
    let t = (255.0 - y) / (most - y);
    v.map(|c| (y + (c - y) * t).clamp(0.0, 255.0))
}

/// Most cells [`RasterStyle::tone_histogram`] reads (128 × 128).
const TONE_HISTOGRAM_CELLS: u64 = 1 << 14;

impl RasterStyle {
    /// What brightness, contrast, gamma and then the tone curve make of each red, green and blue
    /// value, as the map draws it.
    pub fn drawn_luts(&self) -> [[u8; 256]; 3] {
        let enhanced = enhancement_lut(self.brightness, self.contrast, self.gamma);
        self.curve.luts().map(|curve| enhanced.map(|x| curve.get(x as usize).copied().unwrap_or(x)))
    }

    /// A colour as the map draws it after [`RasterStyle::drawn_luts`]: a legend's class swatch.
    pub fn drawn_color(luts: &[[u8; 256]; 3], c: Rgba) -> Rgba {
        let l = |k: usize, x: u8| luts.get(k).and_then(|t| t.get(x as usize)).copied().unwrap_or(x);
        Rgba([l(0, c.0[0]), l(1, c.0[1]), l(2, c.0[2]), c.0[3]])
    }

    /// The tones the layer draws before its tone curve (#3148), counted over at most about 16,000
    /// cells spread evenly over `r`: for [`Channel::All`] each colour's luma (Rec. 601), otherwise
    /// the channel's own value. A Shaded Relief is lit here by its sun alone, without cast shadows,
    /// sky, fill light or its other effects, so its histogram is close to the drawn one, not equal.
    /// Cells drawn see-through are left out. The composite's tones are those after the red, green
    /// and blue curves, which it is applied after.
    ///
    /// `stats` are the renderer bands' statistics without the masked pixels, as the map is drawn
    /// with ([`RasterLayer::masked_stats`]). With dynamic range adjustment the map stretches the
    /// pixels in view, which this, reading the whole raster, doesn't.
    pub fn tone_histogram(&self, r: &Raster, stats: Option<&[BandStats]>, channel: crate::curve::Channel) -> [u32; 256] {
        let mut counts = [0u32; 256];
        // The input to the curve shown: the composite gets each colour after the channels' own
        // curves, which stay; a channel's curve gets the colour before any.
        let curve = match channel {
            crate::curve::Channel::All => ToneCurve { all: Vec::new(), ..self.curve.clone() },
            _ => ToneCurve::default(),
        };
        let style = RasterStyle { curve, ..self.clone() };
        let colorizer = Colorizer::new(&style, r, stats);
        let (w, h) = (u64::from(r.width), u64::from(r.height));
        if w == 0 || h == 0 {
            return counts;
        }
        // A step each way, so at most 128 × 128 cells are read whatever the raster's shape.
        let side = (TONE_HISTOGRAM_CELLS as f64).sqrt();
        let (step_x, step_y) = ((w as f64 / side).ceil().max(1.0) as i64, (h as f64 / side).ceil().max(1.0) as i64);
        let bands = style.renderer.bands();
        // Cells the map draws see-through (an alpha band's), left out as its statistics leave them.
        let hidden = bands.first().and_then(|&b| r.see_through_cells(b));
        let mut vals = vec![f32::NAN; bands.len()];
        let (cx, cy) = r.cell_size_m();
        let relief = match &style.renderer {
            RasterRenderer::ShadedRelief { band, azimuth, altitude, z_factor, .. } => Some((*band, *azimuth, *altitude, *z_factor)),
            _ => None,
        };
        let mut row = 0i64;
        while row < h as i64 {
            let mut col = 0i64;
            while col < w as i64 {
                if hidden.as_ref().is_some_and(|see_through| see_through(row as usize * w as usize + col as usize)) {
                    col += step_x;
                    continue;
                }
                for (v, &b) in vals.iter_mut().zip(&bands) {
                    *v = r.value(b, col, row).unwrap_or(f32::NAN);
                }
                let shade = relief.and_then(|(b, az, alt, zf)| {
                    let mut z = [0.0f64; 9];
                    let centre = r.value(b, col, row)?;
                    for (k, v) in z.iter_mut().enumerate() {
                        let (dc, dr) = (k as i64 % 3 - 1, k as i64 / 3 - 1);
                        *v = f64::from(r.value(b, col + dc, row + dr).unwrap_or(centre));
                    }
                    Some(hillshade(&z, cx, cy, az, alt, zf))
                });
                if let Some(c) = colorizer.color(&vals, shade).filter(|c| c[3] > 0) {
                    let tone = match channel {
                        crate::curve::Channel::All => {
                            ((u32::from(c[0]) * 299 + u32::from(c[1]) * 587 + u32::from(c[2]) * 114 + 500) / 1000).min(255) as usize
                        }
                        crate::curve::Channel::Red => usize::from(c[0]),
                        crate::curve::Channel::Green => usize::from(c[1]),
                        crate::curve::Channel::Blue => usize::from(c[2]),
                    };
                    if let Some(n) = counts.get_mut(tone) {
                        *n = n.saturating_add(1);
                    }
                }
                col += step_x;
            }
            row += step_y;
        }
        counts
    }
}

/// The slope (degrees) of a 3×3 window of elevations (row by row), from the gradient
/// [`hillshade`] uses: the ground's own, with no Z factor.
pub fn slope(z: &[f64; 9], cell_x: f64, cell_y: f64) -> f64 {
    let (dzdx, dzdy) = horn(z, cell_x, cell_y);
    dzdx.hypot(dzdy).atan().to_degrees()
}

/// The east and south gradients of a 3×3 window of elevations, Horn's method.
fn horn(z: &[f64; 9], cell_x: f64, cell_y: f64) -> (f64, f64) {
    let [a, b, c, d, _, f, g, h, i] = *z;
    let dzdx = ((c + 2.0 * f + i) - (a + 2.0 * d + g)) / (8.0 * cell_x.max(1e-9));
    let dzdy = ((g + 2.0 * h + i) - (a + 2.0 * b + c)) / (8.0 * cell_y.max(1e-9));
    (dzdx, dzdy)
}

/// The hillshade of flat ground for a sun at `azimuth` and `altitude`, as `hillshade` rounds it.
fn hillshade_of_flat_ground(azimuth: f64, altitude: f64) -> u8 {
    hillshade(&[0.0; 9], 1.0, 1.0, azimuth, altitude, 1.0)
}

/// Hillshade (0–255) from a 3×3 window of elevations (row by row), Horn's method.
pub fn hillshade(z: &[f64; 9], cell_x: f64, cell_y: f64, azimuth: f64, altitude: f64, z_factor: f64) -> u8 {
    let (dzdx, dzdy) = horn(z, cell_x, cell_y);
    let tilt = (z_factor * (dzdx * dzdx + dzdy * dzdy).sqrt()).atan();
    let aspect = if dzdx != 0.0 || dzdy != 0.0 { dzdy.atan2(-dzdx) } else { 0.0 };
    let zenith = (90.0 - altitude.clamp(0.0, 90.0)).to_radians();
    let az = (360.0 - azimuth + 90.0).rem_euclid(360.0).to_radians();
    let v = zenith.cos() * tilt.cos() + zenith.sin() * tilt.sin() * (az - aspect).cos();
    (v.max(0.0) * 255.0).round().clamp(0.0, 255.0) as u8
}

/// One legend row for a raster layer.
#[derive(Clone, Debug, PartialEq)]
pub enum RasterLegend {
    /// A continuous ramp from `low` to `high`.
    Ramp { ramp: Ramp, invert: bool, high: String, low: String },
    /// A swatch and label.
    Class { color: Rgba, label: String },
    /// A band shown as a primary colour.
    Channel { color: Rgba, label: String },
}

/// One editable class row of a raster layer (Unique Values, Colormap or Classify, #889).
#[derive(Clone, Debug, PartialEq)]
pub struct RasterClassRow {
    pub class: ClassRef,
    pub color: Rgba,
    pub label: String,
    /// Whether the layer holds a hand-edited label for this class.
    pub custom_label: bool,
}

impl RasterLayer {
    /// Sets one raster class's colour and/or legend label (#889).
    pub fn set_class_style(&mut self, class: &ClassRef, color: Option<Rgba>, label: Option<&str>) -> Result<(Rgba, String), String> {
        let masked = self.masked_stats();
        let masked_first = masked.as_ref().and_then(|m| m.first());
        let raster = self.data.as_ref().map(|pixels| pixels.preview_ok("class symbology").as_ref());
        self.style.set_class_style(raster, masked_first, class, color, label)
    }

    /// Editable class rows for the Symbology pane (Unique Values, Colormap or Classify, #889).
    /// Empty for continuous or RGB renderers. Uses exact pixel values (never display-formatted
    /// abbreviations) in `ClassRef::Value`, and un-enhanced base colours for the colour picker.
    pub fn class_rows(&self) -> Vec<RasterClassRow> {
        self.class_rows_limited(usize::MAX).0
    }

    /// Like [`Self::class_rows`], stopping row allocation after `limit` entries and returning how
    /// many additional editable classes were omitted. For a `Colormap` raster whose statistics
    /// cannot enumerate observed values (e.g. >256 distinct values in a 16-bit palette), falls
    /// back to non-hidden palette entries in the band's observed range (plus any edited entries)
    /// so the pane stays bounded and editable without allocating rows past `limit`.
    pub fn class_rows_limited(&self, limit: usize) -> (Vec<RasterClassRow>, usize) {
        let Some(r) = self.preview_ok("class symbology") else { return (Vec::new(), 0) };
        let value_label = |b: usize, v: f64| -> (String, bool) {
            if let Some(custom) = self.style.renderer.class_label_for_value(v) {
                return (custom.to_owned(), true);
            }
            let default = r.bands.get(b).and_then(|b| b.class_name(v)).map_or_else(|| fmt_num(v), str::to_owned);
            (default, false)
        };
        let masked = self.masked_stats();
        let stats = |band: usize| masked.as_ref().and_then(|m| m.first()).or_else(|| r.bands.get(band).map(|b| &b.stats));
        let mask = &self.style.mask;
        match &self.style.renderer {
            RasterRenderer::Classify { method, ramp, breaks, band, class_labels, class_colors, .. } => {
                let mut lo = stats(*band).map(|s| s.min).unwrap_or(0.0);
                let mut rows = Vec::with_capacity(breaks.len().min(limit));
                let mut unlisted = 0usize;
                for (i, b) in breaks.iter().enumerate() {
                    if rows.len() < limit {
                        let range = classify_range(*method, i, lo, *b);
                        let (label, custom_label) = match class_labels.get(&i) {
                            Some(custom) => (custom.clone(), true),
                            None => (range, false),
                        };
                        let color = class_colors.get(&i).copied().unwrap_or_else(|| ramp.pick(i, breaks.len()));
                        rows.push(RasterClassRow { class: ClassRef::Index(i), color, label, custom_label });
                    } else {
                        unlisted += 1;
                    }
                    lo = *b;
                }
                (rows, unlisted)
            }
            RasterRenderer::UniqueValues { band, values, .. } => {
                let mut rows = Vec::new();
                let mut unlisted = 0usize;
                for (v, c) in values.iter().filter(|(v, _)| !mask.hides(*v as f32)) {
                    if rows.len() < limit {
                        let (label, custom_label) = value_label(*band, *v);
                        rows.push(RasterClassRow {
                            class: ClassRef::Value(RasterRenderer::exact_value_key(*v)),
                            color: *c,
                            label,
                            custom_label,
                        });
                    } else {
                        unlisted += 1;
                    }
                }
                (rows, unlisted)
            }
            RasterRenderer::Colormap { class_labels, class_colors } => {
                let ColorHint::Palette(p) = &r.color else { return (Vec::new(), 0) };
                let own_cats = r.bands.first().and_then(|b| b.stats.categories.as_deref());
                let cats = own_cats.or_else(|| masked.as_ref().and_then(|m| m.first()).and_then(|s| s.categories.as_deref()));
                let mut rows = Vec::new();
                let mut unlisted = 0usize;
                let mut push_idx = |idx: usize, include_transparent: bool| {
                    let Some(&base) = p.get(idx) else { return };
                    if mask.hides(idx as f32)
                        || (!include_transparent && base[3] == 0 && !class_colors.contains_key(&idx) && !class_labels.contains_key(&idx))
                    {
                        return;
                    }
                    if rows.len() < limit {
                        let color = class_colors.get(&idx).copied().unwrap_or(Rgba(base));
                        let (label, custom_label) = value_label(0, idx as f64);
                        rows.push(RasterClassRow { class: ClassRef::Value(idx.to_string()), color, label, custom_label });
                    } else {
                        unlisted += 1;
                    }
                };
                if let Some(cats) = cats {
                    for &v in cats {
                        if let Some(idx) = exact_palette_index(v) {
                            push_idx(idx, true);
                        }
                    }
                } else if let Some(s) = stats(0).filter(|s| s.count > 0 && s.min.is_finite() && s.max.is_finite()) {
                    let lo = s.min.floor();
                    let hi = s.max.ceil();
                    for idx in 0..p.len() {
                        let f = idx as f64;
                        if (f >= lo && f <= hi) || class_colors.contains_key(&idx) || class_labels.contains_key(&idx) {
                            push_idx(idx, false);
                        }
                    }
                }
                (rows, unlisted)
            }
            _ => (Vec::new(), 0),
        }
    }

    /// Legend rows for the Layers pane.
    pub fn legend(&self) -> Vec<RasterLegend> {
        let Some(r) = self.preview_ok("class symbology") else { return Vec::new() };
        let band_name = |b: usize| r.bands.get(b).map(|b| b.name.clone()).unwrap_or_default();
        // A hand-edited label first, then the class's name in the file (GDAL's category names),
        // or else its value.
        let class_label = |b: usize, v: f64| {
            self.style
                .renderer
                .class_label_for_value(v)
                .map(str::to_owned)
                .or_else(|| r.bands.get(b).and_then(|b| b.class_name(v)).map(str::to_owned))
                .unwrap_or_else(|| fmt_num(v))
        };
        // The first renderer band's statistics, without the masked pixels.
        let masked = self.masked_stats();
        let stats = |band: usize| masked.as_ref().and_then(|m| m.first()).or_else(|| r.bands.get(band).map(|b| &b.stats));
        let mask = &self.style.mask;
        // A class's swatch as the map draws it: through brightness, contrast, gamma and the curve.
        let luts = self.style.drawn_luts();
        let drawn = |c: Rgba| RasterStyle::drawn_color(&luts, c);
        match &self.style.renderer {
            // The highest stop first, as a hypsometric key is read (#4002).
            r if let Some(stops) = r.stops() => {
                stops.at().iter().rev().map(|(v, c)| RasterLegend::Class { color: drawn(*c), label: short_num(*v) }).collect()
            }
            RasterRenderer::Stretch { band, ramp, invert, .. } => {
                let n = stats(*band).map(|s| Normalizer::drawn(&self.style, r, 0, s));
                let (lo, hi) = n.map(|n| (n.lo, n.hi)).unwrap_or((0.0, 1.0));
                vec![RasterLegend::Ramp { ramp: ramp.clone(), invert: *invert != r.white_is_zero, high: fmt_num(hi), low: fmt_num(lo) }]
            }
            RasterRenderer::ShadedRelief { ramp: Some(ramp), band, .. } => {
                let s = stats(*band).map(|s| (s.min, s.max)).unwrap_or((0.0, 1.0));
                vec![RasterLegend::Ramp { ramp: ramp.clone(), invert: false, high: fmt_num(s.1), low: fmt_num(s.0) }]
            }
            RasterRenderer::ShadedRelief { ramp: None, .. } => {
                vec![RasterLegend::Ramp { ramp: Ramp::Greys, invert: true, high: "Lit".into(), low: "Shaded".into() }]
            }
            RasterRenderer::Rgb { red, green, blue } => vec![
                RasterLegend::Channel { color: Rgba::rgb(0xE5, 0x39, 0x35), label: band_name(*red) },
                RasterLegend::Channel { color: Rgba::rgb(0x43, 0xA0, 0x47), label: band_name(*green) },
                RasterLegend::Channel { color: Rgba::rgb(0x1E, 0x88, 0xE5), label: band_name(*blue) },
            ],
            RasterRenderer::Classify { method, ramp, breaks, band, class_labels, class_colors, .. } => {
                let mut lo = stats(*band).map(|s| s.min).unwrap_or(0.0);
                breaks
                    .iter()
                    .enumerate()
                    .map(|(i, b)| {
                        let range = classify_range(*method, i, lo, *b);
                        lo = *b;
                        let label = class_labels.get(&i).cloned().unwrap_or(range);
                        let color = class_colors.get(&i).copied().unwrap_or_else(|| ramp.pick(i, breaks.len()));
                        RasterLegend::Class { color: drawn(color), label }
                    })
                    .collect()
            }
            RasterRenderer::UniqueValues { band, values, .. } => values
                .iter()
                .filter(|(v, _)| !mask.hides(*v as f32))
                .map(|(v, c)| RasterLegend::Class { color: drawn(*c), label: class_label(*band, *v) })
                .collect(),
            RasterRenderer::Colormap { class_colors, .. } => {
                let ColorHint::Palette(p) = &r.color else { return Vec::new() };
                let cats = r.bands.first().and_then(|b| b.stats.categories.clone()).unwrap_or_default();
                // A negative value has no entry in the table, and the map draws none for it, nor
                // for an entry that is fully transparent (a background value).
                cats.iter()
                    .filter(|v| !mask.hides(**v as f32))
                    .filter_map(|v| {
                        let idx = exact_palette_index(*v)?;
                        let base = *p.get(idx)?;
                        let color = class_colors.get(&idx).copied().unwrap_or(Rgba(base));
                        (color.a() > 0).then(|| RasterLegend::Class { color: drawn(color), label: class_label(0, *v) })
                    })
                    .collect()
            }
        }
    }

    /// Whether it is drawn by its colour table over values its statistics don't list (over 256
    /// distinct values, or values that aren't whole): [`RasterLayer::legend_classes`] then has no
    /// class to give, and a colorbar none either (#1679).
    pub fn classes_unknown(&self) -> bool {
        let Some(r) =
            self.preview_ok("checking for a colour table").filter(|_| matches!(self.style.renderer, RasterRenderer::Colormap { .. }))
        else {
            return false;
        };
        // Under a mask, the values it leaves may be few enough to list.
        let masked = self.masked_stats();
        let stats = masked.as_ref().and_then(|m| m.first()).or_else(|| r.bands.first().map(|b| &b.stats));
        stats.is_some_and(|s| s.count > 0 && s.categories.is_none())
    }

    /// Whether its mask hides every pixel its masked statistics read: a legend then lists no class
    /// the raster holds, so none can be missing from a sample or an overview (#1679).
    fn mask_hides_all(&self) -> bool {
        self.masked_stats().is_some_and(|m| m.first().is_some_and(|s| s.count == 0))
    }

    /// Unique Values without an enumerated statistics list shows every configured value, just
    /// as an explicit request for all classes does. None of those classes can be missed.
    fn lists_every_class(&self, all_classes: bool) -> bool {
        match &self.style.renderer {
            RasterRenderer::UniqueValues { band, .. } => {
                if all_classes {
                    return true;
                }
                let masked = self.masked_stats();
                let stats = masked
                    .as_ref()
                    .and_then(|m| m.first())
                    .or_else(|| self.preview_ok("class statistics for display")?.bands.get(*band).map(|b| &b.stats));
                stats.is_none_or(|s| s.categories.is_none())
            }
            RasterRenderer::Classify { .. } => all_classes,
            _ => false,
        }
    }

    /// Whether the classes a legend lists for it ([`RasterLayer::legend_classes`]) come from a
    /// sample of its pixels: under a mask, a band of more than [`MASK_STATS_SAMPLE`] cells has its
    /// statistics read from every few cells ([`RasterMask::stats`]), so a class too rare for the
    /// sample can be missing (#1679). Not with `all_classes` for Unique Values or Classify, nor when
    /// no class can be listed (a mask hiding every pixel included). Unique Values without an
    /// enumerated statistics list shows every class. A colour table's come from the sample only
    /// when its own statistics, read whole, can't list its values.
    pub fn classes_from_sample(&self, all_classes: bool) -> bool {
        let Some(r) = self.preview_ok("class symbology") else { return false };
        if !self.style.renderer.draws_classes() || self.style.mask.is_empty() || self.classes_unknown() || self.mask_hides_all() {
            return false;
        }
        let band = self.style.renderer.bands().first().copied().unwrap_or(0);
        let sampled = r.bands.get(band).is_some_and(|b| b.data.len() > MASK_STATS_SAMPLE);
        let from_sample = match &self.style.renderer {
            RasterRenderer::Colormap { .. } => r.bands.first().is_some_and(|b| b.stats.categories.is_none()),
            _ => !self.lists_every_class(all_classes),
        };
        sampled && from_sample
    }

    /// Whether the classes a legend lists for it ([`RasterLayer::legend_classes`]) come from the
    /// statistics of an overview (a cloud-optimised GeoTIFF read in place, or pixels read reduced)
    /// while the map draws the full resolution: a class too rare for the overview can be missing
    /// (#1679). Not with `all_classes` for Unique Values or Classify, whose every class is listed
    /// whatever the statistics, nor when no class can be listed ([`RasterLayer::classes_unknown`],
    /// or a mask hiding every pixel), or when Unique Values lists every configured class because
    /// its statistics have no enumerated values.
    pub fn classes_from_overview(&self, all_classes: bool) -> bool {
        let Some(r) = self.preview_ok("class symbology") else { return false };
        let every = self.lists_every_class(all_classes);
        self.style.renderer.draws_classes()
            && (self.reads_in_place() || r.overview.is_some())
            && !every
            && !self.classes_unknown()
            && !self.mask_hides_all()
    }

    /// The classes a layout's legend lists for this raster (#1679): the Layers pane's class rows
    /// ([`RasterLayer::legend`]), a colour and a label each, in the renderer's order. `None` for a
    /// renderer that draws no classes (a stretch, a hillshade, RGB bands), which a colorbar keys.
    /// Without `all_classes`, the classes the raster holds: those of the values in its statistics
    /// (without the masked pixels). A raster with too many values to list (over 256, or not whole)
    /// gives every Unique Values class, for Classify the classes from its lowest value's to its
    /// highest's, and for a colour table those a mask leaves, when they are few enough, else none
    /// ([`RasterLayer::classes_unknown`]). With `all_classes`, every class of a Unique Values or
    /// Classify renderer. A colour table's 256 entries have no meaningful "all": it lists the
    /// values the raster holds either way, as the Layers pane does.
    pub fn legend_classes(&self, all_classes: bool) -> Option<Vec<(Rgba, String)>> {
        let classes = || {
            self.legend().into_iter().filter_map(|row| match row {
                RasterLegend::Class { color, label } => Some((color, label)),
                _ => None,
            })
        };
        if !self.style.renderer.draws_classes() {
            return None;
        }
        // Not read (yet): no class known.
        let Some(r) = self.preview_ok("colour table for display") else { return Some(Vec::new()) };
        let masked = self.masked_stats();
        let stats = |band: usize| masked.as_ref().and_then(|m| m.first()).or_else(|| r.bands.get(band).map(|b| &b.stats));
        match &self.style.renderer {
            RasterRenderer::Colormap { class_colors, .. } => {
                // The pane lists the values in the band's own statistics. With too many there, a
                // mask may leave few enough: those, coloured and named as the pane does.
                let own = r.bands.first().is_some_and(|b| b.stats.categories.is_some());
                match (&r.color, stats(0).and_then(|s| s.categories.as_ref())) {
                    (ColorHint::Palette(p), Some(left)) if !own => {
                        let label = |v: f64| {
                            self.style
                                .renderer
                                .class_label_for_value(v)
                                .map(str::to_owned)
                                .or_else(|| r.bands.first().and_then(|b| b.class_name(v)).map(str::to_owned))
                                .unwrap_or_else(|| fmt_num(v))
                        };
                        let shown = left.iter().filter(|v| !self.style.mask.hides(**v as f32));
                        let luts = self.style.drawn_luts();
                        let colour = |c: Rgba| RasterStyle::drawn_color(&luts, c);
                        Some(
                            shown
                                .filter_map(|v| {
                                    let idx = exact_palette_index(*v)?;
                                    let base = *p.get(idx)?;
                                    let color = class_colors.get(&idx).copied().unwrap_or(Rgba(base));
                                    (color.a() > 0).then(|| (colour(color), label(*v)))
                                })
                                .collect(),
                        )
                    }
                    _ => Some(classes().collect()),
                }
            }
            RasterRenderer::UniqueValues { band, values, .. } => {
                // A mask that hides every pixel leaves nothing drawn, so nothing to list.
                if !all_classes && stats(*band).is_some_and(|s| s.count == 0) {
                    return Some(Vec::new());
                }
                let held = stats(*band).and_then(|s| s.categories.as_ref()).filter(|_| !all_classes);
                // The pane's rows are the values its mask doesn't hide, one each, in order.
                let shown = values.iter().filter(|(v, _)| !self.style.mask.hides(*v as f32));
                Some(shown.zip(classes()).filter(|((v, _), _)| held.is_none_or(|held| held.contains(v))).map(|(_, class)| class).collect())
            }
            RasterRenderer::Classify { band, breaks, .. } => {
                // The class a value is drawn in, as the map draws it: the first break at or above
                // it, else the last class.
                let class_of = |v: f64| breaks.iter().position(|b| v <= *b).unwrap_or(breaks.len().saturating_sub(1));
                let held: Option<Vec<usize>> = match stats(*band) {
                    _ if all_classes => None,
                    Some(s) if s.count == 0 => Some(Vec::new()),
                    Some(s) => Some(match &s.categories {
                        Some(values) => values.iter().map(|v| class_of(*v)).collect(),
                        None => (class_of(s.min)..=class_of(s.max)).collect(),
                    }),
                    None => None,
                };
                // A flag per class, so a file with very many breaks costs one pass, not one per row.
                let keep = held.map(|held| {
                    let mut keep = vec![false; breaks.len()];
                    for i in held {
                        if let Some(k) = keep.get_mut(i) {
                            *k = true;
                        }
                    }
                    keep
                });
                let kept = |i: usize| keep.as_ref().is_none_or(|keep| keep.get(i).copied().unwrap_or(false));
                Some(classes().enumerate().filter(|(i, _)| kept(*i)).map(|(_, c)| c).collect())
            }
            RasterRenderer::Stretch { .. } | RasterRenderer::Rgb { .. } | RasterRenderer::ShadedRelief { .. } => None,
        }
    }
}

/// Applies the default RGB band mapping to `style` when `raster` qualifies for one.
fn default_rgb_style(style: &mut RasterStyle, raster: &Raster, stretch: Stretch, resampling: Resampling) -> Option<NewRgb> {
    // The existing default for a small set of integer classes keeps its categories.
    if matches!(style.renderer, RasterRenderer::UniqueValues { .. }) {
        return None;
    }
    let (bands @ [red, green, blue], assumed) = default_rgb(raster)?;
    let native_rgb = matches!(raster.color, ColorHint::Rgb { .. }) && bands == [0, 1, 2];
    style.renderer = RasterRenderer::Rgb { red, green, blue };
    style.stretch = if native_rgb && raster.data_type == "UInt8" && stretch == Stretch::default() { Stretch::None } else { stretch };
    style.resampling = resampling;
    Some(if assumed { NewRgb::Assumed(bands) } else { NewRgb::Inactive })
}

/// Maps three distinct channels, preferring explicit interpretations, literal descriptions
/// and the TIFF RGB order before wavelengths. Each wavelength must be in its channel's visible
/// interval, so infrared bands and additional bands of one colour cannot stand in for another.
/// Three unlabelled bands keep the conventional RGB order and the existing silent default.
fn default_rgb(raster: &Raster) -> Option<([usize; 3], bool)> {
    use rustgis_data::raster::RgbChannel::{self, Blue, Green, Red};
    let alpha = raster.color.alpha(raster.band_count()).map(|(band, _)| band);
    if matches!(raster.color, ColorHint::Palette(_)) || raster.band_count().saturating_sub(usize::from(alpha.is_some())) < 3 {
        return None;
    }
    let channels = [(Red, 650.0, 600.0..=750.0), (Green, 550.0, 500.0..=600.0), (Blue, 450.0, 380.0..=500.0)];
    let available = |band, selected: &[Option<usize>; 3]| alpha != Some(band) && !selected.contains(&Some(band));
    let mut selected = [None; 3];
    for (i, (channel, _, _)) in channels.iter().enumerate() {
        selected[i] = raster.bands.iter().enumerate().position(|(b, band)| available(b, &selected) && band.rgb_channel == Some(*channel));
    }
    for (i, (channel, _, _)) in channels.iter().enumerate() {
        if selected[i].is_none() {
            selected[i] = raster.bands.iter().enumerate().position(|(b, band)| {
                available(b, &selected) && band.rgb_channel.is_none() && RgbChannel::from_name(&band.name) == Some(*channel)
            });
        }
    }
    for (i, (_, target, range)) in channels.iter().enumerate() {
        if selected[i].is_some() {
            continue;
        }
        selected[i] = if matches!(raster.color, ColorHint::Rgb { .. }) && available(i, &selected) {
            Some(i)
        } else {
            raster
                .bands
                .iter()
                .enumerate()
                .filter_map(|(b, band)| {
                    let nm = band.wavelength.filter(|nm| range.contains(nm))?;
                    (available(b, &selected) && band.rgb_channel.is_none() && RgbChannel::from_name(&band.name).is_none())
                        .then_some((b, (nm - target).abs()))
                })
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(b, _)| b)
        };
    }
    let assumed = selected.contains(&None)
        && (raster.band_count() >= 4
            || raster.bands.iter().any(|b| b.rgb_channel.is_some() || RgbChannel::from_name(&b.name).is_some() || b.wavelength.is_some()));
    for i in 0..selected.len() {
        if selected[i].is_none() {
            selected[i] = if available(i, &selected) { Some(i) } else { (0..raster.band_count()).find(|b| available(*b, &selected)) };
        }
    }
    let [red, green, blue] = selected;
    Some(([red?, green?, blue?], assumed))
}

impl RasterLayer {
    /// Only owning address/path strings are offered; embedded bytes and render state stay opaque.
    pub(crate) fn output_slots(&self) -> Vec<(crate::LayerRole, &str, bool, bool)> {
        let RasterLayer {
            path,
            open_guard: _,
            file_name: _,
            embedded,
            embedded_same: _,
            embedded_lost: _,
            subdataset: _,
            crs: _,
            time_zarr,
            placement: _,
            turn: _,
            scan_exif: _,
            georef: _,
            rows,
            earth_engine: _,
            undef_kept: _,
            style: _,
            data: _,
            error: _,
            kind_refused: _,
            masked: _,
            cast: _,
            opening: _,
            overview_display: _,
            header_grid: _,
            overview_progress: _,
            read_still: _,
            read_generation: _,
            in_place: _,
            scaled: _,
            tiled: _,
            whole_fallback: _,
            restyle: _,
            look: _,
            pixels_said: _,
            error_said: _,
            background: _,
            read_inputs: _,
            landed_inputs: _,
            failed_at: _,
            failures: _,
            lost_said: _,
            look_lost: _,
            palette_lost: _,
            new_rgb: _,
            values_checked: _,
            dropped: _,
            written: _,
            anonymous: _,
        } = self;
        let mut out = Vec::new();
        if let Some(p) = path {
            out.push((crate::LayerRole::Raster, p.as_str(), true, embedded.is_none() && crate::paths::is_local(p)));
        }
        if let Some(ZarrTime {
            store,
            variable: _,
            index: _,
            dim: _,
            offset: _,
            dates: _,
            crs: _,
            window: _,
            shown: _,
            read_generation: _,
        }) = time_zarr
        {
            out.push((crate::LayerRole::ZarrStore, store.as_str(), true, crate::paths::is_local(store)));
        }
        // An address the layer was read from, kept as the project keeps any other.
        if let Some(RowsOf { url, bytes: _, bbox: _ }) = rows {
            out.push((crate::LayerRole::RowsAddress, url.as_str(), true, false));
        }
        out
    }

    /// Looks up a prepared address/path field without allocation.
    pub(crate) fn output_slot_mut(&mut self, role: crate::LayerRole) -> Option<&mut String> {
        match role {
            crate::LayerRole::Raster => self.path.as_mut(),
            crate::LayerRole::ZarrStore => Some(&mut self.time_zarr.as_mut()?.store),
            crate::LayerRole::RowsAddress => Some(&mut self.rows.as_mut()?.url),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    /// The tests that install their own in-place reader, which is global, one at a time.
    static READER: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// The tests that take the turn to read a file whole ([`ReadTurn`]), which is global, one at a time.
    #[cfg(not(target_arch = "wasm32"))]
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[cfg(not(target_arch = "wasm32"))]
    struct Stop(std::sync::atomic::AtomicBool);

    #[cfg(not(target_arch = "wasm32"))]
    impl rustgis_data::progress::Probe for Stop {
        fn cancelled(&self) -> bool {
            self.0.load(Ordering::Relaxed)
        }
        fn begin(&self, _: u64) {}
        fn advance(&self, _: u64) {}
    }

    /// Cancelled from a time on.
    #[cfg(not(target_arch = "wasm32"))]
    struct Until(Instant);

    #[cfg(not(target_arch = "wasm32"))]
    impl rustgis_data::progress::Probe for Until {
        fn cancelled(&self) -> bool {
            Instant::now() >= self.0
        }
        fn begin(&self, _: u64) {}
        fn advance(&self, _: u64) {}
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn stop(now: bool) -> Arc<Stop> {
        Arc::new(Stop(std::sync::atomic::AtomicBool::new(now)))
    }

    /// A failure said before Undo is kept while the restored layer waits for its read, so the
    /// read's failing the same way isn't said again; failing otherwise is.
    #[test]
    fn a_failure_said_before_undo_is_kept_while_the_read_is_pending() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
        let pixels = Raster::new("dem", 1, 1, vec![vec![1.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let mut live = RasterLayer::from_path(pixels, "dem.tif");
        live.in_place = true;
        let mut restored = live.clone();
        live.error = Some("gone".into());
        assert_eq!(live.error_unsaid().as_deref(), Some("gone"));
        assert_eq!(live.error_unsaid(), None);
        restored.keep_error_said(&live);
        assert_eq!(restored.error_unsaid(), None, "nothing failed yet");
        restored.error = Some("gone".into());
        assert_eq!(restored.error_unsaid(), None, "said before Undo");
        restored.error = Some("refused".into());
        assert_eq!(restored.error_unsaid().as_deref(), Some("refused"));
    }

    /// Files are read whole off the window one at a time: another waits its turn, let go by
    /// Cancel as it waits. A read asked to stop gives its turn up, and its end leaves the turn
    /// taken since to the read that took it.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn files_read_whole_off_the_window_take_turns() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let take_under = |probe: Arc<dyn rustgis_data::progress::Probe>| {
            let _probe = rustgis_data::progress::install(Some(probe));
            ReadTurn::take()
        };
        // Cancelled once it has waited a while: not at once, which a free turn refuses too.
        let soon = || Arc::new(Until(Instant::now() + web_time::Duration::from_secs(1)));
        let first_stops = stop(false);
        let first = take_under(first_stops.clone()).unwrap();
        assert!(take_under(soon()).is_err(), "the turn is taken");
        first_stops.0.store(true, Ordering::Relaxed);
        // Given up after a while rather than waited for without end, should the turn stay taken.
        let second = take_under(Arc::new(Until(Instant::now() + web_time::Duration::from_secs(10))))
            .unwrap_or_else(|e| panic!("a read asked to stop kept its turn: {e}"));
        drop(first);
        assert!(take_under(soon()).is_err(), "the second read holds the turn still");
        drop(second);
        assert!(take_under(soon()).is_ok(), "a turn given back is free again, without waiting");
    }

    /// A read cancelled before or as it waits its turn isn't given it, even when it is free by
    /// then: it would read its file for nothing, as not every reader answers Cancel.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_cancelled_read_is_not_given_the_turn() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        fn take_under(probe: Arc<dyn rustgis_data::progress::Probe>) -> Result<ReadTurn, String> {
            let _probe = rustgis_data::progress::install(Some(probe));
            ReadTurn::take()
        }
        assert!(take_under(stop(true)).is_err(), "a cancelled read took a free turn");
        // Cancelled as the turn is given back, while it waits: from the moment the turn is free.
        struct CancelledOnceFree;
        impl rustgis_data::progress::Probe for CancelledOnceFree {
            fn cancelled(&self) -> bool {
                ReadTurn::turns().holder.is_none()
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }
        let first = take_under(stop(false)).unwrap();
        let waiter = std::thread::Builder::new().spawn(|| take_under(Arc::new(CancelledOnceFree)).map(drop)).unwrap();
        let deadline = Instant::now() + web_time::Duration::from_secs(30);
        while ReadTurn::turns().waiting == 0 {
            assert!(Instant::now() < deadline, "the read never waited for its turn");
            std::thread::sleep(web_time::Duration::from_millis(5)); // test-wait: the read reaching the turn
        }
        drop(first);
        assert!(waiter.join().unwrap().is_err(), "a read cancelled as it waited took the turn given back");
    }

    /// A file read whole is answered under its read's Cancel, so what lands it (`start_overview`'s
    /// own look at Cancel) sees a Cancel that came while a reader that doesn't answer it read.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_file_read_whole_is_answered_under_its_cancel() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        thread_local! { static ANSWERING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
        /// Cancelled only while the read is being answered.
        struct WhileAnswering;
        impl rustgis_data::progress::Probe for WhileAnswering {
            fn cancelled(&self) -> bool {
                ANSWERING.with(std::cell::Cell::get)
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }
        let path = small_tif("answered");
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let _probe = rustgis_data::progress::install(Some(Arc::new(WhileAnswering)));
            let done: OverviewRead = Box::new(move |result| {
                ANSWERING.with(|a| a.set(true));
                let seen = rustgis_data::progress::check().is_err();
                ANSWERING.with(|a| a.set(false));
                let _ = tx.send((result.is_ok(), seen));
            });
            read_whole_off_frame(path.to_string_lossy().into_owned(), None, None, None, None, false, false, None, done);
        }
        // test-wait: the read on its reader's thread
        let answered = rx.recv_timeout(web_time::Duration::from_secs(30));
        let _ = std::fs::remove_file(&path);
        let (read, seen) = answered.unwrap();
        assert!(read, "the file wasn't read");
        assert!(seen, "the read was answered without its Cancel in place");
    }

    /// An answer that panics (what lands a read, run on a reader's thread) doesn't take its reader
    /// with it: a file queued after two such answers is still read.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_panicking_answer_leaves_the_readers_reading() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let path = small_tif("panicking");
        let (answered, panicked) = std::sync::mpsc::channel();
        for _ in 0..2 {
            let answered = answered.clone();
            let done: OverviewRead = Box::new(move |_| {
                let _ = answered.send(());
                panic!("an answer that panics");
            });
            read_whole_off_frame(path.to_string_lossy().into_owned(), None, None, None, None, false, false, None, done);
        }
        for _ in 0..2 {
            // test-wait: each panicking answer given on its reader's thread
            panicked.recv_timeout(web_time::Duration::from_secs(30)).unwrap();
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let done: OverviewRead = Box::new(move |result| {
            let _ = tx.send(result.is_ok());
        });
        read_whole_off_frame(path.to_string_lossy().into_owned(), None, None, None, None, false, false, None, done);
        // test-wait: the read queued after the panics, on a reader's thread
        let read = rx.recv_timeout(web_time::Duration::from_secs(30));
        let _ = std::fs::remove_file(&path);
        assert_eq!(read, Ok(true), "a file queued after two answers panicked was never read");
    }

    /// While one reader is busy (here, landing its read), the other answers a read cancelled as it
    /// waits: with a single reader it would wait for the busy one.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_busy_reader_leaves_a_cancelled_read_answered() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let path = small_tif("busy");
        let (busy, is_busy) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let done: OverviewRead = Box::new(move |_| {
            let _ = busy.send(());
            // test-wait: the test lets this reader go once the cancelled read is answered.
            let _ = released.recv_timeout(web_time::Duration::from_secs(30));
        });
        read_whole_off_frame(path.to_string_lossy().into_owned(), None, None, None, None, false, false, None, done);
        // test-wait: the first read reaching its answer on a reader's thread
        is_busy.recv_timeout(web_time::Duration::from_secs(30)).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let _probe = rustgis_data::progress::install(Some(stop(true)));
            let done: OverviewRead = Box::new(move |result| {
                let _ = tx.send(result.is_err());
            });
            read_whole_off_frame(path.to_string_lossy().into_owned(), None, None, None, None, false, false, None, done);
        }
        // test-wait: the cancelled read answered by the other reader
        let answered = rx.recv_timeout(web_time::Duration::from_secs(10));
        let _ = release.send(());
        let _ = std::fs::remove_file(&path);
        assert_eq!(answered, Ok(true), "a cancelled read waited for a busy reader");
    }

    /// A file read whole whose project was replaced gives its turn up and stops, as a cancelled one
    /// does: its project going is part of the Cancel its decoder and the turn's holder ask, so the
    /// next project's read doesn't wait for it.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_read_whose_project_was_replaced_gives_its_turn_up_and_stops() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        /// Holds the read at its first look at Cancel inside the turn, until released.
        struct HeldInTurn {
            held: std::sync::atomic::AtomicBool,
            inside: Mutex<std::sync::mpsc::Sender<()>>,
            release: Mutex<std::sync::mpsc::Receiver<()>>,
        }
        impl rustgis_data::progress::Probe for HeldInTurn {
            fn cancelled(&self) -> bool {
                if ReadTurn::turns().holder.is_some() && !self.held.swap(true, Ordering::Relaxed) {
                    let _ = self.inside.lock().unwrap_or_else(|e| e.into_inner()).send(());
                    // test-wait: the test lets the read go once the next read is answered.
                    let _ = self.release.lock().unwrap_or_else(|e| e.into_inner()).recv_timeout(web_time::Duration::from_secs(30));
                }
                false
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }
        let path = small_tif("replaced");
        let (inside, is_inside) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let probe = Arc::new(HeldInTurn { held: Default::default(), inside: Mutex::new(inside), release: Mutex::new(released) });
        let live = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let still: rustgis_data::source::remote::Still = {
            let live = live.clone();
            Arc::new(move || live.load(Ordering::Relaxed))
        };
        let (first, replaced) = std::sync::mpsc::channel();
        {
            let _probe = rustgis_data::progress::install(Some(probe));
            let done: OverviewRead = Box::new(move |result| {
                let _ = first.send(result.is_ok());
            });
            rustgis_data::source::remote::with_still(still, || {
                read_whole_off_frame(path.to_string_lossy().into_owned(), None, None, None, None, false, false, None, done);
            });
        }
        // test-wait: the first read holding the turn, on a reader's thread
        is_inside.recv_timeout(web_time::Duration::from_secs(30)).unwrap();
        live.store(false, Ordering::Relaxed);
        let (second, next) = std::sync::mpsc::channel();
        let done: OverviewRead = Box::new(move |result| {
            let _ = second.send(result.is_ok());
        });
        read_whole_off_frame(path.to_string_lossy().into_owned(), None, None, None, None, false, false, None, done);
        // test-wait: the next read, given the turn the replaced read gave up
        let read_next = next.recv_timeout(web_time::Duration::from_secs(10));
        let _ = release.send(());
        // test-wait: the replaced read, let go, answering
        let read_replaced = replaced.recv_timeout(web_time::Duration::from_secs(30));
        let _ = std::fs::remove_file(&path);
        assert_eq!(read_next, Ok(true), "the next read waited for one whose project was replaced");
        assert_eq!(read_replaced, Ok(false), "a read whose project was replaced read its file to its end");
    }

    /// Waits for `layer`'s read off the window to land, for at most 30 seconds.
    #[cfg(not(target_arch = "wasm32"))]
    fn landed(layer: &mut RasterLayer) {
        let deadline = Instant::now() + web_time::Duration::from_secs(30);
        while layer.is_reading() {
            assert!(Instant::now() < deadline, "the read never landed");
            layer.poll_preview_hold();
            std::thread::sleep(web_time::Duration::from_millis(5)); // test-wait: the read landing
        }
    }

    /// A file read whole off the window that fails keeps the coordinate system and subdataset it
    /// was saved with, as a waited read does: they are forgotten only once a read lands, so saving
    /// the project again doesn't drop them without a word (CodeRabbit on #4624).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_file_read_off_the_window_that_fails_keeps_what_it_was_saved_with() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let gt = GeoTransform { origin_x: 0.0, origin_y: 3.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("gone", 3, 1, vec![vec![1.0, 2.0, 3.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let path = std::env::temp_dir().join(format!("rustgis-read-gone-{}.hgt", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut layer = RasterLayer::from_path(r, path.to_string_lossy());
        layer.data = None;
        layer.crs = Some("EPSG:4326".into());
        layer.subdataset = Some("elevation".into());
        layer.begin_reload().unwrap();
        landed(&mut layer);
        assert!(layer.error.is_some(), "a file that isn't there was read");
        assert_eq!(layer.crs.as_deref(), Some("EPSG:4326"), "a read that failed dropped the saved coordinate system");
        assert_eq!(layer.subdataset.as_deref(), Some("elevation"), "a read that failed dropped the saved subdataset");
    }

    /// A read that isn't waited for doesn't ask the tiled probe, which reads the file's header: the
    /// window starts such reads (a project's rasters as it shows, #4383), and only a waited read
    /// falls back to reading the file whole should its in-place read fail. A waited read asks it.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn only_a_read_waited_for_asks_the_tiled_probe() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let path = small_tif("unprobed");
        let own = path.to_string_lossy().into_owned();
        let asked = Arc::new(AtomicBool::new(false));
        // The probe is the whole process's: it admits no file, and notes only this test's.
        let seen = asked.clone();
        let file = own.clone();
        set_tiled_probe(move |p| {
            if p == file {
                seen.store(true, Ordering::Relaxed);
            }
            false
        });
        let gt = GeoTransform { origin_x: 0.0, origin_y: 3.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("unprobed", 3, 1, vec![vec![1.0, 2.0, 3.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let mut rl = RasterLayer::from_path(r, own.clone());
        rl.data = None;
        rl.begin_reload().unwrap();
        let unwaited = asked.load(Ordering::Relaxed);
        landed(&mut rl);
        let mut waited = RasterLayer::from_path(
            Raster::new("unprobed", 1, 1, vec![vec![0.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap(),
            own,
        );
        waited.data = None;
        waited.reload().unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(!unwaited, "a read not waited for asked the tiled probe, reading the file's header");
        assert!(asked.load(Ordering::Relaxed), "a waited read didn't ask the tiled probe");
    }

    /// A file read whole off the window is put in physical units holding its turn: the scaling
    /// spreads over the user's thread setting as the decode does, so it isn't left to run beside
    /// the next file's read (CodeRabbit on #4624). What lands is already scaled.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_file_read_whole_is_scaled_holding_its_turn() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let path = small_tif("scaled");
        let sidecar = std::path::PathBuf::from(format!("{}.aux.xml", path.display()));
        std::fs::write(&sidecar, r#"<PAMDataset><PAMRasterBand band="1"><Scale>0.5</Scale></PAMRasterBand></PAMDataset>"#).unwrap();
        let (answer, answered) = std::sync::mpsc::channel();
        let done: OverviewRead = Box::new(move |result| {
            let _ = answer.send(result.map(|(r, _)| (r.pending_scales().iter().all(Option::is_none), r.bands[0].data[0])));
        });
        read_whole_off_frame(path.to_string_lossy().into_owned(), None, None, None, None, false, true, None, done);
        // test-wait: the read answering on a reader's thread
        let read = answered.recv_timeout(web_time::Duration::from_secs(30));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&sidecar);
        assert_eq!(read, Ok(Ok((true, 0.5))), "the read was answered before it was put in physical units");
    }

    /// A project replaced after a wait's look at it, as its read answers so, ends the wait rather
    /// than counting as the file's own failure, which an export draws the map without (CodeRabbit
    /// on #4624): the old project's export isn't written short of a raster without a word.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_project_replaced_as_a_wait_looks_ends_the_wait_not_the_read() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 3.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("replaced", 3, 1, vec![vec![1.0, 2.0, 3.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let mut layer = RasterLayer::from_path(r, "replaced-as-it-looks.tif");
        layer.data = None;
        // Current at the wait's first look, replaced from then on, as the read answers so.
        let looks = Arc::new(AtomicU64::new(0));
        let counted = looks.clone();
        layer.read_still = Some(Arc::new(move || counted.fetch_add(1, Ordering::Relaxed) == 0));
        layer.opening = Some(Arc::new(Mutex::new(Some(Err("the project was replaced".to_string())))));
        let ended = layer.wait_for_read_ending(Instant::now() + web_time::Duration::from_secs(10));
        assert!(matches!(ended, Err((_, false))), "a project replaced counted as the file's own failure: {ended:?}");
    }

    /// A small GeoTIFF of its own in the temporary folder, for a test named `name`.
    #[cfg(not(target_arch = "wasm32"))]
    fn small_tif(name: &str) -> std::path::PathBuf {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 3.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new(name, 3, 1, vec![vec![1.0, 2.0, 3.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let path = std::env::temp_dir().join(format!("rustgis-read-{name}-{}.tif", std::process::id()));
        std::fs::write(&path, rustgis_data::raster::geotiff::write(&r, 0).unwrap()).unwrap();
        path
    }

    /// A file read whole off the window, begun while its command is captured, hands what its
    /// thread observed to the layer when it lands, for the session log (#4729); one begun without
    /// a capture gives nothing, and a cancelled one gives why.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_file_read_whole_hands_the_files_it_read_to_its_landing() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let path = small_tif("inputs");
        let gt = GeoTransform { origin_x: 0.0, origin_y: 3.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("inputs", 3, 1, vec![vec![1.0, 2.0, 3.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let landed = |capture: bool, cancel: bool| {
            let mut layer = RasterLayer::from_path(r.clone(), path.to_string_lossy());
            let _capture = capture.then(rustgis_data::provenance::Capture::start);
            layer.begin_reload().unwrap();
            if cancel {
                layer.cancel_overview();
            }
            let deadline = Instant::now() + web_time::Duration::from_secs(30);
            while layer.is_reading() {
                assert!(Instant::now() < deadline, "the read never landed");
                layer.poll_preview_hold();
                std::thread::sleep(web_time::Duration::from_millis(5)); // test-wait: a frame of the window
            }
            layer.take_landed_inputs()
        };
        let read = landed(true, false);
        let full = std::path::absolute(&path).unwrap().display().to_string();
        assert!(
            read.as_ref().is_some_and(|(_, r)| r.as_ref().is_ok_and(|p| p.iter().any(|i| i.path == full && i.size.is_some()))),
            "{read:?}"
        );
        assert_eq!(landed(false, false), None);
        assert!(landed(true, true).is_some_and(|(_, r)| r.is_err()));
        let _ = std::fs::remove_file(&path);
    }

    /// Many files read whole off the window (a project of hundreds of tiles) wait for their turn
    /// on at most two threads, not a thread each; one cancelled as it waits is answered at once,
    /// though the turn is still held, and the others are all read once it is let go.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn files_read_whole_wait_on_a_few_threads() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let gt = GeoTransform { origin_x: 0.0, origin_y: 3.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("many", 3, 1, vec![vec![1.0, 2.0, 3.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let path = std::env::temp_dir().join(format!("rustgis-read-many-{}.tif", std::process::id()));
        std::fs::write(&path, rustgis_data::raster::geotiff::write(&r, 0).unwrap()).unwrap();
        let held = ReadTurn::take().unwrap();
        let mut layers: Vec<RasterLayer> = (0..12).map(|_| RasterLayer::from_path(r.clone(), path.to_string_lossy())).collect();
        for layer in &mut layers {
            layer.begin_reload().unwrap();
        }
        // Long enough for a thread each to reach the turn, were there one each.
        let settle = Instant::now() + web_time::Duration::from_millis(500);
        let mut most = 0;
        while Instant::now() < settle {
            most = most.max(ReadTurn::turns().waiting);
            std::thread::sleep(web_time::Duration::from_millis(2)); // test-wait: the reads reaching the turn
        }
        assert!(most <= 2, "{most} threads waited for the turn");
        // Cancelled as it waits, behind others: answered without waiting for the turn.
        let deadline = Instant::now() + web_time::Duration::from_secs(30);
        let last = layers.len() - 1;
        layers[last].cancel_overview();
        while layers[last].is_reading() {
            assert!(Instant::now() < deadline, "a read cancelled as it waited waited for the turn");
            layers[last].poll_preview_hold();
            std::thread::sleep(web_time::Duration::from_millis(5)); // test-wait: the cancelled read answering
        }
        assert!(layers[last].error.as_deref().is_some_and(|e| e.contains("cancelled")), "{:?}", layers[last].error);
        drop(held);
        for layer in &mut layers[..last] {
            while layer.is_reading() {
                assert!(Instant::now() < deadline, "a read never landed");
                layer.poll_preview_hold();
                std::thread::sleep(web_time::Duration::from_millis(5)); // test-wait: the reads landing in turn
            }
            assert!(layer.data.is_some(), "{:?}", layer.error);
        }
        let _ = std::fs::remove_file(&path);
    }

    /// A file read whole off the window is waited for without the two minutes a read in place is
    /// given: one waiting its turn behind others, or reading a large file, isn't given up for being
    /// slow.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_file_read_whole_is_waited_for_past_the_overview_deadline() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let gt = GeoTransform { origin_x: 0.0, origin_y: 3.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("late", 3, 1, vec![vec![1.0, 2.0, 3.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let path = std::env::temp_dir().join(format!("rustgis-read-late-{}.tif", std::process::id()));
        std::fs::write(&path, rustgis_data::raster::geotiff::write(&r, 0).unwrap()).unwrap();
        let mut layer = RasterLayer::from_path(r, path.to_string_lossy());
        let held = ReadTurn::take().unwrap();
        layer.begin_reload().unwrap();
        // The turn is let go once the wait below is under way, its deadline long gone.
        let finished = Arc::new(AtomicBool::new(false));
        let letting_go = {
            let finished = finished.clone();
            let file = path.to_string_lossy().into_owned();
            std::thread::Builder::new()
                .spawn(move || {
                    while !read_waited_for(&file) && !finished.load(Ordering::Relaxed) {
                        std::thread::sleep(web_time::Duration::from_millis(1)); // test-wait: the wait getting under way
                    }
                    drop(held);
                })
                .unwrap()
        };
        // Given up after a while rather than waited for without end, should the read never land.
        let bound = rustgis_data::progress::install(Some(Arc::new(Until(Instant::now() + web_time::Duration::from_secs(30)))));
        let waited = layer.wait_for_read(Instant::now());
        drop(bound);
        finished.store(true, Ordering::Relaxed);
        letting_go.join().unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(waited.is_ok() && layer.data.is_some(), "{waited:?}");
    }

    /// A file read whole off the window isn't read while another read holds the turn.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_file_read_whole_off_the_window_waits_its_turn() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let gt = GeoTransform { origin_x: 0.0, origin_y: 3.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("turn", 3, 1, vec![vec![1.0, 2.0, 3.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let path = std::env::temp_dir().join(format!("rustgis-read-turn-{}.tif", std::process::id()));
        std::fs::write(&path, rustgis_data::raster::geotiff::write(&r, 0).unwrap()).unwrap();
        let mut layer = RasterLayer::from_path(r, path.to_string_lossy());
        let held = ReadTurn::take().unwrap();
        layer.begin_reload().unwrap();
        let deadline = Instant::now() + web_time::Duration::from_secs(30);
        while ReadTurn::turns().waiting == 0 {
            layer.poll_preview_hold();
            assert!(layer.is_reading() && layer.data.is_none(), "read while another read held the turn: {:?}", layer.error);
            assert!(Instant::now() < deadline, "the read never waited for its turn");
            std::thread::sleep(web_time::Duration::from_millis(5)); // test-wait: the read's thread reaching the turn
        }
        drop(held);
        while layer.is_reading() {
            assert!(Instant::now() < deadline, "the read never landed");
            layer.poll_preview_hold();
            std::thread::sleep(web_time::Duration::from_millis(5)); // test-wait: the read landing after its turn
        }
        let _ = std::fs::remove_file(&path);
        assert!(layer.data.is_some(), "{:?}", layer.error);
    }

    /// A tiled file's in-place read not waited for (a project the desktop opens, #4383) that fails
    /// on its own is read whole off the window, and a wait for it waits as for any whole read, not
    /// only the in-place read's two minutes (CodeRabbit on #5226): here, a deadline already past.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_tiled_files_failed_in_place_read_not_waited_for_is_read_whole() {
        let _reader = READER.lock().unwrap_or_else(|e| e.into_inner());
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let path = small_tif("tiled-fallback");
        let gt = GeoTransform { origin_x: 0.0, origin_y: 3.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("tiled", 3, 1, vec![vec![1.0, 2.0, 3.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let mut layer = RasterLayer::from_path(r, path.to_string_lossy());
        layer.tiled = true;
        let previous = in_place_reader().lock().unwrap().take();
        set_in_place_reader(|_, done| done(Err("the in-place reader failed".to_string())));
        let begun = layer.begin_reload();
        *in_place_reader().lock().unwrap() = previous;
        begun.unwrap();
        assert!(layer.is_reading() && layer.reads_whole_off_window(), "a wait would give up as for an in-place read");
        let waited = layer.wait_for_read(Instant::now());
        assert!(waited.is_ok() && !layer.tiled, "{waited:?}");
        assert_eq!(layer.preview_ok("checking resident pixels").map(|d| (d.width, d.height)), Some((3, 1)));
        let _ = std::fs::remove_file(&path);
    }

    /// An overview read started without a preview (Reload Data, a project opened, a web address)
    /// offers Cancel; a cancelled one isn't read again by itself.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_overview_read_without_a_preview_offers_cancel() {
        let _reader = READER.lock().unwrap_or_else(|e| e.into_inner());
        let previous = in_place_reader().lock().unwrap().take();
        let held: Arc<Mutex<Option<InPlaceRead>>> = Arc::default();
        let keep = held.clone();
        set_in_place_reader(move |_, done| *keep.lock().unwrap() = Some(done));
        let mut layer = RasterLayer::opening_in_place("https://cancel-reload.invalid/scene.tif");
        *in_place_reader().lock().unwrap() = previous;
        assert!(layer.is_reading() && layer.overview_progress().is_some());
        layer.cancel_overview();
        let done = held.lock().unwrap().take().unwrap();
        done(Ok(dem()));
        assert!(!layer.poll_reload());
        assert!(layer.data.is_none() && layer.error.as_deref().is_some_and(|e| e.contains("cancelled")), "{:?}", layer.error);
        assert!(layer.read_failure().is_none(), "a cancelled read isn't read again by itself");
    }

    /// A Cancel from the status row ends a read whose decoder looks at none, for a frame's poll
    /// and a blocking wait alike, without waiting for it; what it answers with later is dropped,
    /// by copies of the opening too, and Reload Data reads again (#4777).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_cancelled_read_ends_before_its_decoder_returns() {
        let _reader = READER.lock().unwrap_or_else(|e| e.into_inner());
        let previous = in_place_reader().lock().unwrap().take();
        let held: Arc<Mutex<Vec<InPlaceRead>>> = Arc::default();
        let keep = held.clone();
        set_in_place_reader(move |_, done| keep.lock().unwrap().push(done));
        let mut polled = RasterLayer::from_path(dem(), "held-decode.tif");
        polled.tiled = true;
        polled.begin_reload().unwrap();
        let mut waited = polled.clone();
        let mut late = polled.clone();
        assert!(polled.is_reading());
        polled.cancel_overview();
        polled.poll_preview_hold();
        let waiting = waited.wait_for_read_ending(Instant::now() + web_time::Duration::from_millis(200));
        let ended = !polled.is_reading();
        // The decoder returns now, its pixels too late for every copy.
        let decode = held.lock().unwrap().pop().unwrap();
        decode(Ok(dem()));
        assert!(!late.poll_reload());
        polled.begin_reload().unwrap();
        *in_place_reader().lock().unwrap() = previous;
        let cancelled = |l: &RasterLayer| l.error.as_deref().is_some_and(|e| e.contains("cancelled. Use Reload Data"));
        assert!(ended, "still loading after Cancel");
        assert!(matches!(&waiting, Err((e, true)) if e.contains("cancelled")), "{waiting:?}");
        assert!(cancelled(&waited) && cancelled(&late), "{:?} {:?}", waited.error, late.error);
        assert!(late.data.is_none() && !late.is_reading());
        let decode = held.lock().unwrap().pop().unwrap();
        assert!(polled.is_reading() && polled.overview_progress().is_some(), "Reload Data starts another read");
        decode(Ok(dem()));
        assert!(!polled.poll_reload() && polled.data.is_some(), "{:?}", polled.error);
    }

    /// A completed read can wait for a render copy or the blocking consumer. Revocation
    /// between callback and application must refuse both consumers of the shared slot.
    #[test]
    fn permission_policy_completed_raster_checks_lifetime_at_application() {
        use rustgis_data::source::remote;
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        let _reader = READER.lock().unwrap_or_else(|e| e.into_inner());
        let previous = in_place_reader().lock().unwrap().take();
        set_in_place_reader(|_, done| done(Ok(dem())));
        let mut failures = Vec::new();
        for revoke in [false, true] {
            let live = Arc::new(AtomicBool::new(true));
            let flag = live.clone();
            let still: remote::Still = Arc::new(move || flag.load(SeqCst));
            let mut layer = remote::with_still(still, || RasterLayer::opening_in_place("https://raster-landing.invalid/scene.tif"));
            assert!(layer.data.is_none() && layer.opening.as_ref().unwrap().lock().unwrap().is_some(), "callback completed before poll");
            let mut render_copy = layer.clone();
            live.store(!revoke, SeqCst);
            assert!(!layer.poll_reload());
            if layer.data.is_some() == revoke {
                failures.push(format!("render application ignored revoke={revoke}"));
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let r = render_copy.wait_for_read(Instant::now() + web_time::Duration::from_secs(1));
                if r.is_ok() == revoke || render_copy.data.is_some() == revoke {
                    failures.push(format!("blocking application ignored revoke={revoke}"));
                }
            }
        }
        *in_place_reader().lock().unwrap() = previous;
        assert!(failures.is_empty(), "{failures:?}");
    }

    use rustgis_data::raster::{Crs, GeoTransform};

    use super::*;

    fn fine_ramp() -> Ramp {
        use crate::color::{CustomRamp, RampKind};
        let colors = [Rgba::rgb(255, 0, 0), Rgba::rgb(0, 255, 0), Rgba::rgb(0, 0, 255), Rgba::rgb(255, 255, 0)];
        Ramp::Custom(
            CustomRamp::new(
                "Fine stops",
                RampKind::Sequential,
                colors.into_iter().enumerate().map(|(i, c)| (Some((i + 1) as f64 / 1_048_576.0), c)).collect(),
            )
            .unwrap()
            .into(),
        )
    }

    #[test]
    fn fine_ramp_stops_keep_their_colors_over_a_wide_stretch() {
        let (r, mut style) = heights_relief(RasterRenderer::Stretch { band: 0, ramp: fine_ramp(), invert: false, stops: None });
        style.stretch = Stretch::Custom { min: 0.0, max: 1.0, bands: None };
        let c = Colorizer::new(&style, &r, None);
        let colors: Vec<_> = (1..=4).map(|i| c.color(&[i as f32 / 1_048_576.0], None)).collect();
        assert_eq!(colors, [Some([255, 0, 0, 255]), Some([0, 255, 0, 255]), Some([0, 0, 255, 255]), Some([255, 255, 0, 255])]);
    }

    #[test]
    fn fine_ramp_interpolates_between_stops_instead_of_rounding_the_position() {
        use crate::color::{CustomRamp, RampKind};
        let ramp = Ramp::Custom(
            CustomRamp::new(
                "Narrow grey",
                RampKind::Sequential,
                vec![(Some(0.0), Rgba::rgb(0, 0, 0)), (Some(1.0 / 256.0), Rgba::rgb(255, 255, 255))],
            )
            .unwrap()
            .into(),
        );
        let (r, mut style) = heights_relief(RasterRenderer::Stretch { band: 0, ramp, invert: false, stops: None });
        style.stretch = Stretch::Custom { min: 0.0, max: 1.0, bands: None };
        let c = Colorizer::new(&style, &r, None);
        assert_eq!(c.color(&[1.0 / 512.0], None), Some([128, 128, 128, 255]));
        assert_eq!(c.color(&[3.0 / 1024.0], None), Some([191, 191, 191, 255]));
    }

    #[test]
    fn fine_ramp_keeps_integer_samples_precise_with_custom_bounds_and_inversion() {
        let (mut r, mut style) = heights_relief(RasterRenderer::Stretch { band: 0, ramp: fine_ramp(), invert: false, stops: None });
        for white in [false, true] {
            r.white_is_zero = white;
            for invert in [false, true] {
                style.renderer = RasterRenderer::Stretch { band: 0, ramp: fine_ramp(), invert, stops: None };
                style.stretch = if white != invert {
                    Stretch::Custom { min: 4.0 - 1_048_576.0, max: 4.0, bands: None }
                } else {
                    Stretch::Custom { min: 0.0, max: 1_048_576.0, bands: None }
                };
                let c = Colorizer::new(&style, &r, None);
                assert_eq!(c.color(&[2.0], None), Some([0, 255, 0, 255]), "white={white}, invert={invert}");
            }
        }
    }

    #[test]
    fn fine_ramp_shaded_relief_and_its_key_keep_the_same_precise_base_color() {
        let (r, mut style) = heights_relief(lit_relief(Some(fine_ramp()), 45.0, Some(0.0), false, None, 0.0));
        style.stretch = Stretch::Custom { min: 0.0, max: 1.0, bands: None };
        let c = Colorizer::new(&style, &r, None);
        let v = [2.0 / 1_048_576.0];
        assert_eq!(c.color(&v, Some(255)), Some([0, 255, 0, 255]));
        assert_eq!(c.key_color(&v, Some(255)), Some([0, 255, 0, 255]));
    }

    #[test]
    fn fine_ramp_handles_the_reported_physical_bounds() {
        use crate::color::{CustomRamp, RampKind};
        let expected = [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255], [255, 255, 0, 255]];
        let ramp = Ramp::Custom(
            CustomRamp::new(
                "Physical units",
                RampKind::Sequential,
                expected.iter().enumerate().map(|(i, c)| (Some((i + 1) as f64 * 1e-6), Rgba(*c))).collect(),
            )
            .unwrap()
            .into(),
        );
        let (r, mut style) = heights_relief(RasterRenderer::Stretch { band: 0, ramp, invert: false, stops: None });
        style.stretch = Stretch::Custom { min: 0.2, max: 500.0, bands: None };
        let c = Colorizer::new(&style, &r, None);
        for (i, want) in expected.iter().enumerate() {
            let v = (0.2 + (i + 1) as f64 * 1e-6 * (500.0 - 0.2)) as f32;
            let drawn = c.color(&[v], None).unwrap();
            assert!(drawn.into_iter().zip(want).all(|(a, b)| a.abs_diff(*b) <= 1), "{v}: {drawn:?} versus {want:?}");
        }
    }

    #[test]
    fn fine_ramp_keeps_alpha_masks_and_output_enhancement() {
        use crate::color::{CustomRamp, RampKind};
        let ramp = Ramp::Custom(
            CustomRamp::new(
                "Alpha",
                RampKind::Sequential,
                vec![(Some(0.0), Rgba::new(0, 0, 0, 0)), (Some(1.0 / 256.0), Rgba::new(200, 100, 0, 128))],
            )
            .unwrap()
            .into(),
        );
        let (r, mut style) = heights_relief(RasterRenderer::Stretch { band: 0, ramp, invert: false, stops: None });
        style.stretch = Stretch::Custom { min: 0.0, max: 1.0, bands: None };
        style.curve.set(crate::curve::Channel::Red, vec![[0, 0], [255, 0]]);
        let c = Colorizer::new(&style, &r, None);
        assert_eq!(c.color(&[1.0 / 512.0], None), Some([0, 50, 0, 64]));
        assert_eq!(c.color(&[0.0], None), None);
        assert_eq!(c.color(&[f32::NAN], None), None);
        style.mask.values = vec![1.0 / 512.0];
        assert_eq!(Colorizer::new(&style, &r, None).color(&[1.0 / 512.0], None), None);
    }

    #[test]
    fn qualitative_stretch_uses_exact_boundary_positions() {
        let (r, mut style) = heights_relief(RasterRenderer::Stretch { band: 0, ramp: Ramp::Harbour, invert: false, stops: None });
        // Harbour's first swatch boundary is at 100 / 18; these fractional inputs straddle it.
        let c = Colorizer::new(&style, &r, None);
        assert_eq!(c.color(&[5.55], None), Some([0x3B, 0x7D, 0xD8, 255]));
        assert_eq!(c.color(&[5.56], None), Some([0xE8, 0x7A, 0x41, 255]));
        style.renderer = RasterRenderer::Stretch { band: 0, ramp: Ramp::Harbour, invert: true, stops: None };
        let c = Colorizer::new(&style, &r, None);
        // At the exact middle, the raw-integer cache must pick swatch 5, not the old grid's 4.
        assert_eq!(c.color(&[49.99], None), Some([0x6F, 0x5B, 0xC9, 255]));
        assert_eq!(c.color(&[50.0], None), Some([0x6F, 0x5B, 0xC9, 255]));
        assert_eq!(c.color(&[50.01], None), Some([0xE3, 0xBE, 0x3C, 255]));
    }

    #[test]
    fn qualitative_relief_and_its_key_use_exact_boundary_positions() {
        let (r, style) = heights_relief(lit_relief(Some(Ramp::Harbour), 45.0, Some(0.0), false, None, 0.0));
        let c = Colorizer::new(&style, &r, None);
        // Full light leaves the chosen swatch unchanged. Relief and its key share the boundary.
        for (v, expected) in [(5.55, [0x3B, 0x7D, 0xD8, 255]), (5.56, [0xE8, 0x7A, 0x41, 255]), (50.0, [0x6F, 0x5B, 0xC9, 255])] {
            assert_eq!(c.color(&[v], Some(255)), Some(expected), "relief at {v}");
            assert_eq!(c.key_color(&[v], Some(255)), Some(expected), "key at {v}");
        }
    }

    #[test]
    fn qualitative_classify_keeps_its_explicit_breaks() {
        let (r, style) = heights_relief(RasterRenderer::Classify {
            band: 0,
            ramp: Ramp::Harbour,
            method: ClassMethod::EqualInterval,
            classes: 2,
            breaks: vec![50.0, 100.0],
            class_labels: BTreeMap::new(),
            class_colors: BTreeMap::new(),
        });
        let c = Colorizer::new(&style, &r, None);
        assert_eq!(c.color(&[49.99], None), Some([0x3B, 0x7D, 0xD8, 255]));
        assert_eq!(c.color(&[50.0], None), Some([0x3B, 0x7D, 0xD8, 255]));
        assert_eq!(c.color(&[50.01], None), Some([0xE8, 0x7A, 0x41, 255]));
    }

    /// A Shaded Relief without a ramp or rock, lit from `azimuth` and `altitude`.
    fn grey_relief(azimuth: f64, altitude: f64, z_factor: f64, shadow: f64, sky: f64) -> RasterRenderer {
        RasterRenderer::ShadedRelief {
            band: 0,
            ramp: None,
            azimuth,
            altitude,
            z_factor,
            shadow,
            sky,
            texture: 0.0,
            fill: 0.0,
            rock: None,
            ambient: None,
            balanced: false,
            shadow_softness: None,
            aerial: 0.0,
            terrain_type: 0.0,
            flats: None,
            generalize: 0.0,
            sun_color: None,
            shadow_color: None,
            adapt: 0.0,
            z_adjust: None,
            tones: None,
            rock_hachures: None,
            stops: None,
        }
    }

    /// The legend names a class as the file does (#889), and gives the value of one it doesn't.
    #[test]
    fn legend_labels_classes_with_their_names() {
        let gt = GeoTransform { origin_x: 10.0, origin_y: 50.0, pixel_width: 0.5, pixel_height: -0.5 };
        let mut palette = vec![[0, 0, 0, 0]; 256];
        palette[1..4].copy_from_slice(&[[239, 235, 221, 255], [255, 231, 160, 255], [253, 190, 110, 255]]);
        let mut r =
            Raster::new("slope", 3, 1, vec![vec![1.0, 2.0, 3.0]], gt, Crs::LonLat, None, ColorHint::Palette(palette), "UInt8").unwrap();
        r.bands[0].classes = vec!["no data".into(), "0-5 %".into(), String::new(), "15-30 %".into()];
        let labels = |rl: &RasterLayer| -> Vec<String> {
            rl.legend()
                .into_iter()
                .map(|e| match e {
                    RasterLegend::Class { label, .. } => label,
                    other => panic!("{other:?}"),
                })
                .collect()
        };
        let mut rl = RasterLayer::from_path(r.clone(), "slope.tif");
        rl.style.renderer = RasterRenderer::colormap();
        assert_eq!(labels(&rl), ["0-5 %", "2", "15-30 %"]);
        rl.style.renderer = unique_values(&r, 0, Ramp::Harbour);
        assert_eq!(labels(&rl), ["0-5 %", "2", "15-30 %"]);
        r.bands[0].classes.clear();
        rl.data = Some(LayerPixels::new(Arc::new(r)));
        assert_eq!(labels(&rl), ["1", "2", "3"], "no names: the values, as before");
    }

    /// A layout's legend lists a classified raster's classes as the Layers pane draws them (#1679):
    /// those the raster holds, or every class of a Unique Values or Classify renderer with
    /// `all_classes`; a colour table the values it holds either way; a ramp or bands none.
    #[test]
    fn legend_classes_are_the_panes_rows_the_raster_holds() {
        let gt = GeoTransform { origin_x: 10.0, origin_y: 50.0, pixel_width: 0.5, pixel_height: -0.5 };
        let mut palette = vec![[0, 0, 0, 0]; 256];
        for v in 1..=7u8 {
            palette[usize::from(v)] = [v * 30, 100, 200 - v * 20, 255];
        }
        // Five classes held (1 to 5), two named in the file.
        let values: Vec<f32> = (1..=5).map(|v| v as f32).collect();
        let mut r = Raster::new("lc", 5, 1, vec![values], gt, Crs::LonLat, None, ColorHint::Palette(palette), "UInt8").unwrap();
        r.bands[0].classes = vec![String::new(), "Forest".into(), String::new(), "Pasture".into()];
        let mut rl = RasterLayer::from_path(r, "lc.tif");
        let labels = |rl: &RasterLayer, all: bool| -> Vec<String> { rl.legend_classes(all).unwrap().into_iter().map(|(_, l)| l).collect() };
        let pane = |rl: &RasterLayer| -> Vec<(Rgba, String)> {
            rl.legend()
                .into_iter()
                .filter_map(|e| match e {
                    RasterLegend::Class { color, label } => Some((color, label)),
                    _ => None,
                })
                .collect()
        };
        rl.style.renderer = RasterRenderer::colormap();
        assert_eq!(labels(&rl, false), ["Forest", "2", "Pasture", "4", "5"]);
        assert_eq!(rl.legend_classes(true), rl.legend_classes(false), "a colour table: the values held either way");
        assert_eq!(rl.legend_classes(false).unwrap(), pane(&rl), "the pane's colours and labels");
        // Unique values for 1 to 7: the raster holds five.
        let unique = (1..=7u8).map(|v| (f64::from(v), Rgba::rgb(v * 30, 0, 0))).collect();
        rl.style.renderer = RasterRenderer::UniqueValues { band: 0, ramp: Ramp::Harbour, values: unique, class_labels: BTreeMap::new() };
        assert_eq!(labels(&rl, false), ["Forest", "2", "Pasture", "4", "5"]);
        assert_eq!(labels(&rl, true), ["Forest", "2", "Pasture", "4", "5", "6", "7"]);
        assert_eq!(rl.legend_classes(true).unwrap(), pane(&rl), "every class: the pane's rows");
        assert_eq!(rl.legend_classes(false).unwrap()[0].0, Rgba::rgb(30, 0, 0));
        // A value its mask hides is left out, held or not.
        rl.style.mask = RasterMask { values: vec![2.0, 6.0], ..RasterMask::default() };
        assert_eq!(labels(&rl, false), ["Forest", "Pasture", "4", "5"]);
        assert_eq!(labels(&rl, true), ["Forest", "Pasture", "4", "5", "7"]);
        rl.style.mask = RasterMask::default();
        // Class breaks: values 1 to 5 fall in the first three of four classes.
        let breaks = vec![2.0, 4.0, 10.0, 20.0];
        rl.style.renderer = RasterRenderer::Classify {
            band: 0,
            method: ClassMethod::EqualInterval,
            ramp: Ramp::Harbour,
            breaks,
            classes: 4,
            class_labels: BTreeMap::new(),
            class_colors: BTreeMap::new(),
        };
        assert_eq!(labels(&rl, false), ["1 – 2", "2 – 4", "4 – 10"]);
        assert_eq!(labels(&rl, true), ["1 – 2", "2 – 4", "4 – 10", "10 – 20"]);
        assert!(!rl.classes_unknown(), "breaks, not a colour table");
        // Read whole: its statistics are its own. Read in place: an overview's, said unless every
        // class of its breaks is listed.
        assert!(!rl.classes_from_overview(false));
        rl.in_place = true;
        assert!(rl.classes_from_overview(false) && !rl.classes_from_overview(true));
        rl.style.renderer = RasterRenderer::colormap();
        assert!(rl.classes_from_overview(true), "a colour table lists what the overview holds either way");
        rl.in_place = false;
        assert!(!rl.classes_unknown(), "its values are known");
        // A ramp and bands have no classes: a colorbar keys them, or nothing does.
        rl.style.renderer = RasterRenderer::Stretch { band: 0, ramp: Ramp::Harbour, invert: false, stops: None };
        assert_eq!(rl.legend_classes(false), None);
        rl.style.renderer = RasterRenderer::Rgb { red: 0, green: 0, blue: 0 };
        assert_eq!(rl.legend_classes(true), None);
    }

    /// Without an enumerated statistics list, Unique Values lists all configured classes; neither
    /// an overview nor masked sampling can then hide a class from the legend.
    #[test]
    fn unique_values_listing_every_class_has_no_missing_class_warning() {
        let side = 2049u32;
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.01, pixel_height: -0.01 };
        let cells = (0..side * side).map(|i| (i % 1000) as f32).collect();
        let raster = Raster::new("many", side, side, vec![cells], gt, Crs::LonLat, None, ColorHint::Gray, "UInt16").unwrap();
        assert!(raster.bands[0].stats.categories.is_none());
        let mut layer = RasterLayer::from_path(raster, "many.tif");
        layer.style.renderer = RasterRenderer::UniqueValues {
            band: 0,
            ramp: Ramp::Harbour,
            values: (0..1000).map(|v| (f64::from(v), Rgba::rgb(30, 100, 200))).collect(),
            class_labels: BTreeMap::new(),
        };
        layer.in_place = true;
        assert_eq!(layer.legend_classes(false).unwrap().len(), 1000);
        assert!(!layer.classes_from_overview(false));
        layer.style.mask = RasterMask { values: vec![999.0], ..RasterMask::default() };
        assert_eq!(layer.legend_classes(false).unwrap().len(), 999);
        assert!(!layer.classes_from_sample(false) && !layer.classes_from_overview(false));
        // Once a sampled subset supplies the legend, the rare-class warning applies again.
        layer.style.mask = RasterMask { min: Some(0.0), max: Some(3.0), ..RasterMask::default() };
        // Sampling every second cell sees 0 and 2, missing the configured odd values.
        assert_eq!(layer.legend_classes(false).unwrap().len(), 2);
        assert!(layer.classes_from_sample(false) && layer.classes_from_overview(false));
        assert!(!layer.classes_from_sample(true) && !layer.classes_from_overview(true));
    }

    /// A colour table has no entry for a negative value, and the map draws none: neither the
    /// Layers pane nor a legend lists it (#1679), where `as usize` would have taken entry 0.
    #[test]
    fn a_colour_table_lists_no_negative_value() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.01, pixel_height: -0.01 };
        let mut palette = vec![[0, 0, 0, 0]; 256];
        palette[0] = [10, 20, 30, 255];
        palette[1] = [200, 0, 0, 255];
        palette[2] = [0, 200, 0, 255];
        let values = vec![-1.0, 1.0, 2.0];
        let r = Raster::new("change", 3, 1, vec![values], gt, Crs::LonLat, None, ColorHint::Palette(palette), "Int16").unwrap();
        assert_eq!(r.bands[0].stats.categories.as_deref(), Some(&[-1.0, 1.0, 2.0][..]));
        let mut rl = RasterLayer::from_path(r, "change.tif");
        rl.style.renderer = RasterRenderer::colormap();
        let labels: Vec<String> = rl.legend_classes(false).unwrap().into_iter().map(|(_, l)| l).collect();
        assert_eq!(labels, ["1", "2"]);
        assert_eq!(rl.legend().len(), 2, "the Layers pane alike");
    }

    /// A fully transparent entry of a colour table (a background value) draws nothing on the map:
    /// neither the Layers pane nor a legend lists it, as a colorbar leaves it out (#1679).
    #[test]
    fn a_colour_table_lists_no_transparent_entry() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.01, pixel_height: -0.01 };
        let mut palette = vec![[0, 0, 0, 0]; 256];
        palette[1] = [200, 0, 0, 255];
        palette[2] = [0, 200, 0, 255];
        let values = vec![0.0, 1.0, 2.0];
        let r = Raster::new("clip", 3, 1, vec![values], gt, Crs::LonLat, None, ColorHint::Palette(palette), "UInt8").unwrap();
        let mut rl = RasterLayer::from_path(r, "clip.tif");
        rl.style.renderer = RasterRenderer::colormap();
        let labels: Vec<String> = rl.legend_classes(false).unwrap().into_iter().map(|(_, l)| l).collect();
        assert_eq!(labels, ["1", "2"], "0 is transparent: not a class the map draws");
        assert_eq!(rl.legend().len(), 2, "the Layers pane alike");
    }

    /// The composite's histogram shows the colours after the red, green and blue curves, which
    /// it is applied after; a channel's shows the colours before any curve (#3148).
    #[test]
    fn the_composite_histogram_follows_the_channel_curves() {
        use crate::curve::Channel;
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.01, pixel_height: -0.01 };
        let r = Raster::new("grey", 2, 1, vec![vec![0.0, 255.0]], gt, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
        let mut style = RasterStyle::default_for(&r);
        let top = |h: [u32; 256]| h.iter().rposition(|n| *n > 0);
        let luma = |c: [u8; 4]| ((u32::from(c[0]) * 299 + u32::from(c[1]) * 587 + u32::from(c[2]) * 114 + 500) / 1000) as usize;
        let drawn = |style: &RasterStyle| Colorizer::new(style, &r, None).color(&[255.0], None).unwrap_or_default();
        let plain = drawn(&style);
        assert_eq!(top(style.tone_histogram(&r, None, Channel::All)), Some(luma(plain)));
        style.curve.set(Channel::Red, vec![[0, 0], [255, 128]]);
        let after_red = drawn(&style);
        assert_ne!(after_red, plain, "the red curve changes the colour");
        style.curve.set(Channel::All, vec![[0, 40], [255, 200]]);
        // The brightest colour after the red curve, its luma, the composite left out.
        assert_eq!(top(style.tone_histogram(&r, None, Channel::All)), Some(luma(after_red)));
        assert_eq!(top(style.tone_histogram(&r, None, Channel::Red)), Some(usize::from(plain[0])), "before the red curve");
        assert_eq!(style.tone_histogram(&r, None, Channel::All).iter().sum::<u32>(), 2);
    }

    /// A legend's class swatches are the colours the map draws: through the tone curve (#3148).
    #[test]
    fn legend_swatches_go_through_the_curve() {
        use crate::curve::Channel;
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.01, pixel_height: -0.01 };
        let r = Raster::new("lc", 2, 1, vec![vec![1.0, 2.0]], gt, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
        let mut rl = RasterLayer::from_path(r, "lc.tif");
        let values = vec![(1.0, Rgba::rgb(255, 255, 255)), (2.0, Rgba::rgb(0, 100, 200))];
        rl.style.renderer = RasterRenderer::UniqueValues { band: 0, ramp: Ramp::Harbour, values, class_labels: BTreeMap::new() };
        let swatches = |rl: &RasterLayer| rl.legend_classes(true).unwrap_or_default().into_iter().map(|(c, _)| c).collect::<Vec<_>>();
        assert_eq!(swatches(&rl), [Rgba::rgb(255, 255, 255), Rgba::rgb(0, 100, 200)]);
        rl.style.curve.set(Channel::Red, vec![[0, 0], [255, 128]]);
        let drawn = swatches(&rl);
        assert_eq!(drawn.first(), Some(&Rgba::rgb(128, 255, 255)), "white, its red halved as the map draws it");
        let c = Colorizer::new(&rl.style, rl.preview_ok("checking resident pixels").map(Arc::as_ref).unwrap(), None);
        assert_eq!(drawn.get(1).map(|c| c.0), c.color(&[2.0], None), "the swatch is the pixel's colour");
    }

    /// A mask decides what a legend lists (#1679): one hiding every pixel leaves no Unique Values
    /// class, unless every class is asked for; a colour table over 300 values that a mask brings
    /// down to five lists those five; a mask over more cells than its statistics read is a sample.
    #[test]
    fn legend_classes_follow_the_mask() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.01, pixel_height: -0.01 };
        let r = Raster::new("lc", 3, 1, vec![vec![1.0, 2.0, 3.0]], gt, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
        let mut rl = RasterLayer::from_path(r, "lc.tif");
        let unique = (1..=4u8).map(|v| (f64::from(v), Rgba::rgb(v * 30, 0, 0))).collect();
        rl.style.renderer = RasterRenderer::UniqueValues { band: 0, ramp: Ramp::Harbour, values: unique, class_labels: BTreeMap::new() };
        // Every pixel hidden; the class for 4, which the raster doesn't hold, isn't.
        rl.style.mask = RasterMask { values: vec![1.0, 2.0, 3.0], ..RasterMask::default() };
        assert_eq!(rl.legend_classes(false), Some(Vec::new()), "nothing drawn, nothing listed");
        assert_eq!(rl.legend_classes(true).map(|c| c.len()), Some(1), "every class asked for: those the mask doesn't hide");
        assert!(!rl.classes_from_sample(false), "three cells, read whole");
        // A colour table over 300 values: none listed, unless a mask leaves few.
        let mut palette = vec![[0, 0, 0, 0]; 256];
        for (i, c) in palette.iter_mut().enumerate() {
            *c = [i as u8, 100, 255 - i as u8, 255];
        }
        let values: Vec<f32> = (0..300).map(|v| v as f32).collect();
        let mut r = Raster::new("many", 300, 1, vec![values], gt, Crs::LonLat, None, ColorHint::Palette(palette), "UInt16").unwrap();
        r.bands[0].classes = vec![String::new(), "Forest".into()];
        let mut rl = RasterLayer::from_path(r, "many.tif");
        rl.style.renderer = RasterRenderer::colormap();
        assert!(rl.classes_unknown() && rl.legend_classes(false) == Some(Vec::new()));
        rl.style.mask = RasterMask { min: Some(1.0), max: Some(5.0), ..RasterMask::default() };
        let labels: Vec<String> = rl.legend_classes(false).unwrap().into_iter().map(|(_, l)| l).collect();
        assert_eq!(labels, ["Forest", "2", "3", "4", "5"]);
        assert!(!rl.classes_unknown());
        assert_eq!(rl.legend_classes(false).unwrap()[0].0, Rgba([1, 100, 254, 255]), "its colour in the table");
        // Past the cells a mask's statistics read: a sample, said unless every class is listed.
        let side = 2049u32;
        let cells: Vec<f32> = (0..side * side).map(|i| (i % 4 + 1) as f32).collect();
        let r = Raster::new("big", side, side, vec![cells], gt, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
        let mut rl = RasterLayer::from_path(r, "big.tif");
        let unique = (1..=4u8).map(|v| (f64::from(v), Rgba::rgb(v * 30, 0, 0))).collect();
        rl.style.renderer = RasterRenderer::UniqueValues { band: 0, ramp: Ramp::Harbour, values: unique, class_labels: BTreeMap::new() };
        assert!(!rl.classes_from_sample(false), "no mask: the band's own statistics");
        rl.style.mask = RasterMask { values: vec![4.0], ..RasterMask::default() };
        assert!(rl.classes_from_sample(false) && !rl.classes_from_sample(true));
        // A mask hiding every pixel: no class listed, so none missing from a sample or an overview.
        rl.in_place = true;
        assert!(rl.classes_from_overview(false), "read in place, a class can be missing");
        rl.style.mask = RasterMask { values: vec![1.0, 2.0, 3.0, 4.0], ..RasterMask::default() };
        assert_eq!(rl.legend_classes(false), Some(Vec::new()));
        assert!(!rl.classes_from_sample(false) && !rl.classes_from_overview(false));
    }

    /// Class breaks over a raster with too many values to list them: the classes from its lowest
    /// value's to its highest's (#1679).
    #[test]
    fn legend_classes_of_breaks_over_many_values_follow_the_range() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.01, pixel_height: -0.01 };
        // 1,000 distinct values from 100 to 199.9: no categories.
        let values: Vec<f32> = (0..1000).map(|i| 100.0 + i as f32 / 10.0).collect();
        let r = Raster::new("dem", 1000, 1, vec![values], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        assert!(r.bands[0].stats.categories.is_none());
        let mut rl = RasterLayer::from_path(r, "dem.tif");
        let breaks = vec![50.0, 120.0, 150.0, 200.0, 300.0];
        rl.style.renderer = RasterRenderer::Classify {
            band: 0,
            method: ClassMethod::EqualInterval,
            ramp: Ramp::Harbour,
            breaks,
            classes: 5,
            class_labels: BTreeMap::new(),
            class_colors: BTreeMap::new(),
        };
        let n = |all| rl.legend_classes(all).unwrap().len();
        assert_eq!((n(false), n(true)), (3, 5), "120, 150 and 200: the classes 100 to 199.9 fall in");
        // By a colour table, over values it can't list: no class, said by `classes_unknown`.
        rl.style.renderer = RasterRenderer::colormap();
        assert_eq!(rl.legend_classes(false), Some(Vec::new()));
        assert!(rl.classes_unknown());
    }

    /// A following layer's dates are its steps from `offset` on, one each: repair keeps them as
    /// they are when they are in order, and follows none rather than the wrong step otherwise.
    #[test]
    fn zarr_dates_keep_their_steps() {
        let zt = |dates: Vec<f64>| {
            let mut z = ZarrTime {
                store: "s".into(),
                variable: "t".into(),
                index: Vec::new(),
                dim: "time".into(),
                offset: 3,
                dates,
                crs: None,
                window: None,
                shown: Some(1),
                read_generation: 0,
            };
            z.repair();
            z
        };
        let ok = zt(vec![1.0, 2.0, 5.0]);
        assert_eq!((ok.dates, ok.shown), (vec![1.0, 2.0, 5.0], None));
        for bad in [vec![2.0, 1.0], vec![1.0, 1.0, 2.0], vec![1.0, f64::NAN]] {
            assert!(zt(bad.clone()).dates.is_empty(), "{bad:?}");
        }
    }

    /// A following layer's window is part of each step's selection, as `zarr::Selection::parse`
    /// reads it; repair keeps one a read refuses (a project edited by hand), never dropping it to
    /// the whole map.
    #[test]
    fn a_zarr_window_is_in_each_steps_selection() {
        let mut z = ZarrTime {
            variable: "t".into(),
            index: vec![("level".into(), 2)],
            dim: "time".into(),
            offset: 3,
            dates: vec![1.0, 2.0],
            window: Some([4, 1, 9, 3]),
            ..Default::default()
        };
        z.repair();
        assert_eq!(z.selection(1), "t[time=4,level=2,cells=4:1:9:3]");
        z.window = Some([4, 1, 5, 3]);
        z.repair();
        assert_eq!((z.window, z.selection(0)), (Some([4, 1, 5, 3]), "t[time=3,level=2,cells=4:1:5:3]".to_string()));
    }

    fn dem() -> Raster {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 4.0, pixel_width: 1.0, pixel_height: -1.0 };
        let data: Vec<f32> = (0..16).map(|i| (i % 4 + i / 4) as f32).collect();
        Raster::new("dem", 4, 4, vec![data], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap()
    }

    fn palette_layer_with_adjustments() -> RasterLayer {
        let mut r = dem();
        r.color = ColorHint::Palette(vec![[90, 120, 180, 255]; 7]);
        let mut layer = RasterLayer::from_path(r, "palette.tif");
        layer.style.stretch = Stretch::custom(0.0, 6.0);
        layer.style.dra = true;
        layer.style.resampling = Resampling::Bilinear;
        layer.style.brightness = 0.2;
        layer.style.contrast = 0.3;
        layer.style.gamma = 1.4;
        layer.style.rotation = 17.0;
        layer.style.mask = RasterMask { values: vec![3.0], min: Some(0.0), max: Some(8.0), inside: false };
        layer.style.curve.all = vec![[0, 0], [128, 64], [255, 255]];
        layer
    }

    /// A rotation doesn't depend on the pixels, so one set while the overview is read is in the
    /// preview's style and kept as the pixels land: in the file's own look or its address's, after
    /// a read that failed, and in a project saved meanwhile. The rest of the style is the look the
    /// pixels give.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_rotation_set_while_the_overview_reads_is_kept_as_it_lands() {
        let ranged = AddressLook { bands: Vec::new(), range: Some((1.0, 5.0)) };
        for look in [None, Some(ranged)] {
            let mut finish = None;
            let mut layer = RasterLayer::opening_tiled("dem.tif".into(), dem(), false, |done| finish = Some(done));
            layer.look = look;
            let mut plain = layer.clone();
            layer.style.rotation = 30.0;
            assert_eq!(layer.preview_style(&dem()), RasterStyle { rotation: 30.0, ..plain.preview_style(&dem()) });
            // Saved before the pixels landed, read again by the project opened.
            let mut reopened: RasterLayer = serde_json::from_str(&serde_json::to_string(&layer).unwrap()).unwrap();
            reopened.land(Err("no answer".into()));
            assert_eq!(reopened.style.rotation, 30.0);
            reopened.land(Ok(Arc::new(dem())));
            finish.unwrap()(Ok((dem(), false)));
            assert!(!layer.poll_reload() && !plain.poll_reload());
            assert_eq!(plain.style.rotation, 0.0);
            let turned = RasterStyle { rotation: 30.0, ..plain.style.clone() };
            assert_eq!(layer.style, turned);
            assert_eq!(reopened.style, turned);
        }
    }

    #[test]
    fn palette_loss_repairs_only_the_renderer() {
        let r = dem();
        let mut style = palette_layer_with_adjustments().style;
        let mut expected = style.clone();
        expected.renderer = RasterRenderer::Stretch { band: 0, ramp: Ramp::gray(), invert: false, stops: None };
        style.repair(&r);
        assert_eq!(style, expected);
    }

    #[test]
    fn palette_loss_landing_keeps_adjustments_and_shared_pixels() {
        let mut layer = palette_layer_with_adjustments();
        let mut expected = layer.style.clone();
        expected.renderer = RasterStyle::default_for(&dem()).renderer;
        let pixels = Arc::new(dem());
        layer.land(Ok(pixels.clone()));
        assert_eq!(layer.style, expected);
        assert!(Arc::ptr_eq(layer.preview_ok("checking resident pixels").unwrap(), &pixels), "repair must not copy the raster's pixels");
    }

    #[test]
    fn palette_loss_is_reported_once_even_after_pixel_notices_were_consumed() {
        use rustgis_data::loss::LossCode;
        let mut layer = palette_layer_with_adjustments();
        assert!(layer.lost_unsaid().is_empty());
        layer.land(Ok(Arc::new(dem())));
        // Another read before the notice is consumed must not clear the pending repair.
        layer.land(Ok(Arc::new(dem())));
        let lost = layer.lost_unsaid();
        assert_eq!(lost.len(), 1, "{lost:?}");
        assert_eq!(lost[0].loss, Some(LossCode::ChangedRepaired));
        assert!(lost[0].text.contains("Colormap") && lost[0].text.contains("colour table"));
        assert!(layer.lost_unsaid().is_empty());
        layer.land(Ok(Arc::new(dem())));
        assert!(layer.lost_unsaid().is_empty(), "the fallback already happened, so don't warn again");
    }

    #[test]
    fn palette_loss_reload_keeps_adjustments_and_reports_once() {
        use rustgis_data::loss::LossCode;
        // As an embedded source whose pixels changed before the project reopened.
        let bytes = rustgis_data::raster::geotiff::write(&dem(), 0).unwrap();
        let mut layer = palette_layer_with_adjustments();
        layer.embedded = Some(Arc::new(bytes));
        layer.file_name = Some("changed.tif".into());
        layer.path = None;
        let saved = serde_json::to_string(&layer).unwrap();
        let mut restored: RasterLayer = serde_json::from_str(&saved).unwrap();
        let mut expected = layer.style;
        expected.renderer = RasterStyle::default_for(&dem()).renderer;
        restored.reload().unwrap();
        assert_eq!(restored.style, expected);
        assert_eq!(restored.lost_unsaid().iter().filter(|n| n.loss == Some(LossCode::ChangedRepaired)).count(), 1);
        restored.reload().unwrap();
        assert!(restored.lost_unsaid().is_empty());
    }

    #[test]
    fn palette_loss_unchanged_palette_keeps_style_without_a_notice() {
        let mut layer = palette_layer_with_adjustments();
        let original = layer.style.clone();
        let pixels = layer.preview_ok("checking resident pixels").unwrap().clone();
        layer.land(Ok(pixels));
        assert_eq!(layer.style, original);
        assert!(layer.lost_unsaid().is_empty());
    }

    #[test]
    fn palette_loss_path_reload_keeps_style_but_explicit_relink_still_refuses_it() {
        struct File(std::path::PathBuf);
        impl Drop for File {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let file = File(std::env::temp_dir().join(format!("rustgis-3894-reload-{}.tif", std::process::id())));
        std::fs::write(&file.0, rustgis_data::raster::geotiff::write(&dem(), 0).unwrap()).unwrap();
        let mut layer = palette_layer_with_adjustments();
        let original = layer.style.clone();
        assert!(layer.relinked(file.0.to_str().unwrap(), None).unwrap_err().contains("no color palette"));
        assert_eq!(layer.style, original, "refused source repair leaves the original style intact");
        layer.path = Some(file.0.to_str().unwrap().into());
        layer.reload().unwrap();
        let mut expected = original;
        expected.renderer = RasterStyle::default_for(&dem()).renderer;
        assert_eq!(layer.style, expected);
        assert_eq!(layer.lost_unsaid().iter().filter(|n| n.loss == Some(rustgis_data::loss::LossCode::ChangedRepaired)).count(), 1);
    }

    /// A layer sharing another's file gets that file back when read, though two layers have one id
    /// (a project edited by hand or corrupted), whichever of theirs it shares.
    #[test]
    fn a_shared_file_is_read_back_though_two_layers_have_one_id() {
        #[derive(Serialize, Deserialize)]
        struct Saved {
            #[serde(with = "shared_files")]
            layers: Vec<crate::Layer>,
        }
        let (a, b) = (Arc::new(b"first".to_vec()), Arc::new(b"second".to_vec()));
        let layer = |id, file: &Arc<Vec<u8>>| crate::Layer::new_raster(id, "pdf", RasterLayer::from_shared(dem(), "a.pdf", file.clone()));
        // Either order: an id two layers have can't tell them apart.
        for (layers, want) in [
            (vec![layer(1, &a), layer(1, &b), layer(2, &a)], [b"first".as_slice(), b"second", b"first"]),
            (vec![layer(1, &b), layer(1, &a), layer(2, &a)], [b"second".as_slice(), b"first", b"first"]),
        ] {
            let text = serde_json::to_string(&Saved { layers }).unwrap();
            let read: Saved = serde_json::from_str(&text).unwrap();
            let files: Vec<&[u8]> = read.layers.iter().map(|l| l.raster.as_ref().unwrap().embedded.as_ref().unwrap().as_slice()).collect();
            assert_eq!(files, want);
        }
    }

    /// A file shared through an id two layers have (a project edited by hand or corrupted) can't
    /// say whose file is meant: the layer sharing it is left without data, not given the other
    /// layer's file. A unique id still lends its file.
    #[test]
    fn a_file_shared_through_an_id_two_layers_have_is_not_guessed() {
        #[derive(Serialize, Deserialize)]
        struct Saved {
            #[serde(with = "shared_files")]
            layers: Vec<crate::Layer>,
        }
        let (a, b, c) = (Arc::new(b"first".to_vec()), Arc::new(b"second".to_vec()), Arc::new(b"third".to_vec()));
        let layer = |id, file: &Arc<Vec<u8>>| crate::Layer::new_raster(id, "pdf", RasterLayer::from_shared(dem(), "a.pdf", file.clone()));
        let layers = vec![layer(1, &a), layer(2, &b), layer(3, &a), layer(4, &c), layer(5, &c)];
        let mut text: serde_json::Value = serde_json::to_value(Saved { layers }).unwrap();
        // Layer 3 shares layer 1's file; the hand edit gives layer 2 the id 1 too.
        assert_eq!(text["layers"][2]["raster"]["embedded_same"], serde_json::json!(1));
        text["layers"][1]["id"] = serde_json::json!(1);
        let read: Saved = serde_json::from_value(text).unwrap();
        let files: Vec<Option<&[u8]>> =
            read.layers.iter().map(|l| l.raster.as_ref().unwrap().embedded.as_ref().map(|f| f.as_slice())).collect();
        assert_eq!(files, [Some(b"first".as_slice()), Some(b"second"), None, Some(b"third"), Some(b"third")]);
        let lost: Vec<bool> = read.layers.iter().map(|l| l.raster.as_ref().unwrap().embedded_lost).collect();
        assert_eq!(lost, [false, false, true, false, false]);
    }

    /// What reading the pixels lost is said once; a look applied after that (bands the file
    /// hasn't) says what it lost on its own, not the pixels' losses again.
    #[test]
    fn a_look_applied_after_the_losses_were_said_says_its_own_alone() {
        let mut r = dem();
        r.lost.push("its colour table is left out");
        let mut rl = RasterLayer::in_place(r, "test://look-later.tif");
        assert_eq!(rl.lost_unsaid(), vec!["its colour table is left out".to_string()]);
        assert!(rl.lost_unsaid().is_empty());
        let mut rl = rl.with_look(AddressLook { bands: vec![9], range: None });
        let said = rl.lost_unsaid();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(!said[0].contains("colour table"), "{said:?}");
        assert!(rl.lost_unsaid().is_empty());
        // A look applied before they are said is said with them, once.
        let mut r = dem();
        r.lost.push("its colour table is left out");
        let mut rl = RasterLayer::in_place(r, "test://look-first.tif").with_look(AddressLook { bands: vec![9], range: None });
        assert_eq!(rl.lost_unsaid().len(), 2);
        assert!(rl.lost_unsaid().is_empty());
    }

    /// A layer saved before its pixels arrived takes its address's range when they do, which may
    /// be of the inverted values: said (#2761).
    #[test]
    fn an_address_range_saved_before_its_pixels_is_said() {
        let mut r = dem();
        r.white_is_zero = true;
        let mut rl = RasterLayer::from_path(dem(), "scene.tif");
        (rl.restyle, rl.look) = (true, Some(AddressLook { bands: Vec::new(), range: Some((1.0, 2.0)) }));
        (rl.values_checked, rl.data) = (false, None);
        rl.land(Ok(Arc::new(r)));
        assert!(matches!(rl.style.stretch, Stretch::Custom { .. }));
        assert!(rl.lost_unsaid().iter().any(|n| format!("{n:?}").contains("0 is white")));
    }

    /// However it is stretched, a raster whose 0 is white draws each value as one whose 0 is black
    /// draws it mirrored, as it was drawn when its values were inverted as they were read (#2761).
    #[test]
    fn white_is_zero_draws_as_the_mirrored_values() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 0.0, pixel_width: 1.0, pixel_height: -1.0 };
        let of = |v: Vec<f32>| Raster::new("g", v.len() as u32, 1, vec![v], gt, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
        let spread: Vec<f32> = (0..2000).map(|i| ((i * i) % 211 + 20) as f32).collect();
        // Nine cells in ten one value, and two values alone.
        let skewed: Vec<f32> = (0..2000).map(|i| if i % 10 > 0 { 5.0 } else { (i % 250) as f32 }).collect();
        let two: Vec<f32> = (0..2000).map(|i| if i % 10 > 0 { 0.0 } else { 255.0 }).collect();
        for values in [spread, skewed, two] {
            let mirrored = of(values.iter().map(|v| 255.0 - v).collect());
            let mut white = of(values.clone());
            white.white_is_zero = true;
            for stretch in [
                Stretch::None,
                Stretch::MinMax,
                Stretch::PercentClip { low: 0.5, high: 0.5 },
                Stretch::PercentClip { low: 0.0, high: 25.0 },
                Stretch::PercentClip { low: 10.0, high: 0.0 },
                Stretch::StandardDeviation { n: 1.0 },
                Stretch::HistogramEqualize,
            ] {
                for invert in [false, true] {
                    let mut style = RasterStyle::default_for(&white);
                    style.renderer = RasterRenderer::Stretch { band: 0, ramp: Ramp::gray(), invert, stops: None };
                    style.stretch = stretch;
                    let (a, b) = (Colorizer::new(&style, &white, None), Colorizer::new(&style, &mirrored, None));
                    for v in &values {
                        let (a, b) = (a.color(&[*v], None).unwrap()[0], b.color(&[255.0 - v], None).unwrap()[0]);
                        assert!(a.abs_diff(b) <= 1, "{stretch:?}, inverted {invert}, value {v}: {a}, not {b}");
                    }
                }
            }
        }
    }

    /// A layer opened with its file missing is checked when the file is found: its style's values are
    /// said once, and not again by another repair (#2761).
    #[test]
    fn a_repaired_layer_says_its_values_are_stored() {
        let mut r = dem();
        r.white_is_zero = true;
        let path = std::env::temp_dir().join(format!("rustgis-repaired-white-{}.tif", std::process::id()));
        std::fs::write(&path, rustgis_data::raster::geotiff::write(&r, 0).unwrap()).unwrap();
        let mut rl = RasterLayer::from_path(r, "gone.tif");
        rl.style.stretch = Stretch::custom(1.0, 2.0);
        // As a project opens it, its file missing.
        (rl.values_checked, rl.data) = (false, None);
        let said = |rl: &mut RasterLayer| rl.lost_unsaid().iter().any(|n| format!("{n:?}").contains("0 is white"));
        let mut found = rl.relinked(path.to_str().unwrap(), None).unwrap();
        assert!(said(&mut found));
        assert!(!said(&mut found.relinked(path.to_str().unwrap(), None).unwrap()));
        std::fs::remove_file(&path).unwrap();
    }

    /// A layer whose file is missing keeps the read's code, named by its file once, for the
    /// interface to say its plain cause; a file that isn't a raster keeps the reader's words.
    #[test]
    fn a_missing_raster_file_keeps_its_code() {
        struct TempDir(std::path::PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = TempDir(std::env::temp_dir().join(format!("rustgis-missing-raster-{}", std::process::id())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let missing = dir.0.join("dem.tif");
        let mut rl = RasterLayer::from_path(dem(), missing.to_str().unwrap());
        let e = rl.reload().unwrap_err();
        assert!(e.starts_with(&format!("[error.file-not-found] {}: ", missing.display())), "{e}");
        assert_eq!(e.matches("dem.tif").count(), 1, "{e}");
        assert_eq!(rl.error.as_deref(), Some(e.as_str()));
        let junk = dir.0.join("junk.tif");
        std::fs::write(&junk, b"not a raster").unwrap();
        let mut rl = RasterLayer::from_path(dem(), junk.to_str().unwrap());
        let e = rl.reload().unwrap_err();
        assert!(!e.starts_with('['), "{e}");

        // `read_error` prefixes any coded error with its file, and leaves uncoded or unnamed ones unchanged.
        for (err, expected_code) in [
            (
                rustgis_data::DataError::from(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied")),
                "[error.permission-denied] ",
            ),
            (rustgis_data::DataError::Login("token needed".into()), "[error.source-access-denied] "),
            (rustgis_data::DataError::MissingGeoreferencing("no transform".into()), "[error.missing-georeferencing] "),
            (rustgis_data::DataError::NoReader("unknown".into()), "[error.unsupported-format] "),
        ] {
            let named = read_error(&err, Some("/data/dem.tif"));
            assert!(named.starts_with(&format!("{expected_code}/data/dem.tif: ")), "{named}");
            assert_eq!(named.matches("dem.tif").count(), 1, "{named}");
            assert_eq!(read_error(&err, None), err.to_string());
        }
        let uncoded = rustgis_data::DataError::Format("not a GeoTIFF".into());
        assert_eq!(read_error(&uncoded, Some("/data/dem.tif")), uncoded.to_string());
    }

    /// A 1-bit grey picture opens black and white, including a warped scan with alpha;
    /// grey files of 2 or 4 bits with few values still open as classes.
    #[test]
    fn a_one_bit_scan_is_black_and_white() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
        let mut r = Raster::new("scan", 2, 2, vec![vec![0.0, 1.0, 1.0, 0.0]], gt, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
        assert!(matches!(RasterStyle::default_for(&r).renderer, RasterRenderer::UniqueValues { .. }), "classes, from no file");
        for bits in [2, 4] {
            r.sample_bits = Some(bits);
            assert!(matches!(RasterStyle::default_for(&r).renderer, RasterRenderer::UniqueValues { .. }), "{bits}-bit classes");
        }
        r.sample_bits = Some(1);
        let style = RasterStyle::default_for(&r);
        assert!(matches!(style.renderer, RasterRenderer::Stretch { .. }) && style.stretch == Stretch::MinMax, "{style:?}");
        let drawn = |r: &Raster| {
            let c = Colorizer::new(&style, r, None);
            [0.0, 1.0].map(|v| c.color(&[v], None).unwrap())
        };
        assert_eq!(drawn(&r), [[0, 0, 0, 255], [255, 255, 255, 255]]);
        r.white_is_zero = true;
        assert_eq!(drawn(&r), [[255, 255, 255, 255], [0, 0, 0, 255]]);
        for value in [0.0, 1.0] {
            let mut constant =
                Raster::new("blank scan", 2, 2, vec![vec![value; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
            constant.sample_bits = Some(1);
            for white_is_zero in [false, true] {
                constant.white_is_zero = white_is_zero;
                let style = RasterStyle::default_for(&constant);
                assert_eq!(style.stretch, Stretch::MinMax);
                let c = Colorizer::new(&style, &constant, None);
                let expected = if (value == 1.0) != white_is_zero { 255 } else { 0 };
                assert_eq!(c.color(&[value], None), Some([expected, expected, expected, 255]));
            }
        }
        // A palette file keeps its colours.
        r.color = ColorHint::Palette(vec![[200, 0, 0, 255], [0, 0, 200, 255]]);
        assert_eq!(RasterStyle::default_for(&r).renderer, RasterRenderer::colormap());
    }

    /// A constant outside a low-bit raster's sample range (an edited or derived raster keeps the
    /// file's sample bits) isn't one of its levels: it draws as the same raster without sample
    /// bits does, not as white.
    #[test]
    fn a_low_bit_constant_outside_its_levels_keeps_the_plain_stretch() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
        for bits in [1, 2, 4] {
            let plain = Raster::new("edited scan", 2, 2, vec![vec![200.0; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
            let mut scan = plain.clone();
            scan.sample_bits = Some(bits);
            let mut style = RasterStyle::default_for(&plain);
            style.renderer = RasterRenderer::Stretch { band: 0, ramp: Ramp::gray(), invert: false, stops: None };
            style.stretch = Stretch::MinMax;
            let (a, b) = (Colorizer::new(&style, &scan, None), Colorizer::new(&style, &plain, None));
            assert_eq!(a.color(&[200.0], None), b.color(&[200.0], None), "{bits} bits");
        }
    }

    #[test]
    fn a_one_bit_scan_with_alpha_is_black_and_white() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
        let mut with_alpha = Raster::new(
            "warped scan",
            2,
            2,
            vec![vec![0.0, 1.0, 1.0, 0.0], vec![255.0, 255.0, 0.0, 0.0]],
            gt,
            Crs::LonLat,
            None,
            ColorHint::GrayAlpha,
            "UInt8",
        )
        .unwrap();
        with_alpha.sample_bits = Some(1);
        let style = RasterStyle::default_for(&with_alpha);
        assert!(matches!(style.renderer, RasterRenderer::Stretch { band: 0, .. }) && style.stretch == Stretch::MinMax, "{style:?}");
        let c = Colorizer::new(&style, &with_alpha, None);
        assert_eq!([0.0, 1.0].map(|v| c.color(&[v], None).unwrap()), [[0, 0, 0, 255], [255, 255, 255, 255]]);
    }

    #[test]
    fn a_constant_one_bit_white_is_zero_scan_needs_no_range_warning() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
        let mut r = Raster::new("blank", 2, 2, vec![vec![1.0; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
        r.sample_bits = Some(1);
        r.white_is_zero = true;
        let mut layer = RasterLayer::from_path(r.clone(), "blank.tif");
        assert_eq!(layer.style.stretch, Stretch::MinMax);
        assert!(layer.lost_unsaid().is_empty());
        // As a saved layer's pixels land: computed bounds are safe, custom bounds still need a look.
        for (stretch, said) in [(Stretch::MinMax, false), (Stretch::custom(0.0, 1.0), true), (Stretch::custom(0.0, 2.0), true)] {
            layer.style.stretch = stretch;
            layer.data = None;
            layer.values_checked = false;
            layer.land(Ok(Arc::new(r.clone())));
            assert_eq!(layer.lost_unsaid().iter().any(|n| format!("{n:?}").contains("0 is white")), said);
        }
    }

    /// A file whose 0 is white draws its lowest value white, its legend the same way round, and an
    /// inverted ramp the other way; a saved style that names values is said to need a look, one
    /// worked out from the pixels isn't (#2761).
    #[test]
    fn white_is_zero_is_drawn_the_other_way_round() {
        let mut r = dem();
        r.white_is_zero = true;
        let (lo, hi) = (r.bands[0].stats.min as f32, r.bands[0].stats.max as f32);
        let mut style = RasterStyle::default_for(&r);
        style.renderer = RasterRenderer::Stretch { band: 0, ramp: Ramp::gray(), invert: false, stops: None };
        style.stretch = Stretch::MinMax;
        let drawn = |style: &RasterStyle, r: &Raster| {
            let c = Colorizer::new(style, r, None);
            [lo, hi].map(|v| c.color(&[v], None).unwrap()[0])
        };
        let mut plain = r.clone();
        plain.white_is_zero = false;
        let [dark, light] = drawn(&style, &plain);
        assert!(dark < light);
        assert_eq!(drawn(&style, &r), [light, dark]);
        let mut rl = RasterLayer::from_path(r.clone(), "w.tif");
        rl.style = style.clone();
        assert!(matches!(rl.legend()[0], RasterLegend::Ramp { invert: true, .. }));
        style.invert_ramp();
        assert_eq!(drawn(&style, &r), [dark, light]);
        // Read again for a saved project: said for fixed bounds alone.
        for (stretch, said) in [
            (Stretch::MinMax, false),
            (Stretch::PercentClip { low: 2.0, high: 2.0 }, false),
            (Stretch::PercentClip { low: 0.0, high: 25.0 }, false),
            (Stretch::HistogramEqualize, false),
            (Stretch::custom(1.0, 2.0), true),
        ] {
            for (raster, white) in [(&r, true), (&plain, false)] {
                rl.style.stretch = stretch;
                rl.data = None;
                rl.look_lost = None;
                // As a project opens it.
                rl.values_checked = false;
                rl.land(Ok(Arc::new(raster.clone())));
                assert_eq!(rl.lost_unsaid().iter().any(|n| format!("{n:?}").contains("0 is white")), said && white);
                // Read again this session: not said again.
                rl.land(Ok(Arc::new(raster.clone())));
                assert_eq!(rl.look_lost, None);
            }
        }
    }

    /// A project file may ask for any band number: the one past the last `usize` is said by
    /// number, not overflowed.
    #[test]
    fn a_look_asking_for_the_band_past_the_last_usize_is_said() {
        let lost = RasterStyle::look_lost(&dem(), &AddressLook { bands: vec![usize::MAX], range: None }).unwrap();
        assert!(lost.contains(&format!("band(s) {} (from 1)", usize::MAX)), "{lost}");
    }

    #[test]
    fn defaults_and_colours() {
        let r = dem();
        let s = RasterStyle::default_for(&r);
        assert_eq!(s.renderer.code(), "stretch");
        let c = Colorizer::new(&s, &r, None);
        let lo = c.color(&[0.0], None).unwrap();
        let hi = c.color(&[6.0], None).unwrap();
        assert!(lo[0] < hi[0], "grey: low is dark ({lo:?} vs {hi:?})");
        assert_eq!(c.color(&[f32::NAN], None), None);
        assert_eq!(c.color(&[], None), None);

        let u = RasterStyle { renderer: unique_values(&r, 0, Ramp::Harbour), ..s.clone() };
        let c = Colorizer::new(&u, &r, None);
        assert!(c.color(&[3.0], None).is_some());
        assert_eq!(c.color(&[3.5], None), None);
        let k = RasterStyle { renderer: classify(&r, 0, 3, ClassMethod::EqualInterval, Ramp::Ember), ..s.clone() };
        assert!(Colorizer::new(&k, &r, None).color(&[5.0], None).is_some());
        // Classes past a qualitative ramp's stops take its own colours for them (#3586), worked
        // out once for the drawing; no breaks draw in the first colour.
        let breaks: Vec<f64> = (1..=12).map(f64::from).collect();
        let ramp = Ramp::from_name("Accent").unwrap();
        assert!(ramp.is_qualitative());
        let renderer = RasterRenderer::Classify {
            band: 0,
            method: ClassMethod::Manual,
            ramp: ramp.clone(),
            breaks,
            classes: 12,
            class_labels: BTreeMap::new(),
            class_colors: BTreeMap::new(),
        };
        let k = RasterStyle { renderer, ..s.clone() };
        let c = Colorizer::new(&k, &r, None);
        for class in 0..12 {
            assert_eq!(c.color(&[class as f32 + 0.5], None), Some(ramp.pick(class, 12).0), "class {class}");
        }
        assert_ne!(c.color(&[8.5], None), c.color(&[0.5], None));
        let renderer = RasterRenderer::Classify {
            band: 0,
            method: ClassMethod::Manual,
            ramp: ramp.clone(),
            breaks: Vec::new(),
            classes: 0,
            class_labels: BTreeMap::new(),
            class_colors: BTreeMap::new(),
        };
        let k = RasterStyle { renderer, ..s };
        assert_eq!(Colorizer::new(&k, &r, None).color(&[3.0], None), Some(ramp.pick(0, 0).0));
    }

    /// A style mask's statistics leave out the cells a colour band's alpha draws see-through, as
    /// the band's own leave them out (#1810).
    #[test]
    fn a_masks_statistics_leave_out_see_through_cells() {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform};
        let gt = GeoTransform { origin_x: 0.0, origin_y: 4.0, pixel_width: 1.0, pixel_height: -1.0 };
        // The bottom row see-through, holding −3.4e38; 200 elsewhere, and a black first cell.
        let colour: Vec<f32> = (0..16)
            .map(|i| {
                if i >= 12 {
                    -3.4e38
                } else if i == 0 {
                    0.0
                } else {
                    200.0
                }
            })
            .collect();
        let alpha: Vec<f32> = (0..16).map(|i| if i >= 12 { 0.0 } else { 1.0 }).collect();
        let bands = vec![colour.clone(), colour.clone(), colour, alpha];
        let r = Raster::new("rgba", 4, 4, bands, gt, Crs::LonLat, None, ColorHint::Rgb { alpha: true }, "Float32").unwrap();
        let mask = RasterMask { values: vec![200.0], ..RasterMask::default() };
        // 200 hidden by the mask, the bottom row by the alpha: the black cell alone.
        let st = mask.stats(&r, 0);
        assert_eq!((st.count, st.min, st.max), (1, 0.0, 0.0));
        // The alpha band itself: every cell the mask leaves.
        assert_eq!(mask.stats(&r, 3).count, 16);
    }

    /// #348: values a mask lists, or outside (or inside) its range, are no data.
    #[test]
    fn masks_hide_values_and_their_statistics() {
        let r = dem();
        let m = RasterMask { values: vec![0.0, 6.0], ..RasterMask::default() };
        assert!(m.hides(0.0) && m.hides(6.0) && !m.hides(3.0));
        // Compared in f32, as the pixels are.
        assert!(RasterMask { values: vec![0.1], ..RasterMask::default() }.hides(0.1f32));
        let range = RasterMask { min: Some(2.0), max: Some(4.0), ..RasterMask::default() };
        assert!(range.hides(1.0) && !range.hides(2.0) && !range.hides(4.0) && range.hides(5.0));
        let inside = RasterMask { inside: true, ..range.clone() };
        assert!(!inside.hides(1.0) && inside.hides(3.0) && !inside.hides(5.0));
        assert!(RasterMask { max: Some(2.0), ..RasterMask::default() }.hides(3.0), "one bound");
        assert!(!RasterMask::default().hides(f32::NAN) && RasterMask::default().is_empty());
        assert!(!range.hides(f32::NAN), "no data isn't masked again");
        assert!(RasterMask { values: vec![0.0], ..RasterMask::default() }.hides(-0.0));
        // A hand-edited project's values are put in order as they are read.
        let read: RasterMask = serde_json::from_str(r#"{"values": [255, 0, 254, 0]}"#).unwrap();
        assert_eq!(read.values, vec![0.0, 254.0, 255.0]);
        assert!(read.hides(255.0) && read.hides(0.0) && !read.hides(1.0));
        let st = m.stats(&r, 0);
        assert_eq!((st.min, st.max, st.count), (1.0, 5.0, 14));
        assert_eq!(m.stats(&r, 9), BandStats::default(), "no such band");
        assert_eq!(range.label(), "outside 2 to 4");

        let mut rl = RasterLayer::from_path(r.clone(), "dem.tif");
        assert!(rl.masked_stats().is_none(), "nothing masked");
        rl.style.mask = m.clone();
        let c = Colorizer::new(&rl.style, &r, None);
        assert_eq!(c.color(&[0.0], None), None);
        assert!(c.color(&[3.0], None).is_some());
        let first = rl.masked_stats().unwrap();
        assert_eq!(first[0].min, 1.0);
        assert!(Arc::ptr_eq(&first, &rl.masked_stats().unwrap()), "kept between draws");
        rl.style.mask.values = vec![1.0];
        assert_eq!(rl.masked_stats().unwrap()[0].min, 0.0, "worked out again for a new mask");
        let again = rl.masked_stats().unwrap();
        rl.data = Some(LayerPixels::new(Arc::new(r.clone())));
        assert!(!Arc::ptr_eq(&again, &rl.masked_stats().unwrap()), "and for new pixels");
        // The legend leaves out masked classes and stretches over the values shown.
        rl.style.renderer = unique_values(&r, 0, Ramp::Harbour);
        let n = rl.legend().len();
        rl.style.mask.values = vec![1.0, 2.0];
        assert_eq!(rl.legend().len(), n - 1);
        rl.style.renderer = classify_masked(&r, 0, 3, ClassMethod::EqualInterval, Ramp::Ember, &rl.style.mask);
        let RasterRenderer::Classify { breaks, .. } = &rl.style.renderer else { panic!() };
        assert_eq!(breaks.last(), Some(&6.0));
        let json = serde_json::to_value(&rl.style).unwrap();
        assert_eq!(json["mask"]["values"], serde_json::json!([1.0, 2.0]));
        assert_eq!(serde_json::from_value::<RasterStyle>(json).unwrap(), rl.style);
        let plain = serde_json::to_value(RasterStyle::default_for(&r)).unwrap();
        assert!(plain.get("mask").is_none(), "no mask, nothing saved");
    }

    /// A style's numbers past their ranges are brought to the nearest in them, one that isn't a
    /// number to its default, and each change is given; those in range stay as they are (#4577).
    #[test]
    fn a_style_past_its_ranges_is_brought_into_them() {
        let mut style = RasterStyle::placeholder();
        let was = style.clone();
        assert_eq!(style.bring_into_range(), []);
        assert_eq!(style, was);
        let clip = |low, high| Stretch::PercentClip { low, high };
        let deviations = |n| Stretch::StandardDeviation { n };
        for (given, want, changes) in [
            (clip(0.0, 49.0), clip(0.0, 49.0), 0),
            (clip(60.0, 49.0), clip(49.0, 49.0), 1),
            (clip(-1.0, f64::INFINITY), clip(0.0, 49.0), 2),
            (clip(f64::NAN, f64::NEG_INFINITY), clip(0.5, 0.0), 2),
            (deviations(0.1), deviations(0.1), 0),
            (deviations(-1.0), deviations(0.1), 1),
            (deviations(1e20), deviations(10.0), 1),
            (deviations(f64::NAN), deviations(2.0), 1),
        ] {
            style.stretch = given;
            assert_eq!(style.bring_into_range().len(), changes, "{given:?}");
            assert_eq!(style.stretch, want, "{given:?}");
            // The default style for new rasters alike.
            let (defaults, changed) = RasterDefaults { stretch: given, ..Default::default() }.sanitized();
            assert_eq!((defaults.stretch, changed.len()), (want, changes), "{given:?}");
        }
        assert_eq!([20.0, 0.1, -3.0, -1e20, 1e300, 1e-300].map(short_num), ["20", "0.1", "-3", "-1e20", "1e300", "1e-300"]);
        (style.brightness, style.contrast, style.gamma) = (f64::NAN, -100.5, 0.0);
        let changed = style.bring_into_range();
        assert_eq!(
            changed.iter().map(|c| (c.what, c.now)).collect::<Vec<_>>(),
            [(Ranged::Brightness, 0.0), (Ranged::Contrast, -100.0), (Ranged::Gamma, 0.1)]
        );
        assert_eq!((style.brightness, style.contrast, style.gamma), (0.0, -100.0, 0.1));
    }

    #[test]
    fn stretches_and_enhancement() {
        let r = dem();
        let st = &r.bands[0].stats;
        for code in ["none", "minMax", "percentClip", "standardDeviation", "histogramEqualize"] {
            let n = Normalizer::new(Stretch::from_code(code, None, None, None, None, None, Some(st)).unwrap(), st, "Float32");
            assert!(n.t(-1e9) <= n.t(3.0) && n.t(3.0) <= n.t(1e9), "{code}");
            assert!((0.0..=1.0).contains(&n.t(f64::NAN).max(0.0)));
        }
        // Bounds read from a hand-edited project can be reversed, equal or not numbers.
        for (min, max) in [(5.0, 1.0), (2.0, 2.0), (f64::NAN, 1.0), (0.0, f64::INFINITY)] {
            let n = Normalizer::new(Stretch::custom(min, max), st, "Float32");
            assert!((0.0..=1.0).contains(&n.t(3.0)) && (0.0..=1.0).contains(&n.t(f64::NAN).max(0.0)), "{min} {max}");
        }
        assert_eq!(Stretch::from_code("custom", None, None, None, None, None, None), None);
        assert_eq!(Stretch::from_code("bogus", None, None, None, None, None, Some(st)), None);
        let flat = enhancement_lut(0.0, 0.0, 1.0);
        assert!(flat.iter().enumerate().all(|(i, v)| (*v as i32 - i as i32).abs() <= 1));
        let bright = enhancement_lut(50.0, 0.0, 1.0);
        assert!(bright[100] > flat[100]);
        let _ = enhancement_lut(f64::NAN, f64::INFINITY, f64::NAN);
    }

    fn rgb() -> Raster {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
        let bands = vec![vec![0.0, 100.0], vec![0.0, 200.0], vec![0.0, 50.0]];
        Raster::new("rgb", 2, 1, bands, gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap()
    }

    #[test]
    fn custom_stretch_bounds_per_channel() {
        let r = rgb();
        let mut style = RasterStyle::default_for(&r);
        style.renderer = RasterRenderer::Rgb { red: 0, green: 1, blue: 2 };
        // One pair for every channel: the same value draws differently only by band, never by bounds.
        style.stretch = Stretch::custom(0.0, 100.0);
        let shared = Colorizer::new(&style, &r, None).color(&[50.0, 50.0, 50.0], None).unwrap();
        assert_eq!(shared[..3], [128, 128, 128]);
        // A pair per channel: each channel scales by its own bounds.
        style.stretch = Stretch::custom_bands([[0.0, 100.0], [0.0, 200.0], [0.0, 50.0]]);
        let c = Colorizer::new(&style, &r, None).color(&[50.0, 50.0, 50.0], None).unwrap();
        assert_eq!(c[..3], [128, 64, 255]);
        // The red channel's bounds are the plain pair, so a single band reads them.
        assert_eq!(style.stretch, Stretch::Custom { min: 0.0, max: 100.0, bands: style_bands(&style) });
        let n = Normalizer::for_channel(style.stretch, 1, &r.bands[1].stats, "Float32");
        assert_eq!((n.lo, n.hi), (0.0, 200.0));
        let n = Normalizer::new(style.stretch, &r.bands[1].stats, "Float32");
        assert_eq!((n.lo, n.hi), (0.0, 100.0));
    }

    fn style_bands(style: &RasterStyle) -> Option<[[f64; 2]; 3]> {
        match style.stretch {
            Stretch::Custom { bands, .. } => bands,
            _ => None,
        }
    }

    #[test]
    fn custom_stretch_files_stay_compatible() {
        // Saved by a version that had one pair of bounds.
        let old: Stretch = serde_json::from_str(r#"{"Custom":{"min":1.0,"max":2.0}}"#).unwrap();
        assert_eq!(old, Stretch::custom(1.0, 2.0));
        assert_eq!(serde_json::to_string(&old).unwrap(), r#"{"Custom":{"min":1.0,"max":2.0}}"#);
        let per = Stretch::custom_bands([[0.0, 1.0], [2.0, 3.0], [4.0, 5.0]]);
        let back: Stretch = serde_json::from_str(&serde_json::to_string(&per).unwrap()).unwrap();
        assert_eq!(back, per);
        // Read as one pair (an older version ignoring `bands`) it is the red channel's.
        let json: serde_json::Value = serde_json::to_value(per).unwrap();
        assert_eq!(json["Custom"]["min"], 0.0);
        assert_eq!(json["Custom"]["max"], 1.0);
    }

    #[test]
    fn hostile_channel_bounds_never_panic() {
        let r = rgb();
        let st = &r.bands[0].stats;
        let bad = [5.0, 1.0];
        for pair in [bad, [2.0, 2.0], [f64::NAN, 1.0], [0.0, f64::INFINITY]] {
            for ch in 0..5 {
                let n = Normalizer::for_channel(Stretch::custom_bands([pair, pair, pair]), ch, st, "Float32");
                assert!((0.0..=1.0).contains(&n.t(3.0)) && (0.0..=1.0).contains(&n.t(f64::NAN).max(0.0)), "{pair:?} {ch}");
            }
        }
    }

    #[test]
    fn hillshade_faces_the_light() {
        // Ground rising to the east faces west: light from the west brightens it. Flat ground is
        // lit evenly at cos(45°).
        let east = [0.0, 1.0, 2.0, 0.0, 1.0, 2.0, 0.0, 1.0, 2.0];
        let lit_w = hillshade(&east, 1.0, 1.0, 270.0, 45.0, 1.0);
        let lit_e = hillshade(&east, 1.0, 1.0, 90.0, 45.0, 1.0);
        assert!(lit_w > lit_e, "{lit_w} vs {lit_e}");
        let flat = hillshade(&[5.0; 9], 1.0, 1.0, 315.0, 45.0, 1.0);
        assert!((175..=185).contains(&flat), "{flat}");
    }

    #[test]
    fn project_json_round_trip_embeds_uploads() {
        let r = dem();
        let bytes = rustgis_data::raster::geotiff::write(&r, 0).unwrap();
        let rl = RasterLayer::from_bytes(r, "dem.tif", bytes);
        let json = serde_json::to_string(&rl).unwrap();
        let mut back: RasterLayer = serde_json::from_str(&json).unwrap();
        assert!(back.data.is_none());
        back.reload().unwrap();
        assert_eq!(back.preview_ok("checking resident pixels").map(|d| d.width), Some(4));
        let mut missing = RasterLayer { path: Some("/nonexistent/x.tif".into()), embedded: None, ..back };
        assert!(missing.reload().is_err());
        assert!(missing.data.is_none());
    }

    #[test]
    fn a_written_file_is_given_back_only_while_its_pixels_and_bytes_are_the_layers() {
        let r = dem();
        let bytes = rustgis_data::raster::geotiff::write_all(&r).unwrap();
        assert!(RasterLayer::from_bytes(r.clone(), "dem.tif", bytes.clone()).written_file().is_none());
        let written = RasterLayer::from_written(r, "dem.tif", bytes.clone());
        assert_eq!(written.written_file().map(|b| b.as_slice()), Some(bytes.as_slice()));
        // A copy shares both, so it gives the file too.
        assert!(written.clone().written_file().is_some());
        let mut edited = written.clone();
        if let Some(pixels) = edited.data.as_mut() {
            pixels.update("editing test cells", |raster| {
                if let Some(band) = raster.bands.first_mut() {
                    band.data[0] += 1.0;
                }
            });
        }
        assert!(edited.written_file().is_none());
        let mut replaced = written.clone();
        replaced.embedded = Some(Arc::new(bytes));
        assert!(replaced.written_file().is_none());
    }

    /// A plain web address is read as it was before logins: never downloaded whole on reload.
    #[test]
    fn reload_downloads_only_s3_and_login_wrapped_addresses() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("web", 1, 1, vec![vec![1.0]], gt, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
        let mut plain = RasterLayer::from_path(r, "https://anon757.invalid/x.tif");
        plain.data = None;
        assert!(plain.reload().is_err());
        assert!(plain.opening.is_none(), "an anonymous web raster is not fetched whole");
    }

    /// Rock on steep slopes (#1913): the ramp's colour up to `from`, the rock's from `to` on, and a
    /// smooth step between them; the slope is the ground's own, which no Z factor changes; and the
    /// rock is saved only when set.
    #[test]
    fn rock_tints_steep_slopes_by_the_grounds_own_slope() {
        let rock = Rock { from: 20.0, to: 40.0, color: Rgba::rgb(200, 100, 50) };
        assert_eq!((rock.share(0.0), rock.share(20.0), rock.share(40.0), rock.share(70.0)), (0.0, 0.0, 1.0, 1.0));
        assert!((rock.share(30.0) - 0.5).abs() < 1e-12);
        let (a, b) = (rock.share(22.0), rock.share(25.0));
        assert!(0.0 < a && a < b && b < 0.5, "a smooth step, slow at its ends: {a}, {b}");
        // A plane rising one metre a metre eastward is 45 degrees, whatever the light's Z factor.
        let z = [0.0, 10.0, 20.0, 0.0, 10.0, 20.0, 0.0, 10.0, 20.0];
        assert!((slope(&z, 10.0, 10.0) - 45.0).abs() < 1e-9);
        assert_ne!(hillshade(&z, 10.0, 10.0, 270.0, 45.0, 1.0), hillshade(&z, 10.0, 10.0, 270.0, 45.0, 3.0));

        let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r =
            Raster::new("dem", 10, 10, vec![(0..100).map(|v| v as f32).collect()], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32")
                .unwrap();
        let relief = |rock| RasterRenderer::ShadedRelief {
            band: 0,
            ramp: Some(Ramp::Terrain),
            azimuth: 315.0,
            altitude: 45.0,
            z_factor: 1.0,
            shadow: 0.0,
            sky: 0.0,
            texture: 0.0,
            fill: 0.0,
            rock,
            ambient: None,
            balanced: false,
            shadow_softness: None,
            aerial: 0.0,
            terrain_type: 0.0,
            flats: None,
            generalize: 0.0,
            sun_color: None,
            shadow_color: None,
            adapt: 0.0,
            z_adjust: None,
            tones: None,
            rock_hachures: None,
            stops: None,
        };
        let (mut rocky, mut plain) = (RasterStyle::default_for(&r), RasterStyle::default_for(&r));
        (rocky.renderer, plain.renderer) = (relief(Some(rock)), relief(None));
        let (with, without) = (Colorizer::new(&rocky, &r, None), Colorizer::new(&plain, &r, None));
        for (v, h) in [(10.0, 0), (50.0, 128), (90.0, 255)] {
            let plain = without.color_lit(&[v], Some(h), None, None, None);
            assert_eq!(with.color_lit(&[v], Some(h), None, None, None), plain, "no share of rock: the ramp");
            assert_eq!(with.color_lit(&[v], Some(h), None, None, Some(0)), plain, "flat ground: the ramp");
            assert_eq!(without.color_lit(&[v], Some(h), None, None, Some(255)), plain, "no rock set: the ramp");
            // All rock: the rock colour, lit as the ramp is (a quarter ambient, the rest the sun).
            let lit = |c: u8| (f64::from(c) * (0.25 + 0.75 * f64::from(h) / 255.0)).round() as u8;
            assert_eq!(with.color_lit(&[v], Some(h), None, None, Some(255)), Some([lit(200), lit(100), lit(50), 255]));
            // Half way: half way between the two colours.
            let half = with.color_lit(&[v], Some(255), None, None, Some(128)).unwrap();
            let ramp = without.color_lit(&[v], Some(255), None, None, None).unwrap();
            for (k, end) in [200u8, 100, 50].into_iter().enumerate() {
                let mid = (f64::from(ramp[k]) + f64::from(end)) / 2.0;
                assert!((f64::from(half[k]) - mid).abs() <= 1.5, "{v}: channel {k} {} not near {mid}", half[k]);
            }
            // With the sky and the fill light (#1912) too: the rock colour first, then every light
            // shades it, as they shade the ramp.
            let all = |c: u8| (f64::from(c) * (0.25 * 128.0 / 255.0 + 0.75 * f64::from(h) / 255.0 + 40.0 / 255.0)).round() as u8;
            assert_eq!(with.color_lit(&[v], Some(h), Some(128), Some(40), Some(255)), Some([all(200), all(100), all(50), 255]));
            let filled = without.color_lit(&[v], Some(h), Some(128), Some(40), None);
            assert_eq!(with.color_lit(&[v], Some(h), Some(128), Some(40), Some(0)), filled, "flat ground: the filled ramp");
        }

        // Saved only when set, and read back as it was.
        let saved = serde_json::to_string(&relief(None)).unwrap();
        assert!(!saved.contains("rock"), "{saved}");
        let saved = serde_json::to_string(&relief(Some(rock))).unwrap();
        assert_eq!(serde_json::from_str::<RasterRenderer>(&saved).unwrap(), relief(Some(rock)));
    }

    /// Ambient and the balanced light (#1977): unset, the relief is lit as before; `ambient` is the
    /// share a slope turned from the sun keeps; balanced, flat ground keeps the ramp's colour,
    /// slopes facing the sun brighten up to 1.3, and every other light still shades it. Each is
    /// saved only when set.
    #[test]
    fn balanced_light_keeps_flat_ground_at_the_ramps_colour() {
        assert_eq!((relief_ambient(None, false), relief_ambient(None, true), relief_ambient(Some(2.0), true)), (0.25, 0.5, 1.0));
        let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("dem", 10, 10, vec![vec![5.0; 100]], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let tinted_relief = |ramp, altitude, ambient, balanced| RasterRenderer::ShadedRelief {
            band: 0,
            ramp,
            azimuth: 315.0,
            altitude,
            z_factor: 1.0,
            shadow: 0.0,
            sky: 0.0,
            texture: 0.0,
            fill: 0.0,
            rock: None,
            ambient,
            balanced,
            shadow_softness: None,
            aerial: 0.0,
            terrain_type: 0.0,
            flats: None,
            generalize: 0.0,
            sun_color: None,
            shadow_color: None,
            adapt: 0.0,
            z_adjust: None,
            tones: None,
            rock_hachures: None,
            stops: None,
        };
        let relief = |altitude, ambient, balanced| tinted_relief(None, altitude, ambient, balanced);
        // Grey relief: white shaded, so a channel is 255 times the light.
        let paint = |renderer: RasterRenderer, h: u8, sky: Option<u8>, fill: Option<u8>| {
            let mut style = RasterStyle::default_for(&r);
            style.renderer = renderer;
            Colorizer::new(&style, &r, None).color_lit(&[5.0], Some(h), sky, fill, None).map(|c| c[0])
        };
        let grey = |f: f64| Some((255.0 * f).round().clamp(0.0, 255.0) as u8);
        for h in [0u8, 90, 180, 255] {
            let hf = f64::from(h) / 255.0;
            assert_eq!(paint(relief(45.0, None, false), h, None, None), grey(0.25 + 0.75 * hf), "unset: as before");
            assert_eq!(paint(relief(45.0, Some(0.4), false), h, None, None), grey(0.4 + 0.6 * hf));
        }
        for altitude in [20.0, 45.0, 70.0] {
            // Flat ground's hillshade, as `hillshade` rounds it: the ramp's own colour.
            let flat = hillshade(&[0.0; 9], 1.0, 1.0, 315.0, altitude, 1.0);
            for ambient in [None, Some(0.2), Some(0.8)] {
                assert_eq!(paint(relief(altitude, ambient, true), flat, None, None), Some(255), "{altitude}° {ambient:?}");
            }
            // Turned away, the ambient share; facing the sun, brighter, up to 1.3 times.
            assert_eq!(paint(relief(altitude, None, true), 0, None, None), grey(0.5));
            let lit = (0.5 + 0.5 * 255.0 / f64::from(flat)).min(1.3);
            assert!(lit > 1.0);
            assert_eq!(paint(relief(altitude, None, true), 255, None, None), Some(255), "white: clamped");
            // On a ramp's colour, flat ground is that colour, and a slope facing the sun it times 1.3 at most.
            let mut style = RasterStyle::default_for(&r);
            style.renderer = tinted_relief(Some(Ramp::Terrain), altitude, None, true);
            let tinted = Colorizer::new(&style, &r, None);
            let ramp = tinted.color_lit(&[5.0], Some(flat), None, None, None).unwrap();
            let bright = |c: u8| (f64::from(c) * lit).round().min(255.0) as u8;
            let lit_ramp = tinted.color_lit(&[5.0], Some(255), None, None, None).unwrap();
            assert_eq!(lit_ramp, [bright(ramp[0]), bright(ramp[1]), bright(ramp[2]), 255]);
            assert!(lit_ramp.iter().zip(ramp).take(3).any(|(l, c)| *l > c), "brighter than the ramp: {lit_ramp:?} {ramp:?}");
            // The sky dims the ambient share, the fill light adds to it, as before.
            let sky_fill = 0.5 * 128.0 / 255.0 + 0.5 * f64::from(flat / 2) / f64::from(flat) + 30.0 / 255.0;
            assert_eq!(paint(relief(altitude, None, true), flat / 2, Some(128), Some(30)), grey(sky_fill));
        }

        // A sun on the horizon lights no flat ground (its hillshade rounds to 0): balanced is
        // lit as unbalanced, with its own ambient.
        for h in [0u8, 40, 120] {
            assert_eq!(paint(relief(0.0, None, true), h, None, None), paint(relief(0.0, Some(0.5), false), h, None, None));
        }

        // Saved only when set, and read back as it was.
        let saved = serde_json::to_string(&relief(45.0, None, false)).unwrap();
        assert!(!saved.contains("ambient") && !saved.contains("balanced"), "{saved}");
        let set = relief(45.0, Some(0.35), true);
        let saved = serde_json::to_string(&set).unwrap();
        assert_eq!(serde_json::from_str::<RasterRenderer>(&saved).unwrap(), set);
    }

    fn stops(at: &[(f64, u32)], stepped: bool) -> RasterStops {
        let colour = |c: u32| Rgba::rgb((c >> 16) as u8, (c >> 8) as u8, c as u8);
        RasterStops::new(at.iter().map(|(v, c)| (*v, colour(*c))).collect(), stepped).unwrap()
    }

    /// The same stops draw a value alike on two rasters of other ranges and stretches, a Stretch
    /// or a relief in full light: a stop's own colour at its value, the mix half-way, the ends' past
    /// them, whole byte values (looked up) as the others (#4002).
    #[test]
    fn stops_colour_a_value_whatever_the_range_and_the_stretch() {
        let own = stops(&[(100.0, 0x204060), (1000.0, 0x406080), (1500.5, 0xFFFFFF)], false);
        let want = [
            (-20.0, [0x20, 0x40, 0x60]),
            (100.0, [0x20, 0x40, 0x60]),
            (550.0, [0x30, 0x50, 0x70]),
            (1000.0, [0x40, 0x60, 0x80]),
            (1500.5, [255; 3]),
            (9000.0, [255; 3]),
        ];
        let relief = || {
            let mut renderer = lit_relief(Some(Ramp::Terrain), 45.0, None, false, None, 0.0);
            if let RasterRenderer::ShadedRelief { stops, .. } = &mut renderer {
                *stops = Some(own.clone());
            }
            renderer
        };
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
        for (lo, hi) in [(0.0, 900.0), (600.0, 1900.0)] {
            let r = Raster::new("dem", 2, 1, vec![vec![lo, hi]], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
            let stretched = |invert| RasterRenderer::Stretch { band: 0, ramp: Ramp::Viridis, invert, stops: Some(own.clone()) };
            for renderer in [stretched(false), stretched(true), relief()] {
                let style = RasterStyle { renderer, stretch: Stretch::MinMax, ..RasterStyle::default_for(&r) };
                let c = Colorizer::new(&style, &r, None);
                for (v, [red, green, blue]) in want {
                    assert_eq!(c.color(&[v], Some(255)), Some([red, green, blue, 255]), "{v} from {lo} to {hi}");
                }
            }
        }
    }

    /// Stepped, a colour holds up to the next stop, whose own value takes the next colour even where
    /// the raster's `f32` falls below the number typed (0.7).
    #[test]
    fn stepped_stops_hold_each_colour_to_the_next_value() {
        assert!(f64::from(0.7f32) < 0.7);
        let own = stops(&[(0.0, 0x000001), (0.7, 0x000002), (5.0, 0x000003)], true);
        let blue = |v: f32| own.color(v).b();
        assert_eq!([-1.0, 0.0, 0.69, 0.7, 4.9, 5.0, 60.0].map(blue), [1, 1, 1, 2, 2, 3, 3]);
    }

    /// What can't be drawn is refused, made here or read from a file; what is saved reads back.
    #[test]
    fn stops_refuse_what_they_cant_draw() {
        let c = Rgba::rgb(1, 2, 3);
        let refused = |at: Vec<(f64, Rgba)>| RasterStops::new(at, false).unwrap_err();
        assert!(refused(vec![(0.0, c)]).contains("2 to 64 stops, not 1"));
        assert!(refused((0..65).map(|i| (f64::from(i), c)).collect()).contains("not 65"));
        assert!(refused(vec![(1.0, c), (0.0, c)]).contains("ascending"));
        assert!(refused(vec![(1.0, c), (1.0 + 1e-12, c)]).contains("ascending"), "one f32");
        assert!(refused(vec![(0.0, c), (1e300, c)]).contains("finite"));
        assert!(refused(vec![(0.0, c), (1.0, Rgba::new(1, 2, 3, 9))]).contains("opaque"));
        let own = stops(&[(0.0, 0x010203), (1.0, 0x040506)], true);
        let text = serde_json::to_string(&own).unwrap();
        assert_eq!(serde_json::from_str::<RasterStops>(&text).unwrap(), own);
        assert!(serde_json::from_str::<RasterStops>(&text.replace("[1.0", "[-1.0")).is_err());
    }

    /// The Layers pane lists the stops' values as they are, not shortened, the highest first, in the colours drawn.
    #[test]
    fn the_legend_lists_the_stops_values() {
        let mut rl = RasterLayer::from_path(dem(), "dem.tif");
        let own = stops(&[(756.25, 0x204060), (12600.0, 0xFAF8F2)], false);
        rl.style.renderer = RasterRenderer::Stretch { band: 0, ramp: Ramp::Terrain, invert: false, stops: Some(own) };
        let row = |c: Rgba, v: &str| RasterLegend::Class { color: c, label: v.into() };
        assert_eq!(rl.legend(), [row(Rgba::rgb(0xFA, 0xF8, 0xF2), "12600"), row(Rgba::rgb(0x20, 0x40, 0x60), "756.25")]);
        rl.style.brightness = 100.0;
        assert_ne!(rl.legend()[1], row(Rgba::rgb(0x20, 0x40, 0x60), "756.25"), "as the map draws it");
    }

    /// A Shaded Relief over heights 0 to 100 with the stretch on them, so a value is its height on
    /// the stretch in hundredths.
    fn heights_relief(renderer: RasterRenderer) -> (Raster, RasterStyle) {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 1.0, pixel_height: -1.0 };
        let data = (0..100).map(|i| i as f32).collect();
        let r = Raster::new("dem", 10, 10, vec![data], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let mut style = RasterStyle::default_for(&r);
        style.stretch = Stretch::Custom { min: 0.0, max: 100.0, bands: None };
        style.renderer = renderer;
        (r, style)
    }

    /// A Shaded Relief with the lights asked for and the rest of the defaults.
    fn lit_relief(
        ramp: Option<Ramp>,
        altitude: f64,
        ambient: Option<f64>,
        balanced: bool,
        rock: Option<Rock>,
        aerial: f64,
    ) -> RasterRenderer {
        RasterRenderer::ShadedRelief {
            band: 0,
            ramp,
            azimuth: 315.0,
            altitude,
            z_factor: 1.0,
            shadow: 0.0,
            sky: 0.0,
            texture: 0.0,
            fill: 0.0,
            rock,
            ambient,
            balanced,
            shadow_softness: None,
            aerial,
            terrain_type: 0.0,
            flats: None,
            generalize: 0.0,
            sun_color: None,
            shadow_color: None,
            adapt: 0.0,
            z_adjust: None,
            tones: None,
            rock_hachures: None,
            stops: None,
        }
    }

    /// Tones (#3997): the colour runs from flat ground's tone toward the shadow as the light falls
    /// below flat ground's and toward the highlight as it rises, in linear light; flat ground is
    /// its tone as it was given, a segment with no width gives flat ground's tone, and a light
    /// past either end, or no number, is brought within.
    #[test]
    fn tones_run_from_flat_ground_to_the_shadow_and_the_highlight() {
        let tones = ReliefTones {
            shadow: Some(Rgba::rgb(0x5E, 0x5E, 0x5E)),
            flat: Some(Rgba::rgb(0xE4, 0xE4, 0xE4)),
            highlight: Some(Rgba::rgb(0xFF, 0xFF, 0xFF)),
        };
        let (flat, shadow, highlight) = ([0xE4; 3], [0x5E; 3], [0xFF; 3]);
        assert_eq!(tones.colour(0.8, 0.8, 1.0), flat, "flat ground as given");
        assert_eq!(tones.colour(0.8 + 1e-12, 0.8, 1.0), flat, "a hair above flat ground's light is its tone");
        assert_eq!(tones.colour(0.8 - 1e-12, 0.8, 1.0), flat, "and a hair below");
        assert_eq!(tones.colour(0.0, 0.8, 1.0), shadow);
        assert_eq!(tones.colour(1.0, 0.8, 1.0), highlight);
        // Past either end, or not a number.
        assert_eq!(tones.colour(-3.0, 0.8, 1.0), shadow);
        assert_eq!(tones.colour(9.0, 0.8, 1.0), highlight);
        assert_eq!(tones.colour(f64::NAN, 0.8, 1.0), flat);
        // Between: monotonic from the flat tone to each end.
        let down: Vec<u8> = (0..=8).map(|i| tones.colour(0.8 - 0.1 * f64::from(i), 0.8, 1.0)[0]).collect();
        assert!(down.windows(2).all(|w| w[0] >= w[1]) && down[0] == 0xE4 && down[8] == 0x5E, "{down:?}");
        let up: Vec<u8> = (0..=4).map(|i| tones.colour(0.8 + 0.05 * f64::from(i), 0.8, 1.0)[0]).collect();
        assert!(up.windows(2).all(|w| w[0] <= w[1]) && up[0] == 0xE4 && up[4] == 0xFF, "{up:?}");
        // No width: the sun straight overhead without Balanced light (flat ground is as bright as
        // the light gets) has no highlight segment, and a sun on the horizon with no ambient light
        // (flat ground has no light) has no shadow segment.
        assert_eq!(tones.colour(1.0, 1.0, 1.0), flat);
        assert_eq!(tones.colour(0.0, 0.0, 1.0), flat);
        assert_eq!(tones.colour(1.0, 0.0, 1.0), highlight, "all of it above flat ground's light");
        // Defaults: flat ground white, the shadow a quarter of its brightness (in linear light),
        // the highlight white.
        let plain = ReliefTones::default();
        assert_eq!(plain.colour(0.5, 0.5, 1.0), [255; 3]);
        assert_eq!(plain.colour(1.0, 0.5, 1.0), [255; 3]);
        let dark = plain.colour(0.0, 0.5, 1.0);
        assert!(dark[0] == dark[1] && dark[1] == dark[2] && (135..=139).contains(&dark[0]), "{dark:?}");
        // Mixed in linear light, not in the bytes: halfway from white to black is 188, not 128.
        let to_black = ReliefTones { shadow: Some(Rgba::rgb(0, 0, 0)), ..ReliefTones::default() };
        assert_eq!(to_black.colour(0.25, 0.5, 1.0), [188; 3]);
        // Mixed in linear light: a blue shadow under white ground has no grey middle, so its blue
        // stays above its red as it fades.
        let blue = ReliefTones { shadow: Some(Rgba::rgb(0, 0, 0xC0)), ..ReliefTones::default() };
        let mid = blue.colour(0.25, 0.5, 1.0);
        assert!(mid[2] > mid[0] && mid[2] > mid[1], "{mid:?}");
    }

    /// A colour taken to linear light and back is itself, for every byte: flat ground's tone is
    /// drawn as it was given, not a byte off.
    #[test]
    fn a_tone_goes_to_linear_light_and_back_unchanged() {
        for v in 0..=255u8 {
            assert_eq!(srgb_byte(linear([v, v, v])[0]), v, "{v}");
        }
    }

    /// A grey relief with tones, lit as a Shaded Relief is.
    fn toned_relief(altitude: f64, ambient: Option<f64>, balanced: bool, tones: ReliefTones) -> (Raster, RasterStyle) {
        let mut renderer = lit_relief(None, altitude, ambient, balanced, None, 0.0);
        if let RasterRenderer::ShadedRelief { tones: t, .. } = &mut renderer {
            *t = Some(tones);
        }
        heights_relief(renderer)
    }

    /// Flat ground in the open is exactly the flat tone, whatever the sun's altitude, with or
    /// without Balanced light and whatever ambient light.
    #[test]
    fn flat_ground_draws_the_flat_tone_at_any_sun_altitude() {
        let tones = ReliefTones { flat: Some(Rgba::rgb(0xE4, 0xE4, 0xE4)), ..ReliefTones::default() };
        for altitude in [20.0, 45.0, 70.0, 90.0] {
            for balanced in [false, true] {
                for ambient in [None, Some(0.0), Some(0.3)] {
                    let (r, style) = toned_relief(altitude, ambient, balanced, tones);
                    let colorizer = Colorizer::new(&style, &r, None);
                    let flat_hillshade = (255.0 * f64::sin(altitude.to_radians())).round() as u8;
                    let c = colorizer.color_lit(&[50.0], Some(flat_hillshade), Some(255), None, None).unwrap();
                    assert_eq!(c, [0xE4, 0xE4, 0xE4, 255], "altitude {altitude}, balanced {balanced}, ambient {ambient:?}");
                }
            }
        }
    }

    /// Flat ground is the flat tone at every whole altitude, as the hillshade itself rounds its
    /// shade: at 30° that is a step from the sine's, which once drew it toward the highlight.
    #[test]
    fn flat_ground_is_the_flat_tone_at_every_whole_altitude() {
        let tones = ReliefTones {
            shadow: Some(Rgba::rgb(0x10, 0x10, 0x40)),
            flat: Some(Rgba::rgb(0x20, 0x20, 0x20)),
            highlight: Some(Rgba::rgb(0xFF, 0xFF, 0xFF)),
        };
        for altitude in 0..=90 {
            for balanced in [false, true] {
                let altitude = f64::from(altitude);
                let (r, style) = toned_relief(altitude, None, balanced, tones);
                let colorizer = Colorizer::new(&style, &r, None);
                let shade = hillshade_of_flat_ground(315.0, altitude);
                let c = colorizer.color_lit(&[50.0], Some(shade), Some(255), None, None).unwrap();
                assert_eq!(c, [0x20, 0x20, 0x20, 255], "altitude {altitude}, balanced {balanced}");
            }
        }
    }

    /// The brightest slope draws the highlight tone in full, also when a high sun and Balanced
    /// light give less than the balanced light's cap.
    #[test]
    fn the_brightest_slope_draws_the_whole_highlight_under_a_high_balanced_sun() {
        let tones = ReliefTones {
            shadow: Some(Rgba::rgb(0x10, 0x10, 0x40)),
            flat: Some(Rgba::rgb(0x80, 0x80, 0x80)),
            highlight: Some(Rgba::rgb(0xFF, 0xF0, 0xC0)),
        };
        let (r, style) = toned_relief(70.0, None, true, tones);
        let colorizer = Colorizer::new(&style, &r, None);
        let c = colorizer.color_lit(&[50.0], Some(255), Some(255), None, None).unwrap();
        assert_eq!(c, [0xFF, 0xF0, 0xC0, 255]);
    }

    /// With no ambient light, a slope turned from the sun draws the shadow and the brightest slope
    /// the highlight.
    #[test]
    fn a_slope_turned_from_the_sun_draws_the_shadow_and_the_brightest_the_highlight() {
        let tones = ReliefTones {
            shadow: Some(Rgba::rgb(0x37, 0x2B, 0x5A)),
            flat: Some(Rgba::rgb(0xE4, 0xE4, 0xE4)),
            highlight: Some(Rgba::rgb(0xFF, 0xF6, 0xDC)),
        };
        for balanced in [false, true] {
            let (r, style) = toned_relief(45.0, Some(0.0), balanced, tones);
            let colorizer = Colorizer::new(&style, &r, None);
            let draw = |h: u8| colorizer.color_lit(&[50.0], Some(h), Some(255), None, None).unwrap();
            assert_eq!(draw(0), [0x37, 0x2B, 0x5A, 255], "balanced {balanced}");
            assert_eq!(draw(255), [0xFF, 0xF6, 0xDC, 255], "balanced {balanced}");
        }
    }

    /// Less sky than the open draws flat ground darker than its tone, and fill light lifts a cell
    /// (it is part of the cell's light).
    #[test]
    fn sky_and_fill_light_move_a_cell_between_the_tones() {
        let tones = ReliefTones { flat: Some(Rgba::rgb(0xC8, 0xC8, 0xC8)), ..ReliefTones::default() };
        let (r, style) = toned_relief(45.0, None, false, tones);
        let colorizer = Colorizer::new(&style, &r, None);
        let flat_hillshade = 180;
        let open = colorizer.color_lit(&[50.0], Some(flat_hillshade), Some(255), None, None).unwrap();
        let shut_in = colorizer.color_lit(&[50.0], Some(flat_hillshade), Some(100), None, None).unwrap();
        assert_eq!(open, [0xC8, 0xC8, 0xC8, 255]);
        assert!(shut_in[0] < open[0], "{shut_in:?} against {open:?}");
        let dark = colorizer.color_lit(&[50.0], Some(0), Some(255), None, None).unwrap();
        let lifted = colorizer.color_lit(&[50.0], Some(0), Some(255), Some(120), None).unwrap();
        assert!(lifted[0] > dark[0], "{lifted:?} against {dark:?}");
    }

    /// Rock takes the toned colour toward its own by its share, and a ramp colours the relief in
    /// place of tones.
    #[test]
    fn rock_blends_into_the_toned_colour_and_a_ramp_takes_over() {
        let tones = ReliefTones { flat: Some(Rgba::rgb(0xE4, 0xE4, 0xE4)), ..ReliefTones::default() };
        let rock = Rock { from: 25.0, to: 40.0, color: Rgba::rgb(0x40, 0x30, 0x20) };
        let mut renderer = lit_relief(None, 45.0, None, false, Some(rock), 0.0);
        if let RasterRenderer::ShadedRelief { tones: t, .. } = &mut renderer {
            *t = Some(tones);
        }
        let (r, style) = heights_relief(renderer);
        let colorizer = Colorizer::new(&style, &r, None);
        assert_eq!(colorizer.color_lit(&[50.0], Some(180), Some(255), None, Some(255)).unwrap(), [0x40, 0x30, 0x20, 255], "all rock");
        assert_eq!(colorizer.color_lit(&[50.0], Some(180), Some(255), None, Some(0)).unwrap(), [0xE4, 0xE4, 0xE4, 255], "no rock");
        // With a ramp the relief is drawn as it is without tones.
        let mut with_ramp = lit_relief(Some(Ramp::Terrain), 45.0, None, false, None, 0.0);
        let mut without = with_ramp.clone();
        if let RasterRenderer::ShadedRelief { tones: t, .. } = &mut with_ramp {
            *t = Some(tones);
        }
        if let RasterRenderer::ShadedRelief { tones: t, .. } = &mut without {
            *t = None;
        }
        let (r, a) = heights_relief(with_ramp);
        let (_, b) = heights_relief(without);
        let (a, b) = (Colorizer::new(&a, &r, None), Colorizer::new(&b, &r, None));
        for (v, h) in [(10.0, 0u8), (50.0, 180), (90.0, 255)] {
            assert_eq!(a.color_lit(&[v], Some(h), Some(255), None, None), b.color_lit(&[v], Some(h), Some(255), None, None));
        }
    }

    /// Tones are saved only when set, and an absent one reads as none.
    #[test]
    fn tones_are_saved_only_when_set() {
        let mut renderer = lit_relief(None, 45.0, None, false, None, 0.0);
        let json = serde_json::to_string(&renderer).unwrap();
        assert!(!json.contains("tones"), "{json}");
        if let RasterRenderer::ShadedRelief { tones, .. } = &mut renderer {
            *tones = Some(ReliefTones { flat: Some(Rgba::rgb(1, 2, 3)), ..ReliefTones::default() });
        }
        let json = serde_json::to_string(&renderer).unwrap();
        assert!(json.contains("\"tones\":{\"flat\":[1,2,3,255]}"), "{json}");
        let back: RasterRenderer = serde_json::from_str(&json).unwrap();
        assert_eq!(back, renderer);
        let none: RasterRenderer =
            serde_json::from_str(&serde_json::to_string(&lit_relief(None, 45.0, None, false, None, 0.0)).unwrap()).unwrap();
        assert!(matches!(none, RasterRenderer::ShadedRelief { tones: None, .. }));
    }

    /// Coloured light (#3772): each colour is scaled to unit luminance; with none (or both null)
    /// the relief is painted exactly as before; with a warm sun and a cool shadow, a grey relief's
    /// light keeps about its brightness, its shaded slopes turn bluer and its lit slopes warmer.
    #[test]
    fn coloured_light_tints_without_changing_brightness() {
        let luma = |t: [f64; 3]| 0.2126 * t[0] + 0.7152 * t[1] + 0.0722 * t[2];
        for c in [Rgba::rgb(0xFF, 0xFB, 0xF3), Rgba::rgb(0x95, 0xA7, 0xBB), Rgba::rgb(10, 200, 30)] {
            assert!((luma(light_tint(Some(c))) - 1.0).abs() < 1e-12, "{c:?}");
        }
        assert_eq!(light_tint(None), [1.0; 3]);
        assert_eq!(light_tint(Some(Rgba::rgb(0, 0, 0))), [1.0; 3], "no hue to scale: white");
        let (r, mut style) = heights_relief(lit_relief(None, 40.0, Some(0.45), true, None, 0.0));
        let plain = Colorizer::new(&style, &r, None);
        let paint = |c: &Colorizer, h: u8| c.color_lit(&[50.0], Some(h), Some(200), Some(30), None).unwrap();
        let white: Vec<_> = (0..=255).map(|h| paint(&plain, h)).collect();
        if let RasterRenderer::ShadedRelief { sun_color, shadow_color, .. } = &mut style.renderer {
            (*sun_color, *shadow_color) = (Some(Rgba::rgb(0xFF, 0xFB, 0xF3)), Some(Rgba::rgb(0x95, 0xA7, 0xBB)));
        }
        let tinted = Colorizer::new(&style, &r, None);
        let grey = |c: [u8; 4]| 0.2126 * f64::from(c[0]) + 0.7152 * f64::from(c[1]) + 0.0722 * f64::from(c[2]);
        for h in [0u8, 40, 120, 200, 255] {
            let (w, t) = (white[h as usize], paint(&tinted, h));
            assert!((grey(w) - grey(t)).abs() <= 2.0, "{h}: {w:?} {t:?}: the brightness kept");
        }
        // Saturated colours keep the brightness too: a channel past white is brought back toward
        // the colour's grey, not clipped alone (#0000FF's blue factor is about 14).
        for (sun_c, sky_c) in [(Rgba::rgb(0, 0, 255), None), (Rgba::rgb(255, 0, 0), Some(Rgba::rgb(0, 0, 255)))] {
            let mut strong = style.clone();
            if let RasterRenderer::ShadedRelief { sun_color, shadow_color, .. } = &mut strong.renderer {
                (*sun_color, *shadow_color) = (Some(sun_c), sky_c);
            }
            let strong = Colorizer::new(&strong, &r, None);
            for h in [0u8, 40, 120, 200, 255] {
                let (w, t) = (white[h as usize], paint(&strong, h));
                assert!((grey(w) - grey(t)).abs() <= 2.0, "{sun_c:?} {h}: {w:?} {t:?}: the brightness kept");
            }
        }
        let pulled = within_white([0.0, 0.0, 3000.0]);
        assert!((luma(pulled) - 0.0722 * 3000.0).abs() < 1e-9 && (pulled[2] - 255.0).abs() < 1e-9, "{pulled:?}");
        assert!(pulled[0] > 200.0 && pulled[0] == pulled[1], "toward its grey: {pulled:?}");
        assert_eq!(within_white([10.0, 20.0, 255.0]), [10.0, 20.0, 255.0], "within white, as it is");
        assert_eq!(within_white([400.0, 400.0, 400.0]), [255.0; 3], "brighter than white: white");
        // In shadow (only the sky's light), blue over red; in the sun, less so.
        let shade = paint(&tinted, 0);
        let sun = paint(&tinted, 255);
        assert!(i32::from(shade[2]) - i32::from(shade[0]) > 20, "{shade:?}");
        assert!(i32::from(sun[2]) - i32::from(sun[0]) < i32::from(shade[2]) - i32::from(shade[0]), "{sun:?} {shade:?}");
        // Null colours draw today's pixels.
        if let RasterRenderer::ShadedRelief { sun_color, shadow_color, .. } = &mut style.renderer {
            (*sun_color, *shadow_color) = (None, None);
        }
        let again = Colorizer::new(&style, &r, None);
        assert!((0..=255).all(|h| paint(&again, h) == white[h as usize]));
        // Explicit white draws exactly as none does, on a coloured ramp too.
        let (ramped, mut set) = heights_relief(lit_relief(Some(Ramp::Terrain), 40.0, Some(0.45), true, None, 0.0));
        let none = Colorizer::new(&set, &ramped, None);
        let before: Vec<_> = (0..=255).map(|h| paint(&none, h)).collect();
        if let RasterRenderer::ShadedRelief { sun_color, shadow_color, .. } = &mut set.renderer {
            (*sun_color, *shadow_color) = (Some(Rgba::rgb(255, 255, 255)), Some(Rgba::rgb(255, 255, 255)));
        }
        let explicit = Colorizer::new(&set, &ramped, None);
        assert!((0..=255).all(|h| paint(&explicit, h) == before[h as usize]));
        // Any grey too: #050505 is no hue, exactly white light, not 1 plus a rounding error.
        assert_eq!(light_tint(Some(Rgba::rgb(5, 5, 5))), [1.0; 3]);
        if let RasterRenderer::ShadedRelief { sun_color, shadow_color, .. } = &mut set.renderer {
            (*sun_color, *shadow_color) = (Some(Rgba::rgb(5, 5, 5)), Some(Rgba::rgb(128, 128, 128)));
        }
        let greys = Colorizer::new(&set, &ramped, None);
        assert!((0..=255).all(|h| paint(&greys, h) == before[h as usize]));
    }

    /// Without aerial perspective (#3141), its default, Shaded Relief keeps the previous lighting
    /// formula, applied to the precisely sampled ramp colour (#3024): over heights, every hillshade,
    /// the sky, fill light, rock, ambient, balanced light, sun's altitude and brightness.
    /// A project from before aerial perspective reads as none.
    #[test]
    fn no_aerial_perspective_paints_as_before() {
        // The lighting before #3141, with the ramp now sampled at full precision (#3024).
        let before = |c: &Colorizer, v0: f32, hillshade: Option<u8>, sky: Option<u8>, fill: Option<u8>, rock: Option<u8>| {
            let RasterRenderer::ShadedRelief { ramp, rock: steep, altitude, ambient: setting, balanced, .. } = &c.style.renderer else {
                panic!("a relief")
            };
            let h = hillshade.unwrap_or(180) as f64 / 255.0;
            let base = ramp.as_ref().map(|r| r.at(c.norms[0].t(f64::from(v0))).0).unwrap_or([255, 255, 255, 255]);
            let base = match (steep, rock) {
                (Some(steep), Some(share)) if share > 0 => Rgba(base).lerp(steep.color.with_alpha(255), f64::from(share) / 255.0).0,
                _ => base,
            };
            let share = relief_ambient(*setting, *balanced);
            let a = share * sky.map_or(1.0, |s| f64::from(s) / 255.0);
            let f = fill.map_or(0.0, |f| f64::from(f) / 255.0);
            let flat = (255.0 * altitude.clamp(0.0, 90.0).to_radians().sin()).round();
            let lit =
                if *balanced && flat > 0.0 { (a + (1.0 - share) * h * 255.0 / flat).min(BALANCED_MAX) } else { a + (1.0 - share) * h };
            let m = |c: u8| (c as f64 * (lit + f)).round().clamp(0.0, 255.0) as u8;
            c.enhance([m(base[0]), m(base[1]), m(base[2]), 255])
        };
        let (mut painted, lights) = (0, [(None, None, None), (Some(128), Some(40), Some(200)), (Some(0), Some(255), Some(0))]);
        for ramp in [None, Some(Ramp::Terrain)] {
            for (ambient, balanced) in [(None, false), (Some(0.4), false), (None, true), (Some(0.8), true)] {
                for rock in [None, Some(Rock::DEFAULT)] {
                    for altitude in [0.0, 30.0, 45.0, 89.0] {
                        for brightness in [0.0, 20.0] {
                            let (r, mut style) = heights_relief(lit_relief(ramp.clone(), altitude, ambient, balanced, rock, 0.0));
                            style.brightness = brightness;
                            let c = Colorizer::new(&style, &r, None);
                            for v in [0.0, 12.0, 37.5, 50.0, 99.0, 100.0, 140.0, -5.0] {
                                for h in (0..=255u8).step_by(15).chain([255]).map(Some).chain([None]) {
                                    for (sky, fill, steep) in lights {
                                        let want = Some(before(&c, v, h, sky, fill, steep));
                                        assert_eq!(c.color_lit(&[v], h, sky, fill, steep), want, "{ramp:?} {altitude}° {v} {h:?}");
                                        painted += 1;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(painted > 50_000, "{painted}");
    }

    /// Aerial perspective (#3141): low ground on the stretch is lit with less contrast, pulled
    /// toward flat ground's light, and hazed toward #ECECEC, the more the lower, with a power of 1.5;
    /// the top of the stretch keeps its relief. A colour bar shows the haze but not the pull.
    #[test]
    fn aerial_perspective_hazes_and_flattens_low_ground() {
        // None for none or not a number, all of it at the bottom of the stretch, none at the top.
        for (aerial, t, k) in [(0.0, 0.0, 0.0), (-1.0, 0.0, 0.0), (f64::NAN, 0.0, 0.0), (0.6, 0.0, 0.6), (0.6, 1.0, 0.0), (2.0, -1.0, 1.0)]
        {
            assert_eq!(aerial_share(aerial, t), k, "{aerial} {t}");
        }
        assert!((aerial_share(1.0, 0.5) - 0.5f64.powf(1.5)).abs() < 1e-12 && aerial_share(0.6, f64::NAN) == 0.6);

        let grey = |aerial: f64, balanced: bool| {
            let (r, style) = heights_relief(lit_relief(None, 45.0, None, balanced, None, aerial));
            move |v: f32, h: u8| Colorizer::new(&style, &r, None).color_lit(&[v], Some(h), None, None, None).map(|c| c[0]).unwrap()
        };
        let (none, set) = (grey(0.0, false), grey(0.6, false));
        // The summit, at the top of the stretch, is drawn as without it, whatever the light.
        for h in [0u8, 90, 180, 255] {
            assert_eq!(set(100.0, h), none(100.0, h), "{h}");
        }
        // The lowest ground, by the formula: the light pulled 0.7 × 0.6 toward flat ground's, then
        // the colour 0.45 × 0.6 toward the haze.
        let flat = (255.0 * 45f64.to_radians().sin()).round() / 255.0;
        for h in [0u8, 90, 180, 255] {
            let lit = 0.25 + 0.75 * f64::from(h) / 255.0;
            let lit = lit + (0.25 + 0.75 * flat - lit) * 0.7 * 0.6;
            let v = 255.0 * lit;
            assert_eq!(set(0.0, h), (v + (236.0 - v) * 0.45 * 0.6).round() as u8, "{h}");
        }
        // Contrast, between a slope turned from the sun and one facing it, grows with the height,
        // and is lower than without it everywhere below the top; the low ground is lighter.
        let contrast = |paint: &dyn Fn(f32, u8) -> u8, v: f32| i32::from(paint(v, 255)) - i32::from(paint(v, 0));
        let mut last = 0;
        for v in [0.0, 25.0, 50.0, 75.0] {
            let c = contrast(&set, v);
            assert!(c > last && c < contrast(&none, v), "{v}: {c}");
            assert!(set(v, 0) > none(v, 0), "{v}: lighter");
            last = c;
        }
        // Balanced, flat ground's own hillshade is its light already: only the haze changes it.
        let balanced = grey(1.0, true);
        let flat_h = hillshade(&[0.0; 9], 1.0, 1.0, 315.0, 45.0, 1.0);
        assert_eq!(balanced(0.0, flat_h), (255.0 + (236.0 - 255.0) * 0.45f64).round() as u8);

        // A colour bar's key: the haze, not the pull toward flat ground's light.
        let (r, style) = heights_relief(lit_relief(Some(Ramp::Terrain), 45.0, None, false, None, 0.6));
        let c = Colorizer::new(&style, &r, None);
        let ramp = |v: f32| Ramp::Terrain.at(c.norms[0].t(f64::from(v))).0;
        for v in [0.0f32, 30.0, 100.0] {
            let k = aerial_share(0.6, f64::from(c.byte(0, v)) / 255.0) * 0.45;
            let hazed = ramp(v).map(|x| (f64::from(x) + (236.0 - f64::from(x)) * k).round() as u8);
            assert_eq!(c.key_color(&[v], Some(255)), Some([hazed[0], hazed[1], hazed[2], 255]), "{v}");
        }
        assert_eq!(c.key_color(&[100.0], Some(255)), Some(ramp(100.0)), "the top: the ramp itself");
    }

    /// Without a terrain type (#3142), its default, a Shaded Relief cell is lit exactly as before it
    /// existed: every hillshade against the formula main lit with, copied here, over windows from
    /// flat to steep facing every way, cell sizes, suns and Z factors; not a number is none too. A
    /// project from before it reads as none, and none saves nothing new.
    #[test]
    fn no_terrain_type_lights_as_before() {
        // Main's hillshade before #3142, as it was.
        let before = |z: &[f64; 9], cx: f64, cy: f64, azimuth: f64, altitude: f64, zf: f64| {
            let [a, b, c, d, _, f, g, h, i] = *z;
            let dzdx = ((c + 2.0 * f + i) - (a + 2.0 * d + g)) / (8.0 * cx.max(1e-9));
            let dzdy = ((g + 2.0 * h + i) - (a + 2.0 * b + c)) / (8.0 * cy.max(1e-9));
            let tilt = (zf * (dzdx * dzdx + dzdy * dzdy).sqrt()).atan();
            let aspect = if dzdx != 0.0 || dzdy != 0.0 { dzdy.atan2(-dzdx) } else { 0.0 };
            let zenith = (90.0 - altitude.clamp(0.0, 90.0)).to_radians();
            let az = (360.0 - azimuth + 90.0).rem_euclid(360.0).to_radians();
            let v = zenith.cos() * tilt.cos() + zenith.sin() * tilt.sin() * (az - aspect).cos();
            (v.max(0.0) * 255.0).round().clamp(0.0, 255.0) as u8
        };
        // Heights from a linear congruential sequence, 0 to `relief`: windows of every slope and aspect.
        let mut seed = 12_345u64;
        let mut next = move || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut lit = 0;
        for relief in [0.0, 0.5, 5.0, 50.0, 500.0] {
            for _ in 0..200 {
                let z: [f64; 9] = std::array::from_fn(|_| next() * relief);
                for (cx, cy) in [(1.0, 1.0), (30.0, 30.0), (90.0, 60.0)] {
                    for (azimuth, altitude) in [(315.0, 45.0), (90.0, 20.0), (200.0, 70.0)] {
                        for zf in [1.0, 2.0] {
                            for none in [0.0, -0.0, f64::NAN] {
                                let want = before(&z, cx, cy, azimuth, altitude, zf);
                                assert_eq!(relief_hillshade(&z, cx, cy, azimuth, altitude, zf, none), want, "{z:?} {none}");
                                lit += 1;
                            }
                        }
                    }
                }
            }
        }
        assert!(lit > 50_000, "{lit}");
        let old = r#"{"ShadedRelief":{"band":0,"ramp":null,"azimuth":315.0,"altitude":45.0,"z_factor":1.0}}"#;
        let read: RasterRenderer = serde_json::from_str(old).unwrap();
        assert!(matches!(read, RasterRenderer::ShadedRelief { terrain_type, .. } if terrain_type == 0.0));
        assert_eq!(serde_json::to_string(&read).unwrap(), old, "none saves nothing new");
    }

    /// The terrain type's curve (#3142): `g′ = g₀ × (g / g₀)^p`, `p = 1 − 0.5 × terrain_type`,
    /// pivoting on 30°, the steepening at most 8 times; above 0 gentle slopes are steepened and
    /// steep ones calmed, below 0 the reverse; flat ground stays flat.
    #[test]
    fn the_terrain_type_reshapes_the_gradient_about_30_degrees() {
        let g0 = 30f64.to_radians().tan();
        let shaped = |terrain_type: f64, g: f64| g * terrain_type_factor(terrain_type, g);
        for terrain_type in [-1.0, -0.6, 0.3, 0.6, 1.0] {
            assert!((shaped(terrain_type, g0) - g0).abs() < 1e-12, "{terrain_type}: 30° unchanged");
            for degrees in [2.0, 5.0, 15.0, 45.0, 70.0] {
                let g = f64::to_radians(degrees).tan();
                let p = 1.0 - 0.5 * terrain_type;
                assert!((shaped(terrain_type, g) - g0 * (g / g0).powf(p)).abs() < 1e-12, "{terrain_type} {degrees}°");
                // Toward 30° above 0, away from it below.
                assert_eq!(shaped(terrain_type, g) > g, (terrain_type > 0.0) == (degrees < 30.0), "{terrain_type} {degrees}°");
            }
        }
        // At most 8 times steeper: nearly flat noise, flat ground and not a number.
        for g in [1e-4, 1e-9, 0.0, f64::NAN] {
            assert_eq!(terrain_type_factor(1.0, g), TERRAIN_TYPE_MAX_STEEPEN, "{g}");
        }
        // None for 0 or not a number; past ±1 counts as ±1.
        let g = 5f64.to_radians().tan();
        assert_eq!((terrain_type_factor(0.0, g), terrain_type_factor(f64::NAN, g)), (1.0, 1.0));
        assert_eq!(terrain_type_factor(3.0, g), terrain_type_factor(1.0, g));
        assert_eq!(terrain_type_factor(-3.0, g), terrain_type_factor(-1.0, g));
        // A gentle slope turned from the sun darkens above 0 and lightens below; flat ground keeps
        // its light at any setting.
        let east: [f64; 9] = std::array::from_fn(|k| [10.0, 5.0, 0.0][k % 3]);
        let lit = |terrain_type: f64| relief_hillshade(&east, 50.0, 50.0, 270.0, 45.0, 1.0, terrain_type);
        assert!(lit(0.6) < lit(0.0) && lit(-0.6) > lit(0.0), "{} {} {}", lit(0.6), lit(0.0), lit(-0.6));
        assert_eq!(relief_hillshade(&[7.0; 9], 50.0, 50.0, 270.0, 45.0, 1.0, 1.0), hillshade(&[7.0; 9], 50.0, 50.0, 270.0, 45.0, 1.0));
        // An infinite gradient (an infinite height in a float model) stays infinite at any setting,
        // so it is lit as without one, never drawn black.
        let mut wall = [0.0; 9];
        wall[5] = f64::INFINITY;
        for (terrain_type, azimuth) in [(0.6, 270.0), (0.6, 90.0), (-0.6, 90.0), (1.0, 0.0)] {
            let want = hillshade(&wall, 50.0, 50.0, azimuth, 45.0, 2.0);
            assert_eq!(relief_hillshade(&wall, 50.0, 50.0, azimuth, 45.0, 2.0, terrain_type), want, "{terrain_type} {azimuth}");
        }
        assert!(hillshade(&wall, 50.0, 50.0, 270.0, 45.0, 2.0) > 0, "lit without a terrain type");
    }

    /// A Shaded Relief that adjusts its Z factor to the scale (#4000) keeps it through a round trip,
    /// and one that doesn't saves without the key and reads from files that never had it.
    #[test]
    fn a_z_factor_adjusted_to_the_scale_is_saved_only_when_set() {
        let old = r#"{"ShadedRelief":{"band":0,"ramp":null,"azimuth":315.0,"altitude":45.0,"z_factor":1.0}}"#;
        let read: RasterRenderer = serde_json::from_str(old).unwrap();
        assert!(matches!(read, RasterRenderer::ShadedRelief { z_adjust: None, .. }));
        assert!(!serde_json::to_string(&read).unwrap().contains("z_adjust"), "an unset one is not written");
        let set = r#"{"ShadedRelief":{"band":0,"ramp":null,"azimuth":315.0,"altitude":45.0,"z_factor":1.0,"z_adjust":{"power":0.664,"factor":0.024}}}"#;
        let read: RasterRenderer = serde_json::from_str(set).unwrap();
        assert!(matches!(read, RasterRenderer::ShadedRelief { z_adjust: Some(a), .. } if a == ZAdjust::DEFAULT));
        let back: RasterRenderer = serde_json::from_str(&serde_json::to_string(&read).unwrap()).unwrap();
        assert_eq!(back, read);
    }

    /// The adjusted Z factor: the set one plus the pixel's ground size to a power, times a factor;
    /// the set one where the size is no positive number.
    #[test]
    fn the_adjusted_z_factor_grows_with_the_ground_a_pixel_covers() {
        let a = ZAdjust::DEFAULT;
        // About 0.23 at a 30 m pixel, 2.4 at 1 km and 11 at 10 km, as ArcGIS Pro's table reads.
        for (m, term) in [(30.0, 0.23), (1000.0, 2.36), (10_000.0, 10.86)] {
            assert!((a.z_factor(2.0, m) - 2.0 - term).abs() < 0.12, "{m}: {}", a.z_factor(2.0, m));
        }
        for m in [0.0, -5.0, f64::NAN, f64::INFINITY] {
            assert_eq!(a.z_factor(2.0, m), 2.0, "{m}");
        }
        // A power or factor that overflows leaves the set Z.
        assert_eq!(ZAdjust { power: 2.0, factor: f64::MAX }.z_factor(1.0, 1e300), 1.0);
    }

    /// Flat ground's detail (#3143): a metre above the neighbourhood brightens by 40 at full
    /// amount, kept within ±80, scaled by the amount and by a weight fading from flat ground to
    /// none at 4°; past that, and for what isn't a number, nothing moves. A project from before it
    /// reads as none and saves as it was.
    #[test]
    fn flat_ground_detail_moves_the_light_by_height_on_flat_ground_only() {
        let shift = |amount, degrees, above| Flats { amount, size: 6 }.shift(degrees, above);
        let flat = [shift(1.0, 0.0, 1.0), shift(1.0, 0.0, -0.5), shift(1.0, 0.0, 3.0), shift(1.0, 0.0, -9.0), shift(0.5, 0.0, 1.0)];
        assert_eq!(flat, [40.0, -20.0, 80.0, -80.0, 20.0]);
        let sloped = [shift(1.0, 1.0, 1.0), shift(1.0, 2.0, -1.0), shift(1.0, 4.0, 1.0), shift(1.0, 30.0, -5.0)];
        assert_eq!(sloped, [30.0, -20.0, 0.0, 0.0]);
        let odd = [shift(0.0, 0.0, 1.0), shift(2.0, 0.0, 1.0), shift(1.0, 0.0, f64::NAN), shift(1.0, f64::NAN, 1.0)];
        assert_eq!(odd, [0.0, 40.0, 0.0, 0.0]);
        let before = r#"{"ShadedRelief":{"band":0,"ramp":"Terrain","azimuth":315.0,"altitude":45.0,"z_factor":2.0}}"#;
        let read: RasterRenderer = serde_json::from_str(before).unwrap();
        assert!(matches!(read, RasterRenderer::ShadedRelief { flats: None, .. }));
        assert_eq!(serde_json::to_string(&read).unwrap(), before);
    }

    /// A Shaded Relief's generalisation (#3145): a project from before it reads as 0 (off) and
    /// saves as it was; one set is saved in metres and reads back.
    #[test]
    fn a_reliefs_generalisation_is_saved_only_when_set() {
        let before = r#"{"ShadedRelief":{"band":0,"ramp":"Terrain","azimuth":315.0,"altitude":45.0,"z_factor":2.0}}"#;
        let read: RasterRenderer = serde_json::from_str(before).unwrap();
        assert!(matches!(read, RasterRenderer::ShadedRelief { generalize: 0.0, .. }));
        assert_eq!(serde_json::to_string(&read).unwrap(), before);
        let set = r#"{"ShadedRelief":{"band":0,"ramp":"Terrain","azimuth":315.0,"altitude":45.0,"z_factor":2.0,"generalize":120.0}}"#;
        let read: RasterRenderer = serde_json::from_str(set).unwrap();
        assert!(matches!(read, RasterRenderer::ShadedRelief { generalize: 120.0, .. }));
        assert_eq!(serde_json::to_string(&read).unwrap(), set);
    }

    /// `r`'s heights smoothed the slow way, as a generalised relief's are (#3145): each the mean of
    /// the valid heights around it weighted by the three boxes' kernel of `sigma` cells.
    fn smoothed_by_kernel(r: &Raster, sigma: f64) -> Raster {
        let mut kernel = vec![1.0];
        for rad in crate::generalize::box_radii(sigma) {
            let width = 2 * rad + 1;
            let mut next = vec![0.0; kernel.len() + width - 1];
            for (i, k) in kernel.iter().enumerate() {
                for slot in next.iter_mut().skip(i).take(width) {
                    *slot += k / width as f64;
                }
            }
            kernel = next;
        }
        let reach = (kernel.len() / 2) as i64;
        let (w, h) = (i64::from(r.width), i64::from(r.height));
        let data = (0..w * h)
            .map(|i| {
                let (c, row) = (i % w, i / w);
                r.value(0, c, row).map_or(f32::NAN, |_| {
                    let (mut sum, mut weight) = (0.0, 0.0);
                    for dy in -reach..=reach {
                        for dx in -reach..=reach {
                            if let Some(v) = r.value(0, c + dx, row + dy) {
                                let k = kernel[(dx + reach) as usize] * kernel[(dy + reach) as usize];
                                (sum, weight) = (sum + k * f64::from(v), weight + k);
                            }
                        }
                    }
                    (sum / weight) as f32
                })
            })
            .collect();
        Raster::new("smoothed", r.width, r.height, vec![data], r.transform, r.crs, None, ColorHint::Gray, "Float32").unwrap()
    }

    /// A generalised relief (#3145) casts its shadows and sees its sky from its heights smoothed as
    /// its light is: each grid is the one traced over the heights smoothed the slow way (within a
    /// level, for the rounding of the heights kept); at 0, over the heights as they are; a tower's
    /// sharp shadow becomes a hill's soft one.
    #[test]
    fn a_generalised_relief_casts_shadows_and_sees_its_sky_from_its_smoothed_heights() {
        use std::sync::atomic::AtomicBool;
        let grids = |metres: f64| {
            let mut rl = tower(1.0);
            if let RasterRenderer::ShadedRelief { generalize, sky, .. } = &mut rl.style.renderer {
                (*generalize, *sky) = (metres, 1.0);
            }
            let CastShadows::Ready(shadow) = rl.cast_shadows(true, (0, 1), || {}) else { panic!("{metres}: shadows") };
            let CastShadows::Ready(sky) = rl.sky_view(true, (0, 1), || {}) else { panic!("{metres}: sky") };
            (shadow, sky)
        };
        let raw = tower(0.0).preview_ok("checking resident pixels").map(Arc::as_ref).cloned().unwrap();
        let mask = RasterMask::default();
        let traced = |r: &Raster| {
            let stop = AtomicBool::new(false);
            let shadow = crate::shadow::light(r, 0, &mask, 90.0, 30.0, crate::shadow::soft_edge(None), 1.0, 1, &stop).unwrap();
            (shadow, crate::shadow::sky(r, 0, &mask, 1.0, 1, &stop).unwrap())
        };
        let near = |a: &[u8], b: &[u8]| a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.abs_diff(*y) <= 1);
        let (shadow, sky) = grids(0.0);
        let (want_shadow, want_sky) = traced(&raw);
        assert!(*shadow == want_shadow && *sky == want_sky, "as they are");
        let (shadow, sky) = grids(90.0);
        let (want_shadow, want_sky) = traced(&smoothed_by_kernel(&raw, 3.0));
        assert!(near(&shadow, &want_shadow), "shadows");
        assert!(near(&sky, &want_sky), "sky");
        assert_ne!(*shadow, traced(&raw).0, "the tower's shadow is softened");
    }

    /// A generalised relief (#3145) with both cast shadows and sky asked for at once smooths its
    /// grid once, for both traces, and both grids land.
    #[test]
    fn a_reliefs_shadows_and_sky_share_one_smoothed_grid() {
        let mut rl = tower(1.0);
        let name = "shares its smoothing";
        rl.data = rl.preview_ok("checking resident pixels").map(Arc::as_ref).cloned().map(|mut r| {
            r.name = name.into();
            LayerPixels::new(Arc::new(r))
        });
        if let RasterRenderer::ShadedRelief { generalize, sky, .. } = &mut rl.style.renderer {
            (*generalize, *sky) = (90.0, 1.0);
        }
        {
            // Both asked while neither has started tracing.
            let _hold = hold_cast_shadows();
            assert_eq!(rl.cast_shadows(false, (0, 1), || {}), CastShadows::Pending);
            assert_eq!(rl.sky_view(false, (0, 1), || {}), CastShadows::Pending);
        }
        assert!(matches!(rl.cast_shadows(true, (0, 1), || {}), CastShadows::Ready(_)));
        assert!(matches!(rl.sky_view(true, (0, 1), || {}), CastShadows::Ready(_)));
        assert_eq!(crate::generalize::smoothings_of(name), 1);
    }

    /// A shared smoothing keeps only heights: one stopped with the grid that started it, or refused
    /// for that grid's plan, is worked out again by the next grid that reads it, under its own stop
    /// and plan; heights worked out are read by the next with no smoothing (#3466 review).
    #[test]
    fn a_shared_smoothing_keeps_only_heights() {
        use crate::shadow::Unlit;
        let heights = tower(0.0).preview_ok("checking resident pixels").map(Arc::as_ref).cloned().unwrap();
        for failed in [Unlit::Stopped, Unlit::TooLarge { bytes: 2, limit: 1 }] {
            let cell = SharedSmoothing::default();
            let go = std::sync::atomic::AtomicBool::new(false);
            let fits = |_| Ok(());
            assert_eq!(shared_smoothed(&cell, &go, 1, || Err(failed.clone()), fits).err(), Some(failed.clone()));
            let worked = shared_smoothed(&cell, &go, 1, || Ok(heights.clone()), fits).map(|(h, _)| h);
            assert!(worked.is_ok(), "{failed:?}: smoothed again, under the next grid's stop and plan");
            let kept =
                shared_smoothed(&cell, &go, 1, || panic!("{failed:?}: kept heights are read, not smoothed again"), fits).map(|(h, _)| h);
            assert!(kept.is_ok_and(|k| worked.is_ok_and(|w| Arc::ptr_eq(&k, &w))));
        }
    }

    /// A grid that waits for another's smoothing stops waiting when it is stopped itself, rather
    /// than block until that one is done (#3466 review).
    #[test]
    fn a_grid_waiting_for_a_shared_smoothing_stops_with_its_own_stop() {
        use std::sync::atomic::AtomicBool;
        let cell = Arc::new(SharedSmoothing::default());
        let smoothing = cell.lock().unwrap_or_else(|e| e.into_inner());
        let stop = Arc::new(AtomicBool::new(false));
        let (sent, got) = std::sync::mpsc::channel();
        {
            let (cell, stop) = (cell.clone(), stop.clone());
            std::thread::Builder::new()
                .spawn(move || {
                    let _ = sent.send(shared_smoothed(&cell, &stop, 1, || Err(crate::shadow::Unlit::Failed), |_| Ok(())).map(|_| ()).err());
                })
                .expect("a thread for the waiting grid");
        }
        // Waiting for the smoothing held here, then stopped.
        assert!(light_hooks::seen(&format!("waits {:p}", &*cell), 1), "the grid waits for the held smoothing");
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let waited = got.recv_timeout(std::time::Duration::from_secs(5));
        drop(smoothing);
        assert_eq!(waited, Ok(Some(crate::shadow::Unlit::Stopped)));
    }

    /// A grid refused for its smoothing's memory and one refused for its own trace's are said by the
    /// phase that doesn't fit (#3466 review).
    #[test]
    fn a_grid_refused_for_memory_says_which_phase() {
        use crate::shadow::Unlit;
        let smoothing = unlit_said("Cast shadows aren't drawn", Unlit::TooLarge { bytes: 3 << 20, limit: 2 << 20 });
        assert!(smoothing.contains("smoothing its heights") && smoothing.contains("3 MiB"), "{smoothing}");
        let trace = unlit_said("Cast shadows aren't drawn", Unlit::TraceTooLarge { traces: 3, bytes: 3 << 20, limit: 2 << 20 });
        assert!(
            trace.contains("its smoothed heights and the 3 traces reading them need 3 MiB") && !trace.contains("smoothing its"),
            "{trace}"
        );
    }

    /// A grid that reads another's smoothed heights plans all the traces reading them together, its
    /// own and the others', beside the smoothing: with room for the smoothing and one trace, a copy
    /// lit by another sun that shares the smoothing is refused for its trace (#3466 review).
    #[test]
    fn a_grid_reading_shared_heights_plans_every_trace_on_them() {
        let mut rl = tower(1.0);
        let name = "two suns on one smoothing";
        rl.data = rl.preview_ok("checking resident pixels").map(Arc::as_ref).cloned().map(|mut r| {
            r.name = name.into();
            LayerPixels::new(Arc::new(r))
        });
        if let RasterRenderer::ShadedRelief { generalize, .. } = &mut rl.style.renderer {
            *generalize = 90.0;
        }
        let mut copy = rl.clone();
        if let RasterRenderer::ShadedRelief { azimuth, .. } = &mut copy.style.renderer {
            *azimuth = 0.0;
        }
        let r = rl.preview_ok("checking resident pixels").cloned().unwrap();
        crate::generalize::limit_for(name, crate::generalize::traced_bytes(&r, 90.0, 1));
        // One trace held while the other grid reads the same heights.
        light_hooks::hold(name);
        assert_eq!(rl.cast_shadows(false, (0, 1), || {}), CastShadows::Pending);
        assert_eq!(copy.cast_shadows(false, (9, 1), || {}), CastShadows::Pending);
        let one_held = light_hooks::seen(&format!("held {name}"), 1) && light_hooks::seen(&format!("done {name}"), 1);
        let grids = [rl.cast_shadows(false, (0, 1), || {}), copy.cast_shadows(false, (9, 1), || {})];
        light_hooks::release(name);
        assert!(one_held, "one trace runs, the other is refused");
        let running = grids.iter().filter(|g| **g == CastShadows::Pending).count();
        let refused = grids.iter().filter(|g| matches!(g, CastShadows::Unavailable(e) if e.contains("traces reading them"))).count();
        assert_eq!((running, refused), (1, 1), "one grid smooths and traces, the other's trace doesn't fit beside it");
        assert_eq!(crate::generalize::smoothings_of(name), 1);
    }

    /// Traces on shared smoothed heights are counted while they run: with room for two, a third
    /// sun's is refused while two run, and drawn when asked again once they have ended (#3466
    /// review).
    #[test]
    fn a_trace_refused_beside_others_is_drawn_once_they_end() {
        let mut rl = tower(1.0);
        let name = "three suns on one smoothing";
        rl.data = rl.preview_ok("checking resident pixels").map(Arc::as_ref).cloned().map(|mut r| {
            r.name = name.into();
            LayerPixels::new(Arc::new(r))
        });
        if let RasterRenderer::ShadedRelief { generalize, .. } = &mut rl.style.renderer {
            *generalize = 90.0;
        }
        let lit = |azimuth: f64| {
            let mut copy = rl.clone();
            if let RasterRenderer::ShadedRelief { azimuth: a, .. } = &mut copy.style.renderer {
                *a = azimuth;
            }
            copy
        };
        let suns = [(lit(0.0), (0, 1)), (lit(120.0), (5, 1)), (lit(240.0), (9, 1))];
        let r = rl.preview_ok("checking resident pixels").cloned().unwrap();
        crate::generalize::limit_for(name, crate::generalize::traced_bytes(&r, 90.0, 2));
        light_hooks::hold(name);
        for (sun, owner) in &suns {
            assert_eq!(sun.cast_shadows(false, *owner, || {}), CastShadows::Pending);
        }
        // Two traces held, the third refused.
        let two_held = light_hooks::seen(&format!("held {name}"), 2) && light_hooks::seen(&format!("done {name}"), 1);
        let grids: Vec<_> = suns.iter().map(|(sun, owner)| sun.cast_shadows(false, *owner, || {})).collect();
        light_hooks::release(name);
        assert!(two_held, "two traces run, the third is refused: {grids:?}");
        let refused = grids.iter().position(|g| matches!(g, CastShadows::Unavailable(e) if e.contains("traces reading them")));
        assert_eq!(grids.iter().filter(|g| **g == CastShadows::Pending).count(), 2, "{grids:?}");
        let refused = refused.expect("the third sun's trace is refused");
        for (sun, owner) in &suns {
            sun.cast_shadows(true, *owner, || {});
        }
        let (sun, owner) = &suns[refused];
        assert!(matches!(sun.cast_shadows(true, *owner, || {}), CastShadows::Ready(_)), "asked again once the others ended");
    }

    /// A grid planned for more traces than another's smoothing was (the sky turned on while the
    /// shadows' smoothing runs) smooths under its own plan rather than read it (#3466 review).
    #[test]
    fn a_grid_planned_for_more_traces_smooths_on_its_own() {
        let mut rl = tower(1.0);
        let name = "planned for more";
        rl.data = rl.preview_ok("checking resident pixels").map(Arc::as_ref).cloned().map(|mut r| {
            r.name = name.into();
            LayerPixels::new(Arc::new(r))
        });
        let set = |rl: &mut RasterLayer, sky_on: f64| {
            if let RasterRenderer::ShadedRelief { generalize, sky, .. } = &mut rl.style.renderer {
                (*generalize, *sky) = (90.0, sky_on);
            }
        };
        {
            let _hold = hold_cast_shadows();
            set(&mut rl, 0.0);
            assert_eq!(rl.cast_shadows(false, (0, 1), || {}), CastShadows::Pending);
            set(&mut rl, 1.0);
            assert_eq!(rl.sky_view(false, (0, 1), || {}), CastShadows::Pending);
        }
        assert!(matches!(rl.sky_view(true, (0, 1), || {}), CastShadows::Ready(_)));
        assert!(matches!(rl.cast_shadows(true, (0, 1), || {}), CastShadows::Ready(_)));
        assert_eq!(crate::generalize::smoothings_of(name), 2);
    }

    /// A relief's grid refused for the memory its shadows and sky would hold together is worked out
    /// again once the sky is off and the shadows alone fit (#3448 review).
    #[test]
    fn a_grid_refused_for_two_traces_is_tried_again_for_one() {
        let mut rl = tower(1.0);
        let name = "refused for two";
        rl.data = rl.preview_ok("checking resident pixels").map(Arc::as_ref).cloned().map(|mut r| {
            r.name = name.into();
            LayerPixels::new(Arc::new(r))
        });
        let set = |rl: &mut RasterLayer, sky_on: f64| {
            if let RasterRenderer::ShadedRelief { generalize, sky, .. } = &mut rl.style.renderer {
                (*generalize, *sky) = (90.0, sky_on);
            }
        };
        set(&mut rl, 1.0);
        let r = rl.preview_ok("checking resident pixels").cloned().unwrap();
        // Room for the smoothing and one trace, not two.
        crate::generalize::limit_for(name, crate::generalize::traced_bytes(&r, 90.0, 1));
        assert!(matches!(rl.cast_shadows(true, (0, 1), || {}), CastShadows::Unavailable(e) if e.contains("clip")));
        set(&mut rl, 0.0);
        assert!(matches!(rl.cast_shadows(true, (0, 1), || {}), CastShadows::Ready(_)), "the sky off, the shadows fit");
    }

    /// A tower lit from the east, drawn as Shaded Relief with `shadow`.
    fn tower(shadow: f64) -> RasterLayer {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 0.0, pixel_width: 30.0, pixel_height: -30.0 };
        let data: Vec<f32> = (0..400).map(|i| if i == 10 * 20 + 10 { 900.0 } else { 0.0 }).collect();
        let r = Raster::new("tower", 20, 20, vec![data], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let mut rl = RasterLayer::from_path(r, "tower.tif");
        rl.style.renderer = grey_relief(90.0, 30.0, 1.0, shadow, 0.0);
        rl
    }

    /// A shadow of 0 casts none and starts no work; one above it is worked out once, kept, waited
    /// for by an export, and worked out again for another sun.
    #[test]
    fn cast_shadows_are_worked_out_once_per_sun() {
        assert_eq!(tower(0.0).cast_shadows(true, (0, 1), || {}), CastShadows::None);
        let mut rl = tower(0.8);
        // Each landing is sent: `landed` is called on the worker just after the grid is kept, so
        // it is waited for, not read at once.
        let (sent, landings) = std::sync::mpsc::channel::<()>();
        let landed = |tx: &std::sync::mpsc::Sender<()>| {
            let tx = tx.clone();
            move || {
                let _ = tx.send(());
            }
        };
        let CastShadows::Ready(grid) = rl.cast_shadows(true, (0, 1), landed(&sent)) else { panic!("waited for") };
        assert!(landings.recv_timeout(std::time::Duration::from_secs(60)).is_ok(), "landed once");
        // West of the tower, in its shadow; east of it, lit.
        assert_eq!(grid[10 * 20 + 9], 0);
        assert_eq!(grid[10 * 20 + 11], 255);
        // Kept: the same grid, nothing worked out again, and nothing more lands.
        assert!(matches!(rl.cast_shadows(false, (0, 1), landed(&sent)), CastShadows::Ready(g) if Arc::ptr_eq(&g, &grid)));
        drop(sent);
        assert!(landings.recv().is_err(), "landed again");
        // The shadow's strength is drawn, not worked out: the grid is kept for another.
        if let RasterRenderer::ShadedRelief { shadow, .. } = &mut rl.style.renderer {
            *shadow = 0.3;
        }
        assert!(matches!(rl.cast_shadows(false, (0, 1), || {}), CastShadows::Ready(g) if Arc::ptr_eq(&g, &grid)));
        // The default softness set by its value traces the same disc: the grid is kept. Another
        // softness is worked out again (another grid: this tower's shadow is whole under both),
        // and going back to the default finds its grid kept (#3144).
        let soften = |rl: &mut RasterLayer, to: Option<f64>| {
            if let RasterRenderer::ShadedRelief { shadow_softness, .. } = &mut rl.style.renderer {
                *shadow_softness = to;
            }
        };
        soften(&mut rl, Some(crate::shadow::SOFT_EDGE));
        assert!(matches!(rl.cast_shadows(false, (0, 1), || {}), CastShadows::Ready(g) if Arc::ptr_eq(&g, &grid)));
        soften(&mut rl, Some(1.0));
        let CastShadows::Ready(crisp) = rl.cast_shadows(true, (0, 1), || {}) else { panic!("waited for") };
        assert!(!Arc::ptr_eq(&crisp, &grid), "another softness, another grid");
        soften(&mut rl, None);
        assert!(matches!(rl.cast_shadows(false, (0, 1), || {}), CastShadows::Ready(g) if Arc::ptr_eq(&g, &grid)));
        // Another sun: worked out again, lit from the west now.
        if let RasterRenderer::ShadedRelief { azimuth, .. } = &mut rl.style.renderer {
            *azimuth = 270.0;
        }
        let CastShadows::Ready(west) = rl.cast_shadows(true, (0, 1), || {}) else { panic!("waited for") };
        assert_eq!((west[10 * 20 + 9], west[10 * 20 + 11]), (255, 0));
        // A copy lit from elsewhere (another map, whose layer has the same id) keeps its own grid
        // beside it: neither stops the other's.
        let mut copy = rl.clone();
        if let RasterRenderer::ShadedRelief { azimuth, .. } = &mut copy.style.renderer {
            *azimuth = 0.0;
        }
        assert!(matches!(copy.cast_shadows(true, (9, 1), || {}), CastShadows::Ready(_)));
        assert!(matches!(rl.cast_shadows(false, (0, 1), || {}), CastShadows::Ready(g) if Arc::ptr_eq(&g, &west)));
    }

    /// A new sun from the same owner stops the work for its last one, unless it is done; another
    /// owner's (a copy on another map) goes on. The work is held before it traces until the end,
    /// so each sun left is still under way, whatever the computer's speed.
    #[test]
    fn a_new_sun_supersedes_the_owners_last_work() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 0.0, pixel_width: 30.0, pixel_height: -30.0 };
        let data: Vec<f32> = (0..120 * 120).map(|i| (((i % 120) as f32 / 7.0).sin() * 300.0) + (i / 120) as f32).collect();
        let r = Raster::new("hills", 120, 120, vec![data], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let hold = hold_cast_shadows();
        let mut rl = RasterLayer::from_path(r, "hills.tif");
        let lit = |rl: &mut RasterLayer, az: f64| {
            rl.style.renderer = grey_relief(az, 10.0, 1.0, 1.0, 0.0);
        };
        let other = |az: f64, rl: &RasterLayer| {
            let mut c = rl.clone();
            lit(&mut c, az);
            c
        };
        let work_of = |rl: &RasterLayer, az: f64| {
            rl.cast
                .0
                .lock()
                .unwrap()
                .iter()
                .find(|j| matches!(j.key.grid, Grid::Shadows { azimuth, .. } if azimuth == az))
                .map(|j| j.work.clone())
        };
        lit(&mut rl, 10.0);
        rl.cast_shadows(false, (0, 1), || {});
        let copy = other(20.0, &rl);
        copy.cast_shadows(false, (9, 1), || {});
        let first = work_of(&rl, 10.0).unwrap();
        lit(&mut rl, 30.0);
        rl.cast_shadows(false, (0, 1), || {});
        // Owner 1's last sun is stopped and let go, unless it was done; owner 2's goes on.
        let stopped = first.stop.load(std::sync::atomic::Ordering::SeqCst);
        assert!(first.is_done() || (stopped && work_of(&rl, 10.0).is_none()));
        let second = work_of(&rl, 20.0).unwrap();
        assert!(!second.stop.load(std::sync::atomic::Ordering::SeqCst));
        assert!(work_of(&rl, 30.0).is_some());
        // Going back to a sun kept stops the one just left, as a new sun would.
        lit(&mut rl, 40.0);
        rl.cast_shadows(false, (0, 1), || {});
        let left = work_of(&rl, 40.0).unwrap();
        lit(&mut rl, 30.0);
        rl.cast_shadows(false, (0, 1), || {});
        assert!(left.is_done() || (left.stop.load(std::sync::atomic::Ordering::SeqCst) && work_of(&rl, 40.0).is_none()));
        drop(hold);
        assert!(matches!(copy.cast_shadows(true, (9, 1), || {}), CastShadows::Ready(_)));
        // Waited for, the latest is drawn.
        assert!(matches!(rl.cast_shadows(true, (0, 1), || {}), CastShadows::Ready(_)));
    }

    /// An export cancelled while it waits for a grid it alone waits for stops the work (the
    /// worker has no probe of its own), and the grid isn't kept: the next draw starts it over.
    #[test]
    fn a_cancelled_export_stops_the_work_it_waited_for() {
        struct Cancelled;
        impl rustgis_data::progress::Probe for Cancelled {
            fn cancelled(&self) -> bool {
                true
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }
        // Gentle ground under a sun at 2°: every cell traces to the raster's edge, far longer
        // than the stop takes.
        let gt = GeoTransform { origin_x: 0.0, origin_y: 0.0, pixel_width: 30.0, pixel_height: -30.0 };
        let data: Vec<f32> = (0..2000 * 2000).map(|i| ((i % 2000) as f32 * 0.01) + ((i / 2000) as f32 * 0.01)).collect();
        let r = Raster::new("plain", 2000, 2000, vec![data], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let mut rl = RasterLayer::from_path(r, "plain.tif");
        rl.style.renderer = grey_relief(135.0, 2.0, 1.0, 1.0, 0.0);
        let (sent, landings) = std::sync::mpsc::channel::<()>();
        {
            let _cancelled = rustgis_data::progress::install(Some(std::sync::Arc::new(Cancelled)));
            let tx = sent.clone();
            let out = rl.cast_shadows(true, (0, 1), move || {
                let _ = tx.send(());
            });
            assert_eq!(out, CastShadows::Pending, "the cancelled export gives up");
        }
        // The worker stops and says so (the map draws again), with no grid.
        assert!(landings.recv_timeout(std::time::Duration::from_secs(60)).is_ok(), "landed");
        let work = rl.cast.0.lock().unwrap().first().map(|j| j.work.clone()).unwrap();
        assert!(work.was_stopped(Grid::Shadows { azimuth: 0.0, altitude: 0.0, soft_edge: 0.0 }.stopped()));
        // Asked again, it starts over.
        rl.cast_shadows(false, (0, 1), || {});
        let again = rl.cast.0.lock().unwrap().first().map(|j| j.work.clone()).unwrap();
        assert!(!Arc::ptr_eq(&work, &again));
        again.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// A frame joining work under way (an export started it) is drawn again when it lands too.
    #[test]
    fn who_joins_work_under_way_is_told_when_it_lands() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 0.0, pixel_width: 30.0, pixel_height: -30.0 };
        let data: Vec<f32> = (0..100 * 100).map(|i| ((i % 100) as f32 * 0.01) + ((i / 100) as f32 * 0.01)).collect();
        let r = Raster::new("plain", 100, 100, vec![data], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let mut rl = RasterLayer::from_path(r, "plain.tif");
        rl.style.renderer = grey_relief(135.0, 3.0, 1.0, 1.0, 0.0);
        let (sent, landings) = std::sync::mpsc::channel::<&'static str>();
        let told = |who: &'static str| {
            let tx = sent.clone();
            move || {
                let _ = tx.send(who);
            }
        };
        // Joined while under way (held before it traces), both are told.
        let hold = hold_cast_shadows();
        let first = rl.cast_shadows(false, (0, 1), told("starter"));
        let joined = rl.cast_shadows(false, (5, 1), told("joiner"));
        drop(hold);
        assert!(first == CastShadows::Pending && joined == CastShadows::Pending, "joined while under way");
        let mut heard = vec![landings.recv_timeout(std::time::Duration::from_secs(120)).unwrap()];
        heard.push(landings.recv_timeout(std::time::Duration::from_secs(120)).unwrap());
        heard.sort_unstable();
        assert_eq!(heard, ["joiner", "starter"]);
        assert!(matches!(rl.cast_shadows(true, (0, 1), || {}), CastShadows::Ready(_)));
    }

    /// Read in place with only its overview held, it is drawn without cast shadows, and says so;
    /// with the whole image held, it has them.
    #[test]
    fn cast_shadows_of_a_raster_read_in_place_need_the_whole_image() {
        let mut rl = tower(1.0);
        rl.in_place = true;
        assert!(matches!(rl.cast_shadows(true, (0, 1), || {}), CastShadows::Ready(_)));
        let mut r = (**rl.preview_ok("checking resident pixels").unwrap()).clone();
        r.overview = Some((80, 80));
        rl.data = Some(LayerPixels::new(Arc::new(r)));
        let CastShadows::Unavailable(why) = rl.cast_shadows(true, (0, 1), || {}) else { panic!("said") };
        assert!(why.contains("read in place"), "{why}");
    }

    /// The sky is worked out once whatever the sun, beside the owner's shadows (neither stops the
    /// other's work); read in place with only its overview held, it is drawn without, and said.
    #[test]
    fn the_sky_is_kept_whatever_the_sun() {
        let mut rl = tower(1.0);
        assert_eq!(rl.sky_view(true, (0, 1), || {}), CastShadows::None, "a sky of 0 has none");
        if let RasterRenderer::ShadedRelief { sky, .. } = &mut rl.style.renderer {
            *sky = 1.0;
        }
        let hold = hold_cast_shadows();
        assert_eq!(rl.sky_view(false, (0, 1), || {}), CastShadows::Pending);
        assert_eq!(rl.cast_shadows(false, (0, 1), || {}), CastShadows::Pending);
        {
            let jobs = rl.cast.0.lock().unwrap();
            assert_eq!(jobs.len(), 2, "both kept");
            assert!(jobs.iter().all(|j| !j.work.stop.load(std::sync::atomic::Ordering::SeqCst)), "neither stopped");
        }
        drop(hold);
        let CastShadows::Ready(sky) = rl.sky_view(true, (0, 1), || {}) else { panic!("waited for") };
        assert!(matches!(rl.cast_shadows(true, (0, 1), || {}), CastShadows::Ready(_)));
        // Beside the tower, the directions toward it are hidden (about 3 of 16); its top sees all.
        assert!((160..240).contains(&sky[10 * 20 + 9]), "{}", sky[10 * 20 + 9]);
        assert_eq!(sky[10 * 20 + 10], 255);
        // Another sun, or another strength: the same sky.
        if let RasterRenderer::ShadedRelief { azimuth, sky, .. } = &mut rl.style.renderer {
            (*azimuth, *sky) = (200.0, 0.4);
        }
        assert!(matches!(rl.sky_view(false, (0, 1), || {}), CastShadows::Ready(g) if Arc::ptr_eq(&g, &sky)));
        let mut r = (**rl.preview_ok("checking resident pixels").unwrap()).clone();
        r.overview = Some((80, 80));
        rl.in_place = true;
        rl.data = Some(LayerPixels::new(Arc::new(r)));
        let CastShadows::Unavailable(why) = rl.sky_view(true, (0, 1), || {}) else { panic!("said") };
        assert!(why.contains("sky visibility") && why.contains("read in place"), "{why}");
    }

    /// The texture (#3146): a texture of 0 has none and starts no work; one above it is worked out
    /// once, kept whatever the sun, Z factor, mask or strength (its peak light, the ground at its
    /// foot dark), worked out again for other pixels, and said when it isn't drawn:
    /// read in place with only its overview, or with no values to shade.
    #[test]
    fn the_texture_is_kept_whatever_the_sun_and_said_when_not_drawn() {
        let mut rl = tower(1.0);
        assert!(rl.casts_shadows(), "shadows");
        assert_eq!(rl.texture_light(true, (0, 1), || {}), CastShadows::None, "a texture of 0 has none");
        assert_eq!(rl.cast_shadow_jobs(), 0, "and starts no work");
        if let RasterRenderer::ShadedRelief { shadow, texture, .. } = &mut rl.style.renderer {
            (*shadow, *texture) = (0.0, 0.7);
        }
        assert!(rl.casts_shadows(), "a texture alone is drawn again as it lands");
        let CastShadows::Ready(grid) = rl.texture_light(true, (0, 1), || {}) else { panic!("waited for") };
        let (peak, beside, far) = (grid[10 * 20 + 10], grid[10 * 20 + 9], grid[2 * 20 + 2]);
        assert!(peak == 255 && beside < 64 && far > beside, "the peak light, the ground at its foot dark: {peak}, {beside}, {far}");
        if let RasterRenderer::ShadedRelief { azimuth, z_factor, texture, .. } = &mut rl.style.renderer {
            (*azimuth, *z_factor, *texture) = (200.0, 3.0, 0.2);
        }
        rl.style.mask.values = vec![900.0];
        assert!(matches!(rl.texture_light(false, (0, 1), || {}), CastShadows::Ready(g) if Arc::ptr_eq(&g, &grid)), "the same grid");
        // Other pixels (the raster edited), another grid.
        let mut r = (**rl.preview_ok("checking resident pixels").unwrap()).clone();
        rl.data = Some(LayerPixels::new(Arc::new(r.clone())));
        assert!(matches!(rl.texture_light(true, (0, 1), || {}), CastShadows::Ready(g) if !Arc::ptr_eq(&g, &grid)));
        let mut empty = r.clone();
        empty.nodata = Some(0.0);
        if let Some(b) = empty.bands.first_mut() {
            b.data.iter_mut().for_each(|v| *v = 0.0);
        }
        rl.data = Some(LayerPixels::new(Arc::new(empty)));
        assert_eq!(
            rl.texture_light(true, (0, 1), || {}),
            CastShadows::Unavailable("its texture isn't drawn: band 1 of tower has no values".into())
        );
        r.overview = Some((80, 80));
        rl.in_place = true;
        rl.data = Some(LayerPixels::new(Arc::new(r)));
        let CastShadows::Unavailable(why) = rl.texture_light(true, (0, 1), || {}) else { panic!("said") };
        assert!(why.starts_with("its texture isn't drawn: it is read in place"), "{why}");
    }

    #[test]
    fn anonymous_fetch_address_wraps_plain_and_is_idempotent() {
        let plain = RasterLayer::unread_in_place("s3://bucket/scene.tif");
        assert_eq!(plain.fetch_address().as_deref(), Some("s3://bucket/scene.tif"));

        let anon = RasterLayer::unread_in_place("s3://bucket/scene.tif").with_anonymous(true);
        assert_eq!(anon.fetch_address().as_deref(), Some("rustgis-anonymous:s3://bucket/scene.tif"));

        let already = RasterLayer::unread_in_place("rustgis-anonymous:s3://bucket/scene.tif").with_anonymous(true);
        assert_eq!(already.fetch_address().as_deref(), Some("rustgis-anonymous:s3://bucket/scene.tif"));

        // A file on this computer is read as it is: its in-place readers don't see through the wrapper.
        let local = RasterLayer::unread_in_place("/data/big.tif").with_anonymous(true);
        assert_eq!(local.fetch_address().as_deref(), Some("/data/big.tif"));
    }

    #[test]
    fn raster_class_styles_edit_colors_labels_and_exact_keys() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 0.0, pixel_width: 1.0, pixel_height: -1.0 };

        // Unique Values: edit colour (including transparent) and label; clear back to file name.
        let mut r =
            Raster::new("hazard", 5, 1, vec![vec![0.0, 2.0, 3.0, 4.0, 5.0]], gt, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
        r.bands[0].classes = vec!["None".into(), String::new(), "Low".into()];
        let mut rl = RasterLayer::from_path(r, "hazard.tif");
        rl.style.renderer = unique_values(rl.preview_ok("checking resident pixels").unwrap(), 0, Ramp::Harbour);

        let (c, l) = rl.set_class_style(&ClassRef::Value("0".into()), Some(Rgba::new(10, 20, 30, 0)), Some("Background")).unwrap();
        assert_eq!((c, l), (Rgba::new(10, 20, 30, 0), "Background".to_string()));
        let (c3, l3) = rl.set_class_style(&ClassRef::Value("3".into()), Some(Rgba::rgb(0xE3, 0x1A, 0x1C)), Some("Medium")).unwrap();
        assert_eq!((c3, l3), (Rgba::rgb(0xE3, 0x1A, 0x1C), "Medium".to_string()));

        let col = Colorizer::new(&rl.style, rl.preview_ok("checking resident pixels").unwrap(), None);
        assert_eq!(col.color(&[0.0], None), None, "alpha 0 draws transparent");
        assert_eq!(col.color(&[3.0], None), Some([0xE3, 0x1A, 0x1C, 255]));
        assert_eq!(
            rl.legend(),
            vec![
                RasterLegend::Class { color: Rgba::new(10, 20, 30, 0), label: "Background".into() },
                RasterLegend::Class { color: Ramp::Harbour.pick(1, 5), label: "Low".into() },
                RasterLegend::Class { color: Rgba::rgb(0xE3, 0x1A, 0x1C), label: "Medium".into() },
                RasterLegend::Class { color: Ramp::Harbour.pick(3, 5), label: "4".into() },
                RasterLegend::Class { color: Ramp::Harbour.pick(4, 5), label: "5".into() },
            ]
        );
        // Clearing a label returns to the file's class name (value 0 -> "None").
        let (_, back) = rl.set_class_style(&ClassRef::Value("0".into()), None, Some("")).unwrap();
        assert_eq!(back, "None");
        assert_eq!(rl.style.renderer.class_label_for_value(0.0), None);
        assert!(rl.set_class_style(&ClassRef::Index(0), Some(Rgba::rgb(1, 2, 3)), None).is_err());
        assert!(rl.set_class_style(&ClassRef::Other, Some(Rgba::rgb(1, 2, 3)), None).is_err());

        // Values that share a display abbreviation (12000 & 12345 -> "12K", 1.234 & 1.2349 ->
        // "1.23") keep distinct exact keys and never collide.
        let r_exact =
            Raster::new("huc", 4, 1, vec![vec![1.234, 1.2349, 12000.0, 12345.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32")
                .unwrap();
        let mut rl_exact = RasterLayer::from_path(r_exact, "huc.tif");
        rl_exact.style.renderer = RasterRenderer::UniqueValues {
            band: 0,
            ramp: Ramp::Harbour,
            values: vec![
                (f64::from(1.234f32), Rgba::rgb(10, 10, 10)),
                (f64::from(1.2349f32), Rgba::rgb(20, 20, 20)),
                (12000.0, Rgba::rgb(30, 30, 30)),
                (12345.0, Rgba::rgb(40, 40, 40)),
            ],
            class_labels: BTreeMap::new(),
        };
        let rows = rl_exact.class_rows();
        assert_eq!(rows[2].class, ClassRef::Value("12000".into()));
        assert_eq!(rows[3].class, ClassRef::Value("12345".into()));
        assert_ne!(rows[0].class, rows[1].class);
        rl_exact.set_class_style(&rows[0].class, Some(Rgba::rgb(1, 2, 3)), Some("Small A")).unwrap();
        rl_exact.set_class_style(&rows[1].class, Some(Rgba::rgb(4, 5, 6)), Some("Small B")).unwrap();
        rl_exact.set_class_style(&rows[2].class, Some(Rgba::rgb(7, 8, 9)), Some("Basin 12000")).unwrap();
        rl_exact.set_class_style(&rows[3].class, Some(Rgba::rgb(10, 11, 12)), Some("Basin 12345")).unwrap();
        assert_eq!(rl_exact.style.renderer.class_label_for_value(f64::from(1.234f32)), Some("Small A"));
        assert_eq!(rl_exact.style.renderer.class_label_for_value(f64::from(1.2349f32)), Some("Small B"));
        assert_eq!(rl_exact.style.renderer.class_label_for_value(12000.0), Some("Basin 12000"));
        assert_eq!(rl_exact.style.renderer.class_label_for_value(12345.0), Some("Basin 12345"));
        let col_exact = Colorizer::new(&rl_exact.style, rl_exact.preview_ok("checking resident pixels").unwrap(), None);
        assert_eq!(col_exact.color(&[12000.0], None), Some([7, 8, 9, 255]));
        assert_eq!(col_exact.color(&[12345.0], None), Some([10, 11, 12, 255]));

        // Colormap: override colour and label including high palette indices (>= 10_000).
        let mut pal = vec![[0, 0, 0, 0]; 12346];
        pal[1] = [10, 100, 10, 255];
        pal[12000] = [100, 100, 10, 255];
        pal[12345] = [200, 50, 50, 255];
        let r_pal =
            Raster::new("lc", 3, 1, vec![vec![1.0, 12000.0, 12345.0]], gt, Crs::LonLat, None, ColorHint::Palette(pal), "UInt16").unwrap();
        let mut rl_pal = RasterLayer::from_path(r_pal, "lc.tif");
        rl_pal.style.renderer = RasterRenderer::colormap();
        // Unedited Colormap serializes as bare "Colormap" and reads back cleanly.
        assert_eq!(serde_json::to_string(&rl_pal.style.renderer).unwrap(), r#""Colormap""#);
        assert_eq!(serde_json::from_str::<RasterRenderer>(r#""Colormap""#).unwrap(), RasterRenderer::colormap());

        let pal_rows = rl_pal.class_rows();
        assert_eq!(pal_rows[1].class, ClassRef::Value("12000".into()));
        assert_eq!(pal_rows[2].class, ClassRef::Value("12345".into()));
        let (pc, pl) = rl_pal.set_class_style(&ClassRef::Value("12000".into()), Some(Rgba::rgb(0x11, 0x22, 0x33)), Some("Soil A")).unwrap();
        assert_eq!((pc, pl), (Rgba::rgb(0x11, 0x22, 0x33), "Soil A".to_string()));
        rl_pal.set_class_style(&ClassRef::Value("12345".into()), Some(Rgba::rgb(0x44, 0x55, 0x66)), Some("Soil B")).unwrap();
        let col_pal = Colorizer::new(&rl_pal.style, rl_pal.preview_ok("checking resident pixels").unwrap(), None);
        assert_eq!(col_pal.color(&[12000.0], None), Some([0x11, 0x22, 0x33, 255]));
        assert_eq!(col_pal.color(&[12345.0], None), Some([0x44, 0x55, 0x66, 255]));
        assert_eq!(rl_pal.legend()[1], RasterLegend::Class { color: Rgba::rgb(0x11, 0x22, 0x33), label: "Soil A".into() });
        assert_eq!(rl_pal.legend()[2], RasterLegend::Class { color: Rgba::rgb(0x44, 0x55, 0x66), label: "Soil B".into() });
        assert!(rl_pal.set_class_style(&ClassRef::Value("99999".into()), Some(Rgba::rgb(1, 2, 3)), None).is_err());

        // Edited Colormap round-trips through JSON.
        let edited_json = serde_json::to_string(&rl_pal.style).unwrap();
        assert!(edited_json.contains("class_labels") && edited_json.contains("class_colors"), "{edited_json}");
        let back: RasterStyle = serde_json::from_str(&edited_json).unwrap();
        assert_eq!(back, rl_pal.style);

        // Observed transparent Colormap entries remain editable in `class_rows()` while display
        // legends still omit transparent entries until overridden with an opaque colour.
        let trans_pal = vec![[0, 0, 0, 0], [10, 100, 10, 255]];
        let r_trans =
            Raster::new("trans", 2, 1, vec![vec![0.0, 1.0]], gt, Crs::LonLat, None, ColorHint::Palette(trans_pal), "UInt8").unwrap();
        let mut rl_trans = RasterLayer::from_path(r_trans, "trans.tif");
        rl_trans.style.renderer = RasterRenderer::colormap();
        let trans_rows = rl_trans.class_rows();
        assert_eq!(trans_rows.len(), 2);
        assert_eq!(trans_rows[0].class, ClassRef::Value("0".into()));
        assert_eq!(trans_rows[0].color, Rgba([0, 0, 0, 0]));
        assert_eq!(rl_trans.legend().len(), 1, "display legend still omits transparent class 0");
        rl_trans.set_class_style(&ClassRef::Value("0".into()), Some(Rgba::rgb(255, 0, 0)), Some("Background")).unwrap();
        assert_eq!(rl_trans.legend().len(), 2, "overriding class 0 to opaque shows it in legend");

        // Colormap with >256 distinct values (stats.categories == None): without a mask,
        // `class_rows_limited(MAX_UNIQUE_VALUES)` returns a bounded editable list of palette
        // entries plus the omitted count; once masked down to 1..=5, it returns only the 5
        // observed classes matching `legend_classes(false)`.
        let many_pal: Vec<[u8; 4]> = (0..300usize).map(|i| [(i % 256) as u8, 120, 200, 255]).collect();
        let many_vals: Vec<f32> = (0..300u16).map(f32::from).collect();
        let r_many = Raster::new("many", 300, 1, vec![many_vals], gt, Crs::LonLat, None, ColorHint::Palette(many_pal), "UInt16").unwrap();
        assert!(r_many.bands[0].stats.categories.is_none());
        let mut rl_many = RasterLayer::from_path(r_many, "many.tif");
        rl_many.style.renderer = RasterRenderer::colormap();
        let (unmasked_rows, unmasked_omitted) = rl_many.class_rows_limited(MAX_UNIQUE_VALUES);
        assert_eq!(unmasked_rows.len(), MAX_UNIQUE_VALUES);
        assert_eq!(unmasked_omitted, 300 - MAX_UNIQUE_VALUES);
        assert_eq!(unmasked_rows[0].class, ClassRef::Value("0".into()));
        assert_eq!(unmasked_rows[MAX_UNIQUE_VALUES - 1].class, ClassRef::Value((MAX_UNIQUE_VALUES - 1).to_string()));
        rl_many.set_class_style(&ClassRef::Value("0".into()), Some(Rgba::rgb(9, 8, 7)), Some("Zero")).unwrap();
        let (edited_rows, edited_omitted) = rl_many.class_rows_limited(MAX_UNIQUE_VALUES);
        assert_eq!(edited_omitted, 300 - MAX_UNIQUE_VALUES);
        assert_eq!(edited_rows[0].color, Rgba::rgb(9, 8, 7));
        assert_eq!(edited_rows[0].label, "Zero");
        rl_many.style.mask = RasterMask { min: Some(1.0), max: Some(5.0), inside: false, values: Vec::new() };
        let (masked_rows, masked_omitted) = rl_many.class_rows_limited(MAX_UNIQUE_VALUES);
        assert_eq!(masked_omitted, 0);
        assert_eq!(
            masked_rows.iter().map(|row| row.class.clone()).collect::<Vec<_>>(),
            (1..=5).map(|i| ClassRef::Value(i.to_string())).collect::<Vec<_>>()
        );
        assert_eq!(masked_rows.len(), rl_many.legend_classes(false).unwrap().len());

        // Classify: override colour and label by index; set_ramp clears colours but keeps labels.
        let r_dem = Raster::new("dem", 4, 1, vec![vec![0.0, 10.0, 20.0, 30.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let mut rl_dem = RasterLayer::from_path(r_dem, "dem.tif");
        rl_dem.style.renderer =
            classify(rl_dem.preview_ok("checking resident pixels").unwrap(), 0, 3, ClassMethod::EqualInterval, Ramp::Ember);
        let (cc, cl) = rl_dem.set_class_style(&ClassRef::Index(1), Some(Rgba::rgb(0xAA, 0xBB, 0xCC)), Some("Mid")).unwrap();
        assert_eq!((cc, cl), (Rgba::rgb(0xAA, 0xBB, 0xCC), "Mid".to_string()));
        let col_dem = Colorizer::new(&rl_dem.style, rl_dem.preview_ok("checking resident pixels").unwrap(), None);
        assert_eq!(col_dem.color(&[15.0], None), Some([0xAA, 0xBB, 0xCC, 255]));
        assert_eq!(rl_dem.legend()[1], RasterLegend::Class { color: Rgba::rgb(0xAA, 0xBB, 0xCC), label: "Mid".into() });
        rl_dem.style.set_ramp(Ramp::Forest);
        assert_eq!(rl_dem.style.renderer.classify_color(1), Some(Ramp::Forest.pick(1, 3)));
        assert_eq!(rl_dem.style.renderer.class_label_for_index(1), Some("Mid"), "a new colour scheme keeps labels");

        // Clean style serializes without class_labels or class_colors.
        let clean = RasterStyle::default_for(rl_dem.preview_ok("checking resident pixels").unwrap());
        let clean_json = serde_json::to_string(&clean).unwrap();
        assert!(!clean_json.contains("class_labels") && !clean_json.contains("class_colors"), "{clean_json}");
    }
    /// #5932: a scan saved both turned and fitted (a hand-edited project) is refused on open, not fitted on the turned picture.
    #[test]
    fn a_scan_both_turned_and_fitted_is_refused() {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let make = || {
            let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.1, pixel_height: -0.1 };
            let mut r = Raster::new("page", 4, 4, vec![vec![1.0; 16]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
            r.georeferenced = false;
            r
        };
        let placement = |turn, georef: Option<serde_json::Value>| {
            Some(super::ScanPlacement { bbox: [10.0, 50.0, 14.0, 52.0], turn, exif: None, georef: georef.map(Arc::new), scaled: false })
        };
        assert!(super::placed(make(), placement(Some(30.0), None)).is_ok(), "turned alone");
        let both = super::placed(make(), placement(Some(30.0), Some(serde_json::json!({"transform": "affine"}))));
        assert!(both.err().is_some_and(|e| e.to_string().contains("both turned and fitted")));
    }

    /// #5932: a turn of a whole round (a hand-edited project holding 0, 360 or -720) is no turn: the scan opens as laid, not
    /// resampled onto a new grid.
    #[test]
    fn a_stored_whole_round_is_no_turn() {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.1, pixel_height: -0.1 };
        for turn in [0.0, 360.0, -720.0] {
            let mut r = Raster::new("page", 4, 4, vec![vec![1.0; 16]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
            r.georeferenced = false;
            let placement =
                Some(super::ScanPlacement { bbox: [10.0, 50.0, 14.0, 52.0], turn: Some(turn), exif: None, georef: None, scaled: false });
            let opened = super::placed(r, placement).unwrap();
            assert_eq!(opened.turned_from(), None, "{turn}");
        }
    }

    /// #5932: a turn a project file holds is read as the angle it means: a whole round is no turn, so the scan isn't left
    /// half-turned (nothing to pick or mark on it), and an angle outside 0-360 is brought in.
    #[test]
    fn a_stored_turn_is_read_as_its_angle() {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.25, pixel_height: -0.25 };
        let r = Raster::new("page", 4, 4, vec![vec![1.0; 16]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let mut layer = RasterLayer::from_path(r, "page.tif");
        layer.placement = Some([0.0, 0.0, 1.0, 1.0]);
        let saved = serde_json::to_value(&layer).unwrap();
        let read = |turn: &str| -> Option<f64> {
            let mut value = saved.clone();
            value["turn"] = serde_json::from_str(turn).unwrap();
            serde_json::from_value::<RasterLayer>(value).unwrap().turn
        };
        for none in ["0", "360", "-720", "-1e-16", "null"] {
            assert_eq!(read(none), None, "{none}");
        }
        assert_eq!(read("400"), Some(40.0));
        assert_eq!(read("-90"), Some(270.0));
        assert!(read("1e300").is_none_or(|t| (0.0..360.0).contains(&t)), "finite and within a round");
    }
}
