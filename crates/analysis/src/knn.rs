//! Static 2D spatial index for k-nearest neighbour search in Kriging and IDW.
//!
//! Built once before the parallel row loop and shared read-only across row threads, using a
//! flat pre-order k-d tree with small leaves. Queries use the exact squared metric
//! `((p.x - q.x) * kx)^2 + (p.y - q.y)^2` (where `kx` is the row's east-west latitude factor
//! for geographic systems, or `1.0` for projected systems) and break distance ties
//! deterministically by the point's original index, matching brute-force search bit for bit.

use std::borrow::Cow;
use std::cmp::Ordering;

use rustgis_data::loss::{LossCode, Note};
use rustgis_data::raster::Raster;
use rustgis_geom::Coord;

/// Points per leaf: small enough that scanning a leaf is a tight sequential pass, large enough
/// that the node array is a small fraction of the points.
const LEAF_SIZE: usize = 16;

/// Maximum tree depth. Every split halves the subrange, so even `usize::MAX` points reach a leaf
/// within 60 splits; a fixed-size stack of 64 frames can never overflow.
const MAX_DEPTH: usize = 64;

/// How many points to scan between Cancel checks while counting non-finite inputs.
const FILTER_CHECK_EVERY: usize = 65_536;

/// A candidate neighbour returned by [`KnnIndex::nearest`], ordered by squared distance then
/// original point index.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Candidate {
    pub(crate) d2: f64,
    pub(crate) index: usize,
}

#[inline(always)]
pub(crate) fn cmp_candidate(a: &Candidate, b: &Candidate) -> Ordering {
    a.d2.total_cmp(&b.d2).then_with(|| a.index.cmp(&b.index))
}

/// Finite sample points kept from an input slice, along with counts of any dropped non-finite
/// points so callers can report them without copying clean inputs.
pub(crate) struct FinitePoints<'a> {
    pub(crate) points: Cow<'a, [(Coord, f64)]>,
    pub(crate) total: usize,
    /// Input points left out because their value is not finite.
    pub(crate) bad_value: usize,
    /// Input points left out because their coordinate is not finite (with a finite value).
    pub(crate) bad_place: usize,
}

impl<'a> FinitePoints<'a> {
    /// Records coded loss notices on `raster` for any non-finite points left out. Clean inputs
    /// add no notes.
    pub(crate) fn push_losses(&self, raster: &mut Raster) {
        if self.bad_value > 0 {
            raster.lost.push(Note::loss(
                LossCode::DroppedFeature,
                format!("{} of {} point(s) left out: their value is not a finite number", self.bad_value, self.total),
            ));
        }
        if self.bad_place > 0 {
            raster.lost.push(Note::loss(
                LossCode::DroppedGeometry,
                format!("{} of {} point(s) left out: a coordinate is not a finite number", self.bad_place, self.total),
            ));
        }
    }

    /// Bytes held by the filtered copy of the points, kept while the index and rows run; nothing
    /// when every point was finite and the input is borrowed.
    pub(crate) fn retained_bytes(&self) -> usize {
        match &self.points {
            Cow::Borrowed(_) => 0,
            Cow::Owned(v) => v.len().saturating_mul(std::mem::size_of::<(Coord, f64)>()),
        }
    }

    /// Plain summary of left-out points for an error when too few finite points remain, or `None`
    /// when every input point was finite.
    pub(crate) fn left_out_summary(&self) -> Option<String> {
        let mut parts = Vec::new();
        if self.bad_value > 0 {
            parts.push(format!("{} whose value isn't a number", self.bad_value));
        }
        if self.bad_place > 0 {
            parts.push(format!("{} coordinate(s) that aren't numbers", self.bad_place));
        }
        (!parts.is_empty()).then(|| format!("{} left out", parts.join(", ")))
    }
}

/// Filters `(Coord, f64)` points to those with finite coordinates and values.
///
/// Borrows `points` with zero allocation when every point is already finite (the common case for
/// callers such as `tools.rs` that have already filtered and reported bad features).
///
/// A copy is refused before it is made when it alone is more than `budget` bytes; the caller
/// counts it again with the index it builds.
pub(crate) fn filter_finite_points(points: &[(Coord, f64)], budget: usize) -> Result<FinitePoints<'_>, String> {
    let mut bad_value = 0usize;
    let mut bad_place = 0usize;
    for (i, (p, v)) in points.iter().enumerate() {
        if i > 0 && i % FILTER_CHECK_EVERY == 0 {
            crate::control::check()?;
        }
        if !v.is_finite() {
            bad_value += 1;
        } else if !p.is_finite() {
            bad_place += 1;
        }
    }
    let total = points.len();
    if bad_value == 0 && bad_place == 0 {
        return Ok(FinitePoints { points: Cow::Borrowed(points), total, bad_value: 0, bad_place: 0 });
    }
    let kept = total.saturating_sub(bad_value.saturating_add(bad_place));
    let bytes = kept.saturating_mul(std::mem::size_of::<(Coord, f64)>());
    if bytes > budget {
        return Err(rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(format!(
            "not enough memory to copy the {kept} finite points (needs about {} MiB, more than this computer's {} MiB scratch budget); filter or clip the points first",
            bytes.div_ceil(1 << 20),
            budget / (1 << 20),
        )));
    }
    let mut filtered = Vec::new();
    filtered.try_reserve_exact(kept).map_err(|_| format!("not enough memory to filter {total} points"))?;
    for (i, &(p, v)) in points.iter().enumerate() {
        if i > 0 && i % FILTER_CHECK_EVERY == 0 {
            crate::control::check()?;
        }
        if v.is_finite() && p.is_finite() {
            filtered.push((p, v));
        }
    }
    Ok(FinitePoints { points: Cow::Owned(filtered), total, bad_value, bad_place })
}

