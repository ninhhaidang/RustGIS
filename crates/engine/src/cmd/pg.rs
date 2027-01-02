//! PostGIS: connect to a PostgreSQL database with PostGIS, list its tables and add them as layers
//! that can be edited (desktop only). Home › Add Data › Database… (Load for editing) and
//! Edit › Manage Edits run these.
//!
//! The connection is the session's (`Session::postgis`), never the project's, and never with its
//! password, which is remembered for the session only. A table added with `pg.addLayer` is loaded
//! whole, its feature ids its integer primary key, and the layer keeps each row's version
//! (`xmin`) as read, so saving can tell a row someone else changed since from one to overwrite.
//!
//! `pg.saveEdits` writes what changed in such a layer back to its table in one transaction, and
//! saves nothing when a row changed or deleted there was changed or deleted by someone else
//! since, or a new row's key is taken. `pg.discardEdits` loads the rows again as they are now.
//!
//! `pg.exportLayer` writes a layer to a table that doesn't exist yet, in one transaction, on a
//! thread of its own in the desktop app (an export, with progress and Cancel). It leaves the
//! layers as they are; `pg.addLayer` loads the new table.

use serde_json::Value;
#[cfg(not(target_arch = "wasm32"))]
use serde_json::json;

use super::exports::Work;
#[cfg(not(target_arch = "wasm32"))]
use super::{f, ps};
use crate::{CmdResult, CommandSpec as C, Session};

/// Why a command needs a connection first.
pub(crate) const NOT_CONNECTED: &str = "connect to a PostGIS database first (Home › Add Data › Database…, Load for editing)";

/// Why `pg.exportLayer` needs a connection first.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const NOT_CONNECTED_TO_EXPORT: &str = "connect to a PostGIS database first with pg.connect (or Home › Add Data › Database…)";

/// Why `pg.exportLayer` isn't there in the browser.
const EXPORT_DESKTOP_ONLY: &str = "PostGIS databases are edited in the desktop app";

/// `sslmode`s a connection may name, as libpq's.
#[cfg(not(target_arch = "wasm32"))]
const SSL_MODES: &[&str] = &["disable", "allow", "prefer", "require", "verify-ca", "verify-full"];

/// The most tables `pg.tables` lists.
#[cfg(not(target_arch = "wasm32"))]
const MAX_LISTED: usize = 5_000;

/// Keeps database writes reserved and declares network and credential-file reach for live checks.
pub fn commands() -> Vec<C> {
    vec![
        C::new("pg.connect", "Connect PostGIS", "Home › Add › Add Data", connect).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved).with(crate::policy::Effect::Network).with(crate::policy::Effect::Files)).view().params(
            r#"{"connection"?: "host=… port=… dbname=… user=…, or a postgresql:// address (instead of the parts below)", "host"?: string, "port"?: number, "database"?: string, "user"?: string, "password"?: "kept for this session only, never saved", "sslmode"?: "disable"|"prefer"|"require"|"verify-ca"|"verify-full"}"#,
        ),
        C::new("pg.disconnect", "Disconnect PostGIS", "Home › Add › Add Data", disconnect).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved)).view().when(need_connection),
        C::new("pg.status", "PostGIS Connection", "Home › Add › Add Data", status).roles(&[]).effects(crate::policy::Effects::NONE).view(),
        C::new("pg.tables", "List PostGIS Tables", "Home › Add › Add Data", tables).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network).with(crate::policy::Effect::Files)).view().when(need_connection).params(r#"{"schema"?: string}"#),
        C::new("pg.pendingEdits", "PostGIS Edits", "Edit › Manage Edits", pending_edits).roles(&[]).effects(crate::policy::Effects::NONE).view().params(r#"{"layer"?: "a layer added with pg.addLayer (default: the active one)"}"#),
        C::new("pg.saveEdits", "Save to PostGIS", "Edit › Manage Edits", save_edits).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved).with(crate::policy::Effect::Network).with(crate::policy::Effect::Files))
            .params(r#"{"layer"?: "a layer added with pg.addLayer (default: the active one)"}"#),
        C::new("pg.exportLayer", "Export to PostGIS", "Publish › Output", |s, p| super::exports::write_here(s, p, "pg.exportLayer"))
            .inputs(super::whole::read_inputs)
            .roles(&[])
            .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved).with(crate::policy::Effect::Network).with(crate::policy::Effect::Files))
            .export("Export to PostGIS", export_work)
            .view()
            .when(super::need_layer)
            .params(
                r#"{"layer"?: "name|id (default: the active layer)", "table": "the new table's name (the schema goes in schema)", "schema"?: "default: public", "replace"?: "true to drop a table of that name that holds a geometry column and write the layer in its place (default: a name already taken is refused)", "selectedOnly"?: "true to write only the selected features (default: false)"} Writes the layer's features, after its definition query, to a new table of the database pg.connect connected to, in one transaction: an integer primary key id, the layer's fields with PostgreSQL types, a geometry column geom of the layer's type and SRID, and a GiST index. A field name PostgreSQL can't take as it is (capitals, a reserved word, more than 63 bytes) is changed, and the notice lists each change. Nothing is created when it fails or is cancelled before commit; if the connection drops during commit, check the table. pg.addLayer loads the new table"#,
            ),
        C::new("pg.discardEdits", "Discard PostGIS Edits", "Edit › Manage Edits", discard_edits).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network).with(crate::policy::Effect::Files))
            .params(r#"{"layer"?: "a layer added with pg.addLayer (default: the active one)"}"#),
        C::new("pg.addLayer", "Add PostGIS Layer", "Home › Add › Add Data", add_layer).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network).with(crate::policy::Effect::Files)).when(need_connection).params(
            r#"{"table": "table, schema.table, or table:column for one of several geometry columns", "where"?: "an SQL condition on the table's columns", "limit"?: "the most rows of each layer (default and most: 100000)", "name"?: string, "crs"?: "EPSG:… of a geometry that doesn't say"}"#,
        ),
    ]
}

pub(crate) fn need_connection(s: &Session) -> Option<&'static str> {
    s.postgis.is_none().then_some(NOT_CONNECTED)
}

/// The layer `p` names (or the active one), which must have been added from PostGIS: its id,
/// name and table.
fn postgis_layer(s: &Session, p: &Value) -> Result<(u32, String, rustgis_map::source::PostgisEdit), String> {
    let id = s.layer_id(p)?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    let edit = l
        .postgis
        .clone()
        .ok_or_else(|| format!("{}: not a PostGIS layer loaded for editing (Home › Add Data › Database…, Load for editing)", l.name))?;
    Ok((id, l.name.clone(), edit))
}

fn pending_edits(s: &mut Session, p: &Value) -> CmdResult {
    let (id, name, edit) = postgis_layer(s, p)?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    let c = edit.versions.changes(l.dataset.features.rows());
    Ok(serde_json::json!({
        "layer": name,
        "table": edit.origin.table,
        "inserts": c.inserts.len(),
        "updates": c.updates.len(),
        "deletes": c.deletes.len(),
        "writable": edit.writable,
    }))
}

