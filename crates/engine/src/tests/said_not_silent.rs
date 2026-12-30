//! Names cut, keys left out and parameters held or dropped are said, and clean input says
//! nothing (#2639).

use super::*;

/// The notices given since `mark`, as text.
fn said(s: &Session, mark: u64) -> Vec<String> {
    s.notices_since(mark).iter().map(|n| n.text.clone()).collect()
}

/// Whether any notice since `mark` contains `part`.
fn says(s: &Session, mark: u64, part: &str) -> bool {
    said(s, mark).iter().any(|n| n.contains(part))
}

#[test]
fn duplicated_maps_and_layouts_refuse_long_names_and_say_cuts() {
    let mut s = world();
    let long = "m".repeat(crate::cmd::MAX_NAME);
    // A name past the limit is refused, not cut, and leaves the maps as they were.
    let maps = s.project.maps.len();
    let e = s.run("map.duplicate", &json!({"name": "m".repeat(crate::cmd::MAX_NAME + 1)})).unwrap_err();
    assert!(e.contains("at most 200"), "{e}");
    assert_eq!(s.project.maps.len(), maps);
    // A short name: no notice.
    let mark = s.notice_mark();
    s.run("map.duplicate", &json!({"name": "Short"})).unwrap();
    assert!(!says(&s, mark, "is cut to"), "{:?}", said(&s, mark));
    // A name at the limit, taken: cut to fit its number, and said.
    s.run("map.rename", &json!({"name": long})).unwrap();
    let mark = s.notice_mark();
    let r = s.run("map.duplicate", &json!({"name": long})).unwrap();
    assert_eq!(r["name"], format!("{} 2", "m".repeat(198)));
    assert!(says(&s, mark, "Duplicate Map: the name given is cut to 198 characters to fit \" 2\""), "{:?}", said(&s, mark));
    // The default "<map> copy" of a map named at the limit cuts the map's name, and says so.
    let mark = s.notice_mark();
    let r = s.run("map.duplicate", &json!({"map": long})).unwrap();
    assert_eq!(r["name"], format!("{} copy", "m".repeat(195)));
    assert!(says(&s, mark, "Duplicate Map: the copy's name is cut to 195 characters to fit \" copy\""), "{:?}", said(&s, mark));
    // A rename to a taken name at the limit is numbered and says the cut; a short one doesn't.
    let mark = s.notice_mark();
    let r = s.run("map.rename", &json!({"name": long})).unwrap();
    assert_eq!(r["name"], format!("{} 3", "m".repeat(198)));
    assert!(says(&s, mark, "Rename Map: the name given is cut to 198 characters"), "{:?}", said(&s, mark));
    let mark = s.notice_mark();
    s.run("map.rename", &json!({"name": "Plain"})).unwrap();
    assert!(!says(&s, mark, "is cut to"), "{:?}", said(&s, mark));

    // Layouts: the same.
    s.run("layout.new", &json!({"name": long, "template": "blank"})).unwrap();
    let e = s.run("layout.duplicate", &json!({"newName": "l".repeat(crate::cmd::MAX_NAME + 1)})).unwrap_err();
    assert!(e.contains("at most 200"), "{e}");
    let mark = s.notice_mark();
    let r = s.run("layout.duplicate", &json!({})).unwrap();
    assert_eq!(r["name"], format!("{} copy", "m".repeat(195)));
    assert!(says(&s, mark, "Duplicate Layout: the copy's name is cut to 195"), "{:?}", said(&s, mark));
    let mark = s.notice_mark();
    s.run("layout.new", &json!({"name": long, "template": "blank"})).unwrap();
    assert!(says(&s, mark, "New Layout: the name given is cut to 198 characters to fit \" 2\""), "{:?}", said(&s, mark));
    let mark = s.notice_mark();
    s.run("layout.duplicate", &json!({"newName": "Short copy"})).unwrap();
    s.run("layout.rename", &json!({"newName": "Shorter"})).unwrap();
    s.run("layout.new", &json!({"name": "Other", "template": "blank"})).unwrap();
    assert!(!says(&s, mark, "is cut to"), "{:?}", said(&s, mark));
}

#[test]
fn numbered_bookmarks_and_pasted_layers_say_their_cuts() {
    let mut s = world();
    let long = "b".repeat(crate::cmd::navigate::MAX_BOOKMARK_NAME);
    s.run("bookmark.add", &json!({"name": long})).unwrap();
    let mark = s.notice_mark();
    s.run("bookmark.add", &json!({"name": "Here"})).unwrap();
    assert!(!says(&s, mark, "is cut to"), "{:?}", said(&s, mark));
    let r = s.run("bookmark.add", &json!({"name": long})).unwrap();
    assert_eq!(r["name"], format!("{} 2", "b".repeat(118)));
    assert!(says(&s, mark, "New Bookmark: the name given is cut to 118 characters to fit \" 2\""), "{:?}", said(&s, mark));

    // A pasted layer named at the limit, its name taken, is cut to fit " copy": counted.
    let layer = "l".repeat(crate::cmd::layer::MAX_LAYER_NAME);
    s.run("layer.rename", &json!({"layer": "Cities", "name": layer})).unwrap();
    s.run("layer.copy", &json!({"layer": [layer, "Rivers"]})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.paste", &json!({})).unwrap();
    let notices = s.notices_since(mark);
    assert!(notices.iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::ChangedCut)
        && n.text.starts_with("Paste Layers: 1 copied name(s) cut")), "{notices:?}");
    let mark = s.notice_mark();
    s.run("layer.copy", &json!({"layer": "Rivers"})).unwrap();
    s.run("layer.paste", &json!({})).unwrap();
    assert!(!says(&s, mark, "cut"), "{:?}", said(&s, mark));
}

