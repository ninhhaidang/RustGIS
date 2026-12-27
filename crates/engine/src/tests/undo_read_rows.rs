//! Undo and Redo keep the rows a layer read in place has read for the view when they put back a
//! version of it that reads its source as the one they replace does (#4302): a database layer read
//! again for each Undo of a layout change took seconds. Whatever else changed is shown as after
//! the same change made by hand.

use super::*;
use rustgis_data::source::{Batch, FeatureSource, Request, SourceInfo};
use rustgis_data::{Coord, Dataset, Extent, Field, FieldType, Geometry, GeometryType, Value as V};
use rustgis_map::source::SourceLayer;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A source that counts how often it is read, and gives the features within the extent asked for.
struct Counted {
    info: SourceInfo,
    ds: Dataset,
    reads: Arc<AtomicUsize>,
}

impl FeatureSource for Counted {
    fn info(&self) -> &SourceInfo {
        &self.info
    }
    fn read(&self, request: &Request) -> rustgis_data::Result<Batch> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let within = |f: &rustgis_data::Feature| match (&f.geometry, request.extent) {
            (Some(Geometry::Point(c)), Some(e)) => e.contains(*c),
            _ => true,
        };
        let features: Vec<_> = self.ds.features.iter().filter(|f| within(f)).cloned().collect();
        let n = features.len() as u64;
        Ok(Batch { features, matched: n, complete: true, ..Default::default() })
    }
}

/// A layer's source of four points (two of kind "a"), read in place, counting its reads in
/// `reads`.
fn parcels(reads: &Arc<AtomicUsize>) -> SourceLayer {
    parcels_of(reads, 4)
}

/// [`parcels`] of `n` points, every other one of kind "a", within x 1 to 5.
fn parcels_of(reads: &Arc<AtomicUsize>, n: usize) -> SourceLayer {
    SourceLayer::from_path("parcels.fgb", None, Box::new(counted(reads, n)))
}

/// The source of [`parcels_of`].
fn counted(reads: &Arc<AtomicUsize>, n: usize) -> Counted {
    let fields = vec![Field::new("kind", FieldType::Text)];
    let mut ds = Dataset::new("parcels", GeometryType::Point, fields.clone());
    for i in 0..n {
        let kind = if i % 2 == 0 { "a" } else { "b" };
        ds.push(Some(Geometry::Point(Coord::new(1.0 + i as f64 * 4.0 / n as f64, 1.0))), vec![V::Text(kind.into())]);
    }
    let info = SourceInfo {
        name: ds.name.clone(),
        format: "test",
        geometry_type: ds.geometry_type,
        fields,
        extent: ds.extent(),
        count: Some(n as u64),
        crs: "EPSG:4326".into(),
        indexed: true,
        notes: Default::default(),
        zm_dropped: false,
        crs_block: None,
    };
    Counted { info, ds, reads: reads.clone() }
}

/// A [`Counted`] source whose reads fail while `fail` is set.
struct Failing {
    inner: Counted,
    fail: Arc<std::sync::atomic::AtomicBool>,
}

impl FeatureSource for Failing {
    fn info(&self) -> &SourceInfo {
        self.inner.info()
    }
    fn read(&self, request: &Request) -> rustgis_data::Result<Batch> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(rustgis_data::DataError::Format("the server went away".into()));
        }
        self.inner.read(request)
    }
}

/// A session with one layer of [`parcels`], drawn once, the source's read counter and the layer's
/// id.
fn session() -> (Session, Arc<AtomicUsize>, u32) {
    let reads = Arc::new(AtomicUsize::new(0));
    let mut s = Session::new(Project::default());
    let id = s.map_mut().add_streamed("Parcels", parcels(&reads));
    draw(&mut s);
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    (s, reads, id)
}

/// Keeps the layers read in place up with a view of them, as drawing the map does.
fn draw(s: &mut Session) {
    draw_in(s, Extent::new(-10.0, -10.0, 10.0, 10.0));
}

/// [`draw`] with a view of `view`.
fn draw_in(s: &mut Session, view: Extent) {
    s.map_mut().sync_sources(&view, 100_000.0, true);
}

