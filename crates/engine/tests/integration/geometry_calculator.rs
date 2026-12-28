use rustgis_engine::{
    Project, Session,
    data::{Dataset, Field, FieldType, Geometry, GeometryType, Value},
    geom::Coord,
};
use serde_json::json;

fn session(kind: GeometryType, geometries: Vec<Option<Geometry>>) -> (Session, u32) {
    rustgis_engine::plugins::store::set_dir(Some(std::env::temp_dir().join("rustgis-geometry-calc-test-plugins")));
    let mut s = Session::new(Project::default());
    let mut ds = Dataset::new("test", kind, vec![Field::new("result", FieldType::Double), Field::new("integer", FieldType::Integer)]);
    for g in geometries {
        ds.push(g, vec![Value::Float(99.0), Value::Int(99)]);
    }
    let id = s.map_mut().add_dataset(ds);
    s.active_layer = Some(id);
    (s, id)
}

#[test]
fn selected_units_overwrite_and_undo() {
    let line = |x| Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(x, 0.0)]]));
    let (mut s, id) = session(GeometryType::Polyline, vec![line(1.0), line(2.0), None]);
    s.map_mut().layer_mut(id).unwrap().selection = vec![1];
    let mut p = json!({"layer":id,"field":"result","property":"length","unit":"km","scope":"selected"});
    assert!(s.run("edit.calculateGeometry", &p).is_err());
    assert_eq!(s.map().layer(id).unwrap().dataset.value(1, 0).as_f64(), Some(99.0));
    p["overwrite"] = json!(true);
    assert_eq!(s.run("edit.calculateGeometry", &p).unwrap()["rows"], 1);
    let value = s.map().layer(id).unwrap().dataset.value(1, 0).as_f64().unwrap();
    assert!((222.6..222.7).contains(&value), "{value}"); // the ellipsoid: the sphere gives 222.39
    assert_eq!(s.map().layer(id).unwrap().dataset.value(0, 0).as_f64(), Some(99.0));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.map().layer(id).unwrap().dataset.value(1, 0).as_f64(), Some(99.0));
    p["create"] = json!(true);
    p["field"] = json!("metres");
    p["unit"] = json!("m");
    p["scope"] = json!("all");
    assert_eq!(s.run("edit.calculateGeometry", &p).unwrap()["nulls"], 1);
    let ds = &s.map().layer(id).unwrap().dataset;
    let fi = ds.field_index("metres").unwrap();
    assert!((ds.value(1, fi).as_f64().unwrap() / value - 1000.0).abs() < 1e-9);
    assert_eq!(ds.value(2, fi), &Value::Null);
    s.run("edit.undo", &json!({})).unwrap();
    assert!(s.map().layer(id).unwrap().dataset.field_index("metres").is_none());
    s.map_mut().layer_mut(id).unwrap().selection.clear();
    p["scope"] = json!("selected");
    assert!(s.run("edit.calculateGeometry", &p).is_err());
    assert!(s.map().layer(id).unwrap().dataset.field_index("metres").is_none());
}

#[test]
fn areas_are_on_the_wgs84_ellipsoid() {
    // An equator 1° × 1° box measured by GeographicLib itself (pyproj.Geod / Polygon.Compute on
    // WGS 84); the attribute table's Calculate Geometry values are checked against those (#939).
    let ring = vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(1.0, 1.0), Coord::new(0.0, 1.0)];
    let (mut s, id) = session(GeometryType::Polygon, vec![Some(Geometry::Polygon(vec![vec![ring]]))]);
    s.run("edit.calculateGeometry", &json!({"layer":id,"field":"result","overwrite":true,"property":"area","unit":"m2","scope":"all"}))
        .unwrap();
    let actual = s.map().layer(id).unwrap().dataset.value(0, 0).as_f64().unwrap();
    assert!((actual - 12_308_778_361.469).abs() < 0.001, "{actual}");
    s.run("edit.calculateGeometry", &json!({"layer":id,"field":"result","overwrite":true,"property":"perimeter","unit":"m","scope":"all"}))
        .unwrap();
    let actual = s.map().layer(id).unwrap().dataset.value(0, 0).as_f64().unwrap();
    assert!((actual - 443_770.917).abs() < 0.001, "{actual}");
}

