//! Layer styling, labels, editing, and selection.

use crate::common::layer_fixtures::{grid_fgb, view_of, with_raster, with_streamed};
use crate::common::raster_fixture::dem_b64;
use crate::common::{isolate, new_session, world};
use rustgis_engine::{Project, Session, sample};
use serde_json::{Value, json};

#[test]
fn unique_values_class_by_an_expression() {
    let mut s = world();
    let e = "CASE WHEN pop_max >= 10000000 THEN 'mega' ELSE 'city' END";
    // Classed by a field that isn't the first, which clearing the expression comes back to.
    let by = s.map().layer_by_name("Cities").unwrap().dataset.fields.last().unwrap().name.clone();
    assert_ne!(Some(&by), s.map().layer_by_name("Cities").unwrap().dataset.fields.first().map(|f| &f.name));
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "unique", "field": by})).unwrap();
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "unique", "expression": e})).unwrap();
    let keys = |s: &Session| match &s.map().layer_by_name("Cities").unwrap().renderer {
        rustgis_map::Renderer::Unique { classes, .. } => classes.iter().map(|c| c.0.clone()).collect::<Vec<_>>(),
        r => panic!("{r:?}"),
    };
    let expression = |s: &Session| s.map().layer_by_name("Cities").unwrap().renderer.expression().map(str::to_string);
    assert_eq!((keys(&s), expression(&s).as_deref()), (vec!["city".to_string(), "mega".to_string()], Some(e)));
    let depth = s.undo_depth();
    for (bad, says) in [
        (json!({"layer": "Cities", "type": "unique", "expression": "nosuch + 1"}), "nosuch"),
        (json!({"layer": "Cities", "type": "unique", "expression": e, "field": "name"}), "not both"),
        (json!({"layer": "Cities", "type": "graduated", "expression": e}), "only Unique Values"),
        (json!({"layer": "Cities", "type": "unique", "expression": 5}), "expression is text"),
    ] {
        let err = s.run("layer.symbology", &bad).unwrap_err();
        assert!(err.contains(says), "{bad}: {err}");
    }
    assert_eq!(s.undo_depth(), depth);
    // Applied again with neither a field nor an expression (another colour scheme): the same
    // expression. Null or blank goes back to a field; undo brings the expression back.
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "unique", "ramp": "Ember"})).unwrap();
    assert_eq!(expression(&s).as_deref(), Some(e));
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "unique", "expression": null})).unwrap();
    assert!(expression(&s).is_none());
    assert_eq!(s.map().layer_by_name("Cities").unwrap().renderer.field(), Some(by.as_str()), "back to the field it had");
    s.run("edit.undo", &json!(null)).unwrap();
    assert_eq!(expression(&s).as_deref(), Some(e));
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "unique", "expression": "  "})).unwrap();
    assert!(expression(&s).is_none(), "blank text goes back to the field too");
    assert_eq!(s.map().layer_by_name("Cities").unwrap().renderer.field(), Some(by.as_str()));
    s.run("edit.undo", &json!(null)).unwrap();
    assert_eq!(expression(&s).as_deref(), Some(e));
    // A style shared to the web says it draws one symbol; a map draws the classes.
    let dir = std::env::temp_dir().join(format!("rustgis-unique-by-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    s.run("share.webStyle", &json!({"layer": "Cities", "path": dir.join("cities.json").display().to_string()})).unwrap();
    assert!(s.notices.iter().any(|n| n.text.contains("classes by expression aren't in it")), "{:?}", s.notices.last());
    s.run("share.exportMap", &json!({"path": dir.join("map.png").display().to_string(), "width": 320, "height": 200})).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    // More values than classes: the features past them are said, with how many; a few values
    // say nothing.
    let past = |s: &Session| s.notices.iter().filter(|n| n.text.contains("past the first")).count();
    assert_eq!(past(&s), 0);
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "unique", "expression": "name"})).unwrap();
    let l = s.map().layer_by_name("Cities").unwrap();
    let (_, rest) =
        rustgis_map::Renderer::unique_by_counted(&l.dataset, &[], "name", rustgis_map::Ramp::Harbour, l.renderer.base_symbol()).unwrap();
    assert!(rest.features > 0 && !rest.by_number);
    let rest = rest.features;
    let said =
        format!("Cities: {rest} features whose value is past the first {} values the expression gives", rustgis_map::symbology::MAX_UNIQUE);
    assert!(s.notices.iter().any(|n| n.text.starts_with(&said)), "{:?}", s.notices.last());
    s.run("edit.undo", &json!(null)).unwrap();
    // Shared to the web, the one symbol is one that draws: not a rest without a fill or an outline
    // width.
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    let l = s.map_mut().layer_mut(cities).unwrap();
    let rustgis_map::Renderer::Unique { other, classes, .. } = &mut l.renderer else { panic!() };
    (other.fill, other.stroke, other.stroke_width) = (rustgis_map::Rgba::new(0, 0, 0, 0), rustgis_map::Rgba::rgb(9, 9, 9), 0.0);
    let first = classes[0].1.fill.hex();
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("one.json");
    s.run("share.webStyle", &json!({"layer": "Cities", "path": path.display().to_string()})).unwrap();
    let style: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let circle = style["layers"].as_array().unwrap().iter().find(|l| l["type"] == "circle").unwrap();
    assert_eq!(circle["paint"]["circle-color"], json!(first));
    assert!(s.notices.iter().any(|n| n.text.contains("one symbol (its first class's)")), "{:?}", s.notices.last());
    // A point's rest of no size draws nothing either, however it is filled.
    let l = s.map_mut().layer_mut(cities).unwrap();
    let rustgis_map::Renderer::Unique { other, .. } = &mut l.renderer else { panic!() };
    (other.fill, other.size) = (rustgis_map::Rgba::rgb(9, 9, 9), 0.0);
    s.run("share.webStyle", &json!({"layer": "Cities", "path": path.display().to_string()})).unwrap();
    let style: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let circle = style["layers"].as_array().unwrap().iter().find(|l| l["type"] == "circle").unwrap();
    assert_eq!(circle["paint"]["circle-color"], json!(first));
    // A line's colour is its stroke's, as the map draws it.
    let mut ds = rustgis_data::Dataset::new("ways", rustgis_data::GeometryType::Polyline, vec![]);
    ds.push(Some(rustgis_data::Geometry::Line(vec![vec![rustgis_data::Coord::new(0.0, 0.0), rustgis_data::Coord::new(1.0, 1.0)]])), vec![]);
    let ways = s.map_mut().add_dataset(ds);
    let l = s.map_mut().layer_mut(ways).unwrap();
    let mut sym = l.renderer.base_symbol();
    (sym.fill, sym.stroke) = (rustgis_map::Rgba::rgb(1, 2, 3), rustgis_map::Rgba::rgb(200, 100, 50));
    l.renderer = rustgis_map::Renderer::Single(sym);
    s.run("share.webStyle", &json!({"layer": ways, "path": path.display().to_string()})).unwrap();
    let style: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let line = style["layers"].as_array().unwrap().iter().find(|l| l["type"] == "line").unwrap();
    assert_eq!(line["paint"]["line-color"], json!(sym.stroke.hex()));
    // By expression, a line's rest with a fill but no stroke draws nothing: the first class's.
    let mut ds = rustgis_data::Dataset::new(
        "kinds",
        rustgis_data::GeometryType::Polyline,
        vec![rustgis_data::Field::new("k", rustgis_data::FieldType::Text)],
    );
    ds.push(
        Some(rustgis_data::Geometry::Line(vec![vec![rustgis_data::Coord::new(0.0, 0.0), rustgis_data::Coord::new(1.0, 1.0)]])),
        vec![rustgis_data::Value::Text("a".into())],
    );
    let kinds = s.map_mut().add_dataset(ds);
    s.run("layer.symbology", &json!({"layer": kinds, "type": "unique", "expression": "k || 'x'"})).unwrap();
    let l = s.map_mut().layer_mut(kinds).unwrap();
    let rustgis_map::Renderer::Unique { other, classes, .. } = &mut l.renderer else { panic!() };
    (other.fill, other.stroke) = (rustgis_map::Rgba::rgb(1, 2, 3), rustgis_map::Rgba::new(0, 0, 0, 0));
    let first = classes[0].1.stroke.hex();
    s.run("share.webStyle", &json!({"layer": kinds, "path": path.display().to_string()})).unwrap();
    let style: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let line = style["layers"].as_array().unwrap().iter().find(|l| l["type"] == "line").unwrap();
    assert_eq!(line["paint"]["line-color"], json!(first));
    std::fs::remove_dir_all(&dir).ok();
    // Deleting a field it reads: a single symbol, as for a renderer on that field, and said.
    let mark = s.notice_mark();
    let rustgis_map::Renderer::Unique { classes, .. } = &s.map().layer_by_name("Cities").unwrap().renderer else { panic!() };
    let first_fill = classes[0].1.fill;
    s.run("edit.deleteField", &json!({"layer": "Cities", "field": "pop_max"})).unwrap();
    let rustgis_map::Renderer::Single(drawn) = &s.map().layer_by_name("Cities").unwrap().renderer else { panic!() };
    assert_eq!(drawn.fill, first_fill, "drawn with the first class's symbol");
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("drawn with a single symbol")), "{:?}", s.notices_since(mark));
    // A field nothing draws by goes without a word about the symbols.
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Cities", "field": "name"})).unwrap();
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("single symbol")), "{:?}", s.notices_since(mark));
}

#[test]
fn labels_are_set_by_expressions() {
    let mut s = world();
    let r = s
        .run(
            "labels.by",
            &json!({"layer": "Cities", "text": "upper(name)", "size": "scale_linear(pop_max, 0, 2e7, 8, 20)", "color": "if(pop_max > 1e7, '#ff0000', NULL)", "angle": "30"}),
        )
        .unwrap();
    assert_eq!((r["text"].as_str(), r["angle"].as_str()), (Some("upper(name)"), Some("30")));
    let l = s.map().layer_by_name("Cities").unwrap();
    assert!(l.labels.enabled, "a text expression turns the labels on");
    assert_eq!(l.labels.default.by.color.as_deref(), Some("if(pop_max > 1e7, '#ff0000', NULL)"));
    let depth = s.undo_depth();
    for (bad, says) in [
        (json!({"layer": "Cities", "text": "nosuch || 'x'"}), "text: "),
        (json!({"layer": "Cities", "size": "("}), "size: "),
        (json!({"layer": "Cities", "color": 3}), "color is an expression"),
        (json!({"layer": "Cities", "class": "Nope", "angle": "4"}), "no label class named"),
        (json!({"layer": "Cities"}), "give text, size, color or angle"),
    ] {
        let err = s.run("labels.by", &bad).unwrap_err();
        assert!(err.contains(says), "{bad}: {err}");
    }
    assert_eq!(s.undo_depth(), depth);
    // A class's own; a key left out is kept, null removes one, and undo brings it back.
    s.run("labels.class.add", &json!({"layer": "Cities", "name": "Big", "where": "pop_max > 5000000"})).unwrap();
    s.run("labels.by", &json!({"layer": "Cities", "class": "Big", "text": "name || '!'"})).unwrap();
    s.run("labels.by", &json!({"layer": "Cities", "angle": null, "text": ""})).unwrap();
    let l = s.map().layer_by_name("Cities").unwrap();
    assert_eq!(l.labels.classes[0].by.text.as_deref(), Some("name || '!'"));
    assert!(l.labels.default.by.text.is_none() && l.labels.default.by.angle.is_none() && l.labels.default.by.size.is_some());
    s.run("edit.undo", &json!(null)).unwrap();
    assert_eq!(s.map().layer_by_name("Cities").unwrap().labels.default.by.angle.as_deref(), Some("30"));
    // A style shared to the web says its label expressions are left out.
    let dir = std::env::temp_dir().join(format!("rustgis-labels-by-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    s.run("share.webStyle", &json!({"layer": "Cities", "path": dir.join("cities.json").display().to_string()})).unwrap();
    assert!(s.notices.iter().any(|n| n.text.contains("label expressions aren't in it")), "{:?}", s.notices.last());
    s.run("share.exportMap", &json!({"path": dir.join("map.png").display().to_string(), "width": 320, "height": 200})).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    // Converted, each label keeps its text, size and colour: the annotation draws by its fields.
    s.run("labels.class.clear", &json!({"layer": "Cities"})).unwrap();
    s.run("labels.by", &json!({"layer": "Cities", "text": "upper(name)", "angle": null})).unwrap();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    let a = s.map().layer_by_name("Cities Annotation").unwrap();
    let names: Vec<&str> = a.dataset.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["TEXT", "SIZE", "COLOR"]);
    let by = &a.labels.default.by;
    assert_eq!(
        (by.text.as_deref(), by.size.as_deref(), by.color.as_deref(), by.angle.as_deref()),
        (None, Some("\"SIZE\""), Some("\"COLOR\""), None)
    );
    let fi = |n: &str| a.dataset.field_index(n).unwrap();
    let paris = (0..a.dataset.features.len()).find(|r| a.dataset.value(*r, fi("TEXT")).to_string() == "PARIS").expect("upper-case text");
    assert!(a.dataset.value(paris, fi("SIZE")).as_f64().is_some_and(|v| v > 8.0));
    let red = (0..a.dataset.features.len()).filter(|r| a.dataset.value(*r, fi("COLOR")).to_string() == "255,0,0,255").count();
    assert!(red > 0 && red < a.dataset.features.len(), "only the big cities' red, the rest the class's");
    assert!(!s.notices.iter().any(|n| n.text.contains("cut to")), "short texts aren't cut");
}

/// What label expressions lose is said, and what's reported or kept follows what the map draws:
/// a text cut by Convert To Annotation, the Web Style's notices, Project Info's labels, and the
/// angle a converted label keeps, decided for each feature.
#[test]
fn label_expressions_say_what_they_lose() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};
    let mut s = world();
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    // A text past its most characters is cut, said once with a count.
    let long = format!("name || '{}'", "x".repeat(rustgis_map::label_by::MAX_LABEL_TEXT));
    s.run("labels.by", &json!({"layer": "Cities", "text": long})).unwrap();
    let n = s.run("labels.convert", &json!({"layer": "Cities"})).unwrap()["annotations"].as_u64().unwrap();
    let said = format!("Cities Annotation: {n} label texts cut to {} characters", rustgis_map::label_by::MAX_LABEL_TEXT);
    assert!(
        s.notices.iter().any(|x| x.text == said && x.loss() == Some(rustgis_data::loss::LossCode::ChangedCut)),
        "{:?}",
        s.notices.last()
    );
    s.run("edit.undo", &json!(null)).unwrap();
    // Project Info names the text expression the labels draw by, and the field once it doesn't read.
    s.map_mut().layer_mut(cities).unwrap().labels.default.field = "name".into();
    s.run("labels.by", &json!({"layer": "Cities", "text": "upper(name)"})).unwrap();
    let labels = |s: &mut Session| {
        let info = s.run("info.project", &Value::Null).unwrap();
        info["layers"].as_array().unwrap().iter().find(|l| l["name"] == "Cities").unwrap()["labels"].clone()
    };
    assert_eq!(labels(&mut s), json!("upper(name)"));
    s.map_mut().layer_mut(cities).unwrap().labels.default.by.text = Some("upper(gone)".into());
    assert_eq!(labels(&mut s), json!("name"));
    // Deleting the field Default labels by keeps the labels while its text expression reads, and
    // starts Default again (labels off) once it doesn't.
    s.run("edit.addField", &json!({"layer": "Cities", "name": "spare", "type": "text"})).unwrap();
    for (text, on) in [("'#' || pop_max", true), ("upper(spare)", false)] {
        let l = s.map_mut().layer_mut(cities).unwrap();
        (l.labels.enabled, l.labels.default.field, l.labels.default.by.text) = (true, "spare".into(), Some(text.into()));
        s.run("edit.deleteField", &json!({"layer": "Cities", "field": "spare"})).unwrap();
        let l = s.map().layer(cities).unwrap();
        assert_eq!(l.labels.enabled, on, "{text}");
        assert_eq!(l.labels.default.by.text.is_some(), on, "{text}");
        assert!(l.labels.default.field != "spare");
        s.run("edit.undo", &json!(null)).unwrap();
    }
    s.map_mut().layer_mut(cities).unwrap().labels.default.by.text = Some("upper(name)".into());
    // Web Style: a Default class labelling by a text expression alone says only that its style has
    // none, even with other classes; one with a size but no text or field says nothing of it.
    let dir = std::env::temp_dir().join(format!("rustgis-labels-lose-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let share = |s: &mut Session| {
        let before = s.notices.len();
        s.run("share.webStyle", &json!({"layer": "Cities", "path": dir.join("c.json").display().to_string()})).unwrap();
        s.notices[before..].iter().map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    let l = s.map_mut().layer_mut(cities).unwrap();
    l.labels.default.field.clear();
    l.labels.default.by.text = Some("upper(name)".into());
    s.run("labels.class.add", &json!({"layer": "Cities", "name": "Big", "where": "pop_max > 5000000"})).unwrap();
    // Project Info lists each class's text expression with its field.
    s.run("labels.by", &json!({"layer": "Cities", "class": "Big", "text": "name || '!'"})).unwrap();
    let info = s.run("info.project", &Value::Null).unwrap();
    let classes = &info["layers"].as_array().unwrap().iter().find(|l| l["name"] == "Cities").unwrap()["labelClasses"];
    assert_eq!(classes[0]["text"], json!("name || '!'"), "{classes}");
    let said = share(&mut s);
    assert!(said.iter().any(|t| t.contains("has no labels: its Default class's text is an expression")), "{said:?}");
    assert!(!said.iter().any(|t| t.contains("labels every feature")), "{said:?}");
    let l = s.map_mut().layer_mut(cities).unwrap();
    (l.labels.default.by.text, l.labels.default.by.size) = (None, Some("8".into()));
    let said = share(&mut s);
    assert!(said.iter().any(|t| t.contains("has no labels: its Default class has no label field")), "{said:?}");
    assert!(!said.iter().any(|t| t.contains("expression") || t.contains("labels every feature")), "{said:?}");
    std::fs::remove_dir_all(&dir).ok();
    // A converted label keeps its angle on a point, and none on a line it is placed along, in a
    // layer of both; a layer of lines alone gets no ANGLE field.
    let line = Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(5.0, 0.0)]]);
    let point = Geometry::Point(Coord::new(1.0, 1.0));
    for (geoms, angles) in [(vec![line.clone(), point], Some(vec![Attr::Null, Attr::Float(30.0)])), (vec![line], None)] {
        let mut ds = Dataset::new("ways", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
        for g in geoms {
            ds.push(Some(g), vec![Attr::Text("w".into())]);
        }
        let id = s.map_mut().add_dataset(ds);
        let l = s.map_mut().layer_mut(id).unwrap();
        (l.labels.enabled, l.labels.default.field, l.labels.default.placement) =
            (true, "name".into(), rustgis_map::LabelPlacement::Parallel);
        l.labels.default.by.angle = Some("30".into());
        let a = s.run("labels.convert", &json!({"layer": id})).unwrap()["layer"].as_u64().unwrap() as u32;
        let a = &s.map().layer(a).unwrap().dataset;
        let got = a.field_index("ANGLE").map(|fi| (0..a.features.len()).map(|r| a.value(r, fi).to_value()).collect::<Vec<_>>());
        assert_eq!(got, angles);
    }
}