/// `pg.saveEdits`: writes a layer's pending edits to its PostGIS table in one transaction, and
/// says what the table didn't keep: fields without a column, offsets its date-time columns drop.
fn save_edits(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, p);
        Err("PostGIS databases are edited in the desktop app".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use rustgis_data::source::{duckdb::Database, postgis};
        let (id, name, edit) = postgis_layer(s, p)?;
        let l = s.map().layer(id).ok_or("no such layer")?;
        let changes = edit.versions.changes(l.dataset.features.rows());
        let fields = l.dataset.fields.clone();
        if changes.is_empty() {
            s.notify(format!("{name}: no edits to save"), false);
            return Ok(json!({"saved": false, "inserted": 0, "updated": 0, "deleted": 0}));
        }
        let table = edit.origin.table.clone();
        // Undone past a save: the database holds those edits already, and its new rows would be
        // inserted again.
        if s.saved_over.iter().any(|v| v.shares(&edit.versions)) {
            return Err(format!(
                "{name}: the layer is back before an edit saved to {table} (undone), so nothing was saved. Discard Edits loads the rows as they are now"
            ));
        }
        if !edit.writable {
            return Err(format!("{name}: the database's user can't insert, update or delete the rows of {table}"));
        }
        let Database::Postgres(dsn) = Database::parse(&edit.origin.database) else {
            return Err(format!("{name}: not a PostgreSQL connection"));
        };
        let label = Database::Postgres(dsn.clone()).short();
        let err = |e: rustgis_data::DataError| e.with_context(&label);
        // The user's own credentials (PGPASSWORD, the password file) go only to the database
        // they connected to this session, never to one a project file names.
        let ask = s.postgis.as_deref() == Some(dsn.as_str());
        let conn = postgis::connect_writable(&dsn, ask)
            .map_err(|e| format!("{} (connect again: Home › Add Data › Database…, Load for editing)", e.with_context(&label)))?;
        let t = postgis::find_table(&conn, &table).map_err(err)?;
        let src = postgis::PostgisSource::open_for_editing(std::sync::Arc::clone(&conn), t, edit.origin.family, edit.origin.crs.as_deref())
            .map_err(err)?;
        let rows = changes.insert_rows.clone();
        let edits = rustgis_data::source::edits::Edits { updates: changes.updates, deletes: changes.deletes, inserts: changes.inserts };
        // In the system the layer holds its geometry in: the table's own, longitude/latitude for
        // a layer a project saved before RustGIS kept a table's own coordinates, or another (the
        // column given another SRID since), converted straight to the table's.
        // Its heights are converted too where the two say they are in different systems.
        let held = rustgis_data::source::edits::HeldIn::of(&s.map().layer(id).ok_or("no such layer")?.dataset);
        // Runs synchronously on the UI thread with the rest of `pg.saveEdits` (matching
        // `gpkg.saveEdits`) so the layer features, `PostgisEdit` baseline, and `saved_over` state
        // update atomically inside `Session`; moving database edit saves off the UI thread is
        // separate work.
        let mut saved = match src.save(&edits, &fields, held).map_err(err)? {
            Ok(saved) => saved,
            Err(conflicts) => {
                let mut said: Vec<String> = conflicts.iter().take(20).map(ToString::to_string).collect();
                if conflicts.len() > 20 {
                    said.push(format!("{} more", conflicts.len() - 20));
                }
                return Err(format!(
                    "{name}: nothing was saved to {table}, {} conflicts: {}. Discard Edits loads the rows as they are now",
                    conflicts.len(),
                    said.join("; ")
                ));
            }
        };
        // Saved: from here on nothing fails, so the layer matches the database. New features
        // take the keys they were saved with.
        let key_field = fields.iter().position(|f| f.name == edit.key);
        let versions: std::collections::HashMap<u64, i64> = saved.versions.iter().copied().collect();
        let mut changed = 0usize;
        let mut drops = rustgis_data::ZmDrops::default();
        if let Some(l) = s.map_mut().layer_mut(id) {
            use rustgis_data::source::edits::SavedRow;
            let needs_updated = saved.moments.iter().any(|(r, ..)| matches!(r, SavedRow::Updated(_)))
                || saved.read_back.keys().any(|r| matches!(r, SavedRow::Updated(_)));
            let updated: std::collections::HashMap<u64, usize> = if needs_updated {
                // The first row of an id is the loaded one, as `Versions::changes` tells them apart.
                let mut wanted: std::collections::HashSet<u64> = saved
                    .moments
                    .iter()
                    .filter_map(|(r, ..)| if let SavedRow::Updated(id) = r { Some(*id) } else { None })
                    .chain(saved.read_back.keys().filter_map(|r| if let SavedRow::Updated(id) = r { Some(*id) } else { None }))
                    .collect();
                l.dataset.features.rows().enumerate().filter(|(_, f)| wanted.remove(&f.id())).map(|(row, f)| (f.id(), row)).collect()
            } else {
                std::collections::HashMap::new()
            };
            let row_index = |saved_row: SavedRow| match saved_row {
                SavedRow::Updated(id) => updated.get(&id).copied(),
                SavedRow::Inserted(n) => rows.get(n).copied(),
            };
            for &(saved_row, field, moment) in &saved.moments {
                if let Some(row) = row_index(saved_row) {
                    l.dataset.features.set_value(row, field, rustgis_data::Value::DateTime(moment));
                }
            }
            for (row, (_, key)) in rows.iter().zip(&saved.inserted) {
                if l.dataset.features.set_id(*row, *key).is_some()
                    && let Some(i) = key_field
                {
                    l.dataset.features.set_value(*row, i, rustgis_data::Value::Int(key.cast_signed()));
                }
            }
            let mut shapes = Vec::new();
            for (saved_row, change) in saved.read_back.drain() {
                let Some(i) = row_index(saved_row) else { continue };
                let mut different = change.shape.is_some();
                if let Some(shape) = change.shape {
                    shapes.push((i, shape));
                }
                for (field, value) in change.values {
                    // The moments taken back above already have their own notices.
                    if !rustgis_data::source::edits::same_value(l.dataset.features.value(i, field), value.view()) {
                        l.dataset.features.set_value(i, field, value);
                        different = true;
                    }
                }
                changed += usize::from(different);
            }
            if !shapes.is_empty() {
                // Read back in no order: in the rows' order, each piece of storage is built again once.
                shapes.sort_unstable_by_key(|(row, _)| *row);
                l.dataset.features.set_shapes(shapes, &mut drops);
                l.touch_geometry();
            }
            let baseline = rustgis_map::source::versions_of(l.dataset.features.rows(), &edit.versions, &versions);
            if let Some(pg) = l.postgis.as_mut() {
                pg.versions = baseline;
            }
        }
        // The versions saved over, while an undo step can bring them back.
        s.saved_over.retain(rustgis_map::source::Versions::held_elsewhere);
        s.saved_over.push(edit.versions);
        s.database_saves.push(name.clone());
        let written = s.notice_mark();
        s.notify(
            format!("{name}: saved to {table}: {} new, {} changed, {} deleted", saved.inserted.len(), saved.updated, saved.deleted),
            false,
        );
        // One notice for what the database did to the rows saved: only one of the last two is above 0.
        let mut database = Vec::new();
        if changed > 0 {
            database.push(format!("{table} stored different values for {changed} feature(s). The layer now shows the saved values"));
        }
        if saved.changed_unread > 0 {
            database.push(format!(
                "{} saved feature(s) couldn't be read back from {table} after the save was committed, and may have been changed or deleted there. {LOAD_AGAIN}",
                saved.changed_unread
            ));
        }
        if saved.unchecked > 0 {
            database.push(format!(
                "the edits were saved to {table}, but {} feature(s) couldn't be checked for changes it made as the save was committed. {LOAD_AGAIN}",
                saved.unchecked
            ));
        }
        if !database.is_empty() {
            s.say(rustgis_data::loss::Note::loss(
                rustgis_data::loss::LossCode::ChangedDatabase,
                format!("{name}: {}", database.join("; ")),
            ));
        }
        if let Some(note) = drops.note(&super::saved_target(&name, &table)) {
            s.say(note);
        }
        for note in std::mem::take(&mut saved.read_notes) {
            s.say(note.prefixed(&super::saved_target(&name, &table)));
        }
        if !saved.skipped_fields.is_empty() {
            // Their values aren't in the table: lost from the save, as a GeoPackage save says.
            s.say(rustgis_data::loss::Note::loss(
                rustgis_data::loss::LossCode::DroppedValue,
                format!("{name}: {table} has no column for {}, so it wasn't saved", saved.skipped_fields.join(", ")),
            ));
        }
        if let Some(note) = super::saved_zm_note(saved.zm_left_out, saved.zm_held, &super::saved_target(&name, &table)) {
            s.say(note);
        }
        if saved.zm_kept > 0 {
            s.notify(
                format!(
                    "{}: {} feature(s) without heights or measures here have some in the table, which were kept: Discard Edits loads them",
                    super::saved_target(&name, &table),
                    saved.zm_kept
                ),
                false,
            );
        }
        for note in postgis::saved_dates_notes(&fields, &saved, &super::saved_target(&name, &table)) {
            s.say(note);
        }
        // The last says which were taken as UTC: a zone set on their field settles it.
        let taken = saved.assumed_utc.iter().zip(&fields).find(|(n, f)| **n > 0 && f.ty == rustgis_data::FieldType::DateTime);
        if let Some((_, field)) = taken {
            s.offer_time_zone(id, &field.name);
        }
        s.retain_written_notices(written);
        Ok(json!({
            "saved": true,
            "inserted": saved.inserted.len(),
            "updated": saved.updated,
            "deleted": saved.deleted,
            "unchanged": saved.unchanged,
            "keys": saved.inserted.iter().map(|(_, k)| k.cast_signed()).collect::<Vec<_>>(),
            "skippedFields": saved.skipped_fields,
        }))
    }
}

/// What to do about rows saved but not read back since.
#[cfg(not(target_arch = "wasm32"))]
const LOAD_AGAIN: &str = "Editing them again gives a conflict until Discard Edits loads the rows as they are now";

/// The system of a layer of `src`'s table: that of its SRID, unless it is longitude/latitude.
#[cfg(not(target_arch = "wasm32"))]
fn table_crs(src: &rustgis_data::source::postgis::PostgisSource) -> Option<rustgis_data::raster::Crs> {
    u32::try_from(src.srid()).ok().filter(|&c| c != 0 && c != 4326).and_then(rustgis_data::raster::Crs::from_epsg)
}

/// Whether two field lists have the same column names and types in the same order.
#[cfg(not(target_arch = "wasm32"))]
fn same_schema(was: &[rustgis_data::Field], now: &[rustgis_data::Field]) -> bool {
    was.len() == now.len() && was.iter().zip(now).all(|(a, b)| a.name == b.name && a.ty == b.ty)
}

