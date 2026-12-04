//! Texture Shading (#3146): the fractional Laplacian of an elevation model
//! ([`rustgis_data::raster::texture::texture`]) stretched to 0–1 between two percentiles, as a raster to draw
//! in grey, blend with a hillshade or classify.
use super::*;
use rustgis_data::raster::Raster;
use rustgis_data::raster::texture::Passes;

/// The tool's [`Passes`]: its memory plan ([`crate::rasterops::max_pixels`]), and each pass on
/// `threads` threads (as many as pay off when `None`), run as its other raster tools run their
/// rows: each block counts toward its progress, and Cancel is looked at between blocks.
struct ToolPasses(Option<usize>);

impl Passes for ToolPasses {
    fn planned_cells(&self) -> usize {
        crate::rasterops::max_pixels()
    }

    fn each<T: Send, S>(
        &self,
        blocks: impl ExactSizeIterator<Item = T> + Send,
        work: usize,
        scratch_bytes: usize,
        scratch: impl Fn() -> S + Sync,
        f: impl Fn(&mut S, usize, T) + Sync,
    ) -> Result<(), String> {
        let n = blocks.len();
        let threads = self.0.unwrap_or_else(|| crate::parallel::threads_for_rows(n, work, scratch_bytes));
        crate::control::begin(n);
        Ok(crate::parallel::for_each_row(blocks, threads, scratch, f)?)
    }
}

/// The texture of band `b` of `r` ([`rustgis_data::raster::texture::texture`]) on `threads`
/// threads (none: as many as pay off): the same cells on any.
fn texture_on(threads: Option<usize>, r: &Raster, b: usize, alpha: f64) -> Result<Vec<f32>, String> {
    rustgis_data::raster::texture::texture(r, b, alpha, crate::rasterops::NODATA, &ToolPasses(threads))
}

/// A number from the parameters: `default` when left out or empty.
fn number(p: &Json, key: &str, default: f64) -> Result<f64, String> {
    match p.get(key) {
        None | Some(Json::Null) => Ok(default),
        Some(Json::String(s)) if s.trim().is_empty() => Ok(default),
        Some(_) => num(p, key).ok_or_else(|| format!("{key} must be a number")),
    }
}

pub(super) fn run(inp: &dyn Inputs, p: &Json) -> Result<ToolResult, String> {
    run_on(inp, p, None)
}

