//! What leaves the session from features with heights (Z) or measures (M) (#726): GeoJSON holds a
//! vertex's height as its position's third number, and what a written form doesn't hold is
//! counted in one notice; a layer in x and y alone is written as before and says nothing.

use crate::loss::LossCode;
use crate::raster::Crs;
use crate::{Dataset, Geometry, GeometryType, Shape, Zm, ZmDrops, ZmHeld};
use rustgis_geom::Coord;
use serde_json::{Value as Json, json};

fn c(x: f64, y: f64) -> Coord {
    Coord::new(x, y)
}

fn ring(at: f64) -> Vec<Coord> {
    vec![c(at, 0.0), c(at + 1.0, 0.0), c(at + 1.0, 1.0), c(at, 0.0)]
}

/// Adds `geometry` with the height `z` gives each vertex and, `measured`, its place in vertex
/// order as its measure.
fn push(ds: &mut Dataset, geometry: Geometry, z: impl Fn(usize) -> f64, measured: bool) {
    let n = geometry.coord_count();
    let zm = Zm::new(Some((0..n).map(z).collect()), measured.then(|| (0..n).map(|i| i as f64).collect())).unwrap();
    let row = ds.features.len();
    ds.push(Some(geometry.clone()), vec![]);
    ds.features.set_shape(row, Some(Shape::with_zm(geometry, zm).unwrap()), &mut ZmDrops::default());
}

/// The positions of a `coordinates` value, in the order they are written.
fn positions(v: &Json) -> Vec<Vec<f64>> {
    let Some(items) = v.as_array() else { return Vec::new() };
    if items.iter().all(Json::is_number) {
        return vec![items.iter().filter_map(Json::as_f64).collect()];
    }
    items.iter().flat_map(positions).collect()
}

/// Each kind of geometry, of one part and of several, writes each vertex's height with that
/// vertex: across parts, holes and polygons, and for vertices at one place.
#[test]
fn geojson_writes_each_vertexs_height_as_its_third_number() {
    let shapes = [
        Geometry::Point(c(1.0, 2.0)),
        Geometry::MultiPoint(vec![c(1.0, 2.0), c(3.0, 4.0)]),
        Geometry::Line(vec![vec![c(5.0, 5.0), c(5.0, 5.0), c(5.0, 5.0)]]),
        Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 1.0)], vec![c(2.0, 2.0), c(3.0, 3.0), c(4.0, 4.0)]]),
        Geometry::Polygon(vec![vec![ring(0.0), ring(10.0)]]),
        Geometry::Polygon(vec![vec![ring(0.0), ring(10.0)], vec![ring(20.0)]]),
    ];
    for g in shapes {
        let mut ds = Dataset::new("shapes", g.kind(), vec![]);
        push(&mut ds, g.clone(), |i| i as f64 * 0.5, true);
        let text = crate::io::to_geojson_text(&ds).unwrap();
        let written: Json = serde_json::from_str(&text).unwrap();
        let mut expected = Vec::new();
        g.for_each_coord(|c| expected.push(vec![c.x, c.y, expected.len() as f64 * 0.5]));
        assert_eq!(positions(&written["features"][0]["geometry"]["coordinates"]), expected, "{text}");
        assert_eq!(crate::io::to_geojson(&ds), written);
        assert_eq!(crate::io::geometry_to_geojson_with(&g, ds.features.zm(0)), written["features"][0]["geometry"]);
        // The kind and the nesting are those of the same geometry in x and y.
        assert_eq!(crate::io::geometry_to_geojson(&g)["type"], written["features"][0]["geometry"]["type"]);
    }
}

/// A height of 0 is written; a vertex without one is written in x and y, never as 0 or null; and
/// measures alone are written as nothing, not as heights.
#[test]
fn a_missing_height_isnt_written_and_a_measure_is_no_height() {
    let line = Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 0.0), c(2.0, 0.0)]]);
    let zm = Zm::new(Some(vec![0.0, f64::NAN, -3.5]), None).unwrap();
    assert_eq!(
        crate::io::geometry_to_geojson_with(&line, Some(&zm))["coordinates"],
        json!([[0.0, 0.0, 0.0], [1.0, 0.0], [2.0, 0.0, -3.5]])
    );
    let measures = Zm::new(None, Some(vec![7.0, 8.0, 9.0])).unwrap();
    assert_eq!(crate::io::geometry_to_geojson_with(&line, Some(&measures)), crate::io::geometry_to_geojson(&line));
}

/// A layer held in another system is converted in x and y as it is written, whole or a feature at
/// a time, and each vertex keeps its height.
#[test]
fn heights_stay_with_their_vertices_through_a_conversion() {
    let mut ds = Dataset::new("lines", GeometryType::Polyline, vec![]);
    let utm = Crs::from_epsg(32631).unwrap();
    push(&mut ds, Geometry::Line(vec![vec![c(451_000.0, 5_411_000.0), c(452_000.0, 5_412_000.0)]]), |i| 10.0 + i as f64, false);
    (ds.held_in, ds.crs) = (utm, Some(utm));
    let mut out = Vec::new();
    crate::io::write_geojson_in_lonlat(&ds, &mut out).unwrap();
    let written: Json = serde_json::from_slice(&out).unwrap();
    let at = positions(&written["features"][0]["geometry"]["coordinates"]);
    assert_eq!(at.iter().map(|p| p[2]).collect::<Vec<_>>(), [10.0, 11.0]);
    assert!(at.iter().all(|p| p[0].abs() < 3.0 && (48.0..50.0).contains(&p[1])), "{at:?}");
    assert_eq!(crate::io::to_geojson(&ds.in_lonlat_leaving_out().unwrap().0), written);
}

