//! Rings that loop around a pole without being cut at ±180° (#1354), read as the areas they
//! enclose for the tools that read areas in the analysis plane ([`crate::READ_AREAS_IN_THE_PLANE`]).
//!
//! The analysis plane reads longitude and latitude as x and y, where such a ring (a parallel
//! written all the way round, say) is a line with no area. Here a polygon with one is read as the
//! same polygon cut at ±180° and closed along the pole, the form RustGIS takes for a polygon around
//! a pole (#1033): its inside is the side [`rustgis_geom::pole_loop`] takes, the smaller unless its
//! layer says its polygons lie on the left of their rings ([`Dataset::polygon_on_left`]), and its
//! edges are straight in longitude and latitude. The layer itself is left as it was read: the tool
//! reads a copy that shares its rows but for the features rewritten ([`read_layer`]), and an export
//! writes the loop back as it was.
//!
//! A ring with no side to read ([`rustgis_geom::PoleLoop::Refused`]) leaves its polygon as it was,
//! and [`crate::pole_loop_note`] says so.

use geo::{Coord as GC, LineString, MultiPolygon, Polygon, Rect};
use rustgis_data::overlay::{Overlay, union_all_fine};
use rustgis_data::{Dataset, Geometry};
use rustgis_geom::{Coord, LoopSide, PoleLoop, pole_loop, pole_loop_steps, ring_pole_turns};

/// The most strips of 360° of longitude one loop is cut into: a ring that winds [`rustgis_geom::MAX_LOOP_TURNS`]
/// times spans as many, with one more at each end where it starts and ends between two.
const MAX_STRIPS: usize = rustgis_geom::MAX_LOOP_TURNS as usize + 2;

/// Which side of a loop is inside for a layer: the left of an outer ring and the right of a hole
/// where it says its polygons lie on the left of their rings, the smaller otherwise.
fn sides(polygon_on_left: bool) -> (LoopSide, LoopSide) {
    if polygon_on_left { (LoopSide::Left, LoopSide::Right) } else { (LoopSide::Smaller, LoopSide::Smaller) }
}

/// `geometry` with each polygon that has a ring looping around a pole read as the area it
/// encloses; `None` where none is read. A polygon with a ring that can't be read is kept as it was,
/// its loops left for [`crate::pole_loop_note`] to count.
pub(crate) fn read_geometry(geometry: &Geometry, polygon_on_left: bool) -> Option<Geometry> {
    let Geometry::Polygon(polys) = geometry else { return None };
    if !polys.iter().flatten().any(|r| ring_pole_turns(r) != 0) {
        return None;
    }
    let (outer_side, hole_side) = sides(polygon_on_left);
    let mut read = false;
    let mut out: Vec<Vec<Vec<Coord>>> = Vec::with_capacity(polys.len());
    for rings in polys {
        match rings.iter().any(|r| ring_pole_turns(r) != 0).then(|| read_polygon(rings, outer_side, hole_side)).flatten() {
            Some(parts) => {
                read = true;
                out.extend(parts);
            }
            None => out.push(rings.clone()),
        }
    }
    read.then_some(Geometry::Polygon(out))
}

/// One polygon (its outer ring, then its holes) with a ring looping around a pole, as the parts of
/// the area it encloses in longitude and latitude, within ±180° (none where its holes cover it);
/// `None` where a ring has no side to read.
fn read_polygon(rings: &[Vec<Coord>], outer_side: LoopSide, hole_side: LoopSide) -> Option<Vec<Vec<Vec<Coord>>>> {
    let mut it = rings.iter();
    let outer = region(it.next()?, outer_side)?;
    let mut holes: Vec<Polygon<f64>> = Vec::new();
    for hole in it {
        holes.extend(region(hole, hole_side)?.0);
    }
    let area = if holes.is_empty() { outer } else { outer.difference(&union_all_fine(holes.iter())) };
    // A polygon whose holes cover all it encloses reads as no area: an empty result, not a refusal.
    Some(
        area.0
            .iter()
            .map(|p| {
                std::iter::once(p.exterior()).chain(p.interiors()).map(|r| r.0.iter().map(|c| Coord::new(c.x, c.y)).collect()).collect()
            })
            .collect(),
    )
}

