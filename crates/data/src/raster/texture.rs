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

use super::{Raster, filled};
use rustfft::FftPlanner;
use rustfft::num_complex::Complex;

/// How a caller runs [`texture`]: the memory it plans, and its passes on its threads, looking at
/// its Cancel. The geoprocessing tool runs them as its other raster tools run their rows, with
/// their progress; the texture is the same cells whoever runs them, on any number of threads.
pub trait Passes {
    /// The cells of 16 bytes the caller's memory plan holds ([`crate::memory::planned`]).
    fn planned_cells(&self) -> usize;
    /// `f` on each of `blocks` with its number, on as many threads as pay off for `work` in all
    /// (each thread holding `scratch_bytes` and making its own `scratch()` once), each block
    /// written where it lies. A cancelled run stops between blocks, with its error.
    fn each<T: Send, S>(
        &self,
        blocks: impl ExactSizeIterator<Item = T> + Send,
        work: usize,
        scratch_bytes: usize,
        scratch: impl Fn() -> S + Sync,
        f: impl Fn(&mut S, usize, T) + Sync,
    ) -> Result<(), String>;
}

/// The cells mirrored out on each side of the model before the FFT.
pub const PAD: usize = 64;
/// About how many cells one item of a pass holds: enough to share out on threads, few enough
/// items that a small model is shaded in a few looks at Cancel.
const BLOCK_CELLS: usize = 1 << 16;

/// The padded cells a plan of `pixels` cells (16 bytes each, [`Passes::planned_cells`]) holds:
/// the column pass holds two padded grids of complex 32-bit numbers at once, 8 bytes a padded cell
/// each and 16 for both, the whole of the 16 bytes a cell of the plan: half as many leaves room
/// for the model, the output and the percentiles' copy beside them.
fn padded_cells_within(pixels: usize) -> usize {
    pixels / 2
}

/// The padded sides of a `w` × `h` model, each mirrored [`PAD`] cells out and grown to small
/// factors: `None` when a side or their product is past `limit`. A side past the limit on its own
/// is refused before it is padded, so the sum can't overflow.
fn padded_size(w: usize, h: usize, limit: usize) -> Option<(usize, usize)> {
    let side = |n: usize| if n <= limit { padded_side(n) } else { None };
    let (pw, ph) = (side(w)?, side(h)?);
    (pw <= limit && ph <= limit && pw.saturating_mul(ph) <= limit).then_some((pw, ph))
}

/// The padded cells [`texture`] holds for a `w` × `h` model (each side mirrored [`PAD`] cells out
/// and grown to small factors), whatever the plan: `None` past `usize`. Two complex grids of these
/// (16 bytes a padded cell) are its peak.
pub fn padded_cells(w: usize, h: usize) -> Option<usize> {
    padded_side(w)?.checked_mul(padded_side(h)?)
}

/// One side of a model padded as [`padded_size`] and [`padded_cells`] both pad it: mirrored
/// [`PAD`] cells out on each end and grown to small factors. `None` past `usize`.
fn padded_side(n: usize) -> Option<usize> {
    n.checked_add(2 * PAD).map(smooth)
}

