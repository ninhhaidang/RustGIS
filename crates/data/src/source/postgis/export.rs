//! A layer written to a table that doesn't exist yet: `CREATE TABLE`, its rows in batches and a
//! GiST index, all in one transaction, so a failure or Cancel before commit leaves nothing behind.
//! If the connection drops during commit, the export may have committed, so the user is told to
//! check the table.
//!
//! Every name that reaches the server is quoted ([`ident`]) and every value is a parameter. A
//! layer's field names are changed to names PostgreSQL takes as they are ([`export_columns`]),
//! and the changes are given back to be said.

use super::{Conn, Param, count_offset, ident, refs, text_in_zone, unzoned};
use crate::export::{Keep, QueryReport};
use crate::source::edits::Saved;
use crate::{DataError, Dataset, Field, FieldType, Geometry, GeometryType, Result, wkb};
use std::collections::HashSet;

/// The most bytes PostgreSQL keeps of a name.
pub const MAX_NAME_BYTES: usize = 63;

/// The most columns a table holds, the key and the geometry among them.
const MAX_COLUMNS: usize = 1_600;

/// The most parameters of one `INSERT` (the protocol allows 65,535).
const MAX_PARAMS: usize = 30_000;

/// The most rows of one `INSERT`.
const MAX_BATCH_ROWS: usize = 1_000;

/// The most bytes of geometry and text one `INSERT` carries before it is sent.
const MAX_BATCH_BYTES: usize = 8 << 20;

/// How long the index may take to build: one statement with no check for Cancel, for a layer of
/// millions of features.
const INDEX_TIMEOUT: &str = "1h";

/// Where a layer goes.
#[derive(Clone, Copy, Debug)]
pub struct ExportTarget<'a> {
    pub schema: &'a str,
    pub table: &'a str,
    /// Drop a table of that name that holds a geometry column, and write the layer in its place.
    pub replace: bool,
    /// The SRID of the geometry column, which the layer's coordinates are in.
    pub srid: i32,
}

/// What an export wrote.
#[derive(Debug, Default)]
pub struct Exported {
    pub features: usize,
    /// A table of that name was dropped first.
    pub replaced: bool,
    /// The layer's field names that were changed, as (name in the layer, column).
    pub renamed: Vec<(String, String)>,
    /// The date-times whose offsets the columns didn't keep ([`super::saved_dates_notes`]).
    pub saved: Saved,
    /// Whether a feature written has a height ([`crate::vertical_left_out_of_table`]).
    pub heights: bool,
}

/// Refuses a schema or table name PostgreSQL wouldn't take as typed, rather than cut it (the
/// server cuts a long name without a word). `what` is the parameter's name.
pub fn check_name(what: &str, name: &str) -> Result<()> {
    let bad =
        name.is_empty() || name.len() > MAX_NAME_BYTES || name.chars().any(char::is_control) || (what == "table" && name.contains('.'));
    if !bad {
        return Ok(());
    }
    let shown: String = name.chars().filter(|c| !c.is_control()).take(40).collect();
    let rule = if what == "table" {
        "give 1 to 63 bytes with no control characters and no dot (the schema goes in schema)"
    } else {
        "give 1 to 63 bytes with no control characters"
    };
    Err(DataError::Format(format!("{what}: '{shown}' isn't a name PostgreSQL takes: {rule}")))
}

/// The PostgreSQL type a field's values are written as, which reads back as the same field type.
fn column_type(ty: FieldType) -> &'static str {
    match ty {
        FieldType::Integer => "bigint",
        FieldType::Double => "double precision",
        FieldType::Text => "text",
        FieldType::Boolean => "boolean",
        FieldType::Date => "date",
        FieldType::DateTime => "timestamp with time zone",
    }
}

/// The columns for `fields`: names PostgreSQL takes without quoting (lower case, letters, digits
/// and `_`, not a digit first, not a reserved word, at most 63 bytes, none twice, none the key's
/// `id` or the geometry's `geom`), and each name that had to change, as (the field's, the
/// column's). `reserved` holds the server's reserved words, in lower case.
pub fn export_columns(fields: &[Field], reserved: &HashSet<String>) -> (Vec<String>, Vec<(String, String)>) {
    // The key and geometry columns are ours, and a table has system columns of its own that no
    // column of the same name can be made beside (the names are lowercased first, so these match).
    let mut used: HashSet<String> =
        ["id", "geom", "xmin", "xmax", "cmin", "cmax", "ctid", "tableoid"].iter().map(|s| (*s).to_string()).collect();
    let (mut columns, mut renamed) = (Vec::with_capacity(fields.len()), Vec::new());
    for field in fields {
        let base = plain_name(&field.name, "field");
        let mut name = base.clone();
        let mut n = 0usize;
        while used.contains(&name) || reserved.contains(&name) {
            n += 1;
            let suffix = if n == 1 { "_".to_string() } else { format!("_{n}") };
            name = format!("{}{suffix}", cut(&base, MAX_NAME_BYTES.saturating_sub(suffix.len())));
        }
        used.insert(name.clone());
        if name != field.name {
            renamed.push((field.name.clone(), name.clone()));
        }
        columns.push(name);
    }
    (columns, renamed)
}

/// `name` (`empty` when it has none) as PostgreSQL takes a name without quoting it: lower case,
/// letters, digits and `_`, not a digit first, at most 63 bytes. It may still be a reserved word.
pub fn plain_name(name: &str, empty: &str) -> String {
    let mut plain: String =
        name.chars().flat_map(char::to_lowercase).map(|c| if c.is_alphanumeric() || c == '_' { c } else { '_' }).collect();
    if plain.is_empty() {
        plain.push_str(empty);
    }
    if plain.starts_with(|c: char| c.is_ascii_digit()) {
        plain.insert(0, '_');
    }
    cut(&plain, MAX_NAME_BYTES)
}

