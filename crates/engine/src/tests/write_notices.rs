//! Committed files and their losses remain visible after a workflow rolls its project back.
#![expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]

use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};
use serde_json::{Value, json};

use crate::{Project, Session};

/// A fresh folder for a test's files, removed when the test ends, failed or not.
pub(super) struct Files(std::path::PathBuf);

impl Files {
    pub(super) fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("rustgis-write-notices-{}-{time}-{serial}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    pub(super) fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn places() -> Session {
    let mut s = Session::new(Project::default());
    let mut ds = Dataset::new("Places", GeometryType::Point, vec![Field::new("long_attribute_name", FieldType::Text)]);
    ds.crs = rustgis_data::raster::Crs::from_epsg(4326);
    ds.push(Some(Geometry::Point(rustgis_data::Coord::new(1.0, 2.0))), vec![Cell::Text("kept".into())]);
    s.map_mut().add_dataset(ds);
    s.map_mut().editing.settings.enabled = true;
    s
}

#[test]
fn geojson_exports_keep_both_values_and_report_one_field_rename() {
    let dir = Files::new();
    let csv = dir.path().join("dup.csv");
    std::fs::write(&csv, "longitude,latitude,v, v\n1,2,3,4\n").unwrap();
    let mut s = Session::new(Project::default());
    let whole = s.run("layer.addData", &json!({"path": csv})).unwrap()["layer"].clone();
    // FlatGeobuf can hold the two columns and supply them a chunk at a time.
    let fgb = dir.path().join("stream.fgb");
    s.run("share.exportLayer", &json!({"layer": whole, "path": fgb})).unwrap();
    let streamed = s.run("layer.addData", &json!({"path": fgb, "stream": true})).unwrap()["layer"].clone();
    assert!(s.map().layer(streamed.as_u64().unwrap() as u32).unwrap().chunk_export().unwrap().is_some());
    for (kind, id) in [("whole", whole), ("streamed", streamed)] {
        for command in ["share.exportLayer", "data.convert"] {
            let path = dir.path().join(format!("{kind}-{command}.geojson"));
            let mut params = json!({"layer": id, "path": path});
            if command == "data.convert" {
                params["format"] = json!("geojson");
            }
            let mark = s.notice_mark();
            s.run(command, &params).unwrap();
            let out: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            let properties = &out["features"][0]["properties"];
            assert_eq!((&properties["v"], &properties["v_1"]), (&json!(3), &json!(4)), "{kind} {command}");
            let notes = s.notices_since(mark);
            let renamed: Vec<_> = notes.iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ChangedFieldName)).collect();
            assert_eq!(renamed.len(), 1, "{kind} {command}: {notes:?}");
            assert!(renamed[0].text.ends_with("'v' → 'v_1'"));
        }
    }
}

#[test]
fn web_layer_uses_the_same_property_names_in_the_page_and_both_geojson_files() {
    let dir = Files::new();
    let mut s = Session::new(Project::default());
    let fields = ["v", "v", "v_1"].map(|name| Field::new(name, FieldType::Integer)).to_vec();
    let mut ds = Dataset::new("dup", GeometryType::Point, fields);
    ds.push(Some(Geometry::Point(rustgis_data::Coord::new(1.0, 2.0))), vec![Cell::Int(3), Cell::Int(4), Cell::Int(5)]);
    s.map_mut().add_dataset(ds);
    let path = dir.path().join("dup.zip");
    let mark = s.notice_mark();
    s.run("share.webLayer", &json!({"layer": "dup", "path": path})).unwrap();
    let parts = rustgis_data::zip::read(&std::fs::read(&path).unwrap()).unwrap();
    let part = |name: &str| &parts.iter().find(|(n, _)| n == name).unwrap().1;
    for file in ["dup.geojson", "collections/dup/items.json"] {
        let data: Value = serde_json::from_slice(part(file)).unwrap();
        assert_eq!(data["features"][0]["properties"], json!({"v": 3, "v_2": 4, "v_1": 5}), "{file}");
    }
    let page = std::str::from_utf8(part("index.html")).unwrap();
    let (_, script) = page.split_once("const L=").unwrap();
    let layers = serde_json::Deserializer::from_str(script).into_iter::<Value>().next().unwrap().unwrap();
    assert_eq!(layers[0]["features"][0]["properties"], json!({"v": "3", "v_2": "4", "v_1": "5"}));
    let notes = s.notices_since(mark);
    let renamed: Vec<_> = notes.iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ChangedFieldName)).collect();
    assert_eq!(renamed.len(), 1, "{notes:?}");
    assert!(renamed[0].text.ends_with("'v' → 'v_2'"));
}

#[test]
fn geojson_renames_count_only_the_columns_each_output_writes() {
    let dir = Files::new();
    let mut s = Session::new(Project::default());
    let fields = ["v", "v"].map(|name| Field::new(name, FieldType::Integer)).to_vec();
    let mut table = Dataset::new("records", GeometryType::None, fields.clone());
    table.push(None, vec![Cell::Int(7), Cell::Int(8)]);
    s.project.tables.push(crate::project::Table::new(9001, table));
    for name in ["shown", "hidden", "empty"] {
        let mut ds = Dataset::new(name, GeometryType::Point, fields.clone());
        if name != "empty" {
            ds.push(Some(Geometry::Point(rustgis_data::Coord::new(1.0, 2.0))), vec![Cell::Int(3), Cell::Int(4)]);
        }
        let id = s.map_mut().add_dataset(ds);
        s.map_mut().layer_mut(id).unwrap().visible = name != "hidden";
    }
    s.project.gp_history.push(crate::GpRecord {
        tool: "Buffer".into(),
        id: "buffer".into(),
        params: Value::Null,
        command: None,
        at: 0,
        ok: true,
        messages: Vec::new(),
        millis: 0,
        outputs: vec!["shown".into(), "hidden".into()],
    });
    s.run("select.rows", &json!({"layer": "shown", "rows": [0]})).unwrap();
    for (command, params, count) in [
        ("share.webMap", json!({"path": dir.path().join("map.html")}), "1 field name was"),
        ("share.geodataService", json!({"path": dir.path().join("service.zip")}), "3 field names were"),
        ("gp.package", json!({"path": dir.path().join("results.rgisgpk")}), "2 field names were"),
        ("edit.copy", Value::Null, "1 field name was"),
    ] {
        let mark = s.notice_mark();
        let result = s.run(command, &params).unwrap();
        let notes = s.notices_since(mark);
        let renamed: Vec<_> = notes.iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ChangedFieldName)).collect();
        assert_eq!(renamed.len(), 1, "{command}: {notes:?}");
        assert!(renamed[0].text.contains(count), "{command}: {notes:?}");
        if command == "edit.copy" {
            let copied: Value = serde_json::from_str(result["text"].as_str().unwrap()).unwrap();
            assert_eq!(copied["features"][0]["properties"], json!({"v":3, "v_1":4}));
        }
    }
}

/// The command and its background worker apply the query before writing, even when the layer
/// reads in place. Whole-data and chunk writers report omissions and unreadable saved queries.
#[test]
fn export_features_respects_the_definition_query() {
    use crate::cmd::exports::{export_land, export_start};

    let dir = Files::new();
    let mut s = places();
    let id = s.map().layer_by_name("Places").unwrap().id;
    s.map_mut()
        .layer_mut(id)
        .unwrap()
        .dataset
        .push(Some(Geometry::Point(rustgis_data::Coord::new(3.0, 4.0))), vec![Cell::Text("hidden".into())]);
    let seed = dir.path().join("source.gpkg");
    s.run("share.exportLayer", &json!({"layer": id, "path": seed})).unwrap();
    s.run("layer.addData", &json!({"name": "Streamed", "path": seed, "layer": "Places", "stream": true})).unwrap();
    assert!(s.map().layer_by_name("Streamed").unwrap().is_streamed());

    for (layer, ext, background) in [("Places", "gpkg", false), ("Streamed", "shp", false), ("Streamed", "gpkg", true)] {
        for (case, query, expected) in [("valid", "long_attribute_name = 'kept'", 1), ("absent", "", 2), ("unreadable", "missing = 1", 2)] {
            if case == "unreadable" {
                // A project can retain a query that refers to a field its source no longer has.
                let id = s.map().layer_by_name(layer).unwrap().id;
                s.map_mut().layer_mut(id).unwrap().definition_query = Some(query.into());
            } else {
                s.run("layer.definitionQuery", &json!({"layer": layer, "where": query})).unwrap();
            }
            let path = dir.path().join(format!("{layer}-{case}.{ext}"));
            let params = json!({"layer": layer, "path": path});
            let mark = s.notice_mark();
            let result = if background {
                let work = export_start(&mut s, "share.exportLayer", &params).unwrap();
                let started = work.started();
                let done = std::thread::spawn(move || work.run(&rustgis_analysis::control::Control::new())).join().unwrap();
                export_land(&mut s, started, done)
            } else {
                s.run("share.exportLayer", &params)
            }
            .unwrap();
            assert_eq!(result["features"], expected);
            assert_eq!(result["leftOut"], 0);
            let (written, _) = rustgis_data::io::read_path(&path).unwrap();
            assert_eq!(written.features.len(), expected);
            assert_eq!(written.value(0, 0), &Cell::Text("kept".into()));
            let notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("definition query")).collect();
            if case == "absent" {
                assert!(notices.is_empty(), "{layer}: {notices:?}");
            } else if case == "unreadable" {
                assert_eq!(notices.len(), 1);
                assert!(notices[0].text.contains("could not be read") && notices[0].text.contains("missing"), "{notices:?}");
            } else {
                assert_eq!(notices.len(), 1);
                assert_eq!(
                    notices[0].text,
                    format!("{}: the definition query on {layer} left out 1 of the source features", path.display())
                );
            }
        }
    }
}

