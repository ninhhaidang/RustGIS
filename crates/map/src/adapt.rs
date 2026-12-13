//! Shaded Relief's light adapted to landforms (#3149): the sun's azimuth turned, cell by cell, so
//! that the major landforms are lit across rather than along. A ridge or scarp that runs along the
//! light is lit equally on both sides and vanishes; turning the light toward the face of the major
//! slope, or toward its back, whichever is nearer, brings it out.
//!
//! The method follows B. E. Marston and B. Jenny, *Improving the representation of major landforms
//! in analytical relief shading*, International Journal of Geographical Information Science 29(7),
//! 2015 (doi:10.1080/13658816.2015.1009911), as #3149 sets it out; no code was followed:
//!
//! 1. The heights are generalised with a Gaussian of [`MAJOR_SIGMA`] cells, and each cell's major
//!    aspect and slope read from them (Horn's gradient).
//! 2. The light is turned toward that aspect, or its opposite, whichever is nearer the sun's
//!    azimuth, by at most the layer's `adapt` degrees, weighted by the generalised slope (full from
//!    [`FULL_SLOPE`] up), so flat ground keeps the base light.
//! 3. The turn is smoothed with a Gaussian of [`TURN_SIGMA`] cells, so the light changes gradually.
//!
//! A face and its back are one choice, so the turn depends on the aspect's axis alone: the two
//! flanks of a ridge, facing opposite ways, turn the light the same way, and one comes out lit and
//! the other shaded. One refinement of step 2: before the face is chosen the axes are smoothed over
//! [`TURN_SIGMA`] cells as doubled angles, weighted by the slope, so the small landforms the
//! generalisation leaves don't flip the choice from cell to cell on a landform whose axis lies near
//! 90° from the light. At exactly 90° (a ridge straight along the light) either turn serves, and
//! which one a cell takes is not set: the turn's smoothing blends where the choice changes.
//!
//! The two Gaussians are three box passes each way, as a generalised relief's (#3145,
//! [`crate::generalize::box_radii`]), each cell the filter's weighted mean of the valid cells
//! around it.

use std::sync::atomic::{AtomicBool, Ordering};

use rustgis_data::raster::Raster;

use crate::generalize::{box_passes, box_radii};
use crate::raster::RasterMask;
use crate::shadow::Unlit;

/// The largest turn a layer's `adapt` sets, in degrees: a larger one brings the light round toward
/// the south in places, which can make the relief harder to read.
pub const ADAPT_MAX: f64 = 45.0;

/// The Gaussian the major landforms are read through, in cells.
pub const MAJOR_SIGMA: f64 = 8.0;

/// The Gaussian the turn is smoothed with, in cells.
pub const TURN_SIGMA: f64 = 4.0;

/// The generalised slope, in degrees, from which a cell's light turns fully; gentler ground turns
/// in proportion, flat ground not at all.
pub const FULL_SLOPE: f64 = 10.0;

/// The byte a grid holds for no turn.
pub const NO_TURN: u8 = 128;

/// A turn in degrees as a grid's byte: [`NO_TURN`] for none, 1 and 255 for [`ADAPT_MAX`] either
/// way (a step of about a third of a degree). Truncated toward none, so the turn a byte gives back
/// is never larger than the one put in, and never past the layer's `adapt`.
pub fn turn_byte(degrees: f64) -> u8 {
    let t = if degrees.is_finite() { (degrees / ADAPT_MAX).clamp(-1.0, 1.0) } else { 0.0 };
    (f64::from(NO_TURN) + (t * 127.0).trunc()).clamp(1.0, 255.0) as u8
}

/// A grid's byte as a turn in degrees, clockwise.
pub fn byte_turn(b: u8) -> f64 {
    (f64::from(b) - f64::from(NO_TURN)) / 127.0 * ADAPT_MAX
}

/// The turn of the light, in degrees clockwise, for a cell whose generalised ground faces `aspect`
/// (degrees clockwise from north, downslope) at `slope` degrees, lit from `azimuth`: toward the
/// aspect or its opposite, whichever is nearer, by at most `adapt`, weighted by the slope. A slope
/// lit along its face (aspect 90° from the light) turns the whole `adapt`, one way or the other.
pub fn turn(azimuth: f64, aspect: f64, slope: f64, adapt: f64) -> f64 {
    turn_weighted(azimuth, aspect, slope_weight(slope), adapt)
}

