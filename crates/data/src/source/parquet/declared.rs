//! What a Parquet file declares about its geometry: the column holding it, its coordinate system,
//! its edges and its epoch. From the column's native type (`GEOMETRY` or `GEOGRAPHY`), which is the
//! source of truth when there is one, and from the `geo` metadata of GeoParquet
//! (<https://github.com/opengeospatial/geoparquet/blob/v2.0.0/format-specs/geoparquet.md>,
//! <https://github.com/apache/parquet-format/blob/apache-parquet-format-2.12.0/Geospatial.md>).

use super::GeometryColumns;
use super::{DataError, ParquetMetaData, Physical, Reproject, Result, crs_code, crs_id_code, is_crs84};
use crate::loss::{LossCode, Note, Notes};
use crate::raster::Crs;
use crate::raster::planetary::{self, Declared};
use crate::raster::wkt::{self, clip};
use parquet::basic::LogicalType;
use serde_json::{Value, json};

/// The error of a file with no geometry column at all, which opens as a standalone table (#3539).
const NO_GEOMETRY: &str = "not a GeoParquet file: no geometry column";

/// Whether `e` says the file has no geometry column at all ([`NO_GEOMETRY`]).
pub(super) fn no_geometry(e: &DataError) -> bool {
    matches!(e, DataError::Format(m) if m == NO_GEOMETRY)
}

/// The names taken for a geometry column's when nothing says which column it is.
const USUAL_NAMES: [&str; 5] = ["geometry", "geom", "wkb_geometry", "the_geom", "wkb"];

/// The metadata's major versions read: before 1.0, 1.x and 2.x.
const MAJOR_VERSIONS: std::ops::RangeInclusive<u32> = 0..=2;

/// The GeoArrow encodings of GeoParquet 1.1, which store coordinates in structs and lists.
const GEOARROW: [&str; 6] = ["point", "linestring", "polygon", "multipoint", "multilinestring", "multipolygon"];

/// Refuses a geometry column whose `geo` metadata entry `meta` gives an encoding other than WKB,
/// naming it and the way out.
fn check_encoding(meta: Option<&Value>) -> Result<()> {
    let encoding = meta.and_then(|c| c.get("encoding")).and_then(Value::as_str).unwrap_or("WKB");
    if encoding.eq_ignore_ascii_case("wkb") {
        return Ok(());
    }
    let kind = if GEOARROW.iter().any(|g| g.eq_ignore_ascii_case(encoding)) { "the GeoArrow encoding" } else { "the encoding" };
    Err(DataError::Unsupported(format!(
        "GeoParquet geometry stored in {kind} '{}'; RustGIS reads WKB-encoded geometry: open a WKB-encoded copy of the file",
        clip(encoding)
    )))
}

/// The longest authority, or code, of a native type's `authority:code`.
const MAX_NAME: usize = 64;

/// The longest PROJJSON, in bytes, read to compare two definitions by their parameters.
const MAX_DEFINITION: usize = 64 << 10;

/// A column's native type.
struct Native {
    /// Its `crs` as written; absent means OGC:CRS84.
    crs: Option<String>,
    /// A `GEOGRAPHY`'s edges; `None` for a `GEOMETRY`, whose edges are straight.
    edges: Option<String>,
}

/// The geometry column of a file and what the file declares about it.
pub(super) struct Column {
    pub name: String,
    /// Its leaf column index.
    pub leaf: usize,
    /// The `geo` metadata, when the file has some that can be read.
    geo: Option<Value>,
    native: Option<Native>,
    /// The coordinate system, resolved.
    pub reproject: Reproject,
    /// What was assumed, dropped or left unused. The columns left out aren't among them.
    pub notes: Notes,
    /// A `bbox` struct that nothing declares is this column's: the metadata names the column, or
    /// it has a usual name and no other is before it, or it is the only geometry column.
    pub plain_bbox: bool,
    /// The file says that its coordinate system is unknown ([`unknown_note`]).
    pub unknown_crs: bool,
    /// Whether this column was chosen by name and differs from the file's main geometry column.
    pub is_secondary: bool,
    /// Its coordinates are read in a system given when it was opened, not the one it declares.
    given: bool,
}

/// A declared system by its `authority:code`, else its name, as a notice names one RustGIS refuses.
fn said_name(v: &Value) -> String {
    let id = v.get("id");
    let part = |k: &str| id.and_then(|i| i.get(k)).map(|p| p.as_str().map_or_else(|| p.to_string(), str::to_string));
    match (part("authority"), part("code")) {
        (Some(authority), Some(code)) => format!("{}:{}", clip(&authority), clip(&code)),
        _ => v.get("name").and_then(Value::as_str).map_or_else(|| "its coordinate system".to_string(), clip),
    }
}

/// A usable system a file declares, as [`Column::declared`] names it to be set aside.
enum DeclaredSystem {
    System(Crs),
    /// An ESRI code, compared with the system given by its definition without building it.
    Esri(u32),
    /// Another body's longitude/latitude system, read as Earth longitude/latitude only as a
    /// fallback: named as the file declares it, and never equal to a given system.
    Planetary(String),
}

/// The system [`Column::system`] resolves a declaration to, keeping a planetary longitude/latitude
/// fallback apart from a genuine Earth `Crs::LonLat`.
enum ResolvedSystem {
    System(Crs),
    PlanetaryFallback,
}

impl DeclaredSystem {
    /// Whether it is `given`.
    fn is(&self, given: Crs) -> bool {
        match self {
            DeclaredSystem::System(crs) => *crs == given,
            // Compare the supplied custom definition against the ESRI catalog entry rather than
            // its display label: a custom WKT can carry the title `ESRI:<code>` with other
            // parameters.
            DeclaredSystem::Esri(code) => given.custom_def().is_some_and(|def| {
                crate::raster::crs::esri_proj4(*code) == Some(def.proj4.as_str())
                    && (def.wkt.as_deref() == crate::raster::crs::esri_wkt(*code)
                        || (def.wkt.is_none() && def.label == format!("ESRI:{code}")))
            }),
            DeclaredSystem::Planetary(_) => false,
        }
    }

    fn name(&self) -> String {
        match self {
            DeclaredSystem::System(crs) => named(*crs),
            DeclaredSystem::Esri(code) => format!("ESRI:{code}"),
            DeclaredSystem::Planetary(name) => name.clone(),
        }
    }
}

/// A system as a notice or a source's info names it: by its label where that reads back as the
/// system (an EPSG or ESRI code), else by its definition, as a custom PROJ or PROJJSON system's label
/// ("Custom PROJ") names none.
pub(super) fn named(crs: Crs) -> String {
    let label = crs.label();
    if Crs::parse(&label).ok() == Some(crs) { label } else { crs.definition_text() }
}

impl Column {
    /// Finds the geometry column and its coordinate system. The column is the `geo` metadata's
    /// primary one, else one with a native type (one of the usual names first, else the first in
    /// the file, saying which when there are several), else a binary one with a usual name.
    pub(super) fn find(md: &ParquetMetaData) -> Result<Column> {
        Self::find_chosen(md, None, None)
    }

    /// [`Column::find`], or the geometry column `chosen` names (one of [`geometry_columns`], as
    /// `"layer"` picks one): its own coordinate system, types and covering are read, and the file's
    /// other geometry columns are left out as they are for the main one. Its coordinates are read in
    /// `given` when there is one (`crs` of Add Data), whatever the file declares: a usable system it
    /// declares that differs is said set aside, in a plain notice (an override asked for loses
    /// nothing), and one it declares unknown or that can't be read isn't said at all.
    pub(super) fn find_chosen(md: &ParquetMetaData, chosen: Option<&str>, given: Option<Crs>) -> Result<Column> {
        let schema = md.file_metadata().schema_descr();
        let geo_text = key(md, "geo");
        let geo = geo_text.and_then(|v| serde_json::from_str::<Value>(v).ok()).filter(Value::is_object);
        if let Some(geo) = &geo {
            check_version(geo)?;
        }
        let binary = |i: usize| schema.column(i).physical_type() == Physical::BYTE_ARRAY;
        let main = main_column(md, geo.as_ref(), chosen.is_none());
        // A column chosen by name: a plain `bbox` struct stays the main column's.
        let (leaf, name, plain_bbox, mut notes, is_secondary) = match chosen {
            Some(chosen) => match main {
                Ok((leaf, main_name, plain_bbox, notes)) if chosen == main_name => (leaf, main_name, plain_bbox, notes, false),
                other => {
                    let listed = listed(md, geo.as_ref());
                    if let Some(leaf) = listed.iter().find(|(_, c)| c == chosen).map(|&(i, _)| i) {
                        (leaf, chosen, false, Notes::new(), true)
                    } else {
                        if let Err(ref e) = other
                            && no_geometry(e)
                        {
                            return Err(other.err().unwrap_or_else(|| DataError::Format(NO_GEOMETRY.into())));
                        }
                        // One it has, in an encoding that isn't read (a struct, so not among them).
                        let meta = geo.as_ref().and_then(|g| g.get("columns")).and_then(|c| c.get(chosen));
                        check_encoding(meta).map_err(|e| with_other_columns(e, md))?;
                        let names: Vec<String> = geometry_columns(md).names.iter().map(|c| format!("'{}'", clip(c))).collect();
                        if let Err(e) = other
                            && names.is_empty()
                        {
                            return Err(e);
                        }
                        return Err(DataError::Format(format!(
                            "no geometry column '{}': its geometry columns are {}",
                            clip(chosen),
                            names.join(", ")
                        )));
                    }
                }
            },
            None => {
                let (leaf, name, plain_bbox, notes) = main.map_err(|e| with_other_columns(e, md))?;
                (leaf, name, plain_bbox, notes, false)
            }
        };
        // Chosen by name, nothing needs saying of which column is read.
        if chosen.is_some() {
            notes = Notes::new();
        }
        let native = native(schema.column(leaf).logical_type_ref());
        let name = name.to_string();
        let mut column = Column {
            name,
            leaf,
            geo,
            native,
            reproject: Reproject { crs: Crs::LonLat, t: None, vertical: None, assumed: false },
            notes,
            plain_bbox,
            unknown_crs: false,
            is_secondary,
            given: given.is_some(),
        };
        check_encoding(column.meta()).map_err(|e| with_other_columns(e, md))?;
        if !binary(leaf) {
            let error = DataError::Format(format!("geometry column '{}' is not binary", column.name));
            return Err(with_other_columns(error, md));
        }
        let unread_geo = geo_text.is_some() && column.geo.is_none();
        let before = column.notes.len();
        let crs = column.crs(md);
        // Whether the epoch the file gives belongs to the system read: not when a system given sets
        // aside the one declared (said), or one declared unknown or unreadable (meaningless).
        let mut epoch_read = true;
        column.reproject = match (crs, given) {
            (crs, Some(given)) => {
                // Which of the file's declarations would be read is beside the point.
                column.notes.truncate(before);
                let declared = match column.declared(crs) {
                    Ok(declared) => declared,
                    // One RustGIS refuses is set aside as plainly: the file opens in the one given.
                    Err(refused) => {
                        column.notes.push(format!(
                            "the file declares {refused}, which can't be used; {} given when it was added is used instead",
                            named(given)
                        ));
                        None
                    }
                };
                // The epoch comes from the `geo` metadata, so it belongs to the system read only
                // when the metadata's own `crs` entry is the given system.
                epoch_read = column.meta_crs().is_some_and(|said| column.declared(said).ok().flatten().is_some_and(|d| d.is(given)));
                if let Some(declared) = declared.filter(|d| !d.is(given)) {
                    column.notes.push(format!(
                        "the file declares the coordinate system {}; {}, given when it was added, is used instead",
                        declared.name(),
                        named(given)
                    ));
                }
                Reproject::from_crs(given, &mut column.notes)
            }
            // Without the type, the system is only in the metadata that can't be read.
            (Said::Default, None) if unread_geo && column.native.is_none() => {
                column.notes.push(Note::loss(
                    LossCode::AssumedCrs,
                    "its 'geo' metadata can't be read, so its coordinate system isn't known; read as longitude/latitude",
                ));
                Reproject::from_crs(Crs::LonLat, &mut column.notes)
            }
            (crs, None) => column.resolve(crs)?,
        };
        if unread_geo && column.native.is_some() && given.is_none() {
            column.notes.push("its 'geo' metadata can't be read, so only its geometry column's own type is used");
        }
        // An empty file loses nothing.
        if md.file_metadata().num_rows() != 0 {
            if epoch_read {
                column.note_epoch();
            }
            column.note_edges(md);
        }
        Ok(column)
    }