#[derive(Clone, Copy, Debug)]
struct PointEntry {
    x: f64,
    y: f64,
    index: usize,
}

/// Pre-order k-d tree node. For splits, the left child is always at `node_index + 1` and the
/// right child is at `right`.
#[derive(Clone, Copy, Debug)]
enum Node {
    Leaf { start: usize, len: usize },
    SplitX { split: f64, right: usize },
    SplitY { split: f64, right: usize },
}

/// Conservative upper bound on the node count of a [`KnnIndex`] over `n` points.
/// Every leaf holds at least `LEAF_SIZE / 2` points once `n > LEAF_SIZE`, so a full binary tree
/// holds at most `2 * (n / (LEAF_SIZE / 2))` nodes.
pub(crate) fn max_nodes(n: usize) -> usize {
    (n / (LEAF_SIZE / 2)).saturating_mul(2).max(1)
}

/// Estimated heap memory (bytes) held by a [`KnnIndex`] over `n` points.
pub(crate) fn index_bytes(n: usize) -> usize {
    let per_node = std::mem::size_of::<Node>().saturating_add(std::mem::size_of::<usize>());
    n.saturating_mul(std::mem::size_of::<PointEntry>()).saturating_add(max_nodes(n).saturating_mul(per_node))
}

/// Estimated tree depth for `n` points.
fn tree_depth(n: usize) -> usize {
    let leaves = n.div_ceil(LEAF_SIZE).max(1);
    (usize::BITS - leaves.leading_zeros()) as usize
}

/// Conservative per-cell work estimate for a `k`-nearest query over `n` points, bounded above by
/// a full scan (`n`).
pub(crate) fn query_work(n: usize, k: usize) -> usize {
    n.min(k.saturating_add(LEAF_SIZE).saturating_mul(tree_depth(n).saturating_add(1)))
}

/// Static read-only 2D k-d tree over finite points, safe to share across worker threads.
pub(crate) struct KnnIndex {
    entries: Vec<PointEntry>,
    nodes: Vec<Node>,
    /// The smallest original point index under each node (parallel to `nodes`), so a subtree whose
    /// lower bound only ties the k-th distance is skipped when none of its points can win the tie.
    first: Vec<usize>,
}

/// Whether a subtree with lower bound `lower_d2` and smallest point index `first` can hold no
/// point that beats `worst` under [`cmp_candidate`]. Exact ties are kept only when the subtree
/// holds a smaller index, so many coincident points don't force a scan of every one of them.
#[inline(always)]
fn beyond(lower_d2: f64, first: usize, worst: &Candidate) -> bool {
    lower_d2 > worst.d2 || (lower_d2 == worst.d2 && first > worst.index)
}

struct BuildTask {
    start: usize,
    len: usize,
    patch_right: Option<usize>,
    depth: usize,
}

