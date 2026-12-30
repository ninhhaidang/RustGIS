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
        assert_eq!(crate::io::geometry_to_geojson_with(&g, ds.features.zm(0).as_deref()), written["features"][0]["geometry"]);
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
    {
        let format = "csv";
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
    // GeoPackage, FlatGeobuf, Shapefile (zipped or not), and CSV with WKT hold both.
    for format in ["gpkg", "fgb", "shp", "zip", "wkt"] {
        assert!(notes(&[&mixed, &heights], format).is_empty(), "{format}");
    }
    // GeoJSON holds the heights, under either extension, and so does GeoParquet 1.1: only measures
    // are left out.
    for format in ["geojson", "json", "JSON", "parquet"] {
        let said = notes(&[&mixed, &heights], format);
        assert_eq!(said.len(), 1, "{format}: {said:?}");
        assert_eq!(said[0].text, "out: 1 feature(s) of wells have M values (measures), which are left out: it holds x, y and heights only");
        assert!(notes(&[&heights, &flat], format).is_empty());
    }
    for format in ["kml", "kmz", "gpx"] {
        let said = notes(&[&mixed], format);
        assert_eq!(said.len(), 2, "{format}: {said:?}");
        assert!(said.iter().any(|note| note.loss == Some(LossCode::DroppedVerticalCrs)), "{format}: {said:?}");
        let measures = said.iter().find(|note| note.loss == Some(LossCode::DroppedZm)).unwrap();
        assert_eq!(
            measures.text,
            "out: 1 feature(s) of wells have M values (measures), which are left out: it holds x, y and heights only"
        );
        assert!(notes(&[&flat], format).is_empty());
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
    assert!(texts(&part, ZmHeld::HeightsOrNan).is_empty(), "NaN is read as no height");
}

/// Heights read without their vertical system are marked as in an unknown one, unless the layer's own
/// code says it: a compound one's vertical part, or the ellipsoid of a geographic 3D one (#726).
#[test]
fn heights_read_record_their_vertical_system_or_that_it_is_unknown() {
    use crate::crs_block::CrsBlock;
    let position = |crs: &str, at: &str| {
        let text = format!(
            r#"{{"type":"FeatureCollection",{crs}"features":[{{"type":"Feature","properties":{{}},"geometry":{{"type":"Point","coordinates":{at}}}}}]}}"#
        );
        crate::io::read_geojson(&text, "t").unwrap().0
    };
    let named = |code: u32| format!(r#""crs":{{"type":"name","properties":{{"name":"urn:ogc:def:crs:EPSG::{code}"}}}},"#);
    assert_eq!(position("", "[1,2,3]").crs_block, Some(CrsBlock::unknown()));
    assert_eq!(position("", "[1,2,0]").crs_block, Some(CrsBlock::unknown()), "0 is a height");
    assert_eq!(position("", "[1,2]").crs_block, None);
    assert_eq!(position(&named(28992), "[155000,463000,3]").crs_block, Some(CrsBlock::unknown()));
    let nap = position(&named(7415), "[155000,463000,3]").crs_block;
    assert_eq!((nap.is_some(), nap), (true, CrsBlock::of_epsg(5709)));
    assert_eq!(position(&named(4979), "[1,2,3]").crs_block, Some(CrsBlock::ellipsoidal()));
    // Not above the ellipsoid of a datum its coordinates aren't in; a geocentric Z is no height.
    for (own, held_in, block) in [
        (4979, Crs::LonLat, Some(CrsBlock::ellipsoidal())),
        (4979, Crs::Epsg(2056), Some(CrsBlock::unknown())),
        (4978, Crs::Epsg(4978), None),
        // CGCS2000 and IGS20, with only a ballpark to WGS 84.
        (4480, Crs::Epsg(4480), None),
        (10177, Crs::Epsg(10177), None),
    ] {
        let mut ds = position("", "[1,2,3]");
        (ds.crs, ds.held_in) = (Some(Crs::Epsg(own)), held_in);
        ds.record_vertical(None);
        assert_eq!(ds.crs_block, block, "{own} {held_in:?}");
        // Whatever is recorded, it is given in longitude/latitude, as tools take it.
        if own != 4978 {
            assert!(ds.in_lonlat().is_ok(), "{own} {held_in:?}");
        }
    }
    // Of a collection split by geometry type, for the layers with heights only.
    let mixed = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"GeometryCollection","geometries":[{"type":"Point","coordinates":[1,2,3]},{"type":"LineString","coordinates":[[1,2],[3,4]]}]}}]}"#;
    let (point, report) = crate::io::read_geojson_for_import(mixed, "t").unwrap();
    let blocks: Vec<_> = std::iter::once(&point).chain(&report.split).map(|ds| (ds.geometry_type, ds.crs_block.clone())).collect();
    assert_eq!(blocks.len(), 2);
    assert!(
        blocks.contains(&(GeometryType::Point, Some(CrsBlock::unknown()))) && blocks.contains(&(GeometryType::Polyline, None)),
        "{blocks:?}"
    );
    // One the file gives is recorded for features with heights, and for none yet read.
    let nap = CrsBlock::of_epsg(5709);
    let empty = Dataset::new("t", GeometryType::Point, vec![]);
    for (mut ds, recorded) in [(position("", "[1,2,3]"), nap.clone()), (position("", "[1,2]"), None), (empty, nap.clone())] {
        ds.record_vertical(nap.clone());
        assert_eq!(ds.crs_block, recorded);
    }
}