#[test]
fn a_downloaded_layer_named_from_a_long_address_says_the_cut() {
    let mut s = world();
    let csv = b"name,lon,lat\nA,1,2\n".to_vec();
    let long = format!("https://example.org/{}.csv", "d".repeat(150));
    let id = s.download_started();
    assert!(s.download_landed(id, csv.clone()));
    let mark = s.notice_mark();
    s.run("layer.addDownload", &json!({"id": id, "url": long})).unwrap();
    assert!(
        says(
            &s,
            mark,
            "Add Downloaded Data: the address's file name is 154 characters, so the file name the layer is named from is cut to 120"
        ),
        "{:?}",
        said(&s, mark)
    );
    // A zip's layers are named by the files in it: nothing to say of its address.
    let long_zip = format!("https://example.org/{}.zip", "z".repeat(150));
    assert_eq!(crate::cmd::layer::url_name_cut("Add Downloaded Data", &long_zip, &json!({}), b"PK\x03\x04rest"), None);
    assert!(crate::cmd::layer::url_name_cut("Add Downloaded Data", &long_zip, &json!({}), b"not a zip").is_some());
    // A .shp address's zip is made of its parts and named from the address: said.
    let long_shp = format!("https://example.org/{}.shp", "s".repeat(150));
    assert!(crate::cmd::layer::url_name_cut("Add Downloaded Data", &long_shp, &json!({}), b"PK\x03\x04rest").is_some());
    // A CityJSON model's added ".city" doesn't hide a cut.
    let city = format!("https://example.org/{}.json", "c".repeat(120));
    let model = br#"{"type":"CityJSON","version":"2.0","CityObjects":{},"vertices":[],"transform":{"scale":[1,1,1],"translate":[0,0,0]}}"#;
    assert!(crate::cmd::layer::url_file_name(&city, model).unwrap().ends_with(".city.json"));
    assert!(crate::cmd::layer::url_name_cut("Add Downloaded Data", &city, &json!({}), model).is_some());
    // A long "extension" that isn't one is dropped, the short stem kept whole: nothing cut.
    let odd = format!("https://example.org/a.{}", "x".repeat(121));
    assert_eq!(
        crate::cmd::layer::url_name_cut("Add Downloaded Data", &odd, &json!({}), br#"{"type":"FeatureCollection","features":[]}"#),
        None
    );
    // Named, or a short address: nothing to say.
    for (url, name) in [(long.as_str(), Some("Named")), ("https://example.org/short.csv", None)] {
        let id = s.download_started();
        assert!(s.download_landed(id, csv.clone()));
        let mark = s.notice_mark();
        let mut p = json!({"id": id, "url": url});
        if let Some(n) = name {
            p["name"] = json!(n);
        }
        s.run("layer.addDownload", &p).unwrap();
        assert!(!says(&s, mark, "file name is"), "{:?}", said(&s, mark));
    }
}

#[test]
fn a_project_with_keys_this_version_doesnt_read_says_so() {
    use crate::project::ReadPart;
    let mut s = world();
    s.run("layout.new", &json!({"name": "Page", "template": "blank"})).unwrap();
    let (text, _) = s.project.saved_text(None).unwrap();
    let unknown = |p: &mut Project| format!("{:?}", p.take_read_notices(&crate::project::ALL_PARTS));
    // A clean file: nothing left out, nothing said.
    let mut clean = Project::from_json(&text).unwrap();
    let notes = unknown(&mut clean);
    assert!(!notes.contains("doesn't read"), "{notes}");

    let mut file: Value = serde_json::from_str(&text).unwrap();
    file["glow"] = json!(1);
    file["maps"][0]["haze"] = json!(true);
    file["maps"][0]["layers"][0]["shine"] = json!({"a": 1});
    file["maps"][0]["layers"][1]["shine"] = json!(2);
    file["maps"][0]["layers"][2]["shine"] = json!(3);
    file["maps"][0]["layers"][3]["shine"] = json!(4);
    file["layouts"][0]["tilt"] = json!(5);
    file["layouts"][0]["a\nb\u{202E}c"] = json!(6);
    let mut opened = Project::from_json(&file.to_string()).unwrap();
    let maps = format!("{:?}", opened.take_read_notices(&[ReadPart::Maps]));
    assert!(maps.contains("\"5\"") && maps.contains("maps.0.haze") && maps.contains("and 2 more"), "{maps}");
    let mut opened = Project::from_json(&file.to_string()).unwrap();
    let layouts = format!("{:?}", opened.take_read_notices(&[ReadPart::Layouts]));
    assert!(layouts.contains("\"2\"") && layouts.contains("layouts.0.tilt") && layouts.contains("a b c"), "{layouts}");
    let mut opened = Project::from_json(&file.to_string()).unwrap();
    let items = format!("{:?}", opened.take_read_notices(&[ReadPart::Items]));
    assert!(items.contains("\"1\"") && items.contains("glow") && !items.contains("haze"), "{items}");

    // An import that takes only the first map counts and names only its keys, not the second's.
    let mut two = file.clone();
    let mut first = serde_json::from_str::<Value>(&text).unwrap()["maps"][0].clone();
    first["mist"] = json!(1);
    first["name"] = json!("First");
    if let Some(maps) = two["maps"].as_array_mut() {
        maps.insert(0, first);
    }
    let mut taken = Project::from_import_maps_json(&two.to_string(), None, 1).unwrap();
    let maps = format!("{:?}", taken.take_read_notices(&[ReadPart::Maps]));
    assert!(maps.contains("Plain(\"1\")") && maps.contains("maps.0.mist") && !maps.contains("maps.1"), "{maps}");

    // Opened by the session, each part's keys come in one notice.
    let dir = std::env::temp_dir().join(format!("rustgis-unknown-keys-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("keys.rgis");
    std::fs::write(&path, file.to_string()).unwrap();
    let mark = s.notice_mark();
    s.run("project.open", &json!({"path": path})).unwrap();
    let notes = said(&s, mark);
    assert_eq!(notes.iter().filter(|n| n.contains("key(s) this version doesn't read were left out")).count(), 3, "{notes:?}");
    std::fs::write(&path, &text).unwrap();
    let mark = s.notice_mark();
    s.run("project.open", &json!({"path": path})).unwrap();
    assert!(!says(&s, mark, "doesn't read"), "{:?}", said(&s, mark));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn label_repeat_and_line_offset_where_they_do_nothing_are_said() {
    let mut s = world();
    // On points: kept, and said.
    let mark = s.notice_mark();
    s.run("labels.placement", &json!({"layer": "Cities", "repeat": 100, "lineOffset": 4})).unwrap();
    assert!(says(&s, mark, "Cities: repeat and lineOffset kept, but it does nothing here"), "{:?}", said(&s, mark));
    let c = &s.map().layer_by_name("Cities").unwrap().labels.default;
    assert!(c.repeat.is_some() && c.line_offset == 4.0);
    // On lines placed parallel: nothing to say; nor for 0 or null, which take them away.
    let mark = s.notice_mark();
    s.run("labels.placement", &json!({"layer": "Rivers", "position": "parallel", "repeat": 100, "lineOffset": 4})).unwrap();
    s.run("labels.placement", &json!({"layer": "Cities", "repeat": 0, "lineOffset": null})).unwrap();
    assert!(!says(&s, mark, "kept, but"), "{:?}", said(&s, mark));
    // A line class placed another way: said.
    let mark = s.notice_mark();
    s.run("labels.placement", &json!({"layer": "Rivers", "position": "center", "lineOffset": 2})).unwrap();
    assert!(says(&s, mark, "Rivers: lineOffset kept"), "{:?}", said(&s, mark));
}

#[test]
fn layout_shape_values_held_to_their_limits_are_said() {
    let mut s = world();
    s.run("layout.new", &json!({"name": "Page", "template": "blank"})).unwrap();
    let mark = s.notice_mark();
    let r = s
        .run(
            "layout.addElement",
            &json!({"kind": "rectangle", "x": 10, "y": 10, "w": 50, "h": 30, "width": 80, "radius": 70, "background": {"padding": 1e9}}),
        )
        .unwrap();
    let notes = said(&s, mark);
    let held = notes.iter().find(|n| n.starts_with("Add Element:")).cloned().unwrap_or_default();
    assert!(
        held.contains("width 80 held to 50")
            && held.contains("radius 70 held to 50")
            && held.contains("background padding 1000000000 held to 50"),
        "{notes:?}"
    );
    let id = r["element"].clone();
    // Within the limits: nothing said.
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "rectangle", "x": 10, "y": 10, "w": 50, "h": 30, "width": 2, "radius": 5})).unwrap();
    s.run("layout.update", &json!({"element": id, "width": 3, "radius": 4, "background": {"padding": 2}})).unwrap();
    s.run("layout.addElement", &json!({"kind": "line", "x": 10, "y": 10, "w": 50, "h": 30, "width": 1})).unwrap();
    assert!(!says(&s, mark, "held to"), "{:?}", said(&s, mark));
    // Past them on an update, and a line thinner than its least: said.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "radius": 90})).unwrap();
    s.run("layout.addElement", &json!({"kind": "line", "x": 10, "y": 10, "w": 50, "h": 30, "width": 0.01})).unwrap();
    assert!(says(&s, mark, "Element Properties: radius 90 held to 50"), "{:?}", said(&s, mark));
    assert!(says(&s, mark, "Add Element: width 0.01 held to 0.1"), "{:?}", said(&s, mark));
}

#[test]
fn gp_env_says_a_cell_size_dropped_with_its_system() {
    let mut s = world();
    s.run("gp.env", &json!({"crs": "EPSG:32616", "cellSize": 100})).unwrap();
    // The same system again keeps it: nothing to say.
    let mark = s.notice_mark();
    s.run("gp.env", &json!({"crs": "EPSG:32616"})).unwrap();
    // Another system with its own cell size: nothing dropped unsaid.
    s.run("gp.env", &json!({"crs": "EPSG:32617", "cellSize": 50})).unwrap();
    assert!(!says(&s, mark, "dropped with that system"), "{:?}", said(&s, mark));
    // Another system without one: said.
    let mark = s.notice_mark();
    s.run("gp.env", &json!({"crs": "EPSG:3857"})).unwrap();
    assert!(says(&s, mark, "the cell size 50 was in"), "{:?}", said(&s, mark));
    assert_eq!(s.project.gp_env.projected.and_then(|g| g.cell_size), None);
    // A change with cellSize null gives the new system none: said too.
    s.run("gp.env", &json!({"crs": "EPSG:32616", "cellSize": 100})).unwrap();
    let mark = s.notice_mark();
    s.run("gp.env", &json!({"crs": "EPSG:32617", "cellSize": null})).unwrap();
    assert!(says(&s, mark, "the cell size 100 was in"), "{:?}", said(&s, mark));
    // The system cleared, with null or blank text: said; cleared with no cell size: nothing.
    for clear in [json!(null), json!(" ")] {
        s.run("gp.env", &json!({"crs": "EPSG:32616", "cellSize": 100})).unwrap();
        let mark = s.notice_mark();
        s.run("gp.env", &json!({"crs": clear})).unwrap();
        assert!(says(&s, mark, "the cell size 100 in"), "{:?}", said(&s, mark));
    }
    let mark = s.notice_mark();
    s.run("gp.env", &json!({"crs": null})).unwrap();
    assert!(!says(&s, mark, "cell size"), "{:?}", said(&s, mark));
}

/// Every project fixture, of each format and capability, opens with only keys this version reads,
/// but `unknown_keys.rgis`, whose key another program wrote is said (#2639).
#[test]
fn the_schema_fixtures_have_no_keys_left_out() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema/fixtures");
    let mut read = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "rgis") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let mut p = Project::from_json(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let notes = format!("{:?}", p.take_read_notices(&crate::project::ALL_PARTS));
        if path.file_name().is_some_and(|n| n == "unknown_keys.rgis") {
            assert!(notes.contains("doesn't read") && notes.contains("future_setting"), "{notes}");
            continue;
        }
        assert!(!notes.contains("doesn't read"), "{}: {notes}", path.display());
        read += 1;
    }
    assert!(read > 20, "{read} fixtures read");
}

