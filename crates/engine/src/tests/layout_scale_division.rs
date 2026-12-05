//! A scale bar's division asked for by its length (#3741), and its background following the bar it
//! draws.

use super::*;
use rustgis_map::layout::{Element, ElementKind};

/// A map layout whose frame is at 1:9,000, with a scale bar `w` mm wide given `params`; the bar's
/// element id.
fn barred(w: f64, params: Value) -> (Session, u32) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let frame = s.project.layouts[0].first_frame().unwrap();
    s.run("layout.update", &json!({"element": frame, "scale": 9000, "center": [-38.5, -3.75]})).unwrap();
    let mut p = params;
    for (k, v) in
        [("kind", json!("scaleBar")), ("frame", json!(frame)), ("x", json!(20)), ("y", json!(150)), ("w", json!(w)), ("h", json!(12))]
    {
        p[k] = v;
    }
    let id = s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap();
    (s, u32::try_from(id).unwrap())
}

fn bar(s: &Session, id: u32) -> &Element {
    s.project.layouts[0].element(id).unwrap()
}

/// Draws the page, failing the test if it can't: the bar's length is checked by measure, not here.
fn draws(s: &mut Session) {
    rustgis_render::svg::layout_svg(&s.project.layouts[0], &mut s.project.maps, 72.0, &Default::default()).unwrap();
}

fn warned(s: &Session, part: &str) -> bool {
    s.notices_since(0).iter().any(|n| n.text.contains(part))
}

/// Two divisions of 200 m at 1:9,000 read 0, 200 and 400 m whatever the box's width, the bar 44.4
/// mm long.
#[test]
fn a_division_asked_for_is_drawn_at_its_length() {
    for w in [50.0, 58.0, 80.0] {
        let (mut s, id) = barred(w, json!({"divisions": 2, "divisionValue": 200}));
        let ElementKind::ScaleBar { division_value, .. } = &bar(&s, id).kind else { panic!("a scale bar") };
        assert_eq!(*division_value, Some(200.0));
        draws(&mut s);
        let l = &s.project.layouts[0];
        assert_eq!(rustgis_render::layout::scale_bar_needed_width_mm(l, &s.project.maps, bar(&s, id)), None, "{w} mm holds it");
        let division = rustgis_render::layout::scale_bar_division(l, &s.project.maps, bar(&s, id)).unwrap();
        assert!((division - 200.0).abs() < 1e-6, "{division}");
    }
}

/// Too long for its box, the bar is drawn whole past its edge, and said with the width it needs.
#[test]
fn a_division_too_long_for_its_box_says_the_width_it_needs() {
    let (mut s, id) = barred(30.0, json!({"divisions": 2, "divisionValue": 200}));
    let needed = rustgis_render::layout::scale_bar_needed_width_mm(&s.project.layouts[0], &s.project.maps, bar(&s, id)).unwrap();
    // 400 m at 1:9,000 is 44.4 mm, with the room its labels take at its ends.
    assert!(needed > 44.4 && needed < 56.0, "{needed}");
    assert!(warned(&s, "its divisions need a box") && warned(&s, "drawn past its 30.0 mm box's right edge"));
    draws(&mut s);
    // Given back to the fit, it fits its box again, and the field is left out.
    s.run("layout.update", &json!({"element": id, "divisionValue": null})).unwrap();
    let saved = serde_json::to_value(&bar(&s, id).kind).unwrap();
    assert!(saved["ScaleBar"].get("division_value").is_none(), "{saved}");
}

/// A division of no length, or for another element, is refused.
#[test]
fn a_division_value_is_a_length_above_zero_for_a_scale_bar() {
    let (mut s, id) = barred(50.0, json!({}));
    for bad in [json!(0), json!(-5), json!("200"), json!(2e9), json!(1e-9)] {
        let e = s.run("layout.update", &json!({"element": id, "divisionValue": bad})).unwrap_err();
        assert!(e.contains("divisionValue is a length from 0.001 to 1e9"), "{bad}: {e}");
    }
    s.run("layout.update", &json!({"element": id, "divisionValue": 0.001})).unwrap();
    let e = s.run("layout.addElement", &json!({"kind": "text", "divisionValue": 200})).unwrap_err();
    assert!(e.contains("divisionValue"), "{e}");
    let frame = s.project.layouts[0].first_frame().unwrap();
    let e = s.run("layout.update", &json!({"element": frame, "divisionValue": 200})).unwrap_err();
    assert!(e.contains("divisionValue"), "{e}");
}