/// How much a cell's light turns for its generalised `slope` in degrees: 0 on flat ground, 1 from
/// [`FULL_SLOPE`] up.
fn slope_weight(slope: f64) -> f64 {
    if slope.is_finite() { (slope / FULL_SLOPE).clamp(0.0, 1.0) } else { 0.0 }
}

/// [`turn`] with its slope's weight (0 to 1) given.
fn turn_weighted(azimuth: f64, aspect: f64, weight: f64, adapt: f64) -> f64 {
    if !(azimuth.is_finite() && aspect.is_finite() && weight.is_finite() && adapt > 0.0) {
        return 0.0;
    }
    // The aspect's axis from the light, within a half turn: (-90, 90].
    let mut d = (aspect - azimuth).rem_euclid(180.0);
    if d > 90.0 {
        d -= 180.0;
    }
    d.clamp(-adapt, adapt) * weight.clamp(0.0, 1.0)
}

/// Cells below which the work stays on one thread: starting threads costs more.
const ONE_THREAD_BELOW: usize = 64 * 1024;

/// The threads [`turns`] works on for `r` when `threads` are asked for: one below
/// [`ONE_THREAD_BELOW`] cells, and no more than the line buffers of the longest lines (three padded
/// `f64` lines a thread) fit in [`rustgis_data::memory::thread_scratch`] beyond the first's.
fn workers(r: &Raster, threads: usize) -> usize {
    let (w, h) = (r.width as usize, r.height as usize);
    if w.saturating_mul(h) < ONE_THREAD_BELOW {
        return 1;
    }
    let reach: usize = box_radii(MAJOR_SIGMA).iter().sum();
    let per_thread = w.max(h).saturating_add(2 * reach).saturating_mul(24).max(1);
    threads.clamp(1, 1 + rustgis_data::memory::thread_scratch() / per_thread)
}

/// What the work plans for when the memory isn't known: 768 MiB.
const FLOOR: usize = 768 << 20;

/// The bytes [`turns`] holds while it works for `r` on `threads` threads, at its most: while one
/// axis grid is smoothed, the heights, both axis grids (one being smoothed, the other's smoothing
/// or itself) and the turn grid kept (13 bytes a cell), beside the smoothing's own work: its sums
/// and weights and the copy it turns them into (12 bytes a cell), or its sums and weights and each
/// worker's line buffers (three `f64` lines as long as a row or a column, with the boxes' reach
/// either side), whichever is more. A grid a row or a column wide, whose lines are as long as
/// itself, holds most.
pub fn turns_bytes(r: &Raster, threads: usize) -> usize {
    let (w, h) = (r.width as usize, r.height as usize);
    let cells = w.saturating_mul(h);
    let threads = workers(r, threads);
    let reach: usize = box_radii(MAJOR_SIGMA).iter().sum();
    let lines = [(w, h), (h, w)]
        .into_iter()
        .map(|(len, count)| threads.clamp(1, count.max(1)).saturating_mul(len.saturating_add(2 * reach).saturating_mul(24)))
        .max()
        .unwrap_or(0);
    let work = cells.saturating_mul(12).max(cells.saturating_mul(8).saturating_add(lines));
    cells.saturating_mul(13).saturating_add(work)
}

/// The turn of the light on each cell of `band` (see [`byte_turn`]), row by row as the raster's
/// pixels are, for a sun at `azimuth` and the layer's `adapt` (0 to [`ADAPT_MAX`] degrees). Cells
/// that are no data or masked, and every cell when `adapt` is 0, have none. It holds what
/// [`turns_bytes`] counts (about 6 times a `Float32` band for most grids) and refuses past what
/// [`rustgis_data::memory::planned`] gives ([`Unlit::TurnsTooLarge`]). Lines are split over up to
/// `threads` threads, as many as their line buffers fit in the threads' scratch memory, each the
/// same as on one. It looks at `stop` and at the run's Cancel ([`rustgis_data::progress`]) between
/// lines on every thread: the worker threads hold the calling thread's probe, as with the
/// cast-shadow and texture grids.
pub fn turns(
    r: &Raster,
    band: usize,
    mask: &RasterMask,
    azimuth: f64,
    adapt: f64,
    threads: usize,
    stop: &AtomicBool,
) -> Result<Vec<u8>, Unlit> {
    let limit = rustgis_data::memory::planned(FLOOR, usize::MAX, 1);
    turns_within(r, band, mask, azimuth, adapt, threads, stop, limit)
}

