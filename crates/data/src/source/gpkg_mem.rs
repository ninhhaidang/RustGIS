//! GeoPackage held in memory, read with the pure-Rust SQLite reader (`crate::sqlite`): how the
//! browser opens GeoPackages, where SQLite (C) isn't available. The desktop opens files with
//! SQLite (`gpkg`), which uses the R-tree index; here a read scans the table, testing the envelope
//! in each geometry's header before decoding it.

use super::{Batch, FeatureSource, GeometryLost, Lost, Reproject, Request, Sampler, Shared, SourceInfo, clamp_limit};
use crate::sqlite::{Db, Table, Val};
use crate::{DataError, Feature, Field, FieldType, GeometryType, Result, Value, wkb};
use rustgis_geom::Extent;
use std::ops::ControlFlow;

/// A feature table of a GeoPackage held in memory, or an attribute table.
pub struct GpkgMemSource {
    info: SourceInfo,
    db: Db<Shared>,
    table: Table,
    /// `None` for an attribute table.
    geom_col: Option<usize>,
    /// The single integer primary key, whose value is each row's id as on the desktop, whether it is
    /// the rowid (`INTEGER PRIMARY KEY`) or apart from it (`INT PRIMARY KEY`).
    id_col: Option<usize>,
    /// True when a rowid table has no integer key and columns take all three rowid aliases
    /// (`rowid`, `_rowid_`, `oid`), so rows are numbered 1..=n in table order to match desktop.
    number_rows: bool,
    /// Column index of each field, in `info.fields` order.
    field_cols: Vec<usize>,
    reproject: Reproject,
}

fn err(e: String) -> DataError {
    DataError::Format(format!("GeoPackage: {e}"))
}

/// The rows of a small metadata table, as (column name → value) lookups.
fn meta_rows(db: &Db<Shared>, tables: &[Table], name: &str) -> Result<Vec<Vec<(String, Val)>>> {
    let Some(t) = tables.iter().find(|t| t.name.eq_ignore_ascii_case(name)) else {
        // Attribute-only and tile-only packages can omit the geometry registration table.
        if name.eq_ignore_ascii_case("gpkg_geometry_columns") {
            if !tables.iter().any(|table| table.name.eq_ignore_ascii_case("gpkg_contents")) {
                return Err(DataError::Format("not a GeoPackage: no gpkg_contents table".into()));
            }
            return Ok(Vec::new());
        }
        return Err(DataError::Format(format!("not a GeoPackage: no {name} table")));
    };
    let mut out = Vec::new();
    let mut too_many = false;
    db.rows(t, |_, r| {
        out.push(t.columns.iter().map(|c| c.name.to_ascii_lowercase()).zip(r.iter().cloned()).collect());
        // Metadata tables are small; a huge one is not a GeoPackage's.
        too_many = out.len() > 100_000;
        if too_many { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
    })
    .map_err(err)?;
    if too_many {
        return Err(DataError::Format(format!("GeoPackage: the {name} table has more than 100,000 rows")));
    }
    Ok(out)
}

fn get<'a>(row: &'a [(String, Val)], col: &str) -> Option<&'a Val> {
    row.iter().find(|(c, _)| c == col).map(|(_, v)| v)
}

fn text(v: Option<&Val>) -> Option<String> {
    v?.text().map(std::borrow::Cow::into_owned)
}

/// An integer value, exactly (an id, a code).
fn int(v: Option<&Val>) -> Option<i64> {
    match v? {
        Val::Int(i) => Some(*i),
        Val::Real(x) if x.fract() == 0.0 && x.abs() < 9e15 => Some(*x as i64),
        _ => None,
    }
}

fn real(v: Option<&Val>) -> Option<f64> {
    match v? {
        Val::Real(x) => Some(*x),
        Val::Int(i) => Some(*i as f64),
        _ => None,
    }
}

/// A coordinate epoch cell as it is written: a number, or text that may not be one; `None` for null.
/// As the desktop reader reads it.
fn epoch(v: Option<&Val>) -> Option<String> {
    match v? {
        Val::Real(x) => Some(x.to_string()),
        Val::Int(i) => Some(i.to_string()),
        Val::Text(t) => Some(t.clone()),
        Val::BadText(b) | Val::Blob(b) => Some(String::from_utf8_lossy(b).into_owned()),
        Val::Null => None,
    }
}

/// The feature tables of a GeoPackage held in memory (sorted, as the desktop lists them).
pub fn layers(bytes: Shared) -> Result<Vec<String>> {
    let db = Db::open(bytes).map_err(err)?;
    let tables = db.tables().map_err(err)?;
    let mut names: Vec<String> =
        meta_rows(&db, &tables, "gpkg_geometry_columns")?.iter().filter_map(|r| text(get(r, "table_name"))).collect();
    names.sort();
    Ok(names)
}

