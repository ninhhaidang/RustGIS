//! A map frame shaped by a layer's selected features (#5083).

use super::*;
use rustgis_map::layout::{ElementKind, FrameShape};

/// `selectedOnly` goes with the shape and comes back with Undo. While nothing is selected the frame
/// says that it is drawn as its rectangle; an export then follows what is selected.
#[test]
fn a_frame_follows_the_selected_features() {
    let mut s = world();
    s.run("layout.new", &json!({"template": "blank"})).unwrap();
    let mark = s.notice_mark();
    let shape = json!({"layer": "Countries", "selectedOnly": true});
    let id = s.run("layout.addFrame", &json!({"shape": shape})).unwrap()["element"].as_u64().unwrap();
    let said = |s: &Session, mark| s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>().join("; ");
    assert!(said(&s, mark).contains("not shaped by the layer's polygons: no feature of 'Countries' is selected"), "{}", said(&s, mark));
    let only = |s: &Session| {
        let e = s.project.layouts.last().unwrap().element(id as u32).unwrap();
        let ElementKind::MapFrame { shape: FrameShape::Layer { selected_only, .. }, .. } = &e.kind else { panic!("{:?}", e.kind) };
        *selected_only
    };
    assert!(only(&s));
    s.run("layout.update", &json!({"element": id, "shape": {"layer": "Countries"}})).unwrap();
    assert!(!only(&s));
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(only(&s));
    for bad in [json!("yes"), json!(1)] {
        let e = s.run("layout.update", &json!({"element": id, "shape": {"layer": "Countries", "selectedOnly": bad}})).unwrap_err();
        assert!(e.contains("selectedOnly is true or false"), "{bad}: {e}");
    }
    s.run("layout.update", &json!({"element": id, "center": [-55, -15], "scale": 60_000_000})).unwrap();
    let dir = common::temp_dir::Dir::new("frame-selected");
    let page = |s: &mut Session, country: &str| {
        s.run("select.byAttributes", &json!({"layer": "Countries", "where": format!("NAME = '{country}'")})).unwrap();
        let mark = s.notice_mark();
        let path = dir.0.join(format!("{country}.png"));
        s.run("layout.export", &json!({"path": path, "dpi": 36})).unwrap();
        assert!(!said(s, mark).contains("drawn as its rectangle"), "{country}: {}", said(s, mark));
        std::fs::read(path).unwrap()
    };
    let (brazil, bolivia) = (page(&mut s, "Brazil"), page(&mut s, "Bolivia"));
    assert!(brazil != bolivia, "the frame follows the selection");
}