impl KnnIndex {
    /// Builds a k-d tree over `points` (all finite), refusing before allocating if its estimated
    /// memory exceeds `budget`. Cancel is looked at between nodes; one node's work (copying the
    /// entries, or a node's span scan and median partition) is a linear pass over its points
    /// without a check, a few milliseconds a million points. The build is not counted in the
    /// callers' work caps: it is the same at any cell size, and about `n · log2(n / 16)` steps.
    pub(crate) fn build_with_budget(points: &[(Coord, f64)], budget: usize) -> Result<Self, String> {
        let n = points.len();
        let bytes = index_bytes(n);
        if bytes > budget {
            return Err(rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(format!(
                "not enough memory to index {n} points (needs about {} MiB, more than this computer's {} MiB scratch budget); filter or clip the points first",
                bytes.div_ceil(1 << 20),
                budget / (1 << 20),
            )));
        }
        if n == 0 {
            return Ok(Self { entries: Vec::new(), nodes: Vec::new(), first: Vec::new() });
        }

        let mut entries = Vec::new();
        entries.try_reserve_exact(n).map_err(|_| format!("not enough memory to index {n} points"))?;
        for (index, (p, _)) in points.iter().enumerate() {
            entries.push(PointEntry { x: p.x, y: p.y, index });
        }

        let mut nodes = Vec::new();
        nodes.try_reserve_exact(max_nodes(n)).map_err(|_| format!("not enough memory to index {n} points"))?;
        let mut first = Vec::new();
        first.try_reserve_exact(max_nodes(n)).map_err(|_| format!("not enough memory to index {n} points"))?;

        let mut stack = Vec::with_capacity(MAX_DEPTH);
        stack.push(BuildTask { start: 0, len: n, patch_right: None, depth: 0 });
        let mut pace = crate::control::Pace::default();

        while let Some(task) = stack.pop() {
            if pace.stop(task.len) {
                return Err(crate::control::CANCELLED.into());
            }
            let node_idx = nodes.len();
            if let Some(parent) = task.patch_right
                && let Some(Node::SplitX { right, .. } | Node::SplitY { right, .. }) = nodes.get_mut(parent)
            {
                *right = node_idx;
            }
            let Some(slice) = entries.get_mut(task.start..task.start + task.len) else {
                nodes.push(Node::Leaf { start: task.start, len: 0 });
                first.push(usize::MAX);
                continue;
            };
            if task.len <= LEAF_SIZE || task.depth + 1 >= MAX_DEPTH {
                nodes.push(Node::Leaf { start: task.start, len: task.len });
                first.push(slice.iter().map(|p| p.index).min().unwrap_or(usize::MAX));
                continue;
            }
            let (mut min_x, mut max_x) = (f64::INFINITY, f64::NEG_INFINITY);
            let (mut min_y, mut max_y) = (f64::INFINITY, f64::NEG_INFINITY);
            let mut min_index = usize::MAX;
            for p in slice.iter() {
                min_index = min_index.min(p.index);
                if p.x < min_x {
                    min_x = p.x;
                }
                if p.x > max_x {
                    max_x = p.x;
                }
                if p.y < min_y {
                    min_y = p.y;
                }
                if p.y > max_y {
                    max_y = p.y;
                }
            }
            // Halve before subtracting so extreme finite coordinates (up to ±f64::MAX) never overflow.
            let span_x = max_x * 0.5 - min_x * 0.5;
            let span_y = max_y * 0.5 - min_y * 0.5;
            let split_x =
                if span_x.is_finite() && span_y.is_finite() && span_x != span_y { span_x > span_y } else { task.depth.is_multiple_of(2) };

            let mid = task.len / 2;
            if split_x {
                slice.select_nth_unstable_by(mid, |a, b| a.x.total_cmp(&b.x).then_with(|| a.index.cmp(&b.index)));
            } else {
                slice.select_nth_unstable_by(mid, |a, b| a.y.total_cmp(&b.y).then_with(|| a.index.cmp(&b.index)));
            }
            let split = slice.get(mid).map_or(0.0, |p| if split_x { p.x } else { p.y });

            if split_x {
                nodes.push(Node::SplitX { split, right: 0 });
            } else {
                nodes.push(Node::SplitY { split, right: 0 });
            }
            first.push(min_index);

            // Push right first so left is popped next and lands at `node_idx + 1` (pre-order).
            stack.push(BuildTask { start: task.start + mid, len: task.len - mid, patch_right: Some(node_idx), depth: task.depth + 1 });
            stack.push(BuildTask { start: task.start, len: mid, patch_right: None, depth: task.depth + 1 });
        }

        Ok(Self { entries, nodes, first })
    }

    /// Finds the `k` nearest points to `query` under squared distance
    /// `((p.x - query.x) * kx)^2 + (p.y - query.y)^2`, writing them into `out` sorted ascending
    /// by `(d2, index)`. Returns the number of points and tree nodes visited (at least 1).
    pub(crate) fn nearest(&self, query: Coord, kx: f64, k: usize, out: &mut Vec<Candidate>) -> usize {
        self.nearest_in::<MAX_DEPTH>(query, kx, k, out)
    }

