//! A map frame's section lines (#2863): where each runs across its frame, what isn't drawn and
//! why, and the lines with their names.

use super::*;

/// A section line's ends in its frame's points, from its left or top.
pub type SectionEnds = [(f64, f64); 2];

/// The globe a frame `w` × `h` points shows, if its map is on one.
fn section_globe(map: &Map, cam: &rustgis_map::Camera, (w, h): (f64, f64)) -> Option<rustgis_map::globe::Globe> {
    map.projection.is_globe().then(|| rustgis_map::globe::Globe::new(cam, w, h))
}

/// Where the place `at` is on a frame `w` × `h` points, in its points; on a map whose world
/// repeats, the copy nearest the frame's middle. `None` where the frame's map can't show it.
fn section_px(
    map: &Map,
    cam: &rustgis_map::Camera,
    globe: Option<&rustgis_map::globe::Globe>,
    (w, h): (f64, f64),
    mut at: Coord,
) -> Option<(f64, f64)> {
    if let Some(mid) = map.to_lonlat(cam.center).filter(|c| c.x.is_finite()) {
        at.x += 360.0 * ((mid.x - at.x) / 360.0).round();
    }
    match globe {
        Some(g) => g.forward(at),
        // A projection that holds a place to its reach (Web Mercator past 85.05°) gives another
        // place, back: that one isn't the frame's to show.
        None => {
            map.to_map(at).filter(|&m| map.to_lonlat(m).is_none_or(|back| same_place(back, at))).and_then(|m| cam.try_to_screen(m, w, h))
        }
    }
    .filter(|(x, y)| x.is_finite() && y.is_finite())
}

/// `line` moved `by` points across itself (down, or right for a vertical one) on a frame drawn as
/// for [`section_ends`], and its ends there. Its place keeps where it is along the line; where that
/// isn't in the frame's shape there, it goes to `along` points from the frame's left (or top).
/// `None` where the frame would not draw the line there.
pub fn section_moved(
    map: &Map,
    cam: &rustgis_map::Camera,
    (w, h): (f64, f64),
    shape: &FrameShape,
    line: &SectionLine,
    by: f64,
    along: f64,
) -> Option<(SectionLine, SectionEnds)> {
    // One over the ground keeps its places: nothing to move.
    if line.path().is_some() {
        return None;
    }
    let globe = section_globe(map, cam, (w, h));
    let vertical = matches!(line, SectionLine::Vertical(_));
    let swap = |(x, y): (f64, f64)| if vertical { (y, x) } else { (x, y) };
    let (own, across) = swap(section_px(map, cam, globe.as_ref(), (w, h), line.at())?);
    let to = across + by;
    [own, along].into_iter().find_map(|along| {
        let (x, y) = swap((along, to));
        let at = match &globe {
            Some(g) => g.inverse(x, y),
            None => cam.try_to_map(x, y, w, h).and_then(|m| map.to_lonlat(m)),
        }?;
        let at = Coord::new((at.x + 180.0).rem_euclid(360.0) - 180.0, at.y);
        if !at.x.is_finite() || !(-90.0..=90.0).contains(&at.y) {
            return None;
        }
        let moved = line.through(at);
        let ends = section_ends(map, cam, (w, h), shape, &moved).ok()?;
        // Where the projection has no such place, its inverse can give one that is drawn elsewhere.
        ((swap(ends[0]).1 - to).abs() < 0.5).then_some((moved, ends))
    })
}

const NOT_SHOWN: &str = "its place isn't one the frame's map shows";
const TOO_SHORT: &str = "it has fewer than two places";
const TORN: &str = "it crosses the edge where the frame's map is cut";

/// A frame's outline as drawn, in its points, its sides listed by the rows of the frame they reach,
/// so that a long section is checked against a layer's polygons without reading every side each time.
pub(super) struct Bounds {
    sides: Vec<[(f64, f64); 2]>,
    rows: Vec<Vec<usize>>,
    top: f64,
    height: f64,
}

/// The most rows [`Bounds`] lists its sides by.
const BOUNDS_ROWS: usize = 64;

