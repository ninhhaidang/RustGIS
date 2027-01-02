//! Desktop editing of one existing local GeoPackage feature table, saved atomically.

#[cfg(not(target_arch = "wasm32"))]
use super::{f, ps};
use crate::{CmdResult, CommandSpec as C, Session};
#[cfg(not(target_arch = "wasm32"))]
use rustgis_data::source::gpkg::edit::{EditTable, MAX_EDITABLE};
#[cfg(not(target_arch = "wasm32"))]
use rustgis_map::source::versions_of;
use serde_json::{Value, json};

pub fn commands() -> Vec<C> {
    vec![
        C::new("gpkg.addLayer", "Edit GeoPackage Table", "Home › Add › Add Data", add_layer).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files)).params(
            r#"{"path": "a GeoPackage file on this computer", "table"?: "its feature table (needed when it has several)", "limit"?: "the most rows (default and most: 100000)", "name"?: string}"#,
        ),
        C::new("gpkg.pendingEdits", "GeoPackage Edits", "Edit › Manage Edits", pending_edits).roles(&[]).effects(crate::policy::Effects::NONE).view()
            .params(r#"{"layer"?: "a layer added with gpkg.addLayer (default: the active one)"}"#),
        C::new("gpkg.saveEdits", "Save to GeoPackage", "Edit › Manage Edits", save_edits).inputs(edit_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved).with(crate::policy::Effect::Files))
            .params(r#"{"layer"?: "a layer added with gpkg.addLayer (default: the active one)"}"#),
        C::new("gpkg.discardEdits", "Discard GeoPackage Edits", "Edit › Manage Edits", discard_edits).inputs(edit_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .params(r#"{"layer"?: "a layer added with gpkg.addLayer (default: the active one)"}"#),
    ]
}

fn selected_edit<'a>(
    input: &super::InputContext<'a>,
    p: &Value,
) -> Result<(&'a rustgis_map::Layer, &'a rustgis_map::source::GpkgEdit), String> {
    let id = input.layer_id(p)?;
    let layer = input.map().layer(id).ok_or("no such layer")?;
    let edit = layer
        .gpkg
        .as_ref()
        .ok_or_else(|| format!("{}: not a GeoPackage layer loaded for editing (Home › Add Data › Edit GeoPackage Table…)", layer.name))?;
    Ok((layer, edit))
}

/// Binds the stored file and table that save and discard actually open.
fn edit_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let (layer, edit) = selected_edit(input, p)?;
    let mut inputs = super::Inputs::layers([(input.map(), layer)]);
    inputs.review_places.push(edit.path.clone());
    inputs.state = json!({"path": edit.path, "table": edit.table});
    inputs.file_places = Some(file_places(std::path::Path::new(&edit.path)));
    Ok(inputs)
}

/// SQLite can open companion files next to the database, including at the target of a link.
pub(super) fn file_places(path: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut paths = vec![path.to_path_buf()];
    let resolved = path.canonicalize().ok().filter(|resolved| resolved != path);
    for database in std::iter::once(path).chain(resolved.as_deref()) {
        for suffix in ["-journal", "-wal", "-shm"] {
            let mut file = database.as_os_str().to_os_string();
            file.push(suffix);
            paths.push(file.into());
        }
    }
    paths
}

/// What saving does with a row loaded with only some of its geometry's parts, or with its curves as
/// straight segments.
#[cfg(not(target_arch = "wasm32"))]
pub(super) const PARTS_KEPT: &str = "saving writes their edited attributes, but refuses an edited shape";

/// `note` of a table loaded for editing. One about curves also says what saving does with them.
#[cfg(not(target_arch = "wasm32"))]
fn editable_note(note: rustgis_data::loss::Note) -> rustgis_data::loss::Note {
    if note.loss == Some(rustgis_data::loss::LossCode::ApproximatedCurve) {
        note.map_text(|note| format!("{note}; {PARTS_KEPT}"))
    } else {
        note
    }
}

