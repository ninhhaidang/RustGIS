//! A graphic of any shape moved by `graphics.edit` with `"move"` (M2): every point goes by what
//! the map shows between two places, as when it is dragged. Editing stays off, as for the style.

use crate::{Project, Session};
use rustgis_data::Geometry;
use rustgis_geom::Coord;
use serde_json::{Value, json};

fn session() -> Session {
    let mut s = Session::new(Project::default());
    s.run("edit.enable", &json!({"on": false})).unwrap();
    s
}

fn globe() -> Session {
    let mut s = session();
    s.run("map.projection", &json!({"type": "globe"})).unwrap();
    s
}

fn add(s: &mut Session, shape: &str, points: Value) -> (u32, usize) {
    let r = s.run("graphics.add", &json!({"shape": shape, "points": points})).unwrap();
    (r["layer"].as_u64().unwrap() as u32, r["row"].as_u64().unwrap() as usize)
}

/// Every coordinate of the graphic, in longitude/latitude.
fn coords(s: &Session, (layer, row): (u32, usize)) -> Vec<Coord> {
    let g = s.map().layer(layer).unwrap().dataset.features[row].geometry.clone();
    let mut out = Vec::new();
    match g {
        Some(Geometry::Polygon(p)) => p.iter().flatten().flatten().for_each(|c| out.push(*c)),
        Some(Geometry::Line(l)) => l.iter().flatten().for_each(|c| out.push(*c)),
        Some(Geometry::Point(c)) => out.push(c),
        other => panic!("{other:?}"),
    }
    out
}

#[test]
fn a_rectangle_moves_by_the_distance_dragged_and_undoes_in_one_step() {
    for bearing in [0.0, 30.0] {
        let mut s = session();
        s.run("map.setBearing", &json!({"bearing": bearing})).unwrap();
        let g = add(&mut s, "rectangle", json!([[8.0, 46.0], [10.0, 47.0]]));
        let before = coords(&s, g);
        let depth = s.undo_depth();
        let r = s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [9.0, 46.5], "to": [11.0, 46.5]}})).unwrap();
        assert_eq!(r["moved"], 1);
        assert_eq!(s.undo_depth(), depth + 1, "bearing {bearing}");
        let after = coords(&s, g);
        assert_eq!(before.len(), after.len());
        for (a, b) in before.iter().zip(&after) {
            assert!((b.x - a.x - 2.0).abs() < 1e-6 && (b.y - a.y).abs() < 1e-6, "bearing {bearing}: {a:?} -> {b:?}");
        }
        s.run("edit.undo", &Value::Null).unwrap();
        assert_eq!(coords(&s, g), before);
    }
}

#[test]
fn a_line_and_a_point_move_too() {
    let mut s = session();
    let line = add(&mut s, "line", json!([[8.0, 46.0], [10.0, 47.0]]));
    let point = add(&mut s, "point", json!([[9.0, 46.5]]));
    for g in [line, point] {
        let (before, depth) = (coords(&s, g), s.undo_depth());
        s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [9.0, 46.5], "to": [9.0, 47.5]}})).unwrap();
        assert_eq!(s.undo_depth(), depth + 1);
        let after = coords(&s, g);
        assert!(
            after.iter().zip(&before).all(|(b, a)| (b.x - a.x).abs() < 1e-9 && b.y - a.y > 0.9 && b.y - a.y < 1.1),
            "{before:?} {after:?}"
        );
    }
}

#[test]
fn a_move_that_is_not_two_places_is_refused_and_nothing_changes() {
    let mut s = session();
    let g = add(&mut s, "rectangle", json!([[8.0, 46.0], [10.0, 47.0]]));
    let before = (coords(&s, g), s.undo_depth());
    for bad in [
        json!({"from": [9.0, 46.5]}),
        json!({"to": [9.0, 46.5]}),
        json!({"from": [9.0], "to": [9.0, 46.5]}),
        json!({"from": [9.0, 46.5, 1.0], "to": [9.0, 46.5]}),
        json!({"from": ["a", 46.5], "to": [9.0, 46.5]}),
        json!({"from": [9.0, null], "to": [9.0, 46.5]}),
        json!({"from": [9.0, 46.5], "to": [9.0, 1e300]}),
        json!({"from": [9.0, 46.5], "to": [9.0, 91.0]}),
        json!({"from": [541.0, 46.5], "to": [9.0, 46.5]}),
        json!("sideways"),
        json!([1, 2]),
        json!({}),
        json!({"from": [[9.0], [46.5]], "to": [9.0, 46.5]}),
        json!({"from": {"x": 9.0, "y": 46.5}, "to": [9.0, 46.5]}),
        json!({"from": [9.0, 46.5], "to": []}),
        json!({"from": "9,46.5", "to": "9,46.5"}),
        json!({"from": [9.0, 46.5], "to": vec![1.0; 10_000]}),
    ] {
        let err = s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": bad})).unwrap_err();
        assert!(!err.is_empty(), "{bad}");
        assert_eq!((coords(&s, g), s.undo_depth()), before, "{bad}");
    }
    // A move and points are two ways to place it: not both.
    let err = s
        .run("graphics.edit", &json!({"layer": g.0, "row": g.1, "points": [[9.0, 46.5]], "move": {"from": [9.0, 46.5], "to": [9.5, 46.5]}}))
        .unwrap_err();
    assert!(err.contains("not both"), "{err}");
    assert_eq!((coords(&s, g), s.undo_depth()), before);
}