impl Bounds {
    /// The outline of `shape` on a frame `w` × `h` points.
    fn new(shape: Drawn, (w, h): (f64, f64)) -> Bounds {
        let (bw, bh) = if matches!(shape, Drawn::Shape(FrameShape::Circle)) { (w.min(h), w.min(h)) } else { (w, h) };
        let place = |&(u, v): &(f64, f64)| ((w - bw) / 2.0 + u * bw, (h - bh) / 2.0 + v * bh);
        let mut sides: Vec<[(f64, f64); 2]> = Vec::new();
        let mut ring = |r: &[(f64, f64)]| {
            sides.extend(r.iter().zip(r.iter().cycle().skip(1)).map(|(a, b)| [place(a), place(b)]));
        };
        match shape {
            // (Drawn as true curves: finer than `outline`'s corners, within a thousandth of a point.)
            Drawn::Shape(FrameShape::Circle | FrameShape::Ellipse) => {
                let turn = |i: usize| i as f64 / 1024.0 * std::f64::consts::TAU;
                ring(&(0..1024).map(turn).map(|t| (0.5 + 0.5 * t.cos(), 0.5 + 0.5 * t.sin())).collect::<Vec<_>>());
            }
            Drawn::Shape(s) => ring(&s.outline()),
            Drawn::Rings(rings) => rings.iter().for_each(|r| ring(r)),
        }
        let (top, bottom) = sides.iter().flatten().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| (a.min(p.1), b.max(p.1)));
        let count = (sides.len() / 8).clamp(1, BOUNDS_ROWS);
        let mut out = Bounds { sides, rows: vec![Vec::new(); count], top, height: ((bottom - top) / count as f64).max(1e-9) };
        for (i, [a, b]) in out.sides.iter().enumerate() {
            let (first, last) = (out.row(a.1.min(b.1)), out.row(a.1.max(b.1)));
            out.rows.iter_mut().take(last + 1).skip(first).for_each(|r| r.push(i));
        }
        out
    }

    fn row(&self, y: f64) -> usize {
        (((y - self.top) / self.height).max(0.0) as usize).min(self.rows.len().saturating_sub(1))
    }

    fn reaching(&self, first: usize, last: usize) -> impl Iterator<Item = &[(f64, f64); 2]> {
        self.rows.iter().take(last + 1).skip(first).flatten().filter_map(|i| self.sides.get(*i))
    }

    /// Whether the outline holds a point, by its winding number, as the shape is filled; a point on
    /// the edge counts either side.
    fn holds(&self, (x, y): (f64, f64)) -> bool {
        let row = self.row(y);
        let winding: i32 = self
            .reaching(row, row)
            .filter(|[a, b]| (a.1 <= y) != (b.1 <= y) && a.0 + (y - a.1) / (b.1 - a.1) * (b.0 - a.0) <= x)
            .map(|[a, _]| if a.1 <= y { 1 } else { -1 })
            .sum();
        winding != 0
    }

    /// Whether it holds the straight piece from `p` to `q`, whose ends it holds: each stretch
    /// between the outline's sides it crosses.
    fn holds_piece(&self, p: (f64, f64), q: (f64, f64)) -> bool {
        let (dx, dy) = (q.0 - p.0, q.1 - p.1);
        let mut cuts = vec![0.0, 1.0];
        cuts.extend(self.reaching(self.row(p.1.min(q.1)), self.row(p.1.max(q.1))).filter_map(|[a, b]| {
            let (ex, ey) = (b.0 - a.0, b.1 - a.1);
            let across = dx * ey - dy * ex;
            let t = ((a.0 - p.0) * ey - (a.1 - p.1) * ex) / across;
            let u = ((a.0 - p.0) * dy - (a.1 - p.1) * dx) / across;
            ((0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u)).then_some(t)
        }));
        cuts.sort_by(f64::total_cmp);
        // (Stretches under a millionth of a point are the two sides of one corner.)
        let least = 1e-6 / dx.hypot(dy).max(1e-6);
        cuts.windows(2).all(|w| {
            let [a, b] = w else { return true };
            let t = (a + b) / 2.0;
            b - a <= least || self.holds((p.0 + dx * t, p.1 + dy * t))
        })
    }

    /// Whether it holds a whole box: its corners, its sides, and both sides of any of the outline
    /// within it, which is then a border between polygons and not a hole smaller than the box.
    fn holds_box(&self, b: NameBox) -> bool {
        let corners = [(b.x0, b.y0), (b.x1, b.y0), (b.x1, b.y1), (b.x0, b.y1)];
        let within = |p: &(f64, f64)| p.0 > b.x0 && p.0 < b.x1 && p.1 > b.y0 && p.1 < b.y1;
        corners.iter().all(|&c| self.holds(c))
            && corners.iter().zip(corners.iter().cycle().skip(1)).all(|(&p, &q)| self.holds_piece(p, q))
            && self.reaching(self.row(b.y0), self.row(b.y1)).filter(|[p, _]| within(p)).all(|[p, q]| {
                // Just off the side, by its first end.
                let (dx, dy) = (q.0 - p.0, q.1 - p.1);
                let long = dx.hypot(dy);
                let (off, on) = (1e-3 / long, (1e-3 / long).min(0.5));
                let at = |k: f64| self.holds((p.0 + dx * on - dy * off * k, p.1 + dy * on + dx * off * k));
                long <= 0.0 || (at(1.0) && at(-1.0))
            })
    }
}

/// Where `line` is drawn on a frame `w` × `h` points, from its A end: the two ends of one straight
/// on the page ([`section_ends`]), or the places of one over the ground (#5194) as the frame's
/// projection puts them, drawn only when all of it is within the frame's `shape` as drawn, a layer's
/// polygons included.
pub(super) fn section_trace(
    map: &Map,
    cam: &rustgis_map::Camera,
    size: (f64, f64),
    shape: Drawn,
    line: &SectionLine,
) -> Result<Vec<(f64, f64)>, &'static str> {
    section_traces(map, cam, size, shape, std::slice::from_ref(line), &Default::default()).pop().unwrap_or(Err(TOO_SHORT))
}

/// [`section_trace`] of each of a frame's section lines, its outline read once for them all, into
/// `bounds`, and only for one over the ground.
pub(super) fn section_traces<'a>(
    map: &Map,
    cam: &rustgis_map::Camera,
    size: (f64, f64),
    shape: Drawn,
    lines: impl IntoIterator<Item = &'a SectionLine>,
    bounds: &std::cell::OnceCell<Bounds>,
) -> Vec<Result<Vec<(f64, f64)>, &'static str>> {
    let within = || bounds.get_or_init(|| Bounds::new(shape, size));
    lines.into_iter().map(|line| trace_within(map, cam, size, shape, line, within)).collect()
}

