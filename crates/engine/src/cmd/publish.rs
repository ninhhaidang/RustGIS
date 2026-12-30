//! A layer kept in the project and the file it was read from: whether its edits and the file are
//! in step, and writing its edits back to the file (#1385).

use crate::{CmdResult, CommandSpec as C, Session};
use serde_json::Value;

/// File inspection, and publishing with an explicit edit effect but no automatic undo step:
/// undo cannot reverse the external write, so its committed sync record follows the file.
pub fn commands() -> Vec<C> {
    vec![
        C::new("source.syncState", "Source File State", "Data › Data Source", sync_state).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files)).view()
            .read_ahead("Source File State", false, |s, p, _| Ok(sync_ahead(s, p).into()))
            .params(
            r#"{"layer"?: "name|id (default: the active layer): one read whole from a Shapefile, .geojson or GeoParquet file"} — whether it has edits its file lacks ("edited"), the file changed since it was read ("sourceChanged"), both ("both") or neither ("inSync"), and which of the file's parts changed"#,
        ),
        C::new("source.publish", "Publish to Source", "Data › Data Source", |s, p| super::exports::write_here(s, p, "source.publish")).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files).with(crate::policy::Effect::Edits)).export("Publish to Source", publish_work).view().params(
            r#"{"layer"?: "name|id (default: the active layer): one read whole from a Shapefile, .geojson or GeoParquet file"} — writes the layer's edits back over its source; refused, with nothing written, when the source changed or a rewrite would lose data, metadata or number text. Shapefiles keep their code page, column layout and .prj; GeoJSON keeps its document kind, collection name and feature ids; GeoParquet keeps its version (2.0 with Parquet's GEOMETRY type and row-group statistics), columns' order, types and codecs, row-group size, metadata and row order, and is refused when it has columns RustGIS doesn't read (lists, maps, structs, binary, another geometry), types it doesn't write back as they were (decimals, unsigned integers, INT96), the layer's fields differ from its columns, or its geometry is Parquet's GEOGRAPHY type or holds geometry collections"#,
        ),
    ]
}

/// The layer's record of the file it was read from and that file's path, or why it has none
/// (it wasn't read whole from a Shapefile, `.geojson` file or GeoParquet, or its record was lost), or why
/// the file isn't opened (it isn't on this computer).
fn record(l: &rustgis_map::Layer) -> Result<(&rustgis_data::sync::Synced, &str), String> {
    let (Some(synced), Some(path)) = (&l.synced, &l.dataset.source) else {
        let source = l.dataset.source.as_deref();
        // A GeoParquet with no record: copied otherwise than as the file is, uploaded, read by web
        // address, or a record that failed. Which one isn't kept, so the reason isn't guessed.
        if source.is_some_and(super::layer::is_parquet_name) && !l.is_streamed() {
            return Err(format!(
                "{} keeps no record of the file it was read from, so it can't be published back; Export Features writes it to a file",
                l.name
            ));
        }
        if let Some(why) = source.filter(|_| !l.is_streamed()).and_then(past_publish_limit) {
            return Err(format!("{}: {why}", l.name));
        }
        if source.is_some_and(rustgis_data::sync::is_syncable) && !l.is_streamed() {
            return Err(format!(
                "{} has no record of its file as it was read (it was added before RustGIS kept one, a part of the file couldn't be read, or an older RustGIS saved the project): add the file again to compare it",
                l.name
            ));
        }
        return Err(format!(
            "{} wasn't read whole from a Shapefile, .geojson or GeoParquet file, so there's no file to compare it with",
            l.name
        ));
    };
    // A project from elsewhere names the path: only a local file of a kind a record is made for
    // is opened, never a network share (opening one can send the user's login to its host).
    if !local_file(path) {
        return Err(format!("{}: {path} isn't a Shapefile, .geojson or GeoParquet file on this computer, so it isn't checked", l.name));
    }
    Ok((synced, path.as_str()))
}

