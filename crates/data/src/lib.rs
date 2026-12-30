//! L1: the feature model (geometry + typed attributes) and vector I/O.
//!
//! Coordinates are stored as WGS 84 longitude/latitude. Readers never panic on malformed input:
//! bad features are skipped and counted in [`ReadReport`].
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod address;
pub mod asked_crs;
pub mod capped;
pub mod citygml;
pub mod cityjson;
mod citymodel;
pub mod cmd_error;
pub mod color;
mod columns;
pub mod crs_block;
pub mod date;
pub mod date_format;
mod dbf;
pub mod diagnostics;
pub mod dirs;
pub mod display_marks;
pub mod dxf;
pub mod error;
pub mod esripbf;
pub mod exchange;
pub mod export;
mod file_crs;
pub mod filegdb;
mod footprint;
pub mod formats;
pub mod gcp_file;
pub mod geometry;
pub mod geometry_limit;
pub mod georss;
pub mod gml;
pub mod gpx;
mod hilbert;
#[cfg(not(target_arch = "wasm32"))]
pub mod http;
pub mod incident;
pub mod interop;
pub mod io;
pub mod kml;
pub mod landxml;
pub mod lidar;
pub mod lidar_filter;
pub mod login_address;
pub mod loss;
pub mod mapinfo;
pub mod mbtiles;
pub mod memory;
pub mod missing_codes;
pub mod ogc;
pub mod open_guard;
pub mod osm;
pub mod overlay;
#[cfg(not(target_arch = "wasm32"))]
pub mod package;
pub mod photo;
pub mod png;
#[cfg(not(target_arch = "wasm32"))]
pub mod process;
mod process_setting;
pub use process_setting::SettingWrite;
mod geometry_z;
pub mod gtfs;
pub mod lodes;
pub mod progress;
pub mod provenance;
#[cfg(not(target_arch = "wasm32"))]
pub mod publish;
pub mod query;
pub mod raster;
mod row_access;
pub mod rows;
pub mod s3_address;
pub mod secrets;
mod shape;
mod shapes;
pub mod sheets;
mod sidecar;
pub mod source;
pub mod source_layers;
pub mod sqlite;
pub mod subject;
pub mod suggest;
pub mod sync;
pub mod threads;
pub mod time;
pub mod topojson;
pub mod value;
pub mod vpc;
pub mod wkb;
pub mod xml;
pub mod zip;
pub mod zip_range;
pub mod zone;

pub use date::{Date, DateTime};
pub use geometry::{AMBIGUOUS_WHY, Geometry, GeometryType, Measure, VertexId, ambiguous_area_message, pole_loop_count, pole_loop_message};
pub use geometry_z::{CoordZ, GeometryZ, Inserted};
pub use row_access::{LeftOutZm, PerVertex, RowRef, RowsIter, SavedValues, Values};
pub use rustgis_geom::{Coord, Extent};
pub use shape::{HowMany, LayerZm, Shape, Zm, ZmDrops, ZmError};
pub use shapes::LineParts;
pub use value::{Field, FieldType, Moment, Value, ValueRef};
pub use zone::Zone;

use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// Whether this build runs other programs: GDAL's (for the formats read through it), DuckDB (SQL
/// queries and DuckDB databases) and the `geolibre` runner. Not in the browser, which runs none,
/// nor on a phone (Android, iOS), whose apps can't start them (#1902): there, what would run one
/// says so (see [`no_programs_here`]) instead of asking for an install that can't be made.
pub const RUNS_PROGRAMS: bool = !cfg!(any(target_arch = "wasm32", target_os = "android", target_os = "ios"));

/// What runs RustGIS where [`RUNS_PROGRAMS`] is false, for a message that says a program can't run
/// there: "a phone" or "the browser". Empty where programs run.
pub fn no_programs_here() -> &'static str {
    if RUNS_PROGRAMS {
        ""
    } else if cfg!(target_arch = "wasm32") {
        "the browser"
    } else {
        "a phone"
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DataError {
    /// A failure of the computer rather than the data (a full disk, a read-only folder, no
    /// permission, no memory) says so, and what to do, before the system's own words.
    #[error("{}", io_text(.0))]
    Io(#[source] std::io::Error),
    #[error("{0}")]
    Format(String),
    /// The database requires a login or refused it (credentials or account authorization).
    #[error("{0}")]
    Login(String),
    /// A raster has no map location. Keep its original diagnostic until a command adapter
    /// explicitly supplies the code, just as for a database login refusal.
    #[error("{0}")]
    MissingGeoreferencing(String),
    #[error("unsupported file type: {0}")]
    Unsupported(String),
    /// A file no reader takes, by its name or its first bytes: its extension, or what to add
    /// instead (a Shapefile's part on its own).
    #[error("unsupported file type: {0}")]
    NoReader(String),
    /// A Zarr slice none of whose chunks is there (the array named): a step never written,
    /// which Zarr reads as its fill value, told apart from a slice that can't be read.
    #[error("{0}: none of the slice's chunks could be read")]
    NoChunks(String),
    /// A request that failed in the network, its cause known to the transport
    /// ([`source::remote::Transport`]), with its message.
    #[error("{1}")]
    Network(source::remote::Transport, String),
    /// Stopped because its run was cancelled ([`progress`]).
    #[error("cancelled")]
    Cancelled,
}

pub type Result<T> = std::result::Result<T, DataError>;

impl DataError {
    /// A known ordinary failure at a typed boundary. Display stays unchanged until an adapter
    /// explicitly preserves this code; unrelated string wrappers cannot bury a new prefix.
    pub fn code(&self) -> Option<error::ErrorCode> {
        match self {
            Self::Io(error) => error::ErrorCode::of_io(error),
            Self::Login(_) => Some(error::ErrorCode::SourceAccessDenied),
            Self::MissingGeoreferencing(_) => Some(error::ErrorCode::MissingGeoreferencing),
            Self::NoReader(_) => Some(error::ErrorCode::UnsupportedFormat),
            Self::Network(cause, _) => Some(cause.code()),
            _ => None,
        }
    }

    /// Add caller context and keep the typed code at the front of an adopted string API.
    pub fn with_context(&self, context: impl std::fmt::Display) -> String {
        error::Fail::from(self).in_context(context).to_string()
    }

    /// A coordinate conversion's error ([`Dataset::in_lonlat`], [`Dataset::hold_in`], …, which
    /// say it in words): [`DataError::Cancelled`] when it stopped for Cancel, else a format error.
    pub fn of_conversion(e: String) -> Self {
        if e == DataError::Cancelled.to_string() { DataError::Cancelled } else { DataError::Format(e) }
    }
}

/// An I/O error in words: what the computer ran into and what to do, for a failure of the computer
/// rather than the data, then the system's own words; a file a run's guard refused, as it says it;
/// `i/o: …` for any other.
pub fn io_text(e: &std::io::Error) -> String {
    use std::io::ErrorKind as K;
    if let Some(context) = e.get_ref().and_then(|inner| inner.downcast_ref::<error::IoContext>()) {
        return context.to_string();
    }
    if e.get_ref().is_some_and(|inner| inner.is::<error::ProgramLaunchDenied>()) {
        return format!("i/o: {e}");
    }
    // A file a run's guard refused says why in its own words ([`open_guard::check`]).
    if let Some(refused) = e.get_ref().and_then(|inner| inner.downcast_ref::<open_guard::Refused>()) {
        return refused.to_string();
    }
    let plain = match e.kind() {
        K::StorageFull => error::IO_PLAIN_STORAGE_FULL,
        K::QuotaExceeded => error::IO_PLAIN_QUOTA_EXCEEDED,
        K::FileTooLarge => error::IO_PLAIN_FILE_TOO_LARGE,
        K::ReadOnlyFilesystem => error::IO_PLAIN_READ_ONLY,
        K::PermissionDenied => error::IO_PLAIN_PERMISSION_DENIED,
        K::OutOfMemory => error::IO_PLAIN_OUT_OF_MEMORY,
        _ => return format!("i/o: {e}"),
    };
    format!("{plain} ({e})")
}

/// An I/O error, or [`DataError::Cancelled`] when it carries one: a write that only returns I/O
/// errors stops with it for a cancelled run ([`progress`]).
impl From<std::io::Error> for DataError {
    fn from(e: std::io::Error) -> Self {
        if e.get_ref().and_then(|inner| inner.downcast_ref::<DataError>()).is_some_and(|d| matches!(d, DataError::Cancelled)) {
            return DataError::Cancelled;
        }
        DataError::Io(e)
    }
}

/// Replaces every occurrence of any non-empty secret in `secrets` against the original `message`,
/// merging overlapping spans so a shorter secret cannot expose a longer secret's remaining tail.
fn without_secrets(message: String, secrets: &[&str]) -> String {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for &secret in secrets {
        if secret.is_empty() {
            continue;
        }
        for (start, _) in message.char_indices() {
            if message.get(start..).is_some_and(|rest| rest.starts_with(secret)) {
                spans.push((start, start + secret.len()));
            }
        }
    }
    if spans.is_empty() {
        return message;
    }
    spans.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(spans.len());
    for (start, end) in spans {
        if let Some(last) = merged.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    let mut out = String::with_capacity(message.len());
    let mut cursor = 0;
    for (start, end) in merged {
        if let Some(prefix) = message.get(cursor..start) {
            out.push_str(prefix);
        }
        out.push_str("********");
        cursor = end;
    }
    if let Some(tail) = message.get(cursor..) {
        out.push_str(tail);
    }
    out
}

/// Whether an I/O error's message holds any secret in `secrets`. Only one carrying text from
/// elsewhere (a driver's, a server's) can: the system's own errors are fixed text and are not even
/// formatted, so the common case allocates nothing.
fn io_mentions(e: &std::io::Error, secrets: &[&str]) -> bool {
    if e.get_ref().is_none() {
        return false;
    }
    let text = e.to_string();
    secrets.iter().any(|secret| !secret.is_empty() && text.contains(secret))
}

fn redact_io(e: std::io::Error, secrets: &[&str]) -> std::io::Error {
    if !io_mentions(&e, secrets) {
        return e;
    }
    let kind = e.kind();
    // io_mentions found a custom error; keep its kind defensively if that invariant changes.
    let Some(inner) = e.into_inner() else { return std::io::Error::from(kind) };
    let inner = match inner.downcast::<error::IoContext>() {
        Ok(context) => return std::io::Error::new(kind, context.redact(secrets)),
        Err(inner) => inner,
    };
    let inner = match inner.downcast::<error::MissingProgram>() {
        Ok(missing) => {
            let source = missing.0;
            let source = std::io::Error::new(source.kind(), without_secrets(source.to_string(), secrets));
            return std::io::Error::new(kind, error::MissingProgram(source));
        }
        Err(inner) => inner,
    };
    match inner.downcast::<error::ProgramLaunchDenied>() {
        Ok(launch) => std::io::Error::new(kind, launch.redact(secrets)),
        Err(inner) => std::io::Error::new(kind, without_secrets(inner.to_string(), secrets)),
    }
}

impl DataError {
    /// The error with `secret` (a password the driver sent) taken out of its message, whatever a
    /// server or driver echoes, keeping the kind: a refused login stays [`DataError::Login`].
    /// An empty secret leaves the error as it is, and so does text without it (nothing is copied).
    /// Even one-character passwords must be redacted: diagnostics may lose readability,
    /// but an untrusted server can echo a secret of any length.
    pub fn redact_secret(self, secret: &str) -> Self {
        if secret.is_empty() {
            return self;
        }
        self.redact_secrets(&[secret])
    }

    /// As [`DataError::redact_secret`], masking every secret in `secrets` against the original
    /// message so overlapping secrets (such as a shared prefix) cannot leave a tail visible.
    pub fn redact_secrets(self, secrets: &[&str]) -> Self {
        if !secrets.iter().any(|s| !s.is_empty()) {
            return self;
        }
        match self {
            DataError::Format(m) => DataError::Format(without_secrets(m, secrets)),
            DataError::Login(m) => DataError::Login(without_secrets(m, secrets)),
            DataError::MissingGeoreferencing(m) => DataError::MissingGeoreferencing(without_secrets(m, secrets)),
            DataError::Unsupported(m) => DataError::Unsupported(without_secrets(m, secrets)),
            DataError::NoReader(m) => DataError::NoReader(without_secrets(m, secrets)),
            DataError::NoChunks(m) => DataError::NoChunks(without_secrets(m, secrets)),
            DataError::Network(cause, m) => DataError::Network(cause, without_secrets(m, secrets)),
            DataError::Io(e) => DataError::Io(redact_io(e, secrets)),
            DataError::Cancelled => DataError::Cancelled,
        }
    }
}

#[cfg(test)]
mod engineering_tests;
#[cfg(test)]
mod unplaced_out_tests;
#[cfg(test)]
mod zm_out_tests;

#[cfg(test)]
mod ring_side_tests {
    use super::*;
    use rustgis_geom::Coord;

    /// An export of a layer whose source says its polygons lie on the left of their rings says that
    /// its rings around a pole read back as their smaller side; nothing for a layer without the
    /// flag, or with it but no such ring (#1354).
    #[test]
    fn an_export_says_the_side_on_the_left_is_not_kept() {
        let layer = |name: &str, lat: f64, left: bool| {
            let mut ring: Vec<Coord> = [0.0, -90.0, 180.0, 90.0].iter().map(|x| Coord::new(*x, lat)).collect();
            ring.push(Coord::new(0.0, lat));
            let mut ds = Dataset::new(name, GeometryType::Polygon, vec![]);
            ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
            ds.polygon_on_left = left;
            ds
        };
        let caps = layer("caps", 80.0, true);
        let extent = caps.extent();
        assert_eq!(
            export_notes([(&caps, extent)], "out.gpkg", raster::Crs::LonLat),
            [loss::Note::loss(
                loss::LossCode::DroppedRingSide,
                "out.gpkg: the source of caps says its polygons lie on the left of their rings, which the file doesn't keep: 1 ring(s) going around a pole will read back as their smaller side"
            )]
        );
        assert!(export_notes([(&layer("plain", 80.0, false), extent)], "out.gpkg", raster::Crs::LonLat).is_empty());
        let mut square = Dataset::new("square", GeometryType::Polygon, vec![]);
        let ring = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0), (0.0, 0.0)].map(|(x, y)| Coord::new(x, y)).to_vec();
        square.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        square.polygon_on_left = true;
        let extent = square.extent();
        assert!(export_notes([(&square, extent)], "out.gpkg", raster::Crs::LonLat).is_empty());
    }

    /// A layer held in a projected system is looked at in longitude/latitude, as its rings read
    /// back: the ring around the pole held in a polar projection is still one. A layer in a local
    /// engineering system has no poles to go around.
    #[test]
    fn an_export_finds_the_ring_side_loss_of_a_projected_layer() {
        let caps = |east: bool| {
            let mut ring: Vec<Coord> = [0.0, -90.0, 180.0, 90.0, 0.0].iter().map(|x| Coord::new(*x, 80.0)).collect();
            if east {
                ring.reverse();
            }
            let mut ds = Dataset::new("caps", GeometryType::Polygon, vec![]);
            ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
            ds.polygon_on_left = true;
            ds.hold_in(raster::Crs::Epsg(3413)).unwrap();
            ds
        };
        let polar = caps(false);
        assert_eq!(
            export_notes([(&polar, polar.lonlat_extent())], "out.gpkg", raster::Crs::LonLat),
            [loss::Note::loss(
                loss::LossCode::DroppedRingSide,
                "out.gpkg: the source of caps says its polygons lie on the left of their rings, which the file doesn't keep: 1 ring(s) going around a pole will read back as their smaller side"
            )]
        );
        // The same ring going east encloses the cap, the smaller side whichever way it is read.
        let east = caps(true);
        assert!(export_notes([(&east, east.lonlat_extent())], "out.gpkg", raster::Crs::LonLat).is_empty());
        // A local engineering drawing has no poles.
        let mut drawing = Dataset::new("drawing", GeometryType::Polygon, vec![]);
        let ring: Vec<Coord> = [0.0, -90.0, 180.0, 90.0, 0.0].iter().map(|x| Coord::new(*x, 80.0)).collect();
        drawing.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        drawing.polygon_on_left = true;
        drawing.held_in = raster::Crs::Engineering;
        assert!(ring_side_note(std::iter::once(&drawing), "out.gpkg", raster::Crs::LonLat).is_empty());
    }

    /// A layer held in a system that can't be converted at all can't have its rings checked: the
    /// export says they may read back as their smaller side, naming the layer and its system.
    #[test]
    fn an_export_says_it_cant_check_a_layer_whose_system_cant_be_converted() {
        let mut odd = Dataset::new("odd", GeometryType::Polygon, vec![]);
        let ring: Vec<Coord> = [0.0, -90.0, 180.0, 90.0, 0.0].iter().map(|x| Coord::new(*x, 80.0)).collect();
        odd.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        odd.polygon_on_left = true;
        odd.held_in = raster::Crs::Epsg(65535);
        assert_eq!(
            ring_side_note(std::iter::once(&odd), "out.gpkg", raster::Crs::LonLat),
            [loss::Note::plain(
                "out.gpkg: the rings of odd (EPSG:65535) may read back as their smaller side: its coordinate system can't be converted"
            )]
        );
    }

    /// Cancel stops the scan for rings around a pole, and the export still says what it had counted, or
    /// that there may be some, which is no loss: some ask for the note after their file is written.
    #[test]
    fn a_cancelled_scan_for_the_side_says_what_it_knows() {
        struct Cancelled;
        impl progress::Probe for Cancelled {
            fn cancelled(&self) -> bool {
                true
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }
        // Enough small rings that the scan looks at Cancel.
        let layer = |ring: [(f64, f64); 5]| {
            let ring = ring.map(|(x, y)| Coord::new(x, y)).to_vec();
            let mut ds = Dataset::new("areas", GeometryType::Polygon, vec![]);
            for _ in 0..2000 {
                ds.push(Some(Geometry::Polygon(vec![vec![ring.clone()]])), vec![]);
            }
            ds.polygon_on_left = true;
            ds
        };
        let westward = layer([(0.0, 80.0), (-90.0, 80.0), (180.0, 80.0), (90.0, 80.0), (0.0, 80.0)]);
        // Its smaller side is on its left: nothing changes.
        let eastward = layer([(0.0, 80.0), (90.0, 80.0), (180.0, 80.0), (-90.0, 80.0), (0.0, 80.0)]);
        let square = layer([(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0), (0.0, 0.0)]);
        let note = |ds: &Dataset| {
            ring_side_note(std::iter::once(ds), "out.gpkg", raster::Crs::LonLat).into_iter().next().map(|n| (n.loss, n.text))
        };
        let (loss, text) = note(&westward).unwrap();
        assert!(loss == Some(loss::LossCode::DroppedRingSide) && text.contains(": 2000 ring(s)"), "{text}");
        assert!(note(&eastward).is_none() && note(&square).is_none());
        let _probe = progress::install(Some(std::sync::Arc::new(Cancelled)));
        let (loss, text) = note(&westward).unwrap();
        assert!(loss == Some(loss::LossCode::DroppedRingSide) && text.contains(": at least "), "{text}");
        for clean in [&eastward, &square] {
            let (loss, text) = note(clean).unwrap();
            assert!(loss.is_none() && text.contains("cancelled) may read back"), "{text}");
        }
        // Cancelling a scan over geometry-less rows emits no notice with an empty layer list.
        let mut ringless = Dataset::new("empty_rows", GeometryType::Polygon, vec![]);
        for _ in 0..5000 {
            ringless.push(None, vec![]);
        }
        ringless.polygon_on_left = true;
        assert!(ring_side_note(std::iter::once(&ringless), "out.gpkg", raster::Crs::LonLat).is_empty());
    }
    /// A layer with no rings has none to read back as their smaller side, even held in a system
    /// that can't be converted (#5990).
    #[test]
    fn an_export_does_not_note_rings_of_a_layer_that_has_none() {
        let mut empty = Dataset::new("empty", GeometryType::Polygon, vec![]);
        empty.polygon_on_left = true;
        empty.held_in = raster::Crs::Epsg(65535);
        assert!(ring_side_note(std::iter::once(&empty), "out.gpkg", raster::Crs::LonLat).is_empty());
        // Polygons with no rings at all are no rings either.
        empty.push(Some(Geometry::Polygon(vec![])), vec![]);
        assert!(ring_side_note(std::iter::once(&empty), "out.gpkg", raster::Crs::LonLat).is_empty());
        // And an empty ring with no vertices isn't a ring either.
        empty.push(Some(Geometry::Polygon(vec![vec![]])), vec![]);
        assert!(ring_side_note(std::iter::once(&empty), "out.gpkg", raster::Crs::LonLat).is_empty());
    }

    /// A feature the export leaves without its geometry (a place of it can't be converted into the
    /// export's system) has no ring written to read back as its smaller side, its exterior ring
    /// included; an export keeping the layer's own system writes the feature as held, so it still
    /// counts its changing rings and notes any ring it can't check (#5990).
    #[test]
    fn an_export_does_not_count_rings_it_leaves_out_of_the_file() {
        let cap = || [0.0, -90.0, 180.0, 90.0, 0.0].iter().map(|x| Coord::new(*x, 80.0)).collect::<Vec<_>>();
        let held = raster::Crs::Epsg(4269);
        let mut good = Dataset::new("caps", GeometryType::Polygon, vec![]);
        good.push(Some(Geometry::Polygon(vec![vec![cap()]])), vec![]);
        good.polygon_on_left = true;
        good.held_in = held;
        assert_eq!(ring_side_note(std::iter::once(&good), "out.gpkg", raster::Crs::LonLat).len(), 1);
        // A hole with a place past 90° can't be given in longitude/latitude: reprojecting to
        // WGS 84 leaves the whole geometry out, so its exterior ring isn't counted either.
        let bad: Vec<Coord> =
            [(10.0, 10.0), (1000.0, 10.0), (1000.0, 1000.0), (10.0, 10.0)].iter().map(|(x, y)| Coord::new(*x, *y)).collect();
        let mut skipped = Dataset::new("caps", GeometryType::Polygon, vec![]);
        skipped.push(Some(Geometry::Polygon(vec![vec![cap(), bad.clone()]])), vec![]);
        skipped.polygon_on_left = true;
        skipped.held_in = held;
        assert!(ring_side_note(std::iter::once(&skipped), "out.gpkg", raster::Crs::LonLat).is_empty());
        // Written in its own system (crs == held), the writer keeps the stored geometry unchanged:
        // the exterior ring is still counted and the unconvertible hole is noted as unchecked.
        let native = ring_side_note(std::iter::once(&skipped), "out.gpkg", held);
        assert_eq!(native.len(), 1, "{native:?}");
        assert_eq!(native[0].loss, Some(loss::LossCode::DroppedRingSide));
        assert!(
            native[0].text.contains("at least 1 ring(s)") && native[0].text.contains("1 ring(s) of caps couldn't be checked"),
            "{}",
            native[0].text
        );
        // Written in its own system with only an unconvertible ring: the unknown side carries the
        // loss code too.
        let mut only_bad = Dataset::new("odd", GeometryType::Polygon, vec![]);
        only_bad.push(Some(Geometry::Polygon(vec![vec![bad]])), vec![]);
        only_bad.polygon_on_left = true;
        only_bad.held_in = held;
        let native_only = ring_side_note(std::iter::once(&only_bad), "out.gpkg", held);
        assert_eq!(native_only.len(), 1, "{native_only:?}");
        assert_eq!(native_only[0].loss, Some(loss::LossCode::DroppedRingSide));
        assert!(native_only[0].text.contains("the rings of odd couldn't be checked") && native_only[0].text.contains("unknown"));
        // Reprojecting to a projected target whose domain rejects a hole omits the whole feature
        // too: UTM 32N (central meridian 9°E) rejects a place 90° away on the equator (99°E, 0°).
        let far_hole: Vec<Coord> = [(99.0, 0.0), (100.0, 0.0), (100.0, 1.0), (99.0, 0.0)].iter().map(|(x, y)| Coord::new(*x, *y)).collect();
        let utm32 = raster::Crs::Epsg(32632);
        assert!(utm32.transformer().unwrap().from_lonlat(far_hole[0]).is_none());
        let mut projected_out = Dataset::new("caps", GeometryType::Polygon, vec![]);
        projected_out.push(Some(Geometry::Polygon(vec![vec![cap(), far_hole]])), vec![]);
        projected_out.polygon_on_left = true;
        assert!(ring_side_note(std::iter::once(&projected_out), "out.gpkg", utm32).is_empty());
    }

    /// A ring with a place that can't be converted is counted apart rather than dropped from the
    /// count; an export skips the whole feature whose geometry it leaves out (#5990).
    #[test]
    fn a_ring_side_scan_counts_an_unconvertible_ring_apart_or_skips_its_feature() {
        let cap: Vec<Coord> = [0.0, -90.0, 180.0, 90.0, 0.0].iter().map(|x| Coord::new(*x, 80.0)).collect();
        let bad: Vec<Coord> =
            [(10.0, 10.0), (1000.0, 10.0), (1000.0, 1000.0), (10.0, 10.0)].iter().map(|(x, y)| Coord::new(*x, *y)).collect();
        let mut ds = Dataset::new("caps", GeometryType::Polygon, vec![]);
        ds.push(Some(Geometry::Polygon(vec![vec![cap.clone(), bad]])), vec![]);
        ds.polygon_on_left = true;
        ds.held_in = raster::Crs::Epsg(4269);
        let mut buf = Vec::new();
        let mut pace = |_: usize| false;
        let per_ring = ds.ring_side_scan(0..ds.features.len(), RingSideRule::PerRing, &mut buf, &mut pace);
        assert_eq!((per_ring.changing, per_ring.unchecked, per_ring.omitted), (1, 1, 0));
        let whole = ds.ring_side_scan(0..ds.features.len(), RingSideRule::WholeFeature, &mut buf, &mut pace);
        assert_eq!((whole.changing, whole.unchecked, whole.omitted), (0, 0, 1));
        // A missing (non-finite) coordinate in a longitude/latitude ring is counted as unchecked
        // under PerRing and kept without omitting under WholeFeature.
        let nan_ring: Vec<Coord> =
            [(10.0, 10.0), (f64::NAN, 10.0), (10.0, 20.0), (10.0, 10.0)].iter().map(|(x, y)| Coord::new(*x, *y)).collect();
        let mut ll = Dataset::new("ll", GeometryType::Polygon, vec![]);
        ll.push(Some(Geometry::Polygon(vec![vec![cap.clone(), nan_ring]])), vec![]);
        ll.polygon_on_left = true;
        let per_ring_ll = ll.ring_side_scan(0..ll.features.len(), RingSideRule::PerRing, &mut buf, &mut pace);
        assert_eq!((per_ring_ll.changing, per_ring_ll.unchecked, per_ring_ll.omitted), (1, 1, 0));
        let whole_ll = ll.ring_side_scan(0..ll.features.len(), RingSideRule::WholeFeature, &mut buf, &mut pace);
        assert_eq!((whole_ll.changing, whole_ll.unchecked, whole_ll.omitted), (1, 0, 0));
        // A mixed-geometry layer labeled non-polygon still scans its polygon rows.
        let mut mixed = Dataset::new("mixed", GeometryType::Point, vec![]);
        mixed.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
        mixed.push(Some(Geometry::Polygon(vec![vec![cap]])), vec![]);
        mixed.polygon_on_left = true;
        let mixed_scan = mixed.ring_side_scan(0..mixed.features.len(), RingSideRule::PerRing, &mut buf, &mut pace);
        assert_eq!((mixed_scan.changing, mixed_scan.unchecked, mixed_scan.omitted), (1, 0, 0));
    }

    /// A scan stopped mid-feature keeps the rings a per-ring scan had counted, and counts none of
    /// them for a whole-feature scan, where the feature is counted whole or not at all (#5990).
    #[test]
    fn a_stopped_scan_keeps_part_of_a_feature_for_the_per_ring_rule_only() {
        let cap: Vec<Coord> = [0.0, -90.0, 180.0, 90.0, 0.0].iter().map(|x| Coord::new(*x, 80.0)).collect();
        let bad: Vec<Coord> =
            [(10.0, 10.0), (1000.0, 10.0), (1000.0, 1000.0), (10.0, 10.0)].iter().map(|(x, y)| Coord::new(*x, *y)).collect();
        let mut ds = Dataset::new("caps", GeometryType::Polygon, vec![]);
        ds.push(Some(Geometry::Polygon(vec![vec![cap, bad]])), vec![]);
        ds.polygon_on_left = true;
        ds.held_in = raster::Crs::Epsg(4269);
        let mut buf = Vec::new();
        // The looks: at the feature, at its exterior ring, then at its hole, where it stops.
        let mut looks = 0;
        let mut pace = |_: usize| {
            looks += 1;
            looks > 2
        };
        let per_ring = ds.ring_side_scan(0..ds.features.len(), RingSideRule::PerRing, &mut buf, &mut pace);
        assert!(matches!(per_ring.stop, Some(RingSideStop::Cancelled)));
        assert_eq!((per_ring.changing, per_ring.unchecked, per_ring.omitted), (1, 0, 0));
        let mut looks = 0;
        let mut pace = |_: usize| {
            looks += 1;
            looks > 2
        };
        let whole = ds.ring_side_scan(0..ds.features.len(), RingSideRule::WholeFeature, &mut buf, &mut pace);
        assert!(matches!(whole.stop, Some(RingSideStop::Cancelled)));
        assert_eq!((whole.changing, whole.unchecked, whole.omitted), (0, 0, 0));
    }

    /// Features with no rings are looked at for Cancel too (#5990).
    #[test]
    fn a_scan_looks_at_cancel_for_features_with_no_rings() {
        let mut ds = Dataset::new("empty", GeometryType::Polygon, vec![]);
        for _ in 0..10 {
            ds.push(None, vec![]);
        }
        ds.polygon_on_left = true;
        let mut buf = Vec::new();
        let mut looks = 0;
        let scan = ds.ring_side_scan(0..ds.features.len(), RingSideRule::PerRing, &mut buf, |_| {
            looks += 1;
            false
        });
        assert_eq!(looks, 10);
        assert!(scan.stop.is_none());
    }
}

#[cfg(test)]
mod io_text_tests {
    use super::*;

    #[test]
    fn typed_io_context_codes_the_cause_and_preserves_plain_display_and_source() {
        use crate::error::ErrorCode as C;
        use std::io::{Error, ErrorKind as K};
        for (kind, code) in [
            (K::NotFound, C::FileNotFound),
            (K::PermissionDenied, C::PermissionDenied),
            (K::StorageFull, C::StorageFull),
            (K::QuotaExceeded, C::StorageFull),
            (K::ReadOnlyFilesystem, C::ReadOnly),
            (K::FileTooLarge, C::FileTooLarge),
            (K::OutOfMemory, C::OutOfMemory),
        ] {
            let error = DataError::from(Error::new(kind, "system detail"));
            assert_eq!(error.code(), Some(code));
            assert!(C::from_message(&error.to_string()).is_none());
            let coded = error.with_context("input.geojson");
            assert_eq!(C::from_message(&coded), Some(code));
            assert!(coded.contains("input.geojson") && coded.contains("system detail"), "{coded}");
            assert_eq!(std::error::Error::source(&error).map(ToString::to_string).as_deref(), Some("system detail"));
        }
        let unclassified = DataError::from(Error::other("specific cause not provided"));
        assert_eq!(unclassified.code(), None);
        assert_eq!(unclassified.with_context("input.geojson"), "input.geojson: i/o: specific cause not provided");
        let cancelled = Error::other(DataError::Cancelled);
        assert_eq!(C::of_io(&cancelled), None);
        let cancelled = DataError::from(cancelled);
        assert!(matches!(cancelled, DataError::Cancelled));
        assert_eq!(cancelled.with_context("input.geojson"), "input.geojson: cancelled");
    }

    #[test]
    fn format_error_labels_cannot_supply_a_typed_io_code() {
        use crate::error::ErrorCode as C;
        let detail = "[error.file-not-found] roads: GDAL conversion left out 2 of 2 source features";
        let error = DataError::Format(detail.into());
        assert_eq!(error.code(), None);
        for context in ["input.geojsonl", "[error.permission-denied] input.geojsonl"] {
            let message = error.with_context(context);
            assert_eq!(C::from_message(&message), None, "{message}");
            assert!(message.contains(detail), "{message}");
        }
        // Explicit string diagnostics still preserve their code through a wrapper.
        assert_eq!(C::from_message(&C::with_context(detail, "input.geojsonl")), Some(C::FileNotFound));
    }

    #[test]
    fn owned_io_context_keeps_classification_display_and_redaction() {
        use crate::error::{ErrorCode as C, MissingProgram, ProgramLaunchDenied, io_with_context};
        use std::io::{Error, ErrorKind as K};
        for (source, expected) in [
            (Error::new(K::NotFound, MissingProgram(Error::new(K::NotFound, "launch detail"))), Some(C::MissingProgram)),
            (Error::new(K::PermissionDenied, "permission detail"), Some(C::PermissionDenied)),
            (
                Error::new(K::PermissionDenied, ProgramLaunchDenied { program: "launch".into(), source: Error::from(K::PermissionDenied) }),
                Some(C::ProgramLaunchDenied),
            ),
            (Error::other("[error.file-too-large] unclassified detail"), None),
        ] {
            let original = io_text(&source);
            let kind = source.kind();
            let raw = source.to_string();
            let contextual = DataError::Io(io_with_context(source, "private-input.tab"));
            assert_eq!(contextual.code(), expected);
            assert_eq!(contextual.to_string(), format!("private-input.tab: {original}"));
            let DataError::Io(io) = &contextual else { panic!("the system cause was flattened") };
            let cause = std::error::Error::source(io).and_then(|cause| cause.downcast_ref::<std::io::Error>()).unwrap();
            assert_eq!((cause.kind(), cause.to_string()), (kind, raw));
            let redacted = contextual.redact_secret("private-input");
            assert_eq!(redacted.code(), expected);
            assert_eq!(redacted.to_string(), format!("********.tab: {original}"));
        }
        let mut retained = Vec::new();
        for raw in [false, true] {
            for contextual in [false, true] {
                let source = if raw { Error::from_raw_os_error(2) } else { Error::new(K::NotFound, "sentinel launch") };
                let secret = source.to_string();
                let source = Error::new(K::NotFound, MissingProgram(source));
                let error = DataError::Io(if contextual { io_with_context(source, "input.tab") } else { source });
                let redacted = error.redact_secret(&secret);
                assert!(!redacted.to_string().contains(&secret));
                assert_eq!(C::from_message(&redacted.with_context("input.tab")), redacted.code());
                let DataError::Io(io) = &redacted else { panic!("the I/O cause changed variant") };
                let cause =
                    if contextual { std::error::Error::source(io).and_then(|cause| cause.downcast_ref::<Error>()).unwrap() } else { io };
                assert_eq!(cause.kind(), K::NotFound);
                let marker = cause.get_ref().and_then(|inner| inner.downcast_ref::<MissingProgram>());
                retained.push((redacted.code(), marker.is_some_and(|m| m.0.kind() == K::NotFound && !m.0.to_string().contains(&secret))));
            }
        }
        assert_eq!(retained, [(Some(C::MissingProgram), true); 4]);
    }

    #[test]
    fn a_failure_of_the_computer_says_what_to_do_and_keeps_the_systems_words() {
        use std::io::{Error, ErrorKind as K};
        let full = DataError::Io(Error::from(K::StorageFull)).to_string();
        assert!(full.starts_with("the disk is full: free some space, or save somewhere else ("), "{full}");
        assert!(full.ends_with(&format!("{})", Error::from(K::StorageFull))), "{full}");
        for kind in [K::QuotaExceeded, K::FileTooLarge, K::ReadOnlyFilesystem, K::PermissionDenied, K::OutOfMemory] {
            let said = DataError::Io(Error::from(kind)).to_string();
            assert!(!said.starts_with("i/o:") && said.contains(':'), "{kind:?}: {said}");
        }
        // Any other failure is said as before.
        assert_eq!(DataError::Io(Error::other("unchanged")).to_string(), "i/o: unchanged");
    }
}

#[cfg(test)]
mod secret_redaction_tests {
    use super::*;

    #[test]
    fn remembered_database_redaction_preserves_classification_and_owned_text() {
        let message = String::from("no credential here");
        let pointer = message.as_ptr();
        let DataError::Login(unchanged) = DataError::Login(message).redact_secret("sentinel") else { panic!("lost Login") };
        assert_eq!(unchanged.as_ptr(), pointer);
        let e = DataError::Login("server echoed sentinel twice sentinel".into()).redact_secret("sentinel");
        assert!(matches!(e, DataError::Login(_)));
        assert_eq!(e.to_string(), "server echoed ******** twice ********");
        assert_eq!(e.code(), Some(error::ErrorCode::SourceAccessDenied));
        assert_eq!(e.with_context("database"), "[error.source-access-denied] database: server echoed ******** twice ********");
        let e = DataError::Format("sentinel".into()).redact_secret("sentinel");
        assert!(matches!(e, DataError::Format(_)));
        assert_eq!(DataError::Login("unchanged".into()).redact_secret("").to_string(), "unchanged");
    }

    #[derive(Debug)]
    struct Pieces;
    impl std::fmt::Display for Pieces {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("error: se")?;
            f.write_str("nti")?;
            f.write_str("nel echoed")
        }
    }
    impl std::error::Error for Pieces {}

    #[test]
    fn remembered_database_redaction_handles_fragmented_io_and_preserves_kind() {
        let e = DataError::Io(std::io::Error::new(std::io::ErrorKind::PermissionDenied, Pieces)).redact_secret("sentinel");
        let DataError::Io(e) = e else { panic!("lost Io") };
        assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(e.to_string(), "error: ******** echoed");
        let long = "x".repeat(300);
        let e = DataError::Io(std::io::Error::other(format!("before {long} after"))).redact_secret(&long);
        assert_eq!(e.to_string(), "i/o: before ******** after");
        let e = DataError::Io(std::io::Error::other("unchanged")).redact_secret(&long);
        assert_eq!(e.to_string(), "i/o: unchanged");
    }
}

/// One row: an optional geometry and one value per field. Saved as its id, geometry and values,
/// with the heights and the measures of the geometry's vertices beside them when it has them
/// (`row_access`'s `Saved`).
#[derive(Clone, Debug, PartialEq)]
pub struct Feature {
    #[cfg_attr(feature = "count-row-uses", deprecated(note = "read rows through `Features::row`/`rows` (`RowRef`); see cargo xtask rows"))]
    pub id: u64,
    #[cfg_attr(feature = "count-row-uses", deprecated(note = "read rows through `Features::row`/`rows` (`RowRef`); see cargo xtask rows"))]
    pub geometry: Option<Geometry>,
    #[cfg_attr(feature = "count-row-uses", deprecated(note = "read rows through `Features::row`/`rows` (`RowRef`); see cargo xtask rows"))]
    pub attrs: Vec<Value>,
    /// The heights and measures of `geometry`'s vertices, when the row has them (#726): carried
    /// with the row wherever it goes as a feature, and kept only with a geometry of as many
    /// vertices ([`Shape`]). Code that changes `geometry` leaves its vertices in their order, or
    /// takes these off.
    pub(crate) zm: Option<Box<Zm>>,
}

mod rows_copy {
    use std::cell::RefCell;

    /// The hook and its remaining allowance. None calls it on the first shared copy.
    type Hook = (Box<dyn FnOnce()>, Option<u64>);

    thread_local! {
        static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }

    /// Counts a copy of `bytes` against the room left, calling the hook (taken out first, so it
    /// runs once and may itself change rows) when the copy doesn't fit in it.
    pub(super) fn fire(bytes: usize) {
        charge(bytes, true);
    }

    pub(super) fn allocate(bytes: usize) {
        charge(bytes, false);
    }

    fn charge(bytes: usize, copy: bool) {
        let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
        let due = HOOK
            .try_with(|h| {
                let mut h = h.borrow_mut();
                match h.as_mut() {
                    Some((_, Some(room))) if bytes <= *room => {
                        *room -= bytes;
                        None
                    }
                    Some((_, None)) if !copy => None,
                    _ => h.take().map(|(hook, _)| hook),
                }
            })
            .ok()
            .flatten();
        if let Some(hook) = due {
            hook();
        }
    }

    /// Puts back the hook that was set before, also when `f` unwinds.
    struct Restore(Option<Option<Hook>>);

    impl Drop for Restore {
        fn drop(&mut self) {
            if let Some(previous) = self.0.take() {
                let _ = HOOK.try_with(|h| *h.borrow_mut() = previous);
            }
        }
    }

    pub(super) fn with<R>(room: Option<u64>, hook: Box<dyn FnOnce()>, f: impl FnOnce() -> R) -> (R, bool) {
        let previous = HOOK.try_with(|h| h.borrow_mut().replace((hook, room))).unwrap_or(None);
        let restore = Restore(Some(previous));
        let result = f();
        let fired = HOOK.try_with(|h| h.borrow().is_none()).unwrap_or(true);
        drop(restore);
        (result, fired)
    }
}

/// Runs `f`, calling `hook` once on this thread just before the first change in it copies rows
/// that another owner shares (an Undo snapshot), and says whether it was called. The session
/// frees older Undo steps there, only once an edit is about to copy (#2431); an edit that fails
/// before writing keeps them. Any shared rows `f` copies call it, not only those it set out to
/// change. A hook set before is put back afterwards.
pub fn before_rows_copy<R>(hook: Box<dyn FnOnce()>, f: impl FnOnce() -> R) -> (R, bool) {
    rows_copy::with(None, hook, f)
}

/// [`before_rows_copy`], calling `hook` once the copies and new column buffers tracked during `f`
/// no longer fit in `room` bytes: an edit copies only the parts it changes, so one that changes a few values
/// fits in memory that is free and needs no older Undo step freed for it.
pub fn before_rows_copy_past<R>(room: u64, hook: Box<dyn FnOnce()>, f: impl FnOnce() -> R) -> (R, bool) {
    rows_copy::with(Some(room), hook, f)
}

/// Counts scratch storage toward the active edit's allocation allowance, before allocating it.
pub fn charge_edit_allocation(bytes: usize) {
    rows_copy::allocate(bytes);
}

/// A dataset's features, shared until changed: cloning them (an undo snapshot, a copy of the
/// project) copies a pointer, and a change through one of the copies copies only the parts of it
/// that change (#2431): one value set copies one part of one column ([`columns`]). A large layer is
/// then held about once however many undo steps change it.
#[derive(Clone, Default)]
pub struct Features {
    table: std::sync::Arc<Table>,
    /// The geometry's identity: replaced by any change to a row's geometry or to which rows there
    /// are, kept by changes to values and ids, so caches of projected or simplified shapes survive
    /// an attribute edit ([`Features::geometry_key`]).
    shapes: std::sync::Arc<()>,
    /// What was found by looking at every row's geometry: dropped by any change to one or to which
    /// rows there are, as `shapes` is replaced, so it is never another geometry's.
    whole: std::sync::Arc<WholeLayer>,
    /// The missing-value codes found in the numeric fields looked through
    /// ([`Dataset::missing_codes`]): dropped by any change to the rows or their values.
    codes: KeptCodes,
    /// The largest id, kept by [`Dataset::push`] and [`Dataset::push_next`] so that building `n`
    /// rows doesn't search them `n` times; `None` (search once) after any other change to the rows.
    max_id: Option<u64>,
    /// An id new rows are always given one above, whatever rows are removed: the highest of the
    /// rows a field package gave, so a feature added on the phone never takes one of theirs
    /// ([`Features::keep_ids_above`]). Not saved with the rows; 0 for none.
    id_floor: u64,
    /// What `@row_number` counts these rows from ([`Features::number_rows`]). Not saved with them.
    numbers: RowNumbers,
}

/// Facts about a whole layer's geometry, each kept once it is found.
#[derive(Default)]
struct WholeLayer {
    /// The box in longitude/latitude around the geometry's places, with the system they are in
    /// and the datum grids' generation it was found for, once a pass that converts each of them
    /// has found it ([`Features::keep_lonlat_extent`]).
    lonlat_extent: std::sync::RwLock<Option<(raster::Crs, u64, Extent)>>,
    /// The box around the geometry, in its own coordinates ([`Dataset::extent`]).
    extent: std::sync::OnceLock<Extent>,
    /// How many of the features have heights, and measures ([`Features::layer_zm`]).
    zm: std::sync::OnceLock<LayerZm>,
}

/// The fields looked through, by position, and the codes found in them.
type KeptCodes = std::sync::Arc<std::sync::RwLock<Option<(Vec<usize>, std::sync::Arc<[missing_codes::MissingCode]>)>>>;

/// How rows are numbered for `@row_number`, a row's position in its layer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RowNumbers {
    /// By their position here: the rows are the layer's, from its first.
    #[default]
    Rows,
    /// By their ids, which are consecutive in the layer from this first one: a window of a layer
    /// read in place.
    IdsStartingAt(u64),
    /// A window whose rows' positions in the layer aren't known: the number is null.
    Unknown,
}

