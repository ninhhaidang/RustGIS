//! Convert To Annotation keeps a callout's line back to its feature (#4558).

use super::*;

/// Every placed label of the layer in the command's view, by text, with the callout line the map
/// draws for it (from the feature to the text) when it has one.
fn placed(s: &Session, layer: &str) -> Vec<(String, Option<[f32; 4]>)> {
    let mut map = s.map().detached();
    let id = map.layer_by_name(layer).unwrap().id;
    map.layer_mut(id).unwrap().labels.enabled = true;
    let (width, height) = s.view_size;
    let view = rustgis_render::View { width, height, pixels_per_point: 1.0, camera: map.camera, sky: false };
    let frame = rustgis_render::render_offscreen(&mut map, &view).expect("a frame");
    frame
        .keyed_labels()
        .filter(|(k, _)| k.0 == id)
        .map(|(_, l)| {
            // The line as drawn (`collide.callout`), not the one a drag would preview.
            let line = l.collide.callout.map(|[x0, y0, x1, y1]| [l.x + x0, l.y + y0, l.x + x1, l.y + y1]);
            (l.text.clone(), line)
        })
        .collect()
}

/// The lines the map draws, by text.
fn lines(s: &Session, layer: &str) -> Vec<(String, [f32; 4])> {
    placed(s, layer).into_iter().filter_map(|(t, line)| Some((t, line?))).collect()
}

/// A world whose city labels are crowded enough that callouts move some.
fn crowded() -> Session {
    let mut s = world();
    s.run("labels.placement", &json!({"layer": "Cities", "callout": 60, "clearance": 10, "otherPositions": false})).unwrap();
    s
}

/// The lines long enough to be sure of: one a point or so long is drawn or not by a hair of text
/// width or rounding, so a platform's fonts can tip it (#4558, seen on CI).
fn firm(lines: &[(String, [f32; 4])]) -> Vec<&(String, [f32; 4])> {
    lines.iter().filter(|(_, [x0, y0, x1, y1])| (x1 - x0).hypot(y1 - y0) >= 3.0).collect()
}

fn near(a: [f32; 2], b: [f32; 2]) -> bool {
    (a[0] - b[0]).abs() < 1.0 && (a[1] - b[1]).abs() < 1.0
}

#[test]
fn a_label_a_callout_moved_converts_with_its_line_back_to_its_feature() {
    let mut s = crowded();
    let before = lines(&s, "Cities");
    assert!(!before.is_empty(), "the sample view leaves some city labels moved by a callout");
    let mark = s.notice_mark();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    // Said with the count of labels a callout moved, the few whose text covers their point drawing no line.
    let said = s
        .notices_since(mark)
        .iter()
        .map(|n| n.text.clone())
        .find(|t| t.contains("with a line to their feature keep"))
        .expect("the callouts kept are said");
    let n: usize = said.split(": ").nth(1).and_then(|t| t.split(' ').next()).and_then(|n| n.parse().ok()).expect("a count");
    let ds = &s.map().layer_by_name("Cities Annotation").unwrap().dataset;
    let from = ds.field_index("FROM_X").unwrap();
    let held = (0..ds.features.len()).filter(|row| !ds.value(*row, from).is_null()).count();
    assert_eq!(n, held, "{said}");
    assert_eq!(held, before.len(), "a point is kept for each line the map draws, and for no other label");
    let text = ds.field_index("TEXT").unwrap();
    let names: Vec<String> = (0..ds.features.len()).map(|row| ds.value(row, text).to_string()).collect();
    assert!(before.iter().all(|(t, _)| names.iter().filter(|n| *n == t).count() == 1), "a text is shared by two labels");
    let after = lines(&s, "Cities Annotation");
    assert!(!firm(&before).is_empty(), "some line is long enough to check");
    let kept = placed(&s, "Cities Annotation");
    let mut compared = 0;
    for (text, [fx, fy, ..]) in firm(&before) {
        // (The annotation's own labels crowd each other, so a font's widths can leave one out whole.)
        if !kept.iter().any(|(t, _)| t == text) {
            continue;
        }
        compared += 1;
        let got = after.iter().find(|(t, _)| t == text).unwrap_or_else(|| panic!("{text}: its annotation draws no line"));
        assert!(near([got.1[0], got.1[1]], [*fx, *fy]), "{text}: the line starts at {:?}, not its feature {:?}", &got.1[..2], [fx, fy]);
    }
    assert!(compared > 0, "the annotation places some labels whose lines are checked");
    // (The annotation keeps its class's callouts, so where its own labels crowd each other it may
    // move more of them and draw their lines: only the lines the layer drew are compared.)
}

