//! Cloud-optimised GeoTIFFs by their web address, read in place: the file's header (its IFDs)
//! once, then only the tiles of the overview a map tile needs, by HTTP range requests. Each map
//! tile (`cog:{z}/{x}/{y}@<address>`) is drawn from them in Web Mercator, as a picture, so a COG is
//! a tile layer like a PMTiles archive: drawn as its tiles land, on the desktop and in the browser.
//!
//! A file's own look is what its PhotometricInterpretation says: RGB images in colour, palette
//! images by their colour table, grey (MinIsBlack) ones grey, their first band, but for three bands
//! (taken as red, green and blue), each with its alpha band. Other bands of an image with more are
//! for the user to pick. Grey and colour images are stretched between their 2nd and 98th
//! percentiles (from the coarsest overview); 8-bit colour images are shown as they are. An address
//! may end with a [`Look`] (`#bands=2,17,10&range=-0.3,0.3`): the bands shown as red, green and
//! blue (or one, grey) and their stretch. Bands stored apart (planar files, such as AlphaEarth's 64
//! embedding bands) are read a band at a time, only those shown. Files are hostile input: header
//! reads, tile counts and sizes are bounded (see [`rustgis_data::raster::cog`]).

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use rustgis_data::diagnostics::message_with_address;
use rustgis_data::raster::ColorHint;
use rustgis_data::raster::cog::{self, Layout, Level, Parse, Sparse};
use rustgis_data::raster::crs::Transformer;
use rustgis_geom::Coord;
use web_time::{Duration, Instant};

use crate::cache::{Done, MAX_BYTES, RANGE, caller_callback};

pub mod area;
pub mod raster;

/// The scheme of a map tile drawn from a COG.
pub const SCHEME: &str = "cog:";

/// The first read of a file: enough for a COG's IFDs, as GDAL writes them, in one request.
const HEAD: u64 = 64 << 10;
/// More of the header, when it's longer, is read in steps this large at first, doubling each
/// round ([`header_read`]).
const STEP: u64 = 256 << 10;
/// The most header reads before giving up.
const MAX_ROUNDS: usize = 12;
/// The last byte position a header read may start at: far past any real file, and far enough from
/// `u64::MAX` that a position plus a read's length never overflows.
const MAX_AT: u64 = u64::MAX >> 1;
/// The most COG tiles one map tile may need (past that, a coarser overview is read).
const MAX_PER_TILE: usize = 16;
/// The most strips of a GeoTIFF in strips one map tile takes (#2592): two a row of its pixels.
const MAX_STRIPS_PER_TILE: usize = 2 * SIZE as usize;
/// The most tiles of the coarsest overview read for the stretch.
const MAX_STATS_TILES: usize = 16;
/// Legacy sample ceiling used to limit remote overviews, strips and browser windows.
const BUDGET: usize = if cfg!(target_arch = "wasm32") { 24 << 20 } else { 64 << 20 };
/// A failed file is tried again after this long.
const RETRY: Duration = Duration::from_secs(60);
/// A map tile's side, in pixels.
const SIZE: u32 = 256;
/// Web Mercator's half extent.
const HALF: f64 = 20_037_508.342_789_244;

/// The template of a COG's map tiles (its address's [`Look`] kept).
pub fn template(url: &str) -> String {
    format!("{SCHEME}{{z}}/{{x}}/{{y}}@{url}")
}

/// The most looks' stretches a file keeps.
const MAX_LOOKS: usize = 64;
/// The most bands a [`Look`] names.
const MAX_LOOK_BANDS: usize = 3;
/// The highest band number a [`Look`] may name.
const MAX_BAND: usize = 65_535;

/// How a COG layer shows its bands, from the end of its address (`#bands=2,17,10&range=-0.3,0.3`,
/// bands counted from 1, `&dequantize=aef` for AlphaEarth's quantised embeddings, `&scaled=1` for
/// values in physical units).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look {
    /// The bands shown (0-based): three as red, green and blue, or one, grey; empty for the file's
    /// own (its colour bands, else its first).
    pub bands: Vec<usize>,
    /// The values shown from black to full colour, for every band; `None` for each band's 2nd to
    /// 98th percentile.
    pub range: Option<(f32, f32)>,
    /// Values are AlphaEarth's quantised embeddings, shown as `sign(v)·(v/127.5)²`.
    pub aef: bool,
    /// A data cube's file (`stac.addCube`): a tile layer that follows the time slider, kept one
    /// when its project opens again.
    pub cube: bool,
    /// Its values are drawn in physical units, each band's scale and offset applied (#3955); a
    /// look without it draws them as stored, as every tile layer did before, so its stretch and
    /// `range` are in the units its values are drawn in. Embeddings (`aef`) are dequantised from
    /// their stored values, and stay stored.
    pub scaled: bool,
}

impl Look {
    /// The address part this look adds (empty for the file's own look).
    pub fn suffix(&self) -> String {
        let mut parts = Vec::new();
        if !self.bands.is_empty() {
            parts.push(format!("bands={}", self.bands.iter().map(|b| b.saturating_add(1).to_string()).collect::<Vec<_>>().join(",")));
        }
        if let Some((lo, hi)) = self.range {
            parts.push(format!("range={lo},{hi}"));
        }
        if self.aef {
            parts.push("dequantize=aef".into());
        }
        if self.cube {
            parts.push("cube=1".into());
        }
        if self.scaled {
            parts.push("scaled=1".into());
        }
        if parts.is_empty() { String::new() } else { format!("#{}", parts.join("&")) }
    }

    /// The look an address part says (`bands=…&range=…&dequantize=aef`); `None` when it isn't one.
    fn parse(part: &str) -> Option<Look> {
        let mut look = Look::default();
        for kv in part.split('&') {
            let (k, v) = kv.split_once('=')?;
            match k {
                "bands" => {
                    let bands: Vec<usize> = v.split(',').map(|b| b.trim().parse::<usize>().ok()).collect::<Option<_>>()?;
                    if bands.len() > MAX_LOOK_BANDS || bands.iter().any(|b| *b == 0 || *b > MAX_BAND) {
                        return None;
                    }
                    look.bands = bands.into_iter().map(|b| b - 1).collect();
                }
                "range" => {
                    let (lo, hi) = v.split_once(',')?;
                    let (lo, hi) = (lo.trim().parse::<f32>().ok()?, hi.trim().parse::<f32>().ok()?);
                    if !(lo.is_finite() && hi.is_finite() && hi > lo) {
                        return None;
                    }
                    look.range = Some((lo, hi));
                }
                "dequantize" => look.aef = v == "aef",
                "cube" => look.cube = v == "1",
                "scaled" => look.scaled = v == "1",
                _ => return None,
            }
        }
        Some(look)
    }
}

/// A COG's address without its [`Look`], and the look (the file's own when it names none).
pub fn split(url: &str) -> (&str, Look) {
    match url.rsplit_once('#') {
        Some((file, part)) => match Look::parse(part) {
            Some(look) => (file, look),
            None => (url, Look::default()),
        },
        None => (url, Look::default()),
    }
}

/// A COG's address showing `look` (any look it had replaced).
pub fn with_look(url: &str, look: &Look) -> String {
    format!("{}{}", split(url).0, look.suffix())
}

/// A value as a look shows it.
fn shown_value(v: f32, aef: bool) -> f32 {
    if aef {
        let q = v / 127.5;
        q * q * v.signum()
    } else {
        v
    }
}

/// Whether a tile address is a COG's.
pub fn is_tile(url: &str) -> bool {
    url.starts_with(SCHEME)
}

/// A policy change retires a read without classifying the resource as failed.
pub(super) const REACH_CHANGED: &str = "the file's network reach changed while it was loading; retry the read";

/// All ranges decoded with one header share this identity, including in-flight responses.
/// An unavailable validator remains unchecked; a mismatch permanently retires this header.
#[derive(Default)]
struct RemoteRevision {
    first: OnceLock<crate::cache::Validators>,
    /// A GeoTIFF in a zip: where its octets lie in the archive ([`place_member`]), kept with its
    /// header for as long as the header is.
    member: OnceLock<Placed>,
    // Same-version headers share retirement, but retain their own reach and probe state.
    version: OnceLock<Arc<OnceLock<String>>>,
    validation: Mutex<Validation>,
}
const REMOTE_CHANGED: &str = "the remote GeoTIFF changed or was reopened while it was read; add the source again from its web address or saved S3 connection and run the query again";
/// A draw burst, Identify and export bands share a recent check. Every actual data response
/// still compares its validator, even inside this window.
const VALID_FOR: Duration = Duration::from_secs(5);
#[derive(Default)]
struct Validation {
    checked: Option<Instant>,
    next_probe: Option<Instant>,
    refusal: Option<String>,
    waiting: Option<Vec<ValidatedThen>>,
}
#[derive(Clone)]
enum Validated {
    Done(Result<(), String>),
    Retry,
}
type ValidatedThen = Box<dyn FnOnce(Result<Validated, String>) + Send>;
type InfoThen = Box<dyn FnOnce(Result<Arc<Info>, String>) + Send>;
const LOCAL_CHANGED: &str = "the file changed while it was read (the TIFF or its .aux.xml sidecar). Use Reload Data, then retry";

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug)]
pub(crate) struct LocalRevision {
    file: rustgis_data::raster::FileRevision,
    pam: rustgis_data::raster::pam::Snapshot,
}

#[cfg(not(target_arch = "wasm32"))]
impl LocalRevision {
    fn current(&self, path: &str) -> bool {
        let path = std::path::Path::new(path);
        self.file.check_file(path).is_ok() && self.pam.current(path)
    }

    fn matches(&self, other: &Self) -> bool {
        self.file == other.file && self.pam.matches(&other.pam)
    }
}

/// When a header is requested by a displayed layer, even a cache miss uses its admitted PAM.
#[derive(Clone, Default)]
struct HeaderSource {
    #[cfg(not(target_arch = "wasm32"))]
    local: Option<LocalRevision>,
    /// A GeoTIFF in a zip: where it was found in the archive ([`place_member`]).
    member: Option<Placed>,
}

impl HeaderSource {
    #[cfg(not(target_arch = "wasm32"))]
    fn displayed(url: &str, raster: &rustgis_data::raster::Raster) -> Result<Self, String> {
        let local = if is_local_file(url) {
            Some(LocalRevision { file: raster.original_file_revision()?.clone(), pam: raster.original_pam_snapshot()?.clone() })
        } else {
            None
        };
        Ok(Self { local, member: None })
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn check_unloaded(&self, url: &str) -> Result<(), String> {
        if let Some(revision) = &self.local {
            local_read_allowed(url, crate::cache::ceiling_for(url))?;
            if !revision.current(url) {
                return Err(LOCAL_CHANGED.into());
            }
        }
        Ok(())
    }

    fn check_info(&self, #[cfg(not(target_arch = "wasm32"))] info: &Info, #[cfg(target_arch = "wasm32")] _: &Info) -> Result<(), String> {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(source) = &self.local
            && !info.revision.get().is_some_and(|revision| source.matches(revision))
        {
            return Err(LOCAL_CHANGED.into());
        }
        Ok(())
    }
}

/// Whether a local TIFF read lost the file or sidecar revision it was admitted with.
pub fn local_revision_changed(error: &str) -> bool {
    error.ends_with(LOCAL_CHANGED)
}

fn revision_changed(error: &str) -> bool {
    error.ends_with(REMOTE_CHANGED) || error.ends_with(MEMBER_CHANGED) || local_revision_changed(error)
}

fn refused(error: &str) -> bool {
    matches!(crate::cache::http_status(error), Some(401 | 403))
}

impl Validation {
    fn fresh(&self) -> bool {
        self.checked.is_some_and(|at| at.elapsed() < VALID_FOR) || self.next_probe.is_some_and(|at| at > Instant::now())
    }
}

fn refused_load(url: &str, error: &str) -> bool {
    let prefix = message_with_address(url, "");
    let prefix = if rustgis_data::login_address::is_wrapper(url) { crate::logins::scrub_error(&prefix) } else { prefix };
    refused(error) || error.strip_prefix(&prefix).is_some_and(refused)
}

impl RemoteRevision {
    fn check(&self) -> Result<(), String> {
        match self.version.get().and_then(|v| v.get()) {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }
    fn retire(&self, error: &str) {
        let _ = self.version().set(error.to_string());
    }
    fn version(&self) -> &Arc<OnceLock<String>> {
        self.version.get_or_init(|| Arc::new(OnceLock::new()))
    }
    fn link_version(&self, previous: Option<&Self>) {
        self.version.get_or_init(|| previous.map_or_else(|| Arc::new(OnceLock::new()), |p| p.version().clone()));
    }
    fn shares_version(&self, other: &Self) -> bool {
        std::ptr::eq(self, other) || matches!((self.version.get(), other.version.get()), (Some(a), Some(b)) if Arc::ptr_eq(a, b))
    }
    fn observe(&self, got: crate::cache::Validators) -> Result<(), String> {
        let first = self.first.get_or_init(|| got.clone());
        let same = if first.etag.is_some() {
            first.etag == got.etag
        } else if first.last_modified.is_some() {
            first.last_modified == got.last_modified
        } else {
            true
        };
        if !same {
            self.retire(REMOTE_CHANGED);
        }
        self.check()?;
        self.validation.lock().unwrap_or_else(|e| e.into_inner()).checked = Some(Instant::now());
        Ok(())
    }
    /// Only a visible matching validator proves equivalence; otherwise retire conservatively.
    fn same_version(&self, other: &Self) -> bool {
        fn selected(v: &crate::cache::Validators) -> Option<(bool, &str)> {
            v.etag.as_deref().map(|v| (true, v)).or_else(|| v.last_modified.as_deref().map(|v| (false, v)))
        }
        self.check().is_ok()
            && other.check().is_ok()
            && self.first.get().and_then(selected).is_some_and(|v| other.first.get().and_then(selected) == Some(v))
    }
    fn available(&self) -> bool {
        self.first.get().is_some_and(|v| v.etag.is_some() || v.last_modified.is_some())
    }
}

fn next_header() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// A lightweight read version: retirement is shared with every header of that version.
#[derive(Clone)]
pub struct Version(Arc<OnceLock<String>>);
impl Version {
    /// Checks retirement without I/O, including after a pixel read has completed.
    pub fn check(&self) -> Result<(), String> {
        match self.0.get() {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }
}

/// What a COG holds, ready to draw from.
pub struct Info {
    id: u64,
    remote: Arc<RemoteRevision>,
    /// A descendant read never exceeds the ceiling under which its header was requested.
    reach: crate::address::Reach,
    pub layout: Layout,
    header: Sparse,
    transformer: Transformer,
    /// Longitude/latitude bounds: west, south, east, north.
    pub bounds: [f64; 4],
    /// Its Web Mercator bounds: min x, min y, max x, max y.
    merc: [f64; 4],
    pub min_zoom: u8,
    /// The zoom whose pixels are about the size of the full image's.
    pub max_zoom: u8,
    /// Each shown band's (low, high) values, mapped to 0 and 255, by the bands shown and whether
    /// they are dequantised (the file's own bands' set once the coarsest overview is read, before
    /// the file is ready; others' as a look first needs them).
    stretch: Mutex<HashMap<(Vec<usize>, bool), Vec<(f32, f32)>>>,
    /// The stretches being read, with who waits for each: read once, however many map tiles
    /// ask for it first.
    stretching: Mutex<HashMap<(Vec<usize>, bool), Vec<StretchThen>>>,
    /// Stretches whose read failed, and when: drawn with the type's full range meanwhile (not
    /// kept), read again after [`RETRY`].
    stretch_failed: Mutex<HashMap<(Vec<usize>, bool), Instant>>,
    /// The file's alpha band, shown with any look.
    alpha: Option<usize>,
    /// A GeoTIFF on this computer: the revision of the file its header was read from, taken
    /// before it was read. The header is kept only while the file is that revision, and what is
    /// read with it is checked against it.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) revision: OnceLock<LocalRevision>,
    /// An in-place layer refers to this local header by path, even when no draw holds its Arc.
    #[cfg(not(target_arch = "wasm32"))]
    kept_for_local_layer: std::sync::atomic::AtomicBool,
}

impl Info {
    fn uses_stored_tiles(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        return self.revision.get().is_some();
        #[cfg(target_arch = "wasm32")]
        false
    }

    /// Local tiles and strips keep the decoder's stored samples until they are copied.
    fn decode_chunk(&self, level: usize, index: u32, bytes: Vec<u8>) -> Result<cog::CachedTile, String> {
        if self.uses_stored_tiles() {
            cog::CachedTile::stored(&self.header, &self.layout, level, index, bytes)
        } else {
            cog::decode_tile_counted(&self.header, &self.layout, level, index, bytes).map(cog::CachedTile::from)
        }
        .map_err(|e| e.to_string())
    }

    /// Bytes of one decoded chunk retained by a cache entry or a joint read.
    fn estimated_decoded_tile_bytes(&self, level: &Level) -> usize {
        let cells = (level.tile_width as usize).saturating_mul(level.tile_height as usize);
        let bands = self.layout.chunk_bands();
        if self.uses_stored_tiles() {
            cog::CachedTile::estimated_bytes(cells.saturating_mul(bands).saturating_mul(level.native_sample_bytes))
        } else {
            // Float tiles can carry one bit per sample when a wide stored value rounded.
            cog::CachedTile::estimated_float_bytes(cells, bands, level.native_sample_bytes >= size_of::<f32>())
        }
    }

    /// Whether a refreshed header can retain the previous header's cached tiles.
    fn same_local_source(&self, #[cfg(not(target_arch = "wasm32"))] other: &Self, #[cfg(target_arch = "wasm32")] _: &Self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        match (self.revision.get(), other.revision.get()) {
            (Some(a), Some(b)) => a.matches(b),
            (None, None) => true,
            _ => false,
        }
        #[cfg(target_arch = "wasm32")]
        true
    }

    /// Verifies that a displayed native hold belongs to this header's metadata snapshot.
    /// Callers that draw use the already verified header and do no extra filesystem I/O here.
    pub fn check_displayed(
        &self,
        #[cfg(not(target_arch = "wasm32"))] raster: &rustgis_data::raster::Raster,
        #[cfg(target_arch = "wasm32")] _: &rustgis_data::raster::Raster,
    ) -> Result<(), String> {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(revision) = self.revision.get()
            && (!raster.matches_pam_snapshot(&revision.pam)
                || !raster.original_file_revision().is_ok_and(|original| original == &revision.file))
        {
            return Err(LOCAL_CHANGED.into());
        }
        Ok(())
    }

    /// Retains only the retirement token, without retaining the header's tile tables.
    pub fn version(&self) -> Version {
        Version(self.remote.version().clone())
    }

    /// The bands a look colours the map with (0-based): three as red, green and blue, or one,
    /// grey. Its own: an RGB image's colour bands, or a grey image's three bands (most remote
    /// sensing images are grey, whatever their bands: three are taken as red, green and blue);
    /// else the first band, the others for the user to pick.
    pub fn colour(&self, look: &Look) -> Vec<usize> {
        let n = self.layout.bands.max(1);
        // Bands the file has, as many as asked (one or three); otherwise the file's own look.
        let picked: Vec<usize> = look.bands.iter().copied().filter(|b| *b < n).collect();
        match picked.len() {
            1 | 3 if picked.len() == look.bands.len() => picked,
            _ if matches!(self.layout.color, ColorHint::Rgb { .. }) && n >= 3 => vec![0, 1, 2],
            _ if matches!(self.layout.color, ColorHint::Gray) && n == 3 => vec![0, 1, 2],
            _ => vec![0],
        }
    }

    /// The bands a look reads: its colour bands, then the file's alpha band, if it has one.
    pub fn shown(&self, look: &Look) -> Vec<usize> {
        self.shown_from(self.colour(look))
    }

    /// [`Info::shown`], from the look's colours already found.
    fn shown_from(&self, mut shown: Vec<usize>) -> Vec<usize> {
        if let Some(a) = self.alpha.filter(|a| !shown.contains(a)) {
            shown.push(a);
        }
        shown
    }

    /// The colours of a palette image's values, when its own look shows them.
    fn palette(&self, look: &Look) -> Option<&[[u8; 4]]> {
        self.layout.palette.as_deref().filter(|_| look.bands.is_empty() && look.range.is_none() && !look.aef)
    }

    /// The scale and offset each of `bands` (as [`Info::shown`] lists them) is drawn with in a
    /// look: a scaled look's ([`Look::scaled`]) from the header, as [`cog::layout_scalings`] gives
    /// them (none for a band without one, or whose values are indexes or beside an alpha band);
    /// none at all for a look drawn as stored, or of embeddings, which are dequantised from their
    /// stored values.
    pub fn scalings(&self, look: &Look, bands: &[usize]) -> Vec<Option<rustgis_data::raster::pam::Scaling>> {
        if !look.scaled || look.aef {
            return Vec::new();
        }
        let all = cog::layout_scalings(&self.layout);
        bands.iter().map(|b| all.get(*b).copied().flatten()).collect()
    }

    /// A stretch read from the stored values (`stored`, a pair a colour band), in the units a
    /// look draws them in: each pair put through its band's scale and offset, low below high (a
    /// negative scale turns them round). A `range` the look gives is in those units already.
    fn stretch_in_units(&self, look: &Look, stored: Vec<(f32, f32)>) -> Vec<(f32, f32)> {
        if look.range.is_some() {
            return stored;
        }
        let scalings = self.scalings(look, &self.colour(look));
        stored
            .into_iter()
            .enumerate()
            .map(|(j, (lo, hi))| match scalings.get(j).copied().flatten() {
                Some(s) => {
                    let (a, b) = (s.apply(lo, false).0, s.apply(hi, false).0);
                    // An end past `f32`'s range is held at it: the values within are still drawn.
                    (a.min(b).max(f32::MIN), a.max(b).min(f32::MAX))
                }
                None => (lo, hi),
            })
            .collect()
    }

    /// The bands' (low, high) values for a look, when known.
    fn stretch_for(&self, look: &Look) -> Option<Vec<(f32, f32)>> {
        let colour = self.colour(look);
        if let Some(r) = look.range {
            return Some(vec![r; colour.len()]);
        }
        self.stretch.lock().unwrap_or_else(|e| e.into_inner()).get(&(colour, look.aef)).cloned()
    }
}

enum State {
    Ready(Arc<Info>, crate::address::Reach),
    Loading(Vec<InfoThen>, crate::address::Reach, Option<Arc<Info>>),
    Failed(String, Instant, crate::address::Reach, Option<Arc<Info>>),
    /// A cancelled or retired load retries immediately without losing the preceding version.
    Retry(Arc<Info>),
}

fn infos() -> &'static Mutex<HashMap<String, State>> {
    static I: OnceLock<Mutex<HashMap<String, State>>> = OnceLock::new();
    I.get_or_init(Mutex::default)
}

type Bands = Arc<cog::CachedTile>;

/// Total decoded tile storage, independent of the number of samples or tiles.
fn tile_budget() -> usize {
    use rustgis_data::memory::{on_phone, planned};
    const FLOOR: usize = 96 << 20;
    if cfg!(target_arch = "wasm32") || on_phone() {
        return FLOOR;
    }
    // One plan so picking a level and keeping its tiles share the same limit,
    // with no free-memory probe per frame or tile.
    static LIMIT: OnceLock<usize> = OnceLock::new();
    *LIMIT.get_or_init(|| planned(FLOOR, 256 << 20, 1))
}

fn cache_entry_bytes(file: &str, decoded: usize) -> usize {
    // Two keys (the ready map and age index), their storage and the ready entry.
    decoded.saturating_add(256).saturating_add(file.len().saturating_mul(2))
}

enum TileState {
    /// Decoded: its bands, charged bytes, last use, reach and version identity.
    Ready(Bands, usize, u64, crate::address::Reach, u64),
    /// Being read: waiters, starting reach and the version identity it decodes with.
    Loading(Vec<Box<dyn FnOnce(Result<Bands, String>) + Send>>, crate::address::Reach, u64),
}

#[derive(Default)]
struct Tiles {
    map: HashMap<(String, usize, u32), TileState>,
    bytes: usize,
    /// Each local file's latest screen window, with the time it was last drawn.
    visible: HashMap<String, (Visible, u64)>,
    visible_bytes: usize,
    clock: u64,
    /// Ready tiles ordered by visibility first, then last use. Offscreen tiles come first.
    order: BTreeMap<(bool, u64), (String, usize, u32)>,
}

#[derive(PartialEq, Eq)]
struct Visible {
    header: u64,
    level: usize,
    chunks: std::collections::HashSet<u32>,
}

impl Visible {
    fn contains(&self, key: &(String, usize, u32), header: u64) -> bool {
        self.header == header && self.level == key.1 && self.chunks.contains(&key.2)
    }

    /// Bounds the window index even when a file stops drawing or its reads never land.
    fn index_bytes(&self, file: &str) -> usize {
        cache_entry_bytes(file, self.chunks.capacity().saturating_mul(2 * size_of::<u32>()))
    }
}

impl Tiles {
    /// A tile ready, marked as just used.
    fn used(&mut self, key: &(String, usize, u32), ceiling: crate::address::Reach, header: u64) -> Option<Bands> {
        self.clock += 1;
        let now = self.clock;
        let visible = self.is_visible(key, header);
        match self.map.get_mut(key) {
            Some(TileState::Ready(b, _, used, reach, from))
                if *from == header && reach.within(ceiling.narrow(crate::cache::ceiling_for(&key.0))) =>
            {
                self.order.remove(&(visible, *used));
                *used = now;
                self.order.insert((visible, now), key.clone());
                Some(b.clone())
            }
            _ => None,
        }
    }

    fn remove_ready(&mut self, key: &(String, usize, u32)) -> Option<TileState> {
        let old = self.map.remove(key);
        if let Some(TileState::Ready(_, bytes, used, _, header)) = &old {
            self.bytes = self.bytes.saturating_sub(*bytes);
            let visible = self.is_visible(key, *header);
            self.order.remove(&(visible, *used));
            if visible {
                self.visible_bytes = self.visible_bytes.saturating_sub(*bytes);
            }
        }
        old
    }

    fn is_visible(&self, key: &(String, usize, u32), header: u64) -> bool {
        self.visible.get(&key.0).is_some_and(|(view, _)| view.contains(key, header))
    }

    /// Moves only the ready tiles that entered or left this file's view. Their ages stay unchanged.
    fn show(&mut self, file: &str, next: Visible) {
        self.clock += 1;
        if let Some((current, drawn)) = self.visible.get_mut(file)
            && *current == next
        {
            *drawn = self.clock;
            return;
        }
        let previous = self.visible.remove(file).map(|(view, _)| view);
        if let Some(previous) = &previous {
            self.reorder(file, previous, Some(&next), false);
        }
        self.reorder(file, &next, previous.as_ref(), true);
        self.visible.insert(file.to_string(), (next, self.clock));

        // Metadata remains bounded by a fraction of the cache, independent of finished reads.
        // Use the same age order as the draws when dropping windows no longer needed.
        let mut bytes = self.visible.iter().map(|(file, (view, _))| view.index_bytes(file)).fold(0usize, usize::saturating_add);
        while bytes > tile_budget() / 16 {
            let Some(oldest) = self.visible.iter().min_by_key(|(_, (_, drawn))| *drawn).map(|(file, _)| file.clone()) else { break };
            if let Some((view, _)) = self.visible.remove(&oldest) {
                bytes = bytes.saturating_sub(view.index_bytes(&oldest));
                self.reorder(&oldest, &view, None, false);
            }
        }
    }

    fn reorder(&mut self, file: &str, view: &Visible, other: Option<&Visible>, visible: bool) {
        let overlap = other.filter(|o| o.header == view.header && o.level == view.level);
        let mut key = (file.to_string(), view.level, 0);
        for &chunk in &view.chunks {
            if overlap.is_some_and(|o| o.chunks.contains(&chunk)) {
                continue;
            }
            key.2 = chunk;
            if let Some(TileState::Ready(_, bytes, used, _, header)) = self.map.get(&key)
                && *header == view.header
                && let Some(key) = self.order.remove(&(!visible, *used))
            {
                self.order.insert((visible, *used), key);
                if visible {
                    self.visible_bytes += *bytes;
                } else {
                    self.visible_bytes = self.visible_bytes.saturating_sub(*bytes);
                }
            }
        }
    }

    /// Makes room for the tile by age, with the active window last to go.
    fn keep(&mut self, key: (String, usize, u32), bands: Bands, reach: crate::address::Reach, header: u64) -> Option<TileState> {
        self.keep_with_limit(key, bands, reach, header, tile_budget())
    }

    fn keep_with_limit(
        &mut self,
        key: (String, usize, u32),
        bands: Bands,
        reach: crate::address::Reach,
        header: u64,
        limit: usize,
    ) -> Option<TileState> {
        let before = self.remove_ready(&key);
        let bytes = cache_entry_bytes(&key.0, bands.bytes());
        if bytes > limit {
            return before;
        }
        let incoming_visible = self.is_visible(&key, header);
        while self.bytes > limit - bytes {
            // Each export window may use half the cache. When several screen windows
            // together exceed that half, release their oldest tiles under off-screen pressure.
            let reclaim_screen = !incoming_visible && self.visible_bytes > limit / 2;
            let oldest = if reclaim_screen {
                self.order.range((true, 0)..).next()
            } else {
                self.order.first_key_value().filter(|((visible, _), _)| incoming_visible || !visible)
            };
            let Some((&age, oldest)) = oldest else {
                return before;
            };
            let evict = oldest.clone();
            // Always consume the index entry. A stale age must neither stall eviction
            // nor evict a newer tile that now uses the same key.
            self.order.remove(&age);
            if matches!(self.map.get(&evict), Some(TileState::Ready(_, _, used, _, header))
                if *used == age.1 && self.is_visible(&evict, *header) == age.0)
            {
                self.remove_ready(&evict);
            }
        }
        self.clock += 1;
        self.bytes += bytes;
        if incoming_visible {
            self.visible_bytes += bytes;
        }
        self.order.insert((incoming_visible, self.clock), key.clone());
        self.map.insert(key, TileState::Ready(bands, bytes, self.clock, reach, header));
        before
    }
}

fn tiles() -> &'static Mutex<Tiles> {
    static T: OnceLock<Mutex<Tiles>> = OnceLock::new();
    T.get_or_init(Mutex::default)
}

/// Forgets every file and tile (those that failed too), so they are read again (with
/// [`crate::cache::clear`]).
pub(crate) fn forget() {
    infos().lock().unwrap_or_else(|e| e.into_inner()).retain(|_, s| matches!(s, State::Loading(..)));
    raster::forget_failed(None);
    let mut t = tiles().lock().unwrap_or_else(|e| e.into_inner());
    t.map.retain(|_, s| matches!(s, TileState::Loading(..)));
    t.order.clear();
    t.bytes = 0;
    t.visible.clear();
    t.visible_bytes = 0;
}

/// Forgets what was read of one file (its info and its tiles, those that failed too), but not a
/// read under way: a failed read is made again with whatever login now signs the file's address.
pub(crate) fn forget_file(url: &str) {
    let mut all = infos().lock().unwrap_or_else(|e| e.into_inner());
    if all.get(url).is_some_and(|s| !matches!(s, State::Loading(..))) {
        all.remove(url);
    }
    drop(all);
    raster::forget_failed(Some(url));
    forget_file_in(&mut tiles().lock().unwrap_or_else(|e| e.into_inner()), url);
}

/// [`forget_file`] for every file of `urls`, going through each cache once for them all.
pub(crate) fn forget_files(urls: &std::collections::HashSet<String>) {
    if urls.is_empty() {
        return;
    }
    let matches_url = |u: &str| urls.contains(u) || split_member(u).is_some_and(|(archive, _)| urls.contains(archive));
    infos().lock().unwrap_or_else(|e| e.into_inner()).retain(|u, s| !matches_url(u) || matches!(s, State::Loading(..)));
    raster::forget_failed_where(matches_url);
    forget_files_in(&mut tiles().lock().unwrap_or_else(|e| e.into_inner()), matches_url);
}

/// Forgets the cached header and tiles of a local GeoTIFF explicitly being reloaded.
pub fn forget_local_file(url: &str) {
    if is_local_file(url) {
        forget_file(url);
    }
}

/// Probes a local GeoTIFF, including strip layouts, with the usual shared header and file
/// revision checks. Only the header this probe actually saw may be discarded. A successful
/// decision retains it for layers that address it by path, even once the caller drops its Arc.
#[cfg(not(target_arch = "wasm32"))]
pub fn probe_local_open<E>(path: &str, decide: impl FnOnce(&Info) -> Result<(), E>) -> Result<Result<Arc<Info>, E>, String> {
    local_read_allowed(path, crate::cache::ceiling_for(path))?;
    let info = info_until_then(path, &std::sync::atomic::AtomicBool::new(false), true).inspect_err(|_| {
        // A file can be repaired or replaced before the next Add Data. Keep no failed
        // local probe on cooldown, and leave a ready or loading replacement alone.
        let mut headers = infos().lock().unwrap_or_else(|e| e.into_inner());
        if matches!(headers.get(path), Some(State::Failed(..))) {
            headers.remove(path);
        }
    })?;
    let decision = decide(&info);
    let mut headers = infos().lock().unwrap_or_else(|e| e.into_inner());
    match decision {
        Ok(()) => {
            info.kept_for_local_layer.store(true, Ordering::Relaxed);
            Ok(Ok(info))
        }
        Err(reason) => {
            if matches!(headers.get(path), Some(State::Ready(kept, _)) if Arc::ptr_eq(kept, &info))
                && !info.kept_for_local_layer.load(Ordering::Relaxed)
                && Arc::strong_count(&info) == 2
            {
                // The only references are this probe and the cache. Another reader may
                // still admit the file when it holds its own reference.
                headers.remove(path);
            }
            // Let a concurrent probe see that this reader has given up its reference.
            drop(info);
            Ok(Err(reason))
        }
    }
}

/// Forgets a file's tiles kept (not those loading) from `t`.
fn forget_file_in(t: &mut Tiles, url: &str) {
    forget_files_in(t, |u| u == url);
}

/// Forgets the tiles kept (not those loading) from `t` of every file `of` picks.
fn forget_files_in(t: &mut Tiles, of: impl Fn(&str) -> bool) {
    remove_ready_tiles(t, |(url, _, _), _| of(url));
    t.visible.retain(|file, _| !of(file));
}

fn remove_ready_tiles(t: &mut Tiles, of: impl Fn(&(String, usize, u32), u64) -> bool) {
    let mut freed = 0;
    let mut visible_freed = 0;
    let views = &t.visible;
    t.map.retain(|key, state| {
        if let TileState::Ready(_, bytes, at, _, header) = state
            && of(key, *header)
        {
            freed += *bytes;
            let visible = views.get(&key.0).is_some_and(|(view, _)| view.contains(key, *header));
            t.order.remove(&(visible, *at));
            if visible {
                visible_freed += *bytes;
            }
            false
        } else {
            true
        }
    });
    t.bytes = t.bytes.saturating_sub(freed);
    t.visible_bytes = t.visible_bytes.saturating_sub(visible_freed);
}

/// A file's info: `Ok(None)` while it is being read (asking for it starts the read).
pub fn info(url: &str) -> Result<Option<Arc<Info>>, String> {
    info_from(url, HeaderSource::default())
}

/// A drawable header bound to the metadata of the held raster, reusing it after a cache miss too.
pub fn info_for_display(
    url: &str,
    #[cfg(not(target_arch = "wasm32"))] raster: &rustgis_data::raster::Raster,
    #[cfg(target_arch = "wasm32")] _: &rustgis_data::raster::Raster,
) -> Result<Option<Arc<Info>>, String> {
    #[cfg(not(target_arch = "wasm32"))]
    let source = HeaderSource::displayed(split(url).0, raster)?;
    #[cfg(target_arch = "wasm32")]
    let source = HeaderSource::default();
    info_from(url, source)
}