#[test]
fn polygon_holes_multipart_and_area_units() {
    let ring = |x: f64, size: f64| {
        vec![Coord::new(x, 0.0), Coord::new(x + size, 0.0), Coord::new(x + size, size), Coord::new(x, size), Coord::new(x, 0.0)]
    };
    let outer = ring(0.0, 0.01);
    let hole = ring(0.002, 0.002);
    let part = ring(0.02, 0.005);
    let expected = rustgis_engine::geom::wgs84_ring_perimeter_area_m2(&outer).1
        - rustgis_engine::geom::wgs84_ring_perimeter_area_m2(&hole).1
        + rustgis_engine::geom::wgs84_ring_perimeter_area_m2(&part).1;
    let (mut s, id) = session(GeometryType::Polygon, vec![Some(Geometry::Polygon(vec![vec![outer, hole], vec![part]]))]);
    for (unit, divisor) in [("m2", 1.0), ("km2", 1e6), ("ha", 1e4), ("ac", 4046.8564224)] {
        s.run("edit.calculateGeometry", &json!({"layer":id,"field":"result","overwrite":true,"property":"area","unit":unit,"scope":"all"}))
            .unwrap();
        let actual = s.map().layer(id).unwrap().dataset.value(0, 0).as_f64().unwrap();
        assert!((actual - expected / divisor).abs() < 1e-6);
    }
    assert!(
        s.run("edit.calculateGeometry", &json!({"layer":id,"field":"bad","create":true,"property":"length","unit":"m","scope":"all"}))
            .is_err()
    );
    assert!(s.map().layer(id).unwrap().dataset.field_index("bad").is_none());
}

#[test]
fn coordinates_projection_rounding_and_atomic_validation() {
    let (mut s, id) = session(GeometryType::Point, vec![Some(Geometry::Point(Coord::new(117.0, 3.0)))]);
    let mut p = json!({"layer":id,"field":"result","overwrite":true,"property":"x","unit":"deg","scope":"all"});
    s.run("edit.calculateGeometry", &p).unwrap();
    assert_eq!(s.map().layer(id).unwrap().dataset.value(0, 0).as_f64(), Some(117.0));
    p["unit"] = json!("projected");
    p["epsg"] = json!(32650);
    s.run("edit.calculateGeometry", &p).unwrap();
    assert!((s.map().layer(id).unwrap().dataset.value(0, 0).as_f64().unwrap() - 500000.0).abs() < 1.0);
    p["epsg"] = json!(4326);
    assert!(s.run("edit.calculateGeometry", &p).is_err());
    assert!((s.map().layer(id).unwrap().dataset.value(0, 0).as_f64().unwrap() - 500000.0).abs() < 1.0);
    p["unit"] = json!("deg");
    p["property"] = json!("y");
    p["field"] = json!("integer");
    s.run("edit.calculateGeometry", &p).unwrap();
    assert_eq!(s.map().layer(id).unwrap().dataset.value(0, 1), &Value::Int(3));
    s.map_mut().editing.settings.enabled = false;
    assert!(s.run("edit.calculateGeometry", &p).is_err());
}

#[test]
fn longitude_bounds_and_failed_calculation_preserve_data() {
    for x in [-180.0, 180.0] {
        let (mut s, id) = session(GeometryType::Point, vec![Some(Geometry::Point(Coord::new(x, 0.0)))]);
        s.run(
            "edit.calculateGeometry",
            &json!({
                "layer": id, "field": "result", "overwrite": true,
                "property": "x", "unit": "deg", "scope": "all"
            }),
        )
        .unwrap();
        assert_eq!(s.map().layer(id).unwrap().dataset.value(0, 0).as_f64(), Some(x));
    }

    for x in [-180.001, 180.001, -1e300, 1e300] {
        let (mut s, id) =
            session(GeometryType::Point, vec![Some(Geometry::Point(Coord::new(117.0, 3.0))), Some(Geometry::Point(Coord::new(x, 0.0)))]);
        let mut p = json!({
            "layer": id, "field": "result", "overwrite": true,
            "property": "x", "unit": "deg", "scope": "all"
        });

        let error = s.run("edit.calculateGeometry", &p).unwrap_err();
        assert!(error.contains("invalid coordinates"), "{error}");
        for row in 0..2 {
            assert_eq!(s.map().layer(id).unwrap().dataset.value(row, 0).as_f64(), Some(99.0),);
        }

        p["create"] = json!(true);
        p["field"] = json!("new_x");
        assert!(s.run("edit.calculateGeometry", &p).is_err());
        assert!(s.map().layer(id).unwrap().dataset.field_index("new_x").is_none());
    }
}