#[test]
fn a_move_keeps_the_style_it_is_given_with() {
    let mut s = session();
    let g = add(&mut s, "rectangle", json!([[8.0, 46.0], [10.0, 47.0]]));
    let (before, depth) = (coords(&s, g), s.undo_depth());
    let r = s
        .run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [9.0, 46.5], "to": [9.5, 46.5]}, "fill": "#FF0000FF"}))
        .unwrap();
    assert_eq!((r["moved"].as_u64(), r["styled"].as_u64()), (Some(1), Some(1)), "the answer says it moved: {r}");
    assert!(coords(&s, g).iter().zip(&before).all(|(b, a)| (b.x - a.x - 0.5).abs() < 1e-6), "moved by half a degree");
    assert_eq!(s.undo_depth(), depth + 1, "the move and the style are one step");
    let fill = s.map().layer(g.0).unwrap().dataset.features[g.1].attrs.clone();
    assert!(format!("{fill:?}").to_lowercase().contains("ff0000"), "{fill:?}");
}

/// A style it refuses, given with a move, leaves the shape where it was: a command that fails is
/// undone whole.
#[test]
fn a_move_given_with_a_refused_style_changes_nothing() {
    let mut s = session();
    let g = add(&mut s, "rectangle", json!([[8.0, 46.0], [10.0, 47.0]]));
    let before = (coords(&s, g), s.undo_depth());
    for bad in [json!({"fill": "not a colour"}), json!({"align": "sideways"})] {
        let mut p = json!({"layer": g.0, "row": g.1, "move": {"from": [9.0, 46.5], "to": [9.5, 46.5]}});
        p.as_object_mut().unwrap().extend(bad.as_object().unwrap().clone());
        s.run("graphics.edit", &p).unwrap_err();
        assert_eq!((coords(&s, g), s.undo_depth()), before, "{bad}");
    }
}

/// A move of no distance changes nothing: no write, no Undo step and the project stays as saved,
/// as for `edit.move`.
#[test]
fn a_move_of_no_distance_leaves_no_step() {
    let mut s = session();
    let g = add(&mut s, "rectangle", json!([[8.0, 46.0], [10.0, 47.0]]));
    s.mark_saved();
    let before = (coords(&s, g), s.undo_depth());
    s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [9.0, 46.5], "to": [9.0, 46.5]}})).unwrap();
    assert_eq!((coords(&s, g), s.undo_depth()), before);
    assert!(!s.dirty());
}

/// Web Mercator draws up to 85.05° and no further: a graphic is not squashed against it, or
/// carried past it, without being told. It is refused, and stays.
#[test]
fn a_move_past_the_edge_mercator_draws_is_refused() {
    let mut s = session();
    let g = add(&mut s, "rectangle", json!([[8.0, 80.0], [10.0, 84.0]]));
    let before = (coords(&s, g), s.undo_depth());
    let err = s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [9.0, 82.0], "to": [9.0, 86.0]}})).unwrap_err();
    assert!(err.contains("doesn't show"), "{err}");
    assert_eq!((coords(&s, g), s.undo_depth()), before);
}

/// A cursor over the seam of the globe reports 179° and then -179°: that is two degrees east, not a
/// world away.
#[test]
fn a_move_across_the_antimeridian_goes_the_short_way_on_the_globe() {
    let mut s = globe();
    let g = add(&mut s, "point", json!([[179.0, 10.0]]));
    let before = coords(&s, g);
    s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [179.0, 10.0], "to": [-179.0, 10.0]}})).unwrap();
    let after = coords(&s, g);
    assert!((after[0].x - before[0].x - 2.0).abs() < 1e-6 && (after[0].y - before[0].y).abs() < 1e-6, "{before:?} -> {after:?}");
}

/// The place grabbed lands exactly where it was dropped, on a map in another projection and on a
/// turned one.
#[test]
fn the_place_grabbed_lands_where_it_is_dropped_on_any_map() {
    for (projection, bearing) in [("EPSG:3857", 30.0), ("EPSG:2056", 0.0), ("EPSG:2056", 30.0)] {
        let mut s = session();
        s.run("map.projection", &json!({"type": projection})).unwrap();
        s.run("map.goToXY", &json!({"lon": 9.0, "lat": 46.5, "scale": 2_000_000})).unwrap();
        s.run("map.setBearing", &json!({"bearing": bearing})).unwrap();
        let g = add(&mut s, "point", json!([[9.0, 46.5]]));
        s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [9.0, 46.5], "to": [9.3, 46.7]}})).unwrap();
        let at = coords(&s, g)[0];
        assert!((at.x - 9.3).abs() < 1e-6 && (at.y - 46.7).abs() < 1e-6, "{projection} {bearing}: {at:?}");
    }
}

/// A shape that crosses the antimeridian, on a world projection other than Web Mercator, is refused
/// whole: never torn into a band across the map.
#[test]
fn a_shape_across_the_antimeridian_is_refused_whole_on_another_projection() {
    let mut s = session();
    s.run("map.projection", &json!({"type": "ESRI:54030"})).unwrap();
    let g = add(&mut s, "rectangle", json!([[178.0, 10.0], [182.0, 14.0]]));
    let before = coords(&s, g);
    let err = s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [180.0, 12.0], "to": [181.0, 12.0]}})).unwrap_err();
    assert!(err.contains("its edge"), "{err}");
    assert_eq!(coords(&s, g), before);
}