#[test]
fn data_interop_respects_the_definition_query() {
    let dir = Files::new();
    let mut s = places();
    let id = s.map().layer_by_name("Places").unwrap().id;
    s.map_mut()
        .layer_mut(id)
        .unwrap()
        .dataset
        .push(Some(Geometry::Point(rustgis_data::Coord::new(3.0, 4.0))), vec![Cell::Text("hidden".into())]);
    let seed = dir.path().join("source.gpkg");
    s.run("share.exportLayer", &json!({"layer": id, "path": seed})).unwrap();
    s.run("layer.addData", &json!({"name": "Streamed", "path": seed, "layer": "Places", "stream": true})).unwrap();
    assert!(s.map().layer_by_name("Streamed").unwrap().is_streamed());

    // Text uses the browser/script path. Streamed GeoJSON uses chunks, while WKT reads the whole source.
    for (layer, format, to_file) in [("Places", "geojson", false), ("Streamed", "geojson", true), ("Streamed", "wkt", true)] {
        for (query, expected) in [("", 2), ("long_attribute_name = 'kept'", 1)] {
            s.run("layer.definitionQuery", &json!({"layer": layer, "where": query})).unwrap();
            let path = dir.path().join(format!("{layer}-{format}-{expected}.out"));
            let mut params = json!({"layer": layer, "format": format});
            if to_file {
                params["path"] = json!(path);
            }
            let mark = s.notice_mark();
            let answer = s.run("data.convert", &params).unwrap();
            let text = if to_file { std::fs::read_to_string(&path).unwrap() } else { answer["text"].as_str().unwrap().into() };
            let rows = if format == "geojson" {
                rustgis_data::io::read_geojson(&text, "converted").unwrap().0.features.len()
            } else {
                text.lines().count() - 1
            };
            assert_eq!(rows, expected, "{layer}, {format}");
            assert!(text.contains("kept"));
            assert_eq!(text.contains("hidden"), expected == 2);
            let notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("definition query")).collect();
            assert_eq!(notices.len(), usize::from(expected == 1));
            if let Some(notice) = notices.first() {
                assert!(notice.text.contains(&format!("the definition query on {layer} left out 1 of the source features")));
            }
        }
    }
}

#[test]
fn write_notices_survive_nested_script_task_errors_and_panics() {
    for mode in ["success", "script", "nested", "task", "panic"] {
        let dir = Files::new();
        let path = dir.path().join("export.shp");
        let mut s = places();
        let export = json!({"layer":"Places","path":path});
        let edit = json!({"layer":"Places","field":"long_attribute_name"});
        let fail = json!({"layer":"not-here"});
        let body = format!("share.exportLayer {export}\nedit.deleteField {edit}\nlayer.remove {fail}");
        if matches!(mode, "task" | "nested") {
            let steps = if mode == "nested" {
                json!([{"title":"Script","command":"script.run","params":{"script":body}}])
            } else {
                json!([
                    {"title":"Write","command":"share.exportLayer","params":export},
                    {"title":"Edit","command":"edit.deleteField","params":edit},
                    {"title":"Fail","command":"layer.remove","params":fail}
                ])
            };
            s.run("task.new", &json!({"name":"Write then fail","steps":steps})).unwrap();
        }
        let mark = s.notice_mark();
        let depth = s.undo_depth();
        let result = match mode {
            "success" => s.run("share.exportLayer", &export),
            "task" | "nested" => s.run("task.run", &json!({"task":"Write then fail"})),
            "panic" => s.guarded("Panic after write", true, |s| {
                s.run_part("share.exportLayer", &export)?;
                s.run_part("edit.deleteField", &edit)?;
                panic!("after write");
            }),
            _ => s.run("script.run", &json!({"script":body})),
        };
        assert_eq!(result.is_ok(), mode == "success", "{mode}: {result:?}");
        assert!(path.is_file(), "{mode}: {result:?}");
        let (back, _) = rustgis_data::io::read_path(&path).unwrap();
        assert_eq!(back.fields[0].name, "long_attri");
        assert_eq!(back.features.len(), 1);
        let notices = s.notices_since(mark);
        let loss: Vec<_> = notices.iter().filter(|n| n.text.contains("1 field name was changed")).collect();
        assert_eq!(loss.len(), 1, "{mode}: {notices:?}");
        assert!(loss[0].text.contains("long_attribute_name") && loss[0].text.contains("long_attri"));
        assert_eq!(notices.iter().filter(|n| n.text == format!("Exported {}", path.display())).count(), 1, "{mode}: {notices:?}");
        if mode != "success" {
            assert!(s.map().layer_by_name("Places").unwrap().dataset.field_index("long_attribute_name").is_some());
            assert!(notices.iter().filter(|n| !n.error).all(|n| !n.text.contains("Deleted")), "rolled-back edit: {notices:?}");
            assert_eq!(notices.iter().filter(|n| !n.error).count(), 2, "{mode}: {notices:?}");
            assert_eq!(s.undo_depth(), depth);
        }
    }
}

#[test]
fn write_notices_keep_tool_losses_from_a_failed_model() {
    let dir = Files::new();
    let path = dir.path().join("places.pmtiles");
    let mut s = places();
    s.map_mut().layers.iter_mut().find(|l| l.name == "Places").unwrap().dataset.features.edit_rows(|rows| {
        rows[0].geometry = Some(Geometry::Point(rustgis_data::Coord::new(1.0, 89.0)));
    });
    let params = json!({"input":"Places","minZoom":0,"maxZoom":0,"output":path});
    s.run(
        "model.new",
        &json!({"name":"Write then fail","steps":[
            {"tool":"vectorToPmtiles","params":params},
            {"tool":"buffer","params":{"input":"missing","distance":1}}
        ]}),
    )
    .unwrap();
    let mark = s.notice_mark();
    let result = s.run("model.run", &json!({"name":"Write then fail"}));
    assert!(result.is_err(), "{result:?}");
    assert!(path.is_file(), "{result:?}");
    assert!(std::fs::read(&path).unwrap().starts_with(b"PMTiles\x03"));
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert_eq!(said.iter().filter(|n| n.contains("Clamped 1 coordinates")).count(), 1, "{said:?}");
}

#[test]
fn write_notices_keep_model_graph_repairs_only_after_a_file_commit() {
    for mode in ["lossy", "clean", "failed", "inline"] {
        let dir = Files::new();
        let path = if mode == "failed" { dir.path().join("missing").join("model.json") } else { dir.path().join("model.json") };
        let mut s = places();
        let mut nodes = vec![json!({"id":"buffer","kind":"tool","tool":"buffer","params":{"input":"Places","distance":1}})];
        if mode != "clean" {
            nodes.push(json!({"kind":"tool","tool":"buffer"}));
        }
        let mut params = json!({"graph":{"nodes":nodes,"edges":[]},"path":path});
        if mode == "inline" {
            params.as_object_mut().unwrap().remove("path");
        }
        let mark = s.notice_mark();
        let script = format!("model.export {params}\nlayer.remove {{\"layer\":\"missing\"}}");
        assert!(s.run("script.run", &json!({"script":script})).is_err());
        let notices = s.notices_since(mark);
        let losses = notices.iter().filter(|n| n.text.contains("model graph: 1 node(s) left out")).count();
        assert_eq!(losses, usize::from(mode == "lossy"), "{mode}: {notices:?}");
        if matches!(mode, "lossy" | "clean") {
            let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            assert_eq!(saved["graph"]["nodes"].as_array().unwrap().len(), 1);
        } else {
            assert!(!path.exists(), "{mode}: no committed output");
        }
    }
}

#[test]
fn write_notices_keep_clean_exports_free_of_loss_warnings() {
    let dir = Files::new();
    let path = dir.path().join("clean.shp");
    let mut s = places();
    s.map_mut().layers.iter_mut().find(|l| l.name == "Places").unwrap().dataset.fields[0].name = "name".into();
    let mark = s.notice_mark();
    s.run("share.exportLayer", &json!({"layer":"Places","path":path})).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert_eq!(said, [format!("Exported {}", path.display())]);
}

#[test]
fn write_notices_keep_committed_losses_when_background_delivery_is_refused() {
    use crate::cmd::exports;
    use crate::policy::{AgentAccess, Effects, Revocation, Scope};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let dir = Files::new();
    let path = dir.path().join("export.shp");
    let mut s = places();
    struct Live;
    impl Revocation for Live {
        fn allows(&self, _: Effects) -> bool {
            true
        }
    }
    let scope = Scope::agent(AgentAccess::Allow, false, "write-notices-export", None, Arc::new(Live));
    let run =
        s.with_scope(scope, |s| exports::export_start(s, "share.exportLayer", &json!({"layer":"Places","path":path}))).unwrap().unwrap();
    let started = run.started();
    let mut wrote = run.run(&crate::analysis::control::Control::stoppable()).unwrap();
    let finalized = Arc::new(AtomicBool::new(false));
    let called = finalized.clone();
    wrote.then = Some(Box::new(move |_, _| {
        called.store(true, Ordering::Relaxed);
        Ok(())
    }));
    s.run("project.new", &json!({})).unwrap();
    let mark = s.notice_mark();
    let error = exports::export_land(&mut s, started, Ok(wrote)).unwrap_err();
    assert!(error.contains("completion was refused"), "{error}");
    assert!(error.contains("1 field name was changed") && error.contains("long_attribute_name"), "{error}");
    assert!(!finalized.load(Ordering::Relaxed), "refused delivery never runs a finalizer");
    assert!(s.map().layers.is_empty());
    assert!(s.notices_since(mark).iter().any(|n| n.error && n.text.contains("1 field name was changed")));
    let codes: Vec<_> = s.notices_since(mark).iter().filter_map(|n| n.loss()).collect();
    assert_eq!(codes, [rustgis_data::loss::LossCode::ChangedFieldName], "said once with its code beside the error");
    let (back, _) = rustgis_data::io::read_path(&path).unwrap();
    assert_eq!(back.fields[0].name, "long_attri");
}