/// A buffer near the antimeridian runs past 180°: its area is still measured, while a point's
/// coordinate must stay a real longitude.
#[test]
fn polygons_across_the_antimeridian_are_measured() {
    let (mut s, id) = session(GeometryType::Point, vec![Some(Geometry::Point(Coord::new(179.99, 0.0)))]);
    let name = s.map().layer(id).unwrap().name.clone();
    s.run("gp.run", &json!({"tool": "buffer", "params": {"input": name, "distance": 10, "units": "Kilometers"}})).unwrap();
    let buffer = s.map().layers.iter().find(|l| l.geometry_type() == GeometryType::Polygon).map(|l| l.id).unwrap();
    let mut max_x = f64::MIN;
    for f in s.map().layer(buffer).unwrap().dataset.features.iter() {
        f.geometry.as_ref().unwrap().for_each_coord(|c| max_x = max_x.max(c.x));
    }
    assert!(max_x > 180.0, "the buffer crosses the antimeridian: {max_x}");
    s.run(
        "edit.calculateGeometry",
        &json!({"layer": buffer, "field": "area", "create": true, "property": "area", "unit": "km2", "scope": "all"}),
    )
    .unwrap();
    let ds = &s.map().layer(buffer).unwrap().dataset;
    let area = ds.value(0, ds.field_index("area").unwrap()).as_f64().unwrap();
    assert!((300.0..330.0).contains(&area), "about π·10² km²: {area}");

    let ring = vec![Coord::new(179.0, 0.0), Coord::new(181.0, 0.0), Coord::new(181.0, 1.0), Coord::new(179.0, 1.0), Coord::new(179.0, 0.0)];
    let (mut s, id) = session(GeometryType::Polygon, vec![Some(Geometry::Polygon(vec![vec![ring]]))]);
    for property in ["area", "perimeter"] {
        let unit = if property == "area" { "km2" } else { "km" };
        let p = json!({"layer": id, "field": "result", "overwrite": true, "property": property, "unit": unit, "scope": "all"});
        s.run("edit.calculateGeometry", &p).unwrap();
        assert!(s.map().layer(id).unwrap().dataset.value(0, 0).as_f64().unwrap() > 0.0);
    }
}

#[test]
fn area_in_square_feet_is_43560_per_acre() {
    let ring = vec![Coord::new(0.0, 0.0), Coord::new(0.001, 0.0), Coord::new(0.001, 0.001), Coord::new(0.0, 0.001), Coord::new(0.0, 0.0)];
    let (mut s, id) = session(GeometryType::Polygon, vec![Some(Geometry::Polygon(vec![vec![ring]]))]);
    let mut p = json!({"layer": id, "field": "result", "property": "area", "unit": "ac", "scope": "all", "overwrite": true});
    s.run("edit.calculateGeometry", &p).unwrap();
    let acres = s.map().layer(id).unwrap().dataset.value(0, 0).as_f64().unwrap();
    p["unit"] = json!("ft2");
    s.run("edit.calculateGeometry", &p).unwrap();
    let feet = s.map().layer(id).unwrap().dataset.value(0, 0).as_f64().unwrap();
    assert!((feet / acres - 43_560.0).abs() < 1e-8);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.map().layer(id).unwrap().dataset.value(0, 0).as_f64(), Some(acres));
}

