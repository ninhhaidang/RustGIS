//! Texture shading (#3146): Leland Brown's fractional Laplacian of an elevation model, which draws
//! valleys dark and ridges light at every scale at once, with no light direction.
//!
//! In frequency the filter multiplies the elevations by `|k|^α` (`k` in radians per metre), the
//! symbol of `(−Δ)^(α/2)`: α 2 would be the Laplacian itself, and below 1 it keeps the large
//! valleys as well as the small ones. A whole-model filter in frequency is a kernel as large as
//! the model in space, so it is worked out with FFTs.
//!
//! The method is Leland Brown's, "Texture Shading: A New Technique for Depicting Terrain Relief",
//! a paper at the 9th ICA Mountain Cartography Workshop, Banff, Canada, 22–26 April 2014. This
//! code was written from that publication; no other code was followed.
//!
//! The model's mean is removed and its edges are mirrored [`PAD`] cells out on each side, so that
//! the FFT, which wraps the grid around, doesn't set one edge against the other. Each padded side
//! is then grown to a size of small factors (2, 3 and 5), on which the FFT is fastest.

use rustfft::FftPlanner;
use rustfft::num_complex::Complex;
use rustgis_data::raster::Raster;

use crate::rasterops::{NODATA, max_pixels, new_band};

/// The cells mirrored out on each side of the model before the FFT.
pub const PAD: usize = 64;
/// About how many cells one item of a pass holds: enough to share out on threads, few enough
/// items that a small model is shaded in a few looks at Cancel.
const BLOCK_CELLS: usize = 1 << 16;

/// The most padded cells a model may take: the column pass holds two padded grids of complex
/// 32-bit numbers at once, 8 bytes a padded cell each and 16 for both, the whole of the 16 bytes a
/// cell that [`max_pixels`] plans: half as many leaves room for the model, the output and the
/// percentiles' copy beside them.
fn max_padded_cells() -> usize {
    padded_cells_within(max_pixels())
}

/// The padded cells a plan of `pixels` cells (16 bytes each) holds: half of them.
fn padded_cells_within(pixels: usize) -> usize {
    pixels / 2
}

/// The padded sides of a `w` × `h` model, each mirrored [`PAD`] cells out and grown to small
/// factors: `None` when a side or their product is past `limit`. A side past the limit on its own
/// is refused before it is padded, so the sum can't overflow.
fn padded_size(w: usize, h: usize, limit: usize) -> Option<(usize, usize)> {
    let side = |n: usize| (n <= limit).then(|| smooth(n + 2 * PAD));
    let (pw, ph) = (side(w)?, side(h)?);
    (pw <= limit && ph <= limit && pw.saturating_mul(ph) <= limit).then_some((pw, ph))
}

/// The fractional Laplacian of band `b` of `r` with exponent `alpha`: positive on ridges, negative
/// in valleys, in the band's unit per metre^α, [`NODATA`] where the band has none. Cells are
/// measured in metres ([`Raster::cell_size_m`]: a geographic model at its middle's latitude, a
/// projected one's unit converted). A texture that overflows Float32 is an error: an alpha too
/// large for the cells, or values near Float32's limit.
///
/// A cell with no value is taken at the model's mean, so a hole stays level: the texture next to
/// it is of the ground around it and a flat hole.
pub fn texture(r: &Raster, b: usize, alpha: f64) -> Result<Vec<f32>, String> {
    texture_on(None, r, b, alpha)
}

