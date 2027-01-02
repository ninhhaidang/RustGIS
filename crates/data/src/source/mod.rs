//! Data providers: vector sources read in place rather than loaded whole.
//!
//! A [`FeatureSource`] answers "the features in this extent, at most this many" from the file's own
//! spatial index (the GeoPackage R-tree, the FlatGeobuf packed Hilbert R-tree, GeoParquet row-group
//! bounding boxes), so a layer can draw a dataset far larger than memory a view at a time.
//! Coordinates come out as WGS 84 longitude/latitude whatever the source's coordinate system.
//!
//! Sources are hostile input: malformed rows are skipped and counted, never a panic.

pub mod arcgis;
#[cfg(not(target_arch = "wasm32"))]
mod client_pool;
pub mod credentials;
#[cfg(not(target_arch = "wasm32"))]
mod db_rows;
#[cfg(not(target_arch = "wasm32"))]
pub mod duckdb;
pub mod edits;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod external;
pub mod fgb;
#[cfg(not(target_arch = "wasm32"))]
pub mod gdal;
pub mod geodatabase;
#[cfg(not(target_arch = "wasm32"))]
pub mod geojson;
#[cfg(not(target_arch = "wasm32"))]
pub mod gpkg;
mod gpkg_blob;
pub mod gpkg_mem;
pub mod lidar;
pub mod memory;
pub mod msconn;
pub mod myconn;
#[cfg(not(target_arch = "wasm32"))]
pub mod mysql;
pub mod parquet;
#[cfg(not(target_arch = "wasm32"))]
mod pg_where;
pub mod pgconn;
#[cfg(not(target_arch = "wasm32"))]
pub mod postgis;
pub mod read_budget;
pub mod remote;
pub mod sdefile;
#[cfg(not(target_arch = "wasm32"))]
mod server_table;
#[cfg(not(target_arch = "wasm32"))]
pub mod shp;
pub(crate) mod shp_decode;
#[cfg(not(target_arch = "wasm32"))]
mod spatial_window;
#[cfg(not(target_arch = "wasm32"))]
pub mod sqlserver;

use crate::raster::{Crs, Transformer};
use crate::{DataError, Dataset, Feature, Field, Geometry, GeometryType, ReadReport, Result};
use rustgis_geom::{Coord, Extent};
use std::path::Path;

/// One kind of geometry, for a layer that mixes them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Family {
    Points,
    Lines,
    Polygons,
}

impl Family {
    pub const ALL: [Family; 3] = [Family::Points, Family::Lines, Family::Polygons];

    pub fn label(self) -> &'static str {
        match self {
            Family::Points => "points",
            Family::Lines => "lines",
            Family::Polygons => "polygons",
        }
    }

    /// An OGR SQL filter on the geometry type. Curves and surfaces count as lines and polygons:
    /// an Esri multipatch, read as a TIN, a polyhedral surface or (from a Shapefile) a geometry
    /// collection of them, is polygons. A collection of anything else fails the conversion to
    /// polygons and is left out, as before.
    pub fn filter(self) -> &'static str {
        match self {
            Family::Points => "OGR_GEOMETRY IN ('POINT', 'MULTIPOINT')",
            Family::Lines => "OGR_GEOMETRY IN ('LINESTRING', 'MULTILINESTRING', 'CIRCULARSTRING', 'COMPOUNDCURVE', 'MULTICURVE')",
            Family::Polygons => {
                "OGR_GEOMETRY IN ('POLYGON', 'MULTIPOLYGON', 'CURVEPOLYGON', 'MULTISURFACE', 'TRIANGLE', 'TIN', 'POLYHEDRALSURFACE', 'GEOMETRYCOLLECTION')"
            }
        }
    }

    /// The OGR geometry type its features are converted to: curves become straight segments, and
    /// a surface's faces the parts of a multipolygon.
    pub fn ogr_type(self) -> &'static str {
        match self {
            Family::Points => "MULTIPOINT",
            Family::Lines => "MULTILINESTRING",
            Family::Polygons => "MULTIPOLYGON",
        }
    }

    /// The family of an OGR layer geometry type as `ogrinfo -json` spells it (`MultiPolygonZ`,
    /// `TIN`, `CompoundCurve`); `None` for one that mixes them (`GeometryZ`).
    pub fn of_ogr_type(ty: &str) -> Option<Family> {
        let ty = ty.to_ascii_lowercase();
        if ty.contains("point") {
            Some(Family::Points)
        } else if ["polygon", "surface", "tin", "triangle"].iter().any(|k| ty.contains(k)) {
            Some(Family::Polygons)
        } else if ["linestring", "circularstring", "curve"].iter().any(|k| ty.contains(k)) {
            Some(Family::Lines)
        } else {
            None
        }
    }
}

/// File types read through a provider.
pub const EXTENSIONS: &[&str] = &crate::formats::ExtensionList::Source.extensions::<{ crate::formats::ExtensionList::Source.count() }>();

/// The most features one read returns, whatever the request asks for. A whole read of a source
/// read a chunk at a time is bounded by [`read_budget::bytes`] instead.
pub const MAX_LIMIT: usize = if cfg!(target_arch = "wasm32") { 500_000 } else { 2_000_000 };

/// The automatic ceiling and the fallback when physical memory is unknown, in bytes. The actual
/// cap for a complete chunked feature read is [`read_budget::bytes`].
pub const MAX_READ_BYTES: u64 = if cfg!(target_arch = "wasm32") { 1 << 30 } else { 4 << 30 };

/// The chunk size a whole read asks for; each chunk is moved into the dataset as it comes.
const READ_CHUNK_BYTES: usize = 8 << 20;

/// Whether a file name is read through a provider.
pub fn is_source_name(name: &str) -> bool {
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    EXTENSIONS.contains(&ext.as_str())
}

/// Whether a folder is an Esri File Geodatabase (`roads.gdb`): added as data, not browsed.
pub fn is_gdb_name(name: &str) -> bool {
    ext(Path::new(name.trim_end_matches(['/', '\\']))) == "gdb"
}

/// The File Geodatabase one of its own files belongs to (`roads.gdb/a00000001.gdbtable`, or the
/// `gdb` file every one holds): file dialogs pick files, not the folder. Another file kept in the
/// folder is left as it is.
pub fn gdb_of(path: &Path) -> Option<&Path> {
    let parent = path.parent()?;
    let name = path.file_name()?.to_str()?;
    (is_gdb_part(name) && is_gdb_name(&parent.to_string_lossy())).then_some(parent)
}

/// Whether a file name is one a File Geodatabase is made of: the `gdb` and `timestamps` files, and
/// its tables and their indexes, `a` and eight hex digits (`a00000004.gdbtablx`,
/// `a00000004.CatItemsByType.atx`).
fn is_gdb_part(name: &str) -> bool {
    if matches!(name, "gdb" | "timestamps") {
        return true;
    }
    let (Some((stem, _)), Some((_, ext))) = (name.split_once('.'), name.rsplit_once('.')) else { return false };
    stem.len() == 9
        && stem.starts_with('a')
        && stem.bytes().skip(1).all(|b| b.is_ascii_hexdigit())
        && matches!(ext.to_ascii_lowercase().as_str(), "gdbtable" | "gdbtablx" | "gdbindexes" | "atx" | "spx" | "freelist" | "horizon")
}

/// What a source holds.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceInfo {
    /// Layer name (the table, or the file name).
    pub name: String,
    /// "GeoPackage", "GeoParquet" or "FlatGeobuf".
    pub format: &'static str,
    pub geometry_type: GeometryType,
    pub fields: Vec<Field>,
    /// Longitude/latitude extent, empty when the file doesn't say.
    pub extent: Extent,
    /// Number of features, when known without reading them.
    pub count: Option<u64>,
    /// The source's coordinate system, as `EPSG:…`, or as its definition ([`Crs::definition_text`]).
    pub crs: String,
    /// Whether extent queries use a spatial index rather than a scan.
    pub indexed: bool,
    /// Things worth telling whoever adds the source (an unknown coordinate system read as
    /// longitude/latitude, tables left out).
    pub notes: crate::loss::Notes,
    /// The source has Z or M values, which reading drops (see [`Dataset::zm_dropped`]).
    pub zm_dropped: bool,
    /// The vertical system the source gives its heights in ([`Dataset::crs_block`]). Whether its
    /// features have heights, in one it doesn't give, is known once they are read
    /// ([`Dataset::record_vertical`]).
    pub crs_block: Option<crate::crs_block::CrsBlock>,
}

impl SourceInfo {
    /// Marks the source as having Z or M values, which reading drops, and notes it once: in
    /// `features` features when known (every one, when the source declares them). A count of 0 (an
    /// empty source) drops nothing and says nothing.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn drop_zm(&mut self, features: Option<u64>) {
        if !self.zm_dropped && features != Some(0) {
            self.zm_dropped = true;
            self.notes.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedZm, crate::zm_note(features)));
        }
    }

    /// Notes what happened to some columns in one note ([`columns_note`]). Nothing when there are
    /// none.
    pub(crate) fn note_columns(&mut self, cols: &[(String, String)], what: [&str; 2]) {
        if let Some(note) = columns_note(cols, what) {
            self.notes.push(note);
        }
    }

    /// The source's coordinate system, when it isn't longitude/latitude: one known by its EPSG
    /// code or a custom one without. `None` also when `crs` isn't one RustGIS can parse.
    pub fn coordinate_system(&self) -> Option<Crs> {
        Crs::parse(&self.crs).ok().filter(|c| *c != Crs::LonLat)
    }
}

/// What [`columns_note`] says of columns left out for their type.
pub(crate) const NO_FIELD_FOR: [&str; 2] =
    ["of a type RustGIS has no field for was left out", "of types RustGIS has no field for were left out"];

/// The note of some columns a reader left out, counting them and naming the first 12 with their
/// kind ("photo (binary)"): `what` says it for one column, then for several. `None` when there
/// are none.
pub(crate) fn columns_note(cols: &[(String, String)], what: [&str; 2]) -> Option<crate::loss::Note> {
    const NAMED: usize = 12;
    let [one, several] = what;
    let n = cols.len();
    let what = match n {
        0 => return None,
        1 => one,
        _ => several,
    };
    let named: Vec<String> = cols.iter().take(NAMED).map(|(name, kind)| format!("{name} ({kind})")).collect();
    let more = if n > NAMED { format!(" and {} more", n - NAMED) } else { String::new() };
    Some(crate::loss::Note::loss(
        crate::loss::LossCode::DroppedColumn,
        format!("{n} column{} {what}: {}{more}", if n == 1 { "" } else { "s" }, named.join(", ")),
    ))
}

/// A read: the features intersecting `extent` (longitude/latitude; `None` = all), at most `limit`.
/// A zero-limit count may be refused when matching would require a full geometry scan.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Request {
    pub extent: Option<Extent>,
    pub limit: usize,
    /// The same box in a projected system, when the asker has it there exactly (a map in that
    /// system gives its view in map units), with `extent` its longitude/latitude bounds. A source
    /// whose own system ([`FeatureSource::coord_crs`]) it is tests each feature's own box against
    /// it, converting nothing; any other source reads `extent`, as without it.
    pub own: Option<(Crs, Extent)>,
}

impl Request {
    /// Every feature, up to [`MAX_LIMIT`].
    pub fn all() -> Self {
        Request { extent: None, limit: MAX_LIMIT, own: None }
    }
}

/// A box over the whole plane: as [`Request::own`], every feature in the source's own system,
/// those longitude/latitude can't place included (a map in that system draws them as they are).
pub fn whole_plane() -> Extent {
    Extent::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::INFINITY)
}

/// Refuses an unknown count rather than reporting an unbounded view as empty. A zero-limit
/// request does not start the full geometry scan needed to determine its matches.
pub(crate) fn unbounded_count() -> DataError {
    DataError::Format("A zero-limit read cannot count a view that cannot be bounded in the source coordinate system; request a nonzero limit to count matching features".into())
}

/// The answer to a [`Request`].
#[derive(Clone, Debug, Default)]
pub struct Batch {
    pub features: Vec<Feature>,
    /// How many features the request matched, before the limit (an estimate where the index only
    /// narrows to blocks of rows).
    pub matched: u64,
    /// Whether every matching feature is in `features`. When the limit is hit, providers return an
    /// evenly spread sample of the matches rather than the first `limit`, so the map stays covered.
    pub complete: bool,
    /// Rows that couldn't be read.
    pub skipped: usize,
    /// Values in date fields that weren't dates, text in yes/no fields that was neither yes nor no
    /// ([`yes_no_text`]) and text in number fields that wasn't a number ([`number_text`]),
    /// read as null, counted for each field by its position; empty when there were none. Said by [`unread_dates_note`].
    pub unread_dates: Vec<usize>,
    /// Date-times of date fields that had digits past the microsecond, rounded to it, counted for
    /// each field by its position. Said by [`rounded_dates_note`].
    pub rounded_dates: Vec<usize>,
    /// Text values `<Null>` read as null, counted for each field by its position. Said by
    /// [`null_text_note`].
    pub null_text: Vec<usize>,
    /// What else the read lost or assumed, one note per kind with its count (values that don't fit
    /// their field, rings without area): said as they are.
    pub notes: crate::loss::Notes,
    /// Text values of a Shapefile that aren't valid in the encoding they were read in
    /// ([`FeatureSource::text_encoding`]), so hold U+FFFD in place of those bytes, counted for each
    /// field by its position. Said by [`not_utf8_note`].
    pub not_utf8: Vec<usize>,
    /// Whether `features`, a `complete` read of an extent, are every row of the source, asked in
    /// the snapshot that gave them. `None` from a source that didn't ask.
    pub every_row: Option<bool>,
}

/// What a read says of the `features` that kept only some of their parts
/// ([`crate::wkb::drops_members`]).
pub fn part_kept_note(features: usize) -> Option<crate::loss::Note> {
    let what = match features {
        0 => return None,
        1 => "1 feature lost parts of its geometry".to_string(),
        n => format!("{n} features lost parts of their geometry"),
    };
    Some(crate::loss::Note::loss(
        crate::loss::LossCode::DroppedGeometry,
        format!("{what}: only the parts and holes that can be read, of the first part's type (points, lines or polygons), are kept"),
    ))
}

/// How what opening a table says of a column with no fixed SRID begins.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const ANY_SRID: &str = "the column doesn't fix a coordinate system";

/// Why an unconstrained database spatial column's other-SRID probe did not return a count.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) enum OtherSridUnchecked<'a> {
    /// The table is at or above the exact-count threshold, so opening does not scan it.
    LargeTable,
    /// The bounded probe exceeded its timeout in seconds.
    TimedOut(u64),
    /// The probe returned a non-timeout error.
    Error(&'a str),
    /// The probe returned no readable count.
    NoCount,
}

#[cfg(not(target_arch = "wasm32"))]
fn other_srid_target(srid: i64) -> String {
    if srid == 0 { "0 (unspecified)".to_string() } else { format!("EPSG:{srid}") }
}

/// A database row whose geometry carries another SRID than the one inferred for an
/// unconstrained spatial column. Nothing is said when the check found none.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn other_srid_note(srid: i64, rows: u64) -> Option<crate::loss::Note> {
    let (what, whose) = match rows {
        0 => return None,
        1 => ("1 row was".to_string(), "its"),
        n => (format!("{n} rows were"), "their"),
    };
    let target = other_srid_target(srid);
    Some(crate::loss::Note::loss(
        crate::loss::LossCode::DroppedFeature,
        format!("{ANY_SRID}: {what} left out because {whose} SRID isn't {target}"),
    ))
}

/// What an unconstrained database spatial column says when its other-SRID check did not run or did
/// not finish. This is a plain notice ("may"), not a coded loss: an unverified table may have all
/// rows in one SRID, so failing `--strict` on it would reject clean tables.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn other_srid_unchecked_note(srid: i64, reason: OtherSridUnchecked<'_>) -> String {
    let target = other_srid_target(srid);
    match reason {
        OtherSridUnchecked::LargeTable => {
            format!("{ANY_SRID}: large tables aren't scanned for rows whose SRID isn't {target}; any such rows are left out")
        }
        OtherSridUnchecked::TimedOut(seconds) => {
            format!("{ANY_SRID}: it couldn't be checked within {seconds} s for rows whose SRID isn't {target}; any such rows are left out")
        }
        OtherSridUnchecked::Error(err) => {
            format!("{ANY_SRID}: it couldn't be checked for rows whose SRID isn't {target} ({err}); any such rows are left out")
        }
        OtherSridUnchecked::NoCount => {
            format!("{ANY_SRID}: it couldn't be checked for rows whose SRID isn't {target}; any such rows are left out")
        }
    }
}

/// A vector area read leaves out features whose geometry has no location: counted by its tally,
/// which [`read_area`] takes to say them with the area's unreadable rows in one notice.
fn unlocated_area_note(count: usize) -> Option<crate::loss::Note> {
    use crate::loss::{Counted, Finder, LossCode, Note, Tally};
    let text = match count {
        0 => return None,
        1 => "1 feature without a location was left out of the area".into(),
        _ => format!("{count} features without a location were left out of the area"),
    };
    let tally = Tally::new(Finder::Rustgis, Counted::RowsWithoutGeometry, Some(count as u64));
    Some(Note::loss(LossCode::DroppedFeature, text).with_tally(tally))
}

/// The features an area read left out, without a location and unreadable, said in one notice.
fn area_losses_note(name: &str, unlocated: u64, unreadable: usize) -> Option<crate::loss::Note> {
    let mut parts = Vec::new();
    match unlocated {
        0 => {}
        1 => parts.push("1 feature without a location".to_string()),
        n => parts.push(format!("{n} features without a location")),
    }
    match unreadable {
        0 => {}
        1 => parts.push("1 unreadable row".to_string()),
        n => parts.push(format!("{n} unreadable rows")),
    }
    let verb = if unlocated + unreadable as u64 == 1 { "was" } else { "were" };
    (!parts.is_empty()).then(|| {
        crate::loss::Note::loss(
            crate::loss::LossCode::DroppedFeature,
            format!("{name}: {} {verb} left out of the area", parts.join(" and ")),
        )
    })
}

/// Counts one more value of the field at `k` that wasn't a date, or one date-time rounded to the
/// microsecond ([`Batch::unread_dates`], [`Batch::rounded_dates`]).
pub(crate) fn unread_date(counts: &mut Vec<usize>, k: usize) {
    unread_dates_by(counts, k, 1);
}

/// The value of the yes/no field at `k` from a file's text ([`crate::Value::yes_no`]): text that
/// is neither yes nor no is null, counted in `counts` ([`Batch::unread_dates`]), which says it as a
/// value that isn't yes or no ([`unread_dates_note`]). Empty text and `<Null>` are null, uncounted.
pub(crate) fn yes_no_text(text: &str, counts: &mut Vec<usize>, k: usize) -> crate::Value {
    let v = crate::Value::parse(text, crate::FieldType::Boolean);
    if v.is_null() && !text.trim().is_empty() && !crate::Value::is_null_marker(text) {
        unread_date(counts, k);
    }
    v
}

/// The value of the number field at `k` (`ty` Integer or Double) from a file's text
/// ([`crate::Value::parse_source`]): text that isn't a number is null, counted in `counts`
/// ([`Batch::unread_dates`]), which says it as a value that isn't a number ([`unread_dates_note`]).
/// Empty text and `<Null>` are null, uncounted.
pub(crate) fn number_text(
    text: &str,
    ty: crate::FieldType,
    counts: &mut Vec<usize>,
    rounded: Option<&mut Vec<usize>>,
    k: usize,
) -> crate::Value {
    // `NaN` and `inf` written as words are kept as they are (a field holds them, and a save writes
    // them back); a number in digits past a decimal's range (`1e400`) would be infinity, which it
    // isn't: empty, and said as text that isn't a number.
    let words = |t: &str| ["nan", "inf", "infinity"].iter().any(|word| t.trim().trim_start_matches(['-', '+']).eq_ignore_ascii_case(word));
    let v = match crate::Value::parse_source(text, ty) {
        crate::Value::Float(f) if !f.is_finite() && !words(text) => crate::Value::Null,
        v => v,
    };
    if v.is_null() && !text.trim().is_empty() && !crate::Value::is_null_marker(text) {
        unread_date(counts, k);
    }
    // A number whose whole-number digits a decimal can't hold (`9007199254740993`) is rounded:
    // counted in `rounded` ([`Batch::rounded_dates`]), as a whole number stored past 2^53 is. A
    // fraction past what a decimal holds reads as the nearest decimal, as a stored one does.
    let trimmed = text.trim().trim_start_matches(['-', '+']);
    // Text past a decimal's range reads as infinity: an overflow, not a rounding.
    if let (crate::Value::Float(f), Some(rounded)) = (&v, rounded)
        && f.is_finite()
        && crate::query::whole_digits_round(trimmed)
    {
        unread_date(rounded, k);
    }
    v
}