#[test]
fn area_in_square_miles_is_one_per_640_acres() {
    let ring = vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(1.0, 1.0), Coord::new(0.0, 1.0), Coord::new(0.0, 0.0)];
    let (mut s, id) = session(GeometryType::Polygon, vec![Some(Geometry::Polygon(vec![vec![ring]]))]);
    let mut p = json!({"layer": id, "field": "result", "property": "area", "unit": "ac", "scope": "all", "overwrite": true});
    s.run("edit.calculateGeometry", &p).unwrap();
    let acres = s.map().layer(id).unwrap().dataset.value(0, 0).as_f64().unwrap();
    p["unit"] = json!("mi2");
    s.run("edit.calculateGeometry", &p).unwrap();
    let miles = s.map().layer(id).unwrap().dataset.value(0, 0).as_f64().unwrap();
    assert!((acres / miles - 640.0).abs() < 1e-10);
}

/// The rejected unit lists only the requested property's units, including coordinate choices.
#[test]
fn invalid_unit_lists_the_property_units() {
    for (kind, property, invalid, valid) in [
        (GeometryType::Polygon, "area", "sqft", "m2, km2, ha, ac, ft2, mi2"),
        (GeometryType::Polygon, "perimeter", "m2", "m, km, ft, mi"),
        (GeometryType::Polyline, "length", "m2", "m, km, ft, mi"),
        (GeometryType::Point, "x", "m", "deg, projected"),
    ] {
        let (mut s, id) = session(kind, vec![None]);
        let error = s
            .run(
                "edit.calculateGeometry",
                &json!({
                    "layer": id, "field": "result", "overwrite": true,
                    "property": property, "unit": invalid, "scope": "all"
                }),
            )
            .unwrap_err();
        assert_eq!(error, format!("unit does not match the property; valid units: {valid}"));
        assert_eq!(s.map().layer(id).unwrap().dataset.value(0, 0), &Value::Float(99.0));
    }
}

/// The square of #4050: 1000 m sides in SIRGAS 2000 / UTM zone 23S (EPSG:31983), held in
/// longitude/latitude.
fn utm_square() -> Geometry {
    let ring = [
        (-42.95, -20.78),
        (-42.94039825087839, -20.779885056421822),
        (-42.940275712220355, -20.788915065023822),
        (-42.949878031632636, -20.789030063058185),
        (-42.95, -20.78),
    ];
    Geometry::Polygon(vec![vec![ring.iter().map(|&(x, y)| Coord::new(x, y)).collect()]])
}

fn calculate(s: &mut Session, id: u32, property: &str, unit: &str, epsg: serde_json::Value) -> Result<f64, String> {
    let p = json!({"layer": id, "field": "result", "overwrite": true, "property": property, "unit": unit, "epsg": epsg, "scope": "all"});
    s.run("edit.calculateGeometry", &p)?;
    Ok(s.map().layer(id).unwrap().dataset.value(0, 0).as_f64().unwrap())
}

/// With a projected `epsg`, area and perimeter are planar in it, as QGIS's "None / Planimetric"
/// gives them; without it, or with `null`, they stay on the ellipsoid (#4050).
#[test]
fn area_and_perimeter_are_planar_in_a_given_projected_system() {
    let (mut s, id) = session(GeometryType::Polygon, vec![Some(utm_square())]);
    let area = calculate(&mut s, id, "area", "m2", json!(31983)).unwrap();
    assert!((area - 1_000_000.0).abs() < 0.01, "{area}");
    assert!((calculate(&mut s, id, "area", "ha", json!(31983)).unwrap() - 100.0).abs() < 1e-6);
    let perimeter = calculate(&mut s, id, "perimeter", "m", json!(31983)).unwrap();
    assert!((perimeter - 4000.0).abs() < 1e-5, "{perimeter}");
    let area = calculate(&mut s, id, "area", "m2", json!(null)).unwrap();
    assert!((area - 999_669.169).abs() < 0.001, "{area}");
    let perimeter = calculate(&mut s, id, "perimeter", "m", json!(null)).unwrap();
    assert!((perimeter - 3_999.338).abs() < 0.001, "{perimeter}");
    // Left out, as before #4050: the ellipsoid, to the last digit of a code given as null.
    let p = json!({"layer": id, "field": "result", "overwrite": true, "property": "area", "unit": "m2", "scope": "all"});
    assert_eq!(s.run("edit.calculateGeometry", &p).unwrap()["measured"], "WGS 84 ellipsoid");
    assert_eq!(s.map().layer(id).unwrap().dataset.value(0, 0).as_f64(), Some(area));
    let p = json!({"layer": id, "field": "result", "overwrite": true, "property": "area", "unit": "m2", "epsg": 31983, "scope": "all"});
    assert_eq!(s.run("edit.calculateGeometry", &p).unwrap()["measured"], "planar in EPSG:31983");
}

