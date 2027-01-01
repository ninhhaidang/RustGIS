//! Shaded Relief's rock hachures (#5195): short strokes run downhill from seeds on a jittered
//! grid, on ground steeper than a slope, drawn as paths so a PDF or SVG keeps them as vectors.
//!
//! The seeds are a few millimetres apart on the page at any scale. They sit on a grid of the
//! map's own coordinates, so panning doesn't move the strokes; on a globe or a tilted view, whose
//! map coordinates aren't spaced evenly on the page, on a grid of the view's.

use std::sync::atomic::Ordering;

use rustgis_data::raster::{Raster, Reprojection};
use rustgis_geom::Coord;
use rustgis_map::raster::{RasterRenderer, RasterStyle, Resampling};
use tiny_skia::{LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};

use super::{Place, Smoothed, WaterCells, direct_of, full_turn_width, generalisation, sample, source};
use crate::View;
use crate::bands::Bands;
use crate::canvas::Canvas;
use crate::terrain::Water;

/// Most seeds a layer tries in one drawing: past it the grid is widened, and said.
pub(crate) const MAX_SEEDS: usize = 250_000;
/// Logical points to a millimetre of the page (a point is 1/96 inch, as in a symbol).
const PT_PER_MM: f64 = 96.0 / 25.4;
/// Most segments of a stroke.
const MAX_STEPS: usize = 24;

/// A layer's strokes, ready to draw, in the view's logical points.
pub(crate) struct Hachures {
    paths: Vec<Path>,
    width: f32,
    color: rustgis_map::Rgba,
    /// The spacing asked and the one drawn (mm), when the seeds were too many.
    pub(crate) widened: Option<(f64, f64)>,
}

impl Hachures {
    fn paint(&self) -> (Paint<'static>, Stroke) {
        let mut paint = Paint::default();
        let c = self.color;
        paint.set_color_rgba8(c.r(), c.g(), c.b(), c.a());
        paint.anti_alias = true;
        (paint, Stroke { width: self.width, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() })
    }

    /// Draws the strokes on `pm`, whose pixels are `ppp` to a point; kept as vectors by a
    /// recording. A large frame draws them in bands on several threads ([`crate::bands`]), as
    /// stroking them on one takes about a second when they fill it.
    pub(crate) fn draw(&self, pm: &mut Canvas, ppp: f32) {
        if crate::cancel::requested() {
            return;
        }
        let (paint, stroke) = self.paint();
        pm.begin_bands();
        for path in &self.paths {
            if crate::cancel::requested() {
                break;
            }
            pm.stroke_path(path, &paint, &stroke, Transform::from_scale(ppp, ppp), None);
        }
        pm.end_bands();
    }

    /// [`Hachures::draw`] on a picture of the layer's own.
    pub(crate) fn draw_pixels(&self, pm: &mut Pixmap, ppp: f32) {
        if crate::cancel::requested() {
            return;
        }
        let (paint, stroke) = self.paint();
        let ts = Transform::from_scale(ppp, ppp);
        let mut bands = crate::bands::applies(pm.width(), pm.height()).then(Bands::default);
        for path in &self.paths {
            if crate::cancel::requested() {
                return;
            }
            if let Some(b) = &mut bands
                && b.stroke(path, &paint, &stroke, ts)
            {
                if b.full() {
                    b.draw(pm);
                }
                continue;
            }
            // What waits goes first, to keep the order.
            if let Some(b) = &mut bands {
                b.draw(pm);
            }
            pm.stroke_path(path, &paint, &stroke, ts, None);
        }
        if let Some(mut b) = bands
            && !crate::cancel::requested()
        {
            b.draw(pm);
        }
    }

    /// The strokes' points, stroke by stroke (tests).
    #[cfg(test)]
    pub(crate) fn strokes(&self) -> Vec<Vec<(f32, f32)>> {
        use tiny_skia::PathSegment;
        let mut all: Vec<Vec<(f32, f32)>> = Vec::new();
        for path in &self.paths {
            for segment in path.segments() {
                match segment {
                    PathSegment::MoveTo(p) => all.push(vec![(p.x, p.y)]),
                    PathSegment::LineTo(p) => all.last_mut().into_iter().for_each(|s| s.push((p.x, p.y))),
                    _ => {}
                }
            }
        }
        all
    }
}

/// Two numbers in 0 to 1 for the grid's cell `(i, j)`, the same every time (SplitMix64).
fn jitter(i: i64, j: i64) -> (f64, f64) {
    let mix = |mut x: u64| {
        x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
        x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^ (x >> 31)
    };
    let a = mix(mix(i as u64) ^ j as u64);
    let unit = |v: u64| (v >> 11) as f64 / (1u64 << 53) as f64;
    (unit(a), unit(mix(a)))
}

/// The heights strokes follow: the raster's own, or the generalised relief's.
struct Ground<'a> {
    r: &'a Raster,
    style: &'a RasterStyle,
    band: usize,
    alpha_band: Option<usize>,
    alpha_max: f32,
    wrap: Option<i64>,
    smoothed: Option<Smoothed>,
    cell: (f64, f64),
}

