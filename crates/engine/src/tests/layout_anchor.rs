//! Anchoring a layout element to a place on a map frame (#3925).

use super::*;
use rustgis_map::layout::{Anchor, Element, ElementKind};

/// A map layout with a rectangle on it: the layout's frame and the rectangle's id.
fn with_rectangle() -> (Session, u32, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let frame = s.project.layouts[0].first_frame().unwrap();
    let id = s.run("layout.addElement", &json!({"kind": "rectangle"})).unwrap()["element"].as_u64().unwrap();
    (s, frame, id)
}

fn element(s: &Session, id: u64) -> &Element {
    s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == id).unwrap()
}

fn update(s: &mut Session, id: u64, mut params: Value) -> Result<Value, String> {
    params["element"] = json!(id);
    s.run("layout.update", &params)
}

fn requires_anchor(s: &Session) -> bool {
    serde_json::to_value(&s.project).unwrap()["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-element-anchor")))
}

#[test]
fn an_element_is_anchored_and_the_anchor_undoes() {
    let (mut s, frame, id) = with_rectangle();
    assert!(!requires_anchor(&s));
    update(&mut s, id, json!({"anchor": {"frame": frame, "lon": 10.5, "lat": -20}})).unwrap();
    assert_eq!(element(&s, id).anchor, Some(Anchor { frame, lon: 10.5, lat: -20.0 }));
    assert!(requires_anchor(&s));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(element(&s, id).anchor, None);
    assert!(!requires_anchor(&s));
}

#[test]
fn an_element_is_added_anchored() {
    let (mut s, frame, _) = with_rectangle();
    let id = s.run("layout.addElement", &json!({"kind": "text", "anchor": {"frame": frame, "lon": 2, "lat": 3}})).unwrap()["element"]
        .as_u64()
        .unwrap();
    assert_eq!(element(&s, id).anchor, Some(Anchor { frame, lon: 2.0, lat: 3.0 }));
    assert!(requires_anchor(&s));
}

#[test]
fn the_keys_given_replace_those_the_anchor_has_and_null_takes_it_away() {
    let (mut s, frame, id) = with_rectangle();
    update(&mut s, id, json!({"anchor": {"frame": frame, "lon": 10, "lat": 20}})).unwrap();
    update(&mut s, id, json!({"anchor": {"lat": 30}})).unwrap();
    assert_eq!(element(&s, id).anchor, Some(Anchor { frame, lon: 10.0, lat: 30.0 }));
    update(&mut s, id, json!({"anchor": null})).unwrap();
    assert_eq!(element(&s, id).anchor, None);
}

#[test]
fn a_new_anchor_gives_all_three_keys() {
    let (mut s, _, id) = with_rectangle();
    let before = s.project.layouts[0].clone();
    let why = update(&mut s, id, json!({"anchor": {"lat": 30}})).unwrap_err();
    assert!(why.contains("frame, lon and lat"), "{why}");
    assert_eq!(s.project.layouts[0], before);
}

#[test]
fn an_anchor_is_refused_when_it_cant_be_kept_and_nothing_changes() {
    let (mut s, frame, id) = with_rectangle();
    let before = s.project.layouts[0].clone();
    for (anchor, said) in [
        (json!({"frame": frame, "lon": 0, "lat": 91}), "latitude"),
        (json!({"frame": frame, "lon": 541, "lat": 0}), "longitude"),
        (json!({"frame": frame, "lon": "east", "lat": 0}), "longitude"),
        (json!({"frame": id, "lon": 0, "lat": 0}), "isn't a map frame"),
        (json!({"frame": 99, "lon": 0, "lat": 0}), "isn't a map frame"),
        (json!({"frame": frame, "lon": 0, "lat": 0, "dx": 1}), "not 'dx'"),
        (json!("here"), "object"),
    ] {
        let why = update(&mut s, id, json!({"anchor": anchor.clone()})).unwrap_err();
        assert!(why.contains(said), "{anchor}: {why}");
        let why = s.run("layout.addElement", &json!({"kind": "rectangle", "anchor": anchor.clone()})).unwrap_err();
        assert!(why.contains(said), "{anchor}: {why}");
    }
    assert_eq!(s.project.layouts[0], before);
}

