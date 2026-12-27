//! A map frame's grid: graticule, measured and MGRS lines, and their labels.

use super::*;

/// A graticule label as [`Grid::label`] writes it, with plain `'` and `"` for minutes and seconds
/// when the label font has no prime marks.
pub(super) fn grid_label(g: &Grid, v: f64, lon: bool, step: f64) -> String {
    let s = g.label(v, lon, step);
    if text::covers(&s, false) { s } else { s.replace('′', "'").replace('″', "\"") }
}

/// The most lines a graticule draws up, and across (the lines across share the budget with the
/// lines up unless a step across is set, #4019): a step that would take more is widened.
const MAX_UP_LINES: usize = 200;
const MAX_ACROSS_LINES: usize = 400;

/// A graticule's lines over `ext` (longitude/latitude), each with its label.
pub(super) fn graticule_lines(g: &Grid, ext: Extent, comma: bool, lines: &mut Vec<(Vec<Coord>, String, bool)>) {
    if ext.is_empty() {
        return;
    }
    let span = ext.width().max(ext.height());
    let step = if g.step > 0.0 {
        g.step.max(0.001)
    } else {
        *[0.01, 0.05, 0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 45.0].iter().find(|s| span / **s <= 8.0).unwrap_or(&60.0)
    };
    // A step too fine for the frame would be cut off from its bottom and left, leaving the rest bare:
    // widened to about `WIDENED_LINES` lines, as a measured grid's is, and said (#4068). Only where
    // the loops below would cut it, counting the lines as they do. With a step across of its own, each
    // way is counted and widened along its own side; without, one step serves both, which share the
    // budget, and is widened over the longer side.
    let own_y = g.step_y.filter(|y| *y > 0.0).map(|y| y.max(0.001));
    let count = |lo: f64, hi: f64, step: f64| ((hi + step * 1e-9) / step).floor() - (lo / step).floor() + 1.0;
    let (up, across) = (|s: f64| count(ext.min_x, ext.max_x, s), |s: f64| count(ext.min_y, ext.max_y, s));
    let wider = |asked: f64, along: f64| if along.is_finite() { nice_step(along * 8.0 / WIDENED_LINES, asked) } else { asked };
    let asked = step;
    let step = match own_y {
        Some(_) if up(asked) > MAX_UP_LINES as f64 => wider(asked, ext.width()),
        None if up(asked) > MAX_UP_LINES as f64 || up(asked) + across(asked) > MAX_ACROSS_LINES as f64 => wider(asked, span),
        _ => asked,
    };
    // The lines across keep the same step unless a Y step is given.
    let step_y = own_y.map_or(step, |y| if across(y) > MAX_ACROSS_LINES as f64 { wider(y, ext.height()) } else { y });
    if step > asked {
        crate::approximations::grid_step_widened(asked, step, MAX_UP_LINES, false);
    }
    if let Some(y) = own_y.filter(|y| step_y > *y) {
        crate::approximations::grid_step_widened(y, step_y, MAX_ACROSS_LINES, true);
    }
    // Lines run a little past the frame so they cross its edges rather than end on them.
    let pad = span * 0.02;
    let (lat0, lat1) = ((ext.min_y - pad).max(-89.9), (ext.max_y + pad).min(89.9));
    let (lon0, lon1) = (ext.min_x - pad, ext.max_x + pad);
    let mut n = 0;
    let mut lon = (ext.min_x / step).floor() * step;
    while lon <= ext.max_x + step * 1e-9 && n < MAX_UP_LINES {
        let pts = (0..=48).map(|i| Coord::new(lon, lat0 + (lat1 - lat0) * i as f64 / 48.0)).collect();
        lines.push((pts, decimal(grid_label(g, lon, true, step), comma), true));
        lon += step;
        n += 1;
    }
    // (A step across of its own has a count of its own, so the lines up don't cut it short; without
    // one the lines share the budget, as they always have.)
    let mut m = if g.step_y.is_some_and(|y| y > 0.0) { 0 } else { n };
    let mut lat = (ext.min_y / step_y).floor() * step_y;
    while lat <= ext.max_y + step_y * 1e-9 && m < MAX_ACROSS_LINES {
        if lat.abs() <= 90.0 {
            let pts = (0..=48).map(|i| Coord::new(lon0 + (lon1 - lon0) * i as f64 / 48.0, lat)).collect();
            lines.push((pts, decimal(grid_label(g, lat, false, step_y), comma), false));
        }
        lat += step_y;
        m += 1;
    }
}

/// The most lines a measured grid draws each way: past them its step is widened to draw at most
/// [`WIDENED_LINES`].
pub(super) const MAX_MEASURED_LINES: f64 = 100.0;
/// About how many lines a step too fine for the frame is widened to.
pub(super) const WIDENED_LINES: f64 = 50.0;

/// A measured grid's bounds and steps over a frame, in its system's units.
struct MeasuredSteps {
    ext: Extent,
    /// The step asked for, 0 when one is picked for the frame.
    given: f64,
    /// The step before a step too fine for the frame is widened, and the one drawn.
    asked: f64,
    step: f64,
    asked_y: Option<f64>,
    step_y: f64,
}