fn gpkg_layer(s: &Session, p: &Value) -> Result<(u32, String, rustgis_map::source::GpkgEdit), String> {
    let (layer, edit) = selected_edit(&super::InputSource::input_context(s), p)?;
    Ok((layer.id, layer.name.clone(), edit.clone()))
}

fn pending_edits(s: &mut Session, p: &Value) -> CmdResult {
    let (id, name, edit) = gpkg_layer(s, p)?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    let c = edit.versions.changes(l.dataset.features.rows());
    Ok(json!({"layer": name, "file": edit.path, "table": edit.table,
        "inserts": c.inserts.len(), "updates": c.updates.len(), "deletes": c.deletes.len(), "writable": edit.writable}))
}

/// Adds one feature table of a GeoPackage as an editable layer, framed on a map that shows nothing
/// yet.
fn add_layer(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, p);
        Err("GeoPackage tables are edited in the desktop app".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::path::Path;
        let path = ps(p, "path").map(str::trim).filter(|v| !v.is_empty()).ok_or("path is required")?;
        let path = Path::new(path);
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("gpkg")) {
            return Err(format!("{}: not a GeoPackage (.gpkg)", path.display()));
        }
        if !path.is_file() {
            return Err(format!("{}: no such file", path.display()));
        }
        let path = std::path::absolute(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        let err = |e: rustgis_data::DataError| format!("{file}: {e}");
        let table = match ps(p, "table").map(str::trim).filter(|t| !t.is_empty()) {
            Some(t) => t.to_string(),
            None => {
                let tables = rustgis_data::source::layers(&path).map_err(err)?;
                if tables.len() != 1 {
                    return Err(format!("{file}: {} feature tables ({}); choose one with table", tables.len(), tables.join(", ")));
                }
                tables.first().cloned().ok_or_else(|| format!("{file}: no feature tables"))?
            }
        };
        let src = EditTable::open(&path, &table).map_err(err)?;
        let limit = f(p, "limit").map_or(MAX_EDITABLE, |n| n.clamp(1.0, MAX_EDITABLE as f64) as usize);
        let editable = src.read_editable(limit).map_err(err)?;
        let name = ps(p, "name").map(str::trim).filter(|v| !v.is_empty()).unwrap_or(src.table()).to_string();
        let info = src.info();
        let mut ds = rustgis_data::Dataset::new(name.clone(), info.geometry_type, info.fields.clone());
        ds.crs = src.crs();
        // Held as the table holds it, in its own system.
        ds.held_in = src.coord_crs();
        ds.zm_dropped = info.zm_dropped;
        let path = path.to_string_lossy().into_owned();
        ds.source = Some(path.clone());
        let n = editable.features.len();
        let read = editable.versions.iter().copied().collect();
        let versions = versions_of(editable.features.iter().map(rustgis_data::Feature::as_row), &Default::default(), &read);
        ds.features = editable.features.into();
        ds.record_vertical(info.crs_block.clone());
        for note in &info.notes {
            s.say(note.clone().prefixed(&name));
        }
        if let Some(note) = gpkg_load_limit_note(n, editable.matched, limit) {
            s.say(note.prefixed(&name));
        }
        if let Some(note) = skipped_gpkg_note(editable.skipped) {
            s.say(note.prefixed(&name));
        }
        if let Some(note) = rustgis_data::source::unread_dates_note(&info.fields, &editable.unread_dates) {
            s.say(note.map_text(|note| format!("{name}: {note}; saving leaves them as they are unless they're edited")));
        }
        if let Some(note) = rustgis_data::source::rounded_dates_note(&info.fields, &editable.rounded_dates) {
            s.say(note.prefixed(&name));
        }
        if let Some(note) = rustgis_data::source::not_utf8_note(&info.fields, &editable.not_utf8, rustgis_data::source::GEOPACKAGE_TEXT) {
            s.say(note.prefixed(&name));
        }
        if let Some(note) = rustgis_data::source::part_kept_note(editable.part_kept) {
            s.say(note.map_text(|note| format!("{name}: {note}; {PARTS_KEPT}")));
        }
        for note in editable.notes {
            s.say(editable_note(note).prefixed(&name));
        }
        if !editable.writable {
            s.notify(format!("{name}: the file is read-only, so edits can't be saved to it"), false);
        }
        let empty_before = super::map_is_empty(s);
        let id = super::layer::add_dataset(s, ds);
        super::layer::say_missing_codes(s, Some(id));
        if let Some(l) = s.map_mut().layer_mut(id) {
            let (geometry_type, z, m) = src.declaration();
            l.gpkg = Some(rustgis_map::source::GpkgEdit {
                path,
                table: src.table().to_string(),
                key: src.key().to_string(),
                geometry: src.geometry_column().to_string(),
                srs_id: src.srs_id(),
                geometry_type: geometry_type.to_string(),
                z,
                m,
                revision: editable.revision,
                writable: editable.writable,
                limit,
                versions,
                not_whole: Some(editable.not_whole.into()),
            });
        }
        if empty_before && let Some(e) = s.map().layer(id).map(|l| l.extent()).filter(|e| !e.is_empty()) {
            s.zoom_to(&e);
        }
        Ok(json!({"layer": id, "features": n, "matched": editable.matched, "skipped": editable.skipped, "writable": editable.writable}))
    }
}