#[test]
fn without_callouts_the_annotation_has_no_line_fields() {
    let mut s = world();
    let mark = s.notice_mark();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    let layer = s.map().layer_by_name("Cities Annotation").unwrap();
    assert!(layer.dataset.field_index("FROM_X").is_none() && layer.labels.default.callout_from.is_none());
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("callout")));
}

/// A class that repels (#4528) without callouts draws lines the annotation has no setting to draw:
/// they are dropped, and said.
#[test]
fn the_lines_of_labels_moved_apart_are_said_to_be_dropped() {
    let mut s = world();
    let repel = json!({"layer": "Cities", "repel": {"maxOverlaps": null}, "clearance": 10, "otherPositions": false});
    s.run("labels.placement", &repel).unwrap();
    let before = lines(&s, "Cities");
    assert!(!before.is_empty(), "the sample view leaves some city labels moved apart, with a line");
    let mark = s.notice_mark();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    assert!(lines(&s, "Cities Annotation").is_empty(), "the annotation draws none");
    let said: Vec<_> =
        s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedCalloutLine)).cloned().collect();
    let expected = format!("Cities Annotation: {} line(s) to labels moved apart (repel) weren't kept", before.len());
    assert!(said.len() == 1 && said[0].text.starts_with(&expected), "{expected}: {:?}", said.iter().map(|n| &n.text).collect::<Vec<_>>());
}

/// The same class with callouts on keeps its lines, so nothing is said to be dropped.
#[test]
fn a_class_that_repels_with_callouts_on_converts_without_a_dropped_line() {
    let mut s = crowded();
    s.run("labels.placement", &json!({"layer": "Cities", "repel": {"maxOverlaps": null}})).unwrap();
    let before = lines(&s, "Cities");
    assert!(!before.is_empty(), "the map draws lines for some city labels");
    let mark = s.notice_mark();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    let ds = &s.map().layer_by_name("Cities Annotation").unwrap().dataset;
    let from = ds.field_index("FROM_X").unwrap();
    let held = (0..ds.features.len()).filter(|row| !ds.value(*row, from).is_null()).count();
    assert_eq!(held, before.len(), "a point is kept for each line the map draws");
    let said = s.notices_since(mark);
    let lost: Vec<_> =
        said.iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedCalloutLine)).map(|n| &n.text).collect();
    assert!(lost.is_empty(), "{lost:?}");
}

#[test]
fn a_label_moved_by_hand_keeps_its_line_too() {
    let mut s = crowded();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    // Every label moved by hand, a little way from its city.
    let rows: Vec<(u64, [f64; 2])> = {
        let l = s.map().layer(id).unwrap();
        l.dataset.features.rows().filter_map(|f| f.geometry().and_then(|g| g.label_point()).map(|c| (f.id(), [c.x, c.y]))).collect()
    };
    for (fid, p) in rows {
        s.map_mut().layer_mut(id).unwrap().labels.default.move_label(fid, Some([p[0] + 1.5, p[1] + 1.5]));
    }
    let before = lines(&s, "Cities");
    assert!(!before.is_empty(), "the map draws lines for labels moved by hand");
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    let after = lines(&s, "Cities Annotation");
    assert!(!firm(&before).is_empty(), "some line is long enough to check");
    let kept = placed(&s, "Cities Annotation");
    let mut compared = 0;
    for (text, [fx, fy, ..]) in firm(&before) {
        // (The annotation's own labels crowd each other, so a font's widths can leave one out whole.)
        if !kept.iter().any(|(t, _)| t == text) {
            continue;
        }
        compared += 1;
        let got = after.iter().find(|(t, _)| t == text).unwrap_or_else(|| panic!("{text}: its annotation draws no line"));
        assert!(near([got.1[0], got.1[1]], [*fx, *fy]), "{text}: the line starts at {:?}, not its feature {:?}", &got.1[..2], [fx, fy]);
    }
    assert!(compared > 0, "the annotation places some labels whose lines are checked");
}