/// The steps of a measured grid over the frame whose edges are `lonlats`, in the coordinate system
/// of `tr`: `None` where none of them has a place there.
fn measured_steps(g: &Grid, tr: &rustgis_data::raster::Transformer, lonlats: &[Coord]) -> Option<MeasuredSteps> {
    let mut ext = Extent::EMPTY;
    for c in lonlats.iter().filter_map(|c| tr.from_lonlat(*c)) {
        ext.expand(c);
    }
    if ext.is_empty() || !(ext.width().is_finite() && ext.height().is_finite()) {
        return None;
    }
    let span = ext.width().max(ext.height());
    let given = g.step.clamp(0.0, rustgis_map::layout::MAX_MEASURED_STEP);
    let step = if given > 0.0 {
        given.max(rustgis_map::layout::MIN_MEASURED_STEP)
    } else if g.mgrs {
        // (At most 100 km apart, so MGRS's squares are drawn whole.)
        nice_step(span, rustgis_map::layout::MIN_MEASURED_STEP).min(100_000.0)
    } else {
        nice_step(span, rustgis_map::layout::MIN_MEASURED_STEP)
    };
    // A step too fine for the frame (a 1 m grid over a country) is widened, not drawn as a blur.
    let widen = |step: f64| if span / step > MAX_MEASURED_LINES { nice_step(span * 8.0 / WIDENED_LINES, step) } else { step };
    let asked = step;
    let step = widen(step);
    // The northings keep the same step unless a Y step is given.
    let asked_y = g.step_y.filter(|_| !g.mgrs).map(|y| y.clamp(0.0, rustgis_map::layout::MAX_MEASURED_STEP));
    let step_y = match asked_y {
        Some(y) if y > 0.0 => widen(y.max(rustgis_map::layout::MIN_MEASURED_STEP)),
        _ => step,
    };
    Some(MeasuredSteps { ext, given, asked, step, asked_y, step_y })
}

/// A measured grid's lines over the frame whose edges are `lonlats`, in the coordinate system of
/// `tr`: eastings (north–south) and northings, each back in longitude/latitude, with its label.
pub(crate) fn measured_lines(
    g: &Grid,
    tr: &rustgis_data::raster::Transformer,
    lonlats: &[Coord],
    comma: bool,
    lines: &mut Vec<(Vec<Coord>, String, bool)>,
) {
    measured_lines_saying(g, tr, lonlats, comma, lines, true);
}

/// [`measured_lines`], saying a step it widens when `say` (a step the code picked itself, as the
/// map view's, is no step asked).
pub(crate) fn measured_lines_saying(
    g: &Grid,
    tr: &rustgis_data::raster::Transformer,
    lonlats: &[Coord],
    comma: bool,
    lines: &mut Vec<(Vec<Coord>, String, bool)>,
    say: bool,
) {
    let Some(MeasuredSteps { ext, given, asked, step, asked_y, step_y }) = measured_steps(g, tr, lonlats) else { return };
    // Said of a step asked for, not of one picked for the frame (`step` 0).
    if say && given > 0.0 && step > asked {
        crate::approximations::measured_step_widened(asked, step, MAX_MEASURED_LINES as usize, false);
    }
    if let Some(y) = asked_y.filter(|y| say && *y > 0.0).map(|y| y.max(rustgis_map::layout::MIN_MEASURED_STEP))
        && step_y > y
    {
        crate::approximations::measured_step_widened(y, step_y, MAX_MEASURED_LINES as usize, true);
    }
    let pad = ext.width().max(ext.height()) * 0.02;
    let (x0, x1, y0, y1) = (ext.min_x - pad, ext.max_x + pad, ext.min_y - pad, ext.max_y + pad);
    let back = |x: f64, y: f64| tr.to_lonlat(Coord::new(x, y));
    // Counted too: at coordinates far larger than the step, adding it may not move a line on.
    let most = 2 * MAX_MEASURED_LINES as usize;
    let first = |min: f64, step: f64| (min / step).floor() * step;
    for (i, x) in
        std::iter::successors(Some(first(ext.min_x, step)), |x| Some(x + step)).take_while(|x| *x <= ext.max_x + step * 1e-9).enumerate()
    {
        if i >= most {
            break;
        }
        // (A point that doesn't convert is left out.)
        let pts: Vec<Coord> = (0..=48).filter_map(|i| back(x, y0 + (y1 - y0) * f64::from(i) / 48.0)).collect();
        lines.push((pts, decimal(g.measured_label(x, step), comma), true));
    }
    for (i, y) in std::iter::successors(Some(first(ext.min_y, step_y)), |y| Some(y + step_y))
        .take_while(|y| *y <= ext.max_y + step_y * 1e-9)
        .enumerate()
    {
        if i >= most {
            break;
        }
        let pts: Vec<Coord> = (0..=48).filter_map(|i| back(x0 + (x1 - x0) * f64::from(i) / 48.0, y)).collect();
        lines.push((pts, decimal(g.measured_label(y, step_y), comma), false));
    }
}

