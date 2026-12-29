//! Every feature of a layer, for a command whose result stands for the whole layer (a model
//! trained from it, a classification): a layer read in place holds only the features of the
//! last view, so its source is read whole, as Load All Features reads it, and the rows that
//! couldn't be read are said. As for an in-memory layer, every row is read, whatever the layer's
//! definition query.

use rustgis_data::Dataset;
use rustgis_map::{Layer, Unreadable};

use crate::Session;

/// A layer's rows to read whole, taken when the command starts and read where its work runs
/// (on another thread for one the app runs in the background).
pub(crate) struct Whole {
    /// The layer's name, for what is said of the read.
    name: String,
    rows: Rows,
}

enum Rows {
    /// A layer in memory: its features, which are all of them (shared, not copied).
    Held(Dataset),
    /// A layer read in place: a copy of it, its own read of the source to make.
    Source(Box<Layer>),
}

/// The rows of a layer's source that a whole read couldn't read and left out, and the values in
/// its date fields that weren't dates.
#[derive(Clone)]
pub(crate) struct Unread {
    layer: String,
    rows: usize,
    dates: Option<rustgis_data::loss::Note>,
    rounded: Option<rustgis_data::loss::Note>,
    messages: rustgis_data::loss::Notes,
}

impl Whole {
    /// `l`'s rows, to read with [`Whole::read`].
    pub(crate) fn of(l: &Layer) -> Self {
        let rows = if let Some(source) = &l.source {
            // What a whole read needs of the layer (its source, and the name, fields, type and
            // marks the read keeps), not the view's features and caches.
            let ds = &l.dataset;
            let mut header = Dataset::new(ds.name.clone(), ds.geometry_type, ds.fields.clone());
            header.zm_dropped = ds.zm_dropped;
            header.source = ds.source.clone();
            header.crs_block = ds.crs_block.clone();
            let mut copy = Layer::new(l.id, header);
            let mut source = source.clone();
            // Its own read: the live layer keeps the one under way for its view.
            source.detach_read();
            copy.source = Some(source);
            Rows::Source(Box::new(copy))
        } else {
            Rows::Held(l.dataset.clone())
        };
        Whole { name: l.name.clone(), rows }
    }

    /// Every feature in the system the layer holds its coordinates in ([`Dataset::coord_crs`]: its
    /// work tests places there, none of them converted), with the fields the layer lists (so a
    /// field's index in the layer is its index here), and the rows of its source that couldn't be
    /// read. A source read a chunk at a time looks at Cancel between chunks; one read at once (a
    /// GeoJSON file, a database table) is a single step that doesn't, as for Load All Features.
    pub(crate) fn read(self) -> Result<(Dataset, Unread), String> {
        let Whole { name, rows } = self;
        let (ds, unread) = match rows {
            Rows::Held(ds) => (ds, Unreadable::default()),
            Rows::Source(l) => l.load_all_counted().map_err(|e| rustgis_data::error::ErrorCode::with_context(&e, &name))?,
        };
        Ok((ds, Unread::of(name, unread)))
    }
}

impl Unread {
    /// What a whole read of `layer` couldn't read, to say.
    pub(crate) fn of(layer: String, unread: Unreadable) -> Self {
        Unread { layer, rows: unread.rows, dates: unread.dates, rounded: unread.rounded, messages: unread.messages }
    }

    /// Says the rows left out, as Load All Features says them, the dates read as null and the
    /// date-times rounded to the microsecond (nothing when there were none).
    pub(crate) fn say(&self, s: &mut Session) {
        if self.rows > 0 {
            s.say(unread_note(&self.layer, self.rows));
        }
        for note in [&self.dates, &self.rounded].into_iter().flatten() {
            s.say(note.clone().prefixed(&self.layer));
        }
        for message in &self.messages {
            s.say(message.clone());
        }
    }

    /// What [`Unread::say`] says, as lines: for a tool's messages.
    pub(crate) fn lines(&self) -> rustgis_data::loss::Notes {
        let rows = (self.rows > 0).then(|| unread_note(&self.layer, self.rows));
        let dates = [&self.dates, &self.rounded].into_iter().flatten().map(|n| n.clone().prefixed(&self.layer));
        let mut lines: rustgis_data::loss::Notes = rows.into_iter().chain(dates).collect();
        lines.extend(self.messages.iter().cloned());
        lines
    }

    /// `error`, with the rows left out when there were any: they may be why it failed.
    pub(crate) fn explain(&self, error: String) -> String {
        if self.rows == 0 { error } else { format!("{error} ({})", unread_notice(&self.layer, self.rows)) }
    }
}