/// A bar drawn shorter than its box has the background of what it draws; one that fills its box
/// keeps its box's, unchanged.
#[test]
fn a_bars_background_follows_the_bar_it_draws() {
    let background = json!({"fill": "#FFFFFF", "padding": 1.5, "radius": 2});
    let (s, id) = barred(58.0, json!({"divisions": 2, "fit": "adjustWidth", "background": background}));
    let (l, e) = (&s.project.layouts[0], bar(&s, id));
    let k = 300.0 / 25.4;
    let (x, y, w, h) = rustgis_render::layout::drawn_background_box(l, &s.project.maps, e, k);
    let (ox, oy, ow, oh) = e.background_box();
    assert_eq!((x, y, h), (ox, oy, oh), "from the box's left edge, its height");
    assert!(w < ow - 5.0, "the bar's own width: {w} of {ow}");
    // The default fit fills its box: its background is the box's.
    let (s, id) = barred(58.0, json!({"divisions": 2, "background": background}));
    let (l, e) = (&s.project.layouts[0], bar(&s, id));
    assert_eq!(rustgis_render::layout::drawn_background_box(l, &s.project.maps, e, k), e.background_box());
    // An asked length past its box takes its background with it.
    let (s, id) = barred(30.0, json!({"divisions": 2, "divisionValue": 200, "background": background}));
    let (l, e) = (&s.project.layouts[0], bar(&s, id));
    let (_, _, w, _) = rustgis_render::layout::drawn_background_box(l, &s.project.maps, e, k);
    assert!(w > e.background_box().2 + 10.0, "{w}");
}

/// A bar with a division asked for requires the capability while it has one, so an older reader
/// refuses the project instead of fitting another bar; the fixture holds one.
#[test]
fn a_division_value_requires_its_capability() {
    let requires = |s: &Session| {
        let saved = serde_json::to_value(&s.project).unwrap();
        saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-scale-bar-division-value")))
    };
    let (mut s, id) = barred(50.0, json!({"divisionValue": 250}));
    assert!(requires(&s));
    s.run("layout.update", &json!({"element": id, "divisionValue": null})).unwrap();
    assert!(!requires(&s));
    let (plain, _) = barred(50.0, json!({}));
    assert!(!requires(&plain));
    let fixture = Project::from_json(include_str!("../../../../schema/fixtures/layout_scale_bar_division_value.rgis")).unwrap();
    let saved = serde_json::to_value(&fixture).unwrap();
    assert_eq!(saved["requires"], json!(["layout-scale-bar-division-value"]));
    assert_eq!(saved["layouts"][0]["elements"][1]["kind"]["ScaleBar"]["division_value"], json!(200.0));
}

/// A hand-edited division of no length, or past the most, is brought back and counted with the
/// layout's repairs, so opening the file says so.
#[test]
fn a_saved_division_out_of_range_is_repaired_and_counted() {
    for (saved, read) in [
        (-5.0, None),
        (0.0, None),
        (5e12, Some(rustgis_map::layout::MAX_SCALE_DIVISION_VALUE)),
        (1e-9, Some(rustgis_map::layout::MIN_SCALE_DIVISION_VALUE)),
    ] {
        let (s, id) = barred(50.0, json!({}));
        let mut l = s.project.layouts[0].clone();
        let Some(ElementKind::ScaleBar { division_value, .. }) = l.elements.iter_mut().find(|e| e.id == id).map(|e| &mut e.kind) else {
            panic!("a scale bar")
        };
        *division_value = Some(saved);
        let repairs = l.clamp();
        assert_eq!(repairs.elements_adjusted, 1, "{saved}");
        let Some(ElementKind::ScaleBar { division_value, .. }) = l.element(id).map(|e| &e.kind) else { panic!("a scale bar") };
        assert_eq!(*division_value, read, "{saved}");
    }
}

/// Clearing a division is a change: a locked bar refuses it until unlocked, and a profile is
/// refused the key even null.
#[test]
fn clearing_a_division_is_a_change_a_locked_bar_refuses() {
    let (mut s, id) = barred(50.0, json!({"divisionValue": 250}));
    s.run("layout.update", &json!({"element": id, "locked": true})).unwrap();
    assert!(s.run("layout.update", &json!({"element": id, "divisionValue": null})).is_err());
    let ElementKind::ScaleBar { division_value, .. } = &bar(&s, id).kind else { panic!("a scale bar") };
    assert_eq!(*division_value, Some(250.0), "kept while locked");
    s.run("layout.update", &json!({"element": id, "divisionValue": null, "locked": false})).unwrap();
    let ElementKind::ScaleBar { division_value, .. } = &bar(&s, id).kind else { panic!("a scale bar") };
    assert_eq!(*division_value, None);
    let e = s.run("layout.addElement", &json!({"kind": "profile", "divisionValue": null})).unwrap_err();
    assert!(e.contains("divisionValue"), "{e}");
}