/// What an export leaves out is said once with its count, by what the format holds; clean input
/// says nothing.
#[test]
fn an_export_counts_the_heights_and_measures_it_leaves_out() {
    let mut mixed = Dataset::new("wells", GeometryType::Point, vec![]);
    push(&mut mixed, Geometry::Point(c(1.0, 1.0)), |_| 5.0, true);
    push(&mut mixed, Geometry::Point(c(2.0, 2.0)), |_| 5.0, false);
    mixed.push(Some(Geometry::Point(c(3.0, 3.0))), vec![]);
    let mut heights = Dataset::new("spots", GeometryType::Point, vec![]);
    push(&mut heights, Geometry::Point(c(1.0, 1.0)), |_| 0.0, false);
    let mut flat = Dataset::new("flat", GeometryType::Point, vec![]);
    flat.push(Some(Geometry::Point(c(1.0, 1.0))), vec![]);

    let notes = |layers: &[&Dataset], format: &str| {
        crate::export_notes_holding(layers.iter().map(|ds| (*ds, ds.extent())), "out", Crs::LonLat, ZmHeld::of(format))
    };
    for format in ["shp", "gpkg", "fgb", "parquet", "csv", "kml", "gpx", "wkt"] {
        let said = notes(&[&mixed], format);
        assert_eq!(said.len(), 1, "{format}: {said:?}");
        assert_eq!(said[0].loss, Some(LossCode::DroppedZm));
        assert_eq!(
            said[0].text,
            "out: 2 feature(s) of wells have Z or M values (heights or measures), which are left out: it holds x and y only"
        );
        assert!(notes(&[&flat], format).is_empty());
    }
    // A caller that doesn't say what it holds is taken to hold neither.
    assert_eq!(crate::export_notes([(&heights, heights.extent())], "out", Crs::LonLat).len(), 1);
    assert_eq!(
        crate::zm_left_out_note([&mixed, &heights, &flat], "out", ZmHeld::Neither).unwrap().text,
        "out: 3 feature(s) of 2 layers (wells, spots) have Z or M values (heights or measures), which are left out: it holds x and y only"
    );
    // GeoJSON holds the heights, under either extension: only measures are left out.
    for format in ["geojson", "json", "JSON"] {
        let said = notes(&[&mixed, &heights], format);
        assert_eq!(said.len(), 1, "{format}: {said:?}");
        assert_eq!(said[0].text, "out: 1 feature(s) of wells have M values (measures), which are left out: it holds x, y and heights only");
        assert!(notes(&[&heights, &flat], format).is_empty());
    }
    assert!(crate::zm_left_out_note([&mixed], "out", ZmHeld::Both).is_none());
}

/// A vertex's lack of a value is nothing left out; a height some of a feature's vertices lack is
/// said of GeoJSON, whole or a chunk at a time, as some programs read 0 there.
#[test]
fn a_missing_value_is_no_loss_and_heights_in_part_are_said() {
    let line = || Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 1.0)]]);
    let zm = |z: [f64; 2], m: Option<[f64; 2]>| Zm::new(Some(z.to_vec()), m.map(|m| m.to_vec())).unwrap();
    let nan = f64::NAN;
    let of = |zm: Zm| {
        let mut ds = Dataset::new("t", GeometryType::Polyline, vec![]);
        ds.push(Some(line()), vec![]);
        ds.features.set_shape(0, Some(Shape::with_zm(line(), zm).unwrap()), &mut ZmDrops::default());
        ds
    };
    let texts = |ds: &Dataset, held: ZmHeld| {
        crate::export_notes_holding([(ds, ds.extent())], "out", Crs::LonLat, held)
            .into_vec()
            .into_iter()
            .map(|n| (n.loss, n.text))
            .collect::<Vec<_>>()
    };
    let empty = of(zm([nan, nan], Some([nan, nan])));
    assert!(texts(&empty, ZmHeld::Neither).is_empty() && texts(&empty, ZmHeld::Heights).is_empty());
    // 0 is a value.
    let zero = of(zm([0.0, 0.0], Some([nan, 0.0])));
    assert_eq!(texts(&zero, ZmHeld::Neither).len(), 1);
    let said = texts(&zero, ZmHeld::Heights);
    assert!(said.len() == 1 && said[0].1.contains("M values (measures)"), "{said:?}");
    let part = of(zm([0.0, nan], None));
    let said = texts(&part, ZmHeld::Heights);
    let expected = "1 feature(s) of t have heights at some of their vertices only: the others are written without one, which some programs, such as GDAL, read as 0";
    assert_eq!(said, [(None, format!("out: {expected}"))]);
    assert_eq!(texts(&part, ZmHeld::Neither).len(), 1);
}