/// An export of heights to a format that can't hold their known vertical system says so (#726), and one
/// to a system that names another, or of heights in an unknown one, that they aren't converted; not
/// one without heights, of heights in an unknown system where the file names none, in x and y only
/// (which says the heights are left out), or in the system that has them.
#[test]
fn an_export_says_the_vertical_system_it_leaves_out() {
    use crate::crs_block::CrsBlock;
    let point = || Geometry::Point(c(1.0, 2.0));
    let of = |z: Option<f64>, block: Option<CrsBlock>| {
        let mut ds = Dataset::new("t", GeometryType::Point, vec![]);
        ds.push(Some(point()), vec![]);
        if let Some(z) = z {
            let shape = Shape::with_zm(point(), Zm::new(Some(vec![z]), None).unwrap()).unwrap();
            ds.features.set_shape(0, Some(shape), &mut ZmDrops::default());
        }
        ds.crs_block = block;
        ds
    };
    let nap = CrsBlock::of_epsg(5709);
    assert!(nap.is_some());
    let rd_nap = Crs::from_epsg(7415).unwrap();
    for (ds, crs, held, said) in [
        (of(Some(0.0), nap.clone()), Crs::LonLat, ZmHeld::Both, 0),
        (of(Some(0.0), nap.clone()), Crs::LonLat, ZmHeld::HeightsOrNan, 0),
        (of(Some(0.0), nap.clone()), Crs::from_epsg(28992).unwrap(), ZmHeld::Both, 0),
        // A Shapefile's `.prj` names one system.
        (of(Some(0.0), nap.clone()), Crs::from_epsg(28992).unwrap(), ZmHeld::of("shp"), 1),
        (of(Some(0.0), nap.clone()), rd_nap, ZmHeld::of("shp"), 0),
        // A local system has no place on the Earth for one.
        (of(Some(0.0), nap.clone()), Crs::Engineering, ZmHeld::Both, 1),
        (of(Some(0.0), nap.clone()), Crs::LonLat, ZmHeld::Heights, 1),
        (of(Some(0.0), nap.clone()), Crs::LonLat, ZmHeld::Neither, 0),
        (of(Some(0.0), nap.clone()), rd_nap, ZmHeld::Both, 0),
        (of(Some(0.0), Some(CrsBlock::unknown())), Crs::LonLat, ZmHeld::Both, 0),
        (of(Some(f64::NAN), nap.clone()), Crs::LonLat, ZmHeld::Both, 0),
        (of(None, nap), Crs::LonLat, ZmHeld::Both, 0),
    ] {
        let notes = crate::export_notes_holding([(&ds, ds.extent())], "out", crs, held);
        let lost: Vec<_> = notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedVerticalCrs)).collect();
        assert_eq!(lost.len(), said, "{held:?} {crs:?}: {notes:?}");
        assert!(lost.iter().all(|n| n.text.contains("'NAP height'")), "{lost:?}");
    }
    // A table has the code of its system alone.
    let table = |ds: &Dataset, crs: Crs| crate::vertical_left_out_of_table(ds, 1, "public.t", crs).map(|n| (n.loss, n.text));
    let of_nap = of(Some(0.0), CrsBlock::of_epsg(5709));
    let (code, text) = table(&of_nap, Crs::LonLat).unwrap();
    assert!(code == Some(crate::loss::LossCode::DroppedVerticalCrs) && text.contains("('NAP height') isn't written"), "{text}");
    assert_eq!(table(&of_nap, rd_nap), None);
    assert_eq!(table(&of(Some(0.0), Some(CrsBlock::unknown())), Crs::LonLat), None);
    let navd88 = CrsBlock::of_epsg(5703);
    let mut ellipsoidal = of(Some(3.0), None);
    ellipsoidal.crs = Some(Crs::Epsg(4979));
    let wgs84_3d = Crs::Epsg(4979);
    let written = |ds: &Dataset, crs: Crs, held: ZmHeld| {
        let notes = crate::export_notes_holding([(ds, ds.extent())], "out", crs, held);
        let mut lost = notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedVerticalCrs)).map(|n| n.text.clone());
        lost.next()
    };
    for (ds, crs, own, named) in [
        (of(Some(0.0), navd88.clone()), rd_nap, "'NAVD88 height'", "'NAP height'"),
        (of(Some(0.0), Some(CrsBlock::unknown())), rd_nap, "not known", "'NAP height'"),
        (of(Some(0.0), None), rd_nap, "not known", "'NAP height'"),
        (ellipsoidal.clone(), rd_nap, "heights above the ellipsoid of EPSG:4979", "'NAP height'"),
        (of(Some(0.0), navd88.clone()), wgs84_3d, "'NAVD88 height'", "heights above the ellipsoid of EPSG:4979"),
    ] {
        let said = written(&ds, crs, ZmHeld::Both).unwrap();
        assert!(said.contains(&format!("their vertical system is {own},")) && said.ends_with(&format!("is {named}")), "{said}");
        assert_eq!(written(&ds, crs, ZmHeld::Neither), None);
    }
    assert_eq!(written(&ellipsoidal, wgs84_3d, ZmHeld::Both), None);
    assert_eq!(written(&ellipsoidal, Crs::LonLat, ZmHeld::Heights), None, "GeoJSON's heights are those");
    assert!(written(&ellipsoidal, Crs::LonLat, ZmHeld::Both).unwrap().contains("isn't written"));
    assert_eq!(written(&of(None, navd88), rd_nap, ZmHeld::Both), None);
}

