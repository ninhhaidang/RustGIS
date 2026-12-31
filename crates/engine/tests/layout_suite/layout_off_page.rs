//! Layout elements past the page's edge (#3389): a plain notice where one is placed, moved or
//! resized there, or where the page shrinks under it, and `dropped.off-page` where an export cuts
//! or leaves it out.

use super::*;
use rustgis_data::loss::LossCode;

fn blank() -> Session {
    let mut s = new_session(Project::default());
    s.run("layout.new", &json!({"template": "blank", "width": 120, "height": 90})).unwrap();
    s
}

fn off_page_notes(s: &Session) -> Vec<&rustgis_engine::Notice> {
    s.notices.iter().filter(|n| n.text.contains("past the page's") || n.text.contains("off the page")).collect()
}

#[test]
fn an_element_placed_past_the_edge_is_told_how_far_and_one_inside_is_not() {
    let mut s = blank();
    s.notices.clear();
    let line =
        s.run("layout.addElement", &json!({"kind": "line", "x": 80, "y": 40, "w": 80.3, "h": 4, "dir": "horizontal"})).unwrap()["element"]
            .clone();
    let notes = off_page_notes(&s);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].text.contains(&format!("({line}) runs 40.3 mm past the page's right edge, so an export cuts it there")),
        "{}",
        notes[0].text
    );
    assert_eq!(notes[0].loss(), None, "nothing is lost until it is exported");

    s.notices.clear();
    s.run("layout.addElement", &json!({"kind": "rectangle", "x": 10, "y": 10, "w": 30, "h": 20})).unwrap();
    assert!(off_page_notes(&s).is_empty(), "{:?}", s.notices);

    // Moved inside, it isn't said; moved wholly off, it is left out.
    s.notices.clear();
    s.run("layout.update", &json!({"element": line, "x": 10, "w": 50})).unwrap();
    assert!(off_page_notes(&s).is_empty(), "{:?}", s.notices);
    s.run("layout.update", &json!({"element": line, "x": 200})).unwrap();
    let notes = off_page_notes(&s);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].text.contains("is off the page, so an export leaves it out"), "{}", notes[0].text);
    // A change that doesn't move it says nothing again.
    s.notices.clear();
    s.run("layout.update", &json!({"element": line, "name": "Rule"})).unwrap();
    assert!(off_page_notes(&s).is_empty(), "{:?}", s.notices);
    // A copy of it is told too.
    s.run("layout.duplicateElement", &json!({"element": line})).unwrap();
    assert_eq!(off_page_notes(&s).len(), 1, "{:?}", s.notices);
}

#[test]
fn a_page_turned_under_its_elements_says_which_run_off_it() {
    let mut s = blank();
    let wide = s.run("layout.addElement", &json!({"kind": "rectangle", "x": 10, "y": 10, "w": 100, "h": 20})).unwrap()["element"].clone();
    s.run("layout.update", &json!({"element": wide, "name": "Band"})).unwrap();
    s.run("layout.addElement", &json!({"kind": "rectangle", "x": 10, "y": 40, "w": 20, "h": 20})).unwrap();
    s.notices.clear();
    s.run("layout.page", &json!({"orientation": "portrait"})).unwrap();
    let notes = off_page_notes(&s);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].text.starts_with("1 layout element runs past the page's edge"), "{}", notes[0].text);
    assert!(notes[0].text.contains(&format!("\"Band\" ({wide})")), "{}", notes[0].text);
    // The same size again says nothing.
    s.notices.clear();
    s.run("layout.page", &json!({"orientation": "portrait"})).unwrap();
    assert!(off_page_notes(&s).is_empty(), "{:?}", s.notices);
}

