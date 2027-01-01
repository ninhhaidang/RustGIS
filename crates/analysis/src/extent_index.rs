//! Packed Hilbert R-tree for spatial candidate queries over feature extents.
//!
//! Replaces the bounded hash-grid fallback past one million references with a static packed
//! Hilbert R-tree whose memory scales linearly with the number of features (~22 bytes/feature
//! retained) and is planned against [`rustgis_data::memory::planned`].
//!
//! Algorithm references:
//! - I. Kamel and C. Faloutsos, "On Packing R-trees", *Proc. 2nd Int. Conf. on Information and
//!   Knowledge Management (CIKM '93)*, 1993, pp. 490–499.
//! - A. R. Butz, "Alternative Algorithm for Hilbert's Space-Filling Curve", *IEEE Trans.
//!   Computers*, C-20(4):424–426, 1971.
//!
//! Each finite feature extent is assigned a 32-bit sort key whose top 2 bits encode its size
//! band relative to the indexed extent (preventing huge polygons from inflating the bounding
//! boxes of leaves holding tiny features) and whose lower 30 bits are its 15-bit Hilbert curve
//! index. Leaf and internal node boxes are stored as outward-rounded `f32` offsets relative to
//! the indexed centre so IEEE 754 monotonicity guarantees zero false negatives. Non-finite
//! extents, coordinates beyond `f32` range, and up to [`ExtentIndex::MAX_STRAYS`] spatial
//! outliers are stored as exact `f64` [`Extent`] entries and checked directly.

use rustgis_geom::Extent;

/// Fanout of every leaf and internal node in the packed R-tree (16 boxes = 256 bytes = 4 cache
/// lines per node).
const NODE: usize = 16;

/// A box that meets no finite query. An infinite query on all four sides still meets it, so
/// lookups past a node's data must also find nothing (`leaf_ids.get`, `node`).
const EMPTY_BOX: [f32; 4] = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];

/// Peak memory per feature while building the index: the collected 32-byte extent with its
/// 16-byte local box, 8-byte sort key and 4-byte id; later the same box, key and id beside the
/// radix sort's 8-byte scratch, or beside the 20 bytes of the packed leaf; last that leaf beside
/// the same box put in a node. What the index keeps is the node's 16 bytes and the 4-byte id, and
/// about a fifteenth of the boxes again in internal nodes. A build may use this much for
/// each feature it is allowed: the extents' spare capacity and the strays count against the same
/// allowance, and a build that would go past it gives no tree.
const BUILD_BYTES: usize = 60;

/// Minimum feature count an index may cover even when physical memory is unknown (browser/wasm32):
/// ~22 MiB retained, ~60 MiB peak.
const FLOOR_FEATURES: usize = 1_000_000;

/// How many items to process between Cancel checks during sort, scatter, and level packing.
const CHECK_EVERY: usize = 4096;

/// Threshold above which 3-pass 11-bit LSD radix sort replaces `sort_unstable_by_key`.
const RADIX_THRESHOLD: usize = 4096;

/// Whether `a` fully contains `b` (including shared edges), false if either is empty.
#[inline]
fn extent_contains(a: &Extent, b: &Extent) -> bool {
    !a.is_empty() && !b.is_empty() && a.min_x <= b.min_x && a.max_x >= b.max_x && a.min_y <= b.min_y && a.max_y >= b.max_y
}

/// Rounds `v` downward to the greatest `f32 <= v` (preserving `±inf`).
#[inline]
fn f32_down(v: f64) -> f32 {
    let f = v as f32;
    if f64::from(f) > v { f.next_down() } else { f }
}

/// Rounds `v` upward to the least `f32 >= v` (preserving `±inf`).
#[inline]
fn f32_up(v: f64) -> f32 {
    let f = v as f32;
    if f64::from(f) < v { f.next_up() } else { f }
}

/// Converts a finite extent to an outward-rounded `f32` box relative to `(ox, oy)`.
/// Returns `None` if any rounded coordinate is non-finite (e.g. `±inf` or beyond `f32::MAX`).
#[inline]
fn local_f32_box(e: &Extent, ox: f64, oy: f64) -> Option<[f32; 4]> {
    let b = [f32_down(e.min_x - ox), f32_down(e.min_y - oy), f32_up(e.max_x - ox), f32_up(e.max_y - oy)];
    b.iter().all(|v| v.is_finite()).then_some(b)
}

/// Converts any non-empty query extent (including infinite bounds) to an outward-rounded `f32`
/// query box relative to finite `(ox, oy)`. Because IEEE 754 subtraction by a finite constant is
/// monotonic, `e.min <= q.max` implies `f32_down(e.min - o) <= f32_up(q.max - o)`.
#[inline]
fn query_f32_box(e: &Extent, ox: f64, oy: f64) -> [f32; 4] {
    [f32_down(e.min_x - ox), f32_down(e.min_y - oy), f32_up(e.max_x - ox), f32_up(e.max_y - oy)]
}

/// Whether two `[min_x, min_y, max_x, max_y]` boxes intersect.
#[inline]
fn meets(b: &[f32; 4], q: &[f32; 4]) -> bool {
    b[0] <= q[2] && b[2] >= q[0] && b[1] <= q[3] && b[3] >= q[1]
}

/// 16-entry Hilbert state transition table (Butz 1971; Lam & Shapiro 1994):
/// indexed by `(state << 2) | (rx << 1) | ry`, yields `(next_state, 2-bit quad)` packed as
/// `(next_state << 2) | quad`.
const HILBERT_STEP: [u8; 16] = [
    // state 0: (x, y) normal
    4,  // (0,0) -> quad 0, swap -> state 1
    1,  // (0,1) -> quad 1, keep -> state 0
    15, // (1,0) -> quad 3, flip+swap -> state 3
    2,  // (1,1) -> quad 2, keep -> state 0
    // state 1: swapped (y, x)
    0,  // (0,0) -> (0,0) -> quad 0, swap -> state 0
    11, // (0,1) -> (1,0) -> quad 3, flip+swap -> state 2
    5,  // (1,0) -> (0,1) -> quad 1, keep -> state 1
    6,  // (1,1) -> (1,1) -> quad 2, keep -> state 1
    // state 2: flipped (!x, !y)
    10, // (0,0) -> (1,1) -> quad 2, keep -> state 2
    7,  // (0,1) -> (1,0) -> quad 3, flip+swap -> state 1
    9,  // (1,0) -> (0,1) -> quad 1, keep -> state 2
    12, // (1,1) -> (0,0) -> quad 0, swap -> state 3
    // state 3: flipped + swapped (!y, !x)
    14, // (0,0) -> (1,1) -> quad 2, keep -> state 3
    13, // (0,1) -> (0,1) -> quad 1, keep -> state 3
    3,  // (1,0) -> (1,0) -> quad 3, flip+swap -> state 0
    8,  // (1,1) -> (0,0) -> quad 0, swap -> state 2
];

/// Maps `(x, y)` in `[0, 32767]^2` to its 30-bit position along the order-15 Hilbert curve
/// (Butz 1971; used for Hilbert R-tree packing as in Kamel & Faloutsos 1993).
#[inline]
fn hilbert_15(x: u16, y: u16) -> u32 {
    let mut state = 0usize;
    let mut d = 0u32;
    let mut bit = 15u32;
    while bit > 0 {
        bit -= 1;
        let rx = usize::from((x >> bit) & 1);
        let ry = usize::from((y >> bit) & 1);
        let entry = HILBERT_STEP[(state << 2) | (rx << 1) | ry];
        state = usize::from(entry >> 2);
        d = (d << 2) | u32::from(entry & 3);
    }
    d
}

/// Safe midpoint of `[lo, hi]` without `lo + hi` overflow.
#[inline]
fn midpoint(lo: f64, hi: f64) -> f64 {
    let diff = hi - lo;
    let mid = if diff.is_finite() { lo + diff * 0.5 } else { lo * 0.5 + hi * 0.5 };
    if mid.is_finite() { mid } else { 0.0 }
}

