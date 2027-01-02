//! Features of an [`ExtentIndex`] in the order of how near their extents are.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use super::{ExtentIndex, NODE};
use rustgis_geom::Extent;

/// How many features and nodes a search takes between looks at Cancel: few, as a feature may have
/// thousands of vertices to measure.
const CANCEL_EVERY: usize = 64;

impl ExtentIndex {
    /// The extent around the features in the tree: all but the strays.
    pub(crate) fn held(&self) -> &Extent {
        &self.held
    }

    /// Visits features nearest first, by a best-first search of the tree (G. R. Hjaltason and
    /// H. Samet, "Distance Browsing in Spatial Databases", *ACM Trans. Database Systems*, 24(2),
    /// 1999, pp. 265-318), until the rest are farther than `farthest`. `visit` measures a feature
    /// and gives the new `farthest`, or `None` to give up: the answer is then `false`.
    ///
    /// `gap` gives how far off an extent is, to order by, and no more for an extent around it. A
    /// feature may be nearer than that, by what `allowance` gives for its extent and by `most` at
    /// most. `stray` is `gap` for the features kept out of the tree, or `None` when it can't tell:
    /// then, and without a tree, nothing is visited and the answer is `false`.
    ///
    /// The queue holds each feature and node once at most, 16 bytes each; `Nearby::scratch_bytes`
    /// has room for it.
    pub(crate) fn nearest_first(
        &self,
        mut farthest: f64,
        most: f64,
        gap: impl Fn(&Extent) -> f64,
        allowance: impl Fn(&Extent) -> f64,
        stray: impl Fn(&Extent) -> Option<f64>,
        mut visit: impl FnMut(usize) -> Option<f64>,
    ) -> Result<bool, String> {
        let Some(tree) = &self.tree else { return Ok(false) };
        // By distance, whose bits order as it does from 0 up; then features (0) before nodes (their
        // level and 1), and the first feature in the layer first.
        let mut queue: BinaryHeap<Reverse<(u64, u32, u32)>> = BinaryHeap::with_capacity(4 * NODE);
        let entry = |d: f64, level: usize, at: usize| {
            Some(Reverse(((d.max(0.0) + 0.0).to_bits(), u32::try_from(level).ok()?, u32::try_from(at).ok()?)))
        };
        for (i, e) in &self.strays {
            let Some(d) = stray(e) else { return Ok(false) };
            queue.extend(entry(d, 0, *i));
        }
        queue.extend(entry(0.0, tree.levels.len() + 1, 0));
        let (ox, oy) = tree.origin;
        let mut taken = 0usize;
        while let Some(Reverse((d, level, at))) = queue.pop() {
            taken += 1;
            if taken.is_multiple_of(CANCEL_EVERY) {
                crate::control::check()?;
            }
            if f64::from_bits(d) > farthest + most {
                break;
            }
            let at = at as usize;
            let Some(level) = (level as usize).checked_sub(1) else {
                let Some(next) = visit(at) else { return Ok(false) };
                farthest = next;
                continue;
            };
            let Some(node) = tree.node(level, at) else { continue };
            for (k, [x0, y0, x1, y1]) in node.boxes() {
                let e = Extent::new(f64::from(x0) + ox, f64::from(y0) + oy, f64::from(x1) + ox, f64::from(y1) + oy);
                let d = gap(&e);
                if d > farthest + allowance(&e) {
                    continue;
                }
                let place = at * NODE + k;
                match level {
                    0 => queue.extend(tree.leaf_ids.get(place).and_then(|&id| entry(d, 0, id as usize))),
                    _ => queue.extend(entry(d, level, place)),
                }
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// From beyond a layer of 10,000 parcels, only those about as near as the nearest are visited,
    /// nearest first and ties in the layer's order, where the box that holds the nearest holds
    /// thousands.
    #[test]
    fn only_the_nearest_are_visited_from_beyond_the_layer() {
        let parcels: Vec<Extent> = (0..10_000)
            .map(|i| {
                let (x, y) = (f64::from(i % 100), f64::from(i / 100));
                Extent::new(x, y, x + 0.75, y + 0.75)
            })
            .collect();
        let index = ExtentIndex::new(parcels.iter().copied());
        // West of the layer, level with the line between two rows: two parcels equally near.
        let (x, y) = (-60.0, 39.875);
        let least = |e: &Extent| (e.min_x - x).max(x - e.max_x).max(0.0).hypot((e.min_y - y).max(y - e.max_y).max(0.0));
        let mut visited = Vec::new();
        let mut farthest = f64::INFINITY;
        let visit = |i: usize| {
            visited.push(i);
            farthest = farthest.min(least(&parcels[i]));
            Some(farthest)
        };
        assert!(index.nearest_first(f64::INFINITY, 0.0, least, |_| 0.0, |e| Some(least(e)), visit).unwrap());
        assert_eq!(visited, [3900, 4000]);
        // Giving up is no answer.
        assert_eq!(index.nearest_first(f64::INFINITY, 0.0, least, |_| 0.0, |e| Some(least(e)), |_| None), Ok(false));
        assert!(index.candidates(&Extent::new(x - 61.0, y - 61.0, x + 61.0, y + 61.0)).len() > 100);
    }
}