#[expect(clippy::too_many_arguments, reason = "turns' settings, and the limit tests choose")]
fn turns_within(
    r: &Raster,
    band: usize,
    mask: &RasterMask,
    azimuth: f64,
    adapt: f64,
    threads: usize,
    stop: &AtomicBool,
    limit: usize,
) -> Result<Vec<u8>, Unlit> {
    let (w, h) = (r.width as usize, r.height as usize);
    let cells = w.checked_mul(h).ok_or(Unlit::NoMemory)?;
    let bytes = turns_bytes(r, threads);
    if bytes > limit {
        return Err(Unlit::TurnsTooLarge { bytes, limit });
    }
    // Held while it works, so a texture grid, a smoothing or another layer's turns planned at the
    // same time count it and don't plan for the same free memory (as `texture_light` holds its own).
    let _held = rustgis_data::memory::Holding::of(u64::try_from(bytes).unwrap_or(u64::MAX));
    let mut out = filled(cells, NO_TURN)?;
    let adapt = if adapt.is_finite() { adapt.clamp(0.0, ADAPT_MAX) } else { 0.0 };
    let Some(data) = r.bands.get(band).and_then(|b| b.data.get(..cells)).filter(|_| adapt > 0.0 && w > 0) else {
        return Ok(out);
    };
    let threads = workers(r, threads);
    let check = || if stop.load(Ordering::Relaxed) || rustgis_data::progress::check().is_err() { Err(Unlit::Stopped) } else { Ok(()) };
    check()?;
    // The heights, NaN where no data or masked.
    let mut heights = filled(cells, f32::NAN)?;
    for (z, v) in heights.iter_mut().zip(data) {
        if r.is_valid(*v) && !mask.hides(*v) {
            *z = *v;
        }
    }
    let valid = |z: f32| !z.is_nan();
    let general = gaussian(&heights, w, h, MAJOR_SIGMA, threads, &check)?;
    // Each cell's major axis as a doubled angle, weighted by its slope (see the module's notes),
    // NaN off the data.
    let (cx, cy) = r.cell_size_m();
    // The grid steps that lead east and north (see `Pass1::east_north` in the renderer).
    let east = if r.transform.pixel_width < 0.0 { -1.0 } else { 1.0 };
    let south = if r.transform.pixel_height > 0.0 { -1.0 } else { 1.0 };
    let (mut ax, mut ay) = (filled(cells, f32::NAN)?, filled(cells, f32::NAN)?);
    for (row, (xs, ys)) in ax.chunks_mut(w).zip(ay.chunks_mut(w)).enumerate() {
        check()?;
        for (col, (x, y)) in xs.iter_mut().zip(ys.iter_mut()).enumerate() {
            if !heights.get(row * w + col).copied().is_some_and(valid) {
                continue;
            }
            let g = |dc: i64, dr: i64| {
                let (c, rr) = (col as i64 + dc, row as i64 + dr);
                if c < 0 || rr < 0 || c >= w as i64 || rr >= h as i64 {
                    return None;
                }
                general.get(rr as usize * w + c as usize).copied().filter(|z| valid(*z)).map(f64::from)
            };
            let Some(mid) = g(0, 0) else { continue };
            let z = |dc, dr| g(dc, dr).unwrap_or(mid);
            let (a, b, c) = (z(-1, -1), z(0, -1), z(1, -1));
            let (d, f) = (z(-1, 0), z(1, 0));
            let (gg, hh, i) = (z(-1, 1), z(0, 1), z(1, 1));
            let dzdx = east * ((c + 2.0 * f + i) - (a + 2.0 * d + gg)) / (8.0 * cx.max(1e-9));
            let dzdy = south * ((gg + 2.0 * hh + i) - (a + 2.0 * b + c)) / (8.0 * cy.max(1e-9));
            // Downslope: east -dzdx, north dzdy (dzdy grows southward).
            let aspect = (-dzdx).atan2(dzdy).to_degrees();
            let weight = slope_weight(dzdx.hypot(dzdy).atan().to_degrees());
            let doubled = (2.0 * aspect).to_radians();
            (*x, *y) = ((weight * doubled.cos()) as f32, (weight * doubled.sin()) as f32);
        }
    }
    drop(general);
    // Each axis grid is let go as soon as its smoothing is made, so at most three of these grids are
    // held beside a smoothing's work (see `turns_bytes`).
    let sx = gaussian(&ax, w, h, TURN_SIGMA, threads, &check)?;
    drop(ax);
    let sy = gaussian(&ay, w, h, TURN_SIGMA, threads, &check)?;
    drop(ay);
    let (ax, ay) = (sx, sy);
    // Each cell's turn from its smoothed axis, the axis's length weighting it as the slope did.
    let mut raw = filled(cells, f32::NAN)?;
    for ((t, x), (y, z)) in raw.iter_mut().zip(&ax).zip(ay.iter().zip(&heights)) {
        if valid(*z) && valid(*x) && valid(*y) {
            let (x, y) = (f64::from(*x), f64::from(*y));
            let axis = y.atan2(x).to_degrees() / 2.0;
            *t = turn_weighted(azimuth, axis, x.hypot(y).min(1.0), adapt) as f32;
        }
    }
    drop((ax, ay, heights));
    let smooth = gaussian(&raw, w, h, TURN_SIGMA, threads, &check)?;
    for ((o, t), own) in out.iter_mut().zip(&smooth).zip(&raw) {
        if valid(*own) && valid(*t) {
            *o = turn_byte(f64::from(*t));
        }
    }
    Ok(out)
}