/// Why a layer read whole from the file at `path` keeps no record of it, when the file (a
/// Shapefile's `.dbf` too) is past what Publish to Source reads into memory
/// ([`rustgis_data::io::max_bytes`]): the layer opened, read from its file a part at a time, but
/// can't be compared with it or written back. `None` for a smaller one, and for a path that isn't
/// a local file of a kind a record is made for ([`local_file`]), which isn't looked at: a project
/// from elsewhere names it, and looking at a network share can send the user's login to its host.
pub(crate) fn past_publish_limit(path: &str) -> Option<String> {
    if !local_file(path) {
        return None;
    }
    let max = rustgis_data::io::max_bytes();
    let shp = path.to_ascii_lowercase().ends_with(".shp");
    let parts = std::iter::once(std::path::PathBuf::from(path)).chain(shp.then(|| std::path::Path::new(path).with_extension("dbf")));
    let len = parts.filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).max()?;
    (len > max).then(|| {
        format!(
            "{path} is {} MiB, past the {} MiB Publish to Source reads on this computer, so edits can't be written back to it; Export Features writes the layer to a new file",
            len.div_ceil(1 << 20),
            max >> 20
        )
    })
}

/// `source.publish`'s work, its inputs taken from the session ([`super::exports`]): writes layer
/// `p` names back over its source ([`rustgis_data::publish::shapefile`],
/// [`rustgis_data::publish::geojson`] or [`rustgis_data::publish::geoparquet`], which describe the
/// fidelity checks), when it has edits the file lacks. Its work grows with the file (hashed, read,
/// written twice in memory and read back): the desktop app runs it on a
/// thread of its own with progress and Cancel. Once written, the layer holds its rows as the file
/// reads them (the same, but for what a Shapefile can't tell apart: an empty text and no value),
/// and its record is of the files written and those rows, so it reads `inSync`; the project then
/// has a change to save.
pub(crate) fn publish_work(s: &Session, p: &Value) -> Result<super::exports::Work, String> {
    const WEB: &str = "the web app can't write files on this computer; publish from the desktop app";
    let id = s.layer_id(p)?;
    let l = s.map().layer(id).ok_or("the layer no longer exists")?;
    // The layer's own source is written, not a path a download could be named after.
    if s.downloads_files() {
        return Err(WEB.into());
    }
    let (synced, path) = record(l)?;
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (synced, path);
        Err(WEB.into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use super::exports::{Then, Wrote};
        // Without joined fields (#4161), which are never written to the file.
        let (synced, path, dataset, instance, name) =
            (synced.clone(), path.to_string(), l.own_dataset().into_owned(), l.instance_id(), l.name.clone());
        let shown = dataset.clone();
        Ok(Box::new(move || {
            // The digests the record needs, before anything is written, so Cancel can't leave a
            // written file without its record, kept for the publish, which takes them for the
            // rows read back when those are the layer's to the bit rather than hashing those
            // again. A layer held in its own system is hashed as held (no conversion), and in
            // longitude/latitude too only when its record is of that kind (an older release's
            // kept no native one), in the same pass. A record of a kind not hashed here (a held
            // layer read back in longitude/latitude) differs, so the layer takes what was read
            // back: refreshed, never out of step.
            let err = |e: rustgis_data::DataError| e.to_string();
            let lonlat = synced.native.is_none() || dataset.coord_crs() == rustgis_data::raster::Crs::LonLat;
            let known = rustgis_data::sync::Known::of(&dataset, lonlat).map_err(err)?;
            let lonlat_rows = known.rows();
            // As held: none for a layer held in longitude/latitude, which has no other system.
            let native_rows = known.native();
            let of_kind = |native: bool| if native { native_rows } else { lonlat_rows };
            let rows = of_kind(synced.native.is_some());
            let features = dataset.features.len();
            if rows == Some(synced.digest()) {
                let changed = synced.files.changed(std::path::Path::new(&path)).map_err(|e| e.to_string())?;
                if !changed.is_empty() {
                    return Err(format!(
                        "{path}: {} changed since {name} was read, and {name} has no edits to write: add the file again to read it as it is",
                        changed.join(", ")
                    ));
                }
                return Ok(Wrote {
                    answer: serde_json::json!({"layer": id, "path": path, "published": false, "features": features}),
                    diagnostics: Vec::new(),
                    refused_notes: Default::default(),
                    notes: [format!("{name} has no edits its file lacks, so {path} wasn't written")].into_iter().collect(),
                    written_path: None,
                    download: None,
                    then: None,
                    owner: None,
                    crs_used: Vec::new(),
                    crs_converted: Vec::new(),
                });
            }
            let lower = path.to_ascii_lowercase();
            let publish = if lower.ends_with(".shp") {
                rustgis_data::publish::shapefile_known
            } else if super::layer::is_parquet_name(&path) {
                rustgis_data::publish::geoparquet_known
            } else {
                rustgis_data::publish::geojson_known
            };
            let mut published = publish(&known, std::path::Path::new(&path), &synced).map_err(|e| e.to_string())?;
            published.notes.extend(rustgis_data::zones_left_out_note([&dataset], &path));
            // Already hashed before the files were placed: Cancel must not leave a successful
            // write without its sync record. Feature ids do not contribute to the digest.
            let new = rustgis_data::sync::Synced { files: published.files, rows: published.rows, native: published.native };
            // Unchanged when the file reads as the layer is: compared by the digest of the kind
            // the new record keeps, hashed above.
            let held = (of_kind(new.native.is_some()) != Some(new.digest())).then(|| {
                // The layer as the file now reads it, its features keeping their ids: move the
                // freshly read dataset in place rather than cloning every feature.
                let mut read = published.read;
                read.features.copy_ids_from(&dataset.features);
                for field in &mut read.fields {
                    if let Some(was) = dataset.fields.iter().find(|was| was.name == field.name) {
                        field.alias = was.alias.clone();
                        field.zone = was.zone;
                    }
                }
                // In the system the file is read in, which a layer a project saved before RustGIS
                // kept a file's own coordinates (held in longitude/latitude) takes with them.
                read.held_in = read.coord_crs();
                read
            });
            let (said, written_path) = (path.clone(), Some(path.clone()));
            let then: Then = Box::new(move |s: &mut Session, _: &mut Value| {
                let mark = s.notice_mark();
                s.remember_source_write(instance, said.clone(), new.clone());
                // The record follows the file: the layer read from it takes the record of what
                // was written, unless it was read again or its record changed meanwhile.
                let live = s.project.maps.iter_mut().flat_map(|m| m.layers.iter_mut()).find(|l| l.instance_id() == instance);
                match live {
                    Some(l) if l.synced.as_ref() == Some(&synced) && l.dataset.source.as_deref() == Some(said.as_str()) => {
                        l.synced = Some(new);
                        // Not edited meanwhile: it takes what the file holds (an empty text as no
                        // value, whole numbers as integers). Edited, it keeps its edits, which
                        // the file then lacks.
                        if let Some(held) = held
                            && super::join::own_unchanged(l, &shown)
                            && l.dataset.crs == shown.crs
                            && l.dataset.held_in == shown.held_in
                        {
                            // The rows as the file holds them: the joins are worked out for them.
                            l.detach_joins();
                            l.dataset.features = held.features;
                            l.dataset.fields = held.fields;
                            l.dataset.crs = held.crs;
                            l.dataset.held_in = held.held_in;
                            l.touch_geometry();
                        }
                        // For the new record too, rows taken or not: the desktop's autosave looks at
                        // the revision, and a publish landing from the background has no command
                        // to raise it.
                        s.revision = s.revision.wrapping_add(1);
                        s.mark_unsaved();
                    }
                    _ => s.warn(format!("{said} was written, but {name} changed while it was: add the file again to compare them")),
                }
                // Landing from the background has no command after it: the joined fields are back
                // before anything reads the layer.
                s.refresh_joins();
                s.notify_written(format!("Published {name} to {said}"));
                s.retain_written_notices(mark);
                Ok(())
            });
            Ok(Wrote {
                answer: serde_json::json!({"layer": id, "path": path, "published": true, "features": published.features}),
                diagnostics: Vec::new(),
                refused_notes: Default::default(),
                notes: published.notes,
                written_path,
                download: None,
                then: Some(then),
                owner: None,
                crs_used: Vec::new(),
                crs_converted: Vec::new(),
            })
        }))
    }
}

