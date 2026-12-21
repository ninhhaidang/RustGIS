//! An index of a layer's kept projected boxes ([`crate::Layer::projected_extents`]) for the map's
//! interaction (#2330): clicks, Identify, box selection and snapping ask it which rows' boxes may
//! be near a place, instead of looking at the box of every row. It is the packed R-tree drawing
//! keeps for streamed sources ([`DrawnBoxes`]), made from the boxes as they are kept: in f32,
//! rounded outward, so it finds every row a look at each kept box finds, and some more, which the
//! callers' own test of the kept box leaves out.
//!
//! It is made the second time it is asked for after the boxes are made, and kept until they are
//! made again: any change to the geometry, the projection, the coordinate system or the rows read
//! makes new boxes ([`crate::Layer::projected_in`]), and the index made from the old ones goes
//! with them. It holds no copy of the boxes and no geometry: a row's id and box (20 bytes) and its
//! share of the nodes above them, [`PACKING_BYTES`] a row in all.

use std::sync::{Arc, Mutex, PoisonError, Weak};

use rustgis_geom::Extent;

use crate::source::{DrawnBoxes, PACKING_BYTES, f32_box};

/// Below this many rows a layer is looked at row by row: that takes some microseconds, and keeps
/// no index.
pub const MIN_ROWS: usize = 1024;

/// Up to this many rows the index is packed where it is asked for the second time, on the window's thread on
/// the desktop: about 20 ms for this many (6 ms for 50,000 rows, 107 ms for 500,000, in a release
/// build), once for each version of the boxes, which drawing them again after an edit or a change of
/// projection takes longer to make. Past it, on the desktop, it is packed on a worker, and until
/// that is done every row is looked at, as without an index. In the browser, which has one thread,
/// it is always packed where it is asked for.
pub const INLINE_ROWS: usize = 100_000;

#[cfg(test)]
thread_local! {
    /// [`INLINE_ROWS`] for this thread's tests: lowered to pack a small layer's index on a worker.
    pub(crate) static INLINE_FOR_TESTS: std::cell::Cell<usize> = const { std::cell::Cell::new(INLINE_ROWS) };
}

#[cfg(test)]
thread_local! {
    /// Whether this thread's tests make no index, to time the search of every row beside it.
    pub(crate) static OFF_FOR_TESTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The most rows an index is packed for where it is asked for.
fn inline_rows() -> usize {
    #[cfg(test)]
    return INLINE_FOR_TESTS.with(std::cell::Cell::get);
    #[cfg(not(test))]
    INLINE_ROWS
}

/// The rows an index may be made for at least, whatever the memory the system says is free (or
/// when it says nothing, as in the browser): about 22 MB of index.
const FLOOR_ROWS: usize = 1_000_000;

#[derive(Default)]
pub(crate) struct State {
    /// The kept boxes the index, or the packing under way, is made from.
    of: Weak<Vec<Extent>>,
    tree: Option<Arc<DrawnBoxes>>,
    /// The ticket of the packing under way for `of`, on a worker.
    pub(crate) building: Option<u64>,
    /// The last ticket given.
    tickets: u64,
    /// Whether `of` was asked for once, without an index: the next ask packs one.
    asked: bool,
    /// No index is made for `of`: too large for the memory planned, or its worker couldn't start.
    /// It stays refused until the boxes are made again, even if memory is freed meanwhile.
    refused: bool,
}

/// A layer's index, or none yet. A copy of a layer starts without one.
#[derive(Default)]
pub(crate) struct Cache(pub(crate) Arc<Mutex<State>>);

impl Clone for Cache {
    fn clone(&self) -> Self {
        Cache::default()
    }
}

/// A layer's index let go (replaced when its boxes are, or with the layer): a packing under way
/// for it stops at its next check, as nothing can use what it makes.
impl Drop for Cache {
    fn drop(&mut self) {
        self.lock().building = None;
    }
}

impl std::fmt::Debug for Cache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("hit_index::Cache")
    }
}

/// The rows a search looks at, ascending ([`crate::Layer::projected_rows_where`]): every row, or
/// those the index found.
#[derive(Debug, Clone)]
pub enum Rows {
    /// Rows 0 to this.
    Every(std::ops::Range<usize>),
    /// The rows the index found, and those after the kept boxes, which have none.
    Found(std::vec::IntoIter<usize>),
}

impl Iterator for Rows {
    type Item = usize;
    fn next(&mut self) -> Option<usize> {
        match self {
            Rows::Every(r) => r.next(),
            Rows::Found(r) => r.next(),
        }
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Rows::Every(r) => r.size_hint(),
            Rows::Found(r) => r.size_hint(),
        }
    }
}

impl DoubleEndedIterator for Rows {
    fn next_back(&mut self) -> Option<usize> {
        match self {
            Rows::Every(r) => r.next_back(),
            Rows::Found(r) => r.next_back(),
        }
    }
}

impl ExactSizeIterator for Rows {}