#[test]
fn the_setting_is_read_leniently() {
    let class = serde_json::to_value(&world().map().layers[0].labels.default).unwrap();
    let read = |v: serde_json::Value| {
        let mut c = class.clone();
        c["callout_from"] = v;
        serde_json::from_value::<rustgis_map::LabelClass>(c).unwrap().callout_from
    };
    assert_eq!(read(json!(["X", "Y"])), Some(["X".to_owned(), "Y".to_owned()]));
    assert_eq!(read(json!(["X", " "])), None);
    assert_eq!(read(json!(["X"])), None);
    assert_eq!(read(json!(7)), None);
}

#[test]
fn the_fixture_reads_back_and_a_conversion_saves_with_its_capability() {
    isolate_plugins();
    let fixture = Session::new(Project::from_json(include_str!("../../../../schema/fixtures/label_callout_from.rgis")).unwrap());
    assert!(!fixture.notices.iter().any(|n| n.text.contains("callout")), "{:?}", fixture.notices);
    let kept = fixture.map().layer_by_name("picos").unwrap().labels.default.callout_from.clone();
    assert_eq!(kept, Some(["FROM_X".to_owned(), "FROM_Y".to_owned()]));
    let mut s = crowded();
    let requires = |s: &Session| serde_json::to_value(&s.project).unwrap()["requires"].to_string();
    assert!(!requires(&s).contains("label-callout-from"));
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    assert!(requires(&s).contains("label-callout-from"), "{}", requires(&s));
}

#[test]
fn symbology_with_a_line_from_fields_is_not_pasted_where_they_are_missing() {
    let mut s = crowded();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    // Another annotation with a TEXT field (as the copied class reads) but no FROM_X and FROM_Y.
    s.run("labels.convert", &json!({"layer": "Countries"})).unwrap();
    let target = s.map().layer_by_name("Countries Annotation").unwrap();
    assert!(target.dataset.field_index("TEXT").is_some() && target.dataset.field_index("FROM_X").is_none());
    s.run("layer.copySymbology", &json!({"layer": "Cities Annotation"})).unwrap();
    let refused = s.run("layer.pasteSymbology", &json!({"layer": "Countries Annotation"})).unwrap_err();
    assert!(refused.contains("Countries Annotation") && refused.contains("FROM_X"), "{refused}");
    assert!(s.map().layer_by_name("Countries Annotation").unwrap().labels.default.callout_from.is_none());
}

#[test]
fn a_damaged_line_setting_is_said_on_opening_and_a_clean_one_is_not() {
    let said = |v: &serde_json::Value| {
        let s = Session::new(Project::from_json(&v.to_string()).unwrap());
        s.notices.iter().filter(|n| n.text.contains("callout line setting")).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    let clean: serde_json::Value = serde_json::to_value(&world().project).unwrap();
    let mut fine = clean.clone();
    fine["maps"][0]["layers"][0]["labels"]["callout_from"] = json!(["a", "b"]);
    assert!(said(&clean).is_empty() && said(&fine).is_empty());
    let mut damaged = clean.clone();
    damaged["maps"][0]["layers"][0]["labels"]["callout_from"] = json!(["a"]);
    damaged["maps"][0]["layers"][1]["labels"]["callout_from"] = json!(7);
    let notes = said(&damaged);
    assert!(notes.len() == 1 && notes[0].contains("2 callout line setting(s)"), "{notes:?}");
    let s = Session::new(Project::from_json(&damaged.to_string()).unwrap());
    assert!(s.notices.iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedCalloutLine)), "a coded loss, for --strict");
}