/// A fit given with a division asked for by length isn't read, and said; a division alone, or a
/// fit alone, says nothing of it.
#[test]
fn a_fit_beside_a_division_length_is_said_unread() {
    let unread = |s: &Session| warned(s, "fit isn't read while divisionValue is given");
    let (s, _) = barred(50.0, json!({"divisionValue": 200, "fit": "adjustWidth"}));
    assert!(unread(&s));
    let (s, id) = barred(50.0, json!({"divisionValue": 200}));
    assert!(!unread(&s));
    let mut s = s;
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "fit": "adjustDivision"})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("fit isn't read")));
    let (s, _) = barred(50.0, json!({"fit": "adjustWidth"}));
    assert!(!unread(&s));
    let mut s = world();
    s.run("layout.publication", &json!({"scaleBar": {"divisionValue": 500, "fit": "adjustWidth"}})).unwrap();
    assert!(unread(&s));
}

/// A bar drawn past its box keeps its own unit label whole: the label goes with the bar, not
/// shortened to the box it has left. The renderer says every unit label it shortens or leaves out
/// (`unit_cut`, a cut text), so no such notice is no cut.
#[test]
fn a_bar_past_its_box_says_no_unit_label_cut() {
    let (s, _) = barred(30.0, json!({"divisions": 2, "divisionValue": 200, "unitLabel": "metres", "unitLabelPosition": "afterLabels"}));
    let unit = s.notices_since(0).iter().filter(|n| n.text.contains("unit label")).count();
    assert_eq!(unit, 0, "{:?}", s.notices_since(0).iter().map(|n| &n.text).collect::<Vec<_>>());
}

/// `layout.publication`'s `scaleBar` takes a division length too: its bar keeps it.
#[test]
fn a_publication_bar_keeps_the_division_asked_for() {
    let mut s = world();
    s.run("layout.publication", &json!({"scaleBar": {"divisionValue": 500}})).unwrap();
    let l = s.project.layouts.last().unwrap();
    let values: Vec<Option<f64>> = l
        .elements
        .iter()
        .filter_map(|e| match &e.kind {
            ElementKind::ScaleBar { division_value, .. } => Some(*division_value),
            _ => None,
        })
        .collect();
    assert_eq!(values, vec![Some(500.0)]);
}

/// A publication's bar whose asked divisions outrun the box the sheet gives it says so, as
/// `layout.addElement` and `layout.update` do.
#[test]
fn a_publication_bar_past_its_box_says_so() {
    let mut s = world();
    s.run("layout.publication", &json!({"scaleBar": {"divisionValue": 2e7}})).unwrap();
    assert!(warned(&s, "its divisions need a box"), "{:?}", s.notices_since(0).iter().map(|n| &n.text).collect::<Vec<_>>());
    let mut s = world();
    s.run("layout.publication", &json!({"scaleBar": {"divisionValue": 1}})).unwrap();
    assert!(!warned(&s, "its divisions need a box"));
}

/// A bar of asked divisions that fits its box, its frame zoomed in past it: the frame's change
/// says the width the bar now needs; zoomed out again, nothing more is said.
#[test]
fn a_frame_zoomed_past_a_fixed_bar_says_the_width_it_needs() {
    let (mut s, _) = barred(80.0, json!({"divisions": 2, "divisionValue": 200}));
    let frame = s.project.layouts[0].first_frame().unwrap();
    let before = s.notice_mark();
    assert!(!warned(&s, "its divisions need a box"));
    s.run("layout.update", &json!({"element": frame, "scale": 3000})).unwrap();
    assert!(s.notices_since(before).iter().any(|n| n.text.contains("its divisions need a box")));
    let after = s.notice_mark();
    s.run("layout.update", &json!({"element": frame, "scale": 9000})).unwrap();
    assert!(!s.notices_since(after).iter().any(|n| n.text.contains("its divisions need a box")));
}

/// Two such bars on one frame, both past their boxes after a zoom: one notice, with their count.
#[test]
fn two_fixed_bars_past_their_boxes_are_said_once() {
    let (mut s, _) = barred(80.0, json!({"divisions": 2, "divisionValue": 200}));
    let frame = s.project.layouts[0].first_frame().unwrap();
    let p = json!({"kind": "scaleBar", "frame": frame, "x": 20, "y": 170, "w": 80, "h": 12, "divisions": 2, "divisionValue": 200});
    s.run("layout.addElement", &p).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": frame, "scale": 3000})).unwrap();
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).filter(|t| t.contains("need")).collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("2 scale bars' divisions need wider boxes"), "{said:?}");
}
