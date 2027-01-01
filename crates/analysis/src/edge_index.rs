//! A detailed geometry's edges, indexed so that testing whether others meet it compares their edges
//! only with those nearby, for Select Layer By Location and Spatial Join (#6273). Where no edges
//! meet, the outlines near are still gone through once, to tell inside from outside.

use geo::{Coord, CoordsIter, Geometry, Intersects, Line, LineString, MultiPolygon, Polygon};
use rustgis_geom::Extent;

use crate::extent_index::ExtentIndex;

/// The edges a run holds. A run is the least the index finds, by the extent of its edges.
const RUN_EDGES: usize = 16;

/// How many parts or vertices to scan between Cancel checks during index preparation.
const CHECK_EVERY: usize = 4096;

/// Consecutive edges of one ring or line.
struct Run<'g> {
    /// The vertices of the edges, one more than there are edges.
    coords: &'g [Coord<f64>],
    ext: Extent,
    /// The place of their polygon or line in the parts.
    part: usize,
    /// Whether they are a polygon's hole.
    hole: bool,
}

/// A polygon or a line of a geometry, with its extent (a polygon's is its exterior ring's).
struct Part<'g> {
    shape: Shape<'g>,
    /// Its first vertex: the exterior ring's, or the line's.
    first: Coord<f64>,
    ext: Extent,
}

enum Shape<'g> {
    Polygon(&'g Polygon<f64>),
    Line,
}

impl Part<'_> {
    /// Whether it is a polygon that holds `c`, inside or on its outline.
    fn holds(&self, c: &Coord<f64>) -> bool {
        matches!(self.shape, Shape::Polygon(p) if p.intersects(c))
    }
}

/// The edges of a polygon or line geometry in an index, borrowed from it.
pub(crate) struct EdgeIndex<'g> {
    parts: Vec<Part<'g>>,
    runs: Vec<Run<'g>>,
    index: ExtentIndex,
}

impl<'g> EdgeIndex<'g> {
    /// The fewest vertices given an index. With fewer every edge is compared, which is short, and a
    /// layer of many small features doesn't hold an index for each.
    pub(crate) const MIN_VERTICES: usize = 256;

