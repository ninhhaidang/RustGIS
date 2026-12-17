//! A polygon's centre line on the screen, for its label curved along it (#2262): the longest path
//! through its medial axis, found on a grid over the polygon in view. Everything here is in screen
//! points, y down.
//!
//! The polygon is set on a grid of at most [`MAX_SIDE`] cells a side, each inside cell given its
//! distance to the outline (a chamfer distance transform, Borgefors 1986). The ends are the
//! polygon's geodesic diameter (the inside cell farthest from its deepest one, and the cell
//! farthest from that), and the line between them is the cheapest path where a step costs its
//! length over the square of its distance to the outline, so it keeps to the middle. Its ends,
//! where it runs out from the middle into a tip, are trimmed.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use rustgis_geom::{Coord, Extent};
use unicode_segmentation::UnicodeSegmentation;

use crate::line_labels::{self, Line};

/// The most cells the grid has along its longer side: enough to find a label's course, few enough
/// to work out per frame for the polygons labelled in view.
pub(super) const MAX_SIDE: usize = 160;

/// About the most outline vertices projected: more are dropped evenly, as finer detail than a cell
/// is lost on the grid anyway. Small rings kept whole may add half as many again, and a longer ring
/// keeps at least three points and its shape, so a polygon of many rings can keep a few more.
const MAX_VERTICES: usize = 20_000;

/// A ring with fewer points than this is not thinned, while such rings add up to at most half of
/// [`MAX_VERTICES`]: a small hole or island keeps every corner.
const KEEP_WHOLE: usize = 64;

/// How a polygon's rings are thinned before they are projected: one point in `every` kept, and
/// rings of fewer than `whole_below` points kept whole.
#[derive(Clone, Copy)]
struct Thinning {
    every: usize,
    whole_below: usize,
}

impl Thinning {
    /// For rings of `lens` points: one point in as many as keeps about [`MAX_VERTICES`] of them all,
    /// and the small rings whole unless there are so many of them (thousands of small islands) that
    /// they would take more than half of that.
    fn new(lens: impl Iterator<Item = usize>) -> Self {
        let (mut all, mut small) = (0, 0);
        for n in lens {
            all += n;
            if n < KEEP_WHOLE {
                small += n;
            }
        }
        Thinning { every: all.div_ceil(MAX_VERTICES).max(1), whole_below: if small <= MAX_VERTICES / 2 { KEEP_WHOLE } else { 0 } }
    }
}

/// Every `every`th point of `ring` (at `xy`), but all of a small ring (see [`Thinning`]) and at least
/// three of a longer one, so a small hole or island next to a long outline keeps its place and its
/// corners, and fewer dropped while that would lose half its area, so a ring dense along one side is
/// not left a line with no inside (#2295).
fn thin<T: Copy>(ring: &[T], how: Thinning, xy: impl Fn(&T) -> (f64, f64)) -> Vec<T> {
    let Thinning { every, whole_below } = how;
    // The area within every `step`th point (the shoelace sum, back to the first point).
    let area = |step: usize| {
        let mut points = ring.iter().step_by(step).map(&xy);
        let Some(first) = points.next() else { return 0.0 };
        let (mut prev, mut twice) = (first, 0.0);
        for p in points.chain(std::iter::once(first)) {
            twice += prev.0 * p.1 - p.0 * prev.1;
            prev = p;
        }
        f64::abs(twice) / 2.0
    };
    let mut step = if ring.len() < whole_below { 1 } else { every.min(ring.len() / 3).max(1) };
    if step > 1 {
        let whole = area(1);
        while step > 1 && area(step) < whole / 2.0 {
            step /= 2;
        }
    }
    ring.iter().step_by(step).copied().collect()
}

/// How far the centre line is trimmed at each end, as a share of its distance to the outline there.
const TIP: f32 = 2.0;

/// A cell and its cost so far, cheapest first in a [`BinaryHeap`].
#[derive(PartialEq)]
struct Next(f32, usize);

impl Eq for Next {}

impl PartialOrd for Next {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Next {
    fn cmp(&self, other: &Self) -> Ordering {
        other.0.total_cmp(&self.0).then(other.1.cmp(&self.1))
    }
}

/// The polygon on a grid: each cell's distance to the outline in cells (0 outside).
struct Grid {
    nx: usize,
    ny: usize,
    depth: Vec<f32>,
}

impl Grid {
    /// The cells round `i`, with the length of the step to each.
    fn around(&self, i: usize) -> impl Iterator<Item = (usize, f32)> + '_ {
        let (x, y) = ((i % self.nx) as isize, (i / self.nx) as isize);
        [(-1, -1), (0, -1), (1, -1), (-1, 0), (1, 0), (-1, 1), (0, 1), (1, 1)].into_iter().filter_map(move |(dx, dy)| {
            let (x, y) = (x + dx, y + dy);
            (x >= 0 && y >= 0 && (x as usize) < self.nx && (y as usize) < self.ny)
                .then(|| (y as usize * self.nx + x as usize, if dx != 0 && dy != 0 { std::f32::consts::SQRT_2 } else { 1.0 }))
        })
    }

    /// The cheapest way from `from` to every inside cell, a step costing its length times
    /// `weight` of the cell it reaches: each cell's cost and the cell it was reached from.
    fn paths(&self, from: usize, weight: impl Fn(f32) -> f32) -> (Vec<f32>, Vec<usize>) {
        let n = self.depth.len();
        let (mut cost, mut prev) = (vec![f32::INFINITY; n], vec![usize::MAX; n]);
        let mut heap = BinaryHeap::new();
        if let Some(c) = cost.get_mut(from) {
            *c = 0.0;
            heap.push(Next(0.0, from));
        }
        while let Some(Next(c, i)) = heap.pop() {
            if cost.get(i).is_some_and(|best| c > *best) {
                continue;
            }
            for (j, step) in self.around(i) {
                let d = self.depth.get(j).copied().unwrap_or(0.0);
                if d <= 0.0 {
                    continue;
                }
                let next = c + step * weight(d);
                if let (Some(best), Some(p)) = (cost.get_mut(j), prev.get_mut(j))
                    && next < *best
                {
                    (*best, *p) = (next, i);
                    heap.push(Next(next, j));
                }
            }
        }
        (cost, prev)
    }
}

/// The inside cell farthest from `from` by cost (`from` itself when none is reachable).
fn farthest(cost: &[f32], from: usize) -> usize {
    cost.iter().enumerate().filter(|(_, c)| c.is_finite()).max_by(|a, b| a.1.total_cmp(b.1)).map_or(from, |(i, _)| i)
}