    /// Whether every row group's statistics list its geometries' types, all of them points.
    fn native_points(&self, md: &ParquetMetaData) -> bool {
        // 1 is a point and 4 a multipoint.
        self.native_types(md).all(|t| t.is_some_and(|t| t.iter().all(|t| matches!(t % 1000, 1 | 4))))
    }

    /// The ISO WKB codes (thousands for Z and M) of the types in each row group, by its statistics;
    /// `None` for one whose statistics don't say.
    fn native_types<'a>(&'a self, md: &'a ParquetMetaData) -> impl Iterator<Item = Option<&'a Vec<i32>>> {
        md.row_groups().iter().map(|g| {
            let types = g.columns().get(self.leaf).and_then(|c| c.geo_statistics()).and_then(|s| s.geospatial_types());
            types.filter(|t| !t.is_empty())
        })
    }

    /// The notice for coordinates read as longitude/latitude that aren't, as a Shapefile's: the
    /// file says they are, or it says nothing (no native type and no `geo` metadata). Plain when
    /// they are read so because longitude/latitude was given.
    pub(super) fn beyond_note(&self) -> Note {
        let text = "coordinates are not longitude/latitude; RustGIS reads them as WGS 84 and they may draw out of place: load the layer and give its system with Define Projection";
        if self.given || self.native.is_some() || self.meta().is_some() {
            Note::plain(text)
        } else {
            Note::loss(LossCode::AssumedCrs, text)
        }
    }

    /// The usable system the file declares, `said` as [`Column::crs`] gives it, for saying that a
    /// given one sets it aside: `None` when it declares none (no native type and no `geo` metadata
    /// that can be read), declares it unknown, or declares one RustGIS can't read or place; the
    /// name of one RustGIS refuses as the error.
    fn declared(&mut self, said: Said) -> std::result::Result<Option<DeclaredSystem>, String> {
        match said {
            Said::Default if self.native.is_none() && self.meta().is_none() => return Ok(None),
            Said::Unknown | Said::Unresolved(_) => return Ok(None),
            _ => {}
        }
        // An ESRI code RustGIS knows, by its code: its system isn't built (or kept) to be set aside.
        // Checked after `crs_code` and `planetary::projjson`, as [`Column::system`] resolves them.
        if let Said::System(v) = &said
            && crs_code(Some(v)).is_none()
            && planetary::projjson(v).is_none()
            && let Some(code) = esri_code(v)
        {
            return Ok(Some(DeclaredSystem::Esri(code)));
        }
        let name = match &said {
            Said::System(v) => said_name(v),
            _ => "its coordinate system".to_string(),
        };
        // Named apart, without what converts from it (a grid it would wait for, say): what naming it
        // would say is set aside with it.
        let notes = std::mem::take(&mut self.notes);
        let named = self.system(said);
        let assumed = self.notes.iter().any(|n| n.loss == Some(LossCode::AssumedCrs));
        self.notes = notes;
        // One RustGIS refuses (another body's projected system, say), by its name.
        match named {
            Ok(ResolvedSystem::PlanetaryFallback) => {
                let name = if name.trim().is_empty() || name == "its coordinate system" { "another body's".to_string() } else { name };
                Ok(Some(DeclaredSystem::Planetary(name)))
            }
            Ok(ResolvedSystem::System(crs)) => Ok((!assumed).then_some(DeclaredSystem::System(crs))),
            Err(_) => Err(name),
        }
    }

    /// The `geo` metadata's own `crs` entry, when the file has metadata for this column.
    fn meta_crs(&self) -> Option<Said> {
        self.meta().map(|meta| match meta.get("crs") {
            None => Said::Default,
            Some(Value::Null) => Said::Unknown,
            Some(v) => Said::System(v.clone()),
        })
    }

    /// The `geo` metadata's entry for this column.
    pub(super) fn meta(&self) -> Option<&Value> {
        self.columns().and_then(|c| c.get(&self.name))
    }

    /// The `geo` metadata's columns.
    pub(super) fn columns(&self) -> Option<&Value> {
        self.geo.as_ref()?.get("columns")
    }

    /// The coordinate system declared: the native type's when it has one, else the `geo`
    /// metadata's. A system the type only names, which the metadata gives in full, is read from the
    /// metadata; a type naming one RustGIS can't resolve is too. Says when they disagree.
    fn crs(&mut self, md: &ParquetMetaData) -> Said {
        let geo = self.meta_crs();
        let Some(native) = &self.native else { return geo.unwrap_or(Said::Default) };
        let native = Said::native(native.crs.as_deref(), md);
        let Some(geo) = geo else { return native };
        // A type that only names a system leaves its definition to the metadata.
        let only_named = match &native {
            Said::Unresolved(_) => true,
            Said::System(v) => v.as_object().is_some_and(|o| o.len() == 1),
            Said::Default | Said::Unknown => false,
        };
        if native.same(&geo) {
            let from_geo = native.usable().is_none() && (only_named || geo.usable().is_some());
            return if from_geo { geo } else { native };
        }
        if matches!((&native, &geo), (Said::Unresolved(_), Said::System(_) | Said::Unknown)) {
            self.notes.push(format!(
                "its geometry column's type gives the coordinate system {}, which RustGIS can't read, and its 'geo' metadata {}: the metadata's is used",
                native.name(),
                geo.name()
            ));
            return geo;
        }
        let differ = if native.identity() == Identity::None || geo.identity() == Identity::None {
            "coordinate systems that can't be told to be the same"
        } else {
            "different coordinate systems"
        };
        self.notes.push(format!(
            "its geometry column's type and its 'geo' metadata give {differ} ({} and {}): the type's is used",
            native.name(),
            geo.name()
        ));
        native
    }

    /// How coordinates in the declared system are placed. Another body's system is said, or
    /// refused when its coordinates aren't longitude/latitude.
    fn resolve(&mut self, said: Said) -> Result<Reproject> {
        let vertical = match &said {
            Said::System(crs) => crate::crs_block::CrsBlock::of_projjson(crs),
            Said::Default | Said::Unknown | Said::Unresolved(_) => None,
        };
        let vertical = match vertical.transpose() {
            Ok(vertical) => vertical,
            Err(e) => {
                self.notes.push(Note::loss(
                    LossCode::DroppedVerticalCrs,
                    format!("its vertical system for heights can't be read ({}) and isn't kept; heights are read as they are", clip(&e)),
                ));
                Some(crate::crs_block::CrsBlock::unknown())
            }
        };
        // Longitude/latitude because the definition gives it, not in place of one that can't be used.
        let given = match &said {
            Said::System(crs) => crs_code(Some(crs)).map_or_else(|| is_crs84(crs), |code| Crs::from_epsg(code).is_some()),
            Said::Default | Said::Unknown | Said::Unresolved(_) => true,
        };
        let definition = match (&vertical, &said) {
            (Some(vertical), Said::System(system)) if vertical.is_ellipsoidal() => Some(system.clone()),
            _ => None,
        };
        let crs = match self.system(said)? {
            ResolvedSystem::System(crs) => crs,
            ResolvedSystem::PlanetaryFallback => Crs::LonLat,
        };
        let assumed = crs == Crs::LonLat && !given;
        // Its `id` can name another system than it defines, and is the one read.
        let vertical = if !assumed && definition.is_some_and(|system| !wkt::projjson_on_datum_of(&system, crs)) {
            self.notes.push(wkt::vertical_dropped(wkt::ANOTHER_DATUM));
            Some(crate::crs_block::CrsBlock::unknown())
        } else {
            vertical
        };
        Ok(Reproject::from_crs(crs, &mut self.notes).assumed(assumed).with_vertical(vertical, &mut self.notes))
    }

    /// The declared system [`Column::resolve`] places coordinates from, without what converts from
    /// it: longitude/latitude, with a note, for one RustGIS can't use.
    fn system(&mut self, said: Said) -> Result<ResolvedSystem> {
        let notes = &mut self.notes;
        let crs = match said {
            Said::Default => return Ok(ResolvedSystem::System(Crs::LonLat)),
            Said::Unknown => {
                // Said once its coordinates can be looked at ([`unknown_note`]).
                self.unknown_crs = true;
                return Ok(ResolvedSystem::System(Crs::LonLat));
            }
            Said::Unresolved(text) => {
                notes.push(Note::loss(
                    LossCode::AssumedCrs,
                    format!("its geometry column's coordinate system '{text}' isn't one RustGIS can read; read as longitude/latitude"),
                ));
                return Ok(ResolvedSystem::System(Crs::LonLat));
            }
            Said::System(v) => v,
        };
        let code = crs_code(Some(&crs));
        if code.is_none() {
            match planetary::projjson(&crs) {
                Some(Declared::Refused(e)) => return Err(DataError::Format(format!("its coordinate system: {e}"))),
                Some(Declared::LonLat { note, .. }) => {
                    notes.push(note.prefixed("its coordinate system"));
                    return Ok(ResolvedSystem::PlanetaryFallback);
                }
                None => {}
            }
            if let Some(esri) = esri(&crs) {
                if esri.is_planetary() {
                    let system = esri.label();
                    if !esri.is_geographic() {
                        let why = planetary::refused(&system, planetary::PROJECTED);
                        return Err(DataError::Format(format!("its coordinate system: {why}")));
                    }
                    notes.push(format!("its coordinate system: {}", planetary::read_note(&system)));
                }
                return Ok(ResolvedSystem::System(esri));
            }
            if !is_crs84(&crs) {
                // A coordinate system given without an EPSG code (and not OGC:CRS84) can't be converted.
                notes.push(Note::loss(LossCode::AssumedCrs, "its coordinate system has no EPSG code; read as longitude/latitude"));
            }
        }
        Ok(ResolvedSystem::System(Reproject::epsg_system(code, notes)))
    }

    /// Says that the coordinates' epoch isn't kept.
    fn note_epoch(&mut self) {
        let epoch = match self.meta().and_then(|m| m.get("epoch")) {
            None | Some(Value::Null) => return,
            Some(v) => clip(&v.to_string()),
        };
        self.notes.push(Note::loss(
            LossCode::DroppedEpoch,
            format!("its coordinate epoch ({epoch}) isn't kept: positions are read as if the system didn't change over time"),
        ));
    }

    /// Says that edges other than straight lines are read as straight lines. Points have none.
    fn note_edges(&mut self, md: &ParquetMetaData) {
        let meta = self.meta();
        let edges = match self.native.as_ref().and_then(|n| n.edges.clone()) {
            Some(edges) => edges,
            None => match meta.and_then(|m| m.get("edges")) {
                None | Some(Value::Null) => return,
                Some(Value::String(s)) if s.eq_ignore_ascii_case("planar") => return,
                Some(Value::String(s)) => clip(s),
                Some(v) => clip(&v.to_string()),
            },
        };
        let mut types = meta.and_then(|m| m.get("geometry_types")).and_then(Value::as_array).into_iter().flatten().peekable();
        let points =
            types.peek().is_some() && types.all(|t| t.as_str().and_then(super::geometry_type_name) == Some(crate::GeometryType::Point));
        if !points && !self.native_points(md) {
            self.notes.push(Note::loss(
                LossCode::ApproximatedCurve,
                format!("its edges follow the Earth's curve ({edges}) and are read as straight lines between their vertices"),
            ));
        }
    }

    /// Whether polygon rings lie on their left side: true only when the `geo` metadata declares
    /// `"orientation": "counterclockwise"` and the column's edges are spherical (the native
    /// `GEOGRAPHY` type's algorithm when present, otherwise `geo`'s `"edges"`).
    pub(super) fn polygon_on_left(&self) -> bool {
        let meta = self.meta();
        let counterclockwise =
            meta.and_then(|c| c.get("orientation")).and_then(Value::as_str).is_some_and(|o| o.eq_ignore_ascii_case("counterclockwise"));
        if !counterclockwise {
            return false;
        }
        let edges = match &self.native {
            Some(native) => native.edges.as_deref(),
            None => meta.and_then(|c| c.get("edges")).and_then(Value::as_str),
        };
        edges.is_some_and(|e| e.eq_ignore_ascii_case("spherical"))
    }
}