#[test]
fn a_reference_scale_out_of_range_in_a_project_is_left_out_and_said() {
    let mut s = world();
    s.run("layer.referenceScale", &json!({"layer": "Rivers", "scale": 25000})).unwrap();
    let text = serde_json::to_string(&s.project).unwrap();
    let said = |text: &str| {
        let mut t = new_session(Project::default());
        let mark = t.notice_mark();
        t.run("project.openText", &json!({"text": text})).unwrap();
        let notices: Vec<String> = t.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        (t.map().layer_by_name("Rivers").unwrap().reference_scale, notices)
    };
    // One the command takes opens as saved, with nothing to say.
    let (kept, notices) = said(&text);
    assert_eq!(kept, Some(25000.0));
    assert!(!notices.iter().any(|n| n.contains("reference scale")), "{notices:?}");
    // One it would refuse is left out, and the notice names the layer.
    for bad in ["1e39", "-5", "0"] {
        let edited = text.replace("\"reference_scale\":25000.0", &format!("\"reference_scale\":{bad}"));
        assert_ne!(edited, text);
        let (kept, notices) = said(&edited);
        assert_eq!(kept, None, "{bad}");
        assert!(
            notices.iter().any(|n| n.contains("1 layer(s) with a reference scale out of range") && n.contains("'Rivers'")),
            "{bad}: {notices:?}"
        );
    }
    // So does a map file or a layer file added on its own, and a clean one says nothing.
    let map = serde_json::to_string(s.map()).unwrap();
    let layer = serde_json::to_string(s.map().layer_by_name("Rivers").unwrap()).unwrap();
    for (command, text) in [("map.import", map), ("layer.addLayerFile", layer)] {
        let said = |text: String| {
            let mut t = world();
            let mark = t.notice_mark();
            t.run(command, &json!({"text": text})).unwrap();
            t.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<String>>()
        };
        let clean = said(text.clone());
        assert!(!clean.iter().any(|n| n.contains("reference scale")), "{command}: {clean:?}");
        let bad = said(text.replace("\"reference_scale\":25000.0", "\"reference_scale\":0"));
        assert!(bad.iter().any(|n| n.contains("reference scale out of range") && n.contains("'Rivers'")), "{command}: {bad:?}");
    }
}

/// The line perpendicular labels are square to removed (#2263): the class keeps its name, so a
/// layer of that name brings it back, and its labels are placed as auto meanwhile: said once.
#[test]
fn removing_a_perpendicular_label_line_says_so() {
    let mut s = world();
    s.run("labels.placement", &json!({"layer": "Cities", "position": "perpendicular", "to": {"layer": "Rivers"}})).unwrap();
    let said = |s: &Session, mark| {
        s.notices_since(mark).iter().filter(|n| n.text.contains("perpendicular")).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    let mark = s.notice_mark();
    s.run("layer.remove", &json!({"layer": "Countries"})).unwrap();
    assert!(said(&s, mark).is_empty());
    let mark = s.notice_mark();
    s.run("layer.remove", &json!({"layer": "Rivers"})).unwrap();
    let notes = said(&s, mark);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("the line layer 'Rivers' that perpendicular labels are square to was removed"), "{notes:?}");
    let c = s.map().layer_by_name("Cities").unwrap().labels.default.clone();
    assert_eq!((c.placement, c.square_to.unwrap().layer.as_str()), (rustgis_engine::map::LabelPlacement::Perpendicular, "Rivers"));
}

/// A QGIS raster style colours a raster layer; one reading a band the raster hasn't is noted and
/// leaves it as it was.
#[test]
fn a_qgis_raster_style_colours_a_raster() {
    let mut s = with_raster();
    let qml = r#"<qgis version="4.2.3" layerType="Raster"><pipe><rasterrenderer type="multibandcolor" redBand="3" greenBand="2" blueBand="1" opacity="0.5"/>
        <brightnesscontrast brightness="0" contrast="25" gamma="1"/></pipe></qgis>"#;
    let out = s.run("style.importQgis", &json!({"layer": "scene", "text": qml})).unwrap();
    assert_eq!(out["notes"], json!([]));
    let l = s.map().layer_by_name("scene").unwrap();
    let st = &l.raster.as_ref().unwrap().style;
    assert_eq!(
        (&st.renderer, st.contrast, l.transparency),
        (&rustgis_map::raster::RasterRenderer::Rgb { red: 2, green: 1, blue: 0 }, 25.0, 50.0)
    );
    let before = st.clone();
    // A style that reads a band the raster hasn't leaves it as it was, its opacity too.
    let qml = r#"<qgis version="4.2.3" layerType="Raster"><pipe><rasterrenderer type="singlebandgray" grayBand="5"/></pipe><layerOpacity>0.2</layerOpacity></qgis>"#;
    let out = s.run("style.importQgis", &json!({"layer": "scene", "text": qml})).unwrap();
    assert!(serde_json::to_string(&out["notes"]).unwrap().contains("band 5 of a raster with 3"), "{out}");
    let l = s.map().layer_by_name("scene").unwrap();
    assert_eq!((&l.raster.as_ref().unwrap().style, l.transparency), (&before, 50.0));
    // Pixels not there yet (a remote raster still loading): applied, and noted as unchecked.
    let id = s.map().layer_by_name("scene").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().data = None;
    let out = s.run("style.importQgis", &json!({"layer": "scene", "text": qml})).unwrap();
    assert!(serde_json::to_string(&out["notes"]).unwrap().contains("before the raster's bands could be checked"), "{out}");
}

