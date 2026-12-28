//! Contour through the public tool dispatch: its parameters as the catalog resolves them, lines and
//! polygons from the same raster, the CRS of the result, what it refuses, and Cancel.
use rustgis_analysis::control::Control;
use rustgis_analysis::{Inputs, Output, RasterInput, ToolResult};
use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
use rustgis_data::{Coord, Dataset, Geometry, GeometryType, ValueRef};
use serde_json::{Value as Json, json};

struct Held(Raster);

impl Inputs for Held {
    fn dataset(&self, _: &str) -> Option<&Dataset> {
        None
    }
    fn selection(&self, _: &str) -> &[usize] {
        &[]
    }
    fn raster(&self, layer: &str) -> Option<RasterInput<'_>> {
        (layer == "dem").then_some(RasterInput { raster: &self.0, path: None, embedded: None, header_only: false })
    }
}

/// A 20 × 20 surface of cells 30 m wide in UTM 23S: a ridge running north to south, a pit beside it.
fn surface() -> Held {
    let values = (0..400)
        .map(|i| {
            let (c, r) = ((i % 20) as f32, (i / 20) as f32);
            500.0 + 12.0 * c - 40.0 * (-((c - 6.0).powi(2) + (r - 12.0).powi(2)) / 8.0).exp()
        })
        .collect();
    let transform = GeoTransform { origin_x: 600_000., origin_y: 7_750_000., pixel_width: 30., pixel_height: -30. };
    Held(Raster::new("dem", 20, 20, vec![values], transform, Crs::Epsg(32723), Some(-9999.), ColorHint::Gray, "Float32").unwrap())
}

fn dataset(r: &ToolResult) -> &Dataset {
    let Output::Layer(ds) = &r.output else { panic!("a layer") };
    ds
}

fn float(ds: &Dataset, row: usize, field: &str) -> f64 {
    match ds.value(row, ds.field_index(field).unwrap()) {
        ValueRef::Float(v) => v,
        v => panic!("{field}: {v:?}"),
    }
}

/// A closed ring's signed area (positive anticlockwise), measured from its first point.
fn ring_area(ring: &[Coord]) -> f64 {
    let o = ring[0];
    ring.windows(2).map(|w| (w[0].x - o.x) * (w[1].y - o.y) - (w[1].x - o.x) * (w[0].y - o.y)).sum::<f64>() / 2.0
}

#[test]
fn lines_through_the_catalog_carry_their_level_and_the_rasters_system() {
    let held = surface();
    let r = rustgis_analysis::run("contour", &held, &json!({"input": "dem", "interval": "50", "base": 25})).unwrap();
    let ds = dataset(&r);
    assert_eq!(ds.name, "dem_Contours");
    assert_eq!((ds.geometry_type, ds.crs, ds.held_in), (GeometryType::Polyline, Some(Crs::Epsg(32723)), Crs::Epsg(32723)));
    assert!(ds.features.len() >= 3);
    let levels: Vec<f64> = (0..ds.features.len()).map(|i| float(ds, i, "ELEV")).collect();
    assert!(levels.windows(2).all(|w| w[0] <= w[1]) && levels.iter().all(|l| (l - 25.0) % 50.0 == 0.0), "{levels:?}");
    // In the raster's own coordinates: inside its extent, which is 600,000 to 600,600 east.
    for i in 0..ds.features.len() {
        let Some(g) = ds.features.geometry(i) else { panic!("a line") };
        let Geometry::Line(parts) = &*g else { panic!("a line") };
        assert!(parts.iter().flatten().all(|c| (600_000.0..=600_600.0).contains(&c.x) && (7_749_400.0..=7_750_000.0).contains(&c.y)));
    }
    let named = rustgis_analysis::run("contour", &held, &json!({"input": "dem", "levels": [530, 560.5], "output": "Mine"})).unwrap();
    assert_eq!(dataset(&named).name, "Mine");
    assert_eq!(dataset(&named).features.len(), 2);
}