/// Makes every layer read in place from `table` of the GeoPackage at `path` (or from that file
/// with no table named) read it again, in every map: its rows were written (`rows` inserted and
/// deleted, which its count follows), or (with no `rows`) the table was made anew, so its fields
/// and system are read again too. Returns how many read
/// it again, and the layers that couldn't reopen it with why (each also keeps its error).
/// Replacement notes are reported immediately, including for callers without a frame loop.
pub(crate) fn reset_sources(s: &mut Session, path: &std::path::Path, table: &str, rows: Option<(u64, u64)>) -> (usize, Vec<String>) {
    let (mut n, mut failed) = (0, Vec::new());
    let mut notes = Vec::new();
    let canonical = std::fs::canonicalize(path).ok();
    #[cfg(unix)]
    let dev_ino = {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
    };
    let same_file = |p: &str| {
        #[cfg(unix)]
        if let Some(a) = dev_ino {
            use std::os::unix::fs::MetadataExt;
            if let Ok(m) = std::fs::metadata(p) {
                return (m.dev(), m.ino()) == a;
            }
        }
        match (canonical.as_ref(), std::fs::canonicalize(p).ok()) {
            (Some(a), Some(b)) => *a == b,
            _ => std::path::Path::new(p) == path,
        }
    };
    for map in &mut s.project.maps {
        for l in map.layers.iter_mut() {
            if let Some(source) = &mut l.source
                && source.table.as_deref().is_none_or(|t| t.eq_ignore_ascii_case(table))
                && source.path.as_deref().is_some_and(same_file)
            {
                if let Some((inserted, deleted)) = rows {
                    // Its rows were written: what reading them said may no longer hold.
                    source.forget_read_notes();
                    source.reset();
                    // One naming no table reads the file's first, which may be another one.
                    if source.info().is_some_and(|i| i.name.eq_ignore_ascii_case(table)) {
                        source.count_written(inserted, deleted);
                    }
                    n += 1;
                } else {
                    let reopened = l.refresh_replaced_source();
                    if let Some(source) = &mut l.source {
                        notes.extend(source.take_read_notes().into_iter().map(|note| note.prefixed(&l.name)));
                    }
                    match reopened {
                        Ok(()) => n += 1,
                        Err(e) => failed.push(format!("{} ({e})", l.name)),
                    }
                }
            }
        }
    }
    // Replacement notes must land with the command, including in callers without a frame loop.
    for note in notes {
        s.say(note);
    }
    (n, failed)
}

/// The layers loaded for editing from `table` of the GeoPackage at `path`, by name, in every map:
/// after the table is replaced they still hold its old rows (with their unsaved edits).
pub(crate) fn editing(s: &Session, path: &std::path::Path, table: &str) -> Vec<String> {
    let canonical = std::fs::canonicalize(path).ok();
    let same = |p: &str| match (canonical.as_ref(), std::fs::canonicalize(p).ok()) {
        (Some(a), Some(b)) => *a == b,
        _ => std::path::Path::new(p) == path,
    };
    let layers = s.project.maps.iter().flat_map(|m| m.layers.iter());
    layers
        .filter(|l| l.gpkg.as_ref().is_some_and(|g| g.table.eq_ignore_ascii_case(table) && same(&g.path)))
        .map(|l| l.name.clone())
        .collect()
}

