//! `ee.composite`: an image made from a collection (#5550).

use super::*;

/// Three months of Sentinel-2 as an NDVI, for the view.
fn ndvi() -> Value {
    json!({"collection": "COPERNICUS/S2_SR_HARMONIZED", "start": "2026-06-01", "end": "2026-09-01", "area": [10, 46, 10.5, 46.3],
        "maxCloud": 20, "maskClouds": true, "index": "B8,B4", "min": 0, "max": 0.8, "palette": ["ffffff", "006400"]})
}

/// The composite is asked for as `ee.add` asks for an expression, and kept with the layer.
#[test]
fn a_composite_is_drawn_and_kept() {
    let _turn = one_at_a_time();
    let (base, asked) = earth_engine("200 OK", r#"{"name":"projects/my-ee-project/maps/m-9"}"#);
    ee_maps::set_test_api(Some(&base));
    signed_in(None);
    let mut s = Session::new(crate::Project::default());
    let added = s.run("ee.composite", &ndvi());
    let _ = ee_auth::sign_out();
    ee_maps::set_test_api(None);
    assert_eq!(added.unwrap()["map"], "projects/my-ee-project/maps/m-9");
    let request = asked.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    let body = serde_json::from_str::<Value>(request.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(body["bandIds"], json!(["nd"]));
    assert_eq!(
        body["expression"]["values"]["0"]["functionInvocationValue"]["arguments"]["bandNames"],
        json!({"constantValue": ["B8", "B4"]})
    );
    assert_eq!(s.notices.iter().filter(|n| n.text.contains("masks index cells")).count(), 1);
    assert!(s.notices.iter().all(|n| n.loss().is_none()));
    let layer = s.map().tiles.last().unwrap();
    assert_eq!(layer.name, "S2_SR_HARMONIZED median 2026-06-01 – 2026-09-01");
    let kept = layer.earth_engine.clone().unwrap();
    assert_eq!(serde_json::from_str::<Value>(kept.expression.as_ref().unwrap()).unwrap(), body["expression"]);
}

/// Each parameter is refused with what it takes, before any request; a collection RustGIS has no
/// cloud rule for isn't left cloudy without saying so.
#[test]
fn a_composite_s_parameters_are_refused_with_what_they_take() {
    let _turn = one_at_a_time();
    let _ = ee_auth::sign_out();
    let mut s = Session::new(crate::Project::default());
    let mut refused = |changes: Value| {
        let mut p = ndvi();
        for (k, v) in changes.as_object().unwrap() {
            p[k] = v.clone();
        }
        s.run("ee.composite", &p).unwrap_err()
    };
    assert_eq!(refused(json!({})), "sign in to Earth Engine first (ee.signIn)");
    assert_eq!(refused(json!({"bands": "nd"})), "sign in to Earth Engine first (ee.signIn)");
    for (changes, said) in [
        (json!({"name": "x".repeat(MAX_TILE_NAME + 1)}), "120"),
        (json!({"bands": ["B8"]}), "the only output band is nd"),
        (json!({"bbox": [10, 46, 11, 47], "cellSize": 0.1, "index": null}), "give bands to read or index"),
        (json!({"collection": null}), "collection is an Earth Engine image collection's ID"),
        (json!({"collection": "a b"}), "\"a b\" isn't one"),
        (json!({"start": "2026-02-30"}), "start is \"2026-02-30\""),
        (json!({"start": "+026-02-03"}), "start is \"+026-02-03\""),
        (json!({"end": "2026-06-01"}), "end (2026-06-01) must be after start (2026-06-01)"),
        (json!({"method": "mode"}), "method is median, mean, min, max or mosaic"),
        (json!({"maxCloud": 101}), "in percent (0 to 100)"),
        (json!({"maskClouds": "yes"}), "maskClouds is true or false"),
        (json!({"index": ["B8"]}), "index is two band names"),
        (json!({"area": [1, 2]}), "area is [west, south, east, north] in degrees"),
        (json!({"area": [170, 0, -170, 10]}), "area is [west, south, east, north] in degrees"),
        (json!({"cellSize": 0.1}), "cellSize goes with bbox"),
        (json!({"collection": "MODIS/061/MOD11A1"}), "which property of MODIS/061/MOD11A1 holds its images' clouds"),
        (json!({"collection": "MODIS/061/MOD11A1", "maxCloud": null}), "how MODIS/061/MOD11A1 marks its clouds"),
        (json!({"collection": "LANDSAT/LC08/C02/T1_L2"}), "use LANDSAT/LC08/C02/T1_TOA"),
    ] {
        let error = refused(changes.clone());
        assert!(error.starts_with("[error.") && error.contains(said), "{changes}: {error}");
    }
}

/// The view is settled when the command starts: an image made for it is kept as what was asked for,
/// wherever the view is by the time the layer is added.
#[test]
fn a_composite_s_view_is_settled_before_earth_engine_is_asked() {
    let _turn = one_at_a_time();
    let (base, asked) = earth_engine("200 OK", r#"{"name":"projects/my-ee-project/maps/m-9"}"#);
    ee_maps::set_test_api(Some(&base));
    signed_in(None);
    let mut s = Session::new(crate::Project::default());
    let see = |s: &mut Session, extent: [f64; 4]| s.run("map.zoomToExtent", &json!({"extent": extent})).unwrap();
    see(&mut s, [10.0, 46.0, 11.0, 47.0]);
    let p = json!({"collection": format!("users/me/{}", "x".repeat(90)), "start": "2026-06-01", "end": "2026-06-02", "area": "view"});
    let context = super::super::super::reads::ReadContext { command: "ee.composite", name: "Add Earth Engine Composite", native: true };
    let work = prepare_composite(&mut s, &p, context).unwrap().work.expect("the composite is asked for ahead");
    let ready = work.run_here().unwrap();
    see(&mut s, [-60.0, -10.0, -59.0, -9.0]);
    let added = super::super::super::reads::placing(&mut s, Some(ready), |s| s.run("ee.composite", &p));
    let _ = ee_auth::sign_out();
    ee_maps::set_test_api(None);
    added.unwrap();
    assert!(!s.notices.iter().any(|n| n.text.contains("masks index cells")));
    assert_eq!(s.map().tiles.last().unwrap().name.chars().count(), MAX_TILE_NAME);
    assert_eq!(s.notices.iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ChangedCut)).count(), 1);
    let request = asked.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    let body = serde_json::from_str::<Value>(request.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert!(body["expression"].to_string().contains("GeometryConstructors.Rectangle"), "{body}");
    let kept = s.map().tiles.last().unwrap().earth_engine.clone().unwrap();
    assert_eq!(serde_json::from_str::<Value>(kept.expression.as_ref().unwrap()).unwrap(), body["expression"]);
}
