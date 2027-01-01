use super::tests::landed;
use super::*;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug)]
struct Dropped(PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|error| error.to_string())
    }
}

fn csv(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(format!("{name}.csv"));
    assert!(std::fs::write(&path, "name,x,y\nA,8,47\nB,9,46\n").is_ok());
    path
}

/// Feed paths through the same desktop frame entry that drains egui's dropped files.
fn drop_files(app: &mut RustGisApp, paths: &[&Path]) {
    let mut input = egui::RawInput::default();
    for path in paths {
        input.dropped_files.push(Arc::new(Dropped(path.to_path_buf())));
    }
    let context = egui::Context::default();
    context.run_ui(input, |ui| app.logic(ui.ctx())).textures_delta.clear();
}

fn wait_until_read_ready(app: &RustGisApp) {
    assert!(app.reads.job.is_some(), "a dropped file starts a read");
    let end = Instant::now() + Duration::from_secs(60);
    while app.reads.job.as_ref().is_some_and(|job| job.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_none()) {
        assert!(Instant::now() < end, "the read did not finish");
        std::thread::sleep(Duration::from_millis(5)); // test-wait: wait for the background file read
    }
}

fn land_one(app: &mut RustGisApp) {
    wait_until_read_ready(app);
    assert!(land(app), "another dropped file is waiting");
}

fn add_data(app: &mut RustGisApp, path: &Path) {
    let result = app.run("ui.addFile", json!({"path": path.display().to_string()}));
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn dropped_files_keep_separate_reads_and_undo_together() {
    let dir = tempfile::tempdir().unwrap();
    let first = csv(dir.path(), "first");
    let second = csv(dir.path(), "second");
    let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
    app.reads_off_frame = true;

    drop_files(&mut app, &[first.as_path(), second.as_path()]);

    let running = app.reads.job.as_ref().expect("the first file has its own read");
    let waiting = app.reads.waiting.front().expect("the second file has its own queued read");
    assert_eq!(running.asked.command, "layer.addData");
    assert_eq!(waiting.command, "layer.addData");
    assert_eq!(running.asked.params["path"], json!(first.display().to_string()));
    assert_eq!(waiting.params["path"], json!(second.display().to_string()));

    landed(&mut app, 60);
    assert!(app.session.map().layer_by_name("first").is_some());
    assert!(app.session.map().layer_by_name("second").is_some());
    app.run("edit.undo", Value::Null).unwrap();
    assert!(app.session.map().layers.is_empty(), "one Undo removes every successful file from the drop");
}

#[test]
fn two_desktop_drops_make_two_steps_and_redo_restores_a_whole_drop() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
    app.reads_off_frame = true;
    for (a, b) in [("first", "second"), ("third", "fourth")] {
        drop_files(&mut app, &[&csv(dir.path(), a), &csv(dir.path(), b)]);
        landed(&mut app, 60);
    }
    assert_eq!(app.session.map().layers.len(), 4);
    app.run("edit.undo", Value::Null).unwrap();
    assert_eq!(app.session.map().layers.len(), 2);
    assert!(app.session.map().layer_by_name("second").is_some());
    app.run("edit.redo", Value::Null).unwrap();
    assert_eq!(app.session.map().layers.len(), 4);
    assert!(app.session.map().layer_by_name("third").is_some());
}

#[test]
fn separate_add_data_calls_keep_separate_undo_steps() {
    let dir = tempfile::tempdir().unwrap();
    let first = csv(dir.path(), "first");
    let second = csv(dir.path(), "second");
    let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
    app.reads_off_frame = true;

    add_data(&mut app, &first);
    landed(&mut app, 60);
    add_data(&mut app, &second);
    landed(&mut app, 60);

    app.run("edit.undo", Value::Null).unwrap();
    assert!(app.session.map().layer_by_name("second").is_none());
    assert!(app.session.map().layer_by_name("first").is_some());
    app.run("edit.undo", Value::Null).unwrap();
    assert!(app.session.map().layers.is_empty());
}

