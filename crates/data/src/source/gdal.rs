//! GDAL, optionally: formats the built-in readers don't know (File Geodatabase, DWG, MapInfo TAB,
//! OpenStreetMap XML…) read through GDAL's `ogr2ogr` program when it is installed.
//!
//! Each layer is converted once into a FlatGeobuf with a spatial index (in WGS 84, reprojected by
//! GDAL) in the cache folder, then read like any FlatGeobuf, so large files stream a view at a
//! time too. Nothing links to GDAL: without the program, these formats report how to get it.
//! Layers mixing geometry types (KML often does) become one converted layer per type.

mod sequence;

pub use super::external::ReloadWorkspace;
use super::external::{self, TempFile, fnv1a, output, stamp, touch};
use crate::{DataError, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

/// File types read through GDAL. A File Geodatabase is a folder ending in `.gdb`.
/// (Not `.vrt`, which can point GDAL at any file on the machine, nor `.sqlite`, more often a plain
/// database than a spatial one.)
// KML, KMZ and GPX have built-in readers (`kml`, `gpx`), in the browser too.
// GML, MapInfo .mif, OSM PBF, TopoJSON and DXF have built-in readers too (`gml`, `mapinfo`, `osm`,
// `topojson`, `dxf`). DWG, AutoCAD's own format, is read by GDAL only (its CAD driver, when built
// in).
pub const EXTENSIONS: &[&str] = &crate::formats::ExtensionList::Gdal.extensions::<{ crate::formats::ExtensionList::Gdal.count() }>();

/// Most layers converted from one file.
const MAX_LAYERS: usize = 64;

/// Whether a file name is read through GDAL.
pub fn is_gdal_name(name: &str) -> bool {
    EXTENSIONS.contains(&extension(name).as_str())
}

fn extension(name: &str) -> String {
    let n = name.trim_end_matches(['/', '\\']);
    Path::new(n).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// The GDAL drivers that may open a file, by its type (`-if`). GDAL picks a driver from a file's
/// contents, so without them a VRT renamed `.tab` would open whatever files or addresses it names.
/// A driver GDAL wasn't built with is only warned about. Other types are refused (a project's
/// saved GDAL source could name any file).
fn drivers(src: &Path) -> Result<&'static [&'static str]> {
    Ok(match extension(&src.to_string_lossy()).as_str() {
        "dwg" => &["CAD", "DWG"],
        // GDAL would open the geodatabase's files, and wait on a named pipe among them (#4585).
        "gdb" => match crate::filegdb::special_file(src) {
            Some(why) => return Err(DataError::Format(why)),
            None => &["OpenFileGDB", "FileGDB"],
        },
        "tab" | "mif" => &["MapInfo File"],
        // A large OpenStreetMap extract is read through GDAL too (`.osm.pbf`).
        "osm" | "pbf" => &["OSM"],
        "geojsonl" | "geojsons" => &["GeoJSONSeq"],
        "gmt" => &["OGR_GMT"],
        // Read natively now, but a project saved when GDAL read them converts them again.
        "kml" | "kmz" => &["LIBKML", "KML"],
        "gpx" => &["GPX"],
        "dxf" => &["DXF"],
        // GDAL's GML driver fetches the schemas a file names; the built-in reader doesn't (a
        // project saved when GDAL read GML adds it again instead).
        "gml" => {
            return Err(DataError::Unsupported(format!("{}: GML is read without GDAL now: add the file again", src.display())));
        }
        // A test fixture: CSV can mix surfaces, curves and points in one layer, which none of the
        // types above can.
        #[cfg(test)]
        "csv" => &["CSV"],
        _ => return Err(DataError::Unsupported(format!("{}: not a file type read through GDAL", src.display()))),
    })
}

/// A GDAL program that may open its input with `drivers` only.
pub(crate) fn command(program: PathBuf, drivers: &[&str]) -> Command {
    let mut c = Command::new(program);
    for d in drivers {
        c.arg("-if").arg(d);
    }
    c
}

pub use super::Family;

/// A layer of a GDAL dataset, converted.
#[derive(Clone, Debug, PartialEq)]
pub struct Converted {
    /// The FlatGeobuf in the cache.
    pub path: PathBuf,
    /// The layer's name (with its geometry kind, when the layer mixed them).
    pub name: String,
    /// The layer in the source.
    pub layer: String,
    pub family: Option<Family>,
    /// GDAL couldn't reproject it (the file doesn't say its coordinate system): its coordinates
    /// are the file's own.
    pub unprojected: bool,
    /// Its coordinate system is one RustGIS can't read, so GDAL converted it to longitude/latitude
    /// (as every conversion did before layers kept their own system).
    pub in_lonlat: bool,
    /// What its features lost as they were converted, said again when the conversion is reused.
    pub lost: crate::loss::Notes,
}

/// A GDAL program (`ogr2ogr`, `ogrinfo`): from `RUSTGIS_GDAL_BIN` (a folder), else on the `PATH`.
pub fn program(name: &str) -> Option<PathBuf> {
    external::program("RUSTGIS_GDAL_BIN", name)
}

/// Whether GDAL's programs are installed.
pub fn available() -> bool {
    program("ogr2ogr").is_some() && program("ogrinfo").is_some()
}

/// Whether GDAL is installed and new enough (3.8 or later) to list and convert: an older one is
/// refused by every conversion.
pub fn usable() -> bool {
    available() && program("ogrinfo").is_some_and(|p| check_version(&p).is_ok())
}

/// Whether a test that needs GDAL runs: skipped without a [`usable`] GDAL, unless
/// `RUSTGIS_REQUIRE_GDAL` is set, when it fails on the `Err` instead.
pub fn test_runs() -> std::result::Result<bool, String> {
    external::test_runs("RUSTGIS_REQUIRE_GDAL", "GDAL 3.8 or later (ogr2ogr and ogrinfo)", usable())
}

fn missing() -> DataError {
    DataError::Unsupported(missing_text(crate::no_programs_here()))
}

/// Why a format read through GDAL can't be read: GDAL isn't installed, or (`here` names it) this
/// build runs no programs, where installing it wouldn't help.
fn missing_text(here: &str) -> String {
    if here.is_empty() {
        "this format needs GDAL: install it (ogr2ogr and ogrinfo on the PATH, or RUSTGIS_GDAL_BIN naming their folder) and add the file again"
            .into()
    } else {
        format!("this format is read through GDAL, a program {here} can't run: convert the file to a GeoPackage on a computer and add that")
    }
}

/// Where converted layers are kept: the platform's cache folder, or `RUSTGIS_GDAL_CACHE`.
pub fn cache_dir() -> Option<PathBuf> {
    external::cache_dir("RUSTGIS_GDAL_CACHE", "gdal")
}

/// A layer: its name, the one kind of geometry it holds (`None`: it mixes them), and its
/// feature count when GDAL knows it.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct LayerInfo {
    name: String,
    /// SQLite's geometry column name; unnamed OGR geometry fields are exposed as `geometry`.
    geometry_column: String,
    family: Option<Family>,
    count: Option<i64>,
    /// Whether the layer says its coordinate system.
    has_srs: bool,
    has_zm: bool,
    /// It has a field of GDAL's name for the types of its shapes ([`TYPE_FIELD`]), which hides them.
    hides_types: bool,
}

/// The full source signature guards against hash collisions; the version in the key lets a
/// later reader discard metadata whose meaning has changed. This is disposable cache data.
#[derive(serde::Serialize, serde::Deserialize)]
struct Listing {
    key: String,
    layers: Vec<LayerInfo>,
}

/// Reuses layer metadata under the conversion cache's path, size and modification-time rules,
/// including the source count needed to check cached FlatGeobufs. Missing or invalid metadata
/// is listed again. Explicit Reload bypasses this helper, and a cache write failure is harmless.
fn cached_list(dir: &Path, src: &Path) -> Result<Vec<LayerInfo>> {
    use std::io::{BufReader, Read};

    crate::provenance::path(src);
    let full = std::path::absolute(src).unwrap_or_else(|_| src.to_path_buf());
    drivers(&full)?;
    let signature = stamp(&full)?;
    let key = format!("GDAL listing v1\n{}\n{}\n{}", full.display(), signature.0, signature.1);
    let tag = format!("{:016x}", fnv1a(key.as_bytes()));
    let path = dir.join(format!("{tag}.layers"));
    // Bound reads of disposable metadata, including a damaged file that is unexpectedly large.
    if let Ok(file) = std::fs::File::open(&path)
        && let Ok(stored) = serde_json::from_reader::<_, Listing>(BufReader::new(file.take(4 * 1024 * 1024)))
        && stored.key == key
    {
        touch(&path);
        return Ok(stored.layers);
    }
    let layers = list(&full)?;
    // A listing made while the source changed must not vouch for either generation.
    if stamp(&full)? == signature && std::fs::create_dir_all(dir).is_ok() {
        external::prune(dir, ours, KEEP);
        if let Ok(mut tmp) = tempfile::Builder::new().prefix(&format!("{tag}.")).suffix(".tmp.layers").tempfile_in(dir)
            && serde_json::to_writer(tmp.as_file_mut(), &Listing { key, layers: layers.clone() }).is_ok()
        {
            let _ = tmp.persist(&path);
        }
    }
    Ok(layers)
}

/// GDAL before 3.8 ignores `ogrinfo -if` (and `ogr2ogr` refuses it), so it could open a file as
/// another format than its type's: it is refused.
fn check_version(ogrinfo: &Path) -> Result<()> {
    let mut c = Command::new(ogrinfo);
    c.arg("--version");
    let out = output(c, LIST_TIMEOUT, "GDAL")?;
    let text = String::from_utf8_lossy(&out.stdout);
    match version(&text) {
        Some(v) if v >= (3, 8) => Ok(()),
        _ => Err(DataError::Unsupported(format!(
            "GDAL 3.8 or later is needed (found: {})",
            text.lines().next().unwrap_or("no version").trim()
        ))),
    }
}

/// Keeps every version-probe I/O cause typed, including timeouts and output limits, with input context.
/// Cancellation passes through; other non-I/O refusals keep their historical Format text.
fn check_source_version(ogrinfo: &Path, src: &Path) -> Result<()> {
    check_version(ogrinfo).map_err(|e| match e {
        DataError::Io(cause) => DataError::Io(crate::error::io_with_context(cause, src.display())),
        DataError::Cancelled => DataError::Cancelled,
        other => DataError::Format(format!("{}: {other}", src.display())),
    })
}