/// On a world projection other than Web Mercator, which draws the world once, an ordinary move
/// works and the place grabbed lands where it is dropped; a shape away from the seam is not
/// refused for what happens at the seam.
#[test]
fn an_ordinary_move_works_on_another_world_projection() {
    let mut s = session();
    s.run("map.projection", &json!({"type": "ESRI:54030"})).unwrap();
    let g = add(&mut s, "point", json!([[9.0, 46.5]]));
    s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [9.0, 46.5], "to": [12.0, 48.0]}})).unwrap();
    let at = coords(&s, g)[0];
    assert!((at.x - 12.0).abs() < 1e-6 && (at.y - 48.0).abs() < 1e-6, "{at:?}");
    // A drag from one side of the map to the other carries a point at 12° E off it: refused, and
    // the graphic stays where it was.
    let before = (coords(&s, g), s.undo_depth());
    let err =
        s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [179.0, 10.0], "to": [-179.0, 10.0]}})).unwrap_err();
    assert!(err.contains("doesn't show"), "{err}");
    assert_eq!((coords(&s, g), s.undo_depth()), before);
}

/// A graphic stored past 180° (longitudes to 540° are kept) reads back wrapped on a world projection
/// that draws the world once: a short, ordinary move must not write the wrapped places over it and
/// tear it into a band. It is refused, and stays.
#[test]
fn a_shape_stored_past_180_is_not_torn_by_a_short_move_on_another_projection() {
    let mut s = session();
    s.run("map.projection", &json!({"type": "ESRI:54030"})).unwrap();
    let g = add(&mut s, "rectangle", json!([[178.0, 10.0], [182.0, 14.0]]));
    let before = (coords(&s, g), s.undo_depth());
    let r = s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [0.0, 0.0], "to": [1.0, 0.0]}}));
    let after = coords(&s, g);
    let width = after.iter().map(|p| p.x).fold(f64::MIN, f64::max) - after.iter().map(|p| p.x).fold(f64::MAX, f64::min);
    assert!(
        r.as_ref().is_err_and(|e| e.contains("draws the world once")) && (after.clone(), s.undo_depth()) == before,
        "{r:?} width {width}: {before:?} -> {after:?}"
    );
}

/// A plugin's step that handles the error of a move given with a refused style, and goes on, leaves
/// the shape where it was: `graphics.edit` takes a savepoint of its own in a shared transaction,
/// where no outer guard restores a failed call.
#[test]
fn a_failed_move_and_style_step_leaves_the_shape_as_it_was() {
    let mut s = session();
    let g = add(&mut s, "rectangle", json!([[8.0, 46.0], [10.0, 47.0]]));
    let p = json!({"layer": g.0, "row": g.1, "move": {"from": [9.0, 46.5], "to": [9.5, 46.5]}, "fill": "not a colour"});
    let before = coords(&s, g);
    let op = s.authorize("graphics.edit", &p).unwrap();
    assert!(s.invoke(op, crate::policy::Txn::Shared).is_err());
    assert_eq!(coords(&s, g), before);
}

/// `from` and `to` a whole turn apart are the same place on the globe: no distance, no step, no drift.
#[test]
fn a_move_of_a_whole_turn_is_a_move_of_no_distance_on_the_globe() {
    let mut s = globe();
    let g = add(&mut s, "point", json!([[9.1, 0.0]]));
    s.mark_saved();
    let before = (coords(&s, g), s.undo_depth());
    s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [9.1, 0.0], "to": [369.1, 0.0]}})).unwrap();
    assert_eq!((coords(&s, g), s.undo_depth()), before);
    assert!(!s.dirty());
}

/// On a world projection that draws the world once each longitude has one place, so a drag from
/// 179° to -179° is a drag from the east edge of the map to its west edge: a point beside the east
/// edge goes across the map, to where -179° is drawn.
#[test]
fn a_drag_from_edge_to_edge_of_a_world_drawn_once_carries_a_point_across() {
    let mut s = session();
    s.run("map.projection", &json!({"type": "ESRI:54030"})).unwrap();
    let g = add(&mut s, "point", json!([[179.0, 10.0]]));
    s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [179.0, 10.0], "to": [-179.0, 10.0]}})).unwrap();
    let at = coords(&s, g)[0];
    assert!((at.x - (-179.0)).abs() < 1e-3 && (at.y - 10.0).abs() < 1e-3, "{at:?}");
}

/// `from` and `to` a whole turn apart are the same place on the globe whichever way their difference
/// rounds: no step, whatever the longitude.
#[test]
fn a_whole_turn_is_no_distance_for_any_longitude_on_the_globe() {
    let mut s = globe();
    let g = add(&mut s, "point", json!([[9.1, 0.0]]));
    s.mark_saved();
    let before = (coords(&s, g), s.undo_depth());
    let mut tried = 0;
    for i in 0..400 {
        let x = f64::from(i) * 0.37 - 70.0;
        for turn in [360.0, -360.0] {
            s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [x, 5.0], "to": [x + turn, 5.0]}})).unwrap();
            tried += 1;
        }
    }
    assert_eq!((coords(&s, g), s.undo_depth(), tried), (before.0, before.1, 800));
    assert!(!s.dirty());
}