/// A layer with no system of its own is written in the project's without its vertical part when nothing
/// says its heights are in that (#6095), and in the whole of it when they are, when it has none, or
/// when the project's says nothing of heights.
#[test]
fn a_default_export_names_no_vertical_system_the_heights_are_not_known_to_be_in() {
    use crate::crs_block::CrsBlock;
    let of = |z: Option<f64>, block: Option<CrsBlock>| {
        let mut ds = Dataset::new("t", GeometryType::Point, vec![]);
        let at = Geometry::Point(c(5.0, 52.0));
        ds.push(Some(at.clone()), vec![]);
        if let Some(z) = z {
            let shape = Shape::with_zm(at, Zm::new(Some(vec![z]), None).unwrap()).unwrap();
            ds.features.set_shape(0, Some(shape), &mut ZmDrops::default());
        }
        ds.crs_block = block;
        ds
    };
    let unknown = || Some(CrsBlock::unknown());
    let above = || Some(CrsBlock::ellipsoidal());
    let (nap, navd88) = (CrsBlock::of_epsg(5709), CrsBlock::of_epsg(5703));
    assert!(nap.is_some() && navd88.is_some());
    // As a layer read in place describes its rows before they are read.
    let unread = Dataset::new("t", GeometryType::Point, vec![]);
    for (ds, project, written) in [
        (of(Some(3.0), unknown()), 7415, 28992),
        (of(Some(3.0), None), 7415, 28992),
        (of(Some(3.0), navd88), 7415, 28992),
        (of(Some(3.0), above()), 7415, 28992),
        (unread, 7415, 28992),
        (of(Some(3.0), nap.clone()), 7415, 7415),
        (of(None, None), 7415, 7415),
        (of(None, unknown()), 7415, 7415),
        (of(Some(3.0), unknown()), 28992, 28992),
        // Geographic 3D systems: heights above the ellipsoid are converted to the one written in.
        (of(Some(3.0), unknown()), 4979, 4326),
        (of(Some(3.0), nap), 4979, 4326),
        (of(Some(3.0), above()), 4979, 4979),
        (of(Some(3.0), unknown()), 4937, 4258),
    ] {
        let case = format!("{:?} in {project}", ds.crs_block);
        for ext in ["gpkg", "fgb", "parquet", "shp"] {
            let (crs, note) = crate::io::default_export_in(&ds, &format!("a.{ext}"), Crs::from_epsg(project));
            assert_eq!(Some(crs), Crs::from_epsg(written), "{case}, {ext}");
            let note = note.unwrap();
            let part = note.contains(&format!("x and y written in EPSG:{written}")) && note.contains(&format!("(EPSG:{project})"));
            assert_eq!(part, written != project, "{case}, {ext}: {note}");
        }
        assert_eq!(crate::io::default_export_in(&ds, "a.geojson", Crs::from_epsg(project)), (Crs::LonLat, None), "{case}");
    }
}