/// GDAL's major and minor version, from `--version` (`GDAL 3.8.5, released 2024/04/02`).
pub(crate) fn version(text: &str) -> Option<(u32, u32)> {
    let v = text.trim().strip_prefix("GDAL ")?.split([',', ' ']).next()?;
    let mut parts = v.split('.');
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

/// The vector layers of a dataset, from `ogrinfo -json`.
fn list(src: &Path) -> Result<Vec<LayerInfo>> {
    crate::provenance::path(src);
    let src = std::path::absolute(src).unwrap_or_else(|_| src.to_path_buf());
    // A file or folder on this computer: GDAL would fetch a `/vsicurl/` address.
    std::fs::metadata(&src)?;
    // Its type first, so a type that isn't read through GDAL says so whether GDAL is installed or not.
    let drivers = drivers(&src)?;
    let ogrinfo = program("ogrinfo").ok_or_else(missing)?;
    check_source_version(&ogrinfo, &src)?;
    let mut c = command(ogrinfo, drivers);
    c.args(["-json", "-ro", "-so", "-nomd", "-noextent"]).arg(&src);
    let out = output(c, LIST_TIMEOUT, &format!("GDAL listing {}", src.display()))?;
    if !out.status.success() {
        return Err(DataError::Format(format!("GDAL: {}", String::from_utf8_lossy(&out.stderr).trim())));
    }
    let json: serde_json::Value = serde_json::from_slice(&out.stdout)
        .map_err(|e| DataError::Format(format!("GDAL: unreadable ogrinfo output ({e}); GDAL 3.8 or later is needed")))?;
    let layers = json.get("layers").and_then(|l| l.as_array());
    Ok(layers
        .into_iter()
        .flatten()
        .filter_map(|l| {
            let name = l.get("name")?.as_str()?.to_string();
            let geom = l.get("geometryFields").and_then(|g| g.as_array()).and_then(|g| g.first())?;
            let geometry = geom.get("type").and_then(|t| t.as_str()).unwrap_or("Geometry");
            let family = Family::of_ogr_type(geometry);
            let has_zm = geometry.ends_with(['Z', 'M']) || geometry.starts_with("3D ");
            let has_srs = geom.get("coordinateSystem").is_some_and(|c| !c.is_null());
            let geometry_column = geom.get("name").and_then(|n| n.as_str()).filter(|n| !n.is_empty()).unwrap_or("geometry").to_string();
            let count = l.get("featureCount").and_then(|c| c.as_i64());
            Some(LayerInfo { name, geometry_column, family, count, has_srs, has_zm, hides_types: hides_types(l) })
        })
        .collect())
}

/// The vector layers of a dataset, reusing metadata while its conversion signature is unchanged.
pub fn layers(src: &Path) -> Result<Vec<String>> {
    let all = match cache_dir() {
        Some(dir) => cached_list(&dir, src)?,
        None => list(src)?,
    };
    Ok(all.into_iter().take(MAX_LAYERS).map(|l| l.name).collect())
}

/// Converts the dataset's layers (or just `layer`) to FlatGeobufs, reusing earlier conversions of
/// the same file.
/// `crs` gives the coordinate system of a file that doesn't say (`EPSG:2263`; a DWG often doesn't).
/// GDAL overrides accept `AUTH:CODE`: at least two ASCII letters for the authority and an ASCII
/// alphanumeric code (also `.` and `_`), at most 64 bytes total; or the exact well-known geographic
/// names `WGS84`, `WGS72`, `NAD27`, `NAD83` (in any case, as GDAL reads them). Files, addresses, WKT and other aliases are refused.
/// Returns the converted layers and notices about layers or features left out, so a partial
/// result is never mistaken for the whole file. Feature losses compare the known source count
/// with the converted headers, including when reusing cached conversions.
pub fn convert(src: &Path, layer: Option<&str>, crs: Option<&str>) -> Result<(Vec<Converted>, Vec<String>)> {
    check_crs(crs)?;
    let dir = cache_dir().ok_or_else(|| DataError::Format("no cache folder for GDAL conversions".into()))?;
    convert_in(&dir, src, layer, crs)
}

fn check_crs(crs: Option<&str>) -> Result<()> {
    if let Some(c) = crs {
        let valid = ["WGS84", "WGS72", "NAD27", "NAD83"].iter().any(|name| c.eq_ignore_ascii_case(name))
            || (c.len() <= 64
                && c.split_once(':').is_some_and(|(authority, code)| {
                    authority.len() >= 2
                        && authority.bytes().all(|b| b.is_ascii_alphabetic())
                        && !code.is_empty()
                        && code.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_'))
                }));
        if !valid {
            return Err(DataError::Format(format!("crs '{c}': give a code such as EPSG:2263")));
        }
    }
    Ok(())
}

/// Converts selected layers, reporting failed layers and known feature-count shortfalls across
/// all their geometry families. Cache hits are checked too, without scanning converted features.
fn convert_in(dir: &Path, src: &Path, layer: Option<&str>, crs: Option<&str>) -> Result<(Vec<Converted>, Vec<String>)> {
    crate::provenance::path(src);
    check_crs(crs)?;
    if !available() {
        return Err(missing());
    }
    let all = cached_list(dir, src)?;
    let chosen: Vec<LayerInfo> = match layer {
        Some(l) => {
            all.iter().find(|x| x.name == l).or_else(|| all.iter().find(|x| x.name.eq_ignore_ascii_case(l))).cloned().into_iter().collect()
        }
        None => all.into_iter().take(MAX_LAYERS).filter(|x| x.count != Some(0)).collect(),
    };
    if chosen.is_empty() {
        return Err(DataError::Format(match layer {
            Some(l) => format!("no layer '{l}'"),
            None => "no layers with features".into(),
        }));
    }
    let mut out = Vec::new();
    let mut failed = Vec::new();
    let mut last = None;
    for l in chosen {
        let before = out.len();
        let mut errors = Vec::new();
        let families: Vec<Option<Family>> = if l.family.is_some() { vec![None] } else { Family::ALL.iter().copied().map(Some).collect() };
        for family in families {
            match convert_one_in(dir, src, &l, ConversionRequest { family, crs, fresh: false }) {
                Ok(Some(converted)) => out.push(Converted {
                    path: converted.path,
                    unprojected: converted.unprojected,
                    in_lonlat: converted.in_lonlat,
                    lost: converted.lost,
                    name: match family {
                        Some(f) => format!("{} ({})", l.name, f.label()),
                        None => l.name.clone(),
                    },
                    layer: l.name.clone(),
                    family,
                }),
                // A family the layer doesn't have.
                Ok(None) => {}
                // A layer (or a family filter the driver can't apply) that fails doesn't stop the
                // others; the file fails only if nothing converts.
                Err(e) => errors.push(e),
            }
        }
        // Count all converted families together: splitting a mixed layer isn't a loss. Read
        // only the headers, so checking a cache hit doesn't scan its features or date columns.
        // A layer with nothing converted and no error lost every feature (all empty polygons,
        // say); one that failed is said below, with why.
        if (out.len() > before || errors.is_empty())
            && let Some(expected) = l.count.and_then(|n| u64::try_from(n).ok()).filter(|n| *n > 0)
        {
            // A part whose header can't be read leaves the count unchecked, and says so.
            let count: std::result::Result<u64, DataError> = out
                .iter()
                .skip(before)
                .try_fold(0u64, |total, converted| Ok(total.saturating_add(super::fgb::header_feature_count(&converted.path)?)));
            match count {
                Ok(actual) if actual < expected => {
                    failed.push(format!("{}: GDAL conversion left out {} of {expected} source features", l.name, expected - actual));
                }
                Ok(_) => {}
                Err(e) => failed.push(format!("{}: couldn't check how many features GDAL's conversion kept ({e})", l.name)),
            }
        }
        // A layer none of whose parts converted is reported, with the first reason.
        if out.len() == before
            && let Some(e) = errors.into_iter().next()
        {
            failed.push(format!("{}: {e}", l.name));
            last = Some(e);
        }
    }
    if out.is_empty() {
        // Nothing converted and no error: what was left out says why (all of it empty polygons).
        return Err(last.unwrap_or_else(|| {
            DataError::Format(if failed.is_empty() { "GDAL found no features to read".into() } else { failed.join("; ") })
        }));
    }
    Ok((out, failed))
}

/// Converts one layer (or one geometry family of it) into the cache; `None` when it has no
/// features. The cache key covers the file's path, size and modification time.
/// CRS overrides follow the authority-code-only contract of [`convert`].
pub fn convert_one(src: &Path, layer: &str, family: Option<Family>, crs: Option<&str>) -> Result<Option<PathBuf>> {
    check_crs(crs)?;
    let dir = cache_dir().ok_or_else(|| DataError::Format("no cache folder for GDAL conversions".into()))?;
    // The layer's geometry kind and coordinate-system declaration, retained while the source
    // signature is unchanged. Match its name as `convert` does (exact spelling first, then
    // ignoring case), and convert under the listed spelling, so the two share a conversion.
    let all = cached_list(&dir, src)?;
    let info = all
        .iter()
        .find(|l| l.name == layer)
        .or_else(|| all.iter().find(|l| l.name.eq_ignore_ascii_case(layer)))
        .ok_or_else(|| DataError::Format(format!("no layer '{layer}'")))?;
    Ok(convert_one_in(&dir, src, info, ConversionRequest { family, crs, fresh: false })?.map(|c| c.path))
}

/// A freshly converted candidate and diagnostics from reading its original source.
#[derive(Debug)]
pub struct FreshConverted {
    pub path: PathBuf,
    pub notes: crate::loss::Notes,
    /// A successful read confirmed that this declared layer contains no features.
    pub empty: bool,
    /// Private conversion files, retained by the concrete reader after opening.
    pub workspace: std::sync::Arc<ReloadWorkspace>,
}

#[derive(Debug)]
struct Conversion {
    path: PathBuf,
    unprojected: bool,
    in_lonlat: bool,
    notes: crate::loss::Notes,
    /// [`Converted::lost`]
    lost: crate::loss::Notes,
    empty: bool,
}

/// Converts only the selected layer afresh, without reusing or replacing a retained conversion.
/// A declared empty layer is valid; a missing layer or incompatible declared family is not.
/// Successful GDAL diagnostics are returned too, including features skipped by the driver.
/// CRS overrides follow the authority-code-only contract of [`convert`].
pub fn convert_one_fresh(src: &Path, layer: &str, family: Option<Family>, crs: Option<&str>) -> Result<FreshConverted> {
    check_crs(crs)?;
    let dir = cache_dir().ok_or_else(|| DataError::Format("no cache folder for GDAL conversions".into()))?;
    convert_one_fresh_in(&dir, src, layer, family, crs)
}

fn convert_one_fresh_in(dir: &Path, src: &Path, layer: &str, family: Option<Family>, crs: Option<&str>) -> Result<FreshConverted> {
    check_crs(crs)?;
    let workspace = external::reload_workspace(dir)?;
    let all = list(src)?;
    let info = all
        .iter()
        .find(|l| l.name == layer)
        .or_else(|| all.iter().find(|l| l.name.eq_ignore_ascii_case(layer)))
        .ok_or_else(|| DataError::Format(format!("no layer '{layer}'")))?;
    if let (Some(wanted), Some(actual)) = (family, info.family)
        && wanted != actual
    {
        return Err(DataError::Format(format!("layer '{layer}' declares {}, not {}", actual.label(), wanted.label())));
    }
    let mut converted = convert_one_in(workspace.path(), src, info, ConversionRequest { family, crs, fresh: true })?
        .ok_or_else(|| DataError::Format(format!("layer '{layer}' has no compatible declared geometry")))?;
    if converted.unprojected {
        converted.notes.push(
            crate::loss::Note::loss(
                crate::loss::LossCode::AssumedCrs,
                format!("GDAL: '{layer}' has no declared coordinate system; its coordinates were left unprojected"),
            )
            .with_tally(crate::loss::Tally::new(crate::loss::Finder::Gdal, crate::loss::Counted::NoDeclaredCrs, Some(1))),
        );
    }
    if converted.in_lonlat {
        converted.notes.push(in_lonlat_note(layer));
    }
    // A repair/reload reports the same conversion loss as Add. For a mixed layer, compare
    // only the selected family; the other families have their own counted notice.
    let expected = match family {
        Some(family) => count_geometry_filter(src, &info.name, family.filter()).map(Some),
        None => Ok(info.count.and_then(|n| u64::try_from(n).ok())),
    };
    match expected.and_then(|expected| super::fgb::header_feature_count(&converted.path).map(|actual| (expected, actual))) {
        Ok((expected, actual)) => {
            if let Some(note) = conversion_count_note(&info.name, expected, actual, !converted.empty) {
                converted.notes.push(note);
            }
        }
        Err(error) => converted.notes.push(format!("{}: couldn't check how many features GDAL's conversion kept ({error})", info.name)),
    }
    converted.notes.extend(converted.lost);
    Ok(FreshConverted { path: converted.path, notes: converted.notes, empty: converted.empty, workspace })
}

/// A counted loss, or an honest diagnostic when a nonempty replacement's source count is unknown.
fn conversion_count_note(layer: &str, expected: Option<u64>, actual: u64, nonempty: bool) -> Option<crate::loss::Note> {
    match expected {
        Some(expected) if actual < expected => Some(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedFeature,
            format!("{layer}: GDAL conversion left out {} of {expected} source features", expected - actual),
        )),
        // Only a possible loss: said without a code.
        None if nonempty => Some(crate::loss::Note::plain(format!(
            "{layer}: couldn't check how many source features GDAL's conversion kept because the source count is unknown; features may have been left out"
        ))),
        _ => None,
    }
}

struct ConversionRequest<'a> {
    family: Option<Family>,
    crs: Option<&'a str>,
    fresh: bool,
}

/// The heights and measures of a layer's features (or one family's), which say how they are
/// converted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dims {
    /// The same in every feature: a FlatGeobuf says once whether its features have them, and GDAL
    /// writes one to match.
    Every { z: bool, m: bool },
    /// Some features have heights or measures and others don't, some are of a type GDAL makes plain
    /// ([`MADE_PLAIN`]), or it couldn't tell. It writes 0 in a FlatGeobuf for one that has none, so
    /// it writes a GeoPackage, whose features each say their own, and RustGIS writes the FlatGeobuf
    /// from it ([`from_geopackage`]).
    Own {
        /// Some shapes have heights on only some of their vertices: GDAL reads a copy of the file with
        /// a mark on the others ([`sequence`]).
        marked: bool,
    },
}

impl Dims {
    const FLAT: Dims = Dims::Every { z: false, m: false };
}

/// FlatGeobuf's GDAL writer rejects OGR list field types (`ICreateFeature` fails for
/// `OFTStringList`, `OFTIntegerList`, `OFTInteger64List` and `OFTRealList`), which drops every
/// feature carrying a list property under `-skipfailures` (#5511). Map them to JSON text, as
/// GDAL already emits for nested objects and mixed arrays (supported since GDAL 3.5; RustGIS
/// requires 3.8+).
const LIST_FIELDS_AS_JSON: &str = "StringList=String(JSON),IntegerList=String(JSON),Integer64List=String(JSON),RealList=String(JSON)";

/// The cache key for one converted layer. Earlier conversions without `lists as json` dropped
/// features carrying OGR list properties, so they are rebuilt instead of reused (#5511), and those
/// without `heights` dropped heights and measures (#726).
fn conversion_key(full: &Path, layer: &str, family: Option<Family>, crs: Option<&str>, nlt: &str, len: u64, modified: u128) -> String {
    format!(
        "{}\n{layer}\n{:?}\n{:?}\n{nlt}\n{len}\n{modified}\nown system\nlists as json\nheights",
        full.display(),
        family.map(Family::label),
        crs
    )
}

#[expect(clippy::too_many_arguments, reason = "internal helper mirrors ogr2ogr invocation inputs for unit testing")]
fn convert_command(
    ogr2ogr: PathBuf,
    drivers: &[&str],
    src: &Path,
    out: &Path,
    layer: &str,
    nlt: &str,
    dims: Dims,
    family: Option<Family>,
    crs: Option<&str>,
    to_lonlat: bool,
    fresh: bool,
) -> Command {
    let mut c = command(ogr2ogr, drivers);
    match dims {
        Dims::Every { z, m } => {
            c.args(["-f", "FlatGeobuf", "-nlt"]);
            match (z, m) {
                (false, false) => c.args([nlt, "-dim", "XY"]),
                (true, false) => c.arg(format!("{nlt}Z")),
                (false, true) => c.arg(format!("{nlt}M")),
                (true, true) => c.arg(format!("{nlt}ZM")),
            };
            c.args(["-lco", "SPATIAL_INDEX=YES"]);
        }
        // A type named here would give every feature its dimensions, and promoting to multipart ones
        // writes 0 for the heights of triangles and curved polygons. The columns GDAL adds have names
        // no field has ([`own_column`]), so each field stays one.
        Dims::Own { .. } => {
            c.args(["-f", "GPKG", "-nlt", "CONVERT_TO_LINEAR", "-lco", "SPATIAL_INDEX=NO"]);
            c.args(["-lco", &format!("FID={}", own_column(out, "fid"))]);
            c.args(["-lco", &format!("GEOMETRY_NAME={}", own_column(out, "geometry"))]);
        }
    }
    c.args(["-mapFieldType", LIST_FIELDS_AS_JSON]);
    // Fresh replacements must fail rather than install a partial conversion.
    if !fresh {
        c.arg("-skipfailures");
    }
    // The system given is assigned when kept, and converted from when not.
    match (crs, to_lonlat) {
        (Some(crs), false) => {
            c.args(["-a_srs", crs]);
        }
        (Some(crs), true) => {
            c.args(["-s_srs", crs, "-t_srs", "EPSG:4326"]);
        }
        (None, true) => {
            c.args(["-t_srs", "EPSG:4326"]);
        }
        (None, false) => {}
    }
    if matches!(dims, Dims::Own { .. }) {
        // GDAL's own SQL keeps the fields' types.
        let of_family = family.map_or_else(String::new, |f| format!(" WHERE {}", f.filter()));
        c.args([
            "-dialect",
            "OGRSQL",
            "-sql",
            &format!("SELECT *, OGR_GEOMETRY AS {} FROM {}{of_family}", own_column(out, "kind"), ogrsql_name(layer)),
        ]);
        c.arg(out).arg(src);
        return c;
    }
    if let Some(f) = family {
        c.args(["-where", f.filter()]);
    }
    c.arg(out).arg(src).arg(layer);
    c
}

/// A column GDAL adds to the GeoPackage at `out` for [`from_geopackage`], never in a conversion:
/// `kind` is each feature's own type. It has the file's tag in its name, a hash of the source's path,
/// size and time among others, so none of the source's own fields has it.
fn own_column(out: &Path, what: &str) -> String {
    let file = out.file_name().and_then(|f| f.to_str()).unwrap_or_default();
    format!("rustgis_{}_{what}", file.split('.').next().unwrap_or_default())
}

/// GDAL's name for a feature's own type in SQL, unless the layer has a field of that name.
const TYPE_FIELD: &str = "OGR_GEOMETRY";

/// Whether the `layer` ogrinfo describes has a field that hides its shapes' types.
fn hides_types(layer: &serde_json::Value) -> bool {
    let named = |f: &serde_json::Value| f.get("name").and_then(|n| n.as_str()).is_some_and(|n| n.eq_ignore_ascii_case(TYPE_FIELD));
    layer.get("fields").and_then(|fields| fields.as_array()).is_some_and(|fields| fields.iter().any(named))
}

/// The types GDAL converts to plain lines and polygons, and the collections that may hold them.
const MADE_PLAIN: &str = "OGR_GEOMETRY IN ('GEOMETRYCOLLECTION', 'CIRCULARSTRING', 'COMPOUNDCURVE', 'MULTICURVE', 'CURVEPOLYGON', 'MULTISURFACE', 'TRIANGLE', 'TIN', 'POLYHEDRALSURFACE')";

/// Those of the collections that hold curves.
const WITH_CURVES: &str = "OGR_GEOM_WKT LIKE '%CIRCULARSTRING%' OR OGR_GEOM_WKT LIKE '%CURVE%' OR OGR_GEOM_WKT LIKE '%MULTISURFACE%'";