/// The rows of the layer `id` drawn, and the rows it holds.
fn shown(s: &Session, id: u32) -> (usize, usize) {
    let l = s.map().layer(id).unwrap();
    (l.drawn_rows(100_000.0).iter().filter(|d| **d).count(), l.dataset.features.len())
}

fn history(s: &mut Session, command: &str) {
    s.run(command, &json!({})).unwrap();
    draw(s);
}

#[test]
fn undoing_a_layout_change_reads_no_layer_again() {
    let (mut s, reads, id) = session();
    s.run("layout.new", &json!({"name": "Page"})).unwrap();
    draw(&mut s);
    history(&mut s, "edit.undo");
    assert_eq!((reads.load(Ordering::SeqCst), shown(&s, id)), (1, (4, 4)));
    assert!(s.project.layouts.is_empty());
    // The Redo step holds the layer as an Undo step does, without the rows read.
    let step = &s.redo.last().unwrap().0;
    assert_eq!(step.maps[0].layer(id).unwrap().dataset.features.len(), 0);
    history(&mut s, "edit.redo");
    assert_eq!((reads.load(Ordering::SeqCst), shown(&s, id)), (1, (4, 4)));
    assert_eq!(s.project.layouts.len(), 1);
}

/// A layer with features selected doesn't keep its rows: its view is read again, and it comes back
/// with what that read selects, as before Undo kept rows.
#[test]
fn undoing_with_a_selection_reads_the_layer_again() {
    let (mut s, reads, id) = session();
    s.run("select.rows", &json!({"layer": id, "rows": [2]})).unwrap();
    s.run("layout.new", &json!({"name": "Page"})).unwrap();
    draw(&mut s);
    history(&mut s, "edit.undo");
    assert_eq!((reads.load(Ordering::SeqCst), shown(&s, id)), (2, (4, 4)));
    assert!(s.project.layouts.is_empty());
    assert_eq!(s.map().layer(id).unwrap().selection, [0usize; 0]);
    // Nothing selected now: Redo keeps the rows.
    history(&mut s, "edit.redo");
    assert_eq!((reads.load(Ordering::SeqCst), shown(&s, id)), (2, (4, 4)));
}

#[test]
fn undoing_a_definition_query_shows_the_rows_it_let_through() {
    let (mut s, reads, id) = session();
    s.run("layer.definitionQuery", &json!({"layer": id, "where": "kind = 'a'"})).unwrap();
    draw(&mut s);
    assert_eq!(shown(&s, id), (2, 4));
    history(&mut s, "edit.undo");
    assert_eq!(s.map().layer(id).unwrap().definition_query, None);
    assert_eq!(shown(&s, id), (4, 4));
    history(&mut s, "edit.redo");
    assert_eq!(shown(&s, id), (2, 4));
    // This source is read whole, and a whole read is kept unfiltered, so the query is applied to
    // the rows as they are drawn: none needed reading again. A sampled window of a chunked source
    // holds only the matches of its query; it is read again when the query changes
    // (`SourceLayer::set_query`), which this test doesn't reach.
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

#[test]
fn undoing_a_symbology_change_keeps_the_rows() {
    let (mut s, reads, id) = session();
    s.run("layer.symbology", &json!({"layer": id, "type": "unique", "field": "kind"})).unwrap();
    draw(&mut s);
    assert!(matches!(s.map().layer(id).unwrap().renderer, rustgis_map::Renderer::Unique { .. }));
    history(&mut s, "edit.undo");
    assert!(matches!(s.map().layer(id).unwrap().renderer, rustgis_map::Renderer::Single(_)));
    assert_eq!((reads.load(Ordering::SeqCst), shown(&s, id)), (1, (4, 4)));
}

#[test]
fn undoing_adding_a_layer_keeps_the_rows_and_undoing_a_removal_reads_them() {
    let (mut s, reads, id) = session();
    let point = r#"{"type":"Feature","geometry":{"type":"Point","coordinates":[5,5]},"properties":{}}"#;
    s.run("layer.addDataText", &json!({"fileName": "notes.geojson", "text": point})).unwrap();
    history(&mut s, "edit.undo");
    assert_eq!((reads.load(Ordering::SeqCst), shown(&s, id)), (1, (4, 4)));
    // A layer put back by Undo has no rows of its own to keep: its view is read.
    s.run("layer.remove", &json!({"layer": id})).unwrap();
    draw(&mut s);
    assert!(s.map().layer(id).is_none());
    history(&mut s, "edit.undo");
    assert_eq!((reads.load(Ordering::SeqCst), shown(&s, id)), (2, (4, 4)));
}

/// A script's step opens another project: Undo goes back to the first, whose layers have no rows
/// of the other's to keep.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn undoing_a_new_project_reads_the_layers_put_back() {
    let (mut s, reads, id) = session();
    s.run("script.run", &json!({"script": "project.new {\"name\":\"Other\"}"})).unwrap();
    draw(&mut s);
    assert!(s.map().layer(id).is_none_or(|l| !l.is_streamed()));
    history(&mut s, "edit.undo");
    assert_eq!((reads.load(Ordering::SeqCst), shown(&s, id)), (2, (4, 4)));
}