/// The text encoding a GeoPackage reader gives ([`FeatureSource::text_encoding`]): UTF-8, which the
/// standard requires, so [`not_utf8_note`] says why without a `.cpg` to point to.
pub const GEOPACKAGE_TEXT: &str = "UTF-8 (GeoPackage)";

/// What a GeoPackage reader says of its generated columns ([`SourceInfo::note_columns`]).
const GENERATED_LEFT_OUT: [&str; 2] = ["the file computes was left out", "the file computes were left out"];

/// The [`SourceInfo::format`] of a GeoPackage attribute table or view: rows without geometry, read
/// whole as a standalone table.
pub const GPKG_TABLE_FORMAT: &str = "GeoPackage table";

/// Whether an attribute table is where QGIS keeps a GeoPackage's layer styles: not data, so it is
/// neither listed nor added with the whole file, only by name.
pub fn is_gpkg_style_table(name: &str) -> bool {
    name.eq_ignore_ascii_case("layer_styles")
}

/// Said of a GeoPackage added whole that has the table [`is_gpkg_style_table`] names.
pub const GPKG_STYLES_LEFT_OUT: &str = "1 table of QGIS layer styles not added: \"layer\": \"layer_styles\" adds it";

/// A text field's value from bytes SQLite holds as text or as a blob: the text, or, when they
/// aren't valid UTF-8, the text with U+FFFD in place of what isn't, counted in `not_utf8`
/// ([`Batch::not_utf8`], said by [`not_utf8_note`]).
pub(crate) fn utf8_text(bytes: &[u8], not_utf8: &mut Vec<usize>, k: usize) -> crate::Value {
    match std::str::from_utf8(bytes) {
        Ok(text) => crate::Value::Text(text.to_string()),
        Err(_) => {
            not_utf8_at(not_utf8, k);
            crate::Value::Text(String::from_utf8_lossy(bytes).into_owned())
        }
    }
}

/// The decimal value of a whole number stored in a Double field at `k`: counted in `rounded`
/// ([`Batch::rounded_dates`]) when a decimal can't hold it exactly (past 2^53).
pub(crate) fn int_as_double(i: i64, rounded: Option<&mut Vec<usize>>, k: usize) -> crate::Value {
    if let Some(rounded) = rounded
        && crate::Value::Int(i).rounds_as_double()
    {
        unread_date(rounded, k);
    }
    crate::Value::Float(i as f64)
}

/// Counts one more text value `<Null>` read as null in the field at `k` ([`Batch::null_text`]).
pub(crate) fn null_text_at(counts: &mut Vec<usize>, k: usize) {
    unread_dates_by(counts, k, 1);
}

/// Counts one more text value that isn't valid in its encoding in the field at `k` ([`Batch::not_utf8`]).
pub(crate) fn not_utf8_at(counts: &mut Vec<usize>, k: usize) {
    unread_dates_by(counts, k, 1);
}

/// Counts one more number whose whole digits changed as it was read, in the field at `k`.
pub(crate) fn rounded_at(counts: &mut Vec<usize>, k: usize) {
    unread_dates_by(counts, k, 1);
}

/// [`unread_date`], `n` more times.
pub(crate) fn unread_dates_by(counts: &mut Vec<usize>, k: usize, n: usize) {
    if n == 0 {
        return;
    }
    if counts.len() <= k {
        counts.resize(k + 1, 0);
    }
    if let Some(c) = counts.get_mut(k) {
        *c = c.saturating_add(n);
    }
}

/// The value of the date field at `k` from a database server's ISO 8601 text (PostgreSQL, MySQL,
/// SQL Server): null for none. Text that isn't a date of the field's type RustGIS holds
/// (`infinity`, a year BC or past 9999, MySQL's `0000-00-00`) is null too, counted in `unread`
/// ([`Batch::unread_dates`]); digits past the microsecond make it one that isn't a date.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn server_date(text: Option<&str>, ty: crate::FieldType, unread: &mut Vec<usize>, k: usize) -> crate::Value {
    let Some(text) = text else { return crate::Value::Null };
    gpkg_blob::temporal(Some(text), ty, unread, None, k)
}

/// The server identity ([`FeatureSource::postgis_server_id`]) verified on the clients that read a
/// source's rows, shared by its clones and the sources narrowed from it. A connection's own identity
/// is that of its latest client, which can be another server than the one an earlier read was on.
#[derive(Clone, Debug, Default)]
pub struct RowsServer(std::sync::Arc<std::sync::Mutex<Option<Option<String>>>>);

impl RowsServer {
    /// Notes that rows were read from the server `id` (`None`: one that doesn't say). Rows from two
    /// servers are from none that can be named, whatever is read later.
    pub fn note(&self, id: Option<String>) {
        let mut slot = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match slot.as_mut() {
            None => *slot = Some(id),
            Some(was) if *was != id => *was = None,
            Some(_) => {}
        }
    }

    /// The server every row read so far came from; the outer `None` when none was read.
    pub fn read_from(&self) -> Option<Option<String>> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }
}

/// Adds the counts of a later read or feature to `counts`, each by its field's position, as
/// [`Batch::unread_dates`] and the other counts by field are.
pub fn add_unread_dates(counts: &mut Vec<usize>, more: &[usize]) {
    if counts.len() < more.len() {
        counts.resize(more.len(), 0);
    }
    for (c, n) in counts.iter_mut().zip(more) {
        *c = c.saturating_add(*n);
    }
}

/// A field kind whose values can be counted in [`Batch::unread_dates`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnreadKind {
    Dates,
    YesNo,
    Numbers,
}

/// How `field` is classified when its values are counted in [`Batch::unread_dates`].
pub fn unread_kind(field: &crate::Field) -> UnreadKind {
    match field.ty {
        crate::FieldType::Boolean => UnreadKind::YesNo,
        crate::FieldType::Integer | crate::FieldType::Double => UnreadKind::Numbers,
        // A text field counts dates a mixed column held ([`crate::sheets`]).
        crate::FieldType::Text | crate::FieldType::Date | crate::FieldType::DateTime => UnreadKind::Dates,
    }
}

/// How the count at `i` in [`Batch::unread_dates`] is classified. A count past the fields is a
/// date count, as notices have historically treated it.
pub fn unread_kind_at(fields: &[crate::Field], i: usize) -> UnreadKind {
    fields.get(i).map_or(UnreadKind::Dates, unread_kind)
}

/// The kinds of values counted in [`Batch::unread_dates`], in the order notices name them.
pub fn unread_dates_kinds(fields: &[crate::Field], counts: &[usize]) -> Vec<UnreadKind> {
    [UnreadKind::Dates, UnreadKind::YesNo, UnreadKind::Numbers]
        .into_iter()
        .filter(|kind| counts.iter().enumerate().any(|(i, count)| *count > 0 && unread_kind_at(fields, i) == *kind))
        .collect()
}

/// The lead-in for what a view read found in [`Batch::unread_dates`]. It uses the same kind
/// classification as [`unread_dates_note`]. `None` when there were no counted values.
pub fn unread_dates_view_lead(fields: &[crate::Field], counts: &[usize]) -> Option<&'static str> {
    if counts.iter().sum::<usize>() == 0 {
        return None;
    }
    Some(match unread_dates_kinds(fields, counts).as_slice() {
        [] | [UnreadKind::Dates] => "some values in its date fields aren't dates and show as empty",
        [UnreadKind::YesNo] => "some values in its yes/no fields aren't yes or no and show as empty",
        [UnreadKind::Numbers] => "some values in its number fields aren't numbers and show as empty",
        _ => "some values in its fields aren't of their field's type and show as empty",
    })
}

/// What a read says of values in date, yes/no or number fields that couldn't be read as that
/// field's type ([`Batch::unread_dates`]), naming the first five fields. `None` when there were none.
pub fn unread_dates_note(fields: &[crate::Field], counts: &[usize]) -> Option<crate::loss::Note> {
    let total: usize = counts.iter().sum();
    if total == 0 {
        return None;
    }
    let kinds = unread_dates_kinds(fields, counts);
    let what = match (kinds.as_slice(), total == 1) {
        ([], true) | ([UnreadKind::Dates], true) => "1 value isn't a date and was".to_string(),
        ([], false) | ([UnreadKind::Dates], false) => format!("{total} values aren't dates and were"),
        ([UnreadKind::YesNo], true) => "1 value isn't yes or no and was".to_string(),
        ([UnreadKind::YesNo], false) => format!("{total} values aren't yes or no and were"),
        ([UnreadKind::Numbers], true) => "1 value isn't a number and was".to_string(),
        ([UnreadKind::Numbers], false) => format!("{total} values aren't numbers and were"),
        (kinds, _) => {
            let name = |kind| match kind {
                UnreadKind::Dates => "dates",
                UnreadKind::YesNo => "yes/no values",
                UnreadKind::Numbers => "numbers",
            };
            let (last, first) = kinds.split_last().map_or(("", &[][..]), |(last, first)| (name(*last), first));
            let first: Vec<_> = first.iter().copied().map(name).collect();
            let list = if first.is_empty() { last.to_string() } else { format!("{} or {last}", first.join(", ")) };
            format!("{total} values aren't {list} and were")
        }
    };
    let text = format!("{what} read as empty, in {}", crate::io::named_fields(fields, counts));
    Some(crate::loss::Note::loss(crate::loss::LossCode::DroppedValue, text))
}

/// What a read says of text values `<Null>` it read as null ([`crate::Value::is_null_marker`],
/// [`Batch::null_text`]), naming the first five fields. `None` when there were none. It names the
/// marker as `Null`, without its brackets: notices are redacted, which takes `<Null>` for a tag.
pub fn null_text_note(fields: &[crate::Field], counts: &[usize]) -> Option<crate::loss::Note> {
    let total: usize = counts.iter().sum();
    if total == 0 {
        return None;
    }
    let what = if total == 1 { "1 value written as Null was".to_string() } else { format!("{total} values written as Null were") };
    let text = format!("{what} read as empty, in {}", crate::io::named_fields(fields, counts));
    Some(crate::loss::Note::loss(crate::loss::LossCode::AssumedNullMarker, text))
}

/// What a read says of a `.dbf`'s text values that aren't valid in the `encoding` they were read in
/// ([`Batch::not_utf8`], [`FeatureSource::text_encoding`]): how many, in which fields (the first five
/// named), and why they were read in it. `None` when there were none.
pub fn not_utf8_note(fields: &[crate::Field], counts: &[usize], encoding: &str) -> Option<crate::loss::Note> {
    let total: usize = counts.iter().sum();
    if total == 0 {
        return None;
    }
    // A GeoPackage's text is UTF-8 by its standard: no file chooses another.
    let (encoding, cause) =
        if encoding == GEOPACKAGE_TEXT { ("UTF-8", "a GeoPackage holds its text in UTF-8") } else { (encoding, crate::dbf::ENCODING_HINT) };
    let what = if total == 1 {
        format!("1 text value isn't valid {encoding} and was")
    } else {
        format!("{total} text values aren't valid {encoding} and were")
    };
    let text = format!(
        "{what} read with U+FFFD in place of the bytes that can't be read, in {}; {}",
        crate::io::named_fields(fields, counts),
        cause
    );
    Some(crate::loss::Note::loss(crate::loss::LossCode::ChangedEncoding, text))
}

/// What a read says of values it rounded ([`Batch::rounded_dates`]): date-times to the microsecond,
/// whole numbers past 2^53 to the nearest decimal number a Double field holds. Names the first five
/// fields. `None` when there were none.
pub fn rounded_dates_note(fields: &[crate::Field], counts: &[usize]) -> Option<crate::loss::Note> {
    rounded_note(fields, counts, ("date-time", "date-times"))
}

/// [`rounded_dates_note`], for a reader whose serial dates may be kept as text (a time without a
/// day): said as date or time values when a counted field isn't a date-time field. A date field
/// counts only a serial whose time rounds up to the next midnight, so one of date fields alone
/// says the day moved.
pub(crate) fn rounded_serials_note(fields: &[crate::Field], counts: &[usize]) -> Option<crate::loss::Note> {
    let dates_only = fields.iter().zip(counts).all(|(f, n)| *n == 0 || f.ty == crate::FieldType::Date);
    let total: usize = counts.iter().sum();
    if dates_only && total > 0 {
        let what = if total == 1 { "1 date moved".to_string() } else { format!("{total} dates moved") };
        let text = format!(
            "{what} to the next day, as the time stored with it was a fraction of a microsecond before midnight and rounds up to it, in {}",
            crate::io::named_fields(fields, counts)
        );
        return Some(crate::loss::Note::loss(crate::loss::LossCode::ChangedRounded, text));
    }
    let date_times = fields.iter().zip(counts).all(|(f, n)| *n == 0 || f.ty == crate::FieldType::DateTime);
    rounded_note(fields, counts, if date_times { ("date-time", "date-times") } else { ("date or time value", "date or time values") })
}

/// [`rounded_dates_note`], its date-times called by `noun` (one, many).
fn rounded_note(fields: &[crate::Field], counts: &[usize], noun: (&str, &str)) -> Option<crate::loss::Note> {
    let total: usize = counts.iter().sum();
    if total == 0 {
        return None;
    }
    let number = |f: &crate::Field| matches!(f.ty, crate::FieldType::Integer | crate::FieldType::Double);
    let counted = |numbers: bool| fields.iter().zip(counts).any(|(f, n)| *n > 0 && number(f) == numbers);
    let (numbers, dates) = (counted(true), counted(false));
    let text = match (numbers, dates) {
        (true, true) => format!(
            "{total} values were rounded, date-times to the microsecond and numbers to the nearest decimal number, as more digits than that aren't kept, in {}",
            crate::io::named_fields(fields, counts)
        ),
        (true, false) => {
            let what = if total == 1 { "1 number was".to_string() } else { format!("{total} numbers were") };
            format!(
                "{what} rounded to the nearest decimal number, changing digits before the point, as a decimal field doesn't keep more than 15 or 16 digits, in {}",
                crate::io::named_fields(fields, counts)
            )
        }
        _ => {
            let what = if total == 1 { format!("1 {} was", noun.0) } else { format!("{total} {} were", noun.1) };
            format!(
                "{what} rounded to the microsecond, as more digits than that aren't kept, in {}",
                crate::io::named_fields(fields, counts)
            )
        }
    };
    Some(crate::loss::Note::loss(crate::loss::LossCode::ChangedRounded, text))
}

/// What a read proves about its window's positions in the layer.
#[derive(Clone, Copy)]
pub enum WindowRowOrder {
    /// The read returned every feature in layer order.
    WholeLayer,
    /// IDs are increasing and are the zero-based layer positions plus this first ID.
    IdsStartingAt(u64),
}

/// A view containing the file prefix can prove its record ids are dense row numbers.
fn dense_one_based_prefix(rows: &[Feature]) -> Option<WindowRowOrder> {
    rows.iter().enumerate().all(|(i, row)| row.id == i as u64 + 1).then_some(WindowRowOrder::IdsStartingAt(1))
}