/// A whole read made before its command runs ([`super::reads`]): the source it read, the fields
/// the layer listed then, and what it read with the number of rows that couldn't be read.
pub(crate) type ReadAhead = (rustgis_map::source::SourceLayer, Vec<rustgis_data::Field>, Result<(Dataset, Unreadable), String>);

/// The key the whole read of `l` made ahead is taken by.
fn ahead_key(l: &Layer) -> String {
    format!("whole:{}", l.instance_id())
}

/// A whole read of a layer read in place, set up when its command starts and made where its work
/// runs, on a copy of the layer with a read of the source of its own.
pub(crate) struct Pending {
    copy: Layer,
    source: rustgis_map::source::SourceLayer,
    fields: Vec<rustgis_data::Field>,
}

impl Pending {
    /// `l`'s whole read, or `None` for a layer in memory.
    pub(crate) fn of(l: &Layer) -> Option<Self> {
        // Checked before the copy: a layer in memory has no whole read to make.
        l.source.as_ref()?;
        let mut copy = l.clone();
        let source = copy.source.as_mut()?;
        // Its own read: the live layer keeps the one under way.
        source.detach_read();
        let source = source.clone();
        Some(Pending { copy, source, fields: l.dataset.fields.clone() })
    }

    /// Reads every feature, looking at Cancel as [`Layer::load_all_counted`] does.
    pub(crate) fn read(self) -> ReadAhead {
        let Pending { copy, source, fields } = self;
        (source, fields, copy.load_all_counted())
    }
}

/// The whole read of the layer read in place that `p` names, made before `name` (the command that
/// takes it with [`take_or_read`]) runs, on a copy of the layer: `None` for a layer in memory.
pub(crate) fn ahead(s: &Session, p: &serde_json::Value, name: &'static str) -> Option<super::reads::ReadWork> {
    let l = s.map().layer(s.layer_id(p).ok()?)?;
    let pending = Pending::of(l)?;
    Some(super::reads::ahead(name, ahead_key(l), move || pending.read()))
}

/// Every feature of layer `id` read in place, with the rows of its source that couldn't be read:
/// the read made ahead ([`ahead`]) when there is one from the source the layer still reads,
/// listing the fields it lists now; read here otherwise (one opened afresh since, or with other
/// fields, is read again).
pub(crate) fn take_or_read(s: &mut Session, id: u32) -> Result<(Dataset, Unread), String> {
    let key = ahead_key(s.map().layer(id).ok_or("no such layer")?);
    let ahead = super::reads::take::<ReadAhead>(s, &key);
    resolve(s.map().layer(id).ok_or("no such layer")?, ahead)
}

/// [`take_or_read`] for a read made ahead that its command carried itself (made with [`Pending`]).
pub(crate) fn resolve(l: &Layer, ahead: Option<ReadAhead>) -> Result<(Dataset, Unread), String> {
    let (ds, unread) = match ahead {
        Some((copied, fields, read)) if l.source.as_ref().is_some_and(|src| src.same_opening(&copied)) && fields == l.dataset.fields => {
            read?
        }
        _ => l.load_all_counted()?,
    };
    Ok((ds, Unread::of(l.name.clone(), unread)))
}

/// Loads a layer read in place whole, in place of its view, as an export's copy of the project
/// needs it: its features are then all of its source's, its selection is kept (by feature id),
/// and it no longer reads its source. A layer in memory is left as it is. The read looks at
/// Cancel as [`Whole::read`] does.
pub(crate) fn load_into(l: &mut Layer) -> Result<Unread, String> {
    let name = l.name.clone();
    if !l.is_streamed() {
        return Ok(Unread::of(name, Unreadable::default()));
    }
    let selected = l.selected_ids();
    let (ds, unread) = l.load_all_counted().map_err(|e| rustgis_data::error::ErrorCode::with_context(&e, &name))?;
    l.dataset = ds;
    l.dataset.windowed = false;
    l.source = None;
    l.selection = l.dataset.features.rows().enumerate().filter(|(_, f)| selected.contains(&f.id())).map(|(i, _)| i).collect();
    l.touch_geometry();
    Ok(Unread::of(name, unread))
}