/// Notices for label settings and filters on `layer` that no longer read after its schema changed
/// from `old_fields` to `layer.dataset.fields` (each prefixed with `layer.name`). Returns nothing
/// when the schema is unchanged, and never mutates the layer or fails the reload.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn schema_change_notes(
    layer: &rustgis_map::Layer,
    old_fields: &[rustgis_data::Field],
    partial: bool,
) -> Vec<rustgis_data::loss::Note> {
    use rustgis_data::loss::{LossCode, Note};
    if same_schema(old_fields, &layer.dataset.fields) {
        return Vec::new();
    }
    let mut notes = Vec::new();
    let label_losses = super::service::group::reloaded_label_losses(layer, Some(old_fields), partial, &[]);
    if label_losses.lost_by > 0 {
        notes.push(Note::plain(format!(
            "{} label expression(s) don't read against the reloaded fields and are kept but left out when drawing",
            label_losses.lost_by
        )));
    }
    if layer.labels.enabled {
        let missing_fields = layer
            .labels
            .in_order()
            .filter(|c| {
                !c.field.is_empty()
                    && layer.dataset.field_index(&c.field).is_none()
                    && !rustgis_map::symbology::labels_by_text(c, &layer.dataset)
            })
            .count();
        if missing_fields > 0 {
            notes.push(Note::plain(format!(
                "{missing_fields} label class(es) label a field the layer doesn't have now, so their labels aren't drawn until the fields return"
            )));
        }
        let unread_label_filters = layer
            .labels
            .in_order()
            .filter(|c| {
                c.where_.as_deref().is_some_and(|w| !w.trim().is_empty() && rustgis_data::query::parse_fields(w, &layer.dataset).is_err())
            })
            .count();
        if unread_label_filters > 0 {
            notes.push(Note::plain(format!(
                "{unread_label_filters} label class(es) have a filter that doesn't read on the reloaded fields, so those classes label no features until it does"
            )));
        }
        if label_losses.callout_lines > 0 {
            notes.push(Note::loss(
                LossCode::DroppedCalloutLine,
                format!(
                    "{} label class(es) have callout lines that start at fields the layer doesn't give now, so their labels are drawn without a line until the fields return",
                    label_losses.callout_lines
                ),
            ));
        }
        if label_losses.priorities > 0 {
            notes.push(Note::loss(
                LossCode::DroppedLabelPriority,
                format!(
                    "the priority of {} label class(es) doesn't read on the reloaded fields, or gives no number, so their labels are placed as without one until it does",
                    label_losses.priorities
                ),
            ));
        }
        if label_losses.priorities_unchecked > 0 {
            notes.push(Note::plain(format!(
                "the priority of {} label class(es) gives no number for the features read to check it, so it may rank none; a layer this large isn't read whole for this",
                label_losses.priorities_unchecked
            )));
        }
        if label_losses.priorities_turned_text > 0 {
            notes.push(Note::plain(format!(
                "{} label class(es) have a priority by a field that holds text now, so labels whose text is no number may lose their rank; give a numeric field or an expression of one",
                label_losses.priorities_turned_text
            )));
        }
    }
    if let Err(e) = rustgis_data::rows::Query::compile(layer.definition_query.as_deref(), &layer.dataset) {
        notes.push(Note::loss(LossCode::AssumedNoQuery, format!("its definition query can't be read, so it isn't applied: {e}")));
    }
    let mut bad_filters = 0usize;
    let mut first_filter_err = None;
    for filter in &layer.display_filters {
        if let Err(e) = rustgis_data::query::parse_fields(&filter.where_, &layer.dataset) {
            bad_filters += 1;
            if first_filter_err.is_none() {
                first_filter_err = Some(e);
            }
        }
    }
    if let Some(e) = first_filter_err {
        notes.push(Note::plain(format!(
            "{bad_filters} display filter(s) can't be read on the reloaded fields, so they aren't applied: {e}"
        )));
    }
    notes.into_iter().map(|note| note.prefixed(&layer.name)).collect()
}

/// `pg.discardEdits`: loads a layer's rows again as they are in its PostGIS table, saying how
/// many values weren't dates RustGIS holds and what label settings or filters a changed schema
/// left unreadable.
fn discard_edits(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, p);
        Err("PostGIS databases are read in the desktop app".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use rustgis_data::source::{FeatureSource, duckdb::Database, postgis};
        let (id, name, edit) = postgis_layer(s, p)?;
        let Database::Postgres(dsn) = Database::parse(&edit.origin.database) else {
            return Err(format!("{name}: not a PostgreSQL connection"));
        };
        let label = Database::Postgres(dsn.clone()).short();
        let err = |e: rustgis_data::DataError| e.with_context(&label);
        let ask = s.postgis.as_deref() == Some(dsn.as_str());
        let conn = postgis::connect(&dsn, ask)
            .map_err(|e| format!("{} (connect again: Home › Add Data › Database…, Load for editing)", e.with_context(&label)))?;
        let t = postgis::find_table(&conn, &edit.origin.table).map_err(err)?;
        let src = postgis::PostgisSource::open_for_editing(std::sync::Arc::clone(&conn), t, edit.origin.family, edit.origin.crs.as_deref())
            .map_err(err)?;
        let limit = if edit.limit == 0 { postgis::MAX_EDITABLE } else { edit.limit.clamp(1, postgis::MAX_EDITABLE) };
        let editable = src.read_editable(edit.condition.as_deref(), limit).map_err(err)?;
        let read: std::collections::HashMap<u64, i64> = editable.versions.iter().copied().collect();
        let n = editable.features.len();
        let unread = rustgis_data::source::unread_dates_note(&src.info().fields, &editable.unread_dates);
        let parts = rustgis_data::source::part_kept_note(editable.part_kept);
        // `read_editable` runs `count(*)` and `LIMIT {limit}` in one snapshot; comparing against
        // `limit` (not `features.len()`) avoids treating skipped undecodable geometries as a cut.
        let partial = editable.matched > limit as u64;
        let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
        let mut fields = src.info().fields.clone();
        l.keep_field_settings(&mut fields);
        let old_fields = std::mem::replace(&mut l.dataset.fields, fields);
        l.dataset.features = editable.features.into();
        // Read again as the table holds it now, which a layer a project saved before RustGIS
        // kept a table's own coordinates takes too.
        l.dataset.held_in = src.coord_crs();
        l.dataset.crs = table_crs(&src);
        l.dataset.zm_dropped = false;
        l.dataset.record_vertical(src.info().crs_block.clone());
        l.selection.clear();
        l.touch_geometry();
        let baseline = rustgis_map::source::versions_of(l.dataset.features.rows(), &Default::default(), &read);
        if let Some(pg) = l.postgis.as_mut() {
            pg.versions = baseline;
            pg.writable = editable.writable;
        }
        l.postgis_server_id = Some(editable.server_id);
        let schema_notes = schema_change_notes(l, &old_fields, partial);
        s.notify(format!("{name}: edits discarded; {n} rows loaded again from {}", edit.origin.table), false);
        emit_source_notes(s, &name, &src, editable.other_srid);
        emit_load_limit_notice(s, &name, n as u64, editable.matched, limit);
        emit_editable_read_notes(s, &name, editable.skipped, unread, parts, editable.notes);
        for note in schema_notes {
            s.say(note);
        }
        Ok(json!({"features": n, "matched": editable.matched, "skipped": editable.skipped}))
    }
}

fn status(s: &mut Session, _: &Value) -> CmdResult {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = s;
        Ok(Value::Null)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use rustgis_data::source::duckdb::Database;
        Ok(match &s.postgis {
            Some(dsn) => {
                let db = Database::Postgres(dsn.clone());
                json!({"connected": true, "connection": db.label(), "database": db.short()})
            }
            None => json!({"connected": false}),
        })
    }
}

fn disconnect(s: &mut Session, _: &Value) -> CmdResult {
    let was = s.postgis.take();
    #[cfg(not(target_arch = "wasm32"))]
    {
        s.postgis_server_id = None;
    }
    Ok(Value::Bool(was.is_some()))
}

/// Parses `pg.connect` parameters into the public (password-stripped) PostgreSQL DSN without
/// remembering any password. Used by `policy::plan` to model `pg.connect` -> `pg.exportLayer`
/// transitions inside a single approved multi-step script.
pub(crate) fn planned_connection(p: &Value) -> Result<String, String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        parse_connection_param(p, false)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = p;
        Err("PostGIS is not available in the browser".into())
    }
}

/// The connection the parameters give, without its password (which is remembered for the
/// session): a whole connection string, or its parts.
#[cfg(not(target_arch = "wasm32"))]
fn connection_param(p: &Value) -> Result<String, String> {
    parse_connection_param(p, true)
}

/// Shared implementation for [`planned_connection`] and [`connection_param`].
#[cfg(not(target_arch = "wasm32"))]
fn parse_connection_param(p: &Value, remember: bool) -> Result<String, String> {
    use rustgis_data::source::duckdb::Database;
    let text = |k: &str| -> Option<String> {
        match p.get(k)? {
            Value::String(v) => Some(v.trim().to_string()).filter(|v| !v.is_empty()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        }
    };
    let spec = match text("connection") {
        // A bare keyword string is a PostgreSQL one (as Add From Database takes it).
        Some(c) if c.contains('=') && !c.contains("://") && !c.to_ascii_lowercase().starts_with("postgres:") => format!("postgres:{c}"),
        Some(c) => c,
        None => {
            if text("host").is_none() {
                return Err("give the host, or a whole connection string".into());
            }
            if let Some(m) = text("sslmode")
                && !SSL_MODES.contains(&m.to_ascii_lowercase().as_str())
            {
                return Err(format!("sslmode '{}': one of {}", clip(&m), SSL_MODES.join(", ")));
            }
            let quote = |v: &str| format!("'{}'", v.replace('\\', "\\\\").replace('\'', "\\'"));
            let parts: Vec<String> = [("host", "host"), ("port", "port"), ("dbname", "database"), ("user", "user"), ("sslmode", "sslmode")]
                .iter()
                .filter_map(|(key, param)| text(param).map(|v| format!("{key}={}", quote(&v))))
                .collect();
            format!("postgres:{}", parts.join(" "))
        }
    };
    let (Database::Postgres(dsn), inline_pw) = Database::parse_secret(&spec) else {
        return Err("not a PostgreSQL connection: host=… dbname=… user=…, or a postgresql:// address".into());
    };
    if remember {
        if let Some(pw) = inline_pw {
            rustgis_data::source::duckdb::remember_password(&dsn, &pw);
        }
        if let Some(pw) = ps(p, "password").filter(|pw| !pw.is_empty()) {
            rustgis_data::source::duckdb::remember_password(&dsn, pw);
        }
    }
    Ok(dsn)
}

/// Text from a parameter, shortened for a message.
#[cfg(not(target_arch = "wasm32"))]
fn clip(s: &str) -> String {
    s.chars().take(40).collect()
}

fn connect(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, p);
        Err("PostGIS databases are read in the desktop app".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use rustgis_data::source::{duckdb::Database, postgis};
        let dsn = connection_param(p)?;
        let db = Database::Postgres(dsn.clone());
        let label = db.short();
        let conn = postgis::connect(&dsn, true).map_err(|e| e.with_context(&label))?;
        // Listing the tables checks the database has PostGIS.
        let tables = postgis::tables(&conn).map_err(|e| e.with_context(&label))?;
        s.postgis = Some(dsn);
        s.postgis_server_id = postgis::server_identity(&conn);
        s.notify(format!("Connected to {label}: {} tables with geometry", tables.len()), false);
        Ok(json!({"connected": true, "connection": db.label(), "database": label, "tables": tables.len()}))
    }
}