/// Where a polyline (in pixels) crosses the edges of a `w` × `h` frame, as (edge, position along
/// it): the top and bottom edges give x, the left and right ones y.
pub(super) fn edge_crossings(pts: &[(f32, f32)], w: f32, h: f32) -> Vec<(Edge, f32)> {
    let mut out = Vec::new();
    for pair in pts.windows(2) {
        let &[(x0, y0), (x1, y1)] = pair else { continue };
        for (edge, a, b, at) in [(Edge::Top, y0, y1, 0.0), (Edge::Bottom, y0, y1, h), (Edge::Left, x0, x1, 0.0), (Edge::Right, x0, x1, w)] {
            let (da, db) = (a - at, b - at);
            // Counted once where a vertex sits on the edge, and never along it.
            if !((da <= 0.0 && db > 0.0) || (da > 0.0 && db <= 0.0)) {
                continue;
            }
            let t = da / (da - db);
            let (along, limit) = match edge {
                Edge::Top | Edge::Bottom => (x0 + (x1 - x0) * t, w),
                Edge::Left | Edge::Right => (y0 + (y1 - y0) * t, h),
            };
            if along.is_finite() && (0.0..=limit).contains(&along) {
                out.push((edge, along));
            }
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}

/// The coordinate system of a measured grid on `map`: the grid's own, else the map's when it is
/// projected, else the WGS 84 UTM zone at `center` (longitude/latitude). With MGRS labels, only a
/// WGS 84 UTM zone: the one named, else the map's when it is one, else MGRS's zone at `center`,
/// or past 84° N and 80° S, where MGRS leaves UTM, the UPS grid of that pole.
/// `None` for one that can't be read or isn't projected.
pub fn measured_crs(g: &Grid, map: &Map, center: Coord) -> Option<rustgis_data::raster::Crs> {
    use rustgis_data::raster::Crs;
    use rustgis_map::layout::utm_zone_of;
    let utm = |(zone, north): (u8, bool)| Crs::from_epsg(if north { 32_600 } else { 32_700 } + u32::from(zone));
    let named = g.crs.as_deref().map(str::trim).filter(|c| !c.is_empty());
    let crs = match named {
        // (One longer than a command keeps, from a crafted project, isn't read each frame.)
        Some(c) if c.chars().count() > rustgis_map::layout::MAX_GRID_CRS => return None,
        Some(c) if g.mgrs => utm(utm_zone_of(c)?)?,
        Some(c) => Crs::parse(c).ok()?,
        // The map's own: its code (a preset, EPSG:, ESRI: or local:) as its PROJ definition.
        None => match &map.projection {
            rustgis_map::Projection::Custom(code) if g.mgrs => utm_zone_of(code).and_then(utm),
            rustgis_map::Projection::Custom(code) => rustgis_map::projection::lookup(code)
                .ok()
                .and_then(|(def, _)| Crs::parse(&def).ok())
                .or_else(|| Crs::parse(code).ok())
                .filter(|c| !c.is_geographic()),
            _ => None,
        }
        .map_or_else(
            || {
                // MGRS's zone at the centre keeps southern Norway's and Svalbard's wider zones.
                let c = Coord::new((center.x + 180.0).rem_euclid(360.0) - 180.0, center.y);
                match rustgis_geom::utm::utm_zone(c).filter(|_| g.mgrs) {
                    Some(zone) => utm((zone, center.y >= 0.0)),
                    // (No zone at a finite latitude: past the zones, at a pole.)
                    None if g.mgrs && c.is_finite() => Crs::from_epsg(u32::from(if center.y >= 0.0 { UPS_NORTH } else { UPS_SOUTH })),
                    None => Crs::from_epsg(rustgis_map::layout::utm_epsg(center.x, center.y)),
                }
            },
            Some,
        )?,
    };
    (!crs.is_geographic()).then_some(crs)
}

/// A step that draws about eight lines across `span`: 1, 2 or 5 times a power of ten.
pub(crate) fn nice_step(span: f64, smallest: f64) -> f64 {
    let rough = (span / 8.0).max(smallest);
    let p = 10f64.powf(rough.log10().floor());
    [1.0, 2.0, 5.0, 10.0].iter().map(|k| k * p).find(|s| *s >= rough).unwrap_or(10.0 * p)
}

/// The stretches of each edge the labels of a frame's grids already take (edge, from, to, in
/// pixels), inside the frame and outside it: a later grid's label that would touch one is left out.
pub(super) type Taken = [Vec<(Edge, f32, f32)>; 2];

/// The places on the edges of a frame seen as `view` (its corners and points along each side) in
/// longitude/latitude, and whether an edge is past a globe's rim, places over the frame then added:
/// it sees the globe's limb, and a measured grid takes its bounds from the part of the globe inside
/// the frame too, the edges missing it.
fn edge_places(map: &Map, view: &View, globe: Option<&rustgis_map::globe::Globe>) -> (Vec<Coord>, bool) {
    let (w, h) = (view.width, view.height);
    let lonlat_at = |sx: f64, sy: f64| crate::mapgrid::at(map, view, globe, sx, sy);
    let mut edge_points = Vec::new();
    for i in 0..=8 {
        let t = f64::from(i) / 8.0;
        edge_points.extend([(w * t, 0.0), (w * t, h), (0.0, h * t), (w, h * t)]);
    }
    let mut lonlats: Vec<Coord> = edge_points.iter().filter_map(|&(sx, sy)| lonlat_at(sx, sy)).collect();
    let rim = globe.is_some() && lonlats.len() < edge_points.len();
    if rim {
        for i in 0..=16 {
            for j in 0..=16 {
                lonlats.extend(lonlat_at(w * f64::from(i) / 16.0, h * f64::from(j) / 16.0));
            }
        }
    }
    (lonlats, rim)
}

/// The coordinate system a measured grid is drawn in on a frame seen as `view`, and its
/// conversion; `ext` is the frame's extent, for a frame whose middle shows no place.
fn frame_system(
    map: &Map,
    view: &View,
    globe: Option<&rustgis_map::globe::Globe>,
    g: &Grid,
    ext: Extent,
) -> Option<(rustgis_data::raster::Crs, rustgis_data::raster::Transformer)> {
    let center = crate::mapgrid::at(map, view, globe, view.width / 2.0, view.height / 2.0).unwrap_or_else(|| ext.center());
    let crs = measured_crs(g, map, center)?;
    let tr = crs.transformer().ok()?;
    Some((crs, tr))
}

/// What a measured grid draws on a frame seen as `view`: its coordinate system and the steps
/// between eastings and between northings, one too fine for the frame as widened. `None` where no
/// grid is drawn.
pub fn measured_drawn(map: &Map, view: &View, g: &Grid) -> Option<(rustgis_data::raster::Crs, f64, f64)> {
    if map.projection == rustgis_map::Projection::Engineering {
        return None;
    }
    let globe = map.projection.is_globe().then(|| rustgis_map::globe::Globe::new(&view.camera, view.width, view.height));
    let (lonlats, rim) = edge_places(map, view, globe.as_ref());
    // As plan_grid takes it: a frame past the globe's rim has the whole Earth for its extent.
    let mut ext = if rim { Extent::new(-180.0, -90.0, 180.0, 90.0) } else { Extent::EMPTY };
    for c in &lonlats {
        ext.expand(*c);
    }
    if ext.is_empty() {
        return None;
    }
    let (crs, tr) = frame_system(map, view, globe.as_ref(), g, ext)?;
    let steps = measured_steps(g, &tr, &lonlats)?;
    Some((crs, steps.step, steps.step_y))
}

/// A grid over a frame as [`plan_grid`] works it out, before any of it is drawn: its lines, its
/// MGRS square names and the edge labels kept, so the frame can leave out the map labels that
/// would fall under them (#3359) before [`GridPlan::paint_lines`] and [`GridPlan::paint_text`] draw them.
pub(super) struct GridPlan {
    ppp: f32,
    /// The lines and ticks, in pixels, with their colour and width in points.
    path: Option<tiny_skia::Path>,
    line_color: Rgba,
    line_width: f32,
    /// A measured grid's MGRS squares: each one's name and middle, in the frame's points.
    squares: Vec<(String, f32, f32)>,
    mgrs_px: f32,
    label_px: f32,
    vertical: bool,
    labels: Vec<PlannedLabel>,
    /// Its edge labels are outside the frame (#3847): [`GridPlan::paint_outside`] draws them on
    /// the page, and nothing in the frame keeps clear of them.
    outside: bool,
    /// `None` for the usual border. For a halo of the grid's own, what it draws behind its labels
    /// and square names: a colour and a width in points, or `None` when it is off.
    own_halo: Option<Option<(Rgba, f64)>>,
}

/// One edge label kept: its edge, text, centre (pixels) and half its size across and down.
struct PlannedLabel {
    edge: Edge,
    text: String,
    centre: (f32, f32),
    half: (f32, f32),
}

impl GridPlan {
    /// The labels kept: each one's edge and its box in points (left, top, right, bottom).
    pub(super) fn boxes(&self) -> Vec<(Edge, [f32; 4])> {
        let ppp = self.ppp;
        let inside = if self.outside { &[][..] } else { &self.labels[..] };
        let boxes = inside.iter().map(|l| {
            let ((cx, cy), (hw, hh)) = (l.centre, l.half);
            (l.edge, [(cx - hw) / ppp, (cy - hh) / ppp, (cx + hw) / ppp, (cy + hh) / ppp])
        });
        boxes.collect()
    }

    /// The area in points the grid's text covers, for what is drawn under it: the labels'
    /// `boxes` ([`GridPlan::boxes`]), which already hold the usual border. A halo of the grid's own
    /// grows them by its reach, and adds the MGRS square names', which it is drawn round too.
    pub(super) fn covered(&self, boxes: &[(Edge, [f32; 4])]) -> Vec<[f32; 4]> {
        let mut covered: Vec<[f32; 4]> = boxes.iter().map(|&(_, b)| b).collect();
        let Some((_, width)) = self.own_halo.flatten() else { return covered };
        let ppp = self.ppp;
        covered.extend(self.squares.iter().map(|(s, x, y)| {
            let (hw, hh) = (text::measure(s, self.mgrs_px / 1.33, true) / 2.0 / ppp, self.mgrs_px * 0.6 / ppp);
            [x - hw, y - hh, x + hw, y + hh]
        }));
        let reach = text::halo_reach_px(width as f32, ppp) / ppp;
        covered.into_iter().map(|[l, t, r, b]| [l - reach, t - reach, r + reach, b + reach]).collect()
    }

    /// Draws on `pm` the lines.
    pub(super) fn paint_lines(&self, pm: &mut Canvas) {
        if let Some(p) = &self.path {
            let stroke = Stroke { width: self.line_width.max(0.0) * self.ppp, ..Stroke::default() };
            pm.stroke_path(p, &paint(self.line_color, 1.0), &stroke, Transform::identity(), None);
        }
    }

    /// Draws on `pm` the MGRS square names and the labels inside the frame, in that order: the halos
    /// of the grid's own when `halos`, else the letters (with the usual border only when the grid has
    /// no halo of its own). Frames with several grids run `true` for every grid before `false` for
    /// any, so within a frame a later grid's wide halo never covers an earlier grid's letters, inside
    /// the frame or outside it (frames are drawn in element order, and one drawn later is painted over
    /// an earlier one where they overlap): a frame paints the [`GridPlan::paint_outside`] halos under
    /// its own drawing, before any of its letters, and their letters after it (#4359).
    pub(super) fn paint_text(&self, pm: &mut Canvas, halos: bool) {
        for pass in self.passes_of(halos) {
            for (s, x, y) in &self.squares {
                grid_text(pm, s, (x * self.ppp, y * self.ppp), self.mgrs_px, true, pass);
            }
            if !self.outside {
                for l in &self.labels {
                    self.paint_label(pm, l, l.centre, pass);
                }
            }
        }
    }

    /// Draws labels that go outside the frame on the page's canvas, where the frame's top left is
    /// at `origin`, each `push` pixels further out, past the frame's border; the halos of the grid's
    /// own when `halos`, else the letters (as [`GridPlan::paint_text`]). The frame paints the halos
    /// before its own drawing and the letters after it, so a wide halo reaches no letter inside the
    /// frame (#4359).
    pub(super) fn paint_outside(&self, pm: &mut Canvas, origin: (f32, f32), push: f32, halos: bool) {
        if !self.outside {
            return;
        }
        for pass in self.passes_of(halos) {
            for l in &self.labels {
                self.paint_label(pm, l, l.placed(origin, push), pass);
            }
        }
    }

    /// The box in pixels round every label [`GridPlan::paint_outside`] draws with these, as left,
    /// top, right and bottom; `None` when it draws none.
    pub(super) fn outside_reach(&self, origin: (f32, f32), push: f32) -> Option<[f32; 4]> {
        if !self.outside {
            return None;
        }
        let boxes = self.labels.iter().map(|l| {
            let ((cx, cy), (hw, hh)) = (l.placed(origin, push), l.half);
            let pad = self.own_halo_pad(l.edge);
            [cx - hw - pad, cy - hh - pad, cx + hw + pad, cy + hh + pad]
        });
        boxes.reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
    }

    /// How far in pixels a halo of the grid's own reaches past the box of a label on `edge`; the
    /// usual border is already in it.
    fn own_halo_pad(&self, edge: Edge) -> f32 {
        let Some((_, width)) = self.own_halo.flatten() else { return 0.0 };
        let reach = text::halo_reach_px(width as f32, self.ppp);
        // As [`rotated_text`] pads a side label run along its edge.
        if matches!(edge, Edge::Left | Edge::Right) && self.vertical { reach.ceil() + 1.0 } else { reach }
    }

    /// The usual border is drawn with its letters; a halo of the grid's own goes all round them,
    /// every one before any letters, so a wide one covers no neighbour's.
    fn passes(&self) -> Vec<LabelPass> {
        match self.own_halo {
            None => vec![LabelPass::Usual],
            Some(own) => own.map(|h| LabelPass::Halo(h, self.ppp)).into_iter().chain([LabelPass::Letters]).collect(),
        }
    }

    /// The halo passes of [`GridPlan::passes`] when `halos`, else the others.
    fn passes_of(&self, halos: bool) -> Vec<LabelPass> {
        self.passes().into_iter().filter(|p| matches!(p, LabelPass::Halo(..)) == halos).collect()
    }

    fn paint_label(&self, pm: &mut Canvas, l: &PlannedLabel, (cx, cy): (f32, f32), pass: LabelPass) {
        if matches!(l.edge, Edge::Left | Edge::Right) && self.vertical {
            rotated_text(pm, &l.text, cx, cy, self.label_px, pass);
        } else {
            grid_text(pm, &l.text, (cx, cy), self.label_px, false, pass);
        }
    }
}

impl PlannedLabel {
    /// Its centre on a canvas where the frame's top left is at `origin`, `push` pixels further out
    /// from its edge.
    fn placed(&self, (x, y): (f32, f32), push: f32) -> (f32, f32) {
        let (dx, dy) = match self.edge {
            Edge::Top => (0.0, -push),
            Edge::Bottom => (0.0, push),
            Edge::Left => (-push, 0.0),
            Edge::Right => (push, 0.0),
        };
        (self.centre.0 + x + dx, self.centre.1 + y + dy)
    }
}

/// What one pass over a grid's labels and MGRS squares' names draws of each.
#[derive(Clone, Copy)]
pub(super) enum LabelPass {
    /// The letters with their usual white border (the map crate's `GRID_HALO`).
    Usual,
    /// A halo of the grid's own alone: its colour and width in points, at pixels per point.
    Halo((Rgba, f64), f32),
    /// The letters alone.
    Letters,
}

/// One line of a grid's text centred on (`cx`, `cy`), as `pass` draws it.
fn grid_text(pm: &mut Canvas, s: &str, (cx, cy): (f32, f32), px: f32, bold: bool, pass: LabelPass) {
    match pass {
        LabelPass::Halo(halo, ppp) => {
            let left = cx - text::measure(s, px / 1.33, bold) / 2.0;
            let face = text::Face { bold, ..text::Face::default() };
            text::styled_halo_at(pm, s, left, cy, px, face, 0.0, halo, ppp);
        }
        LabelPass::Usual | LabelPass::Letters => {
            text::text_at(pm, s, cx, cy, px, GRID_LABEL_INK, bold, text::Align::Center, matches!(pass, LabelPass::Usual));
        }
    }
}

/// A grid over a frame: lines across it, ticks along its edges or both, labelled at the edges the
/// grid names. A graticule's lines are latitudes and longitudes; a measured grid's are eastings and
/// northings in its coordinate system, bent through it onto the map. Gives the labels drawn: each
/// one's edge and its box in points (left, top, right, bottom).
#[cfg(test)]
pub(super) fn draw_grid(pm: &mut Canvas, map: &Map, view: &View, g: &Grid, comma: bool) -> Vec<(Edge, [f32; 4])> {
    let size = (pm.width() as f32, pm.height() as f32);
    plan_grid(size, map, view, g, comma, &mut Taken::default()).map_or_else(Vec::new, |plan| {
        plan.paint_lines(pm);
        plan.paint_text(pm, true);
        plan.paint_text(pm, false);
        plan.boxes()
    })
}

/// [`draw_grid`] worked out for a frame `size` pixels, nothing drawn yet: `None` where the frame
/// shows no place on the Earth or a measured grid has no coordinate system to draw in.
pub(super) fn plan_grid(size: (f32, f32), map: &Map, view: &View, g: &Grid, comma: bool, taken: &mut Taken) -> Option<GridPlan> {
    // A local engineering drawing's frame shows no place on the Earth (#1971).
    if map.projection == rustgis_map::Projection::Engineering {
        return None;
    }
    let ppp = view.pixels_per_point as f32;
    // Its labels' size against the default (#2581): their room from the edge and between them,
    // and MGRS squares' names, follow in proportion, a point at the default being `unit` pixels.
    let k = layout_text_scale(g.label_size, GRID_LABEL_PT) as f32;
    let unit = ppp * k;
    let (w, h) = (view.width, view.height);
    // On a globe, through the globe as the frame draws it (#2337): through the flat camera the
    // lines would be laid out as a flat world around it.
    let globe = map.projection.is_globe().then(|| rustgis_map::globe::Globe::new(&view.camera, w, h));
    let lonlat_at = |sx: f64, sy: f64| crate::mapgrid::at(map, view, globe.as_ref(), sx, sy);
    // The frame's edges in longitude/latitude. A frame with an edge past the globe's rim has the
    // whole Earth's graticule, the lines behind the globe left out where they are drawn.
    let (lonlats, rim) = edge_places(map, view, globe.as_ref());
    let world = Extent::new(-180.0, -90.0, 180.0, 90.0);
    let mut ext = if rim { world } else { Extent::EMPTY };
    for c in &lonlats {
        ext.expand(*c);
    }
    if ext.is_empty() {
        return None;
    }
    // Each line: its points in longitude/latitude, its label, and whether it runs north–south
    // (labelled along the top and bottom first).
    let mut lines: Vec<(Vec<Coord>, String, bool)> = Vec::new();
    // A measured grid's MGRS squares: each one's name and middle, in the frame's points.
    let mut squares = Vec::new();
    match g.kind {
        GridKind::Graticule => {
            // Over the extent of the frame's corners and midpoints, as it always was (its step and
            // lines unchanged for the layouts made before measured grids).
            let mut corners = if rim { world } else { Extent::EMPTY };
            for (sx, sy) in [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h), (w / 2.0, 0.0), (w / 2.0, h), (0.0, h / 2.0), (w, h / 2.0)] {
                if let Some(c) = lonlat_at(sx, sy) {
                    corners.expand(c);
                }
            }
            graticule_lines(g, corners, comma, &mut lines);
        }
        GridKind::Measured => {
            let (crs, tr) = frame_system(map, view, globe.as_ref(), g, ext)?;
            measured_lines(g, &tr, &lonlats, comma, &mut lines);
            // The grid's UTM zone, or 0 for a UPS grid, as MGRS writes no zone number there.
            let zone = match crs.epsg() {
                UPS_NORTH | UPS_SOUTH => Some(0),
                code => rustgis_map::layout::utm_zone_of(&code.to_string()).map(|(zone, _)| zone),
            };
            if g.mgrs
                && g.labels
                && let Some(zone) = zone
            {
                let size = |s: &str| (text::measure(s, MGRS_LABEL_PT * k, true), MGRS_LABEL_PT * k * 1.33 * 1.2);
                squares = mgrs_squares(map, view, globe.as_ref(), zone, &tr, size);
            }
        }
    }
    // A tilted frame's lines break where they pass behind the eye, a globe's behind its horizon.
    let to_px = |c: Coord| {
        match &globe {
            Some(on) => on.forward(c),
            None => map.to_map(c).and_then(|m| view.camera.try_to_screen(m, w, h)),
        }
        .map(|(x, y)| (x as f32 * ppp, y as f32 * ppp))
        .filter(|(x, y)| x.is_finite() && y.is_finite())
    };
    let (pw, ph) = size;
    let tick = if g.style.ticks() { (g.tick_length * PT_PER_MM) as f32 * ppp } else { 0.0 };
    let label_px = GRID_LABEL_PT as f32 * 1.33 * unit;
    let vertical = g.label_orientation == Orientation::Vertical;
    let mut pb = PathBuilder::new();
    // Each label's edge, place along it, text, and whether it is a meridian's.
    let mut labels: Vec<(Edge, f32, String, bool)> = Vec::new();
    let mut draw_line = |pb: &mut PathBuilder, pts: Vec<Coord>, label: String, lon: bool| {
        let px: Vec<Option<(f32, f32)>> = pts.into_iter().map(to_px).collect();
        // Runs of points that projected, so a line breaks where its projection does.
        for run in px.split(|p| p.is_none()) {
            let run: Vec<(f32, f32)> = run.iter().flatten().copied().collect();
            if g.style.lines() {
                for (i, (x, y)) in run.iter().enumerate() {
                    if i == 0 { pb.move_to(*x, *y) } else { pb.line_to(*x, *y) }
                }
            }
            for (edge, at) in edge_crossings(&run, pw, ph) {
                if tick > 0.0 {
                    let (a, b) = match edge {
                        Edge::Top => ((at, 0.0), (at, tick)),
                        Edge::Bottom => ((at, ph), (at, ph - tick)),
                        Edge::Left => ((0.0, at), (tick, at)),
                        Edge::Right => ((pw, at), (pw - tick, at)),
                    };
                    pb.move_to(a.0, a.1);
                    pb.line_to(b.0, b.1);
                }
                let shown = match edge {
                    Edge::Top => g.edges.top,
                    Edge::Bottom => g.edges.bottom,
                    Edge::Left => g.edges.left,
                    Edge::Right => g.edges.right,
                };
                if g.labels && shown {
                    labels.push((edge, at, label.clone(), lon));
                }
            }
        }
    };
    for (pts, label, lon) in lines {
        draw_line(&mut pb, pts, label, lon);
    }
    let path = pb.finish();
    // Labels sit just inside the frame, past the ticks, or just outside it.
    let outside = g.labels_outside();
    let gap = 3.0 * unit;
    let inset = tick + 3.0 * unit;
    let along = |edge: Edge, s: &str| match edge {
        Edge::Left | Edge::Right if !vertical => label_px,
        _ => text::measure(s, label_px / 1.33, false),
    };
    // How far a label reaches in from its edge: past the inset, its height, or a side's flat
    // label its width.
    let across = |edge: Edge, s: &str| {
        // Outside, none reaches into the frame, however long.
        if outside {
            return 0.0;
        }
        inset
            + match edge {
                Edge::Left | Edge::Right if !vertical => text::measure(s, label_px / 1.33, false),
                _ => label_px,
            }
    };
    let mut planned = Vec::new();
    for (edge, at, s) in kept_labels(labels, (pw, ph), (along, across), label_px, unit, &mut taken[usize::from(outside)]) {
        let tw = text::measure(&s, label_px / 1.33, false);
        // Its centre, and half its size across and down (its halo and descenders included: the
        // halo [`text::text_at`] draws reaches `halo` past the letters along the text).
        let halo = (label_px * 0.09).max(1.0);
        let (flat, upright) = ((tw / 2.0 + halo, label_px * 0.6), (label_px * 0.6, tw / 2.0 + halo));
        let (cx, cy, (hw, hh)) = match edge {
            Edge::Top if outside => (at, -gap - flat.1, flat),
            Edge::Bottom if outside => (at, ph + gap + flat.1, flat),
            Edge::Left if outside && vertical => (-gap - upright.0, at, upright),
            Edge::Right if outside && vertical => (pw + gap + upright.0, at, upright),
            Edge::Left if outside => (-gap - flat.0, at, flat),
            Edge::Right if outside => (pw + gap + flat.0, at, flat),
            Edge::Top => (at, inset + label_px * 0.4, flat),
            Edge::Bottom => (at, ph - inset - label_px * 0.4, flat),
            Edge::Left if vertical => (inset + label_px * 0.4, at, upright),
            Edge::Right if vertical => (pw - inset - label_px * 0.4, at, upright),
            Edge::Left => (inset + tw / 2.0, at, flat),
            Edge::Right => (pw - inset - tw / 2.0, at, flat),
        };
        planned.push(PlannedLabel { edge, text: s, centre: (cx, cy), half: (hw, hh) });
    }
    Some(GridPlan {
        ppp,
        path,
        line_color: g.color,
        line_width: g.width as f32,
        squares,
        mgrs_px: MGRS_LABEL_PT * 1.33 * unit,
        label_px,
        vertical,
        labels: planned,
        outside,
        own_halo: g.has_own_halo().then(|| g.halo.drawn(GRID_LABEL_INK)),
    })
}

/// The size of a measured grid's MGRS square labels, in points.
pub(super) const MGRS_LABEL_PT: f32 = 10.0;
/// The places across and down a frame where [`mgrs_squares`] looks which square shows.
pub(super) const MGRS_SAMPLES: u32 = 32;

/// WGS 84's UPS grids, north and south.
const UPS_NORTH: u16 = 32_661;
const UPS_SOUTH: u16 = 32_761;

/// Where a measured grid in UTM zone `zone`, or a UPS grid for zone 0 (`tr` its transformer), names its MGRS 100 km squares on
/// a frame showing `map` in `view` (through `globe` on a globe, as its lines): each square of the
/// zone, and of each latitude band, that shows, by its grid zone designation and letters
/// (`32T MT`), at the middle of what shows of it, in the frame's points. Only where all of the
/// label, `size(text)` points across and down, stays in its square and well inside the frame,
/// clear of the edge labels. Squares the zone's eastings reach past its edges (a frame across two
/// zones) are named in the other zone, so not here. A UPS grid's squares are named by their polar
/// half and letters (`Z AH`), with no zone number.
pub(super) fn mgrs_squares(
    map: &Map,
    view: &View,
    globe: Option<&rustgis_map::globe::Globe>,
    zone: u8,
    tr: &rustgis_data::raster::Transformer,
    size: impl Fn(&str) -> (f32, f32),
) -> Vec<(String, f32, f32)> {
    use rustgis_geom::utm;
    let (w, h) = (view.width, view.height);
    // The square, and band, a place on the frame is in: none outside the zone. On a globe, the
    // place the globe draws there, as the grid's lines (#2337).
    let square = |sx: f64, sy: f64| -> Option<(i64, i64, char)> {
        let c = crate::mapgrid::at(map, view, globe, sx, sy)?;
        // (A copy of the world past ±180° is the same place.)
        let c = Coord::new((c.x + 180.0).rem_euclid(360.0) - 180.0, c.y);
        // Zone 0 is UPS's, which has the places no UTM zone does.
        if utm::utm_zone(c).unwrap_or(0) != zone {
            return None;
        }
        // The latitude band, or in the polar areas the half's letter.
        let band = if zone == 0 { rustgis_geom::to_mgrs(c, 0)?.to_string().chars().next()? } else { utm::latitude_band(c.y)? };
        let p = tr.from_lonlat(c)?;
        // Across the Equator from the grid's hemisphere, the northing MGRS gives there: the other
        // hemisphere's, 10,000 km apart.
        let y = match (c.y < 0.0, p.y) {
            _ if zone == 0 => p.y,
            (true, y) if y < 0.0 => y + 10_000_000.0,
            (false, y) if y >= 10_000_000.0 => y - 10_000_000.0,
            (_, y) => y,
        };
        let (e, n) = ((p.x / 100_000.0).floor(), (y / 100_000.0).floor());
        (e.is_finite() && n.is_finite()).then_some((e as i64, n as i64, band))
    };
    // Each square's samples: their sum across and down, and how many.
    let mut seen: std::collections::BTreeMap<(i64, i64, char), (f64, f64, u32)> = std::collections::BTreeMap::new();
    for i in 0..MGRS_SAMPLES {
        for j in 0..MGRS_SAMPLES {
            let (sx, sy) = (w * (f64::from(i) + 0.5) / f64::from(MGRS_SAMPLES), h * (f64::from(j) + 0.5) / f64::from(MGRS_SAMPLES));
            if let Some(k) = square(sx, sy) {
                let e = seen.entry(k).or_default();
                *e = (e.0 + sx, e.1 + sy, e.2 + 1);
            }
        }
    }
    let mut out = Vec::new();
    for ((e, n, band), (sx, sy, count)) in seen {
        let (cx, cy) = (sx / f64::from(count), sy / f64::from(count));
        let text = if zone == 0 {
            // UPS's letters are those of the place at the label's middle, in the square.
            let at = crate::mapgrid::at(map, view, globe, cx, cy).filter(|_| square(cx, cy) == Some((e, n, band)));
            let Some(name) = at.and_then(|c| rustgis_geom::to_mgrs(c, 0)) else { continue };
            name.to_string()
        } else {
            let mid = |k: i64| (k as f64 + 0.5) * 100_000.0;
            let Some((column, row)) = utm::square_letters(zone, mid(e), mid(n)) else { continue };
            format!("{zone:02}{band} {column}{row}")
        };
        let (tw, th) = size(&text);
        let (hw, hh) = (f64::from(tw) / 2.0 + 2.0, f64::from(th) / 2.0 + 2.0);
        // Clear of the edges' labels: three label heights in from each edge.
        let margin = 3.0 * f64::from(th);
        if cx - hw < margin || cx + hw > w - margin || cy - hh < margin || cy + hh > h - margin {
            continue;
        }
        let corners = [(cx - hw, cy - hh), (cx + hw, cy - hh), (cx - hw, cy + hh), (cx + hw, cy + hh)];
        if corners.iter().all(|&(x, y)| square(x, y) == Some((e, n, band))) {
            out.push((text, cx as f32, cy as f32));
        }
    }
    out
}

/// The graticule labels drawn, of those at each edge crossing (`labels`: edge, place along it,
/// text, a meridian's or not) on a frame `size` pixels, `label_h` tall: away from the corners (all
/// of a label, `along` its edge, fits, and none at a side's ends by a top or bottom label), within
/// the frame across (how far it reaches in from its edge, `across`, at most the frame's other side:
/// one reaching further in is left out, at any size, rather than cut by the frame), and none over
/// another, of this grid or of an earlier one of the frame (`taken` holds the stretches of each edge
/// that the frame's kept labels already take, and gains this grid's). Meridians are labelled
/// along the top and bottom and parallels along the sides first; a line that leaves the frame
/// through the other edges (a slanting meridian on a projected map) is labelled there only well
/// clear of the labels already set on that edge. Their room from the corners and between them is
/// in `unit`s, a point at the labels' default size in pixels, so it follows their size.
/// A label left out for want of room is thinning, as on any map, not a loss to report: the grid
/// still shows its lines, and the user guide says labels go where there is room.
pub(super) fn kept_labels(
    mut labels: Vec<(Edge, f32, String, bool)>,
    (pw, ph): (f32, f32),
    (along, across): (impl Fn(Edge, &str) -> f32, impl Fn(Edge, &str) -> f32),
    label_h: f32,
    unit: f32,
    taken: &mut Vec<(Edge, f32, f32)>,
) -> Vec<(Edge, f32, String)> {
    let own_edge = |edge: Edge, lon: bool| matches!(edge, Edge::Top | Edge::Bottom) == lon;
    labels.sort_by_key(|(edge, _, _, lon)| !own_edge(*edge, *lon));
    let mut kept = Vec::new();
    for (edge, at, s, lon) in labels {
        let length = along(edge, &s);
        let side = matches!(edge, Edge::Left | Edge::Right);
        let (limit, room) = if side { (ph, pw) } else { (pw, ph) };
        if across(edge, &s) > room {
            continue;
        }
        // A side's labels keep two label heights from the corners, below the top's labels and
        // above the bottom's, so a corner holds no two.
        let margin = (length / 2.0 + 3.0 * unit).max(12.0 * unit).max(if side { 2.0 * label_h } else { 0.0 });
        if at < margin || at > limit - margin {
            continue;
        }
        let (a, z) = (at - length / 2.0 - 2.0 * unit, at + length / 2.0 + 2.0 * unit);
        // Off its own edge, a label keeps a further length of its own clear of the others, so
        // it doesn't read as one of theirs.
        let clear = if own_edge(edge, lon) { 0.0 } else { length };
        if taken.iter().any(|(e, ta, tz)| *e == edge && a - clear < *tz && *ta < z + clear) {
            continue;
        }
        taken.push((edge, a, z));
        kept.push((edge, at, s));
    }
    kept
}

/// One line of a grid's text centred on (`cx`, `cy`), turned to read from bottom to top.
pub(super) fn rotated_text(pm: &mut Canvas, s: &str, cx: f32, cy: f32, px: f32, pass: LabelPass) {
    // Whole pixels throughout, so the quarter turn moves pixels without resampling them.
    let tw = (text::measure(s, px / 1.33, false) + px * 0.4).ceil().max(1.0);
    let th = (px * 1.6).ceil().max(1.0);
    // Room round the text for a halo of the grid's own, which reaches past it.
    let pad = match pass {
        LabelPass::Halo((_, width), ppp) => text::halo_reach_px(width as f32, ppp).ceil() + 1.0,
        LabelPass::Usual | LabelPass::Letters => 0.0,
    };
    let (x, y) = ((cx - th / 2.0).round() - pad, (cy + tw / 2.0).round() + pad);
    let t = Transform::from_row(0.0, -1.0, 1.0, 0.0, x, y);
    let middle = (tw / 2.0 + pad, th / 2.0 + pad);
    if pm.is_recording() {
        pm.with_transform(t, |c| grid_text(c, s, middle, px, false, pass));
        return;
    }
    let Some(mut tmp) = Canvas::try_new((tw + 2.0 * pad) as u32, (th + 2.0 * pad) as u32) else {
        pm.mark_allocation_failed();
        return;
    };
    grid_text(&mut tmp, s, middle, px, false, pass);
    if tmp.allocation_failed() {
        pm.mark_allocation_failed();
        return;
    }
    pm.draw_pixmap(
        0,
        0,
        tmp.pixmap().as_ref(),
        &PixmapPaint { quality: tiny_skia::FilterQuality::Nearest, ..PixmapPaint::default() },
        t,
        None,
    );
}

#[cfg(test)]
mod allocation_tests {
    use super::*;

    #[test]
    fn a_rotated_grid_label_allocation_failure_marks_its_canvas_incomplete() {
        let (s, px) = ("45°N", 12.0_f32);
        let side = ((text::measure(s, px / 1.33, false) + px * 0.4).ceil().max(1.0) as u32, (px * 1.6).ceil().max(1.0) as u32);
        let mut canvas = Canvas::new(100, 100).unwrap();
        crate::canvas::FAIL_SIDE.set(Some(side));
        rotated_text(&mut canvas, s, 50.0, 50.0, px, LabelPass::Usual);
        crate::canvas::FAIL_SIDE.set(None);
        assert!(canvas.allocation_failed());
        let mut drawn = Canvas::new(100, 100).unwrap();
        rotated_text(&mut drawn, s, 50.0, 50.0, px, LabelPass::Usual);
        assert!(!drawn.allocation_failed());
    }
}
