//! Areas reached along a network: the polygons within a cost of lines whose ends' costs are known,
//! drawn on a grid. Service areas and isochrones are made so.
//!
//! A place off the lines is reached from the nearest of them, at a given cost a metre and only
//! within a given distance, so blocks fill in and the open country between two roads doesn't.

use rustgis_geom::{Coord, Extent};

use rustgis_data::{DataError, Result};

/// The fewest cells a surface plans for (the browser's limit and the desktop floor).
const CELLS_FLOOR: usize = 4_000_000;
/// The most cells a surface plans for, however much memory the computer has.
const CELLS_CEILING: usize = 64_000_000;
/// Estimated peak bytes per cell across the `f32` distance grid, marching-squares contour map,
/// start-key list, and traced ring coordinates.
pub(crate) const CELL_BYTES: u64 = 24;
/// Metres in a degree of latitude, about: cells are square on the ground to a fraction of a percent.
const DEGREE_M: f64 = 111_195.0;

/// Maximum surface cells allowed under [`rustgis_data::memory::planned`].
pub(crate) fn max_surface_cells() -> usize {
    if cfg!(target_arch = "wasm32") || rustgis_data::memory::on_phone() {
        return CELLS_FLOOR;
    }
    rustgis_data::memory::planned(CELLS_FLOOR, CELLS_CEILING, CELL_BYTES)
}

/// Lines and the cost of reaching their ends, and the grid their surroundings are drawn on.
#[derive(Clone, Debug)]
pub struct Surface {
    x0: f64,
    y0: f64,
    /// Degrees between nodes.
    dx: f64,
    dy: f64,
    /// Metres between nodes.
    cell_m: f64,
    /// Whether `cell_m` was raised above what was asked for to stay within the cell budget.
    coarsened: bool,
    columns: usize,
    rows: usize,
    /// Straight pieces of line, and the cost at each end.
    pieces: Vec<(Coord, f64, Coord, f64)>,
    /// The cost of a metre off the lines, and how far from them it goes.
    per_metre: f64,
    reach_m: f64,
}

impl Surface {
    /// A surface over `area`, its nodes `cell_m` metres apart (more where that would be too many),
    /// for places up to `reach_m` metres from a line, at `per_metre` the metre.
    pub fn new(area: Extent, cell_m: f64, per_metre: f64, reach_m: f64) -> Result<Surface> {
        Self::new_with_max_cells(area, cell_m, per_metre, reach_m, max_surface_cells())
    }

    pub(crate) fn new_with_max_cells(area: Extent, cell_m: f64, per_metre: f64, reach_m: f64, max_cells: usize) -> Result<Surface> {
        let numbers = [area.min_x, area.min_y, area.max_x, area.max_y, cell_m, per_metre, reach_m];
        if numbers.iter().any(|v| !v.is_finite())
            || cell_m <= 0.0
            || per_metre < 0.0
            || reach_m < 0.0
            || area.min_x > area.max_x
            || area.min_y > area.max_y
            || max_cells == 0
        {
            return Err(DataError::Format("the area reached has no usable extent".into()));
        }
        let widest = area.min_y.abs().max(area.max_y.abs()).min(89.0).to_radians().cos();
        let middle = ((area.min_y + area.max_y) / 2.0).clamp(-89.0, 89.0).to_radians().cos();
        let mut cell_m = cell_m;
        let mut coarsened = false;
        loop {
            if !cell_m.is_finite() {
                return Err(DataError::Format("the area reached is too large for a grid".into()));
            }
            // Room around the lines for what lies off them, and an empty edge that closes every ring.
            let around = reach_m + 3.0 * cell_m;
            let (dx, dy) = (cell_m / (DEGREE_M * middle), cell_m / DEGREE_M);
            let (margin_x, margin_y) = (around / (DEGREE_M * widest), around / DEGREE_M);
            let columns = ((area.width() + 2.0 * margin_x) / dx).ceil() + 2.0;
            let rows = ((area.height() + 2.0 * margin_y) / dy).ceil() + 2.0;
            if columns * rows <= max_cells as f64 {
                let (columns, rows) = (columns as usize, rows as usize);
                let (x0, y0) = (area.min_x - margin_x, area.min_y - margin_y);
                return Ok(Surface { x0, y0, dx, dy, cell_m, coarsened, columns, rows, pieces: Vec::new(), per_metre, reach_m });
            }
            cell_m *= 1.25;
            coarsened = true;
        }
    }

