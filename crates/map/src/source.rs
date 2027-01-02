//! Streamed layers: a vector source (GeoPackage, GeoParquet, FlatGeobuf) read in place, a view's
//! worth at a time.
//!
//! The layer's `dataset.features` hold a window onto the source: the features in the last view
//! read, padded so small pans don't read again, at most [`VIEW_LIMIT`] of them (an evenly spread
//! sample when more match). Reads run on a background thread on the desktop, so the map stays
//! responsive; in the browser they run in place. The window isn't saved with the project: the
//! source is opened and read again.
//!
//! A FlatGeobuf or GeoParquet by its web address is read in place too, by range: opening it and
//! each read fetch what they need off the frame (desktop and browser alike), the read landing
//! when its bytes have.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use crate::projection::Flat;
use rustgis_data::RowRef;
use rustgis_data::source::{Applied, Batch, FeatureSource, Request, SourceInfo, WindowRowOrder};
use rustgis_geom::{Coord, Extent};
use serde::{Deserialize, Serialize};

mod drawn_index;
#[cfg(test)]
mod own_tests;
mod render_lod;
mod render_projection;
pub use render_projection::{ProjectionFrame, ProjectionPause};
mod render_view;
pub use drawn_index::{DrawnBoxes, PACKING_BYTES, f32_box};
pub use render_view::KEPT_VIEW_BYTES;
mod window;
pub(crate) use window::Query;

/// Drawn boxes and the projection reservation held from allocation through index publication.
pub struct PendingDrawnBoxes {
    pub boxes: Vec<(u32, [f32; 4])>,
    reservation: ProjectionPause,
}

/// Retained streamed rows and geometry caches per map; excludes scratch and render/export copies.
pub const VIEW_BYTES: usize = if cfg!(target_arch = "wasm32") { 48 * 1024 * 1024 } else { 128 * 1024 * 1024 };

/// Sources with more features than this are streamed when added; smaller ones are loaded whole.
pub const STREAM_ABOVE: u64 = 100_000;

/// The most features a view reads.
pub const VIEW_LIMIT: usize = if cfg!(target_arch = "wasm32") { 100_000 } else { 250_000 };

/// The most features a view reads from a file by its web address (each one is fetched).
pub const REMOTE_VIEW_LIMIT: usize = if cfg!(target_arch = "wasm32") { 30_000 } else { 60_000 };

/// Repair advice shared by render errors and the session's translated read-failure notice.
pub const REPAIR_SOURCE: &str = "if the file was moved or deleted, restore it or use Repair Data Source to point to its new location";

const RECONNECT_REQUIRED: &str = "this database source came from a peer; reconnect explicitly before reading it";

/// The kinds of read note one opening of a source says at most ([`SourceLayer::saw_read_notes`]).
const READ_NOTE_KINDS: usize = 32;

/// A read note's kind: its text with each count as `#`, so the same note with another count (a view
/// read of another sample) is the same kind. A count is a number that starts the note or a clause
/// (after `: `, `, `, `; ` or `(`) and is followed by a space, as notes put their counts ("3 of the
/// shapes read …", "so far, 2 values …"). Any other number (an EPSG code, a column's place, a
/// count written mid-clause) is kept, so notes that differ in it are kinds of their own. The
/// unreadable geometry notice changes the noun with the count, so both forms share a kind.
fn note_kind(note: &str) -> String {
    let mut kind = String::with_capacity(note.len());
    let mut rest = note;
    while let Some(start) = rest.find(|c: char| c.is_ascii_digit()) {
        let (before, from) = rest.split_at(start);
        let len = from.find(|c: char| !c.is_ascii_digit()).unwrap_or(from.len());
        let (digits, after) = from.split_at(len);
        // A run of digits is whole, so only the note's first can have nothing before it.
        let opens = (kind.is_empty() && before.is_empty()) || [": ", ", ", "; ", "("].iter().any(|p| before.ends_with(p));
        kind.push_str(before);
        if opens && let Some(tail) = after.strip_prefix(" features had unreadable geometry") {
            kind.push_str("# feature had unreadable geometry");
            rest = tail;
        } else {
            kind.push_str(if opens && after.starts_with(' ') { "#" } else { digits });
            rest = after;
        }
    }
    kind.push_str(rest);
    kind
}

/// A read note's kind: its wording without its counts, and its loss code, as a coded note isn't
/// folded into a plain one that reads the same.
fn read_note_kind(note: &rustgis_data::loss::Note) -> String {
    match note.loss {
        Some(code) => format!("{}\u{1f}{}", note_kind(&note.text), code.spec().id),
        None => note_kind(&note.text),
    }
}

/// Ambiguous polygon areas among decoded features, including rows an area query could not keep.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AmbiguousAreas {
    pub rings: usize,
    pub features: usize,
}

impl AmbiguousAreas {
    /// Count each affected feature once and all of its ambiguous rings.
    pub fn from_features<'a>(features: impl IntoIterator<Item = rustgis_data::RowRef<'a>>) -> Self {
        Self::from_geometries(features.into_iter().filter_map(rustgis_data::RowRef::geometry))
    }

    /// [`AmbiguousAreas::from_features`] of features given in `crs`, read in longitude/latitude
    /// (a place that can't be given there is left out of its ring).
    pub fn from_features_in<'a>(features: impl IntoIterator<Item = rustgis_data::RowRef<'a>>, crs: rustgis_data::raster::Crs) -> Self {
        // Without progress checks the helper is infallible.
        Self::count_features_in(features, crs, false).unwrap_or_default()
    }

    /// Like [`Self::from_features_in`], advancing progress and stopping on Cancel
    /// (`rustgis_data::progress::step`) between features so a large pole-reaching layer can be
    /// counted off the window thread (#4381).
    pub fn try_from_features_in<'a>(
        features: impl IntoIterator<Item = rustgis_data::RowRef<'a>>,
        crs: rustgis_data::raster::Crs,
    ) -> rustgis_data::Result<Self> {
        Self::count_features_in(features, crs, true)
    }

    fn count_features_in<'a>(
        features: impl IntoIterator<Item = rustgis_data::RowRef<'a>>,
        crs: rustgis_data::raster::Crs,
        track_progress: bool,
    ) -> rustgis_data::Result<Self> {
        let to = if crs == rustgis_data::raster::Crs::LonLat {
            None
        } else {
            match crs.to(rustgis_data::raster::Crs::LonLat) {
                Ok(to) => Some(to),
                Err(_) => return Ok(Self::default()),
            }
        };
        if track_progress {
            rustgis_data::progress::check()?;
        }
        // One converted geometry at a time, not a copy of the layer.
        let mut counts = Self::default();
        for row in features {
            if track_progress {
                rustgis_data::progress::step(1)?;
            }
            let Some(g) = row.geometry() else { continue };
            let rings = match &to {
                Some(to) => rustgis_data::Dataset::converted_for_measure(to, &g)
                    .map_or_else(|| to.geometry(&g).ambiguous_area_rings(), |g| g.ambiguous_area_rings()),
                None => g.ambiguous_area_rings(),
            };
            if rings > 0 {
                counts.rings = counts.rings.saturating_add(rings);
                counts.features = counts.features.saturating_add(1);
            }
        }
        Ok(counts)
    }

    fn from_geometries(geometries: impl Iterator<Item = impl std::borrow::Borrow<rustgis_data::Geometry>>) -> Self {
        let mut counts = Self::default();
        for geometry in geometries {
            let rings = geometry.borrow().ambiguous_area_rings();
            if rings > 0 {
                counts.rings = counts.rings.saturating_add(rings);
                counts.features = counts.features.saturating_add(1);
            }
        }
        counts
    }

    pub(crate) fn include(&mut self, other: Self) {
        self.rings = self.rings.saturating_add(other.rings);
        self.features = self.features.saturating_add(other.features);
    }
}

/// A streamed layer's source.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct SourceLayer {
    /// The file it reads; reopened when the project loads.
    #[serde(default)]
    pub path: Option<String>,
    /// The file's own name (for its format) when it is embedded.
    #[serde(default)]
    pub file_name: Option<String>,
    /// The GeoPackage table.
    #[serde(default)]
    pub table: Option<String>,
    /// A Shapefile's source CRS override, reapplied when its path is reopened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shapefile_crs: Option<rustgis_data::raster::Crs>,
    /// A LAS/LAZ CRS override, reapplied when the linked file or embedded upload is reopened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lidar_crs: Option<rustgis_data::raster::Crs>,
    /// A Shapefile's dBASE encoding override, reapplied when its path is reopened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dbf_encoding: Option<String>,
    /// A GeoParquet's nested columns read as fields (`columns` of Add Data, #3889), read again
    /// when it is reopened.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<String>,
    /// The coordinate system a GeoParquet's coordinates are read in (`crs` of Add Data), whatever
    /// the file declares, reapplied when it is reopened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parquet_crs: Option<rustgis_data::raster::Crs>,
    /// The original file, kept in the project when there is no path (a browser upload).
    #[serde(default, skip_serializing_if = "Option::is_none", with = "crate::raster::b64")]
    pub embedded: Option<Arc<Vec<u8>>>,
    #[serde(skip)]
    handle: Option<Arc<dyn FeatureSource>>,
    /// Runtime metadata from a fresh provenance conversion, including its loader diagnostics.
    #[serde(skip)]
    conversion_info: Option<SourceInfo>,
    /// A successful saved-conversion fallback, consumed once when the project opens.
    #[serde(skip)]
    conversion_fallback: Option<String>,
    /// Losses from a conversion actually performed while opening, consumed once by its caller.
    #[serde(skip)]
    conversion_notes_unsaid: rustgis_data::loss::Notes,
    /// For notes a conversion made again off the frame gave ([`SourceLayer::reconvert_off_frame`]),
    /// or the saved conversion's note when it failed, the mark every copy of the layer it landed
    /// on shares: set by the first to say them.
    #[serde(skip)]
    conversion_notes_said: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// Values a view read couldn't read as their date, yes/no or number field's type
    /// ([`Batch::unread_dates`]), until said by [`SourceLayer::take_unread_dates`]; once said,
    /// later values of each field kind aren't counted again after that kind is said.
    /// Kept for each window read ([`Tally`]): a window read again replaces its counts.
    #[serde(skip)]
    unread_dates: Tally,
    /// Date-times and numbers a view read rounded ([`Batch::rounded_dates`]), likewise.
    #[serde(skip)]
    rounded_dates: Tally,
    #[serde(skip)]
    unread_kinds_said: KindsSaid,
    #[serde(skip)]
    rounded_kinds_said: KindsSaid,
    /// Text values `<Null>` a view read read as null ([`Batch::null_text`]), likewise.
    #[serde(skip)]
    null_text: Tally,
    #[serde(skip)]
    null_text_said: bool,
    /// Text values a view read found weren't UTF-8 ([`Batch::not_utf8`]), likewise.
    #[serde(skip)]
    not_utf8: Tally,
    /// The encoding `not_utf8` counts were read in, taken when they were kept: the source may be
    /// opened again before they are said.
    #[serde(skip)]
    not_utf8_in: Option<&'static str>,
    #[serde(skip)]
    not_utf8_said: bool,
    /// What else view reads lost or assumed ([`Batch::notes`]), until said by
    /// [`SourceLayer::take_read_notes`].
    #[serde(skip)]
    read_notes: rustgis_data::loss::Notes,
    /// The kinds of note view reads of this opening have given ([`note_kind`]): each is said once,
    /// with the count of the read that first gave it, not again on each redraw.
    #[serde(skip)]
    read_note_kinds: Vec<String>,
    /// Opening notes from a shared off-frame open, waiting to be reported once across every copy
    /// of the layer that shares that open ([`SourceLayer::take_read_notes`]).
    #[serde(skip)]
    opening_notes: rustgis_data::loss::Notes,
    /// Set once a copy of the layer has said [`SourceLayer::opening_notes`] for the shared open:
    /// an Undo snapshot taken before the open landed does not repeat them, while a copy dropped
    /// without saying them leaves them to the live layer.
    #[serde(skip)]
    opening_notes_said: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// That marker once this one said them, to give back if they reach no one
    /// ([`SourceLayer::unsay_opening`]).
    #[serde(skip)]
    opening_said_here: Option<Arc<std::sync::atomic::AtomicBool>>,
    #[serde(skip)]
    window: Option<Window>,
    /// How positions in the current window relate to positions in the layer.
    #[serde(skip)]
    pub(crate) row_order: Option<WindowRowOrder>,
    /// The window's numbering refusal outlives a temporary read or traversal error.
    #[serde(skip)]
    row_order_refused: bool,
    /// Whole-source thinning decisions shared by render snapshots, independent of view rows.
    #[serde(skip)]
    render_lod: Arc<Mutex<render_lod::Decisions>>,
    /// The last view's rows and drawn geometry, shared by render snapshots ([`render_view`]).
    #[serde(skip)]
    render_view: Arc<Mutex<render_view::KeptView>>,
    /// Projected shapes from complete draws of a stable source, without its attributes.
    #[serde(skip)]
    render_projection: Arc<Mutex<render_projection::ProjectedChunks>>,
    /// The features indexed by their boxes as drawn, shared by render snapshots ([`drawn_index`]).
    #[serde(skip)]
    render_drawn: Arc<Mutex<drawn_index::DrawnIndex>>,
    #[serde(skip)]
    pending: Option<Arc<Pending>>,
    /// Projection used for this disposable window's geometry cache.
    #[serde(skip)]
    pub(crate) projection: Option<crate::Projection>,
    #[serde(skip)]
    pub(crate) ready_cache: Option<window::Cache>,
    /// Allocated row/projection/display bytes; zero selects the standalone default.
    #[serde(skip)]
    pub byte_budget: usize,
    #[serde(skip)]
    estimated_row_bytes: usize,
    /// The next read measures its rows again, within the budget: `estimated_row_bytes` was measured
    /// on other rows (another definition query's), which may be far smaller.
    #[serde(skip)]
    remeasure: bool,
    /// Blocking render/export reads preserve the original row limit rather than the interaction budget.
    #[serde(skip)]
    pub(crate) full_read: bool,
    /// IDs parked only while budget/projection eviction leaves this same source without rows.
    /// Hidden layers retain them until the next read; success consumes them, failure or an
    /// explicit source reset discards them. Display-only resets preserve them in `sync_sources`.
    #[serde(skip)]
    pub(crate) saved_selection: Vec<u64>,
    /// Set when `set_query` renumbers a keyless source; consumed in `Layer::install` so the
    /// replacement revision bumps atomically with the new window's rows (#5064).
    #[serde(skip)]
    pub(crate) renumber_pending: bool,
    /// The datum grids this window was read with ([`rustgis_data::raster::crs::grid_generation`]):
    /// a window read before a grid arrived is read again, as after a change of projection.
    #[serde(skip)]
    pub(crate) grids: Option<u64>,
    #[serde(skip)]
    pub(crate) window_fields: Option<usize>,
    /// The layer's definition query, applied while a view is read rather than to the rows read.
    #[serde(skip)]
    pub(crate) query: Option<Query>,
    /// The extent of the features a definition query keeps, measured for that query on this
    /// opening ([`SourceLayer::measured_shown`]).
    #[serde(skip)]
    shown: Option<Shown>,
    /// A source by its web address being opened (its header or footer being fetched).
    #[serde(skip)]
    opening: Option<Opening>,
    /// Why the source couldn't be opened or read.
    #[serde(skip)]
    pub error: Option<String>,
    /// A header incompatible with the saved fields must not reach the direct renderer.
    /// Unlike transient read/render errors, this needs schema reconciliation before retry.
    #[serde(skip)]
    pub(crate) schema_refused: bool,
    /// Last read failure reported by the session, independent of disposable render copies.
    #[serde(skip)]
    error_said: Option<String>,
    /// The last open failed because the server refused the login (no password given this session, or a wrong one).
    #[serde(skip)]
    pub login: bool,
    /// Which open off the frame ([`SourceLayer::defer_database_open`]) this source was last given,
    /// kept by its copies and once it has landed: what tells its layer apart wherever it moved.
    #[serde(skip)]
    deferred_open: Option<u64>,
    /// Runtime-only: imported source selection awaits an explicit reconnect or exact peer retention.
    #[serde(skip)]
    reconnect_required: bool,
    /// The most features a view reads (0 = [`VIEW_LIMIT`]).
    #[serde(skip)]
    pub limit: usize,
    /// Reads installed so far: the features changing with it came from the source, not an edit.
    #[serde(skip)]
    pub reads: u64,
    /// Last installed window examined by the session's display diagnostics.
    #[serde(skip)]
    display_read_said: u64,
    /// The last window a copy of this layer read that [`SourceLayer::take_noted`] gave as news,
    /// with the query it was read by.
    #[serde(skip)]
    noted_window: Option<(WindowKey, Option<Query>)>,
    /// How often a failure was cleared ([`SourceLayer::clear_error`]): a recovery need not read a
    /// window, as a whole-source draw's doesn't.
    #[serde(skip)]
    recovered: u64,
    /// On a copy: what had happened to this layer's reads ([`SourceLayer::history`]) and the
    /// failure it held when copied or when the copy last gave it one. A read that works on the
    /// copy clears only that failure, on a layer that has read and recovered nothing since.
    #[serde(skip)]
    shared: ((u64, u64), Option<String>),
    /// The last view whose failed window [`SourceLayer::take_noted`] dropped, for one more read
    /// of it; forgotten when a read lands or the window is (`forget_window`).
    #[serde(skip)]
    retried_failed_window: Option<WindowKey>,
    /// Counts computed on the read worker, including unavailable rows removed by its query.
    #[serde(skip)]
    pub(crate) area_counts: AmbiguousAreas,
    /// A public dataset mutation invalidates these counts just as it invalidates view caches.
    #[serde(skip)]
    pub(crate) area_features: Option<Weak<rustgis_data::Table>>,
    /// For a layer read through GDAL: the original file, converted again into the cache when the
    /// converted copy is gone (desktop only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gdal: Option<GdalOrigin>,
    /// For a layer from a DuckDB query or database table: a table is converted again when the
    /// result in the cache is gone (desktop only); a query is not run again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duckdb: Option<DuckdbOrigin>,
    /// For a layer read live from a PostGIS table (desktop only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postgis: Option<PostgisOrigin>,
    /// For a layer read live from a MySQL or MariaDB table (desktop only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mysql: Option<MysqlOrigin>,
    /// For a layer read live from a SQL Server table (desktop only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sqlserver: Option<SqlServerOrigin>,
    /// Feature count when this linked source was last saved or opened (`None` for older projects,
    /// embedded uploads, live databases, or sources that did not report a count). Used on reopen
    /// and Reload Data to report when features have disappeared from a linked file (#5509).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_count: Option<u64>,
    /// Whether `saved_count` has already been compared against an opening that reported a count
    /// in this session. Deserialized projects and `Default` start `false` so the first opening
    /// with a known count checks once; constructors (`from_path`, `from_bytes`, database
    /// constructors) and reloads start `true`.
    #[serde(skip)]
    pub(crate) saved_count_checked: bool,
}

/// Plain notice when a linked source now has fewer features than a previous count
/// (`when`: e.g. `"when the project was saved"` or `"before reloading"`).
/// Returns `None` when the count stayed the same, grew, or either count is unknown (#5509).
pub fn fewer_features_note(now: Option<u64>, before: Option<u64>, when: &str) -> Option<rustgis_data::loss::Note> {
    let (now, before) = (now?, before?);
    if now >= before {
        return None;
    }
    let noun = if now == 1 { "feature" } else { "features" };
    Some(rustgis_data::loss::Note::plain(format!("{now} {noun}, {before} {when}")))
}

/// What measuring the extent of a definition query's features found ([`ShownMeasure::run`]).
#[derive(Clone, Debug, PartialEq)]
pub enum Measured {
    /// The extent in longitude/latitude of the features it keeps: empty when none is located.
    Extent(Extent),
    /// The query shows every feature (one that doesn't parse).
    Whole,
    /// It can't be measured on this source, and why.
    Refused(String),
}

/// A measured [`Measured`], for the query it was measured for and the source it was measured on.
#[derive(Clone)]
struct Shown {
    query: Query,
    of: Weak<dyn FeatureSource>,
    measured: Measured,
}

/// The measure of the extent of a definition query's features on a source read in place
/// ([`SourceLayer::shown_measure`]), to run on another thread.
#[derive(Clone)]
pub struct ShownMeasure {
    source: Arc<dyn FeatureSource>,
    query: Query,
}

impl ShownMeasure {
    /// Measures it: by the source itself, which applies the whole query as it reads (a database),
    /// in one request. A failure to read is an error.
    pub fn run(&self) -> rustgis_data::Result<Measured> {
        window::shown_extent(self.source.as_ref(), &self.query)
    }
}

/// The query a measure is of: as the view applies it, without a map series page.
fn shown_query(text: &str, fields: &[rustgis_data::Field]) -> Query {
    Query { text: text.trim().to_string(), fields: fields.to_vec(), env: Default::default() }
}

/// Whether two handles are the same opening of a source.
fn same_source(a: &Arc<dyn FeatureSource>, b: &Arc<dyn FeatureSource>) -> bool {
    std::ptr::addr_eq(Arc::as_ptr(a), Arc::as_ptr(b))
}

/// A PostGIS table a layer reads live.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PostgisOrigin {
    /// The connection (`postgres:host=… dbname=…` or a `postgresql://` address), never with its
    /// password.
    pub database: String,
    /// The table, as `table`, `schema.table`, with `:column` when it has several.
    pub table: String,
    /// The geometry family read, for a column of mixed types.
    #[serde(default)]
    pub family: Option<rustgis_data::source::Family>,
    /// The coordinate system given for a geometry that doesn't say.
    #[serde(default)]
    pub crs: Option<String>,
}

/// A PostGIS table a layer was loaded from whole to be edited: what saving its edits writes to
/// (desktop only). The layer's feature ids are the table's key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PostgisEdit {
    /// The connection (never with its password), the table and the family loaded.
    pub origin: PostgisOrigin,
    /// The table's integer primary key column.
    pub key: String,
    /// The SRID of the table's geometry.
    pub srid: i32,
    /// Whether the user it was loaded as may insert, update and delete rows.
    pub writable: bool,
    /// The SQL condition the rows were loaded with, if any (loaded again with it when edits
    /// are discarded).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    /// The most rows loaded.
    #[serde(default)]
    pub limit: usize,
    /// Each loaded row's version and what it held, by its key, as read: saving checks the
    /// database against them, so a row changed or deleted by someone else since is a conflict,
    /// not overwritten.
    #[serde(default)]
    pub versions: Versions,
}

/// A GeoPackage feature table loaded whole for desktop editing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GpkgEdit {
    /// Absolute when loaded; relative to a project saved beside it.
    pub path: String,
    pub table: String,
    /// Its INTEGER PRIMARY KEY column.
    pub key: String,
    pub geometry: String,
    /// The source SRS when these rows were loaded.
    pub srs_id: i64,
    /// The declared geometry type (uppercase) and Z/M flags when these rows were loaded.
    /// Missing in a project means unknown: saving refuses until Discard Edits reloads them.
    #[serde(default)]
    pub geometry_type: String,
    #[serde(default)]
    pub z: i64,
    #[serde(default)]
    pub m: i64,
    /// The table's durable revision, checked before saving pending inserts.
    pub revision: String,
    pub writable: bool,
    #[serde(default)]
    pub limit: usize,
    /// Every column's stored fingerprint and the loaded feature's hash, by key.
    pub versions: Versions,
    /// The keys of the loaded rows whose stored geometry holds more than the feature does: parts that
    /// weren't read, or a curve. Missing in a project means unknown until Discard Edits reloads the rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_whole: Option<Arc<BTreeSet<u64>>>,
}

impl GpkgEdit {
    /// Whether the table may hold more of the feature `id` than the layer does.
    pub fn may_hold_more(&self, id: u64) -> bool {
        self.not_whole.as_ref().map_or_else(|| self.versions.get(id).is_some(), |keys| keys.contains(&id))
    }
}

/// FNV-1a's starting value.
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a over `bytes`, from `h`.
fn fnv1a(h: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(h, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

/// How a loaded row is told apart from the same row edited: a hash of its geometry and
/// attributes (FNV-1a over their JSON, the same in every build). Non-finite attributes also
/// contribute their position and native bits, since output JSON substitutes Null for them, and so
/// do the heights and measures of a row that has them.
pub fn row_hash(f: RowRef<'_>) -> u64 {
    struct Values<'a>(RowRef<'a>);
    impl Serialize for Values<'_> {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.collect_seq(self.0.values())
        }
    }

    /// FNV-1a over the bytes written to it, kept as they come (no buffer per row).
    struct Fnv(u64);
    impl Fnv {
        /// Feeds bytes without buffering; also used for values JSON cannot distinguish.
        fn bytes(&mut self, buf: &[u8]) {
            self.0 = fnv1a(self.0, buf);
        }
    }
    impl std::io::Write for Fnv {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.bytes(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut h = Fnv(FNV_OFFSET);
    // As before, a row that can't be written hashes as no bytes.
    if serde_json::to_writer(&mut h, &(f.geometry(), Values(f))).is_err() {
        return FNV_OFFSET;
    }
    for (index, value) in f.values().enumerate() {
        if let rustgis_data::ValueRef::Float(number) = value
            && !number.is_finite()
        {
            h.bytes(b"\xffnon-finite:");
            h.bytes(&(index as u64).to_le_bytes());
            h.bytes(&number.to_bits().to_le_bytes());
        }
    }
    // Heights and measures beside the geometry, so an edit of them alone is a changed row. A row
    // without any hashes as it always has: projects hold those hashes.
    if let Some(zm) = f.zm() {
        for (name, values) in [(b"\xffz:", zm.z()), (b"\xffm:", zm.m())] {
            let Some(values) = values else { continue };
            h.bytes(name);
            for value in values {
                // One NaN is as another: no value.
                let bits = if value.is_nan() { f64::NAN.to_bits() } else { value.to_bits() };
                h.bytes(&bits.to_le_bytes());
            }
        }
    }
    h.0
}

/// A loaded row: its source version or fingerprint and [`row_hash`] as read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowVersion {
    pub version: i64,
    pub hash: u64,
}

/// Loaded rows by key, shared until changed like a dataset's features: an undo snapshot copies
/// a pointer, not the map.
#[derive(Clone, Default, PartialEq)]
pub struct Versions(Arc<std::collections::BTreeMap<u64, RowVersion>>);

impl Versions {
    /// The row with key `id`, if it was loaded.
    pub fn get(&self, id: u64) -> Option<RowVersion> {
        self.0.get(&id).copied()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether two are the same rows in memory (one cloned from the other).
    pub fn shares(&self, other: &Versions) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Whether anything but this holds the same rows (a layer, an undo step).
    pub fn held_elsewhere(&self) -> bool {
        Arc::strong_count(&self.0) > 1
    }

    /// The largest stored key in raw `u64` order (negative `i64` keys sit above `i64::MAX`).
    pub fn highest_raw_key(&self) -> Option<u64> {
        self.0.last_key_value().map(|(k, _)| *k)
    }

    /// The keys and rows, in key order.
    pub fn iter(&self) -> impl Iterator<Item = (u64, RowVersion)> + '_ {
        self.0.iter().map(|(k, v)| (*k, *v))
    }
}

impl FromIterator<(u64, RowVersion)> for Versions {
    fn from_iter<I: IntoIterator<Item = (u64, RowVersion)>>(it: I) -> Versions {
        Versions(Arc::new(it.into_iter().collect()))
    }
}

impl std::fmt::Debug for Versions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Versions({} rows)", self.0.len())
    }
}

/// Saved as `[[key, version, hash], …]` (JSON object keys would be text).
impl Serialize for Versions {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(self.0.iter().map(|(k, r)| (k, r.version, r.hash)))
    }
}

impl<'de> Deserialize<'de> for Versions {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Versions, D::Error> {
        Vec::<(u64, i64, u64)>::deserialize(d).map(|v| v.into_iter().map(|(k, version, hash)| (k, RowVersion { version, hash })).collect())
    }
}

/// What changed in a source layer since it was loaded (or last saved), by
/// comparing its features with the rows as read.
#[derive(Debug, Default)]
pub struct RowChanges {
    /// Features of loaded rows that differ from them, with the rows' versions.
    pub updates: Vec<(rustgis_data::Feature, i64)>,
    /// Loaded rows no feature holds any more: their keys and versions.
    pub deletes: Vec<(u64, i64)>,
    /// Features of no loaded row.
    pub inserts: Vec<rustgis_data::Feature>,
    /// Where each of `inserts` is among the features.
    pub insert_rows: Vec<usize>,
}

impl RowChanges {
    pub fn is_empty(&self) -> bool {
        self.updates.is_empty() && self.deletes.is_empty() && self.inserts.is_empty()
    }
}

impl Versions {
    /// What changed in `features` since the rows were read. A feature whose id is a loaded row's
    /// is that row (once: a copy with the same id is new).
    pub fn changes<'a>(&self, features: impl IntoIterator<Item = RowRef<'a>>) -> RowChanges {
        let mut out = RowChanges::default();
        let mut seen = std::collections::HashSet::new();
        for (i, f) in features.into_iter().enumerate() {
            let id = f.id();
            match self.get(id) {
                Some(row) if seen.insert(id) => {
                    if row_hash(f) != row.hash {
                        out.updates.push((f.to_feature(), row.version));
                    }
                }
                _ => {
                    out.inserts.push(f.to_feature());
                    out.insert_rows.push(i);
                }
            }
        }
        out.deletes = self.iter().filter(|(k, _)| !seen.contains(k)).map(|(k, r)| (k, r.version)).collect();
        out
    }
}

/// The loaded rows' new baseline after a save or load.
pub fn versions_of<'a>(
    features: impl IntoIterator<Item = RowRef<'a>>,
    old: &Versions,
    saved: &std::collections::HashMap<u64, i64>,
) -> Versions {
    let mut seen = std::collections::HashSet::new();
    features
        .into_iter()
        .filter_map(|f| {
            let id = f.id();
            let version = saved.get(&id).copied().or_else(|| old.get(id).map(|r| r.version))?;
            seen.insert(id).then(|| (id, RowVersion { version, hash: row_hash(f) }))
        })
        .collect()
}

/// [`GpkgEdit::not_whole`] after a save, of the rows in the new baseline `now`: as the save read each
/// one back, else as `before` has it.
pub fn not_whole_after(
    before: Option<&Arc<BTreeSet<u64>>>,
    now: &Versions,
    saved: &rustgis_data::source::edits::Saved,
) -> Option<Arc<BTreeSet<u64>>> {
    let mut keys = BTreeSet::clone(before?);
    for &(key, more) in &saved.not_whole {
        if more {
            keys.insert(key)
        } else {
            keys.remove(&key)
        };
    }
    keys.retain(|key| now.get(*key).is_some());
    Some(keys.into())
}

/// A MySQL or MariaDB table a layer reads live.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MysqlOrigin {
    /// The connection (a `mysql://` or `mariadb://` address), never with its password.
    pub database: String,
    /// The table, as `table`, `database.table`, with `:column` when it has several.
    pub table: String,
    /// The geometry family read, for a column of mixed types.
    #[serde(default)]
    pub family: Option<rustgis_data::source::Family>,
    /// The coordinate system given for a geometry whose SRID is 0.
    #[serde(default)]
    pub crs: Option<String>,
}

/// A SQL Server table a layer reads live.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SqlServerOrigin {
    /// The connection (an `mssql://` address), never with its password.
    pub database: String,
    /// The table, as `table`, `schema.table`, with `:column` when it has several.
    pub table: String,
    /// The geometry family read, for a column of mixed types.
    #[serde(default)]
    pub family: Option<rustgis_data::source::Family>,
    /// The coordinate system given for a geometry whose SRID is 0.
    #[serde(default)]
    pub crs: Option<String>,
}

/// Where a layer from DuckDB came from: a query, or a table of a database.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DuckdbOrigin {
    /// The query (for a table, none).
    #[serde(default)]
    pub sql: Option<String>,
    /// The database opened for the query, or holding the table.
    #[serde(default)]
    pub database: Option<String>,
    /// The table, as `table` or `schema.table`.
    #[serde(default)]
    pub table: Option<String>,
    /// The coordinate system given for a geometry that doesn't say.
    #[serde(default)]
    pub crs: Option<String>,
    /// The geometry family of the result this layer shows.
    pub family: rustgis_data::source::Family,
}

/// Where a layer read through GDAL came from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GdalOrigin {
    pub path: String,
    pub layer: String,
    #[serde(default)]
    pub family: Option<rustgis_data::source::Family>,
    /// The coordinate system given for a file that doesn't say.
    #[serde(default)]
    pub crs: Option<String>,
}

impl std::fmt::Debug for SourceLayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SourceLayer")
            .field("path", &self.path)
            .field("file_name", &self.file_name)
            .field("table", &self.table)
            .field("window", &self.window)
            .field("error", &self.error)
            .field("login", &self.login)
            .finish_non_exhaustive()
    }
}

/// Ordinary conversions live directly in the provider's reusable cache. Other linked copies
/// (including reader-owned workspaces) must not borrow another source's artifact lifetime.
#[cfg(not(target_arch = "wasm32"))]
fn persistent_conversion(path: &std::path::Path, cache: Option<std::path::PathBuf>) -> bool {
    if rustgis_data::source::gdal::ReloadWorkspace::contains_file(path) {
        return false;
    }
    path.parent()
        .and_then(|p| p.canonicalize().ok())
        .zip(cache.and_then(|p| p.canonicalize().ok()))
        .is_some_and(|(parent, cache)| parent == cache)
}

/// Converts a DuckDB layer's table again: the result's part of the layer's geometry family.
/// A query is never run again here: a project file is hostile input, and a query can read any file
/// and send it to any address. Its user runs it again.
#[cfg(not(target_arch = "wasm32"))]
fn rerun(d: &DuckdbOrigin) -> rustgis_data::Result<std::path::PathBuf> {
    use rustgis_data::source::duckdb;
    let out = match (&d.table, d.database.as_deref().map(duckdb::Database::parse)) {
        // A project names its server, so it never connects on its own: it would send the user's
        // own PostgreSQL credentials (PGPASSWORD, ~/.pgpass) to whatever host the file says.
        (Some(_), Some(duckdb::Database::Postgres(_))) => {
            return Err(rustgis_data::DataError::Format(
                "the table's result is no longer in the cache: add it again (Home › Add › Add Data › Database…)".into(),
            ));
        }
        (Some(t), Some(db)) => duckdb::convert_table_of(&db, &duckdb::find_table_of(&db, t)?, d.crs.as_deref())?,
        _ => {
            return Err(rustgis_data::DataError::Format(
                "the query's result is no longer in the cache: run the query again (Add Data From SQL)".into(),
            ));
        }
    };
    out.parts
        .into_iter()
        .find(|p| p.family == d.family)
        .map(|p| p.path)
        .ok_or_else(|| rustgis_data::DataError::Format(format!("the query returns no {} any more", d.family.label())))
}