/// Heights recorded as above the ellipsoid of the layer's own datum are written above that of the
/// target's: those EPSG:4979 and GeoJSON say, whatever the layer's datum. Written where nothing says
/// so, they are said.
#[test]
fn an_export_says_heights_above_the_layers_own_ellipsoid() {
    let written = |held_in: Crs, crs: Crs, held: ZmHeld| {
        let point = Geometry::Point(c(1.0, 2.0));
        let mut ds = Dataset::new("t", GeometryType::Point, vec![]);
        push(&mut ds, point, |_| 3.0, false);
        ds.held_in = held_in;
        ds.crs_block = Some(crate::crs_block::CrsBlock::ellipsoidal());
        crate::vertical_left_out_of(&ds, 1, "out", crs, held).map(|n| n.text)
    };
    let wgs84_3d = Crs::Epsg(4979);
    // WGS 84 in degrees, in UTM 32N, and as a custom PROJ definition.
    let custom_wgs84 = Crs::parse("+proj=utm +zone=32 +datum=WGS84 +units=m +no_defs").unwrap();
    for held_in in [Crs::LonLat, Crs::Epsg(32632), custom_wgs84] {
        assert_eq!(written(held_in, wgs84_3d, ZmHeld::Both), None);
        assert_eq!(written(held_in, Crs::LonLat, ZmHeld::Heights), None);
        let said = written(held_in, Crs::LonLat, ZmHeld::Both).unwrap();
        assert!(said.contains("(heights above the ellipsoid of EPSG:4979) isn't written"), "{said}");
    }
    // ETRS89 in UTM 32N and in geographic 3D (EPSG:4937): what EPSG:4937 says, and converted to
    // WGS 84's, what EPSG:4979 and GeoJSON say; not what geocentric ETRS89 (EPSG:4936) does.
    let (etrs89, etrs89_3d, etrs89_geocent) = (Crs::Epsg(25832), Crs::Epsg(4937), Crs::Epsg(4936));
    for held_in in [etrs89, etrs89_3d] {
        for (crs, held) in [(etrs89_3d, ZmHeld::Both), (wgs84_3d, ZmHeld::Both), (Crs::LonLat, ZmHeld::Heights)] {
            assert_eq!(written(held_in, crs, held), None);
        }
        let said = written(held_in, etrs89_geocent, ZmHeld::Both).unwrap();
        assert!(said.contains("is heights above the ellipsoid of its own datum, and the one of EPSG:4936"), "{said}");
    }
    let said = written(etrs89, etrs89, ZmHeld::Both).unwrap();
    assert!(said.contains("(heights above the ellipsoid of its own datum) isn't written"), "{said}");
}