/// The attribute tables of a GeoPackage held in memory (sorted, as the desktop lists them), then
/// the entries that aren't tables of the file. Those, views among them, can't be read here: last,
/// they take no table's room when a file holds more than are added at once, and are still said.
pub fn attribute_tables(bytes: Shared) -> Result<Vec<String>> {
    let db = Db::open(bytes).map_err(err)?;
    let schema = db.tables().map_err(err)?;
    attribute_table_names(&db, &schema)
}

fn attribute_table_names(db: &Db<Shared>, schema: &[Table]) -> Result<Vec<String>> {
    // One registered with a geometry column is a feature table, whatever its type says.
    let registered: std::collections::HashSet<String> = meta_rows(db, schema, "gpkg_geometry_columns")?
        .iter()
        .filter_map(|row| text(get(row, "table_name")))
        .map(|name| name.to_ascii_lowercase())
        .collect();
    let table = schema
        .iter()
        .find(|t| t.name.eq_ignore_ascii_case("gpkg_contents"))
        .ok_or_else(|| DataError::Format("not a GeoPackage: no gpkg_contents table".into()))?;
    let name_col = table.columns.iter().position(|c| c.name.eq_ignore_ascii_case("table_name"));
    let kind_col = table.columns.iter().position(|c| c.name.eq_ignore_ascii_case("data_type"));
    let (Some(name_col), Some(kind_col)) = (name_col, kind_col) else {
        return Ok(Vec::new());
    };
    let mut names = Vec::new();
    // Stream in place: a large contents catalog need not be materialized to find attribute tables.
    let mut cancelled = Ok(());
    db.rows(table, |_, row| {
        cancelled = crate::progress::check();
        if cancelled.is_err() {
            return ControlFlow::Break(());
        }
        if let (Some(name), Some(kind)) = (row.get(name_col).and_then(Val::text), row.get(kind_col).and_then(Val::text))
            && kind.eq_ignore_ascii_case("attributes")
            && !registered.contains(&name.to_ascii_lowercase())
        {
            names.push(name.into_owned());
        }
        ControlFlow::Continue(())
    })
    .map_err(err)?;
    cancelled?;
    let stored: std::collections::HashSet<String> = schema.iter().map(|t| t.name.to_ascii_lowercase()).collect();
    names.sort_by_cached_key(|name| (!stored.contains(&name.to_ascii_lowercase()), name.clone()));
    Ok(names)
}

/// The raster tables (`tiles` or `2d-gridded-coverage`) of a GeoPackage held in memory, sorted.
pub fn raster_tables(bytes: Shared) -> Result<Vec<String>> {
    let db = Db::open(bytes).map_err(err)?;
    let schema = db.tables().map_err(err)?;
    let registered: std::collections::HashSet<String> = meta_rows(&db, &schema, "gpkg_geometry_columns")?
        .iter()
        .filter_map(|row| text(get(row, "table_name")))
        .map(|name| name.to_ascii_lowercase())
        .collect();
    let mut names: Vec<String> = meta_rows(&db, &schema, "gpkg_contents")?
        .iter()
        .filter_map(|row| {
            let name = text(get(row, "table_name"))?;
            let kind = text(get(row, "data_type"))?;
            if (kind.eq_ignore_ascii_case("tiles") || kind.eq_ignore_ascii_case("2d-gridded-coverage"))
                && !registered.contains(&name.to_ascii_lowercase())
            {
                Some(name)
            } else {
                None
            }
        })
        .collect();
    names.sort();
    Ok(names)
}