impl Cache {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The index of `boxes`, made now or on a worker when there is none for them yet; `None` while
    /// it isn't ready, or when none is made for them.
    fn tree(&self, boxes: &Arc<Vec<Extent>>) -> Option<Arc<DrawnBoxes>> {
        let n = boxes.len();
        let mut s = self.lock();
        let of = Arc::downgrade(boxes);
        if !Weak::ptr_eq(&s.of, &of) {
            // Other boxes: what was made, or is being packed, for the old ones goes.
            *s = State { of, tickets: s.tickets, ..State::default() };
        }
        #[cfg(test)]
        if OFF_FOR_TESTS.with(std::cell::Cell::get) {
            return None;
        }
        if n < MIN_ROWS || u32::try_from(n).is_err() {
            return None;
        }
        if let Some(tree) = &s.tree {
            return Some(Arc::clone(tree));
        }
        if s.refused || s.building.is_some() {
            return None;
        }
        // Packed only when the same boxes are asked for again: boxes made anew on each change (an
        // edit, a new read) are looked at row by row once rather than packed and thrown away.
        if !s.asked {
            s.asked = true;
            return None;
        }
        // The index is kept, so it is refused when more than the memory planned for it.
        let most = rustgis_data::memory::planned(FLOOR_ROWS, usize::MAX, PACKING_BYTES as u64);
        let Some(gathered) = (n <= most).then(|| gather(boxes)).flatten() else {
            s.refused = true;
            return None;
        };
        if n <= inline_rows() || cfg!(target_arch = "wasm32") {
            let tree = DrawnBoxes::new(gathered, || false).map(Arc::new);
            s.refused = tree.is_none();
            s.tree.clone_from(&tree);
            return tree;
        }
        s.tickets = s.tickets.wrapping_add(1);
        let ticket = s.tickets;
        s.building = Some(ticket);
        drop(s);
        self.pack_off_thread(gathered, ticket);
        None
    }

    /// Packs `gathered` on a worker, keeping the index when the boxes it was gathered from are
    /// still the layer's then (its ticket is still the one waited for).
    #[cfg(not(target_arch = "wasm32"))]
    fn pack_off_thread(&self, gathered: Vec<(u32, [f32; 4])>, ticket: u64) {
        let slot = Arc::clone(&self.0);
        let pack = move || {
            let waited = || slot.lock().unwrap_or_else(PoisonError::into_inner).building == Some(ticket);
            let tree = DrawnBoxes::new(gathered, || !waited());
            let mut s = slot.lock().unwrap_or_else(PoisonError::into_inner);
            if s.building == Some(ticket) {
                s.building = None;
                s.refused = tree.is_none();
                s.tree = tree.map(Arc::new);
            }
        };
        if std::thread::Builder::new().name("rustgis-hit-index".into()).spawn(pack).is_err() {
            // A thread the system refuses costs speed: every row is looked at, as without one.
            let mut s = self.lock();
            if s.building == Some(ticket) {
                s.building = None;
                s.refused = true;
            }
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn pack_off_thread(&self, _gathered: Vec<(u32, [f32; 4])>, _ticket: u64) {}

    /// Whether an index is being packed on a worker.
    pub(crate) fn building(&self) -> bool {
        self.lock().building.is_some()
    }

    /// The memory the index holds.
    pub(crate) fn bytes(&self) -> usize {
        self.lock().tree.as_ref().map_or(0, |t| t.bytes())
    }

    /// The rows of `shapes` (a layer's projected shapes, `boxes` row for row with them as far as
    /// they go) whose kept box `wanted` may accept, ascending: those the index finds, with the
    /// rows past the boxes, which have none; every row when there is no index for `boxes`.
    /// `wanted` must accept every box around a box it accepts (a box met, a place within a
    /// distance of it): it is asked of boxes rounded outward and of the nodes' boxes around them.
    pub(crate) fn rows(&self, boxes: &Arc<Vec<Extent>>, shapes: usize, wanted: impl Fn(&Extent) -> bool) -> Rows {
        let Some(tree) = self.tree(boxes) else { return Rows::Every(0..shapes) };
        let mut found = Vec::new();
        let as_extent =
            |b: &[f32; 4]| Extent { min_x: f64::from(b[0]), min_y: f64::from(b[1]), max_x: f64::from(b[2]), max_y: f64::from(b[3]) };
        tree.visit(|b| wanted(&as_extent(b)), |id| found.push(id as usize));
        found.sort_unstable();
        found.retain(|row| *row < shapes);
        found.extend(boxes.len()..shapes);
        Rows::Found(found.into_iter())
    }
}

/// Each row's id and its kept box rounded outward, for those with a box: a row without one (no
/// shape, or no place the projection shows) meets nothing. `None` when the memory can't be had.
fn gather(boxes: &[Extent]) -> Option<Vec<(u32, [f32; 4])>> {
    let mut gathered = Vec::new();
    gathered.try_reserve_exact(boxes.iter().filter(|e| !e.is_empty()).count()).ok()?;
    for (row, e) in boxes.iter().enumerate() {
        if !e.is_empty() {
            gathered.push((u32::try_from(row).ok()?, f32_box(e)));
        }
    }
    Some(gathered)
}