/// The centre line of the polygon with outlines `rings` (holes among them, even–odd) in a view
/// `w` × `h` points, as points from one end to the other: the part of it in view, trimmed where it
/// runs into the polygon's tips and where the polygon is narrower than `half_width` either side of
/// it. `None` for a polygon with no inside in view, or a centre line of fewer than two points.
pub(super) fn centre_line(rings: &[Vec<(f32, f32)>], w: f32, h: f32, half_width: f32) -> Option<Vec<(f32, f32)>> {
    let how = Thinning::new(rings.iter().map(Vec::len));
    let rings: Vec<Vec<(f32, f32)>> = rings
        .iter()
        .map(|r| {
            thin(r, how, |p| (f64::from(p.0), f64::from(p.1)))
                .into_iter()
                .filter(|p| p.0.is_finite() && p.1.is_finite())
                .collect::<Vec<_>>()
        })
        .filter(|r| r.len() >= 3)
        .collect();
    // The polygon's extent in view.
    let (mut x0, mut y0, mut x1, mut y1) = (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
    for p in rings.iter().flatten() {
        (x0, y0, x1, y1) = (x0.min(p.0), y0.min(p.1), x1.max(p.0), y1.max(p.1));
    }
    let (x0, y0, x1, y1) = (x0.max(0.0), y0.max(0.0), x1.min(w), y1.min(h));
    if !(x1 > x0 && y1 > y0) {
        return None;
    }
    let cell = ((x1 - x0).max(y1 - y0) / MAX_SIDE as f32).max(0.25);
    // A cell of outside all round, so the line keeps off the view's edges as off the outline.
    let (nx, ny) = (((x1 - x0) / cell).ceil() as usize + 2, ((y1 - y0) / cell).ceil() as usize + 2);
    let (ox, oy) = (x0 - cell, y0 - cell);
    let mut depth = vec![0.0f32; nx * ny];
    // Where the outline crosses each row's middle: each edge put in the rows it spans, so the work
    // grows with the edges and the cells, not their product.
    let mut rows: Vec<Vec<f32>> = vec![Vec::new(); ny];
    let row_of = |y: f32| ((y - oy) / cell - 0.5).ceil().clamp(1.0, (ny - 1) as f32) as usize;
    for r in &rings {
        for (k, a) in r.iter().enumerate() {
            let Some(b) = r.get(k + 1).or_else(|| r.first()) else { continue };
            for j in row_of(a.1.min(b.1)).saturating_sub(1).max(1)..(row_of(a.1.max(b.1)) + 1).min(ny - 1) {
                let yc = oy + (j as f32 + 0.5) * cell;
                if let Some(row) = rows.get_mut(j)
                    && (a.1 <= yc) != (b.1 <= yc)
                {
                    row.push(a.0 + (yc - a.1) * (b.0 - a.0) / (b.1 - a.1));
                }
            }
        }
    }
    // Inside cells, row by row between pairs of crossings (even–odd).
    for (j, cross) in rows.iter_mut().enumerate() {
        cross.sort_by(f32::total_cmp);
        for [a, b] in cross.as_chunks::<2>().0 {
            // The cells whose middles are between the two crossings.
            let first = ((a - ox) / cell - 0.5).ceil().max(1.0);
            let last = ((b - ox) / cell - 0.5).floor().min((nx - 2) as f32);
            if last >= first {
                depth.get_mut(j * nx + first as usize..=j * nx + last as usize).into_iter().flatten().for_each(|d| *d = f32::INFINITY);
            }
        }
    }
    // Distance to the outline, two passes (a chamfer with steps 1 and √2, in cells).
    let grid_steps = |i: usize, forward: bool| -> [(Option<usize>, f32); 4] {
        let (x, y) = (i % nx, i / nx);
        let at = |dx: isize, dy: isize| {
            let (x, y) = (x as isize + dx, y as isize + dy);
            (x >= 0 && y >= 0 && (x as usize) < nx && (y as usize) < ny).then(|| y as usize * nx + x as usize)
        };
        let s = if forward { -1 } else { 1 };
        [(at(s, 0), 1.0), (at(0, s), 1.0), (at(s, s), std::f32::consts::SQRT_2), (at(-s, s), std::f32::consts::SQRT_2)]
    };
    for forward in [true, false] {
        let order: Box<dyn Iterator<Item = usize>> = if forward { Box::new(0..nx * ny) } else { Box::new((0..nx * ny).rev()) };
        for i in order {
            if depth.get(i).is_none_or(|d| *d <= 0.0) {
                continue;
            }
            let best = grid_steps(i, forward)
                .iter()
                .map(|(j, step)| j.and_then(|j| depth.get(j)).map_or(*step, |d| d + step))
                .fold(f32::INFINITY, f32::min);
            if let Some(d) = depth.get_mut(i) {
                *d = d.min(best);
            }
        }
    }
    let grid = Grid { nx, ny, depth };
    let deepest = grid.depth.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).filter(|(_, d)| **d > 0.0)?.0;
    let a = farthest(&grid.paths(deepest, |_| 1.0).0, deepest);
    let b = farthest(&grid.paths(a, |_| 1.0).0, a);
    let (_, prev) = grid.paths(a, |d| 1.0 / (d * d));
    let mut cells = vec![b];
    while let Some(&p) = cells.last().and_then(|i| prev.get(*i)).filter(|p| **p != usize::MAX) {
        if cells.len() > grid.depth.len() {
            return None;
        }
        cells.push(p);
    }
    // Trimmed at each end while the line is nearer that end than twice its distance to the
    // outline: the line runs from the middle out into a tip or a corner there (in a right-angled
    // corner its distance to the outline grows by 0.7 of the way it goes).
    let deep = |i: &usize| grid.depth.get(*i).copied().unwrap_or(0.0);
    let keep = |cells: &[usize]| {
        let mut run = 0.0;
        cells
            .windows(2)
            .position(|w| {
                let (Some(p), Some(q)) = (w.first(), w.get(1)) else { return true };
                run += if p % nx != q % nx && p / nx != q / nx { std::f32::consts::SQRT_2 } else { 1.0 };
                run >= TIP * deep(q)
            })
            .map_or(cells.len(), |k| k + 1)
    };
    let start = keep(&cells);
    cells.reverse();
    let end = cells.len().checked_sub(keep(&cells) + 1)?;
    cells.reverse();
    // Of what is left, the longest stretch where the polygon is wide enough all along: a narrow
    // neck between two wide parts (a dumbbell) is never under the text (#2295). A cell at depth `d`
    // is `d` cells from the middle of the nearest outside cell, and the outline runs somewhere
    // between the two: only `d - 1` cells of it are sure to be inside.
    let wide = |i: &usize| (deep(i) - 1.0) * cell >= half_width;
    let cells = cells.get(start..=end)?.split(|i| !wide(i)).max_by_key(|run| run.len()).filter(|run| run.len() >= 2)?;
    // Cell centres, softened over two cells either side so the grid's steps don't turn the text.
    let pts: Vec<(f32, f32)> = cells.iter().map(|i| (ox + ((i % nx) as f32 + 0.5) * cell, oy + ((i / nx) as f32 + 0.5) * cell)).collect();
    let soft: Vec<(f32, f32)> = (0..pts.len())
        .map(|k| {
            let s = pts.get(k.saturating_sub(2)..(k + 3).min(pts.len())).unwrap_or_default();
            let n = s.len().max(1) as f32;
            (s.iter().map(|p| p.0).sum::<f32>() / n, s.iter().map(|p| p.1).sum::<f32>() / n)
        })
        .collect();
    (soft.len() >= 2).then_some(soft)
}

/// One line of `text`, each character `measure` wide and `gap` apart, curved along the centre line
/// of the polygon `polys` as drawn: the label's centre and its characters. Tried at the line's
/// middle, then at places either side of it ([`line_labels::positions`]); the text must fit on the
/// line, with the polygon at least half its height either side of it. Where the polygon is narrower
/// than that, the text goes along the line moved off it to one side, clear of every outline and
/// partly in view (above as it reads, else below; #3877). `None` when it fits nowhere, or no part
/// of the polygon is on the near side of the globe: the label is then placed as `Auto`. With a
/// `stretch`, the letters are first spaced to cover its share of the centre line, then (where that
/// text can't follow it) `gap` apart.
///
/// It works per frame, for each polygon labelled this way with its label point in view, and looks
/// at no Cancel: a step bounded by the outline's points near the view (each read once or a few
/// times to thin it, about [`MAX_VERTICES`] projected) and a grid of at most [`MAX_SIDE`] + 2 cells
/// a side, walked three times. For a polygon narrower than the text that is six, and the outline is
/// read for each of about 32 points of the centre line ([`clearance`]) and, for each place the text
/// is tried at, once for each of its characters.
pub(super) fn glyphs(
    ctx: &super::Ctx<'_>,
    polys: &[Vec<Vec<Coord>>],
    text: &str,
    measure: impl Fn(&str) -> f32,
    gap: f32,
    stretch: Option<line_labels::Stretch>,
    size: f32,
) -> Option<((f32, f32), Vec<super::LabelGlyph>)> {
    let chars: Vec<String> = text.graphemes(true).map(String::from).collect();
    let advances: Vec<f32> = chars.iter().map(|c| measure(c)).collect();
    let (centre, turns) = curved(ctx, polys, &advances, (gap, stretch), size, super::text::block_height(text, size))?;
    let glyphs = chars.into_iter().zip(turns).map(|(text, (dx, dy, angle))| super::LabelGlyph { text, dx, dy, angle }).collect();
    Some((centre, glyphs))
}