/// Unsupported contents omitted when an uploaded GeoPackage is added whole, by type.
pub fn unsupported_table_counts(bytes: Shared) -> Result<Vec<(String, u64)>> {
    let db = Db::open(bytes).map_err(err)?;
    let schema = db.tables().map_err(err)?;
    let registered: std::collections::HashSet<String> = meta_rows(&db, &schema, "gpkg_geometry_columns")?
        .iter()
        .filter_map(|row| text(get(row, "table_name")))
        .map(|name| name.to_ascii_lowercase())
        .collect();
    let table = schema
        .iter()
        .find(|t| t.name.eq_ignore_ascii_case("gpkg_contents"))
        .ok_or_else(|| DataError::Format("not a GeoPackage: no gpkg_contents table".into()))?;
    let kind_col = table
        .columns
        .iter()
        .position(|c| c.name.eq_ignore_ascii_case("data_type"))
        .ok_or_else(|| DataError::Format("GeoPackage: gpkg_contents has no data_type column".into()))?;
    let name_col = table
        .columns
        .iter()
        .position(|c| c.name.eq_ignore_ascii_case("table_name"))
        .ok_or_else(|| DataError::Format("GeoPackage: gpkg_contents has no table_name column".into()))?;
    if [kind_col, name_col].iter().any(|&index| table.columns.get(index).is_some_and(|column| column.generated)) {
        return Err(DataError::Format("GeoPackage: uploaded catalogs with virtual generated table_name or data_type columns are not supported; materialize these columns or select a feature table explicitly".into()));
    }
    let mut counts = std::collections::BTreeMap::<String, u64>::new();
    let mut invalid = 0u64;
    // Count in place: the contents catalog can be large without materializing its rows.
    db.rows(table, |_, row| {
        let (Some(kind), Some(name)) = (row.get(kind_col).and_then(Val::text), row.get(name_col).and_then(Val::text)) else {
            invalid = invalid.saturating_add(1);
            return ControlFlow::Continue(());
        };
        if !registered.contains(&name.to_ascii_lowercase()) && !kind.eq_ignore_ascii_case("attributes") {
            let kind =
                ["features", "tiles", "2d-gridded-coverage"].into_iter().find(|known| kind.eq_ignore_ascii_case(known)).unwrap_or("other");
            *counts.entry(kind.to_string()).or_default() += 1;
        }
        ControlFlow::Continue(())
    })
    .map_err(err)?;
    if invalid > 0 {
        return Err(DataError::Format(format!(
            "GeoPackage: {invalid} invalid gpkg_contents entry/entries: table_name and data_type must be text"
        )));
    }
    Ok(counts.into_iter().collect())
}