fn trace_within<'b>(
    map: &Map,
    cam: &rustgis_map::Camera,
    (w, h): (f64, f64),
    shape: Drawn,
    line: &SectionLine,
    within: impl Fn() -> &'b Bounds,
) -> Result<Vec<(f64, f64)>, &'static str> {
    let Some(path) = line.path() else {
        // (One straight on the page is cut by the mask of a frame shaped by a layer's polygons.)
        let shape = if let Drawn::Shape(shape) = shape { shape } else { &FrameShape::Rectangle };
        return section_ends(map, cam, (w, h), shape, line).map(Vec::from);
    };
    let mut points = path_points(path);
    if points.len() < 2 {
        return Err(TOO_SHORT);
    }
    // On a world that repeats, the whole line in the copy nearest the frame's middle, never torn.
    if let (Some(mid), Some(first)) = (map.to_lonlat(cam.center).filter(|c| c.x.is_finite()), points.first().copied()) {
        let turns = 360.0 * ((mid.x - first.x) / 360.0).round();
        points.iter_mut().for_each(|p| p.x += turns);
    }
    let globe = section_globe(map, cam, (w, h));
    let place = |at: Coord| {
        match &globe {
            Some(g) => g.forward(at),
            // (A place the projection holds to its reach is drawn elsewhere: not shown, as in
            // `section_px`.)
            None => map
                .to_map(at)
                .filter(|&m| map.to_lonlat(m).is_none_or(|back| same_place(back, at)))
                .and_then(|m| cam.try_to_screen(m, w, h)),
        }
        .filter(|(x, y)| x.is_finite() && y.is_finite())
    };
    let trace: Vec<(f64, f64)> = points.iter().map(|&at| place(at)).collect::<Option<_>>().ok_or(NOT_SHOWN)?;
    // Where a world projection's map is cut, a piece's two ends are drawn at its two sides, and
    // its middle by one of them.
    let whole = |((a, b), (p, q)): ((&Coord, &Coord), (&(f64, f64), &(f64, f64)))| {
        place(Coord::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0))
            .is_some_and(|m| (m.0 - (p.0 + q.0) / 2.0).hypot(m.1 - (p.1 + q.1) / 2.0) <= 1.0 + (q.0 - p.0).hypot(q.1 - p.1) / 4.0)
    };
    if globe.is_none() && !points.iter().zip(points.iter().skip(1)).zip(trace.iter().zip(trace.iter().skip(1))).all(whole) {
        return Err(TORN);
    }
    let bounds = within();
    let pieces = trace.iter().zip(trace.iter().skip(1));
    if !trace.iter().all(|&p| bounds.holds(p)) || !pieces.into_iter().all(|(&p, &q)| bounds.holds_piece(p, q)) {
        return Err("it runs outside the frame");
    }
    Ok(trace)
}

/// Where `line` is drawn on a frame `w` × `h` points showing `map` through `cam`, within its
/// `shape`: its ends, the outermost of where it meets the shape's outline (#2863). It is straight
/// on the page whatever the frame's projection or bearing. On a tilted frame or the globe it runs
/// through the place as the frame's grid puts it there (on the ground, without its relief), only as
/// far as there is ground along it, to the horizon or the globe's limb; what it crosses there is no
/// straight section of the ground. `Err` says why it isn't drawn: its place is outside the frame,
/// or one the frame's map can't show (behind the globe or the eye, or outside its projection).
pub fn section_ends(
    map: &Map,
    cam: &rustgis_map::Camera,
    (w, h): (f64, f64),
    shape: &FrameShape,
    line: &SectionLine,
) -> Result<SectionEnds, &'static str> {
    if line.path().is_some() {
        let trace = section_trace(map, cam, (w, h), Drawn::Shape(shape), line)?;
        return Ok([trace.first().copied().ok_or(TOO_SHORT)?, trace.last().copied().ok_or(TOO_SHORT)?]);
    }
    let globe = section_globe(map, cam, (w, h));
    let (px, py) = section_px(map, cam, globe.as_ref(), (w, h), line.at()).ok_or(NOT_SHOWN)?;
    // Along the line and across it: a vertical line is worked out with the axes swapped.
    let vertical = matches!(line, SectionLine::Vertical(_));
    let swap = |(x, y): (f64, f64)| if vertical { (y, x) } else { (x, y) };
    let (along, across) = swap((px, py));
    // Where the line meets the shape's outline, and which way the outline crosses it there: the
    // place is inside as the shape is filled, by its winding number. A circle is as wide as the
    // shorter side ([`shape_path`]).
    let (bw, bh) = if *shape == FrameShape::Circle { (w.min(h), w.min(h)) } else { (w, h) };
    let outline: Vec<(f64, f64)> =
        shape.outline().into_iter().map(|(u, v)| swap(((w - bw) / 2.0 + u * bw, (h - bh) / 2.0 + v * bh))).collect();
    let mut meets: Vec<(f64, i32)> = Vec::new();
    for (a, b) in outline.iter().zip(outline.iter().cycle().skip(1)) {
        if (a.1 <= across) != (b.1 <= across) {
            meets.push((a.0 + (across - a.1) / (b.1 - a.1) * (b.0 - a.0), if a.1 <= across { 1 } else { -1 }));
        }
    }
    let inside = meets.iter().filter(|m| m.0 <= along).map(|m| m.1).sum::<i32>() != 0;
    let (from, to) = meets.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), m| (lo.min(m.0), hi.max(m.0)));
    if !inside || from >= to {
        return Err("its place is outside the frame");
    }
    let ground = |along: f64| {
        let (x, y) = swap((along, across));
        match &globe {
            Some(g) => g.inverse(x, y).is_some(),
            None => cam.pitch.abs() <= 1e-9 || cam.try_to_map(x, y, w, h).is_some(),
        }
    };
    // The ground along the line is in one piece, which holds the place: 24 halvings find its end.
    let reach = |end: f64| {
        let (mut on, mut off) = (along, end);
        if ground(end) {
            return end;
        }
        for _ in 0..24 {
            let mid = (on + off) / 2.0;
            *(if ground(mid) { &mut on } else { &mut off }) = mid;
        }
        on
    };
    Ok([swap((reach(from), across)), swap((reach(to), across))])
}

