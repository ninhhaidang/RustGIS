//! A layer's mask from a raster's values (#3147): the raster is drawn as the map draws it (its
//! place, resampling, rotation and the values its style hides), in grey from black a feather past
//! an end of the range to white at it, once for each end, and those greys become the share of each
//! pixel the layer shows.

use rustgis_map::color::{CustomRamp, RampKind};
use rustgis_map::effects::ValueMask;
use rustgis_map::raster::{RasterLayer, RasterRenderer, RasterStyle, Stretch};
use rustgis_map::{Ramp, Rgba};
use tiny_skia::Pixmap;

use crate::View;
use crate::raster::{self, Lights, Place};

/// The raster value (its pixels are `f32`) nearest past `end`, below it or with `up` above: a cut
/// with no feather fades over the gap up to it, which no value falls in, so it cuts.
fn next_value(end: f64, up: bool) -> f64 {
    let v = end as f32;
    let past = if up { f64::from(v) > end } else { f64::from(v) < end };
    f64::from(match (past, up) {
        (true, _) => v,
        (false, true) => v.next_up(),
        (false, false) => v.next_down(),
    })
}

/// The share of each of the `w` × `h` pixels the layer shows (0–255, row by row), as `mask`
/// reads raster layer `rl` (none where it has no pixels, as where it has no value); `None` when a
/// frame for it can't be allocated.
pub(crate) fn shares(rl: &RasterLayer, mask: &ValueMask, view: &View, place: Place, w: u32, h: u32, full_res: bool) -> Option<Vec<u8>> {
    let n = w as usize * h as usize;
    let Some(data) = rl.data.as_ref() else { return Some(vec![0; n]) };
    let ramp = Ramp::Custom(Box::new(
        CustomRamp::new("mask", RampKind::Sequential, vec![(Some(0.0), Rgba::rgb(0, 0, 0)), (Some(1.0), Rgba::rgb(255, 255, 255))]).ok()?,
    ));
    // White from `lo` to `hi` (black to white, or the other way with `invert`), its alpha where the
    // raster has a value.
    let grey = |lo: f64, hi: f64, invert: bool| {
        let style = RasterStyle {
            renderer: RasterRenderer::Stretch { band: 0, ramp: ramp.clone(), invert },
            stretch: Stretch::Custom { min: lo, max: hi, bands: None },
            dra: false,
            resampling: rl.style.resampling,
            brightness: 0.0,
            contrast: 0.0,
            gamma: 1.0,
            rotation: rl.style.rotation,
            // Values its own style hides are no data, as the map draws them.
            mask: rl.style.mask.clone(),
        };
        let mut pm = Pixmap::new(w, h)?;
        raster::draw(&mut pm, data, &style, None, view, 1.0, full_res, place, Lights::default());
        Some(pm)
    };
    // Black a feather below the low end, white at it; white at the high end, black a feather above.
    // A feather too small to move the end fades no wider than a cut, and an end no raster value
    // lies past (its fade reaches past the largest `f32`) leaves nothing out, as an open one.
    let low = match mask.min.map(|lo| ((lo - mask.feather).min(next_value(lo, false)), lo)) {
        Some((from, lo)) if from.is_finite() => Some(grey(from, lo, false)?),
        _ => None,
    };
    let high = match mask.max.map(|hi| (hi, (hi + mask.feather).max(next_value(hi, true)))) {
        Some((hi, to)) if to.is_finite() => Some(grey(hi, to, true)?),
        _ => None,
    };
    // With neither end, wherever the raster has a value.
    let any = if low.is_none() && high.is_none() { Some(grey(0.0, 1.0, false)?) } else { None };
    let pixels = |pm: &Option<Pixmap>| pm.as_ref().map(|p| p.data().as_chunks::<4>().0.iter().map(|px| (px[0], px[3])).collect::<Vec<_>>());
    let (low, high, any) = (pixels(&low), pixels(&high), pixels(&any));
    let share = |i: usize| {
        let at = |p: &Option<Vec<(u8, u8)>>| p.as_ref().and_then(|p| p.get(i).copied());
        // The pixmaps are premultiplied: a grey g where the raster covers a share a of the pixel
        // is g·a in each colour, and the alpha is a.
        let (shown, cover) = match (at(&low), at(&high), at(&any)) {
            (Some((l, a)), Some((r, _)), _) => (if a == 0 { 0 } else { (u32::from(l) * u32::from(r) / u32::from(a)) as u8 }, a),
            (Some((g, a)), None, _) | (None, Some((g, a)), _) => (g, a),
            (None, None, Some((_, a))) => (a, a),
            _ => (0, 0),
        };
        if mask.inside { shown } else { cover.saturating_sub(shown) }
    };
    Some((0..n).map(share).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    use rustgis_geom::{Coord, lonlat_to_merc};
    use rustgis_map::Camera;
    use rustgis_map::projection::Flat;
    use rustgis_map::raster::RasterMask;

    /// Over a raster of one value, every pixel shows the share [`ValueMask::share`] gives it.
    #[test]
    fn each_pixel_shows_the_share_of_its_value() {
        let camera = Camera { center: lonlat_to_merc(Coord::new(5.0, 5.0)), res: 1000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 4.0, height: 4.0, pixels_per_point: 1.0, camera, sky: false };
        let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 1.0, pixel_height: -1.0 };
        for v in [-1e-10, 0.0, 1e-10, 10.0, 17.5, 19.0, 20.0, 30.0, 41.0, 42.5, 50.0] {
            let r = Raster::new("v", 10, 10, vec![vec![v as f32; 100]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
            let rl = RasterLayer::from_path(r, "v.tif");
            for (min, max, inside, feather) in [
                (Some(20.0), Some(40.0), true, 5.0),
                (Some(20.0), None, false, 5.0),
                (None, Some(40.0), true, 0.0),
                (None, None, false, 0.0),
                // A cut with no feather, past which no value shows, however near.
                (Some(0.0), Some(0.0), true, 0.0),
                // A feather too small to move the end, and ends no raster value lies past.
                (Some(20.0), None, true, 1e-20),
                (Some(-f64::from(f32::MAX)), Some(f64::from(f32::MAX)), true, 0.0),
            ] {
                let mask = ValueMask { raster: "v".into(), min, max, inside, feather };
                let got = shares(&rl, &mask, &view, Place::Flat(&Flat::Mercator, "mercator"), 4, 4, true).unwrap();
                let want = (mask.share(v) * 255.0).round();
                assert!(got.iter().all(|s| (f64::from(*s) - want).abs() <= 2.0), "{v} in {mask:?}: {got:?}, not {want}");
            }
        }
    }

    /// A value the mask raster's own style hides is drawn as no data, so it is no value here either.
    #[test]
    fn a_value_the_mask_rasters_style_hides_has_no_share() {
        let camera = Camera { center: lonlat_to_merc(Coord::new(5.0, 5.0)), res: 1000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 4.0, height: 4.0, pixels_per_point: 1.0, camera, sky: false };
        let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("v", 10, 10, vec![vec![-9999.0; 100]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let mut rl = RasterLayer::from_path(r, "v.tif");
        rl.style.mask = RasterMask { values: vec![-9999.0], ..RasterMask::default() };
        let mask = ValueMask { raster: "v".into(), min: None, max: Some(1000.0), inside: true, feather: 0.0 };
        let got = shares(&rl, &mask, &view, Place::Flat(&Flat::Mercator, "mercator"), 4, 4, true).unwrap();
        assert_eq!(got, vec![0; 16]);
    }
}