fn info_from(url: &str, source: HeaderSource) -> Result<Option<Arc<Info>>, String> {
    crate::cache::check_still(&crate::cache::current_still())?;
    crate::logins::check(url).map_err(str::to_string)?;
    let (url, look) = split(url);
    // A local file written again since its header was read is read again (as with `with_info`).
    #[cfg(not(target_arch = "wasm32"))]
    forget_if_rewritten(url);
    {
        let i = infos().lock().unwrap_or_else(|e| e.into_inner());
        match i.get(url) {
            Some(State::Ready(info, reach)) if reach.within(crate::cache::ceiling_for(url)) => {
                let info = info.clone();
                drop(i);
                info.remote.check()?;
                source.check_info(&info)?;
                if info.remote.available() && !is_local_file(url) {
                    let validation = info.remote.validation.lock().unwrap_or_else(|e| e.into_inner());
                    let fresh = validation.fresh();
                    let waiting = validation.waiting.is_some();
                    drop(validation);
                    if !fresh && !waiting {
                        with_drawn_info(url, look.cube, Box::new(|_| crate::cache::notify()));
                    }
                }
                // The current snapshot stays drawable while its shared probe is pending. A
                // synchronous mismatch must still fail before handing its cached tiles back.
                info.remote.check()?;
                if let Some(error) = &info.remote.validation.lock().unwrap_or_else(|e| e.into_inner()).refusal {
                    return Err(error.clone());
                }
                return drawn(info, look.cube).map(Some);
            }
            Some(State::Loading(..)) => return Ok(None),
            Some(State::Failed(e, at, reach, _)) if *reach == crate::cache::ceiling_for(url) => {
                // Not read again until its wait is over: the map draws again then.
                let wait = crate::cache::retry_wait(e, RETRY);
                if at.elapsed() < wait {
                    crate::cache::notify_at(*at + wait);
                    return Err(e.clone());
                }
            }
            _ => {}
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    source.check_unloaded(url)?;
    with_info_from(url, crate::cache::ceiling_for(url), source, Box::new(|_| crate::cache::notify()));
    Ok(None)
}

/// A file's info if its header is already in, without asking for it (a layer the map doesn't
/// draw starts no read): what has landed, for what is said once it has. `None` while it is being
/// read, after a failed read, or where the address may not be read now (a login that ended).
pub fn info_landed(url: &str) -> Option<Arc<Info>> {
    crate::cache::check_still(&crate::cache::current_still()).ok()?;
    crate::logins::check(url).ok()?;
    let (url, look) = split(url);
    match infos().lock().unwrap_or_else(|e| e.into_inner()).get(url) {
        // Not one whose last probe was refused by the address policy: `info` gives that refusal.
        Some(State::Ready(info, reach))
            if reach.within(crate::cache::ceiling_for(url))
                && info.remote.validation.lock().unwrap_or_else(|e| e.into_inner()).refusal.is_none() =>
        {
            info.remote.check().ok().and_then(|()| drawn(info.clone(), look.cube).ok())
        }
        _ => None,
    }
}

/// Whether a file's header is being read now (asked for, not in yet), without asking for it.
pub fn info_loading(url: &str) -> bool {
    matches!(infos().lock().unwrap_or_else(|e| e.into_inner()).get(split(url).0), Some(State::Loading(..)))
}

/// How many headers have landed in this run: what looks for headers landed since it last looked
/// (the files a dated series showed before the slider moved on) looks again only when it changes.
static LANDED: AtomicU64 = AtomicU64::new(0);

/// The count of headers landed so far ([`LANDED`]).
pub fn landed_count() -> u64 {
    LANDED.load(Ordering::Relaxed)
}

/// Forgets what was read of a GeoTIFF on this computer whose header was read from another
/// revision of the file than it is now: a file written again while it is open is read again, not
/// drawn from its old header and tiles.
#[cfg(not(target_arch = "wasm32"))]
fn forget_if_rewritten(url: &str) {
    if !is_local_file(url) {
        return;
    }
    let kept = match infos().lock().unwrap_or_else(|e| e.into_inner()).get(url) {
        Some(State::Ready(info, _)) => info.clone(),
        _ => return,
    };
    if kept.revision.get().is_some_and(|revision| !revision.current(url)) {
        retire_local(url, &kept);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn retire_local(url: &str, info: &Info) {
    info.remote.retire(LOCAL_CHANGED);
    crate::cache::retire_cog(url, || {
        let mut all = infos().lock().unwrap_or_else(|e| e.into_inner());
        if matches!(all.get(url), Some(State::Ready(kept, _)) if kept.id == info.id) {
            all.remove(url);
            true
        } else {
            false
        }
    });
    // Keep loading slots until they notify their waiters, and keep any replacement tiles.
    let mut tiles = tiles().lock().unwrap_or_else(|e| e.into_inner());
    remove_ready_tiles(&mut tiles, |(file, _, _), header| file == url && header == info.id);
    if tiles.visible.get(url).is_some_and(|(view, _)| view.header == info.id) {
        tiles.visible.remove(url);
    }
}

/// Shares parsed headers and loading waiters, retaining retry delays only for resource failures.
/// A file in strips is refused, as one the map draws from it read whole ([`drawn`]).
fn with_info(url: &str, then: Box<dyn FnOnce(Result<Arc<Info>, String>) + Send>) {
    with_drawn_info(url, false, then);
}

/// [`with_info`], a file in strips too when it is a data cube's (`cube`, [`drawn`]).
fn with_drawn_info(url: &str, cube: bool, then: Box<dyn FnOnce(Result<Arc<Info>, String>) + Send>) {
    with_any_info(url, Box::new(move |r| then(r.and_then(|info| drawn(info, cube)))));
}

/// [`with_info`], a file in strips too: for a window read from its strips ([`window_info_until`]).
fn with_any_info(url: &str, then: Box<dyn FnOnce(Result<Arc<Info>, String>) + Send>) {
    with_info_at(url, crate::cache::ceiling_for(url), then);
}

/// A file's header, for the map to draw it in place. A file in strips (#2592) is drawn in place
/// when it is a data cube's (`cube`: a scene a date, too large to download for each, such as the
/// Brazil Data Cube's), a map tile from the strips of its rows; any other is refused as before, so
/// the map draws it from the file read whole.
fn drawn(info: Arc<Info>, cube: bool) -> Result<Arc<Info>, String> {
    if info.layout.strips && !cube { Err(format!("{NOT_COG}: a GeoTIFF in strips is read whole")) } else { Ok(info) }
}

/// Retains a waiter's original ceiling when another reader's in-flight load must finish first.
fn with_info_at(url: &str, ceiling: crate::address::Reach, then: Box<dyn FnOnce(Result<Arc<Info>, String>) + Send>) {
    with_info_from(url, ceiling, HeaderSource::default(), then);
}

fn with_info_from(url: &str, ceiling: crate::address::Reach, source: HeaderSource, then: InfoThen) {
    let wanted = source.clone();
    let then: InfoThen = Box::new(move |result| then(result.and_then(|info| wanted.check_info(&info).map(|()| info))));
    let then = caller_callback(then);
    let started_reach = ceiling.narrow(crate::cache::ceiling_for(url));
    if let Err(e) = crate::cache::check_still(&crate::cache::current_still()) {
        then(Err(e));
        return;
    }
    if let Err(e) = crate::logins::check(url) {
        then(Err(e.to_string()));
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    forget_if_rewritten(url);
    enum Next {
        Ready(Arc<Info>, InfoThen),
        Failed(String, Instant, InfoThen),
        Waiting,
        Load,
    }
    let next = crate::cache::change_cog_header(url, || {
        let mut i = infos().lock().unwrap_or_else(|e| e.into_inner());
        let next = match i.get_mut(url) {
            Some(State::Ready(info, reach)) if reach.within(started_reach.narrow(crate::cache::ceiling_for(url))) => {
                return (Next::Ready(info.clone(), then), false);
            }
            Some(State::Loading(waiting, reach, _)) => {
                // A read held to no time limit that joins a load given up at a summary's limit
                // (#3883) reads the header again under its own authority, as the limit isn't its own.
                let unlimited = crate::cache::read_time_limit(&crate::cache::current_still()).is_none();
                if *reach == started_reach && unlimited {
                    let url = url.to_string();
                    let source = source.clone();
                    // Only the read again runs in its own request context; another answer is
                    // given as to any waiter, in the loader's.
                    let own = crate::cache::current_still();
                    waiting.push(Box::new(move |r| match r {
                        Err(e) if crate::cache::is_past_read_limit(&e) => {
                            rustgis_data::source::remote::with_captured_still(own, || with_info_from(&url, started_reach, source, then))
                        }
                        r => then(r),
                    }));
                } else if *reach == started_reach {
                    waiting.push(then);
                } else {
                    let url = url.to_string();
                    let source = source.clone();
                    waiting.push(crate::cache::caller_retry(Box::new(move |_| with_info_from(&url, started_reach, source, then))));
                }
                return (Next::Waiting, false);
            }
            Some(State::Failed(e, at, reach, _)) if *reach == started_reach && at.elapsed() < crate::cache::retry_wait(e, RETRY) => {
                Next::Failed(e.clone(), *at + crate::cache::retry_wait(e, RETRY), then)
            }
            _ => {
                let previous = match i.remove(url) {
                    Some(State::Ready(info, _)) => Some(info),
                    Some(State::Failed(_, _, _, previous)) => previous,
                    Some(State::Retry(previous)) => Some(previous),
                    _ => None,
                };
                i.insert(url.to_string(), State::Loading(vec![then], started_reach, previous));
                return (Next::Load, false);
            }
        };
        (next, false)
    });
    match next {
        Next::Ready(info, then) => {
            revalidate(url, started_reach.narrow(info.reach), info, then);
            return;
        }
        Next::Failed(error, at, then) => {
            crate::cache::notify_at(at);
            then(Err(error));
            return;
        }
        Next::Waiting => return,
        Next::Load => {}
    }
    let key = url.to_string();
    let asked_at = crate::mbtiles::epoch();
    load(
        url.to_string(),
        started_reach,
        source,
        Box::new(move |r| {
            let r = crate::cache::check_still(&crate::cache::current_still()).and(r);
            let r = crate::logins::check(&key)
                .map_err(str::to_string)
                .and(r)
                .map_err(|e| if rustgis_data::login_address::is_wrapper(&key) { crate::logins::scrub_error(&e) } else { e });
            let mut r = r;
            let mut transient =
                r.as_ref().err().is_some_and(|e| revision_changed(e) || !crate::cache::keep_failure(e, &crate::cache::current_still()));
            let (waiting, r, transient) = crate::cache::change_cog_header(&key, || {
                let mut i = infos().lock().unwrap_or_else(|e| e.into_inner());
                if !started_reach.within(crate::cache::ceiling_for(&key)) {
                    r = Err(REACH_CHANGED.into());
                    transient = true;
                }
                // Read with a login that has ended since. Checked under the lock: the sign-out
                // is recorded before its clear takes it.
                if crate::cache::signed_out_since(asked_at) {
                    r = Err(crate::cache::DROPPED.into());
                    transient = true;
                }
                // Delay retirement until the replacement's validator is known. A reach-only
                // load with the same version keeps rendered entries and pending completions.
                // Without a validator, existing readers remain unchecked rather than retired.
                let previous = match i.get(&key) {
                    Some(State::Loading(_, _, previous)) => previous.clone(),
                    _ => None,
                };
                let changed = match (previous.as_ref(), &mut r) {
                    (Some(previous), Ok(info)) => {
                        let same = previous.remote.same_version(&info.remote) && previous.same_local_source(info);
                        info.remote.link_version(same.then_some(previous.remote.as_ref()));
                        if same {
                            info.id = previous.id;
                        } else if previous.remote.available() {
                            previous.remote.retire(REMOTE_CHANGED);
                        }
                        !same
                    }
                    (Some(previous), Err(error)) if revision_changed(error) || refused_load(&key, error) => {
                        previous.remote.retire(error);
                        true
                    }
                    (None, Ok(info)) => {
                        info.remote.link_version(None);
                        false
                    }
                    _ => false,
                };
                let r = r.map(Arc::new);
                let old = match &r {
                    Ok(info) => {
                        LANDED.fetch_add(1, Ordering::Relaxed);
                        i.insert(key.clone(), State::Ready(info.clone(), started_reach))
                    }
                    Err(_) if transient => match previous {
                        Some(previous) => i.insert(key.clone(), State::Retry(previous)),
                        None => i.remove(&key),
                    },
                    Err(e) => {
                        // Read again once its wait is over: the map draws again then (a 429
                        // or 503 says when).
                        i.insert(key.clone(), State::Failed(e.clone(), Instant::now(), started_reach, previous))
                    }
                };
                let waiting = match old {
                    Some(State::Loading(w, _, _)) => w,
                    _ => Vec::new(),
                };
                ((waiting, r, transient), changed)
            });
            if let Err(error) = &r
                && !transient
            {
                crate::cache::notify_at(Instant::now() + crate::cache::retry_wait(error, RETRY));
            }
            let mut waiting = waiting.into_iter();
            if let Some(last) = waiting.next_back() {
                for w in waiting {
                    w(r.clone());
                }
                // A local admission probe may discard an unused header. Transfer the
                // final reference instead of holding one across the last callback.
                last(r);
            }
            crate::cache::notify();
        }),
    );
}

/// Revalidation is shared per header, bounded by a short freshness window. A failed probe
/// cannot invalidate an otherwise usable cached snapshot; actual range reads still fail on
/// transport errors or version mismatch. Login, address-policy, reach and cancellation failures
/// never fall back.
fn revalidate(url: &str, ceiling: crate::address::Reach, info: Arc<Info>, then: InfoThen) {
    if let Err(error) = info.remote.check() {
        then(Err(error));
        return;
    }
    if !info.remote.available() || is_local_file(url) {
        then(Ok(info));
        return;
    }
    let mut validation = info.remote.validation.lock().unwrap_or_else(|e| e.into_inner());
    if validation.fresh() {
        let result = validation.refusal.clone().map_or(Ok(()), Err);
        drop(validation);
        then(result.map(|()| info));
        return;
    }
    let key = url.to_string();
    let header = info.clone();
    let waiter = crate::cache::caller_retry(Box::new(move |result| match result {
        Ok(Validated::Retry) => with_info_at(&key, ceiling, then),
        Ok(Validated::Done(result)) => then(result.map(|()| header)),
        Err(error) => then(Err(error)),
    }));
    if let Some(waiting) = &mut validation.waiting {
        waiting.push(waiter);
        return;
    }
    validation.waiting = Some(vec![waiter]);
    drop(validation);
    let key = url.to_string();
    read(
        url,
        0,
        1,
        ceiling,
        info.remote.clone(),
        Box::new(move |result| {
            let mut retry_at = None;
            let answer = if crate::cache::check_still(&crate::cache::current_still()).is_err() {
                Validated::Retry
            } else if let Err(error) = crate::logins::check(&key) {
                Validated::Done(Err(error.to_string()))
            } else if !ceiling.within(crate::cache::ceiling_for(&key)) {
                Validated::Done(Err(REACH_CHANGED.into()))
            } else if info.remote.check().is_err() {
                Validated::Done(info.remote.check())
            } else {
                let mut validation = info.remote.validation.lock().unwrap_or_else(|e| e.into_inner());
                match result {
                    Ok(_) => {
                        validation.next_probe = None;
                        validation.refusal = None;
                    }
                    Err(error) => {
                        // Retry-After bounds probes without pretending the failed request
                        // checked the snapshot. A policy refusal requires a successful retry.
                        let next = Instant::now() + crate::cache::retry_wait(&error, VALID_FOR);
                        validation.next_probe = Some(next);
                        retry_at = Some(next);
                        if crate::address::is_refusal(&error) {
                            validation.refusal = Some(error);
                        }
                    }
                }
                Validated::Done(validation.refusal.clone().map_or(Ok(()), Err))
            };
            if let Some(at) = retry_at {
                crate::cache::notify_at(at);
            }
            let waiting = info.remote.validation.lock().unwrap_or_else(|e| e.into_inner()).waiting.take().unwrap_or_default();
            for waiter in waiting {
                waiter(Ok(answer.clone()));
            }
        }),
    );
}

/// Marks the address of a GeoTIFF stored in a zip, `<archive>#rustgis-member=<name>` (Add Data's
/// `"layer"` with `"bbox"`): read by range from the archive's octets that hold it, once they are
/// found ([`place_member`], #5084).
pub const MEMBER: &str = "#rustgis-member=";

/// What a read of a member says when the archive changed since the member was found in it.
const MEMBER_CHANGED: &str = "the archive changed while the GeoTIFF in it was read: read it again";

/// The address of the GeoTIFF `name` stored in the zip at `archive` ([`MEMBER`]).
pub fn member_address(archive: &str, name: &str) -> String {
    format!("{archive}{MEMBER}{name}")
}

/// The archive and the member's name a [`member_address`] gives.
fn split_member(url: &str) -> Option<(&str, &str)> {
    url.split_once(MEMBER).filter(|(archive, name)| !archive.is_empty() && !name.is_empty())
}

/// Where a member's octets lie in its archive, and the answer they were found in.
#[derive(Clone)]
struct Placed {
    archive: String,
    at: u64,
    size: u64,
    validators: crate::cache::Validators,
}

/// What a read past a member's last octet says: the octets after it are another member's.
const PAST_MEMBER: &str = "past the end of the GeoTIFF in the archive";

/// Whether an answer is of the file the first one was: matches [`RemoteRevision::observe`]'s
/// validator rule (when the first answer had an ETag, a later answer must match it; otherwise
/// Last-Modified when present).
fn same_file(first: &crate::cache::Validators, now: &crate::cache::Validators) -> bool {
    if first.etag.is_some() {
        first.etag == now.etag
    } else if first.last_modified.is_some() {
        first.last_modified == now.last_modified
    } else {
        true
    }
}

/// Finds where the GeoTIFF a [`member_address`] names lies in its zip, by range: the archive's
/// last octets, its directory when they don't hold it, then the member's local header; its header
/// keeps the place ([`RemoteRevision`]). Only one
/// stored as it is can be read so ([`rustgis_data::zip_range::Directory::stored_geotiff`]): any
/// other is refused, saying why, before any of its octets is fetched.
fn place_member(url: String, ceiling: crate::address::Reach, done: Box<dyn FnOnce(Result<Placed, String>) + Send>) {
    use rustgis_data::zip_range::{self, AfterTail, Directory};
    let Some((archive, want)) = split_member(&url).map(|(a, w)| (a.to_string(), w.to_string())) else {
        return done(Err("not a GeoTIFF in a zip".into()));
    };
    let asked = zip_range::TAIL;
    let tail = format!("{archive}{}{asked}", crate::cache::TAIL);
    crate::cache::fetch_counted_fetched(
        tail,
        ceiling,
        Box::new(move |r| {
            let tail = match r {
                Ok(f) => f,
                // Without ranges no window of a member can be read: the archive isn't downloaded.
                Err(e) if e.ends_with(crate::cache::NO_RANGES) => return done(Err(format!("{e}: {WHOLE_MEMBER}"))),
                Err(e) => return done(Err(e)),
            };
            let first = tail.validators;
            let same = first.clone();
            let get_archive = archive.clone();
            // The member's local header, which says where its octets start.
            let found = move |directory: Directory, done: Box<dyn FnOnce(Result<Placed, String>) + Send>| {
                let stored = match directory.stored_geotiff(&want) {
                    Ok(stored) => stored,
                    Err(e) => return done(Err(e)),
                };
                let Some((first_byte, last)) = stored.header_range() else {
                    return done(Err("a damaged local header".into()));
                };
                crate::cache::fetch_counted_fetched(
                    format!("{archive}{RANGE}{first_byte}-{last}"),
                    ceiling,
                    Box::new(move |r| {
                        let start = r
                            .and_then(|f| if same_file(&first, &f.validators) { Ok(f.bytes) } else { Err(MEMBER_CHANGED.to_string()) })
                            .and_then(|header| stored.data_start(&header).map_err(String::from));
                        done(start.map(|at| Placed { archive, at, size: stored.size, validators: first }));
                    }),
                );
            };
            // A whole archive came: read as if just that much was asked for.
            let after = match zip_range::after_tail(&tail.bytes, asked) {
                AfterTail::Whole => zip_range::after_tail(&tail.bytes, tail.bytes.len() as u64),
                after => after,
            };
            drop(tail.bytes);
            match after {
                AfterTail::Directory(directory) => found(directory, done),
                AfterTail::Fetch { first: at, last, entries } if last.checked_sub(at).is_some_and(|span| span < MAX_BYTES as u64) => {
                    crate::cache::fetch_counted_fetched(
                        format!("{get_archive}{RANGE}{at}-{last}"),
                        ceiling,
                        Box::new(move |r| {
                            let directory = r
                                .and_then(|f| if same_file(&same, &f.validators) { Ok(f.bytes) } else { Err(MEMBER_CHANGED.to_string()) })
                                .and_then(|bytes| Directory::parse(bytes, at, entries).map_err(String::from));
                            match directory {
                                Ok(directory) => found(directory, done),
                                Err(e) => done(Err(e)),
                            }
                        }),
                    );
                }
                AfterTail::Fetch { .. } => done(Err(format!("its directory is too large to read by range: {WHOLE_MEMBER}"))),
                AfterTail::Unsupported(why) => done(Err(format!("the archive can't be read by range ({why}): {WHOLE_MEMBER}"))),
                AfterTail::Whole => done(Err(format!("the archive can't be read by range (no end record): {WHOLE_MEMBER}"))),
            }
        }),
    );
}

/// What a window of a member that can't be read by range is told to do instead.
const WHOLE_MEMBER: &str = "leave out \"bbox\" to read the whole member";

/// Reads `len` bytes at `at` of the file at `url`: by range from its web address, or from the
/// file on this computer that a local path names ([`is_local_file`]).
fn read(url: &str, at: u64, len: u64, ceiling: crate::address::Reach, remote: Arc<RemoteRevision>, done: Done) {
    if let Err(e) = remote.check() {
        done(Err(e));
        return;
    }
    if len == 0 {
        done(Ok(Vec::new()));
        return;
    }
    // A GeoTIFF stored in a zip: its octets are read from the archive's that hold them, never past
    // its last ([`place_member`]).
    let (source, at, len, archive) = match remote.member.get() {
        Some(p) => {
            let Some(left) = p.size.checked_sub(at).filter(|&left| left > 0) else {
                done(Err(PAST_MEMBER.into()));
                return;
            };
            (p.archive.clone(), p.at + at, len.min(left), Some(p.archive.clone()))
        }
        None if split_member(url).is_some() => {
            done(Err("the GeoTIFF wasn't found in the archive: add it again".into()));
            return;
        }
        None => (url.to_string(), at, len, None),
    };
    if len > MAX_BYTES as u64 {
        done(Err(format!("{len} bytes is too large to read from a GeoTIFF")));
        return;
    }
    let Some(end) = at.checked_add(len).and_then(|e| e.checked_sub(1)) else {
        done(Err("byte range overflows GeoTIFF offset".into()));
        return;
    };
    if is_local_file(&source) {
        if let Err(e) = local_read_allowed(url, ceiling) {
            done(Err(e));
            return;
        }
        // Read on the fetch workers, as a web address's ranges are, never on the frame; its byte
        // ranges aren't kept in the byte cache, as the file is at hand (its decoded tiles are, as
        // a web address's).
        crate::cache::fetch_local(format!("{source}{RANGE}{at}-{end}"), done);
        return;
    }
    let file = url.to_string();
    crate::cache::fetch_counted_fetched(
        format!("{source}{RANGE}{at}-{end}"),
        ceiling,
        Box::new(move |r| {
            let unchanged = remote.check().is_ok();
            let r = r.and_then(|f| remote.observe(f.validators).map(|()| f.bytes));
            if let Err(error) = &r
                && refused(error)
            {
                remote.retire(error);
            }
            if remote.check().is_err() {
                // Retire every header linked to this version, never a newer version.
                crate::cache::retire_cog(&file, || {
                    let mut all = infos().lock().unwrap_or_else(|e| e.into_inner());
                    if matches!(all.get(&file), Some(State::Ready(i, _)) if i.remote.shares_version(&remote)) {
                        all.remove(&file);
                        true
                    } else {
                        // A replacement header may still be loading. Keep that load, but exclude
                        // this old version's rendered completions as soon as its change is known.
                        let retired = match all.get(&file) {
                            Some(State::Loading(_, _, Some(i)) | State::Failed(_, _, _, Some(i)) | State::Retry(i)) => Some(i),
                            _ => None,
                        };
                        retired.is_some_and(|i| i.remote.shares_version(&remote))
                    }
                });
                // A GeoTIFF in a zip: what was kept of the archive goes too, once, when its change
                // is found, so the member is found again in the archive as it is now.
                if unchanged && let Some(archive) = &archive {
                    crate::cache::retire_cog(archive, || true);
                }
            }
            done(r);
        }),
    );
}

/// Whether `url` names a GeoTIFF on this computer, by its full path: the desktop reads a large
/// local tiled GeoTIFF in place, as it reads a web address's (#2761).
pub fn is_local_file(url: &str) -> bool {
    // A plain path, as a layer's file is given: a `file:` address isn't read in place.
    !url.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("file:"))
        && crate::pmtiles::is_local(url)
        && crate::pmtiles::check_local_path(url, "a GeoTIFF read in place", &["tif", "tiff"]).is_ok()
}

/// Whether a local GeoTIFF may be read in place: a full path to a `.tif` or `.tiff` file, asked
/// for where this computer may be reached (never by a document limited to public addresses), and
/// not in the browser, which has no files to read by path.
fn local_read_allowed(url: &str, ceiling: crate::address::Reach) -> Result<(), String> {
    if cfg!(target_arch = "wasm32") {
        return Err(message_with_address(url, "the web app reads GeoTIFFs in place from web addresses only"));
    }
    if ceiling != crate::address::Reach::Local {
        return Err(message_with_address(url, "a file on this computer can't be read from here"));
    }
    crate::pmtiles::check_local_path(url, "a GeoTIFF read in place", &["tif", "tiff"])
}

/// Reads a file's header (then its stretch): the start, then whatever more the IFDs need.
///
/// A file an API makes on request (an address not named `.tif`, such as Vantor's
/// `…/geotiff?…`) is asked for its headers first: one that says how long its TIFF header is
/// (`X-TIFF-Header-Length`) has it read in one request. One that says it is JSON, text or a page
/// and doesn't say it answers ranges isn't read as a GeoTIFF at all (a server ignoring the range
/// would send its whole answer); a GeoTIFF mislabelled so on a server that answers ranges is still
/// read. Without an answer, the first [`HEAD`] bytes are read as for any other file.
fn load(url: String, ceiling: crate::address::Reach, source: HeaderSource, done: Box<dyn FnOnce(Result<Info, String>) + Send>) {
    // A file on this computer: its header read from the file, as any other part of it is.
    if is_local_file(&url) {
        if let Err(e) = local_read_allowed(&url, ceiling) {
            done(Err(e));
            return;
        }
        return read_header(url, HEAD, ceiling, source, done);
    }
    let reach_target = split_member(&url).map_or(url.as_str(), |(archive, _)| archive);
    let ceiling = ceiling.narrow(crate::cache::ceiling_for(reach_target));
    if let Err(e) = crate::address::check_reach(reach_target, ceiling) {
        done(Err(e));
        return;
    }
    // A GeoTIFF stored in a zip: found in the archive first, then read as a file.
    if split_member(&url).is_some() {
        let u = url.clone();
        return place_member(
            url,
            ceiling,
            Box::new(move |r| match r {
                Ok(placed) => read_header(u, HEAD, ceiling, HeaderSource { member: Some(placed), ..source }, done),
                Err(e) => done(Err(e)),
            }),
        );
    }
    if named_tiff(&url) {
        return read_header(url, HEAD, ceiling, source, done);
    }
    let u = url.clone();
    crate::cache::head_with_ceiling(
        &url,
        ceiling,
        Box::new(move |h| {
            // A `HEAD` that failed is read anyway, as if nothing was known, but not one given up
            // at a summary's time limit: the limit is reached, and the read says so (#3883).
            let h = match h {
                Err(e) if crate::cache::is_past_read_limit(&e) => return done(Err(e)),
                h => h.unwrap_or_default(),
            };
            if h.content_type.as_deref().is_some_and(not_tiff_type) && !h.accepts_ranges && h.tiff_header_length.is_none() {
                return done(Err(message_with_address(&u, "not a GeoTIFF")));
            }
            read_header(u, header_length(h.tiff_header_length), ceiling, source, done);
        }),
    );
}

/// Whether an address is named as a TIFF (its path's extension).
fn named_tiff(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
    path.ends_with(".tif") || path.ends_with(".tiff")
}

/// Whether a `Content-Type` is plainly not a TIFF: JSON, text, a page or XML (a service's error,
/// a feature collection). Anything else, `application/octet-stream` included, is read to see.
fn not_tiff_type(content_type: &str) -> bool {
    let t = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    t.starts_with("text/") || t.ends_with("json") || t.ends_with("xml") || t.ends_with("+json")
}

/// The first read of a file whose server announced its TIFF header's length: that much (one
/// request), bounded as any header read; [`HEAD`] without an announcement.
fn header_length(announced: Option<u64>) -> u64 {
    announced.filter(|n| *n >= 8).map_or(HEAD, |n| n.min(cog::MAX_HEADER).min(MAX_BYTES as u64))
}

/// Reads a file's first `len` bytes, then whatever more the IFDs need.
fn read_header(
    url: String,
    len: u64,
    ceiling: crate::address::Reach,
    #[cfg(not(target_arch = "wasm32"))] source: HeaderSource,
    #[cfg(target_arch = "wasm32")] source: HeaderSource,
    done: Box<dyn FnOnce(Result<Info, String>) + Send>,
) {
    #[cfg(not(target_arch = "wasm32"))]
    let local = if is_local_file(&url) {
        match std::fs::metadata(&url).and_then(|metadata| rustgis_data::raster::FileRevision::capture(&metadata)) {
            Ok(revision) => {
                if source
                    .local
                    .as_ref()
                    .is_some_and(|expected| expected.file != revision || !expected.pam.current(std::path::Path::new(&url)))
                {
                    return done(Err(message_with_address(&url, LOCAL_CHANGED)));
                }
                Some(revision)
            }
            Err(error) => return done(Err(message_with_address(&url, &error.to_string()))),
        }
    } else {
        None
    };
    let u = url.clone();
    let remote = Arc::new(RemoteRevision::default());
    // A GeoTIFF in a zip: its place, and the archive's answer it was found in, which every later
    // one must match.
    if let Some(placed) = &source.member {
        let _ = remote.first.set(placed.validators.clone());
        let _ = remote.member.set(placed.clone());
    }
    let revision = remote.clone();
    read(
        &url,
        0,
        len,
        ceiling,
        revision,
        Box::new(move |r| match r {
            Ok(b) if cog::is_tiff(&b) => {
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(file) = local {
                    // Resolve and parse PAM on the first range worker, once for the entire load.
                    let pam = match source.local {
                        Some(revision) => revision.pam,
                        None => match rustgis_data::raster::pam::Snapshot::capture(std::path::Path::new(&u)) {
                            Ok(pam) => pam,
                            Err(error) => return done(Err(message_with_address(&u, &error))),
                        },
                    };
                    if let Err(error) = pam.revision() {
                        return done(Err(message_with_address(&u, error)));
                    }
                    let parsed = pam.parsed();
                    let revision = LocalRevision { file, pam };
                    let path = u.clone();
                    return step(
                        u,
                        Sparse::default().with(0, b),
                        0,
                        ceiling,
                        remote,
                        parsed,
                        Box::new(move |r| {
                            let result = if !revision.current(&path) {
                                Err(message_with_address(&path, LOCAL_CHANGED))
                            } else {
                                r.inspect(|info| {
                                    let _ = info.revision.set(revision);
                                })
                            };
                            done(result);
                        }),
                    );
                }
                let have = Sparse::default().with(0, b);
                let have = match remote.member.get() {
                    Some(placed) => have.with_len(placed.size),
                    None => have,
                };
                step(u, have, 0, ceiling, remote, None, done);
            }
            Ok(_) => done(Err(message_with_address(&u, "not a GeoTIFF"))),
            Err(e) => done(Err(message_with_address(&u, &e))),
        }),
    );
}

fn step(
    url: String,
    have: Sparse,
    rounds: usize,
    ceiling: crate::address::Reach,
    remote: Arc<RemoteRevision>,
    pam: Option<Arc<rustgis_data::raster::pam::Pam>>,
    done: Box<dyn FnOnce(Result<Info, String>) + Send>,
) {
    match cog::layout_with_shared_pam(&have, pam.as_ref()) {
        Ok(Parse::Done(layout)) => stats(url, have, *layout, ceiling, remote, done),
        Ok(Parse::NotTiled(why)) => done(Err(format!("{NOT_COG}: {why}"))),
        Ok(Parse::Need(a, b)) => {
            let Some(len) = header_read(&have, a, b, rounds) else {
                done(Err(message_with_address(&url, "the GeoTIFF's header is too large or too scattered to read in place")));
                return;
            };
            let u = url.clone();
            read(
                &url,
                a,
                len,
                ceiling,
                remote.clone(),
                Box::new(move |r| match r {
                    // Nothing more to read: the file ends at or before `a`. Read again knowing so, a
                    // tag that points past the end (an optional one, GDAL's metadata or a colour
                    // table) is left out and said, as the whole-file read does; one the image needs
                    // fails to decode. Once only: a file whose length is known isn't asked past it.
                    Ok(more) if more.is_empty() && !have.len_known() => step(u, have.with_len(a), rounds + 1, ceiling, remote, pam, done),
                    Ok(more) if more.is_empty() => done(Err(message_with_address(&u, "the GeoTIFF is cut short"))),
                    Ok(more) => step(u, have.with(a, more), rounds + 1, ceiling, remote, pam, done),
                    Err(e) => done(Err(message_with_address(&u, &e))),
                }),
            );
        }
        Err(e) => done(Err(message_with_address(&url, &e.to_string()))),
    }
}

/// How many bytes of the header to read next, from `a`, when the layout stopped for `a..b`
/// after `rounds` reads; `None` past [`MAX_ROUNDS`] or [`cog::MAX_HEADER`], or for a position no
/// range request can name ([`MAX_AT`]). Where `a` is doesn't matter: a part far from the rest (an
/// IFD written after the image data) is a part of its own, one read. The TIFF decoder
/// reads a tag's values 512 bytes at a time, so `a..b` is no longer than that even inside a long
/// array (a large image's tile index, 4 MB for MapBiomas's 346,092 tiles): the step doubles each
/// round, from [`STEP`] up to [`MAX_BYTES`], so such an index takes a few rounds, not one per
/// 256 KB. A read never takes what is held past [`cog::MAX_HEADER`], and stops where a part
/// already read starts, so no byte is held twice.
fn header_read(have: &Sparse, a: u64, b: u64, rounds: usize) -> Option<u64> {
    if rounds >= MAX_ROUNDS || have.held() >= cog::MAX_HEADER || a > MAX_AT {
        return None;
    }
    let room = cog::MAX_HEADER - have.held();
    // What the layout stopped for has to fit in what is left, or the read would be wasted.
    if b.saturating_sub(a) > room {
        return None;
    }
    // A part read after `a` (a round that went past it, or the tags at the header's end) isn't
    // read again.
    let gap = have.next_start(a).map_or(u64::MAX, |next| next - a);
    // `rounds` is below MAX_ROUNDS here, so the shift stays far from overflowing.
    Some(b.saturating_sub(a).max(STEP << rounds).min(MAX_BYTES as u64).min(room).min(gap))
}

/// What a file that isn't a cloud-optimised GeoTIFF says (it is read whole instead).
pub const NOT_COG: &str = "not a cloud-optimised GeoTIFF";

/// Reads the coarsest overview (a few tiles) for the stretch, then the file is ready.
fn stats(
    url: String,
    header: Sparse,
    layout: Layout,
    ceiling: crate::address::Reach,
    remote: Arc<RemoteRevision>,
    done: Box<dyn FnOnce(Result<Info, String>) + Send>,
) {
    let transformer = match layout.crs.transformer() {
        Ok(t) => t,
        Err(e) => {
            done(Err(message_with_address(&url, &e)));
            return;
        }
    };
    let Some(full) = layout.levels.first().cloned() else {
        done(Err(message_with_address(&url, "no image")));
        return;
    };
    // Bounds: the full image's edges, sampled (a projected square isn't square in degrees).
    let t = layout.transform;
    let (w, h) = (f64::from(full.width), f64::from(full.height));
    let mut lon = (f64::MAX, f64::MIN);
    let mut lat = (f64::MAX, f64::MIN);
    for i in 0..=8 {
        let f = f64::from(i) / 8.0;
        for (px, py) in [(f * w, 0.0), (f * w, h), (0.0, f * h), (w, f * h)] {
            let c = Coord::new(t.origin_x + px * t.pixel_width, t.origin_y + py * t.pixel_height);
            if let Some(ll) = transformer.to_lonlat(c) {
                lon = (lon.0.min(ll.x), lon.1.max(ll.x));
                lat = (lat.0.min(ll.y), lat.1.max(ll.y));
            }
        }
    }
    if lon.0 > lon.1 || lat.0 > lat.1 {
        done(Err(message_with_address(&url, "the GeoTIFF's corners aren't on the globe")));
        return;
    }
    let bounds = [lon.0.max(-180.0), lat.0.max(-85.05), lon.1.min(180.0), lat.1.min(85.05)];
    let merc = {
        let a = rustgis_geom::lonlat_to_merc(Coord::new(bounds[0], bounds[1]));
        let b = rustgis_geom::lonlat_to_merc(Coord::new(bounds[2], bounds[3]));
        [a.x, a.y, b.x, b.y]
    };
    // The zoom whose pixels match the full image's.
    let res = (merc[2] - merc[0]).abs() / w.max(1.0);
    let max_zoom = if res > 0.0 { (2.0 * HALF / f64::from(SIZE) / res).log2().ceil().clamp(0.0, 24.0) as u8 } else { 18 };
    let alpha = match layout.color {
        ColorHint::Rgb { alpha: true } if layout.bands >= 4 => Some(3),
        ColorHint::GrayAlpha if layout.bands >= 2 => Some(1),
        _ => None,
    };
    let rgb = match layout.color {
        ColorHint::Rgb { .. } => layout.bands >= 3,
        ColorHint::Gray => layout.bands == 3,
        _ => false,
    };
    let bytes = layout.data_type == "UInt8";
    let info = Info {
        id: next_header(),
        remote,
        reach: ceiling,
        layout,
        header,
        transformer,
        bounds,
        merc,
        min_zoom: 0,
        max_zoom,
        stretch: Mutex::new(HashMap::new()),
        stretching: Mutex::new(HashMap::new()),
        stretch_failed: Mutex::new(HashMap::new()),
        alpha,
        #[cfg(not(target_arch = "wasm32"))]
        revision: OnceLock::new(),
        #[cfg(not(target_arch = "wasm32"))]
        kept_for_local_layer: Default::default(),
    };
    // 8-bit colour images are shown as they are; others between the coarsest overview's
    // percentiles (a palette image's own look needs none: its table colours its values, see
    // `with_stretch`).
    let own = Look::default();
    if bytes && rgb {
        let colour = info.colour(&own);
        let n = colour.len();
        info.stretch.lock().unwrap_or_else(|e| e.into_inner()).insert((colour, false), vec![(0.0, 255.0); n]);
        done(Ok(info));
        return;
    }
    // Any other look's stretch is read when a tile first needs it (`with_stretch`): a header read
    // for a window or an in-place overview reads nothing more.
    done(Ok(info));
}

/// The image the stretch is read from: of those few enough tiles to read for it, the coarsest of
/// at least 256 × 256 pixels (GDAL writes overviews down to a pixel, too few to take percentiles
/// of), else the finest. A long strip's overviews are narrow: one 256 pixels wide is too many tiles
/// long, a narrower one plenty of pixels. None small enough: the coarsest (the type's range is
/// shown).
fn stats_level(levels: &[Level]) -> usize {
    let few = |l: &Level| (l.tiles() as usize) <= MAX_STATS_TILES;
    let pixels = |l: &Level| u64::from(l.width) * u64::from(l.height);
    levels
        .iter()
        .rposition(|l| few(l) && pixels(l) >= 256 * 256)
        .or_else(|| levels.iter().position(few))
        .unwrap_or(levels.len().saturating_sub(1))
}

/// The full range of a file's type of values, as a look shows them (floats have none: 0–255 is a
/// rough default for them).
fn type_range(layout: &Layout, aef: bool) -> (f32, f32) {
    let r = match layout.data_type {
        "Int8" => (-128.0, 127.0),
        "Int16" => (-32768.0, 32767.0),
        "UInt16" => (0.0, 65535.0),
        "Int32" => (-2_147_483_648.0, 2_147_483_647.0),
        "UInt32" => (0.0, 4_294_967_295.0),
        _ => (0.0, 255.0),
    };
    (shown_value(r.0, aef), shown_value(r.1, aef))
}

/// Keeps a look's stretch: a few looks a file (a script trying many is hostile input); past them,
/// the others are read again when asked for.
fn keep_stretch(info: &Info, key: (Vec<usize>, bool), s: Vec<(f32, f32)>) {
    let own = (info.colour(&Look::default()), false);
    let mut kept = info.stretch.lock().unwrap_or_else(|e| e.into_inner());
    // Past the cap one other look goes, never the file's own (an 8-bit colour image's is "as it
    // is", not read).
    if kept.len() >= MAX_LOOKS
        && let Some(k) = kept.keys().find(|k| **k != own).cloned()
    {
        kept.remove(&k);
    }
    kept.insert(key, s);
}

/// The (low, high) values of a band's 2nd and 98th percentiles.
fn percentiles(mut v: Vec<f32>) -> (f32, f32) {
    v.retain(|x| x.is_finite());
    if v.is_empty() {
        return (0.0, 1.0);
    }
    v.sort_by(f32::total_cmp);
    let at = |q: f64| v.get(((v.len() - 1) as f64 * q) as usize).copied().unwrap_or(0.0);
    let (lo, hi) = (at(0.02), at(0.98));
    if hi > lo { (lo, hi) } else { (lo, lo + 1.0) }
}

/// Calls `then` with a look's stretch: given, known, or read from the coarsest overview (a few
/// tiles of the bands shown) and kept.
type StretchThen = Box<dyn FnOnce(Result<Vec<(f32, f32)>, String>) + Send>;

/// Shares computed stretches; a retired read cannot leave fallback values or a retry delay.
fn with_stretch(info: Arc<Info>, file: String, look: Look, then: StretchThen) {
    let then = caller_callback(then);
    if let Err(e) = crate::cache::check_still(&crate::cache::current_still()) {
        then(Err(e));
        return;
    }
    if let Some(s) = info.stretch_for(&look) {
        then(Ok(s));
        return;
    }
    // A palette image's own look colours its values by its table (see `paint`): no stretch to
    // read, and none kept, which a look of its bands would take for its own.
    if info.palette(&look).is_some() {
        then(Ok(vec![(0.0, 255.0)]));
        return;
    }
    let colour = info.colour(&look);
    let coarsest = stats_level(&info.layout.levels);
    let n = info.layout.levels.get(coarsest).map(|l| l.tiles() as usize).unwrap_or(0);
    // A file in strips (a data cube's, #2592): strips spread down the image, each the image's
    // width, as many as a stretch reads tiles and half the tiles' budget holds (the bound a map
    // tile's strips keep, see `draw`); none when not even one fits.
    // A strip's values read, every band of it read when they are stored apart.
    let bands = if info.layout.planar { info.shown_from(colour.clone()).len().max(1) } else { info.layout.chunk_bands() };
    let per = info.layout.levels.get(coarsest).map_or(0, |l| l.tile_width as usize * l.tile_height as usize * bands);
    let take = if info.layout.strips { n.min(MAX_STATS_TILES).min(BUDGET / 2 / per.max(1)) } else { n.min(MAX_STATS_TILES) };
    let tiles: Vec<u32> =
        if info.layout.strips { (0..take).map(|k| (k * n / take.max(1)) as u32).collect() } else { (0..take as u32).collect() };
    // Too many tiles to read for it, or strips too large: the values' full range for the type.
    if take == 0 || (n > MAX_STATS_TILES && !info.layout.strips) {
        let s = vec![type_range(&info.layout, look.aef); colour.len()];
        keep_stretch(&info, (colour, look.aef), s.clone());
        then(Ok(s));
        return;
    }
    // Read once: later asks wait for the read under way.
    let key = (colour.clone(), look.aef);
    // A read that failed lately: the type's full range for now.
    if info.stretch_failed.lock().unwrap_or_else(|e| e.into_inner()).get(&key).is_some_and(|at| at.elapsed() < RETRY) {
        then(Ok(vec![type_range(&info.layout, look.aef); colour.len()]));
        return;
    }
    {
        let mut reading = info.stretching.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(waiting) = reading.get_mut(&key) {
            waiting.push(then);
            return;
        }
        reading.insert(key.clone(), vec![then]);
    }
    let i = info.clone();
    let shown_bands = colour.len();
    let key_aef = look.aef;
    let done = move |r: Result<Vec<(f32, f32)>, String>| {
        let r = crate::cache::check_still(&crate::cache::current_still()).and(r);
        let waiting = i.stretching.lock().unwrap_or_else(|e| e.into_inner()).remove(&key).unwrap_or_default();
        // A server error uses the type's full range until RETRY passes. Dropped or retired
        // reads propagate their refusal without leaving a shared stretch or retry delay.
        let s = match r {
            Ok(s) => {
                keep_stretch(&i, key, s.clone());
                Ok(s)
            }
            Err(e) if revision_changed(&e) || !crate::cache::keep_failure(&e, &crate::cache::current_still()) => Err(e),
            Err(_) => {
                let mut failed = i.stretch_failed.lock().unwrap_or_else(|e| e.into_inner());
                if failed.len() >= MAX_LOOKS {
                    failed.clear();
                }
                failed.insert(key, Instant::now());
                Ok(vec![type_range(&i.layout, key_aef); shown_bands])
            }
        };
        for w in waiting {
            w(s.clone());
        }
    };
    // The colour bands, and the alpha band where the file has one: a cell it hides is left out,
    // as the map leaves it unpainted (#1810), so a value a see-through cell holds (−3.4e38 in a
    // Float32 image) doesn't set the stretch.
    let read = info.shown_from(colour.clone());
    let alpha = info.alpha.and_then(|a| read.iter().rposition(|b| *b == a));
    let opaque = rustgis_data::raster::alpha_max(info.layout.data_type);
    let width = info.layout.levels.get(coarsest).map_or(1, |l| l.tile_width.max(1) as usize);
    fetch_bands(
        info,
        file,
        coarsest,
        tiles,
        read,
        None,
        Box::new(move |r| match r {
            Ok(picked) => {
                let s: Vec<(f32, f32)> = (0..colour.len())
                    .map(|j| {
                        // The alpha band shown as a colour isn't hidden by itself.
                        let alpha = alpha.filter(|a| *a != j);
                        if alpha.is_none() && !look.aef {
                            // Use the cache's contiguous row copy so the type is dispatched
                            // once per row and only the requested band is converted.
                            let mut values = Vec::new();
                            for tile in &picked {
                                let Some((tile, band)) = tile.get(j) else { continue };
                                let Some(cells) = tile.cells(*band) else { continue };
                                let start = values.len();
                                values.resize(start + cells, f32::NAN);
                                for (row, out) in values[start..].chunks_mut(width).enumerate() {
                                    tile.copy_values(*band, row * width, out);
                                }
                            }
                            return percentiles(values);
                        }
                        percentiles(
                            picked
                                .iter()
                                .filter_map(|t| {
                                    let (tile, band) = t.get(j)?;
                                    Some((tile, *band, tile.cells(*band)?, alpha.and_then(|a| t.get(a))))
                                })
                                .flat_map(|(tile, band, cells, hides)| {
                                    (0..cells)
                                        .filter(move |&i| {
                                            hides.is_none_or(|(al, b)| {
                                                al.value(*b, i).is_some_and(|a| !rustgis_data::raster::see_through(a, !a.is_nan(), opaque))
                                            })
                                        })
                                        .filter_map(move |i| tile.value(band, i).map(|x| shown_value(x, look.aef)))
                                })
                                .collect(),
                        )
                    })
                    .collect();
                done(Ok(s))
            }
            Err(e) => done(Err(e)),
        }),
    );
}

/// A level-zero pixel, requested bands in request order. Missing samples are `None`; precision lost
/// converting a stored sample to f32 is marked on that band. Unrepresentable samples are errors.
#[derive(Clone, Debug, PartialEq)]
pub struct Point {
    pub col: u32,
    pub row: u32,
    pub values: Vec<Option<f32>>,
    pub rounded: Vec<bool>,
    /// The scale and offset the header read for this point gives each band in `values`, in the
    /// same order ([`cog::layout_scalings`], the file's own or its sidecar's): `None` for a band
    /// without one. A
    /// reader putting the values in physical units uses these, so a file rewritten since its
    /// layer was read is scaled as it now says.
    pub scalings: Vec<Option<rustgis_data::raster::pam::Scaling>>,
    /// Whether the file stores whole numbers, which decides what scaling counts as rounded
    /// ([`rustgis_data::raster::pam::Scaling::apply`]).
    pub whole: bool,
}

/// Opens a point's source and reads it without blocking the caller, including in the browser.
pub fn point_from_file(file: String, lonlat: Coord, then: Box<dyn FnOnce(Result<Option<Point>, String>) + Send>) {
    let path = split(&file).0.to_string();
    ask_again_if_dropped(&path);
    with_any_info(
        &path,
        Box::new(move |answer| match answer {
            Ok(info) => read_point(info, file, lonlat, then),
            Err(error) => then(Err(error)),
        }),
    );
}

/// Reads one point asynchronously, on desktop or in the browser. It fetches each required
/// chunk once, including files whose band planes are stored separately. The callback receives
/// `None` only outside the full-resolution grid; an in-grid no-data pixel still has a Point.
pub fn read_point(info: Arc<Info>, file: String, lonlat: Coord, then: Box<dyn FnOnce(Result<Option<Point>, String>) + Send>) {
    let Some(world) = info.transformer.from_lonlat(lonlat) else {
        then(Err("the point cannot be transformed to the image coordinate system".into()));
        return;
    };
    let bands = (0..info.layout.bands.max(1)).collect();
    read_world_bands(info, file, world, bands, then);
}

/// Reads a single band at coordinates already in the file's CRS. Callers use a direct
/// operation from their layer's CRS rather than introducing a longitude/latitude round trip.
/// Only the requested band decides whether precision loss makes the sample unusable.
pub fn read_band_world(
    info: Arc<Info>,
    file: String,
    world: Coord,
    band: usize,
    then: Box<dyn FnOnce(Result<Option<Point>, String>) + Send>,
) {
    if band >= info.layout.bands.max(1) {
        then(Err("no such image band".into()));
        return;
    }
    read_world_bands(info, file, world, vec![band], then);
}

fn read_world_bands(
    info: Arc<Info>,
    file: String,
    world: Coord,
    bands: Vec<usize>,
    then: Box<dyn FnOnce(Result<Option<Point>, String>) + Send>,
) {
    let Some(level) = info.layout.levels.first() else {
        then(Err("no full-resolution grid".into()));
        return;
    };
    if !world.x.is_finite() || !world.y.is_finite() {
        then(Err("the image coordinates must be finite".into()));
        return;
    }
    let (mut col, row) = info.layout.transform.to_pixel(world);
    if info.transformer.is_geographic() && !(0.0..f64::from(level.width)).contains(&col) {
        let turn = 360.0 / info.layout.transform.pixel_width.abs();
        let wrapped = col.rem_euclid(turn);
        if wrapped < f64::from(level.width) {
            col = wrapped;
        }
    }
    let (col, row) = (col.floor(), row.floor());
    if !(col >= 0.0 && row >= 0.0 && col < f64::from(level.width) && row < f64::from(level.height)) {
        then(Ok(None));
        return;
    }
    let (col, row) = (col as u32, row as u32);
    let (tw, th) = (level.tile_width.max(1), level.tile_height.max(1));
    let decoded_bands = if info.layout.planar { bands.len() } else { info.layout.chunk_bands() };
    let samples = u64::from(tw).saturating_mul(u64::from(th)).saturating_mul(decoded_bands as u64);
    let limit = rustgis_data::memory::planned(4 << 20, 64 << 20, 8) as u64;
    if samples > limit {
        then(Err(format!(
            "the point needs {samples} decoded tile samples; this memory budget allows {limit}; use a file with smaller tiles"
        )));
        return;
    }
    let Some(tile) = (row / th).checked_mul(level.across()).and_then(|t| t.checked_add(col / tw)) else {
        then(Err("the point's tile index is too large".into()));
        return;
    };
    let index = (row % th) as usize * tw as usize + (col % tw) as usize;
    let nodata = info.layout.nodata.map(|v| v as f32);
    let all = cog::layout_scalings(&info.layout);
    let scalings: Vec<_> = bands.iter().map(|b| all.get(*b).copied().flatten()).collect();
    let whole = !info.layout.data_type.starts_with("Float");
    #[cfg(not(target_arch = "wasm32"))]
    let local = is_local_file(split(&file).0).then(|| (split(&file).0.to_string(), info.clone()));
    fetch_bands(
        info,
        split(&file).0.to_string(),
        0,
        vec![tile],
        bands,
        None,
        Box::new(move |answer| {
            then(answer.and_then(|picked| {
                #[cfg(not(target_arch = "wasm32"))]
                if let Some((path, info)) = local
                    && info.revision.get().is_none_or(|revision| !revision.current(&path))
                {
                    retire_local(&path, &info);
                    return Err(message_with_address(&path, LOCAL_CHANGED));
                }
                let picked = picked.first().ok_or("the point's tile was not read")?;
                let mut values = Vec::with_capacity(picked.len());
                let mut rounded = Vec::with_capacity(picked.len());
                for (chunk, band) in picked {
                    let value = chunk.value(*band, index).ok_or("the point's sample was not read")?;
                    if !value.is_finite() && chunk.rounded_at(*band, index) {
                        return Err(
                            "the point has a sample outside f32 range or masked by rounding onto no-data; its value cannot be shown".into(),
                        );
                    }
                    values.push((!value.is_nan() && Some(value) != nodata).then_some(value));
                    rounded.push(chunk.rounded_at(*band, index));
                }
                Ok(Some(Point { col, row, values, rounded, scalings, whole }))
            }));
        }),
    );
}

/// Opens a point's source and waits on a worker, checking Cancel during the header read too.
#[cfg(not(target_arch = "wasm32"))]
pub fn point_from_file_blocking(file: String, lonlat: Coord) -> Result<Option<Point>, String> {
    wait_for_point(|done| point_from_file(file, lonlat, done))
}

/// Reads the original pixel with the same metadata snapshot as the displayed raster.
#[cfg(not(target_arch = "wasm32"))]
pub fn point_from_displayed_blocking(file: String, lonlat: Coord, raster: &rustgis_data::raster::Raster) -> Result<Option<Point>, String> {
    let info = area::info_for_display_blocking(&file, raster)?;
    read_point_blocking(info, file, lonlat)
}

/// Waits for [`read_point`] on a worker. Cancel is checked while waiting; a single chunk's
/// decode cannot be interrupted. The browser uses the callback API instead of blocking.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_point_blocking(info: Arc<Info>, file: String, lonlat: Coord) -> Result<Option<Point>, String> {
    wait_for_point(|done| read_point(info, file, lonlat, done))
}

/// Waits for a selected-band source-coordinate read on a worker, checking Cancel.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_band_world_blocking(info: Arc<Info>, file: String, world: Coord, band: usize) -> Result<Option<Point>, String> {
    wait_for_point(|done| read_band_world(info, file, world, band, done))
}

#[cfg(not(target_arch = "wasm32"))]
fn wait_for_point(start: impl FnOnce(Box<dyn FnOnce(Result<Option<Point>, String>) + Send>)) -> Result<Option<Point>, String> {
    rustgis_data::progress::check().map_err(|e| e.to_string())?;
    let (tx, rx) = std::sync::mpsc::channel();
    start(Box::new(move |answer| {
        let _ = tx.send(answer);
    }));
    let started = Instant::now();
    loop {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(answer) => return answer,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Err("the point read ended without an answer".into()),
            Err(_) if started.elapsed() >= Duration::from_secs(120) => return Err("the point was not read in two minutes".into()),
            Err(_) => {}
        }
    }
}

/// The bands of a tile a look shows: for each, the decoded chunk holding it and its place there.
type Picked = Vec<(Bands, usize)>;

/// Reads the bands `bands` (0-based) of some tiles of a level, then calls `then` with each tile's
/// (in the order asked). Bands stored apart are read alone; together, a tile's chunk once.
fn fetch_bands(
    info: Arc<Info>,
    file: String,
    level: usize,
    tiles: Vec<u32>,
    bands: Vec<usize>,
    stop: Option<Arc<std::sync::atomic::AtomicBool>>,
    then: Box<dyn FnOnce(Result<Vec<Picked>, String>) + Send>,
) {
    if let Err(e) = info.remote.check() {
        then(Err(e));
        return;
    }
    let Some(l) = info.layout.levels.get(level) else {
        then(Err("no such overview".into()));
        return;
    };
    let mut places = Vec::with_capacity(tiles.len() * bands.len());
    for &t in &tiles {
        for &b in &bands {
            match info.layout.chunk(l, t, b) {
                Some(p) => places.push(p),
                None => {
                    then(Err(format!("no band {} in tile {t}", b + 1)));
                    return;
                }
            }
        }
    }
    let mut chunks: Vec<u32> = places.iter().map(|(c, _)| *c).collect();
    chunks.sort_unstable();
    chunks.dedup();
    let want = chunks.clone();
    let nb = bands.len();
    fetch_all(
        info,
        file,
        level,
        want,
        stop,
        Box::new(move |r| {
            then(r.and_then(|got| {
                if got.len() != chunks.len() {
                    return Err("a GeoTIFF tile went missing".into());
                }
                Ok(places
                    .chunks(nb.max(1))
                    .map(|tile| {
                        tile.iter()
                            .filter_map(|(c, at)| chunks.binary_search(c).ok().and_then(|i| got.get(i)).map(|b| (b.clone(), *at)))
                            .collect()
                    })
                    .collect())
            }))
        }),
    );
}

type Gathered = Box<dyn FnOnce(Result<Vec<Bands>, String>) + Send>;

/// How many times the fetch queue may drop the tiles of a joint read of `tiles` before it fails:
/// eight a tile, 64 at least, so a busy queue delays a read but one that never gets its turn ends
/// (the browser has no other end to it).
fn drops_allowed(tiles: usize) -> usize {
    tiles.saturating_mul(8).max(64)
}

/// Tiles a joint read ([`fetch_all`]) has under way at once: half the fetch queue, so a read of
/// many (the overview of a file with few overviews) doesn't push its own requests out of it.
pub(super) const AT_ONCE: usize = 256;

/// Reads tiles of a level (each once, shared by the map tiles that need it), then calls `then`
/// with their bands in the order asked. [`AT_ONCE`] are under way at a time, and a tile the fetch
/// queue dropped (other reads filled it: see [`crate::cache::DROPPED`]) is asked for again, so a
/// drop is a delay, not a failure, until the drops pass [`drops_allowed`]: then the read fails,
/// saying so, rather than asking without end (the layer reads again later).
/// Once `stop` is set it asks for no more tiles, and ends with [`STOPPED`] when those asked for
/// have answered (they are kept in the cache).
fn fetch_all(
    info: Arc<Info>,
    url: String,
    level: usize,
    wanted: Vec<u32>,
    stop: Option<Arc<std::sync::atomic::AtomicBool>>,
    then: Gathered,
) {
    let stop = stop.map(|flag| -> Stop { Arc::new(move || flag.load(Ordering::Relaxed)) });
    fetch_all_with(Arc::new(get_tile), info, url, level, wanted, stop, then)
}

/// Whether a read was asked to stop: asked before each batch of tiles it asks for.
pub(crate) type Stop = Arc<dyn Fn() -> bool + Send + Sync>;

/// [`fetch_all`], stopped when `stop` says so (a layer's overview read Cancelled): no more of
/// its tiles are asked for, and tiles other reads share are left to them.
pub(crate) fn fetch_all_until(info: Arc<Info>, url: String, level: usize, wanted: Vec<u32>, stop: Option<Stop>, then: Gathered) {
    fetch_all_with(Arc::new(get_tile), info, url, level, wanted, stop, then)
}

/// How [`fetch_all_with`] gets a tile: [`get_tile`], or a test's stand-in.
type GetTile = Arc<dyn Fn(Arc<Info>, String, usize, u32, Box<dyn FnOnce(Result<Bands, String>) + Send>) + Send + Sync>;

/// [`fetch_all`] through `get`.
fn fetch_all_with(get: GetTile, info: Arc<Info>, url: String, level: usize, wanted: Vec<u32>, stop: Option<Stop>, then: Gathered) {
    if wanted.is_empty() {
        then(Ok(Vec::new()));
        return;
    }
    struct Gather {
        get: GetTile,
        info: Arc<Info>,
        url: String,
        level: usize,
        wanted: Vec<u32>,
        got: Vec<Option<Bands>>,
        /// Places in `wanted` not asked for yet (or dropped, to ask for again), the next last.
        to_ask: Vec<usize>,
        in_flight: usize,
        /// Someone is asking for the next tiles, and asks again after: a tile answered at once
        /// leaves it to them (asking from the answer would nest as deep as the tiles kept).
        asking: bool,
        /// Tiles the fetch queue dropped so far, bounded by [`drops_allowed`].
        dropped: usize,
        failed: Option<String>,
        stop: Option<Stop>,
        then: Option<Gathered>,
    }
    let n = wanted.len();
    let g = Arc::new(Mutex::new(Gather {
        get,
        info,
        url,
        level,
        wanted,
        got: vec![None; n],
        to_ask: (0..n).rev().collect(),
        in_flight: 0,
        asking: false,
        dropped: 0,
        failed: None,
        stop,
        then: Some(then),
    }));
    ask(&g);

    /// Asks for the next tiles, [`AT_ONCE`] under way at most, until all are here or one failed
    /// (then once the rest have answered), and answers `then` once.
    fn ask(g: &Arc<Mutex<Gather>>) {
        loop {
            let (get, info, url, level, batch) = {
                let mut s = g.lock().unwrap_or_else(|e| e.into_inner());
                if s.asking {
                    return;
                }
                // Stopped: nothing more is asked for, and the read ends once those asked for answer.
                if s.failed.is_none() && !s.to_ask.is_empty() && s.stop.as_ref().is_some_and(|stopped| stopped()) {
                    s.failed = Some(message_with_address(&s.url, STOPPED));
                }
                if s.in_flight == 0 && (s.to_ask.is_empty() || s.failed.is_some()) {
                    if let Some(then) = s.then.take() {
                        let r = match s.failed.take() {
                            Some(e) => Err(e),
                            None => s.info.remote.check().map(|()| s.got.iter_mut().filter_map(Option::take).collect()),
                        };
                        drop(s);
                        then(r);
                    }
                    return;
                }
                let mut batch = Vec::new();
                while s.in_flight < AT_ONCE && s.failed.is_none() {
                    let Some(k) = s.to_ask.pop() else { break };
                    let Some(&idx) = s.wanted.get(k) else { continue };
                    s.in_flight += 1;
                    batch.push((k, idx));
                }
                if batch.is_empty() {
                    return;
                }
                s.asking = true;
                (s.get.clone(), s.info.clone(), s.url.clone(), s.level, batch)
            };
            for (k, idx) in batch {
                let g = g.clone();
                get(
                    info.clone(),
                    url.clone(),
                    level,
                    idx,
                    Box::new(move |r| {
                        {
                            let mut s = g.lock().unwrap_or_else(|e| e.into_inner());
                            s.in_flight = s.in_flight.saturating_sub(1);
                            match r {
                                Ok(b) => {
                                    if let Some(slot) = s.got.get_mut(k) {
                                        *slot = Some(b);
                                    }
                                }
                                // Dropped: asked for again, within the drops allowed (a batch
                                // already asked for answers after the read failed: not counted).
                                Err(e) if e == crate::cache::DROPPED => {
                                    if s.failed.is_none() {
                                        s.dropped += 1;
                                        if s.dropped > drops_allowed(s.wanted.len()) {
                                            s.failed = Some(format!(
                                                "the fetch queue dropped its tiles {} times (other reads filled it): busy",
                                                s.dropped
                                            ));
                                        } else {
                                            s.to_ask.push(k);
                                        }
                                    }
                                }
                                Err(e) => s.failed = Some(e),
                            }
                        }
                        ask(&g);
                    }),
                );
            }
            g.lock().unwrap_or_else(|e| e.into_inner()).asking = false;
        }
    }
}

/// One tile of a level, decoded: from the tiles kept, or read.
fn get_tile(info: Arc<Info>, url: String, level: usize, idx: u32, then: Box<dyn FnOnce(Result<Bands, String>) + Send>) {
    let ceiling = info.reach.narrow(crate::cache::ceiling_for(&url));
    get_tile_at(info, url, level, idx, ceiling, then);
}

/// A retry can narrow its reader's original ceiling, never reconstruct a wider one.
fn get_tile_at(
    info: Arc<Info>,
    url: String,
    level: usize,
    idx: u32,
    ceiling: crate::address::Reach,
    then: Box<dyn FnOnce(Result<Bands, String>) + Send>,
) {
    let then = caller_callback(then);
    if let Err(e) = crate::cache::check_still(&crate::cache::current_still()) {
        then(Err(e));
        return;
    }
    if let Err(e) = crate::logins::check(&url) {
        then(Err(e.to_string()));
        return;
    }
    if let Err(e) = info.remote.check() {
        then(Err(e));
        return;
    }
    let Some(l) = info.layout.levels.get(level) else {
        then(Err("no such overview".into()));
        return;
    };
    let (Some(&at), Some(&len)) = (l.offsets.get(idx as usize), l.counts.get(idx as usize)) else {
        then(Err("no such tile".into()));
        return;
    };
    let nb = info.layout.chunk_bands();
    let per_band = (l.tile_width as usize).saturating_mul(l.tile_height as usize);
    let started_reach = ceiling.narrow(info.reach).narrow(crate::cache::ceiling_for(&url));
    // Join only the same version, for remote replacements as for local ones (#2814).
    // A changed version waits for older I/O to finish, then requests its own tile.
    let header = info.id;
    let joins = |reach: crate::address::Reach, from: u64| reach == started_reach && from == header;
    // A tile the file leaves out (GDAL's sparse files: no bytes) holds 0, or no data where the file
    // has a no-data value: kept as any other, so a window over it is whole at once rather than
    // asking for it at every draw.
    if len == 0 {
        let key = (url.clone(), level, idx);
        let mut t = tiles().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(TileState::Loading(waiting, reach, from)) = t.map.get_mut(&key) {
            if joins(*reach, *from) {
                waiting.push(then);
            } else {
                waiting.push(crate::cache::caller_retry(Box::new(move |_| get_tile_at(info, url, level, idx, started_reach, then))));
            }
            return;
        }
        let empty = match t.used(&key, started_reach, header) {
            Some(b) => b,
            None => {
                let b: Bands = Arc::new(cog::CachedTile::absent(nb, per_band, info.layout.absent_value()));
                // Kept only under the file's current header, as a decoded tile is (a local file
                // written again since is read again).
                let current = !is_local_file(&url)
                    || matches!(infos().lock().unwrap_or_else(|e| e.into_inner()).get(&url), Some(State::Ready(i, _)) if Arc::ptr_eq(i, &info));
                if current {
                    t.keep(key, b.clone(), started_reach, header);
                }
                b
            }
        };
        drop(t);
        then(Ok(empty));
        return;
    }
    // Bytes at offset 0 would be the file's header: a broken index, said rather than drawn blank.
    if at == 0 {
        then(Err(format!("tile {idx} of level {level} has bytes but no offset")));
        return;
    }
    let key = (url.clone(), level, idx);
    {
        let mut t = tiles().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(b) = t.used(&key, started_reach, header) {
            drop(t);
            then(Ok(b));
            return;
        }
        match t.map.get_mut(&key) {
            Some(TileState::Ready(..)) => {
                t.remove_ready(&key);
                t.map.insert(key.clone(), TileState::Loading(vec![then], started_reach, header));
            }
            Some(TileState::Loading(w, reach, from)) => {
                if joins(*reach, *from) {
                    w.push(then);
                } else {
                    w.push(crate::cache::caller_retry(Box::new(move |_| get_tile_at(info, url, level, idx, started_reach, then))));
                }
                return;
            }
            None => {
                t.map.insert(key.clone(), TileState::Loading(vec![then], started_reach, header));
            }
        }
    }
    read(
        &url,
        at,
        len,
        started_reach,
        info.remote.clone(),
        Box::new(move |r| {
            let r = r.and_then(|b| info.decode_chunk(level, idx, b).map(Arc::new));
            // Tiles enter the shared cache independently, including draws with no enclosing
            // scan. A revision check when opening the header cannot cover later chunk reads.
            #[cfg(not(target_arch = "wasm32"))]
            let r = if info.revision.get().is_some_and(|revision| !revision.current(&key.0)) {
                retire_local(&key.0, &info);
                Err(LOCAL_CHANGED.into())
            } else {
                r
            };
            let r = crate::cache::check_still(&crate::cache::current_still()).and(r);
            let r = crate::logins::check(&key.0).map_err(str::to_string).and(r);
            let mut r = r;
            let waiting = {
                let mut t = tiles().lock().unwrap_or_else(|e| e.into_inner());
                // A changed source retires its token before removing the header and then
                // its tiles. Recheck under the tiles' lock before publishing this result.
                r = info.remote.check().and(r);
                let superseded = is_local_file(&key.0)
                    && !matches!(infos().lock().unwrap_or_else(|e| e.into_inner()).get(&key.0), Some(State::Ready(i, _)) if Arc::ptr_eq(i, &info));
                if !started_reach.within(crate::cache::ceiling_for(&key.0)) {
                    r = Err(REACH_CHANGED.into());
                }
                let old = match &r {
                    Ok(_) if superseded => t.map.remove(&key),
                    // Over the budget: the tiles used longest ago make room.
                    Ok(b) => t.keep(key, b.clone(), started_reach, header),
                    // A failed tile is read again by the next map tile that needs it.
                    Err(_) => t.map.remove(&key),
                };
                match old {
                    Some(TileState::Loading(w, ..)) => w,
                    _ => Vec::new(),
                }
            };
            for w in waiting {
                w(r.clone());
            }
        }),
    );
}

/// `cog:z/x/y@address` → its parts.
fn parse_url(url: &str) -> Option<(u8, u32, u32, String)> {
    let rest = url.strip_prefix(SCHEME)?;
    let (zxy, archive) = rest.split_once('@')?;
    let mut p = zxy.split('/');
    let z: u8 = p.next()?.parse().ok()?;
    let x: u32 = p.next()?.parse().ok()?;
    let y: u32 = p.next()?.parse().ok()?;
    (z <= 30 && !archive.is_empty()).then(|| (z, x, y, archive.to_string()))
}

/// Draws a map tile (`cog:z/x/y@address`): empty where the file has nothing.
pub(crate) fn fetch(url: &str, done: Done) {
    let Some((z, x, y, archive)) = parse_url(url) else {
        done(Err(message_with_address(url, "not a COG tile address")));
        return;
    };
    let (file, look) = split(&archive);
    let file = file.to_string();
    let f = file.clone();
    with_drawn_info(
        &file,
        look.cube,
        Box::new(move |info| match info {
            Ok(info) => {
                let i = info.clone();
                let f2 = f.clone();
                with_stretch(
                    info,
                    f,
                    look.clone(),
                    Box::new(move |s| match s {
                        // Read from the stored values; drawn in the look's units.
                        Ok(s) => {
                            let s = i.stretch_in_units(&look, s);
                            draw(i, f2, &look, &s, z, x, y, done)
                        }
                        Err(e) => done(Err(e)),
                    }),
                );
            }
            Err(e) => done(Err(e)),
        }),
    );
}

/// Where each pixel of a map tile falls in the file, at a level: (tile, sample) or none. Its row is
/// the middle one of its block of `rows` (1: its own), so a map tile far coarser than a file in
/// strips takes one strip in `rows`, not one a pixel where the file's rows lie at an angle to the
/// map's (#2592).
fn locate(info: &Info, level: usize, native: &[Option<Coord>], rows: u32) -> Vec<Option<(u32, usize)>> {
    let Some(l) = info.layout.levels.get(level) else { return vec![None; native.len()] };
    let t = info.layout.transform_of(l);
    let (tw, th) = (l.tile_width.max(1), l.tile_height.max(1));
    native
        .iter()
        .map(|c| {
            let c = (*c)?;
            let px = (c.x - t.origin_x) / t.pixel_width;
            let py = (c.y - t.origin_y) / t.pixel_height;
            if !(px >= 0.0 && py >= 0.0 && px < f64::from(l.width) && py < f64::from(l.height)) {
                return None;
            }
            let (px, py) = (px as u32, py as u32);
            let py = block_row(py, rows, l.height);
            let idx = (py / th) * l.across() + px / tw;
            Some((idx, ((py % th) * tw + px % tw) as usize))
        })
        .collect()
}

/// Row `py`'s block of `rows` rows, its middle row (within the file's `height`): see [`locate`].
fn block_row(py: u32, rows: u32, height: u32) -> u32 {
    if rows > 1 { (py / rows * rows).saturating_add(rows / 2).min(height.saturating_sub(1)) } else { py }
}

fn draw(info: Arc<Info>, url: String, look: &Look, stretch: &[(f32, f32)], z: u8, x: u32, y: u32, done: Done) {
    let n = (1u64 << z) as f64;
    let size = 2.0 * HALF / n;
    let (x0, y1) = (-HALF + f64::from(x) * size, HALF - f64::from(y) * size);
    let [mx0, my0, mx1, my1] = info.merc;
    if x0 > mx1 || x0 + size < mx0 || y1 < my0 || y1 - size > my1 {
        done(Ok(Vec::new()));
        return;
    }
    // Native coordinates of every pixel's centre: exact on a grid every 16 pixels, between
    // them interpolated (projections are smooth at a tile's scale).
    const STEP_PX: usize = 16;
    let px = size / f64::from(SIZE);
    let s = SIZE as usize;
    let g = s / STEP_PX + 1;
    let grid: Vec<Option<Coord>> = (0..g * g)
        .map(|k| {
            let (i, j) = ((k % g) * STEP_PX, (k / g) * STEP_PX);
            info.transformer.from_merc(Coord::new(x0 + i as f64 * px, y1 - j as f64 * px))
        })
        .collect();
    let native: Vec<Option<Coord>> = (0..s * s)
        .map(|k| {
            let (i, j) = (k % s, k / s);
            let (fx, fy) = ((i as f64 + 0.5) / STEP_PX as f64, (j as f64 + 0.5) / STEP_PX as f64);
            let (gi, gj) = ((fx as usize).min(g - 2), (fy as usize).min(g - 2));
            let (tx, ty) = (fx - gi as f64, fy - gj as f64);
            let at = |a: usize, b: usize| grid.get(b * g + a).copied().flatten();
            match (at(gi, gj), at(gi + 1, gj), at(gi, gj + 1), at(gi + 1, gj + 1)) {
                (Some(a), Some(b), Some(c), Some(d)) => {
                    let top = (a.x + (b.x - a.x) * tx, a.y + (b.y - a.y) * tx);
                    let bottom = (c.x + (d.x - c.x) * tx, c.y + (d.y - c.y) * tx);
                    Some(Coord::new(top.0 + (bottom.0 - top.0) * ty, top.1 + (bottom.1 - top.1) * ty))
                }
                // Near a projection's edge: exactly.
                _ => info.transformer.from_merc(Coord::new(x0 + (i as f64 + 0.5) * px, y1 - (j as f64 + 0.5) * px)),
            }
        })
        .collect();
    // The output pixel's size in the file's units, from the grid across the tile.
    let target = match (grid.first().copied().flatten(), grid.get(g - 1).copied().flatten()) {
        (Some(a), Some(b)) => ((b.x - a.x).powi(2) + (b.y - a.y).powi(2)).sqrt() / s as f64,
        _ => f64::MAX,
    };
    // The coarsest overview fine enough for the tile; a coarser one when too many tiles of it
    // are needed.
    let levels = &info.layout.levels;
    let mut level = levels
        .iter()
        .enumerate()
        .rev()
        .find(|(_, l)| info.layout.transform_of(l).pixel_width.abs() <= target * 1.25)
        .map(|(i, _)| i)
        .unwrap_or(0);
    // A file in strips (a data cube's, #2592): about a strip a row of the map tile's pixels,
    // whatever its scale, as a strip is the image's width.
    let (most, cap) = if info.layout.strips { (MAX_STRIPS_PER_TILE, MAX_STRIPS_PER_TILE) } else { (MAX_PER_TILE, MAX_PER_TILE * 4) };
    let (spots, wanted) = loop {
        // A file in strips: the rows a map tile's pixel spans at this level, one strip of them read.
        let cell = levels.get(level).map_or(0.0, |l| info.layout.transform_of(l).pixel_height.abs());
        let rows = if info.layout.strips && cell > 0.0 { (target / cell).floor().clamp(1.0, f64::from(u32::MAX)) as u32 } else { 1 };
        let spots = locate(&info, level, &native, rows);
        let mut wanted: Vec<u32> = spots.iter().flatten().map(|(t, _)| *t).collect();
        wanted.sort_unstable();
        wanted.dedup();
        if wanted.len() <= most || level + 1 >= levels.len() {
            break (spots, wanted);
        }
        level += 1;
    };
    if wanted.is_empty() {
        done(Ok(Vec::new()));
        return;
    }
    if wanted.len() > cap {
        done(Err("too many GeoTIFF tiles for one map tile".into()));
        return;
    }
    let colour = info.colour(look);
    let colours = colour.len();
    let shown = info.shown_from(colour);
    // The strips kept for one map tile within half the tiles' budget, so the next one's fit too:
    // each strip's values read, every band shown when they are stored apart.
    let bands = if info.layout.planar { shown.len().max(1) } else { info.layout.chunk_bands() };
    let per = levels.get(level).map_or(0, |l| l.tile_width as usize * l.tile_height as usize * bands);
    if info.layout.strips && wanted.len().saturating_mul(per) > BUDGET / 2 {
        done(Err(format!("{} strips of {per} values for one map tile: too wide to draw in place", wanted.len())));
        return;
    }
    let pen = Pen {
        rgb: colours >= 3,
        // The alpha band where it is among those shown: after the colours, or one of them.
        alpha: info.alpha.and_then(|a| shown.iter().rposition(|b| *b == a)),
        alpha_max: rustgis_data::raster::alpha_max(info.layout.data_type),
        palette: info.palette(look).map(<[[u8; 4]]>::to_vec),
        invert: info.layout.white_is_zero,
        aef: look.aef,
        stretch: stretch.to_vec(),
        scalings: info.scalings(look, &shown),
        nodata: info.layout.nodata.map(|v| v as f32),
    };
    let w2 = wanted.clone();
    fetch_bands(
        info,
        url,
        level,
        wanted,
        shown,
        None,
        Box::new(move |r| match r {
            Ok(bands) => done(paint(&pen, &spots, &w2, &bands)),
            Err(e) => done(Err(e)),
        }),
    );
}

/// How a map tile's pixels are coloured from the bands shown.
struct Pen {
    /// Three bands as red, green and blue (else one, grey).
    rgb: bool,
    /// Where the alpha band is among those shown, after the colour ones, and its opaque value.
    alpha: Option<usize>,
    alpha_max: f32,
    /// A palette image's colours, by value (no stretch).
    palette: Option<Vec<[u8; 4]>>,
    /// Grey is drawn the other way round (the file says 0 is white).
    invert: bool,
    aef: bool,
    stretch: Vec<(f32, f32)>,
    /// Each band shown's scale and offset, in the order shown ([`Info::scalings`]): its stored
    /// value is put in physical units as it is read from the tile, before the stretch (the tiles
    /// kept stay stored). Empty for values drawn as stored.
    scalings: Vec<Option<rustgis_data::raster::pam::Scaling>>,
    /// The file's no-data value, which a value scaled onto is.
    nodata: Option<f32>,
}

/// The map tile's pixels, from the tiles read, as a raw picture (none when nothing is there).
fn paint(pen: &Pen, spots: &[Option<(u32, usize)>], wanted: &[u32], tiles: &[Picked]) -> Result<Vec<u8>, String> {
    let scale = |b: usize, v: f32| -> u8 {
        let (lo, hi) = pen.stretch.get(b).copied().unwrap_or((0.0, 255.0));
        let v = shown_value(v, pen.aef);
        (((v - lo) / (hi - lo)).clamp(0.0, 1.0) * 255.0).round() as u8
    };
    let mut rgba = vec![0u8; spots.len() * 4];
    let mut any = false;
    for (k, spot) in spots.iter().enumerate() {
        let Some((t, at)) = spot else { continue };
        let Some(bands) = wanted.binary_search(t).ok().and_then(|i| tiles.get(i)) else { continue };
        let v = |b: usize| {
            let v = bands.get(b).and_then(|(chunk, i)| chunk.value(*i, *at)).unwrap_or(f32::NAN);
            // As a raster read whole is scaled: a value scaled onto the no-data value is no-data
            // (a tile's own no-data is masked before), one past `f32`'s range has none; neither is
            // painted, nor counted, as drawing isn't a data path.
            match pen.scalings.get(b).copied().flatten() {
                Some(s) => Some(s.apply(v, false).0).filter(|x| x.is_finite() && pen.nodata != Some(*x)).unwrap_or(f32::NAN),
                None => v,
            }
        };
        // The alpha band's value, 0 to 255 (opaque without one); none where it hides the pixel.
        let a = match pen.alpha {
            Some(i) => {
                let a = v(i);
                if a.is_nan() || a <= 0.0 {
                    continue;
                }
                ((a / pen.alpha_max).clamp(0.0, 1.0) * 255.0).round() as u8
            }
            None => 255,
        };
        let px = if pen.rgb {
            let (r, g, b) = (v(0), v(1), v(2));
            if !(r.is_finite() && g.is_finite() && b.is_finite()) {
                continue;
            }
            [scale(0, r), scale(1, g), scale(2, b), a]
        } else if let Some(table) = &pen.palette {
            let g = v(0);
            // A value past the table: nothing.
            let Some(c) = (g.is_finite() && g >= 0.0).then(|| table.get(g as usize)).flatten() else { continue };
            if c[3] == 0 {
                continue;
            }
            [c[0], c[1], c[2], ((u16::from(c[3]) * u16::from(a)) / 255) as u8]
        } else {
            let g = v(0);
            if !g.is_finite() {
                continue;
            }
            let g = if pen.invert { 255 - scale(0, g) } else { scale(0, g) };
            [g, g, g, a]
        };
        if let Some(out) = rgba.get_mut(k * 4..k * 4 + 4) {
            out.copy_from_slice(&px);
            any = true;
        }
    }
    if !any {
        return Ok(Vec::new());
    }
    bleed(&mut rgba, spots);
    let mut out = Vec::with_capacity(crate::cache::RAW.len() + 8 + rgba.len());
    out.extend_from_slice(crate::cache::RAW);
    out.extend_from_slice(&SIZE.to_le_bytes());
    out.extend_from_slice(&SIZE.to_le_bytes());
    out.extend_from_slice(&rgba);
    Ok(out)
}

/// Carries the file's edge one pixel out: each pixel outside the file (`spots` none) beside one
/// painted, or touching one at a corner, takes its colour. A map tile is drawn scaled with
/// bilinear filtering, which turns the step from painted to empty into a half-transparent pixel;
/// at the edge between two files laid side by side (a data cube's tiles) the two half-transparent
/// edges let the map show through as a thin line. Carried out, the step falls outside the file and
/// its own pixels stay opaque. Pixels with no data inside the file are left empty. Where no file
/// lies beside, at the data's outer edge, the picture grows by that pixel (1/256 of a map tile).
/// The colour is copied whole, alpha included, so a half-transparent edge is carried out as it is.
/// A file's edge on a map tile's own edge needs none: a tile is drawn clamped at its edges, and the
/// pixels past them are the next tile's.
fn bleed(rgba: &mut [u8], spots: &[Option<(u32, usize)>]) {
    let s = SIZE as usize;
    let painted = |k: usize| rgba.get(k * 4 + 3).is_some_and(|a| *a > 0);
    // A pixel of the file with a colour: what the edge is carried out from.
    let source = |m: usize| spots.get(m).is_some_and(Option::is_some) && painted(m);
    let mut fill: Vec<(usize, usize)> = Vec::new();
    for (k, spot) in spots.iter().enumerate() {
        if spot.is_some() || painted(k) {
            continue;
        }
        let (i, j) = (k % s, k / s);
        let (west, east, north, south) = (i > 0, i + 1 < s, j > 0, j + 1 < s);
        // Beside first, then at a corner, where filtering at the file's corner reaches too.
        let near = [
            west.then(|| k - 1),
            east.then(|| k + 1),
            north.then(|| k - s),
            south.then(|| k + s),
            (north && west).then(|| k - s - 1),
            (north && east).then(|| k - s + 1),
            (south && west).then(|| k + s - 1),
            (south && east).then(|| k + s + 1),
        ];
        if let Some(from) = near.into_iter().flatten().find(|m| source(*m)) {
            fill.push((k, from));
        }
    }
    for (k, from) in fill {
        rgba.copy_within(from * 4..from * 4 + 4, k * 4);
    }
}

/// Whether a failure says the file is a GeoTIFF to read whole rather than in place.
fn read_whole(e: &str) -> bool {
    // By the error's own words, not a refusing server's (#3938).
    let e = crate::cache::own_words(e);
    e.contains(NOT_COG) || e.contains("not a GeoTIFF")
}

/// Forgets a header that failed because its connection dropped
/// ([`crate::cache::connection_dropped`]), so a caller that asks for the file itself (a layer
/// added, an analysis) rather than draws it has the header read again now. The map's draws
/// ([`info`]) keep their wait, as after every other failure.
fn ask_again_if_dropped(url: &str) {
    let mut i = infos().lock().unwrap_or_else(|e| e.into_inner());
    if matches!(i.get(url), Some(State::Failed(e, ..)) if crate::cache::connection_dropped(e))
        && let Some(State::Failed(_, _, _, Some(previous))) = i.remove(url)
    {
        i.insert(url.to_string(), State::Retry(previous));
    }
}

/// [`ask_again_if_dropped`] for a layer added without its header read first (a plugin's command in
/// the app, a data cube's file): the map's draw that follows reads it again.
pub fn forget_dropped(url: &str) {
    ask_again_if_dropped(split(url).0);
}

/// Whether the file at `url` is a cloud-optimised GeoTIFF, waiting for the answer (the command
/// line, or a run off the frame, whose Cancel gives it up): `Ok(false)` for any other file, read
/// whole instead.
#[cfg(not(target_arch = "wasm32"))]
pub fn probe_blocking(url: &str) -> Result<bool, String> {
    let (url, look) = split(url);
    ask_again_if_dropped(url);
    let (tx, rx) = std::sync::mpsc::channel();
    with_drawn_info(url, look.cube, Box::new(move |r| tx.send(r.map(|_| ())).unwrap_or_default()));
    match wait_until(&rx, Duration::from_secs(60), &std::sync::atomic::AtomicBool::new(false)) {
        Ok(Ok(())) => Ok(true),
        Ok(Err(e)) if read_whole(&e) => Ok(false),
        Ok(Err(e)) => Err(e),
        Err(stopped) => Err(stopped_or(stopped, url, "no answer in a minute")),
    }
}

/// Whether the file at `url` is a cloud-optimised GeoTIFF, off the frame (the app): `then` gets
/// `Ok(false)` for any other file, read whole instead.
pub fn probe(url: &str, then: Box<dyn FnOnce(Result<bool, String>) + Send>) {
    let (url, look) = split(url);
    ask_again_if_dropped(url);
    with_drawn_info(
        url,
        look.cube,
        Box::new(move |r| {
            then(match r {
                Ok(_) => Ok(true),
                Err(e) if read_whole(&e) => Ok(false),
                Err(e) => Err(e),
            })
        }),
    );
}

/// The most tiles of a file one read of values takes.
pub const MAX_VALUE_TILES: usize = 4096;

/// The most values one read returns: 64 million, 256 MB, refused before anything is allocated.
pub const MAX_VALUES_READ: u64 = 64_000_000;

/// A file's header, waiting for it: for an analysis that reads the values (opengeos/RustGIS#579).
#[cfg(not(target_arch = "wasm32"))]
pub fn info_blocking(url: &str) -> Result<Arc<Info>, String> {
    info_until(url, &std::sync::atomic::AtomicBool::new(false))
}

/// [`info_blocking`], giving up within 100 ms of `stop` being set (a download's Cancel), with
/// [`STOPPED`].
#[cfg(not(target_arch = "wasm32"))]
pub fn info_until(url: &str, stop: &std::sync::atomic::AtomicBool) -> Result<Arc<Info>, String> {
    info_until_then(url, stop, false)
}

/// [`info_until`] for a window: a file in strips too (#2592), whose strips
/// [`read_bands_counted_blocking`] reads as tiles.
#[cfg(not(target_arch = "wasm32"))]
pub fn window_info_until(url: &str, stop: &std::sync::atomic::AtomicBool) -> Result<Arc<Info>, String> {
    info_until_then(url, stop, true)
}

/// [`info_until`], a file in strips too when `strips`.
#[cfg(not(target_arch = "wasm32"))]
fn info_until_then(url: &str, stop: &std::sync::atomic::AtomicBool, strips: bool) -> Result<Arc<Info>, String> {
    let (url, look) = split(url);
    ask_again_if_dropped(url);
    let (tx, rx) = std::sync::mpsc::channel();
    let then: Box<dyn FnOnce(Result<Arc<Info>, String>) + Send> = Box::new(move |r| tx.send(r).unwrap_or_default());
    // A data cube's file in strips is drawn in place too ([`drawn`]).
    with_drawn_info(url, strips || look.cube, then);
    wait_until(&rx, Duration::from_secs(120), stop).map_err(|stopped| stopped_or(stopped, url, "no answer in two minutes"))?
}

/// What a read given up for its `stop` says.
pub const STOPPED: &str = "stopped before it was read";

/// How often a blocking read looks at its `stop` while it waits.
#[cfg(not(target_arch = "wasm32"))]
const STOP_STEP: Duration = Duration::from_millis(100);

/// What `rx` sends within `limit`, waited for in steps of [`STOP_STEP`]: `Err(true)` once `stop`
/// is set or the run's Cancel is pressed (`progress::check`), `Err(false)` when nothing came in time (or the sender is gone).
#[cfg(not(target_arch = "wasm32"))]
fn wait_until<T>(rx: &std::sync::mpsc::Receiver<T>, limit: Duration, stop: &std::sync::atomic::AtomicBool) -> Result<T, bool> {
    let end = Instant::now() + limit;
    loop {
        if stop.load(std::sync::atomic::Ordering::Relaxed) || rustgis_data::progress::check().is_err() {
            return Err(true);
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(false);
        }
        match rx.recv_timeout(left.min(STOP_STEP)) {
            Ok(v) => return Ok(v),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Err(false),
        }
    }
}

/// [`STOPPED`] for a wait given up for its `stop`, else `late`; both name the address.
#[cfg(not(target_arch = "wasm32"))]
fn stopped_or(stopped: bool, url: &str, late: &str) -> String {
    message_with_address(url, if stopped { STOPPED } else { late })
}

/// Band `band`'s values (0-based) in a window of a level: columns `cols.0..cols.1` and rows
/// `rows.0..rows.1` of that level's grid, row by row, waiting for the tiles. No-data, and the
/// window's pixels outside the file, are NaN. The values are as stored (no scale or offset).
/// A read returns up to [`MAX_VALUES_READ`] values (256 MB): a caller reading on several threads
/// bounds its windows itself (a STAC trend's slices are a million pixels at most). It waits up to
/// two minutes for the tiles, as [`info_blocking`] does for the header.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_values_blocking(
    info: &Arc<Info>,
    url: &str,
    level: usize,
    band: usize,
    cols: (u32, u32),
    rows: (u32, u32),
) -> Result<Vec<f32>, String> {
    let never = std::sync::atomic::AtomicBool::new(false);
    read_values_counted_blocking(info, url, level, band, cols, rows, &never).map(|(values, _, _)| values)
}