#[test]
fn write_notices_keep_geopackage_date_losses_after_a_failed_script() {
    let dir = Files::new();
    let path = dir.path().join("places.gpkg");
    let mut s = places();
    s.run("edit.addField", &json!({"layer":"Places","name":"at","type":"datetime"})).unwrap();
    s.run("edit.setValue", &json!({"layer":"Places","row":0,"field":"at","value":"2026-01-01T00:00:00Z"})).unwrap();
    s.run("share.exportLayer", &json!({"layer":"Places","path":path,"table":"places"})).unwrap();
    s.run("gpkg.addLayer", &json!({"path":path,"table":"places","name":"Editable"})).unwrap();
    s.run("edit.setValue", &json!({"layer":"Editable","row":0,"field":"at","value":"2026-01-01T00:00:00.123456+02:00"})).unwrap();
    let mark = s.notice_mark();
    assert!(
        s.run("script.run", &json!({"script":"gpkg.saveEdits {\"layer\":\"Editable\"}\nlayer.remove {\"layer\":\"missing\"}"})).is_err()
    );
    let db = rusqlite::Connection::open(&path).unwrap();
    let at: String = db.query_row("SELECT at FROM places", [], |r| r.get(0)).unwrap();
    assert_eq!(at, "2025-12-31T22:00:00.123Z");
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert_eq!(said.iter().filter(|t| t.contains("rounded to the millisecond")).count(), 1, "{said:?}");
    assert_eq!(said.iter().filter(|t| t.contains("written in UTC")).count(), 1, "{said:?}");
}

#[test]
fn write_notices_do_not_retain_a_failed_exports_preparation_or_prior_edits() {
    let dir = Files::new();
    let path = dir.path().join("missing").join("export.shp");
    let mut s = places();
    let before = s.notice_mark();
    let body = format!(
        "edit.deleteField {{\"layer\":\"Places\",\"field\":\"long_attribute_name\"}}\nshare.exportLayer {}",
        json!({"layer":"Places","path":path})
    );
    assert!(s.run("script.run", &json!({"script":body})).is_err());
    assert!(!path.exists());
    assert!(s.notices_since(before).iter().all(|n| n.error));
    assert!(s.map().layer_by_name("Places").unwrap().dataset.field_index("long_attribute_name").is_some());
}

#[test]
fn write_notices_keep_the_ordinary_queue_bounded_and_marks_consistent() {
    let mut s = places();
    let mark = s.notice_mark();
    assert!(
        s.guarded("Outer", true, |s| {
            s.notify("rolled-back edit", false);
            s.guarded("Inner", true, |s| {
                for i in 0..250 {
                    s.notify_written(format!("committed {i}"));
                }
                Err("inner failed".into())
            })?;
            Ok(Value::Null)
        })
        .is_err()
    );
    assert_eq!(s.notices.len(), 200);
    assert!(s.notices_since(mark).iter().filter(|n| !n.error).all(|n| n.text.starts_with("committed ")));
    let mark = s.notice_mark();
    s.notify("next", false);
    assert_eq!(s.notices_since(mark).len(), 1);
    assert_eq!(s.notices_since(mark)[0].text, "next");
}

#[test]
fn write_notices_keep_drawn_losses_when_background_delivery_is_refused() {
    use crate::{
        cmd::exports,
        policy::{AgentAccess, Effects, Revocation, Scope},
    };
    use rustgis_data::diagnostics::Severity;
    use std::sync::Arc;
    let dir = Files::new();
    for refused in [false, true] {
        let path = dir.path().join(if refused { "refused.png" } else { "delivered.png" });
        let mut s = super::with_raster();
        s.run("layer.zoomTo", &json!({"layer":"scene"})).unwrap();
        s.run("raster.symbology", &json!({"type":"shadedRelief","shadow":1})).unwrap();
        let rl = s.map_mut().layers.iter_mut().find_map(|l| l.raster.as_mut()).unwrap();
        rl.in_place = true;
        let mut raster = (**rl.preview_ok("test fixture").unwrap()).clone();
        raster.overview = Some((800, 600));
        rl.data = Some(rustgis_data::raster::LayerPixels::new(Arc::new(raster)));
        struct Live;
        impl Revocation for Live {
            fn allows(&self, _: Effects) -> bool {
                true
            }
        }
        let scope = Scope::agent(AgentAccess::Allow, false, "write-notices-drawing", None, Arc::new(Live));
        let run = s
            .with_scope(scope, |s| exports::export_start(s, "share.exportMap", &json!({"path":path,"width":200,"height":150})))
            .unwrap()
            .unwrap();
        let started = run.started();
        let wrote = run.run(&crate::analysis::control::Control::stoppable()).unwrap();
        assert!(path.is_file());
        assert!(std::fs::read(&path).unwrap().starts_with(b"\x89PNG\r\n\x1a\n"));
        if refused {
            s.run("project.new", &json!({})).unwrap();
        }
        let mark = s.notice_mark();
        let result = exports::export_land(&mut s, started, Ok(wrote));
        let notices = s.notices_since(mark);
        let losses: Vec<_> = notices.iter().filter(|n| n.text.contains("scene: its cast shadows aren't drawn")).collect();
        assert_eq!(losses.len(), 1, "{refused}: {notices:?}");
        // A refused export's error holds its words, and one notice beside it the code.
        let unlit = Some(rustgis_data::loss::LossCode::DroppedReliefLight);
        assert_eq!(notices.iter().filter(|n| n.loss == unlit).count(), 1, "{refused}: {notices:?}");
        if refused {
            let error = result.unwrap_err();
            assert!(error.contains("completion was refused") && error.contains("scene: its cast shadows aren't drawn"), "{error}");
            assert!(s.map().layers.is_empty());
        } else {
            result.unwrap();
            assert_eq!(losses[0].severity, Severity::Warning);
        }
    }
}

#[test]
fn write_notices_withdraw_rolled_back_geopackage_layer_refreshes() {
    for fails in [false, true] {
        let dir = Files::new();
        let path = dir.path().join("tables.gpkg");
        let mut s = super::world();
        s.run("share.exportLayer", &json!({"layer":"Countries","path":path})).unwrap();
        s.run("layer.addData", &json!({"path":path,"layer":"Countries","stream":true,"name":"InPlace"})).unwrap();
        s.map_mut().layers.iter_mut().for_each(|l| {
            l.sync_source(&rustgis_geom::Extent::new(-20.0, -20.0, 20.0, 20.0), true);
        });
        let kind = |s: &Session| s.map().layer_by_name("InPlace").unwrap().source.as_ref().unwrap().info().unwrap().geometry_type;
        assert_eq!(kind(&s), GeometryType::Polygon);
        let mark = s.notice_mark();
        let export = json!({"layer":"Cities","path":path,"mode":"replaceTable","tableName":"Countries"});
        let result = if fails {
            s.run("script.run", &json!({"script":format!("share.exportLayer {export}\nlayer.remove {{\"layer\":\"missing\"}}") }))
        } else {
            s.run("share.exportLayer", &export)
        };
        assert_eq!(result.is_err(), fails, "{result:?}");
        let notices = s.notices_since(mark);
        assert_eq!(notices.iter().filter(|n| n.text.contains("replaced its table Countries")).count(), 1, "{notices:?}");
        // The table had only what the export makes again.
        assert!(notices.iter().all(|n| n.loss != Some(rustgis_data::loss::LossCode::DroppedTableDetail)), "{notices:?}");
        assert_eq!(notices.iter().filter(|n| n.text.contains("in place, now the new table")).count(), usize::from(!fails), "{notices:?}");
        assert_eq!(kind(&s), if fails { GeometryType::Polygon } else { GeometryType::Point });
        assert_eq!(rustgis_data::source::open_path(&path, Some("Countries")).unwrap().info().geometry_type, GeometryType::Point);
    }
}

/// A later script failure rolls the session back, but the committed CSV and its translated
/// omission notice must still describe the rows written to disk.
#[test]
fn write_notices_keep_table_limit_after_a_failed_script() {
    let dir = Files::new();
    let path = dir.path().join("top.csv");
    let mut s = Session::new(Project::default());
    s.run("layer.addDataText", &json!({"fileName":"ranks.csv","text":"number\n1\n2\n"})).unwrap();
    let export = json!({"table":"ranks","path":path,"limit":1});
    let script = format!("share.exportTable {export}\nlayer.remove {{\"layer\":\"missing\"}}");
    let mark = s.notice_mark();
    assert!(s.run("script.run", &json!({"script":script})).is_err());
    let csv = std::fs::read_to_string(&path).unwrap();
    assert_eq!(csv.lines().collect::<Vec<_>>(), ["number", "1"]);
    let notices = s.notices_since(mark);
    assert_eq!(notices.iter().filter(|n| n.text.contains("1 row(s) left out by the requested limit")).count(), 1, "{notices:?}");
    let loss = notices.iter().find(|n| n.text.contains("left out by the requested limit")).unwrap();
    assert!(loss.text.contains(&path.display().to_string()));
    assert!(loss.translated(|key, _| format!("translated:{key}")).unwrap().starts_with("translated:"));
    assert_eq!(s.project.tables.iter().find(|t| t.dataset.name == "ranks").unwrap().dataset.features.len(), 2);
}

