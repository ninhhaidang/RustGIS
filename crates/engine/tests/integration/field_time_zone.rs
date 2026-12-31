//! The time zone of a field's date-times without one (#1994): how `edit.fieldTimeZone` sets it, what
//! reads it, and how a project keeps it.

use super::common::new_session;
use rustgis_data::loss::LossCode;
use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value, Zone};
use rustgis_engine::{Project, Session};
use serde_json::json;

/// A point layer and a table, each with a date-time field of the same values.
fn sightings() -> (Session, [serde_json::Value; 2]) {
    let mut s = new_session(Project::default());
    let with = |geometry_type| {
        let mut ds =
            Dataset::new("Sightings", geometry_type, vec![Field::new("seen", FieldType::DateTime), Field::new("n", FieldType::Text)]);
        for t in ["2026-03-05T14:30:00", "2026-03-05T20:30:00Z", "2026-03-08T02:30:00", "2026-11-01T01:30:00", "2026-11-01T01:45:00"] {
            let point = (geometry_type == GeometryType::Point).then_some(Geometry::Point(rustgis_data::Coord::new(1.0, 2.0)));
            ds.push(point, vec![Value::parse(t, FieldType::DateTime), Value::Text(t.into())]);
        }
        ds
    };
    let table = s.project.add_table(with(GeometryType::None));
    let layer = s.map_mut().add_dataset(with(GeometryType::Point));
    (s, [json!({"layer": layer}), json!({"table": table})])
}

fn fields<'a>(s: &'a Session, target: &serde_json::Value) -> &'a [Field] {
    match target.get("layer") {
        Some(id) => &s.map().layer(id.as_u64().unwrap() as u32).unwrap().dataset.fields,
        None => &s.project.tables[0].dataset.fields,
    }
}

fn set(s: &mut Session, target: &serde_json::Value, zone: serde_json::Value) -> Result<serde_json::Value, String> {
    let mut p = target.clone();
    p["field"] = json!("seen");
    p["zone"] = zone;
    s.run("edit.fieldTimeZone", &p)
}

fn coded(s: &Session, mark: u64) -> Vec<String> {
    s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::AssumedClockTime)).map(|n| n.text.clone()).collect()
}

#[test]
fn a_zone_is_set_said_undone_and_cleared() {
    let (mut s, targets) = sightings();
    for target in &targets {
        let before: Vec<Value> = match target.get("layer") {
            Some(_) => s.map().layers.last().unwrap().dataset.features.column(0).map(|v| v.to_value()).collect(),
            None => s.project.tables[0].dataset.features.column(0).map(|v| v.to_value()).collect(),
        };
        let mark = s.notice_mark();
        let r = set(&mut s, target, json!("america/chicago")).unwrap();
        assert_eq!(r, json!({"field": "seen", "zone": "America/Chicago", "skipped": 1, "repeated": 2}));
        let said = coded(&s, mark);
        assert_eq!(said.len(), 2, "{said:?}");
        assert!(said[0].contains("'seen': 1 date-time doesn't exist in America/Chicago"), "{said:?}");
        assert!(said[1].contains("'seen': 2 date-times happen twice in America/Chicago"), "{said:?}");
        assert_eq!(fields(&s, target)[0].zone, Zone::find("America/Chicago"));
        // The values stay as written.
        let ds = if target.get("layer").is_some() { &s.map().layers.last().unwrap().dataset } else { &s.project.tables[0].dataset };
        assert_eq!(ds.features.column(0).map(|v| v.to_value()).collect::<Vec<_>>(), before);

        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(fields(&s, target)[0].zone, None);
        s.run("edit.redo", &json!({})).unwrap();
        assert_eq!(fields(&s, target)[0].zone, Zone::find("America/Chicago"));

        // No clock change there: nothing to say. None again: nothing either.
        let mark = s.notice_mark();
        assert_eq!(set(&mut s, target, json!("Asia/Tokyo")).unwrap()["skipped"], 0);
        for none in [json!(null), json!("  ")] {
            assert_eq!(set(&mut s, target, none).unwrap()["zone"], json!(null));
            assert_eq!(fields(&s, target)[0].zone, None);
        }
        assert!(coded(&s, mark).is_empty());

        for (zone, why) in [(json!("Mars/Olympus"), "isn't a time zone"), (json!(6), "zone is a time zone's name")] {
            let e = set(&mut s, target, zone).unwrap_err();
            assert!(e.contains(why), "{e}");
        }
        let mut p = target.clone();
        p["field"] = json!("n");
        p["zone"] = json!("UTC");
        let e = s.run("edit.fieldTimeZone", &p).unwrap_err();
        assert!(e.contains("only a date-time field has a time zone: convert it"), "{e}");
    }
}