#[test]
fn modify_tools_snapping_topology_relationships_and_elevation() {
    let mut s = with_raster();
    s.run("layer.template", &json!({"template": "lines", "name": "Paths"})).unwrap();
    let add = |s: &mut Session, coords: Value| {
        s.run("edit.addFeature", &json!({"layer": "Paths", "geometry": {"type": "LineString", "coordinates": coords}})).unwrap()["row"]
            .as_u64()
            .unwrap() as usize
    };
    let a = add(&mut s, json!([[0, 0], [1, 0]]));
    // Move one degree east (about 111 km at the equator), then rotate and scale.
    s.run("select.rows", &json!({"layer": "Paths", "rows": [a]})).unwrap();
    s.run("edit.move", &json!({"dx": 111_319.5, "dy": 0})).unwrap();
    let first = |s: &Session, row: usize| match s.map().layer_by_name("Paths").unwrap().dataset.features[row].geometry.as_ref().unwrap() {
        rustgis_data::Geometry::Line(p) => p[0][0],
        _ => panic!("not a line"),
    };
    assert!((first(&s, a).x - 1.0).abs() < 1e-3, "{:?}", first(&s, a));
    s.run("edit.rotate", &json!({"angle": 90})).unwrap();
    s.run("edit.scale", &json!({"factor": 2})).unwrap();
    s.run("edit.flip", &Value::Null).unwrap();
    // Split, then merge back, then explode.
    let b = add(&mut s, json!([[10, 10], [12, 10]]));
    s.run("select.rows", &json!({"layer": "Paths", "rows": [b]})).unwrap();
    s.run("edit.split", &json!({"lon": 11, "lat": 10.2})).unwrap();
    let n = s.map().layer_by_name("Paths").unwrap().dataset.features.len();
    s.run("select.rows", &json!({"layer": "Paths", "rows": [b, n - 1]})).unwrap();
    // A merge the rules reject leaves the layer as it was.
    s.run("data.attributeRule", &json!({"layer": "Paths", "name": "Never", "kind": "constraint", "expression": "name = 'never'"})).unwrap();
    let before = s.map().layer_by_name("Paths").unwrap().dataset.features.clone();
    assert!(s.run("edit.merge", &Value::Null).is_err());
    assert_eq!(s.map().layer_by_name("Paths").unwrap().dataset.features, before);
    s.run("data.attributeRule", &json!({"layer": "Paths", "name": "Never", "remove": true})).unwrap();
    s.run("select.rows", &json!({"layer": "Paths", "rows": [b, n - 1]})).unwrap();
    s.run("edit.merge", &Value::Null).unwrap();
    assert_eq!(s.map().layer_by_name("Paths").unwrap().dataset.features.len(), n - 1);
    s.run("edit.explode", &Value::Null).unwrap();
    assert_eq!(s.map().layer_by_name("Paths").unwrap().dataset.features.len(), n);
    assert!(s.run("edit.setGeometry", &json!({"layer": "Paths", "row": 0, "geometry": {"type": "Point", "coordinates": [0, 0]}})).is_err());
    s.run("edit.setGeometry", &json!({"layer": "Paths", "row": 0, "geometry": {"type": "LineString", "coordinates": [[0, 0], [0, 1]]}}))
        .unwrap();
    // Vertex editing (the Edit Vertices tool): insert, move and delete, one undo step each.
    let line = |s: &Session| match s.map().layer_by_name("Paths").unwrap().dataset.features[0].geometry.as_ref().unwrap() {
        rustgis_data::Geometry::Line(p) => p[0].iter().map(|c| [c.x, c.y]).collect::<Vec<_>>(),
        _ => panic!("not a line"),
    };
    let r = s.run("edit.vertex", &json!({"layer": "Paths", "row": 0, "action": "insert", "index": 0, "lon": 0.5, "lat": 0.5})).unwrap();
    assert_eq!(r["index"], 1, "the new vertex");
    assert_eq!(line(&s), [[0.0, 0.0], [0.5, 0.5], [0.0, 1.0]]);
    s.run("edit.vertex", &json!({"layer": "Paths", "row": 0, "action": "move", "index": 2, "lon": 1, "lat": 1})).unwrap();
    assert_eq!(line(&s), [[0.0, 0.0], [0.5, 0.5], [1.0, 1.0]]);
    s.run("edit.vertex", &json!({"layer": "Paths", "row": 0, "action": "delete", "index": 1})).unwrap();
    assert_eq!(line(&s), [[0.0, 0.0], [1.0, 1.0]]);
    assert!(s.run("edit.vertex", &json!({"layer": "Paths", "row": 0, "action": "delete", "index": 1})).is_err(), "a line keeps two");
    assert!(s.run("edit.vertex", &json!({"layer": "Paths", "row": 0, "action": "move", "index": 7, "lon": 1, "lat": 1})).is_err());
    assert!(s.run("edit.vertex", &json!({"layer": "Paths", "row": 0, "action": "move", "index": 0, "lon": 1e9, "lat": 1})).is_err());
    for bad in [json!(-1), json!("2"), json!(0.5)] {
        assert!(
            s.run("edit.vertex", &json!({"layer": "Paths", "row": 0, "action": "move", "part": bad, "index": 0, "lon": 1, "lat": 1}))
                .is_err(),
            "part {bad}"
        );
    }
    s.run("edit.undo", &json!(null)).unwrap();
    assert_eq!(line(&s), [[0.0, 0.0], [0.5, 0.5], [1.0, 1.0]], "undo brings the deleted vertex back");
    s.run("edit.undo", &json!(null)).unwrap();
    assert_eq!(line(&s), [[0.0, 0.0], [0.5, 0.5], [0.0, 1.0]]);
    // Traverse: two legs from a start, ground to grid off and on.
    s.run("layer.select", &json!({"layer": "Paths"})).unwrap();
    let r = s
        .run("edit.traverse", &json!({"start": [20, 0], "legs": [{"distance": 1000, "bearing": 90}, {"distance": 1000, "bearing": 0}]}))
        .unwrap();
    let row = r["row"].as_u64().unwrap() as usize;
    let end = |s: &Session, row: usize| match s.map().layer_by_name("Paths").unwrap().dataset.features[row].geometry.as_ref().unwrap() {
        rustgis_data::Geometry::Line(p) => *p[0].last().unwrap(),
        _ => panic!("not a line"),
    };
    let e = end(&s, row);
    assert!((e.x - 20.008983).abs() < 1e-5 && (e.y - 0.009043).abs() < 1e-4, "{e:?}");
    s.run("edit.groundToGrid", &json!({"scale": 1.5, "rotation": 0})).unwrap();
    let r = s.run("edit.traverse", &json!({"start": [20, 0], "legs": [{"distance": 1000, "bearing": 90}]})).unwrap();
    assert!((end(&s, r["row"].as_u64().unwrap() as usize).x - 20.013475).abs() < 1e-5);
    assert!(s.run("edit.groundToGrid", &json!({"scale": 9})).is_err());
    s.run("edit.groundToGrid", &json!({"on": false})).unwrap();
    // Snapping to a vertex near the pointer.
    s.run("map.goToXY", &json!({"lon": 20, "lat": 0, "scale": 50_000})).unwrap();
    let off = s.run("edit.snap", &json!({"lon": 20.0001, "lat": 0.0001})).unwrap();
    assert_eq!(off["snapped"], false, "snapping is off");
    s.run("edit.snapping", &json!({"on": true, "tolerancePx": 20})).unwrap();
    let on = s.run("edit.snap", &json!({"lon": 20.0001, "lat": 0.0001})).unwrap();
    assert_eq!(on["snapped"], true);
    assert!((on["lon"].as_f64().unwrap() - 20.0).abs() < 1e-9 && on["lat"].as_f64().unwrap().abs() < 1e-9, "{on}");
    // A dragged vertex doesn't snap to the feature it belongs to.
    s.run("map.goToXY", &json!({"lon": 0.5, "lat": 0.5, "scale": 50_000})).unwrap();
    let paths = s.map().layer_by_name("Paths").unwrap().id;
    let near = rustgis_geom::Coord::new(0.5001, 0.5001);
    let own = rustgis_engine::cmd::design::snap_except(&mut s, near, None).map(|(c, _)| c);
    assert!(own.is_some_and(|c| (c.x - 0.5).abs() < 1e-9 && (c.y - 0.5).abs() < 1e-9), "the line's own vertex: {own:?}");
    assert_eq!(rustgis_engine::cmd::design::snap_except(&mut s, near, Some((paths, 0))), None);
    // Topology: overlapping countries? Lakes inside countries? Dangling paths.
    s.run("topology.rules", &json!({"add": {"rule": "mustNotHaveDangles", "layer": "Paths"}})).unwrap();
    s.run("topology.rules", &json!({"add": {"rule": "mustBeCoveredBy", "layer": "Cities", "by": "Countries"}})).unwrap();
    assert!(s.run("topology.rules", &json!({"add": {"rule": "mustNotOverlap", "layer": "Paths"}})).is_err(), "overlap is for polygons");
    let v = s.run("topology.validate", &Value::Null).unwrap();
    assert!(v["errors"].as_u64().unwrap() > 0);
    assert_eq!(s.topology_errors.len() as u64, v["errors"].as_u64().unwrap());
    // Relationships: cities to their country by ISO code.
    s.run("data.relate", &json!({"name": "Country of city", "origin": "Countries", "originKey": "name", "destination": "Cities", "destinationKey": "adm0name"})).unwrap();
    assert!(
        s.run(
            "data.relate",
            &json!({"name": "x", "origin": "Countries", "originKey": "nope", "destination": "Cities", "destinationKey": "adm0name"})
        )
        .is_err()
    );
    s.run("select.byAttributes", &json!({"layer": "Countries", "where": "name = 'France'"})).unwrap();
    let rel = s.run("data.related", &Value::Null).unwrap();
    assert!(rel["related"].as_u64().unwrap() >= 1, "{rel}");
    // Elevation from the raster surface goes in z.
    s.run("edit.elevation", &json!({"mode": "constant", "z": 125})).unwrap();
    s.run("layer.template", &json!({"template": "points", "name": "Spots"})).unwrap();
    s.run("edit.addFeature", &json!({"layer": "Spots", "geometry": {"type": "Point", "coordinates": [0, 0]}})).unwrap();
    let l = s.map().layer_by_name("Spots").unwrap();
    assert_eq!(l.dataset.value(0, l.dataset.field_index("z").unwrap()).as_f64(), Some(125.0));
    assert!(s.run("edit.elevation", &json!({"mode": "surface", "surface": "Cities"})).is_err(), "not a raster");
    let tools = s.run("edit.tools", &Value::Null).unwrap();
    assert!(tools.as_array().unwrap().len() >= 9);
}

#[test]
fn layer_effects_and_imagery_tools() {
    use rustgis_engine::render::View;
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).unwrap().name.clone();
    s.run("map.goToXY", &json!({"lon": 10.0, "lat": 48.0, "scale": 20_000_000})).unwrap();
    let view = |s: &Session| View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
    let png = |s: &mut Session| {
        let v = view(s);
        rustgis_engine::render::render(s.map_mut(), &v).unwrap().pixmap
    };
    // Every effect renders.
    s.run("layer.blend", &json!({"layer": "Countries", "mode": "multiply"})).unwrap();
    assert!(s.run("layer.blend", &json!({"layer": "Countries", "mode": "dodge"})).is_err());
    s.run("layer.mask", &json!({"layer": "Cities", "mask": "Countries"})).unwrap();
    assert!(s.run("layer.mask", &json!({"layer": "Countries", "mask": "Countries"})).is_err());
    assert!(s.run("layer.mask", &json!({"layer": "Countries", "mask": "Cities"})).is_err(), "masks are polygons");
    s.run("layer.swipe", &json!({"layer": "Countries", "position": 0.5})).unwrap();
    let swiped = png(&mut s);
    // Right of the divider the countries are gone: only water and basemap land remain.
    s.run("layer.swipe", &json!({"layer": "Countries", "off": true})).unwrap();
    let full = png(&mut s);
    assert_ne!(swiped.data(), full.data());
    s.run("layer.displayFilters", &json!({"layer": "Cities", "filters": [{"name": "Big at small scales", "minScale": 1e12, "maxScale": 5_000_000, "where": "pop_max > 5000000"}]})).unwrap();
    assert!(s.run("layer.displayFilters", &json!({"layer": "Cities", "filters": [{"where": "(("}]})).is_err());
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "hexagon", "size": 30})).unwrap();
    assert!(s.run("layer.aggregation", &json!({"layer": "Countries", "shape": "hexagon"})).is_err());
    png(&mut s);
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "square"})).unwrap();
    png(&mut s);
    s.run("layer.extrusion", &json!({"layer": "Countries", "type": "field", "field": "pop_est", "factor": 0.002})).unwrap();
    s.run("layer.faces", &json!({"layer": "Countries", "culling": false, "lighting": true})).unwrap();
    s.run("layer.lightShadow", &json!({"layer": "Countries", "shadows": true})).unwrap();
    let extruded = png(&mut s);
    assert_ne!(extruded.data(), full.data());
    assert!(s.run("layer.faces", &json!({"layer": "Lakes", "culling": true})).is_err(), "no extrusion yet");
    s.run("raster.rotation", &json!({"layer": dem, "angle": 30})).unwrap();
    s.run("map.goToXY", &json!({"lon": 10.02, "lat": 45.02, "scale": 50_000})).unwrap();
    png(&mut s);
    assert!(s.run("raster.rotation", &json!({"layer": "Countries", "angle": 30})).is_err());
    s.run("raster.rotation", &json!({"layer": dem, "angle": 0})).unwrap();
    // Imagery.
    let r = s.run("raster.georeference", &json!({"layer": dem, "points": [[0, 0, 20.0, 50.0], [40, 40, 20.4, 49.6]]})).unwrap();
    let e = r["extent"].as_array().unwrap();
    assert!((e[0].as_f64().unwrap() - 20.0).abs() < 1e-6 && (e[3].as_f64().unwrap() - 50.0).abs() < 1e-6, "{r}");
    assert!(
        s.run("raster.georeference", &json!({"layer": dem, "points": [[0, 0, 20.0, 50.0], [40, 40, 19.0, 51.0]]})).is_err(),
        "north up only"
    );
    s.run("raster.georeference", &json!({"layer": dem, "extent": [10.0, 45.0, 10.04, 45.04]})).unwrap();
    // Control point fits: a sheared grid is affine, a point switched off still gets a residual,
    // and comparing the transforms recommends the simplest that predicts the points left out.
    let sheared: Vec<Value> = (0..16)
        .map(|i| {
            let (c, r) = (f64::from(i % 4) * 100.0, f64::from(i / 4) * 100.0);
            json!([c, r, 20.0 + c * 0.001 + r * 0.0002, 50.0 - r * 0.001])
        })
        .collect();
    let mut pts = sheared.clone();
    pts[5] = json!([100, 100, 20.5, 49.0, 0]);
    let fit = s.run("raster.gcpFit", &json!({"points": pts, "transform": "affine"})).unwrap();
    assert_eq!(fit["used"], 15);
    assert!(fit["rmse"]["map"].as_f64().unwrap() < 1e-9, "{fit}");
    assert!(fit["residuals"][5]["map"][0].as_f64().unwrap() < -0.3, "the switched-off point misses");
    let g: Vec<f64> = fit["affine"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert!((g[1] - 0.001).abs() < 1e-12 && (g[2] - 0.0002).abs() < 1e-12 && (g[5] + 0.001).abs() < 1e-12, "{g:?}");
    let cmp = s.run("raster.gcpFit", &json!({"points": sheared, "compare": true})).unwrap();
    assert_eq!(cmp["recommended"], "affine", "{cmp}");
    assert!(s.run("raster.gcpFit", &json!({"points": [[0, 0, 1, 1]]})).is_err());
    assert!(s.run("raster.gcpFit", &json!({"points": [[0, 0, 1, 1], [1, 1, 2, 2]], "transform": "magic"})).is_err());
    let sp = s.run("raster.spectral", &json!({"layer": dem, "lon": 10.0205, "lat": 45.0195})).unwrap();
    assert!(sp["values"][0].as_f64().unwrap() > 290.0);
    s.run("raster.index", &json!({"layer": dem, "index": "ndvi", "nir": 1, "red": 1})).unwrap();
    let r = s.run("raster.classify", &json!({"layer": dem, "classes": 3})).unwrap();
    // Forms send numbers as floats; whole ones are accepted.
    s.run("raster.classify", &json!({"layer": dem, "classes": 3.0, "name": "float_classes"})).unwrap();
    assert!(s.run("raster.classify", &json!({"layer": dem, "classes": 2.5})).is_err());
    assert!(r["layer"].as_u64().is_some());
    s.run("raster.function", &json!({"layer": dem, "function": "bandMath", "expression": "b1 + 10", "name": "dem_later"})).unwrap();
    let ch = s.run("raster.change", &json!({"before": dem, "after": "dem_later", "method": "difference"})).unwrap();
    let ch_layer =
        s.map().layer(ch["layer"].as_u64().unwrap() as u32).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
    assert!((ch_layer.bands[0].stats.mean - 10.0).abs() < 0.01);
    s.run("raster.process", &json!({"layer": dem, "operation": "clip", "extent": [10.005, 45.005, 10.02, 45.02]})).unwrap();
    let r = s.run("raster.process", &json!({"layer": dem, "operation": "resample", "factor": 4})).unwrap();
    let small =
        s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
    assert_eq!((small.width, small.height), (10, 10));
    let r = s
        .run(
            "raster.editPixels",
            &json!({"layer": dem, "polygon": [[10.0, 45.0], [10.01, 45.0], [10.01, 45.01], [10.0, 45.01]], "value": 0}),
        )
        .unwrap();
    assert_eq!(r["pixels"], 100);
    // Supervised classification from two training squares.
    s.run("layer.template", &json!({"template": "polygons", "name": "Training"})).unwrap();
    for (name, x) in [("low", 10.002), ("high", 10.018)] {
        s.run("edit.addFeature", &json!({"layer": "Training", "geometry": {"type": "Polygon", "coordinates": [[[x, 45.018], [x + 0.004, 45.018], [x + 0.004, 45.022], [x, 45.022], [x, 45.018]]]}, "attributes": {"name": name}})).unwrap();
    }
    let r = s.run("raster.classifySupervised", &json!({"layer": dem, "training": "Training", "classField": "name"})).unwrap();
    assert_eq!(r["classes"].as_array().unwrap().len(), 2, "{r}");
    // Mensuration.
    let m = s.run("raster.measure", &json!({"layer": dem, "kind": "height", "points": [[10.0015, 45.0385], [10.0205, 45.0195]]})).unwrap();
    assert!(m["metres"].as_f64().unwrap() > 50.0, "{m}");
    let volume =
        json!({"layer": dem, "kind": "volume", "points": [[10.015, 45.015], [10.025, 45.015], [10.025, 45.025], [10.015, 45.025]]});
    let on_earth = s.run("raster.measure", &volume).unwrap()["cubicMetresAbove"].as_f64().unwrap();
    s.run("raster.measure", &json!({"kind": "area", "points": [[0, 0], [1, 0], [1, 1]]})).unwrap();
    assert_eq!(s.run("raster.measurements", &Value::Null).unwrap().as_array().unwrap().len(), 3);
    // On Mars the degree cells of this raster are Mars' size: the same heights over a smaller
    // ground (#223).
    s.run("map.body", &json!({"name": "mars", "basemap": false})).unwrap();
    let on_mars = s.run("raster.measure", &volume).unwrap()["cubicMetresAbove"].as_f64().unwrap();
    let k = rustgis_geom::Body::get("mars").ratio();
    assert!(on_earth > 0.0 && (on_mars / on_earth - k * k).abs() < 1e-9, "{on_earth} {on_mars}");
    s.run("map.body", &json!({"name": "earth"})).unwrap();
    // Workspaces: an orthomosaic of two rasters, a DSM mosaic and its mesh.
    s.run("imagery.workspace", &json!({"kind": "ortho", "name": "Valley", "images": [dem, "dem_later"]})).unwrap();
    s.run("imagery.workspaceOptions", &json!({"name": "Valley", "cellSize": 0.002})).unwrap();
    let r = s.run("imagery.mosaic", &json!({"name": "Valley"})).unwrap();
    let mo =
        s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
    assert_eq!((mo.width, mo.height), (20, 20));
    // Images of one wavelength give the mosaic it, read back from its GeoTIFF too; images of
    // two give it none, and that is said.
    let give = |s: &mut Session, layer: &str, nm: Option<f64>| {
        let id = s.map().layer_by_name(layer).unwrap().id;
        let data = s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().data.as_mut().unwrap();
        data.update("preparing raster test data", |raster| raster.bands[0].wavelength = nm);
    };
    give(&mut s, &dem, Some(842.0));
    give(&mut s, "dem_later", Some(842.0));
    let r = s.run("imagery.mosaic", &json!({"name": "Valley"})).unwrap();
    assert!(r.get("messages").is_none(), "{r}");
    let layer = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap().raster.as_ref().unwrap();
    assert_eq!(layer.preview_ok("test fixture").unwrap().bands[0].wavelength, Some(842.0));
    let bytes = layer.embedded.clone().expect("the mosaic's GeoTIFF");
    let back = rustgis_data::raster::geotiff::read(std::io::Cursor::new(bytes.as_slice()), "back").unwrap();
    assert_eq!(back.bands[0].wavelength, Some(842.0));
    // A rounding apart is one wavelength, as the readers take it.
    give(&mut s, "dem_later", Some(842.000_000_1));
    let r = s.run("imagery.mosaic", &json!({"name": "Valley"})).unwrap();
    assert!(r.get("messages").is_none(), "{r}");
    give(&mut s, "dem_later", Some(665.0));
    let r = s.run("imagery.mosaic", &json!({"name": "Valley"})).unwrap();
    assert_eq!(
        r["messages"],
        json!(["1 band(s) have no wavelength in the mosaic: the images don't all give the same one (or some give none)"]),
        "{r}"
    );
    let mo =
        s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
    assert_eq!(mo.bands[0].wavelength, None);
    give(&mut s, &dem, None);
    give(&mut s, "dem_later", None);
    s.run("imagery.workspace", &json!({"kind": "reality", "images": ["dem_later"]})).unwrap();
    let r = s.run("imagery.mosaic", &json!({"name": "Reality Mapping"})).unwrap();
    let dsm = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap().name.clone();
    let mesh = s.run("imagery.mesh", &json!({"layer": dsm})).unwrap();
    assert!(mesh["faces"].as_u64().unwrap() > 100);
    // Meshes go to .obj files; workspace methods are first or mean, checked on creation too.
    assert!(s.run("imagery.mesh", &json!({"layer": dsm, "path": "/tmp/dsm.png"})).is_err());
    assert!(s.run("imagery.workspace", &json!({"kind": "ortho", "images": [dem], "method": "median"})).is_err());
    assert!(s.run("imagery.workspace", &json!({"kind": "ortho", "images": [dem], "cellSize": 20})).is_err());
    // A mean mosaic keeps fractional values.
    s.run("imagery.workspaceOptions", &json!({"name": "Valley", "method": "mean"})).unwrap();
    let r = s.run("imagery.mosaic", &json!({"name": "Valley"})).unwrap();
    let mo =
        s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
    assert_eq!(mo.data_type, "Float32");
    assert!(s.run("imagery.workspace", &json!({"kind": "lidar", "images": [dem]})).is_err());
    // Effects and workspaces save with the project.
    let p = rustgis_engine::Project::from_json(&serde_json::to_string(&s.project).unwrap()).unwrap();
    assert!(p.map().layer_by_name("Countries").unwrap().extrusion.is_some() && p.workspaces.len() == 2);
}