impl GpkgMemSource {
    /// Opens a feature table (default: the first), or the attribute table `layer` names, of the
    /// GeoPackage in `bytes`.
    pub fn open_shared(bytes: Shared, layer: Option<&str>) -> Result<Self> {
        let db = Db::open(bytes).map_err(err)?;
        // The schema, read once.
        let schema = db.tables().map_err(err)?;
        let geometry_columns = meta_rows(&db, &schema, "gpkg_geometry_columns")?;
        let mut tables: Vec<String> = geometry_columns.iter().filter_map(|r| text(get(r, "table_name"))).collect();
        tables.sort();
        let attribute = match layer {
            Some(l) if !tables.iter().any(|t| t.eq_ignore_ascii_case(l)) => {
                attribute_table_names(&db, &schema)?.into_iter().find(|t| t.eq_ignore_ascii_case(l))
            }
            _ => None,
        };
        let is_attribute = attribute.is_some();
        let table_name = match (attribute, layer) {
            (Some(table), _) => table,
            (None, Some(l)) => tables
                .iter()
                .find(|t| t.eq_ignore_ascii_case(l))
                .cloned()
                .ok_or_else(|| DataError::Format(format!("no feature table '{l}' (tables: {})", tables.join(", "))))?,
            (None, None) => tables.first().cloned().ok_or_else(|| DataError::Format("the GeoPackage has no feature tables".into()))?,
        };
        let mut notes = crate::loss::Notes::new();
        if layer.is_none() && tables.len() > 1 {
            notes.push(format!("the first of {} feature tables ({})", tables.len(), tables.join(", ")));
        }
        // The geometry column, its declared type and its coordinate system.
        let (geometry, reproject) = if is_attribute {
            (None, Reproject::from_crs(crate::raster::Crs::LonLat, &mut notes))
        } else {
            let gc = geometry_columns
                .iter()
                .find(|r| text(get(r, "table_name")).is_some_and(|t| t == table_name))
                .ok_or_else(|| DataError::Format("GeoPackage: the table's geometry column is missing".into()))?;
            let geom = text(get(gc, "column_name")).unwrap_or_default();
            let geom_type = text(get(gc, "geometry_type_name")).unwrap_or_default();
            let srs_id = int(get(gc, "srs_id")).unwrap_or(0);
            // The coordinate system, as the desktop reader decides it.
            let srs = meta_rows(&db, &schema, "gpkg_spatial_ref_sys").unwrap_or_default();
            let row = srs.iter().find(|r| int(get(r, "srs_id")) == Some(srs_id)).map(|r| super::GpkgSrs {
                organization: text(get(r, "organization")),
                code: int(get(r, "organization_coordsys_id")),
                definition: text(get(r, "definition")),
                definition_12_063: text(get(r, "definition_12_063")),
                epoch: epoch(get(r, "epoch")),
            });
            (Some((geom, geom_type)), super::gpkg_reproject(srs_id, row, &mut notes)?)
        };

        let table = schema
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(&table_name))
            .cloned()
            .ok_or_else(|| DataError::Format(format!("GeoPackage: no table '{table_name}' (views aren't read in the browser)")))?;
        let geom_col = match &geometry {
            Some((geom, _)) => Some(
                table
                    .columns
                    .iter()
                    .position(|c| c.name.eq_ignore_ascii_case(geom))
                    .ok_or_else(|| DataError::Format(format!("GeoPackage: no column '{geom}' in {table_name}")))?,
            ),
            None => None,
        };
        let id_col = table.int_pk;
        let rowid_shadowed =
            ["rowid", "_rowid_", "oid"].iter().all(|alias| table.columns.iter().any(|c| c.name.eq_ignore_ascii_case(alias)));
        let number_rows = table.int_pk.is_none() && table.stored_order.is_none() && rowid_shadowed;
        let mut fields = Vec::new();
        let mut field_cols = Vec::new();
        // The columns with no field type (BLOB), which reading leaves out.
        let mut left_out = Vec::new();
        // Nor are the values the file computes rather than stores.
        let mut generated = Vec::new();
        for (i, c) in table.columns.iter().enumerate() {
            // A feature table's key is its id, never a field. An attribute table's key, which others
            // join to, is a field.
            let id_alone = geom_col.is_some() && Some(i) == id_col;
            if Some(i) == geom_col || id_alone {
                continue;
            }
            if c.generated {
                generated.push((c.name.clone(), "generated".to_string()));
                continue;
            }
            match super::gpkg_blob::field_type(&c.decl) {
                Some(ty) => {
                    fields.push(Field::new(c.name.clone(), ty));
                    field_cols.push(i);
                }
                None => left_out.push((c.name.clone(), "binary".to_string())),
            }
        }
        let contents = meta_rows(&db, &schema, "gpkg_contents").unwrap_or_default();
        let declared = contents.iter().find(|r| text(get(r, "table_name")).is_some_and(|t| t == table_name)).and_then(|r| {
            Some(Extent::new(real(get(r, "min_x"))?, real(get(r, "min_y"))?, real(get(r, "max_x"))?, real(get(r, "max_y"))?))
        });
        let count = if table.stored_order.is_none() {
            db.count(table.root).map_err(err)?
        } else {
            // A WITHOUT ROWID table is stored as an index, which only a scan counts.
            let mut rows = 0u64;
            let mut cancelled = Ok(());
            db.rows(&table, |_, _| {
                cancelled = crate::progress::check();
                if cancelled.is_err() {
                    return ControlFlow::Break(());
                }
                rows = rows.saturating_add(1);
                ControlFlow::Continue(())
            })
            .map_err(err)?;
            cancelled?;
            rows
        };
        let geom_type = geometry.map(|(_, declared)| declared).unwrap_or_default();
        let geometry_type = match geom_type.to_ascii_uppercase().as_str() {
            "POINT" | "MULTIPOINT" => GeometryType::Point,
            "LINESTRING" | "MULTILINESTRING" | "CIRCULARSTRING" | "COMPOUNDCURVE" | "CURVE" | "MULTICURVE" => GeometryType::Polyline,
            "POLYGON" | "MULTIPOLYGON" | "CURVEPOLYGON" | "SURFACE" | "MULTISURFACE" => GeometryType::Polygon,
            _ => GeometryType::None,
        };
        let mut info = SourceInfo {
            name: table_name,
            format: if geom_col.is_some() { "GeoPackage" } else { super::GPKG_TABLE_FORMAT },
            geometry_type,
            fields,
            extent: Extent::EMPTY,
            count: Some(count),
            // A system the definition gives, by its PROJ definition, so the layer keeps it
            // (`SourceInfo::coordinate_system`), as a Shapefile's .prj does (#1476).
            crs: reproject.info_crs(),
            indexed: false,
            notes,
            zm_dropped: false,
            crs_block: reproject.vertical(),
        };
        info.note_columns(&left_out, super::NO_FIELD_FOR);
        info.note_columns(&generated, super::GENERATED_LEFT_OUT);
        let mut src = GpkgMemSource { info, db, table, geom_col, id_col, number_rows, field_cols, reproject };
        if src.geom_col.is_none() {
            return Ok(src);
        }
        // The extent the file declares, else the envelopes in the geometry headers.
        let native = match declared.filter(|e| !e.is_empty()) {
            Some(e) => e,
            None => src.envelopes()?,
        };
        src.info.extent = src.reproject.extent_to_lonlat(&native);
        if src.info.geometry_type == GeometryType::None {
            src.info.geometry_type = src.peek_kind();
            // Cancel stops the conversion of a curve, which then gives no type.
            crate::progress::check()?;
        }
        Ok(src)
    }

    /// The geometry type of a table declared as plain `GEOMETRY`, from its first few geometries
    /// (the scan stops there).
    fn peek_kind(&self) -> GeometryType {
        let mut kind = GeometryType::None;
        let mut looked = 0;
        let _ = self.db.rows(&self.table, |_, r| {
            looked += 1;
            if let Some(Val::Blob(b)) = self.geom_col.and_then(|c| r.get(c))
                && let Some((_, body)) = super::gpkg_blob::split_blob(b)
                && let Ok(Some(plain)) = wkb::straight(body)
                && let Some(g) = wkb::decode(&plain.bytes)
            {
                kind = g.kind();
                return ControlFlow::Break(());
            }
            if looked >= 16 { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
        });
        kind
    }

    /// The union of the envelopes in the geometry headers (native coordinates).
    fn envelopes(&self) -> Result<Extent> {
        let mut e = Extent::EMPTY;
        let mut cancelled = Ok(());
        self.db
            .rows(&self.table, |_, r| {
                // Cancel also stops the measuring of a curve, which then isn't in the extent.
                cancelled = crate::progress::check();
                if cancelled.is_err() {
                    return ControlFlow::Break(());
                }
                if let Some(Val::Blob(b)) = self.geom_col.and_then(|c| r.get(c))
                    && let Some((env, body)) = super::gpkg_blob::split_blob(b)
                {
                    match env {
                        Some(x) => e = e.union(&x),
                        None => {
                            if let Some(x) = wkb::stored_extent(body) {
                                e = e.union(&x);
                            }
                        }
                    }
                }
                ControlFlow::Continue(())
            })
            .map_err(err)?;
        cancelled?;
        // The last row's curve has no row after it to say so.
        crate::progress::check()?;
        Ok(e)
    }
}