/// Which rows a streamed drawing needs, in source order.
pub enum DrawRows<'a> {
    Whole,
    Request(&'a Request),
    Sample(&'a Request),
    Ids(&'a [u64]),
}

/// A source that reads only the rows a definition query keeps ([`FeatureSource::narrowed`]).
pub struct Narrowed {
    pub source: Box<dyn FeatureSource>,
    /// How much of the query it applies.
    pub applied: Applied,
}

/// How much of a definition query a [`Narrowed`] source applies as it reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applied {
    /// All of it, exactly: each row it reads matches, and its counts ([`Batch::matched`]) count
    /// matches.
    Exactly,
    /// Every term, but one (a `LIKE`) where the expression may answer otherwise: its counts are
    /// of the rows it matches, and the layer checks each row it reads again.
    Rechecked,
    /// Some of the query's AND-terms: the rows it reads still need the whole query.
    Part,
}

/// A vector data source read in place.
pub trait FeatureSource: Send + Sync {
    /// This source reading only the rows `query` keeps, where it can apply (part of) it as it
    /// reads, as a database does in its own query: `query` is a definition query parsed against
    /// `fields`, the layer's. `None` when it can apply none of it. Reads nothing.
    fn narrowed(&self, _query: &crate::query::Expr, _fields: &[Field]) -> Option<Narrowed> {
        None
    }
    /// The extent in longitude/latitude of every feature this source reads, measured by the
    /// source itself in one request (a database, over the rows it keeps): for a source
    /// [`FeatureSource::narrowed`] to a definition query, the extent of its matches. Empty when
    /// none is located. `None` where the source doesn't measure it so.
    fn measured_extent(&self) -> Option<Result<Extent>> {
        None
    }
    /// Whether its ids are the rows' numbers as a read gives them (a table without a key), so a
    /// read of other rows, as under another definition query, can give a feature another's id.
    fn numbers_rows(&self) -> bool {
        false
    }
    /// Cached PostGIS server-side cluster + database identity (`<system_identifier>:<datname>`),
    /// non-blocking (never opens a connection or runs a query); `None` for non-PostGIS sources or
    /// when unavailable.
    fn postgis_server_id(&self) -> Option<String> {
        None
    }
    /// Which PostGIS server this source's rows came from, kept up to date by its reads: taken before
    /// a read, it can be asked after it. `None` for non-PostGIS sources.
    fn postgis_rows_server(&self) -> Option<RowsServer> {
        None
    }
    /// Whether the map draws the source by complete traversal ([`FeatureSource::visit_chunks`])
    /// on every render rather than from a sampled view window. Implies
    /// [`FeatureSource::visits_chunks`].
    fn streams_chunks(&self) -> bool {
        false
    }
    /// Whether [`FeatureSource::visit_chunks`] is available, for a pass over the whole source
    /// (an export) that holds one chunk at a time. Unlike [`FeatureSource::streams_chunks`], it
    /// leaves drawing alone.
    fn visits_chunks(&self) -> bool {
        self.streams_chunks()
    }
    /// Whether a view the source reads only a sample of, under a definition query the source
    /// doesn't apply whole, is walked ([`FeatureSource::visit_chunks`]) for the matches. A view's
    /// read has no Cancel, so a source whose walk would go on after the view moved on (a
    /// database) draws its sample instead.
    fn walks_views(&self) -> bool {
        self.visits_chunks()
    }
    /// Whether a read by area ([`FeatureSource::visit_chunks`] with an extent) gives every
    /// feature of a whole read whose shape meets the area: false where some can't be placed by
    /// area (a Shapefile's records without a usable box, left out of reads by area), and for a
    /// source that doesn't say.
    fn finds_all_by_area(&self) -> bool {
        false
    }
    /// Whether the source is as it was when opened, judged cheaply (its files' sizes and
    /// modification times), for what was read from it and kept beside it: `Ok(false)` when it
    /// changed or the source can't say, and the error a read would give when it can't be read.
    fn same_as_opened(&self) -> Result<bool> {
        Ok(false)
    }
    /// Whether a complete bounded traversal for a geographic extent is available. This also
    /// covers readers whose view and whole-export paths still use their existing sample or
    /// whole-read contracts.
    fn visits_extent_chunks(&self) -> bool {
        self.visits_chunks()
    }
    /// Visits every matching feature in source painter order: the features and ids a complete
    /// [`FeatureSource::read`] of the same extent gives, in the same order and with the same
    /// skipped count when there is no extent (an extent read through an index may order and skip
    /// differently). Release each chunk before the next callback. `bytes` targets owned feature
    /// storage; an indivisible larger row is emitted alone, and a provider may hold its own unit
    /// of the file (a GeoParquet row group) or an index's list of matches (FlatGeobuf, for an
    /// extent) besides. Callback errors stop traversal. Success returns an empty, complete
    /// summary batch. Its `matched` is the provider's count of matches: the features visited for
    /// GeoPackage, FlatGeobuf and GeoParquet, the records the index matched for Shapefile (which
    /// may include rows skipped or deleted). The callback must not read a source of the same
    /// database server: a MySQL, PostGIS or SQL Server walk can hold a client such a read waits
    /// for (the shared one, when the server refused the walk its own, or one of a larger PostGIS
    /// pool), so the two could wait for each other for good.
    fn visit_chunks(&self, _extent: Option<Extent>, _bytes: usize, _visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>) -> Result<Batch> {
        Err(DataError::Unsupported("a source that can't be read a chunk at a time".into()))
    }
    /// Count the index candidates for a draw request when the source can count and then
    /// sample the same candidates by its boxes, without decoding feature rows.
    fn count_draw_candidates(&self, _req: &Request) -> Result<Option<u64>> {
        Ok(None)
    }

    /// Reads a disposable render pass. `fields` lists the needed attribute positions in
    /// ascending order. A provider that skips attributes leaves their positions null or
    /// absent at the end of the row. A provider that implements `count_draw_candidates`
    /// also honours a finite request limit. Ordinary reads still decode every attribute.
    fn visit_draw_chunks(
        &self,
        rows: DrawRows<'_>,
        _fields: Option<&[usize]>,
        bytes: usize,
        visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>,
    ) -> Result<Batch> {
        match rows {
            DrawRows::Whole => self.visit_chunks(None, bytes, visit),
            DrawRows::Request(req) | DrawRows::Sample(req) => self.visit_request_chunks(req, bytes, visit),
            DrawRows::Ids(ids) => self.visit_ids_chunks(ids, bytes, visit),
        }
    }

    /// Optional row-by-row traversal for whole materialization. Rows fit the declared
    /// field width. Each callback also receives the bytes the decoder holds beside
    /// the row, excluding storage the source already held before the read.
    /// Check growing decoder workspace against `check_workspace` before allocating it.
    /// A successful traversal returns the same summary as a whole chunk visit.
    fn visit_whole_rows(
        &self,
        _check_workspace: &dyn Fn(usize) -> Result<()>,
        _visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
    ) -> Option<Result<Batch>> {
        None
    }
    /// Like `visit_whole_rows`, with the available decoder workspace in bytes.
    /// Query it again after emitting a row, because the column builder can grow.
    #[doc(hidden)]
    fn visit_whole_rows_with_workspace(
        &self,
        check_workspace: &dyn Fn(usize) -> Result<()>,
        _workspace_left: &dyn Fn() -> usize,
        visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
    ) -> Option<Result<Batch>> {
        self.visit_whole_rows(check_workspace, visit)
    }
    /// Like `visit_whole_rows_with_workspace`, for a source that may also build rows into columns
    /// on threads of its own and hand them to `parts` whole, in order among the rows it gives
    /// `visit`, each with the bytes its reader holds beside them.
    #[doc(hidden)]
    fn visit_whole_rows_in_parts(
        &self,
        check_workspace: &dyn Fn(usize) -> Result<()>,
        workspace_left: &dyn Fn() -> usize,
        visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
        _parts: &mut dyn FnMut(crate::columns::BuiltRows, usize) -> Result<()>,
    ) -> Option<Result<Batch>> {
        self.visit_whole_rows_with_workspace(check_workspace, workspace_left, visit)
    }
    /// Whether [`FeatureSource::visit_every_kind`] gives every type, asked before a read so that a
    /// source that can't is read only once. A source that can't keeps the first type and says so.
    #[doc(hidden)]
    fn splits_kinds(&self) -> bool {
        false
    }
    /// Whether [`split::materialize`] reads by type at once, rather than after an ordinary read
    /// says parts were lost: a database table, where each read is another full statement.
    #[doc(hidden)]
    fn splits_in_one_read(&self) -> bool {
        false
    }
    /// Whole-file collection import for sources (such as indexed GeoJSON) that skip multi-member
    /// collections during open-time indexing. Returns `Ok(None)` when the ordinary
    /// [`split::materialize`] path should run instead.
    #[doc(hidden)]
    fn materialize_collections(&self) -> Result<Option<(Dataset, ReadReport)>> {
        Ok(None)
    }
    /// For [`split::materialize`], where [`FeatureSource::splits_kinds`] says so: like
    /// `visit_whole_rows_with_workspace`, but a feature whose geometry mixes types (a collection of
    /// a point and a polygon) is given as a row for each type, next to each other, with its id and
    /// attributes in each. Count each such feature once with [`split::SplitProgress::add_mixed`].
    #[doc(hidden)]
    fn visit_every_kind(
        &self,
        _check_workspace: &dyn Fn(usize) -> Result<()>,
        _workspace_left: &dyn Fn() -> usize,
        _split: &split::SplitProgress,
        _visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
    ) -> Option<Result<Batch>> {
        None
    }
    /// Whether [`FeatureSource::visit_whole_fields_with_workspace`] reads only the fields it is
    /// given, leaving the others and the geometry unread.
    fn reads_fields_alone(&self) -> bool {
        false
    }
    /// Like `visit_whole_rows_with_workspace`, each row holding only the fields at `keep` (places
    /// in [`SourceInfo::fields`], in that order) and no geometry, for a source that can leave the
    /// rest unread ([`FeatureSource::reads_fields_alone`]). The rows are those a whole read gives:
    /// one it can't read is left out and counted here too.
    #[doc(hidden)]
    fn visit_whole_fields_with_workspace(
        &self,
        _keep: &[usize],
        _check_workspace: &dyn Fn(usize) -> Result<()>,
        _workspace_left: &dyn Fn() -> usize,
        _visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
    ) -> Option<Result<Batch>> {
        None
    }
    /// Like `visit_whole_fields_with_workspace`, for a source that may also build rows into
    /// columns on threads of its own, as [`FeatureSource::visit_whole_rows_in_parts`] does.
    #[doc(hidden)]
    fn visit_whole_fields_in_parts(
        &self,
        keep: &[usize],
        check_workspace: &dyn Fn(usize) -> Result<()>,
        workspace_left: &dyn Fn() -> usize,
        visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
        _parts: &mut dyn FnMut(crate::columns::BuiltRows, usize) -> Result<()>,
    ) -> Option<Result<Batch>> {
        self.visit_whole_fields_with_workspace(keep, check_workspace, workspace_left, visit)
    }
    /// Whether [`FeatureSource::visit_ids_chunks`] is available.
    fn visits_ids(&self) -> bool {
        false
    }
    /// The features with these ids ([`Feature::id`], in order), visited a chunk at a time in
    /// source order, as [`FeatureSource::visit_chunks`] visits them: for a read of features
    /// someone already knows by id. Ids the source doesn't hold are left out.
    fn visit_ids_chunks(&self, _ids: &[u64], _bytes: usize, _visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>) -> Result<Batch> {
        Err(DataError::Unsupported("a source that can't be read by feature id".into()))
    }
    /// [`FeatureSource::visit_chunks`] for a whole request, its box in the source's own system
    /// ([`Request::own`]) too (one over the whole plane, [`whole_plane`], reads every feature as a
    /// map in that system draws them): a source that reads one this way tests each feature's own box
    /// against it, converting nothing. One that doesn't visits every feature when given a box in
    /// its own system, never fewer than it holds (its extent, in longitude/latitude, may hold
    /// less), and reads the extent otherwise (no box, or one in another system).
    fn visit_request_chunks(&self, req: &Request, bytes: usize, visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>) -> Result<Batch> {
        // A box in another system is read as if absent, as `Request::own` has it.
        let in_own = req.own.is_some_and(|(crs, _)| crs == self.coord_crs());
        self.visit_chunks(if in_own { None } else { req.extent }, bytes, visit)
    }
    /// Whether [`FeatureSource::visit_request_chunks`] narrows a box in the source's own system
    /// itself (an index read by that box, as a Shapefile's), rather than visiting every feature:
    /// a caller sampling a view walks the request only where this costs no more than the extent.
    /// Not [`FeatureSource::reads_own_box`], which is about `read` and is true for more sources.
    fn walks_own_box(&self) -> bool {
        false
    }
    fn info(&self) -> &SourceInfo;
    /// The coordinate system of the features it gives: a file read in place gives them as the file
    /// holds them, in its own system (Shapefile, GeoPackage, FlatGeobuf, GeoParquet, GeoJSON); a
    /// source that converts them (a database or service that answers in longitude/latitude) says
    /// longitude/latitude, the default. One that wraps another says the other's. A request's
    /// extent is in longitude/latitude whatever this is.
    fn coord_crs(&self) -> crate::raster::Crs {
        crate::raster::Crs::LonLat
    }

    /// Whether a read ([`FeatureSource::read`]) given its box in the source's own system
    /// ([`Request::own`]) tests its features against that box (a file read in place, PostGIS), so
    /// a map in that system keeps its window in map units for it. A complete visit does so only
    /// where the source says so through [`FeatureSource::visit_request_chunks`]. A source that reads by the longitude/latitude extent
    /// whatever it is given (another database, a service) says no: its window is
    /// kept in longitude/latitude, as it reads.
    fn reads_own_box(&self) -> bool {
        false
    }
    /// Bounds in the source's own coordinates for a complete extent read, when supported.
    fn complete_extent_bounds(&self) -> Option<Extent> {
        None
    }
    /// Reads every match in source order and retains rows without geometry for the caller's
    /// diagnostics. A reader must refuse an oversized read instead of returning a sample.
    fn read_complete_extent(&self, _req: &Request) -> Result<Batch> {
        Err(DataError::Unsupported("a complete read by extent from this source".into()))
    }
    /// [`FeatureSource::read_complete_extent`] a piece at a time, for a caller that keeps none of
    /// the features: the same features in the same order, handed to `visit` in pieces of about
    /// `bytes` each (one row group, or one large row, can make a piece larger). The
    /// batch returned holds no features, and counts what the whole read would (rows skipped,
    /// values unread, notes, matches). `None` where the source has no such read.
    fn visit_complete_extent(
        &self,
        _req: &Request,
        _bytes: usize,
        _visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>,
    ) -> Option<Result<Batch>> {
        None
    }
    /// Reads a complete box for Add From URL. Unlocated rows do not match an area.
    fn read_url_area(&self, _req: &Request, _filter: Option<&AreaQuery>) -> Result<Batch> {
        Err(DataError::Unsupported("a URL area read from this source".into()))
    }
    /// The window's ordering, when it proves the positions of its rows in the whole layer.
    /// Physical record positions alone are insufficient when earlier records can be skipped.
    fn window_row_order(&self, _batch: &Batch) -> Option<WindowRowOrder> {
        None
    }

    /// The encoding the source's text values are read in, for the notice of those that aren't
    /// valid in it ([`not_utf8_note`]).
    fn text_encoding(&self) -> &'static str {
        "UTF-8"
    }
    /// Whether features were left out of every read because the coordinate system the source
    /// declares can't place them, so that defining its projection again can't bring them back.
    fn lost_to_crs(&self) -> bool {
        false
    }
    /// Whether the source says each polygon lies on the left of its rings as they run (GeoParquet's
    /// `orientation: counterclockwise`, SQL Server's `geography`): what a dataset read from it
    /// keeps ([`Dataset::polygon_on_left`]), so that a ring looping around a pole encloses the side
    /// on its left rather than the smaller one (#1354).
    fn polygon_on_left(&self) -> bool {
        false
    }
    /// How many features the source left out when it was opened (and from every read), for a
    /// whole read's `ReadReport::skipped` to count with what reads skip.
    fn skipped_at_open(&self) -> usize {
        0
    }
    /// The smallest and largest value of a numeric field across the whole source, when the source
    /// states them without being read (GeoParquet column statistics); `None` when any part of it
    /// doesn't, or the field has no value.
    fn field_range(&self, _field: &str) -> Option<(f64, f64)> {
        None
    }
    /// Whether the source holds more features than the `n` read, where it can tell without reading
    /// them all and its [`SourceInfo::count`] may be wrong (a GeoPackage's kept count, #2898).
    /// Asked of every source by `SourceLayer::holds_only`; `None` when its count is taken as it
    /// is, or it can't tell.
    fn holds_more_than(&self, _n: u64) -> Option<bool> {
        None
    }
    /// Whether the source's notes ([`SourceInfo::notes`]) already count the features it keeps
    /// with a place that can't be given in longitude/latitude, so a whole read doesn't count them
    /// again.
    fn says_unplaced_at_open(&self) -> bool {
        false
    }
    /// Reads the features a request asks for. A source read by its web address fails with
    /// [`remote::NEED`] until the bytes the read needs are fetched: run it with
    /// [`remote::drive`] (see [`FeatureSource::remote`]).
    fn read(&self, req: &Request) -> Result<Batch>;
    /// [`FeatureSource::read`] for a view, with its features kept within `bytes` as each is decoded,
    /// thinned evenly where they don't fit. A source that can't bound itself reads as `read` does,
    /// so the caller still measures what it gets.
    fn read_to_fit(&self, req: &Request, _bytes: usize) -> Result<Batch> {
        self.read(req)
    }
    /// A disposable view window bounded by allocated row/geometry/attribute bytes. Providers
    /// can enforce this during decoding; the fallback probes a small uniform sample before
    /// sizing the actual read. Full materialization deliberately continues to use `read`.
    fn read_budgeted(&self, req: &Request, bytes: usize) -> Result<Batch> {
        let mut request = *req;
        request.limit = clamp_limit(req.limit).min(128);
        // A count keeps no feature, so none is too large for it.
        let mut batch = self.read_to_fit(&request, if req.limit == 0 { usize::MAX } else { bytes })?;
        if req.limit == 0 {
            batch.features.clear();
            batch.features.shrink_to_fit();
            batch.complete = batch.matched == 0;
            return Ok(batch);
        }
        let used = memory::features_bytes(&batch.features);
        if !batch.complete && used < bytes {
            // A small probe can hit only unreadable/deleted candidates. An incomplete
            // empty answer is not proof that the requested extent contains no features.
            let count = if batch.features.is_empty() {
                bytes / (std::mem::size_of::<Feature>() * 4)
            } else {
                batch.features.len().saturating_mul(bytes / 2) / used.max(1)
            };
            let next = clamp_limit(req.limit).min(count).max(1);
            if next > request.limit {
                request.limit = next;
                drop(batch);
                batch = self.read_to_fit(&request, bytes)?;
            }
        }
        batch.features.shrink_to_fit();
        while memory::features_bytes(&batch.features) > bytes {
            if batch.features.len() <= 1 {
                return Err(over_view_budget());
            }
            memory::halve(&mut batch.features);
            batch.complete = false;
            batch.every_row = None;
        }
        Ok(batch)
    }
    /// The file a source reads by its web address, a range at a time.
    fn remote(&self) -> Option<std::sync::Arc<remote::Remote>> {
        None
    }
    /// Keeps only the fields `names` names, in that order, leaving the others unread, for a source
    /// that can (a Parquet table, #3539): `false` for one that reads them all.
    fn keep_fields(&mut self, _names: &[String]) -> Result<bool> {
        Ok(false)
    }
    /// Reads the nested columns `paths` names as fields too, for a source that can (a GeoParquet,
    /// #3889), saying in its notes the ones it can't: `false` for one that has none to read.
    fn read_columns(&mut self, _paths: &[String]) -> bool {
        false
    }
    /// The nested columns [`FeatureSource::read_columns`] can read that aren't read yet, each by
    /// its path with its kind (a GeoParquet's, [`parquet::ParquetSource::nested_columns`]): none
    /// for a source that has none.
    fn nested_columns(&self) -> Vec<(String, String)> {
        Vec::new()
    }
    /// The non-main geometry column this source was opened at (a GeoParquet's `"layer"`, when it
    /// differs from the file's main column), kept in `SourceLayer::table` so a saved project
    /// reopens at that column. `None` for any other source, or a GeoParquet opened at its main
    /// column.
    fn geometry_column(&self) -> Option<&str> {
        None
    }

    /// Reads the source's coordinates in `crs`, whatever its file declares (`crs` of Add Data).
    /// Only a GeoParquet can; its notes then name a usable system the file declared that `crs` sets
    /// aside. Whether the source changed: `false` when it can't take a system or reads in `crs` already.
    fn assign_crs(&mut self, _crs: crate::raster::Crs) -> Result<bool> {
        Ok(false)
    }
}

/// Opens a file through its provider. `layer` names a table in a GeoPackage (default: the first).
pub fn open_path(path: &Path, layer: Option<&str>) -> Result<Box<dyn FeatureSource>> {
    open_path_for_fields(path, layer, &[])
}

/// Opens a linked file. GeoJSON reads properties by name and presents the saved names first.
/// Formats with a declared column order retain that order.
pub fn open_path_for_fields(path: &Path, layer: Option<&str>, saved: &[crate::Field]) -> Result<Box<dyn FeatureSource>> {
    open_path_with_crs(path, layer, saved, None)
}

/// Opens a linked file, its LAS/LAZ or GeoParquet coordinates read in `crs` when given, whatever
/// the file declares (other files take no system here).
pub fn open_path_with_crs(
    path: &Path,
    layer: Option<&str>,
    saved: &[crate::Field],
    crs: Option<crate::raster::Crs>,
) -> Result<Box<dyn FeatureSource>> {
    open_path_at(path, layer.map(parquet::Layer::Listed), saved, crs)
}

/// [`open_path_with_crs`] for a layer opened before, whose `layer` is the one it kept: a
/// GeoParquet's is a geometry column alone ([`parquet::Layer::Saved`]).
pub fn reopen_path_with_crs(
    path: &Path,
    layer: Option<&str>,
    saved: &[crate::Field],
    crs: Option<crate::raster::Crs>,
) -> Result<Box<dyn FeatureSource>> {
    open_path_at(path, layer.map(parquet::Layer::Saved), saved, crs)
}

fn open_path_at(
    path: &Path,
    layer: Option<parquet::Layer>,
    saved: &[crate::Field],
    crs: Option<crate::raster::Crs>,
) -> Result<Box<dyn FeatureSource>> {
    let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("layer").to_string();
    match ext(path).as_str() {
        "parquet" | "geoparquet" => parquet::open_any_path(path, &name, layer, crs),
        "fgb" => Ok(Box::new(fgb::FgbSource::open_path(path, &name)?)),
        "las" | "laz" => Ok(Box::new(lidar::LidarSource::open_path_with_crs(path, &name, crs)?)),
        "vpc" => {
            // A saved layer's colour fields are kept, though no tile the list names now has any.
            let colours = saved.iter().any(|f| f.name == "red");
            Ok(Box::new(lidar::LidarSource::open_vpc(path, &name, crs, colours)?))
        }
        #[cfg(not(target_arch = "wasm32"))]
        "gpkg" => Ok(Box::new(gpkg::GpkgSource::open(path, layer.map(parquet::Layer::name))?)),
        // Only large GeoJSON files are read in place (see `geojson`); `is_source_name` leaves
        // them out.
        #[cfg(not(target_arch = "wasm32"))]
        "geojson" | "json" => Ok(Box::new(geojson::GeoJsonSource::open_path_for_fields(path, &name, saved)?)),
        // Only large Shapefiles are read in place (see `shp`); `is_source_name` leaves them out.
        #[cfg(not(target_arch = "wasm32"))]
        "shp" => Ok(Box::new(shp::ShpSource::open_path(path, &name)?)),
        other => {
            let _ = (layer, saved);
            Err(DataError::Unsupported(other.to_string()))
        }
    }
}

/// Opens a file held in memory (a browser upload).
pub fn open_bytes(file_name: &str, bytes: Vec<u8>, layer: Option<&str>) -> Result<Box<dyn FeatureSource>> {
    open_shared(file_name, std::sync::Arc::new(bytes), layer)
}