#[test]
fn a_map_frame_and_a_line_take_no_anchor() {
    let (mut s, frame, _) = with_rectangle();
    let anchor = json!({"frame": frame, "lon": 0, "lat": 0});
    let line = s.run("layout.addElement", &json!({"kind": "line"})).unwrap()["element"].as_u64().unwrap();
    let before = s.project.layouts[0].clone();
    for kind in ["line", "arrow", "grid", "section"] {
        let why = s.run("layout.addElement", &json!({"kind": kind, "frame": frame, "anchor": anchor})).unwrap_err();
        assert!(why.contains("takes no anchor"), "{kind}: {why}");
    }
    for id in [u64::from(frame), line] {
        let why = update(&mut s, id, json!({"anchor": anchor})).unwrap_err();
        assert!(why.contains("takes no anchor"), "{id}: {why}");
        // Taking it away from what has none is no change to refuse.
        update(&mut s, id, json!({"anchor": null})).unwrap();
    }
    assert_eq!(s.project.layouts[0], before);
}

#[test]
fn removing_the_frame_unanchors_the_element_keeps_its_box_and_says_so() {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let first = s.project.layouts[0].first_frame().unwrap();
    let text = s.run("layout.addElement", &json!({"kind": "text", "x": 5, "y": 6, "w": 30, "h": 10})).unwrap()["element"].as_u64().unwrap();
    let second = s.run("layout.addElement", &json!({"kind": "text"})).unwrap()["element"].as_u64().unwrap();
    let frame2 = {
        let l = &mut s.project.layouts[0];
        let kind = l.element(first).unwrap().kind.clone();
        l.add("Second frame", (0.0, 0.0, 50.0, 50.0), kind)
    };
    for id in [text, second] {
        update(&mut s, id, json!({"anchor": {"frame": frame2, "lon": 1, "lat": 2}})).unwrap();
    }
    update(&mut s, second, json!({"name": "Other"})).unwrap();
    s.notices.clear();
    s.run("layout.removeElement", &json!({"element": frame2})).unwrap();
    let e = element(&s, text);
    assert_eq!((e.anchor, e.x, e.y), (None, 5.0, 6.0));
    assert_eq!(element(&s, second).anchor, None);
    let told: Vec<_> = s.notices.iter().filter(|n| n.text.contains("no longer anchored")).collect();
    assert_eq!(told.len(), 1, "{:?}", s.notices);
    assert_eq!(told[0].loss(), Some(rustgis_data::loss::LossCode::DroppedAnchorUnlinked));
    assert!(told[0].text.contains(&format!("({text})")) && told[0].text.contains("\"Other\""), "{}", told[0].text);
    // A frame nothing follows says nothing.
    s.notices.clear();
    s.run("layout.removeElement", &json!({"element": first})).unwrap();
    assert!(!s.notices.iter().any(|n| n.text.contains("no longer anchored")), "{:?}", s.notices);
}

#[test]
fn a_copy_keeps_the_anchor() {
    let (mut s, frame, id) = with_rectangle();
    update(&mut s, id, json!({"anchor": {"frame": frame, "lon": 4, "lat": 5}})).unwrap();
    let copy = s.run("layout.duplicateElement", &json!({"element": id})).unwrap()["element"].as_u64().unwrap();
    assert_eq!(element(&s, copy).anchor, element(&s, id).anchor);
}