/// Selecting by rectangle, polygon or radius on a layer read in place searches only the part read
/// for the view, and says so (#4630), as Select By Attributes does (#4498). Clean inputs (a layer
/// held back by a group, a streamed layer fully read in view, or a layer loaded whole) get no
/// partial-search notice, and several partly-read layers combine into one notice.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn selecting_an_area_on_a_streamed_layer_says_how_much_it_searched() {
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    let first_file = Cleanup(grid_fgb("byarea", 50));
    let second_file = Cleanup(grid_fgb("byarea2", 20));
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": first_file.0.display().to_string(), "stream": true})).unwrap();
    let layer = s.map().layers[0].id;
    assert!(s.map().layers[0].selectable);
    let around = json!([[-60, -50], [60, -50], [60, 50], [-60, 50]]);
    let areas = [
        ("select.byRect", json!({"minLon": -179.0, "minLat": -80.0, "maxLon": 179.0, "maxLat": 80.0})),
        ("select.byPolygon", json!({"points": around})),
        ("select.byRadius", json!({"lon": 0.0, "lat": 0.0, "radius": 1_000_000.0})),
    ];

    // Single streamed layer with nothing read yet: every area command reports the unread part.
    for (command, params) in &areas {
        let mark = s.notice_mark();
        s.run(command, params).unwrap();
        let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(notices.len(), 1, "{command}: {notices:?}");
        assert!(
            notices[0].contains("byarea") && notices[0].contains("0 of its 2500") && notices[0].contains("layer.loadAll"),
            "{command}: {notices:?}"
        );
    }

    // A streamed layer held back by a hidden group is not searched and gets no notice.
    let group = s.run("group.add", &json!({"name": "Hidden", "layers": [layer]})).unwrap()["group"].clone();
    s.run("group.set", &json!({"group": group, "visible": false})).unwrap();
    for (command, params) in &areas {
        let mark = s.notice_mark();
        s.run(command, params).unwrap();
        let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(notices.is_empty(), "{command} on group-held layer: {notices:?}");
    }
    s.run("group.set", &json!({"group": group, "visible": true})).unwrap();

    // Multiple partly-read streamed layers produce one combined notice with a count.
    let second_id = s.run("layer.addData", &json!({"path": second_file.0.display().to_string(), "stream": true})).unwrap()["layer"]
        .as_u64()
        .unwrap() as u32;
    let mark = s.notice_mark();
    s.run("select.byRect", &areas[0].1).unwrap();
    let combined: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert_eq!(combined.len(), 1, "combined notice: {combined:?}");
    assert!(
        combined[0].contains("2 streamed layers")
            && combined[0].contains("byarea (0 of 2500)")
            && combined[0].contains("byarea2 (0 of 400)")
            && combined[0].contains("layer.loadAll"),
        "combined notice: {combined:?}"
    );
    s.run("layer.remove", &json!({"layer": second_id})).unwrap();

    // Streamed layer with all features already read for the view: no partial-search notice.
    let v = view_of(&mut s, rustgis_geom::Extent::new(-180.0, -80.0, 180.0, 80.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    assert_eq!(s.map().layer(layer).unwrap().dataset.features.len(), 2500);
    for (command, params) in &areas {
        let mark = s.notice_mark();
        s.run(command, params).unwrap();
        let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(notices.is_empty(), "{command} on fully read view: {notices:?}");
    }

    // Layer loaded whole (no longer streamed): no partial-search notice.
    s.run("layer.loadAll", &json!({"layer": layer})).unwrap();
    assert!(!s.map().layer(layer).unwrap().is_streamed());
    for (command, params) in &areas {
        let mark = s.notice_mark();
        s.run(command, params).unwrap();
        let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(notices.is_empty(), "{command} on loaded layer: {notices:?}");
    }

    // Streamed layer whose total count isn't known reports that there may be more.
    let unknown_id = s.map().layers.iter().map(|l| l.id).max().unwrap_or(0) + 1;
    let mut unknown = rustgis_map::Layer::new_streamed(unknown_id, rustgis_map::source::SourceLayer::default());
    unknown.name = "mystery".into();
    s.map_mut().layers.push(unknown);
    let mark = s.notice_mark();
    s.run("select.byRect", &areas[0].1).unwrap();
    let unknown_notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert_eq!(unknown_notices.len(), 1, "unknown total: {unknown_notices:?}");
    assert!(
        unknown_notices[0].contains("mystery")
            && unknown_notices[0].contains("total isn't known")
            && unknown_notices[0].contains("layer.loadAll"),
        "unknown total: {unknown_notices:?}"
    );
}

/// Select All and Switch Selection take only the features drawn, as Select By Attributes does: the
/// ones a definition query, display filter or time window hides stay out, and Delete leaves them (#5836).
#[test]
fn select_all_and_switch_leave_out_hidden_features() {
    isolate();
    let mut s = new_session(sample::world_project());
    let countries = json!({"layer": "Countries"});
    let selection = |s: &Session| s.map().layer_by_name("Countries").unwrap().selection.clone();
    let count = |s: &Session| s.map().layer_by_name("Countries").unwrap().dataset.features.len();
    let whole = count(&s);
    for hide in [
        ("layer.definitionQuery", json!({"layer": "Countries", "where": "continent = 'Europe'"})),
        ("layer.displayFilters", json!({"layer": "Countries", "filters": [{"where": "continent = 'Europe'"}]})),
    ] {
        s.run("select.all", &countries).unwrap();
        assert_eq!(selection(&s).len(), whole, "nothing is hidden");
        s.run(hide.0, &hide.1).unwrap();
        // Switch drops features that were selected before the filter hid them, and leaves drawn ones unselected.
        s.run("select.switch", &countries).unwrap();
        assert!(selection(&s).is_empty(), "{}: Switch drops hidden selected features", hide.0);

        s.run("select.byAttributes", &json!({"layer": "Countries", "where": "1 = 1"})).unwrap();
        let drawn = selection(&s);
        assert!(!drawn.is_empty() && drawn.len() < whole, "{}", hide.0);
        let hidden_row = (0..whole).find(|r| !drawn.contains(r)).unwrap();

        s.run("select.all", &countries).unwrap();
        assert_eq!(selection(&s), drawn, "{}: Select All", hide.0);
        s.run("select.switch", &countries).unwrap();
        assert!(selection(&s).is_empty(), "{}: Switch, all of the drawn selected", hide.0);
        s.run("select.rows", &json!({"layer": "Countries", "rows": [drawn[0], hidden_row]})).unwrap();
        s.run("select.switch", &countries).unwrap();
        assert_eq!(selection(&s), drawn[1..], "{}: Switch, one drawn and one hidden selected", hide.0);

        s.run("select.all", &countries).unwrap();
        s.run("edit.delete", &json!({})).unwrap();
        assert_eq!(count(&s), whole - drawn.len(), "{}: Delete", hide.0);
        s.run("edit.undo", &json!({})).unwrap();
        s.run("layer.definitionQuery", &json!({"layer": "Countries", "where": ""})).unwrap();
        s.run("layer.displayFilters", &json!({"layer": "Countries", "filters": []})).unwrap();
        assert_eq!(count(&s), whole);
    }

    // Time window: same behaviour for Select All, Switch Selection and Delete.
    let mut t = timed_events();
    let events = json!({"layer": "Events"});
    let t_sel = |s: &Session| s.map().layer_by_name("Events").unwrap().selection.clone();
    let t_count = |s: &Session| s.map().layer_by_name("Events").unwrap().dataset.features.len();
    let total_events = t_count(&t);
    t.run("select.all", &events).unwrap();
    assert_eq!(t_sel(&t).len(), total_events);
    t.run("time.bind", &json!({"layer": "Events", "field": "when"})).unwrap();
    t.run("time.goTo", &json!({"date": "2015-03-15"})).unwrap();
    t.run("select.switch", &events).unwrap();
    assert!(t_sel(&t).is_empty(), "time window: Switch drops hidden selected features");
    t.run("select.byAttributes", &json!({"layer": "Events", "where": "1 = 1"})).unwrap();
    let drawn = t_sel(&t);
    assert!(!drawn.is_empty() && drawn.len() < total_events);
    t.run("select.all", &events).unwrap();
    assert_eq!(t_sel(&t), drawn, "time window: Select All");
    t.run("select.rows", &json!({"layer": "Events", "rows": [drawn[0]]})).unwrap();
    t.run("select.switch", &events).unwrap();
    assert_eq!(t_sel(&t), drawn[1..], "time window: Switch, one selected");
    t.run("select.all", &events).unwrap();
    t.run("edit.delete", &json!({})).unwrap();
    assert_eq!(t_count(&t), total_events - drawn.len(), "time window: Delete");
    t.run("edit.undo", &json!({})).unwrap();
    assert_eq!(t_count(&t), total_events);
}

/// Select By Attributes on a layer read in place tried the clause on the part read for the view
/// only, and says so, instead of "0 features selected" alone (#4498).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn select_by_attributes_on_a_streamed_layer_says_how_much_it_searched() {
    let path = grid_fgb("bysearched", 50);
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
    // Nothing is read yet: the clause saw no feature.
    let mark = s.notice_mark();
    let r = s.run("select.byAttributes", &json!({"layer": "bysearched", "where": "x > 0"})).unwrap();
    assert_eq!(r, json!({"selected": 0, "matched": 0}));
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    let first = said;
    // A corner in view: the count of those read is said.
    let v = view_of(&mut s, rustgis_geom::Extent::new(0.0, 0.0, 20.0, 20.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    let read = s.map().layers[0].dataset.features.len();
    assert!(read > 0 && read < 2500, "{read}");
    let mark = s.notice_mark();
    s.run("select.byAttributes", &json!({"layer": "bysearched", "where": "x > 0"})).unwrap();
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    // Removed before the checks, so a failure leaves no file.
    let _ = std::fs::remove_file(path);
    assert!(first.iter().any(|m| m.starts_with("Only the 0 of the layer's 2500 features read for the view were searched")), "{first:?}");
    assert!(said.iter().any(|m| m.starts_with(&format!("Only the {read} of the layer's 2500 features"))), "{said:?}");
}

#[test]
fn editing_state_code_refuses_coordinate_creation_without_history_and_allows_retry() {
    use rustgis_data::error::ErrorCode;
    let mut s = new_session(Project::default());
    s.run("edit.enable", &json!({"on":false})).unwrap();
    let before = (s.undo_depth(), s.redo_labels().count(), s.dirty());
    let error = s.run("edit.addPoint", &json!({"x":7.44,"y":46.95})).unwrap_err();
    assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::EditingDisabled), "{error}");
    assert!(s.map().layers.is_empty());
    assert_eq!((s.undo_depth(), s.redo_labels().count(), s.dirty()), before);
    // The editing prerequisite precedes coordinate validation, as it did before coding it.
    let error = s.run("edit.addPoint", &json!({"x":"bad","y":46.95})).unwrap_err();
    assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::EditingDisabled), "{error}");
    s.run("edit.enable", &json!({"on":true})).unwrap();
    s.run("edit.addPoint", &json!({"x":7.44,"y":46.95})).unwrap();
    assert_eq!(s.map().layers.len(), 1);
    assert_eq!(s.map().layers[0].dataset.features.len(), 1);
    s.run("edit.undo", &json!({})).unwrap();
    assert!(s.map().layers.is_empty());
}

