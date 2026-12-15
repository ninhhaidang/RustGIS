//! A line's or arrow's `length` with or without an `angle`.

use super::*;
use rustgis_map::layout::{Element, ElementKind, LineDir, LineHead};

/// A blank A4 layout in `orientation` with a `kind` added with `params`: the session and the element.
fn added(orientation: &str, kind: &str, mut params: Value) -> Result<(Session, Element), String> {
    let mut s = world();
    s.run("layout.new", &json!({"name": "t", "page": "a4", "orientation": orientation, "template": "blank"})).unwrap();
    params["kind"] = json!(kind);
    let id = s.run("layout.addElement", &params)?["element"].as_u64().unwrap();
    let e = s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == id).cloned().unwrap();
    Ok((s, e))
}

fn near(got: f64, want: f64) {
    assert!((got - want).abs() < 1e-9, "{got} is not {want}");
}

fn dir(e: &Element) -> (LineDir, LineHead) {
    match &e.kind {
        ElementKind::Line { dir, head, .. } => (*dir, *head),
        other => panic!("not a line: {other:?}"),
    }
}

#[test]
fn a_line_given_a_length_alone_is_that_long() {
    let (_, e) = added("landscape", "line", json!({"x": 20, "y": 120, "length": 200, "width": 4})).unwrap();
    near(e.w, 200.0);
    near(e.h, 6.0);
    near(e.x, 20.0);
    near(e.y, 120.0);
    assert_eq!(dir(&e).0, LineDir::Horizontal);

    // Centred on the page (297 x 210) when it isn't moved; an arrow keeps its head.
    let (_, e) = added("landscape", "arrow", json!({"length": 60})).unwrap();
    near(e.w, 60.0);
    near(e.x, (297.0 - 60.0) / 2.0);
    assert_eq!(dir(&e), (LineDir::Horizontal, LineHead::End));

    let (_, e) = added("landscape", "line", json!({"dir": "vertical", "length": 60})).unwrap();
    near(e.h, 60.0);
    near(e.w, 6.0);
    for name in ["falling", "rising"] {
        let (_, e) = added("landscape", "line", json!({"dir": name, "length": 60})).unwrap();
        near(e.w.hypot(e.h), 60.0);
    }

    // The shortest length keeps its distance: no side of its box is raised to the smallest an element has.
    for name in ["horizontal", "vertical", "falling", "rising"] {
        let (_, e) = added("landscape", "line", json!({"dir": name, "length": 0.1})).unwrap();
        let (w, h) = match name {
            "horizontal" => (e.w, 0.0),
            "vertical" => (0.0, e.h),
            _ => (e.w, e.h),
        };
        near(w.hypot(h), 0.1);
    }

    // Longer than the page is wide: the page's width doesn't shorten it.
    let (_, e) = added("portrait", "line", json!({"length": 250})).unwrap();
    near(e.w, 250.0);
}

#[test]
fn a_line_with_a_length_and_an_angle_is_unchanged() {
    let (_, e) = added("landscape", "line", json!({"angle": 0, "length": 200})).unwrap();
    near(e.w, 200.0);
    let err = added("landscape", "line", json!({"angle": 0, "length": 200, "dir": "vertical"})).err().unwrap();
    assert!(err.contains("a dir or an angle, not both"), "{err}");
}

#[test]
fn a_length_that_cannot_be_used_is_refused_and_changes_nothing() {
    // 1e400 never arrives: serde_json refuses it, and json!(f64::INFINITY) is null, which is "not given".
    let mut s = world();
    s.run("layout.new", &json!({"name": "t", "page": "a4", "template": "blank"})).unwrap();
    let (before, depth) = (s.project.layouts[0].clone(), s.undo_depth());
    let cases = [
        (json!({"dir": "falling", "length": 0.08}), "length is 0.1 mm or more and up to 5000 mm"),
        (json!({"dir": "rising", "length": 0.09}), "length is 0.1 mm or more and up to 5000 mm"),
        (json!({"length": 0.05}), "length is 0.1 mm or more and up to 5000 mm"),
        (json!({"angle": 45, "length": 0.05}), "length is 0.1 mm or more and up to 5000 mm"),
        (json!({"length": 0}), "length is 0.1 mm or more and up to 5000 mm"),
        (json!({"length": -5}), "length is 0.1 mm or more and up to 5000 mm"),
        (json!({"length": 5001}), "length is 0.1 mm or more and up to 5000 mm"),
        (json!({"length": 1e300}), "length is 0.1 mm or more and up to 5000 mm"),
        (json!({"angle": 30, "length": 5001}), "length is 0.1 mm or more and up to 5000 mm"),
        (json!({"angle": 30, "length": 0}), "length is 0.1 mm or more and up to 5000 mm"),
        (json!({"length": "abc"}), "length is a number of mm"),
        (json!({"length": 50, "w": 30}), "give a line a length or a w and h, not both"),
        (json!({"length": 50, "h": 30}), "give a line a length or a w and h, not both"),
    ];
    for (mut p, want) in cases {
        p["kind"] = json!("line");
        let err = s.run("layout.addElement", &p).unwrap_err();
        assert_eq!(err, want, "{p}");
        assert_eq!(s.project.layouts[0], before, "{p} mutated the layout");
        assert_eq!(s.undo_depth(), depth, "{p} pushed an undo step");
    }
}

