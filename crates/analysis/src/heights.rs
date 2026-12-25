//! The heights (Z) and measures (M) of what a tool writes (#726): those of the vertices it keeps,
//! taken along with them, and those of a place between two vertices, worked out along their edge.
//! No tool makes one up: a result has heights only where every feature it is made of had them.
use rustgis_data::loss::{LossCode, LossMessage};
use rustgis_data::{Geometry, Shape, Zm};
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
    /// Every one of its inputs having them, it keeps them; otherwise it drops them.
    KeepsIfAllHave,
    /// It joins its input's features: with them where all those joined had them, otherwise it
    /// drops them.
    KeepsIfJoinedHave,
    /// It writes places along its input's edges.
    Interpolates,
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
            Heights::KeepsIfAllHave => "Keeps heights (Z) and measures (M) when every input has them; otherwise drops them, with a notice.",
            Heights::KeepsIfJoinedHave => {
                "Keeps heights (Z) and measures (M) where every line joined has them; otherwise drops those of the lines joined, with a notice. Where the ends joined have different ones, keeps the first line's, with a notice."
            }
            Heights::Interpolates => "Interpolates heights (Z) and measures (M) along the edges of its input, with a notice.",
            Heights::Drops => "Works in x and y: drops heights (Z) and measures (M), with a notice.",
        }
    }
}

/// What the tool `id` does with heights and measures; `None` for one that writes no features made
/// of its input's geometry.
pub(crate) fn of_tool(id: &str) -> Option<Heights> {
    Some(match id {
        "exportFeatures"
        | "joinField"
        | "calculateGeometry"
        | "polygonToLine"
        | "splitLineAtVertices"
        | "featureVerticesToPoints"
        | "near"
        | "spatialJoin"
        | "countPoints"
        | "zonalStats"
        | "getisOrdGiStar" => Heights::Keeps,
        "checkGeometry" | "repairGeometry" => Heights::KeepsUnchanged,
        "merge" => Heights::KeepsIfAllHave,
        "unsplitLine" => Heights::KeepsIfJoinedHave,
        "pointsAlongLines" => Heights::Interpolates,
        "featureEnvelopeToPolygon"
        | "buffer"
        | "clip"
        | "erase"
        | "intersect"
        | "identity"
        | "union"
        | "symmetricalDifference"
        | "update"
        | "split"
        | "dissolve"
        | "traceNetwork"
        | "serviceArea"
        | "convexHull"
        | "featureToPoint"
        | "simplify"
        | "a5Grid"
        | "a5Aggregate"
        | "flowpathCharacteristics" => Heights::Drops,
        _ => return None,
    })
}

/// The memory a geometry's heights and measures take beside it, once with `vertices` vertices of a
/// feature that has `zm`: none without any.
pub(crate) fn bytes(zm: Option<&Zm>, vertices: usize) -> u64 {
    let Some(zm) = zm else { return 0 };
    let u = |x: usize| u64::try_from(x).unwrap_or(u64::MAX);
    let lists = usize::from(zm.z().is_some()) + usize::from(zm.m().is_some());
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

    /// None yet, to take what `zm` has.
    pub(crate) fn like(zm: &Zm) -> Taken {
        Taken::new(zm.z().is_some(), zm.m().is_some())
    }

    /// Takes those of the vertices `at` of `zm`'s geometry, from the last to the first with
    /// `reverse`. An error for a vertex `zm` has no value for, which would put the others on the
    /// wrong vertices.
    pub(crate) fn take(&mut self, zm: Option<&Zm>, at: Range<usize>, reverse: bool, tool: &str) -> Result<(), String> {
        for (into, from) in [(&mut self.z, zm.and_then(Zm::z)), (&mut self.m, zm.and_then(Zm::m))] {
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

    /// `geometry`, whose vertices those taken are, with them.
    pub(crate) fn shape(mut self, geometry: Geometry, tool: &str) -> Result<Shape, String> {
        if self.z.is_none() && self.m.is_none() {
            return Ok(Shape::flat(geometry));
        }
        // `Zm::new` puts the measures after the heights, in the heights' own list.
        if let (Some(z), Some(m)) = (&mut self.z, &self.m) {
            z.try_reserve_exact(m.len()).map_err(|e| format!("{tool}: not enough memory for heights and measures: {e}"))?;
        }
        with_values(geometry, Zm::new(self.z, self.m).map_err(|e| format!("{tool}: {e}"))?, tool)
    }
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

/// The height and measure `t` of the way (0 to 1) from the first to the second of two vertices of
/// `zm`'s geometry: at an end that vertex's, between two that are the same theirs, and between two
/// that differ the value as far along, or none (NaN) when an end has none. `None` when the geometry
/// has no such vertex.
pub(crate) fn between(zm: &Zm, ends: [usize; 2], t: f64, said: &mut Between) -> Option<Zm> {
    let (mut interpolated, mut missing) = (false, false);
    let mut value = |values: Option<&[f64]>| -> Option<Option<Vec<f64>>> {
        let Some(values) = values else { return Some(None) };
        let (a, b) = (*values.get(ends[0])?, *values.get(ends[1])?);
        let same = a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan());
        Some(Some(vec![if t <= 0.0 || same {
            a
        } else if t >= 1.0 {
            b
        } else {
            // Each end weighted, so two far apart never overflow between them.
            let v = a * (1.0 - t) + b * t;
            interpolated |= v.is_finite();
            missing |= v.is_nan();
            v
        }]))
    };
    let (z, m) = (value(zm.z())?, value(zm.m())?);
    let made = Zm::new(z, m).ok()?;
    said.interpolated += usize::from(interpolated);
    said.missing += usize::from(missing);
    Some(made)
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
        let c = rustgis_data::Coord::new;
        let line = Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 0.0), c(2.0, 0.0)]]);
        assert!(taken.shape(line, "Tool").unwrap_err().contains("please report"));
    }
}