use columns::measured;
pub use columns::{ColumnSnapshot, CopyStop, Table};

/// One piece of a layer's storage that copies of it share (a part of a column, or of the ids or
/// geometry), without keeping it: what Undo's memory budget counts once however many snapshots
/// hold it ([`Features::pieces`]).
#[derive(Clone)]
pub struct Piece {
    held: std::sync::Weak<dyn std::any::Any + Send + Sync>,
}

impl std::fmt::Debug for Piece {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Piece({:#x})", self.id())
    }
}

impl Piece {
    fn of<T: std::any::Any + Send + Sync>(arc: &std::sync::Arc<T>) -> Piece {
        let held: std::sync::Weak<dyn std::any::Any + Send + Sync> = std::sync::Arc::downgrade(arc) as _;
        Piece { held }
    }

    /// Its identity while it is held: equal for the same piece shared by two layers or snapshots.
    pub fn id(&self) -> usize {
        self.held.as_ptr() as *const () as usize
    }

    /// Whether something still holds it (an address freed and used again isn't the same piece).
    pub fn is_held(&self) -> bool {
        self.held.strong_count() > 0
    }

    /// The heap memory it holds, each allocation of `n` bytes counted as `block(n)` (an
    /// allocator's header and rounding); 0 once nothing holds it.
    pub fn measure(&self, block: impl Fn(usize) -> usize) -> usize {
        let Some(held) = self.held.upgrade() else { return 0 };
        if let Some(col) = held.downcast_ref::<columns::Col>() {
            return col.measured(&block);
        }
        if let Some(values) = held.downcast_ref::<Vec<Value>>() {
            return measured(values, &block);
        }
        if let Some(ids) = held.downcast_ref::<Vec<u64>>() {
            return measured(ids, &block);
        }
        if let Some(geoms) = held.downcast_ref::<shapes::Shapes>() {
            return geoms.heap_bytes(&block);
        }
        0
    }

    /// What an edit that adds, removes or moves rows allocates rebuilding it, where that is more
    /// than a copy of its [`measure`](Piece::measure): a column chunk kept as numbers is rebuilt
    /// as values, three times its size, while Undo keeps the numbers. 0 for anything else, and
    /// once nothing holds it.
    pub fn rebuilt_bytes(&self) -> usize {
        let Some(held) = self.held.upgrade() else { return 0 };
        held.downcast_ref::<columns::Col>().map_or(0, columns::Col::rebuilt_bytes)
    }
}

impl Features {
    /// Whether two are the same rows in memory (one cloned from the other, neither changed since).
    pub fn shares(&self, other: &Features) -> bool {
        std::sync::Arc::ptr_eq(&self.table, &other.table)
    }

    /// A non-owning identity of the rows for derived caches. Any change to a row, geometry or value
    /// gives the rows a new identity (`Arc::make_mut` dissociates weak references even without
    /// another strong owner), so a key stops matching after any edit. It does not retain the rows.
    pub fn allocation_key(&self) -> std::sync::Weak<Table> {
        std::sync::Arc::downgrade(&self.table)
    }

    /// Whether the two have the same geometry in the same rows: true across changes to values and
    /// ids, so a cache of their shapes (projected, simplified, indexed) can be kept.
    pub fn shares_geometry(&self, other: &Features) -> bool {
        std::sync::Arc::ptr_eq(&self.shapes, &other.shapes)
    }

    /// A non-owning identity of the geometry for derived caches: unchanged by edits to values and
    /// ids, replaced by any change to a geometry or to which rows there are.
    pub fn geometry_key(&self) -> std::sync::Weak<()> {
        std::sync::Arc::downgrade(&self.shapes)
    }

    /// Keeps `e`, the box in longitude/latitude of every place of this geometry held in `crs` that
    /// converts (as [`Dataset::lonlat_extent`] finds it), found by a pass that converted each of
    /// them anyway (a reader's count of the places it can't give there) and began at datum grid
    /// generation `generation` ([`raster::crs::grid_generation`]), so the layer's extent doesn't
    /// convert them all again. Copies share it until one changes a geometry or which rows there
    /// are, which drops it for that one.
    pub(crate) fn keep_lonlat_extent(&self, crs: raster::Crs, generation: u64, e: Extent) {
        // Longitude/latitude geometry is boxed as it is, which needs no keeping. One kept for
        // another system or other grids is replaced: copies sharing it hold the same geometry.
        if crs != raster::Crs::LonLat {
            *self.whole.lonlat_extent.write().unwrap_or_else(|e| e.into_inner()) = Some((crs, generation, e));
        }
    }

    /// The box [`Features::keep_lonlat_extent`] kept for this geometry held in `crs`, if any, and
    /// if no datum grid has arrived since (one changes where places convert to).
    fn kept_lonlat_extent(&self, crs: raster::Crs) -> Option<Extent> {
        let generation = raster::crs::grid_generation();
        let kept = *self.whole.lonlat_extent.read().unwrap_or_else(|e| e.into_inner());
        kept.filter(|(kept, g, _)| (*kept, *g) == (crs, generation)).map(|(_, _, e)| e)
    }

    /// The storage of column `field`, part by part: the same pieces (by [`Piece::id`], while they
    /// are kept) as long as no value of the column and no row changes.
    pub fn column_pieces(&self, field: usize) -> Vec<Piece> {
        self.table.column_pieces(field).collect()
    }

    /// The storage of the rows' ids: the same pieces while the same rows are there in the same order.
    pub fn id_pieces(&self) -> Vec<Piece> {
        self.table.id_pieces().collect()
    }

    /// The rows' ids and the columns at `kept`, in that order, shared with these until one of the
    /// two is written, and no geometry: what [`Features::rows_differing`] reads of the rows as they
    /// were, without keeping the geometry they had.
    pub fn values_only(&self, kept: &[usize]) -> Features {
        Features { table: std::sync::Arc::new(self.table.values_only(kept)), ..Features::default() }
    }

    /// The rows that are new, by id, or changed since `before` in `columns`, pairs of a column here
    /// and the one of `before` it is compared with. Costs what changed: storage both hold isn't
    /// read.
    pub fn rows_differing(&self, before: &Features, columns: &[(usize, usize)]) -> Vec<usize> {
        self.table.rows_differing(&before.table, columns)
    }

    /// Keeps the codes found in the fields `fields` of these rows, for them and their copies until
    /// one changes, which drops it for that one.
    fn keep_codes(&self, fields: Vec<usize>, found: &std::sync::Arc<[missing_codes::MissingCode]>) {
        *self.codes.write().unwrap_or_else(|e| e.into_inner()) = Some((fields, found.clone()));
    }

    /// What [`Features::keep_codes`] kept for the same fields.
    fn kept_codes(&self, fields: &[usize]) -> Option<std::sync::Arc<[missing_codes::MissingCode]>> {
        let kept = self.codes.read().unwrap_or_else(|e| e.into_inner());
        kept.as_ref().filter(|(looked, _)| looked == fields).map(|(_, found)| found.clone())
    }

    /// Each piece of storage the rows hold, so that memory shared between snapshots is counted
    /// once ([`Piece::measure`]).
    pub fn pieces(&self) -> impl Iterator<Item = Piece> + '_ {
        self.table.pieces()
    }

    /// The rows, built from the parts (moved out of those nothing else holds).
    #[cfg_attr(feature = "count-row-uses", deprecated(note = "use `Features::to_rows` or the row accessors; see cargo xtask rows"))]
    pub fn into_vec(self) -> Vec<Feature> {
        std::sync::Arc::unwrap_or_clone(self.table).into_rows()
    }

    /// The table for a change, the hook [`before_rows_copy`] set called before the first part
    /// another owner shares is copied. `shapes` replaces the geometry identity.
    fn table_mut(&mut self, shapes: bool) -> (&mut Table, impl FnMut(usize) + use<>) {
        let (t, copy) = self.table_for_change(shapes);
        t.clear_reservation();
        (t, copy)
    }

    /// A new geometry identity, and what was found of the whole geometry ([`WholeLayer`]) to be
    /// found again. The identity is replaced only when something could tell: a cache's key or a
    /// copy holds it.
    fn shapes_changed(&mut self) {
        if std::sync::Arc::get_mut(&mut self.shapes).is_none() {
            self.shapes = std::sync::Arc::new(());
        }
        // Rows added one at a time come here for each: a new place only when a copy shares this one.
        match std::sync::Arc::get_mut(&mut self.whole) {
            Some(whole) => *whole = Default::default(),
            None => self.whole = Default::default(),
        }
    }

    /// After a row of id `id` is appended (by [`Features::push_row`] or [`Features::try_push_row`]):
    /// its shape is new, and the largest id may be its.
    fn appended(&mut self, id: u64) {
        self.shapes_changed();
        self.values_changed();
        self.max_id = self.max_id.map(|m| m.max(id));
    }

    /// Before or after any change to the rows or their values: the codes kept for them go.
    fn values_changed(&mut self) {
        // Rows added one at a time come here for each: a new place only when a copy shares this one.
        match std::sync::Arc::get_mut(&mut self.codes) {
            Some(kept) => *kept.get_mut().unwrap_or_else(|e| e.into_inner()) = None,
            None => self.codes = Default::default(),
        }
    }

    fn table_for_append(&mut self) -> (&mut Table, impl FnMut(usize) + use<>) {
        self.table_for_change(true)
    }

    fn table_for_change(&mut self, shapes: bool) -> (&mut Table, impl FnMut(usize) + use<>) {
        if shapes {
            self.shapes_changed();
        }
        self.values_changed();
        let t = std::sync::Arc::make_mut(&mut self.table);
        t.changing();
        (t, rows_copy::fire)
    }

    /// Appends a row with the id one past the largest. `max_id` stays right because every change
    /// that removes or reorders rows clears it (`remove_row`, `remove_rows`, `retain_rows`,
    /// `truncate_rows`), and the pushes keep it.
    fn push_with_new_id(&mut self, shape: Option<Shape>, attrs: Vec<Value>) {
        let max = self.max_id.unwrap_or_else(|| self.highest_row_id()).max(self.id_floor);
        let id = max.saturating_add(1);
        let (t, mut copy) = self.table_for_append();
        t.push(Feature::with_shape(id, shape, attrs), &mut copy);
        self.max_id = Some(id);
    }

    /// Appends a row with the id one past the last row's, keeping the largest id if it is known.
    fn push_after_last(&mut self, shape: Option<Shape>, attrs: Vec<Value>) {
        let id = self.row(self.len().wrapping_sub(1)).map_or(1, |r| r.id().saturating_add(1));
        let (t, mut copy) = self.table_for_append();
        t.push(Feature::with_shape(id, shape, attrs), &mut copy);
        self.max_id = self.max_id.map(|m| m.max(id));
    }

    fn highest_row_id(&self) -> u64 {
        self.table.parts().iter().flat_map(|p| p.ids.iter().copied()).max().unwrap_or(0)
    }
}

/// For tests only (`row-slice`): the rows as a slice of features, built on first use and held
/// beside the columns until the next change, a second copy of the layer meanwhile.
#[cfg(any(test, feature = "row-slice"))]
impl std::ops::Deref for Features {
    type Target = [Feature];
    fn deref(&self) -> &[Feature] {
        self.table.row_slice()
    }
}

/// Storage helpers for tests only (`row-slice`).
#[cfg(any(test, feature = "row-slice"))]
impl Features {
    /// Maximum rows in a storage part, for fixtures that cross part boundaries. Not a stable
    /// limit: the part size may change between versions, so only tests should use it.
    #[doc(hidden)]
    pub const ROWS_PER_PART: usize = columns::PART;

    /// Changes the rows as a list and stores them again as columns, sizing values to the longest row.
    pub fn edit_rows<R>(&mut self, f: impl FnOnce(&mut Vec<Feature>) -> R) -> R {
        let mut rows = self.to_rows();
        let r = f(&mut rows);
        let id_floor = self.id_floor;
        *self = Features::from(rows);
        self.id_floor = id_floor;
        r
    }
}

impl PartialEq for Features {
    fn eq(&self, other: &Features) -> bool {
        self.shares(other) || (self.len() == other.len() && self.rows().zip(other.rows()).all(|(a, b)| a == b))
    }
}

impl std::fmt::Debug for Features {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.rows().map(RowRef::to_feature)).finish()
    }
}

impl From<Vec<Feature>> for Features {
    fn from(v: Vec<Feature>) -> Features {
        Features {
            table: std::sync::Arc::new(Table::from_rows(v)),
            shapes: Default::default(),
            whole: Default::default(),
            codes: Default::default(),
            max_id: None,
            id_floor: 0,
            numbers: RowNumbers::Rows,
        }
    }
}

impl FromIterator<Feature> for Features {
    fn from_iter<I: IntoIterator<Item = Feature>>(it: I) -> Features {
        Features::from(it.into_iter().collect::<Vec<_>>())
    }
}

impl IntoIterator for Features {
    type Item = Feature;
    type IntoIter = std::vec::IntoIter<Feature>;
    fn into_iter(self) -> Self::IntoIter {
        std::sync::Arc::unwrap_or_clone(self.table).into_rows().into_iter()
    }
}

/// Borrows each row as a [`RowRef`]. Use [`RowRef::to_feature`] when an owned row is needed.
impl<'a> IntoIterator for &'a Features {
    type Item = RowRef<'a>;
    type IntoIter = row_access::RowsIter<'a>;
    fn into_iter(self) -> Self::IntoIter {
        self.rows()
    }
}

impl Serialize for Features {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = s.serialize_seq(Some(self.len()))?;
        for row in self.rows() {
            seq.serialize_element(&row)?;
        }
        seq.end()
    }
}

/// Features are saved as a list of [`Feature`]s.
#[cfg(feature = "schema")]
impl schemars::JsonSchema for Features {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Features".into()
    }
    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        <Vec<Feature>>::json_schema(generator)
    }
}

impl<'de> Deserialize<'de> for Features {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Features, D::Error> {
        d.deserialize_seq(RowsVisitor)
    }
}

/// Fill columns one part at a time, checking Cancel between parts. A large layer never needs
/// a second copy of all its cells in row form.
struct RowsVisitor;

impl<'de> serde::de::Visitor<'de> for RowsVisitor {
    type Value = Features;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a list of features")
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Features, A::Error> {
        use serde::de::Error as _;

        // One anomalously wide row can otherwise multiply a small saved layer into a huge
        // dense table before project repair has a chance to report excess attributes.
        const PADDING_FLOOR: usize = 64 << 20;
        const PADDING_CEILING: usize = 512 << 20;

        let mut features = Features::default();
        let mut width = 0;
        let mut padding = 0usize;
        // Worked out once per read, the first time the padding passes the floor.
        let mut limit = None;
        loop {
            let mut part = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(columns::PART));
            while part.len() < columns::PART {
                let Some(row) = seq.next_element::<Feature>()? else { break };
                part.push(row);
            }
            if part.is_empty() {
                return Ok(features);
            }
            let last = part.len() < columns::PART;
            let next_width = part.iter().map(|row| row.attrs.len()).max().unwrap_or(0).max(width);
            // Widening pads the columns already built as well as the incoming rows. The total
            // missing-cell count can only grow, so bound it before reserving each part.
            padding = padding.saturating_add(features.len().saturating_mul(next_width - width));
            padding = part.iter().fold(padding, |n, row| n.saturating_add(next_width - row.attrs.len()));
            let bytes = padding.saturating_mul(size_of::<Value>());
            if bytes > PADDING_FLOOR && bytes > *limit.get_or_insert_with(|| memory::planned(PADDING_FLOOR, PADDING_CEILING, 1)) {
                return Err(A::Error::custom(
                    "row widths would add too much attribute padding: repair the layer's extra attributes before opening it",
                ));
            }
            features
                .try_extend_read(part, next_width, None)
                .map_err(|_| A::Error::custom("not enough memory to store the layer's rows"))?;
            progress::check().map_err(A::Error::custom)?;
            if last {
                return Ok(features);
            }
            width = next_width;
        }
    }
}