/// The key a check of layer `id`'s files made ahead is taken by (see [`super::reads`]).
#[cfg(not(target_arch = "wasm32"))]
fn ahead_key(id: u32) -> String {
    format!("syncState:{id}")
}

/// A check of a layer made ahead: the record, path and the layer's own rows checked (shared
/// with the layer, not copied), the rows' digest and what changed in the files.
#[cfg(not(target_arch = "wasm32"))]
struct Checked {
    synced: rustgis_data::sync::Synced,
    path: String,
    dataset: rustgis_data::Dataset,
    rows: Result<u64, String>,
    changed: Result<Vec<String>, String>,
    /// Keeps the rows hashed in Undo's memory budget while the check holds them (#4191).
    _retained: crate::undo_memory::ReadRows,
}

#[cfg(not(target_arch = "wasm32"))]
impl Checked {
    /// Whether it checked layer `l` as it is: the same record and path, and the same own rows
    /// (an edit copies what it writes; a join worked out again since writes none of them),
    /// fields and coordinate system.
    fn of(&self, l: &rustgis_map::Layer) -> bool {
        l.synced.as_ref() == Some(&self.synced)
            && l.dataset.source.as_deref() == Some(self.path.as_str())
            && super::join::own_unchanged(l, &self.dataset)
            && l.dataset.crs == self.dataset.crs
    }
}