/// An attribute value of a field's type, for the field `k`. One a date field can't hold is null,
/// and counted in `unread` ([`Batch::unread_dates`]): text that isn't a number in a number field,
/// a blob. A date-time with digits past the microsecond, or a whole number past 2^53 in a Double
/// field, is rounded and counted in `rounded` ([`Batch::rounded_dates`]).
fn value(v: &Val, ty: FieldType, unread: &mut Vec<usize>, rounded: &mut Vec<usize>, not_utf8: &mut Vec<usize>, k: usize) -> Value {
    match (v, ty) {
        (Val::Null, _) => Value::Null,
        (v, FieldType::Date | FieldType::DateTime) => super::gpkg_blob::temporal(v.text().as_deref(), ty, unread, Some(rounded), k),
        (Val::Int(i), FieldType::Boolean) => Value::Bool(*i != 0),
        (Val::Int(i), FieldType::Double) => super::int_as_double(*i, Some(rounded), k),
        (Val::Int(i), _) => Value::Int(*i),
        (Val::Real(f), FieldType::Integer) if f.fract() == 0.0 && f.abs() < 9e15 => Value::Int(*f as i64),
        (Val::Real(f), _) => Value::Float(*f),
        (Val::Text(t), FieldType::Text) => Value::Text(t.clone()),
        (Val::BadText(b), FieldType::Text) => super::utf8_text(b, not_utf8, k),
        // Elsewhere it reads as its text with U+FFFD, which no number, date or yes/no word holds.
        (Val::BadText(b), FieldType::Boolean) => super::yes_no_text(&String::from_utf8_lossy(b), unread, k),
        (Val::BadText(b), ty) => super::number_text(&String::from_utf8_lossy(b), ty, unread, Some(rounded), k),
        (Val::Text(t), FieldType::Boolean) => super::yes_no_text(t, unread, k),
        (Val::Text(t), ty) => super::number_text(t, ty, unread, Some(rounded), k),
        // A blob in a text column is its text, as SQLite stores text either way.
        (Val::Blob(b), FieldType::Text) => super::utf8_text(b, not_utf8, k),
        // A blob isn't a value another attribute column holds.
        (Val::Blob(_), _) => {
            super::unread_date(unread, k);
            Value::Null
        }
    }
}