fn xml_heights_fixture() -> Dataset {
    let mut ds = Dataset::new("heights", GeometryType::Polyline, vec![]);
    let line = Geometry::Line(vec![vec![c(10.0, 48.0), c(10.0, 48.0), c(11.0, 49.0), c(12.0, 50.0)]]);
    let zm = Zm::new(Some(vec![-5.0, 0.0, f64::NAN, 6.0]), Some(vec![9.0, 8.0, 7.0, 6.0])).unwrap();
    ds.push(Some(line.clone()), vec![]);
    ds.features.set_shape(0, Some(Shape::with_zm(line, zm).unwrap()), &mut ZmDrops::default());
    push(&mut ds, Geometry::Point(c(1.0, 2.0)), |_| 12.0, false);
    ds.crs_block = Some(crate::crs_block::CrsBlock::of_epsg(5773).unwrap());
    ds
}

#[test]
fn xml_export_heights_kml_and_kmz_round_trip() {
    let ds = xml_heights_fixture();
    for extension in ["kml", "kmz"] {
        let (bytes, _) = crate::io::write_bytes(&ds, extension).unwrap();
        let layers = crate::kml::read(&format!("heights.{extension}"), &bytes).unwrap();
        assert_eq!(layers.len(), 2, "{extension}");
        for layer in layers {
            let written = &layer.dataset;
            let zm = written.features.zm(0).expect("KML round trip keeps vertex heights");
            let z = zm.z().unwrap();
            match written.geometry_type {
                GeometryType::Point => assert_eq!(z, [12.0]),
                GeometryType::Polyline => {
                    assert_eq!(z.len(), 4);
                    assert_eq!((z[0], z[1], z[3]), (-5.0, 0.0, 6.0));
                    assert!(z[2].is_nan());
                }
                other => panic!("unexpected geometry {other:?}"),
            }
            assert!(zm.m().is_none());
            assert_eq!(written.crs_block, ds.crs_block);
        }
        let notes = crate::export_notes_holding([(&ds, ds.extent())], "out", Crs::LonLat, ZmHeld::of(extension));
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(notes.iter().any(|note| note.loss.is_none() && note.text.contains("1 feature(s)") && note.text.contains("read as 0")));
        assert!(notes.iter().any(|note| note.loss == Some(LossCode::DroppedZm) && note.text.contains("1 feature(s)")));
    }
}