/// `n` copies of `v`, or [`Unlit::NoMemory`] when they can't be held.
fn filled<T: Clone>(n: usize, v: T) -> Result<Vec<T>, Unlit> {
    let mut out = Vec::new();
    out.try_reserve_exact(n).map_err(|_| Unlit::NoMemory)?;
    out.resize(n, v);
    Ok(out)
}

/// `grid` (`w` × `h`, NaN for no value) smoothed with a Gaussian of `sigma` cells: each cell with
/// a value the filter's weighted mean of the values around it, NaN where none is near.
fn gaussian(
    grid: &[f32],
    w: usize,
    h: usize,
    sigma: f64,
    threads: usize,
    check: &(dyn Fn() -> Result<(), Unlit> + Sync),
) -> Result<Vec<f32>, Unlit> {
    let radii = box_radii(sigma);
    let cells = w * h;
    // Sums and weights, each passed along the rows, turned, passed along the columns, turned back.
    let mut sums = filled(cells, 0.0f32)?;
    let mut weights = filled(cells, 0.0f32)?;
    for ((s, k), v) in sums.iter_mut().zip(weights.iter_mut()).zip(grid) {
        if !v.is_nan() {
            (*s, *k) = (*v, 1.0);
        }
    }
    for (line_len, lines) in [(w, h), (h, w)] {
        pass_lines(&mut sums, line_len, radii, threads, check)?;
        pass_lines(&mut weights, line_len, radii, threads, check)?;
        sums = transposed(&sums, line_len, lines, threads, check)?;
        weights = transposed(&weights, line_len, lines, threads, check)?;
    }
    // In place: a second grid here would be held past what the plan counts, and not fallibly.
    for (s, k) in sums.iter_mut().zip(&weights) {
        *s = if *k > 1e-6 { *s / k } else { f32::NAN };
    }
    Ok(sums)
}

/// Box passes of `radii` along each line of `len` cells of `grid`, the lines split over `threads`.
fn pass_lines(
    grid: &mut [f32],
    len: usize,
    radii: [usize; 3],
    threads: usize,
    check: &(dyn Fn() -> Result<(), Unlit> + Sync),
) -> Result<(), Unlit> {
    if len == 0 {
        return Ok(());
    }
    let lines = grid.len() / len;
    let per = lines.div_ceil(threads.clamp(1, lines.max(1))).max(1);
    crate::shadow::each_part(grid.chunks_mut(per * len).collect(), |part: &mut [f32]| {
        let (mut line, mut buf, mut tmp) = line_buffers(len, radii)?;
        for cells in part.chunks_mut(len) {
            check()?;
            line.clear();
            line.extend(cells.iter().map(|v| f64::from(*v)));
            box_passes(&mut line, radii, &mut buf, &mut tmp);
            for (c, v) in cells.iter_mut().zip(&line) {
                *c = *v as f32;
            }
        }
        Ok(())
    })
}

