//! `layout.align` and `layout.distribute` line up and space a layout's elements (#6545).

use super::*;

/// A blank layout with a rectangle at each (x, y, w, h), and their ids.
fn boxes(s: &mut Session, at: &[(f64, f64, f64, f64)]) -> Vec<u64> {
    s.run("layout.new", &json!({"name": "L", "template": "blank"})).unwrap();
    at.iter()
        .map(|&(x, y, w, h)| {
            s.run("layout.addElement", &json!({"kind": "rectangle", "x": x, "y": y, "w": w, "h": h})).unwrap()["element"].as_u64().unwrap()
        })
        .collect()
}

/// The layout the test made, the open one.
fn lay(s: &Session) -> &rustgis_engine::map::layout::Layout {
    &s.project.layouts[s.active_layout.unwrap()]
}

fn xy(s: &Session, id: u64) -> (f64, f64) {
    let e = lay(s).element(u32::try_from(id).unwrap()).unwrap();
    (e.x, e.y)
}

#[test]
fn align_lines_elements_up_with_the_selection_or_the_page() {
    let mut s = world();
    let id = boxes(&mut s, &[(10.0, 10.0, 20.0, 10.0), (50.0, 40.0, 40.0, 10.0), (30.0, 70.0, 10.0, 10.0)]);
    let mark = s.notice_mark();
    let r = s.run("layout.align", &json!({"elements": id, "to": "right"})).unwrap();
    // The answer lists what moved: the first and third boxes move to the second's right edge; the second stays.
    let moved: Vec<u64> = r["moved"].as_array().unwrap().iter().map(|m| m["element"].as_u64().unwrap()).collect();
    assert_eq!(moved, [id[0], id[2]]);
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("not moved on their own")), "nothing was kept, nothing is said");
    assert_eq!([xy(&s, id[0]).0, xy(&s, id[1]).0, xy(&s, id[2]).0], [70.0, 50.0, 80.0]);
    s.run("layout.align", &json!({"elements": id, "to": "middle", "relativeTo": "page"})).unwrap();
    let h = lay(&s).height;
    assert_eq!(xy(&s, id[1]).1, (h - 10.0) / 2.0);
    // Names work as ids do.
    let name = lay(&s).element(u32::try_from(id[0]).unwrap()).unwrap().name.clone();
    s.run("layout.align", &json!({"elements": [name, id[1]], "to": "left"})).unwrap();
    assert_eq!(xy(&s, id[0]).0, xy(&s, id[1]).0);
}

#[test]
fn align_refuses_what_it_cannot_line_up() {
    let mut s = world();
    let id = boxes(&mut s, &[(10.0, 10.0, 20.0, 10.0), (50.0, 40.0, 40.0, 10.0)]);
    let before = lay(&s).clone();
    for bad in [
        json!({"elements": [id[0]], "to": "left"}),
        json!({"elements": id, "to": "side"}),
        json!({"elements": [999, id[0]], "to": "left"}),
        json!({"elements": [], "to": "left", "relativeTo": "page"}),
        // More entries than the layout has elements: refused before any name is looked up.
        json!({"elements": vec![id[0]; 1000], "to": "left", "relativeTo": "page"}),
        json!({"elements": id, "to": "left", "relativeTo": "desk"}),
        // A wrong type is refused, not taken for a default.
        json!({"elements": id, "to": "left", "relativeTo": 5}),
    ] {
        assert!(s.run("layout.align", &bad).is_err(), "{bad}");
    }
    assert_eq!(*lay(&s), before);
    // A repeated id counts once: two entries of one element line it up with the page.
    s.run("layout.align", &json!({"elements": [id[0], id[0]], "to": "left", "relativeTo": "page"})).unwrap();
    assert_eq!(xy(&s, id[0]).0, 0.0);
}

#[test]
fn a_locked_element_stays_marks_the_edge_and_is_said() {
    let mut s = world();
    let id = boxes(&mut s, &[(10.0, 0.0, 10.0, 10.0), (50.0, 20.0, 10.0, 10.0)]);
    s.run("layout.update", &json!({"element": id[0], "locked": true})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.align", &json!({"elements": id, "to": "left"})).unwrap();
    assert_eq!((xy(&s, id[0]).0, xy(&s, id[1]).0), (10.0, 10.0));
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("not moved on their own") && n.text.contains("locked")));
}