/// Whether `back`, `at` taken there and back through a projection, is `at`: its longitude a
/// whole turn apart aside, and any at a pole.
fn same_place(back: Coord, at: Coord) -> bool {
    let turns = ((back.x - at.x) / 360.0).round() * 360.0;
    (back.y - at.y).abs() < 1e-6 && (at.y.abs() > 90.0 - 1e-6 || (back.x - turns - at.x).abs() < 1e-6)
}

/// How many samples of a line straight on the page its ticks' ground distances are measured by.
const TICK_SAMPLES: usize = 256;

/// The tick marks of a section (#5194): each mark's place on the frame and the unit vector across
/// the line there, and how many past [`MAX_SECTION_TICKS`] are left out.
pub(super) type SectionTicks = (Vec<((f64, f64), (f64, f64))>, usize);

/// Where the ticks of `section` go on its `trace` ([`section_trace`]): every so many km of ground
/// from its A end, on the WGS 84 ellipsoid; none for a section without them. `Err` says why they
/// can't be placed.
pub(super) fn section_ticks(
    map: &Map,
    cam: &rustgis_map::Camera,
    (w, h): (f64, f64),
    section: &Section,
    trace: &[(f64, f64)],
) -> Result<SectionTicks, &'static str> {
    const OFF_GROUND: &str = "it runs off the ground of the frame's projection";
    let Some(step) = section.ticks.map(|km| km * 1000.0).filter(|s| s.is_finite() && *s > 0.0) else { return Ok((Vec::new(), 0)) };
    // (A line over the ground is drawn through its `path_points`, whose distances are kept.)
    if let Some(path) = section.line.path() {
        return Ok(ticks_along(&path_metres(path), trace, step));
    }
    let (Some(a), Some(b)) = (trace.first(), trace.last()) else { return Ok((Vec::new(), 0)) };
    let globe = section_globe(map, cam, (w, h));
    let at = |i: usize| {
        let t = i as f64 / TICK_SAMPLES as f64;
        (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
    };
    let ground = |(x, y): (f64, f64)| match &globe {
        Some(g) => g.inverse(x, y),
        None => cam.try_to_map(x, y, w, h).and_then(|m| map.to_lonlat(m)).filter(|c| c.x.is_finite() && c.y.is_finite()),
    };
    let drawn: Vec<(f64, f64)> = (0..=TICK_SAMPLES).map(at).collect();
    let places: Vec<Coord> = drawn.iter().map(|&p| ground(p)).collect::<Option<_>>().ok_or(OFF_GROUND)?;
    let pieces = places.iter().zip(places.iter().skip(1)).scan(0.0, |total, (p, q)| {
        *total += rustgis_geom::wgs84_distance_m(*p, *q);
        Some(*total)
    });
    let metres: Vec<f64> = std::iter::once(0.0).chain(pieces).collect();
    Ok(ticks_along(&metres, &drawn, step))
}

/// How many ticks `step` metres apart a line `total` metres long has, one it ends on counted.
pub(super) fn tick_count(total: f64, step: f64) -> usize {
    (total / step * (1.0 + 1e-9)).floor().max(0.0) as usize
}

/// The marks every `step` metres along a line drawn through `drawn`, `metres` from A at each place.
fn ticks_along(metres: &[f64], drawn: &[(f64, f64)], step: f64) -> SectionTicks {
    let all = tick_count(metres.last().copied().unwrap_or(0.0), step);
    let marks = (1..=all.min(MAX_SECTION_TICKS)).filter_map(|i| {
        let d = i as f64 * step;
        let j = metres.partition_point(|m| *m < d).clamp(1, metres.len().saturating_sub(1).max(1));
        let (from, to, a, b) = (metres.get(j - 1)?, metres.get(j)?, drawn.get(j - 1)?, drawn.get(j)?);
        let t = if to > from { ((d - from) / (to - from)).clamp(0.0, 1.0) } else { 0.0 };
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let long = dx.hypot(dy);
        let across = if long > 0.0 { (-dy / long, dx / long) } else { (0.0, 1.0) };
        Some(((a.0 + dx * t, a.1 + dy * t), across))
    });
    (marks.collect(), all.saturating_sub(MAX_SECTION_TICKS))
}