/// A thread's buffers for [`pass_lines`]: a line of `len` cells, and the two padded ones
/// [`box_passes`] works in, each held at the size it needs once, so none grows past
/// what [`turns_bytes`] plans (a growing vector may double). [`Unlit::NoMemory`] when one can't be
/// held.
fn line_buffers(len: usize, radii: [usize; 3]) -> Result<(Vec<f64>, Vec<f64>, Vec<f64>), Unlit> {
    let padded = len.saturating_add(radii.iter().sum::<usize>().saturating_mul(2));
    let held = |n: usize| {
        let mut v = Vec::new();
        v.try_reserve_exact(n).map_err(|_| Unlit::NoMemory)?;
        Ok(v)
    };
    Ok((held(len)?, held(padded)?, held(padded)?))
}

/// `grid` of `lines` lines of `len` cells, turned: `len` lines of `lines` cells. Each thread writes
/// its own run of the turned lines, reading the grid.
fn transposed(
    grid: &[f32],
    len: usize,
    lines: usize,
    threads: usize,
    check: &(dyn Fn() -> Result<(), Unlit> + Sync),
) -> Result<Vec<f32>, Unlit> {
    let mut out = filled(grid.len(), 0.0f32)?;
    if lines == 0 || len == 0 {
        return Ok(out);
    }
    let per = len.div_ceil(threads.clamp(1, len)).max(1);
    let parts: Vec<(usize, &mut [f32])> = out.chunks_mut(per * lines).enumerate().collect();
    crate::shadow::each_part(parts, |(k, part): (usize, &mut [f32])| {
        for (n, turned) in part.chunks_mut(lines).enumerate() {
            check()?;
            let col = k * per + n;
            for (row, v) in turned.iter_mut().enumerate() {
                *v = grid.get(row * len + col).copied().unwrap_or(0.0);
            }
        }
        Ok(())
    })?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform};

    /// A ridge striking 300° (15° off a 315° sun, nearly along it) across a `n` × `n` grid of 30 m
    /// cells, with gentle noise.
    fn ridge(name: &str, n: u32) -> Raster {
        let mut data = Vec::new();
        let mid = f64::from(n) / 2.0;
        for row in 0..n {
            for col in 0..n {
                let (c, r) = (f64::from(col) - mid, f64::from(row) - mid);
                // The distance across the ridge, in cells, toward its north-east flank (bearing 30°:
                // east 0.5, north 0.866, and rows run south).
                let d = (0.5 * c - 0.866 * r) / 12.0;
                let z = 300.0 * (-d * d).exp() + 3.0 * (c / 3.0).sin() * (r / 5.0).cos();
                data.push(z as f32);
            }
        }
        let gt = GeoTransform { origin_x: 0.0, origin_y: f64::from(n) * 30.0, pixel_width: 30.0, pixel_height: -30.0 };
        Raster::new(name, n, n, vec![data], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap()
    }

    #[test]
    fn a_turn_takes_the_nearer_face_by_at_most_adapt_weighted_by_slope() {
        // Lit along the ridge's flanks (aspect 90° off the light): the whole adapt, the same way on
        // both flanks, so one is lit and the other shaded.
        assert_eq!(turn(315.0, 45.0, 20.0, 30.0), 30.0);
        assert_eq!(turn(315.0, 225.0, 20.0, 30.0), 30.0);
        // A slope already lit face on, or from right behind, keeps the light.
        assert_eq!(turn(315.0, 315.0, 20.0, 30.0), 0.0);
        assert_eq!(turn(315.0, 135.0, 20.0, 30.0), 0.0);
        // A small offset is made up in full, and a turn either way follows the nearer face.
        assert_eq!(turn(315.0, 325.0, 20.0, 30.0), 10.0);
        assert_eq!(turn(315.0, 295.0, 20.0, 30.0), -20.0);
        assert_eq!(turn(315.0, 105.0, 20.0, 30.0), -30.0);
        // Gentle ground turns in proportion, flat ground not at all.
        assert_eq!(turn(315.0, 45.0, 5.0, 30.0), 15.0);
        assert_eq!(turn(315.0, 45.0, 0.0, 30.0), 0.0);
        assert_eq!(turn(315.0, 45.0, 20.0, 0.0), 0.0);
        assert_eq!(turn(f64::NAN, 45.0, 20.0, 30.0), 0.0);
        // Within a step, and never larger than the turn put in (so never past adapt).
        for t in [-45.0, -30.0, -0.2, 0.0, 12.5, 30.0, 45.0] {
            let back = byte_turn(turn_byte(t));
            assert!((back - t).abs() < ADAPT_MAX / 127.0 && back.abs() <= t.abs() + 1e-12, "{t} → {back}");
        }
        assert_eq!((turn_byte(0.0), turn_byte(99.0), turn_byte(-99.0), turn_byte(f64::NAN)), (NO_TURN, 255, 1, NO_TURN));
    }

    #[test]
    fn a_ridge_along_the_light_turns_it_the_same_way_on_both_flanks() {
        let n = 96usize;
        let dem = ridge("adapt-ridge", n as u32);
        let stop = AtomicBool::new(false);
        let mask = RasterMask::default();
        let none = turns(&dem, 0, &mask, 315.0, 0.0, 1, &stop).unwrap();
        assert!(none.iter().all(|b| *b == NO_TURN), "adapt 0: one light");
        let grid = turns(&dem, 0, &mask, 315.0, 30.0, 1, &stop).unwrap();
        let at = |c: usize, r: usize| byte_turn(grid[r * n + c]);
        // Ten cells either side of the crest, across its strike: (0.5, -0.866) in (col, row).
        let (a, b) = ((48 + 5, 48 - 9), (48 - 5, 48 + 9));
        let (ta, tb) = (at(a.0, a.1), at(b.0, b.1));
        assert!(
            ta > 8.0 && tb > 8.0 && (ta - tb).abs() < 3.0,
            "both flanks turn the light clockwise, toward lighting them across: {ta} {tb}"
        );
        assert!(grid.iter().all(|b| byte_turn(*b).abs() <= 30.0), "never past adapt");
        // The flanks' light differs more than under the sun's own azimuth.
        let z = |c: usize, r: usize| -> [f64; 9] { std::array::from_fn(|k| f64::from(r_value(&dem, c + k % 3 - 1, r + k / 3 - 1))) };
        let shade = |c: usize, rr: usize, az: f64| f64::from(crate::raster::hillshade(&z(c, rr), 30.0, 30.0, az, 45.0, 1.0));
        let before = (shade(a.0, a.1, 315.0) - shade(b.0, b.1, 315.0)).abs();
        let after = (shade(a.0, a.1, 315.0 + ta) - shade(b.0, b.1, 315.0 + tb)).abs();
        assert!(after > before, "{before} → {after}");
        // Lit across the ridge instead (from the south-west), it barely turns.
        let across = turns(&dem, 0, &mask, 210.0, 30.0, 1, &stop).unwrap();
        assert!(byte_turn(across[a.1 * n + a.0]).abs() < 5.0);
        // The same on any number of threads.
        assert_eq!(turns(&dem, 0, &mask, 315.0, 30.0, 4, &stop).unwrap(), grid);
        // Large enough for several threads (past `ONE_THREAD_BELOW`), the same bit for bit too.
        let large = ridge("adapt-large", 300);
        let one = turns(&large, 0, &mask, 315.0, 30.0, 1, &stop).unwrap();
        assert_eq!(turns(&large, 0, &mask, 315.0, 30.0, 4, &stop).unwrap(), one);
        assert_eq!(turns(&large, 0, &mask, 315.0, 30.0, 7, &stop).unwrap(), one);
    }

    /// The memory planned: 25 bytes a cell on an ordinary grid, and more for one a row wide, whose
    /// lines are as long as itself.
    #[test]
    fn the_plan_counts_the_grids_and_the_line_buffers() {
        let square = ridge("adapt-plan", 300);
        let cells = 300 * 300;
        assert_eq!(turns_bytes(&square, 1), 25 * cells);
        assert_eq!(turns_bytes(&square, 8), 25 * cells, "eight workers' lines fit in the smoothing's copy");
        let gt = GeoTransform { origin_x: 0.0, origin_y: 30.0, pixel_width: 30.0, pixel_height: -30.0 };
        let n = 100_000usize;
        let row =
            Raster::new("adapt-row", n as u32, 1, vec![vec![1.0; n]], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        assert!(turns_bytes(&row, 1) > 13 * n + 8 * n + 24 * n, "{}", turns_bytes(&row, 1));
        // A thread's buffers for that row's line are held once at their size, a smoothing leaves
        // them there (no growth to double them), and they fit in the 24 bytes a padded cell planned.
        let radii = box_radii(MAJOR_SIGMA);
        let padded = n + 2 * radii.iter().sum::<usize>();
        let (mut line, mut buf, mut tmp) = line_buffers(n, radii).unwrap();
        let held = (line.capacity(), buf.capacity(), tmp.capacity());
        line.extend((0..n).map(|i| (i % 97) as f64));
        box_passes(&mut line, radii, &mut buf, &mut tmp);
        assert_eq!((line.capacity(), buf.capacity(), tmp.capacity()), held);
        assert_eq!(held, (n, padded, padded));
        assert!(8 * (held.0 + held.1 + held.2) <= 24 * padded);
        // However many threads are asked for, no more than their line buffers fit in the threads'
        // scratch memory beyond the first's; a small grid stays on one.
        let budget = 1 + rustgis_data::memory::thread_scratch() / (24 * padded);
        assert_eq!(workers(&row, 1_000_000), budget.min(1_000_000));
        assert_eq!(workers(&row, 2), 2.min(budget));
        assert_eq!(workers(&square, 8), 8);
        assert_eq!(workers(&ridge("adapt-small", 40), 8), 1);
    }

    fn r_value(r: &Raster, c: usize, row: usize) -> f32 {
        r.value(0, c as i64, row as i64).unwrap_or(0.0)
    }

    #[test]
    fn no_data_masks_and_stops_are_kept_and_memory_is_planned() {
        let mut r = ridge("adapt-holes", 40);
        r.nodata = Some(-9999.0);
        if let Some(v) = r.bands[0].data.get_mut(5) {
            *v = -9999.0;
        }
        let stop = AtomicBool::new(false);
        let grid = turns(&r, 0, &RasterMask::default(), 315.0, 30.0, 2, &stop).unwrap();
        assert_eq!(grid[5], NO_TURN, "no data, no turn");
        let mask = RasterMask { min: Some(1e9), ..RasterMask::default() };
        assert!(turns(&r, 0, &mask, 315.0, 30.0, 1, &stop).unwrap().iter().all(|b| *b == NO_TURN), "all masked");
        assert!(turns(&r, 7, &RasterMask::default(), 315.0, 30.0, 1, &stop).unwrap().iter().all(|b| *b == NO_TURN), "no such band");
        stop.store(true, Ordering::Relaxed);
        assert_eq!(turns(&r, 0, &RasterMask::default(), 315.0, 30.0, 1, &stop), Err(Unlit::Stopped));
        let stop = AtomicBool::new(false);
        let bytes = turns_bytes(&r, 1);
        assert_eq!(
            turns_within(&r, 0, &RasterMask::default(), 315.0, 30.0, 1, &stop, bytes - 1),
            Err(Unlit::TurnsTooLarge { bytes, limit: bytes - 1 })
        );
        // The run's Cancel, through its probe, stops the work too (on one thread, where the probe
        // is installed).
        struct Cancelled;
        impl rustgis_data::progress::Probe for Cancelled {
            fn cancelled(&self) -> bool {
                true
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }
        let _probe = rustgis_data::progress::install(Some(std::sync::Arc::new(Cancelled)));
        let fresh = AtomicBool::new(false);
        assert!(matches!(turns(&r, 0, &RasterMask::default(), 315.0, 30.0, 1, &fresh), Err(Unlit::Stopped)));
        drop(_probe);
        // An adapt below one step (about a third of a degree) turns no cell, as the guide says.
        let small = turns(&r, 0, &RasterMask::default(), 315.0, 0.2, 1, &fresh).unwrap();
        assert!(small.iter().all(|b| *b == NO_TURN));
    }
}