impl Ground<'_> {
    /// Whether the relief leaves cell `(col, row)` transparent through its alpha band.
    fn transparent_cell(&self, col: i64, row: i64) -> bool {
        let Some(ab) = self.alpha_band else { return false };
        let col = self.wrap.map_or(col, |w| col.rem_euclid(w));
        let a = self.r.value(ab, col, row).map(|v| ((v / self.alpha_max).clamp(0.0, 1.0) * 255.0).round() as u8).unwrap_or(0);
        a == 0
    }

    /// Whether the relief leaves the cell at `(c, row)` transparent through its alpha band.
    fn transparent(&self, c: f64, row: f64) -> bool {
        self.transparent_cell(c.floor() as i64, row.floor() as i64)
    }

    /// The height at the raster position `(c, row)`, blended between cell centres.
    fn height(&self, c: f64, row: f64) -> Option<f64> {
        let Some(smoothed) = &self.smoothed else {
            let v = sample(self.r, &self.style.mask, self.band, c, row, Resampling::Bilinear, self.wrap);
            return v.is_finite().then_some(f64::from(v));
        };
        let at = |ci: i64, rj: i64| {
            super::value(self.r, &self.style.mask, self.band, ci, rj, self.wrap)?;
            smoothed.height((ci, rj), self.wrap)
        };
        let (x, y) = (c - 0.5, row - 0.5);
        let (i, j) = (x.floor(), y.floor());
        let (fx, fy) = (x - i, y - j);
        let (i, j) = (i as i64, j as i64);
        match (at(i, j), at(i + 1, j), at(i, j + 1), at(i + 1, j + 1)) {
            (Some(a), Some(b), Some(cc), Some(d)) => {
                let top = a + (b - a) * fx;
                let bottom = cc + (d - cc) * fx;
                Some(top + (bottom - top) * fy)
            }
            _ => at(c.floor() as i64, row.floor() as i64),
        }
    }

    /// The height at `(c, row)` and the gradient there per unit of ground along the columns and
    /// rows (Horn's method on the 3 × 3 window a cell apart, as the relief's slope).
    fn gradient(&self, c: f64, row: f64) -> Option<(f64, f64, f64)> {
        let centre = self.height(c, row)?;
        let at = |dc: f64, dr: f64| self.height(c + dc, row + dr).unwrap_or(centre);
        let [a, b, cc] = [at(-1.0, -1.0), at(0.0, -1.0), at(1.0, -1.0)];
        let [d, f] = [at(-1.0, 0.0), at(1.0, 0.0)];
        let [g, h, i] = [at(-1.0, 1.0), at(0.0, 1.0), at(1.0, 1.0)];
        let gx = ((cc + 2.0 * f + i) - (a + 2.0 * d + g)) / (8.0 * self.cell.0.max(1e-9));
        let gy = ((g + 2.0 * h + i) - (a + 2.0 * b + cc)) / (8.0 * self.cell.1.max(1e-9));
        Some((centre, gx, gy))
    }
}

/// The grid seeds sit on: its cells `[i0, i1] × [j0, j1]`, `step` to a side, in map units when
/// `world`, else in points.
struct Grid {
    step: f64,
    i: (i64, i64),
    j: (i64, i64),
    world: bool,
}

