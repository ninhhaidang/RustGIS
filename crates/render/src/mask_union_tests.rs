//! A mask is the union of the features its layer draws (#6335), where rings and filters make that hard.

use super::*;
use rustgis_data::{Dataset, Field, FieldType, Value};

fn ring(points: &[(f64, f64)]) -> Vec<Coord> {
    points.iter().chain(points.first()).map(|(x, y)| Coord::new(*x, *y)).collect()
}

fn square(x: f64, y: f64, half: f64) -> Vec<Coord> {
    ring(&[(x - half, y - half), (x + half, y - half), (x + half, y + half), (x - half, y + half)])
}

/// A red layer over the world, masked by polygons (each its rings) numbered from 1 and named P1 on.
fn masked(shapes: Vec<Vec<Vec<Coord>>>) -> (Map, u32) {
    let mut m = Map::new("Map");
    m.basemap = rustgis_map::Basemap::Blank;
    m.graticule = false;
    let mut world = Dataset::new("World", GeometryType::Polygon, vec![]);
    for (lon, lat) in (0..12).flat_map(|x| (0..6).map(move |y| (-165.0 + 30.0 * f64::from(x), -75.0 + 30.0 * f64::from(y)))) {
        world.push(Some(Geometry::Polygon(vec![vec![square(lon, lat, 15.0)]])), vec![]);
    }
    let id = m.add_dataset(world);
    let layer = m.layer_mut(id).unwrap();
    let symbol = rustgis_map::Symbol { fill: Rgba::rgb(255, 0, 0), stroke_width: 0.0, ..layer.renderer.base_symbol() };
    (layer.renderer, layer.mask) = (rustgis_map::Renderer::Single(symbol), Some("Mask".into()));
    let mut d = Dataset::new("Mask", GeometryType::Polygon, vec![Field::new("n", FieldType::Integer), Field::new("name", FieldType::Text)]);
    for (i, rings) in (1i64..).zip(shapes) {
        d.push(Some(Geometry::Polygon(vec![rings])), vec![Value::Int(i), Value::Text(format!("P{i}"))]);
    }
    let mask = m.add_dataset(d);
    m.layer_mut(mask).unwrap().visible = false;
    (m, mask)
}

/// A view of 400 by 200 pixels, 0.1 degrees each on a flat map.
fn view(lon: f64, lat: f64, res: f64) -> View {
    let camera = Camera::new(rustgis_geom::lonlat_to_merc(Coord::new(lon, lat)), res);
    View { width: 400.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false }
}

const TENTH: f64 = rustgis_geom::MERCATOR_R * std::f64::consts::PI / 1800.0;

/// Whether the red layer shows at each place.
fn red(m: &mut Map, view: &View, env: &Env, at: &[(f64, f64)]) -> Vec<bool> {
    let pm = render_offscreen_with(m, view, env).unwrap().pixmap;
    let globe = m.projection.is_globe().then(|| Globe::new(&view.camera, view.width, view.height));
    at.iter()
        .map(|(lon, lat)| {
            let c = Coord::new(*lon, *lat);
            let (x, y) = match &globe {
                Some(g) => g.forward(c).unwrap(),
                None => view.to_screen(rustgis_geom::lonlat_to_merc(c)),
            };
            let p = pm.pixel(x as u32, y as u32).unwrap();
            p.red() > 150 && p.green() < 100
        })
        .collect()
}

/// A loop that turns the other way takes nothing from the feature under it, and the middle of a
/// star drawn in one stroke is out, as its layer draws it and [`Map::mask_leaves_out`] says.
#[test]
fn rings_that_cross_themselves_join_the_union() {
    let bow = vec![ring(&[(-6.0, -4.0), (6.0, 4.0), (6.0, -4.0), (-6.0, 4.0)])];
    let star = vec![
        (0..5).map(|i| f64::from(i * 2) / 5.0 * std::f64::consts::TAU).map(|a| Coord::new(14.0 + 4.0 * a.cos(), 4.0 * a.sin())).collect(),
    ];
    // Over the bow's two lobes, one square each.
    let shapes = vec![bow, vec![square(-5.0, 0.0, 1.5)], vec![square(5.0, 0.0, 1.5)], star];
    let at = [(-5.0, 0.0), (5.0, 0.0), (-5.0, 2.5), (5.0, 2.5), (0.0, 3.0), (14.0, 0.0), (17.5, 0.0)];
    let want = [true, true, true, true, false, false, true];
    let (mut m, _) = masked(shapes);
    assert_eq!(red(&mut m, &view(0.0, 0.0, TENTH), &Env::default(), &at), want);
    let out = at.map(|(x, y)| m.mask_leaves_out("Mask", rustgis_geom::lonlat_to_merc(Coord::new(x, y)), 1e6));
    assert_eq!(out, want.map(|shown| Some(!shown)));
}

/// A hole in a ring round the pole is a hole, and a feature over its edge adds to it, wherever along
/// it the ring starts and whichever way it turns.
#[test]
fn a_ring_round_a_pole_masks_on_the_globe() {
    // As files hold Antarctica: along the coast, then down the antimeridian to the pole and back.
    for (start, reversed) in [(-65.0, false), (-65.0, true), (-75.0, false), (-75.0, true)] {
        let coast = |i: i32| {
            let lon = -180.0 + 5.0 * f64::from(i);
            Coord::new(lon, -70.0 + (start + 70.0) * (3.0 * (lon + 180.0)).to_radians().cos())
        };
        let mut land: Vec<Coord> = (0..=72).map(coast).collect();
        land.extend([Coord::new(180.0, -90.0), Coord::new(-180.0, -90.0), coast(0)]);
        if reversed {
            land.reverse();
        }
        let (mut m, _) = masked(vec![vec![land, square(40.0, -84.0, 3.0)], vec![square(100.0, -70.0, 8.0)]]);
        m.projection = rustgis_map::Projection::Globe;
        let at = [(40.0, -84.0), (-60.0, -84.0), (100.0, -77.0), (100.0, -63.5), (100.0, -58.0)];
        let shown = red(&mut m, &view(40.0, -84.0, 380_000.0), &Env::default(), &at);
        assert_eq!(shown, [false, true, true, true, false], "from {start}, reversed {reversed}");
    }
}