/// [`read_values_blocking`], with how many of the window's values `f32` rounded (32- and 64-bit
/// whole numbers and 64-bit floats it doesn't hold exactly; no-data isn't counted), and how many
/// it can't hold at all (past its range: left out, NaN). It gives up within 100 ms of `stop`
/// being set (a download's Cancel), with [`STOPPED`]; the tiles already asked for are
/// still fetched, for the cache.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_values_counted_blocking(
    info: &Arc<Info>,
    url: &str,
    level: usize,
    band: usize,
    cols: (u32, u32),
    rows: (u32, u32),
    stop: &std::sync::atomic::AtomicBool,
) -> Result<(Vec<f32>, u64, u64), String> {
    let mut read = read_bands_counted_blocking(info, url, level, &[band], cols, rows, Duration::from_secs(120), stop)?;
    read.pop().ok_or_else(|| "no band was read".to_string())
}

/// [`read_values_counted_blocking`] for several bands of the window at once (in their order): their
/// tiles are asked for together, so the reads of a file whose bands are stored apart (a chunk a
/// band, as AlphaEarth's 64) overlap instead of following one another. It waits up to `wait` for
/// them all.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_bands_counted_blocking(
    info: &Arc<Info>,
    url: &str,
    level: usize,
    bands: &[usize],
    cols: (u32, u32),
    rows: (u32, u32),
    wait: Duration,
    stop: &std::sync::atomic::AtomicBool,
) -> Result<Vec<(Vec<f32>, u64, u64)>, String> {
    read_bands_stepped_blocking(info, url, level, bands, cols, rows, 1, wait, stop)
}

