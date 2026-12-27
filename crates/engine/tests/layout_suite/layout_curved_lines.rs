//! Lines and arrows curved through `points` (#5199).

use super::*;
use rustgis_map::layout::{Element, ElementKind, LineHead};

fn sheet() -> Session {
    let mut s = world();
    s.run("layout.new", &json!({"name": "t", "page": "a4", "orientation": "landscape", "template": "blank"})).unwrap();
    s
}

fn add(s: &mut Session, params: Value) -> Result<u64, String> {
    Ok(s.run("layout.addElement", &params)?["element"].as_u64().unwrap())
}

fn element(s: &Session, id: u64) -> Element {
    s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == id).cloned().unwrap()
}

/// The points of a line, in mm on the page.
fn points(e: &Element) -> Vec<[f64; 2]> {
    let ElementKind::Line { points, .. } = &e.kind else { panic!("not a line: {:?}", e.kind) };
    let near = |v: f64| (v * 1e6).round() / 1e6;
    points.iter().map(|(u, v)| [near(e.x + u * e.w), near(e.y + v * e.h)]).collect()
}

#[test]
fn a_line_is_curved_moved_made_straight_and_undone() {
    let mut s = sheet();
    let id = add(&mut s, json!({"kind": "arrow", "points": [[20, 60], [45, 30], [80, 40]]})).unwrap();
    let curved = element(&s, id);
    assert_eq!(points(&curved), [[20.0, 60.0], [45.0, 30.0], [80.0, 40.0]]);
    // Moved by its box, and restyled, it keeps its curve.
    s.run("layout.update", &json!({"element": id, "x": curved.x + 5.0, "color": "#FF0000", "head": "both"})).unwrap();
    assert_eq!(points(&element(&s, id)), [[25.0, 60.0], [50.0, 30.0], [85.0, 40.0]]);
    s.run("layout.update", &json!({"element": id, "points": [[10, 10], [30, 50]]})).unwrap();
    let e = element(&s, id);
    assert_eq!(points(&e), [[10.0, 10.0], [30.0, 50.0]]);
    assert_eq!((e.x, e.y, e.w, e.h), (10.0, 10.0, 20.0, 40.0));

    s.run("layout.update", &json!({"element": id, "points": null, "dir": "falling"})).unwrap();
    assert_eq!(points(&element(&s, id)), Vec::<[f64; 2]>::new());
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(points(&element(&s, id)), [[10.0, 10.0], [30.0, 50.0]]);

    // A straight one given points is curved, and turned again once they are taken off.
    let line = add(&mut s, json!({"kind": "line", "angle": 30, "length": 60})).unwrap();
    s.run("layout.update", &json!({"element": line, "points": [[10, 10], [30, 50], [60, 10]]})).unwrap();
    assert_eq!(points(&element(&s, line)).len(), 3);
    s.run("layout.update", &json!({"element": line, "points": null, "angle": 45})).unwrap();
    assert!(points(&element(&s, line)).is_empty());
}

/// Made straight, a line runs between the ends its curve had, whichever way, with its head where it was.
#[test]
fn a_curve_made_straight_joins_its_ends() {
    for (ends, head) in [([[50, 20], [50, 100]], "end"), ([[20, 60], [80, 20]], "start"), ([[80, 40], [20, 40]], "end")] {
        let mut s = sheet();
        let id = add(&mut s, json!({"kind": "arrow", "head": head, "points": [ends[0], [48, 45], ends[1]]})).unwrap();
        s.run("layout.update", &json!({"element": id, "points": null})).unwrap();
        let e = element(&s, id);
        let ElementKind::Line { dir, head: now, points, .. } = &e.kind else { panic!("a line") };
        assert!(points.is_empty());
        let [a, b] = dir.ends((e.x, e.y, e.w, e.h));
        let tip = if *now == LineHead::Start { a } else { b };
        let tail = if *now == LineHead::Start { b } else { a };
        let [from, to] = if head == "start" { [ends[1], ends[0]] } else { ends };
        for (got, want) in [(tail, from), (tip, to)] {
            assert!((got.0 - f64::from(want[0])).hypot(got.1 - f64::from(want[1])) < 1e-6, "{ends:?} {head}: {got:?} is not {want:?}");
        }
    }
}

