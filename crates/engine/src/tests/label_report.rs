//! `labels.report`: which names the map placed and which it left out (#4883).

use super::*;
use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};

/// Three towns, two of them on nearly the same spot, so the longer name can't fit beside the
/// shorter one; a view that shows them at a size where the third has room.
fn towns() -> Session {
    let mut ds = Dataset::new("towns", GeometryType::Point, vec![Field::new("nome", FieldType::Text)]);
    for (x, name) in [(0.0, "Ouro"), (0.0001, "Santa Maria de Itabira"), (0.2, "Mariana")] {
        ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(x, 0.0))), vec![Cell::Text(name.into())]);
    }
    let mut s = Session::new(Project::default());
    s.map_mut().add_dataset(ds);
    s.run("labels.field", &json!({"layer": "towns", "field": "nome"})).unwrap();
    s.run("labels.placement", &json!({"layer": "towns", "otherPositions": false})).unwrap();
    s.run("map.zoomToExtent", &json!({"extent": [-0.1, -0.1, 0.3, 0.1]})).unwrap();
    s
}

fn feature_ids(s: &Session) -> Vec<u64> {
    s.map().layer_by_name("towns").unwrap().dataset.features.rows().map(|f| f.id()).collect()
}

#[test]
fn a_report_counts_the_names_placed_and_the_one_left_out() {
    let mut s = towns();
    let report = s.run("labels.report", &json!({"layer": "towns"})).unwrap();
    let ids = feature_ids(&s);
    let layer = s.map().layer_by_name("towns").unwrap().id;
    assert_eq!(report["layers"], json!([{"layer": "towns", "layerId": layer, "class": "Default", "placed": 2, "unplaced": 1, "moved": 0}]));
    assert_eq!(
        report["unplaced"],
        json!([{"layer": "towns", "layerId": layer, "feature": ids[1], "class": "Default", "text": "Santa Maria de Itabira"}])
    );
    assert_eq!(report["truncated"], json!(false));
    assert!(report.get("placed").is_none(), "the placed names only when asked");
}

#[test]
fn the_report_changes_nothing() {
    let mut s = towns();
    let before = (serde_json::to_string(&s.project).unwrap(), s.dirty(), s.map().label_display, s.undo_depth());
    let notices = s.notice_mark();
    s.run("labels.report", &json!({})).unwrap();
    assert_eq!((serde_json::to_string(&s.project).unwrap(), s.dirty(), s.map().label_display, s.undo_depth()), before);
    assert!(s.notices_since(notices).is_empty(), "{:?}", s.notices_since(notices));
}

#[test]
fn limit_cuts_the_list_and_not_the_counts() {
    let mut s = towns();
    // A fourth name on the same spot: two are left out.
    let id = s.map().layer_by_name("towns").unwrap().id;
    let ds = &mut s.map_mut().layer_mut(id).unwrap().dataset;
    ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(0.0002, 0.0))), vec![Cell::Text("Conceição do Mato Dentro".into())]);
    let full = s.run("labels.report", &json!({})).unwrap();
    assert_eq!(full["layers"][0]["unplaced"], json!(2));
    assert_eq!(full["unplaced"].as_array().unwrap().len(), 2);
    assert_eq!(full["truncated"], json!(false));
    let cut = s.run("labels.report", &json!({"limit": 1})).unwrap();
    assert_eq!(cut["unplaced"].as_array().unwrap().len(), 1);
    assert_eq!(cut["layers"][0]["unplaced"], json!(2));
    assert_eq!(cut["truncated"], json!(true));
}

/// A page with a 100 mm frame on the towns' map centred between them, at 1:`scale`.
fn framed(s: &mut Session, scale: f64) -> Value {
    s.run("layout.new", &json!({"name": "Page", "template": "blank", "page": "a4"})).unwrap();
    let frame = s.run("layout.addFrame", &json!({"x": 10, "y": 10, "w": 100, "h": 100})).unwrap()["element"].clone();
    s.run("layout.update", &json!({"element": frame, "center": [0.1, 0.0], "scale": scale})).unwrap();
    frame
}

fn counts(report: &Value) -> (u64, u64) {
    let layer = &report["layers"][0];
    (layer["placed"].as_u64().unwrap(), layer["unplaced"].as_u64().unwrap())
}