/// File bytes shared without copying (a layer keeps them for reopening the source).
#[derive(Clone, Debug)]
pub struct Shared(pub std::sync::Arc<Vec<u8>>);

impl AsRef<[u8]> for Shared {
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

/// Opens a file held in memory, sharing its bytes rather than copying them.
pub fn open_shared(file_name: &str, bytes: std::sync::Arc<Vec<u8>>, layer: Option<&str>) -> Result<Box<dyn FeatureSource>> {
    open_shared_with_crs(file_name, bytes, layer, None)
}

/// Opens a shared upload, its LAS/LAZ or GeoParquet coordinates read in `crs` when given
/// ([`open_path_with_crs`]).
pub fn open_shared_with_crs(
    file_name: &str,
    bytes: std::sync::Arc<Vec<u8>>,
    layer: Option<&str>,
    crs: Option<crate::raster::Crs>,
) -> Result<Box<dyn FeatureSource>> {
    open_shared_at(file_name, bytes, layer.map(parquet::Layer::Listed), crs)
}

/// [`open_shared_with_crs`] for a layer opened before ([`reopen_path_with_crs`]).
pub fn reopen_shared_with_crs(
    file_name: &str,
    bytes: std::sync::Arc<Vec<u8>>,
    layer: Option<&str>,
    crs: Option<crate::raster::Crs>,
) -> Result<Box<dyn FeatureSource>> {
    open_shared_at(file_name, bytes, layer.map(parquet::Layer::Saved), crs)
}

fn open_shared_at(
    file_name: &str,
    bytes: std::sync::Arc<Vec<u8>>,
    layer: Option<parquet::Layer>,
    crs: Option<crate::raster::Crs>,
) -> Result<Box<dyn FeatureSource>> {
    let path = Path::new(file_name);
    let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("layer").to_string();
    let bytes = Shared(bytes);
    match ext(path).as_str() {
        "parquet" | "geoparquet" => parquet::open_any_shared(bytes, &name, layer, crs),
        "fgb" => Ok(Box::new(fgb::FgbSource::open_shared(bytes, &name)?)),
        "las" | "laz" => Ok(Box::new(lidar::LidarSource::open_bytes_with_crs(bytes.as_ref(), &name, crs)?)),
        "vpc" => Err(DataError::Format(crate::vpc::NEEDS_ITS_TILES.into())),
        // The desktop reads GeoPackages with SQLite (and its R-tree); the browser, which has no
        // SQLite, with the pure-Rust reader.
        #[cfg(not(target_arch = "wasm32"))]
        "gpkg" => Ok(Box::new(gpkg::GpkgSource::open_bytes(bytes.as_ref(), layer.map(parquet::Layer::name))?)),
        #[cfg(target_arch = "wasm32")]
        "gpkg" => Ok(Box::new(gpkg_mem::GpkgMemSource::open_shared(bytes, layer.map(parquet::Layer::name))?)),
        other => {
            let _ = layer;
            Err(DataError::Unsupported(other.to_string()))
        }
    }
}

/// Whether a web address names a file read in place by range: a FlatGeobuf or a GeoParquet.
/// Saved S3 connection and runtime service-login addresses are judged by the URL they wrap;
/// the original address remains the range reader's identity.
pub fn is_remote_name(url: &str) -> bool {
    let lower = crate::login_address::inner(crate::s3_address::inner(url)).to_ascii_lowercase();
    let path = lower.split(['?', '#']).next().unwrap_or(&lower);
    // `s3://` too: the app's fetchers check it and read it from its bucket's web address (signed
    // only for a connection that serves the bucket, see rustgis_tiles::s3).
    (lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("s3://"))
        && [".fgb", ".parquet", ".geoparquet"].iter().any(|e| path.ends_with(e))
}

/// A layer name from a web address: its file name without the extension.
fn url_name(url: &str) -> String {
    let url = crate::login_address::inner(crate::s3_address::inner(url));
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let file = path.rsplit('/').next().unwrap_or(path);
    let stem = file.rsplit_once('.').map(|(a, _)| a).unwrap_or(file);
    if stem.is_empty() { "layer".to_string() } else { stem.to_string() }
}

/// One attempt at opening a file by its web address from what is fetched of it so far: fails
/// with [`remote::NEED`] until its header (or footer) is in. See [`open_url`].
pub fn open_url_now(url: &str) -> Result<Box<dyn FeatureSource>> {
    open_url_now_in(url, None)
}

/// [`open_url_now`], a GeoParquet's coordinates read in `crs` when given, whatever it declares.
pub fn open_url_now_in(url: &str, crs: Option<crate::raster::Crs>) -> Result<Box<dyn FeatureSource>> {
    open_file_now(remote::file(url), crs)
}

/// [`open_url_now_in`] from `file`: a drive's reads note what they miss on the file it fetches for,
/// even after other files pushed it out of those kept.
fn open_file_now(file: std::sync::Arc<remote::Remote>, crs: Option<crate::raster::Crs>) -> Result<Box<dyn FeatureSource>> {
    open_file_for(file, false, crs)
}

fn open_file_for(file: std::sync::Arc<remote::Remote>, area: bool, crs: Option<crate::raster::Crs>) -> Result<Box<dyn FeatureSource>> {
    let url = crate::login_address::inner(crate::s3_address::inner(file.url()));
    let name = url_name(url);
    let lower = url.to_ascii_lowercase();
    let path = lower.split(['?', '#']).next().unwrap_or(&lower);
    if path.ends_with(".fgb") {
        Ok(Box::new(fgb::FgbSource::open_remote_for(file, &name, area)?))
    } else if path.ends_with(".parquet") || path.ends_with(".geoparquet") {
        Ok(Box::new(parquet::ParquetSource::open_remote_in(file, &name, crs)?))
    } else {
        Err(DataError::Unsupported(crate::diagnostics::message_with_address(
            url,
            "only FlatGeobuf and GeoParquet are read in place by address",
        )))
    }
}

/// Opens a file by its web address, fetching what it needs (off the caller's thread).
pub fn open_url(url: &str, done: Box<dyn FnOnce(Result<Box<dyn FeatureSource>>) + Send>) {
    open_url_in(url, None, done);
}

/// [`open_url`], a GeoParquet's coordinates read in `crs` when given ([`open_url_now_in`]).
pub fn open_url_in(url: &str, crs: Option<crate::raster::Crs>, done: Box<dyn FnOnce(Result<Box<dyn FeatureSource>>) + Send>) {
    let file = remote::file(url);
    let f = file.clone();
    remote::drive(file, std::sync::Arc::new(move || open_file_now(f.clone(), crs)), done);
}

/// [`open_url`], waiting for it (the command line and tools).
#[cfg(not(target_arch = "wasm32"))]
pub fn open_url_blocking(url: &str) -> Result<Box<dyn FeatureSource>> {
    open_url_blocking_in(url, None)
}

/// [`open_url_blocking`], a GeoParquet's coordinates read in `crs` when given ([`open_url_now_in`]).
#[cfg(not(target_arch = "wasm32"))]
pub fn open_url_blocking_in(url: &str, crs: Option<crate::raster::Crs>) -> Result<Box<dyn FeatureSource>> {
    let file = remote::file(url);
    let f = file.clone();
    remote::drive_blocking(file, std::sync::Arc::new(move || open_file_now(f.clone(), crs)))
}

/// A definition-query expression evaluated against decoded rows in file order.
pub struct AreaQuery {
    schema: Dataset,
    expression: crate::query::Expr,
    /// With an area measure, what a Definition Query on the same rows would refuse
    /// ([`AreaQuery::refusal`]): the schema has no rows to check when the filter is parsed, so
    /// each candidate is counted as it is decoded. Counts only, never the geometries.
    ambiguous: Option<std::sync::Mutex<crate::AreaAmbiguity>>,
}

impl AreaQuery {
    fn compile(src: &dyn FeatureSource, text: &str) -> Result<Self> {
        // Rows are filtered before there is a layer to number them, and the file's order isn't
        // the layer's: a row number here would pick other rows than on the layer.
        if crate::query::reads_row_number(text) {
            return Err(DataError::Format(
                "an area filter runs before the layer has row numbers, so it can't use @row_number: filter on a field instead".into(),
            ));
        }
        let info = src.info();
        let mut schema = Dataset::new(info.name.clone(), info.geometry_type, info.fields.clone());
        schema.crs = info.coordinate_system();
        schema.held_in = src.coord_crs();
        // `$area` reads a loop around a pole by the side its source says is inside (#1354).
        schema.polygon_on_left = src.polygon_on_left();
        let expression = crate::query::parse(text, &schema).map_err(DataError::Format)?;
        let ambiguous = crate::query::uses_area(&expression).then(|| std::sync::Mutex::new(crate::AreaAmbiguity::for_dataset(&schema)));
        Ok(Self { schema, expression, ambiguous })
    }

    fn matches(&self, feature: &Feature) -> bool {
        // Every candidate in the box counts, whether or not the expression reaches its measure.
        if let (Some(tally), Some(g)) = (&self.ambiguous, &feature.geometry) {
            tally.lock().unwrap_or_else(std::sync::PoisonError::into_inner).add(g);
        }
        let row = usize::try_from(feature.id.saturating_sub(1)).unwrap_or(usize::MAX);
        crate::query::matches_feature(&self.expression, &self.schema, feature, row)
    }

    /// Why a Definition Query measuring area would refuse the rows read, as it says it.
    fn refusal(&self) -> Option<String> {
        let message = self.ambiguous.as_ref()?.lock().unwrap_or_else(std::sync::PoisonError::into_inner).message()?;
        Some(format!("{}: {message}", self.schema.name))
    }
}

/// Reads an ordinary vector dataset within a box in the file's coordinates. The range driver
/// retries the reader as bytes land, on the fetcher's callback thread or the browser event loop.
/// `columns` are a GeoParquet's nested columns read as fields too ([`FeatureSource::read_columns`]),
/// and `crs` the system a GeoParquet's coordinates are read in whatever it declares.
pub fn read_url_extent(
    url: &str,
    extent: Extent,
    filter: Option<String>,
    columns: Vec<String>,
    crs: Option<crate::raster::Crs>,
    done: Box<dyn FnOnce(Result<(Dataset, ReadReport)>) + Send>,
) {
    let file = remote::file(url);
    let input = file.clone();
    let progress = crate::progress::current();
    remote::drive(
        file,
        std::sync::Arc::new(move || {
            read_area_with_progress(progress.clone(), || {
                let mut src = open_file_for(input.clone(), true, crs)?;
                read_columns_of(src.as_mut(), &columns)?;
                read_area(src.as_ref(), extent, filter.as_deref(), true)
            })
        }),
        done,
    );
}

/// Why `"columns"` is refused for a source that has no nested columns to read (#3889).
pub const ONLY_GEOPARQUET_COLUMNS: &str = "\"columns\" reads nested columns of a GeoParquet file only";

/// `src` reading the nested `columns` as fields too; refused for a source that has none to read.
fn read_columns_of(src: &mut dyn FeatureSource, columns: &[String]) -> Result<()> {
    if columns.is_empty() || src.read_columns(columns) {
        return Ok(());
    }
    Err(DataError::Format(ONLY_GEOPARQUET_COLUMNS.into()))
}

/// Reads the same area after a server or file that cannot be read by range was downloaded, with
/// the nested `columns` of a GeoParquet, in the system `crs` gives it.
pub fn read_downloaded_extent(
    url: &str,
    bytes: Vec<u8>,
    extent: Extent,
    filter: Option<&str>,
    columns: &[String],
    crs: Option<crate::raster::Crs>,
) -> Result<(Dataset, ReadReport)> {
    read_area_with_progress(crate::progress::current(), || {
        let name = url_name(url);
        let path = crate::login_address::inner(crate::s3_address::inner(url)).split(['?', '#']).next().unwrap_or(url);
        let lower = path.to_ascii_lowercase();
        if lower.ends_with(".fgb") {
            let mut src = fgb::FgbSource::open_area_bytes(bytes, &name)?;
            read_columns_of(&mut src, columns)?;
            read_area(&src, extent, filter, false)
        } else if lower.ends_with(".parquet") || lower.ends_with(".geoparquet") {
            let mut src = parquet::ParquetSource::open_shared_in(Shared(std::sync::Arc::new(bytes)), &name, crs)?;
            read_columns_of(&mut src, columns)?;
            read_area(&src, extent, filter, false)
        } else {
            Err(DataError::Unsupported(crate::diagnostics::message_with_address(
                url,
                "only FlatGeobuf and GeoParquet are read by area from an address",
            )))
        }
    })
}

fn read_area_with_progress(
    progress: Option<std::sync::Arc<dyn crate::progress::Probe>>,
    read: impl FnOnce() -> Result<(Dataset, ReadReport)>,
) -> Result<(Dataset, ReadReport)> {
    struct AreaProgress {
        still: Option<remote::Still>,
        progress: Option<std::sync::Arc<dyn crate::progress::Probe>>,
    }
    impl crate::progress::Probe for AreaProgress {
        fn cancelled(&self) -> bool {
            self.still.as_ref().is_some_and(|still| !still()) || self.progress.as_ref().is_some_and(|p| p.cancelled())
        }
        fn begin(&self, total: u64) {
            if let Some(p) = &self.progress {
                p.begin(total);
            }
        }
        fn advance(&self, n: u64) {
            if let Some(p) = &self.progress {
                p.advance(n);
            }
        }
    }
    let probe = AreaProgress { still: remote::current_still(), progress };
    let _guard = crate::progress::install(Some(std::sync::Arc::new(probe)));
    crate::progress::check()?;
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(read))
        .unwrap_or_else(|payload| Err(DataError::Format(crate::incident::bug("Reading the area", payload.as_ref()))))
}

fn read_area(src: &dyn FeatureSource, extent: Extent, filter: Option<&str>, ranged: bool) -> Result<(Dataset, ReadReport)> {
    let req = Request { extent: Some(extent), own: Some((src.coord_crs(), extent)), limit: MAX_LIMIT };
    let filter = filter.filter(|s| !s.trim().is_empty()).map(|text| AreaQuery::compile(src, text)).transpose()?;
    let mut batch = src.read_url_area(&req, filter.as_ref())?;
    if let Some(why) = filter.as_ref().and_then(AreaQuery::refusal) {
        return Err(DataError::Format(why));
    }
    // The features without a location the reader counted, said below with the unreadable rows.
    fn unlocated(n: &crate::loss::Note) -> Option<u64> {
        n.tally.as_ref().filter(|t| t.counted == crate::loss::Counted::RowsWithoutGeometry).map(|t| t.count.unwrap_or(0))
    }
    let without_location: u64 = batch.notes.iter().filter_map(unlocated).sum();
    batch.notes.retain(|n| unlocated(n).is_none());
    let (ds, mut report) = finish_extent(src, batch, read_budget::bytes(), "box")?;
    report.messages.extend(area_losses_note(&ds.name, without_location, report.skipped));
    let method = if ranged { "read by range" } else { "read after downloading the whole file" };
    let count = ds.features.len();
    let noun = if count == 1 { "feature" } else { "features" };
    report
        .messages
        .push(crate::loss::Note::plain(format!("{}: {count} {noun} {method}; the layer holds only the requested area", ds.name)));
    Ok((ds, report))
}

/// What reads a Parquet table by its web address, by range with only the columns `fields` names
/// ([`parquet::read_table_now`], #3539), and the file it reads.
type TableWork = std::sync::Arc<dyn Fn() -> Result<Option<(Dataset, ReadReport)>> + Send + Sync>;
fn table_work(url: &str, fields: Option<Vec<String>>) -> (std::sync::Arc<remote::Remote>, TableWork) {
    let file = remote::file(url);
    let (f, name) = (file.clone(), url_name(file.url()));
    (
        file,
        std::sync::Arc::new(move || {
            // Caught on the desktop wherever a round runs (the read's thread, or a fetch's): a bug must
            // not leave its read waiting forever, so it ends the read with the bug's message. A round
            // that asked for parts before it panicked has those fetched first, and a later round
            // ends the read. The browser's build aborts on a panic, so nothing is caught there.
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| parquet::read_table_now(&f, &name, fields.as_deref())))
                .unwrap_or_else(|payload| Err(crate::DataError::Format(crate::incident::bug("Reading the table", payload.as_ref()))))
        }),
    )
}

/// A Parquet table by its web address, read by range with only the columns `fields` names
/// ([`parquet::read_table_now`], #3539). As [`remote::drive`] runs it, the first read (parts
/// already fetched decoded) is on the caller's thread, and the reads after it as the fetches land.
/// A read's decode runs to its end once started: a `remote::Still` stops only the fetches between
/// reads. `done` gets `None` for a file with a geometry column.
pub fn read_table_url(url: &str, fields: Option<Vec<String>>, done: Box<dyn FnOnce(Result<Option<(Dataset, ReadReport)>>) + Send>) {
    let (file, work) = table_work(url, fields);
    remote::drive(file, work, done);
}

/// [`read_table_url`], waiting for it: `None` for a file with a geometry column.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_table_url_blocking(url: &str, fields: Option<Vec<String>>) -> Result<Option<(Dataset, ReadReport)>> {
    let (file, work) = table_work(url, fields);
    remote::drive_blocking(file, work)
}

/// What a [`query_url`] read: the fields (the file's, then the nested columns asked for) and the
/// rows.
pub type Queried = (Vec<crate::Field>, Batch);

fn query_now(file: &std::sync::Arc<remote::Remote>, columns: &[String], req: &Request) -> Result<Queried> {
    let cols: Vec<&str> = columns.iter().map(String::as_str).collect();
    let src = parquet::ParquetSource::open_remote(file.clone(), &url_name(file.url()))?.with_columns(&cols).exact();
    // A caller takes the rows' places for longitude/latitude, and has no notices.
    if let Some(why) = src.refusal() {
        return Err(DataError::Format(format!("GeoParquet: {why}")));
    }
    let batch = src.read(req)?;
    Ok((src.info().fields.clone(), batch))
}

/// Reads the rows of a GeoParquet by its web address that a request matches, with nested
/// columns (`assets.data.href`) as fields too: a catalog's index read in place, fetching what it
/// needs (off the caller's thread).
pub fn query_url(url: &str, columns: Vec<String>, req: Request, done: Box<dyn FnOnce(Result<Queried>) + Send>) {
    let file = remote::file(url);
    let f = file.clone();
    remote::drive(file, std::sync::Arc::new(move || query_now(&f, &columns, &req)), done);
}

/// [`query_url`], waiting for it (the command line and tools).
#[cfg(not(target_arch = "wasm32"))]
pub fn query_url_blocking(url: &str, columns: Vec<String>, req: Request) -> Result<Queried> {
    let file = remote::file(url);
    let f = file.clone();
    remote::drive_blocking(file, std::sync::Arc::new(move || query_now(&f, &columns, &req)))
}

/// Reads the points of a GeoParquet by its web address in an extent, with a list column's
/// vectors (see [`parquet::read_vectors`]), fetching what it needs (off the caller's thread).
pub fn vectors_url(
    url: &str,
    extent: Extent,
    column: String,
    limits: (usize, usize),
    done: Box<dyn FnOnce(Result<parquet::Vectors>) + Send>,
) {
    let file = remote::file(url);
    let f = file.clone();
    remote::drive(file, std::sync::Arc::new(move || parquet::read_vectors(&f, &extent, &column, limits.0, limits.1)), done);
}

/// [`vectors_url`], waiting for it (the command line and tools).
#[cfg(not(target_arch = "wasm32"))]
pub fn vectors_url_blocking(url: &str, extent: Extent, column: String, limits: (usize, usize)) -> Result<parquet::Vectors> {
    let file = remote::file(url);
    let f = file.clone();
    remote::drive_blocking(file, std::sync::Arc::new(move || parquet::read_vectors(&f, &extent, &column, limits.0, limits.1)))
}

/// Reads a request, fetching what a source read by its web address needs, and waiting for it.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_blocking(src: &std::sync::Arc<dyn FeatureSource>, req: &Request) -> Result<Batch> {
    match src.remote() {
        Some(file) => {
            let (s, r) = (src.clone(), *req);
            remote::drive_blocking(file, std::sync::Arc::new(move || s.read(&r)))
        }
        None => src.read(req),
    }
}