/// Adds the manual reconnect hint to Login failures, preserving their classification.
#[cfg(not(target_arch = "wasm32"))]
fn database_open_error(e: rustgis_data::DataError) -> rustgis_data::DataError {
    match e {
        rustgis_data::DataError::Login(message) => {
            rustgis_data::DataError::Login(format!("{message} (connect again with Home › Add › Add Data › Database…, giving its password)"))
        }
        e => e,
    }
}

/// Connects to a PostgreSQL layer's server, sharing a connection already open to it with the
/// same password: the first step of [`open_postgis`], and all a login check needs.
#[cfg(not(target_arch = "wasm32"))]
fn connect_postgis(pg: &PostgisOrigin) -> rustgis_data::Result<Arc<rustgis_data::source::postgis::Conn>> {
    use rustgis_data::source::{
        duckdb::{self, Database},
        postgis,
    };
    let (Database::Postgres(dsn), password) = Database::parse_secret(&pg.database) else {
        return Err(rustgis_data::DataError::Format(rustgis_data::diagnostics::message_with_address(
            &pg.database,
            "not a PostgreSQL connection",
        )));
    };
    match password {
        Some(password) => duckdb::with_given_password(&dsn, &password, || postgis::connect(&dsn, false)),
        None => postgis::connect(&dsn, false),
    }
    .map_err(database_open_error)
}

/// Connects to a PostGIS layer's table again (a project opening). Only a password given this
/// session is sent: a project file names its server, which must never get the user's own
/// credentials (`PGPASSWORD`, the password file) just for being opened.
fn open_postgis(pg: &PostgisOrigin) -> rustgis_data::Result<Box<dyn FeatureSource>> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = pg;
        Err(rustgis_data::DataError::Format("PostGIS databases are read in the desktop app".into()))
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use rustgis_data::source::postgis;
        let conn = connect_postgis(pg)?;
        // A source let go while it connected stops here, before reading its table.
        rustgis_data::progress::check()?;
        let table = postgis::find_table(&conn, &pg.table)?;
        Ok(Box::new(postgis::PostgisSource::open(conn, table, pg.family, pg.crs.as_deref())?))
    }
}

/// Connects to a MySQL or MariaDB layer's server, sharing a connection already open to it with the
/// same password: the first step of [`open_mysql`], and all a login check needs.
#[cfg(not(target_arch = "wasm32"))]
fn connect_mysql(my: &MysqlOrigin) -> rustgis_data::Result<Arc<rustgis_data::source::mysql::Conn>> {
    use rustgis_data::source::{
        duckdb::{self, Database},
        mysql,
    };
    let (Database::Mysql(address), password) = Database::parse_secret(&my.database) else {
        return Err(rustgis_data::DataError::Format(rustgis_data::diagnostics::message_with_address(
            &my.database,
            "not a MySQL or MariaDB connection",
        )));
    };
    match password {
        Some(password) => duckdb::with_given_password(&address, &password, || mysql::connect(&address, false)),
        None => mysql::connect(&address, false),
    }
    .map_err(database_open_error)
}

/// Connects to a MySQL or MariaDB layer's table again (a project opening). Only a password given
/// this session is sent, never `MYSQL_PWD`, as for [`open_postgis`].
fn open_mysql(my: &MysqlOrigin) -> rustgis_data::Result<Box<dyn FeatureSource>> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = my;
        Err(rustgis_data::DataError::Format("MySQL and MariaDB databases are read in the desktop app".into()))
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use rustgis_data::source::mysql;
        let conn = connect_mysql(my)?;
        // A source let go while it connected stops here, before reading its table.
        rustgis_data::progress::check()?;
        let table = mysql::find_table(&conn, &my.table)?;
        Ok(Box::new(mysql::MysqlSource::open(conn, table, my.family, my.crs.as_deref())?))
    }
}

/// Connects to a SQL Server layer's server, sharing a connection already open to it with the
/// same password: the first step of [`open_sqlserver`], and all a login check needs.
#[cfg(not(target_arch = "wasm32"))]
fn connect_sqlserver(ms: &SqlServerOrigin) -> rustgis_data::Result<Arc<rustgis_data::source::sqlserver::Conn>> {
    use rustgis_data::source::{
        duckdb::{self, Database},
        sqlserver,
    };
    let (Database::Sqlserver(address), password) = Database::parse_secret(&ms.database) else {
        return Err(rustgis_data::DataError::Format(rustgis_data::diagnostics::message_with_address(
            &ms.database,
            "not a SQL Server connection",
        )));
    };
    match password {
        Some(password) => duckdb::with_given_password(&address, &password, || sqlserver::connect(&address, false)),
        None => sqlserver::connect(&address, false),
    }
    .map_err(database_open_error)
}

/// Connects to a SQL Server layer's table again (a project opening). Only a password given
/// this session is sent, never `SQLCMDPASSWORD`, as for [`open_postgis`].
fn open_sqlserver(ms: &SqlServerOrigin) -> rustgis_data::Result<Box<dyn FeatureSource>> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = ms;
        Err(rustgis_data::DataError::Format("SQL Server databases are read in the desktop app".into()))
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use rustgis_data::source::sqlserver;
        let conn = connect_sqlserver(ms)?;
        // A source let go while it connected stops here, before reading its table.
        rustgis_data::progress::check()?;
        let table = sqlserver::find_table(&conn, &ms.table)?;
        Ok(Box::new(sqlserver::SqlServerSource::open(conn, table, ms.family, ms.crs.as_deref())?))
    }
}

/// What the layer's features hold.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Window {
    /// The extent read (longitude/latitude).
    pub extent: Extent,
    /// Whether every feature in it was read.
    pub complete: bool,
    /// Whether the read holds the entire source, including features outside the view.
    pub whole: bool,
    /// How many features matched it.
    pub matched: u64,
    /// How many were read.
    pub kept: usize,
    /// The read kept the definition query's matches: `matched` counts them.
    pub filtered: bool,
    /// How much of the definition query the source applied as it read, when it applied some
    /// ([`rustgis_data::source::Narrowed`]): `matched` counts the rows it kept.
    pub narrowed: Option<Applied>,
    /// The same box in map units, when it was read in the map's own system, which is the
    /// source's ([`SourceLayer::wanted_in`]): a later view is tested against it there.
    pub own: Option<Extent>,
    /// An empty stand-in for a read that failed, so the view isn't read again until it moves;
    /// dropped for one more read when a copy's read clears the failure
    /// ([`SourceLayer::take_noted`]).
    pub failed: bool,
}

/// A read in flight.
struct Pending {
    extent: Extent,
    own: Option<Extent>,
    result: Mutex<Option<Result<(Batch, window::Cache), String>>>,
    still: Option<rustgis_data::source::remote::Still>,
}

/// Diagnostic and classification from one open attempt, before the String API boundary.
#[derive(Clone)]
struct OpenFailure {
    detail: String,
    code: Option<rustgis_data::error::ErrorCode>,
}
impl OpenFailure {
    fn typed(error: rustgis_data::DataError) -> Self {
        Self { code: error.code(), detail: error.to_string() }
    }
    fn message(&self) -> String {
        self.code.map_or_else(
            || {
                if rustgis_data::error::ErrorCode::from_message(&self.detail).is_some() {
                    format!("\"{}\"", self.detail)
                } else {
                    self.detail.clone()
                }
            },
            |code| code.message(&self.detail),
        )
    }
}
impl From<String> for OpenFailure {
    fn from(detail: String) -> Self {
        Self { detail, code: None }
    }
}
impl From<&str> for OpenFailure {
    fn from(detail: &str) -> Self {
        detail.to_string().into()
    }
}

/// A source being opened off the frame.
type Opening = Arc<OpeningState>;
struct OpeningState {
    result: Mutex<Option<Result<Arc<dyn FeatureSource>, OpenFailure>>>,
    still: Option<rustgis_data::source::remote::Still>,
    /// Set once any copy sharing this off-frame open has said its opening notes.
    notes_said: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(not(target_arch = "wasm32"))]
    progress: Option<Arc<OpeningProgress>>,
    /// Whether the open that landed was refused for its login, as [`SourceLayer::login`] says.
    #[cfg(not(target_arch = "wasm32"))]
    login: std::sync::atomic::AtomicBool,
    /// The layer a conversion made again off the frame gave ([`SourceLayer::reconvert_off_frame`]),
    /// or why it failed: what lands takes its path and notes with its reader.
    #[cfg(not(target_arch = "wasm32"))]
    reconverted: Option<Reconverted>,
}

/// Where a conversion made again off the frame leaves its layer, or why it failed.
#[cfg(not(target_arch = "wasm32"))]
type Reconverted = Arc<Mutex<Reconversion>>;

/// What a conversion made again off the frame gave ([`SourceLayer::reconvert_off_frame`]).
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct Reconversion {
    /// The layer it made, or why it failed.
    made: Option<Result<SourceLayer, String>>,
    /// Set once a copy of the layer has said its notes ([`SourceLayer::take_conversion_notes`]):
    /// every copy lands them, and only the first to say them does, so a copy said later (an Undo
    /// step, a map duplicated while it ran) doesn't say them again, and one never said (a layout
    /// page's, an export's, let go) leaves them to the layer.
    said: Arc<std::sync::atomic::AtomicBool>,
}

impl OpeningState {
    /// Owns the initiating carrier before an asynchronous source open can leave this thread.
    fn new() -> Opening {
        Arc::new(Self {
            result: Mutex::new(None),
            still: rustgis_data::source::remote::current_still(),
            notes_said: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            #[cfg(not(target_arch = "wasm32"))]
            progress: None,
            #[cfg(not(target_arch = "wasm32"))]
            login: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            reconverted: None,
        })
    }
    /// Retains the existing completion-slot locking behavior; authority stays outside its payload.
    fn lock(&self) -> std::sync::LockResult<std::sync::MutexGuard<'_, Option<Result<Arc<dyn FeatureSource>, OpenFailure>>>> {
        self.result.lock()
    }
}

/// Progress and cancellation for a local schema scan. A worker never keeps its owner alive:
/// dropping the last source copy stops the scan at its next progress check.
#[cfg(not(target_arch = "wasm32"))]
struct OpeningProgress {
    owner: Weak<OpeningState>,
    cancelled: std::sync::atomic::AtomicBool,
    done: AtomicU64,
    total: AtomicU64,
}

#[cfg(not(target_arch = "wasm32"))]
impl rustgis_data::progress::Probe for OpeningProgress {
    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
            || self.owner.upgrade().is_none_or(|owner| rustgis_data::source::remote::check_still(&owner.still).is_err())
    }
    fn begin(&self, total: u64) {
        self.done.store(0, Ordering::Relaxed);
        self.total.store(total, Ordering::Relaxed);
    }
    fn advance(&self, n: u64) {
        self.done.fetch_add(n, Ordering::Relaxed);
    }
}

/// What opens a source off the frame.
#[cfg(not(target_arch = "wasm32"))]
type LocalWork = Box<dyn FnOnce() -> rustgis_data::Result<Box<dyn FeatureSource>> + Send>;

/// [`LocalWork`] whose reader may be shared already (a conversion's, kept with its layer).
#[cfg(not(target_arch = "wasm32"))]
type SharedWork = Box<dyn FnOnce() -> rustgis_data::Result<Arc<dyn FeatureSource>> + Send>;

/// A database layer's login, checked alone before its database's other layers open side by side
/// ([`open_databases`]): a connection to its server, returned so it stays open, and shared, while
/// they open.
#[cfg(not(target_arch = "wasm32"))]
type LoginCheck = Box<dyn FnOnce() -> rustgis_data::Result<Box<dyn std::any::Any + Send>> + Send>;

/// A source's open waiting to run off the frame: its result lands in the source's slot, which
/// it doesn't keep alive. Once every copy of the source is let go (a layer removed, a project
/// replaced for good), its Cancel says so ([`OpeningProgress`]): one not started yet doesn't
/// start, and one connecting stops once it has connected, before reading its table (connecting
/// has no check of its own).
#[cfg(not(target_arch = "wasm32"))]
pub struct LocalOpen {
    land: Weak<OpeningState>,
    progress: Option<Arc<OpeningProgress>>,
    still: Option<rustgis_data::source::remote::Still>,
    guard: Option<rustgis_data::open_guard::Guard>,
    work: Option<SharedWork>,
    /// Its login checked alone, for a database layer ([`SourceLayer::defer_database_open`]).
    login: Option<LoginCheck>,
    /// The Cancel of the run that waits for it, as well as its own ([`open_databases_in_place`]).
    outer: Option<Arc<dyn rustgis_data::progress::Probe>>,
}

/// Cancelled when either is; counts on the first.
#[cfg(not(target_arch = "wasm32"))]
struct EitherCancels(Arc<dyn rustgis_data::progress::Probe>, Arc<dyn rustgis_data::progress::Probe>);

#[cfg(not(target_arch = "wasm32"))]
impl rustgis_data::progress::Probe for EitherCancels {
    fn cancelled(&self) -> bool {
        self.0.cancelled() || self.1.cancelled()
    }
    fn begin(&self, total: u64) {
        self.0.begin(total);
    }
    fn advance(&self, n: u64) {
        self.0.advance(n);
    }
}

/// An open let go without landing (its thread gone) lands as an error, so its layer doesn't
/// wait for ever.
#[cfg(not(target_arch = "wasm32"))]
impl Drop for LocalOpen {
    fn drop(&mut self) {
        if let Some(slot) = self.land.upgrade()
            && let Ok(mut out) = slot.lock()
            && out.is_none()
        {
            *out = Some(Err("opening the layer stopped before it finished".into()));
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl LocalOpen {
    /// Runs the open with its Cancel and authority, and lands its result; returns whether it was
    /// refused for its login.
    fn run(mut self) -> bool {
        let work = self.work.take();
        let result =
            self.within(|| work.ok_or_else(|| rustgis_data::DataError::Format("opening the layer stopped before it finished".into()))?());
        let login = matches!(result, Err(rustgis_data::DataError::Login(_)));
        Self::land(&self.land, result.map_err(OpenFailure::typed), login);
        login
    }

    /// Checks its login alone, when it is a database layer's: `None` when it has none to check.
    fn check_login(&mut self) -> Option<rustgis_data::Result<Box<dyn std::any::Any + Send>>> {
        let check = self.login.take()?;
        Some(self.within(check))
    }

    /// Runs `f` with this open's Cancel (and the waiting run's) and authority, a panic caught as
    /// an error.
    fn within<T>(&self, f: impl FnOnce() -> rustgis_data::Result<T>) -> rustgis_data::Result<T> {
        use rustgis_data::progress::Probe;
        let own = self.progress.clone().map(|p| p as Arc<dyn Probe>);
        let probe = match (own, self.outer.clone()) {
            (Some(own), Some(outer)) => Some(Arc::new(EitherCancels(own, outer)) as Arc<dyn Probe>),
            (own, outer) => own.or(outer),
        };
        let _progress = rustgis_data::progress::install(probe);
        rustgis_data::open_guard::with_guard(self.guard.clone(), || {
            rustgis_data::source::remote::with_optional_still(self.still.clone(), || {
                rustgis_data::progress::check()?;
                let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|payload| {
                    let incident = rustgis_data::incident::caught(payload.as_ref());
                    Err(rustgis_data::DataError::Format(rustgis_data::incident::message("Opening the layer", false, &incident.id)))
                })?;
                rustgis_data::progress::check()?;
                Ok(done)
            })
        })
    }

    /// Lands `result` without running the open.
    fn skip(self, result: Result<Arc<dyn FeatureSource>, OpenFailure>, login: bool) {
        Self::land(&self.land, result, login);
    }

    fn land(land: &Weak<OpeningState>, result: Result<Arc<dyn FeatureSource>, OpenFailure>, login: bool) {
        if let Some(slot) = land.upgrade() {
            slot.login.store(login, Ordering::Relaxed);
            if let Ok(mut out) = slot.lock() {
                *out = Some(result);
            }
        }
    }
}

/// Opens the databases' layers off the frame ([`SourceLayer::defer_database_open`]), each
/// database's opens together, on at most the threads there are in all: the databases side by
/// side, each with its share of the threads. Within one, the login is checked first, alone (a
/// connection to the server, which the opens then share), so a server that refuses it is asked
/// once and every open lands refused without sending it again; then the opens side by side on
/// its share, at most the server's shared clients
/// ([`rustgis_data::source::postgis::read_clients`]), as more would only wait for a client. Each
/// looks at its own Cancel. A thread the system refuses lands every open as an error.
#[cfg(not(target_arch = "wasm32"))]
pub fn open_databases(databases: Vec<Vec<LocalOpen>>) {
    if databases.iter().all(Vec::is_empty) {
        return;
    }
    let capture = rustgis_data::diagnostics::Capture::current();
    let waiting = Arc::new(Mutex::new(Some(databases)));
    let job = {
        let waiting = waiting.clone();
        move || {
            let _diagnostics = capture.enter();
            let databases = waiting.lock().ok().and_then(|mut w| w.take()).unwrap_or_default();
            run_databases(databases, &capture);
            wake();
        }
    };
    if let Err(e) = std::thread::Builder::new().name("rustgis-database-open".into()).spawn(job) {
        let message = format!("couldn't start opening the layer: {e}");
        for open in waiting.lock().ok().and_then(|mut w| w.take()).unwrap_or_default().into_iter().flatten() {
            open.skip(Err(message.clone().into()), false);
        }
        wake();
    }
}

/// Opens the databases' layers as [`open_databases`] does, and returns once every one has landed:
/// for a session that opens a project in place (the command line, Python, scripts), whose layers
/// then take what landed as they are read, rather than opening one after another. Each also
/// stops when the calling run is cancelled.
#[cfg(not(target_arch = "wasm32"))]
pub fn open_databases_in_place(databases: Vec<Vec<LocalOpen>>) {
    let outer = rustgis_data::progress::current();
    let databases: Vec<Vec<LocalOpen>> = databases
        .into_iter()
        .map(|opens| {
            opens
                .into_iter()
                .map(|mut open| {
                    open.outer.clone_from(&outer);
                    open
                })
                .collect()
        })
        .collect();
    run_databases(databases, &rustgis_data::diagnostics::Capture::current());
}

/// Runs the databases' opens side by side, each database's on its share of the threads.
#[cfg(not(target_arch = "wasm32"))]
fn run_databases(databases: Vec<Vec<LocalOpen>>, capture: &rustgis_data::diagnostics::Capture) {
    // One budget for both levels: each database's share of the threads.
    let side = rustgis_data::threads::for_items(databases.len()).max(1);
    let share = (rustgis_data::threads::max() / side).clamp(1, rustgis_data::source::postgis::read_clients());
    side_by_side(databases, side, capture, |opens, capture| run_together(opens, share, capture));
}

/// Runs `each` on every item, side by side on up to the threads there are for them and at most
/// `at_most`, each worker in the job's diagnostics. A thread the system refuses costs speed: this
/// one runs what is left.
#[cfg(not(target_arch = "wasm32"))]
fn side_by_side<T: Send>(
    items: Vec<T>,
    at_most: usize,
    capture: &rustgis_data::diagnostics::Capture,
    each: impl Fn(T, &rustgis_data::diagnostics::Capture) + Sync,
) {
    let slots: Vec<Mutex<Option<T>>> = items.into_iter().map(|o| Mutex::new(Some(o))).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    // A project read's own logins (`with_isolated_passwords`) on every worker, as on this thread:
    // none falls back to the session's saved connections' before the project lands.
    let passwords = rustgis_data::source::duckdb::password_scope();
    let work = || {
        let _diagnostics = capture.enter();
        let _passwords = passwords.enter();
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some(slot) = slots.get(i) else { return };
            if let Some(item) = slot.lock().ok().and_then(|mut o| o.take()) {
                each(item, capture);
            }
        }
    };
    let at_once = rustgis_data::threads::for_items(slots.len()).clamp(1, at_most.max(1));
    std::thread::scope(|scope| {
        for _ in 1..at_once {
            if std::thread::Builder::new().name("rustgis-database-open".into()).spawn_scoped(scope, work).is_err() {
                break;
            }
        }
        work();
    });
}

/// Runs one database's opens on up to `share` threads, this one among them: its login checked
/// first, alone (the first open's connection, kept open for the others to share), or, for opens
/// with no login to check, the whole first open. A refusal lands on every open; another failure
/// to connect lands on the first, and the others open side by side.
#[cfg(not(target_arch = "wasm32"))]
fn run_together(mut opens: Vec<LocalOpen>, share: usize, capture: &rustgis_data::diagnostics::Capture) {
    let Some(first) = opens.first_mut() else { return };
    let mut connected = None;
    let refused = match first.check_login() {
        Some(Ok(connection)) => {
            connected = Some(connection);
            None
        }
        Some(Err(e @ rustgis_data::DataError::Login(_))) => Some(OpenFailure::typed(e)),
        // The first open's own failure to connect: it lands that, and the others open side by side.
        Some(Err(e)) => {
            opens.remove(0).skip(Err(OpenFailure::typed(e)), false);
            wake();
            None
        }
        None => {
            let first = opens.remove(0);
            let land = first.land.clone();
            let refused = first.run();
            wake();
            // The first one's refusal, said by each of the others.
            refused.then(|| {
                land.upgrade()
                    .and_then(|slot| slot.lock().ok().and_then(|r| r.clone()))
                    .and_then(|r| r.err())
                    .unwrap_or_else(|| "the server refused the login".into())
            })
        }
    };
    if let Some(said) = refused {
        for open in opens {
            open.skip(Err(said.clone()), true);
        }
        wake();
        return;
    }
    side_by_side(opens, share, capture, |open, _| {
        open.run();
        wake();
    });
    drop(connected);
}

/// Asks the app for a frame (the waker) with nothing new to draw: what landed while the map drew
/// is said a frame after (see [`wake`] for something new to draw).
pub(crate) fn another_frame() {
    if let Some(w) = waker().lock().ok().and_then(|w| w.clone()) {
        w();
    }
}

/// How many windows a [`Tally`] keeps apart.
const WINDOWS_COUNTED: usize = 64;

/// Which kinds counted in `Batch::unread_dates`, or in `Batch::rounded_dates`, this opening has
/// already said.
#[derive(Clone, Copy, Default)]
struct KindsSaid(u8);

impl KindsSaid {
    fn bit(kind: rustgis_data::source::UnreadKind) -> u8 {
        match kind {
            rustgis_data::source::UnreadKind::Dates => 1,
            rustgis_data::source::UnreadKind::YesNo => 2,
            rustgis_data::source::UnreadKind::Numbers => 4,
        }
    }

    fn has(self, kind: rustgis_data::source::UnreadKind) -> bool {
        self.0 & Self::bit(kind) != 0
    }

    fn any(self) -> bool {
        self.0 != 0
    }

    /// The kind of the count at `i`, including the data crate's date fallback past the fields.
    fn kind_at(fields: &[rustgis_data::Field], i: usize) -> rustgis_data::source::UnreadKind {
        rustgis_data::source::unread_kind_at(fields, i)
    }

    /// Marks every kind with a nonzero count, including dates for counts past the fields.
    fn mark(&mut self, fields: &[rustgis_data::Field], counts: &[usize]) {
        for kind in rustgis_data::source::unread_dates_kinds(fields, counts) {
            self.0 |= Self::bit(kind);
        }
    }

    /// [`KindsSaid::mark`] for rounded values, as their note says them: numbers when a counted field
    /// is one, and date-times for any other counted field or when none is counted.
    fn mark_rounded(&mut self, fields: &[rustgis_data::Field], counts: &[usize]) {
        use rustgis_data::source::UnreadKind::{Dates, Numbers, YesNo};
        // The note leaves counts past the fields out of what it names.
        let kinds = rustgis_data::source::unread_dates_kinds(fields, counts.get(..fields.len()).unwrap_or(counts));
        if kinds.contains(&Numbers) {
            self.0 |= Self::bit(Numbers);
        }
        if kinds != [Numbers] {
            self.0 |= Self::bit(Dates) | Self::bit(YesNo);
        }
    }

    /// `counts` without the kinds already said. Without the fields those can't be told apart:
    /// `None`, to count nothing more.
    fn unsaid(self, info: Option<&rustgis_data::source::SourceInfo>, counts: &[usize]) -> Option<Vec<usize>> {
        let mut counts = counts.to_vec();
        if self.any() {
            self.clear_said(&info?.fields, &mut counts);
        }
        Some(counts)
    }

    fn clear_said(self, fields: &[rustgis_data::Field], counts: &mut [usize]) {
        for (i, count) in counts.iter_mut().enumerate() {
            if self.has(Self::kind_at(fields, i)) {
                *count = 0;
            }
        }
    }
}

/// Which read a batch's counts are of ([`SourceLayer::saw_unread_dates`]): its window's
/// longitude/latitude extent and, for one read in map units, its box there. Two windows in map
/// units can share a longitude/latitude extent (both read by the view's where the map can't take
/// their boxes back), so the box tells them apart.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowKey {
    extent: Extent,
    own: Option<Extent>,
}

impl From<&Extent> for WindowKey {
    fn from(extent: &Extent) -> Self {
        WindowKey { extent: *extent, own: None }
    }
}

impl From<&Window> for WindowKey {
    fn from(w: &Window) -> Self {
        WindowKey { extent: w.extent, own: w.own }
    }
}

/// What view reads found, counted for each field by its position, kept for each window read: a
/// window read again replaces its counts instead of adding to them.
#[derive(Clone, Default)]
struct Tally {
    windows: Vec<(WindowKey, Vec<usize>)>,
    /// Counts of windows past [`WINDOWS_COUNTED`], added up as they come.
    // Known limit: past 64 windows between two notice passes a window read again adds up as before;
    // keep rows' identity in `Batch` to count exactly.
    rest: Vec<usize>,
}

impl Tally {
    fn saw(&mut self, window: impl Into<WindowKey>, counts: &[usize]) {
        let window = window.into();
        let at = self.windows.iter().position(|(w, _)| *w == window);
        if counts.iter().all(|n| *n == 0) {
            if let Some(at) = at {
                self.windows.remove(at);
            }
        } else if let Some((_, kept)) = at.and_then(|at| self.windows.get_mut(at)) {
            *kept = counts.to_vec();
        } else if self.windows.len() < WINDOWS_COUNTED {
            self.windows.push((window, counts.to_vec()));
        } else {
            rustgis_data::source::add_unread_dates(&mut self.rest, counts);
        }
    }

    /// Adds the counts of `other`, a window of both counted once.
    fn take_in(&mut self, other: Tally) {
        for (window, counts) in other.windows {
            self.saw(window, &counts);
        }
        rustgis_data::source::add_unread_dates(&mut self.rest, &other.rest);
    }

    /// Removes counts whose field kind this opening has already said.
    fn clear_said(&mut self, fields: &[rustgis_data::Field], said: KindsSaid) {
        for (_, counts) in &mut self.windows {
            said.clear_said(fields, counts);
        }
        self.windows.retain(|(_, counts)| counts.iter().any(|count| *count > 0));
        said.clear_said(fields, &mut self.rest);
    }

    /// Nothing is pending.
    fn is_empty(&self) -> bool {
        self.windows.is_empty() && self.rest.iter().all(|n| *n == 0)
    }

    /// The counts of every window added up, or `None` when nothing is pending.
    fn total(&self) -> Option<Vec<usize>> {
        if self.is_empty() {
            return None;
        }
        let mut all = self.rest.clone();
        for (_, counts) in &self.windows {
            rustgis_data::source::add_unread_dates(&mut all, counts);
        }
        Some(all)
    }
}

/// What [`SourceLayer::poll`] found.
pub enum Polled {
    /// Nothing new.
    Idle,
    /// A read is still running.
    Waiting,
    /// A read finished: install its features.
    Done(Window, Box<Batch>),
    /// A read failed.
    Failed(String),
}

/// `src` reading the nested `columns` of a GeoParquet as fields too ([`SourceLayer::columns`]);
/// another kind of file, which has none to read, as it is.
fn with_columns(mut src: Box<dyn FeatureSource>, columns: &[String]) -> Box<dyn FeatureSource> {
    if !columns.is_empty() {
        src.read_columns(columns);
    }
    src
}

/// `src` read as the layer keeps it: in its given coordinate system ([`SourceLayer::parquet_crs`]),
/// which a source opened with it (as [`SourceLayer::given_crs`] gives it) has already, and with its
/// nested `columns`. A source that can't take a given system (another kind of file) is as it was.
fn as_kept(
    mut src: Box<dyn FeatureSource>,
    crs: Option<rustgis_data::raster::Crs>,
    columns: &[String],
) -> rustgis_data::Result<Box<dyn FeatureSource>> {
    if let Some(crs) = crs {
        src.assign_crs(crs)?;
    }
    Ok(with_columns(src, columns))
}

/// Why a layer's file can't be reopened: a Parquet file that lost its geometry column since the
/// layer was saved opens as a standalone table, whose rows have no place on the map (#3539); a
/// file now read as a local engineering drawing (a GeoPackage table in the undefined Cartesian
/// system, saved by an older version as longitude/latitude) is read whole, never in place, so it
/// is never drawn on the globe (#1971).
fn unservable(src: &dyn FeatureSource) -> Option<&'static str> {
    if src.coord_crs() == rustgis_data::raster::Crs::Engineering {
        return Some(
            "the file is a local engineering drawing, with no place on the globe, which is read whole, not in place: add it again with Add Data",
        );
    }
    if src.info().format == rustgis_data::source::GPKG_TABLE_FORMAT {
        return Some("the table has no geometry column, so it is a standalone table: add it again with Add Data");
    }
    (src.info().format == rustgis_data::source::parquet::TABLE_FORMAT)
        .then_some("the file has no geometry column any more, so it is a table: add it again with Add Data")
}

/// A source's file and the options it is read with ([`SourceLayer::read_identity`]): equal when
/// both read the same file by its path, or the same embedded bytes in memory, the same table and
/// with the same coordinate system, encoding and nested columns. What the file holds now isn't
/// part of it: a caller keeping a read checks the file itself.
#[derive(Clone, Debug)]
pub struct ReadIdentity {
    /// The file it reads by its path, if any.
    pub path: Option<String>,
    file_name: Option<String>,
    table: Option<String>,
    shapefile_crs: Option<rustgis_data::raster::Crs>,
    lidar_crs: Option<rustgis_data::raster::Crs>,
    dbf_encoding: Option<String>,
    columns: Vec<String>,
    parquet_crs: Option<rustgis_data::raster::Crs>,
    embedded: Option<Arc<Vec<u8>>>,
}

impl ReadIdentity {
    /// Whether it reads an embedded file, kept in the project, whose bytes never change.
    pub fn is_embedded(&self) -> bool {
        self.embedded.is_some()
    }
}

impl PartialEq for ReadIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path
            && self.file_name == other.file_name
            && self.table == other.table
            && self.shapefile_crs == other.shapefile_crs
            && self.lidar_crs == other.lidar_crs
            && self.dbf_encoding == other.dbf_encoding
            && self.columns == other.columns
            && self.parquet_crs == other.parquet_crs
            && match (&self.embedded, &other.embedded) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }
    }
}

/// The servers a live PostGIS source reads, `None` for one that can't be named: the one its next read
/// goes to and, where it has read rows, the one those came from, which the connection may have left
/// since ([`rustgis_data::source::RowsServer`]). Non-blocking.
pub fn postgis_servers(src: &dyn FeatureSource) -> Vec<Option<String>> {
    let mut servers = vec![src.postgis_server_id()];
    if let Some(read) = src.postgis_rows_server().and_then(|rows| rows.read_from())
        && !servers.contains(&read)
    {
        servers.push(read);
    }
    servers
}

impl SourceLayer {
    /// The system a point cloud's or a GeoParquet's coordinates are read in whatever the file
    /// declares, which opening the file takes: one of them is ever kept, for its kind of file.
    fn given_crs(&self) -> Option<rustgis_data::raster::Crs> {
        self.lidar_crs.or(self.parquet_crs)
    }

    /// What decides what a whole read of it gives, beside what its file holds now: compared
    /// to tell whether a read kept from earlier is still a read of the same data.
    pub fn read_identity(&self) -> ReadIdentity {
        ReadIdentity {
            path: self.path.clone(),
            file_name: self.file_name.clone(),
            table: self.table.clone(),
            shapefile_crs: self.shapefile_crs,
            lidar_crs: self.lidar_crs,
            dbf_encoding: self.dbf_encoding.clone(),
            columns: self.columns.clone(),
            parquet_crs: self.parquet_crs,
            embedded: self.embedded.clone(),
        }
    }

    /// Whether saving this source serializes a [`rustgis_data::raster::Crs`] for which `pred`
    /// holds (such as [`rustgis_data::raster::Crs::needs_wkt`], one requiring `crs-wkt`).
    /// Exhaustively destructured so any new `Crs`-bearing field forces an explicit decision.
    pub fn any_saved_crs(&self, pred: impl Fn(rustgis_data::raster::Crs) -> bool + Copy) -> bool {
        let Self {
            path: _,
            file_name: _,
            table: _,
            shapefile_crs,
            lidar_crs,
            dbf_encoding: _,
            columns: _,
            parquet_crs,
            embedded: _,
            handle: _,
            conversion_info: _,
            conversion_fallback: _,
            conversion_notes_unsaid: _,
            conversion_notes_said: _,
            unread_dates: _,
            rounded_dates: _,
            unread_kinds_said: _,
            rounded_kinds_said: _,
            null_text: _,
            null_text_said: _,
            not_utf8: _,
            not_utf8_in: _,
            not_utf8_said: _,
            read_notes: _,
            read_note_kinds: _,
            opening_notes: _,
            opening_notes_said: _,
            opening_said_here: _,
            window: _,
            render_lod: _,
            render_view: _,
            render_projection: _,
            render_drawn: _,
            pending: _,
            projection: _,
            ready_cache: _,
            byte_budget: _,
            estimated_row_bytes: _,
            remeasure: _,
            full_read: _,
            row_order: _,
            row_order_refused: _,
            saved_selection: _,
            renumber_pending: _,
            grids: _,
            window_fields: _,
            query: _,
            shown: _,
            opening: _,
            error: _,
            schema_refused: _,
            error_said: _,
            login: _,
            deferred_open: _,
            reconnect_required: _,
            limit: _,
            reads: _,
            display_read_said: _,
            noted_window: _,
            recovered: _,
            shared: _,
            retried_failed_window: _,
            area_counts: _,
            area_features: _,
            gdal: _,
            duckdb: _,
            postgis: _,
            mysql: _,
            sqlserver: _,
            saved_count: _,
            saved_count_checked: _,
        } = self;
        shapefile_crs.is_some_and(pred) || lidar_crs.is_some_and(pred) || parquet_crs.is_some_and(pred)
    }