/// The fractional Laplacian of band `b` of `r` with exponent `alpha`: positive on ridges, negative
/// in valleys, in the band's unit per metre^α, `nodata` where the band has none. Cells are
/// measured in metres ([`Raster::cell_size_m`]: a geographic model at its middle's latitude, a
/// projected one's unit converted). A texture that overflows Float32 is an error: an alpha too
/// large for the cells, or values near Float32's limit.
///
/// A cell with no value is taken at the model's mean, so a hole stays level: the texture next to
/// it is of the ground around it and a flat hole.
///
/// Three passes, each by blocks of rows on the threads of `passes`, which looks at Cancel between
/// blocks (not within one block's FFTs): the padded model is read and its rows transformed;
/// each column is transformed, filtered and transformed back; then each row of the model is
/// transformed back. Beyond the model and the output, it holds two padded grids of complex
/// 32-bit numbers (8 bytes a padded cell each, 16 for both), the first only until the columns
/// are taken from it; the limit (half of [`Passes::planned_cells`]) plans for both.
pub fn texture(r: &Raster, b: usize, alpha: f64, nodata: f32, passes: &impl Passes) -> Result<Vec<f32>, String> {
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
    let limit = padded_cells_within(passes.planned_cells());
    let Some((pw, ph)) = padded_size(w, h, limit) else {
        return Err(crate::error::ErrorCode::MemoryBudgetExceeded.message(format!(
            "{} is too large for texture shading: with its margins, more than the {limit} cells this computer can hold; clip it to a smaller area first",
            r.name
        )));
    };
    let mut planner = FftPlanner::<f32>::new();
    let (row_fwd, row_inv) = (planner.plan_fft_forward(pw), planner.plan_fft_inverse(pw));
    let (col_fwd, col_inv) = (planner.plan_fft_forward(ph), planner.plan_fft_inverse(ph));
    let scratch_len = [&row_fwd, &row_inv, &col_fwd, &col_inv].iter().map(|f| f.get_inplace_scratch_len()).max().unwrap_or(0);
    let scratch_bytes = (scratch_len + pw.max(ph)) * std::mem::size_of::<Complex<f32>>();
    // A padded cell takes a few dozen operations in each pass: `work` is in the units a caller's
    // `Passes::each` weighs (the geoprocessing tools' `MIN_ROW_WORK`, in rustgis-analysis).
    let work = pw.saturating_mul(ph).saturating_mul(4);
    let zero = Complex::new(0.0f32, 0.0);
    let scratch = || vec![zero; scratch_len];

    // Each item of a pass is a block of lines of about BLOCK_CELLS cells: `lines(len)` of them.
    let lines = |len: usize| (BLOCK_CELLS / len.max(1)).max(1);

    // The padded model, less its mean, a row after another, each transformed along x.
    let mut rows = filled(pw, ph, zero).map_err(|e| e.to_string())?;
    let k = lines(pw);
    passes.each(rows.chunks_mut(pw * k), work, scratch_bytes, scratch, |s, i, block: &mut [Complex<f32>]| {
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
    let mut cols = filled(ph, pw, zero).map_err(|e| e.to_string())?;
    let (kx_unit, ky_unit) = (std::f64::consts::TAU / (pw as f64 * cx), std::f64::consts::TAU / (ph as f64 * cy));
    let k = lines(ph);
    passes.each(cols.chunks_mut(ph * k), work, scratch_bytes, scratch, |s, i, block: &mut [Complex<f32>]| {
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
    let mut out = filled(w, h, nodata).map_err(|e| e.to_string())?;
    let scale = 1.0 / (pw as f64 * ph as f64);
    let k = lines(pw);
    passes.each(
        out.chunks_mut(w * k),
        work,
        scratch_bytes,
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
    // Only cells with a value are looked at: a hole keeps `nodata`, whatever it is (NaN too).
    if out.iter().zip(data).any(|(v, d)| valid(*d) && !v.is_finite()) {
        return Err(format!(
            "the texture of {} overflows Float32: alpha {alpha} is too large for its cells, or the band holds values near Float32's limit (a no-data value it doesn't declare?)",
            r.name
        ));
    }
    Ok(out)
}

/// Where a texture's values stand: the values at two percentiles of them, to stretch it to 0–1
/// between ([`Spread::stretched`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spread {
    /// The value at the low percentile.
    pub low: f32,
    /// The value at the high percentile.
    pub high: f32,
    /// Every value is the same: a flat model, stretched to 0.5 throughout.
    pub flat: bool,
    /// How many cells hold a value.
    pub values: usize,
}

impl Spread {
    /// `v` stretched to 0–1 between [`Spread::low`] and [`Spread::high`], clamped beyond them;
    /// 0.5 for a flat texture. With `high` not above `low` (most cells on one value), it is 0 or 1.
    pub fn stretched(&self, v: f32) -> f32 {
        if self.flat {
            0.5
        } else if self.high > self.low {
            ((v - self.low) / (self.high - self.low)).clamp(0.0, 1.0)
        } else if v > self.low {
            1.0
        } else {
            0.0
        }
    }
}

/// The [`Spread`] of the `cells` that `is_value` keeps, at `low` and `high` percent of them
/// (0 to 100, the low one first): the nearest value's rank, as a sort of them would place it.
/// None when no cell holds a value. It holds a copy of the values (4 bytes a cell) while it works:
/// a copy the computer can't hold is an error.
pub fn spread(cells: &[f32], is_value: impl Fn(f32) -> bool, low: f64, high: f64) -> Result<Option<Spread>, String> {
    let mut values = Vec::new();
    values.try_reserve_exact(cells.len()).map_err(|_| "there isn't the memory to rank the texture's values".to_string())?;
    values.extend(cells.iter().copied().filter(|v| is_value(*v)));
    let (Some(last), Some(first)) = (values.len().checked_sub(1), values.first().copied()) else { return Ok(None) };
    let flat = values.iter().all(|v| *v == first);
    let mut at = |share: f64| {
        let i = ((share / 100.0) * last as f64).round() as usize;
        *values.select_nth_unstable_by(i.min(last), f32::total_cmp).1
    };
    let (lo, hi) = (at(low), at(high));
    Ok(Some(Spread { low: lo, high: hi, flat, values: values.len() }))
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
    use crate::raster::{ColorHint, Crs, GeoTransform};

    /// The no-data value these tests pass: any value a caller gives. The tool passes its own,
    /// `rustgis_analysis::rasterops::NODATA`, which this crate doesn't keep a copy of.
    const NODATA: f32 = -3.4e38;

    /// Each block in turn on this thread, under a plan of 64 million cells.
    struct OneThread;

    impl Passes for OneThread {
        fn planned_cells(&self) -> usize {
            64_000_000
        }
        fn each<T: Send, S>(
            &self,
            blocks: impl ExactSizeIterator<Item = T> + Send,
            _: usize,
            _: usize,
            scratch: impl Fn() -> S + Sync,
            f: impl Fn(&mut S, usize, T) + Sync,
        ) -> Result<(), String> {
            let mut s = scratch();
            blocks.enumerate().for_each(|(i, block)| f(&mut s, i, block));
            Ok(())
        }
    }

    fn texture(r: &Raster, b: usize, alpha: f64) -> Result<Vec<f32>, String> {
        super::texture(r, b, alpha, NODATA, &OneThread)
    }

    /// The padded size is refused one cell past the limit and kept at it, a side past it on its
    /// own included; the limit plans for both complex grids, not one.
    #[test]
    fn the_padded_size_keeps_to_its_limit() {
        let (pw, ph) = (smooth(100 + 2 * PAD), smooth(40 + 2 * PAD));
        let at = pw * ph;
        assert_eq!(padded_size(100, 40, at), Some((pw, ph)));
        assert_eq!(padded_size(100, 40, at - 1), None);
        assert_eq!(padded_size(usize::MAX, 1, at), None, "a side past the limit isn't padded");
        assert_eq!(padded_cells(100, 40), Some(at), "the same cells, whatever the plan");
        assert_eq!(padded_cells(usize::MAX, 1), None, "past usize");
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
        // A caller's no-data value is kept in the holes, NaN too, and isn't taken for an overflow.
        let nan = super::texture(&r, 0, 0.5, f32::NAN, &OneThread).unwrap();
        assert!(nan[10 * 30 + 10].is_nan() && nan.iter().enumerate().all(|(i, v)| i == 310 || v.to_bits() == got[i].to_bits()));
    }

    /// The values at the percentiles are the nearest ranks, holes left out; a flat texture is 0.5
    /// throughout, and one with no values has no spread.
    #[test]
    fn the_spread_takes_the_values_at_its_percentiles() {
        let cells: Vec<f32> = (0..101).map(|i| if i == 7 { NODATA } else { i as f32 }).collect();
        let s = spread(&cells, |v| v != NODATA, 0.5, 99.5).unwrap().unwrap();
        // 100 values (7 is a hole): 0.5% is rank round(0.495) = 0, 99.5% rank round(98.505) = 99.
        assert_eq!((s.low, s.high, s.flat, s.values), (0.0, 100.0, false, 100));
        assert_eq!([s.stretched(0.0), s.stretched(50.0), s.stretched(-3.0), s.stretched(200.0)], [0.0, 0.5, 0.0, 1.0]);
        let flat = spread(&[3.0, 3.0, NODATA], |v| v != NODATA, 0.5, 99.5).unwrap().unwrap();
        assert!(flat.flat && flat.stretched(-9.0) == 0.5 && flat.values == 2);
        assert_eq!(spread(&[NODATA], |v| v != NODATA, 0.5, 99.5), Ok(None));
        // With most cells on one value (high not above low), 0 at or below it and 1 above, never NaN.
        let one = Spread { low: 3.0, high: 3.0, flat: false, values: 2 };
        assert_eq!([one.stretched(3.0), one.stretched(2.0), one.stretched(4.0)], [0.0, 0.0, 1.0]);
    }
}
