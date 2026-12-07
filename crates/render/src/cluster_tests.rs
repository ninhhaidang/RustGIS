//! A point layer drawn as clusters (#882 piece 8c): which points become one symbol, where it is
//! drawn, and that a point alone keeps the layer's own symbol.

use super::*;
use rustgis_data::{Dataset, Field, FieldType, Value};
use rustgis_map::effects::{Aggregation, Cluster};

/// Degrees of longitude for `px` pixels at 10 m a pixel on the equator.
fn east(px: f64) -> f64 {
    px * 10.0 / 111_319.49
}

/// A map of points `px` pixels east of (0, 0) at 10 m a pixel, drawn as `cluster`.
fn points(px: &[f64], cluster: Cluster) -> Map {
    let mut m = Map::new("Map");
    m.basemap = rustgis_map::Basemap::Blank;
    let mut d = Dataset::new("towns", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    for (i, x) in px.iter().enumerate() {
        d.push(Some(Geometry::Point(Coord::new(east(*x), 0.0))), vec![Value::Int(i as i64)]);
    }
    let id = m.add_dataset(d);
    if let Some(l) = m.layer_mut(id) {
        l.aggregation = Some(Aggregation { cluster: Some(cluster), ..Aggregation::bins(true, 24.0) });
    }
    m
}

fn view(res: f64) -> View {
    View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), res), sky: false }
}

/// The colour at `x` pixels right of the centre, on the centre's row.
fn at(r: &Rendered, x: i32) -> tiny_skia::PremultipliedColorU8 {
    r.pixmap.pixels()[(100 * 200 + 100 + x) as usize]
}

fn blank(c: tiny_skia::PremultipliedColorU8) -> bool {
    c.alpha() == 0 || (c.red() > 250 && c.green() > 250 && c.blue() > 250)
}

#[test]
fn near_points_draw_as_one_symbol_at_their_middle() {
    // Two points 30 px apart within 40 points of each other, and one 80 px off, alone.
    let red = Rgba::rgb(220, 20, 20);
    let c = Cluster { distance: 40.0, size: 10.0, fill: Some(red), count: None, ..Cluster::default() };
    let mut m = points(&[-15.0, 15.0, 80.0], c);
    let own = m.layers[0].symbol(0).fill;
    let r = render(&mut m, &view(10.0)).unwrap();
    // The cluster's circle at their middle, in its fill.
    let mid = at(&r, 0);
    assert!(mid.red() > 200 && mid.green() < 40 && mid.blue() < 40, "{mid:?}");
    // The two points themselves aren't drawn: their places are blank.
    assert!(blank(at(&r, -15)) && blank(at(&r, 15)), "{:?} {:?}", at(&r, -15), at(&r, 15));
    // The point alone keeps the layer's symbol.
    let alone = at(&r, 80);
    assert!(
        alone.red().abs_diff(own.r()) < 8 && alone.green().abs_diff(own.g()) < 8 && alone.blue().abs_diff(own.b()) < 8,
        "{alone:?} {own:?}"
    );
}

#[test]
fn zoomed_out_the_points_join() {
    // 80 px apart at 10 m a pixel stays apart; at 40 m a pixel they are 20 px apart and join.
    let c = Cluster { distance: 40.0, size: 10.0, fill: Some(Rgba::rgb(220, 20, 20)), count: None, ..Cluster::default() };
    let mut m = points(&[0.0, 80.0], c);
    let own = m.layers[0].symbol(0).fill;
    let near = render(&mut m, &view(10.0)).unwrap();
    // Each drawn alone, in the layer's own symbol, not the cluster's red.
    for x in [0, 80] {
        let p = at(&near, x);
        assert!(p.red().abs_diff(own.r()) < 8 && p.green().abs_diff(own.g()) < 8 && p.blue().abs_diff(own.b()) < 8, "{x}: {p:?} {own:?}");
    }
    let far = render(&mut m, &view(40.0)).unwrap();
    let mid = at(&far, 10);
    assert!(mid.red() > 200 && mid.green() < 40, "{mid:?}");
}

#[test]
fn a_cluster_takes_its_points_colour_and_writes_their_number() {
    let c = Cluster { distance: 40.0, size: 20.0, ..Cluster::default() };
    let mut m = points(&[-5.0, 5.0], c.clone());
    let own = m.layers[0].symbol(0).fill;
    let r = render(&mut m, &view(10.0)).unwrap();
    // At the circle's left edge, clear of the number: the points' own colour.
    let edge = at(&r, -8);
    assert!(edge.red().abs_diff(own.r()) < 8 && edge.green().abs_diff(own.g()) < 8, "{edge:?} {own:?}");
    // The number is written over its middle: without it, the picture differs.
    let mut quiet = points(&[-5.0, 5.0], Cluster { count: None, ..c });
    let q = render(&mut quiet, &view(10.0)).unwrap();
    assert_ne!(r.pixmap.pixels(), q.pixmap.pixels());
}