/// Cut and Move edit the selection, so an active layer read in place with nothing selected in it
/// doesn't stop them, and a selected one does though it isn't active (#6053).
#[test]
fn cut_and_move_are_judged_by_the_layers_they_edit() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    let path = grid_fgb("cut-move", 20);
    let mut s = new_session(Project::default());
    let mut d = Dataset::new("other", GeometryType::Point, vec![]);
    d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
    let other = s.map_mut().add_dataset(d);
    let r = s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
    let streamed = r["layer"].as_u64().unwrap() as u32;
    s.map_mut().editing.settings.enabled = true;
    // Its rows, as the map reads them.
    let v = view_of(&mut s, rustgis_geom::Extent::new(-180.0, -80.0, 180.0, 80.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    s.active_layer = Some(streamed);
    s.map_mut().layer_mut(other).unwrap().selection = vec![0];
    for (id, p) in [("edit.move", json!({"dx": 10, "dy": 0})), ("edit.cut", Value::Null)] {
        let ran = s.run(id, &p);
        assert!(ran.is_ok(), "{id}: {ran:?}");
        s.active_layer = Some(streamed);
    }
    assert!(s.map().layer(other).unwrap().dataset.features.is_empty());

    // The others are let past the check too, to say what they need of the selection.
    s.run("edit.undo", &json!(null)).unwrap();
    s.map_mut().layer_mut(other).unwrap().selection = vec![0];
    for id in ["edit.flip", "edit.merge", "edit.explode"] {
        s.active_layer = Some(streamed);
        let ran = s.run(id, &Value::Null);
        assert!(!format!("{ran:?}").contains("read in place"), "{id}: {ran:?}");
    }
    s.run("edit.cut", &Value::Null).unwrap();

    // Selected in the layer read in place too: refused before anything changes.
    s.run("edit.undo", &json!(null)).unwrap();
    s.map_mut().layer_mut(other).unwrap().selection = vec![0];
    s.map_mut().layer_mut(streamed).unwrap().selection = vec![0];
    s.active_layer = Some(other);
    let before = s.map().layer(other).unwrap().dataset.features.geometry(0).map(std::borrow::Cow::into_owned);
    let line = json!({"line": {"type": "LineString", "coordinates": [[0, -1], [0, 1]]}});
    for (id, p) in [
        ("edit.move", json!({"dx": 10, "dy": 0})),
        ("edit.merge", Value::Null),
        ("edit.explode", Value::Null),
        ("edit.split", json!({"lon": 0, "lat": 0})),
        ("edit.cutPolygon", line.clone()),
        ("edit.reshape", line.clone()),
    ] {
        let e = s.run(id, &p).unwrap_err();
        assert!(e.contains("read in place"), "{id}: {e}");
    }
    assert_eq!(s.map().layer(other).unwrap().dataset.features.geometry(0).map(std::borrow::Cow::into_owned), before);

    // A script's Cut that names the layer is judged by it, as its step runs on it.
    s.active_layer = Some(streamed);
    let ran = s.run("script.run", &json!({"script": "edit.cut {\"layer\": \"other\"}"}));
    assert!(ran.is_ok(), "{ran:?}");
    assert!(s.map().layer(other).unwrap().dataset.features.is_empty());
    let _ = std::fs::remove_file(path);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn repair_source_checks_the_extrusion_base_field() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
    let c = Coord::new;
    let square = || Some(Geometry::Polygon(vec![vec![vec![c(0.0, 0.0), c(1.0, 0.0), c(1.0, 1.0), c(0.0, 0.0)]]]));
    let mut data = Dataset::new("Raised", GeometryType::Polygon, vec![Field::new("floor", FieldType::Double)]);
    data.push(square(), vec![Value::Float(3.0)]);
    let mut session = new_session(Project::default());
    let id = session.map_mut().add_dataset(data);
    let layer = session.map_mut().layer_mut(id).unwrap();
    layer.labels.default.field.clear();
    layer.extrusion = Some(rustgis_map::effects::Extrusion { base_field: Some("floor".into()), ..Default::default() });
    let dir = std::env::temp_dir().join(format!("rustgis-base-repair-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let old = dir.join("old.fgb");
    std::fs::write(&old, rustgis_data::source::fgb::write(&layer.dataset).unwrap()).unwrap();
    let handle = rustgis_data::source::open_path(&old, None).unwrap();
    layer.source = Some(rustgis_map::source::SourceLayer::from_path(old.display().to_string(), None, handle));
    let mut without = Dataset::new("Raised", GeometryType::Polygon, vec![]);
    without.push(square(), vec![]);
    let mut text = Dataset::new("Raised", GeometryType::Polygon, vec![Field::new("floor", FieldType::Text)]);
    text.push(square(), vec![Value::Text("3".into())]);
    for (name, replacement, expected) in [("without", without, "no field floor"), ("text", text, "field floor must remain numeric")] {
        let new = dir.join(format!("{name}.fgb"));
        std::fs::write(&new, rustgis_data::source::fgb::write(&replacement).unwrap()).unwrap();
        let error = session.run("layer.repairSource", &json!({"layer":id,"path":new})).unwrap_err();
        assert!(error.contains(expected), "{name}: {error}");
    }
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn deleting_a_field_is_refused_while_the_time_slider_reads_it() {
    // #2147: without its field the time slider showed every row, whatever its window.
    let mut s = timed_events();
    s.run("time.bind", &json!({"field": "when"})).unwrap();
    let depth = s.undo_depth();
    let err = s.run("edit.deleteField", &json!({"layer": "Events", "field": "WHEN"})).unwrap_err();
    assert!(err.contains("the layer is bound to the time slider by 'when': unbind it first"), "{err}");
    assert_eq!(s.undo_depth(), depth);
    assert!(s.map().layer_by_name("Events").and_then(|l| l.dataset.field_index("when")).is_some());
    assert_eq!(shown(&s), ["e0"]);
    // Turning off the map slider retains its layer binding; deletion still refuses without
    // an undo step, even though every row is now shown.
    s.run("time.set", &json!({"off": true})).unwrap();
    let off_depth = s.undo_depth();
    assert!(s.map().time.is_none());
    assert!(s.map().layer_by_name("Events").and_then(|layer| layer.time.as_ref()).is_some());
    let error = s.run("edit.deleteField", &json!({"layer": "Events", "field": "when"})).unwrap_err();
    assert!(error.contains("unbind it first"), "{error}");
    assert_eq!(s.undo_depth(), off_depth);
    assert!(s.map().layer_by_name("Events").and_then(|layer| layer.dataset.field_index("when")).is_some());
    // Another field goes; once unbound, the slider's field goes too.
    s.run("edit.deleteField", &json!({"layer": "Events", "field": "ms"})).unwrap();
    s.run("time.unbind", &Value::Null).unwrap();
    s.run("edit.deleteField", &json!({"layer": "Events", "field": "when"})).unwrap();
}

/// Extrusion Base sets what an extrusion stands on, a numeric field or a constant, and changes
/// nothing else: the height, its field and the factor stay, as does whatever is left out. Null or
/// an empty name clears the field; a field that isn't numeric, or a base that is no number or is
/// outside 0 to 1e7 metres, is refused, not changed (#1269).
#[test]
fn extrusion_base_sets_the_base_and_nothing_else() {
    let mut s = world();
    let x = |s: &Session| s.map().layer_by_name("Countries").and_then(|l| l.extrusion.clone());
    for p in [json!({"layer": "Countries", "base": 5}), json!({"layer": "Countries", "field": "name"})] {
        let e = s.run("layer.extrusionBase", &p).unwrap_err();
        assert!(e.contains("turn extrusion on first"), "{p}: {e}");
    }
    s.run("layer.extrusion", &json!({"layer": "Countries", "type": "height", "height": 30, "factor": 2})).unwrap();
    s.run("layer.extrusionBase", &json!({"layer": "Countries", "field": "pop_est", "base": 12})).unwrap();
    let got = x(&s).unwrap();
    assert_eq!((got.base_field.as_deref(), got.base), (Some("pop_est"), 12.0));
    assert_eq!((got.field, got.height, got.factor), (None, 30.0, 2.0), "the height and factor stay");
    // Each left out stays.
    s.run("layer.extrusionBase", &json!({"layer": "Countries", "base": 20})).unwrap();
    assert_eq!(x(&s).unwrap().base_field.as_deref(), Some("pop_est"));
    s.run("layer.extrusionBase", &json!({"layer": "Countries", "field": "pop_est"})).unwrap();
    assert_eq!(x(&s).unwrap().base, 20.0);
    // A field that isn't numeric, or isn't there (a blank name too), a field that isn't a name,
    // and a base that is no number or is outside 0 to 1e7 metres are refused, and change nothing.
    let bad = [
        json!({"field": "name"}),
        json!({"field": "nowhere"}),
        json!({"field": " "}),
        json!({"field": 7}),
        json!({"base": "ten"}),
        json!({"base": null}),
        json!({"base": -5}),
        json!({"base": 1e12}),
    ];
    for bad in bad {
        let mut p = bad.clone();
        p["layer"] = json!("Countries");
        assert!(s.run("layer.extrusionBase", &p).is_err(), "{bad}");
    }
    let e = s.run("layer.extrusionBase", &json!({"layer": "Countries", "field": "name"})).unwrap_err();
    assert!(e.contains("no numeric field 'name'"), "{e}");
    let e = s.run("layer.extrusionBase", &json!({"layer": "Countries", "base": -5})).unwrap_err();
    assert!(e.contains("between 0 and 10,000,000 metres"), "{e}");
    assert_eq!((x(&s).unwrap().base_field.as_deref(), x(&s).unwrap().base), (Some("pop_est"), 20.0));
    // Null or an empty name clears the field; the constant stays.
    s.run("layer.extrusionBase", &json!({"layer": "Countries", "field": null})).unwrap();
    assert_eq!((x(&s).unwrap().base_field, x(&s).unwrap().base), (None, 20.0));
    s.run("layer.extrusionBase", &json!({"layer": "Countries", "field": "pop_est"})).unwrap();
    s.run("layer.extrusionBase", &json!({"layer": "Countries", "field": ""})).unwrap();
    assert_eq!(x(&s).unwrap().base_field, None);
    // Both ends of the constant's range are taken.
    s.run("layer.extrusionBase", &json!({"layer": "Countries", "base": 0})).unwrap();
    assert_eq!(x(&s).unwrap().base, 0.0);
    s.run("layer.extrusionBase", &json!({"layer": "Countries", "base": 1e7})).unwrap();
    assert_eq!(x(&s).unwrap().base, 1e7);
    // Changing the height keeps the base; each change undoes on its own.
    s.run("layer.extrusion", &json!({"layer": "Countries", "type": "field", "field": "pop_est"})).unwrap();
    assert_eq!(x(&s).unwrap().base, 1e7);
    s.run("edit.undo", &json!(null)).unwrap();
    s.run("edit.undo", &json!(null)).unwrap();
    assert_eq!(x(&s).unwrap().base, 0.0);
    let got = x(&s).unwrap();
    assert_eq!((got.field, got.height, got.factor), (None, 30.0, 2.0), "nothing else changed on the way");
}

/// A list of layers is raised, based and flattened alike, one undo step each (#2160). A list with
/// a layer that lacks the field, isn't polygons or isn't raised yet is refused whole, naming them,
/// and changes none; one layer works as before.
#[test]
fn extrusion_sets_several_layers_alike_or_none() {
    let mut s = world();
    let square = |props: &str| {
        format!(
            r#"{{"type":"FeatureCollection","features":[{{"type":"Feature","properties":{props},"geometry":{{"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,0]]]}}}}]}}"#
        )
    };
    let well = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"h":1},"geometry":{"type":"Point","coordinates":[0,0]}}]}"#;
    for (name, text) in [
        ("Blocks", square(r#"{"h": 10, "b": 2}"#)),
        ("Towers", square(r#"{"H": 90, "b": 5, "label": "x"}"#)),
        ("Park", square(r#"{"label": "x"}"#)),
        ("Wells", well.to_string()),
    ] {
        s.run("layer.addDataText", &json!({"fileName": format!("{name}.geojson"), "text": text, "name": name})).unwrap();
    }
    let x = |s: &Session, n: &str| s.map().layer_by_name(n).unwrap().extrusion.clone();
    let pair = json!(["Blocks", "Towers"]);
    // Raised by a field each layer spells its own way, in one undo step.
    let depth = s.undo_depth();
    s.run("layer.extrusion", &json!({"layer": pair, "type": "field", "field": "h", "factor": 2})).unwrap();
    assert_eq!(s.undo_depth(), depth + 1, "one undo step");
    assert_eq!(x(&s, "Blocks").unwrap().field.as_deref(), Some("h"));
    assert_eq!(x(&s, "Towers").unwrap().field.as_deref(), Some("H"), "the layer's own spelling");
    assert_eq!(x(&s, "Towers").unwrap().factor, 2.0);
    // Based alike on a field, then back on the ground.
    s.run("layer.extrusionBase", &json!({"layer": pair, "field": "b"})).unwrap();
    for n in ["Blocks", "Towers"] {
        assert_eq!(x(&s, n).unwrap().base_field.as_deref(), Some("b"), "{n}");
    }
    s.run("layer.extrusionBase", &json!({"layer": pair, "field": null, "base": 0})).unwrap();
    for n in ["Blocks", "Towers"] {
        let got = x(&s, n).unwrap();
        assert_eq!((got.base_field, got.base, got.factor), (None, 0.0, 2.0), "{n}: the base only");
    }
    // Refused whole, naming the layers, and nothing changes.
    let all = |s: &Session| ["Blocks", "Towers", "Park", "Wells"].map(|n| x(s, n));
    let was = all(&s);
    let refused = [
        (
            "layer.extrusion",
            json!({"layer": ["Blocks", "Towers", "Park"], "type": "field", "field": "h"}),
            "no numeric field 'h' in 'Park'",
        ),
        ("layer.extrusion", json!({"layer": ["Blocks", "Wells"], "type": "none"}), "these aren't: 'Wells'"),
        ("layer.extrusionBase", json!({"layer": ["Blocks", "Park"], "base": 3}), "turn extrusion on first (Layer Extrusion) in 'Park'"),
        ("layer.extrusionBase", json!({"layer": pair, "field": "label"}), "no numeric field 'label' in 'Blocks', 'Towers'"),
        // The command's conditions read the list's first layer, as for every command taking one.
        ("layer.extrusion", json!({"layer": ["Wells", "Blocks"], "type": "none"}), "this works on polygon layers"),
    ];
    for (id, p, why) in refused {
        let e = s.run(id, &p).unwrap_err();
        assert!(e.contains(why), "{p}: {e}");
    }
    assert_eq!(all(&s), was, "no layer changed");
    // Flattened together, and one undo raises both again.
    s.run("layer.extrusion", &json!({"layer": pair, "type": "none"})).unwrap();
    assert!(x(&s, "Blocks").is_none() && x(&s, "Towers").is_none());
    s.run("edit.undo", &json!(null)).unwrap();
    assert!(x(&s, "Blocks").is_some() && x(&s, "Towers").is_some(), "one undo brings both back");
    // One layer as before: its own message, and on the globe the note that it draws them flat.
    let e = s.run("layer.extrusion", &json!({"layer": "Park", "type": "field", "field": "h"})).unwrap_err();
    assert!(e.contains("no numeric field 'h'") && !e.contains("no layer changed"), "{e}");
    s.run("map.projection", &json!({"type": "globe"})).unwrap();
    let r = s.run("layer.extrusion", &json!({"layer": "Park", "type": "height", "height": 4})).unwrap();
    assert!(r["note"].as_str().is_some_and(|n| n.contains("the globe draws the polygons flat")), "{r}");
    assert_eq!(x(&s, "Park").unwrap().height, 4.0);
    // A call that doesn't give the height keeps each layer's own, also below the 1,000 m a new
    // extrusion starts at: the factor alone, or a field over a constant height.
    s.run("layer.extrusion", &json!({"layer": "Park", "type": "height", "factor": 3})).unwrap();
    assert_eq!((x(&s, "Park").unwrap().height, x(&s, "Park").unwrap().factor), (4.0, 3.0));
    s.run("layer.extrusion", &json!({"layer": pair, "type": "height", "height": 30})).unwrap();
    s.run("layer.extrusion", &json!({"layer": pair, "type": "field", "field": "h"})).unwrap();
    for n in ["Blocks", "Towers"] {
        assert_eq!(x(&s, n).unwrap().height, 30.0, "{n}: the fallback height stays");
    }
}

/// A point layer of events, one a month through 2015 (two in March), with their dates as text,
/// epoch milliseconds and years.
fn timed_events() -> Session {
    isolate();
    let mut feats = Vec::new();
    let dates = ["2015-01-10", "2015-02-03", "2015-03-01", "2015-03-30", "2015-04-15", "2015-06-20", "2015-09-09", "2015-12-25"];
    for (i, d) in dates.iter().enumerate() {
        let ms = rustgis_data::time::parse_text(d).unwrap();
        feats.push(json!({"type": "Feature", "geometry": {"type": "Point", "coordinates": [i as f64, 0.0]},
            "properties": {"name": format!("e{i}"), "when": d, "ms": ms, "year": 2010 + i}}));
    }
    let text = json!({"type": "FeatureCollection", "features": feats}).to_string();
    let (ds, _) = rustgis_data::io::read_geojson(&text, "Events").unwrap();
    let mut s = new_session(Project::default());
    let id = s.map_mut().add_dataset(ds);
    s.active_layer = Some(id);
    s
}

#[test]
fn time_bind_field_parameter_type_is_checked() {
    for bad in [json!(5), json!(true)] {
        let mut s = timed_events();
        assert_eq!(
            s.run("time.bind", &json!({"field": bad})).unwrap_err(),
            format!("[error.invalid-parameter] field must be text, not {bad}")
        );
    }
    let mut s = timed_events();
    assert!(s.run("time.bind", &json!({"field": Value::Null})).is_ok());
}

#[test]
fn symbology_field_parameter_type_is_checked() {
    for bad in [json!(5), json!(true)] {
        let mut s = timed_events();
        let refused = format!("[error.invalid-parameter] field must be text, not {bad}");
        for kind in [json!("unique"), json!("single"), Value::Null] {
            assert_eq!(s.run("layer.symbology", &json!({"layer": "Events", "type": kind, "field": bad})).unwrap_err(), refused, "{kind}");
        }
        assert_eq!(
            s.run("layer.symbology", &json!({"layer": "Events", "type": "unique", "field": bad, "expression": "1"})).unwrap_err(),
            refused
        );
    }
    let mut s = timed_events();
    assert!(s.run("layer.symbology", &json!({"layer": "Events", "type": "unique", "field": Value::Null})).is_ok());
}

fn shown(s: &Session) -> Vec<String> {
    let l = s.map().layer_by_name("Events").unwrap();
    let fi = l.dataset.field_index("name").unwrap();
    l.drawn_rows(s.scale()).iter().enumerate().filter(|(_, k)| **k).map(|(r, _)| l.dataset.value(r, fi).to_string()).collect()
}

#[test]
fn time_slider_shows_the_features_of_its_window() {
    let mut s = timed_events();
    // The date fields, best first: text dates and epoch milliseconds all read; years too.
    let fields = s.run("time.fields", &Value::Null).unwrap();
    let names: Vec<&str> = fields["fields"].as_array().unwrap().iter().map(|f| f["field"].as_str().unwrap()).collect();
    assert!(names.contains(&"when") && names.contains(&"ms") && names.contains(&"year"), "{names:?}");
    assert!(!names.contains(&"name"));
    // Bound by its text dates: a slider by month over the layer's year, at January.
    let r = s.run("time.bind", &json!({"field": "when"})).unwrap();
    assert_eq!((r["unit"].as_str(), r["steps"].as_u64(), r["date"].as_str()), (Some("month"), Some(12), Some("2015-01")), "{r}");
    assert_eq!(shown(&s), ["e0"]);
    s.run("time.goTo", &json!({"date": "2015-03-15"})).unwrap();
    assert_eq!(shown(&s), ["e2", "e3"]);
    // Stepping: May is empty, wrapping goes back to January.
    s.run("time.step", &json!({"by": 2})).unwrap();
    assert!(shown(&s).is_empty());
    s.run("time.step", &json!({"by": 8, "wrap": true})).unwrap();
    assert_eq!(s.run("time.info", &Value::Null).unwrap()["date"], "2015-01");
    // Wider and cumulative windows.
    s.run("time.set", &json!({"date": "2015-04", "show": "wide"})).unwrap();
    assert_eq!(shown(&s), ["e2", "e3", "e4"]);
    s.run("time.set", &json!({"show": "cumulative"})).unwrap();
    assert_eq!(shown(&s), ["e0", "e1", "e2", "e3", "e4"]);
    // Epoch milliseconds read the same, and the layer's legend follows the window.
    s.run("time.set", &json!({"show": "step", "date": "2015-12"})).unwrap();
    s.run("time.bind", &json!({"field": "ms"})).unwrap();
    assert_eq!(shown(&s), ["e7"]);
    // A quarter a step.
    s.run("time.set", &json!({"date": "2015-01", "interval": 3})).unwrap();
    assert_eq!(s.run("time.info", &Value::Null).unwrap()["steps"], 4);
    assert_eq!(shown(&s), ["e0", "e1", "e2", "e3"]);
    // Saved and opened again, the slider and the binding hold.
    let text = serde_json::to_string(&s.project).unwrap();
    let mut t = new_session(Project::from_json(&text).unwrap());
    assert_eq!(shown(&t), ["e0", "e1", "e2", "e3"]);
    t.run("time.step", &Value::Null).unwrap();
    assert_eq!(shown(&t), ["e4", "e5"]);
    // Bound by year numbers (2010–2017), a step a year.
    t.run("time.set", &json!({"off": true})).unwrap();
    assert_eq!(shown(&t).len(), 8);
    t.run("time.bind", &json!({"layer": "Events", "field": "year"})).unwrap();
    assert_eq!(t.run("time.info", &Value::Null).unwrap()["unit"], "year");
    t.run("time.goTo", &json!({"date": 2012})).unwrap();
    assert_eq!(shown(&t), ["e2"]);
    // Unbound, everything shows again; undo binds it again.
    t.run("time.unbind", &json!({"layer": "Events"})).unwrap();
    assert_eq!(shown(&t).len(), 8);
    t.run("edit.undo", &json!(null)).unwrap();
    assert_eq!(shown(&t), ["e2"]);
    // Irregular dates: steps only at those, each window up to the next.
    t.run("time.bind", &json!({"layer": "Events", "field": "when"})).unwrap();
    t.run("time.set", &json!({"dates": ["2015-01-01", "2015-03-01", "2015-09-01"], "date": "2015-03-01"})).unwrap();
    assert_eq!(t.run("time.info", &Value::Null).unwrap()["steps"], 3);
    assert_eq!(shown(&t), ["e2", "e3", "e4", "e5"]);
    for bad in [json!({"layer": "Events", "field": "nope"}), json!({"layer": "Events", "field": "name"})] {
        assert!(t.run("time.bind", &bad).is_err(), "{bad}");
    }
    for bad in [json!({"unit": "fortnight"}), json!({"start": "soon"}), json!({"show": "all"}), json!({"dates": "2015"})] {
        assert!(t.run("time.set", &bad).is_err(), "{bad}");
    }
}

#[test]
fn time_slider_survives_saving_cumulative_edits_and_bad_parameters() {
    let mut s = timed_events();
    // Text and epoch dates come before whole numbers that may only look like years.
    let fields = s.run("time.fields", &Value::Null).unwrap();
    assert_eq!(fields["fields"].as_array().unwrap().last().unwrap()["field"], "year");
    // A bad parameter leaves nothing behind: no slider, no binding.
    assert!(s.run("time.bind", &json!({"field": "when", "unit": "fortnight"})).is_err());
    assert!(s.map().time.is_none() && s.map().layers[0].time.is_none());
    // Settings without a span don't turn an off slider on.
    assert!(s.run("time.set", &json!({"loop": false})).is_err());
    assert!(s.map().time.is_none());
    s.run("time.bind", &json!({"field": "when"})).unwrap();
    s.run("time.set", &json!({"date": "2015-03", "show": "cumulative"})).unwrap();
    assert_eq!(shown(&s), ["e0", "e1", "e2", "e3"]);
    // Saved with its unbounded window, and opened again.
    let text = serde_json::to_string(&s.project).unwrap();
    let mut t = new_session(Project::from_json(&text).unwrap());
    assert_eq!(shown(&t), ["e0", "e1", "e2", "e3"]);
    // An edited date moves its feature in or out of the window at once.
    t.active_layer = t.map().layer_by_name("Events").map(|l| l.id);
    t.run("edit.setValue", &json!({"row": 7, "field": "when", "value": "2015-02-14"})).unwrap();
    assert_eq!(shown(&t), ["e0", "e1", "e2", "e3", "e7"]);
    // Undo takes the edit back, not the slider's moves since.
    t.run("time.goTo", &json!({"date": "2015-04"})).unwrap();
    t.run("edit.undo", &json!(null)).unwrap();
    assert_eq!(t.run("time.info", &Value::Null).unwrap()["date"], "2015-04");
    assert_eq!(shown(&t), ["e0", "e1", "e2", "e3", "e4"]);
    t.run("edit.redo", &json!(null)).unwrap();
    assert_eq!(t.run("time.info", &Value::Null).unwrap()["date"], "2015-04");
    t.run("time.goTo", &json!({"date": "2015-03"})).unwrap();
    // Whole numbers that look like years (heights here) aren't taken for dates unasked; a layer
    // with real dates is.
    assert!(rustgis_map::time::has_dates(&t.map().layers[0].dataset));
    let text = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":null,"properties":{"elev":1500}},{"type":"Feature","geometry":null,"properties":{"elev":2210}}]}"#;
    let (heights, _) = rustgis_data::io::read_geojson(text, "Peaks").unwrap();
    assert!(!rustgis_map::time::has_dates(&heights));
    assert_eq!(rustgis_map::time::time_fields(&heights).len(), 1, "still offered when asked");
    // Pasted into a map without a slider, the copy shows every feature (no window comes along).
    t.run("layer.copy", &json!({"layer": "Events"})).unwrap();
    t.run("map.new", &json!({"name": "Plain"})).unwrap();
    t.run("layer.paste", &Value::Null).unwrap();
    assert!(t.map().time.is_none());
    assert_eq!(shown(&t).len(), 8);
    t.run("map.activate", &json!({"name": "Map"})).unwrap();
    // Features changed outside a command (as a streamed layer reads another view), with as many
    // rows: the window is worked out again for them, not the old rows' mask reused.
    {
        let l = t.map_mut().layers.iter_mut().find(|l| l.name == "Events").unwrap();
        let fi = l.dataset.field_index("when").unwrap();
        l.dataset.features.set_value(0, fi, rustgis_data::Value::Text("2015-12-01".into()));
    }
    assert_eq!(shown(&t), ["e1", "e2", "e3", "e7"]);
    // Deleting the slider's field is refused (#2147); a field gone otherwise (a source's fields
    // changed outside a command) filters nothing.
    assert!(t.run("edit.deleteField", &json!({"field": "when"})).unwrap_err().contains("time slider"));
    {
        let l = t.map_mut().layers.iter_mut().find(|l| l.name == "Events").unwrap();
        let fi = l.dataset.field_index("when").unwrap();
        l.dataset.fields.remove(fi);
        l.dataset.features.edit_rows(|rows| {
            for f in rows.iter_mut() {
                f.attrs.remove(fi);
            }
        });
    }
    assert_eq!(shown(&t).len(), 8);
}

#[test]
fn time_slider_fills_dated_tile_addresses_and_exports_its_steps() {
    let mut s = timed_events();
    let r = s
        .run(
            "map.addTiles",
            &json!({"url": "https://example.com/{date:YYYY-MM-DD}/{z}/{x}/{y}.png", "start": "2023-08-01", "end": "2023-08-31"}),
        )
        .unwrap();
    assert_eq!(r["url"], "https://example.com/2023-08-01/{z}/{x}/{y}.png");
    let mut keyed_session = timed_events();
    let keyed = keyed_session.run("map.addTiles", &json!({"url":"https://example.com/{date:YYYY-MM-DD}/{z}/{x}/{y}.png?token=RGSYNTH_dated_tiles","start":"2023-08-01","end":"2023-08-31"})).unwrap();
    assert!(!keyed["url"].as_str().unwrap().contains("RGSYNTH_dated_tiles"));
    assert!(keyed_session.map().tiles[keyed["index"].as_u64().unwrap() as usize].url.contains("RGSYNTH_dated_tiles"));
    let i = s.run("time.info", &Value::Null).unwrap();
    assert_eq!((i["unit"].as_str(), i["steps"].as_u64()), (Some("day"), Some(31)), "{i}");
    // Only tile kinds that fill dates take a dated address.
    let e = s.run("map.addTiles", &json!({"url": "https://example.com/{YYYY}.pmtiles", "start": 2000})).unwrap_err();
    assert!(e.contains("dated addresses"), "{e}");
    // A COG's look (its bands, its range) stays when the date changes.
    let mut look = timed_events();
    look.run("map.addTiles", &json!({"url": "https://example.com/{YYYY}.tif", "kind": "cog", "start": 2000, "end": 2002})).unwrap();
    look.run("map.setTiles", &json!({"index": 0, "bands": [3, 2, 1], "range": [0, 3000]})).unwrap();
    let shown_look = look.map().tiles[0].url.split_once('#').map(|(_, l)| l.to_string()).unwrap_or_default();
    assert!(!shown_look.is_empty(), "{}", look.map().tiles[0].url);
    look.run("time.goTo", &json!({"date": 2002})).unwrap();
    let url = look.map().tiles[0].url.clone();
    assert!(url.starts_with("https://example.com/2002.tif#") && url.ends_with(&shown_look), "{url}");
    // A scheme in capitals is still a web address that follows the slider.
    let mut caps = timed_events();
    caps.run("map.addTiles", &json!({"url": "HTTPS://example.com/{date:YYYY}/{z}/{x}/{y}.png", "start": 2000, "end": 2002})).unwrap();
    caps.run("time.goTo", &json!({"date": 2002})).unwrap();
    assert!(caps.map().tiles[0].url.contains("/2002/"), "{}", caps.map().tiles[0].url);
    // A dated address with the slider off needs its span.
    let mut off = timed_events();
    assert!(off.run("map.addTiles", &json!({"url": "https://example.com/{date:YYYY}/{z}/{x}/{y}.png"})).is_err());
    assert!(off.map().tiles.is_empty() && off.map().time.is_none());
    // Dated addresses only for GeoTIFFs on the web, refused before anything is fetched.
    for url in ["https://example.com/{YYYY}.parquet", "s3://bucket/{YYYY}.tif"] {
        let e = off.run("layer.addUrl", &json!({"url": url, "start": 2000})).unwrap_err();
        assert!(e.contains("dated addresses"), "{e}");
    }
    // A later check failing (here the blend) takes back the slider the span turned on: the
    // session restores the project when a command fails.
    assert!(
        off.run("map.addTiles", &json!({"url": "https://example.com/{YYYY}/{z}/{x}/{y}.png", "start": 2000, "blend": "nope"})).is_err()
    );
    assert!(off.map().tiles.is_empty() && off.map().time.is_none());
    // Three days of daily imagery step by the day the address names, not by the hour.
    let mut short = timed_events();
    short
        .run(
            "map.addTiles",
            &json!({"url": "https://example.com/{date:YYYY-MM-DD}/{z}/{x}/{y}.png", "start": "2023-08-28", "end": "2023-08-30"}),
        )
        .unwrap();
    let i = short.run("time.info", &Value::Null).unwrap();
    assert_eq!((i["unit"].as_str(), i["steps"].as_u64()), (Some("day"), Some(3)), "{i}");
    short.run("time.goTo", &json!({"step": 99})).unwrap();
    assert_eq!(short.map().tiles[0].url, "https://example.com/2023-08-30/{z}/{x}/{y}.png");
    short.run("time.goTo", &json!({"step": 1})).unwrap();
    assert_eq!(short.map().tiles[0].url, "https://example.com/2023-08-29/{z}/{x}/{y}.png");
    s.run("time.goTo", &json!({"date": "2023-08-30"})).unwrap();
    assert_eq!(s.map().tiles[0].url, "https://example.com/2023-08-30/{z}/{x}/{y}.png");
    // Kept in the project as its template, filled again when opened.
    let text = serde_json::to_string(&s.project).unwrap();
    let t = Project::from_json(&text).unwrap();
    assert_eq!(t.maps[0].tiles[0].url, "https://example.com/2023-08-30/{z}/{x}/{y}.png");
    // A template from a file that isn't a web address is dropped, its layer left as it was.
    let mut p: Value = serde_json::from_str(&text).unwrap();
    p["maps"][0]["tiles"][0]["timeUrl"] = json!("file:///etc/{date:YYYY}");
    let t = Project::from_json(&p.to_string()).unwrap();
    assert_eq!(t.maps[0].tiles[0].time_url, None);
    // Exported: a frame a step, the slider back where it was.
    s.run("time.set", &json!({"start": "2015-01-01", "end": "2015-12-31", "unit": "month"})).unwrap();
    s.run("map.removeTiles", &Value::Null).unwrap();
    s.run("time.bind", &json!({"field": "when"})).unwrap();
    s.run("time.goTo", &json!({"date": "2015-06"})).unwrap();
    let dir = std::env::temp_dir().join(format!("rustgis-time-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let gif = dir.join("events.gif");
    let r = s
        .run("time.export", &json!({"path": gif.display().to_string(), "width": 96, "height": 64, "from": "2015-02", "to": "2015-05"}))
        .unwrap();
    assert_eq!(r["frames"], 4);
    let bytes = std::fs::read(&gif).unwrap();
    assert!(bytes.starts_with(b"GIF89a"));
    let zip = dir.join("events.zip");
    assert_eq!(s.run("time.export", &json!({"path": zip.display().to_string(), "width": 96, "height": 64})).unwrap()["frames"], 12);
    assert_eq!(s.run("time.info", &Value::Null).unwrap()["date"], "2015-06");
    assert!(s.run("time.export", &json!({"path": zip.display().to_string(), "from": "2016"})).is_err());
    // Only GIFs and zips, so a file is what its name says.
    assert!(s.run("time.export", &json!({"path": dir.join("events.png").display().to_string()})).is_err());
    // A huge step number is the last step.
    s.run("time.goTo", &json!({"step": u64::MAX})).unwrap();
    assert_eq!(s.run("time.info", &Value::Null).unwrap()["date"], "2015-12");
    std::fs::remove_dir_all(&dir).ok();
}

/// Select By Location's Add and Remove on a streamed layer whose view moved while they ran say the
/// features gone from the view are left as they were, not that they aren't selected (#5183).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_moved_window_leaves_add_and_remove_selections_as_they_were() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::gp::{tool_complete, tool_start};
    let path = grid_fgb("bgkept", 50);
    for mode in ["add", "remove"] {
        let mut s = new_session(Project::default());
        let ring = [(0.0, 0.0), (90.0, 0.0), (90.0, 80.0), (0.0, 80.0), (0.0, 0.0)].map(|(x, y)| rustgis_data::Coord::new(x, y)).to_vec();
        let mut area = rustgis_data::Dataset::new("Area", rustgis_data::GeometryType::Polygon, Vec::new());
        area.push(Some(rustgis_data::Geometry::Polygon(vec![vec![ring]])), Vec::new());
        s.map_mut().add_dataset(area);
        s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true, "name": "Points"})).unwrap();
        let v = view_of(&mut s, rustgis_geom::Extent::new(0.0, 0.0, 30.0, 30.0));
        rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
        let id = s.map().layer_by_name("Points").unwrap().id;
        let l = s.map_mut().layer_mut(id).unwrap();
        l.selection = (0..l.dataset.features.len()).collect();
        let params = json!({"input": "Points", "select": "Area", "relationship": "Intersects", "mode": mode});
        let run = tool_start(&mut s, "selectByLocation", &params).unwrap();
        // The view moved: the window, read again, holds part of what it did.
        let l = s.map_mut().layer_mut(id).unwrap();
        l.dataset.features = l.dataset.features.iter().filter(|f| f.id % 3 != 0).cloned().collect();
        l.selection.clear();
        let (run_id, done) = (run.id, run.run(&Control::new()));
        tool_complete(&mut s, run_id, done).unwrap();
        s.run("gp.finish", &json!({"id": run_id})).unwrap();
        let said = &s.project.gp_history.last().unwrap().messages;
        assert!(said.iter().any(|m| m.contains("no longer there") && m.ends_with("so they are left as they were")), "{mode}: {said:?}");
        assert!(said.iter().all(|m| !m.contains("aren't selected")), "{mode}: {said:?}");
    }
    let _ = std::fs::remove_file(path);
}

/// Deleting rows of a standalone table moves its selection with the rows that stay, and drops a
/// selected row that went, whether the call runs here or lands from the table worker.
#[test]
fn deleting_table_rows_moves_the_selection_with_the_rows_that_stay() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    for ahead in [false, true] {
        let mut s = world();
        s.run("layer.addDataText", &json!({"fileName": "sites.csv", "text": "id,street\n1,a\n2,b\n3,c\n4,d\n5,e\n"})).unwrap();
        s.run("edit.enable", &json!({"on": true})).unwrap();
        s.active_layer = None;
        // Rows 2, 3 and 4 (ids 3, 4 and 5).
        s.run("select.byAttributes", &json!({"table": "sites", "where": "id > 2"})).unwrap();
        assert_eq!(s.project.tables[0].selection, [2, 3, 4]);
        // Row 0 (before the selection) and row 3 (selected) go.
        let delete = json!({"table": "sites", "rows": [0, [3, 3]]});
        if ahead {
            let read = read_ahead(&mut s, "edit.delete", &delete).unwrap().run(&Control::new()).unwrap();
            read_land(&mut s, read).unwrap();
        } else {
            s.run("edit.delete", &delete).unwrap();
        }
        let ids: Vec<String> = (0..s.project.tables[0].features.len()).map(|r| s.project.tables[0].value(r, 0).to_string()).collect();
        assert_eq!(ids, ["2", "3", "5"], "ahead: {ahead}");
        // Ids 3 and 5 are still the selected ones, at their new places.
        assert_eq!(s.project.tables[0].selection, [1, 2], "ahead: {ahead}");
        s.run("edit.undo", &json!(null)).unwrap();
        assert_eq!(s.project.tables[0].selection, [2, 3, 4], "ahead: {ahead}: undone");
    }
}

/// A delete naming many runs renumbers a large selection the same way as a few: each selected row
/// that stays moves up by the rows deleted before it, and each deleted row leaves the selection.
#[test]
fn deleting_many_table_row_runs_moves_a_large_selection() {
    let mut s = world();
    let n = 4000usize;
    let mut text = String::from("id\n");
    for i in 0..n {
        text.push_str(&format!("{i}\n"));
    }
    s.run("layer.addDataText", &json!({"fileName": "many.csv", "text": text})).unwrap();
    s.run("edit.enable", &json!({"on": true})).unwrap();
    s.active_layer = None;
    s.project.tables[0].selection = (0..n).collect();
    // Every even row goes, as a run of its own, and the first run of three rows too.
    let mut rows: Vec<Value> = vec![json!([0, 2])];
    rows.extend((4..n).step_by(2).map(|r| json!([r, r])));
    s.run("edit.delete", &json!({"table": "many", "rows": rows})).unwrap();
    let kept: Vec<usize> = (0..n).filter(|r| !(*r <= 2 || (*r >= 4 && r % 2 == 0))).collect();
    let ids: Vec<usize> =
        (0..s.project.tables[0].features.len()).map(|r| s.project.tables[0].value(r, 0).to_string().parse().unwrap()).collect();
    assert_eq!(ids, kept);
    assert_eq!(s.project.tables[0].selection, (0..kept.len()).collect::<Vec<_>>());
}

#[test]
fn named_table_failures_precede_wrong_layer_type() {
    use rustgis_data::error::ErrorCode;
    let mut session = with_raster();
    session.map_mut().editing.settings.enabled = true;
    let raster = session.active_layer.unwrap();
    for active in [None, Some(raster)] {
        session.active_layer = active;
        for table in [json!("missing"), json!(u32::MAX)] {
            let error = session.run("edit.addFeature", &json!({"table": table, "attributes": {}})).unwrap_err();
            assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::TableNotFound), "{error}");
        }
        let error = session.run("edit.addFeature", &json!({"table": true, "attributes": {}})).unwrap_err();
        assert_ne!(ErrorCode::from_message(&error), Some(ErrorCode::WrongLayerType), "{error}");
        assert!(error.contains("give the table's name or id"), "{error}");
    }
    session.active_layer = Some(raster);
    let error = session.run("edit.addFeature", &json!({"table": null, "attributes": {}})).unwrap_err();
    assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::WrongLayerType), "null keeps the layer default: {error}");
    let table = session.project.add_table(rustgis_data::Dataset::new("table", rustgis_data::GeometryType::None, vec![]));
    session.run("edit.addFeature", &json!({"table": table, "attributes": {}})).unwrap();
}