/// The strokes of a Shaded Relief's rock hachures over `view`; `Ok(None)` when it has none or
/// nothing of the raster is in view, `Err(())` when the row buffer cannot be allocated.
pub(crate) fn hachures(
    r: &Raster,
    style: &RasterStyle,
    view: &View,
    place: Place,
    water: Option<&Water>,
    threads: usize,
    max_seeds: usize,
) -> Result<Option<Hachures>, ()> {
    let RasterRenderer::ShadedRelief { band, rock, rock_hachures: Some(h), .. } = style.renderer else { return Ok(None) };
    let from = h.from_degrees(rock);
    let length = h.length * PT_PER_MM;
    let direct = direct_of(r, place);
    let direct = direct.as_ref();
    let k = view.pixels_per_point;
    let rot = style.rotation.rem_euclid(360.0);
    let rotated = if rot.abs() > 1e-6 && super::place_is_flat(&place) {
        let Some(((ax, ay), (bx, by))) = super::screen_bounds(r, view, place, direct) else { return Ok(None) };
        let (sin, cos) = (-rot.to_radians()).sin_cos();
        Some((((ax + bx) / 2.0, (ay + by) / 2.0), sin, cos))
    } else {
        None
    };
    let at = |sx: f64, sy: f64| match rotated {
        Some((centre, sin, cos)) => {
            let (ddx, ddy) = (sx - centre.0, sy - centre.1);
            source(r, view, place, direct, k, centre.0 + ddx * cos - ddy * sin, centre.1 + ddx * sin + ddy * cos)
        }
        None => source(r, view, place, direct, k, sx, sy),
    };
    let wrap = full_turn_width(r);
    let turn = r.crs.is_geographic().then(|| 360.0 / r.transform.pixel_width.abs());
    // The view's points the raster is under, with room for strokes that start just off it.
    let Some((lo, hi)) = region(r, view, place, direct, rotated, length) else { return Ok(None) };
    let Some((grid, factor)) = seed_grid(view, place, h.spacing * PT_PER_MM, lo, hi, max_seeds) else { return Ok(None) };

    // The cells the view reaches, for the water and the smoothed heights.
    const N: usize = 17;
    let reach: Vec<Option<(f64, f64)>> = (0..N * N)
        .map(|p| {
            let t = |n: usize, lo: f64, hi: f64| lo + (hi - lo) * n as f64 / (N - 1) as f64;
            at(t(p % N, lo.0, hi.0), t(p / N, lo.1, hi.1))
        })
        .collect();
    let ground = Ground {
        r,
        style,
        band,
        alpha_band: super::renderer_alpha(r, &style.renderer),
        alpha_max: rustgis_data::raster::alpha_max(&r.data_type),
        wrap,
        smoothed: generalisation(&style.renderer).map(|m| Smoothed::new(m, r, &style.mask, band, wrap, &reach, threads)),
        cell: r.cell_size_m(),
    };
    let water = water.map(|w| WaterCells::new(w, r, &reach));

    let inside = |c: f64, row: f64| c >= 0.0 && row >= 0.0 && c < f64::from(r.width) && row < f64::from(r.height);
    let steep = |c: f64, row: f64| {
        if ground.transparent(c, row) {
            return None;
        }
        let (height, gx, gy) = ground.gradient(c, row)?;
        let flat_water = water.as_ref().is_some_and(|w| w.level(r, (c as i64, row as i64)).is_some());
        (!flat_water && gx.hypot(gy) > 0.0 && gx.hypot(gy).atan().to_degrees() >= from).then_some((height, gx, gy))
    };
    let stroke = |i: i64, j: i64, pb: &mut PathBuilder| {
        let (u, v) = jitter(i, j);
        // Held a tenth of a cell from its sides, so no two seeds meet.
        let p = ((i as f64 + 0.1 + 0.8 * u) * grid.step, (j as f64 + 0.1 + 0.8 * v) * grid.step);
        let (mut sx, mut sy) = if grid.world { view.to_screen(Coord::new(p.0, p.1)) } else { p };
        if !(sx >= lo.0 && sx <= hi.0 && sy >= lo.1 && sy <= hi.1) {
            return;
        }
        let Some((c, row)) = at(sx, sy) else { return };
        let (mut c, mut row) = (r.wrap_col(c), row);
        if !inside(c, row) {
            return;
        }
        let Some((mut height, mut gx, mut gy)) = steep(c, row) else { return };
        // How the raster's columns and rows move for a point right and a point down here.
        let (Some(right), Some(down)) = (at(sx + 1.0, sy), at(sx, sy + 1.0)) else { return };
        // The short way round, where a point over crosses a world raster's seam.
        let across = |d: f64| turn.map_or(d, |t| d - t * (d / t).round());
        let (ax, ay) = (across(r.wrap_col(right.0) - c), right.1 - row);
        let (bx, by) = (across(r.wrap_col(down.0) - c), down.1 - row);
        let det = ax * by - bx * ay;
        if !(det.is_finite() && det.abs() > 1e-12) {
            return;
        }
        let steps = (length / 1.5).ceil().clamp(2.0, MAX_STEPS as f64) as usize;
        let each = length / steps as f64;
        let mut begun = false;
        for _ in 0..steps {
            // Downhill on the ground, then in the raster's cells, then on the page.
            let (dc, dr) = (-gx / ground.cell.0.max(1e-9), -gy / ground.cell.1.max(1e-9));
            let (dx, dy) = ((by * dc - bx * dr) / det, (ax * dr - ay * dc) / det);
            let span = dx.hypot(dy);
            if !(span.is_finite() && span > 0.0) {
                break;
            }
            let t = each / span;
            let (nsx, nsy) = (sx + dx * t, sy + dy * t);
            // On a globe or tilted view, screen and raster coordinates diverge: reproject the
            // candidate screen point so a stroke never steps off the globe or past the horizon.
            let (mut nc, nr) = if grid.world {
                (c + dc * t, row + dr * t)
            } else {
                let Some((rc, rr)) = at(nsx, nsy) else { break };
                (r.wrap_col(rc), rr)
            };
            if let Some(w) = wrap {
                let w = w as f64;
                nc = nc.rem_euclid(w);
                if nc >= w {
                    nc = 0.0;
                }
            }
            if !inside(nc, nr) {
                break;
            }
            // Walk every cell crossed by the segment (Amanatides-Woo grid DDA) so a stroke never
            // bridges a narrow no-data, masked, transparent, or water cell or corner.
            let dc_seg = across(nc - c);
            let dr_seg = nr - row;
            if segment_blocked(c, row, dc_seg, dr_seg, r, |ci, ri| {
                let wci = wrap.map_or(ci, |w| ci.rem_euclid(w));
                super::value(r, &style.mask, band, wci, ri, wrap).is_none()
                    || ground.transparent_cell(wci, ri)
                    || water.as_ref().is_some_and(|w| w.level(r, (wci, ri)).is_some())
            }) {
                break;
            }
            // Past a valley's floor, or under the slope strokes start from, it ends.
            let Some(next) = steep(nc, nr).filter(|n| n.0 < height) else { break };
            if !begun {
                pb.move_to(sx as f32, sy as f32);
                begun = true;
            }
            (c, row, sx, sy) = (nc, nr, nsx, nsy);
            (height, gx, gy) = next;
            pb.line_to(sx as f32, sy as f32);
        }
    };

    // A path for each row of the grid, so threads give the same strokes in the same order.
    let count = usize::try_from(grid.j.1 - grid.j.0 + 1).map_err(|_| ())?;
    let mut rows = allocate_rows(count)?;
    // The rows dealt out in turn, a hand to each thread, as `each_chunk` gives an item a thread
    // of its own.
    let mut hands: Vec<Vec<(&mut Option<Path>, i64)>> = (0..threads.clamp(1, count.max(1))).map(|_| Vec::new()).collect();
    let n = hands.len();
    for (k, row) in rows.iter_mut().zip(grid.j.0..).enumerate() {
        hands[k % n].push(row);
    }
    // The flag is this thread's: the others are handed it.
    let stop = crate::cancel::current();
    super::each_chunk(n, hands.into_iter(), |hand| {
        for (slot, j) in hand {
            if stop.as_ref().is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                return;
            }
            let mut pb = PathBuilder::new();
            for i in grid.i.0..=grid.i.1 {
                stroke(i, j, &mut pb);
            }
            *slot = pb.finish();
        }
    });
    Ok(Some(Hachures {
        paths: rows.into_iter().flatten().collect(),
        // Points, as a symbol's widths.
        width: h.width as f32,
        color: h.color,
        widened: (factor > 1.0).then_some((h.spacing, h.spacing * factor)),
    }))
}