/// The values of a window's bands as [`read_bands_stepped`] reads them, in the order asked: each
/// band's values, how many of them `f32` rounded, and how many it can't hold (left out, NaN).
pub type BandsRead = Vec<(Vec<f32>, u64, u64)>;

/// What [`read_bands_stepped`] calls, once, with the window's bands or why they weren't read.
pub type BandsDone = Box<dyn FnOnce(Result<BandsRead, String>) + Send>;

/// [`window_info_until`] for a reader that can't wait (the browser, #3881): `then` gets the
/// header of a file for a window, a file in strips too.
pub fn window_info(url: &str, then: Box<dyn FnOnce(Result<Arc<Info>, String>) + Send>) {
    window_info_at(url, window_ceiling(url), then);
}

/// What a window of `url` may reach now: its read keeps it, so a window that waits its turn
/// (the browser's, #3928) doesn't reach further for the address being named directly meanwhile.
pub fn window_ceiling(url: &str) -> crate::address::Reach {
    crate::cache::ceiling_for(split(url).0)
}

/// [`window_info`] reaching no further than `ceiling` ([`window_ceiling`] when the read was
/// asked for), nor than the address may reach now. The window's tiles keep the header's reach.
pub fn window_info_at(url: &str, ceiling: crate::address::Reach, then: Box<dyn FnOnce(Result<Arc<Info>, String>) + Send>) {
    let url = split(url).0;
    ask_again_if_dropped(url);
    with_info_at(url, ceiling, Box::new(move |r| then(r.and_then(|info| drawn(info, true)))));
}

/// [`read_bands_counted_blocking`] taking every `step`-th column and row of the window, in a
/// window of `⌈w / step⌉ × ⌈h / step⌉` values: each is the cell in the middle of its block of
/// `step × step` (nearest), or the last inside the file of a block the file's edge cuts. Only a
/// file in strips reads fewer bytes for it, the strips of the rows taken (#2592); a tiled file's
/// tiles are read whole, as its overviews are what make it cheap. It waits for
/// [`read_bands_stepped`], which reads them, so the two read the same (#3881).
#[cfg(not(target_arch = "wasm32"))]
pub fn read_bands_stepped_blocking(
    info: &Arc<Info>,
    url: &str,
    level: usize,
    bands: &[usize],
    cols: (u32, u32),
    rows: (u32, u32),
    step: u32,
    wait: Duration,
    stop: &std::sync::atomic::AtomicBool,
) -> Result<BandsRead, String> {
    let shown = split(url).0.to_string();
    // The read's own stop: set once this one gives up, so it asks for nothing more.
    let given_up = Arc::new(std::sync::atomic::AtomicBool::new(stop.load(Ordering::Relaxed)));
    let (tx, rx) = std::sync::mpsc::channel();
    read_bands_stepped(info, url, level, bands, cols, rows, step, given_up.clone(), Box::new(move |r| tx.send(r).unwrap_or_default()));
    let late = if info.layout.strips {
        format!("strips not read in {} s", wait.as_secs())
    } else if wait == Duration::from_secs(120) {
        "tiles not read in two minutes".to_string()
    } else {
        format!("tiles not read in {} s", wait.as_secs())
    };
    let read = wait_until(&rx, wait, stop);
    if read.is_err() {
        given_up.store(true, Ordering::Relaxed);
    }
    read.map_err(|stopped| stopped_or(stopped, &shown, &late))?
}

/// [`read_bands_stepped_blocking`] for a reader that can't wait (the browser, #3881): `done` gets
/// the window's bands once all of its tiles (or strips) have landed, with the same checks, limits
/// and counts. It asks for nothing more once `stop` is set, and then ends with [`STOPPED`]; the
/// tiles already asked for are still fetched, for the cache. It has no deadline of its own: a
/// caller that waits gives it one ([`read_bands_stepped_blocking`]).
pub fn read_bands_stepped(
    info: &Arc<Info>,
    url: &str,
    level: usize,
    bands: &[usize],
    cols: (u32, u32),
    rows: (u32, u32),
    step: u32,
    stop: Arc<std::sync::atomic::AtomicBool>,
    done: BandsDone,
) {
    let url = split(url).0.to_string();
    let planned = match plan_bands(info, level, bands, cols, rows, step) {
        Ok(planned) => planned,
        Err(e) => return done(Err(e)),
    };
    match planned {
        Planned::Empty(outs) => done(Ok(outs)),
        Planned::Strips(window, outs) => read_strips(info, &url, level, bands, window, outs, stop, done),
        Planned::Tiles { window, mut outs, tiles, across, tw, th } => {
            if stop.load(Ordering::Relaxed) {
                return done(Err(message_with_address(&url, STOPPED)));
            }
            let shown = url.clone();
            fetch_bands(
                info.clone(),
                url,
                level,
                tiles.clone(),
                bands.to_vec(),
                Some(stop.clone()),
                Box::new(move |r| {
                    if stop.load(Ordering::Relaxed) {
                        return done(Err(message_with_address(&shown, STOPPED)));
                    }
                    let picked = match r {
                        Ok(picked) => picked,
                        Err(e) => return done(Err(e)),
                    };
                    for (&t, p) in tiles.iter().zip(&picked) {
                        let at = ((t % across).saturating_mul(tw), (t / across).saturating_mul(th), tw, th);
                        for ((chunk, b), out) in p.iter().zip(outs.iter_mut()) {
                            window.copy(chunk, *b, at, out);
                        }
                    }
                    done(Ok(outs));
                }),
            );
        }
    }
}

/// What a window's read takes, checked from its header before any tile is asked for
/// ([`plan_bands`]).
enum Planned {
    /// The window lies outside the file: its values, all none.
    Empty(BandsRead),
    /// A file in strips: the strips of its rows ([`read_strips`]).
    Strips(Window, BandsRead),
    /// A tiled file: its tiles, in rows of `across`, each `tw × th`.
    Tiles { window: Window, outs: BandsRead, tiles: Vec<u32>, across: u32, tw: u32, th: u32 },
}

/// The checks and the values a window's read takes, from its header before any tile is asked
/// for: the level and bands, the window's size (at most [`MAX_VALUES_READ`] values, reserved here
/// so a window the machine can't hold is an error, not a crash: #1291) and, for a tiled file, its
/// tiles (at most [`MAX_VALUE_TILES`], counted in checked arithmetic, so a hostile header can't
/// make a long list or a wrapped index) and what they take decoded ([`decoded_budget`]).
fn plan_bands(info: &Arc<Info>, level: usize, bands: &[usize], cols: (u32, u32), rows: (u32, u32), step: u32) -> Result<Planned, String> {
    let l = info.layout.levels.get(level).ok_or("no such overview")?;
    if bands.iter().any(|b| *b >= info.layout.bands.max(1)) {
        return Err(format!("the file has {} band(s)", info.layout.bands));
    }
    let step = step.max(1);
    // The window's size checked before its values are allocated: a caller's window, not the file.
    let (w, h) = (cols.1.saturating_sub(cols.0).div_ceil(step) as usize, rows.1.saturating_sub(rows.0).div_ceil(step) as usize);
    let n = (w as u64).saturating_mul(h as u64);
    if n > MAX_VALUES_READ {
        return Err(format!("a window of {w} × {h} values; one read takes {MAX_VALUES_READ} at most"));
    }
    // The part of the window inside the file.
    let (x0, x1) = (cols.0.min(l.width), cols.1.min(l.width));
    let (y0, y1) = (rows.0.min(l.height), rows.1.min(l.height));
    let outs = bands
        .iter()
        .map(|_| rustgis_data::raster::filled(w, h, f32::NAN).map(|v| (v, 0u64, 0u64)).map_err(|e| e.to_string()))
        .collect::<Result<BandsRead, String>>()?;
    if x1 <= x0 || y1 <= y0 {
        return Ok(Planned::Empty(outs));
    }
    let nodata = info.layout.nodata.map(|v| v as f32);
    let window = Window { x: (x0, x1), y: (y0, y1), from: (cols.0, rows.0), w, step, off: (step - 1) / 2, nodata };
    if info.layout.strips {
        return Ok(Planned::Strips(window, outs));
    }
    let (tw, th, across) = (l.tile_width.max(1), l.tile_height.max(1), l.across().max(1));
    let (c0, c1, r0, r1) = (x0 / tw, (x1 - 1) / tw, y0 / th, (y1 - 1) / th);
    let count = (u64::from(c1 - c0) + 1) * (u64::from(r1 - r0) + 1);
    if count > MAX_VALUE_TILES as u64 {
        return Err(format!("{count} tiles of the file for one read; at most {MAX_VALUE_TILES}: take a coarser level or a smaller area"));
    }
    // Every tile is held decoded until the read copies them out: refused before any is asked for
    // when they would take more than the read may hold (a narrow window across large tiles).
    let chunks = if info.layout.planar {
        let mut distinct = bands.to_vec();
        distinct.sort_unstable();
        distinct.dedup();
        count.saturating_mul(distinct.len() as u64)
    } else {
        count
    };
    let decoded = chunks.saturating_mul(info.estimated_decoded_tile_bytes(l) as u64);
    let budget = decoded_budget();
    if decoded > budget {
        return Err(format!(
            "its {count} tiles of {tw} × {th} take {} MB decoded at once, more than the {} MB one read may hold: take a smaller box or a larger cellSize",
            decoded.div_ceil(1 << 20),
            budget >> 20
        ));
    }
    let tiles: Vec<u32> =
        (r0..=r1).flat_map(|ty| (c0..=c1).filter_map(move |tx| ty.checked_mul(across).and_then(|t| t.checked_add(tx)))).collect();
    Ok(Planned::Tiles { window, outs, tiles, across, tw, th })
}

/// The most bytes the decoded tiles of one read of values may take at once (#3928): what the
/// computer can spare now ([`rustgis_data::memory::planned`]), from 1 GiB up to 16 GiB, on the
/// desktop; 256 MiB in the browser, whose 4 GiB a page shares with the whole app and the window's
/// own values, raster and GeoTIFF (about 64 tiles of 1024 × 1024 one-band values fit).
fn decoded_budget() -> u64 {
    #[cfg(target_arch = "wasm32")]
    return 256 << 20;
    #[cfg(not(target_arch = "wasm32"))]
    return (rustgis_data::memory::planned(1 << 10, 16 << 10, 1 << 20) as u64).saturating_mul(1 << 20);
}

/// Where a read's values go: the window's part inside the file (columns `x`, rows `y` of the
/// level's grid), its first column and row (`from`), its width (in values), the cells it steps
/// by and where in a step's block it takes one (`off`), and the value that means none.
struct Window {
    x: (u32, u32),
    y: (u32, u32),
    from: (u32, u32),
    w: usize,
    step: u32,
    off: u32,
    nodata: Option<f32>,
}

impl Window {
    /// The cell of the level's grid the window's value `i` takes along one axis: `from + i × step
    /// + off`, or the last inside the file (before `end`) when the file's edge cuts its block.
    fn cell(&self, from: u32, end: u32, i: u32) -> u32 {
        from.saturating_add(i.saturating_mul(self.step)).saturating_add(self.off).min(end.saturating_sub(1))
    }

    /// The window's values along one axis whose cells ([`Window::cell`]) lie in `lo..hi`.
    fn picks(&self, from: u32, end: u32, lo: u32, hi: u32) -> std::ops::Range<u32> {
        let start = from.saturating_add(self.off);
        let first = lo.saturating_sub(start).div_ceil(self.step);
        let last = if hi >= end { end.saturating_sub(from).div_ceil(self.step) } else { hi.saturating_sub(start).div_ceil(self.step) };
        first..last.max(first)
    }

    /// Copies band `b` of a decoded chunk into `out` (values, rounded, overflowed): the chunk is a
    /// tile `tw × th` whose first cell is (`tx0`, `ty0`), and only its cells the window takes go.
    fn copy(&self, chunk: &cog::CachedTile, b: usize, (tx0, ty0, tw, th): (u32, u32, u32, u32), out: &mut (Vec<f32>, u64, u64)) {
        let (out, rounded, overflowed) = out;
        let may_round = chunk.may_round(b);
        let columns = self.picks(self.from.0, self.x.1, tx0.max(self.x.0), tx0.saturating_add(tw).min(self.x.1));
        for j in self.picks(self.from.1, self.y.1, ty0.max(self.y.0), ty0.saturating_add(th).min(self.y.1)) {
            let py = self.cell(self.from.1, self.y.1, j);
            for k in columns.clone() {
                let px = self.cell(self.from.0, self.x.1, k);
                let i = (py - ty0) as usize * tw as usize + (px - tx0) as usize;
                let Some(v) = chunk.value(b, i) else { continue };
                // A marked value past `f32`'s range is infinite: left out as no value, and
                // counted apart from those rounded. No-data isn't marked.
                if may_round && chunk.rounded_at(b, i) {
                    if v.is_infinite() { *overflowed += 1 } else { *rounded += 1 }
                }
                if v.is_finite()
                    && Some(v) != self.nodata
                    && let Some(slot) = out.get_mut(j as usize * self.w + k as usize)
                {
                    *slot = v;
                }
            }
        }
    }
}

/// The most bytes one request of a window of a file in strips asks for (#2592): strips that
/// follow one another in the file are read together up to this (a strip larger is read alone).
const STRIP_RUN_BYTES: u64 = 4 << 20;

/// Strips this close in the file are read in one request, with the bytes between them: those a
/// window that steps over strips (`cellSize`) leaves out, when a request costs about as much as
/// reading them from a slow server (#2592).
const STRIP_GAP_BYTES: u64 = 256 << 10;

/// The requests of a window of a file in strips under way at once.
const STRIP_RUNS_AT_ONCE: usize = 8;

/// The chunks of `chunks` (in the order of the file's index) split into runs whose bytes follow
/// one another in the file, or with at most `gap` bytes between two, of at most `max` bytes each
/// (gaps counted) unless a chunk alone is larger: each run (a range of places in `chunks`) is one
/// request. A chunk without bytes is in no run (see [`cog::Layout::absent_value`]).
fn strip_runs(l: &Level, chunks: &[u32], max: u64, gap: u64) -> Vec<std::ops::Range<usize>> {
    let place = |c: u32| Some((*l.offsets.get(c as usize)?, *l.counts.get(c as usize)?));
    let mut runs: Vec<std::ops::Range<usize>> = Vec::new();
    let mut end = None::<(u64, u64)>;
    for (k, &c) in chunks.iter().enumerate() {
        let Some((at, len)) = place(c).filter(|p| p.1 > 0) else { continue };
        match (runs.last_mut(), end) {
            (Some(run), Some((first, next))) if run.end == k && at >= next && at - next <= gap && at.saturating_add(len) - first <= max => {
                run.end = k + 1;
                end = Some((first, at.saturating_add(len)));
            }
            _ => {
                runs.push(k..k + 1);
                end = Some((at, at.saturating_add(len)));
            }
        }
    }
    runs
}

/// A window of a file in strips being read ([`read_strips`]): what doesn't change while it is.
struct StripRead {
    info: Arc<Info>,
    url: String,
    level: usize,
    window: Window,
    /// Each chunk the window takes, with the bands it holds: (place in the values, place in the chunk).
    wanted: BTreeMap<u32, Vec<(usize, usize)>>,
    chunks: Vec<u32>,
    /// The requests: ranges of places in `chunks` ([`strip_runs`]).
    runs: Vec<std::ops::Range<usize>>,
    ceiling: crate::address::Reach,
    /// The request's own (a download's Cancel), carried to each request made later.
    still: Option<crate::cache::Still>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    state: Mutex<StripState>,
}

/// What changes as a window of a file in strips is read.
struct StripState {
    outs: BandsRead,
    /// The next request not yet made, those to make again (the fetch queue dropped them), and how
    /// many are under way.
    next: usize,
    again: Vec<usize>,
    in_flight: usize,
    dropped: usize,
    /// Whether requests are being made: one that answers at once doesn't make more itself.
    making: bool,
    /// Why the read failed (or was stopped), once it has: no request is made after it, and the
    /// read ends with it once those under way have answered, so a read cancelled again and again
    /// doesn't leave requests and their values behind the place it gave back.
    failed: Option<String>,
    /// Taken once the read ends, well or not: later answers then do nothing.
    done: Option<BandsDone>,
}

impl StripState {
    /// Fails the read with `e` (the first failure kept), and ends it if nothing is under way.
    fn fail(&mut self, e: String) -> Option<(BandsDone, String)> {
        let e = self.failed.get_or_insert(e).clone();
        if self.in_flight > 0 {
            return None;
        }
        self.done.take().map(|done| (done, e))
    }
}

impl StripRead {
    fn state(&self) -> std::sync::MutexGuard<'_, StripState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Where request `k`'s bytes start and end in the file, with its chunks.
    fn span(&self, k: usize) -> (&[u32], u64, u64) {
        let l = self.info.layout.levels.get(self.level);
        let place = |c: u32| {
            l.map_or((0, 0), |l| (l.offsets.get(c as usize).copied().unwrap_or(0), l.counts.get(c as usize).copied().unwrap_or(0)))
        };
        let run = self.runs.get(k).and_then(|r| self.chunks.get(r.clone())).unwrap_or_default();
        let (first, last) = (place(run.first().copied().unwrap_or(0)).0, run.last().map_or(0, |&c| place(c).0.saturating_add(place(c).1)));
        (run, first, last)
    }
}