/// Half a tick mark's length across its section line, in points.
const TICK_HALF_PT: f64 = 3.0;

/// The sections' tick marks, in their lines' colours; drawn under their names.
pub(super) fn draw_section_ticks(pm: &mut Canvas, map: &Map, view: &View, sections: &[(&Section, Vec<(f64, f64)>)], ppp: f64) {
    let size = (view.width, view.height);
    for (s, trace) in sections {
        // (What can't be placed is said by `sections_not_drawn`.)
        let Ok((marks, _)) = section_ticks(map, &view.camera, size, s, trace) else { continue };
        let mut pb = PathBuilder::new();
        for ((x, y), (nx, ny)) in marks {
            pb.move_to(((x - nx * TICK_HALF_PT) * ppp) as f32, ((y - ny * TICK_HALF_PT) * ppp) as f32);
            pb.line_to(((x + nx * TICK_HALF_PT) * ppp) as f32, ((y + ny * TICK_HALF_PT) * ppp) as f32);
        }
        if let Some(path) = pb.finish() {
            let stroke = Stroke { width: (s.width.max(0.75) * ppp) as f32, ..Stroke::default() };
            pm.stroke_path(&path, &paint(s.color, 1.0), &stroke, Transform::identity(), None);
        }
    }
}

/// What of a section's ticks ([`Section::ticks`]) its frame leaves out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TickGap {
    /// So many past [`MAX_SECTION_TICKS`].
    Past(usize),
    /// All of them, for [`SectionGap::why`].
    All,
}

/// A section line its frame doesn't draw ([`section_ends`]), or draws with ticks left out.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SectionGap {
    pub frame: u32,
    pub frame_name: String,
    pub section: String,
    pub why: &'static str,
    /// Whether the line is drawn, and only its names aren't.
    pub names_only: bool,
    /// Drawn, what is left out of its ticks; `None` for a line not drawn.
    pub ticks: Option<TickGap>,
}

/// The section lines of `layout`'s visible frames they don't draw, as the page is now: those
/// [`section_ends`] gives no ends for, and every one of a frame whose map is missing; and those over
/// the ground drawn without their names, which have no room ([`names_over_ground`]).
pub fn sections_not_drawn(layout: &Layout, maps: &[Map]) -> Vec<SectionGap> {
    let mut gaps = Vec::new();
    for e in layout.elements.iter().filter(|e| e.visible) {
        let ElementKind::MapFrame { map, center, scale, bearing, pitch, shape, sections, .. } = &e.kind else { continue };
        // Most frames have none: no map to look up, no camera to build.
        if sections.is_empty() {
            continue;
        }
        let shown = map_index(maps, map).and_then(|i| maps.get(i)).map(|m| (m, frame_camera(m, *center, *scale, *bearing, *pitch)));
        let size = (e.w * PT_PER_MM, e.h * PT_PER_MM);
        // The polygons that shape it, as it is drawn.
        let rings = shown.as_ref().and_then(|(m, cam)| shape_rings(m, e, *cam));
        let drawn = match (&rings, shape) {
            (Some(rings), _) => Drawn::Rings(rings),
            (None, FrameShape::Layer { .. }) => Drawn::Shape(&FrameShape::Rectangle),
            (None, shape) => Drawn::Shape(shape),
        };
        let bounds = std::cell::OnceCell::new();
        // A line drawn can be both without its names and with ticks left out: a gap for each.
        type Why = (&'static str, bool, Option<TickGap>);
        let whys: Vec<[Option<Why>; 2]> = match &shown {
            Some((m, cam)) => section_traces(m, cam, size, drawn, sections.iter().map(|s| &s.line), &bounds)
                .into_iter()
                .zip(sections)
                .map(|(trace, s)| match trace {
                    Err(why) => [Some((why, false, None)), None],
                    Ok(trace) => {
                        let named =
                            !names_fitted(s, drawn) || names_over_ground(s, &trace, size, name_bounds(&bounds, drawn, size)).is_some();
                        let ticks = match section_ticks(m, cam, size, s, &trace) {
                            Err(why) => Some((why, false, Some(TickGap::All))),
                            Ok((_, past)) => (past > 0).then_some(("", false, Some(TickGap::Past(past)))),
                        };
                        [(!named).then_some((NO_ROOM, true, None)), ticks]
                    }
                })
                .collect(),
            None => vec![[Some(("its frame's map is missing", false, None)), None]; sections.len()],
        };
        gaps.extend(sections.iter().zip(whys).flat_map(|(s, why)| {
            why.into_iter().flatten().map(|(why, names_only, ticks)| SectionGap {
                frame: e.id,
                frame_name: e.name.clone(),
                section: s.name.clone(),
                why,
                names_only,
                ticks,
            })
        }));
    }
    gaps
}

/// What an export of `pages` pages says of the section lines not drawn, each with the pages it is
/// missing from, by reason: one notice, the lines counted, the first ten named, then as much of those
/// drawn without their names and of those drawn with ticks left out; `None` for none.
pub fn sections_notice(gaps: &BTreeMap<SectionGap, usize>, pages: usize) -> Option<rustgis_data::loss::Note> {
    let kinds = [(false, false, "not drawn"), (true, false, "drawn without names"), (false, true, "drawn with ticks left out")];
    let said: Vec<String> = kinds
        .into_iter()
        .filter_map(|(names_only, ticks, what)| {
            gaps_said(gaps.iter().filter(|(g, _)| g.names_only == names_only && g.ticks.is_some() == ticks), what, pages)
        })
        .collect();
    (!said.is_empty()).then(|| rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedSectionLine, said.join(". ")))
}