/// The rings of the polygon `polys` near the view on the screen, thinned before they are projected
/// (about [`MAX_VERTICES`] in all). On the globe they are cut at the horizon as its fill is
/// ([`crate::globe_ring_vectors`], which draws them whole, so this never costs more): a
/// polygon with its outer ring wholly behind is left out, holes and all, as is a hole wholly
/// behind. `None` when none is left.
pub(super) fn screen_rings(ctx: &super::Ctx<'_>, polys: &[Vec<Vec<Coord>>]) -> Option<Vec<Vec<(f32, f32)>>> {
    Some(screen_parts(ctx, polys)?.into_iter().flatten().collect())
}

/// [`screen_rings`], by part: each its outer ring, then its holes.
fn screen_parts(ctx: &super::Ctx<'_>, polys: &[Vec<Vec<Coord>>]) -> Option<Vec<Vec<Vec<(f32, f32)>>>> {
    let near = |ring: &Vec<Coord>| {
        let mut e = Extent::EMPTY;
        ring.iter().for_each(|c| e.expand(*c));
        ctx.globe.is_some() || ctx.cull.intersects(&e)
    };
    let candidates: Vec<&Vec<Vec<Coord>>> = polys.iter().filter(|poly| poly.first().is_some_and(near)).collect();
    let how = Thinning::new(candidates.iter().copied().flatten().map(Vec::len));
    let thinned = |ring: &Vec<Coord>| thin(ring, how, |c| (c.x, c.y));
    let Some(globe) = &ctx.globe else {
        let project = |c| ctx.screen(c).map(|(x, y)| (x as f32, y as f32));
        let ring = |ring| thinned(ring).into_iter().map(project).collect();
        return candidates.into_iter().map(|poly| poly.iter().map(ring).collect()).collect();
    };
    let cut = |ring: &Vec<Coord>| globe_outline(globe, thinned(ring));
    let mut parts = Vec::new();
    for poly in candidates {
        let mut cuts = poly.iter().map(cut);
        if let Some(outer) = cuts.next().filter(|outer| !outer.is_empty()) {
            parts.push(std::iter::once(outer).chain(cuts.filter(|hole| !hole.is_empty())).collect());
        }
    }
    (!parts.is_empty()).then_some(parts)
}

/// The outline of a whole polygon on the screen, near the view, for how much of its name is over it
/// (#4825): each part's rings as [`screen_rings`] gives them, cut a little past the view.
pub(super) fn ground(ctx: &super::Ctx<'_>, polys: &[Vec<Vec<Coord>>]) -> Option<crate::label_line::Ground> {
    let past = f64::from(super::LabelGrid::MARGIN);
    let near = Extent { min_x: -past, min_y: -past, max_x: ctx.view.width + past, max_y: ctx.view.height + past };
    let cut = |ring: Vec<(f32, f32)>| {
        let ring: Vec<(f64, f64)> = ring.into_iter().map(|(x, y)| (f64::from(x), f64::from(y))).collect();
        super::clip_ring(&ring, &near)
    };
    let parts = screen_parts(ctx, polys)?;
    crate::label_line::Ground::of(parts.into_iter().map(|rings| rings.into_iter().map(cut).collect()))
}

/// A thinned ring's outline on the globe, in points, cut at the horizon. Closed first (thinning
/// may drop the closing place), so its last edge is bent and cut as the others are.
fn globe_outline(globe: &rustgis_map::Globe, mut ring: Vec<Coord>) -> Vec<(f32, f32)> {
    if let Some(&first) = ring.first()
        && ring.last() != Some(&first)
    {
        ring.push(first);
    }
    let seen = super::globe_ring_vectors(globe, &ring);
    seen.into_iter().map(|v| globe.project(v)).map(|(x, y)| (x as f32, y as f32)).collect()
}

/// Where in `g`'s label part a label `aspect` times as wide as it is tall fits best on the screen
/// (#3268), from its rings thinned as [`screen_rings`] thins them: the pole of inaccessibility with
/// the rings narrowed `aspect` times, so the centre of the largest ellipse of that shape inside
/// them. The largest circle's would put a wide name in a corner of a U or an L, out over its side.
/// Searched in the narrowed rings, to about a point up and down and `aspect` points across (a
/// two-hundredth of a large polygon where that is coarser). It starts with at most 64 cells along
/// a side and takes at most about 1,000 steps: on a shape more than 64 times longer than wide, as
/// narrowed, only its first 64 widths are searched.
///
/// The text stays upright in the view the frame is `shown` in (a turned or tilted one; none: the
/// frame's own), so the search is made there. The place is given in the frame's points, then in
/// that view's. On the globe it is searched in the part this side of the horizon (#3356). `None`
/// for no polygon, one with no area near the view (or this side of the horizon) or one with a
/// place behind the camera.
///
/// `rings` are [`shown_rings`]' of the label part. Cut to the view there (#3276), the place is in
/// the polygon's part in view and the view's edges count as its own: a name that fits in that part
/// is whole on the screen.
pub(super) fn pole(
    ctx: &super::Ctx<'_>,
    mut rings: Vec<Vec<(f32, f32)>>,
    aspect: f32,
    shown: Option<&super::View>,
) -> Option<((f32, f32), (f32, f32))> {
    #[cfg(test)]
    SEARCHES.with(|n| n.set(n.get() + 1));
    let here = ctx.view;
    let aspect = narrow(&mut rings, aspect);
    let (x, y) = rustgis_tiles::symbols::pole_of_inaccessibility(&rings, 1.0)?;
    let there = (x * aspect, y);
    let Some(to) = shown else { return Some((there, there)) };
    let m = to.camera.try_to_map(f64::from(there.0), f64::from(there.1), to.width, to.height)?;
    let (x, y) = here.to_screen(m);
    Some(((x as f32, y as f32), there))
}

/// Narrows `rings` by a text `aspect` times as wide as it is tall, which makes its box a square
/// there, and returns the aspect used: a text of no measurable shape counts as square, a very long
/// or tall one as 20 to 1.
fn narrow(rings: &mut [Vec<(f32, f32)>], aspect: f32) -> f32 {
    let aspect = if aspect.is_finite() && aspect > 0.0 { aspect.clamp(0.05, 20.0) } else { 1.0 };
    rings.iter_mut().flatten().for_each(|p| p.0 /= aspect);
    aspect
}

/// Whether a box `w` by `h` centred on a point lies whole inside `rings`, holes kept out (#3500):
/// the circle round the box, narrowed as [`pole`] narrows them, is inside, so a box that only just
/// fits may be refused. Inside the rings as given: of an outline of more than about
/// [`MAX_VERTICES`], the thinned one [`pole`] searches too, whose chords may pass over a notch.
pub(super) fn holds(mut rings: Vec<Vec<(f32, f32)>>, (w, h): (f32, f32)) -> impl Fn((f32, f32)) -> bool {
    #[cfg(test)]
    HELD.with(|n| n.set(n.get() + 1));
    let aspect = narrow(&mut rings, w / h);
    let reach = (w / aspect).hypot(h) / 2.0;
    move |(x, y)| rustgis_tiles::symbols::signed_distance((x / aspect, y), &rings) >= reach
}

/// Whether an upright box `w` by `h` centred on a point lies whole inside `rings`, holes kept out
/// (#4855): no edge runs into it, and its centre is inside. Unlike [`holds`], a box that only just
/// fits is inside, and the rings are read where they are: one pass over them for each place and
/// size. Inside the rings as given, thinned as [`holds`] says.
pub(super) fn box_inside(rings: &[Vec<(f32, f32)>], (x, y): (f32, f32), (w, h): (f32, f32)) -> bool {
    #[cfg(test)]
    BOXED.with(|n| n.set(n.get() + 1));
    let (w, h) = (w / 2.0, h / 2.0);
    let mut inside = false;
    for ring in rings {
        for (a, b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
            let ((ax, ay), (bx, by)) = ((a.0 - x, a.1 - y), (b.0 - x, b.1 - y));
            // Apart from the box across, down or square to the edge: else the edge is in it.
            let apart = ax.max(bx) <= -w
                || ax.min(bx) >= w
                || ay.max(by) <= -h
                || ay.min(by) >= h
                || (ax * by - ay * bx).abs() >= w * (by - ay).abs() + h * (bx - ax).abs();
            if !apart {
                return false;
            }
            if (ay > 0.0) != (by > 0.0) && ax - ay * (bx - ax) / (by - ay) > 0.0 {
                inside = !inside;
            }
        }
    }
    inside
}

