//! A stroke that fades from one colour to another along its line ([`LineStroke::gradient`]), by
//! the distance along it. tiny-skia has no paint that follows a line, so each pixel of a small
//! picture takes the colour of the place on the line it is beside, and the picture is cut to the
//! stroke as it is drawn in one colour: its edge, joins, caps and dashes are that stroke's, and where it
//! crosses itself it covers once. On a recording canvas (PDF, SVG) the pictures are kept as pixels.
//!
//! [`LineStroke::gradient`]: rustgis_map::LineStroke::gradient

use crate::{Canvas, Coord, Ctx, Globe, V3, clip_line, offset_polyline_at, paint};
use rustgis_map::{LineGradient, Rgba};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tiny_skia::{
    BlendMode, LineCap, LineJoin, Paint, Path, PathBuilder, PathSegment, Pixmap, PixmapPaint, PremultipliedColorU8, Stroke, Transform,
};

/// The side of the pictures a line is drawn in, in pixels: those it doesn't reach are never made,
/// so a long thin line costs its length, not the box around it.
const CELL: f32 = 64.0;
/// The side on a recording canvas, which keeps each picture: larger, so few lines are kept in
/// more than one.
const RECORDED_CELL: f32 = 2048.0;

/// A place on a line in device pixels, and how far along the whole line it is, 0 to 1.
type At = (f32, f32, f32);

/// The pieces of a line that may show, each with how far along its part it starts in pixels, for
/// dashes.
pub(crate) struct Along(Vec<(f32, Vec<At>)>);

/// A line being measured: its pieces, each place with the length of line before it, and the
/// length of all of it so far, seen or not.
#[derive(Default)]
struct Measure {
    pieces: Vec<(f64, Vec<(f64, f64, f64)>)>,
    len: f64,
}

impl Along {
    /// The parts of a line one after the other, or each from the first colour to the last where they
    /// are lines of their own (`apart`: features merged), cut to the clip box. What is cut off,
    /// hidden behind the globe or on a later part still counts, so the colours stay where they are
    /// as the view moves; a stretch the map's projection can't show doesn't.
    ///
    /// It doesn't look at Cancel, and neither does [`draw`]: the frame does between features, and one
    /// line takes about as long as drawn in one colour, which has no look inside a line either.
    pub(crate) fn of(ctx: &Ctx<'_>, parts: &[Vec<Coord>], apart: bool) -> Along {
        let ppp = ctx.view.pixels_per_point;
        let clip = ctx.clip_box();
        let screen = |c: &Coord| {
            let (x, y) = ctx.view.to_screen(*c);
            (x * ppp, y * ppp)
        };
        let mut lines = Along(Vec::new());
        let mut out = Measure::default();
        for part in parts {
            match &ctx.globe {
                Some(g) => out.on_globe(g, part, ppp, &clip),
                None => {
                    for run in part.split(|c| !c.is_finite()) {
                        if crate::DRAPING_GLOBE.with(std::cell::Cell::get) {
                            let (places, ground) = over_ground(run);
                            out.add(&places.iter().map(screen).collect::<Vec<_>>(), Some(&ground), Some(&clip));
                        } else {
                            out.add(&run.iter().map(screen).collect::<Vec<_>>(), None, Some(&clip));
                        }
                    }
                }
            }
            if apart {
                lines.0.extend(std::mem::take(&mut out).done().0);
            }
        }
        lines.0.extend(out.done().0);
        lines
    }

    /// A path's lines one after the other: a legend's patch.
    pub(crate) fn of_path(path: &Path) -> Along {
        let mut out = Measure::default();
        for run in polylines(path) {
            out.add(&run, None, None);
        }
        out.done()
    }
}