fn stroke_project() -> Project {
    let mut p = Project::default();
    p.maps[0]
        .add_layer(rustgis_map::Layer::new(1, rustgis_data::Dataset::new("Stroke test", rustgis_data::GeometryType::Polyline, vec![])));
    p
}

#[test]
fn stroke_repairs_are_coded_at_commands_and_file_boundaries() {
    use rustgis_data::loss::LossCode;
    let mut s = Session::new(stroke_project());
    let changed =
        json!({"layer":"Stroke test","strokes":[{"width":80,"offset":500,"markers":{"mark":"circle","size":500,"interval":50000}}]});
    let mark = s.notice_mark();
    s.run("layer.lineStrokes", &changed).unwrap();
    let notes = s.notices_since(mark);
    let loss: Vec<_> = notes.iter().filter(|n| n.loss() == Some(LossCode::ChangedRepaired)).collect();
    assert_eq!(loss.len(), 1);
    assert!(loss[0].text.contains("4 line stroke setting(s)") && loss[0].text.contains("Stroke test"), "{notes:?}");
    let stroke = s.map().layers[0].line_strokes[0];
    assert_eq!((stroke.width, stroke.offset), (Some(50.0), 100.0));
    assert_eq!((stroke.markers.unwrap().size, stroke.markers.unwrap().interval), (100.0, 10000.0));
    s.run("edit.undo", &json!({})).unwrap();
    assert!(s.map().layers[0].line_strokes.is_empty());
    let mark = s.notice_mark();
    s.run("layer.lineStrokes", &json!({"layer":"Stroke test","strokes":[{"width":2,"offset":0}]})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| n.loss().is_none()));

    let file: Value = serde_json::from_str(include_str!("../../../../schema/fixtures/stroke_repairs.rgis")).unwrap();
    let text = file.to_string();
    let mut opened = Session::new(Project::default());
    let mark = opened.notice_mark();
    opened.run("project.openText", &json!({"text":text})).unwrap();
    let notes = opened.notices_since(mark);
    for (code, count) in [(LossCode::DroppedOverLimit, "4 line stroke(s)"), (LossCode::ChangedRepaired, "17 line stroke setting(s)")] {
        let losses: Vec<_> = notes.iter().filter(|n| n.loss() == Some(code) && n.text.contains("line stroke")).collect();
        assert_eq!(losses.len(), 1, "{notes:?}");
        assert!(losses[0].text.contains(count) && losses[0].text.contains("Stroke test"), "{notes:?}");
    }
    assert_eq!(opened.map().layers[0].line_strokes.len(), 16);
    let (clean, _) = opened.project.saved_text(None).unwrap();
    let mark = opened.notice_mark();
    opened.run("project.openText", &json!({"text":clean})).unwrap();
    assert!(opened.notices_since(mark).iter().all(|n| !n.text.contains("line stroke")));

    let layer = file["maps"][0]["layers"][0].to_string();
    let mut added = Session::new(Project::default());
    let mark = added.notice_mark();
    crate::cmd::layer::add_layer_text(&mut added, &layer).unwrap();
    assert!(added.notices_since(mark).iter().any(|n| n.loss() == Some(LossCode::DroppedOverLimit) && n.text.contains("4 line stroke(s)")));
}