#[test]
fn a_line_given_a_length_says_nothing_and_update_agrees() {
    let mut s = world();
    s.run("layout.new", &json!({"name": "t", "page": "a4", "template": "blank"})).unwrap();
    let mark = s.notice_mark();
    let id = s.run("layout.addElement", &json!({"kind": "line", "length": 90})).unwrap()["element"].as_u64().unwrap();
    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
    let e = s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == id).cloned().unwrap();
    s.run("layout.update", &json!({"element": id, "length": 90})).unwrap();
    let u = s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == id).cloned().unwrap();
    near(u.w, e.w);
    near(u.h, e.h);
    // A length addElement refuses is refused here too, the line unchanged; one within is taken.
    let (before, depth) = (s.project.layouts[0].clone(), s.undo_depth());
    for length in [9000.0, 0.05] {
        let err = s.run("layout.update", &json!({"element": id, "length": length})).unwrap_err();
        assert_eq!(err, "length is 0.1 mm or more and up to 5000 mm", "{length}");
        assert_eq!(s.project.layouts[0], before, "{length} mutated the layout");
        assert_eq!(s.undo_depth(), depth, "{length} pushed an undo step");
    }
    s.run("layout.update", &json!({"element": id, "length": 4000})).unwrap();
    let u = s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == id).cloned().unwrap();
    near(u.w.max(u.h), 4000.0);
}

#[test]
fn an_angle_that_cannot_draw_a_short_length_is_refused_and_changes_nothing() {
    let mut s = world();
    s.run("layout.new", &json!({"name": "t", "page": "a4", "template": "blank"})).unwrap();
    let (before, depth) = (s.project.layouts[0].clone(), s.undo_depth());
    // A line under 0.25 mm across is drawn level or upright whatever its angle (its box is the
    // snapped one), so 0.1 mm at 90 degrees would be a 0.05 mm level line, and 0.3 mm at 45 a 0.21 mm one.
    for (angle, length) in [(90, "0.1"), (45, "0.3"), (60, "0.1"), (20, "0.5")] {
        let p = json!({"kind": "line", "angle": angle, "length": length.parse::<f64>().unwrap()});
        let err = s.run("layout.addElement", &p).unwrap_err();
        assert_eq!(err, format!("length {length} mm at {angle}° is too short to draw at that angle"), "{p}");
        assert_eq!(s.project.layouts[0], before, "{p} mutated the layout");
        assert_eq!(s.undo_depth(), depth, "{p} pushed an undo step");
    }
}

#[test]
fn updating_a_line_refuses_a_length_its_angle_cannot_draw() {
    let (mut s, e) = added("landscape", "line", json!({"length": 0.1})).unwrap();
    let depth = s.undo_depth();
    for (angle, length) in [(90, 0.1), (45, 0.3)] {
        let p = json!({"element": e.id, "angle": angle, "length": length});
        let err = s.run("layout.update", &p).unwrap_err();
        assert_eq!(err, format!("length {length} mm at {angle}° is too short to draw at that angle"));
        assert_eq!(s.project.layouts[0].element(e.id), Some(&e));
        assert_eq!(s.undo_depth(), depth);
    }

    // Turning the existing 0.1 mm line would shorten it too.
    let err = s.run("layout.update", &json!({"element": e.id, "angle": 90})).unwrap_err();
    assert!(err.contains("at 90° is too short to draw at that angle"), "{err}");
    assert_eq!(s.project.layouts[0].element(e.id), Some(&e));
    assert_eq!(s.undo_depth(), depth);

    s.run("layout.update", &json!({"element": e.id, "angle": 90, "length": 20})).unwrap();
    let upright = s.project.layouts[0].element(e.id).unwrap().clone();
    assert_eq!(dir(&upright).0, LineDir::Vertical);
    near(upright.h, 20.0);

    // Changing only the length keeps the current angle.
    let err = s.run("layout.update", &json!({"element": e.id, "length": 0.1})).unwrap_err();
    assert!(err.contains("is too short to draw at that angle"), "{err}");
    assert_eq!(s.project.layouts[0].element(e.id), Some(&upright));
}

#[test]
fn turning_a_diagonal_longer_than_the_length_limit_does_not_shorten_it() {
    // Each side of the box fits, but its diagonal exceeds the 5000 mm maximum.
    let (mut s, e) = added("landscape", "line", json!({"dir": "rising", "w": 4000, "h": 4000})).unwrap();
    let depth = s.undo_depth();
    let err = s.run("layout.update", &json!({"element": e.id, "angle": 90})).unwrap_err();
    assert!(err.contains("too long"), "{err}");
    assert_eq!(s.project.layouts[0].element(e.id), Some(&e));
    assert_eq!(s.undo_depth(), depth);
}

#[test]
fn an_angle_that_can_draw_the_length_still_does() {
    // Level, as long as asked.
    let (_, e) = added("landscape", "line", json!({"angle": 0, "length": 0.1})).unwrap();
    near(e.w, 0.1);
    // An ordinary diagonal, and a long line snapped level by a tenth of a degree (the snap moves its end by
    // 0.17 mm across but shortens it by only 0.0002 mm, well within the 0.025 mm slack).
    let (_, e) = added("landscape", "line", json!({"angle": 30, "length": 60})).unwrap();
    near(e.w.hypot(e.h), 60.0);
    let (_, e) = added("landscape", "line", json!({"angle": 0.1, "length": 100})).unwrap();
    assert!((e.w - 100.0).abs() < 0.05, "{}", e.w);
    let (_, e) = added("landscape", "line", json!({"angle": 270, "length": 20})).unwrap();
    near(e.h, 20.0);
}
