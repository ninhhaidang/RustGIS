//! The heights (Z) and measures (M) of what a tool writes (#726): those of the vertices it keeps,
//! taken along with them, and those of a place between two vertices, worked out along their edge.
//! A tool leaves a value missing wherever its source gives none.
use rustgis_data::loss::{LossCode, LossMessage};
use rustgis_data::{Coord, Dataset, Geometry, RowRef, Shape, Value, Zm};
use std::collections::{BTreeSet, HashSet};
use std::ops::Range;

/// What each tool that writes features made of its input's geometry does with their heights and
/// measures ([`crate::ToolSpec::heights`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Heights {
    /// It writes its input's features, or their vertices, as they are.
    Keeps,
    /// It writes some of its input's features as they are, and others anew in x and y or without
    /// their geometry.
    KeepsUnchanged,
    /// Takes a first input value where several geometries contribute to one vertex.
    KeepsWithPrecedence,
    /// It writes places along its input's edges.
    Interpolates,
    /// It restores the values along the source paths of a cut feature.
    FollowsSource,
    /// A curved replacement keeps the endpoints of each bent line and the whole of parts left alone.
    KeepsBendEndpoints,
    /// It keeps source vertex values, interpolates along its source edges, and leaves other vertices empty.
    SingleSource,
    /// The lines reached along a network retain Z/M. Polygon output works in the horizontal plane.
    ServiceArea,
    /// It works in x and y.
    Drops,
}

impl Heights {
    /// What it does, for the tool's help.
    pub fn help(self) -> &'static str {
        match self {
            Heights::Keeps => "Keeps heights (Z) and measures (M).",
            Heights::KeepsUnchanged => {
                "Keeps the heights (Z) and measures (M) of the features it leaves unchanged; drops those of the others, with a notice."
            }
            Heights::KeepsWithPrecedence => {
                "Keeps heights (Z) and measures (M) at source vertices. Where two input rows give different values for a shared vertex, keeps the first row's value and counts the conflict."
            }
            Heights::Interpolates => "Interpolates heights (Z) and measures (M) along the edges of its input, with a notice.",
            Heights::FollowsSource => {
                "Keeps heights (Z) and measures (M) at source vertices and interpolates them along source edges. Values from a second layer require the same recorded vertical system. Interpolated or missing values are counted."
            }
            Heights::SingleSource => {
                "Keeps heights (Z) and measures (M) at source vertices and interpolates them along source edges. Interpolated or missing values are counted."
            }
            Heights::KeepsBendEndpoints => {
                "Keeps heights (Z) and measures (M) at source vertices and along source edges, including the ends of bent lines. Counts new arc vertices with no source value."
            }
            Heights::ServiceArea => {
                "Line output keeps heights (Z) and measures (M) at vertices and interpolates them along the network. Polygon output works in x and y: drops heights (Z) and measures (M), with a notice."
            }
            Heights::Drops => "Works in x and y: drops heights (Z) and measures (M), with a notice.",
        }
    }
}

/// What the tool `id` does with heights and measures; `None` for one that writes no features made
/// of its input's geometry.
pub(crate) fn of_tool(id: &str) -> Option<Heights> {
    Some(match id {
        "exportFeatures"
        | "setValuesToNull"
        | "transitAccess"
        | "joinField"
        | "calculateGeometry"
        | "polygonToLine"
        | "splitLineAtVertices"
        | "featureVerticesToPoints"
        | "near"
        | "spatialJoin"
        | "countPoints"
        | "zonalStats"
        | "getisOrdGiStar"
        | "simplify" => Heights::Keeps,
        "checkGeometry" => Heights::KeepsUnchanged,
        "bendLines" => Heights::KeepsBendEndpoints,
        "repairGeometry" | "traceNetwork" | "flowpathCharacteristics" => Heights::SingleSource,
        "serviceArea" => Heights::ServiceArea,
        "merge" => Heights::Keeps,
        "convexHull" | "unsplitLine" => Heights::KeepsWithPrecedence,
        "pointsAlongLines" => Heights::Interpolates,
        "clip"
        | "erase"
        | "intersect"
        | "identity"
        | "union"
        | "symmetricalDifference"
        | "update"
        | "split"
        | "dissolve"
        | "featureEnvelopeToPolygon"
        | "featureToPoint" => Heights::FollowsSource,
        "buffer" | "a5Grid" | "a5Aggregate" | "vectorToPmtiles" => Heights::Drops,
        _ => return None,
    })
}