/// Size-banded 32-bit Hilbert key of `e` within `held`:
/// - bits 30..32: size band (`0` for `<= 1/64` of `held`, `1` for `<= 1/8`, `2` for `> 1/8`),
/// - bits 0..30: 15-bit Hilbert curve index of the extent's centre.
#[inline]
fn sort_key(e: &Extent, held: &Extent, inv_w: f64, inv_h: f64) -> u32 {
    const SCALE: f64 = 32_767.0;
    let cx = midpoint(e.min_x, e.max_x);
    let cy = midpoint(e.min_y, e.max_y);
    let qx = if inv_w > 0.0 { (((cx - held.min_x) * inv_w).clamp(0.0, 1.0) * SCALE) as u16 } else { 0 };
    let qy = if inv_h > 0.0 { (((cy - held.min_y) * inv_h).clamp(0.0, 1.0) * SCALE) as u16 } else { 0 };
    let rw = if inv_w > 0.0 { (e.max_x - e.min_x) * inv_w } else { 0.0 };
    let rh = if inv_h > 0.0 { (e.max_y - e.min_y) * inv_h } else { 0.0 };
    let ratio = rw.max(rh);
    let band: u32 = if ratio > 0.125 {
        2
    } else if ratio > 0.015_625 {
        1
    } else {
        0
    };
    (band << 30) | hilbert_15(qx, qy)
}

/// Stable 3-pass (11 + 11 + 10 = 32-bit) LSD radix sort of `(key, idx)` pairs with Cancel checks.
/// Returns `Ok(false)` if the scratch allocation fails (caller falls back to linear scan).
fn radix_sort_keys<E>(keys: &mut Vec<(u32, u32)>, check: &mut impl FnMut() -> Result<(), E>) -> Result<bool, E> {
    let n = keys.len();
    if n <= 1 {
        return Ok(true);
    }
    if n <= RADIX_THRESHOLD {
        check()?;
        keys.sort_unstable_by_key(|&(k, id)| (k, id));
        return Ok(true);
    }
    let mut scratch: Vec<(u32, u32)> = Vec::new();
    if scratch.try_reserve_exact(n).is_err() {
        return Ok(false);
    }
    scratch.resize(n, (0, 0));

    let passes: [(u32, usize); 3] = [(0, 1 << 11), (11, 1 << 11), (22, 1 << 10)];
    let mut counts = [0usize; 1 << 11];
    let mut in_scratch = false;

    for (shift, buckets) in passes {
        let mask = (buckets - 1) as u32;
        counts.fill(0);
        let (src, dst) = if in_scratch { (scratch.as_slice(), keys.as_mut_slice()) } else { (keys.as_slice(), scratch.as_mut_slice()) };

        for (i, &(k, _)) in src.iter().enumerate() {
            if i.is_multiple_of(CHECK_EVERY) {
                check()?;
            }
            let b = ((k >> shift) & mask) as usize;
            if let Some(c) = counts.get_mut(b) {
                *c += 1;
            }
        }
        // Skip a pass when every key shares the same digit (common for top band/high bits).
        if counts.get(..buckets).is_some_and(|s| s.contains(&n)) {
            continue;
        }
        let mut sum = 0usize;
        if let Some(active) = counts.get_mut(..buckets) {
            for c in active.iter_mut() {
                let len = *c;
                *c = sum;
                sum += len;
            }
        }
        for (i, &item) in src.iter().enumerate() {
            if i.is_multiple_of(CHECK_EVERY) {
                check()?;
            }
            let b = ((item.0 >> shift) & mask) as usize;
            if let Some(pos) = counts.get_mut(b) {
                if let Some(slot) = dst.get_mut(*pos) {
                    *slot = item;
                }
                *pos += 1;
            }
        }
        in_scratch = !in_scratch;
    }

    if in_scratch {
        std::mem::swap(keys, &mut scratch);
    }
    Ok(true)
}

/// 128×128 (2 KiB, L1-resident) occupancy bitmask over a [`PackedTree`]'s root box.
/// Because cell mapping is monotonically non-decreasing in each `f32` coordinate, any leaf
/// intersecting a single-cell query must have set that cell's bit; a zero bit rejects empty-space
/// queries in O(1) without descending the tree.
struct Occupancy {
    rx0: f64,
    ry0: f64,
    inv_w: f64,
    inv_h: f64,
    /// 128 rows of 128 bits (`[u64; 2]` per row = 2 KiB total).
    rows: Box<[[u64; 2]; 128]>,
}

impl Occupancy {
    #[inline]
    fn cell(v: f32, lo: f64, inv: f64) -> usize {
        // The cast saturates (below 0 and NaN give 0) and truncates, which is the floor at 0 and
        // up: `floor` itself would be a library call on every query.
        (((f64::from(v) - lo) * inv) as usize).min(127)
    }

    fn build<E>(root: &[f32; 4], leaves: &[Node], count: usize, check: &mut impl FnMut() -> Result<(), E>) -> Result<Option<Self>, E> {
        let rx0 = f64::from(root[0]);
        let ry0 = f64::from(root[1]);
        let rw = f64::from(root[2]) - rx0;
        let rh = f64::from(root[3]) - ry0;
        if !(rw > 0.0 && rw.is_finite() && rh > 0.0 && rh.is_finite()) {
            return Ok(None);
        }
        let inv_w = 128.0 / rw;
        let inv_h = 128.0 / rh;
        let mut rows = Box::new([[0u64; 2]; 128]);
        let mut rem = count;
        for (ni, node) in leaves.iter().enumerate() {
            // A leaf can set every one of the 128 rows; each node holds up to NODE leaves.
            if ni.is_multiple_of((CHECK_EVERY / 128 / NODE).max(1)) {
                check()?;
            }
            let take = rem.min(NODE);
            rem -= take;
            let places = node.min_x.iter().zip(&node.min_y).zip(&node.max_x).zip(&node.max_y);
            for (((&bx0, &by0), &bx1), &by1) in places.take(take) {
                let x0 = Self::cell(bx0, rx0, inv_w);
                let x1 = Self::cell(bx1, rx0, inv_w);
                let y0 = Self::cell(by0, ry0, inv_h);
                let y1 = Self::cell(by1, ry0, inv_h);
                let lo_mask = if x0 < 64 {
                    let hi = x1.min(63);
                    let width = hi - x0 + 1;
                    (if width == 64 { u64::MAX } else { (1u64 << width) - 1 }) << x0
                } else {
                    0
                };
                let hi_mask = if x1 >= 64 {
                    let lo = x0.saturating_sub(64);
                    let hi = x1 - 64;
                    let width = hi - lo + 1;
                    (if width == 64 { u64::MAX } else { (1u64 << width) - 1 }) << lo
                } else {
                    0
                };
                if let Some(slice) = rows.get_mut(y0..=y1) {
                    for row in slice {
                        row[0] |= lo_mask;
                        row[1] |= hi_mask;
                    }
                }
            }
        }
        Ok(Some(Self { rx0, ry0, inv_w, inv_h, rows }))
    }

    /// Returns `false` only when `q` lies in a single empty cell and cannot intersect any leaf.
    #[inline]
    fn may_hit(&self, q: &[f32; 4]) -> bool {
        let x0 = Self::cell(q[0], self.rx0, self.inv_w);
        let x1 = Self::cell(q[2], self.rx0, self.inv_w);
        if x0 != x1 {
            return true;
        }
        let y0 = Self::cell(q[1], self.ry0, self.inv_h);
        let y1 = Self::cell(q[3], self.ry0, self.inv_h);
        if y0 != y1 {
            return true;
        }
        self.rows.get(y0).is_none_or(|row| {
            let word = x0 >> 6;
            let bit = 1u64 << (x0 & 63);
            row.get(word).is_none_or(|w| (*w & bit) != 0)
        })
    }
}