/// Stretched one way, a curve's box still holds it, and no more than it takes.
#[test]
fn a_stretched_curve_keeps_a_box_of_its_own() {
    let mut s = sheet();
    let id = add(&mut s, json!({"kind": "line", "points": [[20, 20], [120, 30], [120, 50], [20, 60]]})).unwrap();
    let w = element(&s, id).w;
    s.run("layout.update", &json!({"element": id, "h": 160})).unwrap();
    let e = element(&s, id);
    let ElementKind::Line { points, .. } = &e.kind else { panic!("a line") };
    let shaft = rustgis_map::layout::curve_drawn(points, (e.x, e.y, e.w, e.h), 1.0, 1.0, LineHead::None).shaft;
    let side =
        |of: fn(&(f64, f64)) -> f64| shaft.iter().map(of).fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| (lo.min(v), hi.max(v)));
    let ((x0, x1), (y0, y1)) = (side(|p| p.0), side(|p| p.1));
    for (got, want) in [(x0, e.x), (x1, e.x + e.w), (y0, e.y), (y1, e.y + e.h)] {
        assert!((got - want).abs() < 0.01, "{got} is not {want}");
    }
    assert!(e.w > w + 1.0 && (e.h - 160.0).abs() < 10.0, "{} × {}", e.w, e.h);
}

#[test]
fn a_locked_curve_keeps_its_points() {
    let mut s = sheet();
    let id = add(&mut s, json!({"kind": "arrow", "points": [[20, 60], [45, 30], [80, 40]]})).unwrap();
    s.run("layout.update", &json!({"element": id, "locked": true})).unwrap();
    let before = element(&s, id);
    for points in [json!(null), json!([[1, 2], [30, 40]])] {
        assert!(s.run("layout.update", &json!({"element": id, "points": points})).unwrap_err().contains("locked"));
        assert_eq!(element(&s, id), before);
    }
}

#[test]
fn wrong_points_are_refused_and_change_nothing() {
    let mut s = sheet();
    let id = add(&mut s, json!({"kind": "line", "points": [[20, 60], [45, 30], [80, 40]]})).unwrap();
    let text = add(&mut s, json!({"kind": "text", "text": "a"})).unwrap();
    let before = element(&s, id);
    let many: Vec<_> = (0..33).map(|i| json!([i, 0])).collect();
    for (points, said) in [
        (json!("20,60"), "a line's points are a list: [[x, y], …], in mm on the page"),
        (json!([]), "a line's curve goes through 2 to 32 points, not 0"),
        (json!([[1, 2]]), "a line's curve goes through 2 to 32 points, not 1"),
        (json!(many), "a line's curve goes through 2 to 32 points, not 33"),
        (json!([[1, 2], [3]]), "point 2 isn't [x, y], in mm on the page"),
        (json!([[1, 2], [3, "4"]]), "point 2 isn't [x, y], in mm on the page"),
        (json!([[1, 2], [5, 5], [5, 5]]), "points 2 and 3 are at the same place"),
        (json!([[1, 2], [6000, 5]]), "element positions are up to 5000 mm"),
        (json!([[-4000, 2], [4000, 5]]), "a line's curve is up to 5000 mm across, and within 5000 mm of the page's corner"),
    ] {
        assert_eq!(s.run("layout.update", &json!({"element": id, "points": points})).unwrap_err(), said);
        assert_eq!(add(&mut s, json!({"kind": "arrow", "points": points})).unwrap_err(), said);
    }
    for (key, value) in [("x", json!(5)), ("h", json!(5)), ("dir", json!("rising")), ("angle", json!(5)), ("length", json!(50))] {
        let mut p = json!({"element": id, "points": [[1, 2], [30, 40]]});
        p[key] = value.clone();
        assert_eq!(s.run("layout.update", &p).unwrap_err(), format!("give a line its points or its {key}, not both"));
        if !["x", "h"].contains(&key) {
            let mut p = json!({"element": id});
            p[key] = value;
            let said = format!("a curved line takes no {key}: move its points, or give \"points\": null for a straight one");
            assert_eq!(s.run("layout.update", &p).unwrap_err(), said);
        }
    }
    assert_eq!(element(&s, id), before);
    let err = s.run("layout.update", &json!({"element": text, "points": [[1, 2], [30, 40]]})).unwrap_err();
    assert_eq!(err, "only lines and arrows take points, and a map frame with its shape");
    assert!(add(&mut s, json!({"kind": "rectangle", "points": [[1, 2], [30, 40]]})).unwrap_err().contains("points"));
}