/// [`read_bands_stepped`] for a file in strips (#2592): the strips of the rows the window takes,
/// those that follow one another in the file (or lie within [`STRIP_GAP_BYTES`]) read in requests
/// of up to [`STRIP_RUN_BYTES`], [`STRIP_RUNS_AT_ONCE`] under way at once, and each strip, decoded,
/// copied out to the window's columns as its request answers. One strip is decoded at a time and
/// discarded after copying, so the budget for gathering a tiled window does not apply here. The
/// [`MAX_VALUE_TILES`] bound counts the requests, not the strips.
fn read_strips(
    info: &Arc<Info>,
    url: &str,
    level: usize,
    bands: &[usize],
    window: Window,
    mut outs: BandsRead,
    stop: Arc<std::sync::atomic::AtomicBool>,
    done: BandsDone,
) {
    let planned = (|| -> Result<_, String> {
        info.remote.check()?;
        let l = info.layout.levels.get(level).ok_or("no such overview")?;
        let th = l.tile_height.max(1);
        let mut wanted: BTreeMap<u32, Vec<(usize, usize)>> = BTreeMap::new();
        let (from, end) = (window.from.1, window.y.1);
        let mut strips: Vec<u32> = window.picks(from, end, window.y.0, end).map(|j| window.cell(from, end, j) / th).collect();
        strips.dedup();
        for strip in strips {
            for (i, &b) in bands.iter().enumerate() {
                let (c, at) = info.layout.chunk(l, strip, b).ok_or_else(|| format!("no band {} in strip {strip}", b + 1))?;
                wanted.entry(c).or_default().push((i, at));
            }
        }
        // Those the file leaves out (no bytes, as a tile is) are in no run: 0, or no data where
        // the file has a no-data value.
        let left_out = |c: u32| l.counts.get(c as usize) == Some(&0);
        let fill = info.layout.absent_value();
        if !fill.is_nan() && wanted.keys().any(|&c| left_out(c)) {
            let blank = cog::CachedTile::absent(info.layout.chunk_bands(), l.tile_width.max(1) as usize * th as usize, fill);
            for (&c, places) in wanted.iter().filter(|(c, _)| left_out(**c)) {
                let strip = c % l.tiles().max(1);
                for &(i, b) in places {
                    if let Some(out) = outs.get_mut(i) {
                        window.copy(&blank, b, (0, strip.saturating_mul(th), l.tile_width.max(1), th), out);
                    }
                }
            }
        }
        let chunks: Vec<u32> = wanted.keys().copied().collect();
        let runs = strip_runs(l, &chunks, STRIP_RUN_BYTES, STRIP_GAP_BYTES);
        if runs.len() > MAX_VALUE_TILES {
            return Err(format!("{} reads of the file's strips for one read; at most {MAX_VALUE_TILES}: take a smaller area", runs.len()));
        }
        Ok((wanted, chunks, runs))
    })();
    let (wanted, chunks, runs) = match planned {
        Ok(planned) => planned,
        Err(e) => return done(Err(e)),
    };
    let read = Arc::new(StripRead {
        info: info.clone(),
        url: url.to_string(),
        level,
        window,
        wanted,
        chunks,
        runs,
        ceiling: info.reach.narrow(crate::cache::ceiling_for(url)),
        still: crate::cache::current_still(),
        stop,
        state: Mutex::new(StripState {
            outs,
            next: 0,
            again: Vec::new(),
            in_flight: 0,
            dropped: 0,
            making: false,
            failed: None,
            done: Some(done),
        }),
    });
    make_strip_requests(&read);
}

/// Makes the requests of a window of a file in strips while fewer than [`STRIP_RUNS_AT_ONCE`] are
/// under way, and ends the read once all have answered. An answer that comes at once (from the
/// cache, or a test's fetcher) is taken in place, and this goes on making them.
fn make_strip_requests(strip_read: &Arc<StripRead>) {
    let stopped = |strip_read: &StripRead| message_with_address(&strip_read.url, STOPPED);
    {
        let mut state = strip_read.state();
        if state.making || state.done.is_none() {
            return;
        }
        state.making = true;
    }
    loop {
        let k = {
            let mut state = strip_read.state();
            if state.done.is_none() {
                return;
            }
            // Failed: those under way end it as they answer.
            if state.failed.is_some() {
                state.making = false;
                return;
            }
            let k = if state.in_flight >= STRIP_RUNS_AT_ONCE {
                None
            } else if let Some(k) = state.again.pop() {
                Some(k)
            } else if state.next < strip_read.runs.len() {
                state.next += 1;
                Some(state.next - 1)
            } else {
                None
            };
            match k {
                Some(k) => {
                    state.in_flight += 1;
                    k
                }
                None => {
                    state.making = false;
                    let finished = state.in_flight == 0 && state.again.is_empty() && state.next >= strip_read.runs.len();
                    // The values and the read's end are taken together: another answer that
                    // finds nothing under way then finds the read ended, not its values gone.
                    let ended = if finished { state.done.take().map(|done| (done, std::mem::take(&mut state.outs))) } else { None };
                    drop(state);
                    if let Some((done, outs)) = ended {
                        done(Ok(outs));
                    }
                    return;
                }
            }
        };
        let checked = (|| -> Result<(), String> {
            strip_read.info.remote.check()?;
            if strip_read.stop.load(Ordering::Relaxed) {
                return Err(stopped(strip_read));
            }
            crate::cache::check_still(&strip_read.still)?;
            crate::logins::check(&strip_read.url).map_err(str::to_string)?;
            if !strip_read.ceiling.within(crate::cache::ceiling_for(&strip_read.url)) {
                return Err(REACH_CHANGED.into());
            }
            Ok(())
        })();
        let (run, at, until) = strip_read.span(k);
        let checked = checked.and_then(|()| {
            // Bytes at offset 0 would be the file's header: a broken index, said.
            if at == 0 {
                Err(format!("strip {} of level {} has bytes but no offset", run.first().copied().unwrap_or(0), strip_read.level))
            } else {
                Ok(())
            }
        });
        if let Err(e) = checked {
            // Never asked for: not under way. The read ends once those that are have answered.
            let ended = {
                let mut state = strip_read.state();
                state.making = false;
                state.in_flight = state.in_flight.saturating_sub(1);
                state.fail(e)
            };
            if let Some((done, e)) = ended {
                done(Err(e));
            }
            return;
        }
        let answered = strip_read.clone();
        crate::cache::with_optional_still(strip_read.still.clone(), || {
            read(
                &strip_read.url,
                at,
                until - at,
                strip_read.ceiling,
                strip_read.info.remote.clone(),
                Box::new(move |r| strip_request_answered(&answered, k, r)),
            );
        });
    }
}