/// The memory a geometry's heights and measures take beside it, once with `vertices` vertices of a
/// feature that has `zm`: none without any.
pub(crate) fn bytes(zm: Option<&Zm>, vertices: usize) -> u64 {
    zm.map_or(0, |zm| bytes_for_dimensions(usize::from(zm.z().is_some()) + usize::from(zm.m().is_some()), vertices))
}

pub(crate) fn bytes_for_dimensions(lists: usize, vertices: usize) -> u64 {
    if lists == 0 {
        return 0;
    }
    let u = |x: usize| u64::try_from(x).unwrap_or(u64::MAX);
    // The entry they and the geometry are kept in, and the values, with two allocations' overhead.
    u(size_of::<Geometry>() + size_of::<Zm>() + 32).saturating_add(u(vertices).saturating_mul(u(lists * size_of::<f64>())))
}

/// The heights and measures of the vertices a tool writes, taken from its inputs in the order it
/// writes them.
pub(crate) struct Taken {
    z: Option<Vec<f64>>,
    m: Option<Vec<f64>>,
}

impl Taken {
    /// None yet, to take the heights, the measures, or both.
    pub(crate) fn new(z: bool, m: bool) -> Taken {
        Taken { z: z.then(Vec::new), m: m.then(Vec::new) }
    }

    /// Reserve the output ordinates as well as room to combine both lists into a single Zm.
    pub(crate) fn with_vertex_capacity(z: bool, m: bool, vertices: usize) -> Result<Self, std::collections::TryReserveError> {
        let mut taken = Self::new(z, m);
        if let Some(values) = &mut taken.z {
            values.try_reserve_exact(vertices.saturating_mul(1 + usize::from(m)))?;
        }
        if let Some(values) = &mut taken.m {
            values.try_reserve_exact(vertices)?;
        }
        Ok(taken)
    }

    /// None yet, to take what `zm` has.
    pub(crate) fn like(zm: &Zm) -> Taken {
        Taken::new(zm.z().is_some(), zm.m().is_some())
    }

    /// Takes those of the vertices `at` of `zm`'s geometry, from the last to the first with
    /// `reverse`. An error for a vertex `zm` has no value for, which would put the others on the
    /// wrong vertices.
    pub(crate) fn take(&mut self, zm: Option<&Zm>, at: Range<usize>, reverse: bool, tool: &str) -> Result<(), String> {
        self.take_lists((zm.and_then(Zm::z), zm.and_then(Zm::m)), at, reverse, tool)
    }

    /// [`Taken::take`] of the heights and the measures as two lists, each where the geometry has
    /// it ([`rustgis_data::RowRef::zm_lists`]).
    pub(crate) fn take_lists(
        &mut self,
        (z, m): (Option<&[f64]>, Option<&[f64]>),
        at: Range<usize>,
        reverse: bool,
        tool: &str,
    ) -> Result<(), String> {
        for (into, from) in [(&mut self.z, z), (&mut self.m, m)] {
            let Some(into) = into else { continue };
            let from = from.and_then(|values| values.get(at.clone())).ok_or_else(|| misplaced(tool))?;
            into.try_reserve(from.len()).map_err(|e| format!("{tool}: not enough memory for heights and measures: {e}"))?;
            if reverse {
                into.extend(from.iter().rev());
            } else {
                into.extend_from_slice(from);
            }
        }
        Ok(())
    }

