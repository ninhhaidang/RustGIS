//! Vector readers and writers: GeoJSON, CSV (with longitude/latitude columns) and Shapefile.

use std::borrow::Cow;
use std::cell::Cell;
use std::path::Path;
use std::sync::atomic::AtomicUsize;

use serde::ser::{Serialize, SerializeMap, Serializer};
use serde_json::{Map, Value as Json, json};

use crate::capped::Limit;
use crate::columns::{CellBytes, ReadBuilder};
use crate::formats::{CrsSupport, by_extension};
use crate::memory::allocation_block;
use crate::raster::{Crs, planetary};
use crate::source::parquet::ParquetLayout;
use crate::{Coord, DataError, Dataset, Field, FieldType, Geometry, GeometryType, ReadReport, Result, Value, ValueRef};

pub use crate::dbf::{CPG_SPELLINGS, DBF_SPELLINGS};

mod geojson_file;
pub(crate) mod vector_read;
use vector_read::Mode;
pub use vector_read::{ReadInput, ReadOptions, ReadSource, read};

pub(crate) mod vector_write;
use vector_write::{ByteWriter, Losses, PathInput, PathWriter, TextInput, TextWriter};

mod shapefile_encode;
#[cfg(not(target_arch = "wasm32"))]
mod shapefile_export;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use shapefile_export::write_chunks as write_shapefile_chunks;

/// Largest file read into memory in the browser, on a 32-bit build, or on a computer whose memory
/// isn't known (256 MiB): the floor of [`max_bytes`]. Also where a file stops being read whole and
/// is read in place instead (a GeoJSON file, a Shapefile), or handed to GDAL (an OpenStreetMap
/// extract), whatever the memory: those readers don't need it in memory.
pub const BYTES_FLOOR: u64 = 256 << 20;

/// The most [`max_bytes`] grows to, however much memory the computer has (4 GiB).
pub const BYTES_CEILING: u64 = 4 << 30;

/// The memory a file read whole takes for each byte of it, at its peak, as measured adding files
/// of about 200 MiB from the command line (#2408):
/// - CityGML, LoD 2 buildings of seven surfaces: about 1.7;
/// - GeoJSON polygons of 40 vertices and 8 attributes, read whole: about 2.8;
/// - KML polygons of 40 vertices and 2 attributes: about 5.7;
/// - GeoJSON points with 30 one-letter attributes, read whole, about the most a byte costs: about
///   7.75.
///
/// Planned at 8: at the limit, even the costliest measured takes about a quarter of the memory.
pub(crate) const MEMORY_PER_BYTE: u64 = 8;

/// Largest file read into memory on this computer (#2408): on the desktop as much as a quarter of
/// its memory holds at [`MEMORY_PER_BYTE`] a byte, from [`BYTES_FLOOR`] up to [`BYTES_CEILING`],
/// as the other memory limits follow it (#1291 step 2); [`BYTES_FLOOR`] in the browser. Less once
/// RustGIS holds more than half the memory, or the computer has less free ([`crate::memory::share`],
/// #2431), never below the floor.
pub fn max_bytes() -> u64 {
    if let Some(max) = TEST_MAX.with(std::cell::Cell::get) {
        return max;
    }
    max_bytes_within(crate::memory::share(crate::memory::physical(), crate::memory::held(), crate::memory::available()))
}

/// [`max_bytes`] on a computer with `memory` bytes (`None`: not known) with nothing held. The
/// formula is [`crate::memory::scaled`]'s, worked out here in `u64`, as that one counts in `usize`,
/// which doesn't hold 4 GiB on a 32-bit build.
fn max_bytes_for(memory: Option<u64>) -> u64 {
    max_bytes_within(memory.map(|m| m / crate::memory::SHARE))
}

/// [`max_bytes`] when a job plans for `share` bytes ([`crate::memory::share`]; `None`: not known):
/// less once RustGIS holds more than half the memory (#2431), never below [`BYTES_FLOOR`].
fn max_bytes_within(share: Option<u64>) -> u64 {
    share.map_or(BYTES_FLOOR, |share| (share / MEMORY_PER_BYTE).clamp(BYTES_FLOOR, bytes_ceiling()))
}

/// The most [`max_bytes`] grows to in this build: [`BYTES_CEILING`] on a 64-bit desktop build. A
/// 32-bit build stays at [`BYTES_FLOOR`] whatever the memory: a file read whole takes several
/// times its size in address space, which 4 GiB doesn't hold for a larger one. So does a phone:
/// it reports all its memory, but an app may use much less of it before the system stops it.
fn bytes_ceiling() -> u64 {
    if usize::BITS >= 64 && !cfg!(any(target_os = "android", target_os = "ios")) { BYTES_CEILING } else { BYTES_FLOOR }
}

/// The refusal of a file of `len` bytes, past [`max_bytes`]: its size, and the limit, saying
/// where it follows the computer's memory, so a file refused here and opened elsewhere is
/// understood.
pub fn too_large(len: u64) -> String {
    too_large_said(len, max_bytes())
}

/// [`too_large`] against the limit `max` taken when the read started. What is held and free is
/// read again here: it may have moved since `max` was taken, so the figures said are the ones now,
/// beside the limit the read was held to.
fn too_large_said(len: u64, max: u64) -> String {
    let memory = crate::memory::physical().filter(|_| bytes_ceiling() > BYTES_FLOOR);
    // A test's own limit isn't lowered by what is held or free.
    let (held, free) =
        if TEST_MAX.with(std::cell::Cell::get).is_some() { (0, None) } else { (crate::memory::held(), crate::memory::available()) };
    too_large_held(len, max, memory, held, free)
}

/// [`too_large_said`] on a computer with `memory` bytes (`None`: the limit doesn't follow it)
/// while RustGIS holds `held` and `free` is free (`None`: not known): when the limit is below the
/// one with nothing else in use, it says what is held and free, that limit, and what to do (#2431).
fn too_large_held(len: u64, max: u64, memory: Option<u64>, held: u64, free: Option<u64>) -> String {
    let file = size_said(len, true);
    let Some(memory) = memory else {
        return format!("file is too large ({file}; the most read into memory is {})", size_said(max, false));
    };
    let full = max_bytes_for(Some(memory));
    if max >= full || (held == 0 && free.is_none()) {
        return format!(
            "file is too large ({file}; the most read into memory is {} on this computer, a limit that follows its memory)",
            size_said(max, false)
        );
    }
    let free = free.map(|free| format!(" and {} free", size_said(free, false))).unwrap_or_default();
    format!(
        "file is too large ({file}; the most read into memory is {} on this computer now, with RustGIS holding {}{free}, {} otherwise): free memory by removing layers or tables you no longer need (save and reopen the project to let go of what Undo keeps of them) or closing other programs, then try again",
        size_said(max, false),
        size_said(held, true),
        size_said(full, false)
    )
}

/// A size in MiB, rounded `up` (a file's, so it never looks within the limit) or down (the
/// limit's), or in bytes below one.
pub(crate) fn size_said(bytes: u64, up: bool) -> String {
    let mib = if up { bytes.div_ceil(1 << 20) } else { bytes >> 20 };
    if bytes < 1 << 20 { format!("{bytes} bytes") } else { format!("{mib} MiB") }
}

thread_local! {
    /// A smaller [`max_bytes`] for the tests on this thread ([`with_max_bytes`]), so a test of the
    /// limit doesn't build a file of gigabytes.
    static TEST_MAX: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Runs `f` with [`max_bytes`] at `max` on the calling thread only (work `f` hands to another
/// thread sees the real limit); the limit is restored even if `f` panics. For tests, here and in
/// the crates above.
#[doc(hidden)]
pub fn with_max_bytes<T>(max: u64, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<u64>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TEST_MAX.with(|m| m.set(self.0));
        }
    }
    let _restore = Restore(TEST_MAX.with(|m| m.replace(Some(max))));
    f()
}

const FILE_SIZE_LIMIT_START: &str = " is too large to open (";
const FILE_SIZE_LIMIT: &str = "limit ";
const VECTOR_SIZE_LIMIT_END: &str =
    " MiB). Split it into smaller files, or convert vector data to FlatGeobuf or GeoPackage and open it on the desktop.";
const SHAPEFILE_SIZE_LIMIT_END: &str =
    " MiB). Split the whole Shapefile, or convert it to FlatGeobuf or GeoPackage and open it on the desktop.";
const SPLIT_SIZE_LIMIT_END: &str = " MiB). Split the data into smaller files and import each one separately.";

/// The whole-file refusal, using the reader's limit and recovery advice for the file type.
/// [`file_too_large`] says the file's size too, where the reader knows it.
pub fn file_size_error(name: &str, limit: u64) -> String {
    size_refusal(name, None, limit)
}

/// [`file_size_error`] of a file of `len` bytes: its size, the limit, and what to do.
pub fn file_too_large(name: &str, len: u64, limit: u64) -> String {
    size_refusal(name, Some(len), limit)
}

fn size_refusal(name: &str, len: Option<u64>, limit: u64) -> String {
    let ext = Path::new(name).extension();
    let size = len.map(|len| format!("{}; ", size_said(len, true))).unwrap_or_default();
    if ext.is_some_and(|ext| ext.eq_ignore_ascii_case("shp") || ext.eq_ignore_ascii_case("shx")) {
        return format!("{name}{FILE_SIZE_LIMIT_START}{size}{FILE_SIZE_LIMIT}{}{SHAPEFILE_SIZE_LIMIT_END}", limit >> 20);
    }
    let dbf = ext.is_some_and(|ext| ext.eq_ignore_ascii_case("dbf"));
    let table = is_delimited_name(name) || crate::sheets::is_sheet_name(name) || dbf;
    let raster = crate::raster::is_raster_name(name) || crate::raster::is_jpeg2000_name(name) || crate::mbtiles::is_mbtiles_name(name);
    let end = if table || raster || crate::source::is_source_name(name) { SPLIT_SIZE_LIMIT_END } else { VECTOR_SIZE_LIMIT_END };
    format!("{name}{FILE_SIZE_LIMIT_START}{size}{FILE_SIZE_LIMIT}{}{end}", limit >> 20)
}

/// Names the refused part and gives recovery advice for the whole Shapefile (Publish to Source's,
/// on the desktop).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn shapefile_size_error(name: &str, limit: u64) -> String {
    format!("{name}{FILE_SIZE_LIMIT_START}{FILE_SIZE_LIMIT}{}{SHAPEFILE_SIZE_LIMIT_END}", limit >> 20)
}

/// [`shapefile_size_error`] of a part of `len` bytes.
pub(crate) fn shapefile_too_large(name: &str, len: u64, limit: u64) -> String {
    format!("{name}{FILE_SIZE_LIMIT_START}{}; {FILE_SIZE_LIMIT}{}{SHAPEFILE_SIZE_LIMIT_END}", size_said(len, true), limit >> 20)
}

/// Recovery instructions for a refused whole-file read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileSizeAdvice {
    Split,
    Vector,
    Shapefile,
}

/// Recovers a whole-file refusal's file name, size limit and recovery instructions.
pub fn file_size_error_args(error: &str) -> Option<(&str, &str, FileSizeAdvice)> {
    file_size_error_parts(error).map(|(name, _, limit, advice)| (name, limit, advice))
}

/// [`file_size_error_args`] with the file's size as said, when the refusal says it
/// ([`file_too_large`]).
pub fn file_size_error_parts(error: &str) -> Option<(&str, Option<&str>, &str, FileSizeAdvice)> {
    for (end, advice) in [
        (SPLIT_SIZE_LIMIT_END, FileSizeAdvice::Split),
        (VECTOR_SIZE_LIMIT_END, FileSizeAdvice::Vector),
        (SHAPEFILE_SIZE_LIMIT_END, FileSizeAdvice::Shapefile),
    ] {
        if let Some(body) = error.strip_suffix(end) {
            let (head, limit) = body.rsplit_once(FILE_SIZE_LIMIT)?;
            limit.parse::<u64>().ok()?;
            let (name, size) = head.rsplit_once(FILE_SIZE_LIMIT_START)?;
            let size = match size {
                "" => None,
                said => Some(said.strip_suffix("; ")?),
            };
            return Some((name, size, limit, advice));
        }
    }
    None
}

/// File types the readers understand, for open dialogs.
pub const READ_EXTENSIONS: &[&str] =
    &crate::formats::ExtensionList::Readable.extensions::<{ crate::formats::ExtensionList::Readable.count() }>();

/// Most XML nodes parsed from one document (KML, GPX): each costs tens of bytes, and the
/// browser's memory is smaller (a 1M-point GPX track is about 8M nodes).
pub(crate) const XML_NODES: u32 = if cfg!(target_arch = "wasm32") { 8_000_000 } else { 25_000_000 };

/// A layer read from a file that holds several, with the styles its features' `style` field
/// names (KML).
pub struct LayerRead {
    pub dataset: Dataset,
    pub report: ReadReport,
    pub styles: Vec<(String, crate::kml::Style)>,
    /// A city model's layers carry the model's path (in a zip, the member's), which tells two models
    /// of one file name apart: Add Data puts each model's layers in a group (#4135).
    pub group: Option<String>,
}

/// The name of the group a city model's layers go in: its file's, without `.city.json` or its
/// extension, and without the folders of a zip member.
pub fn city_model_group_name(file_name: &str) -> String {
    // The host's own path grammar: a backslash is a separator on Windows only; a zip member's separator is `/`.
    let leaf = Path::new(file_name).file_name().and_then(|n| n.to_str()).unwrap_or(file_name);
    let stem = if crate::cityjson::is_cityjson_name(leaf) {
        leaf.get(..leaf.len() - ".city.json".len())
    } else {
        // `Delft.city.gml` is Delft's model, as `Delft.city.json` is.
        leaf.rsplit_once('.').map(|(s, _)| s.strip_suffix(".city").filter(|c| !c.is_empty()).unwrap_or(s))
    };
    // A file named only by its extension keeps it as the name.
    stem.filter(|s| !s.is_empty()).unwrap_or(leaf).to_string()
}

/// Whether a file holds several layers ([`read_layers`] reads them all): a zip, KML, KMZ, GPX or
/// `.city.json`, among others.
pub fn is_multi_layer_name(name: &str) -> bool {
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    crate::cityjson::is_cityjson_name(name) || crate::formats::by_extension(&ext).is_some_and(|format| format.multi_layer_name)
}

/// Whether a `.json` file is CityJSON, by its name or its contents.
pub fn is_cityjson(file_name: &str, bytes: &[u8]) -> bool {
    file_name.to_ascii_lowercase().ends_with(".json")
        && (crate::cityjson::is_cityjson_name(file_name) || std::str::from_utf8(bytes).is_ok_and(crate::cityjson::looks_like_cityjson))
}

/// Whether a `.gml` or `.xml` file is a CityGML city model, by its root.
pub fn is_citygml(file_name: &str, bytes: &[u8]) -> bool {
    let ext = Path::new(file_name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "gml" | "xml") && crate::citygml::looks_like_citygml(bytes)
}

/// Whether a file is a city model, CityJSON or CityGML: its layers all come from one reading, which
/// takes the coordinate system a caller gives ([`read_city_model`]).
pub fn is_city_model(file_name: &str, bytes: &[u8]) -> bool {
    is_cityjson(file_name, bytes) || is_citygml(file_name, bytes)
}

/// Reads a city model's layers (see [`is_city_model`]); `crs`, when given, goes over the system it
/// names.
pub fn read_city_model(file_name: &str, bytes: &[u8], crs: Option<Crs>) -> Result<Vec<(Dataset, ReadReport)>> {
    if is_citygml(file_name, bytes) { crate::citygml::read(file_name, bytes, crs) } else { crate::cityjson::read(file_name, bytes, crs) }
}

/// As [`read_city_model`], for a member of an archive: a model that names a system RustGIS knows
/// keeps it over `crs`.
fn read_city_member(file_name: &str, bytes: &[u8], crs: Option<Crs>) -> Result<Vec<(Dataset, ReadReport)>> {
    if is_citygml(file_name, bytes) {
        crate::citygml::read_member(file_name, bytes, crs)
    } else {
        crate::cityjson::read_member(file_name, bytes, crs)
    }
}

/// Reads every layer of a file held in memory: the Shapefiles and other files of a zip, a KML or
/// KMZ's points, lines and polygons (with their styles), or a GPX's waypoints, routes, tracks and
/// track points. Other files give their one layer. A file read as it is added (KML and KMZ,
/// LandXML, RSS, Atom, GeoRSS, XML that isn't a city model) stays within [`BYTES_FLOOR`], as
/// before #2408; the others take [`max_bytes`].
pub fn read_layers(file_name: &str, bytes: &[u8]) -> Result<Vec<LayerRead>> {
    vector_read::read_named(ReadInput::bytes(file_name, bytes).for_import(), Mode::Layers)
}

/// The extension of a file from its first bytes, for a download whose address doesn't say:
/// GeoParquet, FlatGeobuf, GeoTIFF, a zip, a GeoPackage, an ArcGIS feature service's protocol
/// buffer answer (`pbf`), KML, GPX, GeoJSON, delimited text, JPEG 2000, a PDF or GRIB (`None` for
/// anything else, such as a web page).
pub fn sniff_extension(bytes: &[u8]) -> Option<&'static str> {
    if let Some(ext) = crate::raster::jpeg2000_extension(bytes) {
        return Some(ext);
    }
    let head = bytes.get(..bytes.len().min(4096)).unwrap_or(bytes);
    let text = String::from_utf8_lossy(head);
    let start = text.trim_start_matches(['\u{feff}', ' ', '\t', '\r', '\n']);
    let mut lines = start.lines().filter(|l| !l.trim().is_empty());
    let (first_line, second_line) = (lines.next().unwrap_or(""), lines.next());
    // A separator splitting the first two lines alike (a header and a row): not a sentence with a
    // comma, such as a plain-text error.
    let split_alike = second_line.is_some_and(|second| {
        [',', ';', '\t', '|'].iter().any(|&c| {
            let n = first_line.matches(c).count();
            n > 0 && second.matches(c).count() == n
        })
    });
    Some(match bytes {
        [b'P', b'A', b'R', b'1', ..] => "parquet",
        [b'f', b'g', b'b', ..] => "fgb",
        [b'I', b'I', 42 | 43, 0, ..] | [b'M', b'M', 0, 42 | 43, ..] => "tif",
        [b'P', b'K', 3, 4, ..] => "zip",
        _ if bytes.starts_with(b"SQLite format 3\0") => "gpkg",
        _ if bytes.starts_with(b"%PDF-") => "pdf",
        // A GRIB message of edition 1 or 2 (a byte range of a model's file starts with one).
        [b'G', b'R', b'I', b'B', _, _, _, 1 | 2, ..] => "grb",
        // LiDAR: LAZ marks its point format's top bits.
        _ if crate::lidar::looks_like_las(bytes) => {
            if bytes.get(104).is_some_and(|f| f & 0xC0 != 0) {
                "laz"
            } else {
                "las"
            }
        }
        // An ArcGIS feature service's answer to a query (`…/query?…&f=pbf`, whose address has no
        // extension), read by content under `.pbf`.
        _ if crate::esripbf::is_esripbf(bytes) => "pbf",
        _ if start.starts_with('{') || start.starts_with('[') => "geojson",
        // A CityGML city model, by its root.
        _ if start.starts_with('<') && crate::citygml::looks_like_citygml(bytes) => "gml",
        _ if start.starts_with('<') && text.contains("<kml") => "kml",
        _ if start.starts_with('<') && text.contains("<gpx") => "gpx",
        _ if crate::raster::ascii::looks_like(start) => "asc",
        // Text whose first two lines a separator splits alike, and no control characters.
        _ if !start.starts_with('<') && split_alike && !head.iter().any(|&b| b < 9 || (b > 13 && b < 32)) => "csv",
        _ => return None,
    })
}

/// Reads vector data held in memory (a browser upload or a drop), choosing the reader by the
/// file name's extension. A Shapefile needs its sidecar files, so it comes zipped (`.zip`, whose
/// first layer is read).
pub fn read_bytes(file_name: &str, bytes: &[u8]) -> Result<(Dataset, ReadReport)> {
    read_bytes_with_encoding(file_name, bytes, None)
}

/// Reads an upload, optionally choosing the encoding for dBASE text in a table or ZIP.
pub fn read_bytes_with_encoding(file_name: &str, bytes: &[u8], encoding: Option<&str>) -> Result<(Dataset, ReadReport)> {
    vector_read::first(ReadInput::bytes(file_name, bytes).with_encoding(encoding))
}

/// Reads a whole file for Add Data. Other geometry types from a mixed JSON feature are kept
/// in the report's split datasets so the caller can add them together.
pub fn read_import(input: ReadInput<'_>) -> Result<(Dataset, ReadReport)> {
    vector_read::first(input.for_import())
}

/// Reads owned vector bytes, letting a provider take the allocation if it needs to retain them.
pub fn read_owned(file_name: &str, bytes: Vec<u8>) -> Result<(Dataset, ReadReport)> {
    vector_read::first(ReadInput::owned(file_name, bytes))
}

/// Reads a vector file by extension.
pub fn read_path(path: &Path) -> Result<(Dataset, ReadReport)> {
    read_path_with_encoding(path, None)
}

/// Reads a vector file, optionally overriding the dBASE encoding of a loose or zipped Shapefile or table.
pub fn read_path_with_encoding(path: &Path, encoding: Option<&str>) -> Result<(Dataset, ReadReport)> {
    vector_read::first(ReadInput::path(path).with_encoding(encoding))
}

/// Refuses an oversized file before any attempt to read it into memory.
fn check_size(path: &Path) -> Result<()> {
    check_size_with(path, file_too_large)
}

/// Refuses an oversized file with advice supplied by its reader, and one the run's guard forbids
/// before its size is looked at ([`crate::open_guard::check`]).
fn check_size_with(path: &Path, message: impl FnOnce(&str, u64, u64) -> String) -> Result<()> {
    crate::open_guard::check(path)?;
    let len = std::fs::metadata(path)?.len();
    let max = max_bytes();
    if len > max {
        return Err(DataError::Format(message(&path.to_string_lossy(), len, max)));
    }
    Ok(())
}

/// The field KML and GPX name placemarks by: one called `name`, if any.
pub fn name_field(ds: &Dataset) -> Option<usize> {
    ds.fields.iter().position(|f| f.name.eq_ignore_ascii_case("name"))
}

/// A dataset encoded in the format of extension `ext`, as one file, and the number of features the
/// format couldn't hold. A Shapefile (`shp` or `zip`) comes as a zip of its files, named after the
/// dataset. GeoPackage needs a file ([`write_path`]).
pub fn write_bytes(ds: &Dataset, ext: &str) -> Result<(Vec<u8>, usize)> {
    write_bytes_in(ds, ext, Crs::LonLat)
}

/// The formats that can be written in a coordinate system other than WGS 84 longitude/latitude
/// (GeoJSON, KML and GPX are longitude/latitude by definition). GeoParquet takes only a system with
/// an EPSG code ([`check_projected`]).
pub const PROJECTED_FORMATS: [&str; crate::formats::ExtensionList::Projected.count()] =
    crate::formats::ExtensionList::Projected.extensions();

/// Whether a format of extension `ext` can be written in a coordinate system other than WGS 84
/// longitude/latitude when one is asked for: those of [`PROJECTED_FORMATS`], and CSV, whose x and
/// y columns are then in it, though the file can't say which system that is
/// ([`csv_system_note`]); CSV is never written in another by default.
pub fn holds_a_system(ext: &str) -> bool {
    let ext = ext.to_ascii_lowercase();
    write_spec(&ext).is_some_and(|write| !matches!(write.crs, CrsSupport::Wgs84))
}

fn write_spec(ext: &str) -> Option<crate::formats::Write> {
    by_extension(ext).and_then(|format| format.write)
}

fn export_loss_kind(ext: &str) -> Losses {
    if ext == "wkt" { Losses::Wkt } else { write_spec(ext).map_or(Losses::None, |write| write.losses) }
}

/// What is said of a CSV export of a point layer written in `crs` other than longitude/latitude:
/// the file can't say its system, so adding it back needs it given. `None` otherwise.
pub fn csv_system_note(path: &str, geometry_type: GeometryType, crs: Crs) -> Option<crate::loss::Note> {
    let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    (export_loss_kind(&ext) == Losses::Csv && geometry_type == GeometryType::Point && crs != Crs::LonLat)
        .then(|| {
            format!("{path}: its coordinates are in {}, which a CSV file can't say; give that system when adding it back", crs.label())
        })
        .map(|t| crate::loss::Note::loss(crate::loss::LossCode::DroppedCrsName, t))
}

/// The coordinate system an export to extension `ext` is written in when none is asked for: the
/// one the dataset was read in, for a format that can say it, else WGS 84. A system without an
/// EPSG code goes into a GeoPackage or FlatGeobuf by its WKT definition, as into a Shapefile's
/// `.prj`; one WKT can't describe goes into a Shapefile (without a `.prj`, said) and not into the
/// others ([`default_export_note`] says which system is written instead).
pub fn default_export_crs(ds: &Dataset, ext: &str) -> Crs {
    let ext = ext.to_ascii_lowercase();
    // A local engineering drawing has nothing else to be written in (#1971): a CSV's x and y
    // columns keep its metres too ([`csv_system_note`] says the file can't name them).
    if ds.coord_crs() == Crs::Engineering && export_loss_kind(&ext) == Losses::Csv {
        return Crs::Engineering;
    }
    ds.crs.filter(|&c| PROJECTED_FORMATS.contains(&ext.as_str()) && check_projected(&ext, c).is_ok()).unwrap_or(Crs::LonLat)
}

/// What is said when an export to `path` is written in WGS 84 where the layer has a system of
/// its own that the format can't hold ([`default_export_crs`]); `None` when it keeps its system
/// or has none to keep.
pub fn default_export_note(ds: &Dataset, path: &str) -> Option<String> {
    let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let own = ds.crs.filter(|&c| c != Crs::LonLat && PROJECTED_FORMATS.contains(&ext.as_str()))?;
    (default_export_crs(ds, &ext) == Crs::LonLat).then(|| {
        format!(
            "{path}: the coordinate system of {} ({}) {}, so it is written in WGS 84 (EPSG:4326); give a \"crs\" to write another",
            ds.name,
            own.label(),
            unwritable(&ext, own)
        )
    })
}

/// Why a system can't be written to a file with extension `ext` ([`check_projected`]).
fn unwritable(ext: &str, crs: Crs) -> &'static str {
    if !write_spec(ext).is_some_and(|write| matches!(write.crs, CrsSupport::Epsg)) {
        "has no EPSG code and no WKT definition RustGIS can write"
    } else if crs.epsg() == 0 {
        "has no EPSG code"
    } else {
        "has no PROJJSON definition RustGIS can write"
    }
}

/// The system an export to `path` is written in when none is asked for, and what is said of it,
/// in a project whose coordinate system is `project` (#2032 C3a): as [`default_export_crs`] and
/// [`default_export_note`] for a dataset with a system of its own, or in a project without one. A
/// dataset with none of its own, in longitude/latitude, is written in the project's where the
/// format can say it, and that is said; in WGS 84, said, when the format can't hold that system.
/// Places that system can't hold are written as any export into it writes them (at 85.05° in Web
/// Mercator, said).
pub fn default_export_in(ds: &Dataset, path: &str, project: Option<Crs>) -> (Crs, Option<String>) {
    let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let project = project.filter(|p| {
        ds.crs.is_none()
            && ds.coord_crs() == Crs::LonLat
            && *p != Crs::LonLat
            && !p.is_geocentric()
            && PROJECTED_FORMATS.contains(&ext.as_str())
    });
    let Some(p) = project else { return (default_export_crs(ds, &ext), default_export_note(ds, path)) };
    let in_wgs84 = |why: String| {
        (
            Crs::LonLat,
            Some(format!(
                "{path}: written in WGS 84 (EPSG:4326), not the project's coordinate system ({}), as {why}; give a \"crs\" to write another",
                p.label()
            )),
        )
    };
    if check_projected(&ext, p).is_err() {
        return in_wgs84(format!("that {}", unwritable(&ext, p)));
    }
    (p, Some(format!("{path}: written in {}, the project's coordinate system, as {} has none of its own", p.label(), ds.name)))
}

/// The dataset in `crs`'s coordinates, from the system it holds them in ([`Dataset::coord_crs`]),
/// by the direct operation between the two ([`Crs::to`]). A copy as it is when it holds them in
/// `crs`. Fails on a coordinate the system can't hold, naming its feature.
pub fn project(ds: &Dataset, crs: Crs) -> Result<Dataset> {
    let from = ds.coord_crs();
    if crs == from {
        return Ok(ds.clone());
    }
    ds.engineering_line(crs).map_err(DataError::Format)?;
    let mut out = ds.clone();
    let to = from.to(crs).map_err(DataError::Format)?;
    out.features.with_geometry_rows(|rows| project_features(rows, &to))?;
    out.held_in = crs;
    Ok(out)
}

/// Converts features' geometry in place from `to`'s source system to its target, as a step of the
/// progress. Fails on a coordinate the target can't hold, naming its feature.
pub(crate) fn project_features(features: &mut [crate::Feature], to: &crate::raster::Reprojection) -> Result<()> {
    crate::progress::begin(features.len());
    project_each(features, to, true)
}

/// [`project`] for an export: a feature with a place `crs` can't hold keeps its attributes and is
/// written without its geometry, rather than failing the export; returns how many were
/// ([`unplaced_export_note`]).
pub fn project_leaving_out(ds: &Dataset, crs: Crs) -> Result<(Dataset, usize)> {
    project_leaving_out_placed(ds, crs).map(|(out, unplaced, _)| (out, unplaced))
}

/// [`project_leaving_out`], also giving the box of the places converted, in `crs`: `None` when
/// nothing was converted (the dataset is in `crs`, or the conversion is the identity).
fn project_leaving_out_placed(ds: &Dataset, crs: Crs) -> Result<(Dataset, usize, Option<rustgis_geom::Extent>)> {
    let from = ds.coord_crs();
    if crs == from {
        return Ok((ds.clone(), 0, None));
    }
    // A local engineering drawing is written only in its own metres (#1971).
    ds.engineering_line(crs).map_err(DataError::Format)?;
    let mut out = ds.clone();
    let to = from.to(crs).map_err(DataError::Format)?;
    crate::progress::begin(out.features.len());
    let (unplaced, placed) = out.features.with_geometry_rows(|rows| project_each_leaving_out(rows, &to, true))?;
    out.held_in = crs;
    Ok((out, unplaced, (!to.is_identity()).then_some(placed)))
}

/// [`project_each`] for an export: a feature with a place the target can't hold loses its
/// geometry rather than failing; returns how many did, and the box of every place converted
/// ([`Reprojection::point`] of each coordinate, a missing one included, leaving out those that
/// can't be converted): for a target of longitude/latitude, exactly
/// [`crate::Dataset::lonlat_extent_of`] the features as they were, so an export takes it from this
/// one conversion. A coordinate that is missing already (NaN, infinite) stays missing, as
/// [`crate::Dataset::in_lonlat`] keeps it, and loses nothing.
///
/// From [`PARALLEL_FEATURES`] features on, the features are converted on several threads
/// ([`crate::threads::max`]), each written as one thread would write it, so the output is the
/// same bit for bit; one thread below that and in the browser. Each thread looks at Cancel
/// between features, and counts each toward the progress when `count` is set.
///
/// [`Reprojection::point`]: crate::raster::Reprojection::point
pub(crate) fn project_each_leaving_out(
    features: &mut [crate::Feature],
    to: &crate::raster::Reprojection,
    count: bool,
) -> Result<(usize, rustgis_geom::Extent)> {
    let threads = conversion_threads(features.len());
    #[cfg(not(target_arch = "wasm32"))]
    if threads > 1 {
        return project_pieces_leaving_out(features, to, count, threads);
    }
    let _ = threads;
    project_one_by_one(features, to, count, false).map(|(_, unplaced, placed)| (unplaced, placed))
}

/// How a writer fed a layer's rows a run at a time ([`ByteWriter::Fed`]) is given each run: as the
/// rows are held, or converted to the file's system as [`project`] (or, `leaving_out`,
/// [`project_leaving_out`]) converts them, one run at a time, so no converted copy of the layer is
/// made. A writer that is fed more than once is given the runs converted again each time.
pub(crate) struct Placing<'a> {
    to: Option<&'a crate::raster::Reprojection>,
    leaving_out: bool,
    /// Of the last pass, features whose geometry was left out ([`project_leaving_out`]).
    unplaced: usize,
    /// Of the last pass, the box of the places converted ([`project_each_leaving_out`]).
    converted: rustgis_geom::Extent,
}

/// About how much memory a run of rows converted for [`Placing::visit`] may hold as features. A
/// run of rows of a usual width is still long enough to convert on several threads
/// ([`PARALLEL_FEATURES`]); a run of wide rows is shorter, down to one row.
const PLACED_RUN_BYTES: usize = 64 << 20;

impl<'a> Placing<'a> {
    /// The rows as they are held.
    pub(crate) fn held() -> Self {
        Placing { to: None, leaving_out: false, unplaced: 0, converted: rustgis_geom::Extent::EMPTY }
    }

    /// The rows converted by `to`; `leaving_out`, a geometry with a place the target can't hold
    /// is left out rather than failing the export.
    pub(crate) fn converting(to: &'a crate::raster::Reprojection, leaving_out: bool) -> Self {
        Placing { to: Some(to), leaving_out, ..Self::held() }
    }

    /// The box, in the target system, of the places the last pass converted: `None` when nothing
    /// was to be converted, as [`project_leaving_out_placed`] gives it.
    pub(crate) fn placed(&self) -> Option<rustgis_geom::Extent> {
        self.to.filter(|to| self.leaving_out && !to.is_identity()).map(|_| self.converted)
    }

    /// Gives `add` `ds`'s rows as features, a run at a time, in order, converted when they are to
    /// be: as they are held, the parts they are kept in ([`crate::Features::visit_row_chunks`]);
    /// converted, runs of enough rows to convert on several threads, within about
    /// [`PLACED_RUN_BYTES`].
    pub(crate) fn visit(&mut self, ds: &Dataset, add: &mut dyn FnMut(&[crate::Feature]) -> Result<()>) -> Result<()> {
        self.visit_within(ds, PLACED_RUN_BYTES, add)
    }

    /// [`Placing::visit`], a converted run holding about `budget` bytes of features at most.
    fn visit_within(&mut self, ds: &Dataset, budget: usize, add: &mut dyn FnMut(&[crate::Feature]) -> Result<()>) -> Result<()> {
        let features = &ds.features;
        let Some(to) = self.to else { return features.visit_row_chunks(add) };
        (self.unplaced, self.converted) = (0, rustgis_geom::Extent::EMPTY);
        let row =
            (features.held_bytes() / features.len().max(1)).saturating_add(ds.fields.len().saturating_mul(std::mem::size_of::<Value>()));
        let n = (budget / row.max(1)).clamp(1, 1 << 16);
        let mut rows = features.rows();
        let mut run = Vec::with_capacity(n.min(features.len()));
        loop {
            run.clear();
            run.extend(rows.by_ref().take(n).map(crate::RowRef::to_feature));
            if run.is_empty() {
                return Ok(());
            }
            self.convert(&mut run, to)?;
            add(&run)?;
        }
    }

    /// Gives `add` `ds`'s rows a row group at a time, as
    /// [`group_end`](crate::source::parquet::group_end) cuts them, in order, or in the order of
    /// the row indexes `order` gives, read where the layer keeps them: only their geometry is
    /// converted, when it is to be. Without `geometry` (a pass that reads only the values), the
    /// rows come without geometry, nothing is converted and the groups are cut by rows alone.
    /// A group is sized by its geometry as converted, so a row left out counts without it, as in
    /// a converted copy: rows are converted ahead of the cut, in runs cut by their geometry as
    /// held, which converting never makes larger, so about twice the bound is held converted.
    pub(crate) fn visit_groups(
        &mut self,
        ds: &Dataset,
        order: Option<&[usize]>,
        geometry: bool,
        add: &mut dyn FnMut(&dyn crate::source::parquet::GroupRows) -> Result<()>,
    ) -> Result<()> {
        use crate::source::parquet::{WRITE_GROUP_ROWS, group_end, group_row_bytes, text_columns};
        (self.unplaced, self.converted) = (0, rustgis_geom::Extent::EMPTY);
        let len = order.map_or(ds.features.len(), <[usize]>::len);
        let row = |i: usize| match order {
            Some(order) => order.get(i).and_then(|&i| ds.features.row(i)),
            None => ds.features.row(i),
        };
        let (text, width) = (text_columns(&ds.fields), ds.fields.len());
        let size = |i: usize, g: Option<&Geometry>| row(i).map_or(0, |r| group_row_bytes(r, g, &text, width));
        let held = |i: usize| size(i, row(i).and_then(|r| r.geometry()));
        let mut group = Vec::with_capacity(WRITE_GROUP_ROWS.min(len));
        // The converted geometry of the rows from `start` on, ahead of the cut.
        let mut ahead = std::collections::VecDeque::new();
        let mut start = 0;
        while start < len {
            let end = match self.to {
                _ if !geometry => group_end(start, len, |_| 0),
                None => group_end(start, len, held),
                Some(to) => loop {
                    let known = start + ahead.len();
                    let end = group_end(start, known, |i| size(i, ahead.get(i - start).and_then(Option::as_ref)));
                    if end < known || known == len || end - start == WRITE_GROUP_ROWS {
                        break end;
                    }
                    // Each row's geometry alone, as a feature without values, converted as the
                    // rows would be.
                    let mut run: Vec<crate::Feature> = (known..group_end(known, len, held))
                        .map(|i| {
                            row(i).map_or_else(
                                || crate::Feature::new(0, None, Vec::new()),
                                |r| crate::Feature::new(r.id(), r.geometry().cloned(), Vec::new()),
                            )
                        })
                        .collect();
                    self.convert(&mut run, to)?;
                    ahead.extend(run.into_iter().map(|f| f.into_parts().1));
                },
            };
            group.clear();
            group.extend((start..end).filter_map(row));
            let converted = match self.to {
                _ if !geometry => Some(Vec::new()),
                Some(_) => Some(ahead.drain(..(end - start).min(ahead.len())).collect()),
                None => None,
            };
            start = end;
            add(&LayerRows { rows: &group, geometry: converted })?;
        }
        Ok(())
    }

    /// `g`, the geometry of feature `id`, converted as [`project`] converts it (or, `leaving_out`,
    /// [`project_leaving_out`]): as it is when nothing is to be converted, and with `leaving_out`
    /// `None` when a place of it has none in the target, which the second value says. `placed`
    /// takes in the places converted, as [`project_each_leaving_out`] says. Counts nothing: the
    /// caller counts what is left out, once.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn place<'g>(
        &self,
        id: u64,
        g: Option<&'g Geometry>,
        placed: &mut rustgis_geom::Extent,
    ) -> Result<(Option<std::borrow::Cow<'g, Geometry>>, bool)> {
        use std::borrow::Cow;
        let (Some(g), Some(to)) = (g, self.to) else { return Ok((g.map(Cow::Borrowed), false)) };
        if !self.leaving_out {
            let Some(p) = to.whole_geometry(g) else {
                return Err(DataError::Format(format!("feature {id} can't be placed in {}", to.target().label())));
            };
            return Ok((Some(Cow::Owned(p)), false));
        }
        if to.is_identity() {
            return Ok((Some(Cow::Borrowed(g)), false));
        }
        let mut g = g.clone();
        if project_geometry(&mut g, to, placed) { Ok((None, true)) } else { Ok((Some(Cow::Owned(g)), false)) }
    }

    /// Whether the rows are converted.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn converts(&self) -> bool {
        self.to.is_some_and(|to| !to.is_identity())
    }

    /// Converts `ds`'s rows in order on this thread up to the first with a place converted, so a
    /// writer that then converts its rows on several threads ([`Placing::place`]) has its
    /// conversion meet first the place one thread meets first, as [`project_pieces_leaving_out`]
    /// says why. A row whose places all fail isn't enough: the transformer that notes a missing
    /// grid is reached only by a place the way through WGS 84 gives. Rows without geometry cost
    /// nothing to pass, and only a layer with no place in the target is converted here whole.
    /// Only a system without an EPSG code needs it, as nothing else asks earlier, and only rows
    /// converted on several threads. Gives how many rows it went through: none when it isn't needed.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn meet_first_place(&self, ds: &Dataset) -> Result<usize> {
        let Some(to) = self.to.filter(|to| !to.is_identity()) else { return Ok(0) };
        if crate::threads::max() <= 1 || (to.source().epsg() != 0 && to.target().epsg() != 0) {
            return Ok(0);
        }
        let mut went = 0;
        for row in ds.features.rows() {
            if went % 64 == 0 {
                crate::progress::check()?;
            }
            went += 1;
            let Some(g) = row.geometry() else { continue };
            let mut placed = rustgis_geom::Extent::EMPTY;
            project_geometry(&mut g.clone(), to, &mut placed);
            if !placed.is_empty() {
                break;
            }
        }
        Ok(went)
    }

    /// Counts, for the pass just made, the features left out and the places converted.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn counted(&mut self, unplaced: usize, converted: rustgis_geom::Extent) {
        (self.unplaced, self.converted) = (unplaced, converted);
    }

    /// Converts `run` by `to`, counting what is left out.
    fn convert(&mut self, run: &mut [crate::Feature], to: &crate::raster::Reprojection) -> Result<()> {
        if self.leaving_out {
            let (unplaced, converted) = project_each_leaving_out(run, to, false)?;
            self.unplaced = self.unplaced.saturating_add(unplaced);
            self.converted = self.converted.union(&converted);
            Ok(())
        } else {
            project_each(run, to, false)
        }
    }
}

/// Rows of a layer in memory as a GeoParquet row group is encoded from them: read where the layer
/// keeps them, with their geometry converted for the file when it is (`geometry`, one a row; none
/// at all for a pass without geometry).
pub(crate) struct LayerRows<'a> {
    rows: &'a [crate::RowRef<'a>],
    geometry: Option<Vec<Option<Geometry>>>,
}

impl crate::source::parquet::GroupRows for LayerRows<'_> {
    fn len(&self) -> usize {
        self.rows.len()
    }

    fn row(&self, i: usize) -> Option<crate::RowRef<'_>> {
        self.rows.get(i).copied()
    }

    fn geometry(&self, i: usize) -> Option<&Geometry> {
        match &self.geometry {
            Some(converted) => converted.get(i).and_then(Option::as_ref),
            None => self.rows.get(i).and_then(|row| row.geometry()),
        }
    }
}

/// [`project_each_leaving_out`] on this thread, looking at Cancel before each feature and
/// counting it when `count` is set; with `until_placed`, only up to and including the first
/// feature with a place converted (one [`Reprojection::point`] gives), or all of them when none
/// has one. Returns how many features it converted, with what
/// [`project_each_leaving_out`] returns for them.
///
/// [`Reprojection::point`]: crate::raster::Reprojection::point
pub(crate) fn project_one_by_one(
    features: &mut [crate::Feature],
    to: &crate::raster::Reprojection,
    count: bool,
    until_placed: bool,
) -> Result<(usize, usize, rustgis_geom::Extent)> {
    let mut unplaced = 0usize;
    let mut placed = rustgis_geom::Extent::EMPTY;
    for (k, f) in features.iter_mut().enumerate() {
        if count {
            crate::progress::step(1)?;
        } else {
            crate::progress::check()?;
        }
        unplaced += usize::from(leave_out_unplaced(f, to, &mut placed));
        // `point` gives only finite places, each of which the box takes in.
        if until_placed && !placed.is_empty() {
            return Ok((k + 1, unplaced, placed));
        }
    }
    Ok((features.len(), unplaced, placed))
}

/// The features from which [`project_each_leaving_out`] converts on several threads: about a
/// millisecond of a point layer's work, so a thread's start costs little against its share.
const PARALLEL_FEATURES: usize = 8192;
/// The features a thread of [`project_each_leaving_out`] takes at a time.
#[cfg(not(target_arch = "wasm32"))]
const PIECE_FEATURES: usize = 512;

/// The threads to convert `n` features on: one below [`PARALLEL_FEATURES`] and in the browser,
/// else [`crate::threads::max`], no more than one per [`PARALLEL_FEATURES`] / 4 features.
pub(crate) fn conversion_threads(n: usize) -> usize {
    if cfg!(target_arch = "wasm32") || n < PARALLEL_FEATURES { 1 } else { crate::threads::max().min(n / (PARALLEL_FEATURES / 4)).max(1) }
}

/// [`project_each_leaving_out`] on `threads` threads, this one among them: each takes the next
/// [`PIECE_FEATURES`] features until none are left, one has failed or the run is cancelled (the
/// run's probe installed on each), looking at Cancel and counting between features, and once more
/// after they all finish, so a Cancel that comes once every piece is taken still stops the run.
/// The boxes of the pieces are joined in their order. A thread the OS refuses leaves its share to
/// the others; one that panics passes its panic on.
///
/// The features up to the first with a place converted go first, in order on this thread, so the
/// conversion meets first the place one thread meets first: its advisory missing-grid check looks
/// only at the first place it converts (terrio's `note_missing_grid`), and for a custom system with
/// no EPSG code nothing else asks earlier, so the notice of a missing grid would otherwise depend
/// on which thread got there first. Features with no geometry, or only places that are missing or
/// can't be converted, never reach that check, so they don't end this part.
#[cfg(not(target_arch = "wasm32"))]
fn project_pieces_leaving_out(
    features: &mut [crate::Feature],
    to: &crate::raster::Reprojection,
    count: bool,
    threads: usize,
) -> Result<(usize, rustgis_geom::Extent)> {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    let (first, head_unplaced, head_placed) = project_one_by_one(features, to, count, true)?;
    let features = features.get_mut(first..).unwrap_or_default();
    let pieces = features.len().div_ceil(PIECE_FEATURES);
    let next = Mutex::new(features.chunks_mut(PIECE_FEATURES).enumerate());
    let done: Mutex<Vec<(usize, rustgis_geom::Extent)>> = Mutex::new(vec![(0, rustgis_geom::Extent::EMPTY); pieces]);
    let failure: Mutex<Option<DataError>> = Mutex::new(None);
    let failed = AtomicBool::new(false);
    let probe = crate::progress::current();
    // A poisoned lock (a thread panicked holding it) fails the run rather than skip what it holds.
    let poisoned = || DataError::Format("the features couldn't be converted".into());
    let work = || {
        let _probe = crate::progress::install(probe.clone());
        // A poisoned `failure` loses `e`, but is itself an error once the threads finish.
        let stop = |e: DataError| {
            failed.store(true, Ordering::Relaxed);
            if let Ok(mut f) = failure.lock() {
                f.get_or_insert(e);
            }
        };
        'pieces: while !failed.load(Ordering::Relaxed) {
            // The lock is held only to take a piece.
            let taken = match next.lock() {
                Ok(mut n) => n.next(),
                Err(_) => {
                    stop(poisoned());
                    break;
                }
            };
            let Some((k, piece)) = taken else { break };
            if let Err(e) = crate::progress::check() {
                stop(e);
                break;
            }
            let (mut unplaced, mut placed) = (0usize, rustgis_geom::Extent::EMPTY);
            for f in piece {
                unplaced += usize::from(leave_out_unplaced(f, to, &mut placed));
                let looked = if count { crate::progress::step(1) } else { crate::progress::check() };
                if let Err(e) = looked {
                    stop(e);
                    break 'pieces;
                }
            }
            match done.lock() {
                Ok(mut d) => match d.get_mut(k) {
                    Some(slot) => *slot = (unplaced, placed),
                    // Never so (a slot for each piece); said rather than dropping its count.
                    None => {
                        stop(DataError::Format("a piece of the features had no place to record its count".into()));
                        break;
                    }
                },
                Err(_) => {
                    stop(poisoned());
                    break;
                }
            }
        }
    };
    std::thread::scope(|scope| {
        let others: Vec<_> = (1..threads).filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, work).ok()).collect();
        work();
        for h in others {
            if let Err(p) = h.join() {
                std::panic::resume_unwind(p);
            }
        }
    });
    if let Some(e) = failure.into_inner().map_err(|_| poisoned())? {
        return Err(e);
    }
    // A Cancel that came after the last piece was taken, which no thread may have seen.
    crate::progress::check()?;
    let done = done.into_inner().map_err(|_| poisoned())?;
    Ok(done.iter().fold((head_unplaced, head_placed), |(n, e), (u, p)| (n + u, e.union(p))))
}

/// Converts `f`'s geometry with `to`, place for place where it lies, or leaves it out when a place
/// that was a number has none in the target, returning whether it was; `placed` takes in every
/// place converted, as [`project_each_leaving_out`] says.
fn leave_out_unplaced(f: &mut crate::Feature, to: &crate::raster::Reprojection, placed: &mut rustgis_geom::Extent) -> bool {
    let Some(g) = f.geometry.as_mut() else { return false };
    let lost = project_geometry(g, to, placed);
    if lost {
        f.geometry = None;
    }
    lost
}

/// Converts `g` with `to` as [`leave_out_unplaced`] does, returning whether a place of it has none
/// in the target, when `g` is to be left out.
fn project_geometry(g: &mut Geometry, to: &crate::raster::Reprojection, placed: &mut rustgis_geom::Extent) -> bool {
    if to.is_identity() {
        return false;
    }
    let mut lost = false;
    g.for_each_coord_mut(|c| {
        let p = to.point(*c);
        if let Some(p) = p {
            placed.expand(p);
        }
        // A coordinate that isn't a number is kept as it is: converting it could give it a place
        // (Web Mercator takes an infinite latitude to 85.05°). It still counts for the box, as
        // `lonlat_extent_of` converts every coordinate.
        if c.is_finite() {
            *c = p.unwrap_or(Coord::new(f64::NAN, f64::NAN));
            lost |= !c.is_finite();
        }
    });
    lost
}

/// What an export to `target` says of the `n` features of `layer` with a place `crs` can't hold
/// ([`project_leaving_out`]): their geometry is left out, and in a format that holds only
/// features with geometry the feature too. `None` for none.
pub fn unplaced_export_note(target: &str, layer: &str, n: usize, crs: Crs) -> Option<crate::loss::Note> {
    let system = if crs == Crs::LonLat { "WGS 84 (EPSG:4326)".to_string() } else { crs.label() };
    (n > 0).then(|| {
        format!("{target}: {n} feature(s) of {layer} have a place that can't be given in {system}, so their geometry is left out (and the feature, in a format that holds only features with geometry)")
    })
    .map(|t| crate::loss::Note::loss(crate::loss::LossCode::DroppedGeometry, t))
}

/// [`project_features`] without a step of its own: it counts each feature in the step under way
/// when `count` is set, and otherwise only stops once the run is cancelled.
pub(crate) fn project_each(features: &mut [crate::Feature], to: &crate::raster::Reprojection, count: bool) -> Result<()> {
    for f in features {
        if count {
            crate::progress::step(1)?;
        } else {
            crate::progress::check()?;
        }
        if let Some(g) = f.geometry.take() {
            let Some(p) = to.whole_geometry(&g) else {
                return Err(DataError::Format(format!("feature {} can't be placed in {}", f.id, to.target().label())));
            };
            f.geometry = Some(p);
        }
    }
    Ok(())
}

/// Defines the CRS of the dataset's native coordinates without changing those numeric values: a
/// relabel. Its coordinates as the file held them (in the system it is held in, else the one it was
/// read in, [`Dataset::crs`], or longitude/latitude without one) are held in `crs` as they are; a
/// dataset held in longitude/latitude while it says another system (a project saved by an older
/// release) has its coordinates brought back to that system first. Refused when a place can't be
/// given in longitude/latitude from `crs`. Builds a copy so a refusal leaves the input intact.
/// Source geometry discarded during import cannot be recovered this way.
pub fn define_projection(ds: &Dataset, crs: Crs) -> Result<Dataset> {
    if ds.crs_incomplete {
        return Err(DataError::Format("geometry was lost during import; import the original file again with a crs override".into()));
    }
    // The system its numbers are in: the one it is held in, or, for a layer held in
    // longitude/latitude, the one it was read in (a project saved by an older release).
    let from = match ds.coord_crs() {
        Crs::LonLat => ds.crs.unwrap_or(Crs::LonLat),
        held => held,
    };
    // As they are while held in the system it was read in, as a file read now is.
    let mut out = project(ds, from)?;
    let to = crs.to(Crs::LonLat).map_err(DataError::Format)?;
    // Every place must convert to longitude/latitude and land within ±180°, ±90°. Counted on
    // threads once there are many ([`crate::ReadPlaces::by`], which goes on threads from the first
    // feature with a converted place, so the box of those is given too); when any doesn't, the
    // error names the first feature, in order, with a place that doesn't. Should a grid arrive
    // between the count and that lookup, so that none fails any more, the layer is taken as it now
    // converts.
    let fits = |g: &Geometry| {
        let (mut valid, mut e) = (true, rustgis_geom::Extent::EMPTY);
        g.for_each_coord(|c| match to.point(c).filter(|l| l.is_finite() && l.x.abs() <= 180.0 && l.y.abs() <= 90.0) {
            Some(l) => e.expand(l),
            None => valid = false,
        });
        (e, valid)
    };
    if crate::ReadPlaces::by(&out.features, fits)?.unplaced > 0
        && let Some(f) = out.features.rows().find(|f| f.geometry().is_some_and(|g| !fits(g).1))
    {
        return Err(DataError::Format(format!(
            "feature {} can't be interpreted in {}; import the original file with a crs override",
            f.id(),
            crs.label()
        )));
    }
    out.held_in = crs;
    out.crs = Some(crs);
    Ok(out)
}

/// Refuses a system for a GeoParquet that has no EPSG code ([`crate::source::parquet::projjson`]),
/// and for a GeoPackage or FlatGeobuf that the file couldn't declare: one without an
/// EPSG code is declared by its WKT definition, and without one (a projection WKT1 has no name
/// for) the file would read as longitude/latitude.
pub(crate) fn check_projected(ext: &str, crs: Crs) -> Result<()> {
    let Some(write) = write_spec(ext) else { return Ok(()) };
    match write.crs {
        CrsSupport::Epsg if crs != Crs::LonLat && crate::source::parquet::projjson(crs).is_none() => {
            return Err(DataError::Unsupported(format!(".{ext} in {}: {}", crs.label(), crate::source::parquet::projjson_refusal(crs))));
        }
        CrsSupport::Definition if write.requires_wkt && crs.epsg() == 0 && crate::raster::wkt::to_wkt(crs).is_none() => {
            return Err(DataError::Unsupported(format!(
                ".{ext} in {}: it has no EPSG code or WKT definition; give the system as an EPSG code",
                crs.label()
            )));
        }
        _ => {}
    }
    Ok(())
}

/// As [`write_bytes`], in the coordinate system `crs`: a GeoPackage, Shapefile or FlatGeobuf (see
/// [`PROJECTED_FORMATS`]) says it; any other format is written only in longitude/latitude.
/// Refused on a place `crs` can't hold, naming its feature; [`write_bytes_noted`] writes the
/// feature without its geometry instead, and says so.
pub fn write_bytes_in(ds: &Dataset, ext: &str, crs: Crs) -> Result<(Vec<u8>, usize)> {
    let ext = ext.to_ascii_lowercase();
    if crs != Crs::LonLat {
        if !holds_a_system(&ext) {
            return Err(DataError::Unsupported(format!(".{ext} in {} (it holds longitude/latitude only)", crs.label())));
        }
        check_projected(&ext, crs)?;
    }
    // From the system the dataset holds its coordinates in: as they are when that is `crs`.
    if crs == ds.coord_crs() {
        return projected_bytes(ds, &ext, crs);
    }
    projected_bytes(&project(ds, crs)?, &ext, crs)
}

/// [`write_bytes_in`] for an export (named `name` in its notes): a feature with a place `crs`
/// can't hold is written without its geometry ([`project_leaving_out`]), and the notes say how
/// many ([`unplaced_export_note`]). For Shapefiles, the notes also count value losses in the
/// rows written. Gives the dataset's [`Dataset::lonlat_extent`], as
/// [`write_path_placed`] does, so a download converts each place once too.
pub fn write_bytes_noted(
    ds: &Dataset,
    ext: &str,
    crs: Crs,
    name: &str,
) -> Result<(Vec<u8>, usize, Vec<crate::loss::Note>, rustgis_geom::Extent)> {
    write_bytes_noted_within(ds, ext, crs, name, ParquetLayout::default(), &Limit::none())
}

/// [`write_bytes_noted`] within `limit`, a GeoParquet laid out as `layout` says: the file, and a zipped format's files before they are
/// zipped, are refused as soon as they would pass it. Written in another system under a limit, a
/// format that goes a feature at a time converts each as it is written; one that needs the layer
/// whole (a Shapefile, GeoParquet, FlatGeobuf) is refused before its converted copy is made when
/// the features, which the copy takes again, are more than the limit.
pub fn write_bytes_noted_within(
    ds: &Dataset,
    ext: &str,
    crs: Crs,
    name: &str,
    layout: ParquetLayout,
    limit: &Limit,
) -> Result<(Vec<u8>, usize, Vec<crate::loss::Note>, rustgis_geom::Extent)> {
    let ext = ext.to_ascii_lowercase();
    if crs != Crs::LonLat {
        if !holds_a_system(&ext) {
            return Err(DataError::Unsupported(format!(".{ext} in {} (it holds longitude/latitude only)", crs.label())));
        }
        check_projected(&ext, crs)?;
    }
    if crs == ds.coord_crs() {
        let (bytes, left_out, notes) = projected_bytes_within(ds, &ext, (crs, layout), limit, Some(name))?;
        return Ok((bytes, left_out, notes, ds.lonlat_extent_checked()?));
    }
    // A local engineering drawing is written only in its own metres (#1971).
    ds.engineering_line(crs).map_err(DataError::Format)?;
    if limit.bounded() {
        if let Some(ByteWriter::Text(writer)) = write_spec(&ext).map(|write| write.bytes) {
            let to = ds.coord_crs().to(crs).map_err(DataError::Format)?;
            // A layer of no features never looks at Cancel as it is written.
            crate::progress::check()?;
            let tally = Cell::default();
            let (bytes, left_out) = walked_bytes_within(ds, writer, crs, Walk::for_export(ds, &to), &tally, limit)?;
            let Tally { unplaced, placed, .. } = tally.get();
            let notes = unplaced_export_note(name, &ds.name, unplaced, crs).into_iter().collect();
            return Ok((bytes, left_out, notes, lonlat_extent_placed(ds, crs, (!to.is_identity()).then_some(placed))?));
        }
        copy_fits(ds, crs, limit)?;
    }
    let (projected, unplaced, placed) = project_leaving_out_placed(ds, crs)?;
    let (bytes, left_out, dbf_notes) = projected_bytes_within(&projected, &ext, (crs, layout), limit, Some(name))?;
    let notes = unplaced_export_note(name, &ds.name, unplaced, crs).into_iter().chain(dbf_notes).collect();
    Ok((bytes, left_out, notes, lonlat_extent_placed(ds, crs, placed)?))
}

/// `ds`'s [`Dataset::lonlat_extent`]: `placed`, the box of the places converted to `crs` for an
/// export, when `crs` is longitude/latitude, else worked out from `ds`, stopped by Cancel
/// ([`Dataset::lonlat_extent_checked`]).
fn lonlat_extent_placed(ds: &Dataset, crs: Crs, placed: Option<rustgis_geom::Extent>) -> Result<rustgis_geom::Extent> {
    match placed {
        Some(e) if crs == Crs::LonLat => Ok(e),
        _ => ds.lonlat_extent_checked(),
    }
}

/// [`write_bytes_in`] for a dataset already in `crs`'s coordinates.
fn projected_bytes(ds: &Dataset, ext: &str, crs: Crs) -> Result<(Vec<u8>, usize)> {
    projected_bytes_within(ds, ext, (crs, ParquetLayout::default()), &Limit::none(), None).map(|(bytes, left_out, _)| (bytes, left_out))
}

/// [`projected_bytes`] within `limit` ([`write_bytes_noted_within`]); when `loss_target` is
/// given, dBase value losses for zipped Shapefiles are counted inside the writer loop without a
/// second full pass.
fn projected_bytes_within(
    ds: &Dataset,
    ext: &str,
    (crs, layout): (Crs, ParquetLayout),
    limit: &Limit,
    loss_target: Option<&str>,
) -> Result<(Vec<u8>, usize, Vec<crate::loss::Note>)> {
    match write_spec(ext).map(|write| write.bytes) {
        Some(ByteWriter::Text(writer)) => {
            walked_bytes_within(ds, writer, crs, Walk::held(ds), &Cell::default(), limit).map(|(b, l)| (b, l, Vec::new()))
        }
        writer => {
            crate::progress::begin(ds.features.len());
            // `export_loss_kind(ext) == Losses::Dbf` is paired exclusively with `ZIPPED_SHAPEFILE`
            // (`.zip`); if another DBF-backed format is added to `Losses::Dbf`, pair its writer here.
            if export_loss_kind(ext) == Losses::Dbf
                && let Some(target) = loss_target
            {
                return limit.whole(vector_write::zipped_shapefile_noted(ds, crs, limit, target));
            }
            let made = match writer {
                Some(ByteWriter::Binary(write)) => write(ds, crs, limit),
                Some(ByteWriter::Fed(write)) => {
                    let mut out = limit.buffer();
                    write(ds, crs, layout, &mut Placing::held(), &mut out).map(|left_out| (out.into_inner(), left_out))
                }
                _ => Err(DataError::Unsupported(ext.to_string())),
            };
            limit.whole(made).map(|(b, l)| (b, l, Vec::new()))
        }
    }
}

/// Refuses, before it is made, the copy of `ds`'s features in `crs` that a writer needing the
/// layer whole would take, when the features are more than `limit` holds: the copy is held beside
/// the layer and the file.
fn copy_fits(ds: &Dataset, crs: Crs, limit: &Limit) -> Result<()> {
    let (needs, room) = (ds.features.held_bytes(), limit.most());
    if needs <= room {
        return Ok(());
    }
    let (needs, room) = sizes_apart(needs, room);
    Err(DataError::Format(format!(
        "{}: writing it in {} takes a converted copy of its features, {needs}, more than the {room} this download has room for; select the features you need, use Make Layer From Selected Features and export that layer, export a clipped layer, or use the desktop app",
        ds.name,
        crs.label(),
    )))
}

/// How two sizes, `more` larger than `less`, are said: in MiB, or in bytes where the MiB don't tell
/// them apart.
pub fn sizes_apart(more: usize, less: usize) -> (String, String) {
    let (more_mib, less_mib) = (more.div_ceil(1 << 20), less.div_ceil(1 << 20));
    if more_mib > less_mib {
        return (format!("{more_mib} MiB"), format!("{less_mib} MiB"));
    }
    (format!("{more} bytes"), format!("{less} bytes"))
}

/// [`projected_bytes_within`] for text, with features given by `walk` in `crs`'s coordinates.
fn walked_bytes_within(
    ds: &Dataset,
    writer: TextWriter,
    crs: Crs,
    walk: Walk<'_>,
    tally: &Cell<Tally>,
    limit: &Limit,
) -> Result<(Vec<u8>, usize)> {
    crate::progress::begin(ds.features.len());
    let mut out = limit.buffer();
    let input = TextInput { ds, walk, tally, name_field: name_field(ds), crs };
    let made = writer.write(input, &mut out).and_then(|left_out| {
        let file = out.into_inner();
        let file = if writer.zip_document { crate::zip::write_within(&[("doc.kml".to_string(), file)], limit)? } else { file };
        Ok((file, left_out))
    });
    limit.whole(made)
}

/// A feature as a writer takes it: its attributes borrowed, and its geometry too unless it was
/// converted, so a large value is never copied before a limit can refuse it.
pub(crate) struct Row<'a> {
    pub(crate) id: u64,
    pub(crate) geometry: Option<Cow<'a, Geometry>>,
    /// The row its values are read from.
    pub(crate) row: crate::RowRef<'a>,
}

impl<'a> Row<'a> {
    pub(crate) fn held(f: crate::RowRef<'a>) -> Self {
        Row { id: f.id(), geometry: f.geometry().map(Cow::Borrowed), row: f }
    }

    /// Its value in field `field`, or Null where it has none.
    pub(crate) fn value(&self, field: usize) -> ValueRef<'a> {
        self.row.value(field)
    }

    /// Its values in field order.
    pub(crate) fn values(&self) -> crate::Values<'a> {
        self.row.values()
    }
}

/// A layer's features as a writer walks them: as they are held, or each converted as it is
/// reached, so that a file made to be downloaded needs no converted copy of the layer.
#[derive(Clone, Copy)]
pub(crate) struct Walk<'a> {
    features: &'a crate::Features,
    convert: Option<(&'a crate::raster::Reprojection, Convert)>,
}

/// Which conversion a walk makes: that of the copy it stands in for, so both leave out the same.
#[derive(Clone, Copy)]
enum Convert {
    /// [`project_leaving_out`]'s.
    Export,
    /// [`Dataset::in_lonlat_leaving_out`]'s.
    LonLat,
}

/// What a walk met, counted in the features as it gave them.
#[derive(Clone, Copy)]
pub(crate) struct Tally {
    /// Features whose geometry the conversion left out.
    unplaced: usize,
    /// Features with no geometry, those among them.
    without_geometry: usize,
    /// Features a GPX file leaves out ([`gpx_left_out`]).
    gpx_left_out: usize,
    /// The box of the places an export's conversion placed.
    placed: rustgis_geom::Extent,
}

impl Default for Tally {
    fn default() -> Self {
        Tally { unplaced: 0, without_geometry: 0, gpx_left_out: 0, placed: rustgis_geom::Extent::EMPTY }
    }
}

impl<'a> Walk<'a> {
    pub(crate) fn held(ds: &'a Dataset) -> Self {
        Walk { features: &ds.features, convert: None }
    }

    /// Converted by `to` as an export in another system is.
    fn for_export(ds: &'a Dataset, to: &'a crate::raster::Reprojection) -> Self {
        Walk { features: &ds.features, convert: (!to.is_identity()).then_some((to, Convert::Export)) }
    }

    /// Converted by `to`, its [`Dataset::lonlat_conversion`], as its copy in longitude/latitude is.
    fn in_lonlat(ds: &'a Dataset, to: &'a crate::raster::Reprojection) -> Self {
        Walk { features: &ds.features, convert: (!to.is_identity()).then_some((to, Convert::LonLat)) }
    }

    /// Each feature's row in turn, counted in `tally` when there is one. Only a converted one's
    /// geometry is made, and dropped before the next is.
    pub(crate) fn rows(self, tally: Option<&'a Cell<Tally>>) -> impl Iterator<Item = Row<'a>> {
        self.features.rows().map(move |f| {
            let mut placed = rustgis_geom::Extent::EMPTY;
            let geometry = match (f.geometry(), self.convert) {
                (None, _) => None,
                (Some(g), None) => Some(Cow::Borrowed(g)),
                (Some(g), Some((to, Convert::Export))) => {
                    let mut g = g.clone();
                    (!project_geometry(&mut g, to, &mut placed)).then_some(Cow::Owned(g))
                }
                (Some(g), Some((to, Convert::LonLat))) => crate::lonlat_or_left_out(g, to).map(Cow::Owned),
            };
            if let Some(tally) = tally {
                let mut t = tally.get();
                t.unplaced += usize::from(f.geometry().is_some() && geometry.is_none());
                t.without_geometry += usize::from(geometry.is_none());
                t.gpx_left_out += usize::from(gpx_leaves_out(geometry.as_deref()));
                t.placed = t.placed.union(&placed);
                tally.set(t);
            }
            Row { id: f.id(), geometry, row: f }
        })
    }
}

/// The text formats of `data.convert`. Other spellings, including file aliases like
/// `json` and `kmz`, fall back to WKT.
fn text_format(format: &str) -> TextWriter {
    if matches!(format, "geojson" | "csv" | "kml" | "gpx")
        && let Some(ByteWriter::Text(writer)) = write_spec(format).map(|write| write.bytes)
    {
        return writer;
    }
    TextWriter::WKT
}

/// The text `data.convert` makes of a dataset in longitude/latitude, in `format` (`geojson`,
/// `csv`, `kml`, `gpx`, else WKT in a CSV), within `limit`. KML and GPX name placemarks by the
/// field `name_field`.
pub fn text_bytes_within(ds: &Dataset, format: &str, name_field: Option<usize>, limit: &Limit) -> Result<Vec<u8>> {
    let mut out = limit.buffer();
    let input = TextInput { ds, walk: Walk::held(ds), tally: &Cell::default(), name_field, crs: Crs::LonLat };
    let made = text_format(format).write(input, &mut out);
    limit.whole(made.map(|_| out.into_inner()))
}

/// What [`text_bytes_in_lonlat_within`] made, and what it counted as it went.
pub struct LonLatText {
    pub bytes: Vec<u8>,
    /// Features written without their geometry, as a place of each can't be given in
    /// longitude/latitude.
    pub unplaced: usize,
    /// Features with no geometry in longitude/latitude, those among them.
    pub without_geometry: usize,
    /// Features a GPX file leaves out ([`gpx_left_out`]).
    pub gpx_left_out: usize,
}

/// [`text_bytes_within`] for a dataset held in any system: the file its copy in longitude/latitude
/// ([`Dataset::in_lonlat_leaving_out`]) gives, each feature converted as it is written, so that
/// copy is never held.
pub fn text_bytes_in_lonlat_within(ds: &Dataset, format: &str, name_field: Option<usize>, limit: &Limit) -> Result<LonLatText> {
    let to = ds.lonlat_conversion().map_err(DataError::of_conversion)?;
    crate::progress::check()?;
    let tally = Cell::default();
    let mut out = limit.buffer();
    let input = TextInput { ds, walk: Walk::in_lonlat(ds, &to), tally: &tally, name_field, crs: Crs::LonLat };
    let made = text_format(format).write(input, &mut out);
    let Tally { unplaced, without_geometry, gpx_left_out, .. } = tally.get();
    limit.whole(made.map(|_| LonLatText { bytes: out.into_inner(), unplaced, without_geometry, gpx_left_out }))
}

/// Writes a dataset by extension (`.geojson`/`.json`, `.csv`, `.fgb`, `.gpkg` on the desktop,
/// `.parquet`/`.geoparquet`, `.shp`, `.zip`, `.kml`, `.kmz` or `.gpx`); returns the number of features the
/// format couldn't hold (FlatGeobuf, KML, GPX and Shapefile hold only features with geometry). A
/// Shapefile is written as its `.shp`, `.shx`, `.dbf`, `.prj` and `.cpg` files (or zipped, to a
/// `.zip`). GeoPackage exports require a new path and never replace an existing file.
pub fn write_path(ds: &Dataset, path: &Path) -> Result<usize> {
    write_path_in(ds, path, Crs::LonLat)
}

/// How a GeoPackage export treats a GeoPackage already at its path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GpkgMode {
    /// Writes a new file; an existing one is refused, as it may hold other tables.
    #[default]
    NewFile,
    /// Adds the table to the GeoPackage (a new file when there is none); refuses a table of its
    /// name.
    AddTable,
    /// Replaces the GeoPackage's feature or attribute table of its name, which must be there.
    ReplaceTable,
}

/// Where a GeoPackage export puts its table: how, and under what name (default: the layer's).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GpkgTable {
    pub mode: GpkgMode,
    pub name: Option<String>,
}

/// The table a GeoPackage export wrote: its name in the file (a reserved name is prefixed),
/// whether it replaced one, and the views and triggers on other tables that name a replaced one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpkgWritten {
    pub table: String,
    pub replaced: bool,
    pub dependents: Vec<String>,
    pub declaration_changes: DeclarationChanges,
    pub dropped: GpkgDropped,
}

/// What went with a replaced GeoPackage table that the new one is made without. The spatial index
/// every export makes again, and the feature count GDAL keeps, aren't counted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpkgDropped {
    /// Those of its unique columns too.
    pub indexes: usize,
    pub triggers: usize,
    /// Its own title and description, and its columns' records (titles, descriptions, value domains).
    pub descriptions: usize,
    pub metadata_links: usize,
    pub extensions: usize,
}

/// The result of comparing the declarations of a file or table it replaced.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DeclarationChanges {
    /// No previous declarations to compare, or no changes among matching columns.
    #[default]
    Unchanged,
    /// Matching columns whose declarations differ, in output column order.
    Compared { columns: Vec<String>, unresolved: usize },
    /// The comparison could not read the declarations.
    Unavailable,
}

impl DeclarationChanges {
    /// An empty comparison needs no notice.
    pub(crate) fn compared(columns: Vec<String>, unresolved: usize) -> Self {
        if columns.is_empty() && unresolved == 0 { Self::Unchanged } else { Self::Compared { columns, unresolved } }
    }
}

/// The result of a file export that can compare Shapefile declarations.
pub struct PathWritten {
    pub left_out: usize,
    pub table: Option<GpkgWritten>,
    pub notes: Vec<crate::loss::Note>,
    /// Changes to the declarations of a Shapefile this export overwrote.
    pub declaration_changes: DeclarationChanges,
}

/// What saving a Shapefile over files there did besides writing its parts, for the caller to
/// say ([`ShapefileSaved::notes`]). Empty for other formats and for a Shapefile saved anew.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ShapefileSaved {
    /// The old file's `.prj` files removed, every spelling that was there by the name it had: the
    /// system written has no `.prj` form, and they would go on saying another.
    pub(crate) removed_prj: Vec<std::path::PathBuf>,
    /// Those of them that couldn't be removed, so still say the old file's system.
    pub(crate) kept_prj: Vec<std::path::PathBuf>,
    /// The note for parts kept under another spelling beside the ones written (`ROADS.DBF`
    /// beside the `ROADS.dbf` written, where case is told apart).
    pub(crate) kept: Option<String>,
}

impl ShapefileSaved {
    /// What to say of it, each note naming `path`.
    pub(crate) fn notes(&self, path: &str) -> crate::loss::Notes {
        let mut notes: crate::loss::Notes =
            self.kept.iter().cloned().map(|text| crate::loss::Note::loss(crate::loss::LossCode::ChangedStaleSidecar, text)).collect();
        if !self.removed_prj.is_empty() {
            let names: Vec<String> =
                self.removed_prj.iter().map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).collect();
            notes.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedCrsName,
                format!(
                    "{path}: {} removed: {} the old file's system, and the one written has no .prj form",
                    names.join(", "),
                    if names.len() == 1 { "it said" } else { "they said" }
                ),
            ));
        }
        if !self.kept_prj.is_empty() {
            let names: Vec<String> =
                self.kept_prj.iter().map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).collect();
            let (what, says) = match names.len() {
                1 => ("1 old .prj".to_string(), "still says"),
                n => (format!("{n} old .prj files"), "still say"),
            };
            notes.push(crate::loss::Note::loss(crate::loss::LossCode::ChangedStaleSidecar, format!(
                "{path}: {what} could not be removed and {says} the old file's system, though the one written has no .prj form ({}); remove {} by hand",
                names.join(", "),
                if names.len() == 1 { "it" } else { "them" }
            )));
        }
        notes
    }
}

/// As [`write_path`], in the coordinate system `crs` (a GeoPackage, Shapefile or FlatGeobuf; see
/// [`write_bytes_in`]). Refused on a place `crs` can't hold, naming its feature, as it gives no
/// notes to say it; [`write_path_to`] writes the feature without its geometry instead, and says so.
/// For the same reason a Shapefile saved over one with a `.prj` in a system that has no `.prj`
/// form is refused rather than its `.prj` removed unsaid ([`write_path_to`] removes it and says so).
pub fn write_path_in(ds: &Dataset, path: &Path, crs: Crs) -> Result<usize> {
    write_path_as(ds, path, crs, (&GpkgTable::default(), ParquetLayout::default()), false, false, false)
        .map(|(written, _)| written.left_out)
}

/// As [`write_path_in`], a GeoPackage's table placed as `gpkg` says (other formats ignore it):
/// also returns the table written and export notes. For a Shapefile, these include value losses
/// and old parts left behind after replacement ([`kept_backups_note`]). A feature with a place `crs`
/// can't hold is written without its geometry, and the notes say how many
/// ([`unplaced_export_note`]).
pub fn write_path_to(
    ds: &Dataset,
    path: &Path,
    crs: Crs,
    gpkg: &GpkgTable,
) -> Result<(usize, Option<GpkgWritten>, Vec<crate::loss::Note>)> {
    write_path_as(ds, path, crs, (gpkg, ParquetLayout::default()), true, false, false)
        .map(|(written, _)| (written.left_out, written.table, written.notes))
}

/// As [`write_path_to`], also reporting declaration changes when a Shapefile is overwritten.
pub fn write_path_compared(ds: &Dataset, path: &Path, crs: Crs, gpkg: &GpkgTable) -> Result<PathWritten> {
    write_path_as(ds, path, crs, (gpkg, ParquetLayout::default()), true, true, false).map(|(written, _)| written)
}

/// [`write_path_compared`], also giving the dataset's [`Dataset::lonlat_extent`]: taken from the
/// places converted for the file when it is written in longitude/latitude from another system,
/// so each is converted once, and otherwise from the dataset before the write, so cancelling the
/// extent pass never leaves a committed destination behind.
pub fn write_path_placed(
    ds: &Dataset,
    path: &Path,
    crs: Crs,
    gpkg: &GpkgTable,
    layout: ParquetLayout,
) -> Result<(PathWritten, rustgis_geom::Extent)> {
    write_path_as(ds, path, crs, (gpkg, layout), true, true, true)
}

/// [`write_path_to`], leaving out a geometry `crs` can't hold (`leaving_out`, said in the notes)
/// or refusing it ([`write_path_in`]); when `want_lonlat` is set, also computes the dataset's
/// longitude/latitude extent before committing the destination file.
fn write_path_as(
    ds: &Dataset,
    path: &Path,
    crs: Crs,
    (gpkg, layout): (&GpkgTable, ParquetLayout),
    leaving_out: bool,
    compare: bool,
    want_lonlat: bool,
) -> Result<(PathWritten, rustgis_geom::Extent)> {
    // Every format's writer, a Shapefile's parts and a GeoPackage's database too, writes beside
    // or at `path`: checked once here as well as by the atomic writes (#4005).
    crate::open_guard::check(path)?;
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if crs != Crs::LonLat && PROJECTED_FORMATS.contains(&ext.as_str()) {
        check_projected(&ext, crs)?;
    }
    let writer = write_spec(&ext).map_or(PathWriter::Atomic, |write| write.path);
    if !matches!(writer, PathWriter::Special(_) | PathWriter::Shapefile) {
        if crs != Crs::LonLat && !holds_a_system(&ext) {
            return Err(DataError::Unsupported(format!(".{ext} in {} (it holds longitude/latitude only)", crs.label())));
        }
        if write_spec(&ext).is_none() {
            return Err(DataError::Unsupported(ext));
        }
    }
    let projected;
    let to;
    // GeoParquet and FlatGeobuf go to the file as they are written, each run of rows converted as
    // it is reached: neither the file nor a converted copy of the layer is held.
    let fed = match write_spec(&ext).map(|write| write.bytes) {
        Some(ByteWriter::Fed(write)) => Some(write),
        _ => None,
    };
    let mut placing = None;
    // From the system the dataset holds its coordinates in ([`project_leaving_out`]): as they are
    // when that is `crs`, and when `crs` is one the format can't hold, which is refused above. A
    // feature with a place `crs` can't hold is written without its geometry, and said.
    let mut unplaced = 0;
    let mut placed = None;
    let src = ds;
    // On the desktop a `.shp` of lines or polygons converts each row as it writes it, so no
    // converted copy of the layer is made either. A point layer converts a copy, which is small, as
    // a point row left out can change its shape type and with it every record's size; so does an
    // archive, as converting again for its passes costs more.
    let in_writer = cfg!(not(target_arch = "wasm32")) && matches!(writer, PathWriter::Shapefile) && ds.geometry_type != GeometryType::Point;
    let ds = if crs == ds.coord_crs() {
        ds
    } else if fed.is_some() || in_writer {
        // A local engineering drawing is written only in its own metres (#1971).
        ds.engineering_line(crs).map_err(DataError::Format)?;
        to = ds.coord_crs().to(crs).map_err(DataError::Format)?;
        placing = Some(Placing::converting(&to, leaving_out));
        ds
    } else {
        (projected, unplaced, placed) = if leaving_out { project_leaving_out_placed(ds, crs)? } else { (project(ds, crs)?, 0, None) };
        &projected
    };
    // Compute any fallback extent before writing so Cancel never discards a committed file or
    // replaced GeoPackage table. When a fed writer converts into longitude/latitude on the fly,
    // `placing.placed()` produces the extent during the write without a second pass.
    let fed_gives_lonlat = (fed.is_some() || in_writer) && crs == Crs::LonLat && placing.as_ref().is_some_and(|p| p.placed().is_some());
    let pre_lonlat = if want_lonlat && !fed_gives_lonlat { Some(lonlat_extent_placed(src, crs, placed)?) } else { None };
    let target = path.to_string_lossy();
    let notes = |unplaced| {
        // Both `.shp` (desktop and wasm) and `.zip` count dBase value losses inside their writer loops.
        unplaced_export_note(&target, &ds.name, unplaced, crs).into_iter().collect::<Vec<_>>()
    };
    // A text file goes to its staged file as it is made (CSV, GeoJSON, KML, GPX), never held
    // whole: only a KMZ's document is zipped once made.
    let streamed = write_spec(&ext).and_then(|write| match write.bytes {
        ByteWriter::Text(text) if !text.zip_document => Some(text),
        _ => None,
    });
    let mut placing = placing.unwrap_or_else(Placing::held);
    let mut written = match (writer, streamed, fed) {
        (PathWriter::Special(write), _, _) => write(PathInput { ds, path, crs, gpkg, leaving_out, compare, placing: &mut placing })?,
        (PathWriter::Shapefile, _, _) => {
            let written = vector_write::shapefile(PathInput { ds, path, crs, gpkg, leaving_out, compare, placing: &mut placing })?;
            if in_writer {
                (unplaced, placed) = (placing.unplaced, placing.placed());
            }
            written
        }
        (_, _, Some(write)) => {
            crate::progress::begin(ds.features.len());
            let left_out = write_atomic_with(path, |file| write(ds, crs, layout, &mut placing, file))?;
            (unplaced, placed) = (placing.unplaced, placing.placed());
            PathWritten { left_out, table: None, notes: Vec::new(), declaration_changes: DeclarationChanges::Unchanged }
        }
        // On the desktop, a zipped Shapefile's parts are encoded straight into the archive's entries.
        #[cfg(not(target_arch = "wasm32"))]
        (PathWriter::Archive, _, _) => {
            let declaration_changes =
                if compare && path.try_exists().unwrap_or(true) { DeclarationChanges::Unavailable } else { DeclarationChanges::Unchanged };
            let base = vector_write::zipped_base(&ds.name);
            let (left_out, notes) = shapefile_export::write_zipped(ds, path, crs, &base, leaving_out.then_some(target.as_ref()))?;
            PathWritten { left_out, table: None, notes, declaration_changes }
        }
        (_, Some(text), _) => {
            crate::progress::begin(ds.features.len());
            let input = TextInput { ds, walk: Walk::held(ds), tally: &Cell::default(), name_field: name_field(ds), crs };
            let left_out = write_atomic_with(path, |file| text.write(input, file))?;
            PathWritten { left_out, table: None, notes: Vec::new(), declaration_changes: DeclarationChanges::Unchanged }
        }
        _ => {
            let loss_target = leaving_out.then_some(target.as_ref());
            let (bytes, left_out, value_notes) = projected_bytes_within(ds, &ext, (crs, layout), &Limit::none(), loss_target)?;
            let declaration_changes = if compare && matches!(writer, PathWriter::Archive) && path.try_exists().unwrap_or(true) {
                DeclarationChanges::Unavailable
            } else {
                DeclarationChanges::Unchanged
            };
            write_atomic(path, &bytes)?;
            PathWritten { left_out, table: None, notes: value_notes, declaration_changes }
        }
    };
    written.notes.splice(..0, notes(unplaced));
    let lonlat = if want_lonlat { pre_lonlat.or(placed).unwrap_or(rustgis_geom::Extent::EMPTY) } else { rustgis_geom::Extent::EMPTY };
    Ok((written, lonlat))
}

/// Stages all parts before replacing any destination. Both writers use the same sidecar
/// spelling checks, schema comparison, and rollback on a failed or cancelled install.
fn save_shapefile(
    path: &Path,
    crs: Crs,
    fields: &[Field],
    leaving_out: bool,
    compare: bool,
    write: impl FnOnce(&crate::sidecar::Sidecars) -> Result<(Vec<(&'static str, StagedWrite)>, usize)>,
) -> Result<PathWritten> {
    // Each part under the name it has (`ROADS.DBF`), a new one in the case of the `.shp`.
    let files = crate::sidecar::Sidecars::shapefile(path);
    if let Some(other) = files.other_shp() {
        return Err(DataError::Format(format!(
            "{}: {} is there too, a Shapefile of the same name in another case whose parts can't be told from this one's; rename one of them; nothing was written",
            path.display(),
            other.display()
        )));
    }
    // Its spatial indexes would no longer match; another spelling of a part stays, and is
    // said. In a system no `.prj` can describe, none is written, and the old file's (in
    // any spelling) goes too, and is said: it would go on saying another system.
    let old_prj: Vec<std::path::PathBuf> = if shapefile_prj(crs).is_none() {
        // Only a file says a system: a folder or a link to nothing there isn't one.
        files.spellings("prj").into_iter().filter(|p| p.is_file()).map(Path::to_path_buf).collect()
    } else {
        Vec::new()
    };
    // Only a caller that takes the notes (`leaving_out`, [`write_path_to`]) can be told.
    if let Some(prj) = old_prj.first()
        && !files.file().is_file()
    {
        return Err(DataError::Format(format!(
            "{}: {} is already there, and {} has no .prj form; remove it or save to another name; nothing was written",
            path.display(),
            prj.display(),
            crs.label()
        )));
    }
    if let Some(prj) = old_prj.first().filter(|_| !leaving_out) {
        return Err(DataError::Format(format!(
            "{}: {} has no .prj form, and {} would go on saying the old file's system; remove it or save to another name; nothing was written",
            path.display(),
            crs.label(),
            prj.display()
        )));
    }
    let (mut staged, left_out) = write(&files)?;
    crate::progress::check()?;
    // Found again before the parts are placed: a part put there under another spelling
    // meanwhile, which a reader would take instead of the one written, refuses the save.
    let again = crate::sidecar::Sidecars::shapefile(path);
    let moved = again
        .other_shp()
        .map(Path::to_path_buf)
        .or_else(|| staged.iter().map(|(e, _)| again.path(e)).find(|p| !staged.iter().any(|(_, part)| part.destination() == p)));
    if let Some(moved) = moved {
        return Err(DataError::Format(format!(
            "{}: {} appeared while it was written, and would be read instead of the part written; nothing was written",
            path.display(),
            moved.display()
        )));
    }
    // In a system no `.prj` can describe, one put there meanwhile would go on saying
    // another system beside the file written.
    let new_prj = if shapefile_prj(crs).is_none() {
        again.spellings("prj").into_iter().find(|p| p.is_file() && !old_prj.iter().any(|o| o == p)).map(Path::to_path_buf)
    } else {
        None
    };
    if let Some(prj) = new_prj {
        return Err(DataError::Format(format!(
            "{}: {} appeared while it was written, and would go on saying another system, as {} has no .prj form; nothing was written",
            path.display(),
            prj.display(),
            crs.label()
        )));
    }
    let declaration_changes = if compare {
        let after = staged
            .iter()
            .find(|(ext, _)| *ext == "dbf")
            .and_then(|(_, part)| part.tmp.as_deref())
            .and_then(|p| crate::dbf::read_declarations(p).ok())
            .map(|(columns, _)| columns);
        shapefile_declaration_changes(path, again.existing("dbf").or(again.unreadable("dbf")), after.as_deref(), fields)
    } else {
        DeclarationChanges::Unchanged
    };
    // The spatial indexes there now, as found again, would no longer match.
    let mut stale: Vec<std::path::PathBuf> =
        crate::sidecar::SHAPEFILE_INDEXES.iter().flat_map(|e| again.spellings(e)).map(Path::to_path_buf).collect();
    stale.extend(old_prj.iter().cloned());
    // Streamed parts can spend a full source pass in staging after copying the old modes.
    #[cfg(unix)]
    for (_, part) in &staged {
        part.check_destination_mode()?;
    }
    let staged: Vec<_> = staged.iter_mut().filter_map(|(_, part)| part.tmp.take().map(|tmp| (tmp, part.path.clone()))).collect();
    let (kept, stale_left) = place_shapefile(files.file(), &staged, &stale)?;
    let (kept_prj, removed_prj) = old_prj.into_iter().partition(|p| stale_left.contains(p));
    let saved = ShapefileSaved { removed_prj, kept_prj, kept: again.duplicates_note() };
    let notes = kept_backups_note(path, &kept)
        .map(crate::loss::Note::plain)
        .into_iter()
        .chain(kept_indexes_note(path, &stale_left))
        .chain(saved.notes(&path.display().to_string()))
        .collect();
    Ok(PathWritten { left_out, table: None, notes, declaration_changes })
}

/// Compares the old attributes (`old_dbf`, the `.dbf` the Shapefile at `path` had, or what is there
/// at its name when it isn't a file, which can't be compared; `None` when there is nothing)
/// independently of the state of the geometry file.
fn shapefile_declaration_changes(
    path: &Path,
    old_dbf: Option<&Path>,
    after: Option<&[crate::dbf::Column]>,
    fields: &[Field],
) -> DeclarationChanges {
    let Some(after) = after else { return DeclarationChanges::Unavailable };
    let Some(old_dbf) = old_dbf else { return DeclarationChanges::Unchanged };
    match crate::dbf::read_declarations(old_dbf) {
        Ok((before, ldid)) => compare_dbf_declarations(&before, after, fields, crate::dbf::declaration_names(path, &before, ldid)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => DeclarationChanges::Unchanged,
        Err(_) => DeclarationChanges::Unavailable,
    }
}

/// Matches original export names first, then stored output names and unambiguous writer aliases.
/// Original names pair legacy eleven-byte descriptors correctly after field reordering.
/// Without those matches, `abcdefghijk` and `abcdefghijl` can match `abcdefghij` and `abcdefgh_1`
/// together; with just one output name present, that collision group stays unresolved.
fn compare_dbf_declarations(
    before: &[crate::dbf::Column],
    after: &[crate::dbf::Column],
    fields: &[Field],
    decoded: Vec<Option<String>>,
) -> DeclarationChanges {
    use std::collections::{HashMap, HashSet};

    let mut unresolved = decoded.iter().filter(|name| name.is_none()).count();
    let mut exact = HashMap::new();
    let mut stored = HashMap::new();
    for (i, name) in decoded.iter().enumerate() {
        if let Some(name) = name {
            exact.entry(name.to_ascii_lowercase()).or_insert(i);
            stored.entry(name.as_str()).or_insert(i);
        }
    }
    // Original export names survive field reordering; numbered writer aliases do not.
    let original: Vec<_> =
        fields.iter().map(|f| stored.get(f.name.as_str()).or_else(|| exact.get(&f.name.to_ascii_lowercase())).copied()).collect();
    let mut claimed = HashMap::new();
    for &old in original.iter().flatten() {
        *claimed.entry(old).or_insert(0) += 1;
    }
    let mut writer = DbfNames::default();
    // An undecodable name may reserve a writer collision number. Only exact matches remain
    // trustworthy when the complete old numbering sequence cannot be reconstructed.
    let generated: Vec<_> = if decoded.iter().any(Option::is_none) {
        vec![None; decoded.len()]
    } else {
        decoded.iter().map(|name| name.as_deref().map(|name| writer.assign(name).to_ascii_lowercase())).collect()
    };
    let names: Vec<_> = after.iter().map(|c| std::str::from_utf8(&c.name).ok()).collect();
    let keys: Vec<_> = names.iter().map(|name| name.map(str::to_ascii_lowercase)).collect();
    let mut written = HashMap::new();
    for key in keys.iter().flatten() {
        *written.entry(key.as_str()).or_insert(0) += 1;
    }

    let mut aliases = HashMap::new();
    let mut incomplete = HashSet::new();
    let mut used_by_exact_match = HashSet::new();
    for (i, (name, generated)) in decoded.iter().zip(&generated).enumerate() {
        let (Some(name), Some(generated)) = (name, generated) else { continue };
        let key = name.to_ascii_lowercase();
        if exact.get(&key) == Some(&i) && written.get(key.as_str()) == Some(&1) {
            // A generated alias cannot consume a descriptor already matched under its stored name.
            used_by_exact_match.insert(generated.as_str());
            continue;
        }
        let group = dbf_name_base(name).to_ascii_lowercase();
        if written.get(generated.as_str()) != Some(&1) || exact.contains_key(generated) && generated != &key {
            incomplete.insert(group.clone());
        }
        aliases.insert(generated.as_str(), (i, group));
    }

    let mut changed = Vec::new();
    for (at, ((column, name), key)) in after.iter().zip(names).zip(&keys).enumerate() {
        let (Some(name), Some(key)) = (name, key) else {
            unresolved += 1;
            continue;
        };
        let key = key.as_str();
        let direct = original.get(at).copied().flatten();
        let old = direct.filter(|i| claimed.get(i) == Some(&1)).or_else(|| {
            exact
                .get(key)
                .copied()
                .or_else(|| {
                    let (i, group) = aliases.get(key)?;
                    (!incomplete.contains(group)).then_some(*i)
                })
                .filter(|i| !claimed.contains_key(i))
        });
        if let Some(old) = old.and_then(|i| before.get(i)).filter(|_| written.get(key) == Some(&1)) {
            if !column.same_declaration(old) {
                changed.push(name.to_owned());
            }
        } else if direct.is_some() || exact.contains_key(key) || aliases.contains_key(key) || used_by_exact_match.contains(key) {
            unresolved += 1;
        }
    }
    DeclarationChanges::compared(changed, unresolved)
}

/// Writes each of a Shapefile's parts (its path and bytes) to a temporary file beside it, synced
/// to the disk; returns each temporary file with the part it becomes. Nothing is left behind
/// when one fails or the run is cancelled (see [`place_shapefile`]).
#[cfg(any(not(target_arch = "wasm32"), test))]
pub(crate) fn stage_shapefile(parts: &[(std::path::PathBuf, Vec<u8>)]) -> Result<Vec<(std::path::PathBuf, std::path::PathBuf)>> {
    let mut written: Vec<(std::path::PathBuf, std::path::PathBuf)> = Vec::new();
    let staged = parts.iter().try_for_each(|(target, bytes)| {
        let tmp = temp_beside(target)?;
        let result = write_new_like(&tmp, target, bytes);
        if result.is_ok() {
            written.push((tmp, target.clone()));
        }
        result
    });
    // A cancel before the parts land leaves the old Shapefile as it was.
    if let Err(e) = staged.map_err(DataError::from).and_then(|()| crate::progress::check()) {
        unstage(&written);
        return Err(e);
    }
    Ok(written)
}

/// Removes the temporary files [`stage_shapefile`] wrote.
pub(crate) fn unstage(staged: &[(std::path::PathBuf, std::path::PathBuf)]) {
    for (tmp, _) in staged {
        let _ = std::fs::remove_file(tmp);
    }
}

/// Renames each staged part of the Shapefile at `path` ([`stage_shapefile`]) into place, the
/// `.shp` last, so a failed write leaves the old Shapefile whole: each old part is moved aside
/// first and put back if any new part fails to land, and a Cancel before the last part lands
/// rolls back the same way. Once all have landed, the old parts and the `stale` files are
/// removed: the spatial indexes that would no longer match (`.qix`, `.sbn`, `.sbx`, as the
/// folder spells them, [`crate::sidecar::Sidecars`]) and any other the caller replaces (an old
/// `.prj` in a system that has none).
///
/// Returns the old parts that landed but couldn't be removed afterwards, each as the hidden copy
/// that holds it ([`kept_backups_note`] says them), and the `stale` files still there because
/// their removal failed ([`kept_indexes_note`], and a caller's own note for an old `.prj`): the
/// caller must say both. When a part fails to land and every old part is put back, the error
/// names `path` and says nothing changed.
pub(crate) fn place_shapefile(
    path: &Path,
    staged: &[(std::path::PathBuf, std::path::PathBuf)],
    stale: &[std::path::PathBuf],
) -> Result<(Vec<std::path::PathBuf>, Vec<std::path::PathBuf>)> {
    let mut written: Vec<&(std::path::PathBuf, std::path::PathBuf)> = staged.iter().collect();
    written.sort_by_key(|(_, target)| target == path);
    let mut backups: Vec<(std::path::PathBuf, std::path::PathBuf)> = Vec::new();
    let mut placed: Vec<std::path::PathBuf> = Vec::new();
    let mut result = Ok(());
    for (tmp, target) in written {
        // A cancel before the last part lands rolls back like a failed rename.
        if crate::progress::check().is_err() {
            result = Err(std::io::Error::other(DataError::Cancelled));
            break;
        }
        if target.exists() {
            // Any failure here rolls back like a failed rename.
            let bak = match temp_beside(target) {
                Ok(b) => b,
                Err(e) => {
                    result = Err(e);
                    break;
                }
            };
            // Reserve this name before moving the old part: a previous crash's backup
            // (or a symlink) must never be replaced when a process id is reused.
            if let Err(e) = std::fs::OpenOptions::new().write(true).create_new(true).open(&bak).map(drop) {
                result = Err(e);
                break;
            }
            if let Err(e) = std::fs::rename(target, &bak) {
                let _ = std::fs::remove_file(&bak);
                #[cfg(windows)]
                let e = classify_windows_directory_replace_error(e, target);
                result = Err(e);
                break;
            }
            backups.push((bak, target.clone()));
        }
        if let Err(e) = rename_file(tmp, target) {
            result = Err(e);
            break;
        }
        placed.push(target.clone());
    }
    if let Err(e) = result {
        // A new part that can't be removed, where no old one is put back over it, is named.
        let mut kept = Vec::new();
        for p in &placed {
            if std::fs::remove_file(p).is_err() && !backups.iter().any(|(_, target)| target == p) {
                kept.push(format!("the new {} is left", p.display()));
            }
        }
        // An old part that can't be put back is named, so it isn't lost under its temporary name.
        for (bak, target) in &backups {
            if std::fs::rename(bak, target).is_err() {
                kept.push(format!("{} is kept as {}", target.display(), bak.display()));
            }
        }
        unstage(staged);
        // The old parts put back, durably too.
        sync_folder(path);
        let e = DataError::from(e);
        if kept.is_empty() {
            // With no old file, there was nothing to put back.
            let outcome = if backups.is_empty() { "nothing was written" } else { "the old file was put back, nothing changed" };
            // Its kind kept, for a caller that tells failures apart by it.
            return Err(match e {
                DataError::Io(e) => DataError::Io(std::io::Error::new(e.kind(), format!("{}: {e}; {outcome}", path.display()))),
                e => e,
            });
        }
        return Err(DataError::Format(format!("{}: {e}; undoing the write failed: {}", path.display(), kept.join(", "))));
    }
    // A copy that can't be removed is returned, to be said: it holds an old part beside the file.
    let left: Vec<std::path::PathBuf> = backups.into_iter().filter(|(bak, _)| remove_backup(bak).is_err()).map(|(bak, _)| bak).collect();
    // A spatial index left from an older file of the same name would no longer match. One still
    // there after its removal failed is returned, to be said; a folder at the name is no index or
    // `.prj` and is left as it is (a link, dangling too, is removed).
    let stale_left: Vec<std::path::PathBuf> = stale
        .iter()
        .filter(|p| removable(p) && remove_stale(p).is_err() && p.symlink_metadata().is_ok() && !p.metadata().is_ok_and(|m| m.is_dir()))
        .cloned()
        .collect();
    // Every part is renamed within `path`'s folder.
    sync_folder(path);
    Ok((left, stale_left))
}

#[cfg(test)]
thread_local! {
    /// Makes [`remove_backup`] fail on this thread, for the tests of a copy that can't be removed
    /// (no permission does that alone: the folder must still take the renames).
    static KEEP_BACKUPS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether a stale file at `p` is one [`place_shapefile`] removes: a regular file, or a link to
/// anything but a folder (one to nothing too). A folder, a link to one, or a named pipe, socket
/// or device at the name is no index or `.prj` of the file's, and is left as it is.
fn removable(p: &Path) -> bool {
    match p.symlink_metadata() {
        Ok(m) if m.file_type().is_symlink() => p.metadata().map_or(true, |t| !t.is_dir()),
        Ok(m) => m.is_file(),
        Err(_) => false,
    }
}

#[cfg(test)]
thread_local! {
    /// Makes [`remove_stale`] fail on this thread, for the tests of a file that can't be removed.
    pub(crate) static KEEP_STALE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Removes a file the placed Shapefile makes stale ([`place_shapefile`]).
fn remove_stale(p: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    if KEEP_STALE.get() {
        return Err(std::io::Error::other("kept for the test"));
    }
    std::fs::remove_file(p)
}

/// Removes an old part's copy once the new parts have landed ([`place_shapefile`]).
fn remove_backup(bak: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    if KEEP_BACKUPS.get() {
        return Err(std::io::Error::other("kept for the test"));
    }
    std::fs::remove_file(bak)
}

/// What is said of the old parts of the Shapefile at `path` that [`place_shapefile`] couldn't
/// remove once the new ones landed; `None` when there are none.
pub(crate) fn kept_backups_note(path: &Path, kept: &[std::path::PathBuf]) -> Option<String> {
    (!kept.is_empty()).then(|| {
        let copies: Vec<String> = kept.iter().map(|k| k.display().to_string()).collect();
        format!(
            "{}: {} old part(s) couldn't be removed after the new ones landed; they are kept as {} and can be deleted",
            path.display(),
            kept.len(),
            copies.join(", ")
        )
    })
}

/// What is said of the spatial indexes (`.qix`, `.sbn`, `.sbx`) among the stale files of the
/// Shapefile at `path` that [`place_shapefile`] couldn't remove (`stale_left`): they describe the
/// old shapes, so another program reading them would search the wrong places. `None` when there
/// are none.
pub(crate) fn kept_indexes_note(path: &Path, stale_left: &[std::path::PathBuf]) -> Option<crate::loss::Note> {
    let kept: Vec<String> = stale_left
        .iter()
        .filter(|p| p.extension().is_some_and(|e| crate::sidecar::SHAPEFILE_INDEXES.iter().any(|i| e.eq_ignore_ascii_case(i))))
        .map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
        .collect();
    let (what, match_) = match kept.len() {
        0 => return None,
        1 => ("1 old spatial index".to_string(), "no longer matches"),
        n => (format!("{n} old spatial indexes"), "no longer match"),
    };
    Some(crate::loss::Note::loss(
        crate::loss::LossCode::ChangedStaleSidecar,
        format!(
            "{}: {what} could not be removed and {match_} the file written ({}); remove {} by hand",
            path.display(),
            kept.join(", "),
            if kept.len() == 1 { "it" } else { "them" }
        ),
    ))
}

/// Makes a rename into `path`'s folder survive a power cut: on Linux and macOS a synced file can
/// still come back under its old name until the folder itself is synced. Best effort, after the
/// rename: the file is written either way, so a folder that can't be opened (writable but not
/// readable) or synced (some network and FUSE mounts refuse it) leaves the rename to land when
/// the system writes it, as every rename did before, and the write still succeeds. Windows can't
/// open a folder this way without unsafe code, so there NTFS's own journal decides when it lands;
/// the browser has no folders to sync.
pub(crate) fn sync_folder(path: &Path) {
    #[cfg(unix)]
    {
        let folder = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let _ = std::fs::File::open(folder).and_then(|f| f.sync_all());
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// A new temporary name beside `path`, unique per call, so concurrent writes to the same target
/// never share one.
pub(crate) fn temp_beside(path: &Path) -> std::io::Result<std::path::PathBuf> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let Some(name) = path.file_name() else {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{} is not a file path", path.display())));
    };
    let mut tmp_name = std::ffi::OsString::from(".");
    tmp_name.push(name);
    tmp_name.push(format!(".{}.{}.tmp", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed)));
    Ok(path.with_file_name(tmp_name))
}

/// Writes and syncs a new file (`create_new`, so an existing file or symlink is never followed);
/// removes it on failure.
#[cfg(test)]
fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_new_with(path, |_, w| w.write_all(bytes))
}

/// [`write_new`], the new file taking the mode of the file at `like` (on Unix, when there is one)
/// before any content is written: a private part (`0600`) stays private once the new file
/// replaces it, and its content is never readable by others meanwhile. A mode that can't be set
/// is an error, rather than a part made readable.
#[cfg(any(not(target_arch = "wasm32"), test))]
fn write_new_like(path: &Path, like: &Path, bytes: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    let mode = match std::fs::symlink_metadata(like) {
        Ok(old) if !old.file_type().is_symlink() => Some(old.permissions()),
        Ok(_) => None,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    #[cfg(not(unix))]
    let _ = like;
    write_new_with(path, |file, w| {
        // Through the handle opened, not the path, which could name another file by now.
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::PermissionsExt;
            if file.metadata()?.permissions().mode() != mode.mode() {
                file.set_permissions(mode)?;
            }
        }
        #[cfg(not(unix))]
        let _ = file;
        w.write_all(bytes)
    })
}

/// [`write_new`] with the content written by `write`, through a buffer, as it goes; `write` is
/// also given the file opened, before anything is written to it.
#[cfg(any(not(target_arch = "wasm32"), test))]
fn write_new_with(path: &Path, write: impl FnOnce(&std::fs::File, &mut dyn std::io::Write) -> std::io::Result<()>) -> std::io::Result<()> {
    use std::io::Write;
    let f = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    let res = (|| {
        let mut w = std::io::BufWriter::new(&f);
        write(&f, &mut w)?;
        w.flush()?;
        drop(w);
        f.sync_all()
    })();
    // Close before removing a failed write, including on Windows.
    drop(f);
    if res.is_err() {
        let _ = std::fs::remove_file(path);
    }
    res
}

/// Writes through a temporary file that is synced and renamed into place, so an interrupted
/// write never truncates an existing file. The temporary file is removed on failure. A symbolic
/// link is written through, and an existing file keeps its permissions. For app-managed files
/// whose destination link must be replaced instead, use [`replace_atomic`]. On Unix, failure to
/// inspect or preserve an existing file's permissions is an error and leaves that file unchanged.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    write_atomic_with(path, |w| w.write_all(bytes))
}

/// [`write_atomic`] with the content written by `write` as it goes, so a long text or a layer
/// written a chunk at a time needn't be held whole first. A failure in `write` leaves an existing
/// file as it was. Returns what `write` returns.
pub fn write_atomic_with<T, E: From<std::io::Error>>(
    path: &Path,
    write: impl FnOnce(&mut std::io::BufWriter<std::fs::File>) -> std::result::Result<T, E>,
) -> std::result::Result<T, E> {
    // A destination a run's admission let through is checked again as it is written (#4005).
    crate::open_guard::check(path)?;
    let path = link_target(path)?;
    atomic_write_at(path, write)
}

/// [`write_atomic_with`], opening the temporary file owner-only (`0600`) on Unix even for a new
/// destination, without calling `chmod`. A new destination keeps that owner-only mode when
/// installed (a replaced file keeps its existing mode); on Windows it inherits the folder's access
/// rules.
pub fn write_atomic_private_with<T, E: From<std::io::Error>>(
    path: &Path,
    write: impl FnOnce(&mut std::io::BufWriter<std::fs::File>) -> std::result::Result<T, E>,
) -> std::result::Result<T, E> {
    crate::open_guard::check(path)?;
    let path = link_target(path)?;
    atomic_write_at_with(path, StagePrivacy::Always, write)
}

/// Opens an app-managed file used only to lock on, read and write, creating it empty when
/// `create` is set: never through a symbolic link (on Unix the open itself refuses one, so none
/// can be swapped in between a check and the open) and only a regular file; elsewhere a link or
/// other non-regular file is refused before and after the open. A file this call creates gets
/// `mode` on Unix, set through the open handle so the umask doesn't narrow it (`0o600` for one
/// user's own, `0o666` for a lock accounts share); an existing one keeps its own. With `create`,
/// one another process removes between this call finding it and opening it is created again,
/// with `mode`, up to eight tries in all.
pub fn open_lock_file(path: &Path, create: bool, mode: u32) -> std::io::Result<std::fs::File> {
    open_lock_file_with(path, create, mode, &mut || {})
}

/// How many times in all [`open_lock_file`] tries to open the file when another process keeps
/// removing it between this call finding it there and opening it.
const LOCK_FILE_TRIES: usize = 8;

/// [`open_lock_file`], with `between` run after an existing file is found and before it is
/// opened (a test removes it there, as another process may).
fn open_lock_file_with(path: &Path, create: bool, mode: u32, between: &mut dyn FnMut()) -> std::io::Result<std::fs::File> {
    let refused = || std::io::Error::other(format!("{} isn't a regular file", path.display()));
    #[cfg(not(all(unix, not(target_arch = "wasm32"))))]
    let _ = mode;
    let open = |create_new: bool| {
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create_new(create_new);
        #[cfg(all(unix, not(target_arch = "wasm32")))]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32);
        }
        options.open(path).map_err(|e| if e.raw_os_error() == Some(rustix_eloop()) { refused() } else { e })
    };
    #[cfg(not(all(unix, not(target_arch = "wasm32"))))]
    if std::fs::symlink_metadata(path).is_ok_and(|m| !m.file_type().is_file()) {
        return Err(refused());
    }
    // Created here, else the one there: one removed in between (another process releasing or
    // sweeping it) is created again, a bounded number of times.
    let mut tries = 0;
    let (file, created) = loop {
        match create.then(|| open(true)) {
            Some(Ok(file)) => break (file, true),
            Some(Err(e)) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
        between();
        match open(false) {
            Ok(file) => break (file, false),
            Err(e) if create && e.kind() == std::io::ErrorKind::NotFound && tries + 1 < LOCK_FILE_TRIES => tries += 1,
            Err(e) => return Err(e),
        }
    };
    if !file.metadata()?.is_file() || std::fs::symlink_metadata(path).is_ok_and(|m| !m.file_type().is_file()) {
        return Err(refused());
    }
    #[cfg(all(unix, not(target_arch = "wasm32")))]
    if created {
        use std::os::unix::fs::PermissionsExt;
        if file.metadata()?.permissions().mode() & 0o777 != mode {
            file.set_permissions(std::fs::Permissions::from_mode(mode))?;
        }
    }
    #[cfg(not(all(unix, not(target_arch = "wasm32"))))]
    let _ = created;
    Ok(file)
}

/// The error a no-follow open gives for a symbolic link.
fn rustix_eloop() -> i32 {
    #[cfg(all(unix, not(target_arch = "wasm32")))]
    {
        rustix::io::Errno::LOOP.raw_os_error()
    }
    #[cfg(not(all(unix, not(target_arch = "wasm32"))))]
    {
        -1
    }
}

/// Atomically replaces an app-managed file, replacing a final symbolic link rather than
/// writing through it. Parent directories must be trusted, as for [`write_atomic`]. Existing
/// regular files keep their permissions; a replaced link uses a new file's permissions.
pub fn replace_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    replace_atomic_with(path, |out| out.write_all(bytes))
}

/// [`replace_atomic`] with the content written through a buffer, without concatenating it first.
pub fn replace_atomic_with<T, E: From<std::io::Error>>(
    path: &Path,
    write: impl FnOnce(&mut std::io::BufWriter<std::fs::File>) -> std::result::Result<T, E>,
) -> std::result::Result<T, E> {
    atomic_write_at(path.to_path_buf(), write)
}

/// Writes and syncs bytes beside the destination, preserving the destination until
/// [`StagedWrite::commit`] installs them. Dropping the result discards the staged file.
pub fn stage_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<StagedWrite> {
    use std::io::Write;
    crate::open_guard::check(path)?;
    stage_at(link_target(path)?, 8 << 10, |w| w.write_all(bytes)).map(|(staged, ())| staged)
}

/// [`stage_atomic`] for a write that streams: `write` fills the file beside the destination (a
/// symbolic link's target), which [`StagedWrite::commit`] installs; dropping the result discards it.
pub fn stage_streamed<T, E: From<std::io::Error>>(
    path: &Path,
    write: impl FnOnce(&mut std::io::BufWriter<std::fs::File>) -> std::result::Result<T, E>,
) -> std::result::Result<(StagedWrite, T), E> {
    crate::open_guard::check(path)?;
    // A streamed write (a raster's tiles) goes through a buffer of a megabyte.
    stage_at(link_target(path)?, 1 << 20, write)
}

/// [`stage_streamed`] to a destination nothing holds yet: it is reserved first, an empty file
/// made in its place only if nothing is there (an `AlreadyExists` error otherwise, before
/// anything is written), so two writes never pick the same file. [`StagedWrite::commit`] puts
/// the file there; dropping the result, or an error, removes the reservation, and `folder` (one
/// the caller just made for it) when nothing else is in it.
pub fn stage_streamed_new<T, E: From<std::io::Error>>(
    path: &Path,
    folder: Option<&Path>,
    write: impl FnOnce(&mut std::io::BufWriter<std::fs::File>) -> std::result::Result<T, E>,
) -> std::result::Result<(StagedWrite, T), E> {
    crate::open_guard::check(path)?;
    std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    let mut held = Reserved { path: Some(path.to_path_buf()), folder: folder.map(Path::to_path_buf) };
    let (mut staged, value) = stage_at(path.to_path_buf(), 1 << 20, write)?;
    (staged.reserved, staged.folder) = (held.path.take(), held.folder.take());
    Ok((staged, value))
}

/// A destination reserved for a write ([`stage_streamed_new`]), and a folder made for it, removed
/// while the write isn't installed: the reservation while it is still empty, the folder while
/// nothing else is in it.
struct Reserved {
    path: Option<std::path::PathBuf>,
    folder: Option<std::path::PathBuf>,
}

impl Drop for Reserved {
    fn drop(&mut self) {
        unreserve(self.path.take(), self.folder.take());
    }
}

/// Removes a reserved destination still empty, then `folder` if nothing else is in it.
fn unreserve(path: Option<std::path::PathBuf>, folder: Option<std::path::PathBuf>) {
    if let Some(p) = path
        && std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_file() && m.len() == 0)
    {
        let _ = std::fs::remove_file(p);
    }
    if let Some(f) = folder {
        let _ = std::fs::remove_dir(f);
    }
}

/// When [`open_staged_with`] opens a temporary file with owner-only (`0600`) mode on Unix.
#[derive(Clone, Copy)]
enum StagePrivacy {
    /// Use the process umask at open time.
    Default,
    /// Owner-only (`0600`) while replacing an existing file; [`StagedWrite::commit`] restores its mode.
    ReplaceOnly,
    /// Owner-only (`0600`) at open time for new files as well as replacements, with no `chmod` on new files.
    Always,
    /// Owner-only (`0600`) at open time while written, for new files as well as replacements. A
    /// new file is installed with the mode a plain new file gets in that folder (`0666` less the
    /// umask, or the mount's fixed mode); a replacement keeps the destination's mode.
    #[cfg(not(target_arch = "wasm32"))]
    WhileWritten,
}

/// [`write_atomic_with`] for a write that takes a while: on Unix filesystems that enforce mode
/// bits, the temporary file is opened owner-only (`0600`) while it is written, whether it replaces
/// a file or not, and is installed with the mode [`write_atomic_with`] would give it (the replaced
/// file's, or for a new one `0666` less the umask). On mounts that ignore mode bits and on Windows
/// it inherits its folder's access rules, as there.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn write_atomic_private_while_written_with<T, E: From<std::io::Error>>(
    path: &Path,
    write: impl FnOnce(&mut std::io::BufWriter<std::fs::File>) -> std::result::Result<T, E>,
) -> std::result::Result<T, E> {
    crate::open_guard::check(path)?;
    let path = link_target(path)?;
    atomic_write_at_with(path, StagePrivacy::WhileWritten, write)
}

/// Stages and installs a write, retaining the old file on error or cancellation.
fn atomic_write_at<T, E: From<std::io::Error>>(
    path: std::path::PathBuf,
    write: impl FnOnce(&mut std::io::BufWriter<std::fs::File>) -> std::result::Result<T, E>,
) -> std::result::Result<T, E> {
    // Owner-only while written: [`StagedWrite::commit`] gives it the destination's mode.
    atomic_write_at_with(path, StagePrivacy::ReplaceOnly, write)
}

fn atomic_write_at_with<T, E: From<std::io::Error>>(
    path: std::path::PathBuf,
    privacy: StagePrivacy,
    write: impl FnOnce(&mut std::io::BufWriter<std::fs::File>) -> std::result::Result<T, E>,
) -> std::result::Result<T, E> {
    let (staged, mut out) = open_staged_mode(path, 8 << 10, privacy)?;
    let value = write(&mut out)?;
    let file = sync_staged_file(out)?;
    staged.commit_with_file(file)?;
    Ok(value)
}

/// Syncs the temporary file on the writing thread, so installation only needs a rename
/// and a directory sync.
fn stage_at<T, E: From<std::io::Error>>(
    path: std::path::PathBuf,
    buffer: usize,
    write: impl FnOnce(&mut std::io::BufWriter<std::fs::File>) -> std::result::Result<T, E>,
) -> std::result::Result<(StagedWrite, T), E> {
    let (staged, mut out) = open_staged(path, buffer)?;
    let value = write(&mut out)?;
    sync_staged(out)?;
    Ok((staged, value))
}

fn open_staged(path: std::path::PathBuf, buffer: usize) -> std::io::Result<(StagedWrite, std::io::BufWriter<std::fs::File>)> {
    open_staged_mode(path, buffer, StagePrivacy::Default)
}

/// [`open_staged`]; `private` (for a write installed only by [`StagedWrite::commit`] or after
/// [`StagedWrite::take_destination_mode`], which give it the destination's mode) makes a file
/// replacing another owner-only (0600) while it is written, as a long write leaves time for the
/// destination's mode to be narrowed meanwhile.
#[cfg(not(target_arch = "wasm32"))]
fn open_staged_with(
    path: std::path::PathBuf,
    buffer: usize,
    private: bool,
) -> std::io::Result<(StagedWrite, std::io::BufWriter<std::fs::File>)> {
    open_staged_mode(path, buffer, if private { StagePrivacy::ReplaceOnly } else { StagePrivacy::Default })
}

fn open_staged_mode(
    path: std::path::PathBuf,
    buffer: usize,
    privacy: StagePrivacy,
) -> std::io::Result<(StagedWrite, std::io::BufWriter<std::fs::File>)> {
    #[cfg(unix)]
    let destination_permissions = destination_permissions(&path)?;
    let tmp = temp_beside(&path)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(not(unix))]
    let _ = privacy;
    #[cfg(unix)]
    let private = match privacy {
        StagePrivacy::Default => false,
        StagePrivacy::ReplaceOnly => destination_permissions.is_some(),
        #[cfg(not(target_arch = "wasm32"))]
        StagePrivacy::WhileWritten => true,
        StagePrivacy::Always => true,
    };
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    // Opened before the guard, so a name already taken is never removed.
    let file = options.open(&tmp)?;
    #[cfg_attr(not(unix), expect(unused_mut, reason = "only Unix sets a mode on the staged file"))]
    let mut staged = StagedWrite {
        path,
        tmp: Some(tmp),
        reserved: None,
        folder: None,
        #[cfg(unix)]
        destination_permissions,
        #[cfg(unix)]
        new_mode: None,
    };
    // A new file written owner-only (`StagePrivacy::WhileWritten`) is installed with the mode a
    // plain new file gets in this folder (0666 less the umask, or the mount's fixed mode). Measure
    // that with an empty probe file beside the destination so the staged file itself is opened
    // owner-only from the start and never holds data under a wider mode.
    #[cfg(all(unix, not(target_arch = "wasm32")))]
    if matches!(privacy, StagePrivacy::WhileWritten) && staged.destination_permissions.is_none() {
        staged.new_mode = Some(default_new_file_mode(&staged.path)?);
    }
    // The new file takes the old one's mode before any content is written, so a private file
    // (0600) never becomes readable by others. On Windows a new file inherits its folder's access
    // rules, and copying a read-only flag would only make the rename fail.
    #[cfg(unix)]
    if !private
        && let Some(permissions) = &staged.destination_permissions
        && file.metadata()?.permissions() != *permissions
    {
        // Mounts that cannot chmod need no syscall when the mode already matches.
        // If preserving a different mode fails, refuse the save instead of widening it.
        file.set_permissions(permissions.clone())?;
    }
    Ok((staged, std::io::BufWriter::with_capacity(buffer, file)))
}

/// The mode a plain new file gets beside `path` (`0666` less the umask, or the mount's fixed mode),
/// measured with an empty probe file that is removed before returning.
#[cfg(all(unix, not(target_arch = "wasm32")))]
fn default_new_file_mode(path: &Path) -> std::io::Result<std::fs::Permissions> {
    let probe = temp_beside(path)?;
    let file = std::fs::OpenOptions::new().write(true).create_new(true).open(&probe)?;
    struct ProbeGuard(std::path::PathBuf);
    impl Drop for ProbeGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _guard = ProbeGuard(probe);
    let permissions = file.metadata()?.permissions();
    drop(file);
    Ok(permissions)
}

#[cfg(unix)]
fn destination_permissions(path: &Path) -> std::io::Result<Option<std::fs::Permissions>> {
    match path.symlink_metadata() {
        Ok(old) if !old.file_type().is_symlink() => Ok(Some(old.permissions())),
        Ok(_) => Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn sync_staged_file(mut out: std::io::BufWriter<std::fs::File>) -> std::io::Result<std::fs::File> {
    use std::io::Write;
    out.flush()?;
    let file = out.into_inner().map_err(std::io::IntoInnerError::into_error)?;
    file.sync_all()?;
    Ok(file)
}

fn sync_staged(out: std::io::BufWriter<std::fs::File>) -> std::io::Result<()> {
    sync_staged_file(out)?;
    Ok(())
}

/// An atomic write awaiting installation. An error or drop removes its temporary file, and what
/// [`stage_streamed_new`] reserved for it.
pub struct StagedWrite {
    path: std::path::PathBuf,
    tmp: Option<std::path::PathBuf>,
    /// Mode copied to the temporary file before writing.
    #[cfg(unix)]
    destination_permissions: Option<std::fs::Permissions>,
    /// For a new destination written owner-only ([`StagePrivacy::WhileWritten`]), the mode it is
    /// installed with.
    #[cfg(unix)]
    new_mode: Option<std::fs::Permissions>,
    /// The destination reserved, and the folder made for it ([`stage_streamed_new`]).
    reserved: Option<std::path::PathBuf>,
    folder: Option<std::path::PathBuf>,
}

impl StagedWrite {
    /// The destination resolved at staging time, after following any symbolic links.
    pub fn destination(&self) -> &Path {
        &self.path
    }

    /// Refuses a Shapefile's part whose destination was given another mode since it was staged.
    #[cfg(unix)]
    fn check_destination_mode(&self) -> Result<()> {
        if destination_permissions(&self.path)? != self.destination_permissions {
            return Err(DataError::Format(format!(
                "{}: permissions changed during Shapefile export. Try the export again",
                self.path.display()
            )));
        }
        Ok(())
    }

    /// Gives `file`, this part written owner-only ([`open_staged_with`]), the mode of the one it
    /// replaces, unless that changed meanwhile. By its handle: in a folder others can write to, its
    /// name could lead to another file by now. Mounts that can't chmod need no call when it
    /// already has the mode.
    #[cfg(not(target_arch = "wasm32"))]
    fn take_destination_mode(&self, file: &std::fs::File) -> Result<()> {
        #[cfg(unix)]
        {
            self.check_destination_mode()?;
            if let Some(mode) = &self.destination_permissions
                && file.metadata()?.permissions() != *mode
            {
                file.set_permissions(mode.clone())?;
            }
        }
        #[cfg(not(unix))]
        let _ = file;
        Ok(())
    }

    /// The synced output after its writer closed. On Windows this is when its last-write
    /// time is available. The destination has not been replaced yet.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open_output(&self) -> std::io::Result<std::fs::File> {
        std::fs::File::open(self.tmp.as_ref().ok_or(std::io::ErrorKind::NotFound)?)
    }

    /// Installs the staged file, checking Cancel just before the rename. The previous file
    /// remains in place if installation fails.
    pub fn commit(self) -> std::io::Result<()> {
        self.commit_inner(None)
    }

    /// [`Self::commit`] while still holding the staged file's handle, so on Unix any permission
    /// change applies to the file that was written rather than its pathname.
    fn commit_with_file(self, file: std::fs::File) -> std::io::Result<()> {
        self.commit_inner(Some(file))
    }

    fn commit_inner(mut self, file: Option<std::fs::File>) -> std::io::Result<()> {
        if crate::progress::check().is_err() {
            return Err(std::io::Error::other(DataError::Cancelled));
        }
        if let Some(tmp) = &self.tmp {
            // A file written as it goes takes a while: a mode the destination was given meanwhile
            // is the one installed, not the one copied at staging. Mounts that can't chmod need no
            // call when the staged file already has it.
            #[cfg(unix)]
            if let Some(mode) =
                destination_permissions(&self.path)?.or_else(|| self.destination_permissions.clone()).or_else(|| self.new_mode.clone())
            {
                if let Some(file) = file.as_ref() {
                    if file.metadata()?.permissions() != mode {
                        file.set_permissions(mode)?;
                    }
                } else if std::fs::metadata(tmp)?.permissions() != mode {
                    std::fs::set_permissions(tmp, mode)?;
                }
            }
            // Close the handle before renaming (Windows cannot rename an open file).
            drop(file);
            rename_file(tmp, &self.path)?;
            self.tmp = None;
            (self.reserved, self.folder) = (None, None);
            sync_folder(&self.path);
        }
        Ok(())
    }
}

/// Installs a staged regular file at `to`. On Windows, renaming a file over an existing directory
/// fails with `ERROR_ACCESS_DENIED` (`PermissionDenied`); reclassify that case as
/// [`std::io::ErrorKind::IsADirectory`] so callers do not report it as a permission refusal.
pub(crate) fn rename_file(from: &Path, to: &Path) -> std::io::Result<()> {
    let result = std::fs::rename(from, to);
    #[cfg(windows)]
    let result = result.map_err(|error| classify_windows_directory_replace_error(error, to));
    result
}

#[cfg(any(windows, test))]
fn classify_windows_directory_replace_error(error: std::io::Error, path: &Path) -> std::io::Error {
    if error.kind() == std::io::ErrorKind::PermissionDenied && std::fs::metadata(path).is_ok_and(|meta| meta.is_dir()) {
        return std::io::Error::new(std::io::ErrorKind::IsADirectory, format!("destination is a directory ({error})"));
    }
    error
}

impl Drop for StagedWrite {
    fn drop(&mut self) {
        if let Some(tmp) = &self.tmp {
            let _ = std::fs::remove_file(tmp);
        }
        unreserve(self.reserved.take(), self.folder.take());
    }
}

/// The file a write to `path` replaces: `path` itself, or, when it is a symbolic link, the file
/// its chain of links ends at (which need not exist yet). A link's relative target counts from
/// the link's folder. More than [`MAX_LINKS`] links in a row, as in a loop, is an error.
pub fn link_target(path: &Path) -> std::io::Result<std::path::PathBuf> {
    let mut at = path.to_path_buf();
    for _ in 0..=MAX_LINKS {
        match std::fs::symlink_metadata(&at) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let next = std::fs::read_link(&at)?;
                // `join` keeps an absolute target as it is.
                at = at.parent().map_or_else(|| next.clone(), |folder| folder.join(&next));
            }
            Ok(_) => return Ok(at),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(at),
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        format!("{} leads through more than {MAX_LINKS} symbolic links", path.display()),
    ))
}

/// How many symbolic links in a row [`link_target`] follows, as many as Linux does.
const MAX_LINKS: usize = 40;

// ---------------------------------------------------------------------------------------------
// GeoJSON (RFC 7946)

fn coord(v: &Json) -> Option<Coord> {
    let a = v.as_array()?;
    let c = Coord::new(a.first()?.as_f64()?, a.get(1)?.as_f64()?);
    c.is_finite().then_some(c)
}

fn coords(v: &Json) -> Option<Vec<Coord>> {
    v.as_array()?.iter().map(coord).collect()
}

fn rings(v: &Json) -> Option<Vec<Vec<Coord>>> {
    v.as_array()?.iter().map(coords).collect()
}

/// Parses a GeoJSON geometry object. Collections must contain exactly one member, since
/// `Geometry` cannot represent a collection. Unwraps nested single-member collections without
/// recursion; rejects empty or multi-member collections rather than retaining partial geometry.
pub fn geometry_from_geojson(mut g: &Json) -> Option<Geometry> {
    while g.get("type")?.as_str()? == "GeometryCollection" {
        let [only] = g.get("geometries")?.as_array()?.as_slice() else {
            return None;
        };
        g = only;
    }
    let c = g.get("coordinates");
    match g.get("type")?.as_str()? {
        "Point" => coord(c?).map(Geometry::Point),
        "MultiPoint" => coords(c?).map(Geometry::MultiPoint),
        "LineString" => coords(c?).map(|l| Geometry::Line(vec![l])),
        "MultiLineString" => rings(c?).map(Geometry::Line),
        "Polygon" => rings(c?).map(|r| Geometry::Polygon(vec![r])),
        "MultiPolygon" => c?.as_array()?.iter().map(rings).collect::<Option<Vec<_>>>().map(Geometry::Polygon),
        _ => None,
    }
}

/// A geometry as a GeoJSON geometry object.
pub fn geometry_to_geojson(g: &Geometry) -> Json {
    geometry_to_geojson_with(g, None)
}

/// [`geometry_to_geojson`] of a row's geometry with its heights, each the third number of its
/// vertex's position (RFC 7946 §3.1.1): a vertex without one is written in x and y. GeoJSON has no
/// place for measures ([`crate::ZmHeld::Heights`]).
pub fn geometry_to_geojson_with(g: &Geometry, zm: Option<&crate::Zm>) -> Json {
    // Making a value can't fail: every key is text.
    serde_json::to_value(GeoJsonGeometry(g, zm.and_then(crate::Zm::z))).unwrap_or_default()
}

/// A geometry as its GeoJSON object serializes, a coordinate at a time: written to a file, no
/// copy of it is made. Its members are in sorted order, as a [`Json`] object holds them. With it,
/// the height of each vertex in vertex order, when it has heights.
struct GeoJsonGeometry<'a>(&'a Geometry, Option<&'a [f64]>);

impl Serialize for GeoJsonGeometry<'_> {
    /// A line or polygon of one part is the single kind, any other number the `Multi` one.
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        let mut object = s.serialize_map(Some(2))?;
        let z = self.1;
        let kind = match self.0 {
            Geometry::Point(p) => {
                object.serialize_entry("coordinates", &Position(p, z.and_then(|z| z.first()).copied()))?;
                "Point"
            }
            Geometry::MultiPoint(v) => {
                object.serialize_entry("coordinates", &Positions(v, z))?;
                "MultiPoint"
            }
            Geometry::Line(parts) if let [only] = parts.as_slice() => {
                object.serialize_entry("coordinates", &Positions(only, z))?;
                "LineString"
            }
            Geometry::Line(parts) => {
                object.serialize_entry("coordinates", &Rings(parts, z))?;
                "MultiLineString"
            }
            Geometry::Polygon(polys) if let [only] = polys.as_slice() => {
                object.serialize_entry("coordinates", &Rings(only, z))?;
                "Polygon"
            }
            Geometry::Polygon(polys) => {
                object.serialize_entry("coordinates", &Polygons(polys, z))?;
                "MultiPolygon"
            }
        };
        object.serialize_entry("type", kind)?;
        object.end()
    }
}

/// A vertex's position: `[x, y]`, or `[x, y, z]` with a height that is a number.
struct Position<'a>(&'a Coord, Option<f64>);

impl Serialize for Position<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        match self.1.filter(|z| z.is_finite()) {
            Some(z) => [self.0.x, self.0.y, z].serialize(s),
            None => [self.0.x, self.0.y].serialize(s),
        }
    }
}

/// The heights of the next `n` vertices, taken off the front of `z`.
fn next_heights<'a>(z: &mut Option<&'a [f64]>, n: usize) -> Option<&'a [f64]> {
    let (these, rest) = (*z)?.split_at_checked(n)?;
    *z = Some(rest);
    Some(these)
}

/// A line's or ring's positions, with their heights.
struct Positions<'a>(&'a [Coord], Option<&'a [f64]>);

impl Serialize for Positions<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_seq(self.0.iter().enumerate().map(|(i, c)| Position(c, self.1.and_then(|z| z.get(i)).copied())))
    }
}

/// The lines of a MultiLineString, or the rings of a polygon, with the heights of them all.
struct Rings<'a>(&'a [Vec<Coord>], Option<&'a [f64]>);

impl Serialize for Rings<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        let mut z = self.1;
        s.collect_seq(self.0.iter().map(|r| Positions(r, next_heights(&mut z, r.len()))))
    }
}

/// The polygons of a MultiPolygon, with the heights of them all.
struct Polygons<'a>(&'a [Vec<Vec<Coord>>], Option<&'a [f64]>);

impl Serialize for Polygons<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        let mut z = self.1;
        s.collect_seq(self.0.iter().map(|p| Rings(p, next_heights(&mut z, p.iter().map(Vec::len).sum()))))
    }
}

/// Reads a GeoJSON FeatureCollection, Feature or bare geometry.
///
/// A FeatureCollection is read a feature at a time: each one is parsed, turned into a feature and
/// dropped before the next, so the whole document is never held as JSON values.
pub fn read_geojson(text: &str, name: &str) -> Result<(Dataset, ReadReport)> {
    read_geojson_budget(text, name, None)
}

/// Conservative per-field schema allowance when planning clipboard preparation, beyond cells.
pub const PASTE_SCHEMA_BYTES_PER_FIELD: usize = 1024;

/// Bounds dense attribute expansion before materializing clipboard rows.
pub fn read_geojson_with_limit(text: &str, name: &str, bytes: usize) -> Result<(Dataset, ReadReport)> {
    read_geojson_budget(text, name, Some(bytes))
}

#[derive(Clone, Copy, Default)]
struct GeoJsonBudget {
    paste: Option<usize>,
    max_limit: Option<usize>,
    /// The whole-read budget of a file read a feature at a time ([`geojson_file`]): what is planned,
    /// whatever the size a file read as text may be.
    file: Option<usize>,
}

impl GeoJsonBudget {
    fn planned(self) -> u64 {
        if let Some(file) = self.file {
            return file as u64;
        }
        let planned = max_bytes().saturating_mul(MEMORY_PER_BYTE);
        self.max_limit.map_or(planned, |limit| planned.min(limit as u64))
    }

    fn limit(self) -> usize {
        usize::try_from(self.planned()).unwrap_or(usize::MAX).min(self.paste.unwrap_or(usize::MAX))
    }
}

fn read_geojson_budget(text: &str, name: &str, budget: Option<usize>) -> Result<(Dataset, ReadReport)> {
    read_geojson_impl(text, name, GeoJsonBudget { paste: budget, max_limit: None, file: None }, false).map(|(ds, report, _)| (ds, report))
}

/// Whole imports can give a collection's geometry types separate layers. Retry only when the
/// ordinary read skipped a GeometryCollection, and retain its loss report when the split exceeds
/// the budget.
pub(crate) fn read_geojson_for_import(text: &str, name: &str) -> Result<(Dataset, ReadReport)> {
    let (ds, report, skipped_collection) = read_geojson_impl(text, name, GeoJsonBudget::default(), false)?;
    if !skipped_collection {
        return Ok((ds, report));
    }
    drop((ds, report));
    match read_geojson_collections(text, name) {
        Err(DataError::Cancelled) => Err(DataError::Cancelled),
        Err(_) => read_geojson(text, name),
        read => read,
    }
}

/// Reads GeoJSON with multi-member collections preserved and split by geometry type,
/// without falling back to the single-dataset reader on budget refusal.
pub(crate) fn read_geojson_collections(text: &str, name: &str) -> Result<(Dataset, ReadReport)> {
    read_geojson_impl(text, name, GeoJsonBudget::default(), true).map(|(ds, report, _)| (ds, report))
}

/// [`read_geojson_collections`], further bounded by `limit` bytes of working and decoded memory
/// (such as a source whole-read budget).
pub(crate) fn read_geojson_collections_within(text: &str, name: &str, limit: usize) -> Result<(Dataset, ReadReport)> {
    read_geojson_impl(text, name, GeoJsonBudget { paste: None, max_limit: Some(limit), file: None }, true)
        .map(|(ds, report, _)| (ds, report))
}

fn read_geojson_impl(text: &str, name: &str, budget: GeoJsonBudget, collections: bool) -> Result<(Dataset, ReadReport, bool)> {
    let limit = budget.limit();
    let summary = CollectionSummary { collections, ..Default::default() };
    let mut scan =
        CollectionScan { start: text.as_ptr() as usize, limit, summary, paste_budget: budget.paste, ..CollectionScan::default() };
    match stream_features(text, &mut scan) {
        Ok((rest, members)) => match rest.get("type").and_then(Json::as_str) {
            Some("FeatureCollection") => finish_collection(name, &rest, members, scan, budget, |ranges, _room| {
                ranges.into_iter().map(|(start, end)| {
                    text.get(start..end)
                        .map(|value| (GeoJsonRow::Raw(value), 0))
                        .ok_or_else(|| DataError::Format("GeoJSON: a feature could not be read a second time".into()))
                })
            }),
            Some(_) => {
                drop(scan);
                read_geojson_value_budget(Json::Object(rest), name, budget, Some(text), collections)
            }
            None => Err(DataError::Format("GeoJSON: missing \"type\"".into())),
        },
        Err(GeoJsonStreamError::Read(error)) => Err(error),
        // A whole-value retry would collapse repeated members before we could count them.
        Err(GeoJsonStreamError::Syntax(error)) => Err(DataError::Format(format!("GeoJSON: {error}"))),
    }
}

/// The end of a FeatureCollection's read once its features have all been seen (`scan`): the
/// columns built as they were read, or else a second pass over the features' places (`ranges`, as
/// `second_pass` gives them back) once the schema is known. Also whether a GeometryCollection was
/// skipped, for an import to read again with collections.
fn finish_collection<'a, I: Iterator<Item = Result<(GeoJsonRow<'a>, usize)>>>(
    name: &str,
    rest: &Map<String, Json>,
    members: FeatureMembers,
    mut scan: CollectionScan,
    budget: GeoJsonBudget,
    second_pass: impl FnOnce(Vec<(usize, usize)>, std::rc::Rc<std::cell::Cell<usize>>) -> I,
) -> Result<(Dataset, ReadReport, bool)> {
    if let Some(error) = scan.refused.take() {
        return Err(error);
    }
    scan.summary.members = members;
    // A virtual point cloud's list under another name is read as its tiles' outlines,
    // and said, whichever of its features names a tile.
    let names_point_clouds = scan.names_point_clouds;
    let said = |mut report: ReadReport| {
        if names_point_clouds {
            report.messages.push(crate::loss::Note::plain(crate::vpc::NAMES_POINT_CLOUDS));
        }
        report
    };
    // Only the returned root members remain live. The sink's running
    // total also included the deserializer's now-released key scratch.
    scan.direct.make_room(budget.limit(), geojson_object_bytes(rest).saturating_add(allocation_block(name.len())));
    if let DirectGeoJson::Building(columns) = &scan.direct
        && !columns.fits_schema(&scan.summary.schema)
    {
        scan.direct = DirectGeoJson::Off;
    }
    if let DirectGeoJson::Building(columns) = scan.direct {
        let mut report = geojson_report(scan.summary.skipped, &scan.summary.members);
        let skipped_collection = scan.summary.skipped_collection;
        drop(scan.summary);
        drop(scan.ranges);
        let mut ds =
            Dataset::new(copy_read_text(name).map_err(|_| geojson_workspace_error(budget.paste))?, GeometryType::None, columns.fields);
        ds.features = columns.builder.finish();
        let declared = declared_crs(rest, &mut report.messages)?;
        let (ds, report) = settle_geojson(ds, report, declared, columns.zm)?;
        return Ok((ds, said(report), skipped_collection));
    }
    let staging = crate::memory::allocation_block(scan.ranges.capacity().saturating_mul(size_of::<(usize, usize)>()));
    let skipped_collection = scan.summary.skipped_collection;
    // What the columns leave of the budget, set before each feature is read again.
    let room = std::rc::Rc::new(std::cell::Cell::new(budget.limit()));
    let rows = second_pass(scan.ranges, room.clone());
    let (ds, report) = finish_geojson(name, rest, scan.summary, budget, staging, 0, Some(&room), rows)?;
    Ok((ds, said(report), skipped_collection))
}

/// The longest `crs` name looked at; a longer one is reported, not parsed.
const CRS_NAME_MAX: usize = 256;

/// At most 80 characters of `s`, for a message.
fn clip(s: &str) -> String {
    let mut out: String = s.chars().take(80).collect();
    if out.len() < s.len() {
        out.push('…');
    }
    out
}

/// The coordinate system a FeatureCollection declares with the legacy (GeoJSON 2008) `crs` member,
/// `{"type": "name", "properties": {"name": "urn:ogc:def:crs:EPSG::28992"}}`, with the transformer
/// to longitude/latitude: `None` for longitude/latitude (no member, `null`, `EPSG:4326`, `CRS84`)
/// and for a declaration that isn't understood, which is said in `messages`: coordinates are then
/// read as longitude/latitude, but never without saying so.
///
/// Only named EPSG codes and CRS84 are honoured (not links, WKT or PROJ strings in the name, nor
/// codes RustGIS doesn't know). The coordinates are x/y (easting/northing, longitude/latitude)
/// whatever the axis order of the EPSG definition, as the legacy GeoJSON text says.
///
/// An IAU code (another body's system, as GDAL writes `urn:ogc:def:crs:IAU_2015::49900`) is read
/// as longitude/latitude with a notice when it is planetocentric. Any other IAU code is an error,
/// because its coordinates would land in the wrong place ([`planetary::declared`]).
pub(crate) fn declared_crs(
    root: &Map<String, Json>,
    messages: &mut crate::loss::Notes,
) -> Result<Option<(Crs, crate::raster::Transformer)>> {
    let Some(decl) = root.get("crs").filter(|v| !v.is_null()) else { return Ok(None) };
    if let Some(name) = decl.get("properties").and_then(|p| p.get("name")).and_then(Json::as_str).filter(|n| n.len() <= CRS_NAME_MAX)
        && let Some((authority, code)) = iau_name(name)
        && let Some(found) = planetary::declared(Some(&authority), Some(code), None)
    {
        return match found {
            planetary::Declared::LonLat { note, .. } => {
                messages.push(note.prefixed(&format!("GeoJSON crs \"{}\"", clip(name))));
                Ok(None)
            }
            planetary::Declared::Refused(e) => Err(DataError::Format(format!("GeoJSON crs \"{}\": {e}", clip(name)))),
        };
    }
    Ok(match legacy_crs(decl) {
        Ok(found) => found,
        Err(why) => {
            let shown = match decl.get("properties").and_then(|p| p.get("name")).and_then(Json::as_str) {
                Some(name) => format!("\"{}\"", clip(name)),
                None => match decl.get("type").and_then(Json::as_str) {
                    Some(kind) => format!("of type \"{}\"", clip(kind)),
                    None => "of an unknown shape".to_string(),
                },
            };
            messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::AssumedCrs,
                format!("GeoJSON crs {shown}: {why}; coordinates are read as longitude/latitude"),
            ));
            None
        }
    })
}

/// The authority and code of a `crs` name whose authority is the IAU's: `IAU_2015:49900`,
/// `urn:ogc:def:crs:IAU_2015::49900`, `urn:ogc:def:crs:IAU:2015:49900` or
/// `http(s)://www.opengis.net/def/crs/IAU/2015/49900` (any case, whitespace around).
fn iau_name(name: &str) -> Option<(String, i64)> {
    let up = name.trim().to_ascii_uppercase();
    let rest = ["URN:OGC:DEF:CRS:", "HTTP://WWW.OPENGIS.NET/DEF/CRS/", "HTTPS://WWW.OPENGIS.NET/DEF/CRS/"]
        .iter()
        .find_map(|p| up.strip_prefix(p))
        .unwrap_or(&up);
    let authority = rest.split([':', '/']).next().filter(|a| planetary::is_iau(a))?;
    let code = rest.rsplit([':', '/']).next()?;
    if code.is_empty() || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((authority.to_string(), code.parse().ok()?))
}

fn legacy_crs(decl: &Json) -> std::result::Result<Option<(Crs, crate::raster::Transformer)>, String> {
    if decl.get("type").and_then(Json::as_str) != Some("name") {
        return Err("only named coordinate systems are supported".into());
    }
    let name = decl.get("properties").and_then(|p| p.get("name")).and_then(Json::as_str).ok_or("it has no properties.name")?;
    // A local engineering drawing in metres (#1971), as RustGIS writes it for plugins.
    if name.trim().eq_ignore_ascii_case("ENGINEERING") {
        return Ok(Some((Crs::Engineering, Crs::Engineering.transformer()?)));
    }
    // Only the forms below, anchored (not any text holding "EPSG"), and no other text for
    // `Crs::parse`, which also takes WKT and PROJ strings (and registers a system for them).
    if name.len() > CRS_NAME_MAX || !is_epsg_or_crs84_name(name) {
        return Err("only EPSG codes and CRS84 are supported".into());
    }
    let crs = Crs::parse(name)?;
    if crs == Crs::LonLat {
        return Ok(None);
    }
    let t = crs.transformer()?;
    Ok(Some((crs, t)))
}

/// Whether a `crs` name is `EPSG:N`, `urn:ogc:def:crs:EPSG:<version, maybe empty>:N`,
/// `http(s)://www.opengis.net/def/crs/EPSG/<version>/N`, or CRS84 as `CRS84`, `OGC:CRS84`,
/// `urn:ogc:def:crs:OGC:<version, maybe empty>:CRS84` or
/// `http(s)://www.opengis.net/def/crs/OGC/<version>/CRS84` (any case, whitespace around).
pub(crate) fn is_epsg_or_crs84_name(name: &str) -> bool {
    let up = name.trim().to_ascii_uppercase();
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let version = |s: &str| s.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    // `<version><sep><last>`: a version (maybe empty), then what's after the last separator.
    let tail = |rest: &str, sep: char| {
        rest.split_once(sep).filter(|(v, last)| version(v) && !last.contains(sep)).map(|(_, last)| last.to_string())
    };
    fn url(rest: &str) -> Option<&str> {
        rest.strip_prefix("HTTP://").or_else(|| rest.strip_prefix("HTTPS://")).and_then(|r| r.strip_prefix("WWW.OPENGIS.NET/DEF/CRS/"))
    }
    if let Some(code) = up.strip_prefix("EPSG:") {
        return digits(code);
    }
    if let Some(rest) = up.strip_prefix("URN:OGC:DEF:CRS:EPSG:") {
        return tail(rest, ':').is_some_and(|c| digits(&c));
    }
    if let Some(rest) = up.strip_prefix("URN:OGC:DEF:CRS:OGC:") {
        return tail(rest, ':').is_some_and(|c| c == "CRS84");
    }
    if let Some(rest) = url(&up).and_then(|r| r.strip_prefix("EPSG/")) {
        return tail(rest, '/').is_some_and(|c| digits(&c));
    }
    if let Some(rest) = url(&up).and_then(|r| r.strip_prefix("OGC/")) {
        return tail(rest, '/').is_some_and(|c| c == "CRS84");
    }
    // The shorthands: `CRS84`, `OGC:CRS84`, `OGC::CRS84`, `OGC:1.3:CRS84`.
    up == "CRS84" || up == "OGC:CRS84" || up.strip_prefix("OGC:").and_then(|rest| tail(rest, ':')).is_some_and(|c| c == "CRS84")
}

/// The box in longitude/latitude of `g`'s places, in the system `t` converts: `None` when one of
/// them has no place there (none that is finite). A reader keeps the geometry as the file holds
/// it, held in its system ([`Dataset::held_in`]), either way, and counts those with none
/// ([`kept_unplaced_note`]) and those whose box comes out beyond longitude/latitude
/// ([`beyond_lonlat_note`]). Each coordinate is converted to be checked, none is kept.
pub(crate) fn places_lonlat_extent(g: &Geometry, t: &crate::raster::Transformer) -> Option<rustgis_geom::Extent> {
    let (e, ok) = places_lonlat(g, t);
    ok.then_some(e)
}

/// [`places_lonlat_extent`]'s pass, giving the box of the places that convert whether or not all
/// of them do, and whether all of them do: a reader adds the boxes up into the layer's
/// ([`crate::Features::keep_lonlat_extent`]), which takes every place that converts.
pub(crate) fn places_lonlat(g: &Geometry, t: &crate::raster::Transformer) -> (rustgis_geom::Extent, bool) {
    let mut ok = true;
    let mut e = rustgis_geom::Extent::EMPTY;
    // A check, none kept: not a missing grid's loss ([`crate::raster::Transformer::to_lonlat_unnoted`]).
    g.for_each_coord(|c: Coord| match t.to_lonlat_unnoted(c).filter(|l| l.is_finite()) {
        Some(l) => e.expand(l),
        None => ok = false,
    });
    (e, ok)
}

/// What a reader says of the `n` of its `what` (features, shapes, rows) it keeps as the file holds
/// them, held in `crs`, though a place of theirs can't be given in longitude/latitude: they don't
/// draw (the map says so too), and a step that needs longitude/latitude leaves them out and says
/// so, or refuses naming one where leaving it out would lose it (a write-back, a sync of an
/// offline area holding it, a Field Package's list of changes) or a contract says so (the plugin
/// host's layers) (#2032 C2f-4b). `all` when none of the file's has a place there: then its system
/// doesn't seem to match its coordinates, and Define Projection can set the one that does, as the
/// file's numbers are unchanged. The data is kept as it is, but it doesn't draw, so the note is
/// reported as a `dropped.geometry` loss, which a strict run, Python and MCP see. `None` for none.
pub fn kept_unplaced_note(what: &str, n: usize, all: bool, crs: Crs) -> Option<crate::loss::Note> {
    (n > 0).then(|| {
        let text = if all {
            format!(
                "none of the {what} has a place in longitude/latitude from {}: it doesn't seem to be their coordinate system. They are kept as the file holds them, but don't draw; Define Projection can set the right one",
                crs.label()
            )
        } else {
            let system = crs.label();
            if n == 1 {
                format!("one of the {what} has a place in {system} that can't be given in longitude/latitude: it is kept as the file holds it, but doesn't draw")
            } else {
                format!("{n} {what} have a place in {system} that can't be given in longitude/latitude: they are kept as the file holds them, but don't draw")
            }
        };
        crate::loss::Note::loss(crate::loss::LossCode::DroppedGeometry, text)
    })
}

/// What a reader says of the `n` of its `what` whose places convert from `crs` but come out beyond
/// longitude/latitude (their box there is, [`rustgis_geom::Extent::beyond_lonlat`]): the system
/// may not be theirs, and they may draw out of place. `None` for none.
pub(crate) fn beyond_lonlat_note(what: &str, n: usize, crs: Crs) -> Option<String> {
    let system = crs.label();
    (n > 0).then(|| {
        if n == 1 {
            format!("one of the {what} has coordinates that come out beyond longitude/latitude once converted from {system}: it may not be their coordinate system, and it may draw out of place")
        } else {
            format!("{n} {what} have coordinates that come out beyond longitude/latitude once converted from {system}: it may not be their coordinate system, and they may draw out of place")
        }
    })
}

/// What takes a FeatureCollection's features as they're read.
pub(crate) trait FeatureSink {
    /// The `"features"` member starts (again, when a document repeats it: the last one wins).
    fn restart(&mut self);
    /// One element of `"features"`, as its text.
    fn feature(&mut self, raw: &str) -> Result<()>;
    /// Whether the read is to stop now (Cancel pressed): it then ends with an error.
    fn stopped(&self) -> bool {
        false
    }

    fn budgets_root(&self) -> bool {
        false
    }

    fn root_workspace_fits(&self, _bytes: usize) -> bool {
        false
    }

    fn root_workspace(&mut self, _bytes: usize) -> Result<()> {
        Ok(())
    }
}

/// Counts array entries even if the sink couldn't decode or retain them.
#[derive(Default)]
pub(crate) struct FeatureMembers {
    last: u64,
    dropped: u64,
}

impl FeatureMembers {
    pub(crate) fn record(&mut self, count: u64) {
        self.dropped = self.dropped.saturating_add(std::mem::replace(&mut self.last, count));
    }

    pub(crate) fn report(&self, skipped: usize, notes: &mut crate::loss::Notes) {
        use std::fmt::Write as _;

        use crate::loss::{LossCode, Note};

        let dropped = self.dropped;
        if dropped == 0 {
            if skipped > 0 {
                notes.push(Note::loss(LossCode::DroppedFeature, format!("{skipped} features had unreadable geometry")));
            }
            return;
        }
        let suffix = if dropped == 1 { "" } else { "s" };
        let mut message = format!("Repeated GeoJSON \"features\" member: dropped {dropped} earlier feature{suffix}");
        if skipped > 0 {
            let suffix = if skipped == 1 { "" } else { "s" };
            let _ = write!(message, ". {skipped} feature{suffix} had unreadable geometry");
        }
        notes.push(Note::loss(LossCode::DroppedFeature, message));
    }
}

pub(crate) enum GeoJsonStreamError {
    Syntax(serde_json::Error),
    Read(DataError),
}

/// Reads a GeoJSON document's top level, handing each element of `"features"` to `sink` as it is
/// read. Returns the other members and the counts for any overwritten array. Linked reads
/// require an array. The eager reader also accepts a non-array member as an empty collection.
pub(crate) fn stream_features(
    text: &str,
    sink: &mut dyn FeatureSink,
) -> std::result::Result<(Map<String, Json>, FeatureMembers), GeoJsonStreamError> {
    use serde::de::DeserializeSeed;
    let mut de = serde_json::Deserializer::from_str(text);
    let mut failure = None;
    let rest = Streamed { sink, failure: &mut failure, root: RootInput { text, next: 0 } }.deserialize(&mut de);
    if let Some(error) = failure {
        return Err(GeoJsonStreamError::Read(error));
    }
    let rest = rest.map_err(GeoJsonStreamError::Syntax)?;
    // Only whitespace may follow, as when read whole.
    de.end().map_err(GeoJsonStreamError::Syntax)?;
    Ok(rest)
}

/// The top level of a GeoJSON document: its members, but for `"features"`, which go to a sink.
struct Streamed<'a> {
    sink: &'a mut dyn FeatureSink,
    failure: &'a mut Option<DataError>,
    root: RootInput<'a>,
}

/// Offsets for checking foreign root members before asking serde for their raw value.
/// The feature visitor jumps over the array using its last borrowed feature.
struct RootInput<'a> {
    text: &'a str,
    next: usize,
}

impl<'a> RootInput<'a> {
    fn next_key(&self) -> Option<(&'a [u8], Option<usize>)> {
        let bytes = self.text.as_bytes();
        let non_space = |b: &u8| !matches!(b, b' ' | b'\n' | b'\r' | b'\t');
        let separator = self.next + bytes.get(self.next..)?.iter().position(non_space)?;
        let expected = if self.next == 0 { b'{' } else { b',' };
        if bytes.get(separator) != Some(&expected) {
            return None;
        }
        let after_separator = separator + 1;
        let key = after_separator + bytes.get(after_separator..)?.iter().position(non_space)?;
        if bytes.get(key) != Some(&b'"') {
            return None;
        }
        let end = json_string_end(bytes, key + 1);
        let raw = bytes.get(key + 1..end.map_or(bytes.len(), |end| end - 1))?;
        Some((raw, end))
    }

    fn next_value(&mut self, end: usize) -> Option<()> {
        let bytes = self.text.as_bytes();
        let colon = end + bytes.get(end..)?.iter().position(|b| !b.is_ascii_whitespace())?;
        if bytes.get(colon) != Some(&b':') {
            return None;
        }
        self.next = colon + 1 + bytes.get(colon + 1..)?.iter().position(|b| !b.is_ascii_whitespace())?;
        Some(())
    }

    fn end_of(&self, raw: &str) -> usize {
        (raw.as_ptr() as usize).saturating_sub(self.text.as_ptr() as usize).saturating_add(raw.len())
    }

    fn after_features(&mut self, last: Option<&str>) {
        let end = last.map_or(self.next + 1, |raw| self.end_of(raw));
        let space = self.text.as_bytes().get(end..).and_then(|rest| rest.iter().position(|b| !b.is_ascii_whitespace())).unwrap_or(0);
        self.next = end + space + 1;
    }

    /// Measures the raw-capture stack and bounds the foreign member's depth using
    /// the typed decoder's limit ([`RAW_DEPTH_LIMIT`]). Scanning one foreign member does not check
    /// Cancel. The visitor checks between members.
    fn raw_depth(&self) -> Result<usize> {
        let bytes = self.text.as_bytes().get(self.next..).unwrap_or_default();
        // Serde is already inside the root object.
        json_container_depth(bytes, RAW_DEPTH_LIMIT, false).map_err(|error| {
            let JsonDepthError::Limit(offset) = error else { return DataError::Cancelled };
            let before = self.text.get(..self.next + offset).unwrap_or_default();
            let line = before.bytes().filter(|&b| b == b'\n').count() + 1;
            let column = before.rsplit('\n').next().map_or(1, |line| line.len() + 1);
            DataError::Format(format!("GeoJSON: recursion limit exceeded at line {line} column {column}"))
        })
    }
}

enum JsonDepthError {
    Limit(usize),
    Cancelled,
}

/// How deep a foreign member's containers may nest: serde_json's limit of 128 levels, less the
/// root object the scan starts inside, which serde has already entered.
const RAW_DEPTH_LIMIT: usize = 127;

/// Gives the deepest open container, or the position reaching the depth limit.
/// A features array checks Cancel between elements. A foreign member runs to completion.
fn json_container_depth(bytes: &[u8], limit: usize, features: bool) -> std::result::Result<usize, JsonDepthError> {
    if !matches!(bytes.first(), Some(b'{' | b'[')) {
        return Ok(0);
    }
    let (mut i, mut depth, mut deepest) = (0, 0usize, 0);
    while let Some(&byte) = bytes.get(i) {
        i += 1;
        match byte {
            b'"' => {
                let Some(end) = json_string_end(bytes, i) else { break };
                i = end;
            }
            b'{' | b'[' => {
                depth += 1;
                if depth == limit {
                    return Err(JsonDepthError::Limit(i - 1));
                }
                deepest = deepest.max(depth);
            }
            b'}' | b']' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            b',' if depth == 1 && features => {
                crate::progress::check().map_err(|_| JsonDepthError::Cancelled)?;
            }
            _ => {}
        }
    }
    Ok(deepest)
}

/// Serde keeps the innermost container in a local variable. The remaining
/// frames push one byte each into the same vector used to decode keys.
fn json_raw_scratch(mut capacity: usize, depth: usize) -> (usize, usize) {
    let mut peak = allocation_block(capacity);
    while capacity < depth.saturating_sub(1) {
        let next = capacity.saturating_mul(2).max(8);
        peak = allocation_block(capacity).saturating_add(allocation_block(next));
        capacity = next;
    }
    (capacity, peak)
}

fn json_string_end(bytes: &[u8], mut at: usize) -> Option<usize> {
    while let Some(&byte) = bytes.get(at) {
        at += 1;
        match byte {
            b'"' => return Some(at),
            b'\\' => at += 1,
            _ => {}
        }
    }
    None
}

/// Predicts the owned key and the reusable scratch of serde_json's slice reader.
/// Unescaped strings borrow the input. An escaped key appends each literal run
/// and decoded escape to its scratch vector, which also retains its prior capacity.
fn json_root_key_workspace(mut raw: &[u8], mut capacity: usize, closed: bool) -> (usize, usize, usize) {
    let mut peak = allocation_block(capacity);
    let special = |&b: &u8| b == b'\\' || b < b' ';
    let Some(mut escape) = raw.iter().position(special) else {
        return (if closed { raw.len() } else { 0 }, capacity, peak);
    };
    let mut len = 0usize;
    let mut append = |bytes: usize, reserve: usize| {
        let required = len.saturating_add(reserve);
        if required > capacity {
            let next = required.max(capacity.saturating_mul(2)).max(8);
            peak = peak.max(allocation_block(capacity).saturating_add(allocation_block(next)));
            capacity = next;
        }
        len = len.saturating_add(bytes);
    };
    let hex = |bytes: &[u8]| bytes.iter().try_fold(0_u32, |n, &b| char::from(b).to_digit(16).map(|digit| n * 16 + digit));
    loop {
        if raw.get(escape) != Some(&b'\\') {
            return (0, capacity, peak);
        }
        append(escape, escape);
        let tail = raw.get(escape + 1..).unwrap_or_default();
        let (encoded, decoded) = match tail.first() {
            Some(b'u') => match tail.get(1..5).and_then(hex) {
                Some(0xd800..=0xdbff) => {
                    let low = tail.get(5..).and_then(|pair| pair.strip_prefix(br"\u")).and_then(|digits| digits.get(..4)).and_then(hex);
                    if !matches!(low, Some(0xdc00..=0xdfff)) {
                        return (0, capacity, peak);
                    }
                    (11, 4)
                }
                Some(cp) => match char::from_u32(cp) {
                    Some(ch) => (5, ch.len_utf8()),
                    None => return (0, capacity, peak),
                },
                None => return (0, capacity, peak),
            },
            Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => (1, 1),
            _ => return (0, capacity, peak),
        };
        // Serde reserves space for four bytes before writing a non-ASCII code point.
        append(decoded, if decoded > 1 { 4 } else { decoded });
        raw = tail.get(encoded..).unwrap_or_default();
        let Some(next) = raw.iter().position(special) else {
            // Serde reaches EOF without copying a final run when there is no closing quote.
            if closed {
                append(raw.len(), raw.len());
            }
            break;
        };
        escape = next;
    }
    (if closed { len } else { 0 }, capacity, peak)
}

impl<'de> serde::de::DeserializeSeed<'de> for Streamed<'_> {
    type Value = (Map<String, Json>, FeatureMembers);

    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> std::result::Result<Self::Value, D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> serde::de::Visitor<'de> for Streamed<'_> {
    type Value = (Map<String, Json>, FeatureMembers);

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a GeoJSON object")
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(mut self, mut map: A) -> std::result::Result<Self::Value, A::Error> {
        let mut rest = Map::new();
        let mut members = FeatureMembers::default();
        let mut root_bytes = 0usize;
        let mut key_scratch = 0usize;
        // Both eager modes budget root allocations. The linked text scan instead requires
        // each features member to be an array, as does the buffered linked reader.
        let budgeted = self.sink.budgets_root();
        loop {
            let raw_key = budgeted.then(|| self.root.next_key()).flatten();
            if let Some((raw, end)) = raw_key {
                let (len, capacity, scratch_peak) = json_root_key_workspace(raw, key_scratch, end.is_some());
                key_scratch = capacity;
                let owned = allocation_block(len).saturating_add(allocation_block(capacity));
                let peak = root_bytes.saturating_add(owned.max(scratch_peak));
                if let Err(error) = self.sink.root_workspace(peak) {
                    *self.failure = Some(error);
                    return Err(serde::de::Error::custom("GeoJSON root key memory"));
                }
            }
            let Some(key) = map.next_key::<String>()? else { break };
            if budgeted && let Err(error) = crate::progress::check() {
                *self.failure = Some(error);
                return Err(serde::de::Error::custom("cancelled"));
            }
            if budgeted && raw_key.and_then(|(_, end)| self.root.next_value(end?)).is_none() {
                // Let serde report the malformed key separator before falling back.
                map.next_value::<()>()?;
                return Err(serde::de::Error::custom("GeoJSON root member"));
            }
            let features = key == "features";
            if features {
                self.sink.restart();
            }
            if features && (!budgeted || self.root.text.as_bytes().get(self.root.next) == Some(&b'[')) {
                // Release the owned name before scanning the feature array.
                drop(key);
                if budgeted && let Err(error) = self.sink.root_workspace(root_bytes.saturating_add(allocation_block(key_scratch))) {
                    *self.failure = Some(error);
                    return Err(serde::de::Error::custom("GeoJSON root memory"));
                }
                let start = self.root.next;
                let (longest, count) = map.next_value_seed(Features {
                    sink: &mut *self.sink,
                    failure: &mut *self.failure,
                    root: budgeted.then_some(&mut self.root),
                })?;
                members.record(count);
                if budgeted {
                    let suffix = self.root.text.get(self.root.next..).unwrap_or_default().trim_start_matches([' ', '\t', '\r', '\n']);
                    if suffix.starts_with(',') {
                        // A valid raw feature uses at most one enclosing frame per
                        // bracket pair. This records a bound on the scratch a later raw
                        // capture could grow it to; taken from the longest feature, it can
                        // overstate the real scratch. Later foreign captures are
                        // depth-limited to RAW_DEPTH_LIMIT.
                        let (upper, _) = json_raw_scratch(key_scratch, (longest / 2).max(RAW_DEPTH_LIMIT));
                        // Include overlap if a later raw capture grows the scratch.
                        let tail = root_bytes
                            .saturating_add(allocation_block(upper).saturating_mul(2))
                            .saturating_add(json_decode_workspace_bound(suffix.len()));
                        // A later `features` member is looked for first: it is found where it
                        // starts, while a search for a backslash runs to the end of the text,
                        // which for every one of many repeated members would be quadratic.
                        if self.sink.root_workspace_fits(tail) && !suffix.contains("\"features\"") && !suffix.contains('\\') {
                            key_scratch = upper;
                        } else {
                            // Measure exact capacity before it can affect a refusal,
                            // an escaped key's growth or another feature scan.
                            let array = self.root.text.as_bytes().get(start..self.root.next).unwrap_or_default();
                            let depth = json_container_depth(array, usize::MAX, true).map_err(|_| {
                                *self.failure = Some(DataError::Cancelled);
                                serde::de::Error::custom("cancelled")
                            })?;
                            key_scratch = json_raw_scratch(key_scratch, depth.saturating_sub(1)).0;
                        }
                    }
                }
            } else if budgeted {
                if features {
                    members.record(0);
                }
                let depth = self.root.raw_depth().map_err(|error| {
                    *self.failure = Some(error);
                    serde::de::Error::custom("GeoJSON root nesting")
                })?;
                let (capacity, peak) = json_raw_scratch(key_scratch, depth);
                let key_bytes = allocation_block(key.capacity());
                if capacity != key_scratch {
                    if let Err(error) = self.sink.root_workspace(root_bytes.saturating_add(key_bytes).saturating_add(peak)) {
                        *self.failure = Some(error);
                        return Err(serde::de::Error::custom("GeoJSON root memory"));
                    }
                    key_scratch = capacity;
                }
                let raw = map.next_value::<&'de serde_json::value::RawValue>()?;
                self.root.next = self.root.end_of(raw.get());
                let new_member = !rest.contains_key(&key);
                let insert =
                    if new_member { json_map_blocks(rest.len().saturating_add(1)).saturating_sub(json_map_blocks(rest.len())) } else { 0 };
                if let Err(error) = self.sink.root_workspace(
                    root_bytes
                        .saturating_add(allocation_block(key_scratch))
                        .saturating_add(key_bytes)
                        .saturating_add(insert)
                        .saturating_add(json_decode_workspace(raw.get().as_bytes())),
                ) {
                    *self.failure = Some(error);
                    return Err(serde::de::Error::custom("GeoJSON root memory"));
                }
                let value = serde_json::from_str(raw.get()).map_err(serde::de::Error::custom)?;
                let value_bytes = geojson_decoded_bytes(&value);
                let replaced = rest.insert(key, value);
                let replaced_bytes = replaced.as_ref().map_or(0, geojson_decoded_bytes);
                drop(replaced);
                root_bytes = root_bytes.saturating_sub(replaced_bytes).saturating_add(value_bytes).saturating_add(insert);
                if new_member {
                    root_bytes = root_bytes.saturating_add(key_bytes);
                }
                if let Err(error) = self.sink.root_workspace(root_bytes.saturating_add(allocation_block(key_scratch))) {
                    *self.failure = Some(error);
                    return Err(serde::de::Error::custom("GeoJSON root memory"));
                }
            } else {
                rest.insert(key, map.next_value()?);
            }
        }
        Ok((rest, members))
    }
}

/// A FeatureCollection's `"features"` array, a feature at a time.
struct Features<'a, 'input> {
    sink: &'a mut dyn FeatureSink,
    failure: &'a mut Option<DataError>,
    root: Option<&'a mut RootInput<'input>>,
}

impl<'de> serde::de::DeserializeSeed<'de> for Features<'_, '_> {
    type Value = (usize, u64);

    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> std::result::Result<Self::Value, D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> serde::de::Visitor<'de> for Features<'_, '_> {
    type Value = (usize, u64);

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("an array of features")
    }

    /// Hands each element to the sink as its text, ending with an error once the sink is stopped.
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Self::Value, A::Error> {
        let mut last = None;
        let mut longest = 0;
        let mut count = 0;
        loop {
            // In-place sinks already check Cancel as their scan advances.
            if self.root.is_some()
                && let Err(error) = crate::progress::check()
            {
                *self.failure = Some(error);
                return Err(serde::de::Error::custom("cancelled"));
            }
            let Some(raw) = seq.next_element::<&'de serde_json::value::RawValue>()? else { break };
            count += 1;
            last = Some(raw.get());
            if self.root.is_some() {
                longest = longest.max(raw.get().len());
            }
            if let Err(error) = self.sink.feature(raw.get()) {
                *self.failure = Some(error);
                return Err(serde::de::Error::custom("GeoJSON feature read"));
            }
            if self.sink.stopped() {
                *self.failure = Some(DataError::Cancelled);
                return Err(serde::de::Error::custom("cancelled"));
            }
        }
        if let Some(root) = self.root {
            root.after_features(last);
        }
        Ok((longest, count))
    }
}

/// The keys of a GeoJSON feature's `properties`, in the order its text gives them, where a parsed
/// [`Json`] object holds them sorted (#4196): those of its last `properties` member, the one a
/// parse keeps. None when the text isn't an object or its `properties` isn't one. Each value is
/// skipped, not read.
pub(crate) fn property_keys(raw: &str) -> Vec<Cow<'_, str>> {
    let mut de = serde_json::Deserializer::from_str(raw);
    serde::Deserializer::deserialize_map(&mut de, FeatureKeys).unwrap_or_default()
}

/// [`property_keys`] of a feature's text read from `r`, for one too long to hold: `None` when it
/// can't be read as a feature.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn property_keys_from(r: impl std::io::Read) -> Option<Vec<String>> {
    let mut de = serde_json::Deserializer::from_reader(r);
    let keys = serde::Deserializer::deserialize_map(&mut de, FeatureKeys).ok()?;
    Some(keys.into_iter().map(Cow::into_owned).collect())
}

/// A member name, borrowed from the text unless it has an escape.
struct Key<'de>(Cow<'de, str>);

impl<'de> serde::Deserialize<'de> for Key<'de> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct Name;
        impl<'de> serde::de::Visitor<'de> for Name {
            type Value = Key<'de>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a member name")
            }
            fn visit_borrowed_str<E>(self, v: &'de str) -> std::result::Result<Key<'de>, E> {
                Ok(Key(Cow::Borrowed(v)))
            }
            fn visit_str<E>(self, v: &str) -> std::result::Result<Key<'de>, E> {
                Ok(Key(Cow::Owned(v.to_owned())))
            }
        }
        d.deserialize_str(Name)
    }
}

/// [`property_keys`]'s walk of a feature object.
struct FeatureKeys;

impl<'de> serde::de::Visitor<'de> for FeatureKeys {
    type Value = Vec<Cow<'de, str>>;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a feature")
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> std::result::Result<Self::Value, A::Error> {
        let mut keys = Vec::new();
        while let Some(Key(member)) = map.next_key()? {
            if member == "properties" {
                keys = map.next_value::<PropertyKeys>()?.0;
            } else {
                map.next_value::<serde::de::IgnoredAny>()?;
            }
        }
        Ok(keys)
    }
}

/// A `properties` member's keys in order: none when it isn't an object.
struct PropertyKeys<'de>(Vec<Cow<'de, str>>);

impl<'de> serde::Deserialize<'de> for PropertyKeys<'de> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct Keys;
        impl<'de> serde::de::Visitor<'de> for Keys {
            type Value = PropertyKeys<'de>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("properties")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> std::result::Result<Self::Value, A::Error> {
                let mut keys = Vec::new();
                while let Some(Key(key)) = map.next_key()? {
                    map.next_value::<serde::de::IgnoredAny>()?;
                    keys.push(key);
                }
                Ok(PropertyKeys(keys))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Self::Value, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(PropertyKeys(Vec::new()))
            }
            fn visit_unit<E>(self) -> std::result::Result<Self::Value, E> {
                Ok(PropertyKeys(Vec::new()))
            }
            fn visit_bool<E>(self, _: bool) -> std::result::Result<Self::Value, E> {
                Ok(PropertyKeys(Vec::new()))
            }
            fn visit_i64<E>(self, _: i64) -> std::result::Result<Self::Value, E> {
                Ok(PropertyKeys(Vec::new()))
            }
            fn visit_u64<E>(self, _: u64) -> std::result::Result<Self::Value, E> {
                Ok(PropertyKeys(Vec::new()))
            }
            fn visit_f64<E>(self, _: f64) -> std::result::Result<Self::Value, E> {
                Ok(PropertyKeys(Vec::new()))
            }
            fn visit_str<E>(self, _: &str) -> std::result::Result<Self::Value, E> {
                Ok(PropertyKeys(Vec::new()))
            }
        }
        d.deserialize_any(Keys)
    }
}

/// A GeoJSON layer's schema as features are read: the union of property keys in first-seen
/// order. A type stays unknown until a non-null value is seen (so `[null, 1, 2]` is Integer),
/// then widens; all-null columns become Text.
#[derive(Default)]
pub(crate) struct Schema {
    order: Vec<(String, Option<FieldType>)>,
    index: std::collections::HashMap<String, usize>,
    names_bytes: usize,
}

impl Schema {
    /// Counts a property; returns its field's index.
    pub(crate) fn see(&mut self, k: &str, v: &Json) -> usize {
        let ty = json_type(v);
        match self.index.get(k) {
            Some(&i) => {
                if let Some((_, cur)) = self.order.get_mut(i) {
                    *cur = match *cur {
                        None => ty,
                        Some(c) => Some(widen(c, ty)),
                    };
                }
                i
            }
            None => {
                self.names_bytes = self.names_bytes.saturating_add(allocation_block(k.len()).saturating_mul(2));
                self.index.insert(k.to_string(), self.order.len());
                self.order.push((k.to_string(), ty));
                self.order.len() - 1
            }
        }
    }

    fn bytes(&self) -> usize {
        self.names_bytes
            .saturating_add(allocation_block(self.order.capacity().saturating_mul(size_of::<(String, Option<FieldType>)>())))
            .saturating_add(schema_index_bytes(self.index.capacity()))
    }

    fn see_checked(
        &mut self,
        key: &str,
        value: &Json,
        check: &mut impl FnMut(usize) -> Result<()>,
        paste_budget: Option<usize>,
    ) -> Result<()> {
        if self.index.contains_key(key) {
            self.see(key, value);
            return Ok(());
        }
        let capacity = self.order.capacity();
        let order_growth = if self.order.len() == capacity { capacity.saturating_mul(2).max(4) } else { 0 };
        let capacity = self.index.capacity();
        let index_growth = if self.index.len() == capacity { schema_index_bytes(capacity.saturating_mul(2).max(8)) } else { 0 };
        let order_growth_bytes = allocation_block(order_growth.saturating_mul(size_of::<(String, Option<FieldType>)>()));
        let names = allocation_block(key.len()).saturating_mul(2);
        // One reserve at a time needs its old array. Include the growth left by the first
        // reserve before checking the second one's overlap.
        check(self.bytes().saturating_add(order_growth_bytes).saturating_add(index_growth).saturating_add(names))?;
        if order_growth != 0 {
            self.order.try_reserve_exact(order_growth - self.order.len()).map_err(|_| geojson_workspace_error(paste_budget))?;
        }
        self.index.try_reserve(1).map_err(|_| geojson_workspace_error(paste_budget))?;
        let order_key = copy_read_text(key).map_err(|_| geojson_workspace_error(paste_budget))?;
        let index_key = copy_read_text(key).map_err(|_| geojson_workspace_error(paste_budget))?;
        self.index.insert(index_key, self.order.len());
        self.order.push((order_key, json_type(value)));
        self.names_bytes = self.names_bytes.saturating_add(names);
        Ok(())
    }

    /// How many fields have been seen.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn len(&self) -> usize {
        self.order.len()
    }

    /// A property's field, once seen.
    pub(crate) fn index(&self, k: &str) -> Option<usize> {
        self.index.get(k).copied()
    }

    /// The fields, typed by every value seen.
    pub(crate) fn fields(&self) -> Vec<Field> {
        self.order.iter().map(|(k, ty)| Field::new(k.clone(), ty.unwrap_or(FieldType::Text))).collect()
    }
}

fn schema_index_bytes(capacity: usize) -> usize {
    // The usable capacity is below the bucket count. Allow control bytes and spare buckets.
    allocation_block(capacity.saturating_mul(2).saturating_mul(size_of::<(String, usize)>() + 1).saturating_add(if capacity == 0 {
        0
    } else {
        16
    }))
}

fn geojson_workspace_error(paste_budget: Option<usize>) -> DataError {
    DataError::Format(match paste_budget {
        Some(_) => "GeoJSON: the reader's working data exceed the memory budget; paste fewer features or fields at a time".into(),
        None => "GeoJSON: the reader's working data exceed the memory budget; use fewer fields or split the file".into(),
    })
}

fn check_geojson_limit(limit: usize, held: usize, paste_budget: Option<usize>) -> Result<()> {
    if held > limit { Err(geojson_workspace_error(paste_budget)) } else { Ok(()) }
}

/// A feature's attributes in schema order. Strings already in the parsed property move
/// into the row. A serialized nested value or formatted scalar needs a new allocation.
pub(crate) fn geojson_attrs(f: &mut Json, fields: &[Field], check: impl Fn(usize) -> Result<()>) -> Result<Vec<Value>> {
    let no_memory = |_| DataError::Format("not enough memory for GeoJSON attributes".into());
    let mut attrs = Vec::new();
    let mut converted = allocation_block(fields.len().saturating_mul(size_of::<Value>()));
    check(converted)?;
    attrs.try_reserve_exact(fields.len()).map_err(no_memory)?;
    let mut props = f.get_mut("properties").and_then(Json::as_object_mut);
    for field in fields {
        let value = match props.as_deref_mut().and_then(|p| p.get_mut(&field.name)) {
            Some(Json::String(text)) => Value::Text(std::mem::take(text)),
            Some(value @ (Json::Array(_) | Json::Object(_))) => {
                let text = geojson_nested_text(value, |bytes| check(converted.saturating_add(bytes)))?;
                converted = converted.saturating_add(allocation_block(text.capacity()));
                Value::Text(text)
            }
            Some(value) => {
                let value = Value::from_json(value);
                if field.ty == FieldType::Text && !value.is_null() {
                    let reserve = |len| {
                        converted = converted.saturating_add(allocation_block(len));
                        check(converted)
                    };
                    // Value's Display rounds floats to six decimals. Keep their file precision.
                    match value {
                        Value::Float(n) => geojson_scalar_text(n, reserve)?,
                        value => geojson_scalar_text(value, reserve)?,
                    }
                } else {
                    coerce(value, field.ty)
                }
            }
            None => Value::Null,
        };
        attrs.push(value);
    }
    Ok(attrs)
}

/// Writes nested text once while growth fits, then releases spare capacity before retaining it.
/// Only a value that cannot grow or be compacted within the budget is serialized again.
fn geojson_nested_text(value: &Json, check: impl Fn(usize) -> Result<()>) -> Result<String> {
    let no_memory = |_| DataError::Format("not enough memory for a GeoJSON attribute".into());
    let mut writer = GeoJsonText { bytes: Vec::new(), check: &check, needs_exact: false };
    let known_size = match serde_json::to_writer(&mut writer, value) {
        Ok(()) => {
            let size = writer.bytes.len();
            let exact = allocation_block(size);
            let grown = allocation_block(writer.bytes.capacity());
            if grown <= exact {
                return String::from_utf8(writer.bytes).map_err(bad_geojson_value);
            }
            if check(grown.saturating_add(exact)).is_ok() {
                let mut bytes = Vec::new();
                bytes.try_reserve_exact(size).map_err(no_memory)?;
                bytes.extend_from_slice(&writer.bytes);
                return String::from_utf8(bytes).map_err(bad_geojson_value);
            }
            Some(size)
        }
        Err(_) if writer.needs_exact => None,
        Err(error) => return Err(bad_geojson_value(error)),
    };
    drop(writer);
    let size = match known_size {
        Some(size) => size,
        None => {
            let mut size = TextSize::default();
            serde_json::to_writer(&mut size, value).map_err(bad_geojson_value)?;
            size.0
        }
    };
    check(allocation_block(size))?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size).map_err(no_memory)?;
    serde_json::to_writer(&mut bytes, value).map_err(bad_geojson_value)?;
    String::from_utf8(bytes).map_err(bad_geojson_value)
}

struct GeoJsonText<'a> {
    bytes: Vec<u8>,
    check: &'a dyn Fn(usize) -> Result<()>,
    needs_exact: bool,
}

impl std::io::Write for GeoJsonText<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let needed = self.bytes.len().saturating_add(bytes.len());
        let old = self.bytes.capacity();
        if needed > old {
            let capacity = needed.max(old.saturating_add(old / 2)).max(16);
            // The original allocation can still be live while the new buffer is reserved.
            let peak = allocation_block(old).saturating_add(allocation_block(capacity));
            if (self.check)(peak).is_err() {
                self.needs_exact = true;
                return Err(std::io::Error::other("GeoJSON text growth exceeds the memory budget"));
            }
            self.bytes.try_reserve_exact(capacity - self.bytes.len()).map_err(std::io::Error::other)?;
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn geojson_scalar_text(value: impl std::fmt::Display, mut reserve: impl FnMut(usize) -> Result<()>) -> Result<Value> {
    use std::fmt::Write as _;

    let mut size = TextSize::default();
    let _ = write!(size, "{value}");
    reserve(size.0)?;
    let mut text = String::new();
    text.try_reserve_exact(size.0).map_err(|_| DataError::Format("not enough memory for a GeoJSON attribute".into()))?;
    let _ = write!(text, "{value}");
    Ok(Value::Text(text))
}

fn bad_geojson_value(error: impl std::fmt::Display) -> DataError {
    DataError::Format(format!("GeoJSON: could not store an attribute: {error}"))
}

/// Measures text when an exact reservation is needed for JSON or display formatting.
#[derive(Default)]
struct TextSize(usize);

impl std::io::Write for TextSize {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(bytes.len());
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl std::fmt::Write for TextSize {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        self.0 = self.0.saturating_add(text.len());
        Ok(())
    }
}

/// Bounds the allocations of one parsed JSON value without constructing its tree. Arrays
/// grow geometrically, objects have partially filled B-tree nodes, and serde_json's reusable
/// buffer for escaped strings and long numeric significands remains live beside the tree.
pub(crate) fn json_decode_workspace(raw: &[u8]) -> usize {
    #[derive(Clone, Copy)]
    struct Shape {
        array: bool,
        slots: usize,
        value: bool,
    }

    // The typed serde_json decoder refuses nesting past its 128-level bound.
    let mut stack = [Shape { array: false, slots: 0, value: false }; 128];
    let (mut depth, mut bytes, mut resizing, mut scratch_len) = (0usize, 0usize, 0usize, 0usize);
    let mut finish = |shape: Shape| {
        if shape.array {
            let entries = shape.slots.saturating_add(usize::from(shape.value));
            if entries > 0 {
                let capacity = entries.checked_next_power_of_two().unwrap_or(usize::MAX).max(4);
                bytes = bytes.saturating_add(allocation_block(capacity.saturating_mul(size_of::<Json>())));
                if capacity > 4 {
                    resizing = resizing.max(allocation_block((capacity / 2).saturating_mul(size_of::<Json>())));
                }
            }
        } else {
            bytes = bytes.saturating_add(json_map_blocks(shape.slots));
        }
    };
    let mut strings = 0usize;
    let mut i = 0;
    while let Some(&byte) = raw.get(i) {
        i += 1;
        let parent = depth.checked_sub(1).and_then(|p| stack.get_mut(p));
        match byte {
            b'[' | b'{' => {
                if let Some(parent) = parent {
                    parent.value = true;
                }
                let Some(slot) = stack.get_mut(depth) else { break };
                *slot = Shape { array: byte == b'[', slots: 0, value: false };
                depth += 1;
            }
            b']' | b'}' => {
                if let Some(parent) = parent {
                    finish(*parent);
                    depth -= 1;
                }
            }
            b',' | b':' => {
                if let Some(parent) = parent
                    && parent.array == (byte == b',')
                {
                    parent.slots = parent.slots.saturating_add(1);
                }
            }
            b'"' => {
                if let Some(parent) = parent {
                    parent.value = true;
                }
                let start = i;
                let mut escaped = false;
                while let Some(&c) = raw.get(i) {
                    i += 1;
                    if c == b'"' {
                        break;
                    }
                    if c == b'\\' {
                        escaped = true;
                        i = i.saturating_add(1);
                    }
                }
                let len = i.saturating_sub(start).saturating_sub(1);
                strings = strings.saturating_add(allocation_block(len));
                if escaped {
                    scratch_len = scratch_len.max(len);
                }
            }
            b'-' | b'0'..=b'9' => {
                if let Some(parent) = parent {
                    parent.value = true;
                }
                let start = i - 1;
                while raw.get(i).is_some_and(|b| b.is_ascii_digit() || *b == b'.') {
                    i += 1;
                }
                let len = i - start;
                // With float_roundtrip, overflowing u64 makes serde_json buffer the
                // significand's digits. Exponent digits are consumed without buffering.
                if len >= 20 {
                    scratch_len = scratch_len.max(len);
                }
                if matches!(raw.get(i), Some(b'e' | b'E')) {
                    i += 1;
                    if matches!(raw.get(i), Some(b'+' | b'-')) {
                        i += 1;
                    }
                    while raw.get(i).is_some_and(u8::is_ascii_digit) {
                        i += 1;
                    }
                }
            }
            b if b.is_ascii_whitespace() => {}
            _ => {
                if let Some(parent) = parent {
                    parent.value = true;
                }
            }
        }
    }
    for &shape in stack.get(..depth).unwrap_or_default() {
        finish(shape);
    }
    // The shared scratch can resize while every earlier string and container is live.
    let scratch = allocation_block(scratch_len.saturating_mul(3).max(if scratch_len > 0 { 32 } else { 0 }));
    bytes.saturating_add(strings).saturating_add(resizing).saturating_add(scratch)
}

/// A shortcut when there is room for the worst case of [`json_decode_workspace`]. An array
/// entry costs at most four JSON slots including spare capacity, plus that much again for
/// growth. An object entry costs at most one B-tree node. Each such entry and each string
/// consumes an input byte, and string contents together fit in the length of the input.
pub(crate) fn json_decode_workspace_bound(len: usize) -> usize {
    let array = allocation_block(4 * size_of::<Json>()).saturating_mul(2);
    let strings = allocation_block(1).saturating_add(1);
    let scratch = allocation_block(len.saturating_mul(3).max(32));
    len.saturating_mul(array.saturating_add(json_map_blocks(1)).saturating_add(strings)).saturating_add(scratch)
}

fn json_decode_workspace_within(raw: &[u8], available: usize) -> usize {
    let bound = json_decode_workspace_bound(raw.len());
    if bound <= available { bound } else { json_decode_workspace(raw) }
}

/// Scratch for parsed JSON while it is converted to geometry and typed attributes.
pub(crate) fn geojson_decoded_bytes(value: &Json) -> usize {
    match value {
        Json::String(s) => allocation_block(s.capacity()),
        Json::Array(cells) => cells
            .iter()
            .fold(allocation_block(cells.capacity().saturating_mul(size_of::<Json>())), |n, v| n.saturating_add(geojson_decoded_bytes(v))),
        Json::Object(fields) => geojson_object_bytes(fields),
        _ => 0,
    }
}

fn geojson_object_bytes(fields: &Map<String, Json>) -> usize {
    fields.iter().fold(json_map_blocks(fields.len()), |n, (key, value)| {
        n.saturating_add(allocation_block(key.capacity())).saturating_add(geojson_decoded_bytes(value))
    })
}

fn json_map_blocks(entries: usize) -> usize {
    if entries == 0 {
        return 0;
    }
    // Each non-root node holds at least five entries and can hold eleven entries and twelve children.
    let node = allocation_block(12 * size_of::<(String, Json, usize)>() + 4 * size_of::<usize>());
    node.saturating_mul(1 + entries / 5)
}

/// Geometry's coordinate arrays and part indexes are smaller than their decoded JSON tree.
/// Allow for growth while collecting its coordinates.
pub(crate) fn geojson_geometry_workspace(feature: &Json) -> usize {
    feature.get("geometry").map_or(0, |shape| geojson_decoded_bytes(shape).saturating_mul(2))
}

/// Measures the decoded feature and its geometry conversion without visiting the coordinates twice.
fn geojson_feature_workspace(feature: &Json) -> (usize, usize) {
    let Some(fields) = feature.as_object() else { return (geojson_decoded_bytes(feature), 0) };
    let mut decoded = json_map_blocks(fields.len());
    let mut geometry = 0;
    for (key, value) in fields {
        let bytes = geojson_decoded_bytes(value);
        decoded = decoded.saturating_add(allocation_block(key.capacity())).saturating_add(bytes);
        if key == "geometry" {
            geometry = bytes.saturating_mul(2);
        }
    }
    (decoded, geometry)
}

/// Whether a feature's geometry has a third value in any position (a height, which reading drops),
/// a GeometryCollection's members included.
pub(crate) fn geojson_has_z(f: &Json) -> bool {
    f.get("geometry").is_some_and(|g| geojson_zm_positions(g) > 0)
}

/// How many positions of a GeoJSON geometry object have a number beyond their first two values: a
/// height or measure, which [`geometry_from_geojson`] drops (a `null` there isn't one). Read as
/// that reads it: a collection of one member unwrapped (iteratively, at any depth), and only the
/// positions its type has; a collection of more or fewer members, which it refuses, has none.
pub fn geojson_zm_positions(mut g: &Json) -> usize {
    /// An array's members, or none.
    fn items(v: &Json) -> &[Json] {
        v.as_array().map_or(&[], Vec::as_slice)
    }
    while g.get("type").and_then(Json::as_str) == Some("GeometryCollection") {
        let Some([only]) = g.get("geometries").and_then(Json::as_array).map(Vec::as_slice) else { return 0 };
        g = only;
    }
    let raised = |p: &Json| p.as_array().is_some_and(|a| a.iter().skip(2).any(Json::is_number));
    let line = |v: &Json| v.as_array().map_or(0, |ps| ps.iter().filter(|p| raised(p)).count());
    let Some(c) = g.get("coordinates") else { return 0 };
    match g.get("type").and_then(Json::as_str) {
        Some("Point") => usize::from(raised(c)),
        Some("MultiPoint" | "LineString") => line(c),
        Some("MultiLineString" | "Polygon") => items(c).iter().map(line).sum(),
        Some("MultiPolygon") => items(c).iter().map(|p| items(p).iter().map(line).sum::<usize>()).sum(),
        _ => 0,
    }
}

/// Decodes a collection without losing members. The JSON tree is already depth-limited, and
/// the caller has planned for its geometry workspace. Unreadable members refuse the collection.
fn geojson_collection(row: &Json) -> Result<Option<(Geometry, Vec<Geometry>, [bool; 3])>> {
    fn visit(g: &Json, depth: usize, by_kind: &mut [Vec<Geometry>; 3], zm: &mut [bool; 3]) -> Result<bool> {
        crate::progress::check()?;
        if depth >= 64 {
            return Ok(false);
        }
        if g.get("type").and_then(Json::as_str) == Some("GeometryCollection") {
            let Some(members) = g.get("geometries").and_then(Json::as_array) else { return Ok(false) };
            for member in members {
                if !visit(member, depth + 1, by_kind, zm)? {
                    return Ok(false);
                }
            }
            return Ok(!members.is_empty());
        }
        let Some(geometry) = geometry_from_geojson(g) else { return Ok(false) };
        if let Some(slot) = crate::source::split::KINDS.iter().position(|kind| *kind == geometry.kind())
            && let (Some(parts), Some(had_z)) = (by_kind.get_mut(slot), zm.get_mut(slot))
        {
            *had_z |= geojson_zm_positions(g) > 0;
            parts.push(geometry);
            return Ok(true);
        }
        Ok(false)
    }

    let Some(g) = row.get("geometry") else { return Ok(None) };
    let mut by_kind = [Vec::new(), Vec::new(), Vec::new()];
    let mut zm = [false; 3];
    if !visit(g, 0, &mut by_kind, &mut zm)? {
        return Ok(None);
    }
    let mut geometries = by_kind.into_iter().filter_map(crate::wkb::merge);
    Ok(geometries.next().map(|first| (first, geometries.collect(), zm)))
}

/// A feature's geometry: `Ok(None)` for none, `Err` for one that can't be read.
pub(crate) fn geojson_geometry(f: &Json) -> std::result::Result<Option<Geometry>, ()> {
    match f.get("geometry").filter(|g| !g.is_null()) {
        None => Ok(None),
        Some(g) => geometry_from_geojson(g).map(Some).ok_or(()),
    }
}

/// Feature text still in the input and the schema it declares. A second pass decodes each
/// feature into final columns once the last one has fixed the column order and types.
#[derive(Default)]
struct CollectionScan {
    start: usize,
    limit: usize,
    summary: CollectionSummary,
    ranges: Vec<(usize, usize)>,
    root_bytes: usize,
    paste_budget: Option<usize>,
    direct: DirectGeoJson,
    /// A later features member can replace a collection that exceeds its workspace.
    refused: Option<DataError>,
    /// A feature names a LAS or LAZ file among its assets ([`crate::vpc::NAMES_POINT_CLOUDS`]).
    names_point_clouds: bool,
    /// Where in the file the feature being read starts, when its text was read from a file
    /// ([`CollectionScan::feature_at`]) rather than borrowed from the document's.
    at: Option<usize>,
    /// The memory that feature's text holds beside the read, when it was read from a file.
    raw_held: usize,
}

/// A collection with stable field names and types can install its first decoded rows as they
/// arrive. Retain the offsets so widening the schema or releasing these columns for workspace
/// can fall back to the same two-pass read.
#[derive(Default)]
enum DirectGeoJson {
    Start,
    Building(DirectGeoJsonColumns),
    #[default]
    Off,
}

struct DirectGeoJsonColumns {
    fields: Vec<Field>,
    fields_bytes: usize,
    builder: ReadBuilder,
    zm: usize,
}

impl DirectGeoJsonColumns {
    fn fits_schema(&self, schema: &Schema) -> bool {
        self.fields.len() == schema.order.len()
            && self.fields.iter().zip(&schema.order).all(|(field, (_, ty))| field.ty == ty.unwrap_or(FieldType::Text))
    }
}

impl DirectGeoJson {
    fn held_bytes(&self) -> usize {
        match self {
            Self::Building(columns) => columns.fields_bytes.saturating_add(columns.builder.held_bytes()),
            _ => 0,
        }
    }

    fn make_room(&mut self, limit: usize, fixed: usize) {
        if fixed.saturating_add(self.held_bytes()) > limit {
            *self = Self::Off;
        }
    }

    fn append(
        &mut self,
        limit: usize,
        fixed: usize,
        decoded: usize,
        schema: &Schema,
        mut feature: Json,
        geometry: Option<Geometry>,
    ) -> Result<()> {
        let too_large = || geojson_workspace_error(None);
        let geometry_bytes = geometry.heap_bytes(&allocation_block);
        let mut columns = match std::mem::take(self) {
            Self::Off => return Ok(()),
            Self::Start => {
                let width = schema.order.len();
                // Inference keeps a name in both its order and lookup. These fields add one copy.
                let fields_bytes = allocation_block(width.saturating_mul(size_of::<Field>())).saturating_add(schema.names_bytes / 2);
                if fixed
                    .saturating_add(decoded)
                    .saturating_add(geometry_bytes)
                    .saturating_add(fields_bytes)
                    .saturating_add(ReadBuilder::empty_bytes())
                    > limit
                {
                    return Ok(());
                }
                let mut fields = Vec::new();
                fields.try_reserve_exact(width).map_err(|_| too_large())?;
                for (key, ty) in &schema.order {
                    fields.push(Field::new(copy_read_text(key).map_err(|_| too_large())?, ty.unwrap_or(FieldType::Text)));
                }
                let builder = ReadBuilder::new(&fields);
                DirectGeoJsonColumns { fields, fields_bytes, builder, zm: 0 }
            }
            Self::Building(columns) => {
                if !columns.fits_schema(schema) {
                    return Ok(());
                }
                columns
            }
        };
        let available = limit.saturating_sub(fixed.saturating_add(columns.fields_bytes));
        let refused = std::cell::Cell::new(false);
        let refuse = || {
            refused.set(true);
            too_large()
        };
        let used = columns.builder.held_bytes().saturating_add(geometry_bytes);
        let attrs = match geojson_attrs(&mut feature, &columns.fields, |bytes| {
            // A nested value may retry an estimated resize with an exact size.
            if used.saturating_add(decoded).saturating_add(bytes) > available {
                Err(refuse())
            } else {
                refused.set(false);
                Ok(())
            }
        }) {
            Ok(attrs) => attrs,
            Err(_) if refused.get() => return Ok(()),
            Err(error) => return Err(error),
        };
        columns.zm += usize::from(geometry.is_some() && geojson_has_z(&feature));
        drop(feature);
        match columns.builder.push_next(geometry, attrs, available, refuse) {
            Ok(()) => *self = Self::Building(columns),
            Err(_) if refused.get() => {}
            Err(error) => return Err(error),
        }
        Ok(())
    }
}

#[derive(Default)]
struct CollectionSummary {
    schema: Schema,
    kept: usize,
    skipped: usize,
    members: FeatureMembers,
    collections: bool,
    skipped_collection: bool,
}

impl CollectionSummary {
    /// Counts `feature`'s properties and reads its geometry. `raw`, its text, gives the order of
    /// the keys it names first.
    fn observe(
        &mut self,
        feature: &Json,
        raw: Option<&str>,
        geometry_workspace: usize,
        check: &mut impl FnMut(usize) -> Result<()>,
        paste_budget: Option<usize>,
    ) -> Result<Option<Option<Geometry>>> {
        // Every feature's properties count, even when its geometry can't be read.
        let props = feature.get("properties").and_then(Json::as_object);
        // Keys not seen before take their places in the order the text gives them (#4196); the
        // rest, already placed, only have their types widened, in any order.
        if let (Some(props), Some(raw)) = (props, raw)
            && props.keys().any(|key| self.schema.index(key).is_none())
        {
            for key in property_keys(raw) {
                if let Some(value) = props.get(&*key) {
                    self.schema.see_checked(&key, value, check, paste_budget)?;
                }
            }
        }
        for (key, value) in props.into_iter().flatten() {
            self.schema.see_checked(key, value, check, paste_budget)?;
        }
        check(self.schema.bytes().saturating_add(geometry_workspace))?;
        let geometry = match geojson_geometry(feature) {
            Ok(geom) => Some(geom),
            Err(()) => {
                let collection = feature.pointer("/geometry/type").and_then(Json::as_str) == Some("GeometryCollection");
                if self.collections && collection {
                    Some(None)
                } else {
                    self.skipped_collection |= collection;
                    None
                }
            }
        };
        let valid = geometry.is_some();
        self.kept += usize::from(valid);
        self.skipped += usize::from(!valid);
        Ok(geometry)
    }
}

impl CollectionScan {
    fn range_bytes(&self) -> usize {
        allocation_block(self.ranges.capacity().saturating_mul(size_of::<(usize, usize)>()))
    }

    fn check_limit(&self, held: usize) -> Result<()> {
        check_geojson_limit(self.limit, held, self.paste_budget)
    }

    fn defer_refusal(&mut self, error: DataError) {
        self.restart();
        self.direct = DirectGeoJson::Off;
        self.refused = Some(error);
    }

    /// [`FeatureSink::feature`] for a feature's text read from a file, starting `offset` bytes in:
    /// its place is kept as that offset, and the text it is held in counts toward the limit.
    fn feature_at(&mut self, raw: &str, offset: usize) -> Result<()> {
        self.at = Some(offset);
        self.raw_held = allocation_block(raw.len());
        let read = self.feature(raw);
        self.at = None;
        self.raw_held = 0;
        read
    }

    /// What the read holds now: the root members, the features' places, the schema and the
    /// columns built so far.
    fn held(&self) -> usize {
        self.root_bytes
            .saturating_add(self.range_bytes())
            .saturating_add(self.summary.schema.bytes())
            .saturating_add(self.direct.held_bytes())
    }

    fn observe_raw(&mut self, raw: &str, check_budget: &impl Fn(usize) -> Result<()>) -> Result<()> {
        let fixed = self.root_bytes.saturating_add(self.range_bytes()).saturating_add(self.raw_held);
        let before = fixed.saturating_add(self.summary.schema.bytes());
        let available = self.limit.saturating_sub(before.saturating_add(self.direct.held_bytes()));
        let parse = before.saturating_add(json_decode_workspace_within(raw.as_bytes(), available));
        check_budget(parse)?;
        self.direct.make_room(self.limit, parse);
        // Valid JSON can have a number the parser can't hold, which skips that feature.
        let valid = match serde_json::from_str::<Json>(raw) {
            Ok(feature) => {
                self.names_point_clouds |= crate::vpc::names_point_cloud(&feature);
                let (decoded, geometry_workspace) = geojson_feature_workspace(&feature);
                let limit = self.limit;
                let paste_budget = self.paste_budget;
                let direct = &mut self.direct;
                let mut check = |bytes| {
                    let live = fixed.saturating_add(decoded).saturating_add(bytes);
                    check_budget(live)?;
                    direct.make_room(limit, live);
                    Ok(())
                };
                if let Some(geometry) = self.summary.observe(&feature, Some(raw), geometry_workspace, &mut check, paste_budget)? {
                    self.direct.append(
                        limit,
                        fixed.saturating_add(self.summary.schema.bytes()),
                        decoded,
                        &self.summary.schema,
                        feature,
                        geometry,
                    )?;
                    true
                } else {
                    false
                }
            }
            Err(_) => {
                self.summary.skipped += 1;
                false
            }
        };
        if valid {
            let old = self.ranges.capacity();
            if self.ranges.len() == old {
                let candidate = old.saturating_mul(2).max(4);
                let next = allocation_block(candidate.saturating_mul(size_of::<(usize, usize)>()));
                let live = fixed.saturating_add(self.summary.schema.bytes()).saturating_add(next);
                check_budget(live)?;
                self.direct.make_room(self.limit, live);
                self.ranges.try_reserve_exact(candidate - old).map_err(|_| geojson_workspace_error(self.paste_budget))?;
            }
            let start = self.at.unwrap_or_else(|| (raw.as_ptr() as usize).saturating_sub(self.start));
            self.ranges.push((start, start.saturating_add(raw.len())));
        }
        Ok(())
    }
}

impl FeatureSink for CollectionScan {
    fn restart(&mut self) {
        let collections = self.summary.collections;
        let direct = if self.paste_budget.is_none() && !collections { DirectGeoJson::Start } else { DirectGeoJson::Off };
        *self = Self {
            start: self.start,
            limit: self.limit,
            root_bytes: self.root_bytes,
            paste_budget: self.paste_budget,
            summary: CollectionSummary { collections, ..Default::default() },
            direct,
            ..Self::default()
        };
    }

    fn feature(&mut self, raw: &str) -> Result<()> {
        if self.refused.is_some() {
            // The visitor still checks syntax and Cancel while it looks for another member.
            return Ok(());
        }
        let refused = std::cell::Cell::new(false);
        let limit = self.limit;
        let paste_budget = self.paste_budget;
        let check_budget = |held| {
            let checked = check_geojson_limit(limit, held, paste_budget);
            refused.set(checked.is_err());
            checked
        };
        match self.observe_raw(raw, &check_budget) {
            Err(error) if refused.get() => {
                self.defer_refusal(error);
                Ok(())
            }
            result => result,
        }
    }

    fn budgets_root(&self) -> bool {
        true
    }

    fn root_workspace_fits(&self, bytes: usize) -> bool {
        bytes.saturating_add(self.range_bytes()).saturating_add(self.summary.schema.bytes()).saturating_add(self.direct.held_bytes())
            <= self.limit
    }

    fn root_workspace(&mut self, bytes: usize) -> Result<()> {
        let held = bytes.saturating_add(self.range_bytes()).saturating_add(self.summary.schema.bytes());
        self.root_bytes = bytes;
        self.check_limit(bytes)?;
        if let Err(error) = self.check_limit(held) {
            self.defer_refusal(error);
        } else {
            self.direct.make_room(self.limit, held);
        }
        Ok(())
    }
}

enum GeoJsonRow<'a> {
    Raw(&'a str),
    /// A feature's text read again from its file ([`geojson_file`]).
    Text(String),
    Parsed(Json),
}

/// Installs decoded rows after the schema is fixed. Nothing except the input and the
/// feature being decoded is held as rows beside the output.
fn finish_geojson<'a>(
    name: &str,
    root: &Map<String, Json>,
    summary: CollectionSummary,
    budget: GeoJsonBudget,
    staging: usize,
    initial_rows: usize,
    room: Option<&std::cell::Cell<usize>>,
    rows: impl Iterator<Item = Result<(GeoJsonRow<'a>, usize)>>,
) -> Result<(Dataset, ReadReport)> {
    let CollectionSummary { schema, kept, mut skipped, members, collections, skipped_collection: _ } = summary;
    let width = schema.order.len();
    // Every feature gets a cell for every field, those it lacks too: many features with
    // properties spread over many fields would take far more than the file. Refused when the
    // table alone takes more than a file at the limit is planned to ([`MEMORY_PER_BYTE`]). In
    // the browser that plan is 2 GiB, more than its memory may hold beside the document: this
    // guards the desktop, and the browser no less than before #2408.
    let cells = (kept as u64).saturating_mul(width as u64);
    let table = cells.saturating_mul(std::mem::size_of::<Value>() as u64);
    if let Some(budget) = budget.paste {
        let rows = (kept as u64).saturating_mul(std::mem::size_of::<crate::Feature>() as u64);
        let schema = (width as u64).saturating_mul(PASTE_SCHEMA_BYTES_PER_FIELD as u64);
        if table.saturating_add(rows).saturating_add(schema) > budget as u64 {
            return Err(DataError::Format(format!(
                "{name}: the expanded features exceed {budget} bytes of paste preparation; paste fewer features or fields at a time"
            )));
        }
    }
    let planned = budget.planned();
    let too_large = || {
        DataError::Format(if let Some(budget) = budget.paste {
            format!("{name}: the expanded features exceed {budget} bytes of paste preparation; paste fewer features or fields at a time")
        } else {
            format!("{name}: the expanded GeoJSON features exceed the planned memory; use fewer fields or split the file")
        })
    };
    if table > planned {
        return Err(DataError::Format(format!(
            "{name}: its attribute table would take {} MiB ({} features × {} fields), more than the {} MiB planned for a file read into memory; a file with fewer fields, or split into parts, would fit",
            table.div_ceil(1 << 20),
            kept,
            width,
            planned >> 20
        )));
    }
    let Schema { order, index, .. } = schema;
    drop(index);
    let limit = budget.limit();
    let scratch = staging.saturating_add(geojson_object_bytes(root));
    let schema_slots = allocation_block(width.saturating_mul(size_of::<Field>())).saturating_add(allocation_block(name.len()));
    let mut schema_peak = scratch
        .saturating_add(initial_rows)
        .saturating_add(schema_slots)
        .saturating_add(ReadBuilder::empty_bytes())
        .saturating_add(allocation_block(order.capacity().saturating_mul(size_of::<(String, Option<FieldType>)>())));
    for (name, _) in &order {
        schema_peak = schema_peak.saturating_add(allocation_block(name.capacity()));
    }
    if schema_peak > limit {
        return Err(too_large());
    }
    let mut fields = Vec::new();
    fields.try_reserve_exact(width).map_err(|_| too_large())?;
    fields.extend(order.into_iter().map(|(name, ty)| Field::new(name, ty.unwrap_or(FieldType::Text))));
    let mut ds = Dataset::new(copy_read_text(name).map_err(|_| too_large())?, GeometryType::None, fields);
    let mut builder = ReadBuilder::new(&ds.fields);
    let left = limit.checked_sub(scratch.saturating_add(read_schema_bytes(&ds))).ok_or_else(too_large)?;
    // Only features kept count toward the heights dropped. Split rows share the input row ID.
    let (mut zm, mut mixed, mut id) = (0usize, 0usize, 0u64);
    let mut zm_by_kind = [false; 3];
    let mut rows = rows;
    loop {
        // A reader that reads each feature's text as it is asked for it reads within what the
        // columns built so far leave.
        if let Some(room) = room {
            room.set(left.saturating_sub(builder.held_bytes()));
        }
        let Some(row) = rows.next() else { break };
        crate::progress::check()?;
        let (row, staged_rows) = row?;
        let row_limit = left.checked_sub(staged_rows).ok_or_else(too_large)?;
        // Text is decoded only once the room the columns built so far leave is known to hold it.
        let decode = |raw: &str| -> Result<Json> {
            let held = builder.held_bytes();
            let workspace = json_decode_workspace_within(raw.as_bytes(), row_limit.saturating_sub(held));
            if held.saturating_add(workspace) > row_limit {
                return Err(too_large());
            }
            serde_json::from_str(raw).map_err(|e| DataError::Format(format!("GeoJSON: a feature could not be read a second time: {e}")))
        };
        let mut row = match row {
            GeoJsonRow::Raw(raw) => decode(raw)?,
            GeoJsonRow::Text(text) => decode(&text)?,
            GeoJsonRow::Parsed(row) => row,
        };
        let (decoded, geometry_workspace) = geojson_feature_workspace(&row);
        let conversion = row_limit.checked_sub(decoded).ok_or_else(too_large)?;
        if builder.held_bytes().saturating_add(geometry_workspace) > conversion {
            return Err(too_large());
        }
        let (geom, others, row_zm) = match geojson_geometry(&row) {
            Ok(geom) => {
                let had_z = geom.is_some() && geojson_has_z(&row);
                let by_kind = crate::source::split::KINDS.map(|kind| had_z && geom.as_ref().is_some_and(|g| g.kind() == kind));
                (geom, Vec::new(), by_kind)
            }
            Err(()) if collections && row.pointer("/geometry/type").and_then(Json::as_str) == Some("GeometryCollection") => {
                let Some((first, others, by_kind)) = geojson_collection(&row)? else {
                    // Only a collection retried here still needs to be counted as skipped.
                    skipped += 1;
                    continue;
                };
                (Some(first), others, by_kind)
            }
            Err(()) => continue,
        };
        let other_bytes = others.iter().map(|g| g.heap_bytes(&allocation_block)).fold(0usize, usize::saturating_add);
        let fixed = builder.held_bytes().saturating_add(geom.heap_bytes(&allocation_block)).saturating_add(other_bytes);
        let attrs =
            geojson_attrs(&mut row, &ds.fields, |bytes| if fixed.saturating_add(bytes) > conversion { Err(too_large()) } else { Ok(()) })?;
        drop(row);
        id += 1;
        zm += usize::from(row_zm.into_iter().any(|lost| lost));
        for (seen, lost) in zm_by_kind.iter_mut().zip(row_zm) {
            *seen |= lost;
        }
        mixed += usize::from(!others.is_empty());
        if !others.is_empty() {
            let mut pending = other_bytes.saturating_add(geom.heap_bytes(&allocation_block));
            let attrs_bytes = attrs.iter().fold(allocation_block(attrs.capacity().saturating_mul(size_of::<Value>())), |n, v| {
                n.saturating_add(v.heap_bytes(&allocation_block))
            });
            for other in others {
                pending = pending.saturating_sub(other.heap_bytes(&allocation_block));
                let available = row_limit.checked_sub(pending.saturating_add(attrs_bytes)).ok_or_else(too_large)?;
                if builder.held_bytes().saturating_add(attrs_bytes) > available {
                    return Err(too_large());
                }
                builder.push(id, Some(other), attrs.clone(), available, too_large)?;
            }
        }
        builder.push(id, geom, attrs, row_limit, too_large)?;
    }
    ds.features = builder.finish();
    let mut report = geojson_report(skipped, &members);
    let declared = declared_crs(root, &mut report.messages)?;
    let (mut ds, mut report) = settle_geojson(ds, report, declared, zm)?;
    if collections && mixed > 0 {
        report.split = crate::source::split::split(&mut ds, left).map(|split| split.ok_or_else(too_large))??;
        for layer in std::iter::once(&mut ds).chain(&mut report.split) {
            layer.zm_dropped = crate::source::split::KINDS.iter().zip(zm_by_kind).any(|(kind, lost)| *kind == layer.geometry_type && lost);
        }
        // Selection and rename use the original object name until the layers are added.
        ds.name = name.to_string();
        report.messages.push(crate::source::split::mixed_note(mixed));
    }
    Ok((ds, report))
}

fn geojson_report(skipped: usize, members: &FeatureMembers) -> ReadReport {
    let mut report = ReadReport { skipped, ..ReadReport::default() };
    members.report(skipped, &mut report.messages);
    report
}

fn settle_geojson(
    mut ds: Dataset,
    mut report: ReadReport,
    declared: Option<(Crs, crate::raster::Transformer)>,
    zm: usize,
) -> Result<(Dataset, ReadReport)> {
    ds.geometry_type = dominant_type(&ds);
    if let Some((crs, t)) = &declared {
        // Count the places that the declared system cannot give in longitude/latitude.
        // The coordinates are kept in their declared system, as for linked reads.
        // On several threads for a large file ([`crate::ReadPlaces::by`]).
        let generation = crate::raster::crs::grid_generation();
        let places = crate::ReadPlaces::by(&ds.features, |g| places_lonlat(g, t))?;
        ds.crs = Some(*crs);
        ds.held_in = *crs;
        ds.features.keep_lonlat_extent(*crs, generation, places.all);
        report.messages.extend(kept_unplaced_note("features", places.unplaced, places.placed == 0, *crs));
        report.messages.extend(beyond_lonlat_note("features", places.beyond, *crs));
    } else {
        let mut swapped = 0;
        for geometry in ds.features.rows().filter_map(|row| row.geometry()) {
            crate::progress::check()?;
            swapped += usize::from(latitude_past_poles(geometry));
        }
        report.messages.extend(swapped_latitude_note(swapped));
    }
    // Last, as a source read in place notes it.
    ds.drop_zm(&mut report, zm);
    Ok((ds, report))
}

/// Reads a GeoJSON document already parsed: a FeatureCollection, Feature or bare geometry. Only a
/// FeatureCollection's `crs` is read (a Feature's or a geometry's isn't part of the legacy text).
/// `text`, the document's, gives a Feature's keys their order.
fn read_geojson_value_budget(
    mut root: Json,
    name: &str,
    budget: GeoJsonBudget,
    text: Option<&str>,
    collections: bool,
) -> Result<(Dataset, ReadReport, bool)> {
    let mut feature_text = None;
    let mut top = Map::new();
    let rows = match root.get("type").and_then(Json::as_str) {
        Some("FeatureCollection") => {
            let features = root.get_mut("features").map(std::mem::take);
            if let Json::Object(mut members) = root {
                members.retain(|key, _| key == "crs");
                top = members;
            }
            match features {
                Some(Json::Array(rows)) => rows,
                _ => Vec::new(),
            }
        }
        Some("Feature") => {
            if let Some(feature) = root.as_object_mut() {
                feature.retain(|key, _| matches!(key.as_str(), "geometry" | "properties"));
            }
            feature_text = text;
            vec![root]
        }
        Some(_) => {
            if let Some(geometry) = root.as_object_mut() {
                geometry.retain(|key, _| matches!(key.as_str(), "type" | "coordinates" | "geometries"));
            }
            let mut feature = Map::new();
            feature.insert("type".into(), Json::String("Feature".into()));
            feature.insert("geometry".into(), root);
            vec![Json::Object(feature)]
        }
        None => return Err(DataError::Format("GeoJSON: missing \"type\"".into())),
    };
    // A virtual point cloud's list under another name is read as its tiles' outlines, and said.
    let names_point_clouds = rows.iter().any(crate::vpc::names_point_cloud);
    let mut summary = CollectionSummary { collections, ..Default::default() };
    let mut decoded = allocation_block(rows.capacity().saturating_mul(size_of::<Json>()));
    for row in &rows {
        crate::progress::check()?;
        decoded = decoded.saturating_add(geojson_decoded_bytes(row));
    }
    let limit = budget.limit();
    let fixed = decoded.saturating_add(geojson_object_bytes(&top));
    for row in &rows {
        crate::progress::check()?;
        let _ = summary.observe(
            row,
            feature_text,
            geojson_geometry_workspace(row),
            &mut |bytes| check_geojson_limit(limit, fixed.saturating_add(bytes), budget.paste),
            budget.paste,
        )?;
    }
    let initial_rows = decoded;
    let rows = rows.into_iter().map(move |row| {
        decoded = decoded.saturating_sub(geojson_decoded_bytes(&row));
        Ok((GeoJsonRow::Parsed(row), decoded))
    });
    let skipped_collection = summary.skipped_collection;
    let (ds, mut report) = finish_geojson(name, &top, summary, budget, 0, initial_rows, None, rows)?;
    if names_point_clouds {
        report.messages.push(crate::loss::Note::plain(crate::vpc::NAMES_POINT_CLOUDS));
    }
    Ok((ds, report, skipped_collection))
}

fn json_type(v: &Json) -> Option<FieldType> {
    match v {
        Json::Bool(_) => Some(FieldType::Boolean),
        Json::Number(n) if n.is_i64() => Some(FieldType::Integer),
        Json::Number(_) => Some(FieldType::Double),
        Json::Null => None,
        _ => Some(FieldType::Text),
    }
}

fn widen(a: FieldType, b: Option<FieldType>) -> FieldType {
    match (a, b) {
        (a, None) => a,
        (a, Some(b)) if a == b => a,
        (FieldType::Integer, Some(FieldType::Double)) | (FieldType::Double, Some(FieldType::Integer)) => FieldType::Double,
        _ => FieldType::Text,
    }
}

/// A value as its field's type holds it: an integer in a decimal field as a decimal, anything in
/// a text field as its text.
pub(crate) fn coerce(v: Value, ty: FieldType) -> Value {
    match (ty, v) {
        (_, Value::Null) => Value::Null,
        (FieldType::Double, Value::Int(i)) => Value::Float(i as f64),
        (FieldType::Text, v @ Value::Text(_)) => v,
        // A number in full, as a file writes it: `Display` rounds to 6 decimals.
        (FieldType::Text, v) => Value::Text(v.to_file_text()),
        (_, v) => v,
    }
}

pub(crate) fn dominant_type(ds: &Dataset) -> GeometryType {
    let mut counts = [0usize; 3];
    for g in ds.features.rows().filter_map(|f| f.geometry()) {
        match g.kind() {
            GeometryType::Point => counts[0] += 1,
            GeometryType::Polyline => counts[1] += 1,
            GeometryType::Polygon => counts[2] += 1,
            GeometryType::None => {}
        }
    }
    match counts.iter().enumerate().max_by_key(|(_, n)| **n) {
        Some((_, 0)) | None => GeometryType::None,
        Some((0, _)) => GeometryType::Point,
        Some((1, _)) => GeometryType::Polyline,
        Some(_) => GeometryType::Polygon,
    }
}

/// A dataset as a GeoJSON FeatureCollection value, of its coordinates as they are. GeoJSON is in
/// longitude/latitude, so a dataset held in another system ([`Dataset::coord_crs`]) is converted
/// first, by [`Dataset::in_lonlat`], which refuses, naming the feature, a place that can't be
/// given there; a writer that adds a legacy `crs` member passes its own system's coordinates.
pub fn to_geojson(ds: &Dataset) -> Json {
    let names = geojson_names(&ds.fields);
    let features: Vec<Json> = ds.features.rows().map(|f| feature_to_geojson(&names, f)).collect();
    json!({"type": "FeatureCollection", "name": ds.name, "features": features})
}

/// A GeoJSON text conversion with per-feature progress and cancellation, of `ds`'s coordinates as
/// they are: the caller converts a dataset held in another system first ([`Dataset::in_lonlat`]).
pub fn to_geojson_text(ds: &Dataset) -> Result<String> {
    let mut out = Vec::new();
    write_geojson(ds, &mut out)?;
    String::from_utf8(out).map_err(|e| DataError::Format(e.to_string()))
}

/// [`to_geojson_text`]'s collection, written to `out`, buffered: its serializer writes a few
/// bytes at a time. The features are written as they are walked, so a sink that refuses a write
/// ([`crate::capped::Limit::file`]) stops it there.
pub fn write_geojson(ds: &Dataset, out: &mut (impl std::io::Write + ?Sized)) -> Result<()> {
    // A local engineering drawing's coordinates, its own metres, are named so, as
    // [`read_geojson`] reads them back (#1971).
    let crs = (ds.coord_crs() == crate::raster::Crs::Engineering).then_some("ENGINEERING");
    write_geojson_of(ds, Walk::held(ds).rows(None), false, crs, out)
}

/// [`write_geojson`] for the copy of `ds` in longitude/latitude
/// ([`Dataset::in_lonlat_leaving_out`]), each feature converted as it is written, so that copy is
/// never held. Returns how many were written without their geometry.
pub fn write_geojson_in_lonlat(ds: &Dataset, out: &mut (impl std::io::Write + ?Sized)) -> Result<usize> {
    geojson_in_lonlat(ds, false, out)
}

/// [`write_geojson_in_lonlat`] for an OGC API Features `items` document, which also says how many
/// features it returns (`numberReturned`).
pub fn write_geojson_items_in_lonlat(ds: &Dataset, out: &mut (impl std::io::Write + ?Sized)) -> Result<usize> {
    geojson_in_lonlat(ds, true, out)
}

fn geojson_in_lonlat(ds: &Dataset, items: bool, out: &mut (impl std::io::Write + ?Sized)) -> Result<usize> {
    let to = ds.lonlat_conversion().map_err(DataError::of_conversion)?;
    crate::progress::check()?;
    let tally = Cell::default();
    write_geojson_of(ds, Walk::in_lonlat(ds, &to).rows(Some(&tally)), items, None, out)?;
    Ok(tally.get().unplaced)
}

/// `ds`'s collection of `rows`; with `items`, saying how many it returns, and with `crs`, a legacy
/// `crs` member naming that system.
fn write_geojson_of<'a>(
    ds: &Dataset,
    rows: impl Iterator<Item = Row<'a>>,
    items: bool,
    crs: Option<&str>,
    out: &mut (impl std::io::Write + ?Sized),
) -> Result<()> {
    let mut writer = GeoJsonWriter::with_crs(std::io::BufWriter::new(out), &ds.name, crs, &ds.fields)?;
    for row in rows {
        writer.write_row(&row)?;
    }
    let mut out = if items { writer.finish_returning(ds.features.len())? } else { writer.finish()? };
    std::io::Write::flush(&mut out)?;
    Ok(())
}

/// A feature as a GeoJSON Feature, its attributes named by [`geojson_names`].
fn feature_to_geojson(names: &[Cow<'_, str>], feature: crate::RowRef<'_>) -> Json {
    // Making a value can't fail: every key is text.
    serde_json::to_value(GeoJsonFeature { names, row: &Row::held(feature) }).unwrap_or_default()
}

/// GeoJSON property names are case-sensitive. Reserve every original name before numbering
/// repeats, so a later `v_1` keeps its name. Each base advances its own suffix, so generated
/// names can't collide with one another and no search starts over for the next duplicate.
pub fn geojson_names(fields: &[Field]) -> Vec<Cow<'_, str>> {
    let mut next: std::collections::HashMap<_, _> = fields.iter().map(|f| (f.name.as_str(), 0usize)).collect();
    let mut names = Vec::with_capacity(fields.len());
    for f in fields {
        let name = f.name.as_str();
        let mut suffix = next.get(name).copied().unwrap_or_default();
        let property = if suffix == 0 {
            Cow::Borrowed(name)
        } else {
            loop {
                let candidate = format!("{name}_{suffix}");
                if !next.contains_key(candidate.as_str()) {
                    break Cow::Owned(candidate);
                }
                suffix += 1;
            }
        };
        next.insert(name, suffix + 1);
        names.push(property);
    }
    names
}

/// [`feature_to_geojson`]'s object as it serializes, from the row itself: its geometry and text
/// are written as they are walked, so a large feature is never held a second time, and a sink
/// that refuses a write stops it there. Its members are in sorted order, as a [`Json`] object
/// holds them, and its properties in the fields' order (#4196), which a [`Json`] made of it
/// sorts again.
struct GeoJsonFeature<'a> {
    names: &'a [Cow<'a, str>],
    row: &'a Row<'a>,
}

impl Serialize for GeoJsonFeature<'_> {
    /// The properties borrow their names and values from the fields and the row.
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        let f = self.row;
        let mut object = s.serialize_map(Some(4))?;
        object.serialize_entry("geometry", &f.geometry.as_deref().map(|g| GeoJsonGeometry(g, f.row.zm().and_then(crate::Zm::z))))?;
        object.serialize_entry("id", &f.id)?;
        object.serialize_entry("properties", &Properties { names: self.names, row: f })?;
        object.serialize_entry("type", "Feature")?;
        object.end()
    }
}

/// A feature's properties, in its fields' order (#4196), with one name per column.
struct Properties<'a> {
    names: &'a [Cow<'a, str>],
    row: &'a Row<'a>,
}

impl Serialize for Properties<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_map(self.names.iter().zip(self.row.values().map(Property)))
    }
}

/// An attribute value as a GeoJSON property: what [`Value::to_json`] gives, its text not copied.
struct Property<'a>(ValueRef<'a>);

impl Serialize for Property<'_> {
    /// A date or date-time is written as its text.
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        match self.0 {
            ValueRef::Null => s.serialize_unit(),
            ValueRef::Int(i) => s.serialize_i64(i),
            // JSON writes a number that isn't finite as null.
            ValueRef::Float(f) => s.serialize_f64(f),
            ValueRef::Text(t) => s.serialize_str(t),
            ValueRef::Bool(b) => s.serialize_bool(b),
            v @ (ValueRef::Date(_) | ValueRef::DateTime(_)) => s.collect_str(&v),
        }
    }
}

fn geojson_write_error(error: serde_json::Error) -> DataError {
    match error.classify() {
        serde_json::error::Category::Io => DataError::from(std::io::Error::from(error)),
        _ => DataError::Format(error.to_string()),
    }
}

/// Writes a GeoJSON FeatureCollection a run of features at a time, for exports that never hold
/// the whole layer: the same collection as [`to_geojson`] for the same features, its members
/// written in the order `type`, `name`, `features` (a serialized [`to_geojson`] sorts them).
pub(crate) struct GeoJsonWriter<'a, W: std::io::Write> {
    out: W,
    names: Vec<Cow<'a, str>>,
    first: bool,
}

impl<'a, W: std::io::Write> GeoJsonWriter<'a, W> {
    /// Starts the collection named `name`, its features' attributes named by `fields`.
    pub(crate) fn new(out: W, name: &str, fields: &'a [Field]) -> Result<Self> {
        Self::with_crs(out, name, None, fields)
    }

    /// [`GeoJsonWriter::new`], with a legacy `crs` member naming `crs` when given.
    fn with_crs(mut out: W, name: &str, crs: Option<&str>, fields: &'a [Field]) -> Result<Self> {
        out.write_all(br#"{"type":"FeatureCollection","name":"#)?;
        serde_json::to_writer(&mut out, name).map_err(geojson_write_error)?;
        if let Some(crs) = crs {
            out.write_all(br#","crs":{"type":"name","properties":{"name":"#)?;
            serde_json::to_writer(&mut out, crs).map_err(geojson_write_error)?;
            out.write_all(b"}}")?;
        }
        out.write_all(br#","features":["#)?;
        Ok(GeoJsonWriter { out, names: geojson_names(fields), first: true })
    }

    /// Writes the next features.
    pub(crate) fn write(&mut self, features: &[crate::Feature]) -> Result<()> {
        features.iter().try_for_each(|f| self.write_row(&Row::held(f.as_row())))
    }

    /// Writes the next feature.
    fn write_row(&mut self, row: &Row<'_>) -> Result<()> {
        crate::progress::step(1)?;
        if !std::mem::take(&mut self.first) {
            self.out.write_all(b",")?;
        }
        let feature = GeoJsonFeature { names: &self.names, row };
        serde_json::to_writer(&mut self.out, &feature).map_err(geojson_write_error)
    }

    /// Closes the collection and gives the writer back.
    pub(crate) fn finish(mut self) -> Result<W> {
        self.out.write_all(b"]}")?;
        Ok(self.out)
    }

    /// [`GeoJsonWriter::finish`] with a `numberReturned` member of `returned`.
    fn finish_returning(mut self, returned: usize) -> Result<W> {
        write!(self.out, r#"],"numberReturned":{returned}}}"#)?;
        Ok(self.out)
    }
}

// ---------------------------------------------------------------------------------------------
// CSV

/// Longitude and latitude columns, recognised in any order; CSV export names its coordinate
/// columns with the first of each that no field has.
const LON_NAMES: &[&str] = &["longitude", "lon", "lng", "long", "lon_dd", "longitude_dd", "stop_lon"];
const LAT_NAMES: &[&str] = &["latitude", "lat", "lat_dd", "latitude_dd", "stop_lat"];
/// Further spellings seen in published files, recognised on reading but never written.
const LON_ALIASES: &[&str] = &["longitude decimal degrees", "longitutde", "longtitude"];
const LAT_ALIASES: &[&str] = &["latitude decimal degrees", "lattitude"];
/// Longitude in other languages and scripts, lower-cased, recognised on reading but never
/// written (#2385). Only words that name the coordinate: one that is also an object's length
/// (German `Länge`, Arabic `الطول`, Greek `μήκος`) isn't taken on its own, so a table of
/// measurements doesn't open as points. Spanish and Catalan `longitud` also means length: it is
/// only taken as written (no note in brackets) and beside `latitud` ([`AMBIGUOUS_LON`]).
const LON_WORLD: &[&str] = &[
    // Chinese (traditional, simplified), Japanese, Korean; east longitude.
    "經度",
    "座標經度",
    "坐標經度",
    "经度",
    "坐标经度",
    "座标经度",
    "経度",
    "경도",
    "東經",
    "东经",
    "東経",
    // Vietnamese, Thai, Indonesian and Malay, Filipino.
    "kinh độ",
    "kinh do",
    "ลองจิจูด",
    "ลองติจูด",
    "bujur",
    "garis bujur",
    "longhitud",
    // Hindi and Marathi, Bengali, Tamil, Urdu, Persian (both yehs), Arabic, Hebrew.
    "देशांतर",
    "देशान्तर",
    "रेखांश",
    "দ্রাঘিমাংশ",
    "தீர்க்கரேகை",
    "طول بلد",
    "طول جغرافیایی",
    "طول جغرافيايي",
    "خط الطول",
    "קו אורך",
    // Russian, Ukrainian, Bulgarian, Serbian, Kazakh, Mongolian, Greek (and as upper case loses
    // its accents).
    "долгота",
    "довгота",
    "географска дължина",
    "географска дужина",
    "бойлық",
    "уртраг",
    "γεωγραφικό μήκος",
    "γεωγραφικο μηκος",
    // Germanic, Romance, Baltic and Slavic languages in Latin script (German also as ASCII).
    "längengrad",
    "laengengrad",
    "geographische länge",
    "geographische laenge",
    "geografische länge",
    "geografische laenge",
    "lengtegraad",
    "longitud",
    "longitudine",
    "lonxitude",
    "longitudea",
    "längdgrad",
    "længdegrad",
    "lengdegrad",
    "lengdargráða",
    "pituusaste",
    "pikkuskraad",
    "ilguma",
    "boylam",
    "długość geograficzna",
    "zeměpisná délka",
    "zemepisná dĺžka",
    "földrajzi hosszúság",
    "geografska dužina",
    "zemljepisna dolžina",
    "ģeogrāfiskais garums",
];
/// Words of [`LON_WORLD`] that also mean length, each with the latitude it is only taken beside.
const AMBIGUOUS_LON: &[(&str, &str)] = &[("longitud", "latitud")];
/// Latitude likewise ([`LON_WORLD`]).
const LAT_WORLD: &[&str] = &[
    "緯度",
    "座標緯度",
    "坐標緯度",
    "纬度",
    "坐标纬度",
    "座标纬度",
    "위도",
    "北緯",
    "北纬",
    "vĩ độ",
    "vi do",
    "ละติจูด",
    "ละติดจูด",
    "lintang",
    "garis lintang",
    "latitud",
    "अक्षांश",
    "অক্ষাংশ",
    "அட்சரேகை",
    "عرض بلد",
    "عرض جغرافیایی",
    "عرض جغرافيايي",
    "خط العرض",
    "קו רוחב",
    "широта",
    "географска ширина",
    "ендік",
    "өргөрөг",
    "γεωγραφικό πλάτος",
    "γεωγραφικο πλατος",
    "breitengrad",
    "geographische breite",
    "geografische breite",
    "breedtegraad",
    "latitudine",
    "latitudea",
    "breddegrad",
    "breiddargráða",
    "leveysaste",
    "laiuskraad",
    "platuma",
    "enlem",
    "szerokość geograficzna",
    "zeměpisná šířka",
    "zemepisná šírka",
    "földrajzi szélesség",
    "geografska širina",
    "zemljepisna širina",
    "ģeogrāfiskais platums",
];

/// Projected coordinate columns, recognised as well as longitude/latitude ones.
const X_NAMES: &[&str] = &["easting", "point_x", "xcoord", "x_coord"];
const Y_NAMES: &[&str] = &["northing", "point_y", "ycoord", "y_coord"];
/// Columns that may hold WKT geometry.
const WKT_NAMES: &[&str] = &["wkt", "wkt_geom", "geometry", "geom", "the_geom", "wkb_geometry", "shape", "ewkt"];

/// How to read a delimited text file; everything left out is found from the file.
#[derive(Clone, Debug, Default)]
pub struct CsvOptions {
    /// The column of x (longitude, easting) values.
    pub x: Option<String>,
    /// The column of y (latitude, northing) values.
    pub y: Option<String>,
    /// A column of WKT (or EWKT) geometry.
    pub wkt: Option<String>,
    /// The coordinate system of the coordinates (otherwise an EWKT SRID, or longitude/latitude).
    pub crs: Option<crate::raster::Crs>,
    /// The field separator (otherwise the most common of `,`, `;`, tab and `|` in the header).
    pub delimiter: Option<u8>,
    /// For a zip's members, which don't all hold the columns named: a table that lacks a named `x`, `y` or `wkt` column is read as it would be
    /// without them, and says so, instead of being refused. Set by the zip reader; false elsewhere, where a column that isn't there is an error.
    pub columns_optional: bool,
}

/// The separator of a delimited text file: the most common of `,`, `;`, tab and `|` in its first
/// line, outside quotes (`,` when none is).
pub fn sniff_delimiter(text: &str) -> u8 {
    let seps = *b",;\t|";
    // Each separator's count on each of the first lines, outside quotes.
    let counts: Vec<[usize; 4]> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(20)
        .map(|line| {
            let mut c = [0usize; 4];
            let mut quoted = false;
            for ch in line.chars() {
                match ch {
                    '"' => quoted = !quoted,
                    ',' if !quoted => c[0] += 1,
                    ';' if !quoted => c[1] += 1,
                    '\t' if !quoted => c[2] += 1,
                    '|' if !quoted => c[3] += 1,
                    _ => {}
                }
            }
            c
        })
        .collect();
    let Some(header) = counts.first() else { return b',' };
    // One that splits every line into the same number of columns (as `Name; Surname` in a
    // one-column file doesn't, once there are rows); the most columns wins, a tie keeps the
    // order above, so the comma.
    let consistent = |i: usize| header[i] > 0 && counts.iter().all(|c| c[i] == header[i]);
    let pick = (0..4).filter(|&i| counts.len() > 1 && consistent(i)).fold(None, |b: Option<usize>, i| match b {
        Some(b) if header[b] >= header[i] => Some(b),
        _ => Some(i),
    });
    // Otherwise (a header alone, or ragged rows): the comma if the header has one, else the most
    // common.
    let pick = pick.unwrap_or_else(|| if header[0] > 0 { 0 } else { (0..4).fold(0, |b, i| if header[i] > header[b] { i } else { b }) });
    seps.get(pick).copied().unwrap_or(b',')
}

/// Finds a complete X/Y pair, falling back to planar aliases.
fn found_non_geographic_xy(headers: &[String]) -> Option<(usize, usize)> {
    let find = |name: &str| headers.iter().position(|h| h.trim().eq_ignore_ascii_case(name));
    let alias = |names: &[&str]| headers.iter().position(|h| names.iter().any(|name| h.trim().eq_ignore_ascii_case(name)));
    find("x").zip(find("y")).or_else(|| alias(X_NAMES).zip(alias(Y_NAMES))).or_else(|| found_planar_xy(headers))
}

/// A projected system prefers explicitly planar names over longitude/latitude, regardless of
/// header order. With no planar pair, retain the ordinary named-pair fallback.
fn found_projected_xy(headers: &[String]) -> Option<(usize, usize)> {
    found_planar_xy(headers).or_else(|| found_geographic_xy(headers))
}

/// Finds all distinct complete coordinate pairs in `headers` other than `picked` so the import
/// notice names every candidate pair that was not chosen (#2643).
fn inferred_other_xy_pairs(headers: &[String], picked: (usize, usize)) -> Vec<(usize, usize)> {
    let find = |name: &str| headers.iter().position(|h| h.trim().eq_ignore_ascii_case(name));
    let alias = |names: &[&str]| headers.iter().position(|h| names.iter().any(|name| h.trim().eq_ignore_ascii_case(name)));
    let exact_xy = find("x").zip(find("y"));
    let mut others = Vec::new();
    let mut push_pair = |pair: (usize, usize)| {
        if pair != picked && !others.contains(&pair) {
            others.push(pair);
        }
    };
    if let Some(geo) = found_geographic_xy(headers) {
        push_pair(geo);
    }
    if let Some(xy) = exact_xy {
        push_pair(xy);
    }
    let mut any_alias = false;
    for (&xn, &yn) in X_NAMES.iter().zip(Y_NAMES.iter()) {
        if let Some(pair) = find(xn).zip(find(yn)) {
            any_alias = true;
            push_pair(pair);
        }
    }
    if !any_alias && let Some(pair) = alias(X_NAMES).zip(alias(Y_NAMES)) {
        any_alias = true;
        push_pair(pair);
    }
    if exact_xy.is_none()
        && !any_alias
        && let Some(pair) = found_planar_xy(headers)
    {
        push_pair(pair);
    }
    others
}

/// Finds both axes among planar aliases and generic X/Y names.
fn found_planar_xy(headers: &[String]) -> Option<(usize, usize)> {
    let find = |names: &[&str], generic: &str| {
        headers.iter().position(|h| {
            let name = h.trim().to_ascii_lowercase();
            name == generic || names.contains(&name.as_str())
        })
    };
    find(X_NAMES, "x").zip(find(Y_NAMES, "y"))
}

/// A header as longitude and latitude names are looked up ([`folded`]), with a note in brackets
/// at its end set aside (`經度(X)`, `Longitude (WGS84)`, `緯度（度）`, `lat [deg]`).
fn geographic_key(header: &str) -> String {
    let folded = folded(header);
    let mut name = folded.as_str();
    for (open, close) in [('(', ')'), ('（', '）'), ('[', ']')] {
        if let Some(rest) = name.strip_suffix(close)
            && let Some(at) = rest.rfind(open)
            && let Some(head) = rest.get(..at).map(str::trim_end)
            && !head.is_empty()
        {
            name = head;
            break;
        }
    }
    name.to_string()
}

/// A header as it is compared with longitude and latitude names: trimmed, in Unicode's composed
/// form (a name whose accents a file saved as separate marks, as some Macs save Vietnamese, reads
/// as one typed with them), lower-cased in any script.
fn folded(header: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    header.trim().nfc().collect::<String>().to_lowercase()
}

/// Whether a header is, as written, a longitude word that also means length ([`AMBIGUOUS_LON`]).
fn ambiguous_lon(header: &str) -> bool {
    let name = folded(header);
    AMBIGUOUS_LON.iter().any(|(word, _)| *word == name)
}

/// How well a header names longitude (`lat`: latitude), best first: an English name as written
/// (0), a published misspelling as written (1), either with a note in brackets set aside (2, 3),
/// a name in another language as written (4), then one with a note set aside (5); its words may
/// be joined by `_`. `None`: not a name of it. So `Longitude` wins over `Longitude (DMS)`, and
/// `經度` over `經度(DMS)`, wherever they stand.
fn geographic_tier(header: &str, lat: bool) -> Option<usize> {
    let exact = folded(header);
    let key = geographic_key(header);
    let (names, aliases, world) = if lat { (LAT_NAMES, LAT_ALIASES, LAT_WORLD) } else { (LON_NAMES, LON_ALIASES, LON_WORLD) };
    let in_world = |k: &str| world.contains(&k) || world.contains(&k.replace('_', " ").as_str());
    // A word that also means length counts only as written ([`AMBIGUOUS_LON`]).
    let ambiguous = AMBIGUOUS_LON.iter().any(|(w, _)| *w == key);
    let hits = [
        names.contains(&exact.as_str()),
        aliases.contains(&exact.as_str()),
        names.contains(&key.as_str()),
        aliases.contains(&key.as_str()),
        in_world(&exact),
        !ambiguous && in_world(&key),
    ];
    hits.iter().position(|hit| *hit)
}

/// A complete longitude/latitude pair: for each, the first column of the best tier of names
/// that has one ([`geographic_tier`]). A longitude that also means length ([`AMBIGUOUS_LON`])
/// is taken only when there is no other, beside its own language's latitude (with or without a
/// note), whatever other latitude the file has.
fn found_geographic_xy(headers: &[String]) -> Option<(usize, usize)> {
    let best = |lat: bool, keep: &dyn Fn(&str) -> bool| {
        headers
            .iter()
            .enumerate()
            .filter_map(|(i, h)| geographic_tier(h, lat).filter(|_| keep(h)).map(|tier| (i, tier)))
            .min_by_key(|&(_, tier)| tier)
            .map(|(i, _)| i)
    };
    let lat = best(true, &|_| true);
    if let (Some(lon), Some(lat)) = (best(false, &|h| !ambiguous_lon(h)), lat) {
        return Some((lon, lat));
    }
    AMBIGUOUS_LON.iter().find_map(|(word, partner)| {
        let lon = headers.iter().position(|h| folded(h) == *word)?;
        // Its latitude as written first, then one with a note.
        let lat =
            headers.iter().position(|h| folded(h) == *partner).or_else(|| headers.iter().position(|h| geographic_key(h) == *partner))?;
        Some((lon, lat))
    })
}

const UNMATCHED_COORDINATES_PREFIX: &str = "Opened as a table. No matching coordinate pair among ";
const UNMATCHED_COORDINATES_SUFFIX: &str = ". Choose x and y to import points.";

/// Measures the candidate list without storing an index or allocating the note.
fn unmatched_coordinate_names(headers: &[String]) -> Option<(usize, impl Iterator<Item = &str>)> {
    let candidates = || {
        headers.iter().map(|h| h.trim()).filter_map(|header| {
            let is = |name| header.eq_ignore_ascii_case(name);
            // A word that also means length isn't named on its own.
            let x = is("x") || X_NAMES.iter().copied().any(is) || (geographic_tier(header, false).is_some() && !ambiguous_lon(header));
            let y = is("y") || Y_NAMES.iter().copied().any(is) || geographic_tier(header, true).is_some();
            (x || y).then_some((header, x, y))
        })
    };
    let mut has_x = false;
    let mut has_y = false;
    let bytes = header_list_len(candidates().map(|(header, x, y)| {
        has_x |= x;
        has_y |= y;
        header
    }));
    (has_x && has_y).then(|| (bytes, candidates().map(|(header, _, _)| header)))
}

fn header_list_len<'a>(names: impl Iterator<Item = &'a str>) -> usize {
    names.enumerate().fold(0usize, |n, (i, name)| n.saturating_add(name.len()).saturating_add(2 * usize::from(i != 0)))
}

fn try_header_list<'a>(prefix: &str, names: impl Iterator<Item = &'a str>, suffix: &str, bytes: usize) -> Result<String> {
    let mut text = String::new();
    text.try_reserve_exact(bytes).map_err(|_| DataError::Format("not enough memory to report the delimited field names".into()))?;
    text.push_str(prefix);
    for (i, name) in names.enumerate() {
        if i != 0 {
            text.push_str(", ");
        }
        text.push_str(name);
    }
    text.push_str(suffix);
    Ok(text)
}

/// Whether a position can be counted as evidence for inferring geographic coordinate columns.
fn usable_degree_point(p: Coord) -> bool {
    p.x.abs() <= 180.0 && p.y.abs() <= 90.0 && (p.x != 0.0 || p.y != 0.0)
}

/// Compares complete pairs by usable degree positions regardless of header order, preferring
/// longitude/latitude on a tie. With no usable positions, retains finite X/Y for the import notices.
/// Explicit columns and projected systems bypass this inference.
fn found_xy_in_rows(headers: &[String], rows: &[impl TextRow]) -> Result<Option<(usize, usize)>> {
    let Some(xy) = found_non_geographic_xy(headers) else { return Ok(found_geographic_xy(headers)) };
    let Some(geographic) = found_geographic_xy(headers) else { return Ok(Some(xy)) };
    let (mut xy_usable, mut geographic_usable) = (0usize, 0usize);
    let mut xy_finite = false;
    for row in rows {
        crate::progress::check()?;
        let point = |(x, y): (usize, usize)| {
            let x = row.cell(x)?.trim().parse::<f64>().ok()?;
            let y = row.cell(y)?.trim().parse::<f64>().ok()?;
            let p = Coord::new(x, y);
            p.is_finite().then_some(p)
        };
        let xy_point = point(xy);
        xy_finite |= xy_point.is_some();
        xy_usable += usize::from(xy_point.is_some_and(usable_degree_point));
        geographic_usable += usize::from(point(geographic).is_some_and(usable_degree_point));
    }
    let prefer_geographic = geographic_usable >= xy_usable && (geographic_usable > 0 || !xy_finite);
    Ok(Some(if prefer_geographic { geographic } else { xy }))
}

/// A WKT column found: one named like geometry whose first value reads as WKT.
fn found_wkt(headers: &[String], rows: &[impl TextRow], budget: Option<&CsvReadBudget<'_>>) -> Result<Option<usize>> {
    // The name first: looking for a column's first value costs a pass over the rows.
    for (i, header) in headers.iter().enumerate() {
        if !WKT_NAMES.iter().any(|name| header.trim().eq_ignore_ascii_case(name)) {
            continue;
        }
        if let Some(first) = rows.iter().filter_map(|r| r.cell(i)).map(str::trim).find(|s| !s.is_empty())
            && csv_parse_wkt(first, budget, 0)?.is_some()
        {
            return Ok(Some(i));
        }
    }
    Ok(None)
}

/// The columns of delimited text or a sheet, and those its geometry is read from when none are
/// given (see [`read_csv_with`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Columns {
    pub names: Vec<String>,
    pub x: Option<String>,
    pub y: Option<String>,
    pub wkt: Option<String>,
    /// The field separator (delimited text only).
    pub delimiter: Option<u8>,
}

/// The rows [`csv_columns`] samples for coordinate ranges and a WKT column's first value.
const COLUMN_SAMPLE_ROWS: usize = 1000;

/// The columns of rows under a header row, as [`read_rows`] would find them with `crs`.
pub(crate) fn columns_of(headers: &[String], rows: &[Vec<String>], crs: Option<Crs>) -> Result<Columns> {
    columns_of_with_budget(headers, rows, crs, None)
}

fn columns_of_with_budget(
    headers: &[String],
    rows: &[Vec<String>],
    crs: Option<Crs>,
    budget: Option<&CsvReadBudget<'_>>,
) -> Result<Columns> {
    let xy = if crs.is_none_or(Crs::is_geographic) { found_xy_in_rows(headers, rows)? } else { found_projected_xy(headers) };
    let wkt = if xy.is_some() { None } else { found_wkt(headers, rows, budget)? };
    let name = |i: usize| headers.get(i).map(|h| h.trim().to_string());
    Ok(Columns {
        names: headers.iter().map(|h| h.trim().to_string()).collect(),
        x: xy.and_then(|(x, _)| name(x)),
        y: xy.and_then(|(_, y)| name(y)),
        wkt: wkt.and_then(name),
        delimiter: None,
    })
}

/// The columns of delimited text (split at `delimiter`, or the one found), without reading all
/// of it: coordinate ranges and a WKT column's first value are checked within
/// the first [`COLUMN_SAMPLE_ROWS`] rows only. A projected `crs` prefers planar x/y or
/// easting/northing names over longitude/latitude, without inspecting coordinate ranges.
pub fn csv_columns(text: &str, delimiter: Option<u8>, crs: Option<Crs>) -> Result<Columns> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let delimiter = delimiter.unwrap_or_else(|| sniff_delimiter(text));
    let mut rdr = csv::ReaderBuilder::new().flexible(true).delimiter(delimiter).from_reader(text.as_bytes());
    let headers: Vec<String> = rdr.headers().map_err(|e| DataError::Format(format!("CSV: {e}")))?.iter().map(|s| s.to_string()).collect();
    let rows: Vec<Vec<String>> =
        rdr.records().flatten().take(COLUMN_SAMPLE_ROWS).map(|r| r.iter().map(|s| s.to_string()).collect()).collect();
    drop(rdr);
    let strings = |items: &Vec<String>| {
        items.iter().fold(allocation_block(items.capacity().saturating_mul(size_of::<String>())), |n, item| {
            n.saturating_add(allocation_block(item.capacity()))
        })
    };
    let scratch = rows
        .iter()
        .fold(strings(&headers).saturating_add(allocation_block(rows.capacity().saturating_mul(size_of::<Vec<String>>()))), |n, row| {
            n.saturating_add(strings(row))
        });
    let mut left = csv_memory_budget();
    let budget = CsvReadBudget { left: &mut left, scratch };
    Ok(Columns { delimiter: Some(delimiter), ..columns_of_with_budget(&headers, &rows, crs, Some(&budget))? })
}

/// The text of a delimited file from its bytes, and the note to report when it wasn't UTF-8.
/// UTF-8 is read as it is. A UTF-16 byte-order mark (Excel's "Unicode text") is read as UTF-16.
/// Other bytes are read as Windows-1252, the code page most Latin-1 files use: Latin-1's
/// characters, plus quotes and dashes in 0x80–0x9F. Many public sources still publish CSV in it
/// (Brazil's DATASUS, INEP and TSE among them). Bytes with a NUL in them aren't text.
pub fn delimited_text<'a>(file_name: &str, bytes: &'a [u8]) -> Result<(std::borrow::Cow<'a, str>, Option<String>)> {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Ok((text.into(), None));
    }
    if let Some((enc, _)) = encoding_rs::Encoding::for_bom(bytes).filter(|(enc, _)| *enc != encoding_rs::UTF_8) {
        let (text, malformed) = enc.decode_with_bom_removal(bytes);
        let mut note = format!("{file_name} was read as {} text", enc.name());
        if malformed {
            note.push_str("; bytes that weren't valid in it became the replacement character (U+FFFD)");
        }
        return Ok((text, Some(note)));
    }
    if bytes.contains(&0) {
        return Err(DataError::Format(format!("{file_name} is not text")));
    }
    // A UTF-8 byte-order mark before a stray Latin-1 byte (Excel's "CSV UTF-8" edited elsewhere)
    // would become "ï»¿" at the start of the first header.
    let (text, _) = encoding_rs::WINDOWS_1252.decode_without_bom_handling(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes));
    Ok((text, Some(format!("{file_name} isn't UTF-8 text: it was read as Windows-1252 (Latin-1)"))))
}

/// UTF-16 text from its bytes (big-endian when `big_endian`, without a byte-order mark), and how
/// many characters couldn't be read: a lone surrogate, each the replacement character (U+FFFD),
/// and an odd last byte, left out.
pub(crate) fn utf16_text(bytes: &[u8], big_endian: bool) -> (String, usize) {
    let (pairs, odd) = bytes.as_chunks::<2>();
    let units = pairs.iter().map(|&p| if big_endian { u16::from_be_bytes(p) } else { u16::from_le_bytes(p) });
    let mut bad = odd.len();
    let text: String = char::decode_utf16(units)
        .map(|c| {
            c.unwrap_or_else(|_| {
                bad += 1;
                char::REPLACEMENT_CHARACTER
            })
        })
        .collect();
    (text, bad)
}

/// Whether a name is gzip-compressed delimited text, rather than an arbitrary gzip archive.
pub fn is_gzip_text_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".gz") && is_delimited_name(&lower)
}

/// Whether a name is delimited text, including gzip-compressed CSV, TSV, TXT and DAT.
pub fn is_delimited_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let plain = lower.strip_suffix(".gz").unwrap_or(&lower);
    [".csv", ".tsv", ".txt", ".dat"].iter().any(|ext| plain.ends_with(ext))
}

/// A gzip decoder with a limit on expanded bytes. The limit is checked while reading, rather
/// than trusting a gzip trailer's 32-bit size; concatenated members share the same budget.
struct GzipText<R: std::io::Read> {
    decoder: flate2::read::MultiGzDecoder<R>,
    left: u64,
    /// The limit it started with, for the refusal.
    limit: u64,
}

impl<R: std::io::Read> GzipText<R> {
    /// Starts a streaming decode; callers still check cancellation at record boundaries.
    fn new(reader: R) -> Self {
        let limit = max_bytes();
        Self { decoder: flate2::read::MultiGzDecoder::new(reader), left: limit, limit }
    }
}

impl<R: std::io::Read> std::io::Read for GzipText<R> {
    /// Reads at most the remaining budget plus one byte, refusing expansion past the limit.
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        crate::progress::check().map_err(std::io::Error::other)?;
        let size = buf.len().min(usize::try_from(self.left.saturating_add(1)).unwrap_or(usize::MAX));
        let n = self.decoder.read(buf.get_mut(..size).unwrap_or_default())?;
        if n as u64 > self.left {
            // At least this much expanded: what was read before and this read.
            let expanded = (self.limit - self.left).saturating_add(n as u64);
            return Err(std::io::Error::other(format!(
                "expanded to more than the limit, at least {}: {}",
                size_said(expanded, true),
                too_large_said(expanded, self.limit)
            )));
        }
        self.left -= n as u64;
        Ok(n)
    }
}

/// The first `limit` expanded bytes, for the column picker. It deliberately stops at the
/// prefix; adding the file later validates its complete gzip stream and checksum.
pub fn gzip_text_prefix(reader: impl std::io::Read, limit: usize) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    let result = GzipText::new(reader).take(limit.min(usize::try_from(max_bytes()).unwrap_or(usize::MAX)) as u64).read_to_end(&mut bytes);
    crate::progress::check()?;
    result.map_err(|e| DataError::Format(format!("gzip delimited text: {e}")))?;
    Ok(bytes)
}

/// Reads UTF-8 gzip-compressed delimited text, streaming records without holding the whole
/// expanded file. Other encodings can be decompressed and added as .txt.
pub fn read_gzip_text(reader: impl std::io::Read, file_name: &str, opts: &CsvOptions) -> Result<(Dataset, ReadReport)> {
    read_gzip_text_budget(reader, file_name, opts, &mut csv_memory_budget())
}

/// Appends up to `limit` sample bytes, optionally stopping at the next newline. Check the
/// prefix allocation before each growth, while both its old and new buffers may be live.
fn extend_gzip_prefix(
    reader: &mut impl std::io::BufRead,
    prefix: &mut Vec<u8>,
    limit: usize,
    finish_line: bool,
    allowance: usize,
) -> std::io::Result<usize> {
    let mut read = 0;
    while read < limit {
        let bytes = match reader.fill_buf() {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        let bytes = bytes.get(..bytes.len().min(limit - read)).unwrap_or_default();
        if bytes.is_empty() {
            break;
        }
        let newline = finish_line.then(|| bytes.iter().position(|&b| b == b'\n')).flatten();
        let count = newline.map_or(bytes.len(), |i| i + 1);
        let wanted = prefix.len().saturating_add(count);
        let capacity = prefix.capacity();
        if wanted > capacity {
            let peak = |n| GZIP_DECODE_BYTES.saturating_add(allocation_block(capacity)).saturating_add(allocation_block(n));
            let grown = capacity.saturating_mul(2).max(wanted);
            let target = if peak(grown) <= allowance { grown } else { wanted };
            if peak(target) > allowance {
                return Err(std::io::Error::other(csv_budget_error(allowance)));
            }
            prefix.try_reserve_exact(target - prefix.len()).map_err(std::io::Error::other)?;
        }
        prefix.extend_from_slice(bytes.get(..count).unwrap_or_default());
        reader.consume(count);
        read += count;
        if newline.is_some() {
            break;
        }
    }
    Ok(read)
}

// Inflate state and buffered compressed and decompressed input.
const GZIP_DECODE_BYTES: usize = 128 << 10;

/// Reads a gzip member against the remaining retained-table allowance shared by its archive.
fn read_gzip_text_budget(
    reader: impl std::io::Read,
    file_name: &str,
    opts: &CsvOptions,
    budget: &mut usize,
) -> Result<(Dataset, ReadReport)> {
    use std::io::Read;
    if !is_gzip_text_name(file_name) {
        return Err(DataError::Unsupported(format!("{file_name}: decompress it first, then add the supported file inside")));
    }
    let allowance = *budget;
    if GZIP_DECODE_BYTES > allowance {
        return Err(csv_budget_error(allowance));
    }
    let mut decoder = std::io::BufReader::new(GzipText::new(reader));
    let mut prefix = Vec::new();
    let result = (|| -> std::io::Result<()> {
        // With an explicit delimiter, look ahead only far enough to recognise the UTF-8 BOM.
        let sample_bytes = if opts.delimiter.is_some() { 3 } else { 64 << 10 };
        extend_gzip_prefix(&mut decoder, &mut prefix, sample_bytes, false, allowance)?;
        if opts.delimiter.is_none() {
            // The existing sniffer compares physical lines. Finish its sampled line and include
            // a data line even when the header or first row exceeds the usual prefix size.
            if prefix.last().is_some_and(|c| *c != b'\n') {
                extend_gzip_prefix(&mut decoder, &mut prefix, usize::MAX, true, allowance)?;
            }
            let mut lines = prefix.split(|b| *b == b'\n').filter(|line| !line.iter().all(u8::is_ascii_whitespace)).count();
            while lines < 2 {
                let start = prefix.len();
                if extend_gzip_prefix(&mut decoder, &mut prefix, usize::MAX, true, allowance)? == 0 {
                    break;
                }
                if prefix.get(start..).is_some_and(|line| !line.iter().all(u8::is_ascii_whitespace)) {
                    lines += 1;
                }
                crate::progress::check().map_err(std::io::Error::other)?;
            }
        }
        Ok(())
    })();
    crate::progress::check()?;
    result.map_err(|e| DataError::Format(format!("{file_name}: gzip: {e}")))?;
    if prefix.starts_with(b"\xEF\xBB\xBF") {
        prefix.drain(..3);
    }
    let decode_bytes = allocation_block(prefix.capacity()).saturating_add(GZIP_DECODE_BYTES);
    let delimiter = if let Some(delimiter) = opts.delimiter {
        delimiter
    } else {
        // A lossy UTF-8 preview can allocate up to three output bytes per input byte. Its
        // string grows geometrically, so reserve for the transient old and new allocations.
        if std::str::from_utf8(&prefix).is_err()
            && decode_bytes.saturating_add(allocation_block(prefix.len().saturating_mul(9))) > allowance
        {
            return Err(csv_budget_error(allowance));
        }
        sniff_delimiter(&String::from_utf8_lossy(&prefix))
    };
    let plain = file_name.get(..file_name.len().saturating_sub(3)).unwrap_or(file_name);
    let name = Path::new(plain).file_stem().and_then(|n| n.to_str()).unwrap_or("table");
    // The prefix stays with the reader, beside the inflate state and buffered input.
    let mut rdr = csv::ReaderBuilder::new().flexible(true).delimiter(delimiter).from_reader(std::io::Cursor::new(prefix).chain(decoder));
    // The sample can end inside a record. Parse the complete header from the stream before
    // deciding whether an ambiguous DAT is delimited text.
    if plain.to_ascii_lowercase().ends_with(".dat") && opts.delimiter.is_none() {
        let headers = rdr.headers();
        crate::progress::check()?;
        let headers = headers.map_err(|e| DataError::Format(format!("{file_name}: {e}")))?;
        if headers.len() < 2 || headers.iter().any(|h| h.chars().any(char::is_control)) {
            return Err(DataError::Format(format!(
                "{file_name}: not recognised as delimited text; give a delimiter, or decompress and rename to .txt"
            )));
        }
    }
    // The encoding hint only on text that isn't UTF-8 (told by the reader), not past the size
    // limit or the memory budget.
    let result = read_csv_records(rdr, name, opts, budget, decode_bytes, Some("; if not UTF-8, decompress and add as .txt"));
    crate::progress::check()?;
    let (mut dataset, report) = result.map_err(|e| DataError::Format(format!("{file_name}: {e}")))?;
    dataset.source = Some(file_name.to_string());
    Ok((dataset, report))
}

/// Estimated memory for CSV inference and the retained table: a quarter
/// of physical memory, between 256 MiB (also the browser limit) and 4 GiB.
/// Less once RustGIS holds more than half the memory, never below the floor ([`crate::memory::planned`], #2431).
fn csv_memory_budget() -> usize {
    let ceiling = usize::try_from(4u64 << 30).unwrap_or(usize::MAX);
    crate::memory::planned(256 << 20, ceiling, 1)
}

/// A row of text before its column types and geometry have been resolved.
trait TextRow {
    fn cell(&self, index: usize) -> Option<&str>;
    fn len(&self) -> usize;
    fn heap_bytes(&self) -> usize {
        0
    }
}

impl TextRow for Vec<String> {
    fn cell(&self, index: usize) -> Option<&str> {
        self.get(index).map(String::as_str)
    }

    fn len(&self) -> usize {
        Vec::len(self)
    }
}

/// One buffer of decoded UTF-8 per record, with field offsets. Even a reader that
/// cannot rewind, such as gzip, can infer types without allocating a string per cell.
struct CsvRow {
    text: String,
    ends: Vec<usize>,
}

impl TextRow for CsvRow {
    fn cell(&self, index: usize) -> Option<&str> {
        let end = *self.ends.get(index)?;
        let start = index.checked_sub(1).and_then(|i| self.ends.get(i)).copied().unwrap_or(0);
        self.text.get(start..end)
    }

    fn len(&self) -> usize {
        self.ends.len()
    }

    fn heap_bytes(&self) -> usize {
        csv_row_bytes(self.text.capacity(), self.ends.capacity())
    }
}

fn csv_row_bytes(bytes: usize, cells: usize) -> usize {
    allocation_block(bytes).saturating_add(allocation_block(cells.saturating_mul(size_of::<usize>())))
}

/// Copies reader text with a fallible allocation.
fn copy_read_text(text: &str) -> std::result::Result<String, std::collections::TryReserveError> {
    let mut owned = String::new();
    owned.try_reserve_exact(text.len())?;
    owned.push_str(text);
    Ok(owned)
}

fn csv_budget_error(allowance: usize) -> DataError {
    DataError::Format(format!("CSV retained table exceeds the {allowance}-byte remaining memory budget; import a smaller file"))
}

/// Collects compact inference records and then consumes them as columns are filled,
/// charging both the unfinished input and the installed output while they overlap.
fn read_csv_records(
    mut reader: csv::Reader<impl std::io::Read>,
    name: &str,
    opts: &CsvOptions,
    budget: &mut usize,
    decode_bytes: usize,
    utf8_hint: Option<&str>,
) -> Result<(Dataset, ReadReport)> {
    let refused = |e: csv::Error| {
        let hint = if matches!(e.kind(), csv::ErrorKind::Utf8 { .. }) { utf8_hint.unwrap_or("") } else { "" };
        DataError::Format(format!("CSV: {e}{hint}"))
    };
    let allowance = *budget;
    let too_large = || csv_budget_error(allowance);
    let header = reader.headers().map_err(refused)?;
    let header_bytes = header
        .iter()
        .fold(allocation_block(header.len().saturating_mul(size_of::<String>())), |n, text| n.saturating_add(allocation_block(text.len())));
    let record_bytes = |text: usize, cells: usize| csv_row_bytes(text.saturating_mul(2).max(4), cells.saturating_mul(2).max(4));
    let header_peak = header_bytes
        .saturating_add(record_bytes(header.as_slice().len(), header.len()).saturating_mul(2))
        .saturating_add(decode_bytes)
        .saturating_add(8 << 10); // csv reader's input buffer
    if header_peak > allowance {
        return Err(too_large());
    }
    let no_memory = |_| DataError::Format("not enough memory for the CSV header".into());
    let mut headers = Vec::new();
    headers.try_reserve_exact(header.len()).map_err(no_memory)?;
    for text in header {
        headers.push(copy_read_text(text).map_err(no_memory)?);
    }
    let mut malformed = 0;
    let mut rows: Vec<CsvRow> = Vec::new();
    let mut raw_bytes = 0usize;
    let mut record = csv::StringRecord::new();
    let (mut max_text, mut max_cells) = (0usize, 0usize);
    loop {
        let read = reader.read_record(&mut record);
        if !matches!(read, Ok(false)) {
            crate::progress::check()?;
        }
        match read {
            Ok(false) => break,
            Ok(true) => {}
            Err(e) if e.is_io_error() || matches!(e.kind(), csv::ErrorKind::Utf8 { .. }) => return Err(refused(e)),
            Err(_) => {
                malformed += 1;
                continue;
            }
        }
        let text = record.as_slice();
        max_text = max_text.max(text.len());
        max_cells = max_cells.max(record.len());
        let capacity = rows.capacity();
        let growing = rows.len() == capacity;
        let wanted = if growing { capacity.saturating_mul(2).max(4) } else { capacity };
        let index = |n: usize| allocation_block(n.saturating_mul(size_of::<CsvRow>()));
        raw_bytes = raw_bytes.saturating_add(csv_row_bytes(text.len(), record.len()));
        let peak = header_peak
            .saturating_add(record_bytes(max_text, max_cells))
            .saturating_add(raw_bytes)
            .saturating_add(index(wanted))
            .saturating_add(if growing { index(capacity) } else { 0 });
        if peak > allowance {
            return Err(too_large());
        }
        let no_memory = |_| DataError::Format("not enough memory for CSV inference records".into());
        if growing {
            rows.try_reserve_exact(wanted - capacity).map_err(no_memory)?;
        }
        let mut saved = String::new();
        let mut ends = Vec::new();
        saved.try_reserve_exact(text.len()).map_err(no_memory)?;
        ends.try_reserve_exact(record.len()).map_err(no_memory)?;
        saved.push_str(text);
        let mut end = 0;
        for cell in &record {
            end += cell.len();
            ends.push(end);
        }
        rows.push(CsvRow { text: saved, ends });
    }
    drop(record);
    drop(reader);
    let scratch =
        raw_bytes.saturating_add(header_bytes).saturating_add(allocation_block(rows.capacity().saturating_mul(size_of::<CsvRow>())));
    read_text_rows(&headers, rows, malformed, name, opts, None, Some(CsvReadBudget { left: budget, scratch }))
}

/// Reads delimited text with explicit columns/separator, including gzip. Uncompressed text
/// uses [`delimited_text`]'s encoding detection. A DAT needs a delimiter or recognisable rows.
pub fn read_delimited_bytes(file_name: &str, bytes: &[u8], opts: &CsvOptions) -> Result<(Dataset, ReadReport)> {
    read_delimited_bytes_budget(file_name, bytes, opts, &mut csv_memory_budget())
}

/// Reads an archive member without resetting the retained-table allowance.
fn read_delimited_bytes_budget(file_name: &str, bytes: &[u8], opts: &CsvOptions, budget: &mut usize) -> Result<(Dataset, ReadReport)> {
    let max = max_bytes();
    if bytes.len() as u64 > max {
        return Err(DataError::Format(file_too_large(file_name, bytes.len() as u64, max)));
    }
    if is_gzip_text_name(file_name) {
        return read_gzip_text_budget(bytes, file_name, opts, budget);
    }
    let (text, note) = delimited_text(file_name, bytes)?;
    if file_name.to_ascii_lowercase().ends_with(".dat") && opts.delimiter.is_none() && delimited_table_columns(&text) < 2 {
        return Err(DataError::Format(format!(
            "{file_name}: not recognised as delimited text; give a delimiter, or rename to .txt to read it as a table"
        )));
    }
    let name = Path::new(file_name).file_stem().and_then(|n| n.to_str()).unwrap_or("table");
    let (mut ds, mut report) = read_csv_with_budget(text, name, opts, budget)?;
    ds.source = Some(file_name.to_string());
    report.messages.extend(note);
    Ok((ds, report))
}

/// Reads CSV; columns named like longitude/latitude become point geometry.
pub fn read_csv(text: &str, name: &str) -> Result<(Dataset, ReadReport)> {
    read_csv_with(text, name, &CsvOptions::default())
}

/// Reads delimited text: points from x/y columns (longitude/latitude unless `crs` says
/// otherwise), or geometry from a WKT column; without either it is a table.
pub fn read_csv_with(text: &str, name: &str, opts: &CsvOptions) -> Result<(Dataset, ReadReport)> {
    read_csv_with_budget(Cow::Borrowed(text), name, opts, &mut csv_memory_budget())
}

/// Parses a text member using the same retained-table accounting as streamed gzip records.
fn read_csv_with_budget(text: Cow<'_, str>, name: &str, opts: &CsvOptions, budget: &mut usize) -> Result<(Dataset, ReadReport)> {
    let decoded = match &text {
        Cow::Borrowed(_) => 0,
        Cow::Owned(decoded) => allocation_block(decoded.capacity()),
    };
    // Spreadsheet exports often start with a byte-order mark, which would hide the first header.
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let delimiter = opts.delimiter.unwrap_or_else(|| sniff_delimiter(text));
    let rdr = csv::ReaderBuilder::new().flexible(true).delimiter(delimiter).from_reader(text.as_bytes());
    let allowance = *budget;
    let mut left = allowance.checked_sub(decoded).ok_or_else(|| csv_budget_error(allowance))?;
    let result = read_csv_records(rdr, name, opts, &mut left, 0, None)?;
    *budget = left + decoded;
    Ok(result)
}

/// What a workbook knows of a sheet's columns beyond their text, by column ([`read_rows`]).
#[derive(Clone, Copy)]
pub(crate) struct Workbook<'a> {
    /// The type its cells give a column, which overrides text inference.
    pub types: &'a [Option<FieldType>],
    /// Date cells of a day that never was (serial 60), read as empty.
    pub phantom_dates: &'a [usize],
    /// Serial date-times that held more than the microsecond, rounded to it.
    pub rounded_dates: &'a [usize],
}

/// Rows of text cells under a header row (delimited text, a spreadsheet's sheet) as a dataset, as
/// [`read_csv_with`] describes; `malformed` rows were already passed over. A workbook gives its
/// cell types, which may override text inference by source column, and the dates it already read
/// as empty (the cells counted for each source column), before removing the geometry column.
pub(crate) fn read_rows(
    headers: &[String],
    rows: &[Vec<String>],
    malformed: usize,
    name: &str,
    opts: &CsvOptions,
    workbook: Option<Workbook<'_>>,
) -> Result<(Dataset, ReadReport)> {
    read_text_rows(headers, rows, malformed, name, opts, workbook, None)
}

struct CsvReadBudget<'a> {
    left: &'a mut usize,
    scratch: usize,
}

fn csv_parse_wkt(text: &str, budget: Option<&CsvReadBudget<'_>>, beside: usize) -> Result<Option<crate::interop::WktRead>> {
    match crate::interop::parse_wkt_checked(text, |bytes| {
        if let Some(budget) = budget
            && budget.scratch.saturating_add(beside).saturating_add(bytes) > *budget.left
        {
            return Err(csv_budget_error(*budget.left));
        }
        Ok(())
    }) {
        Ok(parsed) => Ok(Some(parsed)),
        Err(crate::interop::WktError::Invalid(_)) => Ok(None),
        Err(crate::interop::WktError::Workspace(error)) => Err(error),
    }
}

const CSV_LOSS_COUNTS: usize = 4;

/// CSV and gzip CSV share this width check. The copied headers, compact inference text and
/// cell ends are already charged as scratch. Plan the inferred fields and names, decoded
/// values, unread-date, null-marker, whitespace and rounding counters, candidate-name note,
/// and the builder's column pointers, shared headers and value buffers before allocating
/// them. Inference uses iterators and loss notes name at most five fields, so neither needs a
/// second column index. Each subsequent part checks its own growth before reserving storage.
fn preflight_csv_columns<'a>(
    budget: &CsvReadBudget<'_>,
    width: usize,
    names: impl Iterator<Item = &'a str>,
    name: &str,
    coordinate_note_bytes: usize,
    first_row: Option<usize>,
) -> Result<usize> {
    let arrays = allocation_block(width.saturating_mul(size_of::<Field>())).saturating_add(allocation_block(name.len()));
    let schema = names.fold(arrays, |n, h| n.saturating_add(allocation_block(h.len())));
    let mut fixed = schema.saturating_add(coordinate_note_bytes);
    if first_row.is_some() {
        fixed = fixed.saturating_add(CSV_LOSS_COUNTS.saturating_mul(allocation_block(width.saturating_mul(size_of::<usize>()))));
    }
    let inference = fixed.saturating_add(budget.scratch).saturating_add(ReadBuilder::empty_bytes());
    let peak = first_row.map_or(inference, |input| {
        let attrs = allocation_block(width.saturating_mul(size_of::<Value>()));
        let conversion = inference.saturating_add(attrs);
        let install = fixed
            .saturating_add(budget.scratch.saturating_sub(input))
            .saturating_add(attrs)
            .saturating_add(ReadBuilder::first_part_bytes(width));
        conversion.max(install)
    });
    if peak > *budget.left {
        return Err(csv_budget_error(*budget.left));
    }
    Ok(fixed)
}

fn read_schema_bytes(ds: &Dataset) -> usize {
    ds.fields.iter().fold(
        allocation_block(ds.fields.capacity().saturating_mul(size_of::<Field>())).saturating_add(allocation_block(ds.name.capacity())),
        |n, field| n.saturating_add(allocation_block(field.name.capacity())),
    )
}

fn read_text_rows<R: TextRow, Rows>(
    headers: &[String],
    text_rows: Rows,
    malformed: usize,
    name: &str,
    opts: &CsvOptions,
    workbook: Option<Workbook<'_>>,
    mut csv_budget: Option<CsvReadBudget<'_>>,
) -> Result<(Dataset, ReadReport)>
where
    Rows: AsRef<[R]> + IntoIterator,
    Rows::Item: std::borrow::Borrow<R>,
{
    use std::borrow::Borrow;

    let rows = text_rows.as_ref();
    let types = workbook.map(|wb| wb.types);
    let position = |n: &str| headers.iter().position(|h| h.trim().eq_ignore_ascii_case(n));
    let named = |n: &Option<String>, what: &str| -> Result<Option<usize>> {
        match n.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            Some(n) => {
                if let Some(i) = position(n) {
                    return Ok(Some(i));
                }
                let prefix = format!("no {what} column '{n}' (columns: ");
                let names = || headers.iter().map(String::as_str);
                let bytes = header_list_len(names()).saturating_add(prefix.len()).saturating_add(1);
                if let Some(budget) = &csv_budget
                    && budget.scratch.saturating_add(allocation_block(bytes)).saturating_add(allocation_block(prefix.capacity()))
                        > *budget.left
                {
                    return Err(csv_budget_error(*budget.left));
                }
                Err(DataError::Format(try_header_list(&prefix, names(), ")", bytes)?))
            }
            None => Ok(None),
        }
    };
    // A zip's members don't all hold the columns the caller named: one that lacks any is read as it would be without them, and its report says
    // which (`ReadReport::columns_lacking`), for the zip to say once for all its members.
    let lacking = opts
        .columns_optional
        .then(|| {
            [("x", &opts.x), ("y", &opts.y), ("WKT", &opts.wkt)].into_iter().find_map(|(what, n)| {
                let n = n.as_deref().map(str::trim).filter(|n| !n.is_empty())?;
                position(n).is_none().then(|| (what, n.to_string()))
            })
        })
        .flatten();
    let without;
    let opts = if lacking.is_some() {
        without = CsvOptions { x: None, y: None, wkt: None, ..opts.clone() };
        &without
    } else {
        opts
    };
    let (x, y) = (named(&opts.x, "x")?, named(&opts.y, "y")?);
    let wkt_given = named(&opts.wkt, "WKT")?;
    if wkt_given.is_some() && (x.is_some() || y.is_some()) {
        return Err(DataError::Format("give x and y columns, or a WKT column, not both".into()));
    }
    let (x, y, inferred_other_pairs) = match (x, y) {
        (Some(x), Some(y)) => (Some(x), Some(y), Vec::new()),
        (None, None) if wkt_given.is_none() => {
            let picked =
                if opts.crs.is_none_or(Crs::is_geographic) { found_xy_in_rows(headers, rows)? } else { found_projected_xy(headers) };
            let others = picked.map_or_else(Vec::new, |p| inferred_other_xy_pairs(headers, p));
            let (px, py) = picked.unzip();
            (px, py, others)
        }
        (None, None) => (None, None, Vec::new()),
        _ => return Err(DataError::Format("give both the x and the y column".into())),
    };
    let xy = x.zip(y);
    // A WKT column: the one named, or (without x/y columns) one found.
    let wkt = if wkt_given.is_some() || xy.is_some() { wkt_given } else { found_wkt(headers, rows, csv_budget.as_ref())? };
    // A WKT column is geometry. Walk the attribute columns in order without an index of them.
    let columns = || headers.iter().enumerate().filter(|(i, _)| Some(*i) != wkt);
    let width = headers.len() - usize::from(wkt.is_some());
    let coordinate_names = if xy.is_none() && wkt.is_none() { unmatched_coordinate_names(headers) } else { None };
    let coordinate_note_len = coordinate_names.as_ref().map_or(0, |(bytes, _)| {
        bytes.saturating_add(UNMATCHED_COORDINATES_PREFIX.len()).saturating_add(UNMATCHED_COORDINATES_SUFFIX.len())
    });
    let ambiguity_note = match xy {
        Some((px, py)) if !inferred_other_pairs.is_empty() => {
            let others: Vec<String> = inferred_other_pairs
                .iter()
                .filter_map(|&(ox, oy)| {
                    let (ox_name, oy_name) = (headers.get(ox)?, headers.get(oy)?);
                    Some(format!("'{}' and '{}'", quoted_value(ox_name.trim()), quoted_value(oy_name.trim())))
                })
                .collect();
            match (headers.get(px), headers.get(py)) {
                (Some(px_name), Some(py_name)) if !others.is_empty() => Some(format!(
                    "used '{}' and '{}' for point coordinates (the file also has {})",
                    quoted_value(px_name.trim()),
                    quoted_value(py_name.trim()),
                    others.join("; "),
                )),
                _ => None,
            }
        }
        _ => None,
    };
    let coordinate_note_bytes = allocation_block(coordinate_note_len)
        .saturating_add(ambiguity_note.as_ref().map_or(0, |n| allocation_block(n.len()).saturating_add(size_of::<crate::loss::Note>())));
    let mut counts: [Vec<usize>; CSV_LOSS_COUNTS] = std::array::from_fn(|_| Vec::new());
    let mut csv_fixed = if let Some(budget) = &csv_budget {
        let first_row = rows.first().map(TextRow::heap_bytes);
        let names = columns().map(|(_, h)| h.trim());
        let fixed = preflight_csv_columns(budget, width, names, name, coordinate_note_bytes, first_row)?;
        if first_row.is_some() {
            for counts in &mut counts {
                counts.try_reserve_exact(width).map_err(|_| DataError::Format("not enough memory for delimited field counts".into()))?;
            }
        }
        fixed
    } else {
        0
    };
    let [mut unread_dates, mut null_text, mut whitespace, mut rounded_dates] = counts;
    let no_memory = |_| DataError::Format("not enough memory for the inferred field names".into());
    let mut fields = Vec::new();
    fields.try_reserve_exact(width).map_err(no_memory)?;
    // Columns of numbers written with thousands separators (by their place among the attribute columns) and what to say of them.
    let mut grouped: Vec<(usize, Grouping)> = Vec::new();
    let mut grouped_notes = Vec::new();
    let mut grouped_kinds: [GroupedTally; GROUPED_KINDS.len()] = std::array::from_fn(|_| GroupedTally::default());
    // What the notes about grouped numbers keep, charged to the allowance like the names.
    let mut grouped_note_bytes = 0usize;
    for (k, (i, header)) in columns().enumerate() {
        let ty = match types.and_then(|t| t.get(i).copied().flatten()) {
            Some(ty) => ty,
            // `<Null>` is read as empty, so it types a column no more than an empty cell does.
            None => match text_type(rows.iter().filter_map(|r| r.cell(i)).filter(|s| !Value::is_null_marker(s))) {
                FieldType::Text => {
                    let verdict = grouped_column(rows, i);
                    if let (Some(slot), Some(note)) =
                        (verdict.kind().and_then(|kind| grouped_kinds.get_mut(kind)), grouped_note(header.trim(), &verdict))
                    {
                        // One note a kind, however many columns: what each keeps is charged as it is taken.
                        slot.columns += 1;
                        let mut charge = 0usize;
                        if slot.columns == 1 {
                            charge = allocation_block(note.text.len())
                                .saturating_add(allocation_block(GROUPED_NOTE_WORDING))
                                .saturating_add(2 * size_of::<crate::loss::Note>());
                            slot.first_text = note.text;
                        }
                        if slot.names.len() < GROUPED_NAMES_SHOWN {
                            let name = quoted_value(header.trim());
                            // Kept in the list, and again in the note's words.
                            charge = charge.saturating_add(allocation_block(name.len()).saturating_mul(2));
                            slot.names.try_reserve(1).map_err(no_memory)?;
                            slot.names.push(name);
                        }
                        grouped_note_bytes = grouped_note_bytes.saturating_add(charge);
                        if let Some(budget) = &csv_budget
                            && csv_fixed.saturating_add(budget.scratch).saturating_add(grouped_note_bytes) > *budget.left
                        {
                            return Err(csv_budget_error(*budget.left));
                        }
                    }
                    match verdict {
                        GroupedColumn::Numbers { grouping, ty, .. } => {
                            grouped.try_reserve(1).map_err(no_memory)?;
                            grouped.push((k, grouping));
                            ty
                        }
                        _ => FieldType::Text,
                    }
                }
                ty => ty,
            },
        };
        fields.push(Field::new(copy_read_text(header.trim()).map_err(no_memory)?, ty));
    }
    for (what, slot) in GROUPED_KINDS.iter().zip(grouped_kinds) {
        if let Some(note) = slot.into_note(what) {
            grouped_notes.try_reserve(1).map_err(no_memory)?;
            grouped_notes.push(note);
        }
    }
    csv_fixed = csv_fixed.saturating_add(grouped_note_bytes);
    let mut report = ReadReport { skipped: malformed, ..ReadReport::default() };
    report.messages.extend(grouped_notes);
    report.columns_lacking = lacking.map(Box::new);
    if let Some((_, names)) = coordinate_names {
        let note = try_header_list(UNMATCHED_COORDINATES_PREFIX, names, UNMATCHED_COORDINATES_SUFFIX, coordinate_note_len)?;
        report.messages.push(note);
    }
    if let Some(note) = ambiguity_note {
        report.messages.push(crate::loss::Note::plain(note));
    }
    if malformed > 0 {
        report
            .messages
            .push(crate::loss::Note::loss(crate::loss::LossCode::DroppedFeature, format!("{malformed} rows were malformed and skipped")));
    }
    let gt = if xy.is_some() { GeometryType::Point } else { GeometryType::None };
    let mut ds = Dataset::new(copy_read_text(name).map_err(no_memory)?, gt, fields);
    let mut builder = csv_budget.as_ref().map(|_| ReadBuilder::new(&ds.fields));
    let mut srid: Option<u32> = None;
    for (k, (i, _)) in columns().enumerate() {
        crate::source::unread_dates_by(&mut unread_dates, k, workbook.and_then(|wb| wb.phantom_dates.get(i)).copied().unwrap_or(0));
        // Combine rounded workbook serials with the date-time text rounded below.
        crate::source::unread_dates_by(&mut rounded_dates, k, workbook.and_then(|wb| wb.rounded_dates.get(i)).copied().unwrap_or(0));
    }
    // The WKT column is the geometry, not a field: a workbook date there that never was is empty,
    // so its row has no geometry, said here.
    if let Some(w) = wkt {
        let column = headers.get(w).map_or("", |h| h.trim());
        // The values read as empty, below the heading: each a value lost, and with it its row's
        // geometry.
        match workbook.and_then(|wb| wb.phantom_dates.get(w)).copied().unwrap_or(0) {
            0 => {}
            1 => report.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedValue,
                format!("1 value in '{column}' isn't a date and was read as empty, so its row has no geometry, or is left out if it held nothing else"),
            )),
            n => report.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedValue,
                format!("{n} values in '{column}' aren't dates and were read as empty, so their rows have no geometry, or are left out if they held nothing else"),
            )),
        }
    }
    let (mut bad_wkt, mut zm_rows, mut collection_rows) = (0usize, 0usize, 0usize);
    let (mut extra_cells, mut extra_rows) = (0usize, 0usize);
    let mut grouped_text = String::new();
    for row in text_rows {
        let r = row.borrow();
        crate::progress::step(1)?;
        // Only header-defined columns are retained below; count actual cells, including empty ones.
        let extra = r.len().saturating_sub(headers.len());
        extra_cells += extra;
        extra_rows += usize::from(extra > 0);
        let cell = |i: usize| r.cell(i).map(str::trim).unwrap_or("");
        let geom = if let Some((x, y)) = xy {
            match cell(x).parse::<f64>().ok().zip(cell(y).parse::<f64>().ok()) {
                Some((x, y)) if x.is_finite() && y.is_finite() => Some(Geometry::Point(Coord::new(x, y))),
                _ => {
                    report.skipped += 1;
                    None
                }
            }
        } else if let Some(w) = wkt {
            match cell(w) {
                "" => None,
                t => match csv_parse_wkt(
                    t,
                    csv_budget.as_ref(),
                    csv_fixed.saturating_add(builder.as_ref().map_or(0, ReadBuilder::held_bytes)),
                )? {
                    Some((g, s, zm, members_dropped)) => {
                        srid = srid.or(s);
                        zm_rows += usize::from(zm);
                        collection_rows += usize::from(members_dropped);
                        g
                    }
                    None => {
                        bad_wkt += 1;
                        None
                    }
                },
            }
        } else {
            None
        };
        let cells = || columns().zip(&ds.fields).map(|((i, _), f)| (unguard(r.cell(i).unwrap_or("")), f.ty));
        let text_bytes = |text: &str, ty| {
            if ty == FieldType::Text && !Value::is_null_marker(text) { allocation_block(text.len()) } else { 0 }
        };
        if let (Some(budget), Some(builder)) = (&csv_budget, &builder) {
            let fixed = csv_fixed
                .saturating_add(allocation_block(grouped_text.capacity()))
                .saturating_add(budget.scratch)
                .saturating_add(builder.held_bytes())
                .saturating_add(geom.heap_bytes(&allocation_block))
                .saturating_add(allocation_block(width.saturating_mul(size_of::<Value>())));
            let peak = cells().fold(fixed, |n, (text, ty)| n.saturating_add(text_bytes(text, ty)));
            if peak > *budget.left {
                return Err(csv_budget_error(*budget.left));
            }
        }
        let no_memory = |_| DataError::Format("not enough memory for the decoded delimited row".into());
        let mut attrs = Vec::new();
        attrs.try_reserve_exact(width).map_err(no_memory)?;
        // `grouped` is in column order, as the cells are read.
        let mut grouped_left = grouped.iter().peekable();
        for (k, (text, ty)) in cells().enumerate() {
            // A column read as grouped numbers is parsed as the plain numbers they say.
            let text = match grouped_left.next_if(|(column, _)| *column == k) {
                Some((_, grouping)) if !text.trim().is_empty() && !Value::is_null_marker(text) => {
                    grouped_plain(text, *grouping, &mut grouped_text);
                    grouped_text.as_str()
                }
                _ => text,
            };
            let marker = Value::is_null_marker(text);
            if marker {
                crate::source::null_text_at(&mut null_text, k);
            }
            // A date-time with digits past the microsecond (a workbook's ISO cell, as .NET
            // writes them) is rounded to it and counted, not dropped.
            let (value, rounded) = match ty {
                FieldType::Text if !text.is_empty() && !marker => (Value::Text(copy_read_text(text).map_err(no_memory)?), false),
                FieldType::DateTime => Value::parse_stored_counted(text, ty),
                _ => (Value::parse_file(text, ty), false),
            };
            if rounded {
                crate::source::unread_date(&mut rounded_dates, k);
            }
            if value.is_null() && ty != FieldType::Text && !text.is_empty() && text.trim().is_empty() {
                crate::source::null_text_at(&mut whitespace, k);
            }
            // The marker is counted once, as one, not also as a date that isn't one.
            if ty.is_temporal() && !marker && !text.trim().is_empty() && value.is_null() {
                crate::source::unread_date(&mut unread_dates, k);
            }
            attrs.push(value);
        }
        if let (Some(budget), Some(builder)) = (&mut csv_budget, &mut builder) {
            let allowance = *budget.left;
            let consumed = r.heap_bytes();
            // Conversion above checked both forms. Only unconverted records are still live.
            drop(row);
            budget.scratch = budget.scratch.saturating_sub(consumed);
            let peak_left = allowance
                .saturating_sub(csv_fixed.saturating_add(budget.scratch).saturating_add(allocation_block(grouped_text.capacity())));
            builder.push_next(geom, attrs, peak_left, || csv_budget_error(allowance))?;
        } else {
            ds.push_next(geom, attrs);
        }
    }
    let csv_remaining = if let (Some(budget), Some(builder)) = (csv_budget, builder) {
        let allowance = *budget.left;
        let retained = read_schema_bytes(&ds)
            .saturating_add(coordinate_note_bytes)
            .saturating_add(grouped_note_bytes)
            .saturating_add(builder.held_bytes());
        let left = allowance.checked_sub(retained).ok_or_else(|| csv_budget_error(allowance))?;
        ds.features = builder.finish();
        Some((budget.left, left))
    } else {
        None
    };
    if extra_cells > 0 {
        let cells = if extra_cells == 1 { "cell" } else { "cells" };
        let was = if extra_cells == 1 { "was" } else { "were" };
        let rows = if extra_rows == 1 { "row" } else { "rows" };
        let columns = if headers.len() == 1 { "column" } else { "columns" };
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedExtraAttributes,
            format!("{extra_cells} {cells} past the header's {} {columns} {was} omitted in {extra_rows} {rows}", headers.len()),
        ));
    }
    ds.drop_zm(&mut report, zm_rows);
    if collection_rows > 0 {
        let column = wkt.and_then(|i| headers.get(i)).map_or("", |h| h.trim());
        let what = if collection_rows == 1 { "WKT value" } else { "WKT values" };
        report.messages.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedGeometry, format!("{collection_rows} {what} in '{column}' lost later non-empty geometry-collection members; only the first non-empty member is kept")));
    }
    if report.skipped > malformed {
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedGeometry,
            format!("{} rows had no usable coordinates", report.skipped - malformed),
        ));
    }
    if bad_wkt > 0 {
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedGeometry,
            format!("{bad_wkt} rows had geometry that isn't readable WKT"),
        ));
    }
    if wkt.is_some() {
        // The most common kind, as GeoJSON's reader takes it; rows of other kinds are kept (they
        // draw), and said.
        ds.geometry_type = dominant_type(&ds);
        let other = ds.features.rows().filter_map(|f| f.geometry()).filter(|g| g.kind() != ds.geometry_type).count();
        if other > 0 {
            report
                .messages
                .push(format!("{other} rows have another kind of geometry than the layer's {}", ds.geometry_type.label().to_lowercase()));
        }
    }
    // Coordinates in another system become longitude/latitude.
    let crs = match (opts.crs, srid) {
        (Some(c), _) => Some(c),
        (None, Some(code)) => match crate::raster::Crs::from_epsg(code) {
            Some(c) => Some(c),
            None => {
                report.messages.push(crate::loss::Note::loss(
                    crate::loss::LossCode::AssumedCrs,
                    format!("unknown coordinate system SRID {code}; coordinates are read as longitude/latitude"),
                ));
                None
            }
        },
        (None, None) => None,
    };
    if let Some(c) = crs.filter(|c| *c != crate::raster::Crs::LonLat) {
        let t = c.transformer().map_err(DataError::Format)?;
        ds.crs = Some(c);
        // Kept as the file holds them, in its system; counted where they have no place in
        // longitude/latitude.
        ds.held_in = c;
        // On several threads for a large table ([`crate::ReadPlaces::by`]).
        let generation = crate::raster::crs::grid_generation();
        let places = crate::ReadPlaces::by(&ds.features, |g| places_lonlat(g, &t))?;
        ds.features.keep_lonlat_extent(c, generation, places.all);
        report.messages.extend(kept_unplaced_note("rows", places.unplaced, places.placed == 0, c));
        report.messages.extend(beyond_lonlat_note("rows", places.beyond, c));
    }
    // Read as longitude/latitude as they are: no system given, or longitude/latitude itself. A
    // row a given system can't place is said above, as kept.
    let read_as_degrees = crs.is_none_or(|c| c == Crs::LonLat);
    let (mut outside, mut zero) = (0usize, 0usize);
    for f in &ds.features {
        crate::progress::check()?;
        if let Some(g) = f.geometry() {
            outside += usize::from(read_as_degrees && out_of_lonlat(g));
            zero += usize::from(matches!(g, Geometry::Point(p) if p.x == 0.0 && p.y == 0.0));
        }
    }
    if outside > 0 {
        let rows = if outside == 1 { "1 row has".to_string() } else { format!("{outside} rows have") };
        report.messages.push(format!(
            "{rows} coordinates that aren't longitude/latitude (outside ±180° longitude or ±90° latitude): give the file's coordinate system (\"crs\", such as EPSG:2263) to place them"
        ));
    }
    if zero > 0 {
        let rows = if zero == 1 { "1 row was".to_string() } else { format!("{zero} rows were") };
        report.messages.push(format!("{rows} placed at 0,0; these may be missing coordinates (the points were kept)"));
    }
    report.unread_dates = crate::source::unread_dates_note(&ds.fields, &unread_dates);
    report.messages.extend(report.unread_dates.clone());
    report.rounded_dates = crate::source::rounded_serials_note(&ds.fields, &rounded_dates);
    report.messages.extend(report.rounded_dates.clone());
    report.messages.extend(crate::source::null_text_note(&ds.fields, &null_text));
    let total: usize = whitespace.iter().sum();
    if total > 0 {
        let what = if total == 1 { "1 whitespace-only value was".into() } else { format!("{total} whitespace-only values were") };
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedValue,
            format!("{what} read as empty (null), in {}", named_fields(&ds.fields, &whitespace)),
        ));
    }
    if let Some((budget, left)) = csv_remaining {
        *budget = left;
    }
    Ok((ds, report))
}

/// Whether a geometry has a position that could be longitude/latitude with the two swapped: its x
/// within ±180.5° and its y past the poles (beyond ±90.5°, as the readers check). Eastings and
/// northings, with x far past 180 too, aren't taken for that. Each position is judged on its own, so
/// another position elsewhere doesn't hide it.
pub(crate) fn latitude_past_poles(g: &Geometry) -> bool {
    let mut past = false;
    g.for_each_coord(|c| past |= c.x.abs() <= 180.5 && c.y.abs() > 90.5);
    past
}

/// The notice for `n` features with a latitude past the poles (none for 0).
pub(crate) fn swapped_latitude_note(n: usize) -> Option<String> {
    let tail = "a latitude past ±90°: longitude and latitude may be swapped";
    match n {
        0 => None,
        1 => Some(format!("1 feature has {tail}")),
        n => Some(format!("{n} features have {tail}")),
    }
}

/// Whether a geometry has coordinates outside longitude/latitude's range.
fn out_of_lonlat(g: &Geometry) -> bool {
    let e = g.extent();
    e.min_x < -180.0 || e.max_x > 180.0 || e.min_y < -90.0 || e.max_y > 90.0
}

/// The type of a column of text values: Integer or Double when every non-empty value is one,
/// otherwise (or with no values) Text. A number whose digits a Double doesn't keep, such as a
/// 20-digit identifier, keeps its column Text, so no digit is rounded away ([`double_holds`]).
pub(crate) fn text_type<'a>(vals: impl Iterator<Item = &'a str>) -> FieldType {
    let mut column = TextColumn::default();
    vals.for_each(|v| column.add(v));
    column.ty()
}

/// [`text_type`] a value at a time, so a column written a chunk at a time is typed as one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TextColumn {
    ty: Option<FieldType>,
    /// A whole number a Double can't hold: fine in an Integer column, not in a Double one.
    whole_past_double: bool,
}

impl TextColumn {
    /// Adds a value's text; one that is empty once trimmed types nothing.
    pub(crate) fn add(&mut self, v: &str) {
        let v = v.trim();
        if v.is_empty() {
            return;
        }
        let t = if has_leading_zero(v) {
            // Identifiers such as ZIP codes keep their leading zeros.
            FieldType::Text
        } else if let Ok(i) = v.parse::<i64>() {
            // A whole number is held when its Double is the same number (in i128: no saturation).
            self.whole_past_double |= (i as f64) as i128 != i128::from(i);
            FieldType::Integer
        } else if double_holds(v) {
            FieldType::Double
        } else {
            FieldType::Text
        };
        self.ty = Some(self.ty.map_or(t, |prev| widen(prev, Some(t))));
        self.settle();
    }

    /// Adds another chunk of the column.
    fn merge(&mut self, other: Self) {
        self.whole_past_double |= other.whole_past_double;
        self.ty = match self.ty {
            None => other.ty,
            Some(prev) => Some(widen(prev, other.ty)),
        };
        self.settle();
    }

    /// Whether the column is Text whatever values follow.
    fn is_text(self) -> bool {
        self.ty == Some(FieldType::Text)
    }

    /// One state for a Text column, however its values came: a column skips the values after it
    /// is Text, and its chunks then compare equal to the whole.
    fn settle(&mut self) {
        if self.is_text() {
            self.whole_past_double = false;
        }
    }

    /// The column's type: Text without values.
    pub(crate) fn ty(self) -> FieldType {
        match self.ty {
            Some(FieldType::Double) if self.whole_past_double => FieldType::Text,
            ty => ty.unwrap_or(FieldType::Text),
        }
    }
}

/// The two characters a number written with thousands groups uses: `1,234,567.5` or `1.234.567,5`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Grouping {
    thousands: char,
    decimal: char,
}

const COMMA_THOUSANDS: Grouping = Grouping { thousands: ',', decimal: '.' };
const DOT_THOUSANDS: Grouping = Grouping { thousands: '.', decimal: ',' };

/// How a value is written in one [`Grouping`]: with how many thousands separators, and whether it
/// has a decimal part.
#[derive(Clone, Copy, Debug)]
struct GroupedShape {
    groups: usize,
    decimal: bool,
}

impl GroupedShape {
    /// Only this grouping reads it: two or more separators (`1,234,567`), or a separator and a
    /// decimal part (`1,234.5`). `1,234` is 1234 or 1.234.
    fn is_unambiguous(self) -> bool {
        self.groups >= 2 || (self.groups >= 1 && self.decimal)
    }
}

/// Whether `v` (trimmed) is a number in `g`: digits in groups of three after a first group of one to
/// three digits (`1,234,567`), or plain digits, and a decimal part (`+1,234.5`, `12.5`). A code with
/// a leading zero (`007`) is not a number.
fn grouped_shape(v: &str, g: Grouping) -> Option<GroupedShape> {
    let digits = v.strip_prefix(['-', '+']).unwrap_or(v);
    let (whole, fraction) = match digits.split_once(g.decimal) {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (digits, None),
    };
    let all_digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if fraction.is_some_and(|f| !all_digits(f)) {
        return None;
    }
    let mut parts = whole.split(g.thousands);
    let first = parts.next().filter(|first| all_digits(first))?;
    let mut groups = 0;
    for part in parts {
        if part.len() != 3 || !all_digits(part) {
            return None;
        }
        groups += 1;
    }
    let first_fits = if groups == 0 { !has_leading_zero(first) } else { first.len() <= 3 && !first.starts_with('0') };
    first_fits.then_some(GroupedShape { groups, decimal: fraction.is_some() })
}

/// `v` as plain number text: no thousands separators, a `.` for the decimal one.
fn grouped_plain(v: &str, g: Grouping, out: &mut String) {
    out.clear();
    out.extend(v.trim().chars().filter(|c| *c != g.thousands).map(|c| if c == g.decimal { '.' } else { c }));
}

/// What a text column, none of whose values is a plain number, says about grouped numbers.
#[derive(Debug, PartialEq)]
enum GroupedColumn {
    /// Nothing grouped in it: an ordinary text column, read as before.
    NotGrouped,
    /// Every value is a number in one grouping, and one only that grouping reads.
    Numbers { grouping: Grouping, ty: FieldType, values: usize },
    /// The values fit both groupings: `1,234` is 1234 or 1.234.
    Ambiguous { value: String, as_comma: String, as_dot: String, values: usize },
    /// Some values are grouped numbers and some aren't.
    Mixed { numbers: usize, others: usize, first: String },
    /// Grouped numbers that need both groupings: one value reads only with `,` as the thousands
    /// separator, another only with `.`.
    Conflicting { comma_only: String, dot_only: String },
    /// Grouped numbers a Double doesn't hold exactly.
    TooLong,
}

/// A value as a note quotes it: control characters escaped, cut at 20 characters.
fn quoted_value(v: &str) -> String {
    let cut: String = v.chars().take(20).collect();
    let more = if v.chars().nth(20).is_some() { "…" } else { "" };
    format!("{}{more}", crate::loss::shown(&cut))
}

/// Sniffs column `i` of `rows`, a column that isn't plain numbers, for numbers written with
/// thousands separators. It reads them only when every value fits one grouping and the other
/// grouping rejects the column (a value it cannot read, as `1.5` is for comma thousands); otherwise
/// the column stays text, and a column with grouped-looking values says why. Dots count as thousands
/// separators only when the column also has a decimal comma (`1.234,5`, `12,5`): a column of dotted
/// codes like `100.200.300` stays text.
///
/// This is a second pass over every value of a Text column, in the header phase after
/// [`text_type`]'s, with two parses a value. Like that pass it is a long step that looks at no
/// Cancel and counts no progress, so a wide text-heavy file holds the window about twice as long as
/// typing alone does.
fn grouped_column<R: TextRow>(rows: &[R], i: usize) -> GroupedColumn {
    #[derive(Default)]
    struct Fit {
        bad: usize,
        decimal: bool,
        first_bad: Option<String>,
    }
    let values = || rows.iter().filter_map(move |r| r.cell(i)).map(str::trim).filter(|v| !v.is_empty() && !Value::is_null_marker(v));
    let (mut comma, mut dot) = (Fit::default(), Fit::default());
    let (mut looks_grouped, mut both, mut first_both, mut count, mut grouped_values) = (false, 0usize, None::<&str>, 0usize, 0usize);
    // Values that neither grouping reads (`n/a`), and the first of them.
    let (mut neither, mut first_neither) = (0usize, None::<String>);
    for v in values() {
        count += 1;
        let (a, b) = (grouped_shape(v, COMMA_THOUSANDS), grouped_shape(v, DOT_THOUSANDS));
        for (fit, shape) in [(&mut comma, a), (&mut dot, b)] {
            match shape {
                Some(s) => fit.decimal |= s.decimal,
                None => {
                    fit.bad += 1;
                    if fit.first_bad.is_none() {
                        fit.first_bad = Some(quoted_value(v));
                    }
                }
            }
        }
        if a.is_none() && b.is_none() {
            neither += 1;
            first_neither.get_or_insert_with(|| quoted_value(v));
        }
        // A dot alone (`1.234`) is a decimal point as often as a group: only commas, two dot groups,
        // or both marks say "grouped".
        let looks = a.is_some_and(|s| s.groups > 0) || b.is_some_and(GroupedShape::is_unambiguous);
        looks_grouped |= looks;
        grouped_values += usize::from(looks);
        if a.is_some() && b.is_some() && v.contains([',', '.']) {
            both += 1;
            first_both = first_both.or(Some(v));
        }
    }
    if !looks_grouped {
        return GroupedColumn::NotGrouped;
    }
    // The grouping the whole column fits and the other one rejects. Dots as thousands separators
    // also need a decimal comma somewhere in the column, or `100.200.300` codes would turn to numbers.
    let grouping = match (comma.bad == 0, dot.bad == 0) {
        (true, false) => Some(COMMA_THOUSANDS),
        (false, true) => Some(DOT_THOUSANDS),
        _ => None,
    };
    if grouping == Some(DOT_THOUSANDS) && !dot.decimal {
        return GroupedColumn::NotGrouped;
    }
    if let Some(grouping) = grouping {
        let (mut column, mut plain) = (TextColumn::default(), String::new());
        for v in values() {
            grouped_plain(v, grouping, &mut plain);
            // A whole number written with a zero fraction is held only exactly, as without it.
            if plain.split_once('.').is_some_and(|(whole, zeros)| zeros.bytes().all(|b| b == b'0') && !double_holds(whole)) {
                return GroupedColumn::TooLong;
            }
            column.add(&plain);
        }
        return match column.ty() {
            FieldType::Text => GroupedColumn::TooLong,
            ty => GroupedColumn::Numbers { grouping, ty, values: count },
        };
    }
    if comma.bad == 0 || dot.bad == 0 {
        // Every value fits a grouping, but none of them only that one.
        return match first_both {
            Some(v) => {
                let plain = |g| {
                    let mut out = String::new();
                    grouped_plain(v, g, &mut out);
                    out
                };
                GroupedColumn::Ambiguous {
                    value: quoted_value(v),
                    as_comma: plain(COMMA_THOUSANDS),
                    as_dot: plain(DOT_THOUSANDS),
                    values: both,
                }
            }
            None => GroupedColumn::NotGrouped,
        };
    }
    // Only the values that look grouped are numbers here: a plain `7` fits a grouping but isn't one.
    match first_neither {
        Some(first) => GroupedColumn::Mixed { numbers: grouped_values, others: neither, first },
        // Every value reads in one grouping or the other, but no one grouping reads them all.
        None => GroupedColumn::Conflicting { comma_only: dot.first_bad.unwrap_or_default(), dot_only: comma.first_bad.unwrap_or_default() },
    }
}

/// The wordings of the notes about grouped numbers, one for each kind of [`GroupedColumn`] that has a note.
const GROUPED_KINDS: [&str; 5] = [
    "read as numbers, thousands separators taken out",
    "kept as text, their grouped numbers could be read two ways",
    "kept as text, some values look like grouped numbers and some don't",
    "kept as text, their grouped numbers are too long to hold exactly",
    "kept as text, their grouped numbers use both ',' and '.' as the thousands separator",
];
/// How many columns' names a note about several lists.
const GROUPED_NAMES_SHOWN: usize = 3;
/// What the words around the names of a note about several columns come to, for the memory allowance.
const GROUPED_NOTE_WORDING: usize = 160;

/// The columns of one kind of [`GroupedColumn`], to say once.
#[derive(Default)]
struct GroupedTally {
    columns: usize,
    /// What a note about the first column says, which is the note when it is the only one.
    first_text: String,
    /// The first columns' names, as a note quotes them.
    names: Vec<String>,
}

impl GroupedTally {
    /// The note for these columns: the column's own for one, otherwise a count with the first names.
    fn into_note(self, what: &str) -> Option<crate::loss::Note> {
        use crate::loss::{Counted, Finder, Note, Tally};
        match self.columns {
            0 => None,
            1 => Some(Note::plain(self.first_text)),
            n => {
                let names = self.names.iter().map(|name| format!("'{name}'")).collect::<Vec<_>>().join(", ");
                let more = n - self.names.len();
                let more = if more == 0 { String::new() } else { format!(" and {more} more") };
                let line = format!("columns {names}{more} {what}");
                Some(Note::tallied(None, Tally::new(Finder::Rustgis, Counted::Warning(line), u64::try_from(n).ok())))
            }
        }
    }
}

impl GroupedColumn {
    /// Which of [`GROUPED_KINDS`] its note is, if it has one.
    fn kind(&self) -> Option<usize> {
        match self {
            Self::NotGrouped => None,
            Self::Numbers { .. } => Some(0),
            Self::Ambiguous { .. } => Some(1),
            Self::Mixed { .. } => Some(2),
            Self::TooLong => Some(3),
            Self::Conflicting { .. } => Some(4),
        }
    }
}

/// What a read says of a column [`grouped_column`] looked at, if anything.
fn grouped_note(column: &str, verdict: &GroupedColumn) -> Option<crate::loss::Note> {
    // Quoted as a note about several columns quotes their names, a long one cut.
    let column = quoted_value(column);
    let count = |n: usize| if n == 1 { "1 value".to_string() } else { format!("{n} values") };
    let text = match verdict {
        GroupedColumn::NotGrouped => return None,
        GroupedColumn::Numbers { grouping, values, .. } => {
            format!("'{column}': read as numbers, '{}' taken as thousands separator ({})", grouping.thousands, count(*values))
        }
        GroupedColumn::Ambiguous { value, as_comma, as_dot, values } => {
            format!("'{column}' kept as text: '{value}' could be {as_comma} or {as_dot} ({})", count(*values))
        }
        GroupedColumn::Mixed { numbers, others, first } => {
            let look = if *numbers == 1 {
                "1 value looks like a grouped number".to_string()
            } else {
                format!("{numbers} values look like grouped numbers")
            };
            let other = if *others == 1 { "1 doesn't".to_string() } else { format!("{others} don't") };
            format!("'{column}' kept as text: {look} and {other} ('{first}')")
        }
        GroupedColumn::Conflicting { comma_only, dot_only } => {
            format!("'{column}' kept as text: '{comma_only}' reads only with ',' and '{dot_only}' only with '.' as the thousands separator")
        }
        GroupedColumn::TooLong => format!("'{column}' kept as text: its grouped numbers are too long to hold exactly"),
    };
    Some(crate::loss::Note::plain(text))
}

/// Whether a number's text reads as a finite Double that, written with as many significant digits,
/// gives the same digits back, so no digit is lost: `1.50`, `0.1`, `1e300` and
/// `0.10000000000000001` (0.1 to 17 digits) and `0.00000000023283064365386962890625` (2^-32
/// exactly) are; `12345678901234567891` and `0.12345678901234567891` aren't. No Double's exact
/// value has more than 767 significant digits, so longer text isn't one, and isn't formatted.
pub fn double_holds(v: &str) -> bool {
    /// Where a number's significant digits run among its mantissa's digits: from the first to
    /// the last that isn't zero. Found in place, so a long mantissa isn't copied.
    fn span(s: &str) -> Option<(usize, usize)> {
        let mantissa = s.split(['e', 'E']).next().unwrap_or_default();
        let (mut first, mut last) = (None, 0);
        for (i, b) in mantissa.bytes().filter(u8::is_ascii_digit).enumerate() {
            if b != b'0' {
                first.get_or_insert(i);
                last = i;
            }
        }
        first.map(|first| (first, last))
    }
    /// How many significant digits a number has.
    fn significant(s: &str) -> usize {
        span(s).map_or(0, |(first, last)| last - first + 1)
    }
    /// The digits of a number's mantissa without leading or trailing zeros: only those are
    /// copied.
    fn digits(s: &str) -> String {
        let Some((first, last)) = span(s) else { return String::new() };
        let mantissa = s.split(['e', 'E']).next().unwrap_or_default();
        mantissa.chars().filter(char::is_ascii_digit).skip(first).take(last - first + 1).collect()
    }
    // A whole number written as one is held only exactly: `12345678901234567000` is a Double's
    // 17 digits and zeros, but that Double is 12345678901234567168.
    let whole = v.strip_prefix(['-', '+']).unwrap_or(v);
    if !whole.is_empty() && whole.bytes().all(|b| b.is_ascii_digit()) {
        // A whole Double's exact digits, written out (no finite Double has more than 309).
        let digits = whole.trim_start_matches('0');
        let digits = if digits.is_empty() { "0" } else { digits };
        return digits.len() <= 309 && v.parse::<f64>().is_ok_and(|x| x.is_finite() && format!("{:.0}", x.abs()) == digits);
    }
    // Parsed first, so the digits of text that is no number aren't copied.
    v.parse::<f64>().is_ok_and(|x| {
        x.is_finite() && {
            // Past what any Double holds, refused before its digits are copied.
            let n = significant(v);
            n == 0
                || n <= 767 && {
                    let want = digits(v);
                    digits(&format!("{x:.*e}", want.len() - 1)) == want
                }
        }
    })
}

/// Types a dataset's Text columns from their values (see [`text_type`]), for readers whose
/// formats hold every value as text (KML, GPX); the columns named in `keep` stay text.
pub(crate) fn type_text_columns(ds: &mut Dataset, keep: &[&str]) {
    type_text_columns_keeping(ds, |_, field| keep.iter().any(|k| field.name.eq_ignore_ascii_case(k)));
}

/// Infer text column types except those a reader identifies as explicitly textual. The index
/// lets readers distinguish renamed extended-data fields from their fixed text columns.
pub(crate) fn type_text_columns_keeping(ds: &mut Dataset, keep: impl Fn(usize, &Field) -> bool) {
    for i in 0..ds.fields.len() {
        if ds.fields.get(i).is_none_or(|f| f.ty != FieldType::Text || keep(i, f)) {
            continue;
        }
        let ty = text_type(ds.features.rows().filter_map(|f| match f.get(i) {
            Some(ValueRef::Text(t)) => Some(t),
            _ => None,
        }));
        if ty == FieldType::Text {
            continue;
        }
        if let Some(f) = ds.fields.get_mut(i) {
            f.ty = ty;
        }
        ds.features
            .try_each_value_mut(i, |_, v| {
                if let Value::Text(t) = v {
                    *v = if t.trim().is_empty() { Value::Null } else { Value::parse_source(t, ty) };
                }
                Ok::<(), std::convert::Infallible>(())
            })
            .unwrap_or(());
    }
}

/// `0123` or `-007` (but not `0`, `0.5` or `-0.5`): a code, not a number.
fn has_leading_zero(v: &str) -> bool {
    let d = v.strip_prefix(['-', '+']).unwrap_or(v);
    d.len() > 1 && d.starts_with('0') && d.as_bytes().get(1).is_some_and(|b| b.is_ascii_digit())
}

/// A number with more than 15 significant digits (e.g. an account or card number, or a decimal
/// such as `+1234567890123456.5`); spreadsheets retain only 15, so these must be apostrophe-guarded in CSV export.
/// Redundant fractional trailing zeros (e.g. `+35.13294600000000`) do not count towards precision loss.
fn is_long_number(v: &str) -> bool {
    let mantissa = v.split(['e', 'E']).next().unwrap_or_default();
    let (whole, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let frac = frac.trim_end_matches('0');
    // Counted in place, stopping at the sixteenth: a long number isn't copied.
    whole.bytes().chain(frac.bytes()).filter(u8::is_ascii_digit).skip_while(|b| *b == b'0').nth(15).is_some()
}

/// Undoes the export formula guard: `'=x` reads back as `=x`.
fn unguard(cell: &str) -> &str {
    match cell.strip_prefix('\'') {
        Some(rest) if rest.starts_with(FORMULA_START) => rest,
        _ => cell,
    }
}

const FORMULA_START: [char; 6] = ['=', '+', '-', '@', '\t', '\r'];

/// Text needs an apostrophe if it starts like a spreadsheet formula. The numeric exception
/// keeps finite numbers that fit Double precision and have at most 15 significant digits.
/// A leading-zero code stays guarded unless its mantissa has digits after a decimal point.
pub(crate) fn csv_needs_guard(text: &str) -> bool {
    if !text.starts_with(FORMULA_START) {
        return false;
    }
    let mantissa = text.split(['e', 'E']).next().unwrap_or_default();
    let fraction = mantissa.split_once('.').is_some_and(|(_, frac)| !frac.is_empty());
    !((!has_leading_zero(text) || fraction)
        && text.parse::<f64>().is_ok_and(|f| f.is_finite())
        && !is_long_number(text)
        && double_holds(text))
}

/// What goes before a cell's file text, an apostrophe when the spreadsheet guard applies, and
/// that text.
pub(crate) fn csv_cell(v: ValueRef<'_>) -> (&'static str, Cow<'_, str>) {
    let guard = match v {
        ValueRef::Text(t) if csv_needs_guard(t) => "'",
        _ => "",
    };
    (guard, v.file_text())
}

/// A CSV header name, prefixed with an apostrophe when it starts like a spreadsheet formula.
pub(crate) fn csv_header(name: &str) -> String {
    if csv_needs_guard(name) { format!("'{name}") } else { name.to_string() }
}

/// The names of a point layer's longitude and latitude columns in CSV: the first of the names
/// reading takes for each that no field has, ignoring case and the spaces around a name (reading
/// trims them).
/// A layer with a field of every such name gets `longitude_1` or `latitude_1`, and reading takes
/// that field instead ([`CsvLosses::coordinates_note`]).
fn csv_coordinate_names(fields: &[Field]) -> [String; 2] {
    let taken = |name: &str| fields.iter().any(|f| f.name.trim().eq_ignore_ascii_case(name));
    let pick = |base: &str, known: &[&str]| {
        let name = known.iter().map(|n| n.to_string()).chain((1..).map(|i| format!("{base}_{i}"))).find(|n| !taken(n));
        name.unwrap_or_default()
    };
    [pick("longitude", LON_NAMES), pick("latitude", LAT_NAMES)]
}

/// The names of a point layer's x and y columns in CSV written in a projected system: `x` and
/// `y`, which reading takes first when given a projected system, else `easting` and `northing`,
/// else `x_1` and `y_1` and so on, the first that no field has (ignoring case and spaces).
fn csv_projected_names(fields: &[Field]) -> [String; 2] {
    let taken = |name: &str| fields.iter().any(|f| f.name.trim().eq_ignore_ascii_case(name));
    let pick = |base: &str, other: &str| {
        let name = [base.to_string(), other.to_string()].into_iter().chain((1..).map(|i| format!("{base}_{i}"))).find(|n| !taken(n));
        name.unwrap_or_default()
    };
    [pick("x", "easting"), pick("y", "northing")]
}

/// A point layer's coordinate column names in CSV written in `crs`: longitude and latitude ones
/// for a geographic system, x and y ones for a projected one.
fn csv_names_in(fields: &[Field], crs: Crs) -> [String; 2] {
    if crs.is_geographic() { csv_coordinate_names(fields) } else { csv_projected_names(fields) }
}

/// A dataset as CSV text: its fields, and a point layer's longitude and latitude ([`CsvWriter`]).
pub fn to_csv(ds: &Dataset) -> Result<String> {
    to_csv_in(ds, Crs::LonLat)
}

/// As [`to_csv`], for a dataset whose coordinates are in `crs`: a projected system's go in x and y
/// columns ([`csv_projected_names`]).
pub fn to_csv_in(ds: &Dataset, crs: Crs) -> Result<String> {
    let mut out = Vec::new();
    write_csv(ds, crs, &mut out)?;
    String::from_utf8(out).map_err(|e| DataError::Format(e.to_string()))
}

/// [`to_csv_in`]'s text, written to `out`.
fn write_csv(ds: &Dataset, crs: Crs, out: &mut impl std::io::Write) -> Result<()> {
    write_csv_of(ds, Walk::held(ds).rows(None), crs, out)
}

/// `ds`'s CSV of `rows`, in `crs`'s coordinates.
fn write_csv_of<'a>(ds: &Dataset, rows: impl Iterator<Item = Row<'a>>, crs: Crs, out: &mut impl std::io::Write) -> Result<()> {
    let mut w = CsvWriter::new(out, &ds.fields, ds.geometry_type, crs)?;
    for row in rows {
        w.write_row(&row)?;
    }
    w.finish()?;
    Ok(())
}

/// Writes CSV a run of features at a time: a header of the fields, and for a point layer
/// longitude and latitude columns before them.
pub(crate) struct CsvWriter<W: std::io::Write> {
    /// Absent only while a row is written past it ([`CsvWriter::write_past`]), or after that
    /// failed.
    w: Option<csv::Writer<W>>,
    point: bool,
    /// The cells of each row: the header's.
    columns: usize,
}

impl<W: std::io::Write> CsvWriter<W> {
    /// Writes the header for `fields`, with coordinate columns for a point layer, named for
    /// `crs`, the system its features' coordinates are in ([`csv_names_in`]).
    pub(crate) fn new(out: W, fields: &[Field], geometry_type: GeometryType, crs: Crs) -> Result<Self> {
        let mut w = csv::Writer::from_writer(out);
        let point = geometry_type == GeometryType::Point;
        let mut head = Vec::new();
        if point {
            // The coordinate columns come first, before any attributes using recognised names.
            head.extend(csv_names_in(fields, crs));
        }
        head.extend(fields.iter().map(|f| csv_header(&f.name)));
        w.write_record(&head).map_err(csv_write_error)?;
        Ok(CsvWriter { w: Some(w), point, columns: head.len() })
    }

    /// Writes the next features, a row each.
    pub(crate) fn write(&mut self, features: &[crate::Feature]) -> Result<()> {
        features.iter().try_for_each(|f| self.write_row(&Row::held(f.as_row())))
    }

    /// Writes the next feature's row.
    fn write_row(&mut self, f: &Row<'_>) -> Result<()> {
        crate::progress::step(1)?;
        let mut row: Vec<(&str, Cow<'_, str>)> = Vec::with_capacity(f.values().len() + 2);
        if self.point {
            let c = f.geometry.as_deref().and_then(Geometry::label_point);
            row.push(("", c.map(|c| c.x.to_string()).unwrap_or_default().into()));
            row.push(("", c.map(|c| c.y.to_string()).unwrap_or_default().into()));
        }
        row.extend(f.values().map(csv_cell));
        if row.len() != self.columns {
            return Err(DataError::Format(format!("CSV: a row of {} cells under {} columns", row.len(), self.columns)));
        }
        // The `csv` crate takes a cell whole, so a guarded one is first joined to its
        // apostrophe: a row with a long one is written without it.
        if row.iter().any(|(guard, text)| !guard.is_empty() && text.len() > crate::capped::PIECE) {
            return self.write_past(&row);
        }
        let w = self.w.as_mut().ok_or_else(csv_stopped)?;
        for (guard, text) in &row {
            let written = if guard.is_empty() { w.write_field(text.as_bytes()) } else { w.write_field(format!("{guard}{text}")) };
            written.map_err(csv_write_error)?;
        }
        // Ends the row.
        w.write_record(None::<&[u8]>).map_err(csv_write_error)?;
        Ok(())
    }

    /// Writes `row` straight to the output, a long cell a piece at a time, once the rows before
    /// it are out of the `csv` writer.
    fn write_past(&mut self, row: &[(&str, Cow<'_, str>)]) -> Result<()> {
        let w = self.w.take().ok_or_else(csv_stopped)?;
        let mut out = w.into_inner().map_err(|e| DataError::from(e.into_error()))?;
        for (i, (guard, text)) in row.iter().enumerate() {
            if i > 0 {
                out.write_all(b",")?;
            }
            crate::interop::write_csv_cell(&mut out, guard, text)?;
        }
        out.write_all(b"\n")?;
        self.w = Some(csv::Writer::from_writer(out));
        Ok(())
    }

    /// Flushes the rows and gives the writer back.
    pub(crate) fn finish(self) -> Result<W> {
        self.w.ok_or_else(csv_stopped)?.into_inner().map_err(|e| DataError::from(e.into_error()))
    }
}

/// Keeps a CSV writer's I/O cause; format failures retain the CSV diagnostic.
fn csv_write_error(error: csv::Error) -> DataError {
    let message = error.to_string();
    match error.into_kind() {
        csv::ErrorKind::Io(error) => DataError::from(error),
        _ => DataError::Format(message),
    }
}

/// The error of a CSV writer used after one of its writes failed.
fn csv_stopped() -> DataError {
    DataError::Format("CSV: writing stopped at an earlier error".into())
}

// ---------------------------------------------------------------------------------------------
// Shapefile

/// A DBF picked by its path opens the Shapefile beside it when present, its `.shp` in whichever
/// ASCII case it is spelled; standalone tables return `None`.
pub fn shapefile_for_dbf(path: &Path) -> Option<std::path::PathBuf> {
    if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("dbf")) {
        return None;
    }
    crate::sidecar::find_one(path, "shp")
}

/// The `.prj` a Shapefile in `crs` is written with: `None` for a system WKT can't describe.
fn shapefile_prj(crs: Crs) -> Option<String> {
    if crs == Crs::LonLat { Some(WGS84_PRJ.to_string()) } else { crate::raster::wkt::to_wkt(crs) }
}

/// Finds the attributes beside a Shapefile, accepting every ASCII case of `.dbf` in whole
/// and streamed reads. A missing sidecar keeps the usual lowercase path for the error.
pub fn dbf_sidecar(path: &Path) -> std::path::PathBuf {
    DBF_SPELLINGS.iter().map(|e| path.with_extension(e)).find(|p| p.is_file()).unwrap_or_else(|| path.with_extension("dbf"))
}

/// Reads a Shapefile with an optional source CRS replacing its `.prj`, before any geometry is
/// converted. This changes only interpretation; the files on disk are never modified.
pub fn read_shapefile_in(path: &Path, name: &str, crs: Option<Crs>) -> Result<(Dataset, ReadReport)> {
    read_shapefile_with_encoding(path, name, crs, None)
}

/// Reads a Shapefile with optional CRS and dBASE encoding overrides.
pub fn read_shapefile_with_encoding(path: &Path, name: &str, crs: Option<Crs>, encoding: Option<&str>) -> Result<(Dataset, ReadReport)> {
    check_size_with(path, shapefile_too_large)?;
    let files = crate::sidecar::Sidecars::shapefile(path);
    let dbf = files.path("dbf");
    if !dbf.is_file() {
        return Err(DataError::Format(format!("Shapefile: {} is missing", dbf.display())));
    }
    check_size_with(&dbf, shapefile_too_large)?;
    let shx = files.existing("shx");
    if let Some(shx) = shx {
        check_size_with(shx, shapefile_too_large)?;
    }
    let mut notes = crate::loss::Notes::new();
    let shp = crate::provenance::read(path)?;
    let shx = match shx {
        Some(shx) => Some(crate::provenance::read(shx)?),
        None => None,
    };
    let dbf = crate::provenance::read(dbf)?;
    // The `.dbf`'s language driver, for what an unreadable `.cpg` falls back to.
    let ldid = dbf.get(29).copied().unwrap_or(0);
    // An encoding given for the `.dbf` replaces its `.cpg`, which is then not read.
    let cpg = if encoding.is_none() {
        let cpg = crate::dbf::read_cpg_at(files.existing("cpg").or(files.unreadable("cpg")), ldid, &mut notes)?;
        crate::dbf::unused_cst(cpg.as_deref(), ldid, || crate::dbf::has_cst(path), &mut notes);
        cpg
    } else {
        None
    };
    // A system given replaces the `.prj`, which is then not read, as for one read in place.
    let prj = if crs.is_none() { files.existing("prj").map(crate::raster::read_prj_file).transpose()?.flatten() } else { None };
    let parts = ShapefileParts { shp, shx, dbf, prj, cpg };
    let (ds, mut report) = read_shapefile_parts_with_encoding(parts, name, crs, encoding)?;
    report.messages.extend(notes.prefixed(name));
    report.messages.extend(files.other_shp_note());
    report.messages.extend(files.duplicates_read_note(|ext| match ext {
        "cpg" => encoding.is_none(),
        "prj" => crs.is_none(),
        _ => true,
    }));
    Ok((ds, report))
}

/// The files of a Shapefile besides its `.shp` that [`gather_shapefiles`] zips with it.
const SHAPEFILE_SIDECARS: [&str; 4] = ["dbf", "shx", "prj", "cpg"];

/// Gathers each Shapefile among files given together (several picked at once in the browser, or
/// dropped at once) into a zip that reads as a zipped Shapefile: a `.shp` with the `.dbf` of the
/// same base name, ignoring case, and its `.shx`, `.prj`, `.cpg` and `.cst` when they are there. The zip,
/// named after the `.shp`, takes its place; its parts go. Other files, and a `.shp` without its
/// `.dbf`, pass through as they came. A standalone `.dbf` with a `.cpg` or `.cst` is zipped with it too.
/// Extra spellings of a Shapefile sidecar become zero-byte entries so the ZIP reader can
/// refuse competing matches unless an explicit override replaces that sidecar.
/// Files whose parts are too large to read together (more than [`max_bytes`], or the zip
/// reader's limit) are left out, with an explanation in the messages returned with the files.
pub fn gather_shapefiles(files: Vec<(String, Vec<u8>)>) -> (Vec<(String, Vec<u8>)>, Vec<String>) {
    let ext_of = |n: &str| Path::new(n).extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default();
    let stem = |name: &str| name.rsplit_once('.').map_or(name, |(base, _)| base).to_ascii_lowercase();
    let sidecar = |files: &[Option<(String, Vec<u8>)>], base: &str, ext: &str| {
        files.iter().position(|f| f.as_ref().is_some_and(|(n, _)| ext_of(n) == ext && stem(n) == base))
    };
    // Files are taken out as they're zipped, so none is copied twice; each zip goes where its
    // `.shp` was.
    let mut files: Vec<Option<(String, Vec<u8>)>> = files.into_iter().map(Some).collect();
    // Only actual companions become presence markers; unrelated picker payloads pass through.
    let marker = |(name, bytes): (String, Vec<u8>)| {
        let bytes = if ext_of(&name) == "cst" { Vec::new() } else { bytes };
        (name, bytes)
    };
    let mut zips: Vec<Option<Vec<(String, Vec<u8>)>>> = files.iter().map(|_| None).collect();
    let mut shapefile_zips = std::collections::BTreeMap::new();
    for i in 0..files.len() {
        let Some(base) = files.get(i).and_then(Option::as_ref).filter(|(n, _)| ext_of(n) == "shp").map(|(n, _)| stem(n)) else {
            continue;
        };
        if sidecar(&files, &base, "dbf").is_none() {
            continue;
        }
        let mut parts: Vec<(String, Vec<u8>)> = files.get_mut(i).and_then(Option::take).into_iter().collect();
        for ext in SHAPEFILE_SIDECARS.into_iter().chain(["cst"]) {
            if let Some(part) = sidecar(&files, &base, ext).and_then(|j| files.get_mut(j)).and_then(Option::take) {
                parts.push(marker(part));
            }
        }
        if let Some(slot) = zips.get_mut(i) {
            shapefile_zips.entry(base).or_insert(i);
            *slot = Some(parts);
        }
    }
    // Carry the names of extra spellings after every .shp has had a chance at a companion.
    // Their bytes would count against the ZIP size limit even though the reader ignores them.
    for file in &mut files {
        let Some((name, _)) = file.as_ref() else { continue };
        if !SHAPEFILE_SIDECARS.contains(&ext_of(name).as_str()) {
            continue;
        }
        let Some(&i) = shapefile_zips.get(&stem(name)) else { continue };
        if let Some(parts) = zips.get_mut(i).and_then(Option::as_mut) {
            parts.extend(file.take().map(|(name, _)| (name, Vec::new())));
        }
    }
    // A standalone DBF's .cpg travels through the browser's Services inbox in the same zip.
    for i in 0..files.len() {
        let Some(base) = files.get(i).and_then(Option::as_ref).filter(|(n, _)| ext_of(n) == "dbf").map(|(n, _)| stem(n)) else {
            continue;
        };
        let companions: Vec<_> = ["cpg", "cst"].iter().filter_map(|ext| sidecar(&files, &base, ext)).collect();
        if companions.is_empty() {
            continue;
        }
        let mut parts: Vec<_> = files.get_mut(i).and_then(Option::take).into_iter().collect();
        for j in companions {
            parts.extend(files.get_mut(j).and_then(Option::take).map(marker));
        }
        if let Some(slot) = zips.get_mut(i) {
            *slot = Some(parts);
        }
    }
    // The zip must open again: within the read size and the zip reader's inflated total.
    // Read once for the whole run: it reads what the computer has free (#2431).
    let max = max_bytes();
    let limit = crate::zip::MAX_TOTAL.min(usize::try_from(max).unwrap_or(usize::MAX));
    let (mut out, mut problems) = (Vec::new(), Vec::new());
    for (file, parts) in files.into_iter().zip(zips) {
        out.extend(file);
        let Some(parts) = parts else {
            continue;
        };
        let shp = parts.first().map(|(n, _)| n.clone()).unwrap_or_else(|| "layer.shp".into());
        let zip_name = format!("{}.zip", Path::new(&shp).file_stem().and_then(|s| s.to_str()).unwrap_or("layer"));
        let total = parts.iter().fold(0usize, |sum, (_, b)| sum.saturating_add(b.len()));
        let refused = |why: String| {
            let shown = parts.iter().skip(1).take(10).map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(", ");
            let others = parts.len().saturating_sub(11);
            let others = if others > 0 { format!(" and {others} more") } else { String::new() };
            format!("{shp}: {why}; left out with its companions: {shown}{others}")
        };
        // Said by the limit it passed: the size read into memory (which follows the computer's
        // memory), or the most a zip expands to.
        if total as u64 > max {
            problems.push(refused(format!("its data files together: {}", too_large_said(total as u64, max))));
            continue;
        }
        if total > limit {
            problems.push(refused(format!(
                "its data files hold {} MiB in all; at most {} MiB is expanded from a zip",
                total.div_ceil(1 << 20),
                limit >> 20
            )));
            continue;
        }
        match crate::zip::write(&parts) {
            Ok(zip) if zip.len() as u64 <= max => out.push((zip_name, zip)),
            Ok(zip) => problems.push(refused(format!("zipped together: {}", too_large_said(zip.len() as u64, max)))),
            Err(e) => problems.push(refused(format!("its data files couldn't be zipped together: {e}"))),
        }
    }
    (out, problems)
}

/// The addresses of a Shapefile's files beside its `.shp`, by the `.shp`'s address (#1238): the
/// address with each of [`SHAPEFILE_SIDECARS`] in place of `.shp`, its extension in upper case
/// when the `.shp`'s is (`.SHP`), its query and fragment kept (a signed address stays signed).
/// `None` for an address whose path doesn't end in a file named `.shp`, for one without a scheme
/// (`rios.shp`, a file on this computer), and for one with no path after its host
/// (`https://x.org.shp`, `s3://bucket.shp`).
pub fn shapefile_part_urls(url: &str) -> Option<Vec<(&'static str, String)>> {
    let (path, rest) = url.split_at(url.find(['?', '#']).unwrap_or(url.len()));
    let stem = path.get(..path.len().checked_sub(4)?)?;
    let ext = path.get(stem.len()..)?;
    // A path after the host: `https://x.org.shp` names a host, whose parts would be other hosts.
    // A saved S3 connection's endpoint has its own `://`, so the check looks inside the wrapper.
    let has_path = crate::s3_address::inner(stem).split_once("://").is_some_and(|(_, rest)| rest.contains('/'));
    if !ext.eq_ignore_ascii_case(".shp") || stem.ends_with('/') || !has_path {
        return None;
    }
    let upper = ext == ".SHP";
    Some(
        SHAPEFILE_SIDECARS
            .iter()
            .map(|&e| (e, format!("{stem}.{}{rest}", if upper { e.to_ascii_uppercase() } else { e.to_string() })))
            .collect(),
    )
}

/// A Shapefile fetched by its files' addresses as one zipped Shapefile ([`gather_shapefiles`]):
/// the `.shp` named `file_name`, and the parts that answered, by extension. An error when the
/// `.dbf` isn't among them or they are too large to read together.
pub fn zip_shapefile_parts(file_name: &str, shp: Vec<u8>, parts: Vec<(&str, Vec<u8>)>) -> std::result::Result<Vec<u8>, String> {
    let stem = Path::new(file_name).file_stem().and_then(|s| s.to_str()).filter(|s| !s.is_empty()).unwrap_or("layer");
    if !parts.iter().any(|(e, _)| e.eq_ignore_ascii_case("dbf")) {
        return Err(format!("{stem}.shp: its .dbf isn't beside it"));
    }
    let mut files = vec![(format!("{stem}.shp"), shp)];
    files.extend(parts.into_iter().map(|(e, b)| (format!("{stem}.{}", e.to_ascii_lowercase()), b)));
    let (out, problems) = gather_shapefiles(files);
    out.into_iter()
        .find(|(n, _)| n.ends_with(".zip"))
        .map(|(_, b)| b)
        .ok_or_else(|| if problems.is_empty() { format!("{stem}.shp: its files couldn't be read together") } else { problems.join("; ") })
}

/// Whether a zip entry is a macOS resource fork (`__MACOSX/`, `._*`), which isn't read.
pub(crate) fn is_resource_fork(name: &str) -> bool {
    name.split('/').any(|part| part == "__MACOSX" || part.starts_with("._"))
}

/// Which of its optional parts (`.shx`, `.prj`, `.cpg`) each Shapefile in a zip lacks, beside it
/// by its name: what a Shapefile added by its `.shp` address (#1238) was read without, to say so.
/// One entry per `.shp` that lacks any, its name as in the zip, in name order. Only the `.shp`s
/// [`read_zip`] reads count: those with their `.dbf`, not a macOS resource fork, the first
/// [`MAX_ZIP_LAYERS`] in name order (the reader counts those it reads, so past a damaged one it
/// reads one more than these). Empty for bytes that aren't a zip.
pub fn shapefile_zip_lacks(bytes: &[u8]) -> Vec<(String, Vec<&'static str>)> {
    // The entries' names only: `want` sees each, and none is inflated.
    let names = std::cell::RefCell::new(Vec::new());
    if crate::zip::read_matching(bytes, |n| {
        if !is_resource_fork(n) {
            names.borrow_mut().push(n.to_string());
        }
        false
    })
    .is_err()
    {
        return Vec::new();
    }
    let names = names.into_inner();
    // A set: a served zip may hold up to 65,535 entries.
    let lower: std::collections::HashSet<String> = names.iter().map(|n| n.to_ascii_lowercase()).collect();
    // The Shapefiles the reader takes: in name order, with their `.dbf`, as many as it reads.
    let mut shps: Vec<(&String, String)> = names
        .iter()
        .filter(|n| n.to_ascii_lowercase().ends_with(".shp"))
        .filter_map(|n| Some((n, n.get(..n.len() - 4)?.to_ascii_lowercase())))
        .filter(|(_, s)| lower.contains(&format!("{s}.dbf")))
        .collect();
    shps.sort();
    shps.into_iter()
        .take(MAX_ZIP_LAYERS)
        .filter_map(|(n, s)| {
            let lacks: Vec<&'static str> = ["shx", "prj", "cpg"].into_iter().filter(|e| !lower.contains(&format!("{s}.{e}"))).collect();
            (!lacks.is_empty()).then(|| (n.clone(), lacks))
        })
        .collect()
}

/// Whether the zip reader reads a member named `n` as a layer (or a table): by its extension, not
/// a GeoTIFF or another raster, a nested zip, a `.pbf` other than an OpenStreetMap extract, nor a
/// macOS resource fork. A Shapefile's `.shp` and `.dbf` give it; their other parts don't.
pub(crate) fn gives_zip_layer(n: &str) -> bool {
    let e = Path::new(n).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    !is_resource_fork(n)
        && !is_zip_geotiff(n)
        && !is_zip_raster(n)
        && (matches!(e.as_str(), "shp" | "dbf")
            || (e == "pbf" && n.to_ascii_lowercase().ends_with(".osm.pbf"))
            || (!matches!(e.as_str(), "zip" | "pbf" | "shx" | "prj" | "cpg" | "mid" | "cst") && READ_EXTENSIONS.contains(&e.as_str())))
}

/// Whether a zip member is a GeoTIFF (`.tif`, `.tiff`), not a macOS resource fork.
fn is_zip_geotiff(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    (lower.ends_with(".tif") || lower.ends_with(".tiff")) && !is_resource_fork(name)
}

/// Whether a zip member is a non-GeoTIFF raster format RustGIS reads by itself
/// ([`crate::raster::READ_EXTENSIONS`]), excluding plain images (PNG, JPEG) and macOS resource
/// forks.
fn is_zip_raster(name: &str) -> bool {
    if is_resource_fork(name) {
        return false;
    }
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default();
    !matches!(ext.as_str(), "tif" | "tiff" | "png" | "jpg" | "jpeg") && crate::raster::READ_EXTENSIONS.contains(&ext.as_str())
}

/// Whether Add Data's `layer` names a GeoTIFF member of a zip rather than a layer: it ends in
/// `.tif` or `.tiff`.
pub fn is_zip_geotiff_layer(layer: &str) -> bool {
    let layer = layer.trim().to_ascii_lowercase();
    layer.ends_with(".tif") || layer.ends_with(".tiff")
}

/// At most this many member names are written in a notice; the rest are counted.
const NAMED_MEMBERS: usize = 20;

/// At most this many non-GeoTIFF raster member names are written in a notice; the rest are counted.
const NAMED_RASTERS: usize = 5;

/// Longest member name written in a notice, in characters.
const NAME_CHARS: usize = 80;

/// A member name of the archive (which is untrusted) as a notice writes it: control characters
/// taken out and at most [`NAME_CHARS`] characters, an ellipsis ending a longer one.
fn name_said(name: &str) -> String {
    let clean: String = name.chars().filter(|c| !c.is_control()).collect();
    if clean.chars().count() > NAME_CHARS { format!("{}…", clean.chars().take(NAME_CHARS).collect::<String>()) } else { clean }
}

/// A member path as a raster notice writes it: control characters taken out and kept within
/// [`NAME_CHARS`] characters, trimming the middle when longer so the filename and extension stay
/// visible (for example to tell a `.ctl` from its same-stem `.dat` inside a long folder path).
fn raster_name_said(name: &str) -> String {
    let clean: Vec<char> = name.chars().filter(|c| !c.is_control()).collect();
    if clean.len() <= NAME_CHARS {
        return clean.into_iter().collect();
    }
    let tail_len = NAME_CHARS / 2;
    let head_len = NAME_CHARS - tail_len;
    let head: String = clean.iter().take(head_len).collect();
    let tail: String = clean.iter().skip(clean.len().saturating_sub(tail_len)).collect();
    format!("{head}…{tail}")
}

/// An error from reading the archive's members, which names them, without control characters and
/// at most a few hundred characters.
fn error_said(text: &str) -> String {
    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
    if clean.chars().count() > 4 * NAME_CHARS { format!("{}…", clean.chars().take(4 * NAME_CHARS).collect::<String>()) } else { clean }
}

/// `names` (at most `limit`, each formatted by `say`) with the count of the rest.
fn names_said_with(names: &[String], limit: usize, say: impl Fn(&str) -> String) -> String {
    let shown: Vec<String> = names.iter().take(limit).map(|n| say(n)).collect();
    let more = names.len().saturating_sub(limit);
    if more > 0 { format!("{}, and {more} more", shown.join(", ")) } else { shown.join(", ") }
}

/// `names` (at most [`NAMED_MEMBERS`], each as [`name_said`] writes it) with the count of the rest.
fn names_said(names: &[String]) -> String {
    names_said_with(names, NAMED_MEMBERS, name_said)
}

/// What a zip says of the GeoTIFF members it holds that its layers leave out.
fn geotiffs_said(names: &[String]) -> String {
    let (count, first) = (names.len(), names.first().map_or_else(String::new, |n| name_said(n)));
    let what = if count == 1 { "member" } else { "members" };
    format!("{count} GeoTIFF {what} not added ({}): name one with \"layer\", such as {first}", names_said(names))
}

/// What a zip says of the non-GeoTIFF raster members it holds that its layers leave out, naming
/// any same-stem companion (such as a `.dat` beside a GrADS `.ctl`) skipped with a member.
fn rasters_said(rasters: &[(String, Vec<String>)]) -> String {
    let count = rasters.len();
    let (what, them, themselves) = if count == 1 { ("member", "it", "itself") } else { ("members", "them", "themselves") };
    let shown: Vec<String> = rasters
        .iter()
        .take(NAMED_RASTERS)
        .map(|(name, companions)| {
            let name = raster_name_said(name);
            if companions.is_empty() {
                name
            } else {
                format!("{name} (with {})", names_said_with(companions, NAMED_RASTERS, raster_name_said))
            }
        })
        .collect();
    let more = count.saturating_sub(NAMED_RASTERS);
    let list = if more > 0 { format!("{}, and {more} more", shown.join(", ")) } else { shown.join(", ") };
    format!("{count} raster {what} not added ({list}): unzip {them} and add {them} by {themselves}")
}

/// What a zip says of all unread raster members (GeoTIFFs and other raster formats), in one notice.
fn unread_rasters_said(geotiffs: &[String], rasters: &[(String, Vec<String>)]) -> Option<String> {
    let mut parts = Vec::new();
    if !geotiffs.is_empty() {
        parts.push(geotiffs_said(geotiffs));
    }
    if !rasters.is_empty() {
        parts.push(rasters_said(rasters));
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// The names of a zip's files (no folders, no macOS resource forks), in name order. Nothing is
/// inflated.
fn zip_file_names(bytes: &[u8]) -> std::result::Result<Vec<String>, String> {
    let names = std::cell::RefCell::new(Vec::new());
    crate::zip::read_matching(bytes, |n| {
        if !is_resource_fork(n) {
            names.borrow_mut().push(n.to_string());
        }
        false
    })?;
    let mut names = names.into_inner();
    names.sort();
    names.dedup();
    Ok(names)
}

/// A GeoTIFF read from a zip: the raster, and the member's bytes, which a project keeps as they
/// are.
pub struct ZipGeoTiff {
    pub raster: crate::raster::Raster,
    pub bytes: std::sync::Arc<Vec<u8>>,
    /// The member's file name, without its folders.
    pub file_name: String,
}

/// The GeoTIFF member of a zip that `want` names, read as a raster: by its path, or by its file
/// name when only one member has it (not told apart by case). Only that member and its
/// `.aux.xml` sidecar are inflated, within the memory a zip's members are read in; the sidecar
/// is applied as one beside a file is (this session only: said), and so is a world file in the zip
/// with the `.prj` beside it; a `.ovr` in the zip, which isn't read, is said. Inflating one member
/// can't be interrupted.
pub fn read_zip_geotiff(zip_name: &str, bytes: &[u8], want: &str) -> Result<ZipGeoTiff> {
    let fail = |why: String| DataError::Format(format!("{zip_name}: {why}"));
    let files = zip_file_names(bytes).map_err(|e| fail(error_said(&e)))?;
    let geotiffs: Vec<String> = files.iter().filter(|n| is_zip_geotiff(n)).cloned().collect();
    let want = want.trim();
    let leaf = |n: &str| n.rsplit('/').next().unwrap_or(n).to_ascii_lowercase();
    let mut found: Vec<&String> = geotiffs.iter().filter(|n| n.eq_ignore_ascii_case(want)).collect();
    if found.is_empty() && !want.contains('/') {
        found = geotiffs.iter().filter(|n| leaf(n) == leaf(want)).collect();
    }
    let member = match found.as_slice() {
        [one] => (*one).clone(),
        [] => {
            let held = if geotiffs.is_empty() { "none".to_string() } else { names_said(&geotiffs) };
            return Err(fail(format!("no GeoTIFF member '{}' (GeoTIFF members: {held})", name_said(want))));
        }
        many => {
            let paths: Vec<String> = many.iter().map(|n| (*n).clone()).collect();
            return Err(fail(format!(
                "'{}' is in {} places in the archive; give its path: {}",
                name_said(want),
                paths.len(),
                names_said(&paths)
            )));
        }
    };
    let beside = |paths: Vec<std::path::PathBuf>| -> Vec<String> {
        let wanted: Vec<String> = paths.iter().map(|p| p.to_string_lossy().replace('\\', "/").to_ascii_lowercase()).collect();
        files.iter().filter(|n| wanted.contains(&n.to_ascii_lowercase())).cloned().collect()
    };
    // The sidecars there are, in the order GDAL reads them (`x.tif.aux.xml`, then `x.aux.xml`).
    let sidecars: Vec<String> =
        crate::raster::pam::sidecar_paths(Path::new(&member)).into_iter().filter_map(|p| beside(vec![p]).into_iter().next()).collect();
    // The member, then the sidecars one at a time in that order, only until one parses, all within
    // the memory a zip's members are read in: a fallback that isn't needed is never inflated, and
    // one that can't be (damaged, over what is left) is skipped and named like an invalid one.
    let mut left = csv_memory_budget();
    // Of members with one name only the last is inflated (as an unzip leaves it), and a sidecar
    // past what one may hold is refused before it is.
    let one = |name: &str, left: usize, each: usize| {
        let seen = std::cell::Cell::new(0usize);
        crate::zip::read_matching(bytes, |n| {
            seen.set(seen.get() + usize::from(n == name));
            false
        })?;
        let (count, nth) = (seen.get(), std::cell::Cell::new(0usize));
        let last = |n: &str| {
            n == name && {
                nth.set(nth.get() + 1);
                nth.get() == count
            }
        };
        let mut got = crate::zip::read_matching_each_within(bytes, last, left, each)?;
        got.pop().map(|(_, data)| data).ok_or_else(|| "it couldn't be read".to_string())
    };
    let data = one(&member, left, usize::MAX).map_err(|e| fail(error_said(&e)))?;
    left = left.saturating_sub(data.len());
    let pam_most = usize::try_from(crate::raster::pam::MAX_BYTES).unwrap_or(usize::MAX);
    let candidates = sidecars.iter().map(|name| {
        let read = one(name, left, pam_most).inspect(|d| left = left.saturating_sub(d.len())).map_err(|e| error_said(&e));
        (name_said(name), read)
    });
    let (pam, sidecar) = crate::raster::pam::read_archived(candidates);
    let file_name = member.rsplit('/').next().unwrap_or(&member).to_string();
    let mut raster = crate::raster::read_tiff_with_sidecar(&file_name, &data, pam.as_ref())?;
    raster.source = Some(format!("{zip_name}/{member}"));
    // A project keeps the member as the zip holds it and reads it again without the sidecar, so
    // what the sidecar says (no-data, band names, classes, a scale, a system or a place) applies
    // to this session only.
    if let (Some(pam), Some(sidecar)) = (&pam, &sidecar)
        && (!pam.bands.is_empty() || pam.crs.is_some() || pam.transform.is_some())
    {
        raster.lost.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedArchivedSidecar,
            format!("{sidecar}: its settings apply to this session only; the project keeps the GeoTIFF as it is in the zip"),
        ));
    }
    // Its world file places a GeoTIFF without coordinates of its own, in the system of the `.prj`
    // beside it, as when the GeoTIFF is unzipped and added by itself: each name in turn, as
    // written, else in any case, so a stray `.tfw` doesn't hide a good `.wld`.
    const MAX_CASE_VARIANTS: usize = 4;
    let spelled =
        |paths: Vec<std::path::PathBuf>| -> Vec<String> { paths.iter().map(|p| p.to_string_lossy().replace('\\', "/")).collect() };
    let world_names = spelled(crate::raster::world::names(Path::new(&member)));
    let world_most = usize::try_from(crate::raster::world::MAX_BYTES).unwrap_or(usize::MAX);
    let mut world: Option<(String, std::result::Result<crate::raster::world::WorldFile, String>)> = None;
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut try_world = |name: &str| -> bool {
        let read = one(name, left, world_most)
            .inspect(|d| left = left.saturating_sub(d.len()))
            .map_err(|e| error_said(&e))
            .and_then(|d| String::from_utf8(d).map_err(|_| "it isn't text".to_string()))
            .and_then(|t| crate::raster::world::WorldFile::parse(&t));
        let ok = read.is_ok();
        if ok || world.is_none() {
            world = Some((name.to_string(), read));
        }
        ok
    };
    let mut matched = false;
    for w in &world_names {
        if files.contains(w) && seen.insert(w.as_str()) && try_world(w) {
            matched = true;
            break;
        }
    }
    let mut skipped_world = 0usize;
    if !matched {
        let mut tried_lower: std::collections::HashSet<String> = std::collections::HashSet::new();
        'spellings: for w in &world_names {
            if !tried_lower.insert(w.to_ascii_lowercase()) {
                continue;
            }
            let mut count = 0usize;
            for f in files.iter().filter(|f| f.eq_ignore_ascii_case(w)) {
                if seen.contains(f.as_str()) {
                    continue;
                }
                if count < MAX_CASE_VARIANTS {
                    seen.insert(f.as_str());
                    count += 1;
                    if try_world(f) {
                        break 'spellings;
                    }
                } else {
                    skipped_world += 1;
                }
            }
        }
    }
    if let Some((name, read)) = world {
        let prj_names = spelled(vec![Path::new(&member).with_extension("prj"), Path::new(&member).with_extension("PRJ")]);
        let prj = prj_names
            .iter()
            .find(|w| files.contains(*w))
            .or_else(|| prj_names.iter().find_map(|w| files.iter().find(|f| f.eq_ignore_ascii_case(w))))
            .cloned();
        let unplaced = !raster.georeferenced;
        // The last member inflated: nothing after it takes from what is left.
        let prj_crs = || match prj.as_deref().map(|p| one(p, left, 1 << 20)) {
            None => crate::raster::prj_crs(None, false),
            Some(Ok(d)) => crate::raster::prj_crs(String::from_utf8(d).ok().as_deref(), true),
            // Damaged, or past what may be inflated: said as the zip's reader says it.
            Some(Err(e)) => Ok((None, vec![crate::loss::Note::plain(error_said(&e))])),
        };
        let prj_name = Path::new(&file_name).with_extension("prj").to_string_lossy().into_owned();
        let put_prj = format!("put a .prj named {} in the zip beside it", name_said(&prj_name));
        raster = crate::raster::place_by_world_file(
            &name_said(&name),
            read,
            raster,
            prj_crs,
            &put_prj,
            crate::loss::LossCode::DroppedArchivedSidecar,
        )?;
        // A project keeps the member as the zip holds it and reads it again without them.
        if unplaced && raster.georeferenced {
            raster.lost.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedArchivedSidecar,
                format!(
                    "{} and {}: the place they give applies to this session only; the project keeps the GeoTIFF as it is in the zip",
                    name_said(&name),
                    name_said(prj.as_deref().unwrap_or_default())
                ),
            ));
        }
    }
    if skipped_world > 0 {
        let (spellings, were) = if skipped_world == 1 { ("spelling", "was") } else { ("spellings", "were") };
        raster.lost.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedArchivedSidecar,
            format!("{skipped_world} more world-file {spellings} beside {} in the zip {were} not tried", name_said(&member)),
        ));
    }
    // Beside the member and not read: its external overviews (not read whether unzipped or not).
    let ovr = beside(vec![std::path::PathBuf::from(format!("{member}.ovr"))]);
    if !ovr.is_empty() {
        let (are, them) = if ovr.len() == 1 { ("is", "it") } else { ("are", "them") };
        raster.lost.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedArchivedSidecar,
            format!("{} in the archive {are} not read; external .tif.ovr overviews aren't read for a GeoTIFF added by itself either, so unzipping won't use {them}", names_said(&ovr)),
        ));
    }
    Ok(ZipGeoTiff { raster, bytes: std::sync::Arc::new(data), file_name })
}

/// Most layers and standalone tables read together from one zip archive.
pub const MAX_ZIP_LAYERS: usize = 32;

/// A text table has matching CSV records, or an identifier-only header for an empty table.
/// Read records rather than counting separators: quoted commas and embedded newlines belong
/// to cells. A one-line prose readme with punctuation isn't an empty GTFS table.
fn delimited_table_columns(text: &str) -> usize {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.chars().take(4096).any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')) {
        return 0;
    }
    let mut reader = csv::ReaderBuilder::new().delimiter(sniff_delimiter(text)).from_reader(text.as_bytes());
    let Ok(headers) = reader.headers() else { return 0 };
    let columns = headers.len();
    if columns == 0 {
        return 0;
    }
    let identifiers = headers.iter().all(|name| !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_'));
    match reader.records().next() {
        Some(Ok(row)) if row.len() == columns && (columns > 1 || identifiers) => columns,
        None if identifiers => columns,
        _ => 0,
    }
}

/// Reads the vector data in a zip archive: each Shapefile in it (its `.shp` with the `.dbf`,
/// `.shx` and `.prj` beside it), then every other file the readers understand (GeoJSON, CSV,
/// GeoParquet, FlatGeobuf…; unpaired `.dbf` files become tables, and `.txt` files that sniff as
/// delimited text become tables or points), at most [`MAX_ZIP_LAYERS`] layers and tables together.
/// Folders inside are fine; macOS
/// resource forks (`__MACOSX/`, `._*`) are ignored.
pub fn read_zip(file_name: &str, bytes: &[u8]) -> Result<Vec<(Dataset, ReadReport)>> {
    read_zip_in(file_name, bytes, None)
}

/// Reads a ZIP, optionally overriding the source CRS of its Shapefiles, delimited text, workbooks
/// and LandXML (the columns and separator of its tables are [`read_zip_layers`]'s).
/// Other formats retain their own coordinate systems; a CityJSON model takes it only when it names none RustGIS
/// knows. The override is applied before reading any shapes. Cancellation is checked between
/// archive members and records; inflating one member cannot be interrupted mid-decompression.
pub fn read_zip_in(file_name: &str, bytes: &[u8], crs: Option<Crs>) -> Result<Vec<(Dataset, ReadReport)>> {
    read_zip_budget(file_name, bytes, crs, &mut csv_memory_budget())
}

/// [`read_zip_in`] with each layer's KML styles, for adding the layers drawn as their files say,
/// and with `opts` for the zip's delimited members and its workbooks' first sheets: the `x`, `y`
/// and `wkt` columns and the `delimiter` apply as when the member is added by itself, and `crs`
/// as [`read_zip_in`] says. A table that lacks a column named is read without them, with a notice
/// naming it and the column; other members ignore the columns and the delimiter.
pub fn read_zip_layers(file_name: &str, bytes: &[u8], opts: &CsvOptions) -> Result<Vec<LayerRead>> {
    read_zip_layers_with_encoding(file_name, bytes, opts, None)
}

/// Reads the layers of a ZIP, optionally overriding the encoding of its dBASE members.
/// Refuses the archive before opening layers if case-insensitive Shapefile component matches
/// are ambiguous, including distinct member names that decoded to the same text.
pub fn read_zip_layers_with_encoding(file_name: &str, bytes: &[u8], opts: &CsvOptions, encoding: Option<&str>) -> Result<Vec<LayerRead>> {
    read_zip_layers_budget(file_name, bytes, opts, &mut csv_memory_budget(), encoding)
}

/// Whether a zip member's path ends as a vector tile set's do, `…/<z>/<x>/<y>.pbf`.
fn is_tile_path(n: &str) -> bool {
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    let mut parts = n.rsplit('/');
    let y = parts.next().and_then(|leaf| leaf.get(..leaf.len().saturating_sub(4)).filter(|_| leaf.to_ascii_lowercase().ends_with(".pbf")));
    y.is_some_and(digits) && parts.next().is_some_and(digits) && parts.next().is_some_and(digits)
}

/// [`read_zip_layers_budget`] without the styles.
fn read_zip_budget(file_name: &str, bytes: &[u8], crs: Option<Crs>, budget: &mut usize) -> Result<Vec<(Dataset, ReadReport)>> {
    Ok(read_zip_layers_budget(file_name, bytes, &CsvOptions { crs, ..Default::default() }, budget, None)?
        .into_iter()
        .map(|l| (l.dataset, l.report))
        .collect())
}

/// Delimited, dBASE, workbook, LandXML and multi-layer members (KML, GPX and the like) share one
/// allowance, including gzip members whose text is nested in ZIP.
fn read_zip_layers_budget(
    file_name: &str,
    bytes: &[u8],
    opts: &CsvOptions,
    budget: &mut usize,
    encoding: Option<&str>,
) -> Result<Vec<LayerRead>> {
    // Its bytes are held whole already: within what a file read whole may take.
    let max = max_bytes();
    if bytes.len() as u64 > max {
        return Err(DataError::Format(file_too_large(file_name, bytes.len() as u64, max)));
    }
    read_zip_source(file_name, bytes, opts, budget, encoding, &mut ZipRows::reserve())
}

/// [`read_zip_layers_with_encoding`] of the zip `file` on this computer, read from the file a member
/// at a time, so the archive isn't held in memory: its Shapefiles' `.shp` and `.dbf` as they inflate,
/// its other members whole as [`read_zip_layers`] reads them.
/// Its members are read from the file more than once (a Shapefile's `.dbf` twice, each checked
/// against its checksum): a file that changes while it is read (its size or time) is refused rather
/// than read as a mix of two archives. It is refused past [`max_bytes`], as a zip read whole is, by
/// the size it has when its reading starts, so the archive admitted is the one read.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_zip_layers_file(file_name: &str, file: &std::fs::File, opts: &CsvOptions, encoding: Option<&str>) -> Result<Vec<LayerRead>> {
    let stamp = || file.metadata().ok().map(|m| (m.len(), m.modified().ok()));
    let start = file.metadata()?;
    let before = Some((start.len(), start.modified().ok()));
    let max = max_bytes();
    if start.len() > max {
        return Err(DataError::Format(file_too_large(file_name, start.len(), max)));
    }
    let reads = read_zip_source(file_name, file, opts, &mut csv_memory_budget(), encoding, &mut ZipRows::reserve())?;
    if stamp() != before {
        return Err(DataError::Format(format!(
            "{file_name}: the archive changed while it was read; add it again once nothing is writing to it"
        )));
    }
    Ok(reads)
}

/// What the rows of a zip's Shapefiles may hold, all its layers together: the whole-read budget
/// ([`crate::source::read_budget`]), as a GeoPackage or GeoJSON read whole is held to it.
struct ZipRows {
    left: usize,
    budget: u64,
    cap: Option<u64>,
    _reserved: Option<crate::source::read_budget::Reserved>,
}

impl ZipRows {
    /// The whole-read budget, reserved until the archive is read.
    fn reserve() -> ZipRows {
        let reserved = crate::source::read_budget::reserve();
        let (budget, cap) = (reserved.bytes(), reserved.cap());
        ZipRows { left: usize::try_from(budget).unwrap_or(usize::MAX), budget, cap, _reserved: Some(reserved) }
    }

    /// `budget` bytes, as if reserved.
    #[cfg(test)]
    fn within(budget: u64) -> ZipRows {
        ZipRows { left: usize::try_from(budget).unwrap_or(usize::MAX), budget, cap: None, _reserved: None }
    }

    /// What is said of the layer `name` refused past it.
    fn refusal(&self, name: &str) -> DataError {
        DataError::Format(crate::source::whole_read_refusal_of(name, self.budget, self.cap))
    }
}

/// The layers of the zip `archive` ([`read_zip_layers_budget`]). A Shapefile's `.shp` and `.dbf`
/// are read as they inflate ([`read_zip_shapefile`]), never whole, and its rows are held to
/// `rows`, with what it holds to read them. The other members are inflated whole. What every
/// member expands to stays within [`crate::zip::MAX_TOTAL`] together, as when they were all
/// inflated whole, which bounds how much the read inflates.
fn read_zip_source<S: crate::zip::Source + ?Sized>(
    file_name: &str,
    archive: &S,
    opts: &CsvOptions,
    budget: &mut usize,
    encoding: Option<&str>,
    rows: &mut ZipRows,
) -> Result<Vec<LayerRead>> {
    let crs = opts.crs;
    // The tables' options: not every member holds the columns given.
    let member = CsvOptions { columns_optional: true, ..opts.clone() };
    let columns_given = [&opts.x, &opts.y, &opts.wkt].into_iter().any(|n| n.as_deref().is_some_and(|n| !n.trim().is_empty()));
    // The tables read with columns given, and those of them that lacked a column named, each with which.
    let mut tables_given = 0usize;
    let mut tables_lacking: Vec<String> = Vec::new();
    if let Some(c) = crs {
        c.transformer().map_err(DataError::Format)?;
    }
    let lower = |n: &str| n.to_ascii_lowercase();
    let ext_of = |n: &str| Path::new(n).extension().and_then(|e| e.to_str()).map(lower).unwrap_or_default();
    // Sidecar files by their path without the extension, compared without regard to case.
    let stem = |n: &str| lower(n.get(..n.len().saturating_sub(ext_of(n).len() + 1)).unwrap_or(n));
    // Stems of GrADS descriptors (`.ctl`), so a companion `.dat` beside one isn't inflated as
    // delimited text; it is named with its `.ctl` in the unread-rasters notice. Names only,
    // nothing inflated.
    let ctl_stems = std::cell::RefCell::new(std::collections::HashSet::new());
    let _ = crate::zip::entries(&mut archive.reader(), |n| {
        if !is_resource_fork(n) && ext_of(n) == "ctl" {
            ctl_stems.borrow_mut().insert(stem(n));
        }
        false
    });
    let ctl_stems = ctl_stems.into_inner();
    // A `.pbf` is read only as an OpenStreetMap extract (`.osm.pbf`): a vector tile set's
    // `z/x/y.pbf` files aren't extracted at all.
    let geodatabase = std::cell::Cell::new(false);
    // Members of formats read when added by themselves that aren't read from a zip, said: a zip
    // inside the zip, and a `.pbf` that isn't an extract (a service's page). A tile set's
    // `z/x/y.pbf` files are left out without a word. Names only.
    let left_inside: std::cell::RefCell<Vec<String>> = std::cell::RefCell::new(Vec::new());
    let cst_names = std::cell::RefCell::new(std::collections::BTreeSet::new());
    // GeoTIFF and other raster members, which a zip's layers don't hold: named, never inflated.
    let geotiffs = std::cell::RefCell::new(Vec::new());
    let rasters = std::cell::RefCell::new(Vec::new());
    let ctl_dats = std::cell::RefCell::new(std::collections::BTreeMap::<String, Vec<String>>::new());
    let wanted = |n: &str| {
        if crate::progress::check().is_err() {
            return false;
        }
        if !is_resource_fork(n) && n.split('/').any(|part| part.to_ascii_lowercase().ends_with(".gdb")) {
            geodatabase.set(true);
            return false;
        }
        let e = ext_of(n);
        if encoding.is_some() && matches!(e.as_str(), "cpg" | "cst") {
            return false;
        }
        if e == "cst" && !is_resource_fork(n) {
            cst_names.borrow_mut().insert(lower(n));
            return false; // Presence only: never inflate or validate this optional member.
        }
        if !is_resource_fork(n) {
            if e == "zip" {
                left_inside.borrow_mut().push(format!("{n} (a zip inside the zip: extract it and add it by itself)"));
            } else if e == "pbf" && !lower(n).ends_with(".osm.pbf") && !is_tile_path(n) {
                left_inside.borrow_mut().push(format!("{n} (a .pbf that isn't an OpenStreetMap extract: extract it and add it by itself)"));
            }
        }
        if is_zip_geotiff(n) {
            geotiffs.borrow_mut().push(n.to_string());
            return false;
        }
        if is_zip_raster(n) {
            rasters.borrow_mut().push(n.to_string());
            return false;
        }
        if !is_resource_fork(n) && e == "dat" && ctl_stems.contains(&stem(n)) {
            ctl_dats.borrow_mut().entry(stem(n)).or_default().push(n.to_string());
            return false;
        }
        !is_resource_fork(n)
            && (matches!(e.as_str(), "shp" | "shx" | "dbf" | "prj" | "cpg" | "mid")
                || (e == "pbf" && lower(n).ends_with(".osm.pbf"))
                || (!matches!(e.as_str(), "zip" | "pbf") && READ_EXTENSIONS.contains(&e.as_str())))
    };
    let archive_error = |e: String| DataError::Format(format!("{file_name}: {e}"));
    let entries = crate::zip::entries(&mut archive.reader(), wanted).map_err(archive_error)?;
    crate::progress::check()?;
    // Entries are taken out as they're used; only their places in the archive are held.
    let mut entries: Vec<Option<crate::zip::Entry>> = entries.into_iter().map(Some).collect();
    // What the members read whole may take, all together.
    let inflated = std::cell::Cell::new(crate::zip::MAX_TOTAL);
    let inflate = |entry: &crate::zip::Entry| {
        let mut left = inflated.get();
        let bytes = crate::zip::inflate(archive.reader(), entry, &mut left).map_err(archive_error);
        inflated.set(left);
        bytes
    };
    // A member the read leaves unused is still checked whole (its size and checksum), as when every
    // member was inflated whole, without holding it.
    let check = |entry: &crate::zip::Entry| {
        let mut left = inflated.get();
        let checked = crate::zip::check(archive.reader(), entry, &mut left).map_err(archive_error);
        inflated.set(left);
        checked
    };
    if let Some(encoding) = encoding
        && entries.iter().flatten().any(|e| ext_of(&e.name) == "dbf")
    {
        crate::dbf::DbfEncoding::parse(encoding)?;
    }
    let mut shps: Vec<String> = entries.iter().flatten().filter(|e| ext_of(&e.name) == "shp").map(|e| e.name.clone()).collect();
    shps.sort();
    let shp_stems: std::collections::BTreeSet<_> = shps.iter().map(|n| stem(n)).collect();
    // Refuse before taking any parts: choosing the first matching DBF can silently assign
    // another layer's attributes when names collide after decoding or case folding (#4550).
    {
        let mut seen = std::collections::BTreeMap::<_, &str>::new();
        for name in entries.iter().flatten().map(|e| &e.name) {
            crate::progress::check()?;
            let ext = ext_of(name);
            // Keep this in sync with the `wanted` filter and the sidecars read by `take` below.
            let used = match ext.as_str() {
                "shp" | "dbf" | "shx" => true,
                "prj" => crs.is_none(),
                "cpg" => encoding.is_none(),
                _ => false,
            };
            if !used {
                continue;
            }
            let Some(base) = shp_stems.get(&stem(name)) else { continue };
            let key = (base, ext);
            if let Some(first) = seen.get(&key) {
                return Err(DataError::Format(format!(
                    "{file_name}: ambiguous Shapefile members '{}' and '{}' match the same .{} component; rename each Shapefile and its sidecars to distinct matching basenames and re-zip the archive",
                    name_said(first),
                    name_said(name),
                    key.1
                )));
            }
            seen.insert(key, name.as_str());
        }
    }
    let take = |entries: &mut Vec<Option<crate::zip::Entry>>, base: &str, ext: &str| -> Option<crate::zip::Entry> {
        entries.iter_mut().find(|e| e.as_ref().is_some_and(|e| ext_of(&e.name) == ext && stem(&e.name) == base))?.take()
    };
    let cst_names = cst_names.into_inner();
    let mut out = Vec::new();
    // Members that couldn't be read are skipped, and said in the first layer's report.
    let mut skipped: Vec<String> = left_inside.into_inner();
    // Members whose expanded size passes the member, archive or per-file limit, reported with
    // `LossCode::DroppedOverLimit` while the other members still open (#5515).
    let mut over_limit: Vec<String> = Vec::new();
    // In-limit members of groups skipped for another oversized member, CRC-checked once at least
    // one layer opens so damaged core or sidecar members still refuse the archive without
    // inflating forged central-directory sizes on an archive with no readable layers (#5515).
    let mut deferred_checks: Vec<crate::zip::Entry> = Vec::new();
    // When any member of a group exceeds its limit, skip the whole group without consuming budget
    // for the oversized member(s), record every over-limit reason, and defer CRC checks for each
    // in-limit member until we know whether another layer opened (#5515).
    let skip_over_limit_group =
        |parts: &[Option<&crate::zip::Entry>], over_limit: &mut Vec<String>, deferred_checks: &mut Vec<crate::zip::Entry>| -> bool {
            let mut room = inflated.get();
            let mut any_over = false;
            let mut fits: Vec<crate::zip::Entry> = Vec::new();
            for part in parts.iter().flatten() {
                if let Some(why) = crate::zip::over_limit(part, room) {
                    over_limit.push(why);
                    any_over = true;
                } else {
                    room -= usize::try_from(part.size).unwrap_or(usize::MAX);
                    fits.push((*part).clone());
                }
            }
            if any_over {
                deferred_checks.extend(fits);
            }
            any_over
        };
    // KML and KMZ members with ground overlays, which aren't drawn from a zip: each, and how many.
    let mut overlays_left: Vec<(String, usize)> = Vec::new();
    for n in shps {
        if out.len() >= MAX_ZIP_LAYERS {
            skipped.push(format!("{n} (past the {MAX_ZIP_LAYERS}-layer limit)"));
            // Its `.dbf` goes with it, as a read one's does: it isn't a table of its own.
            if let Some(dbf) = take(&mut entries, &stem(&n), "dbf") {
                if let Some(why) = crate::zip::over_limit(&dbf, inflated.get()) {
                    over_limit.push(why);
                } else {
                    check(&dbf)?;
                }
            }
            continue;
        }
        let base = stem(&n);
        let name = Path::new(&n).file_stem().and_then(|s| s.to_str()).unwrap_or("layer").to_string();
        let Some(dbf) = take(&mut entries, &base, "dbf") else {
            skipped.push(format!("{n} (no .dbf beside it)"));
            continue;
        };
        // Never so: the `.shp` named is this stem's only one, as the names were checked above.
        let Some(shp) = take(&mut entries, &base, "shp") else {
            if let Some(why) = crate::zip::over_limit(&dbf, inflated.get()) {
                over_limit.push(why);
            } else {
                check(&dbf)?;
            }
            skipped.push(format!("{n} (no .shp beside it)"));
            continue;
        };
        let shx = take(&mut entries, &base, "shx");
        let prj_entry = take(&mut entries, &base, "prj");
        let cpg_entry = take(&mut entries, &base, "cpg");
        if skip_over_limit_group(
            &[prj_entry.as_ref(), cpg_entry.as_ref(), shx.as_ref(), Some(&shp), Some(&dbf)],
            &mut over_limit,
            &mut deferred_checks,
        ) {
            continue;
        }
        let prj = prj_entry.map(|e| inflate(&e)).transpose()?.map(|b| String::from_utf8_lossy(&b).into_owned());
        let cpg = cpg_entry.map(|e| inflate(&e)).transpose()?;
        // What the read holds besides its rows, refused for the budget before it is inflated: the
        // `.shx`, and the two members' windows. A read refused for the budget leaves its members
        // unchecked, as [`read_zip_shapefile`] does.
        let fixed = shx.as_ref().map_or(0, |e| e.size).saturating_add(2 * crate::zip::STREAM_BYTES as u64);
        if fixed > rows.left as u64 {
            skipped.push(format!("{n} ({})", rows.refusal(&name)));
            continue;
        }
        let shx = shx.map(|e| inflate(&e)).transpose()?;
        let mut advisory = crate::loss::Notes::new();
        let advise = |ldid| {
            if encoding.is_none() {
                crate::dbf::unused_cst(cpg.as_deref(), ldid, || cst_names.contains(&format!("{base}.cst")), &mut advisory);
            }
        };
        // Streamed: what they hold is counted with the rows. The `.dbf` is read in order. The `.shp`
        // is held whole when its `.shx` has the shapes out of file order, as a loose one is, and
        // that is counted; it is never held whole otherwise.
        let out_of_order = shx.as_deref().is_some_and(|shx| !shx_in_file_order(shx));
        let held = if out_of_order { shp.size } else { 0 };
        let Some(left) = (rows.left as u64).checked_sub(fixed.saturating_add(held)) else {
            skipped.push(format!("{n} ({})", rows.refusal(&name)));
            continue;
        };
        let left = usize::try_from(left).unwrap_or(usize::MAX);
        // Within what the archive may expand to, as when its members were inflated whole: the
        // budget bounds what the read holds, this how much it inflates.
        let member = |entry: crate::zip::Entry, most: u64| {
            let mut room = inflated.get();
            crate::zip::expands_within(&entry, &mut room).map_err(archive_error)?;
            inflated.set(room);
            crate::zip::Member::new(archive.reader(), entry).map(|m| m.held_whole_up_to(most)).map_err(archive_error)
        };
        let parts = ZipShapefile { shp: member(shp, held)?, shx, dbf: member(dbf, 0)?, prj, cpg: cpg.clone() };
        let too_large = || rows.refusal(&name);
        let read = read_zip_shapefile(parts, &name, crs, encoding, advise, left, &too_large).map_err(archive_error)?;
        match read {
            Ok((mut dataset, mut report)) => {
                // Held while the archive's other layers are read.
                rows.left = rows.left.saturating_sub(dataset.features.held_bytes());
                report.messages.extend(advisory.prefixed(&name));
                dataset.source = Some(format!("{file_name}/{n}"));
                out.push(LayerRead { dataset, report, styles: Vec::new(), group: None });
            }
            Err(DataError::Cancelled) => return Err(DataError::Cancelled),
            Err(e) => skipped.push(format!("{n} ({e})")),
        }
    }
    // MapInfo files with their .mid.
    let mut mifs: Vec<String> = entries.iter().flatten().filter(|e| ext_of(&e.name) == "mif").map(|e| e.name.clone()).collect();
    mifs.sort();
    for n in mifs {
        // The `.mif` files not taken stay in `entries`, so the loop below names them as past the limit.
        if out.len() >= MAX_ZIP_LAYERS {
            // Its `.mid` goes with it, checked as a read one's is.
            if let Some(mid) = take(&mut entries, &stem(&n), "mid") {
                if let Some(why) = crate::zip::over_limit(&mid, inflated.get()) {
                    over_limit.push(why);
                } else {
                    check(&mid)?;
                }
            }
            continue;
        }
        let base = stem(&n);
        let name = Path::new(&n).file_stem().and_then(|s| s.to_str()).unwrap_or("layer").to_string();
        let mif_entry = take(&mut entries, &base, "mif");
        let mid_entry = take(&mut entries, &base, "mid");
        if skip_over_limit_group(&[mif_entry.as_ref(), mid_entry.as_ref()], &mut over_limit, &mut deferred_checks) {
            continue;
        }
        let mif = mif_entry.map(|e| inflate(&e)).transpose()?.unwrap_or_default();
        let mid = mid_entry.map(|e| inflate(&e)).transpose()?;
        match crate::mapinfo::read_bytes(&mif, mid.as_deref(), &name) {
            Ok((mut dataset, report)) => {
                dataset.source = Some(format!("{file_name}/{n}"));
                out.push(LayerRead { dataset, report, styles: Vec::new(), group: None });
            }
            Err(DataError::Cancelled) => return Err(DataError::Cancelled),
            Err(e) => skipped.push(format!("{n} ({e})")),
        }
    }
    let mut others: Vec<crate::zip::Entry> = entries
        .iter_mut()
        .filter(|e| e.as_ref().is_some_and(|e| !matches!(ext_of(&e.name).as_str(), "shp" | "shx" | "prj" | "cpg")))
        .filter_map(Option::take)
        .collect();
    others.sort_by(|a, b| a.name.cmp(&b.name));
    for entry in others {
        let file_limit = max_bytes();
        let n = entry.name.clone();
        let cpg_entry = if ext_of(&n) == "dbf" { take(&mut entries, &stem(&n), "cpg") } else { None };
        let entry_fits = crate::zip::over_limit(&entry, inflated.get()).is_none();
        if skip_over_limit_group(&[Some(&entry), cpg_entry.as_ref()], &mut over_limit, &mut deferred_checks) {
            if entry_fits {
                over_limit.push(format!("{n} is left out because its .cpg is past the size limit or remaining archive allowance"));
            }
            continue;
        }
        if ext_of(&n) == "mid" {
            check(&entry)?;
            skipped.push(format!("{n} (no .mif beside it)"));
            continue;
        }
        let leaf = n.rsplit('/').next().unwrap_or(&n);
        if is_delimited_name(leaf) && !is_gzip_text_name(leaf) && entry.size > file_limit {
            over_limit.push(format!(
                "{n} is too large: it expands to {}, past the {} a file may expand to",
                size_said(entry.size, true),
                size_said(file_limit, false)
            ));
            continue;
        }
        let b = inflate(&entry)?;
        // Prose readmes aren't tables; optional empty GTFS tables still have headers.
        if ext_of(&n) == "txt" {
            let columns = delimited_text(&n, &b).map_or(0, |(text, _)| delimited_table_columns(&text));
            let readme = n.rsplit('/').next().is_some_and(|leaf| leaf.eq_ignore_ascii_case("readme.txt"));
            if columns == 0 || (columns == 1 && readme) {
                skipped.push(format!("{n} (not recognised as a data table; extract it and open separately to read as text)"));
                continue;
            }
        }
        if out.len() >= MAX_ZIP_LAYERS {
            if let Some(cpg) = cpg_entry {
                check(&cpg)?;
            }
            skipped.push(format!("{n} (past the {MAX_ZIP_LAYERS}-layer limit)"));
            continue;
        }
        let plain = |reads: Vec<(Dataset, ReadReport)>| {
            reads.into_iter().map(|(dataset, report)| LayerRead { dataset, report, styles: Vec::new(), group: None }).collect::<Vec<_>>()
        };
        let mut table = false;
        // The ground overlays of a KML member, said once the member is read.
        let mut member_overlays = None;
        // A city model has many layers.
        let read = if ext_of(&n) == "dbf" {
            let cpg = cpg_entry.map(|e| inflate(&e)).transpose()?;
            let name = Path::new(leaf).file_stem().and_then(|s| s.to_str()).unwrap_or("table");
            let mut advisory = crate::loss::Notes::new();
            if encoding.is_none() {
                crate::dbf::unused_cst(
                    cpg.as_deref(),
                    b.get(29).copied().unwrap_or(0),
                    || cst_names.contains(&format!("{}.cst", stem(&n))),
                    &mut advisory,
                );
            }
            read_dbf(b, cpg.as_deref(), name, budget, encoding).map(|(ds, mut report)| {
                report.messages.extend(advisory.prefixed(name));
                plain(vec![(ds, report)])
            })
        } else if is_city_model(leaf, &b) {
            let group = n.clone();
            read_city_member(leaf, &b, crs).map(|reads| {
                let mut reads = plain(reads);
                reads.iter_mut().for_each(|r| r.group = Some(group.clone()));
                reads
            })
        } else if is_delimited_name(leaf) {
            table = true;
            read_delimited_bytes_budget(leaf, &b, &member, budget).map(|r| plain(vec![r]))
        } else if crate::sheets::is_sheet_name(leaf) {
            table = true;
            // A workbook's first sheet, as a workbook added by itself is read, within the allowance.
            let name = Path::new(leaf).file_stem().and_then(|s| s.to_str()).unwrap_or("sheet");
            // Its note of the other sheets names the member, and "layer" picks among the zip's
            // layers, not its sheets.
            let hint = "unzip it and add the workbook by itself to pick one with \"layer\"";
            crate::sheets::read_with_hint(&b, name, None, &member, &format!("{n}: "), hint)
                .and_then(|r| charge_retained([&r.0], leaf, budget).map(|()| plain(vec![r])))
        } else if let Some(crs) = crs.filter(|_| {
            crate::landxml::is_landxml_name(leaf)
                || (ext_of(&n) == "xml"
                    && crate::landxml::looks_like_landxml(&String::from_utf8_lossy(b.get(..b.len().min(4096)).unwrap_or(&b))))
        }) {
            // A LandXML file in the system given, as when it is added by itself with one, within
            // the allowance.
            crate::landxml::read(leaf, &b, Some(crs))
                .and_then(|reads| charge_retained(reads.iter().map(|(ds, _)| ds), leaf, budget).map(|()| plain(reads)))
        } else if is_multi_layer_name(leaf) && !leaf.to_ascii_lowercase().ends_with(".zip") {
            // Every layer of a KML, GPX or other file of several, with its styles, as when it is
            // added by itself, within the allowance.
            // A KML's ground overlays are pictures drawn beside its file; from a zip, they aren't,
            // even in a document of overlays only, which gives no layer.
            // Past the size a KML is read within, `read_layers` refuses it below: not scanned first.
            if matches!(ext_of(&n).as_str(), "kml" | "kmz") && b.len() as u64 <= BYTES_FLOOR {
                match crate::kml::ground_overlays(leaf, &b) {
                    Ok((found, undrawn, over_budget)) if found.len() + undrawn + over_budget > 0 => {
                        member_overlays = Some(found.len() + undrawn + over_budget);
                    }
                    Ok(_) => {}
                    // Overlays that can't even be counted (a KMZ entry too large to expand) are
                    // said too.
                    Err(e) => skipped.push(format!("{n}'s ground overlays, which couldn't be counted ({e})")),
                }
            }
            vector_read::read_named(ReadInput::bytes(leaf, &b), Mode::ArchiveMember).and_then(|layers| {
                // A KML's styles stay with its layers.
                let styles = layers.iter().flat_map(|l| &l.styles).fold(0usize, |sum, (id, _)| {
                    sum.saturating_add(std::mem::size_of::<(String, crate::kml::Style)>()).saturating_add(id.capacity())
                });
                // A member the allowance refuses isn't named for its overlays, only as skipped.
                charge_retained_with(layers.iter().map(|l| &l.dataset), styles, leaf, budget).inspect_err(|_| member_overlays = None)?;
                Ok(layers)
            })
        } else {
            read_bytes(leaf, &b).map(|r| plain(vec![r]))
        };
        // A document of overlays alone gives no layer (an error), and its overlays are said.
        if let Some(count) = member_overlays {
            overlays_left.push((n.clone(), count));
        }
        match read {
            Ok(layers) => {
                for mut layer in layers {
                    if out.len() >= MAX_ZIP_LAYERS {
                        skipped.push(format!("{n}: {} (past the {MAX_ZIP_LAYERS}-layer limit)", layer.dataset.name));
                        continue;
                    }
                    layer.dataset.source = Some(format!("{file_name}/{n}"));
                    if table && columns_given {
                        tables_given += 1;
                        if let Some((what, column)) = layer.report.columns_lacking.take().map(|b| *b) {
                            tables_lacking.push(format!("{n} (no {what} column '{column}')"));
                        }
                    }
                    out.push(layer);
                }
            }
            // A run cancelled while a member was read stops the archive, not just that member.
            Err(DataError::Cancelled) => return Err(DataError::Cancelled),
            Err(e) => skipped.push(format!("{n} ({e})")),
        }
    }
    // The members no layer used (a `.shx`, `.prj` or `.cpg` without its `.shp`, a `.shp` without
    // its `.dbf` or past the layer limit) are checked as the others were.
    for entry in entries.iter().flatten() {
        crate::progress::check()?;
        if let Some(why) = crate::zip::over_limit(entry, inflated.get()) {
            over_limit.push(why);
            continue;
        }
        check(entry)?;
    }
    // When at least one layer opens, CRC-check every deferred in-limit member of a skipped group
    // within the remaining archive allowance, and report any that no longer fit.
    if !out.is_empty() {
        for entry in deferred_checks {
            crate::progress::check()?;
            if let Some(why) = crate::zip::over_limit(&entry, inflated.get()) {
                over_limit.push(why);
            } else {
                check(&entry)?;
            }
        }
    }
    // At most this many skipped members are named; the rest are counted.
    const NAMED_SKIPPED: usize = 20;
    let cap = |list: Vec<String>| {
        if list.len() > NAMED_SKIPPED {
            let more = list.len() - NAMED_SKIPPED;
            let mut named: Vec<String> = list.into_iter().take(NAMED_SKIPPED).collect();
            named.push(format!("and {more} more"));
            named
        } else {
            list
        }
    };
    let mut skipped = cap(skipped);
    let over_limit_count = over_limit.len();
    let over_limit = cap(over_limit);
    let mut geotiffs = geotiffs.into_inner();
    geotiffs.sort();
    let mut ctl_dats = ctl_dats.into_inner();
    for dats in ctl_dats.values_mut() {
        dats.sort();
        dats.dedup();
    }
    let mut rasters = rasters.into_inner();
    rasters.sort();
    let rasters: Vec<(String, Vec<String>)> = rasters
        .into_iter()
        .map(|name| {
            let companions = if ext_of(&name) == "ctl" { ctl_dats.remove(&stem(&name)).unwrap_or_default() } else { Vec::new() };
            (name, companions)
        })
        .collect();
    let unread_rasters = unread_rasters_said(&geotiffs, &rasters);
    if out.is_empty() {
        skipped.extend(unread_rasters.iter().cloned());
    }
    if geodatabase.get() {
        skipped.push("File Geodatabase contents (unzip the archive and add the .gdb folder on the desktop)".into());
    }
    // One notice for every member's overlays, said with the layers or, when there are none, with
    // the refusal.
    let overlays = (!overlays_left.is_empty()).then(|| {
        let count: usize = overlays_left.iter().map(|(_, c)| c).sum();
        let names: Vec<String> = overlays_left.iter().map(|(n, c)| format!("{n} ({c})")).collect();
        let what = if count == 1 { "ground overlay (picture) isn't" } else { "ground overlays (pictures) aren't" };
        format!("{count} {what} drawn from inside a zip, in {}; unzip it and add the KML to draw them", names.join(", "))
    });
    if out.is_empty() {
        let mut reasons = skipped;
        reasons.extend(over_limit);
        let why = if reasons.is_empty() { String::new() } else { format!(": {}", reasons.join("; ")) };
        let hint = if reasons.is_empty() && overlays.is_none() {
            "; unzip it and add a supported file (rename delimited text to .txt if it was not recognised)"
        } else {
            ""
        };
        let overlays = overlays.map(|o| format!("; {o}")).unwrap_or_default();
        return Err(DataError::Format(format!(
            "{file_name}: no supported layers or tables in the archive could be read{why}{hint}{overlays}"
        )));
    }
    if let Some(first) = out.first_mut()
        && let Some(overlays) = overlays
    {
        first.report.messages.push(format!("{file_name}: {overlays}"));
    }
    if let Some(first) = out.first_mut()
        && let Some(said) = unread_rasters
    {
        first.report.messages.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedFeature, format!("{file_name}: {said}")));
    }
    // One notice for every table that lacked a column named, with how many took the columns given.
    if let Some(first) = out.first_mut()
        && !tables_lacking.is_empty()
    {
        let took = tables_given.saturating_sub(tables_lacking.len());
        let tables = if tables_given == 1 { "table" } else { "tables" };
        first.report.messages.push(format!(
            "{file_name}: the x, y or WKT columns given were used by {took} of {tables_given} {tables}; the rest were read without them, lacking a column named: {}",
            cap(tables_lacking).join("; ")
        ));
    }
    if encoding.is_some()
        && out.iter().all(|layer| layer.dataset.dbf_encoding.is_none())
        && let Some(first) = out.first_mut()
    {
        first
            .report
            .messages
            .push(format!("{file_name}: encoding was ignored because the archive has no readable Shapefile or dBASE data"));
    }
    if let Some(first) = out.first_mut()
        && !over_limit.is_empty()
    {
        let what = if over_limit_count == 1 { "member" } else { "members" };
        first.report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedOverLimit,
            format!("{file_name}: skipped {over_limit_count} {what} past the size limit: {}", over_limit.join("; ")),
        ));
    }
    if let Some(first) = out.first_mut()
        && !skipped.is_empty()
    {
        first.report.messages.push(format!("{file_name}: skipped {}", skipped.join("; ")));
    }
    Ok(out)
}

/// Takes what a member's layers read whole keep (their field names, and each row, its coordinates
/// and values, twice for the copies made on the way in, as dBASE members are charged) out of a
/// zip's shared `budget` all at once, or refuses the member `name`, taking nothing, when they
/// don't fit. Its read peaked within the reader's own per-file limit.
fn charge_retained<'a>(layers: impl IntoIterator<Item = &'a Dataset>, name: &str, budget: &mut usize) -> Result<()> {
    charge_retained_with(layers, 0, name, budget)
}

/// [`charge_retained`] with `extra` bytes the layers keep besides their rows (a KML's styles).
fn charge_retained_with<'a>(layers: impl IntoIterator<Item = &'a Dataset>, extra: usize, name: &str, budget: &mut usize) -> Result<()> {
    let cost = layers.into_iter().fold(extra, |sum, ds| sum.saturating_add(retained_cost(ds)));
    let allowance = *budget;
    *budget = budget.checked_sub(cost).ok_or_else(|| {
        DataError::Format(format!("{name}: its retained layers exceed the {allowance}-byte remaining memory budget; import a smaller file"))
    })?;
    Ok(())
}

/// What a layer read whole keeps, for [`charge_retained`]: each value as it is kept, so a number
/// kept typed counts its 8 bytes.
fn retained_cost(ds: &Dataset) -> usize {
    let fields = ds.fields.iter().fold(0usize, |sum, f| sum.saturating_add(std::mem::size_of::<Field>()).saturating_add(f.name.capacity()));
    ds.features.rows().fold(fields.saturating_mul(2), |sum, f| {
        let coords = f.geometry().map_or(0, |g| g.coord_count().saturating_mul(std::mem::size_of::<crate::Coord>()));
        let row = (0..f.values().len())
            .fold(std::mem::size_of::<crate::Feature>().saturating_add(coords), |row, i| row.saturating_add(f.kept_bytes(i)));
        sum.saturating_add(row.saturating_mul(2))
    })
}

/// Views a borrowed byte slice with an owned patched prefix (e.g. a `.shp` or `.dbf` header)
/// without copying the rest of the file.
#[cfg(not(target_arch = "wasm32"))]
struct PatchedSlice<'a> {
    prefix: Vec<u8>,
    tail: &'a [u8],
    pos: usize,
}

#[cfg(not(target_arch = "wasm32"))]
impl<'a> PatchedSlice<'a> {
    fn new(prefix: Vec<u8>, tail: &'a [u8]) -> Self {
        Self { prefix, tail, pos: 0 }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl std::io::Read for PatchedSlice<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let src = if let Some(rest) = self.prefix.get(self.pos..)
            && !rest.is_empty()
        {
            rest
        } else {
            let tail_pos = self.pos.saturating_sub(self.prefix.len());
            self.tail.get(tail_pos..).unwrap_or(&[])
        };
        let n = src.len().min(buf.len());
        if let (Some(dst), Some(slice)) = (buf.get_mut(..n), src.get(..n)) {
            dst.copy_from_slice(slice);
        }
        self.pos = self.pos.saturating_add(n);
        Ok(n)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl std::io::Seek for PatchedSlice<'_> {
    fn seek(&mut self, from: std::io::SeekFrom) -> std::io::Result<u64> {
        let len = self.prefix.len().saturating_add(self.tail.len());
        let target: i128 = match from {
            std::io::SeekFrom::Start(n) => i128::from(n),
            std::io::SeekFrom::Current(d) => i128::try_from(self.pos).unwrap_or(i128::MAX) + i128::from(d),
            std::io::SeekFrom::End(d) => i128::try_from(len).unwrap_or(i128::MAX) + i128::from(d),
        };
        if target < 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid seek to a negative position"));
        }
        self.pos = usize::try_from(target).unwrap_or(usize::MAX);
        Ok(u64::try_from(target).unwrap_or(u64::MAX))
    }
}

/// A stream read with its first bytes replaced by `head` (a header patched as the whole-file read
/// patches it) and, for a `.dbf`, the deleted marks of the records it counts cleared as they pass
/// ([`crate::dbf::take_deleted`] clears them in a whole file): `(header_len, record_len, count)`.
struct Patched<R> {
    inner: R,
    head: Vec<u8>,
    records: Option<(u64, u64, u64)>,
    at: u64,
}

impl<R: std::io::Read + std::io::Seek> std::io::Read for Patched<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.seek(std::io::SeekFrom::Start(self.at))?;
        let n = self.inner.read(buf)?;
        let read = buf.get_mut(..n).unwrap_or_default();
        let from = usize::try_from(self.at).unwrap_or(usize::MAX);
        for (k, byte) in self.head.iter().skip(from).zip(read.iter_mut()) {
            *byte = *k;
        }
        if let Some((header_len, record_len, count)) = self.records.filter(|(_, len, _)| *len > 0) {
            // The first record that starts at or after this read's start.
            let mut k = self.at.saturating_sub(header_len).div_ceil(record_len);
            while k < count {
                let Some(start) = k.checked_mul(record_len).and_then(|o| o.checked_add(header_len)) else { break };
                let Some(byte) = start.checked_sub(self.at).and_then(|i| usize::try_from(i).ok()).and_then(|i| read.get_mut(i)) else {
                    break;
                };
                if *byte == b'*' {
                    *byte = b' ';
                }
                k += 1;
            }
        }
        self.at += n as u64;
        Ok(n)
    }
}

impl<R: std::io::Seek> std::io::Seek for Patched<R> {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        let to = match to {
            std::io::SeekFrom::Current(k) => std::io::SeekFrom::Start(
                self.at.checked_add_signed(k).ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?,
            ),
            to => to,
        };
        self.at = self.inner.seek(to)?;
        Ok(self.at)
    }
}

/// Hands the records of `len` bytes, up to `left` of them, of a stream given in pieces to a
/// visitor, by position: what `chunks_exact(len).take(left)` gives over the whole.
struct Records {
    len: usize,
    left: usize,
    next: usize,
    partial: Vec<u8>,
}

impl Records {
    fn new(len: usize, left: usize) -> Self {
        Records { len, left: if len == 0 { 0 } else { left }, next: 0, partial: Vec::new() }
    }

    fn feed(&mut self, mut piece: &[u8], visit: &mut impl FnMut(usize, &[u8])) {
        while self.left > 0 && !piece.is_empty() {
            let need = self.len - self.partial.len();
            let (part, rest) = piece.split_at_checked(need).unwrap_or((piece, &[]));
            piece = rest;
            if self.partial.is_empty() && part.len() == self.len {
                visit(self.next, part);
            } else {
                self.partial.extend_from_slice(part);
                if self.partial.len() < self.len {
                    continue;
                }
                visit(self.next, &self.partial);
                self.partial.clear();
            }
            (self.next, self.left) = (self.next + 1, self.left - 1);
        }
    }
}

/// Up to `n` bytes from the start of `r`, fewer at its end.
fn read_upto(r: &mut impl std::io::Read, n: usize) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    r.take(n as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Whether the `.shx` `shx` gives the shapes in file order, each at or after the end of the one
/// before: read in its order, the `.shp` is read front to back.
fn shx_in_file_order(shx: &[u8]) -> bool {
    let mut end = 0u64;
    for record in shx.get(100..).unwrap_or_default().as_chunks::<8>().0 {
        let word = |at: usize| u64::from(record.get(at..at + 4).and_then(|w| w.try_into().ok()).map_or(0, u32::from_be_bytes));
        // In 16-bit words: where the record starts, and its content after its 8-byte header.
        let (at, content) = (word(0) * 2, word(4) * 2);
        if at < end {
            return false;
        }
        end = at + 8 + content;
    }
    true
}

/// The members of a zipped Shapefile, its `.shp` and `.dbf` read as they inflate.
struct ZipShapefile<R> {
    shp: crate::zip::Member<R>,
    shx: Option<Vec<u8>>,
    dbf: crate::zip::Member<R>,
    prj: Option<String>,
    cpg: Option<Vec<u8>>,
}

/// A Shapefile read from a zip's members as they inflate ([`crate::zip::Member`]), so its `.shp`
/// and `.dbf` are never held whole, only its `.shx` (8 bytes a shape), `.prj` and `.cpg`. The
/// `.dbf` is inflated twice: a first pass counts what [`dbf_reader`] finds in a whole file (its text
/// that isn't valid in its encoding, its records marked deleted) and checks it is whole, then it is
/// read. Unless the read is cancelled or refused for the budget, both are checked whole once it
/// ends, whether it gave a layer or not: the `.shp`, and the `.dbf` as the second pass read it, so both passes read the
/// bytes its directory's checksum names. `advise` is given the `.dbf`'s language driver for its
/// advisory notes. A damaged member is the archive's error (the outer `Err`, said as a zip's member
/// is); anything else is the layer's (the inner one).
fn read_zip_shapefile<R: std::io::Read + std::io::Seek>(
    parts: ZipShapefile<R>,
    name: &str,
    crs: Option<Crs>,
    override_name: Option<&str>,
    advise: impl FnOnce(u8),
    left: usize,
    too_large: &dyn Fn() -> DataError,
) -> std::result::Result<Result<(Dataset, ReadReport)>, String> {
    let ZipShapefile { mut shp, shx, mut dbf, prj, cpg } = parts;
    // A read refused for the budget is answered: checking the rest would inflate it all for nothing.
    let refused = std::cell::Cell::new(false);
    let refuse = || {
        refused.set(true);
        too_large()
    };
    let read = zip_shapefile_passes(&mut shp, shx, &mut dbf, prj, cpg, name, crs, override_name, advise, left, &refuse)?;
    if !matches!(read, Err(DataError::Cancelled)) && !refused.get() {
        dbf.finish()?;
        shp.finish()?;
    }
    Ok(read)
}

/// [`read_zip_shapefile`]'s two passes over the `.dbf`, and its read of the `.shp` with the second.
#[expect(clippy::too_many_arguments, reason = "the members of a zipped Shapefile, and how its layer is read")]
fn zip_shapefile_passes<R: std::io::Read + std::io::Seek>(
    shp: &mut crate::zip::Member<R>,
    shx: Option<Vec<u8>>,
    dbf: &mut crate::zip::Member<R>,
    prj: Option<String>,
    cpg: Option<Vec<u8>>,
    name: &str,
    crs: Option<Crs>,
    override_name: Option<&str>,
    advise: impl FnOnce(u8),
    left: usize,
    too_large: &dyn Fn() -> DataError,
) -> std::result::Result<Result<(Dataset, ReadReport)>, String> {
    // A read error of a damaged member is the archive's.
    let fault = |m: &crate::zip::Member<R>| m.fault().map(str::to_string);
    let dbf_error = |e: std::io::Error| DataError::Format(format!("{name}: the .dbf: {e}"));
    let mut head = match read_upto(dbf, 32) {
        Ok(head) => head,
        Err(e) => return fault(dbf).map_or_else(|| Ok(Err(dbf_error(e))), Err),
    };
    let header_len = usize::from(u16::from_le_bytes([head.get(8).copied().unwrap_or(0), head.get(9).copied().unwrap_or(0)]));
    if header_len > head.len() {
        match read_upto(dbf, header_len - head.len()) {
            Ok(rest) => head.extend(rest),
            Err(e) => return fault(dbf).map_or_else(|| Ok(Err(dbf_error(e))), Err),
        }
    }
    advise(head.get(29).copied().unwrap_or(0));
    let (encoding, mut notes) = match dbf_encoding_of(&head, cpg.as_deref(), override_name) {
        Ok(found) => found,
        Err(e) => return Ok(Err(e)),
    };
    // The first pass: as `not_utf8` and `take_deleted` look at a whole file.
    let mut count = crate::dbf::NotUtf8::new(&head, &encoding);
    let le = |at: usize, wide: bool| {
        let b = |i: usize| head.get(at + i).copied().unwrap_or(0);
        if wide { u32::from_le_bytes([b(0), b(1), b(2), b(3)]) as u64 } else { u64::from(u16::from_le_bytes([b(0), b(1)])) }
    };
    let (record_len, records) = (le(10, false), le(4, true));
    // Rows that alone, an id and a place for a shape each, are more than `left` are refused before
    // the `.dbf` is read; their values are counted as they are kept.
    let slot = (size_of::<u64>() + size_of::<Option<Geometry>>()) as u64;
    if records.saturating_mul(slot) > left as u64 {
        return Ok(Err(too_large()));
    }
    let mut rows = Records::new(count.row_len, count.rows);
    let mut marks = Records::new(usize::try_from(record_len).unwrap_or(0), usize::try_from(records).unwrap_or(usize::MAX));
    // The positions of the records marked deleted, held within what a file read whole may take, as
    // a whole `.dbf`'s are (`take_deleted`): past it, or past what can be had, the layer is refused.
    let room = usize::try_from(max_bytes()).unwrap_or(usize::MAX) / size_of::<usize>();
    let (mut deleted, mut too_many) = (Vec::<usize>::new(), false);
    let mut feed = |piece: &[u8], count: &mut crate::dbf::NotUtf8| {
        rows.feed(piece, &mut |_, row| count.row(row, &encoding));
        marks.feed(piece, &mut |k, record| {
            if record.first() != Some(&b'*') || too_many {
                return;
            }
            if deleted.len() == deleted.capacity() {
                let more = deleted.len().max(64).min(room.saturating_sub(deleted.len()));
                if more == 0 || deleted.try_reserve_exact(more).is_err() {
                    too_many = true;
                    return;
                }
            }
            deleted.push(k);
        });
    };
    feed(head.get(header_len..).unwrap_or_default(), &mut count);
    let mut piece = vec![0; 64 << 10];
    loop {
        if let Err(e) = crate::progress::check() {
            return Ok(Err(e));
        }
        match std::io::Read::read(dbf, &mut piece) {
            Ok(0) => break,
            Ok(n) => feed(piece.get(..n).unwrap_or_default(), &mut count),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return fault(dbf).map_or_else(|| Ok(Err(dbf_error(e))), Err),
        }
    }
    drop(feed);
    drop(piece);
    dbf.finish()?;
    if too_many {
        return Ok(Err(DataError::Format(format!("{name}: the Shapefile's deleted records are too large"))));
    }
    let (names, not_utf8) = count.finish();
    notes.extend(crate::dbf::not_utf8_names_note(&names, encoding.name()));
    let (date_columns, decimals) = patch_dbf_header(&mut head);
    // The second pass, from the start.
    let read = (|| {
        dbf.start_again();
        // Only whole records, as `take_deleted` looks at them.
        let whole = dbf.size().saturating_sub(header_len as u64).checked_div(record_len).unwrap_or(0);
        let records = Some((header_len as u64, record_len, records.min(whole)));
        // The positions of the records marked deleted are held while the rows are read.
        let left = left.saturating_sub(deleted.capacity().saturating_mul(size_of::<usize>()));
        let source = Patched { inner: &mut *dbf, head, records, at: 0 };
        let dbf_read = dbf_open(source, encoding, notes, not_utf8, deleted, &date_columns, decimals, name)?;
        let fmt = |e: shapefile::Error| DataError::Format(format!("Shapefile: {e}"));
        let mut shp_head = read_upto(shp, 100)?;
        let orig_header: Option<[u8; 100]> = shp_head.get(..100).and_then(|h| h.try_into().ok());
        let actual_shp_len = usize::try_from(shp.size()).unwrap_or(usize::MAX);
        let stale_header = patch_shp_header_length(&mut shp_head, actual_shp_len);
        let source = Patched { inner: &mut *shp, head: shp_head, records: None, at: 0 };
        let shapes = match shx {
            Some(shx) => shapefile::ShapeReader::with_shx(source, std::io::Cursor::new(shx)),
            None => shapefile::ShapeReader::new(source),
        }
        .map_err(fmt)?;
        read_shapefile_readers_with_encoding(
            dbf_read,
            shapes,
            stale_header,
            orig_header,
            actual_shp_len,
            prj.as_deref(),
            name,
            crs,
            override_name,
            left,
            too_large,
            true,
        )
    })();
    if let Some(fault) = fault(dbf).or_else(|| fault(shp)) {
        return Err(fault);
    }
    Ok(read)
}

/// The same schema, decoder and numeric declarations for loose tables and Shapefile attributes.
struct DbfRead<R: std::io::Read + std::io::Seek = std::io::Cursor<Vec<u8>>> {
    reader: shapefile::dbase::Reader<R>,
    fields: Vec<Field>,
    decimals: Vec<u8>,
    report: ReadReport,
    /// For each field, its text values that aren't valid in the table's encoding
    /// ([`crate::dbf::not_utf8`]).
    not_utf8: Vec<usize>,
    /// The records marked deleted, by position, ascending: the reader gives them as any other
    /// ([`crate::dbf::take_deleted`]), and they are left out by position.
    deleted: Vec<usize>,
    /// The name of that encoding ([`crate::dbf::DbfEncoding::name`]), for the notice.
    encoding: &'static str,
}

/// Opens dBASE attributes from a borrowed slice without copying the record body when no record is
/// marked deleted (the case for Shapefile publish).
#[cfg(not(target_arch = "wasm32"))]
fn dbf_reader_slice<'a>(bytes: &'a [u8], cpg: Option<&[u8]>, name: &str, override_name: Option<&str>) -> Result<DbfRead<PatchedSlice<'a>>> {
    let (encoding, mut notes) = dbf_encoding_of(bytes, cpg, override_name)?;
    let (names, not_utf8) = crate::dbf::not_utf8(bytes, &encoding);
    notes.extend(crate::dbf::not_utf8_names_note(&names, encoding.name()));
    let header_len =
        usize::from(u16::from_le_bytes([bytes.get(8).copied().unwrap_or(0), bytes.get(9).copied().unwrap_or(0)])).min(bytes.len());
    let mut prefix = bytes.get(..header_len).unwrap_or(bytes).to_vec();
    let tail = bytes.get(header_len..).unwrap_or(&[]);
    let (date_columns, decimals) = patch_dbf_header(&mut prefix);
    dbf_open(PatchedSlice::new(prefix, tail), encoding, notes, not_utf8, Vec::new(), &date_columns, decimals, name)
}

/// Opens dBASE attributes with the Shapefile reader's code-page and date/number handling.
/// `name` is the layer's, for the error of a `.dbf` it can't open.
fn dbf_reader(
    mut bytes: Vec<u8>,
    cpg: Option<&[u8]>,
    name: &str,
    override_name: Option<&str>,
    deleted_allowance: usize,
    too_large: impl FnOnce() -> DataError,
) -> Result<DbfRead> {
    let (encoding, mut notes) = dbf_encoding_of(&bytes, cpg, override_name)?;
    // Counted before a date column is marked a character one below: its values aren't text.
    let (names, not_utf8) = crate::dbf::not_utf8(&bytes, &encoding);
    notes.extend(crate::dbf::not_utf8_names_note(&names, encoding.name()));
    let remaining = deleted_allowance.saturating_sub(allocation_block(not_utf8.capacity().saturating_mul(size_of::<usize>())));
    let deleted = crate::dbf::take_deleted(&mut bytes, remaining, too_large)?;
    let (date_columns, decimals) = patch_dbf_header(&mut bytes);
    dbf_open(std::io::Cursor::new(bytes), encoding, notes, not_utf8, deleted, &date_columns, decimals, name)
}

/// The encoding a `.dbf` is read in: the one named (`override_name`), else its `.cpg`'s, else its
/// language driver's (in `head`, the file's start), with what was assumed.
fn dbf_encoding_of(head: &[u8], cpg: Option<&[u8]>, override_name: Option<&str>) -> Result<(crate::dbf::DbfEncoding, crate::loss::Notes)> {
    let mut declared = crate::loss::Notes::new();
    let encoding = match override_name {
        Some(label) => crate::dbf::DbfEncoding::parse(label)?,
        None => crate::dbf::encoding(cpg, head.get(29).copied().unwrap_or(0), &mut declared),
    };
    Ok((encoding, declared))
}

/// Patches a `.dbf`'s header (`head`, the file's start) as the reader reads it: a readable date,
/// date columns read as text and floating point ones as numbers; the positions of the date columns
/// and each column's decimals.
fn patch_dbf_header(head: &mut [u8]) -> (Vec<usize>, Vec<u8>) {
    crate::dbf::readable_header_date(head);
    let date_columns = crate::dbf::dates_as_text(head);
    crate::dbf::floats_as_numeric(head);
    (date_columns, crate::dbf::field_decimals(head))
}

/// Opens the dBASE reader on `source`, its header patched ([`patch_dbf_header`]), with what was
/// found of it before: its encoding and notes, its values that aren't valid in it and its records
/// marked deleted.
#[expect(clippy::too_many_arguments, reason = "what the three ways of opening a .dbf found before the reader opens it")]
fn dbf_open<R: std::io::Read + std::io::Seek>(
    source: R,
    encoding: crate::dbf::DbfEncoding,
    notes: crate::loss::Notes,
    not_utf8: Vec<usize>,
    deleted: Vec<usize>,
    date_columns: &[usize],
    decimals: Vec<u8>,
    name: &str,
) -> Result<DbfRead<R>> {
    let dbf = shapefile::dbase::ReaderBuilder::new()
        .with_encoding(encoding.decoder())
        // A date's year may be padded with spaces on the left (`   10101`): keep them.
        .with_options(shapefile::dbase::ReadingOptions::default().character_trim(shapefile::dbase::TrimOption::End))
        .build(source)
        .map_err(|e| DataError::Format(format!("{name}: the .dbf: {e}")))?;
    // Field order comes from the .dbf header (records are unordered maps).
    let order: Vec<(String, FieldType)> = dbf
        .fields()
        .iter()
        .filter(|f| f.name() != "DeletionFlag")
        .enumerate()
        .map(|(k, f)| {
            use shapefile::dbase::FieldType as D;
            let ty = match f.field_type() {
                _ if date_columns.contains(&k) => FieldType::Date,
                D::Numeric | D::Float | D::Double | D::Currency => FieldType::Double,
                D::Integer => FieldType::Integer,
                D::Logical => FieldType::Boolean,
                _ => FieldType::Text,
            };
            (f.name().to_string(), ty)
        })
        .collect();
    let fields = order.into_iter().map(|(n, t)| Field::new(n, t)).collect();
    // Named by the layer they are about, a Shapefile's or a table's alone.
    let report = ReadReport { messages: notes.prefixed(name), ..Default::default() };
    Ok(DbfRead { reader: dbf, fields, decimals, report, not_utf8, deleted, encoding: encoding.name() })
}

/// Reads a geometry-free dBASE table, checking cancellation and counting progress per record.
/// Charges retained rows and cell allocations, with room for vector capacity, against the
/// same budget as delimited tables; archive members share the remaining allowance.
/// The bounded file read and header decoding finish before cancellation can be observed.
fn read_dbf(
    bytes: Vec<u8>,
    cpg: Option<&[u8]>,
    name: &str,
    budget: &mut usize,
    override_name: Option<&str>,
) -> Result<(Dataset, ReadReport)> {
    let allowance = *budget;
    let too_large = || {
        DataError::Format(format!(
            "{name}: dBASE retained table exceeds the {allowance}-byte remaining memory budget; import a smaller file"
        ))
    };
    let file_bytes = allocation_block(bytes.capacity());
    if file_bytes > allowance {
        return Err(too_large());
    }
    let DbfRead { mut reader, fields, decimals, mut report, not_utf8, deleted, encoding } =
        dbf_reader(bytes, cpg, name, override_name, allowance - file_bytes, too_large)?;
    let mut ds = Dataset::new(name, GeometryType::None, fields);
    ds.dbf_encoding = override_name.map(str::to_owned);
    let mut counts = DbfCounts::new(ds.fields.len(), not_utf8, encoding);
    let schema = read_schema_bytes(&ds);
    let count_bytes = |cap: usize| allocation_block(cap.saturating_mul(size_of::<usize>()));
    // The dbase iterator allocates a raw record buffer before yielding the decoded map.
    let raw_record = reader.fields().iter().map(|f| usize::from(f.length())).sum::<usize>();
    let fixed = file_bytes
        .saturating_add(schema)
        .saturating_add(allocation_block(raw_record))
        .saturating_add(allocation_block(decimals.capacity()))
        .saturating_add(count_bytes(deleted.capacity()))
        .saturating_add(count_bytes(counts.not_utf8.capacity()))
        .saturating_add(count_bytes(counts.unread_dates.capacity()))
        .saturating_add(count_bytes(counts.nonfinite.capacity()))
        // Null-marker counts fill on demand, up to the schema width, with room to grow.
        .saturating_add(count_bytes(ds.fields.len().saturating_mul(3).max(8)));
    let mut builder = ReadBuilder::new(&ds.fields);
    let row_budget = allowance.checked_sub(fixed).ok_or_else(too_large)?;
    if builder.held_bytes() > row_budget {
        return Err(too_large());
    }
    crate::progress::begin(reader.header().num_records as usize);
    let (mut is_deleted, mut left_out) = (deleted_by_position(&deleted), 0);
    for (k, record) in reader.iter_records().enumerate() {
        crate::progress::step(1)?;
        if is_deleted(k) {
            left_out += 1;
            continue;
        }
        match record {
            Ok(mut record) => {
                let decoded = dbf_record_bytes(&record);
                let conversion_room = row_budget.saturating_sub(decoded);
                if builder.held_bytes().saturating_add(dbf_attr_bytes(&record, &ds.fields)) > conversion_room {
                    return Err(too_large());
                }
                let attrs = dbf_attrs(&mut record, &ds.fields, &mut counts, &[])?;
                drop(record);
                // The decoded map only overlaps the converted values during conversion.
                builder.push_next(None, attrs, row_budget, too_large)?;
            }
            // An I/O failure can leave dbase's iterator at the same record forever.
            Err(e) if matches!(e.kind(), shapefile::dbase::ErrorKind::IoError(_)) => {
                return Err(DataError::Format(format!("{name}: the .dbf: {e}")));
            }
            Err(_) => report.skipped += 1,
        }
    }
    *budget = allowance.checked_sub(schema.saturating_add(builder.held_bytes())).ok_or_else(too_large)?;
    ds.features = builder.finish();
    report.messages.extend(deleted_records_note(name, left_out, false));
    dbf_notices(&ds, &mut report, &counts);
    integral_numeric_to_integer(&mut ds, &decimals, Some(*budget));
    match report.skipped {
        0 => {}
        1 => report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedFeature,
            format!("{name}: 1 dBASE record was unreadable and left out"),
        )),
        n => report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedFeature,
            format!("{name}: {n} dBASE records were unreadable and left out"),
        )),
    }
    Ok((ds, report))
}

/// Whether the record at a position, asked in ascending order, is one of `deleted` (ascending).
fn deleted_by_position(deleted: &[usize]) -> impl FnMut(usize) -> bool + '_ {
    let mut next = deleted.iter().peekable();
    move |k| {
        while next.next_if(|d| **d < k).is_some() {}
        next.next_if(|d| **d == k).is_some()
    }
}

/// The notice for `n` records of `name`'s `.dbf` marked deleted and left out, and for a
/// Shapefile (`with_shapes`), their shapes with them.
fn deleted_records_note(name: &str, n: usize, with_shapes: bool) -> Option<String> {
    deleted_records_text(n, with_shapes).map(|t| format!("{name}: {t}"))
}

/// [`deleted_records_note`] without the layer's name.
pub(crate) fn deleted_records_text(n: usize, with_shapes: bool) -> Option<String> {
    let (what, shapes) = match n {
        0 => return None,
        1 => ("1 dBASE record marked deleted was left out".to_string(), ", with its shape"),
        n => (format!("{n} dBASE records marked deleted were left out"), ", with their shapes"),
    };
    Some(if with_shapes { format!("{what}{shapes}") } else { what })
}

/// Capacity of the decoded map and its text while the output values are copied.
fn dbf_record_bytes(record: &shapefile::dbase::Record) -> usize {
    use shapefile::dbase::FieldValue;
    let map = record.as_ref();
    // Allow a control byte per bucket, trailing control bytes and slack in the bucket array.
    let map_slots = map.capacity().saturating_mul(2).saturating_mul(size_of::<(String, FieldValue)>() + 1);
    let table = if map_slots == 0 { 0 } else { allocation_block(map_slots.saturating_add(16)) };
    map.iter().fold(table, |n, (key, value)| {
        let text = match value {
            FieldValue::Character(Some(s)) | FieldValue::Memo(s) => allocation_block(s.capacity()),
            _ => 0,
        };
        n.saturating_add(allocation_block(key.capacity())).saturating_add(text)
    })
}

/// The output vector and each text copy, including repeated fields in a dbf header.
fn dbf_attr_bytes(record: &shapefile::dbase::Record, fields: &[Field]) -> usize {
    use shapefile::dbase::FieldValue;
    fields.iter().fold(allocation_block(fields.len().saturating_mul(size_of::<Value>())), |n, field| {
        let text = match record.get(&field.name) {
            Some(FieldValue::Character(Some(s))) if field.ty != FieldType::Date && !Value::is_null_marker(s) => allocation_block(s.len()),
            Some(FieldValue::Memo(s)) => allocation_block(s.len()),
            _ => 0,
        };
        n.saturating_add(text)
    })
}

/// Converts one record to typed values, sharing loss counts with the containing dataset.
fn dbf_attrs(record: &mut shapefile::dbase::Record, fields: &[Field], counts: &mut DbfCounts, take_text: &[bool]) -> Result<Vec<Value>> {
    use shapefile::dbase::FieldValue;
    let DbfCounts { unread_dates, nonfinite, null_text, .. } = counts;
    let no_memory = |_| DataError::Format("not enough memory for the decoded dBASE row".into());
    let mut attrs = Vec::new();
    attrs.try_reserve_exact(fields.len()).map_err(no_memory)?;
    for ((k, f), (unread, nonfinite)) in fields.iter().enumerate().zip(unread_dates.iter_mut().zip(nonfinite.iter_mut())) {
        let value = match record.get_mut(&f.name) {
            // `<Null>` is a missing value's marker, in a date column too; other text keeps its
            // leading spaces (the reader drops only the padding after it).
            Some(FieldValue::Character(Some(s))) if Value::is_null_marker(s) => {
                crate::source::null_text_at(null_text, k);
                Value::Null
            }
            Some(FieldValue::Character(Some(s))) if f.ty == FieldType::Date => match crate::dbf::date(s.as_bytes()) {
                Ok(d) => d.map_or(Value::Null, Value::Date),
                Err(()) => {
                    *unread += 1;
                    Value::Null
                }
            },
            Some(FieldValue::Numeric(Some(n))) if n.is_finite() => Value::Float(*n),
            Some(FieldValue::Numeric(Some(_))) => {
                *nonfinite += 1;
                Value::Null
            }
            Some(FieldValue::Integer(i)) => Value::Int(i64::from(*i)),
            Some(FieldValue::Double(d)) => Value::Float(*d),
            Some(FieldValue::Currency(d)) => Value::Float(*d),
            Some(FieldValue::Logical(Some(b))) => Value::Bool(*b),
            Some(FieldValue::Character(Some(s)) | FieldValue::Memo(s)) => {
                if take_text.get(k).copied().unwrap_or(false) {
                    Value::Text(std::mem::take(s))
                } else {
                    Value::Text(copy_read_text(s).map_err(no_memory)?)
                }
            }
            _ => Value::Null,
        };
        attrs.push(value);
    }
    Ok(attrs)
}

/// Values a `.dbf` read changed, counted for each field by its position: dates that weren't
/// ones, numbers that weren't finite, and text `<Null>`, all read as null; and text that wasn't
/// valid in the table's encoding, counted before the read ([`crate::dbf::not_utf8`]).
struct DbfCounts {
    unread_dates: Vec<usize>,
    nonfinite: Vec<usize>,
    null_text: Vec<usize>,
    not_utf8: Vec<usize>,
    /// The name of the encoding `not_utf8` is of.
    encoding: &'static str,
}

impl DbfCounts {
    fn new(fields: usize, not_utf8: Vec<usize>, encoding: &'static str) -> Self {
        DbfCounts { unread_dates: vec![0; fields], nonfinite: vec![0; fields], null_text: Vec::new(), not_utf8, encoding }
    }
}

/// Says the numbers in a `.dbf` that aren't finite (nan or inf), read as empty, with the count for
/// each field in `counts` (by field index).
pub(crate) fn nonfinite_note(fields: &[Field], counts: &[usize]) -> Option<crate::loss::Note> {
    let total: usize = counts.iter().sum();
    if total == 0 {
        return None;
    }
    let what = if total == 1 {
        "1 number isn't finite (nan or inf) and was".to_string()
    } else {
        format!("{total} numbers aren't finite (nan or inf) and were")
    };
    Some(crate::loss::Note::loss(crate::loss::LossCode::DroppedValue, format!("{what} read as empty, in {}", named_fields(fields, counts))))
}

/// Reports date, numeric and `<Null>` cells read as null, and text that isn't UTF-8, identically
/// for tables and Shapefiles.
fn dbf_notices(ds: &Dataset, report: &mut ReadReport, counts: &DbfCounts) {
    let DbfCounts { unread_dates, nonfinite, null_text, not_utf8, encoding } = counts;
    let name = &ds.name;
    report.unread_dates = crate::source::unread_dates_note(&ds.fields, unread_dates);
    report.messages.extend(report.unread_dates.iter().map(|n| n.clone().prefixed(name)));
    report.messages.extend(nonfinite_note(&ds.fields, nonfinite).map(|n| n.prefixed(name)));
    report.messages.extend(crate::source::null_text_note(&ds.fields, null_text).map(|n| n.prefixed(name)));
    report.messages.extend(crate::source::not_utf8_note(&ds.fields, not_utf8, encoding).map(|n| n.prefixed(name)));
}

/// The files of a Shapefile, read into memory.
pub(crate) struct ShapefileParts {
    pub shp: Vec<u8>,
    pub shx: Option<Vec<u8>>,
    pub dbf: Vec<u8>,
    pub prj: Option<String>,
    pub cpg: Option<Vec<u8>>,
}

/// Notice when a `.shp` header's declared file length (bytes 24–27, big-endian 16-bit words)
/// disagrees with the file's actual byte size `actual_len`. Returns `None` when the header is
/// shorter than 100 bytes, not a `.shp` (file code != 9994), or matches `actual_len`.
pub(crate) fn shp_header_length_note(header: &[u8], actual_len: u64, by_shx: bool) -> Option<crate::loss::Note> {
    if header.len() < 100 {
        return None;
    }
    let file_code = i32::from_be_bytes(header.get(0..4)?.try_into().ok()?);
    if file_code != 9994 {
        return None;
    }
    let declared_words = i32::from_be_bytes(header.get(24..28)?.try_into().ok()?);
    let declared_bytes = i64::from(declared_words) * 2;
    if i64::try_from(actual_len).ok() == Some(declared_bytes) {
        return None;
    }
    let how = if by_shx { "the shapes were read by the .shx" } else { "the shapes were read to the end of the file" };
    let text = if declared_words < 0 {
        format!("the .shp header gives an invalid file length ({declared_words} words), but the file holds {actual_len} bytes; {how}")
    } else {
        format!("the .shp header says the file is {declared_bytes} bytes, but it holds {actual_len}; {how}")
    };
    Some(crate::loss::Note::plain(text))
}

/// When `header` declares a different file length than `actual_len`, updates its file-length field
/// (bytes 24–27, in 16-bit words) to `actual_len / 2` so `shapefile::ShapeReader` does not stop
/// early at a stale header length (such as 50 words / 100 bytes) or try to read past EOF on an
/// over-declared length. Returns `true` when the header was patched.
pub(crate) fn patch_shp_header_length(header: &mut [u8], actual_len: usize) -> bool {
    if shp_header_length_note(header, actual_len as u64, false).is_none() {
        return false;
    }
    let words = i32::try_from(actual_len / 2).unwrap_or(i32::MAX);
    if let Some(slot) = header.get_mut(24..28) {
        slot.copy_from_slice(&words.to_be_bytes());
    }
    true
}

fn shapefile_header_geometry_type(shape_type: shapefile::ShapeType) -> GeometryType {
    use shapefile::ShapeType as S;
    match shape_type {
        S::Point | S::PointM | S::PointZ | S::Multipoint | S::MultipointM | S::MultipointZ => GeometryType::Point,
        S::Polyline | S::PolylineM | S::PolylineZ => GeometryType::Polyline,
        S::Polygon | S::PolygonM | S::PolygonZ => GeometryType::Polygon,
        S::NullShape | S::Multipatch => GeometryType::None,
    }
}

/// Decodes attributes and shapes from borrowed slices without cloning the `.shp`, `.shx` or
/// `.dbf` bodies. Callers guarantee the `.dbf` has no deleted records (as Publish verifies).
/// Without `places`, the shapes' places in longitude/latitude aren't counted: the read says
/// nothing of those it can't place, and the layer's box there is found when first asked for
/// ([`Dataset::lonlat_extent`]). For a read only compared, whose report isn't kept.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_shapefile_slices_with_encoding(
    shp: &[u8],
    shx: Option<&[u8]>,
    dbf: &[u8],
    prj: Option<&str>,
    cpg: Option<&[u8]>,
    name: &str,
    crs: Option<Crs>,
    override_name: Option<&str>,
    places: bool,
) -> Result<(Dataset, ReadReport)> {
    use std::io::Cursor;
    let fmt = |e: shapefile::Error| DataError::Format(format!("Shapefile: {e}"));
    if crate::dbf::has_deleted_records(dbf) {
        return Err(DataError::Format(format!("{name}: .dbf contains deleted records")));
    }
    let dbf_read = dbf_reader_slice(dbf, cpg, name, override_name)?;
    let orig_header: Option<[u8; 100]> = shp.get(..100).and_then(|h| h.try_into().ok());
    let actual_shp_len = shp.len();
    let mut header = shp.get(..100.min(shp.len())).unwrap_or(shp).to_vec();
    let stale_header = patch_shp_header_length(&mut header, actual_shp_len);
    let shp_reader = PatchedSlice::new(header, shp.get(100.min(shp.len())..).unwrap_or(&[]));
    let shapes = match shx {
        Some(shx) => shapefile::ShapeReader::with_shx(shp_reader, Cursor::new(shx)),
        None => shapefile::ShapeReader::new(shp_reader),
    }
    .map_err(fmt)?;
    let too_large = || DataError::Format(format!("{name}: the Shapefile's rows are too large"));
    read_shapefile_readers_with_encoding(
        dbf_read,
        shapes,
        stale_header,
        orig_header,
        actual_shp_len,
        prj,
        name,
        crs,
        override_name,
        usize::MAX,
        &too_large,
        places,
    )
}

/// Decodes attributes and shapes together, tracking geometry lost during CRS conversion so
/// a later projection definition cannot silently repair an incomplete layer.
pub(crate) fn read_shapefile_parts_with_encoding(
    parts: ShapefileParts,
    name: &str,
    crs: Option<Crs>,
    override_name: Option<&str>,
) -> Result<(Dataset, ReadReport)> {
    use std::io::Cursor;
    let fmt = |e: shapefile::Error| DataError::Format(format!("Shapefile: {e}"));
    let dbf_read = dbf_reader(parts.dbf, parts.cpg.as_deref(), name, override_name, usize::MAX, || {
        DataError::Format(format!("{name}: the Shapefile's deleted records are too large"))
    })?;
    let mut shp_bytes = parts.shp;
    let orig_header: Option<[u8; 100]> = shp_bytes.get(..100).and_then(|h| h.try_into().ok());
    let actual_shp_len = shp_bytes.len();
    let stale_header = patch_shp_header_length(&mut shp_bytes, actual_shp_len);
    let shapes = match parts.shx {
        Some(shx) => shapefile::ShapeReader::with_shx(Cursor::new(shp_bytes), Cursor::new(shx)),
        None => shapefile::ShapeReader::new(Cursor::new(shp_bytes)),
    }
    .map_err(fmt)?;
    read_shapefile_readers_with_encoding(
        dbf_read,
        shapes,
        stale_header,
        orig_header,
        actual_shp_len,
        parts.prj.as_deref(),
        name,
        crs,
        override_name,
        usize::MAX,
        &|| DataError::Format(format!("{name}: the Shapefile's rows are too large")),
        true,
    )
}

#[expect(clippy::too_many_arguments, reason = "internal reader takes opened .shp/.dbf readers plus shapefile metadata")]
fn read_shapefile_readers_with_encoding<RS, RD>(
    dbf_read: DbfRead<RD>,
    mut shapes: shapefile::ShapeReader<RS>,
    stale_header: bool,
    orig_header: Option<[u8; 100]>,
    actual_shp_len: usize,
    prj: Option<&str>,
    name: &str,
    crs: Option<Crs>,
    override_name: Option<&str>,
    left: usize,
    too_large: &dyn Fn() -> DataError,
    places: bool,
) -> Result<(Dataset, ReadReport)>
where
    RS: std::io::Read + std::io::Seek,
    RD: std::io::Read + std::io::Seek,
{
    use shapefile::Shape;
    enum ShpShapes<'a, R: std::io::Read + std::io::Seek> {
        /// Indexed by `.shx`: reads each shape at its `.shx` offset so neither a stale `.shp`
        /// header length nor out-of-order `.shx` offsets stop iteration early.
        Indexed { reader: &'a mut shapefile::ShapeReader<R>, next: usize, count: usize },
        /// Sequential scan without a `.shx`: reads shapes in order up to the file's real length.
        Sequential(shapefile::reader::ShapeIterator<'a, R, Shape>),
    }
    impl<R: std::io::Read + std::io::Seek> ShpShapes<'_, R> {
        fn next(&mut self) -> Option<std::result::Result<Shape, shapefile::Error>> {
            match self {
                Self::Indexed { reader, next, count } => {
                    if *next >= *count {
                        return None;
                    }
                    let i = *next;
                    *next += 1;
                    reader.read_nth_shape(i)
                }
                Self::Sequential(iter) => iter.next(),
            }
        }
    }
    let DbfRead { reader: mut dbf, fields, decimals, mut report, not_utf8, deleted, encoding } = dbf_read;
    let indexed_count = shapes.shape_count().ok();
    let indexed = indexed_count.is_some();
    if stale_header
        && let Some(header) = orig_header.as_ref()
        && let Some(note) = shp_header_length_note(header, actual_shp_len as u64, indexed)
    {
        report.messages.push(note.prefixed(name));
    }
    let header_kind = shapefile_header_geometry_type(shapes.header().shape_type);
    let mut ds = Dataset::new(name, GeometryType::None, fields);
    ds.dbf_encoding = override_name.map(str::to_owned);
    // A system given or in a `.prj` (even one that can't be used, said on its own) isn't one
    // RustGIS assumed.
    let declared = crs.is_some() || prj.is_some();
    let to_lonlat = match crs {
        Some(c) => {
            ds.crs = Some(c);
            Some(c.transformer().map_err(DataError::Format)?)
        }
        None => shapefile_crs(prj, &mut report)?.map(|(crs, t)| {
            ds.crs = Some(crs);
            t
        }),
    };
    let (mut zm_shapes, mut not_numbers) = (0usize, 0usize);
    // The datum grids the read began with, for the layer's box in longitude/latitude.
    let generation = crate::raster::crs::grid_generation();
    let mut counts = DbfCounts::new(ds.fields.len(), not_utf8, encoding);
    let mut builder = ReadBuilder::new(&ds.fields);
    let mut source_kind = GeometryType::None;
    let pt = |x: f64, y: f64| Coord::new(x, y);
    // Repeated field names read the same decoded value, as they did before. Move the final
    // use from the record into the columns so ordinary text does not need a second allocation.
    let mut take_text: Vec<_> = {
        let mut seen = std::collections::HashSet::new();
        ds.fields.iter().rev().map(|f| seen.insert(f.name.as_str())).collect()
    };
    take_text.reverse();
    // Paired by position: a record marked deleted is read as any other, and left out with its shape.
    let (mut is_deleted, mut left_out) = (deleted_by_position(&deleted), 0);
    // Each shape is read with its record, a shape that can't be read too: `shapefile`'s own pairing
    // returns a shape's error before reading its record, which shifts every later record. Shapes
    // past the last record, and records past the last shape, are counted.
    // Without a `.shx`, a shape that can't be read leaves the reader inside it: the shapes after it
    // can't be found, so the pairing stops there, and the records after it are said.
    let records = dbf.header().num_records as usize;
    let mut lost_extra = false;
    let mut shape_iter = match indexed_count {
        Some(count) => ShpShapes::Indexed { reader: &mut shapes, next: 0, count },
        None => ShpShapes::Sequential(shapes.iter_shapes()),
    };
    let mut record_iter = dbf.iter_records();
    let (mut pairs, mut extra_shapes, mut extra_unreadable, mut lost_track) = (0usize, 0usize, 0usize, false);
    while let Some(shape) = shape_iter.next() {
        let Some(record) = record_iter.next() else {
            // Counted, those that can't be read too; without a `.shx` up to the first of those,
            // past which the file can't be followed.
            let mut shape = shape;
            loop {
                crate::progress::check()?;
                extra_shapes += 1;
                if shape.is_err() {
                    extra_unreadable += 1;
                    if !indexed {
                        lost_extra = true;
                        break;
                    }
                }
                match shape_iter.next() {
                    Some(next) => shape = next,
                    None => break,
                }
            }
            break;
        };
        let k = pairs;
        pairs += 1;
        lost_track = shape.is_err() && !indexed;
        if is_deleted(k) {
            left_out += 1;
            if lost_track {
                break;
            }
            continue;
        }
        let (Ok(shape), Ok(mut record)) = (shape, record) else {
            report.skipped += 1;
            if lost_track {
                break;
            }
            continue;
        };
        zm_shapes += usize::from(!matches!(
            shape,
            Shape::NullShape | Shape::Point(_) | Shape::Multipoint(_) | Shape::Polyline(_) | Shape::Polygon(_) | Shape::Multipatch(_)
        ));
        let geom = match shape {
            Shape::NullShape => None,
            Shape::Point(p) => Some(Geometry::Point(pt(p.x, p.y))),
            Shape::PointM(p) => Some(Geometry::Point(pt(p.x, p.y))),
            Shape::PointZ(p) => Some(Geometry::Point(pt(p.x, p.y))),
            Shape::Multipoint(m) => Some(Geometry::MultiPoint(m.points().iter().map(|p| pt(p.x, p.y)).collect())),
            Shape::MultipointM(m) => Some(Geometry::MultiPoint(m.points().iter().map(|p| pt(p.x, p.y)).collect())),
            Shape::MultipointZ(m) => Some(Geometry::MultiPoint(m.points().iter().map(|p| pt(p.x, p.y)).collect())),
            Shape::Polyline(l) => Some(Geometry::Line(l.parts().iter().map(|p| p.iter().map(|q| pt(q.x, q.y)).collect()).collect())),
            Shape::PolylineM(l) => Some(Geometry::Line(l.parts().iter().map(|p| p.iter().map(|q| pt(q.x, q.y)).collect()).collect())),
            Shape::PolylineZ(l) => Some(Geometry::Line(l.parts().iter().map(|p| p.iter().map(|q| pt(q.x, q.y)).collect()).collect())),
            Shape::Polygon(p) => {
                Some(group_rings(p.rings().iter().map(|r| (r.points().iter().map(|q| pt(q.x, q.y)).collect(), is_outer(r))).collect()))
            }
            Shape::PolygonM(p) => {
                Some(group_rings(p.rings().iter().map(|r| (r.points().iter().map(|q| pt(q.x, q.y)).collect(), is_outer(r))).collect()))
            }
            Shape::PolygonZ(p) => {
                Some(group_rings(p.rings().iter().map(|r| (r.points().iter().map(|q| pt(q.x, q.y)).collect(), is_outer(r))).collect()))
            }
            Shape::Multipatch(_) => {
                report.skipped += 1;
                continue;
            }
        };
        if source_kind == GeometryType::None
            && let Some(g) = &geom
        {
            source_kind = g.kind();
        }
        // A coordinate that isn't a number (NaN, which some writers use for an empty point, or an
        // infinity) has no place: the shape keeps its attributes without its geometry, counted
        // (#1985). Checked before converting, so it isn't taken for a conversion that failed.
        let geom = match geom {
            Some(g) if !g.is_finite() => {
                not_numbers += 1;
                None
            }
            g => g,
        };
        let attrs = dbf_attrs(&mut record, &ds.fields, &mut counts, &take_text)?;
        drop(record);
        builder.push_next(geom, attrs, left, too_large)?;
    }
    drop(shapes);
    drop(dbf);
    ds.features = builder.finish();
    // Each shape is kept as the file holds it, in its own system, and counted when it has no
    // place in longitude/latitude: every place converted to be checked, on several threads for a
    // large file ([`crate::ReadPlaces::by`]), none kept but the layer's box there, for the notice
    // of a `.prj` that doesn't match the coordinates.
    let counted = match &to_lonlat {
        Some(t) if places => Some(crate::ReadPlaces::by(&ds.features, |g| places_lonlat(g, t))?),
        _ => None,
    };
    let places = counted.as_ref();
    ds.drop_zm(&mut report, zm_shapes);
    report.messages.extend(deleted_records_note(name, left_out, true));
    if extra_shapes > 0 {
        let unreadable = match (extra_unreadable, lost_extra) {
            (0, _) => String::new(),
            (_, true) => " (the last of them can't be read, and without a .shx the .shp isn't followed past it)".to_string(),
            (n, false) => format!(" ({n} of them can't be read)"),
        };
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedFeature,
            format!("{name}: {extra_shapes} shape(s) past the .dbf's last record have no attributes and were left out{unreadable}"),
        ));
    }
    if lost_track && records > pairs {
        report.messages.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedFeature, format!(
            "{name}: shape {pairs} can't be read and the Shapefile has no .shx to find the next one by: the {} record(s) after it were left out",
            records.saturating_sub(pairs)
        )));
    } else if records > pairs && extra_shapes == 0 && !lost_track {
        let text = if pairs == 0 {
            format!("{name}: no shapes were read or indexed; all {records} dBASE record(s) have no shape and were left out")
        } else {
            format!("{name}: {} dBASE record(s) past the .shp's last shape have no shape and were left out", records - pairs)
        };
        report.messages.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedFeature, text));
    }
    dbf_notices(&ds, &mut report, &counts);
    ds.geometry_type = dominant_type(&ds);
    // Shapes whose coordinates aren't numbers, or a Shapefile whose `.shp` header declares a
    // geometry type (even when no shapes could be read), must not silently turn a spatial layer
    // into an attribute-only table.
    if ds.geometry_type == GeometryType::None {
        ds.geometry_type = if not_numbers > 0 && source_kind != GeometryType::None { source_kind } else { header_kind };
    }
    integral_numeric_to_integer(&mut ds, &decimals, None);
    // Held in its own system when it has one RustGIS converts; only coordinates read as
    // longitude/latitude are checked for being so.
    if let Some(c) = ds.crs.filter(|_| to_lonlat.is_some()) {
        ds.held_in = c;
        if let Some(places) = places {
            ds.features.keep_lonlat_extent(c, generation, places.all);
        }
    }
    // Beyond longitude/latitude: as the file's shapes come out there from the `.prj`'s system
    // (one that doesn't match them), counted; or as they are without a system to convert from.
    match ds.crs.filter(|_| to_lonlat.is_some()) {
        Some(c) => report.messages.extend(places.and_then(|p| beyond_lonlat_note("shapes", p.beyond, c))),
        None if ds.extent().beyond_lonlat() => {
            let text = "coordinates are not longitude/latitude; RustGIS reads them as WGS 84 and they may draw out of place";
            report.messages.push(if declared {
                crate::loss::Note::plain(text)
            } else {
                crate::loss::Note::loss(crate::loss::LossCode::AssumedCrs, text)
            });
        }
        None => {}
    }
    if report.skipped > 0 {
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedFeature,
            format!("{} shapes were unreadable or unsupported", report.skipped),
        ));
    }
    if not_numbers > 0 {
        report.messages.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedGeometry, format!(
            "{name}: {not_numbers} shape(s) have a coordinate that isn't a number (NaN or infinite): their features are kept without geometry"
        )));
    }
    if let Some(c) = ds.crs.filter(|_| to_lonlat.is_some()) {
        report.messages.extend(places.and_then(|p| kept_unplaced_note("shapes", p.unplaced, p.placed == 0, c)));
    }
    Ok((ds, report))
}

/// Converts a Shapefile's coordinates to longitude/latitude, from the coordinate system in its
/// `.prj`: `None` for longitude/latitude, or when there's no `.prj` or it isn't understood (said in
/// the report). Another body's system that can't be read is an error, because its coordinates
/// would land in the wrong place as longitude/latitude.
pub(crate) fn shapefile_crs(prj: Option<&str>, report: &mut ReadReport) -> Result<Option<(Crs, crate::raster::Transformer)>> {
    let Some(prj) = prj else { return Ok(None) };
    let crs = match crate::raster::wkt::read_wkt_noted(prj) {
        Ok((c, notes)) => {
            for n in notes {
                report.messages.push(n.prefixed("the .prj file"));
            }
            c
        }
        Err(e) => {
            if let Some(refused) = planetary::refused_wkt(prj, &e) {
                return Err(DataError::Format(format!("the .prj file: {refused}")));
            }
            report.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::AssumedCrs,
                format!("the .prj file: {e}; coordinates are read as longitude/latitude"),
            ));
            return Ok(None);
        }
    };
    if crs == crate::raster::Crs::LonLat {
        return Ok(None);
    }
    match crs.transformer() {
        Ok(t) => Ok(Some((crs, t))),
        Err(e) => {
            report.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::AssumedCrs,
                format!("the .prj file: {e}; coordinates are read as longitude/latitude"),
            ));
            Ok(None)
        }
    }
}

/// A dBASE Numeric column with no decimals declared whose values are all whole numbers
/// within ±9.0e15 is read as Integer. A column with decimals declared (decimals > 0)
/// remains Double. The values changed are typed again within `scratch` bytes (if given): what the
/// read has left.
fn integral_numeric_to_integer(ds: &mut Dataset, decimals: &[u8], scratch: Option<usize>) {
    const LIMIT: f64 = 9.0e15;
    for fi in 0..ds.fields.len() {
        if ds.fields.get(fi).map(|f| f.ty) != Some(FieldType::Double) {
            continue;
        }
        // Decimals missing from a malformed header can't be ruled out: the column stays Double.
        if decimals.get(fi).is_none_or(|&d| d > 0) {
            continue;
        }
        let whole = ds.features.rows().all(|f| match f.get(fi) {
            Some(ValueRef::Float(v)) => v.fract() == 0.0 && v.abs() < LIMIT,
            _ => true,
        });
        let any = ds.features.rows().any(|f| matches!(f.get(fi), Some(ValueRef::Float(_))));
        if !whole || !any {
            continue;
        }
        if let Some(f) = ds.fields.get_mut(fi) {
            f.ty = FieldType::Integer;
        }
        ds.features
            .try_each_value_mut_within(fi, scratch, |_, v| {
                if let Value::Float(x) = *v {
                    *v = Value::Int(x as i64);
                }
                Ok::<(), std::convert::Infallible>(())
            })
            .unwrap_or(());
    }
}

/// WGS 84 as ESRI WKT, for a Shapefile's `.prj`.
pub(crate) const WGS84_PRJ: &str = "GEOGCS[\"GCS_WGS_1984\",DATUM[\"D_WGS_1984\",SPHEROID[\"WGS_1984\",6378137.0,298.257223563]],PRIMEM[\"Greenwich\",0.0],UNIT[\"Degree\",0.0174532925199433]]";

/// The longest prefix of `s` whose text takes at most `max` bytes in `encoder`'s code page, cut at a
/// character boundary: what a `.dbf` in that code page holds of it.
fn cut_encoded<'a>(s: &'a str, max: usize, encoder: &shapefile::dbase::encoding::DynEncoding) -> &'a str {
    use shapefile::dbase::encoding::Encoding;
    let fits = |t: &str| encoder.encode(t).map_or(t.len(), |b| b.len()) <= max;
    if fits(s) {
        return s;
    }
    // The longest prefix that fits: a character takes at least one byte, so it is within `max`
    // characters, and a shorter prefix never takes more bytes.
    let ends: Vec<usize> = s.char_indices().map(|(i, _)| i).skip(1).take(max).chain([s.len()]).collect();
    let (mut lo, mut hi) = (0usize, ends.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if ends.get(mid - 1).is_some_and(|&e| fits(s.get(..e).unwrap_or(""))) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo.checked_sub(1).and_then(|i| ends.get(i)).and_then(|&e| s.get(..e)).unwrap_or("")
}

/// The longest prefix of `s` that fits in `max` bytes, cut at a character boundary.
pub(crate) fn cut(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s.get(..end).unwrap_or("")
}

/// What an export to a Shapefile says when field names don't fit dBase's (at most 10 bytes,
/// unique without regard to case), or `None` when every name is kept: one notice, counting the
/// fields renamed and naming the first few as `'old' → 'new'`. `target` names what was written.
/// Line breaks, other control characters and the characters that reorder text (bidirectional
/// marks, embeddings, overrides and isolates) in a name or in `target` show as spaces, and a
/// long name only its first 40 bytes.
pub fn shapefile_names_note(fields: &[Field], target: &str) -> Option<crate::loss::Note> {
    names_note(fields, dbf_names(fields), target, "a Shapefile (10 bytes at most, unique ignoring case)")
}

/// The column each field gets in a GeoPackage: its name, unless an earlier field's column or the
/// id or geometry column has it without regard to case, as SQLite compares column names; then
/// the name with `_1`, `_2`… added (a later `a` beside `A` becomes `a_1`).
pub fn geopackage_columns(fields: &[Field]) -> Vec<String> {
    let (fid, geom) = (free_column_name(fields, "fid"), free_column_name(fields, "geom"));
    let mut columns: Vec<String> = Vec::with_capacity(fields.len());
    for f in fields {
        let taken =
            |n: &str| columns.iter().any(|c| c.eq_ignore_ascii_case(n)) || n.eq_ignore_ascii_case(&fid) || n.eq_ignore_ascii_case(&geom);
        let name = (0..).map(|i| if i == 0 { f.name.clone() } else { format!("{}_{i}", f.name) }).find(|n| !taken(n));
        columns.push(name.unwrap_or_else(|| f.name.clone()));
    }
    columns
}

/// A name no field has, ignoring case (`base`, else `base_1`, `base_2`, …): a GeoPackage's id and
/// geometry columns.
pub(crate) fn free_column_name(fields: &[Field], base: &str) -> String {
    let taken = |n: &str| fields.iter().any(|f| f.name.eq_ignore_ascii_case(n));
    (0..).map(|i| if i == 0 { base.to_string() } else { format!("{base}_{i}") }).find(|n| !taken(n)).unwrap_or_else(|| base.to_string())
}

/// What an export to a GeoPackage says when field names differ only in case, which SQLite's
/// columns can't ([`geopackage_columns`]), or `None` when every name is kept; written as
/// [`shapefile_names_note`] is.
pub fn geopackage_names_note(fields: &[Field], target: &str) -> Option<crate::loss::Note> {
    names_note(fields, geopackage_columns(fields), target, "a GeoPackage (unique ignoring case)")
}

/// The repeated property names made distinct in a GeoJSON export.
pub fn geojson_names_note(ds: &Dataset, target: &str) -> Option<crate::loss::Note> {
    geojson_written_names_note(&ds.fields, ds.features.len(), target)
}

/// A chunked export has the schema and count separately. A collection without features
/// writes no property names.
pub(crate) fn geojson_written_names_note(fields: &[Field], written: usize, target: &str) -> Option<crate::loss::Note> {
    if written == 0 {
        return None;
    }
    names_note(fields, geojson_names(fields), target, GEOJSON_NAMES)
}

const GEOJSON_NAMES: &str = "GeoJSON (unique property names)";

/// One notice of the fields whose names became `names` in `target`, a file of the kind `what`
/// describes, or `None` when every name is kept.
fn names_note(fields: &[Field], names: Vec<impl AsRef<str>>, target: &str, what: &str) -> Option<crate::loss::Note> {
    let mut changes = FieldRenames::default();
    changes.add(None, fields, names);
    changes.note(target, what)
}

/// One count and up to five examples for an export, even when it contains several layers.
#[derive(Default)]
pub struct FieldRenames {
    count: usize,
    listed: Vec<String>,
}

impl FieldRenames {
    /// Count a layer once if it contributed properties to a GeoJSON package or web map.
    pub fn add_geojson(&mut self, ds: &Dataset) {
        if !ds.features.is_empty() {
            self.add(Some(&ds.name), &ds.fields, geojson_names(&ds.fields));
        }
    }

    /// Report the changes across all the layers written to `target`.
    pub fn geojson_note(self, target: &str) -> Option<crate::loss::Note> {
        self.note(target, GEOJSON_NAMES)
    }

    // A name read from a file, like a path or layer name, can hold anything, at any length: the
    // notice stays one line, reads in the order it is written, and copies no more of a field name
    // than it shows.
    fn add(&mut self, layer: Option<&str>, fields: &[Field], names: Vec<impl AsRef<str>>) {
        for (field, name) in fields.iter().zip(names) {
            let (old, new) = (field.name.as_str(), name.as_ref());
            if old == new {
                continue;
            }
            self.count += 1;
            if self.listed.len() == 5 {
                continue;
            }
            let (o, n) = (dbf_notice_name(old), dbf_notice_name(new));
            // A name made unique keeps its start and gains an ending, which a cut at the end
            // hides: cut in the middle instead.
            let (o, n) = if o == n || n.ends_with('…') { (notice_name_ends(old), notice_name_ends(new)) } else { (o, n) };
            let prefix = layer.map(|name| format!("{}: ", dbf_notice_name(name))).unwrap_or_default();
            self.listed.push(format!("{prefix}'{o}' → '{n}'"));
        }
    }

    fn note(self, target: &str, what: &str) -> Option<crate::loss::Note> {
        if self.count == 0 {
            return None;
        }
        let target: String = target.chars().map(dbf_notice_char).collect();
        let more = if self.count > 5 { format!(" and {} more", self.count - 5) } else { String::new() };
        let count = if self.count == 1 { "1 field name was".to_string() } else { format!("{} field names were", self.count) };
        Some(crate::loss::Note::loss(
            crate::loss::LossCode::ChangedFieldName,
            format!("{target}: {count} changed to fit {what}: {}{more}", self.listed.join(", ")),
        ))
    }
}

/// What an export to `target` says of the date fields it writes as ISO 8601 text, losing the field
/// type: a Shapefile's date-time fields (a `.dbf` has date fields only). `None` for other formats,
/// whose dates are text anyway or are written as dates, or without such fields.
pub fn dates_as_text_note(fields: &[Field], target: &str) -> Option<String> {
    let ext = Path::new(target).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if export_loss_kind(&ext) != Losses::Dbf {
        return None;
    }
    let dates: Vec<String> =
        fields.iter().filter(|f| f.ty == FieldType::DateTime).map(|f| format!("'{}'", dbf_notice_name(&f.name))).collect();
    if dates.is_empty() {
        return None;
    }
    let target: String = target.chars().map(dbf_notice_char).collect();
    let listed: Vec<&str> = dates.iter().take(5).map(String::as_str).collect();
    let more = if dates.len() > 5 { format!(" and {} more", dates.len() - 5) } else { String::new() };
    let count = if dates.len() == 1 { "1 date-time field was".to_string() } else { format!("{} date-time fields were", dates.len()) };
    Some(format!("{target}: {count} written as text (ISO 8601), not as dates: {}{more}", listed.join(", ")))
}

/// Counts, for each field, the date-times at an offset other than UTC's (`+02:00`), which a
/// GeoPackage holds in UTC: the moment is kept, the offset it was shown at isn't.
pub fn offset_dates<'a>(features: impl IntoIterator<Item = crate::RowRef<'a>>, fields: &[Field]) -> Vec<usize> {
    let offset = |v: ValueRef<'_>| matches!(v, ValueRef::DateTime(t) if t.offset().is_some_and(|o| o != 0));
    let mut counts = vec![0usize; fields.len()];
    for f in features {
        for ((n, field), v) in counts.iter_mut().zip(fields).zip(f.values()) {
            // Text in a date field that reads as a date is written as that date (as a read takes it).
            let text =
                matches!(v, ValueRef::Text(t) if field.ty.is_temporal() && offset(Value::parse_stored_counted(t, field.ty).0.view()));
            if offset(v) || text {
                *n += 1;
            }
        }
    }
    counts
}

/// Whether a value written to a date field of type `ty` has digits past the millisecond, which a
/// GeoPackage's DATETIME doesn't keep (text that reads as a date-time counts as that, digits past
/// the microsecond included).
pub(crate) fn past_millisecond(v: ValueRef<'_>, ty: FieldType) -> bool {
    // A moment in a date field is written as it is, and reads as null ([`text_in_dates`] counts
    // it); in any other field a date-time is written to the millisecond.
    if ty == FieldType::Date {
        return false;
    }
    let fine = |v: ValueRef<'_>| matches!(v, ValueRef::DateTime(t) if t.micros().rem_euclid(1000) != 0);
    fine(v)
        || matches!(v, ValueRef::Text(t) if ty.is_temporal() && {
            let (d, cut) = Value::parse_stored_counted(t, ty);
            cut || fine(d.view())
        })
}

/// Counts, for each field, the date-times with digits past the millisecond, which a GeoPackage
/// holds rounded to the millisecond.
pub fn fine_dates<'a>(features: impl IntoIterator<Item = crate::RowRef<'a>>, fields: &[Field]) -> Vec<usize> {
    let mut counts = vec![0usize; fields.len()];
    for f in features {
        for ((n, field), v) in counts.iter_mut().zip(fields).zip(f.values()) {
            *n += usize::from(past_millisecond(v, field.ty));
        }
    }
    counts
}

/// What a GeoPackage export to `target` says of the date-times it rounded to the millisecond
/// ([`fine_dates`]). `None` when there were none.
pub fn fine_dates_note(fields: &[Field], counts: &[usize], target: &str) -> Option<crate::loss::Note> {
    let total: usize = counts.iter().sum();
    if total == 0 {
        return None;
    }
    let target: String = target.chars().map(dbf_notice_char).collect();
    let what = if total == 1 { "1 date-time was".to_string() } else { format!("{total} date-times were") };
    Some(crate::loss::Note::loss(
        crate::loss::LossCode::ChangedRounded,
        format!("{target}: {what} rounded to the millisecond, as GeoPackage stores them, in {}", named_fields(fields, counts)),
    ))
}

/// What a GeoPackage export to `target` says of the date-times it wrote in UTC ([`offset_dates`]).
/// `None` when there were none.
pub fn utc_dates_note(fields: &[Field], counts: &[usize], target: &str) -> Option<crate::loss::Note> {
    let total: usize = counts.iter().sum();
    if total == 0 {
        return None;
    }
    let target: String = target.chars().map(dbf_notice_char).collect();
    let what = if total == 1 { "1 date-time was".to_string() } else { format!("{total} date-times were") };
    Some(crate::loss::Note::loss(
        crate::loss::LossCode::DroppedValue,
        format!(
            "{target}: {what} written in UTC, as GeoPackage stores them, without their own offsets, in {}",
            named_fields(fields, counts)
        ),
    ))
}

/// Counts, for each field, the values a FlatGeobuf export writes: non-null ones of features that
/// have geometry (the others aren't in the file).
pub fn written_values<'a>(features: impl IntoIterator<Item = crate::RowRef<'a>>, fields: &[Field]) -> Vec<usize> {
    let mut counts = vec![0usize; fields.len()];
    for f in features.into_iter().filter(|f| f.geometry().is_some()) {
        for (n, v) in counts.iter_mut().zip(f.values()) {
            *n += usize::from(!v.is_null());
        }
    }
    counts
}

/// What a FlatGeobuf export to `target` says of its date fields with no values written
/// ([`written_values`]): the format has no date type, so a reader tells dates from date-times by
/// the values, and these come back as date-time fields. `None` when there were none.
pub fn fgb_empty_dates_note(fields: &[Field], written: &[usize], target: &str) -> Option<String> {
    let empty: Vec<usize> =
        fields.iter().enumerate().map(|(i, f)| usize::from(f.ty == FieldType::Date && written.get(i).copied().unwrap_or(0) == 0)).collect();
    let total: usize = empty.iter().sum();
    if total == 0 {
        return None;
    }
    let target: String = target.chars().map(dbf_notice_char).collect();
    let what = if total == 1 { "1 date field has".to_string() } else { format!("{total} date fields have") };
    Some(format!(
        "{target}: {what} no values, and FlatGeobuf can't tell a date from a date-time, so it reads back as a date-time field, in {}",
        named_fields(fields, &empty)
    ))
}

/// Counts, for each date field, the values in it that a GeoPackage export writes in a form a read
/// gives back as null: text that isn't a date, a number or yes/no, and a date-time with a time or
/// zone in a date field.
pub fn text_in_dates<'a>(features: impl IntoIterator<Item = crate::RowRef<'a>>, fields: &[Field]) -> Vec<usize> {
    let mut counts = vec![0usize; fields.len()];
    for f in features {
        for ((n, field), v) in counts.iter_mut().zip(fields).zip(f.values()) {
            let text = matches!(v, ValueRef::Text(t) if !v.asks_null() && Value::parse_stored_counted(t, field.ty).0.is_null());
            let moment = field.ty == FieldType::Date && matches!(v, ValueRef::DateTime(t) if !t.is_date());
            let other = matches!(v, ValueRef::Int(_) | ValueRef::Float(_) | ValueRef::Bool(_));
            if field.ty.is_temporal() && (text || moment || other) {
                *n += 1;
            }
        }
    }
    counts
}

/// For each field, how many values a GeoPackage export writes empty in a yes/no field, as they
/// aren't yes or no ([`Value::as_yes_no`]): `0.5`, `maybe`, a date. Null and empty text aren't counted.
pub fn unheld_yes_no(ds: &Dataset) -> Vec<usize> {
    unheld_yes_no_rows(ds.features.rows(), &ds.fields)
}

/// [`unheld_yes_no`] over any row stream, for chunked GeoPackage exports.
pub fn unheld_yes_no_rows<'a>(rows: impl IntoIterator<Item = crate::RowRef<'a>>, fields: &[Field]) -> Vec<usize> {
    let mut counts = vec![0usize; fields.len()];
    for f in rows {
        for ((n, field), v) in counts.iter_mut().zip(fields).zip(f.values()) {
            *n += usize::from(field.ty == FieldType::Boolean && !v.asks_null() && v.as_yes_no().is_none());
        }
    }
    counts
}

/// What a GeoPackage export to `target` says of the values it wrote empty in yes/no fields
/// ([`unheld_yes_no`]). `None` when there was none.
pub fn unheld_yes_no_note(fields: &[Field], counts: &[usize], target: &str) -> Option<crate::loss::Note> {
    let total: usize = counts.iter().sum();
    if total == 0 {
        return None;
    }
    let target: String = target.chars().map(dbf_notice_char).collect();
    let what = if total == 1 { "1 value isn't yes or no and was".to_string() } else { format!("{total} values aren't yes or no and were") };
    Some(crate::loss::Note::loss(
        crate::loss::LossCode::DroppedValue,
        format!("{target}: {what} written empty, in {}", named_fields(fields, counts)),
    ))
}

/// What a GeoPackage export to `target` says of the text it wrote in date fields
/// ([`text_in_dates`]). `None` when there was none.
pub fn text_in_dates_note(fields: &[Field], counts: &[usize], target: &str) -> Option<crate::loss::Note> {
    let total: usize = counts.iter().sum();
    if total == 0 {
        return None;
    }
    let target: String = target.chars().map(dbf_notice_char).collect();
    let what = if total == 1 {
        "1 value isn't a date and was written as it is, and reads".to_string()
    } else {
        format!("{total} values aren't dates and were written as they are, and read")
    };
    Some(crate::loss::Note::loss(
        crate::loss::LossCode::DroppedValue,
        format!("{target}: {what} back empty, in {}", named_fields(fields, counts)),
    ))
}

/// The fields with a count, quoted, the first five named: `'a', 'b' and 3 more`.
pub(crate) fn named_fields(fields: &[Field], counts: &[usize]) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    let mut named = fields.iter().zip(counts).filter(|(_, n)| **n > 0).map(|(f, _)| &f.name);
    for (i, name) in named.by_ref().take(5).enumerate() {
        if i != 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "'{}'", dbf_notice_name(name));
    }
    let more = named.count();
    if more > 0 {
        let _ = write!(out, " and {more} more");
    }
    out
}

/// Keeps a diagnostic on one line and prevents field names from reordering its text.
pub fn dbf_notice_char(c: char) -> char {
    let reorders = matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    if c.is_control() || reorders || matches!(c, '\u{2028}' | '\u{2029}') { ' ' } else { c }
}

/// A field name as a notice shows it: cut after 40 bytes, with controls and directional marks
/// flattened. [`notice_name_ends`] cuts in the middle instead.
pub fn dbf_notice_name(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars().map(dbf_notice_char) {
        if out.len() + c.len_utf8() > 40 {
            out.push('…');
            break;
        }
        out.push(c);
    }
    out
}

/// `name` as a notice shows it, flattened like [`dbf_notice_name`], but cut in the middle: its
/// first and last 20 bytes, so a name made unique by an ending shows it. Reads no more of the
/// name than it keeps.
fn notice_name_ends(name: &str) -> String {
    let len: usize = name.chars().map(|c| dbf_notice_char(c).len_utf8()).sum();
    if len <= 40 {
        return name.chars().map(dbf_notice_char).collect();
    }
    let fit = |chars: &mut dyn Iterator<Item = char>| {
        let mut len = 0;
        chars
            .map(dbf_notice_char)
            .take_while(|c| {
                len += c.len_utf8();
                len <= 20
            })
            .collect::<Vec<char>>()
    };
    let start: String = fit(&mut name.chars()).into_iter().collect();
    let end: String = fit(&mut name.chars().rev()).into_iter().rev().collect();
    format!("{start}…{end}")
}

/// Value losses counted independently for each dBase field, using only rows the writer keeps.
#[derive(Clone, Copy, Default)]
struct DbfLosses {
    text: usize,
    empty: usize,
    rounded: usize,
}

/// Counts text cut to 254 bytes, non-null values left empty, and numbers rounded to the field's
/// precision, in rows whose geometry is written. Each kind has one notice naming the affected
/// source fields (first five, bounded and flattened); a clean dataset gives none.
pub fn shapefile_values_notes(ds: &Dataset, target: &str) -> Vec<crate::loss::Note> {
    // A check that never stops can't fail.
    shapefile_values_notes_checked(ds, target, || Ok(())).unwrap_or_default()
}

/// [`shapefile_values_notes`], asking `check` before each row.
fn shapefile_values_notes_checked(ds: &Dataset, target: &str, check: fn() -> Result<()>) -> Result<Vec<crate::loss::Note>> {
    let decimals = shapefile_decimals(ds, check)?;
    let mut counts = vec![DbfLosses::default(); ds.fields.len()];
    for row in &ds.features {
        check()?;
        if shapefile_keeps(row.geometry(), ds.geometry_type) {
            count_dbf_losses(row, &ds.fields, &decimals, &mut counts);
        }
    }
    Ok(dbf_loss_notes(&ds.fields, &counts, target))
}

fn count_dbf_losses(row: crate::RowRef<'_>, fields: &[Field], decimals: &[usize], counts: &mut [DbfLosses]) {
    for (k, (field, value)) in fields.iter().zip(row.values()).enumerate() {
        if value.is_null() {
            continue;
        }
        let Some(loss) = counts.get_mut(k) else { continue };
        match field.ty {
            // A date-time field is written as its text too, so text held in one is cut the same way.
            FieldType::Text | FieldType::DateTime if value.shown_text().len() > 254 => loss.text += 1,
            FieldType::Date if !value.asks_null() && dbf_date(value).is_none() => loss.empty += 1,
            FieldType::Integer | FieldType::Double => {
                let d = decimals.get(k).copied().unwrap_or(0);
                let width = if field.ty == FieldType::Integer { 18 } else { 24 };
                shapefile_encode::count_dbf_number_loss(value, field.ty, d, width, loss);
            }
            FieldType::Boolean if dbf_boolean(value).is_none() => loss.empty += 1,
            _ => {}
        }
    }
}

fn dbf_loss_notes(fields: &[Field], counts: &[DbfLosses], target: &str) -> Vec<crate::loss::Note> {
    let selected = |count: fn(&DbfLosses) -> usize| {
        let total: usize = counts.iter().map(count).sum();
        let fields: Vec<_> = fields.iter().zip(counts).filter(|(_, n)| count(n) > 0).map(|(f, _)| f.name.as_str()).collect();
        let names: Vec<_> = fields.iter().take(5).map(|s| format!("'{}'", dbf_notice_name(s))).collect();
        let more = if fields.len() > 5 { format!(" and {} more", fields.len() - 5) } else { String::new() };
        (total, format!("{}{more}", names.join(", ")))
    };
    let target: String = target.chars().map(dbf_notice_char).collect();
    let mut notes = Vec::new();
    let (cut, fields) = selected(|n| n.text);
    if cut > 0 {
        let what = if cut == 1 { "1 text value was".into() } else { format!("{cut} text values were") };
        notes.push(crate::loss::Note::loss(
            crate::loss::LossCode::ChangedCut,
            format!("{target}: {what} cut to at most 254 bytes, in {fields}"),
        ));
    }
    let (empty, fields) = selected(|n| n.empty);
    if empty > 0 {
        let what = if empty == 1 {
            "1 value couldn't be written to its dBase field and was".into()
        } else {
            format!("{empty} values couldn't be written to their dBase fields and were")
        };
        notes.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedValue, format!("{target}: {what} left empty, in {fields}")));
    }
    let (rounded, fields) = selected(|n| n.rounded);
    if rounded > 0 {
        let what = if rounded == 1 { "1 number was".into() } else { format!("{rounded} numbers were") };
        notes.push(crate::loss::Note::loss(
            crate::loss::LossCode::ChangedRounded,
            format!("{target}: {what} rounded to fit dBase field precision, in {fields}"),
        ));
    }
    notes
}

/// The names of the `.dbf` columns a Shapefile written from `fields` has, in order
/// ([`dbf_names`]).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn shapefile_column_names(fields: &[Field]) -> Vec<String> {
    dbf_names(fields)
}

/// The part of a field name that fits the writer's dBase field name limit.
fn dbf_name_base(name: &str) -> &str {
    let base = cut(name.trim(), 10);
    if base.is_empty() { "FIELD" } else { base }
}

#[derive(Default)]
struct DbfNames {
    taken: std::collections::HashSet<String>,
    next_suffix: std::collections::HashMap<String, usize>,
}

impl DbfNames {
    /// Assigns the first available name, case-insensitively, in field order.
    fn assign(&mut self, name: &str) -> String {
        let base = dbf_name_base(name);
        let key = base.to_ascii_lowercase();
        if self.taken.insert(key.clone()) {
            return base.to_owned();
        }
        let next = self.next_suffix.entry(key).or_insert(1);
        for i in *next..100_000 {
            let tag = format!("_{i}");
            let name = format!("{}{tag}", cut(base, 10 - tag.len()));
            if self.taken.insert(name.to_ascii_lowercase()) {
                *next = i + 1;
                return name;
            }
        }
        base.to_owned()
    }
}

/// dBase field names (at most 10 bytes, unique without regard to case) for the fields.
fn dbf_names(fields: &[Field]) -> Vec<String> {
    let mut names = DbfNames::default();
    fields.iter().map(|field| names.assign(&field.name)).collect()
}

/// Decimal places for each field, using only rows the Shapefile writes. A Double gets as many
/// as fit in 24 characters beside its largest whole part, up to 15. `check` runs before each row.
/// The writer passes one that looks at Cancel, as do the notices of a file made in memory; those
/// counted once the file is in place pass one that doesn't.
fn shapefile_decimals(ds: &Dataset, check: fn() -> Result<()>) -> Result<Vec<usize>> {
    let mut decimals = vec![0; ds.fields.len()];
    let mut maxima: Vec<_> =
        ds.fields.iter().enumerate().filter(|(_, field)| field.ty == FieldType::Double).map(|(k, _)| (k, 0.0_f64)).collect();
    if maxima.is_empty() {
        return Ok(decimals);
    }
    for row in &ds.features {
        check()?;
        if !shapefile_keeps(row.geometry(), ds.geometry_type) {
            continue;
        }
        for (k, max) in &mut maxima {
            if let Some(v) = row.values().nth(*k).and_then(ValueRef::as_f64).filter(|v| v.is_finite()) {
                *max = max.max(v.abs());
            }
        }
    }
    for (k, max) in maxima {
        if let Some(d) = decimals.get_mut(k) {
            *d = dbf_decimals(max);
        }
    }
    Ok(decimals)
}

fn dbf_decimals(max: f64) -> usize {
    // Digits before the point, a sign and the point itself; the rest are decimals.
    let int_digits = if max >= 1.0 { (max.log10().floor() as usize).saturating_add(1) } else { 1 };
    24usize.saturating_sub(int_digits + 2).min(15)
}

/// The number a `.dbf` numeric field of type `ty` with `d` decimals holds for `v`: none for a
/// value that isn't a number, or one rejected by the selected column's `width` and precision.
/// Rejected numbers are left empty rather than cut short.
fn dbf_number(v: ValueRef<'_>, ty: FieldType, d: usize, width: usize) -> Option<f64> {
    let x = v.as_f64().filter(|x| {
        // A whole number past 2^53 would be held only rounded (dBase's decimal text goes through
        // f64), and one too small for the field's decimals would read 0.
        let exact = !(matches!(v, ValueRef::Int(i) if i.unsigned_abs() > 1 << 53)
            || ty == FieldType::Double && *x != 0.0 && x.abs() < 0.5 * 10f64.powi(-(d as i32)));
        exact && format!("{x:.d$}").len() <= width
    })?;
    Some(if ty == FieldType::Integer { x.round() } else { x })
}

/// The exponent-notation text, as ArcGIS writes float columns (`2.50000000000e+08` in `F(19,11)`,
/// #4163), that an `F` column `width` wide with `d` decimals holds `v` in when its fixed-point text
/// can't hold it exactly; `v` is a value of a field of type `ty`, a decimal or a whole number.
/// `None` when the fixed-point text holds it, when the exponent text doesn't fit or doesn't read
/// back as `v`, or when `v` is a whole number (`Value::Int`) past 2^53, which it would hold only
/// rounded.
fn dbf_float_exponent(v: ValueRef<'_>, ty: FieldType, d: usize, width: usize) -> Option<String> {
    if matches!(v, ValueRef::Int(i) if i.unsigned_abs() > 1 << 53) {
        return None;
    }
    let x = v.as_f64().filter(|x| matches!(ty, FieldType::Double | FieldType::Integer) && x.is_finite())?;
    let fixed = format!("{x:.d$}");
    if fixed.len() <= width && fixed.parse::<f64>().ok() == Some(x) {
        return None;
    }
    // Rust writes `2.5e8`; a `.dbf` number's exponent has its sign and at least two digits.
    let text = format!("{x:.d$e}");
    let (mantissa, exponent) = text.split_once('e')?;
    let exponent: i32 = exponent.parse().ok()?;
    let text = format!("{mantissa}e{}{:02}", if exponent < 0 { '-' } else { '+' }, exponent.unsigned_abs());
    (text.len() <= width && text.parse::<f64>().ok() == Some(x)).then_some(text)
}

/// The day a `.dbf` date field holds for `v`: a date, a date-time at midnight without a zone, or
/// text that is one. Anything else is left empty.
fn dbf_date(v: ValueRef<'_>) -> Option<crate::date::Date> {
    match v {
        ValueRef::Date(d) => Some(d),
        ValueRef::DateTime(t) if t.is_date() => Some(t.date()),
        ValueRef::Text(t) => match Value::parse_stored(t, FieldType::Date) {
            Value::Date(d) => Some(d),
            _ => None,
        },
        _ => None,
    }
}

/// The Boolean values the dBase writer accepts; an incompatible value is left empty.
fn dbf_boolean(value: ValueRef<'_>) -> Option<bool> {
    match value {
        ValueRef::Bool(b) => Some(b),
        ValueRef::Int(i) => Some(i != 0),
        _ => None,
    }
}

/// The notice for the `left_out` features an export to `name` (a file of extension `ext`) left
/// out, as [`write_path_in`] and [`write_bytes_in`] count them; `None` when none were. A
/// Shapefile export (`.shp`, or zipped) writes only drawable geometry of the layer's one kind (it
/// writes no null shapes, though the format has them); FlatGeobuf, KML and GPX exports write only
/// features with geometry; the other formats leave nothing out.
pub fn left_out_note(name: &str, ext: &str, left_out: usize) -> Option<crate::loss::Note> {
    (left_out > 0).then(|| match export_loss_kind(ext) {
        Losses::Dbf => format!(
            "{name}: {left_out} features left out of the Shapefile: without drawable geometry, or with geometry of another kind than the layer's"
        ),
        _ => format!("{name}: {left_out} features without drawable geometry were left out"),
    })
    .map(|t| crate::loss::Note::loss(crate::loss::LossCode::DroppedFeature, t))
}

/// Changes made by a CSV export to geometry and to text guarded for spreadsheets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CsvLosses {
    /// Features of a point layer with more than one point (a multipoint), or another shape,
    /// written as one point.
    pub as_one_point: usize,
    /// Features whose geometry isn't written: in a line or polygon layer (or one that declares
    /// no type), and in a point layer those with no point to write (an empty multipoint).
    pub unwritten: usize,
    /// Written with coordinate columns, as a point layer: a streamed export knows this from its
    /// chunks when the layer declares no type ([`CsvLosses::coordinates_note`]).
    pub points: bool,
    /// Values prefixed with an apostrophe, counted by field.
    pub guarded: Vec<usize>,
    /// Coordinate rows that can let a competing attribute pair win on reimport.
    unusable_points: usize,
}

impl CsvLosses {
    /// The losses of `features` in a layer of type `gt`; a streamed export adds up its chunks'.
    pub fn of<'a>(features: impl IntoIterator<Item = crate::RowRef<'a>>, gt: GeometryType, fields: &[Field]) -> Result<Self> {
        Self::of_placed(features, gt, fields, &|c| Some(c))
    }

    /// As [`CsvLosses::of`], for features whose points are written where `place` puts them (in
    /// another system): only the points are converted, not the features.
    fn of_placed<'a>(
        features: impl IntoIterator<Item = crate::RowRef<'a>>,
        gt: GeometryType,
        fields: &[Field],
        place: &dyn Fn(Coord) -> Option<Coord>,
    ) -> Result<Self> {
        let mut out = Self::none_yet(gt, fields);
        for feature in features {
            crate::progress::check()?;
            out.count(&Row::held(feature), gt, place);
        }
        Ok(out)
    }

    /// The losses of such a layer before any feature is counted.
    fn none_yet(gt: GeometryType, fields: &[Field]) -> Self {
        Self { points: gt == GeometryType::Point, guarded: vec![0; fields.len()], ..Self::default() }
    }

    /// Adds `feature`'s losses, its point written where `place` puts it.
    fn count(&mut self, feature: &Row<'_>, gt: GeometryType, place: &dyn Fn(Coord) -> Option<Coord>) {
        for (count, value) in self.guarded.iter_mut().zip(feature.values()) {
            *count += usize::from(matches!(value, ValueRef::Text(text) if csv_needs_guard(text)));
        }
        let geometry = feature.geometry.as_deref();
        let point = if self.points { geometry.and_then(Geometry::label_point) } else { None };
        if self.points && !point.and_then(place).is_some_and(usable_degree_point) {
            self.unusable_points += 1;
        }
        let Some(g) = geometry else { return };
        match (gt, g) {
            (GeometryType::Point, Geometry::Point(_)) => {}
            // No point to write: its coordinate cells are left empty.
            (GeometryType::Point, _) if point.is_none() => self.unwritten += 1,
            (GeometryType::Point, Geometry::MultiPoint(v)) if v.len() <= 1 => {}
            (GeometryType::Point, _) => self.as_one_point += 1,
            // A layer of lines or polygons, or one that declares no type: no coordinates.
            _ => self.unwritten += 1,
        }
    }

    /// One notice for each loss of a layer written to `target`; none without loss. Geometry
    /// not written is counted by feature, whatever its kind: a layer of one type can hold others.
    pub fn notes(&self, fields: &[Field], target: &str) -> Vec<crate::loss::Note> {
        let mut notes = Vec::new();
        if self.as_one_point > 0 {
            let what = if self.as_one_point == 1 {
                "1 feature has more than one point (a multipoint, line or polygon) and was".to_string()
            } else {
                format!("{} features have more than one point (a multipoint, line or polygon) and were", self.as_one_point)
            };
            notes.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedGeometry,
                format!("{target}: {what} written as one, as CSV holds a point a row"),
            ));
        }
        if self.unwritten > 0 {
            let what = if self.unwritten == 1 { "1 feature".to_string() } else { format!("{} features", self.unwritten) };
            notes.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedGeometry,
                format!("{target}: CSV holds a point a row, so the geometry of {what} wasn't written, only the attributes"),
            ));
        }
        notes.extend(csv_guarded_headers_note(fields, target));
        notes.extend(csv_guarded_cells_note(fields, &self.guarded, target));
        notes
    }

    /// Warns when adding the CSV back may use attributes for geometry. This can happen when the
    /// coordinate names are all taken or when unusable coordinate rows let a competing pair win.
    pub fn coordinates_note(&self, fields: &[Field], target: &str) -> Option<String> {
        self.coordinates_note_in(fields, target, Crs::LonLat)
    }

    /// As [`CsvLosses::coordinates_note`], for a CSV written in `crs`. In a projected system, the
    /// x and y columns come first and reading takes them first when given the system, unless the
    /// fields hold every name they could have.
    pub fn coordinates_note_in(&self, fields: &[Field], target: &str, crs: Crs) -> Option<String> {
        if !self.points {
            return None;
        }
        if !crs.is_geographic() {
            let [x, y] = csv_projected_names(fields);
            let target: String = target.chars().map(dbf_notice_char).collect();
            return (x != "x" && x != "easting" || y != "y" && y != "northing").then(|| {
                // The names that moved the columns: each axis's two, when both are taken.
                let names: Vec<String> = [(x != "x" && x != "easting", ["x", "easting"]), (y != "y" && y != "northing", ["y", "northing"])]
                    .into_iter()
                    .filter(|(moved, _)| *moved)
                    .flat_map(|(_, names)| names.map(|n| format!("'{n}'")))
                    .collect();
                format!(
                    "{target}: the fields have the names {}, so the coordinates are in columns '{}' and '{}'; pick those columns when adding the file back",
                    names.join(" and ").replacen(" and ", ", ", names.len().saturating_sub(2)),
                    dbf_notice_name(&x),
                    dbf_notice_name(&y)
                )
            });
        }
        let header: Vec<String> = csv_coordinate_names(fields).into_iter().chain(fields.iter().map(|f| f.name.clone())).collect();
        let alternative = found_non_geographic_xy(&header);
        let geographic = found_geographic_xy(&header);
        let found = geographic.or(alternative);
        let name = |i: usize| dbf_notice_name(header.get(i).map_or("", String::as_str));
        let target: String = target.chars().map(dbf_notice_char).collect();
        if found == Some((0, 1)) {
            return alternative.filter(|_| self.unusable_points > 0).map(|(x, y)| {
                format!(
                    "{target}: {} of the exported coordinate rows lack a usable longitude/latitude position; adding the file back may read columns '{}' and '{}' as coordinates. To use the exported geometry, pick '{}' and '{}'",
                    self.unusable_points,
                    name(x),
                    name(y),
                    name(0),
                    name(1)
                )
            });
        }
        let read = match (geographic, alternative) {
            (Some((lon, lat)), Some((x, y))) => format!(
                "may read '{}' and '{}' or '{}' and '{}' as the coordinates, which can move the points",
                name(lon),
                name(lat),
                name(x),
                name(y)
            ),
            _ => match found {
                Some((x, y)) => format!("reads columns '{}' and '{}' as the coordinates, which moves the points", name(x), name(y)),
                None => "reads no coordinates".to_string(),
            },
        };
        Some(format!(
            "{target}: the fields have every name read as a longitude or latitude, so the coordinates are in columns '{}' and '{}'; adding the file back {read} unless those columns are picked",
            name(0),
            name(1)
        ))
    }
}

impl std::ops::AddAssign for CsvLosses {
    /// Adds a chunk's losses for the same layer and fields.
    fn add_assign(&mut self, other: Self) {
        self.as_one_point += other.as_one_point;
        self.unwritten += other.unwritten;
        self.points |= other.points;
        if self.guarded.is_empty() {
            self.guarded = other.guarded;
        } else {
            for (total, count) in self.guarded.iter_mut().zip(other.guarded) {
                *total += count;
            }
        }
        self.unusable_points += other.unusable_points;
    }
}

/// What reading a CSV, Shapefile, KML or GPX export back does to its text, counted for each field
/// over the features the writer writes and reading keeps: spaces around text dropped, blank text
/// read as null, and features and vertices reading skips. Readers, as they are:
/// - CSV (and Data Interop's WKT CSV) keeps a cell as it is; an empty one reads as null, and so
///   does one of spaces in a column read as numbers, and text `<Null>` ([`Value::parse_file`]).
/// - dBase drops the spaces after text, and reads text of spaces only, or `<Null>`, as null
///   ([`read_dbf`]).
/// - KML and GPX trim each value; a blank name reads as null, and a blank KML extended data
///   value too in a column read as numbers ([`type_text_columns`], for each kind of geometry's
///   layer). A KML description and an explicitly typed string id are kept as they are. KML
///   declares even all-null columns in its Schema; GPX writes only names, which [`gpx_notes`] says.
///
/// A streamed export adds up its chunks' (`+=`): whether reading takes a column as numbers, which
/// decides what its blanks become, is settled over all of them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextLosses {
    /// For each layer reading gives (KML: points, lines, polygons; the others: one), each field's,
    /// in the layer's order.
    layers: Vec<Vec<FieldText>>,
    /// Only the spaces after text are dropped (dBase).
    ends_only: bool,
    /// Features written that reading skips (KML, GPX): no coordinate in longitude/latitude, or
    /// too few for their shape.
    unread: usize,
    /// Vertices of the features reading keeps (KML, GPX) that don't read back with them
    /// ([`crate::kml::lost_vertices`], [`crate::gpx::lost_vertices`]).
    vertices: usize,
}

/// One field's [`TextLosses`] in one layer read back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct FieldText {
    /// Text with spaces around it that reading drops, unless its column reads as numbers (the
    /// text is then a number, and read as one).
    padded: usize,
    /// Text with spaces around it in a KML or GPX name, which reading trims whatever its
    /// extended data column's type.
    name_padded: usize,
    /// dBase text with a NUL in what the file keeps: reading keeps only the text before it, and
    /// reads it as null when that is blank (#2415).
    nul: usize,
    /// CSV text starting with an apostrophe before a formula's first character (`'=x`), which
    /// reading takes for the formula guard and drops ([`unguard`], #2415).
    apostrophe: usize,
    /// Blank text, read as null.
    blank: usize,
    /// Text `<Null>` ([`Value::is_null_marker`]), which CSV and dBase read as null.
    markers: usize,
    /// Blank text read as null in a column read as numbers, else read as it is.
    blank_in_numbers: usize,
    /// Text of spaces only: read as null in a column read as numbers, else as empty text.
    spaces: usize,
    /// The column's written text, when reading types the column from its values.
    column: Option<TextColumn>,
}

/// How reading treats one copy of a field's text.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TextRead {
    /// A CSV cell, as it is.
    Cell,
    /// A dBase Character column: the spaces after it dropped.
    Dbf,
    /// A KML or GPX name: trimmed, a blank one null.
    Name,
    /// KML extended data: trimmed, its column typed from its values.
    Data,
}

/// Whether a longitude and latitude are in range, which the KML and GPX readers keep.
pub(crate) fn lon_lat_in_range(x: f64, y: f64) -> bool {
    (-180.0..=180.0).contains(&x) && (-90.0..=90.0).contains(&y)
}

impl TextLosses {
    /// The losses of `features`, with `fields`, in a layer of type `gt` written to a file of
    /// extension `ext` (lowercase), each KML or GPX feature named from field `name_field`; none
    /// for another format.
    ///
    /// One pass over the features without a check for Cancel: the counts of a pass stopped half
    /// way would understate the losses, so it can't return early. It formats each value once,
    /// in memory, which is less than the write it follows (the same formatting, plus the write),
    /// and a streamed export counts a chunk at a time, looking at Cancel between chunks.
    pub fn of<'a>(
        features: impl IntoIterator<Item = crate::RowRef<'a>>,
        fields: &[Field],
        gt: GeometryType,
        ext: &str,
        name_field: Option<usize>,
    ) -> Self {
        Self::of_rows(features.into_iter().map(Row::held), fields, gt, ext, name_field)
    }

    /// [`TextLosses::of`] for features given a row at a time.
    fn of_rows<'a>(rows: impl Iterator<Item = Row<'a>>, fields: &[Field], gt: GeometryType, ext: &str, name_field: Option<usize>) -> Self {
        let kind = export_loss_kind(ext);
        let (csv, shp, kml, gpx) =
            (matches!(kind, Losses::Csv | Losses::Wkt), kind == Losses::Dbf, kind == Losses::Kml, kind == Losses::Gpx);
        if !(csv || shp || kml || gpx) {
            return Self::default();
        }
        // How reading treats each field's copies: a KML name field is the placemark's name and,
        // unless called `name` (whose copy reading leaves out as the same), extended data too.
        let reads: Vec<Vec<TextRead>> = (fields.iter().enumerate())
            .map(|(k, f)| {
                let named = (kml || gpx) && Some(k) == name_field;
                let mut reads = Vec::new();
                if named {
                    reads.push(TextRead::Name);
                }
                if csv {
                    reads.push(TextRead::Cell);
                } else if shp && matches!(f.ty, FieldType::Text | FieldType::DateTime) {
                    reads.push(TextRead::Dbf);
                } else if kml
                    && f.name != "description"
                    && !crate::interop::kml_typed_string(f)
                    && !(named && f.name.eq_ignore_ascii_case("name"))
                {
                    // A KML description and an explicitly typed string id keep their text.
                    reads.push(TextRead::Data);
                }
                reads
            })
            .collect();
        let fresh: Vec<FieldText> = reads
            .iter()
            .map(|r| FieldText { column: (csv || r.contains(&TextRead::Data)).then(TextColumn::default), ..FieldText::default() })
            .collect();
        // KML reads a layer for each kind of geometry, and types each one's columns apart.
        let mut layers = vec![fresh; if kml { 3 } else { 1 }];
        let mut unread = 0usize;
        let mut vertices = 0usize;
        let layer_of = |g: &Geometry| match g.kind() {
            _ if !kml => 0,
            GeometryType::Point => 0,
            GeometryType::Polyline => 1,
            _ => 2,
        };
        for feature in rows {
            let layer = match feature.geometry.as_deref() {
                _ if csv => 0,
                g if shp && shapefile_keeps(g, gt) => 0,
                Some(g) if kml && crate::kml::keeps(g) => {
                    vertices = vertices.saturating_add(crate::kml::lost_vertices(g));
                    layer_of(g)
                }
                Some(g) if gpx && crate::gpx::keeps(g) => {
                    vertices = vertices.saturating_add(crate::gpx::lost_vertices(g));
                    layer_of(g)
                }
                // Written, and skipped on reading (a GPX empty multipoint isn't written at all, and
                // is said as left out).
                Some(g) if kml || (gpx && !matches!(g, Geometry::MultiPoint(v) if v.is_empty())) => {
                    unread = unread.saturating_add(1);
                    continue;
                }
                _ => continue,
            };
            let Some(layer) = layers.get_mut(layer) else { continue };
            for ((v, loss), reads) in feature.values().zip(layer.iter_mut()).zip(&reads) {
                if v.is_null() {
                    continue;
                }
                // Text absorbs every later value, so a column typed Text needs no more.
                if let Some(column) = &mut loss.column
                    && !column.is_text()
                {
                    let (guard, cell) = if csv { csv_cell(v) } else { ("", v.file_text()) };
                    // Guarded text types its column as text, as its apostrophe alone does.
                    let text = if guard.is_empty() { cell.as_ref() } else { guard };
                    // CSV's `<Null>` reads as null, so it types a column no more than an empty cell.
                    if !(csv && Value::is_null_marker(text)) {
                        column.add(text);
                    }
                }
                let ValueRef::Text(s) = v else { continue };
                // A value is counted once, however many copies of it are written (a KML name
                // field's extended data, a GPX multipoint's waypoints): by its first copy, the
                // name, whose loss is never less than the extended data's.
                if let Some(read) = reads.first() {
                    if *read == TextRead::Dbf {
                        shapefile_encode::count_dbf_text_loss(s, loss);
                        continue;
                    }
                    let trimmed = s.trim();
                    let count = match read {
                        TextRead::Cell if s.is_empty() => &mut loss.blank,
                        TextRead::Cell if Value::is_null_marker(s) => &mut loss.markers,
                        TextRead::Cell if s.strip_prefix('\'').is_some_and(|rest| rest.starts_with(FORMULA_START)) => &mut loss.apostrophe,
                        TextRead::Cell if trimmed.is_empty() => &mut loss.blank_in_numbers,
                        TextRead::Name if trimmed.is_empty() => &mut loss.blank,
                        TextRead::Name if trimmed.len() < s.len() => &mut loss.name_padded,
                        TextRead::Data if s.is_empty() => &mut loss.blank_in_numbers,
                        TextRead::Data if trimmed.is_empty() => &mut loss.spaces,
                        TextRead::Data if trimmed.len() < s.len() => &mut loss.padded,
                        _ => continue,
                    };
                    *count += 1;
                }
            }
        }
        Self { layers, ends_only: shp, unread, vertices }
    }

    /// One notice for each loss of a layer with `fields` written to `target`, with a count and
    /// the fields; none without loss.
    pub fn notes(&self, fields: &[Field], target: &str) -> Vec<crate::loss::Note> {
        let numbers = |t: &FieldText| t.column.is_some_and(|c| c.ty() != FieldType::Text);
        // Each field's count over the layers read back.
        let counts = |count: &dyn Fn(&FieldText) -> usize| -> Vec<usize> {
            (0..fields.len()).map(|k| self.layers.iter().filter_map(|l| l.get(k)).map(count).sum()).collect()
        };
        let trimmed = counts(&|t| t.name_padded + if numbers(t) { 0 } else { t.padded + t.spaces });
        let blank = counts(&|t| t.blank + t.markers + if numbers(t) { t.blank_in_numbers + t.spaces } else { 0 });
        let markers = self.layers.iter().flatten().any(|t| t.markers > 0);
        let target: String = target.chars().map(dbf_notice_char).collect();
        let mut notes = Vec::new();
        let n: usize = trimmed.iter().sum();
        if n > 0 {
            let what = match (n, self.ends_only) {
                (1, true) => "1 text value ends with spaces".to_string(),
                (1, false) => "1 text value starts or ends with spaces, tabs or line breaks".to_string(),
                (n, true) => format!("{n} text values end with spaces"),
                (n, false) => format!("{n} text values start or end with spaces, tabs or line breaks"),
            };
            notes.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedValue,
                format!("{target}: {what}, which reading the file back drops, in {}", named_fields(fields, &trimmed)),
            ));
        }
        let n: usize = blank.iter().sum();
        if n > 0 {
            let what = match (n, markers) {
                (1, false) => "1 blank text value reads".to_string(),
                (n, false) => format!("{n} blank text values read"),
                (1, true) => "1 text value, blank or Null in angle brackets, reads".to_string(),
                (n, true) => format!("{n} text values, blank or Null in angle brackets, read"),
            };
            notes.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedValue,
                format!("{target}: {what} back as empty (null), in {}", named_fields(fields, &blank)),
            ));
        }
        let nul = counts(&|t| t.nul);
        let n: usize = nul.iter().sum();
        if n > 0 {
            let what = if n == 1 { "1 text value holds".to_string() } else { format!("{n} text values hold") };
            notes.push(crate::loss::Note::loss(crate::loss::LossCode::ChangedCut, format!(
                "{target}: {what} a NUL character, and reading the file back keeps only the text before it, read as empty (null) when that is blank, in {}",
                named_fields(fields, &nul)
            )));
        }
        let apostrophe = counts(&|t| t.apostrophe);
        let n: usize = apostrophe.iter().sum();
        if n > 0 {
            let what = if n == 1 { "1 text value starts".to_string() } else { format!("{n} text values start") };
            notes.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedValue, format!(
                "{target}: {what} with an apostrophe before =, +, -, @, a tab or a line break, which reading the file back takes for the formula guard and drops, in {}",
                named_fields(fields, &apostrophe)
            )));
        }
        if self.unread > 0 {
            let what = if self.unread == 1 { "1 feature is".to_string() } else { format!("{} features are", self.unread) };
            notes.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedFeature,
                format!(
                    "{target}: {what} written but won't read back: no coordinate is inside longitude/latitude, or too few for the shape"
                ),
            ));
        }
        if self.vertices > 0 {
            let what = if self.vertices == 1 { "1 vertex won't".to_string() } else { format!("{} vertices won't", self.vertices) };
            notes.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedGeometry,
                format!(
                    "{target}: {what} read back with the features kept: outside longitude/latitude, or in a part left with too few to keep"
                ),
            ));
        }
        notes
    }
}

impl std::ops::AddAssign for TextLosses {
    /// Adds a chunk's losses, of the same fields.
    fn add_assign(&mut self, other: Self) {
        if self.layers.is_empty() {
            *self = other;
            return;
        }
        self.unread = self.unread.saturating_add(other.unread);
        self.vertices = self.vertices.saturating_add(other.vertices);
        for (a, b) in self.layers.iter_mut().zip(other.layers).flat_map(|(a, b)| a.iter_mut().zip(b)) {
            a.padded += b.padded;
            a.name_padded += b.name_padded;
            a.nul += b.nul;
            a.apostrophe += b.apostrophe;
            a.blank += b.blank;
            a.markers += b.markers;
            a.blank_in_numbers += b.blank_in_numbers;
            a.spaces += b.spaces;
            if let (Some(a), Some(b)) = (&mut a.column, b.column) {
                a.merge(b);
            }
        }
    }
}

/// What a GeoJSON, CSV, Shapefile, KML, KMZ or GPX file (extension `ext`) of the whole dataset `ds`
/// changes when written to `target`: GeoJSON's repeated names, [`CsvLosses`]' notices, KML's unusable field names,
/// [`gpx_notes`] with each feature named from `name_field`, and [`TextLosses`]' (a Shapefile's
/// other values are [`shapefile_values_notes`]). A streamed export counts CSV's changes a chunk
/// at a time instead.
pub fn export_losses_notes(ds: &Dataset, ext: &str, name_field: Option<usize>, target: &str) -> Result<crate::loss::Notes> {
    export_losses_notes_in(ds, ext, name_field, target, Crs::LonLat)
}

/// Notice for CSV/WKT CSV field names prefixed with an apostrophe for spreadsheet protection.
fn csv_guarded_headers_note(fields: &[Field], target: &str) -> Option<crate::loss::Note> {
    let guarded: Vec<String> =
        fields.iter().filter(|f| csv_needs_guard(&f.name)).map(|f| format!("'{}'", dbf_notice_name(&f.name))).collect();
    if guarded.is_empty() {
        return None;
    }
    let target: String = target.chars().map(dbf_notice_char).collect();
    let count = guarded.len();
    let (names, pronoun) = if count == 1 { ("field name", "it reads") } else { ("field names", "they read") };
    // A guarded name can come out the same as another field's name that already starts with an
    // apostrophe (`=1+1` and `'=1+1`): the file then holds two columns under one header.
    let clashes: Vec<String> = fields
        .iter()
        .filter(|f| csv_needs_guard(&f.name))
        .filter(|f| {
            let written = format!("'{}", f.name);
            fields.iter().any(|other| other.name == written)
        })
        .map(|f| format!("'{}'", dbf_notice_name(&f.name)))
        .collect();
    let clash = match clashes.len() {
        0 => String::new(),
        1 => format!("; 1 of them now has the same header as another field: {}", clashes.join(", ")),
        n => format!("; {n} of them now have the same header as another field: {}", clashes.join(", ")),
    };
    Some(crate::loss::Note::loss(
        crate::loss::LossCode::ChangedFieldName,
        format!(
            "{target}: CSV prefixed {count} {names} with an apostrophe for spreadsheet protection ({}); {pronoun} back with that prefix{clash}",
            guarded.join(", ")
        ),
    ))
}

/// Notice for CSV/WKT CSV text cells prefixed with an apostrophe for spreadsheet protection.
fn csv_guarded_cells_note(fields: &[Field], guarded: &[usize], target: &str) -> Option<crate::loss::Note> {
    let total: usize = guarded.iter().sum();
    if total == 0 {
        return None;
    }
    let target: String = target.chars().map(dbf_notice_char).collect();
    let values = if total == 1 { "value" } else { "values" };
    let affected = fields
        .iter()
        .zip(guarded)
        .filter(|(_, n)| **n > 0)
        .map(|(f, n)| format!("'{}' ({n})", dbf_notice_name(&f.name)))
        .collect::<Vec<_>>()
        .join(", ");
    Some(crate::loss::Note::loss(
        crate::loss::LossCode::ChangedCsvGuard,
        format!("{target}: CSV prefixed {total} text {values} with an apostrophe for spreadsheet protection in {affected}"),
    ))
}

/// As [`export_losses_notes`], for an export written in `crs`.
pub fn export_losses_notes_in(ds: &Dataset, ext: &str, name_field: Option<usize>, target: &str, crs: Crs) -> Result<crate::loss::Notes> {
    let mut notes = match export_loss_kind(ext) {
        Losses::GeoJson => geojson_names_note(ds, target).into_iter().collect(),
        Losses::Csv => {
            // Of the coordinates the file is written in: longitude/latitude, or another
            // geographic system's, whose points alone are converted to be checked (no copy of the
            // layer). A projected system's, and the layer's own geographic one, are counted as
            // they are held; for a projected one the degree count isn't read
            // (`coordinates_note_in`).
            let losses = if crs == Crs::LonLat {
                // Counts of what is written, not the writing: not a missing grid's loss.
                let to = ds.lonlat_conversion().map(crate::raster::Reprojection::unnoted).map_err(DataError::of_conversion)?;
                match csv_losses_in_lonlat(ds, &to)? {
                    (losses, 0) => losses,
                    // A place that can't be given there (written without its geometry, and said
                    // by [`unplaced_export_note`]): its points converted one by one, those that
                    // can't be counted as unusable.
                    _ => CsvLosses::of_placed(ds.features.rows(), ds.geometry_type, &ds.fields, &|c| to.point(c))?,
                }
            } else if crs.is_geographic() && crs != ds.coord_crs() {
                let to = ds.coord_crs().to(crs).map_err(DataError::Format)?;
                CsvLosses::of_placed(ds.features.rows(), ds.geometry_type, &ds.fields, &|c| to.point(c))?
            } else {
                CsvLosses::of(ds.features.rows(), ds.geometry_type, &ds.fields)?
            };
            csv_notes(&losses, &ds.fields, target, crs)
        }
        Losses::Wkt => {
            let mut notes = Vec::new();
            notes.extend(csv_guarded_headers_note(&ds.fields, target));
            let guarded_cells = CsvLosses::of(ds.features.rows(), GeometryType::None, &ds.fields)?;
            notes.extend(csv_guarded_cells_note(&ds.fields, &guarded_cells.guarded, target));
            notes
        }
        Losses::Kml => {
            let placed = written_with_geometry(ds)?;
            let mut losses = XmlLosses::new(&ds.fields);
            losses.count(ds.features.rows().zip(placed).filter_map(|(row, placed)| placed.then_some(row)))?;
            losses.kml_notes(&ds.fields, name_field, target)
        }
        Losses::Gpx => gpx_notes(ds, name_field, target)?,
        _ => Vec::new(),
    };
    notes.extend(text_losses_written(ds, ext, name_field)?.notes(&ds.fields, target));
    Ok(notes.into())
}

/// What a CSV written in `crs` says of `losses`.
fn csv_notes(losses: &CsvLosses, fields: &[Field], target: &str, crs: Crs) -> Vec<crate::loss::Note> {
    let mut notes = losses.notes(fields, target);
    notes.extend(losses.coordinates_note_in(fields, target, crs).map(crate::loss::Note::plain));
    notes
}

/// [`CsvLosses`] of `ds`'s copy in longitude/latitude (by `to`), each feature converted on its own
/// so that copy is never held, and how many of them lose their geometry there.
fn csv_losses_in_lonlat(ds: &Dataset, to: &crate::raster::Reprojection) -> Result<(CsvLosses, usize)> {
    let mut losses = CsvLosses::none_yet(ds.geometry_type, &ds.fields);
    let tally = Cell::default();
    for feature in Walk::in_lonlat(ds, to).rows(Some(&tally)) {
        crate::progress::check()?;
        losses.count(&feature, ds.geometry_type, &Some);
    }
    Ok((losses, tally.get().unplaced))
}

/// What [`export_losses_notes`] says of `ds`'s copy in longitude/latitude
/// ([`Dataset::in_lonlat_leaving_out`]), without that copy being held. (KML's and GPX's are
/// worked out from `ds` as it is, which converts as they go.)
pub fn export_losses_notes_in_lonlat(ds: &Dataset, ext: &str, name_field: Option<usize>, target: &str) -> Result<crate::loss::Notes> {
    if export_loss_kind(ext) != Losses::Csv {
        return export_losses_notes(ds, ext, name_field, target);
    }
    // Counts of what is written, not the writing: not a missing grid's loss.
    let to = ds.lonlat_conversion().map(crate::raster::Reprojection::unnoted).map_err(DataError::of_conversion)?;
    let (losses, _) = csv_losses_in_lonlat(ds, &to)?;
    let mut notes = csv_notes(&losses, &ds.fields, target, Crs::LonLat);
    notes.extend(text_losses_written(ds, ext, name_field)?.notes(&ds.fields, target));
    Ok(notes.into())
}

/// [`TextLosses`] of `ds` as written to a file with extension `ext`. KML and GPX hold
/// longitude/latitude, so a layer held in another system has its places checked where the writer
/// puts them: a run of features' geometry converted at a time (no copy of the layer), one with a place
/// that can't be given there without its geometry, as it is written.
fn text_losses_written(ds: &Dataset, ext: &str, name_field: Option<usize>) -> Result<TextLosses> {
    // Counts of what is written, not the writing: not a missing grid's loss.
    let to = if matches!(export_loss_kind(ext), Losses::Kml | Losses::Gpx) {
        Some(ds.lonlat_conversion().map(crate::raster::Reprojection::unnoted).map_err(DataError::of_conversion)?)
    } else {
        None
    };
    let Some(to) = to.filter(|to| !to.is_identity()) else {
        return Ok(TextLosses::of(ds.features.rows(), &ds.fields, ds.geometry_type, ext, name_field));
    };
    let mut losses = TextLosses::default();
    // Converted a run at a time, on several threads where that pays; only their geometry is.
    let mut rows = ds.features.rows().peekable();
    let mut run = Vec::new();
    while rows.peek().is_some() {
        let mut vertices = 0usize;
        run.clear();
        for row in rows.by_ref().take(8192) {
            crate::progress::check()?;
            if let Some(g) = row.geometry() {
                g.for_each_coord(|_| vertices = vertices.saturating_add(1));
            }
            run.push(row);
            if vertices >= 1 << 16 {
                break;
            }
        }
        let mut placed: Vec<crate::Feature> = run.iter().map(|f| crate::Feature::new(f.id(), f.geometry().cloned(), Vec::new())).collect();
        project_each_leaving_out(&mut placed, &to, false)?;
        let rows = run.iter().zip(placed).map(|(f, p)| Row { id: f.id(), geometry: p.geometry.map(Cow::Owned), row: *f });
        losses += TextLosses::of_rows(rows, &ds.fields, ds.geometry_type, ext, name_field);
    }
    Ok(losses)
}

/// Whole-layer XML losses that depend on which attributes and geometry were written.
pub(crate) struct XmlLosses {
    values: Vec<usize>,
    polygons: usize,
    holes: usize,
    multipoints: usize,
}

impl XmlLosses {
    pub(crate) fn new(fields: &[Field]) -> Self {
        Self { values: vec![0; fields.len()], polygons: 0, holes: 0, multipoints: 0 }
    }

    /// Counts the rows with geometry in output coordinates, before XML serialization.
    pub(crate) fn count<'a>(&mut self, rows: impl Iterator<Item = crate::RowRef<'a>>) -> Result<()> {
        for row in rows {
            crate::progress::check()?;
            let Some(geometry) = row.geometry() else { continue };
            for (count, value) in self.values.iter_mut().zip(row.values()) {
                *count += usize::from(!value.is_null());
            }
            match geometry {
                Geometry::Polygon(polys) => {
                    self.polygons += 1;
                    self.holes += polys.iter().map(|rings| rings.len().saturating_sub(1)).sum::<usize>();
                }
                Geometry::MultiPoint(v) if v.len() > 1 => self.multipoints += 1,
                _ => {}
            }
        }
        Ok(())
    }

    pub(crate) fn kml_notes(&self, fields: &[Field], name_field: Option<usize>, target: &str) -> Vec<crate::loss::Note> {
        xml_name_field_note(fields, name_field, target, true)
            .into_iter()
            .chain(self.kml_empty_fields_note(fields, target))
            .chain(self.kml_blank_names_note(fields, target))
            .collect()
    }

    /// A populated column with a blank name is written, but the KML reader drops it.
    fn kml_blank_names_note(&self, fields: &[Field], target: &str) -> Option<crate::loss::Note> {
        let populated = fields.iter().zip(&self.values).filter(|(f, n)| f.name.trim().is_empty() && **n > 0);
        let with_values = populated.clone().count();
        let values: usize = populated.map(|(_, n)| n).sum();
        (values > 0).then(|| {
        let target: String = target.chars().map(dbf_notice_char).collect();
        let fields = if with_values == 1 { "1 field".to_string() } else { format!("{with_values} fields") };
        let written = if values == 1 { "1 value".to_string() } else { format!("{values} values") };
        format!(
            "{target}: {fields} with a blank name, and {written} in them, won't read back: reading KML drops extended data without a name"
        )
    })
    .map(|t| crate::loss::Note::loss(crate::loss::LossCode::DroppedValue, t))
    }

    /// KML declares all columns. Blank names and empty columns coalesced into fixed columns
    /// still cannot retain their original definition; populated blank names are counted separately.
    fn kml_empty_fields_note(&self, fields: &[Field], target: &str) -> Option<crate::loss::Note> {
        let empty: Vec<_> = fields
            .iter()
            .zip(&self.values)
            .filter(|(field, written)| {
                let coalesced = ["name", "folder", "style"]
                    .iter()
                    .any(|name| field.name.eq_ignore_ascii_case(name) && (field.name != *name || field.ty != FieldType::Text))
                    || field.name == "description" && field.ty != FieldType::Text;
                **written == 0 && (field.name.trim().is_empty() || coalesced)
            })
            .map(|(field, _)| format!("'{}'", dbf_notice_name(&field.name)))
            .collect();
        let target: String = target.chars().map(dbf_notice_char).collect();
        (!empty.is_empty()).then(|| {
            let count = empty.len();
            let fields = if count == 1 { "field" } else { "fields" };
            // Fields with no values lose nothing: said, without a code.
            crate::loss::Note::plain(format!(
                "{target}: KML omitted {count} {fields} with no values in the placemarks written ({})",
                empty.join(", ")
            ))
        })
    }

    pub(crate) fn gpx_notes(&self, fields: &[Field], name_field: Option<usize>, target: &str) -> Vec<crate::loss::Note> {
        let mut notes: Vec<crate::loss::Note> = xml_name_field_note(fields, name_field, target, false).into_iter().collect();
        // List populated fields first so the names shown before "and N more" lost data.
        let mut fields: Vec<_> = fields
            .iter()
            .zip(&self.values)
            .enumerate()
            .filter(|(k, _)| Some(*k) != name_field)
            .map(|(_, (f, n))| (*n == 0, f.name.as_str()))
            .collect();
        fields.sort_by_key(|(empty, _)| *empty);
        let lost_values = fields.iter().any(|(empty, _)| !empty);
        let fields: Vec<_> = fields.into_iter().map(|(_, name)| name).collect();
        let Self { polygons, holes, multipoints, .. } = *self;
        if !fields.is_empty() {
            let names: Vec<_> = fields.iter().take(5).map(|s| format!("'{}'", dbf_notice_name(s))).collect();
            let more = if fields.len() > 5 { format!(" and {} more", fields.len() - 5) } else { String::new() };
            let what = if fields.len() == 1 { "1 field wasn't" } else { "fields weren't" };
            let text = format!("{target}: GPX holds a name for each feature, so {what} written: {}{more}", names.join(", "));
            notes.push(if lost_values {
                crate::loss::Note::loss(crate::loss::LossCode::DroppedValue, text)
            } else {
                crate::loss::Note::plain(text)
            });
        }
        if polygons > 0 {
            let what = if polygons == 1 { "1 polygon was".to_string() } else { format!("{polygons} polygons were") };
            let left = match holes {
                0 => String::new(),
                1 => ", and 1 hole left out".to_string(),
                n => format!(", and {n} holes left out"),
            };
            // Written as their outlines; what is lost are the holes, when there are any.
            let text = format!("{target}: GPX has no areas, so {what} written as tracks along their outer edges{left}");
            notes.push(if holes > 0 {
                crate::loss::Note::loss(crate::loss::LossCode::DroppedRing, text)
            } else {
                crate::loss::Note::plain(text)
            });
        }
        if multipoints > 0 {
            let what = if multipoints == 1 { "1 multipoint was".to_string() } else { format!("{multipoints} multipoints were") };
            notes.push(crate::loss::Note::plain(format!("{target}: {what} written as a waypoint for each of its points")));
        }
        notes
    }
}

/// Notice when a KML, KMZ or GPX export writes `name_field` as each feature's `<name>`, so it
/// reads back as `name` instead of its original field name.
fn xml_name_field_note(fields: &[Field], name_field: Option<usize>, target: &str, kml: bool) -> Option<crate::loss::Note> {
    let field = fields.get(name_field?)?;
    // KML only coalesces a name field into the fixed `name` column when its name matches `name`
    // ignoring case (other fields kept as `<name>` still keep their own ExtendedData column);
    // GPX holds only `<name>`, so any name field not already called `name` reads back as `name`.
    if field.name == "name" || (kml && !field.name.eq_ignore_ascii_case("name")) {
        return None;
    }
    let what = if kml { "KML (feature name)" } else { "GPX (feature name)" };
    names_note(std::slice::from_ref(field), vec!["name"], target, what)
}

/// Per feature of `ds`, whether a KML or GPX file of it writes the feature with its geometry: it has one, with a
/// place in longitude/latitude. The writer leaves out the geometry of a feature held in another
/// system whose place can't be given there.
/// One pass over the features, looking at Cancel between them.
fn written_with_geometry(ds: &Dataset) -> Result<Vec<bool>> {
    // A check of each, none kept: not a missing grid's loss.
    let to = ds.lonlat_conversion().map(crate::raster::Reprojection::unnoted).map_err(DataError::of_conversion)?;
    let to = (!to.is_identity()).then_some(to);
    ds.features
        .rows()
        .map(|f| {
            crate::progress::check()?;
            Ok(f.geometry().is_some_and(|g| to.as_ref().is_none_or(|to| Dataset::converted_to_lonlat(to, g).is_some())))
        })
        .collect()
}

/// Features a GPX file of `ds` leaves out: those without geometry, and multipoints without a
/// point, which give no waypoint.
pub fn gpx_left_out(ds: &Dataset) -> usize {
    ds.features.rows().filter(|f| gpx_leaves_out(f.geometry())).count()
}

/// Whether a GPX file leaves out a feature with geometry `g` ([`gpx_left_out`]).
pub(crate) fn gpx_leaves_out(g: Option<&Geometry>) -> bool {
    match g {
        None => true,
        Some(Geometry::MultiPoint(v)) => v.is_empty(),
        Some(_) => false,
    }
}

/// What a GPX file of `ds` can't hold, each feature named from field `name_field`.
pub fn gpx_notes(ds: &Dataset, name_field: Option<usize>, target: &str) -> Result<Vec<crate::loss::Note>> {
    let placed = written_with_geometry(ds)?;
    let mut losses = XmlLosses::new(&ds.fields);
    losses.count(ds.features.rows().zip(placed).filter_map(|(row, placed)| placed.then_some(row)))?;
    Ok(losses.gpx_notes(&ds.fields, name_field, target))
}

/// Whether [`shapefile_parts_in`] writes a feature with geometry `g` to a layer of type `gt`: one
/// of the layer's kind with something drawable (a finite point, a line part of two finite points,
/// a polygon whose outer ring has three).
pub(crate) fn shapefile_keeps(g: Option<&Geometry>, gt: GeometryType) -> bool {
    let finite = |c: &Coord| c.is_finite();
    match (g, gt) {
        (Some(Geometry::Point(c)), GeometryType::Point) => finite(c),
        (Some(Geometry::MultiPoint(cs)), GeometryType::Point) => cs.iter().any(finite),
        (Some(Geometry::Line(parts)), GeometryType::Polyline) => parts.iter().any(|p| p.iter().filter(|c| finite(c)).nth(1).is_some()),
        (Some(Geometry::Polygon(polys)), GeometryType::Polygon) => {
            polys.iter().any(|p| p.first().is_some_and(|r| r.iter().filter(|c| finite(c)).nth(2).is_some()))
        }
        _ => false,
    }
}

/// Calls `f` with each vertex of `g` that [`shapefile_parts_in`] writes, in a layer of type `gt`,
/// once a projected export has made every coordinate finite (`project` refuses one it can't):
/// none of another kind than the layer's, and of a line or a polygon only the parts it can draw,
/// a line part of two vertices, a ring of three (a polygon's holes go with its outer ring).
pub(crate) fn shapefile_vertices(g: &Geometry, gt: GeometryType, mut f: impl FnMut(Coord)) {
    shapefile_coords(g, gt, ShapefileCoords::Drawable, |c, _| f(c));
}

/// Which vertices to visit when counting Shapefile export statistics.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShapefileCoords {
    Drawable,
    All,
}

/// Visits the vertices in order, marking which the writer can draw.
pub(crate) fn shapefile_coords(g: &Geometry, gt: GeometryType, selection: ShapefileCoords, mut f: impl FnMut(Coord, bool)) {
    let all = selection == ShapefileCoords::All;
    let mut part = |coords: &[Coord], drawn: bool| {
        if all || drawn {
            coords.iter().copied().for_each(|c| f(c, drawn));
        }
    };
    match (g, gt) {
        (Geometry::Point(_) | Geometry::MultiPoint(_), GeometryType::Point) => g.for_each_coord(|c| f(c, true)),
        (Geometry::Line(parts), GeometryType::Polyline) => {
            for line in parts {
                part(line, line.len() >= 2);
            }
        }
        (Geometry::Polygon(polys), GeometryType::Polygon) => {
            for rings in polys {
                let outer = rings.first().is_some_and(|ring| ring.len() >= 3);
                for ring in rings {
                    part(ring, outer && ring.len() >= 3);
                }
            }
        }
        _ if all => g.for_each_coord(|c| f(c, false)),
        _ => {}
    }
}

/// What [`shapefile_parts_in`] leaves out of geometry `g` it writes to a layer of type `gt`, as
/// (vertices, parts), `drawable` telling the vertices it writes: the vertices that aren't, and the
/// line parts and polygon rings with too few drawable vertices (a part needs two, a ring three),
/// whether written so or left so by those vertices, a hole going with its polygon's outer ring.
/// `None` for geometry it leaves out whole, of another kind or with nothing drawable
/// ([`left_out_note`]'s). The same filters as the writer's.
fn shapefile_geometry_losses(g: Option<&Geometry>, gt: GeometryType, drawable: fn(&Coord) -> bool) -> Option<(usize, usize)> {
    let count = |r: &[Coord]| r.iter().filter(|c| drawable(c)).count();
    match (g, gt) {
        (Some(g @ (Geometry::Point(_) | Geometry::MultiPoint(_))), GeometryType::Point) => {
            let (mut all, mut kept) = (0usize, 0usize);
            g.for_each_coord(|c| {
                all += 1;
                kept += usize::from(drawable(&c));
            });
            (kept > 0).then_some((all - kept, 0))
        }
        (Some(Geometry::Line(parts)), GeometryType::Polyline) => {
            let missing = parts.iter().map(|p| p.len() - count(p)).sum();
            let short = parts.iter().filter(|p| count(p) < 2).count();
            (short < parts.len()).then_some((missing, short))
        }
        (Some(Geometry::Polygon(polys)), GeometryType::Polygon) => {
            let outer_kept = |poly: &[Vec<Coord>]| poly.first().is_some_and(|outer| count(outer) >= 3);
            if !polys.iter().any(|poly| outer_kept(poly)) {
                return None;
            }
            let missing = polys.iter().flatten().map(|r| r.len() - count(r)).sum();
            let rings = polys
                .iter()
                .map(|poly| if outer_kept(poly) { poly.iter().skip(1).filter(|r| count(r) < 3).count() } else { poly.len() })
                .sum();
            Some((missing, rings))
        }
        _ => None,
    }
}

/// What an export to a Shapefile in `crs` says it leaves out of the geometry it writes, one
/// notice per kind with a count, or none: vertices with a missing (NaN) or infinite coordinate,
/// and the line parts or polygon rings without enough vertices to draw. Features left out whole
/// are [`left_out_note`]'s. In another system than the one the layer holds its coordinates in
/// ([`Dataset::coord_crs`]), the export writes the projected copy and
/// refuses a coordinate that doesn't project to a finite one ([`project`]), so every vertex it
/// writes is drawable (an infinite latitude in Web Mercator is written at 85.05°), and only parts
/// too short to draw are left out. `target` names what was written; line
/// breaks and other control characters in it show as spaces.
pub fn shapefile_geometry_notes(ds: &Dataset, target: &str, crs: Crs) -> Vec<crate::loss::Note> {
    // Written as held when `crs` is the system the layer holds its coordinates in; otherwise a
    // converted copy, which refused every vertex that isn't a place.
    let drawable: fn(&Coord) -> bool = if crs == ds.coord_crs() { |c| c.x.is_finite() && c.y.is_finite() } else { |_| true };
    let (mut vertices, mut parts) = (0usize, 0usize);
    for f in &ds.features {
        let Some((v, p)) = shapefile_geometry_losses(f.geometry(), ds.geometry_type, drawable) else { continue };
        vertices += v;
        parts += p;
    }
    shape_loss_notes(ds.geometry_type, vertices, parts, target)
}

fn shape_loss_notes(gt: GeometryType, vertices: usize, parts: usize, target: &str) -> Vec<crate::loss::Note> {
    let target: String = target.chars().map(dbf_notice_char).collect();
    let mut notes = Vec::new();
    if vertices > 0 {
        let what = if vertices == 1 {
            "1 vertex with a missing or infinite coordinate was".to_string()
        } else {
            format!("{vertices} vertices with a missing or infinite coordinate were")
        };
        notes.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedGeometry, format!("{target}: {what} left out of the Shapefile")));
    }
    if parts > 0 {
        use crate::loss::LossCode::{DroppedGeometry, DroppedRing};
        let (one, many, why, code) = if gt == GeometryType::Polyline {
            ("line part", "line parts", "with fewer than 2 drawable vertices", DroppedGeometry)
        } else {
            (
                "polygon ring",
                "polygon rings",
                "with fewer than 3 drawable vertices or in a polygon whose outer ring was left out",
                DroppedRing,
            )
        };
        let what = if parts == 1 { format!("1 {one} was") } else { format!("{parts} {many} were") };
        notes.push(crate::loss::Note::loss(code, format!("{target}: {what} left out of the Shapefile, {why}")));
    }
    notes
}

/// A dataset as the files of a Shapefile: (extension, bytes) for `.shp`, `.shx`, `.dbf`, `.prj`
/// (WGS 84) and `.cpg` (UTF-8). Shapefiles hold one kind of shape and features with geometry:
/// features without it (or with nothing drawable) are left out, and the count of them returned.
/// Field names are cut to dBase's 10 bytes and text to 254.
pub fn shapefile_parts(ds: &Dataset) -> Result<(Vec<(&'static str, Vec<u8>)>, usize)> {
    shapefile_parts_in(ds, Crs::LonLat)
}

/// As [`shapefile_parts`], for a dataset whose geometry is in `crs`'s coordinates: the `.prj`
/// says `crs`, and is left out for a system WKT can't describe.
pub fn shapefile_parts_in(ds: &Dataset, crs: Crs) -> Result<(Vec<(&'static str, Vec<u8>)>, usize)> {
    shapefile_parts_styled(ds, crs, None).map(|(parts, left_out, _)| (parts, left_out))
}

/// What a Shapefile written over the one a layer was read from keeps of that file's `.dbf`
/// (#1385): its code page (the encoding its text is written in, and the language driver byte
/// its header names), and each column's width, decimals and type (`F` stays `F`) where the
/// layer's field of that name still fits it.
pub(crate) struct DbfStyle {
    pub encoding: crate::dbf::DbfEncoding,
    pub ldid: u8,
    pub columns: Vec<crate::dbf::Column>,
}

/// The `.dbf` column a field is written to: its type letter, width and decimals.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Spec {
    ty: u8,
    len: u8,
    decimals: u8,
}

/// The column field `k` of `ds` is written to as a new file has it: numbers in 18 digits
/// (integers) or 24 characters with as many decimals as fit, text as wide as its longest value.
fn new_column(ds: &Dataset, k: usize, decimals: usize) -> Spec {
    let Some(f) = ds.fields.get(k) else { return Spec { ty: b'C', len: 1, decimals: 0 } };
    let longest = if matches!(f.ty, FieldType::Text | FieldType::DateTime) {
        ds.features.rows().filter_map(|r| r.get(k)).map(|v| v.shown_text().len()).max().unwrap_or(0)
    } else {
        0
    };
    column_spec(f.ty, longest, decimals)
}

fn column_spec(ty: FieldType, longest: usize, decimals: usize) -> Spec {
    match ty {
        // 18 digits: GDAL reads a wider field as a real number.
        FieldType::Integer => Spec { ty: b'N', len: 18, decimals: 0 },
        FieldType::Double => Spec { ty: b'N', len: 24, decimals: u8::try_from(decimals).unwrap_or(15) },
        FieldType::Boolean => Spec { ty: b'L', len: 1, decimals: 0 },
        FieldType::Date => Spec { ty: b'D', len: 8, decimals: 0 },
        // A `.dbf` has no date-time field that other programs read, so they're ISO text.
        FieldType::Text | FieldType::DateTime => Spec { ty: b'C', len: u8::try_from(longest.clamp(1, 254)).unwrap_or(254), decimals: 0 },
    }
}

impl std::fmt::Display for Spec {
    /// As a `.dbf` column is described: its type letter, width and, for a number, decimals
    /// (`N(10,2)`, `C(24)`).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ty = char::from(self.ty);
        if matches!(self.ty, b'N' | b'F') { write!(f, "{ty}({},{})", self.len, self.decimals) } else { write!(f, "{ty}({})", self.len) }
    }
}

/// The column field `k` (written as `name`) is written to over a file whose `.dbf` `style`
/// describes: the file's column of that name where the field's kind and every value still fit
/// it, so the file keeps its widths and decimals; otherwise `new` ([`new_column`]'s), at least
/// as wide as the file's, and, when a column of that name changes kind or can't
/// hold the values, what changed (`'ACRES' N(10,2) to N(24,9)`).
fn kept_column(ds: &Dataset, k: usize, name: &str, style: &DbfStyle, new: Spec) -> (Spec, Option<String>) {
    let (Some(field), Some(was)) = (ds.fields.get(k), style.columns.iter().find(|c| c.name == name.as_bytes())) else {
        return (new, None);
    };
    let values = || ds.features.rows().filter_map(|r| r.get(k)).filter(|v| !v.is_null());
    let ty = was.ty.to_ascii_uppercase();
    let kept = Spec { ty, len: was.len, decimals: was.decimals };
    let encoding = style.encoding.decoder();
    // Bytes of a value's text in the file's code page, borrowing Text directly without copying.
    let encoded_len = |v: ValueRef<'_>| {
        use shapefile::dbase::encoding::Encoding;
        let text = v.shown_text();
        encoding.encode(&text).map_or(text.len(), |b| b.len())
    };
    let mut longest_text = None;
    let fits = match (field.ty, ty) {
        (FieldType::Integer, b'N' | b'F') if was.decimals > 0 => false,
        (FieldType::Integer | FieldType::Double, b'N' | b'F') => values().all(|v| {
            let d = usize::from(was.decimals);
            dbf_number(v, field.ty, d, usize::from(was.len)).is_some_and(|x| {
                let text = format!("{x:.d$}");
                text.len() <= usize::from(was.len) && text.parse::<f64>().ok() == v.as_f64()
            }) || ty == b'F' && dbf_float_exponent(v, field.ty, d, usize::from(was.len)).is_some()
        }),
        // A width these kinds don't have isn't kept: the header gives their own.
        (FieldType::Boolean, b'L') | (FieldType::Date, b'D') => return (new, None),
        (FieldType::Text | FieldType::DateTime, b'C') => {
            // Single pass computes the maximum encoded length so a widening column does not scan
            // and re-encode every cell a second time.
            let longest = values().map(encoded_len).max().unwrap_or(0);
            longest_text = Some(longest);
            longest <= usize::from(was.len)
        }
        // Another kind of field now: say how its physical column changes too.
        _ => return (new, Some(format!("'{}' {kept} to {new}", dbf_notice_name(&field.name)))),
    };
    if fits {
        return (kept, None);
    }
    let spec = if new.ty == b'C' {
        // Text wider than the file's column: as wide as its longest value, in the file's code
        // page, up to the 254 bytes written (a longer value is cut, which publishing refuses).
        let longest = longest_text.unwrap_or_else(|| values().map(encoded_len).max().unwrap_or(0)).min(254);
        Spec { len: u8::try_from(longest).unwrap_or(254), ..new }
    } else {
        // A number with more digits or decimals: never narrower than the file's column.
        Spec { len: new.len.max(was.len), ..new }
    };
    (spec, Some(format!("'{}' {kept} to {spec}", dbf_notice_name(&field.name))))
}

/// As [`shapefile_parts_in`], the `.dbf` written as `style` says when it's given (in the file's
/// code page, its columns kept where the values fit): also returns, for each field whose column
/// couldn't hold its values, how its column changed.
pub(crate) fn shapefile_parts_styled(
    ds: &Dataset,
    crs: Crs,
    style: Option<&DbfStyle>,
) -> Result<(Vec<(&'static str, Vec<u8>)>, usize, Vec<String>)> {
    shapefile_parts_within(ds, crs, style, &Limit::none(), None)
}

/// [`shapefile_parts_styled`], the `.shp`, `.shx` and `.dbf` together within `limit`, optionally
/// counting dBase value losses in the same pass as the rows are written.
fn shapefile_parts_within(
    ds: &Dataset,
    crs: Crs,
    style: Option<&DbfStyle>,
    limit: &Limit,
    mut losses: Option<&mut shapefile_encode::RowLosses>,
) -> Result<(Vec<(&'static str, Vec<u8>)>, usize, Vec<String>)> {
    use shapefile_encode as encode;
    use std::io::Write as _;

    let names = dbf_names(&ds.fields);
    let decimals = shapefile_decimals(ds, crate::progress::check)?;
    let mut widened = Vec::new();
    let specs: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(k, n)| {
            let new = new_column(ds, k, decimals.get(k).copied().unwrap_or(0));
            if let Some(style) = style {
                let (spec, changed) = kept_column(ds, k, n, style, new);
                widened.extend(changed);
                spec
            } else {
                new
            }
        })
        .collect();
    let layout = encode::DbfLayout::new(&ds.fields, &specs);
    let encoding = style.map(|s| s.encoding.decoder());
    // The room the `.shp` and `.shx` hold of the limit, asked while the writer has them.
    let (shp_room, shx_room) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let (mut shp, mut shx, mut dbf) = (limit.watched_buffer(&shp_room), limit.watched_buffer(&shx_room), limit.buffer());
    // Their headers are filled in once the records are written.
    shp.write_all(&[0; SHAPEFILE_HEADER])?;
    shx.write_all(&[0; SHAPEFILE_HEADER])?;
    dbf.write_all(&encode::dbf_header(&names, &specs, style)?)?;
    let multi_points = ds.features.rows().any(|f| matches!(f.geometry(), Some(Geometry::MultiPoint(_))));
    let (mut left_out, mut written, mut bounds) = (0, 0, encode::ShpBox::EMPTY);
    // What the `.shp` and `.shx` come to with each shape: their headers, then the records.
    let (mut shp_bytes, mut shx_bytes) = (SHAPEFILE_HEADER, SHAPEFILE_HEADER);
    let (mut shape, mut record) = (Vec::new(), Vec::new());
    for f in &ds.features {
        crate::progress::step(1)?;
        // A shape is copied to be written: one whose record can't fit beside what the three
        // files hold is refused first.
        if limit.bounded()
            && let Some(g) = f.geometry()
            && let Some(bytes) = shapefile_record_bytes(g, ds.geometry_type, multi_points)
        {
            // Only what passes the room the `.shp` and `.shx` already hold is more to hold.
            let more = |bytes: usize, room: &AtomicUsize| bytes.saturating_sub(room.load(std::sync::atomic::Ordering::Relaxed));
            let (shp_after, shx_after) = (shp_bytes.saturating_add(bytes), shx_bytes.saturating_add(SHX_RECORD));
            limit.fits_more(more(shp_after, &shp_room).saturating_add(more(shx_after, &shx_room)))?;
        }
        shape.clear();
        let Some(encoded) = encode::encode_shape(&mut shape, f.geometry(), ds.geometry_type, multi_points)? else {
            left_out += 1;
            continue;
        };
        written += 1;
        encode::number_record(&mut shape, 0, written)?;
        shx.write_all(&encode::words(shp_bytes as u64)?.to_be_bytes())?;
        shx.write_all(&encoded.words.to_be_bytes())?;
        shp.write_all(&shape)?;
        shp_bytes = shp_bytes.saturating_add(shape.len());
        shx_bytes = shx_bytes.saturating_add(SHX_RECORD);
        bounds.add_box(encoded.bounds);
        record.clear();
        encode::encode_dbf_record(&mut record, f, &layout, encoding.as_ref(), losses.as_deref_mut())?;
        dbf.write_all(&record)?;
    }
    check_shapes_written(written, ds.geometry_type)?;
    dbf.write_all(&[encode::DBF_EOF])?;
    let (mut shp, mut shx, mut dbf) = (shp.into_inner(), shx.into_inner(), dbf.into_inner());
    let shape_type = encode::shape_type_code(ds.geometry_type, multi_points);
    for (file, bytes) in [(&mut shp, shp_bytes), (&mut shx, shx_bytes)] {
        if let Some(header) = file.get_mut(..SHAPEFILE_HEADER) {
            header.copy_from_slice(&encode::shp_header(shape_type, bytes as u64, bounds)?);
        }
    }
    if let Some(count) = dbf.get_mut(encode::DBF_COUNT_AT..encode::DBF_COUNT_AT + 4) {
        count.copy_from_slice(&encode::dbf_count(written)?);
    }
    let prj = shapefile_prj(crs);
    let mut parts = vec![("shp", shp), ("shx", shx), ("dbf", dbf)];
    parts.extend(prj.map(|p| ("prj", p.into_bytes())));
    parts.push(("cpg", b"UTF-8".to_vec()));
    Ok((parts, left_out, widened))
}

fn shapefile_error(e: impl std::fmt::Display) -> DataError {
    DataError::Format(format!("Shapefile: {e}"))
}

fn check_shapes_written(written: usize, gt: GeometryType) -> Result<()> {
    if written == 0 {
        let what = if gt == GeometryType::None { "a table without geometry" } else { "a layer with no features to draw" };
        return Err(DataError::Unsupported(format!("{what} as a Shapefile")));
    }
    Ok(())
}

fn shapefile_table(names: &[String], specs: &[Spec], style: Option<&DbfStyle>) -> Result<shapefile::dbase::TableWriterBuilder> {
    use shapefile::dbase::{FieldName, TableWriterBuilder};
    let dbf_name = |n: &str| FieldName::try_from(n).map_err(|e| DataError::Format(format!("Shapefile: field {n}: {e}")));
    let mut table = match style {
        Some(style) => TableWriterBuilder::with_encoding(style.encoding.decoder()),
        None => TableWriterBuilder::new(),
    };
    // Both header and record widths occupy unsigned 16-bit header fields.
    if 33 + (32 * specs.len()) > usize::from(u16::MAX)
        || 1 + specs.iter().map(|spec| usize::from(spec.len)).sum::<usize>() > usize::from(u16::MAX)
    {
        return Err(DataError::Format("Shapefile: dBase fields take too much space; export fewer fields".into()));
    }
    for (n, spec) in names.iter().zip(specs) {
        table = match spec.ty {
            // A float column is written as a numeric one (both hold the number as text) and
            // marked `F` again below: `dbase` writes an `F` column's number as an `f32`.
            b'N' | b'F' => table.add_numeric_field(dbf_name(n)?, spec.len, spec.decimals),
            b'L' => table.add_logical_field(dbf_name(n)?),
            b'D' => table.add_date_field(dbf_name(n)?),
            _ => table.add_character_field(dbf_name(n)?, spec.len),
        };
    }
    Ok(table)
}

/// The bytes of a `.shp` file's header, and of a `.shx` file's.
const SHAPEFILE_HEADER: usize = 100;

/// The bytes of a record's entry in a `.shx`.
const SHX_RECORD: usize = 8;

/// The bytes `g`'s record adds to a `.shp` in a layer of type `gt` (its `.shx` entry is
/// [`SHX_RECORD`] more), counted from the vertices [`shapefile_parts_within`] keeps, without
/// copying them; `None` for one it leaves out. `multi_points` says the layer's points are written
/// as multipoints.
fn shapefile_record_bytes(g: &Geometry, gt: GeometryType, multi_points: bool) -> Option<usize> {
    if !shapefile_keeps(Some(g), gt) {
        return None;
    }
    let finite = |c: &&Coord| c.x.is_finite() && c.y.is_finite();
    // A box, the part and point counts, where each part starts, and the points.
    let parts = |parts: usize, points: usize| 32 + 8 + 4 * parts + 16 * points;
    let content = match g {
        Geometry::Point(_) if !multi_points => 16,
        Geometry::Point(_) | Geometry::MultiPoint(_) => {
            let mut points = 0usize;
            g.for_each_coord(|c| points += usize::from(finite(&&c)));
            // A box, the count and the points.
            32 + 4 + 16 * points
        }
        Geometry::Line(lines) => {
            let (n, points) =
                lines.iter().map(|p| p.iter().filter(finite).count()).filter(|n| *n >= 2).fold((0, 0), |(p, v), n| (p + 1, v + n));
            parts(n, points)
        }
        Geometry::Polygon(polys) => {
            let (mut rings, mut points) = (0, 0);
            for poly in polys.iter().filter(|p| p.first().is_some_and(|r| r.iter().filter(finite).count() >= 3)) {
                for ring in poly {
                    let n = ring.iter().filter(finite).count();
                    if n >= 3 {
                        rings += 1;
                        // A ring left open is closed with its first point.
                        points += n + usize::from(ring.iter().find(finite) != ring.iter().rev().find(finite));
                    }
                }
            }
            parts(rings, points)
        }
    };
    // The record's header and shape type, then its content.
    Some(8 + 4 + content)
}

fn is_outer<P>(r: &shapefile::PolygonRing<P>) -> bool {
    matches!(r, shapefile::PolygonRing::Outer(_))
}

/// Groups a flat list of rings (outer flag) into polygons: each hole joins the preceding outer ring.
pub(crate) fn group_rings(rings: Vec<(Vec<Coord>, bool)>) -> Geometry {
    let mut polys: Vec<Vec<Vec<Coord>>> = Vec::new();
    for (ring, outer) in rings {
        match polys.last_mut() {
            Some(p) if !outer => p.push(ring),
            _ => polys.push(vec![ring]),
        }
    }
    Geometry::Polygon(polys)
}

#[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A GeoJSON file's fields come in the order its features first give them, not sorted as a
    /// parsed object holds its members (#4196): a key's escapes are read, a feature left out for
    /// its geometry still names fields, and a single Feature keeps its order too.
    #[test]
    fn geojson_fields_come_in_the_files_order() {
        let names = |ds: &Dataset| ds.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>();
        let text = r#"{"type":"FeatureCollection","features":[
            {"type":"Feature","properties":{"name":"a","zeta":1,"Beta":2,"alpha":3},"geometry":{"type":"Point","coordinates":[1,2]}},
            {"type":"Feature","properties":{"omega":1,"name":"b"},"geometry":{"type":"Point","coordinates":["x",4]}},
            {"type":"Feature","properties":{"Beta":5,"zed":1,"mu":null},"geometry":{"type":"Point","coordinates":[3,4]}}]}"#;
        let (ds, _) = read_geojson(text, "t").unwrap();
        assert_eq!(names(&ds), ["name", "zeta", "Beta", "alpha", "omega", "zed", "mu"]);
        assert_eq!(ds.features.len(), 2);
        assert_eq!(ds.value(0, 0), &Value::Text("a".into()));
        assert_eq!(ds.value(0, 3), &Value::Int(3));
        assert_eq!(ds.value(1, 2), &Value::Int(5));
        assert_eq!(ds.value(1, 5), &Value::Int(1));
        let feature = r#"{"type":"Feature","properties":{"zeta":1,"alpha":2},"geometry":{"type":"Point","coordinates":[1,2]}}"#;
        assert_eq!(names(&read_geojson(feature, "f").unwrap().0), ["zeta", "alpha"]);
    }

    /// A feature's `properties` keys come in its text's order, as [`property_keys`] reads them for
    /// the GeoJSON readers (#4196).
    #[test]
    fn property_keys_are_in_the_texts_order() {
        let keys = |raw: &str| property_keys(raw).into_iter().map(|k| k.into_owned()).collect::<Vec<_>>();
        // Escaped keys read, a key given twice listed twice, and a nested object's keys not.
        assert_eq!(keys(r#"{"properties":{"zeta":1,"\u0041lpha":{"z":1,"a":2},"zeta":3},"type":"Feature"}"#), ["zeta", "Alpha", "zeta"]);
        // Of two `properties` members, the last, which a parse keeps.
        assert_eq!(keys(r#"{"properties":{"b":1},"geometry":null,"properties":{"z":1,"a":2}}"#), ["z", "a"]);
        assert_eq!(keys(r#"{"properties":{"b":1},"properties":null}"#), Vec::<String>::new());
        for raw in [r#"{"properties":[{"a":1}]}"#, r#"{"properties":"x"}"#, r#"{"properties":1.5}"#, r#"{"properties":true}"#, "[1]", "{"] {
            assert_eq!(keys(raw), Vec::<String>::new(), "{raw}");
        }
    }

    /// A layer is written to GeoJSON with its properties in its fields' order, so it reads back
    /// in that order (#4196), including fields whose names are repeated.
    #[test]
    fn geojson_properties_are_written_in_the_layers_order() {
        let fields = ["name", "zeta", "Beta", "alpha", "zeta"].map(|n| Field::new(n, FieldType::Integer)).to_vec();
        let mut ds = Dataset::new("t", GeometryType::Point, fields);
        ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), (1..=5).map(Value::Int).collect());
        let text = to_geojson_text(&ds).unwrap();
        assert!(text.contains(r#""properties":{"name":1,"zeta":2,"Beta":3,"alpha":4,"zeta_1":5}"#), "{text}");
        let back = read_geojson(&text, "t").unwrap().0;
        assert_eq!(back.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["name", "zeta", "Beta", "alpha", "zeta_1"]);
        let fields = ["name", "zeta", "Beta", "alpha"].map(|n| Field::new(n, FieldType::Integer)).to_vec();
        let mut ds = Dataset::new("t", GeometryType::Point, fields);
        ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), (1..=4).map(Value::Int).collect());
        let back = read_geojson(&to_geojson_text(&ds).unwrap(), "t").unwrap().0;
        assert_eq!(back.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["name", "zeta", "Beta", "alpha"]);
    }

    #[test]
    fn geojson_renames_only_repeated_names_and_reserves_existing_suffixes() {
        let fields = ["v", "v", "V", "v_1", "v", "v_3"].map(|n| Field::new(n, FieldType::Integer)).to_vec();
        let mut ds = Dataset::new("t", GeometryType::Point, fields);
        ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), (1..=6).map(Value::Int).collect());
        let expected = json!({"v":1, "v_2":2, "V":3, "v_1":4, "v_4":5, "v_3":6});
        assert_eq!(to_geojson(&ds)["features"][0]["properties"], expected);
        let text = to_geojson_text(&ds).unwrap();
        assert!(text.contains(r#""properties":{"v":1,"v_2":2,"V":3,"v_1":4,"v_4":5,"v_3":6}"#), "{text}");
        let notes = export_losses_notes(&ds, "geojson", None, "out.geojson").unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].loss, Some(crate::loss::LossCode::ChangedFieldName));
        assert!(notes[0].text.starts_with("out.geojson: 2 field names were changed"));
        assert!(notes[0].text.ends_with("'v' → 'v_2', 'v' → 'v_4'"));
    }

    /// A lock file another process removes between finding it there and opening it is created
    /// again, not an error; without `create`, a missing one stays an error, and one there opens.
    #[test]
    fn a_lock_file_removed_meanwhile_is_created_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.lock");
        std::fs::write(&path, b"").unwrap();
        let mut removed = 0;
        let file = open_lock_file_with(&path, true, 0o600, &mut || {
            if removed == 0 {
                std::fs::remove_file(&path).unwrap();
            }
            removed += 1;
        });
        assert!(file.is_ok_and(|f| f.metadata().is_ok_and(|m| m.is_file())), "created again");
        assert!(path.is_file());
        assert_eq!(removed, 1, "found there once, then made here");
        // Not to create: a missing one is an error, one there opens.
        std::fs::remove_file(&path).unwrap();
        assert!(open_lock_file(&path, false, 0o600).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound));
        std::fs::write(&path, b"").unwrap();
        assert!(open_lock_file(&path, false, 0o600).is_ok());
        assert!(open_lock_file(&path, true, 0o600).is_ok());
    }

    /// A mode the destination is given while a file is written to replace it is kept.
    #[cfg(unix)]
    #[test]
    fn a_mode_changed_during_a_write_is_kept() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.csv");
        std::fs::write(&path, b"old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_atomic_with(&path, |out| {
            let staged = std::fs::read_dir(dir.path())?.flatten().find(|e| e.file_name() != "out.csv").map(|e| e.path());
            let staged = staged.ok_or_else(|| std::io::Error::other("no staged file"))?;
            assert_eq!(std::fs::metadata(staged)?.permissions().mode() & 0o777, 0o600, "owner-only while written");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            out.write_all(b"new")
        })
        .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_private_opens_new_files_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fresh.tif");
        write_atomic_private_with(&path, |out| {
            let staged = std::fs::read_dir(dir.path())?.flatten().next().map(|e| e.path());
            let staged = staged.ok_or_else(|| std::io::Error::other("no staged file"))?;
            assert_eq!(std::fs::metadata(staged)?.permissions().mode() & 0o777, 0o600, "owner-only at creation");
            out.write_all(b"secret")
        })
        .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"secret");
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_private_while_written_opens_owner_only_and_restores_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("plain.txt");
        write_atomic(&plain, b"x").unwrap();
        let expected_new = std::fs::metadata(&plain).unwrap().permissions().mode() & 0o777;
        let path = dir.path().join("fresh.zip");
        write_atomic_private_while_written_with(&path, |out| {
            let others: Vec<_> = std::fs::read_dir(dir.path())?.flatten().map(|e| e.path()).filter(|p| p != &plain).collect();
            assert_eq!(others.len(), 1, "only the staged file should exist beside plain.txt");
            assert_eq!(out.get_ref().metadata()?.permissions().mode() & 0o777, 0o600, "owner-only before any write");
            out.write_all(b"archive")
        })
        .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"archive");
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, expected_new);
    }

    #[cfg(unix)]
    #[test]
    fn commit_with_file_restores_mode_through_handle_not_pathname() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let secret = dir.path().join("secret.txt");
        std::fs::write(&secret, b"private").unwrap();
        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600)).unwrap();
        let dest = dir.path().join("fresh.zip");
        let (mut staged, mut out) = open_staged_mode(dest, 8 << 10, StagePrivacy::WhileWritten).unwrap();
        assert_eq!(out.get_ref().metadata().unwrap().permissions().mode() & 0o777, 0o600);
        // Pin a wider restore mode so the test exercises chmod even under a restrictive umask.
        staged.new_mode = Some(std::fs::Permissions::from_mode(0o644));
        out.write_all(b"archive").unwrap();
        let file = sync_staged_file(out).unwrap();
        // Replace the staged pathname with a symlink to a private file before commit.
        let tmp = staged.tmp.clone().unwrap();
        std::fs::remove_file(&tmp).unwrap();
        std::os::unix::fs::symlink(&secret, &tmp).unwrap();
        staged.commit_with_file(file).unwrap();
        assert_eq!(std::fs::metadata(&secret).unwrap().permissions().mode() & 0o777, 0o600);
    }

    /// A text file written to a path is made as it goes, byte for byte the file the buffered
    /// writer gives a download, with the same features left out.
    #[test]
    fn a_text_file_written_to_a_path_is_the_buffered_file() {
        let dir = tempfile::tempdir().unwrap();
        let fields = vec![Field::new("name", FieldType::Text), Field::new("n", FieldType::Double)];
        let mut ds = Dataset::new("places", GeometryType::Point, fields);
        ds.push(Some(Geometry::Point(Coord::new(-93.27, 44.98))), vec![Value::Text("a, \"quoted\" one".into()), Value::Float(1.5)]);
        ds.push(None, vec![Value::Text("no place".into()), Value::Null]);
        ds.push(Some(Geometry::Point(Coord::new(2.35, 48.86))), vec![Value::Text("ü".into()), Value::Float(-0.0)]);
        for ext in ["csv", "geojson", "kml", "gpx"] {
            let path = dir.path().join(format!("places.{ext}"));
            let left_out = write_path(&ds, &path).unwrap();
            let (bytes, buffered_left_out) = projected_bytes(&ds, ext, Crs::LonLat).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), bytes, "{ext}");
            assert_eq!(left_out, buffered_left_out, "{ext}");
        }
    }

    /// CSV and WKT CSV share header protection, including collisions with an existing guarded name.
    #[test]
    fn loss_coverage_csv_guard_classification() {
        for ext in ["csv", "wkt"] {
            let mut ds = Dataset::new("a", GeometryType::None, vec![Field::new("plain", FieldType::Text)]);
            ds.push(None, vec![Value::Text("safe".into())]);
            assert!(export_losses_notes(&ds, ext, None, "a").unwrap().is_empty());
            ds.fields[0].name = "=x".into();
            ds.features.set_value(0, 0, Value::Text("=SUM(A1)".into()));
            ds.fields.push(Field::new("'=x", FieldType::Text));
            ds.features.edit_rows(|rows| {
                rows[0].attrs.push(Value::Text("safe".into()));
            });
            let notes = export_losses_notes(&ds, ext, None, "a").unwrap();
            assert_eq!(notes.len(), 2);
            assert_eq!(notes[0].loss, Some(crate::loss::LossCode::ChangedFieldName));
            assert!(notes[0].text.contains("prefixed 1 field name"));
            assert!(notes[0].text.contains("same header as another field"));
            assert_eq!(notes[1].loss, Some(crate::loss::LossCode::ChangedCsvGuard));
            assert!(notes[1].text.contains("prefixed 1 text value"));
            let written = if ext == "csv" { to_csv(&ds).unwrap() } else { crate::interop::to_wkt_csv(&ds).unwrap() };
            assert!(written.contains("'=x"), "{written}");
            assert!(written.contains("'=SUM(A1)"), "{written}");
        }
    }

    /// A Shapefile's `.dbf` header holds the day it was written, which `dbase` takes from `time`'s
    /// clock: std's unless `time`'s `wasm-bindgen` feature is on, and std's clock panics on
    /// wasm32-unknown-unknown, so every Shapefile export stopped the web app with no message
    /// (opengeos/GeoLibre#3648). The browser build can't run here, so this checks both halves on
    /// the host: that writing a `.dbf` stamps today's date (it reads the clock), and that this
    /// crate turns the feature on for wasm32.
    #[test]
    fn a_shapefile_dbf_is_stamped_with_the_day_it_was_written() {
        let today = || {
            let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
            let (y, m, d) = crate::date::civil_from_days(i64::try_from(secs / 86_400).unwrap());
            (y - 1900, m, d)
        };
        let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Int(1)]);
        let before = today();
        let (parts, _) = shapefile_parts_in(&ds, Crs::LonLat).unwrap();
        let after = today();
        let dbf = &parts.iter().find(|(e, _)| *e == "dbf").unwrap().1;
        // Bytes 1 to 3: the year since 1900, the month and the day it was written (UTC), either
        // side of a midnight passed during the write.
        let stamped = (i64::from(dbf[1]), i64::from(dbf[2]), i64::from(dbf[3]));
        assert!(stamped == before || stamped == after, "{stamped:?}, written between {before:?} and {after:?}");

        // A plain text match, so the test needs no TOML parser: it is loud, not silent, if the
        // section is ever written another way (a `[target.….dependencies.time]` table).
        let manifest = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).replace("\r\n", "\n");
        let wasm = manifest
            .split("\n[")
            .find(|section| section.starts_with("target.'cfg(target_arch = \"wasm32\")'.dependencies]"))
            .expect("crates/data/Cargo.toml has a [target.'cfg(target_arch = \"wasm32\")'.dependencies] section");
        assert!(
            wasm.lines().any(|l| l.starts_with("time ") && l.contains("\"wasm-bindgen\"")),
            "time's wasm-bindgen feature is on for wasm32, or a Shapefile export panics in the browser:\n{wasm}"
        );
    }

    /// The bytes counted for each shape before it is built are the bytes its record takes: with
    /// the two headers they come to the `.shp` and `.shx` written, whatever is filtered out,
    /// closed or left out, so no shape that fits is refused.
    #[test]
    fn shapefile_record_bytes_are_what_is_written() {
        let c = Coord::new;
        let nan = c(f64::NAN, 1.0);
        let closed = vec![c(0.0, 0.0), c(4.0, 0.0), c(4.0, 4.0), c(0.0, 0.0)];
        let open = vec![c(0.0, 0.0), nan, c(0.0, 4.0), c(4.0, 4.0), nan];
        let short = vec![c(1.0, 1.0), c(2.0, 2.0), nan];
        let layers = [
            (GeometryType::Point, vec![Geometry::Point(c(1.0, 2.0)), Geometry::Point(nan), Geometry::Line(vec![closed.clone()])]),
            (GeometryType::Point, vec![Geometry::Point(c(1.0, 2.0)), Geometry::MultiPoint(open.clone()), Geometry::MultiPoint(vec![nan])]),
            (
                GeometryType::Polyline,
                vec![
                    Geometry::Line(vec![short.clone(), vec![c(1.0, 1.0), nan], open.clone()]),
                    Geometry::Line(vec![vec![c(1.0, 1.0)]]),
                    Geometry::Line(vec![closed.clone()]),
                ],
            ),
            (
                GeometryType::Polygon,
                vec![
                    Geometry::Polygon(vec![vec![closed.clone(), open.clone(), short.clone()]]),
                    Geometry::Polygon(vec![vec![short.clone(), closed.clone()], vec![open.clone()], vec![]]),
                    Geometry::Polygon(vec![vec![vec![nan, nan, c(1.0, 1.0)]]]),
                ],
            ),
        ];
        for (kind, shapes) in layers {
            let mut ds = Dataset::new("t", kind, vec![]);
            let multi_points = shapes.iter().any(|g| matches!(g, Geometry::MultiPoint(_)));
            let counted: Vec<usize> = shapes.iter().filter_map(|g| shapefile_record_bytes(g, kind, multi_points)).collect();
            for g in shapes {
                ds.push(Some(g), vec![]);
            }
            let (parts, _) = shapefile_parts_in(&ds, Crs::LonLat).unwrap();
            let written = |ext: &str| parts.iter().find(|(e, _)| *e == ext).unwrap().1.len();
            assert_eq!(SHAPEFILE_HEADER + counted.iter().sum::<usize>(), written("shp"), "{kind:?}");
            assert_eq!(SHAPEFILE_HEADER + SHX_RECORD * counted.len(), written("shx"), "{kind:?}");
        }
    }

    /// A shape is counted with what the three files already hold: it is written where they fit
    /// together, with a `.dbf` holding most of the room, and where it fits in room the `.shp`
    /// and `.shx` hold already, though nothing is left of the limit.
    #[test]
    fn a_shape_that_fits_beside_what_the_three_files_hold_is_written() {
        let line = |points: u32| Geometry::Line(vec![(0..points).map(|i| Coord::new(f64::from(i), 1.0)).collect()]);
        let layer = |shapes: Vec<Geometry>, rows: usize, width: usize| {
            let mut ds = Dataset::new("t", GeometryType::Polyline, vec![Field::new("n", FieldType::Text)]);
            for _ in 0..rows {
                ds.push(Some(line(2)), vec![Value::Text("x".repeat(width))]);
            }
            for g in shapes {
                ds.push(Some(g), vec![Value::Text("x".to_string())]);
            }
            ds
        };
        let short = |n| std::iter::repeat_n(line(2), n);
        // The limit counts what each file's buffer has allocated, which doubles as it grows, so
        // a layer needs more than its files' lengths. Both are refused if the room the `.shp` and
        // `.shx` hold is counted again.
        for (ds, max) in [
            // Files of 87 KB that need 119 KB of room, the `.dbf` holding over half of the limit.
            (layer(vec![line(1_000)], 200, 254), 130_000),
            // The long line's growth of the `.shp` takes all that is left, and the short lines
            // after it fit in it. Those before it give the `.shx` and `.dbf` their room first.
            (layer(short(12).chain([line(900)]).chain(short(18)).collect(), 0, 1), 18_000),
        ] {
            let unlimited = shapefile_parts_in(&ds, Crs::LonLat).unwrap().0;
            let (parts, ..) = shapefile_parts_within(&ds, Crs::LonLat, None, &Limit::new(max), None).unwrap();
            assert_eq!(parts, unlimited, "{max}");
        }
    }

    #[test]
    fn csv_buffer_completion_preserves_io_and_cancellation() {
        struct Refused {
            on_write: bool,
            cancelled: bool,
        }
        impl Refused {
            fn error(&self) -> std::io::Error {
                if self.cancelled {
                    std::io::Error::other(DataError::Cancelled)
                } else {
                    std::io::Error::new(std::io::ErrorKind::StorageFull, "CSV storage refusal")
                }
            }
        }
        impl std::io::Write for Refused {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if self.on_write { Err(self.error()) } else { Ok(bytes.len()) }
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Err(self.error())
            }
        }
        let single = vec![Field::new("note", FieldType::Text)];
        let cases = [
            ("finish", "kept text".to_string(), single.clone()),
            ("write_past", format!("={}", "x".repeat(crate::capped::PIECE + 1)), single.clone()),
            ("row spill", "x".repeat(20_000), single),
            (
                "header spill",
                "kept text".to_string(),
                (0..200).map(|i| Field::new(format!("survey_observation_measurement_at_collection_site_{i}"), FieldType::Text)).collect(),
            ),
        ];
        for (site, text, fields) in cases {
            let mut ds = Dataset::new("t", GeometryType::None, fields.clone());
            ds.push(None, vec![Value::Text(text.clone()); fields.len()]);
            for on_write in [false, true] {
                for cancelled in [false, true] {
                    let out = Refused { on_write, cancelled };
                    // write_past drains the header before a guarded long cell. Ordinary long
                    // cells and wide headers spill inside csv::Writer's record/field calls.
                    let error = CsvWriter::new(out, &fields, GeometryType::None, Crs::LonLat)
                        .and_then(|mut writer| writer.write(&ds.features).and_then(|()| writer.finish().map(drop)))
                        .unwrap_err();
                    if cancelled {
                        assert!(matches!(error, DataError::Cancelled), "{site}, write={on_write}: {error:?}");
                    } else {
                        assert_eq!(error.code(), Some(crate::error::ErrorCode::StorageFull), "{site}, write={on_write}: {error:?}");
                        let DataError::Io(error) = error else { panic!("concrete I/O error lost") };
                        assert_eq!(error.kind(), std::io::ErrorKind::StorageFull);
                        assert_eq!(error.to_string(), "CSV storage refusal");
                    }
                }
            }
            let written = to_csv(&ds).unwrap();
            let (read, _) = read_csv(&written, "read").unwrap();
            assert_eq!(read.features.len(), 1);
            assert_eq!(read.fields.len(), fields.len());
            assert_eq!(read.features.value(0, 0), &Value::Text(text));
        }
        let mut csv = csv::Writer::from_writer(Vec::new());
        csv.write_record(["a", "b"]).unwrap();
        let error = csv.write_record(["one"]).unwrap_err();
        let DataError::Format(message) = csv_write_error(error) else { panic!("CSV format failure changed kind") };
        assert_eq!(message, "CSV error: found record with 1 fields, but the previous record has 2 fields");
    }

    /// A CSV row holding a long cell the formula guard applies to reads as every other row: the
    /// same text the `csv` crate makes of the whole cells, with the rows either side of it.
    #[test]
    fn csv_rows_around_a_long_guarded_cell_are_written_as_whole_cells() {
        let long = format!("={}", "a \"b\", c\r\n".repeat(3_000));
        // Guarded, with nothing to quote.
        let bare = format!("@{}", "x".repeat(20_000));
        let fields = vec![Field::new("a", FieldType::Text), Field::new("b", FieldType::Text)];
        let rows = [["x", ""], [long.as_str(), "y,z"], ["", ""], [bare.as_str(), long.as_str()], ["=1+1", bare.as_str()], ["end", "q\""]];
        for kind in [GeometryType::Point, GeometryType::None] {
            let mut ds = Dataset::new("t", kind, fields.clone());
            let mut whole = csv::Writer::from_writer(Vec::new());
            let point = kind == GeometryType::Point;
            let coordinates = |x: &str, y: &str| if point { vec![x.to_string(), y.to_string()] } else { Vec::new() };
            let header = coordinates("longitude", "latitude").into_iter().chain(["a".to_string(), "b".to_string()]);
            whole.write_record(header).unwrap();
            for row in rows {
                let geometry = point.then(|| Geometry::Point(Coord::new(1.5, 2.0)));
                ds.push(geometry, row.iter().map(|s| Value::Text(s.to_string())).collect());
                let guarded = row.iter().map(|s| if s.starts_with(['=', '@']) { format!("'{s}") } else { s.to_string() });
                whole.write_record(coordinates("1.5", "2").into_iter().chain(guarded)).unwrap();
            }
            assert_eq!(to_csv(&ds).unwrap().into_bytes(), whole.into_inner().unwrap());
        }
    }

    /// A write to a name nothing holds reserves it first: a second write to it is refused before
    /// anything is written, and dropping the write removes the reservation and the folder made for
    /// it; once installed, both stay (#2865).
    #[test]
    fn a_new_staged_file_reserves_its_name_and_leaves_nothing_when_dropped() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Survey.rgis.data");
        std::fs::create_dir(&folder).unwrap();
        let dest = folder.join("index.tif");
        let (staged, ()) = stage_streamed_new::<_, std::io::Error>(&dest, Some(&folder), |w| w.write_all(b"pixels")).unwrap();
        assert!(dest.is_file(), "reserved");
        let taken = stage_streamed_new::<(), std::io::Error>(&dest, None, |_| panic!("written to a name another holds"));
        assert_eq!(taken.err().map(|e| e.kind()), Some(std::io::ErrorKind::AlreadyExists));
        drop(staged);
        assert!(!dest.exists() && !folder.exists(), "the reservation and its folder go with it");
        std::fs::create_dir(&folder).unwrap();
        let (staged, ()) = stage_streamed_new::<_, std::io::Error>(&dest, Some(&folder), |w| w.write_all(b"pixels")).unwrap();
        staged.commit().unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"pixels");
    }

    /// Each extra cell is counted, including empty ones, and each affected row once, preserving named data.
    #[test]
    fn csv_extra_cells_are_counted() {
        for (text, expected) in [
            ("wkt,id,note\nPOINT(1 2),7,kept\nPOINT(3 4),8,\n", vec![]),
            (
                "wkt,id,note\nPOINT(1 2),7,kept,lost,\nPOINT(3 4),8,,tail\n",
                vec!["3 cells past the header's 3 columns were omitted in 2 rows"],
            ),
            ("wkt,id,note\nPOINT(1 2),7,kept,\nPOINT(3 4),8,\n", vec!["1 cell past the header's 3 columns was omitted in 1 row"]),
        ] {
            let (ds, report) = read_csv(text, "extra").unwrap();
            assert_eq!(ds.fields, [Field::new("id", FieldType::Integer), Field::new("note", FieldType::Text)]);
            assert_eq!(ds.features.len(), 2);
            assert_eq!(ds.features[0].geometry, Some(Geometry::Point(Coord::new(1.0, 2.0))));
            assert_eq!(ds.features[1].geometry, Some(Geometry::Point(Coord::new(3.0, 4.0))));
            assert_eq!(ds.features[0].attrs, [Value::Int(7), Value::Text("kept".into())]);
            assert_eq!(ds.features[1].attrs, [Value::Int(8), Value::Null]);
            assert_eq!(report.skipped, 0);
            assert_eq!(report.messages.texts().collect::<Vec<_>>(), expected);
            assert!(report.messages.iter().all(|m| m.loss == Some(crate::loss::LossCode::DroppedExtraAttributes)));
        }
    }

    /// A file refused because RustGIS holds much of the memory says so, with the limit when nothing
    /// is held and what to do; refused at the full limit, or where the limit doesn't follow the
    /// memory, it says what it said before (#2431).
    #[test]
    fn a_file_refused_while_memory_is_held_says_so() {
        const GIB: u64 = 1 << 30;
        if bytes_ceiling() == BYTES_FLOOR {
            return; // A phone or a 32-bit build: the limit doesn't follow the memory.
        }
        let lowered = too_large_held(2 * GIB, GIB, Some(64 * GIB), 40 * GIB, None);
        assert_eq!(
            lowered,
            "file is too large (2048 MiB; the most read into memory is 1024 MiB on this computer now, with RustGIS holding 40960 MiB, 2048 MiB otherwise): free memory by removing layers or tables you no longer need (save and reopen the project to let go of what Undo keeps of them) or closing other programs, then try again"
        );
        let busy = too_large_held(GIB, 512 << 20, Some(64 * GIB), GIB, Some(5 * GIB));
        assert!(busy.contains("with RustGIS holding 1024 MiB and 5120 MiB free, 2048 MiB otherwise"), "{busy}");
        let full = too_large_held(3 * GIB, 2 * GIB, Some(64 * GIB), GIB, Some(60 * GIB));
        assert_eq!(
            full,
            "file is too large (3072 MiB; the most read into memory is 2048 MiB on this computer, a limit that follows its memory)"
        );
        assert_eq!(too_large_held(3 * GIB, 2 * GIB, Some(64 * GIB), 0, None), full);
        assert_eq!(
            too_large_held(GIB, 256 << 20, None, 40 * GIB, None),
            "file is too large (1024 MiB; the most read into memory is 256 MiB)"
        );
    }

    /// The size read into memory follows the computer's memory between its floor and ceiling,
    /// and stays at the floor where the memory isn't known (the browser) (#2408).
    #[test]
    fn the_size_read_into_memory_follows_the_memory() {
        const GIB: u64 = 1 << 30;
        assert_eq!(max_bytes_for(None), BYTES_FLOOR);
        assert_eq!(max_bytes_for(Some(4 * GIB)), BYTES_FLOOR, "never below the floor");
        assert_eq!(max_bytes_for(Some(8 * GIB)), BYTES_FLOOR, "8 GiB plans for 2 GiB, 256 MiB of file");
        if bytes_ceiling() > BYTES_FLOOR {
            assert_eq!(max_bytes_for(Some(16 * GIB)), 512 << 20);
            assert_eq!(max_bytes_for(Some(64 * GIB)), 2 * GIB);
            assert_eq!(max_bytes_for(Some(1024 * GIB)), BYTES_CEILING, "never above the ceiling");
        } else {
            // A phone or a 32-bit build: the floor, whatever the memory.
            assert_eq!(max_bytes_for(Some(16 * GIB)), BYTES_FLOOR);
            assert_eq!(max_bytes_for(Some(1024 * GIB)), BYTES_FLOOR);
        }
        // Holding more than half the memory lowers it, never below the floor (#2431).
        if bytes_ceiling() > BYTES_FLOOR {
            assert_eq!(max_bytes_within(crate::memory::share(Some(16 * GIB), 8 * GIB, None)), 512 << 20, "half held: unchanged");
            assert_eq!(max_bytes_within(crate::memory::share(Some(64 * GIB), 40 * GIB, None)), GIB);
            assert_eq!(max_bytes_within(crate::memory::share(Some(16 * GIB), 12 * GIB, None)), BYTES_FLOOR);
        }
        // The test limit is the calling thread's, and comes back after it, nested too. The real one
        // follows what is free now (#2431), so it is only compared with its floor.
        with_max_bytes(10, || {
            assert_eq!(max_bytes(), 10);
            with_max_bytes(20, || assert_eq!(max_bytes(), 20));
            assert_eq!(max_bytes(), 10);
            assert!(std::thread::spawn(max_bytes).join().unwrap() >= BYTES_FLOOR);
        });
        assert!(max_bytes() >= BYTES_FLOOR);
        let said = with_max_bytes(1 << 20, || too_large(3 << 20));
        assert!(said.starts_with("file is too large (3 MiB;") && said.contains("is 1 MiB"), "{said}");
    }

    /// A file past the limit is refused before it is parsed, by each reader that takes it whole,
    /// saying its size and the limit. A file at the limit is read when its decoded data fit too.
    #[test]
    fn a_file_past_the_size_read_into_memory_is_refused_saying_the_limit() {
        let feature = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
        // Pad the input so this tiny size limit still gives the decoder room for the feature.
        let geojson = format!("{feature:4096}");
        let geojson = geojson.as_bytes();
        let max = geojson.len() as u64 - 1;
        let e = with_max_bytes(max, || read_bytes("a.geojson", geojson)).unwrap_err().to_string();
        assert_eq!(e, file_too_large("a.geojson", max + 1, max));
        assert!(with_max_bytes(max + 1, || read_bytes("a.geojson", geojson)).is_ok());
        let e = with_max_bytes(max, || read_layers("a.geojson", geojson)).err().map(|e| e.to_string()).unwrap_or_default();
        assert_eq!(e, file_too_large("a.geojson", max + 1, max));
        // A KML stays within the floor with the limit raised; a GPX, read ahead, doesn't.
        let past_floor = vec![b' '; BYTES_FLOOR as usize + 1];
        let (kml, gpx) =
            with_max_bytes(2 * BYTES_FLOOR, || (read_layers("a.kml", &past_floor).err(), read_layers("a.gpx", &past_floor).err()));
        assert_eq!(kml.map(|e| e.to_string()), Some(file_too_large("a.kml", BYTES_FLOOR + 1, BYTES_FLOOR)));
        assert!(gpx.is_some_and(|e| file_size_error_args(&e.to_string()).is_none()), "a GPX is parsed, not refused by its size");
        let csv = b"x,y\n1,2\n";
        let e = with_max_bytes(4, || read_bytes("a.csv", csv)).unwrap_err().to_string();
        assert_eq!(e, file_too_large("a.csv", csv.len() as u64, 4));
        // Compressed text within the size but expanding past it: refused by the size, without
        // the hint about its encoding.
        let gz = {
            use std::io::Write;
            let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
            encoder.write_all(&b"1,2\n".repeat(10_000)).unwrap();
            encoder.finish().unwrap()
        };
        let e = with_max_bytes(1000.max(gz.len() as u64), || read_bytes("a.csv.gz", &gz)).unwrap_err().to_string();
        assert!(e.contains("expanded to more than the limit") && e.contains("is 1000 bytes") && !e.contains("UTF-8"), "{e}");
        // The delimited reader's own guard, for callers that don't come through `read_bytes`.
        let e = with_max_bytes(4, || read_delimited_bytes("a.csv", csv, &CsvOptions::default())).unwrap_err().to_string();
        assert_eq!(e, file_too_large("a.csv", csv.len() as u64, 4));
        // The encoding hint on compressed text that isn't UTF-8 only, not on one past the memory
        // budget.
        let latin1 = gzip_csv(b"name,x,y\nZ\xfcrich,1,2\n");
        let e = read_gzip_text_budget(latin1.as_slice(), "a.csv.gz", &CsvOptions::default(), &mut (1 << 20)).unwrap_err().to_string();
        assert!(e.contains("if not UTF-8, decompress"), "{e}");
        let utf8 = gzip_csv(&b"1,2\n".repeat(10_000));
        let e = read_gzip_text_budget(utf8.as_slice(), "a.csv.gz", &CsvOptions::default(), &mut 4096).unwrap_err().to_string();
        assert!(e.contains("memory budget") && !e.contains("UTF-8"), "{e}");
        // Within the size, but forty features each with a field of its own: a table of 1,600
        // cells, more than a file at the limit is planned to take.
        let sparse: Vec<String> = (0..40).map(|i| format!(r#"{{"type":"Feature","properties":{{"f{i}":1}},"geometry":null}}"#)).collect();
        let sparse = format!(r#"{{"type":"FeatureCollection","features":[{}]}}"#, sparse.join(","));
        let cells = 1600 * std::mem::size_of::<Value>() as u64;
        let max = (cells / MEMORY_PER_BYTE - 1).max(sparse.len() as u64);
        assert!(max * MEMORY_PER_BYTE < cells, "the test's file is too large for its table");
        let e = with_max_bytes(max, || read_bytes("a.geojson", sparse.as_bytes())).unwrap_err().to_string();
        assert!(e.contains("attribute table would take") && e.contains("40 features × 40 fields"), "{e}");
        assert!(with_max_bytes(cells, || read_bytes("a.geojson", sparse.as_bytes())).is_ok());
        let city = br#"<core:CityModel xmlns:core="http://www.opengis.net/citygml/2.0"></core:CityModel>"#;
        let e = with_max_bytes(8, || crate::citygml::read("a.gml", city, None)).unwrap_err().to_string();
        assert_eq!(e, file_too_large("a.gml", city.len() as u64, 8));
    }

    /// When splitting a mixed GeoJSON collection exceeds the planned memory budget, whole import
    /// falls back to the ordinary loss report (`DroppedFeature`, no split layers). Non-import
    /// `read_geojson` still reports a multi-member collection as `DroppedFeature`, and a file
    /// with only non-collection unreadable features does not report a skipped collection.
    #[test]
    fn geojson_import_falls_back_to_loss_report_when_split_exceeds_budget() {
        let payload = "x".repeat(1024);
        let collection_feature = format!(
            r#"{{"type":"Feature","properties":{{"a":"{payload}"}},"geometry":{{"type":"GeometryCollection","geometries":[
                {{"type":"Point","coordinates":[1,2]}},
                {{"type":"LineString","coordinates":[[2,3],[3,4]]}},
                {{"type":"Polygon","coordinates":[[[4,4],[5,4],[5,5],[4,4]]]}}
            ]}}}}"#
        );
        let mut features =
            vec![r#"{"type":"Feature","properties":{"a":"ok"},"geometry":{"type":"Point","coordinates":[0,0]}}"#.to_string()];
        features.extend(std::iter::repeat_n(collection_feature, 32));
        let mixed = format!(r#"{{"type":"FeatureCollection","features":[{}]}}"#, features.join(","));
        // Non-import read skips the valid multi-member collections with DroppedFeature.
        let (ordinary_ds, ordinary_report) = read_geojson(&mixed, "sites").unwrap();
        assert_eq!(ordinary_ds.features.len(), 1);
        assert_eq!(ordinary_report.skipped, 32);
        assert_eq!(
            ordinary_report.messages.iter().filter(|m| m.loss == Some(crate::loss::LossCode::DroppedFeature)).count(),
            1,
            "{:?}",
            ordinary_report.messages
        );
        // A tight budget fits the ordinary read (which skips the collection rows one at a time)
        // but refuses the expanded/split rows, so `read_geojson_for_import` falls back to the loss report.
        let tight = 4096u64;
        assert!(with_max_bytes(tight, || read_geojson(&mixed, "sites")).is_ok());
        assert!(with_max_bytes(tight, || read_geojson_collections(&mixed, "sites")).is_err());
        let (ds, report) = with_max_bytes(tight, || read_geojson_for_import(&mixed, "sites")).unwrap();
        assert!(report.split.is_empty());
        assert_eq!(ds.features.len(), 1);
        assert_eq!(report.skipped, 32);
        assert_eq!(
            report.messages.iter().filter(|m| m.loss == Some(crate::loss::LossCode::DroppedFeature)).count(),
            1,
            "{:?}",
            report.messages
        );
        // With room to spare, the same input splits into 3 layers with no loss notices.
        let (ds, report) = read_geojson_for_import(&mixed, "sites").unwrap();
        assert_eq!(report.split.len(), 2);
        assert_eq!(report.skipped, 0);
        assert!(report.messages.iter().all(|m| m.loss.is_none()), "{:?}", report.messages);
        assert_eq!(ds.features.len(), 33);

        // An unreadable non-collection feature does not mark `skipped_collection`, avoiding a
        // redundant second pass.
        let bad_point = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"note":"GeometryCollection"},"geometry":{"type":"Point","coordinates":["x",2]}}]}"#;
        let (_, bad_report, skipped_collection) = read_geojson_impl(bad_point, "sites", GeoJsonBudget::default(), false).unwrap();
        assert_eq!(bad_report.skipped, 1);
        assert!(!skipped_collection);
        let (_, bad_import) = read_geojson_for_import(bad_point, "sites").unwrap();
        assert_eq!(bad_import.skipped, 1);
        assert_eq!(bad_import.messages.iter().filter(|m| m.loss == Some(crate::loss::LossCode::DroppedFeature)).count(), 1);
    }

    #[test]
    fn geojson_split_marks_only_geometry_types_with_heights() {
        let mixed = r#"{"type":"GeometryCollection","geometries":[
            {"type":"Point","coordinates":[1,2,3]},
            {"type":"Polygon","coordinates":[[[4,4],[5,4],[5,5],[4,4]]]}]}"#;
        let (ds, report) = read_geojson_for_import(mixed, "sites").unwrap();
        assert_eq!(report.split.len(), 1);
        for layer in std::iter::once(&ds).chain(&report.split) {
            assert_eq!(crate::zm_export_note([layer], "export").is_some(), layer.geometry_type == GeometryType::Point);
        }
        let loss = crate::loss::LossCode::DroppedZm;
        let notices: Vec<_> = report.messages.iter().filter(|m| m.loss == Some(loss)).collect();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].as_str(), crate::zm_note(Some(1)));
    }

    /// A whole-valued Double is read as Integer only when the header declares no decimals for it;
    /// when the header doesn't give its decimals at all, it stays Double.
    #[test]
    fn a_double_with_undeclared_decimals_stays_double() {
        let layer = || {
            let mut ds = Dataset::new("t", GeometryType::None, vec![Field::new("V", FieldType::Double)]);
            ds.push(None, vec![Value::Float(100.0)]);
            ds
        };
        let mut missing = layer();
        integral_numeric_to_integer(&mut missing, &[], None);
        assert_eq!(missing.fields[0].ty, FieldType::Double);
        let mut none_declared = layer();
        integral_numeric_to_integer(&mut none_declared, &[0], None);
        assert_eq!(none_declared.fields[0].ty, FieldType::Integer);
    }

    /// Text is cut to what its code page holds in the bytes given, at a character boundary.
    #[test]
    fn text_is_cut_to_its_code_page_bytes() {
        let cp1252 = crate::dbf::DbfEncoding::Standard(encoding_rs::WINDOWS_1252).decoder();
        let e = "é".repeat(300);
        assert_eq!(cut_encoded(&e, 254, &cp1252).chars().count(), 254);
        assert_eq!(cut_encoded(&e, 254, &crate::dbf::DbfEncoding::Utf8.decoder()).chars().count(), 127);
        assert_eq!(cut_encoded("short", 254, &cp1252), "short");
        assert_eq!(cut_encoded("ab", 0, &cp1252), "");
    }

    /// A text column as wide as a `.dbf` allows (255 bytes, a width the writer never uses) with a
    /// longer value gets a column of the 254 bytes written, not a crash.
    #[test]
    fn a_full_width_text_column_with_a_longer_value_is_written_at_254() {
        let mut ds = Dataset::new("a", GeometryType::Point, vec![Field::new("NOTE", FieldType::Text)]);
        ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text("x".repeat(300))]);
        let style = DbfStyle {
            encoding: crate::dbf::DbfEncoding::Utf8,
            ldid: 0,
            columns: vec![crate::dbf::Column { name: b"NOTE".to_vec(), ty: b'C', len: 255, decimals: 0 }],
        };
        let (spec, changed) = kept_column(&ds, 0, "NOTE", &style, new_column(&ds, 0, 0));
        assert_eq!(spec.len, 254);
        assert_eq!(changed.as_deref(), Some("'NOTE' C(255) to C(254)"));
    }

    /// A number a kept float column holds only in exponent notation goes into its own feature's
    /// record when features before it are left out (no geometry, or none that can be drawn), and
    /// a number its fixed-point text holds stays in that text (#4163). A whole number does too, in
    /// a float column without decimals (`1e+08` in `F(5,0)`, which is read as an integer field).
    #[test]
    fn exponent_text_goes_to_its_record_past_features_left_out() {
        let fields =
            vec![Field::new("NAME", FieldType::Text), Field::new("AREA", FieldType::Double), Field::new("COUNT", FieldType::Integer)];
        let mut ds = Dataset::new("zones", GeometryType::Point, fields);
        let point = |x: f64| Some(Geometry::Point(Coord::new(x, 1.0)));
        let row = |name: &str, area: f64, count: i64| vec![Value::Text(name.into()), Value::Float(area), Value::Int(count)];
        ds.push(None, row("none", 9.0e8, 900_000_000));
        ds.push(point(f64::NAN), row("nan", 7.0e8, 700_000_000));
        ds.push(point(0.0), row("a", 2.5e8, 100_000_000));
        ds.push(None, row("none", 8.0e8, 800_000_000));
        ds.push(point(1.0), row("b", 1.5, 5));
        ds.push(point(2.0), row("c", 3.5e8, 12_345));
        let style = DbfStyle {
            encoding: crate::dbf::DbfEncoding::Utf8,
            ldid: 0,
            columns: vec![
                crate::dbf::Column { name: b"NAME".to_vec(), ty: b'C', len: 10, decimals: 0 },
                crate::dbf::Column { name: b"AREA".to_vec(), ty: b'F', len: 19, decimals: 11 },
                crate::dbf::Column { name: b"COUNT".to_vec(), ty: b'F', len: 5, decimals: 0 },
            ],
        };
        let (parts, left_out, widened) = shapefile_parts_styled(&ds, Crs::LonLat, Some(&style)).unwrap();
        assert_eq!((left_out, widened.len()), (3, 0), "{widened:?}");
        let dbf = &parts.iter().find(|(ext, _)| *ext == "dbf").unwrap().1;
        let raw = crate::dbf::raw_table(dbf).unwrap();
        let text = |b: &[u8]| String::from_utf8_lossy(b).to_string();
        let cells: Vec<[String; 3]> = raw.rows().iter().map(|r| [text(r[0]).trim().to_string(), text(r[1]), text(r[2])]).collect();
        let row = |name: &str, area: &str, count: &str| [name.to_string(), format!("{area:>19}"), format!("{count:>5}")];
        assert_eq!(cells, [row("a", "2.50000000000e+08", "1e+08"), row("b", "1.50000000000", "5"), row("c", "3.50000000000e+08", "12345")]);
    }

    /// A Shapefile export of a polygon layer holding a point and a feature without geometry writes
    /// the polygon and counts both left out, the point for its kind; a layer of polygons loses none.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_shapefile_counts_geometry_of_another_kind_left_out() -> std::result::Result<(), Box<dyn std::error::Error>> {
        let geojson = r#"{"type":"FeatureCollection","features":[
            {"type":"Feature","properties":{"name":"area"},"geometry":{"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,0]]]}},
            {"type":"Feature","properties":{"name":"spot"},"geometry":{"type":"Point","coordinates":[5,5]}},
            {"type":"Feature","properties":{"name":"none"},"geometry":null}]}"#;
        let (mixed, _) = read_geojson(geojson, "mixed")?;
        let dir = tempfile::tempdir()?;
        assert_eq!(write_path(&mixed, &dir.path().join("mixed.shp"))?, 2);
        let (back, _) = read_path(&dir.path().join("mixed.shp"))?;
        assert_eq!(back.features.len(), 1);
        let mut areas = mixed.clone();
        areas.features.truncate_rows(1);
        assert_eq!(write_path(&areas, &dir.path().join("areas.shp"))?, 0);
        Ok(())
    }

    #[test]
    fn shapefile_export_compares_dbf_found_during_staging() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("roads.shp");
        let mut ds = Dataset::new("roads", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        ds.push_next(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Text("road".into())]);
        let (parts, _) = shapefile_parts_in(&ds, Crs::LonLat).unwrap();
        let mut old = Dataset::new("roads", GeometryType::Point, ds.fields.clone());
        old.push_next(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Text("a longer name".into())]);
        let (old_parts, _) = shapefile_parts_in(&old, Crs::LonLat).unwrap();
        let (_, old_dbf) = old_parts.into_iter().find(|(ext, _)| *ext == "dbf").unwrap();
        let result = save_shapefile(&path, Crs::LonLat, &ds.fields, true, true, |files| {
            assert!(files.existing("dbf").is_none());
            std::fs::write(files.path("dbf"), old_dbf)?;
            let staged = parts
                .into_iter()
                .map(|(ext, bytes)| {
                    stage_at(files.path(ext), 8 << 10, |out| std::io::Write::write_all(out, &bytes)).map(|(stage, ())| (ext, stage))
                })
                .collect::<std::io::Result<Vec<_>>>()?;
            Ok((staged, 0))
        })
        .unwrap();
        assert_eq!(result.declaration_changes, DeclarationChanges::Compared { columns: vec!["name".into()], unresolved: 0 });
    }

    #[cfg(unix)]
    #[test]
    fn shapefile_export_preserves_a_permission_change_during_the_write_pass() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("roads.shp");
        let mut ds = Dataset::new("roads", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        ds.push_next(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Text("old".into())]);
        write_path(&ds, &path).unwrap();
        let dbf = path.with_extension("dbf");
        std::fs::set_permissions(&dbf, std::fs::Permissions::from_mode(0o644)).unwrap();
        let files = || {
            let mut files: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().path()).collect();
            files.sort();
            files.into_iter().map(|p| (std::fs::read(&p).unwrap(), p)).collect::<Vec<_>>()
        };
        let before = files();
        let mut visits = 0;
        let features = [crate::Feature::new(1, Some(Geometry::Point(Coord::new(3.0, 4.0))), vec![Value::Text("new".into())])];
        let result = write_shapefile_chunks(&ds, ds.geometry_type, &path, Crs::LonLat, Some(1), false, &mut |_, write| {
            visits += 1;
            if visits == 2 {
                let staged: Vec<_> = files().into_iter().map(|(_, p)| p).filter(|p| !before.iter().any(|(_, b)| b == p)).collect();
                assert_eq!(staged.len(), 3);
                for part in staged {
                    assert_eq!(std::fs::metadata(&part)?.permissions().mode() & 0o777, 0o600, "{part:?} is readable by others");
                }
                std::fs::set_permissions(&dbf, std::fs::Permissions::from_mode(0o600))?;
            }
            write(features.to_vec())
        });
        assert!(matches!(result, Err(e) if e.to_string().contains("permissions changed")));
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dbf), 0o600);
        assert_eq!(files(), before);

        // One that goes through leaves each part the mode it had.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        write_path(&ds, &path).unwrap();
        assert_eq!((mode(&path), mode(&dbf)), (0o640, 0o600));
    }

    /// A logical or date column whose width isn't its kind's (a planted `L(2)`) is written at its
    /// kind's, in the header and the records alike.
    #[test]
    fn a_column_of_another_width_than_its_kinds_is_written_at_its_kinds() {
        let fields = vec![Field::new("YES", FieldType::Boolean), Field::new("DAY", FieldType::Date), Field::new("NAME", FieldType::Text)];
        let mut ds = Dataset::new("a", GeometryType::Point, fields);
        let day = Value::parse_stored("2026-12-17", FieldType::Date);
        ds.push_next(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Bool(true), day, Value::Text("abc".into())]);
        let column = |name: &str, ty, len| crate::dbf::Column { name: name.as_bytes().to_vec(), ty, len, decimals: 0 };
        let style = DbfStyle {
            encoding: crate::dbf::DbfEncoding::Utf8,
            ldid: 0,
            columns: vec![column("YES", b'L', 2), column("DAY", b'D', 10), column("NAME", b'C', 3)],
        };
        let (parts, _, _) = shapefile_parts_styled(&ds, Crs::LonLat, Some(&style)).unwrap();
        let dbf = &parts.iter().find(|(ext, _)| *ext == "dbf").unwrap().1;
        let raw = crate::dbf::raw_table(dbf).expect("records as long as the header says");
        assert_eq!(raw.rows(), [[&b"t"[..], b"20261217", b"abc"]]);
    }

    /// Placing a Shapefile's parts: old parts whose copies can't be removed once the new ones land
    /// are returned and said; a clean placement leaves and says nothing; a placement rolled back
    /// whole names the file and says nothing changed.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn placing_a_shapefile_says_old_parts_it_keeps_and_a_rollback() -> std::result::Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let shp = dir.path().join("parcels.shp");
        let dbf = dir.path().join("parcels.dbf");
        let entries = || -> std::io::Result<usize> { Ok(std::fs::read_dir(dir.path())?.count()) };
        std::fs::write(&shp, b"old shp")?;
        std::fs::write(&dbf, b"old dbf")?;
        let parts = |tag: &str| vec![(shp.clone(), format!("{tag} shp").into_bytes()), (dbf.clone(), format!("{tag} dbf").into_bytes())];

        KEEP_BACKUPS.set(true);
        let kept = place_shapefile(&shp, &stage_shapefile(&parts("new"))?, &[]).map(|(kept, _)| kept);
        KEEP_BACKUPS.set(false);
        let kept = kept?;
        assert_eq!(std::fs::read(&shp)?, b"new shp");
        assert_eq!(kept.len(), 2);
        assert!(kept.iter().all(|k| k.exists()));
        let note = kept_backups_note(&shp, &kept).unwrap_or_default();
        assert!(note.contains("2 old part(s) couldn't be removed") && note.contains("can be deleted"), "{note}");
        assert!(kept.iter().all(|k| note.contains(&k.display().to_string())), "{note}");
        for k in &kept {
            std::fs::remove_file(k)?;
        }

        // Clean: nothing kept, nothing said, nothing left beside the file.
        let (kept, _) = place_shapefile(&shp, &stage_shapefile(&parts("newer"))?, &[])?;
        assert!(kept.is_empty() && kept_backups_note(&shp, &kept).is_none());
        assert_eq!(entries()?, 2);

        // A part that fails to land (its staged copy gone): every old part is put back.
        let staged = stage_shapefile(&parts("newest"))?;
        let (gone, _) = staged.iter().find(|(_, target)| *target == dbf).ok_or("no staged .dbf")?;
        std::fs::remove_file(gone)?;
        let error = place_shapefile(&shp, &staged, &[]).err().ok_or("placed")?.to_string();
        assert!(
            error.contains(&format!("{}: ", shp.display())) && error.ends_with("the old file was put back, nothing changed"),
            "{error}"
        );
        assert_eq!(std::fs::read(&shp)?, b"newer shp");
        assert_eq!(std::fs::read(&dbf)?, b"newer dbf");
        assert_eq!(entries()?, 2);

        // A new file that fails to land had nothing to put back, and says so.
        let fresh = dir.path().join("fresh.shp");
        let parts = vec![(fresh.clone(), b"shp".to_vec()), (fresh.with_extension("dbf"), b"dbf".to_vec())];
        let staged = stage_shapefile(&parts)?;
        let (gone, _) = staged.iter().find(|(_, target)| *target == fresh).ok_or("no staged .shp")?;
        std::fs::remove_file(gone)?;
        let error = place_shapefile(&fresh, &staged, &[]).err().ok_or("placed")?.to_string();
        assert!(error.ends_with("nothing was written") && !error.contains("put back"), "{error}");
        assert_eq!(entries()?, 2);

        // An export over the file says the old parts it keeps.
        let mut ds = Dataset::new("parcels", GeometryType::Point, vec![]);
        ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![]);
        KEEP_BACKUPS.set(true);
        let written = write_path_to(&ds, &shp, Crs::LonLat, &GpkgTable::default());
        KEEP_BACKUPS.set(false);
        let (_, _, notes) = written?;
        assert!(notes.len() == 1 && notes.iter().all(|n| n.contains("couldn't be removed")), "{notes:?}");
        Ok(())
    }

    /// The left-out notice names what each format can't hold: a Shapefile, features without
    /// drawable geometry or of another kind; the others, features without drawable geometry.
    /// Nothing left out, no notice.
    #[test]
    fn left_out_notes_say_what_the_format_cant_hold() {
        for ext in ["shp", "zip"] {
            assert_eq!(
                left_out_note("out", ext, 2).as_ref().map(crate::loss::Note::as_str),
                Some(
                    "out: 2 features left out of the Shapefile: without drawable geometry, or with geometry of another kind than the layer's"
                )
            );
        }
        for ext in ["fgb", "kml", "gpx"] {
            assert_eq!(
                left_out_note("out", ext, 1).as_ref().map(crate::loss::Note::as_str),
                Some("out: 1 features without drawable geometry were left out")
            );
        }
        assert_eq!(left_out_note("out", "shp", 0), None);
        assert_eq!(left_out_note("out", "gpkg", 0), None);
    }

    /// A Shapefile export leaves out vertices with a missing or infinite coordinate, and the line
    /// parts and polygon rings that leaves too short to draw, and says how many; the features
    /// themselves are written. A feature with nothing drawable left is the left-out notice's, and
    /// clean geometry gives no notice (#1687).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_shapefile_says_which_vertices_and_parts_it_leaves_out() -> std::result::Result<(), Box<dyn std::error::Error>> {
        let c = Coord::new;
        let nan = f64::NAN;
        let inf = f64::INFINITY;
        let dir = tempfile::tempdir()?;
        let coords = |g: &Option<Geometry>| {
            let mut n = 0;
            if let Some(g) = g {
                g.for_each_coord(|_| n += 1);
            }
            n
        };

        // The issue's case: a multipoint of four, one member's x missing, is written with three.
        let mut points = Dataset::new("mp", GeometryType::Point, vec![]);
        points.push(Some(Geometry::MultiPoint(vec![c(0., 0.), c(nan, 1.), c(2., 2.), c(3., 3.)])), vec![]);
        assert_eq!(write_path(&points, &dir.path().join("mp.shp"))?, 0);
        let (back, _) = read_path(&dir.path().join("mp.shp"))?;
        assert_eq!(coords(&back.features[0].geometry), 3);
        assert_eq!(
            shapefile_geometry_notes(&points, "mp.shp", Crs::LonLat).iter().map(crate::loss::Note::as_str).collect::<Vec<_>>(),
            ["mp.shp: 1 vertex with a missing or infinite coordinate was left out of the Shapefile"]
        );
        assert!(
            shapefile_geometry_notes(&points, "mp.shp", Crs::LonLat).iter().all(|n| n.loss == Some(crate::loss::LossCode::DroppedGeometry))
        );

        // Lines: two vertices go, and the part left with one finite vertex goes with them, as does
        // a part written with one vertex.
        let mut lines = Dataset::new("lines", GeometryType::Polyline, vec![]);
        let parts = vec![vec![c(0., 0.), c(nan, 1.), c(2., 2.)], vec![c(5., 5.), c(inf, 6.)], vec![c(9., 9.)]];
        lines.push(Some(Geometry::Line(parts)), vec![]);
        assert_eq!(write_path(&lines, &dir.path().join("lines.shp"))?, 0);
        let (back, _) = read_path(&dir.path().join("lines.shp"))?;
        assert_eq!(coords(&back.features[0].geometry), 2);
        assert_eq!(
            shapefile_geometry_notes(&lines, "lines.shp", Crs::LonLat).iter().map(crate::loss::Note::as_str).collect::<Vec<_>>(),
            [
                "lines.shp: 2 vertices with a missing or infinite coordinate were left out of the Shapefile",
                "lines.shp: 2 line parts were left out of the Shapefile, with fewer than 2 drawable vertices",
            ]
        );

        // Polygons: the first keeps its outer ring but loses a hole left with two vertices; the
        // second loses its outer ring, and its whole hole with it.
        let square = |x: f64| vec![c(x, 0.), c(x + 4., 0.), c(x + 4., 4.), c(x, 4.), c(x, 0.)];
        let hole = |x: f64| vec![c(x + 1., 1.), c(x + 2., 1.), c(x + 2., 2.), c(x + 1., 1.)];
        let mut broken_hole = hole(0.);
        broken_hole[1] = c(nan, nan);
        broken_hole[2] = c(nan, 2.);
        let mut broken_outer = square(10.);
        broken_outer[1] = c(inf, 0.);
        broken_outer[2] = c(14., nan);
        broken_outer[3] = c(nan, 4.);
        let mut polys = Dataset::new("polys", GeometryType::Polygon, vec![]);
        polys.push(Some(Geometry::Polygon(vec![vec![square(0.), broken_hole], vec![broken_outer, hole(10.)]])), vec![]);
        assert_eq!(write_path(&polys, &dir.path().join("polys.shp"))?, 0);
        let (back, _) = read_path(&dir.path().join("polys.shp"))?;
        assert_eq!(coords(&back.features[0].geometry), 5);
        assert_eq!(
            shapefile_geometry_notes(&polys, "polys.shp", Crs::LonLat).iter().map(crate::loss::Note::as_str).collect::<Vec<_>>(),
            [
                "polys.shp: 5 vertices with a missing or infinite coordinate were left out of the Shapefile",
                "polys.shp: 3 polygon rings were left out of the Shapefile, with fewer than 3 drawable vertices or in a polygon whose outer ring was left out",
            ]
        );

        // A feature with nothing drawable left is counted left out whole, not vertex by vertex.
        let mut gone = Dataset::new("gone", GeometryType::Point, vec![]);
        gone.push(Some(Geometry::MultiPoint(vec![c(nan, 0.), c(0., inf)])), vec![]);
        gone.push(Some(Geometry::Point(c(1., 1.))), vec![]);
        assert_eq!(write_path(&gone, &dir.path().join("gone.shp"))?, 1);
        assert!(shapefile_geometry_notes(&gone, "gone.shp", Crs::LonLat).is_empty());

        // Clean geometry: nothing to say.
        for ds in [&points, &lines, &polys] {
            let mut clean = ds.clone();
            clean.features.edit_rows(|rows| {
                rows[0].geometry = match ds.geometry_type {
                    GeometryType::Point => Some(Geometry::MultiPoint(vec![c(0., 0.), c(1., 1.)])),
                    GeometryType::Polyline => Some(Geometry::Line(vec![vec![c(0., 0.), c(1., 1.)]])),
                    _ => Some(Geometry::Polygon(vec![vec![square(0.), hole(0.)]])),
                };
            });
            assert!(shapefile_geometry_notes(&clean, "clean.shp", Crs::LonLat).is_empty(), "{}", ds.name);
        }

        // Projected, the export writes the projected copy. Web Mercator writes an infinite
        // latitude at 85.05°, so that vertex and its part are written and nothing is said of
        // them; a part of one vertex is still left out. A missing coordinate can't be projected,
        // so the export is refused. In longitude/latitude, the infinite latitude goes, and its
        // part with it.
        let mut merc = Dataset::new("merc", GeometryType::Polyline, vec![]);
        merc.push(Some(Geometry::Line(vec![vec![c(0., 0.), c(1., inf)], vec![c(5., 5.)], vec![c(7., 7.), c(8., 8.)]])), vec![]);
        assert_eq!(write_path_in(&merc, &dir.path().join("merc.shp"), Crs::WebMercator)?, 0);
        let (back, _) = read_path(&dir.path().join("merc.shp"))?;
        assert_eq!(coords(&back.features[0].geometry), 4);
        assert_eq!(
            shapefile_geometry_notes(&merc, "merc.shp", Crs::WebMercator).iter().map(crate::loss::Note::as_str).collect::<Vec<_>>(),
            ["merc.shp: 1 line part was left out of the Shapefile, with fewer than 2 drawable vertices"]
        );
        assert_eq!(write_path(&merc, &dir.path().join("merc-4326.shp"))?, 0);
        let (back, _) = read_path(&dir.path().join("merc-4326.shp"))?;
        assert_eq!(coords(&back.features[0].geometry), 2);
        assert_eq!(
            shapefile_geometry_notes(&merc, "merc-4326.shp", Crs::LonLat).iter().map(crate::loss::Note::as_str).collect::<Vec<_>>(),
            [
                "merc-4326.shp: 1 vertex with a missing or infinite coordinate was left out of the Shapefile",
                "merc-4326.shp: 2 line parts were left out of the Shapefile, with fewer than 2 drawable vertices",
            ]
        );
        assert!(write_path_in(&points, &dir.path().join("mp-3857.shp"), Crs::WebMercator).is_err());
        Ok(())
    }

    /// A GeoPackage export loses no geometry: a layer read from a GeoJSON of a polygon and a point
    /// (declared a polygon layer, by its most common kind) gets a GEOMETRY column holding both, and
    /// a feature without geometry stays, as a table holds it. A layer of one kind keeps its kind's
    /// column, whether it declares its type or not.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_geopackage_of_a_mixed_layer_keeps_every_kind() -> std::result::Result<(), Box<dyn std::error::Error>> {
        let geojson = r#"{"type":"FeatureCollection","features":[
            {"type":"Feature","properties":{"name":"area"},"geometry":{"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,0]]]}},
            {"type":"Feature","properties":{"name":"spot"},"geometry":{"type":"Point","coordinates":[5,5]}},
            {"type":"Feature","properties":{"name":"none"},"geometry":null}]}"#;
        let (mixed, _) = read_geojson(geojson, "mixed")?;
        assert_eq!(mixed.geometry_type, GeometryType::Polygon);
        let dir = tempfile::tempdir()?;
        // The column's type, and the rows written with whether each has geometry, read with SQL.
        let table = |path: &Path| -> std::result::Result<(String, Vec<(String, bool)>), Box<dyn std::error::Error>> {
            let conn = rusqlite::Connection::open(path)?;
            let kind: String = conn.query_row("SELECT geometry_type_name FROM gpkg_geometry_columns", [], |r| r.get(0))?;
            let mut rows = conn.prepare(r#"SELECT "name", "geom" IS NOT NULL FROM "mixed" ORDER BY "fid""#)?;
            let written = rows.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<std::result::Result<_, _>>()?;
            Ok((kind, written))
        };
        let all = vec![("area".to_string(), true), ("spot".to_string(), true), ("none".to_string(), false)];
        let path = dir.path().join("mixed.gpkg");
        assert_eq!(write_path(&mixed, &path)?, 0);
        assert_eq!(table(&path)?, ("GEOMETRY".to_string(), all.clone()));
        // Read back, the point and the polygon are both there.
        let (back, _) = read_path(&path)?;
        let mut kinds: Vec<GeometryType> = back.features.iter().filter_map(|f| f.geometry.as_ref().map(Geometry::kind)).collect();
        kinds.sort_by_key(|k| format!("{k:?}"));
        assert_eq!(kinds, [GeometryType::Point, GeometryType::Polygon]);
        // A layer that declares no geometry type does the same.
        let mut typeless = mixed.clone();
        typeless.geometry_type = GeometryType::None;
        let at = dir.path().join("typeless.gpkg");
        assert_eq!(write_path(&typeless, &at)?, 0);
        assert_eq!(table(&at)?, ("GEOMETRY".to_string(), all));
        // Projected, every feature is written too.
        let utm = Crs::from_epsg(32631).ok_or("no UTM zone 31N")?;
        let projected = dir.path().join("projected.gpkg");
        assert_eq!(write_path_in(&mixed, &projected, utm)?, 0);
        assert_eq!(table(&projected)?.0, "GEOMETRY");
        // One kind, declared or not: that kind's column, nothing left out.
        let mut areas = mixed.clone();
        areas.features.edit_rows(|rows| {
            rows.retain(|f| !matches!(f.geometry, Some(Geometry::Point(_))));
        });
        let one = vec![("area".to_string(), true), ("none".to_string(), false)];
        let at = dir.path().join("areas.gpkg");
        assert_eq!(write_path(&areas, &at)?, 0);
        assert_eq!(table(&at)?, ("MULTIPOLYGON".to_string(), one.clone()));
        areas.geometry_type = GeometryType::None;
        let at = dir.path().join("typeless-areas.gpkg");
        assert_eq!(write_path(&areas, &at)?, 0);
        assert_eq!(table(&at)?, ("MULTIPOLYGON".to_string(), one));
        Ok(())
    }

    /// Exercises staging and backup cleanup through the public writer, one fresh process per collision.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn shapefile_staging_collisions_preserve_existing_entries() -> std::io::Result<()> {
        let (original, _) =
            read_geojson(r#"{"type":"Feature","properties":{"name":"old"},"geometry":{"type":"Point","coordinates":[1,2]}}"#, "roads")
                .map_err(std::io::Error::other)?;
        let (parts, _) = shapefile_parts(&original).map_err(std::io::Error::other)?;
        const CHILD: &str = "RUSTGIS_SHAPEFILE_STAGING_COLLISION";
        let Ok(case) = std::env::var(CHILD) else {
            let kinds: &[&str] = if cfg!(unix) { &["file", "live", "dangling"] } else { &["file"] };
            for phase in ["stage", "backup"] {
                for index in 0..parts.len() {
                    for kind in kinds {
                        let output = std::process::Command::new(std::env::current_exe()?)
                            .args([
                                "--exact",
                                "io::tests::shapefile_staging_collisions_preserve_existing_entries",
                                "--nocapture",
                                "--test-threads=1",
                            ])
                            .env(CHILD, format!("{phase}:{index}:{kind}"))
                            .output()?;
                        let stdout = String::from_utf8_lossy(&output.stdout);
                        assert!(
                            output.status.success()
                                && stdout.contains("test result: ok. 1 passed; 0 failed; 0 ignored;")
                                && stdout.contains(&format!("collision case completed: {phase}:{index}:{kind}")),
                            "phase={phase} part={index} kind={kind}: {}{}",
                            stdout,
                            String::from_utf8_lossy(&output.stderr)
                        );
                    }
                }
            }
            println!("collision scenarios: {}", 2 * parts.len() * kinds.len());
            return Ok(());
        };
        let (phase, case_parts) = case.split_once(':').ok_or_else(|| std::io::Error::other("missing collision phase"))?;
        let (index, kind) = case_parts.split_once(':').ok_or_else(|| std::io::Error::other("missing collision case"))?;
        let index = index.parse::<usize>().map_err(std::io::Error::other)?;
        if !matches!(kind, "file" | "live" | "dangling") {
            return Err(std::io::Error::other("unknown collision kind"));
        }
        let workspace = tempfile::Builder::new().prefix("rustgis-shp-collision-").tempdir()?;
        let root = workspace.path();
        let path = root.join("roads.SHP");
        let destination = |extension: &str| if extension == "shp" { path.clone() } else { path.with_extension(extension) };
        for (extension, bytes) in &parts {
            std::fs::write(destination(extension), bytes)?;
        }
        let mut ordered: Vec<_> = parts.iter().collect();
        if phase == "backup" {
            ordered.sort_by_key(|(extension, _)| *extension == "shp");
        }
        let (extension, _) = ordered.get(index).ok_or_else(|| std::io::Error::other("collision part out of range"))?;
        let target = destination(extension);
        // This child starts the counter at zero; backups follow all staged parts.
        let mut name = std::ffi::OsString::from(".");
        name.push(target.file_name().ok_or_else(|| std::io::Error::other("missing part name"))?);
        let counter = if phase == "backup" { parts.len() + index } else { index };
        name.push(format!(".{}.{counter}.tmp", std::process::id()));
        let collision = target.with_file_name(name);
        #[cfg(unix)]
        let link_target = root.join("link-target");
        if kind == "file" {
            std::fs::write(&collision, b"unrelated entry")?;
        }
        #[cfg(unix)]
        if kind != "file" {
            if kind == "live" {
                std::fs::write(&link_target, b"unrelated target")?;
            }
            std::os::unix::fs::symlink(&link_target, &collision)?;
        }
        let (replacement, _) =
            read_geojson(r#"{"type":"Feature","properties":{"name":"new"},"geometry":{"type":"Point","coordinates":[3,4]}}"#, "roads")
                .map_err(std::io::Error::other)?;
        let result = write_path(&replacement, &path);
        assert!(matches!(&result, Err(DataError::Io(error)) if error.kind() == std::io::ErrorKind::AlreadyExists), "{result:?}");
        if kind == "file" {
            assert_eq!(std::fs::read(&collision)?, b"unrelated entry");
        }
        #[cfg(unix)]
        if kind != "file" {
            assert_eq!(std::fs::read_link(&collision)?, link_target);
            if kind == "live" {
                assert_eq!(std::fs::read(&link_target)?, b"unrelated target");
            } else {
                assert!(!link_target.exists());
            }
        }
        for (extension, bytes) in &parts {
            assert_eq!(&std::fs::read(destination(extension))?, bytes, "original {extension} changed");
        }
        assert_eq!(std::fs::read_dir(root)?.count(), parts.len() + 1 + usize::from(kind == "live"), "owned staging files were not cleaned");
        std::fs::remove_file(collision)?;
        assert_eq!(write_path(&replacement, &path).map_err(std::io::Error::other)?, 0);
        for (extension, bytes) in shapefile_parts(&replacement).map_err(std::io::Error::other)?.0 {
            assert_eq!(std::fs::read(destination(extension))?, bytes, "retry changed {extension}");
        }
        workspace.close()?;
        println!("collision case completed: {case}");
        Ok(())
    }

    #[test]
    fn staging_collision_preserves_the_existing_file() -> std::io::Result<()> {
        let path = temp_beside(&std::env::temp_dir().join("rustgis-staging-collision"))?;
        write_new(&path, b"unrelated existing file")?;
        let error = write_new(&path, b"must not replace").err().ok_or_else(|| std::io::Error::other("collision succeeded"))?;
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&path)?, b"unrelated existing file");
        std::fs::remove_file(path)
    }

    #[cfg(unix)]
    #[test]
    fn staging_collision_preserves_symlinks_and_their_targets() -> std::io::Result<()> {
        let target = temp_beside(&std::env::temp_dir().join("rustgis-staging-target"))?;
        let link = temp_beside(&target)?;
        write_new(&target, b"unrelated target")?;
        std::os::unix::fs::symlink(&target, &link)?;
        assert!(write_new(&link, b"must not follow").is_err());
        assert_eq!(std::fs::read_link(&link)?, target);
        assert_eq!(std::fs::read(&target)?, b"unrelated target");
        std::fs::remove_file(&target)?;
        assert!(write_new(&link, b"must not replace dangling link").is_err());
        assert_eq!(std::fs::read_link(&link)?, target);
        assert!(!target.exists());
        std::fs::remove_file(link)
    }

    #[test]
    fn write_atomic_failed_install_preserves_destination_and_removes_staging() -> std::io::Result<()> {
        let root = temp_beside(&std::env::temp_dir().join("rustgis-atomic-failed-install"))?;
        std::fs::create_dir(&root)?;
        let destination = root.join("occupied");
        std::fs::create_dir(&destination)?;
        let marker = destination.join("keep.txt");
        std::fs::write(&marker, b"keep destination contents")?;
        let error = write_atomic(&destination, b"must not replace directory").unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::IsADirectory, "{error}");
        assert_eq!(crate::error::ErrorCode::of_io(&error), None, "{error}");
        assert_eq!(std::fs::read(marker)?, b"keep destination contents");
        assert_eq!(std::fs::read_dir(&root)?.count(), 1, "failed install left a staging file");
        std::fs::remove_dir_all(root)
    }

    #[test]
    fn windows_directory_replace_permission_denied_is_reclassified_as_is_a_directory() -> std::io::Result<()> {
        use crate::error::ErrorCode;
        use std::io::{Error, ErrorKind};

        let root = temp_beside(&std::env::temp_dir().join("rustgis-win-dir-replace"))?;
        std::fs::create_dir(&root)?;
        let directory = root.join("folder.tif");
        std::fs::create_dir(&directory)?;
        let file = root.join("file.tif");
        std::fs::write(&file, b"kept")?;
        let missing = root.join("missing.tif");

        let denied = || Error::new(ErrorKind::PermissionDenied, "Access is denied. (os error 5)");

        let dir_err = classify_windows_directory_replace_error(denied(), &directory);
        assert_eq!(dir_err.kind(), ErrorKind::IsADirectory, "{dir_err}");
        assert_eq!(ErrorCode::of_io(&dir_err), None, "{dir_err}");
        assert!(dir_err.to_string().contains("directory"), "{dir_err}");
        assert!(dir_err.to_string().contains("Access is denied"), "{dir_err}");

        let file_err = classify_windows_directory_replace_error(denied(), &file);
        assert_eq!(file_err.kind(), ErrorKind::PermissionDenied, "{file_err}");
        assert_eq!(ErrorCode::of_io(&file_err), Some(ErrorCode::PermissionDenied), "{file_err}");

        let missing_err = classify_windows_directory_replace_error(denied(), &missing);
        assert_eq!(missing_err.kind(), ErrorKind::PermissionDenied, "{missing_err}");
        assert_eq!(ErrorCode::of_io(&missing_err), Some(ErrorCode::PermissionDenied), "{missing_err}");

        let full = Error::new(ErrorKind::StorageFull, "disk full");
        let full_err = classify_windows_directory_replace_error(full, &directory);
        assert_eq!(full_err.kind(), ErrorKind::StorageFull, "{full_err}");
        assert_eq!(ErrorCode::of_io(&full_err), Some(ErrorCode::StorageFull), "{full_err}");

        std::fs::remove_dir_all(root)
    }

    /// Saving through a link (a project kept in a synced folder, linked from elsewhere) updates
    /// the file it leads to, relative or dangling, and leaves the link in place; a loop is an
    /// error that changes nothing.
    #[cfg(unix)]
    #[test]
    fn write_atomic_writes_through_symbolic_links() -> std::io::Result<()> {
        let root = temp_beside(&std::env::temp_dir().join("rustgis-atomic-link"))?;
        std::fs::create_dir(&root)?;
        let real_dir = root.join("real");
        std::fs::create_dir(&real_dir)?;
        let real = real_dir.join("project.rgis");
        std::fs::write(&real, b"old")?;
        let link = root.join("project.rgis");
        std::os::unix::fs::symlink("real/project.rgis", &link)?;
        let chained = root.join("chained.rgis");
        std::os::unix::fs::symlink(&link, &chained)?;
        write_atomic(&chained, b"new")?;
        assert_eq!(std::fs::read(&real)?, b"new");
        assert!(std::fs::symlink_metadata(&link)?.file_type().is_symlink());
        assert!(std::fs::symlink_metadata(&chained)?.file_type().is_symlink());
        assert_eq!(std::fs::read_dir(&real_dir)?.count(), 1, "a temp file was left behind");
        // A dangling link gets its file created.
        let missing = real_dir.join("missing.rgis");
        let dangling = root.join("dangling.rgis");
        std::os::unix::fs::symlink(&missing, &dangling)?;
        write_atomic(&dangling, b"made")?;
        assert_eq!(std::fs::read(&missing)?, b"made");
        assert!(std::fs::symlink_metadata(&dangling)?.file_type().is_symlink());
        // A loop is refused without touching anything.
        let (a, b) = (root.join("a.rgis"), root.join("b.rgis"));
        std::os::unix::fs::symlink(&b, &a)?;
        std::os::unix::fs::symlink(&a, &b)?;
        assert!(write_atomic(&a, b"loop").is_err());
        assert!(std::fs::symlink_metadata(&a)?.file_type().is_symlink());
        assert_eq!(std::fs::read_dir(&root)?.count(), 6, "a temp file was left behind");
        let mut target = real.clone();
        for i in 0..MAX_LINKS {
            let next = root.join(format!("chain-{i}"));
            std::os::unix::fs::symlink(&target, &next)?;
            target = next;
        }
        write_atomic(&target, b"forty links")?;
        assert_eq!(std::fs::read(&real)?, b"forty links");
        let too_many = root.join("chain-over-limit");
        std::os::unix::fs::symlink(&target, &too_many)?;
        assert!(write_atomic(&too_many, b"too many").is_err());
        assert_eq!(std::fs::read(&real)?, b"forty links");
        // Managed files replace the link itself, retaining the target's original contents.
        replace_atomic(&link, b"managed file")?;
        assert!(!std::fs::symlink_metadata(&link)?.file_type().is_symlink());
        assert_eq!(std::fs::read(&link)?, b"managed file");
        assert_eq!(std::fs::read(&real)?, b"forty links");
        std::fs::remove_dir_all(root)
    }

    /// A private file stays private when saved over, and a new file still gets the usual mode.
    #[cfg(unix)]
    #[test]
    fn write_atomic_keeps_permissions() -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_beside(&std::env::temp_dir().join("rustgis-atomic-mode"))?;
        std::fs::create_dir(&root)?;
        let private = root.join("private.rgis");
        std::fs::write(&private, b"old")?;
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o600))?;
        write_atomic(&private, b"new")?;
        assert_eq!(std::fs::read(&private)?, b"new");
        assert_eq!(std::fs::metadata(&private)?.permissions().mode() & 0o7777, 0o600);
        // A read-only file is still replaced, and stays read-only.
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o400))?;
        write_atomic(&private, b"newer")?;
        assert_eq!(std::fs::read(&private)?, b"newer");
        assert_eq!(std::fs::metadata(&private)?.permissions().mode() & 0o7777, 0o400);
        // A new file is created as before: owner read-write, the rest by the umask.
        let fresh = root.join("fresh.rgis");
        write_atomic(&fresh, b"x")?;
        assert_eq!(std::fs::metadata(&fresh)?.permissions().mode() & 0o600, 0o600);
        std::fs::remove_dir_all(root)
    }

    #[test]
    fn topojson_named_json_from_disk() {
        let topo = r#"{"type":"Topology","objects":{"pts":{"type":"GeometryCollection","geometries":[{"type":"Point","coordinates":[5,6]}]},"more":{"type":"GeometryCollection","geometries":[{"type":"Point","coordinates":[1,2]}]}},"arcs":[]}"#;
        let path = std::env::temp_dir().join(format!("rustgis-topo-{}.json", std::process::id()));
        std::fs::write(&path, topo).unwrap();
        let (ds, report) = read_path(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(ds.features.len(), 1);
        assert!(report.messages.iter().any(|m| m.contains("also holds")), "{:?}", report.messages);
    }

    #[test]
    fn ascii_grid_formats_by_contents() {
        for grid in [
            "ncols 2\nnrows 2\nxllcorner 500000\nyllcorner 4500000\ncellsize 10\n1 2\n3 4\n",
            "NCOLS\t2\nNROWS 2\nXLLCENTER 5\nYLLCENTER 5\nDX 10\nDY 20\nNODATA_VALUE -9999\n1 2\n3 4\n",
            "ncols 2\nnrows 2\nxleftcorner 0\nyllcorner 0\ncellsize 10\n1 2\n3 4\n",
            "ncols 2\nnrows 2\nbyteorder 1\nxllcorner 0\nyllcorner 0\ncellsize 10\n1 2\n3 4\n",
        ] {
            assert_eq!(sniff_extension(grid.as_bytes()), Some("asc"));
        }
    }

    #[test]
    fn ascii_grid_sniff_does_not_take_unrelated_or_incomplete_text() {
        for text in [
            "ncols,nrows,cellsize\n2,2,10\n",
            "ncols 2\nnrows 2\n",
            "ncols 2\nnrows 2\nxllcorner 0\nyllcorner 0\ndx 10\n",
            "ncols two\nnrows 2\nxllcorner 0\nyllcorner 0\ncellsize 10\n",
            "<html>ncols 2 nrows 2 xllcorner 0 yllcorner 0 cellsize 10</html>",
        ] {
            assert_ne!(sniff_extension(text.as_bytes()), Some("asc"), "{text}");
        }
    }

    #[test]
    fn formats_by_contents() {
        let cases: [(&[u8], Option<&str>); 11] = [
            (b"PAR1\0\0", Some("parquet")),
            (b"fgb\x03fgb\0", Some("fgb")),
            (b"II*\0\x08\0", Some("tif")),
            (b"PK\x03\x04", Some("zip")),
            (b"SQLite format 3\0", Some("gpkg")),
            (b"\xef\xbb\xbf  {\"type\":\"FeatureCollection\"}", Some("geojson")),
            (b"<?xml version=\"1.0\"?><kml xmlns=\"\">", Some("kml")),
            (b"name;lon;lat\r\nA;7;45\r\n", Some("csv")),
            (b"name\tlon\tlat\n\nA\t7\t45", Some("csv")),
            // A sentence with a comma isn't a table, nor a header alone.
            (b"Not found, try again later.\n", None),
            (b"name,lon,lat", None),
        ];
        for (bytes, want) in cases {
            assert_eq!(sniff_extension(bytes), want, "{:?}", String::from_utf8_lossy(bytes));
        }
        assert_eq!(sniff_extension(b"a,b\n1,2,3\n"), None);
        assert_eq!(sniff_extension(b"a,b\n1,\x01\n"), None);
    }

    #[test]
    fn geojson_workspace_covers_the_decoded_tree() {
        let escape = char::from(92);
        let escaped = format!(r#"{{"name":"{}u00e9","coords":[[[1,2],[3,4]],[[5,6],[7,8]]]}}"#, escape);
        let array = format!("[{}null]", "null,".repeat(1024));
        let object = format!("{{{}}}", (0..128).map(|i| format!(r#""key{i}":{i}"#)).collect::<Vec<_>>().join(","));
        for raw in [escaped, array, object] {
            let parsed: Json = serde_json::from_str(&raw).unwrap();
            assert!(json_decode_workspace(raw.as_bytes()) >= geojson_decoded_bytes(&parsed), "{raw}");
        }
    }

    #[test]
    fn geojson_refuses_a_deep_foreign_member_before_borrowing_it() {
        let nested = format!("{}0{}", "[".repeat(160), "]".repeat(160));
        let text = format!("{{\"type\":\"FeatureCollection\",\"features\":[],\"foreign\":{nested}}}");
        let typed = serde_json::from_str::<Json>(&text).unwrap_err();
        let got = with_max_bytes(512, || read_geojson(&text, "deep")).unwrap_err();
        assert_eq!(got.to_string(), format!("GeoJSON: {typed}"));

        // A single bad feature is still skipped, also with an escaped collection key.
        let features = format!(r#"{{"type":"FeatureCollection","\u0066eatures":[{nested}]}}"#);
        let (layer, report) = read_geojson(&features, "deep feature").unwrap();
        assert!(layer.features.is_empty());
        assert_eq!(report.skipped, 1);
    }

    #[test]
    fn geojson_checks_root_keys_before_decoding_them() {
        for long in ["x".repeat(4096), r"\u0078".repeat(1024)] {
            // A syntax error immediately after the key distinguishes a workspace refusal
            // before asking serde for it from a check made while decoding the value.
            let text = format!(r#"{{"{long}" false}}"#);
            let error = read_geojson_with_limit(&text, "key", 1024).unwrap_err();
            assert!(error.to_string().contains("memory budget"), "{error}");
        }
    }

    #[test]
    fn geojson_checks_unicode_key_scratch_growth() {
        // The two-byte code point causes Serde to reserve four more bytes.
        // That grows its scratch despite its decoded key fitting the old buffer.
        let long = r"\n".repeat(8189);
        let text = format!(r#"{{"{long}\u00e9" false}}"#);
        let error = read_geojson_with_limit(&text, "key", 20 << 10).unwrap_err();
        assert!(error.to_string().contains("memory budget"), "{error}");
    }

    #[test]
    fn geojson_reports_eof_for_an_unterminated_root_key_with_no_large_allocation() {
        for prefix in ["", r"\u0078"] {
            let text = format!(r#"{{"{prefix}{}"#, "x".repeat(4096));
            let expected = serde_json::from_str::<Json>(&text).unwrap_err();
            assert!(expected.is_eof());
            let error = read_geojson_with_limit(&text, "key", 1024).unwrap_err();
            assert_eq!(error.to_string(), format!("GeoJSON: {expected}"));
        }
    }

    #[test]
    fn geojson_reports_a_bad_separator_before_sizing_the_next_key() {
        let text = format!(r#"{{"type":"FeatureCollection",,"{}":false}}"#, "x".repeat(4096));
        let expected = serde_json::from_str::<Json>(&text).unwrap_err();
        assert!(expected.is_syntax());
        let error = read_geojson_with_limit(&text, "key", 1024).unwrap_err();
        assert_eq!(error.to_string(), format!("GeoJSON: {expected}"));
    }

    #[test]
    fn geojson_reports_eof_before_reserving_an_incomplete_unicode_escape() {
        let prefix = r"\n".repeat(8189);
        for suffix in [r"\u", r"\ud83d\udc"] {
            let text = format!(r#"{{"{prefix}{suffix}"#);
            let expected = serde_json::from_str::<Json>(&text).unwrap_err();
            assert!(expected.is_eof());
            let error = read_geojson_with_limit(&text, "key", 20 << 10).unwrap_err();
            assert_eq!(error.to_string(), format!("GeoJSON: {expected}"));
        }
    }

    #[test]
    fn geojson_root_key_workspace_counts_decoded_escapes() {
        let raw = r#"prefix\u0061\u00e9\u20ac\ud83d\udccd\\suffix"#;
        let expected: String = serde_json::from_str(&format!(r#""{raw}""#)).unwrap();
        let (len, capacity, growth) = json_root_key_workspace(raw.as_bytes(), 0, true);
        assert_eq!(len, expected.len());
        assert!(capacity >= len);
        assert!(growth >= allocation_block(capacity));
        assert_eq!(json_root_key_workspace(b"plain", capacity, true), (5, capacity, allocation_block(capacity)));
    }

    #[test]
    fn geojson_root_key_uses_scratch_retained_by_raw_values() {
        let key = format!("{}{}", "a".repeat(25), r"\n".repeat(12_776));
        let nested = format!("{}0{}", "[".repeat(18), "]".repeat(18));
        let text = format!(r#"{{"type":"Feature","geometry":null,"properties":{{}},"nested":{nested},"{key}":true}}"#);
        let (layer, _) = read_geojson_with_limit(&text, "key", 36 << 10).unwrap();
        assert_eq!(layer.features.len(), 1);

        let text = format!(r#"{{"type":"FeatureCollection","features":[{{"geometry":null,"ignored":{nested}}}],"{key}":true}}"#);
        let (layer, _) = read_geojson_with_limit(&text, "key", 36 << 10).unwrap();
        assert_eq!(layer.features.len(), 1);
    }

    #[test]
    fn geojson_repeated_features_member_keeps_the_last() {
        let text = r#"{"type":"FeatureCollection","features":[{"properties":{"discard":1},"geometry":null}],"features":null,"features":[{"properties":{"keep":2},"geometry":null}],"foreign":[1,2,3]}"#;
        let (layer, report) = read_geojson_with_limit(text, "fallback", 16 << 10).unwrap();
        assert!(
            report.messages.iter().any(
                |note| note.loss == Some(crate::loss::LossCode::DroppedFeature) && note.as_str().ends_with("dropped 1 earlier feature")
            )
        );
        assert_eq!(layer.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["keep"]);
        assert_eq!(layer.features.value(0, 0), &Value::Int(2));
    }

    #[test]
    fn geojson_repeated_features_member_shapes() {
        use crate::source::{FeatureSource, Request, geojson::GeoJsonSource};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("points.geojson");
        let first_array = r#"[{"geometry":null,"properties":{"id":1}},{"geometry":null,"properties":{"id":2}}]"#;
        let last_array = r#"[{"geometry":null,"properties":{"id":3}}]"#;
        let non_arrays = ["null", r#"{"geometry":null}"#, "true", "42", r#""text""#];
        for (first, dropped) in [(first_array, 2)].into_iter().chain(non_arrays.map(|member| (member, 0))) {
            for (last, kept) in [(last_array, 1)].into_iter().chain(non_arrays.map(|member| (member, 0))) {
                let text = format!(r#"{{"type":"FeatureCollection","features":{first},"features":{last}}}"#);
                let check_notes = |notes: &crate::loss::Notes| {
                    let expected = (dropped > 0).then(|| {
                        crate::loss::Note::loss(
                            crate::loss::LossCode::DroppedFeature,
                            format!("Repeated GeoJSON \"features\" member: dropped {dropped} earlier features"),
                        )
                    });
                    assert_eq!(notes.iter().cloned().collect::<Vec<_>>(), expected.into_iter().collect::<Vec<_>>(), "{text}");
                };

                for (ds, report) in [read_geojson(&text, "points").unwrap(), read_geojson_with_limit(&text, "points", 16 << 10).unwrap()] {
                    assert_eq!(ds.features.len(), kept, "{text}");
                    if kept != 0 {
                        assert_eq!(ds.features.value(0, 0), &Value::Int(3), "{text}");
                    }
                    check_notes(&report.messages);
                }

                std::fs::write(&path, &text).unwrap();
                for limit in [0, u64::MAX] {
                    let opened = GeoJsonSource::open_with(&path, "points", limit);
                    if first == first_array && last == last_array {
                        let source = opened.unwrap();
                        let batch = source.read(&Request::all()).unwrap();
                        assert_eq!(batch.features.len(), kept, "{text} with linked limit {limit}");
                        assert_eq!(batch.features[0].attrs, [Value::Int(3)], "{text} with linked limit {limit}");
                        check_notes(&source.info().notes);
                    } else {
                        assert!(
                            matches!(opened, Err(DataError::Format(message)) if message.contains("array of features")),
                            "{text} with linked limit {limit}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn geojson_reports_overwritten_and_unreadable_features_together() {
        use crate::source::{FeatureSource, geojson::GeoJsonSource};

        let text = r#"{"type":"FeatureCollection","features":[{},{}],"features":[{"geometry":{"type":"Invalid"}},{"geometry":null}]}"#;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("points.geojson");
        std::fs::write(&path, text).unwrap();

        let (_, eager) = read_path(&path).unwrap();
        let (_, paste) = read_geojson_with_limit(text, "points", 16 << 10).unwrap();
        let buffered = GeoJsonSource::open_with(&path, "points", 0).unwrap();
        let in_memory = GeoJsonSource::open_with(&path, "points", u64::MAX).unwrap();
        for notes in [&eager.messages, &paste.messages, &buffered.info().notes, &in_memory.info().notes] {
            let losses = notes.iter().filter(|note| note.loss == Some(crate::loss::LossCode::DroppedFeature));
            assert_eq!(
                losses.map(|note| note.as_str()).collect::<Vec<_>>(),
                ["Repeated GeoJSON \"features\" member: dropped 2 earlier features. 1 feature had unreadable geometry"]
            );
        }
    }

    #[test]
    fn geojson_reports_overwritten_features() {
        let clean = r#"{"type":"FeatureCollection","features":[{"geometry":null,"properties":{"id":3}}]}"#;
        let empty_then_populated = r#"{"type":"FeatureCollection","features":[],"features":[{"geometry":null,"properties":{"id":3}}]}"#;
        let duplicate =
            r#"{"type":"FeatureCollection","features":[{},{}],"features":[{}],"featur\u0065s":[{"geometry":null,"properties":{"id":3}}]}"#;
        for (text, lost) in [(clean, None), (empty_then_populated, None), (duplicate, Some(3))] {
            let (_, eager) = read_geojson(text, "points").unwrap();
            let (_, paste) = read_geojson_with_limit(text, "points", 16 << 10).unwrap();
            let bytes = text.as_bytes();
            let (from_bytes, browser) = read_bytes("points.geojson", bytes).unwrap();
            let zip = crate::zip::write(&[("points.geojson".into(), bytes.to_vec())]).unwrap();
            let (_, archive) = read_bytes("points.zip", &zip).unwrap();
            assert_eq!(from_bytes.features.len(), 1);
            assert_eq!(from_bytes.value(0, 0), &Value::Int(3));

            for report in [eager, paste, browser, archive] {
                if lost.is_none() {
                    assert!(report.messages.is_empty(), "{:?}", report.messages);
                }
                let expected = lost.map(|count| format!("Repeated GeoJSON \"features\" member: dropped {count} earlier features"));
                let notes = report.messages.iter().filter(|note| note.loss == Some(crate::loss::LossCode::DroppedFeature));
                assert_eq!(notes.map(|note| note.as_str()).collect::<Vec<_>>(), expected.as_deref().into_iter().collect::<Vec<_>>());
            }
        }
    }

    #[test]
    fn geojson_decode_budget_counts_long_significands() {
        let long = format!("0.{}", "1234567890".repeat(32));
        assert!(serde_json::from_str::<Json>(&long).unwrap().is_number());
        let limit = 192;
        assert!(check_geojson_limit(limit, json_decode_workspace(long.as_bytes()), None).is_err());
        assert!(check_geojson_limit(limit, json_decode_workspace(b"0.123456789"), None).is_ok());
    }

    #[test]
    fn geojson_direct_columns_match_the_two_pass_read_with_or_without_widening() {
        for (second, geometry) in [
            (r#"{"value":2}"#, "null"),
            (r#"{"later":true,"value":2.5}"#, "null"),
            (r#"{"later":true,"value":2.5}"#, r#"{"type":"Invalid"}"#),
        ] {
            let text = format!(
                r#"{{"type":"FeatureCollection","features":[{{"properties":{{"value":1}},"geometry":null}},{{"properties":{second},"geometry":{geometry}}}]}}"#
            );
            let (direct, direct_report) = read_geojson(&text, "schema").unwrap();
            let (two_pass, two_pass_report) = read_geojson_with_limit(&text, "schema", usize::MAX).unwrap();
            assert_eq!(direct.fields, two_pass.fields);
            assert_eq!(direct.features, two_pass.features);
            assert_eq!(direct_report.skipped, two_pass_report.skipped);
        }
    }

    #[test]
    fn geojson_cancel_does_not_start_the_fallback_read() {
        let text = r#"{"type":"FeatureCollection","features":[{"geometry":null},{"geometry":null}]}"#;
        // Cancel before the first feature of the scan, then before the first row of the two-pass read.
        for (budget, after) in [(None, 2), (Some(usize::MAX), 5)] {
            let probe = std::sync::Arc::new(crate::progress::tests::Counted { after_checks: Some(after), ..Default::default() });
            let _installed = crate::progress::install(Some(probe.clone()));
            assert!(matches!(read_geojson_budget(text, "cancelled", budget), Err(DataError::Cancelled)));
            assert_eq!(probe.checks.load(std::sync::atomic::Ordering::Relaxed), after + 1);
        }
    }

    #[test]
    fn geojson_review_boundary_charges_only_the_kept_features_array() {
        let features = vec![r#"{"geometry":null}"#; 600].join(",");
        let replaced = format!(r#"{{"type":"FeatureCollection","features":[{features}],"features":[]}}"#);
        let (ds, report) = read_geojson_with_limit(&replaced, "last array", 16 << 10).unwrap();
        assert!(ds.features.is_empty());
        assert!(report.messages.iter().any(
            |note| note.loss == Some(crate::loss::LossCode::DroppedFeature) && note.as_str().ends_with("dropped 600 earlier features")
        ));
        let kept = format!(r#"{{"type":"FeatureCollection","features":[{features}]}}"#);
        assert!(read_geojson_with_limit(&kept, "last array", 16 << 10).unwrap_err().to_string().contains("memory budget"));
    }

    #[test]
    fn geojson_keeps_the_syntax_error_when_the_malformed_tree_would_exceed_the_budget() {
        let text = format!(r#"{{"features":[{{"properties":{{"name":"{}"}}, bad }}]}}"#, "x".repeat(4096));
        let error = read_geojson_with_limit(&text, "malformed", 256).unwrap_err().to_string();
        assert!(error.contains("key must be a string"), "{error}");
    }

    #[test]
    fn geojson_nested_text_tries_an_exact_reservation_when_growth_does_not_fit() {
        let nested = serde_json::json!(["x".repeat(96)]);
        let expected = nested.to_string();
        let budget = allocation_block(expected.len());
        let check = |bytes| check_geojson_limit(budget, bytes, None);
        assert_eq!(geojson_nested_text(&nested, check).unwrap(), expected);
        assert!(geojson_nested_text(&nested, |bytes| check_geojson_limit(budget - 1, bytes, None)).is_err());
    }

    #[test]
    fn geojson_roundtrip() {
        let text = r#"{"type":"FeatureCollection","features":[
            {"type":"Feature","properties":{"name":"A","pop":5},"geometry":{"type":"Point","coordinates":[1,2]}},
            {"type":"Feature","properties":{"name":"B","pop":2.5},"geometry":{"type":"Point","coordinates":[3,4]}},
            {"type":"Feature","properties":{"name":"C"},"geometry":{"type":"Point","coordinates":["x",4]}}]}"#;
        let (ds, rep) = read_geojson(text, "t").unwrap();
        assert_eq!(ds.features.len(), 2);
        assert_eq!(rep.skipped, 1);
        assert_eq!(ds.fields[1].ty, FieldType::Double);
        assert_eq!(ds.geometry_type, GeometryType::Point);
        let back = read_geojson(&to_geojson(&ds).to_string(), "t").unwrap().0;
        assert_eq!(back.features.len(), 2);
        assert_eq!(back.value(1, 0), &Value::Text("B".into()));
    }

    #[test]
    fn geojson_writer_keeps_io_causes_and_cancellation() {
        #[derive(Debug)]
        struct Refused;
        impl std::fmt::Display for Refused {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("destination refused the write")
            }
        }
        impl std::error::Error for Refused {}
        struct FailsAfter {
            left: usize,
            cancelled: bool,
        }
        impl std::io::Write for FailsAfter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if self.left == 0 {
                    return Err(if self.cancelled {
                        std::io::Error::other(DataError::Cancelled)
                    } else {
                        std::io::Error::new(std::io::ErrorKind::StorageFull, Refused)
                    });
                }
                let n = self.left.min(bytes.len());
                self.left -= n;
                Ok(n)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut ds = Dataset::new("Points", GeometryType::Point, vec![Field::new("n", FieldType::Double)]);
        ds.push(Some(Geometry::Point(Coord::new(1.25, -2.5))), vec![Value::Float(14.3)]);
        let mut header = Vec::new();
        GeoJsonWriter::new(&mut header, &ds.name, &ds.fields).unwrap();
        // Fail inside the serialized name, then inside the serialized feature, past the header.
        for left in [br#"{"type":"FeatureCollection","name":"#.len() + 2, header.len() + 20] {
            for cancelled in [false, true] {
                let out = FailsAfter { left, cancelled };
                let error = GeoJsonWriter::new(out, &ds.name, &ds.fields).and_then(|mut w| w.write(&ds.features)).unwrap_err();
                if cancelled {
                    assert!(matches!(error, DataError::Cancelled), "at {left}: {error:?}");
                } else {
                    assert_eq!(error.code(), Some(crate::error::ErrorCode::StorageFull), "at {left}: {error:?}");
                    let DataError::Io(cause) = error else { panic!("the owned I/O cause was lost") };
                    assert_eq!(cause.kind(), std::io::ErrorKind::StorageFull);
                    assert_eq!(cause.to_string(), "destination refused the write");
                    assert!(cause.get_ref().unwrap().downcast_ref::<Refused>().is_some());
                }
            }
        }
    }

    /// The text of every geometry shape and value type: properties in the fields' order (#4196),
    /// sorted in a [`Json`] made of it, repeated names made distinct and non-finite numbers written as null.
    #[test]
    fn geojson_text_of_every_geometry_and_value_is_pinned() {
        let fields = ["z", "int", "float \"q\"", "text", "bool", "day", "when", "z"].map(|n| Field::new(n, FieldType::Text));
        let mut ds = Dataset::new("Shapes \"1\"\n", GeometryType::None, fields.to_vec());
        let c = Coord::new;
        let (a, b) = (c(1.5, -2.0), c(0.1 + 0.2, 1e-7));
        let ring = vec![c(0.0, 0.0), c(4.0, 0.0), c(4.0, 4.0), c(0.0, 0.0)];
        let hole = vec![c(1.0, 1.0), c(2.0, 1.0), c(1.0, 1.0)];
        let geometries = [
            None,
            Some(Geometry::Point(a)),
            Some(Geometry::Point(c(f64::NAN, f64::NEG_INFINITY))),
            Some(Geometry::MultiPoint(vec![])),
            Some(Geometry::MultiPoint(vec![a, b])),
            Some(Geometry::Line(vec![])),
            Some(Geometry::Line(vec![vec![]])),
            Some(Geometry::Line(vec![vec![c(-0.0, 1e300)]])),
            Some(Geometry::Line(vec![vec![a, b], vec![]])),
            Some(Geometry::Polygon(vec![])),
            Some(Geometry::Polygon(vec![vec![]])),
            Some(Geometry::Polygon(vec![vec![ring.clone(), hole.clone()]])),
            Some(Geometry::Polygon(vec![vec![ring, hole], vec![]])),
        ];
        let values = vec![
            Value::Text("first z".into()),
            Value::Int(i64::MIN),
            Value::Float(2.0),
            Value::Text("a\"b\\c\n\t\u{1}é€/".into()),
            Value::Bool(true),
            Value::Date(crate::date::Date::parse("2026-03-05").unwrap()),
            Value::DateTime(crate::date::DateTime::parse("2026-03-05T12:30:00.5+02:00").unwrap()),
            Value::Null,
        ];
        let others = [f64::NAN, f64::INFINITY, -0.0, 1e300, 5e-324].map(Value::Float);
        for (i, g) in geometries.into_iter().enumerate() {
            let mut row = values.clone();
            if let Some(v) = i.checked_sub(1).and_then(|i| others.get(i)) {
                row[2] = v.clone();
                row[7] = Value::Int(7);
            }
            ds.push(g, row);
        }
        let ring = "[[0.0,0.0],[4.0,0.0],[4.0,4.0],[0.0,0.0]],[[1.0,1.0],[2.0,1.0],[1.0,1.0]]";
        let geometries = [
            "null".to_string(),
            r#"{"coordinates":[1.5,-2.0],"type":"Point"}"#.into(),
            r#"{"coordinates":[null,null],"type":"Point"}"#.into(),
            r#"{"coordinates":[],"type":"MultiPoint"}"#.into(),
            r#"{"coordinates":[[1.5,-2.0],[0.30000000000000004,1e-7]],"type":"MultiPoint"}"#.into(),
            r#"{"coordinates":[],"type":"MultiLineString"}"#.into(),
            r#"{"coordinates":[],"type":"LineString"}"#.into(),
            r#"{"coordinates":[[-0.0,1e+300]],"type":"LineString"}"#.into(),
            r#"{"coordinates":[[[1.5,-2.0],[0.30000000000000004,1e-7]],[]],"type":"MultiLineString"}"#.into(),
            r#"{"coordinates":[],"type":"MultiPolygon"}"#.into(),
            r#"{"coordinates":[],"type":"Polygon"}"#.into(),
            format!(r#"{{"coordinates":[{ring}],"type":"Polygon"}}"#),
            format!(r#"{{"coordinates":[[{ring}],[]],"type":"MultiPolygon"}}"#),
        ];
        let numbers = ["2.0", "null", "null", "-0.0", "1e+300", "5e-324"];
        let features = |sorted: bool| {
            let features: Vec<String> = geometries
                .iter()
                .enumerate()
                .map(|(i, g)| {
                    let float = numbers.get(i).unwrap_or(&"2.0");
                    let z_1 = if (1..=5).contains(&i) { "7" } else { "null" };
                    let id = ds.features[i].id;
                    let (text, when) = (r#""a\"b\\c\n\t\u0001é€/""#, r#""2026-03-05T12:30:00.500+02:00""#);
                    let properties = if sorted {
                        format!(
                            r#"{{"bool":true,"day":"2026-03-05","float \"q\"":{float},"int":-9223372036854775808,"text":{text},"when":{when},"z":"first z","z_1":{z_1}}}"#
                        )
                    } else {
                        format!(
                            r#"{{"z":"first z","int":-9223372036854775808,"float \"q\"":{float},"text":{text},"bool":true,"day":"2026-03-05","when":{when},"z_1":{z_1}}}"#
                        )
                    };
                    format!(r#"{{"geometry":{g},"id":{id},"properties":{properties},"type":"Feature"}}"#)
                })
                .collect();
            format!("[{}]", features.join(","))
        };
        let expected = format!(r#"{{"type":"FeatureCollection","name":"Shapes \"1\"\n","features":{}}}"#, features(false));
        assert_eq!(to_geojson_text(&ds).unwrap(), expected);
        assert_eq!(to_geojson(&ds)["features"].to_string(), features(true));
    }

    #[test]
    fn geojson_collection_never_exports_only_a_member() {
        let point = json!({"type":"Point", "coordinates":[1,2]});
        let polygon = json!({"type":"Polygon", "coordinates":[[[0,0],[4,0],[4,4],[0,0]]]});
        let collection = json!({"type":"GeometryCollection", "geometries":[point, polygon]});
        let nested = json!({"type":"GeometryCollection", "geometries":[collection]});
        for geometry in [collection, nested] {
            let feature = json!({"type":"Feature", "properties":{}, "geometry":geometry});
            let fc = json!({"type":"FeatureCollection", "features":[feature]});
            for root in [&geometry, &feature, &fc] {
                let (ds, report) = read_geojson(&root.to_string(), "collection").unwrap();
                assert!(ds.features.is_empty(), "must not retain a partial collection: {root}");
                assert_eq!(report.skipped, 1);
                assert_eq!(report.messages.texts().collect::<Vec<_>>(), ["1 features had unreadable geometry"]);
                assert_eq!(report.messages[0].loss, Some(crate::loss::LossCode::DroppedFeature));
                assert!(to_geojson(&ds)["features"].as_array().unwrap().is_empty());
            }
        }
    }

    #[test]
    fn geojson_single_member_collection_is_lossless_and_quiet() {
        let geometry = json!({"type":"GeometryCollection", "geometries":[
            {"type":"GeometryCollection", "geometries":[{"type":"Point", "coordinates":[1,2]}]}
        ]});
        let (ds, report) = read_geojson(&geometry.to_string(), "single").unwrap();
        assert_eq!(ds.features.len(), 1);
        assert_eq!(ds.features[0].geometry, Some(Geometry::Point(Coord::new(1.0, 2.0))));
        assert_eq!(report.skipped, 0);
        assert!(report.messages.is_empty());
    }

    #[test]
    fn geojson_null_first_keeps_numeric_type() {
        let text = r#"{"type":"FeatureCollection","features":[
            {"type":"Feature","properties":{"v":null,"n":null},"geometry":null},
            {"type":"Feature","properties":{"v":1,"n":null},"geometry":null},
            {"type":"Feature","properties":{"v":2.5},"geometry":null}]}"#;
        let (ds, _) = read_geojson(text, "t").unwrap();
        let (v, n) = (ds.field_index("v").unwrap(), ds.field_index("n").unwrap());
        assert_eq!(ds.fields[v].ty, FieldType::Double);
        assert_eq!(ds.fields[n].ty, FieldType::Text, "all-null columns are Text");
        assert_eq!(ds.value(1, v), &Value::Float(1.0));
    }

    #[test]
    fn write_atomic_replaces_and_cleans_up() {
        let dir = std::env::temp_dir().join(format!("rustgis-atomic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("out.txt");
        write_atomic(&p, b"one").unwrap();
        write_atomic(&p, b"two").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"two");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temp files left behind");
        assert!(write_atomic(Path::new("/"), b"x").is_err());
        // Written as it goes: a failure part way leaves the file as it was, and no temp file.
        let failed = write_atomic_with(&p, |w| {
            w.write_all(b"half")?;
            Err::<(), _>(std::io::Error::other("stopped"))
        });
        assert!(failed.is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"two");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temp files left behind");
        write_atomic_with(&p, |w| w.write_all(b"th").and_then(|()| w.write_all(b"ree"))).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"three");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn read_bytes_dispatches_by_extension() {
        let (ds, _) = read_bytes("pts.CSV", b"lon,lat\n1,2\n").unwrap();
        assert_eq!(ds.geometry_type, GeometryType::Point);
        assert!(read_bytes("x.shp", b"").is_err());
        assert!(read_bytes("x.geojson", &[0xff, 0xfe]).is_err());
    }

    /// Projected x/y columns with a coordinate system, other separators, WKT and EWKT columns, and
    /// the notes when something can't be placed.
    #[test]
    fn delimited_text_options() {
        use crate::raster::Crs;
        assert_eq!(sniff_delimiter("a;b;c\n1;2;3"), b';');
        assert_eq!(sniff_delimiter("a\tb\n"), b'\t');
        assert_eq!(sniff_delimiter("\"a;b\",c\n"), b',');
        assert_eq!(sniff_delimiter("one\n"), b',');
        // A semicolon in a one-column file's heading doesn't split it once rows show the shape.
        assert_eq!(sniff_delimiter("Name; Surname,id\nAda Lovelace,1\nAlan Turing,2\n"), b',');
        assert_eq!(sniff_delimiter("a;b,c\n1;2,3\n"), b',', "a tie keeps the comma");
        assert_eq!(sniff_delimiter("x;y\n1,5;2\n3,5;4\n"), b';', "decimal commas");
        // Central Park in New York State Plane (US feet), semicolon-separated, columns named.
        let text = "id;E;N\n1;992000;220000\n2;x;1\n";
        let opts =
            CsvOptions { x: Some("e".into()), y: Some("N".into()), crs: Some(Crs::parse("EPSG:2263").unwrap()), ..CsvOptions::default() };
        let (ds, rep) = read_csv_with(text, "t", &opts).unwrap();
        assert_eq!(ds.geometry_type, GeometryType::Point);
        // Held in the file's system; placed in longitude/latitude.
        assert_eq!(ds.held_in, Crs::parse("EPSG:2263").unwrap());
        let ds = ds.in_lonlat().unwrap().into_owned();
        let Some(Geometry::Point(c)) = &ds.features[0].geometry else { panic!() };
        assert!((c.x + 73.96).abs() < 0.05 && (c.y - 40.78).abs() < 0.05, "{c:?}");
        assert_eq!(rep.messages.texts().collect::<Vec<_>>(), ["1 rows had no usable coordinates"]);
        // Without the coordinate system, the points are said to be out of place.
        let (_, rep) = read_csv_with(text, "t", &CsvOptions { crs: None, ..opts.clone() }).unwrap();
        assert!(rep.messages.iter().any(|m| m.contains("\"crs\"")), "{:?}", rep.messages);
        assert!(read_csv_with(text, "t", &CsvOptions { x: Some("nope".into()), ..opts.clone() }).is_err());
        assert!(read_csv_with(text, "t", &CsvOptions { y: None, ..opts.clone() }).is_err(), "x without y");
        assert!(read_csv_with(text, "t", &CsvOptions { wkt: Some("id".into()), ..opts }).is_err(), "x/y and WKT");
        // A longitude without a latitude doesn't pair with a northing.
        let (ds, _) = read_csv("lon,northing\n1,2\n", "t").unwrap();
        assert_eq!(ds.geometry_type, GeometryType::None);
        // Easting/northing found by name in a tab-separated file.
        let (ds, _) = read_csv("name\teasting\tnorthing\nA\t500000\t4649776\n", "t").unwrap();
        assert_eq!(ds.geometry_type, GeometryType::Point);
        // A WKT column found by name: it is the geometry, not a field; EWKT's SRID places it.
        let text = "name,geometry\nA,\"SRID=32633;LINESTRING (500000 4649776, 500100 4649876)\"\nB,\"SRID=32633;LINESTRING Z (500000 4649776 3, 500200 4649776 4)\"\nC,POINT (1 2)\nD,\nE,nonsense(\n";
        let (ds, rep) = read_csv(text, "t").unwrap();
        assert_eq!(ds.geometry_type, GeometryType::Polyline);
        assert_eq!(ds.fields.len(), 1);
        let e = ds.in_lonlat().unwrap().features[0].geometry.as_ref().unwrap().extent();
        assert!((e.min_x - 15.0).abs() < 0.01 && (e.min_y - 42.0).abs() < 0.05, "{e:?}");
        assert!(ds.features[3].geometry.is_none());
        assert_eq!(
            rep.messages,
            [
                crate::loss::Note::loss(crate::loss::LossCode::DroppedZm, crate::zm_note(Some(1))),
                crate::loss::Note::loss(crate::loss::LossCode::DroppedGeometry, "1 rows had geometry that isn't readable WKT"),
                "1 rows have another kind of geometry than the layer's polyline".into()
            ]
        );
        // A named WKT column with a given system.
        let opts = CsvOptions { wkt: Some("g".into()), crs: Some(Crs::WebMercator), ..CsvOptions::default() };
        let (ds, _) =
            read_csv_with("g|v\nPOLYGON ((0 0, 1000 0, 1000 1000, 0 0))|1\n", "t", &CsvOptions { delimiter: Some(b'|'), ..opts }).unwrap();
        assert_eq!(ds.geometry_type, GeometryType::Polygon);
        assert_eq!(ds.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["v"]);
    }

    /// `wkt_geom` is the WKT column's name in features copied as text from QGIS, and in files made from them (#5012).
    #[test]
    fn a_wkt_geom_column_places_the_features() {
        use crate::raster::Crs;
        // As data.gov.tw publishes it (dataset 73231): a byte-order mark, CRLF and TWD97 / TM2 metres.
        let text = "\u{feff}wkt_geom,MARKID\r\nPoint (305701.83600000012665987 2773003.04199999943375587),A0000011326\r\n";
        let crs = Crs::parse("EPSG:3826").unwrap();
        assert_eq!(csv_columns(text, None, Some(crs)).unwrap().wkt.as_deref(), Some("wkt_geom"));
        let (ds, rep) = read_csv_with(text, "t", &CsvOptions { crs: Some(crs), ..CsvOptions::default() }).unwrap();
        assert!(rep.messages.is_empty(), "{:?}", rep.messages);
        assert_eq!(ds.geometry_type, GeometryType::Point);
        assert_eq!(ds.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["MARKID"]);
        let ds = ds.in_lonlat().unwrap().into_owned();
        let Some(Geometry::Point(c)) = &ds.features[0].geometry else { panic!() };
        assert!((c.x - 121.552113).abs() < 1e-6 && (c.y - 25.064208).abs() < 1e-6, "{c:?}");
        // Tab-separated, as the clipboard holds it.
        let (ds, _) = read_csv("wkt_geom\tid\nPoint (5 6)\t9\n", "t").unwrap();
        assert_eq!(ds.geometry_type, GeometryType::Point);
        // The name alone isn't enough: other text stays a field of a table.
        let (ds, _) = read_csv("wkt_geom,id\nsee the map,9\n", "t").unwrap();
        assert_eq!((ds.geometry_type, ds.fields.len()), (GeometryType::None, 2));
    }

    /// Counts affected input values once, even when loss happens at several nesting levels.
    #[test]
    fn wkt_collection_losses_are_said_without_changing_retained_data() {
        let values = [
            "GEOMETRYCOLLECTION(POINT(1 2),POINT(3 4),POINT(5 6))",
            "GEOMETRYCOLLECTION(GEOMETRYCOLLECTION(POINT(1 2),POINT(3 4)),POINT(5 6))",
            "GEOMETRYCOLLECTION(POINT EMPTY,GEOMETRYCOLLECTION(POINT(1 2),POINT EMPTY))",
            "GEOMETRYCOLLECTION EMPTY",
            "GEOMETRYCOLLECTION(POINT EMPTY,GEOMETRYCOLLECTION EMPTY)",
            "GEOMETRYCOLLECTION(POINT(1 2))",
        ];
        let mut csv = String::from("wkt,id\n");
        for (i, value) in values.iter().enumerate() {
            csv.push_str(&format!("\"SRID=4326;{value}\",{i}\n"));
        }
        let (ds, report) = read_csv(&csv, "collections").unwrap();
        assert_eq!(report.skipped, 0);
        assert_eq!(
            report.messages.texts().collect::<Vec<_>>(),
            ["2 WKT values in 'wkt' lost later non-empty geometry-collection members; only the first non-empty member is kept"]
        );
        assert_eq!(ds.held_in, crate::raster::Crs::LonLat);
        assert!(!ds.zm_dropped);
        for (i, row) in ds.features.iter().enumerate() {
            assert_eq!(row.attrs, [Value::Int(i as i64)]);
            assert_eq!(row.geometry, if matches!(i, 3 | 4) { None } else { Some(Geometry::Point(Coord::new(1.0, 2.0))) });
        }
        for value in &values[2..] {
            let (_, report) = read_csv(&format!("wkt,id\n\"{value}\",7\n"), "clean").unwrap();
            assert!(report.messages.is_empty(), "{value}: {report:?}");
        }
        let (ds, report) = read_csv("wkt,id\n\"SRID=4326;GEOMETRYCOLLECTION(POINT M(1 2 3),POINT Z(3 4 5))\",7\n", "dimensions").unwrap();
        assert_eq!(ds.features[0].geometry, Some(Geometry::Point(Coord::new(1.0, 2.0))));
        assert_eq!(ds.features[0].attrs, [Value::Int(7)]);
        assert!(ds.zm_dropped);
        assert_eq!(
            report.messages,
            [
                crate::loss::Note::loss(crate::loss::LossCode::DroppedZm, crate::zm_note(Some(1))),
                crate::loss::Note::loss(
                    crate::loss::LossCode::DroppedGeometry,
                    "1 WKT value in 'wkt' lost later non-empty geometry-collection members; only the first non-empty member is kept"
                )
            ]
        );
    }

    /// Heights are counted as [`geometry_from_geojson`] reads the geometry: by its type's positions,
    /// through collections of one member at any depth without recursing, none in one it refuses.
    #[test]
    fn heights_counted_as_the_geometry_is_read() {
        let polygons = json!({"type": "MultiPolygon", "coordinates": [[[[0, 0, 1], [1, 0], [1, 1, null, 2], [0, 0, 1]]], [[[5, 5, 3], [6, 5], [6, 6], [5, 5]]]]});
        assert_eq!(geojson_zm_positions(&polygons), 4);
        assert_eq!(geojson_zm_positions(&json!({"type": "Point", "coordinates": [1, 2, null]})), 0);
        let two = json!({"type": "GeometryCollection", "geometries": [polygons.clone(), polygons.clone()]});
        assert_eq!(geojson_zm_positions(&two), 0);
        // Deeper than any stack would hold were each level a call, as a caller's own JSON value may be.
        let mut g = json!({"type": "Point", "coordinates": [1, 2, 3]});
        for _ in 0..200_000 {
            let mut wrap = Map::new();
            wrap.insert("type".into(), "GeometryCollection".into());
            wrap.insert("geometries".into(), Json::Array(vec![g]));
            g = Json::Object(wrap);
        }
        assert_eq!(geojson_zm_positions(&g), 1);
        assert!(geometry_from_geojson(&g).is_some());
        // Its drop recurses as deep (serde_json's own), which this test isn't about.
        std::mem::forget(g);
    }

    /// Z and M values RustGIS doesn't keep are said when read, whole or in place, and the mark
    /// that exports will lack them survives a project save; 2D data says nothing.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn dropped_z_and_m_values_are_said() {
        use crate::source::FeatureSource;
        use shapefile::dbase::{Record, TableWriterBuilder};
        let said = |r: &ReadReport| r.messages.iter().any(|m| m.contains("Z or M values"));
        let dir = tempfile::tempdir().unwrap();
        let shp = |name: &str, z: bool| {
            let path = dir.path().join(name);
            let mut w = shapefile::Writer::from_path(&path, TableWriterBuilder::new()).unwrap();
            if z {
                w.write_shape_and_record(&shapefile::PointZ::new(1.0, 2.0, 30.0, 0.0), &Record::default()).unwrap();
            } else {
                w.write_shape_and_record(&shapefile::Point::new(1.0, 2.0), &Record::default()).unwrap();
            }
            path
        };
        let (wells, flat) = (shp("wells.shp", true), shp("flat.shp", false));
        let (ds, rep) = read_path(&wells).unwrap();
        assert!(ds.zm_dropped && rep.messages.says(&crate::zm_note(Some(1))), "{:?}", rep.messages);
        assert_eq!(ds.features[0].geometry, Some(Geometry::Point(Coord::new(1.0, 2.0))));
        let (ds, rep) = read_path(&flat).unwrap();
        assert!(!ds.zm_dropped && !said(&rep));
        let src = crate::source::shp::ShpSource::open_path(&wells, "wells").unwrap();
        assert!(src.info().zm_dropped);
        let (ds, rep) = crate::source::materialize(&src).unwrap();
        assert!(ds.zm_dropped && rep.messages.iter().any(|m| m.ends_with(&crate::zm_note(Some(1)))), "{:?}", rep.messages);
        assert!(!crate::source::shp::ShpSource::open_path(&flat, "flat").unwrap().info().zm_dropped);
        // A source declaring Z or M but holding no features (an empty PointZ file) loses nothing.
        let mut empty = crate::source::shp::ShpSource::open_path(&flat, "flat").unwrap().info().clone();
        empty.drop_zm(Some(0));
        assert!(!empty.zm_dropped && !empty.notes.iter().any(|n| n.contains("Z or M")));
        // The same through a real zero-record PointZ file, built from the wells' headers (the
        // exporter refuses an empty layer).
        let none = dir.path().join("none.shp");
        for ext in ["shp", "shx"] {
            let mut header = std::fs::read(wells.with_extension(ext)).unwrap();
            header.truncate(100);
            header[24..28].copy_from_slice(&50i32.to_be_bytes());
            std::fs::write(none.with_extension(ext), header).unwrap();
        }
        let mut header = std::fs::read(wells.with_extension("dbf")).unwrap();
        let len = u16::from_le_bytes([header[8], header[9]]) as usize;
        header.truncate(len);
        header[4..8].copy_from_slice(&0u32.to_le_bytes());
        header.push(0x1a);
        std::fs::write(none.with_extension("dbf"), header).unwrap();
        assert!(!crate::source::shp::ShpSource::open_path(&none, "none").unwrap().info().zm_dropped);
        let (ds, rep) = read_path(&none).unwrap();
        assert!(!ds.zm_dropped && !said(&rep), "{:?}", rep.messages);

        // GeoJSON: a third position value, whole or in place, in a collection's member too.
        let doc = |pos: &str| {
            format!(
                r#"{{"type":"FeatureCollection","features":[{{"type":"Feature","properties":{{}},"geometry":{{"type":"GeometryCollection","geometries":[{{"type":"LineString","coordinates":[{pos},[3,4]]}}]}}}}]}}"#
            )
        };
        let (ds, rep) = read_geojson(&doc("[1,2,9]"), "track").unwrap();
        assert!(ds.zm_dropped && said(&rep));
        let (ds, rep) = read_geojson(&doc("[1,2]"), "track").unwrap();
        assert!(!ds.zm_dropped && !said(&rep));
        let path = dir.path().join("track.geojson");
        std::fs::write(&path, doc("[1,2,9]")).unwrap();
        assert!(crate::source::geojson::GeoJsonSource::open_path(&path, "track").unwrap().info().zm_dropped);
        // A height past the first position counts; one only in a geometry that isn't read doesn't.
        let line = r#"{"type":"Feature","properties":{},"geometry":{"type":"LineString","coordinates":[[1,2],[3,4,5]]}}"#;
        assert!(read_geojson(line, "line").unwrap().0.zm_dropped);
        // A `null` third value isn't a height, but a measure after it counts.
        let null_z = r#"{"type":"Feature","properties":{},"geometry":{"type":"LineString","coordinates":[[1,2,null],[3,4]]}}"#;
        assert!(!read_geojson(null_z, "line").unwrap().0.zm_dropped);
        let null_z_m = r#"{"type":"Feature","properties":{},"geometry":{"type":"LineString","coordinates":[[1,2,null,7],[3,4]]}}"#;
        assert!(read_geojson(null_z_m, "line").unwrap().0.zm_dropped);
        // A stray `geometries` on another type isn't read, so its heights don't count.
        let stray = r#"{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2],"geometries":[{"type":"Point","coordinates":[1,2,3]}]}}"#;
        assert!(!read_geojson(stray, "pt").unwrap().0.zm_dropped);
        // A rejected collection loses the whole feature, not just its heights.
        let mixed = r#"{"type":"Feature","properties":{},"geometry":{"type":"GeometryCollection","geometries":[{"type":"LineString","coordinates":[[1,2],[3,4]]},{"type":"Point","coordinates":[5,6,7]}]}}"#;
        let (ds, rep) = read_geojson(mixed, "mixed").unwrap();
        assert!(ds.features.is_empty() && !ds.zm_dropped && !said(&rep));
        assert_eq!(rep.skipped, 1);
        assert_eq!(rep.messages.texts().collect::<Vec<_>>(), ["1 features had unreadable geometry"]);
        let curve = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Curve","coordinates":[[1,2,3]]}},{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
        let (ds, rep) = read_geojson(curve, "curve").unwrap();
        assert!(!ds.zm_dropped && !said(&rep) && rep.skipped == 1, "{rep:?}");
        std::fs::write(&path, curve).unwrap();
        assert!(!crate::source::geojson::GeoJsonSource::open_path(&path, "curve").unwrap().info().zm_dropped);

        // KML marks each kind's layer by its own altitudes: a 3D point beside a flat polygon.
        let kml = r#"<kml><Placemark><MultiGeometry><Point><coordinates>1,2,30</coordinates></Point><Polygon><outerBoundaryIs><LinearRing><coordinates>0,0 1,0 1,1 0,0</coordinates></LinearRing></outerBoundaryIs></Polygon></MultiGeometry></Placemark></kml>"#;
        let layers = crate::kml::read("site.kml", kml.as_bytes()).unwrap();
        let marked: Vec<bool> = layers.iter().map(|l| l.dataset.zm_dropped).collect();
        assert_eq!(marked, [true, false]);
        // A point keeps its first tuple, and only that tuple's altitude counts.
        let kml = r#"<kml><Placemark><Point><coordinates>1,2 3,4,30</coordinates></Point></Placemark></kml>"#;
        assert!(!crate::kml::read("pt.kml", kml.as_bytes()).unwrap()[0].dataset.zm_dropped);
        // A one-point line or track (left out) doesn't mark the line kept beside it.
        let kml = r#"<kml xmlns:gx="http://www.google.com/kml/ext/2.2"><Placemark><MultiGeometry><LineString><coordinates>1,2,30</coordinates></LineString><gx:Track><gx:coord>1 2 30</gx:coord></gx:Track><LineString><coordinates>0,0 1,1</coordinates></LineString></MultiGeometry></Placemark></kml>"#;
        let layers = crate::kml::read("site.kml", kml.as_bytes()).unwrap();
        assert!(!layers[0].dataset.zm_dropped);

        // A WKT column with Z.
        let (ds, rep) = read_csv("wkt,n\n\"POINT Z (1 2 3)\",1\n", "pts").unwrap();
        assert!(ds.zm_dropped && said(&rep));

        // Exporting several marked layers together says it once, counting and naming them.
        let mut other = ds.clone();
        other.name = "wells".into();
        let flat = Dataset::new("roads", GeometryType::Polyline, vec![]);
        assert_eq!(
            crate::zm_export_note([&ds, &flat, &other], "site.zip"),
            Some(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedZm,
                "site.zip: its geometry lacks the Z or M values of 2 layers (pts, wells) that were dropped when they were read"
            ))
        );
        assert_eq!(crate::zm_export_note([&flat], "roads.zip"), None);

        // Saved and opened again, the mark stays; an unmarked dataset doesn't write it.
        let back: Dataset = serde_json::from_value(serde_json::to_value(&ds).unwrap()).unwrap();
        assert!(back.zm_dropped);
        assert!(serde_json::to_value(Dataset::new("x", GeometryType::Point, vec![])).unwrap().get("zm_dropped").is_none());
    }

    /// An export says when a layer's positions are approximate (its datum had no shift to WGS 84)
    /// unless it is written back in its own system, and when its coordinates aren't longitude/
    /// latitude; once per kind, counting layers. Clean layers give no notice.
    #[test]
    fn exports_say_when_positions_are_approximate_or_not_longitude_latitude() {
        let ext = |ds: &Dataset| ds.extent();
        // A CSV of projected coordinates without its "crs" is read as they are, with a notice.
        let (utm, rep) = read_csv("id,x,y\n1,500000,3800000\n", "utm").unwrap();
        assert!(rep.messages.iter().any(|m| m.contains("aren't longitude/latitude")));
        let (lonlat, rep) = read_csv("id,x,y\n1,-89.9,35.1\n", "lonlat").unwrap();
        assert!(rep.messages.is_empty(), "{:?}", rep.messages);
        assert_eq!(
            crate::export_notes([(&utm, ext(&utm)), (&lonlat, ext(&lonlat))], "out.geojson", Crs::LonLat),
            // Told by the extent alone: said without a code.
            [
                "out.geojson: the coordinates of utm aren't longitude/latitude, so they're out of place: define its projection and export again"
            ]
        );
        assert!(crate::export_notes([(&lonlat, ext(&lonlat))], "out.geojson", Crs::LonLat).is_empty());

        // A datum no one knows a shift of (NAD 27's ellipsoid under a local name; NAD 27 itself is
        // transformed by its name, as PROJ 9.8.1 does), as its WKT is kept with the layer and
        // saved with the project.
        let wkt = r#"PROJCS["NAD_1927_UTM_Zone_16N",GEOGCS["GCS_Local",DATUM["D_Local_Survey",SPHEROID["Clarke_1866",6378206.4,294.9786982]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["False_Easting",500000.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",-87.0],PARAMETER["Scale_Factor",0.9996],PARAMETER["Latitude_Of_Origin",0.0],UNIT["Meter",1.0]]"#;
        let (nad27, note) = crate::raster::wkt::read_wkt(wkt).unwrap();
        assert!(note.is_some());
        let mut parcels = lonlat.clone();
        parcels.name = "parcels".into();
        parcels.crs = Some(nad27);
        let saved: Dataset = serde_json::from_value(serde_json::to_value(&parcels).unwrap()).unwrap();
        assert_eq!(
            crate::export_notes([(&saved, ext(&saved))], "parcels.geojson", Crs::LonLat),
            [crate::loss::Note::loss(
                crate::loss::LossCode::ApproximatedDatum,
                format!(
                    "parcels.geojson: the positions of parcels are approximate, possibly a few hundred metres off: its coordinate system ({}) has no shift to WGS 84",
                    nad27.label()
                )
            )]
        );
        // Written back in NAD 27, the positions come back as they were read.
        assert!(crate::export_notes([(&saved, ext(&saved))], "parcels.shp", nad27).is_empty());
        // Several layers: one notice, counting them; a layer with its shift says nothing.
        let mut roads = parcels.clone();
        roads.name = "roads".into();
        let mut shifted = lonlat.clone();
        shifted.crs = Some(Crs::Epsg(26716));
        assert_eq!(
            crate::export_notes([&parcels, &roads, &shifted].map(|ds| (ds, ext(ds))), "map.json", Crs::LonLat),
            [crate::loss::Note::loss(
                crate::loss::LossCode::ApproximatedDatum,
                "map.json: the positions of 2 layers (parcels, roads) are approximate, possibly a few hundred metres off: their coordinate systems have no shift to WGS 84"
            )]
        );
    }

    /// An export in Web Mercator writes a latitude beyond 85.05°, an infinite one too, at 85.05°,
    /// where Web Mercator ends, and says how many vertices it moved; for a streamed layer, its
    /// source's extent tells. Within 85.05°, or in another system, nothing is said of it.
    #[test]
    fn a_web_mercator_export_says_what_it_writes_at_85_degrees() {
        use rustgis_geom::{Extent, MAX_LAT, lonlat_to_merc, merc_to_lonlat};
        let c = Coord::new;
        let ext = |ds: &Dataset| ds.extent();
        let layer = |name: &str, points: &[Coord]| {
            let mut ds = Dataset::new(name, GeometryType::Point, vec![]);
            for p in points {
                ds.push(Some(Geometry::Point(*p)), vec![]);
            }
            ds
        };
        let polar = layer("polar", &[c(10.0, 89.0), c(20.0, -90.0), c(30.0, 60.0), c(40.0, f64::INFINITY)]);
        // What the export writes: each latitude beyond at 85.05°.
        let merc = project(&polar, Crs::WebMercator).unwrap();
        let written: Vec<Coord> = merc
            .features
            .iter()
            .filter_map(|f| match f.geometry {
                Some(Geometry::Point(p)) => Some(merc_to_lonlat(p)),
                _ => None,
            })
            .collect();
        assert_eq!(written.len(), 4);
        for (w, lat) in written.iter().zip([MAX_LAT, -MAX_LAT, 60.0, MAX_LAT]) {
            assert!((w.y - lat).abs() < 1e-9, "{w:?}");
        }
        assert_eq!(merc.features[0].geometry, Some(Geometry::Point(lonlat_to_merc(c(10.0, MAX_LAT)))));
        assert_eq!(
            crate::export_notes([(&polar, ext(&polar))], "polar.shp", Crs::WebMercator),
            [crate::loss::Note::loss(
                crate::loss::LossCode::ChangedPosition,
                "polar.shp: 3 vertices of polar are beyond 85.05° north or south, and written at 85.05°, where Web Mercator ends"
            )]
        );
        // In another system, or within 85.05°: nothing.
        for crs in [Crs::LonLat, Crs::Epsg(32631)] {
            assert!(crate::export_notes([(&polar, ext(&polar))], "polar.shp", crs).is_empty(), "{crs:?}");
        }
        let within = layer("within", &[c(30.0, 60.0), c(0.0, -MAX_LAT)]);
        assert!(crate::export_notes([(&within, ext(&within))], "within.shp", Crs::WebMercator).is_empty());
        // One vertex; and several layers in one notice, counting the vertices of all.
        let one = layer("one", &[c(0.0, 86.0)]);
        assert_eq!(
            crate::export_notes([(&one, ext(&one))], "one.gpkg", Crs::WebMercator),
            [crate::loss::Note::loss(
                crate::loss::LossCode::ChangedPosition,
                "one.gpkg: 1 vertex of one is beyond 85.05° north or south, and written at 85.05°, where Web Mercator ends"
            )]
        );
        assert_eq!(
            crate::export_notes([(&polar, ext(&polar)), (&within, ext(&within)), (&one, ext(&one))], "map.gpkg", Crs::WebMercator),
            [crate::loss::Note::loss(
                crate::loss::LossCode::ChangedPosition,
                "map.gpkg: 4 vertices of 2 layers (polar, one) are beyond 85.05° north or south, and written at 85.05°, where Web Mercator ends"
            )]
        );
        // A streamed layer's features are only those in view: its source's extent tells, without
        // a count, and only that it reaches beyond, as a source can declare a wider one than its
        // data's.
        let mut window = layer("tiles", &[c(0.0, 0.0)]);
        window.windowed = true;
        assert_eq!(
            crate::export_notes([(&window, Extent::new(-180.0, -90.0, 180.0, 84.0))], "tiles.gpkg", Crs::WebMercator),
            [
                "tiles.gpkg: the extent of tiles reaches beyond 85.05° north or south, and what lies beyond is written at 85.05°, where Web Mercator ends"
            ]
        );
        assert!(crate::export_notes([(&window, Extent::new(-180.0, -80.0, 180.0, 84.0))], "tiles.gpkg", Crs::WebMercator).is_empty());
        // A layer counted and a window told by its extent: one notice, saying both.
        assert_eq!(
            crate::export_notes([(&polar, ext(&polar)), (&window, Extent::new(-180.0, -90.0, 180.0, 84.0))], "map.gpkg", Crs::WebMercator),
            [crate::loss::Note::loss(
                crate::loss::LossCode::ChangedPosition,
                "map.gpkg: 3 vertices of polar are beyond 85.05° north or south, and written at 85.05°; the extent of tiles reaches beyond 85.05° north or south, and what lies beyond is written at 85.05°, where Web Mercator ends"
            )]
        );
        // A layer without features that isn't a window (a raster layer's, or a streamed layer's
        // written a chunk at a time, whose export counts as it writes) has no extent tell.
        let empty = Dataset::new("empty", GeometryType::Point, vec![]);
        assert!(crate::export_notes([(&empty, Extent::new(-180.0, -90.0, 180.0, 90.0))], "empty.gpkg", Crs::WebMercator).is_empty());
        // A Shapefile holds only geometry of the layer's kind, and of it only parts it can draw:
        // the vertices it leaves out aren't counted, though a GeoPackage holds them. Of the lines,
        // the 2 vertices of the first are written, not the one-vertex part or the point. Of the
        // polygons, the 4 of the first one's three-vertex hole, not its two-vertex one, nor the
        // second polygon, whose outer ring has 2 vertices, with its hole.
        let mut lines = Dataset::new("lines", GeometryType::Polyline, vec![]);
        lines.push(Some(Geometry::Line(vec![vec![c(0.0, 88.0), c(10.0, 88.0)]])), vec![]);
        lines.push(Some(Geometry::Line(vec![vec![c(0.0, 89.0)], vec![c(0.0, 0.0), c(1.0, 0.0)]])), vec![]);
        lines.push(Some(Geometry::Point(c(5.0, 89.0))), vec![]);
        let mut polys = Dataset::new("polys", GeometryType::Polygon, vec![]);
        let ring = |r: &[(f64, f64)]| r.iter().map(|&(x, y)| c(x, y)).collect::<Vec<_>>();
        polys.push(
            Some(Geometry::Polygon(vec![vec![
                ring(&[(0.0, 0.0), (0.0, 10.0), (10.0, 10.0), (0.0, 0.0)]),
                ring(&[(1.0, 86.0), (2.0, 86.0), (1.5, 87.0), (1.0, 86.0)]),
                ring(&[(3.0, 89.0), (3.0, 89.0)]),
            ]])),
            vec![],
        );
        polys.push(
            Some(Geometry::Polygon(vec![vec![
                ring(&[(0.0, 89.0), (1.0, 89.0)]),
                ring(&[(0.0, 86.0), (1.0, 86.0), (1.0, 87.0), (0.0, 86.0)]),
            ]])),
            vec![],
        );
        for (ds, in_shapefile, in_geopackage) in [(&lines, 2, 4), (&polys, 4, 12)] {
            let name = ds.name.as_str();
            for (target, n) in
                [(format!("{name}.shp"), in_shapefile), (format!("{name}.zip"), in_shapefile), (format!("{name}.gpkg"), in_geopackage)]
            {
                assert_eq!(
                    crate::export_notes([(ds, ext(ds))], &target, Crs::WebMercator),
                    [crate::loss::Note::loss(
                        crate::loss::LossCode::ChangedPosition,
                        format!(
                            "{target}: {n} vertices of {name} are beyond 85.05° north or south, and written at 85.05°, where Web Mercator ends"
                        )
                    )]
                );
            }
            // As many as the Shapefile written holds at 85.05°.
            let (zip, _) = write_bytes_in(ds, "shp", Crs::WebMercator).unwrap();
            let mut at_edge = 0;
            for (back, _) in read_zip(&format!("{name}.zip"), &zip).unwrap() {
                let back = back.in_lonlat().unwrap();
                for g in back.features.iter().filter_map(|f| f.geometry.as_ref()) {
                    g.for_each_coord(|c| at_edge += usize::from((c.y.abs() - MAX_LAT).abs() < 1e-6));
                }
            }
            assert_eq!(at_edge, in_shapefile, "{name}");
        }
    }

    #[test]
    fn wkt_geometries() {
        use crate::interop::parse_wkt;
        let p = |t: &str| parse_wkt(t).unwrap_or_else(|e| panic!("{t}: {e}")).0;
        assert_eq!(p("POINT (1 2)"), Some(Geometry::Point(Coord::new(1.0, 2.0))));
        assert_eq!(p("point z (1 2 3)"), Some(Geometry::Point(Coord::new(1.0, 2.0))));
        assert_eq!(p("POINTZM(1 2 3 4)"), Some(Geometry::Point(Coord::new(1.0, 2.0))));
        assert_eq!(p("MULTIPOINT ((1 2), (3 4))"), p("MULTIPOINT (1 2, 3 4)"));
        assert!(matches!(p("MULTILINESTRING ((0 0, 1 1), (2 2, 3 3))"), Some(Geometry::Line(l)) if l.len() == 2));
        assert!(
            matches!(p("MULTIPOLYGON (((0 0, 1 0, 1 1, 0 0)), ((5 5, 6 5, 6 6, 5 5), (5.1 5.1, 5.2 5.1, 5.2 5.2, 5.1 5.1)))"), Some(Geometry::Polygon(v)) if v.len() == 2 && v[1].len() == 2)
        );
        assert_eq!(p("GEOMETRYCOLLECTION (POINT EMPTY, POINT (7 8))"), Some(Geometry::Point(Coord::new(7.0, 8.0))));
        assert_eq!(p("POLYGON EMPTY"), None);
        assert_eq!(parse_wkt("SRID=4326;POINT (1 2)").unwrap().1, Some(4326));
        for bad in [
            "",
            "POINT",
            "POINT (1)",
            "POINT (1 2 3 4 5)",
            "POINT (1 2",
            "POINT (1 2) x",
            "CIRCLE (1 2)",
            "POINT (nan 2)",
            "SRID=x;POINT (1 2)",
            "POINT (1e999 2)",
        ] {
            assert!(parse_wkt(bad).is_err(), "{bad}");
        }
        let deep = format!("{}POINT (1 2){}", "GEOMETRYCOLLECTION (".repeat(50), ")".repeat(50));
        assert!(parse_wkt(&deep).is_err(), "nesting is bounded");
        assert_eq!(parse_wkt("SRID=4326 POINT (1 2)").unwrap_err(), "an SRID= without the ';' before its geometry");
        assert_eq!(crate::raster::Crs::parse("epsg:2263").unwrap().epsg(), 2263);
        assert_eq!(crate::raster::Crs::parse("http://www.opengis.net/def/crs/EPSG/0/3857").unwrap(), crate::raster::Crs::WebMercator);
        assert_eq!(crate::raster::Crs::parse("OGC:CRS84").unwrap(), crate::raster::Crs::LonLat);
        assert!(crate::raster::Crs::parse("EPSG:999999").is_err());
        assert!(crate::raster::Crs::parse("Mercator").is_err());
    }

    /// The columns Add Delimited Text offers, and the ones found as the reader finds them.
    #[test]
    fn delimited_text_columns() {
        let c = csv_columns("\u{feff}name;Lat;Lon\nA;1;2\n", None, None).unwrap();
        assert_eq!(c.names, ["name", "Lat", "Lon"]);
        assert_eq!((c.x.as_deref(), c.y.as_deref(), c.wkt.as_deref(), c.delimiter), (Some("Lon"), Some("Lat"), None, Some(b';')));
        // Longitude/latitude over easting/northing; easting/northing as a pair only.
        let c = csv_columns("easting,northing,lon,lat\n", None, None).unwrap();
        assert_eq!((c.x.as_deref(), c.y.as_deref()), (Some("lon"), Some("lat")));
        let c = csv_columns("easting,lat\n1,2\n", None, None).unwrap();
        assert_eq!((c.x, c.y), (None, None));
        // A WKT column by its name and first value, not by its name alone.
        let c = csv_columns("id,geometry\n1,\n2,POINT (1 2)\n", None, None).unwrap();
        assert_eq!(c.wkt.as_deref(), Some("geometry"));
        assert_eq!(csv_columns("id,geometry\n1,not wkt\n", None, None).unwrap().wkt, None);
        // The separator given splits the header.
        let c = csv_columns("a;b,c\n", Some(b','), None).unwrap();
        assert_eq!((c.names, c.delimiter), (vec!["a;b".to_string(), "c".to_string()], Some(b',')));
        // Nothing to read is no columns, not a crash.
        assert!(csv_columns("", None, None).unwrap().names.is_empty());
        let _ = csv_columns("\"unclosed\n", None, None);
    }

    /// CSV that isn't UTF-8 (#1303): Latin-1, as many public sources publish it, and UTF-16 with
    /// its byte-order mark are read, with a note; bytes with a NUL aren't text.
    #[test]
    fn csv_in_latin1_or_utf16() {
        let latin1 = b"nome;lat;lon\nS\xe3o Jos\xe9;-5.1;-42.8\n";
        let (ds, rep) = read_bytes("cnes.csv", latin1).unwrap();
        assert_eq!(ds.value(0, 0), &Value::Text("São José".into()));
        assert_eq!(ds.features[0].geometry, Some(Geometry::Point(Coord::new(-42.8, -5.1))));
        assert!(rep.messages.iter().any(|m| m.contains("cnes.csv") && m.contains("Windows-1252")), "{:?}", rep.messages);
        // Inside a zip too, as public sources ship it.
        let zipped = crate::zip::write(&[("cnes.csv".to_string(), latin1.to_vec())]).unwrap();
        assert_eq!(read_bytes("cnes.zip", &zipped).unwrap().0.value(0, 0), &Value::Text("São José".into()));
        // UTF-16 little-endian with its mark.
        let utf16: Vec<u8> = [0xff, 0xfe].into_iter().chain("nome,n\nJosé,1\n".encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let (ds, rep) = read_bytes("t.csv", &utf16).unwrap();
        assert_eq!(ds.value(0, 0), &Value::Text("José".into()));
        assert!(rep.messages.iter().any(|m| m.contains("UTF-16") && !m.contains("replacement")), "{:?}", rep.messages);
        // An odd last byte isn't UTF-16: replaced, and said.
        let mut odd = utf16.clone();
        odd.push(b'x');
        let (_, rep) = read_bytes("t.csv", &odd).unwrap();
        assert!(rep.messages.iter().any(|m| m.contains("UTF-16") && m.contains("replacement")), "{:?}", rep.messages);
        // A UTF-8 byte-order mark before a Latin-1 byte doesn't end up in the first header.
        let (ds, _) = read_bytes("t.csv", b"\xef\xbb\xbfnome;n\nS\xe3o;1\n").unwrap();
        assert_eq!((ds.fields[0].name.as_str(), ds.value(0, 0)), ("nome", crate::ValueRef::Text("São")));
        // UTF-8 says nothing; binary data named .csv is refused.
        assert!(read_bytes("t.csv", "nome,n\nJosé,1\n".as_bytes()).unwrap().1.messages.is_empty());
        assert!(read_bytes("t.csv", b"a,b\n\x00\xff\x01,2\n").is_err());
    }

    /// A GeoJSON column of text and numbers is read as text, its numbers in full rather than
    /// rounded as they're shown.
    #[test]
    fn a_mixed_geojson_column_keeps_its_numbers_in_full() {
        let text = r#"{"type":"FeatureCollection","features":[
            {"type":"Feature","properties":{"v":"a"},"geometry":{"type":"Point","coordinates":[1,2]}},
            {"type":"Feature","properties":{"v":0.1234567891},"geometry":{"type":"Point","coordinates":[3,4]}}]}"#;
        let (ds, _) = read_geojson(text, "t").unwrap();
        assert_eq!(ds.fields[0].ty, FieldType::Text);
        assert_eq!(ds.value(1, 0), &Value::Text("0.1234567891".into()));
    }

    #[test]
    fn csv_points() {
        let (ds, rep) = read_csv("name,Lat,Lon,n\nA,10,20,1\nB,bad,1,2\n", "t").unwrap();
        assert_eq!(ds.geometry_type, GeometryType::Point);
        assert_eq!(rep.skipped, 1);
        assert_eq!(ds.features[0].geometry, Some(Geometry::Point(Coord::new(20.0, 10.0))));
        assert!(to_csv(&ds).unwrap().contains("longitude"));
    }

    /// Projected X/Y must not hide geographic columns; explicit columns and systems still win.
    #[test]
    fn csv_coordinate_choice() {
        for (lon, lat) in [
            ("Longitude", "Latitude"),
            ("lon_dd", "lat_dd"),
            ("stop_lon", "stop_lat"),
            ("Longitutde", "Lattitude"),
            ("Longitude Decimal Degrees", "Latitude Decimal Degrees"),
        ] {
            let text = format!("X,Y,{lon},{lat}\n500000,3800000,-89.9,35.1\n");
            let (ds, report) = read_csv(&text, "mixed").unwrap();
            assert_eq!(ds.features[0].geometry, Some(Geometry::Point(Coord::new(-89.9, 35.1))), "{lon}/{lat}");
            assert_eq!(report.messages.len(), 1, "{:?}", report.messages);
            assert!(
                report.messages[0].loss.is_none() && report.messages[0].contains("the file also has 'X' and 'Y'"),
                "{:?}",
                report.messages
            );
            let c = csv_columns(&text, None, None).unwrap();
            assert_eq!((c.x.as_deref(), c.y.as_deref()), (Some(lon), Some(lat)));
        }
        let text = "X,Y,Longitude,Latitude\n1000,2000,-89.9,35.1\n";
        let opts = CsvOptions { crs: Some(Crs::WebMercator), ..Default::default() };
        let (ds, report) = read_csv_with(text, "projected", &opts).unwrap();
        let Some(Geometry::Point(p)) = ds.in_lonlat().unwrap().features[0].geometry else { panic!("point") };
        assert!((p.x - 0.00898315).abs() < 1e-7 && (p.y - 0.0179663).abs() < 1e-7);
        assert_eq!(report.messages.len(), 1, "{:?}", report.messages);
        assert!(
            report.messages[0].loss.is_none() && report.messages[0].contains("the file also has 'Longitude' and 'Latitude'"),
            "{:?}",
            report.messages
        );
        for crs in [Crs::WebMercator, Crs::parse("EPSG:2263").unwrap(), Crs::parse("+proj=merc +datum=WGS84 +units=m").unwrap()] {
            let c = csv_columns(text, None, Some(crs)).unwrap();
            assert_eq!((c.x.as_deref(), c.y.as_deref()), (Some("X"), Some("Y")));
        }
        for crs in [Crs::LonLat, Crs::parse("+proj=latlong +datum=WGS84 +no_defs").unwrap()] {
            let c = csv_columns(text, None, Some(crs)).unwrap();
            assert_eq!((c.x.as_deref(), c.y.as_deref()), (Some("Longitude"), Some("Latitude")));
            let opts = CsvOptions { crs: Some(crs), ..Default::default() };
            let (ds, report) = read_csv_with(text, "geographic", &opts).unwrap();
            let Some(Geometry::Point(p)) = ds.features[0].geometry else { panic!("point") };
            assert!((p.x + 89.9).abs() < 1e-10 && (p.y - 35.1).abs() < 1e-10);
            assert_eq!(report.skipped, 0);
            assert_eq!(report.messages.len(), 1, "{:?}", report.messages);
            assert!(
                report.messages[0].loss.is_none() && report.messages[0].contains("the file also has 'X' and 'Y'"),
                "{:?}",
                report.messages
            );
        }
        let opts = CsvOptions { x: Some("X".into()), y: Some("Y".into()), ..Default::default() };
        assert_eq!(
            read_csv_with(text, "explicit", &opts).unwrap().0.features[0].geometry,
            Some(Geometry::Point(Coord::new(1000.0, 2000.0)))
        );
        // An unusable geographic alternative does not replace the generic pair.
        for (text, point) in [
            ("X,Y,Longitude,Latitude\n1000,2000,bad,\n", Coord::new(1000.0, 2000.0)),
            ("X,Y,Longitude,Latitude\n1000,2000,0,0\n", Coord::new(1000.0, 2000.0)),
        ] {
            let c = csv_columns(text, None, None).unwrap();
            assert_eq!((c.x.as_deref(), c.y.as_deref()), (Some("X"), Some("Y")));
            let (ds, _) = read_csv(text, "keep xy").unwrap();
            assert_eq!(ds.features[0].geometry, Some(Geometry::Point(point)));
        }
        // A named GTFS pair works alone, but a lone longitude never becomes geometry.
        assert_eq!(read_csv("stop_lat,stop_lon\n35.1,-89.9\n", "stops").unwrap().0.geometry_type, GeometryType::Point);
        assert_eq!(read_csv("stop_lon,stop_name\n-89.9,Main\n", "stops").unwrap().0.geometry_type, GeometryType::None);
    }

    /// An incomplete pair opens as a table, while a complete published pair places the point.
    #[test]
    fn csv_automatic_coordinates_require_a_complete_pair() {
        for text in ["X,Latitude\n570000,44.95\n", "Longitude,Y\n-93.10,160000\n"] {
            let (dataset, report) = read_csv(text, "incomplete").unwrap();
            assert_eq!(dataset.geometry_type, GeometryType::None);
            assert_eq!(dataset.features.len(), 1);
            let (header, _) = text.split_once('\n').unwrap();
            let (x, y) = header.split_once(',').unwrap();
            assert_eq!(report.messages.len(), 1);
            assert!(report.messages[0].contains(&format!("{x}, {y}")));
            assert!(report.messages[0].contains("Choose x and y"));
            let columns = csv_columns(text, None, None).unwrap();
            assert_eq!((columns.x, columns.y), (None, None));
        }

        for (text, has_both) in [
            ("id,PROPX,PROPY,Latitude,Longtitude\n1,570000,160000,44.95,-93.10\n", false),
            ("X,Latitude,Longtitude,Y\n570000,44.95,-93.10,160000\n", true),
        ] {
            let (dataset, report) = read_csv(text, "permits").unwrap();
            assert_eq!(dataset.features[0].geometry, Some(Geometry::Point(Coord::new(-93.10, 44.95))));
            if has_both {
                assert_eq!(report.messages.len(), 1, "{:?}", report.messages);
                assert!(report.messages[0].loss.is_none() && report.messages[0].contains("the file also has 'X' and 'Y'"));
            } else {
                assert!(report.messages.is_empty(), "{:?}", report.messages);
            }
            let columns = csv_columns(text, None, None).unwrap();
            assert_eq!((columns.x.as_deref(), columns.y.as_deref()), (Some("Longtitude"), Some("Latitude")));
        }
    }

    /// Longitude and latitude named in other languages and scripts place the points, as the
    /// English names do, with no notice (#2385): Taiwan's open data as data.gov.tw publishes it,
    /// with a note in brackets after the name, and each language's own pair.
    #[test]
    fn csv_coordinates_named_in_other_languages_place_the_points() {
        let taiwan = [
            ("經度", "緯度"),
            ("座標經度", "座標緯度"),
            ("經度(X)", "緯度(Y)"),
            ("经度", "纬度"),
            ("経度", "緯度"),
            ("경도", "위도"),
            ("Kinh độ", "Vĩ độ"),
            ("ДОЛГОТА", "ШИРОТА"),
            ("Längengrad", "Breitengrad"),
            ("zeměpisná_délka", "zeměpisná_šířka"),
            ("Longitude (WGS84)", "Latitude (WGS84)"),
            ("經度（度）", "緯度（度）"),
            ("lon [deg]", "lat [deg]"),
            ("Longitud", "Latitud"),
            ("東經", "北緯"),
            ("Laengengrad", "Breitengrad"),
        ];
        // Every name of either list, with the other axis in English.
        let each = LON_WORLD
            .iter()
            .filter(|x| !AMBIGUOUS_LON.iter().any(|(w, _)| w == *x))
            .map(|x| (x.to_string(), "latitude".to_string()))
            .chain(LAT_WORLD.iter().map(|y| ("longitude".to_string(), y.to_string())));
        for (x, y) in taiwan.iter().map(|(x, y)| (x.to_string(), y.to_string())).chain(each) {
            // Latitude first, as the Kaohsiung camera list has it, and a column besides.
            let text = format!("名稱,{y},{x}\nA,22.99,120.21\n");
            let (ds, report) = read_csv(&text, "places").unwrap();
            assert_eq!(ds.features[0].geometry, Some(Geometry::Point(Coord::new(120.21, 22.99))), "{x}, {y}");
            assert!(report.messages.is_empty(), "{x}, {y}: {:?}", report.messages);
            let columns = csv_columns(&text, None, None).unwrap();
            assert_eq!((columns.x.as_deref(), columns.y.as_deref()), (Some(x.as_str()), Some(y.as_str())));
        }
    }

    /// Words that are also an object's length or width aren't coordinates on their own, and an
    /// English pair wins over another language's, so a table of measurements stays a table and
    /// exports read back as written.
    #[test]
    fn csv_lengths_and_widths_stay_a_table() {
        for text in [
            "id,Länge,Breite\n1,3,4\n",
            "id,Longitud,Ancho\n1,3,4\n",
            "id,μήκος,πλάτος\n1,3,4\n",
            "id,الطول,العرض\n1,3,4\n",
            "id,經度\n1,120\n",
        ] {
            let (ds, report) = read_csv(text, "measures").unwrap();
            assert_eq!(ds.geometry_type, GeometryType::None, "{text}");
            assert!(report.messages.is_empty(), "{text}: {:?}", report.messages);
        }
        // English names first: a point layer with fields 經度 and 緯度 reads back from its own
        // longitude and latitude columns.
        let text = "經度,緯度,longitude,latitude\n1,2,120.21,22.99\n";
        let (ds, _) = read_csv(text, "both").unwrap();
        assert_eq!(ds.features[0].geometry, Some(Geometry::Point(Coord::new(120.21, 22.99))));
        // Spanish `longitud` (also length) only beside `latitud`, and only as written; on its
        // own it isn't named in a notice either.
        for text in ["Tramo,Lat,Longitud\nA,22.99,3\n", "Tramo,Latitud,Longitud (km)\nA,22.99,3\n"] {
            let (ds, report) = read_csv(text, "tramos").unwrap();
            assert_eq!(ds.geometry_type, GeometryType::None, "{text}");
            assert!(report.messages.is_empty(), "{text}: {:?}", report.messages);
        }
        // Beside `latitud` (with a note, or with another latitude before it), it pairs with it.
        for text in [
            "Longitud,Latitud (WGS84)\n121.5,25\n",
            "Lat,Longitud,Latitud\n1,121.5,25\n",
            "Longitud,Latitud (DMS),Latitud\n121.5,\"25°N\",25\n",
        ] {
            let (ds, report) = read_csv(text, "pares").unwrap();
            assert_eq!(ds.features[0].geometry, Some(Geometry::Point(Coord::new(121.5, 25.0))), "{text}");
            assert!(report.messages.is_empty(), "{text}: {:?}", report.messages);
        }
        // Another language's name as written wins over one with a note, as English names do.
        let text = "經度(DMS),緯度(DMS),經度,緯度\n\"E121°30'\",\"N25°\",121.5,25.0\n";
        let columns = csv_columns(text, None, None).unwrap();
        assert_eq!((columns.x.as_deref(), columns.y.as_deref()), (Some("經度"), Some("緯度")));
        // A name saved with its accents as separate marks (NFD) reads as one typed with them.
        use unicode_normalization::UnicodeNormalization;
        let (x, y): (String, String) = ("Kinh độ".nfd().collect(), "Vĩ độ".nfd().collect());
        assert_ne!(x, "Kinh độ");
        let (ds, _) = read_csv(&format!("{x},{y}\n105.8,21.0\n"), "hanoi").unwrap();
        assert_eq!(ds.features[0].geometry, Some(Geometry::Point(Coord::new(105.8, 21.0))));
        // A name as written wins over one with a note set aside, wherever it stands: decimal
        // degrees, not the DMS text before them.
        let text = "Longitude (DMS),Latitude (DMS),Longitude,Latitude\n\"121°30'E\",\"25°N\",121.5,25.0\n";
        let columns = csv_columns(text, None, None).unwrap();
        assert_eq!((columns.x.as_deref(), columns.y.as_deref()), (Some("Longitude"), Some("Latitude")));
        // Half a pair in another language beside an X names both in the notice.
        let (ds, report) = read_csv("X,緯度\n570000,22.99\n", "half").unwrap();
        assert_eq!(ds.geometry_type, GeometryType::None);
        assert!(report.messages.first().is_some_and(|m| m.contains("X, 緯度")), "{:?}", report.messages);
    }

    /// A plain table with only one candidate axis opens without a coordinate notice.
    #[test]
    fn csv_lone_coordinate_like_headers_do_not_warn() {
        for text in ["id,name\n1,Main\n", "id,Y\n1,2\n", "id,Lat\n1,2\n", "id,X,Longitude\n1,2,3\n"] {
            let (dataset, report) = read_csv(text, "table").unwrap();
            assert_eq!(dataset.geometry_type, GeometryType::None);
            assert!(report.messages.is_empty(), "{text}: {:?}", report.messages);
        }
    }

    /// A projected system must never treat an earlier geographic pair as easting/northing when
    /// planar coordinate columns are also present. Explicit choices retain their authority.
    #[test]
    fn projected_csv_prefers_planar_columns_in_either_header_order() {
        for (x, y) in [("X", "Y"), ("Easting", "Northing"), ("point_x", "point_y"), ("x_coord", "y_coord")] {
            for header_first in [true, false] {
                let text = if header_first {
                    format!("Longitude,Latitude,{x},{y}\n40,50,111319.49079327357,222684.20850554405\n")
                } else {
                    format!("{x},{y},Longitude,Latitude\n111319.49079327357,222684.20850554405,40,50\n")
                };
                let columns = csv_columns(&text, None, Some(Crs::WebMercator)).unwrap();
                assert_eq!((columns.x.as_deref(), columns.y.as_deref()), (Some(x), Some(y)));
                let opts = CsvOptions { crs: Some(Crs::WebMercator), ..Default::default() };
                let (dataset, report) = read_csv_with(&text, "projected", &opts).unwrap();
                let Some(Geometry::Point(point)) = dataset.in_lonlat().unwrap().features[0].geometry else { panic!("point") };
                assert!((point.x - 1.0).abs() < 1e-10 && (point.y - 2.0).abs() < 1e-10, "{point:?}");
                assert_eq!(report.skipped, 0);
                assert_eq!(report.messages.len(), 1, "{:?}", report.messages);
                assert!(
                    report.messages[0].loss.is_none() && report.messages[0].contains("the file also has 'Longitude' and 'Latitude'"),
                    "{:?}",
                    report.messages
                );
                let opts = CsvOptions { x: Some("Longitude".into()), y: Some("Latitude".into()), ..opts };
                let (explicit, explicit_report) = read_csv_with(&text, "explicit", &opts).unwrap();
                assert!(explicit_report.messages.is_empty(), "explicit picks must stay quiet: {:?}", explicit_report.messages);
                let Some(Geometry::Point(point)) = explicit.in_lonlat().unwrap().features[0].geometry else { panic!("point") };
                assert!(point.x.abs() < 0.001 && point.y.abs() < 0.001, "explicit selection must win: {point:?}");
            }
        }
        // A geographic system still chooses the geographic family; a projected file without
        // planar names retains its existing longitude/latitude-name fallback.
        let text = "Longitude,Latitude,Easting,Northing\n40,50,111319.49079327357,222684.20850554405\n";
        let columns = csv_columns(text, None, Some(Crs::LonLat)).unwrap();
        assert_eq!((columns.x.as_deref(), columns.y.as_deref()), (Some("Longitude"), Some("Latitude")));
        let columns = csv_columns("Longitude,Latitude\n1000,2000\n", None, Some(Crs::WebMercator)).unwrap();
        assert_eq!((columns.x.as_deref(), columns.y.as_deref()), (Some("Longitude"), Some("Latitude")));
    }

    #[test]
    fn geographic_csv_prefers_specific_names_with_in_range_generic_xy() {
        for text in ["X,Y,Longitude,Latitude\n1,2,40,50\n", "Longitude,Latitude,X,Y\n40,50,1,2\n"] {
            let columns = csv_columns(text, None, Some(Crs::LonLat)).unwrap();
            assert_eq!((columns.x.as_deref(), columns.y.as_deref()), (Some("Longitude"), Some("Latitude")));
            let (ds, _) = read_csv_with(text, "geographic", &CsvOptions::default()).unwrap();
            assert_eq!(ds.features[0].geometry, Some(Geometry::Point(Coord::new(40.0, 50.0))));
            let opts = CsvOptions { x: Some("X".into()), y: Some("Y".into()), ..Default::default() };
            let (ds, _) = read_csv_with(text, "explicit", &opts).unwrap();
            assert_eq!(ds.features[0].geometry, Some(Geometry::Point(Coord::new(1.0, 2.0))));
        }
    }

    /// Both pairs compete by their coverage of usable degree positions.
    #[test]
    fn csv_coordinate_coverage() {
        for (rows, geographic) in [
            ("10,20,3,4\n11,21,,\n", false),
            ("10,20,3,4\n11,21,0,0\n", false),
            ("10,20,3,4\n11,21,181,20\n", false),
            ("10,20,3,4\n11,21,5,6\n", true),
            ("10,20,3,4\n,,5,6\n", true),
        ] {
            let text = format!("X,Y,Longitude,Latitude\n{rows}");
            let c = csv_columns(&text, None, None).unwrap();
            let expected = if geographic { ("Longitude", "Latitude") } else { ("X", "Y") };
            assert_eq!((c.x.as_deref(), c.y.as_deref()), (Some(expected.0), Some(expected.1)), "{rows}");
            let (ds, report) = read_csv(&text, "coverage").unwrap();
            assert_eq!(ds.features.len(), 2);
            assert_eq!(report.skipped, 0);
            assert_eq!(
                ds.features[0].geometry,
                Some(Geometry::Point(if geographic { Coord::new(3.0, 4.0) } else { Coord::new(10.0, 20.0) }))
            );
        }
    }

    /// A sparse geographic pair gives way to complete X/Y columns in either header order.
    #[test]
    fn csv_coordinate_coverage_is_independent_of_header_order() {
        for text in ["Longitude,Latitude,X,Y\n3,4,10,20\n,6,11,21\n", "X,Y,Longitude,Latitude\n10,20,3,4\n11,21,,6\n"] {
            let columns = csv_columns(text, None, None).unwrap();
            assert_eq!((columns.x.as_deref(), columns.y.as_deref()), (Some("X"), Some("Y")), "{text}");
            let (dataset, report) = read_csv(text, "coverage").unwrap();
            let points: Vec<_> = dataset.features.into_iter().map(|feature| feature.geometry).collect();
            assert_eq!(points, [Some(Geometry::Point(Coord::new(10.0, 20.0))), Some(Geometry::Point(Coord::new(11.0, 21.0)))], "{text}");
            assert_eq!(report.skipped, 0);
            assert_eq!(report.messages.len(), 1, "{:?}", report.messages);
            assert!(
                report.messages[0].loss.is_none() && report.messages[0].contains("the file also has 'Longitude' and 'Latitude'"),
                "{:?}",
                report.messages
            );
        }
    }

    /// A complete named pair beats an unrelated lone X or an earlier misspelled heading.
    #[test]
    fn csv_complete_pairs_prefer_recognized_headers() {
        for (text, x, y, point) in [
            ("X,Northing,Easting\nsite-a,44,20\n", "Easting", "Northing", Coord::new(20.0, 44.0)),
            ("Longtitude,Longitude,Latitude\nbad,-93.1,44.95\n", "Longitude", "Latitude", Coord::new(-93.1, 44.95)),
        ] {
            let columns = csv_columns(text, None, None).unwrap();
            assert_eq!((columns.x.as_deref(), columns.y.as_deref()), (Some(x), Some(y)));
            let (ds, report) = read_csv(text, "points").unwrap();
            assert_eq!(ds.features[0].geometry, Some(Geometry::Point(point)));
            assert!(report.messages.is_empty());
        }
    }

    /// Finite projected values cannot replace usable longitude/latitude without a projected CRS.
    #[test]
    fn csv_coordinate_coverage_ignores_out_of_range_planar_values() {
        let text = "Longitude,Latitude,Easting,Northing\n-93.10,44.95,570000,160000\n,,570010,160010\n";
        for crs in [None, Some(Crs::LonLat)] {
            let columns = csv_columns(text, None, crs).unwrap();
            assert_eq!((columns.x.as_deref(), columns.y.as_deref()), (Some("Longitude"), Some("Latitude")));
        }
        let (dataset, _) = read_csv(text, "coverage").unwrap();
        assert_eq!(dataset.features[0].geometry, Some(Geometry::Point(Coord::new(-93.1, 44.95))));
        assert_eq!(dataset.features[1].geometry, None);
    }

    /// Count suspect degree positions, retaining them; one zero axis or a nearby point is clean.
    #[test]
    fn csv_coordinate_notices() {
        let (ds, report) = read_csv("lon,lat\n0,0\n-0,0\n181,20\n20,-91\n", "suspect").unwrap();
        assert_eq!(ds.features.len(), 4);
        assert_eq!(report.skipped, 0);
        assert!(report.messages.iter().any(|m| m.contains("2 rows") && m.contains("0,0")), "{:?}", report.messages);
        assert!(report.messages.iter().any(|m| m.contains("2 rows") && m.contains("aren't longitude/latitude")), "{:?}", report.messages);
        let (_, report) = read_csv("lon,lat\n0,1\n1,0\n0.000001,0\n180,90\n-180,-90\n", "clean").unwrap();
        assert!(report.messages.is_empty(), "{:?}", report.messages);
    }

    /// Default import, explicit dialog picks, byte uploads, paths and gzip share the same rules.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn csv_coordinate_import_paths() {
        let dir = tempfile::tempdir().unwrap();
        for text in ["X,Y,Longitude,Latitude\n1000,2000,-89.9,35.1\n,,0,0\n", "X,Y,Longitude,Latitude\n1000,2000,-89.9,35.1\n"] {
            let columns = csv_columns(text, None, None).unwrap();
            let dialog = CsvOptions { x: columns.x, y: columns.y, ..Default::default() };
            for name in ["points.csv", "points.txt", "points.dat", "points.csv.gz", "points.dat.gz"] {
                let bytes = if name.ends_with(".gz") { gzip_csv(text.as_bytes()) } else { text.as_bytes().to_vec() };
                let path = dir.path().join(name);
                std::fs::write(&path, &bytes).unwrap();
                for (explicit, (ds, report)) in [
                    (false, read_bytes(name, &bytes).unwrap()),
                    (false, read_path(&path).unwrap()),
                    (true, read_delimited_bytes(name, &bytes, &dialog).unwrap()),
                ] {
                    assert_eq!(ds.features[0].geometry, Some(Geometry::Point(Coord::new(-89.9, 35.1))), "{name}");
                    let non_pair: Vec<_> = report.messages.iter().filter(|m| !m.contains("the file also has")).collect();
                    assert_eq!(report.messages.len() - non_pair.len(), usize::from(!explicit), "{name}: {:?}", report.messages);
                    if ds.features.len() == 2 {
                        assert_eq!(non_pair.len(), 1, "{name}: {:?}", report.messages);
                        assert!(non_pair[0].contains("1 row was placed at 0,0"));
                    } else {
                        assert!(non_pair.is_empty(), "{name}: {:?}", report.messages);
                    }
                }
            }
        }
    }

    /// A layer that declares no geometry type gets no coordinate columns, so geometry it holds
    /// is counted as not written, as for a line or polygon layer; a point layer's points aren't.
    #[test]
    fn csv_losses_count_geometry_a_layer_without_a_type_holds() {
        let square =
            Geometry::Polygon(vec![vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(1.0, 1.0), Coord::new(0.0, 0.0)]]]);
        let mut ds = Dataset::new("t", GeometryType::None, vec![]);
        ds.push(Some(square), vec![]);
        ds.push(None, vec![]);
        let losses = CsvLosses::of(ds.features.rows(), ds.geometry_type, &ds.fields).unwrap();
        assert_eq!(losses, CsvLosses { unwritten: 1, ..CsvLosses::default() });
        assert!(losses.notes(&ds.fields, "t.csv")[0].contains("the geometry of 1 feature wasn't written"));
        assert!(!to_csv(&ds).unwrap().contains("longitude"));
        let points = [crate::Feature::new(0, Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![])];
        assert_eq!(
            CsvLosses::of(points.iter().map(crate::Feature::as_row), GeometryType::Point, &[]).unwrap(),
            CsvLosses { points: true, ..CsvLosses::default() }
        );
        // A multipoint without a point in a point layer gets empty coordinate cells.
        let empty = [crate::Feature::new(1, Some(Geometry::MultiPoint(vec![])), vec![])];
        assert_eq!(
            CsvLosses::of(empty.iter().map(crate::Feature::as_row), GeometryType::Point, &[]).unwrap(),
            CsvLosses { unwritten: 1, points: true, unusable_points: 1, ..CsvLosses::default() }
        );
    }

    /// GPX leaves out a feature without geometry and a multipoint without a point (no waypoint
    /// for it), and counts both; a point is written.
    #[test]
    fn gpx_counts_a_multipoint_without_points_as_left_out() {
        let mut ds = Dataset::new("t", GeometryType::Point, vec![]);
        ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![]);
        ds.push(Some(Geometry::MultiPoint(vec![])), vec![]);
        ds.push(None, vec![]);
        assert_eq!(gpx_left_out(&ds), 2);
        assert_eq!(write_bytes(&ds, "gpx").unwrap().1, 2);
    }

    /// Each writer's notice of what a file can't hold carries the code of its loss, and the
    /// notices that say nothing was lost carry none.
    #[test]
    fn export_notices_carry_their_loss_codes() {
        use crate::loss::LossCode::*;
        let date = |name: &str| Field::new(name, FieldType::DateTime);
        let code = |n: Option<crate::loss::Note>| n.and_then(|n| n.loss);
        assert_eq!(code(fine_dates_note(&[date("at")], &[2], "t.gpkg")), Some(ChangedRounded));
        assert_eq!(code(utc_dates_note(&[date("at")], &[2], "t.gpkg")), Some(DroppedValue));
        assert_eq!(code(text_in_dates_note(&[date("at")], &[2], "t.gpkg")), Some(DroppedValue));
        assert_eq!(code(left_out_note("t.shp", "shp", 3)), Some(DroppedFeature));
        assert_eq!(code(left_out_note("t.kml", "kml", 3)), Some(DroppedFeature));
        assert_eq!(code(csv_system_note("t.csv", GeometryType::Point, Crs::WebMercator)), Some(DroppedCrsName));
        let long = [Field::new("population_2020", FieldType::Integer)];
        assert_eq!(code(shapefile_names_note(&long, "t.shp")), Some(ChangedFieldName));
        let cased = [Field::new("Name", FieldType::Text), Field::new("name", FieldType::Text)];
        assert_eq!(code(geopackage_names_note(&cased, "t.gpkg")), Some(ChangedFieldName));
        assert_eq!(code(crate::unplaced_note("t", "lines", 1)), Some(DroppedGeometry));
        // GPX: fields with values aren't written, a lost value; fields empty everywhere aren't
        // either, and lose nothing. Polygons go as their outlines, losing only their holes.
        let mut ds = text_layer(&["name", "note"], &[&[Some("a"), Some("kept")]]);
        let gpx = |ds: &Dataset| gpx_notes(ds, name_field(ds), "t").unwrap().into_iter().map(|n| n.loss).collect::<Vec<_>>();
        assert_eq!(gpx(&ds), [Some(DroppedValue)]);
        ds.features.set_value(0, 1, Value::Null);
        assert_eq!(gpx(&ds), [None]);
        let mut area = Dataset::new("a", GeometryType::Polygon, vec![]);
        let ring = vec![Coord::new(0.0, 0.0), Coord::new(4.0, 0.0), Coord::new(4.0, 4.0), Coord::new(0.0, 0.0)];
        let hole = vec![Coord::new(1.0, 1.0), Coord::new(2.0, 1.0), Coord::new(2.0, 2.0), Coord::new(1.0, 1.0)];
        area.push(Some(Geometry::Polygon(vec![vec![ring.clone()]])), vec![]);
        assert_eq!(gpx(&area), [None]);
        area.push(Some(Geometry::Polygon(vec![vec![ring, hole]])), vec![]);
        assert_eq!(gpx(&area), [Some(DroppedRing)]);
    }

    /// A text layer for [`TextLosses`]: point features with `rows` of text values, and one without
    /// geometry holding blanks and padded text, which KML, GPX and Shapefile don't write.
    fn text_layer(names: &[&str], rows: &[&[Option<&str>]]) -> Dataset {
        let fields = names.iter().map(|n| Field::new(*n, FieldType::Text)).collect();
        let mut ds = Dataset::new("t", GeometryType::Point, fields);
        for (i, row) in rows.iter().enumerate() {
            let attrs = row.iter().map(|v| v.map_or(Value::Null, |t| Value::Text(t.to_string()))).collect();
            ds.push(Some(Geometry::Point(Coord::new(i as f64, 1.0))), attrs);
        }
        ds.push(None, names.iter().map(|_| Value::Text(" ".into())).collect());
        ds
    }

    fn text_notes(ds: &Dataset, ext: &str) -> Vec<String> {
        TextLosses::of(&ds.features, &ds.fields, ds.geometry_type, ext, name_field(ds))
            .notes(&ds.fields, "t")
            .into_iter()
            .map(|n| n.text)
            .collect()
    }

    #[test]
    fn csv_says_blank_text_that_reads_as_null() {
        // 'code' reads as numbers, so its blank of spaces reads as null; 'note' stays text, which
        // keeps spaces.
        let ds = text_layer(&["note", "code"], &[&[Some(""), Some("1")], &[Some("  "), Some(" ")], &[Some(" x "), Some("")]]);
        // The feature without geometry is a CSV row: its blank in 'code' counts too.
        assert_eq!(text_notes(&ds, "csv"), ["t: 4 blank text values read back as empty (null), in 'note', 'code'"]);
        assert_eq!(text_notes(&ds, "wkt"), ["t: 4 blank text values read back as empty (null), in 'note', 'code'"]);
        let mut clean = text_layer(&["note", "code"], &[&[Some(" x "), Some("1")], &[Some("  "), None]]);
        // Without the row of spaces, which 'code' reads as null.
        clean.features.truncate_rows(2);
        assert!(text_notes(&clean, "csv").is_empty());
    }

    #[test]
    fn shapefile_says_trailing_spaces_and_blank_text() {
        let ds = text_layer(&["a", "b"], &[&[Some("lead "), Some(" kept")], &[Some("   "), Some("")], &[None, Some("x  ")]]);
        assert_eq!(
            text_notes(&ds, "shp"),
            [
                "t: 2 text values end with spaces, which reading the file back drops, in 'a', 'b'",
                "t: 2 blank text values read back as empty (null), in 'a', 'b'",
            ]
        );
        assert_eq!(text_notes(&ds, "zip"), text_notes(&ds, "shp"));
        let clean = text_layer(&["a"], &[&[Some(" kept")], &[None]]);
        assert!(text_notes(&clean, "shp").is_empty());
    }

    /// Shapefile text with a NUL in it is said: reading the `.dbf` back keeps only the text before
    /// it, and reads a value starting with one as null (#2415).
    #[test]
    fn shapefile_says_text_cut_at_a_nul() {
        // The text before a NUL loses its trailing spaces as other text does ('ab '), and blank
        // text before one (' ') reads as null, which the NUL's notice says.
        let ds = text_layer(&["a", "b"], &[&[Some("ab\0cd"), Some("kept")], &[Some("\0x"), None], &[Some("ab \0cd"), Some(" \0y")]]);
        assert_eq!(
            text_notes(&ds, "shp"),
            [
                "t: 1 text value ends with spaces, which reading the file back drops, in 'a'",
                "t: 4 text values hold a NUL character, and reading the file back keeps only the text before it, read as empty (null) when that is blank, in 'a', 'b'",
            ]
        );
        // What the note says is what reading the file back does.
        let (bytes, _) = write_bytes(&ds, "zip").unwrap();
        let back = read_bytes("t.zip", &bytes).unwrap().0;
        let column = |k: usize| back.features.iter().take(3).map(|f| f.attrs[k].clone()).collect::<Vec<_>>();
        assert_eq!(column(0), [Value::Text("ab".into()), Value::Null, Value::Text("ab".into())]);
        assert_eq!(column(1), [Value::Text("kept".into()), Value::Null, Value::Null]);
        let clean = text_layer(&["a"], &[&[Some("abcd")], &[None]]);
        assert!(text_notes(&clean, "shp").is_empty());
    }

    /// CSV text starting with an apostrophe before a formula's first character is said: reading
    /// the file back takes the apostrophe for the formula guard and drops it (#2415). Text the
    /// writer guards (`=y`) reads back as it was, and says nothing.
    #[test]
    fn csv_says_an_apostrophe_reading_takes_for_the_guard() {
        let ds = text_layer(&["note", "code"], &[&[Some("'=x"), Some("a")], &[Some("'kept"), Some("'-5")], &[Some("=y"), Some("b")]]);
        let said = "t: 2 text values start with an apostrophe before =, +, -, @, a tab or a line break, which reading the file back takes for the formula guard and drops, in 'note', 'code'";
        assert_eq!(text_notes(&ds, "csv"), [said]);
        assert_eq!(text_notes(&ds, "wkt"), [said]);
        // What the note says is what reading the file back does.
        let (bytes, _) = write_bytes(&ds, "csv").unwrap();
        let back = read_bytes("t.csv", &bytes).unwrap().0;
        let column = |n: &str| {
            let i = back.field_index(n).unwrap();
            back.features.iter().take(3).map(|f| f.attrs[i].to_string()).collect::<Vec<_>>()
        };
        assert_eq!(column("note"), ["=x", "'kept", "=y"]);
        assert_eq!(column("code"), ["a", "-5", "b"]);
        let clean = text_layer(&["note"], &[&[Some("'kept")], &[Some("=y")], &[Some("it's")]]);
        assert!(text_notes(&clean, "csv").is_empty());
    }

    /// A KML field whose name is blank is said with its values: it's written as
    /// `<Data name="">`, which reading drops, column and values (#2415). One without a value is
    /// said by the note on fields with no values, not by this one.
    #[test]
    fn kml_says_fields_with_a_blank_name() {
        let ds = text_layer(&["name", "", " ", "\t"], &[&[Some("a"), Some("x"), Some("y"), None], &[Some("b"), Some("z"), None, None]]);
        let notes = export_losses_notes(&ds, "kml", name_field(&ds), "t").unwrap();
        let blank: Vec<&str> = notes.iter().filter(|n| n.contains("blank name")).map(crate::loss::Note::as_str).collect();
        assert_eq!(
            blank,
            ["t: 2 fields with a blank name, and 3 values in them, won't read back: reading KML drops extended data without a name"],
            "{notes:?}"
        );
        // What the note says is what reading the file back does.
        let (bytes, _) = write_bytes(&ds, "kml").unwrap();
        let back = &crate::kml::read("t.kml", &bytes).unwrap()[0].dataset;
        assert!(back.fields.iter().all(|f| !f.name.trim().is_empty()), "{:?}", back.fields);
        let clean = text_layer(&["name", "note", " "], &[&[Some("a"), Some("x"), None]]);
        let notes = export_losses_notes(&clean, "kml", name_field(&clean), "t").unwrap();
        assert!(!notes.iter().any(|n| n.contains("blank name")), "{notes:?}");
    }

    /// Explicit string ids survive unchanged; the same untyped attributes still report
    /// trimming or blank-to-null conversions according to the values read back.
    #[test]
    fn kml_text_id_notices_match_preserved_values() {
        for (values, expected) in [
            ([" x ", ""], "t: 1 text value starts or ends with spaces, tabs or line breaks, which reading the file back drops, in 'note'"),
            (["123", "  "], "t: 1 blank text value reads back as empty (null), in 'note'"),
        ] {
            let ds = text_layer(&["id", "note"], &[&[Some(values[0]), Some(values[0])], &[Some(values[1]), Some(values[1])]]);
            for ext in ["kml", "kmz"] {
                assert_eq!(text_notes(&ds, ext), [expected]);
                let (bytes, _) = write_bytes(&ds, ext).unwrap();
                let back = crate::kml::read(&format!("t.{ext}"), &bytes).unwrap().remove(0).dataset;
                let id = back.field_index("id").unwrap();
                assert_eq!(back.fields[id].ty, FieldType::Text);
                for (row, text) in values.iter().enumerate() {
                    assert_eq!(back.value(row, id), &Value::Text((*text).into()));
                }
            }
        }
        let clean = text_layer(&["id"], &[&[Some(" x ")], &[Some("")], &[Some("  ")]]);
        assert!(text_notes(&clean, "kml").is_empty());
    }

    #[test]
    fn kml_says_trimmed_and_blank_text() {
        let ds = text_layer(
            &["name", "note", "code", "gone", "folder", "description"],
            &[
                &[Some(" a"), Some(" padded "), Some("1"), None, None, Some(" kept ")],
                &[Some("  "), Some(""), Some(""), None, None, Some("")],
                &[Some("b"), Some(" "), Some("2"), None, None, None],
            ],
        );
        assert_eq!(
            text_notes(&ds, "kml"),
            [
                "t: 3 text values start or end with spaces, tabs or line breaks, which reading the file back drops, in 'name', 'note'",
                "t: 2 blank text values read back as empty (null), in 'name', 'code'",
            ]
        );
        assert_eq!(text_notes(&ds, "kmz"), text_notes(&ds, "kml"));
        // What the notes say is what reading the file back does.
        let (bytes, _) = write_bytes(&ds, "kml").unwrap();
        let back = &crate::kml::read("t.kml", &bytes).unwrap()[0].dataset;
        let column = |n: &str| back.field_index(n).map(|i| back.features.iter().map(|f| f.attrs[i].clone()).collect::<Vec<_>>());
        let text = |t: &str| Value::Text(t.into());
        assert_eq!(column("name"), Some(vec![text("a"), Value::Null, text("b")]));
        assert_eq!(column("note"), Some(vec![text("padded"), text(""), text("")]));
        assert_eq!(column("code"), Some(vec![Value::Int(1), Value::Null, Value::Int(2)]));
        assert_eq!(column("gone"), Some(vec![Value::Null; 3]));
        assert_eq!(column("description"), Some(vec![text(" kept "), text(""), Value::Null]));
        let clean = text_layer(&["name", "note"], &[&[Some("a"), Some("")], &[None, Some("x")]]);
        assert!(text_notes(&clean, "kml").is_empty());
    }

    #[test]
    fn gpx_says_trimmed_and_blank_names() {
        let ds = text_layer(&["name", "note", "gone", "ele"], &[&[Some("a "), Some("x"), None, None], &[Some(""), None, None, None]]);
        assert_eq!(
            text_notes(&ds, "gpx"),
            [
                "t: 1 text value starts or ends with spaces, tabs or line breaks, which reading the file back drops, in 'name'",
                "t: 1 blank text value reads back as empty (null), in 'name'",
            ]
        );
        // GPX writes only names: one notice says the other fields, with a value first.
        assert_eq!(
            gpx_notes(&ds, name_field(&ds), "t").unwrap().iter().map(crate::loss::Note::as_str).collect::<Vec<_>>(),
            ["t: GPX holds a name for each feature, so fields weren't written: 'note', 'gone', 'ele'"]
        );
        assert!(gpx_notes(&ds, name_field(&ds), "t").unwrap().iter().all(|n| n.loss == Some(crate::loss::LossCode::DroppedValue)));
        let clean = text_layer(&["name"], &[&[Some("a")], &[None]]);
        assert!(text_notes(&clean, "gpx").is_empty());
        assert!(gpx_notes(&clean, name_field(&clean), "t").unwrap().is_empty());
        assert!(text_notes(&ds, "geojson").is_empty());
    }

    /// KML, KMZ and GPX write the first field matching `name` ignoring case as each feature's
    /// `<name>`, which reads back as `name`: a mixed-case field (`NAME`) reports that rename,
    /// an exact `name` stays quiet, and when both exist the notice matches which one became
    /// `<name>`.
    #[test]
    fn kml_kmz_and_gpx_say_mixed_case_name_field_is_renamed() {
        let layer = |names: &[&str], values: &[&str]| {
            let fields = names.iter().map(|n| Field::new(*n, FieldType::Text)).collect();
            let mut ds = Dataset::new("places", GeometryType::Point, fields);
            let attrs = values.iter().map(|v| Value::Text((*v).to_string())).collect();
            ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), attrs);
            ds
        };
        let what = |ext: &str| if ext == "gpx" { "GPX (feature name)" } else { "KML (feature name)" };

        // Mixed-case `NAME`: exactly one rename notice `'NAME' → 'name'`.
        let upper = layer(&["NAME"], &["Port"]);
        for ext in ["kml", "kmz", "gpx"] {
            let target = format!("places.{ext}");
            let notes = export_losses_notes(&upper, ext, name_field(&upper), &target).unwrap();
            assert_eq!(notes.len(), 1, "{ext}: {notes:?}");
            assert_eq!(notes[0].loss, Some(crate::loss::LossCode::ChangedFieldName), "{ext}: {notes:?}");
            assert_eq!(notes[0].as_str(), format!("{target}: 1 field name was changed to fit {}: 'NAME' → 'name'", what(ext)), "{ext}");
        }

        // Exact lowercase `name`: no notice.
        let lower = layer(&["name"], &["Port"]);
        for ext in ["kml", "kmz", "gpx"] {
            let target = format!("places.{ext}");
            let notes = export_losses_notes(&lower, ext, name_field(&lower), &target).unwrap();
            assert!(notes.is_empty(), "{ext}: {notes:?}");
        }

        // Both `NAME` and `name`, with `NAME` first: `NAME` becomes `<name>` (renamed to `name`),
        // while `name` stays in KML ExtendedData (renamed to `name_1` on read) or is dropped by GPX.
        let upper_first = layer(&["NAME", "name"], &["Upper", "Lower"]);
        for ext in ["kml", "kmz", "gpx"] {
            let target = format!("places.{ext}");
            let notes = export_losses_notes(&upper_first, ext, name_field(&upper_first), &target).unwrap();
            let renames: Vec<_> = notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::ChangedFieldName)).collect();
            assert_eq!(renames.len(), 1, "{ext}: {notes:?}");
            assert_eq!(renames[0].as_str(), format!("{target}: 1 field name was changed to fit {}: 'NAME' → 'name'", what(ext)), "{ext}");
            let (bytes, _) = write_bytes(&upper_first, ext).unwrap();
            if ext == "gpx" {
                assert_eq!(notes.len(), 2, "{ext}: {notes:?}");
                assert!(notes.iter().any(|n| n.contains("1 field wasn't written: 'name'")), "{notes:?}");
                let back = &crate::gpx::read(&target, &bytes).unwrap()[0].0;
                assert_eq!(back.value(0, back.field_index("name").unwrap()), &Value::Text("Upper".into()));
            } else {
                assert_eq!(notes.len(), 1, "{ext}: {notes:?}");
                let read = &crate::kml::read(&target, &bytes).unwrap()[0];
                assert_eq!(read.dataset.value(0, read.dataset.field_index("name").unwrap()), &Value::Text("Upper".into()));
                assert_eq!(read.dataset.value(0, read.dataset.field_index("name_1").unwrap()), &Value::Text("Lower".into()));
                assert!(read.report.messages.iter().any(|m| m.contains("'name' → 'name_1'")), "{:?}", read.report.messages);
            }
        }

        // Both `name` and `NAME`, with `name` first: `name` stays `name` (no export rename notice),
        // while `NAME` is renamed to `NAME_1` on KML read or dropped by GPX.
        let lower_first = layer(&["name", "NAME"], &["Lower", "Upper"]);
        for ext in ["kml", "kmz", "gpx"] {
            let target = format!("places.{ext}");
            let notes = export_losses_notes(&lower_first, ext, name_field(&lower_first), &target).unwrap();
            assert!(notes.iter().all(|n| n.loss != Some(crate::loss::LossCode::ChangedFieldName)), "{ext}: {notes:?}");
            let (bytes, _) = write_bytes(&lower_first, ext).unwrap();
            if ext == "gpx" {
                assert_eq!(notes.len(), 1, "{ext}: {notes:?}");
                assert!(notes[0].contains("1 field wasn't written: 'NAME'"), "{notes:?}");
                let back = &crate::gpx::read(&target, &bytes).unwrap()[0].0;
                assert_eq!(back.value(0, back.field_index("name").unwrap()), &Value::Text("Lower".into()));
            } else {
                assert!(notes.is_empty(), "{ext}: {notes:?}");
                let read = &crate::kml::read(&target, &bytes).unwrap()[0];
                assert_eq!(read.dataset.value(0, read.dataset.field_index("name").unwrap()), &Value::Text("Lower".into()));
                assert_eq!(read.dataset.value(0, read.dataset.field_index("NAME_1").unwrap()), &Value::Text("Upper".into()));
                assert!(read.report.messages.iter().any(|m| m.contains("'NAME' → 'NAME_1'")), "{:?}", read.report.messages);
            }
        }
    }

    /// A placemark or waypoint reading skips (no coordinate in range, or a line of one point)
    /// holds nothing that comes back.
    #[test]
    fn kml_and_gpx_count_only_features_reading_keeps() {
        let mut ds = text_layer(&["name", "note"], &[&[Some("a"), None]]);
        ds.push(Some(Geometry::Point(Coord::new(200.0, 0.0))), vec![Value::Text(" off ".into()), Value::Text(" x".into())]);
        ds.push(Some(Geometry::MultiPoint(vec![])), vec![Value::Text("".into()), Value::Text("".into())]);
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0)]])), vec![Value::Text(" ".into()), Value::Text(" ".into())]);
        // 'note' has values only where reading skips the placemark: its padded text doesn't come
        // back, but its name still gives a column, of nulls. The skipped placemarks are said.
        let unread =
            |n: &str| format!("t: {n} written but won't read back: no coordinate is inside longitude/latitude, or too few for the shape");
        assert_eq!(text_notes(&ds, "kml"), [unread("3 features are")]);
        let (bytes, _) = write_bytes(&ds, "kml").unwrap();
        let layers = crate::kml::read("t.kml", &bytes).unwrap();
        assert_eq!(layers.len(), 1);
        let back = &layers[0].dataset;
        assert_eq!(back.features.len(), 1);
        assert_eq!(back.field_index("note").map(|i| back.value(0, i).to_value()), Some(Value::Null));
        // GPX doesn't write the empty multipoint (said as left out); the other two it skips.
        assert_eq!(text_notes(&ds, "gpx"), [unread("2 features are")]);
        let (bytes, _) = write_bytes(&ds, "gpx").unwrap();
        let read = crate::gpx::read("t.gpx", &bytes).unwrap();
        // One waypoint, and no track (its lone point, unnamed, is among the track points).
        let count = |name: &str| read.iter().find(|(d, _)| d.name == name).map(|(d, _)| d.features.len());
        assert_eq!((count("t waypoints"), count("t tracks")), (Some(1), None));
        // The same values in a feature reading keeps are said.
        let kept = text_layer(&["name", "note"], &[&[Some(" off "), Some(" x")]]);
        assert_eq!(text_notes(&kept, "kml").len(), 1);
        assert_eq!(text_notes(&kept, "gpx").len(), 1);
    }

    /// A KML name field not called `name` is the placemark's name and its own extended data
    /// column, read with a type from its values: each value is counted once.
    #[test]
    fn a_kml_name_field_of_another_name_counts_each_value_once() {
        let ds = text_layer(&["title", "other"], &[&[Some(" a"), Some("x")], &[Some(""), Some("y")], &[Some("5"), Some("z")]]);
        let losses = |ds: &Dataset| TextLosses::of(&ds.features, &ds.fields, ds.geometry_type, "kml", Some(0)).notes(&ds.fields, "t");
        // In the name, " a" is trimmed and "" null; in 'title', a text column, " a" is trimmed too,
        // the same value.
        assert_eq!(
            losses(&ds).iter().map(crate::loss::Note::as_str).collect::<Vec<_>>(),
            [
                "t: 1 text value starts or ends with spaces, tabs or line breaks, which reading the file back drops, in 'title'",
                "t: 1 blank text value reads back as empty (null), in 'title'",
            ]
        );
        let back = crate::interop::to_kml(&ds, Some(0)).unwrap();
        let read = &crate::kml::read("t.kml", back.as_bytes()).unwrap()[0].dataset;
        let column = |n: &str| read.field_index(n).map(|i| read.features.iter().map(|f| f.attrs[i].clone()).collect::<Vec<_>>());
        let text = |t: &str| Value::Text(t.into());
        assert_eq!(column("name"), Some(vec![text("a"), Value::Null, text("5")]));
        assert_eq!(column("title"), Some(vec![text("a"), text(""), text("5")]));
        let clean = text_layer(&["title"], &[&[Some("a")], &[Some("b")]]);
        assert!(losses(&clean).is_empty());
    }

    /// A KML name field's placemark name is trimmed even when its own extended data column reads
    /// as numbers, which keeps the padded number as a number.
    #[test]
    fn a_kml_name_of_numbers_is_still_trimmed() {
        let ds = text_layer(&["code"], &[&[Some(" 5")], &[Some("6")]]);
        let losses = |ds: &Dataset| TextLosses::of(&ds.features, &ds.fields, ds.geometry_type, "kml", Some(0)).notes(&ds.fields, "t");
        assert_eq!(
            losses(&ds).iter().map(crate::loss::Note::as_str).collect::<Vec<_>>(),
            ["t: 1 text value starts or ends with spaces, tabs or line breaks, which reading the file back drops, in 'code'"]
        );
        let back = crate::interop::to_kml(&ds, Some(0)).unwrap();
        let read = &crate::kml::read("t.kml", back.as_bytes()).unwrap()[0].dataset;
        let column = |n: &str| read.field_index(n).map(|i| read.features.iter().map(|f| f.attrs[i].clone()).collect::<Vec<_>>());
        assert_eq!(column("name"), Some(vec![Value::Text("5".into()), Value::Text("6".into())]));
        assert_eq!(column("code"), Some(vec![Value::Int(5), Value::Int(6)]));
        let clean = text_layer(&["code"], &[&[Some("5")], &[Some("6")]]);
        assert!(losses(&clean).is_empty());
    }

    #[test]
    fn csv_counts_only_whitespace_values_that_numeric_typing_loses() {
        let csv = "value,note\n1,keep\n\" \",\" \"\n\"  \",two\n\"\t\",three\n\" \t \",four\n,empty\n<Null>,marker\n";
        let (ds, report) = read_csv(csv, "typed").unwrap();
        assert_eq!(ds.fields[0].ty, FieldType::Integer);
        assert_eq!(ds.value(1, 0), &Value::Null);
        assert_eq!(ds.value(1, 1), &Value::Text(" ".into()));
        let losses = report.messages.iter().filter(|n| n.contains("whitespace-only")).collect::<Vec<_>>();
        assert_eq!(losses.len(), 1, "{:?}", report.messages);
        assert_eq!(losses[0].loss, Some(crate::loss::LossCode::DroppedValue));
        assert_eq!(losses[0].as_str(), "4 whitespace-only values were read as empty (null), in 'value'");
        let (_, clean) = read_csv("value,note\n1,keep\n,empty\n", "clean").unwrap();
        assert!(clean.messages.iter().all(|n| !n.contains("whitespace-only")));
    }

    fn grouped_notes(report: &ReadReport) -> Vec<&str> {
        report.messages.iter().map(crate::loss::Note::as_str).collect()
    }

    #[test]
    fn csv_reads_comma_thousands_as_numbers_and_says_so() {
        let csv = "name,lon,lat,affected\nA,0.5,0.5,\"12,345\"\nB,2.5,0.5,\"1,234,567\"\nC,4.5,0.5,900\n";
        let (ds, report) = read_csv(csv, "points").unwrap();
        assert_eq!(ds.fields[3].ty, FieldType::Integer);
        let column: Vec<_> = (0..3).map(|r| ds.value(r, 3).to_value()).collect();
        assert_eq!(column, [Value::Int(12345), Value::Int(1234567), Value::Int(900)]);
        assert_eq!(grouped_notes(&report), ["'affected': read as numbers, ',' taken as thousands separator (3 values)"]);
        assert!(report.messages.iter().all(|n| n.loss.is_none()));
    }

    #[test]
    fn csv_reads_dot_thousands_and_decimal_commas_as_doubles() {
        let csv = "id,n\na,\"1.234.567\"\nb,\"12,5\"\nc,7\n";
        let (ds, report) = read_csv(csv, "t").unwrap();
        assert_eq!(ds.fields[1].ty, FieldType::Double);
        let column: Vec<_> = (0..3).map(|r| ds.value(r, 1).to_value()).collect();
        assert_eq!(column, [Value::Float(1234567.0), Value::Float(12.5), Value::Float(7.0)]);
        assert_eq!(grouped_notes(&report), ["'n': read as numbers, '.' taken as thousands separator (3 values)"]);
    }

    #[test]
    fn csv_grouped_numbers_keep_nulls_signs_and_decimals() {
        let csv = "id,n\na,\"-1,234,567\"\nb,\n c ,\" +2,000.5 \"\nd,<Null>\n";
        let (ds, report) = read_csv(csv, "t").unwrap();
        assert_eq!(ds.fields[1].ty, FieldType::Double);
        let column: Vec<_> = (0..4).map(|r| ds.value(r, 1).to_value()).collect();
        assert_eq!(column, [Value::Float(-1234567.0), Value::Null, Value::Float(2000.5), Value::Null]);
        assert!(
            grouped_notes(&report).contains(&"'n': read as numbers, ',' taken as thousands separator (2 values)"),
            "{:?}",
            report.messages
        );
    }

    #[test]
    fn csv_keeps_ambiguous_grouped_columns_as_text_and_says_why() {
        let (ds, report) = read_csv("id,affected\na,\"1,234\"\nb,\"5,678\"\n", "t").unwrap();
        assert_eq!(ds.fields[1].ty, FieldType::Text);
        assert_eq!(ds.value(0, 1), &Value::Text("1,234".into()));
        assert_eq!(grouped_notes(&report), ["'affected' kept as text: '1,234' could be 1234 or 1.234 (2 values)"]);
    }

    #[test]
    fn csv_keeps_mixed_grouped_columns_as_text_and_says_why() {
        let (ds, report) = read_csv("id,affected\na,\"1,234,567\"\nb,\"2,000,000\"\nc,n/a\n", "t").unwrap();
        assert_eq!(ds.fields[1].ty, FieldType::Text);
        assert_eq!(grouped_notes(&report), ["'affected' kept as text: 2 values look like grouped numbers and 1 doesn't ('n/a')"]);
        let (_, report) = read_csv("id,affected\na,\"1,234,567\"\nb,n/a\n", "t").unwrap();
        assert_eq!(grouped_notes(&report), ["'affected' kept as text: 1 value looks like a grouped number and 1 doesn't ('n/a')"]);
        // A plain number fits the grouping but isn't a grouped one, so it isn't counted as one.
        let (ds, report) = read_csv("id,affected\na,\"1,234,567\"\nb,7\nc,n/a\n", "t").unwrap();
        assert_eq!(ds.fields[1].ty, FieldType::Text);
        assert_eq!(grouped_notes(&report), ["'affected' kept as text: 1 value looks like a grouped number and 1 doesn't ('n/a')"]);
        // The two groupings in one column don't agree with each other.
        let (ds, report) = read_csv("id,n\na,\"1,234,567\"\nb,\"1.234.567\"\n", "t").unwrap();
        assert_eq!(ds.fields[1].ty, FieldType::Text);
        assert_eq!(
            grouped_notes(&report),
            ["'n' kept as text: '1,234,567' reads only with ',' and '1.234.567' only with '.' as the thousands separator"]
        );
        // A value neither reading holds is the one that doesn't count.
        let (_, report) = read_csv("id,n\na,\"1,234,567\"\nb,\"1.234.567\"\nc,n/a\n", "t").unwrap();
        assert_eq!(grouped_notes(&report), ["'n' kept as text: 2 values look like grouped numbers and 1 doesn't ('n/a')"]);
    }

    /// A value only one grouping reads tells the column's grouping, as `1.5` does for `1,234`.
    #[test]
    fn csv_reads_a_column_by_the_grouping_its_other_values_rule_out() {
        let (ds, report) = read_csv("id,n\na,\"1,234\"\nb,\"1.5\"\n", "t").unwrap();
        assert_eq!(ds.fields[1].ty, FieldType::Double);
        assert_eq!((ds.value(0, 1), ds.value(1, 1)), (crate::ValueRef::Float(1234.0), crate::ValueRef::Float(1.5)));
        assert_eq!(grouped_notes(&report), ["'n': read as numbers, ',' taken as thousands separator (2 values)"]);
        // The mirror: `12,5` can only be a decimal comma, so `1,234` is 1.234.
        let (ds, _) = read_csv("id,n\na,\"1,234\"\nb,\"12,5\"\n", "t").unwrap();
        assert_eq!((ds.value(0, 1), ds.value(1, 1)), (crate::ValueRef::Float(1.234), crate::ValueRef::Float(12.5)));
    }

    /// Dotted codes are not thousands separators unless the column also has a decimal comma.
    #[test]
    fn csv_keeps_dotted_codes_as_text_without_a_decimal_comma() {
        let (ds, report) = read_csv("id,part\na,100.200.300\nb,\"200.300.400\"\n", "t").unwrap();
        assert_eq!(ds.fields[1].ty, FieldType::Text);
        assert_eq!(ds.value(0, 1), &Value::Text("100.200.300".into()));
        assert!(report.messages.is_empty(), "{:?}", report.messages);
        let (ds, _) = read_csv("id,n\na,\"1.234,5\"\nb,\"100.200.300\"\n", "t").unwrap();
        assert_eq!(ds.fields[1].ty, FieldType::Double);
        assert_eq!(ds.value(0, 1), &Value::Float(1234.5));
        assert_eq!(ds.value(1, 1), &Value::Float(100200300.0));
    }

    #[test]
    fn csv_ordinary_columns_say_nothing_about_grouped_numbers() {
        let csv = "name,count,ratio,note\nA,1,0.5,\"Smith, John\"\nB,2,1.25,3.141\nC,3,2,n/a\n";
        let (ds, report) = read_csv(csv, "t").unwrap();
        let types: Vec<_> = ds.fields.iter().map(|f| f.ty).collect();
        assert_eq!(types, [FieldType::Text, FieldType::Integer, FieldType::Double, FieldType::Text]);
        assert!(report.messages.is_empty(), "{:?}", report.messages);
        // Codes with leading zeros stay text, without a note.
        let (ds, report) = read_csv("zip\n01234\n\"2,000,000\"\n", "t").unwrap();
        assert_eq!(ds.fields[0].ty, FieldType::Text);
        assert_eq!(grouped_notes(&report).len(), 1);
    }

    /// Every way into a CSV (text, bytes, gzip, a zip's member) types a grouped column alike.
    #[test]
    fn csv_routes_read_grouped_numbers_alike() {
        let csv = "id,affected\na,\"12,345\"\nb,\"1,234,567\"\n";
        let expect = |(ds, report): (Dataset, ReadReport), route: &str| {
            assert_eq!(ds.fields[1].ty, FieldType::Integer, "{route}");
            assert_eq!(ds.value(1, 1), &Value::Int(1234567), "{route}");
            assert!(grouped_notes(&report).iter().any(|n| n.contains("read as numbers")), "{route}: {:?}", report.messages);
        };
        expect(read_csv(csv, "t").unwrap(), "text");
        expect(read_delimited_bytes("t.csv", csv.as_bytes(), &CsvOptions::default()).unwrap(), "bytes");
        expect(read_bytes("t.csv", csv.as_bytes()).unwrap(), "read_bytes");
    }

    /// Grouped columns among other columns are each read by their own place, whichever columns come between.
    #[test]
    fn csv_reads_grouped_columns_by_position_among_other_columns() {
        let csv = "a,t,b,u,c\n\"1,234,567\",x,\"2,500.5\",y,3\n\"8,000,000\",z,,w,\"4,000,000\"\n";
        let (ds, report) = read_csv(csv, "t").unwrap();
        let row = |r: usize| (0..5).map(|c| ds.value(r, c).to_value()).collect::<Vec<_>>();
        let text = |s: &str| Value::Text(s.into());
        assert_eq!(row(0), [Value::Int(1234567), text("x"), Value::Float(2500.5), text("y"), Value::Int(3)]);
        assert_eq!(row(1), [Value::Int(8000000), text("z"), Value::Null, text("w"), Value::Int(4000000)]);
        // Three columns of one kind are said once, with their count and names.
        assert_eq!(
            grouped_notes(&report),
            ["columns 'a', 'b', 'c' read as numbers, thousands separators taken out (3 occurrence(s))"],
            "{:?}",
            report.messages
        );
        assert_eq!(report.messages[0].tally.as_ref().and_then(|t| t.count), Some(3));
    }

    /// A grouped number written with a zero fraction is held only exactly, as one without it is.
    #[test]
    fn csv_keeps_inexact_grouped_whole_numbers_as_text_with_a_zero_fraction() {
        for cell in ["12,345,678,901,234,567,000.0", "12,345,678,901,234,567,000"] {
            let (ds, report) = read_csv(&format!("id,n\na,\"{cell}\"\nb,\"1,234,567\"\n"), "t").unwrap();
            assert_eq!(ds.fields[1].ty, FieldType::Text, "{cell}");
            assert_eq!(ds.value(0, 1), &Value::Text(cell.into()), "{cell}");
            assert_eq!(grouped_notes(&report), ["'n' kept as text: its grouped numbers are too long to hold exactly"], "{cell}");
        }
        // A whole number a Double holds exactly is read, with or without its zeros.
        let (ds, _) = read_csv("id,n\na,\"1,234,567.0\"\nb,\"2,000,000\"\n", "t").unwrap();
        assert_eq!(ds.fields[1].ty, FieldType::Double);
        assert_eq!(ds.value(0, 1), &Value::Float(1234567.0));
    }

    /// The notes about grouped numbers keep each column's name, so they count against the memory allowance like the names do.
    #[test]
    fn csv_charges_grouped_notes_to_the_memory_allowance() {
        let width = 64;
        let header = (0..width).map(|i| format!("{}{i}", "h".repeat(400))).collect::<Vec<_>>().join(",");
        let row = |cell: &str| vec![cell; width].join(",");
        let text = |cell: &str| format!("{header}\n{}\n{}\n", row(cell), row(cell));
        let opts = CsvOptions { delimiter: Some(b','), ..CsvOptions::default() };
        let reads = |text: &str, mut budget: usize| read_delimited_bytes_budget("t.csv", text.as_bytes(), &opts, &mut budget);
        // The least that reads the same table with no note to keep.
        let plain = text("\"x\"");
        let (mut low, mut high) = (0usize, 64 << 20);
        while low + 1 < high {
            let mid = low + (high - low) / 2;
            if reads(&plain, mid).is_ok() { high = mid } else { low = mid }
        }
        let ambiguous = text("\"1,234\"");
        let (ds, report) = reads(&ambiguous, high + 4 * width * 400).unwrap();
        assert_eq!(ds.fields.len(), width);
        // One note for all the columns, naming the first few.
        let notes = grouped_notes(&report);
        assert_eq!(notes.len(), 1, "{notes:?}");
        let name = format!("'{}…'", "h".repeat(20));
        assert!(notes[0].starts_with(&format!("columns {name}, {name}, {name} and 61 more kept as text")), "{notes:?}");
        assert!(notes[0].ends_with("(64 occurrence(s))"), "{notes:?}");
        assert!(matches!(reads(&ambiguous, high), Err(DataError::Format(e)) if e.contains("memory budget")));
        let (_, clean) = reads(&plain, high).unwrap();
        assert!(clean.messages.is_empty());
    }

    /// CSV and dBase read text `<Null>`, in any case and with spaces around it, as null.
    #[test]
    fn csv_and_shapefile_say_text_null_markers() {
        let mut ds = text_layer(&["note"], &[&[Some("<Null>")], &[Some(" <null> ")], &[Some("x")], &[Some("")]]);
        ds.features.edit_rows(|rows| {
            rows.retain(|f| f.geometry.is_some());
        });
        for ext in ["csv", "zip"] {
            let said = "t: 3 text values, blank or Null in angle brackets, read back as empty (null), in 'note'";
            assert_eq!(text_notes(&ds, ext), [said], "{ext}");
            // The redactor reads `<Null>` as a body's start, so the notice names the marker without brackets (#4220).
            assert_eq!(crate::diagnostics::redact(said), said);
            let (bytes, _) = write_bytes(&ds, ext).unwrap();
            let (back, _) = read_bytes(&format!("t.{ext}"), &bytes).unwrap();
            let i = back.field_index("note").unwrap();
            let values: Vec<_> = back.features.iter().map(|f| f.attrs[i].clone()).collect();
            assert_eq!(values, [Value::Null, Value::Null, Value::Text("x".into()), Value::Null], "{ext}");
        }
        // Text that only looks like the marker comes back as it is.
        let mut clean = text_layer(&["note"], &[&[Some("Null")], &[Some("<Null>x")]]);
        clean.features.edit_rows(|rows| {
            rows.retain(|f| f.geometry.is_some());
        });
        assert!(text_notes(&clean, "csv").is_empty());
        assert!(text_notes(&clean, "zip").is_empty());
    }

    /// GPX writes a waypoint for each point of a multipoint, each with the name: reading trims each
    /// copy, and the value is counted once. The point out of range is a vertex that doesn't read
    /// back.
    #[test]
    fn gpx_counts_a_multipoints_name_once() {
        let mut ds = Dataset::new("t", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        let points = vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0), Coord::new(200.0, 0.0)];
        ds.push(Some(Geometry::MultiPoint(points)), vec![Value::Text(" a".into())]);
        assert_eq!(
            text_notes(&ds, "gpx"),
            [
                "t: 1 text value starts or ends with spaces, tabs or line breaks, which reading the file back drops, in 'name'",
                "t: 1 vertex won't read back with the features kept: outside longitude/latitude, or in a part left with too few to keep",
            ]
        );
        let (bytes, _) = write_bytes(&ds, "gpx").unwrap();
        let read = crate::gpx::read("t.gpx", &bytes).unwrap();
        let (waypoints, _) = read.iter().find(|(d, _)| d.name == "t waypoints").unwrap();
        let names: Vec<_> = waypoints.features.iter().map(|f| f.attrs[0].clone()).collect();
        assert_eq!(names, [Value::Text("a".into()), Value::Text("a".into())]);
        ds.features.edit_rows(|rows| {
            rows[0].attrs = vec![Value::Text("a".into())];
        });
        ds.features.set_geometry(
            0,
            Some(Geometry::MultiPoint(vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)])),
            &mut crate::ZmDrops::default(),
        );
        assert!(text_notes(&ds, "gpx").is_empty());
    }

    /// KML and GPX readers drop a vertex outside longitude/latitude one at a time, and a part left
    /// with too few: the features kept lose those vertices, which are counted.
    #[test]
    fn kml_and_gpx_count_vertices_that_dont_read_back() {
        let c = Coord::new;
        let geometries = [
            // One vertex out of range; the line keeps two.
            Geometry::Line(vec![vec![c(0.0, 0.0), c(200.0, 0.0), c(1.0, 1.0)]]),
            // A second part left with one vertex is dropped whole: 2 vertices.
            Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 1.0)], vec![c(2.0, 2.0), c(0.0, 95.0)]]),
            // Two points of three out of range.
            Geometry::MultiPoint(vec![c(0.0, 0.0), c(181.0, 0.0), c(0.0, -91.0)]),
        ];
        let mut ds = Dataset::new("t", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
        for g in geometries {
            ds.push(Some(g), vec![Value::Text("a".into())]);
        }
        let vertices = |n: usize| {
            format!(
                "t: {n} vertices won't read back with the features kept: outside longitude/latitude, or in a part left with too few to keep"
            )
        };
        assert_eq!(text_notes(&ds, "kml"), [vertices(5)]);
        assert_eq!(text_notes(&ds, "gpx"), [vertices(5)]);
        // Reading the file back keeps the other 5 of the 10 vertices written.
        let (bytes, _) = write_bytes(&ds, "kml").unwrap();
        let read = crate::kml::read("t.kml", &bytes).unwrap();
        let kept: usize = read.iter().flat_map(|l| &l.dataset.features).filter_map(|f| f.geometry()).map(Geometry::coord_count).sum();
        assert_eq!(kept, 10 - 5);
        // A polygon: an outer ring of four in range keeps them; a hole left with two is dropped
        // (4 vertices), and a part whose outer ring is left with two is dropped with its hole.
        let square = |x: f64| vec![c(x, 0.0), c(x + 1.0, 0.0), c(x + 1.0, 1.0), c(x, 0.0)];
        let polygon = Geometry::Polygon(vec![
            vec![square(0.0), vec![c(0.1, 0.1), c(200.0, 0.0), c(200.0, 1.0), c(0.1, 0.1)]],
            vec![vec![c(2.0, 0.0), c(300.0, 0.0), c(300.0, 1.0), c(2.0, 1.0)], square(2.0)],
        ]);
        let mut ds = Dataset::new("t", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
        ds.push(Some(polygon), vec![Value::Text("a".into())]);
        assert_eq!(text_notes(&ds, "kml"), [vertices(12)]);
        let (bytes, _) = write_bytes(&ds, "kml").unwrap();
        let read = crate::kml::read("t.kml", &bytes).unwrap();
        assert_eq!(read[0].dataset.features[0].geometry, Some(Geometry::Polygon(vec![vec![square(0.0)]])));
        // GPX writes the outer rings as a track: the second is left with two, so isn't dropped.
        assert_eq!(text_notes(&ds, "gpx"), [vertices(2)]);
        // In range, nothing is said.
        let mut clean = Dataset::new("t", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
        clean.push(Some(Geometry::Line(vec![vec![c(0.0, 0.0), c(180.0, 90.0)]])), vec![Value::Text("a".into())]);
        clean.push(Some(Geometry::MultiPoint(vec![c(-180.0, -90.0), c(1.0, 1.0)])), vec![Value::Text("b".into())]);
        clean.push(Some(Geometry::Polygon(vec![vec![square(0.0), square(0.0)]])), vec![Value::Text("c".into())]);
        assert!(text_notes(&clean, "kml").is_empty());
        assert!(text_notes(&clean, "gpx").is_empty());
    }

    /// KML reads a layer for each kind of geometry and types each one's columns apart: a blank in
    /// the points' column of numbers reads as null, one in the lines' column of text doesn't.
    #[test]
    fn kml_types_each_kind_of_geometry_apart() {
        let line = || Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)]]));
        let point = |x: f64| Some(Geometry::Point(Coord::new(x, 1.0)));
        let mut ds = Dataset::new("t", GeometryType::Point, vec![Field::new("code", FieldType::Text)]);
        for (g, v) in [(point(0.0), "1"), (point(1.0), ""), (line(), "x"), (line(), "")] {
            ds.push(g, vec![Value::Text(v.into())]);
        }
        assert_eq!(text_notes(&ds, "kml"), ["t: 1 blank text value reads back as empty (null), in 'code'"]);
        let (bytes, _) = write_bytes(&ds, "kml").unwrap();
        let layers = crate::kml::read("t.kml", &bytes).unwrap();
        let code = |l: usize| {
            let d = &layers[l].dataset;
            let i = d.field_index("code").unwrap();
            d.features.iter().map(|f| f.attrs[i].clone()).collect::<Vec<_>>()
        };
        assert_eq!(code(0), [Value::Int(1), Value::Null]);
        assert_eq!(code(1), [Value::Text("x".into()), Value::Text("".into())]);
        // Lines alone: their blank is kept.
        ds.features.edit_rows(|rows| {
            rows.retain(|f| matches!(f.geometry, Some(Geometry::Line(_))));
        });
        assert!(text_notes(&ds, "kml").is_empty());
    }

    /// A streamed CSV export adds up its chunks' text losses to the whole layer's, and types a
    /// column over all of them: 'code' reads as numbers only from the second chunk on.
    #[test]
    fn text_losses_of_chunks_add_up_to_the_whole_layer() {
        let ds = text_layer(
            &["note", "code"],
            &[&[Some(""), Some(" ")], &[Some("  "), Some("")], &[Some("x"), Some("12")], &[None, Some("  ")]],
        );
        let whole = TextLosses::of(&ds.features, &ds.fields, ds.geometry_type, "csv", None);
        for size in 1..=ds.features.len() {
            let mut sum = TextLosses::default();
            for chunk in ds.features.chunks(size) {
                sum += TextLosses::of(chunk.iter().map(crate::Feature::as_row), &ds.fields, ds.geometry_type, "csv", None);
            }
            assert_eq!(sum, whole, "chunks of {size}");
        }
        assert_eq!(
            whole.notes(&ds.fields, "t").iter().map(crate::loss::Note::as_str).collect::<Vec<_>>(),
            ["t: 5 blank text values read back as empty (null), in 'note', 'code'"]
        );
        assert!(whole.notes(&ds.fields, "t").iter().all(|n| n.loss == Some(crate::loss::LossCode::DroppedValue)));
        // Alone, the first chunk's 'code' is text, which keeps its spaces.
        let first = TextLosses::of(ds.features.rows().take(1), &ds.fields, ds.geometry_type, "csv", None);
        assert_eq!(
            first.notes(&ds.fields, "t").iter().map(crate::loss::Note::as_str).collect::<Vec<_>>(),
            ["t: 1 blank text value reads back as empty (null), in 'note'"]
        );
        // A column that is Text skips the values after, and chunks still add up to the whole: a
        // whole number past a Double's digits, alone a chunk's Integer, is Text after text.
        let wide = text_layer(&["id"], &[&[Some("abc")], &[Some("9007199254740993")], &[Some(" ")]]);
        let whole = TextLosses::of(&wide.features, &wide.fields, wide.geometry_type, "csv", None);
        for size in 1..=wide.features.len() {
            let mut sum = TextLosses::default();
            for chunk in wide.features.chunks(size) {
                sum += TextLosses::of(chunk.iter().map(crate::Feature::as_row), &wide.fields, wide.geometry_type, "csv", None);
            }
            assert_eq!(sum, whole, "chunks of {size}");
        }
        assert_eq!(whole.notes(&wide.fields, "t"), Vec::<String>::new());
        // The NUL and apostrophe counts add up too (#2415).
        for (ext, layer, said) in [
            ("csv", text_layer(&["note"], &[&[Some("'=x")], &[Some("y")], &[Some("'+z")]]), "2 text values start with an apostrophe"),
            ("shp", text_layer(&["note"], &[&[Some("a\0b")], &[Some("y")], &[Some("ab \0c")]]), "2 text values hold a NUL"),
        ] {
            let whole = TextLosses::of(&layer.features, &layer.fields, layer.geometry_type, ext, None);
            for size in 1..=layer.features.len() {
                let mut sum = TextLosses::default();
                for chunk in layer.features.chunks(size) {
                    sum += TextLosses::of(chunk.iter().map(crate::Feature::as_row), &layer.fields, layer.geometry_type, ext, None);
                }
                assert_eq!(sum, whole, "{ext}: chunks of {size}");
            }
            let notes = whole.notes(&layer.fields, "t");
            assert!(notes.iter().any(|n| n.contains(said)), "{ext}: {notes:?}");
        }
    }

    /// GPX names fields with values before fields of nulls, so a field that lost data isn't
    /// hidden behind "and N more".
    #[test]
    fn gpx_names_fields_with_values_first() {
        let mut fields: Vec<_> = (1..=5).map(|i| Field::new(format!("empty{i}"), FieldType::Text)).collect();
        fields.push(Field::new("population", FieldType::Integer));
        let mut ds = Dataset::new("t", GeometryType::Point, fields);
        let mut attrs = vec![Value::Null; 5];
        attrs.push(Value::Int(7));
        ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), attrs);
        let notes = gpx_notes(&ds, None, "t.gpx").unwrap();
        assert!(notes[0].contains("written: 'population', 'empty1'") && notes[0].ends_with("and 1 more"), "{notes:?}");
    }

    #[test]
    fn kml_and_kmz_keep_fields_without_values_in_exported_placemarks() {
        let mut ds =
            Dataset::new("parcels", GeometryType::Point, vec![Field::new("a", FieldType::Integer), Field::new("empty", FieldType::Text)]);
        ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Int(1), Value::Null]);
        ds.push(None, vec![Value::Int(2), Value::Text("no placemark".into())]);
        for ext in ["kml", "kmz"] {
            let target = format!("parcels.{ext}");
            let (bytes, _) = write_bytes(&ds, ext).unwrap();
            let back = &crate::kml::read(&target, &bytes).unwrap()[0].dataset;
            assert!(back.field_index("a").is_some());
            let empty = back.field_index("empty").unwrap();
            assert_eq!(back.features.value(0, empty), &Value::Null);
            assert!(export_losses_notes(&ds, ext, None, &target).unwrap().is_empty());
        }
        // An empty declaration that coalesces with a fixed KML column still needs its notice.
        for name in ["NAME", "Folder", "STYLE", "folder", "description"] {
            let mut reserved = Dataset::new("reserved", GeometryType::Point, vec![Field::new(name, FieldType::Integer)]);
            reserved.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Null]);
            let notes = export_losses_notes(&reserved, "kml", None, "reserved.kml").unwrap();
            assert!(
                notes.iter().any(|n| n.contains(&format!("KML omitted 1 field with no values in the placemarks written ('{name}')"))),
                "{notes:?}"
            );
        }
        ds.push(Some(Geometry::Point(Coord::new(3.0, 4.0))), vec![Value::Int(3), Value::Text("present".into())]);
        assert!(export_losses_notes(&ds, "kml", None, "parcels.kml").unwrap().is_empty());
        // Held in a projected system, its places are checked in the longitude/latitude the file
        // holds: none is out of range there, so none is said not to read back.
        let mut held = ds.clone();
        held.hold_in(Crs::Epsg(32631)).unwrap();
        for ext in ["kml", "gpx"] {
            let notes = export_losses_notes(&held, ext, None, &format!("parcels.{ext}")).unwrap();
            assert!(notes.iter().all(|n| n.loss != Some(crate::loss::LossCode::DroppedFeature)), "{ext}: {notes:?}");
        }
        // Even when no placed feature has a value, its field declaration is retained.
        held.push(Some(Geometry::Point(Coord::new(1e12, 0.0))), vec![Value::Int(4), Value::Text("lost".into())]);
        held.features.set_value(2, 1, Value::Null);
        let notes = export_losses_notes(&held, "kml", None, "parcels.kml").unwrap();
        assert!(notes.iter().all(|n| !n.contains("KML omitted")), "{notes:?}");
    }

    /// A point layer's fields named like coordinates keep their values when its CSV is read back:
    /// the coordinate columns come first, so reading takes them, not the fields. (Reading keeps the
    /// coordinate columns as fields too.)
    #[test]
    fn csv_fields_named_like_coordinates_stay_fields() {
        let names = ["lat", "x", "longitude"];
        let fields: Vec<Field> = names.iter().map(|n| Field::new(*n, FieldType::Double)).collect();
        let mut ds = Dataset::new("t", GeometryType::Point, fields);
        ds.push(Some(Geometry::Point(Coord::new(20.0, 10.0))), vec![Value::Float(1.5), Value::Float(2.5), Value::Float(3.5)]);
        let out = to_csv(&ds).unwrap();
        assert_eq!(out.lines().next(), Some("lon,latitude,lat,x,longitude"), "{out}");
        let (back, _) = read_csv(&out, "t").unwrap();
        assert_eq!(back.features[0].geometry, Some(Geometry::Point(Coord::new(20.0, 10.0))));
        for (name, v) in names.iter().zip([1.5, 2.5, 3.5]) {
            let i = back.field_index(name).unwrap();
            assert_eq!(back.value(0, i), &Value::Float(v), "{name}");
        }
        // A name with spaces around it is the name reading gives it.
        let mut padded = Dataset::new("t", GeometryType::Point, vec![Field::new(" longitude ", FieldType::Double)]);
        padded.push(Some(Geometry::Point(Coord::new(20.0, 10.0))), vec![Value::Float(1.5)]);
        let out = to_csv(&padded).unwrap();
        assert_eq!(out.lines().next(), Some("lon,latitude, longitude "), "{out}");
        let (back, _) = read_csv(&out, "t").unwrap();
        assert_eq!(back.features[0].geometry, Some(Geometry::Point(Coord::new(20.0, 10.0))));
        assert_eq!(back.value(0, back.field_index("longitude").unwrap()), &Value::Float(1.5));
    }

    #[test]
    fn csv_generic_coordinate_name_collisions_keep_geometry_on_reimport() {
        let names = ["longitude", "lon", "lng", "long", "latitude", "lat"];
        let mut ds = Dataset::new("t", GeometryType::Point, names.iter().map(|n| Field::new(*n, FieldType::Double)).collect());
        ds.push(
            Some(Geometry::Point(Coord::new(20.0, 10.0))),
            vec![Value::Float(40.0), Value::Float(40.0), Value::Float(40.0), Value::Float(40.0), Value::Float(50.0), Value::Float(50.0)],
        );
        let text = to_csv(&ds).unwrap();
        assert!(text.starts_with("lon_dd,lat_dd,"), "{text}");
        let (back, _) = read_csv(&text, "back").unwrap();
        assert_eq!(back.features[0].geometry, ds.features[0].geometry);
        assert!(export_losses_notes(&ds, "csv", None, "t.csv").unwrap().is_empty());
    }

    /// A point layer with a field of every longitude name has its longitudes in a column reading
    /// doesn't take, and its export says so; one with a name left says nothing.
    #[test]
    fn csv_coordinates_in_columns_reading_doesnt_take_are_said() {
        let layer = |names: &[&str]| {
            let fields: Vec<Field> = names.iter().map(|n| Field::new(*n, FieldType::Integer)).collect();
            let mut ds = Dataset::new("t", GeometryType::Point, fields);
            ds.push(Some(Geometry::Point(Coord::new(20.0, 10.0))), names.iter().map(|_| Value::Int(1)).collect());
            ds
        };
        let every = layer(LON_NAMES);
        let out = to_csv(&every).unwrap();
        assert!(out.starts_with("longitude_1,latitude,"), "{out}");
        let notes = export_losses_notes(&every, "csv", None, "t.csv").unwrap();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_eq!(
            notes[0],
            "t.csv: the fields have every name read as a longitude or latitude, so the coordinates are in columns 'longitude_1' and 'latitude'; adding the file back reads columns 'longitude' and 'latitude' as the coordinates, which moves the points unless those columns are picked"
        );
        // As said: reading takes the field `longitude` (1) for the longitude.
        let (back, _) = read_csv(&out, "t").unwrap();
        assert_eq!(back.features[0].geometry, Some(Geometry::Point(Coord::new(1.0, 10.0))));
        // A name left, or a layer that isn't of points: nothing to say.
        assert!(export_losses_notes(&layer(&LON_NAMES[1..]), "csv", None, "t.csv").unwrap().is_empty());
        assert_eq!(CsvLosses::of(std::iter::empty(), GeometryType::Polyline, &[]).unwrap().coordinates_note(&every.fields, "t.csv"), None);
        let names: Vec<_> = LON_NAMES.iter().copied().chain(["X", "Y"]).collect();
        let notes = export_losses_notes(&layer(&names), "csv", None, "t.csv").unwrap();
        assert!(notes[0].contains("may read 'longitude' and 'latitude' or 'X' and 'Y'"), "{notes:?}");
    }

    /// Missing geometry can let exported X/Y attributes win on reimport. Report the ambiguity
    /// before the file is reopened and show which columns restore the exported geometry.
    #[test]
    fn csv_export_warns_when_attributes_can_supply_geometry() {
        let fields = vec![Field::new("X", FieldType::Integer), Field::new("Y", FieldType::Integer)];
        let geometry = Some(Geometry::Point(Coord::new(20.0, 10.0)));
        let mut ds = Dataset::new("t", GeometryType::Point, fields);
        ds.push(geometry.clone(), vec![Value::Int(40), Value::Int(50)]);
        assert!(export_losses_notes(&ds, "csv", None, "t.csv").unwrap().is_empty());
        ds.push(None, vec![Value::Int(41), Value::Int(51)]);
        let notes = export_losses_notes(&ds, "csv", None, "t.csv").unwrap();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("1 of the exported coordinate rows"), "{notes:?}");
        assert!(notes[0].contains("may read columns 'X' and 'Y'"), "{notes:?}");
        let text = to_csv(&ds).unwrap();
        let (reopened, _) = read_csv(&text, "t").unwrap();
        assert_eq!(reopened.features[0].geometry, Some(Geometry::Point(Coord::new(40.0, 50.0))));
        let opts = CsvOptions { x: Some("longitude".into()), y: Some("latitude".into()), ..Default::default() };
        let (reopened, _) = read_csv_with(&text, "t", &opts).unwrap();
        assert_eq!(reopened.features[0].geometry, geometry);
        assert_eq!(reopened.features[1].geometry, None);
    }

    #[test]
    fn csv_leading_zeros_and_guard_roundtrip() {
        let (ds, _) = read_csv("zip,n,note\n02134,0,-abc\n10001,0.5,=x\n", "t").unwrap();
        assert_eq!(ds.fields[0].ty, FieldType::Text);
        assert_eq!(ds.value(0, 0), &Value::Text("02134".into()));
        assert_eq!(ds.fields[1].ty, FieldType::Double);
        let once = to_csv(&ds).unwrap();
        let (back, _) = read_csv(&once, "t").unwrap();
        assert_eq!(back.value(0, 2), &Value::Text("-abc".into()));
        assert_eq!(back.value(1, 2), &Value::Text("=x".into()));
        assert_eq!(to_csv(&back).unwrap(), once, "export/import is stable");
    }

    /// Delimited text never types a column as dates, so date-time text with digits past the
    /// microsecond is kept as it is written, and nothing is said; six digits likewise.
    #[test]
    fn csv_date_time_text_is_kept_as_written() {
        for time in ["2019-07-04T12:30:15.1234567Z", "2019-07-04T12:30:15.123456Z"] {
            let (ds, report) = read_csv(&format!("when\n{time}\n"), "t").unwrap();
            assert_eq!(ds.fields[0].ty, FieldType::Text);
            assert_eq!(ds.value(0, 0), &Value::Text(time.into()));
            assert!(report.messages.is_empty() && report.rounded_dates.is_none(), "{report:?}");
        }
    }

    /// `<Null>` in a `.dbf` date column is counted once, as the marker, not also as a date that
    /// isn't one, whole and streamed.
    #[test]
    fn a_null_marker_in_a_date_column_is_not_an_unread_date() {
        let mut ds = Dataset::new("permits", GeometryType::Point, vec![Field::new("issued", FieldType::Date)]);
        for day in ["2026-01-02", "2026-01-03"] {
            ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::parse(day, FieldType::Date)]);
        }
        let dir = tempfile::tempdir().unwrap();
        let shp = dir.path().join("permits.shp");
        write_path(&ds, &shp).unwrap();
        let dbf = shp.with_extension("dbf");
        let original = std::fs::read(&dbf).unwrap();
        // Padded with spaces, or with NULs as some writers do.
        for marker in [b"<Null>  ", b"<Null>\0\0"] {
            let mut table = original.clone();
            let at = table.windows(8).position(|w| w == b"20260103").unwrap();
            table[at..at + 8].copy_from_slice(marker);
            std::fs::write(&dbf, table).unwrap();
            let whole = read_shapefile_in(&shp, "permits", None).unwrap();
            let streamed = crate::source::materialize(&crate::source::shp::ShpSource::open_path(&shp, "permits").unwrap()).unwrap();
            for (read, (back, report)) in [("whole", whole), ("streamed", streamed)] {
                assert_eq!(back.features[1].attrs[0], Value::Null, "{read}");
                let said = "permits: 1 value written as Null was read as empty, in 'issued'";
                assert!(
                    report.messages.iter().any(|m| m.as_str() == said && m.loss == Some(crate::loss::LossCode::AssumedNullMarker)),
                    "{read}: {:?}",
                    report.messages
                );
                assert!(!report.messages.iter().any(|m| m.contains("date")), "{read}: {:?}", report.messages);
            }
        }
    }

    /// Text cells read as the file has them (#2059): spaces kept, all-space text kept, an empty cell
    /// null, `<Null>` null and counted; a number column still reads past the spaces, and `<Null>`
    /// doesn't make it text.
    #[test]
    fn csv_and_workbook_text_is_read_as_the_file_has_it() {
        // A workbook keeps the spaces of a cell marked so, as spreadsheet programs mark them.
        let kept = |t: &str| format!(r#"<c t="inlineStr"><is><t xml:space="preserve">{t}</t></is></c>"#);
        let (lead, blank, trail) = (kept(" 2535"), kept("   "), kept("x  "));
        let rows: &[&[&str]] = &[
            &["code", "n", "note", "x"],
            &[&lead, " 7 ", "a", "1.5"],
            &[&blank, "8", "&lt;null&gt;", "&lt;Null&gt;"],
            &["&lt;Null&gt;", "", "b", "2.5"],
            &[&trail, "9", "c", "3.5"],
        ];
        let text = "code,n,note,x\n 2535, 7 ,a,1.5\n   ,8,<null>,<Null>\n<Null>,,b,2.5\nx  ,9,c,3.5\n";
        let csv = read_csv(text, "t").unwrap();
        let book = crate::sheets::read(&crate::sheets::xlsx(&[("Sheet1", rows)]), "t", None, &CsvOptions::default()).unwrap();
        for (what, (ds, report)) in [("csv", csv), ("xlsx", book)] {
            let column = |k: usize| ds.features.iter().map(|f| f.attrs[k].clone()).collect::<Vec<_>>();
            let text = |t: &str| Value::Text(t.into());
            assert_eq!(column(0), [text(" 2535"), text("   "), Value::Null, text("x  ")], "{what}");
            assert_eq!(column(1), [Value::Int(7), Value::Int(8), Value::Null, Value::Int(9)], "{what}: numbers read past the spaces");
            assert_eq!(column(2), [text("a"), Value::Null, text("b"), text("c")], "{what}");
            assert_eq!(ds.fields[3].ty, FieldType::Double, "{what}: `<Null>` doesn't type a column");
            assert_eq!(column(3), [Value::Float(1.5), Value::Null, Value::Float(2.5), Value::Float(3.5)], "{what}");
            let said = "3 values written as Null were read as empty, in 'code', 'note', 'x'";
            assert!(
                report.messages.iter().any(|m| m.as_str() == said && m.loss == Some(crate::loss::LossCode::AssumedNullMarker)),
                "{what}: {:?}",
                report.messages
            );
        }
        let (_, report) = read_csv("code\n 2535\n", "t").unwrap();
        assert!(report.messages.iter().all(|m| !m.contains("written as Null")), "{:?}", report.messages);
    }

    #[test]
    fn csv_digits_a_number_cannot_hold_stay_text() {
        let text = "id,share,mixed,n,x\n12345678901234567891,0.12345678901234567891,9007199254740993,7,1.50\n2,0.5,1.5,8,1e300\n";
        let (ds, _) = read_csv(text, "t").unwrap();
        let types: Vec<FieldType> = ds.fields.iter().map(|f| f.ty).collect();
        assert_eq!(types, [FieldType::Text, FieldType::Text, FieldType::Text, FieldType::Integer, FieldType::Double]);
        assert_eq!(ds.value(0, 0), &Value::Text("12345678901234567891".into()));
        assert_eq!(ds.value(0, 1), &Value::Text("0.12345678901234567891".into()));
        assert_eq!(ds.value(0, 2), &Value::Text("9007199254740993".into()), "a whole number past 2^53 in a decimal column");
        assert_eq!(ds.value(1, 4), &Value::Float(1e300));
        // A number written to 17 digits, as `%.17g` writes 0.1, is a Double.
        let (ds, _) = read_csv("v\n0.10000000000000001\n2.5\n", "t").unwrap();
        assert_eq!((ds.fields[0].ty, ds.value(0, 0)), (FieldType::Double, crate::ValueRef::Float(0.1)));
        // So is one written out exactly, however many digits that takes.
        assert!(double_holds("0.00000000023283064365386962890625") && !double_holds(&"1".repeat(800)));
        // A whole number past i64 with trailing zeros is held only if exactly.
        assert!(!double_holds("12345678901234567000") && double_holds("18446744073709551616"));
        // At any size, with no saturation: i128::MAX isn't one, 2^200 is.
        assert!(!double_holds("170141183460469231731687303715884105727"));
        assert!(double_holds("1606938044258990275541962092341162602522202993782792835301376"));
        // A whole number beside a decimal: 2^60 is a Double exactly, 10^18 + 100 isn't.
        let (ds, _) = read_csv("a,b\n1152921504606846976,1000000000000000100\n0.5,0.5\n", "t").unwrap();
        assert_eq!((ds.fields[0].ty, ds.fields[1].ty), (FieldType::Double, FieldType::Text));
    }

    /// CSV export writes numbers as stored (#513): through `Display` a 0.4 m² area in km² was 0.
    #[test]
    fn csv_floats_keep_full_precision() {
        let (ds, _) = read_csv("v\n0.0000004\n0.002492708\n1\n", "t").unwrap();
        let out = to_csv(&ds).unwrap();
        assert_eq!(out, "v\n0.0000004\n0.002492708\n1\n");
    }

    #[test]
    fn csv_bom_injection_and_column_names() {
        let (ds, _) = read_csv("\u{feff}lon,lat,longitude,note\n1,2,9,=SUM(A1)\n", "t").unwrap();
        assert_eq!(ds.geometry_type, GeometryType::Point, "BOM must not hide the lon header");
        let out = to_csv(&ds).unwrap();
        assert!(out.contains("'=SUM(A1)"), "{out}");
        assert_eq!(out.lines().next(), Some("lng,latitude,lon,lat,longitude,note"), "{out}");
        let (ds, _) = read_csv("a\nNaN\nx\n", "t").unwrap();
        assert_eq!(ds.fields[0].ty, FieldType::Text);
    }

    #[test]
    fn csv_export_does_not_escape_valid_signed_numbers() {
        let mut ds =
            Dataset::new("tiger", GeometryType::None, vec![Field::new("INTPTLAT", FieldType::Text), Field::new("note", FieldType::Text)]);
        ds.push(None, vec![Value::Text("+35.1329460".into()), Value::Text("=SUM(A1)".into())]);
        ds.push(None, vec![Value::Text("-90.1234567".into()), Value::Text("+cmd|' /C calc'!A0".into())]);
        ds.push(None, vec![Value::Text("+447700900123".into()), Value::Text("-12345678901234567890".into())]);
        ds.push(None, vec![Value::Text("-007".into()), Value::Text("-123456789012345678".into())]);
        ds.push(None, vec![Value::Text("-1234567890123456".into()), Value::Text("+1234567890123456".into())]);
        ds.push(None, vec![Value::Text("+1234567890123456.5".into()), Value::Text("+1.234567890123456e5".into())]);
        ds.push(None, vec![Value::Text("-1152921504606846976".into()), Value::Text("-9007199254740992".into())]);
        ds.push(None, vec![Value::Text("+987654321098765".into()), Value::Text("+0.00001234".into())]);
        ds.push(None, vec![Value::Text("+35.13294600000000".into()), Value::Text("-90.12345670000000".into())]);
        let out = to_csv(&ds).unwrap();
        assert!(out.contains("+35.1329460"), "{out}");
        assert!(!out.contains("'+35.1329460"), "{out}");
        assert!(out.contains("+35.13294600000000"), "{out}");
        assert!(!out.contains("'+35.13294600000000"), "{out}");
        assert!(out.contains("-90.12345670000000"), "{out}");
        assert!(!out.contains("'-90.12345670000000"), "{out}");
        assert!(out.contains("-90.1234567"), "{out}");
        assert!(!out.contains("'-90.1234567"), "{out}");
        assert!(out.contains("+447700900123"), "{out}");
        assert!(!out.contains("'+447700900123"), "{out}");
        assert!(out.contains("+987654321098765"), "{out}");
        assert!(!out.contains("'+987654321098765"), "{out}");
        assert!(out.contains("+0.00001234"), "{out}");
        assert!(!out.contains("'+0.00001234"), "{out}");
        assert!(out.contains("'-007,"), "{out}");
        assert!(out.contains("'-1234567890123456,"), "{out}");
        assert!(out.contains(",'+1234567890123456\n"), "{out}");
        assert!(out.contains("'+1234567890123456.5,"), "{out}");
        assert!(out.contains(",'+1.234567890123456e5\n"), "{out}");
        assert!(out.contains("'-1152921504606846976,"), "{out}");
        assert!(out.contains(",'-9007199254740992\n"), "{out}");
        assert!(out.contains(",'-123456789012345678\n"), "{out}");
        assert!(out.contains(",'-12345678901234567890\n"), "{out}");
        assert!(out.contains("'=SUM(A1)"), "{out}");
        assert!(out.contains("'+cmd"), "{out}");
    }

    #[test]
    fn csv_keeps_padded_decimals_and_reports_only_guarded_values() {
        let mut ds =
            Dataset::new("tiger", GeometryType::None, ["INTPTLAT", "INTPTLON"].map(|name| Field::new(name, FieldType::Text)).to_vec());
        ds.push(None, vec![Value::Text("+44.9500000".into()), Value::Text("-093.1445780".into())]);
        assert_eq!(to_csv(&ds).unwrap(), "INTPTLAT,INTPTLON\n+44.9500000,-093.1445780\n");
        assert!(export_losses_notes(&ds, "csv", None, "tiger.csv").unwrap().is_empty());
        ds.push(None, vec![Value::Text("-007".into()), Value::Text("=SUM(A1)".into())]);
        assert!(to_csv(&ds).unwrap().ends_with("'-007,'=SUM(A1)\n"));
        assert_eq!(
            export_losses_notes(&ds, "csv", None, "tiger.csv").unwrap().texts().collect::<Vec<_>>(),
            ["tiger.csv: CSV prefixed 2 text values with an apostrophe for spreadsheet protection in 'INTPTLAT' (1), 'INTPTLON' (1)"]
        );
        let notes = export_losses_notes(&ds, "csv", None, "tiger.csv").unwrap();
        assert_eq!(notes[0].loss, Some(crate::loss::LossCode::ChangedCsvGuard));
    }

    #[test]
    fn csv_signed_numbers_and_text_round_trip() {
        let mut ds = Dataset::new(
            "test",
            GeometryType::None,
            vec![
                Field::new("coord", FieldType::Text),
                Field::new("phone", FieldType::Text),
                Field::new("code", FieldType::Text),
                Field::new("long_id", FieldType::Text),
                Field::new("formula", FieldType::Text),
            ],
        );
        ds.push(
            None,
            vec![
                Value::Text("+35.1329460".into()),
                Value::Text("+447700900123".into()),
                Value::Text("-007".into()),
                Value::Text("-123456789012345678".into()),
                Value::Text("=SUM(A1)".into()),
            ],
        );
        let csv_text = to_csv(&ds).unwrap();
        let (reimported, _) = read_csv(&csv_text, "test").unwrap();
        assert_eq!(reimported.fields[0].ty, FieldType::Double);
        assert_eq!(reimported.features[0].attrs[0], Value::Float(35.132946));
        assert_eq!(reimported.fields[1].ty, FieldType::Integer);
        assert_eq!(reimported.features[0].attrs[1], Value::Int(447700900123));
        assert_eq!(reimported.fields[2].ty, FieldType::Text);
        assert_eq!(reimported.features[0].attrs[2], Value::Text("-007".into()));
        assert_eq!(reimported.fields[3].ty, FieldType::Text);
        assert_eq!(reimported.features[0].attrs[3], Value::Text("-123456789012345678".into()));
        assert_eq!(reimported.fields[4].ty, FieldType::Text);
        assert_eq!(reimported.features[0].attrs[4], Value::Text("=SUM(A1)".into()));
    }

    #[test]
    fn hostile_geojson_is_an_error_not_a_panic() {
        for t in ["", "{", "[]", "{\"type\":5}", "{\"type\":\"FeatureCollection\",\"features\":7}"] {
            let _ = read_geojson(t, "x");
        }
        // A `crs` of any shape, anywhere in the document: read, never a panic.
        let deep = "[".repeat(5000) + &"]".repeat(5000);
        for crs in
            ["null", "7", "-1e308", "\"\"", "[]", "{}", "{\"type\":\"name\"}", "{\"type\":\"name\",\"properties\":{\"name\":{}}}", &deep]
        {
            for t in [
                format!(
                    "{{\"crs\":{crs},\"type\":\"FeatureCollection\",\"features\":[{{\"type\":\"Feature\",\"geometry\":{{\"type\":\"Point\",\"coordinates\":[1,2]}}}}]}}"
                ),
                format!("{{\"type\":\"FeatureCollection\",\"features\":7,\"crs\":{crs}}}"),
                format!("{{\"type\":\"Feature\",\"crs\":{crs},\"geometry\":null}}"),
                format!("{{\"type\":\"Point\",\"coordinates\":[1,2],\"crs\":{crs}}}"),
            ] {
                let _ = read_geojson(&t, "x");
            }
        }
    }

    #[test]
    fn read_path_dispatches_by_extension() {
        let dir = std::env::temp_dir().join(format!("rustgis-io-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("square.GeoJSON");
        std::fs::write(&p, r#"{"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,0]]]}"#).unwrap();
        let (ds, _) = read_path(&p).unwrap();
        assert_eq!(ds.geometry_type, GeometryType::Polygon);
        assert!(read_path(&dir.join("x.kml")).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A `.dbf` whose header date is zero, as GeoLibre's runner writes, opens with its rows:
    /// read from a file, from a zip, and streamed (#1272).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_dbf_with_a_zero_header_date_opens() {
        use shapefile::dbase::{FieldValue, Record, TableWriterBuilder};
        let dir = tempfile::tempdir().unwrap();
        let shp = dir.path().join("curvas.shp");
        {
            let table = TableWriterBuilder::new().add_character_field("name".try_into().unwrap(), 10);
            let mut w = shapefile::Writer::from_path(&shp, table).unwrap();
            for name in ["a", "b"] {
                let mut r = Record::default();
                r.insert("name".into(), FieldValue::Character(Some(name.into())));
                w.write_shape_and_record(&shapefile::Point::new(1.0, 2.0), &r).unwrap();
            }
        }
        let dbf = shp.with_extension("dbf");
        let mut bytes = std::fs::read(&dbf).unwrap();
        bytes[1..4].copy_from_slice(&[0, 0, 0]);
        std::fs::write(&dbf, &bytes).unwrap();
        let names = |ds: &Dataset| (0..ds.features.len()).map(|r| ds.value(r, 0).to_value()).collect::<Vec<_>>();
        let rows = vec![Value::Text("a".into()), Value::Text("b".into())];
        let (ds, rep) = read_path(&shp).unwrap();
        assert_eq!(names(&ds), rows);
        assert!(rep.messages.is_empty(), "{:?}", rep.messages);
        let entries: Vec<(String, Vec<u8>)> =
            ["shp", "shx", "dbf"].iter().map(|e| (format!("curvas.{e}"), std::fs::read(shp.with_extension(e)).unwrap())).collect();
        let layers = read_zip("curvas.zip", &crate::zip::write(&entries).unwrap()).unwrap();
        assert_eq!(names(&layers[0].0), rows);
        let src = crate::source::shp::ShpSource::open_path(&shp, "curvas").unwrap();
        assert_eq!(names(&crate::source::materialize(&src).unwrap().0), rows);
        // The file itself is left as it was.
        assert_eq!(std::fs::read(&dbf).unwrap(), bytes);
    }

    /// A floating point (`F`) field is read at full `f64` precision, as GDAL reads it, not rounded
    /// through `f32` (`1809878594` as `1809878656`): read from a file, from a zip, and streamed.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn shapefile_float_fields_keep_f64_precision() {
        use shapefile::dbase::{FieldValue, Record, TableWriterBuilder};
        let dir = tempfile::tempdir().unwrap();
        let shp = dir.path().join("parcels.shp");
        {
            let table = TableWriterBuilder::new().add_numeric_field("valuation".try_into().unwrap(), 12, 0).add_numeric_field(
                "lat".try_into().unwrap(),
                19,
                9,
            );
            let mut w = shapefile::Writer::from_path(&shp, table).unwrap();
            let mut r = Record::default();
            r.insert("valuation".into(), FieldValue::Numeric(Some(1_809_878_594.0)));
            r.insert("lat".into(), FieldValue::Numeric(Some(35.373_575_453)));
            w.write_shape_and_record(&shapefile::Point::new(1.0, 2.0), &r).unwrap();
        }
        // The writer has no `f64` floating point field: relabel the two columns `F`, as GDAL writes them.
        let dbf = shp.with_extension("dbf");
        let mut bytes = std::fs::read(&dbf).unwrap();
        for column in 0..2 {
            bytes[32 + column * 32 + 11] = b'F';
        }
        std::fs::write(&dbf, &bytes).unwrap();
        let exact = |ds: &Dataset| {
            assert_eq!(ds.value(0, 0).as_f64(), Some(1_809_878_594.0));
            assert_eq!(ds.value(0, 1).as_f64(), Some(35.373_575_453));
        };
        let (ds, rep) = read_path(&shp).unwrap();
        exact(&ds);
        assert!(rep.messages.is_empty(), "{:?}", rep.messages);
        let entries: Vec<(String, Vec<u8>)> =
            ["shp", "shx", "dbf"].iter().map(|e| (format!("parcels.{e}"), std::fs::read(shp.with_extension(e)).unwrap())).collect();
        exact(&read_zip("parcels.zip", &crate::zip::write(&entries).unwrap()).unwrap()[0].0);
        let src = crate::source::shp::ShpSource::open_path(&shp, "parcels").unwrap();
        exact(&crate::source::materialize(&src).unwrap().0);

        // A value that isn't finite is read as empty, and a notice counts it.
        let odd = dir.path().join("odd.shp");
        {
            let table = TableWriterBuilder::new().add_numeric_field("lat".try_into().unwrap(), 19, 9);
            let mut w = shapefile::Writer::from_path(&odd, table).unwrap();
            for v in [f64::NAN, 1.5] {
                let mut r = Record::default();
                r.insert("lat".into(), FieldValue::Numeric(Some(v)));
                w.write_shape_and_record(&shapefile::Point::new(1.0, 2.0), &r).unwrap();
            }
        }
        let dbf = odd.with_extension("dbf");
        let mut bytes = std::fs::read(&dbf).unwrap();
        bytes[32 + 11] = b'F';
        std::fs::write(&dbf, &bytes).unwrap();
        let (ds, rep) = read_path(&odd).unwrap();
        assert_eq!(ds.value(0, 0), &Value::Null);
        assert_eq!(ds.value(1, 0).as_f64(), Some(1.5));
        assert!(rep.messages.iter().any(|m| m.contains("1 number isn't finite") && m.contains("'lat'")), "{:?}", rep.messages);
    }

    /// A GeoJSON read in the system its legacy `crs` member names is written back in
    /// longitude/latitude, converted through WGS 84 first, as the format is: UTM 32N, Ingolstadt.
    #[test]
    fn a_held_geojson_is_written_in_lonlat() {
        let at = Coord::new(11.5, 48.7);
        let utm = Crs::Epsg(32632).transformer().unwrap().from_lonlat(at).unwrap();
        let text = format!(
            r#"{{"type":"FeatureCollection","crs":{{"type":"name","properties":{{"name":"urn:ogc:def:crs:EPSG::32632"}}}},"features":[{{"type":"Feature","properties":{{}},"geometry":{{"type":"Point","coordinates":[{},{}]}}}}]}}"#,
            utm.x, utm.y
        );
        let (ds, _) = read_geojson(&text, "held").unwrap();
        assert_eq!(ds.coord_crs(), Crs::Epsg(32632));
        let out = to_geojson(&ds.in_lonlat().unwrap());
        let c = &out["features"][0]["geometry"]["coordinates"];
        let (x, y) = (c[0].as_f64().unwrap(), c[1].as_f64().unwrap());
        assert!((x - at.x).abs() < 1e-9 && (y - at.y).abs() < 1e-9, "{c}");
        assert!(out.get("crs").is_none());
    }

    /// A `.prj` that doesn't match the coordinates (a geographic system for numbers past 180°) is
    /// said, though the file is held in its system as it is, as it was when it was converted.
    #[test]
    fn a_shapefile_whose_prj_doesnt_fit_is_said() {
        use shapefile::dbase::{FieldValue, Record, TableWriterBuilder};
        let dir = std::env::temp_dir().join(format!("rustgis-shp-prj-misfit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shp = dir.join("misfit.shp");
        {
            let table = TableWriterBuilder::new().add_character_field("name".try_into().unwrap(), 10);
            let mut w = shapefile::Writer::from_path(&shp, table).unwrap();
            let mut r = Record::default();
            r.insert("name".into(), FieldValue::Character(Some("far".into())));
            w.write_shape_and_record(&shapefile::Point::new(500.0, 10.0), &r).unwrap();
        }
        let prj = r#"GEOGCS["GCS_North_American_1983",DATUM["D_North_American_1983",SPHEROID["GRS_1980",6378137.0,298.257222101]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]]"#;
        std::fs::write(dir.join("misfit.prj"), prj).unwrap();
        let (_, rep) = read_path(&shp).unwrap();
        assert!(
            rep.messages.iter().any(|m| m.contains("not longitude/latitude") || m.contains("couldn't be converted")),
            "{:?}",
            rep.messages
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A projected Shapefile is converted to longitude/latitude by its `.prj` (issue #84).
    #[test]
    fn shapefile_prj_reprojects() {
        use shapefile::dbase::{FieldValue, Record, TableWriterBuilder};
        let dir = std::env::temp_dir().join(format!("rustgis-shp-prj-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shp = dir.join("paris.shp");
        {
            let table = TableWriterBuilder::new().add_character_field("name".try_into().unwrap(), 10);
            let mut w = shapefile::Writer::from_path(&shp, table).unwrap();
            let mut r = Record::default();
            r.insert("name".into(), FieldValue::Character(Some("paris".into())));
            // Paris in UTM zone 31N.
            w.write_shape_and_record(&shapefile::Point::new(451_219.33, 5_411_550.20), &r).unwrap();
        }
        // In longitude/latitude, from the system the read holds it in.
        let at = |ds: &Dataset| ds.in_lonlat().unwrap().features[0].geometry.as_ref().and_then(Geometry::label_point).unwrap();

        // As ArcGIS and GDAL write it: Esri WKT with no EPSG authority.
        let prj = r#"PROJCS["WGS_1984_UTM_Zone_31N",GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["False_Easting",500000.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",3.0],PARAMETER["Scale_Factor",0.9996],PARAMETER["Latitude_Of_Origin",0.0],UNIT["Meter",1.0]]"#;
        std::fs::write(dir.join("paris.prj"), prj).unwrap();
        let (ds, rep) = read_path(&shp).unwrap();
        let c = at(&ds);
        assert!((c.x - 2.335).abs() < 1e-6 && (c.y - 48.855).abs() < 1e-6, "{c:?}");
        assert!(rep.messages.is_empty(), "{:?}", rep.messages);
        assert_eq!(ds.value(0, 0), &Value::Text("paris".into()));

        // A .prj that isn't understood is said, not passed over.
        std::fs::write(dir.join("paris.prj"), r#"PROJCS["x",PROJECTION["Hotine_Oblique_Mercator"]]"#).unwrap();
        let (ds, rep) = read_path(&shp).unwrap();
        assert_eq!(at(&ds).x, 451_219.33);
        assert!(rep.messages.iter().any(|m| m.contains(".prj") && m.contains("Hotine")), "{:?}", rep.messages);

        // No .prj: read as longitude/latitude, with the out-of-range warning.
        std::fs::remove_file(dir.join("paris.prj")).unwrap();
        let (_, rep) = read_path(&shp).unwrap();
        assert!(rep.messages.iter().any(|m| m.contains("not longitude/latitude")), "{:?}", rep.messages);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A shape with a coordinate that isn't a number (NaN, as some writers mark an empty point, or
    /// an infinity) keeps its attributes without its geometry, counted (#1985), with or without a
    /// `.prj` to convert from, and isn't taken for a failed conversion. A clean file says nothing.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn shapefile_coordinates_that_arent_numbers_are_left_out_and_said() {
        use shapefile::dbase::{FieldValue, Record, TableWriterBuilder};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let write = |name: &str, points: &[(f64, f64)]| {
            let shp = dir.join(name);
            let table = TableWriterBuilder::new().add_character_field("name".try_into().unwrap(), 10);
            let mut w = shapefile::Writer::from_path(&shp, table).unwrap();
            for (i, &(x, y)) in points.iter().enumerate() {
                let mut r = Record::default();
                r.insert("name".into(), FieldValue::Character(Some(format!("p{i}"))));
                w.write_shape_and_record(&shapefile::Point::new(x, y), &r).unwrap();
            }
            shp
        };
        let said = |m: &[crate::loss::Note]| m.iter().any(|m| m.contains("isn't a number"));
        let bad = write("bad.shp", &[(f64::NAN, 20.0), (11.0, 21.0), (f64::INFINITY, 22.0)]);
        let (ds, rep) = read_path(&bad).unwrap();
        assert_eq!(ds.features.len(), 3, "the features are kept");
        assert!(ds.features[0].geometry.is_none() && ds.features[2].geometry.is_none());
        assert_eq!(ds.features[1].geometry, Some(Geometry::Point(Coord::new(11.0, 21.0))));
        assert_eq!(ds.value(0, 0), &Value::Text("p0".into()), "with their attributes");
        assert_eq!(ds.geometry_type, GeometryType::Point);
        assert_eq!(ds.unsaved_coordinates(), 0);
        assert!(
            rep.messages
                .says("bad: 2 shape(s) have a coordinate that isn't a number (NaN or infinite): their features are kept without geometry"),
            "{:?}",
            rep.messages
        );
        // Every shape so: still a point layer, not a table.
        let all = write("all.shp", &[(f64::NAN, f64::NAN)]);
        let (ds, rep) = read_path(&all).unwrap();
        assert_eq!(ds.geometry_type, GeometryType::Point);
        assert!(said(&rep.messages), "{:?}", rep.messages);
        // With a .prj to convert from, said as not a number, not as a failed conversion.
        let prj = r#"PROJCS["WGS_1984_UTM_Zone_31N",GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["False_Easting",500000.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",3.0],PARAMETER["Scale_Factor",0.9996],PARAMETER["Latitude_Of_Origin",0.0],UNIT["Meter",1.0]]"#;
        let utm = write("utm.shp", &[(f64::NAN, 5_411_550.2), (451_219.33, 5_411_550.2)]);
        std::fs::write(dir.join("utm.prj"), prj).unwrap();
        let (ds, rep) = read_path(&utm).unwrap();
        assert!(ds.features[0].geometry.is_none() && ds.features[1].geometry.is_some());
        assert!(said(&rep.messages), "{:?}", rep.messages);
        assert!(!rep.messages.iter().any(|m| m.contains("converted")), "{:?}", rep.messages);
        assert!(!ds.crs_incomplete);
        // A clean file says nothing of it.
        let clean = write("clean.shp", &[(10.0, 20.0)]);
        let (_, rep) = read_path(&clean).unwrap();
        assert!(!said(&rep.messages), "{:?}", rep.messages);
    }
    /// An ESRI .prj without an authority retains the national datum shift: Monte Mario in Milan
    /// (#807), and PRS92 in Manila, known by its Esri datum name (#2258). Positions are the
    /// corpus's PROJ 9.8.1 references for the row's WKT.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn shapefile_esri_national_datum() {
        use shapefile::dbase::{Record, TableWriterBuilder};
        let dir = tempfile::tempdir().unwrap();
        for code in ["3003", "3123"] {
            let row = include_str!("raster/esri_datum_corpus.tsv").lines().find(|l| l.starts_with(&format!("{code}\t"))).unwrap();
            let f: Vec<&str> = row.split('\t').collect();
            let [x, y, lon, lat] = [1, 2, 3, 4].map(|i| f[i].parse::<f64>().unwrap());
            let shp = dir.path().join(format!("{code}.shp"));
            {
                let mut writer = shapefile::Writer::from_path(&shp, TableWriterBuilder::new()).unwrap();
                writer.write_shape_and_record(&shapefile::Point::new(x, y), &Record::default()).unwrap();
            }
            std::fs::write(shp.with_extension("prj"), f[5]).unwrap();
            let (ds, report) = read_path(&shp).unwrap();
            let c = ds.in_lonlat().unwrap().features[0].geometry.as_ref().and_then(Geometry::label_point).unwrap();
            assert!((c.x - lon).abs() < 1e-7 && (c.y - lat).abs() < 1e-7, "EPSG:{code}: {c:?}");
            assert!(report.messages.is_empty(), "EPSG:{code}: {:?}", report.messages);
        }
    }

    /// Tiny gzip fixtures exercise the public byte/path readers, concatenation and corruption.
    fn gzip_csv(bytes: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn published_gzip_text_imports() {
        let bytes = gzip_csv(b"\xEF\xBB\xBFid|count\nA|12\n");
        let (table, report) = read_bytes("SUMMARY.DAT.GZ", &bytes).unwrap();
        assert_eq!(table.name, "SUMMARY");
        assert_eq!(table.geometry_type, GeometryType::None);
        assert_eq!(table.value(0, 1), &Value::Int(12));
        assert!(report.messages.is_empty());
        let long = format!("id|value\n{}|1\n", "A".repeat(70_000));
        let (table, report) = read_bytes("long.dat.gz", &gzip_csv(long.as_bytes())).unwrap();
        assert_eq!(table.value(0, 1), &Value::Int(1));
        assert!(report.messages.is_empty());
        let ambiguous = format!("label, description;value\n{};1\n", "A".repeat(70_000));
        let plain = read_bytes("ambiguous.csv", ambiguous.as_bytes()).unwrap().0;
        let zipped = read_bytes("ambiguous.csv.gz", &gzip_csv(ambiguous.as_bytes())).unwrap().0;
        assert_eq!(zipped.fields, plain.fields);
        assert_eq!(zipped.value(0, 1), &Value::Int(1));
        let mut members = gzip_csv(b"id,count\nA,12\n");
        members.extend(gzip_csv(b"B,13\n"));
        assert_eq!(read_bytes("counts.csv.gz", &members).unwrap().0.features.len(), 2);
        for n in [0, 1, members.len() - 1] {
            assert!(read_bytes("counts.csv.gz", &members[..n]).is_err(), "truncated at {n}");
        }
        let mut corrupt = gzip_csv(b"id,count\nA,12\n");
        let crc = corrupt.len() - 8;
        corrupt[crc] ^= 1;
        assert!(read_bytes("counts.csv.gz", &corrupt).is_err());
        // The checksum is also checked after records have streamed beyond the sniffed prefix.
        let mut late = gzip_csv(format!("id,count\n{}", "A,12\n".repeat(20_000)).as_bytes());
        let crc = late.len() - 8;
        late[crc] ^= 1;
        assert!(read_bytes("counts.csv.gz", &late).is_err());
        assert!(read_bytes("counts.tar.gz", &bytes).unwrap_err().to_string().contains("decompress"));
        let opts = CsvOptions { delimiter: Some(b'|'), ..Default::default() };
        assert_eq!(read_delimited_bytes("one.dat.gz", &gzip_csv(b"id|count\n"), &opts).unwrap().0.fields.len(), 2);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("counts.csv.gz");
        std::fs::write(&path, &members).unwrap();
        assert_eq!(read_path(&path).unwrap().0.features.len(), 2);
    }

    /// Short repeated cells cost more as owned cells than as compressed or expanded text.
    #[test]
    fn gzip_retained_cells_have_a_memory_budget() {
        let bytes = gzip_csv(format!("a,b,c,d\n{}", ",,,\n".repeat(1000)).as_bytes());
        assert!(bytes.len() < 100);
        let reader = csv::ReaderBuilder::new().from_reader(GzipText::new(bytes.as_slice()));
        let error = read_csv_records(reader, "small", &CsvOptions::default(), &mut (32 << 10), 0, None).unwrap_err();
        assert!(error.to_string().contains("memory budget"), "{error}");
        let reader = csv::ReaderBuilder::new().from_reader(GzipText::new(bytes.as_slice()));
        let (table, report) = read_csv_records(reader, "small", &CsvOptions::default(), &mut (1 << 20), 0, None).unwrap();
        assert_eq!(table.features.len(), 1000);
        assert!(report.messages.is_empty());
        // Missing fields still become dataset attributes, so charge the complete header width.
        let header = (0..100).map(|i| format!("f{i}")).collect::<Vec<_>>().join(",");
        let bytes = gzip_csv(format!("{header}\n{}", "x\n".repeat(100)).as_bytes());
        let reader = csv::ReaderBuilder::new().flexible(true).from_reader(GzipText::new(bytes.as_slice()));
        let error = read_csv_records(reader, "short", &CsvOptions::default(), &mut (64 << 10), 0, None).unwrap_err();
        assert!(error.to_string().contains("memory budget"), "{error}");
    }

    #[test]
    fn gzip_sniffing_bounds_a_long_physical_line_before_growing_the_prefix() {
        let input = b"a,b".repeat(32 << 10);
        let mut source = std::io::Cursor::new(input.as_slice());
        let mut prefix = Vec::new();
        let allowance = GZIP_DECODE_BYTES + (64 << 10);
        let error = extend_gzip_prefix(&mut source, &mut prefix, usize::MAX, true, allowance).unwrap_err();
        assert!(error.to_string().contains("memory budget"));
        assert_eq!(source.position(), 0);
        assert!(prefix.is_empty());
    }

    #[test]
    fn gzip_sniffing_retries_an_interrupted_refill() {
        struct InterruptedOnce {
            pending: bool,
            input: &'static [u8],
        }

        impl std::io::Read for InterruptedOnce {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                if std::mem::replace(&mut self.pending, false) {
                    return Err(std::io::ErrorKind::Interrupted.into());
                }
                std::io::Read::read(&mut self.input, out)
            }
        }

        let mut source = std::io::BufReader::new(InterruptedOnce { pending: true, input: b"id,n\nA,1\n" });
        let mut prefix = Vec::new();
        extend_gzip_prefix(&mut source, &mut prefix, 5, false, 1 << 20).unwrap();
        assert_eq!(prefix, b"id,n\n");
    }

    #[test]
    fn gzip_with_an_explicit_delimiter_uses_only_the_bom_lookahead() {
        let mut text = b"\xEF\xBB\xBFid|n\nA|1\n".to_vec();
        text.extend(std::iter::repeat_n(b'\n', 64 << 10));
        let gzip = gzip_csv(&text);
        let opts = CsvOptions { delimiter: Some(b'|'), ..CsvOptions::default() };
        let (ds, report) = read_gzip_text_budget(gzip.as_slice(), "small.csv.gz", &opts, &mut (160 << 10)).unwrap();
        assert_eq!(ds.fields.first().map(|f| f.name.as_str()), Some("id"));
        assert_eq!(ds.features.len(), 1);
        assert_eq!(ds.features.value(0, 1), &Value::Int(1));
        assert!(report.messages.is_empty());
    }

    /// Two nested gzip tables can each fit while their combined retained cells do not.
    #[test]
    fn zip_delimited_members_share_retained_budget() {
        let text = format!("id,n\n{}", "A,1\n".repeat(4096));
        let gzip = gzip_csv(text.as_bytes());
        for second in ["b.csv.gz", "b.csv"] {
            let bytes = if second.ends_with(".gz") { gzip.clone() } else { text.as_bytes().to_vec() };
            let zip = crate::zip::write(&[("a.csv.gz".into(), gzip.clone()), (second.into(), bytes)]).unwrap();
            let read = |budget: usize| read_zip_budget("tables.zip", &zip, None, &mut { budget });
            // The least budget that reads a table: its values while they are read, then what it keeps.
            let (mut lo, mut hi) = (0usize, 1usize << 20);
            while hi - lo > 1 {
                let mid = lo + (hi - lo) / 2;
                if read(mid).is_ok() { hi = mid } else { lo = mid }
            }
            let limited = read(hi).unwrap();
            assert_eq!(limited.len(), 1);
            assert!(limited[0].1.messages.iter().any(|m| m.contains(second) && m.contains("memory budget")));
            let clean = read(1 << 20).unwrap();
            assert_eq!(clean.len(), 2);
            assert!(clean.iter().all(|(_, report)| report.messages.is_empty()));
        }
    }

    #[test]
    fn csv_checks_wide_schema_with_the_header_still_live() {
        let width = 4096;
        let text = format!("{}\n", ",".repeat(width - 1));
        let opts = CsvOptions { delimiter: Some(b','), ..CsvOptions::default() };
        // The header and fields each fit on their own, but the handoff between them does not.
        let budget = width * (size_of::<Field>() + size_of::<usize>());
        let read = |mut budget| read_csv_with_budget(Cow::Borrowed(&text), "wide", &opts, &mut budget);
        assert!(matches!(read(budget), Err(DataError::Format(e)) if e.contains("memory budget")));
        let (ds, report) = read(2 * budget).unwrap();
        assert_eq!(ds.fields.len(), width);
        assert!(ds.features.is_empty());
        assert!(report.messages.is_empty());
    }

    #[test]
    fn wide_delimited_tables_budget_all_column_counters() {
        let width = 4096;
        let row = format!("{}<Null>\n", "<Null>,".repeat(width - 1));
        let text = format!("{}\n{row}{row}", ",".repeat(width - 1));
        let gzip = gzip_csv(text.as_bytes());
        let opts = CsvOptions { delimiter: Some(b','), ..CsvOptions::default() };
        for (name, data) in [("wide.csv", text.as_bytes()), ("wide.csv.gz", gzip.as_slice())] {
            // The header and two compact rows fit, as on a 930,000-column table with 256 MiB.
            // Main refused it; the column builder must also leave room for its per-column counts.
            let mut left = width * 288;
            assert!(
                matches!(read_delimited_bytes_budget(name, data, &opts, &mut left), Err(DataError::Format(e)) if e.contains("memory budget"))
            );
            let (ds, report) = read_delimited_bytes_budget(name, data, &opts, &mut (width * 384)).unwrap();
            assert_eq!(ds.fields.len(), width);
            assert_eq!(ds.features.len(), 2);
            assert_eq!(
                report.messages.texts().next().unwrap(),
                format!("{} values written as Null were read as empty, in '', '', '', '', '' and {} more", 2 * width, width - 5)
            );
        }
    }

    #[test]
    fn csv_wkt_checks_token_growth_for_explicit_and_inferred_columns() {
        let text = format!("wkt,name\n\"LINESTRING ({}0 0)\",row\n", "0 0,".repeat(8192));
        for wkt in [None, Some("wkt".to_owned())] {
            let options = CsvOptions { wkt, delimiter: Some(b','), ..CsvOptions::default() };
            let read = |mut limit| read_csv_with_budget(Cow::Borrowed(&text), "line", &options, &mut limit);
            let error = read(512 << 10).unwrap_err();
            assert!(error.to_string().contains("memory budget"), "{error}");
            let (ds, report) = read(4 << 20).unwrap();
            assert_eq!(ds.features.len(), 1);
            assert!(report.messages.is_empty());
        }
    }

    #[test]
    fn csv_conversion_budget_includes_the_record_and_its_decoded_text() {
        let text = "x".repeat(4 << 10);
        let read = |mut left| {
            let rows = vec![CsvRow { text: text.clone(), ends: vec![text.len()] }];
            let scratch = rows[0].heap_bytes().saturating_add(allocation_block(rows.capacity() * size_of::<CsvRow>()));
            read_text_rows(
                &["label".into()],
                rows,
                0,
                "boundary",
                &CsvOptions::default(),
                None,
                Some(CsvReadBudget { left: &mut left, scratch }),
            )
        };
        // Either the current record or its typed text would fit, but both are live during decoding.
        assert!(read(7 << 10).unwrap_err().to_string().contains("memory budget"));
        // Once that conversion fits, the column growth can use the room the record released.
        let (ds, report) = read(9 << 10).unwrap();
        assert_eq!(ds.features.value(0, 0), &Value::Text(text));
        assert!(report.messages.is_empty());
    }

    #[test]
    fn csv_infers_past_a_chunk_without_charging_a_string_per_cell() {
        let mut text = format!("code,n,missing,shape\n{}", "12,1,,\n".repeat(crate::columns::PART));
        text.push_str("008,1.5,<Null>,POINT (2 3),extra\n");
        let mut budget = 1536 << 10;
        let (ds, report) = read_csv_with_budget(Cow::Borrowed(&text), "t", &CsvOptions::default(), &mut budget).unwrap();
        assert_eq!(ds.features.len(), crate::columns::PART + 1);
        assert_eq!(ds.fields.iter().map(|f| f.ty).collect::<Vec<_>>(), [FieldType::Text, FieldType::Double, FieldType::Text]);
        let first = ds.features.row(0).unwrap();
        assert_eq!(first.get(0), Some(crate::ValueRef::Text("12")));
        assert_eq!(first.get(1), Some(crate::ValueRef::Float(1.0)));
        let last = ds.features.row(crate::columns::PART).unwrap();
        assert_eq!(last.id(), (crate::columns::PART + 1) as u64);
        assert_eq!(last.get(0), Some(crate::ValueRef::Text("008")));
        assert_eq!(last.get(2), Some(crate::ValueRef::Null));
        assert_eq!(last.geometry(), Some(&Geometry::Point(Coord::new(2.0, 3.0))));
        assert!(report.messages.iter().any(|note| {
            note.loss == Some(crate::loss::LossCode::DroppedExtraAttributes)
                && note.text == "1 cell past the header's 4 columns was omitted in 1 row"
        }));
        assert!(report.messages.iter().any(|note| {
            note.loss == Some(crate::loss::LossCode::AssumedNullMarker)
                && note.text == "1 value written as Null was read as empty, in 'missing'"
        }));
    }

    /// Workbook members draw on the same allowance: two that each fit don't both fit in it.
    #[test]
    fn zip_workbook_members_share_retained_budget() {
        let book = crate::sheets::xlsx(&[("Sheet1", &[&["id", "n"], &["A", "1"]])]);
        let one = crate::zip::write(&[("a.xlsx".into(), book.clone())]).unwrap();
        let alone = read_zip_budget("books.zip", &one, None, &mut { usize::MAX }).unwrap();
        assert_eq!(alone.len(), 1);
        let mut left = 1 << 20;
        charge_retained([&alone[0].0], "a.xlsx", &mut left).unwrap();
        let cost = (1 << 20) - left;
        assert!(cost > 0);
        let zip = crate::zip::write(&[("a.xlsx".into(), book.clone()), ("b.xlsx".into(), book)]).unwrap();
        let limited = read_zip_budget("books.zip", &zip, None, &mut { cost }).unwrap();
        assert_eq!(limited.len(), 1);
        assert!(limited[0].1.messages.iter().any(|m| m.contains("b.xlsx") && m.contains("memory budget")), "{:?}", limited[0].1.messages);
        let clean = read_zip_budget("books.zip", &zip, None, &mut (cost * 2)).unwrap();
        assert_eq!(clean.len(), 2);
        assert!(clean.iter().all(|(_, report)| report.messages.is_empty()));
    }

    /// A workbook's geometry counts: a sheet whose rows fit without their coordinates is refused
    /// once a large WKT polygon's coordinates are charged too.
    #[test]
    fn a_zipped_workbooks_coordinates_count_against_the_allowance() {
        let ring: Vec<String> = (0..2000).map(|i| format!("{} {}", i % 7, i / 7)).chain(["0 0".to_string()]).collect();
        let polygon = format!("POLYGON(({}))", ring.join(","));
        let book = crate::sheets::xlsx(&[("Sheet1", &[&["id", "wkt"], &["A", &polygon]])]);
        let zip = crate::zip::write(&[("a.xlsx".into(), book)]).unwrap();
        let read = read_zip_budget("books.zip", &zip, None, &mut { usize::MAX }).unwrap();
        assert!(read[0].0.features[0].geometry.as_ref().is_some_and(|g| g.coord_count() > 2000));
        // The same rows without their geometry, and a little room: not enough for 2,000 coordinates.
        let mut rows_only = read[0].0.clone();
        rows_only.features.edit_rows(|rows| {
            for f in rows.iter_mut() {
                f.geometry = None;
            }
        });
        let allowance = retained_cost(&rows_only) + 1024;
        let e = read_zip_budget("books.zip", &zip, None, &mut { allowance }).unwrap_err().to_string();
        assert!(e.contains("a.xlsx") && e.contains("memory budget"), "{e}");
    }

    /// A layer's numbers kept typed count 8 bytes each against a zip's allowance, not a value's 24,
    /// and a column with an empty row its bit a row.
    #[test]
    fn retained_cost_counts_numbers_as_they_are_kept() {
        let n = crate::columns::PART;
        let fields = vec![Field::new("a", FieldType::Integer), Field::new("b", FieldType::Double)];
        let mut ds = Dataset::new("n", GeometryType::None, fields.clone());
        let a = |i: usize| if i == 0 { Value::Null } else { Value::Int(i as i64) };
        ds.features = crate::Features::from(
            (0..n).map(|i| crate::Feature::new(i as u64 + 1, None, vec![a(i), Value::Float(i as f64)])).collect::<Vec<_>>(),
        );
        let schema = fields.iter().map(|f| size_of::<Field>() + f.name.capacity()).sum::<usize>() * 2;
        assert_eq!(retained_cost(&ds), schema + (n * (size_of::<crate::Feature>() + 2 * size_of::<i64>()) + n / 8) * 2);
    }

    /// A layer's packed text counts its bytes and a 4-byte end a row against a zip's allowance,
    /// not a value's 24 and an allocation a row.
    #[test]
    fn retained_cost_counts_text_as_it_is_kept() {
        let n = crate::columns::PART;
        let fields = vec![Field::new("t", FieldType::Text)];
        let mut ds = Dataset::new("n", GeometryType::None, fields.clone());
        let t = |i: usize| if i == 0 { Value::Null } else { Value::Text(format!("{i:04}é")) };
        ds.features = crate::Features::from((0..n).map(|i| crate::Feature::new(i as u64 + 1, None, vec![t(i)])).collect::<Vec<_>>());
        let schema = fields.iter().map(|f| size_of::<Field>() + f.name.capacity()).sum::<usize>() * 2;
        let text = (n - 1) * "0000é".len();
        let boxed = size_of::<String>() + size_of::<Vec<u32>>();
        assert_eq!(retained_cost(&ds), schema + (n * (size_of::<crate::Feature>() + size_of::<u32>()) + boxed + text + n / 8) * 2);
    }

    /// A layer's yes/no values count a bit a row against a zip's allowance, its dates 4 bytes a
    /// row and its date-times 8, not a value's 24.
    #[test]
    fn retained_cost_counts_yes_no_and_dates_as_they_are_kept() {
        let n = crate::columns::PART;
        let fields = vec![Field::new("b", FieldType::Boolean), Field::new("d", FieldType::Date), Field::new("t", FieldType::DateTime)];
        let mut ds = Dataset::new("n", GeometryType::None, fields.clone());
        let row = |i: usize| {
            let d = crate::Date::from_days(i as i64).unwrap();
            let t = crate::DateTime::with_offset(i as i64 * 1_000_001, 60).unwrap();
            crate::Feature::new(i as u64 + 1, None, vec![Value::Bool(i.is_multiple_of(2)), Value::Date(d), Value::DateTime(t)])
        };
        ds.features = crate::Features::from((0..n).map(row).collect::<Vec<_>>());
        let schema = fields.iter().map(|f| size_of::<Field>() + f.name.capacity()).sum::<usize>() * 2;
        // Besides the rows, the boxes that hold the yes/no words and the date-times (a few dozen bytes).
        let kept = schema + (n * (size_of::<crate::Feature>() + 4 + 8) + n / 8) * 2;
        let cost = retained_cost(&ds);
        assert!((kept..kept + 256).contains(&cost), "{cost} against {kept}");
    }

    /// A zipped workbook of several sheets names the member and says how to pick another sheet
    /// (unzipped: `"layer"` inside a zip picks among its layers); added by itself, the advice is
    /// `"layer"`.
    #[test]
    fn a_zipped_workbook_names_itself_and_how_to_pick_a_sheet() {
        let book = crate::sheets::xlsx(&[("First", &[&["id", "x", "y"], &["1", "1", "2"]]), ("Second", &[&["id"], &["2"]])]);
        let zip = crate::zip::write(&[("book.xlsx".into(), book.clone())]).unwrap();
        let read = read_zip_budget("books.zip", &zip, None, &mut { usize::MAX }).unwrap();
        let said: Vec<&str> = read[0].1.messages.texts().filter(|m| m.contains("more sheets")).collect();
        assert_eq!(said.len(), 1, "{:?}", read[0].1.messages);
        assert!(said[0].starts_with("book.xlsx: ") && said[0].contains("Second"), "{said:?}");
        assert!(said[0].ends_with("unzip it and add the workbook by itself to pick one with \"layer\""), "{said:?}");
        let (_, alone) = crate::sheets::read(&book, "book", None, &CsvOptions::default()).unwrap();
        assert!(alone.messages.says("the workbook has more sheets (Second): add one with \"layer\""), "{:?}", alone.messages);
    }

    /// A zipped KML says the ground overlays it doesn't draw, and its layers share the zip's
    /// allowance: two that each fit don't both fit in it.
    #[test]
    fn zipped_kml_members_say_their_overlays_and_share_retained_budget() {
        let doc = br##"<?xml version="1.0"?><kml xmlns="http://www.opengis.net/kml/2.2"><Document><Placemark><Point><coordinates>1,2</coordinates></Point></Placemark><GroundOverlay><name>o</name><Icon><href>p.png</href></Icon><LatLonBox><north>1</north><south>0</south><east>1</east><west>0</west></LatLonBox></GroundOverlay></Document></kml>"##;
        let one = crate::zip::write(&[("a.kml".into(), doc.to_vec())]).unwrap();
        let alone = read_zip_budget("trips.zip", &one, None, &mut { usize::MAX }).unwrap();
        assert_eq!(alone.len(), 1);
        assert!(
            alone[0].1.messages.iter().any(|m| m.contains("1 ground overlay (picture) isn't drawn") && m.contains("a.kml (1)")),
            "{:?}",
            alone[0].1.messages
        );
        let mut left = 1 << 20;
        charge_retained([&alone[0].0], "a.kml", &mut left).unwrap();
        let cost = (1 << 20) - left;
        let zip = crate::zip::write(&[("a.kml".into(), doc.to_vec()), ("b.kml".into(), doc.to_vec())]).unwrap();
        let limited = read_zip_budget("trips.zip", &zip, None, &mut { cost }).unwrap();
        assert_eq!(limited.len(), 1);
        assert!(limited[0].1.messages.iter().any(|m| m.contains("b.kml") && m.contains("memory budget")), "{:?}", limited[0].1.messages);
        // The member refused isn't named for its overlays: only the one read is.
        let overlays: Vec<&str> = limited[0].1.messages.texts().filter(|m| m.contains("ground overlay")).collect();
        assert!(overlays.len() == 1 && overlays[0].contains("1 ground overlay (picture) isn't drawn"), "{overlays:?}");
        assert!(overlays[0].contains("a.kml (1)") && !overlays[0].contains("b.kml"), "{overlays:?}");
        let both = read_zip_budget("trips.zip", &zip, None, &mut (cost * 2)).unwrap();
        assert_eq!(both.len(), 2);
        // One notice for both members' overlays, with the count.
        let said: Vec<&str> = both.iter().flat_map(|(_, r)| r.messages.texts()).filter(|m| m.contains("ground overlays")).collect();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("2 ground overlays") && said[0].contains("a.kml (1)") && said[0].contains("b.kml (1)"), "{said:?}");
        // A member whose layers don't all fit takes nothing from the allowance.
        let mut left = cost;
        assert!(charge_retained([&alone[0].0, &alone[0].0], "two.kml", &mut left).is_err());
        assert_eq!(left, cost);
        // A document of overlays only gives no layer, but its overlays are still said.
        let only = br##"<?xml version="1.0"?><kml xmlns="http://www.opengis.net/kml/2.2"><Document><GroundOverlay><name>o</name><Icon><href>p.png</href></Icon><LatLonBox><north>1</north><south>0</south><east>1</east><west>0</west></LatLonBox></GroundOverlay></Document></kml>"##;
        let zip = crate::zip::write(&[("a.csv".into(), b"id,x,y\n1,1,2\n".to_vec()), ("o.kml".into(), only.to_vec())]).unwrap();
        let read = read_zip("mixed.zip", &zip).unwrap();
        assert_eq!(read.len(), 1);
        assert!(
            read[0].1.messages.iter().any(|m| m.contains("1 ground overlay (picture) isn't") && m.contains("o.kml (1)")),
            "{:?}",
            read[0].1.messages
        );
        // A zip of only that document is refused, saying its overlays and how to draw them.
        let e = read_zip("only.zip", &crate::zip::write(&[("o.kml".into(), only.to_vec())]).unwrap()).unwrap_err().to_string();
        assert!(e.contains("1 ground overlay (picture) isn't") && e.contains("o.kml (1)") && e.contains("unzip it and add the KML"), "{e}");
        // Without overlays, nothing is said.
        let plain = crate::zip::write(&[("a.gpx".into(), br#"<?xml version="1.0"?><gpx version="1.1" creator="t" xmlns="http://www.topografix.com/GPX/1/1"><wpt lat="1" lon="2"/></gpx>"#.to_vec())]).unwrap();
        assert!(read_zip("p.zip", &plain).unwrap().iter().all(|(_, r)| r.messages.is_empty()));
    }

    /// A zip's tables read as they do by themselves with the same options, on edge values too.
    #[test]
    fn a_zips_tables_read_as_they_do_alone_with_the_options() {
        let csv = "id,LongitudeOR,LatitudeOR\n1,10,20\n2,1e400,5\n3,NaN,5\n4,,5\n5,12,22\n";
        let opts = CsvOptions { x: Some("LongitudeOR".into()), y: Some(" latitudeor ".into()), ..Default::default() };
        let book = crate::sheets::xlsx(&[("ALL", &[&["id", "LongitudeOR", "LatitudeOR"], &["1", "10", "20"], &["2", "1e400", "5"]])]);
        let zip = crate::zip::write(&[
            ("a.csv".into(), csv.as_bytes().to_vec()),
            ("b.csv.gz".into(), gzip_csv(csv.as_bytes())),
            ("c.xlsx".into(), book.clone()),
            ("empty.csv".into(), b"id,LongitudeOR,LatitudeOR\n".to_vec()),
        ])
        .unwrap();
        let read = read_zip_layers("t.zip", &zip, &opts).unwrap();
        assert_eq!(read.len(), 4);
        let alone = [
            read_delimited_bytes("a.csv", csv.as_bytes(), &opts).unwrap(),
            read_delimited_bytes("b.csv.gz", &gzip_csv(csv.as_bytes()), &opts).unwrap(),
            crate::sheets::read(&book, "c", None, &opts).unwrap(),
        ];
        for (layer, (ds, report)) in read.iter().zip(&alone) {
            assert_eq!(layer.dataset.features, ds.features, "{}", layer.dataset.name);
            assert_eq!(layer.dataset.fields, ds.fields);
            assert_eq!(layer.report.messages, report.messages);
            assert_eq!(layer.report.skipped, report.skipped);
        }
        // The rows at 1e400 (infinity), NaN and the empty cell stay without a point, and are counted.
        let first = read.first();
        assert_eq!(first.map(|l| l.dataset.features.iter().filter(|f| f.geometry.is_some()).count()), Some(2));
        assert_eq!(first.map(|l| l.report.skipped), Some(3));
        // A header with the columns and no rows gives no point and nothing to say about columns.
        assert!(
            read.last().is_some_and(|l| l.dataset.features.is_empty() && !l.report.messages.iter().any(|m| m.contains("read without")))
        );
    }

    /// A table without the column named is read without the columns given, and says so; the
    /// others take them. Clean input says nothing.
    #[test]
    fn a_zip_member_lacking_a_column_given_is_read_without_the_columns_and_says_so() {
        let have = b"id,LongitudeOR,LatitudeOR\n1,10,20\n".to_vec();
        let only_x = b"id,longitude,latitude,LongitudeOR\n1,10,20,30\n".to_vec();
        let zip =
            crate::zip::write(&[("a.csv".into(), have.clone()), ("b.csv".into(), only_x), ("c.csv".into(), b"id,name\n1,x\n".to_vec())])
                .unwrap();
        let opts = CsvOptions { x: Some("LongitudeOR".into()), y: Some("LatitudeOR".into()), ..Default::default() };
        let read = read_zip_layers("t.zip", &zip, &opts).unwrap();
        let said = |name: &str| {
            read.iter()
                .find(|l| l.dataset.name == name)
                .map(|l| l.report.messages.iter().map(|m| m.as_str().to_string()).collect::<Vec<_>>())
        };
        // One notice for the zip, on its first layer, with how many tables took the columns and the others named.
        let all: Vec<String> = read.iter().flat_map(|l| l.report.messages.iter().map(|m| m.as_str().to_string())).collect();
        let lacking: Vec<&String> = all.iter().filter(|m| m.contains("lacking a column named")).collect();
        assert_eq!(
            lacking,
            [
                "t.zip: the x, y or WKT columns given were used by 1 of 3 tables; the rest were read without them, lacking a column named: b.csv (no y column 'LatitudeOR'); c.csv (no x column 'LongitudeOR')"
            ],
            "{all:?}"
        );
        assert!(read.first().is_some_and(|l| l.report.messages.iter().any(|m| m.as_str().contains("lacking a column named"))));
        assert_eq!(said("c"), Some(vec![]), "the other layers say nothing of it");
        assert!(read.iter().all(|l| l.report.columns_lacking.is_none()));
        // By detection `b` is still points, as it is without the columns given.
        assert_eq!(read.iter().find(|l| l.dataset.name == "b").map(|l| l.dataset.geometry_type), Some(GeometryType::Point));
        assert_eq!(read.iter().find(|l| l.dataset.name == "c").map(|l| l.dataset.geometry_type), Some(GeometryType::None));
        // Alone, a missing column is still an error.
        assert!(read_delimited_bytes("c.csv", b"id,name\n1,x\n", &opts).is_err());
        // The same zip without the columns given reads as before.
        let plain = read_zip("t.zip", &zip).unwrap();
        assert!(plain.iter().all(|(_, r)| !r.messages.iter().any(|m| m.contains("lacking a column named"))));
        // Every table having them says nothing about them.
        let clean = crate::zip::write(&[("a.csv".into(), have.clone()), ("b.csv".into(), have)]).unwrap();
        let read = read_zip_layers("t.zip", &clean, &opts).unwrap();
        assert!(read.iter().all(|l| l.report.messages.is_empty()), "{:?}", read.iter().map(|l| &l.report.messages).collect::<Vec<_>>());
    }

    /// A WKT column missing from some tables, or from all, is said once; the tables are still read.
    #[test]
    fn a_zips_missing_wkt_column_is_said_once_for_some_or_all_tables() {
        let opts = CsvOptions { wkt: Some("footprint".into()), ..Default::default() };
        let notices = |zip: &[u8]| -> (usize, Vec<String>) {
            let read = read_zip_layers("t.zip", zip, &opts).unwrap();
            let all = read.iter().flat_map(|l| l.report.messages.iter().map(|m| m.as_str().to_string())).collect::<Vec<_>>();
            (read.len(), all.into_iter().filter(|m| m.contains("lacking a column named")).collect())
        };
        let some =
            crate::zip::write(&[("a.csv".into(), b"id,footprint\n1,POINT (1 2)\n".to_vec()), ("b.csv".into(), b"id,name\n1,x\n".to_vec())])
                .unwrap();
        assert_eq!(
            notices(&some),
            (2, vec!["t.zip: the x, y or WKT columns given were used by 1 of 2 tables; the rest were read without them, lacking a column named: b.csv (no WKT column 'footprint')".to_string()])
        );
        let none =
            crate::zip::write(&[("a.csv".into(), b"id,name\n1,x\n".to_vec()), ("b.csv".into(), b"id,name\n2,y\n".to_vec())]).unwrap();
        assert_eq!(
            notices(&none),
            (2, vec!["t.zip: the x, y or WKT columns given were used by 0 of 2 tables; the rest were read without them, lacking a column named: a.csv (no WKT column 'footprint'); b.csv (no WKT column 'footprint')".to_string()])
        );
        // Many tables, one notice: the names are capped as the skipped members' are.
        let many: Vec<(String, Vec<u8>)> = (0..MAX_ZIP_LAYERS).map(|i| (format!("t{i:02}.csv"), b"id,name\n1,x\n".to_vec())).collect();
        let (read, said) = notices(&crate::zip::write(&many).unwrap());
        assert_eq!((read, said.len()), (MAX_ZIP_LAYERS, 1));
        assert!(said[0].contains("used by 0 of 32 tables") && said[0].contains("and 12 more"), "{said:?}");
    }

    /// `wkt` and `delimiter` reach a zip's tables; the other members ignore them.
    #[test]
    fn a_zips_wkt_and_delimiter_reach_its_tables() {
        let zip = crate::zip::write(&[
            ("a.csv".into(), b"id,footprint\n1,POINT (1 2)\n".to_vec()),
            ("b.csv".into(), b"a,b\tc\n1,2\t3\n".to_vec()),
        ])
        .unwrap();
        let wkt = CsvOptions { wkt: Some("footprint".into()), delimiter: Some(b','), ..Default::default() };
        let read = read_zip_layers("t.zip", &zip, &wkt).unwrap();
        assert_eq!(read.iter().find(|l| l.dataset.name == "a").map(|l| l.dataset.features.len()), Some(1));
        assert_eq!(read.iter().find(|l| l.dataset.name == "a").map(|l| l.dataset.geometry_type), Some(GeometryType::Point));
        let tab = CsvOptions { delimiter: Some(b'\t'), ..Default::default() };
        let read = read_zip_layers("t.zip", &zip, &tab).unwrap();
        let names = |name: &str| {
            read.iter().find(|l| l.dataset.name == name).map(|l| l.dataset.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
        };
        assert_eq!(names("b"), Some(vec!["a,b".to_string(), "c".to_string()]));
        // `x` without `y` skips a table that has it, and names it, rather than reading it as something else.
        let lone = CsvOptions { x: Some("id".into()), ..Default::default() };
        let read = read_zip_layers("t.zip", &zip, &lone).unwrap_or_default();
        let said: Vec<String> = read.iter().flat_map(|l| l.report.messages.iter().map(|m| m.as_str().to_string())).collect();
        assert!(said.iter().any(|m| m.contains("a.csv") && m.contains("give both the x and the y column")), "{said:?}");
    }

    /// A zipped LandXML file is read in the system the zip is given, as it is by itself.
    #[test]
    fn a_zipped_landxml_file_takes_the_zips_system() {
        let xml = br#"<?xml version="1.0"?><LandXML xmlns="http://www.landxml.org/schema/LandXML-1.2" version="1.2"><CgPoints><CgPoint name="a">4649776 500000</CgPoint></CgPoints></LandXML>"#;
        let zip = crate::zip::write(&[("site.xml".into(), xml.to_vec())]).unwrap();
        let crs = Crs::from_epsg(32633);
        let given = read_zip_in("site.zip", &zip, crs).unwrap();
        let alone = crate::landxml::read("site.xml", xml, crs).unwrap();
        assert_eq!(given.len(), alone.len());
        assert_eq!(given[0].0.held_in, alone[0].0.held_in);
        assert_eq!(given[0].0.features, alone[0].0.features);
        assert!(!given[0].1.messages.iter().any(|m| m.contains("\"crs\"")), "{:?}", given[0].1.messages);
        let none = read_zip_in("site.zip", &zip, None).unwrap();
        assert!(none[0].1.messages.iter().any(|m| m.contains("\"crs\"")), "{:?}", none[0].1.messages);
    }

    /// A zipped KML gives every layer with its styles, as the same file added by itself does.
    #[test]
    fn a_zipped_kml_keeps_its_layers_and_styles() {
        let doc = br##"<?xml version="1.0"?><kml xmlns="http://www.opengis.net/kml/2.2"><Document><Style id="red"><LineStyle><color>ff0000ff</color><width>3</width></LineStyle></Style><Placemark><styleUrl>#red</styleUrl><Point><coordinates>1,2</coordinates></Point></Placemark><Placemark><styleUrl>#red</styleUrl><LineString><coordinates>0,0 1,1</coordinates></LineString></Placemark></Document></kml>"##;
        let alone = read_layers("a.kml", doc).unwrap();
        assert_eq!(alone.len(), 2);
        assert!(alone.iter().all(|l| !l.styles.is_empty()));
        let zipped = read_layers("a.zip", &crate::zip::write(&[("a.kml".into(), doc.to_vec())]).unwrap()).unwrap();
        assert_eq!(zipped.len(), alone.len());
        for (z, a) in zipped.iter().zip(&alone) {
            assert_eq!(z.dataset.features, a.dataset.features);
            assert_eq!(format!("{:?}", z.styles), format!("{:?}", a.styles));
        }
    }

    /// Cancellation while the CSV parser asks for more of a long DAT header stays cancellation.
    #[test]
    fn gzip_long_dat_header_preserves_cancellation() {
        use std::io::{Read, Write};
        use std::sync::{Arc, atomic::Ordering};
        struct HeaderRead {
            bytes: std::io::Cursor<Vec<u8>>,
            probe: Arc<crate::progress::tests::Counted>,
        }
        impl Read for HeaderRead {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let limit = buf.len().min(4096);
                let n = self.bytes.read(&mut buf[..limit])?;
                if self.bytes.position() >= 96 << 10 {
                    self.probe.cancel.store(true, Ordering::Relaxed);
                }
                Ok(n)
            }
        }
        // Stored blocks ensure decoding the first 64 KiB cannot consume the cancellation point.
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::none());
        encoder.write_all(format!("{},value\nA,1\n", "h".repeat(200_000)).as_bytes()).unwrap();
        let probe = Arc::new(crate::progress::tests::Counted::default());
        let reader = HeaderRead { bytes: std::io::Cursor::new(encoder.finish().unwrap()), probe: probe.clone() };
        let _guard = crate::progress::install(Some(probe.clone()));
        assert!(matches!(read_gzip_text(reader, "long.dat.gz", &CsvOptions::default()), Err(DataError::Cancelled)));
        assert!(probe.cancel.load(Ordering::Relaxed));
    }

    #[test]
    fn gzip_expansion_is_bounded_and_cancellable() {
        use std::io::Read;
        let bytes = gzip_csv(b"id,count\nA,12\n");
        let mut limited = GzipText::new(bytes.as_slice());
        limited.left = 4;
        assert!(limited.read_to_end(&mut Vec::new()).is_err());
        assert_eq!(gzip_text_prefix(bytes.as_slice(), 2).unwrap(), b"id");
        let probe = crate::progress::tests::Counted::cancelling_after(0);
        let _guard = crate::progress::install(Some(probe));
        assert!(matches!(read_bytes("counts.csv.gz", &bytes), Err(DataError::Cancelled)));
    }

    #[test]
    fn published_dat_and_gtfs_imports() {
        let (table, report) = read_bytes("summary.dat", b"id|count\nA|12\n").unwrap();
        assert_eq!(table.geometry_type, GeometryType::None);
        assert_eq!(table.value(0, 1), &Value::Int(12));
        assert!(report.messages.is_empty());
        assert_eq!(read_bytes("quoted.dat", b"id|name\nA|\"Main|First\"\n").unwrap().0.value(0, 1), &Value::Text("Main|First".into()));
        assert!(read_bytes("binary.dat", b"\0\x01\x02").unwrap_err().to_string().contains("rename"));
        let zip = crate::zip::write(&[
            ("feed/stops.txt".into(), b"stop_id,stop_name,stop_lat,stop_lon\ns1,\"Main, First\",35.1,-89.9\n".to_vec()),
            ("feed/routes.txt".into(), b"route_id,route_short_name\nr1,Main\n".to_vec()),
            ("feed/transfers.txt".into(), b"from_stop_id,to_stop_id,transfer_type\n".to_vec()),
            ("README.txt".into(), b"A transit feed.\nRead the documentation.\n".to_vec()),
        ])
        .unwrap();
        let layers = read_zip("transit.zip", &zip).unwrap();
        assert_eq!(layers.len(), 3);
        assert_eq!(layers[2].0.name, "transfers");
        assert!(layers[2].0.features.is_empty());
        assert_eq!(layers[2].0.fields.len(), 3);
        assert_eq!(layers[0].0.name, "routes");
        assert_eq!(layers[0].0.geometry_type, GeometryType::None);
        assert_eq!(layers[1].0.features[0].geometry, Some(Geometry::Point(Coord::new(-89.9, 35.1))));
        assert!(layers[0].1.messages.iter().any(|m| m.contains("README.txt")));
        let readme = crate::zip::write(&[
            ("nested/README.txt".into(), b"README\nA transit feed.\nRead the documentation.\n".to_vec()),
            ("ids.txt".into(), b"id\nA\n".to_vec()),
        ])
        .unwrap();
        let layers = read_zip("readme.zip", &readme).unwrap();
        assert_eq!(layers.len(), 1);
        assert_eq!(layers[0].0.name, "ids");
        assert!(layers[0].1.messages.iter().any(|m| m.contains("nested/README.txt")));
        let clean = crate::zip::write(&[("ids.txt".into(), b"id\nA\n".to_vec())]).unwrap();
        let layers = read_zip("ids.zip", &clean).unwrap();
        assert_eq!(layers[0].0.value(0, 0), &Value::Text("A".into()));
        assert!(layers[0].1.messages.is_empty());
        let ragged =
            crate::zip::write(&[("ids.txt".into(), b"id\nA\n".to_vec()), ("ragged.txt".into(), b"id,n\nA,1,extra\n".to_vec())]).unwrap();
        let layers = read_zip("ragged.zip", &ragged).unwrap();
        assert!(layers[0].1.messages.iter().any(|m| m.contains("ragged.txt") && m.contains("extract")));
    }

    /// A supplied ZIP CRS also places coordinates from its delimited members.
    #[test]
    fn zip_text_tables_use_the_supplied_crs() {
        let bytes = b"id,easting,northing\nA,500000,4649776.22482\n";
        let zip = crate::zip::write(&[("projected.txt".into(), bytes.to_vec()), ("projected.csv.gz".into(), gzip_csv(bytes))]).unwrap();
        let crs = Crs::from_epsg(32633).unwrap();
        let layers = read_zip_in("projected.zip", &zip, Some(crs)).unwrap();
        assert_eq!(layers.len(), 2);
        for (table, report) in layers {
            let point = table.in_lonlat().unwrap().features[0].geometry.as_ref().unwrap().label_point().unwrap();
            assert!((point.x - 15.0).abs() < 1e-6 && (point.y - 42.0).abs() < 1e-6, "{point:?}");
            assert_eq!(table.crs, Some(crs));
            assert!(report.messages.is_empty(), "{:?}", report.messages);
        }
    }

    #[test]
    fn zipped_geodatabase_has_actionable_refusal() {
        let zip = crate::zip::write(&[("County.GDB/a00000001.gdbtable".into(), vec![0])]).unwrap();
        let error = read_zip("county.zip", &zip).err().unwrap().to_string();
        assert!(error.contains("unzip") && error.contains(".gdb folder"), "{error}");
        let mut entries = vec![("county.gdb/a00000001.gdbtable".into(), vec![0]), ("counts.csv".into(), b"id,n\nA,12\n".to_vec())];
        entries.extend((0..21).map(|i| (format!("bad{i}.csv.gz"), vec![0])));
        let mixed = crate::zip::write(&entries).unwrap();
        let layers = read_zip("mixed.zip", &mixed).unwrap();
        assert!(layers[0].1.messages.iter().any(|m| m.contains(".gdb folder")));
    }

    #[test]
    fn gathered_shapefile_refuses_competing_companions() {
        let mut ds = Dataset::new("places", GeometryType::Point, vec![]);
        ds.push_next(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![]);
        let (parts, _) = shapefile_parts(&ds).unwrap();
        let files: Vec<_> = parts.into_iter().map(|(e, b)| (format!("places.{e}"), b)).collect();
        for duplicate in [false, true] {
            let mut files = files.clone();
            if duplicate {
                let index = files.iter().find(|(name, _)| name == "places.shx").unwrap().1.clone();
                files.push(("places.SHX".into(), index));
            }
            let (gathered, problems) = gather_shapefiles(files);
            assert!(problems.is_empty());
            assert_eq!(gathered.len(), 1);
            let (name, bytes) = &gathered[0];
            if duplicate {
                let entries = crate::zip::read_matching(bytes, |n| n == "places.SHX").unwrap();
                assert_eq!(entries, [("places.SHX".into(), Vec::new())]);
            }
            if duplicate {
                let error = read_zip(name, bytes).unwrap_err().to_string();
                assert!(error.contains("ambiguous Shapefile") && error.contains("places.SHX"), "{error}");
            } else {
                let layers = read_zip(name, bytes).unwrap();
                assert!(layers[0].1.messages.is_empty());
            }
        }
    }

    #[test]
    fn zipped_shapefile_ignores_extra_encoding_and_projection_with_overrides() {
        let mut ds = Dataset::new("places", GeometryType::Point, vec![]);
        ds.push_next(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![]);
        let (parts, _) = shapefile_parts(&ds).unwrap();
        let mut entries: Vec<_> = parts.into_iter().map(|(ext, bytes)| (format!("places.{ext}"), bytes)).collect();
        entries.push(("places.CPG".into(), b"UTF-8".to_vec()));
        entries.push(("places.PRJ".into(), Vec::new()));
        let zip = crate::zip::write(&entries).unwrap();
        let error = read_zip("places.zip", &zip).unwrap_err().to_string();
        assert!(error.contains("ambiguous Shapefile"), "{error}");
        let options = CsvOptions { crs: Some(Crs::from_epsg(4326).unwrap()), ..Default::default() };
        let layers = read_zip_layers_with_encoding("places.zip", &zip, &options, Some("UTF-8")).unwrap();
        assert!(layers[0].report.messages.iter().all(|n| n.loss != Some(crate::loss::LossCode::DroppedShapefileCompanion)));
    }

    #[test]
    fn a_gathered_dbf_in_another_directory_stays_separate() {
        let mut ds = Dataset::new("places", GeometryType::Point, vec![]);
        ds.push_next(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![]);
        let (parts, _) = shapefile_parts(&ds).unwrap();
        let mut files = vec![("tables/places.dbf".to_string(), vec![1])];
        files.extend(parts.into_iter().map(|(ext, bytes)| (format!("places.{ext}"), bytes)));
        let (gathered, problems) = gather_shapefiles(files);
        assert!(problems.is_empty());
        assert_eq!(gathered.len(), 2);
        assert_eq!(gathered[0], ("tables/places.dbf".to_string(), vec![1]));
        let (name, bytes) = &gathered[1];
        let layers = read_zip(name, bytes).unwrap();
        assert_eq!(layers[0].0.features.len(), 1);
        assert!(layers[0].1.messages.is_empty());
    }

    /// A DBF in another folder is a table, even with the Shapefile's base name. Both read;
    /// paired sidecars and resource forks never become extra tables.
    #[test]
    fn zipped_standalone_dbf_opens_as_table() {
        let mut ds = Dataset::new("places", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        ds.push_next(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Text("one".into())]);
        ds.push_next(Some(Geometry::Point(Coord::new(3.0, 4.0))), vec![Value::Text("two".into())]);
        let (parts, lost) = shapefile_parts(&ds).unwrap();
        assert_eq!(lost, 0);
        let dbf = parts.iter().find(|(e, _)| *e == "dbf").unwrap().1.clone();
        let mut entries: Vec<_> = parts.into_iter().map(|(e, b)| (format!("shapes/Places.{}", e.to_ascii_uppercase()), b)).collect();
        // Pairing ignores case, including the folder name.
        entries.iter_mut().find(|(n, _)| n.ends_with(".DBF")).unwrap().0 = "SHAPES/places.dbf".into();
        let clean = read_zip("county.zip", &crate::zip::write(&entries).unwrap()).unwrap();
        assert_eq!(clean.len(), 1);
        assert_eq!(clean[0].0.features.len(), 2);
        assert!(clean[0].1.messages.is_empty(), "{:?}", clean[0].1.messages);

        entries.push(("tables/Places.DBF".into(), dbf.clone()));
        entries.push(("__MACOSX/._table.dbf".into(), dbf.clone()));
        let mixed = read_zip("county.zip", &crate::zip::write(&entries).unwrap()).unwrap();
        assert_eq!(mixed.len(), 2);
        assert_eq!(mixed[0].0.geometry_type, GeometryType::Point);
        assert_eq!(mixed[1].0.geometry_type, GeometryType::None);
        assert_eq!(mixed[1].0.features.len(), 2);
        assert_eq!(mixed[1].0.source.as_deref(), Some("county.zip/tables/Places.DBF"));
        assert_eq!(mixed[1].0.value(1, 0), &Value::Text("two".into()));
        assert_eq!(mixed[0].0.features.len(), 2);
        assert_eq!(mixed[0].0.value(1, 0), &Value::Text("two".into()));
        assert!(mixed.iter().all(|(_, r)| r.messages.is_empty()));
        // A second `.dbf` beside the Shapefile makes its companion match ambiguous.
        entries.push(("shapes/PLACES.dbf".into(), dbf.clone()));
        let error = read_zip("county.zip", &crate::zip::write(&entries).unwrap()).unwrap_err().to_string();
        assert!(error.contains("ambiguous Shapefile") && error.contains("shapes/PLACES.dbf"), "{error}");
        // Tables count toward the same 32-item budget as layers.
        let entries: Vec<_> = (0..33).map(|i| (format!("tables/table{i:02}.dbf"), dbf.clone())).collect();
        let limited = read_zip("tables.zip", &crate::zip::write(&entries).unwrap()).unwrap();
        assert_eq!(limited.len(), MAX_ZIP_LAYERS);
        assert_eq!(limited[0].1.messages, ["tables.zip: skipped tables/table32.dbf (past the 32-layer limit)"]);
    }

    /// A small file can expand into many owned rows; both loose and zipped tables must fit
    /// the retained-memory allowance, shared with other archive tables.
    #[test]
    fn standalone_dbf_rows_share_the_zip_memory_budget() {
        let mut ds = Dataset::new("small", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        for _ in 0..32 {
            ds.push_next(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Text("one".into())]);
        }
        let (parts, _) = shapefile_parts(&ds).unwrap();
        let bytes = &parts.iter().find(|(ext, _)| *ext == "dbf").unwrap().1;
        let mut left = 1 << 20;
        let (table, report) = read_dbf(bytes.clone(), None, "small", &mut left, None).unwrap();
        assert_eq!(table.features.len(), 32);
        assert!(report.messages.is_empty());
        let cost = (1 << 20) - left;
        let error = read_dbf(bytes.clone(), None, "small", &mut (cost - 1), None).unwrap_err();
        assert!(matches!(error, DataError::Format(_)) && error.to_string().contains("memory budget"), "{error}");
        let zip = crate::zip::write(&[("a.dbf".into(), bytes.clone()), ("b.dbf".into(), bytes.clone())]).unwrap();
        let limited = read_zip_budget("tables.zip", &zip, None, &mut (cost * 3 / 2)).unwrap();
        assert_eq!(limited.len(), 1);
        assert!(limited[0].1.messages.iter().any(|m| m.contains("b.dbf") && m.contains("memory budget")));
        let clean = read_zip_budget("tables.zip", &zip, None, &mut (cost * 3)).unwrap();
        assert_eq!(clean.len(), 2);
        assert!(clean.iter().all(|(_, report)| report.messages.is_empty()));
    }

    #[test]
    fn standalone_dbf_checks_the_decoded_record_while_copying_text() {
        let text = Value::Text("a".repeat(200));
        let mut ds = Dataset::new("one", GeometryType::Point, (0..4).map(|i| Field::new(format!("a{i}"), FieldType::Text)).collect());
        ds.push_next(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![text.clone(); 4]);
        let (parts, _) = shapefile_parts(&ds).unwrap();
        let bytes = &parts.iter().find(|(ext, _)| *ext == "dbf").unwrap().1;
        let read = |left: &mut usize| read_dbf(bytes.clone(), None, "one", left, None);
        let mut left = 1 << 20;
        let (table, report) = read(&mut left).unwrap();
        assert_eq!(table.features.value(0, 3), &text);
        assert!(report.messages.is_empty());
        let retained = (1 << 20) - left;
        // The stored table, row values, source file and raw record buffer fit, with room
        // for the small loss counters. The decoded record still has to fit beside those.
        let mut limit =
            retained + allocation_block(bytes.len()) + allocation_block(4 * size_of::<Value>()) + allocation_block(4 * 200) + 384;
        assert!(matches!(read(&mut limit), Err(DataError::Format(e)) if e.contains("memory budget")));
        // With room for conversion, the decoded record is released before installing the part.
        let (table, _) = read(&mut (limit + 1024)).unwrap();
        assert_eq!(table.features.value(0, 3), &text);
    }

    /// An oversized Shapefile part names the failing file and advises keeping the parts together.
    #[test]
    fn oversized_shapefile_part_reports_whole_dataset_advice() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("roads.shp");
        std::fs::File::create(&path).unwrap();
        std::fs::File::create(path.with_extension("dbf")).unwrap();
        let limit = (max_bytes() >> 20).to_string();
        for ext in ["shp", "dbf", "shx"] {
            let sidecar = path.with_extension(ext);
            let file = std::fs::File::create(&sidecar).unwrap();
            file.set_len(max_bytes() + 1).unwrap();
            for result in [read_path(&path), read_shapefile_in(&path, "roads", Some(Crs::LonLat))] {
                let error = result.unwrap_err().to_string();
                assert_eq!(file_size_error_args(&error), Some((sidecar.to_str().unwrap(), limit.as_str(), FileSizeAdvice::Shapefile)));
                assert!(error.contains("Split the whole Shapefile"), "{error}");
            }
            file.set_len(0).unwrap();
        }
    }

    #[test]
    fn oversized_standalone_dbf_reports_limit_and_table_advice() {
        // A sparse file exercises the production cap without allocating or reading its contents.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("communities.DBF");
        std::fs::File::create(&path).unwrap().set_len(max_bytes() + 1).unwrap();

        let error = read_path(&path).unwrap_err().to_string();
        let limit = (max_bytes() >> 20).to_string();
        assert_eq!(file_size_error_args(&error), Some((path.to_str().unwrap(), limit.as_str(), FileSizeAdvice::Split)));
        assert!(error.contains("Split the data into smaller files"), "{error}");
    }

    /// Standalone tables share Shapefile typing and loss notices; .cpg wins over the header,
    /// including when loose files are gathered for a browser upload.
    #[test]
    fn standalone_dbf_keeps_typed_rows_and_cpg() {
        use shapefile::dbase::{FieldValue, Record, TableWriterBuilder};
        use std::io::Cursor;
        let mut bytes = Cursor::new(Vec::new());
        let table = TableWriterBuilder::with_encoding(shapefile::dbase::encoding::EncodingRs::from(encoding_rs::WINDOWS_1252))
            .add_character_field("name".try_into().unwrap(), 12)
            .add_numeric_field("count".try_into().unwrap(), 8, 0)
            .add_numeric_field("amount".try_into().unwrap(), 12, 2)
            .add_logical_field("active".try_into().unwrap())
            .add_date_field("day".try_into().unwrap());
        {
            let mut writer = table.build_with_dest(&mut bytes);
            let mut row = Record::default();
            row.insert("name".into(), FieldValue::Character(Some("Málaga".into())));
            row.insert("count".into(), FieldValue::Numeric(Some(7.0)));
            // A whole value with decimals declared still has Double type.
            row.insert("amount".into(), FieldValue::Numeric(Some(2.0)));
            row.insert("active".into(), FieldValue::Logical(Some(true)));
            row.insert("day".into(), FieldValue::Date(Some(shapefile::dbase::Date::new(14, 11, 2026).unwrap())));
            writer.write_record(&row).unwrap();
            writer.finalize().unwrap();
        }
        let mut bytes = bytes.into_inner();
        bytes[29] = 0; // No language driver: the .cpg must be used.
        let dir = std::env::temp_dir().join(format!("rustgis-lone-dbf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("communities.DBF");
        std::fs::write(&path, &bytes).unwrap();
        std::fs::write(path.with_extension("cPg"), b"1252").unwrap();
        let (ds, report) = read_path(&path).unwrap();
        assert_eq!(ds.geometry_type, GeometryType::None);
        assert_eq!(ds.features.len(), 1);
        assert_eq!(
            ds.fields.iter().map(|f| f.ty).collect::<Vec<_>>(),
            [FieldType::Text, FieldType::Integer, FieldType::Double, FieldType::Boolean, FieldType::Date]
        );
        assert_eq!(
            ds.features[0].attrs,
            [
                Value::Text("Málaga".into()),
                Value::Int(7),
                Value::Float(2.0),
                Value::Bool(true),
                Value::Date(crate::date::Date::from_ymd(2026, 11, 14).unwrap())
            ]
        );
        assert!(report.messages.is_empty(), "{:?}", report.messages);
        let (uploads, notes) =
            gather_shapefiles(vec![("communities.DBF".into(), bytes.clone()), ("communities.CPG".into(), b"1252".to_vec())]);
        assert!(notes.is_empty());
        assert_eq!(uploads.len(), 1);
        let read = read_layers(&uploads[0].0, &uploads[0].1).unwrap();
        assert_eq!(read[0].dataset.features, ds.features);
        assert!(read[0].report.messages.is_empty());
        // Unknown metadata and an invalid date are counted just as in Shapefile attributes.
        let offset = u16::from_le_bytes([bytes[8], bytes[9]]) as usize + 1 + 12 + 8 + 12 + 1;
        bytes[offset..offset + 8].copy_from_slice(b"20260230");
        std::fs::write(&path, &bytes).unwrap();
        std::fs::write(path.with_extension("cPg"), b"unknown-page").unwrap();
        let (bad, report) = read_path(&path).unwrap();
        assert_eq!(bad.value(0, 4), &Value::Null);
        assert!(report.messages.iter().any(|m| m.contains(".cpg")), "{:?}", report.messages);
        assert!(report.messages.iter().any(|m| m.contains("1") && m.contains("day")), "{:?}", report.messages);
        // A cut-short record must stop with an error; dbase can repeat the same I/O error.
        bytes.truncate(u16::from_le_bytes([bytes[8], bytes[9]]) as usize + 2);
        assert!(read_bytes("short.dbf", &bytes).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn zipped_orphan_mid_is_named_in_notice() {
        let mut entries = vec![("counts.csv".into(), b"id,n\nA,12\n".to_vec())];
        let clean = read_zip("map.zip", &crate::zip::write(&entries).unwrap()).unwrap();
        assert!(clean[0].1.messages.is_empty());
        entries.push(("tables/Addresses.MID".into(), b"1,Main St".to_vec()));
        let mixed = read_zip("map.zip", &crate::zip::write(&entries).unwrap()).unwrap();
        assert_eq!(mixed[0].1.messages, ["map.zip: skipped tables/Addresses.MID (no .mif beside it)"]);
        let error = read_zip("map.zip", &crate::zip::write(&entries[1..]).unwrap()).unwrap_err().to_string();
        assert!(error.contains("tables/Addresses.MID (no .mif beside it)"), "{error}");
    }

    /// Zipped Shapefiles are read from memory (the web app's way to open them), with their `.prj`,
    /// from folders inside the archive, beside other vector files; truncations are errors.
    /// The zip of `files` with the checksum its central directory gives `name` wrong.
    fn wrong_crc(files: &[(String, Vec<u8>)], name: &str) -> Vec<u8> {
        let mut zip = crate::zip::write(files).unwrap();
        let mut at = 0;
        while let Some(i) = zip.get(at..).and_then(|z| z.windows(4).position(|w| w == b"PK\x01\x02")).map(|i| at + i) {
            let len = usize::from(u16::from_le_bytes([zip[i + 28], zip[i + 29]]));
            if zip[i + 46..i + 46 + len] == *name.as_bytes() {
                zip[i + 16] ^= 1;
            }
            at = i + 46;
        }
        zip
    }

    #[test]
    fn zipped_shapefiles() {
        use shapefile::dbase::{FieldValue, Record, TableWriterBuilder};
        use std::io::Cursor;
        let (mut shp, mut shx, mut dbf) = (Cursor::new(Vec::new()), Cursor::new(Vec::new()), Cursor::new(Vec::new()));
        {
            let table = TableWriterBuilder::new().add_character_field("name".try_into().unwrap(), 10);
            let mut w = shapefile::Writer::new(shapefile::ShapeWriter::with_shx(&mut shp, &mut shx), table.build_with_dest(&mut dbf));
            let mut r = Record::default();
            r.insert("name".into(), FieldValue::Character(Some("paris".into())));
            w.write_shape_and_record(&shapefile::Point::new(451_219.33, 5_411_550.20), &r).unwrap();
        }
        let prj = r#"PROJCS["WGS_1984_UTM_Zone_31N",GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["False_Easting",500000.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",3.0],PARAMETER["Scale_Factor",0.9996],PARAMETER["Latitude_Of_Origin",0.0],UNIT["Meter",1.0]]"#;
        let geojson = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"n":1},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
        let entries = vec![
            ("data/Paris.SHP".to_string(), shp.into_inner()),
            ("data/Paris.shx".to_string(), shx.into_inner()),
            ("data/Paris.dbf".to_string(), dbf.into_inner()),
            ("data/Paris.prj".to_string(), prj.as_bytes().to_vec()),
            ("__MACOSX/data/._Paris.shp".to_string(), vec![0; 10]),
            ("extra/points.geojson".to_string(), geojson.as_bytes().to_vec()),
            ("ne_VERSION.txt".to_string(), b"5.1.1".to_vec()),
        ];
        let zip = crate::zip::write(&entries).unwrap();
        let layers = read_zip("upload.zip", &zip).unwrap();
        assert_eq!(layers.len(), 2);
        let (ds, rep) = &layers[0];
        assert_eq!(ds.name, "Paris");
        let c = ds.in_lonlat().unwrap().features[0].geometry.as_ref().and_then(Geometry::label_point).unwrap();
        assert!((c.x - 2.335).abs() < 1e-6 && (c.y - 48.855).abs() < 1e-6, "{c:?}");
        assert!(rep.messages.iter().any(|m| m.contains("ne_VERSION.txt")), "{:?}", rep.messages);
        assert_eq!(ds.value(0, 0), &Value::Text("paris".into()));
        assert_eq!(layers[1].0.name, "points");
        // read_bytes takes the first layer.
        assert_eq!(read_bytes("upload.zip", &zip).unwrap().0.name, "Paris");
        // Without its .dbf the Shapefile is skipped (and said); the rest of the archive is read.
        let no_dbf: Vec<_> = entries.iter().filter(|(n, _)| !n.ends_with(".dbf")).cloned().collect();
        let layers = read_zip("x.zip", &crate::zip::write(&no_dbf).unwrap()).unwrap();
        assert_eq!(layers.len(), 1);
        assert!(layers[0].1.messages.iter().any(|m| m.contains("no .dbf")), "{:?}", layers[0].1.messages);
        // A metadata file that isn't GeoJSON doesn't keep the Shapefile out.
        let mut with_meta = entries.clone();
        with_meta.push(("data/metadata.json".to_string(), br#"{"title": "not GeoJSON"}"#.to_vec()));
        let layers = read_zip("x.zip", &crate::zip::write(&with_meta).unwrap()).unwrap();
        assert_eq!(layers.len(), 2);
        assert!(layers[0].1.messages.iter().any(|m| m.contains("metadata.json")), "{:?}", layers[0].1.messages);
        // A vector tile set's .pbf files aren't read as OpenStreetMap extracts (nor said).
        let mut with_tiles = entries.clone();
        with_tiles.extend((0..3).map(|i| (format!("tiles/3/{i}/1.pbf"), vec![0x1a, 2, 0, 0])));
        let layers = read_zip("x.zip", &crate::zip::write(&with_tiles).unwrap()).unwrap();
        assert_eq!(layers.len(), 2);
        assert!(layers[0].1.messages.iter().all(|m| !m.contains(".pbf")), "{:?}", layers[0].1.messages);
        // A zip inside the zip and a .pbf that isn't an extract (a service's page) are named, not
        // left out without a word.
        let mut with_inner = entries.clone();
        with_inner.push(("inner.zip".to_string(), crate::zip::write(&[("a.csv".to_string(), b"x,y\n1,2\n".to_vec())]).unwrap()));
        with_inner.push(("page.pbf".to_string(), vec![0x1a, 2, 0, 0]));
        let layers = read_zip("x.zip", &crate::zip::write(&with_inner).unwrap()).unwrap();
        assert_eq!(layers.len(), 2);
        let said = layers[0].1.messages.texts().collect::<Vec<_>>().join(" | ");
        assert!(said.contains("inner.zip (a zip inside the zip: extract it and add it by itself)"), "{said}");
        assert!(said.contains("page.pbf (a .pbf that isn't an OpenStreetMap extract: extract it and add it by itself)"), "{said}");
        assert!(is_tile_path("tiles/3/1/2.pbf") && !is_tile_path("page.pbf") && !is_tile_path("a/b/1.pbf"));
        // Nothing readable at all is an error.
        let only_shp: Vec<_> = entries.iter().filter(|(n, _)| n.ends_with(".SHP")).cloned().collect();
        assert!(read_zip("x.zip", &crate::zip::write(&only_shp).unwrap()).is_err());
        // Nothing to read.
        assert!(read_zip("x.zip", &crate::zip::write(&[("a.txt.bak".to_string(), vec![1])]).unwrap()).is_err());
        for n in (0..zip.len()).step_by(37) {
            let _ = read_zip("x.zip", &zip[..n]);
        }
        // A .shp alone is refused with a hint to zip it.
        assert!(read_bytes("x.shp", &entries[0].1).is_err());
        // Shapefiles past the layer limit are named, not dropped unsaid; at the limit nothing is said.
        let shapefiles = |count: usize| -> Vec<(String, Vec<u8>)> {
            (0..count).flat_map(|i| entries.iter().take(4).map(move |(n, b)| (format!("s{i:02}.{}", ext(n)), b.clone()))).collect()
        };
        fn ext(n: &str) -> String {
            n.rsplit('.').next().unwrap_or_default().to_ascii_lowercase()
        }
        let layers = read_zip("x.zip", &crate::zip::write(&shapefiles(MAX_ZIP_LAYERS + 2)).unwrap()).unwrap();
        assert_eq!(layers.len(), MAX_ZIP_LAYERS);
        assert_eq!(layers[0].1.messages, ["x.zip: skipped s32.shp (past the 32-layer limit); s33.shp (past the 32-layer limit)"]);
        let layers = read_zip("x.zip", &crate::zip::write(&shapefiles(MAX_ZIP_LAYERS)).unwrap()).unwrap();
        assert_eq!(layers.len(), MAX_ZIP_LAYERS);
        assert!(layers.iter().all(|(_, r)| r.messages.is_empty()), "{:?}", layers[0].1.messages);
        // MapInfo files past the limit are named too (by the loop over the other members, which
        // they're left to), once each.
        let mif = b"Version 300\nColumns 1\n  id Integer\nData\nPoint 1 2\n".to_vec();
        let mifs = |count: usize| -> Vec<(String, Vec<u8>)> {
            (0..count).flat_map(|i| [(format!("m{i:02}.mif"), mif.clone()), (format!("m{i:02}.mid"), b"1\n".to_vec())]).collect()
        };
        let layers = read_zip("x.zip", &crate::zip::write(&mifs(MAX_ZIP_LAYERS + 1)).unwrap()).unwrap();
        assert_eq!(layers.len(), MAX_ZIP_LAYERS);
        assert_eq!(layers[0].1.messages, ["x.zip: skipped m32.mif (past the 32-layer limit)"]);
        let layers = read_zip("x.zip", &crate::zip::write(&mifs(MAX_ZIP_LAYERS)).unwrap()).unwrap();
        assert!(layers.iter().all(|(_, r)| r.messages.is_empty()), "{:?}", layers[0].1.messages);
        // A damaged `.mid` beside a `.mif` past the limit is still checked: the archive is refused.
        assert!(read_zip("x.zip", &wrong_crc(&mifs(MAX_ZIP_LAYERS + 1), "m32.mid")).is_err());
        // A long list of skipped members names the first ones and counts the rest.
        let layers = read_zip("x.zip", &crate::zip::write(&mifs(MAX_ZIP_LAYERS + 25)).unwrap()).unwrap();
        let note = &layers[0].1.messages[0];
        assert!(note.contains("m51.mif") && !note.contains("m52.mif") && note.ends_with("; and 5 more"), "{note:?}");
    }

    /// A zipped Shapefile's `.shp` and `.dbf`, though read as streams, stay within what the archive may
    /// expand to ([`crate::zip::MAX_TOTAL`]) and a member may ([`crate::zip::MAX_ENTRY`]), as when they
    /// were inflated whole: sizes the central directory claims are refused before anything is read.
    #[test]
    fn a_zipped_shapefile_stays_within_what_the_archive_may_expand_to() {
        let mut ds = Dataset::new("p", GeometryType::Point, vec![Field::new("owner", FieldType::Text)]);
        for i in 0..200 {
            ds.push(Some(Geometry::Point(Coord::new(f64::from(i), 1.0))), vec![Value::Text(format!("owner {i}"))]);
        }
        let (zip, _) = write_bytes(&ds, "zip").unwrap();
        assert_eq!(read_zip("p.zip", &zip).unwrap()[0].0.features.len(), 200);
        // The zip with the central directory saying `member` expands to `size`.
        let claiming = |sizes: &[(&str, u32)]| {
            let mut zip = zip.clone();
            let mut at = 0;
            while let Some(i) = zip.get(at..).and_then(|z| z.windows(4).position(|w| w == b"PK\x01\x02")).map(|i| at + i) {
                let len = usize::from(u16::from_le_bytes([zip[i + 28], zip[i + 29]]));
                let name = String::from_utf8_lossy(&zip[i + 46..i + 46 + len]).into_owned();
                if let Some((_, size)) = sizes.iter().find(|(n, _)| *n == name) {
                    zip[i + 24..i + 28].copy_from_slice(&size.to_le_bytes());
                }
                at = i + 46;
            }
            zip
        };
        let e = read_zip("p.zip", &claiming(&[("p.shp", 0x6000_0000)])).unwrap_err().to_string();
        assert!(e.contains("p.shp is too large: it expands to 1536 MiB"), "{e}");
        let e = read_zip("p.zip", &claiming(&[("p.shp", 0x2000_0000), ("p.dbf", 0x3000_0000)])).unwrap_err().to_string();
        assert!(e.contains("p.dbf is too large: it expands to") && e.contains("left to expand from this archive"), "{e}");
    }

    #[test]
    fn a_gtfs_zip_skips_oversized_tables_and_reports_dropped_over_limit() {
        let patch_sizes = |zip: &[u8], sizes: &[(&str, u32)]| {
            let mut out = zip.to_vec();
            let mut at = 0;
            while let Some(i) = out.get(at..).and_then(|z| z.windows(4).position(|w| w == b"PK\x01\x02")).map(|i| at + i) {
                let len = usize::from(u16::from_le_bytes([out[i + 28], out[i + 29]]));
                let name = String::from_utf8_lossy(&out[i + 46..i + 46 + len]).into_owned();
                if let Some((_, size)) = sizes.iter().find(|(n, _)| *n == name) {
                    out[i + 24..i + 28].copy_from_slice(&size.to_le_bytes());
                }
                at = i + 46;
            }
            out
        };

        let gtfs = vec![
            ("routes.txt".into(), b"route_id,route_short_name\nr1,Main\n".to_vec()),
            ("stop_times.txt".into(), b"trip_id,stop_id\nt1,s1\n".to_vec()),
            ("stops.txt".into(), b"stop_id,stop_name,stop_lat,stop_lon\ns1,Central,35.1,-89.9\n".to_vec()),
            ("trips.txt".into(), b"route_id,trip_id\nr1,t1\n".to_vec()),
        ];
        let clean = crate::zip::write(&gtfs).unwrap();
        let clean_layers = read_zip("transit.zip", &clean).unwrap();
        assert_eq!(clean_layers.len(), 4);
        assert!(clean_layers.iter().all(|(_, r)| r.messages.is_empty()));

        let over_entry = patch_sizes(&clean, &[("stop_times.txt", 1033u32 << 20)]);
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("transit.zip");
        std::fs::write(&zip_path, &over_entry).unwrap();
        let file = std::fs::File::open(&zip_path).unwrap();
        for read in [
            read_zip_layers("transit.zip", &over_entry, &CsvOptions::default()).unwrap(),
            read_zip_layers_file("transit.zip", &file, &CsvOptions::default(), None).unwrap(),
        ] {
            let names: Vec<&str> = read.iter().map(|l| l.dataset.name.as_str()).collect();
            assert_eq!(names, ["routes", "stops", "trips"]);
            let over_notes: Vec<_> =
                read[0].report.messages.iter().filter(|m| m.loss == Some(crate::loss::LossCode::DroppedOverLimit)).collect();
            assert_eq!(over_notes.len(), 1, "{:?}", read[0].report.messages);
            let text = &over_notes[0].text;
            assert!(text.contains("stop_times.txt") && text.contains("1033 MiB") && text.contains("1024 MiB"), "{text}");
        }

        // Archive-total limit: `b.txt` fits MAX_ENTRY but exceeds remaining MAX_TOTAL; `c.txt` still opens.
        let total_files =
            vec![("a.txt".into(), b"id\n1\n".to_vec()), ("b.txt".into(), b"id\n2\n".to_vec()), ("c.txt".into(), b"id\n3\n".to_vec())];
        let over_total = patch_sizes(&crate::zip::write(&total_files).unwrap(), &[("b.txt", crate::zip::MAX_TOTAL as u32)]);
        let read = read_zip_layers("total.zip", &over_total, &CsvOptions::default()).unwrap();
        assert_eq!(read.iter().map(|l| l.dataset.name.as_str()).collect::<Vec<_>>(), ["a", "c"]);
        let text = &read[0].report.messages.iter().find(|m| m.loss == Some(crate::loss::LossCode::DroppedOverLimit)).unwrap().text;
        assert!(text.contains("b.txt") && text.contains("left to expand from this archive"), "{text}");

        // Per-file `max_bytes()` limit skips oversized non-gzip delimited tables while opening smaller ones.
        let big_rows = format!("id,name\n{}", "1,abcdef\n".repeat(32));
        let limited_zip =
            crate::zip::write(&[("big.csv".into(), big_rows.into_bytes()), ("small.csv".into(), b"id\n1\n".to_vec())]).unwrap();
        let read = with_max_bytes(128, || {
            read_zip_source(
                "limited.zip",
                &limited_zip[..],
                &CsvOptions::default(),
                &mut csv_memory_budget(),
                None,
                &mut ZipRows::reserve(),
            )
        })
        .unwrap();
        assert_eq!(read.iter().map(|l| l.dataset.name.as_str()).collect::<Vec<_>>(), ["small"]);
        let text = &read[0].report.messages.iter().find(|m| m.loss == Some(crate::loss::LossCode::DroppedOverLimit)).unwrap().text;
        assert!(text.contains("big.csv") && text.contains("a file may expand to"), "{text}");

        // Corrupt small member alongside oversized member still fails the archive.
        let corrupt = patch_sizes(&wrong_crc(&gtfs, "stops.txt"), &[("stop_times.txt", 1033u32 << 20)]);
        let err = read_zip("transit.zip", &corrupt).unwrap_err().to_string();
        assert!(err.contains("stops.txt is damaged (checksum mismatch)"), "{err}");

        // Mixed Shapefile zip: `small` opens while oversized `big` is reported as DroppedOverLimit.
        let mut ds = Dataset::new("small", GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
        ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Int(1)]);
        let (small_parts, _) = shapefile_parts(&ds).unwrap();
        let mut mixed: Vec<(String, Vec<u8>)> = small_parts.iter().map(|(e, b)| (format!("small.{e}"), b.clone())).collect();
        mixed.extend(small_parts.iter().map(|(e, b)| (format!("big.{e}"), b.clone())));
        let mixed_zip = patch_sizes(&crate::zip::write(&mixed).unwrap(), &[("big.shp", 0x6000_0000)]);
        let read = read_zip_layers("mixed.zip", &mixed_zip, &CsvOptions::default()).unwrap();
        assert_eq!(read.iter().map(|l| l.dataset.name.as_str()).collect::<Vec<_>>(), ["small"]);
        let text = &read[0].report.messages.iter().find(|m| m.loss == Some(crate::loss::LossCode::DroppedOverLimit)).unwrap().text;
        assert!(text.contains("big.shp") && text.contains("1536 MiB"), "{text}");
    }

    #[test]
    fn zip_over_limit_groups_report_all_oversized_members_and_check_in_limit_sidecars() {
        let patch_sizes = |zip: &[u8], sizes: &[(&str, u32)]| {
            let mut out = zip.to_vec();
            let mut at = 0;
            while let Some(i) = out.get(at..).and_then(|z| z.windows(4).position(|w| w == b"PK\x01\x02")).map(|i| at + i) {
                let len = usize::from(u16::from_le_bytes([out[i + 28], out[i + 29]]));
                let name = String::from_utf8_lossy(&out[i + 46..i + 46 + len]).into_owned();
                if let Some((_, size)) = sizes.iter().find(|(n, _)| *n == name) {
                    out[i + 24..i + 28].copy_from_slice(&size.to_le_bytes());
                }
                at = i + 46;
            }
            out
        };
        let stops = ("stops.txt".to_string(), b"stop_id\ns1\n".to_vec());
        let mut ds = Dataset::new("big", GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
        ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Int(1)]);
        let (parts, _) = shapefile_parts(&ds).unwrap();
        let dbf_bytes = parts.iter().find(|(e, _)| *e == "dbf").unwrap().1.clone();

        // 1. Shapefile group with both big.shp and big.dbf oversized reports both members.
        let mut shp_files = vec![stops.clone()];
        shp_files.extend(parts.iter().map(|(e, b)| (format!("big.{e}"), b.clone())));
        if !shp_files.iter().any(|(n, _)| n == "big.prj") {
            shp_files.push(("big.prj".into(), b"GEOGCS[\"WGS 84\"]".to_vec()));
        }
        let dual_shp = patch_sizes(&crate::zip::write(&shp_files).unwrap(), &[("big.shp", 1033u32 << 20), ("big.dbf", 1033u32 << 20)]);
        let read = read_zip_layers("dual_shp.zip", &dual_shp, &CsvOptions::default()).unwrap();
        assert_eq!(read.iter().map(|l| l.dataset.name.as_str()).collect::<Vec<_>>(), ["stops"]);
        let text = &read[0].report.messages.iter().find(|m| m.loss == Some(crate::loss::LossCode::DroppedOverLimit)).unwrap().text;
        assert!(text.contains("big.shp") && text.contains("big.dbf"), "{text}");

        // 2. MapInfo pair with both big.mif and big.mid oversized reports both members.
        let mif_files = vec![stops.clone(), ("big.mif".into(), b"Version 300\n".to_vec()), ("big.mid".into(), b"1\n".to_vec())];
        let dual_mif = patch_sizes(&crate::zip::write(&mif_files).unwrap(), &[("big.mif", 1033u32 << 20), ("big.mid", 1033u32 << 20)]);
        let read = read_zip_layers("dual_mif.zip", &dual_mif, &CsvOptions::default()).unwrap();
        assert_eq!(read.iter().map(|l| l.dataset.name.as_str()).collect::<Vec<_>>(), ["stops"]);
        let text = &read[0].report.messages.iter().find(|m| m.loss == Some(crate::loss::LossCode::DroppedOverLimit)).unwrap().text;
        assert!(text.contains("big.mif") && text.contains("big.mid"), "{text}");

        // 3. Corrupt in-limit .prj beside oversized .shp still refuses the archive.
        let bad_prj = patch_sizes(&wrong_crc(&shp_files, "big.prj"), &[("big.shp", 1033u32 << 20)]);
        let err = read_zip_layers("bad_prj.zip", &bad_prj, &CsvOptions::default()).err().unwrap().to_string();
        assert!(err.contains("big.prj is damaged (checksum mismatch)"), "{err}");

        // 4. Corrupt in-limit .mif beside oversized .mid still refuses the archive.
        let bad_mif = patch_sizes(&wrong_crc(&mif_files, "big.mif"), &[("big.mid", 1033u32 << 20)]);
        let err = read_zip_layers("bad_mif.zip", &bad_mif, &CsvOptions::default()).err().unwrap().to_string();
        assert!(err.contains("big.mif is damaged (checksum mismatch)"), "{err}");

        // 5. Standalone .dbf + oversized .cpg skips notes.dbf without aborting the archive.
        let dbf_files = vec![stops.clone(), ("notes.dbf".into(), dbf_bytes), ("notes.cpg".into(), b"UTF-8".to_vec())];
        let over_cpg = patch_sizes(&crate::zip::write(&dbf_files).unwrap(), &[("notes.cpg", 1033u32 << 20)]);
        let read = read_zip_layers("over_cpg.zip", &over_cpg, &CsvOptions::default()).unwrap();
        assert_eq!(read.iter().map(|l| l.dataset.name.as_str()).collect::<Vec<_>>(), ["stops"]);
        let text = &read[0].report.messages.iter().find(|m| m.loss == Some(crate::loss::LossCode::DroppedOverLimit)).unwrap().text;
        assert!(text.contains("notes.dbf") && text.contains("notes.cpg") && text.contains("1033 MiB"), "{text}");

        // 6. Corrupt in-limit .dbf beside oversized .cpg still refuses the archive.
        let bad_dbf = patch_sizes(&wrong_crc(&dbf_files, "notes.dbf"), &[("notes.cpg", 1033u32 << 20)]);
        let err = read_zip_layers("bad_dbf.zip", &bad_dbf, &CsvOptions::default()).err().unwrap().to_string();
        assert!(err.contains("notes.dbf is damaged (checksum mismatch)"), "{err}");

        // 7. Corrupt in-limit .cpg beside valid .dbf still refuses the archive.
        let bad_cpg = wrong_crc(&dbf_files, "notes.cpg");
        let err = read_zip_layers("bad_cpg.zip", &bad_cpg, &CsvOptions::default()).err().unwrap().to_string();
        assert!(err.contains("notes.cpg is damaged (checksum mismatch)"), "{err}");

        // 8. Corrupt in-limit .dbf beside oversized .shp still refuses the archive.
        let bad_shp_dbf = patch_sizes(&wrong_crc(&shp_files, "big.dbf"), &[("big.shp", 1033u32 << 20)]);
        let err = read_zip_layers("bad_shp_dbf.zip", &bad_shp_dbf, &CsvOptions::default()).err().unwrap().to_string();
        assert!(err.contains("big.dbf is damaged (checksum mismatch)"), "{err}");

        // 9. Corrupt in-limit .shp beside oversized .dbf still refuses the archive.
        let bad_shp = patch_sizes(&wrong_crc(&shp_files, "big.shp"), &[("big.dbf", 1033u32 << 20)]);
        let err = read_zip_layers("bad_shp.zip", &bad_shp, &CsvOptions::default()).err().unwrap().to_string();
        assert!(err.contains("big.shp is damaged (checksum mismatch)"), "{err}");

        // 10. Corrupt in-limit .mid beside oversized .mif still refuses the archive.
        let bad_mid = patch_sizes(&wrong_crc(&mif_files, "big.mid"), &[("big.mif", 1033u32 << 20)]);
        let err = read_zip_layers("bad_mid.zip", &bad_mid, &CsvOptions::default()).err().unwrap().to_string();
        assert!(err.contains("big.mid is damaged (checksum mismatch)"), "{err}");

        // 11. Aggregate-overflow Shapefile group with corrupt in-limit .shp still refuses the archive.
        let agg_bad_shp = patch_sizes(&wrong_crc(&shp_files, "big.shp"), &[("big.dbf", crate::zip::MAX_TOTAL as u32)]);
        let err = read_zip_layers("agg_bad_shp.zip", &agg_bad_shp, &CsvOptions::default()).err().unwrap().to_string();
        assert!(err.contains("big.shp is damaged (checksum mismatch)"), "{err}");

        // 12. Aggregate-overflow MapInfo group with corrupt in-limit .mif still refuses the archive.
        let agg_bad_mif = patch_sizes(&wrong_crc(&mif_files, "big.mif"), &[("big.mid", crate::zip::MAX_TOTAL as u32)]);
        let err = read_zip_layers("agg_bad_mif.zip", &agg_bad_mif, &CsvOptions::default()).err().unwrap().to_string();
        assert!(err.contains("big.mif is damaged (checksum mismatch)"), "{err}");
    }

    /// A zipped Shapefile's rows are held to the whole-read budget at what its layer keeps: a wide
    /// table that the count of 24 bytes a cell refused is read, and one past the budget is refused as
    /// a whole read is. The sizes the central directory claims aren't trusted: a `.shp` that inflates
    /// to another size is refused, and one read out of order is counted at the size it claims.
    #[test]
    fn a_zipped_shapefile_is_held_to_the_whole_read_budget() {
        let width = 24;
        let fields =
            (0..width).map(|c| Field::new(format!("f{c}"), if c % 2 == 0 { FieldType::Integer } else { FieldType::Text })).collect();
        let mut ds = Dataset::new("p", GeometryType::Point, fields);
        let rows = 6 * crate::columns::PART;
        for r in 0..rows {
            let values = (0..width).map(|c| if c % 2 == 0 { Value::Int((r % 7) as i64) } else { Value::Text(format!("kind {}", r % 5)) });
            ds.push(Some(Geometry::Point(Coord::new(r as f64, 1.0))), values.collect());
        }
        let (zip, _) = write_bytes(&ds, "zip").unwrap();
        let read = |zip: &[u8], budget: u64| {
            read_zip_source("p.zip", zip, &CsvOptions::default(), &mut csv_memory_budget(), None, &mut ZipRows::within(budget))
                .map(|layers| layers.into_iter().map(|l| l.dataset).collect::<Vec<_>>())
                .map_err(|e| e.to_string())
        };
        let old_count = (rows * width * size_of::<Value>()) as u64;
        let layers = read(&zip, old_count / 2).unwrap();
        let kept = layers[0].features.held_bytes() as u64;
        assert!(kept < old_count / 4, "the layer keeps {kept} bytes");
        assert_eq!(layers[0].features.len(), rows);
        assert_eq!(layers[0].features.value(rows - 1, 1).to_value(), Value::Text(format!("kind {}", (rows - 1) % 5)));
        let e = read(&zip, kept - 1).unwrap_err();
        assert!(e.contains("p: the whole-read budget is"), "{e}");
        // The zip with the `.shx` giving the shapes backwards, and the central directory saying
        // `member` expands to `size`.
        let edited = |backwards: bool, sizes: &[(&str, u32)]| {
            let mut members = crate::zip::read(&zip).unwrap();
            if backwards {
                let shx = &mut members.iter_mut().find(|(n, _)| n.ends_with(".shx")).unwrap().1;
                let reversed: Vec<u8> = shx[100..].as_chunks::<8>().0.iter().rev().flatten().copied().collect();
                shx.truncate(100);
                shx.extend(reversed);
            }
            let mut zip = crate::zip::write(&members).unwrap();
            let mut at = 0;
            while let Some(i) = zip.get(at..).and_then(|z| z.windows(4).position(|w| w == b"PK\x01\x02")).map(|i| at + i) {
                let len = usize::from(u16::from_le_bytes([zip[i + 28], zip[i + 29]]));
                let name = String::from_utf8_lossy(&zip[i + 46..i + 46 + len]).into_owned();
                if let Some((_, size)) = sizes.iter().find(|(n, _)| *n == name) {
                    zip[i + 24..i + 28].copy_from_slice(&size.to_le_bytes());
                }
                at = i + 46;
            }
            zip
        };
        // Read out of order, the `.shp` is held whole, and counted.
        let shp_size = crate::zip::entries(&mut std::io::Cursor::new(&zip), |n| n == "p.shp").unwrap()[0].size;
        let backwards = read(&edited(true, &[]), old_count / 2).unwrap();
        assert_eq!(backwards[0].features.geometry(0), Some(&Geometry::Point(Coord::new((rows - 1) as f64, 1.0))));
        assert!(read(&edited(true, &[]), kept + shp_size).is_err());
        // A `.shp` claiming 768 MiB, within what the archive may expand to: refused for the budget
        // when it would be held whole, and as damaged when read in order.
        let e = read(&edited(true, &[("p.shp", 0x3000_0000)]), old_count / 2).unwrap_err();
        assert!(e.contains("p: the whole-read budget is"), "{e}");
        let e = read(&edited(false, &[("p.shp", 0x3000_0000)]), old_count / 2).unwrap_err();
        assert!(e.contains("p.shp is damaged"), "{e}");
    }

    /// A zipped Shapefile read as its members inflate is checked and bounded as when they were held
    /// whole: a `.shx` whose offsets run backwards reads as its files do (the `.shp` held whole once,
    /// not inflated again for each shape), the records marked deleted are held within what a file
    /// read whole may take, and a member is checked whole whatever the read makes of it: a `.shp`
    /// whose `.dbf` can't be read, and members no layer uses.
    #[test]
    fn a_zipped_shapefile_is_checked_and_bounded_as_when_held_whole() {
        let mut ds = Dataset::new("p", GeometryType::Point, vec![Field::new("owner", FieldType::Text)]);
        for i in 0..5000 {
            ds.push(Some(Geometry::Point(Coord::new(f64::from(i), 1.0))), vec![Value::Text(format!("owner {i}"))]);
        }
        let dir = tempfile::tempdir().unwrap();
        let shp = dir.path().join("p.shp");
        write_path(&ds, &shp).unwrap();
        // The files beside the Shapefile, some replaced, and others added.
        let members = |with: &[(&str, Vec<u8>)]| -> Vec<(String, Vec<u8>)> {
            let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir.path())
                .unwrap()
                .map(|e| e.unwrap().path())
                .map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read(p).unwrap()))
                .filter(|(n, _)| !with.iter().any(|(w, _)| w == n))
                .collect();
            files.extend(with.iter().map(|(n, b)| (n.to_string(), b.clone())));
            files.sort();
            files
        };
        let from_file = |zip: &[u8]| {
            let archive = dir.path().join("p.zip.part");
            std::fs::write(&archive, zip).unwrap();
            let file = std::fs::File::open(&archive).unwrap();
            let read = read_zip_layers_file("p.zip", &file, &CsvOptions::default(), None);
            std::fs::remove_file(&archive).unwrap();
            read
        };
        // A `.shx` whose offsets run backwards: the shapes in its order, each with its record.
        let shx = std::fs::read(shp.with_extension("shx")).unwrap();
        let mut backwards = shx[..100].to_vec();
        backwards.extend(shx[100..].as_chunks::<8>().0.iter().rev().flatten());
        std::fs::write(shp.with_extension("shx"), &backwards).unwrap();
        let (plain, _) = read_shapefile_in(&shp, "p", None).unwrap();
        assert_eq!(plain.features.geometry(0), Some(&Geometry::Point(Coord::new(4999.0, 1.0))));
        let zip = crate::zip::write(&members(&[])).unwrap();
        for read in [from_file(&zip).unwrap(), read_zip_layers("p.zip", &zip, &CsvOptions::default()).unwrap()] {
            let [LayerRead { mut dataset, .. }] = <[LayerRead; 1]>::try_from(read).ok().unwrap();
            dataset.source.clone_from(&plain.source);
            assert_eq!(dataset, plain);
        }
        std::fs::write(shp.with_extension("shx"), &shx).unwrap();
        // 600 records marked deleted: their positions take 4800 bytes.
        let mut dbf = std::fs::read(shp.with_extension("dbf")).unwrap();
        let (header, record) = (usize::from(u16::from_le_bytes([dbf[8], dbf[9]])), usize::from(u16::from_le_bytes([dbf[10], dbf[11]])));
        for k in 0..600 {
            dbf[header + k * record] = b'*';
        }
        let zip = crate::zip::write(&members(&[("p.dbf", dbf.clone())])).unwrap();
        // (Read past the archive's own admission, which a 4 KiB limit would refuse first.)
        let read = || read_zip_source("p.zip", &zip[..], &CsvOptions::default(), &mut csv_memory_budget(), None, &mut ZipRows::reserve());
        let e = with_max_bytes(4096, read).err().unwrap().to_string();
        assert!(e.contains("p: the Shapefile's deleted records are too large"), "{e}");
        // The archive is admitted by the size it has when its reading starts.
        let under = zip.len() as u64 - 1;
        assert_eq!(with_max_bytes(under, || from_file(&zip)).err().unwrap().to_string(), file_too_large("p.zip", zip.len() as u64, under));
        assert_eq!(from_file(&zip).unwrap()[0].dataset.features.len(), 4400);
        // A `.shp` whose `.dbf` can't be read is still checked.
        let files = members(&[("p.dbf", Vec::new())]);
        let skipped = from_file(&crate::zip::write(&files).unwrap()).err().unwrap().to_string();
        assert!(skipped.contains("p.shp") && !skipped.contains("checksum"), "{skipped}");
        let damaged = from_file(&wrong_crc(&files, "p.shp")).err().unwrap().to_string();
        assert!(damaged.contains("p.shp is damaged (checksum mismatch)"), "{damaged}");
        // Members no layer uses: a `.mid` without its `.mif`, a `.shx` without its `.shp`.
        let files = members(&[("lone.mid", b"1,2\n".to_vec()), ("lone.shx", shx[..100].to_vec())]);
        assert_eq!(from_file(&crate::zip::write(&files).unwrap()).unwrap().len(), 1);
        for name in ["lone.mid", "lone.shx"] {
            let zip = wrong_crc(&files, name);
            for e in [from_file(&zip).err().unwrap(), read_zip_layers("p.zip", &zip, &CsvOptions::default()).err().unwrap()] {
                assert!(e.to_string().contains(&format!("{name} is damaged (checksum mismatch)")), "{e}");
            }
        }
    }

    /// A Shapefile reads the same from a zip, its members read as they inflate, as from its files:
    /// features, notices and loss codes, with a record marked deleted, text that isn't valid UTF-8 and
    /// a stale `.shp` header, and members larger than what the stream holds at once.
    #[test]
    fn a_zipped_shapefile_reads_as_its_files_do() {
        let mut ds = Dataset::new(
            "parcels",
            GeometryType::Point,
            vec![Field::new("owner", FieldType::Text), Field::new("acres", FieldType::Double)],
        );
        for i in 0..3000 {
            let at = Coord::new(451_000.0 + f64::from(i), 5_411_000.0);
            ds.push(
                Some(Geometry::Point(at)),
                vec![Value::Text(format!("owner {i:05} of a long parcel")), Value::Float(f64::from(i) / 4.0)],
            );
        }
        let dir = tempfile::tempdir().unwrap();
        let shp = dir.path().join("parcels.shp");
        write_path(&ds, &shp).unwrap();
        let files = |dir: &Path| -> Vec<(String, Vec<u8>)> {
            let mut files: Vec<_> = std::fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().path())
                .map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read(p).unwrap()))
                .collect();
            files.sort();
            files
        };
        let clean = files(dir.path());
        for lossy in [false, true] {
            if lossy {
                let dbf = shp.with_extension("dbf");
                let mut table = std::fs::read(&dbf).unwrap();
                let (header, record) =
                    (u16::from_le_bytes([table[8], table[9]]) as usize, u16::from_le_bytes([table[10], table[11]]) as usize);
                table[header + 1500 * record] = b'*';
                table[header + 2000 * record + 1] = 0xFF;
                std::fs::write(&dbf, table).unwrap();
                let mut shapes = std::fs::read(&shp).unwrap();
                shapes[24..28].copy_from_slice(&1000i32.to_be_bytes());
                std::fs::write(&shp, shapes).unwrap();
            }
            let parts = files(dir.path());
            assert_eq!(lossy, parts != clean);
            let zip = crate::zip::write(&parts).unwrap();
            let (plain, plain_report) = read_shapefile_in(&shp, "parcels", None).unwrap();
            let archive = dir.path().join("parcels.zip");
            std::fs::write(&archive, &zip).unwrap();
            let file = std::fs::File::open(&archive).unwrap();
            let from_file = read_zip_layers_file("parcels.zip", &file, &CsvOptions::default(), None).unwrap();
            std::fs::remove_file(&archive).unwrap();
            let from_bytes = read_zip_layers("parcels.zip", &zip, &CsvOptions::default()).unwrap();
            for read in [from_file, from_bytes] {
                let [LayerRead { mut dataset, report, .. }] = <[LayerRead; 1]>::try_from(read).ok().unwrap();
                dataset.source.clone_from(&plain.source);
                assert_eq!(dataset, plain, "lossy: {lossy}");
                assert_eq!(report.messages, plain_report.messages, "lossy: {lossy}");
            }
            let codes: Vec<_> = plain_report.messages.iter().filter_map(|m| m.loss).collect();
            assert_eq!(codes.contains(&crate::loss::LossCode::ChangedEncoding), lossy, "{:?}", plain_report.messages);
            assert_eq!(plain.features.len(), if lossy { 2999 } else { 3000 });
        }
    }

    /// Files unrelated to a gathered Shapefile retain their payload, regardless of extension.
    #[test]
    fn gathering_keeps_unmatched_cst_payload() {
        let files = vec![("model.cst".to_string(), b"map.zoomFull".to_vec())];
        let (gathered, notes) = gather_shapefiles(files.clone());
        assert_eq!(gathered, files);
        assert!(notes.is_empty());
    }

    /// A Shapefile's loose files picked or dropped together are zipped into one, which reads as a
    /// layer; parts of different Shapefiles stay apart, and other files pass through.
    #[test]
    fn loose_shapefiles_gather_into_zips() {
        let (ds, _) = read_geojson(
            r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"n":"a"},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#,
            "rivers",
        )
        .unwrap();
        let loose = |stem: &str, upper: bool| -> Vec<(String, Vec<u8>)> {
            let zip = write_bytes(&ds, "zip").unwrap().0;
            crate::zip::read(&zip)
                .unwrap()
                .into_iter()
                .map(|(n, b)| {
                    let ext = Path::new(&n).extension().and_then(|e| e.to_str()).unwrap_or("").to_string();
                    (if upper && ext == "shp" { format!("{}.SHP", stem.to_uppercase()) } else { format!("{stem}.{ext}") }, b)
                })
                .collect()
        };
        let names = |files: &[(String, Vec<u8>)]| files.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>();
        let rivers = loose("rivers", false);
        assert!(rivers.len() >= 4, "{:?}", names(&rivers));
        // One Shapefile becomes one zip, which reads.
        let out = gather_shapefiles(rivers.clone()).0;
        assert_eq!(names(&out), ["rivers.zip"]);
        let (read, _) = read_bytes(&out[0].0, &out[0].1).unwrap();
        assert_eq!((read.name.as_str(), read.features.len()), ("rivers", 1));
        // Two in one pick, in any order, with other files passed through in place.
        let mut two = vec![("cities.geojson".to_string(), b"{}".to_vec())];
        two.extend(loose("roads", false).into_iter().rev());
        two.extend(rivers.clone());
        let out = gather_shapefiles(two).0;
        assert_eq!(names(&out), ["cities.geojson", "roads.zip", "rivers.zip"]);
        for (n, b) in &out[1..] {
            let layers = read_zip(n, b).unwrap();
            assert_eq!(layers.len(), 1, "{n}");
        }
        // The base names match without regard to case.
        let out = gather_shapefiles(loose("rivers", true)).0;
        assert_eq!(names(&out), ["RIVERS.zip"]);
        assert_eq!(read_bytes(&out[0].0, &out[0].1).unwrap().0.features.len(), 1);
        // A .shp without its .dbf is left as it is, and explained when read.
        let no_dbf: Vec<_> = rivers.iter().filter(|(n, _)| !n.ends_with(".dbf")).cloned().collect();
        let out = gather_shapefiles(no_dbf.clone()).0;
        assert_eq!(names(&out), names(&no_dbf));
        let shp = out.iter().find(|(n, _)| n.ends_with(".shp")).unwrap();
        assert!(read_bytes(&shp.0, &shp.1).unwrap_err().to_string().contains("together with its .dbf"));
        assert!(read_bytes("rivers.prj", b"").unwrap_err().to_string().contains("together with its .shp"));
        // Parts of another Shapefile aren't taken in.
        let mut mixed = rivers.clone();
        mixed.push(("lakes.prj".to_string(), b"x".to_vec()));
        assert_eq!(names(&gather_shapefiles(mixed).0), ["rivers.zip", "lakes.prj"]);
        assert!(gather_shapefiles(Vec::new()).0.is_empty());
        // One too large to read together is left out and said why; the others still come.
        let mut big = rivers.clone();
        big.push(("huge.shp".to_string(), vec![0; 1 << 20]));
        big.push(("huge.dbf".to_string(), vec![0; BYTES_FLOOR as usize]));
        big.push(("huge.DBF".to_string(), vec![1]));
        let (out, problems) = with_max_bytes(BYTES_FLOOR, || gather_shapefiles(big));
        assert_eq!(names(&out), ["rivers.zip"]);
        assert_eq!(problems.len(), 1);
        // Its size and the limit it passed, the size read into memory.
        assert!(problems[0].starts_with("huge.shp: its data files together: file is too large (257 MiB;"), "{problems:?}");
        assert!(problems[0].contains("huge.DBF"), "{problems:?}");
        assert!(problems[0].contains("the most read into memory is 256 MiB"), "{problems:?}");
    }

    /// A Shapefile's parts by the address of its `.shp` (#1238): beside it, in its case, the query
    /// kept; fetched, they zip into one that reads, and without the `.dbf` they don't.
    #[test]
    fn shapefile_parts_by_address() {
        let urls = |u: &str| shapefile_part_urls(u).map(|v| v.into_iter().map(|(_, u)| u).collect::<Vec<_>>());
        assert_eq!(
            urls("https://geo.example.org/PI/TERESINA/HIDROGRAFIA/PI_2211001_RIOS_SIMPLES.shp").unwrap(),
            ["dbf", "shx", "prj", "cpg"].map(|e| format!("https://geo.example.org/PI/TERESINA/HIDROGRAFIA/PI_2211001_RIOS_SIMPLES.{e}"))
        );
        assert_eq!(urls("https://x.org/a/RIOS.SHP?token=1#f").unwrap()[0], "https://x.org/a/RIOS.DBF?token=1#f");
        assert_eq!(urls("s3://bucket/rios.shp").unwrap()[2], "s3://bucket/rios.prj");
        let wrapped = "rustgis-s3:0123456789abcdef:18:https://minio.test:s3://bucket/rios.shp";
        assert_eq!(urls(wrapped).unwrap()[0], "rustgis-s3:0123456789abcdef:18:https://minio.test:s3://bucket/rios.dbf");
        for not_shp in [
            "https://x.org/a.zip",
            "https://x.org/a.shp.zip",
            "https://x.org/.shp",
            "https://x.org/a?f=x.shp",
            "https://x.org.shp",
            "s3://bucket.shp",
            "rustgis-s3:0123456789abcdef:18:https://minio.test:s3://bucket.shp",
            "rios.shp",
            "",
        ] {
            assert!(urls(not_shp).is_none(), "{not_shp}");
        }
        let (ds, _) = read_geojson(
            r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"n":"a"},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#,
            "rios",
        )
        .unwrap();
        let (parts, _) = shapefile_parts(&ds).unwrap();
        let shp = parts.iter().find(|(e, _)| *e == "shp").unwrap().1.clone();
        let others: Vec<(&str, Vec<u8>)> = parts.iter().filter(|(e, _)| *e != "shp").map(|(e, b)| (*e, b.clone())).collect();
        let zip = zip_shapefile_parts("RIOS_SIMPLES.shp", shp.clone(), others.clone()).unwrap();
        let (read, _) = read_bytes("RIOS_SIMPLES.zip", &zip).unwrap();
        assert_eq!((read.name.as_str(), read.features.len()), ("RIOS_SIMPLES", 1));
        assert!(shapefile_zip_lacks(&zip).is_empty());
        let no_prj: Vec<_> = others.iter().filter(|(e, _)| !matches!(*e, "prj" | "cpg")).cloned().collect();
        let lacks = |z: &[u8]| shapefile_zip_lacks(z).into_iter().map(|(n, e)| format!("{n}: {}", e.join(" "))).collect::<Vec<_>>();
        assert_eq!(lacks(&zip_shapefile_parts("RIOS_SIMPLES.shp", shp.clone(), no_prj).unwrap()), ["RIOS_SIMPLES.shp: prj cpg"]);
        assert!(shapefile_zip_lacks(&shp).is_empty(), "not a zip");
        // Another file's .prj isn't this one's.
        let mixed: Vec<(String, Vec<u8>)> =
            [("roads.shp", &shp), ("roads.dbf", &shp), ("roads.shx", &shp), ("roads.cpg", &shp), ("other.prj", &shp)]
                .map(|(n, b)| (n.to_string(), b.clone()))
                .into();
        assert_eq!(lacks(&crate::zip::write(&mixed).unwrap()), ["roads.shp: prj"]);
        // A stray .shp without its .dbf, and a macOS resource fork, aren't read, so they lack nothing.
        let mut whole: Vec<(String, Vec<u8>)> =
            ["roads.shp", "roads.dbf", "roads.shx", "roads.prj", "roads.cpg", "stray.shp", "__MACOSX/._roads.shp"]
                .map(|n| (n.to_string(), shp.clone()))
                .into();
        assert!(shapefile_zip_lacks(&crate::zip::write(&whole).unwrap()).is_empty());
        whole.retain(|(n, _)| n != "roads.prj");
        assert_eq!(lacks(&crate::zip::write(&whole).unwrap()), ["roads.shp: prj"]);
        // Each Shapefile for itself: one with its .prj, one without.
        let two: Vec<(String, Vec<u8>)> =
            ["a.shp", "a.dbf", "a.shx", "a.prj", "a.cpg", "b.shp", "b.dbf", "b.shx", "b.cpg"].map(|n| (n.to_string(), shp.clone())).into();
        assert_eq!(lacks(&crate::zip::write(&two).unwrap()), ["b.shp: prj"]);
        // As many as the reader reads: of 40 without a .prj, the first 32 by name.
        let many: Vec<(String, Vec<u8>)> =
            (0..40).flat_map(|i| ["shp", "dbf", "shx", "cpg"].map(|e| (format!("s{i:02}.{e}"), shp.clone()))).collect();
        let said = shapefile_zip_lacks(&crate::zip::write(&many).unwrap());
        assert_eq!((said.len(), said[0].0.as_str(), said[31].0.as_str()), (MAX_ZIP_LAYERS, "s00.shp", "s31.shp"));
        let no_dbf: Vec<_> = others.into_iter().filter(|(e, _)| *e != "dbf").collect();
        assert!(zip_shapefile_parts("RIOS_SIMPLES.shp", shp, no_dbf).unwrap_err().contains(".dbf"));
    }

    /// A large value in an omitted row must not force zero decimal places for a retained Double.
    #[test]
    fn an_unplaced_feature_cannot_change_the_dbf_precision() {
        use crate::loss::LossCode::DroppedGeometry;
        for (held_in, point, omitted, value, losses) in [
            (Crs::LonLat, Coord::new(1.0, 2.0), None, 0.0, vec![]),
            (
                Crs::Epsg(32631),
                Coord::new(451_000.0, 5_411_000.0),
                Some(Geometry::Point(Coord::new(1e9, 5_411_500.0))),
                0.125,
                vec![Some(DroppedGeometry)],
            ),
        ] {
            let mut ds = Dataset::new("cells", GeometryType::Point, vec![Field::new("value", FieldType::Double)]);
            ds.held_in = held_in;
            ds.push(Some(Geometry::Point(point)), vec![Value::Float(value)]);
            ds.push(omitted, vec![Value::Float(1e300)]);
            let (bytes, left_out, notes, _) = write_bytes_noted(&ds, "zip", Crs::LonLat, "cells.zip").unwrap();
            assert_eq!(left_out, 1);
            let (back, _) = read_bytes("cells.zip", &bytes).unwrap();
            assert_eq!(back.fields[0].ty, FieldType::Double);
            assert_eq!(back.value(0, 0), &Value::Float(value));
            assert_eq!(notes.iter().map(|note| note.loss).collect::<Vec<_>>(), losses);
        }
    }

    /// Typed datasets can retain incompatible cells or fractional values from dynamic sources.
    #[test]
    fn shapefile_notes_cover_incompatible_and_rounded_cells() {
        let cases = [
            ("integer text", FieldType::Integer, Value::Text("n/a".into()), false),
            ("double NaN", FieldType::Double, Value::Float(f64::NAN), false),
            ("double infinity", FieldType::Double, Value::Float(f64::INFINITY), false),
            ("boolean text", FieldType::Boolean, Value::Text("abc".into()), false),
            ("integer rounding", FieldType::Integer, Value::Float(2.5), true),
            ("double rounding", FieldType::Double, Value::Float(2.55), true),
            ("positive half", FieldType::Double, Value::Float(0.5), true),
            ("negative half", FieldType::Double, Value::Float(-0.5), true),
        ];
        let mut missing = Vec::new();
        for (name, ty, value, rounded) in cases {
            let mut ds = Dataset::new("cells", GeometryType::Point, vec![Field::new("value", ty)]);
            ds.push(Some(Geometry::Point(Coord::new(1., 2.))), vec![value.clone()]);
            if name == "double rounding" {
                // The largest whole part leaves one decimal place in this column.
                ds.push(Some(Geometry::Point(Coord::new(3., 4.))), vec![Value::Float(1e20)]);
            }
            if name.ends_with("half") {
                // A 22-digit whole part forces zero decimal places; ties round to even.
                ds.push(Some(Geometry::Point(Coord::new(3., 4.))), vec![Value::Float(1e21)]);
            }
            let (bytes, _) = write_bytes(&ds, "zip").unwrap();
            let (back, _) = read_bytes("cells.zip", &bytes).unwrap();
            if rounded {
                assert_ne!(back.features[0].attrs[0].as_f64(), value.as_f64(), "{name}");
            } else {
                assert_eq!(back.features[0].attrs[0], Value::Null, "{name}");
            }
            let notes = shapefile_values_notes(&ds, "cells.zip");
            let kind = if rounded { "rounded" } else { "left empty" };
            if !notes.iter().any(|n| n.contains(kind) && n.contains("1 ") && n.contains("value")) {
                missing.push(name);
            }
            ds.features.edit_rows(|rows| {
                rows[0].attrs = vec![Value::Null];
            });
            assert!(shapefile_values_notes(&ds, "cells.zip").is_empty(), "null: {name}");
            ds.features.edit_rows(|rows| {
                rows[0].attrs = vec![if ty == FieldType::Boolean { Value::Bool(false) } else { Value::Int(0) }];
            });
            assert!(shapefile_values_notes(&ds, "cells.zip").is_empty(), "clean: {name}");
        }
        assert!(missing.is_empty(), "losses without notices: {missing:?}");
    }

    #[test]
    fn dates_written_as_text_are_said() {
        let fields = [Field::new("id", FieldType::Integer), Field::new("issued", FieldType::Date), Field::new("ts", FieldType::DateTime)];
        // A Shapefile writes dates as dates, and only its date-times as text.
        for target in ["a.shp", "a.zip"] {
            assert_eq!(
                dates_as_text_note(&fields, target).as_deref(),
                Some(format!("{target}: 1 date-time field was written as text (ISO 8601), not as dates: 'ts'").as_str())
            );
        }
        // Formats without date columns, GeoPackage with them, and layers without dates say nothing.
        for target in ["a.geojson", "a.csv", "a.kml", "a.gpkg", "a.parquet", "a.geoparquet", "a.fgb"] {
            assert_eq!(dates_as_text_note(&fields, target), None, "{target}");
        }
        assert_eq!(dates_as_text_note(&fields[..2], "a.shp"), None);
        // Text held in a date-time field is cut to a Shapefile's 254 bytes like any text, and said;
        // text in a date field that isn't a date is left empty, and said.
        let fields = vec![Field::new("ts", FieldType::DateTime), Field::new("issued", FieldType::Date)];
        let mut ds = Dataset::new("d", GeometryType::Point, fields);
        ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text("x".repeat(300)), Value::Text("soon".into())]);
        assert_eq!(
            shapefile_values_notes(&ds, "a.shp").iter().map(crate::loss::Note::as_str).collect::<Vec<_>>(),
            [
                "a.shp: 1 text value was cut to at most 254 bytes, in 'ts'",
                "a.shp: 1 value couldn't be written to its dBase field and was left empty, in 'issued'"
            ]
        );
        use crate::loss::LossCode::{ChangedCut, DroppedValue};
        assert_eq!(shapefile_values_notes(&ds, "a.shp").iter().map(|n| n.loss).collect::<Vec<_>>(), [Some(ChangedCut), Some(DroppedValue)]);
    }

    #[test]
    fn zipped_shapefile_write_bytes_noted_reports_dbase_value_losses() {
        use crate::loss::LossCode::{ChangedCut, DroppedValue};
        let fields = vec![Field::new("note", FieldType::Text), Field::new("issued", FieldType::Date)];
        let mut lossy = Dataset::new("d", GeometryType::Point, fields.clone());
        lossy.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Text("x".repeat(300)), Value::Text("soon".into())]);
        let (_, left_out, notes, _) = write_bytes_noted(&lossy, "zip", Crs::LonLat, "a.zip").unwrap();
        assert_eq!(left_out, 0);
        let codes: Vec<_> = notes.iter().filter_map(|n| n.loss).collect();
        assert!(codes.contains(&ChangedCut), "expected ChangedCut in {notes:?}");
        assert!(codes.contains(&DroppedValue), "expected DroppedValue in {notes:?}");

        let mut clean = Dataset::new("d", GeometryType::Point, fields);
        clean
            .push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Text("ok".into()), Value::parse("2026-03-05", FieldType::Date)]);
        let (_, left_out, notes, _) = write_bytes_noted(&clean, "zip", Crs::LonLat, "a.zip").unwrap();
        assert_eq!(left_out, 0);
        assert!(notes.is_empty(), "expected no notes for clean input: {notes:?}");

        // Also cover the file-path route (`write_path_to` -> `write_path_as` -> `projected_bytes_within`).
        let dir = std::env::temp_dir().join(format!("rustgis-zip-notes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (path_left_out, _, path_notes) = write_path_to(&lossy, &dir.join("lossy.zip"), Crs::LonLat, &GpkgTable::default()).unwrap();
        assert_eq!(path_left_out, 0);
        let path_codes: Vec<_> = path_notes.iter().filter_map(|n| n.loss).collect();
        assert!(path_codes.contains(&ChangedCut), "expected ChangedCut on path route in {path_notes:?}");
        assert!(path_codes.contains(&DroppedValue), "expected DroppedValue on path route in {path_notes:?}");
        let (path_left_out, _, path_clean_notes) =
            write_path_to(&clean, &dir.join("clean.zip"), Crs::LonLat, &GpkgTable::default()).unwrap();
        assert_eq!(path_left_out, 0);
        assert!(path_clean_notes.is_empty(), "expected no notes for clean zip path: {path_clean_notes:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A Shapefile's date fields are written as `.dbf` dates and read back as dates, whole and
    /// streamed; its date-times as text. A date that isn't one (`20260230`) is null and said, and
    /// its shape is kept; a blank or zero date is just null; a year padded with spaces is read.
    #[test]
    fn shapefile_dates_are_written_and_read_as_dates() {
        let fields = vec![Field::new("issued", FieldType::Date), Field::new("ts", FieldType::DateTime)];
        let mut ds = Dataset::new("permits", GeometryType::Point, fields);
        // A midnight without a zone held as text in a date field is written as its day.
        let mut midnight = Dataset::new("m", GeometryType::Point, ds.fields.clone());
        midnight.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text("2026-01-01T00:00:00".into()), Value::Null]);
        let (bytes, _) = write_bytes(&midnight, "zip").unwrap();
        assert_eq!(read_bytes("m.zip", &bytes).unwrap().0.features[0].attrs[0], Value::parse("2026-01-01", FieldType::Date));
        assert!(shapefile_values_notes(&midnight, "m.shp").is_empty());
        for (i, day) in ["2026-03-05", "1999-12-31", "2000-01-01", "0001-01-01", ""].into_iter().enumerate() {
            let at = Value::parse("2026-03-05T14:30:00+02:00", FieldType::DateTime);
            ds.push(Some(Geometry::Point(Coord::new(i as f64, 1.0))), vec![Value::parse(day, FieldType::Date), at]);
        }
        let (bytes, _) = write_bytes(&ds, "zip").unwrap();
        let (back, report) = read_bytes("permits.zip", &bytes).unwrap();
        assert_eq!(back.fields.iter().map(|f| f.ty).collect::<Vec<_>>(), [FieldType::Date, FieldType::Text]);
        let days: Vec<Value> = back.features.iter().map(|f| f.attrs[0].clone()).collect();
        let expected: Vec<Value> = ds.features.iter().map(|f| f.attrs[0].clone()).collect();
        assert_eq!(days, expected);
        assert_eq!(back.features[0].attrs[1], Value::Text("2026-03-05T14:30:00+02:00".into()));
        assert!(!report.messages.iter().any(|m| m.contains("date")), "{report:?}");

        let dir = tempfile::tempdir().unwrap();
        let shp = dir.path().join("permits.shp");
        write_path(&ds, &shp).unwrap();
        let dbf = shp.with_extension("dbf");
        let mut table = std::fs::read(&dbf).unwrap();
        let replace = |table: &mut Vec<u8>, from: &[u8], to: &[u8]| {
            let at = table.windows(from.len()).position(|w| w == from).unwrap();
            table[at..at + to.len()].copy_from_slice(to);
        };
        replace(&mut table, b"19991231", b"20260230");
        replace(&mut table, b"20000101", b"00000000");
        // GDAL pads a year below 1000 with spaces (`%4d%02d%02d`): still year 1.
        replace(&mut table, b"00010101", b"   10101");
        std::fs::write(&dbf, table).unwrap();
        let whole = read_shapefile_in(&shp, "permits", None).unwrap();
        let streamed = crate::source::materialize(&crate::source::shp::ShpSource::open_path(&shp, "permits").unwrap()).unwrap();
        for (read, (back, report)) in [("whole", whole), ("streamed", streamed)] {
            let days: Vec<Value> = back.features.iter().map(|f| f.attrs[0].clone()).collect();
            let at = |d| Value::parse(d, FieldType::Date);
            assert_eq!(days, [at("2026-03-05"), Value::Null, Value::Null, at("0001-01-01"), Value::Null], "{read}");
            assert!(back.features.iter().all(|f| f.geometry.is_some()), "{read}");
            let note = report.messages.iter().find(|m| m.contains("date")).unwrap_or_else(|| panic!("{read}: {report:?}"));
            assert_eq!(note.as_str(), "permits: 1 value isn't a date and was read as empty, in 'issued'", "{read}");
            assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedValue), "{read}");
        }
    }

    /// The notice for field names a Shapefile can't hold names each change as the file has it,
    /// and there is none when every name fits.
    #[test]
    fn shapefile_field_name_changes_are_said() {
        // Each field as a Shapefile written and read back names it.
        let written = |ds: &Dataset| -> Vec<String> {
            let (zip, _) = write_bytes(ds, "zip").unwrap();
            let (back, _) = read_bytes("out.zip", &zip).unwrap();
            back.fields.iter().map(|f| f.name.clone()).collect()
        };
        let layer = |names: &[&str]| {
            let fields = names.iter().map(|n| Field::new(*n, FieldType::Integer)).collect();
            let mut ds = Dataset::new("t", GeometryType::Point, fields);
            ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), names.iter().map(|_| Value::Int(1)).collect());
            ds
        };
        // Names that fit, ten bytes included: no notice, and the file keeps them.
        let fits = layer(&["id", "population", "Ab_9"]);
        assert_eq!(shapefile_names_note(&fits.fields, "out.zip"), None);
        assert_eq!(written(&fits), ["id", "population", "Ab_9"]);
        // Cut to ten bytes, made unique ignoring case, at a character boundary (é is two bytes):
        // each change as the file has it.
        let long = layer(&["population_2020", "POPULATION_2021", "kept", "éééééé"]);
        let back = written(&long);
        assert_eq!(back, ["population", "POPULATI_1", "kept", "ééééé"], "premise: the writer's names");
        assert_eq!(
            shapefile_names_note(&long.fields, "out.zip").as_ref().map(crate::loss::Note::as_str),
            Some(
                "out.zip: 3 field names were changed to fit a Shapefile (10 bytes at most, unique ignoring case): \
                 'population_2020' → 'population', 'POPULATION_2021' → 'POPULATI_1', 'éééééé' → 'ééééé'"
            )
        );
        // One: singular. A name of spaces is written FIELD, and padding is trimmed.
        assert_eq!(
            shapefile_names_note(&layer(&["  "]).fields, "a.shp").as_ref().map(crate::loss::Note::as_str),
            Some("a.shp: 1 field name was changed to fit a Shapefile (10 bytes at most, unique ignoring case): '  ' → 'FIELD'")
        );
        assert!(shapefile_names_note(&layer(&[" id"]).fields, "a.shp").is_some_and(|n| n.ends_with("' id' → 'id'")));
        // Past five, the rest are counted; a very long name shows its start.
        let many: Vec<String> = (0..8).map(|i| format!("measurement_{i}")).collect();
        let note = shapefile_names_note(&layer(&many.iter().map(String::as_str).collect::<Vec<_>>()).fields, "m.shp").unwrap().text;
        assert!(note.starts_with("m.shp: 8 field names were changed"), "{note}");
        assert!(note.ends_with("'measurement_4' → 'measurem_4' and 3 more"), "{note}");
        // Line breaks and other control characters in a name show as spaces: one line.
        let note = shapefile_names_note(&layer(&["a\nb\r\tc\u{2028}d\u{2029}e_long_name"]).fields, "c.shp").unwrap().text;
        assert!(!note.contains(['\n', '\r', '\t', '\u{2028}', '\u{2029}']), "{note:?}");
        // U+2028 is three bytes: the ten-byte name ends at d.
        assert!(note.ends_with("'a b  c d e_long_name' → 'a b  c d'"), "{note:?}");
        // So does the target, a path or layer name given by the user or read from a file.
        let note = shapefile_names_note(&layer(&["population_2020"]).fields, "out\nput\r\u{2029}.shp").unwrap().text;
        assert!(note.starts_with("out put  .shp: 1 field name"), "{note:?}");
        // Characters that reorder text (a right-to-left override, isolates, direction marks) show
        // as spaces too, so the notice reads 'old' → 'new' in that order; a zero-width joiner
        // stays, as emoji sequences use it.
        // The override and the isolate are three bytes each: the ten-byte name ends at d.
        let bidi = "a\u{202E}bc\u{2066}d\u{2069}e\u{200E}f\u{200F}g\u{061C}h_longer";
        let note = shapefile_names_note(&layer(&[bidi]).fields, "r\u{202E}tl.shp").unwrap().text;
        assert!(!note.contains(['\u{202E}', '\u{2066}', '\u{2069}', '\u{200E}', '\u{200F}', '\u{061C}']), "{note:?}");
        assert!(note.starts_with("r tl.shp: ") && note.ends_with("'a bc d e f g h_longer' → 'a bc d'"), "{note:?}");
        let joined = "a\u{200D}b_long_name";
        assert!(shapefile_names_note(&layer(&[joined]).fields, "j.shp").unwrap().contains(&format!("'{joined}' →")));
        // Exactly 40 bytes is shown whole; past that, cut at a character boundary.
        let forty = format!("{}_long", "y".repeat(35));
        assert!(shapefile_names_note(&layer(&[&forty]).fields, "f.shp").unwrap().contains(&format!("'{forty}' →")));
        let wide = format!("{}é_long", "z".repeat(39));
        assert!(shapefile_names_note(&layer(&[&wide]).fields, "w.shp").unwrap().contains(&format!("'{}…' →", "z".repeat(39))));
        let huge = "x".repeat(5000);
        let note = shapefile_names_note(&layer(&[&huge]).fields, "h.shp").unwrap().text;
        assert!(note.len() < 200 && note.contains(&format!("'{}…' → 'xxxxxxxxxx'", "x".repeat(40))), "{note}");
    }

    /// A cancelled export stops with [`DataError::Cancelled`] and leaves nothing at (or beside)
    /// its destination, in every format; without a probe the same exports are written.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_cancelled_export_leaves_no_file() {
        use crate::progress::tests::Counted;
        let fields = vec![Field::new("name", FieldType::Text), Field::new("n", FieldType::Integer)];
        let mut ds = Dataset::new("points", GeometryType::Point, fields);
        for i in 0..3000u64 {
            let c = Coord::new(i as f64 / 100.0, (i % 80) as f64);
            ds.features.push_row(crate::Feature::new(
                i + 1,
                Some(Geometry::Point(c)),
                vec![Value::Text(format!("p{i}")), Value::Int(i as i64)],
            ));
        }
        let dir = tempfile::tempdir().unwrap();
        let exts = ["geojson", "csv", "fgb", "gpkg", "parquet", "shp", "kml", "gpx"];
        for ext in exts {
            let path = dir.path().join(format!("out.{ext}"));
            let probe = Counted::cancelling_after(100);
            let res = {
                let _g = crate::progress::install(Some(probe.clone()));
                write_path_in(&ds, &path, Crs::LonLat)
            };
            assert!(matches!(res, Err(DataError::Cancelled)), "{ext}: {res:?}");
            let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
            assert!(left.is_empty(), "{ext} left {left:?}");
        }
        // Cancelled once every feature is written, before the file is moved into place: a file
        // there before stays as it was (a GeoPackage export never replaces one).
        for ext in exts {
            let path = dir.path().join(format!("old.{ext}"));
            if ext != "gpkg" {
                std::fs::write(&path, b"old").unwrap();
            }
            let probe = Counted::cancelling_after(ds.features.len() as u64);
            let res = {
                let _g = crate::progress::install(Some(probe.clone()));
                write_path_in(&ds, &path, Crs::LonLat)
            };
            assert!(matches!(res, Err(DataError::Cancelled)), "{ext}: {res:?}");
            if ext != "gpkg" {
                assert_eq!(std::fs::read(&path).unwrap(), b"old", "{ext}");
                std::fs::remove_file(&path).unwrap();
            }
            let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
            assert!(left.is_empty(), "{ext} left {left:?}");
        }
        for ext in exts {
            let path = dir.path().join(format!("out.{ext}"));
            write_path_in(&ds, &path, Crs::LonLat).unwrap();
            assert!(path.exists(), "{ext}");
        }
        for e in ["shp", "shx", "dbf"] {
            assert!(dir.path().join(format!("out.{e}")).exists());
        }
    }

    #[test]
    fn shapefile_dbf_double_with_whole_numbers_remains_double() {
        let dir = tempfile::tempdir().unwrap();
        let shp = dir.path().join("values.shp");
        let fields = vec![Field::new("rate", FieldType::Double), Field::new("count", FieldType::Integer)];
        let mut ds = Dataset::new("values", GeometryType::Point, fields);
        ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Float(10.0), Value::Int(1)]);
        ds.push(Some(Geometry::Point(Coord::new(2.0, 3.0))), vec![Value::Float(20.0), Value::Int(2)]);
        write_path(&ds, &shp).unwrap();

        let (read_back, _) = read_shapefile_in(&shp, "values", None).unwrap();
        assert_eq!(read_back.fields[0].ty, FieldType::Double);
        assert_eq!(read_back.features[0].attrs[0], Value::Float(10.0));
        assert_eq!(read_back.fields[1].ty, FieldType::Integer);
        assert_eq!(read_back.features[0].attrs[1], Value::Int(1));
    }

    /// A layer held in its own system (UTM 32N here; every layer's is longitude/latitude until
    /// #2032 C2) is written from it: in longitude/latitude for a format that holds only those, in
    /// another system by the direct operation between the two, and in its own as it is.
    #[test]
    fn a_layer_is_written_from_the_system_it_holds() {
        let (utm, etrs) = (Crs::Epsg(32632), Crs::Epsg(25832));
        let lonlat = Coord::new(9.0, 48.7);
        let at = utm.transformer().unwrap().from_lonlat(lonlat).unwrap();
        let mut ds = Dataset::new("held", GeometryType::Point, vec![]);
        ds.push(Some(Geometry::Point(at)), vec![]);
        ds.held_in = utm;
        assert_eq!(ds.coord_crs(), utm);
        // GeoJSON: longitude/latitude.
        let (bytes, _) = write_bytes_in(&ds, "geojson", Crs::LonLat).unwrap();
        let read = read_bytes("held.geojson", &bytes).unwrap().0;
        let Some(Geometry::Point(p)) = read.features[0].geometry.clone() else { panic!("a point") };
        assert!((p.x - lonlat.x).abs() < 1e-9 && (p.y - lonlat.y).abs() < 1e-9, "{p:?}");
        // Its own system: the coordinates as they are.
        let same = project(&ds, utm).unwrap();
        assert_eq!(same.features[0].geometry, ds.features[0].geometry);
        // Another: by the direct operation from it.
        let other = project(&ds, etrs).unwrap();
        let want = utm.to(etrs).unwrap().point(at).unwrap();
        assert_eq!(other.features[0].geometry, Some(Geometry::Point(want)));
        // A file written whole, in the layer's own system, and in longitude/latitude.
        let d = std::env::temp_dir().join(format!("rustgis-held-writes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        write_path_in(&ds, &d.join("own.fgb"), utm).unwrap();
        write_path_in(&ds, &d.join("lonlat.csv"), Crs::LonLat).unwrap();
        for name in ["own.fgb", "lonlat.csv"] {
            let read = read_path(&d.join(name)).unwrap().0.in_lonlat().unwrap().into_owned();
            let Some(Geometry::Point(p)) = read.features[0].geometry.clone() else { panic!("{name}: a point") };
            assert!((p.x - lonlat.x).abs() < 1e-9 && (p.y - lonlat.y).abs() < 1e-9, "{name}: {p:?}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The notes of an export of a layer held in its own system (UTM 32N here) are those of what
    /// is written: a CSV's of the longitude/latitude it writes (as for the same layer held in
    /// them), and a Shapefile's vertices left out only when it is written as held.
    #[test]
    fn an_exports_notes_are_of_what_it_writes() {
        let utm = Crs::Epsg(32632);
        // With x and y fields, which a CSV reader could take for the position: a point the file
        // can't give a longitude/latitude would be said.
        let fields = vec![Field::new("x", FieldType::Double), Field::new("y", FieldType::Double)];
        let mut lonlat = Dataset::new("held", GeometryType::Point, fields);
        for (lon, lat) in [(9.0, 48.7), (10.0, 50.0)] {
            lonlat.push(Some(Geometry::Point(Coord::new(lon, lat))), vec![Value::Float(1.0), Value::Float(2.0)]);
        }
        let want = export_losses_notes(&lonlat, "csv", None, "out.csv").unwrap();
        let held = project(&lonlat, utm).unwrap();
        assert_eq!(held.coord_crs(), utm);
        assert_eq!(export_losses_notes(&held, "csv", None, "out.csv").unwrap(), want);
        // A line with a missing coordinate: its vertex is left out of a Shapefile written as
        // held, and noted; in any other system the export's conversion refuses the line instead
        // (`project`), so there is nothing to note.
        let mut line = Dataset::new("line", GeometryType::Polyline, vec![]);
        let parts = vec![vec![Coord::new(500_000.0, 5_400_000.0), Coord::new(f64::NAN, 5_400_100.0), Coord::new(500_100.0, 5_400_200.0)]];
        line.push(Some(Geometry::Line(parts)), vec![]);
        line.held_in = utm;
        let own = shapefile_geometry_notes(&line, "out.shp", utm);
        assert!(own.iter().any(|n| n.contains("1 vertex with a missing or infinite coordinate")), "{own:?}");
        assert!(shapefile_geometry_notes(&line, "out.shp", Crs::Epsg(25832)).is_empty());
    }

    /// The `.dbf` of three points, named `a`, `b` and `c`, with a numeric `n` of 1, 2 and 3.
    fn three_named_points(dir: &Path) -> std::path::PathBuf {
        let path = dir.join("pts.shp");
        let fields = vec![Field::new("name", FieldType::Text), Field::new("n", FieldType::Integer)];
        let mut ds = Dataset::new("pts", GeometryType::Point, fields);
        for (k, name) in ["a", "b", "c"].iter().enumerate() {
            let x = k as f64;
            ds.push(Some(Geometry::Point(Coord::new(x, x))), vec![Value::Text((*name).into()), Value::Int(k as i64 + 1)]);
        }
        write_path(&ds, &path).unwrap();
        path
    }

    /// Where record `k` of a `.dbf` starts (its deletion flag).
    fn dbf_record_at(dbf: &[u8], k: usize) -> usize {
        let header = usize::from(u16::from_le_bytes([dbf[8], dbf[9]]));
        let len = usize::from(u16::from_le_bytes([dbf[10], dbf[11]]));
        header + k * len
    }

    /// A Shapefile whose `.dbf` marks its middle record deleted: that record's shape is left out
    /// with it, each kept shape keeps its own attributes (dBASE's reader passing over the record
    /// once paired every later shape with the next record, and dropped the last shape), and one
    /// notice gives the count. A clean file says nothing of it.
    #[test]
    fn a_deleted_dbf_record_leaves_its_shape_out_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let path = three_named_points(dir.path());
        let deleted = |r: &ReadReport| r.messages.iter().filter(|m| m.contains("marked deleted")).count();
        let (clean, report) = read_shapefile_in(&path, "pts", None).unwrap();
        assert_eq!(clean.features.len(), 3);
        assert_eq!(deleted(&report), 0, "{:?}", report.messages);
        let dbf_path = path.with_extension("dbf");
        let mut dbf = std::fs::read(&dbf_path).unwrap();
        let at = dbf_record_at(&dbf, 1);
        dbf[at] = b'*';
        std::fs::write(&dbf_path, &dbf).unwrap();
        let (ds, report) = read_shapefile_in(&path, "pts", None).unwrap();
        let kept: Vec<_> = ds
            .features
            .iter()
            .map(|f| {
                let Some(Geometry::Point(p)) = f.geometry.clone() else { panic!("a point") };
                (p.x, f.attrs[0].clone())
            })
            .collect();
        assert_eq!(kept, [(0.0, Value::Text("a".into())), (2.0, Value::Text("c".into()))]);
        assert_eq!(deleted(&report), 1, "{:?}", report.messages);
        assert!(
            report.messages.iter().any(|m| m == "pts: 1 dBASE record marked deleted was left out, with its shape"),
            "{:?}",
            report.messages
        );
        assert_eq!(report.skipped, 0);
    }

    /// A shape that can't be read is left out with its own record, counted: the later shapes keep
    /// theirs (`shapefile`'s pairing read no record for it, shifting every later one), whether or
    /// not the record is also marked deleted.
    #[test]
    fn an_unreadable_shape_leaves_its_own_record_out() {
        for deleted in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = three_named_points(dir.path());
            // The first record's shape type (after the 100-byte header and 8-byte record header).
            let mut shp = std::fs::read(&path).unwrap();
            shp[108..112].copy_from_slice(&99i32.to_le_bytes());
            std::fs::write(&path, &shp).unwrap();
            if deleted {
                let dbf_path = path.with_extension("dbf");
                let mut dbf = std::fs::read(&dbf_path).unwrap();
                let at = dbf_record_at(&dbf, 0);
                dbf[at] = b'*';
                std::fs::write(&dbf_path, &dbf).unwrap();
            }
            let (ds, report) = read_shapefile_in(&path, "pts", None).unwrap();
            let names: Vec<_> = ds.features.iter().map(|f| f.attrs[0].clone()).collect();
            assert_eq!(names, [Value::Text("b".into()), Value::Text("c".into())], "deleted: {deleted}");
            assert_eq!(report.skipped, usize::from(!deleted), "{:?}", report.messages);
        }
    }

    /// With a `.shx`, the shapes past the `.dbf`'s last record are all counted, those that can't
    /// be read too.
    #[test]
    fn shapes_past_the_last_record_are_all_counted_with_an_shx() {
        let dir = tempfile::tempdir().unwrap();
        let path = three_named_points(dir.path());
        let dbf_path = path.with_extension("dbf");
        let mut dbf = std::fs::read(&dbf_path).unwrap();
        dbf[4..8].copy_from_slice(&1u32.to_le_bytes());
        std::fs::write(&dbf_path, &dbf).unwrap();
        // The second shape's type: each point record is 8 + 20 bytes.
        let mut shp = std::fs::read(&path).unwrap();
        shp[136..140].copy_from_slice(&99i32.to_le_bytes());
        std::fs::write(&path, &shp).unwrap();
        let (ds, report) = read_shapefile_in(&path, "pts", None).unwrap();
        assert_eq!(ds.features.len(), 1);
        let want = "pts: 2 shape(s) past the .dbf's last record have no attributes and were left out (1 of them can't be read)";
        assert!(
            report.messages.iter().any(|m| m.as_str() == want && m.loss == Some(crate::loss::LossCode::DroppedFeature)),
            "{:?}",
            report.messages
        );
    }

    /// Without a `.shx`, a shape that can't be read ends the pairing: the shapes after it can't be
    /// found, so the records after it are left out and said rather than paired with what is read
    /// from inside the broken shape.
    #[test]
    fn without_an_shx_an_unreadable_shape_ends_the_pairing() {
        for deleted in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = three_named_points(dir.path());
            std::fs::remove_file(path.with_extension("shx")).unwrap();
            let mut shp = std::fs::read(&path).unwrap();
            shp[108..112].copy_from_slice(&99i32.to_le_bytes());
            std::fs::write(&path, &shp).unwrap();
            if deleted {
                let dbf_path = path.with_extension("dbf");
                let mut dbf = std::fs::read(&dbf_path).unwrap();
                let at = dbf_record_at(&dbf, 0);
                dbf[at] = b'*';
                std::fs::write(&dbf_path, &dbf).unwrap();
            }
            let (ds, report) = read_shapefile_in(&path, "pts", None).unwrap();
            assert!(ds.features.is_empty(), "deleted: {deleted}");
            let last = {
                let dir = tempfile::tempdir().unwrap();
                let path = three_named_points(dir.path());
                std::fs::remove_file(path.with_extension("shx")).unwrap();
                let mut shp = std::fs::read(&path).unwrap();
                // The third shape's type: each point record is 8 + 20 bytes.
                shp[164..168].copy_from_slice(&99i32.to_le_bytes());
                std::fs::write(&path, &shp).unwrap();
                read_shapefile_in(&path, "pts", None).unwrap()
            };
            assert_eq!((last.0.features.len(), last.1.skipped), (2, 1));
            assert!(last.1.messages.iter().all(|m| !m.contains("no .shx") && !m.contains("past the")), "{:?}", last.1.messages);
            assert!(
                report.messages.iter().any(|m| m.contains("no .shx to find the next one by: the 2 record(s) after it were left out")),
                "{:?}",
                report.messages
            );
        }
    }

    /// A `.dbf` one record short leaves the last shape out, and says so; one with a record more
    /// than the shapes says that. A matching pair says neither.
    #[test]
    fn shapes_and_records_that_dont_pair_are_said() {
        let said = |r: &ReadReport| {
            r.messages
                .iter()
                .filter(|m| m.contains("past the") && m.loss == Some(crate::loss::LossCode::DroppedFeature))
                .map(|m| m.as_str().to_string())
                .collect::<Vec<_>>()
        };
        let dir = tempfile::tempdir().unwrap();
        let path = three_named_points(dir.path());
        let (ds, report) = read_shapefile_in(&path, "pts", None).unwrap();
        assert_eq!(ds.features.len(), 3);
        assert!(said(&report).is_empty(), "{:?}", report.messages);
        let dbf_path = path.with_extension("dbf");
        let clean = std::fs::read(&dbf_path).unwrap();
        for (records, want) in [
            (2u32, "pts: 1 shape(s) past the .dbf's last record have no attributes and were left out"),
            (4, "pts: 1 dBASE record(s) past the .shp's last shape have no shape and were left out"),
        ] {
            let mut dbf = clean.clone();
            dbf[4..8].copy_from_slice(&records.to_le_bytes());
            if records == 4 {
                // A fourth record, a copy of the third, before the end-of-file marker.
                let (at, len) = (dbf_record_at(&dbf, 2), dbf_record_at(&dbf, 1) - dbf_record_at(&dbf, 0));
                let row = dbf[at..at + len].to_vec();
                dbf.splice(at + len..at + len, row);
            }
            std::fs::write(&dbf_path, &dbf).unwrap();
            let (ds, report) = read_shapefile_in(&path, "pts", None).unwrap();
            assert_eq!(ds.features.len(), records.min(3) as usize);
            assert_eq!(said(&report), [want]);
        }
    }

    /// A standalone table: a record marked deleted is left out and counted, and one dBASE can't
    /// read (a number that isn't one) is left out and said, with the rows on both sides kept.
    /// Clean input says neither.
    #[test]
    fn a_dbf_table_counts_deleted_and_unreadable_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = three_named_points(dir.path());
        let clean = std::fs::read(path.with_extension("dbf")).unwrap();
        let notes = |r: &ReadReport| {
            r.messages
                .iter()
                .filter(|m| m.contains("marked deleted") || m.contains("unreadable"))
                .map(|m| m.as_str().to_string())
                .collect::<Vec<_>>()
        };
        let (ds, report) = read_bytes("t.dbf", &clean).unwrap();
        assert_eq!(ds.features.len(), 3);
        assert!(notes(&report).is_empty(), "{:?}", report.messages);
        let mut one_deleted = clean.clone();
        let at = dbf_record_at(&one_deleted, 1);
        one_deleted[at] = b'*';
        let (ds, report) = read_bytes("t.dbf", &one_deleted).unwrap();
        assert_eq!(ds.features.iter().map(|f| f.attrs[0].clone()).collect::<Vec<_>>(), [Value::Text("a".into()), Value::Text("c".into())]);
        assert_eq!(notes(&report), ["t: 1 dBASE record marked deleted was left out"]);
        // The `n` column follows the 1-byte flag and the `name` column.
        let mut unreadable = clean.clone();
        let name_len = usize::from(unreadable[32 + 16]);
        let at = dbf_record_at(&unreadable, 1) + 1 + name_len;
        let n_len = usize::from(unreadable[64 + 16]);
        unreadable[at..at + n_len].fill(b'x');
        let (ds, report) = read_bytes("t.dbf", &unreadable).unwrap();
        assert_eq!(ds.features.iter().map(|f| f.attrs[0].clone()).collect::<Vec<_>>(), [Value::Text("a".into()), Value::Text("c".into())]);
        assert_eq!(notes(&report), ["t: 1 dBASE record was unreadable and left out"]);
    }

    /// Builds a 5-point Shapefile whose `.shp` header declares `header_words` 16-bit words
    /// (50 words = 100 bytes reproduces #4516, 120 words = 240 bytes is clean).
    fn five_points_with_header_words(dir: &Path, stem: &str, header_words: i32) -> std::path::PathBuf {
        let pts: Vec<(f64, f64)> = (0..5).map(|i| (-45.0 + f64::from(i) * 0.1, -20.0 + f64::from(i) * 0.1)).collect();
        let bbox = [pts[0].0, pts[0].1, pts[4].0, pts[4].1];
        let header = |words: i32| {
            let mut h = Vec::with_capacity(100);
            for v in [9994i32, 0, 0, 0, 0, 0, words] {
                h.extend_from_slice(&v.to_be_bytes());
            }
            for v in [1000i32, 1] {
                h.extend_from_slice(&v.to_le_bytes());
            }
            for v in bbox {
                h.extend_from_slice(&v.to_le_bytes());
            }
            for _ in 0..4 {
                h.extend_from_slice(&0.0f64.to_le_bytes());
            }
            h
        };
        let mut recs = Vec::new();
        let mut index = Vec::new();
        let mut off = 50i32;
        for (i, &(x, y)) in pts.iter().enumerate() {
            recs.extend_from_slice(&((i + 1) as i32).to_be_bytes());
            recs.extend_from_slice(&10i32.to_be_bytes());
            recs.extend_from_slice(&1i32.to_le_bytes());
            recs.extend_from_slice(&x.to_le_bytes());
            recs.extend_from_slice(&y.to_le_bytes());
            index.extend_from_slice(&off.to_be_bytes());
            index.extend_from_slice(&10i32.to_be_bytes());
            off += 4 + 10;
        }
        let mut shp = header(header_words);
        shp.extend_from_slice(&recs);
        let mut shx = header(50 + (index.len() / 2) as i32);
        shx.extend_from_slice(&index);
        // Minimal dBASE III table with one numeric column `ID` holding 1..=5.
        let mut dbf = Vec::new();
        dbf.extend_from_slice(&[3u8, 126, 1, 1]);
        dbf.extend_from_slice(&5u32.to_le_bytes());
        dbf.extend_from_slice(&65u16.to_le_bytes());
        dbf.extend_from_slice(&6u16.to_le_bytes());
        dbf.extend_from_slice(&[0u8; 20]);
        let mut field = [0u8; 32];
        field[..2].copy_from_slice(b"ID");
        field[11] = b'N';
        field[16] = 5;
        dbf.extend_from_slice(&field);
        dbf.push(0x0D);
        for i in 1..=5 {
            dbf.extend_from_slice(format!(" {i:>5}").as_bytes());
        }
        dbf.push(0x1A);
        let path = dir.join(format!("{stem}.shp"));
        std::fs::write(&path, &shp).unwrap();
        std::fs::write(path.with_extension("shx"), &shx).unwrap();
        std::fs::write(path.with_extension("dbf"), &dbf).unwrap();
        path
    }

    /// A Shapefile whose `.shp` header declares 100 bytes (50 words) while holding 5 points
    /// opens with all 5 points and their `ID` values — both with and without `.shx` — and emits
    /// a notice describing the length mismatch; a clean file emits none (#4516).
    #[test]
    fn shapefile_with_stale_header_length_reads_all_shapes_and_reports_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let good_path = five_points_with_header_words(dir.path(), "good", 120);
        let (good, good_report) = read_shapefile_in(&good_path, "good", None).unwrap();
        assert_eq!(good.geometry_type, GeometryType::Point);
        assert_eq!(good.features.len(), 5);
        assert!(good_report.messages.is_empty(), "{:?}", good_report.messages);

        let points_and_ids = |ds: &Dataset| -> Vec<(f64, f64, Value)> {
            ds.features
                .iter()
                .map(|f| {
                    let Some(Geometry::Point(p)) = f.geometry else { panic!("expected point") };
                    (p.x, p.y, f.attrs[0].clone())
                })
                .collect()
        };
        let want = points_and_ids(&good);
        assert_eq!(want.iter().map(|(_, _, id)| id.clone()).collect::<Vec<_>>(), (1..=5).map(Value::Int).collect::<Vec<_>>());

        // With `.shx`: 100-byte header on a 240-byte `.shp`.
        let bad_path = five_points_with_header_words(dir.path(), "bad", 50);
        let (bad, bad_report) = read_shapefile_in(&bad_path, "bad", None).unwrap();
        assert_eq!(bad.geometry_type, GeometryType::Point);
        assert_eq!(points_and_ids(&bad), want);
        assert_eq!(bad_report.skipped, 0);
        assert!(
            bad_report
                .messages
                .iter()
                .any(|m| m == "bad: the .shp header says the file is 100 bytes, but it holds 240; the shapes were read by the .shx"),
            "{:?}",
            bad_report.messages
        );
        assert!(bad_report.messages.iter().all(|m| m.loss.is_none()), "{:?}", bad_report.messages);

        // Without `.shx`: reads to the real file end and says so.
        std::fs::remove_file(bad_path.with_extension("shx")).unwrap();
        let (no_shx, no_shx_report) = read_shapefile_in(&bad_path, "bad", None).unwrap();
        assert_eq!(no_shx.geometry_type, GeometryType::Point);
        assert_eq!(points_and_ids(&no_shx), want);
        assert_eq!(no_shx_report.skipped, 0);
        assert!(
            no_shx_report
                .messages
                .iter()
                .any(|m| m
                    == "bad: the .shp header says the file is 100 bytes, but it holds 240; the shapes were read to the end of the file"),
            "{:?}",
            no_shx_report.messages
        );
        assert!(no_shx_report.messages.iter().all(|m| m.loss.is_none()), "{:?}", no_shx_report.messages);
    }

    /// Out-of-order `.shx` offsets, over-declared headers, negative/hostile header lengths, and
    /// empty/truncated `.shp` files with `.dbf` records are each handled without losing shapes
    /// or silently turning a Shapefile into an empty table (#4516).
    #[test]
    fn shapefile_header_length_and_shx_edge_cases() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Out-of-order `.shx` offsets (first entry points to the last shape at byte 212)
        //    under a 100-byte `.shp` header: all 5 shapes are read in `.shx` order.
        let reordered = five_points_with_header_words(dir.path(), "reordered", 50);
        let shx_path = reordered.with_extension("shx");
        let mut shx = std::fs::read(&shx_path).unwrap();
        let first = shx[100..108].to_vec();
        let last = shx[132..140].to_vec();
        shx[100..108].copy_from_slice(&last);
        shx[132..140].copy_from_slice(&first);
        std::fs::write(&shx_path, &shx).unwrap();
        let (ds, report) = read_shapefile_in(&reordered, "reordered", None).unwrap();
        assert_eq!(ds.geometry_type, GeometryType::Point);
        assert_eq!(ds.features.len(), 5);
        assert_eq!(report.skipped, 0);
        let xs: Vec<f64> = ds
            .features
            .iter()
            .map(|f| match f.geometry {
                Some(Geometry::Point(p)) => p.x,
                _ => panic!("expected point"),
            })
            .collect();
        assert!((xs[0] - (-44.6)).abs() < 1e-12 && (xs[4] - (-45.0)).abs() < 1e-12, "{xs:?}");

        // 2. Over-declared header (500 bytes on a 240-byte file): reads cleanly with and without `.shx`.
        let over = five_points_with_header_words(dir.path(), "over", 250);
        for remove_shx in [false, true] {
            if remove_shx {
                std::fs::remove_file(over.with_extension("shx")).unwrap();
            }
            let (ds, report) = read_shapefile_in(&over, "over", None).unwrap();
            assert_eq!(ds.geometry_type, GeometryType::Point);
            assert_eq!(ds.features.len(), 5);
            assert_eq!(report.skipped, 0);
            assert!(
                report.messages.iter().any(|m| m.contains("header says the file is 500 bytes, but it holds 240")),
                "{:?}",
                report.messages
            );
            assert!(report.messages.iter().all(|m| m.loss.is_none()), "{:?}", report.messages);
        }

        // 3. Negative/hostile header lengths (`-5` and `i32::MIN`): never panic or overflow.
        for (stem, words) in [("neg", -5i32), ("min", i32::MIN)] {
            let p = five_points_with_header_words(dir.path(), stem, words);
            let (ds, report) = read_shapefile_in(&p, stem, None).unwrap();
            assert_eq!(ds.geometry_type, GeometryType::Point);
            assert_eq!(ds.features.len(), 5);
            assert!(report.messages.iter().any(|m| m.contains("invalid file length")), "{:?}", report.messages);
        }

        // 4. Truncated `.shp` (header-only 100 bytes) while `.shx` lists 5 shapes:
        //    all 5 are counted as unreadable (`DroppedFeature`), never blamed as "past the last
        //    shape", and the layer stays `GeometryType::Point` instead of becoming a table.
        let trunc = five_points_with_header_words(dir.path(), "trunc", 50);
        let mut shp = std::fs::read(&trunc).unwrap();
        shp.truncate(100);
        std::fs::write(&trunc, &shp).unwrap();
        let (ds, report) = read_shapefile_in(&trunc, "trunc", None).unwrap();
        assert_eq!(ds.geometry_type, GeometryType::Point);
        assert_eq!(ds.features.len(), 0);
        assert_eq!(report.skipped, 5);
        assert!(
            report.messages.iter().any(|m| m.loss == Some(crate::loss::LossCode::DroppedFeature) && m.contains("5 shapes were unreadable")),
            "{:?}",
            report.messages
        );
        assert!(report.messages.iter().all(|m| !m.contains("past the .shp's last shape")), "{:?}", report.messages);

        // 5. Genuinely empty `.shp` (with empty `.shx` and without `.shx`) paired with a 5-record
        //    `.dbf`: says no shapes were read or indexed (never "past the .shp's last shape") and
        //    keeps `GeometryType::Point`.
        let empty = five_points_with_header_words(dir.path(), "empty", 50);
        for ext in ["shp", "shx"] {
            let p = empty.with_extension(ext);
            let mut b = std::fs::read(&p).unwrap();
            b.truncate(100);
            b[24..28].copy_from_slice(&50i32.to_be_bytes());
            std::fs::write(&p, &b).unwrap();
        }
        for remove_shx in [false, true] {
            if remove_shx {
                std::fs::remove_file(empty.with_extension("shx")).unwrap();
            }
            let (ds, report) = read_shapefile_in(&empty, "empty", None).unwrap();
            assert_eq!(ds.geometry_type, GeometryType::Point);
            assert_eq!(ds.features.len(), 0);
            assert!(
                report.messages.iter().any(|m| {
                    m.loss == Some(crate::loss::LossCode::DroppedFeature)
                        && m.as_str() == "empty: no shapes were read or indexed; all 5 dBASE record(s) have no shape and were left out"
                }),
                "remove_shx={remove_shx}: {:?}",
                report.messages
            );
            assert!(
                report.messages.iter().all(|m| !m.contains("has no shapes") && !m.contains("past the .shp's last shape")),
                "remove_shx={remove_shx}: {:?}",
                report.messages
            );
        }

        // 6. Populated `.shp` (5 points) paired with an empty `.shx` (0 entries) and a 5-record
        //    `.dbf`: must not claim the `.shp` has no shapes; says no shapes were read or indexed
        //    with `DroppedFeature` for the omitted records and keeps `GeometryType::Point`.
        let empty_shx = five_points_with_header_words(dir.path(), "empty_shx", 120);
        let shx_path = empty_shx.with_extension("shx");
        let mut shx = std::fs::read(&shx_path).unwrap();
        shx.truncate(100);
        shx[24..28].copy_from_slice(&50i32.to_be_bytes());
        std::fs::write(&shx_path, &shx).unwrap();
        let (ds, report) = read_shapefile_in(&empty_shx, "empty_shx", None).unwrap();
        assert_eq!(ds.geometry_type, GeometryType::Point);
        assert_eq!(ds.features.len(), 0);
        assert!(
            report.messages.iter().any(|m| {
                m.loss == Some(crate::loss::LossCode::DroppedFeature)
                    && m.as_str() == "empty_shx: no shapes were read or indexed; all 5 dBASE record(s) have no shape and were left out"
            }),
            "{:?}",
            report.messages
        );
        assert!(
            report.messages.iter().all(|m| !m.contains("has no shapes") && !m.contains("past the .shp's last shape")),
            "{:?}",
            report.messages
        );

        // 7. Stale `.shp` header paired with a corrupt `.shx`: `ShapeReader::with_shx` rejects the
        //    corrupt index with an error rather than panicking or claiming `.shx` read the shapes.
        let corrupt_shx = five_points_with_header_words(dir.path(), "corrupt_shx", 50);
        std::fs::write(corrupt_shx.with_extension("shx"), [0u8; 10]).unwrap();
        assert!(read_shapefile_in(&corrupt_shx, "corrupt_shx", None).is_err());
    }

    #[test]
    fn csv_dual_coord_pairs_reports_inferred_pair_and_single_pair_stays_quiet() {
        let single = "lon,lat,name\n-83.9,35.9,Knoxville\n";
        let (_, clean_report) = read_csv_with(single, "pts", &CsvOptions::default()).unwrap();
        assert!(
            clean_report.messages.iter().all(|m| !m.contains("for point coordinates")),
            "single pair must not emit dual-pair notice: {:?}",
            clean_report.messages
        );

        let dual = "Longitude,Latitude,X,Y\n-83.9,35.9,500000,4000000\n";
        let (_, geo_report) = read_csv_with(dual, "dual", &CsvOptions::default()).unwrap();
        assert!(
            geo_report.messages.iter().any(|m| m.loss.is_none() && m.contains("used 'Longitude' and 'Latitude' for point coordinates")),
            "geographic inference must name chosen pair: {:?}",
            geo_report.messages
        );

        let proj_opts = CsvOptions { crs: Some(Crs::Epsg(32617)), ..Default::default() };
        let (_, proj_report) = read_csv_with(dual, "dual", &proj_opts).unwrap();
        assert!(
            proj_report.messages.iter().any(|m| m.loss.is_none() && m.contains("used 'X' and 'Y' for point coordinates")),
            "projected inference must prefer and name X/Y: {:?}",
            proj_report.messages
        );

        let triple = "Longitude,Latitude,X,Y,Easting,Northing\n-83.9,35.9,500000,4000000,500001,4000001\n";
        let (_, triple_geo) = read_csv_with(triple, "triple", &CsvOptions::default()).unwrap();
        assert!(
            triple_geo.messages.iter().any(|m| {
                m.loss.is_none()
                    && m.contains("used 'Longitude' and 'Latitude' for point coordinates")
                    && m.contains("'X' and 'Y'")
                    && m.contains("'Easting' and 'Northing'")
            }),
            "geographic inference must name all unpicked candidate pairs: {:?}",
            triple_geo.messages
        );
        let (_, triple_proj) = read_csv_with(triple, "triple", &proj_opts).unwrap();
        assert!(
            triple_proj.messages.iter().any(|m| {
                m.loss.is_none()
                    && m.contains("used 'X' and 'Y' for point coordinates")
                    && m.contains("'Longitude' and 'Latitude'")
                    && m.contains("'Easting' and 'Northing'")
            }),
            "projected inference must name all unpicked candidate pairs: {:?}",
            triple_proj.messages
        );

        let multi_alias = "Longitude,Latitude,Easting,Northing,point_x,point_y\n-83.9,35.9,10,20,11,21\n";
        let (_, alias_report) = read_csv_with(multi_alias, "multi_alias", &CsvOptions::default()).unwrap();
        assert!(
            alias_report.messages.iter().any(|m| {
                m.loss.is_none()
                    && m.contains("used 'Longitude' and 'Latitude' for point coordinates")
                    && m.contains("'Easting' and 'Northing'")
                    && m.contains("'point_x' and 'point_y'")
            }),
            "geographic inference must list every complete planar alias pair: {:?}",
            alias_report.messages
        );
    }

    /// Cancelling `write_path_placed` on an uncached projected layer exported in its own CRS must
    /// never leave a created or replaced destination file or GeoPackage table behind when Cancel
    /// stops the run.
    #[test]
    fn write_path_placed_cancelling_at_each_check_leaves_destination_intact() {
        let utm = Crs::from_epsg(32631).unwrap();
        let make_ds = |n: i64| {
            let mut ds = Dataset::new("utm_pts", GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
            for i in 0..n {
                ds.push(
                    Some(Geometry::Point(Coord::new(500_000.0 + (i as f64) * 5.0, 5_400_000.0 + (i as f64) * 3.0))),
                    vec![Value::Int(i)],
                );
            }
            (ds.held_in, ds.crs) = (utm, Some(utm));
            ds
        };
        let expected_extent = make_ds(10).lonlat_extent();
        let dir = tempfile::tempdir().unwrap();
        let sentinel = b"original-destination-bytes\n";
        let existing = dir.path().join("existing.csv");
        std::fs::write(&existing, sentinel).unwrap();

        let mut cancelled_runs = 0usize;
        let mut completed = false;
        for after in 0..256 {
            let ds = make_ds(10);
            let probe = std::sync::Arc::new(crate::progress::tests::Counted { after_checks: Some(after), ..Default::default() });
            let result = {
                let _probe = crate::progress::install(Some(probe));
                write_path_placed(&ds, &existing, utm, &GpkgTable::default(), ParquetLayout::default())
            };
            match result {
                Err(DataError::Cancelled) => {
                    cancelled_runs += 1;
                    assert_eq!(std::fs::read(&existing).unwrap(), sentinel, "destination must stay intact when cancelled at check {after}");
                }
                Ok((_, extent)) => {
                    assert_eq!(extent, expected_extent);
                    assert_ne!(std::fs::read(&existing).unwrap(), sentinel);
                    completed = true;
                    break;
                }
                Err(other) => panic!("unexpected error at check {after}: {other}"),
            }
        }
        assert!(completed, "write_path_placed(.csv) should finish once checks exceed its total");
        assert!(cancelled_runs >= 2, "expected extent checks before write to observe cancellation, saw {cancelled_runs}");

        // Same invariant for replacing a GeoPackage table: Cancel at any check leaves the old
        // table intact, and once committed the returned `PathWritten.table` is preserved.
        let gpkg_path = dir.path().join("existing.gpkg");
        let seed = make_ds(2);
        write_path_to(&seed, &gpkg_path, utm, &GpkgTable::default()).unwrap();
        let replace = GpkgTable { mode: GpkgMode::ReplaceTable, name: Some("utm_pts".into()) };
        let mut gpkg_completed = false;
        for after in 0..256 {
            let ds = make_ds(10);
            let probe = std::sync::Arc::new(crate::progress::tests::Counted { after_checks: Some(after), ..Default::default() });
            let result = {
                let _probe = crate::progress::install(Some(probe));
                write_path_placed(&ds, &gpkg_path, utm, &replace, ParquetLayout::default())
            };
            match result {
                Err(DataError::Cancelled) => {
                    let (read_back, _) = read_path(&gpkg_path).unwrap();
                    assert_eq!(read_back.features.len(), 2, "GeoPackage table must remain unreplaced when cancelled at check {after}");
                }
                Ok((written, extent)) => {
                    assert_eq!(extent, expected_extent);
                    assert!(written.table.as_ref().is_some_and(|t| t.replaced));
                    let (read_back, _) = read_path(&gpkg_path).unwrap();
                    assert_eq!(read_back.features.len(), 10);
                    gpkg_completed = true;
                    break;
                }
                Err(other) => panic!("unexpected error replacing gpkg at check {after}: {other}"),
            }
        }
        assert!(gpkg_completed, "write_path_placed(.gpkg) should finish once checks exceed its total");
    }

    /// A converted run of wide rows holds no more than its budget: it is shorter, down to one row,
    /// and the rows all come, in order.
    #[test]
    fn a_converted_run_of_wide_rows_stays_within_its_budget() {
        let utm = Crs::from_epsg(32631).unwrap();
        let mut ds = Dataset::new("wide", GeometryType::Point, vec![Field::new("TEXT", FieldType::Text)]);
        for i in 0..64i32 {
            ds.push(Some(Geometry::Point(Coord::new(451_000.0, 5_411_000.0 + f64::from(i)))), vec![Value::Text("x".repeat(64 << 10))]);
        }
        ds.held_in = utm;
        ds.crs = Some(utm);
        let to = utm.to(Crs::LonLat).unwrap();
        let row = ds.features.held_bytes() / ds.features.len();
        for budget in [1 << 20, 1] {
            let (mut runs, mut seen) = (Vec::new(), 0);
            Placing::converting(&to, false)
                .visit_within(&ds, budget, &mut |run| {
                    runs.push(run.len());
                    assert!(run.iter().all(|f| f.geometry.as_ref().is_some_and(|g| g.extent().max_y < 90.0)));
                    seen += run.len();
                    Ok(())
                })
                .unwrap();
            assert_eq!(seen, 64);
            let longest = runs.iter().copied().max().unwrap_or(0);
            assert!(longest == 1 || longest * row <= budget, "{budget}: a run of {longest} rows of {row} bytes");
        }
    }

    /// GeoParquet and FlatGeobuf written from a layer in memory go to the file as they are made, a
    /// run of rows at a time, converted to another system run by run, and a zipped Shapefile is
    /// zipped from its parts' files: each file is the one made of a converted copy of the layer in
    /// memory, with the same features left out and notes, and a download is the same file.
    #[test]
    fn exports_from_memory_give_the_files_a_converted_copy_gave() {
        let utm = Crs::from_epsg(32631).unwrap();
        let fields = vec![Field::new("N", FieldType::Integer), Field::new("NAME", FieldType::Text)];
        let mut ds = Dataset::new("points", GeometryType::Point, fields);
        // More rows than a converted run, held in UTM zone 31N, a few of them 1e9 m east, which
        // has no place in longitude/latitude.
        for i in 0..20_000i32 {
            let x = if i % 5_000 == 7 { 1e9 } else { 451_000.0 + f64::from(i % 100) * 10.0 };
            ds.push(
                Some(Geometry::Point(Coord::new(x, 5_411_000.0 + f64::from(i / 100) * 10.0))),
                vec![Value::Int(i64::from(i)), Value::Text(format!("p{i}"))],
            );
        }
        ds.held_in = utm;
        ds.crs = Some(utm);
        let dir = tempfile::tempdir().unwrap();
        // GeoParquet keeps a feature without its geometry; FlatGeobuf and a Shapefile leave it out.
        let cases = [
            ("fgb", utm, 0, 0),
            ("fgb", Crs::LonLat, 4, 4),
            ("parquet", utm, 0, 0),
            ("parquet", Crs::WebMercator, 4, 0),
            ("zip", utm, 0, 0),
            ("zip", Crs::LonLat, 4, 4),
        ];
        for (ext, crs, lost, left_out) in cases {
            let (whole, unplaced, placed) = project_leaving_out_placed(&ds, crs).unwrap();
            assert_eq!(unplaced, lost, "{ext}");
            let made = match ext {
                "fgb" => crate::source::fgb::write_in(&whole, crs).unwrap(),
                "parquet" => crate::source::parquet::write_in(&whole, crs).unwrap(),
                _ => vector_write::zipped_shapefile(&whole, crs, &Limit::none()).unwrap().0,
            };
            let path = dir.path().join(format!("out.{ext}"));
            let (written, extent) = write_path_placed(&ds, &path, crs, &GpkgTable::default(), ParquetLayout::default()).unwrap();
            assert!(std::fs::read(&path).unwrap() == made, "{ext} in {}: the file differs", crs.label());
            assert_eq!(written.left_out, left_out, "{ext}");
            let said: Vec<_> = unplaced_export_note(&path.to_string_lossy(), "points", lost, crs).into_iter().collect();
            assert_eq!(written.notes, said, "{ext}");
            assert_eq!(extent, lonlat_extent_placed(&ds, crs, placed).unwrap(), "{ext}");
            let (bytes, left, notes, extent) = write_bytes_noted(&ds, ext, crs, "points").unwrap();
            assert!(bytes == made, "{ext} in {}: the download differs", crs.label());
            assert_eq!(left, left_out, "{ext}");
            assert_eq!(notes, unplaced_export_note("points", "points", lost, crs).into_iter().collect::<Vec<_>>(), "{ext}");
            assert_eq!(extent, lonlat_extent_placed(&ds, crs, placed).unwrap(), "{ext}");
        }
        // Not leaving them out, a feature with no place fails the write, as converting it whole did.
        let e = write_path_in(&ds, &dir.path().join("refused.fgb"), Crs::LonLat).unwrap_err().to_string();
        assert!(e.contains("can't be placed in"), "{e}");
        assert!(!dir.path().join("refused.fgb").exists());
    }
}