/// [`texture`] on `threads` threads (none: as many as pay off): the same cells on any.
///
/// Three passes, each by blocks of rows on the threads: the padded model is read and its rows transformed;
/// each column is transformed, filtered and transformed back; then each row of the model is
/// transformed back. Beyond the model and the output, it holds two padded grids of complex
/// 32-bit numbers (8 bytes a padded cell each, 16 for both), the first only until the columns
/// are taken from it; [`max_padded_cells`] plans for both.
pub(crate) fn texture_on(threads: Option<usize>, r: &Raster, b: usize, alpha: f64) -> Result<Vec<f32>, String> {
    if !(alpha.is_finite() && alpha > 0.0) {
        return Err("alpha must be a number more than 0".into());
    }
    let data = r.bands.get(b).map(|b| b.data.as_slice()).ok_or_else(|| format!("{} has no band {}", r.name, b + 1))?;
    let (w, h) = (r.width as usize, r.height as usize);
    if data.len() != w.saturating_mul(h) {
        return Err(format!("band {} of {} doesn't hold its {w} × {h} cells", b + 1, r.name));
    }
    let valid = |v: f32| r.is_valid(v) && v.is_finite();
    let (sum, count) = data.iter().filter(|v| valid(**v)).fold((0.0f64, 0usize), |(s, n), v| (s + f64::from(*v), n + 1));
    if count == 0 {
        return Err(format!("band {} of {} has no values", b + 1, r.name));
    }
    let mean = sum / count as f64;
    // A projected system's unit may be a foot: `cell_size_m` gives its cells in that unit.
    let unit = if r.crs.is_geographic() { 1.0 } else { r.crs.metres_per_unit() };
    let (cx, cy) = r.cell_size_m();
    let (cx, cy) = (cx * unit, cy * unit);
    if !(cx.is_finite() && cy.is_finite() && cx > 0.0 && cy > 0.0) {
        return Err(format!("{}'s cells have no size", r.name));
    }
    let limit = max_padded_cells();
    let Some((pw, ph)) = padded_size(w, h, limit) else {
        return Err(format!(
            "{} is too large for texture shading: with its margins, more than the {limit} cells this computer can hold; clip it to a smaller area first",
            r.name
        ));
    };
    let mut planner = FftPlanner::<f32>::new();
    let (row_fwd, row_inv) = (planner.plan_fft_forward(pw), planner.plan_fft_inverse(pw));
    let (col_fwd, col_inv) = (planner.plan_fft_forward(ph), planner.plan_fft_inverse(ph));
    let scratch_len = [&row_fwd, &row_inv, &col_fwd, &col_inv].iter().map(|f| f.get_inplace_scratch_len()).max().unwrap_or(0);
    let scratch_bytes = (scratch_len + pw.max(ph)) * std::mem::size_of::<Complex<f32>>();
    // A padded cell takes a few dozen operations in each pass, some units of MIN_ROW_WORK's.
    let work = pw.saturating_mul(ph).saturating_mul(4);
    let on = |rows: usize| threads.unwrap_or_else(|| crate::parallel::threads_for_rows(rows, work, scratch_bytes));
    let zero = Complex::new(0.0f32, 0.0);
    let scratch = || vec![zero; scratch_len];

    // Each item of a pass is a block of lines of about BLOCK_CELLS cells: `lines(len)` of them.
    let lines = |len: usize| (BLOCK_CELLS / len.max(1)).max(1);

    // The padded model, less its mean, a row after another, each transformed along x.
    let mut rows = new_band(pw, ph, zero)?;
    let k = lines(pw);
    crate::control::begin(ph.div_ceil(k));
    crate::parallel::for_each_row(rows.chunks_mut(pw * k), on(ph.div_ceil(k)), scratch, |s, i, block: &mut [Complex<f32>]| {
        for (j, line) in block.chunks_mut(pw).enumerate() {
            let from = mirror((i * k + j) as i64 - PAD as i64, h) * w;
            for (x, cell) in line.iter_mut().enumerate() {
                let v = data.get(from + mirror(x as i64 - PAD as i64, w)).copied().filter(|v| valid(*v));
                *cell = Complex::new(v.map_or(0.0, |v| (f64::from(v) - mean) as f32), 0.0);
            }
            row_fwd.process_with_scratch(line, s);
        }
    })?;

    // Each column, transformed along y, filtered and transformed back.
    let mut cols = new_band(ph, pw, zero)?;
    let (kx_unit, ky_unit) = (std::f64::consts::TAU / (pw as f64 * cx), std::f64::consts::TAU / (ph as f64 * cy));
    let k = lines(ph);
    crate::control::begin(pw.div_ceil(k));
    crate::parallel::for_each_row(cols.chunks_mut(ph * k), on(pw.div_ceil(k)), scratch, |s, i, block: &mut [Complex<f32>]| {
        for (j, line) in block.chunks_mut(ph).enumerate() {
            let x = i * k + j;
            for (y, cell) in line.iter_mut().enumerate() {
                *cell = rows.get(y * pw + x).copied().unwrap_or(zero);
            }
            col_fwd.process_with_scratch(line, s);
            let kx = signed(x, pw) * kx_unit;
            for (y, cell) in line.iter_mut().enumerate() {
                *cell *= kx.hypot(signed(y, ph) * ky_unit).powf(alpha) as f32;
            }
            col_inv.process_with_scratch(line, s);
        }
    })?;
    drop(rows);

    // Each of the model's rows transformed back, and its cells taken out of the margins.
    let mut out = new_band(w, h, NODATA)?;
    let scale = 1.0 / (pw as f64 * ph as f64);
    let k = lines(pw);
    crate::control::begin(h.div_ceil(k));
    crate::parallel::for_each_row(
        out.chunks_mut(w * k),
        on(h.div_ceil(k)),
        || (vec![zero; pw], scratch()),
        |(row, s), i, block: &mut [f32]| {
            for (j, line) in block.chunks_mut(w).enumerate() {
                let y = i * k + j;
                for (x, cell) in row.iter_mut().enumerate() {
                    *cell = cols.get(x * ph + y + PAD).copied().unwrap_or(zero);
                }
                row_inv.process_with_scratch(row, s);
                for (x, (cell, padded)) in line.iter_mut().zip(row.iter().skip(PAD)).enumerate() {
                    if data.get(y * w + x).copied().is_some_and(valid) {
                        *cell = (f64::from(padded.re) * scale) as f32;
                    }
                }
            }
        },
    )?;
    // |k|^α past Float32 (a large alpha on fine cells), or values near its limit, turn cells to NaN.
    if out.iter().any(|v| !v.is_finite()) {
        return Err(format!(
            "the texture of {} overflows Float32: alpha {alpha} is too large for its cells, or the band holds values near Float32's limit (a no-data value it doesn't declare?)",
            r.name
        ));
    }
    Ok(out)
}