    /// Counts for the installed read, or `None` if its features have since been changed.
    pub fn unavailable_areas(&self, features: &rustgis_data::Features) -> Option<AmbiguousAreas> {
        self.area_features.as_ref().filter(|key| Weak::ptr_eq(key, &features.allocation_key())).map(|_| self.area_counts)
    }
    /// Keeps what view reads found of values that couldn't be read as their field's type, until
    /// [`SourceLayer::take_unread_dates`] says it. Once a field kind is said, later values of that
    /// kind aren't counted: they read the same features again, and the notice says Load All
    /// Features counts them all. A later read can still introduce another field kind.
    /// Unread values and rounded ones (date-times, numbers) are counted until their own notices
    /// are said, so saying one doesn't silence the other.
    /// `window` is what the batch was read for ([`WindowKey`]: its extent, and its box in map
    /// units): reading it again replaces its counts, so the same rows aren't counted twice. Two different windows that overlap still count the rows
    /// they share twice; the notice says "so far" and Load All Features counts them all.
    pub fn saw_unread_dates(&mut self, window: impl Into<WindowKey>, unread: &[usize], rounded: &[usize]) {
        let window = window.into();
        if let Some(unread) = self.unread_kinds_said.unsaid(self.info(), unread) {
            self.unread_dates.saw(window, &unread);
        }
        if let Some(rounded) = self.rounded_kinds_said.unsaid(self.info(), rounded) {
            self.rounded_dates.saw(window, &rounded);
        }
    }