/// `text` cut to at most `bytes` bytes, at a character boundary.
fn cut(text: &str, bytes: usize) -> String {
    let mut end = bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end).unwrap_or_default().to_string()
}

/// Compact per-row keep bitmap (1 bit per row) so filtered PostGIS exports never clone the dataset.
struct RowMask {
    bits: Vec<u64>,
    kept: usize,
}

impl RowMask {
    /// The rows of `ds` that `query` keeps, of those with an id in `only` when given, and how many
    /// of these the query left out. An id of `only` that several rows have is refused: which of
    /// them was selected isn't known, and counted as rows they would hide a feature that is gone.
    fn new(ds: &Dataset, query: Option<&crate::rows::Query>, only: Option<&HashSet<u64>>) -> Result<(Self, usize)> {
        let len = ds.features.len();
        let words = len.div_ceil(64);
        let mut bits = Vec::new();
        bits.try_reserve_exact(words).map_err(|_| DataError::Format("not enough memory to filter export rows".into()))?;
        bits.resize(words, 0);
        // The ids found, at most one for each selected.
        let most = only.map_or(0, HashSet::len);
        let mut found: Vec<u64> = Vec::new();
        let room = crate::memory::Kept::new();
        room.charge(most.saturating_mul(8), "not enough memory to match the selected features; select fewer or export them all")
            .map_err(DataError::Format)?;
        found.try_reserve_exact(most).map_err(|_| DataError::Format("not enough memory to match the selected features".into()))?;
        let mut kept = 0usize;
        let mut filtered = 0usize;
        for i in 0..len {
            if i % 4096 == 0 {
                crate::progress::check()?;
            }
            if let Some(ids) = only {
                let Some(id) = ds.features.row(i).map(|row| row.id()).filter(|id| ids.contains(id)) else { continue };
                if found.len() == most {
                    return Err(repeated_id());
                }
                found.push(id);
            }
            if query.is_none_or(|query| query.matches_in_chunk(ds, i, 0)) {
                if let Some(word) = bits.get_mut(i / 64) {
                    *word |= 1u64 << (i % 64);
                }
                kept += 1;
            } else {
                filtered += 1;
            }
        }
        found.sort_unstable();
        if found.windows(2).any(|pair| matches!(pair, [a, b] if a == b)) {
            return Err(repeated_id());
        }
        Ok((Self { bits, kept }, filtered))
    }

    fn is_kept(&self, row: usize) -> bool {
        self.bits.get(row / 64).is_some_and(|w| (w & (1u64 << (row % 64))) != 0)
    }
}

fn repeated_id() -> DataError {
    DataError::Format(
        "several features have the same id as a selected one, so which was selected isn't known; export all the features instead".into(),
    )
}

/// The rows of `ds` that `keep` does (`None`: all), and what its query left out. A selection with a
/// feature that isn't there, or that the query leaves out whole, is refused, as exports to files
/// refuse it, before a table is made or replaced.
fn kept_rows(ds: &Dataset, keep: Keep<'_>) -> Result<(Option<RowMask>, QueryReport)> {
    let (query, mut report) = crate::export::export_query(keep.query, ds);
    if query.is_none() && keep.ids.is_none() {
        return Ok((None, report));
    }
    let (mask, filtered) = RowMask::new(ds, query.as_ref(), keep.ids)?;
    keep.check_selection(mask.kept + filtered, filtered)?;
    report.filtered = filtered;
    Ok((Some(mask), report))
}

/// The geometry column's type for `ds` (restricted to `mask` when present), and whether its points
/// are made multi to fit it: the kept rows decide (RustGIS holds lines and polygons as multi-part),
/// `Geometry` when they mix, and the layer's declared type when no kept row has a shape.
fn geometry_column(ds: &Dataset, mask: Option<&RowMask>) -> (&'static str, bool) {
    let (mut points, mut multipoints, mut lines, mut polygons) = (false, false, false, false);
    for (i, row) in ds.features.rows().enumerate() {
        if mask.is_some_and(|m| !m.is_kept(i)) {
            continue;
        }
        match row.geometry().as_deref() {
            Some(Geometry::Point(_)) => points = true,
            Some(Geometry::MultiPoint(_)) => multipoints = true,
            Some(Geometry::Line(_)) => lines = true,
            Some(Geometry::Polygon(_)) => polygons = true,
            None => {}
        }
        if usize::from(points || multipoints) + usize::from(lines) + usize::from(polygons) > 1 {
            return ("Geometry", false);
        }
    }
    match (points, multipoints, lines, polygons) {
        (true, false, false, false) => ("Point", false),
        (_, true, false, false) => ("MultiPoint", true),
        (false, false, true, false) => ("MultiLineString", false),
        (false, false, false, true) => ("MultiPolygon", false),
        _ => match ds.geometry_type {
            GeometryType::Point => ("Point", false),
            GeometryType::Polyline => ("MultiLineString", false),
            GeometryType::Polygon => ("MultiPolygon", false),
            _ => ("Geometry", false),
        },
    }
}