/// A polygon around the pole of a polar system, held there: on its plane as its vertices are,
/// however small, and on the ellipsoid by the straight edges it has there (#5280).
#[test]
fn a_projected_ring_around_a_pole_is_measured_on_its_plane_and_on_the_ground() {
    use rustgis_engine::data::raster::Crs;
    for size in [5.0, 1e5] {
        let ring = [(size, 0.0), (-size, size), (-size, -size)].map(|(x, y)| Coord::new(x, y)).to_vec();
        let (mut s, id) = session(GeometryType::Polygon, vec![Some(Geometry::Polygon(vec![vec![ring]]))]);
        let ds = &mut s.map_mut().layer_mut(id).unwrap().dataset;
        ds.crs = Crs::from_epsg(3413);
        ds.held_in = Crs::from_epsg(3413).unwrap();
        let on_plane = 2.0 * size * size;
        let planar = calculate(&mut s, id, "area", "m2", json!(3413)).unwrap();
        assert!((planar / on_plane - 1.0).abs() < 1e-6, "{size}: {planar}");
        // Over the square of the system's scale at the pole, 0.9698.
        let ground = calculate(&mut s, id, "area", "m2", json!(null)).unwrap();
        assert!((ground * 0.9698f64.powi(2) / on_plane - 1.0).abs() < 1e-3, "{size}: {ground}");
    }
}

/// A line's length is planar in a projected `epsg` too, in that system's units turned to metres.
#[test]
fn length_is_planar_in_a_given_projected_system() {
    let side = Geometry::Line(vec![vec![Coord::new(-42.95, -20.78), Coord::new(-42.94039825087839, -20.779885056421822)]]);
    let (mut s, id) = session(GeometryType::Polyline, vec![Some(side)]);
    let length = calculate(&mut s, id, "length", "m", json!(31983)).unwrap();
    assert!((length - 1000.0).abs() < 1e-5, "{length}");
    let geodesic = calculate(&mut s, id, "length", "m", json!(null)).unwrap();
    assert!((geodesic - 999.834).abs() < 0.001, "{geodesic}");
}

/// Rings given in EPSG:31983 metres around (750000, 7700000), in longitude/latitude.
fn utm_rings(rings: &[&[(f64, f64)]]) -> Geometry {
    let t = rustgis_engine::data::raster::Crs::from_epsg(31983).unwrap().transformer().unwrap();
    let ring = |r: &&[(f64, f64)]| r.iter().map(|&(x, y)| t.to_lonlat(Coord::new(750_000.0 + x, 7_700_000.0 + y)).unwrap()).collect();
    Geometry::Polygon(vec![rings.iter().map(ring).collect()])
}

/// Holes subtract and a ring left open is closed, for the planar area and perimeter as on the
/// ellipsoid; each measure is said, with the system.
#[test]
fn planar_holes_and_open_rings_are_measured_and_said() {
    let outer: &[(f64, f64)] = &[(0.0, 0.0), (1000.0, 0.0), (1000.0, 1000.0), (0.0, 1000.0)];
    let hole: &[(f64, f64)] = &[(100.0, 100.0), (200.0, 100.0), (200.0, 200.0), (100.0, 200.0), (100.0, 100.0)];
    let (mut s, id) = session(GeometryType::Polygon, vec![Some(utm_rings(&[outer, hole]))]);
    let mark = s.notice_mark();
    let area = calculate(&mut s, id, "area", "m2", json!(31983)).unwrap();
    assert!((area - 990_000.0).abs() < 1e-4, "{area}");
    let perimeter = calculate(&mut s, id, "perimeter", "m", json!(31983)).unwrap();
    assert!((perimeter - 4400.0).abs() < 1e-6, "{perimeter}");
    let texts: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert_eq!(
        texts,
        [
            "test: area in result measured planar in EPSG:31983, not on the WGS 84 ellipsoid",
            "test: perimeter in result measured planar in EPSG:31983, not on the WGS 84 ellipsoid"
        ]
    );
    let mark = s.notice_mark();
    calculate(&mut s, id, "area", "m2", json!(null)).unwrap();
    assert!(s.notices_since(mark).is_empty());
}