/// A saved setting whose fields the layer doesn't have, or has but not as numbers, is kept and
/// said once on opening; one that reads is not (#4558).
#[test]
fn a_saved_line_setting_the_layer_cannot_read_is_kept_and_said_on_opening() {
    let clean: serde_json::Value = serde_json::to_value(&world().project).unwrap();
    let fields = &clean["maps"][0]["layers"][0]["dataset"]["fields"];
    let named = |ty: &str| {
        fields.as_array().unwrap().iter().find(|f| f["ty"].as_str().is_some_and(|t| t.eq_ignore_ascii_case(ty))).map(|f| f["name"].clone())
    };
    let (number, text) = (named("double").or_else(|| named("integer")).expect("a number field"), named("text").expect("a text field"));
    let said_with = |setting: serde_json::Value, labels_on: bool| {
        let mut v = clean.clone();
        v["maps"][0]["layers"][0]["labels"]["callout_from"] = setting;
        v["maps"][0]["layers"][0]["labels"]["enabled"] = json!(labels_on);
        v["maps"][0]["layers"][0]["labels"]["callout"] = json!(60.0);
        let s = Session::new(Project::from_json(&v.to_string()).unwrap());
        let kept = s.map().layers[0].labels.default.callout_from.is_some();
        let notes: Vec<String> = s
            .notices
            .iter()
            .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedCalloutLine))
            .map(|n| n.text.clone())
            .collect();
        (kept, notes)
    };
    let said = |setting: serde_json::Value| said_with(setting, true);
    assert_eq!(said(json!([number, number])), (true, vec![]));
    // Labels that are off draw nothing, so there is no line to lose and nothing is said.
    assert_eq!(said_with(json!(["no_x", "no_y"]), false), (true, vec![]));
    for bad in [json!(["no_x", "no_y"]), json!([number, "no_y"]), json!([text, number])] {
        let (kept, notes) = said(bad.clone());
        assert!(kept, "{bad}: kept, the fields may be back by the next open");
        assert!(notes.len() == 1 && notes[0].contains("drawn without a line until the fields return"), "{bad}: {notes:?}");
        assert!(notes[0].contains("give as numbers") && !notes[0].contains("doesn't have"), "{bad}: {notes:?}");
    }
}

/// FROM_X and FROM_Y by text, from converting the crowded world (after setting `by`, if any).
fn from_points(by: Option<serde_json::Value>) -> Vec<(String, f64, f64)> {
    let mut s = crowded();
    if let Some(by) = by {
        s.run("labels.by", &by).unwrap();
    }
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    let ds = &s.map().layer_by_name("Cities Annotation").unwrap().dataset;
    let (t, x, y) = (ds.field_index("TEXT").unwrap(), ds.field_index("FROM_X").unwrap(), ds.field_index("FROM_Y").unwrap());
    let mut v: Vec<_> = (0..ds.features.len())
        .filter(|&r| !ds.value(r, x).is_null())
        .map(|r| (ds.value(r, t).to_string(), ds.value(r, x).as_f64().unwrap(), ds.value(r, y).as_f64().unwrap()))
        .collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

#[test]
fn a_size_or_angle_expression_leaves_the_kept_points_in_their_columns() {
    let plain = from_points(None);
    assert!(!plain.is_empty());
    // SIZE and ANGLE columns sit beside FROM_X/FROM_Y; the points must not shift into them.
    // The angle changes which labels a callout moves, so compare the texts both converted.
    let turned = from_points(Some(json!({"layer": "Cities", "angle": "30"})));
    let both: Vec<_> = turned.iter().filter(|t| plain.iter().any(|p| p.0 == t.0)).collect();
    assert!(both.len() > 3, "some labels are moved by a callout in both");
    for t in both {
        assert!(plain.contains(t), "{}: its kept point moved into another column ({}, {})", t.0, t.1, t.2);
    }
}

fn dropped_line_notice(s: &Session, mark: u64) -> bool {
    s.notices_since(mark).iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedCalloutLine))
}

fn keeps_lines(s: &Session, layer: &str) -> bool {
    s.map().layer_by_name(layer).unwrap().labels.default.callout_from.is_some()
}

#[test]
fn deleting_a_line_field_drops_the_setting_and_says_so_and_another_field_does_not() {
    let mut s = crowded();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    assert!(keeps_lines(&s, "Cities Annotation"));
    let mark = s.notice_mark();
    s.run("edit.addField", &json!({"layer": "Cities Annotation", "name": "spare", "type": "text"})).unwrap();
    s.run("edit.deleteField", &json!({"layer": "Cities Annotation", "field": "spare"})).unwrap();
    assert!(keeps_lines(&s, "Cities Annotation") && !dropped_line_notice(&s, mark));
    s.run("edit.deleteField", &json!({"layer": "Cities Annotation", "field": "FROM_X"})).unwrap();
    assert!(!keeps_lines(&s, "Cities Annotation"), "the setting names a field that is gone");
    assert!(dropped_line_notice(&s, mark));
}