#[test]
fn stroke_repair_counts_treat_equivalent_angles_as_clean() {
    use rustgis_map::symbology::StrokeRepairs;
    let mut s = Session::new(stroke_project());
    let mark = s.notice_mark();
    s.run("layer.lineStrokes", &json!({"layer":"Stroke test","strokes":[{"markers":{"mark":"circle","angle":-45}}]})).unwrap();
    assert_eq!(s.map().layers[0].line_strokes[0].markers.unwrap().angle, 315.0);
    assert!(s.notices_since(mark).iter().all(|n| n.loss().is_none()));
    let mut file = serde_json::to_value(stroke_project()).unwrap();
    file["maps"][0]["layers"][0]["line_strokes"] = json!([{"markers":{"angle":-45}}]);
    let mut read = Project::from_json(&file.to_string()).unwrap();
    assert_eq!(read.maps[0].layers[0].stroke_reads.all, StrokeRepairs::default());
    assert_eq!(read.maps[0].layers[0].line_strokes[0].markers.unwrap().angle, 315.0);
    assert!(read.take_read_notices(&crate::project::ALL_PARTS).iter().all(|n| !n.english().contains("line stroke")));
}

#[test]
fn stroke_repair_counts_stay_with_their_layer_and_renderer() {
    use rustgis_map::symbology::StrokeRepairs;
    let mut file = serde_json::to_value(stroke_project()).unwrap();
    let layer = &mut file["maps"][0]["layers"][0];
    layer["line_strokes"] = json!(vec![json!({"width":80}); 18]);
    layer["renderer"] = json!({"Unique":{"field":"kind", "classes":[],
        "other":rustgis_map::Symbol::default_for(rustgis_data::GeometryType::Polyline,0), "ramp":rustgis_map::Ramp::default()}});
    layer["renderer"]["Unique"]["other_strokes"] = json!([{"width":80}]);
    layer["renderer"]["Unique"]["class_strokes"] = json!({"A":[{"offset":500}]});
    let layer = layer.clone();
    let read: rustgis_map::Layer = serde_json::from_value(layer.clone()).unwrap();
    assert_eq!(read.stroke_reads.all, StrokeRepairs { dropped: 2, adjusted: 18 });
    assert_eq!(read.stroke_reads.renderer, StrokeRepairs { dropped: 0, adjusted: 2 });
    let clean: rustgis_map::Layer = serde_json::from_value(serde_json::to_value(&read).unwrap()).unwrap();
    assert_eq!(clean.stroke_reads, Default::default());
    let mut imported = Session::new(Project::default());
    let mark = imported.notice_mark();
    imported.run("style.import", &json!({"text":layer.to_string()})).unwrap();
    let notes = imported.notices_since(mark);
    assert!(
        notes
            .iter()
            .any(|n| n.loss() == Some(rustgis_data::loss::LossCode::ChangedRepaired) && n.text.contains("2 line stroke setting(s)")),
        "{notes:?}"
    );
    assert!(
        notes.iter().all(|n| !n.text.contains("line stroke(s) past")),
        "the layer's own strokes are not imported as a style: {notes:?}"
    );
    let mut imported_map = Session::new(Project::default());
    let mark = imported_map.notice_mark();
    imported_map.run("map.import", &json!({"text":file["maps"][0].to_string()})).unwrap();
    assert!(
        imported_map
            .notices_since(mark)
            .iter()
            .any(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedOverLimit) && n.text.contains("2 line stroke(s)"))
    );
    let mut reopened: crate::project::StyleItem = serde_json::from_value(json!({"name":"Read style", "geometry":"Polyline",
        "renderer":layer["renderer"], "labels":layer["labels"], "transparency":0}))
    .unwrap();
    assert_eq!(reopened.stroke_repairs.adjusted, 2);
    let same = reopened.clone();
    reopened.stroke_repairs = Default::default();
    assert_eq!(same, reopened, "repair metadata is not a style change");
}