/// Selections, definition queries, statistics and the time slider take the clock times in the
/// field's zone; without one, as UTC.
#[test]
fn moments_follow_the_zone() {
    let (mut s, [layer, table]) = sightings();
    let shown = |s: &Session| {
        let l = s.map().layers.last().unwrap();
        match l.resolve_rows(&l.dataset, rustgis_map::rows::Policy::Query, None).unwrap().rows {
            rustgis_map::rows::Rows::All => l.dataset.features.len(),
            rustgis_map::rows::Rows::Subset(rows) => rows.len(),
        }
    };
    s.run("layer.definitionQuery", &json!({"layer": layer["layer"], "where": "seen = '2026-03-05T20:30:00Z'"})).unwrap();
    assert_eq!(shown(&s), 1);
    let stats = |s: &mut Session| {
        s.run("layer.definitionQuery", &json!({"layer": layer["layer"], "where": ""})).unwrap();
        s.run("table.statistics", &json!({"layer": layer["layer"], "field": "seen"})).unwrap()
    };
    assert_eq!(stats(&mut s)["max"], "2026-11-01T01:45:00");
    set(&mut s, &layer, json!("America/Chicago")).unwrap();
    s.run("layer.definitionQuery", &json!({"layer": layer["layer"], "where": "seen = '2026-03-05T20:30:00Z'"})).unwrap();
    assert_eq!(shown(&s), 2);
    assert_eq!(stats(&mut s)["min"], "2026-03-05T14:30:00");
    s.run("time.bind", &json!({"layer": layer["layer"], "field": "seen"})).unwrap();
    let span = rustgis_map::time::field_span(&s.map().layers.last().unwrap().dataset, "seen").unwrap();
    assert_eq!(span.0, rustgis_data::time::parse_text("2026-03-05T20:30:00Z").unwrap());
    // Listed with the fields.
    let listed = s.run("layer.fields", &json!({"layer": layer["layer"]})).unwrap();
    assert_eq!((&listed[0]["timeZone"], &listed[1]["timeZone"]), (&json!("America/Chicago"), &json!(null)));
    // The table's own field is another.
    assert_eq!(fields(&s, &table)[0].zone, None);
}

/// A project keeps the zone by name and requires what reads it; one with none set is saved as
/// before, and one naming a zone this version doesn't have is refused, naming it.
#[test]
fn a_project_keeps_and_requires_the_zone() {
    let (mut s, targets) = sightings();
    let requires = |s: &Session| {
        let text = serde_json::to_string(&s.project).unwrap();
        (text.contains("field-time-zone"), text.contains("\"zone\""), text)
    };
    let (needs, zone, _) = requires(&s);
    assert!(!needs && !zone);
    for target in &targets {
        set(&mut s, target, json!("America/Chicago")).unwrap();
        let (needs, _, text) = requires(&s);
        assert!(needs, "{target}");
        let read = Project::from_json(&text).unwrap();
        let ds = if target.get("layer").is_some() { &read.maps[0].layers.last().unwrap().dataset } else { &read.tables[0].dataset };
        assert_eq!(ds.fields[0].zone, Zone::find("America/Chicago"));
        let e = Project::from_json(&text.replace("America/Chicago", "Mars/Olympus")).map(|_| ()).unwrap_err().to_string();
        assert!(e.contains("Mars/Olympus"), "{e}");
        set(&mut s, target, json!(null)).unwrap();
        assert!(!requires(&s).0, "{target}");
    }
}

