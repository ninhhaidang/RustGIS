//! `map.checkColors` (#6286): its limits, and how it runs off the window's thread. What it finds is
//! tested in `tests/engine_part1/check_colors.rs`.

use super::*;
use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};
use rustgis_geom::Coord;
use rustgis_map::Renderer;
use rustgis_map::color::{Ramp, Rgba};
use rustgis_map::symbology::Symbol;

fn square(x: f64, y: f64, side: f64) -> Geometry {
    let c = Coord::new;
    Geometry::Polygon(vec![vec![vec![c(x, y), c(x + side, y), c(x + side, y + side), c(x, y + side), c(x, y)]]])
}

/// The active layer, on white paper: polygons of the classes `a` and `b`, in one blue.
fn land(s: &mut Session, features: Vec<(&str, Geometry)>) {
    let mut ds = Dataset::new("land", GeometryType::Polygon, vec![Field::new("use", FieldType::Text)]);
    for (value, g) in features {
        ds.push(Some(g), vec![Cell::Text(value.into())]);
    }
    let base = Symbol { stroke_width: 0.0, ..Symbol::default_for(GeometryType::Polygon, 0) };
    let mut renderer = Renderer::unique(&ds, &[], "use", Ramp::Viridis, base).unwrap();
    if let Renderer::Unique { classes, .. } = &mut renderer {
        classes.iter_mut().for_each(|c| c.1.fill = Rgba::rgb(20, 40, 120));
    }
    let id = s.map_mut().add_dataset(ds);
    s.map_mut().layer_mut(id).unwrap().renderer = renderer;
    s.active_layer = Some(id);
}

/// A map on white paper.
fn paper() -> Session {
    let mut s = Session::new(Project::default());
    s.run("map.basemap", &json!({"name": "blank"})).unwrap();
    s
}

fn check(s: &mut Session, p: Value) -> Value {
    s.run("map.checkColors", &p).unwrap()
}

/// `n` wide strips of two classes on top of each other, with a wave of `corners` corners each. No
/// strip reaches one of the other class.
fn strips(s: &mut Session, n: usize, corners: usize) {
    let strip = |i: usize| {
        let y = i as f64 + if i.is_multiple_of(2) { 0.0 } else { n as f64 * 2.0 };
        let wave = |k: usize, up: f64| Coord::new(k as f64 * 10.0 / corners as f64, y + up + (k % 2) as f64 * 0.1);
        let ring = (0..=corners).map(|k| wave(k, 0.0)).chain((0..=corners).rev().map(|k| wave(k, 0.3))).chain([wave(0, 0.0)]).collect();
        (if i.is_multiple_of(2) { "a" } else { "b" }, Geometry::Polygon(vec![vec![ring]]))
    };
    land(s, (0..n).map(strip).collect());
}

#[test]
fn more_than_can_be_looked_at_is_said_and_touching_is_not_known() {
    let mut s = paper();
    // All 4,000 strips start at one place, so each box is compared with every other.
    strips(&mut s, 4_000, 2);
    let found = check(&mut s, json!({}));
    assert_eq!((&found["problemCount"], &found["problems"][0]["touching"]), (&json!(1), &Value::Null), "{found}");
    assert!(found["notChecked"][0]["reason"].as_str().unwrap().starts_with("it has too many polygons or corners"), "{found}");
    // And one with more polygons than are looked at.
    let shapes =
        (0..5_002).map(|i| (if i % 2 == 0 { "a" } else { "b" }, square(i as f64 * 2.0 % 300.0 - 150.0, (i / 150) as f64 * 2.0, 1.0)));
    land(&mut s, shapes.collect());
    assert_eq!(check(&mut s, json!({}))["problems"][0]["touching"], Value::Null);
}