#[test]
fn stroke_repair_reports_saved_dash_changes() {
    use rustgis_data::loss::LossCode;
    for (raw, expected) in [(json!([900, 2]), vec![500.0, 2.0]), (json!(vec![1; 12]), vec![1.0; 8]), (json!([0, 0]), vec![])] {
        let mut file = serde_json::to_value(stroke_project()).unwrap();
        file["maps"][0]["layers"][0]["line_strokes"] = json!([{"dash":raw}]);
        let mut read = Project::from_json(&file.to_string()).unwrap();
        let dash = read.maps[0].layers[0].line_strokes[0].dash.map(|d| d.steps().to_vec()).unwrap_or_default();
        assert_eq!(dash, expected);
        let notes = read.take_read_notices(&crate::project::ALL_PARTS);
        let repairs: Vec<_> =
            notes.iter().filter(|n| n.loss == Some(LossCode::ChangedRepaired) && n.english().contains("line stroke")).collect();
        assert_eq!(repairs.len(), 1, "{notes:?}");
        assert!(repairs[0].english().contains("1 line stroke setting(s)") && repairs[0].english().contains("Stroke test"));
        let (clean, _) = read.saved_text(None).unwrap();
        let mut clean = Project::from_json(&clean).unwrap();
        assert!(clean.take_read_notices(&crate::project::ALL_PARTS).iter().all(|n| !n.english().contains("line stroke")));
    }
    // A dash belonging to a discarded stroke contributes only the dropped-stroke notice.
    let mut file = serde_json::to_value(stroke_project()).unwrap();
    let mut strokes = vec![json!({"width":2}); 16];
    strokes.push(json!({"dash":[900,2]}));
    file["maps"][0]["layers"][0]["line_strokes"] = json!(strokes);
    let read = Project::from_json(&file.to_string()).unwrap();
    assert_eq!(read.maps[0].layers[0].stroke_reads.all, rustgis_map::symbology::StrokeRepairs { dropped: 1, adjusted: 0 });
}

#[test]
fn stroke_repair_group_files_report_loss_and_clean_input_is_quiet() {
    use rustgis_data::loss::LossCode;
    let file: Value = serde_json::from_str(include_str!("../../../../schema/fixtures/stroke_repairs.rgis")).unwrap();
    let group = json!({"format":2,"requires":["layer-group"],"groups":[{"id":1,"name":"Stroke group","children":[1]}],"layers":file["maps"][0]["layers"]});
    let mut added = Session::new(Project::default());
    let mark = added.notice_mark();
    crate::cmd::layer::add_layer_text(&mut added, &group.to_string()).unwrap();
    let notes = added.notices_since(mark);
    assert!(
        notes
            .iter()
            .any(|n| n.loss() == Some(LossCode::DroppedOverLimit) && n.text.contains("4 line stroke(s)") && n.text.contains("Stroke test")),
        "{notes:?}"
    );
    assert!(notes.iter().any(|n| n.loss() == Some(LossCode::ChangedRepaired) && n.text.contains("17 line stroke setting(s)")), "{notes:?}");
    let clean = json!({"format":2,"requires":["layer-group"],"groups":added.map().groups,"layers":added.map().layers});
    let mut next = Session::new(Project::default());
    let mark = next.notice_mark();
    crate::cmd::layer::add_layer_text(&mut next, &clean.to_string()).unwrap();
    assert!(next.notices_since(mark).iter().all(|n| !n.text.contains("line stroke")));
}