/// A feature class: a named table of features sharing a schema and geometry type.
/// Its geometry is in the system it holds its coordinates in ([`Dataset::held_in`]): a file's
/// own system for a file read in one (and a saved project keeps it), WGS 84 longitude/latitude
/// for one without, for features drawn or made by tools and plugins, and for a project saved by
/// an older release.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Dataset {
    pub name: String,
    pub geometry_type: GeometryType,
    pub fields: Vec<Field>,
    pub features: Features,
    /// Where it was read from, if anywhere.
    #[serde(default)]
    pub source: Option<String>,
    /// Explicit dBASE encoding used to interpret the source text.
    #[serde(default)]
    pub dbf_encoding: Option<String>,
    /// The coordinate system it was read in, when that isn't longitude/latitude: what an export
    /// writes by default. Its geometry is in [`Dataset::held_in`], which is this system for a file
    /// read now or a project saved by this release, and longitude/latitude for one a project saved
    /// by an older release holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crs: Option<raster::Crs>,
    /// Import lost geometry while interpreting source coordinates. Defining a projection cannot
    /// recover it; import the original file with a CRS override instead. Kept across project saves.
    #[serde(default)]
    pub crs_incomplete: bool,
    /// The source had Z or M values (heights or measures), which RustGIS doesn't keep: they were
    /// dropped on import, so an export writes x and y only. Kept across project saves.
    #[serde(default)]
    pub zm_dropped: bool,
    /// The features are a window onto a source read in place (the part of a large file in view),
    /// so they aren't saved: the source is read again instead.
    #[serde(skip)]
    pub windowed: bool,
    /// The system its geometry is in ([`Dataset::coord_crs`]): longitude/latitude unless it was
    /// put in another with [`Dataset::hold_in`]. A project saves its features in it, exactly,
    /// with the system beside them (`held_in`, absent for longitude/latitude, as every release
    /// saved them before), so a saved dataset reads back held as it was; a project with one
    /// requires `native-coordinates`.
    #[serde(default = "held_in_lonlat")]
    pub held_in: raster::Crs,
    /// The vertical coordinate system of its heights, that they are above the ellipsoid of the
    /// datum of [`Dataset::held_in`], or that it has heights in a system the file didn't give
    /// ([`crs_block::CrsBlock`]). Changed with the heights by [`Dataset::convert_heights`]. Its
    /// horizontal system is [`Dataset::held_in`]. Saved as `crs_block`, for a window onto a source too
    /// (which a source read again doesn't give back), and requires `crs-block`.
    #[serde(default)]
    pub crs_block: Option<crs_block::CrsBlock>,
    /// The system of the map it is shown on, when that map draws it straight into its own system
    /// (the map's `direct_system`, set by the map): its places are then given in
    /// longitude/latitude for edits and drawing as that map shows them ([`Dataset::shown_conversion`]),
    /// so a vertex handle or a new vertex lands on the line the map draws. `None` when it is shown
    /// on no such map.
    #[serde(skip)]
    pub shown_in: Option<raster::Crs>,
    /// The source says each polygon lies on the left of its rings as they run (GeoParquet's
    /// `orientation: counterclockwise`, SQL Server's `geography` left-hand rule): a ring that loops
    /// around a pole without being cut at ±180° encloses the side on its left, a hole the side on
    /// its right, where otherwise the smaller side is inside ([`rustgis_geom::LoopSide`], #1354).
    /// The rings themselves are kept as read. Saved as `polygon_on_left` when set, which requires
    /// `polygon-on-left`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub polygon_on_left: bool,
}

/// What a dataset saved without a system of its own holds its coordinates in
/// ([`Dataset::held_in`]): longitude/latitude, as every release saved them before.
fn held_in_lonlat() -> raster::Crs {
    raster::Crs::LonLat
}

impl Dataset {
    /// Whether saving this dataset serializes a [`raster::Crs`] for which `pred` holds (such as
    /// [`raster::Crs::needs_wkt`], one requiring `crs-wkt`); windowed datasets omit `held_in`
    /// when serialized. Exhaustively destructured so any new `Crs`-bearing field forces an
    /// explicit decision.
    pub fn any_saved_crs(&self, pred: impl Fn(raster::Crs) -> bool + Copy) -> bool {
        let Self {
            name: _,
            geometry_type: _,
            fields: _,
            features: _,
            source: _,
            dbf_encoding: _,
            crs,
            crs_incomplete: _,
            zm_dropped: _,
            windowed,
            held_in,
            crs_block: _,
            shown_in: _,
            polygon_on_left: _,
        } = self;
        crs.is_some_and(pred) || (!*windowed && pred(*held_in))
    }

    /// The coordinate system its geometry is in ([`Dataset::held_in`]): the system a file was read
    /// in, else longitude/latitude (WGS 84). Drawing converts geometry from it
    /// ([`raster::Crs::to`]). Longitude/latitude never fails to convert, and [`Dataset::hold_in`]
    /// only holds a dataset where every place converts. A place that can't be converted isn't
    /// drawn, and the session says so (the map counts them as it draws, `Layer::unplaced`).
    pub fn coord_crs(&self) -> raster::Crs {
        self.held_in
    }

    /// Whether its polygon rings can lose the side its source says they lie on: layers whose
    /// source says their polygons lie on the left of their rings ([`Dataset::polygon_on_left`]),
    /// held in a system with poles (not a local engineering drawing). Mixed-geometry layers are
    /// included so any polygon rows they carry are still inspected.
    pub fn ring_side_scan_applies(&self) -> bool {
        self.polygon_on_left && self.coord_crs() != raster::Crs::Engineering
    }

    /// Whether any of its features has a polygon ring with vertices.
    pub fn has_polygon_rings(&self) -> bool {
        (0..self.features.len()).any(|i| match self.features.geometry(i).as_deref() {
            Some(Geometry::Polygon(polygons)) => polygons.iter().any(|rings| rings.iter().any(|ring| !ring.is_empty())),
            _ => false,
        })
    }

    /// The conversion to longitude/latitude a ring-side scan ([`Dataset::ring_side_scan`]) reads
    /// its rings through: `None` while its coordinates already are longitude/latitude; the system
    /// and the cause when it can't be converted.
    pub fn ring_side_conversion(&self) -> std::result::Result<Option<raster::Transformer>, (raster::Crs, String)> {
        match self.coord_crs() {
            raster::Crs::LonLat => Ok(None),
            held => held.transformer().map(Some).map_err(|why| (held, why)),
        }
    }

    /// Scans the rings of its polygons among the `rows` features for the loss of its source's
    /// statement that its polygons lie on the left of their rings ([`Dataset::polygon_on_left`]):
    /// read in longitude/latitude, a ring that goes around a pole encloses the other, smaller
    /// side. Conversion to longitude/latitude ([`Dataset::ring_side_conversion`]) is requested
    /// lazily on the first non-empty polygon ring, so a layer or selection with no rings never
    /// fails on an unconvertible system. A layer [`Dataset::ring_side_scan_applies`] doesn't hold
    /// for has nothing to scan.
    ///
    /// A ring with a place that can't be converted to longitude/latitude isn't left out of the
    /// count: with [`RingSideRule::PerRing`] it is counted apart as `unchecked`; with
    /// [`RingSideRule::WholeFeature`] every ring of its feature is skipped and the feature counted
    /// as `omitted`, as a reprojecting export leaves out the whole geometry of a feature with such
    /// a place. A missing coordinate (NaN or infinite) stays missing under
    /// [`RingSideRule::WholeFeature`], matching how exports keep it without omitting the feature,
    /// and counts its ring as `unchecked` under [`RingSideRule::PerRing`] (whether held in
    /// longitude/latitude or another system).
    ///
    /// `buf` is reused from ring to ring for the longitude/latitude copy. Before a feature and
    /// before each ring of it is read, `pace` gets the work they add (1024 for a feature; a ring's
    /// vertices and 4096 more); `true` stops the scan as [`RingSideStop::Cancelled`]. What a
    /// stopped feature had counted so far is kept for [`RingSideRule::PerRing`] only: a whole
    /// feature is counted whole or not at all.
    pub fn ring_side_scan(
        &self,
        rows: impl IntoIterator<Item = usize>,
        rule: RingSideRule,
        buf: &mut Vec<Coord>,
        pace: impl FnMut(usize) -> bool,
    ) -> RingSideScan {
        self.ring_side_scan_as(rows, rule, None, buf, pace)
    }

    fn ring_side_scan_as(
        &self,
        rows: impl IntoIterator<Item = usize>,
        rule: RingSideRule,
        target_omit: Option<&raster::Transformer>,
        buf: &mut Vec<Coord>,
        pace: impl FnMut(usize) -> bool,
    ) -> RingSideScan {
        let geometries = rows.into_iter().map(|i| self.features.geometry(i));
        self.ring_side_scan_of(geometries, rule, target_omit, buf, pace)
    }

    /// [`Dataset::ring_side_scan_as`] over each feature's geometry, held as this dataset holds its
    /// own: its rows' or those of features not put in it.
    fn ring_side_scan_of<G: std::borrow::Borrow<Geometry>>(
        &self,
        geometries: impl Iterator<Item = Option<G>>,
        rule: RingSideRule,
        target_omit: Option<&raster::Transformer>,
        buf: &mut Vec<Coord>,
        mut pace: impl FnMut(usize) -> bool,
    ) -> RingSideScan {
        let mut scan = RingSideScan::default();
        if !self.ring_side_scan_applies() {
            return scan;
        }
        // Resolved lazily on the first non-empty ring so layers or selections with no rings never
        // fail on an unconvertible coordinate system.
        let mut from: Option<Option<raster::Transformer>> = None;
        for geometry in geometries {
            if pace(RING_SIDE_FEATURE_OVERHEAD) {
                scan.stop = Some(RingSideStop::Cancelled);
                return scan;
            }
            let Some(geometry) = geometry else { continue };
            let Geometry::Polygon(polygons) = geometry.borrow() else { continue };
            let (mut changing, mut unchecked, mut omitted) = (0usize, 0usize, false);
            // Once one ring of a feature makes its whole feature omitted, its other rings needn't
            // be read.
            'rings: for rings in polygons {
                for (n, ring) in rings.iter().enumerate() {
                    if pace(ring.len().saturating_add(RING_SIDE_OVERHEAD)) {
                        ring_side_stop(&mut scan, rule, changing, unchecked, RingSideStop::Cancelled);
                        return scan;
                    }
                    if ring.is_empty() {
                        continue;
                    }
                    let tf = match &from {
                        Some(tf) => tf.as_ref(),
                        None => match self.ring_side_conversion() {
                            Ok(tf) => from.insert(tf).as_ref(),
                            Err((held, why)) => {
                                ring_side_stop(&mut scan, rule, changing, unchecked, RingSideStop::Unconverted { held, why });
                                return scan;
                            }
                        },
                    };
                    match ring_side_read(tf, target_omit, buf, ring, n > 0, rule) {
                        Ok(RingRead::Changes) => changing += 1,
                        Ok(RingRead::Same) => {}
                        Ok(RingRead::Unchecked) => unchecked += 1,
                        Ok(RingRead::Omitted) => {
                            omitted = true;
                            break 'rings;
                        }
                        Err(stop) => {
                            ring_side_stop(&mut scan, rule, changing, unchecked, stop);
                            return scan;
                        }
                    }
                }
            }
            if rule == RingSideRule::WholeFeature && omitted {
                scan.omitted += 1;
            } else {
                scan.changing += changing;
                scan.unchecked += unchecked;
            }
        }
        scan
    }

    /// Holds a dataset made in longitude/latitude from another (a command's output: a route,
    /// simulated points, annotation) as that one is: in `held`, the system it holds its
    /// coordinates in ([`Dataset::coord_crs`]), with `crs`, the one it was read in, which exports
    /// use by default. Refused as [`Dataset::hold_in`] is, leaving it as it was: in
    /// longitude/latitude with no system of its own, so Define Projection never takes its numbers
    /// for another system's.
    pub fn hold_as(&mut self, held: raster::Crs, crs: Option<raster::Crs>) -> std::result::Result<(), String> {
        self.hold_in(held)?;
        self.crs = crs;
        Ok(())
    }

    /// Converts its geometry into `crs` and holds it there ([`Dataset::held_in`]); a missing
    /// coordinate (NaN, infinite) stays as it is. Its heights in a vertical system keep
    /// their numbers, and those above the ellipsoid are above the ellipsoid of `crs`'s datum then;
    /// a datum shift takes each place at a height it says the system of ([`Dataset::crs_block`]).
    /// Refused, naming the first feature, when its system can't be converted to `crs` or one of its
    /// places can't be held there (in Web Mercator, one past 85.05°, which it would hold at 85.05°); and
    /// for a window onto a source read in place, whose rows are read again in longitude/latitude.
    /// Nothing changes then.
    pub fn hold_in(&mut self, crs: raster::Crs) -> std::result::Result<(), String> {
        if self.windowed && crs != self.held_in {
            return Err(format!("{}: a layer read in place is held as its source is read", self.name));
        }
        // A local engineering drawing has no place on the globe, nor a georeferenced layer in it
        // (#1971); a layer with no places yet has none to move, and simply takes the system.
        if self.held_in.engineering_mismatch(crs).is_some() {
            self.engineering_line(crs)?;
            self.held_in = crs;
            return Ok(());
        }
        let to = self.conversion_to(crs)?;
        if !to.is_identity() {
            let lonlat = self.lonlat_conversion()?;
            let past = |g: &Geometry| {
                let mut past = false;
                if crs == raster::Crs::WebMercator {
                    g.for_each_coord(|c| past |= c.is_finite() && lonlat.point(c).is_some_and(|l| l.y.abs() > rustgis_geom::MAX_LAT));
                }
                past
            };
            let (at_heights, heights_move) = (to.heights(), self.heights_move_to(crs));
            let held = |g: &Geometry| (!past(g)).then(|| convert_keeping_missing(&to, g, &HeldPlaces::default())).flatten();
            // Each place is converted once, and what goes in is what was checked (a second pass
            // could convert otherwise, as grids arriving meanwhile change the operations): the
            // converted geometries are kept beside the rows, then put in their place, so a refusal
            // or a Cancel changes nothing. Only geometry is kept twice meanwhile, never the
            // attributes, and rows no one else holds aren't copied.
            let mut converted = Vec::with_capacity(self.features.len());
            // The heights that change with it, by their row: none but above another ellipsoid.
            let mut moved = Vec::new();
            for (i, f) in self.features.rows().enumerate() {
                stop_when_asked(i)?;
                converted.push(match f.geometry() {
                    Some(g) => {
                        let zm = f.zm();
                        let placed = match at_heights.zip(zm.as_deref()).and_then(|(to, zm)| Some((to, zm, zm.z()?))) {
                            Some((to, zm, z)) if !past(&g) => to.geometry(&g, z).ok().and_then(|(g, z)| {
                                if heights_move {
                                    moved.push((i, zm.with_heights(z)?));
                                }
                                Some(g)
                            }),
                            _ => held(&g),
                        };
                        Some(placed.ok_or_else(|| {
                            let what = if heights_move { "place or a height" } else { "place" };
                            format!("{}: feature {} has a {what} that can't be held in {}", self.name, f.id(), crs.label())
                        })?)
                    }
                    None => None,
                });
            }
            let mut converted = converted.into_iter();
            // By row, in order: each run takes the heights of its own rows.
            let mut moved = moved.into_iter().peekable();
            let Ok(()) = self.features.try_geometry_runs(|rows, start| {
                for f in rows.iter_mut() {
                    f.geometry = converted.next().flatten();
                }
                while let Some((i, zm)) = moved.next_if(|(i, _)| *i < start.saturating_add(rows.len())) {
                    if let Some(f) = i.checked_sub(start).and_then(|i| rows.get_mut(i)) {
                        f.zm = Some(Box::new(zm));
                    }
                }
                Ok::<(), std::convert::Infallible>(())
            });
        }
        self.held_in = crs;
        Ok(())
    }

    /// One of its geometries in longitude/latitude, the space edits work in (a vertex dragged to a
    /// place, a move on the ground): borrowed as it is while its coordinates are
    /// longitude/latitude ([`Dataset::coord_crs`]). A missing coordinate (NaN, infinite) stays as
    /// it is, for the edit to judge; refused,
    /// naming its system, when its system can't be converted or one of its places can't be.
    /// On a map that draws it straight into its own system ([`Dataset::shown_in`]), as that map
    /// shows it ([`Dataset::shown_conversion`]).
    pub fn geometry_to_lonlat<'a>(&self, g: &'a Geometry) -> std::result::Result<Cow<'a, Geometry>, String> {
        Self::geometry_to_lonlat_by(&self.shown_conversion()?, g)
    }

    /// What a whole read of a source says of the features it kept as the source holds them
    /// ([`source::Reproject::place`]): how many have a place that can't be given in
    /// longitude/latitude, and whether those that convert come out beyond it, as a file read
    /// whole says them (#2032 C2f-4b). One pass, each place converted to be checked and none kept
    /// but the layer's box in longitude/latitude ([`Features::keep_lonlat_extent`]), so its extent
    /// and the Web Mercator notice don't convert them again; looking at Cancel every 256 features;
    /// nothing while its coordinates are longitude/latitude or its system can't be converted (the
    /// map says that).
    pub fn kept_unplaced_notes(&self) -> std::result::Result<Vec<loss::Note>, String> {
        // A count, none kept: not a missing grid's loss ([`raster::Reprojection::unnoted`]).
        let Ok(to) = self.lonlat_conversion().map(raster::Reprojection::unnoted) else { return Ok(Vec::new()) };
        if to.is_identity() {
            return Ok(Vec::new());
        }
        let generation = raster::crs::grid_generation();
        let places = ReadPlaces::of(&self.features, &to)?;
        // The pass converted every place: the layer's box comes from it, not from another.
        self.features.keep_lonlat_extent(self.coord_crs(), generation, places.all);
        Ok(places.notes(self.coord_crs()).collect())
    }

    /// What [`Dataset::kept_unplaced_notes`] counts of its places, for a read in pieces to add up
    /// and say once ([`ReadPlaces::add`]): `None` while its coordinates are longitude/latitude or
    /// its system can't be converted, where that says nothing either.
    pub(crate) fn unplaced_places(&self) -> std::result::Result<Option<ReadPlaces>, String> {
        let Ok(to) = self.lonlat_conversion().map(raster::Reprojection::unnoted) else { return Ok(None) };
        if to.is_identity() {
            return Ok(None);
        }
        ReadPlaces::of(&self.features, &to).map(Some)
    }

    /// [`Dataset::geometry_to_lonlat`] of `g`, feature `id`'s geometry, for an edit of that one
    /// feature: refused naming the layer and the feature when one of its places can't be given in
    /// longitude/latitude, so it can't be edited there.
    pub fn feature_to_lonlat<'a>(&self, id: u64, g: &'a Geometry) -> std::result::Result<Cow<'a, Geometry>, String> {
        let to = self.shown_conversion()?;
        Self::converted_to_lonlat(&to, g).ok_or_else(|| {
            format!(
                "{}: feature {id} has a place in {} that can't be given in longitude/latitude, so it can't be edited there",
                self.name,
                to.source().label()
            )
        })
    }

    /// [`Dataset::geometry_to_lonlat`] by `to`, its [`Dataset::lonlat_conversion`] made once for
    /// many geometries: refused, naming its system, when one of the geometry's places can't be
    /// converted.
    pub fn geometry_to_lonlat_by<'a>(to: &raster::Reprojection, g: &'a Geometry) -> std::result::Result<Cow<'a, Geometry>, String> {
        Self::converted_to_lonlat(to, g).ok_or_else(|| unplaced_in_lonlat(to))
    }

    /// One of its geometries in longitude/latitude by `to`, its [`Dataset::lonlat_conversion`]
    /// made once for many geometries (as a frame draws them), as [`Dataset::geometry_to_lonlat`]
    /// converts it: borrowed when `to` is the identity, a missing coordinate kept, `None` when one
    /// of its places can't be converted.
    pub fn converted_to_lonlat<'a>(to: &raster::Reprojection, g: &'a Geometry) -> Option<Cow<'a, Geometry>> {
        if to.is_identity() {
            return Some(Cow::Borrowed(g));
        }
        convert_keeping_missing(to, g, &HeldPlaces::default()).map(Cow::Owned)
    }

    /// [`Dataset::converted_to_lonlat`] of a geometry to be measured there. A ring that loops around
    /// a pole is measured with its edges straight in longitude and latitude ([`rustgis_geom::pole_loop`]),
    /// so one from a projected system gets more points along the straight edges it has there: a
    /// square centred on the pole of EPSG:3413 would otherwise measure half as much again (#5280).
    /// Any other geometry is as that gives it.
    pub fn converted_for_measure<'a>(to: &raster::Reprojection, g: &'a Geometry) -> Option<Cow<'a, Geometry>> {
        let mut out = Self::converted_to_lonlat(to, g)?;
        // Straight in longitude and latitude already, and across ±180° the short way.
        if to.is_identity() || to.source().is_geographic() {
            return Some(out);
        }
        let turned = match out.as_ref() {
            Geometry::Polygon(polys) => {
                polys.iter().flatten().filter(|r| rustgis_geom::ring_pole_turns(r) != 0).map(|r| degrees_turned(r)).sum()
            }
            _ => 0.0,
        };
        if turned > 0.0
            && let (Geometry::Polygon(own), Geometry::Polygon(polys)) = (g, out.to_mut())
        {
            let step = LOOP_EDGE_STEP.max(turned / MAX_LOOP_POINTS as f64);
            for (own, ring) in own.iter().flatten().zip(polys.iter_mut().flatten()) {
                if rustgis_geom::ring_pole_turns(ring) != 0 {
                    *ring = pole_loop_with_edges(to, own, ring, step);
                }
            }
        }
        Some(out)
    }

    /// [`Dataset::converted_for_measure`] of a row's geometry as [`RowRef::geometry`] gives it: one
    /// borrowed from the layer stays borrowed where that conversion keeps it, and one built for the
    /// row is kept rather than copied.
    pub fn converted_row_for_measure<'a>(to: &raster::Reprojection, g: Cow<'a, Geometry>) -> Option<Cow<'a, Geometry>> {
        match g {
            Cow::Borrowed(g) => Self::converted_for_measure(to, g),
            Cow::Owned(g) => {
                let converted = match Self::converted_for_measure(to, &g)? {
                    Cow::Owned(converted) => Some(converted),
                    Cow::Borrowed(_) => None,
                };
                Some(Cow::Owned(converted.unwrap_or(g)))
            }
        }
    }

    /// [`Dataset::converted_to_lonlat`] of a row's geometry as [`RowRef::geometry`] gives it: the
    /// same geometry when `to` is the identity, so one borrowed from the layer stays borrowed.
    pub fn converted_row_to_lonlat<'a>(to: &raster::Reprojection, g: Cow<'a, Geometry>) -> Option<Cow<'a, Geometry>> {
        if to.is_identity() {
            return Some(g);
        }
        convert_keeping_missing(to, &g, &HeldPlaces::default()).map(Cow::Owned)
    }

    /// An edited geometry in longitude/latitude, written back in its own coordinates
    /// ([`Dataset::coord_crs`]): as it is while they are longitude/latitude. A missing coordinate
    /// stays as it is; refused, naming its system, when one of its places can't be held there. On
    /// a map that draws it straight into its own system ([`Dataset::shown_in`]), from
    /// longitude/latitude as that map shows them ([`Dataset::shown_conversion`]). A place reading
    /// exactly as a held one in longitude/latitude ([`Dataset::hold_places`]) is written as it is
    /// held, not converted back. An edit then moves only what it moved: the places
    /// it left, or snapped to, stay exactly as stored, whatever a round trip through
    /// longitude/latitude would do to them (about a nanometre in UTM, but up to metres where a
    /// projection's inverse is approximate, as Robinson's is).
    pub fn edit_from_lonlat(&self, g: Geometry, held: &HeldPlaces) -> std::result::Result<Geometry, String> {
        Self::edit_from_lonlat_by(&self.shown_from_lonlat()?, g, held)
    }

    /// [`Dataset::edit_from_lonlat`] by `to`, a conversion into its own coordinates: exact through
    /// WGS 84 (`Crs::LonLat.to(coord_crs)`) for places that come from data rather than a map, such
    /// as a tool's results ([`Dataset::results_from_lonlat`]) or a photo's position, or from
    /// another system for pasted features. A place past 85.05° is refused when `to` is from
    /// longitude/latitude into Web Mercator.
    pub fn edit_from_lonlat_by(to: &raster::Reprojection, g: Geometry, held: &HeldPlaces) -> std::result::Result<Geometry, String> {
        if to.is_identity() {
            return Ok(g);
        }
        edit_into_own(to, &g, held).ok_or_else(|| format!("the edit reaches a place {} can't hold", to.target().label()))
    }

    /// Whether an edit's places, given in longitude/latitude, are written as they are, with
    /// nothing to hold ([`Dataset::hold_places`]): its coordinates are longitude/latitude.
    pub fn edits_in_lonlat(&self) -> bool {
        self.lonlat_conversion().is_ok_and(|to| to.is_identity())
    }

    /// Adds the places of `g`, a geometry in its coordinates (or in a dataset's of the same
    /// system), to `held`, each by how it reads in longitude/latitude, for an edit to keep
    /// ([`Dataset::edit_from_lonlat`]): those `within` a box in its coordinates, or all. Nothing
    /// while its coordinates are longitude/latitude; a place that can't be converted adds nothing.
    pub fn hold_places(&self, g: &Geometry, within: Option<&Extent>, held: &mut HeldPlaces) {
        if let Ok(to) = self.shown_conversion() {
            Self::hold_places_by(&to, g, within, held);
        }
    }

    /// [`Dataset::hold_places`], each place read in longitude/latitude by `to`.
    fn hold_places_by(to: &raster::Reprojection, g: &Geometry, within: Option<&Extent>, held: &mut HeldPlaces) {
        if !to.is_identity() {
            held.add(to, g, within);
        }
    }

    /// The map system its places are shown through ([`Dataset::shown_in`]), when the map draws it
    /// there by a direct operation: `None` when it is shown on no such map, is in that system
    /// itself or in longitude/latitude, or there is no direct operation between the two (the way
    /// through WGS 84 then gives what the map draws).
    pub fn shown_through(&self) -> Option<raster::Crs> {
        let (own, map) = (self.coord_crs(), self.shown_in?);
        let plain = |c: raster::Crs| matches!(c, raster::Crs::LonLat | raster::Crs::WebMercator);
        (own != map && !plain(own) && !plain(map) && own.to(map).is_ok_and(|t| t.is_direct())).then_some(map)
    }

    /// The conversion of its own coordinates to longitude/latitude for edits and drawing: as the
    /// map it is shown on gives them ([`Dataset::shown_in`]: into the map's system by the direct
    /// operation the map draws it with, then by the map's own inverse), else
    /// [`Dataset::lonlat_conversion`]. Analysis and exports take [`Dataset::lonlat_conversion`],
    /// which doesn't depend on a map.
    pub fn shown_conversion(&self) -> std::result::Result<raster::Reprojection, String> {
        match self.shown_through() {
            Some(map) => self.coord_crs().to_via(map, raster::Crs::LonLat),
            None => self.drawn_conversion(),
        }
    }

    /// [`Dataset::shown_conversion`] the other way: longitude/latitude into its own coordinates.
    pub fn shown_from_lonlat(&self) -> std::result::Result<raster::Reprojection, String> {
        match self.shown_through() {
            Some(map) => raster::Crs::LonLat.to_via(map, self.coord_crs()),
            None => raster::Crs::LonLat.to(self.coord_crs()),
        }
    }

    /// How many of its values a saved project holds as null, not as they are: numbers that aren't
    /// finite (NaN, infinity), which JSON can't write ([`Value`]'s `Serialize`). Zero for a window
    /// onto a source, whose rows aren't saved.
    pub fn unsaved_numbers(&self) -> usize {
        if self.windowed {
            return 0;
        }
        self.features.rows().flat_map(RowRef::values).filter(|v| v.is_non_finite()).count()
    }

    /// How many of its features have a coordinate that isn't a number (NaN, infinity), which a
    /// saved project would hold as null and couldn't open again ([`Geometry::is_finite`], #1985).
    /// Zero for a window onto a source, whose rows aren't saved.
    pub fn unsaved_coordinates(&self) -> usize {
        if self.windowed {
            return 0;
        }
        self.features.rows().filter(|r| r.geometry().is_some_and(|g| !g.is_finite())).count()
    }

    /// Whether a saved project holds heights or measures of its features' vertices
    /// ([`Feature`]'s `z` and `m`). Not for a window onto a source, whose rows aren't saved.
    pub fn saves_zm(&self) -> bool {
        !self.windowed && self.features.any_zm()
    }

    /// Records the vertical system of heights just read ([`Dataset::crs_block`]), once the features
    /// and their system are set: `given` by the file's definition, else what its code says (the
    /// vertical part of `EPSG:7415`, the ellipsoid for `EPSG:4979`), else unknown.
    /// Nothing is recorded in a geographic 3D system with no conversion to WGS 84 (`EPSG:4480`): its
    /// code still says the heights are above its ellipsoid. Nor for features none of which has a
    /// height, so a project of them opens in older releases as it did. A dataset with no features
    /// (what a piece of a source looks like, for an export in pieces) keeps the one `given`.
    pub fn record_vertical(&mut self, given: Option<crs_block::CrsBlock>) {
        if !self.features.rows().any(has_height) {
            self.crs_block = given.filter(|_| self.features.is_empty());
            return;
        }
        self.crs_block = given.or_else(|| {
            let own = self.crs.unwrap_or(self.held_in);
            let by_code = crs_block::CrsBlock::of_code(u32::from(own.epsg()));
            // The code still says it where it isn't recorded; a geocentric Z is no height.
            let above_own = by_code.as_ref().is_some_and(crs_block::CrsBlock::is_ellipsoidal) && self.held_in_datum_of(own);
            if own.is_geocentric() || above_own {
                return raster::heights::said_by_code(own);
            }
            Some(by_code.filter(|block| !block.is_ellipsoidal()).unwrap_or_else(crs_block::CrsBlock::unknown))
        });
    }

    /// Whether its coordinates are in the datum of `own`, the system it was read from.
    fn held_in_datum_of(&self, own: raster::Crs) -> bool {
        own == self.held_in || own.geographic_code().is_some_and(|datum| Some(datum) == self.held_in.geographic_code())
    }
}

impl Serialize for Dataset {
    /// Saves CRS recovery and dropped Z/M state with the dataset, but omits disposable streamed rows.
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = s.serialize_struct("Dataset", 12)?;
        st.serialize_field("name", &self.name)?;
        st.serialize_field("geometry_type", &self.geometry_type)?;
        st.serialize_field("fields", &self.fields)?;
        let none: &[Feature] = &[];
        // In the system it holds them in, exactly, as it reads them back (`held_in`, below).
        if self.windowed {
            st.serialize_field("features", none)?;
        } else {
            st.serialize_field("features", &self.features)?;
        }
        st.serialize_field("source", &self.source)?;
        if let Some(encoding) = &self.dbf_encoding {
            st.serialize_field("dbf_encoding", encoding)?;
        } else {
            st.skip_field("dbf_encoding")?;
        }
        if let Some(crs) = &self.crs {
            st.serialize_field("crs", crs)?;
        } else {
            st.skip_field("crs")?;
        }
        if self.crs_incomplete {
            st.serialize_field("crs_incomplete", &true)?;
        } else {
            st.skip_field("crs_incomplete")?;
        }
        if self.zm_dropped {
            st.serialize_field("zm_dropped", &true)?;
        } else {
            st.skip_field("zm_dropped")?;
        }
        // Absent for longitude/latitude, as every release saved a dataset before.
        if self.held_in != raster::Crs::LonLat && !self.windowed {
            st.serialize_field("held_in", &self.held_in)?;
        } else {
            st.skip_field("held_in")?;
        }
        match &self.crs_block {
            // A window onto a source keeps it too: no reader gives it again.
            Some(block) => st.serialize_field("crs_block", block)?,
            None => st.skip_field("crs_block")?,
        }
        // Kept for a window onto a source too: it says how its rings are read, wherever they are.
        if self.polygon_on_left {
            st.serialize_field("polygon_on_left", &true)?;
        } else {
            st.skip_field("polygon_on_left")?;
        }
        st.end()
    }
}