/// The boxes of one node, [`NODE`] of them, by coordinate rather than box by box, so that testing
/// them all against a query is a few four-wide comparisons the compiler can make without
/// branching. A place past the boxes it has holds [`EMPTY_BOX`], which meets no finite query;
/// lookups past the node's data guard whole-plane infinite queries.
#[derive(Clone, Copy)]
struct Node {
    min_x: [f32; NODE],
    min_y: [f32; NODE],
    max_x: [f32; NODE],
    max_y: [f32; NODE],
}

impl Node {
    const EMPTY: Node = Node {
        min_x: [f32::INFINITY; NODE],
        min_y: [f32::INFINITY; NODE],
        max_x: [f32::NEG_INFINITY; NODE],
        max_y: [f32::NEG_INFINITY; NODE],
    };

    /// The node of the first [`NODE`] of `boxes`.
    fn of(boxes: impl Iterator<Item = [f32; 4]>) -> Self {
        let mut node = Self::EMPTY;
        let places = node.min_x.iter_mut().zip(&mut node.min_y).zip(&mut node.max_x).zip(&mut node.max_y);
        for ((((x0, y0), x1), y1), b) in places.zip(boxes) {
            (*x0, *y0, *x1, *y1) = (b[0], b[1], b[2], b[3]);
        }
        node
    }

    /// The box around its boxes (empty places don't widen it).
    fn around(&self) -> [f32; 4] {
        let low = |v: &[f32; NODE]| v.iter().fold(f32::INFINITY, |a, &b| a.min(b));
        let high = |v: &[f32; NODE]| v.iter().fold(f32::NEG_INFINITY, |a, &b| a.max(b));
        [low(&self.min_x), low(&self.min_y), high(&self.max_x), high(&self.max_y)]
    }

    /// Its boxes in the order of their places, without the empty ones.
    fn boxes(&self) -> impl Iterator<Item = (usize, [f32; 4])> + '_ {
        let places = self.min_x.iter().zip(&self.min_y).zip(&self.max_x).zip(&self.max_y);
        places.map(|(((&x0, &y0), &x1), &y1)| [x0, y0, x1, y1]).enumerate().filter(|(_, b)| b[0] <= b[2])
    }

    /// Which of its boxes meet `q`, as the bits of their places: every place compared, with no
    /// branch between them.
    #[inline]
    fn meeting(&self, q: &[f32; 4]) -> u32 {
        let places = self.min_x.iter().zip(&self.min_y).zip(&self.max_x).zip(&self.max_y);
        places.enumerate().fold(0u32, |mask, (i, (((&x0, &y0), &x1), &y1))| {
            let meets = (x0 <= q[2]) & (x1 >= q[0]) & (y0 <= q[3]) & (y1 >= q[1]);
            mask | (u32::from(meets) << i)
        })
    }
}

/// Packed static Hilbert R-tree over finite extents (Kamel & Faloutsos 1993).
struct PackedTree {
    /// Local origin subtracted before `f32` rounding.
    origin: (f64, f64),
    /// Leaf bounding boxes in sorted Hilbert order, [`NODE`] to a node: leaf `i` is place
    /// `i % NODE` of node `i / NODE`.
    leaves: Vec<Node>,
    /// Original feature indices of the leaves, in their order.
    leaf_ids: Vec<u32>,
    /// Internal levels from the bottom: node `j` of `levels[0]` holds the boxes of leaf nodes
    /// `NODE * j..`, node `j` of `levels[k]` those of nodes `NODE * j..` of `levels[k - 1]`, up to
    /// a level of one node. Empty when there is one leaf node or none. Height is at most 8 levels
    /// (at most 7 internal levels) for up to `u32::MAX` leaves (`u32::MAX < 16^8`).
    levels: Vec<Vec<Node>>,
    /// The box around every leaf.
    root: [f32; 4],
    /// 2 KiB L1-resident empty-space filter over the root box.
    occupancy: Option<Occupancy>,
}

impl PackedTree {
    fn empty() -> Self {
        Self { origin: (0.0, 0.0), leaves: Vec::new(), leaf_ids: Vec::new(), levels: Vec::new(), root: EMPTY_BOX, occupancy: None }
    }