/// Cancel stops the search for polygons that touch while it is among boxes that overlap, and while
/// it is among the edges of two polygons.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_dense_search_stops_on_cancel() {
    use crate::cmd::reads::{read_ahead, read_land};
    use rustgis_analysis::control::Control;
    let combs = |s: &mut Session| {
        // Two combs of 400 teeth, one from the left and one from the right, each between the teeth
        // of the other: their edges overlap from left to right and never meet.
        let comb = |right: bool| {
            let teeth = (0..400).flat_map(|k| {
                let y = f64::from(k) * 2.0;
                [(9.0, y), (9.0, y + 0.5), (0.0, y + 0.5), (0.0, y + 2.0)]
            });
            let ring = teeth.chain([(-1.0, 800.0), (-1.0, 0.0), (9.0, 0.0)]);
            let place = |(x, y): (f64, f64)| if right { Coord::new(10.0 - x, y * 0.1 + 0.1) } else { Coord::new(x, y * 0.1) };
            Geometry::Polygon(vec![vec![ring.map(place).collect()]])
        };
        land(s, vec![("a", comb(false)), ("b", comb(true))]);
    };
    let boxes = |s: &mut Session| strips(s, 3_000, 2);
    for (name, fill, looks) in [("boxes", &boxes as &dyn Fn(&mut Session), 700), ("edges", &combs, 100)] {
        let mut s = paper();
        fill(&mut s);
        let before = (serde_json::to_string(&s.project).unwrap(), s.undo_depth());
        let whole = Control::cancelled_at_look(u64::MAX);
        read_ahead(&mut s, "map.checkColors", &json!({})).unwrap().run(&whole).unwrap();
        assert!(whole.looked() > looks, "{name}: it looked at Cancel {} times", whole.looked());
        let control = Control::cancelled_at_look(looks);
        let read = read_ahead(&mut s, "map.checkColors", &json!({})).unwrap();
        let landed = read.run(&control).and_then(|read| read_land(&mut s, read));
        assert!(landed.is_err(), "{name}: {landed:?}");
        assert_eq!(control.looked(), looks, "{name}: it went on after Cancel");
        assert_eq!((serde_json::to_string(&s.project).unwrap(), s.undo_depth()), before);
    }
}

/// The desktop never compares on the window's thread: a script's line is prepared with it, and one
/// that can't be is refused.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_script_compares_off_the_window_thread() {
    use crate::cmd::reads::{read_ahead, read_land};
    use rustgis_analysis::control::Control;
    let mut s = paper();
    let shapes = vec![("a", square(0.0, 0.0, 1.0)), ("b", square(1.0, 0.0, 1.0))];
    land(&mut s, shapes);
    let direct = check(&mut s, json!({"layer": "land"}));
    s.statistics_need_read_ahead(true);
    assert!(s.run("map.checkColors", &json!({})).unwrap_err().contains("background read queue"));
    let line = "map.checkColors {\"layer\": \"land\"}";
    let script = json!({"script": format!("{line}\nselect.all {{\"layer\": \"land\"}}\n{line}")});
    let read = read_ahead(&mut s, "script.run", &script).unwrap();
    assert!(read.reads());
    let read = read.run(&Control::new()).unwrap();
    let ran = read_land(&mut s, read).unwrap();
    assert_eq!((&ran["ran"][0]["result"], &ran["ran"][2]["result"]), (&direct, &direct), "{ran}");
    // Cancel stops it there too.
    let read = read_ahead(&mut s, "script.run", &script).unwrap().run(&Control::cancelled_once_started());
    assert!(read.and_then(|read| read_land(&mut s, read)).is_err());
    // A layer that is drawn otherwise by the time the answer lands, asked by a script or directly.
    let filter = |on: bool| {
        if on {
            vec![rustgis_map::effects::DisplayFilter { name: String::new(), min_scale: None, max_scale: None, where_: "use = 'a'".into() }]
        } else {
            vec![]
        }
    };
    let changes: [(&str, &dyn Fn(&mut Session, bool)); 3] = [
        ("opacity", &|s, on| drop(s.run("layer.transparency", &json!({"layer": "land", "value": if on { 50 } else { 0 }})).unwrap())),
        ("filter", &|s, on| s.map_mut().layers[0].display_filters = filter(on)),
        ("background", &|s, on| drop(s.run("map.basemap", &json!({"name": if on { "midnight" } else { "blank" }})).unwrap())),
    ];
    for (what, change) in changes {
        for (command, p) in [("script.run", &script), ("map.checkColors", &json!({}))] {
            let read = read_ahead(&mut s, command, p).unwrap().run(&Control::new()).unwrap();
            change(&mut s, true);
            let e = read_land(&mut s, read).unwrap_err();
            assert!(e.contains("the layer changed"), "{command}, {what}: {e}");
            change(&mut s, false);
        }
    }
    // Another active layer doesn't matter to a check under way.
    let read = read_ahead(&mut s, "map.checkColors", &json!({})).unwrap().run(&Control::new()).unwrap();
    s.active_layer = None;
    assert_eq!(read_land(&mut s, read).unwrap(), direct);
    // After a line that changes the layer it isn't prepared.
    let script = json!({"script": format!("layer.transparency {{\"layer\": \"land\", \"value\": 20}}\n{line}")});
    let e = s.run("script.run", &script).unwrap_err();
    assert!(e.contains("before the lines that change layers"), "{e}");
}