/// A source whose reads wait for the bytes a source by its web address needs (tools and Load
/// All Features on the desktop).
#[cfg(not(target_arch = "wasm32"))]
pub struct Fetching(pub std::sync::Arc<dyn FeatureSource>);

#[cfg(not(target_arch = "wasm32"))]
impl FeatureSource for Fetching {
    fn info(&self) -> &SourceInfo {
        self.0.info()
    }

    fn coord_crs(&self) -> crate::raster::Crs {
        self.0.coord_crs()
    }

    fn reads_own_box(&self) -> bool {
        self.0.reads_own_box()
    }

    fn lost_to_crs(&self) -> bool {
        self.0.lost_to_crs()
    }

    fn polygon_on_left(&self) -> bool {
        self.0.polygon_on_left()
    }

    fn text_encoding(&self) -> &'static str {
        self.0.text_encoding()
    }

    fn skipped_at_open(&self) -> usize {
        self.0.skipped_at_open()
    }

    fn field_range(&self, field: &str) -> Option<(f64, f64)> {
        self.0.field_range(field)
    }

    fn holds_more_than(&self, n: u64) -> Option<bool> {
        self.0.holds_more_than(n)
    }

    fn window_row_order(&self, batch: &Batch) -> Option<WindowRowOrder> {
        self.0.window_row_order(batch)
    }

    fn says_unplaced_at_open(&self) -> bool {
        self.0.says_unplaced_at_open()
    }

    fn read(&self, req: &Request) -> Result<Batch> {
        read_blocking(&self.0, req)
    }

    /// The source's own, when this holds it alone; a source shared with another holder can't be
    /// changed under it, and says so.
    fn assign_crs(&mut self, crs: crate::raster::Crs) -> Result<bool> {
        match std::sync::Arc::get_mut(&mut self.0) {
            Some(source) => source.assign_crs(crs),
            None => Err(DataError::Format(format!("{}: a shared source can't be given a coordinate system", self.0.info().name))),
        }
    }
}

/// A source read for only some of its fields and no geometry ([`materialize_fields`]).
struct FieldsOnly<'a> {
    source: &'a dyn FeatureSource,
    keep: &'a [usize],
    /// The source's, listing only the fields kept.
    info: SourceInfo,
}

impl FeatureSource for FieldsOnly<'_> {
    fn info(&self) -> &SourceInfo {
        &self.info
    }

    fn coord_crs(&self) -> crate::raster::Crs {
        self.source.coord_crs()
    }

    fn lost_to_crs(&self) -> bool {
        self.source.lost_to_crs()
    }

    fn polygon_on_left(&self) -> bool {
        self.source.polygon_on_left()
    }

    fn text_encoding(&self) -> &'static str {
        self.source.text_encoding()
    }

    fn skipped_at_open(&self) -> usize {
        self.source.skipped_at_open()
    }

    /// Read whole through [`FeatureSource::visit_whole_rows_with_workspace`], never a chunk at a time.
    fn visits_chunks(&self) -> bool {
        true
    }

    fn visit_chunks(&self, _extent: Option<Extent>, _bytes: usize, _visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>) -> Result<Batch> {
        Err(DataError::Format(format!("{}: a read of some fields is read whole", self.info.name)))
    }

    fn visit_whole_rows_with_workspace(
        &self,
        check_workspace: &dyn Fn(usize) -> Result<()>,
        workspace_left: &dyn Fn() -> usize,
        visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
    ) -> Option<Result<Batch>> {
        self.source.visit_whole_fields_with_workspace(self.keep, check_workspace, workspace_left, visit)
    }

    fn visit_whole_rows_in_parts(
        &self,
        check_workspace: &dyn Fn(usize) -> Result<()>,
        workspace_left: &dyn Fn() -> usize,
        visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
        parts: &mut dyn FnMut(crate::columns::BuiltRows, usize) -> Result<()>,
    ) -> Option<Result<Batch>> {
        self.source.visit_whole_fields_in_parts(self.keep, check_workspace, workspace_left, visit, parts)
    }

    fn read(&self, _req: &Request) -> Result<Batch> {
        Err(DataError::Format(format!("{}: a read of some fields is read whole", self.info.name)))
    }

    /// Refused rather than left as it is: it reads its source through a shared reference, which a
    /// system can't be given through.
    fn assign_crs(&mut self, _crs: crate::raster::Crs) -> Result<bool> {
        Err(DataError::Format(format!("{}: a read of some fields can't be given a coordinate system", self.info.name)))
    }
}

/// [`materialize`] of only the fields at `keep` (places in the source's fields, in ascending
/// order) and no geometry, for a source that can leave the rest unread
/// ([`FeatureSource::reads_fields_alone`]): a tool that reads a few fields of a large layer and
/// nothing else, as Summary Statistics does, then reads only those. The dataset lists those
/// fields alone, its rows in the order a whole read gives them. `None` for a source that can't,
/// or places that aren't the source's, which a caller reads whole instead.
pub fn materialize_fields(src: &dyn FeatureSource, keep: &[usize]) -> Option<Result<(Dataset, ReadReport)>> {
    if !reads_fields(src, keep) {
        return None;
    }
    let all = &src.info().fields;
    let mut info = src.info().clone();
    info.fields = keep.iter().filter_map(|&k| all.get(k).cloned()).collect();
    Some(materialize(&FieldsOnly { source: src, keep, info }))
}

/// Whether [`materialize_fields`] reads the fields at `keep` of `src`.
pub fn reads_fields(src: &dyn FeatureSource, keep: &[usize]) -> bool {
    src.reads_fields_alone() && src.remote().is_none() && keep.is_sorted() && keep.iter().all(|&k| k < src.info().fields.len())
}

/// The vector layers in a file: the feature tables of a GeoPackage, or the one layer of others.
pub fn layers(path: &Path) -> Result<Vec<String>> {
    match ext(path).as_str() {
        #[cfg(not(target_arch = "wasm32"))]
        "gpkg" => gpkg::layers(path),
        // A file of several geometry columns lists them, each a layer of its own, as one does whose
        // main column can't be read but another can.
        "parquet" | "geoparquet" => match parquet::geometry_columns(path)? {
            columns if columns.names.len() > 1 || (!columns.main && !columns.names.is_empty()) => Ok(columns.names),
            columns => {
                let name = open_path(path, None)?.info().name.clone();
                // A file named as a geometry column of its that can't be read lists its main one's
                // name: its own would name that column.
                Ok(if columns.unread.contains(&name) && !columns.names.is_empty() { columns.names } else { vec![name] })
            }
        },
        _ => Ok(vec![open_path(path, None)?.info().name.clone()]),
    }
}

/// Reads a whole source into a dataset: a chunk at a time up to [`read_budget::bytes`] where the
/// source can, otherwise in one read up to [`MAX_LIMIT`]. A larger source, or an incomplete read,
/// is refused.
pub fn materialize(src: &dyn FeatureSource) -> Result<(Dataset, ReadReport)> {
    materialize_within(src, None)
}

/// [`materialize`] for a caller that can hold only `budget` bytes of features: a larger source is
/// refused with the error `refusal`. It is refused before it is read when the count it gives says
/// its rows alone are larger, or with their values for a source read at once, which holds them as
/// values: one read a part at a time keeps them packed, typed or in a dictionary, a byte a value
/// or less, so only what it reads counts them. A source that can be walked whole a chunk at a time
/// ([`FeatureSource::visits_extent_chunks`], a GeoJSON read in place too) is refused as soon as
/// what is read passes the budget, having held no more than a chunk, or one larger feature, past
/// it. A file by its web address that can't be walked is refused before it is read, as neither its
/// count nor its size says what its geometry and text decode to. Any other source read at once
/// can't be stopped partway: it is measured once read.
pub fn materialize_up_to(src: &dyn FeatureSource, budget: u64, refusal: &str) -> Result<(Dataset, ReadReport)> {
    let info = src.info();
    let in_parts = src.visits_chunks() || src.visits_extent_chunks();
    let values = if in_parts { 0 } else { info.fields.len().saturating_mul(std::mem::size_of::<crate::Value>()) };
    let row = std::mem::size_of::<Feature>().saturating_add(values);
    let over = |rows: &u64| *rows > budget && !fits_despite_count(src, budget, row as u64);
    if let Some(rows) = info.count.map(|n| n.saturating_mul(row as u64)).filter(over) {
        return Err(needing(DataError::Format(refusal.to_string()), Need::AtLeast(rows)));
    }
    if src.remote().is_some() && !src.visits_extent_chunks() {
        return Err(DataError::Format(format!(
            "{}: a file read by its web address can't be read whole within a memory limit: download it and add the file, or use the desktop app",
            info.name
        )));
    }
    materialize_within(src, Some((budget, refusal)))
}

/// Whether a source whose count is past `budget` has no more rows of `row` bytes than fit it: one
/// that says its count may be wrong (a GeoPackage's kept count, [`FeatureSource::holds_more_than`])
/// is asked, so a count left too high by another program doesn't refuse a table that fits.
fn fits_despite_count(src: &dyn FeatureSource, budget: u64, row: u64) -> bool {
    src.holds_more_than(budget / row.max(1)) == Some(false)
}

/// A complete read. A caller's own limit includes its refusal text and covers sources that can
/// only be walked by extent, and sources that must be measured after a read at once.
fn materialize_within(src: &dyn FeatureSource, limit: Option<(u64, &str)>) -> Result<(Dataset, ReadReport)> {
    let (batch, held, scratch) = if src.visits_chunks() || (limit.is_some() && src.visits_extent_chunks()) {
        // Held until the read ends, so a read starting meanwhile plans for what is left.
        let (reserved, text);
        let (budget, refusal) = match limit {
            Some((budget, refusal)) => (budget, Some(refusal)),
            None => {
                reserved = read_budget::reserve();
                text = whole_read_refusal(src.info(), reserved.bytes(), reserved.cap());
                (reserved.bytes(), Some(text.as_str()))
            }
        };
        let (batch, held) = read_chunks(src, budget, refusal)?;
        (batch, Some(held), None)
    } else {
        // An extent-only source can supply its rows directly while retaining the row cap
        // it had when read at once. Its export and view routing still use the old capability.
        if src.visits_extent_chunks() {
            check_read_at_once_count(src.info())?;
            let builder = crate::columns::ReadBuilder::new(&src.info().fields);
            let reserved = read_budget::reserve();
            let budget = usize::try_from(reserved.bytes()).unwrap_or(usize::MAX);
            let too_large = || DataError::Format(whole_read_refusal(src.info(), budget as u64, reserved.cap()));
            if let Some(result) = read_whole_rows(src, builder, budget, too_large, None) {
                let (batch, held) = result?;
                check_read_at_once_summary(src.info(), &batch, held.len())?;
                return materialize_batch(src, batch, Some(held), None);
            }
        }
        let batch = read_at_once(src)?;
        let mut scratch = None;
        if let Some((budget, refusal)) = limit {
            let estimate = chunk_memory::features_bytes(&batch.features).max(crate::Features::held_bytes_for_rows(&batch.features)) as u64;
            if estimate > budget {
                return Err(DataError::Format(refusal.to_string()));
            }
            // Typing a part's numbers needs their buffers while its values are still held.
            scratch = Some(usize::try_from(budget - estimate).unwrap_or(usize::MAX));
        }
        (batch, None, scratch)
    };
    materialize_batch(src, batch, held, scratch)
}

/// Reads every matching feature and any rows without geometry, within the row and memory caps.
/// An extent read can refuse a request a chunked whole read could satisfy: it has a row cap
/// and holds read buffers across groups. On a source that can be walked, retry with the
/// whole reader and its memory budget. When the whole read is refused for the budget too, the area
/// read's error is given ([`area_or_whole`]); any other failure of the whole read is given as it
/// is. Cancellation stops either path.
pub fn materialize_extent(src: &std::sync::Arc<dyn FeatureSource>, req: &Request) -> Result<(Dataset, ReadReport)> {
    match materialize_bounded_extent(src, req) {
        Err(error) if src.visits_chunks() && !matches!(error, DataError::Cancelled) => {
            crate::progress::check()?;
            materialize(src.as_ref()).map_err(|whole| area_or_whole(error, whole))
        }
        result => result,
    }
}

/// The error of an area read that failed (`area`) and the whole read tried after it (`whole`).
/// When the whole read was refused for the budget, the area read's error says what to make
/// smaller, where the refusal would tell someone who is clipping to clip first; if the area read
/// was refused for the same budget, where it is changed is said too. Any other failure of the
/// whole read (Cancel, a damaged file) is its own, and given as it is.
fn area_or_whole(area: DataError, whole: DataError) -> DataError {
    let refused = matches!(&whole, DataError::Format(text) if text.contains(&format!("{WHOLE_READ_ADVICE}, or change the cap in")));
    if !refused {
        return whole;
    }
    match area {
        DataError::Format(text) if text.contains(AREA_OVER_BUDGET) => {
            DataError::Format(format!("{text}, or change the read budget in {}", budget_setting()))
        }
        area => area,
    }
}

/// What an area read past the whole-read budget says ([`read_budget::bytes`]), so
/// [`area_or_whole`] and the engine can tell it from the other ways an area read fails.
pub const AREA_OVER_BUDGET: &str = "the requested area exceeds the read budget";

/// What an area read refused for its size ([`materialize_extent`]) says to make smaller, after
/// "use a smaller": the area Clip asked for. A tool that asks for another layer's area says what
/// that is in its place.
pub const CLIP_AREA: &str = "clip area";

fn materialize_bounded_extent(src: &std::sync::Arc<dyn FeatureSource>, req: &Request) -> Result<(Dataset, ReadReport)> {
    let budget = read_budget::bytes();
    #[cfg(not(target_arch = "wasm32"))]
    let batch = if let Some(file) = src.remote() {
        let (src, req) = (src.clone(), *req);
        let probe = crate::progress::current();
        remote::drive_blocking(
            file,
            std::sync::Arc::new(move || {
                // A range can resume the read on the fetcher's thread.
                let _progress = crate::progress::install(probe.clone());
                src.read_complete_extent(&req)
            }),
        )?
    } else {
        src.read_complete_extent(req)?
    };
    #[cfg(target_arch = "wasm32")]
    let batch = src.read_complete_extent(req)?;
    finish_extent(src.as_ref(), batch, budget, CLIP_AREA)
}

/// The rows of a complete area read, held within `budget`; `smaller` names what to make smaller
/// when they aren't (the box drawn, or the area clipped to).
fn finish_extent(src: &dyn FeatureSource, batch: Batch, budget: u64, smaller: &str) -> Result<(Dataset, ReadReport)> {
    if !batch.complete || batch.features.len() > MAX_LIMIT {
        return Err(DataError::Format(format!("{}: the requested area exceeds the {MAX_LIMIT} {FEATURE_READ_LIMIT}", src.info().name)));
    }
    let estimate = chunk_memory::features_bytes(&batch.features).max(crate::Features::held_bytes_for_rows(&batch.features)) as u64;
    if estimate > budget {
        return Err(DataError::Format(format!("{}: {AREA_OVER_BUDGET}; use a smaller {smaller}", src.info().name)));
    }
    // Typing a part's numbers needs their buffers while its values are still held.
    let scratch = usize::try_from(budget - estimate).unwrap_or(usize::MAX);
    materialize_batch(src, batch, None, Some(scratch))
}

fn materialize_batch(
    src: &dyn FeatureSource,
    mut batch: Batch,
    held: Option<crate::Features>,
    scratch: Option<usize>,
) -> Result<(Dataset, ReadReport)> {
    let ds = batch_dataset(src, std::mem::take(&mut batch.features), held, scratch)?;
    let report = finish_batch(src, &ds, batch)?;
    Ok((ds, report))
}

/// The report of a whole read of `ds`.
fn finish_batch(src: &dyn FeatureSource, ds: &Dataset, batch: Batch) -> Result<ReadReport> {
    let mut report = batch_report(src, batch);
    // The features kept with a place that can't be given in longitude/latitude, said once, as a
    // file read whole says them; a source that said them when it was opened isn't counted again.
    if !src.says_unplaced_at_open() {
        let notes = ds.kept_unplaced_notes().map_err(DataError::of_conversion)?;
        report.messages.extend(notes.into_iter().map(|n| n.prefixed(&ds.name)));
    }
    Ok(report)
}

/// [`materialize_extent`] a piece at a time ([`FeatureSource::visit_complete_extent`]), for a
/// caller that keeps none of the features: each piece goes to `visit` as a dataset holding its
/// rows as [`materialize_extent`] would hold them, and once every piece is visited, the read's
/// report says what the whole read's would. So what is held at once is a piece, not the area.
/// A source with no such read, or one whose read fails before its first piece other than for a
/// Cancel, is read as [`materialize_extent`] reads it, and visited as one piece.
pub fn visit_extent(
    src: &std::sync::Arc<dyn FeatureSource>,
    req: &Request,
    bytes: usize,
    visit: &mut dyn FnMut(Dataset) -> Result<()>,
) -> Result<ReadReport> {
    let mut visited = false;
    // What the pieces' places count, to say as one read says them.
    let mut places: Option<crate::ReadPlaces> = None;
    let read = if src.remote().is_some() {
        None
    } else {
        src.visit_complete_extent(req, bytes, &mut |features| {
            visited = true;
            let ds = batch_dataset(src.as_ref(), features, None, None)?;
            if !src.says_unplaced_at_open()
                && let Some(counted) = ds.unplaced_places().map_err(DataError::of_conversion)?
            {
                places.get_or_insert_with(Default::default).add(counted);
            }
            visit(ds)
        })
    };
    match read {
        // A read that thinned what it matched (past the feature limit) gave its visitor only part
        // of the area: refused, as the whole read refuses it ([`finish_extent`]).
        Some(Ok(batch)) if !batch.complete => {
            Err(DataError::Format(format!("{}: the requested area exceeds the {MAX_LIMIT} {FEATURE_READ_LIMIT}", src.info().name)))
        }
        Some(Ok(batch)) => {
            let mut report = batch_report(src.as_ref(), batch);
            if let Some(places) = places {
                let notes = places.notes(src.coord_crs());
                report.messages.extend(notes.map(|n| n.prefixed(&src.info().name)));
            }
            Ok(report)
        }
        Some(Err(e)) if visited || matches!(e, DataError::Cancelled) => Err(e),
        _ => {
            let (ds, report) = materialize_extent(src, req)?;
            visit(ds)?;
            Ok(report)
        }
    }
}

/// [`materialize`] a piece at a time ([`FeatureSource::visit_chunks`]), for a caller that keeps
/// none of the features: each piece goes to `visit` as a dataset holding its rows as [`materialize`]
/// would hold them, and once every piece is visited, the read's report says what the whole read's
/// would. So what is held at once is a piece, not the whole layer.
/// A source that cannot visit chunks falls back to [`materialize`], visited as one piece.
pub fn visit_whole(
    src: &std::sync::Arc<dyn FeatureSource>,
    bytes: usize,
    visit: &mut dyn FnMut(Dataset) -> Result<()>,
) -> Result<ReadReport> {
    let mut visited = false;
    let mut places: Option<crate::ReadPlaces> = None;
    let read = if src.remote().is_none() && (src.visits_chunks() || src.visits_extent_chunks()) {
        Some(src.visit_chunks(None, bytes.max(1), &mut |features| {
            visited = true;
            let ds = batch_dataset(src.as_ref(), features, None, None)?;
            if !src.says_unplaced_at_open()
                && let Some(counted) = ds.unplaced_places().map_err(DataError::of_conversion)?
            {
                places.get_or_insert_with(Default::default).add(counted);
            }
            visit(ds)
        }))
    } else {
        None
    };
    match read {
        Some(Ok(batch)) if !batch.complete => Err(DataError::Format(format!("{}: the read did not reach every feature", src.info().name))),
        Some(Ok(batch)) => {
            let mut report = batch_report(src.as_ref(), batch);
            if let Some(places) = places {
                let notes = places.notes(src.coord_crs());
                report.messages.extend(notes.map(|n| n.prefixed(&src.info().name)));
            }
            Ok(report)
        }
        Some(Err(e)) if visited || matches!(e, DataError::Cancelled) => Err(e),
        _ => {
            let (ds, report) = materialize(src.as_ref())?;
            visit(ds)?;
            Ok(report)
        }
    }
}