/// How the `geom` column is declared for the kept rows of `ds`, all given as `geometry` in the
/// system `srid`: with heights (Z), measures (M) or both when every shape has them. A column has a
/// place for them in each row or in none, so where only some shapes have them it is declared without
/// a type, its system checked: a made-up height, or one that isn't a number (which loses a shape its
/// place when the server converts it), isn't written to the others. A list with no value in it is as
/// none: it reads back so, and an edit of the row could then not give the column what it needs.
fn column_declared(ds: &Dataset, mask: Option<&RowMask>, geometry: &str, srid: i32) -> Result<String> {
    let mut held: Option<(bool, bool)> = None;
    for (i, row) in ds.features.rows().enumerate() {
        if i % 4096 == 0 {
            crate::progress::check()?;
        }
        if row.geometry().is_none() || mask.is_some_and(|m| !m.is_kept(i)) {
            continue;
        }
        let has = super::has_values(row.zm().as_deref());
        if held.is_some_and(|held| held != has) {
            return Ok(format!("geom geometry CHECK (ST_SRID(geom) = {srid})"));
        }
        held = Some(has);
    }
    let dims = match held.unwrap_or_default() {
        (true, true) => "ZM",
        (true, false) => "Z",
        (false, true) => "M",
        (false, false) => "",
    };
    Ok(format!("geom geometry({geometry}{dims}, {srid})"))
}

/// The statement that makes the table: `columns` are (name, type) after the key, `geom` the geometry
/// column as [`column_declared`] gives it.
fn create_sql(schema: &str, table: &str, columns: &[(String, &str)], geom: &str) -> String {
    let mut parts = vec!["id bigint GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY".to_string()];
    parts.extend(columns.iter().map(|(name, ty)| format!("{} {ty}", ident(name))));
    parts.push(geom.to_string());
    format!("CREATE TABLE {}.{} ({})", ident(schema), ident(table), parts.join(", "))
}

/// An `INSERT` of `rows` rows of `columns` columns, the geometry last, made multi where the
/// column is.
fn insert_sql(schema: &str, table: &str, columns: &[(String, &str)], rows: usize, srid: i32, multi: bool) -> String {
    let names: Vec<String> = columns.iter().map(|(name, _)| ident(name)).chain(std::iter::once("geom".to_string())).collect();
    let per_row = columns.len() + 1;
    let mut values = Vec::with_capacity(rows);
    for r in 0..rows {
        let at = r * per_row;
        let mut cells: Vec<String> =
            columns.iter().enumerate().map(|(i, (_, ty))| format!("CAST(${}::text AS {ty})", at + i + 1)).collect();
        let geometry = format!("ST_SetSRID(ST_GeomFromWKB(${}::bytea), {srid})", at + per_row);
        cells.push(if multi { format!("ST_Multi({geometry})") } else { geometry });
        values.push(format!("({})", cells.join(", ")));
    }
    format!("INSERT INTO {}.{} ({}) VALUES {}", ident(schema), ident(table), names.join(", "), values.join(", "))
}

/// Why a relation of `kind` (`pg_class.relkind`) that `spatial` says holds a geometry or geography
/// column isn't replaced, or `None` when it is: only an ordinary table is.
fn replace_refusal(schema: &str, table: &str, kind: &str, spatial: bool) -> Option<String> {
    let rest = "so it isn't replaced; give another table name, or drop it in the database";
    if kind != "r" {
        let is = match kind {
            "p" => "a partitioned table, not an ordinary table",
            "v" | "m" => "a view, not an ordinary table",
            "f" => "a foreign table, not an ordinary table",
            _ => "not an ordinary table",
        };
        return Some(format!("{schema}.{table} is {is}, {rest}"));
    }
    (!spatial).then(|| format!("{schema}.{table} holds no geometry column, {rest}"))
}

/// Validates target names, column count, kept coordinates and kept date-times before any database
/// call.
fn validate_export(ds: &Dataset, target: &ExportTarget<'_>, mask: Option<&RowMask>) -> Result<()> {
    check_name("schema", target.schema)?;
    check_name("table", target.table)?;
    if target.schema.starts_with("pg_") || target.schema == "information_schema" {
        return Err(DataError::Format(format!(
            "'{}' is a schema of the database's own, so nothing was exported: choose another",
            target.schema
        )));
    }
    if ds.fields.len() + 2 > MAX_COLUMNS {
        return Err(DataError::Format(format!(
            "{}: {} fields don't fit a PostgreSQL table, which holds up to {MAX_COLUMNS} columns with its key and geometry",
            ds.name,
            ds.fields.len()
        )));
    }
    // Only a date-time field has a zone, and its column holds moments.
    let zoned: Vec<_> = (ds.fields.iter().enumerate())
        .filter_map(|(i, f)| f.zone.filter(|_| f.ty == FieldType::DateTime).map(|zone| (i, f, zone)))
        .collect();
    // Checked before anything is sent: a coordinate that isn't a number has no place.
    for (n, row) in ds.features.rows().enumerate() {
        if n % 4096 == 0 {
            crate::progress::check()?;
        }
        if mask.is_some_and(|m| !m.is_kept(n)) {
            continue;
        }
        if row.geometry().is_some_and(|g| !g.is_finite()) {
            return Err(DataError::Format(format!(
                "{}: feature {} has a coordinate that isn't a number, so it can't be exported",
                ds.name,
                n + 1
            )));
        }
        // In its field's zone a clock time can be a moment past the years RustGIS reads, which the
        // table would take and RustGIS read back as empty. A save refuses it too.
        for &(i, field, zone) in &zoned {
            if unzoned(row.value(i)).is_some_and(|t| crate::date::DateTime::local(zone.instant(t.micros())).is_none()) {
                return Err(DataError::Format(format!(
                    "{}: a date-time in '{}' of feature {}, taken as {} time, is outside the years 1 to 9999 in UTC, which RustGIS can't \
                     read back. Nothing was exported. Give it a time further inside those years, or a zone of its own (Z)",
                    ds.name,
                    crate::io::dbf_notice_name(&field.name),
                    n + 1,
                    zone.name()
                )));
            }
        }
    }
    Ok(())
}

