//! How a label's callout line meets its name (#4825): what `labels.placement`'s `lineStyle` sets,
//! how a project keeps it, and what Convert To Annotation makes of the line.

use super::*;
use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};
use rustgis_map::symbology::CalloutStyle;

/// The placed labels of a layer as the map draws them, by text: where the line, the underline and
/// the dot are.
type Drawn = std::collections::BTreeMap<String, (Option<[f32; 4]>, Option<[f32; 4]>, bool)>;

fn drawn(s: &Session, layer: &str) -> Drawn {
    let mut map = s.map().detached();
    let id = map.layer_by_name(layer).unwrap().id;
    let (width, height) = s.view_size;
    let view = rustgis_render::View { width, height, pixels_per_point: 1.0, camera: map.camera, sky: false };
    let frame = rustgis_render::render_offscreen(&mut map, &view).expect("a frame");
    let on_map = |l: &rustgis_render::PlacedLabel, line: Option<[f32; 4]>| line.map(|[a, b, c, d]| [l.x + a, l.y + b, l.x + c, l.y + d]);
    let labels = frame.keyed_labels().filter(|(k, _)| k.0 == id);
    let of = |l: &rustgis_render::PlacedLabel| (on_map(l, l.collide.callout), on_map(l, l.collide.underline), l.collide.callout_dot);
    labels.map(|(_, l)| (l.text.clone(), of(l))).collect()
}

fn style(s: &Session, layer: &str) -> CalloutStyle {
    s.map().layer_by_name(layer).unwrap().labels.default.line_style
}

fn place(s: &mut Session, params: serde_json::Value) -> Result<(), String> {
    s.run("labels.placement", &params).map(|_| ())
}

/// A map of small square polygons, named and crowded, moved apart with their lines underlined.
fn crowded() -> Session {
    let mut d = Dataset::new("ponds", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    for i in 0..12u8 {
        let (x, y) = (f64::from(i % 4) * 0.013, f64::from(i / 4) * 0.012);
        let ring = [(-0.004, -0.004), (0.004, -0.004), (0.004, 0.004), (-0.004, 0.004), (-0.004, -0.004)];
        let ring = ring.map(|(dx, dy)| Coord::new(x + dx, y + dy)).to_vec();
        d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Cell::Text(format!("Lagoa {i}"))]);
    }
    let mut s = Session::new(Project::new("Ponds"));
    let id = s.map_mut().add_dataset(d);
    s.view_size = (800.0, 600.0);
    let center = rustgis_geom::lonlat_to_merc(Coord::new(0.02, 0.012));
    s.map_mut().camera = rustgis_map::Camera::new(center, 100.0);
    s.map_mut().layer_mut(id).unwrap().labels.enabled = true;
    place(&mut s, json!({"layer": "ponds", "repel": {"maxOverlaps": null}, "lineStyle": "underline"})).unwrap();
    s
}

#[test]
fn line_style_is_set_undone_and_refused() {
    let mut s = world();
    place(&mut s, json!({"layer": "Cities", "callout": 60, "lineStyle": "underline"})).unwrap();
    assert_eq!(style(&s, "Cities"), CalloutStyle::Underline);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(style(&s, "Cities"), CalloutStyle::Simple, "undoes");
    for simple in [json!("simple"), json!(null)] {
        place(&mut s, json!({"layer": "Cities", "callout": 60, "lineStyle": "underline"})).unwrap();
        place(&mut s, json!({"layer": "Cities", "lineStyle": simple})).unwrap();
        assert_eq!(style(&s, "Cities"), CalloutStyle::Simple, "{simple}");
    }
    for bad in [json!("dotted"), json!(true)] {
        let e = place(&mut s, json!({"layer": "Cities", "lineStyle": bad})).unwrap_err();
        assert_eq!(e, "lineStyle must be \"simple\" or \"underline\"", "{bad}");
    }
    // Kept for later where no line is drawn, and said.
    let mark = s.notice_mark();
    place(&mut s, json!({"layer": "Cities", "callout": false, "lineStyle": "underline"})).unwrap();
    assert_eq!(style(&s, "Cities"), CalloutStyle::Underline);
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert_eq!(said, ["Cities: lineStyle kept, but it does nothing while callout and repel are both off"]);
}

