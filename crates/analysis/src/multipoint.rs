//! Whether polygons contain a multipoint, for Spatial Join and Select Layer By Location.

use geo::coordinate_position::CoordPos;
use geo::kernels::{Kernel, Orientation, RobustKernel};
use geo::{Coord, LineString, MultiPoint, MultiPolygon, Point};

/// The points placed first, how many times larger each batch is than the one before, and the most
/// in one: at up to 57 bytes of scratch a point, under 4 MB.
const FIRST_BATCH: usize = 16;
const BATCH_GROWTH: usize = 16;
const LARGEST_BATCH: usize = 65_536;

/// Whether `polygons` contain `points` (OGC: none outside, and at least one in the interior),
/// however each ring is wound: a ring holds what it winds around, and a hole takes that out of its
/// own polygon. geo's `Contains` for the same pair sums the winding of all rings together, which
/// counts a point in a hole wound the same way as its exterior ring as inside.
///
/// The points go in batches that grow up to [`LARGEST_BATCH`], so one outside is found without placing
/// all of them, and the scratch memory stays small. Each batch is sorted by y, so a ring segment is compared only with the points it spans.
/// Where most segments span most points that is still points times segments, as in geo's index, and
/// nothing looks at Cancel meanwhile.
pub(crate) fn contains_points(polygons: &MultiPolygon<f64>, points: &MultiPoint<f64>) -> bool {
    let mut left = points.0.as_slice();
    let mut size = FIRST_BATCH;
    let mut inside = false;
    while !left.is_empty() {
        let (batch, rest) = left.split_at(size.min(left.len()));
        let placed = place(polygons, batch);
        if placed.contains(&CoordPos::Outside) {
            return false;
        }
        inside |= placed.contains(&CoordPos::Inside);
        left = rest;
        size = size.saturating_mul(BATCH_GROWTH).min(LARGEST_BATCH);
    }
    inside
}

/// Where each of the points lies in the polygons, in order of y.
fn place(polygons: &MultiPolygon<f64>, points: &[Point<f64>]) -> Vec<CoordPos> {
    let mut sorted: Vec<Coord<f64>> = points.iter().map(|p| p.0).collect();
    sorted.sort_unstable_by(|a, b| a.y.total_cmp(&b.y));
    let mut placed = vec![CoordPos::Outside; sorted.len()];
    let mut scan = RingScan { winding: vec![None; sorted.len()], met: Vec::new() };
    // The points in or on the exterior ring at hand, and where its holes leave them.
    let mut part: Vec<(usize, CoordPos)> = Vec::new();
    for polygon in polygons {
        part.clear();
        scan.place(polygon.exterior(), &sorted, |i, pos| part.push((i, pos)));
        if part.is_empty() {
            continue;
        }
        part.sort_unstable_by_key(|&(i, _)| i);
        for hole in polygon.interiors() {
            scan.place(hole, &sorted, |i, pos| {
                let at = part.binary_search_by_key(&i, |&(i, _)| i).ok();
                if let Some((_, held)) = at.and_then(|at| part.get_mut(at)) {
                    // In a hole is outside the part, even on its exterior ring or another hole's edge.
                    if pos == CoordPos::Inside {
                        *held = CoordPos::Outside;
                    } else if *held == CoordPos::Inside {
                        *held = pos;
                    }
                }
            });
        }
        // Inside any part is inside; on the edge of one is on the edge unless it is inside another.
        for &(i, pos) in &part {
            if let Some(held) = placed.get_mut(i)
                && (*held == CoordPos::Outside || pos == CoordPos::Inside)
            {
                *held = pos;
            }
        }
    }
    placed
}

/// Scratch for placing sorted points against one ring at a time.
struct RingScan {
    /// Each point's winding number about the ring, or [`ON_RING`]; `None` until a segment counts.
    winding: Vec<Option<i64>>,
    /// The points with a winding number, each once: `place` reads and resets them at a ring's end.
    met: Vec<usize>,
}

const ON_RING: i64 = i64::MAX;

