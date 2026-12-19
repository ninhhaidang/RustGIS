//! What a placement did with each name (#4883): the labels it placed (and which a callout or repel
//! moved) and those it left out, kept on the thread drawing while a census is open, for the label
//! report. Nothing is kept, and no placement changes, when none is open.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use rustgis_map::LabelKey;

use crate::PlacedLabel;

/// A label placed: its key, whether a callout or repel moved it off its feature, the middle of its
/// text in the frame's points, and its text.
#[derive(Clone, Debug, PartialEq)]
pub struct CensusPlaced {
    pub key: LabelKey,
    pub moved: bool,
    pub x: f32,
    pub y: f32,
    pub text: String,
}

/// A label left out: for want of room, past the labels a placement reads, or under a frame's grid
/// labels. Its text as built, on one line.
#[derive(Clone, Debug, PartialEq)]
pub struct CensusLeftOut {
    pub key: LabelKey,
    pub text: String,
}

/// What the last placement drawn while a census was open did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LabelCensus {
    pub placed: Vec<CensusPlaced>,
    pub left_out: Vec<CensusLeftOut>,
    /// Distinct characters with no glyph in the label's font or fallbacks, stored sparsely only
    /// for placed labels that actually lost glyphs so clean maps pay zero per-label overhead (#4992).
    pub missing_by_placed: HashMap<LabelKey, Box<[char]>>,
}

thread_local! {
    /// While [`label_census`] runs on this thread.
    static OPEN: RefCell<Option<LabelCensus>> = const { RefCell::new(None) };
}

/// Closes the census [`label_census`] opened when dropped, even by a panic.
struct Closing(bool);

impl Drop for Closing {
    fn drop(&mut self) {
        if self.0 {
            OPEN.set(None);
        }
    }
}

/// `f`, and what the last placement it drew on this thread did with each name of a layer: a frame
/// drawn twice is counted once. A call inside another gives nothing and leaves it to the outer one.
/// Names of no layer (a tile style's, graphics text, the graticule's) are not counted.
pub fn label_census<T>(f: impl FnOnce() -> T) -> (T, LabelCensus) {
    let opened = OPEN.with_borrow_mut(|o| {
        let none = o.is_none();
        if none {
            *o = Some(LabelCensus::default());
        }
        none
    });
    let _closing = Closing(opened);
    let out = f();
    let census = if opened { OPEN.with_borrow_mut(Option::take).unwrap_or_default() } else { LabelCensus::default() };
    (out, census)
}

/// Whether a census is open on this thread.
pub(crate) fn active() -> bool {
    OPEN.with_borrow(Option::is_some)
}

/// The middle of a label's text: of its two middle characters when curved along a line.
fn middle(l: &PlacedLabel) -> (f32, f32) {
    let n = l.glyphs.len();
    match (l.glyphs.get(n.saturating_sub(1) / 2), l.glyphs.get(n / 2)) {
        (Some(a), Some(b)) => (l.x + (a.dx + b.dx) / 2.0, l.y + (a.dy + b.dy) / 2.0),
        _ => (l.center_x(), l.y),
    }
}

fn one_line(text: &str) -> String {
    text.split('\n').map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Records a placement, replacing what an earlier one in this census recorded: its `placed` labels
/// (the first `fixed` of `labels` are graphics text) with the key and whether it was moved, those
/// it `left_out` and those `unreached` that no placement was made for.
pub(crate) fn record(
    labels: &[PlacedLabel],
    fixed: usize,
    placed: impl Iterator<Item = (LabelKey, bool)>,
    left_out: impl Iterator<Item = (LabelKey, String)>,
    unreached: Vec<(LabelKey, String)>,
) {
    OPEN.with_borrow_mut(|open| {
        let Some(census) = open else { return };
        census.missing_by_placed.clear();
        census.placed = labels
            .iter()
            .skip(fixed)
            .zip(placed)
            .filter(|(l, (key, _))| key.0 != u32::MAX && !l.text.is_empty())
            .map(|(l, (key, moved))| {
                let (x, y) = middle(l);
                let missing = crate::text::missing_glyphs_for_label(l);
                if !missing.is_empty() {
                    census.missing_by_placed.insert(key, missing.into_boxed_slice());
                }
                CensusPlaced { key, moved, x, y, text: one_line(&l.text) }
            })
            .collect();
        census.left_out = left_out
            .chain(unreached)
            .filter(|(key, text)| key.0 != u32::MAX && !text.is_empty())
            .map(|(key, text)| CensusLeftOut { key, text: one_line(&text) })
            .collect();
    });
}

/// Placed labels a frame's grid labels cover are taken out of the picture: they move from placed
/// to left out in one pass.
pub(crate) fn cover_all(keys: impl IntoIterator<Item = LabelKey>) {
    OPEN.with_borrow_mut(|open| {
        let Some(census) = open else { return };
        let gone: HashSet<LabelKey> = keys.into_iter().collect();
        if gone.is_empty() {
            return;
        }
        let prev = std::mem::take(&mut census.placed);
        for p in prev {
            if gone.contains(&p.key) {
                census.missing_by_placed.remove(&p.key);
                census.left_out.push(CensusLeftOut { key: p.key, text: p.text });
            } else {
                census.placed.push(p);
            }
        }
    });
}

/// Appends names discarded before placement (by candidate compaction) to the active census.
pub(crate) fn add_left_out(extra: impl IntoIterator<Item = (LabelKey, String)>) {
    OPEN.with_borrow_mut(|open| {
        let Some(census) = open else { return };
        census.left_out.extend(
            extra
                .into_iter()
                .filter(|(key, text)| key.0 != u32::MAX && !text.is_empty())
                .map(|(key, text)| CensusLeftOut { key, text: one_line(&text) }),
        );
    });
}
