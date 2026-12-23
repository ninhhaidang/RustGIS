//! What a legend writes for a class (#5196): a title in place of its label.

use super::*;
use rustgis_map::layout::ClassDetail;

/// What a legend gives a class's row of its own: a patch (#3735), and its title, with the code and
/// text a file may have given it.
#[derive(Clone, Copy, Default)]
pub(in crate::layout) struct Own<'a> {
    pub(in crate::layout) patch: Option<LegendPatch>,
    pub(in crate::layout) detail: Option<&'a ClassDetail>,
    /// Whether this class also has a `classLabels` text left out because its title took its place.
    pub(in crate::layout) eclipsed_label: bool,
}

impl Own<'_> {
    /// Whether its label is a title, bold unless the legend's labels say otherwise.
    pub(super) fn titled(&self) -> bool {
        self.detail.is_some_and(|d| !d.title.is_empty())
    }
}

/// What of a class's details wasn't drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Unwritten {
    /// Its code or text, which a file gave it.
    Texts,
    /// All of it: a size drawn nested with others.
    Nested,
    /// Its `classLabels` text, left out because it also has a title.
    Label,
}

/// How many classes of a legend had each [`Unwritten`], said once for the legend.
#[derive(Default)]
pub(in crate::layout) struct Undrawn([usize; 3]);

impl Undrawn {
    pub(super) fn count(&mut self, how: impl IntoIterator<Item = Unwritten>) {
        let [texts, nested, labels] = &mut self.0;
        for how in how {
            *match how {
                Unwritten::Texts => &mut *texts,
                Unwritten::Nested => &mut *nested,
                Unwritten::Label => &mut *labels,
            } += 1;
        }
    }

    pub(super) fn say(self) {
        let [texts, nested, labels] = self.0;
        if texts + nested + labels > 0 {
            crate::approximations::legend_details_left_out(texts, nested, labels);
        }
    }
}