#[test]
fn undoing_loading_a_layer_whole_reads_it_in_place_again() {
    let (mut s, reads, id) = session();
    s.run("layer.loadAll", &json!({"layer": id})).unwrap();
    draw(&mut s);
    assert!(!s.map().layer(id).unwrap().is_streamed());
    s.run("edit.setValue", &json!({"layer": id, "row": 0, "field": "kind", "value": "c"})).unwrap();
    history(&mut s, "edit.undo");
    history(&mut s, "edit.undo");
    let l = s.map().layer(id).unwrap();
    assert!(l.is_streamed());
    assert_eq!(l.dataset.features.value(0, 0), &V::Text("a".into()));
    assert_eq!(shown(&s, id), (4, 4));
    // Its first view, Load All's read of every feature, and the view read again once it is read
    // in place again.
    assert_eq!(reads.load(Ordering::SeqCst), 3);
}

/// Undo across a reload of the same file (as Repair Data Source gives it): the source put back
/// is another opening, and with another replacement revision, so its view is read again.
#[test]
fn a_source_replaced_by_the_same_file_is_read_again_after_undo() {
    let (mut s, reads, id) = session();
    s.run("layout.new", &json!({"name": "Page"})).unwrap();
    let before = s.map().layer(id).unwrap().replacement_revision();
    s.map_mut().layer_mut(id).unwrap().replace_source(parcels(&reads));
    draw(&mut s);
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    assert_ne!(s.map().layer(id).unwrap().replacement_revision(), before);
    history(&mut s, "edit.undo");
    let l = s.map().layer(id).unwrap();
    assert_eq!(l.replacement_revision(), before);
    assert_eq!((reads.load(Ordering::SeqCst), shown(&s, id)), (3, (4, 4)));
}

/// A step that couldn't take the rows keeps them; when a later Undo or Redo takes them from it, the
/// step left in its place holds none.
#[test]
fn the_step_left_by_a_later_take_holds_no_rows() {
    let (mut s, _reads, id) = session();
    s.run("layout.new", &json!({"name": "Page"})).unwrap();
    // A coordinate system of its own, given without a command: the Undo step's layer differs, so
    // Undo reads it again, and the Redo step keeps the rows it had.
    let other = Some(rustgis_data::raster::Crs::WebMercator);
    s.map_mut().layer_mut(id).unwrap().dataset.crs = other;
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.redo.last().unwrap().0.maps[0].layer(id).unwrap().dataset.features.len(), 4);
    draw(&mut s);
    // Now the same as the Redo step's: Redo takes its rows, and the Undo step left holds none.
    s.map_mut().layer_mut(id).unwrap().dataset.crs = other;
    s.run("edit.redo", &json!({})).unwrap();
    assert_eq!(s.map().layer(id).unwrap().dataset.features.len(), 4);
    assert_eq!(s.undo.last().unwrap().0.maps[0].layer(id).unwrap().dataset.features.len(), 0);
}