impl Measure {
    /// A stretch of line through `pts`, in pixels: each `ground` along it, or as far as it is in
    /// pixels.
    fn add(&mut self, pts: &[(f64, f64)], ground: Option<&[f64]>, clip: Option<&crate::Extent>) {
        let step = |a: (f64, f64), b: (f64, f64)| Some((b.0 - a.0).hypot(b.1 - a.1)).filter(|d| d.is_finite()).unwrap_or(0.0);
        let mut px = Vec::with_capacity(pts.len());
        for (i, p) in pts.iter().enumerate() {
            px.push(px.last().copied().unwrap_or(0.0) + i.checked_sub(1).and_then(|i| pts.get(i)).map_or(0.0, |q| step(*q, *p)));
        }
        let pieces = match clip {
            Some(b) => clip_line(pts, b),
            None => vec![(0.0, pts.to_vec())],
        };
        // The vertex a place in pixels along the line comes after: the pieces go along it.
        let mut i = 0;
        for (start, piece) in pieces {
            let mut at = start;
            let mut last = None;
            let measured = piece.iter().map(|&p| {
                at += last.replace(p).map_or(0.0, |q| step(q, p));
                let Some(ground) = ground else { return (p.0, p.1, self.len + at) };
                while px.get(i + 1).is_some_and(|next| *next < at) {
                    i += 1;
                }
                let of = |v: &[f64], i: usize| v.get(i).or(v.last()).copied().unwrap_or(0.0);
                let (a, b) = (of(&px, i), of(&px, i + 1));
                let k = if b > a { ((at - a) / (b - a)).clamp(0.0, 1.0) } else { 0.0 };
                (p.0, p.1, self.len + of(ground, i) + (of(ground, i + 1) - of(ground, i)) * k)
            });
            let measured = measured.collect();
            self.pieces.push((start, measured));
        }
        self.len += ground.unwrap_or(&px).last().copied().unwrap_or(0.0);
    }