#[test]
fn write_notices_keep_table_and_null_losses_in_refused_receipts() {
    use crate::{
        cmd::exports,
        policy::{AgentAccess, Effects, Revocation, Scope},
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    struct Live;
    impl Revocation for Live {
        fn allows(&self, _: Effects) -> bool {
            true
        }
    }
    for mode in ["table", "layer", "convert", "limitedTable"] {
        for refused in [false, true] {
            let dir = Files::new();
            let mut s = places();
            let path = dir.path().join(if matches!(mode, "table" | "limitedTable") { "places.gpkg" } else { "places.geojson" });
            let (command, params, loss) = if mode == "limitedTable" {
                s.run("layer.addDataText", &json!({"fileName":"ranks.csv","text":"number\n1\n2\n"})).unwrap();
                let table = s.project.tables.iter_mut().find(|t| t.dataset.name == "ranks").unwrap();
                table.dataset.fields[0].ty = FieldType::Double;
                table.dataset.features.set_value(0, 0, Cell::Float(f64::NAN));
                s.run("share.exportTable", &json!({"table":"ranks","path":path})).unwrap();
                let db = rusqlite::Connection::open(&path).unwrap();
                db.execute("CREATE INDEX old_index ON ranks(number)", []).unwrap();
                (
                    "share.exportTable",
                    json!({"table":"ranks","path":path,"mode":"replaceTable","tableName":"ranks","limit":1}),
                    "replaced its table ranks, dropping the old table's 1 index",
                )
            } else if mode == "table" {
                s.run("share.exportLayer", &json!({"layer":"Places","path":path})).unwrap();
                let db = rusqlite::Connection::open(&path).unwrap();
                db.execute("CREATE INDEX old_index ON Places(long_attribute_name)", []).unwrap();
                (
                    "share.exportLayer",
                    json!({"layer":"Places","path":path,"mode":"replaceTable","tableName":"Places"}),
                    "replaced its table Places, dropping the old table's 1 index",
                )
            } else {
                let layer = s.map_mut().layers.iter_mut().find(|l| l.name == "Places").unwrap();
                let field = layer.dataset.ensure_field("number", FieldType::Double);
                layer.dataset.features.set_value(0, field, Cell::Float(f64::NAN));
                (
                    if mode == "convert" { "data.convert" } else { "share.exportLayer" },
                    json!({"layer":"Places","path":path,"format":"geojson"}),
                    "were written as null",
                )
            };
            let scope = Scope::agent(AgentAccess::Allow, false, "write-notices-receipt", None, Arc::new(Live));
            let run = s.with_scope(scope, |s| exports::export_start(s, command, &params)).unwrap().unwrap();
            let started = run.started();
            let mut wrote = run.run(&crate::analysis::control::Control::stoppable()).unwrap();
            let finalized = Arc::new(AtomicBool::new(false));
            let called = finalized.clone();
            let then = wrote.then.take();
            wrote.then = Some(Box::new(move |s, out| {
                called.store(true, Ordering::Relaxed);
                if let Some(then) = then {
                    then(s, out)?;
                }
                Ok(())
            }));
            if refused {
                s.run("project.new", &json!({})).unwrap();
            }
            let mark = s.notice_mark();
            let result = exports::export_land(&mut s, started, Ok(wrote));
            assert_eq!(result.is_err(), refused, "{mode}: {result:?}");
            let notices = s.notices_since(mark);
            assert_eq!(notices.iter().filter(|n| n.text.contains(loss)).count(), 1, "{mode}/{refused}: {notices:?}");
            if matches!(mode, "table" | "limitedTable") {
                let code = Some(rustgis_data::loss::LossCode::DroppedTableDetail);
                assert_eq!(notices.iter().filter(|n| n.loss == code).count(), 1, "{mode}/{refused}: {notices:?}");
            }
            assert_eq!(finalized.load(Ordering::Relaxed), !refused, "{mode}: finalizer after refusal");
            if mode == "limitedTable" {
                for extra in ["1 row(s) left out by the requested limit", "1 attribute value(s) that aren't finite numbers"] {
                    assert_eq!(notices.iter().filter(|n| n.text.contains(extra)).count(), 1, "{refused}: {notices:?}");
                    if refused {
                        assert!(result.as_ref().unwrap_err().contains(extra));
                    }
                }
                let db = rusqlite::Connection::open(&path).unwrap();
                let count: i64 = db.query_row("SELECT count(*) FROM ranks WHERE number IS NULL", [], |r| r.get(0)).unwrap();
                assert_eq!(count, 1);
            }
            if refused {
                assert!(result.unwrap_err().contains(loss));
            }
            if matches!(mode, "table" | "limitedTable") {
                let db = rusqlite::Connection::open(&path).unwrap();
                let indexes: i64 = db.query_row("SELECT count(*) FROM sqlite_master WHERE name='old_index'", [], |r| r.get(0)).unwrap();
                assert_eq!(indexes, 0);
            } else {
                let text = std::fs::read_to_string(&path).unwrap();
                let back: Value = serde_json::from_str(&text).unwrap();
                assert!(back["features"][0]["properties"]["number"].is_null());
                if !refused {
                    let n = notices.iter().find(|n| n.text.contains(loss)).unwrap();
                    assert!(n.translated(|key, _| format!("translated:{key}")).unwrap().starts_with("translated:"));
                }
            }
        }
    }
}

/// Replacing a Shapefile reports the columns with different physical declarations once.
#[test]
fn export_declarations_on_shapefile_overwrite() {
    let dir = Files::new();
    let path = dir.path().join("places.shp");
    let params = json!({"layer": "Places", "path": path});
    let mut s = places();
    let layer = s.map_mut().layers.first_mut().unwrap();
    layer.dataset.fields[0].name = "café".into();
    let code = layer.dataset.ensure_field("code", FieldType::Integer);
    layer.dataset.features.set_value(0, code, Cell::Int(7));
    let mark = s.notice_mark();
    s.run("share.exportLayer", &params).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("column declaration")));

    // Make an existing target with narrower columns and a legacy encoding for the name.
    let dbf = path.with_extension("dbf");
    let mut bytes = std::fs::read(&dbf).unwrap();
    let header = usize::from(u16::from_le_bytes(bytes[8..10].try_into().unwrap()));
    assert_eq!((bytes[48], bytes[80]), (4, 18));
    bytes[80] = 5;
    bytes[10..12].copy_from_slice(&8u16.to_le_bytes());
    bytes[48] = 2;
    bytes[32..43].fill(0);
    bytes[32..36].copy_from_slice(b"caf\xe9");
    bytes.truncate(header);
    bytes.extend_from_slice(b" ke    7\x1a");
    std::fs::write(&dbf, bytes).unwrap();
    std::fs::write(path.with_extension("cpg"), "Windows-1252").unwrap();
    let (existing, _) = rustgis_data::io::read_path(&path).unwrap();
    assert_eq!(existing.fields[0].name, "café");
    assert_eq!(existing.value(0, 1), &Cell::Int(7));

    s.log.set_on(true);
    let mark = s.notice_mark();
    s.run("share.exportLayer", &params).unwrap();
    let entry = s.log.entries().last().unwrap();
    assert_eq!(entry.command, "share.exportLayer");
    assert!(entry.inputs.is_empty(), "{entry:?}");
    let notes: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("column declaration")).collect();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].text, format!("{}: changed 2 column declarations (café, code)", path.display()));
    assert_eq!(notes[0].translated(|key, _| key.to_string()), Some("{target}: changed {count} column declarations ({columns})".into()));

    let mark = s.notice_mark();
    s.run("share.exportLayer", &params).unwrap();
    assert!(declaration_notices(&s, mark).is_empty());

    std::fs::write(&dbf, b"not a DBF header").unwrap();
    let mark = s.notice_mark();
    s.run("share.exportLayer", &params).unwrap();
    assert_eq!(declaration_notices(&s, mark), [unavailable_declarations(&path)]);
    assert_eq!(rustgis_data::io::read_path(&path).unwrap().0.value(0, 1), &Cell::Int(7));
}

/// Existing ZIP members are not compared: the successful overwrite explicitly reports that gap.
#[test]
fn export_declarations_report_uncompared_zip_overwrite() {
    let dir = Files::new();
    let path = dir.path().join("places.zip");
    let mut s = places();
    let contents = || {
        rustgis_data::zip::read(&std::fs::read(&path).unwrap())
            .unwrap()
            .into_iter()
            .map(|(name, mut bytes)| {
                if name.ends_with(".dbf") {
                    bytes[1..4].fill(0); // The writer stamps its current day.
                }
                (name, bytes)
            })
            .collect::<Vec<_>>()
    };
    let params = json!({"layer":"Places", "path":path});
    let mark = s.notice_mark();
    s.run("share.exportLayer", &params).unwrap();
    assert!(declaration_notices(&s, mark).is_empty());
    let original = contents();
    let mark = s.notice_mark();
    s.run("share.exportLayer", &params).unwrap();
    assert_eq!(declaration_notices(&s, mark), [unavailable_declarations(&path)]);
    assert_eq!(contents(), original);
}