/// Request `k` of a window of a file in strips has answered: its strips are decoded and copied
/// out, a dropped one asked for again, and the next requests made.
fn strip_request_answered(strip_read: &Arc<StripRead>, k: usize, r: Result<Vec<u8>, String>) {
    let mut state = strip_read.state();
    if state.done.is_none() {
        return;
    }
    state.in_flight = state.in_flight.saturating_sub(1);
    let taken = (|state: &mut StripState| -> Result<(), String> {
        // The read failed already: this answer is only counted.
        if let Some(e) = &state.failed {
            return Err(e.clone());
        }
        // The address may reach less than when its strips were asked for: not used (#2592).
        if !strip_read.ceiling.within(crate::cache::ceiling_for(&strip_read.url)) {
            return Err(REACH_CHANGED.into());
        }
        let bytes = match r {
            // Dropped by the fetch queue (other reads filled it): asked for again, a delay, until
            // the drops pass `drops_allowed`.
            Err(e) if e == crate::cache::DROPPED => {
                state.dropped += 1;
                if state.dropped > drops_allowed(strip_read.runs.len()) {
                    return Err(format!("the fetch queue dropped its strips {} times (other reads filled it): busy", state.dropped));
                }
                state.again.push(k);
                return Ok(());
            }
            Err(e) => return Err(e),
            Ok(b) => b,
        };
        let l = strip_read.info.layout.levels.get(strip_read.level).ok_or("no such overview")?;
        let th = l.tile_height.max(1);
        let (run, start, _) = strip_read.span(k);
        for &c in run {
            if strip_read.stop.load(Ordering::Relaxed) {
                return Err(message_with_address(&strip_read.url, STOPPED));
            }
            let (at, len) = (l.offsets.get(c as usize).copied().unwrap_or(0), l.counts.get(c as usize).copied().unwrap_or(0));
            let at = (at - start) as usize;
            let own = bytes
                .get(at..at.saturating_add(len as usize))
                .ok_or_else(|| format!("strip {c} of level {} cut short", strip_read.level))?;
            let tile = strip_read.info.decode_chunk(strip_read.level, c, own.to_vec())?;
            let strip = c % l.tiles().max(1);
            for &(i, b) in strip_read.wanted.get(&c).into_iter().flatten() {
                if let Some(out) = state.outs.get_mut(i) {
                    strip_read.window.copy(&tile, b, (0, strip.saturating_mul(th), l.tile_width.max(1), th), out);
                }
            }
        }
        Ok(())
    })(&mut state);
    match taken {
        Ok(()) => {
            drop(state);
            make_strip_requests(strip_read);
        }
        // Failed under the lock that counted this answer: another that answers after it finds the
        // read failed, and can't end it as read with this request's cells left empty. It ends
        // once the last request under way has answered.
        Err(e) => {
            let ended = state.fail(e);
            drop(state);
            if let Some((done, e)) = ended {
                done(Err(e));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    /// A wait hears the Cancel of the run it is in, not only its own flag.
    #[test]
    fn a_wait_ends_when_its_run_is_cancelled() {
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _run = rustgis_data::progress::also_stop_when(cancel.clone());
        let (_tx, rx) = std::sync::mpsc::channel::<()>();
        let own = std::sync::atomic::AtomicBool::new(false);
        assert_eq!(wait_until(&rx, Duration::from_millis(1), &own), Err(false), "too late");
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let asked = Instant::now();
        assert_eq!(wait_until(&rx, Duration::from_secs(120), &own), Err(true));
        assert!(asked.elapsed() < Duration::from_secs(60));
    }

    /// A header read under way at a sign-out was asked for with the login that ended: what it
    /// answers, a refusal too, isn't kept (#5701).
    #[test]
    fn a_header_read_across_a_sign_out_is_not_kept() {
        let _turn = crate::cache::turn();
        let held = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let hold = held.clone();
        crate::cache::set_fetcher(move |_, done| hold.lock().unwrap().push(done));
        let url = "https://signed-out-cog.invalid/image.tif";
        let (tx, rx) = std::sync::mpsc::channel();
        super::with_info(url, Box::new(move |r| tx.send(r.map(|_| ())).unwrap()));
        crate::cache::sign_out();
        for done in std::mem::take(&mut *held.lock().unwrap()) {
            done(Err("http status: 403".into()));
        }
        assert_eq!(rx.recv().unwrap(), Err(crate::cache::DROPPED.to_string()));
        assert!(!super::infos().lock().unwrap().contains_key(url), "the old login's answer was kept");
    }

    fn tagged_fixture(url: &str) -> Arc<Info> {
        let file = cog::example(32, 16);
        crate::cache::set_fetcher_with_origin(move |address, ceiling, done, _| {
            let (a, b) = crate::cache::split_range(&address).1.unwrap();
            done(Ok(crate::cache::Fetched {
                bytes: file[a as usize..((b + 1) as usize).min(file.len())].to_vec(),
                validators: crate::cache::Validators::from_headers(Some("\"one\""), None),
                origin: crate::address::Origin::named(&address).narrow_reach(ceiling),
            }));
        });
        info_blocking(url).unwrap()
    }

    #[test]
    fn wrapped_replacement_refusal_retires_the_predecessor() {
        let _turn = crate::cache::turn();
        for status in [403, 503] {
            let url = "https://wrapped-refusal.example/image.tif";
            let old = tagged_fixture(url);
            let calls = Arc::new(AtomicU64::new(0));
            let requests = calls.clone();
            crate::cache::set_fetcher_with_origin(move |_, _, done, _| {
                requests.fetch_add(1, Ordering::Relaxed);
                done(Err(format!("HTTP {status}")));
            });
            let error = crate::cache::held_to_public(true, || info_blocking(url)).err().unwrap();
            assert!(error.ends_with(&format!("HTTP {status}")));
            assert_eq!(old.remote.check().is_err(), status == 403, "only refusal retires the old cached version");
            assert!(crate::cache::held_to_public(true, || info_blocking(url)).is_err());
            assert_eq!(calls.load(Ordering::Relaxed), 1, "ordinary header backoff is retained");
            forget_file(url);
        }
    }

    #[test]
    fn probe_policy_refusal_is_not_snapshot_fallback() {
        let _turn = crate::cache::turn();
        let url = "https://policy-probe.example/image.tif";
        let old = crate::cache::held_to_public(true, || tagged_fixture(url));
        let expired = Instant::now() - VALID_FOR;
        old.remote.validation.lock().unwrap().checked = Some(expired);
        crate::cache::set_fetcher_with_origin(|_, _, done, _| done(Err("host resolves to this computer or the local network".into())));
        assert!(crate::cache::held_to_public(true, || info_blocking(url)).is_err_and(|e| crate::address::is_refusal(&e)));
        assert_eq!(old.remote.validation.lock().unwrap().checked, Some(expired), "a refusal is not a successful check");
        assert!(
            crate::cache::held_to_public(true, || info(url)).is_err_and(|e| crate::address::is_refusal(&e)),
            "draws also retain the refusal"
        );
        // What has landed doesn't hand the refused header out either.
        assert!(crate::cache::held_to_public(true, || info_landed(url)).is_none(), "a refused header hasn't landed");
        forget_file(url);
    }

    #[test]
    fn probe_retry_after_outlasts_the_freshness_window() {
        let _turn = crate::cache::turn();
        let url = "https://probe-wait.example/image.tif";
        let old = tagged_fixture(url);
        old.remote.validation.lock().unwrap().checked = Some(Instant::now() - VALID_FOR);
        let calls = Arc::new(AtomicU64::new(0));
        let requests = calls.clone();
        crate::cache::set_fetcher_with_origin(move |_, _, done, _| {
            requests.fetch_add(1, Ordering::Relaxed);
            done(Err("HTTP 503 (retry after 60 s)".into()));
        });
        assert!(info_blocking(url).is_ok(), "an ordinary failure retains the cached snapshot");
        // Expire the five-second successful-check window, without waiting for the server's 60 s.
        old.remote.validation.lock().unwrap().checked = Some(Instant::now() - VALID_FOR);
        for _ in 0..20 {
            assert!(info_blocking(url).is_ok());
        }
        assert_eq!(calls.load(Ordering::Relaxed), 1, "Retry-After prevents an early second probe");
        forget_file(url);
    }

    #[test]
    fn detected_replacement_retires_a_cached_old_header() {
        let _turn = crate::cache::turn();
        let file = cog::example(32, 16);
        let tag = Arc::new(Mutex::new("\"one\""));
        let version = tag.clone();
        crate::cache::set_fetcher_with_origin(move |address, ceiling, done, _| {
            let (a, b) = crate::cache::split_range(&address).1.unwrap();
            done(Ok(crate::cache::Fetched {
                bytes: file[a as usize..((b + 1) as usize).min(file.len())].to_vec(),
                validators: crate::cache::Validators::from_headers(Some(*version.lock().unwrap()), None),
                origin: crate::address::Origin::named(&address).narrow_reach(ceiling),
            }));
        });
        let url = "https://retired-holder.example/image.tif";
        let old = info_blocking(url).unwrap();
        let tile = |info| {
            let (tx, rx) = std::sync::mpsc::channel();
            get_tile(info, url.into(), 0, 0, Box::new(move |r| tx.send(r).unwrap()));
            rx.recv().unwrap()
        };
        assert!(tile(old.clone()).is_ok());
        *tag.lock().unwrap() = "\"two\"";
        let _ = crate::cache::held_to_public(true, || info_blocking(url)).unwrap();
        assert!(tile(old).is_err_and(|e| revision_changed(&e)), "known replacement retires old cached tiles without another range");
        forget_file(url);
    }

    #[test]
    fn failed_replacement_preserves_the_previous_version_for_retry() {
        let _turn = crate::cache::turn();
        for same in [false, true] {
            let file = cog::example(32, 16);
            let tag = Arc::new(Mutex::new("\"one\""));
            let version = tag.clone();
            let fail = Arc::new(std::sync::atomic::AtomicBool::new(true));
            let failure = fail.clone();
            crate::cache::set_fetcher_with_origin(move |address, ceiling, done, _| {
                if ceiling == crate::address::Reach::Public && failure.swap(false, Ordering::Relaxed) {
                    done(Err("HTTP 503".into()));
                    return;
                }
                let (a, b) = crate::cache::split_range(&address).1.unwrap();
                done(Ok(crate::cache::Fetched {
                    bytes: file[a as usize..((b + 1) as usize).min(file.len())].to_vec(),
                    validators: crate::cache::Validators::from_headers(Some(*version.lock().unwrap()), None),
                    origin: crate::address::Origin::named(&address).narrow_reach(ceiling),
                }));
            });
            let url = "https://replacement-retry.example/image.tif";
            let old = info_blocking(url).unwrap();
            let epoch = crate::cache::archive_epoch(url);
            assert!(crate::cache::held_to_public(true, || info_blocking(url)).is_err());
            if !same {
                *tag.lock().unwrap() = "\"two\"";
            }
            if let Some(State::Failed(_, at, ..)) = infos().lock().unwrap().get_mut(url) {
                *at = Instant::now() - RETRY;
            }
            let _ = crate::cache::held_to_public(true, || info_blocking(url)).unwrap();
            if same {
                assert_eq!(crate::cache::archive_epoch(url), epoch, "a transient failure must not evict an unchanged version");
            } else {
                assert!(crate::cache::archive_epoch(url) > epoch, "a failure must not hide the old rendered version from retirement");
                assert!(old.remote.check().is_err());
            }
            forget_file(url);
        }
    }

    #[test]
    fn refused_probe_fails_without_refreshing_the_snapshot() {
        let _turn = crate::cache::turn();
        for status in [401, 403] {
            let file = cog::example(32, 16);
            crate::cache::set_fetcher_with_origin(move |address, ceiling, done, _| {
                let (a, b) = crate::cache::split_range(&address).1.unwrap();
                done(Ok(crate::cache::Fetched {
                    bytes: file[a as usize..((b + 1) as usize).min(file.len())].to_vec(),
                    validators: crate::cache::Validators::from_headers(Some("\"one\""), None),
                    origin: crate::address::Origin::named(&address).narrow_reach(ceiling),
                }));
            });
            let url = "https://probe-refused.example/image.tif";
            let old = info_blocking(url).unwrap();
            let expired = Instant::now() - VALID_FOR;
            old.remote.validation.lock().unwrap().checked = Some(expired);
            crate::cache::set_fetcher_with_origin(move |_, _, done, _| done(Err(format!("HTTP {status}"))));
            assert!(
                info_blocking(url).is_err_and(|e| crate::cache::http_status(&e) == Some(status)),
                "server refusal is not a usable cached snapshot"
            );
            assert_eq!(old.remote.validation.lock().unwrap().checked, Some(expired));
            assert!(old.remote.check().is_err());
            assert!(info_landed(url).is_none());
            forget_file(url);
        }
    }

    #[test]
    fn cached_draw_revalidates_once_after_expiry() {
        let _turn = crate::cache::turn();
        let file = cog::example(32, 16);
        let revision = Arc::new(Mutex::new((file, "\"one\"")));
        let version = revision.clone();
        let bad_at = Arc::new(AtomicU64::new(u64::MAX));
        let fail_at = bad_at.clone();
        let failed_requests = Arc::new(AtomicU64::new(0));
        let failures = failed_requests.clone();
        let held = Arc::new(Mutex::new(Vec::<crate::cache::FetchedDone>::new()));
        let hold = held.clone();
        crate::cache::set_fetcher_with_origin(move |address, ceiling, done, _| {
            let (a, b) = crate::cache::split_range(&address).1.unwrap();
            if (a, b) == (0, 0) {
                hold.lock().unwrap().push(done);
                return;
            }
            let version = version.lock().unwrap();
            if a == fail_at.load(Ordering::Relaxed) && version.1 == "\"one\"" {
                failures.fetch_add(1, Ordering::Relaxed);
                done(Err("HTTP 503".into()));
                return;
            }
            done(Ok(crate::cache::Fetched {
                bytes: version.0[a as usize..((b + 1) as usize).min(version.0.len())].to_vec(),
                validators: crate::cache::Validators::from_headers(Some(version.1), None),
                origin: crate::address::Origin::named(&address).narrow_reach(ceiling),
            }));
        });
        let url = "https://cached-draw.example/image.tif";
        let info = info_blocking(url).unwrap();
        bad_at.store(info.layout.levels[0].offsets[1], Ordering::Relaxed);
        let failed_draw = || raster::window(url, 0, (17, 18), (0, 1), &[0], ColorHint::Gray).unwrap();
        assert!(failed_draw().failed);
        assert!(failed_draw().failed);
        assert_eq!(failed_requests.load(Ordering::Relaxed), 1, "unchanged headers retain ordinary backoff");
        let draw = || raster::window(url, 0, (1, 2), (0, 1), &[0], ColorHint::Gray).unwrap();
        assert_eq!(draw().raster.unwrap().bands[0].data, vec![1.]);
        for _ in 0..20 {
            assert!(draw().raster.is_some());
        }
        assert!(held.lock().unwrap().is_empty(), "fresh draws send no probes");
        info.remote.validation.lock().unwrap().checked = Some(Instant::now() - VALID_FOR);
        let cached = (0..20).filter(|_| draw().raster.is_some()).count();
        assert_eq!(held.lock().unwrap().len(), 1, "expired draws share one probe");
        assert_eq!(cached, 20, "cached detail stays visible while validation is pending");
        let done = held.lock().unwrap().pop().unwrap();
        done(Ok(crate::cache::Fetched {
            bytes: vec![0],
            validators: crate::cache::Validators::from_headers(Some("\"one\""), None),
            origin: crate::address::Origin::named(url),
        }));
        assert_eq!(draw().raster.unwrap().bands[0].data, vec![1.]);
        {
            let mut next = revision.lock().unwrap();
            for level in &info.layout.levels {
                for (&at, &len) in level.offsets.iter().zip(&level.counts) {
                    next.0[at as usize..(at + len) as usize].fill(99);
                }
            }
            next.1 = "\"two\"";
        }
        info.remote.validation.lock().unwrap().checked = Some(Instant::now() - VALID_FOR);
        assert_eq!(draw().raster.unwrap().bands[0].data, vec![1.], "pending validation retains cached pixels");
        let done = held.lock().unwrap().pop().unwrap();
        done(Ok(crate::cache::Fetched {
            bytes: vec![0],
            validators: crate::cache::Validators::from_headers(Some("\"two\""), None),
            origin: crate::address::Origin::named(url),
        }));
        assert!(info.remote.check().is_err());
        let _ = draw();
        assert_eq!(draw().raster.unwrap().bands[0].data, vec![99.]);
        let recovered = failed_draw();
        assert!(!recovered.failed, "the replacement must not inherit an old tile's cooldown");
        assert_eq!(recovered.raster.unwrap().bands[0].data, vec![99.]);
        forget_file(url);
    }

    #[test]
    fn old_revision_retires_while_replacement_header_loads() {
        let _turn = crate::cache::turn();
        let file = cog::example(32, 16);
        let requests = Arc::new(AtomicU64::new(0));
        let count = requests.clone();
        let held = Arc::new(Mutex::new(Vec::<crate::cache::FetchedDone>::new()));
        let hold = held.clone();
        crate::cache::set_fetcher_with_origin(move |address, ceiling, done, _| {
            let n = count.fetch_add(1, Ordering::Relaxed);
            if ceiling == crate::address::Reach::Public {
                hold.lock().unwrap().push(done);
                return;
            }
            let (a, b) = crate::cache::split_range(&address).1.unwrap();
            done(Ok(crate::cache::Fetched {
                bytes: file[a as usize..((b + 1) as usize).min(file.len())].to_vec(),
                validators: crate::cache::Validators::from_headers(Some(if n == 0 { "\"one\"" } else { "\"two\"" }), None),
                origin: crate::address::Origin::named(&address).narrow_reach(ceiling),
            }));
        });
        let url = "https://replacement-loading.example/image.tif";
        let old = info_blocking(url).unwrap();
        let epoch = crate::cache::archive_epoch(url);
        assert!(crate::cache::held_to_public(true, || info(url)).unwrap().is_none());
        let at = old.layout.transform.to_world(1.5, 0.5);
        assert!(read_point_blocking(old, url.into(), at).is_err_and(|e| revision_changed(&e)));
        assert!(info_loading(url), "the replacement load remains pending");
        assert!(crate::cache::archive_epoch(url) > epoch, "the old version's completions are excluded immediately");
        let done = held.lock().unwrap().pop().unwrap();
        done(Err("HTTP 503".into()));
        forget_file(url);
    }

    #[test]
    fn same_version_reach_reload_keeps_rendered_revision() {
        let _turn = crate::cache::turn();
        let file = cog::example(32, 16);
        let fetched = Arc::new(AtomicU64::new(0));
        let requests = fetched.clone();
        crate::cache::set_fetcher_with_origin(move |address, ceiling, done, _| {
            requests.fetch_add(1, Ordering::Relaxed);
            let (a, b) = crate::cache::split_range(&address).1.unwrap();
            done(Ok(crate::cache::Fetched {
                bytes: file[a as usize..((b + 1) as usize).min(file.len())].to_vec(),
                validators: crate::cache::Validators::from_headers(Some("\"same\""), None),
                origin: crate::address::Origin::named(&address).narrow_reach(ceiling),
            }));
        });
        let url = "https://same-version-reach.example/image.tif";
        let old = info_blocking(url).unwrap();
        let tile = |info: Arc<Info>, index| {
            let (tx, rx) = std::sync::mpsc::channel();
            get_tile_at(info, url.into(), 0, index, crate::address::Reach::Public, Box::new(move |r| tx.send(r).unwrap()));
            rx.recv().unwrap().unwrap()
        };
        // Public range responses may be reused by both Public and Local readers.
        let first = tile(old.clone(), 0);
        let second = tile(old.clone(), 1);
        assert_eq!(fetched.load(Ordering::Relaxed), 3);
        let epoch = crate::cache::archive_epoch(url);
        let new = crate::cache::held_to_public(true, || info_blocking(url)).unwrap();
        assert!(!Arc::ptr_eq(&old, &new));
        assert_eq!(crate::cache::archive_epoch(url), epoch, "a same-version reach change does not evict rendered tiles");
        assert!(Arc::ptr_eq(&tile(new.clone(), 0), &first), "the first compatible tile is reused");
        assert!(Arc::ptr_eq(&tile(new, 1), &second), "same-version reload reuses compatible tiles");
        assert_eq!(fetched.load(Ordering::Relaxed), 4, "only the replacement header is fetched");
        forget_file(url);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_replacement_during_the_header_read_is_retried() {
        let _turn = crate::cache::turn();
        let file = cog::example(64, 16);
        let calls = Arc::new(AtomicU64::new(0));
        let requests = calls.clone();
        crate::cache::set_fetcher_with_origin(move |address, ceiling, done, _| {
            let n = requests.fetch_add(1, Ordering::Relaxed);
            let (a, b) = crate::cache::split_range(&address).1.unwrap();
            done(Ok(crate::cache::Fetched {
                bytes: if n == 0 { file[..8].to_vec() } else { file[a as usize..((b + 1) as usize).min(file.len())].to_vec() },
                validators: crate::cache::Validators::from_headers(Some(if n == 0 { "\"one\"" } else { "\"two\"" }), None),
                origin: crate::address::Origin::named(&address).narrow_reach(ceiling),
            }));
        });
        let url = "https://header-replacement.example/image.tif";
        assert!(info_blocking(url).is_err_and(|e| e.contains("changed")));
        assert!(info_blocking(url).is_ok(), "replacement header must be read immediately, without a resource cooldown");
        assert_eq!(calls.load(Ordering::Relaxed), 3);
        forget_file(url);
    }

    #[test]
    fn cached_header_validation_is_shared_and_kept_fresh() {
        let _turn = crate::cache::turn();
        let file = cog::example(32, 16);
        crate::cache::set_fetcher_with_origin(move |address, ceiling, done, _| {
            let (a, b) = crate::cache::split_range(&address).1.unwrap();
            done(Ok(crate::cache::Fetched {
                bytes: file[a as usize..((b + 1) as usize).min(file.len())].to_vec(),
                validators: crate::cache::Validators::from_headers(Some("\"one\""), None),
                origin: crate::address::Origin::named(&address).narrow_reach(ceiling),
            }));
        });
        let url = "https://shared-validation.example/image.tif";
        let info = info_blocking(url).unwrap();
        let held = Arc::new(Mutex::new(Vec::<crate::cache::FetchedDone>::new()));
        let hold = held.clone();
        crate::cache::set_fetcher_with_origin(move |_, _, done, _| hold.lock().unwrap().push(done));
        let (tx, rx) = std::sync::mpsc::channel();
        info.remote.validation.lock().unwrap().checked = Some(Instant::now() - VALID_FOR);
        for _ in 0..4 {
            let tx = tx.clone();
            with_info(url, Box::new(move |r| tx.send(r).unwrap()));
        }
        assert_eq!(held.lock().unwrap().len(), 1, "concurrent opens share a probe");
        let done = held.lock().unwrap().pop().unwrap();
        done(Ok(crate::cache::Fetched {
            bytes: vec![0],
            validators: crate::cache::Validators::from_headers(Some("\"one\""), None),
            origin: crate::address::Origin::named(url),
        }));
        for _ in 0..4 {
            assert!(Arc::ptr_eq(&rx.recv().unwrap().unwrap(), &info));
        }
        for _ in 0..20 {
            assert!(Arc::ptr_eq(&info_blocking(url).unwrap(), &info));
        }
        assert!(held.lock().unwrap().is_empty(), "fresh cached opens send no probe");
        info.remote.validation.lock().unwrap().checked = Some(Instant::now() - VALID_FOR);
        with_info(url, Box::new(move |r| tx.send(r).unwrap()));
        let done = held.lock().unwrap().pop().unwrap();
        done(Err("HTTP 503".into()));
        assert!(Arc::ptr_eq(&rx.recv().unwrap().unwrap(), &info), "a failed probe preserves a usable cached snapshot");
        assert!(info_blocking(url).is_ok());
        assert!(held.lock().unwrap().is_empty());
        {
            let mut validation = info.remote.validation.lock().unwrap();
            validation.checked = Some(Instant::now() - VALID_FOR);
            validation.next_probe = None;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        with_info(url, Box::new(move |r| tx.send(r).unwrap()));
        let done = held.lock().unwrap().pop().unwrap();
        done(Ok(crate::cache::Fetched {
            bytes: vec![0],
            validators: crate::cache::Validators::from_headers(Some("\"two\""), None),
            origin: crate::address::Origin::named(url),
        }));
        assert!(rx.recv().unwrap().is_err_and(|error| revision_changed(&error)));
        assert!(info_landed(url).is_none(), "a failed version check retires the header");
        forget_file(url);
    }

    #[test]
    fn remote_ranges_prefer_strong_etags_and_do_not_invent_a_validator() {
        use crate::cache::Validators;
        let headers = |tag, date| Validators::from_headers(tag, date);
        let strong = RemoteRevision::default();
        strong.observe(headers(Some("\"one\""), Some("date one"))).unwrap();
        strong.observe(headers(Some("\"one\""), Some("date two"))).unwrap();
        assert!(strong.observe(headers(Some("\"two\""), Some("date one"))).is_err());
        assert!(strong.observe(headers(Some("\"one\""), Some("date one"))).is_err(), "a retired header stays retired");

        let modified = RemoteRevision::default();
        modified.observe(headers(Some("W/\"one\""), Some("date one"))).unwrap();
        // A strong ETag appearing later does not change which validator the header captured.
        modified.observe(headers(Some("\"two\""), Some("date one"))).unwrap();
        assert!(modified.observe(headers(None, None)).is_err(), "a captured validator cannot disappear");

        let hidden = RemoteRevision::default();
        hidden.observe(headers(None, None)).unwrap();
        hidden.observe(headers(Some("\"one\""), None)).unwrap();
        assert!(!hidden.available(), "no validator on the header means no consistency claim");
        assert!(headers(Some("W/\"one\""), None).etag.is_none());
        assert!(headers(Some("\"one\", \"two\""), None).etag.is_none(), "a list is not a strong entity tag");
    }
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn full_resolution_points_read_all_band_planes_and_mark_precision() {
        let _turn = crate::cache::turn();
        for (planar, wide) in [(false, false), (true, false), (false, true), (true, true)] {
            let file = Arc::new(cog::example_with(&cog::Example { size: 64, tile: 16, bands: 3, planar, wide, ..cog::Example::default() }));
            let bytes = file.clone();
            crate::cache::set_fetcher(move |url, done| {
                let (a, b) = crate::cache::split_range(&url).1.unwrap();
                done(Ok(bytes[a as usize..((b + 1) as usize).min(bytes.len())].to_vec()));
            });
            let url = format!("https://point-reader.example/{planar}-{wide}.tif");
            let info = info_blocking(&url).unwrap();
            let at = info.transformer.to_lonlat(info.layout.transform.to_world(1.5, 0.5)).unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            read_point(info.clone(), url.clone(), at, Box::new(move |answer| tx.send(answer).unwrap()));
            let point = rx.recv_timeout(Duration::from_secs(5)).unwrap().unwrap().unwrap();
            assert_eq!((point.col, point.row), (1, 0));
            assert_eq!(
                point.values,
                if wide { vec![Some(16_777_216.), Some(16_777_228.), Some(16_777_236.)] } else { vec![Some(1.), Some(11.), Some(21.)] }
            );
            assert_eq!(point.rounded, vec![wide; 3]);
            let clean_at = info.transformer.to_lonlat(info.layout.transform.to_world(2.5, 0.5)).unwrap();
            let clean = read_point_blocking(info.clone(), url.clone(), clean_at).unwrap().unwrap();
            assert_eq!(clean.rounded, vec![false; 3]);
            assert!(read_point_blocking(info, url.clone(), Coord::new(0., 0.)).unwrap().is_none());
            forget_file(&url);
        }
        crate::cache::clear_fetcher();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn selected_source_world_band_ignores_another_bands_precision_collision() {
        let _turn = crate::cache::turn();
        for planar in [false, true] {
            let mut bytes = cog::example_with(&cog::Example {
                size: 32,
                tile: 16,
                bands: 3,
                wide: true,
                int8: true,
                planar,
                ..cog::Example::default()
            });
            let ifd = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
            let n = u16::from_le_bytes(bytes[ifd..ifd + 2].try_into().unwrap()) as usize;
            let tag =
                (0..n).map(|i| ifd + 2 + i * 12).find(|i| u16::from_le_bytes(bytes[*i..*i + 2].try_into().unwrap()) == 42113).unwrap();
            let marker = b"16777432\0";
            let at = bytes.len() as u32;
            bytes[tag + 4..tag + 8].copy_from_slice(&(marker.len() as u32).to_le_bytes());
            bytes[tag + 8..tag + 12].copy_from_slice(&at.to_le_bytes());
            bytes.extend_from_slice(marker);
            serve_strips(Arc::new(bytes), Arc::new(AtomicU64::new(u64::MAX)), 0);
            let url = format!("https://point-reader.example/selected-{planar}.tif");
            let info = info_blocking(&url).unwrap();
            let world = info.layout.transform.to_world(1.5, 0.5);
            let at = info.transformer.to_lonlat(world).unwrap();
            assert!(read_point_blocking(info.clone(), url.clone(), at).unwrap_err().contains("f32"));
            let height = read_band_world_blocking(info, url.clone(), world, 0).unwrap().unwrap();
            assert_eq!(height.values, vec![Some(16_777_424.)]);
            assert_eq!(height.rounded, vec![true]);
            forget_file(&url);
        }
        crate::cache::clear_fetcher();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn full_resolution_points_distinguish_no_data_from_values_lost_in_f32() {
        let _turn = crate::cache::turn();
        let mut file = cog::example_with(&cog::Example { size: 32, tile: 16, wide: true, int8: true, ..cog::Example::default() });
        // Replace the example's no-data tag with the exact even Int32 value. Adjacent odd
        // samples round onto it: the decoder marks that loss separately from real no-data.
        let ifd = u32::from_le_bytes(file[4..8].try_into().unwrap()) as usize;
        let n = u16::from_le_bytes(file[ifd..ifd + 2].try_into().unwrap()) as usize;
        let tag = (0..n).map(|i| ifd + 2 + i * 12).find(|i| u16::from_le_bytes(file[*i..*i + 2].try_into().unwrap()) == 42113).unwrap();
        let marker = b"16777424\0";
        let at = file.len() as u32;
        file[tag + 4..tag + 8].copy_from_slice(&(marker.len() as u32).to_le_bytes());
        file[tag + 8..tag + 12].copy_from_slice(&at.to_le_bytes());
        file.extend_from_slice(marker);
        let file = Arc::new(file);
        serve_strips(file, Arc::new(AtomicU64::new(u64::MAX)), 0);
        let url = "https://point-reader.example/precision-no-data.tif";
        let info = info_blocking(url).unwrap();
        let at = |x| info.transformer.to_lonlat(info.layout.transform.to_world(x, 0.5)).unwrap();
        let error = read_point_blocking(info.clone(), url.into(), at(1.5)).unwrap_err();
        assert!(error.contains("f32"), "{error}");
        let missing = read_point_blocking(info.clone(), url.into(), at(2.5)).unwrap().unwrap();
        assert_eq!(missing.values, vec![None]);
        assert_eq!(missing.rounded, vec![false]);
        let clean = read_point_blocking(info.clone(), url.into(), at(4.5)).unwrap().unwrap();
        assert_eq!(clean.values, vec![Some(16_777_426.)]);
        assert_eq!(clean.rounded, vec![false]);
        let area = area::Reader::new(info.clone(), url.into()).unwrap();
        let tile = area.tile_blocking(0).unwrap();
        assert_eq!(tile.raster.value(0, 1, 0), None);
        assert!(tile.rounded_at(0, 1), "a precision collision stays distinguishable from genuine no-data");
        assert_eq!(tile.raster.value(0, 2, 0), None);
        assert!(!tile.rounded_at(0, 2));
        assert_eq!(tile.raster.value(0, 4, 0), Some(16_777_426.));
        assert!(!tile.rounded_at(0, 4));
        forget_file(url);
        crate::cache::clear_fetcher();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn point_identify_retries_only_dropped_headers() {
        let _turn = crate::cache::turn();
        let asked = Arc::new(AtomicU64::new(0));
        let n = asked.clone();
        let bytes = cog::example(32, 16);
        crate::cache::set_fetcher(move |url, done| {
            n.fetch_add(1, Ordering::SeqCst);
            let (a, b) = crate::cache::split_range(&url).1.unwrap();
            done(Ok(bytes[a as usize..((b + 1) as usize).min(bytes.len())].to_vec()));
        });
        let file = "https://point-reader.example/retry.tif";
        let dropped = crate::failure::with_drops("io: Peer disconnected", 5);
        for (why, retries) in [("http status: 503 (retry after 20 s)", false), (dropped.as_str(), true)] {
            forget_file(file);
            infos().lock().unwrap().insert(file.into(), State::Failed(why.into(), Instant::now(), crate::cache::ceiling_for(file), None));
            let answer = point_from_file_blocking(file.into(), Coord::new(0., 0.));
            assert_eq!(answer.is_ok(), retries, "{answer:?}");
            assert_eq!(asked.load(Ordering::SeqCst) > 0, retries);
        }
        forget_file(file);
        crate::cache::clear_fetcher();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn point_identify_strips_local_cube_look() {
        let _turn = crate::cache::turn();
        let path = std::env::temp_dir().join(format!("rustgis-point-cube-{}.tif", std::process::id()));
        std::fs::write(&path, cog::example(32, 16)).unwrap();
        let url = path.display().to_string();
        let info = info_blocking(&url).unwrap();
        let at = info.transformer.to_lonlat(info.layout.transform.to_world(1.5, 0.5)).unwrap();
        let expected = point_from_file_blocking(url.clone(), at).unwrap().unwrap();
        forget_file(&url);
        let actual = point_from_file_blocking(format!("{url}#cube=1"), at);
        forget_file(&url);
        std::fs::remove_file(path).unwrap();
        assert_eq!(actual.unwrap().unwrap(), expected);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn local_strip_windows_keep_their_precision_counts() {
        let _turn = crate::cache::turn();
        let path = std::env::temp_dir().join(format!("rustgis-native-strips-{}.tif", std::process::id()));
        let bytes = cog::example_with(&cog::Example { size: 32, tile: 16, strips: true, wide: true, ..cog::Example::default() });
        std::fs::write(&path, bytes).unwrap();
        let url = path.to_str().unwrap();
        let info = area::info_blocking(url).unwrap();
        assert!(info.layout.strips && info.uses_stored_tiles());
        let read = read_bands_stepped_blocking(&info, url, 0, &[0], (0, 4), (0, 1), 1, Duration::from_secs(5), &Default::default());
        assert_eq!(raster::asked(url, 0), 0);
        forget_file(url);
        std::fs::remove_file(path).unwrap();
        assert_eq!(read.unwrap(), [(vec![16_777_216., 16_777_216., 16_777_218., 16_777_220.], 2, 0)]);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn point_identify_rejects_rewritten_local_file() {
        let _turn = crate::cache::turn();
        for cached in [false, true] {
            let path = std::env::temp_dir().join(format!("rustgis-point-rewrite-{}-{cached}.tif", std::process::id()));
            std::fs::write(&path, cog::example(32, 16)).unwrap();
            let url = path.display().to_string();
            let info = info_blocking(&url).unwrap();
            let at = info.transformer.to_lonlat(info.layout.transform.to_world(1.5, 0.5)).unwrap();
            if cached {
                assert_eq!(read_point_blocking(info.clone(), url.clone(), at).unwrap().unwrap().values, [Some(1.)]);
            }
            std::fs::remove_file(&path).unwrap();
            std::fs::write(&path, cog::example(64, 16)).unwrap();
            let answer = read_point_blocking(info, url.clone(), at);
            forget_file(&url);
            std::fs::remove_file(path).unwrap();
            assert!(answer.is_err_and(|e| e.contains("changed")), "stale header, cached tile: {cached}");
        }
    }

    /// Serves `file` by range to the reads of this test, counting the bytes and requests served;
    /// the first `drops` requests from `from` on are dropped by the fetch queue.
    #[cfg(not(target_arch = "wasm32"))]
    fn serve_strips(file: Arc<Vec<u8>>, from: Arc<AtomicU64>, drops: u64) -> (Arc<AtomicU64>, Arc<AtomicU64>) {
        let (bytes, asked) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let (counted, requests, dropped) = (bytes.clone(), asked.clone(), AtomicU64::new(0));
        crate::cache::set_fetcher(move |url, done| {
            let (a, b) = crate::cache::split_range(&url).1.unwrap();
            requests.fetch_add(1, Ordering::SeqCst);
            if a >= from.load(Ordering::SeqCst) && dropped.fetch_add(1, Ordering::SeqCst) < drops {
                done(Err(crate::cache::DROPPED.into()));
                return;
            }
            let range = file.get(a as usize..((b + 1) as usize).min(file.len())).unwrap_or_default().to_vec();
            counted.fetch_add(range.len() as u64, Ordering::SeqCst);
            done(Ok(range));
        });
        (bytes, asked)
    }

    /// A window of a GeoTIFF in strips (#2592) is read by range, only its rows' strips, those that
    /// follow one another in one request; the map doesn't draw the file in place (it is read whole
    /// for that, as before).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_window_of_a_geotiff_in_strips_reads_its_rows_by_range() {
        let _turn = crate::cache::turn();
        let file = Arc::new(cog::example_strips(300, 200, 2));
        let from = Arc::new(AtomicU64::new(u64::MAX));
        let (bytes, asked) = serve_strips(file.clone(), from, 0);
        let url = "https://strips-cog.invalid/scene.tif";
        let never = std::sync::atomic::AtomicBool::new(false);
        let e = super::info_until(url, &never).err().unwrap_or_default();
        assert_eq!(e, format!("{NOT_COG}: a GeoTIFF in strips is read whole"));
        assert_eq!(super::probe_blocking(url), Ok(false), "drawn from the file read whole");
        let info = super::window_info_until(url, &never).unwrap();
        assert!(info.layout.strips && info.layout.levels[0].tiles() == 100, "a strip a tile");
        assert!(super::info(url).is_err_and(|e| e.contains(NOT_COG)) && super::info_landed(url).is_none(), "not drawn in place");
        let (header, headers) = (bytes.load(Ordering::SeqCst), asked.load(Ordering::SeqCst));
        // Columns 40–89 and rows 51–100: the 26 strips of rows 50–101.
        let values = super::read_values_blocking(&info, url, 0, 0, (40, 90), (51, 101)).unwrap();
        assert_eq!(values.len(), 50 * 50);
        for (i, v) in values.iter().enumerate() {
            let (x, y) = (40 + i as i32 % 50, 51 + i as i32 / 50);
            assert_eq!(*v, (7 * x - 3 * y) as f32, "cell ({x}, {y})");
        }
        let full = &info.layout.levels[0];
        let strips: u64 = full.counts[25..51].iter().sum();
        assert_eq!(bytes.load(Ordering::SeqCst) - header, strips, "only the window's strips are read");
        assert_eq!(asked.load(Ordering::SeqCst) - headers, 1, "in one request");
        assert!(strips < file.len() as u64 / 3);
        crate::cache::clear_fetcher();
        super::forget_file(url);
    }

    /// The callback read of a window ([`super::read_bands_stepped`], the browser's, #3881) gives
    /// the same values and counts as the blocking one, which waits on it: for a file in strips and
    /// a tiled one, a window inside the file, one stepped and one reaching past its edge. A read
    /// stopped before it starts asks for nothing and ends with [`super::STOPPED`].
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_callback_read_of_a_window_gives_what_the_blocking_one_does() {
        let _turn = crate::cache::turn();
        let never = std::sync::atomic::AtomicBool::new(false);
        let wait = Duration::from_secs(120);
        let by_callback = |info: &Arc<super::Info>, url: &str, cols: (u32, u32), rows: (u32, u32), step: u32| {
            let (tx, rx) = std::sync::mpsc::channel();
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            super::read_bands_stepped(info, url, 0, &[0], cols, rows, step, stop, Box::new(move |r| tx.send(r).unwrap_or_default()));
            rx.recv_timeout(wait).expect("the callback is called")
        };
        let bits = |read: &super::BandsRead| {
            read.iter().map(|(v, r, o)| (v.iter().map(|x| x.to_bits()).collect::<Vec<_>>(), *r, *o)).collect::<Vec<_>>()
        };
        let windows = [((40, 90), (51, 101), 1), ((10, 50), (20, 61), 4), ((280, 320), (190, 230), 1)];
        let strips = Arc::new(cog::example_strips(300, 200, 2));
        serve_strips(strips, Arc::new(AtomicU64::new(u64::MAX)), 0);
        let url = "https://strips-cog.invalid/callback.tif";
        let info = super::window_info_until(url, &never).unwrap();
        assert!(info.layout.strips);
        for (cols, rows, step) in windows {
            let blocking = super::read_bands_stepped_blocking(&info, url, 0, &[0], cols, rows, step, wait, &never).unwrap();
            let called = by_callback(&info, url, cols, rows, step).unwrap();
            assert_eq!(bits(&called), bits(&blocking), "strips: {cols:?} {rows:?} step {step}");
        }
        super::forget_file(url);
        let tiled = Arc::new(cog::example(512, 128));
        serve_strips(tiled, Arc::new(AtomicU64::new(u64::MAX)), 0);
        let url = "https://tiled-cog.invalid/callback.tif";
        let info = super::info_until(url, &never).unwrap();
        assert!(!info.layout.strips);
        for (cols, rows, step) in [((3, 300), (5, 250), 1), ((3, 300), (5, 250), 5), ((480, 540), (0, 64), 1)] {
            let blocking = super::read_bands_stepped_blocking(&info, url, 0, &[0], cols, rows, step, wait, &never).unwrap();
            let called = by_callback(&info, url, cols, rows, step).unwrap();
            assert_eq!(bits(&called), bits(&blocking), "tiled: {cols:?} {rows:?} step {step}");
        }
        // Stopped before it starts: nothing asked for, and said so.
        let (tx, rx) = std::sync::mpsc::channel();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(true));
        super::read_bands_stepped(&info, url, 0, &[0], (0, 64), (0, 64), 1, stop, Box::new(move |r| tx.send(r).unwrap_or_default()));
        let e = rx.recv_timeout(wait).unwrap().unwrap_err();
        assert!(e.contains(super::STOPPED), "{e}");
        crate::cache::clear_fetcher();
        super::forget_file(url);
    }

    /// A strip the file leaves out (a sparse file's: no offset, no bytes) is read as 0 in a window,
    /// the file giving no no-data value, as GDAL reads it, and isn't asked for (#2761).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_strip_a_sparse_file_leaves_out_is_0_in_a_window() {
        let _turn = crate::cache::turn();
        let mut file = cog::example_strips(300, 200, 2);
        // Strip 30 (rows 60 and 61) left out: its offset and byte count set to 0.
        let at32 = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as usize;
        assert_eq!(&file[..4], b"II*\0", "a little-endian classic TIFF");
        let ifd = at32(&file, 4);
        for e in (0..u16::from_le_bytes([file[ifd], file[ifd + 1]]) as usize).map(|i| ifd + 2 + 12 * i) {
            if [273u16, 279].contains(&u16::from_le_bytes([file[e], file[e + 1]])) {
                let size = if file[e + 2] == 3 { 2 } else { 4 };
                let table = at32(&file, e + 8);
                file[table + 30 * size..table + 31 * size].fill(0);
            }
        }
        let (_, asked) = serve_strips(Arc::new(file), Arc::new(AtomicU64::new(u64::MAX)), 0);
        let url = "https://sparse-strips.invalid/scene.tif";
        let never = std::sync::atomic::AtomicBool::new(false);
        let info = super::window_info_until(url, &never).unwrap();
        assert_eq!(info.layout.nodata, None);
        let before = asked.load(Ordering::SeqCst);
        let values = super::read_values_blocking(&info, url, 0, 0, (40, 90), (51, 101)).unwrap();
        for (i, v) in values.iter().enumerate() {
            let (x, y) = (40 + i as i32 % 50, 51 + i as i32 / 50);
            let want = if (60..62).contains(&y) { 0.0 } else { (7 * x - 3 * y) as f32 };
            assert_eq!(*v, want, "cell ({x}, {y})");
        }
        assert_eq!(asked.load(Ordering::SeqCst) - before, 2, "the strips before it and after it, not it");
        let before_sparse = asked.load(Ordering::SeqCst);
        assert_eq!(super::read_values_blocking(&info, url, 0, 0, (40, 42), (60, 62)).unwrap(), vec![0.; 4]);
        assert_eq!(asked.load(Ordering::SeqCst), before_sparse, "an active sparse window makes no request");
        info.remote.retire(REMOTE_CHANGED);
        assert!(
            super::read_values_blocking(&info, url, 0, 0, (40, 42), (60, 62)).is_err_and(|e| revision_changed(&e)),
            "retired sparse windows must fail too"
        );
        assert_eq!(asked.load(Ordering::SeqCst), before_sparse);
        crate::cache::clear_fetcher();
        super::forget_file(url);
    }

    /// A window of more strips than the tiles one read takes ([`super::MAX_VALUE_TILES`]) is read
    /// in a few requests, one the fetch queue dropped asked for again; strips that don't follow
    /// one another, or past [`super::STRIP_RUN_BYTES`], are runs of their own, and empty ones
    /// none.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_strips_of_a_window_are_read_in_a_few_requests() {
        let _turn = crate::cache::turn();
        let file = Arc::new(cog::example_strips(4, 5000, 1));
        let from = Arc::new(AtomicU64::new(u64::MAX));
        let (_, asked) = serve_strips(file, from.clone(), 1);
        let url = "https://strips-cog.invalid/rows.tif";
        let info = super::window_info_until(url, &std::sync::atomic::AtomicBool::new(false)).unwrap();
        let l = &info.layout.levels[0];
        assert_eq!(l.tiles(), 5000);
        from.store(l.offsets[0], Ordering::SeqCst);
        let headers = asked.load(Ordering::SeqCst);
        let values = super::read_values_blocking(&info, url, 0, 0, (1, 3), (0, 5000)).unwrap();
        for (i, v) in values.iter().enumerate() {
            let (x, y) = (1 + i as i32 % 2, i as i32 / 2);
            assert_eq!(*v, (7 * x - 3 * y) as f32, "cell ({x}, {y})");
        }
        assert_eq!(asked.load(Ordering::SeqCst) - headers, 2, "one request, dropped once and asked again");
        crate::cache::clear_fetcher();
        super::forget_file(url);
        // Strips 0–1 follow one another, 2 is empty, 3 lies apart, 4–6 pass 12 bytes together.
        let mut l = l.clone();
        (l.offsets, l.counts) = (vec![100, 104, 0, 200, 300, 306, 312], vec![4, 4, 0, 6, 6, 6, 6]);
        assert_eq!(super::strip_runs(&l, &[0, 1, 2, 3, 4, 5, 6], 12, 0), vec![0..2, 3..4, 4..6, 6..7]);
        assert_eq!(super::strip_runs(&l, &[3], 2, 0), vec![0..1], "a strip larger than a run is read alone");
        // Strip 3 lies 92 bytes past 1, and 4 lies 94 past 3: a gap of 92 joins the first two, 94
        // all; an empty strip still ends a run.
        assert_eq!(super::strip_runs(&l, &[0, 1, 3, 4], 1000, 91), vec![0..2, 2..3, 3..4]);
        assert_eq!(super::strip_runs(&l, &[0, 1, 3, 4], 1000, 92), vec![0..3, 3..4]);
        assert_eq!(super::strip_runs(&l, &[0, 1, 2, 3, 4, 5, 6], 1000, 94), vec![0..2, 3..7]);
    }

    /// A window read stepping over the file's cells takes the cell in the middle of each block, or
    /// the last in the file of a block its edge cuts: a file in strips only the strips of those
    /// rows, those close together in one request; a tiled file's tiles whole, the same cells.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_stepped_window_takes_a_cell_a_block() {
        let _turn = crate::cache::turn();
        let never = std::sync::atomic::AtomicBool::new(false);
        let file = Arc::new(cog::example_strips(300, 200, 1));
        let (bytes, asked) = serve_strips(file, Arc::new(AtomicU64::new(u64::MAX)), 0);
        let url = "https://strips-cog.invalid/stepped.tif";
        let info = super::window_info_until(url, &never).unwrap();
        let (header, headers) = (bytes.load(Ordering::SeqCst), asked.load(Ordering::SeqCst));
        // Columns 10–49 and rows 20–60 in blocks of 4: 10 × 11 values, the last row's block cut
        // to its first cell (row 60), the others taking their second (11, 15…; 21, 25…).
        let wait = Duration::from_secs(120);
        let mut read = super::read_bands_stepped_blocking(&info, url, 0, &[0], (10, 50), (20, 61), 4, wait, &never).unwrap();
        let values = read.pop().unwrap().0;
        assert_eq!(values.len(), 10 * 11);
        for (k, v) in values.iter().enumerate() {
            let (x, y) = (11 + 4 * (k as i32 % 10), (21 + 4 * (k as i32 / 10)).min(60));
            assert_eq!(*v, (7 * x - 3 * y) as f32, "value {k}: cell ({x}, {y})");
        }
        let l = &info.layout.levels[0];
        let span = l.offsets[60] + l.counts[60] - l.offsets[21];
        assert_eq!(bytes.load(Ordering::SeqCst) - header, span, "strips 21 to 60, the gaps between them read too");
        assert_eq!(asked.load(Ordering::SeqCst) - headers, 1, "in one request");
        super::forget_file(url);
        let tiled = Arc::new(cog::example(512, 128));
        serve_strips(tiled, Arc::new(AtomicU64::new(u64::MAX)), 0);
        let url = "https://tiled-cog.invalid/stepped.tif";
        let info = super::info_until(url, &never).unwrap();
        let full = super::read_values_blocking(&info, url, 0, 0, (3, 300), (5, 250)).unwrap();
        let mut read = super::read_bands_stepped_blocking(&info, url, 0, &[0], (3, 300), (5, 250), 5, wait, &never).unwrap();
        let stepped = read.pop().unwrap().0;
        assert_eq!(stepped.len(), 60 * 49);
        for (k, v) in stepped.iter().enumerate() {
            let (x, y) = ((2 + 5 * (k % 60)).min(296), (2 + 5 * (k / 60)).min(244));
            assert_eq!(v.to_bits(), full[y * 297 + x].to_bits(), "value {k}");
        }
        crate::cache::clear_fetcher();
        super::forget_file(url);
    }

    /// A data cube's GeoTIFF in strips (#2592) is drawn in place: a map tile from the strips of
    /// its rows, read by range and kept, its stretch from strips spread down the image. Any other
    /// address of it is refused, as a file the map reads whole.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_data_cubes_geotiff_in_strips_is_drawn_from_its_strips() {
        let _turn = crate::cache::turn();
        let file = Arc::new(cog::example_strips(300, 200, 1));
        let (bytes, _) = serve_strips(file.clone(), Arc::new(AtomicU64::new(u64::MAX)), 0);
        let url = "https://strips-cog.invalid/cube.tif";
        let cube = format!("{url}#cube=1");
        assert_eq!(super::probe_blocking(url), Ok(false), "a single file is read whole");
        assert_eq!(super::probe_blocking(&cube), Ok(true), "a cube's is drawn in place");
        // Map tile 6/33/23 (5.6° to 11.3° E, 41° to 45.1° N) over the file's south-west.
        let tile = |address: &str| {
            let (tx, rx) = std::sync::mpsc::channel();
            super::fetch(&format!("cog:6/33/23@{address}"), Box::new(move |r| tx.send(r).unwrap_or_default()));
            rx.recv_timeout(Duration::from_secs(20)).unwrap()
        };
        assert!(tile(url).is_err_and(|e| e.contains(NOT_COG)), "not drawn as a single file");
        let before = bytes.load(Ordering::SeqCst);
        assert!(!tile(&cube).unwrap().is_empty(), "drawn");
        let read = bytes.load(Ordering::SeqCst) - before;
        assert!(read > 0 && read < file.len() as u64 * 2 / 3, "{read} bytes of {}", file.len());
        let kept = bytes.load(Ordering::SeqCst);
        assert!(!tile(&cube).unwrap().is_empty());
        assert_eq!(bytes.load(Ordering::SeqCst), kept, "drawn again from the strips kept");
        // The values run from −597 to 2093: not the type's full range.
        let info = super::info(&cube).unwrap().unwrap();
        let stretch = info.stretch.lock().unwrap().values().next().cloned().unwrap();
        assert!(stretch[0].0 > -1000.0 && stretch[0].1 < 2200.0, "{stretch:?}");
        crate::cache::clear_fetcher();
        super::forget_file(url);
    }

    /// A data cube's scene in strips in UTM, its rows at an angle to the map's, drawn by a map tile
    /// far coarser than its cells (#2592): the tile takes one strip in so many, not a strip a
    /// pixel, so it stays within the strips a map tile reads.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_map_tile_far_coarser_than_a_scene_in_strips_takes_one_strip_in_so_many() {
        let _turn = crate::cache::turn();
        // 2,000 × 2,000 cells of 30 m, a row a strip: 60 km a side.
        let file = Arc::new(cog::example_strips_utm(2000, 2000, 1));
        serve_strips(file, Arc::new(AtomicU64::new(u64::MAX)), 0);
        let cube = "https://strips-cog.invalid/utm.tif#cube=1";
        let info = super::window_info_until(cube, &std::sync::atomic::AtomicBool::new(false)).unwrap();
        // The zoom-7 map tile (about 300 km a side, 39 rows a pixel) holding the scene's middle.
        let [w, s, e, n] = info.bounds;
        let (lon, lat) = ((w + e) / 2.0, ((s + n) / 2.0).to_radians());
        let x = ((lon + 180.0) / 360.0 * 128.0) as u32;
        let y = ((1.0 - (lat.tan() + 1.0 / lat.cos()).ln() / std::f64::consts::PI) / 2.0 * 128.0) as u32;
        let (tx, rx) = std::sync::mpsc::channel();
        super::fetch(&format!("cog:7/{x}/{y}@{cube}"), Box::new(move |r| tx.send(r).unwrap_or_default()));
        let drawn = rx.recv_timeout(Duration::from_secs(60)).unwrap();
        assert!(drawn.as_ref().is_ok_and(|t| !t.is_empty()), "drawn at zoom 7 ({x}, {y}): {:?}", drawn.err());
        crate::cache::clear_fetcher();
        super::forget_file(cube);
    }

    /// The stretch of a data cube's file in wide, tall strips (#2592) reads only as many strips as
    /// half the tiles' budget holds, the bound a map tile's strips keep, not 16 whatever their size.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_stretch_of_large_strips_reads_what_half_the_budget_holds() {
        let _turn = crate::cache::turn();
        // 16 strips of 2,560 × 1,024 cells: 2.6 million values each, 42 million in all.
        let file = Arc::new(cog::example_strips(2560, 16 * 1024, 1024));
        let (_, asked) = serve_strips(file, Arc::new(AtomicU64::new(u64::MAX)), 0);
        let cube = "https://strips-cog.invalid/wide.tif#cube=1";
        let info = super::window_info_until(cube, &std::sync::atomic::AtomicBool::new(false)).unwrap();
        let before = asked.load(Ordering::SeqCst);
        let (tx, rx) = std::sync::mpsc::channel();
        super::with_stretch(info, split(cube).0.into(), Look::default(), Box::new(move |r| tx.send(r).unwrap_or_default()));
        assert!(rx.recv_timeout(Duration::from_secs(120)).unwrap().is_ok());
        let (read, fit) = (asked.load(Ordering::SeqCst) - before, BUDGET / 2 / (2560 * 1024));
        assert!(read as usize <= fit, "{read} strips read for the stretch; half the budget holds {fit}");
        crate::cache::clear_fetcher();
        super::forget_file(cube);
    }

    /// A data cube's file in strips whose bands are stored apart (planar) is bounded by every band
    /// it reads, not one: its stretch reads no more strips of its three than half the tiles'
    /// budget holds, and a map tile whose strips of the three pass it is refused (#2592).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_bounds_of_a_planar_file_in_strips_count_every_band_read() {
        let _turn = crate::cache::turn();
        // 4,096 × 4,096 signed bytes in three planes, strips of 256 rows: 16 a band, 1 million
        // values each.
        let example = cog::Example {
            size: 4096,
            tile: 256,
            bands: 3,
            planar: true,
            photometric: 2,
            int8: true,
            strips: true,
            ..cog::Example::default()
        };
        let file = Arc::new(cog::example_with(&example));
        let (_, asked) = serve_strips(file, Arc::new(AtomicU64::new(u64::MAX)), 0);
        let cube = "https://strips-cog.invalid/planar.tif#cube=1";
        let info = super::window_info_until(cube, &std::sync::atomic::AtomicBool::new(false)).unwrap();
        assert!(info.layout.strips && info.layout.planar && info.layout.levels[0].tiles() == 16);
        let before = asked.load(Ordering::SeqCst);
        let (tx, rx) = std::sync::mpsc::channel();
        super::with_stretch(info.clone(), split(cube).0.into(), Look::default(), Box::new(move |r| tx.send(r).unwrap_or_default()));
        assert!(rx.recv_timeout(Duration::from_secs(120)).unwrap().is_ok());
        let read = (asked.load(Ordering::SeqCst) - before) as usize * 4096 * 256;
        assert!(read <= BUDGET / 2, "the stretch read {read} values; half the budget is {}", BUDGET / 2);
        // The zoom-6 map tile over the whole image: its 16 strips of three bands, 50 million values.
        let [w, s, e, n] = info.bounds;
        let (lon, lat) = ((w + e) / 2.0, ((s + n) / 2.0).to_radians());
        let x = ((lon + 180.0) / 360.0 * 64.0) as u32;
        let y = ((1.0 - (lat.tan() + 1.0 / lat.cos()).ln() / std::f64::consts::PI) / 2.0 * 64.0) as u32;
        let (tx, rx) = std::sync::mpsc::channel();
        super::fetch(&format!("cog:6/{x}/{y}@{cube}"), Box::new(move |r| tx.send(r).unwrap_or_default()));
        let drawn = rx.recv_timeout(Duration::from_secs(120)).unwrap();
        assert!(drawn.as_ref().is_err_and(|e| e.contains("too wide to draw in place")), "{:?}", drawn.map(|t| t.len()));
        crate::cache::clear_fetcher();
        super::forget_file(cube);
    }

    /// A row's block (`locate`, #2592): its middle row, within the file, a block as large as a
    /// malformed file's height allows included.
    #[test]
    fn a_rows_block_is_its_middle_row_within_the_file() {
        assert_eq!((super::block_row(7, 1, 10), super::block_row(7, 4, 10), super::block_row(9, 4, 10)), (7, 6, 9));
        // The block from 3,000,000,000: its middle (4,500,000,000) is past `u32`, so the file's last row.
        assert_eq!(super::block_row(u32::MAX - 1, 3_000_000_000, u32::MAX), u32::MAX - 1);
    }

    /// A read of strips stopped before it starts asks for none, and one whose address may reach
    /// less once its strips are under way fails with [`super::REACH_CHANGED`], as a tile does.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_read_of_strips_stops_and_keeps_to_its_reach() {
        let _turn = crate::cache::turn();
        let file = Arc::new(cog::example_strips(300, 200, 2));
        let held = Arc::new(Mutex::new(Vec::<(String, Done)>::new()));
        let (hold, (asked, came)) = (held.clone(), std::sync::mpsc::channel());
        crate::cache::set_fetcher(move |url, done| {
            hold.lock().unwrap().push((url, done));
            asked.send(()).unwrap_or_default();
        });
        let drain = || {
            let pending = std::mem::take(&mut *held.lock().unwrap());
            for (url, done) in pending {
                let (a, b) = crate::cache::split_range(&url).1.unwrap();
                done(Ok(file[a as usize..((b + 1) as usize).min(file.len())].to_vec()));
            }
        };
        let url = "https://strips-reach.example/scene.tif";
        let (tx, rx) = std::sync::mpsc::channel();
        with_any_info(url, Box::new(move |r| tx.send(r).unwrap()));
        let info = loop {
            drain();
            if let Ok(r) = rx.try_recv() {
                break r.unwrap();
            }
        };
        let stop = std::sync::atomic::AtomicBool::new(true);
        let e = super::read_values_counted_blocking(&info, url, 0, 0, (0, 300), (0, 200), &stop).unwrap_err();
        assert!(e.contains(STOPPED), "{e}");
        assert!(held.lock().unwrap().is_empty(), "no strip asked for");
        while came.try_recv().is_ok() {}
        let reader = std::thread::Builder::new().spawn({
            let info = info.clone();
            move || super::read_values_blocking(&info, url, 0, 0, (0, 300), (0, 200))
        });
        let reader = reader.unwrap();
        // The strips asked for, the address is restricted before they land.
        came.recv().unwrap();
        crate::cache::restrict_to_public(url);
        drain();
        assert_eq!(reader.join().unwrap().err().as_deref(), Some(super::REACH_CHANGED));
        crate::cache::clear_fetcher();
        forget_file(url);
    }

    /// Two callers share cached bytes, but a joining callback never borrows the loader's
    /// lifetime. Both metadata-to-overview and tile-to-next-tile run the real range reader;
    /// a retired loader also leaves no successful header or raw tile for later callers.
    #[test]
    fn permission_policy_shared_cog_waiters_keep_their_own_lifetime() {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        let _turn = crate::cache::turn();
        let _alarm = crate::cache::alarm_turn();
        let file = Arc::new(cog::example(512, 128));
        let held = Arc::new(Mutex::new(Vec::<(String, Done)>::new()));
        let hold = held.clone();
        crate::cache::set_fetcher(move |url, done| hold.lock().unwrap().push((url, done)));
        let drain = || {
            let mut sent = 0;
            loop {
                let pending = std::mem::take(&mut *held.lock().unwrap());
                if pending.is_empty() {
                    return sent;
                }
                for (url, done) in pending {
                    sent += 1;
                    assert!(sent < 100, "bounded overview fixture");
                    let (_, range) = crate::cache::split_range(&url);
                    let (a, b) = range.unwrap();
                    done(Ok(file[a as usize..((b + 1) as usize).min(file.len())].to_vec()));
                }
            }
        };
        let mut failures = Vec::new();
        for revoke in [false, true] {
            let url = format!("https://shared-cog.invalid/{revoke}.tif");
            let (loaded, info_result) = std::sync::mpsc::channel();
            with_info(&url, Box::new(move |r| loaded.send(r).unwrap()));
            assert_eq!(held.lock().unwrap().len(), 1, "first caller holds the header");
            let live = Arc::new(AtomicBool::new(true));
            let flag = live.clone();
            let still: crate::cache::Still = Arc::new(move || flag.load(SeqCst));
            let (done, result) = std::sync::mpsc::channel();
            crate::cache::with_still(still.clone(), || raster::overview(&url, Box::new(move |r| done.send(r).unwrap())));
            live.store(!revoke, SeqCst);
            let sent = drain();
            let info = info_result.recv().unwrap().unwrap();
            let r = result.recv().unwrap();
            if revoke {
                if r.is_ok() || sent != 1 {
                    failures.push(format!("revoked metadata waiter succeeded or fetched {sent} ranges"));
                }
            } else {
                assert!(r.is_ok() && sent > 1, "live overview needs real tile ranges: {sent}");
            }
            // A different tile starts under User; the bounded joiner's successful callback
            // would ask for a second tile. It must receive refusal before doing so.
            let (first, first_result) = std::sync::mpsc::channel();
            get_tile(info.clone(), url.clone(), 0, 0, Box::new(move |r| first.send(r).unwrap()));
            live.store(true, SeqCst);
            let (done, result) = std::sync::mpsc::channel();
            let (i, u) = (info.clone(), url.clone());
            crate::cache::with_still(still.clone(), || {
                get_tile(
                    i.clone(),
                    u.clone(),
                    0,
                    0,
                    Box::new(move |r| match r {
                        Ok(_) => get_tile(i, u, 0, 1, Box::new(move |r| done.send(r).unwrap())),
                        Err(e) => done.send(Err(e)).unwrap(),
                    }),
                );
            });
            live.store(!revoke, SeqCst);
            drain();
            assert!(first_result.recv().unwrap().is_ok());
            if result.recv().unwrap().is_ok() == revoke {
                failures.push(format!("tile joiner did not respect revoke={revoke}"));
            }
            // Ready hits are an entry point too, even without another network request.
            live.store(false, SeqCst);
            let (done, result) = std::sync::mpsc::channel();
            crate::cache::with_still(still.clone(), || get_tile(info.clone(), url.clone(), 0, 0, Box::new(move |r| done.send(r).unwrap())));
            if result.recv().unwrap().is_ok() {
                failures.push("revoked ready tile was delivered".into());
            }
            // A retired statistics read must not delay a later caller's stretch for a minute.
            forget_file(&url);
            let look = Look { aef: true, ..Default::default() };
            let (done, result) = std::sync::mpsc::channel();
            live.store(true, SeqCst);
            crate::cache::with_still(still, || {
                with_stretch(info.clone(), url.clone(), look.clone(), Box::new(move |r| done.send(r).unwrap()))
            });
            assert!(!held.lock().unwrap().is_empty(), "the stretch starts a real range read");
            live.store(false, SeqCst);
            drain();
            assert!(result.recv().unwrap().is_err());
            if !info.stretch_failed.lock().unwrap().is_empty() {
                failures.push("a revoked stretch left a shared retry delay".into());
            }
            let (done, result) = std::sync::mpsc::channel();
            let key = (info.colour(&look), look.aef);
            with_stretch(info.clone(), url, look, Box::new(move |r| done.send(r).unwrap()));
            drain();
            assert!(result.recv().unwrap().is_ok());
            // Valid raw samples may already be shared; a computed stretch is kept, whereas
            // a recent failure's placeholder would return without storing this look's key.
            if !info.stretch.lock().unwrap().contains_key(&key) {
                failures.push("a live stretch caller received the cancelled read's fallback".into());
            }
        }
        let url = "https://shared-cog.invalid/retired-loader.tif";
        let live = Arc::new(AtomicBool::new(true));
        let flag = live.clone();
        let still: crate::cache::Still = Arc::new(move || flag.load(SeqCst));
        let (done, result) = std::sync::mpsc::channel();
        crate::cache::with_still(still.clone(), || with_info(url, Box::new(move |r| done.send(r).unwrap())));
        live.store(false, SeqCst);
        drain();
        assert!(result.recv().unwrap().is_err());
        if infos().lock().unwrap().contains_key(url) {
            failures.push("a retired loader cached a successful header".into());
            forget_file(url);
        }
        let (done, result) = std::sync::mpsc::channel();
        with_info(url, Box::new(move |r| done.send(r).unwrap()));
        drain();
        let info = result.recv().unwrap().unwrap();
        live.store(true, SeqCst);
        let (done, result) = std::sync::mpsc::channel();
        crate::cache::with_still(still, || get_tile(info.clone(), url.into(), 0, 0, Box::new(move |r| done.send(r).unwrap())));
        live.store(false, SeqCst);
        drain();
        assert!(result.recv().unwrap().is_err());
        if tiles().lock().unwrap().map.contains_key(&(url.into(), 0, 0)) {
            failures.push("a retired loader cached successful raw samples".into());
            forget_file(url);
        }
        let (done, result) = std::sync::mpsc::channel();
        get_tile(info, url.into(), 0, 0, Box::new(move |r| done.send(r).unwrap()));
        assert!(drain() > 0, "the live caller reads fresh raw samples");
        assert!(result.recv().unwrap().is_ok());
        assert!(failures.is_empty(), "{failures:?}");
    }

    /// A palette image's own look colours its values by the table the header keeps apart from its
    /// colour hint (`Layout::palette`), with no stretch read or kept; a look of its bands doesn't.
    #[test]
    fn a_palette_images_own_look_has_its_table() {
        use rustgis_data::raster::cog::{Parse, Sparse, example, layout};
        use std::sync::{Arc, Mutex};
        let Ok(Parse::Done(mut layout)) = layout(&Sparse::default().with(0, example(64, 16))) else { panic!("not a COG") };
        layout.palette = Some(vec![[1, 2, 3, 255]; 256]);
        let transformer = layout.crs.transformer().unwrap();
        let info = Arc::new(super::Info {
            id: next_header(),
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
            revision: OnceLock::new(),
            #[cfg(not(target_arch = "wasm32"))]
            kept_for_local_layer: Default::default(),
        });
        let own = super::Look::default();
        assert_eq!(info.palette(&own).map(<[[u8; 4]]>::len), Some(256));
        assert!(info.palette(&super::Look { bands: vec![0], ..super::Look::default() }).is_none());
        let (tx, rx) = std::sync::mpsc::channel();
        super::with_stretch(info.clone(), "test://palette.tif".into(), own.clone(), Box::new(move |r| tx.send(r).unwrap_or_default()));
        let stretch = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("answered at once").unwrap();
        assert_eq!(stretch, vec![(0.0, 255.0)]);
        assert!(info.stretch_for(&own).is_none(), "kept, which a look of its bands would take for its own");
    }

    /// A colour image's stretch leaves out the cells its alpha band hides (#1810): an RGBA
    /// Float32 COG whose see-through half holds −3.4e38, as an export from before #1759 wrote it,
    /// is stretched over its opaque half, black cells and all.
    #[test]
    fn a_stretch_leaves_out_what_the_alpha_band_hides() {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let _turn = crate::cache::turn();
        let _alarm = crate::cache::alarm_turn();
        let (w, h) = (512usize, 512usize);
        let n = w * h;
        // The top half opaque, 10 to 209 and black in its first column; the bottom see-through.
        let colour: Vec<f32> = (0..n)
            .map(|i| {
                if i >= n / 2 {
                    -3.4e38
                } else if i % w == 0 {
                    0.0
                } else {
                    (10 + i % 200) as f32
                }
            })
            .collect();
        let alpha: Vec<f32> = (0..n).map(|i| if i >= n / 2 { 0.0 } else { 1.0 }).collect();
        let gt = GeoTransform { origin_x: 500_000.0, origin_y: 4_800_000.0, pixel_width: 10.0, pixel_height: -10.0 };
        let utm = Crs::from_epsg(32611).unwrap();
        let bands = vec![colour.clone(), colour.clone(), colour, alpha];
        let r = Raster::new("rgba", w as u32, h as u32, bands, gt, utm, None, ColorHint::Rgb { alpha: true }, "Float32").unwrap();
        let file = Arc::new(rustgis_data::raster::cogwrite::write(&r, 0).unwrap());
        let held = Arc::new(Mutex::new(Vec::<(String, Done)>::new()));
        let hold = held.clone();
        crate::cache::set_fetcher(move |url, done| hold.lock().unwrap().push((url, done)));
        let drain = || {
            for _ in 0..100 {
                let pending = std::mem::take(&mut *held.lock().unwrap());
                if pending.is_empty() {
                    return;
                }
                for (url, done) in pending {
                    let (a, b) = crate::cache::split_range(&url).1.unwrap();
                    done(Ok(file[a as usize..((b + 1) as usize).min(file.len())].to_vec()));
                }
            }
            panic!("bounded reads");
        };
        let url = "https://see-through.invalid/rgba.tif".to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        with_info(&url, Box::new(move |r| tx.send(r).unwrap()));
        drain();
        let info = rx.recv().unwrap().unwrap();
        assert_eq!(info.alpha, Some(3));
        let (tx, rx) = std::sync::mpsc::channel();
        with_stretch(info, url.clone(), Look::default(), Box::new(move |r| tx.send(r).unwrap()));
        drain();
        let stretch = rx.recv().unwrap().unwrap();
        assert_eq!(stretch.len(), 3);
        assert!(stretch.iter().all(|(lo, hi)| (0.0..=209.0).contains(lo) && (0.0..=209.0).contains(hi) && lo < hi), "{stretch:?}");
        forget_file(&url);
    }

    /// A header for the joint read's tests ([`super::fetch_all_with`]), whose tiles a stand-in gets.
    fn gather_info() -> std::sync::Arc<super::Info> {
        info_of(|_| {})
    }

    /// The header of a small tiled file, its layout changed by `change`, read from nowhere.
    fn info_of(change: impl FnOnce(&mut rustgis_data::raster::cog::Layout)) -> std::sync::Arc<super::Info> {
        info_from(rustgis_data::raster::cog::example(64, 16), change)
    }

    /// The header of the file `bytes`, its layout changed by `change`, read from nowhere.
    fn info_from(bytes: Vec<u8>, change: impl FnOnce(&mut rustgis_data::raster::cog::Layout)) -> std::sync::Arc<super::Info> {
        use rustgis_data::raster::cog::{Parse, Sparse, layout};
        use std::sync::{Arc, Mutex};
        let Ok(Parse::Done(mut layout)) = layout(&Sparse::default().with(0, bytes)) else { panic!("not a COG") };
        change(&mut layout);
        let transformer = layout.crs.transformer().unwrap();
        Arc::new(super::Info {
            id: next_header(),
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
            revision: OnceLock::new(),
            #[cfg(not(target_arch = "wasm32"))]
            kept_for_local_layer: Default::default(),
        })
    }

    /// A window narrow enough for the limits on values and tiles, across tiles too large to hold
    /// decoded at once, is refused before any tile is asked for, saying what to do (#3928).
    #[test]
    fn a_window_whose_tiles_wont_fit_decoded_is_refused_first() {
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Mutex};
        let side = 32768;
        let info = info_of(|l| {
            if let Some(level) = l.levels.get_mut(0) {
                *level = rustgis_data::raster::cog::Level {
                    ifd: level.ifd,
                    width: 3 * side,
                    height: 2 * side,
                    tile_width: side,
                    tile_height: side,
                    native_sample_bytes: level.native_sample_bytes,
                    offsets: vec![8; 6],
                    counts: vec![1; 6],
                };
            }
        });
        // 20 rows and 32,780 columns, across six tiles of 32,768 × 32,768: 24 GiB decoded.
        let (cols, rows) = ((side - 8, 2 * side + 4), (side - 8, side + 12));
        let r = Arc::new(Mutex::new(None));
        let put = r.clone();
        super::read_bands_stepped(
            &info,
            "test://huge-tiles.tif",
            0,
            &[0],
            cols,
            rows,
            1,
            Arc::new(AtomicBool::new(false)),
            Box::new(move |read| *put.lock().unwrap() = Some(read.map(|_| ()))),
        );
        let e = r.lock().unwrap().take().expect("refused at once, before any tile is asked for").unwrap_err();
        assert!(e.contains("6 tiles of 32768 × 32768") && e.contains("take a smaller box or a larger cellSize"), "{e}");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn bulk_read_budgets_native_float64_tiles() {
        // Set the memory budget in a child so concurrent tests keep their own settings.
        const CHILD: &str = "RUSTGIS_TEST_NATIVE_BULK_READ_BUDGET";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "cog::tests::bulk_read_budgets_native_float64_tiles"])
                .env(CHILD, "1")
                .env(rustgis_data::memory::OVERRIDE, (4_u64 << 30).to_string())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success(), "{stdout}{}", String::from_utf8_lossy(&output.stderr));
            assert!(stdout.contains("1 passed"), "{stdout}");
            return;
        }
        assert_eq!(decoded_budget(), 1 << 30);
        let path = std::env::temp_dir().join(format!("rustgis-cog-bulk-float64-{}.tif", std::process::id()));
        let bytes = cog::example_with(&cog::Example { size: 64, tile: 16, bands: 4, huge: true, ..cog::Example::default() });
        std::fs::write(&path, &bytes).unwrap();
        let url = path.to_str().unwrap();
        let info = area::info_blocking(url).unwrap();
        let bands = [0, 1, 2, 3];
        let read =
            read_bands_stepped_blocking(&info, url, 1, &bands, (0, 1), (0, 2), 1, Duration::from_secs(5), &Default::default()).unwrap();
        assert_eq!(read[0].0, vec![0., 2.], "the small Float64 overview reads successfully");

        let wide = info_from(bytes, |layout| {
            // Model 64 full tiles along a one-column read without allocating gigabytes of data.
            let level = &mut layout.levels[1];
            assert_eq!(level.native_sample_bytes, 8);
            (level.width, level.height, level.tile_width, level.tile_height) = (1024, 64 * 1024, 1024, 1024);
            level.offsets.resize(64, level.offsets[0]);
            level.counts.resize(64, level.counts[0]);
        });
        wide.revision.set(info.revision.get().unwrap().clone()).unwrap();
        forget_file(url);
        std::fs::remove_file(&path).unwrap();

        assert!(plan_bands(&wide, 1, &bands, (0, 1), (0, 31 * 1024), 1).is_ok(), "31 Float64 tiles fit");
        assert!(plan_bands(&wide, 1, &bands, (0, 1), (0, 64 * 1024), 1).is_err(), "64 Float64 tiles exceed the bulk-read budget");
        let (tx, rx) = std::sync::mpsc::channel();
        read_bands_stepped(
            &wide,
            url,
            1,
            &bands,
            (0, 1),
            (0, 64 * 1024),
            1,
            Arc::default(),
            Box::new(move |r| tx.send(r).unwrap_or_default()),
        );
        let error = rx.try_recv().expect("refused before requesting any tiles").unwrap_err();
        assert!(error.contains("64 tiles of 1024 × 1024") && error.contains("take a smaller box or a larger cellSize"), "{error}");
    }

    /// A read of strips stopped (or failed) while several of its requests are under way ends once
    /// the last of them has answered, asking for nothing more meanwhile: the place it holds isn't
    /// given back while its requests and their values are still about (#3928).
    #[test]
    fn a_stopped_read_of_strips_ends_once_its_requests_have_answered() {
        use std::sync::atomic::AtomicBool;
        let _turn = crate::cache::turn();
        // 64 strips of a row, each a megabyte from the next: a request each.
        let info = info_from(cog::example_strips(16, 64, 1), |l| {
            if let Some(level) = l.levels.get_mut(0) {
                for (i, at) in level.offsets.iter_mut().enumerate() {
                    *at = (i as u64 + 1) << 20;
                }
            }
        });
        let held = Arc::new(Mutex::new(Vec::<(String, Done)>::new()));
        let hold = held.clone();
        crate::cache::set_fetcher(move |url, done| hold.lock().unwrap().push((url, done)));
        let answer = |(url, done): (String, Done)| {
            let (a, b) = crate::cache::split_range(&url).1.unwrap();
            done(Ok(vec![0; (b + 1 - a) as usize]));
        };
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        super::read_bands_stepped(
            &info,
            "https://strips-stopped.example/rows.tif",
            0,
            &[0],
            (0, 16),
            (0, 64),
            1,
            stop.clone(),
            Box::new(move |r| tx.send(r.map(|_| ())).unwrap_or_default()),
        );
        let asked = std::mem::take(&mut *held.lock().unwrap());
        assert_eq!(asked.len(), super::STRIP_RUNS_AT_ONCE, "as many as are under way at once");
        stop.store(true, Ordering::Relaxed);
        let last = asked.len() - 1;
        for (i, request) in asked.into_iter().enumerate() {
            answer(request);
            assert!(held.lock().unwrap().is_empty(), "nothing more asked for once stopped");
            if i < last {
                assert!(rx.try_recv().is_err(), "not ended while {} requests are under way", last - i);
            }
        }
        let e = rx.try_recv().expect("ended with the last answer").unwrap_err();
        assert!(e.contains(STOPPED), "{e}");
        crate::cache::clear_fetcher();
    }

    #[test]
    fn a_stopped_joint_read_asks_for_no_more_tiles() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};
        type Answer = Box<dyn FnOnce(Result<super::Bands, String>) + Send>;
        let held: Arc<Mutex<Vec<Answer>>> = Arc::default();
        let asked = Arc::new(AtomicUsize::new(0));
        let (h, a) = (held.clone(), asked.clone());
        // Tiles asked for are held, unanswered, until the test answers them.
        let get: super::GetTile = Arc::new(move |_: Arc<super::Info>, _: String, _: usize, _: u32, done: Answer| {
            a.fetch_add(1, Ordering::Relaxed);
            h.lock().unwrap().push(done);
        });
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let wanted: Vec<u32> = (0..(super::AT_ONCE as u32 + 44)).collect();
        super::fetch_all_with(
            get,
            gather_info(),
            "test://stopped.tif".into(),
            0,
            wanted,
            Some({
                let stop = stop.clone();
                Arc::new(move || stop.load(Ordering::Relaxed))
            }),
            Box::new(move |r| tx.send(r).unwrap_or_default()),
        );
        assert_eq!(asked.load(Ordering::Relaxed), super::AT_ONCE, "as many as are under way at once");
        stop.store(true, Ordering::Relaxed);
        // Each answer frees a place, which a read not stopped would fill.
        let answers = std::mem::take(&mut *held.lock().unwrap());
        for answer in answers {
            answer(Err(crate::cache::DROPPED.into()));
        }
        assert_eq!(asked.load(Ordering::Relaxed), super::AT_ONCE, "nothing more asked for once stopped");
        let e = rx.recv_timeout(std::time::Duration::from_secs(10)).expect("the read ended").map(|_| ()).unwrap_err();
        assert!(e.contains(super::STOPPED), "{e}");
    }

    /// A joint read whose tiles the fetch queue keeps dropping ends, saying so, rather than
    /// asking without end: within eight drops a tile (64 at least).
    #[test]
    fn a_read_the_queue_keeps_dropping_ends() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let info = gather_info();
        let asked = Arc::new(AtomicUsize::new(0));
        let a = asked.clone();
        let get: super::GetTile = Arc::new(
            move |_: Arc<super::Info>, _: String, _: usize, _: u32, done: Box<dyn FnOnce(Result<super::Bands, String>) + Send>| {
                a.fetch_add(1, Ordering::Relaxed);
                done(Err(crate::cache::DROPPED.into()));
            },
        );
        let (tx, rx) = std::sync::mpsc::channel();
        let wanted: Vec<u32> = (0..16).collect();
        super::fetch_all_with(get, info, "test://dropping.tif".into(), 0, wanted, None, Box::new(move |r| tx.send(r).unwrap_or_default()));
        let r = rx.recv_timeout(std::time::Duration::from_secs(10)).expect("the read ended");
        let e = r.map(|_| ()).unwrap_err();
        // Eight drops a tile, then the read fails on the next; the rest of that batch isn't counted.
        assert!(e.contains("dropped its tiles 129 times"), "{e}");
        let asked = asked.load(Ordering::Relaxed);
        assert!((129..=129 + 15).contains(&asked), "{asked}");
        assert_eq!((super::drops_allowed(1), super::drops_allowed(16), super::drops_allowed(4096)), (64, 128, 32768));
    }

    #[test]
    fn announced_header_lengths_and_types() {
        use super::{HEAD, header_length, named_tiff, not_tiff_type};
        assert_eq!(header_length(Some(8192)), 8192);
        assert_eq!(header_length(None), HEAD);
        assert_eq!(header_length(Some(4)), HEAD, "too short for a TIFF header");
        assert_eq!(header_length(Some(u64::MAX)), crate::cache::MAX_BYTES as u64, "bounded as any read");
        for t in ["application/json", "application/geo+json; charset=utf-8", "text/html", "application/xml", "TEXT/PLAIN"] {
            assert!(not_tiff_type(t), "{t}");
        }
        for t in ["image/tiff", "image/tiff; application=geotiff", "application/octet-stream", ""] {
            assert!(!not_tiff_type(t), "{t}");
        }
        assert!(named_tiff("https://x.org/a/scene.TIF?sig=1") && !named_tiff("https://x.org/a/geotiff?f=tif"));
    }

    use super::*;

    #[test]
    fn tile_addresses() {
        assert_eq!(template("https://x.org/a.tif"), "cog:{z}/{x}/{y}@https://x.org/a.tif");
        assert_eq!(parse_url("cog:3/2/1@https://x.org/a.tif"), Some((3, 2, 1, "https://x.org/a.tif".into())));
        assert!(parse_url("cog:99/0/0@x").is_none() && parse_url("cog:1/0/0@").is_none() && !is_tile("pmtiles:1/0/0@x"));
    }

    #[test]
    fn stretch_read_from_an_overview_large_enough() {
        let file = rustgis_data::raster::cog::example(1024, 64);
        let rustgis_data::raster::cog::Parse::Done(l) = cog::layout(&Sparse::default().with(0, file)).unwrap() else { panic!() };
        // Overviews down to 64 pixels: the 256-pixel one is read.
        assert_eq!(l.levels.last().map(|l| l.width), Some(64));
        assert_eq!(l.levels[stats_level(&l.levels)].width, 256);
        // A long strip (a WorldView image 44 626 × 353 888 pixels, in tiles of 256): its overview
        // 349 pixels wide is 22 tiles, too many; the one 175 wide, 6 tiles, still a quarter of a
        // million pixels, is read.
        let level = |width: u32, height: u32| Level {
            ifd: 0,
            width,
            height,
            tile_width: 256,
            tile_height: 256,
            native_sample_bytes: 1,
            offsets: Vec::new(),
            counts: Vec::new(),
        };
        let strip: Vec<Level> = [(44_626, 353_888), (5579, 44_236), (698, 5530), (349, 2765), (175, 1383), (88, 692)]
            .into_iter()
            .map(|(w, h)| level(w, h))
            .collect();
        assert_eq!(strip[stats_level(&strip)].width, 175);
        // Only small ones: the finest of them; none: the coarsest.
        assert_eq!(stats_level(&[level(4096, 4096), level(200, 200), level(100, 100)]), 1);
        assert_eq!(stats_level(&[level(8192, 8192), level(4096, 4096)]), 1);
        assert_eq!(stats_level(&[]), 0);
    }

    /// Reads `file`'s layout as [`load`] and [`step`] do, a range at a time: the layout, how many
    /// reads past the first it took and the bytes held, or the reads made when it gave up.
    fn layout_by_ranges(file: &[u8]) -> Result<(Box<Layout>, usize, u64), usize> {
        layout_by_parts(&[(0, file)])
    }

    /// The same for a file that is only these parts, `(where it starts, its bytes)`: the rest is
    /// a hole no read comes back from (a server asked past the file's end), without writing it.
    /// Positions stay `u64`, as they are on wasm32.
    fn layout_by_parts(parts: &[(u64, &[u8])]) -> Result<(Box<Layout>, usize, u64), usize> {
        let part = |a: u64, len: u64| -> Vec<u8> {
            let Some((at, bytes)) = parts.iter().find(|(at, bytes)| *at <= a && a.saturating_sub(*at) < bytes.len() as u64) else {
                return Vec::new();
            };
            let from = usize::try_from(a.saturating_sub(*at)).unwrap_or(usize::MAX);
            let to = usize::try_from(a.saturating_sub(*at).saturating_add(len)).unwrap_or(usize::MAX).min(bytes.len());
            bytes.get(from..to).unwrap_or_default().to_vec()
        };
        let mut have = Sparse::default().with(0, part(0, HEAD));
        let mut rounds = 0;
        loop {
            match cog::layout(&have) {
                Ok(Parse::Done(layout)) => return Ok((layout, rounds, have.held())),
                Ok(Parse::Need(a, b)) => {
                    let len = header_read(&have, a, b, rounds).ok_or(rounds)?;
                    let more = part(a, len);
                    // An empty read past the end of a file whose length isn't known: read again
                    // knowing it, as `step` does (once).
                    have = if more.is_empty() && !have.len_known() { have.with_len(a) } else { have.with(a, more) };
                    rounds += 1;
                }
                other => panic!("{other:?}"),
            }
        }
    }

    /// GDAL's metadata tag pointing past the end of a file whose length isn't known: the empty
    /// read that comes back gives the length, as in [`step`], and the layout is read with the tag
    /// left out and said.
    #[test]
    fn a_tag_past_the_end_of_a_file_of_unknown_length_is_left_out() {
        use rustgis_data::raster::cog::{Example, example_with};
        let mut bad = example_with(&Example { size: 512, tile: 256, classes: true, ..Example::default() });
        let n = usize::from(u16::from_le_bytes([bad[8], bad[9]]));
        let len = u32::try_from(bad.len()).unwrap();
        let entry = (0..n).map(|k| 10 + k * 12).find(|&e| bad[e..e + 2] == [0x80, 0xA4]).unwrap();
        bad[entry + 8..entry + 12].copy_from_slice(&(len + 1000).to_le_bytes());
        let (l, ..) = layout_by_ranges(&bad).expect("read");
        let said: Vec<&str> = l.lost.texts().chain(l.described.iter().flat_map(|d| d.lost.texts())).collect();
        assert!(said.iter().any(|x| x.contains("band and class names and wavelengths are left out")), "{said:?}");
    }

    /// The header alone of a tiled GeoTIFF, `side` pixels a side in 256-pixel tiles, laid out as
    /// MapBiomas's: the tiles' byte counts and offsets right after the IFD, its georeferencing
    /// after them. The tiles themselves aren't there.
    fn big_index(side: u32) -> Vec<u8> {
        index_at(side, 8)
    }

    /// [`big_index`] with its IFD, and what follows it, meant to sit from byte `ifd_at` of the
    /// file: the vector is the 8-byte header, then those bytes, which a test places at `ifd_at`.
    fn index_at(side: u32, ifd_at: u32) -> Vec<u8> {
        let n = side.div_ceil(256).pow(2);
        let counts_at = ifd_at + 2 + 12 * 14 + 4;
        let offsets_at = counts_at + 4 * n;
        let scale_at = offsets_at + 4 * n;
        let (tie_at, keys_at) = (scale_at + 24, scale_at + 72);
        // (tag, type, count, value or where the values are); 3 short, 4 long, 12 double.
        let entries: [(u16, u16, u32, u32); 14] = [
            (256, 4, 1, side),
            (257, 4, 1, side),
            (258, 3, 1, 8),
            (259, 3, 1, 1),
            (262, 3, 1, 1),
            (277, 3, 1, 1),
            (284, 3, 1, 1),
            (322, 3, 1, 256),
            (323, 3, 1, 256),
            (324, 4, n, offsets_at),
            (325, 4, n, counts_at),
            (33550, 12, 3, scale_at),
            (33922, 12, 6, tie_at),
            (34735, 3, 12, keys_at),
        ];
        let mut out = b"II*\0".to_vec();
        out.extend(ifd_at.to_le_bytes());
        out.extend(14u16.to_le_bytes());
        for (tag, kind, count, value) in entries {
            out.extend(tag.to_le_bytes());
            out.extend(kind.to_le_bytes());
            out.extend(count.to_le_bytes());
            out.extend(value.to_le_bytes());
        }
        out.extend(0u32.to_le_bytes());
        let data_at = keys_at + 24;
        out.extend((0..n).flat_map(|_| 1u32.to_le_bytes()));
        out.extend((0..n).flat_map(|i| (data_at + i).to_le_bytes()));
        let px = 1.0 / 3600.0;
        out.extend([px, px, 0.0, 0.0, 0.0, 0.0, -74.0, 6.0, 0.0].iter().flat_map(|v: &f64| v.to_le_bytes()));
        out.extend([1u16, 1, 0, 2, 1024, 0, 1, 2, 2048, 0, 1, 4326].iter().flat_map(|v| v.to_le_bytes()));
        out
    }

    /// A tile index of 3.9 MB (490,000 tiles) is read within the rounds allowed: the decoder asks
    /// for 512 bytes at a time, and steps of a fixed 256 KB stopped at about 3 MB.
    #[test]
    fn a_large_tile_index_is_read_in_a_few_rounds() {
        let file = big_index(700 * 256);
        let (layout, rounds, held) = layout_by_ranges(&file).unwrap_or_else(|r| panic!("gave up after {r} reads"));
        assert_eq!(layout.levels.len(), 1);
        assert_eq!(layout.levels[0].offsets.len(), 490_000);
        assert_eq!(layout.levels[0].width, 179_200);
        assert_eq!((layout.transform.origin_x, layout.transform.origin_y), (-74., 6.));
        assert!(rounds <= 6, "{rounds} reads");
        // No byte is read twice: a read stops where a part already read starts.
        assert!(held <= file.len() as u64, "{held} bytes held of a {}-byte header", file.len());
        // A cloud-optimised file's header is in its first read, as before.
        assert_eq!(layout_by_ranges(&rustgis_data::raster::cog::example(1024, 64)).map(|(_, r, _)| r), Ok(0));
        // A read stops at the header's cap, however large the step has grown.
        let near = Sparse::default().with(0, vec![0; cog::MAX_HEADER as usize - 1000]);
        assert_eq!(header_read(&near, cog::MAX_HEADER, cog::MAX_HEADER + 512, 8), Some(1000));
        assert_eq!(header_read(&near, cog::MAX_HEADER, cog::MAX_HEADER + 1001, 8), None, "more than is left");
        assert_eq!(header_read(&near.with(cog::MAX_HEADER, vec![0; 1000]), cog::MAX_HEADER + 1000, cog::MAX_HEADER + 1512, 9), None);
    }

    /// A tiled GeoTIFF written as OpenGeoHub's GEDTM30 layers are: the IFD and its tile index after
    /// the image data, past 2 GiB. Only its header and that part exist here, the rest is a hole.
    #[test]
    fn a_header_past_2_gib_is_read_as_a_part_of_its_own() {
        let at = 3u32 << 30;
        let file = index_at(400 * 256, at);
        let (layout, rounds, held) =
            layout_by_parts(&[(0, &file[..8]), (u64::from(at), &file[8..])]).unwrap_or_else(|r| panic!("gave up after {r} reads"));
        assert_eq!(layout.levels.len(), 1);
        assert_eq!(layout.levels[0].offsets.len(), 160_000);
        assert_eq!(layout.levels[0].width, 102_400);
        // The IFD and its tile index, then nothing more: 4 reads after the first measured, well under the 12 allowed.
        assert!(rounds <= 6, "{rounds} reads");
        // Only what the header holds is read, not the 3 GiB before it.
        assert!(held <= file.len() as u64, "{held} bytes held of a {}-byte header", file.len());
        // The same layout where the IFD is at the start, for the same file.
        let near = layout_by_ranges(&big_index(400 * 256)).expect("read");
        assert_eq!(near.0.levels[0].offsets.len(), layout.levels[0].offsets.len());
    }

    /// Where a read starts doesn't limit it (a BigTIFF's offset, 340 GB), the bytes and the rounds
    /// do; a position no range request can name is refused, not overflowed.
    #[test]
    fn a_far_part_is_bounded_and_never_overflows() {
        let have = Sparse::default().with(0, vec![0; 64]);
        let far = 340_229_032_000;
        assert_eq!(header_read(&have, far, far + 512, 0), Some(STEP));
        assert_eq!(header_read(&have, MAX_AT, MAX_AT + 512, 0), Some(STEP));
        assert_eq!(header_read(&have, MAX_AT + 1, MAX_AT + 513, 0), None);
        assert_eq!(header_read(&have, u64::MAX - 8, u64::MAX, 0), None);
        assert_eq!(header_read(&have, far, far + 512, MAX_ROUNDS), None, "the rounds are still counted");
        let full = Sparse::default().with(0, vec![0; usize::try_from(cog::MAX_HEADER).unwrap_or_default()]);
        assert_eq!(header_read(&full, far, far + 512, 0), None, "so are the bytes held");
        // A read stops where a part already read starts.
        assert_eq!(header_read(&have.with(far + 1000, vec![0; 8]), far, far + 512, 0), Some(1000));
    }

    /// An IFD past the end of a file whose length is known is an error after one more read, not a
    /// loop or a panic.
    #[test]
    fn an_offset_past_the_end_is_an_error() {
        let file = index_at(256, 3 << 30);
        let have = Sparse::default().with_len(8).with(0, file[..8].to_vec());
        assert!(cog::layout(&have).is_err());
        // A file whose length isn't known: the first read past it finds the end, then the same.
        let have = Sparse::default().with(0, file[..8].to_vec());
        let Ok(Parse::Need(a, _)) = cog::layout(&have) else { panic!("asked for the IFD") };
        assert_eq!(a, 3 << 30);
        assert!(cog::layout(&have.with_len(a)).is_err());
    }

    #[test]
    fn looks_in_addresses() {
        let u = "https://x.org/a.tiff";
        let look = Look { bands: vec![1, 16, 9], range: Some((-0.3, 0.3)), aef: true, cube: false, scaled: false };
        let shown = with_look(u, &look);
        assert_eq!(shown, "https://x.org/a.tiff#bands=2,17,10&range=-0.3,0.3&dequantize=aef");
        assert_eq!(split(&shown), (u, look));
        // Another look replaces it; the file's own adds nothing.
        assert_eq!(with_look(&shown, &Look::default()), u);
        // A template keeps the look, so each look's map tiles are their own.
        let (_, _, _, archive) = parse_url(&template(&shown).replace("{z}/{x}/{y}", "1/0/0")).unwrap();
        assert_eq!(split(&archive).0, u);
        // Anything else after `#` is part of the address; bad looks are no looks.
        for bad in ["#page=2", "#bands=0,1,2", "#bands=1,2,3,4", "#range=1,1", "#range=x,1", "#bands=99999999999", "#bands="] {
            let a = format!("{u}{bad}");
            assert_eq!(split(&a), (a.as_str(), Look::default()), "{bad}");
        }
        assert!((shown_value(127.5, true) - 1.0).abs() < 1e-6 && (shown_value(-63.75, true) + 0.25).abs() < 1e-6);
        assert_eq!(shown_value(-5.0, false), -5.0);
        // Values in physical units (#3955): kept with the rest of the look.
        let scaled = Look { range: Some((0.0, 10.0)), cube: true, scaled: true, ..Look::default() };
        let shown = with_look(u, &scaled);
        assert_eq!(shown, "https://x.org/a.tiff#range=0,10&cube=1&scaled=1");
        assert_eq!(split(&shown), (u, scaled));
        assert!(!split(&format!("{u}#scaled=0")).1.scaled);
    }

    /// A look in physical units (#3955) draws a file whose band 1 is scaled by `scale`: its values
    /// put through the scale as they are read from the stored tiles, before the stretch. A range
    /// in physical units draws as the same range in stored units does, a stretch read from the
    /// file draws alike in either, and a stored range taken as physical doesn't. A negative scale
    /// draws the values the other way round. Embeddings are dequantised from their stored values.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_scaled_look_draws_values_in_physical_units() {
        let _turn = crate::cache::turn();
        let draw = |scale: f64, looks: &[&str]| -> Vec<Vec<u8>> {
            let path = std::env::temp_dir().join(format!("rustgis-scaled-look-{}-{scale}.tif", std::process::id()));
            let e = cog::Example { size: 64, tile: 32, scaled: true, scale: Some(scale), ..cog::Example::default() };
            std::fs::write(&path, cog::example_with(&e)).unwrap();
            let url = path.display().to_string();
            let info = info_blocking(&url).unwrap();
            let [w, s, e, n] = info.bounds;
            let (z, lat) = (info.max_zoom, ((s + n) / 2.0).to_radians());
            let k = f64::from(1u32 << z);
            let x = ((w + e) / 2.0 + 180.0) / 360.0 * k;
            let y = (1.0 - (lat.tan() + 1.0 / lat.cos()).ln() / std::f64::consts::PI) / 2.0 * k;
            let tiles = looks
                .iter()
                .map(|look| {
                    let (tx, rx) = std::sync::mpsc::channel();
                    fetch(&format!("cog:{z}/{}/{}@{url}{look}", x as u32, y as u32), Box::new(move |r| tx.send(r).unwrap_or_default()));
                    let tile = rx.recv_timeout(Duration::from_secs(20)).unwrap().unwrap();
                    assert!(!tile.is_empty(), "{look}");
                    tile
                })
                .collect();
            forget_file(&url);
            std::fs::remove_file(path).unwrap();
            tiles
        };
        // Alike but for rounding: the values and their stretch go through the scale apart.
        let alike = |a: &[u8], b: &[u8]| a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.abs_diff(*y) <= 1);
        let t = draw(0.1, &["#range=0,100", "#range=0,10&scaled=1", "#range=0,100&scaled=1", "", "#scaled=1"]);
        assert!(alike(&t[0], &t[1]), "a range in physical units draws as the same range stored");
        assert!(!alike(&t[0], &t[2]), "a stored range read as physical draws otherwise");
        assert!(alike(&t[3], &t[4]), "a stretch read from the file draws alike in either unit");
        // Scaled by −1: the stretch read turns round, and so do the greys.
        let t = draw(-1.0, &["", "#scaled=1", "#dequantize=aef", "#dequantize=aef&scaled=1"]);
        let px =
            |tile: &[u8]| tile.get(crate::cache::RAW.len() + 8..).unwrap_or_default().chunks(4).map(<[u8]>::to_vec).collect::<Vec<_>>();
        let (stored, physical) = (px(&t[0]), px(&t[1]));
        let painted: Vec<_> = stored.iter().zip(&physical).filter(|(a, _)| a[3] > 0).collect();
        assert!(painted.len() > 100 && painted.iter().any(|(a, _)| a[0] > 64 && a[0] < 192), "{}", painted.len());
        for (a, b) in painted {
            assert!(b[3] > 0 && (i32::from(a[0]) + i32::from(b[0]) - 255).abs() <= 1, "{a:?} and {b:?}");
        }
        assert!(t[2] == t[3], "embeddings stay stored");
        // A scale so large the stretch read passes `f32`'s range: the values that don't are still
        // drawn, not all black.
        let t = draw(1e37, &["#scaled=1"]);
        assert!(px(&t[0]).iter().any(|p| p[3] > 0 && p[0] > 0), "drawn past the stretch's overflow");
    }

    #[test]
    fn paints_the_bands_shown() {
        let chunk = |v: f32| -> Bands { Arc::new(vec![vec![v; 4]].into()) };
        // One tile, its three bands from three chunks (stored apart); pixel 1 has no data.
        let mut red = vec![10.0; 4];
        red[1] = f32::NAN;
        let tile: Picked = vec![(Arc::new(vec![red].into()), 0), (chunk(20.0), 0), (chunk(30.0), 0)];
        let spots: Vec<Option<(u32, usize)>> = (0..(SIZE * SIZE) as usize).map(|k| if k < 2 { Some((7, k)) } else { None }).collect();
        let pen = Pen {
            rgb: true,
            alpha: None,
            alpha_max: 255.0,
            palette: None,
            invert: false,
            aef: false,
            stretch: vec![(0.0, 40.0); 3],
            scalings: Vec::new(),
            nodata: None,
        };
        let out = paint(&pen, &spots, &[7], &[tile]).unwrap();
        let px = &out[crate::cache::RAW.len() + 8..];
        assert_eq!(&px[..4], &[64, 128, 191, 255]);
        assert_eq!(&px[4..8], &[0, 0, 0, 0]);
        // Outside the file, beside a painted pixel: its colour, carried out (pixel 0's below);
        // beside only empty ones, nothing.
        let below = SIZE as usize * 4;
        assert_eq!(&px[below..below + 4], &[64, 128, 191, 255]);
        assert_eq!(&px[below + 4..below + 8], &[64, 128, 191, 255], "touching pixel 0 only at a corner");
        assert_eq!(&px[8..12], &[0, 0, 0, 0], "beside pixel 1, which has no data");
        assert_eq!(&px[below + 8..below + 12], &[0, 0, 0, 0]);
        // At the tile's own border: a file pixel in the top row's last column is carried left, down
        // and down-left, not on into the next row's first pixel.
        let s = SIZE as usize;
        let last: Vec<Option<(u32, usize)>> = (0..s * s).map(|k| (k == s - 1).then_some((7, 0))).collect();
        let tile: Picked = vec![(chunk(10.0), 0), (chunk(20.0), 0), (chunk(30.0), 0)];
        let out = paint(&pen, &last, &[7], &[tile]).unwrap();
        let px = &out[crate::cache::RAW.len() + 8..];
        let at = |k: usize| &px[k * 4..k * 4 + 4];
        for k in [s - 2, 2 * s - 2, 2 * s - 1] {
            assert_eq!(at(k), &[64, 128, 191, 255], "pixel {k}");
        }
        assert_eq!(at(s), &[0, 0, 0, 0], "the next row's first pixel");
        // Nothing there: no picture.
        assert!(paint(&pen, &vec![None; spots.len()], &[], &[]).unwrap().is_empty());
    }

    #[test]
    fn paints_grey_with_alpha_and_palettes() {
        let chunk = |v: Vec<f32>| -> Bands { Arc::new(vec![v].into()) };
        let spots: Vec<Option<(u32, usize)>> = (0..(SIZE * SIZE) as usize).map(|k| (k < 3).then_some((7, k))).collect();
        let px = |out: Vec<u8>| out[crate::cache::RAW.len() + 8..crate::cache::RAW.len() + 8 + 12].to_vec();
        // A 16-bit pan band and its 16-bit alpha band: opaque, half, hidden.
        let tile: Picked = vec![(chunk(vec![500.0, 1000.0, 1000.0, 0.0]), 0), (chunk(vec![65535.0, 32768.0, 0.0, 0.0]), 0)];
        let pen = Pen {
            rgb: false,
            alpha: Some(1),
            alpha_max: 65535.0,
            palette: None,
            invert: false,
            aef: false,
            stretch: vec![(0.0, 1000.0)],
            scalings: Vec::new(),
            nodata: None,
        };
        let drawn = |pen: &Pen| px(paint(pen, &spots, &[7], std::slice::from_ref(&tile)).unwrap());
        assert_eq!(drawn(&pen), [128, 128, 128, 255, 255, 255, 255, 128, 0, 0, 0, 0]);
        // 0 as white: the grey the other way round, not its alpha (#2761).
        let white = Pen { invert: true, ..pen };
        assert_eq!(drawn(&white), [127, 127, 127, 255, 0, 0, 0, 128, 0, 0, 0, 0]);
        // A palette image: each value its colour, a transparent one or one past the table nothing.
        let tile: Picked = vec![(chunk(vec![1.0, 2.0, 9.0, 0.0]), 0)];
        let table = vec![[0, 0, 0, 255], [200, 10, 20, 255], [0, 0, 0, 0]];
        let pen = Pen {
            rgb: false,
            alpha: None,
            alpha_max: 255.0,
            palette: Some(table),
            invert: false,
            aef: false,
            stretch: vec![(0.0, 255.0)],
            scalings: Vec::new(),
            nodata: None,
        };
        let out = px(paint(&pen, &spots, &[7], &[tile]).unwrap());
        assert_eq!(&out[..4], &[200, 10, 20, 255]);
        assert_eq!(&out[4..8], &[0, 0, 0, 0], "a transparent colour");
        assert_eq!(&out[8..12], &[0, 0, 0, 0], "a value past the table");
    }

    #[test]
    fn the_tiles_used_longest_ago_make_room() {
        let _turn = crate::cache::turn();
        let mut t = Tiles::default();
        let key = |i: u32| ("https://x.org/a.tif".to_string(), 0usize, i);
        let bands: Bands = Arc::new(vec![vec![0.0; 16]].into());
        let bytes = cache_entry_bytes(&key(1).0, bands.bytes());
        t.keep_with_limit(key(1), bands.clone(), crate::address::Reach::Local, 0, 2 * bytes);
        t.keep_with_limit(key(2), bands.clone(), crate::address::Reach::Local, 0, 2 * bytes);
        // Tile 1 is used again (the view still shows it): tile 2 makes room for tile 3.
        assert!(t.used(&key(1), crate::address::Reach::Local, 0).is_some());
        t.keep_with_limit(key(3), bands.clone(), crate::address::Reach::Local, 0, 2 * bytes);
        assert!(t.used(&key(1), crate::address::Reach::Local, 0).is_some() && t.used(&key(3), crate::address::Reach::Local, 0).is_some());
        assert!(t.used(&key(2), crate::address::Reach::Local, 0).is_none());
        assert_eq!(t.bytes, 2 * bytes);
        // Kept again under its key: counted once, nothing else making room for it.
        t.keep_with_limit(key(3), bands.clone(), crate::address::Reach::Local, 0, 2 * bytes);
        assert!(t.used(&key(1), crate::address::Reach::Local, 0).is_some() && t.used(&key(3), crate::address::Reach::Local, 0).is_some());
        assert_eq!((t.bytes, t.order.len()), (2 * bytes, 2));
        t.show(&key(1).0, Visible { header: 0, level: 0, chunks: [1, 4].into_iter().collect() });
        assert!(t.used(&key(3), crate::address::Reach::Local, 0).is_some());
        for i in [4, 5, 6, 7] {
            t.keep_with_limit(key(i), bands.clone(), crate::address::Reach::Local, 0, 4 * bytes);
        }
        // Ordinary reads make room by age, leaving the two screen tiles in place.
        assert!(t.used(&key(1), crate::address::Reach::Local, 0).is_some());
        assert!(t.used(&key(4), crate::address::Reach::Local, 0).is_some());
        assert!(t.used(&key(3), crate::address::Reach::Local, 0).is_none());
        assert!(t.used(&key(5), crate::address::Reach::Local, 0).is_none());
        // Pan: tile 4 stays visible, tile 1 becomes evictable.
        t.show(&key(1).0, Visible { header: 0, level: 0, chunks: [4, 5].into_iter().collect() });
        assert!(!t.is_visible(&key(1), 0));
        assert!(t.is_visible(&key(4), 0));
        assert_eq!(t.visible_bytes, bytes);
        forget_file_in(&mut t, "https://x.org/a.tif");
        assert_eq!((t.bytes, t.visible_bytes, t.order.len(), t.map.len()), (0, 0, 0, 0));
    }

    #[test]
    fn eviction_discards_stale_ages_before_evicting_a_ready_tile() {
        let mut t = Tiles::default();
        let reach = crate::address::Reach::Local;
        let key = |i| ("a.tif".to_string(), 0, i);
        let bands: Bands = Arc::new(vec![vec![0.0; 16]].into());
        let bytes = cache_entry_bytes("a.tif", bands.bytes());
        t.keep_with_limit(key(1), bands.clone(), reach, 0, 2 * bytes);
        t.keep_with_limit(key(2), bands.clone(), reach, 0, 2 * bytes);
        assert!(t.used(&key(1), reach, 0).is_some());
        t.order.insert((false, 0), key(0));
        t.order.insert((false, 1), key(1));
        t.keep_with_limit(key(3), bands, reach, 0, 2 * bytes);
        assert!(t.used(&key(1), reach, 0).is_some());
        assert!(t.used(&key(2), reach, 0).is_none());
        assert!(t.used(&key(3), reach, 0).is_some());
        assert_eq!((t.bytes, t.order.len()), (2 * bytes, 2));
    }

    #[test]
    fn screen_windows_cannot_exhaust_the_export_share_of_the_cache() {
        let mut t = Tiles::default();
        let reach = crate::address::Reach::Local;
        let key = |file: &str, i| (file.to_string(), 0, i);
        let bands: Bands = Arc::new(vec![vec![0.0; 16]].into());
        let bytes = cache_entry_bytes("a.tif", bands.bytes());
        for file in ["a.tif", "b.tif"] {
            t.show(file, Visible { header: 0, level: 0, chunks: [0, 1].into_iter().collect() });
            for i in 0..2 {
                t.keep_with_limit(key(file, i), bands.clone(), reach, 0, 4 * bytes);
            }
        }
        assert_eq!(t.visible_bytes, 4 * bytes);
        for i in 0..2 {
            t.keep_with_limit(key("c.tif", i), bands.clone(), reach, 0, 4 * bytes);
        }
        assert_eq!(t.visible_bytes, 2 * bytes);
        for i in 0..2 {
            assert!(t.used(&key("b.tif", i), reach, 0).is_some());
            assert!(t.used(&key("c.tif", i), reach, 0).is_some());
        }
    }

    /// A file's header refused with a `Retry-After` (429 or 503) isn't asked for again before
    /// then (the failure stands, no read starts), and the map is asked to draw again by then, on
    /// each draw while it waits (as a tile's is), so a layer whose header failed doesn't stay
    /// failed until something else draws the map. (That the file is read again then: the
    /// engine's `a_header_refused_with_retry_after_is_read_again_when_it_says`.)
    #[test]
    fn a_header_refused_with_retry_after_has_the_map_drawn_again_then() {
        // Its turn at the cache (another test's clearing would forget the failure) and the alarms.
        let _turn = crate::cache::turn();
        let _alarm = crate::cache::alarm_turn();
        let file = "test://cog/busy.tif";
        let refused =
            || super::State::Failed("http status: 503 (retry after 2 s)".into(), Instant::now(), crate::cache::ceiling_for(file), None);
        super::infos().lock().unwrap().insert(file.to_string(), refused());
        crate::cache::clear_alarms();
        let within = || crate::cache::next_alarm().is_some_and(|d| d <= Duration::from_secs(2));
        let waiting = || matches!(super::infos().lock().unwrap().get(file), Some(super::State::Failed(..)));
        let Err(e) = super::info(file) else { panic!("read while waiting") };
        assert!(e.contains("retry after 2 s"), "{e}");
        assert!(waiting(), "asked for again before its wait was over");
        assert!(within(), "no alarm on a draw while waiting: {:?}", crate::cache::next_alarm());
        // Again on the next draw: the alarm fired (or was consumed) before the wait was over.
        crate::cache::clear_alarms();
        assert!(super::info(file).is_err() && waiting());
        assert!(within(), "not armed again: {:?}", crate::cache::next_alarm());
        super::infos().lock().unwrap().remove(file);
    }

    /// A file whose header's connection dropped each time (#2886) is asked for again when it is
    /// asked for itself (a layer added again, an analysis), and not by the map's draws, which wait
    /// as after any failure. Another failure waits for both.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_header_whose_connection_dropped_is_read_again_when_asked_for() {
        let _turn = crate::cache::turn();
        let _alarm = crate::cache::alarm_turn();
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = asked.clone();
        crate::cache::set_fetcher(move |_, done| {
            n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            done(Ok(b"not a tiff".to_vec()));
        });
        let file = "https://dropped-cog.invalid/a.tif";
        let fail = |why: &str| {
            let state = super::State::Failed(format!("{file}: {why}"), Instant::now(), crate::cache::ceiling_for(file), None);
            super::infos().lock().unwrap().insert(file.to_string(), state);
        };
        let count = || asked.load(std::sync::atomic::Ordering::SeqCst);
        let dropped = crate::failure::with_drops("io: Peer disconnected", 5);
        let (tx, rx) = std::sync::mpsc::channel();

        fail(&dropped);
        assert!(super::info(file).is_err_and(|e| e.contains(&dropped)) && count() == 0, "the map's draw asked again");
        assert_eq!((super::probe_blocking(file), count()), (Ok(false), 1));
        fail(&dropped);
        assert!(super::info_blocking(file).is_err_and(|e| e.contains("not a GeoTIFF")) && count() == 2);
        fail(&dropped);
        super::probe(file, Box::new(move |r| tx.send(r).unwrap()));
        assert_eq!((rx.recv().unwrap(), count()), (Ok(false), 3));

        fail("http status: 503");
        assert!(super::probe_blocking(file).is_err_and(|e| e.contains("503")) && count() == 3);
        crate::cache::clear_fetcher();
        super::infos().lock().unwrap().remove(file);
    }

    /// A header read past a data cube summary's overall time limit (#3883) fails that read only:
    /// it isn't kept for the cooldown a resource failure gets, so the same file read without the
    /// limit (the map's) is read again, and isn't refused with the summary's error.
    #[test]
    fn a_header_read_past_a_summarys_limit_isnt_kept_as_failed() {
        let _turn = crate::cache::turn();
        let file = Arc::new(cog::example(32, 16));
        let limited = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let (bytes, slow) = (file.clone(), limited.clone());
        crate::cache::set_fetcher(move |url, done| {
            if slow.load(std::sync::atomic::Ordering::SeqCst) {
                let e =
                    format!("{}: {}", crate::cache::split_range(&url).0, crate::cache::past_read_limit(crate::cache::SUMMARY_READ_LIMIT));
                crate::cache::note_past_read_limit(&e);
                return done(Err(e));
            }
            let (a, b) = crate::cache::split_range(&url).1.unwrap();
            done(Ok(bytes[a as usize..((b + 1) as usize).min(bytes.len())].to_vec()));
        });
        let url = "https://cog-summary-limit.example/a.tif";
        let (tx, rx) = std::sync::mpsc::channel();
        crate::cache::with_summary_read_limit(|| with_info(url, Box::new(move |r| tx.send(r).unwrap())));
        let got = rx.recv().unwrap().err().unwrap_or_default();
        eprintln!("GOT {got}");
        assert!(got.contains("5 minutes"));
        assert!(!matches!(super::infos().lock().unwrap().get(url), Some(super::State::Failed(..))), "kept as failed");
        limited.store(false, std::sync::atomic::Ordering::SeqCst);
        let (tx, rx) = std::sync::mpsc::channel();
        with_info(url, Box::new(move |r| tx.send(r).unwrap()));
        assert!(rx.recv().unwrap().is_ok(), "the map's read was refused with the summary's error");
        crate::cache::clear_fetcher();
        super::infos().lock().unwrap().remove(url);
    }

    /// A map's read that joins a summary's header load given up at the summary's time limit
    /// (#3883) reads the header again under its own authority, and gets it, rather than the
    /// summary's error. A summary's read that joins one gets the error.
    #[test]
    fn a_read_joining_a_summarys_load_past_its_limit_reads_again() {
        let _turn = crate::cache::turn();
        let file = Arc::new(cog::example(32, 16));
        let held = Arc::new(Mutex::new(Vec::<(String, Done)>::new()));
        let hold = held.clone();
        crate::cache::set_fetcher(move |url, done| hold.lock().unwrap().push((url, done)));
        // The requests asked for so far failed at the limit (once), or answered until none is left.
        let answer = |past: bool| {
            for _ in 0..if past { 1 } else { 100 } {
                let pending = std::mem::take(&mut *held.lock().unwrap());
                if pending.is_empty() {
                    return;
                }
                for (url, done) in pending {
                    if past {
                        let e = format!(
                            "{}: {}",
                            crate::cache::split_range(&url).0,
                            crate::cache::past_read_limit(crate::cache::SUMMARY_READ_LIMIT)
                        );
                        crate::cache::note_past_read_limit(&e);
                        done(Err(e));
                        continue;
                    }
                    let (a, b) = crate::cache::split_range(&url).1.unwrap();
                    done(Ok(file[a as usize..((b + 1) as usize).min(file.len())].to_vec()));
                }
            }
            assert!(past, "bounded COG fixture");
        };
        let url = "https://cog-summary-joined.example/a.tif";
        let (summary, summary_rx) = std::sync::mpsc::channel();
        crate::cache::with_summary_read_limit(|| with_info(url, Box::new(move |r| summary.send(r.is_ok()).unwrap())));
        let (map, map_rx) = std::sync::mpsc::channel();
        with_info(url, Box::new(move |r| map.send(r.is_ok()).unwrap()));
        let (other, other_rx) = std::sync::mpsc::channel();
        crate::cache::with_summary_read_limit(|| with_info(url, Box::new(move |r| other.send(r.is_ok()).unwrap())));
        // Only the summary's load was asked for; it is given up at the limit.
        answer(true);
        assert_eq!((summary_rx.recv().unwrap(), other_rx.recv().unwrap()), (false, false));
        assert!(map_rx.try_recv().is_err(), "the map's read took the summary's error");
        // The map's read, made again, is answered.
        answer(false);
        assert!(map_rx.recv().unwrap(), "the map's read again failed");
        crate::cache::clear_fetcher();
        super::infos().lock().unwrap().remove(url);
    }

    /// A `HEAD` given up at a summary's time limit (#3883) ends the header's read with that error:
    /// the file isn't read anyway, as after another failed `HEAD`.
    #[test]
    fn a_head_past_a_summarys_limit_ends_the_headers_read() {
        let _turn = crate::cache::turn();
        let fetched = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = fetched.clone();
        crate::cache::set_fetcher(move |_, done| {
            n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            done(Err("HTTP 500".into()));
        });
        crate::cache::set_header(|url, _, done| {
            let e = format!("{url}: {}", crate::cache::past_read_limit(crate::cache::SUMMARY_READ_LIMIT));
            crate::cache::note_past_read_limit(&e);
            done(Err(e))
        });
        let url = "https://cog-summary-head.example/geotiff?id=1";
        let (tx, rx) = std::sync::mpsc::channel();
        crate::cache::with_summary_read_limit(|| with_info(url, Box::new(move |r| tx.send(r).unwrap())));
        let e = rx.recv().unwrap().err().unwrap_or_default();
        assert!(e.contains("5 minutes"), "{e}");
        assert_eq!(fetched.load(std::sync::atomic::Ordering::SeqCst), 0, "the file was read anyway");
        crate::cache::clear_header();
        crate::cache::clear_fetcher();
        super::infos().lock().unwrap().remove(url);
    }

    #[test]
    fn public_restriction_rejects_an_in_flight_local_header_and_allows_retry() {
        let _turn = crate::cache::turn();
        let file = Arc::new(cog::example(32, 16));
        let held = Arc::new(Mutex::new(Vec::<(String, Done)>::new()));
        let hold = held.clone();
        crate::cache::set_fetcher(move |url, done| hold.lock().unwrap().push((url, done)));
        let url = "https://cog-reach-change.example/header.tif";
        let (tx, rx) = std::sync::mpsc::channel();
        with_info(url, Box::new(move |r| tx.send(r).unwrap()));
        assert!(!held.lock().unwrap().is_empty());
        crate::cache::restrict_to_public(url);
        let drain = || {
            for _ in 0..100 {
                let pending = std::mem::take(&mut *held.lock().unwrap());
                if pending.is_empty() {
                    return;
                }
                for (url, done) in pending {
                    let (a, b) = crate::cache::split_range(&url).1.unwrap();
                    done(Ok(file[a as usize..((b + 1) as usize).min(file.len())].to_vec()));
                }
            }
            panic!("bounded COG fixture");
        };
        drain();
        assert!(rx.recv().unwrap().is_err());
        assert!(info_landed(url).is_none());
        let (tx, rx) = std::sync::mpsc::channel();
        with_info(url, Box::new(move |r| tx.send(r).unwrap()));
        drain();
        assert!(rx.recv().unwrap().is_ok());
        assert!(info_landed(url).is_some());
        let tile_url = "https://cog-reach-change.example/tile.tif";
        let (tx, rx) = std::sync::mpsc::channel();
        with_info(tile_url, Box::new(move |r| tx.send(r).unwrap()));
        drain();
        let info = rx.recv().unwrap().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        get_tile(info.clone(), tile_url.into(), 0, 0, Box::new(move |r| tx.send(r).unwrap()));
        assert!(!held.lock().unwrap().is_empty());
        crate::cache::restrict_to_public(tile_url);
        drain();
        assert!(rx.recv().unwrap().is_err());
        let (tx, rx) = std::sync::mpsc::channel();
        get_tile(info, tile_url.into(), 0, 0, Box::new(move |r| tx.send(r).unwrap()));
        drain();
        assert!(rx.recv().unwrap().is_ok());
        // A ready anonymous header has no outer tile-cache slot to invalidate by alias.
        let plain = "https://cog-reach-change.example/alias.tif";
        let anonymous = crate::s3::anonymous(plain);
        let (tx, rx) = std::sync::mpsc::channel();
        with_info(&anonymous, Box::new(move |r| tx.send(r).unwrap()));
        drain();
        assert!(rx.recv().unwrap().is_ok());
        assert!(info_landed(&anonymous).is_some());
        crate::cache::restrict_to_public(plain);
        assert!(info_landed(&anonymous).is_none());
        forget_file(url);
        forget_file(tile_url);
        forget_file(&anonymous);
    }
    #[test]
    fn every_header_range_retains_its_starting_public_ceiling() {
        use crate::address::{Origin, Reach};
        use crate::cache::{Fetched, FetchedDone};
        let _turn = crate::cache::turn();
        let file = cog::example(32, 16);
        let held = Arc::new(Mutex::new(Vec::<(String, Reach, FetchedDone)>::new()));
        let hold = held.clone();
        crate::cache::set_fetcher_with_origin(move |url, ceiling, done, _| hold.lock().unwrap().push((url, ceiling, done)));
        let url = "https://cog-header-ceiling.example/header.tif";
        crate::cache::restrict_to_public(url);
        let (tx, rx) = std::sync::mpsc::channel();
        with_info(url, Box::new(move |r| tx.send(r).unwrap()));
        let (first, reach, done) = held.lock().unwrap().pop().unwrap();
        assert_eq!(reach, Reach::Public);
        crate::cache::allow_named(url);
        // A short first answer forces a second range while the global setting allows Local.
        done(Ok(Fetched {
            validators: crate::cache::Validators::from_headers(Some("\"one\""), None),
            bytes: file[..8].to_vec(),
            origin: Origin::named(&first),
        }));
        assert!(!held.lock().unwrap().is_empty());
        crate::cache::restrict_to_public(url);
        for _ in 0..100 {
            let pending = std::mem::take(&mut *held.lock().unwrap());
            if pending.is_empty() {
                break;
            }
            for (address, reach, done) in pending {
                assert_eq!(reach, Reach::Public, "{address}");
                let (a, b) = crate::cache::split_range(&address).1.unwrap();
                done(Ok(Fetched {
                    validators: crate::cache::Validators::from_headers(Some("\"one\""), None),
                    bytes: file[a as usize..((b + 1) as usize).min(file.len())].to_vec(),
                    origin: Origin::named(&address),
                }));
            }
        }
        let info = rx.recv().unwrap().unwrap();
        assert_eq!(info.reach, Reach::Public);
        assert!(info_landed(url).is_some());
        info.remote.validation.lock().unwrap().checked = Some(Instant::now() - VALID_FOR);
        crate::cache::allow_named(url);
        let (tx, rx) = std::sync::mpsc::channel();
        with_info(url, Box::new(move |r| tx.send(r).unwrap()));
        let (address, reach, done) = held.lock().unwrap().pop().unwrap();
        assert_eq!(reach, Reach::Public, "cached-header revalidation retains its original ceiling");
        done(Ok(Fetched {
            validators: crate::cache::Validators::from_headers(Some("\"one\""), None),
            bytes: vec![file[0]],
            origin: Origin::named(&address),
        }));
        assert!(rx.recv().unwrap().is_ok());
        forget_file(url);
    }

    #[test]
    fn ready_tiles_keep_the_loading_ceiling_when_a_template_changes() {
        let _turn = crate::cache::turn();
        let url = "https://cog-ready-ceiling.example/a.tif";
        crate::cache::restrict_to_public("https://cog-ready-ceiling.example/{s}.tif");
        let mut t = Tiles::default();
        let key = (url.to_string(), 0, 0);
        t.keep(key.clone(), Arc::new(cog::Tile::default().into()), crate::address::Reach::Local, 0);
        assert!(t.used(&key, crate::address::Reach::Local, 0).is_none(), "a late Local completion cannot be relabelled Public");
        crate::cache::allow_named(url);
        assert!(t.used(&key, crate::address::Reach::Public, 0).is_none(), "a Public reader never reuses a Local tile");
        assert!(t.used(&key, crate::address::Reach::Local, 0).is_some(), "a Local reader can still reuse it");
    }
    #[test]
    fn sparse_tiles_preserve_pending_callbacks_and_retry_under_their_own_reach() {
        use crate::address::Reach;
        let _turn = crate::cache::turn();
        for reader in [Reach::Local, Reach::Public] {
            let cog::Parse::Done(mut layout) = cog::layout(&Sparse::default().with(0, cog::example(32, 16))).unwrap() else {
                panic!("fixture")
            };
            layout.levels[0].counts[0] = 0;
            let transformer = layout.crs.transformer().unwrap();
            let info = Arc::new(Info {
                id: next_header(),
                remote: Arc::default(),
                layout: *layout,
                header: Sparse::default(),
                reach: reader,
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
                revision: OnceLock::new(),
                #[cfg(not(target_arch = "wasm32"))]
                kept_for_local_layer: Default::default(),
            });
            let url = format!("https://sparse-pending.example/{reader:?}.tif");
            let key = (url.clone(), 0, 0);
            let (old_tx, old_rx) = std::sync::mpsc::channel();
            tiles()
                .lock()
                .unwrap()
                .map
                .insert(key.clone(), TileState::Loading(vec![Box::new(move |r| old_tx.send(r).unwrap())], Reach::Local, info.id));
            let (new_tx, new_rx) = std::sync::mpsc::channel();
            get_tile(info, url.clone(), 0, 0, Box::new(move |r| new_tx.send(r).unwrap()));
            let Some(TileState::Loading(waiting, ..)) = tiles().lock().unwrap().map.remove(&key) else {
                panic!("the old loader must remain")
            };
            assert_eq!(waiting.len(), 2);
            for then in waiting {
                then(Err("old read stopped".into()));
            }
            assert!(old_rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap().is_err());
            let new = new_rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            if reader == Reach::Public {
                // No no-data value: 0, as GDAL reads it.
                let new = new.unwrap();
                assert_eq!(new.cells(0), Some(256));
                assert!((0..256).all(|i| new.value(0, i) == Some(0.0)));
            } else {
                assert!(new.is_err());
            }
            forget_file(&url);
        }
    }

    #[test]
    fn readers_with_different_ceilings_retry_headers_and_tiles_under_their_own_scope() {
        use crate::address::{Origin, Reach};
        use crate::cache::{Fetched, FetchedDone};
        use std::sync::atomic::{AtomicBool, Ordering};
        let _turn = crate::cache::turn();
        let file = cog::example(32, 16);
        for (case, fail_first, retire_first) in [(0, false, false), (1, true, false), (2, false, true)] {
            let held = Arc::new(Mutex::new(Vec::<(String, Reach, FetchedDone)>::new()));
            let seen = Arc::new(Mutex::new(Vec::new()));
            let (hold, record) = (held.clone(), seen.clone());
            crate::cache::set_fetcher_with_origin(move |url, ceiling, done, _| {
                record.lock().unwrap().push(ceiling);
                hold.lock().unwrap().push((url, ceiling, done));
            });
            let url = format!("https://cog-pending-ceilings.example/{case}.tif");
            let live = Arc::new(AtomicBool::new(true));
            let first_live = live.clone();
            let (local_tx, local_rx) = std::sync::mpsc::channel();
            crate::cache::with_still(Arc::new(move || first_live.load(Ordering::Relaxed)), || {
                with_info(&url, Box::new(move |r| local_tx.send(r).unwrap()));
            });
            crate::cache::restrict_to_public(&url);
            let (public_tx, public_rx) = std::sync::mpsc::channel();
            with_info(&url, Box::new(move |r| public_tx.send(r).unwrap()));
            crate::cache::allow_named(&url);
            live.store(!retire_first, Ordering::Relaxed);
            let (first, reach, done) = held.lock().unwrap().pop().unwrap();
            assert_eq!(reach, Reach::Local);
            done(if fail_first {
                Err("HTTP 503".into())
            } else {
                Ok(Fetched { validators: Default::default(), bytes: file.clone(), origin: Origin::named(&first) })
            });
            let drain = || {
                for _ in 0..100 {
                    let pending = std::mem::take(&mut *held.lock().unwrap());
                    if pending.is_empty() {
                        return;
                    }
                    for (address, _, done) in pending {
                        let (a, b) = crate::cache::split_range(&address).1.unwrap();
                        done(Ok(Fetched {
                            validators: Default::default(),
                            bytes: file[a as usize..((b + 1) as usize).min(file.len())].to_vec(),
                            origin: Origin::named(&address),
                        }));
                    }
                }
                panic!("bounded COG fixture");
            };
            drain();
            let local = local_rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            assert_eq!(local.is_err(), fail_first || retire_first);
            let public = public_rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap().unwrap();
            assert_eq!(public.reach, Reach::Public);
            assert_eq!(*seen.lock().unwrap(), vec![Reach::Local, Reach::Public]);
            if let Ok(local) = local {
                for narrowed_local_header in [false, true] {
                    forget_file(&url);
                    let mark = seen.lock().unwrap().len();
                    let (local_tx, local_rx) = std::sync::mpsc::channel();
                    get_tile(local.clone(), url.clone(), 0, 0, Box::new(move |r| local_tx.send(r).unwrap()));
                    if narrowed_local_header {
                        crate::cache::restrict_to_public(&url);
                    }
                    let (public_tx, public_rx) = std::sync::mpsc::channel();
                    get_tile(
                        if narrowed_local_header { local.clone() } else { public.clone() },
                        url.clone(),
                        0,
                        0,
                        Box::new(move |r| public_tx.send(r).unwrap()),
                    );
                    crate::cache::allow_named(&url);
                    assert_eq!(held.lock().unwrap().len(), 1, "the incompatible tile waiter waits for its own retry");
                    drain();
                    assert!(local_rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap().is_ok());
                    assert!(public_rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap().is_ok());
                    assert_eq!(seen.lock().unwrap().get(mark..).unwrap(), &[Reach::Local, Reach::Public]);
                }
            }
            forget_file(&url);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn pam_overview_refuses_a_header_retired_during_decode() {
        struct PauseAfterChunk {
            reached: std::sync::mpsc::Sender<()>,
            resume: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
        }
        impl rustgis_data::progress::Probe for PauseAfterChunk {
            fn cancelled(&self) -> bool {
                false
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {
                if let Some(resume) = self.resume.lock().unwrap().take() {
                    self.reached.send(()).unwrap();
                    resume.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
                }
            }
        }

        let _turn = crate::cache::turn();
        let path = std::env::temp_dir().join(format!("rustgis-cog-retired-overview-{}.tif", std::process::id()));
        let file = path.to_str().unwrap();
        std::fs::write(&path, cog::example(32, 16)).unwrap();
        let info = area::info_blocking(file).unwrap();
        let (reached, decoding) = std::sync::mpsc::channel();
        let (retired, resume) = std::sync::mpsc::channel();
        let result = std::thread::scope(|scope| {
            let worker_info = info.clone();
            let read = std::thread::Builder::new()
                .spawn_scoped(scope, move || {
                    let _probe =
                        rustgis_data::progress::install(Some(Arc::new(PauseAfterChunk { reached, resume: Mutex::new(Some(resume)) })));
                    raster::local_overview_blocking(file, worker_info)
                })
                .unwrap();
            decoding.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            retire_local(file, &info);
            retired.send(()).unwrap();
            read.join().unwrap()
        });
        assert!(info.revision.get().unwrap().current(file));
        let fresh = area::info_blocking(file).unwrap();
        let recovered = raster::local_overview_blocking(file, fresh);
        forget_file(file);
        std::fs::remove_file(path).unwrap();
        assert!(result.unwrap_err().contains(LOCAL_CHANGED));
        recovered.unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn pam_revision_retires_old_headers_tiles_and_area_readers() {
        let _turn = crate::cache::turn();
        let dir = std::env::temp_dir().join(format!("rustgis-cog-pam-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("image.tif");
        let file = path.to_str().unwrap();
        std::fs::write(&path, cog::example_with(&cog::Example { size: 32, tile: 16, sparse: true, wide: true, ..cog::Example::default() }))
            .unwrap();
        let plain = area::info_blocking(file).unwrap();
        let revision = plain.version();
        let area = area::Reader::new(plain.clone(), file.into()).unwrap();
        assert_eq!(area.tile_blocking(0).unwrap().raster.value(0, 0, 0), Some(0.));
        let key = (file.to_string(), 0, 0);
        assert!(tiles().lock().unwrap().map.contains_key(&key));

        let xml = dir.join("image.tif.aux.xml");
        std::fs::write(
            &xml,
            r#"<PAMDataset>
            <SRS>EPSG:3857</SRS><GeoTransform>100, 10, 0, 200, 0, -10</GeoTransform>
            <PAMRasterBand band="1"><Description>Height</Description><NoDataValue>16777232</NoDataValue></PAMRasterBand>
        </PAMDataset>"#,
        )
        .unwrap();
        // Even a tile from the ready cache was decoded under the old no-data value.
        assert!(area.tile_blocking(0).err().unwrap().contains(".aux.xml"));
        assert!(revision.check().is_err());
        assert!(!tiles().lock().unwrap().map.contains_key(&key));

        let with_pam = area::info_blocking(file).unwrap();
        assert!(!Arc::ptr_eq(&plain, &with_pam));
        assert_eq!(with_pam.layout.transform.to_world(0., 0.), Coord::new(100., 200.));
        assert_eq!(with_pam.layout.nodata, Some(16_777_232.));
        let hold = raster::local_overview_blocking(file, with_pam.clone()).unwrap();
        assert_eq!(hold.bands[0].name, "Height");
        assert_eq!(hold.crs, with_pam.layout.crs);
        assert_eq!(hold.nodata, with_pam.layout.nodata);
        let area = area::Reader::new(with_pam.clone(), file.into()).unwrap();
        assert_eq!(area.tile_blocking(0).unwrap().raster.value(0, 0, 0), None);
        let tile = area.tile_blocking(1).unwrap();
        assert_eq!(tile.raster.value(0, 0, 0), None, "an exact no-data sample");
        assert!(!tile.rounded_at(0, 0));
        assert_eq!(tile.raster.value(0, 1, 0), None, "a different sample rounded onto the marker");
        assert!(tile.rounded_at(0, 1));
        let at = with_pam.transformer.to_lonlat(with_pam.layout.transform.to_world(18.5, 0.5)).unwrap();
        assert_eq!(point_from_displayed_blocking(file.into(), at, &hold).unwrap().unwrap().values, vec![Some(16_777_234.)]);

        struct ReplacePam {
            path: std::path::PathBuf,
            done: std::sync::atomic::AtomicBool,
        }
        impl rustgis_data::progress::Probe for ReplacePam {
            fn cancelled(&self) -> bool {
                false
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {
                if !self.done.swap(true, Ordering::Relaxed) {
                    std::fs::write(&self.path, "<PAMDataset/>").unwrap();
                }
            }
        }
        {
            let _probe = rustgis_data::progress::install(Some(Arc::new(ReplacePam { path: xml.clone(), done: Default::default() })));
            let error = raster::local_overview_blocking(file, with_pam.clone()).unwrap_err();
            assert!(error.contains(".aux.xml"), "{error}");
        }
        assert!(with_pam.version().check().is_err());
        let edited = area::info_blocking(file).unwrap();
        assert_eq!(edited.layout.nodata, None);
        std::fs::remove_file(&xml).unwrap();
        let reopened = area::info_blocking(file).unwrap();
        assert!(edited.version().check().is_err());
        assert!(reopened.check_displayed(&hold).unwrap_err().contains(".aux.xml"));
        let tile = area::Reader::new(reopened, file.into()).unwrap().tile_blocking(1).unwrap();
        assert_eq!(tile.raster.value(0, 0, 0), Some(16_777_232.), "the old decoded tile cannot land in the new cache");
        forget_file(file);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A GeoTIFF on this computer is read in place from its file, by its full path (#2761): its
    /// header and overview, as a web address's are by range. Refused for a document that may reach
    /// only public addresses; a path that isn't a full one to a `.tif` or `.tiff` isn't taken for
    /// one, nor is a web address.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_local_geotiff_is_read_in_place_from_its_file() {
        let _turn = crate::cache::turn();
        /// The test's folder, removed when it goes, whether the test passed.
        struct Dir(std::path::PathBuf);
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let held = Dir(std::env::temp_dir().join(format!("rustgis-cog-local-{}", std::process::id())));
        let dir = &held.0;
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join("local.tif");
        std::fs::write(&path, cog::example(512, 128)).unwrap();
        let url = path.display().to_string();
        assert!(is_local_file(&url));
        let info = info_blocking(&url).unwrap();
        let sizes: Vec<u32> = info.layout.levels.iter().map(|l| l.width).collect();
        assert_eq!(sizes, vec![512, 256, 128]);
        let overview = raster::overview_blocking(&url).unwrap();
        assert_eq!((overview.width, overview.overview), (512, None), "small enough to hold its full image as the overview");
        assert!(overview.rounded.is_empty(), "bytes round nothing");
        // Int32 values past 16,777,216: the odd ones `f32` rounds are counted, as the whole-file
        // reader counts them.
        let wide = dir.join("wide.tif");
        // 200 pixels a side in tiles of 128: the edge tiles' padding isn't counted.
        std::fs::write(&wide, cog::example_with(&cog::Example { size: 200, tile: 128, wide: true, ..cog::Example::default() })).unwrap();
        let read = raster::overview_blocking(&wide.display().to_string()).unwrap();
        assert_eq!(read.rounded, vec![200 * 200 / 2]);
        let (tx, rx) = std::sync::mpsc::channel();
        load(url.clone(), crate::address::Reach::Public, HeaderSource::default(), Box::new(move |r| tx.send(r.err()).unwrap()));
        let refused = rx.recv_timeout(Duration::from_secs(5)).unwrap().unwrap_or_default();
        assert!(refused.contains("a file on this computer can't be read from here"), "{refused}");
        for not in [
            "local.tif",
            "./local.tif",
            "//server/share/local.tif",
            "\\\\server\\share\\local.tif",
            "/\\server\\share\\local.tif",
            "\\/server/share/local.tif",
            "C:local.tif",
            "https://example.com/local.tif",
            "file:///tmp/local.tif",
        ] {
            assert!(!is_local_file(not), "{not}");
        }
        assert!(!is_local_file(&dir.join("local.png").display().to_string()));
        // Written again while open (another image, another file): its header is read again, not
        // the one kept.
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, cog::example(256, 128)).unwrap();
        let info = info_blocking(&url).unwrap();
        let sizes: Vec<u32> = info.layout.levels.iter().map(|l| l.width).collect();
        assert_eq!(sizes, vec![256, 128]);
        // A read of a tile still in flight from before the rewrite (another header) isn't joined:
        // given the old read's stale tile, the new reader reads the tile again from the file.
        let key = (url.clone(), 0usize, 0u32);
        let (old_tx, old_rx) = std::sync::mpsc::channel();
        tiles()
            .lock()
            .unwrap()
            .map
            .insert(key.clone(), TileState::Loading(vec![Box::new(move |r| old_tx.send(r).unwrap())], crate::address::Reach::Local, 0));
        let (new_tx, new_rx) = std::sync::mpsc::channel();
        get_tile(info.clone(), url.clone(), 0, 0, Box::new(move |r| new_tx.send(r).unwrap()));
        let Some(TileState::Loading(waiting, ..)) = tiles().lock().unwrap().map.remove(&key) else { panic!("the old read must remain") };
        let stale: Bands = Arc::new(vec![vec![999.0; 128 * 128]].into());
        for then in waiting {
            then(Ok(stale.clone()));
        }
        assert_eq!(old_rx.recv().unwrap().unwrap().value(0, 0), Some(999.0));
        let fresh = new_rx.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
        assert_eq!(fresh.value(0, 1), Some(1.0), "pixel (1, 0) of the file, not the stale tile");
        forget_file(&url);
    }

    #[test]
    fn overflowing_byte_range_returns_error() {
        let _turn = crate::cache::turn();
        crate::cache::set_fetcher(|url, _done| panic!("unexpected fetch for overflowing range: {url}"));
        let (tx, rx) = std::sync::mpsc::channel();
        read(
            "https://example.invalid/a.tif",
            u64::MAX,
            16,
            crate::address::Reach::Public,
            Arc::default(),
            Box::new(move |r| tx.send(r).unwrap()),
        );
        let err = rx.recv_timeout(Duration::from_secs(5)).unwrap().unwrap_err();
        assert!(err.contains("overflows"), "{err}");
    }

    #[test]
    fn member_address_inherits_archive_public_ceiling_and_validator_rule() {
        let _turn = crate::cache::turn();
        let archive = "https://example.invalid/restricted-member-test.zip";
        let member = member_address(archive, "folder/my scene.tif");
        crate::cache::restrict_to_public(archive);
        assert_eq!(crate::cache::ceiling_for(&member), crate::address::Reach::Public);

        let with_etag = crate::cache::Validators { etag: Some("\"v1\"".into()), last_modified: None };
        let empty = crate::cache::Validators::default();
        assert!(!same_file(&with_etag, &empty));
        assert!(same_file(&with_etag, &with_etag));
    }
}