#[test]
fn a_style_with_line_fields_applied_to_a_layer_without_them_drops_the_setting_and_says_so() {
    let mut s = crowded();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    let ann = s.map().layer_by_name("Cities Annotation").unwrap();
    let style = crate::project::StyleItem {
        name: "lines".into(),
        geometry: ann.geometry_type(),
        renderer: ann.renderer.clone(),
        labels: ann.labels.clone(),
        transparency: ann.transparency,
        levels_unread: 0,
        stroke_repairs: Default::default(),
    };
    s.project.styles.push(style);
    // Onto the annotation itself, which has the fields: kept, and nothing said.
    let mark = s.notice_mark();
    s.run("style.apply", &json!({"layer": "Cities Annotation", "name": "lines"})).unwrap();
    assert!(keeps_lines(&s, "Cities Annotation") && !dropped_line_notice(&s, mark));
    // Onto the cities, which have not.
    let mark = s.notice_mark();
    s.run("style.apply", &json!({"layer": "Cities", "name": "lines"})).unwrap();
    assert!(!keeps_lines(&s, "Cities"), "the cities have no FROM_X to start a line at");
    assert!(dropped_line_notice(&s, mark));
}

/// The map draws a line only from two numeric fields, as the notices say: FROM_X read as text
/// draws none, whatever its values hold (#4558).
#[test]
fn a_line_field_that_is_not_numeric_draws_no_line() {
    let mut s = crowded();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    let id = s.map().layer_by_name("Cities Annotation").unwrap().id;
    let drawn = |s: &Session| lines(s, "Cities Annotation").len();
    let with = drawn(&s);
    let x = s.map().layer(id).unwrap().dataset.field_index("FROM_X").unwrap();
    s.map_mut().layer_mut(id).unwrap().dataset.fields[x].ty = rustgis_data::FieldType::Text;
    let as_text = drawn(&s);
    s.map_mut().layer_mut(id).unwrap().labels.default.callout_from = None;
    let without = drawn(&s);
    assert_eq!(as_text, without, "a text FROM_X draws as no setting does");
    assert!(with > without, "the numeric fields do draw lines ({with} against {without})");
}

/// Symbology copied from an annotation whose labels are off is checked like any other: the
/// target lacks the line fields, so the setting is dropped and said (#4558).
#[test]
fn pasted_symbology_with_labels_off_does_not_carry_a_line_setting_to_a_layer_without_its_fields() {
    let mut s = crowded();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    s.run("labels.convert", &json!({"layer": "Countries"})).unwrap();
    let from = s.map().layer_by_name("Cities Annotation").unwrap().id;
    s.map_mut().layer_mut(from).unwrap().labels.enabled = false;
    s.run("layer.copySymbology", &json!({"layer": "Cities Annotation"})).unwrap();
    let mark = s.notice_mark();
    let pasted = s.run("layer.pasteSymbology", &json!({"layer": "Countries Annotation"}));
    assert!(pasted.is_ok(), "{pasted:?}");
    assert!(!keeps_lines(&s, "Countries Annotation"), "the target has no FROM_X to start a line at");
    assert!(dropped_line_notice(&s, mark));
}

/// A layer file whose callout line setting its layer can't read says so as it is added, once:
/// another layer file added later, and the layers already in the project, say nothing (#4558).
#[test]
fn a_layer_file_with_an_unread_line_setting_says_so_once_and_a_later_one_does_not() {
    let mut s = world();
    let coded = |s: &Session, mark: u64| {
        s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedCalloutLine)).count()
    };
    let mut layer = s.map().layers[0].clone();
    layer.labels.enabled = true;
    layer.labels.default.callout_from = Some(["no_x".into(), "no_y".into()]);
    layer.labels.default.callout = Some(60.0);
    let mark = s.notice_mark();
    s.run("layer.addLayerFile", &json!({"text": serde_json::to_string(&layer).unwrap()})).unwrap();
    assert_eq!(coded(&s, mark), 1, "said as it is added");
    layer.labels.default.callout_from = None;
    let mark = s.notice_mark();
    s.run("layer.addLayerFile", &json!({"text": serde_json::to_string(&layer).unwrap()})).unwrap();
    assert_eq!(coded(&s, mark), 0, "a later, clean one says nothing about the first");
}