/// A place exactly on the edge of a world projection is not refused for how its edge reads back.
#[test]
fn a_point_on_the_edge_of_a_world_projection_moves_inward() {
    let mut s = session();
    s.run("map.projection", &json!({"type": "ESRI:54030"})).unwrap();
    let g = add(&mut s, "point", json!([[180.0, 10.0]]));
    let r = s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [0.0, 10.0], "to": [-1.0, 10.0]}}));
    assert!(r.is_ok(), "{r:?}");
    let at = coords(&s, g)[0];
    assert!((at.x - 179.0).abs() < 0.2 && (at.y - 10.0).abs() < 1e-4, "{at:?}");
}

/// Typed longitudes a whole turn apart whose difference doesn't come out as exactly 360 (153.8 and
/// 513.8 differ by 360 less an ulp) are still the same place: no step, no drift.
#[test]
fn a_whole_turn_typed_in_decimals_is_no_distance_even_when_it_does_not_subtract_to_360() {
    let mut s = globe();
    let g = add(&mut s, "point", json!([[9.1, 0.0]]));
    s.mark_saved();
    let before = (coords(&s, g), s.undo_depth());
    for (a, b) in [(153.8, 513.8), (160.9735, 520.9735), (159.7, 519.7), (157.69, 517.69), (155.140694, 515.140694)] {
        assert!(b - a != 360.0, "{a} {b} subtract to exactly 360");
        s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [a, 5.0], "to": [b, 5.0]}})).unwrap();
        assert_eq!((coords(&s, g), s.undo_depth()), before, "{a} {b}");
    }
    assert!(!s.dirty());
}

/// A regional view (`local:180,0`) is no world drawn once: a move from 179° to -179° crosses the
/// centre of the view there, not a seam, and is made.
#[test]
fn a_move_across_the_centre_of_a_regional_view_is_made() {
    let mut s = session();
    s.run("map.projection", &json!({"type": "local:180,0"})).unwrap();
    let g = add(&mut s, "point", json!([[179.5, 0.0]]));
    let r = s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [179.0, 0.0], "to": [-179.0, 0.0]}}));
    assert!(r.is_ok(), "{r:?}");
    let at = coords(&s, g)[0];
    assert!((at.x - 181.5).abs() < 1e-3 && at.y.abs() < 1e-3, "kept in the copy nearest where it started: {at:?}");
}

/// A step of a script or a plugin that moves nothing is no edit of the enclosing command, as for
/// any other command that changes nothing: `graphics.edit` takes no savepoint of its own, which
/// would hide that from the step's account.
#[test]
fn a_move_of_no_distance_in_a_shared_step_is_no_edit() {
    let mut s = session();
    let g = add(&mut s, "rectangle", json!([[8.0, 46.0], [10.0, 47.0]]));
    let p = json!({"layer": g.0, "row": g.1, "move": {"from": [9.0, 46.5], "to": [9.0, 46.5]}});
    s.shared_steps = crate::StepTally::default();
    let op = s.authorize("graphics.edit", &p).unwrap();
    s.invoke(op, crate::policy::Txn::Shared).unwrap();
    assert!(!s.shared_steps.edited, "a move of no distance counted as an edit");
}

/// The seam of a world projection is where its own central meridian puts it, not always at 180°.
#[test]
fn the_seam_of_a_world_projection_centred_elsewhere_is_where_it_puts_it() {
    let mut s = session();
    s.run("map.projection", &json!({"type": "robinson", "lon_0": 150})).unwrap();
    // This map shows -30° to 330°: 179° and -179° (= 181°) are side by side in the middle of it.
    let mid = add(&mut s, "point", json!([[179.0, 10.0]]));
    s.run("graphics.edit", &json!({"layer": mid.0, "row": mid.1, "move": {"from": [179.0, 10.0], "to": [-179.0, 10.0]}})).unwrap();
    let at = coords(&s, mid)[0];
    assert!((at.x - 181.0).abs() < 1e-3 && (at.y - 10.0).abs() < 1e-3, "kept in the copy of the world it was in: {at:?}");
    // And -29° to -31° is a drag from the west edge of the map to its east edge (the seam is at
    // -30°): the point goes across the whole map, to 329° (= -31°), where it is drawn.
    let near = add(&mut s, "point", json!([[-29.0, 10.0]]));
    s.run("graphics.edit", &json!({"layer": near.0, "row": near.1, "move": {"from": [-29.0, 10.0], "to": [-31.0, 10.0]}})).unwrap();
    let at = coords(&s, near)[0];
    assert!((at.x - 329.0).abs() < 1e-3 && (at.y - 10.0).abs() < 1e-3, "{at:?}");
}

/// A polar view has no seam to cross: the date line is an ordinary place there.
#[test]
fn a_move_across_the_date_line_on_a_polar_view_is_made() {
    let mut s = session();
    s.run("map.projection", &json!({"type": "EPSG:3031"})).unwrap();
    let g = add(&mut s, "point", json!([[179.5, -80.0]]));
    let r = s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [179.0, -80.0], "to": [-179.0, -80.0]}}));
    assert!(r.is_ok(), "{r:?}");
}

/// A grab past the latitude Web Mercator draws is refused, not clamped to its edge: the place grabbed
/// would not land where it was dropped.
#[test]
fn a_grab_past_the_latitude_mercator_draws_is_refused() {
    let mut s = session();
    let g = add(&mut s, "rectangle", json!([[8.0, 40.0], [10.0, 47.0]]));
    let before = (coords(&s, g), s.undo_depth());
    for (from, to) in [([9.0, 89.0], [9.0, 46.0]), ([9.0, 46.0], [9.0, 89.0]), ([9.0, 89.0], [9.0, 88.0])] {
        let err = s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": from, "to": to}})).unwrap_err();
        assert!(err.contains("doesn't show"), "{from:?} {to:?}: {err}");
        assert_eq!((coords(&s, g), s.undo_depth()), before);
    }
}