/// A read that failed holds a window over the view with no rows, not read again until the view
/// moves: Undo doesn't take it, so the layer put back reads its view again and shows its rows.
#[test]
fn a_failed_read_is_not_kept_by_undo() {
    let reads = Arc::new(AtomicUsize::new(0));
    let fail = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut s = Session::new(Project::default());
    let source = Failing { inner: counted(&reads, 4), fail: fail.clone() };
    let id = s.map_mut().add_streamed("Parcels", SourceLayer::from_path("parcels.fgb", None, Box::new(source)));
    // Some of the points: the window read doesn't hold the whole source.
    draw_in(&mut s, Extent::new(0.0, 0.0, 1.5, 2.0));
    assert!(s.map().layer(id).unwrap().dataset.features.len() < 4);
    s.run("layout.new", &json!({"name": "Page"})).unwrap();
    // A wider view, read while the server is away.
    let wide = Extent::new(-10.0, -10.0, 10.0, 10.0);
    fail.store(true, Ordering::SeqCst);
    draw_in(&mut s, wide);
    let l = s.map().layer(id).unwrap();
    assert!(l.source.as_ref().is_some_and(|src| src.error.is_some()) && l.dataset.features.is_empty());
    fail.store(false, Ordering::SeqCst);
    s.run("edit.undo", &json!({})).unwrap();
    draw_in(&mut s, wide);
    let l = s.map().layer(id).unwrap();
    assert_eq!((l.dataset.features.len(), l.source.as_ref().and_then(|src| src.error.clone())), (4, None));
    assert_eq!(reads.load(Ordering::SeqCst), 2);
}

/// Save Edits leaves its table's rows as they are when a step before it is undone: a layer with a
/// selection, whose rows Undo and Redo don't keep, still counts what the table has (#5816).
#[test]
fn a_selection_does_not_bring_back_the_count_before_save_edits() {
    let mut s = Session::new(Project::default());
    let id = s.map_mut().add_streamed("Parcels", parcels(&Arc::default()));
    draw(&mut s);
    let counts = |s: &Session| {
        let l = s.map().layer(id).unwrap();
        (l.feature_count(), l.source.as_ref().unwrap().saved_count)
    };
    assert_eq!(counts(&s), (Some(4), Some(4)));
    s.map_mut().layer_mut(id).unwrap().selection = vec![0];
    s.run("layout.new", &json!({"name": "Page"})).unwrap();
    s.map_mut().layer_mut(id).unwrap().source.as_mut().unwrap().count_written(0, 1);
    for command in ["edit.undo", "edit.redo"] {
        s.run(command, &json!({})).unwrap();
        assert_eq!(counts(&s), (Some(3), Some(3)), "{command}");
    }
}

/// A selection keeps the rows from being carried over, so the layer is read again: that isn't an
/// edit of a layer read in place, which would refuse the restore (#4884).
#[test]
fn restoring_a_checkpoint_with_a_selection_reads_the_layer_again() {
    for selected_when_taken in [false, true] {
        let (mut s, _, id) = session();
        let select = |s: &mut Session| drop(s.run("select.rows", &json!({"layer": id, "rows": [2]})).unwrap());
        if selected_when_taken {
            select(&mut s);
        }
        s.run("project.checkpoint", &json!({"name": "a"})).unwrap();
        if !selected_when_taken {
            select(&mut s);
        }
        s.run("layout.new", &json!({"name": "Page"})).unwrap();
        s.run("project.restore", &json!({"name": "a"})).unwrap();
        draw(&mut s);
        assert!(s.project.layouts.is_empty());
        assert_eq!(shown(&s, id), (4, 4));
    }
}

/// After a script restores a checkpoint, later commands in the same transaction still cannot edit
/// a streamed layer's rows or schema (#4884).
#[test]
fn a_script_cannot_edit_a_streamed_layer_after_restoring_a_checkpoint() {
    let (mut s, _, id) = session();
    s.run("project.checkpoint", &json!({"name": "a"})).unwrap();
    s.run("layout.new", &json!({"name": "Page"})).unwrap();
    // Restore brings the layer back with its 4 rows kept; emptying it in the same transaction must
    // still be caught by `edited_streamed` and rolled back.
    let err = s
        .guarded("Script", true, |s| {
            s.run("project.restore", &json!({"name": "a"}))?;
            s.map_mut().layer_mut(id).unwrap().dataset.features = Vec::new().into();
            Ok(Value::Null)
        })
        .unwrap_err();
    assert!(err.contains("read in place"), "{err}");
    assert_eq!(shown(&s, id), (4, 4));
}