/// With no feature measured on the plane (every geometry empty), nothing says a measure was
/// planar: the field is left empty and the answer counts the nulls.
#[test]
fn nothing_measured_on_the_plane_is_not_said_to_be_planar() {
    let (mut s, id) = session(GeometryType::Polygon, vec![None]);
    let mark = s.notice_mark();
    let p = json!({"layer": id, "field": "result", "overwrite": true, "property": "area", "unit": "m2", "epsg": 31983, "scope": "all"});
    let answer = s.run("edit.calculateGeometry", &p).unwrap();
    assert_eq!(answer["nulls"], 1);
    let texts: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(texts.iter().all(|t| !t.contains("measured planar")), "{texts:?}");
}

/// A system in feet gives its area in square metres: the same parcel in Tennessee State Plane
/// (EPSG:2274, US survey feet) and UTM zone 16N (metres) differ only by their scale factors.
#[test]
fn a_system_in_feet_gives_square_metres() {
    let ring = vec![Coord::new(-90.0, 35.1), Coord::new(-89.99, 35.1), Coord::new(-89.99, 35.11), Coord::new(-90.0, 35.11)];
    let (mut s, id) = session(GeometryType::Polygon, vec![Some(Geometry::Polygon(vec![vec![ring]]))]);
    let feet = calculate(&mut s, id, "area", "m2", json!(2274)).unwrap();
    let metres = calculate(&mut s, id, "area", "m2", json!(32616)).unwrap();
    assert!((feet / metres - 1.0).abs() < 0.005, "{feet} {metres}");
    let p = json!({"layer": id, "field": "result", "overwrite": true, "property": "area", "unit": "m2", "epsg": 2274, "scope": "all"});
    assert_eq!(s.run("edit.calculateGeometry", &p).unwrap()["measured"], "planar in EPSG:2274");
}

/// A place the system can't hold (90° from UTM zone 23S's meridian, on the equator), a full-turn edge along a parallel, and a world or
/// geocentric system are refused, and nothing is written.
#[test]
fn what_a_plane_cannot_measure_is_refused() {
    let far = Geometry::Polygon(vec![vec![vec![Coord::new(45.0, 0.0), Coord::new(45.01, 0.0), Coord::new(45.01, 0.01)]]]);
    let (mut s, id) = session(GeometryType::Polygon, vec![Some(far)]);
    assert_eq!(calculate(&mut s, id, "area", "m2", json!(31983)).unwrap_err(), "feature 1 cannot be projected into EPSG:31983");
    for code in [3857, 4978] {
        assert_eq!(
            calculate(&mut s, id, "perimeter", "m", json!(code)).unwrap_err(),
            format!(
                "EPSG:{code} is a world projection, a geocentric system or one without known units, so it has no plane to measure a perimeter in; leave epsg out for the perimeter on the WGS 84 ellipsoid"
            )
        );
    }
    assert_eq!(s.map().layer(id).unwrap().dataset.value(0, 0), &Value::Float(99.0));
    let cap = Geometry::Polygon(vec![vec![vec![
        Coord::new(-180.0, -60.0),
        Coord::new(180.0, -60.0),
        Coord::new(180.0, -90.0),
        Coord::new(-180.0, -90.0),
    ]]]);
    let (mut s, id) = session(GeometryType::Polygon, vec![Some(cap)]);
    assert_eq!(
        calculate(&mut s, id, "area", "m2", json!(3031)).unwrap_err(),
        "feature 1 has an edge from -180° to 180°, which is no straight line in EPSG:3031: leave epsg out to measure it on the WGS 84 ellipsoid"
    );
    assert_eq!(s.map().layer(id).unwrap().dataset.value(0, 0), &Value::Float(99.0));
}