/// Allocates the per-row stroke buffer, returning `Err(())` when memory runs short.
fn allocate_rows(count: usize) -> Result<Vec<Option<Path>>, ()> {
    let mut rows: Vec<Option<Path>> = Vec::new();
    rows.try_reserve_exact(count).map_err(|_| ())?;
    rows.resize_with(count, || None);
    Ok(rows)
}

/// Walks every grid cell crossed by the segment `(c, row) -> (c + dc, row + dr)` (Amanatides-Woo
/// grid DDA) and returns `true` if `is_blocked` rejects any cell entered.
fn segment_blocked(c: f64, row: f64, dc: f64, dr: f64, r: &Raster, mut is_blocked: impl FnMut(i64, i64) -> bool) -> bool {
    let (mut ci, mut ri) = (c.floor() as i64, row.floor() as i64);
    let (end_c, end_r) = ((c + dc).floor() as i64, (row + dr).floor() as i64);
    if (ci, ri) == (end_c, end_r) {
        return false;
    }
    let step_c = (end_c - ci).signum();
    let step_r = (end_r - ri).signum();
    let mut t_max_c = if step_c > 0 {
        ((ci + 1) as f64 - c) / dc
    } else if step_c < 0 {
        (ci as f64 - c) / dc
    } else {
        f64::INFINITY
    };
    let mut t_max_r = if step_r > 0 {
        ((ri + 1) as f64 - row) / dr
    } else if step_r < 0 {
        (ri as f64 - row) / dr
    } else {
        f64::INFINITY
    };
    let t_delta_c = if step_c != 0 { 1.0 / dc.abs() } else { f64::INFINITY };
    let t_delta_r = if step_r != 0 { 1.0 / dr.abs() } else { f64::INFINITY };
    let max_steps = (end_c - ci)
        .unsigned_abs()
        .saturating_add((end_r - ri).unsigned_abs())
        .min(u64::from(r.width).saturating_add(u64::from(r.height)).saturating_add(2)) as usize;
    for _ in 0..max_steps {
        if ci == end_c && ri == end_r {
            break;
        }
        if ci != end_c && (ri == end_r || t_max_c < t_max_r) {
            ci += step_c;
            t_max_c += t_delta_c;
        } else if ri != end_r && (ci == end_c || t_max_r < t_max_c) {
            ri += step_r;
            t_max_r += t_delta_r;
        } else {
            ci += step_c;
            ri += step_r;
            t_max_c += t_delta_c;
            t_max_r += t_delta_r;
        }
        if is_blocked(ci, ri) {
            return true;
        }
    }
    false
}

/// The box of the view's points (with `margin` round it) that the raster lies under.
fn region(
    r: &Raster,
    view: &View,
    place: Place,
    direct: Option<&Reprojection>,
    rotated: Option<((f64, f64), f64, f64)>,
    margin: f64,
) -> Option<((f64, f64), (f64, f64))> {
    let (mut lo, mut hi) = ((-margin, -margin), (view.width + margin, view.height + margin));
    // Tilted, the corners of the raster's box may lie past the horizon: the whole view.
    if view.camera.pitch == 0.0 {
        let (a, b) = super::screen_bounds(r, view, place, direct)?;
        // Turned, the two corners don't bound the other two.
        if view.camera.bearing == 0.0 {
            let (x0, x1, y0, y1) = match rotated {
                Some((centre, sin, cos)) => {
                    let (mut x0, mut x1, mut y0, mut y1) = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
                    for (cx, cy) in [(a.0, a.1), (b.0, a.1), (a.0, b.1), (b.0, b.1)] {
                        let (dx, dy) = (cx - centre.0, cy - centre.1);
                        let (rx, ry) = (centre.0 + dx * cos + dy * sin, centre.1 - dx * sin + dy * cos);
                        (x0, x1, y0, y1) = (x0.min(rx), x1.max(rx), y0.min(ry), y1.max(ry));
                    }
                    (x0, x1, y0, y1)
                }
                None => (a.0.min(b.0), a.0.max(b.0), a.1.min(b.1), a.1.max(b.1)),
            };
            lo = (lo.0.max(x0 - margin), lo.1.max(y0 - margin));
            hi = (hi.0.min(x1 + margin), hi.1.min(y1 + margin));
        }
    }
    (lo.0 < hi.0 && lo.1 < hi.1).then_some((lo, hi))
}

/// The grid of seeds `spacing` points apart over the box `lo` to `hi`, widened by a whole factor
/// when it would have more than `max_seeds` cells, and that factor.
fn seed_grid(view: &View, place: Place, spacing: f64, lo: (f64, f64), hi: (f64, f64), max_seeds: usize) -> Option<(Grid, f64)> {
    let world = matches!(place, Place::Flat(..)) && view.camera.pitch == 0.0 && view.camera.res > 0.0;
    let corners = [(lo.0, lo.1), (hi.0, lo.1), (lo.0, hi.1), (hi.0, hi.1)].map(|(x, y)| {
        if world {
            let m = view.camera.to_map(x, y, view.width, view.height);
            (m.x, m.y)
        } else {
            (x, y)
        }
    });
    let (mut min, mut max) = ((f64::INFINITY, f64::INFINITY), (f64::NEG_INFINITY, f64::NEG_INFINITY));
    for (x, y) in corners {
        min = (min.0.min(x), min.1.min(y));
        max = (max.0.max(x), max.1.max(y));
    }
    let base = if world { spacing * view.camera.res } else { spacing };
    if !(base.is_finite() && base > 0.0 && min.0.is_finite() && max.0.is_finite() && min.1.is_finite() && max.1.is_finite()) {
        return None;
    }
    let cells = |step: f64| {
        let n = |a: f64, b: f64| (b / step).floor() - (a / step).floor() + 1.0;
        n(min.0, max.0) * n(min.1, max.1)
    };
    let most = max_seeds.max(1) as f64;
    let mut factor = (cells(base) / most).sqrt().ceil().max(1.0);
    while cells(base * factor) > most && factor < 1e9 {
        factor += 1.0;
    }
    let step = base * factor;
    let span = |a: f64, b: f64| {
        let (a, b) = ((a / step).floor(), (b / step).floor());
        (a.abs() < 1e15 && b.abs() < 1e15).then_some((a as i64, b as i64))
    };
    Some((Grid { step, i: span(min.0, max.0)?, j: span(min.1, max.1)?, world }, factor))
}

