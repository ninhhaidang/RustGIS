//! Recover the ordinates of an output from the source paths that pass through it.

use crate::extent_index::ExtentIndex;
use crate::heights::{self, Taken};
use rustgis_data::loss::{LossCode, LossMessage};
use rustgis_data::{Coord, Dataset, Geometry, HowMany, RowRef, Zm};
use rustgis_geom::Extent;
use std::{borrow::Cow, cmp::Ordering};

pub(crate) fn same_vertical(a: &Dataset, b: &Dataset) -> bool {
    let (Some(left), Some(right)) = (&a.crs_block, &b.crs_block) else { return false };
    if left.is_unknown() || right.is_unknown() {
        return false;
    }
    if left.is_ellipsoidal() && right.is_ellipsoidal() {
        return crate::same_ellipsoid(a.held_in, b.held_in);
    }
    left.same_system(right)
}

pub(crate) fn has_values(layer: &Dataset) -> bool {
    let count = layer.features.layer_zm();
    count.z != HowMany::None || count.m != HowMany::None
}

fn parts(geometry: &Geometry, mut visit: impl FnMut(&[Coord], bool) -> Result<(), String>) -> Result<(), String> {
    match geometry {
        Geometry::Point(c) => visit(std::slice::from_ref(c), false)?,
        Geometry::MultiPoint(points) => {
            for point in points {
                visit(std::slice::from_ref(point), false)?;
            }
        }
        Geometry::Line(lines) => {
            for line in lines {
                visit(line, false)?;
            }
        }
        Geometry::Polygon(polygons) => {
            for ring in polygons.iter().flatten() {
                visit(ring, true)?;
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RingEnd {
    Start,
    Close,
}

impl RingEnd {
    fn reversed(self) -> Self {
        match self {
            Self::Start => Self::Close,
            Self::Close => Self::Start,
        }
    }
}

/// The previous and next positions of a path vertex, including directions around its closure.
fn adjacent(part: &[Coord], i: usize, ring: bool) -> ([Option<usize>; 2], Option<RingEnd>) {
    let closed = ring && part.first() == part.last();
    let previous = i.checked_sub(1).or_else(|| if ring { part.len().checked_sub(if closed { 2 } else { 1 }) } else { None });
    let next = part.get(i + 1).map(|_| i + 1);
    let closes = closed && next.is_none();
    let next = next.or_else(|| {
        let first = usize::from(closed);
        (ring && first < part.len()).then_some(first)
    });
    let end = if closes && part.len() > 1 {
        Some(RingEnd::Close)
    } else if closed && i == 0 && part.len() > 1 {
        Some(RingEnd::Start)
    } else {
        None
    };
    ([previous, next], end)
}

struct Vertex {
    at: Coord,
    adjacent: [Option<Coord>; 2],
    values: [f64; 2],
    next_values: Option<[f64; 2]>,
    dimensions: [bool; 2],
    source: usize,
    ring: bool,
    coincident: [bool; 2],
    closure_loss: [bool; 2],
    end: Option<RingEnd>,
}

impl Vertex {
    fn extent(&self) -> Extent {
        let [_, next] = self.adjacent;
        Extent::from_points(self.at, self.next_values.and(next).unwrap_or(self.at))
    }
}

/// A source search may omit edges that cannot reach the output, even with overlay rounding.
/// The neighboring directions and endpoint ordinates are kept for every edge that can.
#[derive(Clone, Copy)]
struct Window {
    extent: Option<Extent>,
    limit: usize,
}

impl Window {
    fn too_many(tool: &str) -> String {
        format!("{tool}: source edges need too much scratch memory to restore heights and measures; work on fewer features at once")
    }
}

struct Source {
    vertices: Vec<Vertex>,
    index: ExtentIndex,
}

impl Source {
    fn add(
        vertices: &mut Vec<Vertex>,
        geometry: &Geometry,
        ordinates: [Option<&[f64]>; 2],
        project: impl Fn(Coord) -> Coord,
        tool: &str,
        window: Window,
    ) -> Result<(), String> {
        if window.extent.is_none() {
            let count = geometry.coord_count();
            if vertices.len().saturating_add(count) > window.limit {
                return Err(Window::too_many(tool));
            }
            vertices.try_reserve(count).map_err(|e| heights::no_memory(tool, &e))?;
        }
        let source = vertices.len();
        let mut offset = 0;
        parts(geometry, |part, ring| {
            let result = Self::add_part(vertices, part, ring, ordinates, (source, offset), &project, (tool, window));
            offset += part.len();
            result
        })
    }

    fn add_part(
        vertices: &mut Vec<Vertex>,
        part: &[Coord],
        ring: bool,
        ordinates: [Option<&[f64]>; 2],
        (source, offset): (usize, usize),
        project: impl Fn(Coord) -> Coord,
        (tool, window): (&str, Window),
    ) -> Result<(), String> {
        let dimensions = ordinates.map(|list| list.is_some());
        let values_at = |i| ordinates.map(|list| list.and_then(|v| v.get(offset + i)).copied().unwrap_or(f64::NAN));
        for (i, &coord) in part.iter().enumerate() {
            if i.is_multiple_of(4096) {
                crate::control::check()?;
            }
            let at = project(coord);
            let (positions, end) = adjacent(part, i, ring);
            let neighbors = positions.map(|n| n.and_then(|n| part.get(n)).map(|&p| project(p)).filter(|p| p.is_finite()));
            let [_, after] = neighbors;
            let edge_end = (end != Some(RingEnd::Close)).then_some(after).flatten();
            if window.extent.is_some_and(|query| !at.is_finite() || !Extent::from_points(at, edge_end.unwrap_or(at)).intersects(&query)) {
                continue;
            }
            let values = values_at(i);
            let [_, next] = positions;
            let next_values = edge_end.and(next).map(values_at);
            let differs = |[z, m]: [f64; 2]| {
                let [own_z, own_m] = values;
                let different = |a: f64, b: f64| a.is_finite() && b.is_finite() && a != b;
                [different(own_z, z), different(own_m, m)]
            };
            let mut coincident = [false; 2];
            for (neighbor, place) in positions.into_iter().zip(neighbors) {
                if let Some(n) = neighbor
                    && place == Some(at)
                {
                    for (lost, different) in coincident.iter_mut().zip(differs(values_at(n))) {
                        *lost |= different;
                    }
                }
            }
            let closure_loss = end.map_or([false; 2], |end| {
                let other = if end == RingEnd::Start { part.len() - 1 } else { 0 };
                differs(values_at(other))
            });
            if vertices.len() >= window.limit {
                return Err(Window::too_many(tool));
            }
            vertices.try_reserve(1).map_err(|e| heights::no_memory(tool, &e))?;
            vertices.push(Vertex { at, adjacent: neighbors, values, next_values, dimensions, source, ring, coincident, closure_loss, end });
        }
        Ok(())
    }

    fn indexed(vertices: Vec<Vertex>, tool: &str) -> Result<Self, String> {
        let index = ExtentIndex::build(
            vertices.iter().map(|v| if v.at.is_finite() { v.extent() } else { Extent::EMPTY }),
            false,
            crate::control::check,
        )?;
        if index.cell_size().is_none() && vertices.len() > 32 {
            return Err(format!(
                "{tool}: not enough scratch memory to index source vertices for heights and measures; use fewer input features or split a large one"
            ));
        }
        Ok(Self { vertices, index })
    }

    fn locate(
        &self,
        at: Coord,
        neighbors: [Option<Coord>; 2],
        (coincident, end): (bool, Option<RingEnd>),
        within: f64,
        candidates: &mut Vec<usize>,
    ) -> Result<Placed, String> {
        let query = Extent::new(at.x - within, at.y - within, at.x + within, at.y + within);
        self.index.checked_candidates_into(&query, candidates)?;
        let mut placed = Placed::default();
        let mut best: Option<Match> = None;
        let mut source = 0;
        for (k, &id) in candidates.iter().enumerate() {
            if k.is_multiple_of(4096) {
                crate::control::check()?;
            }
            let Some(v) = self.vertices.get(id).filter(|v| v.at.is_finite()) else { continue };
            let d = distance(v.at, at);
            let matched = if d <= within {
                let (along, reversed) = path_alignment(at, neighbors, v.at, v.adjacent, v.ring);
                let end_matches = end.is_some_and(|end| Some(if reversed { end.reversed() } else { end }) == v.end);
                let [z_coincides, m_coincides] = v.coincident;
                let [z_closes, m_closes] = v.closure_loss;
                let lost = |same, closes| (!coincident && same) || (end.is_none() && closes);
                let coincident_loss = [lost(z_coincides, z_closes), lost(m_coincides, m_closes)];
                Match {
                    vertex: true,
                    vertex_dimensions: v.dimensions,
                    along,
                    distance: d,
                    values: v.values,
                    between: false,
                    coincident_loss,
                    end_matches,
                }
            } else {
                let ([_, Some(b)], Some([b_z, b_m])) = (v.adjacent, v.next_values) else { continue };
                let Some((d, t)) = on_edge(v.at, b, at, within) else { continue };
                let [a_z, a_m] = v.values;
                let blend = |a: f64, b: f64| a * (1.0 - t) + b * t;
                let (along, _) = path_alignment(at, neighbors, at, [Some(v.at), Some(b)], v.ring);
                Match {
                    vertex: false,
                    vertex_dimensions: [false; 2],
                    along,
                    distance: d,
                    values: [blend(a_z, b_z), blend(a_m, b_m)],
                    between: true,
                    coincident_loss: [false; 2],
                    end_matches: false,
                }
            };
            if source != v.source {
                placed.add(best.take());
                source = v.source;
            }
            if best.as_ref().is_none_or(|best| matched.cmp(best).is_gt()) {
                best = Some(matched);
            }
        }
        placed.add(best);
        Ok(placed)
    }
}

struct Placed {
    values: [f64; 2],
    between: [bool; 2],
    vertex_dimensions: [bool; 2],
    coincident_loss: [bool; 2],
}

impl Default for Placed {
    fn default() -> Self {
        Self { values: [f64::NAN; 2], between: [false; 2], vertex_dimensions: [false; 2], coincident_loss: [false; 2] }
    }
}

impl Placed {
    fn add(&mut self, found: Option<Match>) {
        let Some(found) = found else { return };
        for (dimension, matched) in self.vertex_dimensions.iter_mut().zip(found.vertex_dimensions) {
            *dimension |= matched;
        }
        for (((slot, between), lost), (value, coincident_loss)) in self
            .values
            .iter_mut()
            .zip(&mut self.between)
            .zip(&mut self.coincident_loss)
            .zip(found.values.into_iter().zip(found.coincident_loss))
        {
            if slot.is_nan() && value.is_finite() {
                *slot = value;
                *between = found.between;
                *lost = coincident_loss;
            }
        }
    }
}

struct Match {
    vertex: bool,
    vertex_dimensions: [bool; 2],
    along: f64,
    distance: f64,
    values: [f64; 2],
    between: bool,
    coincident_loss: [bool; 2],
    end_matches: bool,
}

impl Match {
    fn cmp(&self, other: &Self) -> Ordering {
        self.vertex
            .cmp(&other.vertex)
            .then_with(|| (self.distance == 0.0).cmp(&(other.distance == 0.0)))
            .then_with(|| self.along.total_cmp(&other.along))
            .then_with(|| self.end_matches.cmp(&other.end_matches))
            .then_with(|| other.distance.total_cmp(&self.distance))
    }
}

fn distance(a: Coord, b: Coord) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

/// Match incoming and outgoing directions as a pair. Lines keep their traversal direction;
/// an overlay can wind a ring the other way.
fn path_alignment(at: Coord, neighbors: [Option<Coord>; 2], source: Coord, ends: [Option<Coord>; 2], ring: bool) -> (f64, bool) {
    let score =
        |ends: [Option<Coord>; 2]| neighbors.into_iter().zip(ends).filter_map(|(n, e)| Some(alignment(source, e?, at, n?))).sum::<f64>();
    let forward = score(ends);
    let [before, after] = ends;
    let reverse = if ring { score([after, before]) } else { 0.0 };
    if reverse > forward { (reverse, true) } else { (forward, false) }
}

fn alignment(a: Coord, b: Coord, p: Coord, n: Coord) -> f64 {
    let ab = distance(a, b);
    let pn = distance(p, n);
    if ab == 0.0 || pn == 0.0 {
        return 0.0;
    }
    ((b.x - a.x) / ab * ((n.x - p.x) / pn) + (b.y - a.y) / ab * ((n.y - p.y) / pn)).max(0.0)
}

fn on_edge(a: Coord, b: Coord, p: Coord, within: f64) -> Option<(f64, f64)> {
    let length = distance(a, b);
    if length == 0.0 {
        return None;
    }
    let t = ((p.x - a.x) * ((b.x - a.x) / length) + (p.y - a.y) * ((b.y - a.y) / length)) / length;
    if !(0.0 < t && t < 1.0) {
        return None;
    }
    let q = Coord::new(a.x + t * (b.x - a.x), a.y + t * (b.y - a.y));
    let d = distance(p, q);
    (d <= within).then_some((d, t))
}

pub(crate) fn search_extent(piece: Extent, domain: Extent) -> Extent {
    piece.padded(0.0, overlay_tolerance(domain))
}

fn overlay_tolerance(domain: Extent) -> f64 {
    let corners = [(domain.min_x, domain.min_y), (domain.max_x, domain.max_y)];
    let step_of = |e: Extent| rustgis_data::overlay::grid_step([(e.min_x, e.min_y), (e.max_x, e.max_y)].into_iter());
    step_of(domain).map_or(0.0, |step| {
        let grid = step.max(step_of(domain.padded(0.0, step)).unwrap_or(step)) * std::f64::consts::SQRT_2;
        // A tiny cut far from the origin can have a grid finer than the numbers that hold
        // its coordinates. Allow for rounding during the cut and when testing the edge.
        let magnitude = corners.into_iter().map(|(x, y)| x.abs().max(y.abs())).fold(0.0, f64::max);
        grid.max(4.0 * f64::EPSILON * magnitude)
    })
}

#[derive(Default)]
struct RestoreWindow<'a> {
    extent: Option<Extent>,
    blocked: Option<&'a Zm>,
}

fn has_blocked_value(blocked: &Zm, kept: [f64; 2], vertex: usize) -> bool {
    [blocked.z(), blocked.m()]
        .into_iter()
        .zip(kept)
        .any(|(offered, kept)| !kept.is_finite() && offered.and_then(|values| values.get(vertex)).is_some_and(|v| v.is_finite()))
}

#[derive(Default)]
pub(crate) struct Notices {
    interpolated: usize,
    missing: usize,
    coincident: usize,
    incompatible: usize,
}

impl Notices {
    pub(crate) fn losses(&self, tool: &str) -> impl Iterator<Item = LossMessage> {
        [
            (self.interpolated > 0).then(|| LossMessage {
                code: LossCode::ApproximatedZm,
                text: format!("{tool}: {} point(s) have heights or measures interpolated along source edges", self.interpolated),
            }),
            self.dropped(tool),
        ]
        .into_iter()
        .flatten()
    }

    fn dropped(&self, tool: &str) -> Option<LossMessage> {
        let missing = (self.missing > 0)
            .then(|| format!("{} point(s) have a missing height or measure because the source edges could not supply it", self.missing));
        let coincident = (self.coincident > 0)
            .then(|| format!("{} point(s) lost a height or measure where coincident source vertices disagreed", self.coincident));
        let incompatible = (self.incompatible > 0).then(|| {
            format!(
                "{} point(s) could not take a height or measure because the input and overlay vertical systems differ or are unrecorded",
                self.incompatible
            )
        });
        let text = missing.into_iter().chain(coincident).chain(incompatible).collect::<Vec<_>>();
        (!text.is_empty()).then(|| LossMessage { code: LossCode::DroppedZm, text: format!("{tool}: {}", text.join("; ")) })
    }

    /// Sources are in precedence order. The first candidate providing an ordinate wins.
    /// `domain` is the bounds of the overlay in its working plane.
    pub(crate) fn restore<'a>(
        &mut self,
        made: &Geometry,
        rows: impl Iterator<Item = RowRef<'a>>,
        domain: Extent,
        tool: &str,
    ) -> Result<Option<Zm>, String> {
        self.restore_in(made, rows, domain, crate::convert::to_plane, tool)
    }

    /// Union keeps the input's ordinates when the overlay has a different vertical system.
    /// Look up the blocked source only to report the output vertices where it could fill a gap.
    pub(crate) fn restore_with_blocked_overlay(
        &mut self,
        made: &Geometry,
        input: RowRef<'_>,
        mask: RowRef<'_>,
        (domain, scope): (Extent, Extent),
        tool: &str,
    ) -> Result<Option<Zm>, String> {
        let blocked = Self::default().restore_near(made, std::iter::once(mask), domain, scope, tool)?;
        let window = RestoreWindow { extent: Some(scope), blocked: blocked.as_ref() };
        self.restore_rows(made, std::iter::once(input), domain, window, crate::convert::to_plane, tool)
    }

    pub(crate) fn restore_near<'a>(
        &mut self,
        made: &Geometry,
        rows: impl Iterator<Item = RowRef<'a>>,
        domain: Extent,
        scope: Extent,
        tool: &str,
    ) -> Result<Option<Zm>, String> {
        let window = RestoreWindow { extent: Some(scope), ..RestoreWindow::default() };
        self.restore_rows(made, rows, domain, window, crate::convert::to_plane, tool)
    }

    pub(crate) fn restore_in<'a>(
        &mut self,
        made: &Geometry,
        rows: impl Iterator<Item = RowRef<'a>>,
        domain: Extent,
        project: impl Fn(Coord) -> Coord,
        tool: &str,
    ) -> Result<Option<Zm>, String> {
        self.restore_rows(made, rows, domain, RestoreWindow::default(), project, tool)
    }

    fn restore_rows<'a>(
        &mut self,
        made: &Geometry,
        rows: impl Iterator<Item = RowRef<'a>>,
        domain: Extent,
        RestoreWindow { extent: scope, blocked }: RestoreWindow<'_>,
        project: impl Fn(Coord) -> Coord,
        tool: &str,
    ) -> Result<Option<Zm>, String> {
        let mut vertices = Vec::new();
        let mut limit = None;
        let mut dimensions = [false; 2];
        let mut whole = None;
        let mut kept = [false; 2];
        let mut rows = rows.peekable();
        while let Some(row) = rows.next() {
            crate::control::check()?;
            let (Some(zm), Some(g)) = (row.zm(), row.geometry()) else { continue };
            if whole.is_none() && vertices.is_empty() {
                let place = heights::retained_vertices(&g, made, tool)?;
                if let Some(place) = place {
                    let values = match place {
                        heights::Whole::Same => zm,
                        heights::Whole::Vertices(at) => Cow::Owned(heights::picked(&zm, &at, tool)?),
                    };
                    let lists = [values.z(), values.m()];
                    for (active, list) in dimensions.iter_mut().zip(lists) {
                        *active |= list.is_some();
                    }
                    // A whole feature keeps its vertex order. A compatible later source can
                    // still fill gaps in one of its ordinate arrays.
                    let fallback = rows.peek().is_some();
                    kept = lists.map(|list| list.is_some_and(|list| !fallback || list.iter().all(|v| v.is_finite())));
                    whole = Some(values);
                    continue;
                }
            }
            // Whole-feature arrays already follow stored vertex order. Index later sources
            // only for dimensions with gaps or without an array.
            let [z, m] = kept;
            let ordinates = [(!z).then_some(zm.z()).flatten(), (!m).then_some(zm.m()).flatten()];
            if ordinates.iter().all(Option::is_none) {
                continue;
            }
            for (active, supplied) in dimensions.iter_mut().zip(ordinates) {
                *active |= supplied.is_some();
            }
            // Vertex records, packed tree construction and a worst-case candidate list.
            let limit = *limit.get_or_insert_with(rustgis_data::memory::thread_scratch) / (2 * size_of::<Vertex>() + 72);
            Source::add(&mut vertices, &g, ordinates, &project, tool, Window { extent: scope, limit })?;
        }
        let whole_dimensions = whole.as_deref().map_or([false; 2], |zm| [zm.z().is_some(), zm.m().is_some()]);
        if vertices.is_empty() && dimensions == whole_dimensions {
            if let Some(blocked) = blocked {
                let kept = whole.as_deref().map_or([None; 2], |zm| [zm.z(), zm.m()]);
                for i in 0..blocked.vertices() {
                    if i.is_multiple_of(4096) {
                        crate::control::check()?;
                    }
                    let values = kept.map(|list| list.and_then(|v| v.get(i)).copied().unwrap_or(f64::NAN));
                    self.incompatible += usize::from(has_blocked_value(blocked, values, i));
                }
            }
            return Ok(whole.map(Cow::into_owned));
        }
        let source = (!vertices.is_empty()).then(|| Source::indexed(vertices, tool)).transpose()?;
        // Each overlay round moves each axis by at most half a step. Two rounds can move a
        // vertex by sqrt(2) steps. A preparatory union can also move the domain's bounds across
        // a grid-size threshold, so allow the step of the bounds padded by one original step.
        let within = overlay_tolerance(domain);
        let [z, m] = dimensions;
        let (old_z, old_m) = (whole.as_deref().and_then(Zm::z), whole.as_deref().and_then(Zm::m));
        let mut ordinal = 0;
        let mut taken = Taken::new(z, m);
        let mut candidates = Vec::new();
        if let Some(source) = &source {
            candidates.try_reserve_exact(source.vertices.len()).map_err(|e| heights::no_memory(tool, &e))?;
        }
        parts(made, |part, ring| {
            for (i, &c) in part.iter().enumerate() {
                if i.is_multiple_of(4096) {
                    crate::control::check()?;
                }
                let at_ordinal =
                    |values: Option<&[f64]>| values.map(|v| v.get(ordinal).copied().ok_or_else(|| heights::misplaced(tool))).transpose();
                let pinned = [at_ordinal(old_z)?.filter(|v| v.is_finite()), at_ordinal(old_m)?.filter(|v| v.is_finite())];
                let mut placed = Placed::default();
                if let Some(source) = &source
                    && dimensions.into_iter().zip(pinned).any(|(active, v)| active && v.is_none())
                {
                    let at = project(c);
                    let (positions, end) = adjacent(part, i, ring);
                    let candidates_at = positions.map(|pos| pos.and_then(|pos| part.get(pos)).map(|&p| project(p)));
                    let coincident = candidates_at.contains(&Some(at));
                    let neighbors = candidates_at.map(|p| p.filter(|p| p.is_finite() && *p != at));
                    placed = source.locate(at, neighbors, (coincident, end), within, &mut candidates)?;
                }
                let mut interpolated = false;
                let mut missing = false;
                for ((((value, pinned), active), has_old), (between, at_vertex)) in placed
                    .values
                    .iter_mut()
                    .zip(pinned)
                    .zip(dimensions)
                    .zip([old_z.is_some(), old_m.is_some()])
                    .zip(placed.between.into_iter().zip(placed.vertex_dimensions))
                {
                    if let Some(pinned) = pinned {
                        *value = pinned;
                    } else {
                        interpolated |= between;
                        missing |= active && !has_old && !at_vertex && value.is_nan();
                    }
                }
                // Attribute the loss to the vertical-system mismatch once per point,
                // even where the input edges could not supply a value either.
                let incompatible = blocked.is_some_and(|v| has_blocked_value(v, placed.values, ordinal));
                ordinal += 1;
                self.interpolated += usize::from(interpolated);
                self.incompatible += usize::from(incompatible);
                self.missing += usize::from(missing && !incompatible);
                let lost = placed.coincident_loss.into_iter().zip(pinned).any(|(lost, pinned)| lost && pinned.is_none());
                self.coincident += usize::from(lost);
                taken.take_values(placed.values, tool)?;
            }
            Ok(())
        })?;
        Ok(Some(taken.zm(tool)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overlay_fixture(own: Geometry, z: Vec<f64>, m: Vec<f64>, made: &Geometry) -> (Zm, Notices) {
        use rustgis_data::{GeometryType, Shape};
        let domain = own.extent().union(&made.extent());
        let mut ds = Dataset::new("source", GeometryType::Polyline, vec![]);
        let values = Zm::new(Some(z), Some(m)).unwrap();
        ds.push_next_shape(Some(Shape::with_zm(own, values).unwrap()), vec![]);
        let mut notices = Notices::default();
        let output = notices.restore_in(made, ds.features.rows(), domain, std::convert::identity, "Clip").unwrap().unwrap();
        (output, notices)
    }

    #[test]
    fn overlay_zm_follows_a_closed_rings_neighbours_at_its_start() {
        let c = Coord::new;
        let shell = vec![c(0.0, 0.0), c(10.0, 0.0), c(10.0, 10.0), c(0.0, 10.0), c(0.0, 0.0)];
        let hole = vec![c(2.0, 6.0), c(6.0, 2.0), c(0.0, 0.0), c(2.0, 6.0)];
        let own = Geometry::Polygon(vec![vec![shell, hole]]);
        for reverse in [false, true] {
            let mut clipped = vec![c(9.0, 0.0), c(9.0, 10.0), c(0.0, 10.0), c(0.0, 0.0), c(9.0, 0.0)];
            if reverse {
                clipped.reverse();
            }
            let corner = clipped.iter().position(|p| *p == c(0.0, 0.0)).unwrap();
            let made = Geometry::Polygon(vec![vec![clipped]]);
            let (values, _) = overlay_fixture(
                own.clone(),
                vec![0.0, 5.0, 50.0, 60.0, 0.0, 900.0, 901.0, 902.0, 900.0],
                vec![20.0, 16.0, 10.0, 5.0, 20.0, 800.0, 801.0, 802.0, 800.0],
                &made,
            );
            assert_eq!(values.z().unwrap()[corner], 0.0, "{values:?}");
            assert_eq!(values.m().unwrap()[corner], 20.0, "{values:?}");
        }
    }

    #[test]
    fn overlay_zm_follows_both_directions_of_a_line_that_turns_back() {
        let c = Coord::new;
        let own = Geometry::Line(vec![vec![c(0.0, 0.0), c(10.0, 0.0), c(0.0, 0.0)]]);
        let check =
            |part: Vec<Coord>| overlay_fixture(own.clone(), vec![0.0, 10.0, 20.0], vec![30.0, 20.0, 10.0], &Geometry::Line(vec![part])).0;
        let close = |actual: &[f64], expected: [f64; 3]| {
            assert!(actual.iter().zip(expected).all(|(a, b)| (*a - b).abs() < 1e-10), "{actual:?}");
        };
        let inside = check(vec![c(2.0, 0.0), c(10.0, 0.0), c(2.0, 0.0)]);
        close(inside.z().unwrap(), [2.0, 10.0, 18.0]);
        close(inside.m().unwrap(), [28.0, 20.0, 12.0]);
        let ends = check(vec![c(0.0, 0.0), c(2.0, 0.0), c(0.0, 0.0)]);
        assert_eq!(ends.z().unwrap().first(), Some(&0.0));
        assert_eq!(ends.z().unwrap().last(), Some(&20.0));
    }

    #[test]
    fn overlay_zm_says_when_a_vertical_step_loses_a_value() {
        let c = Coord::new;
        let own = Geometry::Line(vec![vec![c(0.0, 0.0), c(5.0, 0.0), c(5.0, 0.0), c(10.0, 0.0)]]);
        let made = Geometry::Line(vec![vec![c(2.0, 0.0), c(5.0, 0.0), c(8.0, 0.0)]]);
        for different in [true, false] {
            let (_, notices) =
                overlay_fixture(own.clone(), vec![0.0, 10.0, if different { 50.0 } else { 10.0 }, 60.0], vec![9.0, 6.0, 6.0, 4.0], &made);
            let loss = notices.losses("Clip").filter(|loss| loss.code == LossCode::DroppedZm).collect::<Vec<_>>();
            if different {
                assert!(
                    matches!(loss.as_slice(), [loss] if loss.text.contains("1 point(s)") && loss.text.contains("coincident")),
                    "{loss:?}"
                );
            } else {
                assert!(loss.is_empty(), "{loss:?}");
            }
        }
    }

    #[test]
    fn overlay_zm_looks_past_coordinate_roundoff_on_a_short_cut() {
        let c = Coord::new;
        let low = 4_500_000.0;
        let mid = low + 0.005_f64;
        let high = low + 0.010;
        let own = Geometry::Line(vec![vec![c(low, low), c(high, high)]]);
        let made = Geometry::Line(vec![vec![c(mid, mid.next_up()), c(high, high)]]);
        let (values, notices) = overlay_fixture(own, vec![0.0, 10.0], vec![30.0, 20.0], &made);
        assert!((values.z().unwrap()[0] - 5.0).abs() < 1e-5, "{values:?}");
        assert!((values.m().unwrap()[0] - 25.0).abs() < 1e-5, "{values:?}");
        assert!(!notices.losses("Clip").any(|loss| loss.code == LossCode::DroppedZm));
    }

    #[test]
    fn overlay_zm_whole_feature_uses_compatible_values_at_missing_slots() {
        use rustgis_data::{GeometryType, Shape};
        let c = Coord::new;
        let line = Geometry::Line(vec![vec![c(0.0, 0.0), c(10.0, 0.0)]]);
        let build = |name, z, m| {
            let mut ds = Dataset::new(name, GeometryType::Polyline, vec![]);
            let values = Zm::new(Some(z), Some(m)).unwrap();
            ds.push_next_shape(Some(Shape::with_zm(line.clone(), values).unwrap()), vec![]);
            ds
        };
        let input = build("line", vec![f64::NAN, 10.0], vec![5.0, f64::NAN]);
        let mask = build("compatible source", vec![100.0, 90.0], vec![50.0, 60.0]);
        let domain = line.extent();
        let cut = Geometry::Line(vec![vec![c(0.0, 0.0), c(5.0, 0.0)]]);
        for (made, z, m, interpolated) in [(&line, [100.0, 10.0], [5.0, 60.0], false), (&cut, [100.0, 95.0], [5.0, 55.0], true)] {
            let mut notices = Notices::default();
            let values = notices
                .restore_in(made, input.features.rows().chain(mask.features.rows()), domain, std::convert::identity, "Clip")
                .unwrap()
                .unwrap();
            assert_eq!(values.z().unwrap(), z, "{interpolated}");
            assert_eq!(values.m().unwrap(), m, "{interpolated}");
            let loss = notices.losses("Clip").map(|loss| loss.code).collect::<Vec<_>>();
            assert_eq!(loss, if interpolated { vec![LossCode::ApproximatedZm] } else { vec![] });
        }
    }

    fn source_fixture(geometry: Geometry, z: Option<Vec<f64>>, m: Option<Vec<f64>>) -> Dataset {
        use rustgis_data::{GeometryType, Shape};
        let mut ds = Dataset::new("source", GeometryType::Polyline, vec![]);
        ds.push_next_shape(Some(Shape::with_zm(geometry, Zm::new(z, m).unwrap()).unwrap()), vec![]);
        ds
    }

    #[test]
    fn union_counts_each_blocked_vertex_once_when_input_edges_cannot_supply_values() {
        let c = Coord::new;
        let square = |a, b| Geometry::Polygon(vec![vec![vec![c(a, a), c(b, a), c(b, b), c(a, b), c(a, a)]]]);
        let outer = square(0.0, 10.0);
        let domain = outer.extent();
        let inner = square(2.0, 4.0);
        let scope = search_extent(inner.extent(), domain);
        let source = source_fixture(outer, Some(vec![10.0; 5]), None);
        for measure in [None, Some(vec![40.0; 5])] {
            let mask = source_fixture(inner.clone(), Some(vec![30.0; 5]), measure);
            let mut notices = Notices::default();
            let zm = notices
                .restore_with_blocked_overlay(
                    &inner,
                    source.features.row(0).unwrap(),
                    mask.features.row(0).unwrap(),
                    (domain, scope),
                    "Union",
                )
                .unwrap()
                .unwrap();
            assert!(zm.z().unwrap().iter().all(|v| v.is_nan()));
            assert!(zm.m().is_none());
            assert_eq!(notices.incompatible, 5);
            assert_eq!(notices.missing, 0);
        }
    }

    #[test]
    fn overlay_zm_whole_mask_keeps_all_active_dimensions() {
        let c = Coord::new;
        let square = |a, b| Geometry::Polygon(vec![vec![vec![c(a, a), c(b, a), c(b, b), c(a, b), c(a, a)]]]);
        let outer = square(0.0, 10.0);
        let domain = outer.extent();
        let input = source_fixture(outer, Some(vec![0.0, -2.0, 5.0, 1.0, 0.0]), None);
        let inside = square(2.0, 4.0);
        let m = vec![12.0, 10.0, 8.0, 6.0, 12.0];
        let mask = source_fixture(inside.clone(), None, Some(m.clone()));
        let mut notices = Notices::default();
        let zm = notices
            .restore_rows(
                &inside,
                input.features.rows().chain(mask.features.rows()),
                domain,
                RestoreWindow { extent: Some(search_extent(inside.extent(), domain)), ..RestoreWindow::default() },
                std::convert::identity,
                "Clip",
            )
            .unwrap()
            .unwrap();
        assert_eq!(zm.m().unwrap(), m);
        assert!(zm.z().is_some_and(|z| z.len() == 5 && z.iter().all(|v| v.is_nan())), "{zm:?}");
        let losses = notices.losses("Clip").collect::<Vec<_>>();
        assert!(matches!(&losses[..], [loss] if loss.code == LossCode::DroppedZm && loss.text.contains("5 point(s)")), "{losses:?}");
    }

    #[test]
    fn overlay_zm_ignores_coincident_losses_in_unused_mask_values() {
        let c = Coord::new;
        let input = source_fixture(
            Geometry::Line(vec![vec![c(-2.0, 0.0), c(0.0, 0.0), c(2.0, 0.0)]]),
            Some(vec![-2.0, 0.0, 2.0]),
            Some(vec![12.0, 10.0, 8.0]),
        );
        let mask = source_fixture(
            Geometry::Line(vec![vec![c(0.0, -1.0), c(0.0, 0.0), c(0.0, 0.0), c(0.0, 1.0)]]),
            Some(vec![20.0, 30.0, 40.0, 50.0]),
            Some(vec![40.0, 30.0, 20.0, 10.0]),
        );
        let made = Geometry::Line(vec![vec![c(-1.0, 0.0), c(0.0, 0.0), c(1.0, 0.0)]]);
        let mut notices = Notices::default();
        let values = notices
            .restore_in(&made, input.features.rows().chain(mask.features.rows()), made.extent(), std::convert::identity, "Clip")
            .unwrap()
            .unwrap();
        assert_eq!(values.z().unwrap(), [-1.0, 0.0, 1.0]);
        assert_eq!(values.m().unwrap(), [11.0, 10.0, 9.0]);
        let notices = notices.losses("Clip").collect::<Vec<_>>();
        assert!(!notices.iter().any(|loss| loss.code == LossCode::DroppedZm), "{notices:?}");
    }

    #[test]
    fn overlay_zm_says_when_a_rotated_ring_loses_its_closing_value() {
        let c = Coord::new;
        let a = c(0.0, 0.0);
        let source = Geometry::Polygon(vec![vec![vec![a, c(10.0, 0.0), c(10.0, 10.0), c(0.0, 10.0), a]]]);
        let made = Geometry::Polygon(vec![vec![vec![c(5.0, 0.0), c(5.0, 10.0), c(0.0, 10.0), a, c(5.0, 0.0)]]]);
        for close in [0.0, 13.0] {
            let (_, notices) = overlay_fixture(source.clone(), vec![0.0, -5.0, 20.0, 15.0, close], vec![12.0, 10.0, 8.0, 6.0, 12.0], &made);
            let losses = notices.losses("Clip").filter(|loss| loss.code == LossCode::DroppedZm).collect::<Vec<_>>();
            if close == 0.0 {
                assert!(losses.is_empty(), "{losses:?}");
            } else {
                assert!(
                    matches!(&losses[..], [loss] if loss.text.contains("1 point(s)") && loss.text.contains("coincident")),
                    "{losses:?}"
                );
            }
        }
    }

    #[test]
    fn overlay_zm_keeps_both_ring_ends_when_the_cut_keeps_their_order() {
        let c = Coord::new;
        let a = c(0.0, 0.0);
        let source = Geometry::Polygon(vec![vec![vec![a, c(10.0, 0.0), c(10.0, 10.0), c(0.0, 10.0), a]]]);
        let ring = vec![a, c(5.0, 0.0), c(5.0, 10.0), c(0.0, 10.0), a];
        for reversed in [false, true] {
            let mut piece = ring.clone();
            if reversed {
                piece.reverse();
            }
            let (values, notices) = overlay_fixture(
                source.clone(),
                vec![0.0, -5.0, 20.0, 15.0, 13.0],
                vec![12.0, 10.0, 8.0, 6.0, 4.0],
                &Geometry::Polygon(vec![vec![piece]]),
            );
            let (z, m) = if reversed { ([13.0, 0.0], [4.0, 12.0]) } else { ([0.0, 13.0], [12.0, 4.0]) };
            let edges = |values: &[f64]| [*values.first().unwrap(), *values.last().unwrap()];
            assert_eq!(edges(values.z().unwrap()), z, "{values:?}");
            assert_eq!(edges(values.m().unwrap()), m, "{values:?}");
            assert!(!notices.losses("Clip").any(|loss| loss.code == LossCode::DroppedZm));
        }
    }

    #[test]
    fn overlay_zm_indexes_only_edges_that_can_reach_the_piece() {
        let c = Coord::new;
        let own = Geometry::Line(vec![(0..10_000).map(|i| c(f64::from(i), f64::from(i))).collect()]);
        let z: Vec<f64> = (0..10_000).map(f64::from).collect();
        let m: Vec<f64> = z.iter().map(|v| 10_000.0 - v).collect();
        let made = Geometry::Line(vec![vec![c(23.25, 23.25), c(24.75, 24.75)]]);
        let scope = search_extent(made.extent(), own.extent());
        let mut records = Vec::new();
        Source::add(&mut records, &own, [Some(&z), Some(&m)], std::convert::identity, "Clip", Window { extent: Some(scope), limit: 4 })
            .unwrap();
        let positions = records.iter().map(|v| v.at).collect::<Vec<_>>();
        assert_eq!(positions, [c(23.0, 23.0), c(24.0, 24.0)]);
        let source = Source::indexed(records, "Clip").unwrap();
        let matched = source.locate(c(24.75, 24.75), [None; 2], (false, None), 0.0, &mut Vec::new()).unwrap();
        assert!((matched.values[0] - 24.75).abs() < 1e-10);
        assert!((matched.values[1] - 9975.25).abs() < 1e-10);
    }

    #[test]
    fn overlay_zm_whole_source_skips_index() {
        let g = Geometry::Line(vec![(0..100_000).map(|i| Coord::new(f64::from(i), 0.0)).collect()]);
        let values = Zm::new(Some(vec![1.0; 100_000]), None).unwrap();
        let mut ds = Dataset::new("line", rustgis_data::GeometryType::Polyline, vec![]);
        ds.push_next_shape(Some(rustgis_data::Shape::with_zm(g.clone(), values.clone()).unwrap()), vec![]);
        let mut other = Dataset::new("mask", rustgis_data::GeometryType::Point, vec![]);
        let alt = Zm::new(Some(vec![-1.0]), None).unwrap();
        other.push_next_shape(Some(rustgis_data::Shape::with_zm(Geometry::Point(Coord::new(0.0, 0.0)), alt).unwrap()), vec![]);
        let projected = std::cell::Cell::new(0usize);
        let kept = Notices::default()
            .restore_in(
                &g,
                ds.features.rows().chain(other.features.rows()),
                Extent::EMPTY,
                |c| {
                    projected.set(projected.get() + 1);
                    c
                },
                "Clip",
            )
            .unwrap()
            .unwrap();
        assert_eq!(kept, values);
        assert_eq!(projected.get(), 0, "a whole feature should not build a source index");
    }
}