    /// Takes none for a vertex that no source gives any.
    pub(crate) fn take_none(&mut self, tool: &str) -> Result<(), String> {
        for into in [&mut self.z, &mut self.m].into_iter().flatten() {
            into.try_reserve(1).map_err(|e| format!("{tool}: not enough memory for heights and measures: {e}"))?;
            into.push(f64::NAN);
        }
        Ok(())
    }

    pub(crate) fn take_values(&mut self, [z, m]: [f64; 2], tool: &str) -> Result<(), String> {
        for (into, value) in [(&mut self.z, z), (&mut self.m, m)] {
            if let Some(into) = into {
                into.try_reserve(1).map_err(|e| no_memory(tool, &e))?;
                into.push(value);
            }
        }
        Ok(())
    }

    /// `geometry`, whose vertices those taken are, with them.
    pub(crate) fn shape(self, geometry: Geometry, tool: &str) -> Result<Shape, String> {
        if self.z.is_none() && self.m.is_none() {
            return Ok(Shape::flat(geometry));
        }
        let zm = self.zm(tool)?;
        with_values(geometry, zm, tool)
    }

    /// Those taken, put together with the room for both asked for first.
    pub(crate) fn zm(mut self, tool: &str) -> Result<Zm, String> {
        // `Zm::new` puts the measures after the heights, in the heights' own list.
        if let (Some(z), Some(m)) = (&mut self.z, &self.m) {
            z.try_reserve_exact(m.len()).map_err(|e| format!("{tool}: not enough memory for heights and measures: {e}"))?;
        }
        Zm::new(self.z, self.m).map_err(|e| format!("{tool}: {e}"))
    }
}

/// Those of the vertices of `zm`'s geometry at the places `at`, in that order.
pub(crate) fn picked(zm: &Zm, at: &[usize], tool: &str) -> Result<Zm, String> {
    let pick = |values: Option<&[f64]>| -> Result<Option<Vec<f64>>, String> {
        let Some(values) = values else { return Ok(None) };
        let mut picked = Vec::new();
        picked.try_reserve_exact(at.len()).map_err(|e| format!("{tool}: not enough memory for heights and measures: {e}"))?;
        for &i in at {
            picked.push(*values.get(i).ok_or_else(|| misplaced(tool))?);
        }
        Ok(Some(picked))
    };
    Taken { z: pick(zm.z())?, m: pick(zm.m())? }.zm(tool)
}

/// `geometry` with the values `zm` of its vertices, if any, for a row of the output.
pub(crate) fn shape(geometry: Geometry, zm: Option<Zm>, tool: &str) -> Result<Option<Shape>, String> {
    Ok(Some(match zm {
        Some(zm) => with_values(geometry, zm, tool)?,
        None => Shape::flat(geometry),
    }))
}

/// `geometry` with the values `zm` of its vertices, its memory asked for first.
fn with_values(geometry: Geometry, zm: Zm, tool: &str) -> Result<Shape, String> {
    Shape::try_with_zm(geometry, zm)
        .map_err(|e| format!("{tool}: not enough memory for heights and measures: {e}"))?
        .ok_or_else(|| misplaced(tool))
}

/// What a tool says rather than write heights with the wrong vertices.
pub(crate) fn misplaced(tool: &str) -> String {
    format!("{tool}: heights or measures didn't match their vertices, so stopped rather than write wrong ones (please report this)")
}

/// The values of one vertex of `zm`'s geometry, for a point there; `None` past its last.
pub(crate) fn at_vertex(zm: &Zm, vertex: usize) -> Option<Zm> {
    between(zm, [vertex, vertex], 0.0, &mut Between::default())
}

/// Whether two vertices have the same height, or both none: 0 and -0 are one height, and a missing
/// one is missing however it is written (NaN).
pub(crate) fn same(a: Option<f64>, b: Option<f64>) -> bool {
    a.filter(|v| !v.is_nan()) == b.filter(|v| !v.is_nan())
}