/// The notice for a file that declares its system unknown, which says so when its coordinates
/// (`extent`, as the file holds them, empty when none are known) can't be degrees.
pub(super) fn unknown_note(extent: &rustgis_geom::Extent) -> Note {
    let what = if extent.beyond_lonlat() {
        "the file says its coordinate system is unknown, and its coordinates are not longitude/latitude; RustGIS reads them as WGS 84 and they may draw out of place: load the layer and give its system with Define Projection"
    } else if extent.is_empty() {
        "the file says its coordinate system is unknown; read as longitude/latitude, though its coordinates couldn't be checked: if they aren't, load the layer and give its system with Define Projection"
    } else {
        "the file says its coordinate system is unknown; read as longitude/latitude"
    };
    Note::loss(LossCode::AssumedCrs, what)
}

/// A coordinate system as a file declares it.
#[derive(PartialEq)]
enum Said {
    /// None given: OGC:CRS84.
    Default,
    /// Declared unknown: `crs: null` or `srid:0`.
    Unknown,
    /// PROJJSON, or its `id` alone for a system given by authority and code.
    System(Value),
    /// A native type's text that isn't any form RustGIS reads, or names nothing in the file.
    Unresolved(String),
}

/// A system's identity, to compare two declarations of it by.
#[derive(PartialEq)]
enum Identity {
    LonLat,
    Unknown,
    Epsg(u32),
    /// Another authority's code.
    Code(String),
    /// Without a code, or not read.
    None,
}

impl Said {
    /// The system of a native type's `crs`: inline PROJJSON, `authority:code`, `srid:<id>` (an
    /// EPSG code) or `projjson:<key>`, a key of the file's metadata.
    fn native(text: Option<&str>, md: &ParquetMetaData) -> Said {
        let Some(text) = text.map(str::trim) else { return Said::Default };
        let unresolved = || Said::Unresolved(clip(text));
        let definition = |v: &str| match serde_json::from_str::<Value>(v) {
            // An object that defines no system, by its type, says nothing. Without a type, its code
            // names one.
            Ok(v) if v.get("type").map_or(id(&v).is_some(), |t| t.as_str().is_some_and(|t| t.ends_with("CRS"))) => Said::System(v),
            _ => unresolved(),
        };
        if text.starts_with('{') {
            return definition(text);
        }
        let Some((authority, code)) = text.split_once(':').map(|(a, c)| (a.trim(), c.trim())) else { return unresolved() };
        if authority.eq_ignore_ascii_case("projjson") {
            return key(md, code).map_or_else(unresolved, definition);
        }
        if authority.eq_ignore_ascii_case("srid") {
            return match code.parse::<u32>() {
                Ok(0) => Said::Unknown,
                Ok(n) => Said::System(json!({"id": {"authority": "EPSG", "code": n}})),
                Err(_) => unresolved(),
            };
        }
        let name =
            |s: &str| !s.is_empty() && s.len() <= MAX_NAME && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
        if name(authority) && name(code) {
            return Said::System(json!({"id": {"authority": authority, "code": code}}));
        }
        unresolved()
    }

    fn identity(&self) -> Identity {
        let v = match self {
            Said::Default => return Identity::LonLat,
            Said::Unknown => return Identity::Unknown,
            Said::Unresolved(_) => return Identity::None,
            Said::System(v) => v,
        };
        match crs_id_code(Some(v)) {
            Some(4326) => Identity::LonLat,
            Some(code) => Identity::Epsg(code),
            None if is_crs84(v) => Identity::LonLat,
            None => id(v).map_or(Identity::None, |(a, c)| Identity::Code(format!("{a}:{c}").to_ascii_uppercase())),
        }
    }

    /// Whether `other` declares the same system, in whatever form. A definition without a code is
    /// told by its name and its parameters.
    fn same(&self, other: &Said) -> bool {
        let (a, b) = (self.identity(), other.identity());
        if self == other {
            return true;
        }
        if a != Identity::None && b != Identity::None {
            return a == b;
        }
        match (self.definition(), other.definition()) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }

    /// The name and the parameters (as a PROJ definition) of the system, by its own definition or
    /// its EPSG code's. `None` when there is none or it can't be read.
    fn definition(&self) -> Option<(String, String)> {
        let system = match self {
            Said::System(v) if v.get("type").is_some() => {
                let text = v.to_string();
                if text.len() > MAX_DEFINITION {
                    return None;
                }
                terrio_crs::SpatialRef::from_projjson(&text).ok()?
            }
            _ => match self.identity() {
                Identity::LonLat => terrio_crs::SpatialRef::from_epsg(4326).ok()?,
                Identity::Epsg(code) => terrio_crs::SpatialRef::from_epsg(code).ok()?,
                Identity::Unknown | Identity::Code(_) | Identity::None => return None,
            },
        };
        Some((system.name()?.to_ascii_lowercase(), system.to_proj4()?))
    }

    /// The system RustGIS reads it in, `None` for one it can't use.
    fn usable(&self) -> Option<Crs> {
        match self {
            Said::System(v) => match crs_code(Some(v)) {
                Some(code) => Crs::from_epsg(code),
                None if is_crs84(v) => Some(Crs::LonLat),
                None => esri(v),
            },
            Said::Default => Some(Crs::LonLat),
            Said::Unknown | Said::Unresolved(_) => None,
        }
    }

    /// The system as a notice names it.
    fn name(&self) -> String {
        match self {
            Said::Default => "OGC:CRS84, the default".into(),
            Said::Unknown => "unknown".into(),
            Said::Unresolved(text) => format!("'{text}'"),
            Said::System(v) => match (id(v), v.get("name").and_then(Value::as_str)) {
                (Some((a, c)), _) => clip(&format!("{a}:{c}")),
                (None, Some(name)) => clip(name),
                (None, None) => "one with no code".into(),
            },
        }
    }
}

/// Finds the file's main geometry column (without resolving its coordinate system): the `geo`
/// metadata's `primary_column`, else a native-typed binary column, else a binary column with a
/// usual name.
fn main_column<'a>(md: &'a ParquetMetaData, geo: Option<&Value>, check_primary_encoding: bool) -> Result<(usize, &'a str, bool, Notes)> {
    let schema = md.file_metadata().schema_descr();
    let mut notes = Notes::new();
    // The top-level columns, which may hold the geometry, with their leaf index.
    let columns: Vec<(usize, &str)> = (0..schema.num_columns())
        .filter_map(|i| {
            let c = schema.columns().get(i)?;
            (c.path().parts().len() == 1 && c.max_rep_level() == 0).then(|| (i, c.name()))
        })
        .collect();
    let binary = |i: usize| schema.column(i).physical_type() == Physical::BYTE_ARRAY;
    match geo.and_then(|g| g.get("primary_column")).and_then(Value::as_str) {
        Some(primary) => {
            if check_primary_encoding {
                // A GeoArrow encoding is a struct or list, not one top-level column: say what it is
                // rather than that there's no such column.
                let meta = geo.and_then(|g| g.get("columns")).and_then(|c| c.get(primary));
                check_encoding(meta)?;
            }
            let (leaf, name) =
                columns.iter().copied().find(|(_, c)| *c == primary).ok_or_else(|| DataError::Format(format!("no column '{primary}'")))?;
            Ok((leaf, name, true, notes))
        }
        None => {
            let natives: Vec<(usize, &str)> =
                columns.iter().copied().filter(|&(i, _)| binary(i) && native(schema.column(i).logical_type_ref()).is_some()).collect();
            let named: Vec<(usize, &str)> = columns.iter().copied().filter(|&(i, _)| binary(i)).collect();
            let found = usual(&natives)
                .or_else(|| natives.first().copied())
                .or_else(|| usual(&named))
                .ok_or_else(|| DataError::Format(NO_GEOMETRY.into()))?;
            if natives.len() > 1 {
                notes.push(format!(
                    "it has {} geometry columns and nothing says which is the main one: '{}' is read",
                    natives.len(),
                    clip(found.1)
                ));
            }
            let plain_bbox = usual(&named).map_or(natives.len() == 1, |usual| usual == found);
            Ok((found.0, found.1, plain_bbox, notes))
        }
    }
}

/// The top-level binary columns the `geo` metadata declares geometry or whose native type is one,
/// with their leaf index, in the file's order.
fn listed(md: &ParquetMetaData, geo: Option<&Value>) -> Vec<(usize, String)> {
    let schema = md.file_metadata().schema_descr();
    let declared = geo.and_then(|g| g.get("columns")).and_then(Value::as_object);
    (0..schema.num_columns())
        .filter_map(|i| {
            let c = schema.columns().get(i)?;
            let top = c.path().parts().len() == 1 && c.max_rep_level() == 0 && c.physical_type() == Physical::BYTE_ARRAY;
            let geometry = declared.is_some_and(|d| d.contains_key(c.name())) || native(c.logical_type_ref()).is_some();
            (top && geometry).then(|| (i, c.name().to_string()))
        })
        .collect()
}

/// The geometry columns of a file, which open as layers of their own (`"layer"`): the main one
/// first ([`main_column`]), then the others the `geo` metadata declares or whose native type is
/// one, in the file's order. Does not resolve the primary column's coordinate system so a refused
/// primary system cannot hide readable secondary columns. When the primary column itself can't be
/// read (a GeoArrow encoding, or a column that isn't there or isn't binary), the others alone, and
/// none is the main one. Empty for a file with no geometry column or an unsupported GeoParquet
/// version.
pub(super) fn geometry_columns(md: &ParquetMetaData) -> GeometryColumns {
    let none = GeometryColumns { names: Vec::new(), main: false, unread: Vec::new() };
    let geo = key(md, "geo").and_then(|v| serde_json::from_str::<Value>(v).ok()).filter(Value::is_object);
    if let Some(geo) = &geo
        && check_version(geo).is_err()
    {
        return none;
    }
    let schema = md.file_metadata().schema_descr();
    let primary = geo.as_ref().and_then(|g| g.get("primary_column")).and_then(Value::as_str);
    let main = main_column(md, geo.as_ref(), true)
        .ok()
        .filter(|(leaf, ..)| schema.column(*leaf).physical_type() == Physical::BYTE_ARRAY)
        .map(|(_, name, ..)| name.to_string());
    // Without a primary column named, a file with no main one is a table.
    if main.is_none() && primary.is_none() {
        return none;
    }
    let declared = geo.as_ref().and_then(|g| g.get("columns"));
    let is_main = main.is_some();
    let mut names: Vec<String> = main.into_iter().collect();
    for (_, c) in listed(md, geo.as_ref()) {
        // (Beside a main one that is read, one that can't be is still a column: naming it says why.)
        if !names.contains(&c) && (is_main || check_encoding(declared.and_then(|d| d.get(&c))).is_ok()) {
            names.push(c);
        }
    }
    let unread = declared.and_then(Value::as_object).into_iter().flat_map(|d| d.keys()).filter(|c| !names.contains(c)).cloned().collect();
    GeometryColumns { names, main: is_main, unread }
}

/// `error`, why the main geometry column can't be read, with the file's other ones that can be.
fn with_other_columns(error: DataError, md: &ParquetMetaData) -> DataError {
    let columns = geometry_columns(md);
    if columns.main || columns.names.is_empty() {
        return error;
    }
    let names: Vec<String> = columns.names.iter().map(|c| format!("'{}'", clip(c))).collect();
    let with = |text: String| {
        format!(
            "{text}, or name another of its geometry columns as the \"layer\" of Add Data (of the file itself, not by a web address): {}",
            names.join(", ")
        )
    };
    match error {
        DataError::Unsupported(text) => DataError::Unsupported(with(text)),
        DataError::Format(text) => DataError::Format(with(text)),
        error => error,
    }
}

/// The column with the first of the usual names, among columns with their leaf index.
fn usual<'a>(among: &[(usize, &'a str)]) -> Option<(usize, &'a str)> {
    USUAL_NAMES.iter().find_map(|n| among.iter().copied().find(|(_, c)| c == n))
}