/// What a curve can't become is refused before anything of it changes.
#[test]
fn a_curve_that_cant_be_straightened_or_stretched_so_is_kept() {
    let mut s = sheet();
    let closed = add(&mut s, json!({"kind": "arrow", "points": [[20, 20], [80, 60], [20, 20]]})).unwrap();
    let wide = add(&mut s, json!({"kind": "line", "points": [[20, 20], [4920, 30], [4920, 50], [20, 60]]})).unwrap();
    let frame = s.run("layout.addFrame", &json!({"x": 5, "y": 5, "w": 50, "h": 50})).unwrap()["element"].as_u64().unwrap();
    let corners = json!([[0, 0], [1, 0], [1, 1]]);
    for (id, p, said) in [
        (json!(closed), json!({"points": null}), "the curve ends where it starts"),
        (json!(closed), json!({"points": null, "w": 50}), "give a \"dir\" with the w, or no w"),
        (json!(wide), json!({"h": 5000}), "a line's curve is up to 5000 mm across"),
        (json!(frame), json!({"points": corners}), "a map frame takes points with its shape"),
    ] {
        let before = s.project.layouts[0].elements.clone();
        let mut p = p;
        p["element"] = id;
        let err = s.run("layout.update", &p).unwrap_err();
        assert!(err.contains(said), "{err}");
        assert_eq!(s.project.layouts[0].elements, before);
    }
    // Pressed until its points would be one, which a saved file would lose, it is refused.
    let tiny = add(&mut s, json!({"kind": "line", "points": [[0, 0], [0.1, 0]]})).unwrap();
    let err = (0..4).find_map(|_| s.run("layout.update", &json!({"element": tiny, "w": 0.05})).err());
    assert_eq!(err.as_deref(), Some("that size puts two of the curve's points at the same place"));
    // An angle or a length turns a closed curve's box about its centre.
    for (key, value) in [("angle", 45), ("length", 30)] {
        s.run("layout.update", &json!({"element": closed, "points": null, key: value})).unwrap();
        let e = element(&s, closed);
        let ElementKind::Line { dir, head, points, .. } = &e.kind else { panic!("a line") };
        let r = (e.x, e.y, e.w, e.h);
        let got = if key == "angle" { rustgis_map::layout::line_angle(r, *dir, *head) } else { rustgis_map::layout::line_length(r, *dir) };
        assert!(points.is_empty() && (got - f64::from(value)).abs() < 1e-6, "{key}: {got}");
        s.run("layout.update", &json!({"element": closed, "points": [[20, 20], [80, 60], [20, 20]]})).unwrap();
    }
    // Told which way to run, it has its box.
    s.run("layout.update", &json!({"element": closed, "points": null, "dir": "falling", "w": 50})).unwrap();
    assert_eq!(element(&s, closed).w, 50.0);
    // Longer than an angled line may be given, it still joins its ends.
    let long = add(&mut s, json!({"kind": "line", "points": [[0, 0], [4000, 4000]]})).unwrap();
    s.run("layout.update", &json!({"element": long, "points": null})).unwrap();
    let e = element(&s, long);
    assert!(e.x.abs() < 1e-6 && (e.w - 4000.0).abs() < 1e-6 && (e.h - 4000.0).abs() < 1e-6, "{} {} {}", e.x, e.w, e.h);
}

/// Importing a layout file whose curve had more than 32 points refits its box to the 32 kept so a
/// later width update scales those kept points rather than the pre-truncation box (#6011).
#[test]
fn an_imported_cut_curve_resizes_from_its_refitted_box() {
    let mut s = sheet();
    let pts: Vec<_> = (0..=32).map(|i| [f64::from(i) / 32.0, 0.5]).collect();
    let layout = json!({
        "format": 2,
        "requires": ["layout-curved-lines"],
        "name": "Cut",
        "width": 120.0,
        "height": 90.0,
        "elements": [{
            "id": 1,
            "name": "Line",
            "x": 10.0,
            "y": 10.0,
            "w": 64.0,
            "h": 30.0,
            "kind": {
                "Line": {
                    "color": [0, 0, 0, 255],
                    "width": 1.0,
                    "dir": "Falling",
                    "head": "None",
                    "points": pts
                }
            }
        }]
    });
    s.run("layout.import", &json!({"text": layout.to_string()})).unwrap();
    let li = s.project.layouts.len() - 1;
    let (id, before) = {
        let e = &s.project.layouts[li].elements[0];
        assert!((e.x - 10.0).abs() < 1e-9 && (e.w - 62.0).abs() < 1e-9, "{} x {}", e.x, e.w);
        (e.id, points(e))
    };
    assert_eq!(before.len(), 32);
    assert_eq!(before[0], [10.0, 25.0]);
    assert_eq!(before[31], [72.0, 25.0]);
    // Resizing to the refitted width keeps every point at its page position; doubling stretches it.
    s.run("layout.update", &json!({"layout": li, "element": id, "w": 62.0})).unwrap();
    assert_eq!(points(&s.project.layouts[li].elements[0]), before);
    s.run("layout.update", &json!({"layout": li, "element": id, "w": 124.0})).unwrap();
    let after = points(&s.project.layouts[li].elements[0]);
    assert_eq!(after[0], [10.0, 25.0]);
    assert_eq!(after[31], [134.0, 25.0]);
}