/// A row's copy, with `attrs`, at the end of `out`: its geometry with its heights and measures. An
/// error when the memory for it runs out.
pub(crate) fn push_copy(out: &mut Dataset, row: RowRef<'_>, attrs: Vec<Value>, tool: &str) -> Result<(), String> {
    row.try_shape().and_then(|shape| out.try_push_next_shape(shape, attrs)).map_err(|e| no_memory(tool, &e))
}

/// What a tool says when the memory for its output runs out.
pub(crate) fn no_memory(tool: &str, e: &std::collections::TryReserveError) -> String {
    format!("{tool}: not enough memory for the output's features: {e}")
}

/// What [`between`] gave places between two vertices.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Between {
    /// Places given a height or measure worked out between two that differ.
    pub interpolated: usize,
    /// Places left without one between a vertex that has it and one that doesn't. (At a vertex
    /// without one, or between two, there was none to lose.)
    pub missing: usize,
}

impl Between {
    /// What a tool says of the points it placed between vertices, both counts in one notice;
    /// `None` when each has its line's own height and measure.
    pub(crate) fn loss(&self, tool: &str) -> Option<LossMessage> {
        let worked_out = "point(s) between two vertices have a Z or M value (height or measure) interpolated between theirs";
        let none = "point(s) have no Z or M value (height or measure), as a vertex beside them has none";
        let text = match (self.interpolated, self.missing) {
            (0, 0) => return None,
            (n, 0) => format!("{tool}: {n} {worked_out}"),
            (0, n) => format!("{tool}: {n} {none}"),
            (n, without) => format!("{tool}: {n} {worked_out}; {without} {none}"),
        };
        Some(LossMessage { code: LossCode::ApproximatedZm, text })
    }
}

/// A row's heights and measures as two lists, read in place.
pub(crate) type Lists<'a> = (Option<&'a [f64]>, Option<&'a [f64]>);

/// The heights and measures of the rows a pass over their segments reads, a row at a time: finding
/// them looks through every one ([`rustgis_data::RowRef::zm_lists`]). Counts the places a row's
/// line repeats, with a value that differs, of which the pass read some values and not others.
pub(crate) struct RowValues<'a> {
    ds: &'a Dataset,
    row: Option<usize>,
    lists: Lists<'a>,
    /// The runs of the row's vertices at one place whose values differ, in order.
    repeated: Vec<Range<usize>>,
    /// The vertices of those runs whose height was read, and those whose measure was.
    read: [BTreeSet<usize>; 2],
    lost: usize,
}

impl<'a> RowValues<'a> {
    pub(crate) fn new(ds: &'a Dataset) -> Self {
        Self { ds, row: None, lists: (None, None), repeated: Vec::new(), read: Default::default(), lost: 0 }
    }