/// Replacing a GeoPackage feature table compares the declared types of matching columns.
#[test]
fn export_declarations_on_geopackage_replace() {
    let dir = Files::new();
    let path = dir.path().join("places.gpkg");
    let mut s = places();
    let layer = s.map_mut().layers.first_mut().unwrap();
    layer.dataset.fields[0].name = "label".into();
    let code = layer.dataset.ensure_field("code", FieldType::Integer);
    layer.dataset.features.set_value(0, code, Cell::Int(7));
    s.run("share.exportLayer", &json!({"layer": "Places", "path": path})).unwrap();
    {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(
            "ALTER TABLE Places DROP COLUMN label;
             ALTER TABLE Places DROP COLUMN code;
             ALTER TABLE Places ADD COLUMN label TEXT(10) DEFAULT 'kept';
             ALTER TABLE Places ADD COLUMN code MEDIUMINT DEFAULT 7;",
        )
        .unwrap();
    }

    // Use a different GeoPackage as the streamed source so the command keeps chunked export.
    let source = dir.path().join("source.gpkg");
    s.run("share.exportLayer", &json!({"layer": "Places", "path": source})).unwrap();
    s.run("layer.addData", &json!({"name": "Streamed", "path": source, "layer": "Places", "stream": true})).unwrap();
    assert!(s.map().layer_by_name("Streamed").unwrap().is_streamed());

    let params = json!({"layer": "Streamed", "path": path, "mode": "replaceTable", "tableName": "Places"});
    let mark = s.notice_mark();
    s.run("share.exportLayer", &params).unwrap();
    let notes: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("column declaration")).collect();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].text, format!("{} (Places): changed 2 column declarations (label, code)", path.display()));
    assert_eq!(notes[0].translated(|key, _| key.to_string()), Some("{target}: changed {count} column declarations ({columns})".into()));

    let mark = s.notice_mark();
    s.run("share.exportLayer", &json!({"layer": "Places", "path": path, "mode": "replaceTable"})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("column declaration")));
}

fn declaration_notices(s: &Session, mark: u64) -> Vec<&str> {
    s.notices_since(mark).iter().map(|n| n.text.as_str()).filter(|text| text.contains("column declaration")).collect()
}

fn unavailable_declarations(path: &std::path::Path) -> String {
    format!("{}: could not compare the old column declarations", path.display())
}

/// What an export's finalizer would have said keeps its code when the completion is refused.
#[test]
fn write_notices_keep_the_codes_of_values_left_out_when_delivery_is_refused() {
    use crate::{
        analysis::control::Control,
        cmd::exports,
        policy::{AgentAccess, Effects, Revocation, Scope},
    };
    use rustgis_data::loss::LossCode;

    struct Live;
    impl Revocation for Live {
        fn allows(&self, _: Effects) -> bool {
            true
        }
    }

    for (value, codes) in [(f64::NAN, vec![LossCode::DroppedValue]), (1.25, Vec::new())] {
        let dir = Files::new();
        let params = json!({"layer":"Places","path":dir.path().join("places.geojson")});
        let mut s = places();
        let ds = &mut s.map_mut().layers.first_mut().unwrap().dataset;
        ds.fields[0] = Field::new("depth", FieldType::Double);
        ds.features.set_value(0, 0, Cell::Float(value));
        let scope = Scope::agent(AgentAccess::Allow, false, "refused-values", None, std::sync::Arc::new(Live));
        let run = s.with_scope(scope, |s| exports::export_start(s, "share.exportLayer", &params)).unwrap().unwrap();
        let started = run.started();
        let wrote = run.run(&Control::stoppable()).unwrap();
        s.run("project.new", &json!({})).unwrap();
        let mark = s.notice_mark();
        let error = exports::export_land(&mut s, started, Ok(wrote)).unwrap_err();
        assert!(error.contains("completion was refused"), "{error}");
        assert_eq!(s.notices_since(mark).iter().filter_map(|n| n.loss()).collect::<Vec<_>>(), codes, "{value}");
    }
}

/// Each descriptor component is compared independently, including a type or decimals change
/// with the same width. A rejected delivery still says what the completed write changed.
#[test]
fn export_declarations_report_type_and_decimals_even_if_delivery_is_refused() {
    use crate::{
        analysis::control::Control,
        cmd::exports,
        policy::{AgentAccess, Effects, Revocation, Scope},
    };

    struct Live;
    impl Revocation for Live {
        fn allows(&self, _: Effects) -> bool {
            true
        }
    }

    for (offset, value, refused) in [(43, b'F', false), (49, 14, true)] {
        let dir = Files::new();
        let path = dir.path().join("places.shp");
        let dbf = path.with_extension("dbf");
        let mut s = places();
        let ds = &mut s.map_mut().layers.first_mut().unwrap().dataset;
        ds.fields[0] = Field::new("label", FieldType::Double);
        ds.features.set_value(0, 0, Cell::Float(1.25));
        let params = json!({"layer":"Places","path":path});
        s.run("share.exportLayer", &params).unwrap();
        let expected = std::fs::read(&dbf).unwrap();
        let mut old = expected.clone();
        assert_ne!(old[offset], value);
        old[offset] = value;
        std::fs::write(&dbf, old).unwrap();

        let scope = Scope::agent(AgentAccess::Allow, false, "declaration-receipt", None, std::sync::Arc::new(Live));
        let run = s.with_scope(scope, |s| exports::export_start(s, "share.exportLayer", &params)).unwrap().unwrap();
        let started = run.started();
        let wrote = run.run(&Control::stoppable()).unwrap();
        if refused {
            s.run("project.new", &json!({})).unwrap();
        }
        let mark = s.notice_mark();
        let result = exports::export_land(&mut s, started, Ok(wrote));
        let notice = format!("{}: changed 1 column declaration (label)", path.display());
        let seen = declaration_notices(&s, mark);
        if refused {
            let error = result.unwrap_err();
            assert!(error.contains("completion was refused"), "{error}");
            assert_eq!(error.matches(&notice).count(), 1, "{error}");
            assert_eq!(seen.iter().filter(|text| text.contains(&notice)).count(), 1, "{seen:?}");
        } else {
            result.unwrap();
            assert_eq!(seen, [notice]);
        }
        let actual = std::fs::read(&dbf).unwrap();
        assert_eq!((&actual[..1], &actual[4..]), (&expected[..1], &expected[4..]));
    }
}

#[test]
fn export_declarations_match_exact_names_before_unambiguous_shortened_names() {
    let dir = Files::new();
    let path = dir.path().join("places.shp");
    let dbf = path.with_extension("dbf");
    let params = json!({"layer":"Places","path":path});
    let mut s = places();
    let ds = &mut s.map_mut().layers.first_mut().unwrap().dataset;
    ds.fields[0].name = "ABCDEFGHI".into();
    let padded = ds.ensure_field("ABCDEFGHI JK", FieldType::Text);
    ds.features.set_value(0, padded, Cell::Text("kept".into()));
    let legacy = ds.ensure_field("ééééé", FieldType::Text);
    ds.features.set_value(0, legacy, Cell::Text("kept".into()));
    s.run("share.exportLayer", &params).unwrap();
    let mut old = std::fs::read(&dbf).unwrap();
    assert_eq!(&old[64..74], b"ABCDEFGHI ");
    // Both new ASCII names have their own old column. Only the second one's type changed.
    old[75] = b'N';
    // This name expands beyond 10 bytes when the writer switches from Windows-1252 to UTF-8.
    old[96..107].copy_from_slice(b"\xe9\xe9\xe9\xe9\xe9\xe9\0\0\0\0\0");
    old[107] = b'N';
    std::fs::write(&dbf, old).unwrap();
    std::fs::write(path.with_extension("cpg"), "Windows-1252").unwrap();
    let mark = s.notice_mark();
    s.run("share.exportLayer", &params).unwrap();
    assert_eq!(declaration_notices(&s, mark), [format!("{}: changed 2 column declarations (ABCDEFGHI , ééééé)", path.display())]);

    let mut old = std::fs::read(&dbf).unwrap();
    // The second old descriptor now repeats the first name in lower case, with another type.
    // The first descriptor still matches exactly. The new padded name has no old counterpart.
    old[64..75].copy_from_slice(b"abcdefghi\0\0");
    old[75] = b'N';
    std::fs::write(&dbf, old).unwrap();
    let mark = s.notice_mark();
    s.run("share.exportLayer", &params).unwrap();
    assert!(declaration_notices(&s, mark).is_empty());

    // Legacy descriptors can hold eleven bytes without a NUL. Reordering the original
    // fields changes the writer's shortened aliases, but neither field's declaration.
    for reversed in [false, true] {
        let mut s = places();
        let ds = &mut s.map_mut().layers.first_mut().unwrap().dataset;
        ds.fields[0].name = "ABCDEFGHIJK".into();
        let number = ds.ensure_field("ABCDEFGHIJL", FieldType::Integer);
        ds.features.set_value(0, number, Cell::Int(7));
        s.run("share.exportLayer", &params).unwrap();
        let mut old = std::fs::read(&dbf).unwrap();
        old[32..43].copy_from_slice(b"ABCDEFGHIJK");
        old[64..75].copy_from_slice(b"ABCDEFGHIJL");
        std::fs::write(&dbf, old).unwrap();
        if reversed {
            let ds = &mut s.map_mut().layers.first_mut().unwrap().dataset;
            ds.fields.swap(0, 1);
            ds.features.edit_rows(|rows| {
                rows[0].attrs.swap(0, 1);
            });
        }
        let mark = s.notice_mark();
        s.run("share.exportLayer", &params).unwrap();
        assert!(declaration_notices(&s, mark).is_empty(), "reversed={reversed}: {:?}", declaration_notices(&s, mark));
    }
}