#[test]
fn line_style_is_saved_only_when_set_and_says_what_does_not_read() {
    let mut s = world();
    let plain = serde_json::to_value(&s.project).unwrap();
    assert!(plain.get("requires").is_none() && !plain.to_string().contains("line_style"), "the default isn't written");
    place(&mut s, json!({"layer": "Cities", "callout": 60, "lineStyle": "underline"})).unwrap();
    let saved = serde_json::to_string(&s.project).unwrap();
    assert_eq!(serde_json::to_value(&s.project).unwrap()["requires"], json!(["label-callout-line"]));
    let read = Session::new(Project::from_json(&saved).unwrap());
    assert_eq!(style(&read, "Cities"), CalloutStyle::Underline);
    let kept = "\"line_style\":\"underline\"";
    assert_eq!(saved.matches(kept).count(), 1);
    let mut read = Project::from_json(&saved.replace(kept, "\"line_style\":\"dotted\",\"callout_dot\":7")).unwrap();
    let class = &read.maps[0].layers.iter().find(|l| l.name == "Cities").unwrap().labels.default;
    assert_eq!((class.line_style, class.callout_dot), (CalloutStyle::Simple, false));
    let notices = read.take_read_notices(&crate::project::ALL_PARTS);
    let says = "2 setting(s) of how a label's callout line is drawn that didn't read";
    assert_eq!(notices.iter().filter(|n| n.text.english().contains(says) && n.loss.is_some()).count(), 1, "{notices:?}");
    // The fixture reads back as saved, saying nothing.
    let mut fixture = Project::from_json(include_str!("../../../../schema/fixtures/label_callout_line.rgis")).unwrap();
    let class = &fixture.maps[0].layers[0].labels.default;
    assert_eq!((class.line_style, class.callout_dot), (CalloutStyle::Underline, true));
    assert!(fixture.take_read_notices(&crate::project::ALL_PARTS).is_empty());
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["label-callout-from", "label-callout-line"]));
}

/// Add Style says what of these doesn't read in a style file, once, and nothing of those that do.
#[test]
fn a_style_file_says_the_line_settings_that_do_not_read() {
    let mut s = world();
    s.run("style.new", &json!({"layer": "Cities", "name": "Towns"})).unwrap();
    let style = serde_json::to_value(&s.project.styles[0]).unwrap();
    let dropped = "2 setting(s) of how a label's callout line is drawn that didn't read, or had no line to go with, set to the usual ones while opening the style file";
    for (line, dot, want) in [(json!("dotted"), json!(7), 1), (json!("underline"), json!(false), 0)] {
        let mut file = style.clone();
        (file["labels"]["line_style"], file["labels"]["callout_dot"]) = (line.clone(), dot);
        let mut s = world();
        let mark = s.notice_mark();
        s.run("style.add", &json!({"text": json!([file]).to_string()})).unwrap();
        let said: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss().is_some()).map(|n| n.text.clone()).collect();
        assert_eq!(said.iter().filter(|t| t.contains(dropped)).count(), want, "{line}: {said:?}");
        assert_eq!(said.len(), want, "{line}: {said:?}");
    }
}

