//! Exports into an existing GeoPackage: one table added, or one of its feature or attribute
//! tables replaced, in a single transaction that leaves the file's other tables as they were.

use super::{FEATURE_METADATA, GpkgWritten, MAX_KEY_FIELDS, Redo, WGS84_WKT, create_table, err, fill, key_fields, plan, quote, register};
use crate::file_crs::FileCrs;
use crate::io::GpkgDropped;
use crate::{DataError, Field, GeometryType, Result};
use rusqlite::config::DbConfig;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use std::cell::Cell;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

/// Writes the features `feed` hands over as table `name` of the GeoPackage at `path` (see
/// [`super::write_features_in`]). A table of that name is refused, or, with `replace`, required:
/// a feature or attribute table, dropped first; nothing else in the file is touched. Every
/// change is one transaction, so a failed export leaves the file as it was.
pub(super) fn write_features(
    path: &Path,
    name: &str,
    geometry_type: GeometryType,
    fields: &[Field],
    crs: &FileCrs,
    replace: bool,
    pinned: Option<i64>,
    feed: &mut dyn FnMut(&mut dyn FnMut(&[crate::Feature]) -> Result<()>) -> Result<()>,
) -> Result<GpkgWritten> {
    let file = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    // Never made here: the file must exist, as checked before. It and the files SQLite keeps beside
    // it are checked again under the run's guard as they are opened (#4005).
    crate::open_guard::check_sqlite(path)?;
    super::refuse_super_journal(path)?;
    let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(err)?;
    // The file may be hostile: what it defines (triggers, views) may not call functions, nor write
    // to SQLite's own records.
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true).map_err(err)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false).map_err(err)?;
    // Nor may its triggers run when the export writes its GeoPackage records: one could change
    // other tables. The new table's own triggers are made after its rows are in.
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false).map_err(err)?;
    // Nor may its foreign keys turn the export's deletes (of a replaced table's GeoPackage
    // records) into deletes elsewhere; a table referring to the replaced one is refused instead.
    conn.execute_batch("PRAGMA foreign_keys = OFF").map_err(err)?;
    conn.busy_timeout(Duration::from_secs(5)).map_err(err)?;
    let (mut multi_points, mut mixed, mut keep_ids) = (None, false, true);
    let mut keys = key_fields(geometry_type, fields);
    // Each choice changes at most once; an export starting again rolls back what it wrote.
    for _ in 0..4 + MAX_KEY_FIELDS {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(err)?;
        check_geopackage(&tx, &file)?;
        // An attribute table has no spatial reference system.
        let srs_id = if geometry_type == GeometryType::None { 0 } else { srs_id(&tx, crs)? };
        // The dependent objects and declarations of a replaced table, when one is.
        let replaced = Cell::new(None);
        // The replaced table's `last_change`, which the new one's moves past.
        let replaced_stamp = Cell::new(None);
        let mut make = |multi, mixed, _: &[crate::Feature]| {
            let layout = plan(name, geometry_type, fields, keys.first().copied(), multi, mixed, srs_id);
            if let Some(t) = stamp(&tx, &layout.table)? {
                replaced_stamp.set(Some(t));
            }
            replaced.set(make_room(&tx, &file, &layout.table, replace)?);
            if layout.has_geom {
                tx.execute_batch(FEATURE_METADATA).map_err(err)?;
                let index = format!("rtree_{}_{}", layout.table, layout.geom);
                if let Some(kind) = object(&tx, &index)? {
                    return Err(DataError::Format(format!(
                        "{file} already has {} named {index}, which the table's spatial index needs; choose another table name",
                        with_article(&kind)
                    )));
                }
            }
            create_table(&tx, &layout)?;
            Ok(layout)
        };
        match fill(&tx, multi_points, mixed, keep_ids, &mut make, feed)? {
            Err(Redo::MultiPoints) => multi_points = Some(true),
            Err(Redo::Mixed) => mixed = true,
            Err(Redo::Renumber) => keep_ids = false,
            Err(Redo::OwnKey) => drop(keys.drain(..1)),
            Ok((layout, held)) => {
                register(&tx, &layout, &held, pinned, replaced_stamp.take().as_deref())?;
                let previous = replaced.take();
                let declaration_changes = previous.as_ref().map_or_else(Default::default, |previous| match &previous.declarations {
                    Some(before) => changed_declarations(&tx, &layout.table, before),
                    None => crate::io::DeclarationChanges::Unavailable,
                });
                // A cancel that came while it was written rolls it all back; the last look, as
                // committing writes the table, and a Cancel after it finds it written.
                crate::progress::check()?;
                tx.commit().map_err(err)?;
                let replace = previous.is_some();
                let (dependents, dropped) = previous.map(|p| (p.dependents, p.dropped)).unwrap_or_default();
                return Ok(GpkgWritten { table: layout.table, replaced: replace, dependents, declaration_changes, dropped });
            }
        }
    }
    Err(DataError::Format("GeoPackage: the export didn't settle on a table".into()))
}