fn tables(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, p);
        Err("PostGIS databases are read in the desktop app".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use rustgis_data::source::{duckdb::Database, postgis};
        let dsn = s.postgis.clone().ok_or_else(|| rustgis_data::error::ErrorCode::DatabaseNotConnected.message(NOT_CONNECTED))?;
        let label = Database::Postgres(dsn.clone()).short();
        let conn = postgis::connect(&dsn, true).map_err(|e| e.with_context(&label))?;
        let all = postgis::tables(&conn).map_err(|e| e.with_context(&label))?;
        let schema = ps(p, "schema").map(str::trim).filter(|v| !v.is_empty());
        let listed: Vec<Value> = all
            .iter()
            .filter(|t| schema.is_none_or(|v| t.schema.eq_ignore_ascii_case(v)))
            .take(MAX_LISTED)
            .map(|t| {
                json!({"name": t.label(), "schema": t.schema, "table": t.name, "column": t.column, "type": t.kind, "srid": t.srid, "geography": t.geography})
            })
            .collect();
        Ok(json!({"database": label, "tables": listed}))
    }
}

/// Adds a PostGIS table as a layer (one per geometry family when it mixes them), framed on a map
/// that shows nothing yet.
fn add_layer(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, p);
        Err("PostGIS databases are read in the desktop app".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use rustgis_data::source::{FeatureSource, duckdb::Database, postgis};
        use rustgis_map::source::{PostgisEdit, PostgisOrigin};
        let dsn = s.postgis.clone().ok_or_else(|| rustgis_data::error::ErrorCode::DatabaseNotConnected.message(NOT_CONNECTED))?;
        let name = ps(p, "table").map(str::trim).filter(|t| !t.is_empty()).ok_or("table is required")?;
        let db = Database::Postgres(dsn.clone());
        let label = db.short();
        let err = |e: rustgis_data::DataError| e.with_context(&label);
        let crs = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty());
        crs.map(super::count_typed_crs).transpose()?;
        let condition = ps(p, "where");
        let limit = f(p, "limit").map_or(postgis::MAX_EDITABLE, |n| n.clamp(1.0, postgis::MAX_EDITABLE as f64) as usize);
        let conn = postgis::connect(&dsn, true).map_err(err)?;
        let table = postgis::find_table(&conn, name).map_err(err)?;
        let mut families = postgis::families(&conn, &table).map_err(err)?;
        families.sort_by_key(|f| super::layer::bottom_first(*f));
        if families.is_empty() {
            return Err(format!("{label}: {}: the table has no rows with a geometry", table.label()));
        }
        let mixed = families.len() > 1;
        let empty_before = super::map_is_empty(s);
        // Reserve the table in `live_postgis` with `server_id: None` (fail-closed) before
        // `read_editable` so a concurrent background `pg.exportLayer` (`replace: true`) refuses to
        // drop the table even if this connection reconnects while reading.
        let reservation = s.reserve_live_postgis(
            table.label(),
            PostgisOrigin { database: db.label(), table: table.label(), family: None, crs: crs.map(str::to_string) },
            None,
        );
        let (mut ids, mut loaded, mut matched, mut skipped, mut writable) = (Vec::new(), 0u64, 0u64, 0u64, true);
        for family in families {
            let src = postgis::PostgisSource::open_for_editing(conn.clone(), table.clone(), Some(family), crs).map_err(err)?;
            let key = src.key().map(str::to_string);
            let editable = src.read_editable(condition, limit).map_err(err)?;
            let layer_name = match ps(p, "name").map(str::trim).filter(|n| !n.is_empty() && !mixed) {
                Some(n) => n.to_string(),
                None if mixed => format!("{} ({})", table.label(), family.label()),
                None => table.label(),
            };
            let info = src.info();
            let mut ds = rustgis_data::Dataset::new(layer_name.clone(), info.geometry_type, info.fields.clone());
            ds.crs = table_crs(&src);
            // Held as the table holds it, when RustGIS converts its system itself.
            ds.held_in = src.coord_crs();
            let n = editable.features.len() as u64;
            let read: std::collections::HashMap<u64, i64> = editable.versions.iter().copied().collect();
            let versions =
                rustgis_map::source::versions_of(editable.features.iter().map(rustgis_data::Feature::as_row), &Default::default(), &read);
            ds.features = editable.features.into();
            ds.record_vertical(info.crs_block.clone());
            let id = super::layer::add_dataset(s, ds);
            super::layer::say_missing_codes(s, Some(id));
            // The name it has on the map, which numbers one already taken.
            let layer_name = s.map().layer(id).map_or(layer_name, |l| l.name.clone());
            emit_source_notes(s, &layer_name, &src, editable.other_srid);
            emit_load_limit_notice(s, &layer_name, n, editable.matched, limit);
            let unread = rustgis_data::source::unread_dates_note(&info.fields, &editable.unread_dates);
            let parts = rustgis_data::source::part_kept_note(editable.part_kept);
            emit_editable_read_notes(s, &layer_name, editable.skipped, unread, parts, editable.notes);
            if !editable.writable {
                s.notify(format!("{layer_name}: this user can't insert, update or delete its rows, so edits can't be saved to it"), false);
            }
            if let Some(l) = s.map_mut().layer_mut(id) {
                l.postgis = Some(PostgisEdit {
                    origin: PostgisOrigin {
                        database: db.label(),
                        table: table.label(),
                        family: Some(family),
                        crs: crs.map(str::to_string),
                    },
                    key: key.unwrap_or_default(),
                    srid: src.srid(),
                    writable: editable.writable,
                    condition: condition.map(str::trim).filter(|c| !c.is_empty()).map(str::to_string),
                    limit,
                    versions,
                });
                l.postgis_server_id = Some(editable.server_id);
            }
            ids.push(id);
            loaded += n;
            matched += editable.matched;
            skipped += editable.skipped;
            writable &= editable.writable;
        }
        s.sync_live_postgis();
        drop(reservation);
        if empty_before {
            let e = ids.iter().filter_map(|id| s.map().layer(*id)).fold(rustgis_geom::Extent::EMPTY, |e, l| e.union(&l.extent()));
            if !e.is_empty() {
                s.zoom_to(&e);
            }
        }
        Ok(json!({"layers": ids, "features": loaded, "matched": matched, "skipped": skipped, "writable": writable}))
    }
}

/// Emits the truncation notice on `pg.addLayer` with `LossCode::DroppedOverLimit` only when the
/// table matched more rows than `limit`, rather than when undecodable rows were skipped below the
/// limit.
#[cfg(not(target_arch = "wasm32"))]
fn emit_load_limit_notice(s: &mut Session, layer_name: &str, loaded: u64, matched: u64, limit: usize) {
    if matched > limit as u64 {
        s.say(rustgis_data::loss::Note::loss(
            rustgis_data::loss::LossCode::DroppedOverLimit,
            format!("{layer_name}: loaded {loaded} of {matched} rows; narrow them with a condition (where) to edit the others"),
        ));
    }
}

/// Emits what opening the table noted, such as a coordinate system assumed, and the rows left out for
/// being in another one.
#[cfg(not(target_arch = "wasm32"))]
fn emit_source_notes(s: &mut Session, name: &str, src: &rustgis_data::source::postgis::PostgisSource, other_srid: Option<u64>) {
    for note in src.notes_beside_rows() {
        s.say(note.clone().prefixed(name));
    }
    if let Some(note) = src.other_srid_note(other_srid) {
        s.say(note.prefixed(name));
    }
}

/// Emits row-skip, unread-date, partial-geometry and other read notices shared by `pg.addLayer` and
/// `pg.discardEdits`.
#[cfg(not(target_arch = "wasm32"))]
fn emit_editable_read_notes(
    s: &mut Session,
    name: &str,
    skipped: u64,
    unread: Option<rustgis_data::loss::Note>,
    parts: Option<rustgis_data::loss::Note>,
    others: rustgis_data::loss::Notes,
) {
    if let Some(note) = rustgis_data::source::postgis::skipped_editable_note(skipped) {
        s.say(note.prefixed(name));
    }
    if let Some(note) = unread {
        s.say(note.prefixed(name));
    }
    if let Some(note) = parts {
        s.say(note.map_text(|note| format!("{name}: {note}; {}", super::gpkg::PARTS_KEPT)));
    }
    for note in others.into_vec() {
        s.say(note.prefixed(name));
    }
}