    /// [`Self::nearest`] with a stack of `STACK` frames, so tests can make one overflow.
    fn nearest_in<const STACK: usize>(&self, query: Coord, kx: f64, k: usize, out: &mut Vec<Candidate>) -> usize {
        out.clear();
        let k = k.min(self.entries.len());
        if k == 0 || self.nodes.is_empty() {
            return 1;
        }

        #[derive(Clone, Copy)]
        struct Frame {
            node: usize,
            dx_min: f64,
            dy_min: f64,
            lower_d2: f64,
        }

        // A node at depth d leaves at most d pending far frames and itself; splits stop at depth
        // MAX_DEPTH - 2, so at most MAX_DEPTH frames are ever held. Should that bound move, a frame
        // that doesn't fit is not skipped: the query scans every point instead.
        let mut stack = [Frame { node: 0, dx_min: 0.0, dy_min: 0.0, lower_d2: 0.0 }; STACK];
        let mut sp = 1usize;
        let mut visited = 0usize;
        let mut overflowed = false;

        while sp > 0 {
            sp -= 1;
            let Some(&frame) = stack.get(sp) else {
                break;
            };
            // Re-check lower bound on pop: the k-th distance may have shrunk while visiting the near subtree.
            // An exact tie is kept while the subtree holds a smaller index, so tie-breaking by original
            // index matches brute force.
            if out.len() == k
                && let Some(worst) = out.first()
                && beyond(frame.lower_d2, self.first.get(frame.node).copied().unwrap_or(0), worst)
            {
                continue;
            }
            let Some(&node) = self.nodes.get(frame.node) else {
                continue;
            };
            match node {
                Node::Leaf { start, len } => {
                    visited = visited.saturating_add(len);
                    let Some(slice) = self.entries.get(start..start + len) else {
                        continue;
                    };
                    let mut worst_d2 = if out.len() == k { out.first().map_or(f64::INFINITY, |c| c.d2) } else { f64::INFINITY };
                    for p in slice {
                        let dx = (p.x - query.x) * kx;
                        let dy = p.y - query.y;
                        let d2 = dx * dx + dy * dy;
                        if out.len() < k {
                            out.push(Candidate { d2, index: p.index });
                            if out.len() == k {
                                build_max_heap(out);
                                worst_d2 = out.first().map_or(f64::INFINITY, |c| c.d2);
                            }
                        } else if d2 <= worst_d2 || worst_d2.is_nan() {
                            let cand = Candidate { d2, index: p.index };
                            if let Some(worst) = out.first_mut()
                                && cmp_candidate(&cand, worst).is_lt()
                            {
                                *worst = cand;
                                sift_down(out, 0);
                                worst_d2 = out.first().map_or(f64::INFINITY, |c| c.d2);
                            }
                        }
                    }
                }
                Node::SplitX { split, right } => {
                    visited = visited.saturating_add(1);
                    let left = frame.node + 1;
                    let (near, far) = if query.x <= split { (left, right) } else { (right, left) };
                    // Guard `kx == 0.0` so `inf * 0.0` never produces NaN for huge coordinate spans.
                    let plane_d = if kx == 0.0 { 0.0 } else { ((split - query.x) * kx).abs() };
                    let far_dx = frame.dx_min.max(plane_d);
                    let far_lower = far_dx * far_dx + frame.dy_min * frame.dy_min;
                    let far_first = self.first.get(far).copied().unwrap_or(0);
                    let prune_far = out.len() == k && out.first().is_some_and(|worst| beyond(far_lower, far_first, worst));
                    if !prune_far {
                        match stack.get_mut(sp) {
                            Some(slot) => {
                                *slot = Frame { node: far, dx_min: far_dx, dy_min: frame.dy_min, lower_d2: far_lower };
                                sp += 1;
                            }
                            None => overflowed = true,
                        }
                    }
                    match stack.get_mut(sp) {
                        Some(slot) => {
                            *slot = Frame { node: near, dx_min: frame.dx_min, dy_min: frame.dy_min, lower_d2: frame.lower_d2 };
                            sp += 1;
                        }
                        None => overflowed = true,
                    }
                }
                Node::SplitY { split, right } => {
                    visited = visited.saturating_add(1);
                    let left = frame.node + 1;
                    let (near, far) = if query.y <= split { (left, right) } else { (right, left) };
                    let plane_d = (split - query.y).abs();
                    let far_dy = frame.dy_min.max(plane_d);
                    let far_lower = frame.dx_min * frame.dx_min + far_dy * far_dy;
                    let far_first = self.first.get(far).copied().unwrap_or(0);
                    let prune_far = out.len() == k && out.first().is_some_and(|worst| beyond(far_lower, far_first, worst));
                    if !prune_far {
                        match stack.get_mut(sp) {
                            Some(slot) => {
                                *slot = Frame { node: far, dx_min: frame.dx_min, dy_min: far_dy, lower_d2: far_lower };
                                sp += 1;
                            }
                            None => overflowed = true,
                        }
                    }
                    match stack.get_mut(sp) {
                        Some(slot) => {
                            *slot = Frame { node: near, dx_min: frame.dx_min, dy_min: frame.dy_min, lower_d2: frame.lower_d2 };
                            sp += 1;
                        }
                        None => overflowed = true,
                    }
                }
            }
        }

        if overflowed {
            return self.scan_all(query, kx, k, out);
        }
        out.sort_unstable_by(cmp_candidate);
        visited.max(1)
    }

    /// Calls `visit` with the original index of every point whose squared distance to `query`,
    /// `((p.x - query.x) * kx)^2 + (p.y - query.y)^2`, is at most `r2`, a point exactly at the
    /// distance included. The order is the tree's, the same for the same query on any thread, so a
    /// sum taken in it is too. Nothing is kept per query, so a band holding every point costs time
    /// and no memory. Returns the number of points and tree nodes visited (at least 1), or `None`
    /// when the tree is deeper than the query's stack, which a tree built here never is (its depth
    /// is bounded by `MAX_DEPTH`); `visit` may then have been called for some of the points.
    pub(crate) fn within(&self, query: Coord, kx: f64, r2: f64, visit: &mut impl FnMut(usize)) -> Option<usize> {
        self.within_in::<MAX_DEPTH>(query, kx, r2, visit)
    }