#[test]
fn a_layout_without_anchors_keeps_its_bytes_and_one_with_them_reads_back() {
    let (mut s, frame, id) = with_rectangle();
    assert!(!serde_json::to_string(&s.project.layouts[0]).unwrap().contains("anchor"));
    update(&mut s, id, json!({"anchor": {"frame": frame, "lon": 4, "lat": 5}})).unwrap();
    let text = serde_json::to_string(&s.project.layouts[0]).unwrap();
    assert!(text.contains(r#""anchor":{"frame":"#), "{text}");
    let back: rustgis_map::layout::Layout = serde_json::from_str(&text).unwrap();
    assert_eq!(back, s.project.layouts[0]);
}

#[test]
fn a_file_with_a_dangling_or_out_of_range_anchor_is_repaired() {
    let (s, frame, id) = with_rectangle();
    let mut l = s.project.layouts[0].clone();
    l.element_mut(id as u32).unwrap().anchor = Some(Anchor { frame: 99, lon: 0.0, lat: 0.0 });
    let repairs = l.clamp();
    assert_eq!(l.element(id as u32).unwrap().anchor, None);
    assert_eq!(repairs.elements_adjusted, 1);
    l.element_mut(id as u32).unwrap().anchor = Some(Anchor { frame, lon: 9000.0, lat: -95.0 });
    l.clamp();
    assert_eq!(l.element(id as u32).unwrap().anchor, Some(Anchor { frame, lon: 540.0, lat: -90.0 }));
    // A frame's own anchor (a hand-edited file) goes too.
    l.element_mut(frame).unwrap().anchor = Some(Anchor { frame, lon: 0.0, lat: 0.0 });
    l.clamp();
    assert!(matches!(l.element(frame).unwrap().kind, ElementKind::MapFrame { .. }));
    assert_eq!(l.element(frame).unwrap().anchor, None);
}

#[test]
fn saved_commands_that_anchor_require_it_an_update_too_and_a_removal_doesnt() {
    use crate::project::{ModelStep, model_capabilities};
    let needs = |tool: &str, params: Value| model_capabilities(&[ModelStep { tool: tool.into(), params }], None);
    let anchor = json!({"frame": 1, "lon": 0, "lat": 0});
    assert!(needs("layout.addElement", json!({"kind": "text", "anchor": anchor})).contains(&"layout-element-anchor"));
    assert!(!needs("layout.addElement", json!({"kind": "text"})).contains(&"layout-element-anchor"));
    assert!(needs("layout.update", json!({"element": 2, "anchor": anchor})).contains(&"layout-element-anchor"));
    assert!(!needs("layout.update", json!({"element": 2, "anchor": null})).contains(&"layout-element-anchor"));
    let script = format!("layout.addElement {}", json!({"kind": "text", "anchor": anchor}));
    assert!(needs("script.run", json!({"script": script})).contains(&"layout-element-anchor"));
}

#[test]
fn the_fixture_reads_with_what_it_requires() {
    let fixture = Project::from_json(include_str!("../../../../schema/fixtures/layout_element_anchor.rgis")).unwrap();
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["layout-element-anchor"]));
    assert_eq!(fixture.layouts[0].element(2).unwrap().anchor, Some(Anchor { frame: 1, lon: 10.0, lat: 20.0 }));
}

#[test]
fn moving_the_box_of_an_anchored_element_says_it_moves_nothing() {
    let (mut s, frame, id) = with_rectangle();
    s.notices.clear();
    update(&mut s, id, json!({"x": 20})).unwrap();
    assert!(!s.notices.iter().any(|n| n.text.contains("anchored")), "unanchored, a move is a move");
    update(&mut s, id, json!({"anchor": {"frame": frame, "lon": 1, "lat": 1}})).unwrap();
    s.notices.clear();
    update(&mut s, id, json!({"x": 30})).unwrap();
    assert!(s.notices.iter().any(|n| n.text.contains("anchored") && n.text.contains("\"anchor\"")), "{:?}", s.notices);
    assert_eq!(element(&s, id).x, 30.0, "the box is still set");
    // Taking the anchor away in the same call is no move to warn of.
    s.notices.clear();
    update(&mut s, id, json!({"x": 40, "anchor": null})).unwrap();
    assert!(!s.notices.iter().any(|n| n.text.contains("anchored")));
}