/// The text of a field-name change notice: how many names were changed, and the first few.
#[cfg(not(target_arch = "wasm32"))]
fn renamed_text(layer: &str, table: &str, renamed: &[(String, String)]) -> String {
    use rustgis_data::io::dbf_notice_name as shown;
    const LISTED: usize = 10;
    let what = match renamed.len() {
        1 => "1 field name was changed".to_string(),
        n => format!("{n} field names were changed"),
    };
    let mut list: Vec<String> = renamed.iter().take(LISTED).map(|(from, to)| format!("{} to {}", shown(from), shown(to))).collect();
    if renamed.len() > LISTED {
        list.push(format!("and {} more", renamed.len() - LISTED));
    }
    format!("{layer}: {what} to fit PostgreSQL in {table}: {}", list.join(", "))
}

/// Whether a saved `PostgisOrigin::table` display label (`table`, `schema.table`, or either with
/// `:column` when a table has several geometry columns) names `(schema, table)`. Matches the full
/// `schema.table` (and bare `table` for `public`) with an optional `:column` suffix so colons in
/// a table name (`roads:2026`) and dots in a schema name (`my.schema`) are never misread.
#[cfg(not(target_arch = "wasm32"))]
fn matches_table(origin_table: &str, schema: &str, table: &str) -> bool {
    let matches_base = |base: &str| {
        origin_table.eq_ignore_ascii_case(base)
            || (origin_table.len() > base.len()
                && origin_table.get(..base.len()).is_some_and(|prefix| prefix.eq_ignore_ascii_case(base))
                && origin_table.as_bytes().get(base.len()) == Some(&b':'))
    };
    matches_base(&format!("{schema}.{table}")) || (schema.eq_ignore_ascii_case("public") && matches_base(table))
}

/// Whether a PostGIS origin (with optional observed server identity) targets the same database
/// and table `(schema, table)` as `(label, target_server_id)`: when both sides know their
/// PostgreSQL cluster/database identity (`pg_control_system()`), that comparison is authoritative
/// across DNS aliases and LAN-IP vs localhost spellings; otherwise falls back to offline
/// [`rustgis_data::source::postgis::same_database`].
#[cfg(not(target_arch = "wasm32"))]
fn origin_reads_table(
    origin: &rustgis_map::source::PostgisOrigin,
    origin_server_id: Option<&str>,
    label: &str,
    target_server_id: Option<&str>,
    schema: &str,
    table: &str,
) -> bool {
    if !matches_table(&origin.table, schema, table) {
        return false;
    }
    match (origin_server_id, target_server_id) {
        (Some(a), Some(b)) => a == b,
        _ => rustgis_data::source::postgis::same_database(&origin.database, label),
    }
}

/// Whether layer `l` reads the PostGIS table `schema.table` of the database `(label, server_id)`
/// (as loaded for editing or read in place), which dropping it would pull from under the layer.
#[cfg(all(test, not(target_arch = "wasm32")))]
fn reads_table_with_server(l: &rustgis_map::Layer, label: &str, target_server_id: Option<&str>, schema: &str, table: &str) -> bool {
    let origin = l.postgis.as_ref().map(|edit| &edit.origin).or_else(|| l.source.as_ref().and_then(|src| src.postgis.as_ref()));
    origin.is_some_and(|origin| {
        origin_reads_table(origin, l.postgis_server_id.as_ref().and_then(|id| id.as_deref()), label, target_server_id, schema, table)
    })
}

/// Offline convenience wrapper for [`reads_table_with_server`].
#[cfg(all(test, not(target_arch = "wasm32")))]
fn reads_table(l: &rustgis_map::Layer, label: &str, schema: &str, table: &str) -> bool {
    reads_table_with_server(l, label, None, schema, table)
}

/// Refuses an attribute-only (`GeometryType::None`) dataset with no geometries ahead of the EPSG
/// check so users get a clear explanation instead of a missing-EPSG message. Checks Cancel while
/// scanning rows so large attribute-only tables stay responsive.
#[cfg(not(target_arch = "wasm32"))]
fn require_geometry(layer_name: &str, ds: &rustgis_data::Dataset) -> Result<(), String> {
    if ds.geometry_type == rustgis_data::GeometryType::None {
        for (i, r) in ds.features.rows().enumerate() {
            if i.is_multiple_of(4096) {
                rustgis_data::progress::check().map_err(|e| e.to_string())?;
            }
            if r.has_geometry() {
                return Ok(());
            }
        }
        return Err(format!(
            "{layer_name}: this layer has no geometry, so it can't be exported to a PostGIS geometry table; export it as a file (Export Features) instead"
        ));
    }
    Ok(())
}

/// Resolves the live server identity for a PostGIS origin whose cached `server_id` is absent
/// (for example a layer reopened from a saved project before reconnecting), probing only on
/// background worker threads when table names already match and offline names differ.
#[cfg(not(target_arch = "wasm32"))]
fn resolve_origin_server_id(
    origin: &rustgis_map::source::PostgisOrigin,
    cached: Option<&str>,
    db_label: &str,
    target_server_id: Option<&str>,
    schema: &str,
    table: &str,
    probe: bool,
) -> Option<String> {
    if let Some(id) = cached {
        return Some(id.to_string());
    }
    if !probe
        || target_server_id.is_none()
        || !matches_table(&origin.table, schema, table)
        || rustgis_data::source::postgis::same_database(&origin.database, db_label)
    {
        return None;
    }
    let (rustgis_data::source::duckdb::Database::Postgres(dsn), _) = rustgis_data::source::duckdb::Database::parse_secret(&origin.database)
    else {
        return None;
    };
    rustgis_data::source::postgis::connect(&dsn, false).ok().and_then(|conn| rustgis_data::source::postgis::server_identity(&conn))
}

/// The servers `layer`'s PostGIS table is read from, `None` for one not known: those of its source
/// where it is read in place, else the one its rows were loaded from.
#[cfg(not(target_arch = "wasm32"))]
fn layer_servers(layer: &rustgis_map::Layer) -> Vec<Option<String>> {
    layer.source.as_ref().map_or_else(|| vec![layer.postgis_server_id.clone().flatten()], rustgis_map::source::SourceLayer::postgis_servers)
}

/// Pre-resolves missing `postgis_server_id` values for restored layers whose table matches
/// `schema.table`, before `export_new_table_filtered` acquires `LOCK TABLE ... IN ACCESS EXCLUSIVE
/// MODE` (so network connects never run while holding the table lock).
#[cfg(not(target_arch = "wasm32"))]
fn preresolve_origin_server_ids(
    layer: &rustgis_map::Layer,
    live_layers: &[crate::LivePostgisLayer],
    db_label: &str,
    target_server_id: Option<&str>,
    schema: &str,
    table: &str,
) -> std::collections::HashMap<String, String> {
    let mut resolved = std::collections::HashMap::new();
    let mut resolve = |origin: &rustgis_map::source::PostgisOrigin, servers: &[Option<String>]| {
        if servers.iter().all(Option::is_some) || resolved.contains_key(&origin.database) {
            return;
        }
        if let Some(id) = resolve_origin_server_id(origin, None, db_label, target_server_id, schema, table, true) {
            resolved.insert(origin.database.clone(), id);
        }
    };
    let layer_origin =
        layer.postgis.as_ref().map(|edit| &edit.origin).or_else(|| layer.source.as_ref().and_then(|src| src.postgis.as_ref()));
    if let Some(origin) = layer_origin {
        resolve(origin, &layer_servers(layer));
    }
    for entry in live_layers {
        if entry.instance_id != layer.instance_id() {
            resolve(&entry.origin, &entry.servers());
        }
    }
    resolved
}

/// Checks whether replacing `schema.table` on `(db_label, target_server_id)` would drop a table
/// read by the exported `layer` itself or by any currently open PostGIS layer in `live_layers`.
/// Pre-resolved server identities from [`preresolve_origin_server_ids`] supply ids for restored
/// layers without opening network connections while a table lock is held. When `strict_unverified`
/// is true (on the background worker right before `DROP TABLE`), a matching-table reader whose
/// server identity could not be verified is refused conservatively so an unauthenticated DNS alias
/// cannot bypass the guard.
#[cfg(not(target_arch = "wasm32"))]
#[expect(clippy::too_many_arguments, reason = "replace guard needs layer, live readers, pre-resolved ids, target, and mode")]
fn check_replace_readers_with_resolved(
    layer: &rustgis_map::Layer,
    live_layers: &[crate::LivePostgisLayer],
    resolved: &std::collections::HashMap<String, String>,
    db_label: &str,
    target_server_id: Option<&str>,
    schema: &str,
    table: &str,
    strict_unverified: bool,
) -> Result<(), String> {
    let layer_origin =
        layer.postgis.as_ref().map(|edit| &edit.origin).or_else(|| layer.source.as_ref().and_then(|src| src.postgis.as_ref()));
    // Read in this session, whether or not its server said which it is.
    let layer_read =
        layer.postgis_server_id.is_some() || layer.source.as_ref().and_then(rustgis_map::source::SourceLayer::source_handle).is_some();
    // Whether a reader of `origin` on any of `servers` reads the table.
    let reads = |origin: &rustgis_map::source::PostgisOrigin, servers: &[Option<String>], read: bool| {
        servers.iter().any(|server| {
            // Only for rows not read in this session does the server its connection reaches now stand
            // in: rows read from one that didn't say, or a live source whose identity a reconnect
            // cleared, may be another server's.
            let known = || resolved.get(&origin.database).filter(|_| !read).map(String::as_str);
            let sid = server.as_deref().or_else(known);
            origin_reads_table(origin, sid, db_label, target_server_id, schema, table)
                || (strict_unverified && (target_server_id.is_none() || sid.is_none()) && matches_table(&origin.table, schema, table))
        })
    };
    if layer_origin.is_some_and(|origin| reads(origin, &layer_servers(layer), layer_read)) {
        return Err(format!(
            "{}: the layer reads {schema}.{table}, so it can't be exported over it: export to another table name",
            layer.name
        ));
    }
    for entry in live_layers {
        if entry.instance_id == layer.instance_id() {
            continue;
        }
        if reads(&entry.origin, &entry.servers(), entry.server_id.is_some() || entry.live_source.is_some()) {
            return Err(format!(
                "{}: another open layer ({}) reads {schema}.{table}, so it can't be replaced: remove that layer or export to another table name",
                layer.name, entry.name
            ));
        }
    }
    Ok(())
}