/// A native geometry type's declaration, `None` for any other type.
fn native(ty: Option<&LogicalType>) -> Option<Native> {
    match ty? {
        LogicalType::Geometry(g) => Some(Native { crs: g.crs.clone(), edges: None }),
        LogicalType::Geography(g) => Some(Native {
            crs: g.crs.clone(),
            edges: Some(g.algorithm.unwrap_or_default().to_string().trim_start_matches('_').to_ascii_lowercase()),
        }),
        _ => None,
    }
}

/// The value of a key of the file's metadata.
fn key<'a>(md: &'a ParquetMetaData, key: &str) -> Option<&'a str> {
    md.file_metadata().key_value_metadata()?.iter().find(|k| k.key == key)?.value.as_deref()
}

/// Refuses `geo` metadata of a major version RustGIS doesn't know, whose fields may mean
/// something else. One without a version is read.
fn check_version(geo: &Value) -> Result<()> {
    let (version, text) = match geo.get("version") {
        None | Some(Value::Null) => return Ok(()),
        Some(Value::String(s)) => (s.clone(), true),
        Some(v) => (v.to_string(), false),
    };
    let major = version.split('.').next().and_then(|m| m.trim().parse::<u32>().ok());
    if text && major.is_some_and(|m| MAJOR_VERSIONS.contains(&m)) {
        return Ok(());
    }
    Err(DataError::Unsupported(format!("GeoParquet version {} (versions up to 2.x are read)", clip(&version))))
}