/// What a reader skipped.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReadReport {
    /// Features left out, or kept without the geometry that couldn't be read (as GML keeps
    /// them); the messages say which.
    pub skipped: usize,
    /// What the read says, each loss with its code ([`loss::Note`]).
    pub messages: loss::Notes,
    /// The files read and the rows read from them, when the read recorded them
    /// ([`sync::FileSync::around`]): what a layer kept in the project compares with its source
    /// before writing edits back.
    pub synced: Option<sync::Synced>,
    /// What a read of a source says of values in date fields that weren't dates
    /// ([`source::unread_dates_note`]), also in `messages`: for a caller that says only this.
    pub unread_dates: Option<loss::Note>,
    /// What it says of date-times it rounded to the microsecond ([`source::rounded_dates_note`]),
    /// also in `messages`.
    pub rounded_dates: Option<loss::Note>,
    /// The extrusion the reader suggests for the layer (a city model's volumes): applied when the
    /// layer is added, and only then; a reload keeps the layer's own.
    pub extrusion: Option<SuggestedExtrusion>,
    /// A zip's table read with `CsvOptions::columns_optional` that lacked a column named (`x`, `y` or
    /// `WKT`, and its name): read without the columns given. Not in `messages`: the zip reader takes it
    /// and says it once for all its tables.
    pub columns_lacking: Option<Box<(&'static str, String)>>,
    /// What a read that gives each geometry type its own layer moved out of the dataset: a dataset
    /// for each other type ([`source::split::materialize`]). Empty for any other read.
    pub split: Vec<Dataset>,
    /// What this layer says when it is taken without the file's others, for a reader that says the
    /// losses of the whole file with its first layer (GPX, KML, GeoRSS): its own losses, and those
    /// no layer the file gives holds. `None` when `messages` and `skipped` are that already.
    pub alone: Option<Box<ReadReport>>,
}

/// An extrusion a reader suggests for a layer of polygons: heights from one field, on a base from
/// another.
#[derive(Clone, Debug, PartialEq)]
pub struct SuggestedExtrusion {
    pub height_field: String,
    pub base_field: String,
}

/// What a read says when it drops Z or M values (see [`Dataset::zm_dropped`]): from `features` of
/// them when counted, else from the source as a whole.
pub fn zm_note(features: Option<u64>) -> String {
    let what = match features {
        Some(1) => "1 feature had Z or M values (heights or measures), which were".to_string(),
        Some(n) => format!("{n} features had Z or M values (heights or measures), which were"),
        None => "its Z or M values (heights or measures) were".to_string(),
    };
    format!("{what} dropped: they are read in x and y only, so exports won't have them")
}

/// What an export of `layers` says when any lost Z or M values on import, or `None`: one notice,
/// naming them (the first few) and counting them. `target` names what was written (a file, or the
/// text returned).
pub fn zm_export_note<'a>(layers: impl IntoIterator<Item = &'a Dataset>, target: &str) -> Option<loss::Note> {
    let names: Vec<&str> = layers.into_iter().filter(|ds| ds.zm_dropped).map(|ds| ds.name.as_str()).collect();
    let text = match names.as_slice() {
        [] => return None,
        [one] => format!("{target}: its geometry lacks the Z or M values that were dropped when {one} was read"),
        _ => format!("{target}: its geometry lacks the Z or M values of {} that were dropped when they were read", layer_list(&names)),
    };
    Some(loss::Note::loss(loss::LossCode::DroppedZm, text))
}

/// Which of the heights (Z) and measures (M) of its vertices a written feature holds beside its
/// places in x and y. A writer that doesn't say holds neither, so what it leaves out is told
/// ([`zm_left_out_note`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ZmHeld {
    #[default]
    Neither,
    /// GeoJSON's: a position's third number is a height, and nothing in it is a measure
    /// (RFC 7946 §3.1.1). A vertex without a height has two numbers.
    Heights,
    /// KML and KMZ: optional absolute heights in metres above EGM96.
    Kml,
    /// GPX: optional elevations in metres. Polygon holes aren't written.
    Gpx,
    /// Heights alone, NaN at a vertex without one: GeoParquet 1.1's.
    HeightsOrNan,
    /// Both, so nothing is left out; or what is left out is counted elsewhere.
    Both,
    /// Both, with no place for the vertical system of the heights beside the horizontal one: a
    /// Shapefile's, whose `.prj` names one system.
    BothInOneSystem,
}

impl ZmHeld {
    /// What a file of the extension or text format `format` holds as RustGIS writes it.
    pub fn of(format: &str) -> ZmHeld {
        match format.to_ascii_lowercase().as_str() {
            // A GeoParquet as written by default, 1.1 ([`source::parquet::ParquetLayout::zm_held`]).
            "parquet" | "geoparquet" => ZmHeld::HeightsOrNan,
            "geojson" | "json" => ZmHeld::Heights,
            "kml" | "kmz" => ZmHeld::Kml,
            "gpx" => ZmHeld::Gpx,
            "gpkg" | "fgb" => ZmHeld::Both,
            "shp" | "zip" | "wkt" => ZmHeld::BothInOneSystem,
            _ => ZmHeld::Neither,
        }
    }

    /// How many of `rows` have a height or measure that writing them leaves out, a missing one
    /// (NaN) not counted.
    pub fn left_out<'a>(self, rows: impl IntoIterator<Item = RowRef<'a>>) -> usize {
        if matches!(self, ZmHeld::Both | ZmHeld::BothInOneSystem) {
            return 0;
        }
        rows.into_iter().filter(|row| self.leaves_out_lists(row.zm_lists())).count()
    }

    /// Whether writing `zm` leaves out some of it: a value, not the lack of one (NaN).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn leaves_out(self, zm: &Zm) -> bool {
        self.leaves_out_lists((zm.z(), zm.m()))
    }

    fn leaves_out_lists(self, (z, m): (Option<&[f64]>, Option<&[f64]>)) -> bool {
        let any = |values: Option<&[f64]>| values.is_some_and(|v| v.iter().any(|v| !v.is_nan()));
        match self {
            ZmHeld::Neither => any(z) || any(m),
            ZmHeld::Heights | ZmHeld::Kml | ZmHeld::Gpx | ZmHeld::HeightsOrNan => any(m),
            ZmHeld::Both | ZmHeld::BothInOneSystem => false,
        }
    }

    /// Whether `zm` mixes a height with missing heights in a format that writes two- and
    /// three-number tuples together.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn is_height_in_part(self, zm: &Zm) -> bool {
        matches!(self, ZmHeld::Heights | ZmHeld::Kml) && mixed_heights(zm.z())
    }

    /// How many of `rows` use both two- and three-number tuples.
    pub(crate) fn heights_in_part<'a>(self, rows: impl IntoIterator<Item = RowRef<'a>>) -> usize {
        if !matches!(self, ZmHeld::Heights | ZmHeld::Kml) {
            return 0;
        }
        rows.into_iter().filter(|row| mixed_heights(row.zm_lists().0)).count()
    }

    pub(crate) fn writes_height(self, row: RowRef<'_>) -> bool {
        match self {
            ZmHeld::Neither => false,
            ZmHeld::Gpx => {
                let Some(z) = row.zm_lists().0 else { return false };
                if row.kind() != Some(GeometryType::Polygon) {
                    return row.has_geometry() && any_xml_height(Some(z));
                }
                match row.geometry().as_deref() {
                    Some(Geometry::Polygon(polys)) => interop::gpx_rings(polys, Some(z)).any(|(outer, _, z)| outer && any_xml_height(z)),
                    _ => false,
                }
            }
            _ => has_height(row),
        }
    }

    /// XML export changes x and y to longitude/latitude and writes the height numbers as held.
    pub(crate) fn writes_heights_as_held(self) -> bool {
        matches!(self, ZmHeld::Kml | ZmHeld::Gpx)
    }
}

fn mixed_heights(z: Option<&[f64]>) -> bool {
    z.is_some_and(|z| z.iter().any(|v| v.is_nan()) && z.iter().any(|v| !v.is_nan()))
}

fn any_xml_height(z: Option<&[f64]>) -> bool {
    z.is_some_and(|z| z.iter().any(|z| z.is_finite()))
}

/// Whether the row has a height at any vertex, 0 included: one of NaN is the lack of one.
pub fn has_height(row: RowRef<'_>) -> bool {
    row.zm_lists().0.is_some_and(|z| z.iter().any(|z| !z.is_nan()))
}

/// What a system EPSG has says of the heights in it.
enum HeightsIn {
    /// They are in the vertical system of a compound system (`EPSG:7415`).
    System(crs_block::CrsBlock),
    /// They are above the ellipsoid of a geographic 3D system (`EPSG:4979`), given by its code.
    Ellipsoid(u32),
    /// They are above the ellipsoid of a layer's own datum ([`crs_block::CrsBlock::ellipsoidal`]),
    /// not known to be the one of WGS 84, with that datum's 2D geographic EPSG code when known.
    OwnEllipsoid(Option<u32>),
}

impl HeightsIn {
    /// `None` for a system in x and y alone, or without an EPSG code.
    fn of_epsg(code: u32) -> Option<Self> {
        crs_block::CrsBlock::of_epsg(code).map(HeightsIn::System).or_else(|| {
            terrio_crs::SpatialRef::from_epsg(code).is_ok_and(|system| system.has_height()).then_some(HeightsIn::Ellipsoid(code))
        })
    }

    /// Above the ellipsoid of the datum of `crs`: the one of EPSG:4979 where that is WGS 84.
    fn above_ellipsoid_of(crs: raster::Crs) -> Self {
        match crs.geographic_code() {
            Some(4326) => HeightsIn::Ellipsoid(4979),
            datum => HeightsIn::OwnEllipsoid(datum),
        }
    }

    /// What the heights of `layer` are in once written in `crs`, `None` when that isn't known: those in
    /// a vertical system keep it, and those above the ellipsoid are above that of `crs`'s datum by then
    /// ([`Dataset::heights_to`]).
    fn written_from(layer: &Dataset, crs: raster::Crs) -> Option<Self> {
        match &layer.crs_block {
            Some(block) if *block == crs_block::CrsBlock::unknown() => None,
            Some(block) if block.is_ellipsoidal() => Some(HeightsIn::above_ellipsoid_of(crs)),
            Some(block) => Some(HeightsIn::System(block.clone())),
            None => HeightsIn::of_epsg(u32::from(layer.crs.unwrap_or(layer.held_in).epsg())),
        }
    }

    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (HeightsIn::System(a), HeightsIn::System(b)) => a.same_system(b),
            (HeightsIn::Ellipsoid(a), HeightsIn::Ellipsoid(b)) => a == b,
            (HeightsIn::OwnEllipsoid(Some(datum)), HeightsIn::Ellipsoid(code))
            | (HeightsIn::Ellipsoid(code), HeightsIn::OwnEllipsoid(Some(datum))) => terrio_crs::SpatialRef::from_epsg(*code)
                .ok()
                .is_some_and(|system| !system.is_geocentric() && system.geographic_code() == Some(*datum)),
            // `OwnEllipsoid` comes only from `own`, never from `named`, so two `OwnEllipsoid`
            // values aren't compared here.
            _ => false,
        }
    }

    /// `'NAVD88 height'`, or `heights above the ellipsoid of EPSG:4979`.
    fn label(&self) -> String {
        match self {
            HeightsIn::System(block) => match block.name() {
                Some(name) => format!("'{}'", raster::wkt::clip(name)),
                None => "one this version can't read".into(),
            },
            HeightsIn::Ellipsoid(code) => format!("heights above the ellipsoid of EPSG:{code}"),
            HeightsIn::OwnEllipsoid(_) => "heights above the ellipsoid of its own datum".into(),
        }
    }
}

/// What writing `n` features of `layer` with heights to `target`, in `crs`, says of their vertical
/// system. Heights in a vertical system aren't converted; those above the ellipsoid are above that
/// of `crs`'s datum by then ([`Dataset::heights_to`]). A format that can hold a vertical system (`held`)
/// is written with the layer's own beside `crs`, so nothing is lost. It is lost, and said, in GeoJSON
/// and in a system it can't be written beside, unless `crs` gives the same. Where `crs` gives another,
/// or the layer doesn't know its own, the heights written aren't in the one the file names. `None`
/// without heights written, and where neither says anything of them. KML and GPX always write
/// the original height numbers.
pub fn vertical_left_out_of(layer: &Dataset, n: usize, target: &str, crs: raster::Crs, held: ZmHeld) -> Option<loss::Note> {
    match held {
        ZmHeld::Neither => None,
        ZmHeld::Kml | ZmHeld::Gpx => xml_vertical_lost(layer, n, target, held),
        ZmHeld::Heights => vertical_lost(layer, n, target, crs, VerticalPlace::Wgs84),
        ZmHeld::HeightsOrNan | ZmHeld::Both => vertical_lost(layer, n, target, crs, VerticalPlace::Beside),
        ZmHeld::BothInOneSystem => vertical_lost(layer, n, target, crs, VerticalPlace::Code),
    }
}

/// KML declares EGM96 for absolute altitudes. GPX gives only the unit. Neither writer
/// converts the height numbers, so say what a reader will take them to be.
fn xml_vertical_lost(layer: &Dataset, n: usize, target: &str, held: ZmHeld) -> Option<loss::Note> {
    if n == 0 {
        return None;
    }
    let own = HeightsIn::written_from(layer, layer.coord_crs());
    let written_in = if held == ZmHeld::Kml {
        if let Some(known) = own.as_ref()
            && HeightsIn::of_epsg(5773).is_some_and(|egm96| known.same(&egm96))
        {
            return None;
        }
        "KML absolute altitudes are read as metres above EGM96"
    } else {
        "GPX elevations are read as metres, and GPX does not record a vertical system"
    };
    let system = own.map_or_else(|| "unknown".into(), |own| own.label());
    Some(loss::Note::loss(
        loss::LossCode::DroppedVerticalCrs,
        format!("{target}: the heights of {} are written as held. Their vertical system is {system}. {written_in}", layer.name),
    ))
}

/// [`vertical_left_out_of`] for a database table, whose geometry has the code of `crs` and no place
/// for a vertical system beside it.
pub fn vertical_left_out_of_table(layer: &Dataset, n: usize, table: &str, crs: raster::Crs) -> Option<loss::Note> {
    vertical_lost(layer, n, table, crs, VerticalPlace::Code)
}

/// Where what is written says the vertical system of its heights.
#[derive(Clone, Copy, PartialEq)]
enum VerticalPlace {
    /// Beside the horizontal system ([`file_crs::FileCrs`]).
    Beside,
    /// In the code of its system alone (`EPSG:7415`).
    Code,
    /// Nowhere: GeoJSON's heights are above the ellipsoid of WGS 84 (RFC 7946 §4).
    Wgs84,
}

/// Whether `crs` names a vertical system (`EPSG:7415`) or an ellipsoid (`EPSG:4979`) that the heights
/// of `layer` written in it aren't in, or aren't known to be in.
pub(crate) fn names_other_heights(layer: &Dataset, crs: raster::Crs) -> bool {
    HeightsIn::of_epsg(u32::from(crs.epsg())).is_some_and(|named| HeightsIn::written_from(layer, crs).is_none_or(|own| !own.same(&named)))
}

fn vertical_lost(layer: &Dataset, n: usize, target: &str, crs: raster::Crs, place: VerticalPlace) -> Option<loss::Note> {
    if n == 0 {
        return None;
    }
    let named = HeightsIn::of_epsg(u32::from(crs.epsg()));
    let text = match (HeightsIn::written_from(layer, crs), named) {
        (None, None) => return None,
        (Some(own), Some(named)) if own.same(&named) => return None,
        (Some(HeightsIn::System(own)), None) if place == VerticalPlace::Beside && file_crs::FileCrs::of(layer, crs).says(&own) => {
            return None;
        }
        (Some(HeightsIn::Ellipsoid(4979)), None) if place == VerticalPlace::Wgs84 => return None,
        (Some(own), None) => format!(
            "{target}: the vertical system of the heights of {} ({}) isn't written: the file doesn't say what they are in",
            layer.name,
            own.label()
        ),
        (own, Some(named)) => format!(
            "{target}: the heights of {} are written as they are, not converted: their vertical system is {}, and the one of EPSG:{}, which it is written in, is {}",
            layer.name,
            own.map_or_else(|| "not known".into(), |own| own.label()),
            crs.epsg(),
            named.label()
        ),
    };
    Some(loss::Note::loss(loss::LossCode::DroppedVerticalCrs, text))
}

/// What writing `n` features of `whose` to GeoJSON or KML `target` with heights at some of their vertices
/// only says ([`ZmHeld::heights_in_part`]): the file is right, so it is no loss, but a program that
/// gives a geometry one number of dimensions (GDAL) reads a height of 0 where there is none.
pub(crate) fn heights_in_part_of(whose: &str, n: usize, target: &str) -> Option<loss::Note> {
    (n > 0).then(|| {
        loss::Note::plain(format!(
            "{target}: {n} feature(s) of {whose} have heights at some of their vertices only: the others are written without one, which some programs, such as GDAL, read as 0"
        ))
    })
}

/// What writing `layers` to `target`, which holds `held` of their features' heights and measures,
/// leaves out of it: one notice counting the features that lose some and naming their layers, or
/// `None` when none does.
pub fn zm_left_out_note<'a>(layers: impl IntoIterator<Item = &'a Dataset>, target: &str, held: ZmHeld) -> Option<loss::Note> {
    let (mut names, mut n) = (Vec::new(), 0usize);
    for ds in layers {
        let lost = held.left_out(ds.features.rows());
        if lost > 0 {
            names.push(ds.name.as_str());
            n = n.saturating_add(lost);
        }
    }
    let whose = match names.as_slice() {
        [] => return None,
        [one] => (*one).to_string(),
        many => layer_list(many),
    };
    zm_left_out_of(&whose, n, target, held)
}

/// [`zm_left_out_note`] for `n` features of `whose`, counted ([`ZmHeld::left_out`]) as they
/// were written.
pub fn zm_left_out_of(whose: &str, n: usize, target: &str, held: ZmHeld) -> Option<loss::Note> {
    if n == 0 {
        return None;
    }
    let (what, holds) = match held {
        ZmHeld::Heights | ZmHeld::HeightsOrNan | ZmHeld::Kml | ZmHeld::Gpx => ("M values (measures)", "x, y and heights only"),
        ZmHeld::Neither | ZmHeld::Both | ZmHeld::BothInOneSystem => ("Z or M values (heights or measures)", "x and y only"),
    };
    let text = format!("{target}: {n} feature(s) of {whose} have {what}, which are left out: it holds {holds}");
    Some(loss::Note::loss(loss::LossCode::DroppedZm, text))
}

/// `3 layers (a, b, c)`: the count, and the first five names.
fn layer_list(names: &[&str]) -> String {
    let shown = names.iter().take(5).copied().collect::<Vec<_>>().join(", ");
    let more = if names.len() > 5 { format!(" and {} more", names.len() - 5) } else { String::new() };
    format!("{} layers ({shown}{more})", names.len())
}

/// What writing `layers` to `target` leaves out of the time zones set on their date-time fields
/// ([`Field::zone`]): one notice naming the fields and their zones, or `None` when none has one.
/// It counts fields and not values, as a layer read in place holds only some of its rows. A
/// PostGIS table's `timestamptz` takes the moments themselves and says none of this.
pub fn zones_left_out_note<'a>(layers: impl IntoIterator<Item = &'a Dataset>, target: &str) -> Option<loss::Note> {
    let mut named: Vec<String> = Vec::new();
    let mut n = 0usize;
    for ds in layers {
        for (field, zone) in ds.fields.iter().filter_map(|f| f.zone.map(|zone| (f, zone))) {
            n = n.saturating_add(1);
            if named.len() < 5 {
                named.push(format!("'{}' of {} ({})", field.name, ds.name, zone.name()));
            }
        }
    }
    if n == 0 {
        return None;
    }
    let more = if n > named.len() { format!(" and {} more", n - named.len()) } else { String::new() };
    let text = format!(
        "{target}: the time zone of {n} field(s) is left out: {}{more}. Date-times without a zone are written as they read, so another program may take them as UTC",
        named.join(", ")
    );
    Some(loss::Note::loss(loss::LossCode::DroppedTimeZone, text))
}

/// What `what` (an export to a file, a copy, a package: "{target}") says of the `n` features of
/// `layer` it took without their geometry, as a place of each can't be given in
/// longitude/latitude ([`Dataset::in_lonlat_leaving_out`]). `None` for none.
pub fn unplaced_note(target: &str, layer: &str, n: usize) -> Option<loss::Note> {
    (n > 0).then(|| {
        loss::Note::loss(
            loss::LossCode::DroppedGeometry,
            format!("{target}: {n} feature(s) of {layer} have a place that can't be given in longitude/latitude, so their geometry is left out (and the feature, where only features with geometry are kept)"),
        )
    })
}

/// What an export of `layers` written in `crs` says its geometry lacks, one notice per kind. Each
/// layer comes with its whole extent in longitude/latitude (for a layer read in place, its
/// source's). `target` names what was written, which holds its features in x and y alone
/// ([`export_notes_holding`] for one that holds more). The notices:
/// - Z or M values dropped on import ([`zm_export_note`]), and those left out now
///   ([`zm_left_out_note`]); and heights written for some of a feature's vertices only.
/// - The time zones set on date-time fields ([`zones_left_out_note`]).
/// - Positions only approximate, because their system had no shift to WGS 84
///   ([`raster::Crs::lacks_datum_shift`]). Nothing is said when they are written back in it.
/// - Another body's longitude/latitude written as the Earth's, or its system written without the
///   body's name ([`raster::Crs::is_planetary`]).
/// - Coordinates that aren't longitude/latitude (beyond ±180.5° or ±90.5°, as the readers check),
///   which an export writes as if they were.
/// - Latitudes beyond 85.05° north or south, which an export in Web Mercator writes at 85.05°,
///   where it ends ([`rustgis_geom::lonlat_to_merc`]).
pub fn export_notes<'a>(
    layers: impl IntoIterator<Item = (&'a Dataset, rustgis_geom::Extent)>,
    target: &str,
    crs: raster::Crs,
) -> loss::Notes {
    export_notes_holding(layers, target, crs, ZmHeld::Neither)
}

/// [`export_notes`] for what holds `held` of its features' heights and measures.
pub fn export_notes_holding<'a>(
    layers: impl IntoIterator<Item = (&'a Dataset, rustgis_geom::Extent)>,
    target: &str,
    crs: raster::Crs,
    held: ZmHeld,
) -> loss::Notes {
    use loss::{LossCode, Note};
    let layers: Vec<_> = layers.into_iter().collect();
    let mut notes: loss::Notes = zm_export_note(layers.iter().map(|(ds, _)| *ds), target).into_iter().collect();
    notes.extend(zm_left_out_note(layers.iter().map(|(ds, _)| *ds), target, held));
    notes.extend(zones_left_out_note(layers.iter().map(|(ds, _)| *ds), target));
    notes.extend(layers.iter().filter_map(|(ds, _)| heights_in_part_of(&ds.name, held.heights_in_part(ds.features.rows()), target)));
    notes.extend(layers.iter().filter_map(|(ds, _)| {
        let with = usize::from(ds.features.rows().any(|row| held.writes_height(row)));
        vertical_left_out_of(ds, with, target, crs, held)
    }));
    let approximate: Vec<&Dataset> =
        layers.iter().map(|(ds, _)| *ds).filter(|ds| ds.crs.is_some_and(|c| c != crs && c.lacks_datum_shift())).collect();
    match approximate.as_slice() {
        [] => {}
        [one] => notes.push(Note::loss(LossCode::ApproximatedDatum, format!(
            "{target}: the positions of {} are approximate, possibly a few hundred metres off: its coordinate system ({}) has no shift to WGS 84",
            one.name,
            one.crs.map(raster::Crs::label).unwrap_or_default()
        ))),
        many => notes.push(Note::loss(LossCode::ApproximatedDatum, format!(
            "{target}: the positions of {} are approximate, possibly a few hundred metres off: their coordinate systems have no shift to WGS 84",
            layer_list(&many.iter().map(|ds| ds.name.as_str()).collect::<Vec<_>>())
        ))),
    }
    // Another body's layers. Written in an Earth system, their longitude/latitude become the
    // Earth's. Written in another body's system, its WKT gives the datum only by the ellipsoid's
    // axes (`raster::wkt::to_wkt`), unless the system was read from a WKT that WKT 1 can hold,
    // which is written as it was read, names and all (`raster::wkt::writes_its_own_wkt`).
    let other_bodies: Vec<&Dataset> = layers.iter().map(|(ds, _)| *ds).filter(|ds| ds.crs.is_some_and(raster::Crs::is_planetary)).collect();
    let named = raster::wkt::writes_its_own_wkt(crs);
    let (in_planetary_system, as_earth) = match (crs.is_planetary(), named) {
        // The file names its body: only a layer on another body says its longitude/latitude are
        // written as the file's.
        (true, true) => {
            // From its PROJ string, else (a system PROJ writes none for) its WKT.
            let axis = |c: raster::Crs| {
                c.custom_def().and_then(|d| {
                    raster::planetary::proj4_axes(&d.proj4).map(|(a, _)| a).or_else(|| d.wkt.as_deref().and_then(raster::wkt::semi_major))
                })
            };
            // Another body: its semi-major axis more than 1% from the target's.
            let other = |ds: &&Dataset| match (ds.crs.and_then(axis), axis(crs)) {
                (Some(a), Some(b)) => ((a - b) / b).abs() > 0.01,
                _ => ds.crs != Some(crs),
            };
            (Vec::new(), other_bodies.into_iter().filter(other).collect())
        }
        (true, false) => (other_bodies, Vec::new()),
        (false, _) => (Vec::new(), other_bodies),
    };
    let written = if crs == raster::Crs::LonLat { "WGS 84 (EPSG:4326)".to_string() } else { crs.label() };
    match as_earth.as_slice() {
        [] => {}
        [one] => notes.push(Note::loss(
            LossCode::ChangedBody,
            format!(
                "{target}: {} is on another body than the Earth ({}), but its longitude/latitude are written as {written}",
                one.name,
                one.crs.map(raster::Crs::label).unwrap_or_default()
            ),
        )),
        many => notes.push(Note::loss(
            LossCode::ChangedBody,
            format!(
                "{target}: {} are on other bodies than the Earth, but their longitude/latitude are written as {written}",
                layer_list(&many.iter().map(|ds| ds.name.as_str()).collect::<Vec<_>>())
            ),
        )),
    }
    match in_planetary_system.as_slice() {
        [] => {}
        [one] => notes.push(Note::loss(LossCode::DroppedCrsName, format!(
            "{target}: the coordinate system of {} ({}) is another body's, and the file gives its datum only by the ellipsoid's axes, without the body's or the datum's name",
            one.name,
            one.crs.map(raster::Crs::label).unwrap_or_default()
        ))),
        many => notes.push(Note::loss(LossCode::DroppedCrsName, format!(
            "{target}: the coordinate systems of {} are other bodies', and the file gives their datums only by the ellipsoids' axes, without the bodies' or the datums' names",
            layer_list(&many.iter().map(|ds| ds.name.as_str()).collect::<Vec<_>>())
        ))),
    }
    let names: Vec<&str> = layers.iter().filter(|(_, e)| e.beyond_lonlat()).map(|(ds, _)| ds.name.as_str()).collect();
    match names.as_slice() {
        [] => {}
        // Told by the extent alone, which also takes in longitudes past ±180° on purpose (a layer
        // crossing the antimeridian): said, without a code, as it may have lost nothing.
        [one] => notes.push(Note::plain(format!(
            "{target}: the coordinates of {one} aren't longitude/latitude, so they're out of place: define its projection and export again"
        ))),
        _ => notes.push(Note::plain(format!(
            "{target}: the coordinates of {} aren't longitude/latitude, so they're out of place: define their projection and export again",
            layer_list(&names)
        ))),
    }
    if crs == raster::Crs::WebMercator {
        notes.extend(web_mercator_note(&layers, target));
    }
    notes.extend(ring_side_note(layers.iter().map(|(ds, _)| *ds), target, crs));
    notes
}

/// How [`Dataset::ring_side_scan`] treats a ring with a place it can't convert to
/// longitude/latitude.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RingSideRule {
    /// Count the ring apart as `unchecked`; the rest of its feature's rings are still counted.
    PerRing,
    /// Skip every ring of a feature that has such a place, as an export leaves out the whole
    /// geometry of a feature with a place it can't give in longitude/latitude; `omitted` counts
    /// the features.
    WholeFeature,
}

/// What a [`Dataset::ring_side_scan`] found.
#[derive(Clone, Debug, Default)]
pub struct RingSideScan {
    /// Rings that, read in longitude/latitude, go around a pole and read as their smaller side.
    pub changing: usize,
    /// Rings that couldn't be checked: a place of theirs can't be converted to longitude/latitude.
    pub unchecked: usize,
    /// Features skipped whole because a place of theirs can't be converted
    /// ([`RingSideRule::WholeFeature`] scans only).
    pub omitted: usize,
    /// Set when the scan stopped before the end.
    pub stop: Option<RingSideStop>,
}

/// Why a [`Dataset::ring_side_scan`] stopped before the end.
#[derive(Clone, Debug)]
pub enum RingSideStop {
    /// Its `pace` said to stop (Cancel).
    Cancelled,
    /// There wasn't enough memory for a ring's longitude/latitude copy.
    OutOfMemory(std::collections::TryReserveError),
    /// The layer's system can't be converted to longitude/latitude.
    Unconverted { held: raster::Crs, why: String },
}

/// The work one ring adds to a ring-side scan besides its vertices.
const RING_SIDE_OVERHEAD: usize = 1 << 12;

/// The work one feature adds to a ring-side scan besides its rings: a polygon layer can hold
/// many features with no rings, and Cancel is looked at between features too.
const RING_SIDE_FEATURE_OVERHEAD: usize = 1 << 10;

/// How one ring reads in longitude/latitude.
enum RingRead {
    Same,
    Changes,
    Unchecked,
    Omitted,
}

