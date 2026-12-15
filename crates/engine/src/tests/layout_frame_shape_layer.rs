//! A map frame shaped by a layer's polygons (#3457), set by script.

use super::*;
use base64::Engine as _;
use rustgis_map::layout::{ElementKind, FrameShape};

/// The shape of the element `id` of the last layout.
fn shape_of(s: &Session, id: u32) -> FrameShape {
    let e = s.project.layouts.last().unwrap().element(id).unwrap();
    let ElementKind::MapFrame { shape, .. } = &e.kind else { panic!("not a map frame") };
    shape.clone()
}

fn layer_shape(layer: &str, filter: Option<&str>) -> FrameShape {
    FrameShape::Layer { layer: layer.into(), filter: filter.map(str::to_string), buffer: 0.0 }
}

/// The world sample with a blank layout.
fn world_layout() -> Session {
    let mut s = world();
    s.run("layout.new", &json!({"template": "blank"})).unwrap();
    s
}

#[test]
fn a_frame_takes_its_shape_from_a_layer_by_script() {
    let mut s = world_layout();
    let mark = s.notice_mark();
    let added = s.run("layout.addFrame", &json!({"shape": {"layer": "Countries", "where": "name = 'Brazil'"}})).unwrap();
    let id = added["element"].as_u64().unwrap() as u32;
    assert_eq!(shape_of(&s, id), layer_shape("Countries", Some("name = 'Brazil'")));
    assert!(s.notices_since(mark).is_empty(), "polygons that shape it say nothing: {:?}", s.notices_since(mark));
    // `layout.update` takes any shape: another filter (a blank one is none), a circle, a rectangle.
    s.run("layout.update", &json!({"element": id, "shape": {"layer": "Countries", "where": " "}})).unwrap();
    assert_eq!(shape_of(&s, id), layer_shape("Countries", None));
    s.run("layout.update", &json!({"element": id, "shape": "circle"})).unwrap();
    assert_eq!(shape_of(&s, id), FrameShape::Circle);
    s.run("layout.update", &json!({"element": id, "shape": "rectangle"})).unwrap();
    assert_eq!(shape_of(&s, id), FrameShape::Rectangle);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(shape_of(&s, id), FrameShape::Circle);
    // A layer is named, and a filter is text; only a frame has a shape.
    for bad in [json!({"where": "name = 'Brazil'"}), json!({"layer": " "}), json!({"layer": "Countries", "where": 3}), json!("star")] {
        assert!(s.run("layout.update", &json!({"element": id, "shape": bad})).is_err(), "{bad}");
    }
    assert_eq!(shape_of(&s, id), FrameShape::Circle);
    let text = s.run("layout.addElement", &json!({"kind": "text"})).unwrap()["element"].as_u64().unwrap();
    let refused = s.run("layout.update", &json!({"element": text, "shape": {"layer": "Countries"}})).unwrap_err();
    assert!(refused.contains("only map frames have a shape"), "{refused}");
}

/// A buffer in millimetres on the page, either way, goes with the shape and comes back with Undo;
/// one past the widest, or that isn't a number, is refused.
#[test]
fn a_frame_shapes_buffer_is_set_by_script() {
    let mut s = world_layout();
    let id = s.run("layout.addFrame", &json!({"shape": {"layer": "Countries", "buffer": 2.5}})).unwrap()["element"].as_u64().unwrap();
    let buffered = |buffer: f64| FrameShape::Layer { layer: "Countries".into(), filter: None, buffer };
    assert_eq!(shape_of(&s, id as u32), buffered(2.5));
    for buffer in [-100.0, 100.0, 0.0] {
        s.run("layout.update", &json!({"element": id, "shape": {"layer": "Countries", "buffer": buffer}})).unwrap();
        assert_eq!(shape_of(&s, id as u32), buffered(buffer));
    }
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(shape_of(&s, id as u32), buffered(100.0));
    for bad in [json!(100.5), json!(-101), json!("2"), json!(true)] {
        let refused = s.run("layout.update", &json!({"element": id, "shape": {"layer": "Countries", "buffer": bad}})).unwrap_err();
        assert!(refused.contains("buffer is millimetres on the page, from -100 (inward) to 100 (outward)"), "{bad}: {refused}");
    }
    assert_eq!(shape_of(&s, id as u32), buffered(100.0));
}

#[test]
fn a_frame_shape_its_layer_cant_give_is_said() {
    let mut s = world_layout();
    let id = s.run("layout.addFrame", &json!({})).unwrap()["element"].as_u64().unwrap();
    for (shape, why) in [
        (json!({"layer": "Nowhere"}), "the frame's map has no layer named 'Nowhere'"),
        (json!({"layer": "Cities"}), "'Cities' isn't a polygon layer"),
        (json!({"layer": "Countries", "where": "name = 'Atlantis'"}), "the filter picks no polygon of 'Countries' with an area"),
    ] {
        let mark = s.notice_mark();
        s.run("layout.update", &json!({"element": id, "shape": shape})).unwrap();
        let said: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
        assert!(
            said.iter().any(|(t, loss)| t.starts_with("Map Frame: the map frame is drawn as its rectangle")
                && t.ends_with(why)
                && *loss == Some(rustgis_data::loss::LossCode::ChangedFrameShape)),
            "{why}: {said:?}"
        );
    }
    // Added so, it is said too.
    let mark = s.notice_mark();
    s.run("layout.addFrame", &json!({"shape": {"layer": "Nowhere"}})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.ends_with("no layer named 'Nowhere'")));
}