/// A PROJJSON definition's authority and code.
fn id(crs: &Value) -> Option<(&str, String)> {
    let id = crs.get("id")?;
    let code = match id.get("code")? {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    Some((id.get("authority")?.as_str()?, code))
}

/// The system of an `ESRI` code.
/// The ESRI code `crs` names, when it is one RustGIS knows, without building its system.
fn esri_code(crs: &Value) -> Option<u32> {
    let (authority, code) = id(crs)?;
    let code = code.trim().parse().ok().filter(|_| authority.eq_ignore_ascii_case("ESRI"))?;
    crate::raster::crs::esri_proj4(code).map(|_| code)
}

fn esri(crs: &Value) -> Option<Crs> {
    let (authority, code) = id(crs)?;
    if !authority.eq_ignore_ascii_case("ESRI") {
        return None;
    }
    crate::raster::crs::esri_crs(code.trim().parse().ok()?)
}

#[cfg(test)]
mod tests {
    use super::super::Layer;
    use super::super::{ParquetSource, projjson};
    use super::*;
    use crate::Geometry;
    use crate::source::{FeatureSource, Request};
    use parquet::basic::{EdgeInterpolationAlgorithm as Edges, Repetition};
    use parquet::data_type::ByteArrayType;
    use parquet::file::metadata::KeyValue;
    use parquet::file::properties::WriterProperties;
    use parquet::file::writer::SerializedFileWriter;
    use rustgis_geom::Coord;
    use std::sync::Arc;

    const UTM: Coord = Coord::new(222146.7, 3893937.8);
    const DEGREES: Coord = Coord::new(-90.0, 35.0);

    /// A Parquet file of binary columns, each with a logical type and one row, a point at `at`, and
    /// the file's metadata.
    fn file(columns: &[(&str, Option<LogicalType>)], at: Coord, metadata: &[(&str, String)]) -> Vec<u8> {
        file_of(columns, at, metadata, false)
    }

    /// As [`file`], of a line from `at` when `line`.
    fn file_of(columns: &[(&str, Option<LogicalType>)], at: Coord, metadata: &[(&str, String)], line: bool) -> Vec<u8> {
        let fields = columns
            .iter()
            .map(|(name, ty)| {
                let ty = parquet::schema::types::Type::primitive_type_builder(name, Physical::BYTE_ARRAY)
                    .with_repetition(Repetition::REQUIRED)
                    .with_logical_type(ty.clone());
                Arc::new(ty.build().unwrap())
            })
            .collect();
        let schema = Arc::new(parquet::schema::types::Type::group_type_builder("schema").with_fields(fields).build().unwrap());
        let kv = metadata.iter().map(|(k, v)| KeyValue::new(k.to_string(), v.clone())).collect();
        let props = Arc::new(WriterProperties::builder().set_key_value_metadata(Some(kv)).build());
        let end = Coord::new(at.x + 1.0, at.y + 1.0);
        let geometry = if line { Geometry::Line(vec![vec![at, end]]) } else { Geometry::Point(at) };
        let mut writer = SerializedFileWriter::new(Vec::new(), schema, props).unwrap();
        let mut group = writer.next_row_group().unwrap();
        while let Some(mut column) = group.next_column().unwrap() {
            let wkb = crate::wkb::encode(&geometry);
            column.typed::<ByteArrayType>().write_batch(&[wkb.into()], None, None).unwrap();
            column.close().unwrap();
        }
        group.close().unwrap();
        writer.into_inner().unwrap()
    }

    fn geometry(crs: Option<&str>) -> Option<LogicalType> {
        Some(LogicalType::geometry(crs.map(str::to_string)))
    }

    /// `geo` metadata with the column's `more` members beside its encoding and types.
    fn geo(version: &str, more: Value) -> (&'static str, String) {
        let mut column = json!({"encoding": "WKB", "geometry_types": ["LineString"]});
        column.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        ("geo", json!({"version": version, "primary_column": "geometry", "columns": {"geometry": column}}).to_string())
    }

    fn open(columns: &[(&str, Option<LogicalType>)], at: Coord, metadata: &[(&str, String)]) -> ParquetSource {
        ParquetSource::open_bytes(file(columns, at, metadata), "t").unwrap()
    }

    /// The notes, each with its loss code.
    fn notes(s: &ParquetSource) -> Vec<(Option<LossCode>, String)> {
        s.info().notes.iter().map(|n| (n.loss, n.text.clone())).collect()
    }

    fn utm16() -> Value {
        projjson(Crs::from_epsg(26916).unwrap()).unwrap()
    }

    /// Each geometry column of a file is a layer of its own (`"layer"`): the main one first, read
    /// when none is named, each read with its own system, the others left out as for the main one.
    #[test]
    fn each_geometry_column_is_a_layer_of_its_own() {
        let columns = [("geometry", geometry(Some("EPSG:26916"))), ("centroid", geometry(None))];
        let bytes = file(&columns, DEGREES, &[]);
        let reader = parquet::file::reader::SerializedFileReader::new(bytes::Bytes::from(bytes.clone())).unwrap();
        assert_eq!(geometry_columns(parquet::file::reader::FileReader::metadata(&reader)).names, ["geometry", "centroid"]);
        let open = |layer: Option<&str>| {
            super::super::open_any_shared(crate::source::Shared(Arc::new(bytes.clone())), "t", layer.map(Layer::Listed), None)
        };
        let said = |s: &dyn FeatureSource| s.info().notes.iter().map(|n| n.text.clone()).collect::<Vec<_>>();
        let s = open(None).unwrap();
        assert_eq!((s.info().name.as_str(), s.coord_crs(), s.geometry_column()), ("t", Crs::from_epsg(26916).unwrap(), None));
        assert!(
            said(s.as_ref()).iter().any(|t| t.contains("2 geometry columns") && t.contains("'geometry' is read")),
            "{:?}",
            said(s.as_ref())
        );
        assert!(said(s.as_ref()).iter().any(|t| t.contains("centroid (geometry)")), "{:?}", said(s.as_ref()));
        // On a multi-column file, the file stem is not accepted as an alias for the main column.
        let e = open(Some("t")).err().unwrap().to_string();
        assert!(e.contains("no geometry column 't': its geometry columns are 'geometry', 'centroid'"), "{e}");
        let s = open(Some("centroid")).unwrap();
        assert_eq!((s.info().name.as_str(), s.coord_crs(), s.geometry_column()), ("t (centroid)", Crs::LonLat, Some("centroid")));
        let batch = s.read(&Request { extent: None, limit: 10, own: None }).unwrap();
        assert_eq!(batch.features[0].geometry, Some(Geometry::Point(DEGREES)));
        assert!(!said(s.as_ref()).iter().any(|t| t.contains("geometry columns")), "{:?}", said(s.as_ref()));
        assert!(said(s.as_ref()).iter().any(|t| t.contains("geometry (geometry)")), "{:?}", said(s.as_ref()));
        // Given a system, when it is opened or after, it is read in it at the same column.
        let web = Crs::from_epsg(3857).unwrap();
        let mut late = open(Some("centroid")).unwrap();
        assert!(late.assign_crs(web).unwrap());
        let given =
            super::super::open_any_shared(crate::source::Shared(Arc::new(bytes.clone())), "t", Some(Layer::Listed("centroid")), Some(web));
        for s in [late, given.unwrap()] {
            assert_eq!((s.info().name.as_str(), s.coord_crs(), s.geometry_column()), ("t (centroid)", web, Some("centroid")));
        }
        // The main column picked by name stays picked: nothing is said of which column is read.
        let mut late = open(Some("geometry")).unwrap();
        assert!(late.assign_crs(web).unwrap());
        assert_eq!((late.info().name.as_str(), late.geometry_column()), ("t (geometry)", None));
        assert!(!said(late.as_ref()).iter().any(|t| t.contains("geometry columns")), "{:?}", said(late.as_ref()));
        let s = open(Some("geometry")).unwrap();
        assert_eq!((s.info().name.as_str(), s.geometry_column()), ("t (geometry)", None));
        let e = open(Some("nope")).err().unwrap().to_string();
        assert!(e.contains("no geometry column 'nope': its geometry columns are 'geometry', 'centroid'"), "{e}");
        // A file of one geometry column lists it alone; both its file name and its sole column
        // name read the main column without renaming or recording a secondary column.
        let one = file(&[("geometry", geometry(None))], DEGREES, &[]);
        let reader = parquet::file::reader::SerializedFileReader::new(bytes::Bytes::from(one.clone())).unwrap();
        assert_eq!(geometry_columns(parquet::file::reader::FileReader::metadata(&reader)).names, ["geometry"]);
        for (stem, picked) in [("t", Some("t")), ("t", Some("geometry")), ("geometry", Some("geometry"))] {
            let s =
                super::super::open_any_shared(crate::source::Shared(Arc::new(one.clone())), stem, picked.map(Layer::Listed), None).unwrap();
            assert_eq!((s.info().name.as_str(), s.geometry_column()), (stem, None));
            assert_eq!(said(s.as_ref()), Vec::<String>::new());
        }
        let e = super::super::open_any_shared(crate::source::Shared(Arc::new(one)), "t", Some(Layer::Listed("nope")), None)
            .err()
            .unwrap()
            .to_string();
        assert!(e.contains("no geometry column 'nope': its geometry columns are 'geometry'"), "{e}");
        // A column the file has is never taken for its name, though its encoding isn't read.
        let declared = |primary: &str, encoding: &str| {
            let point = |encoding: &str| json!({"encoding": encoding, "geometry_types": ["Point"]});
            let columns = json!({"geometry": point("WKB"), "centroid": point(encoding)});
            let geo = json!({"version": "1.1.0", "primary_column": primary, "columns": columns}).to_string();
            file(&[("geometry", None), ("centroid", None)], DEGREES, &[("geo", geo)])
        };
        let named = |bytes: Vec<u8>, layer: Option<Layer>| {
            super::super::open_any_shared(crate::source::Shared(Arc::new(bytes)), "centroid", layer, None).err().unwrap().to_string()
        };
        let e = named(declared("geometry", "WKT"), Some(Layer::Listed("centroid")));
        assert!(e.contains("WKT"), "{e}");
        // Nor is one that isn't there the end of a file that has others: they are named.
        let e = named(declared("shape", "WKB"), None);
        assert!(e.contains("'shape'") && e.contains("not by a web address): 'geometry', 'centroid'"), "{e}");
        // Saved, a name is a column alone, never the file's.
        let one = file(&[("geometry", geometry(None))], DEGREES, &[]);
        let saved = |stem: &str, layer: &str| {
            super::super::open_any_shared(crate::source::Shared(Arc::new(one.clone())), stem, Some(Layer::Saved(layer)), None)
        };
        assert_eq!(saved("t", "geometry").unwrap().info().name, "t");
        let e = saved("centroid", "centroid").err().unwrap().to_string();
        assert!(e.contains("no geometry column 'centroid': its geometry columns are 'geometry'"), "{e}");
        // A refused primary column CRS does not hide a readable secondary column.
        let mars_primary = [("geometry", geometry(Some("IAU_2015:49910"))), ("centroid", geometry(None))];
        let mars_bytes = file(&mars_primary, DEGREES, &[]);
        let reader = parquet::file::reader::SerializedFileReader::new(bytes::Bytes::from(mars_bytes.clone())).unwrap();
        assert_eq!(geometry_columns(parquet::file::reader::FileReader::metadata(&reader)).names, ["geometry", "centroid"]);
        let s =
            super::super::open_any_shared(crate::source::Shared(Arc::new(mars_bytes)), "t", Some(Layer::Listed("centroid")), None).unwrap();
        assert_eq!((s.info().name.as_str(), s.coord_crs(), s.geometry_column()), ("t (centroid)", Crs::LonLat, Some("centroid")));
    }

    #[test]
    fn the_native_type_gives_the_system_in_every_form() {
        let inline = utm16().to_string();
        let key = ("my_crs", inline.clone());
        for (crs, at, epsg) in [
            (None, DEGREES, 4326),
            (Some("OGC:CRS84"), DEGREES, 4326),
            (Some("EPSG:4326"), DEGREES, 4326),
            (Some("srid:4326"), DEGREES, 4326),
            (Some("OGC:CRS83"), DEGREES, 4269),
            (Some("ogc:crs27"), DEGREES, 4267),
            (Some(inline.as_str()), UTM, 26916),
            (Some("EPSG:26916"), UTM, 26916),
            (Some("epsg:26916"), UTM, 26916),
            (Some("srid:26916"), UTM, 26916),
            (Some("projjson:my_crs"), UTM, 26916),
            (Some("ESRI:102033"), Coord::new(0.0, 0.0), 0),
        ] {
            for name in ["geometry", "shape"] {
                let s = open(&[(name, geometry(crs))], at, std::slice::from_ref(&key));
                let expected = if epsg == 0 { crate::raster::crs::esri_crs(102033).unwrap() } else { Crs::from_epsg(epsg).unwrap() };
                assert_eq!(s.coord_crs(), expected, "{crs:?}");
                assert_eq!(s.info().coordinate_system().unwrap_or(Crs::LonLat), expected, "{crs:?}: as the layer keeps it");
                assert_eq!(notes(&s), [], "{crs:?}");
                let batch = s.read(&Request { extent: None, limit: 10, own: None }).unwrap();
                assert_eq!(batch.features[0].geometry, Some(Geometry::Point(at)));
            }
        }
    }

    #[test]
    fn an_unresolvable_native_system_is_assumed_with_a_notice() {
        let long = format!("EPSG:{}", "9".repeat(100_000));
        let deep = format!("{{\"a\":{}", "[".repeat(100_000));
        for crs in [
            "",
            "nonsense",
            "projjson:missing",
            "projjson:bad",
            "srid:x",
            "srid:-1",
            "srid:99999999999",
            "{not json",
            "EPSG:0",
            "EPSG:",
            ":1",
            "EPSG:4979999",
            "IGNF:ATI",
            "é:é",
            &long,
            &deep,
        ] {
            let s = open(&[("geometry", geometry(Some(crs)))], DEGREES, &[("bad", "[1]".into())]);
            assert_eq!(s.coord_crs(), Crs::LonLat);
            let said = notes(&s);
            assert_eq!(said.len(), 1, "{said:?}");
            assert_eq!(said[0].0, Some(LossCode::AssumedCrs), "{said:?}");
            assert!(said[0].1.len() < 400, "a file's text is clipped");
        }
    }

    #[test]
    fn another_bodys_native_system_is_refused_or_said() {
        let e = ParquetSource::open_bytes(file(&[("geometry", geometry(Some("IAU_2015:49910")))], UTM, &[]), "t").err().unwrap();
        assert!(e.to_string().contains("another body"), "{e}");
        let s = open(&[("geometry", geometry(Some("IAU_2015:49900")))], DEGREES, &[]);
        assert!(notes(&s)[0].1.contains("another body"), "{:?}", notes(&s));
    }

    #[test]
    fn an_unknown_system_is_said_and_whether_it_can_be_degrees() {
        for (columns, metadata) in [
            ([("geometry", geometry(Some("srid:0")))], vec![]),
            ([("geometry", None)], vec![geo("2.0.0", json!({"crs": null}))]),
            ([("geometry", geometry(Some("srid:0")))], vec![geo("2.0.0", json!({"crs": null}))]),
        ] {
            let degrees = notes(&open(&columns, DEGREES, &metadata));
            assert_eq!(degrees.len(), 1, "{degrees:?}");
            assert_eq!(degrees[0].0, Some(LossCode::AssumedCrs));
            assert_eq!(degrees[0].1, "the file says its coordinate system is unknown; read as longitude/latitude");
            let metres = notes(&open(&columns, UTM, &metadata));
            assert_eq!(metres.len(), 1, "{metres:?}");
            assert_eq!(metres[0].0, Some(LossCode::AssumedCrs));
            assert!(metres[0].1.contains("are not longitude/latitude") && metres[0].1.contains("Define Projection"), "{metres:?}");
        }
    }

    /// An undeclared `bbox` struct belongs to a usual column, not to another one read in its place.
    #[test]
    fn a_plain_bbox_is_only_the_columns_it_can_belong_to() {
        use parquet::file::reader::{FileReader, SerializedFileReader};
        let native = || geometry(None);
        for (columns, metadata, plain) in [
            (vec![("geometry", None)], vec![], true),
            (vec![("shape", native())], vec![], true),
            (vec![("a", native()), ("geometry", native())], vec![], true),
            (vec![("geometry", None), ("shape", native())], vec![], false),
            (vec![("a", native()), ("b", native())], vec![], false),
            (vec![("geometry", None), ("shape", native())], vec![geo("1.0.0", json!({}))], true),
        ] {
            let reader = SerializedFileReader::new(bytes::Bytes::from(file(&columns, DEGREES, &metadata))).unwrap();
            assert_eq!(Column::find(reader.metadata()).unwrap().plain_bbox, plain, "{columns:?}");
        }
    }

    /// Coordinates that can't be degrees in a file that says they are, or that says nothing.
    #[test]
    fn coordinates_beyond_degrees_are_said() {
        for (ty, metadata, loss) in [
            (None, vec![], Some(LossCode::AssumedCrs)),
            (geometry(None), vec![], None),
            (geometry(Some("OGC:CRS84")), vec![], None),
            (None, vec![geo("1.1.0", json!({}))], None),
        ] {
            let all = notes(&open(&[("geometry", ty.clone())], UTM, &metadata));
            assert!(all.len() == 1 && all[0].0 == loss && all[0].1.contains("Define Projection"), "{ty:?}: {all:?}");
            assert_eq!(notes(&open(&[("geometry", ty)], DEGREES, &metadata)), []);
        }
    }

    #[test]
    fn an_unknown_system_unchecked_says_so() {
        let note = super::unknown_note(&rustgis_geom::Extent::EMPTY);
        assert_eq!(note.loss, Some(LossCode::AssumedCrs));
        assert!(note.contains("couldn't be checked") && note.contains("Define Projection"), "{note:?}");
    }

    /// A 3D system without a code is read as longitude/latitude, so its heights aren't said to be
    /// above WGS 84's ellipsoid; nor are another body's. With its code, or `OGC:CRS84`, they are as
    /// the definition says.
    #[test]
    fn heights_of_a_system_only_assumed_arent_above_its_ellipsoid() {
        use crate::crs_block::CrsBlock;
        let system = |code: u32| -> Value {
            serde_json::from_str(&terrio_crs::SpatialRef::from_epsg(code).unwrap().to_projjson().unwrap()).unwrap()
        };
        let mut uncoded = system(4480);
        uncoded.as_object_mut().unwrap().remove("id");
        let mut crs84 = system(4979);
        crs84["id"] = json!({"authority": "OGC", "code": "CRS84"});
        // ED50's definition, by the code of Monte Mario, on the same ellipsoid.
        let mut contradicted = system(4937);
        contradicted["datum"] = system(4230)["datum"].clone();
        contradicted.as_object_mut().unwrap().remove("datum_ensemble");
        let mut by_own_code = contradicted.clone();
        contradicted["id"]["code"] = json!(4265);
        by_own_code["id"]["code"] = json!(4230);
        let mars = json!({"type": "GeographicCRS", "name": "Mars 2000", "datum": {"ellipsoid": {"semi_major_axis": 3_396_190.0}},
            "coordinate_system": system(4979)["coordinate_system"]});
        for (crs, block, dropped) in [
            (uncoded, Some(CrsBlock::unknown()), 1),
            (mars, Some(CrsBlock::unknown()), 1),
            (contradicted, Some(CrsBlock::unknown()), 1),
            (by_own_code, Some(CrsBlock::ellipsoidal()), 0),
            (system(4937), Some(CrsBlock::ellipsoidal()), 0),
            (system(4480), None, 0),
            (system(4979), Some(CrsBlock::ellipsoidal()), 0),
            (crs84, Some(CrsBlock::ellipsoidal()), 0),
        ] {
            let s = open(&[("geometry", None)], DEGREES, &[geo("2.0.0", json!({"crs": crs}))]);
            let said = notes(&s).iter().filter(|(loss, _)| *loss == Some(LossCode::DroppedVerticalCrs)).count();
            assert_eq!((&s.info().crs_block, said), (&block, dropped), "{crs}: {:?}", notes(&s));
        }
    }

    #[test]
    fn the_native_type_wins_over_the_metadata_with_a_notice() {
        let crs84 = json!({"type": "GeographicCRS", "name": "WGS 84 longitude-latitude", "id": {"authority": "OGC", "code": "CRS84"}});
        let wgs84 = json!({"type": "GeographicCRS", "name": "WGS 84", "id": {"authority": "EPSG", "code": 4326}});
        let mut no_code = utm16();
        no_code.as_object_mut().unwrap().remove("id");
        // Its name on another system: a false easting of 400 km.
        let mut moved = no_code.clone();
        let parameters = moved.pointer_mut("/conversion/parameters").and_then(Value::as_array_mut).unwrap();
        parameters.iter_mut().find(|p| p["name"] == "False easting").unwrap()["value"] = json!(400000.0);
        // The same system in another form says nothing.
        for (native, meta) in [
            (None, json!({})),
            (None, json!({"crs": crs84})),
            (Some("EPSG:4326"), json!({"crs": crs84})),
            (Some("OGC:CRS84"), json!({"crs": wgs84})),
            (Some("OGC:CRS84"), json!({})),
            (Some("EPSG:26916"), json!({"crs": utm16()})),
            (Some("EPSG:26916"), json!({"crs": no_code})),
            (Some(no_code.to_string().as_str()), json!({"crs": utm16()})),
            (Some("srid:26916"), json!({"crs": utm16()})),
            (Some(utm16().to_string().as_str()), json!({"crs": utm16()})),
        ] {
            let s = open(&[("geometry", geometry(native))], DEGREES, &[geo("2.0.0", meta.clone())]);
            assert_eq!(notes(&s), [], "{native:?} and {meta}");
            assert_eq!(s.coord_crs() == Crs::LonLat, !meta.to_string().contains("UTM"), "{native:?} and {meta}");
        }
        // Different ones: the type's, and both are named.
        for (native, meta, epsg, said) in [
            (Some("EPSG:26916"), json!({}), 26916, "EPSG:26916 and OGC:CRS84"),
            (Some("EPSG:26916"), json!({"crs": crs84}), 26916, "EPSG:26916 and OGC:CRS84"),
            (Some("EPSG:26916"), json!({"crs": null}), 26916, "EPSG:26916 and unknown"),
            (Some("EPSG:32616"), json!({"crs": utm16()}), 32616, "EPSG:32616 and EPSG:26916"),
            (Some("EPSG:26916"), json!({"crs": moved}), 26916, "EPSG:26916 and NAD83 / UTM zone 16N"),
            (None, json!({"crs": utm16()}), 4326, "OGC:CRS84, the default and EPSG:26916"),
        ] {
            let s = open(&[("geometry", geometry(native))], DEGREES, &[geo("2.0.0", meta.clone())]);
            assert_eq!(s.coord_crs(), Crs::from_epsg(epsg).unwrap());
            let all = notes(&s);
            assert!(all.len() == 1 && all[0].0.is_none() && all[0].1.contains(said) && all[0].1.contains("the type's is used"), "{all:?}");
        }
        // A type that names no system leaves it to the metadata.
        let s = open(&[("geometry", geometry(Some("projjson:missing")))], UTM, &[geo("2.0.0", json!({"crs": utm16()}))]);
        assert_eq!(s.coord_crs(), Crs::from_epsg(26916).unwrap());
        assert!(notes(&s).len() == 1 && notes(&s)[0].1.contains("the metadata's is used"), "{:?}", notes(&s));
        for empty in ["{}", "projjson:empty", r#"{"type":"Ellipsoid"}"#] {
            let metadata = [geo("2.0.0", json!({"crs": utm16()})), ("empty", "{}".to_string())];
            let s = open(&[("geometry", geometry(Some(empty)))], UTM, &metadata);
            assert_eq!(s.coord_crs(), Crs::from_epsg(26916).unwrap(), "{empty}");
            assert!(notes(&s).len() == 1 && notes(&s)[0].1.contains("the metadata's is used"), "{:?}", notes(&s));
        }
        // A projected definition's name doesn't make it longitude/latitude.
        let mut named = no_code.clone();
        named["name"] = json!("CRS84 / local grid");
        let all = notes(&open(&[("geometry", geometry(Some(&named.to_string())))], DEGREES, &[]));
        assert!(all.len() == 1 && all[0].0 == Some(LossCode::AssumedCrs), "{all:?}");
        // So does one whose definition has no code, which is then assumed.
        let s = open(&[("geometry", geometry(Some("projjson:missing")))], DEGREES, &[geo("2.0.0", json!({"crs": no_code}))]);
        let all = notes(&s);
        assert!(all.len() == 2 && all[0].1.contains("the metadata's is used") && all[1].0 == Some(LossCode::AssumedCrs), "{all:?}");
        // And the metadata's unknown.
        let s = open(&[("geometry", geometry(Some("projjson:missing")))], UTM, &[geo("2.0.0", json!({"crs": null}))]);
        let all = notes(&s);
        assert!(all.len() == 2 && all[0].1.contains("the metadata's is used") && all[1].1.contains("Define Projection"), "{all:?}");
        // Another body's system isn't taken for the Earth's by a definition that can't be compared.
        let bytes = file(&[("geometry", geometry(Some("IAU_2015:49910")))], UTM, &[geo("2.0.0", json!({"crs": no_code}))]);
        assert!(ParquetSource::open_bytes(bytes, "t").err().unwrap().to_string().contains("another body"));
        // Coordinates that can't be degrees say the way out when their system is assumed.
        for (at, said) in [(UTM, true), (DEGREES, false)] {
            let all = notes(&open(&[("geometry", geometry(Some("IGNF:ATI")))], at, &[]));
            assert!(all.len() == 1 && all[0].0 == Some(LossCode::AssumedCrs) && all[0].1.contains("Define Projection") == said, "{all:?}");
        }
        // One that names another system, though RustGIS can't use it, doesn't.
        for crs in ["IGNF:ATI", "EPSG:4979999"] {
            let s = open(&[("geometry", geometry(Some(crs)))], DEGREES, &[geo("2.0.0", json!({"crs": utm16()}))]);
            let all = notes(&s);
            assert_eq!(s.coord_crs(), Crs::LonLat);
            assert!(all.len() == 2 && all[0].1.contains("the type's is used") && all[1].0 == Some(LossCode::AssumedCrs), "{all:?}");
        }
        // A file without the type is read by its metadata, as before.
        let s = open(&[("geometry", None)], UTM, &[geo("1.1.0", json!({"crs": utm16()}))]);
        assert_eq!((s.coord_crs(), notes(&s)), (Crs::from_epsg(26916).unwrap(), vec![]));
    }

    #[test]
    fn the_geometry_column_is_the_primary_then_a_native_then_a_usual_name() {
        let utm = || geometry(Some("EPSG:26916"));
        let left = |n: &str, kind: &str| format!("1 column of a type RustGIS has no field for was left out: {n} ({kind})");
        // A native type over a usual name without one.
        let s = open(&[("geom", None), ("shape", utm())], UTM, &[]);
        assert_eq!(s.coord_crs(), Crs::from_epsg(26916).unwrap());
        assert_eq!(notes(&s), [(Some(LossCode::DroppedColumn), left("geom", "binary"))]);
        // Several: a usual name, else the first, saying which.
        for (names, read, other) in [(["a", "geom"], "geom", "a"), (["b", "a"], "b", "a")] {
            let columns = names.map(|n| (n, if n == read { utm() } else { geometry(None) }));
            let s = open(&columns, UTM, &[]);
            assert_eq!(s.coord_crs(), Crs::from_epsg(26916).unwrap(), "{names:?}");
            let which = format!("it has 2 geometry columns and nothing says which is the main one: '{read}' is read");
            assert_eq!(notes(&s), [(None, which), (Some(LossCode::DroppedColumn), left(other, "geometry"))]);
        }
        // The metadata's primary column, whatever the others are.
        let s = open(&[("a", utm()), ("geometry", None)], DEGREES, &[geo("1.0.0", json!({}))]);
        assert_eq!((s.coord_crs(), notes(&s)), (Crs::LonLat, vec![(Some(LossCode::DroppedColumn), left("a", "geometry"))]));
        // A usual name alone, and none.
        assert_eq!(notes(&open(&[("the_geom", None)], DEGREES, &[])), []);
        assert!(ParquetSource::open_bytes(file(&[("shape", None)], DEGREES, &[]), "t").is_err());
    }

    #[test]
    fn curved_edges_are_said_unless_the_layer_is_points() {
        let open = |columns: &[(&str, Option<LogicalType>)], at, metadata: &[(&str, String)]| {
            ParquetSource::open_bytes(file_of(columns, at, metadata, true), "t").unwrap()
        };
        let geography = |e| Some(LogicalType::geography(Some("OGC:CRS84".into()), e));
        for (ty, name) in [
            (geography(None), "spherical"),
            (geography(Some(Edges::SPHERICAL)), "spherical"),
            (geography(Some(Edges::VINCENTY)), "vincenty"),
            (geography(Some(Edges::THOMAS)), "thomas"),
            (geography(Some(Edges::ANDOYER)), "andoyer"),
            (geography(Some(Edges::KARNEY)), "karney"),
        ] {
            let s = open(&[("geog", ty.clone())], DEGREES, &[]);
            let said = notes(&s);
            assert_eq!(s.coord_crs(), Crs::LonLat);
            assert!(said.len() == 1 && said[0].0 == Some(LossCode::ApproximatedCurve) && said[0].1.contains(name), "{said:?}");
        }
        for edges in ["spherical", "vincenty", "thomas", "andoyer", "karney"] {
            let said = notes(&open(&[("geometry", None)], DEGREES, &[geo("2.0.0", json!({"edges": edges}))]));
            assert!(said.len() == 1 && said[0].0 == Some(LossCode::ApproximatedCurve) && said[0].1.contains(edges), "{said:?}");
            let open = super::tests::open;
            let points = json!({"edges": edges, "geometry_types": ["Point", "MultiPoint"]});
            assert_eq!(notes(&open(&[("geometry", None)], DEGREES, &[geo("2.0.0", points)])), []);
        }
        assert_eq!(notes(&open(&[("geometry", None)], DEGREES, &[geo("2.0.0", json!({"edges": "planar"}))])), []);
    }

    /// A file whose `geo` metadata says its rings wind counterclockwise (`orientation`) gives
    /// datasets whose polygons lie on the left of their rings only when the column's edges are
    /// spherical (#1354, #5443); planar or non-spherical edges never enable it.
    #[test]
    fn orientation_counterclockwise_puts_polygons_on_the_left() {
        for (more, left) in [
            (json!({"orientation": "counterclockwise", "edges": "spherical"}), true),
            (json!({"orientation": "Counterclockwise", "edges": "Spherical"}), true),
            (json!({"orientation": "clockwise", "edges": "spherical"}), false),
            (json!({"edges": "spherical"}), false),
            (json!({"orientation": "counterclockwise"}), false),
            (json!({"orientation": "counterclockwise", "edges": "planar"}), false),
            (json!({"orientation": "counterclockwise", "edges": "vincenty"}), false),
            (json!({}), false),
        ] {
            let s = open(&[("geometry", None)], DEGREES, &[geo("1.1.0", more.clone())]);
            assert_eq!(s.polygon_on_left(), left, "{more}");
            let (ds, _) = crate::source::materialize(&s).unwrap();
            assert_eq!(ds.polygon_on_left, left, "{more}");
            let edges = more.get("edges").and_then(Value::as_str);
            if edges.is_none() || edges == Some("planar") {
                assert_eq!(notes(&s), [], "{more}");
            }
        }
        // Native logical type is the source of truth for edges.
        let ccw_spherical = [geo("2.0.0", json!({"orientation": "counterclockwise", "edges": "spherical"}))];
        let ccw_only = [geo("2.0.0", json!({"orientation": "counterclockwise"}))];
        for (ty, meta, left) in [
            (LogicalType::geography(None, None), &ccw_only[..], true),
            (LogicalType::geography(None, Some(Edges::SPHERICAL)), &ccw_only[..], true),
            (LogicalType::geography(None, Some(Edges::VINCENTY)), &ccw_spherical[..], false),
            (LogicalType::geometry(None), &ccw_spherical[..], false),
        ] {
            let s = open(&[("geometry", Some(ty.clone()))], DEGREES, meta);
            assert_eq!(s.polygon_on_left(), left, "{ty:?}");
        }
    }

    /// A pole-looping ring in a planar GeoParquet declaring counterclockwise orientation is read
    /// by its smaller side, while a spherical file uses its left (southern) side (#5443).
    #[test]
    fn planar_pole_loop_uses_smaller_side_and_spherical_uses_left() {
        let ring = [(0.0, 80.0), (-120.0, 80.0), (120.0, 81.0), (0.0, 80.0)].into_iter().map(|(x, y)| Coord::new(x, y)).collect();
        let poly = Geometry::Polygon(vec![vec![ring]]);
        let schema = Arc::new(
            parquet::schema::types::Type::group_type_builder("schema")
                .with_fields(vec![Arc::new(
                    parquet::schema::types::Type::primitive_type_builder("geometry", Physical::BYTE_ARRAY)
                        .with_repetition(Repetition::REQUIRED)
                        .build()
                        .unwrap(),
                )])
                .build()
                .unwrap(),
        );
        let write = |col_meta: Value| {
            let geo_json = json!({"version": "1.1.0", "primary_column": "geometry", "columns": {"geometry": col_meta}}).to_string();
            let kv = vec![KeyValue::new("geo".to_string(), geo_json)];
            let props = Arc::new(WriterProperties::builder().set_key_value_metadata(Some(kv)).build());
            let mut writer = SerializedFileWriter::new(Vec::new(), schema.clone(), props).unwrap();
            let mut group = writer.next_row_group().unwrap();
            let mut column = group.next_column().unwrap().unwrap();
            let wkb = crate::wkb::encode(&poly);
            column.typed::<ByteArrayType>().write_batch(&[wkb.into()], None, None).unwrap();
            column.close().unwrap();
            group.close().unwrap();
            writer.into_inner().unwrap()
        };
        let half_earth_m2 = 2.55e14;
        let planar_src = ParquetSource::open_bytes(
            write(json!({"encoding": "WKB", "geometry_types": ["Polygon"], "orientation": "counterclockwise"})),
            "planar",
        )
        .unwrap();
        let (planar_ds, _) = crate::source::materialize(&planar_src).unwrap();
        assert!(!planar_ds.polygon_on_left);
        let planar_area = planar_ds.wgs84_measure(&planar_ds.features.geometry(0).unwrap(), crate::Measure::Area).unwrap().unwrap();
        assert!(planar_area < half_earth_m2, "planar pole loop area should be the smaller polar cap, got {planar_area}");

        let spherical_src = ParquetSource::open_bytes(
            write(json!({"encoding": "WKB", "geometry_types": ["Polygon"], "orientation": "counterclockwise", "edges": "spherical"})),
            "spherical",
        )
        .unwrap();
        let (spherical_ds, _) = crate::source::materialize(&spherical_src).unwrap();
        assert!(spherical_ds.polygon_on_left);
        let spherical_area =
            spherical_ds.wgs84_measure(&spherical_ds.features.geometry(0).unwrap(), crate::Measure::Area).unwrap().unwrap();
        assert!(spherical_area > half_earth_m2, "spherical pole loop area should be its left/southern side, got {spherical_area}");
    }

    /// The statistics of every row group say that a geography holds points alone.
    #[test]
    fn a_geography_of_points_by_its_statistics_has_no_edges() {
        use parquet::file::reader::{FileReader, SerializedFileReader};
        let ty = Some(LogicalType::geography(None, None));
        let bytes = bytes::Bytes::from(file(&[("geog", ty)], DEGREES, &[]));
        let md = SerializedFileReader::new(bytes).unwrap().metadata().clone();
        for (types, said) in [(None, 1), (Some(vec![]), 1), (Some(vec![1, 3004]), 0), (Some(vec![1001]), 0), (Some(vec![1, 2]), 1)] {
            let group = md.row_group(0).clone();
            let stats = parquet::geospatial::statistics::GeospatialStatistics::new(None, types.clone());
            let chunk = group.column(0).clone().into_builder().set_geo_statistics(Box::new(stats)).build().unwrap();
            let group = group.into_builder().set_column_metadata(vec![chunk]).build().unwrap();
            let md = ParquetMetaData::new(md.file_metadata().clone(), vec![group]);
            let column = Column::find(&md).unwrap();
            assert_eq!(column.notes.iter().count(), said, "{types:?}");
        }
    }

    #[test]
    fn an_epoch_is_said() {
        let said = notes(&open(&[("geometry", None)], DEGREES, &[geo("2.0.0", json!({"epoch": 2021.5}))]));
        assert!(said.len() == 1 && said[0].0 == Some(LossCode::DroppedEpoch) && said[0].1.contains("2021.5"), "{said:?}");
        assert_eq!(notes(&open(&[("geometry", None)], DEGREES, &[geo("2.0.0", json!({"epoch": null}))])), []);
    }

    #[test]
    fn unknown_major_versions_are_refused() {
        for version in ["0.1.0", "0.4.0", "1.0.0-beta.1", "1.0.0", "1.1.0", "1.9.0", "2.0.0", "2.3.1", "2.0.0-dev"] {
            assert_eq!(notes(&open(&[("geometry", None)], DEGREES, &[geo(version, json!({}))])), [], "{version}");
        }
        let number = ("geo", r#"{"version":2.5,"primary_column":"geometry","columns":{"geometry":{"encoding":"WKB"}}}"#.to_string());
        assert!(ParquetSource::open_bytes(file(&[("geometry", None)], DEGREES, &[number]), "t").is_err());
        for version in ["3.0.0", "10.0.0", "", "two", "-1.0"] {
            let e = ParquetSource::open_bytes(file(&[("geometry", geometry(None))], DEGREES, &[geo(version, json!({}))]), "t").err();
            assert!(e.is_some_and(|e| e.to_string().contains("GeoParquet version")), "{version}");
        }
    }

    /// A GeoParquet 1.1 file whose geometry uses a GeoArrow encoding (a struct of coordinates, or
    /// lists of them) is refused by its encoding, with the way out, not as a missing column.
    #[test]
    fn a_geoarrow_encoding_is_refused_by_name() {
        for (encoding, column) in [
            ("point", "REQUIRED GROUP geometry { REQUIRED DOUBLE x; REQUIRED DOUBLE y; }"),
            (
                "linestring",
                "REQUIRED GROUP geometry (LIST) { REPEATED GROUP list { REQUIRED GROUP element { REQUIRED DOUBLE x; REQUIRED DOUBLE y; } } }",
            ),
            ("WKT", "REQUIRED BINARY geometry (STRING);"),
        ] {
            let schema = parquet::schema::parser::parse_message_type(&format!("message m {{ {column} }}")).unwrap();
            let (key, value) = geo("1.1.0", json!({"encoding": encoding}));
            let props = WriterProperties::builder().set_key_value_metadata(Some(vec![KeyValue::new(key.into(), value)])).build();
            let writer = SerializedFileWriter::new(Vec::new(), Arc::new(schema), Arc::new(props)).unwrap();
            let e = ParquetSource::open_bytes(writer.into_inner().unwrap(), "t").err().unwrap().to_string();
            let geoarrow = if encoding == "WKT" { "" } else { "GeoArrow " };
            assert_eq!(
                e,
                format!(
                    "unsupported file type: GeoParquet geometry stored in the {geoarrow}encoding '{encoding}'; RustGIS reads WKB-encoded geometry: open a WKB-encoded copy of the file"
                )
            );
        }
    }

    /// The vertical part of a compound system the metadata declares is recorded (#726), one that
    /// can't be read is said, and a system without one gives none.
    #[test]
    fn a_compound_system_gives_its_vertical_part() {
        use crate::crs_block::CrsBlock;
        let projjson = |code| -> Value {
            serde_json::from_str(&terrio_crs::SpatialRef::from_epsg(code).and_then(|s| s.to_projjson()).unwrap()).unwrap()
        };
        let compound = projjson(7415);
        let mut unreadable = compound.clone();
        unreadable["components"][1] = json!({"type": "VerticalCRS", "name": "x"});
        let nap = CrsBlock::of_epsg(5709);
        assert!(nap.is_some());
        // Without a code of its own, it is placed by its horizontal part's.
        let mut uncoded = compound.clone();
        uncoded.as_object_mut().unwrap().remove("id");
        uncoded["components"][0] = projjson(28992);
        let given = [(compound, nap.clone(), 0), (uncoded, nap, 0), (unreadable, Some(CrsBlock::unknown()), 1), (projjson(28992), None, 0)];
        for (crs, block, lost) in given {
            let bytes = file(&[("geometry", None)], Coord::new(155_000.0, 463_000.0), &[geo("1.1.0", json!({"crs": crs}))]);
            let s = ParquetSource::open_bytes(bytes, "t").unwrap();
            assert_eq!(s.info().crs_block, block, "{crs}");
            assert!(matches!(s.coord_crs().epsg(), 7415 | 28992), "{crs}");
            assert_eq!(notes(&s).iter().filter(|(code, _)| *code == Some(LossCode::DroppedVerticalCrs)).count(), lost, "{crs}");
        }
    }

    /// An uncoded compound CRS in `geo` metadata is not treated as equal to a horizontal-only
    /// native type or one with another vertical system, and deeply nested components do not recurse.
    #[test]
    fn uncoded_compound_preserves_native_discrepancy_and_bounds_nesting() {
        use crate::crs_block::CrsBlock;
        let projjson = |code| -> Value {
            serde_json::from_str(&terrio_crs::SpatialRef::from_epsg(code).and_then(|s| s.to_projjson()).unwrap()).unwrap()
        };
        let mut uncoded = projjson(7415);
        uncoded.as_object_mut().unwrap().remove("id");
        uncoded["components"][0] = projjson(28992);
        let nap = CrsBlock::of_epsg(5709);

        // Native horizontal EPSG:28992 vs geo metadata uncoded compound (28992 + 5709): disagreement
        // must still be reported rather than collapsing to equal and silently dropping the vertical part.
        let native_horiz = LogicalType::geometry(Some("EPSG:28992".into()));
        let bytes = file(&[("geometry", Some(native_horiz))], Coord::new(155_000.0, 463_000.0), &[geo("2.0.0", json!({"crs": uncoded}))]);
        let s = ParquetSource::open_bytes(bytes, "t").unwrap();
        assert!(notes(&s).iter().any(|(_, text)| text.contains("give coordinate systems")), "{:?}", notes(&s));
        assert_eq!(s.info().crs_block, None);

        // Matching uncoded compound in both native type and geo metadata agrees with no notice.
        let native_compound = LogicalType::geometry(Some(uncoded.to_string()));
        let bytes = file(
            &[("geometry", Some(native_compound.clone()))],
            Coord::new(155_000.0, 463_000.0),
            &[geo("2.0.0", json!({"crs": uncoded}))],
        );
        let s = ParquetSource::open_bytes(bytes, "t").unwrap();
        assert!(notes(&s).is_empty(), "{:?}", notes(&s));
        assert_eq!(s.info().crs_block, nap);

        // Same horizontal part but different vertical system in geo metadata must report disagreement.
        let mut other_vertical = uncoded.clone();
        other_vertical["name"] = json!("Amersfoort / RD New + NAVD88 height");
        other_vertical["components"][1] = projjson(5703);
        let bytes =
            file(&[("geometry", Some(native_compound))], Coord::new(155_000.0, 463_000.0), &[geo("2.0.0", json!({"crs": other_vertical}))]);
        let s = ParquetSource::open_bytes(bytes, "t").unwrap();
        assert!(notes(&s).iter().any(|(_, text)| text.contains("give coordinate systems")), "{:?}", notes(&s));
        assert_eq!(s.info().crs_block, nap);

        // Nested components without a top-level id do not recurse beyond one level.
        let nested = json!({"type": "CompoundCRS", "components": [{"type": "ProjectedCRS", "components": [projjson(28992)]}]});
        assert_eq!(crs_code(Some(&nested)), None);
    }

    /// A system given when the file is opened (`crs` of Add Data) is used whatever the file
    /// declares: one it declares that differs is said set aside, plainly, with its epoch; one it
    /// declares unknown, can't read, or doesn't declare at all says nothing, nor does which of two
    /// declarations would be read. The epoch of a declared system that is the one given is said.
    #[test]
    fn a_given_system_is_used_and_a_different_declared_one_said() {
        let given = |columns: &[(&str, Option<LogicalType>)], at: Coord, metadata: &[(&str, String)], crs: Crs| {
            let bytes = file(columns, at, metadata);
            let s = ParquetSource::open_shared_in(crate::source::Shared(Arc::new(bytes.clone())), "t", Some(crs)).unwrap();
            // Opened first in what it declares, then given the system: the same.
            let mut late = ParquetSource::open_bytes(bytes, "t").unwrap();
            assert!(late.assign_crs(crs).unwrap());
            assert_eq!(notes(&late), notes(&s));
            assert!(!late.assign_crs(crs).unwrap(), "given the system it reads in, it is as it was");
            assert_eq!(s.coord_crs(), crs);
            assert_eq!(s.info().coordinate_system().unwrap_or(Crs::LonLat), crs, "as the layer keeps it");
            let batch = s.read(&Request { extent: None, limit: 10, own: None }).unwrap();
            assert_eq!(batch.features[0].geometry, Some(Geometry::Point(at)));
            notes(&s)
        };
        let (zone16, zone17) = (Crs::from_epsg(26916).unwrap(), Crs::from_epsg(26917).unwrap());
        assert_eq!(given(&[("geometry", geometry(Some("EPSG:26916")))], UTM, &[], zone16), []);
        let set_aside = "the file declares the coordinate system EPSG:26916; EPSG:26917, given when it was added, is used instead";
        assert_eq!(given(&[("geometry", geometry(Some("EPSG:26916")))], UTM, &[], zone17), [(None, set_aside.to_string())]);
        let metadata = [geo("1.1.0", json!({"crs": utm16()}))];
        assert_eq!(given(&[("geometry", None)], UTM, &metadata, zone17), [(None, set_aside.to_string())]);
        // Declared longitude/latitude (no `crs` in the metadata), set aside for a projected system.
        let said = given(&[("geometry", None)], UTM, &[geo("1.1.0", json!({}))], zone16);
        assert_eq!(
            said,
            [(None, "the file declares the coordinate system EPSG:4326; EPSG:26916, given when it was added, is used instead".into())]
        );
        for (columns, metadata) in [
            (vec![("geometry", geometry(Some("srid:0")))], vec![]),
            (vec![("geometry", None)], vec![geo("2.0.0", json!({"crs": null}))]),
            // An epoch of a system declared unknown means nothing once one is given.
            (vec![("geometry", None)], vec![geo("2.0.0", json!({"crs": null, "epoch": 2021.5}))]),
            (vec![("geometry", geometry(Some("nonsense")))], vec![]),
            (vec![("geometry", None)], vec![]),
            (vec![("geometry", None)], vec![("geo", "{".to_string())]),
            // Which of two declarations would be read isn't said: the given system is read.
            (vec![("geometry", geometry(Some("nonsense")))], vec![geo("2.0.0", json!({"crs": null}))]),
            (vec![("geometry", geometry(Some("EPSG:26916")))], vec![geo("2.0.0", json!({"crs": null}))]),
            (vec![("geometry", geometry(Some("EPSG:26916")))], vec![("geo", "{".to_string())]),
        ] {
            assert_eq!(given(&columns, UTM, &metadata, zone16), [], "{metadata:?}");
        }
        // The epoch of the system declared, which is the one given, isn't kept: said.
        let dated = [geo("2.0.0", json!({"crs": utm16(), "epoch": 2021.5}))];
        let said = given(&[("geometry", None)], UTM, &dated, zone16);
        assert!(said.len() == 1 && said[0].0 == Some(LossCode::DroppedEpoch), "{said:?}");
        // Set aside for another, the system goes with its epoch: only that is said.
        assert_eq!(given(&[("geometry", None)], UTM, &dated, zone17), [(None, set_aside.to_string())]);
        // A system RustGIS refuses to read doesn't stop the file opening in one given.
        // An ESRI code is named by it, and the same one given is no other.
        let esri = [("geometry", geometry(Some("ESRI:102033")))];
        let origin = Coord::new(0.0, 0.0);
        let said = given(&esri, origin, &[], zone16);
        let aside = "the file declares the coordinate system ESRI:102033; EPSG:26916, given when it was added, is used instead";
        assert_eq!(said, [(None, aside.to_string())]);
        assert_eq!(given(&esri, origin, &[], crate::raster::crs::esri_crs(102033).unwrap()), []);
        // (Opened first in what it declares, it is refused: no later system to compare.)
        let refused = file(&[("geometry", geometry(Some("IAU_2015:49910")))], UTM, &[]);
        assert!(ParquetSource::open_bytes(refused.clone(), "t").is_err());
        let s = ParquetSource::open_shared_in(crate::source::Shared(Arc::new(refused)), "t", Some(zone16)).unwrap();
        let said = "the file declares IAU_2015:49910, which can't be used; EPSG:26916 given when it was added is used instead";
        assert_eq!((s.coord_crs(), notes(&s)), (zone16, vec![(None, said.to_string())]));
        // Declared unknown, given longitude/latitude: as asked for, nothing is assumed.
        assert_eq!(given(&[("geometry", None)], DEGREES, &[geo("2.0.0", json!({"crs": null}))], Crs::LonLat), []);
        // Longitude/latitude given for coordinates that can't be: said plainly, as asked for.
        let said = given(&[("geometry", None)], UTM, &[], Crs::LonLat);
        assert!(said.len() == 1 && said[0].0.is_none() && said[0].1.contains("are not longitude/latitude"), "{said:?}");
        // A system is named by its code, or by its definition when it has none to read back.
        assert_eq!(named(zone16), "EPSG:26916");
        let custom = Crs::parse("+proj=tmerc +lat_0=0 +lon_0=-84 +k=0.9996 +x_0=500001 +y_0=0 +ellps=GRS80 +units=m").unwrap();
        assert!(named(custom).starts_with("+proj=tmerc +lat_0=0 +lon_0=-84"), "{}", named(custom));
    }

    #[test]
    fn a_custom_wkt_titled_as_an_esri_code_does_not_match_esri() {
        let open_given = |columns: &[(&str, Option<LogicalType>)], at: Coord, metadata: &[(&str, String)], crs: Crs| {
            let bytes = file(columns, at, metadata);
            let s = ParquetSource::open_shared_in(crate::source::Shared(Arc::new(bytes.clone())), "t", Some(crs)).unwrap();
            let mut late = ParquetSource::open_bytes(bytes, "t").unwrap();
            assert!(late.assign_crs(crs).unwrap());
            assert_eq!(notes(&late), notes(&s));
            assert_eq!(s.coord_crs(), crs);
            notes(&s)
        };
        let real_esri = crate::raster::crs::esri_crs(102033).unwrap();
        let fake_esri = Crs::parse(
            r#"PROJCS["ESRI:102033",GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["Degree",0.017453292519943295]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",-84],PARAMETER["scale_factor",0.9996],PARAMETER["false_easting",500001],PARAMETER["false_northing",0],UNIT["Meter",1]]"#,
        )
        .unwrap();
        assert_eq!(fake_esri.label(), "ESRI:102033");
        assert_ne!(fake_esri, real_esri);

        let origin = Coord::new(0.0, 0.0);
        let expected_aside =
            format!("the file declares the coordinate system ESRI:102033; {}, given when it was added, is used instead", named(fake_esri));
        // Native ESRI:102033 set aside for a custom WKT merely titled "ESRI:102033".
        let said = open_given(&[("geometry", geometry(Some("ESRI:102033")))], origin, &[], fake_esri);
        assert_eq!(said, [(None, expected_aside.clone())]);

        // Metadata ESRI:102033 with an epoch: set aside for the fake WKT (no DroppedEpoch), kept
        // for the real ESRI:102033 (no set-aside, DroppedEpoch reported).
        let dated = [geo("2.0.0", json!({"crs": {"id": {"authority": "ESRI", "code": 102033}}, "epoch": 2021.5}))];
        let said = open_given(&[("geometry", None)], origin, &dated, fake_esri);
        assert_eq!(said, [(None, expected_aside)]);
        assert!(!said.iter().any(|(loss, _)| *loss == Some(LossCode::DroppedEpoch)), "{said:?}");

        let said = open_given(&[("geometry", None)], origin, &dated, real_esri);
        assert!(said.len() == 1 && said[0].0 == Some(LossCode::DroppedEpoch) && said[0].1.contains("2021.5"), "{said:?}");
    }

    #[test]
    fn a_planetary_fallback_does_not_match_given_wgs84() {
        let open_given = |columns: &[(&str, Option<LogicalType>)], at: Coord, metadata: &[(&str, String)], crs: Crs| {
            let bytes = file(columns, at, metadata);
            let s = ParquetSource::open_shared_in(crate::source::Shared(Arc::new(bytes.clone())), "t", Some(crs)).unwrap();
            let mut late = ParquetSource::open_bytes(bytes, "t").unwrap();
            assert!(late.assign_crs(crs).unwrap());
            assert_eq!(notes(&late), notes(&s));
            assert_eq!(s.coord_crs(), crs);
            notes(&s)
        };
        let mars_dated = [geo("2.0.0", json!({"crs": {"id": {"authority": "IAU_2015", "code": 49900}}, "epoch": 2021.5}))];
        let said = open_given(&[("geometry", None)], DEGREES, &mars_dated, Crs::LonLat);
        assert_eq!(
            said,
            [(None, "the file declares the coordinate system IAU_2015:49900; EPSG:4326, given when it was added, is used instead".into())]
        );
        // Set aside for another Earth system too: named as the planetary declaration, not EPSG:4326.
        let zone16 = Crs::from_epsg(26916).unwrap();
        let said = open_given(&[("geometry", geometry(Some("IAU_2015:49900")))], DEGREES, &[], zone16);
        assert_eq!(
            said,
            [(None, "the file declares the coordinate system IAU_2015:49900; EPSG:26916, given when it was added, is used instead".into())]
        );
        // An ellipsoid-only planetary geographic CRS also does not match given EPSG:4326.
        let mars_ellipsoid = [geo(
            "2.0.0",
            json!({
                "crs": {
                    "type": "GeographicCRS",
                    "name": "Mars 2000",
                    "datum": {"ellipsoid": {"semi_major_axis": 3_396_190.0}}
                },
                "epoch": 2021.5
            }),
        )];
        let said = open_given(&[("geometry", None)], DEGREES, &mars_ellipsoid, Crs::LonLat);
        assert_eq!(
            said,
            [(None, "the file declares the coordinate system Mars 2000; EPSG:4326, given when it was added, is used instead".into())]
        );
        // A genuine EPSG:4326 declaration with an epoch still reports DroppedEpoch when EPSG:4326 is given.
        let wgs84_dated = [geo(
            "2.0.0",
            json!({"crs": {"type": "GeographicCRS", "name": "WGS 84", "id": {"authority": "EPSG", "code": 4326}}, "epoch": 2021.5}),
        )];
        let said = open_given(&[("geometry", None)], DEGREES, &wgs84_dated, Crs::LonLat);
        assert!(said.len() == 1 && said[0].0 == Some(LossCode::DroppedEpoch) && said[0].1.contains("2021.5"), "{said:?}");
    }

    #[test]
    fn an_epoch_follows_the_metadata_crs_not_the_native_type() {
        let open_given = |columns: &[(&str, Option<LogicalType>)], at: Coord, metadata: &[(&str, String)], crs: Crs| {
            let bytes = file(columns, at, metadata);
            let s = ParquetSource::open_shared_in(crate::source::Shared(Arc::new(bytes.clone())), "t", Some(crs)).unwrap();
            let mut late = ParquetSource::open_bytes(bytes, "t").unwrap();
            assert!(late.assign_crs(crs).unwrap());
            assert_eq!(notes(&late), notes(&s));
            assert_eq!(s.coord_crs(), crs);
            notes(&s)
        };
        let (zone16, zone17) = (Crs::from_epsg(26916).unwrap(), Crs::from_epsg(26917).unwrap());
        let utm17 = projjson(zone17).unwrap();
        let meta_17 = [geo("2.0.0", json!({"crs": utm17, "epoch": 2021.5}))];
        // Native type is zone 16, metadata is zone 17 with epoch.
        // Given matches only the native type: no set-aside and no epoch note.
        assert_eq!(open_given(&[("geometry", geometry(Some("EPSG:26916")))], UTM, &meta_17, zone16), []);
        // Given matches only the metadata: native type is said set aside and the metadata's epoch is reported.
        let said = open_given(&[("geometry", geometry(Some("EPSG:26916")))], UTM, &meta_17, zone17);
        assert_eq!(said.len(), 2, "{said:?}");
        assert_eq!(
            said[0],
            (None, "the file declares the coordinate system EPSG:26916; EPSG:26917, given when it was added, is used instead".into())
        );
        assert_eq!(said[1].0, Some(LossCode::DroppedEpoch), "{said:?}");
        assert!(said[1].1.contains("2021.5"), "{said:?}");
        // Native type is zone 16, metadata declares unknown CRS with an epoch: given zone 16 gets no epoch note.
        let meta_null = [geo("2.0.0", json!({"crs": null, "epoch": 2021.5}))];
        assert_eq!(open_given(&[("geometry", geometry(Some("EPSG:26916")))], UTM, &meta_null, zone16), []);
        // Native type is zone 16, metadata omits `crs` (defaults to OGC:CRS84) with an epoch: given WGS 84 gets both.
        let meta_default = [geo("2.0.0", json!({"epoch": 2021.5}))];
        let said = open_given(&[("geometry", geometry(Some("EPSG:26916")))], DEGREES, &meta_default, Crs::LonLat);
        assert_eq!(said.len(), 2, "{said:?}");
        assert_eq!(
            said[0],
            (None, "the file declares the coordinate system EPSG:26916; EPSG:4326, given when it was added, is used instead".into())
        );
        assert_eq!(said[1].0, Some(LossCode::DroppedEpoch), "{said:?}");
    }

    #[test]
    fn metadata_that_cant_be_read_is_said() {
        for bad in ["{", "[1]", "null"] {
            let said = notes(&open(&[("geometry", None)], DEGREES, &[("geo", bad.into())]));
            assert!(said.len() == 1 && said[0].0 == Some(LossCode::AssumedCrs), "{said:?}");
            let s = open(&[("geometry", geometry(Some("EPSG:26916")))], UTM, &[("geo", bad.into())]);
            assert_eq!(s.coord_crs(), Crs::from_epsg(26916).unwrap());
            assert!(notes(&s).len() == 1 && notes(&s)[0].0.is_none(), "{:?}", notes(&s));
        }
    }
}