#[test]
fn the_counts_follow_the_frame_not_the_view() {
    let mut s = towns();
    assert_eq!(counts(&s.run("labels.report", &json!({})).unwrap()), (2, 1), "the view");
    let frame = framed(&mut s, 500_000.0);
    // Wide enough for the three towns, as in the view.
    let near = s.run("labels.report", &json!({"layout": "Page", "frame": frame})).unwrap();
    assert_eq!(counts(&near), (2, 1), "{near}");
    // Far out, the three names crowd one another.
    s.run("layout.update", &json!({"element": frame, "scale": 50_000_000.0})).unwrap();
    let far = s.run("labels.report", &json!({"layout": "Page"})).unwrap();
    assert_eq!(counts(&far), (1, 2), "{far}");
    assert_eq!(far["unplaced"].as_array().unwrap().len(), 2);
    // The view is as it was.
    assert_eq!(counts(&s.run("labels.report", &json!({})).unwrap()), (2, 1));
}

#[test]
fn width_and_height_size_the_view() {
    let mut s = towns();
    // A window of 64 pixels round the centre shows none of the three towns.
    let small = s.run("labels.report", &json!({"width": 64, "height": 64})).unwrap();
    assert_eq!(counts(&small), (0, 0), "{small}");
    assert_eq!(counts(&s.run("labels.report", &json!({"width": "900", "height": 600})).unwrap()), (2, 1));
}

#[test]
fn placed_lists_the_names_with_their_centres() {
    let mut s = towns();
    let report = s.run("labels.report", &json!({"placed": true})).unwrap();
    let placed = report["placed"].as_array().unwrap();
    let names: Vec<&str> = placed.iter().map(|n| n["text"].as_str().unwrap()).collect();
    assert_eq!(names, ["Ouro", "Mariana"], "{report}");
    for (n, x) in placed.iter().zip([0.0, 0.2]) {
        let at = n["at"].as_array().unwrap();
        assert!((at[0].as_f64().unwrap() - x).abs() < 0.05 && at[1].as_f64().unwrap().abs() < 0.05, "{n}");
    }
}

#[test]
fn a_callout_moved_name_is_counted_as_moved() {
    let mut s = world();
    s.run("labels.enable", &json!({"layer": "Cities", "on": true})).unwrap();
    s.run("labels.placement", &json!({"layer": "Cities", "callout": 60, "clearance": 10, "otherPositions": false})).unwrap();
    let report = s.run("labels.report", &json!({"layer": "Cities"})).unwrap();
    let layer = &report["layers"][0];
    assert!(layer["moved"].as_u64().unwrap() > 0, "{report}");
    assert!(layer["moved"].as_u64() <= layer["placed"].as_u64(), "{report}");
    // Without a callout nothing is moved.
    s.run("labels.placement", &json!({"layer": "Cities", "callout": false})).unwrap();
    assert_eq!(s.run("labels.report", &json!({"layer": "Cities"})).unwrap()["layers"][0]["moved"], json!(0));
}

#[test]
fn no_layer_with_labels_on_gives_an_empty_report() {
    let mut s = Session::new(Project::default());
    let report = s.run("labels.report", &json!({})).unwrap();
    assert_eq!(report, json!({"layers": [], "unplaced": [], "truncated": false}));
}