/// Covers independently readable declarations, legacy headers, and names the writer numbers.
/// Each row goes through the actual export command and checks the complete declaration notice.
#[test]
fn export_declarations_compare_old_metadata_independently() {
    use std::fs;

    fn descriptor(name: &[u8], ty: u8, width: u16) -> [u8; 32] {
        let mut descriptor = [0; 32];
        descriptor[..name.len()].copy_from_slice(name);
        descriptor[11] = ty;
        descriptor[16..18].copy_from_slice(&width.to_le_bytes());
        descriptor
    }

    let dir = Files::new();
    let changed = "changed 1 column declaration (label)";
    let unavailable = "could not compare the old column declarations";
    let partial = "changed 1 column declaration (label). Could not compare 1 declaration";
    let long_twins: &[&[u8]] = &[b"ABCDEFGHIJK", b"ABCDEFGHIJL"];
    let case_twins: &[&[u8]] = &[b"name", b"NAME"];
    let cpg = Some(b"UTF-8".as_slice());
    let number = "changed 2 column declarations (ABCDEFGHIJ, ABCDEFGH_1)";
    let cases = [
        ("ASCII with unsupported LDID", None, 0xff, Some(changed)),
        ("ASCII with junk CPG", Some(b"OEM".as_slice()), 0xff, Some(changed)),
        ("unchanged ASCII with junk CPG", Some(b"OEM".as_slice()), 0xff, None),
        ("absent DBF", cpg, 0, None),
        ("uppercase DBF", cpg, 0, Some(changed)),
        ("no terminator", cpg, 0, Some(changed)),
        ("record width mismatch", cpg, 0, Some(changed)),
        ("Clipper width with matching low byte", cpg, 0, Some(changed)),
        ("truncated descriptor", cpg, 0, Some(unavailable)),
        ("header ends within descriptor", cpg, 0, Some(unavailable)),
        ("malformed UTF-8", cpg, 0, Some(partial)),
        ("non-ASCII with unsupported LDID", None, 0xff, Some(partial)),
        ("numbered after cutting", cpg, 0, Some(number)),
        ("numbered case twins", cpg, 0, Some("changed 2 column declarations (name, NAME_1)")),
        ("ambiguous cut", cpg, 0, Some(partial)),
        ("alias already matched exactly", cpg, 0, Some("changed 2 column declarations (ABCDEFGHIJ, ABCDEFGH_1)")),
        ("ambiguous written name", cpg, 0, Some("could not compare 2 column declarations")),
        ("retained after rollback", cpg, 0, Some(changed)),
        #[cfg(unix)]
        ("dangling DBF", cpg, 0, None),
        #[cfg(unix)]
        ("dangling CPG", None, 3, Some(partial)),
        #[cfg(unix)]
        ("geometry symlink loop", cpg, 0, Some(changed)),
        #[cfg(unix)]
        ("unreadable CPG", None, 3, Some(partial)),
    ];

    for (i, (case, cpg, ldid, expected)) in cases.into_iter().enumerate() {
        let path = dir.path().join(format!("p{i}.shp"));
        let dbf = path.with_extension("dbf");
        let codepage = path.with_extension("cpg");
        let params = json!({"layer":"Places","path":path});
        let mut s = places();
        let ds = &mut s.map_mut().layers.first_mut().unwrap().dataset;
        ds.fields[0].name = "label".into();
        let (names, fields, width) = match case {
            "numbered after cutting" => (long_twins, &["ABCDEFGHIJK", "ABCDEFGHIJL"][..], 4),
            "numbered case twins" => (case_twins, &["name", "NAME"][..], 4),
            "ambiguous cut" => (long_twins, &["ABCDEFGHIJ"][..], 20),
            "alias already matched exactly" => {
                (&[b"ABCDEFGHIJK".as_slice(), b"ABCDEFGHIJ".as_slice()][..], &["ABCDEFGHIJK", "ABCDEFGHIJ"][..], 4)
            }
            "ambiguous written name" => (&[b"name".as_slice()][..], &["name\0aa", "name\0bb"][..], 4),
            "non-ASCII with unsupported LDID" => (&["café".as_bytes()][..], &["café"][..], 20),
            "malformed UTF-8" | "dangling CPG" | "unreadable CPG" => (&[b"caf\xe9".as_slice()][..], &["café"][..], 20),
            "Clipper width with matching low byte" => (&[][..], &[][..], 260),
            "unchanged ASCII with junk CPG" => (&[][..], &[][..], 4),
            _ => (&[][..], &[][..], 20),
        };
        for name in fields {
            let slot = ds.fields.len();
            ds.fields.push(Field::new(*name, FieldType::Text));
            ds.features.edit_rows(|rows| {
                rows[0].attrs.resize(slot + 1, Cell::Text("kept".into()));
            });
        }
        s.run("share.exportLayer", &params).unwrap();
        let mut old = fs::read(&dbf).unwrap()[..32].to_vec();
        old[29] = ldid;
        old.extend_from_slice(&descriptor(b"label", b'C', width));
        for name in names {
            old.extend_from_slice(&descriptor(name, b'C', 9));
        }
        if case != "no terminator" {
            old.push(0x0d);
        }
        let header_len = u16::try_from(old.len()).unwrap();
        old[8..10].copy_from_slice(&header_len.to_le_bytes());
        let record_len = 1 + width + 9 * names.len() as u16 + u16::from(case == "record width mismatch");
        old[10..12].copy_from_slice(&record_len.to_le_bytes());
        if case == "truncated descriptor" {
            old.truncate(48);
        }
        if case == "header ends within descriptor" {
            old[8..10].copy_from_slice(&48u16.to_le_bytes());
        }
        fs::write(&dbf, old).unwrap();
        fs::remove_file(&codepage).unwrap();
        if let Some(cpg) = cpg {
            fs::write(&codepage, cpg).unwrap();
        }
        match case {
            "uppercase DBF" => fs::rename(&dbf, path.with_extension("DBF")).unwrap(),
            "absent DBF" => fs::remove_file(&dbf).unwrap(),
            #[cfg(unix)]
            "dangling DBF" => {
                fs::remove_file(&dbf).unwrap();
                std::os::unix::fs::symlink("missing", &dbf).unwrap();
            }
            #[cfg(unix)]
            "dangling CPG" => std::os::unix::fs::symlink("missing", &codepage).unwrap(),
            #[cfg(unix)]
            "geometry symlink loop" => {
                fs::remove_file(&path).unwrap();
                std::os::unix::fs::symlink(path.file_name().unwrap(), &path).unwrap();
            }
            #[cfg(unix)]
            "unreadable CPG" => {
                use std::os::unix::fs::PermissionsExt;
                fs::write(&codepage, b"1252").unwrap();
                fs::set_permissions(&codepage, fs::Permissions::from_mode(0o000)).unwrap();
                if fs::File::open(&codepage).is_ok() {
                    eprintln!("skipping unreadable CPG case: this runner can read a mode-000 file");
                    continue;
                }
            }
            _ => {}
        }
        let mark = s.notice_mark();
        if case == "retained after rollback" {
            let script = format!("share.exportLayer {params}\nlayer.remove {{\"layer\":\"missing\"}}");
            assert!(s.run("script.run", &json!({"script":script})).is_err());
        } else {
            s.run("share.exportLayer", &params).unwrap();
        }
        let expected: Vec<_> = expected.into_iter().map(|message| format!("{}: {message}", path.display())).collect();
        assert_eq!(declaration_notices(&s, mark), expected, "{case}");
    }
}

/// Runs the export in a child process so a regression can be stopped and reaped even if it
/// blocks in open or read.
#[cfg(unix)]
#[test]
fn export_declarations_do_not_open_non_regular_sidecars_for_io() {
    const SCENARIO: &str = "RUSTGIS_TEST_OVERWRITE_FIFO";
    let path = if let Some(path) = std::env::var_os(SCENARIO) {
        std::path::PathBuf::from(path)
    } else {
        let dir = Files::new();
        let path = dir.path().join("places.shp");
        let name = concat!(module_path!(), "::export_declarations_do_not_open_non_regular_sidecars_for_io");
        let name = name.split_once("::").unwrap().1;
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env(SCENARIO, &path)
            .spawn()
            .unwrap();
        let start = std::time::Instant::now();
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "FIFO export child: {status}");
                assert!(path.is_file(), "the child did not run the export");
                return;
            }
            if start.elapsed() >= std::time::Duration::from_secs(60) {
                let _ = child.kill();
                child.wait().unwrap();
                panic!("export blocked on a FIFO");
            }
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: poll child exit until the blocked-export deadline
        }
    };
    for extension in ["CpG", "dbf"] {
        let params = json!({"layer":"Places","path":path});
        let mut s = places();
        s.map_mut().layers.first_mut().unwrap().dataset.fields[0].name = "café".into();
        s.run("share.exportLayer", &params).unwrap();
        std::fs::remove_file(path.with_extension(extension.to_ascii_lowercase())).unwrap();
        let sidecar = path.with_extension(extension);
        assert!(std::process::Command::new("mkfifo").arg(&sidecar).status().unwrap().success());

        let mark = s.notice_mark();
        s.run("share.exportLayer", &params).unwrap();
        let expected = if extension == "dbf" {
            unavailable_declarations(&path)
        } else {
            format!("{}: could not compare 1 column declaration", path.display())
        };
        assert_eq!(declaration_notices(&s, mark), [expected]);
        assert!(path.with_extension("dbf").is_file());
        assert!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().all(|entry| !entry.unwrap().file_name().to_string_lossy().starts_with('.'))
        );
    }
}