    /// What view reads found of values that couldn't be read as their date, yes/no or number
    /// field's type
    /// ([`rustgis_data::source::unread_dates_note`]) and of date-times and numbers it rounded
    /// ([`rustgis_data::source::rounded_dates_note`]), each kind once for the source.
    pub fn take_unread_dates(&mut self) -> (Option<(rustgis_data::loss::Note, &'static str)>, Option<rustgis_data::loss::Note>) {
        let Some(fields) = self.info().map(|i| i.fields.clone()) else { return (None, None) };
        let (unread, rounded) = (std::mem::take(&mut self.unread_dates).total(), std::mem::take(&mut self.rounded_dates).total());
        if unread.is_none() && rounded.is_none() {
            return (None, None);
        }
        if let Some(counts) = &unread {
            self.unread_kinds_said.mark(&fields, counts);
        }
        if let Some(counts) = &rounded {
            self.rounded_kinds_said.mark_rounded(&fields, counts);
        }
        (
            unread.and_then(|c| {
                let lead = rustgis_data::source::unread_dates_view_lead(&fields, &c)?;
                rustgis_data::source::unread_dates_note(&fields, &c).map(|note| (note, lead))
            }),
            rounded.and_then(|c| rustgis_data::source::rounded_dates_note(&fields, &c)),
        )
    }

    /// Keeps what view reads found of text values `<Null>` read as null, until
    /// [`SourceLayer::take_null_text`] says it, as [`SourceLayer::saw_unread_dates`] does for dates.
    pub fn saw_null_text(&mut self, window: impl Into<WindowKey>, counts: &[usize]) {
        if !self.null_text_said {
            self.null_text.saw(window, counts);
        }
    }

    /// What view reads found of text values `<Null>` read as null
    /// ([`rustgis_data::source::null_text_note`]), once for the source.
    pub fn take_null_text(&mut self) -> Option<rustgis_data::loss::Note> {
        let fields = self.info().map(|i| i.fields.clone())?;
        let counts = std::mem::take(&mut self.null_text).total()?;
        self.null_text_said = true;
        rustgis_data::source::null_text_note(&fields, &counts)
    }

    /// Keeps what view reads found of text values that aren't UTF-8, until
    /// [`SourceLayer::take_not_utf8`] says it, as [`SourceLayer::saw_unread_dates`] does for dates.
    pub fn saw_not_utf8(&mut self, window: impl Into<WindowKey>, counts: &[usize]) {
        if !self.not_utf8_said {
            let encoding = self.handle.as_ref().map_or("UTF-8", |h| h.text_encoding());
            // Counts of another encoding are of another opening's text: they aren't added to these.
            if self.not_utf8_in != Some(encoding) {
                self.not_utf8 = Tally::default();
            }
            self.not_utf8_in = Some(encoding);
            self.not_utf8.saw(window, counts);
        }
    }

    /// What view reads found of text values that aren't UTF-8
    /// ([`rustgis_data::source::not_utf8_note`]), once for the source.
    pub fn take_not_utf8(&mut self) -> Option<rustgis_data::loss::Note> {
        // Checked first: this runs every frame for each layer with a source, and most have nothing pending.
        if self.not_utf8.is_empty() {
            return None;
        }
        let fields = self.info().map(|i| i.fields.clone())?;
        let counts = std::mem::take(&mut self.not_utf8).total()?;
        self.not_utf8_said = true;
        rustgis_data::source::not_utf8_note(&fields, &counts, self.not_utf8_in.take().unwrap_or("UTF-8"))
    }

    /// Keeps what view reads said they lost or assumed ([`Batch::notes`]) until
    /// [`SourceLayer::take_read_notes`] says it: each kind of note once for the opening, as the
    /// next redraw reads the same features again. Two notes are one kind when they differ only in
    /// their counts ([`note_kind`]: a number starting the note or a clause, before a space); notes
    /// that differ in any other number or word are kinds of their own. Past [`READ_NOTE_KINDS`]
    /// kinds, one last note says there are more.
    pub fn saw_read_notes(&mut self, notes: &[rustgis_data::loss::Note]) {
        for note in notes.iter().filter(|n| !n.text.trim().is_empty()) {
            let kind = read_note_kind(note);
            if self.read_note_kinds.contains(&kind) {
                continue;
            }
            if self.read_note_kinds.len() >= READ_NOTE_KINDS {
                if !self.read_note_kinds.iter().any(String::is_empty) {
                    // The empty kind marks the overflow note said: no note kept has an empty kind.
                    self.read_note_kinds.push(String::new());
                    self.read_notes.push(format!(
                        "reading it for the map gave more than {READ_NOTE_KINDS} kinds of note; Load All Features lists them all"
                    ));
                }
                return;
            }
            self.read_note_kinds.push(kind);
            self.read_notes.push(note.clone());
        }
    }

    /// Queues `note` for [`SourceLayer::take_read_notes`] each time something happens to the
    /// layer, not once for the opening as [`SourceLayer::saw_read_notes`] does: only the same note
    /// still waiting to be taken isn't queued again.
    pub(crate) fn say(&mut self, note: rustgis_data::loss::Note) {
        if !self.read_notes.iter().any(|n| n.text == note.text && n.loss == note.loss) {
            self.read_notes.push(note);
        }
    }

    /// What view reads said they lost or assumed ([`Batch::notes`]) and haven't said yet, each
    /// kind once for the opening ([`SourceLayer::saw_read_notes`]).
    pub fn take_read_notes(&mut self) -> rustgis_data::loss::Notes {
        // Kept while another copy has said them: it may give them back ([`SourceLayer::unsay_opening`]).
        if !self.opening_notes.is_empty() && !self.opening_notes_said.as_ref().is_some_and(|said| said.swap(true, Ordering::Relaxed)) {
            let opening = std::mem::take(&mut self.opening_notes);
            self.opening_said_here = self.opening_notes_said.take();
            let later = std::mem::take(&mut self.read_notes);
            self.saw_read_notes(&opening);
            self.read_notes.extend(later);
        }
        std::mem::take(&mut self.read_notes)
    }

    /// What view reads lost, waiting for [`SourceLayer::take_read_notes`], which adds what opening
    /// the source said if that is still unsaid.
    pub fn read_notes(&self) -> &rustgis_data::loss::Notes {
        &self.read_notes
    }

    /// Marks `notes` said elsewhere (an export's own notices), so a view read doesn't say them again.
    pub fn read_notes_said(&mut self, notes: &[rustgis_data::loss::Note]) {
        self.saw_read_notes(notes);
        let said: Vec<_> = notes.iter().map(read_note_kind).collect();
        self.read_notes.retain(|waiting| !said.contains(&read_note_kind(waiting)));
    }

    /// `copy`, made of this one, has said what its reads lost: no kind of it is said again here.
    /// Nothing for a source opened afresh since.
    pub fn read_notes_said_by(&mut self, copy: &SourceLayer) {
        if !self.same_opening(copy) {
            return;
        }
        for kind in &copy.read_note_kinds {
            if !self.read_note_kinds.contains(kind) {
                self.read_note_kinds.push(kind.clone());
            }
        }
        self.read_notes.retain(|waiting| !copy.read_note_kinds.contains(&read_note_kind(waiting)));
    }

    /// What opening it said here reached no one (an output drawn on this copy was cancelled): the
    /// layer it was made of says it.
    pub fn unsay_opening(&mut self) {
        if let Some(said) = self.opening_said_here.take() {
            said.store(false, Ordering::Relaxed);
        }
    }

    /// Whether a read of it gave notes, said or not.
    pub fn has_read_notes(&self) -> bool {
        !self.read_note_kinds.is_empty()
    }

    /// Forgets which read notes were said, so the next view read says them again: the source was
    /// opened anew, its file written, or it is a copy an output is drawn on. A page copy made before
    /// the command gives none of its own back, but not because of this: the engine lands a copy's
    /// notes only when it was made at the project's current revision (`Session::land_noted`).
    pub fn forget_read_notes(&mut self) {
        self.read_notes.clear();
        self.read_note_kinds.clear();
        self.opening_notes.clear();
        self.opening_notes_said = None;
        self.opening_said_here = None;
    }

    /// For an undo snapshot: drops the notes not yet said, which the live layer says, and keeps
    /// the kinds, so a snapshot of another opening restored later doesn't say them again.
    pub fn hold_read_notes(&mut self) {
        self.read_notes.clear();
        self.opening_notes.clear();
        self.opening_notes_said = None;
    }

    /// After undo, redo or a rollback restores this layer: the same opening as `live` (the layer
    /// it replaces) keeps what `live` has said and has still to say, as restoring the project
    /// doesn't read the source again. Another opening keeps its own.
    pub fn keep_read_notes(&mut self, live: &SourceLayer) {
        if self.same_opening(live) {
            self.read_notes.clone_from(&live.read_notes);
            self.read_note_kinds.clone_from(&live.read_note_kinds);
            self.opening_notes.clone_from(&live.opening_notes);
            self.opening_notes_said.clone_from(&live.opening_notes_said);
            self.unread_kinds_said = live.unread_kinds_said;
            self.rounded_kinds_said = live.rounded_kinds_said;
            if let Some(fields) = self.info().map(|info| info.fields.clone()) {
                self.unread_dates.clear_said(&fields, self.unread_kinds_said);
                self.rounded_dates.clear_said(&fields, self.rounded_kinds_said);
            }
        }
    }

    /// Whether another installed window needs its retained display expressions checked.
    pub fn take_display_window(&mut self) -> bool {
        if self.reads == self.display_read_said {
            return false;
        }
        self.display_read_said = self.reads;
        true
    }

    /// [`SourceLayer::take_display_window`] for the map's own layer: not the window a copy of it
    /// read first and gave as news ([`SourceLayer::take_noted`]), looked at already. The first
    /// window the layer looks at takes that mark: one come back to later is looked at again.
    pub fn take_display_news(&mut self) -> bool {
        if !self.take_display_window() {
            return false;
        }
        match (self.noted_window.take(), &self.window) {
            (Some((noted, query)), Some(window)) => noted != WindowKey::from(window) || query != self.query,
            _ => true,
        }
    }

    /// The original local file, excluding embedded data, databases and query results.
    pub fn linked_file(&self) -> Option<&str> {
        if self.embedded.is_some() || self.postgis.is_some() || self.mysql.is_some() || self.sqlserver.is_some() {
            return None;
        }
        let p = if let Some(g) = &self.gdal {
            Some(g.path.as_str())
        } else if let Some(d) = &self.duckdb {
            if d.sql.is_some() || d.table.is_none() { None } else { d.database.as_deref() }
        } else {
            self.path.as_deref()
        };
        p.filter(|p| crate::paths::is_local(p))
    }

    /// Whether this layer shows a conversion of an original that is not a local file
    /// ([`SourceLayer::linked_file`]): a GDAL dataset or a DuckDB file's table at an address.
    pub fn converted_from_address(&self) -> bool {
        self.embedded.is_none()
            && !self.is_database()
            && self.linked_file().is_none()
            && (self.gdal.is_some() || self.duckdb.as_ref().is_some_and(|d| d.sql.is_none() && d.table.is_some()))
    }

    /// A read failure with the linked file and the repair action, when it has a local source.
    /// The caller supplies the layer's current name, which can differ from the file's name.
    pub fn read_error(&self) -> Option<String> {
        let error = self.error.as_ref()?;
        Some(match self.linked_file() {
            Some(path) if rustgis_data::error::ErrorCode::from_message(error).is_some() => {
                rustgis_data::error::ErrorCode::with_context(error, format!("could not read {path}; {REPAIR_SOURCE}"))
            }
            Some(path) => format!("could not read {path}: {error}; {REPAIR_SOURCE}"),
            None => error.clone(),
        })
    }

    /// Clears a recovered failure, retaining any unresolved window-numbering refusal.
    pub fn clear_error(&mut self) {
        // Counted only with one to clear: a whole-source draw clears on every frame.
        self.recovered = self.recovered.wrapping_add(u64::from(self.error.is_some()));
        self.schema_refused = false;
        self.error = self.row_order_refused.then(|| window::ROW_ORDER_REFUSAL.to_string());
        self.error_said = None;
    }

    /// Whether the window is the empty stand-in for a failed read ([`Window::failed`]).
    pub fn has_failed_window(&self) -> bool {
        self.window.is_some_and(|w| w.failed)
    }

    /// A whole-source draw can succeed while the window still cannot number its rows.
    pub fn clear_whole_draw_error(&mut self) {
        if !self.numbering_refused() {
            self.clear_error();
        }
    }

    /// Whether it has an error that [`SourceLayer::clear_whole_draw_error`] clears.
    pub fn whole_draw_clears_error(&self) -> bool {
        self.error.is_some() && !self.numbering_refused()
    }

    fn numbering_refused(&self) -> bool {
        self.row_order_refused && self.error.as_deref() == Some(window::ROW_ORDER_REFUSAL)
    }

    /// Takes each persistent read failure once, so redraws do not repeat its notice. A successful
    /// read, or an explicit reopen/repair, allows a later failure to be reported.
    pub fn error_unsaid(&mut self) -> Option<String> {
        if self.error == self.error_said {
            return None;
        }
        let error = self.error.clone();
        self.error_said.clone_from(&error);
        error
    }

    /// Opens a replacement with fresh handles, windows, caches and selection.
    pub fn relinked(&self, path: &str, table: Option<&str>) -> Result<SourceLayer, String> {
        self.relinked_for_fields(path, table, &[])
    }

    /// Opens a replacement, decoding linked GeoJSON properties in the layer's saved order.
    pub fn relinked_for_fields(&self, path: &str, table: Option<&str>, fields: &[rustgis_data::Field]) -> Result<SourceLayer, String> {
        use rustgis_data::loss::{Counted, Finder, Note, Tally};
        if self.embedded.is_some() || self.postgis.is_some() || self.mysql.is_some() || self.sqlserver.is_some() {
            return Err("the layer reads a database or data kept in the project: there's no file to repair".into());
        }
        let mut new = SourceLayer {
            shapefile_crs: self.shapefile_crs,
            lidar_crs: self.lidar_crs.filter(|_| rustgis_data::vpc::is_cloud_path(path)),
            dbf_encoding: self.dbf_encoding.clone().filter(|_| {
                let lower = path.to_ascii_lowercase();
                lower.ends_with(".shp") || lower.ends_with(".zip")
            }),
            // A GeoParquet's nested columns, for a GeoParquet only.
            columns: self
                .columns
                .clone()
                .into_iter()
                .filter(|_| [".parquet", ".geoparquet"].iter().any(|e| path.to_ascii_lowercase().ends_with(e)))
                .collect(),
            // A GeoParquet's given system, for a GeoParquet only.
            parquet_crs: self.parquet_crs.filter(|_| [".parquet", ".geoparquet"].iter().any(|e| path.to_ascii_lowercase().ends_with(e))),
            limit: self.limit,
            byte_budget: self.byte_budget,
            ..Default::default()
        };
        let mut conversion_notes = rustgis_data::loss::Notes::new();
        #[cfg_attr(target_arch = "wasm32", expect(unused_mut, reason = "only the desktop converts files"))]
        let mut conversion_zm_dropped = false;
        let declared_empty;
        if let Some(g) = &self.gdal {
            #[cfg(target_arch = "wasm32")]
            {
                let _ = g;
                return Err("GDAL files are repaired in the desktop app".into());
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let layer = table.unwrap_or(&g.layer);
                let fresh = rustgis_data::source::gdal::convert_one_fresh(std::path::Path::new(path), layer, g.family, g.crs.as_deref())
                    .map_err(|e| format!("{path}: {e}"))?;
                conversion_zm_dropped = fresh.notes.iter().any(|n| n.loss == Some(rustgis_data::loss::LossCode::DroppedZm));
                conversion_notes = fresh.notes;
                declared_empty = fresh.empty;
                new.path = Some(fresh.path.display().to_string());
                let handle = rustgis_data::source::fgb::FgbSource::open_converted_path(
                    &fresh.path,
                    layer,
                    std::path::Path::new(path),
                    Some(fresh.workspace),
                )
                .map_err(|e| format!("{path}: {e}"))?;
                new.handle = Some(Arc::new(handle));
                new.gdal = Some(GdalOrigin { path: path.into(), layer: layer.into(), ..g.clone() });
            }
        } else if let Some(d) = &self.duckdb {
            if d.sql.is_some() || d.table.is_none() {
                return Err("a layer from a DuckDB query is read again by running the query (Add Data From SQL), not repaired".into());
            }
            #[cfg(target_arch = "wasm32")]
            return Err("DuckDB files are repaired in the desktop app".into());
            #[cfg(not(target_arch = "wasm32"))]
            {
                let d =
                    DuckdbOrigin { database: Some(path.into()), table: table.map(String::from).or_else(|| d.table.clone()), ..d.clone() };
                use rustgis_data::source::duckdb;
                let database = duckdb::Database::File(path.into());
                let name = d.table.as_deref().ok_or_else(|| format!("{path}: the DuckDB layer has no table"))?;
                let table = duckdb::find_table_of(&database, name).map_err(|e| format!("{path}: {e}"))?;
                let fresh = duckdb::convert_table_fresh(std::path::Path::new(path), &table, d.family, d.crs.as_deref())
                    .map_err(|e| format!("{path}: {e}"))?;
                let out = fresh.output;
                if out.skipped > 0 {
                    // A row is a feature: one without geometry isn't added, and its values go with it.
                    conversion_notes.push(Note::tallied(
                        Some(rustgis_data::loss::LossCode::DroppedFeature),
                        Tally::new(Finder::Duckdb, Counted::RowsWithoutGeometry, Some(out.skipped)),
                    ));
                }
                if out.other_family > 0 {
                    conversion_notes
                        .push(Note::tallied(None, Tally::new(Finder::Duckdb, Counted::OtherGeometryType, Some(out.other_family))));
                }
                let part = out.parts.first().ok_or_else(|| format!("{path}: the table returns no {}", d.family.label()))?;
                declared_empty = part.count == 0;
                new.path = Some(part.path.display().to_string());
                let handle = rustgis_data::source::parquet::ParquetSource::open_converted_path(
                    &part.path,
                    name,
                    Some(std::path::Path::new(path)),
                    Some(fresh.workspace),
                )
                .map_err(|e| format!("{path}: {e}"))?;
                new.handle = Some(Arc::new(handle));
                new.duckdb = Some(d);
            }
        } else {
            declared_empty = false;
            new.path = Some(path.into());
            new.table = table.map(String::from).or_else(|| self.table.clone());
            let lower = path.to_ascii_lowercase();
            if lower.ends_with(".gpkg")
                && let Ok(layers) = rustgis_data::source::layers(std::path::Path::new(path))
            {
                let list = layers.join(", ");
                if new.table.is_none() && layers.len() > 1 {
                    return Err(format!("{path} holds several tables ({list}): choose one (\"table\")"));
                }
                if let Some(t) = &new.table
                    && !layers.contains(t)
                {
                    return Err(format!("{path} has no table '{t}' (it has {list}): choose one (\"table\")"));
                }
            }
            // The name of a GeoParquet of one geometry column, chosen for the repair as Add Data's
            // `"layer"` takes it, is its main column, which nothing needs saying of; unless it is also
            // the name of a geometry column that can't be read, which is then refused. The column the
            // layer kept is a column alone: the opening below refuses a file without it.
            if (lower.ends_with(".parquet") || lower.ends_with(".geoparquet"))
                && let Some(t) = table.filter(|t| self.table.as_deref() != Some(*t))
                && std::path::Path::new(path).file_stem().and_then(|s| s.to_str()) == Some(t)
                && let Ok(columns) = rustgis_data::source::parquet::geometry_columns(std::path::Path::new(path))
                && columns.main
                && columns.names.len() == 1
                && !columns.unread.iter().any(|u| u == t)
            {
                new.table = None;
            }
        }
        let named = |e: &str| rustgis_data::diagnostics::message_with_address(path, e);
        if new.handle.is_none() {
            if path.to_ascii_lowercase().ends_with(".fgb") {
                // Repair/reload prepare and probe a complete candidate on the caller's worker.
                // A project-restored source instead uses open()'s asynchronous classification.
                new.handle = Some(Arc::from(
                    rustgis_data::source::open_path(std::path::Path::new(path), new.table.as_deref())
                        .and_then(|s| as_kept(s, new.parquet_crs, &new.columns))
                        .map_err(|e| named(&e.to_string()))?,
                ));
            } else {
                new.open_for_fields(fields).map_err(|e| named(&e))?;
                // `relinked_for_fields` folds `new.info().notes` into `conversion_info` below so
                // its callers (`repair::install` and `restored_conversion`) report them once.
                new.forget_read_notes();
            }
        }
        // Opening a header alone doesn't establish that its payload is readable. Probe the
        // candidate, never the live source, before the caller commits the replacement.
        let handle = new.handle.as_deref().ok_or_else(|| named("the replacement source didn't open"))?;
        let probe = handle.read(&Request { extent: None, limit: 1, own: None }).map_err(|e| named(&e.to_string()))?;
        if probe.features.is_empty() && probe.skipped > 0 {
            return Err(named(&format!(
                "no readable features found while checking the replacement ({} rows could not be read)",
                probe.skipped
            )));
        }
        if probe.skipped > 0 {
            // A probe of one feature: the reads that follow count these rows as they say them.
            conversion_notes.push(Note::tallied(None, Tally::new(Finder::Rustgis, Counted::UnreadableRows, probe.skipped.try_into().ok())));
        }
        if let Some(info) = new.info() {
            let mut info = info.clone();
            info.notes.extend(conversion_notes);
            info.zm_dropped |= conversion_zm_dropped;
            if declared_empty && probe.complete && probe.features.is_empty() && probe.skipped == 0 {
                info.count = Some(0);
            }
            // Empty GeoParquet has no observed geometry_types. Only an actual, complete zero-row
            // conversion may inherit its selected family's declaration.
            if info.count == Some(0)
                && info.geometry_type == rustgis_data::GeometryType::None
                && let Some(d) = &new.duckdb
            {
                info.geometry_type = match d.family {
                    rustgis_data::source::Family::Points => rustgis_data::GeometryType::Point,
                    rustgis_data::source::Family::Lines => rustgis_data::GeometryType::Polyline,
                    rustgis_data::source::Family::Polygons => rustgis_data::GeometryType::Polygon,
                };
            }
            new.conversion_info = Some(info);
        }
        let lower = path.to_ascii_lowercase();
        if self.duckdb.is_none() && (lower.ends_with(".parquet") || lower.ends_with(".geoparquet")) {
            new.table = new.handle.as_deref().and_then(|h| h.geometry_column()).map(str::to_string);
        }
        new.saved_count = new.info().and_then(|i| i.count);
        new.saved_count_checked = true;
        Ok(new)
    }

    /// The system its features are given in ([`FeatureSource::coord_crs`]): the file's own for a
    /// file read in place; longitude/latitude until it is open.
    pub fn coord_crs(&self) -> rustgis_data::raster::Crs {
        self.handle.as_ref().map_or(rustgis_data::raster::Crs::LonLat, |h| h.coord_crs())
    }

    /// Whether the source says each polygon lies on the left of its rings
    /// ([`rustgis_data::source::FeatureSource::polygon_on_left`]); `None` while it isn't open.
    pub fn polygon_on_left(&self) -> Option<bool> {
        self.handle.as_ref().map(|h| h.polygon_on_left())
    }

    /// A numeric field's range across the whole source, when it states one ([`FeatureSource::field_range`]);
    /// `None` while the source isn't open (before a project's reopen finishes, say).
    pub fn field_range(&self, field: &str) -> Option<(f64, f64)> {
        self.handle.as_ref()?.field_range(field)
    }

    /// Its source's number of features, when known exactly: a database's can be an estimate.
    pub fn exact_count(&self) -> Option<u64> {
        let database = self.postgis.is_some() || self.mysql.is_some() || self.sqlserver.is_some();
        self.info().filter(|_| !database)?.count
    }

    /// Whether the `n` features read from it are all its source holds: asked of the source when
    /// its count may be wrong ([`FeatureSource::holds_more_than`], #2898), else by its exact count.
    pub fn holds_only(&self, n: u64) -> bool {
        self.handle.as_ref().map_or(self.exact_count() == Some(n), |h| source_holds_only(h.as_ref(), self.exact_count(), n))
    }

    /// Whether its source tests its features against a box in its own system
    /// ([`FeatureSource::reads_own_box`]); no until it is open.
    pub fn reads_own_box(&self) -> bool {
        self.handle.as_ref().is_some_and(|h| h.reads_own_box())
    }

    /// A source that can be read whole a chunk at a time, for an export.
    pub fn visit_source(&self) -> Option<Arc<dyn FeatureSource>> {
        self.handle.as_ref().filter(|h| h.visits_chunks()).cloned()
    }

    /// [`SourceLayer::visit_source`] for a legend's counts, which every drawing of the page reads
    /// again: not a live service's or database table's, which a tool or an export may page
    /// through whole, and never past the refusal of an incompatible schema.
    pub fn count_source(&self) -> Option<Arc<dyn FeatureSource>> {
        let database = self.postgis.is_some() || self.mysql.is_some() || self.sqlserver.is_some();
        self.visit_source().filter(|h| !self.schema_refused && !database && h.info().format != rustgis_data::source::arcgis::FORMAT)
    }

    /// A source that can provide all features in an extent a chunk at a time.
    pub(super) fn visit_extent_source(&self) -> Option<Arc<dyn FeatureSource>> {
        self.handle.as_ref().filter(|h| h.visits_extent_chunks()).cloned()
    }

    pub(super) fn extent_source(&self) -> Option<(&Arc<dyn FeatureSource>, Extent)> {
        let source = self.handle.as_ref()?;
        Some((source, source.complete_extent_bounds()?))
    }

    /// A source capable of a complete, ordered render traversal. An incompatible schema must
    /// not bypass its refusal. Other read/render errors retain the handle for recovery/retry.
    pub fn chunk_source(&self) -> Option<Arc<dyn FeatureSource>> {
        self.handle.as_ref().filter(|h| !self.schema_refused && h.streams_chunks()).cloned()
    }

    /// Cached server identity of a live PostGIS source, non-blocking (safe on the UI thread).
    pub fn postgis_server_id(&self) -> Option<String> {
        self.handle.as_deref().and_then(FeatureSource::postgis_server_id)
    }

    /// The servers a PostGIS source reads, as [`postgis_servers`] gives them; one that isn't known
    /// while it isn't open.
    pub fn postgis_servers(&self) -> Vec<Option<String>> {
        self.handle.as_deref().map_or_else(|| vec![None], postgis_servers)
    }

    /// Cloned live source handle, when open, so background guards can observe reconnect
    /// invalidation directly without waiting for a session-side refresh.
    pub fn source_handle(&self) -> Option<Arc<dyn FeatureSource>> {
        self.handle.clone()
    }

    /// Reuses a complete source's thinning decision for a projection and LOD level. Both
    /// outcomes are retained across render snapshots; failed calculations are retried. The
    /// bounded cache follows the open handle, and explicit source resets discard it.
    pub fn cached_thinning(
        &self,
        projection: &str,
        level: i32,
        calculate: impl FnOnce() -> rustgis_data::Result<bool>,
    ) -> rustgis_data::Result<bool> {
        let Some(handle) = &self.handle else { return calculate() };
        // Calculations insert only on success, so an escaped source panic leaves a valid
        // cache. Recover the guard so later frames can cache successful decisions again.
        let mut cache = self.render_lod.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.get_or_try_insert(handle, projection, level, calculate)
    }

    /// The chunks a frame drew from the source's last view, with their projected and display
    /// geometry, when that view was read for a longitude/latitude box holding `near`, drawn for
    /// `key` (the projection and datum grids, as the renderer names them) and holding at most
    /// `room` bytes (#1065). They hold rows only: the drawing takes the layer's look from the
    /// layer, its rows and geometry from them ([`crate::Layer::draw_rows_of`]).
    pub fn kept_view(&self, key: &str, near: &Extent, room: usize) -> Option<Arc<Vec<crate::Layer>>> {
        let handle = self.handle.as_ref()?;
        self.render_view.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(handle, key, near, room)
    }

    /// Whether a frame at resolution `res` (map units a pixel) should read a view wider than it
    /// draws, to keep it for the frames after: not after a view as coarse or coarser was too large
    /// to keep.
    pub fn view_worth_keeping(&self, key: &str, res: f64) -> bool {
        let Some(handle) = &self.handle else { return false };
        self.render_view.lock().unwrap_or_else(std::sync::PoisonError::into_inner).worth_keeping(handle, key, res)
    }

    /// Keeps the chunks a frame at resolution `res` drew from a view read for `read`, with the
    /// bytes they hold, in place of the last view kept; `None` says they came to more than may be
    /// kept.
    pub fn keep_view(&self, key: &str, read: Extent, res: f64, chunks: Option<(Vec<crate::Layer>, usize)>) {
        let Some(handle) = &self.handle else { return };
        self.render_view.lock().unwrap_or_else(std::sync::PoisonError::into_inner).put(handle, key, read, res, chunks);
    }

    /// Retained projected geometry and its row IDs, beside a source's view and drawn-box index.
    pub fn projected_bytes(&self) -> usize {
        self.render_projection.lock().unwrap_or_else(std::sync::PoisonError::into_inner).bytes()
    }

    /// Drops projected geometry when the opened source can no longer vouch for its coordinates.
    pub fn clear_projected_chunks(&self) {
        self.render_projection.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
    }

    /// Starts a frame that can reuse projected geometry from a stable linked source.
    pub fn projection_frame(&self, key: &str, share: usize) -> Option<ProjectionFrame> {
        let handle = self.handle.as_ref()?;
        let planned = rustgis_data::memory::planned(0, VIEW_BYTES, 1);
        // Hold both caches through admission so a publisher cannot release its reservation
        // between measuring its bytes and starting the frame. A later reservation invalidates the frame.
        let drawn = self.render_drawn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let view = self.render_view.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let room = drawn.room(share).saturating_sub(drawn.bytes()).min(KEPT_VIEW_BYTES).saturating_sub(view.bytes());
        let limit = planned.min(room);
        render_projection::ProjectedChunks::begin(&self.render_projection, handle, key, limit)
    }

    /// Makes room for a kept view or drawn-box index before allocating its buffers.
    pub fn pause_projected_chunks(&self) -> ProjectionPause {
        render_projection::ProjectedChunks::pause(&self.render_projection)
    }

    /// Lets the drawn-box index, kept view and chunk projections go when they hold more than `room` bytes
    /// between them.
    pub fn trim_kept_view(&self, room: usize) {
        let mut drawn = self.render_drawn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        drawn.trim(room);
        let left = room.saturating_sub(drawn.bytes());
        drop(drawn);
        let mut view = self.render_view.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        view.trim(left);
        let left = left.saturating_sub(view.bytes());
        drop(view);
        self.render_projection.lock().unwrap_or_else(std::sync::PoisonError::into_inner).trim(left);
    }

    /// The source's features indexed by their boxes as drawn for `key` (the projection and datum
    /// grids, as the renderer names them), when a frame that read them all made one (#2788).
    pub fn drawn_index(&self, key: &str) -> Option<Arc<DrawnBoxes>> {
        let handle = self.handle.as_ref()?;
        self.render_drawn.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(handle, key)
    }

    /// Whether a frame reading every feature for `key` should gather their drawn boxes to make
    /// an index: not when one is kept, or was too large to keep.
    pub fn drawn_index_wanted(&self, key: &str, share: usize) -> bool {
        let Some(handle) = &self.handle else { return false };
        self.render_drawn.lock().unwrap_or_else(std::sync::PoisonError::into_inner).wanted(handle, key, share)
    }

    /// Reserves the projection share before allocating boxes for a drawn index.
    pub fn gather_drawn_boxes(&self, count: usize) -> Option<PendingDrawnBoxes> {
        let reservation = self.pause_projected_chunks();
        let mut boxes = Vec::new();
        boxes.try_reserve_exact(count).ok()?;
        Some(PendingDrawnBoxes { boxes, reservation })
    }

    /// Packs the boxes as drawn (feature id, box) a frame gathered for `key` from a read of every
    /// feature into an index, off that frame: on a worker on the desktop, as the packing takes
    /// seconds for millions of features. It is kept when it fits `share` bytes (the source's share
    /// of the map's view memory beside its interaction rows), the kept view then trimmed to what
    /// is left; otherwise none is gathered again for `key`. Nothing is packed when an index is
    /// kept or being packed for `key`; one whose worker can't start is gathered again.
    pub fn index_drawn_boxes(&self, key: &str, pending: PendingDrawnBoxes, share: usize) {
        let Some(handle) = self.handle.as_ref() else { return };
        let lock =
            |m: &Mutex<drawn_index::DrawnIndex>| m.lock().unwrap_or_else(std::sync::PoisonError::into_inner).begin(handle, key, share);
        let Some(ticket) = lock(&self.render_drawn) else { return };
        let (drawn, view) = (Arc::clone(&self.render_drawn), Arc::clone(&self.render_view));
        let slot = Arc::clone(&drawn);
        let pack = move || {
            // Keep this reservation until the worker installs or drops the index and trims the view.
            let PendingDrawnBoxes { boxes, reservation: _reservation } = pending;
            // Given up once this packing is no longer the one the slot waits for.
            let replaced = || slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).building_ticket() != Some(ticket);
            let index = DrawnBoxes::new(boxes, replaced);
            // The kept view is trimmed to the room the index leaves only when the index is kept.
            let left = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).finish(ticket, index, share);
            if let Some(left) = left {
                view.lock().unwrap_or_else(std::sync::PoisonError::into_inner).trim(left);
            }
        };
        #[cfg(target_arch = "wasm32")]
        {
            let _ = &drawn;
            pack();
        }
        #[cfg(not(target_arch = "wasm32"))]
        if std::thread::Builder::new().name("rustgis-drawn-index".into()).spawn(pack).is_err() {
            drawn.lock().unwrap_or_else(std::sync::PoisonError::into_inner).finish(ticket, None, share);
        }
    }

    /// Keeps no index for `key`: its boxes, `need` bytes, were too large to gather; they are
    /// gathered again once the source's share has that much room.
    pub fn refuse_drawn_index(&self, key: &str, need: usize) {
        let Some(handle) = &self.handle else { return };
        self.render_drawn.lock().unwrap_or_else(std::sync::PoisonError::into_inner).refuse(handle, key, need);
    }

    /// Whether an index is being packed for `key` ([`SourceLayer::index_drawn_boxes`]).
    pub fn drawn_index_building(&self, key: &str) -> bool {
        let Some(handle) = &self.handle else { return false };
        self.render_drawn.lock().unwrap_or_else(std::sync::PoisonError::into_inner).building(handle, key)
    }

    /// The memory the drawn-box index holds.
    pub fn drawn_index_bytes(&self) -> usize {
        self.render_drawn.lock().unwrap_or_else(std::sync::PoisonError::into_inner).bytes()
    }

    /// Puts the kept chunks drawn again, with the geometry drawing made of them, in place of
    /// `drawn`, the ones [`SourceLayer::kept_view`] gave, while those are still what is kept.
    pub fn refresh_kept_view(&self, key: &str, drawn: &Arc<Vec<crate::Layer>>, chunks: Vec<crate::Layer>, bytes: usize) {
        let Some(handle) = &self.handle else { return };
        self.render_view.lock().unwrap_or_else(std::sync::PoisonError::into_inner).refresh(handle, key, drawn, chunks, bytes);
    }

    /// Retained interaction bytes assigned by the map, or the standalone default.
    pub fn budget(&self) -> usize {
        if self.byte_budget == 0 { VIEW_BYTES } else { self.byte_budget }
    }

    /// A source read from a file on disk.
    pub fn from_path(path: impl Into<String>, table: Option<String>, handle: Box<dyn FeatureSource>) -> Self {
        let saved_count = handle.info().count;
        SourceLayer {
            path: Some(path.into()),
            table,
            handle: Some(Arc::from(handle)),
            saved_count,
            saved_count_checked: true,
            ..SourceLayer::default()
        }
    }

    /// A PostGIS table read live.
    pub fn from_postgis(origin: PostgisOrigin, handle: Box<dyn FeatureSource>) -> Self {
        SourceLayer { postgis: Some(origin), handle: Some(Arc::from(handle)), saved_count_checked: true, ..SourceLayer::default() }
    }

    /// A MySQL or MariaDB table read live.
    pub fn from_mysql(origin: MysqlOrigin, handle: Box<dyn FeatureSource>) -> Self {
        SourceLayer { mysql: Some(origin), handle: Some(Arc::from(handle)), saved_count_checked: true, ..SourceLayer::default() }
    }

    /// A SQL Server table read live.
    pub fn from_sqlserver(origin: SqlServerOrigin, handle: Box<dyn FeatureSource>) -> Self {
        SourceLayer { sqlserver: Some(origin), handle: Some(Arc::from(handle)), saved_count_checked: true, ..SourceLayer::default() }
    }

    /// A source read from a file's bytes, kept in the project.
    pub fn from_bytes(file_name: impl Into<String>, bytes: Arc<Vec<u8>>, table: Option<String>, handle: Box<dyn FeatureSource>) -> Self {
        SourceLayer {
            file_name: Some(file_name.into()),
            embedded: Some(bytes),
            table,
            handle: Some(Arc::from(handle)),
            saved_count_checked: true,
            ..SourceLayer::default()
        }
    }

    /// Whether the last open refused this source's header for a schema mismatch.
    pub fn is_schema_refused(&self) -> bool {
        self.schema_refused
    }

    /// Compares a newly opened linked source's count against `saved_count` once per deserialized
    /// project, returning a plain notice when features disappeared and updating `saved_count`.
    /// Keeps the check pending when the open reports no count; skips embedded uploads and live
    /// databases.
    fn check_saved_feature_count(&mut self, current: Option<u64>) -> Option<rustgis_data::loss::Note> {
        if self.embedded.is_some() || self.is_database() {
            self.saved_count_checked = true;
            return None;
        }
        let note =
            if !self.saved_count_checked { fewer_features_note(current, self.saved_count, "when the project was saved") } else { None };
        if current.is_some() {
            self.saved_count = current;
            self.saved_count_checked = true;
        }
        note
    }

    /// Records the one-time saved-count check for an already opened source after the owning
    /// layer has accepted its schema.
    pub(crate) fn record_saved_count_drop(&mut self) {
        if let Some(note) = self.check_saved_feature_count(self.info().and_then(|i| i.count)) {
            self.saw_read_notes(&[note]);
        }
    }

    /// Installs only a successfully opened provenance conversion, preserving this layer's
    /// settings and read generation while discarding state belonging to its previous reader.
    #[cfg(not(target_arch = "wasm32"))]
    fn restored_conversion(&mut self, candidate: Result<SourceLayer, String>) -> Result<(), String> {
        match candidate {
            Ok(new) => {
                self.path = new.path;
                self.handle = new.handle;
                self.conversion_info = new.conversion_info;
                self.conversion_notes_unsaid = self.conversion_info.as_ref().map(|info| info.notes.clone()).unwrap_or_default();
                if let Some(note) = self.check_saved_feature_count(self.info().and_then(|i| i.count)) {
                    self.conversion_notes_unsaid.push(note);
                }
                self.conversion_notes_said = None;
                self.opening_notes.clear();
                self.opening_notes_said = None;
                self.opening = None;
                self.reset();
                self.clear_error();
                self.login = false;
                Ok(())
            }
            Err(e) => {
                self.error = Some(e.clone());
                self.login = false;
                Err(e)
            }
        }
    }

    /// Opens a standalone source in its inferred or declared field order. Web addresses and
    /// native FlatGeobuf date scans open off the frame and return `Ok` while pending.
    pub fn open(&mut self) -> Result<(), String> {
        self.open_for_fields(&[])
    }

    /// Opens a linked layer with its saved field order where the file supports name-based reads.
    pub(crate) fn open_for_fields(&mut self, fields: &[rustgis_data::Field]) -> Result<(), String> {
        self.open_fields(fields, false, false, false)
    }

    /// Restores a saved source, reopening point clouds off the frame when the session asks.
    #[cfg(test)]
    pub(crate) fn open_saved(&mut self, fields: &[rustgis_data::Field], defer_point_clouds: bool) -> Result<(), String> {
        self.open_fields(fields, true, defer_point_clouds, false)
    }

    /// Restores a saved source for a [`crate::Layer`], deferring the saved-count check on
    /// synchronous GeoJSON opens until the layer accepts the file's schema.
    pub(crate) fn open_saved_for_layer(&mut self, fields: &[rustgis_data::Field], defer_point_clouds: bool) -> Result<(), String> {
        self.open_fields(fields, true, defer_point_clouds, true)
    }

    /// The DuckDB database file whose table this layer shows converted, when it shows a table of a
    /// file (not a query's result, nor a table on a server): its conversion is made again from it.
    #[cfg(not(target_arch = "wasm32"))]
    fn duckdb_file_table(&self) -> Option<&str> {
        use rustgis_data::source::duckdb::Database;
        let d = self.duckdb.as_ref().filter(|d| d.sql.is_none() && d.table.is_some())?;
        d.database.as_deref().filter(|database| matches!(Database::parse(database), Database::File(_)))
    }

    /// The file this layer shows converted, which its conversion is made from: GDAL's original,
    /// or a DuckDB file whose table it shows.
    #[cfg(not(target_arch = "wasm32"))]
    fn converted_from(&self) -> Option<&str> {
        match &self.gdal {
            Some(g) => Some(&g.path),
            None => self.duckdb_file_table(),
        }
    }

    /// [`SourceLayer::converted_from`] when opening this layer makes its conversion again: its
    /// converted file is gone, or is there but not kept for good (outside its program's cache, or
    /// in a reload's workspace).
    #[cfg(not(target_arch = "wasm32"))]
    fn reconverted_from(&self) -> Option<&str> {
        let path = std::path::Path::new(self.path.as_deref()?);
        let cache = if self.gdal.is_some() { rustgis_data::source::gdal::cache_dir() } else { rustgis_data::source::duckdb::cache_dir() };
        self.converted_from().filter(|_| !path.exists() || !persistent_conversion(path, cache))
    }

    /// The note this layer shows its saved conversion with when making it again failed with
    /// `error`: only when that conversion is still there and not in a reload's workspace.
    #[cfg(not(target_arch = "wasm32"))]
    fn saved_conversion_note(&self, original: &str, error: &str) -> Option<String> {
        let path = std::path::Path::new(self.path.as_deref()?);
        let temporary = if self.gdal.is_some() {
            rustgis_data::source::gdal::ReloadWorkspace::contains_file(path)
        } else {
            rustgis_data::source::duckdb::ReloadWorkspace::contains_file(path)
        };
        (path.exists() && !temporary).then(|| format!("re-reading {original} failed ({error}); showing the saved conversion"))
    }

    /// Whether opening this saved layer makes its conversion again ([`SourceLayer::reconverted_from`]):
    /// a GDAL layer's, or a DuckDB file's table's. A window does that off the frame
    /// ([`SourceLayer::reconvert_off_frame`]); the command line, scripts and steps in place.
    pub fn reconverts_at_open(&self) -> bool {
        #[cfg(target_arch = "wasm32")]
        let reconverted = || false;
        #[cfg(not(target_arch = "wasm32"))]
        let reconverted = || self.reconverted_from().is_some();
        self.embedded.is_none()
            && !self.is_database()
            && !self.reconnect_required
            && !self.is_open()
            && !self.is_pending()
            && self.error.is_none()
            && self.path.as_deref().is_some_and(|p| !rustgis_data::source::is_remote_name(p))
            && reconverted()
    }

    /// Whether this layer's conversion is being made again off the frame
    /// ([`SourceLayer::reconvert_off_frame`]), not yet taken.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn reconverting(&self) -> bool {
        self.opening.as_ref().is_some_and(|slot| slot.reconverted.is_some())
    }

    /// Makes this saved layer's conversion again off the frame ([`SourceLayer::reconverts_at_open`]),
    /// where [`SourceLayer::open_saved`] makes it in place. It lands as the window draws, with the
    /// status row's progress and Cancel, giving the layer the path, reader and notes
    /// ([`SourceLayer::take_conversion_notes`]) one made in place gives it, or its failure (or the
    /// saved conversion with its note, as in place). Running the GDAL or DuckDB program is one
    /// step: Cancel stops what follows.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn reconvert_off_frame(&mut self) -> Result<(), String> {
        if !self.reconverts_at_open() {
            return Ok(());
        }
        let Some(original) = self.reconverted_from().map(String::from) else {
            return Ok(());
        };
        rustgis_data::source::remote::check_still(&rustgis_data::source::remote::current_still())?;
        // The original (a database with its write-ahead log) is an input of what opens the layer,
        // as when it is converted in place: recorded here, where that command's capture is (the
        // thread that converts has none). Its metadata only, not a hash.
        let full = std::path::absolute(&original).unwrap_or_else(|_| std::path::PathBuf::from(&original));
        if self.gdal.is_some() {
            rustgis_data::provenance::path(&full);
        } else if full.is_file() {
            rustgis_data::provenance::duckdb(&full);
        }
        self.conversion_fallback = None;
        self.conversion_notes_unsaid.clear();
        // What making the conversion again reads of the layer ([`SourceLayer::relinked`]).
        let settings = SourceLayer {
            gdal: self.gdal.clone(),
            duckdb: self.duckdb.clone(),
            shapefile_crs: self.shapefile_crs,
            lidar_crs: self.lidar_crs,
            dbf_encoding: self.dbf_encoding.clone(),
            columns: self.columns.clone(),
            parquet_crs: self.parquet_crs,
            limit: self.limit,
            byte_budget: self.byte_budget,
            ..Default::default()
        };
        let reconverted = Reconverted::default();
        let landing = reconverted.clone();
        let work: SharedWork = Box::new(move || {
            let made = settings.relinked(&original, None);
            let opened = match &made {
                Ok(new) => new.handle.clone().ok_or_else(|| rustgis_data::DataError::Format("the converted layer didn't open".into())),
                Err(e) => Err(rustgis_data::DataError::Format(e.clone())),
            };
            if let Ok(mut slot) = landing.lock() {
                slot.made = Some(made);
            }
            opened
        });
        let open = self.begin_local_with(work, Some(reconverted));
        self.run_local(open)
    }

    /// Whether a conversion made again off the frame ([`SourceLayer::reconvert_off_frame`]) has
    /// landed for this layer, or was cancelled, and waits to be taken by its next open
    /// ([`SourceLayer::open_saved`]): a layer not drawn takes it so too. So does the saved
    /// conversion such a conversion failing falls back to, opened off the frame (a date scan).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn reconversion_landed(&self) -> bool {
        let Some(slot) = self
            .opening
            .as_ref()
            .filter(|slot| (slot.reconverted.is_some() || self.conversion_fallback.is_some()) && self.handle.is_none())
        else {
            return false;
        };
        let cancelled = slot.progress.as_ref().is_some_and(|p| p.cancelled.load(Ordering::Relaxed));
        cancelled || slot.lock().ok().is_some_and(|r| r.is_some())
    }

    /// Whether opening the saved source starts a native local LAS, LAZ or virtual point-cloud read
    /// with an assigned coordinate system.
    pub fn reopens_assigned_point_cloud(&self) -> bool {
        self.lidar_crs.is_some() && self.reopens_point_cloud()
    }

    /// Whether opening the saved source starts a native local LAS, LAZ or virtual point-cloud read.
    pub fn reopens_point_cloud(&self) -> bool {
        if self.postgis.is_some()
            || self.mysql.is_some()
            || self.sqlserver.is_some()
            || self.path.as_deref().is_some_and(rustgis_data::source::is_remote_name)
        {
            return false;
        }
        let name = if self.embedded.is_some() { self.file_name.as_deref() } else { self.path.as_deref() };
        name.is_some_and(rustgis_data::vpc::is_cloud_path)
    }

    fn open_fields(
        &mut self,
        fields: &[rustgis_data::Field],
        restoring: bool,
        defer_point_clouds: bool,
        defer_geojson_count: bool,
    ) -> Result<(), String> {
        #[cfg(target_arch = "wasm32")]
        let _ = (restoring, defer_point_clouds);
        rustgis_data::source::remote::check_still(&rustgis_data::source::remote::current_still())?;
        if self.reconnect_required {
            self.error = Some(RECONNECT_REQUIRED.into());
            return Err(RECONNECT_REQUIRED.into());
        }
        #[cfg(not(target_arch = "wasm32"))]
        let mut saved_conversion_note = None;
        // The mark a conversion made again off the frame that failed lands its saved conversion's
        // note with, said once by every copy of the layer as its notes are.
        #[cfg(not(target_arch = "wasm32"))]
        let mut landed_said = None;
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(slot) = self.opening.clone().filter(|slot| slot.progress.is_some()) {
            let cancelled = slot.progress.as_ref().is_some_and(|p| rustgis_data::progress::Probe::cancelled(p.as_ref()));
            let done =
                if cancelled { Some(Err("opening the layer was cancelled".into())) } else { slot.lock().ok().and_then(|r| r.clone()) };
            let Some(result) = done else { return Ok(()) };
            self.opening = None;
            // A conversion made again lands as one made in place: its path and notes too.
            // Cloned, not taken: every copy of the layer waiting for it takes it, its notes
            // with the mark that they are said once by them all. Cancelled, it is the
            // cancel that lands, whatever the conversion had come to.
            let reconverted = slot
                .reconverted
                .as_ref()
                .filter(|_| !cancelled)
                .and_then(|r| r.lock().ok().and_then(|r| Some((r.made.clone()?, r.said.clone()))));
            // Failed with the saved conversion still there: that one opens below, with its note.
            let fallback = match &reconverted {
                Some((Err(e), said)) => self.converted_from().and_then(|original| self.saved_conversion_note(original, e)).zip(Some(said)),
                _ => None,
            };
            if let Some((note, said)) = fallback {
                saved_conversion_note = Some(note);
                landed_said = Some(said.clone());
            } else {
                let r = match (result, reconverted) {
                    (Ok(_), Some((Ok(new), said))) => {
                        let r = self.restored_conversion(Ok(new));
                        self.conversion_notes_said = Some(said);
                        r
                    }
                    (Err(_), Some((Err(e), _))) => self.restored_conversion(Err(e)),
                    (result, _) => self.opened_with(result.map_err(|e| e.message()), Some(slot.notes_said.clone())),
                };
                self.login = r.is_err() && slot.login.load(Ordering::Relaxed);
                return r;
            }
        }
        self.conversion_fallback = None;
        self.conversion_notes_unsaid.clear();
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.conversion_notes_said = landed_said;
        }
        if let Some(url) = self.path.clone().filter(|p| rustgis_data::source::is_remote_name(p)) {
            return self.open_remote(&url);
        }
        #[cfg(not(target_arch = "wasm32"))]
        let reopen_point_cloud = restoring && self.reopens_point_cloud() && (defer_point_clouds || self.lidar_crs.is_some());
        let src = if let Some(pg) = &self.postgis {
            open_postgis(pg)
        } else if let Some(my) = &self.mysql {
            open_mysql(my)
        } else if let Some(ms) = &self.sqlserver {
            open_sqlserver(ms)
        } else if let Some(bytes) = &self.embedded {
            let name = self.file_name.as_deref().unwrap_or("layer.parquet");
            #[cfg(not(target_arch = "wasm32"))]
            if name.to_ascii_lowercase().ends_with(".fgb") {
                let name = std::path::Path::new(name).file_stem().and_then(|s| s.to_str()).unwrap_or("layer");
                let prepared = rustgis_data::source::fgb::FgbSource::prepare_shared(rustgis_data::source::Shared(bytes.clone()), name);
                return self.open_fgb(prepared);
            }
            #[cfg(not(target_arch = "wasm32"))]
            if reopen_point_cloud {
                let (name, bytes, crs) = (name.to_owned(), bytes.clone(), self.lidar_crs);
                return self.open_local(move || rustgis_data::source::open_shared_with_crs(&name, bytes, None, crs));
            }
            rustgis_data::source::reopen_shared_with_crs(name, bytes.clone(), self.table.as_deref(), self.given_crs())
        } else if let Some(p) = &self.path {
            #[cfg(not(target_arch = "wasm32"))]
            {
                if reopen_point_cloud {
                    let (path, crs, saved) = (std::path::PathBuf::from(p), self.lidar_crs, fields.to_vec());
                    // Record the cloud file here, where the opening command's provenance capture
                    // lives (the worker thread has none). For a `.vpc`, mark that its tiles are
                    // read off the frame after the project shows.
                    let full = std::path::absolute(&path).unwrap_or_else(|_| path.clone());
                    rustgis_data::provenance::path(&full);
                    if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("vpc")) {
                        rustgis_data::provenance::incomplete(&full, "tiles read after the project showed: not listed");
                    }
                    // LAS, LAZ and VPC readers ignore table names, and `lidar_crs` is their only CRS
                    // override. A list's saved colour fields are kept (#5300).
                    return self.open_local(move || rustgis_data::source::open_path_with_crs(&path, None, &saved, crs));
                }
                // Made again in place (a window does it off the frame, landing above).
                if saved_conversion_note.is_none()
                    && let Some(original) = self.reconverted_from().map(String::from)
                {
                    let candidate = self.relinked(&original, None);
                    match candidate.as_ref().err().and_then(|error| self.saved_conversion_note(&original, error)) {
                        Some(note) => saved_conversion_note = Some(note),
                        None => return self.restored_conversion(candidate),
                    }
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            let lower_p = p.to_ascii_lowercase();
            #[cfg(not(target_arch = "wasm32"))]
            let overridden = (self.shapefile_crs.is_some() || self.dbf_encoding.is_some()) && lower_p.ends_with(".shp");
            #[cfg(not(target_arch = "wasm32"))]
            if lower_p.ends_with(".fgb") {
                let path = std::path::Path::new(p);
                let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("layer");
                let prepared = match &self.gdal {
                    Some(g) => rustgis_data::source::fgb::FgbSource::prepare_converted_path(path, name, std::path::Path::new(&g.path)),
                    None => rustgis_data::source::fgb::FgbSource::prepare_path(path, name),
                };
                self.conversion_fallback = saved_conversion_note;
                return self.open_fgb(prepared);
            }
            let opened = {
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(d) = &self.duckdb {
                    use rustgis_data::source::{duckdb::Database, parquet::ParquetSource};
                    let database = d.database.as_deref().map(Database::parse);
                    let original = match &database {
                        Some(Database::File(path)) => Some(path.as_path()),
                        _ => None,
                    };
                    let path = std::path::Path::new(p);
                    let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("layer");
                    ParquetSource::open_converted_path(path, name, original, None).map(|src| Box::new(src) as Box<dyn FeatureSource>)
                } else if lower_p.ends_with(".zip") {
                    // Only the member saved is unpacked again, never the whole zip. On the desktop,
                    // `project.open` (`open_ahead`), `layer.reloadData` (`reload_ahead`) and
                    // `layer.repairSource` (`repair_ahead`) reach this on their read-ahead worker
                    // threads with Cancel checked every 64 KiB chunk.
                    match self.table.as_deref() {
                        Some(member) => rustgis_data::source::shp::ShpSource::open_zip_member(
                            std::path::Path::new(p),
                            member,
                            self.shapefile_crs,
                            self.dbf_encoding.as_deref(),
                        )
                        .map(|src| Box::new(src) as Box<dyn FeatureSource>),
                        None => Err(rustgis_data::DataError::Format(format!(
                            "{p}: the saved layer names no Shapefile in the zip; add it again"
                        ))),
                    }
                } else if overridden {
                    let name = std::path::Path::new(p).file_stem().and_then(|s| s.to_str()).unwrap_or("layer");
                    rustgis_data::source::shp::ShpSource::open_path_with_encoding(
                        std::path::Path::new(p),
                        name,
                        self.shapefile_crs,
                        self.dbf_encoding.as_deref(),
                    )
                    .map(|src| Box::new(src) as Box<dyn FeatureSource>)
                } else {
                    rustgis_data::source::reopen_path_with_crs(std::path::Path::new(p), self.table.as_deref(), fields, self.given_crs())
                }
                #[cfg(target_arch = "wasm32")]
                rustgis_data::source::reopen_path_with_crs(std::path::Path::new(p), self.table.as_deref(), fields, self.given_crs())
            };
            match (opened, &self.duckdb) {
                // Queries and server origins retain their existing restoration restrictions.
                #[cfg(not(target_arch = "wasm32"))]
                (Err(_), Some(d)) if !std::path::Path::new(p).exists() => match rerun(d) {
                    Ok(fresh) => {
                        use rustgis_data::source::{duckdb::Database, parquet::ParquetSource};
                        let database = d.database.as_deref().map(Database::parse);
                        let original = match &database {
                            Some(Database::File(path)) => Some(path.as_path()),
                            _ => None,
                        };
                        let name = fresh.file_stem().and_then(|s| s.to_str()).unwrap_or("layer");
                        let r = ParquetSource::open_converted_path(&fresh, name, original, None)
                            .map(|src| Box::new(src) as Box<dyn FeatureSource>);
                        if r.is_ok() {
                            self.path = Some(fresh.display().to_string());
                        }
                        r
                    }
                    Err(e) => Err(e),
                },
                (r, _) => r,
            }
        } else {
            return Err("the layer has no source".into());
        };
        let src = src.and_then(|s| as_kept(s, self.parquet_crs, &self.columns)).and_then(|s| match unservable(s.as_ref()) {
            Some(e) => Err(rustgis_data::DataError::Format(e.into())),
            None => Ok(s),
        });
        match src {
            Ok(s) => {
                let handle: Arc<dyn FeatureSource> = Arc::from(s);
                let notes = handle.info().notes.clone();
                let defer_count = defer_geojson_count && handle.info().format == "GeoJSON";
                self.conversion_info = None;
                self.handle = Some(handle);
                #[cfg(not(target_arch = "wasm32"))]
                {
                    self.conversion_fallback = saved_conversion_note;
                }
                self.forget_window();
                self.clear_error();
                self.login = false;
                self.opening_notes.clear();
                self.opening_notes_said = None;
                self.saw_read_notes(&notes);
                if !defer_count {
                    self.record_saved_count_drop();
                }
                Ok(())
            }
            Err(e) => {
                self.login = matches!(e, rustgis_data::DataError::Login(_));
                let e = OpenFailure::typed(e).message();
                self.error = Some(e.clone());
                Err(e)
            }
        }
    }

    /// Keeps header-only opens synchronous and sends only full native date scans to a worker.
    #[cfg(not(target_arch = "wasm32"))]
    fn open_fgb(&mut self, prepared: rustgis_data::Result<rustgis_data::source::fgb::FgbOpen>) -> Result<(), String> {
        self.conversion_info = None;
        self.login = false;
        let prepared = match prepared {
            Ok(p) => p,
            Err(e) => return self.opened(Err(OpenFailure::typed(e).message())),
        };
        if prepared.needs_scan() {
            self.open_local(move || prepared.finish().map(|source| Box::new(source) as Box<dyn FeatureSource>))
        } else {
            self.opened(
                prepared.finish().map(|source| Arc::new(source) as Arc<dyn FeatureSource>).map_err(|e| OpenFailure::typed(e).message()),
            )
        }
    }

    /// Opens a local source whose initial read scans or samples data off the frame.
    /// Copies share its result and Cancel; the initiating authority is checked during the scan.
    #[cfg(not(target_arch = "wasm32"))]
    fn open_local(&mut self, work: impl FnOnce() -> rustgis_data::Result<Box<dyn FeatureSource>> + Send + 'static) -> Result<(), String> {
        let open = self.begin_local(Box::new(work));
        self.run_local(open)
    }

    /// Runs `open`, which this source waits for, on a thread of its own.
    #[cfg(not(target_arch = "wasm32"))]
    fn run_local(&mut self, open: LocalOpen) -> Result<(), String> {
        let capture = rustgis_data::diagnostics::Capture::current();
        let job = move || {
            let _diagnostics = capture.enter();
            open.run();
            wake();
        };
        if let Err(e) = std::thread::Builder::new().name("rustgis-source-open".into()).spawn(job) {
            self.opening = None;
            return self.opened(Err(format!("couldn't start opening the layer: {e}")));
        }
        Ok(())
    }

    /// Makes this source wait for `work`, run by the [`LocalOpen`] returned: its slot carries
    /// the authority current now, and Cancel.
    #[cfg(not(target_arch = "wasm32"))]
    fn begin_local(&mut self, work: LocalWork) -> LocalOpen {
        self.begin_local_with(Box::new(move || work().map(Arc::from)), None)
    }

    /// [`SourceLayer::begin_local`] for work whose reader may be shared, and which may leave the
    /// layer a conversion made again gave (`reconverted`).
    #[cfg(not(target_arch = "wasm32"))]
    fn begin_local_with(&mut self, work: SharedWork, reconverted: Option<Reconverted>) -> LocalOpen {
        let slot = Arc::new_cyclic(|owner| OpeningState {
            result: Mutex::new(None),
            still: rustgis_data::source::remote::current_still(),
            notes_said: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            progress: Some(Arc::new(OpeningProgress {
                owner: owner.clone(),
                cancelled: Default::default(),
                done: AtomicU64::new(0),
                total: AtomicU64::new(0),
            })),
            login: Default::default(),
            reconverted,
        });
        let open = LocalOpen {
            land: Arc::downgrade(&slot),
            progress: slot.progress.clone(),
            still: slot.still.clone(),
            guard: rustgis_data::open_guard::current(),
            work: Some(work),
            login: None,
            outer: None,
        };
        self.handle = None;
        self.clear_error();
        self.reset();
        self.conversion_info = None;
        self.login = false;
        self.deferred_open = None;
        self.opening = Some(slot);
        open
    }

    /// Whether this layer reads a database table (PostGIS, MySQL, SQL Server).
    pub fn is_database(&self) -> bool {
        self.postgis.is_some() || self.mysql.is_some() || self.sqlserver.is_some()
    }

    /// Whether a project opening in a window opens this saved database layer off the frame
    /// ([`SourceLayer::defer_database_open`]), rather than as it is read. One waiting to be
    /// connected again by hand isn't, nor one whose remote path is read before its database, as
    /// [`SourceLayer::open_saved`] reads it.
    pub fn reopens_database(&self) -> bool {
        cfg!(not(target_arch = "wasm32"))
            && self.is_database()
            && !self.reconnect_required
            && !self.path.as_deref().is_some_and(rustgis_data::source::is_remote_name)
    }

    /// Makes this saved database layer wait for an open off the frame, run with its database's
    /// other layers by [`open_databases`]; `None` when it isn't one to open so (already open or
    /// opening, failed, or not a database layer).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn defer_database_open(&mut self) -> Option<LocalOpen> {
        if !self.reopens_database() || self.is_open() || self.is_pending() || self.error.is_some() {
            return None;
        }
        fn kept<C: Send + Sync + 'static>(c: rustgis_data::Result<Arc<C>>) -> rustgis_data::Result<Box<dyn std::any::Any + Send>> {
            c.map(|c| Box::new(c) as Box<dyn std::any::Any + Send>)
        }
        let columns = self.columns.clone();
        let (work, login): (LocalWork, LoginCheck) = if let Some(pg) = self.postgis.clone() {
            let check = pg.clone();
            (Box::new(move || open_postgis(&pg).map(|s| with_columns(s, &columns))), Box::new(move || kept(connect_postgis(&check))))
        } else if let Some(my) = self.mysql.clone() {
            let check = my.clone();
            (Box::new(move || open_mysql(&my).map(|s| with_columns(s, &columns))), Box::new(move || kept(connect_mysql(&check))))
        } else {
            let ms = self.sqlserver.clone()?;
            let check = ms.clone();
            (Box::new(move || open_sqlserver(&ms).map(|s| with_columns(s, &columns))), Box::new(move || kept(connect_sqlserver(&check))))
        };
        self.conversion_fallback = None;
        self.conversion_notes_unsaid.clear();
        let mut open = self.begin_local(work);
        open.login = Some(login);
        static NEXT: AtomicU64 = AtomicU64::new(1);
        self.deferred_open = Some(NEXT.fetch_add(1, Ordering::Relaxed));
        Some(open)
    }

    /// The open off the frame this source was last given ([`SourceLayer::defer_database_open`]),
    /// still opening or landed: one number for each, never reused.
    pub fn deferred_open(&self) -> Option<u64> {
        self.deferred_open
    }

    /// A local source still opening: items read, known total and Cancel state.
    /// Completed hidden layers need no polling or status row until they are displayed.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn opening_progress(&self) -> Option<(u64, u64, bool)> {
        let slot = self.opening.as_ref()?;
        let progress = slot.progress.as_ref()?;
        if slot.lock().ok()?.is_some() {
            return None;
        }
        Some((progress.done.load(Ordering::Relaxed), progress.total.load(Ordering::Relaxed), progress.cancelled.load(Ordering::Relaxed)))
    }

    /// Cancels a local source open, including source copies sharing it.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn cancel_opening(&self) {
        if let Some(progress) = self.opening.as_ref().and_then(|slot| slot.progress.as_ref()) {
            progress.cancelled.store(true, Ordering::Relaxed);
            wake();
        }
    }

    /// Opens a source by its web address: from what is fetched of it, else fetching its header
    /// (or footer) off the frame, taken by a later call when it has landed.
    fn open_remote(&mut self, url: &str) -> Result<(), String> {
        if let Some(slot) = self.opening.clone() {
            if let Err(e) = rustgis_data::source::remote::check_still(&slot.still) {
                self.opening = None;
                return self.opened(Err(e));
            }
            // A file that can't be read in place is downloaded whole into the same slot, by the
            // first copy to see it; the others wait on that download rather than start their own.
            let claimed = slot.lock().ok().is_some_and(|mut s| {
                let whole = matches!(&*s, Some(Err(e)) if rustgis_data::source::remote::reads_whole(&e.detail));
                if whole {
                    *s = None;
                }
                whole
            });
            if claimed {
                return self.open_whole(url, slot);
            }
            // Read, not taken: copies of the layer (undo, Load All Features) share the slot.
            let done = slot.lock().ok().and_then(|s| s.clone());
            return match done {
                None => Ok(()),
                Some(r) => {
                    self.opening = None;
                    self.opened_with(r.map_err(|e| e.message()), Some(slot.notes_said.clone()))
                }
            };
        }
        let (crs, columns) = (self.parquet_crs, self.columns.clone());
        match rustgis_data::source::open_url_now_in(url, crs).and_then(|s| as_kept(s, crs, &columns)) {
            Ok(s) => self.opened(Ok(Arc::from(s))),
            Err(e) if rustgis_data::source::remote::reads_whole(&e.to_string()) => self.open_whole(url, OpeningState::new()),
            Err(e) if rustgis_data::source::remote::own_words(&e.to_string()).contains(rustgis_data::source::remote::NEED) => {
                let slot = OpeningState::new();
                let land = slot.clone();
                self.opening = Some(slot);
                rustgis_data::source::open_url_in(
                    url,
                    crs,
                    Box::new(move |r| {
                        if let Ok(mut s) = land.lock() {
                            *s = Some(r.and_then(|s| as_kept(s, crs, &columns)).map(Arc::from).map_err(OpenFailure::typed));
                        }
                        wake();
                    }),
                );
                Ok(())
            }
            Err(e) => self.opened(Err(OpenFailure::typed(e).message())),
        }
    }

    /// A file by its web address that can't be read in place (a GeoParquet without a bounding-box
    /// covering, a FlatGeobuf without a spatial index, a server without byte ranges): downloaded
    /// whole off the frame and read from memory, as Add Data From URL does, so a project's layer
    /// keeps its symbology instead of staying empty. The project keeps the address, not the bytes.
    /// The download lands in `slot`, which copies of the layer may share.
    fn open_whole(&mut self, url: &str, slot: Opening) -> Result<(), String> {
        let land = slot.clone();
        self.opening = Some(slot);
        let name = url.split(['?', '#']).next().unwrap_or(url).rsplit('/').next().unwrap_or("layer").to_string();
        let table = self.table.clone();
        let (crs, columns) = (self.parquet_crs, self.columns.clone());
        let url = url.to_string();
        let still = land.still.clone();
        rustgis_data::source::remote::with_optional_still(still, || {
            rustgis_data::source::remote::fetch_whole(
                &url.clone(),
                Box::new(move |r| {
                    let r = match r {
                        Ok(bytes) => rustgis_data::source::reopen_shared_with_crs(&name, Arc::new(bytes), table.as_deref(), crs)
                            .and_then(|s| as_kept(s, crs, &columns))
                            .map(Arc::from)
                            .map_err(|e| {
                                let code = e.code();
                                let detail = rustgis_data::diagnostics::message_with_address(&url, &e.to_string());
                                OpenFailure { detail, code }
                            }),
                        Err(rustgis_data::source::remote::Failed::Other(e)) => {
                            Err(rustgis_data::diagnostics::message_with_address(&url, &e).into())
                        }
                        Err(rustgis_data::source::remote::Failed::Network(cause, e)) => {
                            Err(OpenFailure { detail: rustgis_data::diagnostics::message_with_address(&url, &e), code: Some(cause.code()) })
                        }
                        Err(e) => {
                            Err(rustgis_data::diagnostics::message_with_address(&url, &format!("couldn't be downloaded ({e:?})")).into())
                        }
                    };
                    if let Ok(mut s) = land.lock() {
                        *s = Some(r);
                    }
                    wake();
                }),
            );
        });
        Ok(())
    }

    fn opened(&mut self, r: Result<Arc<dyn FeatureSource>, String>) -> Result<(), String> {
        self.opened_with(r, None)
    }

    fn opened_with(
        &mut self,
        r: Result<Arc<dyn FeatureSource>, String>,
        notes_said: Option<Arc<std::sync::atomic::AtomicBool>>,
    ) -> Result<(), String> {
        // A file by its web address downloaded whole (`open_whole`) may have changed since.
        let r = r.and_then(|s| match unservable(s.as_ref()) {
            Some(e) => Err(e.to_string()),
            None => Ok(s),
        });
        match r {
            Ok(s) => {
                let mut notes = s.info().notes.clone();
                let count = s.info().count;
                self.handle = Some(s);
                if let Some(note) = self.check_saved_feature_count(count) {
                    notes.push(note);
                }
                self.forget_window();
                self.clear_error();
                if let Some(said) = notes_said {
                    self.opening_notes = notes;
                    self.opening_notes_said = Some(said);
                } else {
                    self.opening_notes.clear();
                    self.opening_notes_said = None;
                    self.saw_read_notes(&notes);
                }
                Ok(())
            }
            Err(e) => {
                // A saved conversion that failed to open (or was cancelled) isn't shown: its note
                // goes with it.
                self.conversion_fallback = None;
                self.opening_notes.clear();
                self.opening_notes_said = None;
                self.error = Some(e.clone());
                Err(e)
            }
        }
    }

    /// Waits up to `timeout` for an asynchronous source open, returning any opening error.
    /// The source can still be pending after a timeout or in the browser, where nothing may wait.
    pub fn wait_open(&mut self, timeout: std::time::Duration) -> Result<(), String> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let start = web_time::Instant::now();
            while self.opening.is_some() && !self.is_open() && self.error.is_none() && start.elapsed() < timeout {
                std::thread::sleep(std::time::Duration::from_millis(5));
                self.open()?;
            }
        }
        #[cfg(target_arch = "wasm32")]
        let _ = timeout;
        self.error.clone().map_or(Ok(()), Err)
    }

    /// Finishes a headless in-place open, marking the layer failed if its deadline expires.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn wait_open_in_place(&mut self, timeout: std::time::Duration) -> Result<(), String> {
        self.wait_open(timeout)?;
        if !self.is_open() && self.opening.is_some() {
            // Take a result already available, including when earlier layers used the deadline.
            self.open()?;
            if self.opening.take().is_some() {
                return self.opened(Err("opening the layer timed out".into()));
            }
        }
        Ok(())
    }

    pub fn is_open(&self) -> bool {
        self.handle.is_some()
    }

    /// The extent in longitude/latitude of the features `query` keeps (on a layer of `fields`),
    /// measured on this opening of the source by [`ShownMeasure::run`] (opened again, it is
    /// measured again).
    pub fn measured_shown(&self, query: &str, fields: &[rustgis_data::Field]) -> Option<Measured> {
        let (shown, h) = (self.shown.as_ref()?, self.handle.as_ref()?);
        let same = shown.of.upgrade().is_some_and(|of| same_source(&of, h));
        (same && shown.query == shown_query(query, fields)).then(|| shown.measured.clone())
    }

    /// What measuring the extent of the features `query` keeps (on a layer of `fields`) needs, to
    /// run on another thread: `None` before the source opens, when it can't be measured
    /// ([`SourceLayer::shown_refusal`]), and when it is measured already. A source that applies the
    /// query as it reads (a database) is measured each time: its rows can change while it is open,
    /// and asking costs one request.
    pub fn shown_measure(&self, query: &str, fields: &[rustgis_data::Field]) -> Option<ShownMeasure> {
        let (source, query) = (self.handle.clone()?, shown_query(query, fields));
        if window::unmeasured(source.as_ref(), &query).is_some()
            || (self.measured_shown(&query.text, fields).is_some() && window::narrows(source.as_ref(), &query).is_none())
        {
            return None;
        }
        Some(ShownMeasure { source, query })
    }

    /// Why the extent of the features `query` keeps (on a layer of `fields`) isn't measured on this
    /// source, such as a file, which isn't read whole to find them: `None` when it is, or the source
    /// isn't open. Reads nothing.
    pub fn shown_refusal(&self, query: &str, fields: &[rustgis_data::Field]) -> Option<&'static str> {
        window::unmeasured(self.handle.as_deref()?, &shown_query(query, fields))
    }

    /// Whether `m` measures `query` (on a layer of `fields`) on this opening of the source.
    fn measures_now(&self, m: &ShownMeasure, query: &str, fields: &[rustgis_data::Field]) -> bool {
        self.handle.as_ref().is_some_and(|h| same_source(h, &m.source)) && m.query == shown_query(query, fields)
    }

    /// Keeps what `m` measured, when it measures `query` (on a layer of `fields`) on this opening
    /// of the source: whether it did. A measure of another query or opening is dropped, so it
    /// can't stand in later without what it said.
    pub fn keep_shown(&mut self, m: &ShownMeasure, measured: Measured, query: &str, fields: &[rustgis_data::Field]) -> bool {
        let now = self.measures_now(m, query, fields);
        if now {
            self.shown = Some(Shown { query: m.query.clone(), of: Arc::downgrade(&m.source), measured });
        }
        now
    }

    /// Forgets what was measured, when `m`, which failed, measures `query` (on a layer of
    /// `fields`) on this opening, so no earlier extent stands in: whether it did. A failed measure
    /// of another query or opening leaves the current one.
    pub fn forget_shown(&mut self, m: &ShownMeasure, query: &str, fields: &[rustgis_data::Field]) -> bool {
        let now = self.measures_now(m, query, fields);
        if now {
            self.shown = None;
        }
        now
    }

    /// When a crowded view with `query` (on a layer of `fields`) can leave matches out, the
    /// source's feature count (`None` when it doesn't say), the most a view reads, and how much of
    /// the query the source applies as it reads ([`FeatureSource::narrowed`]; `None` for none of
    /// it, and with all of it a view is a sample of the matches). That is when the
    /// view isn't walked with it (GeoJSON or LiDAR read in place, a file by its web address, a
    /// database, or a query using a row number), and the source holds more features than a view
    /// reads, doesn't say how many, or the view read now is already a sample (of more bytes than a
    /// view holds). `None` until open.
    pub fn query_sample(&self, query: &str, fields: &[rustgis_data::Field]) -> Option<(Option<u64>, usize, Option<Applied>)> {
        let h = self.handle.as_ref()?;
        let most = self.view_limit();
        let count = self.info().and_then(|i| i.count);
        let query = Query { text: query.to_string(), fields: fields.to_vec(), env: Default::default() };
        let crowded = count.is_none_or(|c| c > most as u64) || self.sampled().is_some();
        (crowded && window::walked(h.as_ref(), &query).is_none()).then(|| (count, most, window::narrows(h.as_ref(), &query)))
    }

    pub fn info(&self) -> Option<&SourceInfo> {
        self.conversion_info.as_ref().or_else(|| self.handle.as_deref().map(|h| h.info()))
    }

    /// Whether the saved conversion this layer falls back to still opens off the frame, its note
    /// kept until it has ([`SourceLayer::take_conversion_fallback`]).
    pub fn saved_conversion_opening(&self) -> bool {
        self.conversion_fallback.is_some() && self.opening.is_some()
    }

    /// Whether a local source open (such as a FlatGeobuf date scan or an assigned point cloud) is
    /// still pending off the frame, waiting to finish when the session waits in place.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn local_opening(&self) -> bool {
        !self.is_open() && self.opening.as_ref().is_some_and(|slot| slot.progress.is_some())
    }

    /// Takes the original-read failure once, only when a saved conversion opened instead: kept
    /// while that conversion still opens off the frame.
    pub fn take_conversion_fallback(&mut self) -> Option<String> {
        if self.opening.is_some() {
            return None;
        }
        let note = self.conversion_fallback.take()?;
        // A conversion made again off the frame: said by the first copy of the layer only.
        let said = self.conversion_notes_said.take();
        (!said.is_some_and(|said| said.swap(true, Ordering::Relaxed))).then_some(note)
    }

    /// Takes diagnostics only from a fresh conversion performed by [`Self::open`].
    pub fn take_conversion_notes(&mut self) -> rustgis_data::loss::Notes {
        let notes = std::mem::take(&mut self.conversion_notes_unsaid);
        if notes.is_empty() {
            return notes;
        }
        // A conversion made again off the frame: said by the first copy of the layer only.
        let said = self.conversion_notes_said.take();
        if said.is_some_and(|said| said.swap(true, Ordering::Relaxed)) {
            return Default::default();
        }
        notes
    }

    /// Every feature of the source, up to the read limit (a source by its web address fetching
    /// what that needs, on the desktop).
    pub fn read_all(&self) -> Result<(rustgis_data::Dataset, rustgis_data::ReadReport), String> {
        self.read_all_within(None)
    }

    /// [`SourceLayer::read_all`], within `limit` when given: the most bytes of features, and the
    /// error past them ([`rustgis_data::source::materialize_up_to`]).
    pub(crate) fn read_all_within(&self, limit: Option<(u64, &str)>) -> Result<(rustgis_data::Dataset, rustgis_data::ReadReport), String> {
        let h = self.handle.clone().ok_or("the layer's source isn't open")?;
        let context = h.info().name.clone();
        let read = |source: &dyn FeatureSource| match limit {
            Some((budget, refusal)) => rustgis_data::source::materialize_up_to(source, budget, refusal),
            None => rustgis_data::source::materialize(source),
        };
        #[cfg(not(target_arch = "wasm32"))]
        if h.remote().is_some() {
            return read(&rustgis_data::source::Fetching(h)).map_err(|e| e.with_context(&context));
        }
        match read(h.as_ref()) {
            Err(e) if rustgis_data::source::remote::own_words(&e.to_string()).contains(rustgis_data::source::remote::NEED) => {
                Err("the web app reads a file by its address a view at a time: download it to load it whole".into())
            }
            r => r.map_err(|e| e.with_context(&context)),
        }
    }

    /// A whole read of only the fields at `keep` and no geometry
    /// ([`rustgis_data::source::materialize_fields`]): `None` for a source that can't leave the
    /// rest unread, or one read by its web address.
    pub(crate) fn read_fields(&self, keep: &[usize]) -> Option<Result<(rustgis_data::Dataset, rustgis_data::ReadReport), String>> {
        let h = self.handle.as_ref()?;
        rustgis_data::source::materialize_fields(h.as_ref(), keep).map(|r| r.map_err(|e| e.with_context(&h.info().name)))
    }

    /// Whether [`SourceLayer::read_fields`] reads the fields at `keep`.
    pub(crate) fn reads_fields(&self, keep: &[usize]) -> bool {
        self.handle.as_ref().is_some_and(|h| rustgis_data::source::reads_fields(h.as_ref(), keep))
    }

    pub fn window(&self) -> Option<&Window> {
        self.window.as_ref()
    }

    pub fn is_pending(&self) -> bool {
        self.pending.is_some() || self.opening.is_some()
    }

    /// Suspends automatic reads without changing the serialized source definition or any password.
    pub fn require_reconnect(&mut self) {
        self.reconnect_required = true;
        self.handle = None;
        self.opening = None;
        self.pending = None;
        self.error = Some(RECONNECT_REQUIRED.into());
    }

    /// Whether the source still needs its owner to authorize a reconnect.
    pub fn reconnect_required(&self) -> bool {
        self.reconnect_required
    }

    /// Releases a source after its owner explicitly reconnects or validates exact peer retention.
    pub fn allow_reconnect(&mut self) {
        self.reconnect_required = false;
    }

    /// Opens the source afresh, forgetting a failed or never-started open (and the window read
    /// from the old one): a source by its web address read again once what signs it has changed
    /// (its address, or the login behind it). Pass the owning layer's current fields so a
    /// name-based reader keeps their order, even after the layer's schema has changed.
    pub fn reopen(&mut self, fields: &[rustgis_data::Field]) -> Result<(), String> {
        self.handle = None;
        self.conversion_info = None;
        self.opening = None;
        self.pending = None;
        self.clear_error();
        self.login = false;
        // A new opening may hold other values: what was said of the last one doesn't hold.
        self.unread_dates = Tally::default();
        self.rounded_dates = Tally::default();
        self.unread_kinds_said = KindsSaid::default();
        self.rounded_kinds_said = KindsSaid::default();
        self.null_text = Tally::default();
        self.null_text_said = false;
        self.not_utf8 = Tally::default();
        self.not_utf8_in = None;
        self.not_utf8_said = false;
        self.forget_read_notes();
        self.reset();
        self.open_for_fields(fields)
    }

    /// RustGIS wrote `inserted` new rows to the source's table and deleted `deleted`: its count
    /// and the saved count follow, without opening it again. Rows others removed stay counted as
    /// they were, so the next opening still reports them.
    pub fn count_written(&mut self, inserted: u64, deleted: u64) {
        let follow = |n: u64| n.saturating_add(inserted).saturating_sub(deleted);
        self.saved_count = self.saved_count.map(follow);
        if inserted == deleted {
            return;
        }
        if let Some(mut info) = self.info().filter(|i| i.count.is_some()).cloned() {
            info.count = info.count.map(follow);
            self.conversion_info = Some(info);
        }
    }

    /// Takes the count and the saved count of `live`, which reads the same opening
    /// ([`SourceLayer::same_opening`]): Undo doesn't take back what [`SourceLayer::count_written`]
    /// counted, as the rows stay in the table.
    pub(crate) fn take_counts(&mut self, live: &SourceLayer) {
        self.saved_count = live.saved_count;
        self.saved_count_checked = live.saved_count_checked;
        let count = live.info().and_then(|i| i.count);
        if let Some(mut info) = self.info().filter(|i| i.count != count).cloned() {
            info.count = count;
            self.conversion_info = Some(info);
        }
    }

    /// Leaves a read under way to the layer this one was copied from, which takes it when it
    /// lands: a copy drawn elsewhere (an export on a thread of its own) reads what it needs for
    /// itself. The two would otherwise share the read, and the one that didn't take it would wait
    /// for it forever. The copy decides its thinning by itself too, so the map's redraws never
    /// wait for the export's.
    pub fn detach_read(&mut self) {
        self.pending = None;
        self.render_lod = Default::default();
        self.render_view = Default::default();
        self.render_projection = Default::default();
        self.render_drawn = Default::default();
    }

    /// Whether `other` (a copy of this one) reads the same source the same way: the same file and
    /// table, opened by the same open. One opened afresh since (`reopen`, a table replaced) is
    /// another, whatever its path.
    pub fn same_opening(&self, other: &SourceLayer) -> bool {
        let handles = match (&self.handle, &other.handle) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        // A source by its web address still opening: the same open shares its slot.
        let openings = match (&self.opening, &other.opening) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        handles && openings && self.path == other.path && self.table == other.table
    }

    /// Whether `other` (this source in another version of the project, before or after an Undo)
    /// reads what this one reads: the same opening ([`SourceLayer::same_opening`]) with the same
    /// settings. Its definition query isn't one of them: a view's rows are filtered by the query
    /// as it is drawn, and a source given another one takes it as when it is changed
    /// ([`SourceLayer::set_query`]).
    pub fn reads_as(&self, other: &SourceLayer) -> bool {
        // Every field named, so a new setting is compared here or said to be the view's own.
        let SourceLayer {
            path: _,
            file_name,
            table: _,
            shapefile_crs,
            lidar_crs,
            dbf_encoding,
            columns,
            parquet_crs,
            embedded,
            handle: _,
            conversion_info: _,
            conversion_fallback: _,
            conversion_notes_unsaid: _,
            conversion_notes_said: _,
            unread_dates: _,
            rounded_dates: _,
            unread_kinds_said: _,
            rounded_kinds_said: _,
            null_text: _,
            null_text_said: _,
            not_utf8: _,
            not_utf8_in: _,
            not_utf8_said: _,
            read_notes: _,
            read_note_kinds: _,
            opening_notes: _,
            opening_notes_said: _,
            opening_said_here: _,
            window: _,
            row_order: _,
            row_order_refused: _,
            render_lod: _,
            render_view: _,
            render_projection: _,
            render_drawn: _,
            pending: _,
            projection: _,
            ready_cache: _,
            byte_budget: _,
            estimated_row_bytes: _,
            remeasure: _,
            full_read: _,
            saved_selection: _,
            renumber_pending: _,
            grids: _,
            window_fields: _,
            query: _,
            opening: _,
            error: _,
            schema_refused: _,
            error_said: _,
            login: _,
            // The number of its open goes with the opening, compared above.
            deferred_open: _,
            reconnect_required,
            limit,
            reads: _,
            display_read_said: _,
            noted_window: _,
            recovered: _,
            shared: _,
            retried_failed_window: _,
            area_counts: _,
            area_features: _,
            shown: _,
            gdal,
            duckdb,
            postgis,
            mysql,
            sqlserver,
            saved_count: _,
            saved_count_checked: _,
        } = self;
        let embedded_same = match (embedded, &other.embedded) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        self.same_opening(other)
            && embedded_same
            && *file_name == other.file_name
            && *shapefile_crs == other.shapefile_crs
            && *lidar_crs == other.lidar_crs
            && *dbf_encoding == other.dbf_encoding
            && *columns == other.columns
            && *parquet_crs == other.parquet_crs
            && *reconnect_required == other.reconnect_required
            && *limit == other.limit
            && *gdal == other.gdal
            && *duckdb == other.duckdb
            && *postgis == other.postgis
            && *mysql == other.mysql
            && *sqlserver == other.sqlserver
    }

    /// On a copy made to be drawn elsewhere: leaves to the layer it was copied from what that one
    /// had still to say, so [`SourceLayer::take_noted`] gives back only what the copy's own reads
    /// noted, and nothing the layer has said or got over since.
    pub fn leave_unsaid(&mut self) {
        self.unread_dates = Tally::default();
        self.rounded_dates = Tally::default();
        self.null_text = Tally::default();
        self.not_utf8 = Tally::default();
        self.read_notes.clear();
        self.opening_notes.clear();
        self.opening_notes_said = None;
        self.error_said.clone_from(&self.error);
        self.shared = (self.history(), self.error.clone());
        self.display_read_said = self.reads;
    }

    /// Takes what the open of `copy` gave it, when this layer hadn't opened its source, or waits
    /// for an open the copy took first.
    fn take_open(&mut self, copy: &mut SourceLayer) {
        // An open both wait for lands in one slot, which the copy may have taken first.
        let landed = self.opening.as_ref().filter(|_| self.handle.is_none()).and_then(|slot| slot.lock().ok()?.clone());
        let same_reader = matches!((&landed, &copy.handle), (Some(Ok(a)), Some(b)) if Arc::ptr_eq(a, b));
        let shared = match (&landed, &copy.handle) {
            (Some(Ok(_)), Some(_)) => same_reader,
            (Some(Err(e)), None) => copy.opening.is_none() && copy.error.as_ref() == Some(&e.message()),
            _ => false,
        };
        let unopened = self.handle.is_none() && self.opening.is_none() && self.error.is_none();
        if shared || (unopened && self.path == copy.path && self.table == copy.table) {
            self.opening = None;
            // A conversion made again as it opened gave the copy the file it reads: taken only
            // from the copy holding the same reader, not one that failed alike.
            if same_reader {
                self.path.clone_from(&copy.path);
            }
            self.handle.clone_from(&copy.handle);
            self.conversion_info.clone_from(&copy.conversion_info);
            self.conversion_fallback = copy.conversion_fallback.take();
            self.conversion_notes_unsaid = std::mem::take(&mut copy.conversion_notes_unsaid);
            self.conversion_notes_said = copy.conversion_notes_said.take();
            self.opening_notes = std::mem::take(&mut copy.opening_notes);
            self.opening_notes_said = copy.opening_notes_said.take();
            if copy.handle.is_some() {
                self.saved_count = copy.saved_count;
                self.saved_count_checked = copy.saved_count_checked;
            }
            (self.login, self.schema_refused) = (copy.login, copy.schema_refused);
        }
    }

    /// Takes what reads on `copy` (a copy of this layer's source, drawn elsewhere, with the project
    /// unchanged since) noted, for this one to say under its own marks of what is already said:
    /// dates, yes/no values, numbers and text its reads couldn't give, their other notes, a failure
    /// and what its open gave.
    /// Nothing is taken from a copy of another opening. A read that worked on the copy clears the
    /// failure the two shared. Whether the copy holds a window whose ambiguous areas are still to
    /// be said, `areas` saying the layer shows areas: one whose read counted some, that neither
    /// this layer holds nor the last one a copy gave. As with the map view's own reads, a window
    /// come back to after another is said again.
    pub fn take_noted(&mut self, copy: &mut SourceLayer, areas: bool) -> bool {
        self.take_open(copy);
        if !self.same_opening(copy) {
            return false;
        }
        let (mut unread, mut rounded) = (std::mem::take(&mut copy.unread_dates), std::mem::take(&mut copy.rounded_dates));
        // Without the fields the kinds said can't be told apart: take in nothing more, as before.
        for (tally, said) in [(&mut unread, self.unread_kinds_said), (&mut rounded, self.rounded_kinds_said)] {
            if said.any() {
                match self.info() {
                    Some(info) => tally.clear_said(&info.fields, said),
                    None => *tally = Tally::default(),
                }
            }
        }
        self.unread_dates.take_in(unread);
        self.rounded_dates.take_in(rounded);
        let null_text = std::mem::take(&mut copy.null_text);
        if !self.null_text_said {
            self.null_text.take_in(null_text);
        }
        let not_utf8 = std::mem::take(&mut copy.not_utf8);
        if !self.not_utf8_said && !not_utf8.is_empty() {
            // As [`SourceLayer::saw_not_utf8`]: counts of another encoding aren't added up.
            if self.not_utf8_in != copy.not_utf8_in {
                self.not_utf8 = Tally::default();
                self.not_utf8_in = copy.not_utf8_in;
            }
            self.not_utf8.take_in(not_utf8);
        }
        self.saw_read_notes(&copy.take_read_notes());
        // Once for each failure of the copy, which may be drawn again.
        if let Some(error) = copy.error_unsaid() {
            self.error = Some(error);
            // A refusal of the layer's fields comes with its error; one the layer holds stays.
            self.schema_refused |= copy.schema_refused;
            copy.shared = (self.history(), self.error.clone());
        }
        // A recovery of the copy's, by a read or by a whole-source draw that reads no window. Not
        // of a failure the layer had since: the copy says nothing of that.
        if copy.error.is_none() && self.error.is_some() && (self.history(), &self.error) == (copy.shared.0, &copy.shared.1) {
            // A failed read's empty window goes with its error, so the view is read again rather than
            // taken for a view without rows. Not twice running for one view: a page copy is made
            // anew for each redraw, and one reading well where this layer fails would otherwise
            // have it read in a loop. One that failed again keeps its error, as nothing else says
            // why it draws nothing.
            match self.window.as_ref().filter(|w| w.failed).map(WindowKey::from) {
                None => self.clear_error(),
                failed if failed != self.retried_failed_window => {
                    self.clear_error();
                    self.retried_failed_window = failed;
                    self.window = None;
                    // The copy's read may have been drawn already: draw again, to read the view.
                    wake();
                }
                Some(_) => {}
            }
        }
        if !copy.take_display_window() {
            return false;
        }
        // A copy kept across redraws can fail as it did before, after this layer got over it.
        if let Some(error) = &copy.error
            && self.error.is_none()
        {
            self.error = Some(error.clone());
            self.schema_refused |= copy.schema_refused;
            copy.shared = (self.history(), self.error.clone());
        }
        let Some(read) = copy.window.as_ref().map(WindowKey::from) else { return false };
        // Only a read that counted ambiguous areas shows any: asked of the read itself, as the
        // failure kept doesn't tell what it gave (a refused row numbering outlives later reads).
        if !areas || copy.area_counts.rings == 0 {
            return false;
        }
        let noted = Some((read, copy.query.clone()));
        let held = self.error.is_none() && self.query == copy.query && self.window.as_ref().map(WindowKey::from) == Some(read);
        if held || self.noted_window == noted {
            return false;
        }
        // Only a window given as news: one this layer holds may still be waiting for its own check.
        self.noted_window = noted;
        true
    }

    /// The reads installed and the failures cleared: whether either moved since a copy was made.
    fn history(&self) -> (u64, u64) {
        (self.reads, self.recovered)
    }

    /// Forgets the window, so the next view reads again (after the source changes).
    pub fn reset(&mut self) {
        self.noted_window = None;
        self.render_lod = Default::default();
        self.render_view = Default::default();
        self.render_projection = Default::default();
        self.render_drawn = Default::default();
        // Its contents may have changed (edits saved): what was measured is measured again.
        self.shown = None;
        self.reset_window();
    }

    /// Reads the view again, keeping the selection parked for the next read. The size of a row
    /// measured so far stays for [`SourceLayer::draw_limit`] until that read measures its own.
    pub(crate) fn reread(&mut self) {
        let selected = std::mem::take(&mut self.saved_selection);
        let row_bytes = self.estimated_row_bytes;
        self.reset_window();
        self.saved_selection = selected;
        self.estimated_row_bytes = row_bytes;
        self.remeasure = true;
    }

    /// Applies the layer's definition query (`fields` are the layer's) as views are read; a
    /// different one reads the view again. True when that read numbers the features anew: a source
    /// without a key ([`FeatureSource::numbers_rows`]) that applies the query as it reads gives its
    /// rows other ids for another query, so the ids parked for the next read are let go, as the
    /// caller must let go of the selection.
    pub(crate) fn set_query(&mut self, text: Option<&str>, fields: &[rustgis_data::Field], env: &rustgis_data::query::Env) -> bool {
        let text = text.map(str::trim).filter(|t| !t.is_empty());
        let page = env.page.as_ref().filter(|_| text.is_some_and(rustgis_data::query::reads_series_page));
        if self.query.as_ref().map(|q| (q.text.as_str(), q.fields.as_slice(), q.env.page.as_ref())) != text.map(|t| (t, fields, page)) {
            let new = text.map(|t| Query {
                text: t.to_string(),
                fields: fields.to_vec(),
                env: rustgis_data::query::Env { page: page.cloned(), ..Default::default() },
            });
            // A source that applies the query as it reads reads other rows for another one.
            let narrowed =
                |h: &Arc<dyn FeatureSource>| [&new, &self.query].into_iter().flatten().any(|q| window::narrows(h.as_ref(), q).is_some());
            let numbered =
                [text, self.query.as_ref().map(|q| q.text.as_str())].into_iter().flatten().any(rustgis_data::query::reads_row_number);
            let renumbered = self.handle.as_ref().is_some_and(|h| h.numbers_rows() && narrowed(h));
            let reread = self.handle.as_ref().is_some_and(|h| h.walks_views() || narrowed(h)) || numbered;
            self.query = new;
            // Row numbering also needs a fresh window to verify its order or report a refusal.
            if reread {
                self.reread();
            }
            if renumbered {
                self.saved_selection.clear();
                self.renumber_pending = true;
            }
            return renumbered;
        }
        false
    }

    /// True when the opened source has no stable key ([`FeatureSource::numbers_rows`]) or a
    /// renumber is pending, so view feature ids (numbered after spatial or query filtering) do not
    /// match an unnarrowed whole-source traversal.
    pub(crate) fn has_unstable_row_ids(&self) -> bool {
        self.renumber_pending || self.handle.as_ref().is_some_and(|h| h.numbers_rows())
    }

    /// Drops disposable view rows while retaining decisions about the unchanged full source.
    pub(crate) fn reset_window(&mut self) {
        self.row_order = None;
        self.row_order_refused = false;
        if self.error.as_deref() == Some(window::ROW_ORDER_REFUSAL) {
            self.clear_error();
        }
        self.forget_window();
        self.pending = None;
        self.ready_cache = None;
        self.estimated_row_bytes = 0;
        self.remeasure = false;
        self.saved_selection.clear();
    }

    /// Drops the window, and with it the retry spent on a failed one: what is read next may be of
    /// another source, query or budget.
    fn forget_window(&mut self) {
        self.window = None;
        self.retried_failed_window = None;
    }

    /// The extent to read for a view, or `None` when the window serves it. `own` is the view in
    /// map units with the map's projection, given when the map is in the source's own system: the
    /// window is then read and kept in map units too, its longitude/latitude extent the place of
    /// that box there.
    pub fn wanted_in(&self, view: &Extent, own: Option<(&Flat, Extent)>) -> Option<Wanted> {
        let v = clamp_world(view);
        if v.is_empty() {
            return None;
        }
        let own = own.filter(|(_, o)| !o.is_empty() && [o.min_x, o.min_y, o.max_x, o.max_y].iter().all(|n| n.is_finite()));
        // A view past the world (zoomed out) reads the world, as in longitude/latitude: clamped to
        // the world's box in map units, or read in longitude/latitude where the map can't place
        // the world (a system for an area).
        let whole = contains(&v, &Extent::WORLD_LONLAT);
        let own = own.and_then(|(flat, o)| {
            if !whole {
                return Some((flat, o));
            }
            let world = map_around(flat, &Extent::WORLD_LONLAT)?;
            let clamped =
                Extent::new(o.min_x.max(world.min_x), o.min_y.max(world.min_y), o.max_x.min(world.max_x), o.max_y.min(world.max_y));
            (!clamped.is_empty()).then_some((flat, clamped))
        });
        let all = self.info().map(|i| i.extent).filter(|e| !e.is_empty());
        // A window is reused only by a view of the kind it was read for: one read in
        // longitude/latitude lacks the features a read in map units also keeps (a place past
        // where longitude/latitude goes), and one read in map units holds less than its
        // longitude/latitude extent.
        if let Some(w) = self.window.as_ref().filter(|w| w.own.is_some() == own.is_some()) {
            // Everything has been read: nothing more to fetch, wherever the view goes. Only in
            // longitude/latitude, where the source's extent bounds every feature it reads; in map
            // units a feature with no place in longitude/latitude lies outside that extent.
            if w.own.is_none() && w.complete && all.is_some_and(|a| contains(&w.extent, &a)) {
                return None;
            }
            // The window covers the view, and is complete or not much larger (a view zoomed well
            // inside a sampled window reads again, for the detail the sample left out).
            let (view, read) = match (own, w.own) {
                (Some((_, o)), Some(read)) => (o, read),
                _ => (v, w.extent),
            };
            if contains(&read, &view) && (w.complete || area(&view) * 6.0 > area(&read)) {
                return None;
            }
        }
        // One read at a time per layer: while one runs, the view waits for it, and the next
        // frame after it lands asks again for wherever the view has gone (so fast panning
        // doesn't pile up reads).
        if self.pending.is_some() {
            return None;
        }
        let lonlat = clamp_world(&v.padded(0.5, 0.0));
        // In map units, the read's longitude/latitude extent is the place of its box there. Where
        // the map can't take that box back (a regional system zoomed far out), it is the view's,
        // as without one; the window is still kept in map units, so the same view doesn't read
        // again.
        if let Some((flat, o)) = own {
            let padded = o.padded(0.5, 0.0);
            let extent = lonlat_around(flat, &padded).map(|e| clamp_world(&e)).filter(|e| !e.is_empty()).unwrap_or(lonlat);
            return Some(Wanted { extent, own: Some(padded) });
        }
        Some(Wanted { extent: lonlat, own: None })
    }

    /// Starts reading an extent: on a background thread unless `block` (or in the browser).
    pub fn start(&mut self, extent: Extent, block: bool) {
        self.start_wanted(Wanted { extent, own: None }, block);
    }

    /// Starts reading what [`SourceLayer::wanted_in`] asked for: on a background thread unless
    /// `block` (or in the browser). A box in map units goes to the source as one in its own
    /// system ([`Request::own`]).
    pub fn start_wanted(&mut self, wanted: Wanted, block: bool) {
        let Wanted { extent, own } = wanted;
        self.ready_cache = None;
        let Some(h) = self.handle.clone() else { return };
        let own_box = own.map(|o| (h.coord_crs(), o));
        let req = Request { extent: Some(extent), limit: self.view_limit(), own: own_box };
        let budget = self.budget();
        let projection = self.projection.clone().unwrap_or(crate::Projection::WebMercator);
        let estimate = if self.remeasure { 0 } else { self.estimated_row_bytes };
        let full_read = self.full_read;
        let fields = self.window_fields;
        let query = self.query.clone();
        let count = self.exact_count();
        let read = move |source: &dyn FeatureSource| {
            let (batch, mut cache) = window::read_mode(source, &req, budget, &projection, estimate, full_read, fields, query.as_ref())?;
            // A complete window can still cover just one part of the source. Ask on the worker:
            // a GeoPackage may need to step over its rows to verify its stored count.
            // Its rows are placed once, for the definition query and the numbers alike: asked again,
            // the source could answer otherwise.
            let order = if cache.row_order_refused { None } else { cache.row_order.or_else(|| source.window_row_order(&batch)) };
            cache.whole =
                batch.complete && batch.every_row.unwrap_or_else(|| source_holds_only(source, count, batch.features.len() as u64));
            cache.numbers = match order {
                Some(WindowRowOrder::WholeLayer) => rustgis_data::RowNumbers::Rows,
                Some(WindowRowOrder::IdsStartingAt(first)) => rustgis_data::RowNumbers::IdsStartingAt(first),
                None => rustgis_data::RowNumbers::Unknown,
            };
            Ok::<_, rustgis_data::DataError>((batch, cache))
        };
        let context = h.info().name.clone();
        let still = rustgis_data::source::remote::current_still();
        let pending = Arc::new(Pending { extent, own, result: Mutex::new(None), still: still.clone() });
        let p = pending.clone();
        // A source by its web address: the read runs as its bytes land (on the desktop and in
        // the browser alike), fetching what it needs in rounds.
        if let Some(file) = h.remote() {
            let (h2, p2) = (h.clone(), p.clone());
            let work = Arc::new(move || {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| read(h2.as_ref()))).unwrap_or_else(|payload| {
                    let incident = rustgis_data::incident::caught(payload.as_ref());
                    Err(rustgis_data::DataError::Format(rustgis_data::incident::message("The read", false, &incident.id)))
                })
            });
            rustgis_data::source::remote::drive(
                file,
                work,
                Box::new(move |r| {
                    if let Ok(mut slot) = p2.result.lock() {
                        *slot = Some(
                            r.map_err(|e| if e.code().is_some() { e.with_context(&context) } else { OpenFailure::typed(e).message() }),
                        );
                    }
                    wake();
                }),
            );
            self.pending = Some(pending);
            let _ = block;
            return;
        }
        let job = move || {
            rustgis_data::source::remote::with_optional_still(still.clone(), || {
                let r = rustgis_data::source::remote::check_still(&still)
                    .and_then(|()| {
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| read(h.as_ref())))
                            .unwrap_or_else(|payload| {
                                let incident = rustgis_data::incident::caught(payload.as_ref());
                                Err(rustgis_data::DataError::Format(rustgis_data::incident::message("The read", false, &incident.id)))
                            })
                            .map_err(|e| if e.code().is_some() { e.with_context(&context) } else { OpenFailure::typed(e).message() })
                    })
                    .and_then(|r| rustgis_data::source::remote::check_still(&still).map(|()| r));
                if let Ok(mut slot) = p.result.lock() {
                    *slot = Some(r);
                }
            })
        };
        #[cfg(not(target_arch = "wasm32"))]
        if !block {
            // The read's requests (a remote FlatGeobuf's or GeoParquet's ranges) belong to the
            // session that asked for it: its diagnostics capture goes with the thread.
            let capture = rustgis_data::diagnostics::Capture::current();
            let spawned = std::thread::Builder::new().name("rustgis-source".into()).spawn(move || {
                let _diagnostics = capture.enter();
                job();
                GENERATION.fetch_add(1, Ordering::Relaxed);
                if let Some(w) = waker().lock().ok().and_then(|w| w.clone()) {
                    w();
                }
            });
            match spawned {
                Ok(_) => self.pending = Some(pending),
                // No thread to read on: say so, and don't ask again until the view moves on.
                Err(e) => {
                    self.saved_selection.clear();
                    self.error = Some(format!("couldn't start reading the layer: {e}"));
                    self.window = Some(Window {
                        extent,
                        complete: true,
                        whole: false,
                        matched: 0,
                        kept: 0,
                        filtered: false,
                        narrowed: None,
                        own,
                        failed: true,
                    });
                }
            }
            return;
        }
        let _ = block;
        job();
        self.pending = Some(pending);
    }

    /// Takes a finished read, if any. With `block`, waits for one in flight (up to a minute).
    pub fn poll(&mut self, block: bool) -> Polled {
        let Some(p) = self.pending.clone() else { return Polled::Idle };
        let start = web_time::Instant::now();
        loop {
            let done = p.result.lock().ok().and_then(|mut r| r.take()).map(|r| rustgis_data::source::remote::check_still(&p.still).and(r));
            match done {
                Some(Ok((b, cache))) => {
                    self.pending = None;
                    self.estimated_row_bytes = cache.mean_bytes;
                    self.remeasure = false;
                    let (extent, own) = (p.extent, p.own);
                    let (kept, filtered, narrowed, whole) = (b.features.len(), cache.filtered, cache.narrowed, cache.whole);
                    let w =
                        Window { extent, complete: b.complete, whole, matched: b.matched, kept, filtered, narrowed, own, failed: false };
                    self.retried_failed_window = None;
                    self.row_order = cache.row_order;
                    self.row_order_refused = cache.row_order_refused;
                    self.ready_cache = Some(cache);
                    self.window = Some(w);
                    if self.row_order_refused {
                        self.error = Some(window::ROW_ORDER_REFUSAL.into());
                    } else {
                        self.clear_error();
                    }
                    return Polled::Done(w, Box::new(b));
                }
                Some(Err(e)) => {
                    self.pending = None;
                    self.ready_cache = None;
                    self.row_order = None;
                    self.saved_selection.clear();
                    self.error = Some(e.clone());
                    // Not read again until the view moves past it.
                    let (extent, own) = (p.extent, p.own);
                    self.window = Some(Window {
                        extent,
                        complete: true,
                        whole: false,
                        matched: 0,
                        kept: 0,
                        filtered: false,
                        narrowed: None,
                        own,
                        failed: true,
                    });
                    return Polled::Failed(e);
                }
                None if block && cfg!(not(target_arch = "wasm32")) && start.elapsed() < web_time::Duration::from_secs(60) => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                // An export that waited a minute for the read: say so rather than draw what's
                // there as if it were the view. (The read carries on; the next view takes it.)
                None if block && cfg!(not(target_arch = "wasm32")) => {
                    let e = "reading the layer took more than a minute".to_string();
                    self.saved_selection.clear();
                    self.error = Some(e.clone());
                    return Polled::Failed(e);
                }
                None => return Polled::Waiting,
            }
        }
    }

    pub(crate) fn view_limit(&self) -> usize {
        match self.limit {
            0 if self.handle.as_ref().is_some_and(|h| h.remote().is_some()) => REMOTE_VIEW_LIMIT,
            0 => VIEW_LIMIT,
            n => n,
        }
    }

    /// Current interactive draw limit, using the same row size and budget as the in-place
    /// window. Before its first read lands there is no byte estimate, only the row cap.
    pub fn draw_limit(&self) -> usize {
        window::count_for(self.view_limit(), self.budget(), self.estimated_row_bytes)
    }

    /// (features read, features matching) when the window is a sample of the view.
    pub fn sampled(&self) -> Option<(usize, u64)> {
        self.window.as_ref().filter(|w| !w.complete).map(|w| (w.kept, w.matched))
    }

    /// Whether the view read kept the definition query's matches, so [`SourceLayer::sampled`]
    /// counts matches rather than every feature in view.
    pub fn sampled_matches(&self) -> bool {
        self.window.as_ref().is_some_and(|w| w.filtered)
    }

    /// How much of the definition query the view read's source applied, when it applied some, so
    /// [`SourceLayer::sampled`] counts the rows it kept.
    pub fn sampled_narrowed(&self) -> Option<Applied> {
        self.window.as_ref().and_then(|w| w.narrowed)
    }

    /// Whether every row of `features` matches `query` (on a layer of `fields`): they are the rows
    /// the view read installed, unchanged (the same allocation, which any edit or replacement
    /// changes, such as a whole-source read put in their place), and its source applied all of
    /// that query exactly as it read ([`Applied::Exactly`]), so the layer needn't apply it again. A
    /// query changed since is read again ([`SourceLayer::set_query`]), so the view's rows are for
    /// the query the source has.
    pub fn read_exactly(&self, features: &rustgis_data::Features, query: &str, fields: &[rustgis_data::Field]) -> bool {
        self.area_features.as_ref().is_some_and(|key| Weak::ptr_eq(key, &features.allocation_key()))
            && self.window.as_ref().is_some_and(|w| w.narrowed == Some(Applied::Exactly))
            && self.query.as_ref().is_some_and(|q| q.text == query.trim() && q.fields == fields)
    }
}