/// A layer's name in GDAL's own SQL.
fn ogrsql_name(layer: &str) -> String {
    format!("\"{}\"", layer.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Writes the features of the GeoPackage GDAL wrote at `from` ([`Dims::Own`]) as an indexed
/// FlatGeobuf at `to`, a chunk at a time, in the system it says: NaN where a vertex has no height or
/// measure and others do. Only those of `family`, when it is given: a collection of points is asked
/// for with the polygons ([`Family::filter`]), and left out as GDAL leaves it out. `curves` is whether
/// the source's format has any, and `marked` whether it was given marks ([`sequence`]). What the
/// features lost is returned.
fn from_geopackage(from: &Path, to: &Path, family: Option<Family>, curves: bool, marked: bool) -> Result<crate::loss::Notes> {
    use super::FeatureSource;
    use crate::loss::{Counted, Finder, LossCode, Note, Tally};
    crate::provenance::without(|| {
        let source = super::gpkg::GpkgSource::open(from, None)?;
        let info = source.info();
        let kind_column = own_column(from, "kind");
        let kind = info.fields.iter().position(|f| f.name == kind_column);
        let mut fields = info.fields.clone();
        if let Some(kind) = kind {
            fields.remove(kind);
        }
        let of = family.map(|f| match f {
            Family::Points => crate::GeometryType::Point,
            Family::Lines => crate::GeometryType::Polyline,
            Family::Polygons => crate::GeometryType::Polygon,
        });
        let mut layer = crate::Dataset::new(info.name.clone(), of.unwrap_or(info.geometry_type), fields);
        layer.crs_block = info.crs_block.clone();
        let crs = crate::file_crs::FileCrs::of(&layer, source.coord_crs());
        let mut out = std::io::BufWriter::new(Cancellable(std::fs::File::create(to)?));
        // Its own field of that name is what GDAL gave as each feature's type.
        let told = !layer.fields.iter().any(|f| f.name.eq_ignore_ascii_case(TYPE_FIELD));
        let (mut made_up, mut lost) = (0u64, crate::loss::Notes::new());
        let written = super::fgb::write_features(&layer.name, layer.geometry_type, &layer.fields, crs, &mut out, &mut |add| {
            // The writer may ask for the features again.
            made_up = 0;
            let read = source.visit_chunks(None, CHUNK, &mut |mut rows| {
                rows.retain(|row| row.geometry.as_ref().is_none_or(|g| of.is_none_or(|of| g.kind() == of)));
                for row in &mut rows {
                    if let Some(kind) = kind {
                        let kind = if kind < row.attrs.len() { row.attrs.remove(kind) } else { crate::Value::Null };
                        made_up += u64::from(curves && take_made_up(row, &kind, told)?);
                    }
                    if marked {
                        take_marks(row)?;
                    }
                }
                add(&rows)
            })?;
            // The columns the GeoPackage's reader left out aren't in the FlatGeobuf to be said there.
            let columns = info.notes.iter().filter(|n| n.loss == Some(LossCode::DroppedColumn)).cloned();
            lost = columns.collect();
            lost.extend(read.notes);
            Ok(())
        });
        // A Cancel the writer was stopped by, rather than the error it made of it.
        crate::progress::check()?;
        written?;
        std::io::Write::flush(&mut out)?;
        if made_up > 0 {
            let counted = if told { Counted::CurveZm } else { Counted::HiddenCurveZm };
            lost.push(Note::tallied(Some(LossCode::DroppedZm), Tally::new(Finder::Gdal, counted, Some(made_up))));
        }
        Ok(lost)
    })
}

/// A file whose writes stop at Cancel: the FlatGeobuf writer copies every feature as it finishes,
/// without a check of its own.
struct Cancellable(std::fs::File);

impl std::io::Write for Cancellable {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        crate::progress::check().map_err(std::io::Error::other)?;
        self.0.write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

/// Takes the marks of missing heights ([`sequence::MISSING`]) off `row`.
fn take_marks(row: &mut crate::Feature) -> Result<()> {
    let Some(zm) = row.zm() else { return Ok(()) };
    let Some(z) = zm.z().filter(|z| z.contains(&sequence::MISSING)) else { return Ok(()) };
    let no_memory = |_| crate::wkb::no_memory_for_zm();
    let copy = |values: &[f64]| -> Result<Vec<f64>> {
        let mut list = Vec::new();
        list.try_reserve_exact(values.len()).map_err(no_memory)?;
        list.extend_from_slice(values);
        Ok(list)
    };
    let mut heights = copy(z)?;
    heights.iter_mut().filter(|z| **z == sequence::MISSING).for_each(|z| *z = f64::NAN);
    let heights = heights.iter().any(|z| !z.is_nan()).then_some(heights);
    let measures = zm.m().map(copy).transpose()?;
    let Some(geometry) = row.geometry.take() else { return Ok(()) };
    let shape = match crate::Zm::new(heights, measures) {
        Ok(zm) => crate::Shape::try_with_zm(geometry, zm).map_err(no_memory)?,
        Err(_) => Some(crate::Shape::flat(geometry)),
    };
    row.set_shape(shape);
    Ok(())
}

/// Takes off `row`, a shape of GDAL's type `kind`, the heights or measures GDAL made up straightening its
/// curves, whether there were any. It leaves the measures along an arc unset, so they are 0 or any
/// other number (GDAL 3.10) and nothing tells them from the others of the shape: all of its measures
/// go. The heights along an arc are right, but a MULTISURFACE can get 0 for all of its own. Any line
/// or polygon may be one where the types aren't `told`.
fn take_made_up(row: &mut crate::Feature, kind: &crate::Value, told: bool) -> Result<bool> {
    if row.geometry.as_ref().is_none_or(|g| g.kind() == crate::GeometryType::Point) {
        return Ok(false);
    }
    let kind = if let crate::Value::Text(kind) = kind { kind.as_ref() } else { "" };
    let surfaces = match kind {
        _ if !told => true,
        "MULTISURFACE" => true,
        "CURVEPOLYGON" | "CIRCULARSTRING" | "COMPOUNDCURVE" | "MULTICURVE" => false,
        _ => return Ok(false),
    };
    let Some(zm) = row.zm() else { return Ok(false) };
    let flat = surfaces && zm.z().is_some_and(|z| z.iter().all(|z| *z == 0.0));
    if !flat && zm.m().is_none() {
        return Ok(false);
    }
    let no_memory = |_| crate::wkb::no_memory_for_zm();
    let mut heights = Vec::new();
    if let Some(z) = zm.z().filter(|_| !flat) {
        heights.try_reserve_exact(z.len()).map_err(no_memory)?;
        heights.extend_from_slice(z);
    }
    let Some(geometry) = row.geometry.take() else { return Ok(false) };
    let shape = match crate::Zm::new((!heights.is_empty()).then_some(heights), None) {
        Ok(zm) => crate::Shape::try_with_zm(geometry, zm).map_err(no_memory)?,
        Err(_) => Some(crate::Shape::flat(geometry)),
    };
    row.set_shape(shape);
    Ok(true)
}

/// What a conversion lost, as the end of its key file: a line of JSON, each note's code, its words and
/// what it counts. It is there when nothing was lost too, so a file cut short isn't taken for that.
fn lost_line(lost: &crate::loss::Notes) -> String {
    let tally = |n: &crate::loss::Note| {
        let t = n.tally.as_ref()?;
        // One that isn't in the list has no place in it, so the layer is converted again.
        let at = KEPT_COUNTS.iter().position(|(by, counted)| (by, counted) == (&t.by, &t.counted));
        Some((at.unwrap_or(usize::MAX), t.count))
    };
    let notes: Vec<_> = lost.iter().map(|n| (n.loss.map(|code| code.spec().id), n.text.as_str(), tally(n))).collect();
    format!("{LOST}{}", serde_json::json!(notes))
}

/// Reads [`lost_line`]; `None` when it isn't one, so the layer is converted again.
fn read_lost(line: &str) -> Option<crate::loss::Notes> {
    use crate::loss::{LossCode, Note, Tally};
    type Kept = (Option<String>, String, Option<(usize, Option<u64>)>);
    let notes: Vec<Kept> = serde_json::from_str(line).ok()?;
    let note = |(code, text, tally): Kept| {
        let code = match code {
            Some(code) => Some(LossCode::from_id(&code)?),
            None => None,
        };
        Some(match tally {
            Some((at, count)) => {
                let (by, counted) = KEPT_COUNTS.get(at)?.clone();
                Note::tallied(code, Tally::new(by, counted, count))
            }
            None => match code {
                Some(code) => Note::loss(code, text),
                None => Note::plain(text),
            },
        })
    };
    notes.into_iter().map(note).collect()
}

/// What [`lost_line`] counts, by its place here: add to the end.
const KEPT_COUNTS: [(crate::loss::Finder, crate::loss::Counted); 4] = [
    (crate::loss::Finder::Gdal, crate::loss::Counted::CurveZm),
    (crate::loss::Finder::Gdal, crate::loss::Counted::CollectionZm),
    (crate::loss::Finder::Rustgis, crate::loss::Counted::InfiniteZm),
    (crate::loss::Finder::Gdal, crate::loss::Counted::HiddenCurveZm),
];

const LOST: &str = "\nlost ";

/// The feature storage [`from_geopackage`] holds at a time.
const CHUNK: usize = 16 << 20;

/// The conversion and whether it is unprojected (see [`Converted::unprojected`]).
///
/// - `family` picks one kind of geometry out of a layer that mixes them; the layer's own is taken
///   when it holds one. Either converts curves and surfaces (an Esri multipatch is a TIN or
///   a polyhedral surface) to plain lines and polygons, which the FlatGeobuf reader takes.
/// - A layer that doesn't give its coordinate system (and has no `crs` given) is taken as it is,
///   unprojected.
fn convert_one_in(dir: &Path, src: &Path, info: &LayerInfo, request: ConversionRequest<'_>) -> Result<Option<Conversion>> {
    let ConversionRequest { family, crs, fresh } = request;
    let (layer, kind, has_srs) = (info.name.as_str(), info.family, info.has_srs);
    check_crs(crs)?;
    // A name GDAL would take for an option (a file can name its own layers).
    if layer.starts_with('-') {
        return Err(DataError::Format(format!("layer '{layer}': a name starting with '-' isn't read")));
    }
    let ogr2ogr = program("ogr2ogr").ok_or_else(missing)?;
    std::fs::create_dir_all(dir)?;
    if !fresh {
        external::prune(dir, ours, KEEP);
    }
    let full = std::path::absolute(src).unwrap_or_else(|_| src.to_path_buf());
    let (len, modified) = stamp(&full)?;
    // The cache key, spelled out: kept beside the conversion and checked, so a hash collision
    // can't hand back another file's layer.
    let nlt = family.or(kind).map_or("PROMOTE_TO_MULTI", Family::ogr_type);
    // The type is part of the key: conversions made before surfaces were kept are made again.
    // Kept in its own system since #2032: a conversion made before, in longitude/latitude, isn't
    // reused as one in its own. List fields are mapped to JSON text since #5511.
    let key = conversion_key(&full, layer, family, crs, nlt, len, modified);
    // Fresh replacements have their own private directory, so retained readers never share a
    // file with a later conversion, even when its source's signature hasn't changed.
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tag = format!("{:016x}", fnv1a(key.as_bytes()));
    let out = dir.join(format!("{tag}.fgb"));
    let empty = dir.join(format!("{tag}.empty"));
    let keyfile = dir.join(format!("{tag}.key"));
    // The key file holds the key, then whether the conversion is unprojected and what it lost: one
    // file, so they can't disagree.
    const UNPROJECTED: &str = "\nunprojected";
    const IN_LONLAT: &str = "\nin longitude/latitude";
    let stored = std::fs::read_to_string(&keyfile).unwrap_or_default();
    let rest = stored.strip_prefix(&key).unwrap_or("\n");
    let (flag, was_lost) = rest.split_once(LOST).map_or((rest, None), |(flag, line)| (flag, read_lost(line)));
    let same = was_lost.is_some() && ["", UNPROJECTED, IN_LONLAT].contains(&flag);
    let (was_unprojected, was_in_lonlat) = (flag == UNPROJECTED, flag == IN_LONLAT);
    // A hit is touched, so pruning removes what isn't used rather than what is old.
    if !fresh && same && empty.exists() {
        touch(&empty);
        touch(&keyfile);
        return Ok(None);
    }
    if !fresh && same && out.metadata().is_ok_and(|m| m.len() > 0) {
        touch(&out);
        touch(&keyfile);
        return Ok(Some(Conversion {
            path: out,
            unprojected: was_unprojected,
            in_lonlat: was_in_lonlat,
            notes: crate::loss::Notes::new(),
            lost: was_lost.unwrap_or_default(),
            empty: false,
        }));
    }
    // Unique to this conversion, even with others of the same layer running in this process.
    let tmp = dir.join(format!("{tag}.{}{n:04}.tmp.fgb", std::process::id()));
    let own = dir.join(format!("{tag}.{}{n:04}.tmp.gpkg", std::process::id()));
    let _own_guard = TempFile(Some(own.clone()));
    // Kept in its own coordinate system, or the one given, which the FlatGeobuf says; one RustGIS
    // can't read is converted to WGS 84 instead, as before. A layer with neither is taken as it
    // is.
    let unprojected = crs.is_none() && !has_srs;
    let drivers = drivers(&full)?;
    let (dims, mut lost) = dims(&full, info, family)?;
    // In a folder of its own: GDAL names the layer after the file.
    let marked = match dims {
        Dims::Own { marked: true } => {
            let folder = external::reload_workspace(dir)?;
            let copy = folder.path().join(full.file_name().unwrap_or_default());
            sequence::copy_with_missing_heights(&full, &copy)?;
            // The copy, as GDAL's answers before it, must be of the file the key names.
            if stamp(&full)? != (len, modified) {
                return Err(DataError::Format(format!("GDAL: '{layer}': the file changed while it was read; add it again")));
            }
            Some((folder, copy))
        }
        _ => None,
    };
    let input = marked.as_ref().map_or(full.as_path(), |(_, copy)| copy);
    let run = |dims: Dims, to: &Path, to_lonlat: bool, one: bool| -> std::io::Result<std::process::Output> {
        // Where the types are hidden, GDAL can't pick a family's features: [`from_geopackage`] does.
        let family = family.filter(|_| !info.hides_types);
        // A probe keeps nothing, so one that can't write the first feature goes on to the next.
        let mut c = convert_command(ogr2ogr.clone(), drivers, input, to, layer, nlt, dims, family, crs, to_lonlat, fresh && !one);
        if one {
            c.args(["-limit", "1"]);
        }
        output(c, CONVERT_TIMEOUT, &format!("GDAL conversion of {}, layer '{layer}'", full.display()))
    };
    // The temp file goes whatever happens, unless it becomes the conversion.
    let mut tmp_guard = TempFile(Some(tmp.clone()));
    // One feature is enough to see how RustGIS reads the system a FlatGeobuf says.
    let mut res = match dims {
        Dims::Every { .. } => run(dims, &tmp, false, false)?,
        Dims::Own { .. } => run(Dims::FLAT, &tmp, false, true)?,
    };
    let (mut in_lonlat, mut to_lonlat) = (false, false);
    if res.status.success() && !unprojected && tmp.exists() {
        let placement = placement(&tmp);
        // Another body's system RustGIS refuses can't go to WGS 84 either (GDAL won't convert
        // between bodies): refused, saying why, rather than left out as empty.
        if let Placement::Refused(why) = &placement {
            return Err(DataError::Format(format!("GDAL: '{layer}': {why}")));
        }
        // Longitude/latitude under another name says what heights are measured from.
        let own_system = placement == Placement::Own || (placement == Placement::LonLat && dims != Dims::FLAT);
        if !own_system {
            in_lonlat = placement == Placement::Unreadable;
            if !matches!(dims, Dims::Own { .. }) {
                crate::progress::check()?;
                // GDAL can't write over a FlatGeobuf: the first conversion goes first.
                std::fs::remove_file(&tmp)?;
                res = run(dims, &tmp, true, false)?;
            }
        }
        to_lonlat = !own_system;
    }
    if let Dims::Own { marked } = dims
        && res.status.success()
        && tmp.exists()
    {
        crate::progress::check()?;
        std::fs::remove_file(&tmp)?;
        res = run(dims, &own, to_lonlat, false)?;
        if res.status.success() {
            crate::progress::check()?;
            lost = from_geopackage(&own, &tmp, family.or(info.family), !is_sequence(drivers), marked)?;
        }
    }
    if !res.status.success() {
        let text = String::from_utf8_lossy(&res.stderr);
        // The ERROR lines say what went wrong (the rest is the usage text); else the first line.
        let mut msg: Vec<&str> = text.lines().filter(|l| l.contains("ERROR")).take(3).collect();
        if msg.is_empty() {
            msg = text.lines().filter(|l| !l.trim().is_empty()).take(1).collect();
        }
        let msg = if msg.is_empty() { format!("ogr2ogr failed ({})", res.status) } else { msg.join(" ") };
        return Err(DataError::Format(format!("GDAL: {msg}")));
    }
    // Whether it holds anything: a feature read, not the header's count (which FlatGeobuf may leave
    // out, as 0). A filter matching nothing leaves no file at all.
    let any = crate::provenance::without(|| {
        if fresh {
            // A read failure is not an empty dataset. Never install a corrupt or partially readable
            // conversion as a successful replacement.
            let source = super::open_path(&tmp, None)?;
            Ok::<_, DataError>(!source.read(&super::Request { extent: None, limit: 1, own: None })?.features.is_empty())
        } else {
            Ok(tmp.exists()
                && super::open_path(&tmp, None)
                    .ok()
                    .is_some_and(|s| s.read(&super::Request { extent: None, limit: 1, own: None }).is_ok_and(|b| !b.features.is_empty())))
        }
    })?;
    // The entry is replaced in an order that never leaves it naming a missing file: the new state
    // first, then the key that vouches for it.
    let _ = std::fs::remove_file(&keyfile);
    if !any && !(fresh && family.or(kind).is_some()) {
        // An empty family is remembered, so the file isn't converted again for it.
        std::fs::write(&empty, b"")?;
        let _ = std::fs::remove_file(&out);
        std::fs::write(&keyfile, format!("{key}{}", lost_line(&lost)))?;
        return Ok(None);
    }
    // A rename replaces the old conversion in one step (Windows needs it gone first).
    #[cfg(windows)]
    let _ = std::fs::remove_file(&out);
    std::fs::rename(&tmp, &out)?;
    tmp_guard.0 = None;
    let _ = std::fs::remove_file(&empty);
    let flag = if unprojected {
        UNPROJECTED
    } else if in_lonlat {
        IN_LONLAT
    } else {
        ""
    };
    std::fs::write(&keyfile, format!("{key}{flag}{}", lost_line(&lost)))?;
    let notes = if fresh {
        let mut counts = std::collections::BTreeMap::<String, u64>::new();
        for line in String::from_utf8_lossy(&res.stderr).lines().map(str::trim).filter(|line| !line.is_empty()) {
            let count = counts.entry(line.to_string()).or_default();
            *count = count.saturating_add(1);
        }
        let mut notes: crate::loss::Notes = counts.into_iter().map(|(line, count)| gdal_warning(line, count)).collect();
        // A layer declaring one geometry type holds no other; only a mixed layer is counted. A
        // count that fails doesn't undo a good conversion: the possible loss is said instead.
        if let Some(family) = family.filter(|_| kind.is_none()) {
            match count_other_families(&full, layer, family) {
                Ok(0) => {}
                Ok(other) => notes.push(crate::loss::Note::tallied(
                    Some(crate::loss::LossCode::DroppedFeature),
                    crate::loss::Tally::new(crate::loss::Finder::Gdal, crate::loss::Counted::OtherGeometryType, Some(other)),
                )),
                Err(_) => notes.push(crate::loss::Note::tallied(
                    None,
                    crate::loss::Tally::new(crate::loss::Finder::Gdal, crate::loss::Counted::OtherGeometryType, None),
                )),
            }
        }
        notes
    } else {
        crate::loss::Notes::new()
    };
    Ok(Some(Conversion { path: out, unprojected, in_lonlat, notes, lost, empty: !any }))
}

/// How RustGIS reads a FlatGeobuf GDAL wrote in the source's own system.
#[derive(Clone, Debug, PartialEq)]
enum Placement {
    /// In that system, which it reads and converts itself (WGS 84 longitude/latitude among them).
    Own,
    /// A geographic system that places coordinates as WGS 84 longitude/latitude does under
    /// another name: written in EPSG:4326, as before, unless it has heights to say it for.
    LonLat,
    /// A system it can't read, which it would take for longitude/latitude: converted to it.
    Unreadable,
    /// Another body's system it refuses, and why: not converted at all.
    Refused(String),
}

/// How RustGIS reads `fgb` ([`Placement`]), from its header alone. One it reads as
/// longitude/latitude must say WGS 84 (by code or definition), and is kept as GDAL wrote it; one
/// that doesn't would have its coordinates taken for degrees. One whose header can't be read is
/// converted as before.
fn placement(fgb: &Path) -> Placement {
    use crate::raster::Crs;
    crate::provenance::without(|| {
        // A header that can't be read says nothing of the system: converted as before, unsaid. A
        // system it says that RustGIS refuses can't be read, and is said.
        let crs = match super::fgb::header_coord_crs(fgb) {
            Err(_) => return Placement::LonLat,
            Ok(Err(e)) => return Placement::Refused(e.to_string()),
            Ok(Ok(crs)) => crs,
        };
        if crs == Crs::LonLat {
            return if super::fgb::header_says_wgs84(fgb) { Placement::Own } else { Placement::Unreadable };
        }
        // Longitude/latitude by another name: the same places, to a nanodegree.
        let same = crs.is_geographic()
            && crs.to(Crs::LonLat).is_ok_and(|t| {
                [(12.0, 48.0), (-120.5, -33.25), (179.0, 80.0), (0.0, 0.0)]
                    .into_iter()
                    .all(|(x, y)| t.point(rustgis_geom::Coord::new(x, y)).is_some_and(|c| (c.x - x).abs() < 1e-9 && (c.y - y).abs() < 1e-9))
            });
        if same { Placement::LonLat } else { Placement::Own }
    })
}

/// A warning GDAL gave `count` times while converting, in its words. Its integer overflows,
/// whatever the value, are counted as one kind, so several layers' are said once.
fn gdal_warning(line: String, count: u64) -> crate::loss::Note {
    use crate::loss::{Counted, Finder, Note, Tally};
    let text = format!("GDAL: {line} ({count} occurrence(s))");
    let counted = if line.to_ascii_lowercase().contains("integer overflow") { Counted::IntegerOverflow } else { Counted::Warning(line) };
    Note::plain(text).with_tally(Tally::new(Finder::Gdal, counted, Some(count)))
}

/// The notice for a layer converted to longitude/latitude because its system can't be read.
pub fn in_lonlat_note(layer: &str) -> String {
    in_lonlat_notes(&[layer])
}

/// One notice for the layers of a file converted to longitude/latitude because their systems
/// can't be read: their count, and their names (the first ten).
pub fn in_lonlat_notes(layers: &[&str]) -> String {
    match layers {
        [one] => format!("GDAL: '{one}': RustGIS can't read its coordinate system, so GDAL converted it to longitude/latitude (WGS 84)"),
        _ => {
            let mut named: Vec<String> = layers.iter().take(10).map(|l| format!("'{l}'")).collect();
            if layers.len() > 10 {
                named.push(format!("{} more", layers.len() - 10));
            }
            format!(
                "GDAL: {} layers ({}): RustGIS can't read their coordinate systems, so GDAL converted them to longitude/latitude (WGS 84)",
                layers.len(),
                named.join(", ")
            )
        }
    }
}

/// Count only the other supported geometry families, not geometry-less rows. Reuse exactly the
/// filters used for conversion, so curves, surfaces and collections have the same classification.
fn count_other_families(src: &Path, layer: &str, selected: Family) -> Result<u64> {
    let (first, second) = match selected {
        Family::Points => (Family::Lines, Family::Polygons),
        Family::Lines => (Family::Points, Family::Polygons),
        Family::Polygons => (Family::Points, Family::Lines),
    };
    let filter = format!("({}) OR ({})", first.filter(), second.filter());
    count_geometry_filter(src, layer, &filter)
}

/// The count under the exact family filter used by conversion, including empty geometries.
fn count_geometry_filter(src: &Path, layer: &str, filter: &str) -> Result<u64> {
    let mut c = command(program("ogrinfo").ok_or_else(missing)?, drivers(src)?);
    c.args(["-json", "-ro", "-so", "-nomd", "-where", filter]).arg(src).arg(layer);
    counted(src, layer, c)
}

/// The count of the collections holding curves (of one `family`). GDAL would write every feature out as
/// text to test a filter on that, so the collections are picked first.
fn count_curved_collections(src: &Path, layer: &str, family: Option<Family>) -> Result<u64> {
    let of_family = family.map_or_else(String::new, |f| format!("({}) AND ", f.filter()));
    let sql = format!("SELECT * FROM {} WHERE {of_family}OGR_GEOMETRY = 'GEOMETRYCOLLECTION'", ogrsql_name(layer));
    let mut c = command(program("ogrinfo").ok_or_else(missing)?, drivers(src)?);
    c.args(["-json", "-ro", "-so", "-nomd", "-dialect", "OGRSQL", "-sql", &sql, "-where", WITH_CURVES]).arg(src);
    counted(src, layer, c)
}

/// The feature count `ogrinfo` gives for the one layer it is asked for.
fn counted(src: &Path, layer: &str, c: Command) -> Result<u64> {
    let out = output(c, CONVERT_TIMEOUT, &format!("GDAL geometry count for {}, layer '{layer}'", src.display()))?;
    if !out.status.success() {
        return Err(DataError::Format(format!("GDAL: {}", String::from_utf8_lossy(&out.stderr).trim())));
    }
    let json: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|e| DataError::Format(format!("GDAL: unreadable geometry count ({e})")))?;
    let layer = json.get("layers").and_then(|layers| layers.as_array()).and_then(|layers| layers.first());
    if layer.is_some_and(hides_types) {
        return Err(DataError::Format(format!("GDAL: a field named {TYPE_FIELD} hides the types of the shapes")));
    }
    layer
        .and_then(|layer| layer.get("featureCount"))
        .and_then(|count| count.as_u64())
        .ok_or_else(|| DataError::Format("GDAL: could not count features of other geometry types".into()))
}

/// Whether a file is a GeoJSON sequence, whose shapes have no curves.
fn is_sequence(drivers: &[&str]) -> bool {
    drivers == ["GeoJSONSeq"]
}

/// The heights and measures of the features of `layer` (of one `family` of it), counted in two
/// `ogrinfo` scans of the source (three where a shape is a collection or has curves), each as long as
/// the conversion's, with a Cancel check after each. A layer of one type that declares neither has neither. SQLite's spatial functions aren't in every
/// GDAL build, so a count GDAL refuses is [`Dims::Own`], which needs none.
///
/// GDAL leaves the curves in a collection unless it is given a type, and RustGIS reads none: features
/// with such a collection among them are converted in x and y, and their heights and measures are
/// said as lost.
fn dims(src: &Path, layer: &LayerInfo, family: Option<Family>) -> Result<(Dims, crate::loss::Notes)> {
    let none = crate::loss::Notes::new();
    // Before what the layer declares, which is by the first vertex of each shape.
    if is_sequence(drivers(src)?) && sequence::some_vertices_lack_heights(src)? {
        return Ok((Dims::Own { marked: true }, none));
    }
    if !layer.has_zm && layer.family.is_some() {
        return Ok((Dims::FLAT, none));
    }
    if layer.hides_types {
        return Ok((Dims::Own { marked: false }, none));
    }
    // A driver that can't tell has the features its conversion leaves out counted after it.
    let of_family = |filter: &str| family.map_or_else(|| filter.to_string(), |f| format!("({}) AND {filter}", f.filter()));
    let own = Dims::Own { marked: false };
    // SQLite sees those types as plain already, or as no geometry.
    let plain = count_geometry_filter(src, &layer.name, &of_family(MADE_PLAIN));
    crate::progress::check()?;
    if !matches!(plain, Ok(0)) {
        // The collections are among them. One that can't be ruled out is taken to be there.
        let curved = count_curved_collections(src, &layer.name, family);
        crate::progress::check()?;
        if matches!(curved, Ok(0)) {
            return Ok((own, none));
        }
        // Every feature read with the collection loses its own.
        let either = count_zm(src, layer, family).ok().flatten().map(|count| count.either);
        crate::progress::check()?;
        let tally = crate::loss::Tally::new(crate::loss::Finder::Gdal, crate::loss::Counted::CollectionZm, either);
        let note = crate::loss::Note::tallied(Some(crate::loss::LossCode::DroppedZm), tally);
        return Ok((Dims::FLAT, if either == Some(0) { none } else { [note].into_iter().collect() }));
    }
    // Only a named type can be given Z and M.
    if family.or(layer.family).is_none() {
        return Ok((own, none));
    }
    let count = count_zm(src, layer, family);
    crate::progress::check()?;
    let dims = match count {
        Ok(Some(ZmCount { n, z, m, .. })) if [z, m].iter().all(|k| *k == 0 || *k == n) => Dims::Every { z: z > 0, m: m > 0 },
        _ => own,
    };
    Ok((dims, none))
}

/// How many features have a geometry, heights, measures, and heights or measures.
struct ZmCount {
    n: u64,
    z: u64,
    m: u64,
    either: u64,
}

/// Counts the features of `layer` (of one `family` of it). `Ok(None)` when GDAL refuses the query or its answer can't be read.
fn count_zm(src: &Path, layer: &LayerInfo, family: Option<Family>) -> Result<Option<ZmCount>> {
    let geometry = format!("\"{}\"", layer.geometry_column.replace('"', "\"\""));
    let name = format!("\"{}\"", layer.name.replace('"', "\"\""));
    // ST_GeometryType includes a trailing ` Z`, ` M` or ` ZM`, unlike OGR_GEOMETRY.
    // None of the supported base geometry names ends in a space, Z or M.
    let filter = family.map_or_else(String::new, |f| {
        format!(" AND ({})", f.filter().replace("OGR_GEOMETRY", &format!("rtrim(ST_GeometryType({geometry}), ' ZM')")))
    });
    // A type the function doesn't know (NULL) counts for neither, so the layer is taken as mixed.
    let sql = format!(
        "SELECT COUNT(*) AS n, COUNT(CASE WHEN ST_Is3D({geometry}) = 1 THEN 1 END) AS z, \
         COUNT(CASE WHEN ST_IsMeasured({geometry}) = 1 THEN 1 END) AS m, \
         COUNT(CASE WHEN ST_Is3D({geometry}) = 1 OR ST_IsMeasured({geometry}) = 1 THEN 1 END) AS either, \
         COUNT(CASE WHEN ST_Is3D({geometry}) IS NULL THEN 1 END) AS unknown \
         FROM {name} WHERE {geometry} IS NOT NULL{filter}"
    );
    let mut c = command(program("ogrinfo").ok_or_else(missing)?, drivers(src)?);
    c.args(["-json", "-ro", "-features", "-nomd", "-dialect", "SQLite", "-sql", &sql]).arg(src);
    let out = output(c, CONVERT_TIMEOUT, &format!("GDAL dimension count for {}, layer '{}'", src.display(), layer.name))?;
    if !out.status.success() {
        return Ok(None);
    }
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else { return Ok(None) };
    let Some(row) = json.pointer("/layers/0/features/0/properties") else { return Ok(None) };
    let count = |name: &str| row.get(name).and_then(|n| n.as_u64());
    Ok(match (count("n"), count("z"), count("m"), count("either"), count("unknown")) {
        (Some(n), Some(z), Some(m), Some(either), Some(0)) => Some(ZmCount { n, z, m, either }),
        _ => None,
    })
}

/// The longest a conversion may run, and the longest a layer listing may.
const CONVERT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30 * 60);
const LIST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// Conversions not used for this long are removed from the cache.
const KEEP: std::time::Duration = std::time::Duration::from_secs(30 * 24 * 3600);

/// Whether a file name is a conversion, its key or layer metadata, or a temporary file left
/// by an interrupted conversion or metadata write.
fn ours(name: &str) -> bool {
    let Some((tag, rest)) = name.split_once('.') else { return false };
    let tmp = [".tmp.fgb", ".tmp.gpkg"]
        .iter()
        .find_map(|e| rest.strip_suffix(e))
        .is_some_and(|pid| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()));
    let listing_tmp =
        rest.strip_suffix(".tmp.layers").is_some_and(|nonce| !nonce.is_empty() && nonce.bytes().all(|b| b.is_ascii_alphanumeric()));
    tag.len() == 16
        && tag.bytes().all(|b| b.is_ascii_hexdigit())
        && (matches!(rest, "fgb" | "key" | "empty" | "layers" | "zm") || tmp || listing_tmp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GeometryType;

    #[test]
    fn a_version_check_keeps_the_launch_cause_and_input_context() {
        use crate::error::ErrorCode;
        let dir = tempfile::tempdir().unwrap();
        let absent = dir.path().join("absent-ogrinfo");
        let input = dir.path().join("roads.tab");
        let error = check_source_version(&absent, &input).unwrap_err();
        assert!(error.to_string().starts_with(&format!("{}: i/o: ", input.display())), "{error}");
        assert_eq!(error.code(), Some(ErrorCode::MissingProgram));
        let DataError::Io(error) = error else { panic!("the launch cause was flattened") };
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert!(std::error::Error::source(&error).is_some());
        #[cfg(unix)]
        {
            let program = dir.path().join("ogrinfo");
            std::fs::write(&program, b"not executable").unwrap();
            let error = check_source_version(&program, &input).unwrap_err();
            let said = error.to_string();
            assert!(said.contains(&input.display().to_string()), "{said}");
            let DataError::Io(cause) = &error else { panic!("the launch cause was flattened") };
            assert_eq!(cause.kind(), std::io::ErrorKind::PermissionDenied);
            assert_eq!(
                (
                    error.code().map(|code| code.spec().id),
                    said.contains("ogrinfo") && !said.contains(&program.display().to_string()),
                    said.contains("file or folder")
                ),
                (Some("error.program-launch-denied"), true, false)
            );
        }
    }

    /// A GDAL program is told the drivers it may open its input with, each as `-if`: without them a
    /// VRT renamed `.tab` would open whatever files it names. Needs no GDAL, so CI runs it.
    #[test]
    fn a_gdal_program_gets_its_drivers_as_if() {
        let c = command(PathBuf::from("ogrinfo"), &["MapInfo File", "CSV"]);
        let args: Vec<&std::ffi::OsStr> = c.get_args().collect();
        assert_eq!(args, ["-if", "MapInfo File", "-if", "CSV"]);
    }

    #[test]
    fn where_programs_cant_run_the_message_says_so_instead_of_asking_for_an_install() {
        assert!(missing_text("").contains("install it"));
        let phone = missing_text("a phone");
        assert!(phone.contains("a phone can't run") && !phone.contains("install"), "{phone}");
        // Where programs run, the build reports none missing for that reason.
        assert_eq!(crate::RUNS_PROGRAMS, crate::no_programs_here().is_empty());
    }

    #[test]
    fn names() {
        assert!(
            is_gdal_name("a.DWG")
                && !is_gdal_name("a.dxf")
                && is_gdal_name("/x/roads.gdb/")
                && !is_gdal_name("t.gpx")
                && !is_gdal_name("a.gml")
        );
        assert!(!is_gdal_name("a.geojson") && !is_gdal_name("a.fgb") && !is_gdal_name("noext"));
        // A layer named like an option never reaches GDAL.
        let e = convert_one_in(
            &std::env::temp_dir(),
            Path::new("x.kml"),
            &named("-overwrite"),
            ConversionRequest { family: None, crs: None, fresh: false },
        )
        .unwrap_err();
        assert!(e.to_string().contains("starting with '-'"), "{e}");
        // Every type read through GDAL has its drivers; a reference file (a project's saved source
        // could name one) has none.
        assert!(EXTENSIONS.iter().all(|e| drivers(Path::new(&format!("a.{e}"))).is_ok()) && drivers(Path::new("/x/a.gdb/")).is_ok());
        assert!(drivers(Path::new("a.vrt")).is_err() && drivers(Path::new("noext")).is_err());
        // A project saved when GDAL read GML is told to add it again, GDAL installed or not.
        let dir = tempfile::tempdir().unwrap();
        let gml = dir.path().join("old.gml");
        std::fs::write(&gml, "<x/>").unwrap();
        assert!(layers(&gml).is_err_and(|e| e.to_string().contains("add the file again")));
        // A geodatabase holding a table file that isn't a regular file isn't given to GDAL, whose
        // open would wait on a named pipe; the refusal is the native reader's (#4585).
        let gdb = dir.path().join("odd.gdb");
        std::fs::create_dir_all(gdb.join("a00000002.gdbtable")).unwrap();
        let refused = drivers(&gdb).unwrap_err();
        assert_eq!(refused.to_string(), "its file a00000002.gdbtable isn't a regular file");
        assert!(crate::filegdb::refuses(&refused));
        std::fs::remove_dir(gdb.join("a00000002.gdbtable")).unwrap();
        assert!(drivers(&gdb).is_ok());
        // An address is never handed to GDAL in place of a file, installed or not.
        assert!(matches!(layers(Path::new("/vsicurl/http://127.0.0.1:9/a.osm")), Err(DataError::Io(_))));
        // GDAL before 3.8 doesn't hold `ogrinfo` to the drivers given.
        assert_eq!(version("GDAL 3.8.5, released 2024/04/02\n"), Some((3, 8)));
        assert_eq!(version("GDAL 3.13.3 \"Iowa City\", released 2026/08/13"), Some((3, 13)));
        assert!(version("GDAL 3.7.3, released 2023/10/30").is_some_and(|v| v < (3, 8)));
        assert_eq!(version("ogrinfo: command not found"), None);
        // Pruning touches only the cache's own files.
        assert!(ours("0123456789abcdef.fgb") && ours("0123456789abcdef.key") && ours("0123456789abcdef.empty"));
        assert!(ours("0123456789abcdef.4242.tmp.fgb") && ours("0123456789abcdef.zm"));
    }

    /// A layer in a system RustGIS reads is converted in it, its coordinates as the file holds
    /// them; one in a system RustGIS can't read is converted to longitude/latitude, as every
    /// layer was before, and said. A conversion made before is not reused for one in its own.
    #[test]
    fn layers_are_converted_in_their_own_system_when_gdal_is_installed() {
        if !test_runs().unwrap() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let made = |name: &str, (driver, ext): (&str, &str), srs: &str| {
            let csv = dir.path().join(format!("{name}.csv"));
            std::fs::write(&csv, "WKT,name\n\"POINT (2600000 1200000)\",Bern\n").unwrap();
            let file = dir.path().join(format!("{name}.{ext}"));
            let out = Command::new(program("ogr2ogr").unwrap()).args(["-f", driver, "-a_srs", srs]).arg(&file).arg(&csv).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            file
        };
        let first = |path: &Path| {
            let source = super::super::open_path(path, None).unwrap();
            let batch = source.read(&super::super::Request { extent: None, limit: 1, own: None }).unwrap();
            let Some(crate::Geometry::Point(c)) = batch.features.into_iter().next().unwrap().geometry else { panic!() };
            (source.coord_crs(), c)
        };
        let cache = dir.path().join("cache");
        let lv95 = made("lv95", ("MapInfo File", "tab"), "EPSG:2056");
        // Where GDAL itself puts the point in longitude/latitude, from the file's definition (which
        // in MapInfo leaves out LV95's datum shift).
        let gdal_lonlat = {
            let json = dir.path().join("lv95.geojson");
            let out = Command::new(program("ogr2ogr").unwrap())
                .args(["-f", "GeoJSON", "-t_srs", "EPSG:4326"])
                .arg(&json)
                .arg(&lv95)
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&json).unwrap()).unwrap();
            let c = &v["features"][0]["geometry"]["coordinates"];
            (c[0].as_f64().unwrap(), c[1].as_f64().unwrap())
        };
        let (converted, failed) = convert_in(&cache, &lv95, None, None).unwrap();
        assert!(failed.is_empty(), "{failed:?}");
        assert!(!converted[0].in_lonlat && !converted[0].unprojected);
        // MapInfo keeps the definition, not the code: held in that system, where LV95 is.
        let (crs, c) = first(&converted[0].path);
        assert_ne!(crs, crate::raster::Crs::LonLat);
        assert!((c.x - 2_600_000.0).abs() < 0.01 && (c.y - 1_200_000.0).abs() < 0.01, "{c:?}");
        let Some(crate::Geometry::Point(ll)) = crs.to(crate::raster::Crs::LonLat).unwrap().whole_geometry(&crate::Geometry::Point(c))
        else {
            panic!()
        };
        assert!((ll.x - gdal_lonlat.0).abs() < 1e-6 && (ll.y - gdal_lonlat.1).abs() < 1e-6, "{ll:?} vs {gdal_lonlat:?}");
        // Taken from the cache the same way.
        let (again, _) = convert_in(&cache, &lv95, None, None).unwrap();
        assert!(!again[0].in_lonlat);
        assert_eq!(first(&again[0].path).0, crs);
        // A system RustGIS can't read (Compact Miller, which a GMT file keeps): converted to
        // longitude/latitude, as before, and said; the same from the cache.
        let compact = made("compact", ("GMT", "gmt"), "+proj=comill +datum=WGS84 +units=m");
        for _ in 0..2 {
            let (converted, failed) = convert_in(&cache, &compact, None, None).unwrap();
            assert!(failed.is_empty() && converted[0].in_lonlat, "{failed:?}");
            let (crs, c) = first(&converted[0].path);
            assert_eq!(crs, crate::raster::Crs::LonLat);
            assert!(c.x.abs() <= 180.0 && c.y.abs() <= 90.0, "{c:?}");
        }
        assert!(in_lonlat_note("compact").contains("converted it to longitude/latitude"));
        // A system RustGIS refuses (another body's, in a projection it doesn't convert) is refused,
        // saying why, not converted; a header that can't be read says nothing, so is converted.
        let mars = dir.path().join("mars.fgb");
        let out = Command::new(program("ogr2ogr").unwrap())
            .args(["-f", "FlatGeobuf", "-a_srs", "+proj=comill +R=3396190 +units=m +no_defs +type=crs"])
            .arg(&mars)
            .arg(dir.path().join("lv95.csv"))
            .output()
            .unwrap();
        if out.status.success() {
            assert!(matches!(placement(&mars), Placement::Refused(why) if why.contains("another body")));
            let gmt = made("mars", ("GMT", "gmt"), "+proj=comill +R=3396190 +units=m +no_defs +type=crs");
            let e = convert_in(&cache, &gmt, None, None).unwrap_err().to_string();
            assert!(e.contains("another body") && e.contains("Compact Miller"), "{e}");
        }
        let broken = dir.path().join("broken.fgb");
        std::fs::write(&broken, b"not a flatgeobuf").unwrap();
        assert_eq!(placement(&broken), Placement::LonLat);
        // Several layers of a file: one notice, with their count and names.
        let many: Vec<String> = (1..=12).map(|i| format!("l{i}")).collect();
        let names: Vec<&str> = many.iter().map(String::as_str).collect();
        let note = in_lonlat_notes(&names);
        assert!(
            note.starts_with("GDAL: 12 layers ('l1', 'l2',") && note.contains("'l10', 2 more)") && note.contains("converted them"),
            "{note}"
        );
    }

    /// A VRT renamed `.tab` isn't opened as a VRT, so the file it names isn't read.
    #[test]
    fn a_renamed_vrt_isnt_read_when_gdal_is_installed() {
        if !test_runs().unwrap() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let csv = dir.path().join("private.csv");
        std::fs::write(&csv, "WKT,name\n\"POINT (1 2)\",secret\n").unwrap();
        let tab = dir.path().join("audit.tab");
        let vrt = format!(
            "<OGRVRTDataSource><OGRVRTLayer name=\"private\"><SrcDataSource>{}</SrcDataSource></OGRVRTLayer></OGRVRTDataSource>",
            csv.display()
        );
        std::fs::write(&tab, vrt).unwrap();
        // Without its type's drivers, GDAL reads it.
        let mut c = Command::new(program("ogrinfo").unwrap());
        let listed = c.args(["-ro", "-so"]).arg(&tab).output().unwrap();
        assert!(String::from_utf8_lossy(&listed.stdout).contains("private"));
        // With them, it doesn't take it for a MapInfo table (or a GDAL that ignores them is refused).
        let e = layers(&tab).unwrap_err().to_string();
        assert!(e.contains("not recognized") || e.contains("3.8 or later"), "{e}");
        let request = ConversionRequest { family: None, crs: None, fresh: false };
        assert!(convert_one_in(&dir.path().join("cache"), &tab, &named("private"), request).is_err());
    }

    #[test]
    fn layer_types_name_their_family() {
        for (ty, family) in [
            ("MultiPolygonZ", Some(Family::Polygons)),
            ("TIN", Some(Family::Polygons)),
            ("PolyhedralSurfaceZ", Some(Family::Polygons)),
            ("MultiSurface", Some(Family::Polygons)),
            ("CurvePolygon", Some(Family::Polygons)),
            ("CompoundCurve", Some(Family::Lines)),
            ("CircularStringZ", Some(Family::Lines)),
            ("MultiLineString", Some(Family::Lines)),
            ("PointZ", Some(Family::Points)),
            ("GeometryZ", None),
            ("Geometry", None),
            ("GeometryCollection", None),
        ] {
            assert_eq!(Family::of_ogr_type(ty), family, "{ty}");
        }
    }

    /// A layer mixing a point, a TIN (how GDAL reads an Esri multipatch), a curved polygon, a
    /// compound curve and a collection of a TIN and a polygon (a multipatch from a Shapefile)
    /// keeps all five: the surfaces, the curves and the collection were left out before.
    #[test]
    fn keeps_surfaces_curves_and_collections_when_gdal_is_installed() {
        if !test_runs().unwrap() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("rustgis-gdal-surfaces-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let csv = dir.join("mixed.csv");
        std::fs::write(
            &csv,
            "WKT,name\n\
             \"POINT (10 20)\",p\n\
             \"TIN Z (((0 0 1,1 0 1,0 1 2,0 0 1)),((1 0 1,1 1 2,0 1 2,1 0 1)))\",tin\n\
             \"CURVEPOLYGON (CIRCULARSTRING (0 0,1 1,2 0,1 -1,0 0))\",curved\n\
             \"COMPOUNDCURVE ((0 0,1 0),CIRCULARSTRING (1 0,2 1,3 0))\",curve\n\
             \"GEOMETRYCOLLECTION Z (TIN Z (((5 5 1,6 5 1,5 6 2,5 5 1))),POLYGON Z ((7 7 0,8 7 0,8 8 0,7 7 0)))\",patch\n",
        )
        .unwrap();
        let (out, failed) = convert_in(&dir.join("cache"), &csv, None, Some("EPSG:4326")).unwrap();
        assert!(failed.is_empty(), "{failed:?}");
        let kinds: Vec<(String, GeometryType, u64)> = out
            .iter()
            .map(|c| {
                let s = crate::source::open_path(&c.path, None).unwrap();
                (c.name.clone(), s.info().geometry_type, s.info().count.unwrap_or(0))
            })
            .collect();
        assert_eq!(
            kinds,
            vec![
                ("mixed (points)".to_string(), GeometryType::Point, 1),
                ("mixed (lines)".to_string(), GeometryType::Polyline, 1),
                ("mixed (polygons)".to_string(), GeometryType::Polygon, 3),
            ],
            "{kinds:?}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A KML mixing points and polygons, through GDAL when it is installed (skipped otherwise).
    #[test]
    fn converts_a_mixed_kml_with_source_provenance_when_gdal_is_installed() {
        use crate::source::FeatureSource;
        if !test_runs().unwrap() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("rustgis-gdal-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let kml = dir.join("mixed.kml");
        std::fs::write(
            &kml,
            r#"<?xml version="1.0" encoding="UTF-8"?><kml xmlns="http://www.opengis.net/kml/2.2"><Document><name>mixed</name>
<Placemark><name>a</name><Point><coordinates>10,20</coordinates></Point></Placemark>
<Placemark><name>b</name><Point><coordinates>11,21</coordinates></Point></Placemark>
<Placemark><name>c</name><Polygon><outerBoundaryIs><LinearRing><coordinates>0,0 1,0 1,1 0,0</coordinates></LinearRing></outerBoundaryIs></Polygon></Placemark>
</Document></kml>"#,
        )
        .unwrap();
        let cache = dir.join("cache");
        let captured = crate::provenance::Capture::start();
        let (out, failed) = convert_in(&cache, &kml, None, None).unwrap();
        assert!(failed.is_empty(), "{failed:?}");
        assert_eq!(captured.inputs().iter().map(|i| &i.path).collect::<Vec<_>>(), vec![&kml.display().to_string()]);
        drop(captured);
        let kinds: Vec<(String, u64)> = out
            .iter()
            .map(|c| {
                let s = crate::source::open_path(&c.path, None).unwrap();
                (c.name.clone(), s.info().count.unwrap_or(0))
            })
            .collect();
        assert_eq!(kinds, vec![("mixed (points)".to_string(), 2), ("mixed (polygons)".to_string(), 1)], "{kinds:?}");
        // Converted once: the second call reuses the cache.
        let captured = crate::provenance::Capture::start();
        cached_list(&cache, &kml).unwrap();
        let (again, _) = convert_in(&cache, &kml, Some("mixed"), None).unwrap();
        let fresh = convert_one_fresh_in(&cache, &kml, "mixed", Some(Family::Points), None).unwrap();
        assert_eq!(captured.inputs().iter().map(|i| &i.path).collect::<Vec<_>>(), vec![&kml.display().to_string()]);
        drop(captured);
        // Repeated streamed reads attribute both persistent and fresh conversions to the source.
        for (path, workspace) in [(&again[0].path, None), (&fresh.path, Some(fresh.workspace.clone()))] {
            let source = super::super::fgb::FgbSource::open_converted_path(path, "mixed", &kml, workspace).unwrap();
            let captured = crate::provenance::Capture::start();
            source.read(&super::super::Request { extent: None, limit: 1, own: None }).unwrap();
            source.visit_chunks(None, 1024, &mut |_| Ok(())).unwrap();
            assert_eq!(captured.inputs().iter().map(|i| &i.path).collect::<Vec<_>>(), vec![&kml.display().to_string()]);
        }
        assert_eq!(again.iter().map(|c| &c.path).collect::<Vec<_>>(), out.iter().map(|c| &c.path).collect::<Vec<_>>());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// GDAL reads every column of a KML we write, including names it changes on reading and columns
    /// the first placemark has no value for.
    #[test]
    fn gdal_reads_every_column_of_an_exported_kml() {
        if !test_runs().unwrap() {
            return;
        }
        let fields = ["plain", "two words", "Shape.STArea()", "later"].map(|n| crate::Field::new(n, crate::FieldType::Text));
        let mut ds = crate::Dataset::new("t", GeometryType::Point, fields.to_vec());
        for (x, later) in [(1.0, crate::Value::Null), (2.0, crate::Value::Text("v-later".into()))] {
            let mut row = ["v-plain", "v-words", "v-area"].map(|v| crate::Value::Text(v.into())).to_vec();
            row.push(later);
            ds.push(Some(crate::Geometry::Point(rustgis_geom::Coord::new(x, 2.0))), row);
        }
        let dir = std::env::temp_dir().join(format!("rustgis-gdal-kml-columns-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let kml = dir.join("t.kml");
        std::fs::write(&kml, crate::interop::to_kml(&ds, None).unwrap()).unwrap();
        let out = Command::new(program("ogrinfo").unwrap()).args(["-q", "-al"]).arg(&kml).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        for (value, rows) in [("v-plain", 2), ("v-words", 2), ("v-area", 2), ("v-later", 1)] {
            assert_eq!(text.matches(value).count(), rows, "{value}: {text}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unknown_nonempty_conversion_counts_are_reported_and_known_clean_counts_are_silent() {
        let note = conversion_count_note("source", None, 1, true).unwrap();
        assert!(note.contains("source count is unknown") && note.contains("features may have been left out"));
        assert_eq!(note.loss, None, "only a possible loss");
        assert!(conversion_count_note("source", Some(1), 1, true).is_none());
        assert!(conversion_count_note("source", Some(0), 0, false).is_none());
        assert!(conversion_count_note("source", None, 0, false).is_none());
        let short = conversion_count_note("source", Some(3), 1, true).unwrap();
        assert_eq!(short.as_str(), "source: GDAL conversion left out 2 of 3 source features");
        assert_eq!(short.loss, Some(crate::loss::LossCode::DroppedFeature));
    }

    /// Indexed FlatGeobuf conversion drops empty polygons in GDAL, before RustGIS reads it.
    /// Both a new conversion and a cache hit must say how many source features were lost.
    #[test]
    fn conversion_reports_empty_polygons_left_out_but_not_clean_input() {
        if !test_runs().unwrap() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let polygon = r#"{"type":"Feature","properties":{"id":2},"geometry":{"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,0]]]}}"#;
        let empty = r#"{"type":"Feature","properties":{"id":1},"geometry":{"type":"Polygon","coordinates":[]}}"#;
        for lossy in [true, false] {
            let path = dir.path().join(if lossy { "lossy.geojsonl" } else { "clean.geojsonl" });
            std::fs::write(&path, if lossy { format!("{empty}\n{polygon}\n") } else { format!("{polygon}\n") }).unwrap();
            for _ in 0..2 {
                let (converted, notes) = convert_in(&dir.path().join("cache"), &path, None, None).unwrap();
                assert_eq!(converted.len(), 1);
                let source = super::super::open_path(&converted[0].path, None).unwrap();
                let batch = source.read(&super::super::Request { extent: None, limit: 10, own: None }).unwrap();
                assert_eq!(batch.features.len(), 1);
                assert_eq!(batch.skipped, 0, "GDAL dropped the feature before RustGIS read it");
                if lossy {
                    assert_eq!(notes, vec!["lossy: GDAL conversion left out 1 of 2 source features"]);
                } else {
                    assert!(notes.is_empty(), "clean input loses no features: {notes:?}");
                }
            }
        }
        let empties = dir.path().join("[error.file-not-found] roads.geojsonl");
        std::fs::write(&empties, format!("{empty}\n{empty}\n")).unwrap();
        // A file of only empty polygons converts to nothing: the error says how many were left out.
        for _ in 0..2 {
            let error = convert_in(&dir.path().join("cache"), &empties, None, None).unwrap_err();
            let message = error.with_context(empties.display());
            assert!(message.contains("[error.file-not-found] roads: GDAL conversion left out 2 of 2 source features"), "{message}");
            assert_eq!(crate::error::ErrorCode::from_message(&message), None, "a layer label is not a typed cause: {message}");
        }
        // A cached conversion whose header can't be read is said, and the layer still comes back.
        // Repair refuses malformed geometry rather than installing a partial conversion.
        let lossy = dir.path().join("lossy.geojsonl");
        assert!(convert_one_fresh_in(&dir.path().join("fresh"), &lossy, "lossy", None, None).is_err());
        let clean = dir.path().join("clean.geojsonl");
        let converted = convert_one_fresh_in(&dir.path().join("fresh"), &clean, "clean", None, None).unwrap();
        assert!(converted.notes.is_empty(), "{:?}", converted.notes);

        let path = dir.path().join("clean.geojsonl");
        let (converted, _) = convert_in(&dir.path().join("cache"), &path, None, None).unwrap();
        std::fs::write(&converted[0].path, b"not a FlatGeobuf").unwrap();
        let (again, notes) = convert_in(&dir.path().join("cache"), &path, None, None).unwrap();
        assert_eq!(again.len(), 1);
        assert!(notes.len() == 1 && notes[0].starts_with("clean: couldn't check how many features GDAL's conversion kept"), "{notes:?}");
    }

    /// A conversion hit must not open the source in GDAL again. Preserve exactly the signature
    /// the conversion cache trusts while making the source unreadable by its allowed driver.
    #[test]
    fn reused_conversion_skips_listing_and_keeps_the_source_count() {
        if !test_runs().unwrap() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.geojsonl");
        let input = concat!(
            "{\"type\":\"Feature\",\"properties\":{},\"geometry\":{\"type\":\"Polygon\",\"coordinates\":[]}}\n",
            "{\"type\":\"Feature\",\"properties\":{},\"geometry\":{\"type\":\"Polygon\",\"coordinates\":[[[0,0],[1,0],[1,1],[0,0]]]}}\n"
        );
        std::fs::write(&path, input).unwrap();
        let cache = dir.path().join("cache");
        let (first, notes) = convert_in(&cache, &path, None, None).unwrap();
        assert_eq!(notes, vec!["parcels: GDAL conversion left out 1 of 2 source features"]);
        let modified = path.metadata().unwrap().modified().unwrap();
        std::fs::write(&path, vec![b'!'; input.len()]).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
        assert!(list(&path).is_err(), "the source must require the stored listing");
        let (again, reused_notes) = convert_in(&cache, &path, None, None).unwrap();
        assert_eq!(again, first);
        assert_eq!(reused_notes, notes, "the cached count must still detect conversion loss");
        assert_eq!(cached_list(&cache, &path).unwrap()[0].count, Some(2));
        assert!(convert_one_fresh_in(&cache, &path, "parcels", None, None).is_err(), "Reload must always list afresh");

        let metadata =
            std::fs::read_dir(&cache).unwrap().map(|e| e.unwrap().path()).find(|p| p.extension().is_some_and(|e| e == "layers")).unwrap();
        let stored = std::fs::read(&metadata).unwrap();
        // Even at the right hash, a different full key must not be trusted.
        let mut wrong: Listing = serde_json::from_slice(&stored).unwrap();
        wrong.key.push('!');
        std::fs::write(&metadata, serde_json::to_vec(&wrong).unwrap()).unwrap();
        assert!(convert_in(&cache, &path, None, None).is_err());
        std::fs::write(&metadata, b"broken metadata").unwrap();
        assert!(convert_in(&cache, &path, None, None).is_err());
        std::fs::remove_file(&metadata).unwrap();
        assert!(convert_in(&cache, &path, None, None).is_err());
        // Old caches without metadata are repaired by listing once, preserving their conversion.
        std::fs::write(&path, input).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
        assert_eq!(convert_in(&cache, &path, None, None).unwrap(), (first, notes));

        // Each part of the existing source signature invalidates stored metadata independently.
        std::fs::write(&path, vec![b'!'; input.len()]).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(modified + std::time::Duration::from_secs(1)).unwrap();
        assert!(cached_list(&cache, &path).is_err(), "modification time changed");
        std::fs::write(&path, vec![b'!'; input.len() + 1]).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
        assert!(cached_list(&cache, &path).is_err(), "size changed");
    }

    /// A layer of several types, with a coordinate system.
    fn named(name: &str) -> LayerInfo {
        LayerInfo {
            name: name.into(),
            geometry_column: "geometry".into(),
            family: None,
            count: None,
            has_srs: true,
            has_zm: false,
            hides_types: false,
        }
    }

    /// The heights and measures of each feature of the conversion at `path`, by its `name`.
    fn zm_by_name(path: &Path) -> std::collections::BTreeMap<String, (Option<Vec<f64>>, Option<Vec<f64>>)> {
        let source = crate::source::open_path(path, None).unwrap();
        let name = source.info().fields.iter().position(|f| f.name == "name").unwrap();
        let (ds, report) = crate::source::materialize(source.as_ref()).unwrap();
        assert!(!ds.zm_dropped && report.skipped == 0, "{:?}", report.messages);
        let list = |v: Option<&[f64]>| v.map(<[f64]>::to_vec);
        (0..ds.features.len())
            .map(|k| {
                let zm = ds.features.zm(k);
                let zm = zm.as_deref();
                let name = ds.features.row(k).unwrap().value(name).to_string();
                (name, (list(zm.and_then(crate::Zm::z)), list(zm.and_then(crate::Zm::m))))
            })
            .collect()
    }

    /// Heights and measures are kept, by a conversion made for Add Data, read again from the cache
    /// and made afresh; a feature without them has none, never 0, whatever the others have (#726).
    #[test]
    fn conversions_keep_heights_and_measures() {
        if !test_runs().unwrap() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("survey.csv");
        let some = |v: &[f64]| Some(v.to_vec());
        // (the shapes, the family read, the dimensions found, what each feature has)
        let cases = [
            (
                vec!["POINT Z (2 48 0)", "POINT Z (3 48 -5)"],
                Family::Points,
                Dims::Every { z: true, m: false },
                vec![(some(&[0.0]), None), (some(&[-5.0]), None)],
            ),
            (
                vec!["LINESTRING M (2 48 7,3 48 6)", "POINT (2 48)"],
                Family::Lines,
                Dims::Every { z: false, m: true },
                vec![(None, some(&[7.0, 6.0]))],
            ),
            (
                vec!["LINESTRING ZM (2 48 1 7,3 48 2 6)", "POINT Z (2 48 9)"],
                Family::Lines,
                Dims::Every { z: true, m: true },
                vec![(some(&[1.0, 2.0]), some(&[7.0, 6.0]))],
            ),
            (vec!["POINT (2 48)", "LINESTRING Z (2 48 1,3 48 2)"], Family::Points, Dims::FLAT, vec![(None, None)]),
            (
                vec!["POINT ZM (2 48 1 7)", "POINT (3 48)", "POINT Z (4 48 5)", "POINT M (5 48 6)"],
                Family::Points,
                Dims::Own { marked: false },
                vec![(some(&[1.0]), some(&[7.0])), (None, None), (some(&[5.0]), None), (None, some(&[6.0]))],
            ),
            (
                vec!["POLYGON Z ((2 48 1,3 48 2,3 49 3,2 48 1))", "POLYGON ((2 48,3 48,3 49,2 48))"],
                Family::Polygons,
                Dims::Own { marked: false },
                vec![(some(&[1.0, 2.0, 3.0, 1.0]), None), (None, None)],
            ),
        ];
        for (k, (shapes, family, found, expected)) in cases.into_iter().enumerate() {
            let rows: String = shapes.iter().enumerate().map(|(i, w)| format!("\"{w}\",n{i}\n")).collect();
            std::fs::write(&path, format!("WKT,name\n{rows}")).unwrap();
            let info = list(&path).unwrap().remove(0);
            assert_eq!(dims(&path, &info, Some(family)).unwrap().0, found, "{shapes:?}");
            let cache = dir.path().join(format!("cache-{k}"));
            let expected: std::collections::BTreeMap<_, _> =
                expected.into_iter().enumerate().map(|(i, zm)| (format!("n{i}"), zm)).collect();
            for _ in 0..2 {
                let (parts, failed) = convert_in(&cache, &path, None, Some("EPSG:4326")).unwrap();
                let part = parts.iter().find(|p| p.family == Some(family)).unwrap();
                assert_eq!(zm_by_name(&part.path), expected, "{shapes:?}");
                assert!(failed.is_empty(), "{failed:?}");
            }
            let fresh = convert_one_fresh_in(&cache, &path, "survey", Some(family), Some("EPSG:4326")).unwrap();
            assert_eq!(zm_by_name(&fresh.path), expected, "{shapes:?}");
            assert!(!fresh.notes.iter().any(|n| n.loss == Some(crate::loss::LossCode::DroppedZm)), "{:?}", fresh.notes);
            let left: Vec<_> = std::fs::read_dir(&cache)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .filter(|n| n.to_string_lossy().contains(".tmp."))
                .collect();
            assert!(left.is_empty(), "{left:?}");
        }
    }

    /// GDAL makes up the measures of curves and the heights of a MULTISURFACE: those are left out and
    /// said, also when the conversion is reused, and every other value is kept, those of triangles and
    /// of collections of surfaces among them.
    #[test]
    fn values_gdal_makes_up_are_left_out_and_said() {
        if !test_runs().unwrap() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("survey.csv");
        let polygons = "\"TRIANGLE ZM ((0 0 1 9,0 1 2 9,1 1 3 9,0 0 1 9))\",a\n\"CURVEPOLYGON Z (CIRCULARSTRING Z (0 0 4,1 1 4,2 0 4,1 -1 4,0 0 4))\",b\n\
            \"TIN Z (((0 0 5,0 1 6,1 1 7,0 0 5)))\",c\n\"POLYGON Z ((0 0 0,0 1 6,1 1 7,0 0 0))\",d\n\
            \"MULTISURFACE Z (CURVEPOLYGON Z (CIRCULARSTRING Z (0 0 4,1 1 4,2 0 4,1 -1 4,0 0 4)))\",g\n\
            \"GEOMETRYCOLLECTION Z (TRIANGLE Z ((0 0 1,0 1 2,1 1 3,0 0 1)),POLYGON Z ((5 5 4,5 6 5,6 6 6,5 5 4)))\",h\n";
        let lines = "\"CIRCULARSTRING ZM (0 0 1 5,1 1 2 6,2 0 3 7)\",e\n\"LINESTRING ZM (0 0 0 0,1 1 2 6)\",f\n\
            \"COMPOUNDCURVE ZM ((0 0 1 2,1 0 1 3),CIRCULARSTRING ZM (1 0 1 3,2 1 2 6,3 0 3 7))\",i\n";
        std::fs::write(&path, format!("WKT,name\n{polygons}{lines}")).unwrap();
        let cache = dir.path().join("cache");
        for _ in 0..2 {
            let (parts, _) = convert_in(&cache, &path, None, Some("EPSG:4326")).unwrap();
            let of = |f: Family| {
                let part = parts.iter().find(|p| p.family == Some(f)).unwrap();
                let said: Vec<_> = part.lost.iter().map(|n| (n.loss, n.text.clone())).collect();
                (zm_by_name(&part.path), said)
            };
            let zm = Some(crate::loss::LossCode::DroppedZm);
            let (rows, said) = of(Family::Polygons);
            assert_eq!(rows["a"], (Some(vec![1.0, 2.0, 3.0, 1.0]), Some(vec![9.0; 4])));
            let circle = rows["b"].0.as_deref().unwrap();
            assert!(circle.len() > 5 && circle.iter().all(|z| *z == 4.0), "{circle:?}");
            assert_eq!(rows["g"], (None, None), "GDAL writes 0 for these");
            assert_eq!(rows["h"].0.as_deref(), Some(&[1.0, 2.0, 3.0, 1.0, 4.0, 5.0, 6.0, 4.0][..]), "a collection of surfaces");
            assert_eq!(rows["c"].0.as_deref(), Some(&[5.0, 6.0, 7.0, 5.0][..]));
            assert_eq!(rows["d"].0.as_deref(), Some(&[0.0, 6.0, 7.0, 0.0][..]));
            assert!(said.len() == 1 && said[0].0 == zm && said[0].1.starts_with("GDAL: 1 feature with curves"), "{said:?}");
            let (rows, said) = of(Family::Lines);
            let arc = rows["e"].0.as_deref().unwrap();
            assert!(arc.len() > 3 && arc[0] == 1.0 && arc.last() == Some(&3.0) && rows["e"].1.is_none(), "{rows:?}");
            assert_eq!(rows["f"], (Some(vec![0.0, 2.0]), Some(vec![0.0, 6.0])));
            assert!(rows["i"].0.is_some() && rows["i"].1.is_none(), "{:?}", rows["i"]);
            assert!(said.len() == 1 && said[0].0 == zm && said[0].1.starts_with("GDAL: 2 features with curves"), "{said:?}");
        }
        let fresh = convert_one_fresh_in(&cache, &path, "survey", Some(Family::Polygons), Some("EPSG:4326")).unwrap();
        assert_eq!(fresh.notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedZm)).count(), 1, "{:?}", fresh.notes);
        let source = crate::source::open_path(&fresh.path, None).unwrap();
        assert!(!source.info().fields.iter().any(|f| f.name.contains("rustgis")), "{:?}", source.info().fields);
    }

    /// GDAL reads 0 for the vertices of a GeoJSON sequence's shape that have no height where others do:
    /// they have none, and a height of 0 stays one, in that shape and in others.
    #[test]
    fn heights_on_some_vertices_are_not_made_up() {
        if !test_runs().unwrap() {
            return;
        }
        let feature = |name: &str, at: &str| {
            format!(r#"{{"type":"Feature","properties":{{"name":"{name}"}},"geometry":{{"type":"LineString","coordinates":{at}}}}}"#)
        };
        let ground = feature("ground", "[[0,0,0],[1,1,4]]");
        let some = feature("some", "[[0,0,0],[1,1],[2,2,9]]");
        let flat = feature("flat", "[[0,0],[1,1]]");
        let later = feature("later", "[[0,0],[1,1,4],[2,2,0]]");
        // The last is in a system with another datum, which GDAL converts with the heights.
        for (text, crs) in [
            (format!("{ground}\n{some}\n{flat}\n"), None),
            (format!("\u{1e}{some}\n\u{1e}{flat}\n\u{1e}{ground}\n"), None),
            (format!("{some}\n{ground}\n{flat}\n"), Some("EPSG:4277")),
            // GDAL calls this layer flat, after the first vertex.
            (format!("{later}\n"), None),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("survey.geojsonl");
            std::fs::write(&path, text).unwrap();
            let cache = dir.path().join("cache");
            let check = |path: &Path, lost: &crate::loss::Notes| {
                let rows = zm_by_name(path);
                if let Some(later) = rows.get("later") {
                    assert_eq!((format!("{later:?}"), lost.iter().count()), ("(Some([NaN, 4.0, 0.0]), None)".into(), 0));
                    return;
                }
                assert_eq!(format!("{:?}", rows["ground"]), "(Some([0.0, 4.0]), None)");
                assert_eq!(format!("{:?}", rows["some"]), "(Some([0.0, NaN, 9.0]), None)");
                assert_eq!((&rows["flat"], lost.iter().count()), (&(None, None), 0), "{lost:?}");
            };
            // The second time from the kept conversion.
            for _ in 0..2 {
                let (parts, failed) = convert_in(&cache, &path, None, crs).unwrap();
                assert!(failed.is_empty() && parts.len() == 1, "{failed:?}");
                check(&parts[0].path, &parts[0].lost);
            }
            assert!(std::fs::read_dir(&cache).unwrap().all(|e| e.unwrap().file_type().unwrap().is_file()), "the copy is gone");
            let fresh = convert_one_fresh_in(&cache, &path, "survey", Some(Family::Lines), crs).unwrap();
            check(&fresh.path, &fresh.notes);
        }
    }

    /// A field with GDAL's name for the type of a shape hides it: no measure GDAL may have made up is
    /// kept, and that is said.
    #[test]
    fn a_field_that_hides_the_types_keeps_no_made_up_measure() {
        if !test_runs().unwrap() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("survey.csv");
        let curve = "CIRCULARSTRING ZM (0 0 1 5,1 1 2 6,2 0 3 7)";
        let point = "POINT ZM (4 4 0 8)";
        for field in ["LINESTRING", "MULTICURVE"] {
            std::fs::write(&path, format!("WKT,name,ogr_geometry\n\"{curve}\",a,{field}\n\"{curve}\",b,{field}\n\"{point}\",c,{field}\n"))
                .unwrap();
            let info = &list(&path).unwrap()[0];
            assert_eq!(dims(&path, info, Some(Family::Lines)).unwrap().0, Dims::Own { marked: false });
            let tmp = dir.path().join(format!("{field}.gpkg"));
            let c = convert_command(
                program("ogr2ogr").unwrap(),
                drivers(&path).unwrap(),
                &path,
                &tmp,
                "survey",
                "",
                Dims::Own { marked: false },
                None,
                None,
                false,
                true,
            );
            assert!(output(c, CONVERT_TIMEOUT, "test").unwrap().status.success());
            let to = dir.path().join(format!("{field}.fgb"));
            let lost = from_geopackage(&tmp, &to, Some(Family::Lines), true, false).unwrap();
            let rows = zm_by_name(&to);
            assert!(rows.len() == 2 && rows.values().all(|(z, m)| z.is_some() && m.is_none()), "{rows:?}");
            let said: Vec<_> = lost.iter().map(|n| n.tally.as_deref().cloned().unwrap()).collect();
            let hidden = crate::loss::Counted::HiddenCurveZm;
            assert_eq!(said, [crate::loss::Tally::new(crate::loss::Finder::Gdal, hidden, Some(2))]);
            // The points of the same file have no curves: they keep theirs, and don't count the lines'.
            let lost = from_geopackage(&tmp, &to, Some(Family::Points), true, false).unwrap();
            assert_eq!((zm_by_name(&to)["c"].clone(), lost.iter().count()), ((Some(vec![0.0]), Some(vec![8.0])), 0));
        }
    }

    /// A column of a type RustGIS has none for is said, though the conversion no longer has it.
    #[test]
    fn a_binary_column_left_out_on_the_way_is_said() {
        if !test_runs().unwrap() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (csv, tmp, to) = (dir.path().join("survey.csv"), dir.path().join("a.gpkg"), dir.path().join("a.fgb"));
        std::fs::write(&csv, "WKT,name\n\"POINT Z (1 2 3)\",a\n\"POINT (1 2)\",b\n").unwrap();
        let mut c = command(program("ogr2ogr").unwrap(), drivers(&csv).unwrap());
        c.args(["-f", "GPKG", "-dialect", "SQLite", "-sql", "SELECT *, CAST(name AS BLOB) AS raw FROM survey"]).arg(&tmp).arg(&csv);
        assert!(output(c, CONVERT_TIMEOUT, "test").unwrap().status.success());
        let lost = from_geopackage(&tmp, &to, Some(Family::Points), true, false).unwrap();
        let said: Vec<_> = lost.iter().map(|n| (n.loss, n.contains("raw"))).collect();
        assert_eq!(said, [(Some(crate::loss::LossCode::DroppedColumn), true)], "{lost:?}");
        assert_eq!(read_lost(lost_line(&lost).strip_prefix(LOST).unwrap()), Some(lost));
    }

    /// Nor does it hide which shapes are of a family, or take a height of 0 off a format without curves.
    #[test]
    fn a_field_that_hides_the_types_leaves_the_shapes_their_family() {
        if !test_runs().unwrap() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("survey.geojsonl");
        let feature = |name: &str, says: &str, kind: &str, at: &str| {
            format!(
                r#"{{"type":"Feature","properties":{{"name":"{name}","OGR_GEOMETRY":"{says}"}},"geometry":{{"type":"{kind}","coordinates":{at}}}}}"#
            )
        };
        let line = feature("line", "POINT", "LineString", "[[0,0,0],[1,1,0]]");
        let point = feature("point", "MULTISURFACE", "Point", "[2,2,0]");
        std::fs::write(&path, format!("{line}\n{point}\n")).unwrap();
        let (parts, failed) = convert_in(&dir.path().join("cache"), &path, None, None).unwrap();
        assert!(failed.is_empty() && parts.len() == 2 && parts.iter().all(|p| p.lost.iter().count() == 0), "{failed:?}");
        let of = |f: Family| zm_by_name(&parts.iter().find(|p| p.family == Some(f)).unwrap().path);
        assert_eq!(of(Family::Lines).into_iter().collect::<Vec<_>>(), [("line".into(), (Some(vec![0.0, 0.0]), None))]);
        assert_eq!(of(Family::Points).into_iter().collect::<Vec<_>>(), [("point".into(), (Some(vec![0.0]), None))]);
    }

    /// A family a layer doesn't have is remembered, so the layer isn't converted again for it.
    #[test]
    fn a_family_without_features_is_not_looked_for_again() {
        if !test_runs().unwrap() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("survey.csv");
        std::fs::write(&path, "WKT,name\n\"POINT Z (1 2 3)\",a\n\"LINESTRING (1 2,3 4)\",b\n").unwrap();
        let info = &list(&path).unwrap()[0];
        let convert = || {
            let request = ConversionRequest { family: Some(Family::Polygons), crs: Some("EPSG:4326"), fresh: false };
            convert_one_in(&dir.path().join("cache"), &path, info, request).unwrap()
        };
        assert!(convert().is_none());
        let key = std::fs::read_dir(dir.path().join("cache")).unwrap().map(|e| e.unwrap().path());
        let key = key.into_iter().find(|p| p.extension().is_some_and(|e| e == "key")).unwrap();
        // A conversion writes its key file anew.
        let marked = format!("{} ", std::fs::read_to_string(&key).unwrap());
        std::fs::write(&key, &marked).unwrap();
        assert!(convert().is_none());
        assert_eq!(std::fs::read_to_string(&key).unwrap(), marked);
    }

    /// A collection of points before a polygon is left out, and the polygon is read; and a field named
    /// as a column of the GeoPackage between is kept.
    #[test]
    fn a_collection_of_points_and_odd_field_names_leave_the_rest_alone() {
        if !test_runs().unwrap() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("survey.geojsonl");
        let properties = r#"{"name":"a","rustgis_conversion_fid":"f","rustgis_conversion_geometry":"g","fid":"i","geom":"j"}"#;
        let feature = |g: &str| format!(r#"{{"type":"Feature","properties":{properties},"geometry":{g}}}"#);
        let points = feature(r#"{"type":"GeometryCollection","geometries":[{"type":"Point","coordinates":[2,2]}]}"#);
        let polygon = feature(r#"{"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,0]]]}"#);
        std::fs::write(&path, format!("{points}\n{polygon}\n")).unwrap();
        let (parts, _) = convert_in(&dir.path().join("cache"), &path, None, None).unwrap();
        let polygons = parts.iter().find(|p| p.family == Some(Family::Polygons)).unwrap();
        let source = crate::source::open_path(&polygons.path, None).unwrap();
        assert_eq!(source.info().count, Some(1));
        let names: Vec<_> = source.info().fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["name", "rustgis_conversion_fid", "rustgis_conversion_geometry", "fid", "geom"]);
        let (ds, _) = crate::source::materialize(source.as_ref()).unwrap();
        assert_eq!([1, 2, 3, 4].map(|k| ds.value(0, k).to_string()), ["f", "g", "i", "j"]);
        // Reload reads the polygon too, and says the collection it left out.
        let fresh = convert_one_fresh_in(&dir.path().join("cache"), &path, "survey", Some(Family::Polygons), None).unwrap();
        assert_eq!(crate::source::open_path(&fresh.path, None).unwrap().info().count, Some(1));
        assert!(fresh.notes.iter().any(|n| n.loss == Some(crate::loss::LossCode::DroppedFeature)), "{:?}", fresh.notes);
    }

    /// A key file cut short isn't taken for a conversion that lost nothing.
    #[test]
    fn what_a_conversion_lost_is_read_back_whole() {
        use crate::loss::{Counted, Finder, LossCode, Note, Notes, Tally};
        let tally = Tally::new(Finder::Gdal, Counted::CurveZm, Some(3));
        let infinite = Tally::new(Finder::Rustgis, Counted::InfiniteZm, Some(1));
        let unknown = Tally::new(Finder::Gdal, Counted::CollectionZm, None);
        let tallied = [tally, infinite, unknown].map(|t| Note::tallied(Some(LossCode::DroppedZm), t));
        let lost: Notes = tallied.into_iter().chain([Note::plain("other")]).collect();
        let line = lost_line(&lost);
        let kept = line.strip_prefix(LOST).unwrap();
        assert_eq!(read_lost(kept), Some(lost));
        assert!((0..kept.len()).all(|n| read_lost(&kept[..n]).is_none()));
        // A count with no place in the list isn't kept as words alone: the layer is converted again.
        let unlisted: Notes = [Note::tallied(None, Tally::new(Finder::Gdal, Counted::IntegerOverflow, Some(2)))].into_iter().collect();
        assert_eq!(read_lost(lost_line(&unlisted).strip_prefix(LOST).unwrap()), None);
        assert_eq!(read_lost(lost_line(&Notes::new()).strip_prefix(LOST).unwrap()), Some(Notes::new()));
    }

    /// The polygons of a layer with a collection of curves, which GDAL makes straight only in x and y,
    /// keep every shape and say their heights are lost; without heights they say nothing.
    #[test]
    fn a_collection_of_curves_keeps_its_shape_and_says_the_heights_lost() {
        if !test_runs().unwrap() {
            return;
        }
        for (z, lossy) in [("Z", true), ("", false)] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("survey.csv");
            let h = if lossy { " 4" } else { "" };
            let circle = format!("CIRCULARSTRING {z} (0 0{h},1 1{h},2 0{h},1 -1{h},0 0{h})");
            let collection = format!("GEOMETRYCOLLECTION {z} (CURVEPOLYGON {z} ({circle}),POLYGON {z} ((7 7{h},8 7{h},8 8{h},7 7{h})))");
            std::fs::write(
                &path,
                format!("WKT,name\n\"{collection}\",a\n\"POLYGON {z} ((0 0{h},1 0{h},1 1{h},0 0{h}))\",b\n\"POINT {z} (3 3{h})\",c\n"),
            )
            .unwrap();
            let (parts, failed) = convert_in(&dir.path().join("cache"), &path, None, Some("EPSG:4326")).unwrap();
            assert!(failed.is_empty() && parts.len() == 2, "{failed:?}");
            let of = |f: Family| parts.iter().find(|p| p.family == Some(f)).unwrap();
            let polygons = of(Family::Polygons);
            let source = crate::source::open_path(&polygons.path, None).unwrap();
            assert_eq!(source.info().count, Some(2));
            let points = of(Family::Points);
            assert_eq!(zm_by_name(&points.path)["c"].0, lossy.then(|| vec![4.0]), "the points keep theirs");
            assert!(points.lost.is_empty());
            let said: Vec<_> = polygons.lost.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedZm)).collect();
            // The plain polygon's are lost with the collection's.
            let counts: Vec<_> = said.iter().map(|n| n.tally.as_ref().unwrap().count).collect();
            assert_eq!(counts, if lossy { vec![Some(2)] } else { vec![] }, "{said:?}");
        }
    }

    /// The vertical system of heights comes with them, in a layer whose features all have heights
    /// and in one where some don't; so do those above the ellipsoid.
    #[test]
    fn conversions_keep_the_vertical_system_of_heights() {
        if !test_runs().unwrap() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("survey.csv");
        for shapes in [["POINT Z (155000 463000 1)", "POINT Z (155001 463000 2)"], ["POINT Z (155000 463000 1)", "POINT (155001 463000)"]] {
            std::fs::write(&path, format!("WKT,name\n\"{}\",a\n\"{}\",b\n", shapes[0], shapes[1])).unwrap();
            let fresh = convert_one_fresh_in(&dir.path().join("cache"), &path, "survey", Some(Family::Points), Some("EPSG:7415")).unwrap();
            let source = crate::source::open_path(&fresh.path, None).unwrap();
            let block = source.info().crs_block.clone();
            assert!(block.as_ref().and_then(|b| b.name()).is_some_and(|n| n.contains("NAP")), "{shapes:?}: {block:?}");
        }
        std::fs::write(&path, "WKT,name\n\"POINT Z (5 52 40)\",a\n\"POINT Z (6 52 41)\",b\n").unwrap();
        let fresh = convert_one_fresh_in(&dir.path().join("cache"), &path, "survey", Some(Family::Points), Some("EPSG:4979")).unwrap();
        let source = crate::source::open_path(&fresh.path, None).unwrap();
        assert!(source.info().crs_block.as_ref().is_some_and(|b| b.is_ellipsoidal()), "{:?}", source.info().crs_block);
    }

    #[test]
    fn fresh_csv_diagnostics_count_repeated_overflows_without_claiming_feature_loss() {
        if !test_runs().unwrap() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("points.csv");
        let cache = dir.path().join("cache");
        std::fs::write(path.with_extension("csvt"), "\"WKT\",\"Integer\"\n").unwrap();
        for (value, lossy) in [("2147483648", true), ("7", false)] {
            std::fs::write(&path, format!("WKT,rank\n\"POINT(2 48)\",{value}\n\"POINT(3 48)\",{value}\n\"POINT(4 48)\",{value}\n"))
                .unwrap();
            let fresh = convert_one_fresh_in(&cache, &path, "points", Some(Family::Points), Some("EPSG:4326")).unwrap();
            let overflow: Vec<_> = fresh.notes.iter().filter(|n| n.text.to_ascii_lowercase().contains("integer overflow")).collect();
            if lossy {
                assert_eq!(overflow.len(), 1, "{:?}", fresh.notes);
                assert!(overflow[0].ends_with("(3 occurrence(s))"), "{overflow:?}");
            } else {
                assert!(fresh.notes.is_empty(), "{:?}", fresh.notes);
            }
            let source = crate::source::open_path(&fresh.path, None).unwrap();
            let batch = source.read(&crate::source::Request { extent: None, limit: 10, own: None }).unwrap();
            assert_eq!(batch.features.len(), 3);
            assert_eq!(batch.skipped, 0, "diagnostic occurrences are not skipped-feature counts");
            assert!(batch.features.iter().all(|f| f.geometry.as_ref().unwrap().kind() == GeometryType::Point));
            let rank = source.info().fields.iter().position(|f| f.name == "rank").unwrap();
            assert!(batch.features.iter().all(|f| f.attrs[rank] == crate::Value::Int(if lossy { i64::from(i32::MAX) } else { 7 })));
            drop(source);
            let workspace = fresh.workspace.path().to_path_buf();
            drop(fresh);
            assert!(!workspace.exists(), "unretained conversions must be removed");
        }
        assert!(convert_one_fresh_in(&cache, &path, "absent", None, Some("EPSG:4326")).is_err());
        assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 0, "failed conversions must not retain workspaces");
    }

    #[test]
    fn fresh_selected_family_reports_other_geometries_but_not_missing_or_matching_geometries() {
        if !test_runs().unwrap() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("survey.geojsonl");
        let point = r#"{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[2,48]}}"#;
        let line = r#"{"type":"Feature","properties":{},"geometry":{"type":"LineString","coordinates":[[2,48],[3,48]]}}"#;
        let missing = r#"{"type":"Feature","properties":{},"geometry":null}"#;
        for mixed in [true, false] {
            let mut input = format!("{point}\n{missing}\n");
            if mixed {
                input.push_str(&format!("{line}\n{line}\n"));
            }
            std::fs::write(&path, input).unwrap();
            let fresh = convert_one_fresh_in(&dir.path().join("cache"), &path, "survey", Some(Family::Points), None).unwrap();
            let omitted = fresh.notes.iter().filter(|note| note.contains("another geometry type")).collect::<Vec<_>>();
            if mixed {
                assert_eq!(
                    omitted.iter().map(|n| n.as_str()).collect::<Vec<_>>(),
                    vec!["GDAL: 2 features of another geometry type were left out"]
                );
            } else {
                assert!(omitted.is_empty(), "{:?}", fresh.notes);
                assert!(fresh.notes.is_empty(), "single-family input has no conversion losses: {:?}", fresh.notes);
            }
            let source = crate::source::open_path(&fresh.path, None).unwrap();
            let batch = source.read(&crate::source::Request { extent: None, limit: 10, own: None }).unwrap();
            assert_eq!(batch.features.len(), 1);
            assert_eq!(batch.features[0].geometry.as_ref().unwrap().kind(), GeometryType::Point);
        }
    }

    #[test]
    fn fresh_and_shared_conversion_refuse_crs_addresses_before_reading_or_converting() {
        // No GDAL gate: all these inputs must fail before looking for its programs or source data.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing.geojsonl");
        let cache = dir.path().join("cache");
        for crs in [
            "local.prj",
            "./x.prj",
            "C:x.prj",
            "c:/x.prj",
            "https://example.org/x",
            "WGS84.prj",
            "wgs84x",
            "-EPSG:4326",
            "EPSG:",
            ":4326",
            "EPSG:4:326",
            "EPSG:4\\326",
        ] {
            let expected = format!("crs '{crs}': give a code");
            let error = convert_one_fresh_in(&cache, &path, "survey", Some(Family::Points), Some(crs)).unwrap_err();
            assert!(error.to_string().contains(&expected), "{error}");
            assert!(!cache.exists(), "invalid CRS must be refused before allocating or running a conversion");
            let request = ConversionRequest { family: Some(Family::Points), crs: Some(crs), fresh: false };
            let error = convert_one_in(&cache, &path, &named("survey"), request).unwrap_err();
            assert!(error.to_string().contains(&expected), "{error}");
            let error = convert_in(&cache, &path, Some("survey"), Some(crs)).unwrap_err();
            assert!(error.to_string().contains(&expected), "{error}");
            let error = convert_one(&path, "survey", Some(Family::Points), Some(crs)).unwrap_err();
            assert!(error.to_string().contains(&expected), "{error}");
            assert!(!cache.exists(), "the shared converters must reject invalid CRS before touching their output");
        }
    }

    #[test]
    fn crs_overrides_require_authority_codes_and_accept_existing_epsg_codes() {
        for crs in
            ["EPSG:2263", "EPSG:4326", "OGC:CRS84", "ESRI:102100", "AUTH:Code_1.2", "WGS84", "WGS72", "NAD27", "NAD83", "wgs84", "Nad83"]
        {
            assert!(check_crs(Some(crs)).is_ok(), "{crs}");
        }
        assert!(check_crs(None).is_ok());
        assert!(check_crs(Some(&format!("AA:{}", "1".repeat(61)))).is_ok());
        assert!(check_crs(Some(&format!("AA:{}", "1".repeat(62)))).is_err());
        for crs in [
            "",
            "C:x.prj",
            "c:/x.prj",
            "WGS84.prj",
            "wgs84x",
            "CRS84",
            "EPSG1:4326",
            "ÉPSG:4326",
            "EPSG:٤٣٢٦",
            "EPSG:4326/other",
            "EPSG:4326 other",
        ] {
            assert!(check_crs(Some(crs)).is_err(), "{crs}");
        }
    }

    #[test]
    fn dimension_count_quotes_layer_names() {
        if !test_runs().unwrap() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("surv'ey.csv");
        for (point, expected) in [("POINT M (2 48 100)", [1, 0, 1]), ("POINT ZM (2 48 100 200)", [1, 1, 1]), ("POINT (2 48)", [1, 0, 0])] {
            std::fs::write(&path, format!("WKT,name\n\"{point}\",point\n\"LINESTRING Z (2 48 100,3 48 100)\",line\n")).unwrap();
            let info = list(&path).unwrap().remove(0);
            let ZmCount { n, z, m, .. } = count_zm(&path, &info, Some(Family::Points)).unwrap().unwrap();
            assert_eq!([n, z, m], expected);
        }
    }

    #[test]
    fn convert_command_maps_list_fields_to_json_text() {
        let c = convert_command(
            PathBuf::from("ogr2ogr"),
            &["GeoJSONSeq"],
            Path::new("lists.geojsonl"),
            Path::new("out.fgb"),
            "lists",
            "PROMOTE_TO_MULTI",
            Dims::FLAT,
            None,
            None,
            false,
            false,
        );
        let args: Vec<&std::ffi::OsStr> = c.get_args().collect();
        assert_eq!(
            args,
            [
                "-if",
                "GeoJSONSeq",
                "-f",
                "FlatGeobuf",
                "-nlt",
                "PROMOTE_TO_MULTI",
                "-dim",
                "XY",
                "-lco",
                "SPATIAL_INDEX=YES",
                "-mapFieldType",
                LIST_FIELDS_AS_JSON,
                "-skipfailures",
                "out.fgb",
                "lists.geojsonl",
                "lists",
            ]
        );
        let fresh = convert_command(
            PathBuf::from("ogr2ogr"),
            &["GeoJSONSeq"],
            Path::new("lists.geojsonl"),
            Path::new("out.fgb"),
            "lists",
            "POINTS",
            Dims::Every { z: true, m: true },
            Some(Family::Points),
            Some("EPSG:32613"),
            true,
            true,
        );
        let fresh_args: Vec<&std::ffi::OsStr> = fresh.get_args().collect();
        assert!(!fresh_args.iter().any(|a| *a == "-skipfailures"), "{fresh_args:?}");
        assert!(fresh_args.windows(2).any(|w| w == ["-mapFieldType", LIST_FIELDS_AS_JSON]), "{fresh_args:?}");
        assert!(fresh_args.windows(2).any(|w| w == ["-s_srs", "EPSG:32613"]), "{fresh_args:?}");
        assert!(fresh_args.windows(2).any(|w| w == ["-t_srs", "EPSG:4326"]), "{fresh_args:?}");
        assert!(fresh_args.iter().any(|a| *a == "-where"), "{fresh_args:?}");

        let key = conversion_key(Path::new("/tmp/lists.geojsonl"), "lists", None, None, "PROMOTE_TO_MULTI", 42, 99);
        assert!(key.ends_with("\nlists as json\nheights"), "{key}");
    }

    #[test]
    fn list_properties_are_kept_as_json_text_when_gdal_is_installed() {
        if !test_runs().unwrap() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lists.geojsonl");
        let input = concat!(
            "{\"type\":\"Feature\",\"properties\":{\"plain\":\"first\",\"sl\":[\"u\",\"v\"],\"il\":[1,2],\"i64l\":[9000000000,9000000001],\"rl\":[1.5,2.5],\"bl\":[true,false]},\"geometry\":{\"type\":\"Point\",\"coordinates\":[5.1,52.1]}}\n",
            "{\"type\":\"Feature\",\"properties\":{\"plain\":\"second\",\"sl\":[\"a,b\",\"c\\\"d\"],\"il\":[],\"bl\":[false]},\"geometry\":{\"type\":\"Point\",\"coordinates\":[5.2,52.2]}}\n",
            "{\"type\":\"Feature\",\"properties\":{\"plain\":\"third\",\"sl\":null},\"geometry\":{\"type\":\"Point\",\"coordinates\":[5.3,52.3]}}\n",
        );
        std::fs::write(&path, input).unwrap();
        let cache = dir.path().join("cache");
        let check_fgb = |fgb: &Path| {
            let source = super::super::open_path(fgb, None).unwrap();
            let batch = source.read(&super::super::Request { extent: None, limit: 10, own: None }).unwrap();
            assert_eq!(batch.skipped, 0);
            assert_eq!(batch.features.len(), 3);
            let fields = &source.info().fields;
            let idx = |name: &str| fields.iter().position(|f| f.name == name).unwrap();
            let mut rows = std::collections::BTreeMap::new();
            for feat in &batch.features {
                let crate::Value::Text(key) = &feat.attrs[idx("plain")] else { panic!("plain not text") };
                rows.insert(key.clone(), feat.attrs.clone());
            }
            let parse = |row: &[crate::Value], name: &str| match &row[idx(name)] {
                crate::Value::Text(s) => Some(serde_json::from_str::<serde_json::Value>(s).unwrap()),
                crate::Value::Null => None,
                other => panic!("{name}: unexpected {other:?}"),
            };
            assert_eq!(parse(&rows["first"], "sl"), Some(serde_json::json!(["u", "v"])));
            assert_eq!(parse(&rows["first"], "il"), Some(serde_json::json!([1, 2])));
            assert_eq!(parse(&rows["first"], "i64l"), Some(serde_json::json!([9_000_000_000i64, 9_000_000_001i64])));
            assert_eq!(parse(&rows["first"], "rl"), Some(serde_json::json!([1.5, 2.5])));
            assert_eq!(parse(&rows["first"], "bl"), Some(serde_json::json!([true, false])));
            assert_eq!(parse(&rows["second"], "sl"), Some(serde_json::json!(["a,b", "c\"d"])));
            assert_eq!(parse(&rows["second"], "il"), Some(serde_json::json!([])));
            assert_eq!(parse(&rows["second"], "bl"), Some(serde_json::json!([false])));
            assert_eq!(parse(&rows["third"], "sl"), None);
            assert_eq!(parse(&rows["third"], "il"), None);
        };
        for _ in 0..2 {
            let (converted, failed) = convert_in(&cache, &path, None, None).unwrap();
            assert!(failed.is_empty(), "{failed:?}");
            assert_eq!(converted.len(), 1);
            check_fgb(&converted[0].path);
        }
        let fresh = convert_one_fresh_in(&dir.path().join("fresh"), &path, "lists", None, None).unwrap();
        assert!(fresh.notes.is_empty(), "{:?}", fresh.notes);
        check_fgb(&fresh.path);
    }
}