/// A class with callouts off draws no line, so its line fields are no reason to refuse a paste;
/// the setting still names fields the target doesn't have, so it is dropped and said, as saved
/// data (#4558).
#[test]
fn a_class_with_callouts_off_needs_no_line_fields_but_a_dropped_setting_is_said() {
    let mut s = crowded();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    s.run("labels.convert", &json!({"layer": "Countries"})).unwrap();
    let from = s.map().layer_by_name("Cities Annotation").unwrap().id;
    s.map_mut().layer_mut(from).unwrap().labels.default.callout = None;
    s.run("layer.copySymbology", &json!({"layer": "Cities Annotation"})).unwrap();
    let mark = s.notice_mark();
    let pasted = s.run("layer.pasteSymbology", &json!({"layer": "Countries Annotation"}));
    assert!(pasted.is_ok(), "{pasted:?}");
    assert!(!keeps_lines(&s, "Countries Annotation"), "the target has no FROM_X to start a line at");
    assert!(dropped_line_notice(&s, mark), "a saved setting was cleared, so it is said");
    let target = s.map().layer_by_name("Countries Annotation").unwrap();
    assert!(!target.labels.default.callout_line_unread(&target.dataset));
}

/// A style put on a layer with no fields and no reader to give them (one with only geometry,
/// whatever file it was recorded as coming from) can't have its line setting read: dropped, and
/// said (#4558).
#[test]
fn a_style_put_on_a_layer_with_no_fields_and_no_reader_drops_its_line_setting_and_says_so() {
    let mut s = crowded();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    let ann = s.map().layer_by_name("Cities Annotation").unwrap();
    let style = crate::project::StyleItem {
        name: "lines".into(),
        geometry: ann.geometry_type(),
        renderer: ann.renderer.clone(),
        labels: ann.labels.clone(),
        transparency: ann.transparency,
        levels_unread: 0,
        stroke_repairs: Default::default(),
    };
    s.project.styles.push(style);
    for (i, provenance) in [None, Some("recorded.geojson".to_string())].into_iter().enumerate() {
        let name = format!("Bare{i}");
        let mut bare = rustgis_data::Dataset::new(&name, rustgis_data::GeometryType::Point, vec![]);
        bare.source = provenance.clone();
        s.map_mut().add_dataset(bare);
        let mark = s.notice_mark();
        s.run("style.apply", &json!({"layer": name, "name": "lines"})).unwrap();
        assert!(!keeps_lines(&s, &name) && dropped_line_notice(&s, mark), "{provenance:?}");
    }
}

/// Opening says a kept line setting a layer with no fields can't read; a file it was recorded as
/// coming from is no reader that will give them (#4558).
#[test]
fn opening_a_layer_with_no_fields_says_its_line_setting_whatever_file_it_was_recorded_from() {
    let mut s = crowded();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    let mut layer = s.map().layer_by_name("Cities Annotation").unwrap().clone();
    layer.dataset = rustgis_data::Dataset::new("Bare", rustgis_data::GeometryType::Point, vec![]);
    layer.labels.enabled = true;
    let said = |l: &rustgis_map::Layer| {
        crate::project::label_losses::effect_notices(std::iter::once(l))
            .iter()
            .any(|(code, _)| *code == rustgis_data::loss::LossCode::DroppedCalloutLine)
    };
    assert!(said(&layer), "no fields and none coming: the setting can't be read");
    layer.dataset.source = Some("recorded.geojson".into());
    assert!(said(&layer), "a recorded file is no reader: its fields never come");
}

/// Deleting a field Default labels with, which also starts its line, says the line setting is
/// gone: Default starts again, which clears it (#4558).
#[test]
fn deleting_the_field_default_labels_with_and_starts_its_line_at_says_the_line_is_gone() {
    let mut s = crowded();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    let id = s.map().layer_by_name("Cities Annotation").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().labels.default.field = "FROM_X".into();
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Cities Annotation", "field": "FROM_X"})).unwrap();
    assert!(dropped_line_notice(&s, mark));
}