impl FeatureSource for GpkgMemSource {
    /// Text that isn't valid UTF-8 is said as GeoPackage text ([`super::not_utf8_note`]).
    fn text_encoding(&self) -> &'static str {
        super::GEOPACKAGE_TEXT
    }
    fn info(&self) -> &SourceInfo {
        &self.info
    }

    /// The immutable upload's exact count shows when a window contains the whole table in order.
    fn window_row_order(&self, batch: &Batch) -> Option<super::WindowRowOrder> {
        (batch.complete && self.info.count == Some(batch.features.len() as u64)).then_some(super::WindowRowOrder::WholeLayer)
    }

    fn reads_own_box(&self) -> bool {
        true
    }

    /// Its own system, in which it gives its features as the file holds them.
    fn coord_crs(&self) -> crate::raster::Crs {
        self.reproject.crs()
    }

    fn read(&self, req: &Request) -> Result<Batch> {
        self.read_to_fit(req, usize::MAX)
    }

    /// Keeps rows without geometry in whole reads; they have no location to match an extent.
    /// Counts scanned records and checks Cancel between them.
    fn read_to_fit(&self, req: &Request, bytes: usize) -> Result<Batch> {
        let limit = clamp_limit(req.limit);
        let native = self.reproject.request_box(req);
        // Preserve ordinary candidate counts; a refused view needs a geometry scan to count.
        if limit == 0 && req.extent.is_some() && native.is_none() {
            return Err(super::unbounded_count());
        }
        // A whole read knows its count; an extent, bounded natively or not, is matched as it goes.
        let mut sample =
            if req.extent.is_none() { Sampler::with_total(limit, self.info.count.unwrap_or(0)) } else { Sampler::new(limit) }.within(bytes);
        let mut skipped = 0;
        let mut failed = None;
        let mut seq = 0i64;
        crate::progress::begin(self.info.count.and_then(|n| usize::try_from(n).ok()).unwrap_or(0));
        self.db
            .rows(&self.table, |rowid, r| {
                seq = seq.saturating_add(1);
                let row_key = if self.number_rows { seq } else { rowid };
                if let Err(e) = crate::progress::step(1) {
                    failed = Some(e);
                    return ControlFlow::Break(());
                }
                let blob = match self.geom_col.and_then(|c| r.get(c)) {
                    Some(Val::Blob(b)) if !super::gpkg_blob::is_whole_empty_blob(b) => b,
                    // A row without geometry (NULL, or an empty one) is kept in a whole read; it
                    // has no place to match an extent.
                    Some(Val::Null | Val::Blob(_)) | None => {
                        if req.extent.is_none() && sample.wants() {
                            match self.row_id(row_key, r) {
                                Ok(Some(id)) => {
                                    let mut lost = Lost::default();
                                    let attrs = self.attrs(r, &mut lost.unread_dates, &mut lost.rounded_dates, &mut lost.not_utf8);
                                    if let Err(e) = sample.keep_feature(Feature::new(id, None, attrs), lost) {
                                        failed = Some(e);
                                        return ControlFlow::Break(());
                                    }
                                }
                                Ok(None) => skipped += 1,
                                Err(e) => {
                                    failed = Some(e);
                                    return ControlFlow::Break(());
                                }
                            }
                        }
                        return ControlFlow::Continue(());
                    }
                    Some(_) => {
                        skipped += 1;
                        return ControlFlow::Continue(());
                    }
                };
                let Some((envelope, body)) = super::gpkg_blob::split_blob(blob) else {
                    skipped += 1;
                    return ControlFlow::Continue(());
                };
                // The envelope says whether the row matches before anything is decoded; without
                // one, only the decoded geometry can, so the match is counted after it.
                if let (Some(q), Some(e)) = (&native, envelope)
                    && !e.intersects(q)
                {
                    return ControlFlow::Continue(());
                }
                let known = req.extent.is_none() || (native.is_some() && envelope.is_some());
                if known && !(sample.wants() && sample.has_room(body)) {
                    return ControlFlow::Continue(());
                }
                let plain = match wkb::straight(body) {
                    Ok(Some(plain)) => plain,
                    Ok(None) => {
                        skipped += 1;
                        return ControlFlow::Continue(());
                    }
                    Err(e) => {
                        failed = Some(super::gpkg_blob::at_row(row_key, e));
                        return ControlFlow::Break(());
                    }
                };
                let body = &*plain.bytes;
                let Some(placed) = wkb::decode(body).and_then(|g| self.reproject.place(g, req)) else {
                    skipped += 1;
                    return ControlFlow::Continue(());
                };
                if !placed.inside || (!known && !sample.wants()) {
                    return ControlFlow::Continue(());
                }
                let part = wkb::drops_members(body, &placed.geometry);
                let (shape, infinite) = match wkb::shape(placed.geometry, body) {
                    Ok(read) => read,
                    Err(e) => {
                        failed = Some(e);
                        return ControlFlow::Break(());
                    }
                };
                let mut lost = Lost::default();
                lost.geometry(GeometryLost { part, infinite, curved: plain.curved, curve_type: plain.curve_type });
                // Integer keys, negative ones too, map to distinct ids.
                let id = match self.row_id(row_key, r) {
                    Ok(Some(id)) => id,
                    Ok(None) => {
                        skipped += 1;
                        return ControlFlow::Continue(());
                    }
                    Err(e) => {
                        failed = Some(e);
                        return ControlFlow::Break(());
                    }
                };
                let attrs = self.attrs(r, &mut lost.unread_dates, &mut lost.rounded_dates, &mut lost.not_utf8);
                if let Err(e) = sample.keep_feature(Feature::with_shape(id, Some(shape), attrs), lost) {
                    failed = Some(e);
                    return ControlFlow::Break(());
                }
                ControlFlow::Continue(())
            })
            .map_err(err)?;
        if let Some(e) = failed {
            return Err(e);
        }
        let (matched, complete) = (sample.seen(), sample.complete());
        let (features, lost) = sample.features();
        let mut out = Batch { matched, complete, features, skipped, ..Batch::default() };
        lost.say(&mut out);
        Ok(out)
    }

    /// The upload is held in memory already, so every table can be visited.
    fn visits_chunks(&self) -> bool {
        true
    }

    /// A scan in table order, keeping and skipping the rows a whole read does, with progress
    /// and a Cancel check between records.
    fn visit_chunks(&self, extent: Option<Extent>, bytes: usize, visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>) -> Result<Batch> {
        let chunks = super::chunk_memory::Chunker::new(bytes, visit)?;
        self.visit_rows(extent, super::chunk_memory::ReadRows::Chunks(chunks))
    }

    fn splits_kinds(&self) -> bool {
        true
    }

    fn visit_every_kind(
        &self,
        check_workspace: &dyn Fn(usize) -> Result<()>,
        _workspace_left: &dyn Fn() -> usize,
        split: &super::split::SplitProgress,
        visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
    ) -> Option<Result<Batch>> {
        let rows = super::chunk_memory::ReadRows::Whole { check_workspace, workspace_left: None, visit, split: Some(split) };
        Some(self.visit_rows(None, rows))
    }

    fn visit_whole_rows(
        &self,
        check_workspace: &dyn Fn(usize) -> Result<()>,
        visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
    ) -> Option<Result<Batch>> {
        Some(self.visit_rows(None, super::chunk_memory::ReadRows::Whole { check_workspace, workspace_left: None, visit, split: None }))
    }
}