    /// Estimated heap memory [`Self::new`] would retain for `g`, or `None` when `g` is not
    /// eligible for an index (too few vertices, points, or a shape [`parts_and_runs_checked`]
    /// leaves to geo). Scans only ring/line counts without allocating.
    pub(crate) fn estimate_bytes<E>(g: &Geometry<f64>, mut check: impl FnMut() -> Result<(), E>) -> Result<Option<usize>, E> {
        let Some(counts) = count_parts_and_runs(g, &mut check)? else { return Ok(None) };
        if counts.vertices < Self::MIN_VERTICES {
            return Ok(None);
        }
        let parts = counts.parts.saturating_mul(std::mem::size_of::<Part<'_>>());
        let runs = counts.runs.saturating_mul(std::mem::size_of::<Run<'_>>());
        let index = ExtentIndex::estimated_storage_bytes(counts.runs);
        Ok(Some(parts.saturating_add(runs).saturating_add(index)))
    }

    /// An index of `g`, or `None` where `g` is tested without one: it has few vertices, is made of
    /// points, or is one [`parts_and_runs_checked`] can't take apart.
    pub(crate) fn new<E>(g: &'g Geometry<f64>, mut check: impl FnMut() -> Result<(), E>) -> Result<Option<Self>, E> {
        let Some(counts) = count_parts_and_runs(g, &mut check)? else { return Ok(None) };
        if counts.vertices < Self::MIN_VERTICES {
            return Ok(None);
        }
        let Some((parts, runs)) = parts_and_runs_checked(g, counts, &mut check)? else { return Ok(None) };
        let index = ExtentIndex::build(runs.iter().map(|r| r.ext), false, check)?;
        Ok(Some(Self { parts, runs, index }))
    }

    /// The heap memory the index holds beside the geometry.
    pub(crate) fn storage_bytes(&self) -> usize {
        let parts = self.parts.capacity().saturating_mul(std::mem::size_of::<Part<'_>>());
        let runs = self.runs.capacity().saturating_mul(std::mem::size_of::<Run<'_>>());
        parts.saturating_add(runs).saturating_add(self.index.storage_bytes())
    }

    /// Whether the geometry meets `other`, as geo's `Intersects` answers, or `None` where only
    /// that can say (`other` is points, or [`parts_and_runs`] can't take it apart).
    pub(crate) fn meets(&self, other: &Geometry<f64>) -> Option<bool> {
        let (parts, runs) = parts_and_runs(other)?;
        // Two rules of geo's that matter only for invalid polygons, kept to give the same answer
        // for them: polygons whose exterior rings' extents are apart don't meet, even where a hole
        // lies outside its ring, and two holes meeting don't count.
        let near = |s: &Run<'_>, r: &Run<'_>| match (self.parts.get(s.part), parts.get(r.part)) {
            (Some(a), Some(b)) => a.ext.intersects(&b.ext),
            _ => false,
        };
        let edges_meet = |r: &Run<'_>| {
            self.index.any_candidate(&r.ext, |i| self.runs.get(i).is_some_and(|s| !(s.hole && r.hole) && near(s, r) && s.meets(r)))
        };
        if runs.iter().any(edges_meet) {
            return Some(true);
        }
        // No edges meet, so a part lies wholly inside or outside a polygon, as its first vertex does.
        Some(parts.iter().any(|o| {
            let near = |s: &&Part<'_>| s.ext.intersects(&o.ext);
            self.parts.iter().filter(near).any(|s| s.holds(&o.first) || o.holds(&s.first))
        }))
    }

    /// Whether the geometry contains `other`, as geo's `Contains` answers, or `None` where only that
    /// can say: an edge of this geometry has a box that meets the box around all of `other`, or
    /// `other` is points, empty, or one [`count_parts_and_runs`] doesn't count.
    ///
    /// With no edge in that box, no outline or hole passes through it, so every place in it is in the
    /// same polygons, and `other` is inside or outside as any one of its vertices is. geo's relate
    /// says the same: with no edges meeting, it places each ring and line of `other` by a vertex.
    pub(crate) fn contains(&self, other: &Geometry<f64>) -> Option<bool> {
        let (first, ext) = first_and_extent(other)?;
        let near = |i| self.runs.get(i).is_none_or(|r: &Run<'_>| edges(r.coords).any(|e| edge_extent(&e).intersects(&ext)));
        if self.index.any_candidate(&ext, near) {
            return None;
        }
        Some(self.parts.iter().any(|p| p.ext.intersects(&ext) && p.holds(&first)))
    }
}

impl Run<'_> {
    /// Whether an edge of this run meets one of `other`'s.
    fn meets(&self, other: &Run<'_>) -> bool {
        self.ext.intersects(&other.ext)
            && edges(self.coords).filter(|a| edge_extent(a).intersects(&other.ext)).any(|a| edges(other.coords).any(|b| a.intersects(&b)))
    }
}

fn edges(coords: &[Coord<f64>]) -> impl Iterator<Item = Line<f64>> + '_ {
    coords.iter().zip(coords.iter().skip(1)).map(|(a, b)| Line::new(*a, *b))
}

fn edge_extent(l: &Line<f64>) -> Extent {
    extent(&[l.start, l.end])
}

fn extent(coords: &[Coord<f64>]) -> Extent {
    coords.iter().fold(Extent::EMPTY, |mut e, c| {
        e.expand(rustgis_geom::Coord::new(c.x, c.y));
        e
    })
}

fn extent_if_finite(coords: &[Coord<f64>]) -> Option<Extent> {
    let mut e = Extent::EMPTY;
    for c in coords {
        if !c.x.is_finite() || !c.y.is_finite() {
            return None;
        }
        e.expand(rustgis_geom::Coord::new(c.x, c.y));
    }
    Some(e)
}

/// The first vertex of a line or polygon geometry and the box around every one, holes' too (a hole
/// may lie outside its ring). `None` for what [`parts_and_runs`] leaves to geo, and with no vertex.
fn first_and_extent(g: &Geometry<f64>) -> Option<(Coord<f64>, Extent)> {
    let counted: Result<_, std::convert::Infallible> = count_parts_and_runs(g, &mut || Ok(()));
    counted.ok().flatten()?;
    let mut ext = Extent::EMPTY;
    for c in g.coords_iter() {
        if !c.x.is_finite() || !c.y.is_finite() {
            return None;
        }
        ext.expand(rustgis_geom::Coord::new(c.x, c.y));
    }
    Some((g.coords_iter().next()?, ext))
}

#[derive(Clone, Copy)]
struct Counts {
    vertices: usize,
    parts: usize,
    runs: usize,
}

/// Counts a geometry's vertices, non-empty parts and edge runs without allocating. Returns
/// `Ok(None)` for points or shapes geo handles specially (1-vertex rings/lines, holes without an
/// exterior ring).
fn count_parts_and_runs<E>(g: &Geometry<f64>, check: &mut impl FnMut() -> Result<(), E>) -> Result<Option<Counts>, E> {
    let mut counts = Counts { vertices: 0, parts: 0, runs: 0 };
    let mut seen = 0usize;
    let mut step = |seen: &mut usize| -> Result<(), E> {
        *seen += 1;
        if *seen >= CHECK_EVERY {
            *seen = 0;
            check()?;
        }
        Ok(())
    };
    let mut add_line = |len: usize| -> bool {
        if len == 1 {
            return false;
        }
        counts.vertices = counts.vertices.saturating_add(len);
        if len > 1 {
            counts.runs = counts.runs.saturating_add((len - 1).div_ceil(RUN_EDGES));
        }
        true
    };
    match g {
        Geometry::MultiLineString(lines) => {
            for l in &lines.0 {
                step(&mut seen)?;
                let len = l.0.len();
                if !add_line(len) {
                    return Ok(None);
                }
                if len > 0 {
                    counts.parts += 1;
                }
            }
        }
        Geometry::MultiPolygon(MultiPolygon(polygons)) => {
            for p in polygons {
                step(&mut seen)?;
                let ext_len = p.exterior().0.len();
                if ext_len == 0 && !p.interiors().is_empty() {
                    return Ok(None);
                }
                if !add_line(ext_len) {
                    return Ok(None);
                }
                for hole in p.interiors() {
                    step(&mut seen)?;
                    if !add_line(hole.0.len()) {
                        return Ok(None);
                    }
                }
                if ext_len > 0 {
                    counts.parts += 1;
                }
            }
        }
        _ => return Ok(None),
    }
    Ok(Some(counts))
}

/// A geometry's polygons or lines and their edges in runs. `None` for points, and for what geo
/// tests in ways of its own: a vertex that isn't finite, a ring or line of one vertex, and holes
/// without an exterior ring.
fn parts_and_runs(g: &Geometry<f64>) -> Option<(Vec<Part<'_>>, Vec<Run<'_>>)> {
    let mut never = || Ok::<(), std::convert::Infallible>(());
    let counts = match count_parts_and_runs(g, &mut never) {
        Ok(counts) => counts?,
        Err(e) => match e {},
    };
    match parts_and_runs_checked(g, counts, &mut never) {
        Ok(res) => res,
        Err(e) => match e {},
    }
}

/// Like [`parts_and_runs`], reserving exact capacity from `counts` and calling `check` periodically
/// across parts and vertices so long decompositions observe Cancel.
fn parts_and_runs_checked<'g, E>(
    g: &'g Geometry<f64>,
    counts: Counts,
    check: &mut impl FnMut() -> Result<(), E>,
) -> Result<Option<(Vec<Part<'g>>, Vec<Run<'g>>)>, E> {
    let mut parts = Vec::new();
    let mut runs = Vec::new();
    if parts.try_reserve_exact(counts.parts).is_err() || runs.try_reserve_exact(counts.runs).is_err() {
        return Ok(None);
    }
    let mut seen = 0usize;
    match g {
        Geometry::MultiLineString(lines) => {
            for l in &lines.0 {
                seen = seen.saturating_add(1);
                if seen >= CHECK_EVERY {
                    seen = 0;
                    check()?;
                }
                let Some(ext) = add_runs_checked(l, parts.len(), false, &mut runs, &mut seen, check)? else {
                    return Ok(None);
                };
                parts.extend(l.0.first().map(|first| Part { shape: Shape::Line, first: *first, ext }));
            }
        }
        Geometry::MultiPolygon(polygons) => {
            for p in &polygons.0 {
                seen = seen.saturating_add(1);
                if seen >= CHECK_EVERY {
                    seen = 0;
                    check()?;
                }
                if p.exterior().0.is_empty() && !p.interiors().is_empty() {
                    return Ok(None);
                }
                let Some(ext) = add_runs_checked(p.exterior(), parts.len(), false, &mut runs, &mut seen, check)? else {
                    return Ok(None);
                };
                for hole in p.interiors() {
                    if add_runs_checked(hole, parts.len(), true, &mut runs, &mut seen, check)?.is_none() {
                        return Ok(None);
                    }
                }
                parts.extend(p.exterior().0.first().map(|first| Part { shape: Shape::Polygon(p), first: *first, ext }));
            }
        }
        _ => return Ok(None),
    }
    Ok(Some((parts, runs)))
}

/// Adds the edges of a ring or line of the part at `part` to `runs` and gives its extent, or
/// `Ok(None)` where [`parts_and_runs_checked`] can't take it.
fn add_runs_checked<'g, E>(
    line: &'g LineString<f64>,
    part: usize,
    hole: bool,
    runs: &mut Vec<Run<'g>>,
    seen: &mut usize,
    check: &mut impl FnMut() -> Result<(), E>,
) -> Result<Option<Extent>, E> {
    let coords = line.0.as_slice();
    if coords.len() == 1 {
        return Ok(None);
    }
    let mut all = Extent::EMPTY;
    let mut rest = coords;
    while rest.len() > 1 {
        // A run ends on the vertex the next one starts at.
        let run = rest.get(..=RUN_EDGES).unwrap_or(rest);
        *seen = seen.saturating_add(run.len());
        if *seen >= CHECK_EVERY {
            *seen = 0;
            check()?;
        }
        let Some(ext) = extent_if_finite(run) else { return Ok(None) };
        all = all.union(&ext);
        runs.push(Run { coords: run, ext, part, hole });
        rest = rest.get(RUN_EDGES..).unwrap_or_default();
    }
    Ok(Some(all))
}