/// Offline-only wrapper for [`check_replace_readers_with_resolved`] (used on the UI thread and tests).
#[cfg(not(target_arch = "wasm32"))]
fn check_replace_readers(
    layer: &rustgis_map::Layer,
    live_layers: &[crate::LivePostgisLayer],
    db_label: &str,
    target_server_id: Option<&str>,
    schema: &str,
    table: &str,
) -> Result<(), String> {
    check_replace_readers_with_resolved(
        layer,
        live_layers,
        &std::collections::HashMap::new(),
        db_label,
        target_server_id,
        schema,
        table,
        false,
    )
}

/// `pg.exportLayer`'s work, its inputs taken from the session ([`super::exports`]): writes layer
/// `p` names to a new table of the database `pg.connect` connected to
/// ([`rustgis_data::source::postgis::export_new_table_filtered`]), in the system the layer holds
/// its coordinates in, which needs an EPSG code: its selected features alone with `selectedOnly`.
/// A layer read in place is read whole first, within
/// the memory planned for it; a definition query is applied in place without cloning the dataset
/// and its exclusions said. Its work grows with the layer, so the desktop app runs it on a thread
/// of its own with progress and Cancel; the index is built in one statement that doesn't look at
/// Cancel. The database keeps the table: Undo doesn't reach it.
pub(crate) fn export_work(s: &Session, p: &Value) -> Result<Work, String> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, p);
        Err(EXPORT_DESKTOP_ONLY.into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use super::exports::Wrote;
        use rustgis_data::loss::{LossCode, Note, Notes};
        use rustgis_data::source::{duckdb::Database, postgis};
        if s.downloads_files() {
            return Err(EXPORT_DESKTOP_ONLY.into());
        }
        let dsn = s.postgis.clone().ok_or_else(|| rustgis_data::error::ErrorCode::DatabaseNotConnected.message(NOT_CONNECTED_TO_EXPORT))?;
        let id = s.layer_id(p)?;
        let layer = s.map().layer(id).ok_or("the layer no longer exists")?.clone();
        if layer.is_raster() {
            return Err(format!("{}: {}", layer.name, super::FEATURE_LAYER_REQUIRED));
        }
        let table = ps(p, "table").map(str::trim).filter(|t| !t.is_empty()).ok_or("table is required")?.to_string();
        let schema = ps(p, "schema").map(str::trim).filter(|t| !t.is_empty()).unwrap_or("public").to_string();
        let replace = super::b(p, "replace").unwrap_or(false);
        let only = super::share::selected_only(p, &layer)?;
        let unused = if only { 0 } else { layer.selected_count() };
        postgis::check_name("schema", &schema).map_err(|e| e.to_string())?;
        postgis::check_name("table", &table).map_err(|e| e.to_string())?;
        let db = Database::Postgres(dsn.clone());
        let db_label = db.label();
        let label = db.short();
        s.sync_live_postgis();
        let live_postgis = s.live_postgis.clone();
        if replace {
            let live_snapshot = live_postgis.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
            check_replace_readers(&layer, &live_snapshot, &db_label, s.postgis_server_id.as_deref(), &schema, &table)?;
        }
        Ok(Box::new(move || {
            let shown = format!("{schema}.{table}");
            let only = only.then(|| super::share::ids_to_export(&layer)).transpose()?;
            // Check attribute-only non-streamed layers on the background worker ahead of connect
            // and EPSG checks so large untyped tables never scan on the UI thread.
            if !layer.is_streamed() {
                require_geometry(&layer.name, &layer.dataset)?;
            }
            let conn =
                postgis::connect_writable(&dsn, true).map_err(|e| format!("{} (connect again: pg.connect)", e.with_context(&label)))?;
            let refusal = format!(
                "{}: the layer needs more memory than an export to PostGIS may take; filter it or clip it first (Make Layer From Selected Features), then export that layer",
                layer.name
            );
            // The system is known without the rows, so a layer PostGIS couldn't be told about is
            // refused before a streamed one is read whole. An untyped streamed layer skips the
            // upfront EPSG check so an attribute-only source still gets the geometry refusal first.
            let srid_of = |ds: &rustgis_data::Dataset| {
                let crs = ds.coord_crs();
                match i32::from(crs.epsg()) {
                    0 => Err(format!(
                        "{}: its coordinate system ({}) has no EPSG code, so PostGIS can't be told which it is; reproject the layer to one that has (Reproject Layer) and export that",
                        layer.name,
                        crs.label()
                    )),
                    srid => Ok(srid),
                }
            };
            if layer.dataset.geometry_type != rustgis_data::GeometryType::None {
                srid_of(&layer.dataset)?;
            }
            let budget = rustgis_data::memory::planned(256 << 20, usize::try_from(16u64 << 30).unwrap_or(usize::MAX), 1) as u64;
            let (ds, unreadable) = if layer.is_streamed() {
                let (read, unreadable) = layer.load_all_counted_up_to(budget, &refusal)?;
                (std::borrow::Cow::Owned(read), unreadable)
            } else {
                (std::borrow::Cow::Borrowed(&layer.dataset), rustgis_map::Unreadable::default())
            };
            require_geometry(&layer.name, &ds)?;
            let srid = srid_of(&ds)?;
            let into = postgis::ExportTarget { schema: &schema, table: &table, replace, srid };
            // Pre-resolve missing origin identities before `export_new_table_filtered` acquires
            // `LOCK TABLE ... IN ACCESS EXCLUSIVE MODE`.
            let preresolved = if replace {
                let target_id = postgis::server_identity(&conn);
                let live_snapshot = live_postgis.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
                preresolve_origin_server_ids(&layer, &live_snapshot, &db_label, target_id.as_deref(), &schema, &table)
            } else {
                std::collections::HashMap::new()
            };
            let guard = |server_id: Option<&str>| {
                let live_snapshot = live_postgis.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
                check_replace_readers_with_resolved(&layer, &live_snapshot, &preresolved, &db_label, server_id, &schema, &table, true)
            };
            let (done, query) = postgis::export_new_table_filtered(
                &conn,
                &ds,
                &into,
                rustgis_data::export::Keep { query: layer.definition_query.as_deref(), ids: only.as_ref(), unread: unreadable.rows },
                replace.then_some(&guard as &dyn Fn(Option<&str>) -> Result<(), String>),
            )
            .map_err(|e| e.with_context(&label))?;
            let mut notes = Notes::new();
            if !done.renamed.is_empty() {
                notes.push(Note::loss(LossCode::ChangedFieldName, renamed_text(&layer.name, &shown, &done.renamed)));
            }
            notes.extend(postgis::saved_dates_notes(&ds.fields, &done.saved, &super::saved_target(&layer.name, &shown)));
            notes.extend(rustgis_data::zm_export_note([ds.as_ref()], &shown));
            notes.extend(rustgis_data::vertical_left_out_of_table(&ds, usize::from(done.heights), &shown, ds.coord_crs()));
            notes.extend(super::share::read_notes(&shown, &layer.name, &unreadable));
            if unused > 0 {
                notes.push(super::share::unused_selection_note(&shown, &layer.name, unused));
            }
            let query_note = super::share::query_export_note(&shown, &layer.name, &query);
            let refused_notes: Notes = query_note.as_ref().map(|n| n.note()).into_iter().collect();
            let written_target = format!("{label}: {shown}");
            let (name, features, replaced) = (layer.name.clone(), done.features, done.replaced);
            let renamed: Vec<Value> = done.renamed.iter().map(|(from, to)| json!({"from": from, "to": to})).collect();
            let then: super::exports::Then = Box::new(move |s: &mut Session, _: &mut Value| {
                super::share::notify_written_query(s, query_note);
                let text = match (features, replaced) {
                    (0, _) => format!("{name}: exported to {shown}: no features, the table is empty"),
                    (n, true) => format!("{name}: exported to {shown}, replacing the table that was there: {n} features"),
                    (n, false) => format!("{name}: exported to {shown}: {n} features"),
                };
                s.notify(text, false);
                Ok(())
            });
            Ok(Wrote {
                answer: json!({"layer": id, "table": format!("{schema}.{table}"), "features": features, "replaced": replaced, "renamed": renamed}),
                notes,
                diagnostics: Vec::new(),
                refused_notes,
                written_path: Some(written_target),
                download: None,
                then: Some(then),
                owner: None,
                crs_used: Vec::new(),
                crs_converted: Vec::new(),
            })
        }))
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use serde_json::json;

    /// Its "table" is the one to make: with no layer, the refusal is that there is none to
    /// export, not that the project has no such standalone table (#5183).
    #[test]
    fn exporting_with_no_layer_says_there_is_none_to_export() {
        let mut s = crate::Session::new(crate::Project::default());
        let e = s.run("pg.exportLayer", &serde_json::json!({"table": "roads"})).unwrap_err();
        assert!(e.contains(crate::cmd::NO_ACTIVE_LAYER) && !e.contains("standalone table"), "{e}");
    }

    #[test]
    fn connections_are_built_from_their_parts_without_the_password() {
        let dsn = super::connection_param(&json!({"host": "db.example", "port": 5433, "database": "my gis", "user": "o'neil", "password": "s3cret", "sslmode": "require"}))
            .unwrap_or_else(|e| panic!("{e}"));
        for part in ["host=db.example", "port=5433", "dbname='my gis'", r"user='o\'neil'", "sslmode=require"] {
            assert!(dsn.contains(part), "{part} in {dsn}");
        }
        assert!(!dsn.contains("s3cret"), "{dsn}");
        // A whole connection string wins over the parts, and loses its password.
        let dsn = super::connection_param(&json!({"connection": "host=h dbname=g password=pw", "host": "other"}))
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(dsn, "host=h dbname=g");
        let dsn = super::connection_param(&json!({"connection": "postgresql://u:pw@h:5432/g"})).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(dsn, "postgresql://u@h:5432/g");
        // What isn't a PostgreSQL connection is refused before anything is sent.
        for bad in [json!({}), json!({"host": " "}), json!({"host": "h", "sslmode": "bogus"}), json!({"connection": "mysql://u@h/db"})] {
            assert!(super::connection_param(&bad).is_err(), "{bad}");
        }
    }

    fn names(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn the_field_name_notice_counts_lists_and_caps_the_names() {
        let one = super::renamed_text("Parcels", "public.parcels", &names(&[("Lot No", "lot_no")]));
        assert_eq!(one, "Parcels: 1 field name was changed to fit PostgreSQL in public.parcels: Lot No to lot_no");
        let two = super::renamed_text("Parcels", "public.parcels", &names(&[("A", "a_"), ("B", "b_")]));
        assert!(two.contains("2 field names were changed") && two.ends_with("A to a_, B to b_"), "{two}");
        // Twelve names: ten are listed, and the rest are counted.
        let many: Vec<(String, String)> = (0..12).map(|i| (format!("F{i}"), format!("f{i}_"))).collect();
        let text = super::renamed_text("L", "s.t", &many);
        assert!(text.contains("12 field names were changed"), "{text}");
        assert!(text.contains("F9 to f9_") && !text.contains("F10"), "{text}");
        assert!(text.ends_with(", and 2 more"), "{text}");
        // Exactly ten are all listed, with no "more".
        let ten = super::renamed_text("L", "s.t", &many[..10]);
        assert!(!ten.contains("more") && ten.contains("F9 to f9_"), "{ten}");
        // A name with a line break or a control character is shown flat.
        let odd = super::renamed_text("L", "s.t", &names(&[("a\nb", "a_b")]));
        assert!(!odd.contains('\n'), "{odd:?}");
    }

    fn reading(database: &str, table: &str, edit: bool) -> rustgis_map::Layer {
        let ds = rustgis_data::Dataset::new("L", rustgis_data::GeometryType::Point, Vec::new());
        let mut layer = rustgis_map::Layer::new(1, ds);
        let origin = rustgis_map::source::PostgisOrigin { database: database.into(), table: table.into(), family: None, crs: None };
        if edit {
            layer.postgis = Some(rustgis_map::source::PostgisEdit {
                origin,
                key: "id".into(),
                srid: 4326,
                writable: true,
                condition: None,
                limit: 0,
                versions: Default::default(),
            });
        } else {
            let mut source = rustgis_map::source::SourceLayer::default();
            source.postgis = Some(origin);
            layer.source = Some(source);
        }
        layer
    }

    #[test]
    fn a_layer_is_said_to_read_the_table_it_was_loaded_or_read_from() {
        const DB: &str = "postgres:host=h dbname=gis";
        for edit in [true, false] {
            // A bare name is in the public schema; the schema and the case don't matter.
            assert!(super::reads_table(&reading(DB, "parcels", edit), DB, "public", "parcels"), "edit {edit}");
            assert!(super::reads_table(&reading(DB, "parcels", edit), DB, "PUBLIC", "Parcels"), "edit {edit}");
            assert!(super::reads_table(&reading(DB, "Gis.Parcels", edit), DB, "gis", "parcels"), "edit {edit}");
            // The column of a table with several geometry columns is no part of its name.
            assert!(super::reads_table(&reading(DB, "gis.parcels:centroid", edit), DB, "gis", "parcels"), "edit {edit}");
            assert!(super::reads_table(&reading(DB, "parcels:geom", edit), DB, "public", "parcels"), "edit {edit}");
            // Colons in a table name and dots in a schema name are preserved.
            assert!(super::reads_table(&reading(DB, "roads:2026", edit), DB, "public", "roads:2026"), "edit {edit}");
            assert!(super::reads_table(&reading(DB, "roads:2026:geom", edit), DB, "public", "roads:2026"), "edit {edit}");
            assert!(super::reads_table(&reading(DB, "public.roads:2026", edit), DB, "public", "roads:2026"), "edit {edit}");
            assert!(super::reads_table(&reading(DB, "my.schema.roads", edit), DB, "my.schema", "roads"), "edit {edit}");
            assert!(super::reads_table(&reading(DB, "my.schema.roads:geom", edit), DB, "my.schema", "roads"), "edit {edit}");
            // Reordered keywords or equivalent URI syntax still resolve to the same database.
            assert!(
                super::reads_table(
                    &reading("postgres:host=h dbname=gis user=u", "parcels", edit),
                    "postgres:dbname=gis user=u host=h",
                    "public",
                    "parcels"
                ),
                "edit {edit}"
            );
            assert!(
                super::reads_table(
                    &reading("postgres:host=h dbname=gis user=u", "parcels", edit),
                    "postgresql://u@h/gis",
                    "public",
                    "parcels"
                ),
                "edit {edit}"
            );
            // Another table, another schema, or another database is not it.
            assert!(!super::reads_table(&reading(DB, "gis.parcels", edit), DB, "public", "parcels"), "edit {edit}");
            assert!(!super::reads_table(&reading(DB, "parcels", edit), DB, "public", "parcels_copy"), "edit {edit}");
            assert!(!super::reads_table(&reading(DB, "gis.parcels:geom", edit), DB, "gis", "geom"), "edit {edit}");
            assert!(
                !super::reads_table(&reading("postgres:host=other dbname=gis", "parcels", edit), DB, "public", "parcels"),
                "edit {edit}"
            );
        }
        // A layer that reads no database reads no table.
        let plain = rustgis_map::Layer::new(2, rustgis_data::Dataset::new("P", rustgis_data::GeometryType::Point, Vec::new()));
        assert!(!super::reads_table(&plain, DB, "public", "parcels"));
    }

    /// Without a connection the export is refused, naming `pg.connect`, with nothing changed.
    #[test]
    fn exporting_without_a_connection_is_refused_naming_pg_connect() {
        let mut s = crate::Session::new(crate::Project::default());
        s.run("layer.template", &json!({"template": "points", "name": "Points"})).unwrap_or_else(|e| panic!("{e}"));
        let (layers, undo) = (s.map().layers.len(), s.undo_depth());
        let e = s.run_detailed("pg.exportLayer", &json!({"layer": "Points", "table": "points_copy"})).unwrap_err();
        assert!(e.to_string().contains("pg.connect"), "{e}");
        assert_eq!(e.code(), Some(rustgis_data::error::ErrorCode::DatabaseNotConnected), "{e}");
        assert_eq!((s.map().layers.len(), s.undo_depth()), (layers, undo));
    }

    /// An unreadable definition query keeps its `AssumedNoQuery` loss code through
    /// `notify_written_query`, while a clean query emits no loss notice.
    #[test]
    fn export_query_notice_preserves_assumed_no_query_loss_code() {
        let mut s = crate::Session::new(crate::Project::default());
        let bad = rustgis_data::export::QueryReport { filtered: 0, parse_error: Some("bad token".into()) };
        let mark = s.notice_mark();
        crate::cmd::share::notify_written_query(&mut s, crate::cmd::share::query_export_note("public.pts", "Points", &bad));
        assert!(
            s.notices_since(mark).iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::AssumedNoQuery)),
            "{:?}",
            s.notices_since(mark).iter().map(|n| (&n.text, n.loss())).collect::<Vec<_>>()
        );
        let filtered = rustgis_data::export::QueryReport { filtered: 2, parse_error: None };
        let mark = s.notice_mark();
        crate::cmd::share::notify_written_query(&mut s, crate::cmd::share::query_export_note("public.pts", "Points", &filtered));
        assert_eq!(s.notices_since(mark).len(), 1);
        assert!(s.notices_since(mark).iter().all(|n| n.loss().is_none()));
    }

    /// Attribute-only (`GeometryType::None`) layers receive a dedicated refusal ahead of the EPSG
    /// check, while an untyped layer that actually carries geometries passes `require_geometry`.
    #[test]
    fn attribute_only_layer_is_refused_with_dedicated_message_ahead_of_epsg() {
        let mut s = crate::Session::new(crate::Project::default());
        s.postgis = Some("host=127.0.0.1 dbname=gis".into());
        let mut ds = rustgis_data::Dataset::new("Notes", rustgis_data::GeometryType::None, Vec::new());
        ds.held_in = rustgis_data::raster::Crs::Engineering;
        s.map_mut().add_dataset(ds);
        let e = s.run("pg.exportLayer", &json!({"layer": "Notes", "table": "notes_out"})).unwrap_err();
        assert!(e.contains("has no geometry") && !e.contains("EPSG"), "{e}");

        let mut with_shape = rustgis_data::Dataset::new("Untyped", rustgis_data::GeometryType::None, Vec::new());
        with_shape.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), Vec::new());
        assert!(super::require_geometry("Untyped", &with_shape).is_ok());
    }

    /// Server-side database identity catches distinct DNS aliases / LAN-IP vs localhost pointing
    /// to the same cluster and database, distinguishes separate clusters even with ambiguous DSNs,
    /// and catches another open layer reading the target table.
    #[test]
    fn server_identity_and_live_readers_guard_replace_targets() {
        let mut aliased = reading("postgres:host=db-alias.internal dbname=gis", "parcels", true);
        aliased.postgis_server_id = Some(Some("7001:gis".into()));
        // Offline DSNs differ, but matching server identities still refuse replacing the source.
        assert!(super::reads_table_with_server(
            &aliased,
            "postgres:host=db-primary.internal dbname=gis",
            Some("7001:gis"),
            "public",
            "parcels"
        ));
        // Distinct server identities do not falsely match even when DSNs look ambiguous.
        assert!(!super::reads_table_with_server(&aliased, "postgres:host=10.0.0.12 dbname=gis", Some("7002:gis"), "public", "parcels"));

        // A concurrently opened layer in `live_layers` reading the target table also stops replace.
        let other = rustgis_map::Layer::new(9, rustgis_data::Dataset::new("Exported", rustgis_data::GeometryType::Point, Vec::new()));
        let live = vec![crate::LivePostgisLayer {
            instance_id: aliased.instance_id(),
            name: "LiveParcels".into(),
            origin: rustgis_map::source::PostgisOrigin {
                database: "postgres:host=db-alias.internal dbname=gis".into(),
                table: "parcels".into(),
                family: None,
                crs: None,
            },
            server_id: Some(Some("7001:gis".into())),
            live_source: None,
            reservation_id: None,
        }];
        let err = super::check_replace_readers(
            &other,
            &live,
            "postgres:host=db-primary.internal dbname=gis",
            Some("7001:gis"),
            "public",
            "parcels",
        )
        .unwrap_err();
        assert!(err.contains("LiveParcels") && err.contains("public.parcels"), "{err}");
    }

    /// A layer read in place reads both the server its rows came from and the one its connection is on
    /// now: neither one's table is replaced under it, and another server's is (#6087).
    #[test]
    fn a_layer_read_in_place_guards_each_server_it_reads() {
        use rustgis_data::source::{Batch, FeatureSource, Request, RowsServer, SourceInfo};
        struct Moved(SourceInfo, RowsServer);
        impl FeatureSource for Moved {
            fn info(&self) -> &SourceInfo {
                &self.0
            }
            fn read(&self, _: &Request) -> rustgis_data::Result<Batch> {
                Ok(Batch::default())
            }
            fn postgis_server_id(&self) -> Option<String> {
                Some("7002:gis".into())
            }
            fn postgis_rows_server(&self) -> Option<RowsServer> {
                Some(self.1.clone())
            }
        }
        let mut ds = rustgis_data::Dataset::new("parcels", rustgis_data::GeometryType::Point, Vec::new());
        ds.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), Vec::new());
        let bytes = std::sync::Arc::new(rustgis_data::source::fgb::write(&ds).unwrap());
        let info = rustgis_data::source::open_shared("parcels.fgb", bytes, None).unwrap().info().clone();
        let rows = RowsServer::default();
        let other = rustgis_map::Layer::new(9, rustgis_data::Dataset::new("Exported", rustgis_data::GeometryType::Point, Vec::new()));
        let live = [crate::LivePostgisLayer {
            instance_id: other.instance_id().wrapping_add(1),
            name: "LiveParcels".into(),
            origin: rustgis_map::source::PostgisOrigin {
                database: "postgres:host=a.internal,b.internal dbname=gis".into(),
                table: "parcels".into(),
                family: None,
                crs: None,
            },
            server_id: None,
            live_source: Some(std::sync::Arc::new(Moved(info, rows.clone()))),
            reservation_id: None,
        }];
        let refused = |server: &str| {
            let label = "postgres:host=c.internal dbname=gis";
            let none = std::collections::HashMap::new();
            super::check_replace_readers_with_resolved(&other, &live, &none, label, Some(server), "public", "parcels", true).is_err()
        };
        assert!(!refused("7001:gis") && refused("7002:gis"), "nothing read yet");
        rows.note(Some("7001:gis".into()));
        assert!(refused("7001:gis") && refused("7002:gis") && !refused("7003:gis"));
        // Rows from two servers: none can be ruled out.
        rows.note(Some("7003:gis".into()));
        assert!(refused("7004:gis"));
    }

    /// Rows read from a server that didn't say which it is are never taken for those of the server
    /// their connection reaches later; only a layer reopened from a project is asked for that way.
    #[test]
    fn rows_of_a_server_that_did_not_say_are_guarded() {
        let mut layer = reading("postgres:host=alias.internal dbname=gis", "parcels", true);
        let origin = layer.postgis.as_ref().unwrap().origin.clone();
        let other = rustgis_map::Layer::new(9, rustgis_data::Dataset::new("Exported", rustgis_data::GeometryType::Point, Vec::new()));
        let resolved = std::collections::HashMap::from([(origin.database.clone(), "7002:gis".to_string())]);
        let refused = |layer: &rustgis_map::Layer, live: &[crate::LivePostgisLayer]| {
            let label = "postgres:host=primary.internal dbname=gis";
            super::check_replace_readers_with_resolved(layer, live, &resolved, label, Some("7001:gis"), "public", "parcels", true).is_err()
        };
        for (server, guarded) in [(None, false), (Some(None), true), (Some(Some("7002:gis".to_string())), false)] {
            layer.postgis_server_id = server.clone();
            assert_eq!(refused(&layer, &[]), guarded, "the layer itself: {server:?}");
            let live = crate::LivePostgisLayer {
                instance_id: other.instance_id().wrapping_add(1),
                name: "Parcels".into(),
                origin: origin.clone(),
                server_id: server.clone(),
                live_source: None,
                reservation_id: None,
            };
            assert_eq!(refused(&other, &[live]), guarded, "another layer: {server:?}");
        }
        // A layer a project reopened, read in place and not open yet, is asked for as well.
        let mut unopened = rustgis_map::Layer::new(3, rustgis_data::Dataset::new("Parcels", rustgis_data::GeometryType::Point, Vec::new()));
        let mut source = rustgis_map::source::SourceLayer::default();
        source.postgis = Some(origin.clone());
        unopened.source = Some(source);
        let mut s = crate::Session::new(crate::Project::default());
        s.map_mut().layers.push(unopened);
        s.sync_live_postgis();
        let live = s.live_postgis.lock().unwrap().clone();
        assert_eq!(live.len(), 1);
        assert!(!refused(&other, &live), "its connection reaches another server");
    }

    #[test]
    fn editable_read_notes_report_skipped_rows_without_false_limit_notice() {
        let mut s = crate::Session::new(crate::Project::default());
        // Clean read emits nothing.
        let mark = s.notice_mark();
        super::emit_load_limit_notice(&mut s, "Parcels", 5, 5, 100);
        super::emit_editable_read_notes(&mut s, "Parcels", 0, None, None, Default::default());
        assert!(s.notices_since(mark).is_empty());

        // Rows skipped below LIMIT emit DroppedFeature without the misleading LIMIT notice.
        let mark = s.notice_mark();
        super::emit_load_limit_notice(&mut s, "Parcels", 3, 5, 100);
        super::emit_editable_read_notes(&mut s, "Parcels", 2, None, None, Default::default());
        let said = s.notices_since(mark);
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(said[0].loss(), Some(rustgis_data::loss::LossCode::DroppedFeature));
        assert!(said[0].text.starts_with("Parcels: 2 rows"), "{}", said[0].text);

        // Rows exceeding LIMIT emit both the DroppedOverLimit notice and the DroppedFeature notice.
        let mark = s.notice_mark();
        super::emit_load_limit_notice(&mut s, "Parcels", 99, 150, 100);
        super::emit_editable_read_notes(&mut s, "Parcels", 1, None, None, Default::default());
        let said = s.notices_since(mark);
        assert_eq!(said.len(), 2, "{said:?}");
        assert_eq!(said[0].loss(), Some(rustgis_data::loss::LossCode::DroppedOverLimit));
        assert!(said[0].text.contains("loaded 99 of 150 rows"), "{}", said[0].text);
        assert_eq!(said[1].loss(), Some(rustgis_data::loss::LossCode::DroppedFeature));
        assert!(said[1].text.starts_with("Parcels: 1 row"), "{}", said[1].text);

        // What else the read lost is said for the layer, with its code.
        let mark = s.notice_mark();
        let infinite = rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedZm, "1 feature had infinite heights");
        super::emit_editable_read_notes(&mut s, "Parcels", 0, None, None, [infinite].into_iter().collect());
        let said = s.notices_since(mark);
        assert!(said.len() == 1 && said[0].loss() == Some(rustgis_data::loss::LossCode::DroppedZm), "{said:?}");
        assert_eq!(said[0].text, "Parcels: 1 feature had infinite heights");
    }
}