#[test]
fn distribute_spaces_the_gaps_or_the_centres_evenly() {
    let mut s = world();
    let id = boxes(&mut s, &[(0.0, 0.0, 10.0, 10.0), (15.0, 0.0, 30.0, 10.0), (80.0, 0.0, 20.0, 10.0)]);
    s.run("layout.distribute", &json!({"elements": id, "axis": "horizontal"})).unwrap();
    // 100 − 60 of widths leaves two gaps of 20.
    assert_eq!(xy(&s, id[1]).0, 30.0);
    s.run("layout.distribute", &json!({"elements": id, "axis": "horizontal", "by": "centers"})).unwrap();
    // Centres at 5 and 90: the middle one's at 47.5.
    assert_eq!(xy(&s, id[1]).0, 32.5);
    assert!(s.run("layout.distribute", &json!({"elements": [id[0], id[1]], "axis": "horizontal"})).is_err());
}

#[test]
fn distribute_keeps_a_wide_box_that_starts_early_from_turning_the_gap_negative() {
    let mut s = world();
    // The second box reaches further right (100) than the third (60); the row ends at 100.
    let id = boxes(&mut s, &[(0.0, 0.0, 10.0, 10.0), (20.0, 0.0, 80.0, 10.0), (50.0, 0.0, 10.0, 10.0)]);
    s.run("layout.distribute", &json!({"elements": id, "axis": "horizontal"})).unwrap();
    let starts: Vec<f64> = id.iter().map(|&i| xy(&s, i).0).collect();
    // 100 − 100 of widths leaves no room: the boxes sit edge to edge, in their order.
    assert_eq!(starts, [0.0, 10.0, 90.0]);
    // Wider together than the row they span: refused, nothing moved.
    let id = boxes(&mut s, &[(0.0, 0.0, 60.0, 10.0), (10.0, 0.0, 60.0, 10.0), (20.0, 0.0, 60.0, 10.0)]);
    let before = lay(&s).clone();
    assert!(s.run("layout.distribute", &json!({"elements": id, "axis": "horizontal"})).is_err());
    assert_eq!(*lay(&s), before);
}

#[test]
fn distribute_by_centres_takes_the_row_ends_by_centre() {
    let mut s = world();
    // The wide second box starts early but its centre (55) is the furthest right.
    let id = boxes(&mut s, &[(0.0, 0.0, 10.0, 10.0), (5.0, 0.0, 100.0, 10.0), (40.0, 0.0, 10.0, 10.0)]);
    s.run("layout.distribute", &json!({"elements": id, "axis": "horizontal", "by": "centers"})).unwrap();
    // Centres 5, 55 stay at the ends; the narrow box goes to the middle, 30.
    assert_eq!([xy(&s, id[0]).0, xy(&s, id[1]).0, xy(&s, id[2]).0], [0.0, 5.0, 25.0]);
}

#[test]
fn a_call_that_moves_nothing_is_no_step_to_undo() {
    let mut s = world();
    let id = boxes(&mut s, &[(10.0, 0.0, 10.0, 10.0), (10.0, 20.0, 10.0, 10.0)]);
    let (before, steps) = (lay(&s).clone(), s.undo_depth());
    s.run("layout.align", &json!({"elements": id, "to": "left"})).unwrap();
    assert_eq!((lay(&s).clone(), s.undo_depth()), (before.clone(), steps));
    s.run("layout.align", &json!({"elements": id, "to": "centerH", "relativeTo": "page"})).unwrap();
    assert_ne!(*lay(&s), before);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(*lay(&s), before);
}

#[test]
fn an_anchored_element_is_left_out_and_does_not_mark_the_edge() {
    let mut s = world();
    let id = boxes(&mut s, &[(10.0, 0.0, 10.0, 10.0), (60.0, 20.0, 10.0, 10.0), (90.0, 40.0, 10.0, 10.0)]);
    let frame = s.run("layout.addFrame", &json!({"x": 100, "y": 100, "w": 50, "h": 50})).unwrap()["element"].clone();
    // Where it is drawn is where the frame's map shows the place, not where its own box sits.
    s.run("layout.update", &json!({"element": id[0], "anchor": {"frame": frame, "lon": 0, "lat": 0}})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.align", &json!({"elements": id, "to": "left"})).unwrap();
    // The other two line up with each other (60), not with the anchored one (10), which stays.
    assert_eq!([xy(&s, id[0]).0, xy(&s, id[1]).0, xy(&s, id[2]).0], [10.0, 60.0, 60.0]);
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("not moved on their own") && n.text.contains("frame's map")));
}

