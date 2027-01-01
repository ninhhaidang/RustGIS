//! Recover the ordinates of an output from the source paths that pass through it.

use crate::convert::projected_row_extent;
use crate::extent_index::ExtentIndex;
use crate::heights::{self, Taken};
use rustgis_data::loss::{LossCode, LossMessage};
use rustgis_data::{Coord, Dataset, Geometry, GeometryType, HowMany, RowRef, Zm};
use rustgis_geom::Extent;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, OnceLock, PoisonError, RwLock};
use std::{borrow::Cow, cmp::Ordering, ops::Range};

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

fn parts<E>(geometry: &Geometry, mut visit: impl FnMut(&[Coord], bool) -> Result<(), E>) -> Result<(), E> {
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

/// [`parts`] of a row's geometry, read where the layer keeps it: a source is looked up for each
/// piece it cuts, and building it each time would cost its every vertex.
fn row_parts<E>(row: RowRef<'_>, mut visit: impl FnMut(&[Coord], bool) -> Result<(), E>) -> Result<(), E> {
    if row.is_multi_point() {
        return row.try_for_each_part(|points| points.chunks(1).try_for_each(|point| visit(point, false)));
    }
    let ring = row.kind() == Some(GeometryType::Polygon);
    row.try_for_each_part(|part| visit(part, ring))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    end: Option<RingEnd>,
}

// Vertex records, packed tree construction and a worst-case candidate list.
pub(crate) const SOURCE_VERTEX_BYTES: usize = 2 * size_of::<Vertex>() + 72;

impl Vertex {
    fn extent(&self) -> Extent {
        let [_, next] = self.adjacent;
        Extent::from_points(self.at, self.next_values.and(next).unwrap_or(self.at))
    }
}

/// A source search may omit edges that cannot reach the output, even with overlay rounding.
/// The neighboring directions and endpoint ordinates are kept for every edge that can.
#[derive(Clone, Copy)]
struct Window<'a> {
    extent: Option<Extent>,
    limit: usize,
    points: Option<&'a OutputPoints>,
}

/// A uniform grid whose occupied cells are packed in row order. Each entry also keeps its
/// exact coordinate, so uneven bins and points on a bin boundary do not affect the answer.
struct OutputPoints {
    points: Vec<GridPoint>,
    extent: Extent,
    side: u32,
    radius: f64,
}

struct GridPoint {
    cell: u64,
    at: Coord,
}

impl OutputPoints {
    const BYTES_PER_POINT: usize = size_of::<GridPoint>();

    fn new(made: &Geometry, project: &impl Fn(Coord) -> Coord, radius: f64) -> Result<Self, RestoreError> {
        let count = made.coord_count();
        let mut grid = Self { points: Vec::new(), extent: Extent::EMPTY, side: (count as f64).sqrt().ceil() as u32, radius };
        grid.points.try_reserve_exact(count)?;
        parts(made, |part, _| {
            for (i, &c) in part.iter().enumerate() {
                if i.is_multiple_of(4096) {
                    crate::control::check()?;
                }
                let at = project(c);
                if at.is_finite() {
                    grid.extent.expand(at);
                    grid.points.push(GridPoint { cell: 0, at });
                }
            }
            Ok::<_, RestoreError>(())
        })?;
        let (extent, side) = (grid.extent, grid.side);
        if grid.points.len() > 16 {
            for (i, point) in grid.points.iter_mut().enumerate() {
                if i.is_multiple_of(4096) {
                    crate::control::check()?;
                }
                let (x, y) = Self::cell(extent, side, point.at);
                point.cell = Self::key(x, y);
            }
            grid.points.sort_unstable_by_key(|point| point.cell);
        }
        crate::control::check()?;
        Ok(grid)
    }

    fn cell(extent: Extent, side: u32, at: Coord) -> (u32, u32) {
        let axis = |value: f64, min: f64, span: f64| {
            if !span.is_finite() || span <= 0.0 {
                return 0;
            }
            (((value - min) / span * f64::from(side)) as u32).min(side.saturating_sub(1))
        };
        (axis(at.x, extent.min_x, extent.width()), axis(at.y, extent.min_y, extent.height()))
    }

    fn key(x: u32, y: u32) -> u64 {
        (u64::from(y) << 32) | u64::from(x)
    }