/// Local files a whole read can open, `None` when they can't be listed, or why when that is known
/// (a Shapefile in a folder too large to list, [`super::Unlisted::LargeFolder`]). Only bound
/// readers can run without asking under Full access. An in-memory layer can retain an original
/// filename as provenance without reading it again.
pub(super) fn file_places(l: &Layer) -> Result<Option<Vec<std::path::PathBuf>>, super::Unlisted> {
    let Some(source) = &l.source else { return Ok(Some(Vec::new())) };
    if source.gdal.is_some() || source.duckdb.is_some() {
        return Ok(None);
    }
    if let Some(path) = source.path.as_deref() {
        if rustgis_data::source::is_remote_name(path) {
            return Ok(Some(Vec::new()));
        }
        return match direct_file_places(std::path::Path::new(path)) {
            Ok(places) => Ok(Some(places)),
            Err(super::Unlisted::Unknown) => Ok(None),
            Err(unlisted) => Err(unlisted),
        };
    }
    Ok(source.embedded.as_ref().map(|_| Vec::new()))
}

/// The local files drawing `maps` can read, `None` when they can't all be listed, or why when that
/// is known: those of the layers read in place, vector ([`file_places`]) and raster. A layer or
/// raster held in memory reads none, nor do web tiles, whose fetches are the export's network
/// effect ([`super::tiles::render_reach`]), or an uploaded archive. A layer or raster read in place
/// from the web isn't listed, as no effect of the export says it connects; nor is a raster to hold
/// whole that isn't read yet, a drawn tile archive, or a drawn style file. One read in place lists
/// its files whether or not its overview is read yet, as the overview comes from them.
pub(super) fn drawn_file_places<'a>(
    maps: impl IntoIterator<Item = &'a rustgis_map::Map>,
) -> Result<Option<Vec<std::path::PathBuf>>, super::Unlisted> {
    let web = |url: &str| url.starts_with("https://") || url.starts_with("http://");
    let mut places = Vec::new();
    for map in maps {
        let archive = |t: &rustgis_map::TileLayer| matches!(t.kind, rustgis_map::TileKind::PmTiles | rustgis_map::TileKind::MbTiles);
        let reads_file = |t: &rustgis_map::TileLayer| {
            super::tiles::tile_source_reach(t).contains(crate::policy::Effect::Files) || !(archive(t) || web(&t.url))
        };
        if map.tiles.iter().any(|t| t.draws() && t.opacity > 0.0 && reads_file(t)) || !super::tiles::terrain_tiles(map).is_none_or(web) {
            return Ok(None);
        }
        for layer in &map.layers {
            if let Some(raster) = &layer.raster {
                match raster.path.as_deref().filter(|_| raster.tiled) {
                    Some(path) => places.extend(super::layer::raster_file_places(std::path::Path::new(path), super::layer::FOLDER_LISTED)?),
                    None if raster.data.is_some() && !raster.in_place => {}
                    None => return Ok(None),
                }
            }
            if let Some(source) = &layer.source {
                if source.path.as_deref().is_some_and(rustgis_data::source::is_remote_name) {
                    return Ok(None);
                }
                let Some(read) = file_places(layer)? else { return Ok(None) };
                places.extend(read);
            }
        }
    }
    // A layout's frames may show one map more than once (#4887), or two layers read one file.
    let mut seen = std::collections::HashSet::new();
    places.retain(|place| seen.insert(place.clone()));
    Ok(Some(places))
}

/// Readers with a single file or a fixed set of companion paths, or why they can't be listed: a
/// Shapefile in a folder of more than [`super::layer::FOLDER_LISTED`] entries
/// ([`super::Unlisted::LargeFolder`]), any other reader ([`super::Unlisted::Unknown`]).
pub(super) fn direct_file_places(path: &std::path::Path) -> Result<Vec<std::path::PathBuf>, super::Unlisted> {
    use rustgis_data::formats::{LinkedFiles, by_extension};
    let unknown = super::Unlisted::Unknown;
    let ext = path.extension().and_then(|ext| ext.to_str()).ok_or(unknown.clone())?.to_ascii_lowercase();
    match by_extension(&ext).ok_or(unknown.clone())?.linked_files {
        LinkedFiles::Single => Ok(vec![path.to_path_buf()]),
        LinkedFiles::GeoPackage => Ok(super::gpkg::file_places(path)),
        LinkedFiles::Shapefile => rustgis_data::formats::shapefile_files(path, super::layer::FOLDER_LISTED).ok_or_else(|| {
            let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
            super::Unlisted::LargeFolder(std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf()))
        }),
        LinkedFiles::Unbound => Err(unknown),
    }
}

