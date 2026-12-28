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

/// About how many pieces a section over the ground is cut into, so that it bends with the frame's
/// projection, besides its own vertices.
const PATH_PIECES: f64 = 256.0;

/// A section's places over the ground, with points between them, evenly in longitude/latitude
/// (as `profile.create` runs a line): each leg the short way round, its longitudes running on
/// from the one before.
pub(super) fn path_points(path: &[Coord]) -> Vec<Coord> {
    let step = |a: Coord, b: Coord| Coord::new(rustgis_geom::fold_lon(b.x - a.x), b.y - a.y);
    let total: f64 = path.windows(2).filter_map(|w| if let [a, b] = w { Some(step(*a, *b)) } else { None }).map(|d| d.x.hypot(d.y)).sum();
    let mut out: Vec<Coord> = path.first().copied().into_iter().collect();
    for w in path.windows(2) {
        let ([a, b], Some(from)) = (w, out.last().copied()) else { continue };
        let d = step(*a, *b);
        let pieces = if total > 0.0 { (d.x.hypot(d.y) / total * PATH_PIECES).ceil().max(1.0) as usize } else { 1 };
        out.extend((1..=pieces).map(|i| {
            let t = i as f64 / pieces as f64;
            Coord::new(from.x + d.x * t, from.y + d.y * t)
        }));
    }
    out
}

/// A frame's outline as drawn, in its points, its sides listed by the rows of the frame they reach,
/// so that a long section is checked against a layer's polygons without reading every side each time.
struct Bounds {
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
    section_traces(map, cam, size, shape, std::slice::from_ref(line)).pop().unwrap_or(Err(TOO_SHORT))
}

/// [`section_trace`] of each of a frame's section lines, its outline read once for them all, and only
/// for one over the ground.
pub(super) fn section_traces<'a>(
    map: &Map,
    cam: &rustgis_map::Camera,
    size: (f64, f64),
    shape: Drawn,
    lines: impl IntoIterator<Item = &'a SectionLine>,
) -> Vec<Result<Vec<(f64, f64)>, &'static str>> {
    let bounds = std::cell::OnceCell::new();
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

/// A section line its frame doesn't draw ([`section_ends`]).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SectionGap {
    pub frame: u32,
    pub frame_name: String,
    pub section: String,
    pub why: &'static str,
}

/// The section lines of `layout`'s visible frames they don't draw, as the page is now: those
/// [`section_ends`] gives no ends for, and every one of a frame whose map is missing.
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
        // The polygons that shape it, as it is drawn: only a section over the ground asks for them.
        let rings =
            shown.as_ref().filter(|_| sections.iter().any(|s| s.line.path().is_some())).and_then(|(m, cam)| shape_rings(m, e, *cam));
        let drawn = match (&rings, shape) {
            (Some(rings), _) => Drawn::Rings(rings),
            (None, FrameShape::Layer { .. }) => Drawn::Shape(&FrameShape::Rectangle),
            (None, shape) => Drawn::Shape(shape),
        };
        let whys: Vec<Option<&'static str>> = match &shown {
            Some((m, cam)) => section_traces(m, cam, size, drawn, sections.iter().map(|s| &s.line)).into_iter().map(Result::err).collect(),
            None => vec![Some("its frame's map is missing"); sections.len()],
        };
        gaps.extend(sections.iter().zip(whys).filter_map(|(s, why)| {
            let why = why?;
            Some(SectionGap { frame: e.id, frame_name: e.name.clone(), section: s.name.clone(), why })
        }));
    }
    gaps
}

/// What an export of `pages` pages says of the section lines not drawn, each with the pages it is
/// missing from, by reason: one notice, the lines counted, the first ten named; `None` for none.
pub fn sections_notice(gaps: &BTreeMap<SectionGap, usize>, pages: usize) -> Option<String> {
    if gaps.is_empty() {
        return None;
    }
    // A line can be missing for one reason on some pages and another on others: one line still.
    let mut lines: BTreeMap<(u32, &str, &str), Vec<String>> = BTreeMap::new();
    for (g, on) in gaps {
        let on = if pages > 1 { format!(" on {on} of {pages} pages") } else { String::new() };
        lines.entry((g.frame, &g.frame_name, &g.section)).or_default().push(format!("{on}: {}", g.why));
    }
    let named = lines.iter().take(10).map(|((frame, name, section), why)| format!("'{section}' of {name} ({frame}){}", why.join(",")));
    let mut named = named.collect::<Vec<_>>().join("; ");
    if lines.len() > 10 {
        named.push_str(&format!("; and {} more", lines.len() - 10));
    }
    Some(format!("{} section line(s) not drawn: {named}", lines.len()))
}

/// The size of a section's name at its ends, in points.
pub(super) const SECTION_NAME_PT: f32 = 8.0;
/// The least share of [`SECTION_NAME_PT`] a line too short for both its names draws them at.
const SECTION_NAME_LEAST: f32 = 0.4;