/// Read in place, a layer takes a zone too, says only the features in view were checked, and its
/// definition query reads the file again by it.
#[test]
fn a_layer_read_in_place_takes_a_zone() {
    let mut ds = Dataset::new("seen", GeometryType::Point, vec![Field::new("seen", FieldType::DateTime)]);
    for (x, t) in [(1.0, "2026-03-05T14:30:00"), (2.0, "2026-03-05T20:30:00")] {
        ds.push(Some(Geometry::Point(rustgis_data::Coord::new(x, 1.0))), vec![Value::parse(t, FieldType::DateTime)]);
    }
    let path = std::env::temp_dir().join(format!("rustgis-field-zone-{}.fgb", std::process::id()));
    let out = path.with_extension("geojson");
    std::fs::write(&path, rustgis_data::source::fgb::write(&ds).unwrap()).unwrap();
    let mut s = new_session(Project::default());
    let id = s.run("layer.addData", &json!({"path": path, "stream": true})).unwrap()["layer"].as_u64().unwrap() as u32;
    assert!(s.map().layer(id).unwrap().is_streamed());
    s.run("layer.definitionQuery", &json!({"layer": id, "where": "seen = '2026-03-05T20:30:00Z'"})).unwrap();
    let view = rustgis_data::Extent { min_x: 0.0, min_y: 0.0, max_x: 3.0, max_y: 3.0 };
    let shown = |s: &mut Session| {
        let l = s.map_mut().layer_mut(id).unwrap();
        l.sync_source(&view, true);
        let all = 0..l.dataset.features.len();
        let rows = match l.resolve_rows(&l.dataset, rustgis_map::rows::Policy::Query, None).unwrap().rows {
            rustgis_map::rows::Rows::All => all.collect(),
            rustgis_map::rows::Rows::Subset(rows) => rows,
        };
        rows.into_iter().map(|r| l.dataset.value(r, 0).to_string()).collect::<Vec<_>>()
    };
    let at_first = shown(&mut s);
    assert_eq!(at_first.len(), 1, "{at_first:?}");
    let mark = s.notice_mark();
    s.run("edit.fieldTimeZone", &json!({"layer": id, "field": "seen", "zone": "America/Chicago"})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("features in view were checked")), "{:?}", s.notices_since(mark));
    let then = shown(&mut s);
    assert!(then.len() == 1 && then != at_first, "{then:?}");
    // Read whole, as a tool reads it, or a chunk at a time, as an export does, it keeps the zone.
    let l = s.map().layer(id).unwrap();
    let chicago = Zone::find("America/Chicago");
    assert_eq!(l.load_all().unwrap().fields[0].zone, chicago);
    assert_eq!(l.chunk_export().unwrap().unwrap().1.fields[0].zone, chicago);
    let r = s.run("share.exportLayer", &json!({"layer": id, "path": out, "format": "geojson"})).unwrap();
    assert_eq!(r["features"], 1, "{r}");
    let kept = std::fs::read_to_string(&out).unwrap();
    assert!(kept.contains(&then[0]) && !kept.contains(&at_first[0]), "{kept}");
    std::fs::remove_file(out).unwrap();
    std::fs::remove_file(path).unwrap();
}

/// Counted on a worker, the zone lands as it does counted where the command runs, and not on rows
/// changed since.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_count_lands_only_on_the_rows_it_counted() {
    use rustgis_engine::cmd::reads;
    let control = rustgis_analysis::control::Control::new();
    let (mut s, targets) = sightings();
    s.run("edit.enable", &json!({"on": true})).unwrap();
    for target in &targets {
        let mut p = target.clone();
        p["field"] = json!("seen");
        p["zone"] = json!("America/Chicago");
        let read = reads::read_ahead(&mut s, "edit.fieldTimeZone", &p).unwrap().run(&control).unwrap();
        let r = reads::read_land(&mut s, read).unwrap();
        assert_eq!((r["skipped"].as_u64(), r["repeated"].as_u64()), (Some(1), Some(2)));
        assert_eq!(fields(&s, target)[0].zone, Zone::find("America/Chicago"));
        set(&mut s, target, json!(null)).unwrap();

        let read = reads::read_ahead(&mut s, "edit.fieldTimeZone", &p).unwrap().run(&control).unwrap();
        let mut edit = target.clone();
        (edit["row"], edit["field"], edit["value"]) = (json!(0), json!("seen"), json!("2026-03-08T02:45:00"));
        s.run("edit.setValue", &edit).unwrap();
        assert!(reads::read_land(&mut s, read).unwrap_err().contains("changed"));
        assert_eq!(fields(&s, target)[0].zone, None);
    }

    // Asked of the active layer, a zone cleared or set never lands on another that shares its rows.
    let first = s.map().layers.last().unwrap().id;
    let copy = s.map().layer(first).unwrap().dataset.clone();
    let second = s.map_mut().add_dataset(copy);
    for (before, asked) in [(Zone::find("Asia/Tokyo"), json!(null)), (None, json!("Asia/Tokyo"))] {
        for id in [first, second] {
            s.map_mut().layer_mut(id).unwrap().dataset.fields[0].zone = before;
        }
        s.active_layer = Some(first);
        let p = json!({"field": "seen", "zone": asked});
        let read = reads::read_ahead(&mut s, "edit.fieldTimeZone", &p).unwrap().run(&control).unwrap();
        s.active_layer = Some(second);
        let _ = reads::read_land(&mut s, read);
        assert_eq!(s.map().layer(second).unwrap().dataset.fields[0].zone, before, "{p}");
    }
}