    /// A part on the globe, its visible runs cut at the horizon as [`crate::globe_line_runs`] cuts
    /// them, measured over the ground (in globe radii) rather than on screen, where a line turning
    /// away shortens.
    fn on_globe(&mut self, g: &Globe, part: &[Coord], ppp: f64, clip: &crate::Extent) {
        let h = g.horizon();
        let dist = |a: V3, b: V3| (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt();
        let px = |v: V3| {
            let (x, y) = g.project(v);
            (x * ppp, y * ppp)
        };
        // The visible run so far, how far along it each place is, and the hidden length after it.
        let (mut run, mut ground, mut hidden) = (Vec::new(), Vec::new(), 0.0);
        let mut prev: Option<V3> = None;
        for v in Ctx::globe_vectors(g, part) {
            let was = prev.replace(v);
            let mut from = was;
            if let Some(p) = was.filter(|p| (p[2] > h) != (v[2] > h)) {
                let edge = g.horizon_crossing(p, v);
                if v[2] > h {
                    self.len += std::mem::take(&mut hidden) + dist(p, edge);
                    (run, ground) = (vec![px(edge)], vec![0.0]);
                } else {
                    run.push(px(edge));
                    ground.push(ground.last().copied().unwrap_or(0.0) + dist(p, edge));
                    self.add(&std::mem::take(&mut run), Some(&std::mem::take(&mut ground)), Some(clip));
                }
                from = Some(edge);
            }
            let on = from.map_or(0.0, |p| dist(p, v));
            if v[2] > h {
                run.push(px(v));
                ground.push(ground.last().copied().unwrap_or(0.0) + on);
            } else {
                hidden += on;
            }
        }
        self.add(&run, Some(&ground), Some(clip));
        self.len += hidden;
    }

    /// Each place by its share of the length, less those closer to the one before than shows
    /// ([`crate::emit_run`]) in place and in colour.
    fn done(self) -> Along {
        let len = if self.len > 0.0 { self.len } else { 1.0 };
        let thin = |pts: Vec<(f64, f64, f64)>| {
            let mut out: Vec<At> = Vec::new();
            // The last place left out: kept after all when the next is away from it and the line
            // wound on there, for its colours not to be stretched over the way to the next.
            let mut left: Option<At> = None;
            let mut pts = pts.into_iter().peekable();
            while let Some((x, y, at)) = pts.next() {
                let p = (x as f32, y as f32, (at / len).clamp(0.0, 1.0) as f32);
                if !(p.0.is_finite() && p.1.is_finite()) {
                    continue;
                }
                if pts.peek().is_some() && out.last().is_some_and(|l| (p.0 - l.0).abs() + (p.1 - l.1).abs() < 0.35) {
                    left = Some(p);
                    continue;
                }
                out.extend(left.take().filter(|q| out.last().is_some_and(|l| q.2 - l.2 > 1.0 / 512.0)));
                out.push(p);
            }
            out
        };
        Along(self.pieces.into_iter().map(|(start, p)| (start as f32, thin(p))).filter(|(_, p)| p.len() > 1).collect())
    }
}

/// The places of a Web Mercator line drawn for the globe to wear, and how far over the ground each
/// is along it, in globe radii: as [`Measure::on_globe`] measures it once the globe rests.
fn over_ground(run: &[Coord]) -> (Vec<Coord>, Vec<f64>) {
    let radius = rustgis_geom::lonlat_to_merc(Coord::new(180.0, 0.0)).x / std::f64::consts::PI;
    let (mut places, mut ground) = (Vec::with_capacity(run.len()), Vec::with_capacity(run.len()));
    let mut at = 0.0;
    places.extend(run.first());
    ground.extend(run.first().map(|_| 0.0));
    for w in run.windows(2) {
        // In steps short enough for one scale each: the map's grows towards the poles.
        let (dx, dy) = ((w[1].x - w[0].x) / radius, (w[1].y - w[0].y) / radius);
        let steps = (dy.abs() / 0.05).ceil().clamp(1.0, 256.0);
        for k in 1..=steps as u32 {
            let t = f64::from(k) / steps;
            at += dx.hypot(dy) / steps / (w[0].y / radius + dy * (t - 0.5 / steps)).cosh();
            places.push(Coord::new(w[0].x + (w[1].x - w[0].x) * t, w[0].y + (w[1].y - w[0].y) * t));
            ground.push(at);
        }
    }
    (places, ground)
}

/// The pixels a cell's outline is drawn past its sides, to be cut off: a line thinner than a pixel
/// is drawn wrong in the last one of a picture it leaves.
const MARGIN: u32 = 2;

/// The tallest picture whose edge is drawn whole when only some of its rows are made: the ones of
/// a stroke up to about 40 pixels wide.
const WHOLE_EDGE: u32 = 128;

/// Draws `along` in `g`'s colours with `stroke`, `shift` pixels to the right of its direction,
/// dashed in `dash` pixels.
pub(crate) fn draw(pm: &mut Canvas, along: &Along, g: LineGradient, stroke: &Stroke, dash: Option<&[f32]>, shift: f32) {
    let lines: Vec<Vec<At>> = along.0.iter().map(|(_, p)| if shift == 0.0 { p.clone() } else { offset_polyline_at(p, shift) }).collect();
    // Each dash with its places along the line: a gap has no colour to give where the line crosses
    // itself.
    let ink = match dash {
        Some(steps) => lines.iter().zip(&along.0).flat_map(|(line, (start, _))| dashes(line, steps, *start)).collect(),
        None => lines,
    };
    // As far as a mitre or a square cap reaches, and the pixel its edge is blended in.
    let reach = stroke.width / 2.0 * if stroke.line_join == LineJoin::Miter { stroke.miter_limit.max(1.5) } else { 1.5 } + 2.0;
    let Some(area) = shown(pm, &ink, reach) else { return };
    let cell = if pm.is_recording() { RECORDED_CELL } else { CELL.max(2.0 * reach).ceil().min(RECORDED_CELL) };
    // Coloured as far as the pixels its edge is blended in and, where it has corners, their tips.
    let near = stroke.width / 2.0 + 1.2;
    let look = Arc::new(Look {
        shades: std::array::from_fn(|i| {
            let [r, g, b, a] = g.from.lerp(g.to, i as f64 / 255.0).0;
            tiny_skia::ColorU8::from_rgba(r, g, b, a).premultiply()
        }),
        near,
        // Past a flat end only the pixels it is blended in: beyond them lies what another dash draws.
        past: if stroke.line_cap == LineCap::Butt { 1.0 } else { near },
        reach,
        tips: stroke.line_cap == LineCap::Square || matches!(stroke.line_join, LineJoin::Miter | LineJoin::MiterClip),
        edge: paint(Rgba::rgb(0, 0, 0), 1.0),
        stroke: Stroke { dash: None, ..stroke.clone() },
    });
    for (at, ink) in by_cell(ink, area, reach, cell) {
        let (x, y) = (area.0 + at.0 as f32 * cell, area.1 + at.1 as f32 * cell);
        let (width, height) = ((area.2 - x).min(cell) as u32, (area.3 - y).min(cell) as u32);
        pm.fade(Cell { look: look.clone(), ink, x: x as i32, y: y as i32, width, height });
    }
}

/// What the pictures of one stroke share.
struct Look {
    shades: [PremultipliedColorU8; 256],
    stroke: Stroke,
    /// Its edge's paint, smoothed or not as the thread that draws the layer is set, which the ones
    /// that make the pictures aren't.
    edge: Paint<'static>,
    /// How far from the line, and past its ends, its colours go, and, for a stroke with corners
    /// (`tips`), how far those of what is left without one.
    near: f32,
    past: f32,
    reach: f32,
    tips: bool,
}

/// One picture of a stroke that fades along its line, still to be made: with no other's help, so a
/// canvas makes those of many lines on several threads and lays them down in order (#6346).
pub(crate) struct Cell {
    look: Arc<Look>,
    /// The stretches of the line that reach it.
    ink: Vec<Vec<At>>,
    /// Its top left on the canvas, in pixels.
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

/// What came of the pictures made ([`Cell::picture`]).
#[derive(Clone, Copy, Default)]
pub(crate) struct Made {
    /// Whether to look for colour in them: they end up in a recording, which says so.
    pub(crate) check_colour: bool,
    /// One had some.
    pub(crate) drew: bool,
    /// Memory ran out for one.
    pub(crate) failed: bool,
}

impl Made {
    pub(crate) fn looking(check_colour: bool) -> Made {
        Made { check_colour, ..Made::default() }
    }
}

impl Cell {
    /// The memory it takes while it waits.
    pub(crate) fn bytes(&self) -> usize {
        // What it shares counted as its own: a short line is one picture.
        self.ink.iter().fold(std::mem::size_of::<Self>() + std::mem::size_of::<Look>(), |n, run| {
            n + std::mem::size_of_val(run.as_slice()) + std::mem::size_of_val(run)
        })
    }