/// The area a ring encloses, in longitude and latitude within ±180°: the ring itself where it
/// doesn't loop around a pole, else the side `side` takes of it ([`pole_loop`]) cut at ±180° and
/// closed along that side's pole. Either is cut into 360° strips of longitude brought back within
/// ±180°, so a hole written past 180° lies where the loop it cuts does. `None` for a loop with no
/// side to read, or a ring whose coordinates aren't all finite.
fn region(ring: &[Coord], side: LoopSide) -> Option<MultiPolygon<f64>> {
    // A latitude past ±90° is kept as it was, for the tool to refuse as it refuses the layer read
    // whole, rather than clipped away at the pole.
    if ring.iter().any(|c| c.y.abs() > 90.0) {
        return None;
    }
    let gc = |c: &Coord| GC { x: c.x, y: c.y };
    let north = match pole_loop(ring, side) {
        // A ring with a coordinate that isn't finite encloses nothing that can be told: its polygon
        // is kept as it was, for the tool to say so, rather than read without it.
        PoleLoop::NotALoop if !ring.iter().all(|c| c.is_finite()) => return None,
        PoleLoop::NotALoop => return within_the_world(Polygon::new(LineString::new(ring.iter().map(gc).collect()), vec![])),
        PoleLoop::Refused => return None,
        PoleLoop::Inside { north, .. } => north,
    };
    // The ring unwrapped: each step of longitude taken as the loop's turns count it, from the
    // first vertex's longitude within ±180°, so the ring runs from there through k turns.
    let first = ring.first()?;
    let mut x = rustgis_geom::fold_lon(first.x);
    let mut path: Vec<GC<f64>> = Vec::with_capacity(ring.len() + 4);
    path.push(GC { x, y: first.y });
    for (b, step) in ring.iter().cycle().skip(1).zip(pole_loop_steps(ring)) {
        x += step;
        path.push(GC { x, y: b.y });
    }
    // Closed along the pole: from the end of the last turn back to the start.
    let pole = if north { 90.0 } else { -90.0 };
    let (start, end) = (path.first().copied()?, path.last().copied()?);
    path.push(GC { x: end.x, y: pole });
    path.push(GC { x: start.x, y: pole });
    path.push(start);
    if !path.iter().all(|c| c.x.is_finite() && c.y.is_finite()) {
        return None;
    }
    within_the_world(Polygon::new(LineString::new(path), vec![]))
}

/// `polygon` cut into the 360° strips of longitude it spans, each brought back within ±180°, and
/// put together (no part where it encloses nothing); `None` past [`MAX_STRIPS`] strips.
fn within_the_world(polygon: Polygon<f64>) -> Option<MultiPolygon<f64>> {
    let closed = MultiPolygon::new(vec![polygon]);
    let (lo, hi) = closed
        .0
        .iter()
        .flat_map(|p| p.exterior().0.iter())
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), c| (lo.min(c.x), hi.max(c.x)));
    if lo > hi {
        return Some(MultiPolygon::new(vec![]));
    }
    let (first_strip, last_strip) = (((lo + 180.0) / 360.0).floor(), ((hi - 180.0) / 360.0).ceil());
    let strips = last_strip - first_strip + 1.0;
    if !(strips.is_finite() && strips >= 1.0 && strips <= MAX_STRIPS as f64) {
        return None;
    }
    let mut pieces: Vec<Polygon<f64>> = Vec::new();
    for m in 0..strips as usize {
        let shift = 360.0 * (first_strip + m as f64);
        let strip = Rect::new(GC { x: shift - 180.0, y: -90.0 }, GC { x: shift + 180.0, y: 90.0 }).to_polygon();
        for p in rustgis_data::overlay::intersection_fine(&closed, &MultiPolygon::new(vec![strip])).0 {
            let moved = |r: &LineString<f64>| LineString::new(r.0.iter().map(|c| GC { x: c.x - shift, y: c.y }).collect());
            pieces.push(Polygon::new(moved(p.exterior()), p.interiors().iter().map(moved).collect()));
        }
    }
    Some(union_all_fine(pieces.iter()))
}