/// A place far from the grab on a pseudo-cylindrical map (a degree of longitude is much shorter at
/// 80° than at the equator, so a long drag at the equator carries a point at 80° most of the way
/// across) lands where the map draws it, not in the copy of the world nearest where it started.
#[test]
fn a_long_drag_carries_a_high_latitude_point_to_where_the_map_draws_it() {
    let mut s = session();
    s.run("map.projection", &json!({"type": "robinson"})).unwrap();
    let g = add(&mut s, "point", json!([[-170.0, 80.0]]));
    let r = s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [-80.0, 0.0], "to": [80.0, 0.0]}}));
    assert!(r.is_ok(), "{r:?}");
    let at = coords(&s, g)[0];
    assert!(at.x >= -180.0 && at.x <= 180.0 && (at.y - 80.0).abs() < 1e-3, "{at:?}");
    // The same drag back brings it home, to the place it started at.
    s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [80.0, 0.0], "to": [-80.0, 0.0]}})).unwrap();
    let home = coords(&s, g)[0];
    assert!((home.x - (-170.0)).abs() < 1e-3 && (home.y - 80.0).abs() < 1e-3, "{home:?}");
}

/// A drag of more than half a turn on a world drawn once is the drag given, not the short way round:
/// both places are drawn once, and a point at 9° goes 200° east.
#[test]
fn a_drag_of_more_than_half_a_turn_on_a_world_drawn_once_is_not_folded() {
    let mut s = session();
    s.run("map.projection", &json!({"type": "robinson"})).unwrap();
    let g = add(&mut s, "point", json!([[-170.0, 46.5]]));
    let r = s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [-100.0, 0.0], "to": [100.0, 0.0]}}));
    assert!(r.is_ok(), "{r:?}");
    let at = coords(&s, g)[0];
    assert!(at.x > -170.0 && at.x <= 180.0 && (at.y - 46.5).abs() < 1e-3, "{at:?}");
}

/// A result within a hair of the edge of a world drawn once has no side to be put on, and is refused
/// rather than written at the far end of the shape.
#[test]
fn a_result_on_the_edge_of_a_world_drawn_once_is_refused() {
    let mut s = session();
    s.run("map.projection", &json!({"type": "robinson"})).unwrap();
    let g = add(&mut s, "point", json!([[0.0, 0.0]]));
    let before = (coords(&s, g), s.undo_depth());
    let err =
        s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [0.0, 0.0], "to": [179.999_999_9, 0.0]}})).unwrap_err();
    assert!(err.contains("its edge"), "{err}");
    assert_eq!((coords(&s, g), s.undo_depth()), before);
}

/// Stored longitudes don't grow with every move: past 540° (what `graphics.add` keeps) a shape is
/// brought back by whole turns, the same place on the globe.
#[test]
fn moves_on_the_globe_do_not_carry_the_longitudes_past_what_add_keeps() {
    let mut s = globe();
    let g = add(&mut s, "rectangle", json!([[170.0, 10.0], [175.0, 14.0]]));
    let mut at = 172.5;
    for _ in 0..8 {
        s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [at, 12.0], "to": [at + 170.0, 12.0]}})).unwrap();
        at += 170.0;
        if at > 180.0 {
            at -= 360.0;
        }
    }
    let xs: Vec<f64> = coords(&s, g).iter().map(|c| c.x).collect();
    assert!(xs.iter().all(|x| x.abs() <= 540.0), "{xs:?}");
    // And it is the same place: its width is what it was.
    let (lo, hi) = (xs.iter().cloned().fold(f64::MAX, f64::min), xs.iter().cloned().fold(f64::MIN, f64::max));
    assert!((hi - lo - 5.0).abs() < 1e-3, "{xs:?}");
}

/// A vertex stored in another copy of the world than the one a world projection shows is moved there
/// and written back in the copy it was stored in.
#[test]
fn a_place_stored_in_another_copy_of_the_world_is_written_back_in_it() {
    let mut s = session();
    s.run("map.projection", &json!({"type": "robinson"})).unwrap();
    let g = add(&mut s, "point", json!([[-350.0, 10.0]]));
    s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [10.0, 10.0], "to": [11.0, 10.0]}})).unwrap();
    let at = coords(&s, g)[0];
    assert!((at.x - (-349.0)).abs() < 1e-3 && (at.y - 10.0).abs() < 1e-3, "{at:?}");
}

/// A shape on a world projection centred elsewhere (lon_0 150), nowhere near its edge, moves like any.
#[test]
fn a_shape_on_a_world_projection_centred_elsewhere_moves() {
    let mut s = session();
    s.run("map.projection", &json!({"type": "robinson", "lon_0": 150})).unwrap();
    let g = add(&mut s, "rectangle", json!([[100.0, 10.0], [110.0, 14.0]]));
    let before = coords(&s, g);
    s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [105.0, 12.0], "to": [106.0, 12.0]}})).unwrap();
    let after = coords(&s, g);
    assert!(after.iter().zip(&before).all(|(b, a)| (b.x - a.x - 1.0).abs() < 0.05 && (b.y - a.y).abs() < 0.05), "{before:?} {after:?}");
}