#[test]
fn stroke_repair_counts_ignore_a_replaced_class_stack() {
    let renderer = json!({"Unique":{"field":"kind","classes":[],
        "other":rustgis_map::Symbol::default_for(rustgis_data::GeometryType::Polyline,0),
        "ramp":rustgis_map::Ramp::default(),"class_strokes":{"A":[{"dash":[900,2]}]}}});
    let raw = renderer.to_string();
    let first = r#""class_strokes":{"A":[{"dash":[900,2]}]}"#;
    assert!(raw.contains(first));
    let raw = raw.replacen(first, r#""class_strokes":{"A":[{"dash":[900,2]}],"A":[{"dash":[4,2]}]}"#, 1);
    let (read, repairs) = rustgis_map::symbology::counted_stroke_repairs(|| serde_json::from_str::<rustgis_map::Renderer>(&raw));
    read.unwrap();
    assert_eq!(repairs, rustgis_map::symbology::StrokeRepairs::default());
}

#[test]
fn kriging_gp_run_neighbours_limits() {
    let mut s = world();
    // Above 32 caps at 32 with one notice naming both values (#4594).
    let mark = s.notice_mark();
    s.run(
        "gp.run",
        &json!({"tool": "kriging", "params": {"input": "Cities", "field": "pop_max", "extent": "-10,35,20,55", "pixelSize": 5, "neighbours": 50, "output": "k50"}}),
    )
    .unwrap();
    let notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("neighbours")).collect();
    assert_eq!(notices.len(), 1, "{:?}", said(&s, mark));
    assert!(notices[0].text.contains("50") && notices[0].text.contains("using at most 32"), "{}", notices[0].text);

    // Non-whole and below-2 values are refused naming the accepted range, with no clamp notice.
    for bad in [json!(2.9), json!(1), json!(0), json!(-3), json!("abc")] {
        let mark = s.notice_mark();
        let err = s
            .run(
                "gp.run",
                &json!({"tool": "kriging", "params": {"input": "Cities", "field": "pop_max", "extent": "-10,35,20,55", "pixelSize": 5, "neighbours": bad}}),
            )
            .unwrap_err();
        assert!(err.contains("whole number") && err.contains("2 to 32"), "bad={bad}: {err}");
        assert!(s.notices_since(mark).iter().all(|n| n.error), "bad={bad}: {:?}", said(&s, mark));
    }

    // Values within 2..=32 (and default) give no neighbours notice.
    for clean in [json!(2), json!(12), json!(32), json!(null)] {
        let mark = s.notice_mark();
        s.run(
            "gp.run",
            &json!({"tool": "kriging", "params": {"input": "Cities", "field": "pop_max", "extent": "-10,35,20,55", "pixelSize": 5, "neighbours": clean}}),
        )
        .unwrap();
        assert!(!says(&s, mark, "neighbours"), "clean={clean}: {:?}", said(&s, mark));
    }
}

#[test]
fn analysis_interpolate_power_and_neighbors_limits() {
    let mut s = world();
    // Power above 10 clamps to 10 with one translatable notice naming both values (#4594).
    let mark = s.notice_mark();
    s.run("analysis.interpolate", &json!({"layer": "Cities", "field": "pop_max", "cellSize": 10, "power": 20, "name": "p20"})).unwrap();
    let notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("power")).collect();
    assert_eq!(notices.len(), 1, "{:?}", said(&s, mark));
    assert!(
        notices[0].text.contains("20") && notices[0].text.contains("0.5 to 10") && notices[0].text.contains("using 10"),
        "{}",
        notices[0].text
    );
    let translated = notices[0].translated(|key, args| {
        assert!(key.contains("{asked}") && key.contains("{min}") && key.contains("{max}") && key.contains("{used}"), "{key}");
        args.iter().fold(key.to_string(), |text, (name, value)| text.replace(&format!("{{{name}}}"), value))
    });
    assert_eq!(translated.as_deref(), Some(notices[0].text.as_str()));

    // Power below 0.5 clamps to 0.5 with one notice naming both values.
    let mark = s.notice_mark();
    s.run("analysis.interpolate", &json!({"layer": "Cities", "field": "pop_max", "cellSize": 10, "power": 0.1, "name": "p01"})).unwrap();
    let notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("power")).collect();
    assert_eq!(notices.len(), 1, "{:?}", said(&s, mark));
    assert!(
        notices[0].text.contains("0.1") && notices[0].text.contains("0.5 to 10") && notices[0].text.contains("using 0.5"),
        "{}",
        notices[0].text
    );

    // Non-numeric power is refused.
    let mark = s.notice_mark();
    let err = s.run("analysis.interpolate", &json!({"layer": "Cities", "field": "pop_max", "cellSize": 10, "power": "steep"})).unwrap_err();
    assert!(err.contains("power") && err.contains("0.5 to 10"), "{err}");
    assert!(s.notices_since(mark).iter().all(|n| n.error), "{:?}", said(&s, mark));

    // Neighbors above 32 caps at 32 with one notice naming both values.
    let mark = s.notice_mark();
    s.run("analysis.interpolate", &json!({"layer": "Cities", "field": "pop_max", "cellSize": 10, "neighbors": 50, "name": "n50"})).unwrap();
    let notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("neighbors")).collect();
    assert_eq!(notices.len(), 1, "{:?}", said(&s, mark));
    assert!(
        notices[0].text.contains("50") && notices[0].text.contains("1 to 32") && notices[0].text.contains("using at most 32"),
        "{}",
        notices[0].text
    );

    // With fewer than 32 points, the cap notice still reports the cap ("using at most 32"), not a false count.
    let mut few = rustgis_data::Dataset::new(
        "FewPts",
        rustgis_data::GeometryType::Point,
        vec![rustgis_data::Field::new("v", rustgis_data::FieldType::Double)],
    );
    for (x, y, v) in [(0.0, 0.0, 1.0), (1.0, 0.0, 2.0), (0.5, 1.0, 3.0)] {
        few.push(Some(rustgis_data::Geometry::Point(rustgis_data::Coord::new(x, y))), vec![rustgis_data::Value::Float(v)]);
    }
    s.map_mut().add_dataset(few);
    let mark = s.notice_mark();
    s.run("analysis.interpolate", &json!({"layer": "FewPts", "field": "v", "cellSize": 0.5, "neighbors": 50, "name": "few50"})).unwrap();
    let notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("neighbors")).collect();
    assert_eq!(notices.len(), 1, "{:?}", said(&s, mark));
    assert!(notices[0].text.contains("50") && notices[0].text.contains("using at most 32"), "{}", notices[0].text);

    // Non-whole or below-1 neighbors are refused naming the accepted range.
    for bad in [json!(2.9), json!("2.9"), json!("2.0000000000000001"), json!(0), json!(-1), json!("abc"), json!(true)] {
        let mark = s.notice_mark();
        let err =
            s.run("analysis.interpolate", &json!({"layer": "Cities", "field": "pop_max", "cellSize": 10, "neighbors": bad})).unwrap_err();
        assert!(err.contains("whole number") && err.contains("1 to 32"), "bad={bad}: {err}");
        assert!(s.notices_since(mark).iter().all(|n| n.error), "bad={bad}: {:?}", said(&s, mark));
    }

    // Values inside the accepted ranges (including bounds, null and blank text) give no power/neighbors notice.
    for (power, neighbors) in [
        (json!(0.5), json!(1)),
        (json!(2), json!(12)),
        (json!(10), json!(32)),
        (json!(null), json!(null)),
        (json!(""), json!("")),
        (json!("  "), json!("2.000")),
        (json!("2"), json!("1e1")),
    ] {
        let mark = s.notice_mark();
        s.run(
            "analysis.interpolate",
            &json!({"layer": "Cities", "field": "pop_max", "cellSize": 10, "power": power, "neighbors": neighbors}),
        )
        .unwrap();
        assert!(!says(&s, mark, "power") && !says(&s, mark, "neighbors"), "power={power} neighbors={neighbors}: {:?}", said(&s, mark));
    }

    // A refused call emits no clamp notice.
    let mark = s.notice_mark();
    assert!(s.run("analysis.interpolate", &json!({"layer": "Nowhere", "field": "pop_max", "power": 20, "neighbors": 50})).is_err());
    assert!(s.notices_since(mark).iter().all(|n| n.error), "{:?}", said(&s, mark));
}