#[test]
fn a_frame_shape_follows_its_renamed_layer() {
    let mut s = world_layout();
    let id = s.run("layout.addFrame", &json!({"shape": {"layer": "Countries", "where": "name = 'Brazil'"}})).unwrap()["element"]
        .as_u64()
        .unwrap() as u32;
    s.run("layer.rename", &json!({"layer": "Countries", "name": "Nations"})).unwrap();
    assert_eq!(shape_of(&s, id), layer_shape("Nations", Some("name = 'Brazil'")));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(shape_of(&s, id), layer_shape("Countries", Some("name = 'Brazil'")));
}

#[test]
fn removing_the_layer_a_frame_is_shaped_by_is_said() {
    let mut s = world_layout();
    let id = s.run("layout.addFrame", &json!({"shape": {"layer": "Countries"}})).unwrap()["element"].as_u64().unwrap() as u32;
    let mark = s.notice_mark();
    s.run("layer.remove", &json!({"layer": "Countries"})).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.starts_with("1 layout element(s) name the removed layer 'Countries'")), "{said:?}");
    assert_eq!(shape_of(&s, id), layer_shape("Countries", None), "the frame keeps the name");
}

#[test]
fn rings_left_out_of_a_frames_shape_are_said() {
    let mut s = world_layout();
    // A square 10° across, and a strip some 1100 m by 5 m: thinned, it has no area left.
    let text = r#"{"type":"FeatureCollection","features":[
        {"type":"Feature","properties":{},"geometry":{"type":"Polygon","coordinates":[[[0,0],[10,0],[10,10],[0,10],[0,0]]]}},
        {"type":"Feature","properties":{},"geometry":{"type":"Polygon","coordinates":[[[20,0],[20.01,0],[20.01,0.00005],[20,0.00005],[20,0]]]}}]}"#;
    let data = base64::engine::general_purpose::STANDARD.encode(text);
    s.run("layer.addDataBytes", &json!({"fileName": "patches.geojson", "data": data})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.addFrame", &json!({"shape": {"layer": "patches"}})).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
    assert!(
        said.iter().any(|(t, loss)| t.starts_with("Map Frame: 1 ring(s) of 'patches' were left out of the map frame")
            && *loss == Some(rustgis_data::loss::LossCode::ApproximatedFrameShape)),
        "{said:?}"
    );
}

#[test]
fn a_frame_shaped_by_a_layer_is_required_by_the_project() {
    let mut s = world_layout();
    let requires = |s: &mut Session| -> Value {
        let (text, _) = s.project.saved_text(None).unwrap();
        serde_json::from_str::<Value>(&text).unwrap()["requires"].clone()
    };
    let id = s.run("layout.addFrame", &json!({"shape": {"layer": "Countries"}})).unwrap()["element"].clone();
    let r = requires(&mut s);
    assert!(r.as_array().is_some_and(|r| r.contains(&json!("layout-frame-layer-shape"))), "{r}");
    assert!(!r.as_array().is_some_and(|r| r.contains(&json!("layout-frame-shape-buffer"))), "{r}");
    // A reader that knows the shape but not its buffer would drop the buffer and save without it.
    s.run("layout.update", &json!({"element": id, "shape": {"layer": "Countries", "buffer": -2}})).unwrap();
    let r = requires(&mut s);
    assert!(r.as_array().is_some_and(|r| r.contains(&json!("layout-frame-shape-buffer"))), "{r}");
    s.run("layout.update", &json!({"element": id, "shape": "circle"})).unwrap();
    let r = requires(&mut s);
    assert!(!r.as_array().is_some_and(|r| r.contains(&json!("layout-frame-layer-shape"))), "{r}");
}

/// The polygon layer a frame's shape names is an input of the command that gives it, adding a
/// frame or updating one, as a table's or a chart's layer is.
#[test]
fn the_layer_a_frame_shape_names_is_the_commands_input() {
    let mut s = world_layout();
    let id = s.run("layout.addFrame", &json!({})).unwrap()["element"].as_u64().unwrap();
    let countries = (s.map().instance_id(), s.map().layer_by_name("Countries").unwrap().id);
    for (cmd, p) in [
        ("layout.addFrame", json!({"shape": {"layer": "Countries"}})),
        ("layout.update", json!({"element": id, "shape": {"layer": "Countries"}})),
    ] {
        let spec = crate::cmd::all().into_iter().find(|c| c.id == cmd).unwrap();
        let inputs = spec.inputs.unwrap()(&crate::cmd::InputSource::input_context(&s), &p).unwrap();
        assert!(inputs.layers.contains(&countries), "{cmd}: {:?}", inputs.layers);
    }
}
