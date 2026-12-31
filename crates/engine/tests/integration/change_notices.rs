//! Change Detection says what it leaves empty or approximates (#4580): the second raster resampled
//! onto the first's grid, cells where a ratio or percent has no answer, cells of the first outside
//! the second, and results past the range of 32-bit floats. Rasters on one grid, fully overlapping
//! and with no zeros, say nothing.

use super::common::new_session;
use rustgis_analysis::rasterops::NODATA;
use rustgis_data::loss::LossCode;
use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
use serde_json::json;

use rustgis_engine::{Project, Session};

/// A raster of `w` × `h` cells of `cell` metres, its top-left corner at (`x`, `y`) in Web Mercator.
fn raster(name: &str, w: u32, h: u32, cells: Vec<f32>, (x, y, cell): (f64, f64, f64)) -> Raster {
    let gt = GeoTransform { origin_x: x, origin_y: y, pixel_width: cell, pixel_height: -cell };
    Raster::new(name, w, h, vec![cells], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap()
}

/// The issue's rasters: `before` is 20 × 20 cells of 100 m, all 10 but a 10 × 10 corner of 0;
/// `after_same` is its grid, all 12; `after_coarse` is 7 × 7 cells of 300 m over the same area;
/// `after_half` is the left 10 columns of its grid, all 12.
fn session() -> Session {
    let before = (0..400).map(|i| if i % 20 < 10 && i / 20 < 10 { 0.0 } else { 10.0 }).collect();
    let mut s = new_session(Project::default());
    for r in [
        raster("before", 20, 20, before, (0.0, 2000.0, 100.0)),
        raster("after_same", 20, 20, vec![12.0; 400], (0.0, 2000.0, 100.0)),
        raster("after_coarse", 7, 7, (0..49).map(|v| v as f32).collect(), (-50.0, 2050.0, 300.0)),
        raster("after_half", 10, 20, vec![12.0; 200], (0.0, 2000.0, 100.0)),
    ] {
        let name = r.name.clone();
        s.map_mut().add_raster(&name, rustgis_map::raster::RasterLayer::from_path(r, format!("{name}.tif")));
    }
    s
}

/// Runs Change Detection of `before` and `after` by `method`: the result's cells, and each loss
/// notice's code and text.
fn change(s: &mut Session, after: &str, method: &str) -> (Vec<f32>, Vec<(LossCode, String)>) {
    let mark = s.notice_mark();
    let out = format!("{after} {method}");
    s.run("raster.change", &json!({"before": "before", "after": after, "method": method, "name": out})).unwrap();
    let r = s.map().layer_by_name(&out).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
    let said = s.notices_since(mark).iter().filter_map(|n| Some((n.loss()?, n.text.clone()))).collect();
    (r.bands.first().unwrap().data.clone(), said)
}

fn empty(cells: &[f32]) -> usize {
    cells.iter().filter(|v| **v == NODATA).count()
}

#[test]
fn one_grid_fully_overlapping_says_nothing() {
    let mut s = session();
    // `difference` keeps 0 before as a value: it has an answer there.
    let (cells, said) = change(&mut s, "after_same", "difference");
    assert_eq!(said, vec![]);
    assert_eq!(empty(&cells), 0);
    assert_eq!(cells.iter().filter(|v| **v == 12.0).count(), 100);
    assert_eq!(cells.iter().filter(|v| **v == 2.0).count(), 300);
}

#[test]
fn ratio_and_percent_count_the_cells_where_the_first_is_zero() {
    let mut s = session();
    for (method, what, value) in [("ratio", "a ratio", 1.2), ("percent", "a percent change", 20.0)] {
        let (cells, said) = change(&mut s, "after_same", method);
        let text = format!("before {method} after_same: 100 cells left without a value where before is 0, as {what} has no answer there");
        assert_eq!(said, vec![(LossCode::DroppedValue, text)], "{method}");
        assert_eq!(empty(&cells), 100, "{method}");
        assert!(cells.iter().filter(|v| **v != NODATA).all(|v| (*v - value).abs() < 1e-4), "{method}");
    }
}

#[test]
fn a_second_raster_on_another_grid_is_said_resampled() {
    let mut s = session();
    let (cells, said) = change(&mut s, "after_coarse", "difference");
    let text = "after_coarse resampled onto before's grid, nearest".to_string();
    assert_eq!(said, vec![(LossCode::ApproximatedResampled, text)]);
    assert_eq!(empty(&cells), 0);
}

#[test]
fn cells_outside_the_second_raster_are_counted() {
    let mut s = session();
    let (cells, said) = change(&mut s, "after_half", "difference");
    // Its grid is not the first's (10 columns, not 20), so it is resampled as Band Math would
    // say it, though its cells line up.
    assert_eq!(
        said,
        vec![
            (LossCode::ApproximatedResampled, "after_half resampled onto before's grid, nearest".to_string()),
            (LossCode::DroppedOutsideInput, "before: 200 cells outside after_half left without a value".to_string()),
        ]
    );
    assert_eq!(empty(&cells), 200);
    assert!(cells.iter().enumerate().all(|(i, v)| (*v == NODATA) == (i % 20 >= 10)));
}

#[test]
fn outside_and_zero_cells_are_counted_apart() {
    let mut s = session();
    // The left half holds the 100 cells of 0; the right half is outside the second.
    let (cells, said) = change(&mut s, "after_half", "ratio");
    let codes: Vec<_> = said.iter().map(|(code, _)| *code).collect();
    assert_eq!(codes, vec![LossCode::ApproximatedResampled, LossCode::DroppedOutsideInput, LossCode::DroppedValue]);
    let texts: Vec<&str> = said.iter().skip(1).map(|(_, text)| text.as_str()).collect();
    assert_eq!(
        texts,
        vec![
            "before: 200 cells outside after_half left without a value",
            "before ratio after_half: 100 cells left without a value where before is 0, as a ratio has no answer there"
        ]
    );
    assert_eq!(empty(&cells), 300);
}

#[test]
fn a_result_past_32_bit_floats_is_counted() {
    let mut s = new_session(Project::default());
    let grid = (0.0, 200.0, 100.0);
    for r in [raster("before", 2, 2, vec![-3e38, 1.0, 1.0, 1.0], grid), raster("after", 2, 2, vec![3e38, 2.0, 2.0, 2.0], grid)] {
        let name = r.name.clone();
        s.map_mut().add_raster(&name, rustgis_map::raster::RasterLayer::from_path(r, format!("{name}.tif")));
    }
    let mark = s.notice_mark();
    s.run("raster.change", &json!({"before": "before", "after": "after", "name": "out"})).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().filter_map(|n| Some((n.loss()?, n.text.clone()))).collect();
    let text = "before difference after: 1 cell past the range of 32-bit floats (±3.4 × 10^38) has no value".to_string();
    assert_eq!(said, vec![(LossCode::DroppedValue, text)]);
    let r = s.map().layer_by_name("out").unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
    assert_eq!(r.bands.first().unwrap().data, vec![NODATA, 1.0, 1.0, 1.0]);
}

#[test]
fn zero_and_past_32_bit_floats_are_one_notice() {
    let mut s = new_session(Project::default());
    let grid = (0.0, 200.0, 100.0);
    for r in [raster("before", 2, 2, vec![0.0, 1e-38, 1.0, 1.0], grid), raster("after", 2, 2, vec![1.0, 1e38, 2.0, 2.0], grid)] {
        let name = r.name.clone();
        s.map_mut().add_raster(&name, rustgis_map::raster::RasterLayer::from_path(r, format!("{name}.tif")));
    }
    let mark = s.notice_mark();
    s.run("raster.change", &json!({"before": "before", "after": "after", "method": "ratio", "name": "out"})).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().filter_map(|n| Some((n.loss()?, n.text.clone()))).collect();
    let text = "before ratio after: 1 cell left without a value where before is 0, as a ratio has no answer there; \
                1 cell past the range of 32-bit floats (±3.4 × 10^38) has no value"
        .to_string();
    assert_eq!(said, vec![(LossCode::DroppedValue, text)]);
}

#[test]
fn a_second_raster_off_the_first_is_refused() {
    let mut s = session();
    let far = raster("far", 4, 4, vec![1.0; 16], (90_000.0, 2000.0, 100.0));
    s.map_mut().add_raster("far", rustgis_map::raster::RasterLayer::from_path(far, "far.tif"));
    let err = s.run("raster.change", &json!({"before": "before", "after": "far", "name": "out"})).unwrap_err();
    assert_eq!(
        err,
        "before difference far leaves no cell with a value (far resampled onto before's grid, nearest; \
         before: 400 cells outside far left without a value)"
    );
    assert!(s.map().layer_by_name("out").is_none());
}

/// Band Math counts the cells it leaves empty outside another raster, as Change Detection does
/// (#5183).
#[test]
fn band_math_counts_the_cells_outside_the_other_raster() {
    let mut s = session();
    for (expr, after, outside) in [
        ("b1 + 'after_half'", "after_half", 200),
        ("b1 + 'after_same'", "after_same", 0),
        // A value given outside the other raster leaves nothing empty.
        ("con(isnull('after_half'), b1, 'after_half')", "after_half", 0),
    ] {
        let mark = s.notice_mark();
        let params = json!({"layer": "before", "function": "bandMath", "expression": expr, "name": expr});
        s.run("raster.function", &params).unwrap();
        let said: Vec<String> =
            s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedOutsideInput)).map(|n| n.text.clone()).collect();
        let expected = (outside > 0).then(|| format!("before: {outside} cells outside {after} left without a value"));
        assert_eq!(said, expected.into_iter().collect::<Vec<_>>(), "{expr}");
    }
}