#[test]
fn an_export_says_which_anchored_elements_it_leaves_out_and_a_clean_one_says_nothing() {
    let (mut s, frame, id) = with_rectangle();
    s.run("layout.update", &json!({"element": frame, "center": [0, 0], "scale": 1_000_000})).unwrap();
    update(&mut s, id, json!({"name": "Pin"})).unwrap();
    let dir = std::env::temp_dir().join(format!("rustgis-layout-anchor-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (lon, left_out) in [(170.0, true), (0.0, false)] {
        update(&mut s, id, json!({"anchor": {"frame": frame, "lon": lon, "lat": 0}})).unwrap();
        for ext in ["png", "pdf", "svg"] {
            s.notices.clear();
            s.run("layout.export", &json!({"path": dir.join(format!("page.{ext}")), "dpi": 24})).unwrap();
            let told = s.notices.iter().filter(|n| n.text.contains("anchored element")).collect::<Vec<_>>();
            if left_out {
                assert_eq!(told[0].loss(), Some(rustgis_data::loss::LossCode::DroppedAnchored), "{ext}");
                assert_eq!(told.len(), 1, "{ext}: {:?}", s.notices);
                assert!(told[0].text.contains(&format!("\"Pin\" ({id})")), "{ext}: {}", told[0].text);
            } else {
                assert!(told.is_empty(), "{ext}: {told:?}");
            }
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_series_says_an_element_it_leaves_out_once_whichever_pages() {
    let mut s = Session::new(crate::sample::world_project());
    let mut shops = rustgis_data::Dataset::new("Shops", rustgis_data::GeometryType::Point, Vec::new());
    for x in [0.0, 1.0] {
        shops.push(Some(rustgis_data::Geometry::Point(rustgis_data::Coord::new(x, 0.0))), Vec::new());
    }
    s.map_mut().add_dataset(shops);
    s.run("layout.new", &json!({"name": "Sheet", "template": "map", "width": 120, "height": 90})).unwrap();
    s.run("layout.series", &json!({"layer": "Shops"})).unwrap();
    let frame = s.project.layouts[0].first_frame().unwrap();
    let id = s.run("layout.addElement", &json!({"kind": "text", "name": "Pin", "anchor": {"frame": frame, "lon": 100, "lat": 0}})).unwrap()
        ["element"]
        .as_u64()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("rustgis-layout-anchor-series-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    s.notices.clear();
    s.run("layout.export", &json!({"path": dir.join("pages.pdf"), "dpi": 24, "allPages": true})).unwrap();
    let told: Vec<_> = s.notices.iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedAnchored)).collect();
    assert_eq!(told.len(), 1, "{:?}", s.notices);
    assert_eq!(told[0].text.matches(&format!("({id})")).count(), 1, "{}", told[0].text);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_copy_of_an_anchored_element_says_it_sits_over_the_original() {
    let (mut s, frame, id) = with_rectangle();
    s.run("layout.duplicateElement", &json!({"element": id})).unwrap();
    assert!(!s.notices.iter().any(|n| n.text.contains("sits over the original")));
    update(&mut s, id, json!({"anchor": {"frame": frame, "lon": 4, "lat": 5}})).unwrap();
    s.notices.clear();
    s.run("layout.duplicateElement", &json!({"element": id})).unwrap();
    assert!(s.notices.iter().any(|n| n.text.contains("sits over the original")), "{:?}", s.notices);
}

#[test]
fn a_series_measures_an_anchored_element_on_each_page_and_says_it_once() {
    let mut s = Session::new(crate::sample::world_project());
    let mut shops = rustgis_data::Dataset::new("Shops", rustgis_data::GeometryType::Point, Vec::new());
    for x in [0.0, 1.0] {
        shops.push(Some(rustgis_data::Geometry::Point(rustgis_data::Coord::new(x, 0.0))), Vec::new());
    }
    s.map_mut().add_dataset(shops);
    s.run("layout.new", &json!({"name": "Sheet", "template": "map", "width": 120, "height": 90})).unwrap();
    s.run("layout.series", &json!({"layer": "Shops"})).unwrap();
    let frame = s.project.layouts[0].first_frame().unwrap();
    // Inside the page where it was set, 400 mm wide, and anchored to the middle of the first page's frame.
    let id = s
        .run(
            "layout.addElement",
            &json!({"kind": "rectangle", "x": 1, "y": 1, "w": 400, "h": 5, "anchor": {"frame": frame, "lon": 0, "lat": 0}}),
        )
        .unwrap()["element"]
        .as_u64()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("rustgis-layout-anchor-off-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    s.notices.clear();
    s.run("layout.export", &json!({"path": dir.join("pages.pdf"), "dpi": 24, "allPages": true})).unwrap();
    let told = |code| s.notices.iter().filter(|n| n.loss() == Some(code) && n.text.contains(&format!("({id})"))).count();
    // Drawn past the page's edge on the page whose frame is centred on it, said once, though the saved
    // layout's own frame is no page's.
    assert_eq!(told(rustgis_data::loss::LossCode::DroppedOffPage), 1, "{:?}", s.notices);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_notice_at_edit_time_measures_the_element_where_the_page_draws_it() {
    let (mut s, frame, id) = with_rectangle();
    s.run("layout.update", &json!({"element": frame, "center": [0, 0], "scale": 1_000_000})).unwrap();
    update(&mut s, id, json!({"anchor": {"frame": frame, "lon": 0, "lat": 0}})).unwrap();
    let said = |s: &Session, mark: u64| s.notices_since(mark).iter().any(|n| n.text.contains("past the page's"));
    // Widened on the frame's middle it runs past both edges, wherever its stored box is.
    let mark = s.notice_mark();
    update(&mut s, id, json!({"w": 800, "x": 1})).unwrap();
    assert!(said(&s, mark), "{:?}", s.notices);
    // And a layout resized under it says the same, and the notice is the page's own.
    update(&mut s, id, json!({"w": 10})).unwrap();
    update(&mut s, id, json!({"w": 800})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.page", &json!({"width": 200, "height": 100})).unwrap();
    assert!(said(&s, mark), "{:?}", s.notices);
}

#[test]
fn a_region_says_what_is_cut_where_an_anchored_element_is_drawn() {
    let (mut s, frame, id) = with_rectangle();
    s.run("layout.update", &json!({"element": frame, "center": [0, 0], "scale": 1_000_000})).unwrap();
    // Stored in the page's corner, drawn 800 mm wide across the frame's middle.
    update(&mut s, id, json!({"x": 1, "y": 1, "w": 800, "h": 5, "anchor": {"frame": frame, "lon": 0, "lat": 0}})).unwrap();
    let f = s.project.layouts[0].element(frame).unwrap().clone();
    let (cx, cy) = (f.x + f.w / 2.0, f.y + f.h / 2.0);
    let li = s.project.layouts.len() - 1;
    let off = |s: &Session, mark: u64| {
        s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedOffPage)).count()
    };
    // The corner holds its stored box and nothing of what is drawn.
    let mark = s.notice_mark();
    crate::cmd::layout::layout_png(&mut s, li, 24.0, Some([0.0, 0.0, 20.0, 20.0])).unwrap();
    assert_eq!(off(&s, mark), 0, "{:?}", s.notices);
    // The frame's middle holds what is drawn.
    let mark = s.notice_mark();
    crate::cmd::layout::layout_png(&mut s, li, 24.0, Some([cx - 10.0, cy - 10.0, 20.0, 20.0])).unwrap();
    assert_eq!(off(&s, mark), 1, "{:?}", s.notices);
}

#[test]
fn a_report_says_the_anchored_elements_its_layouts_leave_out_and_draw_past_the_edge() {
    let mut s = Session::new(crate::sample::world_project());
    let mut shops = rustgis_data::Dataset::new("Shops", rustgis_data::GeometryType::Point, Vec::new());
    shops.push(Some(rustgis_data::Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))), Vec::new());
    s.map_mut().add_dataset(shops);
    s.run("layout.new", &json!({"name": "Sheet", "template": "map", "width": 120, "height": 90})).unwrap();
    let frame = s.project.layouts[0].first_frame().unwrap();
    s.run("layout.update", &json!({"element": frame, "center": [0, 0], "scale": 1_000_000})).unwrap();
    let anchor = |lon: f64| json!({"frame": frame, "lon": lon, "lat": 0});
    let gone = s.run("layout.addElement", &json!({"kind": "text", "anchor": anchor(100.0)})).unwrap()["element"].as_u64().unwrap();
    let wide = s.run("layout.addElement", &json!({"kind": "rectangle", "w": 400, "h": 5, "anchor": anchor(0.0)})).unwrap()["element"]
        .as_u64()
        .unwrap();
    update(&mut s, gone, json!({"name": "Gone"})).unwrap();
    update(&mut s, wide, json!({"name": "Wide"})).unwrap();
    s.run("report.new", &json!({"layer": "Shops", "name": "R"})).unwrap();
    s.run("report.existingTemplate", &json!({"report": "R", "layout": "Sheet", "end": true})).unwrap();
    let dir = std::env::temp_dir().join(format!("rustgis-layout-anchor-report-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mark = s.notice_mark();
    s.run("report.export", &json!({"report": "R", "path": dir.join("report.pdf"), "dpi": 24})).unwrap();
    let coded = |code| -> Vec<String> { s.notices_since(mark).iter().filter(|n| n.loss() == Some(code)).map(|n| n.text.clone()).collect() };
    let hidden = coded(rustgis_data::loss::LossCode::DroppedAnchored);
    assert!(hidden.len() == 1 && hidden[0].contains(&format!("\"Gone\" ({gone}) on layout \"Sheet\"")), "{hidden:?}");
    let off = coded(rustgis_data::loss::LossCode::DroppedOffPage);
    assert!(off.len() == 1 && off[0].contains(&format!("\"Wide\" ({wide}) on layout \"Sheet\"")), "{off:?}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_locked_element_keeps_its_anchor_until_unlocked() {
    let (mut s, frame, id) = with_rectangle();
    update(&mut s, id, json!({"anchor": {"frame": frame, "lon": 1, "lat": 2}})).unwrap();
    update(&mut s, id, json!({"locked": true})).unwrap();
    let before = s.project.layouts[0].clone();
    assert!(update(&mut s, id, json!({"anchor": null})).is_err());
    assert!(update(&mut s, id, json!({"anchor": {"lon": 5}})).is_err());
    assert_eq!(s.project.layouts[0], before, "refused, nothing changed");
    // Unlocked in the same call, it goes.
    update(&mut s, id, json!({"anchor": null, "locked": false})).unwrap();
    assert_eq!(element(&s, id).anchor, None);
}

#[test]
fn an_anchor_alone_that_moves_a_text_past_the_edge_is_told_and_one_on_the_page_is_not() {
    let (mut s, frame, _) = with_rectangle();
    s.run("layout.update", &json!({"element": frame, "center": [0, 0], "scale": 1_000_000})).unwrap();
    let add = |s: &mut Session, w: u32| {
        s.run("layout.addElement", &json!({"kind": "text", "text": "A label", "x": 10, "y": 10, "w": w, "h": 10})).unwrap()["element"]
            .as_u64()
            .unwrap()
    };
    let (small, wide) = (add(&mut s, 40), add(&mut s, 700));
    let told = |s: &Session, mark: u64, id: u64| s.notices_since(mark).iter().any(|n| n.text.contains(&format!("({id})")));
    // Centred on the frame's middle, a text 40 wide is on the page, and its ink with it.
    let mark = s.notice_mark();
    update(&mut s, small, json!({"anchor": {"frame": frame, "lon": 0, "lat": 0}})).unwrap();
    assert!(!told(&s, mark, small), "{:?}", s.notices);
    // One 700 wide, stored with its ink on the page, starts 200 mm past the left edge there: said,
    // though only the anchor changed.
    let mark = s.notice_mark();
    update(&mut s, wide, json!({"anchor": {"frame": frame, "lon": 0, "lat": 0}})).unwrap();
    assert!(told(&s, mark, wide), "{:?}", s.notices);
}

#[test]
fn moving_a_frame_says_where_the_elements_anchored_to_it_end_up() {
    let (mut s, frame, _) = with_rectangle();
    s.run("layout.update", &json!({"element": frame, "center": [0, 0], "scale": 1_000_000})).unwrap();
    let text =
        s.run("layout.addElement", &json!({"kind": "text", "text": "A label", "w": 40, "h": 10})).unwrap()["element"].as_u64().unwrap();
    let rect = with_anchor(&mut s, frame, "rectangle");
    update(&mut s, text, json!({"anchor": {"frame": frame, "lon": 0, "lat": 0}})).unwrap();
    let told = |s: &Session, mark: u64, id: u64| s.notices_since(mark).iter().any(|n| n.text.contains(&format!("({id})")));
    // A frame change that moves nothing they show is no news.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": frame, "name": "Main"})).unwrap();
    assert!(!told(&s, mark, text) && !told(&s, mark, rect), "{:?}", s.notices);
    // Moved to the page's right edge, the frame takes them past it: both are said.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": frame, "x": 280})).unwrap();
    assert!(told(&s, mark, text), "the text: {:?}", s.notices);
    assert!(told(&s, mark, rect), "the rectangle: {:?}", s.notices);
}

/// An element of `kind`, 10 mm square, anchored to the middle of `frame`; its id.
fn with_anchor(s: &mut Session, frame: u32, kind: &str) -> u64 {
    let id = s.run("layout.addElement", &json!({"kind": kind, "w": 10, "h": 10})).unwrap()["element"].as_u64().unwrap();
    update(s, id, json!({"anchor": {"frame": frame, "lon": 0, "lat": 0}})).unwrap();
    id
}

#[test]
fn a_series_index_that_cant_be_read_loses_only_the_texts_that_read_the_page() {
    let (mut s, frame, _) = with_rectangle();
    s.run("layout.update", &json!({"element": frame, "center": [0, 0], "scale": 1_000_000})).unwrap();
    let mut shops = rustgis_data::Dataset::new("Shops", rustgis_data::GeometryType::Point, Vec::new());
    shops.push(Some(rustgis_data::Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))), Vec::new());
    s.map_mut().add_dataset(shops);
    s.run("layout.series", &json!({"layer": "Shops"})).unwrap();
    let add = |s: &mut Session, text: &str, w: u32| {
        let id = s.run("layout.addElement", &json!({"kind": "text", "text": text, "x": 10, "y": 10, "w": w, "h": 10})).unwrap()["element"]
            .as_u64()
            .unwrap();
        update(s, id, json!({"anchor": {"frame": frame, "lon": 0, "lat": 0}})).unwrap();
        id
    };
    // Both stand on the frame's middle and run past the page, one reading the page's number.
    let (plain, paged) = (add(&mut s, "A label", 700), add(&mut s, "Page {page}", 700));
    // The index is windowed: the series can't be read whole.
    for layer in s.project.maps.iter_mut().flat_map(|m| m.layers.iter_mut()).filter(|l| l.name == "Shops") {
        layer.dataset.windowed = true;
    }
    let li = s.project.layouts.len() - 1;
    let mark = s.notice_mark();
    let losses = crate::cmd::layout::text_fit_losses(&mut s, li, &[plain as u32, paged as u32]);
    let measured: Vec<u32> = losses.iter().map(|l| l.id).collect();
    assert_eq!(measured, [plain as u32], "the plain text is measured, the one reading the page isn't: {:?}", s.notices);
    let said = s.notices_since(mark).iter().filter(|n| n.text.contains("Shops")).count();
    assert_eq!(said, 1, "the index is said once: {:?}", s.notices);
}

#[test]
fn moving_a_frame_says_each_kind_once_with_a_count_and_one_element_as_before() {
    let (mut s, frame, _) = with_rectangle();
    // A small frame, moved to the page's right edge, stays more than half on it while what stands on
    // its middle crosses that edge.
    s.run("layout.update", &json!({"element": frame, "center": [0, 0], "scale": 1_000_000, "x": 10, "y": 10, "w": 40, "h": 40})).unwrap();
    let edge = s.project.layouts[0].width - 22.0;
    let rect = with_anchor(&mut s, frame, "rectangle");
    let said = |s: &Session, mark: u64| s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>();
    // One element taken past the edge reads as it always has (#3389).
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": frame, "x": edge})).unwrap();
    let one = said(&s, mark);
    assert!(one.iter().any(|t| t.starts_with('"') && t.contains(&format!("({rect}) runs "))), "{one:?}");
    assert!(!one.iter().any(|t| t.contains("layout elements run")), "{one:?}");
    s.run("layout.update", &json!({"element": frame, "x": 10})).unwrap();
    // Several (#4013): one notice a kind, counted and naming them.
    let rects: Vec<u64> = std::iter::once(rect).chain((0..2).map(|_| with_anchor(&mut s, frame, "rectangle"))).collect();
    let texts: Vec<u64> = (0..3).map(|_| with_anchor(&mut s, frame, "text")).collect();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": frame, "x": edge})).unwrap();
    let many = said(&s, mark);
    let boxes: Vec<&String> = many.iter().filter(|t| t.contains("layout elements run past the page's edge")).collect();
    assert_eq!(boxes.len(), 1, "{many:?}");
    assert!(rects.iter().all(|id| boxes[0].contains(&format!("({id})"))), "{many:?}");
    let inks: Vec<&String> = many.iter().filter(|t| t.contains("texts run off the page")).collect();
    assert_eq!(inks.len(), 1, "{many:?}");
    assert!(inks[0].starts_with("3 texts ") && texts.iter().all(|id| inks[0].contains(&format!("({id})"))), "{many:?}");
    assert!(!many.iter().any(|t| t.starts_with('"') || t.starts_with("The text \"")), "no notice of its own: {many:?}");
    // A move along the edge leaves the boxes past it as they were, so they aren't said again. The
    // texts' ink is measured from the layout as it now is, so it is said again, still in one notice.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": frame, "y": 20})).unwrap();
    let again = said(&s, mark);
    assert!(!again.iter().any(|t| t.contains("layout elements run") || t.contains(&format!("({rect}) runs "))), "{again:?}");
    assert!(again.iter().filter(|t| t.contains("texts run off the page")).count() <= 1, "{again:?}");
    // The frame itself, more than half off, keeps its own notice beside the others' one.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": frame, "x": edge + 10.0})).unwrap();
    let with_frame = said(&s, mark);
    assert!(
        with_frame.iter().any(|t| t.starts_with("More than half of the map frame") && t.contains(&format!("({frame})"))),
        "{with_frame:?}"
    );
    let boxes: Vec<&String> = with_frame.iter().filter(|t| t.contains("layout elements run")).collect();
    assert_eq!(boxes.len(), 1, "{with_frame:?}");
    assert!(!boxes[0].contains(&format!("({frame})")), "{with_frame:?}");
}