#[test]
fn an_export_says_what_it_cuts_at_the_edge_with_its_code_and_a_clean_one_does_not() {
    let mut s = blank();
    let dir = std::env::temp_dir().join(format!("rustgis-layout-off-page-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let a = s.run("layout.addElement", &json!({"kind": "rectangle", "x": 100, "y": 10, "w": 40, "h": 20})).unwrap()["element"].clone();
    let b = s.run("layout.addElement", &json!({"kind": "ellipse", "x": 300, "y": 10, "w": 20, "h": 20})).unwrap()["element"].clone();
    for clean in [false, true] {
        if clean {
            s.run("layout.update", &json!({"element": a, "x": 10})).unwrap();
            s.run("layout.update", &json!({"element": b, "x": 60})).unwrap();
        }
        for ext in ["png", "pdf", "svg"] {
            s.notices.clear();
            s.run("layout.export", &json!({"path": dir.join(format!("page.{ext}")), "dpi": 48})).unwrap();
            let coded: Vec<_> = s.notices.iter().filter(|n| n.loss() == Some(LossCode::DroppedOffPage)).collect();
            if clean {
                assert!(coded.is_empty(), "{ext}: {coded:?}");
            } else {
                assert_eq!(coded.len(), 1, "{ext}: {:?}", s.notices);
                let note = &coded[0].text;
                assert!(note.starts_with("2 layout elements run past the page's edge"), "{ext}: {note}");
                assert!(note.contains(&format!("({a})")) && note.contains(&format!("({b})")), "{ext}: {note}");
            }
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Notices about element `id` past the page's edge.
fn told_of(s: &Session, mark: u64, id: u64) -> Vec<String> {
    s.notices_since(mark)
        .iter()
        .map(|n| n.text.clone())
        .filter(|t| (t.contains("past the page's") || t.contains("off the page")) && t.contains(&format!("({id})")))
        .collect()
}

#[test]
fn an_element_shown_or_outlined_past_the_edge_is_told() {
    let mut s = blank();
    // Flush with the right edge: only an outline reaches past it.
    let rect = s
        .run("layout.addElement", &json!({"kind": "rectangle", "x": 100, "y": 10, "w": 20, "h": 20, "outline": "#00000000", "width": 4}))
        .unwrap()["element"]
        .as_u64()
        .unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": rect, "outline": "#000000"})).unwrap();
    assert_eq!(told_of(&s, mark, rect).len(), 1, "{:?}", s.notices);
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": rect, "outline": "#00000000"})).unwrap();
    assert!(told_of(&s, mark, rect).is_empty(), "{:?}", s.notices);
    // Already past the edge, a colour picked step by step isn't told again.
    s.run("layout.update", &json!({"element": rect, "outline": "#000000"})).unwrap();
    for color in ["#ff0000", "#00ff00", "#0000ff"] {
        let mark = s.notice_mark();
        s.run("layout.update", &json!({"element": rect, "outline": color, "fill": color})).unwrap();
        assert!(told_of(&s, mark, rect).is_empty(), "{color}: {:?}", s.notices);
    }
    // Hidden past the edge it isn't drawn; shown again, it is told.
    s.run("layout.update", &json!({"element": rect, "x": 110, "visible": false})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": rect, "visible": true})).unwrap();
    assert_eq!(told_of(&s, mark, rect).len(), 1, "{:?}", s.notices);
}

/// A text whose ink comes to show isn't told again when its background was already past the edge
/// the same way, nor a profile at each step of a background colour picked for it.
#[test]
fn ink_or_a_background_colour_over_one_already_past_the_edge_is_not_told_again() {
    let mut s = blank();
    let text = s
        .run(
            "layout.addElement",
            &json!({"kind": "text", "text": "Hi", "x": 110, "y": 10, "w": 30, "h": 10, "color": "#00000000", "background": {"fill": "#ffffff"}}),
        )
        .unwrap()["element"]
        .as_u64()
        .unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": text, "color": "#000000"})).unwrap();
    assert!(told_of(&s, mark, text).is_empty(), "{:?}", s.notices);
    let frame = s.run("layout.addFrame", &json!({"x": 10, "y": 10, "w": 60, "h": 40})).unwrap()["element"].as_u64().unwrap();
    let l = &mut s.project.layouts[0];
    let at = l.element(frame as u32).map(|e| (e.x, e.y, e.w, e.h)).unwrap();
    let p = rustgis_map::layout::Profile::new(frame as u32, "A".into(), "DEM".into(), rustgis_map::layout::ProfileSide::Bottom);
    let profile = u64::from(l.add("Profile", p.rect(at), rustgis_map::layout::ElementKind::Profile(p)));
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": profile, "thickness": 60})).unwrap();
    assert_eq!(told_of(&s, mark, profile).len(), 1, "{:?}", s.notices);
    for color in ["#ff0000", "#00ff00", "#0000ff"] {
        let mark = s.notice_mark();
        s.run("layout.update", &json!({"element": profile, "background": {"fill": color}})).unwrap();
        assert!(told_of(&s, mark, profile).is_empty(), "{color}: {:?}", s.notices);
    }
}

#[test]
fn a_frame_and_its_profile_placed_or_moved_past_the_edge_are_told() {
    let mut s = blank();
    let mark = s.notice_mark();
    let frame = s.run("layout.addFrame", &json!({"x": 100, "y": 10, "w": 60, "h": 40})).unwrap()["element"].as_u64().unwrap();
    assert_eq!(told_of(&s, mark, frame).len(), 1, "{:?}", s.notices);
    s.run("layout.update", &json!({"element": frame, "x": 10, "y": 10, "w": 60, "h": 40})).unwrap();
    let l = &mut s.project.layouts[0];
    let at = l.element(frame as u32).map(|e| (e.x, e.y, e.w, e.h)).unwrap();
    let p = rustgis_map::layout::Profile::new(frame as u32, "A".into(), "DEM".into(), rustgis_map::layout::ProfileSide::Bottom);
    let profile = u64::from(l.add("Profile", p.rect(at), rustgis_map::layout::ElementKind::Profile(p)));
    // The frame moved to the page's foot takes its profile past it.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": frame, "y": 48})).unwrap();
    assert!(told_of(&s, mark, frame).is_empty(), "the frame is on the page: {:?}", s.notices);
    assert_eq!(told_of(&s, mark, profile).len(), 1, "{:?}", s.notices);
    // Its own thickness, too.
    s.run("layout.update", &json!({"element": frame, "y": 10})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": profile, "thickness": 60})).unwrap();
    assert_eq!(told_of(&s, mark, profile).len(), 1, "{:?}", s.notices);
}

#[test]
fn a_series_a_report_and_a_region_say_what_they_cut() {
    isolate();
    let mut s = new_session(rustgis_engine::sample::world_project());
    let mut shops = rustgis_data::Dataset::new("Shops", rustgis_data::GeometryType::Point, Vec::new());
    for x in [0.0, 1.0] {
        shops.push(Some(rustgis_data::Geometry::Point(rustgis_data::Coord::new(x, 0.0))), Vec::new());
    }
    s.map_mut().add_dataset(shops);
    s.run("layout.new", &json!({"name": "Sheet", "template": "map", "width": 120, "height": 90})).unwrap();
    let li = s.project.layouts.len() - 1;
    s.run("layout.series", &json!({"layer": "Shops"})).unwrap();
    s.run("report.new", &json!({"layer": "Shops", "name": "R"})).unwrap();
    s.run("report.existingTemplate", &json!({"report": "R", "layout": "Sheet", "end": true})).unwrap();
    let rect = s.run("layout.addElement", &json!({"kind": "rectangle", "x": 100, "y": 10, "w": 40, "h": 20})).unwrap()["element"].clone();
    let dir = std::env::temp_dir().join(format!("rustgis-3389-series-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let coded = |s: &Session, mark: u64| -> Vec<String> {
        s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedOffPage)).map(|n| n.text.clone()).collect()
    };
    for clean in [false, true] {
        if clean {
            s.run("layout.update", &json!({"element": rect, "x": 10})).unwrap();
        }
        // Every page of the series, said once.
        let mark = s.notice_mark();
        s.run("layout.export", &json!({"path": dir.join("pages.pdf"), "dpi": 24, "allPages": true})).unwrap();
        let said = coded(&s, mark);
        assert_eq!(said.len(), usize::from(!clean), "{said:?}");
        // A report names the layout.
        let mark = s.notice_mark();
        s.run("report.export", &json!({"report": "R", "path": dir.join("report.pdf"), "dpi": 24})).unwrap();
        let said = coded(&s, mark);
        assert_eq!(said.len(), usize::from(!clean), "{said:?}");
        if !clean {
            assert!(said[0].starts_with("The report: 1 layout element runs past"), "{}", said[0]);
            assert!(said[0].contains("on layout \"Sheet\""), "{}", said[0]);
        }
        // A region says only what it shows.
        let mark = s.notice_mark();
        rustgis_engine::cmd::layout::layout_png(&mut s, li, 24.0, Some([0.0, 0.0, 50.0, 50.0])).unwrap();
        assert!(coded(&s, mark).is_empty(), "{:?}", coded(&s, mark));
        let mark = s.notice_mark();
        rustgis_engine::cmd::layout::layout_png(&mut s, li, 24.0, Some([90.0, 0.0, 30.0, 50.0])).unwrap();
        assert_eq!(coded(&s, mark).len(), usize::from(!clean), "{:?}", coded(&s, mark));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_colorbar_turned_or_a_text_rotated_past_the_edge_is_told() {
    isolate();
    let mut s = new_session(sample::world_project());
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    s.run("layout.new", &json!({"template": "blank", "width": 120, "height": 90})).unwrap();
    s.run("layout.addFrame", &json!({"x": 10, "y": 10, "w": 60, "h": 50})).unwrap();
    // Upright, 10 wide and 60 tall, 10 mm in from the right edge; turned flat it runs 40 mm past.
    let bar = s
        .run("layout.addElement", &json!({"kind": "colorbar", "x": 100, "y": 10, "w": 10, "h": 60, "orientation": "vertical"}))
        .unwrap()["element"]
        .as_u64()
        .unwrap();
    assert!(told_of(&s, 0, bar).is_empty(), "{:?}", s.notices);
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": bar, "orientation": "horizontal"})).unwrap();
    let told = told_of(&s, mark, bar);
    assert!(told.len() == 1 && told[0].contains("runs 40 mm past the page's right edge"), "{told:?}");
    // A text 10 wide and 40 tall on a background, 5 mm in from the right edge: turned a quarter
    // it runs 10 mm past.
    let text = s
        .run("layout.addElement", &json!({"kind": "text", "text": "T", "x": 105, "y": 20, "w": 10, "h": 40, "background": {}}))
        .unwrap()["element"]
        .as_u64()
        .unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": text, "rotation": 90})).unwrap();
    let told = told_of(&s, mark, text);
    // Its ink is said too, as it is laid out (`say_text_fit`).
    assert_eq!(told.iter().filter(|t| t.contains("runs 10 mm past the page's right edge")).count(), 1, "{told:?}");
}

#[test]
fn a_polygon_overflow_warns_only_in_the_preview_region_that_shows_it() {
    let mut s = blank();
    s.run(
        "layout.addElement",
        &json!({"kind":"text", "x":10,"y":10,"w":20,"h":10,"size":12,
        "text":"A paragraph that needs a much larger boundary to fit all its words.",
        "flowPolygon":[[0,0],[1,0],[1,1],[0,1]]}),
    )
    .unwrap();
    for (x, warning) in [(60., false), (0., true)] {
        let mark = s.notice_mark();
        rustgis_engine::cmd::layout::layout_png(&mut s, 0, 48., Some([x, 0., 50., 50.])).unwrap();
        assert_eq!(s.notices_since(mark).iter().any(|n| n.text.contains("Text is cut off")), warning);
    }
}

#[test]
fn polygon_clear_respects_locks_and_checks_the_restored_box() {
    let mut s = blank();
    let id = s
        .run(
            "layout.addElement",
            &json!({"kind":"text", "w":40,"h":10,"size":12,
        "text":"first\nsecond\nthird\nfourth\nfifth","flowPolygon":[[0,0],[1,0],[1,1],[0,1]]}),
        )
        .unwrap()["element"]
        .clone();
    s.run("layout.update", &json!({"element":id,"locked":true})).unwrap();
    let clear = json!({"element":id,"flowPolygon":null});
    let before = s.project.layouts[0].clone();
    assert!(s.run("layout.update", &clear).unwrap_err().contains("locked"));
    assert_eq!(s.project.layouts[0], before);
    s.run("layout.update", &json!({"element":id,"locked":false})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &clear).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("make the box taller")));
}

#[test]
fn polygon_ink_rechecks_only_visible_effects() {
    let mut s = blank();
    let id = s
        .run(
            "layout.addElement",
            &json!({"kind":"text","text":"M","size":12,"w":40,"h":7,
        "flowPolygon":[[0,0],[1,0],[1,1],[0,1]]}),
        )
        .unwrap()["element"]
        .clone();
    for (mut change, overflow) in [
        (json!({"outline":{"color":"#00000000","width":5}}), false),
        (json!({"outline":{"color":"#000000","width":5}}), true),
        (json!({"outline":null}), false),
        (json!({"halo":true,"haloWidth":10}), true),
        (json!({"haloColor":"#ffffff00"}), false),
        (json!({"haloColor":null}), true),
    ] {
        change["element"] = id.clone();
        let mark = s.notice_mark();
        s.run("layout.update", &change).unwrap();
        assert_eq!(s.notices_since(mark).iter().any(|n| n.text.contains("1 unplaced word")), overflow, "{change}");
        let mark = s.notice_mark();
        rustgis_engine::cmd::layout::layout_png(&mut s, 0, 96., None).unwrap();
        assert_eq!(s.notices_since(mark).iter().any(|n| n.text.contains("Text is cut off")), overflow, "{change}");
    }
}
