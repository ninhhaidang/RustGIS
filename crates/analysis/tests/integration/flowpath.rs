//! Flowpath Characteristics through `rustgis_analysis::run`: the longest, 10-85 and centroidal
//! flowpaths of a straight slope on the equator, with answers worked out by hand.

use rustgis_analysis::{Inputs, Output, RasterInput, ToolResult};
use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
use rustgis_data::{Coord, Dataset, Geometry, GeometryType, Value};
use serde_json::json;

/// A flowpath layer "fp", a basin layer "b" and a DEM "dem".
struct Layers {
    data: Vec<Dataset>,
    dem: Raster,
}

impl Inputs for Layers {
    fn dataset(&self, name: &str) -> Option<&Dataset> {
        self.data.iter().find(|d| d.name == name)
    }
    fn selection(&self, _: &str) -> &[usize] {
        &[]
    }
    fn raster(&self, name: &str) -> Option<RasterInput<'_>> {
        (name == "dem").then_some(RasterInput { raster: &self.dem, path: None, embedded: None, header_only: false })
    }
}

/// Metres in one cell (0.001°) along the equator, where the ellipsoid's geodesic is a circle of
/// radius a = 6,378,137 m.
fn cell() -> f64 {
    6_378_137.0 * std::f64::consts::PI / 180.0 * 0.001
}

/// 101 columns on the equator's row, 200 m at column 0 falling 2 m a column to 0 m at column 100.
fn slope_dem(z: impl Fn(u32) -> f32) -> Raster {
    let transform = GeoTransform { origin_x: 0.0, origin_y: 0.0005, pixel_width: 0.001, pixel_height: -0.001 };
    let values = (0..101).map(z).collect();
    Raster::new("dem", 101, 1, vec![values], transform, Crs::Epsg(4326), Some(-9999.), ColorHint::Gray, "Float32").unwrap()
}

/// The flowpath through the 101 cell centres on the equator, listed from its head (col 0) down.
fn flowpath(head_first: bool) -> Dataset {
    let mut pts: Vec<Coord> = (0..101).map(|k| Coord::new(0.0005 + 0.001 * f64::from(k), 0.0)).collect();
    if !head_first {
        pts.reverse();
    }
    let mut ds = Dataset::new("fp", GeometryType::Polyline, vec![]);
    ds.push_next(Some(Geometry::Line(vec![pts])), vec![]);
    ds
}

/// A rectangle around the flowpath's middle, its centroid at (0.05, 0.005).
fn basin() -> Dataset {
    let ring = [(-0.0005, -0.005), (0.1005, -0.005), (0.1005, 0.015), (-0.0005, 0.015), (-0.0005, -0.005)].map(|(x, y)| Coord::new(x, y));
    let mut ds = Dataset::new("b", GeometryType::Polygon, vec![]);
    ds.push_next(Some(Geometry::Polygon(vec![vec![ring.to_vec()]])), vec![]);
    ds
}

/// The rows as (kind, LENGTH, UP_ELEV, DN_ELEV, AVG_SLOPE) and the first and last point of each.
type Row = (String, f64, f64, f64, f64, Coord, Coord);

fn rows(r: &ToolResult) -> Vec<Row> {
    let Output::Layer(out) = &r.output else { panic!("a line layer") };
    let f = |i: usize, row: &[Value]| match row.get(i) {
        Some(Value::Float(v)) => *v,
        other => panic!("{other:?}"),
    };
    out.features
        .iter()
        .map(|feat| {
            let Some(Geometry::Line(parts)) = &feat.geometry else { panic!("a line") };
            let pts = &parts[0];
            let Some(Value::Text(kind)) = feat.attrs.get(1) else { panic!("kind") };
            assert_eq!(feat.attrs.first(), Some(&Value::Int(1)), "source row");
            (kind.clone(), f(2, &feat.attrs), f(3, &feat.attrs), f(4, &feat.attrs), f(5, &feat.attrs), pts[0], pts[pts.len() - 1])
        })
        .collect()
}

fn close(a: f64, b: f64) {
    assert!((a - b).abs() <= 1e-9 * b.abs().max(1.0), "{a} is not {b}");
}

