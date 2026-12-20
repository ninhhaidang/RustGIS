//! What Check Geometry found, feature by feature, for the session to keep beside the layer it
//! checked (Needs attention). Only the flagged features are kept, each as its id, its row, its
//! geometry's fingerprint and its problems: 32 bytes, whatever the feature's size. Their detail is
//! made again when asked for ([`describe`]), not kept.

use crate::validity::{self, Code};
use rustgis_data::{Geometry, subject::Fingerprint};

/// A feature's problems, as a set of [`Code`]s.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Problems(u16);

// One bit for each code.
const _: () = assert!(Code::ALL.len() <= u16::BITS as usize);

/// Each kind of problem: its stable id (data, never translated) and its plain words, in the order
/// a feature's problems are listed.
pub const PROBLEMS: [(&str, &str); Code::ALL.len()] = {
    let mut all = [("", ""); Code::ALL.len()];
    let mut i = 0;
    while i < Code::ALL.len() {
        all[i] = (Code::ALL[i].as_str(), words(Code::ALL[i]));
        i += 1;
    }
    all
};

/// What a code means, in a few plain words.
const fn words(code: Code) -> &'static str {
    match code {
        Code::NullGeometry => "No geometry",
        Code::NonFiniteCoordinate => "Coordinates that aren't numbers",
        Code::TooFewPoints => "Too few points",
        Code::RingNotClosed => "A ring isn't closed",
        Code::RepeatedVertex => "Repeated vertices",
        Code::SelfIntersection => "A ring crosses or touches itself",
        Code::HoleOutsideShell => "A hole outside its polygon",
        Code::RingsIntersect => "Rings overlap",
        Code::DisconnectedInterior => "The inside is split in pieces",
        Code::PartsOverlap => "Parts overlap",
        Code::TooComplex => "Too complex to check fully",
    }
}

impl Problems {
    pub(crate) fn of(codes: &[Code]) -> Self {
        Self(codes.iter().filter_map(|code| Code::ALL.iter().position(|c| c == code)).fold(0, |bits, i| bits | (1 << i)))
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub(crate) fn contains(self, code: Code) -> bool {
        Code::ALL.iter().position(|c| *c == code).is_some_and(|i| self.0 & (1 << i) != 0)
    }

    /// The positions in [`PROBLEMS`] of its problems, in order.
    pub fn indices(self) -> impl Iterator<Item = usize> {
        (0..PROBLEMS.len()).filter(move |i| self.0 & (1 << i) != 0)
    }

    /// Its problems' ids, in order (`self_intersection`).
    pub fn ids(self) -> impl Iterator<Item = &'static str> {
        self.indices().filter_map(|i| PROBLEMS.get(i)).map(|(id, _)| *id)
    }

    /// Its problems in plain words, in order.
    pub fn words(self) -> impl Iterator<Item = &'static str> {
        self.indices().filter_map(|i| PROBLEMS.get(i)).map(|(_, words)| *words)
    }
}

/// One feature a check flagged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flagged {
    /// Its geometry as the check read it ([`Fingerprint::of_geometry`]).
    pub fingerprint: Fingerprint,
    /// The feature's id: rows move as features are added and deleted, its id doesn't, and a layer
    /// read in place from its file holds only the rows in view.
    pub id: u64,
    /// Its row in what the check read, where a look for it starts: still its row while the layer
    /// holds the same rows. `u32::MAX` past that.
    pub row: u32,
    pub problems: Problems,
}

/// What one run of Check Geometry found in its input.
#[derive(Clone, Debug)]
pub struct GeometryFindings {
    /// The input layer, as the run was given it.
    pub input: String,
    /// How many features it checked, of how many the input has: fewer when it ran on a selection
    /// or a definition query kept only some.
    pub checked: usize,
    pub of: usize,
    /// The features with problems, in the order they were checked. After a later partial check
    /// was folded in, its features come first and those kept of the earlier result follow.
    pub flagged: Vec<Flagged>,
    /// The rows it checked, sorted, when it checked only some (`checked < of`): what a later
    /// partial check of the same layer leaves of this one is what it didn't cover, while the two
    /// read the same rows (feature ids needn't be unique, so rows, not ids). `None` when it
    /// checked them all.
    pub covered: Option<Vec<u64>>,
    /// The run was told to read every feature its input's definition query keeps, whatever is
    /// selected (`selectedOnly: false`).
    pub ignored_selection: bool,
    /// The layer it ran on, as it was then: set by whoever gave the run its inputs.
    pub layer: Option<LayerStamp>,
}