    /// [`Self::within`] with a stack of `STACK` frames, so tests can make one overflow.
    fn within_in<const STACK: usize>(&self, query: Coord, kx: f64, r2: f64, visit: &mut impl FnMut(usize)) -> Option<usize> {
        if self.nodes.is_empty() {
            return Some(1);
        }

        #[derive(Clone, Copy)]
        struct Frame {
            node: usize,
            dx_min: f64,
            dy_min: f64,
        }

        let mut stack = [Frame { node: 0, dx_min: 0.0, dy_min: 0.0 }; STACK];
        let mut sp = 1usize;
        let mut visited = 0usize;

        while sp > 0 {
            sp -= 1;
            let &frame = stack.get(sp)?;
            let &node = self.nodes.get(frame.node)?;
            match node {
                Node::Leaf { start, len } => {
                    visited = visited.saturating_add(len);
                    for p in self.entries.get(start..start + len)? {
                        let dx = (p.x - query.x) * kx;
                        let dy = p.y - query.y;
                        if dx * dx + dy * dy <= r2 {
                            visit(p.index);
                        }
                    }
                }
                Node::SplitX { split, right } | Node::SplitY { split, right } => {
                    visited = visited.saturating_add(1);
                    let on_x = matches!(node, Node::SplitX { .. });
                    let left = frame.node + 1;
                    let at = if on_x { query.x } else { query.y };
                    let (near, far) = if at <= split { (left, right) } else { (right, left) };
                    // Guard `kx == 0.0` so `inf * 0.0` never produces NaN for huge coordinate spans.
                    let plane_d = if on_x && kx == 0.0 { 0.0 } else { ((split - at) * if on_x { kx } else { 1.0 }).abs() };
                    let far_frame = if on_x {
                        Frame { node: far, dx_min: frame.dx_min.max(plane_d), dy_min: frame.dy_min }
                    } else {
                        Frame { node: far, dx_min: frame.dx_min, dy_min: frame.dy_min.max(plane_d) }
                    };
                    // The far side holds a point in the band only when its box reaches it.
                    if far_frame.dx_min * far_frame.dx_min + far_frame.dy_min * far_frame.dy_min <= r2 {
                        *stack.get_mut(sp)? = far_frame;
                        sp += 1;
                    }
                    *stack.get_mut(sp)? = Frame { node: near, dx_min: frame.dx_min, dy_min: frame.dy_min };
                    sp += 1;
                }
            }
        }
        Some(visited.max(1))
    }

    /// The `k` nearest by testing every point, as [`Self::nearest`] orders them: its answer when
    /// the tree is deeper than its stack.
    fn scan_all(&self, query: Coord, kx: f64, k: usize, out: &mut Vec<Candidate>) -> usize {
        out.clear();
        for p in &self.entries {
            let dx = (p.x - query.x) * kx;
            let dy = p.y - query.y;
            let cand = Candidate { d2: dx * dx + dy * dy, index: p.index };
            if out.len() < k {
                out.push(cand);
                if out.len() == k {
                    build_max_heap(out);
                }
            } else if let Some(worst) = out.first_mut()
                && cmp_candidate(&cand, worst).is_lt()
            {
                *worst = cand;
                sift_down(out, 0);
            }
        }
        out.sort_unstable_by(cmp_candidate);
        self.entries.len().max(1)
    }
}

/// Rearranges `heap` into a binary max-heap ordered by [`cmp_candidate`] (worst candidate at 0).
fn build_max_heap(heap: &mut [Candidate]) {
    for i in (0..heap.len() / 2).rev() {
        sift_down(heap, i);
    }
}