#[test]
fn a_failed_second_drop_read_does_not_group_a_later_add() {
    let dir = tempfile::tempdir().unwrap();
    let first = csv(dir.path(), "first");
    let missing = dir.path().join("missing.csv");
    let later = csv(dir.path(), "later");
    let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
    app.reads_off_frame = true;

    drop_files(&mut app, &[first.as_path(), missing.as_path()]);
    landed(&mut app, 60);
    assert!(app.session.map().layer_by_name("first").is_some());
    assert!(app.session.map().layer_by_name("missing").is_none());
    let failed = app.session.notices.iter().rev().find(|notice| notice.error).and_then(|notice| notice.failed()).cloned();
    let failed = failed.expect("the missing second file is reported as a failure");
    assert_eq!(crate::diagnosticlog::failure_heading(&app.session, "layer.addData", &failed, ""), "Couldn't add missing.csv.");

    add_data(&mut app, &later);
    landed(&mut app, 60);
    app.run("edit.undo", Value::Null).unwrap();
    assert!(app.session.map().layer_by_name("later").is_none());
    assert!(app.session.map().layer_by_name("first").is_some(), "the later Add Data call is independent of the failed drop read");
    app.run("edit.undo", Value::Null).unwrap();
    assert!(app.session.map().layers.is_empty());
}

#[test]
fn a_drop_refused_before_dispatch_does_not_merge_a_later_rename() {
    let dir = tempfile::tempdir().unwrap();
    let first = csv(dir.path(), "first");
    let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
    app.reads_off_frame = false;
    let group = DropGroup::new();
    run_dropped(&mut app, json!({"path": first}), group).unwrap();
    let id = app.session.map().layer_by_name("first").unwrap().id;

    // A refusal at the UI boundary never enters Session::run to consume the merge key.
    let refused: Result<(), &str> = with_drop_group(&mut app, Some(group), |_| Err("refused"));
    assert!(refused.is_err());
    app.run("layer.rename", json!({"layer": id, "name": "renamed"})).unwrap();
    assert!(app.session.map().layer_by_name("renamed").is_some());
    app.run("edit.undo", Value::Null).unwrap();
    assert!(app.session.map().layer_by_name("first").is_some());
    app.run("edit.undo", Value::Null).unwrap();
    assert!(app.session.map().layers.is_empty());
}

#[test]
fn an_edit_between_dropped_reads_splits_the_undo_steps() {
    let dir = tempfile::tempdir().unwrap();
    let first = csv(dir.path(), "first");
    let second = csv(dir.path(), "second");
    let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
    app.reads_off_frame = true;

    drop_files(&mut app, &[first.as_path(), second.as_path()]);
    land_one(&mut app);
    let first_id = app.session.map().layer_by_name("first").expect("the first read landed").id;
    app.run("layer.rename", json!({"layer": first_id, "name": "edited first"})).unwrap();
    landed(&mut app, 60);
    assert!(app.session.map().layer_by_name("second").is_some());

    app.run("edit.undo", Value::Null).unwrap();
    assert!(app.session.map().layer_by_name("second").is_none());
    assert!(app.session.map().layer_by_name("edited first").is_some());
    app.run("edit.undo", Value::Null).unwrap();
    assert!(app.session.map().layer_by_name("first").is_some());
    app.run("edit.undo", Value::Null).unwrap();
    assert!(app.session.map().layers.is_empty());
}

#[test]
fn a_project_switch_drops_the_queued_file_without_spilling_its_group() {
    let dir = tempfile::tempdir().unwrap();
    let first = csv(dir.path(), "first");
    let second = csv(dir.path(), "second");
    let later = csv(dir.path(), "later");
    let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
    app.reads_off_frame = true;

    drop_files(&mut app, &[first.as_path(), second.as_path()]);
    land_one(&mut app);
    assert!(app.session.map().layer_by_name("first").is_some());
    app.run("project.new", Value::Null).unwrap();
    landed(&mut app, 60);
    assert!(app.session.map().layers.is_empty(), "the queued read belongs to the replaced project");

    add_data(&mut app, &later);
    landed(&mut app, 60);
    assert!(app.session.map().layer_by_name("later").is_some());
    app.run("edit.undo", Value::Null).unwrap();
    assert!(app.session.map().layers.is_empty(), "the old drop group does not capture a later project's add");
}