    fn reaches(&self, at: Coord, next: Coord) -> Result<bool, RestoreError> {
        if !at.is_finite() {
            return Ok(false);
        }
        // The lookup expands the query point, while we expand the edge's box. Allow for
        // roundoff when doing those additions in the other order.
        let padding = self.radius + coordinate_roundoff(at).max(coordinate_roundoff(next)).max(4.0 * f64::EPSILON * self.radius);
        let edge = Extent::from_points(at, next).padded(0.0, padding);
        if !self.extent.intersects(&edge) {
            return Ok(false);
        }
        let any = |points: &[GridPoint]| {
            for (i, point) in points.iter().enumerate() {
                if i != 0 && i.is_multiple_of(4096) {
                    crate::control::check()?;
                }
                if edge.contains(point.at) {
                    return Ok(true);
                }
            }
            Ok::<_, RestoreError>(false)
        };
        if self.points.len() <= 16 {
            return any(&self.points);
        }
        let (left, bottom) = Self::cell(self.extent, self.side, Coord::new(edge.min_x, edge.min_y));
        let (right, top) = Self::cell(self.extent, self.side, Coord::new(edge.max_x, edge.max_y));
        let cells = (u64::from(right - left) + 1).saturating_mul(u64::from(top - bottom) + 1);
        // For a broad extent, testing each point is cheaper than walking a large set of empty cells.
        if cells >= self.points.len() as u64 {
            return any(&self.points);
        }
        let mut visited = 0usize;
        for y in bottom..=top {
            for x in left..=right {
                if visited != 0 && visited.is_multiple_of(4096) {
                    crate::control::check()?;
                }
                visited += 1;
                let key = Self::key(x, y);
                let start = self.points.partition_point(|p| p.cell < key);
                let Some(tail) = self.points.get(start..) else { continue };
                let len = tail.partition_point(|p| p.cell == key);
                if let Some(points) = tail.get(..len)
                    && any(points)?
                {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

#[derive(Debug)]
pub(crate) enum RestoreError {
    Capacity,
    PartialCapacity(Zm),
    Failed(String),
}

impl From<std::collections::TryReserveError> for RestoreError {
    fn from(_: std::collections::TryReserveError) -> Self {
        Self::Capacity
    }
}

impl From<String> for RestoreError {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

impl From<crate::control::Cancelled> for RestoreError {
    fn from(error: crate::control::Cancelled) -> Self {
        Self::Failed(error.into())
    }
}

#[derive(Clone, Copy)]
enum Precision {
    Exact,
    Overlay(f64),
    ComputedPoint,
}

fn coordinate_roundoff(c: Coord) -> f64 {
    4.0 * f64::EPSILON * c.x.abs().max(c.y.abs())
}

impl Precision {
    fn search_radius(self, at: Coord) -> f64 {
        match self {
            Self::Exact => 0.0,
            Self::Overlay(radius) => radius,
            Self::ComputedPoint => coordinate_roundoff(at),
        }
    }

    fn vertex_radius(self) -> f64 {
        match self {
            Self::Overlay(radius) => radius,
            _ => 0.0,
        }
    }

    fn on_edge(self, a: Coord, b: Coord, at: Coord) -> Option<(f64, f64)> {
        match self {
            Self::ComputedPoint => on_edge(a, b, at, 0.0).or_else(|| {
                // The projection onto the edge can subtract coordinates much larger than
                // the centroid, for example on a segment that crosses near the origin.
                let roundoff = coordinate_roundoff(at).max(coordinate_roundoff(a)).max(coordinate_roundoff(b));
                on_edge(a, b, at, roundoff)
            }),
            Self::Exact => on_edge(a, b, at, 0.0),
            Self::Overlay(radius) => on_edge(a, b, at, radius),
        }
    }
}

/// The vertices of a large source that share one box ([`Large::runs`]).
const RUN: usize = 256;

/// The vertices from which a source is worth keeping what was measured of it: a smaller one is
/// measured again as fast.
const LARGE: usize = if cfg!(test) { 8 } else { 4 * RUN };

/// The large geometries whose values one step of a tool restores from. A geometry that cuts many
/// features, or is cut into many pieces, is looked up for each, and a piece needs only the edges
/// near it (#6331): the box around each [`RUN`] of its vertices says which of them to pass over.
/// They take a 128th of the coordinates' memory.
///
/// One `Sources` belongs to one projection (the run's working plane, [`crate::convert::to_plane`]):
/// its cached extents and run boxes are stored in that plane without recording the projection.
#[derive(Default)]
pub(crate) struct Sources<'a> {
    /// By where the row is kept ([`RowRef::place`]), which its reference here keeps in place.
    large: RwLock<HashMap<(usize, usize), Arc<Large<'a>>>>,
}

struct Large<'a> {
    row: RowRef<'a>,
    /// Its heights and measures: finding them looks through every one.
    lists: OnceLock<[Option<&'a [f64]>; 2]>,
    extent: OnceLock<Extent>,
    /// Set by the first lookup: most geometries have only the one, and need no boxes.
    seen: OnceLock<()>,
    runs: OnceLock<Box<[Extent]>>,
}

impl<'a> Sources<'a> {
    fn large(&self, row: RowRef<'a>) -> Option<Arc<Large<'a>>> {
        if row.coord_count() < LARGE {
            return None;
        }
        let key = row.place();
        if let Some(known) = self.large.read().unwrap_or_else(PoisonError::into_inner).get(&key) {
            return Some(known.clone());
        }
        let new = || {
            let (lists, extent, seen, runs) = Default::default();
            Arc::new(Large { row, lists, extent, seen, runs })
        };
        Some(self.large.write().unwrap_or_else(PoisonError::into_inner).entry(key).or_insert_with(new).clone())
    }

    /// The extent of a row's geometry in the working plane.
    pub(crate) fn extent(&self, row: RowRef<'a>) -> Extent {
        match self.large(row) {
            Some(large) => *large.extent.get_or_init(|| projected_row_extent(row)),
            None => projected_row_extent(row),
        }
    }
}

impl<'a> Large<'a> {
    /// The heights and the measures of the row's vertices ([`RowRef::zm_lists`]).
    fn lists(&self) -> [Option<&'a [f64]>; 2] {
        *self.lists.get_or_init(|| self.row.zm_lists().into())
    }

    /// The box around the edges that start at each [`RUN`] of the geometry's vertices, over all its
    /// parts, from the second lookup on. Every lookup on a [`Sources`] must use the same `project`.
    fn runs(&self, project: impl Fn(Coord) -> Coord) -> Result<Option<&[Extent]>, RestoreError> {
        if self.seen.set(()).is_ok() {
            return Ok(None);
        }
        if let Some(known) = self.runs.get() {
            return Ok(Some(known));
        }
        // Threads that need it at the same time each make it: none waits for one that is cancelled.
        let count = self.row.coord_count().div_ceil(RUN);
        let mut runs = Vec::new();
        runs.try_reserve_exact(count)?;
        runs.resize(count, Extent::EMPTY);
        let mut offset = 0;
        row_parts(self.row, |part, ring| {
            for i in 0..part.len() {
                if (offset + i).is_multiple_of(4096) {
                    crate::control::check()?;
                }
                if let (Some(run), Some(edge)) = (runs.get_mut((offset + i) / RUN), edge_extent(part, i, ring, &project)) {
                    *run = run.union(&edge);
                }
            }
            offset += part.len();
            Ok::<_, RestoreError>(())
        })?;
        Ok(Some(self.runs.get_or_init(|| runs.into_boxed_slice())))
    }
}

/// The extent of the edge from vertex `i` of a part to the next, or of the vertex alone when no edge
/// starts there; `None` for a vertex that is nowhere.
fn edge_extent(part: &[Coord], i: usize, ring: bool, project: impl Fn(Coord) -> Coord) -> Option<Extent> {
    let at = part.get(i).map(|&c| project(c)).filter(|at| at.is_finite())?;
    let ([_, next], end) = adjacent(part, i, ring);
    let next = next.filter(|_| end != Some(RingEnd::Close)).and_then(|n| part.get(n)).map(|&p| project(p)).filter(|p| p.is_finite());
    Some(Extent::from_points(at, next.unwrap_or(at)))
}

struct Source {
    vertices: Vec<Vertex>,
    index: ExtentIndex,
}

impl Source {
    fn add(
        vertices: &mut Vec<Vertex>,
        input: &Input<'_>,
        ordinates: [Option<&[f64]>; 2],
        project: impl Fn(Coord) -> Coord,
        window: Window<'_>,
        runs: Option<&[Extent]>,
    ) -> Result<(), RestoreError> {
        if window.extent.is_none() && window.points.is_none() {
            let count = input.coord_count();
            if vertices.len().saturating_add(count) > window.limit {
                return Err(RestoreError::Capacity);
            }
            vertices.try_reserve(count)?;
        }
        let source = vertices.len();
        let mut offset = 0;
        input.parts(|part, ring| {
            let mut from = 0;
            while from < part.len() {
                let run = (offset + from) / RUN;
                let to = if runs.is_some() { part.len().min((run + 1) * RUN - offset) } else { part.len() };
                let near = |query: Extent| runs.and_then(|runs| runs.get(run)).is_none_or(|bounds| bounds.intersects(&query));
                if window.extent.is_none_or(near) {
                    Self::add_part(vertices, (part, from..to), ring, ordinates, (source, offset), &project, window)?;
                }
                from = to;
            }
            offset += part.len();
            Ok(())
        })
    }

    fn add_part(
        vertices: &mut Vec<Vertex>,
        (part, range): (&[Coord], std::ops::Range<usize>),
        ring: bool,
        ordinates: [Option<&[f64]>; 2],
        (source, offset): (usize, usize),
        project: impl Fn(Coord) -> Coord,
        window: Window<'_>,
    ) -> Result<(), RestoreError> {
        let dimensions = ordinates.map(|list| list.is_some());
        let values_at = |i| ordinates.map(|list| list.and_then(|v| v.get(offset + i)).copied().unwrap_or(f64::NAN));
        for (i, &coord) in part.iter().enumerate().take(range.end).skip(range.start) {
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
            if let Some(points) = window.points
                && !points.reaches(at, edge_end.unwrap_or(at))?
            {
                continue;
            }
            let values = values_at(i);
            let [_, next] = positions;
            let next_values = edge_end.and(next).map(values_at);
            if vertices.len() >= window.limit {
                return Err(RestoreError::Capacity);
            }
            vertices.try_reserve(1)?;
            vertices.push(Vertex { at, adjacent: neighbors, values, next_values, dimensions, source, ring, end });
        }
        Ok(())
    }

    fn indexed(vertices: Vec<Vertex>) -> Result<Self, RestoreError> {
        let index = ExtentIndex::build(
            vertices.iter().map(|v| if v.at.is_finite() { v.extent() } else { Extent::EMPTY }),
            false,
            crate::control::check,
        )?;
        if index.cell_size().is_none() && vertices.len() > 32 {
            return Err(RestoreError::Capacity);
        }
        Ok(Self { vertices, index })
    }

    fn locate(&self, site: Site, precision: Precision, candidates: &mut Vec<usize>) -> Result<Placed, String> {
        let query = Extent::from_points(site.at, site.at).padded(0.0, precision.search_radius(site.at));
        self.index.checked_candidates_into(&query, candidates)?;
        let mut placed = Placed::default();
        let mut row = RowMatches::default();
        let mut start = 0;
        let mut source = 0;
        for (k, &id) in candidates.iter().enumerate() {
            if k.is_multiple_of(4096) {
                crate::control::check()?;
            }
            let Some(v) = self.vertices.get(id).filter(|v| v.at.is_finite()) else { continue };
            if source != v.source {
                placed.add(row, start..k);
                row = RowMatches::default();
                source = v.source;
                start = k;
            }
            if let Some(matched) = v.match_at(site, precision) {
                row.add(matched);
            }
        }
        placed.add(row, start..candidates.len());
        Ok(placed)
    }
}

#[derive(Clone, Copy)]
struct Site {
    at: Coord,
    neighbors: [Option<Coord>; 2],
    end: Option<RingEnd>,
}

impl Vertex {
    fn match_at(&self, site: Site, precision: Precision) -> Option<Match> {
        if !self.at.is_finite() {
            return None;
        }
        let Site { at, neighbors, end } = site;
        let d = distance(self.at, at);
        if d <= precision.vertex_radius() {
            let (along, reversed) = path_alignment(at, neighbors, self.at, self.adjacent, self.ring);
            let end_matches = end.is_some_and(|end| Some(if reversed { end.reversed() } else { end }) == self.end);
            return Some(Match {
                vertex: true,
                vertex_dimensions: self.dimensions,
                along,
                distance: d,
                values: self.values,
                between: false,
                offers_value: true,
                roundoff: [0.0; 2],
                end_matches,
            });
        }
        let ([_, Some(b)], Some([b_z, b_m])) = (self.adjacent, self.next_values) else { return None };
        let (d, t) = precision.on_edge(self.at, b, at)?;
        let [a_z, a_m] = self.values;
        let blend = |a: f64, b: f64| if a == b { a } else { a * (1.0 - t) + b * t };
        // Subtraction, two multiplies and the final addition can each round. Both
        // endpoint magnitudes matter even if their contributions nearly cancel.
        let error = |a: f64, b: f64| if a == b { 0.0 } else { (4.0 * f64::EPSILON) * a.abs().max(b.abs()) };
        let (along, _) = path_alignment(at, neighbors, at, [Some(self.at), Some(b)], self.ring);
        Some(Match {
            vertex: false,
            vertex_dimensions: [false; 2],
            along,
            distance: d,
            values: [blend(a_z, b_z), blend(a_m, b_m)],
            between: true,
            // If rounding brought the point within reach of the edge's end, that
            // endpoint offers its own value. The near-end interpolation is the same visit.
            offers_value: distance(b, at) > precision.vertex_radius(),
            roundoff: [error(a_z, b_z), error(a_m, b_m)],
            end_matches: false,
        })
    }
}

fn values_differ(a: f64, b: f64, a_roundoff: f64, b_roundoff: f64) -> bool {
    // Keep a difference of one thousandth visible even where large ordinates
    // give the interpolation a wider floating-point error bound.
    (a - b).abs() > (a_roundoff + b_roundoff).min(0.0005)
}

/// What one row offers at a place: for each dimension its best match, one with a value there before
/// any without (a line may pass the place twice, with a value on one visit only).
struct RowMatches {
    best: [Option<Match>; 2],
    first: [f64; 2],
    first_roundoff: [f64; 2],
    differs: [bool; 2],
}

impl Default for RowMatches {
    fn default() -> Self {
        Self { best: [None; 2], first: [f64::NAN; 2], first_roundoff: [0.0; 2], differs: [false; 2] }
    }
}

impl RowMatches {
    fn add(&mut self, matched: Match) {
        let seen = self.first.iter_mut().zip(&mut self.first_roundoff).zip(&mut self.differs);
        for (((first, first_roundoff), differs), (value, roundoff)) in seen.zip(matched.values.into_iter().zip(matched.roundoff)) {
            if matched.offers_value && value.is_finite() {
                if first.is_nan() {
                    *first = value;
                    *first_roundoff = roundoff;
                } else {
                    *differs |= values_differ(*first, value, *first_roundoff, roundoff);
                }
            }
        }
        for ((axis, best), value) in self.best.iter_mut().enumerate().zip(matched.values) {
            let better = |best: &Match| {
                let known = best.values.get(axis).is_some_and(|v| v.is_finite());
                value.is_finite().cmp(&known).then_with(|| matched.cmp(best)).is_gt()
            };
            if best.as_ref().is_none_or(better) {
                *best = Some(matched);
            }
        }
    }
}

struct Placed {
    values: [f64; 2],
    between: [bool; 2],
    vertex_dimensions: [bool; 2],
    conflict: bool,
    roundoff: [f64; 2],
    offers: [Range<usize>; 2],
}

impl Default for Placed {
    fn default() -> Self {
        Self {
            values: [f64::NAN; 2],
            between: [false; 2],
            vertex_dimensions: [false; 2],
            conflict: false,
            roundoff: [0.0; 2],
            offers: [0..0, 0..0],
        }
    }
}

impl Placed {
    fn add(&mut self, row: RowMatches, candidates: Range<usize>) {
        let slots = self.values.iter_mut().zip(&mut self.between).zip(&mut self.offers).zip(&mut self.roundoff);
        let slots = slots.zip(&mut self.vertex_dimensions).enumerate();
        for (((axis, ((((slot, between), offers), roundoff), at_vertex)), found), differs) in slots.zip(row.best).zip(row.differs) {
            let Some(found) = found else { continue };
            let (Some(&value), Some(&error), Some(&vertex)) =
                (found.values.get(axis), found.roundoff.get(axis), found.vertex_dimensions.get(axis))
            else {
                continue;
            };
            *at_vertex |= vertex;
            if slot.is_nan() && value.is_finite() {
                *slot = value;
                *between = found.between;
                *roundoff = error;
                if differs {
                    *offers = candidates.clone();
                }
            } else if slot.is_finite() && value.is_finite() {
                self.conflict |= values_differ(*slot, value, *roundoff, error);
            }
        }
    }
}

/// Only competing values from the winning row are recorded. A visit elsewhere in the output
/// can retain one of these values at the same XY, even when this visit picked a different value.
struct Offer {
    at: Coord,
    value: f64,
    /// The source vertex the value comes from ([`Source::vertices`]).
    vertex: usize,
    axis: u8,
    /// Whether the value is from along the vertex's edge, not at the vertex.
    between: bool,
    kept: bool,
}

// An offer's size decides how large a piece keeps its values ([`Notices::restore_paths`]).
const _: () = assert!(size_of::<Offer>() <= 40);

/// A value that a row offers at a place where it has several: the row ([`RowRef::place`]), the
/// place, the dimension and the value.
type Offered = ((usize, usize), [u64; 2], u8, u64);

/// The fewest entries of [`Shared`] there is always room for, 25 MB of them.
const SHARED_FLOOR: usize = 1 << 18;
/// The bytes of an entry of [`Shared`], with the room a tree's nodes leave free.
const SHARED_BYTES: u64 = 96;

/// The values offered by rows cut into several outputs, and whether one of the outputs has each.
/// A value that one piece leaves out isn't lost while another piece of the row has it. There is one
/// entry for each value at a place where its row has several, however many outputs the row has:
/// a vertex with one height, or the same one in each part that shares it, has none.
///
/// Each output's are gathered on their own, then added to the tool's in the order of the outputs.
/// So both have room for the same first [`SHARED_FLOOR`] values however many threads there are, and
/// only past them can the count depend on the memory free, which the notice's "at most" says. While
/// outputs are made, each thread has one for the output it is on, beside the tool's.
#[derive(Default)]
struct Shared {
    offered: BTreeMap<Offered, bool>,
    /// The most entries, once there are [`SHARED_FLOOR`]: what the memory there is then can be
    /// planned for ([`rustgis_data::memory::planned`]), asked once.
    most: Option<usize>,
    /// A value wasn't taken for want of room, so the places lost can be fewer than counted.
    full: bool,
}

impl Shared {
    /// Whether there is no room for another entry.
    fn is_full(&mut self) -> bool {
        let entries = self.offered.len();
        let most = || rustgis_data::memory::planned(SHARED_FLOOR, usize::MAX, SHARED_BYTES);
        entries >= self.most.unwrap_or(SHARED_FLOOR) && entries >= *self.most.get_or_insert_with(most)
    }

    /// Whether the value is taken: without room new ones aren't, and count in each output that
    /// leaves them out. What is here already goes on being compared.
    fn add(&mut self, offered: Offered, kept: bool) -> bool {
        if self.is_full() && !self.offered.contains_key(&offered) {
            self.full = true;
            return false;
        }
        *self.offered.entry(offered).or_default() |= kept;
        true
    }

    /// Forgets the values of a row, and says at how many places it lost one.
    fn forget(&mut self, row: (usize, usize)) -> usize {
        let of_row = (row, [0; 2], 0, 0)..=(row, [u64::MAX; 2], u8::MAX, u64::MAX);
        let all: Vec<(Offered, bool)> = self.offered.range(of_row).map(|(&offered, &kept)| (offered, kept)).collect();
        for (offered, _) in &all {
            self.offered.remove(offered);
        }
        lost_places(all.iter().filter(|&&(_, kept)| !kept).map(|(offered, _)| offered))
    }

    /// The places where a row lost a value.
    fn lost(&self) -> usize {
        lost_places(self.offered.iter().filter(|&(_, &kept)| !kept).map(|(offered, _)| offered))
    }
}

/// The places of values in the order of [`Shared`].
fn lost_places<'o>(offered: impl Iterator<Item = &'o Offered>) -> usize {
    let mut previous = None;
    offered.map(|&(row, place, ..)| (row, place)).filter(|&at| previous.replace(at) != Some(at)).count()
}

fn place_order(a: Coord, b: Coord) -> Ordering {
    // Signed zeros are the same location.
    let order = |a: f64, b: f64| if a == b { Ordering::Equal } else { a.total_cmp(&b) };
    order(a.x, b.x).then_with(|| order(a.y, b.y))
}

fn count_unkept(
    made: &Geometry,
    values: &Zm,
    mut offers: Vec<Offer>,
    project: &impl Fn(Coord) -> Coord,
    made_point: Option<Coord>,
    row_of: impl Fn(&Offer) -> Option<((usize, usize), Coord)>,
    shared: &mut Shared,
) -> Result<usize, RestoreError> {
    if offers.is_empty() {
        return Ok(0);
    }
    let order = |a: &Offer, b: &Offer| {
        place_order(a.at, b.at)
            .then_with(|| a.axis.cmp(&b.axis))
            .then_with(|| if a.value == b.value { Ordering::Equal } else { a.value.total_cmp(&b.value) })
    };
    // Adding zero makes -0.0 the 0.0 it equals, so both have the same bits.
    let bits = |v: f64| (v + 0.0).to_bits();
    let place_of = |offer: &Offer| row_of(offer).map(|(row, place)| (row, [bits(place.x), bits(place.y)]));
    // A row's vertices with the same value at the same place are one offer. Those at another place
    // stay, though they gave this same point: another output can match only one of them. Two rows
    // with the same value each keep theirs: the other outputs of each are others.
    offers.sort_unstable_by(|a, b| order(a, b).then_with(|| place_of(a).cmp(&place_of(b))));
    for same in offers.chunk_by_mut(|a, b| order(a, b).is_eq() && row_of(a).map(|(row, _)| row) == row_of(b).map(|(row, _)| row)) {
        let kept = same.iter().any(|offer| offer.kept);
        same.iter_mut().for_each(|offer| offer.kept = kept);
    }
    offers.dedup_by(|a, b| order(a, b).is_eq() && place_of(a) == place_of(b));
    let mut ordinal = 0;
    parts(made, |part, _| {
        for (i, &c) in part.iter().enumerate() {
            if i.is_multiple_of(4096) {
                crate::control::check()?;
            }
            let at = made_point.unwrap_or_else(|| project(c));
            for (axis, list) in [(0, values.z()), (1, values.m())] {
                if let Some(&value) = list.and_then(|list| list.get(ordinal)).filter(|v| v.is_finite()) {
                    let key = Offer { at, value, vertex: 0, axis, between: false, kept: false };
                    let first = offers.partition_point(|offer| order(offer, &key).is_lt());
                    for offer in offers.iter_mut().skip(first).take_while(|offer| order(offer, &key).is_eq()) {
                        offer.kept = true;
                    }
                }
            }
            ordinal += 1;
        }
        Ok::<_, RestoreError>(())
    })?;
    let mut previous = None;
    let mut count = 0;
    for offer in offers {
        let shares = place_of(&offer).is_some_and(|(row, place)| shared.add((row, place, offer.axis, bits(offer.value)), offer.kept));
        if shares || offer.kept {
            continue;
        }
        if previous != Some(offer.at) {
            previous = Some(offer.at);
            count += 1;
        }
    }
    Ok(count)
}

#[derive(Clone, Copy)]
struct Match {
    vertex: bool,
    vertex_dimensions: [bool; 2],
    along: f64,
    distance: f64,
    values: [f64; 2],
    between: bool,
    offers_value: bool,
    roundoff: [f64; 2],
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
    if within == 0.0 {
        use geo::kernels::{Kernel, Orientation, RobustKernel};
        let coord = |c: Coord| geo::Coord { x: c.x, y: c.y };
        if RobustKernel::orient2d(coord(a), coord(b), coord(p)) != Orientation::Collinear {
            return None;
        }
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let t = if dx.abs() >= dy.abs() { (p.x - a.x) / dx } else { (p.y - a.y) / dy };
        return (0.0 < t && t < 1.0).then_some((0.0, t));
    }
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

/// A whole replacement line can reverse a part without losing its repeated vertex positions.
fn replacement_line_order(own: &Geometry, made: &Geometry, tool: &str) -> Result<Option<Vec<usize>>, String> {
    let (Geometry::Line(own), Geometry::Line(made)) = (own, made) else { return Ok(None) };
    if own.len() != made.len() || own == made {
        return Ok(None);
    }
    let mut positions = Vec::new();
    for (source, output) in own.iter().zip(made) {
        crate::control::check()?;
        if source.len() != output.len() {
            return Ok(None);
        }
        let (mut same, mut reversed) = (true, true);
        for (i, ((out, before), after)) in output.iter().zip(source).zip(source.iter().rev()).enumerate() {
            if i.is_multiple_of(4096) {
                crate::control::check()?;
            }
            same &= out == before;
            reversed &= out == after;
            if !same && !reversed {
                return Ok(None);
            }
        }
        let start = positions.len();
        let range = start..start + source.len();
        positions.try_reserve(source.len()).map_err(|e| heights::no_memory(tool, &e))?;
        if same {
            positions.extend(range);
        } else {
            positions.extend(range.rev());
        }
    }
    Ok(Some(positions))
}

/// Where a lookup's source values come from: a layer's row, read where the layer keeps it, or a
/// shape an edit or a repair made of one.
enum Input<'a> {
    Row(RowRef<'a>),
    Shape(Cow<'a, Geometry>, Cow<'a, Zm>),
}

impl<'a> Input<'a> {
    fn has_zm(&self) -> bool {
        match self {
            Input::Row(row) => row.has_zm(),
            Input::Shape(..) => true,
        }
    }

    /// The heights and the measures of the vertices, read in place ([`RowRef::zm_lists`]).
    fn lists(&self) -> [Option<&[f64]>; 2] {
        match self {
            Input::Row(row) => row.zm_lists().into(),
            Input::Shape(_, zm) => [zm.z(), zm.m()],
        }
    }

    fn into_zm(self) -> Option<Cow<'a, Zm>> {
        match self {
            Input::Row(row) => row.zm(),
            Input::Shape(_, zm) => Some(zm),
        }
    }

    fn geometry(&self) -> Option<Cow<'_, Geometry>> {
        match self {
            Input::Row(row) => row.geometry(),
            Input::Shape(geometry, _) => Some(Cow::Borrowed(geometry.as_ref())),
        }
    }

    fn coord_count(&self) -> usize {
        match self {
            Input::Row(row) => row.coord_count(),
            Input::Shape(geometry, _) => geometry.coord_count(),
        }
    }

    fn parts<E>(&self, visit: impl FnMut(&[Coord], bool) -> Result<(), E>) -> Result<(), E> {
        match self {
            Input::Row(row) => row_parts(*row, visit),
            Input::Shape(geometry, _) => parts(geometry, visit),
        }
    }

    /// Whether `made` can be this geometry whole, or some of its points
    /// ([`heights::retained_vertices`]), by its vertices' count: only then is a row's geometry built
    /// to compare them. A ring left open may be closed, for one vertex more.
    fn may_be_whole(&self, made: &Geometry) -> bool {
        let Input::Row(row) = self else { return true };
        let (_, rings, count) = row.counts();
        row.is_multi_point() || (count..=count.saturating_add(rings)).contains(&made.coord_count())
    }
}

#[derive(Default)]
struct RestoreWindow<'r, 'a> {
    extent: Option<Extent>,
    blocked: Option<&'r Zm>,
    sources: Option<&'r Sources<'a>>,
    filter_edges: bool,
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
    /// The values that count as `coincident` if no output has them.
    shared: Shared,
    incompatible: usize,
    oversized: usize,
    removed_features: usize,
    removed_line_vertices: usize,
    removed_polygon_vertices: usize,
    conflicts: Option<usize>,
}

/// Restores values on the threads that make the pieces, so no piece waits with a list of its
/// sources (#6331). The threads together plan for a quarter of the scratch memory. A piece that
/// needs more than its thread's share is returned as [`Restored::Deferred`] and restored under the
/// whole limit by the single-threaded writer once the cutting workers are idle.
pub(crate) struct Restorer<'r, 'a> {
    pub(crate) sources: &'r Sources<'a>,
    share: Option<usize>,
}

/// A piece's restored values and notices, or a deferral to the writer once workers are idle.
pub(crate) enum Restored {
    Done(Option<Zm>, Notices),
    Deferred,
}

impl<'r, 'a> Restorer<'r, 'a> {
    pub(crate) fn new(threads: usize, sources: &'r Sources<'a>) -> Self {
        let share = (threads > 1).then(|| crate::parallel::scratch_budget() / 4 / threads);
        Self { sources, share }
    }

    /// `restore`, a piece's lookup: under the thread's share on several threads, returning
    /// [`Restored::Deferred`] if it does not fit so the writer runs it under the whole limit once
    /// the other workers of the batch have finished.
    pub(crate) fn run(&self, restore: impl FnOnce(&mut Notices) -> Result<Option<Zm>, RestoreError>) -> Result<Restored, String> {
        let attempt = || {
            let mut said = Notices::default();
            let result = restore(&mut said);
            (result, said)
        };
        let (result, mut said) =
            if let Some(share) = self.share { rustgis_data::threads::within_share(1, share, attempt) } else { attempt() };
        if self.share.is_some() && matches!(&result, Err(RestoreError::Capacity | RestoreError::PartialCapacity(_))) {
            crate::control::check()?;
            return Ok(Restored::Deferred);
        }
        Ok(Restored::Done(said.finish_restore(result)?, said))
    }
}

impl Notices {
    pub(crate) fn placed_counts(&self) -> (usize, usize, usize) {
        (self.interpolated, self.missing, self.coincident + self.shared.lost())
    }

    /// Counts what these rows lost, for a tool about to let go of them: another row can then be
    /// kept where one was, and isn't the same row. Rows that stay, such as a mask's, go on being
    /// compared.
    pub(crate) fn settle<'r>(&mut self, rows: impl Iterator<Item = RowRef<'r>>) -> Result<(), crate::control::Cancelled> {
        if self.shared.offered.is_empty() {
            return Ok(());
        }
        for (i, row) in rows.enumerate() {
            if i.is_multiple_of(4096) {
                crate::control::check()?;
            }
            self.coincident += self.shared.forget(row.place());
        }
        Ok(())
    }

    pub(crate) fn coincident_values_lost(&mut self, n: usize) {
        self.coincident += n;
    }

    pub(crate) fn removed_line_vertices(&mut self, n: usize) {
        self.removed_line_vertices += n;
    }

    pub(crate) fn removed_polygon_vertices(&mut self, n: usize) {
        self.removed_polygon_vertices += n;
    }

    pub(crate) fn removed_features(&mut self, n: usize) {
        self.removed_features += n;
    }

    pub(crate) fn with_conflicts() -> Self {
        Self { conflicts: Some(0), ..Self::default() }
    }

    pub(crate) fn oversized(&mut self) {
        self.oversized += 1;
    }

    /// A piece's values, with what restoring them had to say added to these; if the worker
    /// deferred it for exceeding its thread's share, runs `fallback` now under the whole limit.
    pub(crate) fn take_or(
        &mut self,
        restored: Option<Restored>,
        fallback: impl FnOnce(&mut Self) -> Result<Option<Zm>, RestoreError>,
    ) -> Result<Option<Zm>, String> {
        match restored {
            None => Ok(None),
            Some(Restored::Done(zm, said)) => {
                self.add(said);
                Ok(zm)
            }
            Some(Restored::Deferred) => {
                let result = fallback(self);
                self.finish_restore(result)
            }
        }
    }

    fn add(&mut self, other: Self) {
        let Self {
            interpolated,
            missing,
            coincident,
            shared,
            incompatible,
            oversized,
            conflicts,
            removed_features,
            removed_line_vertices,
            removed_polygon_vertices,
        } = other;
        self.interpolated += interpolated;
        self.missing += missing;
        self.coincident += coincident;
        self.shared.full |= shared.full;
        let untaken: Vec<_> = shared.offered.into_iter().filter(|&(offered, kept)| !self.shared.add(offered, kept) && !kept).collect();
        self.coincident += lost_places(untaken.iter().map(|(offered, _)| offered));
        self.incompatible += incompatible;
        self.oversized += oversized;
        self.removed_features += removed_features;
        self.removed_line_vertices += removed_line_vertices;
        self.removed_polygon_vertices += removed_polygon_vertices;
        if let Some(conflicts) = conflicts {
            *self.conflicts.get_or_insert(0) += conflicts;
        }
    }

    pub(crate) fn losses(&self, tool: &str) -> impl Iterator<Item = LossMessage> {
        [
            (self.interpolated > 0).then(|| LossMessage {
                code: LossCode::ApproximatedZm,
                text: format!("{tool}: {} point(s) have Z or M values interpolated along source edges", self.interpolated),
            }),
            self.dropped(tool),
        ]
        .into_iter()
        .flatten()
    }

    fn dropped(&self, tool: &str) -> Option<LossMessage> {
        let missing = (self.missing > 0).then(|| {
            format!(
                "{} point(s) have a missing Z or M value (height or measure) because the source edges could not supply it",
                self.missing
            )
        });
        let conflict = self
            .conflicts
            .filter(|&n| n > 0)
            .map(|n| format!("{n} point(s) keep the first input row's height or measure where the source values disagree"));
        let (.., coincident) = self.placed_counts();
        let coincident = (coincident > 0).then(|| {
            // Too many values to follow each from output to output.
            let most = if self.shared.full { "at most " } else { "" };
            format!("{most}{coincident} point(s) lost a height or measure where coincident source values disagreed")
        });
        let incompatible = (self.incompatible > 0).then(|| {
            format!(
                "{} point(s) could not take a height or measure because the input and overlay vertical systems differ or are unrecorded",
                self.incompatible
            )
        });
        let oversized = (self.oversized > 0).then(|| {
            let advice = if tool == "Dissolve" {
                "dissolve by a field or use fewer input features"
            } else {
                "use fewer input features or split a large feature"
            };
            format!(
                "{} feature(s) were too large to keep heights and measures in the memory planned. To keep them, {advice}",
                self.oversized
            )
        });
        let removed = (self.removed_features > 0)
            .then(|| format!("{} feature(s) lost their Z or M values because their geometry was left out", self.removed_features));
        let removed_line_vertices = (self.removed_line_vertices > 0).then(|| {
            format!("{} source vertex position(s) lost a height or measure with discarded line parts", self.removed_line_vertices)
        });
        let removed_polygon_vertices = (self.removed_polygon_vertices > 0).then(|| {
            format!("{} source vertex position(s) lost a height or measure with discarded polygon rings", self.removed_polygon_vertices)
        });
        let text = missing
            .into_iter()
            .chain(coincident)
            .chain(incompatible)
            .chain(conflict)
            .chain(oversized)
            .chain(removed)
            .chain(removed_line_vertices)
            .chain(removed_polygon_vertices)
            .collect::<Vec<_>>();
        (!text.is_empty()).then(|| LossMessage { code: LossCode::DroppedZm, text: format!("{tool}: {}", text.join("; ")) })
    }

    /// Union keeps the input's ordinates when the overlay has a different vertical system.
    /// Look up the blocked source only to report the output vertices where it could fill a gap.
    pub(crate) fn restore_with_blocked_overlay<'a>(
        &mut self,
        sources: &Sources<'a>,
        made: &Geometry,
        (input, mask): (RowRef<'a>, RowRef<'a>),
        (domain, scope): (Extent, Extent),
        tool: &str,
    ) -> Result<Option<Zm>, RestoreError> {
        let (blocked, blocked_overflow) = match Self::default().restore_near(sources, made, std::iter::once(mask), domain, scope, tool) {
            Ok(blocked) => (blocked, false),
            Err(RestoreError::Capacity) => (None, true),
            Err(error) => return Err(error),
        };
        let window = RestoreWindow { extent: Some(scope), blocked: blocked.as_ref(), sources: Some(sources), ..RestoreWindow::default() };
        let kept = self.restore_rows(made, std::iter::once(input), domain, window, crate::convert::to_plane, tool)?;
        if blocked_overflow {
            // The unavailable lookup must not take away values the input can provide.
            // If those values cover every dimension the mask offers, nothing was lost.
            if mask.has_zm() {
                let (offered_z, offered_m) = mask.zm_lists();
                let complete = 'coverage: {
                    let slots = kept.as_ref().map_or([None; 2], |values| [values.z(), values.m()]);
                    for (offered, values) in [offered_z, offered_m].into_iter().zip(slots) {
                        if offered.is_none() {
                            continue;
                        }
                        let Some(values) = values else { break 'coverage false };
                        for chunk in values.chunks(4096) {
                            crate::control::check()?;
                            if chunk.iter().any(|v| !v.is_finite()) {
                                break 'coverage false;
                            }
                        }
                    }
                    true
                };
                if !complete {
                    return Err(kept.map_or(RestoreError::Capacity, RestoreError::PartialCapacity));
                }
            }
        }
        Ok(kept)
    }

    /// Sources are in precedence order. The first candidate providing an ordinate wins.
    /// `domain` is the bounds of the overlay in its working plane, and `scope` the piece's own
    /// ([`search_extent`]): only source edges that can reach it are looked up.
    pub(crate) fn restore_near<'a>(
        &mut self,
        sources: &Sources<'a>,
        made: &Geometry,
        rows: impl Iterator<Item = RowRef<'a>>,
        domain: Extent,
        scope: Extent,
        tool: &str,
    ) -> Result<Option<Zm>, RestoreError> {
        let window = RestoreWindow { extent: Some(scope), sources: Some(sources), ..RestoreWindow::default() };
        self.restore_rows(made, rows, domain, window, crate::convert::to_plane, tool)
    }

    fn restore_rows<'a>(
        &mut self,
        made: &Geometry,
        rows: impl Iterator<Item = RowRef<'a>>,
        domain: Extent,
        window: RestoreWindow<'_, 'a>,
        project: impl Fn(Coord) -> Coord,
        tool: &str,
    ) -> Result<Option<Zm>, RestoreError> {
        self.attempt_restore(made, rows, (Some(domain), window, None), project, tool)
    }