/// A frame's section lines, each from end to end with its name in a box of its colour at both (A
/// and A'), just inside them and wholly in the frame; on a line too short for both at their size,
/// smaller (down to [`SECTION_NAME_LEAST`] of it), each clear of the other. Gives the names drawn, as [`plan_grid`]
/// gives its labels, each with the edge the credit treats it as: a vertical line's names and a
/// horizontal line's right one as right labels, which it goes left of (above, where it can't), and
/// a horizontal line's left one as a bottom label, which it goes above.
pub(super) fn draw_sections(pm: &mut Canvas, sections: &[(&Section, Vec<(f64, f64)>)], ppp: f64) -> Vec<(Edge, [f32; 4])> {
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
    for (s, trace) in sections {
        let at = |p: &(f64, f64)| (p.0 as f32 * k, p.1 as f32 * k);
        let (Some(a), Some(b)) = (trace.first().map(at), trace.last().map(at)) else { continue };
        let free = s.line.path().is_some();
        let vertical = matches!(s.line, SectionLine::Vertical(_));
        // Half a name's box along the line, its text `px` pixels.
        let half_along =
            |px: f32, name: &str| if vertical { px * 0.8 } else { (text::measure(name, px / 1.33, true) / 2.0 + px * 0.35).max(px * 0.8) };
        let names = [s.name.clone(), format!("{}'", s.name)];
        let length = if free {
            trace.windows(2).map(|w| if let [p, q] = w { (q.0 - p.0).hypot(q.1 - p.1) as f32 * k } else { 0.0 }).sum()
        } else {
            (b.0 - a.0).max(b.1 - a.1)
        };
        // Each name takes a point at its end and its box's length: smaller where both don't fit.
        let full = SECTION_NAME_PT * 1.33 * k;
        let boxes_long = names.iter().map(|n| 2.0 * half_along(full, n)).sum::<f32>();
        let px = full * ((length - 2.0 * k) / boxes_long).clamp(SECTION_NAME_LEAST, 1.0);
        // Dark on a light colour, or one the map shows through, else white.
        let [r, g, b_, alpha] = s.color.0.map(f32::from);
        let ink = if alpha < 128.0 || 0.299 * r + 0.587 * g + 0.114 * b_ > 150.0 { INK } else { Rgba::rgb(255, 255, 255) };
        let [first, second] = names;
        let boxes = [(a, 1.0, first), (b, -1.0, second)];
        for ((x, y), inward, name) in boxes {
            let hh = px * 0.8;
            let hw = (text::measure(&name, px / 1.33, true) / 2.0 + px * 0.35).max(hh);
            // Inside the end by a point, but never past the line's middle.
            let inset = inward * (k + if vertical { hh } else { hw }).min(length / 2.0);
            // Across the line, the whole box inside the frame too.
            let (cx, cy) = if free {
                // Along the line as it leaves this end, the first point clear of it.
                let far = |p: &(f64, f64)| {
                    let (px, py) = at(p);
                    (px - x).hypot(py - y) >= hw.max(hh)
                };
                let toward = if inward > 0.0 { trace.iter().find(|p| far(p)) } else { trace.iter().rev().find(|p| far(p)) };
                let (tx, ty) = toward.map_or(if inward > 0.0 { b } else { a }, at);
                let d = (tx - x).hypot(ty - y);
                let (ux, uy) = if d > 0.0 { ((tx - x) / d, (ty - y) / d) } else { (inward, 0.0) };
                let inset = (k + ux.abs() * hw + uy.abs() * hh).min(length / 2.0);
                (inside(x + ux * inset, hw, fw), inside(y + uy * inset, hh, fh))
            } else if vertical {
                (inside(x, hw, fw), y + inset)
            } else {
                (x + inset, inside(y, hh, fh))
            };
            if let Some(path) = Rect::from_ltrb(cx - hw, cy - hh, cx + hw, cy + hh).and_then(|r| rounded_rect(r, hh)) {
                pm.fill_path(&path, &paint(s.color, 1.0), FillRule::Winding, Transform::identity(), None);
            }
            text::text_at(pm, &name, cx, cy, px, ink, true, text::Align::Center, false);
            // Section names lie anywhere in the frame, not only along its edges as a grid's labels
            // do, so the credit keeps clear of every one, whichever end it is.
            // A vertical line's two names are one above the other: going left clears both, where
            // going above one can meet the other.
            // Over the ground, by the half of the frame it is in.
            let right = if free { cx > fw / 2.0 } else { vertical || inward < 0.0 };
            let edge = if right { Edge::Right } else { Edge::Bottom };
            drawn.push((edge, [(cx - hw) / k, (cy - hh) / k, (cx + hw) / k, (cy + hh) / k]));
        }
    }
    drawn
}
