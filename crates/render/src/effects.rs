//! Layer effects drawn in place of plain features: point aggregation into counted bins or a heat
//! map, and polygons extruded with lit walls and cast shadows: in an oblique 2.5D view on a flat
//! map, in perspective on a tilted one.

use std::collections::BTreeMap;

use crate::Canvas;
use rustgis_data::{Dataset, Geometry};
use rustgis_map::effects::{Aggregation, ClusterGrouping, Extrusion, ExtrusionColumns, HeatMap, bin_colour};
use rustgis_map::{LineStroke, Rgba, Symbol};
use tiny_skia::{FillRule, GradientStop, LinearGradient, Paint, PathBuilder, Pixmap, PixmapPaint, Point, SpreadMode, Stroke, Transform};

use crate::{Ctx, View, paint};

/// A bin's outline, in points.
const BIN_OUTLINE: f32 = 0.8;

/// How far a bin's outline reaches past its side, in pixels at `ppp` pixels a point: half the
/// outline, and a pixel for its smoothing.
fn outline_past(ppp: f32) -> f32 {
    BIN_OUTLINE * ppp / 2.0 + 1.0
}

/// Points binned into hexagons or squares, each bin coloured by its count.
#[derive(Default)]
pub(crate) struct AggregationBins {
    bins: BTreeMap<(i64, i64), u32>,
    /// With a drop shadow, the points further past the picture, as far as the shadow reaches onto
    /// it: drawn, for their shadow, only where no bin above is and wholly off the picture. Only
    /// their shadow shows, cast from their alpha, which is the same whatever their count.
    past: BTreeMap<(i64, i64), u32>,
}

impl AggregationBins {
    pub fn add(&mut self, size: (u32, u32), ctx: &Ctx, geoms: rustgis_map::Shapes<'_>, rows: &[bool], a: &Aggregation) {
        let s = (a.size.clamp(4.0, 400.0) * ctx.ppp as f64) as f32;
        // The points as far past the picture as a bin that reaches onto it, with its outline
        // (`draw`'s `off`), holds: a hexagon's far corner is up to twice its size from a point in
        // it (#4080), a square's far side its size.
        let far = (if a.hexagons { 2.0 * s } else { s }) + outline_past(ctx.ppp);
        // With a drop shadow, as far again as it reaches onto the picture.
        let reach = if ctx.past > 0.0 { far + ctx.past as f32 } else { far };
        let (w, h) = (size.0 as f32, size.1 as f32);
        let (bins, past) = (&mut self.bins, &mut self.past);
        let sqrt3 = 3f32.sqrt();
        for (row, g) in geoms.iter().enumerate() {
            let Some(g) = g else { continue };
            if rows.get(row) != Some(&true) {
                continue;
            }
            let pts: Vec<rustgis_geom::Coord> = match &*g {
                Geometry::Point(c) => vec![*c],
                Geometry::MultiPoint(v) => v.clone(),
                _ => continue,
            };
            for c in pts {
                let (x, y) = ctx.px(c);
                if !(x.is_finite() && y.is_finite()) || x < -reach || y < -reach || x > w + reach || y > h + reach {
                    continue;
                }
                let near = x >= -far && y >= -far && x <= w + far && y <= h + far;
                let key = if a.hexagons {
                    // Pointy-top hexagons in axial coordinates, rounded through cube coordinates.
                    let q = (sqrt3 / 3.0 * x - y / 3.0) / s;
                    let r = (2.0 / 3.0 * y) / s;
                    let (cx, cz) = (q, r);
                    let cy = -cx - cz;
                    let (mut rx, ry, mut rz) = (cx.round(), cy.round(), cz.round());
                    let (dx, dy, dz) = ((rx - cx).abs(), (ry - cy).abs(), (rz - cz).abs());
                    if dx > dy && dx > dz {
                        rx = -ry - rz;
                    } else if dy <= dz {
                        rz = -rx - ry;
                    }
                    (rx as i64, rz as i64)
                } else {
                    ((x / s).floor() as i64, (y / s).floor() as i64)
                };
                let count = if near { bins.entry(key) } else { past.entry(key) }.or_insert(0);
                *count = count.saturating_add(1);
            }
        }
    }
    /// Draws the bins as hexagons or squares `a.size` points across, shaded by their counts on
    /// the ember ramp, each outlined.
    pub fn draw(&self, pm: &mut Canvas, ctx: &Ctx, a: &Aggregation, base: &Symbol) {
        let bins = &self.bins;
        let s = (a.size.clamp(4.0, 400.0) * ctx.ppp as f64) as f32;
        let sqrt3 = 3f32.sqrt();
        let stroke = Stroke { width: BIN_OUTLINE * ctx.ppp, ..Stroke::default() };
        // The bins past the edge only for their shadow, where no bin is: the bins on the map keep
        // their counts and shades.
        // Off the picture with its outline.
        let (w, h, edge) = (pm.width() as f32, pm.height() as f32, outline_past(ctx.ppp));
        let off = |&(q, r): &(i64, i64)| {
            let (x0, y0, x1, y1) = if a.hexagons {
                let (cx, cy) = (s * sqrt3 * (q as f32 + r as f32 / 2.0), s * 1.5 * r as f32);
                (cx - s * sqrt3 / 2.0, cy - s, cx + s * sqrt3 / 2.0, cy + s)
            } else {
                (q as f32 * s, r as f32 * s, (q + 1) as f32 * s, (r + 1) as f32 * s)
            };
            x1 + edge <= 0.0 || y1 + edge <= 0.0 || x0 - edge >= w || y0 - edge >= h
        };
        // The shades run up to the most points a bin reaching the picture (by its box, as `off`
        // tells) holds: a bin wholly off it, kept for a point near the edge, may miss its further
        // points, and isn't seen.
        let max = bins.iter().filter(|(k, _)| !off(k)).map(|(_, &n)| n).max().unwrap_or(1).max(1) as f64;
        let shadowed = self.past.iter().filter(|(k, _)| !bins.contains_key(k) && off(k));
        for (&(q, r), &n) in bins.iter().chain(shadowed) {
            let t = if max > 1.0 { ((n as f64).ln() / max.ln()).min(1.0) } else { 1.0 };
            let fill = bin_colour(t);
            let mut pb = PathBuilder::new();
            if a.hexagons {
                let (cx, cy) = (s * sqrt3 * (q as f32 + r as f32 / 2.0), s * 1.5 * r as f32);
                for k in 0..6 {
                    let ang = (60.0 * k as f32 - 30.0).to_radians();
                    let (x, y) = (cx + s * ang.cos(), cy + s * ang.sin());
                    if k == 0 { pb.move_to(x, y) } else { pb.line_to(x, y) }
                }
                pb.close();
            } else if let Some(rect) = tiny_skia::Rect::from_xywh(q as f32 * s, r as f32 * s, s, s) {
                pb.push_rect(rect);
            }
            if let Some(p) = pb.finish() {
                pm.fill_path(&p, &paint(fill, 1.0), FillRule::Winding, Transform::identity(), None);
                pm.stroke_path(&p, &paint(base.stroke.with_alpha(160), 1.0), &stroke, Transform::identity(), None);
            }
        }
    }
}

/// The memory a layer's grouping (clusters or displacement) holds while the frame draws it, and
/// its limit: a layer read in parts keeps every part's groups (and a displaced layer every grouped
/// point) until the last part is in, so past the limit, sized as memory allows
/// ([`rustgis_data::memory::planned`]), a point that would start a group, or a displaced point,
/// isn't grouped but drawn alone at its own place, and the layer says how many
/// ([`crate::approximations::grouping_left_out`]). A cluster's point that joins a group there is
/// takes nothing more, and still joins it.
#[derive(Default)]
pub(crate) struct GroupingRoom {
    /// Bytes held: [`GROUP_BYTES`] a group, and a displaced point's [`DISPLACED_POINT_BYTES`]
    /// and style's own.
    held: usize,
    /// The bytes it may hold, asked of the system once it holds [`GROUPING_FLOOR`].
    limit: Option<usize>,
    /// The points left ungrouped.
    left_out: usize,
}

/// The bytes a layer's grouping may hold whatever memory is free: about a million points.
const GROUPING_FLOOR: usize = 112 << 20;

/// What grouping holds for a group: its record, its cell and chain (about 80 bytes) and a
/// cluster's colour and selection, with room for its lists' growth.
pub(crate) const GROUP_BYTES: usize = 128;

/// What a displaced point holds: its group, style and selection (12 bytes), with room for the
/// list's growth.
pub(crate) const DISPLACED_POINT_BYTES: usize = 24;

impl GroupingRoom {
    /// Whether `bytes` more fit.
    fn fits(&mut self, bytes: usize) -> bool {
        let held = self.held.saturating_add(bytes);
        held <= grouping_check_from() || held <= *self.limit.get_or_insert_with(grouping_limit)
    }

    /// Counts `bytes` as held.
    fn hold(&mut self, bytes: usize) {
        self.held = self.held.saturating_add(bytes);
    }

    /// Counts a point left out.
    fn leave_out(&mut self) {
        self.left_out = self.left_out.saturating_add(1);
    }

    /// The points left ungrouped.
    pub fn left_out(&self) -> usize {
        self.left_out
    }
}

/// The bytes a grouping holds before it asks the system what memory is left. (A test sets it.)
fn grouping_check_from() -> usize {
    #[cfg(test)]
    if let Some(n) = GROUPING_LIMIT.with(std::cell::Cell::get) {
        return n;
    }
    GROUPING_FLOOR
}

/// The bytes a grouping may hold, as the memory left allows.
fn grouping_limit() -> usize {
    #[cfg(test)]
    if let Some(n) = GROUPING_LIMIT.with(std::cell::Cell::get) {
        return n;
    }
    rustgis_data::memory::planned(GROUPING_FLOOR, usize::MAX, 1)
}