/// A layer as a check read it, so a later look can tell whether it is the same layer and holds the
/// same geometry. Process-local, never saved.
#[derive(Clone, Debug)]
pub struct LayerStamp {
    /// The layer's live identity (`Layer::instance_id`), not its reusable id.
    pub instance: u64,
    /// Its contents' identity (`Layer::replacement_revision`).
    pub replacement: u64,
    /// The identity of the geometry it held (`Features::geometry_key`), for a layer held whole;
    /// `None` for one read in place from its file, whose rows follow the view.
    pub geometry: Option<std::sync::Weak<()>>,
    /// Which features a check that read only some of them read.
    pub scope: Scope,
}

/// Which of a layer's features a partial check read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// The selected ones.
    Selection,
    /// Those its definition query keeps.
    Query,
    /// Some by one and some by the other, over several checks.
    Several,
}

impl GeometryFindings {
    /// The memory it holds, for measuring: the list at its capacity and the struct.
    pub fn held_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.input.capacity()
            + self.flagged.capacity() * std::mem::size_of::<Flagged>()
            + self.covered.as_ref().map_or(0, |rows| rows.capacity() * std::mem::size_of::<u64>())
    }
}

/// The most work ([`describing_cost`]: vertices, and one for each ring and part) a flagged feature
/// may cost for [`describe`] to be asked of it when it is listed. Listing runs on the window's thread, and describing checks the geometry again: a ring
/// of 2,000 vertices that crosses itself took 0.8 ms (a page of 20, 16 ms: a whole frame), so the
/// cap is 500, a page of them a few milliseconds. Most parcels and blocks are far below it. Larger
/// features (a coastline, a county boundary, up to 50 million units of work each) are listed with
/// their problems' names from the codes kept instead.
pub const DESCRIBED_VERTICES: usize = 500;

/// The most work ([`describing_cost`]) one request describes over all the features it lists
/// ([`describe`]): a request may list up to 500 features, and each described one is checked again
/// on the window's thread. Past it, a feature is listed with its problems' names, as a large one is.
pub const DESCRIBED_PER_PAGE: usize = 25_000;

/// What describing a geometry costs, for [`DESCRIBED_VERTICES`] and [`DESCRIBED_PER_PAGE`]: its
/// vertices, and one for each ring and part, so a polygon of many empty holes isn't free.
pub fn describing_cost(geometry: &Geometry) -> usize {
    let structure = match geometry {
        Geometry::Point(_) => 0,
        Geometry::MultiPoint(points) => points.len(),
        Geometry::Line(parts) => parts.len(),
        Geometry::Polygon(polys) => polys.iter().fold(polys.len(), |n, rings| n.saturating_add(rings.len())),
    };
    geometry.coord_count().saturating_add(structure)
}

/// Whether a listed feature's problems are described ([`describe`]): not one too complex to
/// check fully, which costs the check's whole work limit by definition, nor one costing more than
/// [`DESCRIBED_VERTICES`] ([`describing_cost`]).
pub fn describable(geometry: Option<&Geometry>, problems: Problems) -> bool {
    !problems.contains(Code::TooComplex) && geometry.is_none_or(|g| describing_cost(g) <= DESCRIBED_VERTICES)
}

/// What is wrong with a geometry, described as Check Geometry's `detail` field says it: made again
/// for a feature when asked, rather than kept for every one. It checks the geometry again: see
/// [`describable`] for when it may be asked on the window's thread.
pub fn describe(geometry: Option<&Geometry>) -> String {
    let checked = validity::check(geometry, validity::MAX_WORK);
    crate::tools::check_geometry_details(&checked.problems).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn problems_keep_their_codes_in_order() {
        let problems = Problems::of(&[Code::TooComplex, Code::SelfIntersection]);
        assert_eq!(problems.ids().collect::<Vec<_>>(), ["self_intersection", "too_complex"]);
        assert_eq!(problems.words().collect::<Vec<_>>(), ["A ring crosses or touches itself", "Too complex to check fully"]);
        assert!(Problems::of(&[]).is_empty());
        for (code, (id, words)) in Code::ALL.iter().zip(PROBLEMS) {
            assert_eq!(code.as_str(), id);
            assert!(!words.is_empty());
        }
        assert_eq!(std::mem::size_of::<Flagged>(), 32);
    }
}