/// Checks a count that a provider can independently verify before trusting its metadata.
fn source_holds_only(source: &dyn FeatureSource, count: Option<u64>, n: u64) -> bool {
    source.holds_more_than(n).map_or(count == Some(n), |more| !more)
}

fn area(e: &Extent) -> f64 {
    e.width() * e.height()
}

fn contains(outer: &Extent, inner: &Extent) -> bool {
    !outer.is_empty()
        && !inner.is_empty()
        && outer.min_x <= inner.min_x
        && outer.min_y <= inner.min_y
        && outer.max_x >= inner.max_x
        && outer.max_y >= inner.max_y
}

/// What a view wants read ([`SourceLayer::wanted_in`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wanted {
    /// Longitude/latitude.
    pub extent: Extent,
    /// The same box in map units, when the map is in the source's own system.
    pub own: Option<Extent>,
}

/// Where a box in map units lies in longitude/latitude: its edges taken back, 16 places each,
/// reaching a pole inside it (a polar system); `None` when the map can't take a place back.
fn lonlat_around(flat: &Flat, e: &Extent) -> Option<Extent> {
    let mut out = Extent::EMPTY;
    const N: usize = 16;
    for i in 0..=N {
        let t = i as f64 / N as f64;
        let (x, y) = (e.min_x + t * e.width(), e.min_y + t * e.height());
        for c in [Coord::new(x, e.min_y), Coord::new(x, e.max_y), Coord::new(e.min_x, y), Coord::new(e.max_x, y)] {
            out.expand(flat.inverse(c).filter(|p| p.is_finite())?);
        }
    }
    for pole in [Coord::new(0.0, 90.0), Coord::new(0.0, -90.0)] {
        if flat.forward(pole).is_some_and(|p| p.is_finite() && e.contains(p)) {
            out = Extent::new(-180.0, out.min_y.min(pole.y), 180.0, out.max_y.max(pole.y));
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Where a longitude/latitude box lies in map units: its edges taken there, 16 places each;
/// `None` when the map can't place one of them.
fn map_around(flat: &Flat, e: &Extent) -> Option<Extent> {
    let mut out = Extent::EMPTY;
    const N: usize = 16;
    for i in 0..=N {
        let t = i as f64 / N as f64;
        let (x, y) = (e.min_x + t * e.width(), e.min_y + t * e.height());
        for c in [Coord::new(x, e.min_y), Coord::new(x, e.max_y), Coord::new(e.min_x, y), Coord::new(e.max_x, y)] {
            out.expand(flat.forward(c).filter(|p| p.is_finite())?);
        }
    }
    (!out.is_empty()).then_some(out)
}

fn clamp_world(e: &Extent) -> Extent {
    if e.is_empty() {
        return *e;
    }
    let c = Extent::new(e.min_x.max(-180.0), e.min_y.max(-90.0), e.max_x.min(180.0), e.max_y.min(90.0));
    if c.is_empty() { Extent::EMPTY } else { c }
}

static GENERATION: AtomicU64 = AtomicU64::new(0);

fn waker() -> &'static Mutex<Option<Arc<dyn Fn() + Send + Sync>>> {
    static W: OnceLock<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>> = OnceLock::new();
    W.get_or_init(|| Mutex::new(None))
}

/// Something read in the background (a feature read, a source opened by its address, a raster's
/// pixels read in place; outside this module, a Zarr step) has landed: the map redraws
/// ([`generation`]) and the UI is woken.
pub fn wake() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
    if let Some(w) = waker().lock().ok().and_then(|w| w.clone()) {
        w();
    }
}

/// Called whenever a background read finishes (the UI asks for a repaint).
pub fn set_waker(f: impl Fn() + Send + Sync + 'static) {
    if let Ok(mut w) = waker().lock() {
        *w = Some(Arc::new(f));
    }
}

/// Bumped whenever a background read finishes, so a cached map image knows to redraw.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

impl SourceLayer {
    /// Persisted source address and local driver paths; handles and embedded data are opaque.
    pub(crate) fn output_slots(&self) -> Vec<(crate::LayerRole, &str, bool, bool)> {
        let SourceLayer {
            path,
            file_name: _,
            table: _,
            shapefile_crs: _,
            lidar_crs: _,
            dbf_encoding: _,
            columns: _,
            parquet_crs: _,
            embedded,
            handle: _,
            window: _,
            render_lod: _,
            render_view: _,
            render_projection: _,
            render_drawn: _,
            pending: _,
            projection: _,
            ready_cache: _,
            byte_budget: _,
            estimated_row_bytes: _,
            remeasure: _,
            full_read: _,
            row_order: _,
            row_order_refused: _,
            saved_selection: _,
            renumber_pending: _,
            grids: _,
            window_fields: _,
            query: _,
            shown: _,
            opening: _,
            error: _,
            schema_refused: _,
            error_said: _,
            login: _,
            deferred_open: _,
            reconnect_required: _,
            limit: _,
            reads: _,
            display_read_said: _,
            noted_window: _,
            recovered: _,
            shared: _,
            retried_failed_window: _,
            area_counts: _,
            area_features: _,
            conversion_info: _,
            conversion_fallback: _,
            conversion_notes_unsaid: _,
            conversion_notes_said: _,
            unread_dates: _,
            rounded_dates: _,
            unread_kinds_said: _,
            rounded_kinds_said: _,
            null_text: _,
            null_text_said: _,
            not_utf8: _,
            not_utf8_in: _,
            not_utf8_said: _,
            read_notes: _,
            read_note_kinds: _,
            opening_notes: _,
            opening_notes_said: _,
            opening_said_here: _,
            gdal,
            duckdb,
            postgis,
            mysql,
            sqlserver,
            saved_count: _,
            saved_count_checked: _,
        } = self;
        use crate::{LayerRole as R, paths};
        let mut out = Vec::new();
        if let Some(p) = path {
            out.push((
                R::Streamed,
                p.as_str(),
                true,
                embedded.is_none()
                    && gdal.is_none()
                    && duckdb.is_none()
                    && postgis.is_none()
                    && mysql.is_none()
                    && sqlserver.is_none()
                    && paths::is_local(p),
            ));
        }
        if let Some(g) = gdal {
            out.push((R::GdalPath, g.path.as_str(), false, paths::is_local(&g.path)));
        }
        if let Some(d) = duckdb {
            if let Some(p) = &d.database {
                out.push((R::DuckDbDatabase, p.as_str(), true, paths::is_local(p)));
            }
            if let Some(sql) = &d.sql {
                out.push((R::DuckDbSql, sql.as_str(), true, false));
            }
        }
        if let Some(pg) = postgis {
            out.push((R::PostgisDatabase, pg.database.as_str(), true, false));
        }
        if let Some(my) = mysql {
            out.push((R::MysqlDatabase, my.database.as_str(), true, false));
        }
        if let Some(ms) = sqlserver {
            out.push((R::SqlServerDatabase, ms.database.as_str(), true, false));
        }
        out
    }

    /// Resolves a prepared field without examining its written contents.
    pub(crate) fn output_slot_mut(&mut self, role: crate::LayerRole) -> Option<&mut String> {
        match role {
            crate::LayerRole::Streamed => self.path.as_mut(),
            crate::LayerRole::GdalPath => Some(&mut self.gdal.as_mut()?.path),
            crate::LayerRole::DuckDbDatabase => self.duckdb.as_mut()?.database.as_mut(),
            crate::LayerRole::DuckDbSql => self.duckdb.as_mut()?.sql.as_mut(),
            crate::LayerRole::PostgisDatabase => Some(&mut self.postgis.as_mut()?.database),
            crate::LayerRole::MysqlDatabase => Some(&mut self.mysql.as_mut()?.database),
            crate::LayerRole::SqlServerDatabase => Some(&mut self.sqlserver.as_mut()?.database),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn opening_codes_follow_the_attempt_through_group_cancel_and_retry() {
        use rustgis_data::{DataError, error::ErrorCode};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let mut missing = super::SourceLayer { path: Some("/rustgis-missing-source/source.geojson".into()), ..Default::default() };
        let error = missing.open().unwrap_err();
        assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::FileNotFound));
        let uncoded = super::OpenFailure::typed(DataError::Format("[error.file-not-found] source text".into())).message();
        assert_eq!(ErrorCode::from_message(&uncoded), None);
        assert!(uncoded.contains("[error.file-not-found] source text"));
        let attempts = Arc::new(AtomicUsize::new(0));
        let mut a = super::SourceLayer::default();
        let mut b = super::SourceLayer::default();
        let counted = attempts.clone();
        let first = a.begin_local(Box::new(move || {
            counted.fetch_add(1, Ordering::Relaxed);
            Err(DataError::Login("refused driver detail".into()))
        }));
        let counted = attempts.clone();
        let second = b.begin_local(Box::new(move || {
            counted.fetch_add(1, Ordering::Relaxed);
            Err(DataError::Format("must not connect twice".into()))
        }));
        super::run_together(vec![first, second], 1, &rustgis_data::diagnostics::Capture::current());
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
        let error = b.open().unwrap_err();
        assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::SourceAccessDenied));
        assert!(error.contains("refused driver detail"));
        // Cancel after the refusal landed: the login flag keeps its historical control meaning,
        // while the selected cancellation must not inherit that refusal's classification.
        a.opening.as_ref().unwrap().progress.as_ref().unwrap().cancelled.store(true, Ordering::Relaxed);
        assert_eq!(a.open().unwrap_err(), "opening the layer was cancelled");
        assert!(a.login);
        let retry = a.begin_local(Box::new(|| Err(DataError::Io(std::io::Error::from(std::io::ErrorKind::NotFound)))));
        retry.run();
        let error = a.open().unwrap_err();
        assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::FileNotFound));
        assert!(!a.login);
        a.clear_error();
        assert_eq!(a.error_unsaid(), None);
        assert_eq!(
            super::database_open_error(DataError::Io(std::io::Error::from(std::io::ErrorKind::NotFound))).code(),
            Some(ErrorCode::FileNotFound)
        );
    }

    /// The threads that open a project read's databases use the read's own passwords: a saved
    /// connection's login in the session's cache isn't theirs to send, and one typed for an address is.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn database_open_workers_use_the_project_reads_passwords() {
        use rustgis_data::source::duckdb;
        use std::sync::{Condvar, Mutex};
        if rustgis_data::threads::for_items(2) < 2 {
            eprintln!("skipped: one thread, so no worker to check");
            return;
        }
        let (saved, typed) = ("host=worker-scope-saved dbname=a", "host=worker-scope-typed dbname=a");
        duckdb::set_connection_password(saved, "worker-scope", Some("saved"));
        duckdb::remember_password(typed, "typed");
        let capture = rustgis_data::diagnostics::Capture::current();
        // Each item waits a while for the other, so one of them runs on the worker thread.
        let (arrived, met) = (Mutex::new(0usize), Condvar::new());
        let seen = Mutex::new(Vec::new());
        duckdb::with_isolated_passwords(|| {
            super::side_by_side(vec![0, 1], 2, &capture, |_, _| {
                let mut n = arrived.lock().unwrap();
                *n += 1;
                met.notify_all();
                // test-wait: the other item's arrival has no signal but this one; bounded so a worker that didn't start fails the test instead of hanging it
                let _ = met.wait_timeout_while(n, std::time::Duration::from_secs(10), |n| *n < 2).unwrap();
                seen.lock().unwrap().push((std::thread::current().id(), duckdb::has_password(saved), duckdb::has_password(typed)));
            });
        });
        duckdb::forget_connection_password("worker-scope");
        let seen = seen.into_inner().unwrap();
        assert_eq!(seen.len(), 2);
        assert_ne!(seen[0].0, seen[1].0, "one item ran on a worker");
        // The saved login isn't the workers' to send; the password typed for an address is.
        assert!(seen.iter().all(|&(_, saved, typed)| !saved && typed), "{seen:?}");
    }

    /// A database's login is checked alone, once: a refusal lands on each of its layers without
    /// opening any; a connection is kept, for the opens to share, until all of them, the first
    /// among them, have run side by side. Opened in place, they also stop with the waiting run.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_database_checks_its_login_alone_then_opens_its_layers_together() {
        use rustgis_data::DataError;
        use std::sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        };
        let capture = rustgis_data::diagnostics::Capture::current();
        let opened = Arc::new(AtomicUsize::new(0));
        let connection = Arc::new(());
        let layers = || [super::SourceLayer::default(), super::SourceLayer::default(), super::SourceLayer::default()];
        // Each open says whether the checked connection was still open as it ran.
        let opens = |layers: &mut [super::SourceLayer], login: &dyn Fn() -> super::LoginCheck| -> Vec<super::LocalOpen> {
            layers
                .iter_mut()
                .map(|l| {
                    let (opened, shared) = (opened.clone(), Arc::downgrade(&connection));
                    let mut open = l.begin_local(Box::new(move || {
                        opened.fetch_add(1, Ordering::Relaxed);
                        Err(DataError::Format(format!("connected: {}", shared.strong_count() > 1)))
                    }));
                    open.login = Some(login());
                    open
                })
                .collect()
        };

        let mut refused = layers();
        let checks = Arc::new(AtomicUsize::new(0));
        let check = || -> super::LoginCheck {
            let checks = checks.clone();
            Box::new(move || {
                checks.fetch_add(1, Ordering::Relaxed);
                Err(DataError::Login("password authentication failed".into()))
            })
        };
        super::run_together(opens(&mut refused, &check), 3, &capture);
        assert_eq!((checks.load(Ordering::Relaxed), opened.load(Ordering::Relaxed)), (1, 0));
        for l in &mut refused {
            assert!(l.open().unwrap_err().contains("password authentication failed"));
            assert!(l.login);
        }

        let mut connected = layers();
        let check = || -> super::LoginCheck {
            // Held only once the check runs, so the opens see what `run_together` keeps.
            let connection = Arc::downgrade(&connection);
            Box::new(move || Ok(Box::new(connection.upgrade()) as Box<dyn std::any::Any + Send>))
        };
        let given = opens(&mut connected, &check);
        // Only the first open's check runs: the others' are never needed.
        super::run_together(given, 3, &capture);
        assert_eq!(opened.load(Ordering::Relaxed), 3);
        for l in &mut connected {
            assert_eq!(l.open().unwrap_err(), "connected: true");
            assert!(!l.login);
        }
        assert_eq!(Arc::strong_count(&connection), 1);

        let before = opened.load(Ordering::Relaxed);
        let mut stopped = layers();
        let given = opens(&mut stopped, &check);
        let _stop = rustgis_data::progress::also_stop_when(Arc::new(AtomicBool::new(true)));
        super::open_databases_in_place(vec![given]);
        assert_eq!(opened.load(Ordering::Relaxed), before);
        for l in &mut stopped {
            assert!(l.open().unwrap_err().contains("cancel"), "{:?}", l.error);
        }
    }

    struct ReadFailure {
        info: rustgis_data::source::SourceInfo,
        outcome: std::sync::Arc<std::sync::atomic::AtomicU8>,
    }

    impl rustgis_data::source::FeatureSource for ReadFailure {
        fn info(&self) -> &rustgis_data::source::SourceInfo {
            &self.info
        }
        fn reads_fields_alone(&self) -> bool {
            true
        }
        fn streams_chunks(&self) -> bool {
            self.info.format == "chunked"
        }
        fn visit_whole_fields_with_workspace(
            &self,
            _keep: &[usize],
            _check: &dyn Fn(usize) -> rustgis_data::Result<()>,
            _left: &dyn Fn() -> usize,
            _visit: &mut dyn FnMut(rustgis_data::Feature, usize) -> rustgis_data::Result<()>,
        ) -> Option<rustgis_data::Result<rustgis_data::source::Batch>> {
            Some(self.read(&rustgis_data::source::Request::all()))
        }
        fn read(&self, _req: &rustgis_data::source::Request) -> rustgis_data::Result<rustgis_data::source::Batch> {
            match self.outcome.load(std::sync::atomic::Ordering::Relaxed) {
                0 => Err(rustgis_data::DataError::Io(std::io::Error::from(std::io::ErrorKind::NotFound))),
                1 => Err(rustgis_data::DataError::Login("login refused".into())),
                2 => Err(rustgis_data::DataError::Cancelled),
                _ => Ok(rustgis_data::source::Batch { complete: true, ..Default::default() }),
            }
        }
    }

    #[test]
    fn typed_read_failures_survive_fields_and_window_landing_and_retry() {
        use std::sync::{
            Arc,
            atomic::{AtomicU8, Ordering},
        };
        let outcome = Arc::new(AtomicU8::new(0));
        let handle = ReadFailure {
            info: rustgis_data::source::SourceInfo {
                name: "Read fixture".into(),
                format: "test",
                geometry_type: rustgis_data::GeometryType::Point,
                fields: Vec::new(),
                extent: rustgis_geom::Extent::new(0.0, 0.0, 1.0, 1.0),
                count: None,
                crs: "EPSG:4326".into(),
                indexed: false,
                notes: Default::default(),
                zm_dropped: false,
                crs_block: None,
            },
            outcome: outcome.clone(),
        };
        let mut source = super::SourceLayer { handle: Some(Arc::new(handle)), ..Default::default() };
        for (state, prefix) in [(0, "[error.file-not-found]"), (1, "[error.source-access-denied]")] {
            outcome.store(state, Ordering::Relaxed);
            let fields = source.read_fields(&[]).unwrap().unwrap_err();
            assert!(fields.starts_with(prefix), "{fields}");
            assert_eq!(fields.matches("Read fixture").count(), 1);
            source.start(rustgis_geom::Extent::new(0.0, 0.0, 1.0, 1.0), true);
            let super::Polled::Failed(error) = source.poll(true) else { panic!("expected failed read") };
            assert!(error.starts_with(prefix), "{error}");
            assert_eq!(source.error_unsaid(), Some(error));
            assert_eq!(source.error_unsaid(), None);
        }
        outcome.store(2, Ordering::Relaxed);
        // The old login state is not evidence about this read's cancellation.
        source.login = true;
        source.start(rustgis_geom::Extent::new(0.0, 0.0, 1.0, 1.0), true);
        let super::Polled::Failed(error) = source.poll(true) else { panic!("expected cancellation") };
        assert_eq!(error, rustgis_data::DataError::Cancelled.to_string());
        outcome.store(3, Ordering::Relaxed);
        assert!(source.read_fields(&[]).unwrap().is_ok());
        source.start(rustgis_geom::Extent::new(0.0, 0.0, 1.0, 1.0), true);
        assert!(matches!(source.poll(true), super::Polled::Done(..)));
        assert_eq!(source.read_error(), None);
    }

    /// An open that failed in a shared slot, and what a copy's own open said, go to the layer.
    #[test]
    fn a_layer_takes_the_whole_outcome_of_an_open_its_copy_took() {
        let slot = super::OpeningState::new();
        let mut live = super::SourceLayer { opening: Some(slot.clone()), ..Default::default() };
        let mut copy = live.clone();
        *slot.lock().unwrap() = Some(Err("refused".into()));
        (copy.opening, copy.error, copy.login) = (None, Some("refused".into()), true);
        live.take_noted(&mut copy, true);
        assert!(!live.is_pending() && live.login);
        assert_eq!(live.error.as_deref(), Some("refused"));
        let mut live = super::SourceLayer::default();
        let mut copy = live.clone();
        (copy.error, copy.login, copy.conversion_fallback) = (Some("log in".into()), true, Some("saved copy".into()));
        live.take_noted(&mut copy, true);
        assert!(live.login);
        assert_eq!(live.take_conversion_fallback().as_deref(), Some("saved copy"));
    }

    /// An open source with a date, a number and a yes/no field.
    fn open_values() -> super::SourceLayer {
        use rustgis_data::{Field, FieldType, GeometryType, source::SourceInfo};
        use std::sync::{Arc, atomic::AtomicU8};

        let handle = ReadFailure {
            info: SourceInfo {
                name: "values".into(),
                format: "test",
                geometry_type: GeometryType::Point,
                fields: vec![
                    Field::new("at", FieldType::Date),
                    Field::new("amount", FieldType::Double),
                    Field::new("ok", FieldType::Boolean),
                ],
                extent: rustgis_geom::Extent::new(0.0, 0.0, 1.0, 1.0),
                count: None,
                crs: "EPSG:4326".into(),
                indexed: false,
                notes: Default::default(),
                zm_dropped: false,
                crs_block: None,
            },
            outcome: Arc::new(AtomicU8::new(3)),
        };
        super::SourceLayer { handle: Some(Arc::new(handle)), ..Default::default() }
    }

    const ROUNDED_DATE_TIME: &str = "1 date-time was rounded to the microsecond, as more digits than that aren't kept, in 'at'";
    const ROUNDED_NUMBERS: &str = "2 numbers were rounded to the nearest decimal number, changing digits before the point, as a decimal field doesn't keep more than 15 or 16 digits, in 'amount'";

    /// Taking a copy's counts does not repeat a field kind the live layer already said.
    #[test]
    fn take_noted_keeps_only_the_copys_unsaid_field_kinds() {
        let mut live = open_values();
        let mut copy = live.clone();
        let window = rustgis_geom::Extent::new(0.0, 0.0, 1.0, 1.0);

        live.saw_unread_dates(&window, &[1, 0], &[1, 0]);
        let (dates, rounded) = live.take_unread_dates();
        assert_eq!(dates.unwrap().0.text, "1 value isn't a date and was read as empty, in 'at'");
        assert_eq!(rounded.unwrap().text, ROUNDED_DATE_TIME);

        copy.saw_unread_dates(&window, &[2, 3], &[4, 2]);
        live.take_noted(&mut copy, true);
        let (numbers, rounded) = live.take_unread_dates();
        let (note, lead) = numbers.unwrap();
        assert_eq!(lead, "some values in its number fields aren't numbers and show as empty");
        assert_eq!(note.text, "3 values aren't numbers and were read as empty, in 'amount'");
        assert_eq!(rounded.map(|note| note.text).as_deref(), Some(ROUNDED_NUMBERS));
    }

    /// Rounded date-times and rounded numbers are each said once, whichever a view read finds first.
    #[test]
    fn rounded_field_kinds_are_said_independently() {
        let window = rustgis_geom::Extent::new(0.0, 0.0, 1.0, 1.0);
        let said = |reads: &[&[usize]]| {
            let mut source = open_values();
            let mut say = |rounded: &&[usize]| {
                source.saw_unread_dates(&window, &[], rounded);
                source.take_unread_dates().1.map(|note| note.text)
            };
            reads.iter().map(&mut say).collect::<Vec<_>>()
        };
        let (date_time, numbers) = (Some(ROUNDED_DATE_TIME.to_string()), Some(ROUNDED_NUMBERS.to_string()));
        // The second read finds the said kind again beside the new one; the third finds only said kinds.
        assert_eq!(
            [said(&[&[1, 0], &[3, 2], &[3, 4]]), said(&[&[0, 2], &[1, 3], &[3, 4]])],
            [[date_time.clone(), numbers.clone(), None], [numbers, date_time.clone(), None]]
        );
        // The note calls whatever isn't a number a date-time, so either covers the other.
        assert_eq!(said(&[&[1, 0], &[0, 0, 5]]), [date_time.clone(), None]);
        let yes_no = "5 date-times were rounded to the microsecond, as more digits than that aren't kept, in 'ok'";
        assert_eq!(said(&[&[0, 0, 5], &[1, 0]]), [Some(yes_no.to_string()), None]);
        // A count past the fields is added to the numbers the note names: date-times aren't said yet.
        let past = ROUNDED_NUMBERS.replace("2 numbers", "3 numbers");
        assert_eq!(said(&[&[0, 2, 0, 1], &[1, 0]]), [Some(past), date_time.clone()]);
        // Alone, the note calls it a date-time.
        let alone = said(&[&[0, 0, 0, 1], &[1, 0], &[0, 2]]);
        assert!(alone[0].as_ref().is_some_and(|text| text.starts_with("1 date-time was rounded")), "{alone:?}");
        assert_eq!(alone[1..], [None, Some(ROUNDED_NUMBERS.to_string())]);
    }

    /// A copy that holds no window for a moment doesn't make the one it read before news again.
    #[test]
    fn a_window_given_as_news_isnt_news_after_a_copy_held_none() {
        let mut live = super::SourceLayer::default();
        let mut copy = live.clone();
        copy.area_counts = ambiguous();
        let extent = rustgis_geom::Extent::new(0.0, 0.0, 1.0, 1.0);
        let window = super::Window {
            extent,
            complete: true,
            whole: false,
            matched: 0,
            kept: 0,
            filtered: false,
            narrowed: None,
            own: None,
            failed: false,
        };
        (copy.window, copy.reads) = (Some(window), 1);
        assert!(live.take_noted(&mut copy, true));
        (copy.window, copy.reads) = (None, 2);
        live.take_noted(&mut copy, true);
        (copy.window, copy.reads) = (Some(window), 3);
        assert!(!live.take_noted(&mut copy, true));
        // Nor is holding none, beside a layer that holds one, which keeps what was given.
        live.window = Some(super::Window { extent: rustgis_geom::Extent::new(2.0, 2.0, 3.0, 3.0), ..window });
        (copy.window, copy.reads) = (None, 4);
        assert!(!live.take_noted(&mut copy, true));
        (copy.window, copy.reads) = (Some(window), 5);
        assert!(!live.take_noted(&mut copy, true));
        (live.window, live.reads) = (Some(window), 1);
        assert!(!live.take_display_news());
        // Gone elsewhere and come back, the layer says it as the map view alone would.
        assert!(looks(&mut live, a_window(5.0), 2));
        assert!(looks(&mut live, window, 3));
        // Read by another query, a window a copy gave is looked at.
        let mut live = super::SourceLayer::default();
        assert!(
            live.take_noted(
                &mut super::SourceLayer { window: Some(window), reads: 1, area_counts: ambiguous(), ..Default::default() },
                true
            )
        );
        live.set_query(Some("1 = 1"), &[], &Default::default());
        assert!(looks(&mut live, window, 1));
    }

    /// What a read that found a ring whose area is ambiguous counted.
    fn ambiguous() -> super::AmbiguousAreas {
        super::AmbiguousAreas { rings: 1, features: 1 }
    }

    /// A window read for a view is not reused by one panned so that what a shadow casts onto it
    /// comes from past the window (#4613): the issue's table at a quarter of its size.
    #[test]
    fn a_window_is_not_reused_where_shadows_reach_past_it() {
        use rustgis_geom::Extent;
        let rows = |min_x: f64, max_x: f64| Extent::new(min_x, -5.0, max_x, 5.0);
        let mut layer = super::SourceLayer::default();
        // The first read for the view 0 to 30: the view padded by half its size either way.
        let first = layer.wanted_in(&rows(0.0, 30.0), None).expect("a first read");
        assert_eq!(first.extent.min_x, -15.0);
        assert_eq!(first.extent.max_x, 45.0);
        layer.window = Some(super::Window {
            extent: first.extent,
            complete: true,
            whole: false,
            matched: 0,
            kept: 0,
            filtered: false,
            narrowed: None,
            own: None,
            failed: false,
        });
        // Panned to 14.75 to 44.75: a shadow reaching 10 to the right comes from as far as 54.75,
        // past the window's 45.
        let panned = rows(14.75, 44.75);
        assert!(layer.wanted_in(&panned, None).is_none(), "without a shadow the window still serves it");
        let grown = rows(14.75, 54.75);
        let again = layer.wanted_in(&grown, None).expect("a shadow reaching past the window reads again");
        assert!(again.extent.max_x >= 54.75, "the new read holds the features casting onto the view: {:?}", again.extent);
        // A shadow that stays within the window keeps it.
        assert!(layer.wanted_in(&rows(14.75, 44.9), None).is_none());
    }

    fn a_window(west: f64) -> super::Window {
        let extent = rustgis_geom::Extent::new(west, 0.0, west + 1.0, 1.0);
        super::Window {
            extent,
            complete: true,
            whole: false,
            matched: 0,
            kept: 0,
            filtered: false,
            narrowed: None,
            own: None,
            failed: false,
        }
    }

    /// Whether the layer, holding `window` as its read `reads`, looks at it.
    fn looks(live: &mut super::SourceLayer, window: super::Window, reads: u64) -> bool {
        (live.window, live.reads) = (Some(window), reads);
        live.take_display_news()
    }

    /// A window a copy couldn't read, or showed on a layer with no area to say, isn't marked as
    /// looked at.
    #[test]
    fn only_a_window_read_for_areas_is_marked_as_looked_at() {
        // A numbering refusal stays through a later read that fails, which showed nothing.
        for (areas, error, refused) in
            [(true, Some("gone".to_string()), false), (false, None, false), (true, Some("gone".to_string()), true)]
        {
            let mut live = super::SourceLayer::default();
            let mut copy = live.clone();
            (copy.window, copy.reads, copy.error, copy.row_order_refused) = (Some(a_window(0.0)), 1, error.clone(), refused);
            if !areas {
                copy.area_counts = ambiguous();
            }
            assert!(!live.take_noted(&mut copy, areas), "areas: {areas}, error: {error:?}");
            live.clear_error();
            assert!(looks(&mut live, a_window(0.0), 1), "areas: {areas}, error: {error:?}");
        }
        // A whole-source draw after that failed read puts the refusal back as the failure, over a
        // window that counted nothing.
        let mut live = super::SourceLayer::default();
        let mut copy = live.clone();
        (copy.window, copy.reads, copy.row_order_refused) = (Some(a_window(0.0)), 1, true);
        copy.error = Some("gone".into());
        copy.clear_whole_draw_error();
        assert!(!live.take_noted(&mut copy, true));
        // The refusal itself keeps the rows the read gave.
        let mut live = super::SourceLayer::default();
        let mut copy = live.clone();
        (copy.window, copy.reads, copy.row_order_refused) = (Some(a_window(0.0)), 1, true);
        copy.error = Some(super::window::ROW_ORDER_REFUSAL.into());
        copy.area_counts = ambiguous();
        assert!(live.take_noted(&mut copy, true));
    }

    /// A window the layer holds as a failed read, or by another query, showed it nothing of the
    /// copy's.
    #[test]
    fn a_window_the_layer_holds_otherwise_is_news_from_a_copy() {
        let failed = super::SourceLayer { window: Some(a_window(0.0)), error: Some("gone".into()), ..Default::default() };
        let mut other = super::SourceLayer { window: Some(a_window(0.0)), ..Default::default() };
        other.set_query(Some("1 = 1"), &[], &Default::default());
        other.window = Some(a_window(0.0));
        for mut live in [failed, other] {
            let mut copy = super::SourceLayer { window: Some(a_window(0.0)), reads: 1, area_counts: ambiguous(), ..Default::default() };
            assert!(live.take_noted(&mut copy, true));
        }
    }

    #[test]
    fn a_saved_sources_opening_notes_are_queued_when_its_off_frame_open_lands() {
        use std::sync::{Arc, atomic::AtomicU8};

        let handle = Arc::new(ReadFailure {
            info: rustgis_data::source::SourceInfo {
                name: "Noted fixture".into(),
                format: "test",
                geometry_type: rustgis_data::GeometryType::Point,
                fields: Vec::new(),
                extent: rustgis_geom::Extent::new(0.0, 0.0, 1.0, 1.0),
                count: None,
                crs: "EPSG:4326".into(),
                indexed: false,
                notes: ["opening note"].into_iter().collect(),
                zm_dropped: false,
                crs_block: None,
            },
            outcome: Arc::new(AtomicU8::new(3)),
        }) as Arc<dyn rustgis_data::source::FeatureSource>;
        let opening = super::OpeningState::new();
        let mut source = super::SourceLayer {
            path: Some("https://example.test/noted.fgb".into()),
            opening: Some(opening.clone()),
            ..Default::default()
        };

        source.open_saved(&[], false).unwrap();
        assert!(source.take_read_notes().is_empty());
        *opening.lock().unwrap() = Some(Ok(handle.clone()));
        source.open_for_fields(&[]).unwrap();
        assert_eq!(source.take_read_notes(), ["opening note"]);
        assert!(source.take_read_notes().is_empty());

        // An off-frame open landed through `open_for_fields` alone (such as S3 `reopen` or a
        // deferred database open consumed by `sync_source`) also queues its opening notes once.
        let deferred = super::OpeningState::new();
        *deferred.lock().unwrap() = Some(Ok(handle));
        let mut lazy =
            super::SourceLayer { path: Some("https://example.test/lazy.fgb".into()), opening: Some(deferred), ..Default::default() };
        lazy.open_for_fields(&[]).unwrap();
        assert_eq!(lazy.take_read_notes(), ["opening note"]);
        assert!(lazy.take_read_notes().is_empty());
    }

    /// A shared off-frame open says its opening notes once: a temporary copy dropped without
    /// draining notes leaves them to the live layer, and an Undo snapshot taken before the open
    /// landed does not repeat them once the live layer has said them.
    #[test]
    fn an_off_frame_open_says_its_opening_notes_once_across_undo_and_copies() {
        use std::sync::{Arc, atomic::AtomicU8};

        let handle = Arc::new(ReadFailure {
            info: rustgis_data::source::SourceInfo {
                name: "Noted fixture".into(),
                format: "test",
                geometry_type: rustgis_data::GeometryType::Point,
                fields: Vec::new(),
                extent: rustgis_geom::Extent::new(0.0, 0.0, 1.0, 1.0),
                count: None,
                crs: "EPSG:4326".into(),
                indexed: false,
                notes: ["opening note"].into_iter().collect(),
                zm_dropped: false,
                crs_block: None,
            },
            outcome: Arc::new(AtomicU8::new(3)),
        }) as Arc<dyn rustgis_data::source::FeatureSource>;
        let opening = super::OpeningState::new();
        let mut live = super::SourceLayer {
            path: Some("https://example.test/noted.fgb".into()),
            opening: Some(opening.clone()),
            ..Default::default()
        };
        let mut snapshot = live.clone();
        let mut temp_copy = live.clone();
        *opening.lock().unwrap() = Some(Ok(handle));

        // Temporary copy lands first and is dropped without saying notes.
        temp_copy.open_for_fields(&[]).unwrap();
        drop(temp_copy);

        // Live layer lands and says the opening note once.
        live.open_for_fields(&[]).unwrap();
        assert_eq!(live.take_read_notes(), ["opening note"]);
        assert!(live.take_read_notes().is_empty());

        // Restored Undo snapshot lands the same shared slot without repeating the note.
        snapshot.keep_read_notes(&live);
        snapshot.open_for_fields(&[]).unwrap();
        assert!(snapshot.take_read_notes().is_empty());
    }

    /// A reconversion reports its notes through `take_conversion_notes` only, never repeating them
    /// in `read_notes`.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_reconversion_keeps_its_notes_on_the_conversion_channel_only() {
        let note = "GDAL: 2 features of another geometry type were left out";
        let (mut live, open) = reconversion_of(note);
        open.run();
        live.open_saved(&[], false).unwrap();
        assert!(live.take_read_notes().is_empty());
        assert_eq!(live.take_conversion_notes(), vec![note]);
        assert!(live.take_conversion_notes().is_empty());
    }

    /// A failure back after a recovery that read no window, as a whole-source draw's, isn't the
    /// one a copy made before it shares.
    #[test]
    fn a_copys_working_read_leaves_a_failure_back_after_a_whole_draw_recovered() {
        let mut live = super::SourceLayer { error: Some("gone".into()), ..Default::default() };
        let mut copy = live.clone();
        copy.leave_unsaid();
        live.clear_whole_draw_error();
        live.error = Some("gone".into());
        (copy.error, copy.reads) = (None, copy.reads + 1);
        live.take_noted(&mut copy, false);
        assert_eq!(live.error.as_deref(), Some("gone"));
    }

    /// A recovery by a whole-source draw reads no window, and still clears the failure shared.
    #[test]
    fn a_copys_whole_draw_recovery_clears_the_failure_it_shared() {
        let mut live = super::SourceLayer { error: Some("gone".into()), ..Default::default() };
        let mut copy = live.clone();
        copy.leave_unsaid();
        copy.clear_whole_draw_error();
        live.take_noted(&mut copy, false);
        assert_eq!(live.error, None);
    }

    /// #5115 (7): a failed read's empty placeholder window is dropped when `take_noted` /
    /// `clear_error` clears the failure after a copy's read succeeds, so `wanted_in` asks again;
    /// a real complete window is kept by `clear_error`.
    #[test]
    fn a_failed_window_is_dropped_when_its_error_is_cleared() {
        use std::sync::{
            Arc,
            atomic::{AtomicU8, Ordering},
        };
        let extent = rustgis_geom::Extent::new(0.0, 0.0, 1.0, 1.0);
        let outcome = Arc::new(AtomicU8::new(0));
        let handle = Arc::new(ReadFailure {
            info: rustgis_data::source::SourceInfo {
                name: "Retry fixture".into(),
                format: "test",
                geometry_type: rustgis_data::GeometryType::Point,
                fields: Vec::new(),
                extent,
                count: None,
                crs: "EPSG:4326".into(),
                indexed: false,
                notes: Default::default(),
                zm_dropped: false,
                crs_block: None,
            },
            outcome: outcome.clone(),
        }) as Arc<dyn rustgis_data::source::FeatureSource>;
        let mut live = super::SourceLayer { handle: Some(handle), ..Default::default() };
        live.start(extent, true);
        assert!(matches!(live.poll(true), super::Polled::Failed(_)));
        assert!(live.error.is_some());
        assert!(live.has_failed_window(), "failed read installs a placeholder window");
        assert!(live.wanted_in(&extent, None).is_none(), "placeholder suppresses retry while error holds");

        let mut copy = live.clone();
        copy.leave_unsaid();
        outcome.store(3, Ordering::Relaxed);
        copy.start(extent, true);
        assert!(matches!(copy.poll(true), super::Polled::Done(..)));
        assert!(copy.error.is_none());

        live.take_noted(&mut copy, false);
        assert!(live.error.is_none(), "copy's successful read cleared the live error");
        assert!(live.window.is_none(), "placeholder window must be dropped when error is cleared");
        assert!(!live.has_failed_window());
        assert!(live.wanted_in(&extent, None).is_some(), "wanted_in must ask again after placeholder is dropped");

        // A real complete window is kept when clear_error runs.
        live.start(extent, true);
        assert!(matches!(live.poll(true), super::Polled::Done(..)));
        let real = live.window;
        assert!(real.is_some());
        live.clear_error();
        assert_eq!(live.window, real, "a real complete window must be kept by clear_error");
        assert!(live.wanted_in(&extent, None).is_none());
    }

    /// #5115 (7): a failed window read's placeholder is dropped for one retry only, by
    /// `take_noted`: not by an adopted frame of a chunked source (`Map::adopt_caches`), nor again
    /// by a page copy made after the retry failed too, which would read it in a loop.
    #[test]
    fn a_failed_window_is_not_read_again_in_a_loop() {
        use std::sync::{
            Arc,
            atomic::{AtomicU8, Ordering},
        };
        let extent = rustgis_geom::Extent::new(0.0, 0.0, 1.0, 1.0);
        let outcome = Arc::new(AtomicU8::new(0));
        let failing = |format| {
            let handle = Arc::new(ReadFailure {
                info: rustgis_data::source::SourceInfo {
                    name: "Retry fixture".into(),
                    format,
                    geometry_type: rustgis_data::GeometryType::Point,
                    fields: Vec::new(),
                    extent,
                    count: None,
                    crs: "EPSG:4326".into(),
                    indexed: false,
                    notes: Default::default(),
                    zm_dropped: false,
                    crs_block: None,
                },
                outcome: outcome.clone(),
            }) as Arc<dyn rustgis_data::source::FeatureSource>;
            let mut live = super::SourceLayer { handle: Some(handle), ..Default::default() };
            live.start(extent, true);
            assert!(matches!(live.poll(true), super::Polled::Failed(_)));
            live
        };

        let mut map = crate::Map::new("Map");
        let id = map.add_streamed("Sites", failing("chunked"));
        assert!(map.layer(id).unwrap().source.as_ref().unwrap().chunk_source().is_some());
        // A frame drawn on a copy from the whole file, which read well.
        let mut drawn = map.clone();
        drawn.layer_mut(id).unwrap().source.as_mut().unwrap().clear_whole_draw_error();
        map.adopt_caches(&drawn);
        let live = map.layer(id).unwrap().source.as_ref().unwrap();
        assert!(live.error.is_none());
        assert!(live.wanted_in(&extent, None).is_none(), "an adopted frame must not read the failed window again");

        let mut live = failing("test");
        let page_read = |live: &mut super::SourceLayer| {
            outcome.store(3, Ordering::Relaxed);
            let mut copy = live.clone();
            copy.leave_unsaid();
            copy.start(extent, true);
            assert!(matches!(copy.poll(true), super::Polled::Done(..)));
            live.take_noted(&mut copy, false);
        };
        page_read(&mut live);
        assert!(live.error.is_none());
        assert!(live.wanted_in(&extent, None).is_some(), "one retry");
        outcome.store(0, Ordering::Relaxed);
        live.start(extent, true);
        assert!(matches!(live.poll(true), super::Polled::Failed(_)));
        page_read(&mut live);
        assert!(live.wanted_in(&extent, None).is_none(), "a new copy must not make it read again and again");
        assert!(live.has_failed_window(), "a lock taken now still names the layer");
        assert!(live.error.is_some(), "a layer left empty still says why");

        // Another view has a retry of its own, one of the same extent read in map units too, and so
        // has the same view once it is read again or the source is reset or opened anew.
        let other = rustgis_geom::Extent::new(5.0, 5.0, 6.0, 6.0);
        let handle = live.handle.clone().unwrap();
        let steps = ["another view", "another view in map units", "read again", "reset", "opened"];
        for step in steps {
            match step {
                "read again" => live.reread(),
                "reset" => live.reset(),
                "opened" => live.opened(Ok(handle.clone())).unwrap(),
                _ => {}
            }
            let own = (step != "another view").then_some(extent);
            outcome.store(0, Ordering::Relaxed);
            live.start_wanted(super::Wanted { extent: other, own }, true);
            assert!(matches!(live.poll(true), super::Polled::Failed(_)), "{step}");
            page_read(&mut live);
            assert!(live.error.is_none() && !live.has_failed_window(), "retried: {step}");
        }
    }

    /// A failure a copy gives with its refusal of the layer's fields carries the refusal.
    #[test]
    fn a_failure_a_copy_gives_brings_its_schema_refusal() {
        let mut ds = rustgis_data::Dataset::new("p", rustgis_data::GeometryType::Point, Vec::new());
        ds.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0))), Vec::new());
        let dir = Dir::new("refusal");
        let shp = dir.0.join("p.shp");
        rustgis_data::io::write_path(&ds, &shp).unwrap();
        let mut live = super::SourceLayer { path: Some(shp.display().to_string()), ..Default::default() };
        live.open().unwrap();
        let mut copy = live.clone();
        (copy.error, copy.schema_refused) = (Some("fields differ".into()), true);
        live.take_noted(&mut copy, false);
        assert_eq!(live.error.as_deref(), Some("fields differ"));
        assert!(live.schema_refused);
    }

    /// Text read as null or not UTF-8, and other read notes, go back from a copy once.
    #[test]
    fn a_layer_takes_the_text_counts_and_notes_of_its_copy_once() {
        let mut ds = rustgis_data::Dataset::new(
            "t",
            rustgis_data::GeometryType::Point,
            vec![rustgis_data::Field::new("name", rustgis_data::FieldType::Text)],
        );
        ds.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0))), vec![rustgis_data::Value::Text("a".into())]);
        let dir = Dir::new("copy-counts");
        let shp = dir.0.join("t.shp");
        rustgis_data::io::write_path(&ds, &shp).unwrap();
        let mut live = super::SourceLayer { path: Some(shp.display().to_string()), ..Default::default() };
        live.open().unwrap();
        let mut copy = live.clone();
        let window = rustgis_geom::Extent::new(0.0, 0.0, 1.0, 1.0);
        let (mut null, mut other, mut notes) = (0, 0, 0);
        for _ in 0..3 {
            copy.saw_null_text(&window, &[2]);
            copy.saw_not_utf8(&window, &[3]);
            copy.saw_read_notes(&["a note".into()]);
            live.take_noted(&mut copy, true);
            null += usize::from(live.take_null_text().is_some());
            other += usize::from(live.take_not_utf8().is_some());
            notes += live.take_read_notes().len();
        }
        assert_eq!((null, other, notes), (1, 1, 1));
    }

    /// A temporary directory of its own, removed when dropped.
    struct Dir(std::path::PathBuf);

    impl Dir {
        fn new(tag: &str) -> Dir {
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
            let dir = std::env::temp_dir().join(format!("rustgis-{tag}-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Dir(dir)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A layer whose open is still to be taken from its slot takes what a copy that took it noted.
    #[test]
    fn a_layer_still_to_take_a_shared_open_takes_what_its_copy_noted() {
        let mut ds = rustgis_data::Dataset::new("p", rustgis_data::GeometryType::Point, Vec::new());
        ds.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0))), Vec::new());
        let dir = Dir::new("shared-open");
        let shp = dir.0.join("p.shp");
        rustgis_data::io::write_path(&ds, &shp).unwrap();
        let mut opened = super::SourceLayer { path: Some(shp.display().to_string()), ..Default::default() };
        opened.open().unwrap();
        let handle = opened.handle.clone().unwrap();
        let slot = super::OpeningState::new();
        let mut live = super::SourceLayer { opening: Some(slot.clone()), ..Default::default() };
        let mut copy = live.clone();
        *slot.lock().unwrap() = Some(Ok(handle.clone()));
        (copy.opening, copy.handle) = (None, Some(handle));
        copy.saw_read_notes(&["a note".into()]);
        live.take_noted(&mut copy, true);
        assert!(live.is_open() && !live.is_pending());
        assert_eq!(live.take_read_notes().len(), 1);
    }

    /// A failed window read followed by successful whole drawing cannot erase its numbering refusal.
    #[test]
    fn row_number_refusal_survives_a_failed_read_and_recovered_draw() {
        use super::{Pending, Polled, SourceLayer, window};
        use rustgis_data::source::Request;
        use rustgis_data::{Dataset, Geometry, GeometryType};
        use rustgis_geom::Coord;
        use std::sync::{Arc, Mutex};

        let mut ds = Dataset::new("sites", GeometryType::Point, Vec::new());
        for x in [-20.0, 20.0] {
            ds.push(Some(Geometry::Point(Coord::new(x, 0.0))), Vec::new());
        }
        let bytes = Arc::new(rustgis_data::source::fgb::write(&ds).unwrap());
        let handle = rustgis_data::source::open_shared("sites.fgb", bytes.clone(), None).unwrap();
        let all = handle.read(&Request { extent: None, own: None, limit: 2 }).unwrap();
        let first = all.features.first().unwrap().geometry.as_ref().unwrap().extent().padded(0.0, 0.1);
        let second = all.features.last().unwrap().geometry.as_ref().unwrap().extent().padded(0.0, 0.1);
        let mut source = SourceLayer::from_bytes("sites.fgb", bytes, None, handle);
        source.set_query(Some("@row_number = 1"), &[], &Default::default());
        source.start(second, true);
        assert!(matches!(source.poll(true), Polled::Done(..)));
        assert_eq!(source.error_unsaid().as_deref(), Some(window::ROW_ORDER_REFUSAL));

        // Land a worker's I/O failure through the same poll path as a real failed read.
        source.pending = Some(Arc::new(Pending {
            extent: second,
            own: None,
            result: Mutex::new(Some(Err("temporary source failure".into()))),
            still: None,
        }));
        assert!(matches!(source.poll(true), Polled::Failed(_)));
        assert_eq!(source.error_unsaid().as_deref(), Some("temporary source failure"));
        assert!(source.whole_draw_clears_error());
        source.clear_whole_draw_error();
        assert_eq!(source.error_unsaid().as_deref(), Some(window::ROW_ORDER_REFUSAL));
        assert!(!source.whole_draw_clears_error(), "the refusal stays, however often it is drawn");
        source.clear_whole_draw_error();
        assert_eq!(source.error_unsaid(), None, "a repeated draw must not repeat the refusal notice");

        source.start(first, true);
        assert!(matches!(source.poll(true), Polled::Done(..)));
        assert!(source.read_error().is_none(), "a proven window recovers the refusal");
        source.error = Some("ordinary traversal failure".into());
        source.clear_whole_draw_error();
        assert!(source.read_error().is_none(), "ordinary recovered failures still clear");
    }

    #[test]
    fn whole_layer_report_keeps_effective_conversion_notes_and_dimensions() {
        use rustgis_data::{Dataset, GeometryType};
        let mut original = Dataset::new("converted", GeometryType::Point, Vec::new());
        original.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), Vec::new());
        let bytes = std::sync::Arc::new(rustgis_data::source::fgb::write(&original).unwrap());
        let handle = rustgis_data::source::open_shared("converted.fgb", bytes.clone(), None).unwrap();
        let mut source = super::SourceLayer::from_bytes("converted.fgb", bytes, None, handle);
        let mut info = source.info().unwrap().clone();
        info.notes.push("conversion left out 2 source features");
        info.zm_dropped = true;
        source.conversion_info = Some(info);
        let mut layer = crate::Layer::new(1, Dataset::new("layer", GeometryType::Point, Vec::new()));
        layer.source = Some(source);
        let (dataset, report) = layer.load_all_reported().unwrap();
        assert!(dataset.zm_dropped);
        assert_eq!(report.messages.iter().filter(|n| n.contains("conversion left out 2 source features")).count(), 1);
        assert_eq!(dataset.features.len(), 1);
        let (_, counted) = layer.load_all_counted().unwrap();
        assert_eq!(counted.messages.iter().filter(|n| n.contains("conversion left out 2 source features")).count(), 1);
        assert!(!counted.zm_noted, "a flag with no Z/M diagnostic cannot suppress the export warning");
    }

    /// Project-restored disk and embedded date sources schedule their classification, share
    /// the pending open across copies, and expose typed dates only after it lands.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn restored_flatgeobuf_dates_open_off_the_frame_and_share_the_result() {
        use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value};
        let mut ds = Dataset::new("dates", GeometryType::Point, vec![Field::new("issued", FieldType::Date)]);
        ds.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0))), vec![Value::parse("2026-03-05", FieldType::Date)]);
        let bytes = std::sync::Arc::new(rustgis_data::source::fgb::write(&ds).unwrap());
        let path = std::env::temp_dir().join(format!("rustgis-date-open-{}.fgb", std::process::id()));
        std::fs::write(&path, bytes.as_slice()).unwrap();
        for mut source in [
            super::SourceLayer { path: Some(path.display().to_string()), ..Default::default() },
            super::SourceLayer { file_name: Some("dates.fgb".into()), embedded: Some(bytes), ..Default::default() },
        ] {
            source.open().unwrap();
            assert!(!source.is_open() && source.is_pending());
            let mut copy = source.clone();
            source.wait_open(std::time::Duration::from_secs(5)).unwrap();
            copy.wait_open(std::time::Duration::from_secs(5)).unwrap();
            assert!(source.is_open(), "{:?}", source.error);
            assert_eq!(source.info().unwrap().fields[0].ty, FieldType::Date);
            assert!(source.same_opening(&copy));
            // A direct reopen also discards the previous handle while its new scan runs.
            source.open().unwrap();
            assert!(!source.is_open() && source.is_pending());
            source.wait_open(std::time::Duration::from_secs(5)).unwrap();
            assert!(source.is_open(), "{:?}", source.error);
            assert!(!source.same_opening(&copy));
        }
        // Repair and Reload need a finished, probed candidate before changing the layer.
        let old = super::SourceLayer { path: Some("missing.fgb".into()), ..Default::default() };
        let repaired = old.relinked(path.to_str().unwrap(), None).unwrap();
        assert!(repaired.is_open() && !repaired.is_pending());
        assert_eq!(repaired.info().unwrap().fields[0].ty, FieldType::Date);
        std::fs::remove_file(path).unwrap();
    }

    /// Unread dates and rounded date-times are each said once, and saying one doesn't silence the
    /// other, whichever a view read finds first.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn unread_and_rounded_date_notices_are_said_independently() {
        use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value};
        let mut ds = Dataset::new("dates", GeometryType::Point, vec![Field::new("at", FieldType::DateTime)]);
        ds.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0))), vec![Value::Null]);
        let bytes = std::sync::Arc::new(rustgis_data::source::fgb::write(&ds).unwrap());
        for unread_first in [true, false] {
            let mut source =
                super::SourceLayer { file_name: Some("dates.fgb".into()), embedded: Some(bytes.clone()), ..Default::default() };
            source.open().unwrap();
            source.wait_open(std::time::Duration::from_secs(5)).unwrap();
            assert!(source.is_open(), "{:?}", source.error);
            let (first, second): (&[usize], &[usize]) = if unread_first { (&[1], &[]) } else { (&[], &[1]) };
            let window = rustgis_geom::Extent::new(0.0, 0.0, 1.0, 1.0);
            source.saw_unread_dates(&window, first, second);
            let said = source.take_unread_dates();
            assert_eq!((said.0.is_some(), said.1.is_some()), (unread_first, !unread_first));
            // The other kind, found by a later read, is still said; the said kind isn't again.
            source.saw_unread_dates(&window, &[2], &[2]);
            let said = source.take_unread_dates();
            assert_eq!((said.0.is_some(), said.1.is_some()), (!unread_first, unread_first), "unread first: {unread_first}");
            assert_eq!(source.take_unread_dates(), (None, None));
        }
    }

    /// Each unread field kind is said once: saying dates does not silence numbers found later,
    /// while another date read in the same opening stays silent.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn unread_field_kinds_are_said_independently() {
        use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value};
        let fields = vec![Field::new("at", FieldType::DateTime), Field::new("amount", FieldType::Double)];
        let mut ds = Dataset::new("values", GeometryType::Point, fields);
        ds.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0))), vec![Value::Null, Value::Null]);
        let bytes = std::sync::Arc::new(rustgis_data::source::fgb::write(&ds).unwrap());
        let mut source = super::SourceLayer { file_name: Some("values.fgb".into()), embedded: Some(bytes), ..Default::default() };
        source.open().unwrap();
        source.wait_open(std::time::Duration::from_secs(5)).unwrap();
        assert!(source.is_open(), "{:?}", source.error);
        let window = rustgis_geom::Extent::new(0.0, 0.0, 1.0, 1.0);

        source.saw_unread_dates(&window, &[1, 0], &[]);
        let (dates, rounded) = source.take_unread_dates();
        let (date_note, date_lead) = dates.unwrap();
        assert_eq!(date_lead, "some values in its date fields aren't dates and show as empty");
        assert_eq!(date_note.text, "1 value isn't a date and was read as empty, in 'at'");
        assert!(rounded.is_none());

        source.saw_unread_dates(&window, &[0, 2], &[]);
        let (numbers, rounded) = source.take_unread_dates();
        let (number_note, number_lead) = numbers.unwrap();
        assert_eq!(number_lead, "some values in its number fields aren't numbers and show as empty");
        assert_eq!(number_note.text, "2 values aren't numbers and were read as empty, in 'amount'");
        assert!(rounded.is_none());

        source.saw_unread_dates(&window, &[3, 0], &[]);
        assert_eq!(source.take_unread_dates(), (None, None));

        // A count past the fields is said as dates, and once said isn't counted again.
        let mut source =
            super::SourceLayer { file_name: Some("values.fgb".into()), embedded: source.embedded.clone(), ..Default::default() };
        source.open().unwrap();
        source.wait_open(std::time::Duration::from_secs(5)).unwrap();
        source.saw_unread_dates(&window, &[0, 0, 4], &[]);
        let (past, _) = source.take_unread_dates();
        assert_eq!(past.unwrap().1, "some values in its date fields aren't dates and show as empty");
        source.saw_unread_dates(&window, &[0, 0, 4], &[]);
        assert_eq!(source.take_unread_dates(), (None, None));
    }

    /// A layer brought back by undo keeps the unread and rounded kinds its live opening said since.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_restored_layer_keeps_the_kinds_said() {
        use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value};
        let fields = vec![Field::new("at", FieldType::DateTime), Field::new("amount", FieldType::Double)];
        let mut ds = Dataset::new("values", GeometryType::Point, fields);
        ds.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0))), vec![Value::Null, Value::Null]);
        let bytes = std::sync::Arc::new(rustgis_data::source::fgb::write(&ds).unwrap());
        let mut live = super::SourceLayer { file_name: Some("values.fgb".into()), embedded: Some(bytes), ..Default::default() };
        live.open().unwrap();
        live.wait_open(std::time::Duration::from_secs(5)).unwrap();
        let window = rustgis_geom::Extent::new(0.0, 0.0, 1.0, 1.0);
        // The snapshot has both dates and numbers waiting. The live layer re-reads the same
        // window with only numbers before saying them, so dates remain unsaid for this opening.
        live.saw_unread_dates(&window, &[1, 2], &[1, 2]);
        let snapshot = live.clone();
        live.saw_unread_dates(&window, &[0, 2], &[0, 2]);
        let (numbers, rounded) = live.take_unread_dates();
        assert_eq!(numbers.unwrap().1, "some values in its number fields aren't numbers and show as empty");
        assert_eq!(rounded.unwrap().text, ROUNDED_NUMBERS);

        let mut restored = snapshot.clone();
        restored.keep_read_notes(&live);
        let (dates, rounded) = restored.take_unread_dates();
        let (date_note, date_lead) = dates.unwrap();
        assert_eq!(date_lead, "some values in its date fields aren't dates and show as empty");
        assert_eq!(date_note.text, "1 value isn't a date and was read as empty, in 'at'");
        assert_eq!(rounded.unwrap().text, ROUNDED_DATE_TIME);
        restored.saw_unread_dates(&window, &[0, 2], &[0, 2]);
        assert_eq!(restored.take_unread_dates(), (None, None), "numbers were said by the live layer");
    }

    /// A window read again replaces its counts; another window adds to them; a clean re-read
    /// clears its own; past the windows kept apart, counts add up and nothing panics.
    #[test]
    fn a_window_read_again_replaces_its_counts() {
        use super::{Tally, WINDOWS_COUNTED};
        use rustgis_geom::Extent;
        let (a, b) = (Extent::new(0.0, 0.0, 1.0, 1.0), Extent::new(2.0, 0.0, 3.0, 1.0));
        let mut tally = Tally::default();
        assert_eq!(tally.total(), None);
        tally.saw(&a, &[0, 3]);
        tally.saw(&a, &[0, 3]);
        assert_eq!(tally.total(), Some(vec![0, 3]));
        tally.saw(&b, &[1]);
        assert_eq!(tally.total(), Some(vec![1, 3]));
        tally.saw(&a, &[]);
        assert_eq!(tally.total(), Some(vec![1]));
        tally.saw(&b, &[0]);
        assert_eq!(tally.total(), None);
        // Two windows in map units read by the same longitude/latitude extent (where the map can't
        // take their boxes back) are told apart by their boxes: the second's clean read leaves the
        // first's counts.
        let mut apart = Tally::default();
        let own = Some(Extent::new(0.0, 0.0, 1.0, 1.0));
        let first = super::Window {
            extent: a,
            complete: true,
            whole: true,
            matched: 1,
            kept: 1,
            filtered: false,
            narrowed: None,
            own,
            failed: false,
        };
        let second = super::Window { own: Some(Extent::new(5.0, 5.0, 6.0, 6.0)), ..first };
        apart.saw(&first, &[1]);
        apart.saw(&second, &[0]);
        assert_eq!(apart.total(), Some(vec![1]));
        apart.saw(&first, &[0]);
        assert_eq!(apart.total(), None);
        let nan = Extent::new(f64::NAN, 0.0, 1.0, 1.0);
        for _ in 0..2 * WINDOWS_COUNTED {
            tally.saw(&nan, &[1]);
        }
        assert_eq!(tally.total(), Some(vec![2 * WINDOWS_COUNTED]));
        assert!(tally.windows.len() <= WINDOWS_COUNTED);
        // The same through the layer: a text kind said once, a re-read of its window not counted again.
        let mut source = super::SourceLayer::default();
        source.saw_not_utf8(&a, &[1]);
        source.saw_not_utf8(&a, &[1]);
        source.saw_null_text(&a, &[2]);
        source.saw_null_text(&a, &[2]);
        assert_eq!(std::mem::take(&mut source.not_utf8).total(), Some(vec![1]));
        assert_eq!(std::mem::take(&mut source.null_text).total(), Some(vec![2]));
        source.saw_unread_dates(&a, &[1], &[1]);
        source.saw_unread_dates(&a, &[1], &[1]);
        assert_eq!(std::mem::take(&mut source.unread_dates).total(), Some(vec![1]));
        assert_eq!(std::mem::take(&mut source.rounded_dates).total(), Some(vec![1]));
    }

    /// What a copy said of its reads is taken over by the layer it was made of, waiting or not yet
    /// read, and not by one opened afresh since.
    #[test]
    fn a_layer_takes_over_the_read_notes_its_copy_said() {
        let mut live = super::SourceLayer { path: Some("a.shp".into()), ..Default::default() };
        let mut copy = live.clone();
        copy.forget_read_notes();
        copy.saw_read_notes(&["2 shape(s) left out".into(), "a date was rounded".into()]);
        assert!(copy.take_read_notes().len() == 2 && copy.has_read_notes() && !live.has_read_notes());
        live.saw_read_notes(&["3 shape(s) left out".into()]);
        let mut other = super::SourceLayer { path: Some("b.shp".into()), ..live.clone() };
        live.read_notes_said_by(&copy);
        live.saw_read_notes(&["2 shape(s) left out".into(), "a date was rounded".into(), "a name was cut".into()]);
        assert_eq!(live.take_read_notes().iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), ["a name was cut"]);
        other.read_notes_said_by(&copy);
        assert_eq!(other.take_read_notes().len(), 1);
        // What a copy said of the shared open, and gave back, the layer says.
        let said = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let opened = || super::SourceLayer {
            opening_notes: std::iter::once(rustgis_data::loss::Note::plain("1 ring closed")).collect(),
            opening_notes_said: Some(said.clone()),
            ..Default::default()
        };
        let (mut live, mut copy) = (opened(), opened());
        assert_eq!(copy.take_read_notes().len(), 1);
        assert!(live.take_read_notes().is_empty(), "said twice");
        copy.unsay_opening();
        assert_eq!(live.take_read_notes().len(), 1);
        // What the layer said itself, a copy made of it since doesn't give back.
        let mut copy = live.clone();
        copy.forget_read_notes();
        copy.unsay_opening();
        assert!(opened().take_read_notes().is_empty());
    }

    /// A view read's notes are said once for each kind, whatever count a later read of another
    /// sample gives; a new kind is still said; too many kinds end in one note saying so; a source
    /// opened anew says them again.
    #[test]
    fn view_read_notes_are_said_once_for_each_kind() {
        let mut source = super::SourceLayer::default();
        let note = |n: usize| {
            rustgis_data::loss::Note::plain(format!("{n} of the shapes read (a sample of the layer, which may hold more) have a NaN"))
        };
        source.saw_read_notes(&[note(3), "".into(), " ".into()]);
        source.saw_read_notes(&[note(5)]);
        assert_eq!(source.take_read_notes(), [note(3)]);
        source.saw_read_notes(&[note(12), "7 values cut".into()]);
        assert_eq!(source.take_read_notes(), ["7 values cut"]);
        assert!(source.take_read_notes().is_empty());
        // A source with endless kinds of note says the first ones, then one note that there are more.
        let many: Vec<rustgis_data::loss::Note> = (0..2 * super::READ_NOTE_KINDS)
            .map(|k| format!("kind {}: 1", char::from(b'a' + (k % 26) as u8).to_string().repeat(k / 26 + 1)).into())
            .collect();
        source.saw_read_notes(&many);
        source.saw_read_notes(&many);
        let said = source.take_read_notes();
        assert_eq!(said.len(), super::READ_NOTE_KINDS - 1, "{said:?}");
        assert!(said.last().is_some_and(|n| n.contains("Load All Features lists them all")), "{said:?}");
        source.forget_read_notes();
        source.saw_read_notes(&[note(4), "7 values cut".into()]);
        // An export said the first kind, of another view: only the other is still to say.
        source.read_notes_said(&[note(6)]);
        assert_eq!(source.take_read_notes(), ["7 values cut"]);
    }

    /// A note that reports a loss isn't folded into a plain one that reads the same: its code
    /// is said too, once.
    #[test]
    fn a_coded_read_note_is_its_own_kind() {
        use rustgis_data::loss::{LossCode, Note};
        let mut source = super::SourceLayer::default();
        let plain = Note::plain("2 rings left out");
        let coded = Note::loss(LossCode::DroppedRing, "3 rings left out");
        source.saw_read_notes(&[plain.clone(), coded.clone(), coded.clone()]);
        assert_eq!(source.take_read_notes(), [plain, coded]);
    }

    /// Only counts make two notes one kind: notes differing in another number stay apart.
    #[test]
    fn a_read_note_kind_folds_counts_only() {
        let mut source = super::SourceLayer::default();
        let epsg = |code: u32| format!("rows in EPSG {code} are read as longitude/latitude");
        let column = |at: u32| format!("values cut in column {at}");
        let notes = [
            "3 of the shapes read have a NaN".to_string(),
            "5 of the shapes read have a NaN".into(),
            "roads: so far, 2 values cut (4 fields)".into(),
            "roads: so far, 7 values cut (1 fields)".into(),
            epsg(4326),
            epsg(3857),
            column(2),
            column(3),
            "EPSG:4326: 3 shape(s) left out".into(),
            "EPSG:3857: 3 shape(s) left out".into(),
        ];
        let notes = notes.map(rustgis_data::loss::Note::plain);
        source.saw_read_notes(&notes);
        let said = source.take_read_notes();
        let expected = [&notes[0], &notes[2], &notes[4], &notes[5], &notes[6], &notes[7], &notes[8], &notes[9]];
        assert_eq!(said.iter().collect::<Vec<_>>(), expected);
        assert_eq!(super::note_kind("12 of 40 read; 3 left"), "# of 40 read; # left");

        use rustgis_data::loss::{LossCode, Note};
        let single = Note::loss(LossCode::DroppedFeature, "1 feature had unreadable geometry");
        let multiple = Note::loss(LossCode::DroppedFeature, "2 features had unreadable geometry");
        let older_single = Note::loss(LossCode::DroppedFeature, "1 features had unreadable geometry");
        let mut source = super::SourceLayer::default();
        source.saw_read_notes(&[single.clone(), multiple, older_single]);
        assert_eq!(source.take_read_notes(), [single], "count and singular/plural grammar stay one note kind");
    }

    /// A layer brought back by undo keeps what its live opening said; another opening keeps its own.
    #[test]
    fn a_restored_layer_keeps_the_live_openings_read_notes() {
        let mut live = super::SourceLayer::default();
        live.saw_read_notes(&["2 shape(s) left out".into()]);
        let mut snapshot = live.clone();
        snapshot.hold_read_notes();
        assert!(snapshot.take_read_notes().is_empty(), "the snapshot leaves the unsaid note to the live layer");
        assert_eq!(live.take_read_notes(), ["2 shape(s) left out"]);
        let mut restored = live.clone();
        restored.forget_read_notes();
        restored.keep_read_notes(&live);
        restored.saw_read_notes(&["4 shape(s) left out".into()]);
        assert!(restored.take_read_notes().is_empty(), "said by the live layer");
        let other = super::SourceLayer { path: Some("other.shp".into()), ..Default::default() };
        let mut kept = other.clone();
        kept.keep_read_notes(&live);
        kept.saw_read_notes(&["4 shape(s) left out".into()]);
        assert_eq!(kept.take_read_notes(), ["4 shape(s) left out"], "another opening");
    }

    /// A paused schema worker reports real progress; Cancel wins for every source copy and
    /// prevents publishing its handle. Channels keep the cancellation boundary deterministic.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn local_schema_open_progress_and_cancel_are_shared() {
        let (started, ready) = std::sync::mpsc::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let mut source = super::SourceLayer::default();
        source
            .open_local(move || {
                rustgis_data::progress::begin(2);
                rustgis_data::progress::step(1)?;
                started.send(()).map_err(|_| rustgis_data::DataError::Cancelled)?;
                wait.recv().map_err(|_| rustgis_data::DataError::Cancelled)?;
                rustgis_data::progress::step(1)?;
                Err(rustgis_data::DataError::Format("cancel must stop before this result".into()))
            })
            .unwrap();
        ready.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        let mut copy = source.clone();
        assert_eq!(source.opening_progress(), Some((1, 2, false)));
        copy.cancel_opening();
        release.send(()).unwrap();
        assert!(source.wait_open(std::time::Duration::from_secs(5)).is_err());
        assert!(copy.wait_open(std::time::Duration::from_secs(5)).is_err());
        for source in [&source, &copy] {
            assert!(!source.is_open() && !source.is_pending());
            assert!(source.error.as_deref().unwrap().contains("cancelled"));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn timed_out_in_place_open_records_failure_and_detaches() {
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let mut source = super::SourceLayer::default();
        source
            .open_local(move || {
                wait.recv().map_err(|_| rustgis_data::DataError::Cancelled)?;
                Err(rustgis_data::DataError::Format("late open result".into()))
            })
            .unwrap();
        let error = source.wait_open_in_place(std::time::Duration::ZERO).unwrap_err();
        assert_eq!(error, "opening the layer timed out");
        assert_eq!(source.error.as_deref(), Some(error.as_str()));
        assert!(!source.is_open());
        assert!(!source.is_pending());
        drop(release);
    }

    #[test]
    fn conversion_fallback_is_runtime_only_and_taken_once() {
        let note = "re-reading original failed (missing); showing the saved conversion";
        let mut source = super::SourceLayer { conversion_fallback: Some(note.into()), ..Default::default() };
        let saved = serde_json::to_value(&source).unwrap();
        assert!(saved.get("conversion_fallback").is_none());
        let mut restored: super::SourceLayer = serde_json::from_value(saved).unwrap();
        assert!(restored.take_conversion_fallback().is_none());
        assert_eq!(source.take_conversion_fallback().as_deref(), Some(note));
        assert!(source.take_conversion_fallback().is_none());
    }

    #[test]
    fn opening_conversion_notes_are_runtime_only_and_taken_once() {
        let note = "GDAL: 2 features of another geometry type were left out";
        let mut source = super::SourceLayer { conversion_notes_unsaid: [note].into_iter().collect(), ..Default::default() };
        let saved = serde_json::to_value(&source).unwrap();
        assert!(saved.get("conversion_notes_unsaid").is_none());
        let mut restored: super::SourceLayer = serde_json::from_value(saved).unwrap();
        assert!(restored.take_conversion_notes().is_empty());
        assert_eq!(source.take_conversion_notes(), vec![note]);
        assert!(source.take_conversion_notes().is_empty());
    }

    /// A layer waiting for a conversion made again off the frame, which gives it `note`, and the
    /// open that makes it (as [`super::SourceLayer::reconvert_off_frame`] does, without DuckDB).
    #[cfg(not(target_arch = "wasm32"))]
    fn reconversion_of(note: &'static str) -> (super::SourceLayer, super::LocalOpen) {
        use std::sync::{Arc, atomic::AtomicU8};
        let info = rustgis_data::source::SourceInfo {
            name: "Survey".into(),
            format: "test",
            geometry_type: rustgis_data::GeometryType::Point,
            fields: Vec::new(),
            extent: rustgis_geom::Extent::new(0.0, 0.0, 1.0, 1.0),
            count: Some(1),
            crs: "EPSG:4326".into(),
            indexed: false,
            notes: [note].into_iter().collect(),
            zm_dropped: false,
            crs_block: None,
        };
        let handle: Arc<dyn rustgis_data::source::FeatureSource> =
            Arc::new(ReadFailure { info: info.clone(), outcome: Arc::new(AtomicU8::new(0)) });
        let made = super::SourceLayer {
            path: Some("/fresh/survey.parquet".into()),
            handle: Some(handle.clone()),
            conversion_info: Some(info),
            ..Default::default()
        };
        let reconverted = super::Reconverted::default();
        let landing = reconverted.clone();
        let mut live = super::SourceLayer { path: Some("/gone/survey.parquet".into()), ..Default::default() };
        let open = live.begin_local_with(
            Box::new(move || {
                landing.lock().unwrap().made = Some(Ok(made));
                Ok(handle)
            }),
            Some(reconverted),
        );
        (live, open)
    }

    /// A copy of the layer drawn elsewhere (a layout page, an export) may open a conversion made
    /// again off the frame before the layer does, and be let go without giving it back: the layer
    /// still says what the conversion lost when it lands, once (#4605).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_reconversion_a_copy_opens_first_leaves_its_notes_to_the_layer() {
        let note = "DuckDB: 1 rows without a geometry were left out";
        let (mut live, open) = reconversion_of(note);
        let mut copy = live.clone();
        open.run();
        copy.open().unwrap();
        assert_eq!(copy.path.as_deref(), Some("/fresh/survey.parquet"));
        drop(copy);
        live.open().unwrap();
        assert_eq!(live.path.as_deref(), Some("/fresh/survey.parquet"));
        assert_eq!(live.take_conversion_notes(), vec![note]);
        assert!(live.take_conversion_notes().is_empty());
    }

    /// A conversion made again off the frame ([`super::SourceLayer::reconvert_off_frame`]) lands
    /// on every copy of its layer with its path and reader, and its notes are said by the first
    /// copy to say them only: a copy said later (an Undo step, a map duplicated while it ran)
    /// doesn't say them again (#4605).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_reconversion_says_its_notes_once_for_every_copy_of_the_layer() {
        let note = "DuckDB: 1 rows without a geometry were left out";
        let (mut live, open) = reconversion_of(note);
        let mut copy = live.clone();
        assert!(!live.reconversion_landed());
        open.run();
        assert!(live.reconversion_landed() && copy.reconversion_landed());
        for (source, notes) in [(&mut live, vec![note]), (&mut copy, Vec::new())] {
            source.open().unwrap();
            assert_eq!(source.path.as_deref(), Some("/fresh/survey.parquet"));
            assert!(source.is_open() && !source.is_pending() && !source.reconversion_landed());
            assert_eq!(source.info().map(|info| info.count), Some(Some(1)));
            assert_eq!(source.take_conversion_notes(), notes);
        }
    }

    /// A conversion made again off the frame that is cancelled lands as cancelled, whatever the
    /// conversion had come to; one that failed and wasn't cancelled lands its own failure (#4605).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_cancelled_reconversion_lands_as_cancelled_and_a_failed_one_as_its_failure() {
        let failure = "survey.duckdb: no such database";
        for (cancel, expected) in [(true, "opening the layer was cancelled"), (false, failure)] {
            let reconverted = super::Reconverted::default();
            let landing = reconverted.clone();
            let mut source = super::SourceLayer::default();
            let open = source.begin_local_with(
                Box::new(move || {
                    landing.lock().unwrap().made = Some(Err(failure.into()));
                    Err(rustgis_data::DataError::Format(failure.into()))
                }),
                Some(reconverted),
            );
            open.run();
            if cancel {
                source.cancel_opening();
            }
            assert_eq!(source.open().unwrap_err(), expected);
            assert_eq!(source.error.as_deref(), Some(expected));
        }
    }

    /// A conversion made again off the frame that failed while the saved one is still there shows
    /// that one with its note, as one made in place does. The note is said by the first copy of the
    /// layer to say it only, and a copy let go unsaid (a layout page's) leaves it to the layer (#5113).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_failed_reconversion_shows_the_saved_conversion_and_says_so_once() {
        let mut ds = rustgis_data::Dataset::new("survey", rustgis_data::GeometryType::Point, Vec::new());
        ds.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(8.0, 48.0))), Vec::new());
        let dir = Dir::new("5113-saved-conversion");
        let saved = dir.0.join("survey.fgb");
        rustgis_data::io::write_path(&ds, &saved).unwrap();
        let (mut live, open, note) = failed_reconversion_over(&saved);
        let (mut page, mut later) = (live.clone(), live.clone());
        open.run();
        page.wait_open(std::time::Duration::from_secs(60)).unwrap();
        drop(page);
        for (source, said) in [(&mut live, Some(note.as_str())), (&mut later, None)] {
            source.wait_open(std::time::Duration::from_secs(60)).unwrap();
            assert!(source.is_open() && source.error.is_none(), "{:?}", source.error);
            assert_eq!(source.path.as_deref(), saved.to_str());
            assert_eq!(source.take_conversion_fallback().as_deref(), said);
        }
    }

    /// A GDAL layer showing `saved` waiting for its conversion made again off the frame, which
    /// fails as its original is gone; the open that makes it; and the note the layer shows `saved`
    /// with ([`super::SourceLayer::reconvert_off_frame`], without GDAL).
    #[cfg(not(target_arch = "wasm32"))]
    fn failed_reconversion_over(saved: &std::path::Path) -> (super::SourceLayer, super::LocalOpen, String) {
        let original = saved.with_file_name("removed.gpkg").display().to_string();
        let failure = format!("{original}: no such file");
        let reconverted = super::Reconverted::default();
        let landing = reconverted.clone();
        let mut live = super::SourceLayer {
            path: Some(saved.display().to_string()),
            gdal: Some(super::GdalOrigin { path: original.clone(), layer: "survey".into(), family: None, crs: None }),
            ..Default::default()
        };
        let failed = failure.clone();
        let open = live.begin_local_with(
            Box::new(move || {
                landing.lock().unwrap().made = Some(Err(failed.clone()));
                Err(rustgis_data::DataError::Format(failed))
            }),
            Some(reconverted),
        );
        (live, open, format!("re-reading {original} failed ({failure}); showing the saved conversion"))
    }

    /// The saved conversion a failed conversion made again falls back to is said only once it
    /// has opened: not while its date scan runs, and not at all when that scan is cancelled or
    /// the saved file can't be read (#5113).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_saved_conversion_is_said_only_once_it_has_opened() {
        use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value};
        let dir = Dir::new("5113-saved-not-opened");
        // A date field: the saved FlatGeobuf opens with a scan off the frame.
        let mut ds = Dataset::new("survey", GeometryType::Point, vec![Field::new("issued", FieldType::Date)]);
        ds.push(
            Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(8.0, 48.0))),
            vec![Value::parse("2026-03-05", FieldType::Date)],
        );
        let dated = dir.0.join("dated.fgb");
        std::fs::write(&dated, rustgis_data::source::fgb::write(&ds).unwrap()).unwrap();
        let broken = dir.0.join("broken.fgb");
        std::fs::write(&broken, b"not a FlatGeobuf").unwrap();
        for (saved, cancel, opens) in [(&dated, true, false), (&broken, false, false), (&dated, false, true)] {
            let (mut live, open, note) = failed_reconversion_over(saved);
            open.run();
            let _ = live.open();
            if saved == &dated {
                assert!(live.is_pending());
                assert_eq!(live.take_conversion_fallback(), None, "said before the saved conversion opened");
            }
            if cancel {
                live.cancel_opening();
            }
            let opened = live.wait_open(std::time::Duration::from_secs(60));
            assert_eq!(opened.is_ok(), opens, "{opened:?}");
            assert_eq!(live.take_conversion_fallback(), opens.then_some(note));
            assert_eq!(live.take_conversion_fallback(), None);
        }
    }

    /// A GDAL layer whose conversion is there but not kept (outside GDAL's cache) is made again
    /// off the frame by a window, from its original, recorded as an input where it is scheduled (#5113).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_gdal_conversion_not_kept_is_made_again_off_the_frame() {
        let dir = Dir::new("5113-gdal-not-kept");
        let saved = dir.0.join("survey.fgb");
        std::fs::write(&saved, b"not read here").unwrap();
        let original = dir.0.join("survey.gpkg");
        std::fs::write(&original, b"only its metadata is read here").unwrap();
        let mut source = super::SourceLayer {
            path: Some(saved.display().to_string()),
            gdal: Some(super::GdalOrigin { path: original.display().to_string(), layer: "survey".into(), family: None, crs: None }),
            ..Default::default()
        };
        assert!(source.reconverts_at_open());
        let capture = rustgis_data::provenance::Capture::start();
        source.reconvert_off_frame().unwrap();
        let inputs: Vec<String> = capture.inputs().into_iter().map(|input| input.path).collect();
        drop(capture);
        assert!(source.is_pending() && source.reconverting());
        source.cancel_opening();
        assert!(inputs.iter().any(|path| path.ends_with("survey.gpkg")), "{inputs:?}");
    }

    /// Making a DuckDB table's conversion again off the frame records its database and write-ahead
    /// log as inputs of the command that opened the layer, as converting it in place does: the
    /// thread that converts has no capture of its own (#4605).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_reconversion_records_its_database_as_an_input_where_it_is_scheduled() {
        let dir = std::env::temp_dir().join(format!("rustgis-4605-inputs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let database = dir.join("survey.duckdb");
        std::fs::write(&database, b"only its metadata is read here").unwrap();
        std::fs::write(dir.join("survey.duckdb.wal"), b"").unwrap();
        let mut source = super::SourceLayer {
            path: Some(dir.join("gone.parquet").display().to_string()),
            duckdb: Some(super::DuckdbOrigin {
                sql: None,
                database: Some(database.display().to_string()),
                table: Some("survey".into()),
                crs: None,
                family: rustgis_data::source::Family::Points,
            }),
            ..Default::default()
        };
        assert!(source.reconverts_at_open());
        let capture = rustgis_data::provenance::Capture::start();
        source.reconvert_off_frame().unwrap();
        let inputs: Vec<String> = capture.inputs().into_iter().map(|input| input.path).collect();
        drop(capture);
        source.cancel_opening();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(source.is_pending());
        assert!(inputs.iter().any(|path| path.ends_with("survey.duckdb")), "{inputs:?}");
        assert!(inputs.iter().any(|path| path.ends_with("survey.duckdb.wal")), "{inputs:?}");
    }

    /// A later frame's whole-file fallback owns the opening's carrier through send and landing.
    #[test]
    fn permission_policy_opening_fallback_retains_owner_outside_ambient_context() {
        use rustgis_data::source::remote;
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        };
        for (owned, revoke) in [(true, false), (true, true), (false, false)] {
            let live = Arc::new(AtomicBool::new(true));
            let check = live.clone();
            let still = owned.then(|| Arc::new(move || check.load(Ordering::SeqCst)) as remote::Still);
            let held = Arc::new(Mutex::new(None));
            let hold = held.clone();
            let sends = Arc::new(AtomicUsize::new(0));
            let count = sends.clone();
            let ranges = Arc::new(AtomicUsize::new(0));
            let range_count = ranges.clone();
            let url = format!("https://opening-fallback.invalid/{owned}-{revoke}.fgb");
            remote::forget_file(&url);
            remote::set_fetcher(move |_, want, done| match want {
                remote::Want::Whole => {
                    let context = remote::current_still();
                    assert_eq!(context.is_some(), owned, "the actual later-frame fallback must re-enter its saved carrier");
                    *hold.lock().unwrap() = Some((context, done));
                }
                _ => {
                    range_count.fetch_add(1, Ordering::SeqCst);
                    done(Err(remote::Failed::NoRanges));
                }
            });
            let mut source = super::SourceLayer { path: Some(url.clone()), ..Default::default() };
            remote::with_optional_still(still, || source.open()).unwrap();
            assert_eq!(ranges.load(Ordering::SeqCst), 1, "actual opening tried a range");
            assert!(source.opening.is_some());
            assert!(remote::current_still().is_none());
            // The next frame starts outside the original synchronous scope.
            source.open().unwrap();
            let (context, done) = held.lock().unwrap().take().unwrap();
            live.store(!revoke, Ordering::SeqCst);
            let mut ds = rustgis_data::Dataset::new("fallback", rustgis_data::GeometryType::Point, vec![]);
            ds.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(0., 0.))), vec![]);
            let result = remote::check_still(&context).map_err(remote::Failed::Other).map(|()| {
                count.fetch_add(1, Ordering::SeqCst);
                rustgis_data::source::fgb::write(&ds).unwrap()
            });
            done(result);
            assert_eq!(source.open().is_err(), revoke);
            assert_eq!(source.is_open(), !revoke, "a revoked landing must never install the source");
            assert_eq!(sends.load(Ordering::SeqCst), usize::from(!revoke));
            assert!(remote::current_still().is_none());
            remote::forget_file(&url);
        }
    }

    /// Reopening this same layer must invalidate populated decisions even without `reset`.
    #[test]
    fn reopening_a_populated_thinning_cache_uses_the_new_handle() {
        let mut ds = rustgis_data::Dataset::new("source", rustgis_data::GeometryType::Point, vec![]);
        ds.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0))), vec![]);
        let bytes = std::sync::Arc::new(rustgis_data::source::fgb::write(&ds).unwrap());
        let handle = rustgis_data::source::open_shared("source.fgb", bytes.clone(), None).unwrap();
        let mut source = super::SourceLayer::from_bytes("source.fgb", bytes, None, handle);
        assert!(!source.cached_thinning("mercator", 0, || Ok(false)).unwrap());
        let old_handle = source.handle.clone().unwrap();
        source.open().unwrap();
        assert!(!std::sync::Arc::ptr_eq(&old_handle, source.handle.as_ref().unwrap()));
        assert!(source.cached_thinning("mercator", 0, || Ok(true)).unwrap());
        assert!(source.cached_thinning("mercator", 0, || panic!("new handle's decision must be cached")).unwrap());
    }

    #[test]
    fn postgis_edits_keep_their_row_versions() {
        let edit = super::PostgisEdit {
            origin: super::PostgisOrigin { database: "postgres:host=h dbname=g".into(), table: "roads".into(), family: None, crs: None },
            key: "gid".into(),
            srid: 3857,
            writable: true,
            condition: Some("lanes > 2".into()),
            limit: 100,
            versions: [(1, 700), (2, 701), (u64::MAX, 9)]
                .into_iter()
                .map(|(k, version)| (k, super::RowVersion { version, hash: k ^ 5 }))
                .collect(),
        };
        let text = serde_json::to_string(&edit).unwrap_or_default();
        assert!(text.contains("\"versions\":[[1,700,4],[2,701,7],"), "{text}");
        let back: super::PostgisEdit = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(back, edit);
        assert_eq!((back.versions.get(2).map(|r| r.version), back.versions.get(3), back.versions.len()), (Some(701), None, 3));
        // A copy (an undo snapshot) shares the versions.
        let copy = edit.clone();
        assert!(std::sync::Arc::ptr_eq(&copy.versions.0, &edit.versions.0));
    }

    #[test]
    fn a_save_updates_the_list_of_rows_loaded_in_part() {
        let now = [2, 3, 4].map(|key| (key, super::RowVersion { version: 1, hash: 0 })).into_iter().collect();
        // Row 1 is deleted, row 2 isn't read back, row 3 is whole and row 4 isn't.
        let saved = rustgis_data::source::edits::Saved { not_whole: vec![(3, false), (4, true)], ..Default::default() };
        let before = std::sync::Arc::new([1, 2, 3].into());
        let after = |before| super::not_whole_after(before, &now, &saved);
        assert_eq!(after(Some(&before)), Some(std::sync::Arc::new([2, 4].into())));
        assert_eq!(after(None), None);
    }

    /// The hash is FNV-1a over the row's JSON, the same as the projects saved with it hold.
    #[test]
    fn row_hashes_are_fnv_over_the_rows_json() {
        use rustgis_data::{Coord, Feature, Geometry, Value};
        let f = Feature::new(
            3,
            Some(Geometry::Point(Coord { x: 1.5, y: -2.0 })),
            vec![Value::Text("Main St".into()), Value::Int(4), Value::Null],
        );
        let bytes = serde_json::to_vec(&(&f.geometry, &f.attrs)).unwrap();
        let fnv = bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3));
        assert_eq!(super::row_hash(f.as_row()), fnv);
        // And the value itself: a change in how rows are written would show every saved row edited.
        assert_eq!(super::row_hash(f.as_row()), 8_547_063_913_914_077_080);
    }

    /// An edit of a row's heights or measures alone is an edit of the row (#726): each height,
    /// a height taken for a measure, a height of 0 and a missing one all tell rows apart.
    #[test]
    fn heights_and_measures_are_part_of_a_rows_hash() {
        use rustgis_data::{Coord, Dataset, Geometry, GeometryType, Shape, Zm, ZmDrops};
        let hash = |zm: Option<Zm>| {
            let mut ds = Dataset::new("pts", GeometryType::Point, vec![]);
            let g = Geometry::Point(Coord::new(1.0, 2.0));
            ds.push(Some(g.clone()), vec![]);
            if let Some(zm) = zm {
                ds.features.set_shape(0, Some(Shape::with_zm(g, zm).unwrap()), &mut ZmDrops::default());
            }
            super::row_hash(ds.features.row(0).unwrap())
        };
        let z = |v: f64| Zm::new(Some(vec![v]), None).unwrap();
        let hashes = [
            hash(None),
            hash(Some(z(0.0))),
            hash(Some(z(5.0))),
            hash(Some(z(f64::NAN))),
            hash(Some(Zm::new(None, Some(vec![5.0])).unwrap())),
            hash(Some(Zm::new(Some(vec![5.0]), Some(vec![5.0])).unwrap())),
        ];
        assert_eq!(hashes.iter().collect::<std::collections::HashSet<_>>().len(), hashes.len(), "{hashes:?}");
        assert_eq!(hash(Some(z(5.0))), hashes[2]);
    }

    /// Clearing a non-finite source cell is a write-back update even though output JSON uses Null.
    #[test]
    fn clearing_nonfinite_source_values_is_a_row_update() {
        use rustgis_data::{Feature, Value};
        for number in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let loaded = Feature::new(1, None, vec![Value::Float(number)]);
            let versions: super::Versions =
                [(1, super::RowVersion { version: 7, hash: super::row_hash(loaded.as_row()) })].into_iter().collect();
            assert!(versions.changes([loaded.as_row()]).is_empty());
            let cleared = Feature::new(1, None, vec![Value::Null]);
            let changes = versions.changes([cleared.as_row()]);
            assert_eq!(changes.updates.iter().map(|(feature, version)| (feature.id, *version)).collect::<Vec<_>>(), [(1, 7)]);
            assert_eq!(changes.updates[0].0.attrs, [Value::Null]);
        }
    }

    #[test]
    fn changes_are_what_differs_from_the_rows_as_read() {
        use rustgis_data::{Coord, Feature, Geometry, Value};
        let row =
            |id: u64, name: &str| Feature::new(id, Some(Geometry::Point(Coord { x: id as f64, y: 1.0 })), vec![Value::Text(name.into())]);
        let loaded = [row(1, "a"), row(2, "b"), row(3, "c")];
        let edit = super::PostgisEdit {
            origin: super::PostgisOrigin { database: "postgres:dbname=g".into(), table: "t".into(), family: None, crs: None },
            key: "id".into(),
            srid: 4326,
            writable: true,
            condition: None,
            limit: 0,
            versions: loaded
                .iter()
                .map(|f| (f.id, super::RowVersion { version: f.id as i64 * 10, hash: super::row_hash(f.as_row()) }))
                .collect(),
        };
        assert!(edit.versions.changes(loaded.iter().map(Feature::as_row)).is_empty());
        // Row 1 as it was, row 2 renamed, row 3 deleted, a new feature and a copy of row 1.
        let now = [row(1, "a"), row(2, "bee"), row(9, "new"), row(1, "copy")];
        let c = edit.versions.changes(now.iter().map(Feature::as_row));
        assert_eq!(c.updates.iter().map(|(f, v)| (f.id, *v)).collect::<Vec<_>>(), vec![(2, 20)]);
        assert_eq!(c.deletes, vec![(3, 30)]);
        assert_eq!(c.inserts.iter().map(|f| f.id).collect::<Vec<_>>(), vec![9, 1]);
        assert_eq!(c.insert_rows, vec![2, 3]);
        // The hash is the same however often it is taken.
        assert_eq!(super::row_hash(now[1].as_row()), super::row_hash(row(2, "bee").as_row()));
    }

    /// A deferred open whose source was let go before it ran doesn't start: its Cancel says so.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_deferred_open_whose_source_was_let_go_never_starts() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let ran = std::sync::Arc::new(AtomicBool::new(false));
        let mut src = super::SourceLayer::default();
        let work = {
            let ran = ran.clone();
            Box::new(move || {
                ran.store(true, Ordering::Relaxed);
                Err(rustgis_data::DataError::Format("opened".into()))
            })
        };
        let open = src.begin_local(work);
        drop(src);
        assert!(!open.run());
        assert!(!ran.load(Ordering::Relaxed));
    }

    /// A deferred local point-cloud open carries the caller's open guard onto its worker thread
    /// (refusing `.vpc` tiles in protected folders) and records the cloud file in the opening
    /// command's provenance capture.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn deferred_point_cloud_worker_keeps_open_guard_and_records_provenance() {
        let dir = Dir::new("5471-vpc-guard");
        let protected = dir.0.join("protected");
        std::fs::create_dir_all(&protected).unwrap();
        let secret_tile = protected.join("tile.las");
        std::fs::write(&secret_tile, b"not a las").unwrap();
        let list = dir.0.join("survey.vpc");
        let vpc = serde_json::json!({
            "type": "FeatureCollection",
            "features": [{"type": "Feature", "assets": {"data": {"href": "./protected/tile.las"}}}]
        });
        std::fs::write(&list, vpc.to_string()).unwrap();

        let guard = rustgis_data::open_guard::Guard::new(
            vec![std::fs::canonicalize(&protected).unwrap()],
            std::slice::from_ref(&list),
            "run it yourself",
        );
        let mut source = super::SourceLayer { path: Some(list.display().to_string()), ..Default::default() };
        let capture = rustgis_data::provenance::Capture::start();
        rustgis_data::open_guard::with_guard(Some(guard), || source.open_saved(&[], true)).unwrap();
        let inputs = capture.inputs();
        drop(capture);

        assert!(source.is_pending());
        let err = source.wait_open(std::time::Duration::from_secs(10)).unwrap_err();
        assert!(err.contains("run it yourself"), "expected open_guard refusal, got: {err}");
        assert!(!source.is_open());

        assert!(
            inputs.iter().any(|f| f.path.ends_with("survey.vpc") && f.incomplete.is_none()),
            "expected .vpc file metadata in provenance: {inputs:?}"
        );
        assert!(
            inputs.iter().any(|f| f.path.ends_with("survey.vpc") && f.incomplete.is_some()),
            "expected incomplete tile marker in provenance: {inputs:?}"
        );
    }

    #[test]
    fn check_saved_feature_count_keeps_check_pending_when_count_is_unknown() {
        let mut src = super::SourceLayer { path: Some("pts.fgb".into()), saved_count: Some(5), ..Default::default() };
        assert!(src.check_saved_feature_count(None).is_none());
        assert_eq!(src.saved_count, Some(5));
        assert!(!src.saved_count_checked);

        let note = src.check_saved_feature_count(Some(4)).expect("expected drop note once count is known");
        assert!(note.loss.is_none());
        assert_eq!(note.text, "4 features, 5 when the project was saved");
        assert_eq!(src.saved_count, Some(4));
        assert!(src.saved_count_checked);

        assert!(src.check_saved_feature_count(Some(2)).is_none());
        assert_eq!(src.saved_count, Some(2));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn take_open_transfers_saved_count_state() {
        let dir = Dir::new("5509-take-open-saved-count");
        let geojson = dir.0.join("pts.geojson");
        let features: Vec<serde_json::Value> = (0..4)
            .map(|i| {
                serde_json::json!({
                    "type": "Feature",
                    "properties": {"id": i as i64},
                    "geometry": {"type": "Point", "coordinates": [i as f64, 1.0]}
                })
            })
            .collect();
        std::fs::write(&geojson, serde_json::json!({"type": "FeatureCollection", "features": features}).to_string()).unwrap();

        let mut live = super::SourceLayer { path: Some(geojson.display().to_string()), saved_count: Some(5), ..Default::default() };
        let mut copy = live.clone();
        copy.open_saved(&[], false).unwrap();
        assert_eq!(copy.saved_count, Some(4));
        assert!(copy.saved_count_checked);

        live.take_open(&mut copy);
        assert!(live.is_open());
        assert_eq!(live.saved_count, Some(4));
        assert!(live.saved_count_checked);
    }
}