#[test]
fn export_declarations_are_quiet_on_failed_or_cancelled_overwrite() {
    use crate::{analysis::control::Control, cmd::exports};

    let dir = Files::new();
    let path = dir.path().join("places.shp");
    let params = json!({"layer":"Places","path":path});
    let mut s = places();
    s.run("share.exportLayer", &params).unwrap();
    let dbf = path.with_extension("dbf");
    let mut old = std::fs::read(&dbf).unwrap();
    old[43] = b'N';

    // Count the write's cancellation checks, then stop it at the last one during placement.
    let control = Control::cancelled_at_look(u64::MAX);
    exports::export_start(&mut s, "share.exportLayer", &params).unwrap().run(&control).unwrap();
    assert!(control.looked() > 1);
    std::fs::write(&dbf, &old).unwrap();
    let run = exports::export_start(&mut s, "share.exportLayer", &params).unwrap();
    let started = run.started();
    let done = run.run(&Control::cancelled_at_look(control.looked()));
    let mark = s.notice_mark();
    assert!(exports::export_land(&mut s, started, done).unwrap_err().contains("cancelled"));
    assert!(declaration_notices(&s, mark).is_empty());
    assert_eq!(std::fs::read(&dbf).unwrap(), old);

    s.map_mut().layers.first_mut().unwrap().dataset = Dataset::new("Places", GeometryType::None, vec![]);
    let mark = s.notice_mark();
    assert!(s.run("share.exportLayer", &params).unwrap_err().contains("without geometry as a Shapefile"));
    assert!(declaration_notices(&s, mark).is_empty());
    assert_eq!(std::fs::read(&dbf).unwrap(), old);
}

#[test]
fn export_declarations_cover_table_replacements() {
    let dir = Files::new();
    let mut s = places();
    // A project file can hold a table with geometry. Exercise that command entry point.
    let dataset = s.map().layer_by_name("Places").unwrap().dataset.clone();
    let mut snapshot = serde_json::to_value(&s.project).unwrap();
    snapshot["tables"] = json!([{"id":1, "name":"spatial", "geometry_type":dataset.geometry_type,
        "fields":dataset.fields, "features":dataset.features}]);
    s.run("project.openText", &json!({"text":snapshot.to_string()})).unwrap();
    let path = dir.path().join("places.shp");
    let params = json!({"table":"spatial","path":path});
    s.run("share.exportTable", &params).unwrap();
    let dbf = path.with_extension("dbf");
    let mut old = std::fs::read(&dbf).unwrap();
    old[43] = b'N';
    std::fs::write(&dbf, old).unwrap();
    let mark = s.notice_mark();
    s.run("share.exportTable", &params).unwrap();
    assert_eq!(declaration_notices(&s, mark), [format!("{}: changed 1 column declaration (long_attri)", path.display())]);

    s.run("layer.addDataText", &json!({"fileName":"ranks.csv","text":"label\nfirst\nsecond\n"})).unwrap();
    let path = dir.path().join("ranks.gpkg");
    let mark = s.notice_mark();
    s.run("share.exportTable", &json!({"table":"ranks","path":path})).unwrap();
    s.run("share.exportTable", &json!({"table":"ranks","path":path,"mode":"addTable","tableName":"other"})).unwrap();
    assert!(declaration_notices(&s, mark).is_empty());
    {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("ALTER TABLE ranks DROP COLUMN label; ALTER TABLE ranks ADD COLUMN label TEXT(10);").unwrap();
    }
    let params = json!({"table":"ranks","path":path,"mode":"replaceTable"});
    let mark = s.notice_mark();
    s.run("share.exportTable", &params).unwrap();
    assert_eq!(declaration_notices(&s, mark), [format!("{} (ranks): changed 1 column declaration (label)", path.display())]);
    for (declaration, expected) in [
        ("'\"label\" BLOB' || CAST(x'FF' AS TEXT)", "could not compare 1 column declaration"),
        (
            "'\"label\" TEXT(10), \"bad' || CAST(x'FF' AS TEXT) || '\" TEXT, \"bad_type\" BLOB' || CAST(x'FF' AS TEXT)",
            "changed 1 column declaration (label). Could not compare 2 declarations",
        ),
    ] {
        // SQLite can read the schema and replace this table even when some text isn't UTF-8.
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(&format!(
            "PRAGMA writable_schema=ON;
             UPDATE sqlite_schema SET sql=replace(sql, '\"label\" TEXT', {declaration}) WHERE name='ranks';"
        ))
        .unwrap();
        drop(db);
        let mark = s.notice_mark();
        s.run("share.exportTable", &params).unwrap();
        assert_eq!(declaration_notices(&s, mark), [format!("{} (ranks): {expected}", path.display())]);
    }
    let db = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(db.query_row("SELECT label FROM ranks ORDER BY fid LIMIT 1", [], |r| r.get::<_, String>(0)).unwrap(), "first");
    assert_eq!(db.query_row("SELECT count(*) FROM other", [], |r| r.get::<_, u32>(0)).unwrap(), 2);
}

#[test]
fn export_declarations_count_all_changed_columns_of_a_wide_table() {
    let dir = Files::new();
    let path = dir.path().join("wide.gpkg");
    let mut s = places();
    let ds = &mut s.map_mut().layers.first_mut().unwrap().dataset;
    ds.fields[0].name = "label".into();
    for i in 0..240 {
        ds.ensure_field(&format!("col_{i:03}_{}", "x".repeat(65)), FieldType::Text);
    }
    s.run("share.exportLayer", &json!({"layer":"Places","path":path})).unwrap();
    {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(
            "PRAGMA writable_schema=ON;
             UPDATE sqlite_schema SET sql=replace(sql,' TEXT',' TEXT(10)') WHERE name='Places';",
        )
        .unwrap();
    }
    let mark = s.notice_mark();
    s.run("share.exportLayer", &json!({"layer":"Places","path":path,"mode":"replaceTable"})).unwrap();
    let names = (0..4).map(|i| format!("col_{i:03}_{}…", "x".repeat(32))).collect::<Vec<_>>().join(", ");
    let expected = format!("{} (Places): changed 241 column declarations (label, {names} and 236 more)", path.display());
    assert_eq!(declaration_notices(&s, mark), [expected.as_str()]);
    let notice = s.notices_since(mark).iter().find(|n| n.text == expected).unwrap();
    assert_eq!(notice.translated(|key, _| key.to_owned()), Some("{target}: changed {count} column declarations ({columns})".into()));
}