#[test]
fn ten_85_and_centroidal_flowpaths_of_a_straight_slope() {
    let l = Layers { data: vec![flowpath(true), basin()], dem: slope_dem(|c| 200.0 - 2.0 * c as f32) };
    let r = rustgis_analysis::run("flowpathCharacteristics", &l, &json!({"flowpath": "fp", "input": "dem", "basins": "b"})).unwrap();
    assert!(r.losses.is_empty(), "{:?}", r.losses);
    let s = cell();
    let slope = 100.0 * 200.0 / (100.0 * s);
    let got = rows(&r);
    let kinds: Vec<&str> = got.iter().map(|g| g.0.as_str()).collect();
    assert_eq!(kinds, ["longest", "10-85", "centroidal"]);
    // The whole line: 100 cells, 200 m down to 0.
    let (_, len, up, dn, avg, first, last) = got[0];
    close(len, 100.0 * s);
    close(up, 200.0);
    close(dn, 0.0);
    close(avg, slope);
    // Listed head first, it is turned to start at its lower end, the outlet at x = 0.1005.
    assert!((first.x - 0.1005).abs() < 1e-12 && (last.x - 0.0005).abs() < 1e-12);
    // 10% is 10 cells from the outlet (z 20), 85% is 85 cells (z 170).
    let (_, len, up, dn, avg, first, last) = got[1];
    close(len, 75.0 * s);
    close(up, 170.0);
    close(dn, 20.0);
    close(avg, 100.0 * 150.0 / (75.0 * s));
    assert!((first.x - 0.1005 + 0.01).abs() < 1e-12 && (last.x - 0.1005 + 0.085).abs() < 1e-12);
    // The centroid's foot is (0.05, 0), halfway between two vertices, so z is 101 there.
    let (_, len, up, dn, avg, first, last) = got[2];
    // Found by a search along the geodesic, which resolves the nearest point to well under a millimetre.
    let expect = 0.0505 * 6_378_137.0 * std::f64::consts::PI / 180.0;
    assert!((len - expect).abs() < 1e-3, "{len} is not {expect}");
    assert!((up - 101.0).abs() < 1e-6, "{up} is not 101");
    close(dn, 0.0);
    close(avg, 100.0 * up / len);
    assert!((first.x - 0.1005).abs() < 1e-12 && (last.x - 0.05).abs() < 1e-8 && last.y.abs() < 1e-8);
    assert!(r.messages[0].starts_with("Measured 1 flowpath(s) of 'fp' on band 1 of 'dem': 3 segment(s) written."), "{:?}", r.messages);
    // The same line listed from its outlet gives the same rows.
    let l = Layers { data: vec![flowpath(false), basin()], dem: slope_dem(|c| 200.0 - 2.0 * c as f32) };
    let again = rustgis_analysis::run("flowpathCharacteristics", &l, &json!({"flowpath": "fp", "input": "dem", "basins": "b"})).unwrap();
    assert_eq!(rows(&again), got);
}

#[test]
fn no_basins_gives_no_centroidal_row_and_a_flat_line_is_refused() {
    let l = Layers { data: vec![flowpath(true), basin()], dem: slope_dem(|c| 200.0 - 2.0 * c as f32) };
    let r = rustgis_analysis::run("flowpathCharacteristics", &l, &json!({"flowpath": "fp", "input": "dem"})).unwrap();
    assert_eq!(rows(&r).len(), 2);
    assert!(r.losses.is_empty());
    // A basin that holds no flowpath's midpoint leaves the centroidal row out, and says so.
    let mut far = Dataset::new("b", GeometryType::Polygon, vec![]);
    let ring = [(5.0, 5.0), (6.0, 5.0), (6.0, 6.0), (5.0, 5.0)].map(|(x, y)| Coord::new(x, y));
    far.push_next(Some(Geometry::Polygon(vec![vec![ring.to_vec()]])), vec![]);
    let l = Layers { data: vec![flowpath(true), far], dem: slope_dem(|c| 200.0 - 2.0 * c as f32) };
    let r = rustgis_analysis::run("flowpathCharacteristics", &l, &json!({"flowpath": "fp", "input": "dem", "basins": "b"})).unwrap();
    assert_eq!(rows(&r).len(), 2);
    assert_eq!(r.losses.len(), 1);
    assert!(r.losses[0].text.starts_with("1 flowpath(s) have no centroidal flowpath"), "{:?}", r.losses);
    // A level model has no fall from head to outlet: nothing can be measured.
    let l = Layers { data: vec![flowpath(true)], dem: slope_dem(|_| 5.0) };
    let e = rustgis_analysis::run("flowpathCharacteristics", &l, &json!({"flowpath": "fp", "input": "dem"})).unwrap_err();
    assert!(e.starts_with("no flowpath of 'fp' could be measured"), "{e}");
}

/// A flowpath that repeats its outlet or its head with another height there is said to lose the one
/// no output row has; one repeated between them keeps both, and equal ones say nothing.
#[test]
fn a_height_lost_at_a_repeated_end_is_counted() {
    use rustgis_data::loss::LossCode;
    let none = f64::NAN;
    for (at, other, lost) in [(0, 7.0, 1), (100, 7.0, 1), (50, 7.0, 0), (0, 3.0, 0), (100, 3.0, 0), (0, none, 0), (100, none, 0)] {
        for head_first in [true, false] {
            let fp = flowpath(head_first);
            let Some(Geometry::Line(mut parts)) = fp.features.geometry(0).map(|g| g.into_owned()) else { panic!("a line") };
            let place = parts[0][at];
            parts[0].insert(at, place);
            let mut z = vec![3.0; 102];
            z[at] = other;
            let mut ds = Dataset::new("fp", GeometryType::Polyline, vec![]);
            let zm = rustgis_data::Zm::new(Some(z), None).unwrap();
            ds.push_next_shape(Some(rustgis_data::Shape::with_zm(Geometry::Line(parts), zm).unwrap()), vec![]);
            let l = Layers { data: vec![ds, basin()], dem: slope_dem(|c| 200.0 - 2.0 * c as f32) };
            let r =
                rustgis_analysis::run("flowpathCharacteristics", &l, &json!({"flowpath": "fp", "input": "dem", "basins": "b"})).unwrap();
            let said: Vec<_> = r.losses.iter().filter(|l| l.code == LossCode::DroppedZm).map(|l| l.text.as_str()).collect();
            if other != 7.0 {
                let Output::Layer(out) = &r.output else { panic!("a layer") };
                assert!(
                    out.features.rows().all(|row| row.zm().is_some_and(|zm| zm.z().unwrap().iter().all(|z| *z == 3.0))),
                    "{at} {other}"
                );
                assert_eq!(out.features.len(), 3, "{at} {other}");
            }
            if lost > 0 {
                assert!(matches!(&said[..], [t] if t.contains("1 point(s) lost a height or measure")), "{at} {other}: {said:?}");
            } else {
                assert!(said.is_empty(), "{at} {other}: {said:?}");
            }
        }
    }
}