/// The part of [`sections_notice`] on the lines `what` is said of.
fn gaps_said<'a>(gaps: impl Iterator<Item = (&'a SectionGap, &'a usize)>, what: &str, pages: usize) -> Option<String> {
    // A line can be missing for one reason on some pages and another on others: one line still. (One
    // drawn without its names on some pages and not at all on others is in both parts of the notice.)
    let mut lines: BTreeMap<(u32, &str, &str), Vec<String>> = BTreeMap::new();
    for (g, on) in gaps {
        let on = if pages > 1 { format!(" on {on} of {pages} pages") } else { String::new() };
        let key = (g.frame, g.frame_name.as_str(), g.section.as_str());
        match g.ticks {
            None => lines.entry(key).or_default().push(format!("{on}: {}", g.why)),
            Some(TickGap::All) => lines.entry(key).or_default().push(format!("{on}: all, {}", g.why)),
            Some(TickGap::Past(n)) => lines.entry(key).or_default().push(format!("{on}: {n} past the first {MAX_SECTION_TICKS}")),
        }
    }
    if lines.is_empty() {
        return None;
    }
    let named = lines.iter().take(10).map(|((frame, name, section), why)| format!("'{section}' of {name} ({frame}){}", why.join(",")));
    let mut named = named.collect::<Vec<_>>().join("; ");
    if lines.len() > 10 {
        named.push_str(&format!("; and {} more", lines.len() - 10));
    }
    Some(format!("{} section line(s) {what}: {named}", lines.len()))
}

/// The size of a section's name at its ends, in points.
pub(super) const SECTION_NAME_PT: f32 = 8.0;
/// The least share of [`SECTION_NAME_PT`] a line too short for both its names draws them at.
const SECTION_NAME_LEAST: f32 = 0.4;

const NO_ROOM: &str = "the frame has no room for them near the line's ends";

/// A section's name, and the one at its other end.
fn section_names(s: &Section) -> [String; 2] {
    [s.name.clone(), format!("{}'", s.name)]
}

/// Half the width of the box of a `name` drawn `px` high.
fn name_half(name: &str, px: f32) -> f32 {
    (text::measure(name, px / 1.33, true) / 2.0 + px * 0.35).max(px * 0.8)
}

/// The box of a section's name, in its frame's points.
#[derive(Clone, Copy, Debug)]
struct NameBox {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
}

impl NameBox {
    fn around((x, y): (f64, f64), (hw, hh): (f64, f64)) -> Self {
        NameBox { x0: x - hw, y0: y - hh, x1: x + hw, y1: y + hh }
    }

    /// It less `by` on every side: a box that only touches an outline is in it.
    fn within(self, by: f64) -> NameBox {
        NameBox { x0: self.x0 + by, y0: self.y0 + by, x1: self.x1 - by, y1: self.y1 - by }
    }

    fn centre(self) -> (f64, f64) {
        ((self.x0 + self.x1) / 2.0, (self.y0 + self.y1) / 2.0)
    }

    fn meets(self, o: NameBox) -> bool {
        self.x0 < o.x1 && o.x0 < self.x1 && self.y0 < o.y1 && o.y0 < self.y1
    }
}

/// The outline names keep inside in a frame `size` points drawn as `shape`, made once in `cell`;
/// `None` for the whole box.
fn name_bounds<'b>(cell: &'b std::cell::OnceCell<Bounds>, shape: Drawn, size: (f64, f64)) -> Option<&'b Bounds> {
    (!shape.is_box()).then(|| cell.get_or_init(|| Bounds::new(shape, size)))
}

/// Whether a section's names are placed by [`names_over_ground`]: those of one over the ground, and
/// of one straight on the page in a frame of another shape than a box, which would cut them.
fn names_fitted(s: &Section, shape: Drawn) -> bool {
    s.line.path().is_some() || !shape.is_box()
}