/// The `last_change` the contents give `table`, as text, if it is listed.
fn stamp(conn: &Connection, table: &str) -> Result<Option<String>> {
    conn.query_row("SELECT CAST(last_change AS TEXT) FROM gpkg_contents WHERE lower(table_name) = lower(?1)", [table], |r| r.get(0))
        .optional()
        .map_err(err)
        .map(Option::flatten)
}

/// Refuses a database without a GeoPackage's contents and spatial reference systems, or marked
/// as another application's (an unmarked one, as older programs write, is taken).
fn check_geopackage(conn: &Connection, file: &str) -> Result<()> {
    // "GPKG", and GeoPackage 1.0's and 1.1's "GP10" and "GP11".
    let id: i64 = conn.query_row("PRAGMA application_id", [], |r| r.get(0)).map_err(err)?;
    if !matches!(id, 0 | 0x4750_4B47 | 0x4750_3130 | 0x4750_3131) {
        return Err(DataError::Format(format!("{file}: not a GeoPackage (its application id is {id:#010x})")));
    }
    for table in ["gpkg_contents", "gpkg_spatial_ref_sys"] {
        if object(conn, table)?.as_deref() != Some("table") {
            return Err(DataError::Format(format!("{file}: not a GeoPackage (it has no {table} table)")));
        }
    }
    Ok(())
}

/// What kind of SQLite object (`table`, `view`, `index`, `trigger`) is named `name`, without
/// regard to case as SQLite names are.
fn object(conn: &Connection, name: &str) -> Result<Option<String>> {
    conn.query_row("SELECT type FROM sqlite_master WHERE lower(name) = lower(?1) LIMIT 1", [name], |r| r.get(0)).optional().map_err(err)
}