    /// Its `rows`; `None` when they stay empty, or memory runs out ([`Made::failed`]).
    pub(crate) fn picture(&self, rows: std::ops::Range<u32>, made: &mut Made) -> Option<Pixmap> {
        let look = &*self.look;
        let rows = rows.start..rows.end.min(self.height);
        let (width, height) = (self.width, rows.end.checked_sub(rows.start).filter(|h| *h > 0)?);
        let (x, y) = (self.x as f32, self.y as f32);
        // Its edge is drawn whole where it is small, so rows made apart are those of the whole: a
        // line about a pixel wide takes its steps from where it enters a picture.
        let edges = if self.height <= WHOLE_EDGE { 0..self.height } else { rows.clone() };
        let (Some(mut colours), Some(mut mask)) = (
            crate::canvas::try_alloc_pixmap(width, height),
            crate::canvas::try_alloc_pixmap(width.saturating_add(2 * MARGIN), edges.end - edges.start + 2 * MARGIN),
        ) else {
            made.failed = true;
            return None;
        };
        for (reach, past, over) in
            [(look.near, look.past, true), (look.reach, look.reach, false)].into_iter().take(1 + usize::from(look.tips))
        {
            for run in &self.ink {
                colour(&mut colours, run, (x, y, rows.start), (reach, past), over, &look.shades);
            }
        }
        let mut pb = PathBuilder::new();
        self.ink.iter().for_each(|run| add(&mut pb, run));
        let edge = pb.finish()?;
        let to = Transform::from_translate(MARGIN as f32 - x, MARGIN as f32 - y - edges.start as f32);
        mask.stroke_path(&edge, &look.edge, &look.stroke, to, None);
        let cut = PixmapPaint { blend_mode: BlendMode::DestinationIn, ..PixmapPaint::default() };
        let up = MARGIN as i32 + rows.start.saturating_sub(edges.start) as i32;
        colours.draw_pixmap(-(MARGIN as i32), -up, mask.as_ref(), &cut, Transform::identity(), None);
        made.drew |= made.check_colour && colours.pixels().iter().any(|p| p.alpha() > 0);
        Some(colours)
    }
}

/// Colours the pixels within `reach` of `run` by the place on it they are beside, the later one
/// where it crosses itself: over what is there, or only what has no colour yet. Its ends give theirs
/// `past` pixels on. (`x`, `y`) is the corner of the
/// whole picture, and `first` the first row of it that `pm` holds.
fn colour(
    pm: &mut Pixmap,
    run: &[At],
    (x, y, first): (f32, f32, u32),
    (reach, past): (f32, f32),
    over: bool,
    shades: &[PremultipliedColorU8; 256],
) {
    let (width, height, first) = (pm.width() as usize, pm.height() as usize, first as usize);
    let pixels = pm.pixels_mut();
    // A long stretch in parts, not to look at every pixel of the box around it.
    let part = (4.0 * reach).max(8.0);
    for (i, w) in run.windows(2).enumerate() {
        let ((ax, ay), (dx, dy)) = ((w[0].0 - x, w[0].1 - y), (w[1].0 - w[0].0, w[1].1 - w[0].1));
        let long = dx * dx + dy * dy;
        let parts = (long.sqrt() / part).ceil().max(1.0);
        for k in 0..parts as u32 {
            let (k0, k1) = (k as f32 / parts, (k as f32 + 1.0) / parts);
            let across = |a: f32, d: f32, most: usize| {
                let (p, q) = (a + d * k0, a + d * k1);
                ((p.min(q) - reach).floor().max(0.0) as usize, ((p.max(q) + reach).ceil().max(0.0) as usize).min(most))
            };
            let ((x0, x1), (y0, y1)) = (across(ax, dx, width), across(ay, dy, first + height));
            for py in y0.max(first)..y1 {
                let from = (py - first) * width;
                let Some(row) = pixels.get_mut(from + x0..from + x1) else { break };
                let fy = py as f32 + 0.5 - ay;
                for (px, pixel) in (x0..).zip(row) {
                    let fx = px as f32 + 0.5 - ax;
                    let t = if long > 0.0 { (fx * dx + fy * dy) / long } else { 0.0 };
                    // What lies behind a part is the one before's, but at the very start.
                    if (t < k0 && (i, k) != (0, 0)) || !(over || pixel.alpha() == 0) {
                        continue;
                    }
                    let beyond = if t < 0.0 {
                        -t
                    } else if i + 2 == run.len() {
                        t - 1.0
                    } else {
                        0.0
                    };
                    if beyond * long.sqrt() > past {
                        continue;
                    }
                    let t = t.clamp(0.0, 1.0);
                    if (fx - dx * t).powi(2) + (fy - dy * t).powi(2) <= reach * reach {
                        let at = w[0].2 + (w[1].2 - w[0].2) * t;
                        *pixel = shades[(at * 255.0).round().clamp(0.0, 255.0) as usize];
                    }
                }
            }
        }
    }
}

/// The part of the canvas, and of what it keeps past its edges, that `lines` drawn `reach` pixels
/// around them may cover, in whole pixels; `None` when none.
fn shown(pm: &Canvas, lines: &[Vec<At>], reach: f32) -> Option<(f32, f32, f32, f32)> {
    let past = pm.drawn_past();
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for p in lines.iter().flatten() {
        (x0, y0, x1, y1) = (x0.min(p.0), y0.min(p.1), x1.max(p.0), y1.max(p.1));
    }
    let (x0, y0) = ((x0 - reach).floor().max(-(past.left as f32)), (y0 - reach).floor().max(-(past.top as f32)));
    let x1 = (x1 + reach).ceil().min(pm.width().saturating_add(past.right) as f32);
    let y1 = (y1 + reach).ceil().min(pm.height().saturating_add(past.bottom) as f32);
    (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
}

/// For each cell of `area` that `lines` come within `reach` pixels of, the stretches of them that
/// do: stroked alone, they cover the cell as the whole lines would.
fn by_cell(lines: Vec<Vec<At>>, area: (f32, f32, f32, f32), reach: f32, cell: f32) -> BTreeMap<(u32, u32), Vec<Vec<At>>> {
    let (cols, rows) = (((area.2 - area.0) / cell).ceil(), ((area.3 - area.1) / cell).ceil());
    if cols <= 1.0 && rows <= 1.0 {
        return BTreeMap::from([((0, 0), lines)]);
    }
    let mut out: BTreeMap<(u32, u32), Vec<Vec<At>>> = BTreeMap::new();
    // Where each cell's last stretch stops, to be carried on from there.
    let mut stops: HashMap<(u32, u32), usize> = HashMap::new();
    let mut n = 0;
    for line in &lines {
        n += 1;
        for w in line.windows(2) {
            let (a, b) = (w[0], w[1]);
            let cuts = ((b.0 - a.0).abs().max((b.1 - a.1).abs()) / cell).ceil().max(1.0);
            let on = |k: f32| {
                if k >= cuts {
                    b
                } else {
                    let k = k / cuts;
                    (a.0 + (b.0 - a.0) * k, a.1 + (b.1 - a.1) * k, a.2 + (b.2 - a.2) * k)
                }
            };
            for k in 0..cuts as u32 {
                let (p, q) = (on(k as f32), on(k as f32 + 1.0));
                let of = |lo: f32, hi: f32, from: f32, most: f32| {
                    let first = ((lo - reach - from) / cell).floor().max(0.0);
                    let last = ((hi + reach - from) / cell).floor().min(most - 1.0);
                    (first <= last).then_some(first as u32..=last as u32).into_iter().flatten()
                };
                for x in of(p.0.min(q.0), p.0.max(q.0), area.0, cols) {
                    for y in of(p.1.min(q.1), p.1.max(q.1), area.1, rows) {
                        let runs = out.entry((x, y)).or_default();
                        if stops.insert((x, y), n + 1) != Some(n) || runs.is_empty() {
                            runs.push(vec![p]);
                        }
                        if let Some(run) = runs.last_mut() {
                            run.push(q);
                        }
                    }
                }
                n += 1;
            }
        }
    }
    out
}

fn add(pb: &mut PathBuilder, line: &[At]) {
    for (i, p) in line.iter().enumerate() {
        if i == 0 { pb.move_to(p.0, p.1) } else { pb.line_to(p.0, p.1) }
    }
}

/// The most dashes a line is cut into, as tiny-skia cuts one drawn in one colour: past them none
/// is drawn.
const MAX_DASHES: f32 = 1_000_000.0;

/// `line` cut into its dashes of `steps` (dash, gap, …) pixels, `start` pixels into the pattern, as
/// tiny-skia cuts it; a dash of no length is a place twice, for its caps.
fn dashes(line: &[At], steps: &[f32], start: f32) -> Vec<Vec<At>> {
    let period: f32 = steps.iter().sum();
    let length = |w: &[At]| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1);
    let many = line.windows(2).map(length).sum::<f32>() / period * steps.len() as f32 / 2.0;
    let (true, Some(first)) = (period > 0.0 && many <= MAX_DASHES, line.first()) else { return Vec::new() };
    // The step the line starts in, and what is left of it.
    let (mut step, mut left) = (0, start.rem_euclid(period));
    while step + 1 < steps.len() && (left > steps[step] || (left == steps[step] && left > 0.0)) {
        left -= steps[step];
        step += 1;
    }
    left = (steps[step] - left).max(0.0);
    let mut out = Vec::new();
    let mut dash = if step % 2 == 0 { vec![*first] } else { Vec::new() };
    for w in line.windows(2) {
        let long = length(w);
        let mut on = 0.0;
        while long > 0.0 && left < long - on {
            on += left;
            let t = on / long;
            let p = (w[0].0 + (w[1].0 - w[0].0) * t, w[0].1 + (w[1].1 - w[0].1) * t, w[0].2 + (w[1].2 - w[0].2) * t);
            step = (step + 1) % steps.len();
            left = steps[step];
            if step % 2 == 0 {
                dash = vec![p];
            } else {
                dash.push(p);
                out.push(std::mem::take(&mut dash));
            }
        }
        left -= long - on;
        if !dash.is_empty() {
            dash.push(w[1]);
        }
    }
    out.extend((dash.len() > 1).then_some(dash));
    out
}

/// How far past its start a closed line goes on, in pixels: enough for its first corner to be
/// joined as its others are, not capped.
const JOINED: f64 = 0.5;

/// A path of straight lines as its polylines, a closed one ending just past where it starts.
fn polylines(path: &Path) -> Vec<Vec<(f64, f64)>> {
    let mut out: Vec<Vec<(f64, f64)>> = Vec::new();
    for s in path.segments() {
        match s {
            PathSegment::MoveTo(p) => out.push(vec![(p.x.into(), p.y.into())]),
            PathSegment::LineTo(p) | PathSegment::QuadTo(_, p) | PathSegment::CubicTo(_, _, p) => {
                out.last_mut().into_iter().for_each(|l| l.push((p.x.into(), p.y.into())));
            }
            PathSegment::Close => {
                let Some(l) = out.last_mut() else { continue };
                let Some(&a) = l.first() else { continue };
                l.push(a);
                let next = l.iter().map(|b| (b.0 - a.0, b.1 - a.1)).find(|d| d.0.hypot(d.1) > JOINED);
                l.extend(next.map(|(dx, dy)| (a.0 + dx / dx.hypot(dy) * JOINED, a.1 + dy / dx.hypot(dy) * JOINED)));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