/// A class with callouts off draws no line, so the annotation gives it no line setting; a class
/// with them on keeps its own (#4558).
#[test]
fn a_class_with_callouts_off_gets_no_line_setting_in_the_annotation() {
    let mut s = crowded();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let mut quiet = s.map().layer_by_name("Cities").unwrap().labels.default.clone();
    (quiet.name, quiet.callout) = ("Quiet".into(), None);
    s.map_mut().layer_mut(id).unwrap().labels.classes.push(quiet);
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    let ann = &s.map().layer_by_name("Cities Annotation").unwrap().labels;
    assert!(ann.default.callout_from.is_some(), "the class with callouts on keeps its line setting");
    assert!(
        ann.classes.iter().all(|c| c.callout.is_some() || c.callout_from.is_none()),
        "{:?}",
        ann.classes.iter().map(|c| (&c.name, c.callout, &c.callout_from)).collect::<Vec<_>>()
    );
}

/// Deleting a line field says the classes it hurt in a bounded list, however many there are and
/// however long their names (#4558).
#[test]
fn deleting_a_line_field_names_a_bounded_list_of_classes() {
    let mut s = crowded();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    let id = s.map().layer_by_name("Cities Annotation").unwrap().id;
    let default = s.map().layer_by_name("Cities Annotation").unwrap().labels.default.clone();
    for i in 0..30 {
        let mut c = default.clone();
        // The first reads as the start of a body to the redactor, which would cut the notice there.
        c.name = if i == 0 { "<Null>".into() } else { format!("{i:02}{}", "x".repeat(300)) };
        s.map_mut().layer_mut(id).unwrap().labels.classes.push(c);
    }
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Cities Annotation", "field": "FROM_X"})).unwrap();
    let said: Vec<_> =
        s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedCalloutLine)).collect();
    assert_eq!(said.len(), 1);
    assert!(said[0].text.contains("\u{2039}Null\u{203a}"), "{}", said[0].text);
    assert!(said[0].text.contains("and ") && said[0].text.contains(" more"), "{}", said[0].text);
    assert!(said[0].text.chars().count() < 700, "{}", said[0].text.chars().count());
}

/// Deleting the field Default labels with starts Default again, which clears its line setting
/// though the line's own fields are still there: said, as a lost line (#4558).
#[test]
fn deleting_the_text_field_default_labels_with_says_its_line_setting_went_with_the_restart() {
    let mut s = crowded();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    assert!(keeps_lines(&s, "Cities Annotation"));
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Cities Annotation", "field": "TEXT"})).unwrap();
    assert!(!keeps_lines(&s, "Cities Annotation"));
    assert!(dropped_line_notice(&s, mark), "the restart cleared the line setting: it is said");
}

/// The restart clears Default's line setting whether or not its callouts are on: it is saved data,
/// so it is said either way (#4558).
#[test]
fn deleting_the_text_field_default_labels_with_says_its_line_setting_went_even_with_callouts_off() {
    let mut s = crowded();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    let id = s.map().layer_by_name("Cities Annotation").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().labels.default.callout = None;
    assert!(keeps_lines(&s, "Cities Annotation"));
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Cities Annotation", "field": "TEXT"})).unwrap();
    assert!(!keeps_lines(&s, "Cities Annotation"));
    assert!(dropped_line_notice(&s, mark), "the restart cleared the saved setting: it is said");
}

/// A class whose line started at the deleted field and Default's restart are one kind of loss:
/// one notice names them both, not two (#4558).
#[test]
fn deleting_a_field_that_two_causes_lose_lines_for_says_it_in_one_notice() {
    let mut s = crowded();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    let id = s.map().layer_by_name("Cities Annotation").unwrap().id;
    let mut other = s.map().layer_by_name("Cities Annotation").unwrap().labels.default.clone();
    (other.name, other.callout_from) = ("Other".into(), Some(["TEXT".into(), "FROM_Y".into()]));
    s.map_mut().layer_mut(id).unwrap().labels.classes.push(other);
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Cities Annotation", "field": "TEXT"})).unwrap();
    let said: Vec<_> = s
        .notices_since(mark)
        .iter()
        .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedCalloutLine))
        .map(|n| n.text.clone())
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("Other"), "{said:?}");
}