/// The GeoPackage's id for `crs`: an entry it has for the EPSG code, or with the same definition
/// for a system without one; else one added, numbered by its EPSG code where that is free and
/// otherwise from 100000 up, as a new file's custom system is. An entry that gives a definition as
/// WKT2 too isn't taken for a system without a code: the two may differ, and readers go by that one.
fn srs_id(conn: &Connection, crs: &FileCrs) -> Result<i32> {
    let epsg = crs.epsg();
    let wkt = if epsg == 4326 { Some(WGS84_WKT.to_string()) } else { crs.wkt() };
    // The `gpkg_crs_wkt` extension's column, which readers go by, and which a file may want filled.
    // Looked up by the pragma, which a table named `pragma_table_info` can't stand in for.
    let mut st = conn.prepare("PRAGMA main.table_info(gpkg_spatial_ref_sys)").map_err(err)?;
    let named = |r: &rusqlite::Row<'_>| Ok(r.get_ref(1)?.as_bytes().is_ok_and(|name| name.eq_ignore_ascii_case(b"definition_12_063")));
    let wkt2 = st.query_map([], named).map_err(err)?.collect::<rusqlite::Result<Vec<_>>>().map_err(err)?.contains(&true);
    let found: Option<i64> = if epsg > 0 {
        conn.query_row(
            "SELECT srs_id FROM gpkg_spatial_ref_sys WHERE upper(organization) = 'EPSG' AND organization_coordsys_id = ?1 ORDER BY srs_id LIMIT 1",
            [i64::from(epsg)],
            |r| r.get(0),
        )
        .optional()
        .map_err(err)?
    } else {
        // A system without a WKT form is found by its name.
        let (sql, key) = match &wkt {
            Some(wkt) => ("SELECT srs_id FROM gpkg_spatial_ref_sys WHERE definition = ?1 ORDER BY srs_id LIMIT 1", wkt.clone()),
            None => (
                "SELECT srs_id FROM gpkg_spatial_ref_sys WHERE srs_name = ?1 AND definition = 'undefined' AND srs_id >= 100000 ORDER BY srs_id LIMIT 1",
                crs.label(),
            ),
        };
        let alone = if wkt2 { "coalesce(definition_12_063, '') IN ('', 'undefined') AND " } else { "" };
        conn.query_row(&sql.replacen("WHERE ", &format!("WHERE {alone}"), 1), [key], |r| r.get(0)).optional().map_err(err)?
    };
    let id = match found {
        Some(id) => id,
        None => {
            let preferred = if epsg > 0 { i64::from(epsg) } else { 100_000 };
            let taken: bool = conn
                .query_row("SELECT EXISTS (SELECT 1 FROM gpkg_spatial_ref_sys WHERE srs_id = ?1)", [preferred], |r| r.get(0))
                .map_err(err)?;
            let id = if taken {
                conn.query_row("SELECT max(100000, max(srs_id) + 1) FROM gpkg_spatial_ref_sys", [], |r| r.get(0)).map_err(err)?
            } else {
                preferred
            };
            let (org, code) = if epsg > 0 { ("EPSG", i64::from(epsg)) } else { ("NONE", id) };
            let (column, undefined) = if wkt2 { (", definition_12_063", ", 'undefined'") } else { ("", "") };
            conn.execute(
                &format!(
                    "INSERT INTO gpkg_spatial_ref_sys (srs_name, srs_id, organization, organization_coordsys_id, definition, description{column})
                    VALUES (?1, ?2, ?3, ?4, ?5, ''{undefined})"
                ),
                rusqlite::params![crs.label(), id, org, code, wkt.as_deref().unwrap_or("undefined")],
            )
            .map_err(err)?;
            id
        }
    };
    i32::try_from(id).map_err(|_| DataError::Format(format!("GeoPackage: spatial reference system id {id} is out of range")))
}

#[derive(Default)]
struct Declarations {
    columns: Vec<(String, String)>,
    unresolved: usize,
}

struct ReplacedTable {
    dependents: Vec<String>,
    declarations: Option<Declarations>,
    dropped: GpkgDropped,
}