impl GpkgMemSource {
    fn visit_rows(&self, extent: Option<Extent>, mut sink: super::chunk_memory::ReadRows<'_>) -> Result<Batch> {
        let req = Request { extent, limit: usize::MAX, own: None };
        let native = extent.and_then(|e| self.reproject.extent_from_lonlat(&e));
        use crate::columns::CellBytes;
        use crate::memory::allocation_block as block;

        let width = self.info.fields.len();
        let mut out = Batch { complete: true, ..Batch::default() };
        let counts = sink.reserve_counts(width, [&mut out.unread_dates, &mut out.rounded_dates, &mut out.not_utf8], 0)?;
        // Keep a refusal from the scan in its original form, including the caller's message.
        let workspace = sink.workspace_check();
        let refused = std::cell::RefCell::new(None);
        let check_scan = |bytes: usize| {
            workspace.map_or(Ok(()), |check| check(counts.saturating_add(bytes))).map_err(|error| {
                refused.replace(Some(error));
                "SQLite scan passed its memory budget".to_string()
            })
        };
        let check_scan = workspace.map(|_| &check_scan as &dyn Fn(usize) -> std::result::Result<(), String>);
        let mut failed = None;
        let mut part_kept = 0usize;
        let mut seq = 0i64;
        crate::progress::begin(self.info.count.and_then(|n| usize::try_from(n).ok()).unwrap_or(0));
        let scanned = self.db.rows_storage(&self.table, check_scan, |rowid, r, decoder| {
            seq = seq.saturating_add(1);
            let row_key = if self.number_rows { seq } else { rowid };
            if let Err(e) = crate::progress::step(1) {
                failed = Some(e);
                return ControlFlow::Break(());
            }
            // The stored geometry of a feature that kept only some of its parts.
            let mut lossy = None;
            let geometry = match self.geom_col.and_then(|c| r.get(c)) {
                Some(Val::Blob(b)) if !super::gpkg_blob::is_whole_empty_blob(b) => {
                    let Some((envelope, body)) = super::gpkg_blob::split_blob(b) else {
                        out.skipped += 1;
                        return ControlFlow::Continue(());
                    };
                    if let (Some(q), Some(e)) = (&native, envelope)
                        && !e.intersects(q)
                    {
                        return ControlFlow::Continue(());
                    }
                    if let Some(check) = workspace
                        && let Err(error) = check(counts.saturating_add(decoder).saturating_add(wkb::shape_workspace(body)))
                    {
                        failed = Some(error);
                        return ControlFlow::Break(());
                    }
                    let plain = match wkb::straight(body) {
                        Ok(Some(plain)) => plain,
                        Ok(None) => {
                            out.skipped += 1;
                            return ControlFlow::Continue(());
                        }
                        Err(e) => {
                            failed = Some(super::gpkg_blob::at_row(row_key, e));
                            return ControlFlow::Break(());
                        }
                    };
                    let body = &*plain.bytes;
                    let Some(placed) = wkb::decode(body).and_then(|g| self.reproject.place(g, &req)) else {
                        out.skipped += 1;
                        return ControlFlow::Continue(());
                    };
                    if !placed.inside {
                        return ControlFlow::Continue(());
                    }
                    let part = wkb::drops_members(body, &placed.geometry);
                    let (shape, infinite) = match wkb::shape(placed.geometry, body) {
                        Ok(read) => read,
                        Err(e) => {
                            failed = Some(e);
                            return ControlFlow::Break(());
                        }
                    };
                    out.notes.count_infinite_zm(infinite.into());
                    out.notes.count_curves(plain.curved.into());
                    lossy = part.then_some(plain);
                    Some(shape)
                }
                // Without geometry (NULL, or an empty one): kept unless an extent is asked for.
                Some(Val::Null | Val::Blob(_)) | None if req.extent.is_none() => None,
                Some(Val::Null | Val::Blob(_)) | None => return ControlFlow::Continue(()),
                Some(_) => {
                    out.skipped += 1;
                    return ControlFlow::Continue(());
                }
            };
            let live = counts.saturating_add(decoder).saturating_add(lossy.as_ref().map_or(0, wkb::Straight::held));
            if let Some(check) = workspace {
                let text = self.info.fields.iter().zip(&self.field_cols).filter_map(|(field, &i)| match r.get(i) {
                    Some(Val::Text(s)) => Some((s.as_bytes(), field.ty == FieldType::Text)),
                    Some(Val::BadText(bytes)) => Some((bytes.as_slice(), field.ty == FieldType::Text)),
                    Some(Val::Blob(bytes)) if field.ty == FieldType::Text => Some((bytes.as_slice(), true)),
                    _ => None,
                });
                let attrs = super::gpkg_blob::attrs_workspace(width, text);
                if let Err(error) = check(live.saturating_add(geometry.heap_bytes(&block)).saturating_add(attrs)) {
                    failed = Some(error);
                    return ControlFlow::Break(());
                }
            }
            let id = match self.row_id(row_key, r) {
                Ok(Some(id)) => id,
                Ok(None) => {
                    out.skipped += 1;
                    return ControlFlow::Continue(());
                }
                Err(e) => {
                    failed = Some(e);
                    return ControlFlow::Break(());
                }
            };
            let mut attrs = Vec::new();
            if attrs.try_reserve_exact(width).is_err() {
                failed = Some(DataError::Format("not enough memory for the GeoPackage fields".into()));
                return ControlFlow::Break(());
            }
            self.fill_attrs(r, &mut out.unread_dates, &mut out.rounded_dates, &mut out.not_utf8, &mut attrs);
            out.matched += 1;
            let feature = Feature::with_shape(id, geometry, attrs);
            let body = lossy.as_ref().map(|plain| &*plain.bytes);
            match super::split::push(&mut sink, feature, body.is_some(), body, live, true) {
                Ok(lost) => {
                    part_kept += usize::from(lost);
                    ControlFlow::Continue(())
                }
                Err(e) => {
                    failed = Some(e);
                    ControlFlow::Break(())
                }
            }
        });
        if let Some(error) = refused.into_inner() {
            return Err(error);
        }
        scanned.map_err(err)?;
        if let Some(e) = failed {
            return Err(e);
        }
        sink.finish()?;
        out.notes.extend(super::split::lost_note(&sink, part_kept));
        Ok(out)
    }