#[test]
fn exports_report_missing_glyphs_for_named_text() {
    if std::env::var_os("RUSTGIS_TEST_EXPORT_GLYPHS").is_none() {
        let test = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::write_notices::exports_report_missing_glyphs_for_named_text", "--nocapture"])
            .env("RUSTGIS_TEST_EXPORT_GLYPHS", "1")
            .env("RUSTGIS_BUILTIN_FONTS", "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&test.stdout);
        let stderr = String::from_utf8_lossy(&test.stderr);
        assert!(test.status.success() && stdout.contains("1 passed"), "{stdout}\n{stderr}");
        return;
    }

    use rustgis_data::loss::LossCode;

    let files = Files::new();
    let mut failures = Vec::new();
    for (text, count) in [("Tokyo", 0), ("東京", 1)] {
        let mut s = Session::new(Project::default());
        let mut places = Dataset::new("Places", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        places.crs = rustgis_data::raster::Crs::from_epsg(4326);
        places.push(Some(Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))), vec![Cell::Text(text.into())]);
        s.map_mut().add_dataset(places);
        s.run("labels.enable", &json!({"layer":"Places", "on":true})).unwrap();
        s.run("layout.new", &json!({"template":"blank", "width":100, "height":80})).unwrap();
        s.run("layout.addElement", &json!({"kind":"text", "text":text, "x":10, "y":10, "w":60, "h":20})).unwrap();
        s.run("layout.update", &json!({"element":1, "name":"Heading"})).unwrap();

        for (command, file, subject, count) in [
            ("share.exportMap", "map.png", "Places", count),
            ("share.exportMap", "map.tif", "Places", count),
            ("layout.export", "sheet.png", "Heading (1)", count),
            ("layout.export", "sheet.pdf", "Heading (1)", count),
            ("layout.export", "sheet.svg", "Heading (1)", 0),
        ] {
            let path = files.path().join(file);
            let mark = s.notice_mark();
            s.run(command, &json!({"path":path, "width":320, "height":240, "dpi":72})).unwrap();
            assert!(path.is_file(), "{file}");
            if file.ends_with(".svg") {
                // The SVG viewer supplies fonts for editable text.
                assert!(std::fs::read_to_string(&path).unwrap().contains(text));
            }
            let notes = s.notices_since(mark);
            let losses: Vec<_> = notes.iter().filter(|n| n.loss() == Some(LossCode::DroppedGlyph)).collect();
            if losses.len() != count
                || losses
                    .iter()
                    .any(|n| !n.text.contains(subject) || !n.text.contains("2 distinct characters") || !n.text.contains("Noto Sans CJK"))
            {
                failures.push(format!("{file} / {text}, expected {count} glyph loss(es) for {subject}: {notes:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn output_missing_parent_keeps_code_through_command_and_background() {
    use rustgis_data::error::ErrorCode as C;
    let dir = Files::new();
    for command in ["share.exportLayer", "share.exportRaster", "project.saveAs", "project.exportLog"] {
        let path = dir.path().join("missing").join(match command {
            "project.saveAs" => "out.rgis",
            "project.exportLog" => "out.jsonl",
            "share.exportRaster" => "out.tif",
            _ => "out.geojson",
        });
        let params = json!({"path": path, "layer": if command == "share.exportRaster" { "Grid" } else { "Places" }, "cog": true});
        let mut s = places();
        if command == "share.exportRaster" {
            use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
            let raster = Raster::new(
                "Grid",
                1,
                1,
                vec![vec![1.0]],
                GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 },
                Crs::LonLat,
                None,
                ColorHint::Gray,
                "Float32",
            )
            .unwrap();
            s.map_mut().add_raster("Grid", rustgis_map::raster::RasterLayer::from_path(raster, "grid.tif"));
        }
        let error = s.run(command, &params).unwrap_err();
        assert_eq!(C::from_message(&error), Some(C::FileNotFound), "{command}: {error}");
        {
            assert!(error.split_once("\n\n").unwrap().0.contains("Choose an existing output folder"), "{command}: {error}");
            assert!(error.contains(&path.to_string_lossy().to_string()), "{error}");
        }
        assert!(!path.exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        #[cfg(not(target_arch = "wasm32"))]
        if crate::cmd::exports::runs_in_background(command).is_some() {
            let run = crate::cmd::exports::export_start(&mut s, command, &params).unwrap();
            let started = run.started();
            let done = run.run(&rustgis_analysis::control::Control::new());
            let error = crate::cmd::exports::export_land(&mut s, started, done).unwrap_err();
            assert_eq!(C::from_message(&error), Some(C::FileNotFound), "{command}: {error}");
            assert!(!path.exists());
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn native_file_output_retains_storage_code_and_history() {
    use rustgis_data::error::ErrorCode;
    let dir = Files::new();
    let mut s = places();
    let path = dir.path().join("missing").join("out.pmtiles");
    let params = json!({"tool":"vectorToPmtiles", "params":{"input":"Places", "minZoom":0,"maxZoom":0,"output":path}});
    let error = s.run("gp.run", &params).unwrap_err();
    assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::FileNotFound), "{error}");
    assert!(error.contains("Choose an existing output folder"), "{error}");
    assert_eq!(error.matches(path.to_str().unwrap()).count(), 1, "{error}");
    assert!(!path.exists());
    let history = s.project.gp_history.last().unwrap();
    assert!(!history.ok);
    assert_eq!(history.messages.last().unwrap(), &error);
    let directory = dir.path().join("blocked.pmtiles");
    std::fs::create_dir(&directory).unwrap();
    let mut blocked = params.clone();
    blocked["params"]["output"] = json!(directory);
    let error = s.run("gp.run", &blocked).unwrap_err();
    // Directory replacement is an unclassified write refusal on every platform.
    assert_eq!(ErrorCode::from_message(&error), None, "{error}");
    assert_eq!(error.matches(directory.to_str().unwrap()).count(), 1, "{error}");
    assert_eq!(s.project.gp_history.last().unwrap().messages.last().unwrap(), &error);
    assert!(directory.is_dir());
    let accepted = dir.path().join("out.pmtiles");
    let mut params = params;
    params["params"]["output"] = json!(accepted);
    s.run("gp.run", &params).unwrap();
    assert!(accepted.exists());
    assert!(s.project.gp_history.last().unwrap().ok);
}

#[test]
fn terminal_atomic_outputs_keep_storage_code_and_state() {
    use rustgis_data::error::ErrorCode;
    let dir = Files::new();
    let mut s = places();
    s.run("time.set", &json!({"start":"2020-01-01", "end":"2020-01-02", "unit":"day"})).unwrap();
    s.run("animation.add", &Value::Null).unwrap();
    s.run("animation.add", &json!({"seconds":1})).unwrap();
    for (command, file) in [
        ("share.webStyle", "style.json"),
        ("time.export", "time.zip"),
        ("map.exportOrbit", "orbit.zip"),
        ("animation.export", "animation.zip"),
        ("offline.package", "field.rgisfield"),
    ] {
        let path = dir.path().join("missing").join(file);
        let before = serde_json::to_value(&s.project).unwrap();
        let undo = s.history_position();
        let mark = s.notice_mark();
        let params = json!({"path":path,"layer":"Places","width":64,"height":64,"frames":2,"fps":1});
        let error = s.run(command, &params).unwrap_err();
        assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::FileNotFound), "{command}: {error}");
        assert!(error.split_once("\n\n").unwrap().0.contains("Choose an existing output folder"), "{error}");
        assert_eq!(error.matches(path.to_str().unwrap()).count(), 1, "{error}");
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{command}: project rollback");
        assert_eq!(s.history_position(), undo, "{command}: undo");
        assert!(!s.notices_since(mark).iter().any(|n| n.text.starts_with("Shared ")), "{command}: no success");
        #[cfg(not(target_arch = "wasm32"))]
        if crate::cmd::exports::runs_in_background(command).is_some() {
            let run = crate::cmd::exports::export_start(&mut s, command, &params).unwrap();
            let started = run.started();
            let done = run.run(&rustgis_analysis::control::Control::new());
            let error = crate::cmd::exports::export_land(&mut s, started, done).unwrap_err();
            assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::FileNotFound), "{command}: {error}");
            assert_eq!(error.matches(path.to_str().unwrap()).count(), 1, "{error}");
            assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{command}: background rollback");
            assert_eq!(s.history_position(), undo);
        }
        assert!(!path.exists());
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    let path = dir.path().join("style.json");
    s.run("share.webStyle", &json!({"path":path,"layer":"Places"})).unwrap();
    assert!(path.is_file());
    assert_eq!(s.project.shared.len(), 1);
}

#[test]
fn surface_outputs_keep_storage_code_without_output() {
    use rustgis_data::error::ErrorCode;
    let dir = Files::new();
    let (mut s, layer) = super::block_model::blocked();
    for (command, file) in [("map.exportBlock", "block.glb"), ("imagery.mesh", "surface.obj")] {
        let path = dir.path().join("missing").join(file);
        let before = serde_json::to_value(&s.project).unwrap();
        let undo = s.history_position();
        let error = s.run(command, &json!({"path":path,"layer":layer,"texture":256})).unwrap_err();
        assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::FileNotFound), "{command}: {error}");
        assert_eq!(error.matches(path.to_str().unwrap()).count(), 1, "{error}");
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
        assert_eq!(s.history_position(), undo);
        assert!(error.split_once("\n\n").unwrap().0.contains("Choose an existing output folder"), "{error}");
        assert!(!path.exists());
    }
}

#[test]
fn upload_storage_errors_distinguish_input_and_output() {
    use rustgis_data::error::ErrorCode;
    let dir = Files::new();
    let store = dir.path().join("store");
    std::fs::create_dir(&store).unwrap();
    let mut s = places();
    s.run("share.dataStore", &json!({"name":"output", "path":store})).unwrap();
    let source = dir.path().join("source.txt");
    let error = s.run("share.upload", &json!({"path":source})).unwrap_err();
    assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::FileNotFound), "{error}");
    assert_eq!(error.matches(source.to_str().unwrap()).count(), 1, "{error}");
    assert!(!error.contains("Choose an existing output folder"), "input failure: {error}");
    assert!(s.project.shared.is_empty());
    std::fs::write(&source, "kept").unwrap();
    std::fs::remove_dir(&store).unwrap();
    let error = s.run("share.upload", &json!({"path":source})).unwrap_err();
    assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::FileNotFound), "{error}");
    assert!(error.contains("Choose an existing output folder"), "output failure: {error}");
    assert!(error.contains(store.join("source.txt").to_str().unwrap()), "{error}");
    assert!(s.project.shared.is_empty());
    std::fs::create_dir(&store).unwrap();
    s.run("share.upload", &json!({"path":source})).unwrap();
    assert_eq!(std::fs::read_to_string(store.join("source.txt")).unwrap(), "kept");
}

#[cfg(target_os = "linux")]
#[test]
fn upload_copy_failure_removes_destination_and_keeps_both_paths() {
    let dir = Files::new();
    let source = dir.path().join("source");
    let store = dir.path().join("store");
    std::fs::create_dir(&source).unwrap();
    std::fs::create_dir(&store).unwrap();
    let mut s = places();
    s.run("share.dataStore", &json!({"path":store})).unwrap();
    let error = s.run("share.upload", &json!({"path":source})).unwrap_err();
    let destination = store.join("source");
    assert!(error.contains(&format!("copying {} to {}", source.display(), destination.display())), "{error}");
    assert_eq!(error.matches(source.to_str().unwrap()).count(), 1, "{error}");
    assert_eq!(error.matches(destination.to_str().unwrap()).count(), 1, "{error}");
    assert_eq!(rustgis_data::error::ErrorCode::from_message(&error), None, "{error}");
    assert!(!destination.exists());
    assert!(s.project.shared.is_empty());
}