/// Clears the way for table `table`: nothing of that name, or (with `replace`, which needs one) a
/// feature or attribute table of it, dropped with its spatial index and its GeoPackage records.
/// Returns the declarations and dependent views and triggers of a replaced table, and what went
/// with it. Anything else of the name is refused.
fn make_room(conn: &Connection, file: &str, table: &str, replace: bool) -> Result<Option<ReplacedTable>> {
    let registered: Option<(String, String)> = conn
        .query_row("SELECT table_name, data_type FROM gpkg_contents WHERE lower(table_name) = lower(?1)", [table], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()
        .map_err(err)?;
    let kind = object(conn, table)?;
    match (kind.as_deref(), registered) {
        // Replacing a table not there is most likely a misspelt name: the stale table would stay.
        (None, None) if replace => {
            Err(DataError::Format(format!("{file} has no table {table} to replace; check the name, or add the layer as a new table")))
        }
        (None, None) => Ok(None),
        (None, Some((old, _))) => {
            Err(DataError::Format(format!("{file} lists a table {old} in its contents that it doesn't have; choose another table name")))
        }
        (Some("table"), Some((old, data_type))) if matches!(data_type.as_str(), "features" | "attributes") => {
            if !replace {
                return Err(DataError::Format(format!(
                    "{file} already has a table {old}: choose another table name, or replace that table"
                )));
            }
            let children = referencing(conn, &old)?;
            if !children.is_empty() {
                return Err(DataError::Format(format!(
                    "{file}: {} refer to {old} by foreign key, whose rows a replaced table would delete or break; choose another table name",
                    children.join(", ")
                )));
            }
            if related(conn, &old)? {
                return Err(DataError::Format(format!(
                    "{file}: {old} is in a related-tables relation, whose links a replaced table would break; choose another table name"
                )));
            }
            let dependents = dependents(conn, &old)?;
            let old_declarations = declarations(conn, &old);
            let dropped = drop_table(conn, &old)?;
            Ok(Some(ReplacedTable { dependents, declarations: old_declarations, dropped }))
        }
        (_, Some((old, data_type))) => Err(DataError::Format(format!(
            "{file}: {old} is a {data_type} table, which an export doesn't replace; choose another table name"
        ))),
        (Some(kind), None) => Err(DataError::Format(format!(
            "{file} already has {} named {table}, which an export doesn't replace; choose another table name",
            with_article(kind)
        ))),
    }
}

/// Reads declarations, including sizes such as `TEXT(10)`, independently of one another.
fn declarations(conn: &Connection, table: &str) -> Option<Declarations> {
    use rusqlite::types::ValueRef;
    let mut st = conn.prepare(&format!("PRAGMA main.table_xinfo({})", quote(table))).ok()?;
    let mut rows = st.query([]).ok()?;
    let mut out = Declarations::default();
    while let Some(row) = rows.next().ok()? {
        match (row.get_ref(1).ok()?, row.get_ref(2).ok()?) {
            (ValueRef::Text(name), ValueRef::Text(ty)) => match (std::str::from_utf8(name), std::str::from_utf8(ty)) {
                (Ok(name), Ok(ty)) => out.columns.push((name.to_owned(), ty.to_owned())),
                _ => out.unresolved += 1,
            },
            _ => out.unresolved += 1,
        }
    }
    Some(out)
}

/// Compares same-named columns in the replacement, ignoring case as SQLite does.
fn changed_declarations(conn: &Connection, table: &str, before: &Declarations) -> crate::io::DeclarationChanges {
    use crate::io::DeclarationChanges;
    let Some(after) = declarations(conn, table) else { return DeclarationChanges::Unavailable };
    let by_name: HashMap<_, _> = before.columns.iter().map(|(name, ty)| (name.to_ascii_lowercase(), ty)).collect();
    let changed = after
        .columns
        .into_iter()
        .filter(|(name, ty)| by_name.get(&name.to_ascii_lowercase()).is_some_and(|old| !old.eq_ignore_ascii_case(ty)))
        .map(|(name, _)| name)
        .collect();
    DeclarationChanges::compared(changed, before.unresolved + after.unresolved)
}

/// The other tables with a foreign key to `table`. Dropping it would delete or empty their rows
/// (SQLite enforces foreign keys here), or leave them pointing at rows that aren't the same.
fn referencing(conn: &Connection, table: &str) -> Result<Vec<String>> {
    let mut st = conn
        .prepare(
            "SELECT DISTINCT m.name FROM sqlite_master m, pragma_foreign_key_list(m.name) f
                WHERE m.type = 'table' AND lower(m.name) != lower(?1) AND lower(f.\"table\") = lower(?1) ORDER BY m.name",
        )
        .map_err(err)?;
    let names = st.query_map([table], |r| r.get::<_, String>(0)).map_err(err)?;
    names.collect::<rusqlite::Result<Vec<_>>>().map_err(err)
}

/// Whether the GeoPackage's related-tables extension names `table` as a base, related or mapping
/// table: its rows are linked by id, which a new table's rows don't keep.
fn related(conn: &Connection, table: &str) -> Result<bool> {
    if object(conn, "gpkgext_relations")?.as_deref() != Some("table") {
        return Ok(false);
    }
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM gpkgext_relations WHERE lower(?1) IN
            (lower(base_table_name), lower(related_table_name), lower(mapping_table_name)))",
        [table],
        |r| r.get(0),
    )
    .map_err(err)
}

