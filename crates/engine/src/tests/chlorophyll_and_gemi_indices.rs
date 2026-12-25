//! CIgreen and GEMI in `raster.index` (#4066): their values on a small raster, and the cells left
//! without a value where each divides by zero or less, said once with a count.

use super::*;
use rustgis_analysis::rasterops::NODATA;
use rustgis_data::loss::LossCode;
use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};

/// A session with the raster "scene", 2 by 2 cells, of two bands: band 1 `first`, band 2 `second`.
fn scene(first: [f32; 4], second: [f32; 4]) -> Session {
    let mut s = Session::new(Project::default());
    let gt = GeoTransform { origin_x: 10.0, origin_y: 42.0, pixel_width: 1.0, pixel_height: -1.0 };
    let r = Raster::new("scene", 2, 2, vec![first.to_vec(), second.to_vec()], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    s.map_mut().add_raster("scene".to_string(), rustgis_map::RasterLayer::from_path(r, "scene.tif"));
    s
}

/// The index's cells, and the notices (with their loss codes) the run said about cells with no value.
fn indexed(s: &mut Session, p: Value) -> (Vec<f32>, Vec<(String, Option<LossCode>)>) {
    let mark = s.notice_mark();
    let v = s.run("raster.index", &p).unwrap_or_else(|e| panic!("{p}: {e}"));
    let said = s.notices_since(mark).iter().filter(|n| n.text.contains("no ")).map(|n| (n.text.clone(), n.loss)).collect();
    let r =
        s.map().layer(v["layer"].as_u64().unwrap() as u32).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
    (r.bands[0].data.clone(), said)
}

fn close(got: &[f32], want: &[f32]) {
    assert_eq!(got.len(), want.len(), "{got:?}");
    for (g, w) in got.iter().zip(want) {
        let same = (g.is_nan() && w.is_nan()) || (g - w).abs() < 1e-4 || (*g == NODATA && *w == NODATA);
        assert!(same, "{got:?} is not {want:?}");
    }
}

#[test]
fn the_expressions_are_the_formulas_of_the_papers() {
    assert_eq!(crate::cmd::imagery::index_expression("ci", 1, 2, 3, 4, 5).unwrap(), "b4 / b2 - 1");
    let gemi = crate::cmd::imagery::index_expression("gemi", 1, 2, 3, 4, 5).unwrap();
    assert!(gemi.contains("b4 * b4 - b3 * b3") && gemi.ends_with("- (b3 - 0.125) / (1 - b3)"), "{gemi}");
    assert!(crate::cmd::imagery::index_expression("nope", 1, 1, 1, 1, 1).is_err());
}

#[test]
fn cigreen_is_nir_over_green_less_one_and_cells_with_no_green_are_said() {
    // Band 1 green, band 2 near infrared: 0.5 / 0.1 - 1 = 4, 0.5 / 0.2 - 1 = 1.5; green 0 and -0.5 divide by nothing or less.
    let mut s = scene([0.1, 0.2, 0.0, -0.5], [0.5; 4]);
    let (cells, said) = indexed(&mut s, json!({"layer": "scene", "index": "ci", "green": 1, "nir": 2}));
    close(&cells, &[4.0, 1.5, NODATA, NODATA]);
    let want = "scene_ci: 2 cells where green is 0 or below have no CIgreen value (it divides by green)";
    assert_eq!(said, [(want.to_string(), Some(LossCode::DroppedValue))]);
    // One cell is said in the singular.
    let mut s = scene([0.1, 0.2, 0.25, 0.0], [0.5; 4]);
    let (_, said) = indexed(&mut s, json!({"layer": "scene", "index": "ci", "green": 1, "nir": 2}));
    assert!(said[0].0.starts_with("scene_ci: 1 cell where green is 0 or below has no CIgreen value"), "{said:?}");
    // Clean input: every cell has a value, and nothing is said.
    let mut s = scene([0.1, 0.2, 0.25, 0.5], [0.5; 4]);
    let (cells, said) = indexed(&mut s, json!({"layer": "scene", "index": "ci", "green": 1, "nir": 2}));
    close(&cells, &[4.0, 1.5, 1.0, 0.0]);
    assert!(said.is_empty(), "{said:?}");
}

#[test]
fn gemi_is_the_published_formula_and_cells_with_red_at_one_or_more_are_said() {
    // Band 1 near infrared, band 2 red. NIR 0.5, red 0.1: eta = 1.28 / 1.1, GEMI = eta (1 - eta / 4) + 0.025 / 0.9 = 0.852902.
    // NIR 0.5, red 0: eta = 1.25, GEMI = 1.25 (1 - 0.3125) + 0.125 = 0.984375. Red 1 divides by nothing, and so does
    // near infrared plus red at -0.5 (eta's denominator).
    let mut s = scene([0.5, 0.5, 0.5, -0.25], [0.1, 0.0, 1.0, -0.25]);
    let (cells, said) = indexed(&mut s, json!({"layer": "scene", "index": "gemi", "nir": 1, "red": 2}));
    close(&cells, &[0.852902, 0.984375, NODATA, NODATA]);
    let want = "scene_gemi: 2 cells where red is 1 or above, or near infrared plus red is -0.5, have no GEMI value \
                (it divides by 1 minus red and by near infrared plus red plus 0.5, and needs reflectance from 0 to 1)";
    assert_eq!(said, [(want.to_string(), Some(LossCode::DroppedValue))]);
    // Clean input says nothing.
    let mut s = scene([0.5; 4], [0.1, 0.0, 0.2, 0.3]);
    let (cells, said) = indexed(&mut s, json!({"layer": "scene", "index": "gemi", "nir": 1, "red": 2}));
    assert!(cells.iter().all(|c| *c != NODATA), "{cells:?}");
    assert!(said.is_empty(), "{said:?}");
}

#[test]
fn the_other_indices_say_nothing_of_cells_with_no_value() {
    // 0 / 0 is as it was: a cell with no value, without a notice of its own.
    let mut s = scene([0.0, 0.2, 0.0, 0.1], [0.0, 0.5, 0.0, 0.5]);
    let (cells, said) = indexed(&mut s, json!({"layer": "scene", "index": "ndvi", "nir": 1, "red": 2}));
    assert_eq!(cells[0], NODATA);
    assert!(said.is_empty(), "{said:?}");
}

#[test]
fn stac_add_index_lists_cigreen_and_gemi_with_their_bands() {
    use crate::render::rustgis_tiles::stac::bands::INDICES;
    let find = |id: &str| INDICES.iter().find(|i| i.id == id).unwrap();
    assert_eq!(find("ci").channels, ["nir", "green"]);
    assert_eq!(find("gemi").channels, ["nir", "red"]);
    // Where each is among the bands read: nir first, then green or red.
    assert_eq!(crate::cmd::imagery::index_expression("ci", 1, 2, 1, 1, 1).unwrap(), "b1 / b2 - 1");
    assert!(crate::cmd::imagery::index_expression("gemi", 1, 1, 2, 1, 1).unwrap().contains("(b2 - 0.125) / (1 - b2)"));
    use rustgis_analysis::rasterops::Undefined;
    assert_eq!(crate::cmd::imagery::index_undefined("ci", 2, 1, 1), [Undefined::AtMost(2, 0.0)]);
    assert_eq!(crate::cmd::imagery::index_undefined("gemi", 1, 2, 1), [Undefined::AtLeast(2, 1.0), Undefined::SumIs(1, 2, -0.5)]);
    assert!(crate::cmd::imagery::index_undefined("ndvi", 1, 2, 3).is_empty());
    assert!(crate::cmd::imagery::index_undefined_note("ci", 0).is_none());
}

#[test]
fn cells_past_the_range_of_32_bit_floats_are_said_with_their_loss_code() {
    // 3e38 / 0.001 is past the range of 32-bit floats: that cell has no value, and it is a coded loss, as in stac.addIndex.
    let mut s = scene([0.001, 0.5, 0.25, 0.5], [3.0e38, 0.5, 0.5, 0.5]);
    let (_, said) = indexed(&mut s, json!({"layer": "scene", "index": "ci", "green": 1, "nir": 2}));
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].0.starts_with("scene_ci: 1 cell past the range of 32-bit floats"), "{said:?}");
    assert_eq!(said[0].1, Some(LossCode::DroppedValue));
    // Clean input says nothing.
    let mut s = scene([0.1, 0.5, 0.25, 0.5], [0.5; 4]);
    let (_, said) = indexed(&mut s, json!({"layer": "scene", "index": "ci", "green": 1, "nir": 2}));
    assert!(said.is_empty(), "{said:?}");
}