/// The cell of `0..n` that `i` falls on mirrored at the edges, the edge cell repeated
/// (… 1 0 | 0 1 2 … n−1 | n−1 n−2 …), as many times as it takes.
fn mirror(i: i64, n: usize) -> usize {
    let n = n.max(1) as i64;
    let m = i.rem_euclid(2 * n);
    (if m < n { m } else { 2 * n - 1 - m }) as usize
}

/// The frequency of the FFT's `i`th of `n` outputs, in cycles over the grid: `i` up to half of
/// `n`, then negative.
fn signed(i: usize, n: usize) -> f64 {
    if 2 * i <= n { i as f64 } else { i as f64 - n as f64 }
}

/// The smallest size from `n` on with no prime factor beyond 5.
fn smooth(n: usize) -> usize {
    let rough = |mut m: usize| {
        for p in [2, 3, 5] {
            while m > 0 && m.is_multiple_of(p) {
                m /= p;
            }
        }
        m > 1
    };
    let mut n = n.max(1);
    while rough(n) {
        n += 1;
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform};

    /// The padded size is refused one cell past the limit and kept at it, a side past it on its
    /// own included; the limit plans for both complex grids, not one.
    #[test]
    fn the_padded_size_keeps_to_its_limit() {
        let (pw, ph) = (smooth(100 + 2 * PAD), smooth(40 + 2 * PAD));
        let at = pw * ph;
        assert_eq!(padded_size(100, 40, at), Some((pw, ph)));
        assert_eq!(padded_size(100, 40, at - 1), None);
        assert_eq!(padded_size(usize::MAX, 1, at), None, "a side past the limit isn't padded");
        assert_eq!(padded_cells_within(64 << 20), 32 << 20, "two grids of 8 bytes a cell, and room beside them, against a plan of 16");
    }

    /// A `width × height` grid of 30 m × 20 m cells in UTM 23S, each `z(col, row)`, -9999 its no-data.
    fn dem(width: u32, height: u32, z: impl Fn(f64, f64) -> f64) -> Raster {
        dem_in(Crs::Epsg(32723), (30., 20.), width, height, z)
    }

    /// [`dem`] in `crs`, its cells `size` of its units across and down.
    fn dem_in(crs: Crs, size: (f64, f64), width: u32, height: u32, z: impl Fn(f64, f64) -> f64) -> Raster {
        let values = (0..height).flat_map(|row| (0..width).map(move |col| (col, row))).map(|(c, r)| z(c.into(), r.into()) as f32).collect();
        let transform = GeoTransform { origin_x: 600_000., origin_y: 7_750_000., pixel_width: size.0, pixel_height: -size.1 };
        Raster::new("dem", width, height, vec![values], transform, crs, Some(-9999.), ColorHint::Gray, "Float32").unwrap()
    }

    /// Cells in feet are measured in metres, so a model in feet has the texture of the same
    /// ground in metres.
    #[test]
    fn cells_in_feet_are_measured_in_metres() {
        let feet = Crs::Epsg(2263);
        let metre = feet.metres_per_unit();
        assert!((metre - 0.3048).abs() < 1e-4, "{metre}");
        let hill = |c: f64, rr: f64| 300.0 + 40.0 * (c / 6.0).sin() * (rr / 4.0).cos();
        let got = texture(&dem_in(feet, (100., 100.), 50, 40, hill), 0, 0.5).unwrap();
        let want = texture(&dem_in(Crs::Epsg(32723), (100. * metre, 100. * metre), 50, 40, hill), 0, 0.5).unwrap();
        for (g, w) in got.iter().zip(&want) {
            assert!((g - w).abs() <= 1e-5 * w.abs().max(1e-3), "{g} in feet, {w} in metres");
        }
    }

    /// An alpha that overflows the filter on fine cells (4.4 rad/m to the 100th is 1e64, past
    /// Float32) is refused, not written as cells of NaN, and so is a no-data value near Float32's
    /// limit that the model doesn't declare; the error names both.
    #[test]
    fn an_alpha_that_overflows_is_refused() {
        let z = |c: f64, rr: f64| 100.0 + (c / 3.0).sin() + (rr / 2.0).cos();
        let r = dem_in(Crs::Epsg(32723), (1., 1.), 20, 20, z);
        let overflow = |alpha: &str| {
            format!(
                "the texture of dem overflows Float32: alpha {alpha} is too large for its cells, or the band holds values near Float32's limit (a no-data value it doesn't declare?)"
            )
        };
        assert_eq!(texture(&r, 0, 100.0), Err(overflow("100")));
        assert!(texture(&r, 0, 2.0).unwrap().iter().all(|v| v.is_finite()));
        let r = dem_in(Crs::Epsg(32723), (30., 30.), 20, 20, |c, rr| if c == 4.0 && rr == 7.0 { 3.4e38 } else { z(c, rr) });
        assert_eq!(texture(&r, 0, 0.5), Err(overflow("0.5")));
    }

    #[test]
    fn padded_sizes_have_small_factors() {
        assert_eq!([smooth(0), smooth(7), smooth(192), smooth(193), smooth(1000 + 128)], [1, 8, 192, 200, 1152]);
        assert_eq!((-3..9).map(|i| mirror(i, 3)).collect::<Vec<_>>(), [2, 1, 0, 0, 1, 2, 2, 1, 0, 0, 1, 2]);
        assert_eq!([mirror(-5, 1), mirror(4, 1)], [0, 0]);
    }

    /// Waves the mirrored margins continue exactly (64 cells, 192 with them, a whole number of
    /// waves): each comes out times its wavenumber to the α, positive on its crests, and the cells
    /// are measured on their own sides (30 m across, 20 m down).
    #[test]
    fn a_wave_is_multiplied_by_its_wavenumber_to_the_alpha() {
        let (across, down) = (64.0, 32.0);
        let wave = |c: f64, r: f64| {
            let (u, v) = ((c + 0.5) / across, (r + 0.5) / down);
            ((std::f64::consts::TAU * u).cos(), (std::f64::consts::TAU * v).cos())
        };
        let r = dem(64, 64, |c, rr| 500.0 + 100.0 * wave(c, rr).0 + 40.0 * wave(c, rr).1);
        for alpha in [0.5, 0.8] {
            let (kx, ky) = (std::f64::consts::TAU / (across * 30.0), std::f64::consts::TAU / (down * 20.0));
            let got = texture(&r, 0, alpha).unwrap();
            for (i, v) in got.iter().enumerate() {
                let (c, rr) = ((i % 64) as f64, (i / 64) as f64);
                let want = 100.0 * kx.powf(alpha) * wave(c, rr).0 + 40.0 * ky.powf(alpha) * wave(c, rr).1;
                assert!((f64::from(*v) - want).abs() < 1e-3 + 1e-4 * want.abs(), "α {alpha}, cell {c}, {rr}: {v} for {want}");
            }
        }
    }

    /// A peak by the west edge reaches the east edge only across the model, as it would without
    /// the FFT wrapping the grid around: there, three cells away through the wrap, it would be as
    /// strong as three cells east of it.
    #[test]
    fn the_edges_dont_wrap_around() {
        let r = dem(100, 40, |c, rr| 800.0 + 200.0 * (-((c - 2.0).powi(2) + (rr - 20.0).powi(2)) / 2.0).exp());
        let got = texture(&r, 0, 0.5).unwrap();
        let (near, east) = (got[20 * 100 + 5], got[20 * 100 + 99]);
        assert!(near < 0.0 && east.abs() < 0.01 * near.abs(), "{near} beside the peak, {east} at the east edge");
    }

    #[test]
    fn no_data_stays_no_data_and_doesnt_count() {
        let hill = |c: f64, rr: f64| 900.0 + 50.0 * ((c / 5.0).sin() + (rr / 7.0).cos());
        let r = dem(30, 20, |c, rr| if (c, rr) == (10.0, 10.0) { -9999.0 } else { hill(c, rr) });
        let got = texture(&r, 0, 0.5).unwrap();
        assert_eq!(got[10 * 30 + 10], NODATA);
        assert!(got.iter().enumerate().all(|(i, v)| i == 310 || v.is_finite()), "{got:?}");
        let empty = dem(4, 4, |_, _| -9999.0);
        assert_eq!(texture(&empty, 0, 0.5), Err("band 1 of dem has no values".into()));
        assert_eq!(texture(&r, 0, 0.0), Err("alpha must be a number more than 0".into()));
        assert_eq!(texture(&r, 1, 0.5), Err("dem has no band 2".into()));
    }

    /// Rows go in blocks of about [`BLOCK_CELLS`] cells, so a small model looks at Cancel a few
    /// times, not once a row of each pass, and stops at the look it is cancelled at.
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
}