#[test]
fn xml_export_heights_gpx_round_trips_elevations() {
    let ds = xml_heights_fixture();
    let text = crate::interop::to_gpx(&ds, None).unwrap();
    assert!(text.contains("<wpt lat=\"2\" lon=\"1\"><ele>12</ele><name>"), "{text}");
    assert!(text.contains("<trkpt lat=\"49\" lon=\"11\"/>"), "{text}");
    let layers = crate::gpx::read("heights.gpx", text.as_bytes()).unwrap();
    let layer = |suffix: &str| &layers.iter().find(|(ds, _)| ds.name.ends_with(suffix)).unwrap().0;
    let heights = |ds: &Dataset| {
        ds.features
            .rows()
            .flat_map(|row| {
                let z = row.zm().and_then(|z| z.z().map(<[f64]>::to_vec)).unwrap_or_else(|| vec![f64::NAN]);
                z.into_iter().map(|z| z.is_finite().then_some(z))
            })
            .collect::<Vec<_>>()
    };
    let waypoints = layer("waypoints");
    let track = [Some(-5.0), Some(0.0), None, Some(6.0)];
    assert_eq!(heights(waypoints), [Some(12.0)]);
    assert_eq!(heights(layer(" tracks")), track);
    assert_eq!(heights(layer("track points")), track);

    let ele = waypoints.field_index("ele").unwrap();
    assert_eq!(waypoints.features.value(0, ele).as_f64(), Some(12.0));
    let reexported = crate::interop::to_gpx(waypoints, crate::io::name_field(waypoints)).unwrap();
    assert_eq!(reexported.matches("<ele>").count(), 1, "{reexported}");
    assert!(reexported.contains("<ele>12</ele>"), "{reexported}");
    let notes = |ds: &Dataset| crate::io::gpx_notes(ds, crate::io::name_field(ds), "out").unwrap();
    let supported = notes(waypoints);
    assert!(supported.iter().all(|note| !note.text.contains("'ele'")), "{supported:?}");
    let mut differing = waypoints.clone();
    differing.features.set_value(0, ele, crate::Value::Int(13));
    let lost = notes(&differing);
    assert!(lost.iter().any(|note| note.loss == Some(LossCode::DroppedValue) && note.text.contains("'ele'")), "{lost:?}");

    // Of a multipoint, only where every waypoint of it writes the value.
    for (z, kept) in [([12.0, 12.0], true), ([12.0, 9.0], false)] {
        let mut points = Dataset::new("points", GeometryType::Point, vec![crate::Field::new("ele", crate::FieldType::Double)]);
        let zm = Zm::new(Some(z.to_vec()), None).unwrap();
        let shape = Shape::with_zm(Geometry::MultiPoint(vec![c(1.0, 2.0), c(3.0, 4.0)]), zm).unwrap();
        points.push_shape(Some(shape), vec![crate::Value::Float(12.0)]);
        let said = notes(&points);
        assert_eq!(said.iter().all(|note| !note.text.contains("'ele'")), kept, "{z:?}: {said:?}");
    }

    let notes = crate::export_notes_holding([(&ds, ds.extent())], "out", Crs::LonLat, ZmHeld::of("gpx"));
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(notes.iter().any(|note| note.loss == Some(LossCode::DroppedVerticalCrs) && note.text.contains("read as metres")));
    assert!(notes.iter().any(|note| note.loss == Some(LossCode::DroppedZm) && note.text.contains("1 feature(s)")));
}

#[test]
fn xml_export_heights_follow_polygon_rings_and_parts() {
    let mut ds = Dataset::new("heights", GeometryType::Polygon, vec![]);
    let hole = vec![c(0.5, 0.1), c(0.75, 0.1), c(0.75, 0.2), c(0.5, 0.1)];
    let polygon = Geometry::Polygon(vec![vec![ring(0.0), hole], vec![ring(20.0)]]);
    push(&mut ds, polygon, |i| (i / 4 + 1) as f64, false);
    let kml = crate::interop::to_kml(&ds, None).unwrap();
    let layers = crate::kml::read("polygons.kml", kml.as_bytes()).unwrap();
    assert_eq!(
        layers[0].dataset.features.zm(0).expect("KML keeps heights on both outer and inner rings").z().unwrap(),
        [1.0, 1.0, 1.0, 1.0, 2.0, 2.0, 2.0, 2.0, 3.0, 3.0, 3.0, 3.0]
    );
    let gpx = crate::interop::to_gpx(&ds, None).unwrap();
    assert_eq!(gpx.matches("<ele>1</ele>").count(), 4);
    assert!(!gpx.contains("<ele>2</ele>"));
    assert_eq!(gpx.matches("<ele>3</ele>").count(), 4);
    let notes = crate::io::gpx_notes(&ds, None, "out").unwrap();
    assert!(notes.iter().any(|note| note.loss == Some(LossCode::DroppedRing) && note.text.contains("1 with heights")), "{notes:?}");
}