#[test]
fn every_element_kept_is_said_once_with_at_most_five_names() {
    let mut s = world();
    // A locked one and an anchored one with two that move: one notice names both kept, each with its reason.
    let id = boxes(&mut s, &[(10.0, 0.0, 10.0, 10.0), (60.0, 20.0, 10.0, 10.0), (90.0, 40.0, 10.0, 10.0), (30.0, 60.0, 10.0, 10.0)]);
    let frame = s.run("layout.addFrame", &json!({"x": 100, "y": 100, "w": 50, "h": 50})).unwrap()["element"].clone();
    s.run("layout.update", &json!({"element": id[0], "anchor": {"frame": frame, "lon": 0, "lat": 0}})).unwrap();
    s.run("layout.update", &json!({"element": id[1], "locked": true})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.align", &json!({"elements": id, "to": "left"})).unwrap();
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("not moved on their own")).collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("layout.align: 2 element(s)") && said[0].contains("locked") && said[0].contains("frame's map"), "{said:?}");
    // Seven locked ones and two that move: the count is seven, the names five, and the rest are "…".
    let id = boxes(&mut s, &(0..9).map(|i| (10.0 * f64::from(i), 10.0 * f64::from(i), 5.0, 5.0)).collect::<Vec<_>>());
    for &i in &id[..7] {
        s.run("layout.update", &json!({"element": i, "locked": true})).unwrap();
    }
    let mark = s.notice_mark();
    s.run("layout.align", &json!({"elements": id, "to": "left"})).unwrap();
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("not moved on their own")).collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("7 element(s)") && said[0].matches("(it is locked)").count() == 5 && said[0].ends_with(", …"), "{said:?}");
}

