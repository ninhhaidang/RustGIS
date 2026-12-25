use super::*;

/// Each composite is the graph Earth Engine's Python library (earthengine-api) serializes for the
/// same steps, written to `composites.json` with its mapped variable named `image`.
#[test]
fn composites_are_the_graphs_earth_engine_s_library_writes() {
    let expected: Value = serde_json::from_str(include_str!("composites.json")).unwrap();
    let made = |collection: &str, method: Method| Composite {
        collection: collection.into(),
        dates: ("2026-06-01".into(), "2026-09-01".into()),
        area: None,
        cloudiest: None,
        mask: CloudMask::of(collection),
        method,
        index: None,
    };
    let s2 = "COPERNICUS/S2_SR_HARMONIZED";
    let sentinel = Composite {
        area: Some([10.0, 46.0, 10.5, 46.3]),
        cloudiest: cloud_property(s2).map(|p| (p, 20.0)),
        index: Some(["B8".into(), "B4".into()]),
        ..made(s2, Method::Median)
    };
    for (name, composite) in [
        ("sentinel", sentinel),
        ("landsat", made("LANDSAT/LC08/C02/T1_L2", Method::Mosaic)),
        ("mean", made("MODIS/061/MOD11A1", Method::Mean)),
        ("min", made("MODIS/061/MOD11A1", Method::Min)),
        ("max", made("MODIS/061/MOD11A1", Method::Max)),
    ] {
        assert_eq!(numbers(composite.graph()), numbers(expected[name].clone()), "{name}");
        assert!(crate::ee_maps::Image::from_expression(&composite.graph()).is_ok(), "{name}");
        assert_eq!(Method::from_code(composite.method.code()), Some(composite.method));
    }
}

/// `v` with every number a float: JSON's 10 and 10.0 are one number.
fn numbers(v: Value) -> Value {
    match v {
        Value::Number(n) => json!(n.as_f64()),
        Value::Array(a) => a.into_iter().map(numbers).collect(),
        Value::Object(o) => Value::Object(o.into_iter().map(|(k, v)| (k, numbers(v))).collect()),
        other => other,
    }
}

/// What RustGIS knows of a dataset's clouds and offsets is only said of the datasets it is so for.
#[test]
fn only_known_datasets_have_cloud_rules() {
    assert_eq!(CloudMask::of("LANDSAT/LC09/C02/T1_TOA"), Some(CloudMask::QaPixel));
    for unknown in
        ["COPERNICUS/S2_HARMONIZED", "LANDSAT/LM05/C02/T1", "LANDSAT/LC08/C01/T1_SR", "MODIS/061/MOD11A1", "users/me/COPERNICUS/S2_SR"]
    {
        assert_eq!(CloudMask::of(unknown), None, "{unknown}");
    }
    assert_eq!(cloud_property("COPERNICUS/S2_HARMONIZED"), Some("CLOUDY_PIXEL_PERCENTAGE"));
    assert_eq!(cloud_property("LANDSAT/LE07/C02/T1_L2"), Some("CLOUD_COVER"));
    assert_eq!(cloud_property("MODIS/061/MOD11A1"), None);
    assert_eq!(offset_values("LANDSAT/LC08/C02/T2_L2").as_deref(), Some("LANDSAT/LC08/C02/T2_TOA"));
    assert_eq!(offset_values("COPERNICUS/S2_SR").as_deref(), Some("COPERNICUS/S2_SR_HARMONIZED"));
    assert_eq!(offset_values("LANDSAT/LC09/C02/T1_RT").as_deref(), Some("LANDSAT/LC09/C02/T1_RT_TOA"));
    for scaled in ["COPERNICUS/S2_SR_HARMONIZED", "LANDSAT/LC09/C02/T1_TOA"] {
        assert_eq!(offset_values(scaled), None, "{scaled}");
    }
    // By its full name a public collection is the same one.
    let full = "projects/earthengine-public/assets/COPERNICUS/S2_SR";
    assert_eq!(CloudMask::of(full), Some(CloudMask::SceneClass));
    assert_eq!(cloud_property(full), Some("CLOUDY_PIXEL_PERCENTAGE"));
    assert_eq!(offset_values(full).as_deref(), Some("COPERNICUS/S2_SR_HARMONIZED"));
}