#[test]
fn hostile_values_are_refused_or_answered() {
    let mut s = towns();
    for bad in [
        json!({"limit": 0}),
        json!({"limit": 2001}),
        json!({"limit": -1}),
        json!({"limit": 1.5}),
        json!({"limit": "1e400"}),
        json!({"limit": [1]}),
        json!({"width": "1e400"}),
        json!({"width": 63}),
        json!({"height": 8193}),
        json!({"height": {}}),
        json!({"placed": 3}),
        json!({"layer": "nowhere"}),
        json!({"layer": []}),
        json!({"layer": [[]]}),
        json!({"layer": [{"a": 1}]}),
        json!({"layer": true}),
        json!({"layout": "nowhere"}),
        json!({"layout": 7}),
        json!({"layout": [1]}),
    ] {
        assert!(s.run("labels.report", &bad).is_err(), "{bad}");
    }
    // Several layers, and the same one twice.
    let two = s.run("labels.report", &json!({"layer": ["towns", "towns"]})).unwrap();
    assert_eq!(two["layers"].as_array().unwrap().len(), 1);
    // Null is not given.
    s.run("labels.report", &json!({"limit": null, "width": null, "layer": null, "layout": null, "placed": null})).unwrap();
    // A frame is sized by its page, not by pixels.
    let frame = framed(&mut s, 500_000.0);
    assert!(s.run("labels.report", &json!({"layout": "Page", "width": 100})).is_err());
    assert!(s.run("labels.report", &json!({"layout": "Page", "frame": 99})).is_err());
    let _ = frame;
    // Labels paused, or off for a layer asked for.
    s.run("labels.enable", &json!({"layer": "towns", "on": false})).unwrap();
    let off = s.run("labels.report", &json!({"layer": "towns"})).unwrap_err().to_string();
    assert!(off.contains("towns: its labels are off"), "{off}");
    assert_eq!(s.run("labels.report", &json!({})).unwrap()["layers"], json!([]), "not named: left out");
    s.run("labels.enable", &json!({"layer": "towns", "on": true})).unwrap();
    s.run("labels.pause", &json!({"on": true})).unwrap();
    let paused = s.run("labels.report", &json!({})).unwrap_err().to_string();
    assert!(paused.contains("labels are paused"), "{paused}");
}

#[test]
fn a_long_name_is_cut_in_the_list() {
    let mut s = towns();
    let id = s.map().layer_by_name("towns").unwrap().id;
    let long = "x".repeat(500);
    // One long unplaced name (crowding Ouro) and one long placed name (clear to the right).
    let ds = &mut s.map_mut().layer_mut(id).unwrap().dataset;
    ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(0.00005, 0.0))), vec![Cell::Text(long.clone())]);
    ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(0.25, 0.05))), vec![Cell::Text(long)]);
    let mark = s.notice_mark();
    let report = s.run("labels.report", &json!({"limit": 2000, "placed": true})).unwrap();
    let long_unplaced = report["unplaced"].as_array().unwrap().iter().find_map(|n| {
        let t = n["text"].as_str().unwrap();
        t.starts_with("xxxx").then_some(t)
    });
    let long_placed = report["placed"].as_array().unwrap().iter().find_map(|n| {
        let t = n["text"].as_str().unwrap();
        t.starts_with("xxxx").then_some(t)
    });
    for t in [long_unplaced.expect("cut unplaced name"), long_placed.expect("cut placed name")] {
        assert_eq!(t.chars().count(), 200, "ellipsis fits within 200 chars: {t}");
        assert!(t.ends_with('…'), "{t}");
    }
    let said = s.notices_since(mark);
    assert!(
        said.iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::ChangedCut) && n.text.contains("2 label name(s)")),
        "{said:?}"
    );
}

/// Removes the files of a layer read in place when the test ends, a failed one included.
struct Files(std::path::PathBuf);

impl Drop for Files {
    fn drop(&mut self) {
        for ext in ["shp", "shx", "dbf", "prj", "cpg"] {
            std::fs::remove_file(self.0.with_extension(ext)).ok();
        }
    }
}

/// The towns again as a layer read in place, named `name`, its names on.
fn streamed(s: &mut Session, name: &str, test: &str) -> Files {
    let ds = s.map().layer_by_name("towns").unwrap().dataset.clone();
    let path = std::env::temp_dir().join(format!("rustgis-4883-{test}-{}.shp", std::process::id()));
    let files = Files(path.clone());
    rustgis_data::io::write_path(&ds, &path).unwrap();
    let handle = rustgis_data::source::open_path(&path, None).unwrap();
    let source = rustgis_map::source::SourceLayer::from_path(path.to_str().unwrap(), None, handle);
    s.map_mut().add_streamed(name, source);
    s.run("labels.field", &json!({"layer": name, "field": "nome"})).unwrap();
    files
}