fn ring_side_read(
    from: Option<&raster::Transformer>,
    target_omit: Option<&raster::Transformer>,
    buf: &mut Vec<Coord>,
    ring: &[Coord],
    hole: bool,
    rule: RingSideRule,
) -> std::result::Result<RingRead, RingSideStop> {
    let target_omits = |ll: Coord| target_omit.is_some_and(|to| !to.from_lonlat(ll).is_some_and(|p| p.is_finite()));
    let Some(from) = from else {
        if rule == RingSideRule::PerRing && ring.iter().any(|c| !c.is_finite()) {
            return Ok(RingRead::Unchecked);
        }
        if rule == RingSideRule::WholeFeature && target_omit.is_some() && ring.iter().any(|&c| c.is_finite() && target_omits(c)) {
            return Ok(RingRead::Omitted);
        }
        return Ok(if rustgis_geom::loop_changes_side(ring, hole) { RingRead::Changes } else { RingRead::Same });
    };
    // Not noted: a count keeps none of the places.
    buf.clear();
    buf.try_reserve(ring.len()).map_err(RingSideStop::OutOfMemory)?;
    for &c in ring {
        match from.to_lonlat_unnoted(c) {
            Some(ll) => {
                if rule == RingSideRule::WholeFeature && target_omits(ll) {
                    return Ok(RingRead::Omitted);
                }
                buf.push(ll);
            }
            None if rule == RingSideRule::WholeFeature && !c.is_finite() => buf.push(c),
            None if rule == RingSideRule::WholeFeature => return Ok(RingRead::Omitted),
            None => return Ok(RingRead::Unchecked),
        }
    }
    Ok(if rustgis_geom::loop_changes_side(buf, hole) { RingRead::Changes } else { RingRead::Same })
}

/// Stops `scan` for `why`. A [`RingSideRule::PerRing`] scan keeps the rings the stopped feature
/// had already counted; a [`RingSideRule::WholeFeature`] scan counts a feature whole or not at all.
fn ring_side_stop(scan: &mut RingSideScan, rule: RingSideRule, changing: usize, unchecked: usize, why: RingSideStop) {
    if rule == RingSideRule::PerRing {
        scan.changing += changing;
        scan.unchecked += unchecked;
    }
    scan.stop = Some(why);
}

/// The rings an export written a chunk at a time changes the side of, counted as the chunks pass,
/// as [`export_notes`] counts them for a layer held whole.
pub(crate) struct RingSideCount {
    /// The layer's name and system, with no rows: what the chunks' geometries are read as.
    chunk: Dataset,
    rule: RingSideRule,
    target_omit: Option<raster::Transformer>,
    buf: Vec<Coord>,
    changing: usize,
    unchecked: usize,
    cut_short: bool,
}

impl RingSideCount {
    /// `None` when `layer`'s source doesn't say which side its polygons lie on, or has no poles.
    pub(crate) fn new(layer: &Dataset, held: raster::Crs, crs: raster::Crs) -> Option<Self> {
        let mut chunk = Dataset::new(layer.name.clone(), layer.geometry_type, layer.fields.clone());
        chunk.crs = layer.crs;
        chunk.held_in = held;
        chunk.polygon_on_left = layer.polygon_on_left;
        // Reprojecting leaves out the geometry of a feature with a place `crs` can't hold.
        let same = crs == held;
        let target_omit = (!same && crs != raster::Crs::LonLat).then(|| crs.transformer().ok().map(raster::Transformer::unnoted)).flatten();
        let rule = if same { RingSideRule::PerRing } else { RingSideRule::WholeFeature };
        chunk.ring_side_scan_applies().then(|| Self {
            chunk,
            rule,
            target_omit,
            buf: Vec::new(),
            changing: 0,
            unchecked: 0,
            cut_short: false,
        })
    }

    /// Forgets what was counted, for a writer that reads the features again.
    pub(crate) fn reset(&mut self) {
        (self.changing, self.unchecked, self.cut_short) = (0, 0, false);
    }

    /// Counts the rings of `features`, held as the source gives them.
    pub(crate) fn add(&mut self, features: &[Feature]) {
        let mut pace = |_| progress::check().is_err();
        let geometries = features.iter().map(|f| f.geometry.as_ref());
        let scan = self.chunk.ring_side_scan_of(geometries, self.rule, self.target_omit.as_ref(), &mut self.buf, &mut pace);
        self.changing = self.changing.saturating_add(scan.changing);
        self.unchecked = self.unchecked.saturating_add(scan.unchecked);
        self.cut_short |= scan.stop.is_some();
    }

    pub(crate) fn note(&self, target: &str) -> Option<loss::Note> {
        let names = [self.chunk.name.as_str()];
        ring_side_loss_note((self.changing, &names), (self.unchecked, &names), self.cut_short, target).or_else(|| {
            let what = "any rings going around a pole (not all checked) may";
            self.cut_short.then(|| loss::Note::plain(ring_side_said(target, &names, what)))
        })
    }
}

fn ring_side_said(target: &str, names: &[&str], what: &str) -> String {
    format!(
        "{target}: the source of {} says its polygons lie on the left of their rings, which the file doesn't keep: {what} read back as their smaller side",
        names.join(", ")
    )
}

/// The loss an export says of `rings` rings it changes and `unchecked` it couldn't check, each with
/// the names of the layers they are in; `None` when there are neither. `cut_short` when the scan
/// stopped before the last ring, so the counts are the least there are.
fn ring_side_loss_note(
    (rings, names): (usize, &[&str]),
    (unchecked, unchecked_names): (usize, &[&str]),
    cut_short: bool,
    target: &str,
) -> Option<loss::Note> {
    let text = if rings > 0 {
        let least = if cut_short || unchecked > 0 { "at least " } else { "" };
        let apart = if unchecked > 0 {
            format!(
                "; {unchecked} ring(s) of {} couldn't be checked: a place of theirs can't be converted to longitude/latitude",
                unchecked_names.join(", ")
            )
        } else {
            String::new()
        };
        format!("{}{apart}", ring_side_said(target, names, &format!("{least}{rings} ring(s) going around a pole will")))
    } else if unchecked > 0 {
        let least = if cut_short { "at least " } else { "" };
        format!(
            "{target}: the rings of {} couldn't be checked: {least}{unchecked} ring(s) have a place that can't be converted to longitude/latitude, so whether they read back as their smaller side is unknown",
            unchecked_names.join(", ")
        )
    } else {
        return None;
    };
    Some(loss::Note::loss(loss::LossCode::DroppedRingSide, text))
}

/// What an export in `crs` says of layers whose source says their polygons lie on the left of
/// their rings ([`Dataset::polygon_on_left`]), which no file RustGIS writes keeps: their rings
/// that loop around a pole, read back as their smaller side. Empty where that changes no ring
/// written and nothing was left unchecked. A scan stopped by Cancel or a ring buffer it can't
/// allocate says what it had counted, or, without a loss code, that there may be some: some
/// exports ask for this once their file is written, and finish all the same. A layer whose system
/// can't be converted at all can't be checked either, and is said to maybe change too.
fn ring_side_note<'a>(layers: impl Iterator<Item = &'a Dataset>, target: &str, crs: raster::Crs) -> loss::Notes {
    // Vertices between looks at Cancel; a ring counts as 4096 more, so small rings add up too.
    const PACE: usize = 1 << 22;
    let flagged: Vec<&Dataset> = layers.filter(|ds| ds.ring_side_scan_applies()).collect();
    // Target projection for reprojected exports (`crs != held` and `crs != LonLat`): a finite
    // vertex that `crs` can't hold causes the writer to omit the whole feature.
    let target_tf = (crs != raster::Crs::LonLat).then(|| crs.transformer().ok().map(raster::Transformer::unnoted)).flatten();
    // Held in a system that can't be converted: their rings can't be checked. A layer with no
    // rings has none to read back as their smaller side.
    let mut unconverted: Vec<(&Dataset, raster::Crs)> = Vec::new();
    let (mut rings, mut unchecked, mut names, mut unchecked_names) = (0usize, 0usize, Vec::new(), Vec::new());
    let (mut work, mut cancelled, mut out_of_memory) = (0usize, false, false);
    // Where the scan stopped before the last layer: the layers from it on weren't fully checked.
    let mut stopped_in: Option<usize> = None;
    // Reused from ring to ring: one longitude/latitude copy of a ring, at most.
    let mut buf: Vec<Coord> = Vec::new();
    for (index, ds) in flagged.iter().enumerate() {
        let mut pace = |added: usize| {
            work = work.saturating_add(added);
            if work >= PACE {
                work = 0;
                if progress::check().is_err() {
                    cancelled = true;
                }
            }
            cancelled
        };
        // Writing in the layer's own system keeps its stored geometry unchanged (PerRing).
        // Reprojecting omits the whole geometry of any feature whose place `crs` can't hold.
        let (rule, target_omit) =
            if crs == ds.coord_crs() { (RingSideRule::PerRing, None) } else { (RingSideRule::WholeFeature, target_tf.as_ref()) };
        let scan = ds.ring_side_scan_as(0..ds.features.len(), rule, target_omit, &mut buf, &mut pace);
        if scan.changing > 0 {
            rings += scan.changing;
            names.push(ds.name.as_str());
        }
        if scan.unchecked > 0 {
            unchecked += scan.unchecked;
            unchecked_names.push(ds.name.as_str());
        }
        match scan.stop {
            None => {}
            Some(RingSideStop::Cancelled) => {
                cancelled = true;
                stopped_in = Some(index);
                break;
            }
            Some(RingSideStop::OutOfMemory(_)) => {
                out_of_memory = true;
                stopped_in = Some(index);
                break;
            }
            Some(RingSideStop::Unconverted { held, .. }) => unconverted.push((*ds, held)),
        }
    }
    let mut notes = loss::Notes::new();
    let cut_short = cancelled || out_of_memory;
    if let Some(note) = ring_side_loss_note((rings, &names), (unchecked, &unchecked_names), cut_short, target) {
        notes.push(note);
    } else if cancelled || out_of_memory {
        // The layers the scan didn't finish: the one it stopped in and those after it.
        let rest: Vec<&str> =
            flagged[stopped_in.unwrap_or(0)..].iter().filter(|ds| ds.has_polygon_rings()).map(|ds| ds.name.as_str()).collect();
        if !rest.is_empty() {
            let why = if cancelled { "cancelled" } else { "out of memory" };
            let what = format!("any rings going around a pole (not all checked: {why}) may");
            notes.push(loss::Note::plain(ring_side_said(target, &rest, &what)));
        }
    }
    if !unconverted.is_empty() {
        let listed: Vec<String> = unconverted.iter().map(|(ds, held)| format!("{} ({})", ds.name, held.label())).collect();
        let its =
            if listed.len() == 1 { "its coordinate system can't be converted" } else { "their coordinate systems can't be converted" };
        notes.push(loss::Note::plain(format!("{target}: the rings of {} may read back as their smaller side: {its}", listed.join(", "))));
    }
    notes
}

/// What an export in Web Mercator says of the layers it writes past 85.05° north or south, where
/// Web Mercator ends: [`rustgis_geom::lonlat_to_merc`] writes a latitude beyond (an infinite one
/// too) at 85.05°. The vertices moved are counted from a layer's features, those the file holds:
/// a Shapefile target (`.shp`, or zipped to `.zip`, as the exports name it) holds only geometry of
/// the layer's kind, and of it only parts it can draw ([`io::shapefile_vertices`]). A missing
/// coordinate, or an infinite longitude, isn't counted: it can't be projected, so the export
/// refuses it. A layer whose features are only a window onto its source (`windowed`) has its
/// extent tell instead, without a count; as a source can declare a wider extent than its data's,
/// that notice says only that the extent reaches beyond. A streamed layer written a chunk at a
/// time comes with no features, and its export counts them as it writes them
/// ([`export::Exported::beyond_web_mercator`], said by [`web_mercator_moved_note`]). The count is
/// one pass over the coordinates, without a Cancel point.
fn web_mercator_note(layers: &[(&Dataset, rustgis_geom::Extent)], target: &str) -> Option<loss::Note> {
    use rustgis_geom::MAX_LAT;
    let shapefile = std::path::Path::new(target)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("shp") || e.eq_ignore_ascii_case("zip"));
    let beyond: Vec<(&str, Option<usize>)> = layers
        .iter()
        .filter_map(|(ds, e)| {
            let mut moved = 0usize;
            if !ds.windowed {
                // By latitude, from the system the layer holds its coordinates in: none counted
                // when that can't be converted (its export can't be written either).
                let to = match ds.lonlat_conversion() {
                    Ok(t) => (!t.is_identity()).then_some(t),
                    Err(_) => return None,
                };
                // Converted, the places counted are those in its box in longitude/latitude, when
                // one is kept (from its read, [`Features::keep_lonlat_extent`]): none is past
                // 85.05° when the box isn't, and the pass converting each of them again is
                // skipped. Without one, the pass itself is cheaper than finding the box first.
                let within = |b: &Extent| b.is_empty() || (b.min_y >= -MAX_LAT && b.max_y <= MAX_LAT);
                let none_past = to.is_some() && ds.features.kept_lonlat_extent(ds.coord_crs()).is_some_and(|b| within(&b));
                let mut count = |c: Coord| {
                    let c = match &to {
                        Some(t) => t.point(c).unwrap_or(Coord::new(f64::NAN, f64::NAN)),
                        None => c,
                    };
                    moved += usize::from(c.x.is_finite() && c.y.abs() > MAX_LAT)
                };
                if !none_past {
                    for row in ds.features.rows() {
                        if !shapefile {
                            // Every vertex, read where it is kept.
                            row.for_each_coord(&mut count);
                        } else if let Some(g) = row.geometry() {
                            crate::io::shapefile_vertices(&g, ds.geometry_type, &mut count);
                        }
                    }
                }
            }
            let past = ds.windowed && !e.is_empty() && (e.min_y < -MAX_LAT || e.max_y > MAX_LAT);
            if moved > 0 { Some((ds.name.as_str(), Some(moved))) } else { past.then_some((ds.name.as_str(), None)) }
        })
        .collect();
    web_mercator_said(&beyond, target)
}

/// What an export in Web Mercator written a chunk at a time says of the `moved` vertices of
/// `layer` it wrote at 85.05° north or south, where Web Mercator ends, as it counted them
/// ([`export::Exported::beyond_web_mercator`]): as [`export_notes`] says it of a layer it has
/// whole. `None` for none.
pub fn web_mercator_moved_note(target: &str, layer: &str, moved: usize) -> Option<loss::Note> {
    if moved == 0 {
        return None;
    }
    web_mercator_said(&[(layer, Some(moved))], target)
}

/// The 85.05° notice for the layers `beyond` (each with its count of vertices moved, or `None`
/// when only its extent tells), or `None` for none. Layers counted and layers told by their
/// extent are said in one notice, each in its own clause, so neither hides the other.
fn web_mercator_said(beyond: &[(&str, Option<usize>)], target: &str) -> Option<loss::Note> {
    let counted: Vec<&str> = beyond.iter().filter(|(_, n)| n.is_some()).map(|(name, _)| *name).collect();
    let total: usize = beyond.iter().filter_map(|(_, n)| *n).sum();
    let extents: Vec<&str> = beyond.iter().filter(|(_, n)| n.is_none()).map(|(name, _)| *name).collect();
    let mut said = Vec::new();
    match (counted.as_slice(), total) {
        ([], _) => {}
        (_, 1) => said.push(format!("1 vertex of {} is beyond 85.05° north or south, and written at 85.05°", counted.join(", "))),
        ([one], n) => said.push(format!("{n} vertices of {one} are beyond 85.05° north or south, and written at 85.05°")),
        (_, n) => said.push(format!("{n} vertices of {} are beyond 85.05° north or south, and written at 85.05°", layer_list(&counted))),
    }
    match extents.as_slice() {
        [] => {}
        [one] => said.push(format!("the extent of {one} reaches beyond 85.05° north or south, and what lies beyond is written at 85.05°")),
        _ => said.push(format!(
            "the extents of {} reach beyond 85.05° north or south, and what lies beyond is written at 85.05°",
            layer_list(&extents)
        )),
    }
    if said.is_empty() {
        return None;
    }
    let text = format!("{target}: {}, where Web Mercator ends", said.join("; "));
    // Vertices counted are moved; an extent alone may reach further than the features do.
    Some(if counted.is_empty() { loss::Note::plain(text) } else { loss::Note::loss(loss::LossCode::ChangedPosition, text) })
}

/// Why exporting `ds` in `crs` would write other data than the layer's: a local engineering
/// drawing written in a georeferenced system or the other way round
/// ([`raster::Crs::engineering_mismatch`]), or a layer on another body projected onto another
/// ellipsoid ([`raster::planetary::export_error`]). `None` when the export writes its numbers,
/// which [`export_notes`] says when they go under another system's name.
pub fn export_error(ds: &Dataset, crs: raster::Crs) -> Option<String> {
    // The system its numbers are held in, which an export writes from.
    let from = ds.coord_crs();
    if let Some(e) = from.engineering_mismatch(crs) {
        let keep = if from == raster::Crs::Engineering {
            "; export it as GeoPackage, Shapefile, FlatGeobuf or CSV, which keep its own coordinates"
        } else {
            ""
        };
        return Some(format!("{}: {e}{keep}", ds.name));
    }
    ds.crs.and_then(|from| raster::planetary::export_error(from, crs)).map(|e| format!("{}: {e}", ds.name))
}

/// The index of the field `name` names in `fields`, for a command that changes a field (its
/// values, or the field itself) or a tool: the field named exactly so, else the only field named
/// so ignoring case; `None` when none is. A name matching several fields ignoring case but none
/// exactly is an error naming them, rather than an arbitrary pick (#1955).
pub fn find_field(fields: &[Field], name: &str) -> std::result::Result<Option<usize>, String> {
    let mut alike = Vec::new();
    for (i, f) in fields.iter().enumerate() {
        if f.name == name {
            return Ok(Some(i));
        }
        if f.name.eq_ignore_ascii_case(name) {
            alike.push(i);
        }
    }
    match alike.as_slice() {
        [] => Ok(None),
        [only] => Ok(Some(*only)),
        _ => Err(format!(
            "field name '{name}' is ambiguous: case-insensitive collision between {}; use an exact field name",
            alike.iter().filter_map(|i| fields.get(*i)).map(|f| format!("'{}'", f.name)).collect::<Vec<_>>().join(" and ")
        )),
    }
}

/// The rows a thread of [`ReadPlaces::of`] takes at a time, at most.
const PLACES_PIECE: usize = 512;
/// The rows a thread of [`ReadPlaces::of`] takes at a time, at least.
const PLACES_PIECE_LEAST: usize = 16;
/// The places from which [`ReadPlaces::of`] counts on several threads: some tens of milliseconds
/// of converting.
const PLACES_PARALLEL: usize = 1 << 16;

/// The box in longitude/latitude of every place of `features` that `to` converts, as
/// [`Dataset::lonlat_extent_of`] finds it, on `threads` threads, this one among them: each takes
/// the next [`PLACES_PIECE`] rows until none are left, calling `look` before each piece (with the
/// run's probe installed) and stopping all of them when it fails, and once more after they all
/// finish. A box joined from boxes is the same whichever thread boxed which rows. A thread the OS
/// refuses leaves its share to the others; one that panics passes its panic on.
fn rows_lonlat_extent<E: Send>(
    features: &Features,
    to: &raster::Reprojection,
    threads: usize,
    look: &(impl Fn() -> std::result::Result<(), E> + Sync),
) -> std::result::Result<Extent, E> {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
    let n = features.len();
    let boxed = |rows: std::ops::Range<usize>, out: &mut Extent| {
        for g in rows.filter_map(|i| features.geometry(i)) {
            g.for_each_coord(|c| {
                if let Some(l) = to.point(c) {
                    out.expand(l);
                }
            });
        }
    };
    if threads <= 1 || cfg!(target_arch = "wasm32") {
        let mut out = Extent::EMPTY;
        for start in (0..n).step_by(PLACES_PIECE) {
            look()?;
            boxed(start..start.saturating_add(PLACES_PIECE).min(n), &mut out);
        }
        look()?;
        return Ok(out);
    }
    let next = AtomicUsize::new(0);
    let stopped = AtomicBool::new(false);
    let probe = progress::current();
    let work = || -> std::result::Result<Extent, E> {
        let _probe = progress::install(probe.clone());
        let mut out = Extent::EMPTY;
        while !stopped.load(Relaxed) {
            let start = next.fetch_add(PLACES_PIECE, Relaxed);
            if start >= n {
                break;
            }
            if let Err(e) = look() {
                stopped.store(true, Relaxed);
                return Err(e);
            }
            boxed(start..start.saturating_add(PLACES_PIECE).min(n), &mut out);
        }
        Ok(out)
    };
    let boxes = std::thread::scope(|scope| {
        let others: Vec<_> = (1..threads).filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, work).ok()).collect();
        let mut boxes = vec![work()];
        for h in others {
            match h.join() {
                Ok(r) => boxes.push(r),
                Err(p) => std::panic::resume_unwind(p),
            }
        }
        boxes
    });
    // A Cancel that came after the last piece was taken, which no thread may have seen.
    look()?;
    boxes.into_iter().try_fold(Extent::EMPTY, |all, e| Ok(all.union(&e?)))
}

/// Places a reader keeps in the source's system, counted across a whole read.
#[derive(Default)]
pub(crate) struct ReadPlaces {
    pub(crate) placed: usize,
    pub(crate) unplaced: usize,
    pub(crate) beyond: usize,
    /// The box in longitude/latitude of every place that converted, those of features with a
    /// place that doesn't included, as [`Dataset::lonlat_extent`] finds it.
    pub(crate) all: Extent,
}

impl ReadPlaces {
    /// The box in longitude/latitude of `g`'s places that `to` converts, and whether all of them
    /// do (a missing coordinate, NaN or infinite, isn't counted against it).
    fn place(g: &Geometry, to: &raster::Reprojection) -> (Extent, bool) {
        let (mut ok, mut e) = (true, Extent::EMPTY);
        g.for_each_coord(|c| match to.point(c) {
            Some(l) => e.expand(l),
            None if !c.is_finite() => {}
            None => ok = false,
        });
        (e, ok)
    }

    /// Counts a feature whose converted places have the box `e`, `ok` when all of them converted.
    pub(crate) fn record(&mut self, e: Extent, ok: bool) {
        self.all = self.all.union(&e);
        if ok {
            self.placed += 1;
            self.beyond += usize::from(e.beyond_lonlat());
        } else {
            self.unplaced += 1;
        }
    }

    /// Every feature of `features` counted by `to`, on [`ReadPlaces::threads`] threads, this
    /// one among them: each takes the next piece of rows until none are left, looking at
    /// Cancel before each piece, and once more after they all finish. The counts and box don't
    /// depend on which thread counted which row. A thread the OS refuses leaves its share to the
    /// others; one that panics passes its panic on.
    pub(crate) fn of(features: &Features, to: &raster::Reprojection) -> std::result::Result<Self, String> {
        Self::by(features, |g| Self::place(g, to)).map_err(|e| e.to_string())
    }

    /// [`ReadPlaces::of`], each feature's geometry placed by `place`: the box in
    /// longitude/latitude of its places that convert, and whether all of them do. For a reader
    /// that converts with a transformer of its own ([`io::places_lonlat`]).
    pub(crate) fn by(features: &Features, place: impl Fn(&Geometry) -> (Extent, bool) + Sync) -> Result<Self> {
        Self::on(features, Self::threads(features), place)
    }

    /// The threads [`ReadPlaces::of`] counts `features` on: one in the browser and for a layer of
    /// fewer than [`PLACES_PARALLEL`] places, which takes about as long as starting a thread; else
    /// [`threads::max`], no more than one for each piece of rows.
    fn threads(features: &Features) -> usize {
        if cfg!(target_arch = "wasm32") || threads::max() <= 1 {
            return 1;
        }
        let mut places = 0usize;
        for row in features.rows() {
            places = places.saturating_add(row.coord_count());
            if places >= PLACES_PARALLEL {
                return threads::for_items(features.len().div_ceil(PLACES_PIECE_LEAST));
            }
        }
        1
    }

    /// [`ReadPlaces::by`] on `threads` threads. Each piece is an eighth of a thread's share of
    /// the rows, from [`PLACES_PIECE_LEAST`] up to [`PLACES_PIECE`], so a layer of few large
    /// shapes is still shared out evenly.
    fn on(features: &Features, threads: usize, place: impl Fn(&Geometry) -> (Extent, bool) + Sync) -> Result<Self> {
        let n = features.len();
        let count = |places: &mut ReadPlaces, g: &Geometry| {
            let (e, ok) = place(g);
            places.record(e, ok);
        };
        if threads <= 1 || cfg!(target_arch = "wasm32") {
            let mut places = ReadPlaces::default();
            for (i, g) in features.rows().filter_map(RowRef::geometry).enumerate() {
                if i.is_multiple_of(256) {
                    progress::check()?;
                }
                count(&mut places, &g);
            }
            // A Cancel since the last look, as the threads look once more after they finish.
            progress::check()?;
            return Ok(places);
        }
        // The rows up to the first with a place converted go first, in order on this thread, so
        // the conversion meets first the place one thread meets first: its advisory missing-grid
        // check looks only at the first place it converts, as `io::Placing::meet_first_place`
        // says, and the notice would otherwise depend on which thread got there first.
        let mut first = ReadPlaces::default();
        let mut start = 0;
        while start < n {
            if start.is_multiple_of(256) {
                progress::check()?;
            }
            start += 1;
            if let Some(g) = features.geometry(start - 1) {
                let (e, ok) = place(&g);
                first.record(e, ok);
                if !e.is_empty() {
                    break;
                }
            }
        }
        let piece = (n / threads.saturating_mul(8)).clamp(PLACES_PIECE_LEAST, PLACES_PIECE);
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
        let next = AtomicUsize::new(start);
        let stopped = AtomicBool::new(false);
        let probe = progress::current();
        let work = || -> Result<ReadPlaces> {
            let _probe = progress::install(probe.clone());
            let mut places = ReadPlaces::default();
            while !stopped.load(Relaxed) {
                let start = next.fetch_add(piece, Relaxed);
                if start >= n {
                    break;
                }
                if let Err(e) = progress::check() {
                    stopped.store(true, Relaxed);
                    return Err(e);
                }
                for g in (start..start.saturating_add(piece).min(n)).filter_map(|i| features.geometry(i)) {
                    count(&mut places, &g);
                }
            }
            Ok(places)
        };
        let counted = std::thread::scope(|scope| {
            let others: Vec<_> = (1..threads).filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, work).ok()).collect();
            let mut counted = vec![work()];
            for h in others {
                match h.join() {
                    Ok(r) => counted.push(r),
                    Err(p) => std::panic::resume_unwind(p),
                }
            }
            counted
        });
        // A Cancel that came after the last piece was taken, which no thread may have seen.
        progress::check()?;
        counted.into_iter().try_fold(first, |mut all, r| {
            all.add(r?);
            Ok(all)
        })
    }

    /// Adds what another part of the same read counted.
    pub(crate) fn add(&mut self, other: ReadPlaces) {
        self.placed += other.placed;
        self.unplaced += other.unplaced;
        self.beyond += other.beyond;
        self.all = self.all.union(&other.all);
    }

    pub(crate) fn notes(&self, crs: raster::Crs) -> impl Iterator<Item = loss::Note> {
        io::kept_unplaced_note("features", self.unplaced, self.placed == 0, crs)
            .into_iter()
            .chain(io::beyond_lonlat_note("features", self.beyond, crs).map(loss::Note::from))
    }
}

impl Dataset {
    /// Marks the dataset as having lost the Z or M values of `features` features (none: nothing)
    /// and says so in `report`.
    pub(crate) fn drop_zm(&mut self, report: &mut ReadReport, features: usize) {
        if features > 0 {
            self.zm_dropped = true;
            report.messages.push(loss::Note::loss(loss::LossCode::DroppedZm, zm_note(Some(features as u64))));
        }
    }

    /// Creates an empty, complete dataset whose coordinates are assumed to be WGS 84.
    pub fn new(name: impl Into<String>, geometry_type: GeometryType, fields: Vec<Field>) -> Self {
        Dataset {
            name: name.into(),
            geometry_type,
            fields,
            features: Features::default(),
            source: None,
            dbf_encoding: None,
            crs: None,
            crs_incomplete: false,
            zm_dropped: false,
            windowed: false,
            held_in: raster::Crs::LonLat,
            crs_block: None,
            shown_in: None,
            polygon_on_left: false,
        }
    }