#[cfg(test)]
mod tests {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform};
    use rustgis_map::projection::Flat;
    use rustgis_map::raster::{Rock, RockHachures};
    use rustgis_map::{Camera, RasterRenderer};

    use super::*;

    /// 200 × 200 cells of 10 m from (0, 0) to (2000, 2000), at `height(x)`.
    fn dem(height: impl Fn(f64) -> f64) -> Raster {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 2000.0, pixel_width: 10.0, pixel_height: -10.0 };
        let row: Vec<f32> = (0..200).map(|c| height(f64::from(c) * 10.0 + 5.0) as f32).collect();
        Raster::new("dem", 200, 200, vec![row.repeat(200)], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap()
    }

    fn plane(degrees: f64) -> Raster {
        dem(move |x| x * degrees.to_radians().tan())
    }

    fn style(r: &Raster, rock: Option<Rock>, hachures: Option<RockHachures>, metres: f64) -> RasterStyle {
        let mut style = RasterStyle::default_for(r);
        style.renderer = RasterRenderer::ShadedRelief {
            band: 0,
            ramp: None,
            azimuth: 315.0,
            altitude: 45.0,
            z_factor: 1.0,
            shadow: 0.0,
            sky: 0.0,
            texture: 0.0,
            fill: 0.0,
            rock,
            ambient: None,
            balanced: false,
            shadow_softness: None,
            aerial: 0.0,
            terrain_type: 0.0,
            flats: None,
            generalize: metres,
            sun_color: None,
            shadow_color: None,
            adapt: 0.0,
            z_adjust: None,
            tones: None,
            rock_hachures: hachures,
            stops: None,
        };
        style
    }

    /// 400 × 400 points centred on `(x, 1000)` at `res` metres to a point.
    fn view(x: f64, res: f64) -> View {
        let camera = Camera { center: Coord::new(x, 1000.0), res, bearing: 0.0, pitch: 0.0 };
        View { width: 400.0, height: 400.0, pixels_per_point: 1.0, camera, sky: false }
    }

    fn drawn(r: &Raster, style: &RasterStyle, view: &View, threads: usize, most: usize) -> Option<Hachures> {
        hachures(r, style, view, Place::Flat(&Flat::Mercator, "mercator"), None, threads, most).unwrap()
    }

    /// The strokes starting on the view.
    fn on_view(h: &Hachures) -> Vec<Vec<(f32, f32)>> {
        h.strokes().into_iter().filter(|s| s.first().is_some_and(|p| (0.0..400.0).contains(&p.0) && (0.0..400.0).contains(&p.1))).collect()
    }

    const TWO_MM: RockHachures = RockHachures { spacing: 2.0, ..RockHachures::DEFAULT };

    #[test]
    fn a_steep_plane_is_hachured_along_its_fall_line_as_densely_at_every_scale() {
        let r = plane(50.0);
        let style = style(&r, None, Some(TWO_MM), 0.0);
        // A seed to each square of 2 mm.
        let expected = (400.0 / (2.0 * PT_PER_MM)).powi(2);
        for res in [1.0, 3.0] {
            let strokes = on_view(&drawn(&r, &style, &view(1000.0, res), 1, MAX_SEEDS).unwrap());
            let n = strokes.len() as f64;
            assert!((n - expected).abs() < expected * 0.05, "{n} strokes, not {expected}, at {res}");
            for s in &strokes {
                let (a, b) = (s.first().unwrap(), s.last().unwrap());
                // It rises east, so a stroke runs west, 3 mm long.
                assert!((a.1 - b.1).abs() < 0.01 && b.0 < a.0, "{a:?} {b:?}");
                assert!((f64::from(a.0 - b.0) - 3.0 * PT_PER_MM).abs() < 0.1, "{}", a.0 - b.0);
            }
        }
    }

    #[test]
    fn strokes_start_from_the_slope_set_or_the_rocks() {
        let r = plane(20.0);
        let at = |from, rock| {
            let h = RockHachures { from, ..TWO_MM };
            drawn(&r, &style(&r, rock, Some(h), 0.0), &view(1000.0, 1.0), 1, MAX_SEEDS).map_or(0, |h| h.strokes().len())
        };
        let rock = |to| Some(Rock { from: 5.0, to, ..Rock::DEFAULT });
        assert_eq!(at(Some(35.0), None), 0);
        assert_eq!(at(None, None), 0, "40 without a rock");
        assert_eq!(at(Some(35.0), rock(10.0)), 0, "the key over the rock");
        assert!(at(None, rock(15.0)) > 0, "the rock's to");
        assert!(at(Some(15.0), None) > 0);
    }

    #[test]
    fn strokes_are_the_same_on_one_thread_or_several_and_stay_put_when_panned() {
        let r = dem(|x| 800.0 * (x / 200.0).sin());
        let style = style(&r, None, Some(TWO_MM), 0.0);
        let first = drawn(&r, &style, &view(1000.0, 1.0), 1, MAX_SEEDS).unwrap().strokes();
        assert!(!first.is_empty());
        assert_eq!(drawn(&r, &style, &view(1000.0, 1.0), 4, MAX_SEEDS).unwrap().strokes(), first);
        // Panned 50 m east, a stroke well inside both views lies 50 points to the west.
        let panned = drawn(&r, &style, &view(1050.0, 1.0), 1, MAX_SEEDS).unwrap().strokes();
        let inside: Vec<_> = first.iter().filter(|s| s.iter().all(|p| p.0 > 100.0 && p.0 < 300.0)).collect();
        assert!(!inside.is_empty());
        for s in inside {
            let (x, y) = s[0];
            assert!(panned.iter().any(|p| (p[0].0 - (x - 50.0)).abs() < 0.01 && (p[0].1 - y).abs() < 0.01), "{x} {y}");
        }
    }

    #[test]
    fn a_cancelled_frame_stops_tracing_on_every_thread() {
        let r = plane(50.0);
        let style = style(&r, None, Some(TWO_MM), 0.0);
        let ready = drawn(&r, &style, &view(1000.0, 1.0), 1, MAX_SEEDS).unwrap();
        assert!(!ready.strokes().is_empty());
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let _stop = crate::cancel::install(flag);
        for threads in [1, 4] {
            let h = drawn(&r, &style, &view(1000.0, 1.0), threads, MAX_SEEDS).unwrap();
            assert!(h.strokes().is_empty(), "on {threads} threads");
        }
        let mut canvas = Canvas::new(400, 400).unwrap();
        ready.draw(&mut canvas, 1.0);
        assert!(canvas.into_pixmap().data().iter().all(|&b| b == 0), "draw kept running when cancelled");
        let mut pm = Pixmap::new(400, 400).unwrap();
        ready.draw_pixels(&mut pm, 1.0);
        assert!(pm.data().iter().all(|&b| b == 0), "draw_pixels kept running when cancelled");
    }

    #[test]
    fn globe_strokes_stay_on_the_globe() {
        let gt = GeoTransform { origin_x: -180.0, origin_y: 90.0, pixel_width: 1.0, pixel_height: -1.0 };
        // Steep terrain rising west so strokes run east toward the globe's right limb.
        let row: Vec<f32> = (0..360).map(|c| (-2e7 * (f64::from(c) - 180.0).to_radians().sin()) as f32).collect();
        let r = Raster::new("world", 360, 180, vec![row.repeat(180)], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 30_000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 400.0, height: 400.0, pixels_per_point: 1.0, camera, sky: false };
        let globe = rustgis_map::Globe::new(&view.camera, view.width, view.height);
        let h = hachures(&r, &style(&r, None, Some(RockHachures::DEFAULT), 0.0), &view, Place::Globe(&globe), None, 1, MAX_SEEDS)
            .unwrap()
            .unwrap();
        let strokes = h.strokes();
        assert!(!strokes.is_empty());
        for p in strokes.iter().flatten() {
            assert!(globe.inverse(f64::from(p.0), f64::from(p.1)).is_some(), "stroke point left the globe: {p:?}");
        }
    }

    #[test]
    fn strokes_do_not_bridge_a_narrow_water_strip() {
        let r = plane(50.0);
        // 10 m wide water strip at x = 990..1000 (col 99), narrower than one 42 m step at res = 30.
        let strip = [(990.0, 0.0), (1000.0, 0.0), (1000.0, 2000.0), (990.0, 2000.0)].map(|(x, y)| Coord::new(x, y)).to_vec();
        let water = Water::levelled(r.clone(), vec![(vec![strip], 0.0)]);
        let h = hachures(
            &r,
            &style(&r, None, Some(RockHachures::DEFAULT), 0.0),
            &view(1000.0, 30.0),
            Place::Flat(&Flat::Mercator, "mercator"),
            Some(&water),
            1,
            MAX_SEEDS,
        )
        .unwrap()
        .unwrap();
        let strokes = h.strokes();
        assert!(!strokes.is_empty());
        // Screen x for map x = 995 (middle of col 99) is 200 - 5/30 = 199.83.
        assert!(
            strokes.iter().all(|s| !(s.first().unwrap().0 > 200.0 && s.last().unwrap().0 < 199.5)),
            "a stroke bridged the narrow water strip"
        );
    }

    #[test]
    fn strokes_do_not_bridge_a_narrow_no_data_strip() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 2000.0, pixel_width: 10.0, pixel_height: -10.0 };
        let tan50 = 50f64.to_radians().tan();
        // A 1-cell no-data strip at col 99 (x = 990..1000), narrower than one 42 m step at res = 30.
        let row: Vec<f32> = (0..200).map(|c| if c == 99 { -9999.0 } else { ((f64::from(c) * 10.0 + 5.0) * tan50) as f32 }).collect();
        let r =
            Raster::new("dem", 200, 200, vec![row.repeat(200)], gt, Crs::WebMercator, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
        let strokes = drawn(&r, &style(&r, None, Some(RockHachures::DEFAULT), 0.0), &view(1000.0, 30.0), 1, MAX_SEEDS).unwrap().strokes();
        assert!(!strokes.is_empty());
        assert!(
            strokes.iter().all(|s| !(s.first().unwrap().0 > 200.0 && s.last().unwrap().0 < 199.5)),
            "a stroke bridged the narrow no-data strip"
        );
    }

    #[test]
    fn dda_walk_catches_diagonal_corner_and_long_step_gaps() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 4000.0, pixel_width: 10.0, pixel_height: -10.0 };
        let r = Raster::new("dem", 400, 400, vec![vec![0.0; 400 * 400]], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        // Diagonal step from (10.9, 10.4) to (11.1, 11.4) enters corner cell (11, 10) for t in [0.5, 0.6).
        assert!(segment_blocked(10.9, 10.4, 0.2, 1.0, &r, |ci, ri| (ci, ri) == (11, 10)));
        assert!(!segment_blocked(10.9, 10.4, 0.2, 1.0, &r, |ci, ri| (ci, ri) == (10, 11)));
        // Long step spanning 350 cells (past the old 256 cap) catches a 1-cell column at col 200.
        assert!(segment_blocked(10.5, 10.5, 350.0, 0.0, &r, |ci, _| ci == 200));
        assert!(!segment_blocked(10.5, 10.5, 350.0, 0.0, &r, |ci, _| ci == 380));
    }

    #[test]
    fn row_allocation_failure_is_distinct_and_reported_as_dropped() {
        assert!(allocate_rows(usize::MAX).is_err());
        let _ = crate::approximations::take();
        crate::approximations::hachures_out_of_memory("dem");
        let notes = crate::approximations::take();
        assert!(
            notes.iter().any(|n| n.loss == Some(rustgis_data::loss::LossCode::DroppedRockHachures) && n.text.contains("memory")),
            "{notes:?}"
        );
    }

    #[test]
    fn strokes_start_beside_and_cross_a_world_rasters_seam() {
        // A degree to a cell, steep and rising east across 180°.
        let gt = GeoTransform { origin_x: -180.0, origin_y: 90.0, pixel_width: 1.0, pixel_height: -1.0 };
        let row: Vec<f32> = (0..360).map(|c| (-1e7 * (f64::from(c) - 179.5).to_radians().sin()) as f32).collect();
        let r = Raster::new("world", 360, 180, vec![row.repeat(180)], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let camera = Camera { center: Coord::new(20_037_508.342_789_244, 0.0), res: 1000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 400.0, height: 400.0, pixels_per_point: 1.0, camera, sky: false };
        let h = drawn(&r, &style(&r, None, Some(TWO_MM), 0.0), &view, 1, MAX_SEEDS).unwrap();
        // The seam is at x = 200: seeds within a point of it look a point right across it,
        // and strokes starting just east of it cross to the west side without stopping at col 0.
        assert!(h.strokes().iter().any(|s| s[0].0 >= 199.0 && s[0].0 < 200.0 && s[1].0 < s[0].0), "none beside the seam");
        assert!(h.strokes().iter().any(|s| s.first().unwrap().0 > 200.0 && s.last().unwrap().0 < 200.0), "no stroke crossed the seam");
    }

    #[test]
    fn transparent_alpha_cells_get_no_strokes() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 2000.0, pixel_width: 10.0, pixel_height: -10.0 };
        let tan50 = 50f64.to_radians().tan();
        let hrow: Vec<f32> = (0..200).map(|c| ((f64::from(c) * 10.0 + 5.0) * tan50) as f32).collect();
        // Transparent west of x = 1000 (col < 100), opaque east of it; strokes run downhill west.
        let arow: Vec<f32> = (0..200).map(|c| if c < 100 { 0.0 } else { 1.0 }).collect();
        let r = Raster::new(
            "ga",
            200,
            200,
            vec![hrow.repeat(200), arow.repeat(200)],
            gt,
            Crs::WebMercator,
            None,
            ColorHint::GrayAlpha,
            "Float32",
        )
        .unwrap();
        let h = RockHachures { length: 20.0, spacing: 4.0, ..RockHachures::DEFAULT };
        let strokes = drawn(&r, &style(&r, None, Some(h), 0.0), &view(1000.0, 1.0), 1, MAX_SEEDS).unwrap().strokes();
        assert!(!strokes.is_empty());
        assert!(strokes.iter().flatten().all(|p| p.0 >= 199.0), "stroke entered transparent area");
    }

    #[test]
    fn generalised_relief_draws_no_strokes_in_no_data_strip() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 2000.0, pixel_width: 10.0, pixel_height: -10.0 };
        let tan50 = 50f64.to_radians().tan();
        // A 4-cell no-data gap at cols 98..102 (x = 980..1020, screen x = 180..220).
        let row: Vec<f32> =
            (0..200).map(|c| if (98..102).contains(&c) { -9999.0 } else { ((f64::from(c) * 10.0 + 5.0) * tan50) as f32 }).collect();
        let r =
            Raster::new("dem", 200, 200, vec![row.repeat(200)], gt, Crs::WebMercator, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
        let strokes = drawn(&r, &style(&r, None, Some(TWO_MM), 40.0), &view(1000.0, 1.0), 1, MAX_SEEDS).unwrap().strokes();
        assert!(!strokes.is_empty());
        assert!(strokes.iter().flatten().all(|p| !(185.0..=215.0).contains(&p.0)), "stroke fell inside the no-data strip");
    }

    #[test]
    fn rotated_nonsquare_relief_turns_strokes_and_bounds() {
        // 200 × 60 cells (2000 m wide, 600 m tall), rising east; rotated 90° clockwise it becomes
        // 600 m wide and 2000 m tall, rising south, so downhill strokes run north (decreasing y).
        let gt = GeoTransform { origin_x: 0.0, origin_y: 600.0, pixel_width: 10.0, pixel_height: -10.0 };
        let tan50 = 50f64.to_radians().tan();
        let row: Vec<f32> = (0..200).map(|c| ((f64::from(c) * 10.0 + 5.0) * tan50) as f32).collect();
        let r = Raster::new("rect", 200, 60, vec![row.repeat(60)], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let mut s = style(&r, None, Some(TWO_MM), 0.0);
        s.rotation = 90.0;
        let camera = Camera { center: Coord::new(1000.0, 300.0), res: 6.0, bearing: 0.0, pitch: 0.0 };
        let v = View { width: 400.0, height: 400.0, pixels_per_point: 1.0, camera, sky: false };
        let strokes = on_view(&drawn(&r, &s, &v, 1, MAX_SEEDS).unwrap());
        assert!(!strokes.is_empty());
        // Strokes run north (b.1 < a.1), vertical away from the 1-cell border, and reach outside
        // the unrotated 100-pt height (150..250).
        let mut interior = 0;
        for st in &strokes {
            let (a, b) = (st.first().unwrap(), st.last().unwrap());
            assert!(b.1 < a.1, "{a:?} {b:?}");
            if (165.0..235.0).contains(&a.0) && (60.0..340.0).contains(&a.1) {
                assert!((a.0 - b.0).abs() < 0.05, "{a:?} {b:?}");
                interior += 1;
            }
        }
        assert!(interior > 0);
        assert!(strokes.iter().any(|st| st[0].1 < 120.0) && strokes.iter().any(|st| st[0].1 > 280.0), "bounds not rotated");
    }

    /// Drawn in bands, a large frame's strokes look as drawn in one go: a hairline's coverage may
    /// differ only where a band cuts it.
    #[test]
    fn strokes_drawn_in_bands_look_as_drawn_at_once() {
        let r = plane(50.0);
        let style = style(&r, None, Some(RockHachures::DEFAULT), 0.0);
        let camera = Camera { center: Coord::new(1000.0, 1000.0), res: 1.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 1100.0, height: 1000.0, pixels_per_point: 1.0, camera, sky: false };
        let h = drawn(&r, &style, &view, 1, MAX_SEEDS).unwrap();
        assert!(crate::bands::applies(1100, 1000));
        let (paint, stroke) = h.paint();
        let mut at_once = Pixmap::new(1100, 1000).unwrap();
        for path in &h.paths {
            at_once.stroke_path(path, &paint, &stroke, Transform::identity(), None);
        }
        let mut in_bands = Pixmap::new(1100, 1000).unwrap();
        h.draw_pixels(&mut in_bands, 1.0);
        let mut canvas = Canvas::new(1100, 1000).unwrap();
        h.draw(&mut canvas, 1.0);
        assert!(canvas.into_pixmap().data() == in_bands.data(), "both routes alike");
        let drawn = at_once.data().as_chunks::<4>().0.iter().filter(|p| p[3] > 0).count();
        let differ = at_once.data().as_chunks::<4>().0.iter().zip(in_bands.data().as_chunks::<4>().0).filter(|(a, b)| a != b).count();
        assert!(drawn > 10_000 && differ < drawn / 100, "{differ} of {drawn}");
    }

    #[test]
    fn a_stroke_ends_where_the_ground_turns_gentle() {
        // Steep west of x = 1000, flat east of it.
        let r = dem(|x| if x < 1000.0 { (x - 1000.0) * 60f64.to_radians().tan() } else { 0.0 });
        let h = RockHachures { length: 40.0, spacing: 4.0, ..RockHachures::DEFAULT };
        // Downhill is west: strokes never start on the flat, and run to their length.
        let strokes = drawn(&r, &style(&r, None, Some(h), 0.0), &view(1000.0, 1.0), 1, MAX_SEEDS).unwrap().strokes();
        assert!(!strokes.is_empty() && strokes.iter().all(|s| s[0].0 <= 202.0), "none from the flat");
        // Rising to the west instead, they run east and stop at the foot.
        let r = dem(|x| if x < 1000.0 { (1000.0 - x) * 60f64.to_radians().tan() } else { 0.0 });
        let strokes = drawn(&r, &style(&r, None, Some(h), 0.0), &view(1000.0, 1.0), 1, MAX_SEEDS).unwrap().strokes();
        assert!(!strokes.is_empty() && strokes.iter().flatten().all(|p| p.0 <= 212.0), "none past the foot");
    }

    #[test]
    fn a_generalised_relief_draws_no_strokes_on_small_breaks() {
        // A step 30 m high in one cell, at x = 1000.
        let r = dem(|x| if x < 1000.0 { 0.0 } else { 30.0 });
        let count = |metres| {
            let style = style(&r, None, Some(TWO_MM), metres);
            drawn(&r, &style, &view(1000.0, 1.0), 1, MAX_SEEDS).map_or(0, |h| h.strokes().len())
        };
        assert!(count(0.0) > 0);
        assert_eq!(count(100.0), 0);
    }

    #[test]
    fn a_view_with_too_many_seeds_widens_the_grid_and_says_by_how_much() {
        let r = plane(50.0);
        let style = style(&r, None, Some(TWO_MM), 0.0);
        let h = drawn(&r, &style, &view(1000.0, 1.0), 1, 300).unwrap();
        let (asked, got) = h.widened.unwrap();
        assert!(asked == 2.0 && got > asked, "{asked} {got}");
        assert!(h.strokes().len() <= 300);
        let _ = crate::approximations::take();
        crate::approximations::hachures_widened("dem", 1.2, 1.2 * 3.0);
        let said = crate::approximations::take();
        assert!(
            said.iter().any(|n| n.text.contains("seeded 3.6 mm apart, not 1.2 mm")),
            "{:?}",
            said.iter().map(|n| &n.text).collect::<Vec<_>>()
        );
        assert!(drawn(&r, &style, &view(1000.0, 1.0), 1, MAX_SEEDS).unwrap().widened.is_none());
    }

    #[test]
    fn nothing_is_drawn_without_hachures_or_off_the_raster() {
        let r = plane(50.0);
        assert!(drawn(&r, &style(&r, None, None, 0.0), &view(1000.0, 1.0), 1, MAX_SEEDS).is_none());
        assert!(drawn(&r, &style(&r, None, Some(TWO_MM), 0.0), &view(90_000.0, 1.0), 1, MAX_SEEDS).is_none());
    }
}