/// `ds` with its polygons that loop around a pole read as the areas they enclose
/// ([`read_geometry`]): a copy that shares its rows with `ds` but for the features rewritten
/// (#2431), so it holds only those twice. `None` where none is read. Looks at Cancel between
/// features.
pub(crate) fn read_layer(ds: &Dataset) -> Result<Option<Dataset>, String> {
    let mut copy: Option<Dataset> = None;
    for row in 0..ds.features.len() {
        crate::control::check()?;
        let Some(rewritten) = ds.features.geometry(row).and_then(|g| read_geometry(&g, ds.polygon_on_left)) else { continue };
        // A copy a tool reads in x and y: what becomes of a row's heights is the tool's to keep
        // or to say, by what it writes.
        copy.get_or_insert_with(|| ds.clone()).features.set_geometry(row, Some(rewritten), &mut rustgis_data::ZmDrops::default());
    }
    Ok(copy)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hostile rings are read or left as they are, never a panic: longitudes far past ±180°, a ring
    /// wound past [`rustgis_geom::MAX_LOOP_TURNS`], loops of two or three vertices, and holes that
    /// aren't finite. A polygon read comes out within ±180° and ±90°.
    #[test]
    fn hostile_rings_are_read_or_left_never_a_panic() {
        let c = Coord::new;
        let parallel = |lat: f64, from: f64, step: f64, n: usize| -> Vec<Coord> {
            let mut r: Vec<Coord> = (0..n).map(|i| c(from + step * i as f64, lat)).collect();
            r.push(c(from, lat));
            r
        };
        let rings: Vec<Vec<Vec<Coord>>> = vec![
            vec![parallel(80.0, 1e300, 30.0, 12)],
            vec![parallel(80.0, -1e15, 170.0, 300)],
            vec![parallel(80.0, 0.0, 120.0, 3)],
            vec![parallel(80.0, 0.0, 30.0, 12 * 17)],
            vec![parallel(80.0, 0.0, 30.0, 12), vec![c(0.0, 85.0), c(f64::INFINITY, 85.0), c(10.0, 86.0), c(0.0, 85.0)]],
            vec![parallel(80.0, 0.0, 30.0, 12), vec![]],
            vec![parallel(f64::MIN_POSITIVE, 0.0, 30.0, 12)],
            vec![parallel(89.999_999, 0.0, 30.0, 12)],
        ];
        for (i, rings) in rings.into_iter().enumerate() {
            let read = read_geometry(&Geometry::Polygon(vec![rings]), i % 2 == 0);
            if let Some(Geometry::Polygon(polys)) = &read {
                for v in polys.iter().flatten().flatten() {
                    assert!(v.x.abs() <= 180.0 + 1e-9 && v.y.abs() <= 90.0 + 1e-9, "{i}: {v:?}");
                }
            }
        }
        // A hole that covers all the cap: no area, not a refusal left as it was.
        let cap = parallel(80.0, 0.0, 30.0, 12);
        let wider = parallel(75.0, 0.0, -30.0, 12);
        assert_eq!(read_geometry(&Geometry::Polygon(vec![vec![cap.clone(), wider]]), false), Some(Geometry::Polygon(vec![])));
        // A hole written past 180° cuts the cap where it lies, on both sides of ±180°.
        let past = vec![c(170.0, 82.0), c(190.0, 82.0), c(190.0, 84.0), c(170.0, 84.0), c(170.0, 82.0)];
        let Some(Geometry::Polygon(read)) = read_geometry(&Geometry::Polygon(vec![vec![cap, past]]), false) else {
            panic!("the cap with its hole is read")
        };
        let inside = |x: f64, y: f64| {
            use geo::Contains;
            read.iter().any(|rings| {
                let ring = |r: &Vec<Coord>| LineString::new(r.iter().map(|v| GC { x: v.x, y: v.y }).collect());
                Polygon::new(ring(&rings[0]), rings[1..].iter().map(ring).collect()).contains(&geo::Point::new(x, y))
            })
        };
        assert!(!inside(175.0, 83.0) && !inside(-175.0, 83.0), "{read:?}");
        assert!(inside(0.0, 83.0) && inside(160.0, 83.0) && inside(-160.0, 83.0), "{read:?}");
        // A readable cap with a hole that can't be read: the polygon is left as it was, and the
        // notice says a ring of its polygon has no side to read.
        let cap = parallel(80.0, 0.0, 30.0, 12);
        assert_eq!(read_geometry(&Geometry::Polygon(vec![vec![cap, parallel(0.3, 0.0, -30.0, 12)]]), false), None);
        // A hole past 90° in a loop: left as it is, for the tool to refuse.
        let cap = parallel(80.0, 0.0, 30.0, 12);
        let past = vec![c(10.0, 85.0), c(12.0, 92.0), c(14.0, 85.0), c(10.0, 85.0)];
        assert_eq!(read_geometry(&Geometry::Polygon(vec![vec![cap, past]]), false), None);
        // Wound more than MAX_LOOP_TURNS times: left as it is.
        assert_eq!(read_geometry(&Geometry::Polygon(vec![vec![parallel(80.0, 0.0, 30.0, 12 * 17)]]), false), None);
    }
}