    /// Each row's id: the declared integer primary key when there is one, else the scan's rowid or
    /// sequential row number. `None` skips a row whose key is NULL; a non-integer key is an error.
    fn row_id(&self, rowid: i64, r: &[Val]) -> Result<Option<u64>> {
        let Some(col) = self.id_col else { return Ok(Some(rowid as u64)) };
        match r.get(col) {
            Some(Val::Int(n)) => Ok(Some(*n as u64)),
            Some(Val::Null) | None => Ok(None),
            Some(_) => Err(err(format!("non-integer primary key value in '{}'", self.info.name))),
        }
    }

    /// A row's field values, in `info.fields` order, counting in `unread_dates` the dates that
    /// aren't ones.
    fn attrs(&self, r: &[Val], unread_dates: &mut Vec<usize>, rounded_dates: &mut Vec<usize>, not_utf8: &mut Vec<usize>) -> Vec<Value> {
        let mut out = Vec::with_capacity(self.info.fields.len());
        self.fill_attrs(r, unread_dates, rounded_dates, not_utf8, &mut out);
        out
    }

    fn fill_attrs(
        &self,
        r: &[Val],
        unread_dates: &mut Vec<usize>,
        rounded_dates: &mut Vec<usize>,
        not_utf8: &mut Vec<usize>,
        out: &mut Vec<Value>,
    ) {
        for (k, (f, &c)) in self.info.fields.iter().zip(&self.field_cols).enumerate() {
            out.push(match r.get(c) {
                Some(v) => value(v, f.ty, unread_dates, rounded_dates, not_utf8, k),
                None => Value::Null,
            });
        }
    }
}