/// A whole turn typed in decimals is no distance on a world drawn once too, where each place is put
/// in the world by itself: 153.8 and 513.8 are the same place, and the move leaves no step.
#[test]
fn a_whole_turn_typed_in_decimals_is_no_distance_on_a_world_drawn_once() {
    let mut s = session();
    s.run("map.projection", &json!({"type": "robinson"})).unwrap();
    let g = add(&mut s, "point", json!([[9.1, 0.0]]));
    s.mark_saved();
    let before = (coords(&s, g), s.undo_depth());
    for (a, b) in [(153.8, 513.8), (160.9735, 520.9735), (159.7, 519.7), (155.140694, 515.140694)] {
        s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [a, 5.0], "to": [b, 5.0]}})).unwrap();
        assert_eq!((coords(&s, g), s.undo_depth()), before, "{a} {b}");
    }
    assert!(!s.dirty());
}

/// The longitudes a move leaves are within the 540° `graphics.add` keeps, for the whole shape: a line
/// from 530° to 539° moved east on the globe is brought back by one turn, both ends together.
#[test]
fn a_shape_whose_far_end_passes_540_is_brought_back_whole() {
    let mut s = globe();
    let g = add(&mut s, "line", json!([[530.0, 0.0], [539.0, 0.0]]));
    s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [0.0, 0.0], "to": [5.0, 0.0]}})).unwrap();
    let xs: Vec<f64> = coords(&s, g).iter().map(|c| c.x).collect();
    assert!(xs.iter().all(|x| x.abs() <= 540.0), "{xs:?}");
    assert!((xs[1] - xs[0] - 9.0).abs() < 1e-6, "its width is what it was: {xs:?}");
}

/// A vertex a hair past the far edge of a world drawn once (180.0000002°) is drawn on its west edge by
/// the projection: it is in another copy of the world than its neighbour at 179°, and the move is
/// refused rather than writing a one degree line as a 359° band.
#[test]
fn a_vertex_a_hair_past_the_edge_is_in_the_other_copy_and_the_move_is_refused() {
    let mut s = session();
    s.run("map.projection", &json!({"type": "robinson"})).unwrap();
    let g = add(&mut s, "line", json!([[179.0, 0.0], [180.000_000_2, 0.0]]));
    let before = (coords(&s, g), s.undo_depth());
    let err = s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [0.0, 0.0], "to": [0.5, 0.0]}})).unwrap_err();
    assert!(err.contains("its edge"), "{err}");
    assert_eq!((coords(&s, g), s.undo_depth()), before);
}

/// A real drag of a hair on a world drawn once is a move, not "no distance": only a whole turn
/// taken off one end counts as none.
#[test]
fn a_hair_of_a_real_drag_on_a_world_drawn_once_is_not_swallowed() {
    let mut s = session();
    s.run("map.projection", &json!({"type": "EPSG:32662"})).unwrap();
    let g = add(&mut s, "point", json!([[9.1, 0.0]]));
    let r =
        s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [10.0, 0.0], "to": [10.000_000_000_5, 0.0]}})).unwrap();
    assert_eq!(r["moved"], 1, "{r}");
    assert!(coords(&s, g)[0].x > 9.1, "{:?}", coords(&s, g));
}

/// A world drawn once centred elsewhere keeps what it stores within the 540° `graphics.add` keeps:
/// the shape goes back by whole turns, whichever copy of the world it was stored in.
#[test]
fn a_world_centred_elsewhere_keeps_the_stored_longitudes_within_540() {
    let mut s = session();
    s.run("map.projection", &json!({"type": "robinson", "lon_0": 150})).unwrap();
    let g = add(&mut s, "point", json!([[-539.0, 10.0]]));
    s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [181.0, 0.0], "to": [100.0, 0.0]}})).unwrap();
    let at = coords(&s, g)[0];
    assert!(at.x.abs() <= 540.0, "{at:?}");
}

/// The drag a long way round and back is the identity: the place grabbed is dropped where it was.
#[test]
fn a_long_drag_and_the_drag_back_bring_the_shape_home() {
    let mut s = session();
    s.run("map.projection", &json!({"type": "robinson"})).unwrap();
    let g = add(&mut s, "point", json!([[-170.0, 46.5]]));
    let start = coords(&s, g)[0];
    s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [-100.0, 0.0], "to": [100.0, 0.0]}})).unwrap();
    let away = coords(&s, g)[0];
    assert!((away.x - start.x).abs() > 100.0, "it went a long way: {away:?}");
    s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [100.0, 0.0], "to": [-100.0, 0.0]}})).unwrap();
    let home = coords(&s, g)[0];
    assert!((home.x - start.x).abs() < 1e-3 && (home.y - start.y).abs() < 1e-3, "{start:?} → {home:?}");
}

