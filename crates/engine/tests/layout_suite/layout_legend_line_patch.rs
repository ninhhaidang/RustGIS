//! A legend's line rows drawn straight, and the legend's own patch of a layer with stacked strokes
//! (#3736).

use super::*;

/// A world layout and its legend.
fn laid_out() -> (Session, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id.into();
    (s, legend)
}

/// How the legend's line rows are saved.
fn saved(s: &Session, legend: u64) -> Value {
    let e = s.project.layouts[0].element(legend as u32).unwrap();
    serde_json::to_value(&e.kind).unwrap()["Legend"]["line_patch"].clone()
}

#[test]
fn a_legends_line_patch_is_set_in_one_undo_step_and_left_out_at_its_default() {
    let (mut s, legend) = laid_out();
    let plain = serde_json::to_string(&s.project.layouts[0]).unwrap();
    assert!(!plain.contains("line_patch"));
    let depth = s.undo_depth();
    s.run("layout.update", &json!({"element": legend, "linePatch": " Straight "})).unwrap();
    assert_eq!(saved(&s, legend), json!("straight"));
    assert_eq!(s.undo_depth(), depth + 1);
    // Another change leaves it; `null` and the default take it off, and the file is as it was.
    s.run("layout.update", &json!({"element": legend, "allClasses": true})).unwrap();
    assert_eq!(saved(&s, legend), json!("straight"));
    s.run("layout.update", &json!({"element": legend, "allClasses": false})).unwrap();
    for off in [Value::Null, json!("zigzag")] {
        s.run("layout.update", &json!({"element": legend, "linePatch": off})).unwrap();
        assert_eq!(serde_json::to_string(&s.project.layouts[0]).unwrap(), plain, "{off}");
        s.run("edit.undo", &Value::Null).unwrap();
        assert_eq!(saved(&s, legend), json!("straight"), "{off}");
    }
    s.run("layout.addElement", &json!({"kind": "legend", "linePatch": "straight"})).unwrap();
    let added = s.project.layouts[0].elements.last().unwrap().id.into();
    assert_eq!(saved(&s, added), json!("straight"));
}

#[test]
fn a_line_patch_a_legend_cannot_take_is_refused_and_changes_nothing() {
    let (mut s, legend) = laid_out();
    let frame = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "mapFrame").unwrap().id;
    s.run("layout.update", &json!({"element": legend, "linePatch": "straight"})).unwrap();
    s.run("layout.update", &json!({"element": legend, "locked": true})).unwrap();
    for (command, p, said) in [
        ("layout.update", json!({"element": legend, "linePatch": "curly", "locked": false}), "linePatch is zigzag or straight"),
        ("layout.addElement", json!({"kind": "legend", "linePatch": true}), "linePatch is zigzag or straight"),
        ("layout.update", json!({"element": frame, "linePatch": "straight"}), "only legends take linePatch"),
        ("layout.addElement", json!({"kind": "scaleBar", "linePatch": "straight"}), "only legends take linePatch"),
        // `null` is a change, which a locked legend refuses.
        ("layout.update", json!({"element": legend, "linePatch": null}), "locked"),
    ] {
        let before = serde_json::to_value(&s.project).unwrap();
        let err = s.run(command, &p).expect_err(&p.to_string()).to_string();
        assert!(err.contains(said), "{p}: {err}");
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{p}");
    }
}

#[test]
fn a_line_patch_requires_its_capability_wherever_it_is_saved() {
    let (mut s, legend) = laid_out();
    let lists = |v: Value| v["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-legend-line-patch")));
    assert!(!lists(serde_json::to_value(&s.project).unwrap()));
    let plain = serde_json::to_string(&s.project.layouts[0]).unwrap();
    s.run("layout.update", &json!({"element": legend, "linePatch": "straight"})).unwrap();
    assert!(lists(serde_json::to_value(&s.project).unwrap()));
    let text = serde_json::to_string(&s.project).unwrap();
    let again: Project = serde_json::from_str(&text).unwrap();
    assert_eq!(serde_json::to_string(&again).unwrap(), text);
    let straight = serde_json::to_string(&s.project.layouts[0]).unwrap();
    let requires = |id: &str, params: Value| {
        let mut p = Project::default();
        p.tasks.push(
            serde_json::from_value(json!({"name": "t", "title": "t", "steps": [{"title": "s", "command": id, "params": params}]})).unwrap(),
        );
        lists(serde_json::to_value(&p).unwrap())
    };
    for (id, params, required) in [
        ("layout.addElement", json!({"kind": "legend", "linePatch": "straight"}), true),
        ("layout.update", json!({"element": 3, "linePatch": "Straight"}), true),
        ("layout.update", json!({"element": 3, "linePatch": "zigzag"}), false),
        ("layout.update", json!({"element": 3, "linePatch": null}), false),
        ("layout.import", json!({"text": straight}), true),
        ("layout.import", json!({"text": plain}), false),
        ("report.existingTemplate", json!({"text": straight}), true),
        ("project.openText", json!({"text": text}), true),
        ("script.run", json!({"script": format!("layout.update {}", json!({"element": 3, "linePatch": "straight"}))}), true),
    ] {
        assert_eq!(requires(id, params.clone()), required, "{id} {params}");
    }
}