#[test]
fn selection_condition_codes_distinguish_absence_from_wrong_type() {
    use rustgis_data::error::ErrorCode;
    let mut s = new_session(Project::default());
    for command in ["raster.info", "raster.rotation", "layer.noFill", "layer.restoreFill", "layer.defineProjection"] {
        for active in [None, Some(u32::MAX)] {
            s.active_layer = active;
            let error = s.run(command, &json!({})).unwrap_err();
            assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::NoActiveLayer), "{command}: {error}");
        }
        let error = s.run(command, &json!({"layer": "missing"})).unwrap_err();
        assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::LayerNotFound), "{error}");
    }
    let points =
        s.map_mut().add_layer(rustgis_map::Layer::new(0, rustgis_data::Dataset::new("points", rustgis_data::GeometryType::Point, vec![])));
    for command in ["raster.info", "raster.rotation", "layer.noFill"] {
        s.active_layer = Some(points);
        let active_error = s.run(command, &json!({})).unwrap_err();
        assert_eq!(
            ErrorCode::from_message(&active_error),
            if matches!(command, "raster.info" | "raster.rotation") { Some(ErrorCode::WrongLayerType) } else { None },
            "{active_error}"
        );
        s.active_layer = None;
        for layer in [json!("points"), json!(["points"])] {
            let error = s.run(command, &json!({"layer": layer})).unwrap_err();
            assert_eq!(error, active_error);
        }
    }
    s.run("layer.defineProjection", &json!({"layer": points, "crs": "EPSG:4326"})).unwrap();
    // A refused shape conversion resolves the target inside its preview before reporting
    // the editing condition. The preview uses its actual numeric layer-id representation.
    s.map_mut().editing.settings.enabled = false;
    let error = s.run("edit.applyShapeConversion", &json!({"preview": {"layer": u32::MAX}, "confirm": true})).unwrap_err();
    assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::LayerNotFound), "{error}");
    let polygons = s
        .map_mut()
        .add_layer(rustgis_map::Layer::new(0, rustgis_data::Dataset::new("polygons", rustgis_data::GeometryType::Polygon, vec![])));
    s.active_layer = None;
    s.run("layer.noFill", &json!({"layer": polygons})).unwrap();

    let mut s = with_raster();
    let raster = s.active_layer.unwrap();
    s.active_layer = None;
    s.run("raster.info", &json!({"layer": raster})).unwrap();
    for layer in [json!(raster), json!([raster])] {
        let error = s.run("layer.defineProjection", &json!({"layer": layer, "crs": "EPSG:4326"})).unwrap_err();
        assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::WrongLayerType), "{error}");
    }
    s.active_layer = Some(raster);
    let error = s.run("layer.defineProjection", &json!({"crs": "EPSG:4326"})).unwrap_err();
    assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::WrongLayerType), "{error}");
    s.map_mut().layer_mut(raster).unwrap().raster.as_mut().unwrap().data = None;
    let error = s.run("raster.info", &json!({"layer": raster})).unwrap_err();
    assert_eq!(ErrorCode::from_message(&error), None, "{error}");
    assert!(error.contains("couldn't be read"), "{error}");
}