    /// Index of a field by case-insensitive name: the first so named. Expressions, queries and
    /// what a layer keeps by a field's name (its renderer's, labels', design's…) read fields so.
    pub fn field_index(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|f| f.name.eq_ignore_ascii_case(name))
    }

    /// The field a command that changes a field names ([`find_field`]).
    pub fn find_field(&self, name: &str) -> std::result::Result<Option<usize>, String> {
        find_field(&self.fields, name)
    }

    /// Whether `name`, read as [`Dataset::field_index`] reads it, reads field `fi`.
    pub fn reads_field(&self, fi: usize, name: &str) -> bool {
        self.field_index(name) == Some(fi)
    }

    /// Whether more than one field is named `name` ignoring case: then what is kept by that name
    /// reads the first of them ([`Dataset::field_index`]), whichever was meant.
    pub fn has_case_twin(&self, name: &str) -> bool {
        self.fields.iter().filter(|f| f.name.eq_ignore_ascii_case(name)).nth(1).is_some()
    }

    /// Value of `field` for feature `row` (Null when out of range).
    pub fn value(&self, row: usize, field: usize) -> ValueRef<'_> {
        self.features.value(row, field)
    }

    /// The time zone field `field`'s date-times without one are in, where one is set.
    pub fn zone_of(&self, field: usize) -> Option<Zone> {
        self.fields.get(field).and_then(|f| f.zone)
    }

    /// [`zone_of`](Self::zone_of), where `rows` hold date-times both with a zone of their own and
    /// without: only then are statistics by moment ([`ValueRef::moment_key`]) and not by the clock
    /// times as written. Reads no row of a field without a zone, and otherwise stops at the first
    /// of each kind. It doesn't check Cancel: a caller with many rows ends `rows` once cancelled.
    /// `rows` are those the statistics take: another's zone mustn't change how theirs compare.
    pub fn mixed_zone(&self, field: usize, rows: impl IntoIterator<Item = usize>) -> Option<Zone> {
        let zone = self.zone_of(field)?;
        zone::mixed(rows.into_iter().map(|r| self.value(r, field))).then_some(zone)
    }

    /// The box around its features' geometry, in its own coordinates ([`Dataset::coord_crs`]), as
    /// a file in that system would hold it. [`Dataset::lonlat_extent`] gives it in
    /// longitude/latitude, for zooming and for what the map and the notices take. Looked for once
    /// for its geometry, as the Source pane asks on each frame.
    pub fn extent(&self) -> Extent {
        // Read where each row keeps its vertices: no geometry is built.
        let look = || self.features.rows().fold(Extent::EMPTY, |e, r| e.union(&r.extent()));
        *self.features.whole.extent.get_or_init(look)
    }

    /// The box in longitude/latitude already kept for this dataset's current geometry and system,
    /// without scanning its rows.
    pub fn kept_lonlat_extent(&self) -> Option<Extent> {
        self.features.kept_lonlat_extent(self.coord_crs())
    }

    /// The box around its features' geometry in longitude/latitude: [`Dataset::extent`] through
    /// [`Dataset::extent_to_lonlat`].
    ///
    /// Found once for its geometry: kept by the reader's pass that converted each place
    /// ([`Features::keep_lonlat_extent`]) or by the first call, which converts them on several
    /// threads for a large layer.
    pub fn lonlat_extent(&self) -> Extent {
        let Ok(e) = self.lonlat_extent_looking(|| Ok::<(), std::convert::Infallible>(()));
        e
    }

    /// [`Dataset::lonlat_extent`] for a command that can be cancelled (an export): stopped when
    /// its run is asked to stop ([`progress::check`]), looked at between pieces of rows, keeping
    /// nothing then.
    pub fn lonlat_extent_checked(&self) -> Result<Extent> {
        self.lonlat_extent_looking(progress::check)
    }

    /// [`Dataset::lonlat_extent`], stopped when `look` fails.
    fn lonlat_extent_looking<E: Send>(&self, look: impl Fn() -> std::result::Result<(), E> + Sync) -> std::result::Result<Extent, E> {
        let crs = self.coord_crs();
        if let Some(e) = self.features.kept_lonlat_extent(crs) {
            look()?;
            return Ok(e);
        }
        let generation = raster::crs::grid_generation();
        // Not kept when the system can't be converted (empty, as nothing converts), which a later
        // look should try again. As `lonlat_extent_of` converts: where the map draws them.
        let Ok(to) = self.drawn_conversion().map(raster::Reprojection::unnoted) else {
            look()?;
            return Ok(Extent::EMPTY);
        };
        let e = if to.is_identity() {
            let n = self.features.len();
            let mut out = Extent::EMPTY;
            for start in (0..n).step_by(PLACES_PIECE) {
                look()?;
                for r in
                    (start..start.saturating_add(PLACES_PIECE).min(n)).filter_map(|i| self.features.row(i)).filter(|r| r.has_geometry())
                {
                    out = out.union(&r.extent());
                }
            }
            look()?;
            out
        } else {
            rows_lonlat_extent(&self.features, &to, io::conversion_threads(self.features.len()), &look)?
        };
        self.features.keep_lonlat_extent(crs, generation, e);
        Ok(e)
    }

    /// The box in longitude/latitude around `geometries` (its own): exactly that of their places
    /// there, each converted, as the readers of every release before #2032 C2 converted them,
    /// not the converted box of their box (which a projection's grid, turned and curved against
    /// longitude/latitude, makes larger). Their box itself while they are longitude/latitude;
    /// a place that can't be converted is left out; empty when its system can't be converted.
    /// A measure, not data placed: not a missing grid's loss ([`raster::Reprojection::unnoted`]).
    pub fn lonlat_extent_of<G: std::borrow::Borrow<Geometry>>(&self, geometries: impl Iterator<Item = G>) -> Extent {
        // Where the map draws them: a local engineering drawing's box frames it on its own map.
        let Ok(to) = self.drawn_conversion().map(raster::Reprojection::unnoted) else { return Extent::EMPTY };
        if to.is_identity() {
            return geometries.fold(Extent::EMPTY, |e, g| e.union(&g.borrow().extent()));
        }
        let mut out = Extent::EMPTY;
        for g in geometries {
            g.borrow().for_each_coord(|c| {
                if let Some(l) = to.point(c) {
                    out.expand(l);
                }
            });
        }
        out
    }

    /// A box in its own coordinates ([`Dataset::coord_crs`]) in longitude/latitude, as
    /// [`raster::Reprojection::extent`] converts it. The box itself while they are
    /// longitude/latitude. Empty when its system can't be converted (the map then draws none of
    /// it, and the session says so).
    pub fn extent_to_lonlat(&self, e: &Extent) -> Extent {
        match self.coord_crs().to(raster::Crs::LonLat) {
            Ok(to) => to.extent(e),
            Err(_) => Extent::EMPTY,
        }
    }

    /// The conversion of its own coordinates ([`Dataset::coord_crs`]) to longitude/latitude, for
    /// places taken from its geometry one by one, exact through WGS 84 whatever map it is shown
    /// on: the identity while they are longitude/latitude. Fails as [`raster::Crs::to`] does,
    /// which longitude/latitude never does, and for a local engineering drawing, which has no
    /// place on the globe (#1971): what is drawn of it goes through [`Dataset::drawn_conversion`].
    pub fn lonlat_conversion(&self) -> std::result::Result<raster::Reprojection, String> {
        let crs = self.coord_crs();
        if let Some(e) = crs.engineering_mismatch(raster::Crs::LonLat) {
            return Err(e);
        }
        crs.to(raster::Crs::LonLat)
    }

    /// Refused when its places would cross the line between a local engineering drawing and the
    /// globe going into `crs` (#1971): one has no place in the other. A dataset with no places
    /// (no features, or none with geometry) crosses nothing.
    pub fn engineering_line(&self, crs: raster::Crs) -> std::result::Result<(), String> {
        match self.coord_crs().engineering_mismatch(crs) {
            Some(e) if self.features.rows().any(|f| f.has_geometry()) => Err(format!("{}: {e}", self.name)),
            _ => Ok(()),
        }
    }

    /// The conversion of its own coordinates to the longitude/latitude the map draws through: its
    /// [`Dataset::lonlat_conversion`], and for a local engineering drawing (#1971) its metres laid
    /// on Web Mercator's plane, which name no place on the globe. Only for what is drawn, framed
    /// or hit on its own map, and measures read back on that plane: never a place given out.
    pub fn drawn_conversion(&self) -> std::result::Result<raster::Reprojection, String> {
        match self.coord_crs() {
            raster::Crs::Engineering => raster::Crs::Engineering.to(raster::Crs::LonLat),
            _ => self.lonlat_conversion(),
        }
    }

    /// `m` of one of its geometries on the WGS 84 ellipsoid, measured in longitude/latitude
    /// ([`Geometry::wgs84_measure`]) from its own coordinates; refused as
    /// [`Dataset::geometry_to_lonlat`] refuses. A local engineering drawing, with no place on the
    /// globe, is measured on its own plane, in metres ([`Geometry::planar_measure`]).
    pub fn wgs84_measure(&self, g: &Geometry, m: Measure) -> std::result::Result<Option<f64>, String> {
        if self.coord_crs() == raster::Crs::Engineering {
            return Ok(g.planar_measure(m));
        }
        let to = self.lonlat_conversion()?;
        let measured = Self::converted_for_measure(&to, g).ok_or_else(|| unplaced_in_lonlat(&to))?;
        Ok(measured.wgs84_measure_sided(m, self.polygon_on_left))
    }

    /// [`ambiguous_area_message`] for these of its geometries, read in longitude/latitude, where a
    /// ring through both poles is one; it also counts those that can't be given there, whose area
    /// can't be measured either.
    pub fn ambiguous_area_message<G: std::borrow::Borrow<Geometry>>(&self, geometries: impl Iterator<Item = G>) -> Option<String> {
        let mut tally = AreaAmbiguity::for_dataset(self);
        geometries.for_each(|g| tally.add(g.borrow()));
        tally.message()
    }

    /// Like [`Self::ambiguous_area_message`] over every feature geometry of the dataset, stopping
    /// on Cancel ([`progress::check`]) before scanning and every [`query::CHECK_ROWS`] rows.
    pub fn ambiguous_area_message_checked(&self) -> Result<Option<String>> {
        progress::check()?;
        let mut tally = AreaAmbiguity::for_dataset(self);
        for (i, f) in self.features.rows().enumerate() {
            if i > 0 && i.is_multiple_of(query::CHECK_ROWS) {
                progress::check()?;
            }
            if let Some(g) = f.geometry() {
                tally.add(&g);
            }
        }
        Ok(tally.message())
    }

    /// The dataset in longitude/latitude, the space most analysis tools work in: borrowed while its
    /// coordinates are longitude/latitude ([`Dataset::coord_crs`]); otherwise a copy with every
    /// geometry converted, missing coordinates kept. Its x and y are those without heights, as edits
    /// are written back by them ([`HeldPlaces`]); heights above the ellipsoid are above WGS 84's
    /// then, the others as they are. Refused, naming the first feature that can't
    /// be, when one of its places can't be converted. The copy is held in longitude/latitude
    /// ([`Dataset::held_in`]), so it isn't converted again.
    pub fn in_lonlat(&self) -> std::result::Result<Cow<'_, Dataset>, String> {
        let to = self.lonlat_conversion()?;
        if to.is_identity() {
            return Ok(Cow::Borrowed(self));
        }
        stop_when_asked(0)?;
        let moved = if self.heights_move_to(raster::Crs::LonLat) { self.height_conversion_to(raster::Crs::LonLat)? } else { None };
        let mut out = self.clone();
        out.held_in = raster::Crs::LonLat;
        // A run of rows at a time, so the copy holds one run built beside its geometry.
        out.features.try_geometry_runs(|rows, start| {
            for (i, f) in rows.iter_mut().enumerate() {
                stop_when_asked(start.saturating_add(i))?;
                if let Some(g) = &mut f.geometry {
                    let refused = || {
                        let what = if moved.is_some() { "place or a height" } else { "place" };
                        format!(
                            "{}: feature {} has a {what} in {} that can't be given in longitude/latitude",
                            self.name,
                            f.id,
                            to.source().label()
                        )
                    };
                    if let Some(zm) = moved_heights(moved.as_ref(), g, f.zm.as_deref()).ok_or_else(refused)? {
                        f.zm = Some(Box::new(zm));
                    }
                    *g = convert_keeping_missing(&to, g, &HeldPlaces::default()).ok_or_else(refused)?;
                }
            }
            Ok::<(), String>(())
        })?;
        Ok(Cow::Owned(out))
    }

    /// [`Dataset::in_lonlat`] for what leaves the session (an export, a copy, a package, a
    /// published map): a feature with a place that can't be given in longitude/latitude keeps its
    /// attributes and loses its geometry in the copy, rather than failing; returns how many did
    /// ([`unplaced_note`]). Refused only when its system can't be converted at all.
    pub fn in_lonlat_leaving_out(&self) -> std::result::Result<(Cow<'_, Dataset>, usize), String> {
        let to = self.lonlat_conversion()?;
        if to.is_identity() {
            return Ok((Cow::Borrowed(self), 0));
        }
        stop_when_asked(0)?;
        let moved = if self.heights_move_to(raster::Crs::LonLat) { self.height_conversion_to(raster::Crs::LonLat)? } else { None };
        let mut out = self.clone();
        out.held_in = raster::Crs::LonLat;
        let mut unplaced = 0usize;
        out.features.try_geometry_runs(|rows, start| {
            for (i, f) in rows.iter_mut().enumerate() {
                stop_when_asked(start.saturating_add(i))?;
                if let Some(g) = f.geometry.take() {
                    let zm = moved_heights(moved.as_ref(), &g, f.zm.as_deref());
                    f.geometry = zm.is_some().then(|| lonlat_or_left_out(&g, &to)).flatten();
                    if let Some(zm) = zm.flatten() {
                        f.zm = Some(Box::new(zm));
                    }
                    unplaced += usize::from(f.geometry.is_none());
                }
            }
            Ok::<(), String>(())
        })?;
        Ok((Cow::Owned(out), unplaced))
    }

    /// The dataset in `crs`, the system a tool works in when it works in its first input's own
    /// ([`Dataset::in_lonlat`] for longitude/latitude): borrowed while its coordinates are already
    /// there; otherwise a copy held there ([`Dataset::hold_in`]), missing coordinates kept.
    /// Refused as [`Dataset::hold_in`] refuses, naming the first feature with a place `crs` can't
    /// hold.
    pub fn in_crs(&self, crs: raster::Crs) -> std::result::Result<Cow<'_, Dataset>, String> {
        if crs == raster::Crs::LonLat {
            return self.in_lonlat();
        }
        // Not by the identity a drawing laid on Web Mercator's plane has with it (#1971).
        self.engineering_line(crs)?;
        if self.coord_crs().to(crs)?.is_identity() {
            return Ok(Cow::Borrowed(self));
        }
        let mut out = self.clone();
        // A copy for one run, not the layer: a window's rows are converted as they are.
        let windowed = std::mem::take(&mut out.windowed);
        out.hold_in(crs)?;
        out.windowed = windowed;
        Ok(Cow::Owned(out))
    }

    /// A longitude/latitude box in its own coordinates ([`Dataset::coord_crs`]), as
    /// [`raster::Reprojection::extent`] converts it: for asking which features a box reaches, once
    /// for the box rather than once a feature. The box itself while they are
    /// longitude/latitude. A box partly outside what its system holds gives the box of
    /// the part that converts, as [`raster::Reprojection::extent`] does; unlike a streamed source's
    /// `extent_from_lonlat`, it isn't refused. Empty when its system can't be converted, which
    /// longitude/latitude never fails to be (see [`Dataset::extent_to_lonlat`]).
    pub fn extent_from_lonlat(&self, e: &Extent) -> Extent {
        // A box to ask with, not data placed: not a missing grid's loss.
        match raster::Crs::LonLat.to(self.coord_crs()).map(raster::Reprojection::unnoted) {
            Ok(to) => to.extent(e),
            Err(_) => Extent::EMPTY,
        }
    }

    /// `results`, a dataset in longitude/latitude made from this one (a tool's update of it), in
    /// its own coordinates: as it is while they are longitude/latitude; otherwise each geometry
    /// written back as an edit is ([`Dataset::edit_from_lonlat`]), its stored places kept as
    /// stored. Every stored place of `self` is read (for a streamed layer, its window: a place
    /// outside it is converted back, exact to the conversion's round trip, not kept as stored),
    /// but only those the results read as are held, so what is held is as large as the results,
    /// not the layer. Refused, naming the first feature, when one
    /// of its places can't be held in its system. A feature of the results without geometry whose
    /// stored one has a place that can't be given in longitude/latitude, so it was read without it
    /// ([`Dataset::in_lonlat_leaving_out`]), is left as stored, a field the results add empty:
    /// every result field of it is taken from the stored feature (or empty), which assumes the
    /// update's fields are worked out from geometry, as Calculate Geometry Attributes' are, the
    /// only in-place update today. A tool updating attributes alone would need its own values kept.
    pub fn results_from_lonlat(&self, mut results: Dataset) -> std::result::Result<Dataset, String> {
        // Exact through WGS 84 both ways, as the results were read (`in_lonlat`), whatever map
        // the layer is shown on.
        let (read, write) = (self.lonlat_conversion()?, raster::Crs::LonLat.to(self.coord_crs())?);
        if read.is_identity() {
            return Ok(results);
        }
        let mut held = HeldPlaces::default();
        // Each result's geometry read once, not held: the places it wants are kept.
        let any = {
            let mut edits = results.features.rows().filter_map(|r| r.geometry()).peekable();
            let any = edits.peek().is_some();
            if any {
                held.want_only_checking(edits, stop_when_asked)?;
            }
            any
        };
        if any {
            for (i, g) in self.features.rows().filter_map(|r| r.geometry()).enumerate() {
                stop_when_asked(i)?;
                Self::hold_places_by(&read, &g, None, &mut held);
            }
        }
        // The stored features of the results without geometry whose stored geometry has a place or a
        // height that can't be given in longitude/latitude, by id: only those are converted again. The
        // ids of the results without geometry, sorted (8 bytes each, at most the results' count;
        // nothing when every result has geometry), and of the unplaced among them.
        let mut bare: Vec<u64> = results.features.rows().filter(|r| !r.has_geometry()).map(|r| r.id()).collect();
        bare.sort_unstable();
        let mut unplaced = std::collections::HashMap::new();
        if !bare.is_empty() {
            let heights = self.heights_to(raster::Crs::LonLat);
            for (i, f) in self.features.rows().enumerate() {
                stop_when_asked(i)?;
                if bare.binary_search(&f.id()).is_ok()
                    && let Some(g) = f.geometry()
                    && (convert_keeping_missing(&read, &g, &HeldPlaces::default()).is_none() || heights.of(&g, f.zm().as_deref()).is_err())
                {
                    unplaced.insert(f.id(), f);
                }
            }
        }
        let heights = HeightsBack::of(self, |_| true)?;
        // Before the rows are copied out of what shares them.
        stop_when_asked(0)?;
        // The stored rows put back, by position: their values are set after the geometry.
        let mut restored = Vec::new();
        results.features.try_geometry_runs(|rows, start| {
            for (i, f) in rows.iter_mut().enumerate() {
                let i = start.saturating_add(i);
                stop_when_asked(i)?;
                match f.geometry.take() {
                    Some(g) => {
                        let back = heights.as_ref().map(|heights| heights.back(f.id, &g, f.zm.as_deref())).transpose()?.flatten();
                        f.geometry =
                            Some(Self::edit_from_lonlat_by(&write, g, &held).map_err(|e| format!("{}: feature {}: {e}", self.name, f.id))?);
                        if let Some((heights, back)) = heights.as_ref().zip(back) {
                            heights.restore(f, back);
                        }
                    }
                    // Read without its geometry: left as it was, what the results add to it empty, as
                    // nothing was worked out from a geometry it wasn't given.
                    None => {
                        if let Some(stored) = unplaced.get(&f.id) {
                            f.set_shape(stored.shape());
                            restored.push((i, *stored));
                        }
                    }
                }
            }
            Ok::<(), String>(())
        })?;
        let width = results.features.width();
        for (restored_row, (i, stored)) in restored.into_iter().enumerate() {
            stop_when_asked(restored_row)?;
            for (k, field) in results.fields.iter().enumerate().take(width) {
                let v = self.field_index(&field.name).and_then(|j| stored.values().nth(j)).map_or(Value::Null, ValueRef::to_value);
                results.features.set_value(i, k, v);
            }
        }
        results.held_in = self.held_in;
        Ok(results)
    }

    /// `merged`, its features in longitude/latitude as [`Dataset::in_lonlat`] gives them with some
    /// updated, added or left out (an offline area's sync), in its own coordinates: a feature whose
    /// id isn't in `changed` is taken as it holds it, not converted back; a changed one is written
    /// back as [`Dataset::results_from_lonlat`] writes it, holding only the stored places the
    /// changes read as. As it is while its coordinates are longitude/latitude.
    pub fn merged_from_lonlat(
        &self,
        mut merged: Dataset,
        changed: &std::collections::HashSet<u64>,
    ) -> std::result::Result<Dataset, String> {
        let (read, write) = (self.lonlat_conversion()?, raster::Crs::LonLat.to(self.coord_crs())?);
        if read.is_identity() {
            return Ok(merged);
        }
        let own: std::collections::HashMap<u64, RowRef<'_>> = self.features.rows().map(|f| (f.id(), f)).collect();
        let is_changed = |id: u64| changed.contains(&id) || !own.contains_key(&id);
        // Every stored place is read, but only those an edit reads as are kept: what is held is
        // as large as the changes, and a place is found however far its system's inverse is from
        // exact (about a metre and a half in places for Robinson), which no box around the
        // edits would bound. Each edit's geometry is read once, not held.
        let mut held = HeldPlaces::default();
        let any = {
            let mut edits = merged.features.rows().filter(|f| is_changed(f.id())).filter_map(|f| f.geometry()).peekable();
            let any = edits.peek().is_some();
            if any {
                held.want_only_checking(edits, stop_when_asked)?;
            }
            any
        };
        if any {
            for (i, g) in self.features.rows().filter_map(|f| f.geometry()).enumerate() {
                stop_when_asked(i)?;
                Self::hold_places_by(&read, &g, None, &mut held);
            }
        }
        let heights = HeightsBack::of(self, is_changed)?;
        // Before the rows are copied out of what shares them.
        stop_when_asked(0)?;
        merged.features.try_geometry_runs(|rows, start| {
            for (i, f) in rows.iter_mut().enumerate() {
                stop_when_asked(start.saturating_add(i))?;
                if is_changed(f.id) {
                    if let Some(g) = f.geometry.take() {
                        let back = heights.as_ref().map(|heights| heights.back(f.id, &g, f.zm.as_deref())).transpose()?.flatten();
                        f.geometry =
                            Some(Self::edit_from_lonlat_by(&write, g, &held).map_err(|e| format!("{}: feature {}: {e}", self.name, f.id))?);
                        if let Some((heights, back)) = heights.as_ref().zip(back) {
                            heights.restore(f, back);
                        }
                    }
                } else if let Some(o) = own.get(&f.id) {
                    f.set_shape(o.shape());
                }
            }
            Ok::<(), String>(())
        })?;
        merged.held_in = self.held_in;
        Ok(merged)
    }

    /// Pushes a feature with the next id, padding/truncating attributes to the schema.
    pub fn push(&mut self, geometry: Option<Geometry>, attrs: Vec<Value>) {
        self.push_shape(geometry.map(Shape::flat), attrs);
    }

    /// [`Dataset::push`] of a geometry with the heights and measures of its vertices, when `shape`
    /// has them.
    pub fn push_shape(&mut self, shape: Option<Shape>, mut attrs: Vec<Value>) {
        attrs.resize(self.fields.len(), Value::Null);
        self.features.push_with_new_id(shape, attrs);
    }

    /// Pushes a feature with the id one past the last feature's, padding/truncating attributes:
    /// for readers filling a new dataset. The ids are unique only while the rows are in id order;
    /// [`Dataset::push`] gives unique ids in any order, until an id reaches `u64::MAX`.
    pub fn push_next(&mut self, geometry: Option<Geometry>, attrs: Vec<Value>) {
        self.push_next_shape(geometry.map(Shape::flat), attrs);
    }

    /// [`Dataset::push_next`] of a geometry with the heights and measures of its vertices, when
    /// `shape` has them.
    pub fn push_next_shape(&mut self, shape: Option<Shape>, mut attrs: Vec<Value>) {
        attrs.resize(self.fields.len(), Value::Null);
        self.features.push_after_last(shape, attrs);
    }

    /// [`Dataset::push_next_shape`], its memory asked for first.
    pub fn try_push_next_shape(
        &mut self,
        shape: Option<Shape>,
        mut attrs: Vec<Value>,
    ) -> std::result::Result<(), std::collections::TryReserveError> {
        attrs.try_reserve_exact(self.fields.len().saturating_sub(attrs.len()))?;
        attrs.resize(self.fields.len(), Value::Null);
        let last = self.features.row(self.features.len().wrapping_sub(1));
        let id = last.map_or(1, |r| r.id().saturating_add(1));
        self.features.try_push_shape(id, shape, attrs)
    }

    /// Adds a field (if missing) and returns its index.
    pub fn ensure_field(&mut self, name: &str, ty: FieldType) -> usize {
        if let Some(i) = self.field_index(name) {
            return i;
        }
        self.fields.push(Field::new(name, ty));
        self.features.add_column(Value::Null);
        self.fields.len() - 1
    }

    /// [`Dataset::ensure_field`] for several fields, returning their indices in order. The missing
    /// ones are added together, so each row changes once however many there are.
    pub fn ensure_fields<const N: usize>(&mut self, fields: [(&str, FieldType); N]) -> [usize; N] {
        let before = self.fields.len();
        let at = fields.map(|(name, ty)| {
            self.field_index(name).unwrap_or_else(|| {
                self.fields.push(Field::new(name, ty));
                self.fields.len() - 1
            })
        });
        self.features.add_columns(self.fields.len() - before, Value::Null);
        at
    }

    /// The features `rows` keeps, by position; a row past its end counts, so `&[]` keeps them all.
    pub fn kept_features<'a>(&'a self, rows: &'a [bool]) -> impl Iterator<Item = RowRef<'a>> {
        self.features.rows().enumerate().filter(|(r, _)| rows.get(*r).copied().unwrap_or(true)).map(|(_, f)| f)
    }

    /// Numeric (min, max) of a field over the features `rows` keeps, ignoring non-numbers.
    pub fn numeric_range(&self, field: usize, rows: &[bool]) -> Option<(f64, f64)> {
        let mut r: Option<(f64, f64)> = None;
        for f in self.kept_features(rows) {
            if let Some(v) = f.get(field).and_then(ValueRef::as_f64) {
                r = Some(match r {
                    Some((a, b)) => (a.min(v), b.max(v)),
                    None => (v, v),
                });
            }
        }
        r
    }

    /// Distinct display values of a field over the features `rows` keeps, the first `limit` in
    /// Unique Values' order ([`value::sort_class_values`]: by number when they read as numbers).
    pub fn unique_values(&self, field: usize, rows: &[bool], limit: usize) -> Vec<String> {
        self.unique_values_counted(field, rows, limit).0
    }

    /// [`Dataset::unique_values`], and what is past them: how many of the kept features with a
    /// geometry have a value past the first `limit`, and whether those were taken by number.
    pub fn unique_values_counted(&self, field: usize, rows: &[bool], limit: usize) -> (Vec<String>, value::PastClasses) {
        let mut drawn: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for f in self.kept_features(rows) {
            let text = f.get(field).map(|x| x.to_string()).unwrap_or_default();
            *drawn.entry(text).or_insert(0) += usize::from(f.has_geometry());
        }
        // Each value read as a number once, not on every comparison.
        let mut v: Vec<(value::ClassText, usize)> = drawn.into_iter().map(|(t, n)| (value::ClassText::new(t), n)).collect();
        let by_number = value::ClassText::numeric(v.iter().map(|(t, _)| t));
        let order = |a: &(value::ClassText, usize), b: &(value::ClassText, usize)| {
            if by_number { a.0.cmp(&b.0) } else { a.0.text().cmp(b.0.text()) }
        };
        // Only the first `limit` need sorting: the rest are set apart in linear time.
        if limit < v.len() {
            v.select_nth_unstable_by(limit, order);
        }
        let features = v.get(limit..).unwrap_or_default().iter().map(|(_, n)| n).sum();
        v.truncate(limit);
        v.sort_by(order);
        (v.into_iter().map(|(t, _)| t.into_text()).collect(), value::PastClasses { features, by_number })
    }
}

/// Places a dataset already holds, in its own coordinates, by the exact longitude/latitude each
/// reads as: what an edit written back keeps as stored ([`Dataset::edit_from_lonlat`]).
#[derive(Clone, Debug, Default)]
pub struct HeldPlaces {
    places: std::collections::HashMap<(u64, u64), Coord>,
    /// When set, the only readings held from now on ([`HeldPlaces::want_only`]).
    wanted: Option<std::collections::HashSet<(u64, u64)>>,
}

impl HeldPlaces {
    fn key(c: Coord) -> (u64, u64) {
        (c.x.to_bits(), c.y.to_bits())
    }

    /// Adds the places of `g` (those `within` a box, or all), read in longitude/latitude through
    /// `to`.
    fn add(&mut self, to: &raster::Reprojection, g: &Geometry, within: Option<&Extent>) {
        g.for_each_coord(|c| {
            if c.is_finite()
                && within.is_none_or(|e| e.contains(c))
                && let Some(read) = to.point(c)
            {
                let key = Self::key(read);
                if self.wanted.as_ref().is_none_or(|w| w.contains(&key)) {
                    self.places.entry(key).or_insert(c);
                }
            }
        });
    }

    /// From now on, holds only places that one of `edited`'s (in longitude/latitude) reads as and
    /// that isn't held yet: a search of many stored places keeps only those an edit asks for.
    pub fn want_only(&mut self, edited: &[&Geometry]) {
        self.want_only_checking(edited.iter().copied(), |_| Ok(())).unwrap_or_default();
    }