/// A row the definition query hides doesn't change how the ones shown compare: its offset would
/// put 02:30, which clocks skip that day, after 03:00.
#[test]
fn a_hidden_row_does_not_change_how_the_others_compare() {
    let mut s = new_session(Project::default());
    let field = Field { zone: Zone::find("America/Chicago"), ..Field::new("seen", FieldType::DateTime) };
    let mut ds = Dataset::new("T", GeometryType::Point, vec![field, Field::new("n", FieldType::Integer)]);
    for (n, t) in (0..).zip(["2026-03-08T02:30:00", "2026-03-08T03:00:00", "2026-03-09T00:00:00Z"]) {
        ds.push(None, vec![Value::parse(t, FieldType::DateTime), Value::Int(n)]);
    }
    let id = s.map_mut().add_dataset(ds);
    let first = |s: &mut Session| s.run("table.statistics", &json!({"layer": id, "field": "seen"})).unwrap()["min"].clone();
    assert_eq!(first(&mut s), "2026-03-08T03:00:00", "all three, by moment");
    s.map_mut().layer_mut(id).unwrap().definition_query = Some("n < 2".into());
    assert_eq!(first(&mut s), "2026-03-08T02:30:00");
}

/// Every way out but PostGIS writes the clock times and says that the zone isn't in it; nothing is
/// said of a layer without one, and a PostGIS table's moments are the zone's.
#[test]
fn a_file_or_copy_without_the_zone_says_so() {
    let (mut s, [layer, _]) = sightings();
    let dir = std::env::temp_dir().join(format!("rustgis-zone-exports-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let said = |s: &mut Session, id: &str, p: &serde_json::Value| -> Vec<String> {
        let mark = s.notice_mark();
        s.run(id, p).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
        s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedTimeZone)).map(|n| n.text.clone()).collect()
    };
    let exports: Vec<_> = ["geojson", "gpkg", "shp", "csv", "parquet", "fgb"]
        .iter()
        .map(|ext| json!({"layer": layer["layer"], "path": dir.join(format!("out.{ext}")).to_string_lossy()}))
        .collect();
    for p in &exports {
        assert!(said(&mut s, "share.exportLayer", p).is_empty(), "no zone is set: {p}");
    }
    // A GeoPackage isn't replaced.
    std::fs::remove_file(dir.join("out.gpkg")).unwrap();
    set(&mut s, &layer, json!("America/Chicago")).unwrap();
    for p in &exports {
        let path = p["path"].as_str().unwrap();
        assert_eq!(
            said(&mut s, "share.exportLayer", p),
            [format!(
                "{path}: the time zone of 1 field(s) is left out: 'seen' of Sightings (America/Chicago). Date-times without a zone are written as they read, so another program may take them as UTC"
            )]
        );
    }
    s.run("select.all", &layer).unwrap();
    assert_eq!(said(&mut s, "edit.copy", &json!({"layer": layer["layer"]})).len(), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Publish to Source and Save to GeoPackage write the clock times, and say so of a field with a
/// zone only when they write one of its values.
#[test]
fn a_publish_or_save_without_the_zone_says_so() {
    let dir = std::env::temp_dir().join(format!("rustgis-zone-saves-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut ds = Dataset::new("t", GeometryType::Point, vec![Field::new("seen", FieldType::DateTime), Field::new("n", FieldType::Text)]);
    for t in ["2026-03-05T14:30:00", "2026-03-06T14:30:00"] {
        let at = Geometry::Point(rustgis_data::Coord::new(1.0, 2.0));
        ds.push(Some(at), vec![Value::parse(t, FieldType::DateTime), Value::Text("a".into())]);
    }
    let run = |s: &mut Session, id: &str, p: serde_json::Value| -> (serde_json::Value, Vec<String>) {
        let mark = s.notice_mark();
        let answer = s.run(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
        let said = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedTimeZone)).map(|n| n.text.clone());
        (answer, said.collect())
    };
    for (file, add, write) in [("t.parquet", "layer.addData", "source.publish"), ("t.gpkg", "gpkg.addLayer", "gpkg.saveEdits")] {
        let path = dir.join(file);
        rustgis_data::io::write_path(&ds, &path).unwrap();
        let mut s = new_session(Project::default());
        s.run(add, &json!({"path": path, "table": "t", "name": "T"})).unwrap();
        s.map_mut().editing.settings.enabled = true;
        assert_eq!(s.map().layer_by_name("T").unwrap().dataset.fields.iter().find(|f| f.name == "seen").unwrap().ty, FieldType::DateTime);
        let edit = |s: &mut Session, value: &str| {
            s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "n", "value": value})).unwrap();
        };
        edit(&mut s, "b");
        assert!(run(&mut s, write, json!({"layer": "T"})).1.is_empty(), "{file}: no zone is set");
        s.run("edit.fieldTimeZone", &json!({"layer": "T", "field": "seen", "zone": "America/Chicago"})).unwrap();
        edit(&mut s, "c");
        // A GeoPackage save writes only what changed: nothing of the zoned field yet.
        if write == "gpkg.saveEdits" {
            assert!(run(&mut s, write, json!({"layer": "T"})).1.is_empty(), "the zoned field isn't written");
            s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "seen", "value": "2026-03-05T14:31:00"})).unwrap();
        }
        let (_, said) = run(&mut s, write, json!({"layer": "T"}));
        assert!(said.len() == 1 && said[0].contains("'seen' of T (America/Chicago)"), "{file}: {said:?}");
        // A save of a row whose zoned field has a zone of its own leaves none out.
        if write == "gpkg.saveEdits" {
            s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "seen", "value": "2026-03-05T14:30:00Z"})).unwrap();
            assert_eq!(run(&mut s, write, json!({"layer": "T"})).1, [""; 0]);
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Polygons to Raster gives the two values it burns a class each, though a polygon the definition
/// query hides has a value with an offset.
#[test]
fn a_hidden_polygon_does_not_merge_the_classes_of_the_others() {
    let mut s = new_session(Project::default());
    let field = Field { zone: Zone::find("America/Chicago"), ..Field::new("seen", FieldType::DateTime) };
    let mut ds = Dataset::new("T", GeometryType::Polygon, vec![field, Field::new("n", FieldType::Integer)]);
    for (n, t) in (0i32..).zip(["2026-03-08T02:00:00", "2026-03-08T03:00:00", "2026-03-09T00:00:00Z"]) {
        let x = f64::from(n) * 3.0;
        let ring = [(x, 0.0), (x + 2.0, 0.0), (x + 2.0, 2.0), (x, 2.0), (x, 0.0)].map(|(x, y)| rustgis_data::Coord::new(x, y)).to_vec();
        ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::parse(t, FieldType::DateTime), Value::Int(i64::from(n))]);
    }
    let id = s.map_mut().add_dataset(ds);
    s.map_mut().layer_mut(id).unwrap().definition_query = Some("n < 2".into());
    let made = s.run("raster.rasterize", &json!({"layer": id, "field": "seen", "cellSize": 1})).unwrap();
    assert_eq!(made["classes"].as_array().map(Vec::len), Some(2), "{made}");
    // Nor does one that is burned with them.
    s.map_mut().layer_mut(id).unwrap().definition_query = None;
    let made = s.run("raster.rasterize", &json!({"layer": id, "field": "seen", "cellSize": 1})).unwrap();
    assert_eq!(made["classes"].as_array().map(Vec::len), Some(3), "{made}");
}
