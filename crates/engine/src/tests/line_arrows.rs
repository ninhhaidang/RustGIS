//! A line stroke's arrow (#882 piece 9b): set by command, refused where it can't be, saved with
//! the capability an older reader needs to refuse it.

use super::*;
use crate::data::GeometryType;
use crate::map::Rgba;

/// The fixture's arrow reads back as written, and the project requires `line-arrows` for it, so an
/// older reader refuses it rather than drawing a plain line and saving it without the arrow. Taken
/// off, the project requires nothing more.
#[test]
fn an_arrow_reads_back_and_is_required() {
    let text = include_str!("../../../../schema/fixtures/line_arrows.rgis");
    let mut fixture = Project::from_json(text).unwrap();
    assert!(fixture.take_read_notices(&crate::project::ALL_PARTS).is_empty());
    let a = fixture.maps[0].layers[0].line_strokes[0].arrow.expect("the arrow");
    assert_eq!((a.start_width, a.end_width, a.head_length, a.head_thickness), (2.0, 5.0, 10.0, 8.0));
    assert_eq!((a.heads, a.half, a.curved, a.per_segment), (rustgis_map::ArrowHeads::Both, rustgis_map::ArrowHalf::Left, false, false));
    assert_eq!(a.outline, Some(Rgba::rgb(51, 51, 51)));
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!([crate::project::LINE_ARROWS]));
    fixture.maps[0].layers[0].line_strokes[0].arrow = None;
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(null));
    // A file giving a stroke markers too keeps both: nothing it holds is dropped.
    let both = text.replace(r#""arrow":{"#, r#""markers":{"mark":{"marker":"Circle"},"size":4},"arrow":{"#);
    let fixture = Project::from_json(&both).unwrap();
    let st = fixture.maps[0].layers[0].line_strokes[0];
    assert!(st.arrow.is_some() && st.markers.is_some(), "{st:?}");
    // A size the command wouldn't take refuses the file, saying why, rather than being changed
    // unsaid; 0 and 100 are kept as they are.
    for (size, refused) in [("101.0", true), ("-1.0", true), ("1e300", true), ("100.0", false), ("0", false)] {
        let read = Project::from_json(&text.replace(r#""headLength":10.0"#, &format!(r#""headLength":{size}"#)));
        assert_eq!(read.is_err(), refused, "{size}");
        if let Err(e) = read {
            assert!(e.to_string().contains("an arrow's widths and head are lengths in points from 0 to 100"), "{e}");
        }
    }
}

/// `layer.lineStrokes` takes an arrow, what it leaves out QGIS's new arrow's; it refuses one out
/// of range and a point layer's stroke without markers, naming the stroke.
#[test]
fn line_strokes_take_an_arrow() {
    let mut s = Session::new(crate::sample::world_project());
    let line = s.map().layers.iter().find(|l| l.geometry_type() == GeometryType::Polyline && !l.graphics).map(|l| l.name.clone()).unwrap();
    let point = s.map().layers.iter().find(|l| l.geometry_type() == GeometryType::Point && !l.graphics).map(|l| l.name.clone()).unwrap();
    s.run(
        "layer.lineStrokes",
        &json!({"layer": line, "strokes": [{"width": 1, "arrow": {"endWidth": 6, "heads": "start", "perSegment": false}}]}),
    )
    .unwrap();
    let a = s.map().layers.iter().find(|l| l.name == line).unwrap().line_strokes[0].arrow.unwrap();
    let d = rustgis_map::LineArrow::default();
    assert_eq!((a.end_width, a.heads, a.per_segment), (6.0, rustgis_map::ArrowHeads::Start, false));
    assert_eq!((a.start_width, a.head_length, a.curved), (d.start_width, d.head_length, d.curved));
    assert!(s.project.required_capabilities().contains(&crate::project::LINE_ARROWS));
    for (layer, stroke, says) in [
        (&line, json!({"arrow": {"headLength": 101}}), "stroke 1: arrow: headLength is a length in points from 0 to 100"),
        (&line, json!({"arrow": {"heads": "middle"}}), "stroke 1: arrow: unknown heads 'middle'"),
        (&point, json!({"arrow": {}}), "stroke 1: a point layer's strokes are markers"),
    ] {
        let e = s.run("layer.lineStrokes", &json!({"layer": layer, "strokes": [stroke]})).unwrap_err().to_string();
        assert!(e.contains(says), "{e}");
    }
    // Markers and an arrow on one stroke are both kept (as a file may give them), so the stroke
    // editor can send back whatever a stroke holds.
    let both = json!({"layer": line, "strokes": [{"arrow": {}, "markers": {"mark": "circle"}}]});
    s.run("layer.lineStrokes", &both).unwrap();
    let st = s.map().layers.iter().find(|l| l.name == line).unwrap().line_strokes[0];
    assert!(st.arrow.is_some() && st.markers.is_some(), "{st:?}");
    // Undone twice, the line is as it was.
    s.run("edit.undo", &json!({})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert!(s.map().layers.iter().find(|l| l.name == line).unwrap().line_strokes.iter().all(|st| st.arrow.is_none()));
}

/// A class's own strokes with an arrow (Unique Values' other values here) require `line-arrows`
/// too, and taking it off requires nothing more.
#[test]
fn a_class_arrow_is_required() {
    let mut s = Session::new(crate::sample::world_project());
    let field = s.map().layer_by_name("Rivers").unwrap().dataset.fields[0].name.clone();
    s.run("layer.symbology", &json!({"layer": "Rivers", "type": "unique", "field": field})).unwrap();
    assert!(!s.project.required_capabilities().contains(&crate::project::LINE_ARROWS));
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "other": true, "strokes": [{"arrow": {"curved": false}}]})).unwrap();
    assert!(s.map().layer_by_name("Rivers").unwrap().line_strokes.is_empty(), "the class's, not the layer's");
    assert!(s.project.required_capabilities().contains(&crate::project::LINE_ARROWS));
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "other": true, "strokes": [{"width": 1}]})).unwrap();
    assert!(!s.project.required_capabilities().contains(&crate::project::LINE_ARROWS));
}