/// The dataset of an area read's `features` ([`visit_extent`]), named and typed as the source
/// says, in its own system: with none, what a piece of it looks like.
pub fn extent_dataset(src: &dyn FeatureSource, features: Vec<Feature>) -> Result<Dataset> {
    batch_dataset(src, features, None, None)
}

/// The dataset of a read's `features` (or the rows `held` for them), named and typed as the
/// source says, in its own system, its numbers typed within `scratch` bytes (if given).
fn batch_dataset(
    src: &dyn FeatureSource,
    features: Vec<Feature>,
    held: Option<crate::Features>,
    scratch: Option<usize>,
) -> Result<Dataset> {
    let info = src.info();
    let mut ds = Dataset::new(info.name.clone(), info.geometry_type, info.fields.clone());
    ds.crs = info.coordinate_system();
    // A shape with no place in longitude/latitude is kept as the source holds it
    // ([`Reproject::place`]), so only a source that says it lost features to its system leaves
    // Define Projection unable to place them.
    ds.crs_incomplete = src.lost_to_crs();
    ds.zm_dropped = info.zm_dropped;
    ds.polygon_on_left = src.polygon_on_left();
    ds.features = match held {
        Some(held) => held,
        None => {
            let width = features.iter().map(|f| f.attrs.len()).max().unwrap_or(0);
            let mut held = crate::Features::default();
            held.try_extend_read(features, width, scratch)
                .map_err(|_| DataError::Format(format!("{}: not enough memory to read the whole layer", info.name)))?;
            held
        }
    };
    // Held as the source gives its features, in its own system.
    ds.held_in = src.coord_crs();
    ds.record_vertical(info.crs_block.clone());
    if ds.geometry_type == GeometryType::None
        && let Some(g) = ds.features.rows().find_map(|f| f.geometry())
    {
        ds.geometry_type = g.kind();
    }
    Ok(ds)
}

/// Says in `report` the rows a whole read of `src` left out that nothing has said yet: those it
/// skipped while it read, not those it left out at open, which its notes at open say already
/// (a GeoJSON file's unreadable geometry). A caller that hands a read on as it is, rather than as
/// Load All Features says it, calls this so the rows aren't left out silently.
pub fn say_skipped(src: &dyn FeatureSource, report: &mut ReadReport) {
    let text = match report.skipped.saturating_sub(src.skipped_at_open()) {
        0 => return,
        1 => "1 row couldn't be read and was left out".to_string(),
        n => format!("{n} rows couldn't be read and were left out"),
    };
    report.messages.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedFeature, text).prefixed(&src.info().name));
}

/// What a read says beside its features: rows skipped, values unread or rounded, the source's
/// notes and the batch's.
fn batch_report(src: &dyn FeatureSource, batch: Batch) -> ReadReport {
    let info = src.info();
    let Batch { skipped, unread_dates, rounded_dates, null_text, notes, not_utf8, .. } = batch;
    let rounded = rounded_dates_note(&info.fields, &rounded_dates);
    let unread_dates = unread_dates_note(&info.fields, &unread_dates);
    let mut report = ReadReport {
        skipped: skipped + src.skipped_at_open(),
        messages: info.notes.clone().prefixed(&info.name),
        synced: None,
        unread_dates: unread_dates.clone(),
        rounded_dates: rounded.clone(),
        extrusion: None,
        columns_lacking: None,
        split: Vec::new(),
        alone: None,
    };
    let null_text = null_text_note(&info.fields, &null_text);
    let not_utf8 = not_utf8_note(&info.fields, &not_utf8, src.text_encoding());
    report.messages.extend(unread_dates.into_iter().chain(rounded).chain(null_text).map(|n| n.prefixed(&info.name)));
    report.messages.extend(notes.prefixed(&info.name));
    report.messages.extend(not_utf8.into_iter().map(|n| n.prefixed(&info.name)));
    report
}

/// Every feature of a source in one read, with the rows it skipped and the values it counted
/// ([`Batch::unread_dates`]), refusing a source over [`MAX_LIMIT`] and an incomplete read.
fn read_at_once(src: &dyn FeatureSource) -> Result<Batch> {
    let info = src.info();
    check_read_at_once_count(info)?;
    let batch = src.read(&Request::all())?;
    check_read_at_once_summary(info, &batch, batch.features.len())?;
    Ok(batch)
}

fn too_many_at_once(info: &SourceInfo, count: u64) -> DataError {
    DataError::Format(format!("{}: the layer has {count} features, more than the {MAX_LIMIT} {READ_AT_ONCE}", info.name))
}

fn check_read_at_once_count(info: &SourceInfo) -> Result<()> {
    if let Some(n) = info.count.filter(|n| *n > MAX_LIMIT as u64) {
        return Err(too_many_at_once(info, n));
    }
    Ok(())
}

fn check_read_at_once_summary(info: &SourceInfo, batch: &Batch, rows: usize) -> Result<()> {
    if !batch.complete || rows > MAX_LIMIT {
        if batch.matched > MAX_LIMIT as u64 {
            return Err(too_many_at_once(info, batch.matched));
        }
        return Err(DataError::Format(format!(
            "{}: could not read the whole source ({} of {} features; read limit {MAX_LIMIT})",
            info.name, rows, batch.matched
        )));
    }
    // Preserve Load All Features' conservative refusal when the source cannot give a count.
    if info.count.is_none() && rows >= MAX_LIMIT {
        return Err(DataError::Format(format!("{}: the layer has more features than the {MAX_LIMIT} {READ_AT_ONCE}", info.name)));
    }
    Ok(())
}

/// What `count` rows alone hold, when that is more than a whole read's `budget`: the count by
/// which [`read_chunks`] refuses a read before reading it.
fn rows_past_budget(count: u64, budget: u64) -> Option<u64> {
    Some(count.saturating_mul(std::mem::size_of::<Feature>() as u64)).filter(|&rows| rows > budget)
}

/// Refuses a whole read of `count` rows of the layer `name` before its source is opened, as
/// [`read_chunks`] refuses it once opened: for a source whose opening costs work that the refusal
/// would waste (a Shapefile's spatial index, built on disk).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn refuse_rows_before_open(name: &str, count: u64) -> Result<()> {
    let reserved = read_budget::reserve();
    match rows_past_budget(count, reserved.bytes()) {
        Some(rows) => Err(needing(DataError::Format(whole_read_refusal_of(name, reserved.bytes(), reserved.cap())), Need::AtLeast(rows))),
        None => Ok(()),
    }
}

/// Every feature of a source that can be read a chunk at a time, with the rows it skipped and the
/// values it counted, refusing the source once its features would hold more than `budget` bytes,
/// with the error `refusal` when given.
fn read_chunks(src: &dyn FeatureSource, budget: u64, refusal: Option<&str>) -> Result<(Batch, crate::Features)> {
    let info = src.info();
    let row_bytes = std::mem::size_of::<Feature>() as u64;
    let too_large = || whole_read_budget_error(info, budget, refusal);
    let no_memory = || DataError::Format(format!("{}: not enough memory to read the whole layer", info.name));
    // A count that alone is too many rows is refused before reading. It isn't trusted to size the
    // rows: a file's header can claim any count.
    if let Some(rows) = info.count.and_then(|n| rows_past_budget(n, budget)).filter(|_| !fits_despite_count(src, budget, row_bytes)) {
        return Err(needing(too_large(), Need::AtLeast(rows)));
    }
    let builder = crate::columns::ReadBuilder::new(&info.fields);
    let limit = usize::try_from(budget).unwrap_or(usize::MAX);
    if let Some(result) = read_whole_rows(src, builder, limit, too_large, None) {
        return result;
    }
    let refused = std::cell::Cell::new(None);
    // Each chunk is kept as columns as it comes (#2431), so the rows a chunk was read as are freed
    // before the next is read, and the layer is never held as rows and columns at once.
    let mut features = crate::Features::default();
    let mut counted = crate::columns::Counted::default();
    let chunk_bytes = READ_CHUNK_BYTES.min(usize::try_from(budget).unwrap_or(usize::MAX)).max(1);
    let batch = src.visit_chunks(None, chunk_bytes, &mut |chunk| {
        let old_width = features.width();
        let width = chunk.iter().map(|f| f.attrs.len()).fold(old_width, usize::max);
        let cell_bytes = size_of::<crate::Value>() as u64;
        // What the rows already read keep: a full part typed or packed, not as values.
        let kept = features.held_bytes_counted(&mut counted) as u64;
        // Existing rows gain padding when a later batch widens the table.
        let widened = (features.len() as u64).saturating_mul((width - old_width) as u64).saturating_mul(cell_bytes);
        // The chunk as rows, and beside them the columns its values move into: an id and a value
        // for each field, a row, for every row of the chunk; and what copying its vertices adds
        // to the geometry buffers, an unfinished last part's included. A full part is typed then,
        // but a column it can't type (all null, as padding a ragged row) stays as values.
        let part = size_of::<u64>().saturating_add(width.saturating_mul(size_of::<crate::Value>()));
        let part = (chunk.len() as u64).saturating_mul(part as u64).saturating_add(features.read_geometry_bytes(&chunk) as u64);
        let rows = chunk.iter().fold((chunk.len() as u64).saturating_mul(row_bytes).saturating_add(part), |n, f| {
            n.saturating_add(chunk_memory::feature_bytes(f) as u64)
        });
        // An unfinished last part's typed columns stay held while it is decoded to take the
        // chunk's first rows: `kept` counts them typed, and this as values beside them.
        let decoded = features.decoded_tail_bytes() as u64;
        let estimate = kept.saturating_add(widened).saturating_add(rows).saturating_add(decoded);
        if estimate > budget {
            // Only the columns grow with the layer: the chunk's rows and the part decoded beside
            // them are freed before the next, so they count once. Before any row is kept, the
            // refused chunk is all there is to judge from; once it holds the last rows, every row
            // is in hand and nothing is judged from a part.
            let read = features.len() as u64;
            let with_chunk = read.saturating_add(chunk.len() as u64);
            let of = info.count.unwrap_or(0);
            refused.set(Some(if read == 0 || with_chunk >= of {
                Need::Judged { held: estimate, fixed: 0, read: with_chunk, of }
            } else {
                Need::Judged { held: kept.saturating_add(widened), fixed: rows.saturating_add(decoded), read, of }
            }));
            return Err(too_large());
        }
        // Typing a part's numbers needs their buffers while its values are still held.
        let scratch = usize::try_from(budget - estimate).unwrap_or(usize::MAX);
        features.try_extend_read(chunk, width, Some(scratch)).map_err(|_| no_memory())?;
        Ok(())
    });
    let batch = batch.map_err(|e| match refused.get() {
        Some(need) => needing(e, need),
        None => e,
    })?;
    Ok((Batch { features: Vec::new(), ..batch }, features))
}

/// Where [`needing`] starts what it adds to a refusal.
pub(crate) const NEED_SAID: &str = " Read whole, it needs ";

/// What a whole read refused for its budget would need ([`needing`]).
#[derive(Clone, Copy, Debug)]
pub(crate) enum Need {
    /// Its rows alone, by the count it gives: at least these bytes.
    AtLeast(u64),
    /// Judged from the part read when it was refused: `read` of its `of` rows (or bytes) held
    /// `held` feature-dependent bytes, beside `fixed` bytes that do not scale with rows. Said
    /// only when part of it was read.
    Judged { held: u64, fixed: u64, read: u64, of: u64 },
}

impl Need {
    /// The bytes it comes to: all of what was read when that is the whole layer, which the refusal
    /// doesn't say; `None` when nothing was read.
    pub(crate) fn bytes(self) -> Option<u64> {
        match self {
            Need::AtLeast(bytes) => Some(bytes),
            Need::Judged { held, fixed, read, of } if held > 0 && read > 0 && read >= of => Some(held.saturating_add(fixed)),
            Need::Judged { held, fixed, read, of } => judged_total(held, fixed, read, of),
        }
    }
}

/// The bytes a partial read projects for the whole layer: `held` scaled from `read` to `of`,
/// plus `fixed` counted once. `None` when nothing feature-dependent or all of it was read.
pub(crate) fn judged_total(held: u64, fixed: u64, read: u64, of: u64) -> Option<u64> {
    (held > 0 && read > 0 && read < of)
        .then(|| u64::try_from(u128::from(held) * u128::from(of) / u128::from(read)).unwrap_or(u64::MAX).saturating_add(fixed))
}

/// The refusal `e` of a whole read past its budget, saying what reading it whole needs, so the
/// cap can be set to fit it, or the layer cut by as much (#4678 B7): at least what its rows' count
/// holds, refused before they are read, or about what the part read holds, scaled to all of it.
pub(crate) fn needing(e: DataError, need: Need) -> DataError {
    let DataError::Format(text) = e else { return e };
    let mib = |bytes: u64| bytes.div_ceil(1 << 20);
    if let Some(bytes) = need.bytes() {
        read_budget::note_need(bytes);
    }
    let said = match need {
        Need::AtLeast(bytes) => format!("{NEED_SAID}at least {} MiB.", mib(bytes)),
        Need::Judged { held, fixed, read, of } => match judged_total(held, fixed, read, of) {
            Some(all) => {
                let part = (read.saturating_mul(100) / of).max(1);
                format!("{NEED_SAID}about {} MiB, judged from the first {part}% read.", mib(all))
            }
            None => String::new(),
        },
    };
    DataError::Format(format!("{text}{said}"))
}

fn whole_read_budget_error(info: &SourceInfo, budget: u64, refusal: Option<&str>) -> DataError {
    DataError::Format(refusal.map_or_else(|| whole_read_refusal(info, budget, None), str::to_string))
}

/// What a refused whole read advises ([`whole_read_refusal`]), so a caller that is already clipping
/// can say instead what would let it read less.
pub const WHOLE_READ_ADVICE: &str = "Clip or filter it first";

/// The words a reader's refusal of an area holding more features than a request may ask for ends
/// a count with ("exceeds the 10,000,000 feature read limit"), so a caller can tell a refusal for
/// size from other errors.
pub const FEATURE_READ_LIMIT: &str = "feature read limit";

/// The words a reader's refusal of more than it reads at once ends a count with ("more than the
/// 10,000,000 read at once"), so a caller can tell a refusal for size from other errors.
pub const READ_AT_ONCE: &str = "read at once";

/// Where the whole-read budget is changed.
pub fn budget_setting() -> &'static str {
    if cfg!(target_arch = "wasm32") {
        "Settings › Performance › Whole-Read Memory"
    } else {
        "Settings › Performance › Whole-Read Memory, CLI --read-budget-mib, or Python Session(read_budget_mib=…)"
    }
}

/// What refusing a whole read past `budget` says: where the cap is changed, and, when the cap set
/// as the read started (`cap`) was more, that the budget is less.
fn whole_read_refusal(info: &SourceInfo, budget: u64, cap: Option<u64>) -> String {
    whole_read_refusal_of(&info.name, budget, cap)
}

/// [`whole_read_refusal`] of the layer `name`.
pub(crate) fn whole_read_refusal_of(name: &str, budget: u64, cap: Option<u64>) -> String {
    let change = budget_setting();
    let budget = read_budget::said(budget);
    let mib = 1 << 20;
    let limit = if budget.is_multiple_of(mib) { format!("{} MiB", budget / mib) } else { format!("{budget} bytes") };
    // A set cap the memory couldn't give in full says so, or the cap would seem ignored.
    let lowered = cap
        .filter(|&cap| budget < cap)
        .map_or_else(String::new, |cap| format!(", less than the {} MiB cap: the most the memory allowed", cap >> 20));
    format!("{name}: the whole-read budget is {limit}{lowered}. {WHOLE_READ_ADVICE}, or change the cap in {change}.")
}

/// Reads the rows a source gives one at a time; with `split`, as [`FeatureSource::visit_every_kind`]
/// gives them.
fn read_whole_rows(
    src: &dyn FeatureSource,
    builder: crate::columns::ReadBuilder,
    budget: usize,
    too_large: impl Fn() -> DataError,
    split: Option<&split::SplitProgress>,
) -> Option<Result<(Batch, crate::Features)>> {
    let held = std::cell::Cell::new(builder.held_bytes());
    let builder = std::cell::RefCell::new(builder);
    // Whether the budget refused the read, and what a workspace refused asked for in all: for what
    // the refusal says the read needs.
    let (refused, asked) = (std::cell::Cell::new(false), std::cell::Cell::new(0));
    let refuse_budget = || {
        refused.set(true);
        too_large()
    };
    let check_workspace = |scratch: usize| {
        let total = held.get().saturating_add(scratch);
        if total > budget {
            asked.set(total);
            Err(refuse_budget())
        } else {
            refused.set(false);
            asked.set(0);
            Ok(())
        }
    };
    let workspace_left = || budget.saturating_sub(held.get());
    // A source hands over rows and parts one at a time, never from inside another.
    let taken = || DataError::Format(format!("{}: rows handed to the reader while it was taking others", src.info().name));
    let mut push = |row: Feature, decoder: usize| {
        let mut builder = builder.try_borrow_mut().map_err(|_| taken())?;
        refused.set(false);
        asked.set(0);
        let Feature { id, geometry, attrs, zm } = row;
        let shape = crate::Shape::try_of_feature(geometry, zm).map_err(|_| refuse_budget())?;
        builder.push(id, shape, attrs, budget.saturating_sub(decoder), refuse_budget)?;
        held.set(builder.held_bytes());
        Ok(())
    };
    let mut parts = |rows: crate::columns::BuiltRows, beside: usize| {
        let mut builder = builder.try_borrow_mut().map_err(|_| taken())?;
        refused.set(false);
        asked.set(0);
        let result = builder.append(rows.0, budget.saturating_sub(beside), refuse_budget);
        held.set(builder.held_bytes());
        result
    };
    let result = match split {
        Some(_) if !src.splits_kinds() => None,
        Some(split) => src.visit_every_kind(&check_workspace, &workspace_left, split, &mut push),
        None => src.visit_whole_rows_in_parts(&check_workspace, &workspace_left, &mut push, &mut parts),
    }?;
    let builder = builder.into_inner();
    // Refused for the budget: what all of it needs, judged from what the rows taken actually held,
    // or at least what a refused workspace check asked for when transient workspace dominated.
    let result = result.map_err(|e| {
        if !refused.get() || matches!(e, DataError::Cancelled) {
            return e;
        }
        if !matches!((&e, too_large()), (DataError::Format(a), DataError::Format(b)) if a == &b) {
            return e;
        }
        let read = builder.len() as u64;
        let kept = held.get() as u64;
        let asked = asked.get() as u64;
        let scaled = src.info().count.and_then(|of| judged_total(kept, 0, read, of).map(|all| (all, of)));
        let need = match scaled {
            Some((all, of)) if all > budget as u64 && all >= asked => Need::Judged { held: kept, fixed: 0, read, of },
            _ if asked > budget as u64 => Need::AtLeast(asked),
            _ => return e,
        };
        // A read by type says its own refusal: what it needs goes with it.
        if let Some(split) = split {
            split.note_need(need);
        }
        needing(e, need)
    });
    Some(result.and_then(|batch| {
        use crate::memory::allocation_block as block;

        let info = src.info();
        let schema =
            info.fields.iter().fold(
                block(info.fields.len().saturating_mul(size_of::<crate::Field>())).saturating_add(block(info.name.len())),
                |n, field| n.saturating_add(block(field.name.len())).saturating_add(block(field.alias.as_ref().map_or(0, String::len))),
            );
        // The provider has released its scan buffers. The dataset's copy of the schema is
        // built beside the finished columns, with the returned notice counters still live.
        let counts = [&batch.unread_dates, &batch.rounded_dates, &batch.null_text, &batch.not_utf8]
            .into_iter()
            .fold(0usize, |n, count| n.saturating_add(block(count.capacity().saturating_mul(size_of::<usize>()))));
        check_workspace(schema.saturating_add(counts))?;
        Ok((batch, builder.finish()))
    }))
}