/// Where the names of a section over the ground go, drawn along `trace` on a frame `w` × `h` points:
/// the size of their text and the box of each, whole in the frame and its `shape` ([`name_bounds`])
/// and clear of the other. Each goes just inside its end; where it can't, further along the line,
/// then beside the end, then smaller (down to [`SECTION_NAME_LEAST`]). `None` when no such places
/// are found.
fn names_over_ground(s: &Section, trace: &[(f64, f64)], (w, h): (f64, f64), shape: Option<&Bounds>) -> Option<(f32, [NameBox; 2])> {
    let names = section_names(s);
    let pieces = || trace.iter().zip(trace.iter().skip(1));
    let length: f64 = pieces().map(|(p, q)| (q.0 - p.0).hypot(q.1 - p.1)).sum();
    let full = SECTION_NAME_PT * 1.33;
    // (Those of a vertical line are one above the other.)
    let vertical = matches!(s.line, SectionLine::Vertical(_));
    let boxes_long: f32 = names.iter().map(|n| 2.0 * if vertical { full * 0.8 } else { name_half(n, full) }).sum();
    let fitted = ((length as f32 - 2.0) / boxes_long).clamp(SECTION_NAME_LEAST, 1.0);
    let back: Vec<(f64, f64)> = trace.iter().rev().copied().collect();
    let fits = |b: &NameBox| {
        b.x0 >= -1e-6 && b.y0 >= -1e-6 && b.x1 <= w + 1e-6 && b.y1 <= h + 1e-6 && shape.is_none_or(|shape| shape.holds_box(b.within(1e-3)))
    };
    [fitted, 0.8, 0.6, SECTION_NAME_LEAST].into_iter().filter(|&k| k <= fitted).find_map(|k| {
        let px = full * k;
        let half = |name: &str| (f64::from(name_half(name, px)), f64::from(px) * 0.8);
        let [first, second] = &names;
        let (first, second) = (half(first), half(second));
        let firsts = || name_places(trace, length, first, (w, h), 1.0).filter(&fits);
        let seconds = || name_places(&back, length, second, (w, h), -1.0).filter(&fits);
        // Each at its best place, or where that leaves the other none, any two that are apart; of
        // very many places, evenly some.
        let best = firsts().next()?;
        if let Some(other) = seconds().find(|p| !p.meets(best)) {
            return Some((px, [best, other]));
        }
        let some = |all: Vec<NameBox>| {
            let step = all.len().div_ceil(MOST_PLACES).max(1);
            all.into_iter().step_by(step).collect::<Vec<_>>()
        };
        let (firsts, seconds) = (some(firsts().collect()), some(seconds().collect()));
        firsts.iter().find_map(|a| Some((px, [*a, *seconds.iter().find(|b| !b.meets(*a))?])))
    })
}

/// The most places of each name tried with every one of the other's.
const MOST_PLACES: usize = 512;

/// The places tried for a name whose box is `half` as wide and high at the first end of `trace`,
/// `length` points long, the best first, each inside the frame's box where it fits there. A line
/// that never gets clear of the box is taken to leave towards `ahead` (right, or left).
fn name_places(trace: &[(f64, f64)], length: f64, half: (f64, f64), (w, h): (f64, f64), ahead: f64) -> impl Iterator<Item = NameBox> {
    let (hw, hh) = half;
    let end = trace.first().copied().unwrap_or_default();
    // Along the line as it leaves this end: towards the first point clear of it.
    let toward = trace.iter().find(|p| (p.0 - end.0).hypot(p.1 - end.1) >= hw.max(hh)).or(trace.last()).copied().unwrap_or(end);
    let d = (toward.0 - end.0).hypot(toward.1 - end.1);
    let (ux, uy) = if d > 0.0 { ((toward.0 - end.0) / d, (toward.1 - end.1) / d) } else { (ahead, 0.0) };
    // Inside the end by a point, but never past the line's middle.
    let inset = (1.0 + ux.abs() * hw + uy.abs() * hh).min(length / 2.0);
    let near = std::iter::once((end.0 + ux * inset, end.1 + uy * inset));
    // One straight on the page runs across the whole box of a frame shaped by a layer's polygons, so
    // its names go where it first has room in them, which may be past its middle.
    let far = if trace.len() == 2 { length } else { 0.0 };
    let steps = (4.0 * (hw + hh)).max(far).ceil() as usize;
    let along = points_along(trace, (1..=steps).map(move |i| inset + i as f64).take_while(move |d| *d <= length));
    let beside = (2..=6).flat_map(move |r| {
        let (rx, ry) = ((hw + 1.0) * f64::from(r) / 2.0, (hh + 1.0) * f64::from(r) / 2.0);
        (0..16).map(|i| f64::from(i) / 16.0 * std::f64::consts::TAU).map(move |t| (end.0 + rx * t.cos(), end.1 + ry * t.sin()))
    });
    let inside = |c: f64, half: f64, size: f64| if size >= 2.0 * half { c.clamp(half, size - half) } else { c };
    near.chain(along).chain(beside).map(move |(x, y)| NameBox::around((inside(x, hw, w), inside(y, hh, h)), half))
}

/// The points as far along `trace` as each of `at` (points, never less than the one before), as many
/// as it is long enough for: `trace` is walked once.
fn points_along(trace: &[(f64, f64)], at: impl Iterator<Item = f64>) -> impl Iterator<Item = (f64, f64)> {
    let mut pieces = trace.iter().zip(trace.iter().skip(1));
    let (mut piece, mut before) = (pieces.next(), 0.0);
    at.map_while(move |d| {
        loop {
            let (p, q) = piece?;
            let long = (q.0 - p.0).hypot(q.1 - p.1);
            if d - before <= long && long > 0.0 {
                let t = (d - before) / long;
                return Some((p.0 + (q.0 - p.0) * t, p.1 + (q.1 - p.1) * t));
            }
            before += long;
            piece = pieces.next();
        }
    })
}