#[test]
fn profile_samples_limits() {
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).unwrap().name.clone();
    let line = json!([[10.0015, 45.0195], [10.0385, 45.0195]]);

    // Above 10000 caps at 10000 with one notice naming both values (#4594).
    let mark = s.notice_mark();
    let p = s.run("profile.create", &json!({"layer": dem, "points": line, "samples": 20_000})).unwrap();
    assert_eq!(p["samples"].as_array().unwrap().len(), 10_000);
    let notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("samples")).collect();
    assert_eq!(notices.len(), 1, "{:?}", said(&s, mark));
    assert!(
        notices[0].text.contains("20000") && notices[0].text.contains("2 to 10000") && notices[0].text.contains("using 10000"),
        "{}",
        notices[0].text
    );

    // Below 2 or non-whole values are refused naming both ends (2 and 10000), with no notice.
    for bad in [json!(1), json!(0), json!(-5), json!(2.5), json!("2.5"), json!("2.0000000000000001"), json!("abc"), json!(true)] {
        let mark = s.notice_mark();
        let err = s.run("profile.create", &json!({"layer": dem, "points": line, "samples": bad})).unwrap_err();
        assert!(err.contains("whole number") && err.contains("2 to 10000"), "bad={bad}: {err}");
        assert!(s.notices_since(mark).iter().all(|n| n.error), "bad={bad}: {:?}", said(&s, mark));
    }

    // Values inside 2..=10000 (and omitted/null/blank) give no notice.
    for (clean, want) in [
        (json!(2), 2),
        (json!(500), 500),
        (json!(10_000), 10_000),
        (json!("2.000"), 2),
        (json!("1e1"), 10),
        (json!(null), 200),
        (json!(""), 200),
    ] {
        let mark = s.notice_mark();
        let p = s.run("profile.create", &json!({"layer": dem, "points": line, "samples": clean})).unwrap();
        assert_eq!(p["samples"].as_array().unwrap().len(), want);
        assert!(said(&s, mark).is_empty(), "clean={clean}: {:?}", said(&s, mark));
    }

    // A refused call (line off the raster) emits no samples clamp notice.
    let mark = s.notice_mark();
    assert!(s.run("profile.create", &json!({"layer": dem, "points": [[0.0, 0.0], [1.0, 0.0]], "samples": 20_000})).is_err());
    assert!(s.notices_since(mark).iter().all(|n| n.error), "{:?}", said(&s, mark));

    // The other four profile.* commands share the same validation, notice and help.
    let mut trails = rustgis_data::Dataset::new("Trails", rustgis_data::GeometryType::Polyline, vec![]);
    for lat in [45.015, 45.025] {
        trails.push(
            Some(rustgis_data::Geometry::Line(vec![vec![rustgis_data::Coord::new(10.005, lat), rustgis_data::Coord::new(10.035, lat)]])),
            vec![],
        );
    }
    let trails_id = s.map_mut().add_dataset(trails);
    s.map_mut().layer_mut(trails_id).unwrap().selection = vec![0, 1];

    let other_cases: [(&str, Value); 4] = [
        ("profile.autoComplete", json!({"layer": dem, "points": [[10.005, 45.0195], [10.015, 45.0195]]})),
        ("profile.crossSection", json!({"layer": dem, "points": [[10.02, 45.01], [10.02, 45.03]], "width": 500})),
        ("profile.alongLine", json!({"layer": dem, "lines": "Trails"})),
        ("profile.alongSelected", json!({"layer": dem, "lines": "Trails"})),
    ];
    for (cmd, base) in other_cases {
        for bad in [json!(1), json!(2.5)] {
            let mut p = base.clone();
            p["samples"] = bad.clone();
            let err = s.run(cmd, &p).unwrap_err();
            assert!(err.contains("whole number") && err.contains("2 to 10000"), "{cmd} bad={bad}: {err}");
        }
        let mut p = base.clone();
        p["samples"] = json!(20_000);
        let mark = s.notice_mark();
        let out = s.run(cmd, &p).unwrap();
        let notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("samples")).collect();
        assert_eq!(notices.len(), 1, "{cmd}: {:?}", said(&s, mark));
        assert!(notices[0].text.contains("20000") && notices[0].text.contains("10000"), "{cmd}: {}", notices[0].text);
        if cmd == "profile.alongSelected" {
            let arr = out.as_array().unwrap();
            assert_eq!(arr.len(), 2);
            assert!(arr.iter().all(|item| item["samples"].as_array().unwrap().len() == 10_000));
        } else {
            assert_eq!(out["samples"].as_array().unwrap().len(), 10_000, "{cmd}");
        }
        let mut p = base;
        p["samples"] = json!(10);
        let mark = s.notice_mark();
        s.run(cmd, &p).unwrap();
        assert!(said(&s, mark).is_empty(), "{cmd}: {:?}", said(&s, mark));
    }

    // All five profile.* commands document both ends (2 and 10000) in their parameter help.
    for cmd in ["profile.create", "profile.autoComplete", "profile.crossSection", "profile.alongLine", "profile.alongSelected"] {
        let help = s.registry.get(cmd).map(|c| c.params).unwrap_or_default();
        assert!(help.contains("2 to 10000"), "{cmd}: {help}");
    }
}