/// `gpkg.saveEdits`: writes the layer's pending inserts, updates and deletes to its table in one
/// transaction, then says what the table didn't keep (dates in UTC or to the millisecond, fields without a column).
fn save_edits(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, p);
        Err("GeoPackage tables are edited in the desktop app".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::path::Path;
        let (id, name, edit) = gpkg_layer(s, p)?;
        let l = s.map().layer(id).ok_or("no such layer")?;
        let changes = edit.versions.changes(l.dataset.features.rows());
        let fields = l.dataset.fields.clone();
        if changes.is_empty() {
            s.notify(format!("{name}: no edits to save"), false);
            return Ok(json!({"saved": false, "inserted": 0, "updated": 0, "deleted": 0}));
        }
        let table = &edit.table;
        if s.saved_over.iter().any(|v| v.shares(&edit.versions)) {
            return Err(format!(
                "{name}: the layer is back before an edit saved to {table} (undone), so nothing was saved. Discard Edits loads the rows as they are now"
            ));
        }
        let path = Path::new(&edit.path);
        if !path.is_file() {
            return Err(format!("{name}: {} isn't there any more, so nothing was saved", edit.path));
        }
        if std::fs::metadata(path).is_ok_and(|m| m.permissions().readonly()) {
            return Err(format!("{name}: {} is read-only, so nothing was saved", edit.path));
        }
        let err = |e: rustgis_data::DataError| format!("{name}: nothing was saved to {table}: {e}");
        let src = EditTable::open(path, table).map_err(err)?;
        // `src` is opened just now, so its declaration is compared with the one loaded; the save
        // transaction then compares `src` with the table again before writing.
        let (geometry_type, z, m) = src.declaration();
        if !src.key().eq_ignore_ascii_case(&edit.key)
            || !src.geometry_column().eq_ignore_ascii_case(&edit.geometry)
            || src.srs_id() != edit.srs_id
            || !geometry_type.eq_ignore_ascii_case(&edit.geometry_type)
            || z != edit.z
            || m != edit.m
        {
            return Err(format!("{name}: {table} changed shape since it was loaded, so nothing was saved. Discard Edits loads it again"));
        }
        let rows = changes.insert_rows;
        let edits = rustgis_data::source::edits::Edits { updates: changes.updates, deletes: changes.deletes, inserts: changes.inserts };
        // In the system the layer holds its geometry in: the table's own, longitude/latitude for
        // a layer a project saved before RustGIS kept a table's own coordinates, or another,
        // converted straight to the table's; the rows read back come in that system too.
        // Its heights are converted too where the two say they are in different systems.
        let held = rustgis_data::source::edits::HeldIn::of(&s.map().layer(id).ok_or("no such layer")?.dataset);
        let saved_rows = match src.save(&edits, &fields, edit.versions.iter().map(|(key, _)| key), &edit.revision, held).map_err(err)? {
            Ok(saved) => saved,
            Err(conflicts) => {
                let mut said: Vec<String> = conflicts.iter().take(20).map(ToString::to_string).collect();
                if conflicts.len() > 20 {
                    said.push(format!("{} more", conflicts.len() - 20));
                }
                return Err(format!(
                    "{name}: nothing was saved to {table} in {}, {} conflicts: {}. Discard Edits loads the rows as they are now",
                    edit.path,
                    conflicts.len(),
                    said.join("; ")
                ));
            }
        };
        let saved = saved_rows.changes;
        let utc_dates = saved_rows.utc_dates;
        // The fields whose zone the save left out, as a table without rows for the note.
        let left_out = fields.iter().zip(&saved_rows.zone_left_out).filter(|(_, n)| **n > 0).map(|(f, _)| f.clone()).collect();
        let without_zones = rustgis_data::Dataset::new(&name, rustgis_data::GeometryType::None, left_out);
        let fine_dates = saved_rows.fine_dates;
        let rounded_dates = saved_rows.rounded_dates;
        let not_utf8 = saved_rows.not_utf8;
        let unread_dates = saved_rows.unread_dates;
        let part_kept = saved_rows.part_kept;
        let zm_written_over = saved_rows.zm_written_over;
        let bounds_exact = saved_rows.bounds_exact;
        let read_back = saved_rows.notes;
        let rows_written = (saved_rows.rows_added, saved_rows.rows_removed);
        let mut without_zm = saved_rows.zm_left_out;
        let mut stored: std::collections::HashMap<_, _> = saved_rows.features.into_iter().map(|f| (f.as_row().id(), f)).collect();
        let versions = saved.versions.iter().copied().collect();
        let mut moved_zm = 0usize;
        let mut removed_zm = 0usize;
        let mut replaced_zm = 0usize;
        // Whether a row has a height or measure of a kind the table is declared without.
        let only_here = |row: rustgis_data::RowRef<'_>| {
            let any = |values: Option<&[f64]>| values.is_some_and(|v| v.iter().any(|v| !v.is_nan()));
            row.zm().is_some_and(|zm| z == 0 && any(zm.z()) || m == 0 && any(zm.m()))
        };
        if let Some(l) = s.map_mut().layer_mut(id) {
            for (row, (_, key)) in rows.iter().zip(&saved.inserted) {
                l.dataset.features.set_id(*row, *key);
            }
            let mut geometry_changed = false;
            let submitted: std::collections::HashSet<u64> =
                edits.updates.iter().map(|(f, _)| f.as_row().id()).chain(saved.inserted.iter().map(|(_, key)| *key)).collect();
            let deleted: std::collections::HashSet<u64> = edits.deletes.iter().map(|(k, _)| *k).collect();
            if !saved_rows.removed.is_empty() {
                let selected: std::collections::HashSet<_> =
                    l.selection.iter().filter_map(|&row| l.dataset.features.row(row).map(|f| f.id())).collect();
                let before = l.dataset.features.len();
                // A row a trigger removed leaves the layer with it, and heights and measures the
                // table has no place for were only there: said here, unlike the rows the save itself
                // deletes, which were asked for.
                let removed = |id| saved_rows.removed.binary_search(&id).is_ok() && !deleted.contains(&id);
                removed_zm = l.dataset.features.rows().filter(|r| removed(r.id()) && only_here(*r)).count();
                without_zm.retain(|id, _| saved_rows.removed.binary_search(id).is_err());
                l.dataset.features.retain_rows(|f| saved_rows.removed.binary_search(&f.id()).is_err());
                if l.dataset.features.len() != before {
                    geometry_changed = true;
                    l.selection =
                        l.dataset.features.rows().enumerate().filter_map(|(row, f)| selected.contains(&f.id()).then_some(row)).collect();
                }
            }
            for i in 0..l.dataset.features.len() {
                let Some(local) = l.dataset.features.row(i) else { continue };
                let Some(mut row) = stored.remove(&local.id()) else { continue };
                geometry_changed |= row.as_row().geometry() != local.geometry();
                // Heights and measures the table wasn't given stay in the layer, as values it has no
                // column for do, where the table's geometry is the one the save wrote or left. A row a
                // trigger replaced under the same key, or whose geometry one changed, is as the table
                // has it: a value the layer's row had that is gone or another now is said.
                let left_out = match submitted.contains(&local.id()) {
                    true => without_zm.get(&local.id()).copied().unwrap_or_default(),
                    false => (z == 0, m == 0),
                };
                let replaced = saved_rows.replaced.binary_search(&local.id()).is_ok();
                let as_saved = !replaced && !saved_rows.geometry_by_trigger.contains(&local.id());
                let zm = row.take_left_out_zm(local, left_out, as_saved);
                if zm.lost {
                    *(if replaced { &mut replaced_zm } else { &mut moved_zm }) += 1;
                }
                if !zm.stays {
                    without_zm.remove(&local.id());
                }
                if let Ok(old) = l.dataset.features.replace_row(i, row) {
                    let (_, _, mut values) = old.into_parts();
                    for &field in &saved_rows.unstored_fields {
                        if let Some(value) = values.get_mut(field) {
                            l.dataset.features.set_value(i, field, std::mem::take(value));
                        }
                    }
                }
            }
            for (key, _) in &edits.deletes {
                if let Some(row) = stored.remove(key) {
                    l.dataset.features.push_row(row);
                    geometry_changed = true;
                }
            }
            if geometry_changed {
                l.touch_geometry();
            }
            let baseline = versions_of(l.dataset.features.rows(), &edit.versions, &versions);
            if let Some(g) = &mut l.gpkg {
                g.not_whole = rustgis_map::source::not_whole_after(edit.not_whole.as_ref(), &baseline, &saved);
                g.versions = baseline;
                g.revision = saved_rows.revision;
            }
        }
        s.saved_over.retain(rustgis_map::source::Versions::held_elsewhere);
        s.saved_over.push(edit.versions);
        s.database_saves.push(name.clone());
        reset_sources(s, path, table, Some(rows_written));
        let written = s.notice_mark();
        s.notify(
            format!(
                "{name}: saved to {table} in {}: {} new, {} changed, {} deleted",
                edit.path,
                saved.inserted.len(),
                saved.updated,
                saved.deleted
            ),
            false,
        );
        if !bounds_exact {
            s.notify(
                format!("{name}: {table} has a geometry RustGIS can't read, so the extent the file gives for the table may be missing or not exact"),
                false,
            );
        }
        if !saved.skipped_fields.is_empty() {
            // Their values aren't in the table: lost from the save.
            s.say(rustgis_data::loss::Note::loss(
                rustgis_data::loss::LossCode::DroppedValue,
                format!("{name}: {table} has no column for {}, so it wasn't saved", saved.skipped_fields.join(", ")),
            ));
        }
        if let Some(note) = super::saved_zm_note(without_zm.len(), (z != 0, m != 0), &super::saved_target(&name, table)) {
            s.say(note);
        }
        let by_trigger: Vec<String> = [
            (moved_zm, "had their geometry changed"),
            (removed_zm, "were removed from the table"),
            (replaced_zm, "were replaced with a new row"),
            (zm_written_over, "had the values a trigger gave them as another feature was saved written over with the layer's"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
        if !by_trigger.is_empty() {
            s.say(rustgis_data::loss::Note::loss(
                rustgis_data::loss::LossCode::DroppedZm,
                format!(
                    "{}: feature(s) lost Z or M values (heights or measures) to the table's triggers as they were saved: {}",
                    super::saved_target(&name, table),
                    by_trigger.join(", ")
                ),
            ));
        }
        if let Some(note) = rustgis_data::io::fine_dates_note(&fields, &fine_dates, &super::saved_target(&name, table)) {
            s.say(note);
        }
        if let Some(note) = rustgis_data::source::unread_dates_note(&fields, &unread_dates) {
            s.say(note.map_text(|note| format!("{}: {note}, when read back after the save", super::saved_target(&name, table))));
        }
        if let Some(note) = rustgis_data::source::rounded_dates_note(&fields, &rounded_dates) {
            s.say(note.map_text(|note| format!("{}: {note}, when read back after the save", super::saved_target(&name, table))));
        }
        if let Some(note) = rustgis_data::source::not_utf8_note(&fields, &not_utf8, rustgis_data::source::GEOPACKAGE_TEXT) {
            s.say(note.map_text(|note| format!("{}: {note}, when read back after the save", super::saved_target(&name, table))));
        }
        if let Some(note) = rustgis_data::source::part_kept_note(part_kept) {
            s.say(note.map_text(|note| format!("{}: {note}, when read back after the save", super::saved_target(&name, table))));
        }
        for note in read_back {
            s.say(note.map_text(|note| format!("{}: {note}, when read back after the save", super::saved_target(&name, table))));
        }
        if let Some(note) = rustgis_data::io::utc_dates_note(&fields, &utc_dates, &super::saved_target(&name, table)) {
            s.say(note);
        }
        if let Some(note) = rustgis_data::zones_left_out_note([&without_zones], &super::saved_target(&name, table)) {
            s.say(note);
        }
        s.retain_written_notices(written);
        Ok(json!({"saved": true, "inserted": saved.inserted.len(), "updated": saved.updated, "deleted": saved.deleted,
            "unchanged": saved.unchanged, "keys": saved.inserted.iter().map(|(_, k)| k.cast_signed()).collect::<Vec<_>>(), "skippedFields": saved.skipped_fields}))
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) struct Candidate {
    pub dataset: rustgis_data::Dataset,
    pub edit: rustgis_map::source::GpkgEdit,
    pub notes: rustgis_data::loss::Notes,
    pub matched: u64,
}

/// Read a fresh editable table and its save-concurrency baseline without touching the live layer.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn read_candidate(name: &str, edit: &rustgis_map::source::GpkgEdit) -> Result<Candidate, String> {
    let src = EditTable::open(std::path::Path::new(&edit.path), &edit.table).map_err(|e| format!("{}: {e}", edit.path))?;
    let limit = if edit.limit == 0 { MAX_EDITABLE } else { edit.limit.clamp(1, MAX_EDITABLE) };
    let editable = src.read_editable(limit).map_err(|e| format!("{}: {e}", edit.path))?;
    if editable.features.is_empty() && editable.skipped > 0 {
        return Err(format!("{}: no readable rows found in {} ({} rows could not be read)", edit.path, edit.table, editable.skipped));
    }
    let info = src.info();
    let mut ds = rustgis_data::Dataset::new(name, info.geometry_type, info.fields.clone());
    ds.crs = src.crs();
    ds.held_in = src.coord_crs();
    ds.source = Some(edit.path.clone());
    ds.zm_dropped = info.zm_dropped;
    ds.features = editable.features.into();
    ds.record_vertical(info.crs_block.clone());
    let read = editable.versions.iter().copied().collect();
    let (geometry_type, z, m) = src.declaration();
    let baseline = rustgis_map::source::GpkgEdit {
        key: src.key().into(),
        geometry: src.geometry_column().into(),
        srs_id: src.srs_id(),
        geometry_type: geometry_type.into(),
        z,
        m,
        revision: editable.revision,
        writable: editable.writable,
        versions: versions_of(ds.features.rows(), &Default::default(), &read),
        not_whole: Some(editable.not_whole.into()),
        ..edit.clone()
    };
    let mut notes = info.notes.clone();
    if let Some(note) = gpkg_load_limit_note(ds.features.len(), editable.matched, limit) {
        notes.push(note);
    }
    if let Some(note) = skipped_gpkg_note(editable.skipped) {
        notes.push(note);
    }
    if let Some(note) = rustgis_data::source::unread_dates_note(&info.fields, &editable.unread_dates) {
        notes.push(note.map_text(|note| format!("{note}; saving leaves them as they are unless they're edited")));
    }
    if let Some(note) = rustgis_data::source::rounded_dates_note(&info.fields, &editable.rounded_dates) {
        notes.push(note);
    }
    if let Some(note) = rustgis_data::source::not_utf8_note(&info.fields, &editable.not_utf8, rustgis_data::source::GEOPACKAGE_TEXT) {
        notes.push(note);
    }
    if let Some(note) = rustgis_data::source::part_kept_note(editable.part_kept) {
        notes.push(note.map_text(|note| format!("{note}; {PARTS_KEPT}")));
    }
    notes.extend(editable.notes.into_iter().map(editable_note));
    if !editable.writable {
        notes.push("the file is read-only, so edits can't be saved to it");
    }
    Ok(Candidate { dataset: ds, edit: baseline, notes, matched: editable.matched })
}

