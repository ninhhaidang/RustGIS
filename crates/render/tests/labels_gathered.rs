//! #4178: a layer held in memory gives up label candidates as they are gathered (P1) and projects a
//! polygon's exact geometry per label (P2), without changing where labels go.
use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
use rustgis_geom::Coord;
use rustgis_map::{Camera, Map};
use rustgis_render::{View, render_offscreen};

fn frame(d: Dataset) -> Vec<(String, f32, f32)> {
    let mut m = Map::new("t");
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    // Keep the candidate ranks tied regardless of the platform's text metrics.
    l.labels.default.by.size = Some(l.labels.default.size.to_string());
    let camera = Camera::new(rustgis_geom::lonlat_to_merc(Coord::new(5.0, 3.0)), 1200.0);
    m.camera = camera;
    let view = View { width: 1200.0, height: 800.0, pixels_per_point: 1.0, camera, sky: false };
    render_offscreen(&mut m, &view).unwrap().labels.iter().map(|l| (l.text.to_string(), l.x, l.y)).collect()
}

fn names() -> Vec<Field> {
    vec![Field::new("name", FieldType::Text)]
}

#[test]
fn points_over_the_candidate_limit_keep_the_first_in_a_tie() {
    // 60 spread points first, then 45,000 stacked on one spot: the limit (20,000) is passed while
    // gathering, and the early rows must still be placed, in order.
    let mut d = Dataset::new("p", GeometryType::Point, names());
    for i in 0..60 {
        let (x, y) = (i % 10, i / 10);
        d.push(Some(Geometry::Point(Coord::new(3.0 + f64::from(x) * 0.4, 2.0 + f64::from(y) * 0.3))), vec![Value::Text(format!("s{i}"))]);
    }
    for i in 0..45_000 {
        d.push(Some(Geometry::Point(Coord::new(7.5, 4.5))), vec![Value::Text(format!("f{i}"))]);
    }
    let got = frame(d);
    let spread: Vec<_> = got.iter().filter(|l| l.0.starts_with('s')).map(|l| l.0.clone()).collect();
    assert_eq!(spread, (0..60).map(|i| format!("s{i}")).collect::<Vec<_>>());
    assert_eq!(got.iter().filter(|l| l.0.starts_with('f')).count(), 1, "one of the stacked ones fits");
    assert_eq!(got.iter().find(|l| l.0.starts_with('f')).unwrap().0, "f0", "the first of the tie");
}

#[test]
fn a_polygon_is_labelled_where_its_exact_shape_puts_it() {
    // Three discs of 80,000 vertices each (240,000 in all, past the 200,000 a display copy needs of a layer): the labels sit on
    // each centre, and the exact projection of the layer is never filled (#4178).
    let mut d = Dataset::new("g", GeometryType::Polygon, names());
    for (i, cx) in [4.0, 5.0, 6.0].into_iter().enumerate() {
        let n = 80_000;
        let ring: Vec<Coord> = (0..=n)
            .map(|k| {
                let a = (k % n) as f64 / n as f64 * std::f64::consts::TAU;
                Coord::new(cx + 0.3 * a.cos(), 3.0 + 0.3 * a.sin())
            })
            .collect();
        d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Text(format!("c{i}"))]);
    }
    // An off-view one, far away: no label, and no work for it.
    d.push(
        Some(Geometry::Polygon(vec![vec![vec![
            Coord::new(60.0, 40.0),
            Coord::new(61.0, 40.0),
            Coord::new(61.0, 41.0),
            Coord::new(60.0, 40.0),
        ]]])),
        vec![Value::Text("far".into())],
    );
    let mut m = Map::new("t");
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    let camera = Camera::new(rustgis_geom::lonlat_to_merc(Coord::new(5.0, 3.0)), 1200.0);
    m.camera = camera;
    let view = View { width: 1200.0, height: 800.0, pixels_per_point: 1.0, camera, sky: false };
    let got: Vec<(String, f32, f32)> =
        render_offscreen(&mut m, &view).unwrap().labels.iter().map(|l| (l.text.to_string(), l.x, l.y)).collect();
    assert!(m.layer(id).unwrap().projected_cache().is_empty(), "the labels did not fill the exact projection");
    assert!(m.layer(id).unwrap().display_cache().is_some());
    assert_eq!(got.len(), 3, "{got:?}");
    let mid = got.iter().find(|l| l.0 == "c1").unwrap();
    assert!((mid.2 - 400.0).abs() < 8.0, "on the view's centre line: {mid:?}");
    let (a, b) = (got.iter().find(|l| l.0 == "c0").unwrap(), got.iter().find(|l| l.0 == "c2").unwrap());
    assert!((a.2 - b.2).abs() < 0.5 && a.1 < mid.1 && mid.1 < b.1, "{got:?}");
}