/// The views, and triggers on other tables, whose SQL mentions `table` (by a case-blind search,
/// so a longer name containing it counts too), by name. Another table's own spatial index
/// triggers (`rtree_<other>_…` on `<other>`) touch only that table and its index, so they're left
/// out: replacing `parcels` doesn't name `parcels_2`'s.
fn dependents(conn: &Connection, table: &str) -> Result<Vec<String>> {
    let mut st = conn
        .prepare(
            "SELECT name FROM sqlite_master WHERE type IN ('view', 'trigger') AND lower(tbl_name) != lower(?1)
                AND instr(lower(sql), lower(?1)) > 0
                AND NOT (type = 'trigger' AND lower(substr(name, 1, length(tbl_name) + 7)) = 'rtree_' || lower(tbl_name) || '_')
                ORDER BY name",
        )
        .map_err(err)?;
    let names = st.query_map([table], |r| r.get::<_, String>(0)).map_err(err)?;
    names.collect::<rusqlite::Result<Vec<_>>>().map_err(err)
}

/// An SQLite object's kind with its article: "an index", "a view".
fn with_article(kind: &str) -> String {
    if kind.starts_with(['a', 'e', 'i', 'o', 'u']) { format!("an {kind}") } else { format!("a {kind}") }
}

/// Drops feature or attribute table `table`, its spatial indexes, and its rows in the GeoPackage
/// tables that describe it (the optional ones where the file has them). A table named as its
/// spatial index that isn't an R-tree is left, and the new table's index then refused. Returns
/// what the new table is made without.
fn drop_table(conn: &Connection, table: &str) -> Result<GpkgDropped> {
    let count = |sql: &str| conn.query_row(sql, [table], |r| r.get::<_, i64>(0)).map(|n| usize::try_from(n).unwrap_or(0)).map_err(err);
    // A file whose records lack a column has none of what it holds. Direct PRAGMA avoids
    // shadowing by a sibling table named `pragma_table_info`.
    let count_in = |records: &str, column: &str, sql: &str| {
        let mut st = conn.prepare(&format!("PRAGMA main.table_info({})", quote(records))).map_err(err)?;
        let mut rows = st.query([]).map_err(err)?;
        let mut there = false;
        while let Some(row) = rows.next().map_err(err)? {
            if matches!(
                row.get_ref(1).map_err(err)?,
                rusqlite::types::ValueRef::Text(name) if name.eq_ignore_ascii_case(column.as_bytes())
            ) {
                there = true;
                break;
            }
        }
        drop(rows);
        drop(st);
        if there { count(sql) } else { Ok(0) }
    };
    let described = count_in(
        "gpkg_contents",
        "description",
        "SELECT count(*) FROM gpkg_contents WHERE lower(table_name) = lower(?1) AND description != ''",
    )?;
    // A title that is the table's name, or its numbered form (`<table>_2`, ...), is what `register` gives it.
    let titled = count_in(
        "gpkg_contents",
        "identifier",
        "SELECT count(*) FROM gpkg_contents WHERE lower(table_name) = lower(?1) AND identifier != ''
            AND lower(identifier) != lower(table_name)
            AND NOT (lower(substr(identifier, 1, length(table_name) + 1)) = lower(table_name) || '_'
                AND substr(identifier, length(table_name) + 2) GLOB '[1-9]*'
                AND substr(identifier, length(table_name) + 2) NOT GLOB '*[^0-9]*'
                AND substr(identifier, length(table_name) + 2) != '1')",
    )?;
    let mut dropped = GpkgDropped {
        indexes: count("SELECT count(*) FROM sqlite_master WHERE type = 'index' AND lower(tbl_name) = lower(?1)")?,
        // Not those that keep GDAL's feature count; the spatial index's are taken off below.
        triggers: count(
            "SELECT count(*) FROM sqlite_master WHERE type = 'trigger' AND lower(tbl_name) = lower(?1)
                AND lower(name) NOT IN ('trigger_insert_feature_count_' || lower(tbl_name), 'trigger_delete_feature_count_' || lower(tbl_name))",
        )?,
        descriptions: described + titled,
        ..GpkgDropped::default()
    };
    // The spatial index is made again, and a geometry type's record describes the old rows.
    let remade_extensions = count_in(
        "gpkg_extensions",
        "extension_name",
        "SELECT count(*) FROM gpkg_extensions WHERE lower(table_name) = lower(?1)
            AND (lower(extension_name) = 'gpkg_rtree_index' OR substr(lower(extension_name), 1, 10) = 'gpkg_geom_')",
    )?;
    let has = |t: &str| object(conn, t).map(|k| k.as_deref() == Some("table"));
    let mut sql = String::new();
    if has("gpkg_geometry_columns")? {
        let mut st = conn.prepare("SELECT column_name FROM gpkg_geometry_columns WHERE lower(table_name) = lower(?1)").map_err(err)?;
        let columns = st.query_map([table], |r| r.get::<_, String>(0)).map_err(err)?.collect::<rusqlite::Result<Vec<_>>>().map_err(err)?;
        for c in columns {
            let index = format!("rtree_{table}_{c}");
            // The triggers GeoPackage 1.0 to 1.4 keep it with, not another of a like name.
            let kept_by: usize = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type = 'trigger' AND lower(tbl_name) = lower(?1)
                        AND lower(substr(name, 1, length(?2) + 1)) = lower(?2) || '_'
                        AND lower(substr(name, length(?2) + 2)) IN
                            ('insert', 'delete', 'update1', 'update2', 'update3', 'update4', 'update5', 'update6', 'update7')",
                    [table, &index],
                    |r| r.get::<_, i64>(0),
                )
                .map(|n| usize::try_from(n).unwrap_or(0))
                .map_err(err)?;
            dropped.triggers = dropped.triggers.saturating_sub(kept_by);
            let rtree: bool = conn
                .query_row(
                    // Its declaration without spaces, line breaks and quotes of any kind, so `USING "rtree" (`
                    // counts and `USING rtree_i32(` doesn't.
                    "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND lower(name) = lower(?1)
                        AND replace(replace(replace(replace(replace(replace(replace(replace(lower(sql), ' ', ''), char(9), ''), char(10), ''), char(13), ''), '\"', ''), '`', ''), '[', ''), ']', '')
                            LIKE 'createvirtualtable%usingrtree(%')",
                    [&index],
                    |r| r.get(0),
                )
                .map_err(err)?;
            if rtree {
                sql.push_str(&format!("DROP TABLE {};", quote(&index)));
            }
        }
    }
    sql.push_str(&format!("DROP TABLE {};", quote(table)));
    conn.execute_batch(&sql).map_err(err)?;
    // `gpkg_ogr_contents` is the feature count GDAL keeps, which would otherwise outlive the table.
    for records in
        ["gpkg_geometry_columns", "gpkg_extensions", "gpkg_data_columns", "gpkg_metadata_reference", "gpkg_ogr_contents", "gpkg_contents"]
    {
        if has(records)? {
            let n = conn.execute(&format!("DELETE FROM {records} WHERE lower(table_name) = lower(?1)"), [table]).map_err(err)?;
            match records {
                "gpkg_data_columns" => dropped.descriptions += n,
                "gpkg_metadata_reference" => dropped.metadata_links = n,
                "gpkg_extensions" => dropped.extensions = n.saturating_sub(remade_extensions),
                _ => {}
            }
        }
    }
    Ok(dropped)
}