#[test]
fn a_layer_read_in_place_is_refused_in_the_view_and_in_a_frame() {
    let mut s = towns();
    let _files = streamed(&mut s, "Pending", "refused");
    assert!(s.map().layer_by_name("Pending").unwrap().is_streamed());
    let frame = framed(&mut s, 500_000.0);
    for (what, p) in [
        ("view, by name", json!({"layer": "Pending"})),
        ("view, every layer", json!({})),
        ("frame, by name", json!({"layout": "Page", "frame": frame, "layer": "Pending"})),
        ("frame, every layer", json!({"layout": "Page"})),
    ] {
        let said = s.run("labels.report", &p).unwrap_err().to_string();
        assert!(said.contains("Pending is read in place") && said.contains("layer.loadAll"), "{what}: {said}");
    }
}

#[test]
fn a_layer_read_in_place_that_is_not_counted_is_said() {
    let mut s = towns();
    let _files = streamed(&mut s, "Pending", "said");
    let mark = s.notice_mark();
    let report = s.run("labels.report", &json!({"layer": "towns"})).unwrap();
    assert_eq!(counts(&report), (2, 1));
    let said = s.notices_since(mark);
    assert!(
        said.iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedLabelReport)
            && n.text.contains("Pending")
            && n.text.contains("its names aren't counted")
            && n.text.contains("can cover other names")),
        "{said:?}"
    );
    // Hidden, it takes up no room and says nothing.
    s.run("layer.visibility", &json!({"layer": "Pending", "visible": false})).unwrap();
    let mark = s.notice_mark();
    s.run("labels.report", &json!({"layer": "towns"})).unwrap();
    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
}

#[test]
fn a_picture_too_large_to_place_in_is_refused() {
    let mut s = towns();
    for (w, h) in [(8192, 8192), (8192, 4096), (5000, 4000)] {
        let said = s.run("labels.report", &json!({"width": w, "height": h})).unwrap_err().to_string();
        assert!(said.contains("width times height") && said.contains("16 million"), "{w}x{h}: {said}");
    }
    // One side given: the other is the window's.
    s.view_size = (2000.0, 2000.0);
    let said = s.run("labels.report", &json!({"width": 8192})).unwrap_err().to_string();
    assert!(said.contains("width times height is 16384000 pixels"), "{said}");
    // Even with both sides omitted, an oversized viewport is refused.
    s.view_size = (5000.0, 4000.0);
    let said = s.run("labels.report", &json!({})).unwrap_err().to_string();
    assert!(said.contains("width times height is 20000000 pixels"), "{said}");
    s.view_size = (800.0, 600.0);
    // A frame as large as a poster at a point a pixel.
    let frame = framed(&mut s, 500_000.0);
    s.run("layout.update", &json!({"element": frame, "w": 9000, "h": 9000})).unwrap();
    let said = s.run("labels.report", &json!({"layout": "Page"})).unwrap_err().to_string();
    assert!(said.contains("too large to place labels in"), "{said}");
    // Up to the limit it is placed.
    assert_eq!(counts(&s.run("labels.report", &json!({"width": 4000, "height": 4000})).unwrap()), (2, 1));
}

#[test]
fn a_frame_without_a_layout_is_refused() {
    let mut s = towns();
    let frame = framed(&mut s, 500_000.0);
    let said = s.run("labels.report", &json!({"frame": frame})).unwrap_err().to_string();
    assert!(said.contains("give the layout too"), "{said}");
    s.run("labels.report", &json!({"frame": null})).unwrap();
}

#[test]
fn two_layers_of_one_name_are_told_apart_by_id() {
    let mut s = towns();
    let ds = s.map().layer_by_name("towns").unwrap().dataset.clone();
    s.map_mut().add_dataset(ds);
    let ids: Vec<u32> = s.map().layers.iter().map(|l| l.id).collect();
    assert_eq!(ids.len(), 2);
    for id in &ids {
        s.run("labels.field", &json!({"layer": id, "field": "nome"})).unwrap();
        s.run("labels.placement", &json!({"layer": id, "otherPositions": false})).unwrap();
    }
    let report = s.run("labels.report", &json!({"layer": [ids[0], ids[1]]})).unwrap();
    let got: Vec<u64> = report["layers"].as_array().unwrap().iter().map(|l| l["layerId"].as_u64().unwrap()).collect();
    assert_eq!(got, ids.iter().map(|i| u64::from(*i)).collect::<Vec<_>>(), "{report}");
    for n in report["unplaced"].as_array().unwrap() {
        assert!(n["layerId"].is_u64(), "{n}");
    }
}