    /// [`HeldPlaces::want_only`], stopping when `check` (given each edit's index) says so, the
    /// places wanted left as they were.
    fn want_only_checking<G: std::borrow::Borrow<Geometry>>(
        &mut self,
        edited: impl IntoIterator<Item = G>,
        mut check: impl FnMut(usize) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String> {
        let mut wanted = std::collections::HashSet::new();
        for (i, g) in edited.into_iter().enumerate() {
            check(i)?;
            g.borrow().for_each_coord(|c| {
                if c.is_finite() && self.get(c).is_none() {
                    wanted.insert(Self::key(c));
                }
            });
        }
        self.wanted = Some(wanted);
        Ok(())
    }

    /// The held place that reads exactly as `c` in longitude/latitude.
    pub fn get(&self, c: Coord) -> Option<Coord> {
        self.places.get(&Self::key(c)).copied()
    }

    pub fn len(&self) -> usize {
        self.places.len()
    }

    pub fn is_empty(&self) -> bool {
        self.places.is_empty()
    }
}

/// Stops a conversion of a whole layer once the command running it was asked to (looked at every
/// 256 features): a layer's conversion takes as long as the layer is large. A single feature
/// converts whole between looks, however many vertices it has (a long coastline is not stopped
/// partway).
fn stop_when_asked(i: usize) -> std::result::Result<(), String> {
    if i.is_multiple_of(256) {
        progress::check().map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// An edit `g` in longitude/latitude in the target system, as [`convert_keeping_missing`], a held
/// place written as held; `None` also when it reaches past 85.05° for Web Mercator, which would
/// hold the place at 85.05°, where it ends, rather than refuse it.
fn edit_into_own(to: &raster::Reprojection, g: &Geometry, held: &HeldPlaces) -> Option<Geometry> {
    let mut clamped = false;
    if to.target() == raster::Crs::WebMercator {
        g.for_each_coord(|c| clamped |= c.is_finite() && c.y.abs() > rustgis_geom::MAX_LAT && held.get(c).is_none());
    }
    if clamped { None } else { convert_keeping_missing(to, g, held) }
}

/// The heights and measures of `g` where converting it to longitude/latitude changes them (`to`,
/// for heights above the ellipsoid), `Some(None)` where they stay; `None` when one can't be converted.
fn moved_heights(to: Option<&raster::heights::HeightConversion>, g: &Geometry, zm: Option<&Zm>) -> Option<Option<Zm>> {
    to.map_or(Some(None), |to| to.heights_of(g, zm).ok())
}

/// Writes heights above the ellipsoid of a layer's longitude/latitude copy ([`Dataset::in_lonlat`])
/// back above that of its own datum.
struct HeightsBack<'a> {
    ds: &'a Dataset,
    to: raster::heights::HeightsTo,
    stored: std::collections::HashMap<u64, RowRef<'a>>,
}

impl<'a> HeightsBack<'a> {
    /// `None` for a layer whose heights are the same in both. One that has none yet can be given some
    /// by what is written back.
    /// Holds a row of the layer for each of those with heights that `written` says are.
    fn of(ds: &'a Dataset, written: impl Fn(u64) -> bool) -> std::result::Result<Option<Self>, String> {
        if ds.crs_block.as_ref().is_none_or(|block| !block.is_ellipsoidal() || ds.held_in == raster::Crs::LonLat) {
            return Ok(None);
        }
        let mut stored = std::collections::HashMap::new();
        for (i, f) in ds.features.rows().enumerate() {
            stop_when_asked(i)?;
            if f.zm().is_some() && written(f.id()) {
                stored.insert(f.id(), f);
            }
        }
        Ok(Some(Self { ds, to: ds.heights_from_lonlat(), stored }))
    }

    /// The heights and measures of feature `id`, whose geometry is still `lonlat`, above the
    /// ellipsoid of the layer's datum; `None` where they stay.
    fn back(&self, id: u64, lonlat: &Geometry, zm: Option<&Zm>) -> std::result::Result<Option<Zm>, String> {
        self.to.of(lonlat, zm).map_err(|e| format!("{}: feature {id}: {e}", self.ds.name))
    }

    /// Gives `f`, whose geometry is written back, the heights `back`: the stored ones when its places
    /// are the stored ones and its heights the ones they were read as. Its measures, which aren't
    /// converted, stay its own.
    fn restore(&self, f: &mut Feature, back: Zm) {
        // Read and written back, a height is within the conversion's rounding, far below 0.01 mm.
        let same = |stored: &[f64]| {
            let back = back.z().unwrap_or_default();
            stored.len() == back.len() && stored.iter().zip(back).all(|(a, b)| (a - b).abs() < 1e-5 || (a.is_nan() && b.is_nan()))
        };
        let row = self.stored.get(&f.id).filter(|s| s.geometry().as_deref() == f.geometry.as_ref());
        let stored = row.and_then(|s| s.zm());
        let stored = stored.as_deref().and_then(Zm::z).filter(|z| same(z));
        f.zm = Some(Box::new(stored.and_then(|z| back.with_heights(z.to_vec())).unwrap_or(back)));
    }
}

/// Why a geometry with a place that `to` can't convert is refused.
fn unplaced_in_lonlat(to: &raster::Reprojection) -> String {
    format!("a place of this feature in {} can't be given in longitude/latitude", to.source().label())
}

/// The longitude (degrees) between the points [`pole_loop_with_edges`] puts along an edge: the
/// area of a polar square then comes within a millionth of its edges' own.
const LOOP_EDGE_STEP: f64 = 0.1;

/// The most points [`Dataset::converted_for_measure`] adds to a geometry: its steps are longer
/// where its loops turn so far, or back and forth so often, that they would take more.
pub(crate) const MAX_LOOP_POINTS: usize = 1 << 14;

/// How far a ring's edges go round in longitude (degrees), either way.
fn degrees_turned(ring: &[Coord]) -> f64 {
    rustgis_geom::pole_loop_steps(ring).map(f64::abs).sum()
}

/// `ring`, which loops around a pole in longitude/latitude, with a point each `step` degrees of
/// longitude along the straight edges it has in its own system (`own`, vertex for vertex). An edge
/// stays as it is where they go round the other way than its ends do, as they do across the edge
/// of a map (from 180° to -180° in Web Mercator), or where one can't be converted.
fn pole_loop_with_edges(to: &raster::Reprojection, own: &[Coord], ring: &[Coord], step: f64) -> Vec<Coord> {
    let mut out = Vec::with_capacity(ring.len() + ((degrees_turned(ring) / step) as usize).min(MAX_LOOP_POINTS));
    let ends = own.iter().zip(own.iter().cycle().skip(1));
    let held = ring.iter().zip(ring.iter().cycle().skip(1));
    for (((a, b), (from, end)), dlon) in ends.zip(held).zip(rustgis_geom::pole_loop_steps(ring)) {
        out.push(*from);
        let pieces = (dlon.abs() / step) as usize;
        let kept = out.len();
        let (mut last, mut along) = (*from, 0.0);
        for i in 1..pieces {
            let t = i as f64 / pieces as f64;
            let Some(c) = to.point(Coord::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)) else {
                along = f64::NAN;
                break;
            };
            along += rustgis_geom::wrap_lon(c.x - last.x);
            last = c;
            // (Within about 11 m a point would read as the pole itself, where such a ring ends.)
            if c.y.abs() < 90.0 - 1.01e-4 {
                out.push(c);
            }
        }
        along += rustgis_geom::wrap_lon(end.x - last.x);
        if pieces > 1 && (along.is_nan() || (along - dlon).abs() >= 1.0) {
            out.truncate(kept);
        }
    }
    out
}

/// `g` in longitude/latitude by `to`, or `None` when a place of it can't be given there: what
/// [`Dataset::in_lonlat_leaving_out`] makes of each feature's geometry.
fn lonlat_or_left_out(g: &Geometry, to: &raster::Reprojection) -> Option<Geometry> {
    convert_keeping_missing(to, g, &HeldPlaces::default())
}

/// `g` converted, its missing coordinates (NaN, infinite) kept as they are and a held place
/// written as held; `None` when a place that is one can't be converted.
fn convert_keeping_missing(to: &raster::Reprojection, g: &Geometry, held: &HeldPlaces) -> Option<Geometry> {
    let lost = std::cell::Cell::new(false);
    let out = g.map_coords(&|c| {
        if !c.is_finite() {
            return c;
        }
        if let Some(own) = held.get(c) {
            return own;
        }
        to.point(c).unwrap_or_else(|| {
            lost.set(true);
            c
        })
    });
    (!lost.get()).then_some(out)
}

/// The counts behind [`Dataset::ambiguous_area_message`], kept a geometry at a time without
/// keeping the geometries: rings whose area is ambiguous, the features holding them, and the
/// features whose place can't be given in longitude/latitude.
pub(crate) struct AreaAmbiguity {
    /// `None` for a local engineering drawing, measured on its plane, which has no poles (#1971).
    to: Option<std::result::Result<raster::Reprojection, String>>,
    rings: usize,
    features: usize,
    unplaced: usize,
}

impl AreaAmbiguity {
    /// Counts for geometries of `ds`, read in longitude/latitude.
    pub(crate) fn for_dataset(ds: &Dataset) -> Self {
        let to = (ds.coord_crs() != raster::Crs::Engineering).then(|| ds.lonlat_conversion());
        Self { to, rings: 0, features: 0, unplaced: 0 }
    }

    /// Counts one geometry.
    pub(crate) fn add(&mut self, g: &Geometry) {
        let Some(to) = &self.to else { return };
        match to.as_ref().map_err(String::clone).and_then(|to| Dataset::converted_for_measure(to, g).ok_or_else(|| unplaced_in_lonlat(to)))
        {
            Ok(g) => {
                let rings = g.ambiguous_area_rings();
                if rings > 0 {
                    self.features += 1;
                    self.rings += rings;
                }
            }
            Err(_) => self.unplaced += 1,
        }
    }