/// Refuses a table read again as the other kind than the layer held (#1971): one in the undefined
/// Cartesian system an older version held as longitude/latitude now reads as a local engineering
/// drawing, which the layer's map can't show.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn kind_kept(name: &str, held: &rustgis_data::Dataset, read: &rustgis_data::Dataset) -> Result<(), String> {
    if read.geometry_type == rustgis_data::GeometryType::None {
        return Ok(());
    }
    match held.coord_crs().engineering_mismatch(read.coord_crs()) {
        Some(why) => Err(format!("{name}: {why}; add the table again with Add Data")),
        None => Ok(()),
    }
}

fn discard_edits(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, p);
        Err("GeoPackage tables are edited in the desktop app".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let (id, name, edit) = gpkg_layer(s, p)?;
        let old = s.map().layer(id).ok_or("no such layer")?;
        let Candidate { mut dataset, edit: baseline, mut notes, matched } = read_candidate(&old.dataset.name, &edit)?;
        kind_kept(&name, &old.dataset, &dataset)?;
        let n = dataset.features.len();
        let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
        if l.dataset.geometry_type != dataset.geometry_type {
            l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol::default_for(dataset.geometry_type, id));
        }
        notes.extend(l.removed_source_fields_note(&dataset.fields).map(rustgis_data::loss::Note::plain));
        l.keep_field_settings(&mut dataset.fields);
        dataset.crs_block = rustgis_data::crs_block::CrsBlock::read_again(l.dataset.crs_block.as_ref(), dataset.crs_block.take());
        l.dataset = dataset;
        l.gpkg = Some(baseline);
        l.selection.clear();
        l.touch_geometry();
        l.touch_replacement();
        for note in notes {
            s.say(note.prefixed(&name));
        }
        s.notify(format!("{name}: edits discarded; {n} rows loaded again from {}", edit.table), false);
        Ok(json!({"features": n, "matched": matched}))
    }
}