fn write_two_table_gpkg(path: &Path) {
    use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as DataValue};

    let mut dataset = Dataset::new("points", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    dataset.push(Some(Geometry::Point(Coord::new(8.0, 47.0))), vec![DataValue::Text("A".into())]);
    for table in ["a", "b"] {
        let add = rustgis_engine::data::io::GpkgTable { mode: rustgis_engine::data::io::GpkgMode::AddTable, name: Some(table.into()) };
        let result = rustgis_engine::data::io::write_path_to(&dataset, path, rustgis_engine::data::raster::Crs::LonLat, &add);
        assert!(result.is_ok(), "{result:?}");
    }
}

#[test]
fn cancelling_a_drop_chooser_does_not_capture_a_later_add() {
    let dir = tempfile::tempdir().unwrap();
    let table = dir.path().join("tables.gpkg");
    write_two_table_gpkg(&table);
    let dropped = csv(dir.path(), "dropped");
    let later = csv(dir.path(), "later");
    let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
    app.reads_off_frame = true;

    drop_files(&mut app, &[table.as_path(), dropped.as_path()]);
    assert_eq!(app.ui.choosing.len(), 1);
    let escape =
        egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
    let context = egui::Context::default();
    let mut output = context.run_ui(egui::RawInput { events: vec![escape], ..Default::default() }, |ui| {
        crate::layerchooser::show(&mut app, ui.ctx());
    });
    output.textures_delta.clear();
    assert!(app.ui.choosing.is_empty(), "Escape cancels the chooser");
    landed(&mut app, 60);
    assert!(app.session.map().layer_by_name("dropped").is_some());
    assert!(app.session.map().layer_by_name("a").is_none());

    add_data(&mut app, &later);
    landed(&mut app, 60);
    app.run("edit.undo", Value::Null).unwrap();
    assert!(app.session.map().layer_by_name("later").is_none());
    assert!(app.session.map().layer_by_name("dropped").is_some(), "the cancelled chooser did not join the later Add Data call");
    app.run("edit.undo", Value::Null).unwrap();
    assert!(app.session.map().layers.is_empty());
}

fn chooser_harness(app: RustGisApp) -> egui_kittest::Harness<'static, RustGisApp> {
    let mut harness = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_max_steps(64).build_ui_state(
        |ui, app: &mut RustGisApp| {
            let context = ui.ctx().clone();
            app.logic(&context);
            app.ui(ui);
        },
        app,
    );
    harness.run_steps(4);
    harness
}

#[test]
fn a_dropped_group_survives_the_layer_chooser() {
    use egui_kittest::kittest::Queryable;

    let dir = tempfile::tempdir().unwrap();
    let table = dir.path().join("tables.gpkg");
    write_two_table_gpkg(&table);
    let other = csv(dir.path(), "other");
    let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
    app.reads_off_frame = true;
    let mut harness = chooser_harness(app);
    harness.input_mut().dropped_files.push(Arc::new(Dropped(other)));
    harness.input_mut().dropped_files.push(Arc::new(Dropped(table)));
    harness.run_steps(1);

    let end = Instant::now() + Duration::from_secs(60);
    while harness.query_by_label("Add 2").is_none() {
        assert!(Instant::now() < end, "the GeoPackage layer chooser did not load");
        harness.run_steps(1);
        std::thread::sleep(Duration::from_millis(5)); // test-wait: wait for the layer listing
    }
    harness.get_by_label("Add 2").click();
    harness.run_steps(1);
    while crate::readjob::busy(harness.state()) {
        assert!(Instant::now() < end, "the dropped files did not finish reading");
        harness.run_steps(1);
        std::thread::sleep(Duration::from_millis(5)); // test-wait: wait for both dropped file reads
    }

    assert!(harness.state().session.map().layer_by_name("other").is_some());
    assert!(harness.state().session.map().layer_by_name("a").is_some());
    assert!(harness.state().session.map().layer_by_name("b").is_some());
    harness.state_mut().run("edit.undo", Value::Null).unwrap();
    assert!(harness.state().session.map().layers.is_empty(), "one Undo removes the direct add and the chooser's selected layers");
}