    /// The message [`Dataset::ambiguous_area_message`] gives for what was counted, if any.
    pub(crate) fn message(&self) -> Option<String> {
        let ambiguous = geometry::ambiguous_area_counted(self.rings, self.features);
        let unplaced = (self.unplaced > 0).then(|| {
            format!("area can't be measured for {} feature(s) with a place that can't be given in longitude/latitude", self.unplaced)
        });
        match (ambiguous, unplaced) {
            (Some(a), Some(u)) => Some(format!("{a}; {u}")),
            (a, u) => a.or(u),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lines held in UTM zone 31N: one at Paris and one from 400 km east to 1e9 m east, whose
    /// last place has no place in longitude/latitude.
    fn utm_lines() -> Dataset {
        let utm = raster::Crs::from_epsg(32631).unwrap();
        let mut ds = Dataset::new("lines", GeometryType::Polyline, vec![]);
        let line = |a: (f64, f64), b: (f64, f64)| Some(Geometry::Line(vec![vec![Coord::new(a.0, a.1), Coord::new(b.0, b.1)]]));
        ds.push(line((451_000.0, 5_411_000.0), (452_000.0, 5_412_000.0)), vec![]);
        ds.push(line((400_000.0, 5_300_000.0), (1e9, 5_300_000.0)), vec![]);
        (ds.held_in, ds.crs) = (utm, Some(utm));
        ds
    }

    /// A read's pass over a large layer's places counts on several threads what one counts
    /// alone: the same features placed, unplaced and past longitude/latitude, and the same box.
    #[test]
    fn a_large_reads_places_are_counted_as_on_one_thread() {
        let utm = raster::Crs::from_epsg(32631).unwrap();
        let mut ds = Dataset::new("points", GeometryType::Point, vec![]);
        for i in 0..20_000u32 {
            // Every 97th point lies where UTM can't place it.
            let x = if i % 97 == 0 { 1e9 } else { 400_000.0 + f64::from(i) * 7.0 };
            ds.push(Some(Geometry::Point(Coord::new(x, 5_300_000.0 + f64::from(i % 500) * 11.0))), vec![]);
        }
        (ds.held_in, ds.crs) = (utm, Some(utm));
        let to = ds.lonlat_conversion().map(raster::Reprojection::unnoted).unwrap();
        let threaded = ReadPlaces::on(&ds.features, 4, |g| ReadPlaces::place(g, &to)).unwrap();
        let mut alone = ReadPlaces::default();
        for g in ds.features.rows().filter_map(RowRef::geometry) {
            let (e, ok) = ReadPlaces::place(&g, &to);
            alone.record(e, ok);
        }
        assert_eq!((threaded.placed, threaded.unplaced, threaded.beyond), (alone.placed, alone.unplaced, alone.beyond));
        assert_eq!((threaded.placed, threaded.unplaced), (19_793, 207));
        assert_eq!(threaded.all, alone.all);
    }

    /// A read's pass on several threads places first the first row with a place that converts,
    /// before any other thread starts: a transformer's missing-grid notice looks only at the
    /// first place it converts, so which place that is mustn't depend on the threads.
    #[test]
    fn a_threaded_read_places_its_first_placed_row_first() {
        let mut ds = Dataset::new("points", GeometryType::Point, vec![]);
        for i in 0..20_000u32 {
            ds.push(Some(Geometry::Point(Coord::new(f64::from(i), 0.0))), vec![]);
        }
        // Rows before 300 have no place; the first placed, row 300, is the one to meet first.
        let first = std::sync::Mutex::new(None);
        let counted = ReadPlaces::on(&ds.features, 4, |g| {
            let mut x = 0.0;
            g.for_each_coord(|c| x = c.x);
            if x < 300.0 {
                return (Extent::EMPTY, false);
            }
            first.lock().unwrap().get_or_insert(x);
            (Extent::new(x, 0.0, x, 0.0), true)
        })
        .unwrap();
        assert_eq!(*first.lock().unwrap(), Some(300.0));
        assert_eq!((counted.placed, counted.unplaced), (19_700, 300));
    }

    /// The box in longitude/latitude a pass over every place finds now, keeping nothing.
    fn fresh_lonlat_extent(ds: &Dataset) -> Extent {
        ds.lonlat_extent_of(ds.features.rows().filter_map(RowRef::geometry))
    }

    /// 20,000 lines held in UTM zone 31N, every 97th reaching where UTM has no place, and the
    /// layer's westernmost and northernmost places in rows in the middle.
    fn many_utm_lines() -> Dataset {
        let utm = raster::Crs::from_epsg(32631).unwrap();
        let mut ds = Dataset::new("lines", GeometryType::Polyline, vec![]);
        for i in 0..20_000u32 {
            let (x, y) = (400_000.0 + f64::from(i % 1000) * 13.0, 5_300_000.0 + f64::from(i % 700) * 11.0);
            let end = match i {
                13_337 => Coord::new(250_000.0, y),
                7_001 => Coord::new(x, 5_900_000.0),
                _ if i % 97 == 0 => Coord::new(1e9, y),
                _ => Coord::new(x + 500.0, y + 300.0),
            };
            ds.push(Some(Geometry::Line(vec![vec![Coord::new(x, y), end]])), vec![]);
        }
        (ds.held_in, ds.crs) = (utm, Some(utm));
        ds
    }

    /// A large layer's box in longitude/latitude found on several threads is the one found on
    /// one, which is the box of every place converted, and is what the layer's extent gives.
    #[test]
    fn a_large_layers_lonlat_box_is_found_on_threads_as_on_one() {
        let ds = many_utm_lines();
        let to = ds.drawn_conversion().map(raster::Reprojection::unnoted).unwrap();
        let on = |threads| rows_lonlat_extent(&ds.features, &to, threads, &|| Ok::<(), std::convert::Infallible>(())).unwrap();
        let alone = on(1);
        assert_eq!(alone, fresh_lonlat_extent(&ds));
        for threads in [2, 3, 8] {
            assert_eq!(on(threads), alone, "on {threads} threads");
        }
        assert_eq!(ds.lonlat_extent(), alone);
        // Rows 13,337 and 7,001 hold the westernmost and northernmost places.
        let west = to.point(Coord::new(250_000.0, 5_300_000.0 + f64::from(13_337u32 % 700) * 11.0)).unwrap();
        let north = to.point(Coord::new(400_000.0 + f64::from(7_001u32 % 1000) * 13.0, 5_900_000.0)).unwrap();
        assert_eq!((alone.min_x, alone.max_y), (west.x, north.y));
    }

    /// An export's look at the layer's box in longitude/latitude stops when its run is
    /// cancelled, on whichever thread sees it, and keeps no box; the next look finds the whole box.
    #[test]
    fn a_cancelled_lonlat_box_stops_and_keeps_nothing() {
        let ds = many_utm_lines();
        let utm = ds.coord_crs();
        let probe = std::sync::Arc::new(progress::tests::Counted { after_checks: Some(3), ..Default::default() });
        {
            let _probe = progress::install(Some(probe.clone()));
            assert!(matches!(ds.lonlat_extent_checked(), Err(DataError::Cancelled)));
        }
        assert_eq!(ds.features.kept_lonlat_extent(utm), None, "a stopped look keeps no box");
        assert_eq!(ds.lonlat_extent_checked().unwrap(), fresh_lonlat_extent(&ds));
        assert_eq!(ds.features.kept_lonlat_extent(utm), Some(fresh_lonlat_extent(&ds)));
    }

    /// Checked extent lookup honors Cancel on every path: identity scans between pieces (without
    /// keeping a partial box), cached boxes, and datasets whose CRS cannot be converted.
    #[test]
    fn a_cancelled_lonlat_box_stops_on_identity_cached_and_unconvertible() {
        let mut lonlat = Dataset::new("pts", GeometryType::Point, vec![]);
        for i in 0..(PLACES_PIECE * 3 + 5) {
            let x = -10.0 + (i as f64) * 0.01;
            let y = 40.0 + ((i % 100) as f64) * 0.01;
            lonlat.push(Some(Geometry::Point(Coord::new(x, y))), vec![]);
        }
        let expected = fresh_lonlat_extent(&lonlat);
        let probe = std::sync::Arc::new(progress::tests::Counted { after_checks: Some(2), ..Default::default() });
        {
            let _probe = progress::install(Some(probe));
            assert!(matches!(lonlat.lonlat_extent_checked(), Err(DataError::Cancelled)));
        }
        assert_eq!(lonlat.features.kept_lonlat_extent(raster::Crs::LonLat), None, "a stopped identity look keeps no box");
        assert_eq!(lonlat.lonlat_extent_checked().unwrap(), expected);

        // Cached box still observes an already-cancelled probe.
        let cached = utm_lines();
        let cached_expected = cached.lonlat_extent();
        assert_eq!(cached.features.kept_lonlat_extent(cached.coord_crs()), Some(cached_expected));
        let cancelled = std::sync::Arc::new(progress::tests::Counted { after_checks: Some(0), ..Default::default() });
        {
            let _probe = progress::install(Some(cancelled));
            assert!(matches!(cached.lonlat_extent_checked(), Err(DataError::Cancelled)));
        }

        // Unavailable conversion still observes an already-cancelled probe.
        let mut unconvertible = Dataset::new("bad", GeometryType::Point, vec![]);
        unconvertible.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![]);
        unconvertible.held_in = raster::Crs::Epsg(65_535);
        assert!(unconvertible.drawn_conversion().is_err());
        let cancelled = std::sync::Arc::new(progress::tests::Counted { after_checks: Some(0), ..Default::default() });
        {
            let _probe = progress::install(Some(cancelled));
            assert!(matches!(unconvertible.lonlat_extent_checked(), Err(DataError::Cancelled)));
        }
    }

    /// A whole read's pass over each place keeps the layer's box in longitude/latitude, so its
    /// extent doesn't convert every place again: the box a fresh pass finds, the places of a
    /// feature with one that can't be converted included. A copy shares it; a change to the
    /// geometry, or the layer's system defined as another, finds it again.
    #[test]
    fn a_reads_pass_keeps_the_layers_lonlat_box_until_its_geometry_changes() {
        let mut ds = utm_lines();
        let utm = ds.coord_crs();
        assert_eq!(ds.features.kept_lonlat_extent(utm), None);
        assert_eq!(ds.kept_unplaced_notes().unwrap().len(), 1, "the far line is said");
        let kept = ds.features.kept_lonlat_extent(utm).unwrap();
        assert_eq!(kept, fresh_lonlat_extent(&ds));
        // The far line's first place, 400 km east (about 1.65°E), is in the box; Paris is east of it.
        assert!(kept.min_x < 1.7 && kept.max_x > 2.3, "{kept:?}");
        let copy = ds.clone();
        assert_eq!(copy.lonlat_extent(), kept);

        ds.features.set_geometry(1, Some(Geometry::Point(Coord::new(500_000.0, 5_000_000.0))), &mut crate::ZmDrops::default());
        assert_eq!(ds.features.kept_lonlat_extent(utm), None, "a change to a geometry drops it");
        assert_eq!(ds.lonlat_extent(), fresh_lonlat_extent(&ds));
        assert_ne!(ds.lonlat_extent(), kept);
        assert_eq!(copy.lonlat_extent(), kept, "a copy from before the change keeps its own");

        // Another system for the same numbers (Define Projection): not the box kept for UTM.
        let other = raster::Crs::from_epsg(32632).unwrap();
        ds.held_in = other;
        assert_eq!(ds.lonlat_extent(), fresh_lonlat_extent(&ds));
        assert!(ds.lonlat_extent().min_x > 7.0, "zone 32's central meridian is 9°E");

        // Found with other datum grids than there are now: not taken, and found again for these.
        let stale = utm_lines();
        stale.features.keep_lonlat_extent(utm, u64::MAX, Extent::new(0.0, 0.0, 1.0, 1.0));
        assert_eq!(stale.features.kept_lonlat_extent(utm), None);
        assert_eq!(stale.lonlat_extent(), fresh_lonlat_extent(&stale));
        assert_eq!(stale.features.kept_lonlat_extent(utm), Some(fresh_lonlat_extent(&stale)));

        // Rows added or removed drop it too.
        let mut rows = utm_lines();
        rows.lonlat_extent();
        rows.push(Some(Geometry::Point(Coord::new(600_000.0, 5_600_000.0))), vec![]);
        assert_eq!(rows.features.kept_lonlat_extent(utm), None, "a row added drops it");
        assert_eq!(rows.lonlat_extent(), fresh_lonlat_extent(&rows));
        rows.features.remove_row(2);
        assert_eq!(rows.features.kept_lonlat_extent(utm), None, "a row removed drops it");
        assert_eq!(rows.lonlat_extent(), fresh_lonlat_extent(&rows));
    }

    /// The box in the layer's own coordinates is looked for once, and again after a change to its
    /// geometry or rows. A copy from before the change keeps its own.
    #[test]
    fn a_layers_own_box_is_kept_until_its_geometry_changes() {
        let at = |x: f64, y: f64| Some(Geometry::Point(Coord::new(x, y)));
        let kept = |ds: &Dataset| ds.features.whole.extent.get().copied();
        let mut ds = Dataset::new("own", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        ds.held_in = raster::Crs::Epsg(32631);
        assert_eq!(ds.extent(), Extent::EMPTY);
        ds.push(at(1.0, 2.0), vec![Value::Int(1)]);
        ds.push(at(3.0, 4.0), vec![Value::Int(2)]);
        assert_eq!(kept(&ds), None);
        let first = Extent::new(1.0, 2.0, 3.0, 4.0);
        assert_eq!((ds.extent(), kept(&ds)), (first, Some(first)));

        // The one kept is what is given, with no other look: a box no geometry has shows it.
        let mut marked = ds.clone();
        let mark = Extent::new(0.0, 0.0, 9.0, 9.0);
        marked.features.whole = std::sync::Arc::new(WholeLayer { extent: mark.into(), ..WholeLayer::default() });
        assert_eq!(marked.extent(), mark);
        marked.features.set_geometry(0, at(5.0, 5.0), &mut crate::ZmDrops::default());
        assert_eq!(marked.extent(), Extent::new(3.0, 4.0, 5.0, 5.0));

        let copy = ds.clone();
        ds.features.set_geometry(1, at(7.0, 8.0), &mut crate::ZmDrops::default());
        assert_eq!((ds.extent(), copy.extent()), (Extent::new(1.0, 2.0, 7.0, 8.0), first));
        ds.push(at(-1.0, 0.0), vec![Value::Int(3)]);
        assert_eq!(ds.extent(), Extent::new(-1.0, 0.0, 7.0, 8.0));
        ds.features.remove_row(1);
        assert_eq!(ds.extent(), Extent::new(-1.0, 0.0, 1.0, 2.0));
    }

    /// A Shapefile and a GeoPackage read back held in UTM keep the box their read's pass found,
    /// as a fresh pass finds it.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_file_read_keeps_the_box_its_pass_found() {
        let dir = tempfile::tempdir().unwrap();
        let ds = utm_lines();
        for name in ["lines.shp", "lines.gpkg"] {
            let path = dir.path().join(name);
            io::write_path_to(&ds, &path, ds.coord_crs(), &Default::default()).unwrap();
            let (read, _) = io::read_path(&path).unwrap();
            assert_eq!(read.coord_crs(), ds.coord_crs(), "{name}");
            let kept = read.features.kept_lonlat_extent(read.coord_crs());
            assert_eq!(kept, Some(fresh_lonlat_extent(&read)), "{name}");
        }
    }

    #[test]
    fn saved_rows_widen_an_earlier_part_without_changing_its_values() {
        let mut rows: Vec<_> = (0..columns::PART)
            .map(|i| Feature::new(i as u64 + 1, Some(Geometry::Point(Coord::new(i as f64, 2.0))), vec![Value::Int(-3)]))
            .collect();
        rows.push(Feature::new(100_000, None, vec![Value::Null, Value::Text("late".into())]));
        rows.push(Feature::new(100_001, None, vec![]));

        let saved = serde_json::to_string(&rows).unwrap();
        let features: Features = serde_json::from_str(&saved).unwrap();
        assert_eq!(features.table.parts().iter().map(|p| p.len()).collect::<Vec<_>>(), [columns::PART, 2]);
        for row in &mut rows {
            row.attrs.resize(2, Value::Null);
        }
        assert_eq!(serde_json::to_string(&features).unwrap(), serde_json::to_string(&rows).unwrap());
    }

    #[test]
    fn saved_rows_bound_padding_when_a_late_row_widens_the_table() {
        let mut rows = vec![Feature::new(1, None, vec![]); columns::PART];
        let width = (512 << 20) / (columns::PART * size_of::<Value>()) + 1;
        rows.push(Feature::new(2, None, vec![Value::Null; width]));

        let saved = serde_json::to_string(&rows).unwrap();
        let err = serde_json::from_str::<Features>(&saved).unwrap_err();
        assert!(err.to_string().starts_with("row widths would add too much attribute padding"), "{err}");
    }

    /// A dataset held in another system saves its features there, exactly, with the system
    /// beside them, and reads back held as it was, bit for bit, with no conversion (#2032 C2d):
    /// in UTM, in Robinson and in a system given by its PROJ definition. A window onto a source
    /// saves no rows, and one in longitude/latitude no system, as every release saved them.
    #[test]
    fn a_held_dataset_reads_back_bit_for_bit() {
        let defined =
            raster::Crs::parse("+proj=tmerc +lat_0=0 +lon_0=9 +k=0.9996 +x_0=500000 +y_0=0 +ellps=GRS80 +units=m +no_defs").unwrap();
        let bits = |ds: &Dataset| -> Vec<Vec<(u64, u64)>> {
            ds.features
                .rows()
                .map(|r| {
                    let mut out = Vec::new();
                    if let Some(g) = r.geometry() {
                        g.for_each_coord(|c| out.push((c.x.to_bits(), c.y.to_bits())));
                    }
                    out
                })
                .collect()
        };
        for crs in [raster::Crs::Epsg(32632), raster::Crs::parse("ESRI:54030").unwrap(), defined] {
            let mut ds = Dataset::new("held", GeometryType::Polyline, vec![Field::new("n", FieldType::Integer)]);
            let line = |x: f64| vec![Coord::new(x, 48.7), Coord::new(x + 0.013, 48.71), Coord::new(x + 0.031, 48.69)];
            ds.push(Some(Geometry::Line(vec![line(11.5), line(11.6)])), vec![Value::Int(1)]);
            ds.push(None, vec![Value::Int(2)]);
            ds.push(Some(Geometry::Line(vec![line(8.1)])), vec![Value::Int(3)]);
            ds.hold_in(crs).unwrap();
            // Through JSON text, as a project saves it.
            let saved = serde_json::to_string(&ds).unwrap();
            let held_in = serde_json::from_str::<serde_json::Value>(&saved).unwrap()["held_in"].clone();
            assert_eq!(held_in, serde_json::to_value(crs).unwrap(), "{}", crs.label());
            let back: Dataset = serde_json::from_str(&saved).unwrap();
            assert_eq!(back.coord_crs(), crs, "{}", crs.label());
            assert_eq!(bits(&back), bits(&ds), "{}", crs.label());
            assert_eq!(back.features.len(), 3);
        }
        let mut window = Dataset::new("window", GeometryType::Point, vec![]);
        window.push(Some(Geometry::Point(Coord::new(11.5, 48.7))), vec![]);
        window.hold_in(raster::Crs::Epsg(32632)).unwrap();
        window.windowed = true;
        let v = serde_json::to_value(&window).unwrap();
        assert!(v.get("held_in").is_none() && v["features"] == serde_json::json!([]), "{v}");
        let mut plain = Dataset::new("plain", GeometryType::Point, vec![]);
        plain.push(Some(Geometry::Point(Coord::new(11.5, 48.7))), vec![]);
        let v = serde_json::to_value(&plain).unwrap();
        assert!(v.get("held_in").is_none(), "{v}");
        assert_eq!(serde_json::from_value::<Dataset>(v).unwrap().coord_crs(), raster::Crs::LonLat);
    }

    /// A layer made from another is held as that one is, with its system for exports; one with a
    /// place the system can't hold stays in longitude/latitude with no system of its own.
    #[test]
    fn a_layer_made_from_another_is_held_as_it_is() {
        let utm = raster::Crs::Epsg(32632);
        let mut ds = Dataset::new("made", GeometryType::Point, vec![]);
        ds.push(Some(Geometry::Point(Coord::new(11.5, 48.7))), vec![]);
        ds.hold_as(utm, Some(utm)).unwrap();
        assert_eq!((ds.coord_crs(), ds.crs), (utm, Some(utm)));
        let mut polar = Dataset::new("polar", GeometryType::Point, vec![]);
        polar.push(Some(Geometry::Point(Coord::new(11.5, 89.0))), vec![]);
        assert!(polar.hold_as(raster::Crs::WebMercator, Some(raster::Crs::WebMercator)).is_err());
        assert_eq!((polar.coord_crs(), polar.crs), (raster::Crs::LonLat, None));
    }

    /// Holding converts the rows where they are, with no copy of rows no one else holds; a Cancel,
    /// or a place the system can't hold, found among the last rows changes none of them.
    #[test]
    fn holding_converts_in_place_and_a_cancel_or_refusal_changes_nothing() {
        use crate::progress::tests::Counted;
        let utm = raster::Crs::Epsg(32632);
        let made = |last_lat: f64| {
            let mut ds = Dataset::new("made", GeometryType::Point, vec![]);
            for i in 0..600 {
                let lat = if i == 599 { last_lat } else { 48.0 };
                ds.push(Some(Geometry::Point(Coord::new(11.5, lat))), vec![]);
            }
            ds
        };
        let mut ds = made(48.0);
        let (held, copied) = before_rows_copy(Box::new(|| {}), || ds.hold_in(utm));
        held.unwrap();
        assert!(!copied && ds.coord_crs() == utm, "converted where the rows are");
        let Some(Geometry::Point(c)) = ds.features[0].geometry else { panic!("no point") };
        let expected = raster::Crs::LonLat.to(utm).unwrap().point(Coord::new(11.5, 48.0)).unwrap();
        assert_eq!((c.x.to_bits(), c.y.to_bits()), (expected.x.to_bits(), expected.y.to_bits()));
        // Cancelled at the third check (row 512), after the first rows were looked at.
        let mut ds = made(48.0);
        let before = ds.features.clone();
        let probe = std::sync::Arc::new(Counted { after_checks: Some(2), ..Default::default() });
        {
            let _g = crate::progress::install(Some(probe));
            assert_eq!(ds.hold_in(utm), Err(DataError::Cancelled.to_string()));
        }
        assert!(ds.features.shares(&before) && ds.coord_crs() == raster::Crs::LonLat);
        let mut polar = made(89.0);
        let before = polar.features.clone();
        assert!(polar.hold_in(raster::Crs::WebMercator).unwrap_err().contains("feature 600"));
        assert!(polar.features.shares(&before) && polar.coord_crs() == raster::Crs::LonLat);
    }

    /// A dataset held in another system converts into it, and back, at the same places; one
    /// reaching past where Web Mercator ends, or a window onto a source read in place, is refused
    /// and left as it was.
    #[test]
    fn a_dataset_is_held_where_its_places_convert() {
        let utm = raster::Crs::Epsg(32632);
        let mut ds = Dataset::new("held", GeometryType::Point, vec![]);
        ds.push(Some(Geometry::Point(Coord::new(11.5, 48.7))), vec![]);
        ds.push(Some(Geometry::Point(Coord::new(f64::NAN, 48.7))), vec![]);
        let plain = ds.clone();
        ds.hold_in(utm).unwrap();
        assert_eq!(ds.coord_crs(), utm);
        let Some(Geometry::Point(p)) = ds.features[0].geometry else { panic!("a point") };
        assert_eq!(Some(p), utm.transformer().unwrap().from_lonlat(Coord::new(11.5, 48.7)));
        assert!(matches!(ds.features[1].geometry, Some(Geometry::Point(c)) if c.x.is_nan()));
        ds.hold_in(raster::Crs::LonLat).unwrap();
        let Some(Geometry::Point(back)) = ds.features[0].geometry else { panic!("a point") };
        assert!((back.x - 11.5).abs() < 1e-9 && (back.y - 48.7).abs() < 1e-9, "{back:?}");
        // Past 85.05°: refused, nothing changed.
        let mut polar = plain.clone();
        polar.push(Some(Geometry::Point(Coord::new(0.0, 89.0))), vec![]);
        let before = polar.clone();
        let err = polar.hold_in(raster::Crs::WebMercator).unwrap_err();
        assert!(err.contains("feature 3"), "{err}");
        assert_eq!(polar, before);
        // A window onto a source is read again in longitude/latitude.
        let mut window = plain;
        window.windowed = true;
        assert!(window.hold_in(utm).is_err());
        assert_eq!(window.coord_crs(), raster::Crs::LonLat);
    }

    /// A whole layer's conversion stops once its command is cancelled, part-way through as well as
    /// before it starts, leaving the dataset as it was; without a cancel it runs to the end.
    #[test]
    fn a_whole_layer_conversion_stops_when_cancelled() {
        use std::sync::atomic::Ordering;
        let utm = raster::Crs::Epsg(32632);
        let mut ds = Dataset::new("held", GeometryType::Point, vec![]);
        for i in 0..600 {
            ds.push(Some(Geometry::Point(Coord::new(11.0 + f64::from(i) * 1e-4, 48.7))), vec![]);
        }
        let plain = ds.clone();
        // Cancelled before it starts, or once asked `n` times.
        let before = || {
            let probe = std::sync::Arc::new(progress::tests::Counted::default());
            probe.cancel.store(true, Ordering::Relaxed);
            progress::install(Some(probe))
        };
        let at =
            |n: u64| progress::install(Some(std::sync::Arc::new(progress::tests::Counted { after_checks: Some(n), ..Default::default() })));
        // A conversion checks before its loop, then at features 0, 256 and 512: the third check
        // stops it at feature 256, part-way.
        let midway = || at(2);
        // A write-back first looks over its edits (checks at edits 0, 256 and 512 of 600; at the
        // one edit of a merge changing one feature), reads the held places (checks at features
        // 0, 256 and 512), then checks before its copy and at features 0 and 256 of it: the copy
        // stops at feature 256, part-way.
        let results_midway = || at(8);
        let merge_midway = || at(6);
        for cancel in [&before as &dyn Fn() -> progress::Installed, &midway] {
            let _cancelled = cancel();
            assert!(ds.hold_in(utm).is_err());
            assert_eq!(ds, plain, "a cancelled hold leaves the dataset as it was");
        }
        ds.hold_in(utm).unwrap();
        let held = ds.clone();
        let merged = ds.in_lonlat().unwrap().into_owned();
        type Cancel<'a> = &'a dyn Fn() -> progress::Installed;
        for (cancel, results, merge) in
            [(&before as Cancel, &before as Cancel, &before as Cancel), (&midway, &results_midway, &merge_midway)]
        {
            {
                let _cancelled = cancel();
                assert!(ds.in_lonlat().is_err());
            }
            {
                let _cancelled = results();
                assert!(ds.results_from_lonlat(merged.clone()).is_err());
            }
            {
                let _cancelled = merge();
                assert!(ds.merged_from_lonlat(merged.clone(), &std::collections::HashSet::from([1])).is_err());
            }
            assert_eq!(ds, held);
        }
        let _cancelled = before();
        // Said in words, read back as a cancel by those that wrap it.
        assert!(matches!(ds.in_lonlat().map_err(DataError::of_conversion), Err(DataError::Cancelled)));
        assert!(matches!(DataError::of_conversion("no such system".into()), DataError::Format(_)));
    }

    #[test]
    fn row_copies_can_use_all_the_available_room() {
        let (_, fired) = before_rows_copy_past(10, Box::new(|| panic!("these copies fit")), || {
            rows_copy::fire(4);
            rows_copy::fire(6);
        });
        assert!(!fired);
        assert!(before_rows_copy_past(10, Box::new(|| {}), || rows_copy::fire(11)).1);
        assert!(before_rows_copy(Box::new(|| {}), || rows_copy::fire(0)).1);
    }

    #[test]
    fn adding_a_column_charges_for_its_cells_and_table_metadata() {
        let input = Features::from(vec![Feature::new(1, None, vec![])]);
        let budget = input.column_edit_bytes(true) as u64;
        let mut features = input.clone();
        let ((), fired) = before_rows_copy_past(budget - 1, Box::new(|| {}), || features.add_column(Value::Null));
        assert!(fired);
        assert_eq!(features.value(0, 0), &Value::Null);

        let mut features = input.clone();
        let ((), fired) = before_rows_copy_past(budget, Box::new(|| {}), || features.add_column(Value::Null));
        assert!(!fired);
        let ((), fired) = before_rows_copy(Box::new(|| panic!("no existing column was copied")), || features.add_column(Value::Null));
        assert!(!fired);
    }

    /// The most an edit of rows allocates, as the edit gate reads it ([`Piece::rebuilt_bytes`]
    /// beside each piece's size), covers deleting rows from chunks kept as numbers: the rows left
    /// are rebuilt as values, three times the numbers, while the snapshot keeps the numbers.
    #[test]
    fn deleting_rows_of_typed_chunks_fits_in_what_the_edit_gate_charges() {
        let rows: Vec<Feature> = (0..4 * columns::PART).map(|i| Feature::new(i as u64 + 1, None, vec![Value::Int(i as i64)])).collect();
        let input = Features::from(rows);
        let stored = input.pieces().map(|p| p.measure(memory::allocation_block)).sum::<usize>() as u64;
        let bound = input.pieces().map(|p| p.measure(memory::allocation_block).max(p.rebuilt_bytes())).sum::<usize>() as u64;
        let delete = |features: &mut Features| features.retain_rows(|r| !r.id().is_multiple_of(100));
        let mut features = input.clone();
        let ((), fired) = before_rows_copy_past(bound, Box::new(|| panic!("the delete fits in the bound")), || delete(&mut features));
        assert!(!fired);
        assert_eq!(features.len(), 4 * columns::PART - 4 * columns::PART / 100);
        // The stored size alone is too small for it.
        let mut features = input.clone();
        assert!(before_rows_copy_past(stored, Box::new(|| {}), || delete(&mut features)).1);
    }

    /// Columns cancelled before their first row charge nothing: a room too small for them doesn't
    /// call the hook, which may let go of what it set aside.
    #[test]
    fn columns_cancelled_before_their_first_row_charge_nothing() {
        let mut features = Features::from(vec![Feature::new(1, None, vec![])]);
        let (result, fired) =
            before_rows_copy_past(0, Box::new(|| panic!("nothing was charged")), || features.try_add_columns(1, Value::Null, || Err(())));
        assert_eq!(result, Err(()));
        assert!(!fired);
    }

    #[test]
    fn cancellation_reaches_restoring_attributes_to_unplaced_rows() {
        let mut ds = Dataset::new("held", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        ds.held_in = raster::Crs::Epsg(4269);
        ds.push(Some(Geometry::Point(Coord::new(1000.0, 1000.0))), vec![Value::Text("stored".into())]);
        let mut result = Dataset::new("result", GeometryType::Point, ds.fields.clone());
        result.push(None, vec![Value::Null]);
        let restored = ds.results_from_lonlat(result.clone()).unwrap();
        assert_eq!(restored.features.value(0, 0), &Value::Text("stored".into()));
        // One check for the unplaced scan, one before write-back and one for its geometry.
        let probe = std::sync::Arc::new(progress::tests::Counted { after_checks: Some(3), ..Default::default() });
        let _guard = progress::install(Some(probe));
        assert!(matches!(ds.results_from_lonlat(result), Err(e) if e == DataError::Cancelled.to_string()));
    }

    /// A row put back as stored comes back whole: with the heights of its vertices, and not with
    /// those the results or the merge carry for it (#726).
    #[test]
    fn rows_put_back_as_stored_keep_their_heights() {
        let tall = |g: &Geometry, z: f64| Shape::with_zm(g.clone(), Zm::new(Some(vec![z]), None).unwrap()).ok();
        // A row the results were worked out without, as its place has no longitude/latitude.
        let mut ds = Dataset::new("held", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        ds.held_in = raster::Crs::Epsg(4269);
        let nowhere = Geometry::Point(Coord::new(1000.0, 1000.0));
        ds.push(Some(nowhere.clone()), vec![Value::Text("stored".into())]);
        ds.features.set_shape(0, tall(&nowhere, 7.0), &mut crate::ZmDrops::default());
        let mut result = Dataset::new("result", GeometryType::Point, ds.fields.clone());
        result.push(None, vec![Value::Null]);
        let restored = ds.results_from_lonlat(result).unwrap();
        assert_eq!(restored.features.row(0).unwrap().shape(), tall(&nowhere, 7.0));
        // A row a merge left as it was, whatever the merged copy holds for it.
        let mut ds = Dataset::new("held", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        ds.push(Some(Geometry::Point(Coord::new(11.1, 48.7))), vec![Value::Text("stored".into())]);
        ds.hold_in(raster::Crs::Epsg(32632)).unwrap();
        let stored = ds.features.row(0).unwrap().geometry().map(Cow::into_owned).unwrap();
        ds.features.set_shape(0, tall(&stored, 7.0), &mut crate::ZmDrops::default());
        let lonlat = ds.in_lonlat().unwrap().into_owned();
        let there = lonlat.features.row(0).unwrap().geometry().map(Cow::into_owned).unwrap();
        assert_eq!(lonlat.features.row(0).unwrap().shape(), tall(&there, 7.0));
        for carried in [Some(Shape::flat(there.clone())), tall(&there, 9.0)] {
            let mut merged = lonlat.clone();
            merged.features.set_shape(0, carried, &mut crate::ZmDrops::default());
            let back = ds.merged_from_lonlat(merged, &std::collections::HashSet::new()).unwrap();
            assert_eq!(back.features.row(0).unwrap().shape(), tall(&stored, 7.0));
        }
    }

    /// A merge in longitude/latitude written back to a held dataset: what it left as it was stays
    /// as stored, a changed feature keeps the places it didn't move, and only a moved or new place
    /// is converted.
    #[test]
    fn a_merge_converts_back_only_what_it_changed() {
        // UTM, and Robinson, whose inverse is a metre or so from exact in places.
        for crs in [raster::Crs::Epsg(32632), raster::Crs::parse("ESRI:54030").unwrap()] {
            let mut ds = Dataset::new("held", GeometryType::Point, vec![Field::new("NAME", FieldType::Text)]);
            for (i, x) in [11.1, 11.3, 11.5].into_iter().enumerate() {
                ds.push(Some(Geometry::Point(Coord::new(x, 48.7 + 0.01 * i as f64))), vec![Value::Text(format!("p{i}"))]);
            }
            ds.hold_in(crs).unwrap();
            let mut merged = ds.in_lonlat().unwrap().into_owned();
            let mut rows: Vec<Feature> = merged.features.iter().cloned().collect();
            let ids: Vec<u64> = rows.iter().map(|f| f.id).collect();
            rows[1].attrs[0] = Value::Text("renamed".into());
            let Some(Geometry::Point(moved)) = &mut rows[2].geometry else { panic!("a point") };
            moved.y += 0.001;
            let moved = *moved;
            let new = Coord::new(11.4, 48.75);
            rows.push(Feature { id: 99, geometry: Some(Geometry::Point(new)), ..rows[0].clone() });
            merged.features = rows.into();
            let changed = std::collections::HashSet::from([ids[1], ids[2], 99]);
            let back = ds.merged_from_lonlat(merged, &changed).unwrap();
            assert_eq!(back.coord_crs(), crs);
            let to = crs.transformer().unwrap();
            let stored: Vec<_> = ds.features.iter().map(|f| f.geometry.clone()).collect();
            let got: Vec<_> = back.features.iter().map(|f| f.geometry.clone()).collect();
            assert_eq!(got.len(), 4);
            assert_eq!(got[0], stored[0]);
            assert_eq!(got[1], stored[1]);
            assert_eq!(back.features.get(1).unwrap().attrs[0], Value::Text("renamed".into()));
            assert_eq!(got[2], Some(Geometry::Point(to.from_lonlat(moved).unwrap())));
            assert_eq!(got[3], Some(Geometry::Point(to.from_lonlat(new).unwrap())));
        }
    }

    /// An export in Web Mercator counts the places past where it ends by their latitude, from the
    /// system the layer holds its coordinates in (UTM 32N here): one at 86° N, not every northing.
    #[test]
    fn web_mercators_end_is_counted_by_latitude() {
        let utm = raster::Crs::Epsg(32632);
        let mut ds = Dataset::new("held", GeometryType::Point, vec![]);
        for lat in [48.7, 86.0] {
            ds.push(Some(Geometry::Point(Coord::new(9.0, lat))), vec![]);
        }
        ds.hold_in(utm).unwrap();
        assert_eq!(ds.coord_crs(), utm);
        let note = web_mercator_note(&[(&ds, ds.extent())], "out.gpkg");
        assert_eq!(note, web_mercator_said(&[("held", Some(1))], "out.gpkg"));
        assert_eq!(note.and_then(|n| n.loss), Some(loss::LossCode::ChangedPosition));
        // Within 85.05°, as its kept box in longitude/latitude tells: nothing, though its
        // northings are far past 85.05 read as degrees.
        ds.features.remove_row(1);
        ds.lonlat_extent();
        assert!(ds.features.kept_lonlat_extent(utm).is_some());
        assert_eq!(web_mercator_note(&[(&ds, ds.extent())], "out.gpkg"), None);
    }

    /// Analysis and measurement read a longitude/latitude dataset as it is: no copy, and the
    /// measure and the area check of the geometry itself.
    #[test]
    fn a_lonlat_dataset_is_read_as_it_is() {
        let ring = vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(1.0, 1.0), Coord::new(0.0, 1.0), Coord::new(0.0, 0.0)];
        let g = Geometry::Polygon(vec![vec![ring]]);
        let mut d = Dataset::new("t", GeometryType::Polygon, Vec::new());
        d.push(Some(g.clone()), Vec::new());
        assert!(matches!(d.in_lonlat(), Ok(Cow::Borrowed(b)) if std::ptr::eq(b, &d)));
        assert_eq!(d.wgs84_measure(&g, Measure::Area), Ok(g.wgs84_measure(Measure::Area)));
        assert!(d.wgs84_measure(&g, Measure::Area).unwrap().is_some_and(|a| a > 1.2e10));
        assert_eq!(d.ambiguous_area_message(std::iter::once(&g)), None);
        let results = d.clone();
        assert_eq!(d.results_from_lonlat(results.clone()).map(|r| r.features), Ok(results.features));
    }

    /// A ring around a pole in a projected system is measured with the straight edges it has there,
    /// however few its vertices (#5280); one in longitude/latitude, or across the edge of a map,
    /// with those between its vertices, as before.
    #[test]
    fn a_projected_ring_around_a_pole_is_measured_by_its_own_edges() {
        let square = |around: (f64, f64), pieces: usize| {
            let corners = [(-1e5, -1e5), (1e5, -1e5), (1e5, 1e5), (-1e5, 1e5), (-1e5, -1e5)].map(|(x, y)| (x + around.0, y + around.1));
            let mut ring: Vec<Coord> = corners
                .windows(2)
                .flat_map(|w| (0..pieces).map(|i| (w[0], w[1], i as f64 / pieces as f64)))
                .map(|(a, b, t)| Coord::new(a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t))
                .collect();
            ring.push(Coord::new(corners[4].0, corners[4].1));
            Geometry::Polygon(vec![vec![ring]])
        };
        let mut d = Dataset::new("polar", GeometryType::Polygon, Vec::new());
        // The pole at the square's middle, near a side, and on the other side's own hemisphere.
        for (epsg, around) in
            [(3413, (0.0, 0.0)), (3413, (90_000.0, 0.0)), (3413, (99_900.0, 40_000.0)), (3413, (99_995.0, 0.0)), (3031, (0.0, 0.0))]
        {
            d.crs = raster::Crs::from_epsg(epsg);
            d.held_in = d.crs.unwrap();
            let measure = |g: &Geometry, m| d.wgs84_measure(g, m).unwrap().unwrap();
            let (few, many) = (square(around, 1), square(around, 5000));
            for m in [Measure::Area, Measure::Perimeter] {
                let (few, many) = (measure(&few, m), measure(&many, m));
                assert!((few / many - 1.0).abs() < 1e-4, "{epsg} {around:?} {m:?}: {few} for {many}");
            }
            // About 200 km by 200 km on the ground, not half as much again.
            assert!((4.0e10..4.4e10).contains(&measure(&few, Measure::Area)), "{epsg} {around:?}");
        }
        // A corner at the pole, or a few metres past it: the same triangle, not the whole Earth.
        (d.crs, d.held_in) = (raster::Crs::from_epsg(3413), raster::Crs::from_epsg(3413).unwrap());
        let triangle = |x: f64| {
            let ring = [(x, 0.0), (-1e5, 1e5), (-1e5, -1e5)].map(|(x, y)| Coord::new(x, y));
            d.wgs84_measure(&Geometry::Polygon(vec![vec![ring.to_vec()]]), Measure::Area).unwrap().unwrap()
        };
        for x in [0.02, 5.0, 15.0, 30.0] {
            assert!((triangle(x) / triangle(0.0) - 1.0).abs() < 1e-3, "{x}: {} for {}", triangle(x), triangle(0.0));
        }
        // One of 10 m around the pole is its 75 square metres, over the scale there.
        let small = [(10.0, 0.0), (-5.0, 5.0), (-5.0, -5.0)].map(|(x, y)| Coord::new(x, y)).to_vec();
        let small = d.wgs84_measure(&Geometry::Polygon(vec![vec![small]]), Measure::Area).unwrap().unwrap();
        assert!((75.0..85.0).contains(&small), "{small}");
        // Across the edge of the map, and in degrees of another datum: between the vertices.
        for (crs, own) in [
            (raster::Crs::WebMercator, [-120.0f64, 0.0, 120.0].map(|x| Coord::new(x * 111_319.490_793, 1.8e7))),
            (raster::Crs::from_epsg(4267).unwrap(), [-120.0, 0.0, 120.0].map(|x| Coord::new(x, 80.0))),
        ] {
            let to = crs.to(raster::Crs::LonLat).unwrap();
            let g = Geometry::Polygon(vec![vec![own.to_vec()]]);
            let (plain, measured) = (Dataset::converted_to_lonlat(&to, &g).unwrap(), Dataset::converted_for_measure(&to, &g).unwrap());
            assert_eq!(plain.pole_loop_rings(), 1);
            let area = |g: &Geometry| g.wgs84_measure(Measure::Area).unwrap();
            assert!((area(&measured) / area(&plain) - 1.0).abs() < 1e-9);
        }
        // Turning back and forth: the points added are bounded.
        let to = raster::Crs::from_epsg(3413).unwrap().to(raster::Crs::LonLat).unwrap();
        let ring: Vec<Coord> = (0..145).map(|i| f64::from(i) * 2.5).map(|a: f64| Coord::new(1e5 * a.cos(), 1e5 * a.sin())).collect();
        let g = Geometry::Polygon(vec![vec![ring.clone()], vec![ring]]);
        assert_eq!(Dataset::converted_to_lonlat(&to, &g).unwrap().pole_loop_rings(), 2);
        let added = Dataset::converted_for_measure(&to, &g).unwrap().coord_count() - g.coord_count();
        assert!((1..=MAX_LOOP_POINTS).contains(&added), "{added}");
    }

    /// An edit's conversion keeps a missing coordinate (NaN) as it is, as edits in
    /// longitude/latitude do, converts the rest, and refuses a place that can't be converted:
    /// UTM 32N can't bring back one on the equator 90° from its central meridian.
    #[test]
    fn an_edits_conversion_keeps_missing_coordinates() {
        let to = raster::Crs::LonLat.to(raster::Crs::Epsg(32632)).unwrap();
        let t = raster::Crs::Epsg(32632).transformer().unwrap();
        let g = Geometry::Line(vec![vec![Coord::new(9.0, 47.0), Coord::new(f64::NAN, 47.0)]]);
        let Some(Geometry::Line(parts)) = convert_keeping_missing(&to, &g, &HeldPlaces::default()) else { panic!("converted") };
        assert_eq!(parts[0][0], t.from_lonlat(Coord::new(9.0, 47.0)).unwrap());
        assert!(parts[0][1].x.is_nan() && parts[0][1].y == 47.0, "{:?}", parts[0][1]);
        let lost = Geometry::Line(vec![vec![Coord::new(9.0, 47.0), Coord::new(99.0, 0.0)]]);
        assert!(convert_keeping_missing(&to, &lost, &HeldPlaces::default()).is_none());
        // Web Mercator would hold 89° at 85.05°: an edit reaching there is refused; one within
        // 85.05°, or missing a coordinate, is written.
        let merc = raster::Crs::LonLat.to(raster::Crs::WebMercator).unwrap();
        assert!(edit_into_own(&merc, &Geometry::Point(Coord::new(10.0, 89.0)), &HeldPlaces::default()).is_none());
        assert!(edit_into_own(&merc, &Geometry::Point(Coord::new(10.0, 80.0)), &HeldPlaces::default()).is_some());
        assert!(edit_into_own(&merc, &Geometry::Point(Coord::new(10.0, f64::NAN)), &HeldPlaces::default()).is_some());
        assert!(edit_into_own(&merc, &Geometry::Point(Coord::new(f64::NAN, 89.0)), &HeldPlaces::default()).is_some());
    }

    /// An edit written back keeps every place it didn't move exactly as stored, even through
    /// Robinson, whose inverse is approximate; a moved or inserted place is converted, and one
    /// snapped to another feature's place takes that place as stored. Moved places checked with
    /// PROJ 9.6.0: `printf "21 61\n25 65\n" | cs2cs -f %.6f +proj=longlat +datum=WGS84 +to ESRI:54030`.
    #[test]
    fn an_edit_written_back_keeps_what_it_did_not_move() {
        let rob = raster::Crs::parse("ESRI:54030").unwrap();
        let (to_own, to_lonlat) = (raster::Crs::LonLat.to(rob).unwrap(), rob.to(raster::Crs::LonLat).unwrap());
        let own = |c: Coord| to_own.point(c).unwrap();
        let stored: Vec<Coord> = [(10.0, 50.0), (20.0, 60.0), (30.0, 70.0), (170.0, 80.0)].map(|(x, y)| own(Coord::new(x, y))).to_vec();
        let other = own(Coord::new(-40.0, 30.5));
        let (feature, neighbour) = (Geometry::Line(vec![stored.clone()]), Geometry::Point(other));
        let mut held = HeldPlaces::default();
        held.add(&to_lonlat, &feature, None);
        held.add(&to_lonlat, &neighbour, None);
        assert_eq!(held.len(), 5);
        // Wanting only one reading, a search holds no other.
        let mut only = HeldPlaces::default();
        only.want_only(&[&Geometry::Point(to_lonlat.point(other).unwrap())]);
        only.add(&to_lonlat, &feature, None);
        only.add(&to_lonlat, &neighbour, None);
        assert_eq!(only.len(), 1);
        // As the edit reads them: the feature's places in longitude/latitude.
        let read: Vec<Coord> = stored.iter().map(|c| to_lonlat.point(*c).unwrap()).collect();
        let snapped = to_lonlat.point(other).unwrap();
        // The second place moved, one inserted after it, and the last snapped to the neighbour.
        let edited = Geometry::Line(vec![vec![read[0], Coord::new(21.0, 61.0), Coord::new(25.0, 65.0), read[2], read[3], snapped]]);
        let Some(Geometry::Line(parts)) = edit_into_own(&to_own, &edited, &held) else { panic!("written") };
        let out = &parts[0];
        for (i, s) in [(0, 0), (3, 2), (4, 3)] {
            assert_eq!((out[i].x.to_bits(), out[i].y.to_bits()), (stored[s].x.to_bits(), stored[s].y.to_bits()), "place {i}");
        }
        assert_eq!((out[5].x.to_bits(), out[5].y.to_bits()), (other.x.to_bits(), other.y.to_bits()));
        for (c, proj) in [(out[1], (1569350.169588, 6433621.288413)), (out[2], (1794351.609176, 6816459.832181))] {
            assert!((c.x - proj.0).abs() < 1e-3 && (c.y - proj.1).abs() < 1e-3, "{c:?} vs PROJ {proj:?}");
        }
        // Without them held, the same edit is converted whole, as a fresh drawing is.
        let Some(Geometry::Line(whole)) = edit_into_own(&to_own, &edited, &HeldPlaces::default()) else { panic!("written") };
        assert_eq!(whole[0][1], out[1]);
    }

    #[test]
    fn an_io_error_keeps_its_source() {
        let e = DataError::Io(std::io::Error::new(std::io::ErrorKind::NotFound, "gone"));
        let source = std::error::Error::source(&e).map(ToString::to_string);
        assert_eq!(source.as_deref(), Some("gone"));
    }

    #[test]
    fn features_are_shared_until_changed() {
        let mut d = Dataset::new("t", GeometryType::Point, vec![Field::new("a", FieldType::Integer)]);
        d.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Int(5)]);
        let mut copy = d.clone();
        assert!(copy.features.shares(&d.features));
        // Reading doesn't copy; the first change does, and only the changed copy sees it.
        assert_eq!(copy.features.len(), 1);
        assert!(copy.features.shares(&d.features));
        copy.push(Some(Geometry::Point(Coord::new(3.0, 4.0))), vec![Value::Int(6)]);
        assert!(!copy.features.shares(&d.features));
        assert_eq!((d.features.len(), copy.features.len()), (1, 2));
        for row in 0..copy.features.len() {
            copy.features.set_value(row, 0, Value::Int(0));
        }
        assert_eq!(d.value(0, 0), &Value::Int(5));
        assert_ne!(copy, d);
        let back: Features = serde_json::from_str(&serde_json::to_string(&copy.features).unwrap()).unwrap();
        assert_eq!(back, copy.features);
    }

    #[test]
    fn windowed_features_are_not_saved() {
        let mut d = Dataset::new("t", GeometryType::Point, vec![Field::new("a", FieldType::Integer)]);
        d.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Int(5)]);
        let back: Dataset = serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
        assert_eq!(back, d);
        d.windowed = true;
        let back: Dataset = serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
        assert!(back.features.is_empty() && !back.windowed);
        assert_eq!(back.fields, d.fields);
    }

    #[test]
    fn push_pads_attrs_and_assigns_ids() {
        let mut d = Dataset::new("t", GeometryType::Point, vec![Field::new("a", FieldType::Integer), Field::new("b", FieldType::Text)]);
        d.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Int(5)]);
        d.push(None, vec![Value::Int(1), Value::Null, Value::Int(9)]);
        assert_eq!(d.features[0].attrs.len(), 2);
        assert_eq!(d.features[1].attrs.len(), 2);
        assert_eq!(d.features[1].id, 2);
        assert_eq!(d.numeric_range(0, &[]), Some((1.0, 5.0)));
        assert_eq!(d.numeric_range(0, &[false]), Some((1.0, 1.0)));
        assert_eq!(d.numeric_range(0, &[false, false]), None);
        assert_eq!(d.unique_values(0, &[true, false], 10), vec!["5"]);
        assert_eq!(d.value(99, 99), &Value::Null);
    }

    /// #1340: a numeric field's distinct values are in numeric order, and the first `limit` kept
    /// are the smallest; a text field's keep text order.
    #[test]
    fn unique_values_of_a_numeric_field_are_in_numeric_order() {
        let point = || Some(Geometry::Point(Coord::new(0.0, 0.0)));
        let fields = vec![Field::new("i", FieldType::Integer), Field::new("r", FieldType::Double), Field::new("t", FieldType::Text)];
        let mut d = Dataset::new("t", GeometryType::Point, fields);
        for (i, r, t) in [(100, 10.0, "b"), (9, 2.5, "A"), (10, -1.0, "10"), (9, 10.0, "9")] {
            d.push(point(), vec![Value::Int(i), Value::Float(r), Value::Text(t.into())]);
        }
        d.push(point(), vec![Value::Null, Value::Null, Value::Null]);
        assert_eq!(d.unique_values(0, &[], 10), ["9", "10", "100", "<Null>"]);
        assert_eq!(d.unique_values(1, &[], 10), ["-1", "2.5", "10", "<Null>"]);
        assert_eq!(d.unique_values(2, &[], 10), ["10", "9", "<Null>", "A", "b"], "text keeps its order");
        // The first two are the two smallest, and the features past them are counted.
        let (first, past) = d.unique_values_counted(0, &[], 2);
        assert_eq!(first, ["9", "10"]);
        assert_eq!(past, value::PastClasses { features: 2, by_number: true });
        assert_eq!(d.unique_values_counted(0, &[], 10).1.features, 0);
        assert_eq!(d.unique_values_counted(2, &[], 10).1, value::PastClasses { features: 0, by_number: false });
        // Only kept features count, and only those with a geometry (one without draws nothing).
        d.push(None, vec![Value::Int(500)]);
        assert_eq!(d.unique_values_counted(0, &[], 2).1.features, 2);
        assert_eq!(d.unique_values_counted(0, &[true, true, true, true, false], 2).1.features, 1);
        // (A row past the end of `rows` is kept.)
        assert_eq!(d.unique_values(0, &[false, false, true, false, false, false], 10), ["10"]);
        // A text value in a numeric field (a hostile file) orders the field as text, and says so
        // though the values kept are numbers.
        d.push(point(), vec![Value::Text("x".into())]);
        let (first, past) = d.unique_values_counted(0, &[], 3);
        assert_eq!(first, ["10", "100", "500"]);
        assert_eq!(past, value::PastClasses { features: 4, by_number: false });
    }

    #[test]
    fn push_keeps_the_largest_id_instead_of_searching_for_it() {
        let mut d = Dataset::new("t", GeometryType::Point, vec![]);
        for _ in 0..3 {
            d.push(None, vec![]);
        }
        assert_eq!(d.features.max_id, Some(3));
        // A kept largest id is what the next push uses: it doesn't search the rows again,
        // so building a layer of n features is linear, not quadratic (#1227).
        d.features.max_id = Some(100);
        d.push(None, vec![]);
        assert_eq!(d.features.last().map(|f| f.id), Some(101));
        // Any other change may change ids, so the next push searches once.
        d.features.set_id(0, 500);
        assert_eq!(d.features.max_id, None);
        d.push(None, vec![]);
        assert_eq!(d.features.last().map(|f| f.id), Some(501));
        d.features.retain_rows(|f| f.id() != 501);
        d.push(None, vec![]);
        let ids: Vec<u64> = d.features.iter().map(|f| f.id).collect();
        assert_eq!(ids, vec![500, 2, 3, 101, 501]);
        // Rows built elsewhere start without one; a clone keeps it with the rows it shares.
        let mut from: Dataset = Dataset::new("u", GeometryType::Point, vec![]);
        from.features = vec![Feature::new(7, None, vec![])].into();
        assert_eq!(from.features.max_id, None);
        from.push(None, vec![]);
        let mut copy = from.clone();
        assert_eq!(copy.features.max_id, Some(8));
        copy.push(None, vec![]);
        assert_eq!(copy.features.last().map(|f| f.id), Some(9));
        assert_eq!(from.features.len(), 2);
        // push_next keeps a known largest id, so mixing it with push stays linear.
        copy.push_next(None, vec![]);
        assert_eq!(copy.features.max_id, Some(10));
        copy.push(None, vec![]);
        assert_eq!(copy.features.last().map(|f| f.id), Some(11));
    }
}
