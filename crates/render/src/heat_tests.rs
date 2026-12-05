//! A point layer drawn as a heat map (#882 piece 8b): what reaches the picture, and how its radius
//! follows the zoom.

use super::*;
use rustgis_data::{Dataset, Field, FieldType, Value};
use rustgis_map::effects::{Aggregation, HeatMap};

/// A map of one point at (0, 0) weighing `w`, drawn as `heat`, on a blank basemap.
fn one_point(heat: HeatMap, w: f64) -> Map {
    let mut m = Map::new("Map");
    m.basemap = rustgis_map::Basemap::Blank;
    let mut d = Dataset::new("towns", GeometryType::Point, vec![Field::new("w", FieldType::Double)]);
    d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Float(w)]);
    let id = m.add_dataset(d);
    if let Some(l) = m.layer_mut(id) {
        l.aggregation = Some(Aggregation { heat: Some(heat), ..Aggregation::bins(true, 24.0) });
    }
    m
}

fn view(res: f64) -> View {
    View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), res), sky: false }
}

/// How far right of the centre, in pixels, the picture differs from the map with its layer hidden.
fn reach(m: &mut Map, v: &View) -> u32 {
    let drawn = render(m, v).unwrap();
    m.layers[0].visible = false;
    let bare = render(m, v).unwrap();
    m.layers[0].visible = true;
    let row = 100 * 200;
    (100..200).filter(|&x| drawn.pixmap.pixels()[row + x] != bare.pixmap.pixels()[row + x]).map(|x| x as u32 - 100).max().unwrap_or(0)
}

#[test]
fn a_heat_map_colours_around_its_points() {
    let mut m = one_point(HeatMap { radius: 20.0, ..HeatMap::default() }, 1.0);
    let v = view(10.0);
    let r = render(&mut m, &v).unwrap();
    // The centre takes the ramp's end (the densest place), Inferno's pale yellow.
    let c = r.pixmap.pixels()[100 * 200 + 100];
    assert!(c.red() > 230 && c.green() > 230 && c.blue() > 120 && c.blue() < 200, "{c:?}");
    // The heat reaches about the radius and no farther.
    let px = reach(&mut m, &v);
    assert!((15..=21).contains(&px), "{px} px");
    // No point, or a weight of 0, draws nothing.
    let mut cold = one_point(HeatMap { weight: Some("w".into()), ..HeatMap::default() }, 0.0);
    assert_eq!(reach(&mut cold, &v), 0);
    // A weight that doesn't read (a field since removed) draws nothing either.
    let mut gone = one_point(HeatMap { weight: Some("no_such_field".into()), ..HeatMap::default() }, 1.0);
    assert_eq!(reach(&mut gone, &v), 0);
}

#[test]
fn an_expression_weighs_each_point() {
    // Weight 1 against a maximum of 4 is dim; `w * 4` of the same point reaches the ramp's end.
    let dim = HeatMap { max: Some(4.0), weight: Some("w".into()), ..HeatMap::default() };
    let bright = HeatMap { weight: Some("w * 4".into()), ..dim.clone() };
    let centre = |heat| {
        let mut m = one_point(heat, 1.0);
        render(&mut m, &view(10.0)).unwrap().pixmap.pixels()[100 * 200 + 100]
    };
    let (d, b) = (centre(dim), centre(bright));
    assert!(b.green() > 230 && d.green() < 120, "{d:?} {b:?}");
}

#[test]
fn a_fixed_maximum_dims_a_lighter_point() {
    // Weight 1 against a maximum of 4: a quarter of the ramp, darker than the ramp's end.
    let mut m = one_point(HeatMap { max: Some(4.0), ..HeatMap::default() }, 1.0);
    let r = render(&mut m, &view(10.0)).unwrap();
    let c = r.pixmap.pixels()[100 * 200 + 100];
    let end = rustgis_map::Ramp::Inferno.at(1.0);
    assert!(c.green() < end.0[1] / 2, "{c:?}");
}

#[test]
fn a_fixed_maximum_below_f32s_range_still_draws() {
    // 1e-50 is above 0 as the command takes it: the point reaches the ramp's end.
    let mut m = one_point(HeatMap { max: Some(1e-50), ..HeatMap::default() }, 1.0);
    let c = render(&mut m, &view(10.0)).unwrap().pixmap.pixels()[100 * 200 + 100];
    let end = rustgis_map::Ramp::Inferno.at(1.0);
    // Blue too: white has the end's green, not its blue.
    assert!(c.alpha() == 255 && c.green().abs_diff(end.0[1]) < 8 && c.blue().abs_diff(end.0[2]) < 8, "{c:?}");
}

#[test]
fn a_radius_in_points_keeps_its_size_and_one_in_metres_its_ground() {
    let points = HeatMap { radius: 20.0, ..HeatMap::default() };
    let metres = HeatMap { radius: 200.0, metres: true, ..HeatMap::default() };
    let (mut p, mut g) = (one_point(points, 1.0), one_point(metres, 1.0));
    // At 10 m a pixel then 5 m (zoomed in twice): the points' reach stays, the metres' doubles.
    let (p10, p5) = (reach(&mut p, &view(10.0)), reach(&mut p, &view(5.0)));
    assert!(p10.abs_diff(p5) <= 1, "{p10} and {p5} px");
    let (g10, g5) = (reach(&mut g, &view(10.0)), reach(&mut g, &view(5.0)));
    assert!((15..=21).contains(&g10) && (34..=41).contains(&g5), "{g10} and {g5} px");
}