    /// Metres between nodes.
    pub fn cell_m(&self) -> f64 {
        self.cell_m
    }

    /// Report the resolution actually used when the requested grid did not fit.
    pub(crate) fn grid_loss(&self, tool: &str, requested_cell_m: f64) -> Option<rustgis_data::loss::LossMessage> {
        self.coarsened().then(|| rustgis_data::loss::LossMessage {
            code: rustgis_data::loss::LossCode::ApproximatedAreaGrid,
            text: format!(
                "{tool}: polygon grid spacing was coarsened from {requested_cell_m:.1} m to {:.1} m to stay within memory",
                self.cell_m()
            ),
        })
    }

    /// Whether the grid spacing had to be coarsened to stay within the cell budget.
    pub fn coarsened(&self) -> bool {
        self.coarsened
    }

    pub fn size(&self) -> (usize, usize) {
        (self.columns, self.rows)
    }

    /// Adds a straight piece of a line, reached at `from` and `to` at its ends. Between them the cost
    /// runs evenly.
    pub fn line(&mut self, a: Coord, from: f64, b: Coord, to: f64) {
        if from.is_finite() && to.is_finite() && a.is_finite() && b.is_finite() {
            self.pieces.push((a, from, b, to));
        }
    }

    /// Transfers ownership of pre-collected line pieces into the surface without duplicating the
    /// buffer, keeping only pieces with finite coordinates and costs.
    pub(crate) fn set_lines(&mut self, mut pieces: Vec<(Coord, f64, Coord, f64)>) {
        pieces.retain(|&(a, from, b, to)| from.is_finite() && to.is_finite() && a.is_finite() && b.is_finite());
        self.pieces = pieces;
    }

    /// How far, in metres, each node lies outside the area whose cost is at most `limit` (below zero
    /// inside it), as far as a cell beyond its edge; infinite further out.
    fn outside(&self, limit: f64) -> Result<Vec<f32>> {
        let mut out = vec![f32::INFINITY; self.columns * self.rows];
        let at = |c: Coord| ((c.x - self.x0) / self.dx, (c.y - self.y0) / self.dy);
        // In cells: beyond this nothing is inside, nor next to a node that is.
        let far = self.reach_m / self.cell_m + 1.5;
        let mut pace = crate::control::Pace::default();
        for (n, &(a, from, b, to)) in self.pieces.iter().enumerate() {
            if n.is_multiple_of(1024) {
                crate::control::check()?;
            }
            // Only the part of the piece within the limit counts.
            let share = |cost: f64| if to == from { 0.0 } else { ((cost - from) / (to - from)).clamp(0.0, 1.0) };
            let (t0, t1) = match (from <= limit, to <= limit) {
                (true, true) => (0.0, 1.0),
                (true, false) => (0.0, share(limit)),
                (false, true) => (share(limit), 1.0),
                (false, false) => continue,
            };
            let ((ax, ay), (bx, by)) = (at(a), at(b));
            let (px, py) = (ax + t0 * (bx - ax), ay + t0 * (by - ay));
            let (vx, vy) = ((t1 - t0) * (bx - ax), (t1 - t0) * (by - ay));
            let long2 = vx * vx + vy * vy;
            let column = |x: f64| x.clamp(0.0, (self.columns - 1) as f64) as usize;
            let row = |y: f64| y.clamp(0.0, (self.rows - 1) as f64) as usize;
            let j_lo = row((py.min(py + vy) - far).floor());
            let j_hi = row((py.max(py + vy) + far).ceil());
            let (x_lo_all, x_hi_all) = (px.min(px + vx), px.max(px + vx));
            for j in j_lo..=j_hi {
                // Restrict each scanline to columns within `far` of the segment's y-overlap band.
                let (x_min, x_max) = if vy.abs() <= 1e-12 {
                    (x_lo_all - far, x_hi_all + far)
                } else {
                    let y = j as f64;
                    let ta = (y - far - py) / vy;
                    let tb = (y + far - py) / vy;
                    let s0 = ta.min(tb).clamp(0.0, 1.0);
                    let s1 = ta.max(tb).clamp(0.0, 1.0);
                    let (xa, xb) = (px + s0 * vx, px + s1 * vx);
                    (xa.min(xb) - far, xa.max(xb) + far)
                };
                let i_lo = column(x_min.floor());
                let i_hi = column(x_max.ceil());
                if pace.stop(1024) {
                    return Err(crate::control::Cancelled.into());
                }
                for i in i_lo..=i_hi {
                    if (i - i_lo).is_multiple_of(4096) && pace.stop(65_536) {
                        return Err(crate::control::Cancelled.into());
                    }
                    let (x, y) = (i as f64 - px, j as f64 - py);
                    let t = if long2 > 0.0 { ((x * vx + y * vy) / long2).clamp(0.0, 1.0) } else { 0.0 };
                    let off = (x - t * vx).hypot(y - t * vy) * self.cell_m;
                    let mut v = off - self.reach_m;
                    if self.per_metre > 0.0 {
                        let cost = from + (t0 + t * (t1 - t0)) * (to - from);
                        v = v.max(off - (limit - cost) / self.per_metre);
                    }
                    if let Some(o) = out.get_mut(j * self.columns + i) {
                        *o = o.min(v as f32);
                    }
                }
            }
        }
        Ok(out)
    }