/// A frame's section lines, each from end to end with its name in a box of its colour at both (A
/// and A'), just inside them and wholly in the frame, and for one over the ground in its `shape`
/// ([`names_over_ground`], which leaves out names that have no room); on a line too short for both at their size,
/// smaller (down to [`SECTION_NAME_LEAST`] of it), each clear of the other. `size` is the frame's in
/// points, as [`sections_not_drawn`] takes it: the canvas is rounded to whole pixels. Gives the names drawn, as [`plan_grid`]
/// gives its labels, each with the edge the credit treats it as: a vertical line's names and a
/// horizontal line's right one as right labels, which it goes left of (above, where it can't), and
/// a horizontal line's left one as a bottom label, which it goes above.
pub(super) fn draw_sections(
    pm: &mut Canvas,
    sections: &[(&Section, Vec<(f64, f64)>)],
    ppp: f64,
    size: (f64, f64),
    shape: Drawn,
) -> Vec<(Edge, [f32; 4])> {
    let k = ppp as f32;
    let (fw, fh) = (pm.width() as f32, pm.height() as f32);
    // A centre `c` of a box `half` across, inside `0..size` when the box fits there.
    let inside = |c: f32, half: f32, size: f32| if size >= 2.0 * half { c.clamp(half, size - half) } else { c };
    let mut drawn = Vec::new();
    for (s, trace) in sections {
        let mut pb = PathBuilder::new();
        for (i, &(x, y)) in trace.iter().enumerate() {
            let (x, y) = (x as f32 * k, y as f32 * k);
            if i == 0 { pb.move_to(x, y) } else { pb.line_to(x, y) }
        }
        if let Some(p) = pb.finish() {
            let stroke = dashed(Stroke { width: s.width as f32 * k, ..Stroke::default() }, s.dash.as_ref(), ppp, &p);
            pm.stroke_path(&p, &paint(s.color, 1.0), &stroke, Transform::identity(), None);
        }
    }
    // The names over every line.
    let bounds = std::cell::OnceCell::new();
    for (s, trace) in sections {
        let at = |p: &(f64, f64)| (p.0 as f32 * k, p.1 as f32 * k);
        let (Some(a), Some(b)) = (trace.first().map(at), trace.last().map(at)) else { continue };
        let fitted = names_fitted(s, shape);
        let vertical = matches!(s.line, SectionLine::Vertical(_));
        let [first, second] = section_names(s);
        let (px, places) = if fitted {
            let Some((px, places)) = names_over_ground(s, trace, size, name_bounds(&bounds, shape, size)) else { continue };
            // (The boxes as they were fitted: text measured at another size can be a little wider.)
            (px * k, places.map(|b| (b.centre(), b.x1 - b.x0)).map(|((x, y), w)| (x as f32 * k, y as f32 * k, w as f32 / 2.0 * k)))
        } else {
            // Half a name's box along the line, its text `px` pixels.
            let half_along = |px: f32, name: &str| if vertical { px * 0.8 } else { name_half(name, px) };
            let length = (b.0 - a.0).max(b.1 - a.1);
            // Each name takes a point at its end and its box's length: smaller where both don't fit.
            let full = SECTION_NAME_PT * 1.33 * k;
            let boxes_long = 2.0 * (half_along(full, &first) + half_along(full, &second));
            let px = full * ((length - 2.0 * k) / boxes_long).clamp(SECTION_NAME_LEAST, 1.0);
            // Inside the end by a point, but never past the line's middle; across the line, the whole
            // box inside the frame too.
            let place = |(x, y): (f32, f32), inward: f32, name: &str| {
                let inset = inward * (k + half_along(px, name)).min(length / 2.0);
                if vertical { (inside(x, name_half(name, px), fw), y + inset) } else { (x + inset, inside(y, px * 0.8, fh)) }
            };
            let [(ax, ay), (bx, by)] = [place(a, 1.0, &first), place(b, -1.0, &second)];
            (px, [(ax, ay, name_half(&first, px)), (bx, by, name_half(&second, px))])
        };
        // Dark on a light colour, or one the map shows through, else white.
        let [r, g, b_, alpha] = s.color.0.map(f32::from);
        let ink = if alpha < 128.0 || 0.299 * r + 0.587 * g + 0.114 * b_ > 150.0 { INK } else { Rgba::rgb(255, 255, 255) };
        let [at_first, at_second] = places;
        for ((cx, cy, hw), inward, name) in [(at_first, 1.0, first), (at_second, -1.0, second)] {
            let hh = px * 0.8;
            if let Some(path) = Rect::from_ltrb(cx - hw, cy - hh, cx + hw, cy + hh).and_then(|r| rounded_rect(r, hh)) {
                pm.fill_path(&path, &paint(s.color, 1.0), FillRule::Winding, Transform::identity(), None);
            }
            text::text_at(pm, &name, cx, cy, px, ink, true, text::Align::Center, false);
            // Section names lie anywhere in the frame, not only along its edges as a grid's labels
            // do, so the credit keeps clear of every one, whichever end it is.
            // A vertical line's two names are one above the other: going left clears both, where
            // going above one can meet the other.
            // Where [`names_over_ground`] placed it, by the half of the frame it is in.
            let right = vertical || if fitted { cx > fw / 2.0 } else { inward < 0.0 };
            let edge = if right { Edge::Right } else { Edge::Bottom };
            drawn.push((edge, [(cx - hw) / k, (cy - hh) / k, (cx + hw) / k, (cy + hh) / k]));
        }
    }
    drawn
}