#[test]
fn an_offset_label_of_a_polygon_just_out_of_view_is_placed_on_a_dense_screen() {
    // At two pixels a point, a label moved 170 points (reaching 226) in comes from a polygon 220 points
    // outside the view: found by its extent before its geometry is projected (#4178).
    let disc = |cx: f64, cy: f64, r: f64, name: &str| {
        let n = 80_000;
        let ring: Vec<Coord> = (0..=n)
            .map(|k| {
                let a = (k % n) as f64 / n as f64 * std::f64::consts::TAU;
                Coord::new(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect();
        (Geometry::Polygon(vec![vec![ring]]), vec![Value::Text(name.into())])
    };
    let mut d = Dataset::new("g", GeometryType::Polygon, names());
    for (cx, name) in [(5.0, "a"), (5.5, "b"), (-3.846, "edge")] {
        let (g, v) = disc(cx, 3.0, 0.01, name);
        d.push(Some(g), v);
    }
    let mut m = Map::new("t");
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    l.labels.default.offset = [170.0, 0.0];
    let camera = Camera::new(rustgis_geom::lonlat_to_merc(Coord::new(5.0, 3.0)), 1200.0);
    m.camera = camera;
    let view = View { width: 1200.0, height: 800.0, pixels_per_point: 2.0, camera, sky: false };
    let f = render_offscreen(&mut m, &view).unwrap();
    let got: Vec<String> = f.labels.iter().map(|l| l.text.to_string()).collect();
    assert!(got.iter().any(|t| t == "edge"), "{got:?}");
    assert!(m.layer(id).unwrap().projected_cache().is_empty(), "taken by the per-row path");
}

#[test]
fn an_offset_label_of_a_polygon_out_of_view_is_placed_at_a_reference_scale() {
    // The label moves 300 points at half size, reaching about 200: a polygon 180 points outside the
    // view still shows its label, so its extent is not skipped (#4178; the symbol-size factor goes
    // into the offset once, not into the pixels a point has as well).
    let disc = |cx: f64, cy: f64, r: f64, name: &str| {
        let n = 80_000;
        let ring: Vec<Coord> = (0..=n)
            .map(|k| {
                let a = (k % n) as f64 / n as f64 * std::f64::consts::TAU;
                Coord::new(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect();
        (Geometry::Polygon(vec![vec![ring]]), vec![Value::Text(name.into())])
    };
    let mut d = Dataset::new("g", GeometryType::Polygon, names());
    for (cx, name) in [(5.0, "a"), (5.5, "b"), (-3.414, "edge")] {
        let (g, v) = disc(cx, 3.0, 0.01, name);
        d.push(Some(g), v);
    }
    let mut m = Map::new("t");
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    l.labels.default.offset = [300.0, 0.0];
    // A reference scale that halves symbol sizes and the label offset with them (about 0.5).
    l.reference_scale = Some(2.14e6);
    let camera = Camera::new(rustgis_geom::lonlat_to_merc(Coord::new(5.0, 3.0)), 1200.0);
    m.camera = camera;
    let view = View { width: 1200.0, height: 800.0, pixels_per_point: 1.0, camera, sky: false };
    let f = render_offscreen(&mut m, &view).unwrap();
    let got: Vec<String> = f.labels.iter().map(|l| l.text.to_string()).collect();
    assert!(got.iter().any(|t| t == "edge"), "{got:?}");
    assert!(m.layer(id).unwrap().projected_cache().is_empty(), "taken by the per-row path");
}