/// The check `source.syncState` makes before it runs in the desktop app: every part of the
/// file read and hashed, and the layer's rows hashed, on a thread of its own with progress and
/// Cancel.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn sync_ahead(s: &Session, p: &Value) -> Option<super::reads::ReadWork> {
    let id = s.layer_id(p).ok()?;
    let l = s.map().layer(id)?;
    let (synced, path) = (l.synced.clone()?, l.dataset.source.clone().filter(|p| local_file(p))?);
    let dataset = l.own_dataset().into_owned();
    let retained = s.undo_memory.readers().retain(dataset.features.pieces().collect());
    Some(super::reads::ahead("Source File State", ahead_key(id), move || {
        let changed = synced.files.changed(std::path::Path::new(&path)).map_err(|e| e.to_string());
        let rows = synced.digest_of(&dataset).map_err(|e| e.to_string());
        Checked { synced, path, dataset, rows, changed, _retained: retained }
    }))
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn sync_ahead(_: &Session, _: &Value) -> Option<super::reads::ReadWork> {
    None
}

/// Compares the layer and the file it was read from, each with the record of them made when it
/// was read: whether the layer's rows differ from the rows read (edits the file lacks), and which
/// parts of the file differ from the parts read. It doesn't compare the layer with the file as
/// it is now, so the same edit made to both shows as `both`. Each part of the size recorded is
/// read and hashed, and the rows are hashed, so the work grows with the file. The desktop app
/// does it on a thread of its own first ([`sync_ahead`]), with progress and **Cancel**, and the
/// command takes that check as it lands; when the layer changed meanwhile it says so rather than
/// check again here, which would hold the window. The assistant, scripts and the command line
/// check where they ask.
fn sync_state(s: &mut Session, p: &Value) -> CmdResult {
    let id = s.layer_id(p)?;
    let l = s.map().layer(id).ok_or("the layer no longer exists")?;
    let (synced, path) = record(l)?;
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (synced, path);
        Err("the web app can't read files on this computer".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let (was, synced, path) = (synced.digest(), synced.clone(), path.to_string());
        let ahead = super::reads::take::<Checked>(s, &ahead_key(id));
        let l = s.map().layer(id).ok_or("the layer no longer exists")?;
        let (rows, changed) = match ahead {
            Some(checked) if checked.of(l) => (checked.rows?, checked.changed?),
            // Checking again here would hold the window: the check made on its thread is dropped.
            Some(_) => return Err("the layer or its file's record changed while it was checked: check again".into()),
            None => (
                synced.digest_of(&l.own_dataset()).map_err(|e| e.to_string())?,
                synced.files.changed(std::path::Path::new(&path)).map_err(|e| e.to_string())?,
            ),
        };
        let edited = rows != was;
        let state = match (edited, !changed.is_empty()) {
            (false, false) => "inSync",
            (true, false) => "edited",
            (false, true) => "sourceChanged",
            (true, true) => "both",
        };
        Ok(serde_json::json!({"layer": id, "path": path, "state": state, "edited": edited, "changed": changed}))
    }
}

/// Whether `path` names a file on this computer a record is made for: a Shapefile, `.geojson` or GeoParquet
/// file, not an address, a database or a network share (`\\host\share`, `//host/share`,
/// `/\host\share`, `\\?\UNC\host\share`). Windows' long form of a local path (`\\?\C:\…`) is one
/// on this computer. A `file://` address isn't one: the record's file is opened by the path as
/// written, so the path checked here is the one opened. The desktop's Layers pane marks the same
/// layers this publishes.
pub fn local_file(path: &str) -> bool {
    if rustgis_map::paths::local_path(path) != path {
        return false;
    }
    let b = path.as_bytes();
    let sep = |i: usize| b.get(i).is_some_and(|c| matches!(c, b'/' | b'\\'));
    // Windows takes any two leading separators, of either kind, for a network share, unless they
    // begin the long form of a path on a drive.
    let drive = b.get(2) == Some(&b'?') && sep(3) && b.get(4).is_some_and(u8::is_ascii_alphabetic) && b.get(5) == Some(&b':') && sep(6);
    let share = sep(0) && sep(1) && !drive;
    rustgis_map::paths::is_local(path) && rustgis_data::sync::is_syncable(path) && !share
}