#[test]
fn a_selected_point_rings_its_cluster() {
    let c = Cluster { distance: 40.0, size: 10.0, count: None, ..Cluster::default() };
    let mut m = points(&[-15.0, 15.0], c);
    let plain = render(&mut m, &view(10.0)).unwrap();
    m.layers[0].selection = vec![1];
    let picked = render(&mut m, &view(10.0)).unwrap();
    // Just outside the circle (radius 5): the selection's ring.
    let ring = at(&picked, 6);
    assert!(blank(at(&plain, 7)) && ring.blue() > 200 && ring.green() > 200 && ring.red() < 120, "{ring:?}");
}

/// In a turned view, a cluster's number reads upright, as labels do, not turned with the map.
#[test]
fn a_clusters_number_stays_upright_when_the_map_turns() {
    let green = Rgba::rgb(0, 255, 0);
    let c = Cluster { distance: 40.0, size: 60.0, fill: Some(Rgba::rgb(255, 255, 255)), count: Some(green), ..Cluster::default() };
    // Twenty-two points together: "22", wider than tall across system fonts.
    let px: Vec<f64> = (0..22).map(|i| i as f64 * 0.5 - 5.25).collect();
    for bearing in [0.0, 90.0, 180.0] {
        let mut m = points(&px, c.clone());
        let mut v = view(10.0);
        v.camera.bearing = bearing;
        let r = render(&mut m, &v).unwrap();
        let (mut x0, mut x1, mut y0, mut y1) = (i32::MAX, i32::MIN, i32::MAX, i32::MIN);
        for (i, p) in r.pixmap.pixels().iter().enumerate() {
            if p.green() > 200 && p.red() < 80 && p.blue() < 80 {
                let (x, y) = ((i % 200) as i32, (i / 200) as i32);
                (x0, x1, y0, y1) = (x0.min(x), x1.max(x), y0.min(y), y1.max(y));
            }
        }
        assert!(x1 > x0 && y1 > y0, "no number drawn at {bearing}°");
        assert!(x1 - x0 > y1 - y0, "at {bearing}°: {}×{} px, turned", x1 - x0, y1 - y0);
    }
    // Seven points: "7", its ink mostly in its top half when upright, not upside down.
    let px: Vec<f64> = (0..7).map(|i| i as f64 - 3.0).collect();
    for bearing in [0.0, 90.0, 180.0, 270.0] {
        let mut m = points(&px, c.clone());
        let mut v = view(10.0);
        v.camera.bearing = bearing;
        let r = render(&mut m, &v).unwrap();
        let ink: Vec<(f32, f32)> = r
            .pixmap
            .pixels()
            .iter()
            .enumerate()
            .filter(|(_, p)| p.green() > 200 && p.red() < 80 && p.blue() < 80)
            .map(|(i, _)| ((i % 200) as f32, (i / 200) as f32))
            .collect();
        assert!(!ink.is_empty(), "no number drawn at {bearing}°");
        let (top, bottom) = ink.iter().fold((f32::MAX, f32::MIN), |(t, b), (_, y)| (t.min(*y), b.max(*y)));
        let middle = ink.iter().map(|(_, y)| y).sum::<f32>() / ink.len() as f32;
        assert!(middle < (top + bottom) / 2.0, "at {bearing}°: the 7's ink centre {middle} isn't above {}", (top + bottom) / 2.0);
    }
}

/// On the globe, whose features are in longitude/latitude, the points group as on the flat map at
/// the view's scale, as the map's hit tests group them: the near pair as one circle at its middle,
/// the far point alone, and a click on the circle reaching the pair.
#[test]
fn on_the_globe_points_group_as_the_hit_tests_do() {
    let red = Rgba::rgb(220, 20, 20);
    let c = Cluster { distance: 40.0, size: 10.0, fill: Some(red), count: None, ..Cluster::default() };
    let mut m = points(&[-15.0, 15.0, 80.0], c);
    m.projection = rustgis_map::Projection::Globe;
    let own = m.layers[0].symbol(0).fill;
    let v = view(10.0);
    let r = render(&mut m, &v).unwrap();
    let mid = at(&r, 0);
    assert!(mid.red() > 200 && mid.green() < 40 && mid.blue() < 40, "{mid:?}");
    assert!(blank(at(&r, -15)) && blank(at(&r, 15)), "{:?} {:?}", at(&r, -15), at(&r, 15));
    // (The globe's shading tints it a little.)
    let alone = at(&r, 80);
    assert!(
        alone.red().abs_diff(own.r()) < 16 && alone.green().abs_diff(own.g()) < 16 && alone.blue().abs_diff(own.b()) < 16,
        "{alone:?} {own:?}"
    );
    m.camera = v.camera;
    let id = m.layers[0].id;
    let mut hits = m.hits_at(rustgis_geom::lonlat_to_merc(Coord::new(0.0, 0.0)), 5.0 * 10.0, 1e5, |_| true, false, 10);
    hits.sort_unstable();
    assert_eq!(hits, vec![(id, 0), (id, 1)]);
}