impl RingScan {
    /// Calls `found` with each of the `sorted` points inside the ring or on it.
    fn place(&mut self, ring: &LineString<f64>, sorted: &[Coord<f64>], mut found: impl FnMut(usize, CoordPos)) {
        for line in ring.lines() {
            let (a, b) = (line.start, line.end);
            let (low, high) = if a.y <= b.y { (a.y, b.y) } else { (b.y, a.y) };
            let first = sorted.partition_point(|p| p.y < low);
            for (i, p) in sorted.iter().enumerate().skip(first).take_while(|(_, p)| p.y <= high) {
                // A segment wholly to the left neither holds the point nor crosses the ray to its right.
                if a.x.max(b.x) < p.x {
                    continue;
                }
                let Some(winding) = self.winding.get_mut(i).filter(|w| **w != Some(ON_RING)) else { continue };
                let so_far = winding.unwrap_or(0);
                let now = match RobustKernel::orient2d(a, b, *p) {
                    Orientation::Collinear if a.x.min(b.x) <= p.x => ON_RING,
                    // Upward segments count their start and downward ones their end, so a vertex counts once.
                    Orientation::CounterClockwise if a.y <= p.y && b.y > p.y => so_far + 1,
                    Orientation::Clockwise if a.y > p.y && b.y <= p.y => so_far - 1,
                    _ => continue,
                };
                if winding.replace(now).is_none() {
                    self.met.push(i);
                }
            }
        }
        for i in self.met.drain(..) {
            match self.winding.get_mut(i).and_then(Option::take) {
                None | Some(0) => {}
                Some(ON_RING) => found(i, CoordPos::OnBoundary),
                Some(_) => found(i, CoordPos::Inside),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use geo::{Polygon, polygon};

    fn square(x: f64, y: f64, side: f64) -> Polygon<f64> {
        polygon![(x: x, y: y), (x: x + side, y: y), (x: x + side, y: y + side), (x: x, y: y + side)]
    }

    #[test]
    fn every_point_is_in_or_on_some_part_and_one_is_inside() {
        // Two squares meeting at (4, 4), the second with a hole wound as its exterior ring and a
        // third part filling the middle of that hole.
        let mut holed = square(4.0, 4.0, 8.0);
        holed.interiors_push(square(6.0, 6.0, 4.0).exterior().clone());
        let parts = MultiPolygon(vec![square(0.0, 0.0, 4.0), holed, square(7.0, 7.0, 2.0)]);
        let holds = |points: &[(f64, f64)]| contains_points(&parts, &MultiPoint::from(points.to_vec()));
        assert!(holds(&[(1.0, 1.0), (5.0, 5.0), (8.0, 8.0)]), "inside each part");
        assert!(holds(&[(1.0, 1.0), (4.0, 4.0), (6.0, 8.0), (0.0, 4.0)]), "corners and a hole's edge count beside one inside");
        assert!(!holds(&[(4.0, 4.0), (6.0, 8.0), (2.0, 0.0)]), "none inside");
        assert!(!holds(&[(1.0, 1.0), (6.5, 6.5)]), "one in the hole, outside the part in it");
        assert!(!holds(&[(1.0, 1.0), (1.0, 5.0)]), "one outside every part");
        assert!(!holds(&[]), "no points");
        // Past the first batch: one outside, and the only one inside.
        let corner = vec![(4.0, 4.0); FIRST_BATCH];
        assert!(!holds(&[corner.as_slice(), &[(1.0, 1.0), (6.5, 6.5)]].concat()), "one in the hole, in the second batch");
        assert!(holds(&[corner.as_slice(), &[(1.0, 1.0)]].concat()), "the one inside, in the second batch");
    }

    /// Holes that overlap aren't valid, but files have them: the order they come in doesn't matter.
    #[test]
    fn a_point_in_a_hole_is_outside_even_on_the_edge_of_another() {
        let (a, b) = (square(2.0, 2.0, 4.0).exterior().clone(), square(4.0, 4.0, 4.0).exterior().clone());
        for holes in [vec![a.clone(), b.clone()], vec![b, a]] {
            let parts = MultiPolygon(vec![Polygon::new(square(0.0, 0.0, 10.0).exterior().clone(), holes)]);
            // (6, 5) is on the first square's edge and inside the second; (6, 3) is only on the edge.
            assert!(!contains_points(&parts, &MultiPoint::from(vec![(1.0, 1.0), (6.0, 5.0)])));
            assert!(contains_points(&parts, &MultiPoint::from(vec![(1.0, 1.0), (6.0, 3.0)])));
        }
    }
}