#[test]
fn a_name_the_frames_grid_covers_is_left_out() {
    let mut s = Session::new(Project::default());
    // A ring of names a little inside the edge of the frame, where its grid writes its own.
    let mut ds = Dataset::new("ring", GeometryType::Point, vec![Field::new("nome", FieldType::Text)]);
    for i in 0..60 {
        let t = f64::from(i) / 60.0;
        let (x, y) = if i % 4 == 0 {
            (-0.12, -0.2 + 0.4 * t)
        } else if i % 4 == 1 {
            (0.32, -0.2 + 0.4 * t)
        } else if i % 4 == 2 {
            (-0.12 + 0.44 * t, -0.2)
        } else {
            (-0.12 + 0.44 * t, 0.2)
        };
        ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(x, y))), vec![Cell::Text(format!("N{i}"))]);
    }
    s.map_mut().add_dataset(ds);
    s.run("labels.field", &json!({"layer": "ring", "field": "nome"})).unwrap();
    s.run("labels.placement", &json!({"layer": "ring", "otherPositions": false})).unwrap();
    let frame = framed(&mut s, 500_000.0);
    let plain = s.run("labels.report", &json!({"layout": "Page", "frame": frame})).unwrap();
    s.run("layout.update", &json!({"element": frame, "grid": {"type": "graticule", "step": 0.05}})).unwrap();
    let gridded = s.run("labels.report", &json!({"layout": "Page", "frame": frame})).unwrap();
    let (before, after) = (counts(&plain), counts(&gridded));
    // The names in the list are the ones counted.
    assert_eq!(gridded["unplaced"].as_array().unwrap().len() as u64, after.1.min(100));
    assert_eq!(before.0 + before.1, 60, "{plain}");
    assert_eq!(after.0 + after.1, 60, "every name is counted, covered or not: {gridded}");
    assert!(before.1 < after.1 && after.0 < before.0, "the grid's labels take names out: {before:?} then {after:?}");
}

#[test]
fn a_named_hidden_layer_emits_a_notice() {
    let mut s = towns();
    s.run("layer.visibility", &json!({"layer": "towns", "visible": false})).unwrap();
    let mark = s.notice_mark();
    let report = s.run("labels.report", &json!({"layer": "towns"})).unwrap();
    assert_eq!(counts(&report), (0, 0), "{report}");
    let said = s.notices_since(mark);
    assert!(said.iter().any(|n| n.text.contains("towns") && n.text.contains("hidden")), "{said:?}");
}

#[test]
fn render_notices_keep_layout_losses_but_drop_glyphs_time_and_styling() {
    use rustgis_data::loss::{LossCode, Note};
    let said = rustgis_render::ShadowsSaid {
        notices: vec![
            Note::loss(LossCode::ApproximatedLabelRepel, "crowded labels fell back"),
            Note::loss(LossCode::ApproximatedGrouping, "points were left ungrouped"),
            Note::loss(LossCode::DroppedGlyph, "a label character was left out"),
            Note::loss(LossCode::ApproximatedLabelObstacles, "Roads: 5 points, lines or polygons in view aren't kept off by labels"),
            Note::loss(LossCode::ApproximatedLabelObstacles, "1 more kind(s) of approximated.label-obstacles loss"),
            Note::loss(LossCode::ChangedGridStep, "grid step widened"),
            Note::loss(LossCode::AssumedTimeZone, "graphic text used UTC"),
            Note::loss(LossCode::ApproximatedLevels, "symbol levels were approximated"),
            Note::loss(LossCode::ApproximatedPolygonsInverted, "polygons were drawn filled"),
            Note::loss(LossCode::ApproximatedMergedFeatures, "features were drawn apart"),
            Note::loss(LossCode::ApproximatedTextHatch, "hatched text was drawn filled"),
            Note::loss(LossCode::DroppedEffect, "a shadow was left out"),
            Note::loss(LossCode::DroppedCopyright, "some attribution was left out"),
            Note::plain("Roads: dashed lines drawn solid"),
        ],
        keys: [
            "repel_bounded",
            "Roads\0grouping",
            "\0layer\0Roads\0missing-glyphs",
            "Roads\0obstacles",
            "\0more-losses\0approximated.label-obstacles",
            "\0graticule step widened false ",
            "\0clock in UTC",
            "Roads\0levels memory",
            "Roads\0inverted past memory",
            "Roads\0merged past memory",
            "\0text hatch filled",
            "Roads\0shadow",
            "\0credits left out of a frame",
            "Roads\0dashes",
        ]
        .into_iter()
        .map(rustgis_render::notice_key)
        .collect(),
        ..Default::default()
    };
    let kept = crate::cmd::label_report::label_notices(said);
    let codes: Vec<_> = kept.iter().map(|note| note.loss).collect();
    assert_eq!(
        codes,
        [
            Some(LossCode::ApproximatedLabelRepel),
            Some(LossCode::ApproximatedGrouping),
            Some(LossCode::ApproximatedLabelObstacles),
            Some(LossCode::ApproximatedLabelObstacles),
            Some(LossCode::ChangedGridStep),
        ],
        "{kept:?}"
    );
    assert!(kept.iter().all(|note| note.text.starts_with("The labels: ")), "{kept:?}");
    assert!(kept[2].text.contains("aren't kept off by labels"), "{kept:?}");
    assert!(kept[3].text.contains("approximated.label-obstacles"), "{kept:?}");
}