    /// The lists of `row`, from the last call when it was for the same row.
    pub(crate) fn of(&mut self, row: usize, tool: &str) -> Result<Lists<'a>, String> {
        if self.row == Some(row) {
            return Ok(self.lists);
        }
        self.finish();
        self.repeated.clear();
        self.row = None;
        let Some(f) = self.ds.features.row(row) else { return Ok((None, None)) };
        self.lists = f.zm_lists();
        let (z, m) = self.lists;
        if z.is_some() || m.is_some() {
            let differ = |list: Option<&[f64]>, run: &Range<usize>| {
                let values = list.and_then(|l| l.get(run.clone())).unwrap_or_default();
                // An empty value differs from a real one, which may be the one not read.
                let real = values.iter().find(|v| v.is_finite());
                real.is_some_and(|real| values.iter().any(|v| v != real))
            };
            let repeated = &mut self.repeated;
            let mut start = 0usize;
            f.try_for_each_part(|part| {
                for run in part.chunk_by(|a, b| a == b) {
                    crate::control::check()?;
                    let at = start..start.saturating_add(run.len());
                    start = at.end;
                    if run.len() > 1 && (differ(z, &at) || differ(m, &at)) {
                        repeated.try_reserve(1).map_err(|e| no_memory(tool, &e))?;
                        repeated.push(at);
                    }
                }
                Ok::<_, String>(())
            })?;
        }
        self.row = Some(row);
        Ok(self.lists)
    }

    /// The run with differing values that `vertex` is in.
    fn run(&self, vertex: usize) -> Option<Range<usize>> {
        let after = self.repeated.partition_point(|run| run.start <= vertex);
        after.checked_sub(1).and_then(|i| self.repeated.get(i)).filter(|run| run.contains(&vertex)).cloned()
    }

    /// The height and the measure `t` of the way between two of the row's vertices, `None` where the
    /// row hasn't those vertices. A vertex without a value takes the nearest one its repeats have.
    pub(crate) fn between(&mut self, ends: [usize; 2], t: f64, said: &mut Between) -> Option<[f64; 2]> {
        let mut at = [ends; 2];
        for (run, end) in ends.map(|vertex| self.run(vertex)).into_iter().zip(0..) {
            let Some(run) = run else { continue };
            for ((list, pair), read) in [self.lists.0, self.lists.1].into_iter().zip(&mut at).zip(&mut self.read) {
                let (Some(list), Some(vertex)) = (list, pair.get_mut(end)) else { continue };
                let real = |v: &usize| list.get(*v).is_some_and(|v| v.is_finite());
                if !real(vertex) {
                    *vertex = run.clone().filter(real).min_by_key(|v| v.abs_diff(*vertex)).unwrap_or(*vertex);
                }
                if (end == 0 && t <= 0.0) || (end == 1 && t >= 1.0) {
                    read.insert(*vertex);
                }
            }
        }
        between_lists(self.lists, at, t, said)
    }

    /// Says that the values of `vertex` were copied as they are.
    pub(crate) fn copied(&mut self, vertex: usize) {
        if self.run(vertex).is_some() {
            for read in &mut self.read {
                read.insert(vertex);
            }
        }
    }

    /// Ends what was read of the row: a pass that reads it again starts anew.
    pub(crate) fn finish(&mut self) {
        if self.read.iter().all(BTreeSet::is_empty) {
            return;
        }
        let (z, m) = self.lists;
        for run in &self.repeated {
            let lost = [z, m].into_iter().zip(&self.read).any(|(list, read)| {
                let Some(list) = list.filter(|_| read.range(run.clone()).next().is_some()) else { return false };
                // Adding 0 makes both zeros one.
                let kept: HashSet<u64> = read.range(run.clone()).filter_map(|&v| list.get(v)).map(|v| (v + 0.0).to_bits()).collect();
                list.get(run.clone()).into_iter().flatten().any(|v| v.is_finite() && !kept.contains(&(v + 0.0).to_bits()))
            });
            self.lost += usize::from(lost);
        }
        self.read.iter_mut().for_each(BTreeSet::clear);
    }

    /// The places that lost a value, over every row read.
    pub(crate) fn lost(mut self) -> usize {
        self.finish();
        self.lost
    }
}

/// The part of a tool's notice for the places [`RowValues`] counted.
pub(crate) fn repeats_text(lost: usize) -> Option<String> {
    (lost > 0).then(|| format!("{lost} point(s) lost a height or measure where coincident source values disagreed"))
}

/// The height and measure `t` of the way (0 to 1) from the first to the second of two vertices of
/// `zm`'s geometry: at an end that vertex's, between two that are the same theirs, and between two
/// that differ the value as far along, or none (NaN) when an end has none. `None` when the geometry
/// has no such vertex.
pub(crate) fn between(zm: &Zm, ends: [usize; 2], t: f64, said: &mut Between) -> Option<Zm> {
    let [z, m] = between_lists((zm.z(), zm.m()), [ends; 2], t, said)?;
    Zm::new(zm.z().map(|_| vec![z]), zm.m().map(|_| vec![m])).ok()
}