#[test]
fn a_band_math_step_of_a_chain_counts_the_cells_outside_the_other_raster() {
    let mut s = session();
    let mark = s.notice_mark();
    let steps = json!([{"function": "bandMath", "expression": "b1 + 'after_half'"}, {"function": "bandMath", "expression": "b1 * 2"}]);
    s.run("raster.functionChain", &json!({"layer": "before", "steps": steps})).unwrap();
    let said: Vec<String> =
        s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedOutsideInput)).map(|n| n.text.clone()).collect();
    assert_eq!(said, vec!["before: 200 cells outside after_half left without a value".to_string()]);
}

/// Only the bands the expression reads need a value for a cell outside the other raster to count.
#[test]
fn band_math_outside_cells_ask_a_value_only_of_the_bands_read() {
    let mut s = session();
    let gt = GeoTransform { origin_x: 0.0, origin_y: 2000.0, pixel_width: 100.0, pixel_height: -100.0 };
    // The second band has no value in the right half, outside `after_half`.
    let second = (0..400).map(|i| if i % 20 < 10 { 1.0 } else { NODATA }).collect();
    let bands = vec![vec![10.0; 400], second];
    let two = Raster::new("two", 20, 20, bands, gt, Crs::WebMercator, Some(f64::from(NODATA)), ColorHint::Gray, "Float32").unwrap();
    s.map_mut().add_raster("two", rustgis_map::raster::RasterLayer::from_path(two, "two.tif".to_string()));
    for (expr, expected) in [
        ("b1 + 'after_half'", Some("two: 200 cells outside after_half left without a value")),
        ("b2 + 'after_half'", None),
        ("'two'.b2 + 'after_half'", None),
    ] {
        let mark = s.notice_mark();
        s.run("raster.function", &json!({"layer": "two", "function": "bandMath", "expression": expr, "name": expr})).unwrap();
        let said: Vec<String> =
            s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedOutsideInput)).map(|n| n.text.clone()).collect();
        assert_eq!(said, expected.map(str::to_string).into_iter().collect::<Vec<_>>(), "{expr}");
    }
}