#[test]
fn a_move_that_takes_an_element_past_the_page_says_so() {
    let mut s = world();
    let id = boxes(&mut s, &[(10.0, 10.0, 20.0, 10.0), (50.0, 40.0, 20.0, 10.0)]);
    let page = lay(&s).width;
    let mark = s.notice_mark();
    s.run("layout.align", &json!({"elements": id, "to": "left"})).unwrap();
    assert!(s.notices_since(mark).is_empty(), "moving inside the page says nothing");
    // A box wider than the page can't line up with it without running off one edge.
    s.run("layout.update", &json!({"element": id[1], "w": page + 50.0})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.align", &json!({"elements": [id[1]], "to": "right", "relativeTo": "page"})).unwrap();
    assert!(!s.notices_since(mark).is_empty(), "the element now runs off the left edge");
}

#[test]
fn a_move_out_of_the_supported_range_is_refused_whole() {
    let mut s = world();
    // Lining the small box up with the right edge of the wide one would put it at x = 9989.
    let id = boxes(&mut s, &[(4999.0, 0.0, 5000.0, 10.0), (0.0, 20.0, 10.0, 10.0), (100.0, 40.0, 10.0, 10.0)]);
    let before = lay(&s).clone();
    let e = s.run("layout.align", &json!({"elements": id, "to": "right"})).unwrap_err();
    assert!(e.to_string().contains("5000"), "{e}");
    assert_eq!(*lay(&s), before, "a refused call moves nothing");
    // One that moves first and a later one that can't: the first goes back too.
    let id = boxes(&mut s, &[(0.0, 0.0, 10.0, 10.0), (4999.0, 20.0, 5000.0, 10.0), (0.0, 40.0, 10.0, 10.0)]);
    let before = lay(&s).clone();
    assert!(s.run("layout.align", &json!({"elements": [id[0], id[1], id[2]], "to": "right"})).is_err());
    assert_eq!(*lay(&s), before);
}

#[test]
fn a_shift_that_moves_nothing_is_not_refused_for_its_range() {
    let mut s = world();
    // Both right edges are 9999.2 (5000 + 4999.2): the float shift onto the limit is under 1e-9, and must not be refused for its range.
    let id = boxes(&mut s, &[(5000.0, 0.0, 4999.2, 10.0), (5000.0, 20.0, 4999.2, 10.0)]);
    let r = s.run("layout.align", &json!({"elements": id, "to": "right"})).unwrap();
    assert!(r["moved"].as_array().unwrap().is_empty());
}

#[test]
fn distribute_is_one_undo_step() {
    let mut s = world();
    let id = boxes(&mut s, &[(0.0, 0.0, 10.0, 10.0), (15.0, 0.0, 30.0, 10.0), (80.0, 0.0, 20.0, 10.0)]);
    let (before, steps) = (lay(&s).clone(), s.undo_depth());
    s.run("layout.distribute", &json!({"elements": id, "axis": "horizontal", "by": "centers"})).unwrap();
    assert_eq!(s.undo_depth(), steps + 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(*lay(&s), before);
    assert!(s.run("layout.distribute", &json!({"elements": id, "axis": "horizontal", "by": true})).is_err());
}

#[test]
fn a_text_whose_ink_the_move_takes_past_the_page_is_said() {
    let mut s = world();
    let id = boxes(&mut s, &[(10.0, 10.0, 20.0, 10.0), (50.0, 40.0, 20.0, 10.0)]);
    let text = |s: &mut Session, text: &str| {
        let at = json!({"kind": "text", "text": text, "size": 12, "x": 10, "y": 60, "w": 20, "h": 10});
        s.run("layout.addElement", &at).unwrap()["element"].as_u64().unwrap()
    };
    // Its line is far wider than its box, so at the page's right edge the box fits and the ink doesn't.
    let (long, short) = (text(&mut s, "A line much wider than its box"), text(&mut s, "i"));
    let told = |s: &Session, mark| s.notices_since(mark).iter().filter(|n| n.text.contains("runs off the page")).count();
    let mark = s.notice_mark();
    s.run("layout.align", &json!({"elements": [short], "to": "right", "relativeTo": "page"})).unwrap();
    assert_eq!(told(&s, mark), 0, "{:?}", s.notices);
    let mark = s.notice_mark();
    s.run("layout.align", &json!({"elements": [long], "to": "right", "relativeTo": "page"})).unwrap();
    assert_eq!(told(&s, mark), 1, "{:?}", s.notices);
    // One that stays says nothing again, whatever else the call moves.
    let mark = s.notice_mark();
    let r = s.run("layout.align", &json!({"elements": [long, id[0]], "to": "right"})).unwrap();
    assert_eq!((r["moved"].as_array().unwrap().len(), &r["moved"][0]["element"]), (1, &json!(id[0])));
    assert_eq!(told(&s, mark), 0, "{:?}", s.notices);
}

#[test]
fn a_text_anchored_to_a_moved_frame_is_measured_where_it_is_drawn() {
    let mut s = world();
    boxes(&mut s, &[]);
    let frame = s.run("layout.addFrame", &json!({"x": 10, "y": 100, "w": 50, "h": 50})).unwrap()["element"].clone();
    let words = json!({"kind": "text", "text": "A line much wider than its box, drawn from the frame's middle", "size": 12, "x": 10, "y": 60, "w": 20, "h": 10});
    let text = s.run("layout.addElement", &words).unwrap()["element"].clone();
    let centre = match &lay(&s).element(u32::try_from(frame.as_u64().unwrap()).unwrap()).unwrap().kind {
        rustgis_engine::map::layout::ElementKind::MapFrame { center, .. } => *center,
        _ => unreachable!(),
    };
    s.run("layout.update", &json!({"element": text, "anchor": {"frame": frame, "lon": centre.x, "lat": centre.y}})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.align", &json!({"elements": [frame], "to": "right", "relativeTo": "page"})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("runs off the page")), "{:?}", s.notices);
}

#[test]
fn a_turned_element_lines_up_by_the_box_its_turn_takes_up() {
    let mut s = world();
    let id = boxes(&mut s, &[(50.0, 50.0, 40.0, 10.0), (100.0, 80.0, 10.0, 10.0)]);
    s.run("layout.update", &json!({"element": id[0], "rotation": 90})).unwrap();
    s.run("layout.align", &json!({"elements": [id[0]], "to": "left", "relativeTo": "page"})).unwrap();
    // A quarter turn stands the 40 x 10 box up, 10 wide about the same centre: its own x is 15 mm left of that.
    assert!((xy(&s, id[0]).0 + 15.0).abs() < 1e-9, "{:?}", xy(&s, id[0]));
    assert!(lay(&s).element(u32::try_from(id[0]).unwrap()).unwrap().bounds().0.abs() < 1e-9);
}

#[test]
fn a_profile_beside_its_frame_goes_with_it_and_is_listed() {
    use rustgis_engine::map::layout::{ElementKind, Profile, ProfileSide};
    let mut s = world();
    let id = boxes(&mut s, &[(100.0, 10.0, 20.0, 10.0)]);
    let frame = s.run("layout.addFrame", &json!({"x": 20, "y": 40, "w": 60, "h": 40})).unwrap()["element"].as_u64().unwrap();
    let li = s.active_layout.unwrap();
    let l = &mut s.project.layouts[li];
    let p = Profile::new(u32::try_from(frame).unwrap(), "A".into(), "DEM".into(), ProfileSide::Bottom);
    let profile = u64::from(l.add("Profile", p.rect((20.0, 40.0, 60.0, 40.0)), ElementKind::Profile(p)));
    let (at, steps) = (xy(&s, profile), s.undo_depth());
    // On its own it stays where its frame puts it, and doesn't mark the edge.
    let mark = s.notice_mark();
    let r = s.run("layout.align", &json!({"elements": [profile, id[0]], "to": "left"})).unwrap();
    assert!(r["moved"].as_array().unwrap().is_empty() && s.undo_depth() == steps, "{r}");
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("placed by its frame")));
    // Its frame moved takes it along, and the answer lists both.
    let r = s.run("layout.align", &json!({"elements": [frame], "to": "left", "relativeTo": "page"})).unwrap();
    let moved: Vec<u64> = r["moved"].as_array().unwrap().iter().map(|m| m["element"].as_u64().unwrap()).collect();
    assert_eq!(moved, [frame, profile]);
    assert_eq!(xy(&s, profile), (at.0 - 20.0, at.1));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(xy(&s, profile), at, "one step takes both back");
}