#[test]
fn label_report_emits_label_dropped_glyph_on_view_and_frame_without_marker_false_positives() {
    use rustgis_data::loss::LossCode;
    use rustgis_map::symbology::{Glyph, Marker, Renderer, Symbol};

    let mut s = towns();
    // Give the layer a character marker with an unavailable glyph, while its label text is clean.
    let id = s.map().layers[0].id;
    let mut sym = Symbol::default_for(rustgis_data::GeometryType::Point, 0);
    sym.marker = Marker::Char(Glyph::new('\u{10fffe}', ""));
    s.map_mut().layer_mut(id).unwrap().renderer = Renderer::Single(sym);
    let frame = framed(&mut s, 500_000.0);

    // Clean labels emit no DroppedGlyph in either view or frame target despite missing marker glyph.
    let mark = s.notice_mark();
    s.run("labels.report", &json!({})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| n.loss() != Some(LossCode::DroppedGlyph)), "{:?}", s.notices_since(mark));
    let mark = s.notice_mark();
    s.run("labels.report", &json!({"layout": "Page", "frame": frame})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| n.loss() != Some(LossCode::DroppedGlyph)), "{:?}", s.notices_since(mark));

    // A missing glyph in the label text emits DroppedGlyph in BOTH view and frame targets (#4992).
    s.map_mut().layer_mut(id).unwrap().dataset.features.set_value(0, 0, rustgis_data::Value::Text("A\u{10fffe}".into()));
    let mark = s.notice_mark();
    s.run("labels.report", &json!({})).unwrap();
    let view_said = s.notices_since(mark);
    assert!(
        view_said.iter().any(|n| n.loss() == Some(LossCode::DroppedGlyph) && n.text.contains("U+10FFFE")),
        "view target must emit DroppedGlyph for missing label glyph: {view_said:?}"
    );
    let mark = s.notice_mark();
    s.run("labels.report", &json!({"layout": "Page", "frame": frame})).unwrap();
    let frame_said = s.notices_since(mark);
    assert!(
        frame_said.iter().any(|n| n.loss() == Some(LossCode::DroppedGlyph) && n.text.contains("U+10FFFE")),
        "frame target must emit DroppedGlyph for missing label glyph: {frame_said:?}"
    );
}

#[test]
fn a_shaped_frame_emits_approximated_label_report_notice() {
    let mut s = towns();
    let frame = framed(&mut s, 500_000.0);
    // Unshaped (rectangular) frame emits no notice.
    let mark = s.notice_mark();
    s.run("labels.report", &json!({"layout": "Page", "frame": frame})).unwrap();
    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
    // Shaped (circle) frame emits ApproximatedLabelReport.
    s.run("layout.update", &json!({"element": frame, "shape": "circle"})).unwrap();
    let mark = s.notice_mark();
    s.run("labels.report", &json!({"layout": "Page", "frame": frame})).unwrap();
    let said = s.notices_since(mark);
    assert!(
        said.iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedLabelReport) && n.text.contains("shaped map frame")),
        "{said:?}"
    );
}