    pub(crate) fn restore_dissolve<'a>(
        &mut self,
        made: &Geometry,
        rows: impl Iterator<Item = RowRef<'a>>,
        domain: Option<Extent>,
        source_count: usize,
    ) -> Result<Option<Zm>, String> {
        // Try the point index whenever the full lookup would exceed scratch, or when
        // a much smaller result makes the point index cheap beside the source index.
        let available = rustgis_data::memory::thread_scratch();
        let output = made.coord_count();
        let point_bytes = output.saturating_mul(OutputPoints::BYTES_PER_POINT);
        let fits_with_points = source_count <= available.saturating_sub(point_bytes) / SOURCE_VERTEX_BYTES;
        let filter_edges =
            source_count > available / SOURCE_VERTEX_BYTES || (fits_with_points && source_count >= output.saturating_mul(8).max(4096));
        let project = |c| if domain.is_some() { crate::convert::to_plane(c) } else { c };
        let window = RestoreWindow { filter_edges, ..RestoreWindow::default() };
        self.restore_with_domain(made, rows, (domain, window, None), project, "Dissolve")
    }

    /// The output never passed through an overlay grid. Only coincident vertices and points
    /// lying on a source edge can take a value.
    pub(crate) fn restore_unrounded<'a>(
        &mut self,
        made: &Geometry,
        rows: impl Iterator<Item = RowRef<'a>>,
        project: impl Fn(Coord) -> Coord,
        tool: &str,
    ) -> Result<Option<Zm>, String> {
        self.restore_with_domain(made, rows, (None, RestoreWindow::default(), None), project, tool)
    }

    pub(crate) fn restore_unrounded_point(
        &mut self,
        made: &Geometry,
        row: RowRef<'_>,
        in_plane: Coord,
        tool: &str,
    ) -> Result<Option<Zm>, String> {
        self.restore_with_domain(
            made,
            std::iter::once(row),
            (None, RestoreWindow::default(), Some(in_plane)),
            crate::convert::to_plane,
            tool,
        )
    }

    pub(crate) fn restore_shapes<'a>(
        &mut self,
        made: &Geometry,
        inputs: impl Iterator<Item = (Cow<'a, Geometry>, Cow<'a, Zm>)>,
        domain: Extent,
        project: impl Fn(Coord) -> Coord,
        tool: &str,
    ) -> Result<Option<Zm>, String> {
        self.restore_shapes_in(
            made,
            inputs.map(|(geometry, zm)| Input::Shape(geometry, zm)),
            (Precision::Overlay(overlay_tolerance(domain)), None),
            project,
            tool,
            (false, None, RestoreWindow::default()),
        )
    }

    /// The replacement already knows which output vertex each supplied value belongs to.
    /// Only its empty positions can take values from the previous shape.
    pub(crate) fn restore_replacement(
        &mut self,
        made: &Geometry,
        previous: (Cow<'_, Geometry>, Cow<'_, Zm>),
        explicit: Option<&Zm>,
        tool: &str,
    ) -> Result<Option<Zm>, String> {
        let previous = if let Some(order) = replacement_line_order(&previous.0, made, tool)? {
            (Cow::Borrowed(made), Cow::Owned(heights::picked(&previous.1, &order, tool)?))
        } else {
            previous
        };
        self.restore_shapes_in(
            made,
            std::iter::once(Input::Shape(previous.0, previous.1)),
            (Precision::Exact, None),
            std::convert::identity,
            tool,
            (true, explicit, RestoreWindow::default()),
        )
    }

    fn restore_with_domain<'a>(
        &mut self,
        made: &Geometry,
        rows: impl Iterator<Item = RowRef<'a>>,
        location: (Option<Extent>, RestoreWindow<'_, 'a>, Option<Coord>),
        project: impl Fn(Coord) -> Coord,
        tool: &str,
    ) -> Result<Option<Zm>, String> {
        let result = self.attempt_restore(made, rows, location, project, tool);
        self.finish_restore(result)
    }

    fn attempt_restore<'a>(
        &mut self,
        made: &Geometry,
        rows: impl Iterator<Item = RowRef<'a>>,
        (domain, window, made_point): (Option<Extent>, RestoreWindow<'_, 'a>, Option<Coord>),
        project: impl Fn(Coord) -> Coord,
        tool: &str,
    ) -> Result<Option<Zm>, RestoreError> {
        let prefer_whole = self.conflicts.is_none();
        // The overlay can round twice and change grid size between those rounds.
        let precision = if made_point.is_some() {
            Precision::ComputedPoint
        } else {
            domain.map_or(Precision::Exact, |area| Precision::Overlay(overlay_tolerance(area)))
        };
        self.attempt(|attempt| {
            attempt.try_restore_shapes(made, rows.map(Input::Row), (precision, made_point), project, tool, (prefer_whole, None, window))
        })
    }

    fn attempt(&mut self, restore: impl FnOnce(&mut Self) -> Result<Option<Zm>, RestoreError>) -> Result<Option<Zm>, RestoreError> {
        let mut attempt = Self { conflicts: self.conflicts.map(|_| 0), ..Self::default() };
        let values = restore(&mut attempt)?;
        self.add(attempt);
        Ok(values)
    }

    fn finish_restore(&mut self, result: Result<Option<Zm>, RestoreError>) -> Result<Option<Zm>, String> {
        let kept = match result {
            Ok(values) => return Ok(values),
            Err(RestoreError::Capacity) => None,
            Err(RestoreError::PartialCapacity(values)) => Some(values),
            Err(RestoreError::Failed(error)) => return Err(error),
        };
        crate::control::check()?;
        self.oversized();
        Ok(kept)
    }

    fn restore_shapes_in<'a>(
        &mut self,
        made: &Geometry,
        inputs: impl Iterator<Item = Input<'a>>,
        location: (Precision, Option<Coord>),
        project: impl Fn(Coord) -> Coord,
        tool: &str,
        options: (bool, Option<&Zm>, RestoreWindow<'_, 'a>),
    ) -> Result<Option<Zm>, String> {
        let result = self.attempt(|attempt| attempt.try_restore_shapes(made, inputs, location, project, tool, options));
        self.finish_restore(result)
    }

    fn try_restore_shapes<'a>(
        &mut self,
        made: &Geometry,
        inputs: impl Iterator<Item = Input<'a>>,
        (precision, made_point): (Precision, Option<Coord>),
        project: impl Fn(Coord) -> Coord,
        tool: &str,
        (prefer_whole, explicit, RestoreWindow { extent: scope, blocked, sources, filter_edges }): (
            bool,
            Option<&Zm>,
            RestoreWindow<'_, 'a>,
        ),
    ) -> Result<Option<Zm>, RestoreError> {
        let mut vertices = Vec::new();
        // Where the vertices of each row that the tool keeps for its whole run start.
        let mut starts = Vec::new();
        let mut window = None;
        let mut points = None;
        let mut dimensions = [explicit.and_then(Zm::z).is_some(), explicit.and_then(Zm::m).is_some()];
        let mut whole = None;
        let mut kept = [false; 2];
        let mut rows = inputs.peekable();
        while let Some(input) = rows.next() {
            crate::control::check()?;
            if !input.has_zm() {
                continue;
            }
            let large = match &input {
                Input::Row(row) => scope.and(sources).and_then(|sources| sources.large(*row)),
                Input::Shape(..) => None,
            };
            let [own_z, own_m] = large.as_ref().map_or_else(|| input.lists(), |large| large.lists());
            if own_z.is_none() && own_m.is_none() {
                continue;
            }
            if whole.is_none() && vertices.is_empty() && (prefer_whole || rows.peek().is_none()) && input.may_be_whole(made) {
                let Some(g) = input.geometry() else { continue };
                let place = if !matches!(precision, Precision::Overlay(_)) {
                    // Converting a multipoint to a point may choose one of several
                    // coincident values. A true whole feature keeps every occurrence.
                    heights::whole(&g, made)
                } else {
                    heights::retained_vertices(&g, made, tool)?
                };
                drop(g);
                if let Some(place) = place {
                    let Some(zm) = input.into_zm() else { continue };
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
            let ordinates = [own_z.filter(|_| !z), own_m.filter(|_| !m)];
            if ordinates.iter().all(Option::is_none) {
                continue;
            }
            for (active, supplied) in dimensions.iter_mut().zip(ordinates) {
                *active |= supplied.is_some();
            }
            let (budget, limit) = if let Some(window) = window {
                window
            } else {
                let available = rustgis_data::memory::thread_scratch();
                let point_bytes = made.coord_count().saturating_mul(OutputPoints::BYTES_PER_POINT);
                if filter_edges && point_bytes <= available / 8 {
                    points = Some(OutputPoints::new(made, &project, precision.search_radius(Coord::new(0.0, 0.0)))?);
                }
                let budget = if points.is_some() { available - point_bytes } else { available };
                (budget, budget / SOURCE_VERTEX_BYTES)
            };
            window = Some((budget, limit));
            let runs = match &large {
                Some(large) => large.runs(&project)?,
                None => None,
            };
            if let Input::Row(row) = &input
                && sources.is_some()
            {
                starts.push((vertices.len(), row.place()));
            }
            Source::add(&mut vertices, &input, ordinates, &project, Window { extent: scope, limit, points: points.as_ref() }, runs)?;
        }
        let whole_dimensions = whole.as_deref().map_or([false; 2], |zm| [zm.z().is_some(), zm.m().is_some()]);
        if vertices.is_empty() && explicit.is_none() && dimensions == whole_dimensions {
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
        self.restore_paths(
            made,
            (vertices, &starts, window.map_or(0, |(budget, _)| budget)),
            (dimensions, whole.as_deref(), explicit, blocked),
            (precision, made_point),
            project,
            tool,
        )
        .map(Some)
    }

    pub(crate) fn scratch_was_refused(&self) -> bool {
        self.oversized > 0
    }

    pub(crate) fn restore_line_part(
        &mut self,
        made: &[Coord],
        original: &[Coord],
        zm: &Zm,
        offset: usize,
        project: impl Fn(Coord) -> Coord,
        tool: &str,
    ) -> Result<Option<Zm>, String> {
        let result = self.attempt(|attempt| {
            let dimensions = [zm.z().is_some(), zm.m().is_some()];
            let mut vertices = Vec::new();
            let budget = rustgis_data::memory::thread_scratch();
            let limit = budget / SOURCE_VERTEX_BYTES;
            if original.len() > limit {
                return Err(RestoreError::Capacity);
            }
            vertices.try_reserve_exact(original.len())?;
            Source::add_part(
                &mut vertices,
                (original, 0..original.len()),
                false,
                [zm.z(), zm.m()],
                (0, offset),
                &project,
                Window { extent: None, points: None, limit },
            )?;
            let mut part = Vec::new();
            part.try_reserve_exact(made.len())?;
            part.extend_from_slice(made);
            let geometry = Geometry::Line(vec![part]);
            attempt
                .restore_paths(&geometry, (vertices, &[], budget), (dimensions, None, None, None), (Precision::Exact, None), project, tool)
                .map(Some)
        });
        self.finish_restore(result)
    }

    fn restore_paths(
        &mut self,
        made: &Geometry,
        (vertices, starts, budget): (Vec<Vertex>, &[(usize, (usize, usize))], usize),
        (dimensions, whole, explicit, blocked): ([bool; 2], Option<&Zm>, Option<&Zm>, Option<&Zm>),
        (precision, made_point): (Precision, Option<Coord>),
        project: impl Fn(Coord) -> Coord,
        tool: &str,
    ) -> Result<Zm, RestoreError> {
        let offer_limit = budget.saturating_sub(vertices.len().saturating_mul(SOURCE_VERTEX_BYTES)) / (2 * size_of::<Offer>());
        let source = (!vertices.is_empty()).then(|| Source::indexed(vertices)).transpose()?;
        let [z, m] = dimensions;
        let (old_z, old_m) = (whole.and_then(Zm::z), whole.and_then(Zm::m));
        let (new_z, new_m) = (explicit.and_then(Zm::z), explicit.and_then(Zm::m));
        let mut ordinal = 0;
        let mut taken = Taken::with_vertex_capacity(z, m, made.coord_count())?;
        let mut candidates = Vec::new();
        let mut offers = Vec::new();
        if let Some(source) = &source {
            candidates.try_reserve_exact(source.vertices.len())?;
        }
        parts(made, |part, ring| {
            for (i, &c) in part.iter().enumerate() {
                if i.is_multiple_of(4096) {
                    crate::control::check()?;
                }
                let lookup = |new: Option<&[f64]>, old: Option<&[f64]>| -> Result<Option<f64>, String> {
                    let slot = |values: &[f64]| values.get(ordinal).copied().ok_or_else(|| heights::misplaced(tool));
                    match new.map(slot).transpose()?.filter(|v| v.is_finite()) {
                        Some(value) => Ok(Some(value)),
                        None => Ok(old.map(slot).transpose()?.filter(|v| v.is_finite())),
                    }
                };
                let pinned = [lookup(new_z, old_z)?, lookup(new_m, old_m)?];
                let mut placed = Placed::default();
                if let Some(source) = &source
                    && dimensions.into_iter().zip(pinned).any(|(active, v)| active && v.is_none())
                {
                    let at = made_point.unwrap_or_else(|| project(c));
                    let (positions, end) = adjacent(part, i, ring);
                    let candidates_at = positions.map(|pos| pos.and_then(|pos| part.get(pos)).map(|&p| project(p)));
                    let neighbors = candidates_at.map(|p| p.filter(|p| p.is_finite() && *p != at));
                    let site = Site { at, neighbors, end };
                    placed = source.locate(site, precision, &mut candidates)?;
                    let chosen = placed.values.into_iter().zip(placed.roundoff);
                    for (axis, ((range, pinned), (kept_value, kept_roundoff))) in placed.offers.iter().zip(pinned).zip(chosen).enumerate() {
                        if pinned.is_some() || range.is_empty() {
                            continue;
                        }
                        for (i, &id) in candidates.get(range.clone()).into_iter().flatten().enumerate() {
                            if i.is_multiple_of(4096) {
                                crate::control::check()?;
                            }
                            let Some(vertex) = source.vertices.get(id) else { continue };
                            let Some(matched) = vertex.match_at(site, precision).filter(|m| m.offers_value) else { continue };
                            let Some((&value, &roundoff)) = matched.values.get(axis).zip(matched.roundoff.get(axis)) else { continue };
                            if !value.is_finite() {
                                continue;
                            }
                            if offers.len() == offer_limit {
                                return Err(RestoreError::Capacity);
                            }
                            offers.try_reserve(1)?;
                            // Record the match before storing the chosen ordinate without its roundoff.
                            let kept = kept_value.is_finite() && !values_differ(kept_value, value, kept_roundoff, roundoff);
                            offers.push(Offer { at, value, vertex: id, axis: axis as u8, between: matched.between, kept });
                        }
                    }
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
                if let Some(conflicts) = &mut self.conflicts {
                    *conflicts += usize::from(placed.conflict);
                }
                taken.take_values(placed.values, tool)?;
            }
            Ok::<_, RestoreError>(())
        })?;
        let values = taken.zm(tool)?;
        // The place of a vertex's offer is the input vertex's own place in the plane, so it is the
        // same in every output of the row. Along an edge the place is this output's point, so outputs
        // that cut the edge at different points each count what they leave out there.
        let row_of = |offer: &Offer| {
            let vertex = source.as_ref()?.vertices.get(offer.vertex)?;
            // The last of those starting here: a row without vertices near the piece starts where the
            // next one does.
            let next = starts.partition_point(|(start, _)| *start <= vertex.source);
            let (_, row) = starts.get(next.checked_sub(1)?).filter(|(start, _)| *start == vertex.source)?;
            Some((*row, if offer.between { offer.at } else { vertex.at }))
        };
        self.coincident += count_unkept(made, &values, offers, &project, made_point, row_of, &mut self.shared)?;
        Ok(values)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Notices {
        /// [`Notices::restore_near`] looking up every source edge.
        pub(crate) fn restore_in<'a>(
            &mut self,
            made: &Geometry,
            rows: impl Iterator<Item = RowRef<'a>>,
            domain: Extent,
            project: impl Fn(Coord) -> Coord,
            tool: &str,
        ) -> Result<Option<Zm>, String> {
            self.restore_with_domain(made, rows, (Some(domain), RestoreWindow::default(), None), project, tool)
        }
    }

    #[test]
    fn refusing_an_ordinate_lookup_preserves_cancellation() {
        let c = Coord::new;
        let source = source_fixture(Geometry::Line(vec![vec![c(0.0, 0.0), c(2.0, 0.0)]]), Some(vec![0.0; 2]), None);
        let made = Geometry::Line(vec![vec![c(1.0, 0.0), c(2.0, 0.0)]]);
        let control = crate::control::Control::cancelled_at_look(2);
        let _installed = crate::control::install(Some(control));
        let mut notices = Notices::default();
        let result = rustgis_data::threads::within_share(1, 600, || {
            notices.restore_unrounded(&made, source.features.rows(), std::convert::identity, "Dissolve")
        });
        assert_eq!(result.unwrap_err(), crate::control::CANCELLED);
        assert!(notices.losses("Dissolve").next().is_none());
    }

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
                    &Sources::default(),
                    &inner,
                    (source.features.row(0).unwrap(), mask.features.row(0).unwrap()),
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
        Source::add(
            &mut records,
            &Input::Row(rustgis_data::Feature::new(1, Some(own), vec![]).as_row()),
            [Some(&z), Some(&m)],
            std::convert::identity,
            Window { extent: Some(scope), limit: 4, points: None },
            None,
        )
        .unwrap();
        let positions = records.iter().map(|v| v.at).collect::<Vec<_>>();
        assert_eq!(positions, [c(23.0, 23.0), c(24.0, 24.0)]);
        let source = Source::indexed(records).unwrap();
        let matched =
            source.locate(Site { at: c(24.75, 24.75), neighbors: [None; 2], end: None }, Precision::Exact, &mut Vec::new()).unwrap();
        assert!((matched.values[0] - 24.75).abs() < 1e-10);
        assert!((matched.values[1] - 9975.25).abs() < 1e-10);
    }

    /// A large source looked up again passes over the runs of vertices away from the piece, and gives
    /// the same edges as looking at each (#6331).
    #[test]
    fn a_large_source_looks_only_at_the_vertices_near_a_piece() {
        let c = Coord::new;
        let ring = |n: u32, x: f64, r: f64| -> Vec<Coord> {
            let at = |i| f64::from(i % n) / f64::from(n) * std::f64::consts::TAU;
            (0..=n).map(|i| c(x + r * at(i).cos(), r * at(i).sin())).collect()
        };
        // Parts shorter than a run, over several, and a vertex that is nowhere.
        let mut long = ring(5000, 0.0, 10.0);
        long[2500] = c(f64::NAN, 0.0);
        let own = Geometry::Polygon(vec![vec![ring(100, 40.0, 1.0)], vec![long, ring(700, 0.0, 5.0)], vec![ring(3, 60.0, 1.0)]]);
        let values: Vec<f64> = (0..own.coord_count()).map(|i| i as f64).collect();
        // A row on its own, and one whose layer keeps its geometry flat.
        let feature = rustgis_data::Feature::new(1, Some(own.clone()), vec![]);
        let mut ds = Dataset::new("mask", GeometryType::Polygon, vec![]);
        ds.push_next_shape(Some(rustgis_data::Shape::flat(own.clone())), vec![]);
        let stored = || ds.features.row(0).unwrap();
        assert!(matches!(stored().geometry(), Some(Cow::Owned(_))), "built at each read");
        let sources = Sources::default();
        assert!(Arc::ptr_eq(&sources.large(stored()).unwrap(), &sources.large(stored()).unwrap()), "found again");
        assert!(!Arc::ptr_eq(&sources.large(stored()).unwrap(), &sources.large(feature.as_row()).unwrap()));
        for row in [feature.as_row(), stored()] {
            let large = sources.large(row).unwrap();
            assert!(large.runs(|c| c).unwrap().is_none(), "the only lookup of a source makes no boxes");
            let runs = large.runs(|c| c).unwrap().unwrap();
            for _ in 0..2 {
                assert_eq!(sources.extent(row), crate::convert::projected_extent(&own));
            }
            let found = |query: Extent, runs| {
                let projected = std::cell::Cell::new(0);
                let project = |c| {
                    projected.set(projected.get() + 1);
                    c
                };
                let mut records = Vec::new();
                let window = Window { extent: Some(query), limit: usize::MAX, points: None };
                Source::add(&mut records, &Input::Row(row), [Some(&values), None], project, window, runs).unwrap();
                let edges: Vec<_> =
                    records.iter().map(|v| (v.at, v.adjacent, v.values[0], v.next_values.map(|v| v[0]), v.source, v.end)).collect();
                (edges, projected.get())
            };
            let mut met = 0;
            for i in 0..200 {
                let at = f64::from(i) / 200.0 * std::f64::consts::TAU;
                for (x, r) in [(0.0, 10.0), (0.0, 5.0), (40.0, 1.0), (60.0, 1.0), (0.0, 0.0)] {
                    let at = c(x + r * at.cos(), r * at.sin());
                    let query = Extent::new(at.x - 0.05, at.y - 0.05, at.x + 0.05, at.y + 0.05);
                    let ((every, all), (near, looked_at)) = (found(query, None), found(query, Some(runs)));
                    assert_eq!(near, every, "{at:?}");
                    assert!(looked_at < all / 4, "{looked_at} of {all} vertices looked at");
                    met += near.len();
                }
            }
            assert!(met > 1000);
        }
    }

    /// A piece that needs more than its thread's share of the scratch memory is deferred by the
    /// worker and restored under the whole limit once workers are idle, with its notices counted
    /// once (#6331).
    #[test]
    fn a_piece_past_its_threads_share_is_restored_under_the_whole_limit() {
        let c = Coord::new;
        let own = Geometry::Line(vec![(0..100).map(|i| c(f64::from(i), 0.0)).collect()]);
        let zm = Zm::new(Some((0..100).map(f64::from).collect()), None).unwrap();
        let mut ds = Dataset::new("line", rustgis_data::GeometryType::Polyline, vec![]);
        ds.push_next_shape(Some(rustgis_data::Shape::with_zm(own.clone(), zm).unwrap()), vec![]);
        let made = Geometry::Line(vec![vec![c(0.5, 0.0), c(90.5, 0.0)]]);
        let sources = Sources::default();
        let runs = std::cell::Cell::new(0);
        let lookup = |said: &mut Notices| {
            runs.set(runs.get() + 1);
            said.restore_rows(&made, ds.features.rows(), own.extent(), RestoreWindow::default(), std::convert::identity, "Clip")
        };
        let restore = |share| {
            let restorer = Restorer { sources: &sources, share };
            let restored = restorer.run(lookup)?;
            let deferred = matches!(restored, Restored::Deferred);
            let mut said = Notices::default();
            let zm = said.take_or(Some(restored), lookup)?;
            Ok::<_, String>((zm, said, deferred))
        };
        for (share, times, deferred) in [(None, 1, false), (Some(1), 2, true), (Some(1 << 20), 1, false)] {
            runs.set(0);
            let (zm, said, was_deferred) = restore(share).unwrap();
            assert_eq!(zm.unwrap().z().unwrap(), [0.5, 90.5], "{share:?}");
            assert_eq!(
                (said.interpolated, said.missing, said.oversized, runs.get(), was_deferred),
                (2, 0, 0, times, deferred),
                "{share:?}"
            );
        }
        // When the whole allowance is too small, either path writes one counted loss.
        rustgis_data::threads::within_share(1, 1, || {
            for (share, deferred) in [(None, false), (Some(1), true)] {
                let (zm, said, was_deferred) = restore(share).unwrap();
                assert!(zm.is_none());
                assert_eq!(was_deferred, deferred);
                assert_eq!(said.oversized, 1);
                let losses = said.losses("Clip").collect::<Vec<_>>();
                assert!(matches!(&losses[..], [loss] if loss.code == LossCode::DroppedZm && loss.text.contains("1 feature(s)")));
            }
        });
    }

    #[test]
    fn notices_add_every_count() {
        let mut sum = Notices::default();
        let first = Notices {
            interpolated: 1,
            missing: 2,
            coincident: 3,
            shared: Shared::default(),
            incompatible: 4,
            oversized: 5,
            conflicts: Some(6),
            removed_features: 13,
            removed_line_vertices: 14,
            removed_polygon_vertices: 15,
        };
        let second = Notices {
            interpolated: 7,
            missing: 8,
            coincident: 9,
            shared: Shared::default(),
            incompatible: 10,
            oversized: 11,
            conflicts: Some(12),
            removed_features: 16,
            removed_line_vertices: 17,
            removed_polygon_vertices: 18,
        };
        sum.add(first);
        sum.add(second);
        assert_eq!(
            (sum.interpolated, sum.missing, sum.coincident, sum.incompatible, sum.oversized, sum.conflicts),
            (8, 10, 12, 14, 16, Some(18))
        );
        assert_eq!((sum.removed_features, sum.removed_line_vertices, sum.removed_polygon_vertices), (29, 31, 33));
    }

    /// Only places where a row has several values take room among those shared between outputs.
    #[test]
    fn vertices_with_one_value_take_no_shared_room() {
        let c = Coord::new;
        let square = |x: f64| vec![c(x, 0.0), c(x + 1.0, 0.0), c(x + 1.0, 1.0), c(x, 1.0), c(x, 0.0)];
        let own = Geometry::Polygon(vec![vec![square(0.0)], vec![square(1.0)]]);
        let shared = |heights: [f64; 2]| {
            let zm = Zm::new(Some(heights.iter().flat_map(|&z| [z; 5]).collect()), None).unwrap();
            let mut ds = Dataset::new("squares", rustgis_data::GeometryType::Polygon, vec![]);
            ds.push_next_shape(Some(rustgis_data::Shape::with_zm(own.clone(), zm).unwrap()), vec![]);
            let (mut said, sources) = (Notices::default(), Sources::default());
            let window = RestoreWindow { sources: Some(&sources), ..RestoreWindow::default() };
            // The first part alone, as a tool that cuts the row off along the other's side gives.
            let made = Geometry::Polygon(vec![vec![square(0.0)]]);
            let zm = said.restore_rows(&made, ds.features.rows(), own.extent(), window, std::convert::identity, "Split");
            assert!(zm.is_ok_and(|zm| zm.is_some()));
            said.shared.offered.len()
        };
        assert_eq!(shared([5.0, 5.0]), 0);
        // Two heights at each of the two corners the parts share, none at the other two.
        assert_eq!(shared([5.0, 6.0]), 4);
    }

    /// A value left out by one piece of a row is lost only if no other piece of that row has it.
    #[test]
    fn pieces_of_a_row_share_what_they_keep() {
        let said = |row: usize, x: f64, value: f64, kept| {
            let mut said = Notices::default();
            assert!(said.shared.add(((row, 0), [x.to_bits(), 0], 0, value.to_bits()), kept));
            said
        };
        let lost = |pieces: &[(usize, f64, f64, bool)]| {
            let mut sum = Notices::default();
            for &(row, x, value, kept) in pieces {
                sum.add(said(row, x, value, kept));
            }
            let (.., lost) = sum.placed_counts();
            lost
        };
        assert_eq!(lost(&[(1, 0.0, 5.0, false), (1, 0.0, 5.0, true)]), 0);
        assert_eq!(lost(&[(1, 0.0, 5.0, true), (1, 0.0, 5.0, false)]), 0);
        // Another row, place or value that is kept doesn't bring it back.
        for other in [(2, 0.0, 5.0, true), (1, 1.0, 5.0, true), (1, 0.0, 6.0, true)] {
            assert_eq!(lost(&[(1, 0.0, 5.0, false), other]), 1, "{other:?}");
        }
        // One place counts once, however many values it lost.
        assert_eq!(lost(&[(1, 0.0, 5.0, false), (1, 0.0, 6.0, false), (1, 1.0, 5.0, false)]), 2);
        // A row let go of isn't the one kept there next.
        let mut sum = said(1, 0.0, 5.0, false);
        sum.coincident += sum.shared.forget((1, 0));
        sum.add(said(1, 0.0, 5.0, true));
        assert_eq!(sum.placed_counts().2, 1);
    }

    /// Two rows that offer one output the same value each have it there.
    #[test]
    fn a_value_two_rows_offer_is_kept_for_both() {
        let at = Coord::new(1.0, 1.0);
        let made = Geometry::Point(at);
        let output = |value: f64, offered: &[(usize, f64)]| {
            let offer = |&(vertex, value)| Offer { at, value, vertex, axis: 0, between: false, kept: false };
            let mut shared = Shared::default();
            let values = Zm::new(Some(vec![value]), None).unwrap();
            // Each vertex is of a row of its own.
            let row_of = |offer: &Offer| Some(((offer.vertex, 0), at));
            let offers = offered.iter().map(offer).collect();
            assert_eq!(count_unkept(&made, &values, offers, &|c| c, None, row_of, &mut shared).unwrap(), 0);
            Notices { shared, ..Notices::default() }
        };
        let mut sum = output(5.0, &[(1, 5.0), (2, 5.0)]);
        assert_eq!(sum.placed_counts().2, 0);
        // The other output of row 2 leaves the value out.
        sum.add(output(6.0, &[(2, 5.0), (2, 6.0)]));
        assert_eq!(sum.placed_counts().2, 0);
    }

    /// Two vertices of a row that gave the same point with the same value each keep it at their own
    /// place, so another output that matches only the second has it kept too.
    #[test]
    fn a_value_two_vertices_of_a_row_gave_is_kept_at_both_places() {
        let at = Coord::new(1.0, 1.0);
        let output = |value: f64, offered: &[(usize, f64)]| {
            let offer = |&(vertex, value)| Offer { at, value, vertex, axis: 0, between: false, kept: false };
            let mut shared = Shared::default();
            let values = Zm::new(Some(vec![value]), None).unwrap();
            // One row, whose vertex 1 is a hair away from vertices 2 and 3.
            let row_of = |offer: &Offer| Some(((1, 0), Coord::new(if offer.vertex == 1 { 1.0 - 1e-12 } else { 1.0 }, 1.0)));
            let offers = offered.iter().map(offer).collect();
            assert_eq!(count_unkept(&Geometry::Point(at), &values, offers, &|c| c, None, row_of, &mut shared).unwrap(), 0);
            Notices { shared, ..Notices::default() }
        };
        let mut sum = output(5.0, &[(1, 5.0), (2, 5.0)]);
        assert_eq!(sum.placed_counts().2, 0);
        sum.add(output(6.0, &[(2, 5.0), (3, 6.0)]));
        assert_eq!(sum.placed_counts().2, 0);
    }

    /// Without room, what is there goes on being compared, and other values count in each output
    /// that leaves them out.
    #[test]
    fn past_the_room_for_shared_values_each_output_counts_its_own() {
        let said = |values: &[(f64, f64, bool)]| {
            let mut said = Notices::default();
            for &(x, value, kept) in values {
                assert!(said.shared.add(((1, 0), [x.to_bits(), 0], 0, value.to_bits()), kept));
            }
            said
        };
        let mut sum = Notices { shared: Shared { most: Some(2), ..Shared::default() }, ..Notices::default() };
        let text = |sum: &Notices| sum.dropped("Split").unwrap().text;
        // The first two are taken: the one kept, and the one kept only by the last output.
        sum.add(said(&[(0.0, 5.0, true), (1.0, 5.0, false)]));
        assert_eq!(sum.placed_counts().2, 1);
        assert!(text(&sum).contains("Split: 1 point(s) lost"), "{}", text(&sum));
        // No room for the two at 2.0, one place, nor for the one at 3.0, kept here.
        sum.add(said(&[(0.0, 5.0, false), (2.0, 5.0, false), (2.0, 6.0, false), (3.0, 5.0, true)]));
        assert_eq!(sum.placed_counts().2, 2);
        sum.add(said(&[(1.0, 5.0, true), (3.0, 5.0, false)]));
        assert_eq!(sum.placed_counts().2, 2, "1.0 is back, 3.0 counts in this output");
        // The notice says that the count can be high, also once it is added to another's.
        let mut all = Notices::default();
        all.add(sum);
        assert!(text(&all).contains("at most 2 point(s) lost"), "{}", text(&all));
    }

    #[test]
    fn dissolve_ignores_blend_roundoff_but_counts_a_real_height_difference() {
        let c = Coord::new;
        let a = c(0.0, 0.0);
        let b = c(10.0, 0.0);
        let cut = c(3.0, 0.0);
        let (start, end, t) = (1.0, 0.3, 0.3);
        // Two ways to evaluate the same sloping plane's height at x=3.
        let stored = start + (end - start) * t;
        let blended = start * (1.0 - t) + end * t;
        assert_ne!(stored, blended);
        let edge = source_fixture(Geometry::Line(vec![vec![a, b]]), Some(vec![start, end]), None);
        let made = Geometry::Line(vec![vec![cut, b]]);
        for (height, count) in [(stored, 0), (stored + 0.001, 1)] {
            let vertex = source_fixture(Geometry::Point(cut), Some(vec![height]), None);
            for edge_first in [true, false] {
                let (first, next) = if edge_first { (&edge, &vertex) } else { (&vertex, &edge) };
                let mut notices = Notices::with_conflicts();
                let values = notices
                    .restore_unrounded(&made, first.features.rows().chain(next.features.rows()), std::convert::identity, "Dissolve")
                    .unwrap()
                    .unwrap();
                assert_eq!(values.z().unwrap()[0], if edge_first { blended } else { height });
                assert_eq!(notices.conflicts, Some(count));
            }
        }
    }

    #[test]
    fn crossing_edges_ignore_roundoff_but_count_a_real_difference() {
        let c = Coord::new;
        let at = c(2.0, 0.0);
        let made = Geometry::Point(at);
        // Both edges lie on z = 0.3 + 0.07x + 0.07y.
        let horizontal = source_fixture(Geometry::Line(vec![vec![c(0.0, 0.0), c(10.0, 0.0)]]), Some(vec![0.3, 1.0]), None);
        let vertical =
            |offset| source_fixture(Geometry::Line(vec![vec![c(2.0, 8.0), c(2.0, -2.0)]]), Some(vec![1.0 + offset, 0.3 + offset]), None);
        let restore = |left: &Dataset, right: &Dataset| {
            let mut notices = Notices::with_conflicts();
            let values = notices
                .restore_unrounded(&made, left.features.rows().chain(right.features.rows()), std::convert::identity, "Dissolve")
                .unwrap()
                .unwrap();
            (values.z().unwrap()[0], notices.conflicts)
        };
        let same = vertical(0.0);
        let (first, conflicts) = restore(&horizontal, &same);
        assert_ne!(first, restore(&same, &horizontal).0);
        assert_eq!(conflicts, Some(0));
        assert_eq!(restore(&horizontal, &vertical(0.001)).1, Some(1));
        let stored = |value| source_fixture(made.clone(), Some(vec![value]), None);
        assert_eq!(restore(&stored(1.0), &stored(1.0_f64.next_up())).1, Some(1));
    }

    #[test]
    fn retraced_edge_ignores_roundoff_but_distinct_stored_values_still_count() {
        let c = Coord::new;
        let (a, b, at) = (c(0.0, 0.0), c(10.0, 0.0), c(2.0, 0.0));
        let made = Geometry::Point(at);
        let check = |geometry, z, lost| {
            let source = source_fixture(geometry, Some(z), None);
            let mut notices = Notices::default();
            notices.restore_unrounded(&made, source.features.rows(), std::convert::identity, "Split").unwrap().unwrap();
            assert_eq!(notices.coincident, lost);
        };
        check(Geometry::Line(vec![vec![a, b, a]]), vec![0.3, 1.0, 0.3], 0);
        check(Geometry::Line(vec![vec![a, b, a]]), vec![0.3, 1.0, 0.30125], 1);
        check(Geometry::MultiPoint(vec![at, at]), vec![1.0, 1.0_f64.next_up()], 1);
    }

    #[test]
    fn two_output_visits_keep_their_values_despite_a_retraced_edge() {
        let c = Coord::new;
        let (a, b, at) = (c(0.0, 0.0), c(10.0, 0.0), c(2.0, 0.0));
        let (south, north) = (c(2.0, -2.0), c(2.0, 8.0));
        let source = source_fixture(Geometry::Line(vec![vec![a, b, a], vec![south, north]]), Some(vec![0.3, 1.0, 0.3, 0.5, 0.6]), None);
        let made = Geometry::Line(vec![vec![at, b], vec![at, north]]);
        let mut notices = Notices::default();
        let values = notices.restore_unrounded(&made, source.features.rows(), std::convert::identity, "Split").unwrap().unwrap();
        assert!((values.z().unwrap()[0] - 0.44).abs() < 1e-12);
        assert!((values.z().unwrap()[2] - 0.52).abs() < 1e-12);
        assert_eq!(notices.coincident, 0);
    }

    #[test]
    fn dissolve_grid_handles_clustered_points_and_very_long_edges() {
        let c = Coord::new;
        let mut cluster = (0..5_000).map(|i| c(f64::from(i) * 1e-8, 1.0)).collect::<Vec<_>>();
        cluster.extend([c(-1e9, -1e9), c(1e9, 1e9)]);
        let made = Geometry::MultiPoint(cluster);
        let grid = OutputPoints::new(&made, &std::convert::identity, 1e-10).unwrap();
        assert!(grid.reaches(c(0.0, 1.0), c(5e-8, 1.0)).unwrap());
        assert!(!grid.reaches(c(0.0, 0.99), c(5e-8, 0.99)).unwrap());
        assert!(grid.reaches(c(-1e9, 1.0), c(1e9, 1.0)).unwrap());
        assert!(!grid.reaches(c(-1e9, -0.5), c(1e9, -0.25)).unwrap());

        // A long diagonal whose box contains the cluster finds a point without walking
        // a huge number of cells. A broad empty box still checks Cancel while scanning.
        assert!(grid.reaches(c(-1e9, -0.5), c(1e9, 1.5)).unwrap());
        let control = crate::control::Control::cancelled_at_look(1);
        let _installed = crate::control::install(Some(control));
        assert!(
            matches!(grid.reaches(c(-5e8, -5e8), c(5e8, -0.5)), Err(RestoreError::Failed(error)) if error == crate::control::CANCELLED)
        );
    }

    #[test]
    fn dissolve_boundary_index_matches_full_lookup() {
        let c = Coord::new;
        let mut seed = 723_u32;
        let mut random = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            f64::from((seed >> 16) % 20)
        };
        for scene in 0..192 {
            let mut source = Dataset::new("source", rustgis_data::GeometryType::Polyline, vec![]);
            let mut output = Vec::new();
            let mut area = Extent::EMPTY;
            for i in 0..40 {
                let (x, y) = (random(), random());
                let (a, b, d) = (c(x, y), c(x + 2.0, y + 2.0), c(x + 4.0, y));
                let tree =
                    if scene % 2 == 0 { Geometry::Line(vec![vec![a, b, d, a]]) } else { Geometry::Polygon(vec![vec![vec![a, b, d, a]]]) };
                area = area.union(&tree.extent());
                let z = vec![random(), random(), random(), random()];
                let m = vec![random(), random(), f64::NAN, random()];
                source.push_next_shape(Some(rustgis_data::Shape::with_zm(tree, Zm::new(Some(z), Some(m)).unwrap()).unwrap()), vec![]);
                if i % 9 == scene % 9 {
                    let at = c(x + 1.0, if scene % 3 == 0 { (y + 1.0).next_up() } else { y + 1.0 });
                    output.push(vec![a, at, b, d, a]);
                }
            }
            let made = if scene % 2 == 0 {
                Geometry::Line(output)
            } else {
                Geometry::Polygon(output.into_iter().map(|ring| vec![ring]).collect())
            };
            let restore = |filter_edges| {
                let mut notices = Notices::with_conflicts();
                let domain = (scene % 3 != 1).then_some(area);
                let place = RestoreWindow { filter_edges, ..RestoreWindow::default() };
                let values = notices
                    .restore_with_domain(&made, source.features.rows(), (domain, place, None), std::convert::identity, "Dissolve")
                    .unwrap();
                (values, notices.losses("Dissolve").map(|loss| (loss.code, loss.text)).collect::<Vec<_>>())
            };
            assert_eq!(restore(true), restore(false), "scene {scene}");
        }
    }

    #[test]
    fn dissolve_boundary_index_uses_the_same_scratch_as_source_edges() {
        let c = Coord::new;
        let mut source = Dataset::new("source", rustgis_data::GeometryType::Polygon, vec![]);
        let boundary = vec![c(0.0, 0.0), c(10.0, 0.0), c(10.0, 10.0), c(0.0, 10.0), c(0.0, 0.0)];
        let made = Geometry::Polygon(vec![vec![boundary]]);
        let interior = vec![c(3.0, 3.0), c(4.0, 3.0), c(4.0, 4.0), c(3.0, 4.0), c(3.0, 3.0)];
        let add = |dataset: &mut Dataset, geometry: Geometry, z| {
            let zm = Zm::new(Some(vec![z; geometry.coord_count()]), None).unwrap();
            dataset.push_next_shape(Some(rustgis_data::Shape::with_zm(geometry, zm).unwrap()), vec![]);
        };
        add(&mut source, made.clone(), 7.0);
        for _ in 0..18 {
            add(&mut source, Geometry::Polygon(vec![vec![interior.clone()]]), 20.0);
        }
        let result = |scratch| {
            rustgis_data::threads::within_share(1, scratch, || {
                let mut notices = Notices::with_conflicts();
                let value = notices.restore_dissolve(&made, source.features.rows(), Some(made.extent()), 95).unwrap();
                (value, notices.oversized)
            })
        };
        let (restored, oversized) = result(4 * 1024);
        assert_eq!(restored.unwrap().z().unwrap(), [7.0; 5]);
        assert_eq!(oversized, 0);
        let (restored, oversized) = result(600);
        assert!(restored.is_none());
        assert_eq!(oversized, 1);
    }

    #[test]
    fn overlay_only_checks_coincident_values_from_the_selected_input() {
        let c = Coord::new;
        let repeated = Geometry::Line(vec![vec![c(0.0, 0.0), c(10.0, 0.0), c(0.0, 0.0)]]);
        let made = Geometry::Line(vec![vec![c(0.0, 0.0), c(10.0, 0.0)]]);
        let input = source_fixture(repeated.clone(), Some(vec![0.0, 10.0, 20.0]), None);
        let mask = source_fixture(repeated, Some(vec![100.0, 110.0, 120.0]), None);
        let mut notices = Notices::default();
        let restored = notices
            .restore_in(&made, input.features.rows().chain(mask.features.rows()), made.extent(), std::convert::identity, "Clip")
            .unwrap()
            .unwrap();
        assert_eq!(restored.z().unwrap(), [0.0, 10.0]);
        assert_eq!(notices.coincident, 1);
        let mut whole = Notices::default();
        let geometry = input.features.geometry(0).unwrap();
        let restored = whole
            .restore_in(&geometry, input.features.rows().chain(mask.features.rows()), made.extent(), std::convert::identity, "Clip")
            .unwrap()
            .unwrap();
        assert_eq!(restored.z().unwrap(), [0.0, 10.0, 20.0]);
        assert_eq!(whole.coincident, 0);
    }

    /// A line that passes a place twice gives it each value it has there, from whichever visit has
    /// one, and says which of two different ones it lost (#6369).
    #[test]
    fn an_empty_value_never_hides_a_real_one_at_the_same_place() {
        let c = Coord::new;
        let nan = f64::NAN;
        let repeated = Geometry::Line(vec![vec![c(0.0, 0.0), c(0.5, 0.2), c(0.5, 0.2), c(1.0, 0.0)]]);
        let made = Geometry::Line(vec![vec![c(0.0, 0.0), c(0.5, 0.2), c(1.0, 0.0)]]);
        for ([z1, z2], [m1, m2], [z, m], lost) in [
            ([nan, 7.0], [1.0, 1.0], [7.0, 1.0], 0),
            ([7.0, nan], [1.0, 1.0], [7.0, 1.0], 0),
            // Each from the visit that has it.
            ([nan, 7.0], [3.0, nan], [7.0, 3.0], 0),
            ([nan, 7.0], [3.0, 4.0], [7.0, 3.0], 1),
            ([nan, nan], [1.0, 1.0], [nan, 1.0], 0),
        ] {
            let source = source_fixture(repeated.clone(), Some(vec![0.0, z1, z2, 10.0]), Some(vec![0.0, m1, m2, 2.0]));
            for overlay in [false, true] {
                let mut said = Notices::default();
                let rows = source.features.rows();
                let same = std::convert::identity;
                let values = if overlay {
                    said.restore_in(&made, rows, made.extent(), same, "Clip").unwrap()
                } else {
                    said.restore_unrounded(&made, rows, same, "Dissolve").unwrap()
                };
                let values = values.unwrap();
                let bits = |v: &[f64]| v.iter().map(|v| if v.is_nan() { None } else { Some(*v) }).collect::<Vec<_>>();
                assert_eq!(bits(values.z().unwrap()), bits(&[0.0, z, 10.0]), "{z1} {z2}, overlay {overlay}");
                assert_eq!(bits(values.m().unwrap()), bits(&[0.0, m, 2.0]), "{m1} {m2}, overlay {overlay}");
                assert_eq!((said.coincident, said.interpolated, said.missing), (lost, 0, 0), "{z1} {z2} {m1} {m2}, overlay {overlay}");
            }
        }
    }

    #[test]
    fn a_rebuilt_crossing_is_quiet_only_if_both_values_survive() {
        let c = Coord::new;
        let origin = c(0.0, 0.0);
        let line = Geometry::Line(vec![vec![c(-4.0, -4.0), origin, c(4.0, 4.0), c(-4.0, 4.0), origin, c(4.0, -4.0)]]);
        let source = source_fixture(line, Some(vec![1.0, 2.0, 3.0, 49.0, 50.0, 51.0]), None);
        for (second, expected, lost) in
            [(vec![c(-2.0, 2.0), origin, c(2.0, -2.0)], 50.0, 0), (vec![c(-2.0, -2.0), origin, c(2.0, 2.0)], 2.0, 1)]
        {
            let made = Geometry::Line(vec![vec![c(-2.0, -2.0), origin, c(2.0, 2.0)], second]);
            let mut notices = Notices::default();
            let values = notices.restore_unrounded(&made, source.features.rows(), std::convert::identity, "Clip").unwrap().unwrap();
            assert_eq!(values.z().unwrap()[1], 2.0);
            assert_eq!(values.z().unwrap()[4], expected);
            assert_eq!(notices.coincident, lost);
        }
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