#[test]
fn polygons_are_the_bands_with_their_lower_and_upper_values() {
    let held = surface();
    let r = rustgis_analysis::run("contour", &held, &json!({"input": "dem", "interval": 40, "outputType": "polygons"})).unwrap();
    let ds = dataset(&r);
    assert_eq!((ds.geometry_type, ds.name.as_str()), (GeometryType::Polygon, "dem_ContourPolygons"));
    let mut covered = 0.0;
    let mut last_max = None;
    for i in 0..ds.features.len() {
        let (min, max) = (float(ds, i, "ELEV_MIN"), float(ds, i, "ELEV_MAX"));
        assert!(min < max);
        // Each band starts where the one below ended.
        assert!(last_max.is_none_or(|m| m == min), "{last_max:?} then {min}");
        last_max = Some(max);
        let Some(g) = ds.features.geometry(i) else { panic!("a polygon") };
        let Geometry::Polygon(polys) = &*g else { panic!("a polygon") };
        for rings in polys {
            covered += ring_area(&rings[0]) + rings[1..].iter().map(|h| ring_area(h)).sum::<f64>();
        }
    }
    // The squares between the first and last cell centres: 19 × 19 cells of 30 m.
    assert!((covered - 19.0 * 19.0 * 900.0).abs() < 1e-3, "{covered}");
    assert!(r.losses.is_empty(), "{:?}", r.losses);
}

#[test]
fn shells_through_the_catalog_cover_from_each_level_up() {
    let held = surface();
    let bands = rustgis_analysis::run("contour", &held, &json!({"input": "dem", "interval": 40, "outputType": "Polygons"})).unwrap();
    let shells = rustgis_analysis::run("contour", &held, &json!({"input": "dem", "interval": 40, "outputType": "Shells"})).unwrap();
    let b_ds = dataset(&bands);
    let s_ds = dataset(&shells);
    assert_eq!((s_ds.geometry_type, s_ds.name.as_str()), (GeometryType::Polygon, "dem_ContourShells"));
    // One shell per level in range (no extra shell starting at the lowest value).
    assert_eq!(s_ds.features.len() + 1, b_ds.features.len());
    let poly_area = |ds: &Dataset, row: usize| -> f64 {
        let Some(g) = ds.features.geometry(row) else { panic!("a polygon") };
        let Geometry::Polygon(polys) = &*g else { panic!("a polygon") };
        polys.iter().map(|rings| ring_area(&rings[0]) + rings[1..].iter().map(|h| ring_area(h)).sum::<f64>()).sum()
    };
    let highest = float(b_ds, b_ds.features.len() - 1, "ELEV_MAX");
    let band_areas: Vec<f64> = (0..b_ds.features.len()).map(|i| poly_area(b_ds, i)).collect();
    for i in 0..s_ds.features.len() {
        assert_eq!(float(s_ds, i, "ELEV_MIN"), float(b_ds, i + 1, "ELEV_MIN"));
        assert_eq!(float(s_ds, i, "ELEV_MAX"), highest);
        let expected: f64 = band_areas[i + 1..].iter().sum();
        assert!((poly_area(s_ds, i) - expected).abs() < 1e-3, "shell {i}: {} != {expected}", poly_area(s_ds, i));
    }
    assert!(shells.losses.is_empty(), "{:?}", shells.losses);
    // A single level in range produces a single shell.
    let one = rustgis_analysis::run("contour", &held, &json!({"input": "dem", "levels": [560], "outputType": "Shells"})).unwrap();
    let one_ds = dataset(&one);
    assert_eq!(one_ds.features.len(), 1);
    assert_eq!(float(one_ds, 0, "ELEV_MIN"), 560.0);
    assert_eq!(float(one_ds, 0, "ELEV_MAX"), highest);
}

#[test]
fn the_catalog_checks_the_choice_and_the_run_checks_the_numbers() {
    let held = surface();
    let said = |p: Json| rustgis_analysis::run("contour", &held, &p).err().unwrap_or_default();
    assert!(
        said(json!({"input": "dem", "interval": 10, "outputType": "Ribbons"}))
            .contains("'Output Type' must be one of Lines, Polygons, Shells")
    );
    assert!(said(json!({"input": "dem"})).starts_with("give an interval"));
    assert!(said(json!({"input": "dem", "interval": 0.0001})).contains("more than the 10000 allowed"));
    assert_eq!(said(json!({"input": "nothing", "interval": 10})), "no raster layer named 'nothing': choose the raster to contour");
    assert!(said(json!({"interval": 10})).contains("'Input Raster' is required"));
}

#[test]
fn a_run_can_be_cancelled() {
    let held = surface();
    for output in ["Lines", "Polygons", "Shells"] {
        let p = json!({"input": "dem", "interval": 20, "outputType": output});
        let err = rustgis_analysis::run_with("contour", &held, &p, &Control::cancelled_once_started()).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert!(rustgis_analysis::run_with("contour", &held, &p, &Control::new()).is_ok());
    }
}
