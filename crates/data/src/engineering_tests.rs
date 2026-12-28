//! A local engineering system (`Crs::Engineering`, #1971): read, written and measured as its own
//! metres, never as a place on the globe.

use crate::loss::LossCode;
use crate::raster::{Crs, wkt};
use crate::{Geometry, Measure};

/// A cross-section drawn in local metres: X along the section, Y the elevation.
const SECTION: &str = r#"{"type":"FeatureCollection","crs":{"type":"name","properties":{"name":"ENGINEERING"}},"features":[{"type":"Feature","properties":{"n":1},"geometry":{"type":"LineString","coordinates":[[0,0],[250.5,-40.25]]}}]}"#;

fn section() -> crate::Dataset {
    crate::io::read_geojson(SECTION, "Section").unwrap().0
}

fn line_of(ds: &crate::Dataset) -> Vec<rustgis_geom::Coord> {
    match ds.features.geometry(0).as_deref() {
        Some(Geometry::Line(parts)) => parts.concat(),
        other => panic!("not a line: {other:?}"),
    }
}

#[test]
fn engineering_is_typed_in_any_case_and_saved_by_name() {
    for typed in ["engineering", "ENGINEERING", " Engineering "] {
        assert_eq!(Crs::parse(typed), Ok(Crs::Engineering), "{typed}");
    }
    assert_eq!(serde_json::to_string(&Crs::Engineering).unwrap(), "\"Engineering\"");
    assert_eq!(serde_json::from_str::<Crs>("\"Engineering\"").unwrap(), Crs::Engineering);
    assert_eq!(Crs::parse(&Crs::Engineering.code()), Ok(Crs::Engineering));
    assert_eq!(Crs::parse(&Crs::Engineering.definition_text()), Ok(Crs::Engineering));
}