/// The rules a move keeps on every map, for every shape and every drag, instead of one case at a time.
/// The contract itself: every vertex of a move that is made goes by what the map shows between the
/// two places, in the map's plane (on the globe, a whole turn round it is the same place), so a point
/// grabbed lands where it is dropped and a shape is not torn on the map it is moved on. A point at
/// the grab is not refused where the map shows both places (but on the edge of a world drawn once,
/// or past the latitude Web Mercator draws). A refusal writes nothing; a move that is made is one
/// Undo step that Undo takes back and Redo puts again; what it stores is finite and within what
/// `graphics.add` keeps; and the drag back, when it is made, brings the shape home exactly.
#[test]
fn every_move_keeps_the_rules_on_every_map_for_every_shape() {
    let maps: [(Value, f64); 13] = [
        (json!({"type": "EPSG:3857"}), 0.0),
        (json!({"type": "EPSG:3857"}), 30.0),
        (json!({"type": "globe"}), 0.0),
        (json!({"type": "robinson"}), 0.0),
        (json!({"type": "robinson", "lon_0": 150}), 0.0),
        (json!({"type": "robinson", "lon_0": 180}), 0.0),
        (json!({"type": "equalEarth"}), 0.0),
        (json!({"type": "EPSG:32662"}), 0.0),
        (json!({"type": "EPSG:3031"}), 0.0),
        (json!({"type": "local:180,0"}), 0.0),
        (json!({"type": "EPSG:2056"}), 30.0),
        (json!({"type": "EPSG:32633"}), 0.0),
        (json!({"type": "usaAlbers"}), 0.0),
    ];
    let shapes: [(&str, Value); 10] = [
        ("point", json!([[9.0, 46.5]])),
        ("point", json!([[-170.0, 80.0]])),
        ("point", json!([[179.0, 10.0]])),
        ("point", json!([[-350.0, 10.0]])),
        ("line", json!([[170.0, 0.0], [178.0, 5.0]])),
        ("rectangle", json!([[8.0, 46.0], [10.0, 47.0]])),
        ("rectangle", json!([[178.0, 10.0], [182.0, 14.0]])),
        ("rectangle", json!([[-182.0, 10.0], [-178.0, 14.0]])),
        ("rectangle", json!([[100.0, -60.0], [120.0, -50.0]])),
        ("polygon", json!([[-10.0, -84.0], [10.0, -84.0], [10.0, -80.0], [-10.0, -80.0]])),
    ];
    let drags: [([f64; 2], [f64; 2]); 16] = [
        ([0.0, 0.0], [1.0, 0.0]),
        ([9.0, 46.0], [10.0, 46.5]),
        ([-100.0, 0.0], [100.0, 0.0]),
        ([-100.0, 40.0], [100.0, 40.0]),
        ([-100.0, 40.0], [-90.0, 42.0]),
        ([179.0, 10.0], [-179.0, 10.0]),
        ([179.0, 10.0], [181.0, 10.0]),
        ([0.0, 0.0], [0.0, 5.0]),
        ([170.0, 0.0], [175.0, 0.0]),
        ([0.0, 80.0], [3.0, 80.0]),
        ([150.0, 20.0], [-150.0, 20.0]),
        ([10.0, 10.0], [10.000_000_001, 10.0]),
        ([9.1, 5.0], [369.1, 5.0]),
        ([0.0, 0.0], [180.0, 0.0]),
        ([0.0, -70.0], [90.0, -70.0]),
        ([0.0, -82.0], [170.0, -82.0]),
    ];
    let world = 2.0 * std::f64::consts::PI * rustgis_geom::MERCATOR_R;
    let (mut broken, mut made, mut refused) = (Vec::new(), 0, 0);
    for (map, bearing) in &maps {
        // Each shape, and a point at the place grabbed.
        let cases = shapes.iter().map(|(k, p)| (*k, p.clone(), false));
        for (from, to) in &drags {
            for (shape, points, at_grab) in cases.clone().chain(std::iter::once(("point", json!([from]), true))) {
                let mut s = session();
                s.run("map.projection", map).unwrap();
                s.run("map.setBearing", &json!({"bearing": bearing})).unwrap();
                let globe = s.map().projection == rustgis_map::globe::Projection::Globe;
                let flat = s.map().flat();
                let edge = match &flat {
                    rustgis_map::projection::Flat::Custom(p) => p.edge().map(|e| e.lon),
                    rustgis_map::projection::Flat::Mercator => None,
                };
                let custom = matches!(flat, rustgis_map::projection::Flat::Custom(_));
                let Ok(r) = s.run("graphics.add", &json!({"shape": shape, "points": points})) else { continue };
                let g = (r["layer"].as_u64().unwrap() as u32, r["row"].as_u64().unwrap() as usize);
                let (before, depth) = (coords(&s, g), s.undo_depth());
                let name = format!("{map} {bearing} {shape} {points} {from:?}->{to:?}");
                let (from_c, to_c) = (Coord::new(from[0], from[1]), Coord::new(to[0], to[1]));
                let shown = |c: Coord| flat.forward_checked(c).is_some() && (custom || c.y.abs() <= rustgis_geom::MAX_LAT);
                let on_edge = edge.is_some_and(|e| ((to_c.x - e + 180.0).rem_euclid(360.0) - 180.0).abs() < 1e-6);
                let r = s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": from, "to": to}}));
                let done = match r {
                    Err(e) => {
                        refused += 1;
                        if (coords(&s, g), s.undo_depth()) != (before.clone(), depth) {
                            broken.push(format!("{name}: a refusal wrote"));
                        }
                        if at_grab && shown(from_c) && shown(to_c) && !on_edge {
                            broken.push(format!("{name}: a point at the grab refused where the map shows both places: {e}"));
                        }
                        continue;
                    }
                    Ok(done) => done,
                };
                let after = coords(&s, g);
                if done["moved"] != 1 {
                    if (after.clone(), s.undo_depth()) != (before.clone(), depth) {
                        broken.push(format!("{name}: no distance wrote"));
                    }
                    continue;
                }
                made += 1;
                if s.undo_depth() != depth + 1 {
                    broken.push(format!("{name}: not one Undo step"));
                }
                if after.iter().any(|c| !c.x.is_finite() || !c.y.is_finite() || c.x.abs() > 540.0 + 1e-6 || c.y.abs() > 90.0) {
                    broken.push(format!("{name}: stored out of range {after:?}"));
                }
                // Every vertex goes by the drag in the map's plane.
                match flat.forward_checked(from_c).zip(flat.forward_checked(to_c)) {
                    None => broken.push(format!("{name}: made where the map doesn't show a place of the drag")),
                    Some((a, b)) => {
                        for (o, n) in before.iter().zip(&after) {
                            let (Some(o), Some(n)) = (flat.forward_checked(*o), flat.forward_checked(*n)) else {
                                broken.push(format!("{name}: a vertex the map doesn't show {o:?} -> {n:?}"));
                                continue;
                            };
                            let (mut ex, ey) = (n.x - (o.x + b.x - a.x), n.y - (o.y + b.y - a.y));
                            if globe {
                                ex -= world * (ex / world).round();
                            }
                            let reach = 2.0 * (1e-6 * n.x.abs().max(n.y.abs())).max(1e-3);
                            if ex.abs() > reach || ey.abs() > reach {
                                broken.push(format!("{name}: a vertex didn't go by the drag ({ex}, {ey}) {before:?} -> {after:?}"));
                                break;
                            }
                        }
                    }
                }
                // Undo takes back what the move did, and Redo puts it again.
                s.run("edit.undo", &Value::Null).unwrap();
                if coords(&s, g) != before {
                    broken.push(format!("{name}: undo did not restore"));
                }
                s.run("edit.redo", &Value::Null).unwrap();
                if coords(&s, g) != after {
                    broken.push(format!("{name}: redo did not put it again"));
                }
                // The drag back, when it is made, brings the shape home.
                if s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": to, "to": from}})).is_ok() {
                    let home = coords(&s, g);
                    let same = home.len() == before.len()
                        && home.iter().zip(&before).all(|(h, b)| (h.x - b.x).abs() < 1e-3 && (h.y - b.y).abs() < 1e-3);
                    if !same {
                        broken.push(format!("{name}: not home after the drag back {before:?} -> {home:?}"));
                    }
                }
            }
        }
    }
    eprintln!("moves made {made}, refused {refused}, broken {}", broken.len());
    assert!(broken.is_empty(), "{} of the rules broken:\n{}", broken.len(), broken.iter().take(40).cloned().collect::<Vec<_>>().join("\n"));
}