#[cfg(test)]
mod tests {
    use super::*;
    use geo::MultiLineString;

    fn rng(mut seed: u64) -> impl FnMut() -> f64 {
        move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % 1_000_003) as f64 / 1_000_003.0
        }
    }

    /// A wavy ring of `n` edges.
    fn ring(x: f64, y: f64, r: f64, n: usize) -> LineString<f64> {
        let at = |i: usize| {
            let a = std::f64::consts::TAU * (i % n) as f64 / n as f64;
            let r = r * (1.0 + 0.2 * (7.0 * a).sin());
            Coord { x: x + r * a.cos(), y: y + r * a.sin() }
        };
        LineString((0..=n).map(at).collect())
    }

    fn index(g: &Geometry<f64>) -> EdgeIndex<'_> {
        EdgeIndex::new(g, || Ok::<_, ()>(())).unwrap().expect("an index")
    }

    #[test]
    fn an_edge_index_answers_as_geo_does() {
        // Two outlines, the first with two holes and an island in one of them.
        let outline = Geometry::MultiPolygon(MultiPolygon(vec![
            Polygon::new(ring(0.0, 0.0, 10.0, 900), vec![ring(-4.0, 0.0, 2.5, 90), ring(4.0, 0.0, 2.5, 7)]),
            Polygon::new(ring(4.0, 0.0, 1.0, 40), vec![]),
            Polygon::new(ring(20.0, 3.0, 5.0, 300), vec![]),
        ]));
        let river = Geometry::MultiLineString(MultiLineString(vec![
            LineString((0..700).map(|i| Coord { x: -12.0 + f64::from(i) * 0.05, y: (f64::from(i) * 0.03).sin() * 6.0 }).collect()),
            LineString(vec![Coord { x: 4.0, y: 0.1 }, Coord { x: 4.1, y: 0.0 }]),
        ]));
        let mut next = rng(7);
        let mut answers = [[0usize; 2]; 2];
        for (k, detailed) in [&outline, &river].into_iter().enumerate() {
            let index = index(detailed);
            for i in 0..3000 {
                let (x, y) = (next() * 44.0 - 14.0, next() * 26.0 - 13.0);
                let r = [0.05, 0.4, 2.0, 12.0][i % 4];
                let other = match i % 3 {
                    0 => Geometry::MultiPolygon(MultiPolygon(vec![Polygon::new(ring(x, y, r, 5 + i % 60), vec![])])),
                    1 => Geometry::MultiPolygon(MultiPolygon(vec![
                        Polygon::new(ring(x, y, r, 40), vec![ring(x, y, r * 0.7, 40)]),
                        Polygon::new(ring(y, x, r * 0.1, 4), vec![]),
                    ])),
                    _ => Geometry::MultiLineString(MultiLineString(vec![LineString(vec![
                        Coord { x, y },
                        Coord { x: x + r, y: y - r },
                        Coord { x: x + r * 0.5, y: y + r },
                    ])])),
                };
                let geo = detailed.intersects(&other);
                assert_eq!(index.meets(&other), Some(geo), "case {i} of {k}: {other:?}");
                answers[k][usize::from(geo)] += 1;
            }
        }
        assert!(answers.iter().flatten().all(|n| *n > 300), "both answers were tried: {answers:?}");
    }

    /// Polygons no valid layer holds are answered as geo answers them too: holes outside their ring
    /// or across it, holes meeting only holes, rings that cross themselves, overlapping parts.
    #[test]
    fn an_edge_index_answers_as_geo_does_for_invalid_polygons() {
        let mut next = rng(11);
        let mut shape = |edges: usize, spread: f64| {
            let mut at = |r: f64, n: usize| ring((next() - 0.5) * spread, (next() - 0.5) * spread, r * (0.2 + next()), n);
            let mut twisted = at(4.0, 40);
            twisted.0.swap(3, 20);
            Geometry::MultiPolygon(MultiPolygon(vec![
                Polygon::new(at(5.0, edges), vec![at(4.0, 30), at(2.0, 30)]),
                Polygon::new(twisted, vec![at(3.0, 12)]),
            ]))
        };
        let mut answers = [0usize; 2];
        for _ in 0..40 {
            let detailed = shape(300, 30.0);
            let index = index(&detailed);
            for i in 0..100 {
                let other = shape(8, 60.0);
                let geo = detailed.intersects(&other);
                assert_eq!(index.meets(&other), Some(geo), "case {i}: {detailed:?} and {other:?}");
                answers[usize::from(geo)] += 1;
            }
        }
        assert!(answers.iter().all(|n| *n > 300), "both answers were tried: {answers:?}");

        let square = |x: f64, y: f64, s: f64| {
            LineString([(0.0, 0.0), (s, 0.0), (s, s), (0.0, s), (0.0, 0.0)].iter().map(|(dx, dy)| Coord { x: x + dx, y: y + dy }).collect())
        };
        let one = |p: Polygon<f64>| Geometry::MultiPolygon(MultiPolygon(vec![p]));
        let outside = one(Polygon::new(ring(0.0, 0.0, 10.0, 300), vec![square(30.0, 30.0, 10.0)]));
        let over_the_hole = one(Polygon::new(square(35.0, 35.0, 10.0), vec![]));
        assert!(!outside.intersects(&over_the_hole));
        assert_eq!(index(&outside).meets(&over_the_hole), Some(false), "only a hole outside its ring is there");
        // The other's ring lies in the hole, and its own hole, outside it, crosses the hole's edge.
        let holed = one(Polygon::new(ring(0.0, 0.0, 10.0, 300), vec![square(-4.0, -4.0, 8.0)]));
        let in_the_hole = one(Polygon::new(square(-1.0, -1.0, 2.0), vec![square(3.0, 0.0, 2.0)]));
        assert!(!holed.intersects(&in_the_hole));
        assert_eq!(index(&holed).meets(&in_the_hole), Some(false), "only holes meet");
    }

    /// Where an index answers Contains it answers as geo does, for outlines valid or not (holes
    /// across or outside their ring, overlapping and nested parts, rings that cross themselves) and
    /// for features that touch them, surround a hole, lie in several places or have collapsed.
    #[test]
    fn an_edge_index_contains_what_geo_says() {
        use geo::Contains;
        let mut next = rng(23);
        // Yes, no, and left to geo, for polygon outlines and then for lines.
        let mut answers = [[0usize; 3]; 2];
        for k in 0..48 {
            // In plane metres near the equator, by a pole, and across the antimeridian.
            let (ox, oy) = [(0.0, 0.0), (1.2e7, 2.003e7), (2.003_750_834e7, -6.0e6)][k % 3];
            let mut at = |r: f64, n: usize| ring(ox + (next() - 0.5) * 12.0, oy + (next() - 0.5) * 12.0, r * (0.3 + next()), n);
            let mut twisted = at(5.0, 24);
            twisted.0.swap(3, 12);
            let rings = [at(9.0, 256), at(3.0, 12), at(0.2, 8), at(2.0, 10), at(6.0, 16), at(1.0, 8)];
            let [outer, hole, pinhole, inner, second, stray] = rings;
            let lines = k % 6 == 5;
            let detailed = if lines {
                Geometry::MultiLineString(MultiLineString(vec![outer, twisted, second]))
            } else {
                Geometry::MultiPolygon(MultiPolygon(
                    vec![
                        Polygon::new(outer, vec![hole, pinhole]),
                        Polygon::new(inner.clone(), vec![]),
                        Polygon::new(second, vec![stray]),
                        Polygon::new(twisted, vec![]),
                        // A part twice, as a layer merged twice has it.
                        Polygon::new(inner, vec![]),
                    ][..1 + k % 5]
                        .to_vec(),
                ))
            };
            let index = index(&detailed);
            let vertices: Vec<_> = detailed.coords_iter().collect();
            // Fewer for the outlines with parts that cross, whose every crossing geo's debug build checks.
            for i in 0..if k % 5 > 1 { 33 } else { 154 } {
                let c = Coord { x: ox + (next() - 0.5) * 26.0, y: oy + (next() - 0.5) * 26.0 };
                let on = vertices[(next() * (vertices.len() - 1) as f64) as usize];
                let r = [0.02, 0.1, 0.5, 2.5][i % 4];
                let to = Coord { x: c.x + r, y: c.y - r };
                let one = |p: Polygon<f64>| Geometry::MultiPolygon(MultiPolygon(vec![p]));
                let line =
                    |parts: Vec<Vec<Coord<f64>>>| Geometry::MultiLineString(MultiLineString(parts.into_iter().map(LineString).collect()));
                let other = match i % 11 {
                    0 | 1 => one(Polygon::new(ring(c.x, c.y, r, 9), vec![])),
                    2 => one(Polygon::new(ring(c.x, c.y, r, 9), vec![ring(c.x, c.y, r * 0.5, 7)])),
                    // A hole outside its ring.
                    3 => one(Polygon::new(ring(c.x, c.y, r, 9), vec![ring(c.x + 3.0 * r, c.y, r, 7)])),
                    // Two places, and two parts overlapping.
                    4 => Geometry::MultiPolygon(MultiPolygon(vec![
                        Polygon::new(ring(c.x, c.y, r, 9), vec![]),
                        Polygon::new(LineString(vec![]), vec![]),
                        Polygon::new(ring(on.x, on.y, r, 9), vec![]),
                    ])),
                    5 => Geometry::MultiPolygon(MultiPolygon(vec![Polygon::new(ring(c.x, c.y, r, 9), vec![]); 2])),
                    // Touching at a vertex.
                    6 => one(Polygon::new(LineString(vec![on, c, to, on]), vec![])),
                    // Collapsed to a line and to a point.
                    7 => one(Polygon::new(LineString(vec![c, to, c]), vec![])),
                    8 => one(Polygon::new(LineString(vec![c; 4]), vec![])),
                    9 => line(vec![vec![c, c], vec![c, to], vec![]]),
                    _ if i % 2 == 0 => line(vec![vec![c, c]]),
                    // A line crossing itself and closing.
                    _ => line(vec![vec![c, to, Coord { x: c.x, y: to.y }, Coord { x: to.x, y: c.y }, c]]),
                };
                let found = index.contains(&other);
                if let Some(found) = found {
                    assert_eq!(found, detailed.contains(&other), "case {i} of {k}: {other:?}");
                }
                answers[usize::from(lines)][found.map_or(2, |yes| usize::from(!yes))] += 1;
            }
        }
        assert!(answers[0].iter().all(|n| *n > 400), "every answer was given: {answers:?}");
        assert!(answers[1][0] == 0 && answers[1][1] > 200, "no line holds what is clear of it: {answers:?}");
    }

    /// A hole wholly inside a feature, whose edges are far from the feature's vertices, and what has
    /// no single place are left to geo.
    #[test]
    fn an_edge_index_leaves_what_it_cant_place_to_geo() {
        let outline = Polygon::new(ring(0.0, 0.0, 100.0, 600), vec![ring(0.0, 0.0, 1.0, 20)]);
        let outline = Geometry::MultiPolygon(MultiPolygon(vec![outline]));
        let index = index(&outline);
        let area = |p: Polygon<f64>| Geometry::MultiPolygon(MultiPolygon(vec![p]));
        let line = |coords: Vec<Coord<f64>>| Geometry::MultiLineString(MultiLineString(vec![LineString(coords)]));
        let at = |x: f64, y: f64| Coord { x, y };
        assert_eq!(index.contains(&area(Polygon::new(ring(0.0, 0.0, 30.0, 40), vec![]))), None, "around the hole");
        assert_eq!(index.contains(&area(Polygon::new(ring(30.0, 0.0, 9.0, 40), vec![]))), Some(true), "beside it");
        assert_eq!(index.contains(&area(Polygon::new(ring(0.0, 0.0, 0.2, 40), vec![]))), Some(false), "in it");
        assert_eq!(index.contains(&Geometry::Point(geo::Point::new(30.0, 0.0))), None);
        assert_eq!(index.contains(&Geometry::MultiPoint(vec![(30.0, 0.0)].into())), None);
        assert_eq!(index.contains(&line(vec![])), None);
        assert_eq!(index.contains(&line(vec![at(30.0, 0.0)])), None);
        assert_eq!(index.contains(&area(Polygon::new(LineString(vec![]), vec![ring(30.0, 0.0, 1.0, 9)]))), None);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(index.contains(&line(vec![at(30.0, 0.0), at(30.0, bad)])), None, "{bad}");
            assert_eq!(index.contains(&line(vec![at(30.0, 0.0), at(bad, 0.0)])), None, "{bad}");
        }
    }

    /// Touching at one vertex, along an edge, and across a run's end.
    #[test]
    fn an_edge_index_finds_what_only_touches() {
        let comb = |y: f64| {
            let top = (0..=400).rev().map(|i| Coord { x: f64::from(i), y });
            let mut line: Vec<_> = vec![Coord { x: 0.0, y: 0.0 }, Coord { x: 400.0, y: 0.0 }];
            line.extend(top);
            line.push(Coord { x: 0.0, y: 0.0 });
            Geometry::MultiPolygon(MultiPolygon(vec![Polygon::new(LineString(line), vec![])]))
        };
        let below = comb(5.0);
        let index = index(&below);
        let square = |x: f64, y: f64, s: f64| {
            let c = |dx: f64, dy: f64| Coord { x: x + dx, y: y + dy };
            let ring = LineString(vec![c(0.0, 0.0), c(s, 0.0), c(s, s), c(0.0, s), c(0.0, 0.0)]);
            Geometry::MultiPolygon(MultiPolygon(vec![Polygon::new(ring, vec![])]))
        };
        for x in 0..400 {
            let x = f64::from(x);
            assert_eq!(index.meets(&square(x, 5.0, 1.0)), Some(true), "along an edge at {x}");
            assert_eq!(index.meets(&square(x, 5.0 + 1e-9, 1.0)), Some(false), "just above at {x}");
            let tip = LineString(vec![Coord { x, y: 5.0 }, Coord { x, y: 9.0 }]);
            assert_eq!(index.meets(&Geometry::MultiLineString(MultiLineString(vec![tip]))), Some(true), "a tip at {x}");
        }
        assert_eq!(index.meets(&square(10.0, 1.0, 2.0)), Some(true), "wholly inside");
        assert_eq!(index.meets(&square(-50.0, -50.0, 900.0)), Some(true), "wholly around");
    }

    #[test]
    fn what_an_edge_index_cant_take_is_left_to_geo() {
        let few = Geometry::MultiPolygon(MultiPolygon(vec![Polygon::new(ring(0.0, 0.0, 1.0, 20), vec![])]));
        assert!(EdgeIndex::new(&few, || Ok::<_, ()>(())).unwrap().is_none());
        let outline = Geometry::MultiPolygon(MultiPolygon(vec![Polygon::new(ring(0.0, 0.0, 1.0, 600), vec![])]));
        let index = index(&outline);
        let line = |coords: Vec<Coord<f64>>| Geometry::MultiLineString(MultiLineString(vec![LineString(coords)]));
        assert_eq!(index.meets(&Geometry::Point(geo::Point::new(0.0, 0.0))), None);
        assert_eq!(index.meets(&line(vec![Coord { x: 0.0, y: 0.0 }])), None);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(index.meets(&line(vec![Coord { x: 0.0, y: 0.0 }, Coord { x: bad, y: 0.0 }])), None, "x {bad}");
            assert_eq!(index.meets(&line(vec![Coord { x: 0.0, y: 0.0 }, Coord { x: 0.0, y: bad }])), None, "y {bad}");
        }
        let bare = Polygon::new(LineString(vec![]), vec![ring(0.0, 0.0, 1.0, 20)]);
        assert_eq!(index.meets(&Geometry::MultiPolygon(MultiPolygon(vec![bare]))), None, "a hole of nothing");
        assert_eq!(index.meets(&line(vec![])), Some(false));
        assert!(EdgeIndex::new(&outline, || Err("stopped")).is_err(), "Cancel is looked at");
    }

    #[test]
    fn cancel_stops_decomposition_before_tree_build() {
        // A ring ending in NaN never reaches ExtentIndex::build, so returning Err proves cancel is
        // checked while decomposing its vertices.
        let mut big = ring(0.0, 0.0, 10.0, 10_000);
        big.0.push(Coord { x: f64::NAN, y: 0.0 });
        let g = Geometry::MultiPolygon(MultiPolygon(vec![Polygon::new(big, vec![])]));
        assert!(EdgeIndex::new(&g, || Ok::<_, ()>(())).unwrap().is_none());
        assert!(EdgeIndex::new(&g, || Err("stopped")).is_err());
    }

    #[test]
    fn estimate_bytes_matches_retained_storage() {
        let poly = Geometry::MultiPolygon(MultiPolygon(vec![Polygon::new(ring(0.0, 0.0, 10.0, 1000), vec![ring(0.0, 0.0, 2.0, 200)])]));
        let est = EdgeIndex::estimate_bytes(&poly, || Ok::<_, ()>(())).unwrap().unwrap();
        let actual = index(&poly).storage_bytes();
        assert!(est >= actual && est - actual <= 4096, "poly est={est} actual={actual}");

        // Many tiny two-vertex lines produce one run per line, not vertices / RUN_EDGES.
        let lines = Geometry::MultiLineString(MultiLineString(
            (0..300).map(|i| LineString(vec![Coord { x: f64::from(i), y: 0.0 }, Coord { x: f64::from(i) + 0.5, y: 1.0 }])).collect(),
        ));
        let est = EdgeIndex::estimate_bytes(&lines, || Ok::<_, ()>(())).unwrap().unwrap();
        let actual = index(&lines).storage_bytes();
        assert!(est >= actual && est - actual <= 4096, "lines est={est} actual={actual}");
    }
}