#[test]
fn profile_points_limit_refuses_the_whole_input() {
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).unwrap().name.clone();
    let points = |count: usize| {
        (0..count)
            .map(|i| {
                let along = i as f64 / (count - 1) as f64;
                json!([10.0015 + (10.0385 - 10.0015) * along, 45.0195])
            })
            .collect::<Vec<_>>()
    };

    // The exact boundary remains accepted.
    let out = s.run("profile.create", &json!({"layer": dem, "points": points(10_000), "samples": 2})).unwrap();
    assert_eq!(out["samples"].as_array().map(Vec::len), Some(2));

    // The profile must refuse the whole path before any result can be made from its first 10,000 points.
    let before = serde_json::to_value(&s.project).unwrap();
    let undo = s.undo_label();
    let err = s.run("profile.create", &json!({"layer": dem, "points": points(10_001), "samples": 2})).unwrap_err();
    assert!(err.contains("10001") && err.contains("10000"), "{err}");
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
    assert_eq!(s.undo_label(), undo);
}

#[test]
fn model_run_and_validate_refuse_output_name_over_200_chars() {
    let mut s = world();
    let graph_with = |name: &str| {
        json!({
            "nodes": [
                {"id": "a", "kind": "input", "layer": "Cities"},
                {"id": "b", "kind": "tool", "tool": "buffer", "params": {"distance": 1000, "units": "Meters"}},
                {"id": "c", "kind": "output", "name": name}
            ],
            "edges": [
                {"from": "a", "fromPort": "out", "to": "b", "toPort": "input"},
                {"from": "b", "fromPort": "out", "to": "c", "toPort": "in"}
            ]
        })
    };

    // 242-character output name (#4594): refused by model.validate, model.run (before any tool runs) and model.script.
    let long = format!("Soil_carbon_{}_END", "x".repeat(226));
    assert_eq!(long.chars().count(), 242);
    let g = graph_with(&long);

    let validated = s.run("model.validate", &json!({"graph": g})).unwrap();
    assert_eq!(validated["ok"], false, "{validated}");
    let problems = validated["problems"].as_array().unwrap();
    assert!(
        problems.iter().any(|p| p["code"] == "name-too-long"
            && p["node"] == "c"
            && p["message"].as_str().is_some_and(|m| m.contains('c') && m.contains("242") && m.contains("over 200"))),
        "{validated}"
    );

    let layers_before = s.map().layers.len();
    let history_before = s.project.gp_history.len();
    let err = s.run("model.run", &json!({"graph": g})).unwrap_err();
    assert!(err.contains("'c'") && err.contains("242") && err.contains("over 200"), "{err}");
    assert_eq!(s.map().layers.len(), layers_before, "no layer added before validation refusal");
    assert_eq!(s.project.gp_history.len(), history_before, "no tool ran before validation refusal");
    assert!(s.model_run.as_ref().is_some_and(|r| !r.ok && r.nodes.is_empty()), "{:?}", s.model_run);

    let script_err = s.run("model.script", &json!({"graph": g})).unwrap_err();
    assert!(script_err.contains("'c'") && script_err.contains("242") && script_err.contains("over 200"), "{script_err}");

    // Exactly 200 characters is accepted cleanly by validate and run, keeping the full name with no notice.
    let at_limit = "a".repeat(200);
    let ok_graph = graph_with(&at_limit);
    let validated = s.run("model.validate", &json!({"graph": ok_graph})).unwrap();
    assert_eq!(validated["ok"], true, "{validated}");
    let mark = s.notice_mark();
    let ran = s.run("model.run", &json!({"graph": ok_graph})).unwrap();
    assert_eq!(ran["outputs"], json!([at_limit]));
    assert!(!says(&s, mark, "200"), "{:?}", said(&s, mark));
}