/// A geographic `epsg` has no planar area, perimeter or length, and an unknown or malformed one is
/// no system: each is refused, and the field is left as it was.
#[test]
fn a_geographic_or_unknown_epsg_is_refused_for_a_planar_measure() {
    for (kind, property, unit) in
        [(GeometryType::Polygon, "area", "ha"), (GeometryType::Polygon, "perimeter", "m"), (GeometryType::Polyline, "length", "m")]
    {
        let g = match kind {
            GeometryType::Polygon => utm_square(),
            _ => Geometry::Line(vec![vec![Coord::new(-42.95, -20.78), Coord::new(-42.94, -20.78)]]),
        };
        let (mut s, id) = session(kind, vec![Some(g)]);
        for code in [4326, 4674] {
            let error = calculate(&mut s, id, property, unit, json!(code)).unwrap_err();
            assert_eq!(
                error,
                format!(
                    "EPSG:{code} is geographic, in degrees: a planar {property} needs a projected EPSG code, such as a UTM zone; leave epsg out for the {property} on the WGS 84 ellipsoid"
                )
            );
        }
        assert_eq!(calculate(&mut s, id, property, unit, json!(1)).unwrap_err(), "EPSG:1 is not a supported coordinate system");
        for bad in [json!("31983"), json!(-1), json!(31983.5)] {
            assert_eq!(calculate(&mut s, id, property, unit, bad).unwrap_err(), "epsg must be an EPSG code, such as 31983");
        }
        assert_eq!(s.map().layer(id).unwrap().dataset.value(0, 0), &Value::Float(99.0));
    }
}

/// X and Y in degrees don't use `epsg`, and say so.
#[test]
fn an_epsg_with_coordinates_in_degrees_is_said_to_be_ignored() {
    let (mut s, id) = session(GeometryType::Point, vec![Some(Geometry::Point(Coord::new(117.0, 3.0)))]);
    let mark = s.notice_mark();
    assert_eq!(calculate(&mut s, id, "x", "deg", json!(null)).unwrap(), 117.0);
    assert!(s.notices_since(mark).is_empty());
    assert_eq!(calculate(&mut s, id, "x", "deg", json!(32650)).unwrap(), 117.0);
    let texts: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert_eq!(texts, ["Calculate Geometry ignores 'epsg' (32650) for x in degrees: use the unit projected to give x in it"]);
}

/// A short step across ±180° is measured as it is projected, as is a cap closed along the pole;
/// a system far from where the features lie is said, against the ellipsoid.
#[test]
fn antimeridian_steps_and_pole_edges_are_measured_and_distortion_is_said() {
    // A 0.1° × 0.1° box across 180° in Fiji, in the Fiji Map Grid (EPSG:3460).
    let ring = vec![Coord::new(179.95, -16.6), Coord::new(-179.95, -16.6), Coord::new(-179.95, -16.5), Coord::new(179.95, -16.5)];
    let (mut s, id) = session(GeometryType::Polygon, vec![Some(Geometry::Polygon(vec![vec![ring]]))]);
    let ellipsoid = calculate(&mut s, id, "area", "m2", json!(null)).unwrap();
    let mark = s.notice_mark();
    let planar = calculate(&mut s, id, "area", "m2", json!(3460)).unwrap();
    assert!((planar / ellipsoid - 1.0).abs() < 0.005, "{planar} {ellipsoid}");
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("% off")));
    // The same box in UTM zone 50N, far from its meridian, is stretched, and said.
    let mark = s.notice_mark();
    let far = calculate(&mut s, id, "area", "m2", json!(32650)).unwrap();
    assert!((far / ellipsoid - 1.0).abs() > 0.02, "{far} {ellipsoid}");
    let off: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("% off")).map(|n| (n.text.clone(), n.error)).collect();
    assert_eq!(
        off,
        [(
            "test: 1 feature(s) measure more than 2% off the WGS 84 ellipsoid in EPSG:32650, which may be far from where they lie"
                .to_string(),
            false
        )]
    );
    // A cap south of 80° S written as Natural Earth does, closed along the pole, in Antarctic Polar
    // Stereographic (EPSG:3031): its pole edge is a point there.
    let mut cap: Vec<_> = (0..=360).map(|i| Coord::new(f64::from(i) - 180.0, -80.0)).collect();
    cap.extend([Coord::new(180.0, -90.0), Coord::new(-180.0, -90.0)]);
    let (mut s, id) = session(GeometryType::Polygon, vec![Some(Geometry::Polygon(vec![vec![cap]]))]);
    let ellipsoid = calculate(&mut s, id, "area", "m2", json!(null)).unwrap();
    let planar = calculate(&mut s, id, "area", "m2", json!(3031)).unwrap();
    assert!((planar / ellipsoid - 1.0).abs() < 0.05, "{planar} {ellipsoid}");
}