    /// The area whose cost is at most `limit`: polygons, each its outer ring and then its holes, by
    /// marching squares.
    pub fn within(&self, limit: f64) -> Result<Vec<Vec<Vec<Coord>>>> {
        let outside = self.outside(limit)?;
        // Each ring crosses the grid's edges, which are numbered: two to a node, right and up.
        let mut next: std::collections::HashMap<usize, usize, foldhash::fast::FixedState> = Default::default();
        let value = |i: usize, j: usize| outside.get(j * self.columns + i).map_or(f64::INFINITY, |v| f64::from(*v));
        let inside = |i: usize, j: usize| value(i, j) <= 0.0;
        let mut scan_pace = crate::control::Pace::default();
        for j in 0..self.rows.saturating_sub(1) {
            if j.is_multiple_of(64) || scan_pace.stop(self.columns.saturating_mul(16).max(1)) {
                crate::control::check()?;
            }
            for i in 0..self.columns.saturating_sub(1) {
                if i.is_multiple_of(65_536) && scan_pace.stop(65_536) {
                    return Err(crate::control::Cancelled.into());
                }
                let corners = [inside(i, j), inside(i + 1, j), inside(i + 1, j + 1), inside(i, j + 1)];
                let case = corners.iter().enumerate().fold(0, |c, (k, on)| c | usize::from(*on) << k);
                if case == 0 || case == 15 {
                    continue;
                }
                let node = |i: usize, j: usize| j * self.columns + i;
                // South, east, north and west sides of the cell.
                let side = [2 * node(i, j), 2 * node(i + 1, j) + 1, 2 * node(i, j + 1), 2 * node(i, j) + 1];
                // From one side to another with the area on the left.
                let turns: &[(usize, usize)] = match case {
                    1 => &[(0, 3)],
                    2 => &[(1, 0)],
                    3 => &[(1, 3)],
                    4 => &[(2, 1)],
                    5 => &[(0, 1), (2, 3)],
                    6 => &[(2, 0)],
                    7 => &[(2, 3)],
                    8 => &[(3, 2)],
                    9 => &[(0, 2)],
                    10 => &[(1, 2), (3, 0)],
                    11 => &[(1, 2)],
                    12 => &[(3, 1)],
                    13 => &[(0, 1)],
                    14 => &[(3, 0)],
                    _ => &[],
                };
                for &(a, b) in turns {
                    if let (Some(&a), Some(&b)) = (side.get(a), side.get(b)) {
                        next.insert(a, b);
                    }
                }
            }
        }
        // Where the area's edge crosses a side: where the distance from it is nothing.
        let place = |side: usize| {
            let (node, up) = (side / 2, side % 2 == 1);
            let (i, j) = (node % self.columns, node / self.columns);
            let (a, b) = (value(i, j), if up { value(i, j + 1) } else { value(i + 1, j) });
            let t = if a.is_finite() && b.is_finite() && a != b { (a / (a - b)).clamp(0.01, 0.99) } else { 0.5 };
            let (x, y) = if up { (i as f64, j as f64 + t) } else { (i as f64 + t, j as f64) };
            Coord::new(self.x0 + x * self.dx, self.y0 + y * self.dy)
        };
        let mut starts: Vec<usize> = next.keys().copied().collect();
        starts.sort_unstable();
        let (mut outer, mut holes) = (Vec::new(), Vec::new());
        let mut trace_pace = crate::control::Pace::default();
        for start in starts {
            if trace_pace.stop(1024) {
                return Err(crate::control::Cancelled.into());
            }
            let mut ring = Vec::new();
            let mut at = start;
            while let Some(to) = next.remove(&at) {
                if trace_pace.stop(1024) {
                    return Err(crate::control::Cancelled.into());
                }
                ring.push(place(at));
                at = to;
            }
            if ring.len() < 3 {
                continue;
            }
            if let Some(&first) = ring.first() {
                ring.push(first);
            }
            if signed_area(&ring) > 0.0 { outer.push(vec![ring]) } else { holes.push(ring) }
        }
        drop(next);
        drop(outside);
        // Each hole belongs to the smallest outer ring around it. Sort outer boxes by `min_x` with
        // a running prefix `max_x` so disjoint rings are skipped in O(log n) instead of O(n).
        if !holes.is_empty() && !outer.is_empty() {
            let mut boxes: Vec<(Extent, f64, usize)> =
                outer.iter().enumerate().filter_map(|(k, p)| p.first().map(|r| (extent(r), signed_area(r), k))).collect();
            boxes.sort_by(|a, b| a.0.min_x.total_cmp(&b.0.min_x));
            let mut prefix_max_x = Vec::with_capacity(boxes.len());
            let mut max_x = f64::NEG_INFINITY;
            for (e, _, _) in &boxes {
                max_x = max_x.max(e.max_x);
                prefix_max_x.push(max_x);
            }
            for hole in holes {
                crate::control::check()?;
                let Some(&p) = hole.first() else { continue };
                let end = boxes.partition_point(|(e, _, _)| e.min_x <= p.x);
                let mut around: Option<(usize, f64)> = None;
                for idx in (0..end).rev() {
                    if prefix_max_x.get(idx).is_some_and(|&mx| mx < p.x) {
                        break;
                    }
                    let Some(&(e, area, k)) = boxes.get(idx) else { continue };
                    if e.contains(p)
                        && around.is_none_or(|(_, best)| area < best)
                        && outer.get(k).and_then(|o| o.first()).is_some_and(|r| holds(r, p))
                    {
                        around = Some((k, area));
                    }
                }
                if let Some((k, _)) = around
                    && let Some(polygon) = outer.get_mut(k)
                {
                    polygon.push(hole);
                }
            }
        }
        Ok(outer)
    }
}