/// Writes `ds`, whose coordinates are in the system with EPSG code `target.srid`, to the new
/// table `target` names, within one transaction: the table with an integer primary key `id`, the
/// layer's fields and a geometry column `geom`, its rows, and a GiST index on `geom`. A name
/// taken is refused unless `target.replace`, which locks the relation, re-checks that it is an
/// ordinary table holding a geometry column (never a partitioned table, and never with `CASCADE`:
/// a view that uses it stops the drop), drops it and makes the new one. Needs a connection from
/// [`super::connect_writable`]. Cancel stops it between batches of rows and before commit, leaving
/// nothing behind; the index is built in one statement with no check for Cancel, and a dropped
/// connection during commit may have committed.
pub fn export_new_table(conn: &Conn, ds: &Dataset, target: &ExportTarget<'_>) -> Result<Exported> {
    export_new_table_filtered(conn, ds, target, Default::default(), None).map(|(exported, _)| exported)
}

/// Like [`export_new_table`], writing only the rows `keep` does, without cloning `ds`, and running
/// `before_replace` (given the live server-side cluster/database identity) right after
/// `LOCK TABLE` and before `DROP TABLE` when replacing an existing table.
pub fn export_new_table_filtered(
    conn: &Conn,
    ds: &Dataset,
    target: &ExportTarget<'_>,
    keep: Keep<'_>,
    before_replace: Option<&dyn Fn(Option<&str>) -> std::result::Result<(), String>>,
) -> Result<(Exported, crate::export::QueryReport)> {
    let (mask, query_report) = kept_rows(ds, keep)?;
    validate_export(ds, target, mask.as_ref())?;
    if !conn.writable {
        return Err(DataError::Format("this connection only reads".into()));
    }
    let (geometry, multi) = geometry_column(ds, mask.as_ref());
    let geom = column_declared(ds, mask.as_ref(), geometry, target.srid)?;
    let kept_total = mask.as_ref().map_or(ds.features.len(), |m| m.kept);
    let (schema, table, srid) = (target.schema, target.table, target.srid);
    let exported = conn.once(("export", "exported"), |c| {
        let mut t = c.build_transaction().start()?;
        if t.query_opt("SELECT 1 FROM pg_namespace WHERE nspname = $1", &[&schema])?.is_none() {
            return Ok(Err(DataError::Format(format!("the schema '{schema}' doesn't exist"))));
        }
        if t.query_opt("SELECT 1 FROM pg_extension WHERE extname = 'postgis'", &[])?.is_none() {
            return Ok(Err(DataError::Format(
                "this database has no PostGIS extension, so it has no geometry column to write: run CREATE EXTENSION postgis in it first, or export to a database that has it".into(),
            )));
        }
        let relation_kind = |t: &mut postgres::Transaction<'_>| -> std::result::Result<Option<String>, postgres::Error> {
            t.query_opt(
                "SELECT c.relkind::text FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname = $1 AND c.relname = $2",
                &[&schema, &table],
            )?
            .map(|r| r.try_get(0))
            .transpose()
        };
        let has_spatial = |t: &mut postgres::Transaction<'_>| -> std::result::Result<bool, postgres::Error> {
            Ok(t.query_opt(
                "SELECT 1 FROM geometry_columns WHERE f_table_schema = $1 AND f_table_name = $2 \
                 UNION ALL SELECT 1 FROM geography_columns WHERE f_table_schema = $1 AND f_table_name = $2 LIMIT 1",
                &[&schema, &table],
            )?
            .is_some())
        };
        let mut replaced = false;
        if let Some(kind) = relation_kind(&mut t)? {
            if !target.replace {
                return Ok(Err(DataError::Format(format!(
                    "{schema}.{table} already exists, so nothing was exported; give another table name, or \"replace\": true to drop it and write the layer in its place"
                ))));
            }
            // An ordinary table only: dropping a partitioned table drops its partitions with it.
            let spatial = has_spatial(&mut t)?;
            if let Some(refusal) = replace_refusal(schema, table, &kind, spatial) {
                return Ok(Err(DataError::Format(refusal)));
            }
            // Lock the relation before re-checking kind, geometry and active session readers, so
            // concurrent DDL or a concurrently loaded layer cannot race with DROP TABLE.
            t.batch_execute(&format!("LOCK TABLE {}.{} IN ACCESS EXCLUSIVE MODE", ident(schema), ident(table)))?;
            let Some(locked_kind) = relation_kind(&mut t)? else {
                return Ok(Err(DataError::Format(format!(
                    "{schema}.{table} changed while starting the replacement, so nothing was exported; try again"
                ))));
            };
            let locked_spatial = has_spatial(&mut t)?;
            if let Some(refusal) = replace_refusal(schema, table, &locked_kind, locked_spatial) {
                return Ok(Err(DataError::Format(refusal)));
            }
            if let Some(check) = before_replace {
                // Run the identity probe inside a savepoint so a restricted `pg_control_system()`
                // permission error rolls back only the probe instead of aborting the replacement
                // transaction.
                let server_id = match t.savepoint("rustgis_server_id") {
                    Ok(mut sp) => match super::server_identity_on(&mut sp) {
                        Ok(id) => {
                            let _ = sp.commit();
                            id
                        }
                        Err(_) => {
                            let _ = sp.rollback();
                            None
                        }
                    },
                    Err(_) => None,
                };
                if let Err(msg) = check(server_id.as_deref()) {
                    return Ok(Err(DataError::Format(msg)));
                }
            }
            t.batch_execute(&format!("DROP TABLE {}.{}", ident(schema), ident(table)))?;
            replaced = true;
        }
        let reserved: HashSet<String> = t
            .query("SELECT word FROM pg_get_keywords() WHERE catcode IN ('R', 'T')", &[])?
            .iter()
            .filter_map(|r| r.try_get::<_, String>(0).ok())
            .collect();
        let (names, renamed) = export_columns(&ds.fields, &reserved);
        let columns: Vec<(String, &str)> = names.into_iter().zip(ds.fields.iter().map(|f| column_type(f.ty))).collect();
        t.batch_execute(&create_sql(schema, table, &columns, &geom))?;

        let (mut saved, mut heights) = (Saved::default(), false);
        let per_row = columns.len() + 1;
        let max_rows = (MAX_PARAMS / per_row).clamp(1, MAX_BATCH_ROWS);
        crate::progress::begin(kept_total);
        let mut params: Vec<Param> = Vec::new();
        let (mut rows, mut bytes, mut written) = (0usize, 0usize, 0usize);
        let mut flush = |t: &mut postgres::Transaction<'_>, params: &mut Vec<Param>, rows: &mut usize, bytes: &mut usize| {
            if *rows == 0 {
                return Ok(Ok(()));
            }
            t.execute(insert_sql(schema, table, &columns, *rows, srid, multi).as_str(), &refs(params))?;
            written += *rows;
            if let Err(e) = crate::progress::step(*rows) {
                return Ok(Err(e));
            }
            params.clear();
            (*rows, *bytes) = (0, 0);
            Ok::<_, postgres::Error>(Ok(()))
        };
        for (idx, row) in ds.features.rows().enumerate() {
            if mask.as_ref().is_some_and(|m| !m.is_kept(idx)) {
                continue;
            }
            for (i, field) in ds.fields.iter().enumerate() {
                let value = row.value(i);
                count_offset(&mut saved, i, field.zone, column_type(field.ty), value);
                let text = text_in_zone(value, field, column_type(field.ty));
                bytes += text.as_ref().map_or(0, String::len);
                params.push(Box::new(text));
            }
            heights = heights || crate::has_height(row);
            // As the column is declared: a list with no value in it isn't written.
            let held = row.zm();
            let (z, m) = super::has_values(held.as_deref());
            let zm = match held.as_deref().map_or(Ok(None), |zm| zm.only(z, m)) {
                Ok(zm) => zm,
                Err(_) => return Ok(Err(wkb::no_memory_for_zm())),
            };
            let wkb = row.geometry().map(|g| wkb::encode_with(&g, zm.as_deref()));
            bytes += wkb.as_ref().map_or(0, Vec::len);
            params.push(Box::new(wkb));
            rows += 1;
            if (rows >= max_rows || bytes >= MAX_BATCH_BYTES)
                && let Err(e) = flush(&mut t, &mut params, &mut rows, &mut bytes)?
            {
                return Ok(Err(e));
            }
        }
        if let Err(e) = flush(&mut t, &mut params, &mut rows, &mut bytes)? {
            return Ok(Err(e));
        }
        t.batch_execute(&format!("SET LOCAL statement_timeout = '{INDEX_TIMEOUT}'"))?;
        t.batch_execute(&format!("CREATE INDEX ON {}.{} USING gist (geom)", ident(schema), ident(table)))?;
        if let Err(e) = crate::progress::check() {
            return Ok(Err(e));
        }
        if crate::source::remote::check_still(&crate::source::remote::current_still()).is_err() {
            return Ok(Err(DataError::Cancelled));
        }
        t.commit()?;
        Ok(Ok(Exported { features: written, replaced, renamed, saved, heights }))
    })??;
    Ok((exported, query_report))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Coord;

    fn names(list: &[&str]) -> Vec<Field> {
        list.iter().map(|n| Field::new(*n, FieldType::Text)).collect()
    }

    fn reserved() -> HashSet<String> {
        ["order", "select", "user"].iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn field_names_become_names_postgresql_takes_and_each_change_is_given() {
        let long = "é".repeat(40);
        let fields = names(&["Order", "Pop Max", "id", "geom", "name", "NAME", "7up", "", &long, "ok_1"]);
        let (columns, renamed) = export_columns(&fields, &reserved());
        assert_eq!(&columns[..8], ["order_", "pop_max", "id_", "geom_", "name", "name_", "_7up", "field"]);
        assert!(columns[8].len() <= MAX_NAME_BYTES && columns[8].chars().all(|c| c == 'é'), "{}", columns[8]);
        assert_eq!(columns[9], "ok_1");
        let changed: Vec<&str> = renamed.iter().map(|(from, _)| from.as_str()).collect();
        assert_eq!(changed, ["Order", "Pop Max", "id", "geom", "NAME", "7up", "", long.as_str()]);
        assert_eq!(renamed[0], ("Order".to_string(), "order_".to_string()));
        // Clean names change nothing, and no two columns are alike.
        let (columns, renamed) = export_columns(&names(&["a", "b_c"]), &reserved());
        assert_eq!(columns, ["a", "b_c"]);
        assert!(renamed.is_empty());
        let (columns, _) = export_columns(&names(&["x", "X", "x_", "x_2"]), &reserved());
        let unique: HashSet<&String> = columns.iter().collect();
        assert_eq!(unique.len(), 4, "{columns:?}");
    }

    #[test]
    fn names_postgresql_takes_as_they_are_are_not_changed() {
        let (columns, renamed) = export_columns(&names(&["name", "n", "x", "born_on", "seen2", "_ok"]), &reserved());
        assert_eq!(columns, ["name", "n", "x", "born_on", "seen2", "_ok"]);
        assert!(renamed.is_empty(), "{renamed:?}");
    }

    #[test]
    fn replace_names_the_real_reason_a_table_is_left_alone() {
        let said = |kind, spatial| replace_refusal("public", "t", kind, spatial);
        assert_eq!(said("r", true), None);
        let plain = said("r", false).unwrap_or_default();
        assert!(plain.contains("holds no geometry column"), "{plain}");
        // A partitioned table or a view that has a geometry column isn't said to have none.
        for (kind, what) in
            [("p", "a partitioned table"), ("v", "a view"), ("m", "a view"), ("f", "a foreign table"), ("S", "not an ordinary table")]
        {
            for spatial in [true, false] {
                let text = said(kind, spatial).unwrap_or_default();
                assert!(
                    text.contains(what) && text.contains("isn't replaced") && !text.contains("no geometry"),
                    "{kind} {spatial}: {text}"
                );
            }
        }
    }

    #[test]
    fn a_field_never_takes_a_system_column_s_name() {
        // A table has these of its own, so a column called one can't be made.
        let (columns, renamed) = export_columns(&names(&["xmin", "XMAX", "ctid", "tableoid", "cmin", "Cmax", "xmin_"]), &HashSet::new());
        assert_eq!(&columns[..6], ["xmin_", "xmax_", "ctid_", "tableoid_", "cmin_", "cmax_"]);
        assert_eq!(columns[6], "xmin__", "{columns:?}");
        assert_eq!(renamed.len(), 7);
        assert_eq!(renamed[0], ("xmin".to_string(), "xmin_".to_string()));
    }

    #[test]
    fn a_long_name_with_a_clash_stays_within_the_limit() {
        let long = "a".repeat(80);
        let (columns, _) = export_columns(&names(&[&long, &long, &long]), &reserved());
        assert!(columns.iter().all(|c| c.len() <= MAX_NAME_BYTES), "{columns:?}");
        assert_eq!(columns.iter().collect::<HashSet<_>>().len(), 3);
    }

    #[test]
    fn table_and_schema_names_that_postgresql_wouldnt_take_as_typed_are_refused() {
        assert!(check_name("table", "buffers_200km").is_ok());
        assert!(check_name("table", &"t".repeat(63)).is_ok());
        for bad in ["", "a.b", "a\0b", "a\nb", &"t".repeat(64)] {
            let e = check_name("table", bad).unwrap_err().to_string();
            assert!(e.starts_with("table: '") && e.contains("isn't a name PostgreSQL takes"), "{e}");
            assert!(!e.contains('\0') && !e.contains('\n'), "{e:?}");
        }
        assert!(check_name("schema", "a.b").is_ok(), "a dot is only refused in a table name");
        assert!(check_name("schema", "").unwrap_err().to_string().starts_with("schema: "));
    }

    #[test]
    fn hostile_names_reach_the_server_only_as_quoted_identifiers() {
        let hostile = "x\"; DROP TABLE y; --";
        let columns = vec![("a\"b".to_string(), "text")];
        let sql = create_sql("s\"s", hostile, &columns, "geom geometry(Point, 4326)");
        assert_eq!(
            sql,
            "CREATE TABLE \"s\"\"s\".\"x\"\"; DROP TABLE y; --\" (id bigint GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, \"a\"\"b\" text, geom geometry(Point, 4326))"
        );
        let sql = insert_sql("public", hostile, &columns, 2, 3857, true);
        assert_eq!(
            sql,
            "INSERT INTO \"public\".\"x\"\"; DROP TABLE y; --\" (\"a\"\"b\", geom) VALUES \
             (CAST($1::text AS text), ST_Multi(ST_SetSRID(ST_GeomFromWKB($2::bytea), 3857))), \
             (CAST($3::text AS text), ST_Multi(ST_SetSRID(ST_GeomFromWKB($4::bytea), 3857)))"
        );
    }

    #[test]
    fn the_geometry_column_follows_the_rows() {
        let at = Coord::new(1.0, 2.0);
        let make = |kind, shapes: Vec<Option<Geometry>>| {
            let mut ds = Dataset::new("L", kind, Vec::new());
            for g in shapes {
                ds.push(g, Vec::new());
            }
            ds
        };
        let point = Some(Geometry::Point(at));
        let multi = Some(Geometry::MultiPoint(vec![at, at]));
        let line = Some(Geometry::Line(vec![vec![at, Coord::new(3.0, 4.0)]]));
        assert_eq!(geometry_column(&make(GeometryType::Point, vec![point.clone(), None]), None), ("Point", false));
        assert_eq!(geometry_column(&make(GeometryType::Point, vec![point.clone(), multi]), None), ("MultiPoint", true));
        assert_eq!(geometry_column(&make(GeometryType::Polyline, vec![line.clone()]), None), ("MultiLineString", false));
        assert_eq!(geometry_column(&make(GeometryType::Polyline, vec![line, point]), None), ("Geometry", false));
        assert_eq!(geometry_column(&make(GeometryType::Polygon, Vec::new()), None), ("MultiPolygon", false));
        assert_eq!(geometry_column(&make(GeometryType::None, vec![None]), None), ("Geometry", false));
    }

    /// The column has a place for heights or measures when every kept shape has them, and no declared
    /// type when only some do.
    #[test]
    fn the_geometry_column_is_declared_with_the_heights_its_rows_have() {
        let at = Geometry::Point(Coord::new(1.0, 2.0));
        let (z, m) = (|| Some(vec![3.0]), || Some(vec![4.0]));
        let make = |rows: &[(Option<Vec<f64>>, Option<Vec<f64>>)]| {
            let mut ds = Dataset::new("L", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
            for (n, (z, m)) in rows.iter().enumerate() {
                ds.push(Some(at.clone()), vec![crate::Value::Int(n as i64)]);
                if let Ok(zm) = crate::Zm::new(z.clone(), m.clone()) {
                    let shape = crate::Shape::with_zm(at.clone(), zm).unwrap();
                    ds.features.set_shape(n, Some(shape), &mut crate::ZmDrops::default());
                }
            }
            ds.push(None, vec![crate::Value::Null]);
            ds
        };
        let declared = |ds: &Dataset, mask: Option<&RowMask>| column_declared(ds, mask, "Point", 3857).unwrap();
        for (row, dims) in [((None, None), ""), ((z(), None), "Z"), ((None, m()), "M"), ((z(), m()), "ZM")] {
            assert_eq!(declared(&make(&[row.clone(), row]), None), format!("geom geometry(Point{dims}, 3857)"));
        }
        let missing = || Some(vec![f64::NAN]);
        assert_eq!(declared(&make(&[(missing(), None), (None, None)]), None), "geom geometry(Point, 3857)");
        assert_eq!(declared(&make(&[(z(), missing()), (z(), None)]), None), "geom geometry(PointZ, 3857)");
        assert_eq!(declared(&make(&[(z(), None), (missing(), None)]), None), "geom geometry CHECK (ST_SRID(geom) = 3857)");
        let mixed = make(&[(z(), None), (None, None)]);
        assert_eq!(declared(&mixed, None), "geom geometry CHECK (ST_SRID(geom) = 3857)");
        // Only the rows written count.
        let query = crate::rows::Query::compile(Some("n = 0"), &mixed).unwrap();
        let (mask, _) = RowMask::new(&mixed, Some(&query), None).unwrap();
        assert_eq!(declared(&mixed, Some(&mask)), "geom geometry(PointZ, 3857)");
    }

    #[test]
    fn row_mask_filters_geometry_column_and_validation_without_cloning() {
        let mut ds = Dataset::new("L", GeometryType::Point, vec![Field::new("keep", FieldType::Integer)]);
        ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![crate::Value::Int(1)]);
        ds.push(Some(Geometry::Point(Coord::new(f64::NAN, 2.0))), vec![crate::Value::Int(0)]);
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)]])), vec![crate::Value::Int(0)]);
        let query = crate::rows::Query::compile(Some("keep = 1"), &ds).unwrap();
        let (mask, filtered) = RowMask::new(&ds, Some(&query), None).unwrap();
        assert_eq!((mask.kept, filtered), (1, 2));
        assert!(mask.is_kept(0) && !mask.is_kept(1) && !mask.is_kept(2));
        let target = ExportTarget { schema: "public", table: "t", replace: false, srid: 4326 };
        assert!(validate_export(&ds, &target, Some(&mask)).is_ok());
        assert_eq!(geometry_column(&ds, Some(&mask)), ("Point", false));
    }

    #[test]
    fn field_types_are_written_as_types_that_read_back_the_same() {
        for (ty, column) in [
            (FieldType::Integer, "bigint"),
            (FieldType::Double, "double precision"),
            (FieldType::Text, "text"),
            (FieldType::Boolean, "boolean"),
            (FieldType::Date, "date"),
            (FieldType::DateTime, "timestamp with time zone"),
        ] {
            assert_eq!(column_type(ty), column);
        }
    }

    #[test]
    fn system_schemas_too_many_fields_and_non_finite_coordinates_are_refused() {
        let target = |schema, table| ExportTarget { schema, table, replace: false, srid: 4326 };
        let empty = Dataset::new("L", GeometryType::Point, Vec::new());
        for sys in ["pg_catalog", "pg_toast", "information_schema"] {
            let e = validate_export(&empty, &target(sys, "t"), None).unwrap_err().to_string();
            assert!(e.contains("schema of the database's own"), "{sys}: {e}");
        }
        let wide =
            Dataset::new("Wide", GeometryType::Point, (0..MAX_COLUMNS - 1).map(|i| Field::new(format!("f{i}"), FieldType::Text)).collect());
        let e = validate_export(&wide, &target("public", "t"), None).unwrap_err().to_string();
        assert!(e.contains("don't fit a PostgreSQL table"), "{e}");

        let mut bad = Dataset::new("Bad", GeometryType::Point, Vec::new());
        bad.push(Some(Geometry::Point(Coord::new(1.0, f64::NAN))), Vec::new());
        let e = validate_export(&bad, &target("public", "t"), None).unwrap_err().to_string();
        assert!(e.contains("coordinate that isn't a number"), "{e}");
    }

    /// A clock time in years 1 to 9999 can be a moment outside them in its field's zone (#5866).
    #[test]
    fn a_date_time_outside_the_years_read_in_utc_is_refused_before_the_export() {
        let target = ExportTarget { schema: "public", table: "t", replace: false, srid: 4326 };
        let check = |zone: Option<&str>, values: &[&str]| {
            let zone = zone.and_then(crate::Zone::find);
            let field = Field { zone, ..Field::new("seen", FieldType::DateTime) };
            let mut ds = Dataset::new("L", GeometryType::Point, vec![field]);
            for v in values {
                ds.push(None, vec![crate::Value::parse(v, FieldType::DateTime)]);
            }
            validate_export(&ds, &target, None)
        };

        let e = check(Some("America/Chicago"), &["2026-03-05T14:30:00", "9999-12-31T23:59:59"]).unwrap_err().to_string();
        for part in ["'seen'", "feature 2", "America/Chicago", "Nothing was exported"] {
            assert!(e.contains(part), "{part}: {e}");
        }
        assert!(check(Some("Asia/Tokyo"), &["0001-01-01T00:00:00"]).is_err());

        for (zone, value) in [
            (Some("Asia/Tokyo"), "9999-12-31T23:59:59"),
            (Some("America/Chicago"), "0001-01-01T00:00:00"),
            (Some("America/Chicago"), "9999-12-31T23:59:59Z"),
            (None, "9999-12-31T23:59:59"),
        ] {
            assert!(check(zone, &[value]).is_ok(), "{zone:?} {value}");
        }

        // A row the definition query leaves out isn't written, so it doesn't stop the export.
        let zone = crate::Zone::find("America/Chicago");
        let fields = vec![Field { zone, ..Field::new("seen", FieldType::DateTime) }, Field::new("keep", FieldType::Integer)];
        let mut ds = Dataset::new("L", GeometryType::Point, fields);
        ds.push(None, vec![crate::Value::parse("9999-12-31T23:59:59", FieldType::DateTime), crate::Value::Int(0)]);
        let query = crate::rows::Query::compile(Some("keep = 1"), &ds).unwrap();
        let (mask, _) = RowMask::new(&ds, Some(&query), None).unwrap();
        assert!(validate_export(&ds, &target, Some(&mask)).is_ok());
    }

    #[test]
    fn same_database_matches_equivalent_connection_spellings() {
        assert!(super::super::same_database("postgres:host=h dbname=gis user=u", "postgres:dbname=gis user=u host=h"));
        assert!(super::super::same_database("postgres:host=h dbname=gis user=u", "postgresql://u@h/gis"));
        assert!(super::super::same_database("postgres:host=H port=5432 dbname=gis", "postgres:host=h dbname=gis"));
        assert!(super::super::same_database("postgres:host=localhost dbname=gis", "postgres:host=127.0.0.1 dbname=gis"));
        assert!(super::super::same_database("postgres:host=h1,h2 dbname=gis", "postgres:host=h2 dbname=gis"));
        assert!(super::super::same_database("postgres:host=h user=alice", "postgres:host=h user=alice dbname=alice"));
        assert!(super::super::same_database("postgres:dbname=gis user=postgres", "postgres:dbname=gis user=gisadmin"));
        let default_host = std::env::var("PGHOST").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "localhost".into());
        assert!(super::super::same_database("postgres:dbname=gis", &format!("postgres:host={default_host} dbname=gis")));
        // Ambiguous endpoints on the same port and database (hostname vs IP, socket vs host) fail safe.
        assert!(super::super::same_database("postgres:host=db.example dbname=gis", "postgres:host=10.0.0.12 dbname=gis"));
        assert!(super::super::same_database("postgres:host=db.internal dbname=gis", "postgres:hostaddr=10.0.0.10 dbname=gis"));
        #[cfg(unix)]
        assert!(super::super::same_database("postgres:host=/custom/pg dbname=gis", "postgres:host=localhost dbname=gis"));
        // Distinct database name, port, IP addresses or hostnames are not the same database.
        assert!(!super::super::same_database("postgres:host=h dbname=gis", "postgres:host=h dbname=other"));
        assert!(!super::super::same_database("postgres:host=h port=5432 dbname=gis", "postgres:host=h port=5433 dbname=gis"));
        assert!(!super::super::same_database(
            "postgres:host=db.example port=5432 dbname=gis",
            "postgres:host=10.0.0.12 port=5433 dbname=gis"
        ));
        assert!(!super::super::same_database("postgres:host=10.0.0.10 dbname=gis", "postgres:host=10.0.0.11 dbname=gis"));
        assert!(!super::super::same_database("postgres:host=a dbname=gis", "postgres:host=b dbname=gis"));
    }

    /// The selected rows alone are kept, less those the query leaves out, which are the ones
    /// counted: a row neither selected nor kept isn't.
    #[test]
    fn row_mask_keeps_the_selected_rows_the_query_keeps() {
        let mut ds = Dataset::new("P", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        for n in 0..5 {
            ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(f64::from(n), 0.0))), vec![crate::Value::Int(n.into())]);
        }
        let ids: Vec<u64> = ds.features.rows().map(|r| r.id()).collect();
        let only: HashSet<u64> = [ids[1], ids[3], ids[4]].into();
        let kept = |mask: &RowMask| (0..5).filter(|&i| mask.is_kept(i)).collect::<Vec<_>>();
        let (mask, left_out) = RowMask::new(&ds, None, Some(&only)).unwrap();
        assert_eq!((kept(&mask), mask.kept, left_out), (vec![1, 3, 4], 3, 0));
        let (query, _) = crate::export::export_query(Some("n > 3"), &ds);
        let (mask, left_out) = RowMask::new(&ds, query.as_ref(), Some(&only)).unwrap();
        assert_eq!((kept(&mask), mask.kept, left_out), (vec![4], 1, 2));
        // What an export to a file refuses is refused here, so no table is replaced by an empty one.
        let refused = |query, ids: &HashSet<u64>, unread| kept_rows(&ds, Keep { query, ids: Some(ids), unread }).err().unwrap().to_string();
        assert!(refused(Some("n > 9"), &only, 0).contains("leaves out every selected feature"));
        let gone: HashSet<u64> = only.iter().copied().chain([u64::MAX]).collect();
        assert!(refused(None, &gone, 0).contains("no longer in the source"));
        assert!(refused(None, &gone, 3).contains("1 selected feature(s) could not be exported (3 feature(s)"));
        // Ids that repeat, as those of inherited tables may, don't stand for a feature that is gone,
        // nor is it known which of them was selected; those not selected are no matter.
        ds.features =
            [1, 1, 2, 5, 5].into_iter().map(|id| crate::Feature::new(id, None, vec![crate::Value::Int(0)])).collect::<Vec<_>>().into();
        for ids in [HashSet::from([1, 7]), HashSet::from([1]), HashSet::from([1, 2])] {
            for query in [None, Some("n > 9")] {
                let e = kept_rows(&ds, Keep { query, ids: Some(&ids), unread: 0 }).err().unwrap().to_string();
                assert!(e.contains("have the same id as a selected one"), "{ids:?}: {e}");
            }
        }
        let (mask, _) = kept_rows(&ds, Keep { query: None, ids: Some(&HashSet::from([2])), unread: 0 }).unwrap();
        assert_eq!(kept(&mask.unwrap()), [2]);
        // Without a selection a query may leave no row, as before.
        let (mask, report) = kept_rows(&ds, Some("n > 9").into()).unwrap();
        assert_eq!((mask.unwrap().kept, report.filtered), (0, 5));
    }
}