/// A cell whose edge along the antimeridian is written from 180° to -180° is a seam, as the
/// ellipsoid reads it, so it is measured planar too.
#[test]
fn an_antimeridian_seam_is_measured_planar() {
    let cell = vec![Coord::new(179.0, 0.0), Coord::new(180.0, 0.0), Coord::new(-180.0, 1.0), Coord::new(179.0, 1.0)];
    let (mut s, id) = session(GeometryType::Polygon, vec![Some(Geometry::Polygon(vec![vec![cell]]))]);
    let ellipsoid = calculate(&mut s, id, "area", "m2", json!(null)).unwrap();
    let planar = calculate(&mut s, id, "area", "m2", json!(3460)).unwrap();
    assert!((planar / ellipsoid - 1.0).abs() < 0.005, "{planar} {ellipsoid}");
    let perimeter = calculate(&mut s, id, "perimeter", "m", json!(3460)).unwrap();
    let ellipsoid = calculate(&mut s, id, "perimeter", "m", json!(null)).unwrap();
    assert!((perimeter / ellipsoid - 1.0).abs() < 0.005, "{perimeter} {ellipsoid}");
}

/// A line's step from -180° to 180° joins one place to itself on the ellipsoid, but a projection
/// cut there (Lambert conic, EPSG:3267) puts its ends apart: refused, as no straight line, with
/// nothing written. Two places metres apart across ±180° are a short step, and along a pole the
/// step is a point on the plane too: both are measured.
#[test]
fn a_line_step_around_the_globe_is_refused_for_a_planar_length() {
    let line = Geometry::Line(vec![vec![Coord::new(-180.0, -78.0), Coord::new(180.0, -78.0)]]);
    let (mut s, id) = session(GeometryType::Polyline, vec![Some(line)]);
    assert_eq!(
        calculate(&mut s, id, "length", "m", json!(3267)).unwrap_err(),
        "feature 1 has an edge from -180° to 180°, which is no straight line in EPSG:3267: leave epsg out to measure it on the WGS 84 ellipsoid"
    );
    assert_eq!(s.map().layer(id).unwrap().dataset.value(0, 0), &Value::Float(99.0));
    assert_eq!(calculate(&mut s, id, "length", "m", json!(null)).unwrap(), 0.0);
    // Two places 4 m apart across ±180°: a short step, measured as projected.
    let near = Geometry::Line(vec![vec![Coord::new(-179.99998, -16.6), Coord::new(179.99998, -16.6)]]);
    let (mut s, id) = session(GeometryType::Polyline, vec![Some(near)]);
    let ellipsoid = calculate(&mut s, id, "length", "m", json!(null)).unwrap();
    let planar = calculate(&mut s, id, "length", "m", json!(3460)).unwrap();
    assert!((3.5..5.0).contains(&ellipsoid) && (planar - ellipsoid).abs() < 0.01, "{planar} {ellipsoid}");
    let pole = Geometry::Line(vec![vec![Coord::new(170.0, -89.0), Coord::new(180.0, -90.0), Coord::new(-180.0, -90.0)]]);
    let (mut s, id) = session(GeometryType::Polyline, vec![Some(pole)]);
    let ellipsoid = calculate(&mut s, id, "length", "m", json!(null)).unwrap();
    let planar = calculate(&mut s, id, "length", "m", json!(3031)).unwrap();
    assert!((planar / ellipsoid - 1.0).abs() < 0.05, "{planar} {ellipsoid}");
}