/// Flat Web Mercator draws a graphic once, at the longitude it is stored at, and each longitude at its
/// own place (the map pans past 180°, where a cursor reports 181°): a drag of more than half a turn,
/// from the Americas to Asia on the world view, lands where it is dropped, not a world west of it.
#[test]
fn a_long_drag_on_flat_web_mercator_lands_where_it_is_dropped() {
    let mut s = session();
    let g = add(&mut s, "rectangle", json!([[-110.0, 30.0], [-90.0, 45.0]]));
    let before = coords(&s, g);
    s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [-100.0, 40.0], "to": [100.0, 40.0]}})).unwrap();
    let after = coords(&s, g);
    assert!(
        after.iter().zip(&before).all(|(b, a)| (b.x - a.x - 200.0).abs() < 1e-6 && (b.y - a.y).abs() < 1e-6),
        "{before:?} -> {after:?}"
    );
    // A cursor past the seam reports 181°: the point grabbed at 179° lands there.
    let p = add(&mut s, "point", json!([[179.0, 10.0]]));
    s.run("graphics.edit", &json!({"layer": p.0, "row": p.1, "move": {"from": [179.0, 10.0], "to": [181.0, 10.0]}})).unwrap();
    assert!((coords(&s, p)[0].x - 181.0).abs() < 1e-6, "{:?}", coords(&s, p));
}

/// On flat Web Mercator a whole turn is a world away on the screen: a move that would carry a graphic
/// past the 540° `graphics.add` keeps is refused, not brought back a world from where it was dropped.
#[test]
fn a_move_past_540_on_flat_web_mercator_is_refused() {
    let mut s = session();
    let g = add(&mut s, "line", json!([[530.0, 0.0], [539.0, 0.0]]));
    let before = (coords(&s, g), s.undo_depth());
    let err = s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [0.0, 0.0], "to": [5.0, 0.0]}})).unwrap_err();
    assert!(err.contains("past 540"), "{err}");
    assert_eq!((coords(&s, g), s.undo_depth()), before);
}

/// A shape wider than 720° (`graphics.add` keeps each point within 540°) can't be brought back
/// within the bound by any whole turn: a move that would leave it past 540° is refused, also where a
/// whole turn is the same place.
#[test]
fn a_move_that_leaves_a_very_wide_shape_past_540_is_refused() {
    for map in [json!({"type": "globe"}), json!({"type": "local:180,0"}), json!({"type": "EPSG:3857"})] {
        let mut s = session();
        s.run("map.projection", &map).unwrap();
        let g = add(&mut s, "line", json!([[-540.0, 0.0], [540.0, 0.0]]));
        let before = (coords(&s, g), s.undo_depth());
        let r = s.run("graphics.edit", &json!({"layer": g.0, "row": g.1, "move": {"from": [179.0, 0.0], "to": [180.0, 0.0]}}));
        assert!(r.as_ref().is_err_and(|e| e.contains("past 540")), "{map}: {r:?}");
        assert_eq!((coords(&s, g), s.undo_depth()), before, "{map}");
    }
}