    /// Puts `leaf_boxes` in nodes and builds the internal levels above them, checking Cancel
    /// periodically. Returns `Ok(None)` if allocation fails.
    fn from_leaves<E>(
        origin: (f64, f64),
        leaf_boxes: Vec<[f32; 4]>,
        leaf_ids: Vec<u32>,
        check: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<Option<Self>, E> {
        if leaf_boxes.is_empty() {
            return Ok(Some(Self { origin, leaves: Vec::new(), leaf_ids, levels: Vec::new(), root: EMPTY_BOX, occupancy: None }));
        }
        // Nodes of `boxes`, `NODE` to a node.
        let mut nodes = |boxes: &mut dyn ExactSizeIterator<Item = [f32; 4]>| -> Result<Option<Vec<Node>>, E> {
            let mut out: Vec<Node> = Vec::new();
            if out.try_reserve_exact(boxes.len().div_ceil(NODE)).is_err() {
                return Ok(None);
            }
            let mut boxes = boxes.peekable();
            while boxes.peek().is_some() {
                if out.len().is_multiple_of(CHECK_EVERY) {
                    check()?;
                }
                out.push(Node::of(boxes.by_ref().take(NODE)));
            }
            Ok(Some(out))
        };
        let Some(leaves) = nodes(&mut leaf_boxes.iter().copied())? else { return Ok(None) };
        drop(leaf_boxes);
        let mut levels: Vec<Vec<Node>> = Vec::new();
        let mut top = &leaves;
        while top.len() > 1 {
            let Some(next) = nodes(&mut top.iter().map(Node::around))? else { return Ok(None) };
            levels.push(next);
            let Some(last) = levels.last() else { return Ok(None) };
            top = last;
        }
        let root = top.first().map_or(EMPTY_BOX, Node::around);
        let occupancy = Occupancy::build(&root, &leaves, leaf_ids.len(), check)?;
        Ok(Some(Self { origin, leaves, leaf_ids, levels, root, occupancy }))
    }

    fn storage_bytes(&self) -> usize {
        let occ = if self.occupancy.is_some() { std::mem::size_of::<[[u64; 2]; 128]>() } else { 0 };
        let leaves = self
            .leaves
            .capacity()
            .saturating_mul(std::mem::size_of::<Node>())
            .saturating_add(self.leaf_ids.capacity().saturating_mul(std::mem::size_of::<u32>()))
            .saturating_add(occ);
        self.levels.iter().fold(leaves, |acc, lvl| acc.saturating_add(lvl.capacity().saturating_mul(std::mem::size_of::<Node>())))
    }

    /// Visits every leaf whose outward-rounded `f32` box intersects `ext`, calling `hit(id)`.
    /// Stops immediately if `hit` returns `false`. Recursion depth is bounded by the tree height
    /// (at most 8 for `u32::MAX` features), avoiding any stack array initialization or heap scratch.
    #[inline]
    fn visit(&self, ext: &Extent, mut hit: impl FnMut(usize) -> bool) -> bool {
        if self.leaves.is_empty() {
            return false;
        }
        let q = query_f32_box(ext, self.origin.0, self.origin.1);
        if !meets(&self.root, &q) {
            return false;
        }
        if let Some(occ) = &self.occupancy
            && !occ.may_hit(&q)
        {
            return false;
        }
        self.visit_node(self.levels.len(), 0, &q, &mut hit)
    }

    /// The node `node_idx` of `level`: a leaf node at level 0, else one of `levels[level - 1]`.
    #[inline]
    fn node(&self, level: usize, node_idx: usize) -> Option<&Node> {
        match level.checked_sub(1) {
            None => self.leaves.get(node_idx),
            Some(up) => self.levels.get(up)?.get(node_idx),
        }
    }

    fn visit_node(&self, level: usize, node_idx: usize, q: &[f32; 4], hit: &mut impl FnMut(usize) -> bool) -> bool {
        let Some(node) = self.node(level, node_idx) else { return false };
        let start = node_idx.saturating_mul(NODE);
        let mut mask = node.meeting(q);
        while mask != 0 {
            let k = start + mask.trailing_zeros() as usize;
            mask &= mask - 1;
            let stop = match level {
                0 => self.leaf_ids.get(k).is_some_and(|&id| !hit(id as usize)),
                _ => self.visit_node(level - 1, k, q, hit),
            };
            if stop {
                return true;
            }
        }
        false
    }

    /// Like [`Self::visit`], checking Cancel every [`CHECK_EVERY`] nodes visited.
    fn visit_checked(&self, ext: &Extent, mut hit: impl FnMut(usize)) -> Result<(), String> {
        if self.leaves.is_empty() {
            return Ok(());
        }
        let q = query_f32_box(ext, self.origin.0, self.origin.1);
        if !meets(&self.root, &q) {
            return Ok(());
        }
        if let Some(occ) = &self.occupancy
            && !occ.may_hit(&q)
        {
            return Ok(());
        }
        let mut visited = 0usize;
        self.visit_node_checked(self.levels.len(), 0, &q, &mut visited, &mut hit)
    }

    fn visit_node_checked(
        &self,
        level: usize,
        node_idx: usize,
        q: &[f32; 4],
        visited: &mut usize,
        hit: &mut impl FnMut(usize),
    ) -> Result<(), String> {
        *visited += 1;
        if visited.is_multiple_of(CHECK_EVERY) {
            crate::control::check()?;
        }
        let Some(node) = self.node(level, node_idx) else { return Ok(()) };
        let start = node_idx.saturating_mul(NODE);
        let mut mask = node.meeting(q);
        while mask != 0 {
            let k = start + mask.trailing_zeros() as usize;
            mask &= mask - 1;
            match level {
                0 => {
                    if let Some(&id) = self.leaf_ids.get(k) {
                        hit(id as usize);
                    }
                }
                _ => self.visit_node_checked(level - 1, k, q, visited, hit)?,
            }
        }
        Ok(())
    }
}

mod nearest;

/// Features' extents in a packed Hilbert R-tree, to find those whose extents may meet another
/// extent without testing every one. Up to [`ExtentIndex::MAX_LINEAR_FEATURES`] features, or past
/// the memory planned with [`rustgis_data::memory::planned`], there is no tree and every feature
/// is a candidate.
pub(crate) struct ExtentIndex {
    /// The union of all feature extents.
    pub(crate) total: Extent,
    /// Features kept out of the tree and checked directly with exact `f64` extents: non-finite
    /// extents, extents beyond `f32` range, and up to [`Self::MAX_STRAYS`] spatial outliers.
    strays: Vec<(usize, Extent)>,
    /// Union of the extents held in the packed tree.
    held: Extent,
    /// Packed static Hilbert R-tree, or `None` when using a linear scan.
    tree: Option<PackedTree>,
    /// Total number of features (0..len).
    len: usize,
    /// Number of feature entries indexed (at most `len`; 0 without a tree): used by callers
    /// sizing per-worker candidate scratch buffers.
    pub(crate) references: usize,
}

impl ExtentIndex {
    /// Small sets deliberately use a bounded-width linear scan instead of a tree.
    pub(crate) const MAX_LINEAR_FEATURES: usize = 16;
    /// The most spatial outliers kept out of the tree's quantization box.
    const MAX_STRAYS: usize = 64;
    /// The most strays of every kind (outliers, non-finite extents, extents past `f32`). Each query
    /// looks at every stray, so past this the index isn't built and every feature is a candidate,
    /// which costs a query about what that many strays would.
    const MAX_ALL_STRAYS: usize = 1024;
    /// The most features the outlier fence is sampled from.
    const SAMPLE: usize = 1024;

    /// Maximum features the index will build a tree for under [`rustgis_data::memory::planned`].
    fn planned_features() -> usize {
        rustgis_data::memory::planned(FLOOR_FEATURES, usize::MAX, BUILD_BYTES as u64).min(u32::MAX as usize)
    }

    /// An unindexed placeholder over `len` features whose union is `total`.
    fn unindexed(total: Extent, len: usize) -> Self {
        Self { total, strays: Vec::new(), held: total, tree: None, len, references: 0 }
    }

    /// The box outside which a feature is a stray, when some may stretch `total` as one record at
    /// 0,0 does to a city's: the middle 90% of the features' centres and three times its width on
    /// each side, in each direction `total` is more than eight times wider. Found from at most
    /// [`Self::SAMPLE`] finite features picked deterministically at pseudo-random.
    fn fence(finite_total: &Extent, extents: &[Extent]) -> Option<Extent> {
        fn side(centres: &mut [f64], from: f64, to: f64) -> Option<(f64, f64)> {
            let cut = (centres.len() / 20).max(1);
            let top = centres.len().checked_sub(2 * cut + 2)?;
            let (_, low, above) = centres.select_nth_unstable_by(cut, f64::total_cmp);
            let (_, high, _) = above.select_nth_unstable_by(top, f64::total_cmp);
            let width = *high - *low;
            let span = to - from;
            (width > 0.0 && span.is_finite() && span > 8.0 * width).then_some((*low - 3.0 * width, *high + 3.0 * width))
        }
        if finite_total.is_empty() || !finite_total.width().is_finite() || !finite_total.height().is_finite() {
            return None;
        }
        let (mut xs, mut ys, mut seed) = (Vec::new(), Vec::new(), 1_u64);
        for i in 0..extents.len().min(Self::SAMPLE) {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            let at = if extents.len() <= Self::SAMPLE { i } else { (((seed >> 32) * extents.len() as u64) >> 32) as usize };
            if let Some(e) = extents.get(at).filter(|e| !e.is_empty() && is_finite_extent(e)) {
                xs.push(midpoint(e.min_x, e.max_x));
                ys.push(midpoint(e.min_y, e.max_y));
            }
        }
        let (x, y) = (side(&mut xs, finite_total.min_x, finite_total.max_x), side(&mut ys, finite_total.min_y, finite_total.max_y));
        if x.is_none() && y.is_none() {
            return None;
        }
        let ((x0, x1), (y0, y1)) =
            (x.unwrap_or((finite_total.min_x, finite_total.max_x)), y.unwrap_or((finite_total.min_y, finite_total.max_y)));
        Some(Extent::new(x0, y0, x1, y1))
    }

    /// An index of these extents, numbered in order from 0.
    pub(crate) fn new(extents: impl Iterator<Item = Extent>) -> Self {
        match Self::with_checks(extents, || Ok::<(), std::convert::Infallible>(())) {
            Ok(index) => index,
            Err(never) => match never {},
        }
    }

    /// Builds an index, calling `check` periodically so long builds observe Cancel.
    pub(crate) fn with_checks<E>(extents: impl Iterator<Item = Extent>, check: impl FnMut() -> Result<(), E>) -> Result<Self, E> {
        Self::build(extents, true, check)
    }

    /// Builds an index. With `strays_apart` false, spatial outliers stay in the tree (non-finite
    /// and out-of-`f32`-range extents still go to `strays` for exact `f64` tests).
    pub(crate) fn build<E>(
        extents: impl Iterator<Item = Extent>,
        strays_apart: bool,
        check: impl FnMut() -> Result<(), E>,
    ) -> Result<Self, E> {
        // `memory::planned` never gives less than the floor, so a build within it doesn't ask
        // what memory there is.
        Self::build_within(extents, strays_apart, check, FLOOR_FEATURES, Self::planned_features)
    }