fn signed_area(ring: &[Coord]) -> f64 {
    ring.windows(2).map(|w| if let &[a, b] = w { a.x * b.y - b.x * a.y } else { 0.0 }).sum::<f64>() / 2.0
}

fn extent(ring: &[Coord]) -> Extent {
    let mut e = Extent::EMPTY;
    for c in ring {
        e.expand(*c);
    }
    e
}

fn holds(ring: &[Coord], p: Coord) -> bool {
    let mut inside = false;
    for w in ring.windows(2) {
        if let &[a, b] = w
            && (a.y > p.y) != (b.y > p.y)
            && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x
        {
            inside = !inside;
        }
    }
    inside
}

#[cfg(test)]
mod tests {
    use super::*;

    const STREET_M: f64 = 1000.0;

    /// One street east from 90° W, 35° N, reached at a cost of its metres.
    fn street(cell_m: f64, reach_m: f64) -> Surface {
        let (a, b) = (Coord::new(-90.0, 35.0), Coord::new(-90.0 + STREET_M / (DEGREE_M * 35f64.to_radians().cos()), 35.0));
        let mut s = Surface::new(Extent::from_points(a, b), cell_m, 1.0, reach_m).unwrap();
        s.line(a, 0.0, b, STREET_M);
        s
    }

    fn area_m2(polygons: &[Vec<Vec<Coord>>]) -> f64 {
        let scale = DEGREE_M * DEGREE_M * 35f64.to_radians().cos();
        polygons.iter().flatten().map(|r| signed_area(r) * scale).sum()
    }