/// The rings of `g`'s label part as [`pole`] searches them, in the points of the view the frame is
/// `shown` in (none: the frame's own), cut to the frame and that view with `clip`.
pub(super) fn shown_rings(
    ctx: &super::Ctx<'_>,
    g: &rustgis_data::Geometry,
    shown: Option<&super::View>,
    clip: bool,
) -> Option<Vec<Vec<(f32, f32)>>> {
    #[cfg(test)]
    THINNED.with(|n| n.set(n.get() + 1));
    let mut rings = screen_rings(ctx, std::slice::from_ref(g.label_part()?))?;
    let here = ctx.view;
    // Cut to the frame before a tilted view is projected to: a vertex far outside the frame may be
    // behind its camera.
    if clip {
        rings = clipped(&rings, here)?;
    }
    if let Some(to) = shown {
        for p in rings.iter_mut().flatten() {
            let m = here.camera.to_map(f64::from(p.0), f64::from(p.1), here.width, here.height);
            let (x, y) = to.camera.try_to_screen(m, to.width, to.height)?;
            *p = (x as f32, y as f32);
        }
    }
    if let Some(to) = shown.filter(|_| clip) {
        rings = clipped(&rings, to)?;
    }
    Some(rings)
}

/// The box round [`shown_rings`], as left, top, right and bottom: what a label goes round when its
/// places inside are taken (#3484).
pub(super) fn around(rings: &[Vec<(f32, f32)>]) -> Option<(f32, f32, f32, f32)> {
    let none = (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
    let (l, t, r, b) = rings.iter().flatten().fold(none, |(l, t, r, b), &(x, y)| (l.min(x), t.min(y), r.max(x), b.max(y)));
    (l <= r && t <= b).then_some((l, t, r, b))
}

/// The parts of `rings` (an outer ring first) inside `view`'s box, in its points; `None` with none
/// of the outer ring in it, whatever is left of the holes.
fn clipped(rings: &[Vec<(f32, f32)>], view: &super::View) -> Option<Vec<Vec<(f32, f32)>>> {
    let screen = Extent { min_x: 0.0, min_y: 0.0, max_x: view.width, max_y: view.height };
    let cut = |ring: &Vec<(f32, f32)>| {
        let ring: Vec<(f64, f64)> = ring.iter().map(|&(x, y)| (f64::from(x), f64::from(y))).collect();
        super::clip_ring(&ring, &screen).into_iter().map(|(x, y)| (x as f32, y as f32)).collect::<Vec<_>>()
    };
    let mut cut: Vec<_> = rings.iter().map(cut).collect();
    if cut.first().is_none_or(Vec::is_empty) {
        return None;
    }
    cut.retain(|r| !r.is_empty());
    Some(cut)
}

#[cfg(test)]
thread_local! {
    /// The [`pole`] searches made on this thread.
    pub(super) static SEARCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The times [`shown_rings`] thinned a label's rings on this thread.
    pub(super) static THINNED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The containment tests [`holds`] built on this thread.
    pub(super) static HELD: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The boxes [`box_inside`] tested on this thread.
    pub(super) static BOXED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// [`glyphs`]' characters `advances` wide and `height` tall, as [`Line::curved`] takes them.
fn curved(
    ctx: &super::Ctx<'_>,
    polys: &[Vec<Vec<Coord>>],
    advances: &[f32],
    (gap, stretch): (f32, Option<line_labels::Stretch>),
    size: f32,
    height: f32,
) -> Option<Curved> {
    let rings = screen_rings(ctx, polys)?;
    // The shortest the text can be set: a stretch may set it tighter than its own spacing.
    let len = line_labels::curved_len(advances, stretch.map_or(gap, |s| s.lo.min(gap)));
    // Too small on the screen for the text: no grid worked out.
    let (mut lo, mut hi) = ((f32::INFINITY, f32::INFINITY), (f32::NEG_INFINITY, f32::NEG_INFINITY));
    for p in rings.iter().flatten() {
        (lo, hi) = ((lo.0.min(p.0), lo.1.min(p.1)), (hi.0.max(p.0), hi.1.max(p.1)));
    }
    if (hi.0 - lo.0).hypot(hi.1 - lo.1).partial_cmp(&len) != Some(Ordering::Greater) {
        return None;
    }
    let (w, h) = (ctx.view.width as f32, ctx.view.height as f32);
    // The text along `pts`, moved `off` points off it (above as it reads; negative: below), where
    // `keep` takes the places it is set at.
    let course = |pts: &[(f32, f32)], off: f32, keep: &dyn Fn(&Curved) -> bool| {
        let line = Line::new(pts)?;
        let wide = stretch.and_then(|s| s.gap(advances, line.length()));
        wide.into_iter().chain([gap]).find_map(|g| {
            let len = line_labels::curved_len(advances, g);
            line_labels::positions(line.length(), len, 0.0).into_iter().find_map(|at| {
                line.curved(advances, g, size, 0.0, Some(at)).and_then(|c| line_labels::curved_off(c, off)).filter(|c| keep(c))
            })
        })
    };
    if let Some(pts) = centre_line(&rings, w, h, height / 2.0) {
        return course(&pts, 0.0, &|_| true);
    }
    // The polygon is narrower than the text (a river drawn as an area, small on the screen): the text
    // follows its centre line off to one side, clear of the outline (#3877), above first. This walks
    // the grid a second time, for these polygons only.
    let pts = centre_line(&rings, w, h, 0.0)?;
    let off = beside_off(clearance(&rings, &pts), height, w.hypot(h))?;
    // Clear of every outline where it is set, not only the nearest to the line: another part of the
    // polygon, or a hole, may lie on that side. Each character's centre is read against the outline
    // (the text is at most [`line_labels::MAX_CURVED_CHARS`] long), per place tried.
    let clear = |c: &Curved| {
        let ((cx, cy), turns) = c;
        let r = height / 2.0;
        // Some of it in view: a label wholly outside it is dropped, as placement drops a label whose
        // character boxes (at least this size) are all past an edge, so the other side is tried.
        let seen = |(dx, dy, _): &(f32, f32, f32)| (cx + dx + r >= 0.0) && (cy + dy + r >= 0.0) && (cx + dx - r <= w) && (cy + dy - r <= h);
        turns.iter().any(seen) && letters_clear(&rings, turns.iter().map(|(dx, dy, _)| (cx + dx, cy + dy)), height)
    };
    course(&pts, off, &clear).or_else(|| course(&pts, -off, &clear))
}

/// Whether characters `height` tall centred at `centres` keep clear of every outline of `rings`:
/// each centre is half the height outside them at least, so no letter reaches into one.
/// [`beside_off`] keeps the text [`BESIDE_CLEAR`] more than that off the nearest outline at the
/// widest point sampled; this is the backstop where another part, a hole or a bulge between the
/// samples lies closer.
fn letters_clear(rings: &[Vec<(f32, f32)>], mut centres: impl Iterator<Item = (f32, f32)>, height: f32) -> bool {
    centres.all(|p| rustgis_tiles::symbols::signed_distance(p, rings) <= -height / 2.0)
}

/// A label's centre, and each character's centre from it and its angle, as [`Line::curved`] gives them.
type Curved = ((f32, f32), Vec<(f32, f32, f32)>);

/// How far clear of a polygon's outline a label set beside its centre line keeps, in points.
const BESIDE_CLEAR: f32 = 2.0;

/// How far off its centre line a label `height` tall goes, where the polygon is `clearance` either
/// side of the line at its widest: its near edge is [`BESIDE_CLEAR`] clear of the outline. `None`
/// past `limit` (the view's diagonal) or not a number: the outlines are not cut to the view, so a
/// far-off ring (a hole, or another part) could ask for an offset no label is set at.
fn beside_off(clearance: f32, height: f32, limit: f32) -> Option<f32> {
    let off = clearance + height / 2.0 + BESIDE_CLEAR;
    (off <= limit).then_some(off)
}

/// The widest the polygon with outlines `rings` is either side of `line`: the largest distance from
/// about 32 of its points to the outline (0 where a point is outside it or the outline has no
/// reading), so text set that far off the line and half its height more is clear of it.
fn clearance(rings: &[Vec<(f32, f32)>], line: &[(f32, f32)]) -> f32 {
    line.iter().step_by(line.len().div_ceil(32).max(1)).map(|p| rustgis_tiles::symbols::signed_distance(*p, rings)).fold(0.0, f32::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A band `width` points wide round a quarter of a circle of radius 300 about (0, 400).
    fn band(width: f32) -> Vec<(f32, f32)> {
        let arc =
            |r: f32| (0..=60).map(move |i| i as f32 / 60.0 * std::f32::consts::FRAC_PI_2).map(move |t| (r * t.sin(), 400.0 - r * t.cos()));
        let mut ring: Vec<(f32, f32)> = arc(300.0 + width / 2.0).collect();
        ring.extend(arc(300.0 - width / 2.0).collect::<Vec<_>>().into_iter().rev());
        ring
    }

    /// Distance from (0, 400): 300 on the band's middle.
    fn radius(p: (f32, f32)) -> f32 {
        p.0.hypot(p.1 - 400.0)
    }

    #[test]
    fn a_curved_band_has_its_centre_line_down_its_middle() {
        let line = centre_line(&[band(40.0)], 1000.0, 1000.0, 6.0).expect("a centre line");
        assert!(line.iter().all(|p| (radius(*p) - 300.0).abs() < 6.0), "{line:?}");
        // Nearly end to end, trimmed at each tip by about twice the band's half-width.
        let length: f32 = line.windows(2).map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1)).sum();
        let arc = 300.0 * std::f32::consts::FRAC_PI_2;
        assert!(length > arc - 4.0 * TIP * 20.0 && length < arc, "{length} of {arc}");
    }

    #[test]
    fn a_hole_and_the_view_keep_the_line_off_them() {
        // A wide rectangle with a hole across its upper half: the line runs below the hole.
        let outer = vec![(0.0, 0.0), (600.0, 0.0), (600.0, 100.0), (0.0, 100.0)];
        let hole = vec![(50.0, 10.0), (550.0, 10.0), (550.0, 50.0), (50.0, 50.0)];
        let line = centre_line(&[outer.clone(), hole], 1000.0, 1000.0, 4.0).expect("below the hole");
        assert!(line.iter().filter(|p| (100.0..500.0).contains(&p.0)).all(|p| p.1 > 55.0), "{line:?}");
        // Half of it out of view: the line is in the part in view.
        let line = centre_line(&[outer], 300.0, 1000.0, 4.0).expect("in view");
        assert!(line.iter().all(|p| p.0 < 300.0 && (p.1 - 50.0).abs() < 8.0), "{line:?}");
    }

    /// Drawn: a lake curving round a quarter circle gets its name along it, every character inside
    /// it; a small one keeps its label level, unchanged; set to `Auto`, the long lake's label is too.
    #[test]
    fn a_curved_lakes_name_follows_it_and_a_small_ones_stays_level() {
        use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
        use rustgis_geom::lonlat_to_merc;
        use rustgis_map::{Camera, LabelPlacement, Map};
        let (centre, r) = (Coord::new(-1.0, -1.5), 2.2);
        let arc = |r: f64| {
            (0..=40)
                .map(move |i| f64::from(i) / 40.0 * std::f64::consts::FRAC_PI_2)
                .map(move |t| Coord::new(centre.x + r * t.sin(), centre.y + r * t.cos()))
        };
        let mut ring: Vec<Coord> = arc(r + 0.2).collect();
        ring.extend(arc(r - 0.2).collect::<Vec<_>>().into_iter().rev());
        ring.push(ring[0]);
        let square =
            vec![Coord::new(-1.6, -1.6), Coord::new(-1.3, -1.6), Coord::new(-1.3, -1.3), Coord::new(-1.6, -1.3), Coord::new(-1.6, -1.6)];
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("lakes", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Text("Lago Comprido".into())]);
        d.push(Some(Geometry::Polygon(vec![vec![square]])), vec![Value::Text("Lagoa Redonda".into())]);
        let id = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = crate::View { width: 400.0, height: 400.0, pixels_per_point: 1.0, camera, sky: false };
        let l = m.layer_mut(id).unwrap();
        l.labels.enabled = true;
        l.labels.default.field = "name".into();
        l.labels.default.size = 12.0;
        let level = crate::render(&mut m, &view).unwrap().labels;
        m.layer_mut(id).unwrap().labels.default.placement = LabelPlacement::Curved;
        let r_ = crate::render(&mut m, &view).unwrap().labels;
        let long = r_.iter().find(|l| l.text == "Lago Comprido").expect("placed");
        assert_eq!(long.glyphs.iter().map(|g| g.text.as_str()).collect::<String>(), "Lago Comprido");
        // Inside the lake: within its half-width (0.2°) of the middle of the band, on the screen.
        let (cx, cy) = view.to_screen(lonlat_to_merc(centre));
        let per_degree =
            (view.to_screen(lonlat_to_merc(Coord::new(1.0, 0.0))).0 - view.to_screen(lonlat_to_merc(Coord::new(0.0, 0.0))).0) as f32;
        for g in &long.glyphs {
            let off = ((long.x + g.dx) - cx as f32).hypot((long.y + g.dy) - cy as f32) / per_degree - r as f32;
            assert!(off.abs() < 0.2 - 6.0 / per_degree, "{} off the middle by {off}°", g.text);
        }
        assert!(long.glyphs.first().zip(long.glyphs.last()).is_some_and(|(a, b)| (a.angle - b.angle).abs() > 0.3), "turning with the lake");
        let small = r_.iter().find(|l| l.text == "Lagoa Redonda").expect("placed");
        let before = level.iter().find(|l| l.text == "Lagoa Redonda").expect("placed");
        assert!(small.glyphs.is_empty() && (small.x, small.y, small.angle) == (before.x, before.y, before.angle));
        assert!(level.iter().all(|l| l.glyphs.is_empty()), "Auto stays level");
        // With `stretch` 0.9 (#2262): spread along the lake, still inside it, over no more than 0.9
        // of its middle (the centre line stops short of the tips).
        let span = |l: &crate::PlacedLabel| {
            let t = |g: &crate::LabelGlyph| ((l.x + g.dx) - cx as f32).atan2(cy as f32 - (l.y + g.dy));
            (t(l.glyphs.last().unwrap()) - t(&l.glyphs[0])).abs() * r as f32 * per_degree
        };
        m.layer_mut(id).unwrap().labels.default.stretch = Some(0.9);
        let wide = crate::render(&mut m, &view).unwrap().labels;
        let wide = wide.iter().find(|l| l.text == "Lago Comprido").expect("placed");
        let middle = r as f32 * per_degree * std::f32::consts::FRAC_PI_2;
        assert!(span(wide) > 1.5 * span(long) && span(wide) < 0.9 * middle, "{} of {middle}, close {}", span(wide), span(long));
        for g in &wide.glyphs {
            let off = ((wide.x + g.dx) - cx as f32).hypot((wide.y + g.dy) - cy as f32) / per_degree - r as f32;
            assert!(off.abs() < 0.2 - 6.0 / per_degree, "{} off the middle by {off}°", g.text);
        }
    }

    /// Drawn: straight bands at three widths (#3877). One wide enough holds its name on its centre
    /// line; one thinner than the text gets it along that line moved off it to one side, clear of
    /// the outline; one thinner and too short for the text is labelled as `Auto`.
    #[test]
    fn a_polygon_too_narrow_for_its_name_gets_it_beside_it() {
        use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
        use rustgis_geom::lonlat_to_merc;
        use rustgis_map::{Camera, LabelPlacement, Map};
        let band = |lat: f64, half: f64, reach: f64| {
            let (y0, y1) = (lat - half, lat + half);
            vec![Coord::new(-reach, y0), Coord::new(reach, y0), Coord::new(reach, y1), Coord::new(-reach, y1), Coord::new(-reach, y0)]
        };
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("rivers", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
        for (name, lat, half, reach) in [("Rio Largo", -1.5, 0.2, 2.0), ("Rio Estreito", 0.0, 0.03, 2.0), ("Rio Curto", 1.5, 0.03, 0.1)] {
            d.push(Some(Geometry::Polygon(vec![vec![band(lat, half, reach)]])), vec![Value::Text(name.into())]);
        }
        let id = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = crate::View { width: 400.0, height: 400.0, pixels_per_point: 1.0, camera, sky: false };
        let l = m.layer_mut(id).unwrap();
        l.labels.enabled = true;
        l.labels.default.field = "name".into();
        l.labels.default.size = 12.0;
        let auto = crate::render(&mut m, &view).unwrap().labels;
        assert!(auto.iter().all(|l| l.glyphs.is_empty()), "Auto stays level");
        m.layer_mut(id).unwrap().labels.default.placement = LabelPlacement::Curved;
        let curved = crate::render(&mut m, &view).unwrap().labels;
        let mid = |lat: f64| view.to_screen(lonlat_to_merc(Coord::new(0.0, lat))).1 as f32;
        let half = |lat: f64, half: f64| (view.to_screen(lonlat_to_merc(Coord::new(0.0, lat - half))).1 as f32 - mid(lat)).abs();
        let find = |name: &str| curved.iter().find(|l| l.text == name).expect("placed");
        // Wide enough: on the centre line, inside.
        let wide = find("Rio Largo");
        assert_eq!(wide.glyphs.len(), 9);
        assert!(wide.glyphs.iter().all(|g| ((wide.y + g.dy) - mid(-1.5)).abs() < half(-1.5, 0.2) - 6.0), "inside the band");
        // Too narrow: beside it, all on one side, clear of the outline, still along it.
        let thin = find("Rio Estreito");
        assert_eq!(thin.glyphs.len(), 12, "curved beside its polygon: {thin:?}");
        let offs: Vec<f32> = thin.glyphs.iter().map(|g| (thin.y + g.dy) - mid(0.0)).collect();
        let edge = half(0.0, 0.03);
        assert!(
            offs.iter().all(|o| o.abs() >= edge + 3.0 && o.abs() <= edge + 14.0),
            "clear of the outline by about its half height: {offs:?} edge {edge}"
        );
        assert!(offs.iter().all(|o| o.signum() == offs[0].signum()), "one side: {offs:?}");
        assert!(thin.glyphs.iter().all(|g| g.angle.abs() < 0.05), "level along a level band");
        let xs: Vec<f32> = thin.glyphs.iter().map(|g| thin.x + g.dx).collect();
        assert!(xs.windows(2).all(|w| w[1] > w[0]) && xs[0] > 100.0 && xs[11] < 300.0, "along it: {xs:?}");
        // Too narrow and too short for its text: labelled as `Auto`.
        let short = find("Rio Curto");
        let before = auto.iter().find(|l| l.text == "Rio Curto").expect("placed");
        assert!(short.glyphs.is_empty() && (short.x, short.y, short.angle) == (before.x, before.y, before.angle));
    }

    /// A thin map of `features` (a name and its polygons), drawn curved at 12 points on a 400 point
    /// view at 1500 m a pixel: the labels placed, and the view.
    fn rivers(features: Vec<(&str, Vec<Vec<Vec<Coord>>>)>) -> (Vec<crate::PlacedLabel>, crate::View) {
        use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
        use rustgis_map::{Camera, LabelPlacement, Map};
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("rivers", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
        for (name, polygon) in features {
            d.push(Some(Geometry::Polygon(polygon)), vec![Value::Text(name.into())]);
        }
        let id = m.add_dataset(d);
        let camera = Camera { center: rustgis_geom::lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = crate::View { width: 400.0, height: 400.0, pixels_per_point: 1.0, camera, sky: false };
        let l = m.layer_mut(id).unwrap();
        l.labels.enabled = true;
        l.labels.default.field = "name".into();
        l.labels.default.size = 12.0;
        l.labels.default.placement = LabelPlacement::Curved;
        (crate::render(&mut m, &view).unwrap().labels, view)
    }

    /// A rectangle `half` either side of the latitude `lat`, from `west` to `east`.
    fn strip(lat: f64, half: f64, west: f64, east: f64) -> Vec<Coord> {
        [(west, lat - half), (east, lat - half), (east, lat + half), (west, lat + half), (west, lat - half)]
            .map(|(x, y)| Coord::new(x, y))
            .into()
    }

    /// A thin band round half a circle of radius `r` degrees about (0, `lat`), arching up (`up`) or
    /// hanging down, `half` either side of its middle.
    fn half_circle(lat: f64, r: f64, half: f64, up: bool) -> Vec<Coord> {
        let side = if up { 1.0 } else { -1.0 };
        let arc = |r: f64| {
            (0..=40).map(move |i| f64::from(i) / 40.0 * std::f64::consts::PI).map(move |t| (r * t.cos(), lat + side * r * t.sin()))
        };
        let mut ring: Vec<Coord> = arc(r + half).map(|(x, y)| Coord::new(x, y)).collect();
        ring.extend(arc(r - half).map(|(x, y)| Coord::new(x, y)).collect::<Vec<_>>().into_iter().rev());
        ring.push(ring[0]);
        ring
    }

    /// A thin band bent so tight that text moved to its inner side would close up past `MIN_SPREAD`
    /// is labelled on its outer side, whichever way it bends: an arch's name is set above it as it
    /// reads, a hanging one's below it (#3877). Each is clear of its outline, outside the curve.
    #[test]
    fn a_label_beside_a_bent_band_goes_to_the_side_it_does_not_close_up_on() {
        let (labels, view) = rivers(vec![
            ("Arco Fino", vec![vec![half_circle(-1.2, 0.54, 0.03, true)]]),
            ("Vale Fino", vec![vec![half_circle(1.2, 0.54, 0.03, false)]]),
        ]);
        let px = |lon: f64, lat: f64| view.to_screen(rustgis_geom::lonlat_to_merc(Coord::new(lon, lat)));
        let per_degree = (px(1.0, 0.0).0 - px(0.0, 0.0).0) as f32;
        for (name, lat) in [("Arco Fino", -1.2), ("Vale Fino", 1.2)] {
            let l = labels.iter().find(|l| l.text == name).expect("placed");
            assert_eq!(l.glyphs.len(), 9, "{name} curved: {l:?}");
            let (cx, cy) = px(0.0, lat);
            for g in &l.glyphs {
                let from_centre = ((l.x + g.dx) - cx as f32).hypot((l.y + g.dy) - cy as f32);
                assert!(
                    from_centre >= (0.54 + 0.03) * per_degree + 3.0,
                    "{name}: {} inside the curve, {from_centre} from its centre",
                    g.text
                );
            }
        }
    }

    /// A narrow polygon with a hole, and one in two parts, are labelled beside the centre line of
    /// their longest part, clear of every outline (#3877).
    #[test]
    fn a_narrow_polygon_with_a_hole_or_in_parts_gets_its_name_beside_it() {
        let hole = strip(1.5, 0.01, -0.3, 0.3);
        let (labels, view) = rivers(vec![
            ("Rio Furado", vec![vec![strip(1.5, 0.03, -2.0, 2.0), hole]]),
            ("Rio Partido", vec![vec![strip(-1.5, 0.03, -2.0, -0.1)], vec![strip(-1.5, 0.03, 0.1, 2.0)]]),
        ]);
        for (name, lat) in [("Rio Furado", 1.5), ("Rio Partido", -1.5)] {
            let l = labels.iter().find(|l| l.text == name).expect("placed");
            assert_eq!(l.glyphs.len(), name.len(), "{name}: {l:?}");
            let mid = view.to_screen(rustgis_geom::lonlat_to_merc(Coord::new(0.0, lat))).1 as f32;
            let edge = (view.to_screen(rustgis_geom::lonlat_to_merc(Coord::new(0.0, lat - 0.03))).1 as f32 - mid).abs();
            assert!(l.glyphs.iter().all(|g| ((l.y + g.dy) - mid).abs() >= edge + 3.0), "{name} clear of the outline: {l:?}");
        }
    }

    /// A polygon in two parts, a strip and a thinner one just above it: the name goes below the strip,
    /// the side where it isn't over the other part (#3877).
    #[test]
    fn a_label_beside_one_part_stays_off_the_other() {
        // The upper strip lies 7 to 11 points above the main one's top edge: a name moved up by half
        // its height and the main strip's half width lands in it.
        let (labels, view) = rivers(vec![("Rio Estreito", vec![vec![strip(0.0, 0.047, -1.1, 1.1)], vec![strip(0.17, 0.027, -1.1, 1.1)]])]);
        let l = labels.iter().find(|l| l.text == "Rio Estreito").expect("placed");
        assert_eq!(l.glyphs.len(), 12, "{l:?}");
        let y = |lat: f64| view.to_screen(rustgis_geom::lonlat_to_merc(Coord::new(0.0, lat))).1 as f32;
        let (low, high) = (y(0.17 + 0.027), y(0.17 - 0.027));
        for g in &l.glyphs {
            let at = l.y + g.dy;
            assert!(!(low - 4.0..=high + 4.0).contains(&at), "{} over the upper strip: {at} in {low}..{high}", g.text);
            assert!(at > y(0.0), "{} below the main strip: {at}", g.text);
        }
    }

    /// A character whose centre is less than half its height outside another outline isn't clear of
    /// it, though it is more than half its height less [`BESIDE_CLEAR`] outside: its edge would
    /// reach into it (#3908 review).
    #[test]
    fn a_letter_reaching_into_another_outline_is_not_clear() {
        let square = vec![vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)]];
        // 12 points tall: half its height is 6, less `BESIDE_CLEAR` is 4.
        assert!(!letters_clear(&square, [(15.0, 5.0)].into_iter(), 12.0), "5 points off");
        assert!(!letters_clear(&square, [(30.0, 5.0), (15.0, 5.0)].into_iter(), 12.0), "one of them 5 points off");
        assert!(letters_clear(&square, [(16.5, 5.0), (30.0, 5.0)].into_iter(), 12.0), "6.5 points off");
        assert!(!letters_clear(&square, [(5.0, 5.0)].into_iter(), 12.0), "inside");
    }

    /// Every character of a long name is checked against the other parts, not every other one: a small
    /// part just over one character moves the name along the line or to the other side (#3877).
    #[test]
    fn a_long_label_beside_a_polygon_is_checked_at_every_character() {
        let name = "Rio Estreito Largo Comprido de Teste";
        let main = strip(0.0, 0.047, -2.2, 2.2);
        let (alone, view) = rivers(vec![(name, vec![vec![main.clone()]])]);
        let first = alone.iter().find(|l| l.text == name).expect("placed");
        assert!(first.glyphs.len() > 32, "more characters than are sampled: {first:?}");
        let y = |lat: f64| view.to_screen(rustgis_geom::lonlat_to_merc(Coord::new(0.0, lat))).1 as f32;
        // Above the strip, and the second character is one that every other one skips.
        let g = first.glyphs.get(1).expect("a second character");
        assert!(first.y + g.dy < y(0.0), "above the strip with nothing else: {first:?}");
        let sx = first.x + g.dx;
        let at = view.camera.to_map(f64::from(sx), f64::from(first.y + g.dy), view.width, view.height);
        let at = rustgis_geom::merc_to_lonlat(at);
        let speck = strip(at.y, 0.04, at.x - 0.01, at.x + 0.01);
        let (labels, _) = rivers(vec![(name, vec![vec![main], vec![speck]])]);
        let l = labels.iter().find(|l| l.text == name).expect("placed");
        assert_eq!(l.glyphs.len(), first.glyphs.len(), "{l:?}");
        assert!(l.glyphs.iter().all(|g| l.y + g.dy > y(0.0) || ((l.x + g.dx) - sx).abs() > 3.0), "off the speck: {l:?}");
    }

    /// A thin strip along the top edge of the view: set above it, the name would be wholly out of the
    /// view and dropped, so it goes below, where it shows (#3877).
    #[test]
    fn a_label_beside_a_polygon_at_the_views_edge_takes_the_side_in_view() {
        let camera =
            rustgis_map::Camera { center: rustgis_geom::lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        // The strip from 0.1 to 1.1 points down the view's top edge.
        let lat = |y: f64| rustgis_geom::merc_to_lonlat(camera.to_map(200.0, y, 400.0, 400.0)).y;
        let (top, bottom) = (lat(0.1), lat(1.1));
        let ring = [(-0.7, bottom), (0.7, bottom), (0.7, top), (-0.7, top), (-0.7, bottom)].map(|(x, y)| Coord::new(x, y)).to_vec();
        let (labels, _) = rivers(vec![("Rio Estreito", vec![vec![ring]])]);
        let l = labels.iter().find(|l| l.text == "Rio Estreito").expect("placed, not dropped as out of the view");
        assert_eq!(l.glyphs.len(), 12, "{l:?}");
        assert!(l.glyphs.iter().all(|g| (1.1..400.0).contains(&(l.y + g.dy))), "below the strip, in view: {l:?}");
    }

    /// A label beside its polygon is set only as far off as the view could hold.
    #[test]
    fn the_offset_beside_a_polygon_has_a_limit_and_is_a_number() {
        assert_eq!(beside_off(5.0, 12.0, 500.0), Some(5.0 + 6.0 + BESIDE_CLEAR));
        for clear in [1e30, f32::INFINITY, f32::NAN] {
            assert_eq!(beside_off(clear, 12.0, 500.0), None, "{clear}");
        }
        assert_eq!(beside_off(5.0, f32::NAN, 500.0), None);
    }

    /// An outline thinned to its [`MAX_VERTICES`] keeps a small hole: the line still goes round it.
    #[test]
    fn a_long_outline_keeps_its_small_holes() {
        // 40 000 points round a 600 × 100 rectangle, and a five-point hole across its upper half.
        let n = 10_000;
        let mut outer: Vec<(f32, f32)> = (0..n).map(|i| (i as f32 * 600.0 / n as f32, 0.0)).collect();
        outer.extend((0..n).map(|i| (600.0, i as f32 * 100.0 / n as f32)));
        outer.extend((0..n).map(|i| (600.0 - i as f32 * 600.0 / n as f32, 100.0)));
        outer.extend((0..n).map(|i| (0.0, 100.0 - i as f32 * 100.0 / n as f32)));
        let hole = vec![(50.0, 10.0), (550.0, 10.0), (550.0, 50.0), (50.0, 50.0), (50.0, 10.0)];
        let line = centre_line(&[outer, hole], 1000.0, 1000.0, 4.0).expect("below the hole");
        assert!(line.iter().filter(|p| (100.0..500.0).contains(&p.0)).all(|p| p.1 > 55.0), "{line:?}");
    }

    /// A hole dense along one side keeps its shape when thinned: points taken from that side alone
    /// would leave it a line with no inside, and the line through it.
    #[test]
    fn a_hole_dense_along_one_side_keeps_its_shape() {
        // 100 000 points round a 600 × 100 rectangle (one point in six read), and a hole across
        // its upper half, too long to be kept whole, with 61 points along its top side (its bottom
        // bent up to y = 40 in the middle, so one point in three keeps clearly over half its area).
        let n = 25_000;
        let mut outer: Vec<(f32, f32)> = (0..n).map(|i| (i as f32 * 600.0 / n as f32, 0.0)).collect();
        outer.extend((0..n).map(|i| (600.0, i as f32 * 100.0 / n as f32)));
        outer.extend((0..n).map(|i| (600.0 - i as f32 * 600.0 / n as f32, 100.0)));
        outer.extend((0..n).map(|i| (0.0, 100.0 - i as f32 * 100.0 / n as f32)));
        let mut hole: Vec<(f32, f32)> = (0..=60).map(|i| (50.0 + i as f32 * 500.0 / 60.0, 10.0)).collect();
        hole.extend([(550.0, 50.0), (300.0, 40.0), (50.0, 50.0), (50.0, 10.0)]);
        assert!(hole.len() >= KEEP_WHOLE);
        // Thinned, but not to its top side alone.
        let how = Thinning::new([outer.len(), hole.len()].into_iter());
        let kept = thin(&hole, how, |p| (f64::from(p.0), f64::from(p.1)));
        assert!(kept.len() < hole.len() && kept.iter().any(|p| p.1 == 50.0), "{kept:?}");
        let line = centre_line(&[outer, hole], 1000.0, 1000.0, 4.0).expect("below the hole");
        assert!(line.iter().filter(|p| (100.0..500.0).contains(&p.0)).all(|p| p.1 > 55.0), "{line:?}");
    }

    /// Two wide ends joined by a narrow neck: the line is on one end only, never across the neck.
    #[test]
    fn a_narrow_neck_is_never_under_the_text() {
        let dumbbell = vec![
            (0.0, 0.0),
            (250.0, 0.0),
            (250.0, 45.0),
            (350.0, 45.0),
            (350.0, 0.0),
            (600.0, 0.0),
            (600.0, 100.0),
            (350.0, 100.0),
            (350.0, 55.0),
            (250.0, 55.0),
            (250.0, 100.0),
            (0.0, 100.0),
        ];
        let line = centre_line(std::slice::from_ref(&dumbbell), 1000.0, 1000.0, 10.0).expect("on one end");
        assert!(line.iter().all(|p| p.0 < 250.0) || line.iter().all(|p| p.0 > 350.0), "{line:?}");
        // With text thin enough for the neck, the line runs from end to end.
        let through = centre_line(&[dumbbell], 1000.0, 1000.0, 2.0).expect("end to end");
        assert!(through.iter().any(|p| p.0 < 250.0) && through.iter().any(|p| p.0 > 350.0), "{through:?}");
    }

    /// A small hole is kept whole when its outer ring is thinned: one point in five of it would be
    /// a triangle of half its area, without its lower corners.
    #[test]
    fn a_small_hole_keeps_its_corners() {
        // 100 000 points round a 600 × 100 rectangle, and a 15-point hole across its upper half,
        // with a point at each corner.
        let n = 25_000;
        let mut outer: Vec<(f32, f32)> = (0..n).map(|i| (i as f32 * 600.0 / n as f32, 0.0)).collect();
        outer.extend((0..n).map(|i| (600.0, i as f32 * 100.0 / n as f32)));
        outer.extend((0..n).map(|i| (600.0 - i as f32 * 600.0 / n as f32, 100.0)));
        outer.extend((0..n).map(|i| (0.0, 100.0 - i as f32 * 100.0 / n as f32)));
        let mut hole: Vec<(f32, f32)> = (0..=5).map(|i| (50.0 + i as f32 * 100.0, 10.0)).collect();
        hole.extend((0..9).map(|i| (550.0 - i as f32 * 62.5, 50.0)));
        assert_eq!(hole.len(), 15);
        let how = Thinning::new([outer.len(), hole.len()].into_iter());
        let kept = thin(&hole, how, |p| (f64::from(p.0), f64::from(p.1)));
        assert!(kept.contains(&(50.0, 50.0)) && kept.contains(&(550.0, 50.0)), "{kept:?}");
        let line = centre_line(&[outer, hole], 1000.0, 1000.0, 4.0).expect("below the hole");
        assert!(line.iter().filter(|p| (100.0..500.0).contains(&p.0)).all(|p| p.1 > 55.0), "{line:?}");
    }

    /// A few small islands are kept whole; ten thousand of them are thinned, as a long ring is.
    #[test]
    fn many_small_islands_are_thinned() {
        let island: Vec<(f32, f32)> = (0..60).map(|i| i as f32 / 60.0 * std::f32::consts::TAU).map(|t| (t.cos(), t.sin())).collect();
        let xy = |p: &(f32, f32)| (f64::from(p.0), f64::from(p.1));
        assert_eq!(thin(&island, Thinning::new(std::iter::repeat_n(60, 100)), xy).len(), 60);
        let kept = thin(&island, Thinning::new(std::iter::repeat_n(60, 10_000)), xy).len();
        assert!((3..60).contains(&kept), "{kept}");
    }

    /// A rectangle 10 points tall is too narrow for text 12 points tall, though its middle row of
    /// cells is two cells (7.5 points) deep on the grid: the outline may be nearly a cell nearer.
    #[test]
    fn a_band_just_too_narrow_gives_no_line() {
        let thin_band = vec![(0.0, 0.0), (600.0, 0.0), (600.0, 10.0), (0.0, 10.0)];
        let line = centre_line(std::slice::from_ref(&thin_band), 1000.0, 1000.0, 6.0);
        assert!(line.is_none(), "{line:?}");
        // Text thin enough for it gets a line down its middle.
        let line = centre_line(&[thin_band], 1000.0, 1000.0, 3.0).expect("down its middle");
        assert!(line.iter().all(|p| (p.1 - 5.0).abs() < 2.0), "{line:?}");
    }

    /// Thinning may drop a ring's closing place: the edge back to its first one is still bent
    /// along its great circle and cut at the horizon.
    #[test]
    fn a_ring_without_its_closing_place_has_the_same_outline_on_the_globe() {
        let camera = rustgis_map::Camera { center: Coord::new(0.0, 0.0), res: 25_000.0, bearing: 0.0, pitch: 0.0 };
        let globe = rustgis_map::Globe::new(&camera, 800.0, 600.0);
        // The edge from the last corner back to the first crosses the horizon.
        let open: Vec<Coord> = [(60.0, 40.0), (60.0, -40.0), (140.0, -40.0), (140.0, 40.0)].map(|(x, y)| Coord::new(x, y)).into();
        let mut closed = open.clone();
        closed.push(Coord::new(60.0, 40.0));
        assert_eq!(globe_outline(&globe, open), globe_outline(&globe, closed));
    }

    /// The premise of the label beside a narrow polygon (#3877): a band too narrow for the text has
    /// no centre line at the text's half height, and one where the text's width doesn't matter.
    #[test]
    fn a_band_too_narrow_for_the_text_has_a_line_for_none() {
        assert!(centre_line(&[band(10.0)], 1000.0, 1000.0, 20.0).is_none());
        assert!(centre_line(&[band(10.0)], 1000.0, 1000.0, 0.0).is_some());
    }

    /// How wide a polygon is either side of a line is read from its outline, and a bad outline
    /// gives no offset that isn't a number.
    #[test]
    fn the_clearance_is_the_widest_half_width_and_never_not_a_number() {
        let line = centre_line(&[band(10.0)], 1000.0, 1000.0, 0.0).expect("a line");
        let c = clearance(&[band(10.0)], &line);
        assert!((c - 5.0).abs() < 1.5, "{c}");
        let bad = vec![(0.0, 0.0), (f32::NAN, 1.0), (f32::INFINITY, 5.0), (1e30, -1e30)];
        let c = clearance(std::slice::from_ref(&bad), &line);
        assert!(c >= 0.0 && !c.is_nan(), "{c}");
        assert_eq!(clearance(&[], &line), 0.0);
        assert_eq!(clearance(&[band(10.0)], &[]), 0.0);
        assert_eq!(clearance(&[Vec::new()], &line), 0.0);
    }

    #[test]
    fn nothing_inside_or_too_narrow_gives_no_line() {
        assert!(centre_line(&[], 100.0, 100.0, 1.0).is_none());
        assert!(centre_line(&[vec![(200.0, 200.0), (300.0, 200.0), (300.0, 300.0)]], 100.0, 100.0, 1.0).is_none(), "out of view");
        assert!(centre_line(&[vec![(0.0, 0.0), (f32::NAN, 1.0), (5.0, 5.0)]], 100.0, 100.0, 1.0).is_none());
        // A band 10 points wide has no stretch 20 either side.
        assert!(centre_line(&[band(10.0)], 1000.0, 1000.0, 20.0).is_none());
    }
}
