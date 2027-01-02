//! Undoable replacement of linked local data without replacing the layer.

use crate::{CmdResult, CommandSpec as C, Session};
use serde_json::Value;
#[cfg(not(target_arch = "wasm32"))]
use serde_json::json;

#[cfg(target_arch = "wasm32")]
use super::reads::{no_read as prepare_reload, no_read as prepare_repair, no_read as prepare_archive};

#[cfg(not(target_arch = "wasm32"))]
fn prepare_reload(s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    Ok(reload_ahead(s, p).into())
}

#[cfg(not(target_arch = "wasm32"))]
fn prepare_repair(s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    Ok(repair_ahead(s, p).into())
}

#[cfg(not(target_arch = "wasm32"))]
fn prepare_archive(s: &mut Session, p: &Value, ctx: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    Ok(Some(archive_ahead(s, ctx.command, p)).into())
}

pub fn commands() -> Vec<C> {
    vec![
        C::new("layer.repairSource", "Repair Data Source", "Data › Data Source", repair_source).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .read_ahead("Repair Data Source", false, prepare_repair)
            .params(
            r#"{"layer"?: name|id (default: the active layer), "path": "the file or folder (a Zarr store, a File Geodatabase) the layer's data moved to", "table"?: "the dataset in a GeoPackage, GDAL or DuckDB file, or a raster's subdataset (default: the one the layer reads now)"}"#),
        C::new("layer.reloadData", "Reload Data", "Data › Data Source", reload_data).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .read_ahead("Reload Data", false, prepare_reload)
            .params(
            r#"{"layer"?: "name|id (default: the active layer). Manually rereads linked local data, retaining presentation. Folder sources are not monitored; snapshots must be added again.", "discardEdits"?: "bool (default: false): explicitly discard pending GeoPackage edits. Undo restores in-memory edits and configuration, not overwritten files or historical streamed contents."}"#),
        C::new("map.repairTiles", "Repair Tile Archive", "Layers", repair_tiles).inputs(archive_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .scoped_read(crate::ScopedRead::Native)
            .read_ahead("Repair Data Source", true, prepare_archive)
            .params(
            r#"{"name"?: text | "index"?: number (0 = top) | "id"?: catalog id, "path": "the .pmtiles or .mbtiles file the archive moved to"}"#),
        C::new("map.reloadTiles", "Reload Tile Archive", "Layers", reload_tiles).inputs(archive_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .scoped_read(crate::ScopedRead::Native)
            .read_ahead("Reload Data", true, prepare_archive)
            .params(
            r#"{"name": text | "index": number (0 = top) | "id": catalog id} (give one selector) — rereads a local PMTiles or MBTiles archive at its linked path, keeping its presentation; undo cannot restore overwritten file contents"#),
    ]
}

/// Freeze the executor's selected archive without reading it or resolving a replacement path.
fn archive_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let i = super::tiles::find(input, p)?.ok_or("name, index or id is required")?;
    Ok(super::tiles::tile_inputs(input.map(), [i]))
}

#[cfg(not(target_arch = "wasm32"))]
fn replacement(p: &Value) -> Result<String, String> {
    let path = super::layer::s_req(p, "path")?.trim();
    if !rustgis_map::paths::is_local(path) {
        return Err(format!("{path}: give a file or folder on this computer (web addresses and databases aren't repaired here)"));
    }
    let path = rustgis_map::paths::local_path(path);
    let full = std::path::absolute(path).map_err(|e| format!("{path}: {e}"))?.display().to_string();
    if !std::path::Path::new(&full).exists() {
        return Err(format!("{full}: there's no such file or folder"));
    }
    Ok(full)
}

/// Reopens linked data after compatibility checks; undo restores the source and any reset label moves.
fn repair_source(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, p);
        Err("the web app can't link to files on this computer: add the file again with Add Data".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let prepared = super::reads::take::<Result<Prepared, String>>(s, "layer.repairSource");
        let id = s.layer_id(p)?;
        let full = replacement(p)?;
        let table = super::ps(p, "table").map(str::trim).filter(|t| !t.is_empty());
        let l = s.map().layer(id).ok_or("the layer no longer exists")?;
        if l.linked_file().is_none() {
            return Err(format!(
                "{}'s data is kept in the project or read from a database or web address: there's no file to repair",
                l.name
            ));
        }
        replace_linked(s, id, &full, table, prepared)?;
        Ok(json!({"layer": id, "path": full, "table": s.map().layer(id).and_then(|l| l.linked_table())}))
    }
}

/// Manual reload deliberately does not infer a link from a snapshot's historical dataset.source.
fn reload_data(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, p);
        Err("the web app can't reload local files on this computer: add the file again with Add Data".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        // Consume the private payload even if the caller changed targets: a stale read must
        // never silently become a second, synchronous read.
        let prepared = super::reads::take::<Result<Prepared, String>>(s, "layer.reloadData");
        let id = s.layer_id(p)?;
        let prepared = match prepared {
            Some(result) => result?,
            None => prepare(reload_input(s, p)?)?,
        };
        let path = prepared.input.path.clone();
        let table = prepared.input.table.clone();
        let result = if prepared.input.id != id || prepared.input.discard != (super::b(p, "discardEdits") == Some(true)) {
            Err("the reload target or discard confirmation changed while reading; retry Reload Data".into())
        } else {
            install(s, prepared, true)
        };
        result.map_err(|why: String| {
            let layer = s.map().layer(id);
            let hint = if layer.is_some_and(|l| l.gpkg.is_some()) {
                "Correct the file and retry Reload Data, or add the table again with Add Data."
            } else {
                "Retry Reload Data or use Repair Data Source."
            };
            format!(
                "{} ({path}): reload failed; existing data and configuration retained. {hint} {why}",
                layer.map_or("Layer", |l| l.name.as_str())
            )
        })?;
        s.notify(format!("{}: data reloaded from {path}", s.map().layer(id).map_or("Layer", |l| l.name.as_str())), false);
        Ok(json!({"layer": id, "path": path, "table": table}))
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct Input {
    id: u32,
    instance: u64,
    linked_file: Option<String>,
    linked_table: Option<String>,
    kind: (bool, bool, bool),
    source: Snapshot,
    slider: Option<rustgis_map::time::TimeSlider>,
    path: String,
    table: Option<String>,
    discard: bool,
}

#[cfg(not(target_arch = "wasm32"))]
enum Snapshot {
    Vector {
        source: Box<rustgis_map::source::SourceLayer>,
        fields: Vec<rustgis_data::Field>,
    },
    Raster(Box<rustgis_map::RasterLayer>),
    Editable {
        name: String,
        edit: Box<rustgis_map::source::GpkgEdit>,
        features: rustgis_data::Features,
        fields: Vec<rustgis_data::Field>,
        geometry: rustgis_data::GeometryType,
    },
}

#[cfg(not(target_arch = "wasm32"))]
enum Candidate {
    Vector(Box<rustgis_map::source::SourceLayer>),
    Raster(Box<rustgis_map::RasterLayer>),
    Editable(Box<super::gpkg::Candidate>),
}

#[cfg(not(target_arch = "wasm32"))]
struct Prepared {
    input: Input,
    candidate: Candidate,
}

#[cfg(not(target_arch = "wasm32"))]
fn reload_input(s: &Session, p: &Value) -> Result<Input, String> {
    let id = s.layer_id(p)?;
    let l = s.map().layer(id).ok_or("the layer no longer exists")?;
    let path = l.gpkg.as_ref().map(|g| g.path.as_str()).or_else(|| l.linked_file())
        .filter(|p| rustgis_map::paths::is_local(p))
        .ok_or_else(|| format!("{}: no linked local source to reload. Add snapshots again with Add Data; use database discard or remote refresh for server data", l.name))?
        .to_string();
    let discard = super::b(p, "discardEdits") == Some(true);
    if let Some(edit) = &l.gpkg {
        let changes = edit.versions.changes(l.dataset.features.rows());
        if !changes.is_empty() && !discard {
            return Err(format!(
                "{}: {} has {} inserts, {} updates and {} deletes pending; nothing was reloaded or saved. Confirm Discard Edits and Reload, or pass discardEdits:true",
                l.name,
                path,
                changes.inserts.len(),
                changes.updates.len(),
                changes.deletes.len()
            ));
        }
    }
    let table = l.gpkg.as_ref().map(|g| g.table.clone()).or_else(|| l.linked_table().map(String::from));
    capture(s, id, path, table, discard)
}

/// Capture the source and schema needed to prepare and validate a replacement.
#[cfg(not(target_arch = "wasm32"))]
fn capture(s: &Session, id: u32, path: String, table: Option<String>, discard: bool) -> Result<Input, String> {
    let l = s.map().layer(id).ok_or("the layer no longer exists")?;
    let source = if let Some(edit) = &l.gpkg {
        Snapshot::Editable {
            name: l.dataset.name.clone(),
            edit: Box::new(edit.clone()),
            features: l.dataset.features.clone(),
            fields: l.dataset.fields.clone(),
            geometry: l.dataset.geometry_type,
        }
    } else if let Some(raster) = &l.raster {
        Snapshot::Raster(Box::new(raster.clone()))
    } else {
        Snapshot::Vector {
            source: Box::new(l.source.as_ref().ok_or("the layer has no linked source")?.clone()),
            fields: l.dataset.fields.clone(),
        }
    };
    Ok(Input {
        id,
        instance: l.instance_id(),
        linked_file: l.linked_file().map(String::from),
        linked_table: l.linked_table().map(String::from),
        kind: (l.raster.is_some(), l.source.is_some(), l.gpkg.is_some()),
        source,
        slider: if l.raster.is_some() { s.map().time.clone() } else { None },
        path,
        table,
        discard,
    })
}

/// Only source reads/conversion run on the worker. Installation uses the live presentation.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn reload_ahead(s: &Session, p: &Value) -> Option<super::reads::ReadWork> {
    let input = reload_input(s, p);
    Some(super::reads::ahead("Reload Data", "layer.reloadData".into(), move || input.and_then(prepare)))
}

/// Repair validates the replacement on the same cancellable worker path as Reload Data.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn repair_ahead(s: &Session, p: &Value) -> Option<super::reads::ReadWork> {
    let input = (|| {
        let id = s.layer_id(p)?;
        let layer = s.map().layer(id).ok_or("the layer no longer exists")?;
        if layer.linked_file().is_none() {
            return Err(format!(
                "{}'s data is kept in the project or read from a database or web address: there's no file to repair",
                layer.name
            ));
        }
        let path = replacement(p)?;
        let table = super::ps(p, "table").map(str::trim).filter(|t| !t.is_empty()).map(String::from);
        capture(s, id, path, table, false)
    })();
    Some(super::reads::ahead("Repair Data Source", "layer.repairSource".into(), move || input.and_then(prepare)))
}

/// Layer repair and layer reload (inline and ahead) share candidate construction and installation policy.
#[cfg(not(target_arch = "wasm32"))]
fn prepare(input: Input) -> Result<Prepared, String> {
    let candidate = match &input.source {
        Snapshot::Editable { name, edit, .. } => Candidate::Editable(Box::new(super::gpkg::read_candidate(name, edit)?)),
        Snapshot::Raster(rl) => {
            let new = if rl.time_zarr.is_some() {
                let mut new = super::zarr::relink_following(input.slider.as_ref(), rl, &input.path)?;
                new.reset_replacement_read();
                new
            } else {
                rl.relinked(&input.path, input.table.as_deref())?
            };
            Candidate::Raster(Box::new(new))
        }
        Snapshot::Vector { source, fields } => {
            Candidate::Vector(Box::new(source.relinked_for_fields(&input.path, input.table.as_deref(), fields)?))
        }
    };
    Ok(Prepared { input, candidate })
}

/// Installs a matching prepared repair once; rejected or stale candidates never trigger a reread.
#[cfg(not(target_arch = "wasm32"))]
fn replace_linked(
    s: &mut Session,
    id: u32,
    path: &str,
    table: Option<&str>,
    prepared: Option<Result<Prepared, String>>,
) -> Result<(), String> {
    let prepared = match prepared {
        Some(result) => result?,
        None => prepare(capture(s, id, path.into(), table.map(String::from), false)?)?,
    };
    if prepared.input.id != id || prepared.input.path != path || prepared.input.table.as_deref() != table {
        return Err("the repair target changed while reading; retry Repair Data Source".into());
    }
    // Reload keeps a selected branch that has become empty. Repair instead chooses a new
    // source: rows exclusively of another family are not a compatible replacement.
    if let Candidate::Vector(new) = &prepared.candidate
        && let Some(origin) = &new.duckdb
        && let Some(info) = new.info()
        && info.count == Some(0)
        && let Some(note) = other_family_only(&info.notes)
    {
        return Err(format!(
            "{path}: the replacement table contains no {}; {}. The layer was not changed",
            origin.family.label(),
            note.text
        ));
    }
    install(s, prepared, false)
}

/// The note saying DuckDB left out rows of another geometry type, found by what it counts, not
/// its words: for a replacement that holds none of the layer's own, it is why Repair refuses.
#[cfg(not(target_arch = "wasm32"))]
fn other_family_only(notes: &rustgis_data::loss::Notes) -> Option<&rustgis_data::loss::Note> {
    use rustgis_data::loss::{Counted, Finder};
    notes.iter().find(|note| {
        // A definite count: one that is unknown says only that rows may have been left out.
        note.tally
            .as_ref()
            .is_some_and(|t| t.by == Finder::Duckdb && t.counted == Counted::OtherGeometryType && t.count.is_some_and(|n| n > 0))
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn install(s: &mut Session, prepared: Prepared, reloading: bool) -> Result<(), String> {
    let Prepared { input, candidate } = prepared;
    let id = input.id;
    let l = s.map().layer(id).ok_or("the layer no longer exists")?;
    let stale = || "the source, configuration or pending edits changed while reading; nothing was discarded. Retry Reload Data".to_string();
    if l.instance_id() != input.instance
        || l.linked_file() != input.linked_file.as_deref()
        || l.linked_table() != input.linked_table.as_deref()
        || (l.raster.is_some(), l.source.is_some(), l.gpkg.is_some()) != input.kind
    {
        return Err(stale());
    }
    match candidate {
        Candidate::Raster(mut new) => {
            let current = l.raster.as_ref().ok_or_else(stale)?;
            let Snapshot::Raster(prior) = &input.source else { return Err(stale()) };
            let same_pixels =
                match (current.preview_ok("tracking the reloaded allocation"), prior.preview_ok("tracking the reloaded allocation")) {
                    (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
                    (None, None) => true,
                    _ => false,
                };
            if current.path != prior.path
                || current.in_place != prior.in_place
                || !current.same_opening(prior)
                || current.subdataset != prior.subdataset
                || current.crs != prior.crs
                || current.placement != prior.placement
                || current.georef != prior.georef
                || current.style != prior.style
                || current.embedded != prior.embedded
                || current.file_name != prior.file_name
                || current.time_zarr != prior.time_zarr
                || !same_pixels
                || s.map().time != input.slider
            {
                return Err(stale());
            }
            let name = l.name.clone();
            // A file read again as the other kind than its map's (#1971) is refused, the layer left
            // as it was.
            let drawing = s.map().projection == rustgis_map::Projection::Engineering;
            if let Some(why) = super::navigate::raster_kind_refused(drawing, &input.path, &new) {
                return Err(why);
            }
            super::raster::read_notices(s, &name, &mut new, None);
            // A reloaded Zarr store: reads begun before it are not joined by its new requests.
            if let Some(zt) = &new.time_zarr {
                s.zarr_reads.forget_shared(Some(&zt.store));
            }
            let l = s.map_mut().layer_mut(id).ok_or("the layer no longer exists")?;
            let old = l.raster.replace(*new);
            l.selection.clear();
            l.touch_geometry();
            if let Some(old) = old {
                s.settle_replaced_raster(old, "reloaded before it landed");
            }
        }
        Candidate::Vector(new) => {
            let (Some(current), Snapshot::Vector { source: prior, fields }) = (&l.source, &input.source) else { return Err(stale()) };
            if l.gpkg.is_some()
                || !current.same_opening(prior)
                || current.path != prior.path
                || current.table != prior.table
                || current.shapefile_crs != prior.shapefile_crs
                || current.lidar_crs != prior.lidar_crs
                || current.parquet_crs != prior.parquet_crs
                || current.dbf_encoding != prior.dbf_encoding
                || current.embedded != prior.embedded
                || current.file_name != prior.file_name
                || current.gdal != prior.gdal
                || current.duckdb != prior.duckdb
                || current.postgis != prior.postgis
                || current.mysql != prior.mysql
                || current.sqlserver != prior.sqlserver
            {
                return Err(stale());
            }
            let info = new.info().ok_or_else(|| format!("{}: the source did not open", input.path))?;
            if info.format == "GeoJSON" && l.dataset.fields != *fields {
                return Err(stale());
            }
            compatible(l, info.geometry_type, &info.fields, &input.path)?;
            let mut notes = info.notes.clone();
            notes.extend(l.removed_source_fields_note(&info.fields).map(rustgis_data::loss::Note::plain));
            let (before, when) = match prior.info().and_then(|i| i.count).filter(|_| !prior.is_schema_refused()) {
                Some(count) => (Some(count), if reloading { "before reloading" } else { "before" }),
                None => (prior.saved_count, "when the project was saved"),
            };
            notes.extend(rustgis_map::source::fewer_features_note(info.count, before, when));
            let moved = s.map_mut().layer_mut(id).ok_or("the layer no longer exists")?.replace_source(*new);
            reset_labels(s, id, moved);
            let name = s.map().layer(id).map_or_else(|| "Layer".to_string(), |l| l.name.clone());
            for note in notes {
                s.say(note.prefixed(&name));
            }
        }
        Candidate::Editable(new) => {
            let super::gpkg::Candidate { mut dataset, edit, mut notes, .. } = *new;
            let (Some(current), Snapshot::Editable { edit: prior, features, fields, geometry, .. }) = (&l.gpkg, &input.source) else {
                return Err(stale());
            };
            if current != prior.as_ref()
                || !current.versions.shares(&prior.versions)
                || !l.dataset.features.shares(features)
                || l.dataset.fields != *fields
                || l.dataset.geometry_type != *geometry
            {
                return Err(stale());
            }
            compatible_editable(s.map(), l, &dataset, &input.path)?;
            super::gpkg::kind_kept(&l.name, &l.dataset, &dataset)?;
            let l = s.map_mut().layer_mut(id).ok_or("the layer no longer exists")?;
            notes.extend(l.removed_source_fields_note(&dataset.fields).map(rustgis_data::loss::Note::plain));
            let before = u64::try_from(prior.versions.len()).ok();
            let now = u64::try_from(dataset.features.len()).ok();
            let when = if reloading { "before reloading" } else { "before" };
            notes.extend(rustgis_map::source::fewer_features_note(now, before, when));
            l.keep_field_settings(&mut dataset.fields);
            let moved = l.labels.in_order().map(|class| class.moved.len()).sum();
            l.labels.default.moved.clear();
            l.labels.classes.iter_mut().for_each(|class| class.moved.clear());
            if l.dataset.geometry_type == rustgis_data::GeometryType::None
                && dataset.geometry_type != rustgis_data::GeometryType::None
                && let rustgis_map::Renderer::Single(sym) = &l.renderer
                && let Some(seed) = sym.default_seed(rustgis_data::GeometryType::None)
            {
                l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol::default_for(dataset.geometry_type, seed));
            }
            dataset.name.clone_from(&l.dataset.name);
            dataset.crs_block = rustgis_data::crs_block::CrsBlock::read_again(l.dataset.crs_block.as_ref(), dataset.crs_block.take());
            l.dataset = dataset;
            l.touch_replacement();
            l.gpkg = Some(edit);
            l.selection.clear();
            l.touch_geometry();
            reset_labels(s, id, moved);
            let name = s.map().layer(id).map_or_else(|| "Layer".to_string(), |l| l.name.clone());
            for note in notes {
                s.say(note.prefixed(&name));
            }
        }
    }
    if let Some(name) = s.map().layer(id).map(|l| l.name.clone()) {
        s.database_saves.push(name);
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn reset_labels(s: &mut Session, id: u32, moved: usize) {
    // A partial lock hides all labels not named in it, so reset the entire lock, as repair does.
    let locked = s.map().label_lock.as_ref().map_or(0, Vec::len);
    let anchors = s.map().label_lock_line_anchors.len();
    s.map_mut().label_lock = None;
    s.map_mut().label_lock_line_anchors.clear();
    if moved > 0 {
        let name = s.map().layer(id).map_or("Layer", |l| l.name.as_str());
        s.notify(format!("{moved} saved label move(s) reset in {name}: replacement data may reuse feature ids; undo restores them"), false);
    }
    if locked > 0 || anchors > 0 {
        let map = s.map();
        let layer = map.layer(id).map_or("Layer", |l| l.name.as_str());
        s.notify(format!(
            "{}: {locked} locked label placement(s) and {anchors} line anchor(s) reset across the map after replacing {layer}'s data; undo restores them",
            map.name
        ), false);
    }
}

/// What reading `name` as a field comes to when `after` replaces `before`: `None` when it reads the
/// same field (the one of that name, or the only one of that name ignoring case in both), else the
/// field it read and the field it would read, such as `keep` for `KEEP` once `KEEP` is gone.
/// A field `after` lacks is not said here: the callers report it.
#[cfg(not(target_arch = "wasm32"))]
fn moved_to(before: &rustgis_data::Dataset, after: &rustgis_data::Dataset, name: &str) -> Option<String> {
    let was = before.fields.get(before.field_index(name)?)?;
    let now = after.fields.get(after.field_index(&was.name)?)?;
    let alike = |d: &rustgis_data::Dataset| d.fields.iter().filter(|f| f.name.eq_ignore_ascii_case(&was.name)).count();
    (now.name != was.name && (alike(before) > 1 || alike(after) > 1)).then(|| format!("`{}` becomes `{}`", was.name, now.name))
}

#[cfg(not(target_arch = "wasm32"))]
fn compatible_editable(map: &rustgis_map::Map, l: &rustgis_map::Layer, dataset: &rustgis_data::Dataset, path: &str) -> Result<(), String> {
    compatible(l, dataset.geometry_type, &dataset.fields, path)?;
    // Guides use resident lines only. Match the renderer's first layer of this
    // name and check the live classes, even if labels are temporarily hidden.
    if map.layer_by_name(&l.name).is_none_or(|first| first.id != l.id) {
        return Ok(());
    }
    for labelled in &map.layers {
        for guide in labelled.labels.in_order().filter_map(|class| class.guide.as_ref()) {
            let Some(key) = guide.field.as_deref() else { continue };
            if !guide.layer.eq_ignore_ascii_case(&l.name) || l.dataset.field_index(key).is_none() {
                continue;
            }
            let reason = if dataset.field_index(key).is_none() {
                format!("no field `{key}`")
            } else if let Some(change) = moved_to(&l.dataset, dataset, key) {
                change
            } else {
                continue;
            };
            return Err(format!(
                "{path}: {reason}. Labels on {} use `{key}` to match lines on {}. Choose a file that keeps that field.",
                labelled.name, l.name
            ));
        }
    }
    Ok(())
}

/// Check configured fields and expressions against declarations, not rows: valid empty data works.
#[cfg(not(target_arch = "wasm32"))]
fn compatible(
    l: &rustgis_map::Layer,
    geometry: rustgis_data::GeometryType,
    fields: &[rustgis_data::Field],
    path: &str,
) -> Result<(), String> {
    use rustgis_data::{Dataset, GeometryType, query};
    if l.dataset.geometry_type != GeometryType::None && geometry != l.dataset.geometry_type {
        return Err(format!(
            "{path} holds {} features; {} draws {} features: choose a file of {} features",
            geometry.label(),
            l.name,
            l.dataset.geometry_type.label(),
            l.dataset.geometry_type.label()
        ));
    }
    // Check even hidden classes: turning labels back on must still work.
    use rustgis_map::FieldRead;
    let mut required = Vec::new();
    let mut numeric = Vec::new();
    for field in l.named_fields().chain(l.labels.in_order().flat_map(|class| class.named_fields())) {
        match field {
            FieldRead::Fallback(_) => continue,
            FieldRead::Number(name) => numeric.push(name),
            FieldRead::Value(_) => {}
        }
        required.push(field.name());
    }
    let candidate = Dataset::new("", geometry, fields.to_vec());
    // A name reads the first field it matches ignoring case, as the engine reads it everywhere.
    let read_before = |name: &str| l.dataset.field_index(name).and_then(|i| l.dataset.fields.get(i));
    required.retain(|f| read_before(f).is_some());
    required.sort_unstable();
    required.dedup();
    let missing: Vec<_> = required.iter().copied().filter(|f| candidate.field_index(f).is_none()).collect();
    if !missing.is_empty() {
        return Err(format!(
            "{path} has no field {}, which {}'s symbology, labels or time slider use: choose a file that has them",
            missing.join(", "),
            l.name
        ));
    }
    let moved: Vec<String> = required.iter().filter_map(|f| moved_to(&l.dataset, &candidate, f)).collect();
    if !moved.is_empty() {
        return Err(format!(
            "{path}: {}'s symbology, labels or time slider would read another field than they do now ({}): choose a file that keeps those fields",
            l.name,
            moved.join(", ")
        ));
    }
    // And what a priority reads (#4826), which would rank none by text such as "1,200".
    let ranks: Vec<_> = l.labels.in_order().filter_map(|c| query::parse_fields(c.priority.as_deref()?, &l.dataset).ok()).collect();
    let ranking = |i: usize| ranks.iter().any(|e| query::reads_field(e, i));
    numeric.extend(l.dataset.fields.iter().enumerate().filter(|(i, _)| ranking(*i)).map(|(_, f)| f.name.as_str()));
    numeric.retain(|name| read_before(name).is_some_and(|f| f.ty.is_numeric()));
    numeric.sort_unstable();
    numeric.dedup();
    let changed: Vec<_> = numeric
        .into_iter()
        .filter(|name| candidate.field_index(name).and_then(|i| candidate.fields.get(i)).is_some_and(|f| !f.ty.is_numeric()))
        .collect();
    if !changed.is_empty() {
        return Err(format!(
            "{path}: field {} must remain numeric for {}'s symbology, rotation, extrusion, diagrams, callout lines or label priorities; choose a source with numeric declarations",
            changed.join(", "),
            l.name
        ));
    }
    // Nor can a priority rank by text that is dates now, as Convert Field to Dates refuses.
    let now_dates = |i: usize| {
        let Some(was) = l.dataset.fields.get(i) else { return false };
        !was.ty.is_temporal() && candidate.field_index(&was.name).and_then(|j| candidate.fields.get(j)).is_some_and(|f| f.ty.is_temporal())
    };
    if let Some(f) = ranks.iter().find_map(|e| query::given_field(e, &now_dates)).and_then(|i| l.dataset.fields.get(i)) {
        return Err(format!(
            "{path}: field {} holds dates, which {}'s label priorities can't rank by; choose a file that keeps its type",
            f.name, l.name
        ));
    }
    let check = |expression: &str| -> Result<(), String> {
        // Existing broken expressions are not newly invalidated by replacing the source.
        if let Ok(before) = query::parse_fields(expression, &l.dataset) {
            match query::parse_fields(expression, &candidate) {
                Err(why) => {
                    return Err(format!(
                        "{path} doesn't fit {}'s configured expression `{expression}` ({why}): choose a file that has its fields",
                        l.name
                    ));
                }
                Ok(_) => {
                    let names: Vec<&str> = (l.dataset.fields.iter().enumerate())
                        .filter(|(i, _)| query::reads_field(&before, *i))
                        .map(|(_, f)| f.name.as_str())
                        .collect();
                    // (A field named like a literal, `null`, would otherwise read as the literal.)
                    let gone: Vec<&str> = names.iter().copied().filter(|n| candidate.field_index(n).is_none()).collect();
                    if !gone.is_empty() {
                        return Err(format!(
                            "{path} has no field {}, which {}'s configured expression `{expression}` reads: choose a file that has its fields",
                            gone.join(", "),
                            l.name
                        ));
                    }
                    let moved: Vec<String> = names.into_iter().filter_map(|n| moved_to(&l.dataset, &candidate, n)).collect();
                    if !moved.is_empty() {
                        return Err(format!(
                            "{path}: {}'s configured expression `{expression}` would read another field than it does now ({}): choose a file that keeps those fields",
                            l.name,
                            moved.join(", ")
                        ));
                    }
                }
            }
        }
        Ok(())
    };
    // A heat map's weight (a field or an expression) must still read; a numeric field it reads
    // must stay numeric (#882 piece 8b).
    let weight = l.aggregation.as_ref().and_then(|a| a.heat.as_ref()).and_then(|h| h.weight.as_deref());
    if let Some(w) = weight
        && let Ok(e) = query::parse_fields(w, &l.dataset)
    {
        // Every field it reads stays (a field named like a literal, `null`, would otherwise read
        // as the literal), and one that holds numbers keeps holding them.
        let reads: Vec<&rustgis_data::Field> =
            l.dataset.fields.iter().enumerate().filter(|(i, _)| query::reads_field(&e, *i)).map(|(_, f)| f).collect();
        let now = |name: &str| candidate.field_index(name).and_then(|j| candidate.fields.get(j));
        let gone: Vec<&str> = reads.iter().filter(|f| now(&f.name).is_none()).map(|f| f.name.as_str()).collect();
        if !gone.is_empty() {
            return Err(format!(
                "{path} has no field {}, which {}'s heat map weight reads: choose a file that has them",
                gone.join(", "),
                l.name
            ));
        }
        let text: Vec<&str> = reads
            .iter()
            .filter(|f| f.ty.is_numeric() && now(&f.name).is_some_and(|g| !g.ty.is_numeric()))
            .map(|f| f.name.as_str())
            .collect();
        if !text.is_empty() {
            return Err(format!(
                "{path}: field {} must remain numeric for {}'s heat map weight; choose a source with numeric declarations",
                text.join(", "),
                l.name
            ));
        }
    }
    for e in [weight, l.renderer.expression(), l.definition_query.as_deref()].into_iter().flatten().chain(l.symbol_by.texts()) {
        check(e)?;
    }
    for filter in &l.display_filters {
        check(&filter.where_)?;
    }
    for class in l.labels.in_order() {
        for e in class.expressions() {
            check(e)?;
        }
    }
    Ok(())
}

/// `map.repairTiles`: relinks a local PMTiles or MBTiles archive after validating the new file.
/// The desktop's menus and direct attached MCP calls validate it on the read queue's worker
/// ([`super::reads`]) and land the prepared result here. Called any other way (a notebook cell, a
/// task step, a script, the CLI), it validates inline on the caller's thread, like Add Data and
/// Reload Data, because those callers run their commands in order and the next may depend on it.
fn repair_tiles(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, p);
        Err("the web app can't link to files on this computer: add the file again with Add Data".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let prepared = super::reads::take::<Result<ReadArchive, String>>(s, "map.repairTiles");
        let i = super::tiles::find(s, p)?.ok_or("name, index or id is required")?;
        let t = s.map().tiles.get(i).ok_or("the tile layer no longer exists")?;
        if t.archive_file().is_none() {
            return Err(format!("{}: only a tile archive read from a file (PMTiles or MBTiles) can be repaired", t.name));
        }
        let full = replacement(p).map_err(|e| format!("{e}; correct the file and retry Repair Data Source"))?;
        let new = archive_candidate_after_read(t, &full, s.map().instance_id(), prepared)?;
        rustgis_render::rustgis_tiles::cache::reload_archive(&t.url);
        // The replacement path may already have been drawn by another layer.
        if t.url != full {
            rustgis_render::rustgis_tiles::cache::reload_archive(&full);
        }
        let slot = s.map_mut().tiles.get_mut(i).ok_or("the tile layer no longer exists")?;
        *slot = new;
        let tile_name = slot.name.clone();
        s.database_saves.push(tile_name);
        Ok(json!({"index": i, "path": full}))
    }
}

/// Repair and reload share one validation policy. Reading a candidate must not evict retained
/// tiles/metadata or reuse a connection to an archive replaced at the same path.
#[cfg(not(target_arch = "wasm32"))]
fn archive_candidate(t: &rustgis_map::TileLayer, path: &str) -> Result<rustgis_map::TileLayer, String> {
    use rustgis_render::rustgis_tiles::{mbtiles, pmtiles};
    let mut new = t.clone();
    // Another file than its own keeps the open guard of the run that names it, as a raster
    // relinked to another file does. Its own file, read again, keeps the guard it had; unlike a
    // raster's, it is checked under the run's guard as it is read again here (#4005).
    if t.archive_file() != Some(path) {
        new.open_guard = rustgis_data::open_guard::Kept::now();
    }
    new.url = path.to_string();
    new.error = None;
    new.repair()?;
    let vector = match new.kind {
        rustgis_map::TileKind::MbTiles => mbtiles::read_info_local(path)?.format.is_vector(),
        _ => pmtiles::read_info_local(path)?.tile_type.is_vector(),
    };
    if (!t.layers.is_empty() || !t.style_layers.is_empty()) && !vector {
        return Err(format!(
            "{path} holds raster tiles; {} draws vector tiles with its own layers or style: choose a vector tile archive",
            t.name
        ));
    }
    Ok(new)
}

#[cfg(not(target_arch = "wasm32"))]
struct ValidatedArchive {
    layer: rustgis_map::TileLayer,
    observation: crate::observe::Observation,
}

#[cfg(not(target_arch = "wasm32"))]
fn observed_candidate(t: &rustgis_map::TileLayer, path: &str) -> Result<ValidatedArchive, String> {
    // Keep the archive reader's path boundary ahead of the new metadata I/O too.
    rustgis_map::tiles::check_path(path, if t.kind == rustgis_map::TileKind::MbTiles { "mbtiles" } else { "pmtiles" })?;
    let observation = crate::observe::Observation::archive(path)?;
    let layer = archive_candidate(t, path)?;
    observation.unchanged_archive(path)?;
    Ok(ValidatedArchive { layer, observation })
}

#[cfg(not(target_arch = "wasm32"))]
struct ReadArchive {
    map: u64,
    original: rustgis_map::TileLayer,
    path: String,
    result: Result<ValidatedArchive, String>,
}

/// Fresh validation for the desktop's single read worker; nothing is installed or invalidated.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn archive_ahead(s: &Session, command: &str, p: &Value) -> super::reads::ReadWork {
    let request = (|| {
        let i = super::tiles::find(s, p)?.ok_or("name, index or id is required")?;
        let t = s.map().tiles.get(i).ok_or("the tile layer no longer exists")?;
        let linked = t.archive_file().ok_or("only a linked local PMTiles or MBTiles archive can be reloaded or repaired")?;
        let path = if command == "map.repairTiles" { replacement(p)? } else { linked.to_string() };
        Ok::<_, String>((s.map().instance_id(), t.clone(), path))
    })();
    let name = if command == "map.repairTiles" { "Repair Data Source" } else { "Reload Data" };
    super::reads::ahead(name, command.to_string(), move || {
        request.map(|(map, original, path)| {
            let result = observed_candidate(&original, &path);
            ReadArchive { map, original, path, result }
        })
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn archive_candidate_after_read(
    t: &rustgis_map::TileLayer,
    path: &str,
    map: u64,
    prepared: Option<Result<ReadArchive, String>>,
) -> Result<rustgis_map::TileLayer, String> {
    let candidate = if let Some(prepared) = prepared {
        let prepared = prepared?;
        if prepared.map != map || prepared.original != *t || prepared.path != path {
            return Err("the archive or its settings changed while it was read; retry the command".into());
        }
        prepared.result?
    } else {
        observed_candidate(t, path)?
    };
    candidate.observation.unchanged_archive(path)?;
    Ok(candidate.layer)
}

/// `map.reloadTiles`: rereads a local PMTiles or MBTiles archive at its linked path. The desktop's
/// menus and direct attached MCP calls validate it on the read queue's worker ([`super::reads`])
/// and land the prepared result here. Called any other way (a notebook cell, a task step, a
/// script, the CLI), it validates inline on the caller's thread, like Add Data and Reload Data,
/// because those callers run their commands in order and the next may depend on it.
fn reload_tiles(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, p);
        Err("the web app can't reload files on this computer: add the file again with Add Data".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let prepared = super::reads::take::<Result<ReadArchive, String>>(s, "map.reloadTiles");
        let i = super::tiles::find(s, p)?.ok_or("name, index or id is required")?;
        let t = s.map().tiles.get(i).ok_or("the tile layer no longer exists")?;
        let path = t.archive_file().ok_or_else(|| {
            format!(
                "{}: Reload Data needs a linked local PMTiles or MBTiles file; add snapshots/uploads again, or use Reload Web Layers for web addresses",
                t.name
            )
        })?.to_string();
        let new = archive_candidate_after_read(t, &path, s.map().instance_id(), prepared).map_err(|e| {
            format!("{} ({path}): {e}; correct the file and retry Reload Data, or use Repair Data Source if it moved", t.name)
        })?;
        let cancel_view = s.style_view.as_ref().is_some_and(|(pending, _, map)| {
            *map == s.map().instance_id()
                && pending.kind == t.kind
                && pending.url == t.url
                && pending.bounds == t.bounds
                && pending.id == t.id
        });
        rustgis_render::rustgis_tiles::cache::reload_archive(&path);
        let slot = s.map_mut().tiles.get_mut(i).ok_or("the tile layer no longer exists")?;
        *slot = new;
        let tile_name = slot.name.clone();
        let message = format!("Reloaded {tile_name} from {path}; undo cannot restore overwritten file contents");
        s.database_saves.push(tile_name);
        if cancel_view {
            s.style_view = None;
        }
        s.notify(message, false);
        Ok(json!({"index": i, "path": path}))
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use rustgis_data::loss::{Counted, Finder, Note, Notes, Tally};

    #[test]
    fn a_replacement_must_keep_the_key_on_the_guide_lines() {
        use rustgis_data::{Dataset, Field, FieldType, GeometryType};

        let mut map = rustgis_map::Map::new("Routes");
        let key = |name| Field::new(name, FieldType::Text);
        let lines = |fields| Dataset::new("Lines", GeometryType::Polyline, fields);
        let id = map.add_dataset(lines(vec![key("KEEP"), key("keep")]));
        map.layer_mut(id).unwrap().labels.default.field.clear();
        let stops = map.add_dataset(Dataset::new("Stops", GeometryType::Point, vec![key("KEEP")]));
        map.layer_mut(stops).unwrap().labels.default.guide =
            Some(rustgis_map::LabelGuide { layer: "lines".into(), field: Some("KEEP".into()) });
        let check = |map: &rustgis_map::Map, fields| super::compatible_editable(map, map.layer(id).unwrap(), &lines(fields), "new.gpkg");
        assert!(check(&map, vec![key("KEEP")]).is_ok());
        let missing = check(&map, vec![]).unwrap_err();
        assert!(missing.contains("KEEP") && missing.contains("Stops"), "{missing}");
        let moved = check(&map, vec![key("keep")]).unwrap_err();
        assert!(moved.contains("`KEEP` becomes `keep`"), "{moved}");
        map.layer_mut(stops).unwrap().labels.default.guide.as_mut().unwrap().field = None;
        assert!(check(&map, vec![]).is_ok());
    }

    #[test]
    fn a_replacement_must_keep_the_label_guide_key() {
        use rustgis_data::{Dataset, Field, FieldType, GeometryType};
        use rustgis_map::symbology::LabelGuide;

        let name = Field::new("name", FieldType::Text);
        let key = Field::new("route", FieldType::Text);
        let ds = Dataset::new("stops", GeometryType::Point, vec![name.clone(), key.clone()]);
        let mut layer = rustgis_map::Layer::new(1, ds);
        layer.labels.default.field = "name".into();
        layer.labels.default.guide = Some(LabelGuide { layer: "lines".into(), field: Some("route".into()) });
        let check = |layer: &rustgis_map::Layer, fields: &[Field]| super::compatible(layer, GeometryType::Point, fields, "stops.fgb");
        assert!(check(&layer, &[name.clone(), key]).is_ok());
        let missing = check(&layer, std::slice::from_ref(&name)).unwrap_err();
        assert!(missing.contains("route"), "{missing}");
        layer.labels.default.guide = Some(LabelGuide { layer: "lines".into(), field: None });
        assert!(check(&layer, &[name]).is_ok());
    }

    #[test]
    fn a_replacement_without_the_callout_line_fields_is_refused() {
        use rustgis_data::{Dataset, Field, FieldType, GeometryType};
        let fields = |names: &[&str]| names.iter().map(|n| Field::new(*n, FieldType::Double)).collect::<Vec<_>>();
        let mut ds = Dataset::new("lines", GeometryType::Point, fields(&["name", "FROM_X", "FROM_Y"]));
        ds.fields[0] = Field::new("name", FieldType::Text);
        let mut layer = rustgis_map::Layer::new(1, ds);
        layer.labels.default.field = "name".into();
        layer.labels.default.callout_from = Some(["FROM_X".into(), "FROM_Y".into()]);
        layer.labels.default.callout = Some(60.0);
        let with = fields(&["name", "FROM_X", "FROM_Y"]);
        assert!(super::compatible(&layer, GeometryType::Point, &with, "kept.fgb").is_ok());
        let without = fields(&["name"]);
        let refused = super::compatible(&layer, GeometryType::Point, &without, "lost.fgb").unwrap_err();
        assert!(refused.contains("FROM_X") && refused.contains("FROM_Y"), "{refused}");
    }

    #[test]
    fn a_replacement_without_the_line_fields_is_accepted_when_callouts_are_off() {
        use rustgis_data::{Dataset, Field, FieldType, GeometryType};
        let mut ds = Dataset::new(
            "lines",
            GeometryType::Point,
            vec![Field::new("name", FieldType::Text), Field::new("FROM_X", FieldType::Double), Field::new("FROM_Y", FieldType::Double)],
        );
        ds.fields[0] = Field::new("name", FieldType::Text);
        let mut layer = rustgis_map::Layer::new(1, ds);
        layer.labels.default.field = "name".into();
        layer.labels.default.callout_from = Some(["FROM_X".into(), "FROM_Y".into()]);
        let without = vec![Field::new("name", FieldType::Text)];
        layer.labels.default.callout = None;
        assert!(super::compatible(&layer, GeometryType::Point, &without, "off.fgb").is_ok(), "no line is drawn, so no fields are needed");
        layer.labels.default.callout = Some(60.0);
        assert!(super::compatible(&layer, GeometryType::Point, &without, "on.fgb").is_err());
    }

    #[test]
    fn a_replacement_that_makes_a_callout_line_field_text_is_refused() {
        use rustgis_data::{Dataset, Field, FieldType, GeometryType};
        let mut fields =
            vec![Field::new("name", FieldType::Text), Field::new("FROM_X", FieldType::Double), Field::new("FROM_Y", FieldType::Double)];
        let mut layer = rustgis_map::Layer::new(1, Dataset::new("lines", GeometryType::Point, fields.clone()));
        layer.labels.default.field = "name".into();
        layer.labels.default.callout_from = Some(["FROM_X".into(), "FROM_Y".into()]);
        layer.labels.default.callout = Some(60.0);
        fields[1] = Field::new("FROM_X", FieldType::Text);
        let refused = super::compatible(&layer, GeometryType::Point, &fields, "text.fgb").unwrap_err();
        assert!(refused.contains("FROM_X") && refused.contains("callout lines"), "{refused}");
    }

    /// A label priority (#4826) keeps its source to files with its field, still numeric.
    #[test]
    fn a_replacement_that_a_label_priority_cannot_rank_by_is_refused() {
        use rustgis_data::{Dataset, Field, FieldType, GeometryType};
        let mut fields = vec![Field::new("name", FieldType::Text), Field::new("people", FieldType::Integer)];
        let mut layer = rustgis_map::Layer::new(1, Dataset::new("towns", GeometryType::Point, fields.clone()));
        layer.labels.default.field = "name".into();
        layer.labels.default.priority = Some("\"people\"".into());
        assert!(super::compatible(&layer, GeometryType::Point, &fields, "kept.fgb").is_ok());
        assert!(super::compatible(&layer, GeometryType::Point, &fields[..1], "lost.fgb").unwrap_err().contains("people"));
        fields[1] = Field::new("people", FieldType::Text);
        let refused = super::compatible(&layer, GeometryType::Point, &fields, "text.fgb").unwrap_err();
        assert!(refused.contains("field people must remain numeric") && refused.contains("label priorities"), "{refused}");
        // Text that reads as a number ("20240101") ranks, and dates don't; a number worked out from
        // the field still does.
        let code = |ty| [Field::new("name", FieldType::Text), Field::new("code", ty)];
        layer.dataset = Dataset::new("towns", GeometryType::Point, code(FieldType::Text).to_vec());
        for (by, kept) in [("code", false), ("coalesce(code, 0)", false), ("length(code)", true)] {
            layer.labels.default.priority = Some(by.into());
            assert!(super::compatible(&layer, GeometryType::Point, &code(FieldType::Text), "text.fgb").is_ok(), "{by}");
            let dates = super::compatible(&layer, GeometryType::Point, &code(FieldType::Date), "dates.fgb");
            assert_eq!(dates.is_ok(), kept, "{by}: {dates:?}");
        }
        // A field named as a literal, in any class: without it the expression would read the literal.
        let fields = [Field::new("name", FieldType::Text), Field::new("null", FieldType::Integer)];
        layer.dataset = Dataset::new("towns", GeometryType::Point, fields.to_vec());
        layer.labels.default.priority = None;
        let by = Some("case when null > 1 then 100 else 0 end".into());
        layer.labels.classes = vec![rustgis_map::LabelClass { name: "Big".into(), priority: by, ..layer.labels.default.clone() }];
        assert!(super::compatible(&layer, GeometryType::Point, &fields, "kept.fgb").is_ok());
        let refused = super::compatible(&layer, GeometryType::Point, &fields[..1], "lost.fgb").unwrap_err();
        assert!(refused.contains("has no field null"), "{refused}");
    }

    #[test]
    fn a_replacement_of_another_geometry_type_is_found_by_its_tally_not_its_words() {
        let left_out = |n| Note::tallied(None, Tally::new(Finder::Duckdb, Counted::OtherGeometryType, Some(n)));
        let notes: Notes = [Note::plain("a plain note"), left_out(2).map_text(|_| "reworded".into())].into_iter().collect();
        assert_eq!(super::other_family_only(&notes).map(|n| n.text.as_str()), Some("reworded"));
        let words_only: Notes = ["DuckDB: 2 rows of another geometry type were left out"].into_iter().collect();
        assert!(super::other_family_only(&words_only).is_none(), "the words alone decide nothing");
        let gdal: Notes = [Note::tallied(None, Tally::new(Finder::Gdal, Counted::OtherGeometryType, Some(2)))].into_iter().collect();
        assert!(super::other_family_only(&gdal).is_none());
    }
}