/// The two dimensions `t` of the way along a source edge, of the heights and the measures as two
/// lists, each where the geometry has it ([`rustgis_data::RowRef::zm_lists`]) and between its own two
/// vertices.
fn between_lists((z, m): Lists<'_>, [z_ends, m_ends]: [[usize; 2]; 2], t: f64, said: &mut Between) -> Option<[f64; 2]> {
    let (mut interpolated, mut missing) = (false, false);
    let mut value = |values: Option<&[f64]>, ends: [usize; 2]| -> Option<f64> {
        let Some(values) = values else { return Some(f64::NAN) };
        let (a, b) = (*values.get(ends[0])?, *values.get(ends[1])?);
        Some(if t <= 0.0 || same(Some(a), Some(b)) {
            a
        } else if t >= 1.0 {
            b
        } else {
            let v = a * (1.0 - t) + b * t;
            interpolated |= v.is_finite();
            missing |= v.is_nan();
            v
        })
    };
    let values = [value(z, z_ends)?, value(m, m_ends)?];
    said.interpolated += usize::from(interpolated);
    said.missing += usize::from(missing);
    Some(values)
}

/// How `made` is a feature's own geometry.
pub(crate) enum Whole {
    Same,
    /// Source vertex positions, in the order in which the output kept them.
    Vertices(Vec<usize>),
}

/// Whether `made` is `own` whole: the same vertices, or a polygon's with a ring closed or wound the
/// other way.
pub(crate) fn whole(own: &Geometry, made: &Geometry) -> Option<Whole> {
    if own == made {
        return Some(Whole::Same);
    }
    let (Geometry::Polygon(own), Geometry::Polygon(made)) = (own, made) else { return None };
    if own.len() != made.len() || own.iter().zip(made).any(|(a, b)| a.len() != b.len()) {
        return None;
    }
    let (mut at, mut start) = (Vec::new(), 0usize);
    for (own, made) in own.iter().flatten().zip(made.iter().flatten()) {
        let closed = usize::from(made.len() == own.len() + 1);
        if made.len() != own.len() + closed {
            return None;
        }
        // Its vertices in order, then its first again where it was left open.
        let place = |i: usize| if i < own.len() { i } else { 0 };
        let is = |i: usize, c: &Coord| own.get(place(i)) == Some(c);
        if made.iter().enumerate().all(|(i, c)| is(i, c)) {
            at.extend((0..made.len()).map(|i| start + place(i)));
        } else if made.iter().rev().enumerate().all(|(i, c)| is(i, c)) {
            at.extend((0..made.len()).rev().map(|i| start + place(i)));
        } else {
            return None;
        }
        start += own.len();
    }
    Some(Whole::Vertices(at))
}

/// The overlay point filters keep points in source order. Use that order even when two of the
/// surviving points have the same coordinates and different values.
pub(crate) fn retained_vertices(own: &Geometry, made: &Geometry, tool: &str) -> Result<Option<Whole>, String> {
    if let Some(kept) = whole(own, made) {
        return Ok(Some(kept));
    }
    let Geometry::MultiPoint(own) = own else { return Ok(None) };
    let wanted: &[Coord] = match made {
        Geometry::Point(point) => std::slice::from_ref(point),
        Geometry::MultiPoint(points) => points,
        _ => return Ok(None),
    };
    if wanted.is_empty() || wanted.len() >= own.len() {
        return Ok(None);
    }
    let mut positions = Vec::new();
    positions.try_reserve_exact(wanted.len()).map_err(|e| no_memory(tool, &e))?;
    for (i, point) in own.iter().enumerate() {
        if i.is_multiple_of(4096) {
            crate::control::check()?;
        }
        if wanted.get(positions.len()) == Some(point) {
            positions.push(i);
            if positions.len() == wanted.len() {
                return Ok(Some(Whole::Vertices(positions)));
            }
        }
    }
    Ok(None)
}