/// Like the executor, a whole read selects the given layer or the session default.
pub(super) fn read_inputs(s: &super::InputContext<'_>, p: &serde_json::Value) -> Result<super::Inputs, String> {
    let mut inputs = super::Inputs::single_layer(s, p)?;
    if let Some(layer) = s.layer_id(p).ok().and_then(|id| s.map().layer(id)) {
        inputs.file_given = layer.source.as_ref().and_then(|source| {
            if source.gdal.is_some() || source.duckdb.is_some() || source.embedded.is_some() {
                return None;
            }
            source.path.as_deref().filter(|path| !rustgis_data::source::is_remote_name(path)).map(Into::into)
        });
        match file_places(layer) {
            Ok(places) => inputs.file_places = places,
            Err(unlisted) => inputs.unlisted = unlisted,
        }
    }
    Ok(inputs)
}

/// The notice, with its code, that `unread` rows of `layer`'s source couldn't be read and are left
/// out. [`unread_notice`] gives the same text for an error that names it.
pub fn unread_note(layer: &str, unread: usize) -> rustgis_data::loss::Note {
    rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedFeature, unread_notice(layer, unread))
}

/// The text of [`unread_note`].
pub fn unread_notice(layer: &str, unread: usize) -> String {
    match unread {
        1 => format!("{layer}: 1 row couldn't be read and was left out"),
        n => format!("{layer}: {n} rows couldn't be read and were left out"),
    }
}