/// Coded loss notice when a GeoPackage editable read matched more rows than `limit`; `None` when
/// every matching row fell within `limit`.
#[cfg(not(target_arch = "wasm32"))]
fn gpkg_load_limit_note(loaded: usize, matched: u64, limit: usize) -> Option<rustgis_data::loss::Note> {
    (matched > limit as u64).then(|| {
        rustgis_data::loss::Note::loss(
            rustgis_data::loss::LossCode::DroppedOverLimit,
            format!("loaded {loaded} of {matched} rows; the others aren't edited, and saving leaves them as they are"),
        )
    })
}

/// Coded loss notice for GeoPackage rows skipped because their geometry could not be read;
/// `None` when every row read cleanly.
#[cfg(not(target_arch = "wasm32"))]
fn skipped_gpkg_note(skipped: u64) -> Option<rustgis_data::loss::Note> {
    (skipped > 0).then(|| {
        let text = if skipped == 1 {
            "1 row with a geometry RustGIS can't read wasn't loaded; saving leaves it as it is".to_string()
        } else {
            format!("{skipped} rows with a geometry RustGIS can't read weren't loaded; saving leaves them as they are")
        };
        rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedFeature, text)
    })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::{gpkg_load_limit_note, skipped_gpkg_note};

    #[test]
    fn gpkg_skipped_rows_emit_dropped_feature_code_only_when_skipped() {
        assert!(skipped_gpkg_note(0).is_none());
        let one = skipped_gpkg_note(1).unwrap();
        assert_eq!(one.loss, Some(rustgis_data::loss::LossCode::DroppedFeature));
        assert!(one.text.contains("1 row") && one.text.contains("wasn't loaded"), "{}", one.text);
        let two = skipped_gpkg_note(2).unwrap();
        assert_eq!(two.loss, Some(rustgis_data::loss::LossCode::DroppedFeature));
        assert!(two.text.contains("2 rows") && two.text.contains("weren't loaded"), "{}", two.text);

        assert!(gpkg_load_limit_note(5, 5, 100).is_none());
        assert!(gpkg_load_limit_note(3, 5, 100).is_none());
        let over = gpkg_load_limit_note(99, 150, 100).unwrap();
        assert_eq!(over.loss, Some(rustgis_data::loss::LossCode::DroppedOverLimit));
        assert!(over.text.contains("loaded 99 of 150 rows"), "{}", over.text);
    }
}