/// The geometry type of a source that doesn't declare one, from its first feature.
pub(crate) fn peek_kind(src: &dyn FeatureSource) -> GeometryType {
    src.read(&Request { extent: None, limit: 1, own: None })
        .ok()
        .and_then(|b| b.features.into_iter().find_map(|f| f.geometry))
        .map(|g| g.kind())
        .unwrap_or(GeometryType::None)
}

fn ext(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// The EPSG code a database layer's `crs` gives its geometry when the geometry doesn't say one,
/// with a note of a shift its WKT gives that the code doesn't apply (#1678). Text without a code is
/// refused.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn given_epsg(given: &str) -> Result<(u16, Option<crate::loss::Note>)> {
    match Crs::parse(given) {
        Ok(c) if c.epsg() > 0 => Ok((c.epsg(), crate::raster::wkt::typed_crs_note(given, c).map(|note| note.prefixed("crs")))),
        _ => Err(DataError::Format(format!("'{given}': give the coordinate system as an EPSG code (EPSG:4326)"))),
    }
}

/// A source's coordinate system: converts its geometry to longitude/latitude and a request's
/// extent to its own coordinates.
#[derive(Clone, Debug)]
pub(crate) struct Reproject {
    crs: Crs,
    /// `None` for longitude/latitude.
    t: Option<Transformer>,
    /// The vertical system the source's definition gives beside it, for its reader to record or say.
    vertical: Option<crate::crs_block::CrsBlock>,
    /// Whether `crs` is the longitude/latitude taken in place of a declared system that can't be
    /// used, so its datum isn't the source's.
    assumed: bool,
}

impl Reproject {
    /// For [`declared_reproject`]: a coordinate system declared by `authority` and `code` or by a
    /// `wkt` definition, when it is another body's
    /// ([`crate::raster::planetary::declared`]). `None` when it isn't.
    /// - Its longitude/latitude are read as they are, with a note. The layer keeps the system when
    ///   the definition gives it.
    /// - Other coordinates are an error, because they would land in the wrong place.
    ///
    /// `what` starts the note or the error (`its coordinate system (srs_id 49900)`).
    pub(crate) fn planetary(
        what: &str,
        authority: Option<&str>,
        code: Option<i64>,
        wkt: Option<&str>,
        notes: &mut crate::loss::Notes,
    ) -> Option<Result<Reproject>> {
        use crate::raster::planetary::{Declared, declared};
        Some(match declared(authority, code, wkt)? {
            Declared::Refused(e) => Err(DataError::Format(format!("{what}: {e}"))),
            Declared::LonLat { note, crs } => {
                notes.push(note.prefixed(what));
                Ok(Reproject::from_crs(crs.unwrap_or(Crs::LonLat), notes))
            }
        })
    }

    /// From an EPSG code; an unknown or missing code is taken as longitude/latitude, with a note.
    pub(crate) fn from_epsg(code: Option<u32>, notes: &mut crate::loss::Notes) -> Reproject {
        let crs = Self::epsg_system(code, notes);
        Reproject::from_crs(crs, notes)
    }

    /// The system of an EPSG code, as [`Reproject::from_epsg`] reads it, without what converts from
    /// it: longitude/latitude for an unknown or missing code, with a note.
    pub(crate) fn epsg_system(code: Option<u32>, notes: &mut crate::loss::Notes) -> Crs {
        match code {
            None | Some(0) => Crs::LonLat,
            Some(c) => match Crs::from_epsg(c) {
                Some(crs) => crs,
                None => {
                    // Unknown, or one only the desktop app can use (an azimuthal equidistant one in
                    // the web app), which it says.
                    notes.push(crate::loss::Note::loss(
                        crate::loss::LossCode::AssumedCrs,
                        format!("{}; read as longitude/latitude", crate::raster::crs::unusable_epsg(c)),
                    ));
                    Crs::LonLat
                }
            },
        }
    }

    /// From a coordinate system; one that can't be converted is taken as longitude/latitude, with
    /// a note.
    pub(crate) fn from_crs(crs: Crs, notes: &mut crate::loss::Notes) -> Reproject {
        let t = match crs {
            Crs::LonLat => None,
            other => match other.transformer() {
                Ok(t) => Some(t),
                Err(e) => {
                    notes.push(crate::loss::Note::loss(crate::loss::LossCode::AssumedCrs, format!("{e}; read as longitude/latitude")));
                    None
                }
            },
        };
        let assumed = t.is_none() && crs != Crs::LonLat;
        Reproject { crs: if t.is_some() { crs } else { Crs::LonLat }, t, vertical: None, assumed }
    }

    /// From a coordinate system already known to convert (`None` for longitude/latitude).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn known(found: Option<(Crs, Transformer)>) -> Reproject {
        match found {
            Some((crs, t)) => Reproject { crs, t: Some(t), vertical: None, assumed: false },
            None => Reproject { crs: Crs::LonLat, t: None, vertical: None, assumed: false },
        }
    }

    /// What converts to longitude/latitude (`None` when coordinates are taken as they are).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn transformer(&self) -> Option<&Transformer> {
        self.t.as_ref()
    }

    /// Whether coordinates are taken as they are.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn is_lonlat(&self) -> bool {
        self.t.is_none()
    }

    /// With its coordinates only taken as longitude/latitude, when `assumed`.
    pub(crate) fn assumed(mut self, assumed: bool) -> Reproject {
        self.assumed |= assumed;
        self
    }

    /// With what the source's definition says heights are in, as far as it can be recorded
    /// ([`crate::raster::heights::recordable`]).
    pub(crate) fn with_vertical(mut self, vertical: Option<crate::crs_block::CrsBlock>, notes: &mut crate::loss::Notes) -> Reproject {
        self.vertical = crate::raster::heights::recordable(vertical, (!self.assumed).then_some(self.crs), notes);
        self
    }

    /// What the source's definition says heights are in, else what its code does (the vertical part of
    /// `EPSG:7415`, the ellipsoid for `EPSG:4979`) ([`SourceInfo::crs_block`]).
    pub(crate) fn vertical(&self) -> Option<crate::crs_block::CrsBlock> {
        self.vertical.clone().or_else(|| crate::raster::heights::said_by_code(self.crs))
    }

    pub(crate) fn label(&self) -> String {
        self.crs.label()
    }

    /// The system as [`SourceInfo::crs`] gives it ([`Crs::definition_text`]), which
    /// [`SourceInfo::coordinate_system`] reads back as that very system, as the Shapefile source does.
    pub(crate) fn info_crs(&self) -> String {
        self.crs.definition_text()
    }

    /// The system the source's features are given in ([`FeatureSource::coord_crs`]): its own, as
    /// the file holds them (longitude/latitude for one read as such).
    pub(crate) fn crs(&self) -> Crs {
        self.crs
    }

    /// The geometry converted to longitude/latitude; `None` when a coordinate can't be converted:
    /// for a source that gives its features there (a database, a GeoPackage table loaded for
    /// editing), unlike [`Reproject::read`].
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn to_lonlat_geometry(&self, g: Geometry) -> Option<Geometry> {
        let Some(t) = &self.t else { return Some(g) };
        let mut ok = true;
        let out = g.map_coords(&|c| t.to_lonlat(c).unwrap_or(Coord::new(f64::NAN, f64::NAN)));
        out.for_each_coord(|c| ok &= c.is_finite());
        ok.then_some(out)
    }

    /// A geometry as the source holds it, kept in its own coordinates ([`Reproject::crs`]), with
    /// its box in longitude/latitude for a request's extent to test, for a source read by its
    /// rows (MySQL, SQL Server). A geometry with a place that can't be given in
    /// longitude/latitude is kept as well, with no box (#2032 C2f-4b): within a read with no
    /// extent (a whole read) and outside any extent, as [`Reproject::place`] keeps it. For a
    /// source in another system than longitude/latitude, `None` for one with a coordinate that
    /// isn't a number, which the reader leaves out and counts. Each coordinate is converted to be
    /// checked, none is kept converted.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn read(&self, g: Geometry) -> Option<Placed> {
        let Some(t) = &self.t else {
            let lonlat = Some(g.extent());
            return Some(Placed { geometry: g, lonlat });
        };
        if !g.is_finite() {
            return None;
        }
        let lonlat = crate::io::places_lonlat_extent(&g, t);
        Some(Placed { geometry: g, lonlat })
    }

    /// Whether a geometry read with its box ([`Placed::lonlat`]) is within a request's extent: a
    /// read with no extent holds every one, one with no place in longitude/latitude none with an
    /// extent.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn within(lonlat: Option<&Extent>, extent: Option<&Extent>) -> bool {
        extent.is_none_or(|e| lonlat.is_some_and(|l| l.intersects(e)))
    }

    /// A geometry as the file holds it, kept in the source's own coordinates, and whether it is
    /// within `req`; `None` for one with a coordinate that isn't a number, for the reader to
    /// count. Given the request's box in those coordinates ([`Request::own`]), its own box is
    /// tested against it, converting nothing. Otherwise its box in longitude/latitude
    /// ([`Reproject::read`]) is tested against the extent; a geometry with a place that can't be
    /// given there is kept as well (#2032 C2f-4b), within a read with no extent (a whole read)
    /// and outside any extent.
    pub(crate) fn place(&self, g: Geometry, req: &Request) -> Option<Fitted> {
        if let Some(own) = self.own_box(req) {
            // A coordinate that isn't a number has no place here either: left out, as `read`
            // leaves it out, for the reader to count.
            if !g.is_finite() {
                return None;
            }
            // A box over the whole plane holds every shape, one with no place (an empty part) too.
            let inside = own == whole_plane() || g.extent().intersects(&own);
            return Some(Fitted { geometry: g, inside });
        }
        if !g.is_finite() {
            return None;
        }
        let Some(e) = req.extent else { return Some(Fitted { geometry: g, inside: true }) };
        let lonlat = match &self.t {
            None => Some(g.extent()),
            Some(t) => {
                let mut box_ = Some(Extent::EMPTY);
                // Its box, to test against the request; the geometry is kept as held.
                g.for_each_coord(|c| match (t.to_lonlat_unnoted(c).filter(|l| l.is_finite()), &mut box_) {
                    (Some(l), Some(b)) => b.expand(l),
                    _ => box_ = None,
                });
                box_
            }
        };
        let inside = lonlat.is_some_and(|l| l.intersects(&e));
        Some(Fitted { geometry: g, inside })
    }

    /// The request's box in the source's own coordinates, when the asker gave it there
    /// ([`Request::own`]) and they are projected.
    pub(crate) fn own_box(&self, req: &Request) -> Option<Extent> {
        req.own.filter(|(crs, _)| self.t.is_some() && *crs == self.crs).map(|(_, e)| e)
    }

    /// The request's box in the source's own coordinates, for an index to narrow by: the one the
    /// asker gave there ([`Request::own`]), else its extent converted
    /// ([`Reproject::extent_from_lonlat`]); `None` for none, or one that can't be bounded there.
    pub(crate) fn request_box(&self, req: &Request) -> Option<Extent> {
        self.own_box(req).or_else(|| req.extent.and_then(|e| self.extent_from_lonlat(&e)))
    }

    /// A longitude/latitude geometry in the source's coordinates.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn to_native(&self, g: &Geometry) -> Option<Geometry> {
        let out = match &self.t {
            Some(t) => g.map_coords(&|c| t.from_lonlat(c).unwrap_or(Coord::new(f64::NAN, f64::NAN))),
            None => g.clone(),
        };
        let mut ok = true;
        out.for_each_coord(|c| ok &= c.is_finite());
        ok.then_some(out)
    }

    /// A native extent in longitude/latitude.
    pub(crate) fn extent_to_lonlat(&self, e: &Extent) -> Extent {
        match &self.t {
            None => *e,
            // A box, not data placed: not a missing grid's loss.
            Some(t) => around(e, |c| t.to_lonlat_unnoted(c)),
        }
    }

    /// A database's query box: refuse an unbounded view before any whole-table sampling.
    #[cfg(not(target_arch = "wasm32"))]
    fn database_extent(&self, e: &Extent) -> Result<Extent> {
        self.extent_from_lonlat(e)
            .filter(|n| !n.is_empty() && [n.min_x, n.min_y, n.max_x, n.max_y].iter().all(|v| v.is_finite()))
            .ok_or_else(unbounded_database_view)
    }

    /// A longitude/latitude extent in native coordinates, or `None` when the system refuses a
    /// place on its edge (one it can't bring back, #1925): the edge's other places no longer bound
    /// what's inside it. Local reads scan and filter geometry; database reads refuse explicitly
    /// rather than sample the whole table before filtering.
    pub(crate) fn extent_from_lonlat(&self, e: &Extent) -> Option<Extent> {
        match &self.t {
            None => Some(*e),
            Some(t) => {
                // Clamp to the valid range first: projections fail near the poles.
                let c = Extent::new(e.min_x.max(-180.0), e.min_y.max(-89.9), e.max_x.min(180.0), e.max_y.min(89.9));
                let refused = std::cell::Cell::new(false);
                let out = around(&c, |p| {
                    let q = t.from_lonlat(p);
                    refused.set(refused.get() || q.is_none());
                    q
                });
                (!refused.get()).then_some(out)
            }
        }
    }
}

/// A refused database view must not become a whole-table sample before local filtering.
#[cfg(not(target_arch = "wasm32"))]
fn unbounded_database_view() -> DataError {
    DataError::Format("the requested view can't be bounded in the database's coordinate system; choose a smaller view".into())
}

/// A GeoPackage table's `gpkg_spatial_ref_sys` row: organization, its code, and its WKT
/// definitions (`definition`, and the WKT2 one when the file has the `gpkg_crs_wkt` extension).
pub(crate) struct GpkgSrs {
    pub(crate) organization: Option<String>,
    pub(crate) code: Option<i64>,
    pub(crate) definition: Option<String>,
    /// The WKT2 definition of the `gpkg_crs_wkt` extension (GeoPackage 1.2 and later).
    pub(crate) definition_12_063: Option<String>,
    /// The coordinate epoch of the `gpkg_crs_wkt_1_1` extension (GeoPackage 1.4): the decimal year
    /// the coordinates are valid at, in a system that moves with the ground, as the cell gives it
    /// (a number written out, or text that may not be one). Not kept, which is said for any value
    /// but null.
    pub(crate) epoch: Option<String>,
}

/// A GeoPackage table's coordinate system, decided the same way on the desktop and in the browser
/// (#1476): as its `gpkg_spatial_ref_sys` row declares it ([`declared_reproject`]), else
/// longitude/latitude, with a note. The row's WKT2 (`definition_12_063`, the `gpkg_crs_wkt`
/// extension) takes priority over its `definition`, as OGC 12-128r19 F.10 says. With no row for
/// `srs_id`, it is taken as an EPSG code only for WGS 84 and Web Mercator, the ids writers commonly
/// use without defining.
pub(crate) fn gpkg_reproject(srs_id: i64, row: Option<GpkgSrs>, notes: &mut crate::loss::Notes) -> Result<Reproject> {
    let wkt2 = row.as_ref().and_then(|r| defined(r.definition_12_063.as_deref()));
    let wkt1 = row.as_ref().and_then(|r| defined(r.definition.as_deref()));
    // An EPSG code: the row's when its organization is EPSG (a table-local id such as 100001
    // isn't one, nor is 0); with no row, or a row naming neither organization nor code nor a
    // definition, the id itself for WGS 84 and Web Mercator only.
    let epsg = match &row {
        Some(GpkgSrs { organization: Some(org), code: Some(code), .. }) if org.eq_ignore_ascii_case("epsg") => {
            u32::try_from(*code).ok().filter(|c| *c != 0)
        }
        Some(GpkgSrs { organization: None, code: None, .. }) if wkt2.or(wkt1).is_none() => {
            u32::try_from(srs_id).ok().filter(|c| matches!(c, 4326 | 3857))
        }
        None => u32::try_from(srs_id).ok().filter(|c| matches!(c, 4326 | 3857)),
        Some(_) => None,
    };
    let what = format!("its coordinate system (srs_id {srs_id})");
    if let Some(epoch) = row.as_ref().and_then(|r| r.epoch.as_deref()) {
        let epoch = crate::raster::wkt::clip(epoch);
        notes.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedEpoch,
            format!("{what}: its coordinate epoch ({epoch}) isn't kept: positions are read as if the system didn't change over time"),
        ));
    }
    let declared = DeclaredCrs {
        what: &what,
        organization: row.as_ref().and_then(|r| r.organization.as_deref()),
        code: row.as_ref().and_then(|r| r.code),
        epsg,
        wkt1,
        wkt2,
    };
    if let Some(reproject) = declared_reproject(declared, notes) {
        return reproject;
    }
    // The spec's "undefined cartesian" id -1 is a flat local plane, of no stated unit: read as a
    // local engineering system in metres (#1971), and said.
    if srs_id == -1 {
        notes.push(crate::loss::Note::loss(
            crate::loss::LossCode::AssumedEngineeringCrs,
            format!("{what} is the GeoPackage's undefined Cartesian system; read as a local engineering system in metres"),
        ));
        return Ok(Reproject::from_crs(Crs::Engineering, notes));
    }
    // Longitude/latitude is what WGS 84 and the spec's "undefined geographic" id 0 mean; any other
    // id is assumed to be it.
    if srs_id != 0 && srs_id != 4326 {
        notes.push(crate::loss::Note::loss(
            crate::loss::LossCode::AssumedCrs,
            format!("{what} has no EPSG code; read as longitude/latitude"),
        ));
    }
    Ok(Reproject::from_crs(Crs::LonLat, notes))
}

/// A definition's text, unless it is empty or "undefined" (or a writer's "undefined geographic
/// …"), which defines nothing.
pub(crate) fn defined(d: Option<&str>) -> Option<&str> {
    d.map(str::trim).filter(|d| !d.is_empty() && !d.get(..9).is_some_and(|p| p.eq_ignore_ascii_case("undefined")))
}

/// A coordinate system a file declares by an organization's code and WKT definitions, as a
/// GeoPackage's `gpkg_spatial_ref_sys` row and a FlatGeobuf header's `crs` do.
#[derive(Clone, Copy)]
pub(crate) struct DeclaredCrs<'a> {
    /// What starts a note or an error (`its coordinate system (srs_id 49900)`).
    pub(crate) what: &'a str,
    /// The organization and its code, as the file gives them.
    pub(crate) organization: Option<&'a str>,
    pub(crate) code: Option<i64>,
    /// The EPSG code they stand for, if any.
    pub(crate) epsg: Option<u32>,
    /// The WKT definition (`definition`), and a WKT2 one that takes priority over it.
    pub(crate) wkt1: Option<&'a str>,
    pub(crate) wkt2: Option<&'a str>,
}