/// A mask layer filtered by the map series page masks by that page's features.
#[test]
fn a_mask_follows_the_series_page() {
    let (mut m, mask) = masked(vec![vec![square(-10.0, 0.0, 4.0)], vec![square(10.0, 0.0, 4.0)]]);
    let at = [(-10.0, 0.0), (10.0, 0.0)];
    for query in ["name = @page_name", "n = @page_number"] {
        m.layer_mut(mask).unwrap().definition_query = Some(query.into());
        for (number, want) in [(1, [true, false]), (2, [false, true])] {
            let page = rustgis_data::query::SeriesPage { feature_id: 0, name: format!("P{number}"), number };
            let env = Env { page: Some(std::sync::Arc::new(page)), ..Env::default() };
            assert_eq!(red(&mut m, &view(0.0, 0.0, TENTH), &env, &at), want, "{query} on page {number}");
        }
    }
}

/// A filtered mask read a batch at a time numbers its rows through the batches, and measures them in
/// the system the file is in.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_mask_read_in_batches_filters_as_its_layer_does() {
    rustgis_data::source::shp::use_temporary_index_dir();
    // Two polygons apart, each of enough vertices for a batch of its own.
    let round = |x: f64, r: f64| -> Vec<Coord> {
        let n = 300_000;
        let mut v: Vec<Coord> = (0..n)
            .map(|i| f64::from(i) / f64::from(n) * std::f64::consts::TAU)
            .map(|a| rustgis_geom::lonlat_to_merc(Coord::new(x + r * a.cos(), r * a.sin())))
            .collect();
        v.extend(v.first().copied());
        v
    };
    let mut d = Dataset::new("Mask", GeometryType::Polygon, vec![Field::new("n", FieldType::Integer)]);
    for (n, x, r) in [(1, -10.0, 2.0), (2, -4.0, 2.0), (3, 4.0, 2.0), (4, 10.0, 4.0)] {
        d.push(Some(Geometry::Polygon(vec![vec![round(x, r)]])), vec![Value::Int(n)]);
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mask.shp");
    for (ext, bytes) in rustgis_data::io::shapefile_parts(&d).unwrap().0 {
        std::fs::write(path.with_extension(ext), bytes).unwrap();
    }
    let mercator = rustgis_data::raster::Crs::WebMercator;
    let source: Box<dyn rustgis_data::source::FeatureSource> =
        Box::new(rustgis_data::source::shp::ShpSource::open_path_in(&path, "mask", Some(mercator)).unwrap());
    assert_eq!(source.coord_crs(), mercator);
    let mut batches = 0;
    visit_draw(source.as_ref(), None, None, &mut |_| {
        batches += 1;
        Ok(())
    })
    .unwrap();
    assert!(batches > 1, "the file is read in one batch");
    let (mut m, held) = masked(vec![]);
    m.remove_layers(&[held]);
    let id = m.add_streamed("Mask", rustgis_map::source::SourceLayer::from_path(path.to_string_lossy(), None, source));
    m.layer_mut(id).unwrap().visible = false;
    let at = [(-10.0, 0.0), (-4.0, 0.0), (4.0, 0.0), (10.0, 0.0)];
    // About 0.15 million square kilometres for the small ones, 0.6 for the large.
    for (query, want) in [("@row_number > 2", [false, false, true, true]), ("$area > 3e11", [false, false, false, true])] {
        m.layer_mut(id).unwrap().definition_query = Some(query.into());
        assert_eq!(red(&mut m, &view(0.0, 0.0, TENTH), &Env::default(), &at), want, "{query}");
    }
}

/// Cells that share densified sides, as a graticule densified for reprojection has, leave no seam.
#[test]
fn a_grid_of_densified_cells_leaves_no_seam() {
    // Six cells of 3 degrees each way, half a pixel off the pixel grid, 500 vertices a side.
    let cell = |i: u32, j: u32| {
        let (west, south) = (-9.05 + 3.0 * f64::from(i), -9.05 + 3.0 * f64::from(j));
        let side = |from: (f64, f64), to: (f64, f64)| {
            (0..500).map(f64::from).map(move |k| (from.0 + (to.0 - from.0) * k / 500.0, from.1 + (to.1 - from.1) * k / 500.0))
        };
        let c = [(west, south), (west + 3.0, south), (west + 3.0, south + 3.0), (west, south + 3.0)];
        vec![ring(&c.iter().zip(c.iter().cycle().skip(1)).flat_map(|(a, b)| side(*a, *b)).collect::<Vec<_>>())]
    };
    let (mut m, _) = masked((0..6).flat_map(|i| (0..6).map(move |j| cell(i, j))).collect());
    let v = view(0.0, 0.0, TENTH);
    let pm = render_offscreen_with(&mut m, &v, &Env::default()).unwrap().pixmap;
    // Well inside the grid: 8 degrees each way of the middle.
    let seams = (120..280).flat_map(|x| (20..180).map(move |y| (x, y))).filter(|&(x, y)| pm.pixel(x, y).unwrap().green() > 50).count();
    assert_eq!(seams, 0);
}