/// A dot with no fields for its line to start at is read as none, and said; one whose fields
/// don't read is said with them.
#[test]
fn a_dot_without_its_fields_is_said() {
    let read = |from: Option<serde_json::Value>, dot: serde_json::Value| {
        let mut s = world();
        s.run("style.new", &json!({"layer": "Cities", "name": "Towns"})).unwrap();
        let mut file = serde_json::to_value(&s.project.styles[0]).unwrap();
        file["labels"]["callout_dot"] = dot;
        if let Some(from) = from {
            file["labels"]["callout_from"] = from;
        }
        let mark = s.notice_mark();
        s.run("style.add", &json!({"text": json!([file]).to_string()})).unwrap();
        s.notices_since(mark).iter().filter(|n| n.loss().is_some()).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    for from in [None, Some(json!(null))] {
        let said = read(from, json!(true));
        assert!(said.len() == 1 && said[0].contains("1 setting(s) of how a label's callout line is drawn"), "{said:?}");
    }
    let said = read(Some(json!(7)), json!(true));
    assert!(said.len() == 1 && said[0].contains("callout line setting(s) that didn't read dropped"), "{said:?}");
    for (from, dot) in [(Some(json!(["X", "Y"])), true), (None, false)] {
        assert_eq!(read(from, json!(dot)), Vec::<String>::new());
    }
}

/// The dot of a line whose fields are gone, or didn't read, goes with it: the project no longer
/// requires an app that draws it.
#[test]
fn a_dot_goes_with_its_lines_fields() {
    let requires = |p: &Project| serde_json::to_value(p).unwrap().get("requires").map(ToString::to_string).unwrap_or_default();
    let mut s = crowded();
    place(&mut s, json!({"layer": "ponds", "lineStyle": "simple"})).unwrap();
    s.run("labels.convert", &json!({"layer": "ponds"})).unwrap();
    assert!(requires(&s.project).contains("label-callout-line"), "{}", requires(&s.project));
    let saved = serde_json::to_string(&s.project).unwrap();
    let kept = "\"callout_from\":[\"FROM_X\",\"FROM_Y\"]";
    assert_eq!(saved.matches(kept).count(), 1);
    let read = Project::from_json(&saved.replace(kept, "\"callout_from\":7")).unwrap();
    assert!(!requires(&read).contains("label-callout-line"), "{}", requires(&read));
    s.run("edit.deleteField", &json!({"layer": "ponds Annotation", "field": "FROM_X"})).unwrap();
    assert!(!requires(&s.project).contains("label-callout-line"), "{}", requires(&s.project));
}

/// A point's line starts at its marker also in a layer with polygons: an annotation of both has no
/// dot over the markers. One of a class labelling the polygons alone has theirs.
#[test]
fn an_annotation_of_points_and_polygons_has_no_dot_over_the_markers() {
    let dots = |by_class: bool| {
        let mut s = crowded();
        let id = s.map().layer_by_name("ponds").unwrap().id;
        let l = s.map_mut().layer_mut(id).unwrap();
        let spots = [(0.006, 0.006), (0.019, 0.006), (0.032, 0.006)];
        for (x, y) in spots {
            l.dataset.push(Some(Geometry::Point(Coord::new(x, y))), vec![Cell::Text("Nascente".into())]);
        }
        assert_eq!(l.geometry_type(), GeometryType::Polygon);
        if by_class {
            let mut points = l.labels.default.clone();
            (points.name, points.where_) = ("Points".into(), Some("\"name\" = 'Nascente'".into()));
            l.labels.classes.push(points);
            l.labels.default.where_ = Some("\"name\" <> 'Nascente'".into());
        }
        let lined = drawn(&s, "ponds");
        assert!(lined.get("Nascente").is_some_and(|l| l.0.is_some() && !l.2), "{lined:?}");
        let mark = s.notice_mark();
        s.run("labels.convert", &json!({"layer": "ponds"})).unwrap();
        let dotted = lined.values().filter(|l| l.0.is_some() && l.2).count();
        assert!(dotted > 0, "expected polygon lines with dots");
        let says =
            format!("ponds Annotation: {dotted} callout line(s) lost the dot they start at, as other lines of their class have none");
        let lost: Vec<_> = s
            .notices_since(mark)
            .iter()
            .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedCalloutLine))
            .map(|n| n.text.as_str())
            .collect();
        if by_class {
            assert!(lost.is_empty(), "{lost:?}");
        } else {
            assert_eq!(lost, [says.as_str()]);
        }
        let labels = &s.map().layer_by_name("ponds Annotation").unwrap().labels;
        labels.classes.iter().chain([&labels.default]).map(|c| (c.callout_from.is_some(), c.callout_dot)).collect::<Vec<_>>()
    };
    assert_eq!(dots(false), [(true, false)]);
    assert_eq!(dots(true), [(true, false), (true, true)]);
}

/// A lock, and the annotation made of the labels, draw each line, underline and dot as the map did.
#[test]
fn a_lock_and_an_annotation_keep_the_line_the_underline_and_the_dot() {
    let mut s = crowded();
    let before = drawn(&s, "ponds");
    let count = |d: &Drawn| (d.values().filter(|l| l.0.is_some()).count(), d.values().filter(|l| l.1.is_some()).count());
    let (lined, underlined) = count(&before);
    assert!(underlined > 2 && lined > underlined, "some of each: {lined} with a line, {underlined} underlined");
    let same = |after: &Drawn, what: &str| {
        for (text, (line, under, dot)) in &before {
            let got = after.get(text).unwrap_or_else(|| panic!("{what}: {text} isn't placed"));
            assert!(line.is_none() || *dot && got.2, "{what}: {text} has its dot");
            for (a, b) in [(line, &got.0), (under, &got.1)] {
                let near = a.zip(*b).is_some_and(|(a, b)| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1.0));
                assert!(near || (a.is_none() && b.is_none()), "{what}: {text}: {a:?}, then {b:?}");
            }
        }
    };
    s.run("labels.lock", &json!({"on": true})).unwrap();
    same(&drawn(&s, "ponds"), "locked");
    s.run("labels.lock", &json!({"on": false})).unwrap();
    s.run("labels.convert", &json!({"layer": "ponds"})).unwrap();
    let class = &s.map().layer_by_name("ponds Annotation").unwrap().labels.default;
    assert_eq!((class.line_style, class.callout_dot), (CalloutStyle::Underline, true));
    same(&drawn(&s, "ponds Annotation"), "converted");
    // A point's line starts at its marker: no dot for it.
    let mut s = world();
    place(&mut s, json!({"layer": "Cities", "callout": 60, "clearance": 10, "otherPositions": false})).unwrap();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    let class = &s.map().layer_by_name("Cities Annotation").unwrap().labels.default;
    assert!(class.callout_from.is_some() && !class.callout_dot);
}