#[test]
fn engineering_wkt_is_read_in_metres_only() {
    let written = wkt::to_wkt(Crs::Engineering).unwrap();
    assert_eq!(wkt::read_wkt(&written), Ok((Crs::Engineering, None)));
    let wkt2 = r#"ENGCRS["Section",EDATUM["Local"],CS[Cartesian,2],AXIS["x",east],AXIS["y",north],LENGTHUNIT["metre",1]]"#;
    assert_eq!(wkt::read_wkt(wkt2), Ok((Crs::Engineering, None)));
    let feet = wkt::read_wkt(r#"LOCAL_CS["Drawing",LOCAL_DATUM["L",32767],UNIT["foot",0.3048]]"#).unwrap_err();
    assert!(feet.contains("foot") && feet.contains("metres only"), "{feet}");
    let (crs, note) = wkt::read_wkt(r#"LOCAL_CS["Drawing"]"#).unwrap();
    assert_eq!(crs, Crs::Engineering);
    assert_eq!(note.and_then(|n| n.loss), Some(LossCode::AssumedEngineeringCrs));
    // Not a plane in metres: a polar system, or an axis in degrees after one in metres.
    let polar = r#"ENGCRS["Radar",EDATUM["Local"],CS[polar,2],AXIS["distance",away],AXIS["bearing",clockwise],LENGTHUNIT["metre",1]]"#;
    assert!(wkt::read_wkt(polar).unwrap_err().contains("polar"));
    let angle = r#"ENGCRS["Radar",EDATUM["Local"],CS[Cartesian,2],AXIS["x",east,LENGTHUNIT["metre",1]],AXIS["y",north,ANGLEUNIT["degree",0.0174532925199433]]]"#;
    assert!(wkt::read_wkt(angle).unwrap_err().contains("degree"));
    // Axes pointing west or south would mirror it.
    let south = r#"LOCAL_CS["Drawing",LOCAL_DATUM["L",32767],UNIT["metre",1],AXIS["X",EAST],AXIS["Y",SOUTH]]"#;
    assert!(wkt::read_wkt(south).unwrap_err().contains("west or south"));
}

/// Typed as a command's `crs` (Define Projection, XY Table To Point), a local system without a
/// unit is said as it is when read from a file; one in metres says nothing.
#[test]
fn a_typed_engineering_wkt_without_a_unit_is_said() {
    let typed = r#"LOCAL_CS["Drawing"]"#;
    assert_eq!(Crs::parse(typed), Ok(Crs::Engineering));
    let note = wkt::typed_crs_note(typed, Crs::Engineering).unwrap();
    assert_eq!(note.loss, Some(LossCode::AssumedEngineeringCrs));
    assert_eq!(wkt::typed_crs_note(&wkt::to_wkt(Crs::Engineering).unwrap(), Crs::Engineering), None);
    assert_eq!(wkt::typed_crs_note("ENGINEERING", Crs::Engineering), None);
}

#[test]
fn engineering_is_named_by_its_word_or_its_wkt() {
    for named in ["ENGINEERING", " engineering", r#"LOCAL_CS["Drawing"]"#, &wkt::to_wkt(Crs::Engineering).unwrap()] {
        assert!(Crs::names_engineering(named), "{named}");
    }
    for other in ["EPSG:32633", r#"LOCAL_CS["Drawing",UNIT["foot",0.3048]]"#, &wkt::to_wkt(Crs::LonLat).unwrap()] {
        assert!(!Crs::names_engineering(other), "{other}");
    }
}

#[test]
fn engineering_never_converts_to_a_georeferenced_system() {
    assert!(Crs::Engineering.engineering_mismatch(Crs::LonLat).is_some());
    assert!(Crs::Epsg(32633).engineering_mismatch(Crs::Engineering).is_some());
    assert_eq!(Crs::Engineering.engineering_mismatch(Crs::Engineering), None);
    assert_eq!(Crs::LonLat.engineering_mismatch(Crs::Epsg(32633)), None);
}

/// A drawing is drawn and framed where the map lays it, and never given out as a place on the
/// globe: in longitude/latitude, or as GeoJSON there.
#[test]
fn an_engineering_drawing_is_drawn_but_never_placed() {
    let ds = section();
    assert!(ds.lonlat_conversion().unwrap_err().contains("local engineering system"));
    assert!(ds.in_lonlat().is_err());
    assert!(crate::io::write_geojson_in_lonlat(&ds, &mut Vec::new()).is_err());
    assert!(ds.drawn_conversion().is_ok());
    assert!(!ds.lonlat_extent().is_empty());
    // A layer with nothing in it yet takes the system: it has no places to move.
    let mut empty = crate::Dataset::new("New", crate::GeometryType::Point, vec![]);
    empty.hold_as(Crs::Engineering, Some(Crs::Engineering)).unwrap();
    assert_eq!(empty.coord_crs(), Crs::Engineering);
}

/// A layer is never re-held across the line between a local drawing and the globe.
#[test]
fn engineering_layers_are_never_held_in_a_georeferenced_system() {
    let mut ds = section();
    assert!(ds.hold_in(Crs::Epsg(32633)).unwrap_err().contains("local engineering system"));
    assert_eq!(line_of(&ds)[1].x, 250.5, "nothing changed");
    let (mut lonlat, _) = crate::io::read_geojson(r#"{"type":"Point","coordinates":[10,50]}"#, "P").unwrap();
    assert!(lonlat.hold_in(Crs::Engineering).is_err());
    assert!(lonlat.in_crs(Crs::Engineering).is_err());
    // Not even in Web Mercator, whose plane the drawing is laid on.
    assert!(section().in_crs(Crs::WebMercator).is_err());
    // Nor written in another system by any writer.
    let dir = tempfile::tempdir().unwrap();
    assert!(crate::io::write_path_in(&section(), &dir.path().join("s.gpkg"), Crs::Epsg(32633)).is_err());
    // A layer with no places yet crosses nothing, either way.
    let mut empty = crate::Dataset::new("New", crate::GeometryType::Point, vec![]);
    empty.hold_in(Crs::Engineering).unwrap();
    empty.hold_in(Crs::WebMercator).unwrap();
    assert_eq!(empty.coord_crs(), Crs::WebMercator);
    // Even with GeometryType::None, once a row actually carries geometry it cannot cross the line.
    let mut untyped = crate::Dataset::new("Untyped", crate::GeometryType::None, vec![]);
    untyped.hold_in(Crs::Engineering).unwrap();
    untyped.push(Some(Geometry::Point(rustgis_geom::Coord::new(10.0, 20.0))), vec![]);
    assert!(untyped.hold_in(Crs::LonLat).is_err());
    assert_eq!(untyped.coord_crs(), Crs::Engineering);
}

#[test]
fn engineering_geojson_keeps_its_coordinates_exactly() {
    let ds = section();
    assert_eq!(ds.coord_crs(), Crs::Engineering);
    assert_eq!(ds.crs, Some(Crs::Engineering));
    let line = line_of(&ds);
    assert_eq!((line[0].x, line[0].y, line[1].x, line[1].y), (0.0, 0.0, 250.5, -40.25));
}

#[test]
fn engineering_layers_write_and_read_back_in_their_own_metres() {
    let ds = section();
    let dir = tempfile::tempdir().unwrap();
    for ext in ["gpkg", "shp", "fgb"] {
        let path = dir.path().join(format!("section.{ext}"));
        crate::io::write_path_in(&ds, &path, Crs::Engineering).unwrap();
        let (back, report) = crate::io::read_path(&path).unwrap();
        assert_eq!(back.coord_crs(), Crs::Engineering, "{ext}");
        assert!(report.messages.is_empty(), "{ext}: {:?}", report.messages);
        for (a, b) in line_of(&back).iter().zip(line_of(&ds)) {
            assert!((a.x - b.x).abs() < 1e-9 && (a.y - b.y).abs() < 1e-9, "{ext}: {a:?} {b:?}");
        }
    }
    // GeoJSON (and KML, GPX, GeoParquet) are longitude/latitude, where the drawing has no place.
    let refused = crate::export_error(&ds, Crs::LonLat).unwrap();
    assert!(refused.contains("GeoPackage, Shapefile, FlatGeobuf or CSV"), "{refused}");
    // Nor is a georeferenced layer written as an engineering drawing.
    let (lonlat, _) = crate::io::read_geojson(r#"{"type":"Point","coordinates":[10,50]}"#, "P").unwrap();
    assert!(crate::export_error(&lonlat, Crs::Engineering).is_some());
}

#[test]
fn engineering_shapes_measure_in_local_metres_away_from_the_origin() {
    // Far from y = 0, where Web Mercator's plane, on which the drawing is laid, is stretched
    // 1/cos(lat) against the ellipsoid: its own metres, not the ellipsoid's.
    let square = r#"{"type":"FeatureCollection","crs":{"type":"name","properties":{"name":"ENGINEERING"}},"features":[{"type":"Feature","properties":{},"geometry":{"type":"Polygon","coordinates":[[[0,5000000],[100,5000000],[100,5000100],[0,5000100],[0,5000000]]]}}]}"#;
    let (ds, _) = crate::io::read_geojson(square, "Square").unwrap();
    let g = ds.features.geometry(0).unwrap();
    let area = ds.wgs84_measure(&g, Measure::Area).unwrap().unwrap();
    assert!((area - 10_000.0).abs() < 1e-6, "{area}");
    let perimeter = ds.wgs84_measure(&g, Measure::Perimeter).unwrap().unwrap();
    assert!((perimeter - 400.0).abs() < 1e-9, "{perimeter}");
    // Drawing conversions stay reversible outside Web Mercator's ±85.05° latitude clamp.
    let t = Crs::Engineering.transformer().unwrap();
    let far = rustgis_geom::Coord::new(10.0, 30_000_000.0);
    let back = t.from_lonlat(t.to_lonlat(far).unwrap()).unwrap();
    assert!((back.x - far.x).abs() < 1e-6 && (back.y - far.y).abs() < 1e-6, "{back:?}");
}