    /// [`Self::build`] with a tree for at most `floor` features, or past that `planned()`.
    fn build_within<E>(
        extents: impl Iterator<Item = Extent>,
        strays_apart: bool,
        mut check: impl FnMut() -> Result<(), E>,
        floor: usize,
        planned: impl Fn() -> usize,
    ) -> Result<Self, E> {
        let mut max_features = floor;
        let mut queried_planned = false;
        let mut collected = Vec::new();
        let mut total = Extent::EMPTY;
        let mut finite_total = Extent::EMPTY;
        let mut len = 0usize;
        let mut over_budget = false;

        let (lo, _) = extents.size_hint();
        if lo > max_features {
            max_features = planned();
            queried_planned = true;
        }
        if lo > Self::MAX_LINEAR_FEATURES && lo <= max_features {
            let _ = collected.try_reserve_exact(lo);
        }

        for extent in extents {
            check()?;
            total = total.union(&extent);
            if !extent.is_empty() && is_finite_extent(&extent) {
                finite_total = finite_total.union(&extent);
            }
            len += 1;
            if !over_budget {
                if len > max_features && !queried_planned {
                    max_features = planned();
                    queried_planned = true;
                }
                // Grows by doubling, but never past `max_features`, so the spare capacity stays
                // within the allowance.
                let full = collected.len() == collected.capacity();
                let want = collected.capacity().saturating_mul(2).max(16).min(max_features);
                if len > max_features || (full && (want <= collected.len() || collected.try_reserve_exact(want - collected.len()).is_err()))
                {
                    collected.clear();
                    collected.shrink_to_fit();
                    over_budget = true;
                } else {
                    collected.push(extent);
                }
            }
        }

        if over_budget || len <= Self::MAX_LINEAR_FEATURES || total.is_empty() || u32::try_from(len).is_err() {
            return Ok(Self::unindexed(total, len));
        }

        let allowance = max_features.saturating_mul(BUILD_BYTES);
        Self::pack_collected(total, finite_total, collected, strays_apart, allowance, &mut check)
    }