#[test]
fn an_index_with_no_value_in_any_cell_is_an_error_not_an_empty_layer() {
    let layers = |s: &Session| s.map().layers.len();
    // Green at or below 0 everywhere: CIgreen has no value anywhere.
    let mut s = scene([-0.1; 4], [0.5; 4]);
    let before = layers(&s);
    let e = s.run("raster.index", &json!({"layer": "scene", "index": "ci", "green": 1, "nir": 2})).unwrap_err();
    assert!(e.contains("no value in any cell: 4 cells where green is 0 or below"), "{e}");
    assert_eq!(layers(&s), before);
    // Near infrared with no value anywhere: green isn't blamed, as it is above 0.
    let mut s = scene([0.1; 4], [f32::NAN; 4]);
    let e = s.run("raster.index", &json!({"layer": "scene", "index": "ci", "green": 1, "nir": 2})).unwrap_err();
    assert!(e.contains("no value in any cell: its bands are zero or empty"), "{e}");
    let mut s = scene([f32::NAN; 4], [0.1; 4]);
    let e = s.run("raster.index", &json!({"layer": "scene", "index": "gemi", "nir": 1, "red": 2})).unwrap_err();
    assert!(e.contains("no value in any cell: its bands are zero or empty"), "{e}");
    // Red at or above 1 everywhere: the same for GEMI.
    let mut s = scene([0.5; 4], [1.2; 4]);
    let e = s.run("raster.index", &json!({"layer": "scene", "index": "gemi", "nir": 1, "red": 2})).unwrap_err();
    assert!(e.contains("no value in any cell: 4 cells where red is 1 or above"), "{e}");
    // One cell with a value is a result.
    let mut s = scene([-0.1, -0.1, -0.1, 0.1], [0.5; 4]);
    assert!(s.run("raster.index", &json!({"layer": "scene", "index": "ci", "green": 1, "nir": 2})).is_ok());
}