/// The layers read in place that `command` with `params` reads whole from their sources (for its
/// permission effects, which then reach those sources as Load All Features does).
pub(crate) fn layers_read_whole<'a>(s: &super::InputContext<'a>, command: &str, params: &serde_json::Value) -> Vec<&'a Layer> {
    let layers: Vec<&'a Layer> = match command {
        "dl.train" | "dl.classify" | "raster.classifySupervised" => {
            super::ps(params, "training").and_then(|n| s.map().layer_by_name(n)).into_iter().collect()
        }
        "labels.convert" | "share.exportLayer" => s.layer_id(params).ok().and_then(|id| s.map().layer(id)).into_iter().collect(),
        "report.export" => super::report::index(s, params)
            .map(|i| super::report::reported_layers(s, i))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(m, id)| s.project.maps.get(m)?.layer(id))
            .collect(),
        _ => Vec::new(),
    };
    layers.into_iter().filter(|l| l.is_streamed()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A converted source's path is RustGIS's cache copy, not a file the whole read names.
    #[test]
    fn read_inputs_does_not_name_a_gdal_cache_file() {
        let mut s = Session::new(crate::Project::default());
        s.run("project.sample", &serde_json::Value::Null).unwrap();
        let id = s.map().layer_by_name("Cities").unwrap().id;
        let mut source = rustgis_map::source::SourceLayer::default();
        source.path = Some("converted-cache.fgb".into());
        source.gdal = Some(rustgis_map::source::GdalOrigin { path: "cities.gdb".into(), layer: "cities".into(), family: None, crs: None });
        s.map_mut().layer_mut(id).unwrap().source = Some(source);
        let context = super::super::InputSource::input_context(&s);
        let inputs = read_inputs(&context, &serde_json::json!({"layer": "Cities"})).unwrap();
        assert!(inputs.file_given.is_none());
    }

    /// A linked Shapefile in a folder too large to list keeps that reason for a whole read, so
    /// the refusal names the folder.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_whole_read_of_a_shapefile_in_a_large_folder_says_so() {
        let dir = std::env::temp_dir().join(format!("rustgis-whole-large-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let shp = dir.join("roads.shp");
        std::fs::write(&shp, "x").unwrap();
        let mut layer = Layer::new(1, Dataset::new("roads", rustgis_data::GeometryType::Polyline, Vec::new()));
        let mut source = rustgis_map::source::SourceLayer::default();
        source.path = Some(shp.display().to_string());
        layer.source = Some(source);
        assert!(matches!(file_places(&layer), Ok(Some(places)) if places.contains(&shp)));
        for i in 0..super::super::layer::FOLDER_LISTED {
            std::fs::create_dir(dir.join(format!("d{i}"))).unwrap();
        }
        assert_eq!(file_places(&layer), Err(super::super::Unlisted::LargeFolder(dir.clone())));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A detached read can be the first opening: its source metadata never reaches the live
    /// layer, so the command and export must carry the diagnostics with the rows they read.
    #[test]
    fn detached_whole_reads_relay_new_metadata_and_leave_clean_reads_quiet() {
        for (tag, coordinates, lossy) in [("measured", "[1,2,3,4]", true), ("3d", "[1,2,3]", false), ("xy", "[1,2]", false)] {
            let path = std::env::temp_dir().join(format!("rustgis-whole-notices-{}-{tag}.geojson", std::process::id()));
            let coordinates: serde_json::Value = serde_json::from_str(coordinates).unwrap();
            let text = serde_json::json!({"type":"FeatureCollection","features":[{
                "type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":coordinates}
            }]})
            .to_string();
            std::fs::write(&path, text).unwrap();
            let mut layer = Layer::new(1, Dataset::new("sites", rustgis_data::GeometryType::Point, Vec::new()));
            let mut source = rustgis_map::source::SourceLayer::default();
            source.path = Some(path.display().to_string());
            layer.source = Some(source);
            let (dataset, unread) = Whole::of(&layer).read().unwrap();
            assert_eq!(dataset.features.len(), 1);
            assert_eq!(dataset.zm_dropped, lossy);
            assert!(layer.source.as_ref().unwrap().info().is_none(), "the live source remains unopened");
            assert_eq!(unread.lines().iter().filter(|n| n.contains("more numbers than x, y and a height")).count(), usize::from(lossy));
            let mut session = Session::new(crate::Project::new("notices"));
            unread.say(&mut session);
            assert_eq!(session.notices.len(), usize::from(lossy));
            let (_, lost) = layer.load_all_counted().unwrap();
            let export = super::super::share::read_notes("out.kml", &layer.name, &lost);
            assert_eq!(export.len(), usize::from(lossy));
            assert!(export.iter().all(|n| n.starts_with("out.kml: ")));
            std::fs::remove_file(path).unwrap();
        }
    }

    /// Commands and tools keep non-date diagnostics alongside the existing specialized dates.
    #[test]
    fn whole_read_messages_reach_both_session_and_tool_consumers_once() {
        let unread = Unread::of(
            "sites".into(),
            Unreadable {
                dates: Some("1 value isn't a date and was read as empty, in 'day'".into()),
                messages: ["source: conversion left out 2 source features"].into_iter().collect(),
                ..Default::default()
            },
        );
        let mut session = Session::new(crate::Project::new("notices"));
        unread.say(&mut session);
        assert_eq!(session.notices.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), unread.lines().texts().collect::<Vec<_>>());
        assert_eq!(session.notices.len(), 2);
        assert_eq!(unread.lines().iter().filter(|n| n.contains("conversion left out 2")).count(), 1);
        assert!(Unread::of("clean".into(), Unreadable::default()).lines().is_empty());
    }

    /// A fresh counted Z/M report replaces the export's generic loss notice, while a resident
    /// layer that lost its heights earlier still needs that generic export warning.
    #[test]
    fn whole_exports_report_dimension_loss_once_and_keep_resident_warnings() {
        let root = std::env::temp_dir().join(format!("rustgis-whole-export-notices-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        for (tag, coordinates, old_loss, expected) in [
            ("measured", Some(serde_json::json!([1, 2, 3, 4])), false, 1),
            ("xy", Some(serde_json::json!([1, 2])), false, 0),
            ("resident", None, true, 1),
        ] {
            let mut ds = Dataset::new("sites", rustgis_data::GeometryType::Point, Vec::new());
            ds.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), Vec::new());
            ds.zm_dropped = old_loss;
            let mut layer = Layer::new(1, ds);
            if let Some(coordinates) = coordinates {
                let input = root.join(format!("{tag}.geojson"));
                let text = serde_json::json!({"type":"FeatureCollection","features":[{
                    "type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":coordinates}
                }]})
                .to_string();
                std::fs::write(&input, text).unwrap();
                let mut source = rustgis_map::source::SourceLayer::default();
                source.path = Some(input.display().to_string());
                layer.source = Some(source);
            }
            let mut session = Session::new(crate::Project::new("notices"));
            let id = session.map_mut().add_layer(layer);
            let output = root.join(format!("{tag}.kml"));
            session.run("share.exportLayer", &serde_json::json!({"layer":id,"path":output})).unwrap();
            // The height kept, which KML has no place for yet, is said beside it, as another loss.
            let read = |n: &&crate::Notice| n.loss() == Some(rustgis_data::loss::LossCode::DroppedZm) && !n.text.contains("left out");
            let notes: Vec<_> = session.notices.iter().filter(read).collect();
            assert_eq!(notes.len(), expected, "{tag}: {notes:?}");
            if tag == "measured" {
                assert!(notes[0].text.contains("1 feature had a position with more numbers"), "the counted reader report survives");
            } else if old_loss {
                assert!(notes[0].text.contains("its geometry lacks the Z or M"), "the older loss is still reported");
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