/// [`run`] on `threads` threads (as many as pay off when `None`): the same raster on any.
pub(super) fn run_on(inp: &dyn Inputs, p: &Json, threads: Option<usize>) -> Result<ToolResult, String> {
    let name = s(p, "input");
    let r = inp.raster(name).ok_or("choose an elevation raster")?.raster;
    r.require_coordinates()?;
    let bands = zonal_bands(p.get("band").unwrap_or(&Json::Null), r.band_count())?;
    let [band] = bands.as_slice() else { return Err("choose one band of elevations".into()) };
    let alpha = number(p, "alpha", 0.5)?;
    if !(alpha > 0.0 && alpha <= 1.0) {
        return Err("alpha must be more than 0 and at most 1".into());
    }
    let (low, high) = (number(p, "lowPercent", 0.5)?, number(p, "highPercent", 99.5)?);
    if !(0.0..100.0).contains(&low) || !(low < high && high <= 100.0) {
        return Err("lowPercent and highPercent must be percentages, the low one below the high one".into());
    }
    let mut cells = texture_on(threads, r, *band, alpha)?;
    let mut values: Vec<f32> = cells.iter().copied().filter(|v| *v != crate::rasterops::NODATA).collect();
    let Some(last) = values.len().checked_sub(1) else { return Err(format!("band {} of '{name}' has no values", band + 1)) };
    let holes = cells.len() - values.len();
    let flat = values.iter().all(|v| *v == values[0]);
    let at = |share: f64, values: &mut Vec<f32>| {
        let i = ((share / 100.0) * last as f64).round() as usize;
        *values.select_nth_unstable_by(i.min(last), f32::total_cmp).1
    };
    let (lo, hi) = (at(low, &mut values), at(high, &mut values));
    drop(values);
    if !flat && hi <= lo {
        return Err(format!(
            "the texture of '{name}' is {lo:.3e} at both {low}% and {high}% of its cells: widen lowPercent and highPercent (0 and 100 take its whole range)"
        ));
    }
    for v in cells.iter_mut().filter(|v| **v != crate::rasterops::NODATA) {
        *v = if flat { 0.5 } else { ((*v - lo) / (hi - lo)).clamp(0.0, 1.0) };
    }
    let out = crate::rasterops::derive(r, &out_name(p, format!("{name}_texture")), vec![cells])?;
    let bytes = rustgis_data::raster::geotiff::write(&out, 0).map_err(|e| e.to_string())?;
    let mut messages = vec![if !flat {
        format!(
            "Texture Shading: band {} of '{name}', alpha {alpha}, stretched to 0–1 from {lo:.3e} at {low}% to {hi:.3e} at {high}% of the cells; {} × {} cells",
            band + 1,
            r.width,
            r.height
        )
    } else {
        format!("Texture Shading: band {} of '{name}' is flat, so every cell is 0.5", band + 1)
    }];
    if holes > 0 {
        messages.push(format!(
            "{holes} cell(s) with no value stay without one; the texture around them takes them at the model's mean elevation, as level ground"
        ));
    }
    if r.crs.is_geographic() {
        let (cx, cy) = r.cell_size_m();
        messages.push(format!(
            "'{name}' is in degrees: its cells are measured as {cx:.1} m × {cy:.1} m, at its middle latitude ({:.2}°), so the texture's scale drifts a little toward its north and south edges",
            r.extent().center().y
        ));
    }
    let name = out.name.clone();
    Ok(ToolResult {
        losses: Vec::new(),
        output: Output::Layers(vec![OutputLayer::Raster { file_name: format!("{name}.tif"), name, bytes }]),
        messages,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::raster::{ColorHint, GeoTransform};

    struct One<'a>(&'a Raster);

    impl Inputs for One<'_> {
        fn dataset(&self, _: &str) -> Option<&Dataset> {
            None
        }
        fn selection(&self, _: &str) -> &[usize] {
            &[]
        }
        fn raster(&self, layer: &str) -> Option<crate::RasterInput<'_>> {
            (layer == "dem").then_some(crate::RasterInput { raster: self.0, path: None, embedded: None })
        }
    }

    /// A 30 m grid in UTM 23S of `width × height` cells, each `z(col, row)`, -9999 its no-data.
    fn dem(width: u32, height: u32, z: impl Fn(f64, f64) -> f64) -> Raster {
        let values = (0..height).flat_map(|row| (0..width).map(move |col| (col, row))).map(|(c, r)| z(c.into(), r.into()) as f32).collect();
        let transform = GeoTransform { origin_x: 600_000., origin_y: 7_750_000., pixel_width: 30., pixel_height: -30. };
        Raster::new("dem", width, height, vec![values], transform, Crs::Epsg(32723), Some(-9999.), ColorHint::Gray, "Float32").unwrap()
    }

    /// The raster written, read back, and what was said.
    fn shade(r: &Raster, p: Json) -> (Raster, Vec<String>) {
        let mut p = p;
        p["input"] = Json::from("dem");
        let result = run_on(&One(r), &p, Some(2)).unwrap();
        let Output::Layers(layers) = &result.output else { panic!("a raster") };
        let [OutputLayer::Raster { file_name, bytes, .. }] = layers.as_slice() else { panic!("one raster: {layers:?}") };
        (rustgis_data::raster::read_bytes(file_name, bytes).unwrap(), result.messages)
    }

    /// Two ridges and the valley between them, each running north to south.
    fn ridges(c: f64, _: f64) -> f64 {
        600.0 + 150.0 * (std::f64::consts::TAU * c / 40.0).cos()
    }

    #[test]
    fn ridges_are_light_and_valleys_dark_from_0_to_1() {
        let (out, said) = shade(&dem(80, 30, ridges), serde_json::json!({}));
        assert_eq!((out.width, out.height, out.transform), (80, 30, dem(1, 1, ridges).transform));
        let at = |c: usize| out.bands[0].data[15 * 80 + c];
        assert!(at(40) > 0.9 && at(20) < 0.1, "ridge {}, valley {}", at(40), at(20));
        assert!(out.bands[0].data.iter().all(|v| (0.0..=1.0).contains(v)));
        assert!(
            said.len() == 1 && said[0].contains("alpha 0.5") && said[0].contains("at 0.5%") && said[0].contains("at 99.5%"),
            "{said:?}"
        );
        let (wide, _) =
            shade(&dem(80, 30, ridges), serde_json::json!({"lowPercent": 10, "highPercent": 90, "alpha": "0.8", "output": "t"}));
        assert!(wide.name == "t" && wide.bands[0].data.iter().filter(|v| **v == 1.0).count() > 80 * 30 / 20);
    }

    #[test]
    fn holes_stay_holes_and_are_said() {
        let r = dem(40, 20, |c, rr| if c == 5.0 && rr < 3.0 { -9999.0 } else { ridges(c, rr) });
        let (out, said) = shade(&r, serde_json::json!({}));
        assert_eq!(out.bands[0].data.iter().filter(|v| !out.is_valid(**v)).count(), 3);
        assert!(said.iter().any(|s| s.starts_with("3 cell(s) with no value")), "{said:?}");
        let (flat, said) = shade(&dem(20, 20, |_, _| 812.0), serde_json::json!({}));
        assert!(flat.bands[0].data.iter().all(|v| *v == 0.5) && said[0].contains("is flat"), "{said:?}");
    }

    /// Percentiles that both fall on one value of a texture with relief are refused, saying how
    /// to widen them, not taken for a flat model.
    #[test]
    fn percentiles_on_one_value_are_refused_not_said_flat() {
        let r = dem(80, 30, ridges);
        let e = run(&One(&r), &serde_json::json!({"input": "dem", "lowPercent": 50, "highPercent": 50.001})).err().unwrap_or_default();
        assert!(
            e.starts_with("the texture of 'dem' is ")
                && e.ends_with(" at both 50% and 50.001% of its cells: widen lowPercent and highPercent (0 and 100 take its whole range)"),
            "{e}"
        );
    }

    /// A model in degrees is measured at its middle latitude, and the message says so.
    #[test]
    fn a_model_in_degrees_says_where_its_cells_are_measured() {
        let values = dem(40, 20, ridges).bands.remove(0).data;
        let transform = GeoTransform { origin_x: -44.0, origin_y: -19.99, pixel_width: 0.001, pixel_height: -0.001 };
        let r = Raster::new("dem", 40, 20, vec![values], transform, Crs::Epsg(4326), None, ColorHint::Gray, "Float32").unwrap();
        let (_, said) = shade(&r, serde_json::json!({}));
        assert!(
            said.iter().any(|s| s
                == "'dem' is in degrees: its cells are measured as 104.6 m × 110.6 m, at its middle latitude (-20.00°), so the texture's scale drifts a little toward its north and south edges"),
            "{said:?}"
        );
        assert!(!shade(&dem(40, 20, ridges), serde_json::json!({})).1.iter().any(|s| s.contains("in degrees")));
    }

    fn texture(r: &Raster, b: usize, alpha: f64) -> Result<Vec<f32>, String> {
        texture_on(None, r, b, alpha)
    }

    /// Rows go in blocks of about 65,536 cells (`BLOCK_CELLS` in `rustgis_data::raster::texture`),
    /// so a small model looks at Cancel a few times, not once a row of each pass, and stops at the
    /// look it is cancelled at.
    #[test]
    fn a_small_model_looks_at_cancel_a_few_times() {
        use crate::control::Control;
        let r = dem(100, 80, |c, rr| 700.0 + 80.0 * (c / 9.0).sin() * (rr / 6.0).cos());
        let counting = Control::cancelled_at_look(u64::MAX);
        crate::run_under("Texture", &counting, || texture(&r, 0, 0.5)).unwrap();
        assert!((3..=8).contains(&counting.looked()), "looked {} times", counting.looked());
        let cancel = Control::cancelled_at_look(2);
        let err = crate::run_under("Texture", &cancel, || texture(&r, 0, 0.5)).unwrap_err();
        assert!(err.contains("cancelled") && cancel.looked() == 2, "{err}, looked {}", cancel.looked());
    }

    /// 540 × 432 padded cells: each pass is three or four blocks.
    #[test]
    fn the_same_on_one_thread_and_several() {
        let r = dem(400, 300, |c, rr| 700.0 + 80.0 * (c / 9.0).sin() * (rr / 6.0).cos() + c * 3.0);
        let one = texture_on(Some(1), &r, 0, 0.5).unwrap();
        let many = texture_on(Some(4), &r, 0, 0.5).unwrap();
        assert_eq!(one.iter().map(|v| v.to_bits()).collect::<Vec<_>>(), many.iter().map(|v| v.to_bits()).collect::<Vec<_>>());
    }

    #[test]
    fn bad_parameters_are_refused() {
        let r = dem(10, 10, ridges);
        for (p, e) in [
            (serde_json::json!({"alpha": 0}), "alpha must be more than 0 and at most 1"),
            (serde_json::json!({"alpha": 1.5}), "alpha must be more than 0 and at most 1"),
            (serde_json::json!({"alpha": "steep"}), "alpha must be a number"),
            (
                serde_json::json!({"lowPercent": 99.5, "highPercent": 0.5}),
                "lowPercent and highPercent must be percentages, the low one below the high one",
            ),
            (serde_json::json!({"highPercent": 101}), "lowPercent and highPercent must be percentages, the low one below the high one"),
            (serde_json::json!({"input": "nothing"}), "choose an elevation raster"),
        ] {
            let mut p = p;
            if p.get("input").is_none() {
                p["input"] = Json::from("dem");
            }
            assert_eq!(run(&One(&r), &p).err().as_deref(), Some(e), "{p}");
        }
    }
}