/// Restores the max-heap property from `i` downwards.
fn sift_down(heap: &mut [Candidate], mut i: usize) {
    let len = heap.len();
    loop {
        let left = i * 2 + 1;
        if left >= len {
            break;
        }
        let right = left + 1;
        let mut largest = i;
        if let (Some(l), Some(cur)) = (heap.get(left), heap.get(largest))
            && cmp_candidate(l, cur).is_gt()
        {
            largest = left;
        }
        if right < len
            && let (Some(r), Some(cur)) = (heap.get(right), heap.get(largest))
            && cmp_candidate(r, cur).is_gt()
        {
            largest = right;
        }
        if largest == i {
            break;
        }
        heap.swap(i, largest);
        i = largest;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Brute-force reference with the exact same metric and `(d2, index)` tie-breaking.
    fn brute_force(points: &[(Coord, f64)], query: Coord, kx: f64, k: usize) -> Vec<Candidate> {
        let mut all: Vec<Candidate> = points
            .iter()
            .enumerate()
            .map(|(index, (p, _))| {
                let dx = (p.x - query.x) * kx;
                let dy = p.y - query.y;
                Candidate { d2: dx * dx + dy * dy, index }
            })
            .collect();
        all.sort_by(cmp_candidate);
        all.truncate(k);
        all
    }

    /// The full scan a query falls back on past its stack gives what the tree search does.
    #[test]
    fn the_full_scan_matches_brute_force() {
        let points: Vec<(Coord, f64)> = (0..200).map(|i| (Coord::new(f64::from(i % 17) * 0.7, f64::from(i / 17) * 1.3), 0.0)).collect();
        let index = KnnIndex::build_with_budget(&points, usize::MAX).unwrap();
        let mut got = Vec::new();
        for (q, k) in [(Coord::new(3.1, 4.2), 1), (Coord::new(-5.0, 20.0), 7), (Coord::new(6.0, 6.0), 200), (Coord::new(0.0, 0.0), 500)] {
            index.scan_all(q, 0.8, k.min(points.len()), &mut got);
            assert_eq!(got, brute_force(&points, q, 0.8, k), "q={q:?} k={k}");
        }
    }

    /// A query whose stack overflows falls back on the full scan and still gives brute force's answer.
    #[test]
    fn a_query_past_its_stack_matches_brute_force() {
        let points: Vec<(Coord, f64)> = (0..200).map(|i| (Coord::new(f64::from(i % 17) * 0.7, f64::from(i / 17) * 1.3), 0.0)).collect();
        let index = KnnIndex::build_with_budget(&points, usize::MAX).unwrap();
        let mut got = Vec::new();
        for (q, k) in [(Coord::new(3.1, 4.2), 1), (Coord::new(-5.0, 20.0), 7), (Coord::new(6.0, 6.0), 200)] {
            let visited = index.nearest_in::<2>(q, 0.8, k, &mut got);
            assert_eq!(visited, points.len(), "the scan ran: q={q:?} k={k}");
            assert_eq!(got, brute_force(&points, q, 0.8, k), "q={q:?} k={k}");
        }
    }

    fn assert_matches_brute_force(points: &[(Coord, f64)], queries: &[Coord], kxs: &[f64], ks: &[usize], label: &str) {
        let index = KnnIndex::build_with_budget(points, usize::MAX).unwrap();
        let mut got = Vec::new();
        for &kx in kxs {
            for &q in queries {
                for &k in ks {
                    index.nearest(q, kx, k, &mut got);
                    let want = brute_force(points, q, kx, k);
                    assert_eq!(got.len(), want.len(), "{label}: kx={kx} q={q:?} k={k}");
                    for (a, b) in got.iter().zip(&want) {
                        assert_eq!(a.index, b.index, "{label}: kx={kx} q={q:?} k={k} got={got:?} want={want:?}");
                        assert_eq!(a.d2.to_bits(), b.d2.to_bits(), "{label}: kx={kx} q={q:?} k={k}");
                    }
                }
            }
        }
    }

    #[test]
    fn random_and_geographic_kx_match_brute_force() {
        // Deterministic LCG point set across a mid/high latitude box.
        let mut seed = 0x5EED_1234_u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 11) as f64) / ((1u64 << 53) as f64)
        };
        let points: Vec<(Coord, f64)> = (0..500).map(|i| (Coord::new(next() * 20.0 - 10.0, 50.0 + next() * 35.0), i as f64)).collect();
        let queries: Vec<Coord> = (0..60)
            .map(|_| Coord::new(next() * 24.0 - 12.0, 48.0 + next() * 40.0))
            .chain([Coord::new(-100.0, 0.0), Coord::new(50.0, 89.5)])
            .collect();
        assert_matches_brute_force(&points, &queries, &[1.0, 0.5, 0.05, 1e-6, 0.0, -0.5], &[1, 2, 5, 12, 32, 500], "random");
    }

    /// Brute force: the indices of the points within `r2` of `query`, by the metric of the index.
    fn brute_within(points: &[(Coord, f64)], query: Coord, kx: f64, r2: f64) -> Vec<usize> {
        points
            .iter()
            .enumerate()
            .filter(|(_, (p, _))| {
                let dx = (p.x - query.x) * kx;
                let dy = p.y - query.y;
                dx * dx + dy * dy <= r2
            })
            .map(|(i, _)| i)
            .collect()
    }

    fn found_within(index: &KnnIndex, query: Coord, kx: f64, r2: f64) -> (Vec<usize>, usize) {
        let mut got = Vec::new();
        let visited = index.within(query, kx, r2, &mut |i| got.push(i)).expect("a tree built here fits the stack");
        let mut sorted = got.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), got.len(), "a point was visited twice: q={query:?} r2={r2}");
        (sorted, visited)
    }

    #[test]
    fn within_matches_brute_force_for_random_and_geographic_kx() {
        let mut seed = 0xBA4D_5EED_u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 11) as f64) / ((1u64 << 53) as f64)
        };
        let points: Vec<(Coord, f64)> = (0..500).map(|i| (Coord::new(next() * 20.0 - 10.0, 50.0 + next() * 35.0), i as f64)).collect();
        let index = KnnIndex::build_with_budget(&points, usize::MAX).unwrap();
        let queries: Vec<Coord> =
            (0..40).map(|_| Coord::new(next() * 24.0 - 12.0, 48.0 + next() * 40.0)).chain([Coord::new(50.0, 89.5)]).collect();
        for kx in [1.0, 0.5, 0.05, 1e-6, 0.0, -0.5] {
            for &q in &queries {
                for r2 in [0.0, 0.01, 0.5, 4.0, 90.0, 1e6, f64::INFINITY] {
                    let (got, visited) = found_within(&index, q, kx, r2);
                    assert_eq!(got, brute_within(&points, q, kx, r2), "kx={kx} q={q:?} r2={r2}");
                    assert!(visited >= 1 && visited <= points.len() + index.nodes.len(), "visited {visited}");
                }
            }
        }
    }

    /// A point exactly at the distance is in the band, and so are the points on the query's own place.
    #[test]
    fn within_includes_the_boundary_and_coincident_points() {
        let mut points: Vec<(Coord, f64)> =
            (0..8).flat_map(|x| (0..8).map(move |y| (Coord::new(f64::from(x), f64::from(y)), 0.0))).collect();
        points.extend([(Coord::new(3.0, 3.0), 1.0), (Coord::new(3.0, 3.0), 2.0)]);
        let index = KnnIndex::build_with_budget(&points, usize::MAX).unwrap();
        // From (3, 3), the four points at distance 1 and the three at (3, 3) itself: 3 + 4.
        let (got, _) = found_within(&index, Coord::new(3.0, 3.0), 1.0, 1.0);
        assert_eq!(got.len(), 7, "{got:?}");
        assert_eq!(got, brute_within(&points, Coord::new(3.0, 3.0), 1.0, 1.0));
        // Just under the distance leaves the four out.
        let (got, _) = found_within(&index, Coord::new(3.0, 3.0), 1.0, 1.0 - 1e-12);
        assert_eq!(got.len(), 3, "{got:?}");
    }

    #[test]
    fn within_on_an_empty_index_visits_nothing() {
        let index = KnnIndex::build_with_budget(&[], usize::MAX).unwrap();
        let (got, visited) = found_within(&index, Coord::new(0.0, 0.0), 1.0, 10.0);
        assert!(got.is_empty());
        assert_eq!(visited, 1);
    }

    /// A tree deeper than the query's stack is said (`None`), never answered by skipping a side.
    #[test]
    fn within_past_its_stack_says_so() {
        let points: Vec<(Coord, f64)> = (0..200).map(|i| (Coord::new(f64::from(i % 17) * 0.7, f64::from(i / 17) * 1.3), 0.0)).collect();
        let index = KnnIndex::build_with_budget(&points, usize::MAX).unwrap();
        assert!(index.within_in::<2>(Coord::new(6.0, 6.0), 1.0, 1e9, &mut |_| {}).is_none());
        assert!(index.within_in::<MAX_DEPTH>(Coord::new(6.0, 6.0), 1.0, 1e9, &mut |_| {}).is_some());
    }

    #[test]
    fn ties_and_duplicates_match_brute_force() {
        // Regular integer grid creates many exact distance ties; duplicates sit at the same coord.
        let mut points = Vec::new();
        for x in 0..8 {
            for y in 0..8 {
                points.push((Coord::new(x as f64, y as f64), (x * 10 + y) as f64));
                if (x + y) % 3 == 0 {
                    points.push((Coord::new(x as f64, y as f64), (x * 10 + y) as f64 + 0.5));
                }
            }
        }
        let queries = vec![Coord::new(3.5, 3.5), Coord::new(3.0, 3.0), Coord::new(0.0, 0.0), Coord::new(7.0, 7.0), Coord::new(-5.0, 3.5)];
        assert_matches_brute_force(&points, &queries, &[1.0, 0.5, 0.25], &[1, 3, 4, 8, 12, points.len()], "ties");
    }

    #[test]
    fn all_points_coincident_and_collinear_match_brute_force() {
        // All points at the exact same place (single bucket / zero span).
        let same: Vec<(Coord, f64)> = (0..100).map(|i| (Coord::new(42.0, -7.5), i as f64)).collect();
        assert_matches_brute_force(
            &same,
            &[Coord::new(42.0, -7.5), Coord::new(0.0, 0.0)],
            &[1.0, 0.2],
            &[1, 12, 50, 100],
            "all coincident",
        );

        // Points on one vertical line (zero x span) and one horizontal line (zero y span).
        let vertical: Vec<(Coord, f64)> = (0..80).map(|i| (Coord::new(5.0, i as f64 * 0.25), i as f64)).collect();
        assert_matches_brute_force(
            &vertical,
            &[Coord::new(5.0, 10.1), Coord::new(100.0, 3.0)],
            &[1.0, 0.1],
            &[1, 6, 12, 80],
            "vertical line",
        );
    }

    #[test]
    fn many_coincident_points_are_not_all_scanned() {
        // Records geocoded to one centroid: every subtree of the cluster ties the k-th distance.
        let mut points: Vec<(Coord, f64)> = (0..20_000).map(|i| (Coord::new(5.0, 5.0), i as f64)).collect();
        points.extend((0..50).map(|i| (Coord::new(i as f64 * 0.3, 9.0), i as f64)));
        let index = KnnIndex::build_with_budget(&points, usize::MAX).unwrap();
        let mut got = Vec::new();
        for (q, kx) in [(Coord::new(0.0, 0.0), 1.0), (Coord::new(5.0, 5.0), 1.0), (Coord::new(7.0, 2.0), 0.6)] {
            let visited = index.nearest(q, kx, 12, &mut got);
            assert!(visited < 5_000, "visited {visited} of {} points at {q:?}", points.len());
            let want = brute_force(&points, q, kx, 12);
            assert!(got.iter().map(|c| (c.index, c.d2.to_bits())).eq(want.iter().map(|c| (c.index, c.d2.to_bits()))), "{q:?}");
        }
    }

    #[test]
    fn far_apart_and_clustered_with_outliers_match_brute_force() {
        // Tight cluster around (0, 0) plus extreme far-apart outliers.
        let mut points: Vec<(Coord, f64)> =
            (0..150).map(|i| (Coord::new((i % 15) as f64 * 1e-4, (i / 15) as f64 * 1e-4), i as f64)).collect();
        points.push((Coord::new(1e6, 1e6), 999.0));
        points.push((Coord::new(-1e6, -1e6), -999.0));
        points.push((Coord::new(1e150, 0.0), 1.0));
        points.push((Coord::new(-1e150, 0.0), 2.0));

        let queries = vec![Coord::new(0.0005, 0.0005), Coord::new(1e6, 1e6), Coord::new(5e5, 5e5), Coord::new(0.0, 0.0)];
        assert_matches_brute_force(&points, &queries, &[1.0, 0.3], &[1, 4, 12, points.len()], "clustered + outliers");
    }

    #[test]
    fn budget_refusal_stops_before_allocating() {
        let pts: Vec<(Coord, f64)> = (0..100).map(|i| (Coord::new(i as f64, 0.0), i as f64)).collect();
        let needed = index_bytes(pts.len());
        let err = KnnIndex::build_with_budget(&pts, needed - 1).err().expect("should refuse over budget");
        assert_eq!(rustgis_data::error::ErrorCode::from_message(&err), Some(rustgis_data::error::ErrorCode::MemoryBudgetExceeded));
        assert!(err.contains("not enough memory to index 100 points"), "{err}");
        assert!(KnnIndex::build_with_budget(&pts, needed).is_ok());
    }

    #[test]
    fn filter_finite_borrows_clean_and_counts_non_finite() {
        let clean = vec![(Coord::new(0.0, 1.0), 2.0), (Coord::new(3.0, 4.0), 5.0)];
        let got = filter_finite_points(&clean, usize::MAX).unwrap();
        assert!(matches!(got.points, Cow::Borrowed(_)));
        assert_eq!((got.bad_value, got.bad_place), (0, 0));
        assert!(got.left_out_summary().is_none());

        let dirty = vec![
            (Coord::new(0.0, 1.0), 2.0),
            (Coord::new(f64::NAN, 1.0), 3.0),
            (Coord::new(2.0, f64::INFINITY), 4.0),
            (Coord::new(3.0, 4.0), f64::NAN),
            (Coord::new(f64::NAN, f64::NAN), f64::NEG_INFINITY),
            (Coord::new(5.0, 6.0), 7.0),
        ];
        let got = filter_finite_points(&dirty, usize::MAX).unwrap();
        assert!(matches!(got.points, Cow::Owned(_)));
        assert_eq!(got.points.len(), 2);
        assert_eq!(got.bad_value, 2);
        assert_eq!(got.bad_place, 2);
        assert!(got.left_out_summary().is_some());
        // Refused before the copy is made when it alone passes the budget.
        let err = filter_finite_points(&dirty, 2 * std::mem::size_of::<(Coord, f64)>() - 1).err().unwrap_or_default();
        assert_eq!(rustgis_data::error::ErrorCode::from_message(&err), Some(rustgis_data::error::ErrorCode::MemoryBudgetExceeded));
        assert!(err.contains("not enough memory to copy the 2 finite points"), "{err}");
        assert!(filter_finite_points(&dirty, 2 * std::mem::size_of::<(Coord, f64)>()).is_ok());
        assert!(filter_finite_points(&clean, 0).is_ok(), "a clean input is borrowed, not copied");
    }
}