#[cfg(test)]
thread_local! {
    /// The bytes a grouping may hold, set for a test.
    pub(crate) static GROUPING_LIMIT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// A layer's points grouped into clusters as they are drawn (#882 piece 8c), with
/// [`ClusterGrouping`] as the map's hit tests group them. The clusters of more than one point are
/// drawn when all the layer's points are in; a point alone is drawn by the layer itself, with its
/// own symbol and label.
#[derive(Default)]
pub(crate) struct ClusterGroups {
    grouping: Option<ClusterGrouping>,
    /// On the globe, whose features are in longitude/latitude, the flat map's projection the
    /// points are grouped in, as the map's hit tests group them; None on the flat map.
    plane: Option<rustgis_map::projection::Flat>,
    /// By cluster: its points' colour while they share one (None once they don't), and whether
    /// any of them is selected.
    fills: Vec<Option<Rgba>>,
    selected: Vec<bool>,
    /// What the grouping holds, and the points it left out past its limit.
    pub room: GroupingRoom,
}

impl ClusterGroups {
    /// Groups a chunk's drawn points (`rows`) at `distance` in the map's coordinates (those of
    /// `geoms`, or on the globe, where `geoms` are in longitude/latitude, those `plane` projects
    /// them to): each point that joins another is left out of `rows`, so the layer draws only
    /// those alone. `grouped` says whether a row is grouped (not one whose class is switched off:
    /// [`rustgis_map::Renderer::switched_off`]), `fill` its colour, read only for a row that gets into
    /// a cluster, `selected` whether it is selected.
    ///
    /// A layer read in parts groups each part's points with the clusters before it: a point
    /// alone in its part, drawn with it, that a later part's point joins stays drawn, under its
    /// cluster's symbol (the user guide says so).
    pub fn add(
        &mut self,
        geoms: rustgis_map::Shapes<'_>,
        rows: &mut [bool],
        distance: f64,
        plane: Option<&rustgis_map::projection::Flat>,
        grouped: impl Fn(usize) -> bool,
        fill: impl Fn(usize) -> Rgba,
        selected: impl Fn(usize) -> bool,
    ) {
        if self.grouping.is_none() {
            self.plane = plane.cloned();
        }
        let grouping = self.grouping.get_or_insert_with(|| ClusterGrouping::new(distance));
        // The row of each cluster this chunk started while it is alone: left out once another
        // point joins it. (Kept by cluster started, which the grouping's limit bounds, rather
        // than by point.)
        let mut alone: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
        for (row, g) in geoms.iter().enumerate() {
            let Some(c) = g.as_deref().and_then(rustgis_map::effects::cluster_point) else { continue };
            let Some(c) = (match &self.plane {
                Some(f) => f.forward_checked(c),
                None => Some(c),
            }) else {
                continue;
            };
            if rows.get(row) != Some(&true) || !c.is_finite() {
                continue;
            }
            if !grouped(row) {
                continue;
            }
            // A point that would start a cluster past the limit is left out; one joining a
            // cluster there takes nothing more.
            let may_start = self.room.fits(GROUP_BYTES);
            let Some(k) = grouping.join(c.x, c.y, may_start) else {
                self.room.leave_out();
                continue;
            };
            // Its colour read only once it is in a cluster, as one left out past the limit needs none.
            let colour = fill(row);
            if k == self.fills.len() {
                self.room.hold(GROUP_BYTES);
                self.fills.push(Some(colour));
                self.selected.push(false);
                alone.insert(k, row);
            } else {
                if let Some(f) = self.fills.get_mut(k).filter(|f| **f != Some(colour)) {
                    *f = None;
                }
                // Joining: drawn in its cluster, as is the point it joined if this chunk drew it
                // (one an earlier chunk drew alone stays drawn).
                if let Some(r) = rows.get_mut(row) {
                    *r = false;
                }
                if let Some(r) = alone.remove(&k).and_then(|first| rows.get_mut(first)) {
                    *r = false;
                }
            }
            if let Some(s) = self.selected.get_mut(k) {
                *s |= selected(row);
            }
        }
    }

    /// Draws the clusters of more than one point: `c`'s circle at the middle of their points,
    /// filled with their shared colour (else `c`'s fill, else `base`'s), ringed in the
    /// selection's colour when one of its points is selected, the number of them written on it,
    /// turned by `turn` (radians, clockwise) to read upright in a turned view.
    pub fn draw(&self, pm: &mut Canvas, ctx: &Ctx, c: &rustgis_map::effects::Cluster, base: Rgba, turn: f32) {
        let Some(grouping) = &self.grouping else { return };
        let (_, size) = c.drawn();
        let reach = f64::from(size as f32 * ctx.ppp);
        for (k, gr) in grouping.groups().iter().enumerate().filter(|(_, g)| g.count > 1) {
            let (mx, my) = gr.middle();
            let m = rustgis_data::Coord::new(mx, my);
            let Some(m) = (match &self.plane {
                Some(f) => f.inverse(m),
                None => Some(m),
            }) else {
                continue;
            };
            let (x, y) = ctx.px(m);
            // As far past the map as a drop shadow reaches onto it.
            if !(x.is_finite() && y.is_finite()) || crate::off_the_map(pm, f64::from(x), f64::from(y), reach) {
                continue;
            }
            let fill = c.fill.or(self.fills.get(k).copied().flatten()).unwrap_or(base);
            let s = Symbol { fill, stroke: c.outline, stroke_width: 0.5, size: size as f32, marker: rustgis_map::Marker::Circle };
            let _ = crate::draw_marker(pm, x, y, &s, 1.0, self.selected.get(k).is_some_and(|s| *s).then_some(crate::SELECTION), ctx.ppp);
            if let Some(colour) = c.count {
                let text = gr.count.to_string();
                crate::text::text_turned_at(pm, &text, x, y, (0.8 * size) as f32 * ctx.ppp, colour, turn);
            }
        }
    }
}

/// A layer's points drawn apart around their group's middle (#882 piece 8c), grouped with
/// [`ClusterGrouping`] as clusters are and as the map's hit tests group them: each point of a
/// group of more than one is drawn with its own symbol at its place in [`displaced_layout`], over
/// the ring (or a grid's lines) and the centre symbol, once all the layer's points are in. A
/// point alone is drawn by the layer itself.
#[derive(Default)]
pub(crate) struct DisplacedGroups {
    grouping: Option<ClusterGrouping>,
    /// As [`ClusterGroups`]' plane: the flat map's projection on the globe.
    plane: Option<rustgis_map::projection::Flat>,
    /// Each point grouped, in the order added (alone too, as a later point may join it): its group,
    /// its style (in `styles`) and whether it is selected. 12 bytes a point; a style is kept once
    /// for points that share one of the latest few kept ([`DISPLACED_STYLE_LOOKBACK`]).
    points: Vec<(u32, u32, bool)>,
    /// The points' styles: symbol, marks, turn (degrees clockwise) and the size laid out by (points).
    styles: Vec<(Symbol, Vec<LineStroke>, f32, f32)>,
    /// The largest size laid out by of all `styles`, and how far any one's marks reach beyond its
    /// place (points): kept as styles are added, so a frame needn't go over them all.
    largest: f64,
    marks: f32,
    /// What the grouping holds, and the points it left out past its limit.
    pub room: GroupingRoom,
    /// How the points are drawn over each other ([`rustgis_map::Layer::feature_blend`]).
    pub blend: rustgis_map::effects::Blend,
}

/// How many of the latest styles a point's is looked for among before it is kept anew: a layer
/// of a few classes finds its own at once, one styled point by point keeps a style a point.
const DISPLACED_STYLE_LOOKBACK: usize = 16;

impl DisplacedGroups {
    /// Groups a chunk's drawn points (`rows`) at `distance` in the map's coordinates, as
    /// [`ClusterGroups::add`] does: each point that joins another is left out of `rows`, to be
    /// drawn displaced. `grouped` says whether a row is grouped (not one whose class is switched
    /// off: [`rustgis_map::Renderer::switched_off`]), `style` its symbol, marks, turn and the size
    /// it is laid out by (its symbol's in the view shown), read only for a row the grouping still
    /// has room for a point for, `selected` whether it is selected. Returns the rows left out,
    /// ascending.
    pub fn add(
        &mut self,
        geoms: rustgis_map::Shapes<'_>,
        rows: &mut [bool],
        distance: f64,
        plane: Option<&rustgis_map::projection::Flat>,
        grouped: impl Fn(usize) -> bool,
        style: impl Fn(usize) -> (Symbol, Vec<LineStroke>, f32, f32),
        selected: impl Fn(usize) -> bool,
    ) -> Vec<usize> {
        if self.grouping.is_none() {
            self.plane = plane.cloned();
        }
        let grouping = self.grouping.get_or_insert_with(|| ClusterGrouping::new(distance));
        // As in [`ClusterGroups::add`]: the row of each group this chunk started while it is
        // alone, left out once another point joins it, kept by group started (which the
        // grouping's limit bounds) rather than by point.
        let mut alone: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
        let mut moved = Vec::new();
        for (row, g) in geoms.iter().enumerate() {
            let Some(c) = g.as_deref().and_then(rustgis_map::effects::cluster_point) else { continue };
            let Some(c) = (match &self.plane {
                Some(f) => f.forward_checked(c),
                None => Some(c),
            }) else {
                continue;
            };
            if rows.get(row) != Some(&true) || !c.is_finite() {
                continue;
            }
            // One not grouped is not left out for the limit; one past it is, its style unread.
            if !grouped(row) {
                continue;
            }
            if !self.room.fits(DISPLACED_POINT_BYTES) {
                self.room.leave_out();
                continue;
            }
            let st = style(row);
            let from = self.styles.len().saturating_sub(DISPLACED_STYLE_LOOKBACK);
            let found = self.styles.iter().skip(from).position(|s| *s == st);
            let style_bytes = if found.is_some() { 0 } else { std::mem::size_of_val(&st) + std::mem::size_of::<LineStroke>() * st.1.len() };
            // Each point is kept (a later one may join it): past the limit, one that doesn't fit
            // with its style, or with a group it would start, is left out.
            let point_bytes = DISPLACED_POINT_BYTES + style_bytes;
            let groups_before = grouping.groups().len();
            let joined_k =
                if self.room.fits(point_bytes) { grouping.join(c.x, c.y, self.room.fits(point_bytes + GROUP_BYTES)) } else { None };
            let Some(k) = joined_k else {
                self.room.leave_out();
                continue;
            };
            let started = grouping.groups().len() > groups_before;
            self.room.hold(point_bytes + if started { GROUP_BYTES } else { 0 });
            let at = match found {
                Some(i) => from + i,
                None => {
                    self.largest = self.largest.max(f64::from(st.3).max(0.0));
                    self.marks = self.marks.max(crate::point_marks::reach_turned(&st.0, &st.1, st.2));
                    self.styles.push(st);
                    self.styles.len() - 1
                }
            };
            let (Ok(k32), Ok(at)) = (u32::try_from(k), u32::try_from(at)) else { continue };
            self.points.push((k32, at, selected(row)));
            if started {
                alone.insert(k, row);
            } else {
                // Joining: drawn displaced, as is the point it joined if this chunk drew it. One
                // an earlier chunk drew alone isn't in `alone`: it stays drawn at its place and is
                // drawn displaced with its group too, as the user guide says.
                for r in std::iter::once(row).chain(alone.remove(&k)) {
                    if let Some(drawn) = rows.get_mut(r) {
                        *drawn = false;
                        moved.push(r);
                    }
                }
            }
        }
        moved.sort_unstable();
        moved
    }

    /// Whether a point drawn displaced (one of a group of more than one) has marks: drawn a point
    /// at a time, out of the layer's symbol levels.
    pub fn moves_marks(&self) -> bool {
        let mut count = vec![0u32; self.grouping.as_ref().map_or(0, |g| g.groups().len())];
        for (k, ..) in &self.points {
            if let Some(c) = count.get_mut(*k as usize) {
                *c += 1;
            }
        }
        self.points.iter().any(|(k, at, _)| {
            count.get(*k as usize).is_some_and(|c| *c > 1) && self.styles.get(*at as usize).is_some_and(|s| !s.1.is_empty())
        })
    }

    /// Draws the groups of more than one point as `d` sets them, on the page as QGIS draws them
    /// (not turned with a turned view: the layout is turned by `turn`, radians clockwise, to stand
    /// upright in it, where the map's hit tests find it): the ring or the grid's lines, the centre
    /// symbol and each point's own symbol at its place, ringed in the selection's colour when it is
    /// selected. The places are `stretch` times as far apart in `ctx`'s pixels as on the page: a
    /// tilted view's band drawn at a scale of its own puts them where they are shown, and clicked.
    /// Each point's symbol as drawn goes to `obstacles`, when given, as labels keep off it: where
    /// it is (logical pixels) and how far its ink reaches (points, at its size factor).
    pub fn draw(
        &self,
        pm: &mut Canvas,
        ctx: &Ctx,
        d: &rustgis_map::effects::Displacement,
        turn: f32,
        stretch: f32,
        mut obstacles: Option<&mut Vec<(f32, f32, f32)>>,
    ) {
        let Some(grouping) = &self.grouping else { return };
        let groups = grouping.groups();
        // The points of groups of more than one, by group and in the order they joined it (a
        // stable sort): 8 bytes a grouped point, none for a point alone.
        let group_of = |i: &usize| self.points.get(*i).map_or(u32::MAX, |p| p.0);
        let mut order: Vec<usize> =
            (0..self.points.len()).filter(|i| groups.get(group_of(i) as usize).is_some_and(|g| g.count > 1)).collect();
        order.sort_by_key(group_of);
        let (_, ring_width, gap, _) = d.drawn();
        let centre = d.drawn_centre();
        let ppp = ctx.ppp;
        // A pixel of the page's places in `ctx`'s pixels.
        let place = ppp * stretch;
        let (sin, cos) = turn.sin_cos();
        let (w, h) = (pm.width() as f32, pm.height() as f32);
        // The largest symbol of all, for a group's reach before its layout is worked out.
        let largest = self.largest;
        // How far any point's marks reach beyond its place (points), offsets and outlines included.
        let marks = self.marks;
        // Rings' outlines by their radius in pixels.
        let mut rings: std::collections::HashMap<u32, Option<tiny_skia::Path>> = std::collections::HashMap::new();
        for run in order.chunk_by(|a, b| group_of(a) == group_of(b)) {
            let Some(g) = run.first().and_then(|i| groups.get(group_of(i) as usize)) else { continue };
            let (mx, my) = g.middle();
            let m = rustgis_data::Coord::new(mx, my);
            let Some(m) = (match &self.plane {
                Some(f) => f.inverse(m),
                None => Some(m),
            }) else {
                continue;
            };
            let (x, y) = ctx.px(m);
            // Off the image by more than the group and its marks can reach: nothing to draw, nor to lay out.
            let reach = (rustgis_map::effects::displaced_reach(g.count as usize, largest, centre, gap, d.placement).max(centre / 2.0)
                + ring_width) as f32
                * place.max(ppp)
                + marks * ppp
                + 4.0;
            if !(x.is_finite() && y.is_finite()) || x < -reach || y < -reach || x > w + reach || y > h + reach {
                continue;
            }
            let members: Vec<&(u32, u32, bool)> = run.iter().filter_map(|i| self.points.get(*i)).collect();
            let style = |p: &(u32, u32, bool)| self.styles.get(p.1 as usize);
            let side = members.iter().filter_map(|p| style(p)).map(|(.., size)| f64::from(*size).max(0.0)).fold(0.0, f64::max);
            let layout = rustgis_map::effects::displaced_layout(members.len(), side, centre, gap, d.placement);
            let at = |(dx, dy): (f64, f64)| {
                let (dx, dy) = (dx as f32 * place, dy as f32 * place);
                (x + dx * cos - dy * sin, y + dx * sin + dy * cos)
            };
            if let Some(colour) = d.ring.filter(|_| ring_width > 0.0) {
                // A ring's outline is stroked once for its radius and filled at each group's middle:
                // stroking it anew for each group took most of a frame of many groups.
                if let Some(r) = layout.ring {
                    let px = (r as f32 * place).max(0.01);
                    let outline = rings.entry(px.to_bits()).or_insert_with(|| {
                        let circle = PathBuilder::from_circle(0.0, 0.0, px)?;
                        circle.stroke(&Stroke { width: ring_width as f32 * ppp, ..Stroke::default() }, 1.0)
                    });
                    if let Some(outline) = outline {
                        pm.fill_path(outline, &paint(colour, 1.0), FillRule::Winding, Transform::from_translate(x, y), None);
                    }
                }
                let mut pb = PathBuilder::new();
                for (a, b) in &layout.lines {
                    if let (Some(a), Some(b)) = (layout.offsets.get(*a), layout.offsets.get(*b)) {
                        let ((ax, ay), (bx, by)) = (at(*a), at(*b));
                        pb.move_to(ax, ay);
                        pb.line_to(bx, by);
                    }
                }
                if let Some(path) = pb.finish() {
                    let st = Stroke { width: ring_width as f32 * ppp, ..Stroke::default() };
                    pm.stroke_path(&path, &paint(colour, 1.0), &st, Transform::identity(), None);
                }
            }
            // Outlined as set (dark grey, as QGIS's default centre symbol is); one clear and with no
            // outline keeps its room and draws nothing.
            let outline = d.centre_outline.filter(|o| o.a() > 0);
            if let Some(fill) = d.centre.filter(|f| centre > 0.0 && (f.a() > 0 || outline.is_some())) {
                let s = Symbol {
                    fill,
                    stroke: outline.unwrap_or(Rgba::new(0, 0, 0, 0)),
                    stroke_width: if outline.is_some() { 0.5 } else { 0.0 },
                    size: centre as f32,
                    marker: rustgis_map::Marker::Circle,
                };
                let _ = crate::draw_marker(pm, x, y, &s, 1.0, None, ppp);
            }
            for (p, off) in members.iter().zip(&layout.offsets) {
                let Some((sym, marks, turn, _)) = style(p) else { continue };
                pm.next_feature(self.blend);
                let (px, py) = at(*off);
                // Only one near enough the picture to reach a label, as the layer's other points:
                // one further off keeps no label off, and would take the frame's room for obstacles
                // from those that do.
                let near = crate::LabelGrid::MARGIN * ctx.view.pixels_per_point as f32;
                if let Some(list) = obstacles.as_deref_mut()
                    && let Some(reach) = crate::marker_obstacle_reach(sym, marks, *turn, ppp)
                    && px >= -near
                    && py >= -near
                    && px <= w + near
                    && py <= h + near
                {
                    let pp = ctx.view.pixels_per_point as f32;
                    list.push((px / pp, py / pp, reach * ppp / pp));
                }
                let halo = p.2.then_some(crate::SELECTION);
                if crate::point_marks::plain(marks, *turn) && halo.is_none() {
                    // Stamped from the sprite the layer's own points use.
                    ctx.stamp_px(pm, px, py, sym);
                } else if crate::point_marks::plain(marks, *turn) {
                    let _ = crate::draw_marker(pm, px, py, sym, 1.0, halo, ppp);
                } else {
                    crate::point_marks::draw(pm, px, py, sym, marks, *turn, halo, ppp);
                }
            }
            pm.end_features();
        }
        pm.end_bands();
    }
}

/// The most cells a heat map's grid holds: 4 Mi, with its margin. Drawing holds three arrays of
/// that size at most (the weights, the densities and the colours, 4 bytes a cell each: 48 MB), so a
/// larger picture (a big export) is worked out on coarser cells, drawn smoothed to its size. A
/// drop shadow's pad adds cells of its own, within the pad's budget ([`HeatGrid::padded`]).
const HEAT_CELLS: usize = 4 << 20;
/// How many cells a heat map's radius spans at most: finer adds nothing a reader sees.
const HEAT_CELLS_PER_RADIUS: f32 = 10.0;

/// A heat map over a picture, on a grid of cells `step` pixels apart: each point's weight is added
/// to the cell it falls in (a point moves at most half a cell: a twentieth of the radius, or more
/// on a picture so large that its cells are coarser than a tenth of the radius), and
/// [`HeatGrid::densities`] spreads each cell that has weight with the kernel once, so drawing costs
/// as many cells as hold points, not as many points. A layer read in place adds each batch first.
pub(crate) struct HeatGrid {
    /// The picture's pixels per cell.
    step: f32,
    /// The grid over the picture.
    cols: usize,
    rows: usize,
    /// The radius in cells, and the cells it reaches, which the weights keep beyond each edge: a
    /// point that far off the picture warms its edge.
    radius: f32,
    reach: usize,
    /// The weights by cell, `cols + 2 × reach` across.
    weights: Vec<f32>,
    /// How far the grid starts left of and above the picture's origin, in pixels: the pad round
    /// a map a drop shadow is cast from, whole cells of it ([`HeatGrid::padded`]).
    origin: (f32, f32),
    /// The columns and rows over the map itself (first and past the last), where the densest
    /// cell is looked for.
    map: (usize, usize, usize, usize),
    /// When the grid couldn't cover a drop shadow's pad round the map: the padded picture's
    /// left, top, right and bottom edges, and the map's width and height, in pixels.
    lacks_pad: Option<[f32; 6]>,
    /// Whether a point's heat reached that pad, so it casts no shadow there.
    heat_past: bool,
}

impl HeatGrid {
    /// A grid over a `size` picture for a kernel of `radius_px` pixels, or None when the radius
    /// isn't a size.
    pub fn new(size: (u32, u32), radius_px: f32) -> Option<HeatGrid> {
        if !(radius_px.is_finite() && radius_px > 0.0) || size.0 == 0 || size.1 == 0 {
            return None;
        }
        let (w, h) = (size.0 as f32, size.1 as f32);
        let mut step = (radius_px / HEAT_CELLS_PER_RADIUS).max(1.0);
        step = step.max(((w as f64 * h as f64 / HEAT_CELLS as f64).sqrt() as f32).ceil());
        let cells = |step: f32| ((w / step).ceil() as usize + 1, (h / step).ceil() as usize + 1, (radius_px / step).ceil() as usize);
        let (mut cols, mut rows, mut reach) = cells(step);
        // The margins can tip a fitted grid over: a step coarser.
        while (cols + 2 * reach).saturating_mul(rows + 2 * reach) > HEAT_CELLS {
            step *= 1.25;
            (cols, rows, reach) = cells(step);
        }
        let n = (cols + 2 * reach) * (rows + 2 * reach);
        Some(HeatGrid {
            step,
            cols,
            rows,
            radius: radius_px / step,
            reach,
            weights: vec![0.0; n],
            origin: (0.0, 0.0),
            map: (0, 0, cols, rows),
            lacks_pad: None,
            heat_past: false,
        })
    }

    /// [`HeatGrid::new`]'s grid over a `size` map, grown by whole cells over the `pad` round it
    /// (a drop shadow's), so the map's cells, and the densest of them, are those without it. The
    /// pad's cells come on top of [`HEAT_CELLS`], 12 bytes each as drawn, and with the pad's own
    /// pixels within its budget (`shadow::pad_limit`, 4 bytes a pixel); past it, the grid is the
    /// map's alone, and [`HeatGrid::heat_past`] tells whether a point's heat reached the pad.
    pub(crate) fn padded(size: (u32, u32), radius_px: f32, pad: crate::shadow::Pad) -> Option<HeatGrid> {
        let g = HeatGrid::new(size, radius_px)?;
        if pad.is_none() {
            return Some(g);
        }
        let whole = |p: u32| (p as f32 / g.step).ceil() as usize;
        let (left, top) = (whole(pad.left), whole(pad.top));
        let (cols, rows) = (g.cols + left + whole(pad.right), g.rows + top + whole(pad.bottom));
        let pixels = pad.around(size.0, size.1).map_or(usize::MAX, |(pw, ph)| {
            (pw as usize).saturating_mul(ph as usize).saturating_sub((size.0 as usize).saturating_mul(size.1 as usize))
        });
        let fits = (cols + 2 * g.reach)
            .checked_mul(rows + 2 * g.reach)
            .filter(|n| (n - g.weights.len()).saturating_mul(3).saturating_add(pixels) <= crate::shadow::pad_limit());
        let Some(n) = fits else {
            let (w, h) = (size.0 as f32, size.1 as f32);
            let edges = [-(pad.left as f32), -(pad.top as f32), w + pad.right as f32, h + pad.bottom as f32, w, h];
            return Some(HeatGrid { lacks_pad: Some(edges), ..g });
        };
        let origin = (left as f32 * g.step, top as f32 * g.step);
        Some(HeatGrid { cols, rows, weights: vec![0.0; n], origin, map: (left, top, left + g.cols, top + g.rows), ..g })
    }

    /// Whether, on a grid that couldn't cover a drop shadow's pad ([`HeatGrid::padded`]), a
    /// point's heat reached the pad: its heat just past the map's edge casts no shadow.
    pub(crate) fn heat_past(&self) -> bool {
        self.heat_past
    }

    /// Adds the points of the rows `rows` keeps, each by its weight (`weight(row)`; None, no
    /// number or below 0 adds nothing), to the cell it falls in. `weight` is asked only for rows
    /// with a point on the grid (the view, any drop shadow's pad round it, and a radius around
    /// that), once each.
    pub fn add(&mut self, ctx: &Ctx, geoms: rustgis_map::Shapes<'_>, rows: &[bool], mut weight: impl FnMut(usize) -> Option<f32>) {
        let (step, m) = (self.step, self.reach as f32);
        let (across, down) = (self.cols + 2 * self.reach, self.rows + 2 * self.reach);
        for (row, g) in geoms.iter().enumerate() {
            let Some(g) = g else { continue };
            if rows.get(row) != Some(&true) {
                continue;
            }
            let one;
            let pts: &[rustgis_geom::Coord] = match &*g {
                Geometry::Point(c) => {
                    one = [*c];
                    &one
                }
                Geometry::MultiPoint(v) => v,
                _ => continue,
            };
            // Worked out only once one of the row's points lands on the grid: an expression weight
            // runs for the points in and near the view, not the whole layer, on every frame.
            let mut wt: Option<Option<f32>> = None;
            for &c in pts {
                let (x, y) = ctx.px(c);
                // The pad's whole cells added after rounding, so a point falls in the map's cell
                // it does without the pad.
                let (i, j) = ((x / step + m).round() + self.map.0 as f32, (y / step + m).round() + self.map.1 as f32);
                // Without the pad: whether the point's heat (the radius round the centre of the
                // cell it is rounded to, as the padded grid would, within a cell) reaches the pad,
                // the padded picture past the map.
                if let Some([x0, y0, x1, y1, w, h]) = self.lacks_pad
                    && !self.heat_past
                    && x.is_finite()
                    && y.is_finite()
                {
                    let r = self.radius * step;
                    let (x, y) = ((i - m - self.map.0 as f32) * step, (j - m - self.map.1 as f32) * step);
                    // The pad's sides, each a rectangle (empty where it pads nothing).
                    let sides = [(x0, y0, 0.0, y1), (w, y0, x1, y1), (0.0, y0, w, 0.0), (0.0, h, w, y1)];
                    let near = |&(left, top, right, bottom): &(f32, f32, f32, f32)| {
                        let (dx, dy) = ((left - x).max(x - right).max(0.0), (top - y).max(y - bottom).max(0.0));
                        left < right && top < bottom && dx * dx + dy * dy < r * r
                    };
                    if sides.iter().any(near) {
                        if wt.get_or_insert_with(|| weight(row).filter(|w| w.is_finite() && *w > 0.0)).is_none() {
                            break;
                        }
                        self.heat_past = true;
                    }
                }
                if !(i.is_finite() && j.is_finite()) || i < 0.0 || j < 0.0 || i >= across as f32 || j >= down as f32 {
                    continue;
                }
                let Some(wt) = *wt.get_or_insert_with(|| weight(row).filter(|w| w.is_finite() && *w > 0.0)) else { break };
                // Held below infinity, so a sum of huge weights still draws (at the ramp's end).
                let cell = &mut self.weights[j as usize * across + i as usize];
                *cell = (*cell + wt).min(f32::MAX);
            }
        }
    }

    /// The densities on the grid over the picture: each cell's weight spread with the quartic
    /// kernel over the cells within the radius, worked out again for every frame as the bins are.
    /// The worst case is a layer covering the whole view: up to 441 multiply-adds per cell (a
    /// 21 × 21 stamp), about 175 M for a 1600 × 1000 view at a 20 pt radius, split over the
    /// threads.
    pub fn densities(&self) -> Vec<f32> {
        let (cols, rows, reach) = (self.cols, self.rows, self.reach as i64);
        let across = cols + 2 * self.reach;
        let r2 = self.radius * self.radius;
        // The kernel at each whole-cell offset, row by row.
        let side = 2 * reach + 1;
        let stamp: Vec<f32> = (0..side * side)
            .map(|k| {
                let (dx, dy) = ((k % side - reach) as f32, (k / side - reach) as f32);
                HeatMap::kernel((dx * dx + dy * dy) / r2)
            })
            .collect();
        // Bands of rows on threads ([`rustgis_data::threads`]): each adds the weight rows that reach
        // it, in the same order as one thread would, so the sums are the same bit for bit.
        let spread = |y0: usize, out: &mut [f32]| {
            let y1 = y0 + out.len() / cols.max(1);
            let down = self.rows + 2 * self.reach;
            for wy in y0..(y1 + 2 * self.reach).min(down) {
                let cy = wy as i64 - reach;
                for (wx, &w) in self.weights[wy * across..][..across].iter().enumerate() {
                    if w == 0.0 {
                        continue;
                    }
                    let cx = wx as i64 - reach;
                    let (x0, x1) = ((cx - reach).max(0), (cx + reach).min(cols as i64 - 1));
                    for y in (cy - reach).max(y0 as i64)..=(cy + reach).min(y1 as i64 - 1) {
                        let line = &stamp[((y - cy + reach) * side) as usize..][..side as usize];
                        let row = &mut out[(y as usize - y0) * cols..][..cols];
                        for x in x0..=x1 {
                            row[x as usize] = (row[x as usize] + w * line[(x - cx + reach) as usize]).min(f32::MAX);
                        }
                    }
                }
            }
        };
        let mut sums = vec![0.0f32; cols * rows];
        let bands = rustgis_data::threads::for_items(rows / 64);
        if bands <= 1 {
            spread(0, &mut sums);
        } else {
            // Each thread takes the next band; the calling thread works too, so a thread that can't
            // be made only slows the frame.
            let per = rows.div_ceil(bands);
            let parts: Vec<std::sync::Mutex<&mut [f32]>> = sums.chunks_mut(per * cols).map(std::sync::Mutex::new).collect();
            let next = std::sync::atomic::AtomicUsize::new(0);
            let work = || {
                loop {
                    let b = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(part) = parts.get(b) else { break };
                    let mut out = part.lock().unwrap_or_else(|e| e.into_inner());
                    spread(b * per, &mut out);
                }
            };
            std::thread::scope(|scope| {
                for _ in 1..parts.len() {
                    let _ = std::thread::Builder::new().name("rustgis-heat".into()).spawn_scoped(scope, work);
                }
                work();
            });
        }
        sums
    }

    /// Draws the densities on `heat.ramp` from 0 to its `max` (else the map's densest cell, or with
    /// no heat on the map the densest past its edge), the lowest fifth fading in from transparent;
    /// a cell with no heat stays clear.
    pub fn draw(&self, pm: &mut Canvas, heat: &HeatMap) {
        let sums = self.densities();
        // In f64: a fixed maximum below f32's range (1e-50) still reads as above 0.
        let (c0, r0, c1, r1) = self.map;
        let on_map = sums.chunks_exact(self.cols).take(r1).skip(r0).flat_map(|row| row.get(c0..c1).unwrap_or_default());
        // With no heat on the map, the densest cell past its edge: that heat casts its shadow.
        let top = heat.drawn_max().unwrap_or_else(|| {
            let most = on_map.copied().fold(0.0, f32::max);
            if most > 0.0 { most as f64 } else { sums.iter().copied().fold(0.0, f32::max) as f64 }
        });
        if !(top.is_finite() && top > 0.0) {
            return;
        }
        let Some(mut cells) = Pixmap::new(self.cols as u32, self.rows as u32) else { return };
        let mut any = false;
        for (px, &v) in cells.pixels_mut().iter_mut().zip(&sums) {
            let t = (v as f64 / top).min(1.0);
            if t <= 0.0 {
                continue;
            }
            let c = rustgis_map::effects::heat_colour(&heat.ramp, t);
            let a = c.0[3];
            let pre = |v: u8| ((v as u16 * a as u16 + 127) / 255) as u8;
            if let Some(p) = tiny_skia::PremultipliedColorU8::from_rgba(pre(c.0[0]), pre(c.0[1]), pre(c.0[2]), a) {
                *px = p;
                any |= a > 0;
            }
        }
        if !any {
            return;
        }
        let paint = PixmapPaint { quality: tiny_skia::FilterQuality::Bilinear, ..PixmapPaint::default() };
        // Cell centres sit on the picture's pixels at multiples of `step`: half a cell back.
        let at = Transform::from_scale(self.step, self.step).pre_translate(-0.5, -0.5).post_translate(-self.origin.0, -self.origin.1);
        pm.draw_pixmap(0, 0, cells.as_ref(), &paint, at, None);
    }
}

/// Polygons extruded upward on screen from their base by their height (`px_per_m` pixels per
/// metre), drawn far to near, with shadows first, then walls (lit by their facing), then roofs.
pub(crate) fn extrude(
    pm: &mut Canvas,
    ctx: &Ctx,
    ds: &Dataset,
    geoms: rustgis_map::Shapes<'_>,
    rows: &[bool],
    x: &Extrusion,
    px_per_m: f64,
    symbol: impl Fn(usize) -> Symbol,
) {
    let shapes = shapes(ctx, ds, geoms, rows, x, px_per_m, symbol);
    if crate::cancel::requested() {
        return;
    }
    paint_shapes(pm, ctx, x, &shapes, true, true);
}

/// How far feature `row` is raised in the oblique view, in pixels at `px_per_m` a metre: where
/// its walls start and how high they stand. The two together stay within the 4000 px cap; a base
/// that comes out no number (a scale with no size) is the ground, so the height's cap is never NaN.
pub(crate) fn raise(x: &Extrusion, ds: &Dataset, row: usize, columns: ExtrusionColumns, px_per_m: f64) -> (f32, f32) {
    let bp = base_within(x.base_metres_at(ds, row, columns) * px_per_m, 4000.0);
    let hp = (x.metres_at(ds, row, columns) * px_per_m).clamp(0.0, 4000.0 - bp) as f32;
    (bp as f32, hp)
}

use crate::bands::LOOK_EVERY;

/// (base centre y, outer rings in pixels, height in pixels, base in pixels, symbol)
type Shape = (f32, Vec<Vec<(f32, f32)>>, f32, f32, Symbol);

fn shapes(
    ctx: &Ctx,
    ds: &Dataset,
    geoms: rustgis_map::Shapes<'_>,
    rows: &[bool],
    x: &Extrusion,
    px_per_m: f64,
    symbol: impl Fn(usize) -> Symbol,
) -> Vec<Shape> {
    let mut shapes: Vec<Shape> = Vec::new();
    let columns = x.columns(ds);
    for (row, g) in geoms.iter().enumerate() {
        if row % LOOK_EVERY == 0 && crate::cancel::requested() {
            return Vec::new();
        }
        let Some(Geometry::Polygon(polys)) = g.as_deref() else { continue };
        if rows.get(row) != Some(&true) {
            continue;
        }
        let (bp, hp) = raise(x, ds, row, columns, px_per_m);
        let rings: Vec<Vec<(f32, f32)>> = polys
            .iter()
            .filter_map(|p| p.first())
            .map(|r| r.iter().map(|c| ctx.px(*c)).filter(|(a, b)| a.is_finite() && b.is_finite()).collect::<Vec<_>>())
            .filter(|r| r.len() >= 3)
            .collect();
        if rings.is_empty() {
            continue;
        }
        let count = rings.iter().map(Vec::len).sum::<usize>().max(1);
        let sum = rings.iter().flatten().map(|p| p.1).sum::<f32>();
        // Preserve ordinary painter order exactly; only widen an overflowing sum.
        let cy = if sum.is_finite() {
            sum / count as f32
        } else {
            (rings.iter().flatten().map(|p| f64::from(p.1)).sum::<f64>() / count as f64) as f32
        };
        shapes.push((cy, rings, hp, bp, symbol(row)));
    }
    // Painted by where they stand on the ground: a part raised over a building behind it may be
    // painted under it; the GPU's depth buffer has no such limit.
    shapes.sort_by(|a, b| a.0.total_cmp(&b.0));
    shapes
}

/// Draws extruded `shapes`: their shadows (`shadows`), then their walls and roofs (`solids`).
fn paint_shapes(pm: &mut Canvas, ctx: &Ctx, x: &Extrusion, shapes: &[Shape], shadows: bool, solids: bool) {
    let poly_path = |rings: &[Vec<(f32, f32)>], dx: f32, dy: f32| {
        let mut pb = PathBuilder::new();
        for r in rings {
            for (i, (px, py)) in r.iter().enumerate() {
                if i == 0 { pb.move_to(px + dx, py + dy) } else { pb.line_to(px + dx, py + dy) }
            }
            pb.close();
        }
        pb.finish()
    };
    let quad = |a: (f32, f32), b: (f32, f32), dx: f32, dy: f32| {
        let mut pb = PathBuilder::new();
        pb.move_to(a.0, a.1);
        pb.line_to(b.0, b.1);
        pb.line_to(b.0 + dx, b.1 + dy);
        pb.line_to(a.0 + dx, a.1 + dy);
        pb.close();
        pb.finish()
    };
    if x.shadows && shadows {
        // Light from the north-west casts shadows to the south-east.
        let shade = paint(Rgba::new(0, 0, 0, 70), 1.0);
        for (n, (_, rings, hp, bp, _)) in shapes.iter().enumerate() {
            if n % LOOK_EVERY == 0 && crate::cancel::requested() {
                break;
            }
            // From the shadow of the base to the shadow of the top.
            let (ox, oy) = (bp * 0.7, bp * 0.35);
            let (sx, sy) = ((bp + hp) * 0.7 - ox, (bp + hp) * 0.35 - oy);
            for r in rings {
                for i in 0..r.len() {
                    if let (Some(a), Some(b)) = (r.get(i), r.get((i + 1) % r.len()))
                        && let Some(p) = quad((a.0 + ox, a.1 + oy), (b.0 + ox, b.1 + oy), sx, sy)
                    {
                        pm.fill_path(&p, &shade, FillRule::Winding, Transform::identity(), None);
                    }
                }
            }
            if let Some(p) = poly_path(rings, ox + sx, oy + sy) {
                pm.fill_path(&p, &shade, FillRule::EvenOdd, Transform::identity(), None);
            }
        }
    }
    let light = (-std::f32::consts::FRAC_1_SQRT_2, -std::f32::consts::FRAC_1_SQRT_2);
    let edge_stroke = Stroke { width: 0.35 * ctx.ppp, ..Stroke::default() };
    if !solids {
        return;
    }
    for (n, (_, rings, hp, bp, sym)) in shapes.iter().enumerate() {
        if n % LOOK_EVERY == 0 && crate::cancel::requested() {
            break;
        }
        let base = sym.fill.with_alpha(255);
        let (foot, up) = (-bp, -(bp + hp));
        // Walls: the back ones first (when drawn), then the ones facing the viewer.
        let mut walls: Vec<(bool, (f32, f32), (f32, f32), f32)> = Vec::new();
        for r in rings {
            let area2: f32 =
                (0..r.len()).filter_map(|i| Some((r.get(i)?, r.get((i + 1) % r.len())?))).map(|(a, b)| a.0 * b.1 - b.0 * a.1).sum();
            for i in 0..r.len() {
                let (Some(a), Some(b)) = (r.get(i), r.get((i + 1) % r.len())) else { continue };
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let len = (dx * dx + dy * dy).sqrt();
                // Sub-pixel edges (detailed coastlines) add nothing but streaks.
                if len < 0.75 {
                    continue;
                }
                let n = if area2 > 0.0 { (dy / len, -dx / len) } else { (-dy / len, dx / len) };
                let facing = n.1 > 0.0;
                let lit = n.0 * light.0 + n.1 * light.1;
                walls.push((facing, *a, *b, lit));
            }
        }
        walls.sort_by_key(|w| w.0);
        for (facing, a, b, lit) in walls {
            if x.face_culling && !facing {
                continue;
            }
            let f = if x.lighting { 0.55 + 0.4 * lit.max(0.0) as f64 } else { 0.75 };
            if let Some(p) = quad((a.0, a.1 + foot), (b.0, b.1 + foot), 0.0, up - foot) {
                pm.fill_path(&p, &paint(base.shade(f), 1.0), FillRule::Winding, Transform::identity(), None);
                pm.stroke_path(&p, &paint(sym.stroke.with_alpha(45), 1.0), &edge_stroke, Transform::identity(), None);
            }
        }
        if let Some(p) = poly_path(rings, 0.0, up) {
            let roof = if x.lighting { base.shade(1.08) } else { base };
            pm.fill_path(&p, &paint(roof, 1.0), FillRule::EvenOdd, Transform::identity(), None);
            pm.stroke_path(
                &p,
                &paint(sym.stroke, 1.0),
                &Stroke { width: sym.stroke_width.max(0.5) * ctx.ppp, ..Stroke::default() },
                Transform::identity(),
                None,
            );
        }
    }
}

// Store float bits as integers so JSON cannot turn a non-finite height or symbol into null.
// This is a disposable internal payload, not a persisted file format.
#[cfg(not(target_arch = "wasm32"))]
type StoredShape = (u32, Vec<Vec<(u32, u32)>>, u32, u32, Rgba, Rgba, u32, u32, rustgis_map::Marker);

#[cfg(not(target_arch = "wasm32"))]
fn encode_shape(shape: &Shape) -> rustgis_data::Result<Vec<u8>> {
    let (cy, rings, hp, bp, sym) = shape;
    let stored: StoredShape = (
        cy.to_bits(),
        rings.iter().map(|r| r.iter().map(|(x, y)| (x.to_bits(), y.to_bits())).collect()).collect(),
        hp.to_bits(),
        bp.to_bits(),
        sym.fill,
        sym.stroke,
        sym.stroke_width.to_bits(),
        sym.size.to_bits(),
        sym.marker,
    );
    serde_json::to_vec(&stored).map_err(|e| rustgis_data::DataError::Format(e.to_string()))
}

#[cfg(not(target_arch = "wasm32"))]
fn decode_shape(bytes: &[u8]) -> rustgis_data::Result<Shape> {
    let (cy, rings, hp, bp, fill, stroke, width, size, marker): StoredShape =
        serde_json::from_slice(bytes).map_err(|e| rustgis_data::DataError::Format(e.to_string()))?;
    Ok((
        f32::from_bits(cy),
        rings.into_iter().map(|r| r.into_iter().map(|(x, y)| (f32::from_bits(x), f32::from_bits(y))).collect()).collect(),
        f32::from_bits(hp),
        f32::from_bits(bp),
        Symbol { fill, stroke, stroke_width: f32::from_bits(width), size: f32::from_bits(size), marker },
    ))
}

/// Global painter ordering and a separate shadow pass, without retaining every feature.
pub(crate) struct ExtrusionSpool {
    #[cfg(not(target_arch = "wasm32"))]
    disk: rustgis_data::source::spill::Ordered,
    #[cfg(target_arch = "wasm32")]
    shapes: Vec<Shape>,
}
#[cfg(test)]
thread_local! {
    pub(crate) static SPOOL_FAILURE: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn check_spool_failure(stage: &str) -> rustgis_data::Result<()> {
    if SPOOL_FAILURE.with(|s| s.get() == Some(stage)) {
        return Err(rustgis_data::DataError::Format(format!("injected spool {stage} failure")));
    }
    Ok(())
}

impl ExtrusionSpool {
    pub fn new() -> rustgis_data::Result<Self> {
        #[cfg(test)]
        check_spool_failure("create")?;
        Ok(Self {
            #[cfg(not(target_arch = "wasm32"))]
            disk: rustgis_data::source::spill::Ordered::new()?,
            #[cfg(target_arch = "wasm32")]
            shapes: Vec::new(),
        })
    }
    pub fn add(
        &mut self,
        ctx: &Ctx,
        ds: &Dataset,
        geoms: rustgis_map::Shapes<'_>,
        rows: &[bool],
        x: &Extrusion,
        px_per_m: f64,
        symbol: impl Fn(usize) -> Symbol,
    ) -> rustgis_data::Result<()> {
        #[cfg(test)]
        check_spool_failure("insert")?;
        for shape in shapes(ctx, ds, geoms, rows, x, px_per_m, symbol) {
            #[cfg(not(target_arch = "wasm32"))]
            self.disk.insert(f64::from(shape.0), &encode_shape(&shape)?)?;
            #[cfg(target_arch = "wasm32")]
            self.shapes.push(shape);
        }
        Ok(())
    }
    /// Draws the spooled shapes as [`paint_shapes`] does, every shadow before any wall; an error
    /// if the spool can't be read back.
    pub fn draw(&mut self, pm: &mut Canvas, ctx: &Ctx, x: &Extrusion) -> rustgis_data::Result<()> {
        #[cfg(test)]
        check_spool_failure("draw")?;
        #[cfg(not(target_arch = "wasm32"))]
        for shadows in [true, false].into_iter().filter(|shadow| !*shadow || x.shadows) {
            self.disk.visit(|bytes| {
                let shape = decode_shape(bytes)?;
                paint_shapes(pm, ctx, x, std::slice::from_ref(&shape), shadows, !shadows);
                Ok(())
            })?;
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.shapes.sort_by(|a, b| a.0.total_cmp(&b.0));
            paint_shapes(pm, ctx, x, &self.shapes, true, true);
        }
        Ok(())
    }
}

/// A base in pixels within 0..=`cap`, 0 when it is no number, so the height's cap above it is
/// always a number.
pub fn base_within(v: f64, cap: f64) -> f64 {
    if v.is_nan() { 0.0 } else { v.clamp(0.0, cap.max(0.0)) }
}

/// The light of a tilted view's extrusions, as MapLibre's default: from the view's upper left,
/// mostly overhead (toward it: right, down the screen and up, in ground px).
pub const LIGHT: (f64, f64, f64) = (-0.25, -0.43, 0.87);

/// The part of the polygon `pts` (ground px) down the view no farther than `v_max`: what stands
/// in front of the eye ([`rustgis_map::Camera::near_v`]). Sutherland–Hodgman against one edge.
/// A polygon wholly behind the eye (or with no number in it) comes back empty: nothing of it is
/// drawn. Where an edge crosses the limit its ends differ in v, so the division is safe.
pub fn clip_near(pts: &[(f64, f64)], v_max: f64) -> Vec<(f64, f64)> {
    let mut out = Vec::with_capacity(pts.len() + 2);
    for i in 0..pts.len() {
        let (Some(&a), Some(&b)) = (pts.get(i), pts.get((i + 1) % pts.len())) else { continue };
        let (ina, inb) = (a.1 <= v_max, b.1 <= v_max);
        if ina {
            out.push(a);
        }
        if ina != inb {
            let t = (v_max - a.1) / (b.1 - a.1);
            out.push((a.0 + (b.0 - a.0) * t, v_max));
        }
    }
    out
}

/// The part of the segment a–b (ground px) no farther down the view than `v_max`.
fn clip_segment(a: (f64, f64), b: (f64, f64), v_max: f64) -> Option<((f64, f64), (f64, f64))> {
    let at = |p: (f64, f64), q: (f64, f64)| {
        let t = (v_max - p.1) / (q.1 - p.1);
        (p.0 + (q.0 - p.0) * t, v_max)
    };
    match (a.1 <= v_max, b.1 <= v_max) {
        (true, true) => Some((a, b)),
        (true, false) => Some((a, at(a, b))),
        (false, true) => Some((at(b, a), b)),
        (false, false) => None,
    }
}

/// A wall of an extruded feature in a tilted view ([`tilted_walls`]).
pub struct TiltedWall {
    /// How far up the view it stands (ground px; smaller is farther).
    pub depth: f64,
    /// Its corners on screen (logical px): foot a, foot b, top b, top a.
    pub quad: [(f64, f64); 4],
    /// Its ends a and b on the ground (ground px), cut as `quad` is.
    pub ends: [(f64, f64); 2],
    /// The shades (multipliers of the fill colour) of its top and its foot.
    pub top: f64,
    pub foot: f64,
}

/// The walls of a feature whose outer `rings` (ground px, [`rustgis_map::Camera::ground_px`])
/// stand from `base` px up to `base + up` px, in a tilted `w`×`h` view of `cam`, far first: with
/// `culling`, only those facing the eye; with `lighting`, lit by the way they face MapLibre's
/// default light and darker toward their foot. Both the settled frame and the moving view's
/// mesh draw these.
pub fn tilted_walls(
    cam: &rustgis_map::Camera,
    w: f64,
    h: f64,
    rings: &[Vec<(f64, f64)>],
    holes: &[Vec<(f64, f64)>],
    base: f64,
    up: f64,
    culling: bool,
    lighting: bool,
) -> Vec<TiltedWall> {
    let (eu, ev, _) = cam.eye(h);
    let light_len = LIGHT.0.hypot(LIGHT.1).max(1e-9);
    let at = |u: f64, v: f64, up: f64| cam.project_raised(u, v, up, w, h).filter(|p| p.0.is_finite() && p.1.is_finite());
    // Walls reaching behind the eye are cut where they still stand in front of it.
    let v_max = cam.near_v(base + up, h);
    let mut walls = Vec::new();
    // A hole's walls face into it (a courtyard).
    for (r, hole) in rings.iter().map(|r| (r, false)).chain(holes.iter().map(|r| (r, true))) {
        let area2: f64 =
            (0..r.len()).filter_map(|i| Some((r.get(i)?, r.get((i + 1) % r.len())?))).map(|(a, b)| a.0 * b.1 - b.0 * a.1).sum();
        for i in 0..r.len() {
            let (Some(&a), Some(&b)) = (r.get(i), r.get((i + 1) % r.len())) else { continue };
            let (du, dv) = (b.0 - a.0, b.1 - a.1);
            let len = du.hypot(dv);
            if len <= 0.0 {
                continue;
            }
            // The outward normal (the rings wind either way).
            let nrm = if (area2 > 0.0) != hole { (dv / len, -du / len) } else { (-dv / len, du / len) };
            let mid = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
            if culling && nrm.0 * (eu - mid.0) + nrm.1 * (ev - mid.1) <= 0.0 {
                continue;
            }
            let Some((a, b)) = clip_segment(a, b, v_max) else { continue };
            let mid = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
            let (Some(fa), Some(fb), Some(tb), Some(ta)) =
                (at(a.0, a.1, base), at(b.0, b.1, base), at(b.0, b.1, base + up), at(a.0, a.1, base + up))
            else {
                continue;
            };
            let lit = ((nrm.0 * LIGHT.0 + nrm.1 * LIGHT.1) / light_len).max(0.0);
            // Darker toward the foot, as MapLibre's vertical gradient.
            let (top, foot) = if lighting { (0.6 + 0.4 * lit, (0.6 + 0.4 * lit) * 0.72) } else { (0.8, 0.8) };
            walls.push(TiltedWall { depth: mid.1, quad: [fa, fb, tb, ta], ends: [a, b], top, foot });
        }
    }
    walls.sort_by(|a, b| a.depth.total_cmp(&b.depth));
    walls
}

/// How far (ground px) the shadow of a feature raised `up` px falls from it, away from the light.
pub fn shadow_shift(up: f64) -> (f64, f64) {
    (-LIGHT.0 / LIGHT.2 * up, -LIGHT.1 / LIGHT.2 * up)
}

/// The sides of the shadow a feature standing from `base` px up to `base + up` px casts on the
/// ground in a tilted view: a convex polygon (screen, logical px) between each edge of its outer
/// `rings` (ground px) moved by [`shadow_shift`] of `base` and moved by that of `base + up`, cut
/// where it reaches behind the eye. Its footprint moved by the shift of `base + up` completes it.
pub fn tilted_shadow_quads(
    cam: &rustgis_map::Camera,
    w: f64,
    h: f64,
    rings: &[Vec<(f64, f64)>],
    base: f64,
    up: f64,
) -> Vec<Vec<(f64, f64)>> {
    let at = |p: (f64, f64)| cam.project_raised(p.0, p.1, 0.0, w, h).filter(|p| p.0.is_finite() && p.1.is_finite());
    tilted_shadow_sides(cam, h, rings, base, up)
        .into_iter()
        .filter_map(|side| side.into_iter().map(at).collect::<Option<Vec<_>>>().filter(|p| p.len() >= 3))
        .collect()
}

/// [`tilted_shadow_quads`] on the ground (ground px), not yet seen in perspective: each side cut
/// where it reaches behind the eye of an `h` px tall view of `cam`.
pub fn tilted_shadow_sides(cam: &rustgis_map::Camera, h: f64, rings: &[Vec<(f64, f64)>], base: f64, up: f64) -> Vec<Vec<(f64, f64)>> {
    let (bu, bv) = shadow_shift(base);
    let (du, dv) = shadow_shift(base + up);
    let v_max = cam.near_v(0.0, h);
    let mut out = Vec::new();
    for r in rings {
        for i in 0..r.len() {
            let (Some(&a), Some(&b)) = (r.get(i), r.get((i + 1) % r.len())) else { continue };
            out.push(clip_near(&[(a.0 + bu, a.1 + bv), (b.0 + bu, b.1 + bv), (b.0 + du, b.1 + dv), (a.0 + du, a.1 + dv)], v_max));
        }
    }
    out
}

/// Polygons extruded in perspective in a tilted view, as MapLibre's fill extrusions: each
/// feature's walls stand from its base (0 on the ground) and its roof is raised by its height
/// above them (converted at the feature's place by `m_per_unit`, the ground metres per map unit
/// there). Features and walls are drawn far to near; walls facing away from the eye are culled,
/// walls are lit by the way they face the light and shade darker toward their base, and
/// features fade into `fog` with distance as the ground does.
///
/// When `opacity < 1.0`, or with another blend, draws onto an offscreen pixmap sized to the layer's clamped screen box
/// instead of the full viewport, so back walls do not show through roofs without paying for a
/// full-viewport buffer (#2640).
#[expect(clippy::too_many_arguments, reason = "matches extrude_tilted render inputs plus layer opacity")]
pub(crate) fn extrude_tilted_with_opacity(
    pm: &mut Pixmap,
    view: &View,
    ds: &Dataset,
    geoms: rustgis_map::Shapes<'_>,
    rows: &[bool],
    x: &Extrusion,
    m_per_unit: impl Fn(rustgis_geom::Coord) -> f64,
    fog: Rgba,
    (opacity, blend): (f32, tiny_skia::BlendMode),
    symbol: impl Fn(usize) -> Symbol,
) {
    let cam = view.camera;
    let (w, h) = (view.width, view.height);
    let ppp = view.pixels_per_point as f32;
    let far = rustgis_map::camera::FAR;
    type Rings = Vec<Vec<(f64, f64)>>;
    // (centroid depth along the view, outer rings and holes in ground px, base and height in
    // ground px, fog, row)
    let mut shapes: Vec<(f64, Rings, Rings, f64, f64, f64, usize)> = Vec::new();
    let columns = x.columns(ds);
    for (row, g) in geoms.iter().enumerate() {
        if row % LOOK_EVERY == 0 && crate::cancel::requested() {
            return;
        }
        let Some(Geometry::Polygon(polys)) = g.as_deref() else { continue };
        if rows.get(row) != Some(&true) {
            continue;
        }
        // Thinned on screen: a point closer than about a pixel to the last kept adds a sliver.
        let mut rings = Vec::new();
        let (mut sum, mut n) = (rustgis_geom::Coord::new(0.0, 0.0), 0.0);
        // Drawn while any of its outline is in front of the eye and within the view's reach.
        let mut in_reach = false;
        let mut holes = Vec::new();
        for (k, r) in polys.iter().flat_map(|p| p.iter().enumerate()) {
            let mut kept: Vec<(f64, f64)> = Vec::new();
            let mut last: Option<(f64, f64)> = None;
            for c in r {
                if !c.is_finite() {
                    continue;
                }
                let g = cam.ground_px(*c);
                if !g.0.is_finite() || !g.1.is_finite() {
                    continue;
                }
                let s = cam.project_raised(g.0, g.1, 0.0, w, h);
                let near = match (s, last) {
                    (Some(s), Some(l)) => (s.0 - l.0).hypot(s.1 - l.1) < 0.75,
                    _ => false,
                };
                if !near {
                    kept.push(g);
                    last = s;
                }
                if k == 0 {
                    sum = rustgis_geom::Coord::new(sum.x + c.x, sum.y + c.y);
                    n += 1.0;
                }
                in_reach |= cam.depth_scale(*c, h).is_some_and(|k| k * far >= 1.0);
            }
            if kept.len() >= 3 {
                if k == 0 { rings.push(kept) } else { holes.push(kept) }
            }
        }
        if rings.is_empty() || n == 0.0 || !in_reach {
            continue;
        }
        let centroid = rustgis_geom::Coord::new(sum.x / n, sum.y / n);
        let depth_y = cam.ground_px(centroid).1;
        if !centroid.is_finite() || !depth_y.is_finite() {
            continue;
        }
        // At the feature's own scale (Web Mercator stretches the ground toward the poles).
        let (unit, res) = (m_per_unit(centroid).max(1e-9), cam.res.max(1e-9));
        let base = base_within(x.base_metres_at(ds, row, columns) / unit / res, 1e7);
        let up = (x.metres_at(ds, row, columns) / unit / res).clamp(0.0, 1e7 - base);
        // Fog on the way to the view's reach, by the middle of the feature.
        let depth = cam.depth_scale(centroid, h).map_or(1.0, |k| 1.0 / k.max(1e-9));
        let t = ((depth - far * 0.5) / (far * 0.5)).clamp(0.0, 1.0);
        shapes.push((depth_y, rings, holes, base, up, t * t * (3.0 - 2.0 * t), row));
    }
    if shapes.is_empty() || crate::cancel::requested() {
        return;
    }
    // Far (up the screen) first.
    shapes.sort_by(|a, b| a.0.total_cmp(&b.0));
    let at = |u: f64, v: f64, up: f64| cam.project_raised(u, v, up, w, h).map(|(x, y)| (x as f32 * ppp, y as f32 * ppp));
    let px = |p: (f64, f64)| (p.0 as f32 * ppp, p.1 as f32 * ppp);
    // Compute a tight clamped screen pixel box when an offscreen translucent buffer is needed so
    // we allocate only the pixels this extruded layer can touch, not the entire viewport.
    let (mut own_pm, origin_x, origin_y) = if opacity < 1.0 || blend != tiny_skia::BlendMode::SourceOver {
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
        let mut grow_pt = |p: (f32, f32)| {
            if p.0.is_finite() && p.1.is_finite() {
                min_x = min_x.min(p.0);
                min_y = min_y.min(p.1);
                max_x = max_x.max(p.0);
                max_y = max_y.max(p.1);
            }
        };
        for (n, (_, rings, holes, base, up, _, _)) in shapes.iter().enumerate() {
            if n % LOOK_EVERY == 0 && crate::cancel::requested() {
                return;
            }
            let top = *base + *up;
            for r in rings.iter().chain(holes) {
                for &(u, v) in clip_near(r, cam.near_v(*base, h)).iter() {
                    if let Some(p) = at(u, v, *base) {
                        grow_pt(p);
                    }
                }
                for &(u, v) in clip_near(r, cam.near_v(top, h)).iter() {
                    if let Some(p) = at(u, v, top) {
                        grow_pt(p);
                    }
                }
            }
            if x.shadows {
                for q in tilted_shadow_quads(&cam, w, h, rings, *base, *up) {
                    for pt in q {
                        grow_pt(px(pt));
                    }
                }
                let (du, dv) = shadow_shift(top);
                for r in rings {
                    let moved: Vec<_> = r.iter().map(|&(u, v)| (u + du, v + dv)).collect();
                    for &(u, v) in clip_near(&moved, cam.near_v(0.0, h)).iter() {
                        if let Some(p) = at(u, v, 0.0) {
                            grow_pt(p);
                        }
                    }
                }
            }
        }
        if !(min_x.is_finite() && min_y.is_finite() && max_x.is_finite() && max_y.is_finite()) {
            return;
        }
        let pad = (2.0 * ppp).ceil();
        let x0 = (min_x - pad).floor().max(0.0) as i32;
        let y0 = (min_y - pad).floor().max(0.0) as i32;
        let x1 = (max_x + pad).ceil().min(pm.width() as f32) as i32;
        let y1 = (max_y + pad).ceil().min(pm.height() as f32) as i32;
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let (bw, bh) = ((x1 - x0) as u32, (y1 - y0) as u32);
        let Some(buf) = Pixmap::new(bw, bh) else { return };
        (Some(buf), x0, y0)
    } else {
        (None, 0, 0)
    };
    let target: &mut Pixmap = match &mut own_pm {
        Some(buf) => buf,
        None => pm,
    };
    let xf = Transform::from_translate(-origin_x as f32, -origin_y as f32);
    let path = |pts: &[(f32, f32)]| {
        let mut pb = PathBuilder::new();
        for (i, p) in pts.iter().enumerate() {
            if i == 0 { pb.move_to(p.0, p.1) } else { pb.line_to(p.0, p.1) }
        }
        pb.close();
        pb.finish()
    };
    if x.shadows
        && let Some(mut shade_layer) = Pixmap::new(target.width(), target.height())
    {
        // Cast on the ground away from the light: every piece opaque on a layer of its own, laid
        // over the map once, so where pieces (or neighbours' shadows) overlap it is no darker.
        let shade = paint(Rgba::new(0, 0, 0, 255), 1.0);
        for (n, (_, rings, _, base, up, _, _)) in shapes.iter().enumerate() {
            if n % LOOK_EVERY == 0 && crate::cancel::requested() {
                return;
            }
            for q in tilted_shadow_quads(&cam, w, h, rings, *base, *up) {
                let q: Vec<_> = q.into_iter().map(px).collect();
                if let Some(p) = path(&q) {
                    shade_layer.fill_path(&p, &shade, FillRule::Winding, xf, None);
                }
            }
            let (du, dv) = shadow_shift(*base + *up);
            for r in rings {
                let moved: Vec<_> = r.iter().map(|&(u, v)| (u + du, v + dv)).collect();
                let shifted: Option<Vec<_>> = clip_near(&moved, cam.near_v(0.0, h)).into_iter().map(|(u, v)| at(u, v, 0.0)).collect();
                if let Some(p) = shifted.as_deref().and_then(path) {
                    shade_layer.fill_path(&p, &shade, FillRule::Winding, xf, None);
                }
            }
        }
        let over = PixmapPaint { opacity: 60.0 / 255.0, ..PixmapPaint::default() };
        target.draw_pixmap(0, 0, shade_layer.as_ref(), &over, Transform::identity(), None);
    }
    for (n, (_, rings, holes, base, up, fogged, row)) in shapes.iter().enumerate() {
        if n % LOOK_EVERY == 0 && crate::cancel::requested() {
            return;
        }
        let sym = symbol(*row);
        let fill = sym.fill.with_alpha(255).lerp(fog, *fogged);
        for wall in tilted_walls(&cam, w, h, rings, holes, *base, *up, x.face_culling, x.lighting) {
            let [fa, fb, tb, ta] = wall.quad.map(px);
            let (top, foot) = (fill.shade(wall.top), fill.shade(wall.foot));
            // A hair longer each way, so neighbouring walls leave no seam between them.
            let grow = |p: (f32, f32), q: (f32, f32)| {
                let (dx, dy) = (p.0 - q.0, p.1 - q.1);
                let l = dx.hypot(dy).max(1e-6);
                (p.0 + dx / l * 0.4 * ppp, p.1 + dy / l * 0.4 * ppp)
            };
            let quad = [grow(fa, fb), grow(fb, fa), grow(tb, ta), grow(ta, tb)];
            let Some(p) = path(&quad) else { continue };
            let mid = |p: (f32, f32), q: (f32, f32)| Point::from_xy((p.0 + q.0) / 2.0, (p.1 + q.1) / 2.0);
            let color = |c: Rgba| tiny_skia::Color::from_rgba8(c.r(), c.g(), c.b(), 255);
            let shader = LinearGradient::new(
                mid(fa, fb),
                mid(ta, tb),
                vec![GradientStop::new(0.0, color(foot)), GradientStop::new(1.0, color(top))],
                SpreadMode::Pad,
                Transform::identity(),
            );
            let paint_wall = match shader {
                Some(shader) => Paint { shader, anti_alias: true, ..Paint::default() },
                None => paint(top, 1.0),
            };
            target.fill_path(&p, &paint_wall, FillRule::Winding, xf, None);
        }
        // The roof, over its walls, open over its holes.
        let mut pb = PathBuilder::new();
        for r in rings.iter().chain(holes) {
            // Cut where it reaches behind the eye.
            let top = *base + *up;
            let pts: Option<Vec<_>> = clip_near(r, cam.near_v(top, h)).into_iter().map(|(u, v)| at(u, v, top)).collect();
            let pts = pts.filter(|p| p.len() >= 3);
            let Some(pts) = pts else { continue };
            for (i, p) in pts.iter().enumerate() {
                if i == 0 { pb.move_to(p.0, p.1) } else { pb.line_to(p.0, p.1) }
            }
            pb.close();
        }
        if let Some(p) = pb.finish() {
            target.fill_path(&p, &paint(fill, 1.0), FillRule::EvenOdd, xf, None);
            let edge = sym.stroke.lerp(fog, *fogged).with_alpha(110);
            target.stroke_path(&p, &paint(edge, 1.0), &Stroke { width: 0.6 * ppp, ..Stroke::default() }, xf, None);
        }
    }
    if let Some(own) = own_pm {
        let over = PixmapPaint { opacity, blend_mode: blend, ..PixmapPaint::default() };
        crate::color_blend::place_pixmap(&mut pm.as_mut(), origin_x, origin_y, own.as_ref(), &over);
    }
}

/// [`extrude_tilted_with_opacity`] at full opacity (used by unit tests).
#[cfg(test)]
pub(crate) fn extrude_tilted(
    pm: &mut Pixmap,
    view: &View,
    ds: &Dataset,
    geoms: rustgis_map::Shapes<'_>,
    rows: &[bool],
    x: &Extrusion,
    m_per_unit: impl Fn(rustgis_geom::Coord) -> f64,
    fog: Rgba,
    symbol: impl Fn(usize) -> Symbol,
) {
    extrude_tilted_with_opacity(pm, view, ds, geoms, rows, x, m_per_unit, fog, (1.0, tiny_skia::BlendMode::SourceOver), symbol);
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod spool_tests {
    use super::*;
    #[test]
    fn spool_payload_preserves_all_float_bits_and_large_finite_centres() {
        let symbol = Symbol { stroke_width: f32::NAN, size: f32::INFINITY, ..Symbol::default_for(rustgis_data::GeometryType::Polygon, 1) };
        let shape = (1.0, vec![vec![(f32::MAX, -0.0)]], f32::NAN, -0.0f32, symbol);
        let decoded = decode_shape(&encode_shape(&shape).unwrap()).unwrap();
        assert_eq!(decoded.0.to_bits(), shape.0.to_bits());
        assert_eq!(decoded.1[0][0].0.to_bits(), f32::MAX.to_bits());
        assert_eq!(decoded.1[0][0].1.to_bits(), (-0.0f32).to_bits());
        assert_eq!(decoded.2.to_bits(), shape.2.to_bits());
        assert_eq!(decoded.3.to_bits(), shape.3.to_bits(), "the base keeps its bits");
        assert_eq!(decoded.4.stroke_width.to_bits(), symbol.stroke_width.to_bits());
        assert_eq!(decoded.4.size.to_bits(), symbol.size.to_bits());
        let view = View {
            width: 100.0,
            height: 100.0,
            pixels_per_point: 1.0,
            camera: rustgis_map::Camera::new(rustgis_geom::Coord::new(0.0, 0.0), 1.0),
            sky: false,
        };
        let ctx = Ctx {
            view: &view,
            ppp: 1.0,
            wireframe: false,
            cull: rustgis_geom::Extent::EMPTY,
            past: 0.0,
            globe: None,
            sprites: Default::default(),
            bursts: Default::default(),
        };
        let geom = Geometry::Polygon(vec![vec![vec![
            rustgis_geom::Coord::new(0.0, -2e38),
            rustgis_geom::Coord::new(1.0, -2e38),
            rustgis_geom::Coord::new(1.0, -2e38),
            rustgis_geom::Coord::new(0.0, -2e38),
        ]]]);
        let ds = Dataset::new("large", rustgis_data::GeometryType::Polygon, vec![]);
        let x = Extrusion { height: 1.0, shadows: true, ..Extrusion::default() };
        let got = shapes(&ctx, &ds, rustgis_map::Shapes::Refs(&[Some(&geom)]), &[true], &x, 1.0, |_| symbol);
        assert_eq!(got.len(), 1);
        assert!(got[0].0.is_finite());
        let ordered = rustgis_data::source::spill::Ordered::new().unwrap();
        ordered.insert(f64::from(got[0].0), &encode_shape(&got[0]).unwrap()).unwrap();
        ordered
            .visit(|bytes| {
                decode_shape(bytes)?;
                Ok(())
            })
            .unwrap();
    }

    /// A heat map's grid (#882 piece 8b): a lone point gives its weight at its centre, the
    /// quartic kernel's 0.5625 half a radius away and nothing past the radius; points sum, and a
    /// point up to a radius off the picture warms its edge.
    #[test]
    fn a_heat_grid_spreads_each_point_by_the_quartic_kernel() {
        let view = View {
            width: 200.0,
            height: 200.0,
            pixels_per_point: 1.0,
            camera: rustgis_map::Camera::new(rustgis_geom::Coord::new(0.0, 0.0), 1.0),
            sky: false,
        };
        let ctx = Ctx {
            view: &view,
            ppp: 1.0,
            wireframe: false,
            cull: rustgis_geom::Extent::EMPTY,
            past: 0.0,
            globe: None,
            sprites: Default::default(),
            bursts: Default::default(),
        };
        let at = |grid: &HeatGrid, x: usize, y: usize| grid.densities()[y * grid.cols + x];
        let densest = |grid: &HeatGrid| grid.densities().into_iter().fold(0.0, f32::max);
        // A 10 px radius: one cell per pixel.
        let mut grid = HeatGrid::new((200, 200), 10.0).unwrap();
        assert_eq!(grid.step, 1.0);
        // (The renderer's points are projected already: 1 px is 1 m of Web Mercator here.)
        let east = |px: f64| Geometry::Point(rustgis_geom::Coord::new(px - 100.0, 0.0));
        let centre = east(100.0);
        let (cx, cy) = ctx.px(rustgis_geom::Coord::new(0.0, 0.0));
        let (cx, cy) = (cx.round() as usize, cy.round() as usize);
        assert_eq!((cx, cy), (100, 100), "the camera's centre is the picture's");
        grid.add(&ctx, rustgis_map::Shapes::Refs(&[Some(&centre)]), &[true], |_| Some(2.0));
        assert_eq!(at(&grid, cx, cy), 2.0, "its weight at its centre");
        assert!((at(&grid, cx + 5, cy) - 2.0 * 0.5625).abs() < 1e-6, "the kernel at half the radius");
        assert_eq!(at(&grid, cx + 10, cy), 0.0, "nothing from the radius on");
        assert_eq!(densest(&grid), 2.0);
        // Another point adds; a row left out, a weight that is no number or below 0 adds nothing.
        grid.add(&ctx, rustgis_map::Shapes::Refs(&[Some(&centre), Some(&centre), Some(&centre)]), &[true, false, true], |row| match row {
            0 => Some(1.0),
            1 => Some(100.0),
            _ => Some(f32::NAN),
        });
        grid.add(&ctx, rustgis_map::Shapes::Refs(&[Some(&centre)]), &[true], |_| Some(-5.0));
        grid.add(&ctx, rustgis_map::Shapes::Refs(&[Some(&centre)]), &[true], |_| None);
        assert_eq!(at(&grid, cx, cy), 3.0);
        // A point a radius off the picture still warms its edge; one farther doesn't.
        let mut edge = HeatGrid::new((200, 200), 10.0).unwrap();
        edge.add(&ctx, rustgis_map::Shapes::Refs(&[Some(&east(205.0))]), &[true], |_| Some(1.0));
        assert!(at(&edge, 200, cy) > 0.0 && at(&edge, 196, cy) > 0.0, "5 px off the picture warms its edge");
        let mut far = HeatGrid::new((200, 200), 10.0).unwrap();
        far.add(&ctx, rustgis_map::Shapes::Refs(&[Some(&east(215.0))]), &[true], |_| Some(1.0));
        assert_eq!(densest(&far), 0.0, "15 px off, nothing");
        // The weight is asked only of rows with a point on the grid, once each.
        let (mut asked, twice) = (Vec::new(), Geometry::MultiPoint(vec![rustgis_geom::Coord::new(0.0, 0.0); 2]));
        far.add(&ctx, rustgis_map::Shapes::Refs(&[Some(&east(215.0)), Some(&twice), Some(&east(5000.0))]), &[true, true, true], |row| {
            asked.push(row);
            Some(1.0)
        });
        assert_eq!(asked, [1]);
        assert_eq!(densest(&far), 2.0, "both of the row's points");
        // A large radius works on coarser cells, the radius in cells capped.
        let coarse = HeatGrid::new((200, 200), 100.0).unwrap();
        assert_eq!((coarse.step, coarse.radius), (10.0, 10.0));
        // A tall picture is spread in bands on threads: the same sums as one cell at a time.
        let mut tall = HeatGrid::new((300, 3000), 30.0).unwrap();
        for k in 0..tall.weights.len() {
            if k % 37 == 0 {
                tall.weights[k] = (k % 11) as f32 + 0.5;
            }
        }
        let got = tall.densities();
        let mut want = vec![0.0f32; tall.cols * tall.rows];
        let (across, reach) = (tall.cols + 2 * tall.reach, tall.reach as i64);
        for (k, &w) in tall.weights.iter().enumerate().filter(|(_, w)| **w != 0.0) {
            let (cx, cy) = ((k % across) as i64 - reach, (k / across) as i64 - reach);
            for y in (cy - reach).max(0)..=(cy + reach).min(tall.rows as i64 - 1) {
                for x in (cx - reach).max(0)..=(cx + reach).min(tall.cols as i64 - 1) {
                    let (dx, dy) = ((x - cx) as f32, (y - cy) as f32);
                    want[y as usize * tall.cols + x as usize] += w * HeatMap::kernel((dx * dx + dy * dy) / (tall.radius * tall.radius));
                }
            }
        }
        assert!(got == want, "banded sums differ");
        // A huge picture stays within the cell budget, margin and all.
        let big = HeatGrid::new((40_000, 40_000), 2.0).unwrap();
        assert!(big.weights.len() <= HEAT_CELLS && big.cols * big.rows <= HEAT_CELLS, "{} cells", big.weights.len());
        assert!(HeatGrid::new((200, 200), 0.0).is_none() && HeatGrid::new((200, 200), f32::NAN).is_none());
        assert!(HeatGrid::new((0, 200), 5.0).is_none());
    }

    #[test]
    fn a_spooled_shape_keeps_its_base_within_the_cap() {
        let symbol = Symbol::default_for(rustgis_data::GeometryType::Polygon, 1);
        let view = View {
            width: 100.0,
            height: 100.0,
            pixels_per_point: 1.0,
            camera: rustgis_map::Camera::new(rustgis_geom::Coord::new(0.0, 0.0), 1.0),
            sky: false,
        };
        let ctx = Ctx {
            view: &view,
            ppp: 1.0,
            wireframe: false,
            cull: rustgis_geom::Extent::EMPTY,
            past: 0.0,
            globe: None,
            sprites: Default::default(),
            bursts: Default::default(),
        };
        let c = rustgis_geom::Coord::new;
        let geom = Geometry::Polygon(vec![vec![vec![c(0.0, 0.0), c(1.0, 0.0), c(1.0, 1.0), c(0.0, 1.0), c(0.0, 0.0)]]]);
        let ds = Dataset::new("b", rustgis_data::GeometryType::Polygon, vec![]);
        let shape = |x: &Extrusion| shapes(&ctx, &ds, rustgis_map::Shapes::Refs(&[Some(&geom)]), &[true], x, 2.0, |_| symbol).remove(0);
        let raised = shape(&Extrusion { height: 10.0, base: 5.0, ..Extrusion::default() });
        assert_eq!((raised.2, raised.3), (20.0, 10.0), "20 px high from 10 px up");
        let decoded = decode_shape(&encode_shape(&raised).unwrap()).unwrap();
        assert_eq!((decoded.2, decoded.3), (20.0, 10.0));
        let grounded = shape(&Extrusion { height: 10.0, ..Extrusion::default() });
        assert_eq!((grounded.2, grounded.3), (20.0, 0.0));
        // A base and height past the cap together stay within it.
        let tall = shape(&Extrusion { height: 1e9, base: 1e9, ..Extrusion::default() });
        assert!(tall.2 + tall.3 <= 4000.0 && tall.3 == 4000.0, "{} + {}", tall.3, tall.2);
        // A scale with no size (infinite pixels a metre) and no base: 0 × ∞ is no number, and the
        // base is the ground rather than a cap that isn't one.
        let flat = shapes(
            &ctx,
            &ds,
            rustgis_map::Shapes::Refs(&[Some(&geom)]),
            &[true],
            &Extrusion { height: 10.0, ..Extrusion::default() },
            f64::INFINITY,
            |_| symbol,
        );
        assert_eq!(flat.first().map(|s| s.3), Some(0.0));
    }

    /// A frame no longer wanted draws no more extruded features, flat or tilted (#2008).
    #[test]
    fn extrusion_stops_with_its_frame() {
        let symbol = Symbol::default_for(rustgis_data::GeometryType::Polygon, 1);
        let mut camera = rustgis_map::Camera::new(rustgis_geom::Coord::new(0.0, 0.0), 1.0);
        camera.pitch = 45.0;
        let tilted_view = View { width: 100.0, height: 100.0, pixels_per_point: 1.0, camera, sky: false };
        let flat_view = View {
            width: 100.0,
            height: 100.0,
            pixels_per_point: 1.0,
            camera: rustgis_map::Camera::new(rustgis_geom::Coord::new(0.0, 0.0), 1.0),
            sky: false,
        };
        let flat_ctx = Ctx {
            view: &flat_view,
            ppp: 1.0,
            wireframe: false,
            cull: rustgis_geom::Extent::EMPTY,
            past: 0.0,
            globe: None,
            sprites: Default::default(),
            bursts: Default::default(),
        };
        let c = rustgis_geom::Coord::new;
        let square = Geometry::Polygon(vec![vec![vec![c(-10.0, -10.0), c(10.0, -10.0), c(0.0, 10.0), c(-10.0, -10.0)]]]);
        let ds = Dataset::new("tilt", rustgis_data::GeometryType::Polygon, vec![]);
        let x = Extrusion { height: 10.0, shadows: true, ..Extrusion::default() };
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _drawing = crate::cancel::install(flag.clone());
        let drawn_tilted = || {
            let mut pm = Pixmap::new(100, 100).unwrap();
            let shapes = rustgis_map::Shapes::Refs(&[Some(&square)]);
            extrude_tilted(&mut pm, &tilted_view, &ds, shapes, &[true], &x, |_| 1.0, Rgba::rgb(255, 255, 255), |_| symbol);
            pm.pixels().iter().any(|px| px.alpha() > 0)
        };
        let drawn_flat = || {
            let mut pm = Canvas::new(100, 100).unwrap();
            let shapes = rustgis_map::Shapes::Refs(&[Some(&square)]);
            extrude(&mut pm, &flat_ctx, &ds, shapes, &[true], &x, 1.0, |_| symbol);
            pm.pixels().pixels().iter().any(|px| px.alpha() > 0)
        };
        assert!(drawn_tilted());
        assert!(drawn_flat());
        flag.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(!drawn_tilted());
        assert!(!drawn_flat());
    }

    #[test]
    fn extrude_tilted_skips_non_finite_vertices_and_depths() {
        let symbol = Symbol::default_for(rustgis_data::GeometryType::Polygon, 1);
        let mut camera = rustgis_map::Camera::new(rustgis_geom::Coord::new(0.0, 0.0), 1.0);
        camera.pitch = 45.0;
        let view = View { width: 100.0, height: 100.0, pixels_per_point: 1.0, camera, sky: false };
        let c = rustgis_geom::Coord::new;
        let mut geoms = Vec::new();
        // Ascending runs bridged by NaN depths fool driftsort's run detector into treating
        // non-monotonic slices as sorted, triggering a merge panic under
        // `partial_cmp().unwrap_or(Equal)`.
        let mut keys: Vec<Option<f64>> = Vec::new();
        for block in 0..8 {
            for k in 0..12 {
                keys.push(Some(20.0 - (block * 2 + k) as f64 * 0.5));
            }
            keys.push(None);
            for k in 0..12 {
                keys.push(Some(-20.0 + k as f64 * 0.5));
            }
        }
        for (i, ky) in keys.into_iter().enumerate() {
            let y = ky.unwrap_or(0.0);
            let x0 = ((i % 7) as f64 - 3.0) * 6.0;
            let mut ring = vec![c(x0 - 3.0, y), c(x0 + 3.0, y), c(x0, y + 3.0)];
            if ky.is_none() {
                ring.push(c(f64::NAN, f64::NAN));
            }
            ring.push(c(x0 - 3.0, y));
            geoms.push(Geometry::Polygon(vec![vec![ring]]));
        }
        // Also include an all-NaN polygon and a polygon whose vertex sum overflows to infinity.
        geoms.push(Geometry::Polygon(vec![vec![vec![c(f64::NAN, f64::NAN), c(f64::NAN, f64::NAN), c(f64::NAN, f64::NAN)]]]));
        geoms.push(Geometry::Polygon(vec![vec![vec![c(1e308, 0.0), c(1e308, 1.0), c(1e308, 2.0), c(1e308, 0.0)]]]));
        let refs: Vec<Option<&Geometry>> = geoms.iter().map(Some).collect();
        let rows = vec![true; geoms.len()];
        let ds = Dataset::new("tilt", rustgis_data::GeometryType::Polygon, vec![]);
        let x = Extrusion { height: 10.0, shadows: true, ..Extrusion::default() };
        let mut pm = Pixmap::new(100, 100).unwrap();
        extrude_tilted(&mut pm, &view, &ds, rustgis_map::Shapes::Refs(&refs), &rows, &x, |_| 1.0, Rgba::rgb(255, 255, 255), |_| symbol);
        assert!(pm.pixels().iter().any(|px| px.alpha() > 0), "valid tilted polygons still draw");

        // A polygon with 3 valid vertices plus 1 NaN vertex must render identically to the clean
        // 3-vertex polygon once the non-finite vertex is skipped.
        let clean = Geometry::Polygon(vec![vec![vec![c(-10.0, -10.0), c(10.0, -10.0), c(0.0, 10.0), c(-10.0, -10.0)]]]);
        let dirty =
            Geometry::Polygon(vec![vec![vec![c(-10.0, -10.0), c(10.0, -10.0), c(0.0, 10.0), c(f64::NAN, f64::NAN), c(-10.0, -10.0)]]]);
        let mut pm_clean = Pixmap::new(100, 100).unwrap();
        let mut pm_dirty = Pixmap::new(100, 100).unwrap();
        extrude_tilted(
            &mut pm_clean,
            &view,
            &ds,
            rustgis_map::Shapes::Refs(&[Some(&clean)]),
            &[true],
            &x,
            |_| 1.0,
            Rgba::rgb(255, 255, 255),
            |_| symbol,
        );
        extrude_tilted(
            &mut pm_dirty,
            &view,
            &ds,
            rustgis_map::Shapes::Refs(&[Some(&dirty)]),
            &[true],
            &x,
            |_| 1.0,
            Rgba::rgb(255, 255, 255),
            |_| symbol,
        );
        assert!(pm_dirty.data() == pm_clean.data(), "skipping NaN vertex matches clean polygon");
    }

    #[test]
    fn extrude_tilted_with_opacity_matches_full_viewport_composite_and_skips_offscreen() {
        let symbol = Symbol::default_for(rustgis_data::GeometryType::Polygon, 1);
        let mut camera = rustgis_map::Camera::new(rustgis_geom::Coord::new(0.0, 0.0), 1.0);
        camera.pitch = 45.0;
        let view = View { width: 120.0, height: 120.0, pixels_per_point: 1.0, camera, sky: false };
        let c = rustgis_geom::Coord::new;
        let poly = Geometry::Polygon(vec![vec![vec![c(-15.0, -10.0), c(15.0, -10.0), c(10.0, 12.0), c(-12.0, 12.0), c(-15.0, -10.0)]]]);
        let ds = Dataset::new("tilt", rustgis_data::GeometryType::Polygon, vec![]);
        let x = Extrusion { height: 14.0, shadows: true, ..Extrusion::default() };

        // Tight translucent buffer path under test.
        let mut tight = Pixmap::new(120, 120).unwrap();
        extrude_tilted_with_opacity(
            &mut tight,
            &view,
            &ds,
            rustgis_map::Shapes::Refs(&[Some(&poly)]),
            &[true],
            &x,
            |_| 1.0,
            Rgba::rgb(255, 255, 255),
            (0.5, tiny_skia::BlendMode::SourceOver),
            |_| symbol,
        );

        // Reference: render opaque onto a full-viewport pixmap, then composite at opacity 0.5.
        let mut full_opaque = Pixmap::new(120, 120).unwrap();
        extrude_tilted(
            &mut full_opaque,
            &view,
            &ds,
            rustgis_map::Shapes::Refs(&[Some(&poly)]),
            &[true],
            &x,
            |_| 1.0,
            Rgba::rgb(255, 255, 255),
            |_| symbol,
        );
        let mut expected = Pixmap::new(120, 120).unwrap();
        expected.draw_pixmap(
            0,
            0,
            full_opaque.as_ref(),
            &PixmapPaint { opacity: 0.5, ..PixmapPaint::default() },
            Transform::identity(),
            None,
        );
        assert!(tight.pixels().iter().any(|px| px.alpha() > 0));
        assert_eq!(tight.data(), expected.data(), "tight translucent buffer must match full-viewport composite");

        // Offscreen polygon hits the early-return path cleanly and draws nothing.
        let offscreen =
            Geometry::Polygon(vec![vec![vec![c(500.0, 500.0), c(520.0, 500.0), c(520.0, 520.0), c(500.0, 520.0), c(500.0, 500.0)]]]);
        let mut off_pm = Pixmap::new(120, 120).unwrap();
        extrude_tilted_with_opacity(
            &mut off_pm,
            &view,
            &ds,
            rustgis_map::Shapes::Refs(&[Some(&offscreen)]),
            &[true],
            &x,
            |_| 1.0,
            Rgba::rgb(255, 255, 255),
            (0.5, tiny_skia::BlendMode::SourceOver),
            |_| symbol,
        );
        assert!(off_pm.pixels().iter().all(|px| px.alpha() == 0), "offscreen polygon must not paint pixels");
    }
}