    #[test]
    fn a_street_is_reached_as_far_as_the_cost_allows() {
        let s = street(10.0, 100.0);
        let half = s.within(500.0).unwrap();
        assert_eq!(half.len(), 1);
        let e = extent(&half[0][0]);
        let metres = (e.max_x - -90.0) * DEGREE_M * 35f64.to_radians().cos();
        assert!((metres - 500.0).abs() < 12.0, "{metres}");
        // 100 m to each side, and a half circle at the start; over the last metres what lies off the
        // street takes the time the rest of the street would have.
        let expected = 400.0 * 200.0 + 100.0 * 100.0 + std::f64::consts::PI * 10_000.0 / 2.0;
        assert!((area_m2(&half) / expected - 1.0).abs() < 0.02, "{} {expected}", area_m2(&half));
        // More cost, more area; none, none.
        assert!(area_m2(&s.within(900.0).unwrap()) > area_m2(&half));
        assert!(s.within(-1.0).unwrap().is_empty());
    }

    #[test]
    fn a_block_too_wide_to_cross_is_a_hole() {
        let at = |x: f64, y: f64| Coord::new(-90.0 + x / (DEGREE_M * 35f64.to_radians().cos()), 35.0 + y / DEGREE_M);
        let corners = [at(0.0, 0.0), at(1000.0, 0.0), at(1000.0, 1000.0), at(0.0, 1000.0), at(0.0, 0.0)];
        let mut e = Extent::EMPTY;
        corners.iter().for_each(|c| e.expand(*c));
        let mut s = Surface::new(e, 20.0, 1.0, 100.0).unwrap();
        for w in corners.windows(2) {
            s.line(w[0], 0.0, w[1], 0.0);
        }
        let p = s.within(1000.0).unwrap();
        assert_eq!((p.len(), p[0].len()), (1, 2), "one ring around, one hole");
        let expected = 1000.0 * 1000.0 + 4.0 * 1000.0 * 100.0 + std::f64::consts::PI * 10_000.0 - 800.0 * 800.0;
        assert!((area_m2(&p) / expected - 1.0).abs() < 0.03, "{}", area_m2(&p));
        for ring in &p[0] {
            assert_eq!(ring.first(), ring.last());
        }
    }

    #[test]
    fn hostile_areas_are_refused_or_coarsened() {
        let e = |a: f64, b: f64, c: f64, d: f64| Extent { min_x: a, min_y: b, max_x: c, max_y: d };
        assert!(Surface::new(e(0.0, 0.0, f64::NAN, 1.0), 10.0, 1.0, 10.0).is_err());
        assert!(Surface::new(e(0.0, 0.0, -1.0, 1.0), 10.0, 1.0, 10.0).is_err());
        assert!(Surface::new(e(0.0, 0.0, 1.0, 1.0), 0.0, 1.0, 10.0).is_err());
        assert!(Surface::new(Extent::EMPTY, 10.0, 1.0, 10.0).is_err());
        let world = Surface::new(e(-180.0, -90.0, 180.0, 90.0), 10_000.0, 1.0, 10.0).unwrap();
        assert!(world.size().0 * world.size().1 <= max_surface_cells());
        let fine = Surface::new_with_max_cells(e(0.0, 0.0, 0.01, 0.01), 10.0, 0.0, 50.0, 1_000_000).unwrap();
        assert!(fine.grid_loss("Transit Isochrone", 10.0).is_none());
        let coarse = Surface::new_with_max_cells(e(0.0, 0.0, 0.1, 0.1), 10.0, 0.0, 50.0, 10_000).unwrap();
        assert_eq!(coarse.grid_loss("Transit Isochrone", 10.0).unwrap().code, rustgis_data::loss::LossCode::ApproximatedAreaGrid);
        assert!(coarse.cell_m() > 10.0);
        assert!(coarse.size().0 * coarse.size().1 <= 10_000);
    }

    #[test]
    fn diagonal_street_band_matches_expected_area() {
        let a = Coord::new(0.0, 0.0);
        let b = Coord::new(1000.0 / DEGREE_M, 1000.0 / DEGREE_M);
        let len = (1000.0_f64).hypot(1000.0);
        let mut s = Surface::new(Extent::from_points(a, b), 10.0, 0.0, 50.0).unwrap();
        s.line(a, 0.0, b, len);
        let p = s.within(len).unwrap();
        assert_eq!(p.len(), 1);
        let scale = DEGREE_M * DEGREE_M;
        let area: f64 = p.iter().flatten().map(|r| signed_area(r) * scale).sum();
        let expected = len * 100.0 + std::f64::consts::PI * 50.0 * 50.0;
        assert!((area / expected - 1.0).abs() < 0.03, "{area} {expected}");
    }
}