    /// Packs `collected` into a [`PackedTree`], computing outward-rounded `f32` boxes once and
    /// dropping `collected` before sorting and scattering. Falls back to [`Self::unindexed`] on
    /// allocation failure, or where what it holds beside `collected` would pass `allowance` bytes.
    fn pack_collected<E>(
        total: Extent,
        finite_total: Extent,
        collected: Vec<Extent>,
        strays_apart: bool,
        allowance: usize,
        check: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<Self, E> {
        let len = collected.len();
        // What sorting and scattering add later fits in what dropping `collected` frees.
        let fixed = held_bytes(&collected).saturating_add(len.saturating_mul(16 + 8));
        if fixed > allowance {
            return Ok(Self::unindexed(total, len));
        }
        let mut fence = if strays_apart { Self::fence(&finite_total, &collected) } else { None };
        let mut fence_strays = 0usize;
        let mut held = Extent::EMPTY;

        if let Some(inside) = fence {
            for (i, e) in collected.iter().enumerate() {
                if i.is_multiple_of(CHECK_EVERY) {
                    check()?;
                }
                if e.is_empty() || !is_finite_extent(e) {
                    continue;
                }
                if extent_contains(&inside, e) {
                    held = held.union(e);
                } else if fence_strays < Self::MAX_STRAYS {
                    fence_strays += 1;
                } else {
                    fence = None;
                    break;
                }
            }
        }
        if fence.is_none() {
            held = finite_total;
        }

        let origin = if held.is_empty() { (0.0, 0.0) } else { (midpoint(held.min_x, held.max_x), midpoint(held.min_y, held.max_y)) };
        let inv_w = {
            let w = held.width();
            if w > 0.0 && w.is_finite() { 1.0 / w } else { 0.0 }
        };
        let inv_h = {
            let h = held.height();
            if h > 0.0 && h.is_finite() { 1.0 / h } else { 0.0 }
        };

        let mut strays: Vec<(usize, Extent)> = Vec::new();
        let mut raw_boxes: Vec<[f32; 4]> = Vec::new();
        let mut raw_ids: Vec<u32> = Vec::new();
        let mut keys: Vec<(u32, u32)> = Vec::new();
        if raw_boxes.try_reserve_exact(len).is_err() || keys.try_reserve_exact(len).is_err() {
            return Ok(Self::unindexed(total, len));
        }
        // Only materialize `raw_ids` if an empty or stray shifts `pos != orig_id`.
        let mut shifted = false;

        for (i, e) in collected.iter().enumerate() {
            if i.is_multiple_of(CHECK_EVERY) {
                check()?;
            }
            if e.is_empty() {
                if !shifted {
                    if fixed.saturating_add(len.saturating_mul(4)).saturating_add(held_bytes(&strays)) > allowance
                        || raw_ids.try_reserve_exact(len).is_err()
                    {
                        return Ok(Self::unindexed(total, len));
                    }
                    raw_ids.extend(0..raw_boxes.len() as u32);
                    shifted = true;
                }
                continue;
            }
            let outside_fence = fence.is_some_and(|inside| !extent_contains(&inside, e));
            let local = if outside_fence || !is_finite_extent(e) { None } else { local_f32_box(e, origin.0, origin.1) };
            let Some(b) = local else {
                if !shifted {
                    if fixed.saturating_add(len.saturating_mul(4)).saturating_add(held_bytes(&strays)) > allowance
                        || raw_ids.try_reserve_exact(len).is_err()
                    {
                        return Ok(Self::unindexed(total, len));
                    }
                    raw_ids.extend(0..raw_boxes.len() as u32);
                    shifted = true;
                }
                let others = held_bytes(&collected).saturating_add(held_bytes(&raw_boxes)).saturating_add(held_bytes(&keys));
                if !room_for_stray(&mut strays, others.saturating_add(held_bytes(&raw_ids)), allowance) {
                    return Ok(Self::unindexed(total, len));
                }
                strays.push((i, *e));
                continue;
            };
            let (Ok(pos), Ok(orig_id)) = (u32::try_from(raw_boxes.len()), u32::try_from(i)) else {
                return Ok(Self::unindexed(total, len));
            };
            raw_boxes.push(b);
            if shifted {
                raw_ids.push(orig_id);
            }
            keys.push((sort_key(e, &held, inv_w, inv_h), pos));
        }
        drop(collected);
        strays.shrink_to_fit();

        Self::finish_packing(total, held, len, origin, strays, raw_boxes, raw_ids, keys, check)
    }

    /// Sorts `keys`, scatters `raw_boxes` (and `raw_ids` when non-empty) into packed leaves, and
    /// builds internal levels.
    fn finish_packing<E>(
        total: Extent,
        held: Extent,
        len: usize,
        origin: (f64, f64),
        strays: Vec<(usize, Extent)>,
        raw_boxes: Vec<[f32; 4]>,
        raw_ids: Vec<u32>,
        mut keys: Vec<(u32, u32)>,
        check: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<Self, E> {
        let m = keys.len();
        if m == 0 {
            let references = strays.len();
            return Ok(Self { total, strays, held, tree: Some(PackedTree::empty()), len, references });
        }

        if !radix_sort_keys(&mut keys, check)? {
            return Ok(Self::unindexed(total, len));
        }

        let mut leaf_boxes: Vec<[f32; 4]> = Vec::new();
        let mut leaf_ids: Vec<u32> = Vec::new();
        if leaf_boxes.try_reserve_exact(m).is_err() || leaf_ids.try_reserve_exact(m).is_err() {
            return Ok(Self::unindexed(total, len));
        }
        if raw_ids.is_empty() {
            for (k, &(_, pos)) in keys.iter().enumerate() {
                if k.is_multiple_of(CHECK_EVERY) {
                    check()?;
                }
                if let Some(&b) = raw_boxes.get(pos as usize) {
                    leaf_boxes.push(b);
                    leaf_ids.push(pos);
                }
            }
        } else {
            for (k, &(_, pos)) in keys.iter().enumerate() {
                if k.is_multiple_of(CHECK_EVERY) {
                    check()?;
                }
                let p = pos as usize;
                if let (Some(&b), Some(&id)) = (raw_boxes.get(p), raw_ids.get(p)) {
                    leaf_boxes.push(b);
                    leaf_ids.push(id);
                }
            }
        }
        drop(keys);
        drop(raw_boxes);
        drop(raw_ids);

        let Some(tree) = PackedTree::from_leaves(origin, leaf_boxes, leaf_ids, check)? else {
            return Ok(Self::unindexed(total, len));
        };
        let references = tree.leaf_ids.len().saturating_add(strays.len());
        Ok(Self { total, strays, held, tree: Some(tree), len, references })
    }

    /// Retained heap memory of the packed tree and strays list.
    pub(crate) fn storage_bytes(&self) -> usize {
        self.tree.as_ref().map_or(0, |tree| {
            let strays = self.strays.capacity().saturating_mul(std::mem::size_of::<(usize, Extent)>());
            tree.storage_bytes().saturating_add(strays)
        })
    }

    /// Estimated retained heap memory of a packed tree over `len` finite extents (0 below
    /// [`Self::MAX_LINEAR_FEATURES`], where no tree is built).
    pub(crate) fn estimated_storage_bytes(len: usize) -> usize {
        if len <= Self::MAX_LINEAR_FEATURES || u32::try_from(len).is_err() {
            return 0;
        }
        let mut nodes = len.div_ceil(NODE);
        let mut total = len
            .saturating_mul(std::mem::size_of::<u32>())
            .saturating_add(nodes.saturating_mul(std::mem::size_of::<Node>()))
            .saturating_add(std::mem::size_of::<[[u64; 2]; 128]>());
        while nodes > 1 {
            nodes = nodes.div_ceil(NODE);
            total = total.saturating_add(nodes.saturating_mul(std::mem::size_of::<Node>()));
        }
        total
    }

    /// Whether `b` holds every feature's extent.
    pub(crate) fn covered_by(&self, b: &Extent) -> bool {
        extent_contains(b, &self.total)
    }

    /// Characteristic cell side length for expanding distance searches (`Nearby::closest`), or
    /// `None` when unindexed.
    pub(crate) fn cell_size(&self) -> Option<f64> {
        self.tree.as_ref()?;
        let base = if !self.held.is_empty() && self.held.width().is_finite() && self.held.height().is_finite() {
            self.held
        } else if !self.total.is_empty() && self.total.width().is_finite() && self.total.height().is_finite() {
            self.total
        } else {
            return Some(1e-9);
        };
        let cells = (self.len as f64).sqrt().max(4.0);
        Some((base.width() / cells).max(base.height() / cells).max(1e-9))
    }

    /// Whether any candidate passes `test`, stopping immediately at the first match. Tests each
    /// candidate at most once; candidate order is unspecified.
    pub(crate) fn any_candidate(&self, ext: &Extent, mut test: impl FnMut(usize) -> bool) -> bool {
        let Some(tree) = &self.tree else { return (0..self.len).any(test) };
        if ext.is_empty() {
            return false;
        }
        if self.strays.iter().any(|(i, e)| e.intersects(ext) && test(*i)) {
            return true;
        }
        tree.visit(ext, |id| !test(id))
    }

    /// Replaces the contents of `out` with the candidate features meeting `ext`, in ascending
    /// feature order and once each. Without a tree that is every feature.
    pub(crate) fn candidates_into(&self, ext: &Extent, out: &mut Vec<usize>) {
        out.clear();
        let Some(tree) = &self.tree else {
            out.extend(0..self.len);
            return;
        };
        if ext.is_empty() {
            return;
        }
        out.extend(self.strays.iter().filter(|(_, e)| e.intersects(ext)).map(|(i, _)| *i));
        tree.visit(ext, |id| {
            out.push(id);
            true
        });
        out.sort_unstable();
    }

    /// Like [`Self::candidates_into`], checking Cancel during traversal and before sorting.
    pub(crate) fn checked_candidates_into(&self, ext: &Extent, out: &mut Vec<usize>) -> Result<(), String> {
        out.clear();
        let Some(tree) = &self.tree else {
            for i in 0..self.len {
                if i.is_multiple_of(CHECK_EVERY) {
                    crate::control::check()?;
                }
                out.push(i);
            }
            return Ok(());
        };
        if ext.is_empty() {
            return Ok(());
        }
        for (k, &(i, e)) in self.strays.iter().enumerate() {
            if k.is_multiple_of(CHECK_EVERY) {
                crate::control::check()?;
            }
            if e.intersects(ext) {
                out.push(i);
            }
        }
        tree.visit_checked(ext, |id| out.push(id))?;
        crate::control::check()?;
        out.sort_unstable();
        crate::control::check()?;
        Ok(())
    }

    /// The features whose extents may meet `ext`, in ascending order and once each.
    pub(crate) fn candidates(&self, ext: &Extent) -> Vec<usize> {
        let mut out = Vec::new();
        self.candidates_into(ext, &mut out);
        out
    }
}

/// Incremental construction for browser reads (`rasterops::ZonalSetup`). Each step processes at
/// most 128 extents while scanning or quantizing; the last sorts and packs them at once, as many
/// as `bytes` holds at [`BUILD_BYTES`] each, with its strays counted in the same `bytes`. Zonal
/// setup plans 1 to 16 MiB: about 17,000 features in the browser, whose memory isn't known and
/// so gets the 1 MiB floor, and up to about 280,000 where the memory is known. An index that would hold more falls back to exact linear
/// queries without allocating a tree.
pub(crate) struct ExtentIndexBuilder {
    pub(crate) index: ExtentIndex,
    pub(crate) part: usize,
    phase: BuildPhase,
    held: Extent,
    origin: (f64, f64),
    inv_w: f64,
    inv_h: f64,
    strays: Vec<(usize, Extent)>,
    raw_boxes: Vec<[f32; 4]>,
    raw_ids: Vec<u32>,
    keys: Vec<(u32, u32)>,
    /// The bytes the build may hold.
    bytes: usize,
    done: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BuildPhase {
    Scan,
    Quantize,
    Pack,
}

impl ExtentIndexBuilder {
    pub(crate) fn new(total: Extent, len: usize, bytes: usize) -> Self {
        let fits = len > ExtentIndex::MAX_LINEAR_FEATURES
            && !total.is_empty()
            && u32::try_from(len).is_ok()
            && len.saturating_mul(BUILD_BYTES) <= bytes;
        Self {
            index: ExtentIndex::unindexed(total, len),
            part: 0,
            phase: BuildPhase::Scan,
            held: Extent::EMPTY,
            origin: (0.0, 0.0),
            inv_w: 0.0,
            inv_h: 0.0,
            strays: Vec::new(),
            raw_boxes: Vec::new(),
            raw_ids: Vec::new(),
            keys: Vec::new(),
            bytes,
            done: !fits,
        }
    }

    pub(crate) fn step(&mut self, boxes: &[Extent]) -> bool {
        if self.done {
            return true;
        }
        match self.phase {
            BuildPhase::Scan => {
                for _ in 0..128 {
                    let Some(e) = boxes.get(self.part) else {
                        self.origin = if self.held.is_empty() {
                            (0.0, 0.0)
                        } else {
                            (midpoint(self.held.min_x, self.held.max_x), midpoint(self.held.min_y, self.held.max_y))
                        };
                        let w = self.held.width();
                        let h = self.held.height();
                        self.inv_w = if w > 0.0 && w.is_finite() { 1.0 / w } else { 0.0 };
                        self.inv_h = if h > 0.0 && h.is_finite() { 1.0 / h } else { 0.0 };
                        if self.raw_boxes.try_reserve_exact(boxes.len()).is_err()
                            || self.raw_ids.try_reserve_exact(boxes.len()).is_err()
                            || self.keys.try_reserve_exact(boxes.len()).is_err()
                        {
                            self.done = true;
                            return true;
                        }
                        self.phase = BuildPhase::Quantize;
                        self.part = 0;
                        return false;
                    };
                    if !e.is_empty() && is_finite_extent(e) {
                        self.held = self.held.union(e);
                    }
                    self.part += 1;
                }
                false
            }
            BuildPhase::Quantize => {
                for _ in 0..128 {
                    let Some(e) = boxes.get(self.part) else {
                        self.phase = BuildPhase::Pack;
                        return false;
                    };
                    let i = self.part;
                    self.part += 1;
                    if e.is_empty() {
                        continue;
                    }
                    if !is_finite_extent(e) {
                        if !room_for_stray(&mut self.strays, self.index.len.saturating_mul(BUILD_BYTES), self.bytes) {
                            self.done = true;
                            return true;
                        }
                        self.strays.push((i, *e));
                        continue;
                    }
                    let Some(b) = local_f32_box(e, self.origin.0, self.origin.1) else {
                        if !room_for_stray(&mut self.strays, self.index.len.saturating_mul(BUILD_BYTES), self.bytes) {
                            self.done = true;
                            return true;
                        }
                        self.strays.push((i, *e));
                        continue;
                    };
                    let (Ok(pos), Ok(orig_id)) = (u32::try_from(self.raw_boxes.len()), u32::try_from(i)) else {
                        self.done = true;
                        return true;
                    };
                    self.raw_boxes.push(b);
                    self.raw_ids.push(orig_id);
                    self.keys.push((sort_key(e, &self.held, self.inv_w, self.inv_h), pos));
                }
                false
            }
            BuildPhase::Pack => {
                let strays = std::mem::take(&mut self.strays);
                let raw_boxes = std::mem::take(&mut self.raw_boxes);
                let raw_ids = std::mem::take(&mut self.raw_ids);
                let keys = std::mem::take(&mut self.keys);
                let mut never = || Ok::<(), std::convert::Infallible>(());
                self.index = match ExtentIndex::finish_packing(
                    self.index.total,
                    self.held,
                    self.index.len,
                    self.origin,
                    strays,
                    raw_boxes,
                    raw_ids,
                    keys,
                    &mut never,
                ) {
                    Ok(idx) => idx,
                    Err(n) => match n {},
                };
                self.done = true;
                true
            }
        }
    }

    pub(crate) fn finish(self) -> ExtentIndex {
        self.index
    }
}

/// The bytes `v` has allocated.
fn held_bytes<T>(v: &Vec<T>) -> usize {
    v.capacity().saturating_mul(std::mem::size_of::<T>())
}

/// Makes room in `strays` for one more, doubling its capacity (from 4, up to
/// [`ExtentIndex::MAX_ALL_STRAYS`]) with an exact reservation, when the bytes it then holds beside
/// `others` stay within `allowance`. False when they wouldn't, past the cap, or when the allocation fails.
fn room_for_stray(strays: &mut Vec<(usize, Extent)>, others: usize, allowance: usize) -> bool {
    if strays.len() >= ExtentIndex::MAX_ALL_STRAYS {
        return false;
    }
    if strays.len() == strays.capacity() {
        let want = strays.capacity().saturating_mul(2).clamp(4, ExtentIndex::MAX_ALL_STRAYS);
        let after = want.saturating_mul(std::mem::size_of::<(usize, Extent)>());
        if others.saturating_add(after) > allowance || strays.try_reserve_exact(want - strays.len()).is_err() {
            return false;
        }
    }
    true
}

#[inline]
fn is_finite_extent(e: &Extent) -> bool {
    e.min_x.is_finite() && e.min_y.is_finite() && e.max_x.is_finite() && e.max_y.is_finite()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rng(mut seed: u64) -> impl FnMut() -> f64 {
        move || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((seed >> 11) as f64) / ((1u64 << 53) as f64)
        }
    }

    /// Mixed huge and tiny extents (which blew past the old grid's 1,000,000 reference cap)
    /// stay indexed with linear storage, selective tiny queries, and bit-exact ascending
    /// candidates matching a brute-force oracle.
    #[test]
    fn packed_index_handles_many_huge_and_many_tiny_extents_against_oracle() {
        let mut next = rng(2026);
        let mut boxes: Vec<Extent> = Vec::new();
        // 500 huge boxes spanning 50%-100% of [-180..180, -90..90]: on a 256x256 grid this alone
        // would produce >10,000,000 references (10x the old MAX_REFERENCES cap).
        for _ in 0..500 {
            let x0 = next() * 180.0 - 180.0;
            let y0 = next() * 90.0 - 90.0;
            let w = 150.0 + next() * 180.0;
            let h = 60.0 + next() * 100.0;
            boxes.push(Extent::new(x0, y0, (x0 + w).min(180.0), (y0 + h).min(90.0)));
        }
        // 6,000 tiny building-like boxes clustered across 20 cities, plus poles & antimeridian.
        let cities: Vec<(f64, f64)> = (0..20).map(|_| (next() * 340.0 - 170.0, next() * 160.0 - 80.0)).collect();
        for i in 0..6_000 {
            let (cx, cy) = cities[i % cities.len()];
            let x = cx + (next() - 0.5) * 0.5;
            let y = cy + (next() - 0.5) * 0.5;
            boxes.push(Extent::new(x, y, x + 0.0002, y + 0.0002));
        }
        // Poles, antimeridian, strays, empty, NaN, and non-finite extents.
        boxes.extend([
            Extent::new(-180.0, -90.0, -179.99, -89.99),
            Extent::new(179.99, 89.99, 180.0, 90.0),
            Extent::new(179.5, 10.0, 180.5, 10.5),
            Extent::new(-180.5, 10.0, -179.5, 10.5),
            Extent::EMPTY,
            Extent::new(f64::NAN, 0.0, 1.0, 1.0),
            Extent::new(f64::NEG_INFINITY, 45.0, f64::INFINITY, 46.0),
            Extent::new(1e300, -1e300, 1e300, -1e300),
        ]);

        let index = ExtentIndex::new(boxes.iter().copied());
        assert!(index.cell_size().is_some(), "huge + tiny layer must stay indexed without a reference cap");
        assert!(
            index.storage_bytes() < boxes.len() * 48,
            "storage {} bytes should scale linearly with {} features",
            index.storage_bytes(),
            boxes.len()
        );

        let mut queries: Vec<Extent> = vec![
            Extent::EMPTY,
            Extent::new(f64::NAN, 0.0, 1.0, 1.0),
            Extent::new(-180.0, -90.0, 180.0, 90.0),
            Extent::new(179.9, 89.9, 180.0, 90.0),
            Extent::new(-180.0, -90.0, -179.9, -89.9),
            Extent::new(179.6, 10.1, 180.1, 10.2),
            Extent::new(1e299, -1e301, 1e301, -1e299),
            Extent::new(f64::NEG_INFINITY, 45.5, -1000.0, 45.6),
            Extent::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::INFINITY),
        ];
        // Tiny point queries in cities and open ocean, plus random medium/huge queries.
        for &(cx, cy) in &cities {
            queries.push(Extent::new(cx, cy, cx + 0.001, cy + 0.001));
        }
        for _ in 0..200 {
            let x = next() * 360.0 - 180.0;
            let y = next() * 180.0 - 90.0;
            let s = if next() < 0.7 { next() * 0.05 } else { next() * 50.0 };
            queries.push(Extent::new(x, y, x + s, y + s));
        }

        let mut buf = Vec::new();
        let mut checked = Vec::new();
        for q in &queries {
            let expected: Vec<usize> = (0..boxes.len()).filter(|&i| boxes[i].intersects(q)).collect();
            index.candidates_into(q, &mut buf);
            assert!(buf.is_sorted_by(|a, b| a < b), "candidates must be strictly ascending: {q:?}");
            index.checked_candidates_into(q, &mut checked).unwrap();
            assert_eq!(checked, buf, "checked_candidates_into must equal candidates_into");
            let actual: Vec<usize> = buf.iter().copied().filter(|&i| boxes[i].intersects(q)).collect();
            assert_eq!(actual, expected, "oracle mismatch for query {q:?}");

            let mut any_seen = Vec::new();
            let mut dup = false;
            let mut seen_set = std::collections::HashSet::new();
            index.any_candidate(q, |i| {
                if !seen_set.insert(i) {
                    dup = true;
                }
                if boxes[i].intersects(q) {
                    any_seen.push(i);
                }
                false
            });
            assert!(!dup, "any_candidate visited a duplicate for {q:?}");
            any_seen.sort_unstable();
            assert_eq!(any_seen, expected, "any_candidate oracle mismatch for {q:?}");
        }

        // Size-banding keeps tiny leaves separate from the 500 huge boxes: a tiny query in open
        // space outside all cities should see far fewer than the 6,000 tiny boxes.
        let ocean = Extent::new(0.0, 0.0, 0.0001, 0.0001);
        let ocean_cands = index.candidates(&ocean);
        assert!(ocean_cands.len() < 600, "huge boxes should not pull tiny leaves into ocean query ({} cands)", ocean_cands.len());
    }

    /// Past the `memory::planned` feature allowance, the index falls back cleanly to exact linear
    /// queries without allocating a tree.
    #[test]
    fn packed_index_respects_planned_memory_budget() {
        let boxes: Vec<Extent> = (0..100).map(|i| Extent::new(f64::from(i), 0.0, f64::from(i) + 0.5, 0.5)).collect();
        let within = |limit: usize| ExtentIndex::build_within(boxes.iter().copied(), true, || Ok::<(), ()>(()), limit, || limit).unwrap();
        assert!(within(100).cell_size().is_some());
        let index = within(50);
        assert_eq!(index.storage_bytes(), 0);
        assert!(index.cell_size().is_none());
        let q = Extent::new(10.1, 0.1, 10.2, 0.2);
        assert_eq!(index.candidates(&q), (0..100).collect::<Vec<_>>());
        assert!(index.any_candidate(&q, |i| boxes[i].intersects(&q)));
    }

    /// 100 boxes, one of them infinite, so a stray.
    fn with_one_stray() -> Vec<Extent> {
        let mut boxes: Vec<Extent> = (0..100).map(|i| Extent::new(f64::from(i), 0.0, f64::from(i) + 0.5, 0.5)).collect();
        boxes[50] = Extent::new(f64::NEG_INFINITY, 0.0, f64::INFINITY, 0.5);
        boxes
    }

    /// The bytes 100 features take at [`BUILD_BYTES`] and the stray store's first four places.
    fn with_one_stray_bytes() -> usize {
        100 * BUILD_BYTES + 4 * std::mem::size_of::<(usize, Extent)>()
    }

    /// A stray counts against the allowance: a build whose features use all of it and whose strays
    /// would take more gives no tree.
    #[test]
    fn strays_count_against_the_whole_layer_allowance() {
        let boxes = with_one_stray();
        let within = |limit: usize| ExtentIndex::build_within(boxes.iter().copied(), true, || Ok::<(), ()>(()), limit, || limit).unwrap();
        let edge = with_one_stray_bytes().div_ceil(BUILD_BYTES);
        let index = within(edge);
        assert!(index.cell_size().is_some());
        assert_eq!(index.candidates(&Extent::new(10.1, 0.1, 10.2, 0.2)), [10, 50]);
        let index = within(edge - 1);
        assert!(index.cell_size().is_none());
        assert_eq!(index.candidates(&Extent::new(10.1, 0.1, 10.2, 0.2)).len(), 100);
    }

    #[test]
    fn strays_count_against_the_incremental_allowance() {
        let built = |boxes: &[Extent], bytes: usize| {
            let total = boxes.iter().fold(Extent::EMPTY, |t, e| t.union(e));
            let mut builder = ExtentIndexBuilder::new(total, boxes.len(), bytes);
            while !builder.step(boxes) {}
            builder.finish().cell_size().is_some()
        };
        let boxes = with_one_stray();
        assert!(built(&boxes, with_one_stray_bytes()));
        assert!(!built(&boxes, with_one_stray_bytes() - 1));
        let clean: Vec<Extent> = (0..100).map(|i| Extent::new(f64::from(i), 0.0, f64::from(i) + 0.5, 0.5)).collect();
        assert!(built(&clean, 100 * BUILD_BYTES));
        assert!(!built(&clean, 100 * BUILD_BYTES - 1));
    }

    /// Building a large index (> RADIX_THRESHOLD) looks at Cancel during both collection and
    /// subsequent sort/pack phases.
    #[test]
    fn packed_index_checks_cancel_during_radix_sort_and_packing() {
        let boxes: Vec<Extent> = (0..10_000)
            .map(|i| {
                let (x, y) = ((i % 100) as f64, (i / 100) as f64);
                Extent::new(x, y, x + 0.25, y + 0.25)
            })
            .collect();
        // Cancel right after collection finishes (10,000 looks in collection), during key/sort/pack.
        let cancel_sort = crate::control::Control::cancelled_at_look(10_005);
        let _guard = crate::control::install(Some(cancel_sort.clone()));
        let err = ExtentIndex::with_checks(boxes.iter().copied(), crate::control::check);
        assert!(err.is_err(), "cancel during radix sort/pack must stop the build");
        assert_eq!(cancel_sort.looked(), 10_005);
    }

    /// Past the most strays a query should look at, there's no tree, and every feature is a
    /// candidate.
    #[test]
    fn many_strays_give_every_feature() {
        let mut boxes: Vec<Extent> = (0..2000).map(|i| Extent::new(f64::from(i), 0.0, f64::from(i) + 0.5, 0.5)).collect();
        let infinite = |i: i32| Extent::new(f64::NEG_INFINITY, f64::from(i), f64::INFINITY, f64::from(i) + 0.5);
        boxes.extend((0..1000).map(infinite));
        assert!(ExtentIndex::new(boxes.iter().copied()).cell_size().is_some());
        boxes.extend((1000..1100).map(infinite));
        let index = ExtentIndex::new(boxes.iter().copied());
        assert!(index.cell_size().is_none());
        let q = Extent::new(10.1, 0.1, 10.2, 0.2);
        assert_eq!(index.candidates(&q), (0..boxes.len()).collect::<Vec<_>>());
    }

    #[test]
    fn hilbert_15_is_bijective_and_bounded() {
        let mut seen = std::collections::HashSet::new();
        for x in 0..64u16 {
            for y in 0..64u16 {
                let d = hilbert_15(x * 512 + 511, y * 512 + 511);
                assert!(d < (1u32 << 30));
                assert!(seen.insert(d), "collision at ({x}, {y})");
            }
        }
    }

    /// Every entry of [`HILBERT_STEP`] is used by the curve on a small grid in the corner (its
    /// leading bits zero), at both of the states the levels above leave it in: the curve there
    /// visits each cell once, and each step moves to a cell beside the last.
    #[test]
    fn hilbert_15_steps_to_a_neighbour() {
        for order in [5u32, 6] {
            let side = 1u16 << order;
            let mut at = vec![None; usize::from(side) * usize::from(side)];
            for x in 0..side {
                for y in 0..side {
                    let d = hilbert_15(x, y) as usize;
                    let place = at.get_mut(d).unwrap_or_else(|| panic!("({x}, {y}) is past the grid at order {order}"));
                    assert!(place.replace((x, y)).is_none(), "two cells at {d}, order {order}");
                }
            }
            for pair in at.windows(2) {
                let (Some((x0, y0)), Some((x1, y1))) = (pair[0], pair[1]) else { panic!("a gap in the curve at order {order}") };
                assert_eq!(x0.abs_diff(x1) + y0.abs_diff(y1), 1, "({x0}, {y0}) to ({x1}, {y1}) at order {order}");
            }
        }
    }
}