#[test]
fn a_files_unknown_line_patch_is_read_as_a_zigzag_and_counted() {
    let (s, legend) = laid_out();
    let read = |line: Value| {
        let mut layout = serde_json::to_value(&s.project.layouts[0]).unwrap();
        let e = layout["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["id"] == json!(legend)).unwrap();
        e["kind"]["Legend"]["line_patch"] = line;
        let mut read: rustgis_map::layout::Layout = serde_json::from_value(layout).unwrap();
        let adjusted = read.clamp().elements_adjusted;
        let kind = serde_json::to_value(&read.element(legend as u32).unwrap().kind).unwrap();
        (kind["Legend"]["line_patch"].clone(), adjusted)
    };
    assert_eq!(read(json!("curly")), (Value::Null, 1));
    assert_eq!(read(Value::Null), (Value::Null, 0));
    assert_eq!(read(json!("straight")), (json!("straight"), 0));
}

/// Two classes of roads drawn with strokes of their own, and a legend of the given `legend` keys:
/// the page's pixels, how many are blue or orange (the classes' own symbols) and how many red (the
/// strokes'), and its SVG.
fn roads(legend: Value) -> (Vec<u8>, usize, usize, String) {
    let mut s = Session::new(Project::default());
    let line = |class: &str, y: f64| json!({"type": "Feature", "properties": {"class": class}, "geometry": {"type": "LineString", "coordinates": [[0, y], [10, y]]}});
    let roads = json!({"type": "FeatureCollection", "features": [line("main", 0.0), line("steps", 5.0)]});
    s.run("layer.addDataText", &json!({"fileName": "roads.geojson", "name": "roads", "text": roads.to_string()})).unwrap();
    s.run("layer.symbology", &json!({"layer": "roads", "type": "unique", "field": "class"})).unwrap();
    for (class, color) in [("main", "#0000FF"), ("steps", "#FF9900")] {
        s.run("layer.classStyle", &json!({"layer": "roads", "value": class, "color": color})).unwrap();
    }
    s.run("layer.lineStrokes", &json!({"layer": "roads", "value": "main", "strokes": [{"color": "#CF2020", "width": 3}]})).unwrap();
    s.run("layer.lineStrokes", &json!({"layer": "roads", "value": "steps", "strokes": [{"color": "#CF2020", "width": 2, "dash": [4, 3]}]}))
        .unwrap();
    // What the Format pane's patch colour buttons start from.
    let rows = rustgis_engine::render::layout::class_row_symbols(&s.project.maps[0].layers[0]);
    let looks: Vec<_> = rows.iter().map(|(class, symbol)| (class.as_str(), symbol.stroke.hex())).collect();
    let (red, grey) = ("#CF2020".to_string(), "#B0B0B0".to_string());
    assert_eq!(looks, [("main", red.clone()), ("steps", red), ("<all other values>", grey)]);
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let id = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id;
    let mut p = legend;
    p["element"] = json!(id);
    p["allClasses"] = json!(true);
    s.run("layout.update", &p).unwrap();
    let layout = s.project.layouts[0].clone();
    let info = rustgis_engine::render::layout::PageInfo::default();
    let page = rustgis_engine::render::layout::render(&layout, &mut s.project.maps, 96.0, &info).unwrap();
    let (svg, _) = rustgis_engine::render::svg::layout_svg(&layout, &mut s.project.maps, 96.0, &info).unwrap();
    let count = |on: &dyn Fn(u8, u8, u8) -> bool| page.pixels().iter().filter(|p| on(p.red(), p.green(), p.blue())).count();
    let own = count(&|r, g, b| (r < 60 && g < 60 && b > 200) || (r > 200 && (120..180).contains(&g) && b < 60));
    let red = count(&|r, g, b| r > 180 && g < 60 && b < 60);
    (page.data().to_vec(), own, red, svg)
}

/// The steps of the report: a class's patch without a colour is drawn in its strokes', as on the
/// map. Straight, the rows differ in the page's pixels and in its SVG.
#[test]
fn a_class_patch_without_a_colour_shows_the_strokes_the_map_draws() {
    let plain = roads(json!({}));
    assert!(plain.1 == 0 && plain.2 > 0, "{} and {}", plain.1, plain.2);
    for patch in [json!({"width": 3}), json!({"shape": "line"}), json!({"shape": "box"}), json!({"fill": "#FFFFFF"})] {
        let (_, own, red, _) = roads(json!({"patches": {"roads": {"main": patch, "steps": patch}}}));
        assert!(own == 0 && red > 0, "{patch}: {own} pixels in a colour the map doesn't show, {red} in its own");
    }
    let straight = roads(json!({"linePatch": "straight"}));
    assert!(plain.0 != straight.0 && plain.3 != straight.3);
}