#[test]
fn scalar_geometry_owner_ignores_array_raster_for_execution_and_undo() {
    for route in 0..3 {
        let mut s = with_raster();
        let raster = s.active_layer.unwrap();
        let points = s.map().layer_by_name("Cities").unwrap().id;
        s.active_layer = Some(points);
        s.run("edit.enable", &json!({"on":true})).unwrap();
        let params = json!({"layer":[raster],"field":"target_x","create":true,"property":"x","unit":"deg","scope":"all"});
        match route {
            0 => {
                s.run("edit.calculateGeometry", &params).unwrap();
            }
            1 => {
                s.run("script.run", &json!({"script":format!("edit.calculateGeometry {params}")})).unwrap();
            }
            _ => {
                s.run(
                    "task.new",
                    &json!({"name":"Geometry target","steps":[
                        {"title":"Calculate","command":"edit.calculateGeometry","params":params}
                    ]}),
                )
                .unwrap();
                s.run("task.run", &json!({"task":"Geometry target"})).unwrap();
            }
        }
        assert!(s.map().layer(points).unwrap().dataset.fields.iter().any(|f| f.name == "target_x"));
        assert!(!s.map().layer(raster).unwrap().dataset.fields.iter().any(|f| f.name == "target_x"));
        s.run("edit.undo", &json!({})).unwrap();
        assert!(!s.map().layer(points).unwrap().dataset.fields.iter().any(|f| f.name == "target_x"));
    }
}