/// A declared coordinate system, read the same way for every format that declares one so
/// (GeoPackage, FlatGeobuf): by its EPSG code when the code is known, else by its WKT definition,
/// with a note. The definition comes before the code when it gives another shift to WGS 84 than
/// the code's, or is another body's system, as a `.prj` comes before its own `AUTHORITY`
/// ([`read_wkt_over_code`](crate::raster::wkt::read_wkt_over_code)). Another body's system
/// ([`Reproject::planetary`]) is said, or an error when its coordinates would be in the wrong place
/// as longitude/latitude. An Earth definition beside another body's IAU code is read, and said.
/// `None` when there is nothing to read it by: no EPSG code, no definition and no other body's
/// code; the format then says what its coordinates are taken as.
pub(crate) fn declared_reproject(declared: DeclaredCrs, notes: &mut crate::loss::Notes) -> Option<Result<Reproject>> {
    let DeclaredCrs { what, organization, code: declared_code, epsg, wkt1, wkt2 } = declared;
    let definition = wkt2.or(wkt1);
    // The vertical system of the definition read. One that can't be recorded is said, and recorded as
    // unknown, not as the one a compound code beside it has.
    let vertical = |definition: Option<&str>, crs: Crs, notes: &mut crate::loss::Notes| {
        let mut said: crate::loss::Notes = definition.and_then(crate::raster::wkt::vertical_note).into_iter().collect();
        let vertical = definition.and_then(|d| crate::raster::wkt::vertical_recorded(d, Some(crs), &mut said));
        notes.extend(said.into_iter().map(|n| n.prefixed(what)));
        vertical
    };
    if let Some(code) = epsg
        && let Some(crs) = Crs::from_epsg(code)
    {
        // The method is the WKT2's, or the WKT1's when the WKT2 can't be parsed. Another body's
        // WKT2 is used even then, so its system is caught as it is without a code (below).
        let wkt2_named = wkt2.filter(|d| crate::raster::wkt::parses(d) || crate::raster::wkt::planetary_datum(d).is_some());
        let named = wkt2_named.or(wkt1).or(wkt2);
        // The definition that counts (the WKT2 when there is one) is said when it can't be parsed,
        // as it is without a code (below), with what is `used` in its place. One that parses has
        // its shift compared with the code's, and the code names its system.
        let which = if wkt2.is_some() { "WKT2 definition" } else { "definition" };
        let passed_over = |used: &str| {
            let e = definition.filter(|d| !crate::raster::wkt::parses(d)).and_then(|d| crate::raster::wkt::read_wkt(d).err())?;
            Some(format!("{what}: its {which} can't be read ({e}), so {used} is used"))
        };
        // The definition is read in place of the code when it gives another shift to WGS 84, or is
        // another body's system, as a `.prj` is read in place of its own `AUTHORITY` (#1677).
        match named.and_then(|d| crate::raster::wkt::read_wkt_over_code(d, code)) {
            Some(Ok((crs, note))) => {
                // Read from the WKT1, in place of a WKT2 that can't be parsed.
                if wkt2.is_some() && named != wkt2 {
                    notes.extend(passed_over("its WKT1 definition"));
                }
                notes.extend(note.map(|n| n.prefixed(what)));
                let vertical = vertical(named, crs, notes);
                return Some(Ok(Reproject::from_crs(crs, notes).with_vertical(vertical, notes)));
            }
            // Another body's system that can't be read: not returned here, as the definition path
            // below refuses it, and says a WKT2 it passes over.
            Some(Err(_)) => {}
            None => {
                notes.extend(passed_over(&format!("EPSG:{code}")));
                if let Some(note) = named.and_then(|d| crate::raster::wkt::projection_compatibility_note(d, crs)) {
                    notes.push(format!("{what}: using EPSG:{} parameters in preference to the WKT definition; {note}", crs.epsg()));
                }
                // A grid the definition gives isn't applied by the code either (#1678).
                if let Some(note) = named.and_then(|d| crate::raster::wkt::unapplied_note(d, crs)) {
                    notes.push(note.prefixed(what));
                }
                // A vertical system is the definition's, whichever gives the horizontal one.
                let vertical = vertical(named, crs, notes);
                return Some(Ok(Reproject::from_crs(crs, notes).with_vertical(vertical, notes)));
            }
        }
    }
    // Another body's system that can't be converted is told by its definition, or without one by
    // its organization and code (an IAU one). Its longitude/latitude are read with a notice. Other
    // coordinates are refused, because they would land in the wrong place. A planetary definition
    // that `read_wkt` reads is converted like any other, with its own notice.
    let other_body = |definition: Option<&str>, notes: &mut crate::loss::Notes| {
        Reproject::planetary(what, organization, declared_code, definition, notes)
    };
    // Else the WKT it is defined with: a custom system, or a code this build doesn't know.
    if let Some(mut definition) = definition {
        // The definition read is the WKT2 whenever there is one.
        let from_wkt2 = wkt2.is_some();
        let mut read = crate::raster::wkt::read_wkt_noted(definition);
        // A WKT2 this build can't read gives way to the WKT1 definition, which should define the
        // same system. Said, as the two may differ.
        if let Err(e) = &read
            && from_wkt2
            && let Some(wkt1) = wkt1
        {
            // Unless the WKT2 is another body's system that is refused: it is the one that counts.
            // (One the WKT2 can't tell the coordinates of, as when it can't be parsed, gives way,
            // so the code isn't asked here: an IAU projected code would refuse a WKT1 that reads.)
            if let Some(Err(refused)) = Reproject::planetary(what, None, None, Some(definition), &mut crate::loss::Notes::new()) {
                return Some(Err(refused));
            }
            notes.push(format!("{what}: its WKT2 definition can't be read ({e}), so its WKT1 definition is used"));
            definition = wkt1;
            read = crate::raster::wkt::read_wkt_noted(wkt1);
        }
        let mut vertical = None;
        let crs = match read {
            Ok((crs, said)) => {
                let mut said = crate::loss::Notes::from(said);
                vertical = crate::raster::wkt::vertical_recorded(definition, Some(crs), &mut said);
                notes.extend(said.into_iter().map(|n| n.prefixed(what)));
                // An IAU code names another body's system, so an Earth definition read in its
                // place is said.
                if !crs.is_planetary()
                    && let (Some(org), Some(code)) = (organization, declared_code)
                    && crate::raster::planetary::iau_code(org, code).is_some()
                {
                    let system = format!("{}:{code}", org.trim());
                    notes.push(format!("{what}: its code {system} is another body's, but its definition is the Earth's, which is used"));
                }
                crs
            }
            Err(e) => {
                // The WKT2 is asked first: when the WKT1 read in its place can't be read either,
                // the WKT2 still tells another body's system.
                if let Some(reproject) = wkt2.into_iter().chain([definition]).find_map(|d| other_body(Some(d), notes)) {
                    return Some(reproject);
                }
                notes.push(crate::loss::Note::loss(
                    crate::loss::LossCode::AssumedCrs,
                    format!("{what} can't be read ({e}); read as longitude/latitude"),
                ));
                Crs::LonLat
            }
        };
        return Some(Ok(Reproject::from_crs(crs, notes).with_vertical(vertical, notes)));
    }
    if let Some(reproject) = other_body(None, notes) {
        return Some(reproject);
    }
    // A code this build doesn't know, and no definition to fall back on: said by its code.
    epsg.map(|_| Ok(Reproject::from_epsg(epsg, notes)))
}

/// The extent of an extent's edges (sampled, since edges curve when reprojected) through `f`.
fn around(e: &Extent, f: impl Fn(Coord) -> Option<Coord>) -> Extent {
    let mut out = Extent::EMPTY;
    if e.is_empty() {
        return out;
    }
    const N: usize = 16;
    for i in 0..=N {
        let t = i as f64 / N as f64;
        let x = e.min_x + t * e.width();
        let y = e.min_y + t * e.height();
        for c in [Coord::new(x, e.min_y), Coord::new(x, e.max_y), Coord::new(e.min_x, y), Coord::new(e.max_x, y)] {
            if let Some(p) = f(c) {
                out.expand(p);
            }
        }
    }
    out
}

/// The step that keeps at most `limit` of `matched` items, evenly spread (1 when they all fit,
/// including when `matched` is 0, which `Sampler::new` relies on).
pub(crate) fn stride(matched: u64, limit: usize) -> u64 {
    if limit == 0 {
        return u64::MAX;
    }
    matched.div_ceil(limit as u64).max(1)
}

/// Keeps an evenly spread sample of at most `limit` items from a stream of unknown length: every
/// `step`-th item, doubling the step (and dropping every other kept item) whenever the sample
/// overflows.
pub(crate) struct Sampler<T> {
    limit: usize,
    /// The most memory the features of a [`FeatureSampler`] may take, and what they take, without
    /// the few counts of what each lost.
    bytes: usize,
    held: usize,
    step: u64,
    seen: u64,
    pub(crate) items: Vec<T>,
}

impl<T> Sampler<T> {
    pub(crate) fn new(limit: usize) -> Self {
        Self::with_total(limit, 0)
    }

    /// A sampler for a stream of about `total` items: it starts at the step that fits them.
    pub(crate) fn with_total(limit: usize, total: u64) -> Self {
        let limit = limit.max(1);
        Sampler { limit, bytes: usize::MAX, held: 0, step: stride(total, limit), seen: 0, items: Vec::new() }
    }

    /// Counts a match; whether it would be kept (so the caller decodes only those).
    pub(crate) fn wants(&mut self) -> bool {
        self.seen += 1;
        self.wanted()
    }

    /// Whether the match counted last is one the step keeps.
    fn wanted(&self) -> bool {
        (self.seen - 1).is_multiple_of(self.step)
    }

    /// Keeps an item `wants` asked for.
    pub(crate) fn keep(&mut self, item: T) {
        self.items.push(item);
        if self.items.len() > self.limit {
            self.halve();
        }
    }

    fn halve(&mut self) {
        let mut i = 0;
        self.items.retain(|_| {
            i += 1;
            (i - 1) % 2 == 0
        });
        self.step = self.step.saturating_mul(2);
    }

    /// Matches counted so far.
    pub(crate) fn seen(&self) -> u64 {
        self.seen
    }

    /// Whether every match was kept.
    pub(crate) fn complete(&self) -> bool {
        self.step == 1
    }
}

/// What reading a feature's geometry lost.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct GeometryLost {
    /// Whether it kept only some of its parts ([`crate::wkb::drops_members`]).
    pub(crate) part: bool,
    /// Whether it had an infinite height or measure, read as missing.
    pub(crate) infinite: bool,
    /// Whether it had an arc, read as straight segments ([`crate::wkb::straight`]).
    pub(crate) curved: bool,
    /// Whether it is a curve type or holds one, with an arc or without: writing the segments replaces it.
    pub(crate) curve_type: bool,
}

/// What reading one feature lost, or several: how many of each, those of a field counted as
/// [`Batch`] counts them.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Lost {
    part_kept: usize,
    infinite_zm: u64,
    curves: u64,
    pub(crate) unread_dates: Vec<usize>,
    pub(crate) rounded_dates: Vec<usize>,
    pub(crate) null_text: Vec<usize>,
    pub(crate) not_utf8: Vec<usize>,
    /// Numbers that aren't finite, read as null. [`Lost::say`] leaves these to the reader that
    /// counts them.
    pub(crate) nonfinite: Vec<usize>,
}

/// One thing a feature lost, no larger than one of its values.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum OneLoss {
    PartKept,
    InfiniteZm,
    Curves,
    /// A value of the field at `field`, counted in one of [`Lost`]'s lists, by its place there.
    Value {
        list: u8,
        field: usize,
    },
}

impl Lost {
    pub(crate) fn geometry(&mut self, lost: GeometryLost) {
        self.part_kept += usize::from(lost.part);
        self.infinite_zm += u64::from(lost.infinite);
        self.curves += u64::from(lost.curved);
    }

    /// For a [`Sampler`] to keep with the feature: nothing, and no memory, when it lost nothing.
    pub(crate) fn of_feature(self) -> Option<Box<Lost>> {
        (self != Lost::default()).then(|| Box::new(self))
    }

    pub(crate) fn add(&mut self, more: &Lost) {
        self.part_kept = self.part_kept.saturating_add(more.part_kept);
        self.infinite_zm = self.infinite_zm.saturating_add(more.infinite_zm);
        self.curves = self.curves.saturating_add(more.curves);
        for (counts, more) in [
            (&mut self.unread_dates, &more.unread_dates),
            (&mut self.rounded_dates, &more.rounded_dates),
            (&mut self.null_text, &more.null_text),
            (&mut self.not_utf8, &more.not_utf8),
            (&mut self.nonfinite, &more.nonfinite),
        ] {
            add_unread_dates(counts, more);
        }
    }

    /// Each loss by itself, for a reader that holds many features' losses in little memory.
    pub(crate) fn each(&self) -> impl Iterator<Item = OneLoss> + '_ {
        let parts = std::iter::repeat_n(OneLoss::PartKept, self.part_kept);
        let infinite = (0..self.infinite_zm).map(|_| OneLoss::InfiniteZm);
        let curves = (0..self.curves).map(|_| OneLoss::Curves);
        let by_field = [&self.unread_dates, &self.rounded_dates, &self.null_text, &self.not_utf8, &self.nonfinite];
        let fields = (0u8..).zip(by_field).flat_map(|(list, counts)| {
            counts.iter().enumerate().flat_map(move |(field, &n)| std::iter::repeat_n(OneLoss::Value { list, field }, n))
        });
        parts.chain(infinite).chain(curves).chain(fields)
    }

    /// Adds back a loss [`Lost::each`] gave.
    pub(crate) fn add_one(&mut self, loss: OneLoss) {
        let (list, field) = match loss {
            OneLoss::PartKept => return self.part_kept += 1,
            OneLoss::InfiniteZm => return self.infinite_zm += 1,
            OneLoss::Curves => return self.curves += 1,
            OneLoss::Value { list, field } => (list, field),
        };
        let by_field = [&mut self.unread_dates, &mut self.rounded_dates, &mut self.null_text, &mut self.not_utf8, &mut self.nonfinite];
        if let Some(counts) = by_field.into_iter().nth(list.into()) {
            unread_date(counts, field);
        }
    }

    /// Adds it to what `out` says, but for `nonfinite`, which its reader says.
    pub(crate) fn say(&self, out: &mut Batch) {
        out.notes.extend(part_kept_note(self.part_kept));
        out.notes.count_infinite_zm(self.infinite_zm);
        out.notes.count_curves(self.curves);
        add_unread_dates(&mut out.unread_dates, &self.unread_dates);
        add_unread_dates(&mut out.rounded_dates, &self.rounded_dates);
        add_unread_dates(&mut out.null_text, &self.null_text);
        add_unread_dates(&mut out.not_utf8, &self.not_utf8);
    }
}

/// A sample of features, each with what it lost.
pub(crate) type FeatureSampler = Sampler<(Feature, Option<Box<Lost>>)>;

impl FeatureSampler {
    /// The sampler, holding its features to `bytes` as well.
    pub(crate) fn within(self, bytes: usize) -> Self {
        Sampler { bytes, ..self }
    }

    /// Thins the sample until the feature [`Sampler::wants`] asked for fits beside it, before the
    /// geometry in `body` (WKB) is converted: whether the thinner sample still wants the feature.
    pub(crate) fn has_room(&mut self, body: &[u8]) -> bool {
        // Without a budget, the geometry isn't measured.
        if self.bytes == usize::MAX {
            return true;
        }
        // Converting an arc takes about four times the memory of the segments it leaves. For other
        // shapes a quarter is rougher, and `keep_feature` counts what they really take. A guess past
        // the whole budget thins nothing, as that call refuses a feature that large.
        let Some(room) = self.bytes.checked_sub(crate::wkb::decode_workspace(body) / 4) else { return true };
        while self.held > room && self.wanted() {
            self.thin();
        }
        self.wanted()
    }

    /// Keeps a feature `wants` asked for, thinning the sample until it fits. A feature larger than
    /// the whole budget is an error, so it doesn't silently disappear from the view.
    pub(crate) fn keep_feature(&mut self, feature: Feature, lost: Lost) -> Result<()> {
        let size = Self::size(&feature);
        if size > self.bytes {
            return Err(over_view_budget());
        }
        self.held = self.held.saturating_add(size);
        self.items.push((feature, lost.of_feature()));
        while self.items.len() > self.limit || self.held > self.bytes {
            self.thin();
        }
        Ok(())
    }

    fn thin(&mut self) {
        self.halve();
        self.held = self.items.iter().fold(0, |n, (f, _)| n.saturating_add(Self::size(f)));
    }

    /// A feature's memory, its place in a list that fits its length included.
    fn size(feature: &Feature) -> usize {
        std::mem::size_of::<Feature>().saturating_add(memory::feature_bytes(feature))
    }

    /// The features kept, and what those lost: nothing of one a full sample left out again.
    pub(crate) fn features(self) -> (Vec<Feature>, Lost) {
        let mut lost = Lost::default();
        let mut features: Vec<Feature> = self
            .items
            .into_iter()
            .map(|(feature, own)| {
                if let Some(own) = own {
                    lost.add(&own);
                }
                feature
            })
            .collect();
        features.shrink_to_fit();
        (features, lost)
    }
}

fn over_view_budget() -> DataError {
    DataError::Format("one feature exceeds the view memory budget; load it explicitly for full processing".into())
}

/// The limit a request may use.
pub(crate) fn clamp_limit(limit: usize) -> usize {
    limit.min(MAX_LIMIT)
}

/// Whether a feature's geometry falls in a request's extent (always true without one).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn in_request(g: &Geometry, req: &Request) -> bool {
    match &req.extent {
        Some(e) => g.extent().intersects(e),
        None => true,
    }
}

/// A geometry a source read, in its own coordinates, and its box in longitude/latitude
/// ([`Reproject::read`]): `None` when a place of it can't be given there.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct Placed {
    pub(crate) geometry: Geometry,
    pub(crate) lonlat: Option<Extent>,
}

/// A geometry a source read for a request, in its own coordinates, and whether it is within the
/// request ([`Reproject::place`]).
pub(crate) struct Fitted {
    pub(crate) geometry: Geometry,
    pub(crate) inside: bool,
}

/// Makes ring rustls's process-wide crypto provider. SQL Server's client also builds aws-lc-rs
/// into rustls, and with two providers built in rustls picks neither by itself (the MySQL
/// client's `ClientConfig::builder()` would panic).
#[cfg(not(target_arch = "wasm32"))]
#[expect(
    deprecated,
    reason = "rustls 0.23.48 deprecates ring for lacking post-quantum key exchange; moving every \
              client to aws-lc-rs is a separate change"
)]
pub(crate) fn tls_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Largest custom CA certificate bundle read (`sslrootcert`, `ssl-ca`, `ca`).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const MAX_CA_BYTES: u64 = 1 << 20;

/// How [`read_ca_roots`] treats non-PEM custom CA files.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CaDer {
    /// PEM only (`sslrootcert`).
    None,
    /// Single DER certificate when the file extension is `.der` (`ca`).
    Extension,
    /// Single DER certificate regardless of extension when no PEM block header is present (`ssl-ca`).
    Fallback,
}

/// Reads and validates a custom CA certificate file (`<= 1 MiB`, regular file, valid PEM or single
/// DER per `der`), never echoing file contents in an error.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_ca_roots(label: &str, file: &Path, der: CaDer) -> Result<rustls::RootCertStore> {
    use rustls::pki_types::{CertificateDer, pem::PemObject};
    use std::io::Read;

    let bad = |msg: &str| DataError::Format(format!("{label} {}: {msg}", file.display()));
    let io_err = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => bad("no such file"),
        std::io::ErrorKind::PermissionDenied => bad("permission denied"),
        _ => bad("couldn't read file"),
    };
    let meta = std::fs::metadata(file).map_err(io_err)?;
    if !meta.is_file() {
        return Err(bad("not a file"));
    }
    if meta.len() > MAX_CA_BYTES {
        return Err(bad("file is larger than 1 MB"));
    }
    let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    std::fs::File::open(file).map_err(io_err)?.take(MAX_CA_BYTES + 1).read_to_end(&mut bytes).map_err(io_err)?;
    if bytes.len() as u64 > MAX_CA_BYTES {
        return Err(bad("file is larger than 1 MB"));
    }
    if bytes.is_empty() {
        return Err(bad("no certificates"));
    }
    let mut roots = rustls::RootCertStore::empty();
    let pem_bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let has_pem = pem_bytes.windows(10).any(|w| w == b"-----BEGIN");
    let try_der = match der {
        CaDer::None => false,
        CaDer::Extension => !has_pem && file.extension().is_some_and(|e| e.eq_ignore_ascii_case("der")),
        CaDer::Fallback => !has_pem,
    };
    if try_der {
        roots.add(CertificateDer::from(bytes)).map_err(|_| bad("invalid certificate"))?;
        return Ok(roots);
    }
    for cert in CertificateDer::pem_slice_iter(pem_bytes) {
        let cert = cert.map_err(|_| bad("invalid certificate"))?;
        roots.add(cert).map_err(|_| bad("invalid certificate"))?;
    }
    if roots.is_empty() {
        return Err(bad("no certificates"));
    }
    Ok(roots)
}

#[cfg(test)]
mod own_box_tests;
#[cfg(test)]
pub(crate) mod tests;

pub mod chunk_memory;
#[cfg(not(target_arch = "wasm32"))]
pub mod spill;
pub mod split;