/// `n` features whose heights and measures a tool dropped, and why, as a `dropped.zm` loss; `None`
/// for none.
pub(crate) fn dropped(tool: &str, n: usize, why: &str) -> Option<LossMessage> {
    (n > 0).then(|| LossMessage {
        code: LossCode::DroppedZm,
        text: format!("{tool}: {n} feature(s) had Z or M values (heights or measures), which were dropped: {why}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_between_two_vertices_has_their_values_weighted_or_none() {
        let zm = Zm::new(Some(vec![10.0, 20.0, f64::NAN, 5.0, 5.0]), Some(vec![0.0, 0.0, 1.0, f64::MAX, -f64::MAX])).unwrap();
        let mut said = Between::default();
        let mut at = |ends, t| {
            let made = between(&zm, ends, t, &mut said).unwrap();
            (made.z().unwrap()[0], made.m().unwrap()[0])
        };
        assert_eq!(at([0, 1], 0.25), (12.5, 0.0));
        // At an end, that end's own, whatever the other has.
        assert_eq!(at([1, 2], 0.0), (20.0, 0.0));
        assert_eq!(at([0, 1], 1.0), (20.0, 0.0));
        // An end without a height: none between, never 0; the measure is still known.
        let (z, m) = at([1, 2], 0.5);
        assert!(z.is_nan() && m == 0.5);
        // Far apart: no overflow.
        assert_eq!(at([3, 4], 0.5), (5.0, 0.0));
        assert_eq!(said, Between { interpolated: 3, missing: 1 });
        // No such vertex.
        assert_eq!(between(&zm, [4, 5], 0.5, &mut said), None);
        assert_eq!(at_vertex(&zm, 5), None);
        assert!(same(Some(0.0), Some(-0.0)) && same(Some(f64::NAN), Some(-f64::NAN)) && !same(Some(0.0), Some(f64::NAN)));
        // Between two without a height there is none to lose, however each writes that it has none.
        let none = Zm::new(Some(vec![f64::NAN, -f64::NAN]), None).unwrap();
        let mut said = Between::default();
        assert!(between(&none, [0, 1], 0.5, &mut said).unwrap().z().unwrap()[0].is_nan());
        assert_eq!(said, Between::default());
    }

    #[test]
    fn values_taken_past_a_geometry_are_an_error_not_shifted() {
        let zm = Zm::new(Some(vec![1.0, 2.0, 3.0]), None).unwrap();
        let mut taken = Taken::like(&zm);
        taken.take(Some(&zm), 1..3, true, "Tool").unwrap();
        assert_eq!(taken.z, Some(vec![3.0, 2.0]));
        assert!(taken.take(Some(&zm), 2..4, false, "Tool").unwrap_err().contains("please report"));
        assert!(taken.take(None, 0..1, false, "Tool").is_err());
        // One value short of the geometry's vertices.
        let c = Coord::new;
        let line = Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 0.0), c(2.0, 0.0)]]);
        assert!(taken.shape(line, "Tool").unwrap_err().contains("please report"));
    }

    #[test]
    fn a_polygon_closed_or_wound_the_other_way_is_still_whole() {
        let c = Coord::new;
        let open = vec![c(0.0, 0.0), c(4.0, 0.0), c(4.0, 4.0)];
        let hole = vec![c(1.0, 0.5), c(2.0, 0.5), c(2.0, 1.0), c(1.0, 0.5)];
        let own = Geometry::Polygon(vec![vec![open.clone(), hole.clone()]]);
        let closed: Vec<Coord> = open.iter().chain(open.first()).copied().collect();
        let turned: Vec<Coord> = hole.iter().rev().copied().collect();
        let made = Geometry::Polygon(vec![vec![closed.clone(), turned.clone()]]);
        let Some(Whole::Vertices(at)) = whole(&own, &made) else { panic!("whole") };
        assert_eq!(at, [0, 1, 2, 0, 6, 5, 4, 3]);
        assert!(matches!(whole(&own, &own), Some(Whole::Same)));
        // A vertex moved, one more, or a ring less is not the feature whole.
        let mut moved = closed.clone();
        moved[1].x = 3.0;
        let mut more = closed.clone();
        more.insert(1, c(2.0, 0.0));
        for rings in [vec![moved, turned.clone()], vec![more, turned], vec![closed]] {
            assert!(whole(&own, &Geometry::Polygon(vec![rings])).is_none());
        }
    }
}