/// What an arrow is given but doesn't read is said, once a call with the keys it reads; an arrow
/// on a point layer's strokes is kept but said not to be drawn, and so is a dash it is given. A call refused for a stroke's
/// arrow keeps nothing and says no more than why.
#[test]
fn unread_arrow_keys_and_unseen_arrows_are_said() {
    let mut s = Session::new(crate::sample::world_project());
    let line = s.map().layers.iter().find(|l| l.geometry_type() == GeometryType::Polyline && !l.graphics).map(|l| l.name.clone()).unwrap();
    let point = s.map().layers.iter().find(|l| l.geometry_type() == GeometryType::Point && !l.graphics).map(|l| l.name.clone()).unwrap();
    let said = |s: &Session, mark| s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>();
    let mark = s.notice_mark();
    let typo = json!({"layer": line, "strokes": [{"arrow": {"headLenght": 10}}, {"arrow": {"headLenght": 3, "tip": 1}}]});
    s.run("layer.lineStrokes", &typo).unwrap();
    let notes = said(&s, mark);
    assert_eq!(notes.iter().filter(|n| n.contains(" ignores ")).count(), 1, "{notes:?}");
    assert!(
        notes.iter().any(|n| n.contains("layer.lineStrokes arrow ignores 'headLenght', 'tip' (it reads startWidth, endWidth")),
        "{notes:?}"
    );

    // Every key the arrow reads is one it doesn't say it ignores.
    let mark = s.notice_mark();
    let every: serde_json::Map<String, serde_json::Value> = [
        ("startWidth", json!(2)),
        ("endWidth", json!(3)),
        ("headLength", json!(4)),
        ("headThickness", json!(5)),
        ("heads", json!("both")),
        ("half", json!("left")),
        ("curved", json!(false)),
        ("perSegment", json!(false)),
        ("outline", json!("#336699")),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    assert_eq!(every.len(), crate::cmd::layer::ARROW_KEYS.len());
    s.run("layer.lineStrokes", &json!({"layer": line, "strokes": [{"arrow": every}]})).unwrap();
    assert!(!said(&s, mark).iter().any(|n| n.contains(" ignores ")), "{:?}", said(&s, mark));
    let a = s.map().layers.iter().find(|l| l.name == line).unwrap().line_strokes[0].arrow.unwrap();
    assert_eq!((a.start_width, a.end_width, a.head_length, a.head_thickness), (2.0, 3.0, 4.0, 5.0));
    assert_eq!((a.heads, a.half, a.curved, a.per_segment), (rustgis_map::ArrowHeads::Both, rustgis_map::ArrowHalf::Left, false, false));
    assert_eq!(a.outline, Some(Rgba::rgb(0x33, 0x66, 0x99)));

    let mark = s.notice_mark();
    let on_points = json!({"layer": point, "strokes": [{"arrow": {}, "markers": {"mark": "circle"}}]});
    s.run("layer.lineStrokes", &on_points).unwrap();
    assert!(said(&s, mark).iter().any(|n| n.contains("1 arrow(s) kept on a point layer's strokes but not drawn")), "{:?}", said(&s, mark));

    // A dash given to an arrow is kept but not drawn with, and said; given again as it is, it is
    // what the stroke has, and not said again (the stroke editor sends it with every change).
    let dashed = json!({"layer": line, "strokes": [{"arrow": {}, "dash": [4, 2]}]});
    let mark = s.notice_mark();
    s.run("layer.lineStrokes", &dashed).unwrap();
    assert!(
        said(&s, mark)
            .iter()
            .any(|n| n.contains("1 stroke(s) drawn as markers or an arrow now hold a cap, join or dash other than before")),
        "{:?}",
        said(&s, mark)
    );
    let mark = s.notice_mark();
    s.run("layer.lineStrokes", &dashed).unwrap();
    assert!(!said(&s, mark).iter().any(|n| n.contains("now hold a cap, join or dash")), "{:?}", said(&s, mark));

    let mark = s.notice_mark();
    let refused = json!({"layer": line, "strokes": [{"arrow": {"tip": 1, "heads": "middle"}}]});
    assert!(s.run("layer.lineStrokes", &refused).is_err());
    assert!(!said(&s, mark).iter().any(|n| n.contains(" ignores ")), "{:?}", said(&s, mark));
}

/// A character marker's font is kept only once the call can't be refused: one refused for a
/// later stroke keeps no font name, and one that goes through keeps its stroke's font.
#[test]
fn a_refused_call_keeps_no_markers_font() {
    let mut s = Session::new(crate::sample::world_project());
    let line = s.map().layers.iter().find(|l| l.geometry_type() == GeometryType::Polyline && !l.graphics).map(|l| l.name.clone()).unwrap();
    let font = "Arrow Lines Test Font 9b";
    let marker = json!({"char": "A", "font": font});
    let refused = json!({"layer": line, "strokes": [{"markers": marker}, {"markers": {"mark": "circle", "size": "big"}}]});
    assert!(s.run("layer.lineStrokes", &refused).is_err());
    s.run("layer.lineStrokes", &json!({"layer": line, "strokes": [{"markers": marker}]})).unwrap();
    let kept = s.map().layers.iter().find(|l| l.name == line).unwrap().line_strokes[0].markers.unwrap().mark;
    assert!(matches!(kept, rustgis_map::LineMark::Marker(rustgis_map::Marker::Char(g)) if g.font.as_str() == font), "{kept:?}");
}