#[test]
fn scalar_construction_owners_ignore_array_raster_and_undo() {
    for circle in [false, true] {
        for route in 0..3 {
            let mut s = with_raster();
            let raster = s.active_layer.unwrap();
            let polygon = s.map_mut().add_dataset(rustgis_data::Dataset::new("Construction", rustgis_data::GeometryType::Polygon, vec![]));
            s.active_layer = Some(polygon);
            s.run("edit.enable", &json!({"on":true})).unwrap();
            let (add, update, key, before, after) = if circle {
                (
                    "edit.addCircle",
                    "edit.updateCircle",
                    "circle",
                    json!({"center":[0,0],"radius":100}),
                    json!({"center":[0,0],"radius":112.5}),
                )
            } else {
                (
                    "edit.addBox",
                    "edit.updateBox",
                    "box",
                    json!({"center":[0,0],"width":100,"height":80,"angle":0}),
                    json!({"center":[0,0],"width":112.5,"height":80,"angle":0}),
                )
            };
            s.run(add, &json!({key:before})).unwrap();
            let original = s.map().layer(polygon).unwrap().dataset.features[0].clone();
            let undo = s.undo_depth();
            let params = json!({"layer":[raster],"row":0,key:after});
            match route {
                0 => {
                    s.run(update, &params).unwrap();
                }
                1 => {
                    s.run("script.run", &json!({"script":format!("{update} {params}")})).unwrap();
                }
                _ => {
                    s.run("task.new", &json!({"name":"Resize","steps":[{"title":"Resize","command":update,"params":params}]})).unwrap();
                    s.run("task.run", &json!({"task":"Resize"})).unwrap();
                }
            }
            if circle {
                assert_eq!(s.circle_spec(polygon, 0).unwrap().radius, 112.5);
            } else {
                assert_eq!(s.box_spec(polygon, 0).unwrap().width, 112.5);
            }
            assert_ne!(s.map().layer(polygon).unwrap().dataset.features[0].geometry, original.geometry);
            assert_eq!(s.map().layer(polygon).unwrap().dataset.features.len(), 1);
            assert_eq!(s.undo_depth(), undo + 1 + usize::from(route == 2));
            s.run("edit.undo", &json!({})).unwrap();
            assert_eq!(s.map().layer(polygon).unwrap().dataset.features[0], original);
        }
    }
}

#[test]
fn standalone_table_target_bypasses_active_stream_without_changing_task_refusal() {
    let path = grid_fgb("table-target-stream", 2);
    for route in 0..3 {
        let mut s = with_streamed(&path);
        s.run("layer.addDataText", &json!({"fileName":"sites.csv","text":"id,name\n1,original\n"})).unwrap();
        s.run("edit.enable", &json!({"on":true})).unwrap();
        s.active_layer = Some(s.map().layer_by_name("Streamed").unwrap().id);
        let before = s.project.tables[0].dataset.clone();
        let params = json!({"table":"sites","row":0,"field":"name","value":"changed"});
        let undo = s.undo_depth();
        let result = match route {
            0 => s.run("edit.setValue", &params),
            1 => s.run("script.run", &json!({"script":format!("edit.setValue {params}")})),
            _ => {
                s.run("task.new", &json!({"name":"Table edit","steps":[{"title":"Edit","command":"edit.setValue","params":params}]}))
                    .unwrap();
                s.run("task.run", &json!({"task":"Table edit"}))
            }
        };
        if route == 2 {
            let error = result.unwrap_err();
            assert!(error.contains("tasks cannot write standalone tables"), "{error}");
            assert_eq!(s.project.tables[0].dataset, before);
            assert_eq!(s.undo_depth(), undo + 1);
        } else {
            result.unwrap();
            assert_eq!(s.project.tables[0].value(0, 1).to_string(), "changed");
            s.run("edit.undo", &json!({})).unwrap();
            assert_eq!(s.project.tables[0].dataset, before);
        }
        assert!(s.map().layer_by_name("Streamed").unwrap().is_streamed());
    }
    let _ = std::fs::remove_file(path);
}

/// Getting Started's "Select and export a list": Asian countries selected, the cities that
/// intersect only those selected, a layer made from them, and that layer written as CSV.
#[test]
fn the_getting_started_select_and_export_walkthrough_gives_the_cities_in_the_selected_countries() {
    let mut s = world();
    // The folder goes even when an assertion fails.
    struct Folder(std::path::PathBuf);
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = Folder(std::env::temp_dir().join(format!("rustgis-walkthrough-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let rows = |s: &Session, layer: &str| s.map().layer_by_name(layer).unwrap().dataset.features.len();
    let selected = |s: &Session, layer: &str| s.map().layer_by_name(layer).unwrap().selection.len();
    s.run("select.byAttributes", &json!({"layer": "Countries", "where": "continent = 'Asia'"})).unwrap();
    let countries = selected(&s, "Countries");
    assert!(countries > 0 && countries < rows(&s, "Countries"), "{countries} countries");
    // Each selected country is in Asia.
    let world = s.map().layer_by_name("Countries").unwrap();
    let ci = world.dataset.field_index("continent").unwrap();
    assert!(world.selection.iter().all(|&row| world.dataset.value(row, ci).to_string() == "Asia"), "a selected country is not in Asia");
    s.run(
        "gp.run",
        &json!({"tool": "selectByLocation", "params": {"input": "Cities", "select": "Countries", "relationship": "Intersects", "mode": "new"}}),
    )
    .unwrap();
    let cities = selected(&s, "Cities");
    assert!(cities > 0 && cities < rows(&s, "Cities"), "{cities} cities selected, not every one");
    // The cities selected, by name, to compare with the layer made from them.
    let all = s.map().layer_by_name("Cities").unwrap();
    let ai = all.dataset.field_index("name").unwrap();
    let mut chosen: Vec<String> = all.selection.iter().map(|&row| all.dataset.value(row, ai).to_string()).collect();
    chosen.sort();
    let before: Vec<u32> = s.map().layers.iter().map(|l| l.id).collect();
    s.run("select.layerFromSelection", &json!({"layer": "Cities"})).unwrap();
    let new: Vec<String> = s.map().layers.iter().filter(|l| !before.contains(&l.id)).map(|l| l.name.clone()).collect();
    assert_eq!(new.len(), 1, "a layer was made: {new:?}");
    let made = new[0].clone();
    assert_eq!(rows(&s, &made), cities, "the new layer holds the selected cities");
    // They are the cities in Asia: Tokyo is among them and Paris is not.
    let layer = s.map().layer_by_name(&made).unwrap();
    let ni = layer.dataset.field_index("name").unwrap();
    let mut names: Vec<String> = (0..layer.dataset.features.len()).map(|i| layer.dataset.value(i, ni).to_string()).collect();
    names.sort();
    assert_eq!(names, chosen, "the new layer holds the cities that were selected, no others");
    assert!(names.iter().any(|n| n == "Tokyo"), "Tokyo is in Asia: {names:?}");
    assert!(!names.iter().any(|n| n == "Paris"), "Paris isn't in Asia");
    let path = dir.0.join("cities.csv");
    s.run("share.exportLayer", &json!({"layer": made, "path": path})).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(text.lines().count(), cities + 1, "a header and a row for each city");
}

/// Getting Started's "Edit a layer and save the result": editing on, a named point added to
/// Cities, a name changed, a city deleted, Undo bringing it back, and the saved project holding
/// the edits when it is opened again.
#[test]
fn the_getting_started_edit_and_save_walkthrough_keeps_the_edits_in_the_saved_project() {
    let mut s = world();
    // The folder goes even when an assertion fails.
    struct Folder(std::path::PathBuf);
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = Folder(std::env::temp_dir().join(format!("rustgis-edit-walkthrough-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let names = |s: &Session| -> Vec<String> {
        let layer = s.map().layer_by_name("Cities").unwrap();
        let i = layer.dataset.field_index("name").unwrap();
        (0..layer.dataset.features.len()).map(|row| layer.dataset.value(row, i).to_string()).collect()
    };
    let start = names(&s);
    assert!(start.iter().any(|n| n == "Paris") && start.iter().any(|n| n == "Tokyo"));
    // 1. Turn editing on. 2. Add a point with a name to Cities.
    s.run("edit.enable", &json!({"on": true})).unwrap();
    s.run("edit.addPoint", &json!({"layer": "Cities", "x": 14.3, "y": -41.2, "name": "Survey"})).unwrap();
    assert_eq!(names(&s).len(), start.len() + 1, "one point was added to Cities, not to a new layer");
    assert_eq!(names(&s).last().map(String::as_str), Some("Survey"));
    // 3. Change a name in the attribute table.
    let row = names(&s).iter().position(|n| n == "Paris").unwrap();
    s.run("edit.setValue", &json!({"layer": "Cities", "row": row, "field": "name", "value": "Paris (capital)"})).unwrap();
    // 4. Select a city and delete it.
    s.run("select.byAttributes", &json!({"layer": "Cities", "where": "name = 'Tokyo'"})).unwrap();
    s.run("edit.delete", &json!({})).unwrap();
    assert!(!names(&s).iter().any(|n| n == "Tokyo"), "Tokyo was deleted");
    // 5. Undo brings the deleted city back, and keeps the other two edits.
    s.run("edit.undo", &json!({})).unwrap();
    let undone = names(&s);
    assert!(undone.iter().any(|n| n == "Tokyo"), "Undo restored Tokyo");
    assert!(undone.iter().any(|n| n == "Survey") && undone.iter().any(|n| n == "Paris (capital)"));
    // 6. Delete it again and save the project.
    s.run("select.byAttributes", &json!({"layer": "Cities", "where": "name = 'Tokyo'"})).unwrap();
    s.run("edit.delete", &json!({})).unwrap();
    let path = dir.0.join("atlas.rgis");
    s.run("project.saveAs", &json!({"path": path})).unwrap();
    let mut reopened = new_session(Project::default());
    reopened.run("project.open", &json!({"path": path})).unwrap();
    let saved = names(&reopened);
    assert_eq!(saved.len(), start.len(), "one point added, one city deleted");
    assert!(saved.iter().any(|n| n == "Survey"), "the added point is in the saved project");
    assert!(saved.iter().any(|n| n == "Paris (capital)") && !saved.iter().any(|n| n == "Paris"), "the changed name is saved");
    assert!(!saved.iter().any(|n| n == "Tokyo"), "the deleted city is gone from the saved project");
}
