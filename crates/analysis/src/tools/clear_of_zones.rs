//! Erase's and Update's shortcut for a feature clear of the edges of the polygons it may meet
//! ([`ZoneEdges`]): kept or dropped as the overlay would, without running it.

use super::*;
use std::sync::OnceLock;

/// The zones' edges, and the plane all of them span. An edge index ([`MaskEdges`]) is made when a
/// feature first needs it, on any thread, and kept for the run: about 22 bytes an edge, where the
/// zone's own vertex takes 16. They and their table are kept within about a quarter of the scratch
/// memory, by an estimate. Making one is a single step with no look at Cancel, as its [`OnceLock`],
/// where other threads wait for it, can't be left half made; testing its zone once takes longer.
pub(super) struct ZoneEdges<'a> {
    zones: &'a [Zone],
    /// The extent of every zone, in the run's plane.
    total: Extent,
    kept: Vec<Kept>,
    /// What the table and the indexes hold once all are made, about.
    bytes: usize,
}

enum Kept {
    /// So few edges that they are gone through each time, and nothing is held for them.
    Few,
    Index(Box<OnceLock<MaskEdges>>),
    /// Past the memory the indexes may take, or a ring of a single point, which has no edge to find:
    /// left to the overlay.
    Left,
}

impl Kept {
    /// What is kept for a zone with `room` bytes left, and about what it will hold.
    fn of(poly: &MultiPolygon<f64>, room: usize) -> (Self, usize) {
        let points = || MaskEdges::rings_of(poly).map(|(_, _, ring)| ring.0.len());
        if points().any(|n| n == 1) {
            return (Kept::Left, 0);
        }
        let edges: usize = points().map(|n| n.saturating_sub(1)).sum();
        if edges <= ExtentIndex::MAX_LINEAR_FEATURES {
            return (Kept::Few, 0);
        }
        let more = ExtentIndex::estimated_storage_bytes(edges)
            .saturating_add(points().count().saturating_mul(size_of::<(usize, usize, usize)>()))
            .saturating_add(size_of::<OnceLock<MaskEdges>>());
        if more > room { (Kept::Left, 0) } else { (Kept::Index(Box::default()), more) }
    }
}

impl<'a> ZoneEdges<'a> {
    /// Looks at Cancel between zones.
    pub(super) fn new(zones: &'a [Zone]) -> Result<Self, crate::control::Cancelled> {
        Self::within(zones, crate::parallel::scratch_budget() / 4)
    }

    fn within(zones: &'a [Zone], most: usize) -> Result<Self, crate::control::Cancelled> {
        let (mut total, mut kept) = (Extent::EMPTY, Vec::new());
        // Without room for the table, it stays empty and every zone is left to the overlay.
        let table = zones.len().saturating_mul(size_of::<Kept>());
        let listed = table <= most && kept.try_reserve_exact(zones.len()).is_ok();
        let mut bytes = if listed { table } else { 0 };
        for z in zones {
            crate::control::check()?;
            total = total.union(&z.plane);
            if listed {
                let (one, more) = Kept::of(&z.poly, most - bytes);
                kept.push(one);
                bytes += more;
            }
        }
        Ok(ZoneEdges { zones, total, kept, bytes })
    }

    /// A thread's scratch memory, `work`, raised by as much as `bytes`, which they share, takes from it.
    pub(super) fn beside(&self, work: usize) -> usize {
        let budget = crate::parallel::scratch_budget();
        let free = budget.saturating_sub(self.bytes).max(1);
        usize::try_from(work as u128 * budget as u128 / free as u128).unwrap_or(usize::MAX).max(work)
    }

    /// Those of `near`, the zones a polygon or line may meet, that are left to test and cut by, in
    /// order: all but the ones it is clear of and outside, which [`outside`]'s test never picks. `None`
    /// when a single zone is left and the feature is inside it, clear of its edges: nothing of it
    /// remains. Inside one of several, it is left to the overlay, which cuts by their union: an invalid
    /// zone's reversed part can take away from that what another covers.
    pub(super) fn left_of(&self, g: &Geometry, near: Vec<usize>) -> Option<Vec<usize>> {
        let mut ext = projected_extent(g);
        // As Clip widens it ([`clip_on`]): eight steps of the coarsest grid any overlay here uses.
        let domain = self.total.union(&ext);
        ext = ext.padded(0.0, domain.width().max(domain.height()) / f64::from(1_u32 << 27));
        let Some(first) = point_to_place(g, &ext) else { return Some(near) };
        let mut inside = false;
        let mut left = Vec::with_capacity(near.len());
        for i in near {
            let place = self.place(i, first, &ext);
            if place != Place::Outside {
                inside = place == Place::Inside;
                left.push(i);
            }
        }
        (left.len() != 1 || !inside).then_some(left)
    }

    fn place(&self, i: usize, first: geo::Coord<f64>, ext: &Extent) -> Place {
        let (Some(zone), Some(kept)) = (self.zones.get(i), self.kept.get(i)) else { return Place::Edge };
        let edges = match kept {
            Kept::Few => &MaskEdges::new(&zone.poly),
            Kept::Index(cell) => cell.get_or_init(|| MaskEdges::new(&zone.poly)),
            Kept::Left => return Place::Edge,
        };
        match place_at(Some(first), ext, &zone.poly, edges) {
            Place::Inside if !odd_edges_east(first, zone, edges) => Place::Edge,
            place => place,
        }
    }
}

/// One of the points of a polygon or line whose place is that of all of it, when its padded box
/// `ext` has no zone edge in it: `None` for one to leave to the overlay, a polygon [`fit_to_place`]
/// refuses, a line with a coordinate that isn't a number or a part of under two points, or points.
fn point_to_place(g: &Geometry, ext: &Extent) -> Option<geo::Coord<f64>> {
    match g {
        Geometry::Polygon(_) => to_multipolygon(g).filter(|whole| fit_to_place(whole, ext))?.coords_iter().next(),
        Geometry::Line(parts) => {
            let fit = |p: &Vec<Coord>| p.len() > 1 && !p.iter().any(crate::convert::not_finite);
            let first = parts.iter().all(fit).then(|| parts.first()?.first().copied()).flatten()?;
            let c = crate::convert::to_plane(first);
            Some(geo::Coord { x: c.x, y: c.y })
        }
        Geometry::Point(_) | Geometry::MultiPoint(_) => None,
    }
}

/// Whether an odd number of `zone`'s edges pass east of `c`, a point whose surroundings have none: the
/// overlay's even-odd fill covers it then. Where a ring goes round twice, [`place_at`] says inside (as
/// the test that picks the zones does) and the overlay takes nothing away. Exact: an edge level with
/// `c` is wholly to one side of it, so no crossing is computed.
fn odd_edges_east(c: geo::Coord<f64>, zone: &Zone, edges: &MaskEdges) -> bool {
    let mut odd = false;
    edges.grid.any_candidate(&Extent::new(c.x, c.y, zone.plane.max_x.max(c.x), c.y), |i| {
        if let Some([a, b]) = edges.edge(&zone.poly, i) {
            odd ^= (a.y > c.y) != (b.y > c.y) && a.x > c.x;
        }
        false
    });
    odd
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numbers from 0 to 1, the same on every run.
    struct Rolls(u64);

    impl Rolls {
        fn next(&mut self) -> f64 {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 40) as f64 / (1u64 << 24) as f64
        }

        fn to(&mut self, n: usize) -> usize {
            (self.next() * n as f64) as usize
        }
    }

    fn ring(mut pts: Vec<Coord>) -> Vec<Coord> {
        pts.push(pts[0]);
        pts
    }

    fn square(x: f64, y: f64, s: f64) -> Vec<Coord> {
        ring([(x, y), (x + s, y), (x + s, y + s), (x, y + s)].map(|(x, y)| Coord::new(x, y)).to_vec())
    }

    /// An outline of `n` points, `turns` times round: more than once, it covers its middle twice over.
    fn star(rolls: &mut Rolls, (x, y, r): (f64, f64, f64), n: usize, turns: usize) -> Vec<Coord> {
        let at = |i: usize| i as f64 * std::f64::consts::TAU * turns as f64 / n as f64;
        ring((0..n).map(|i| (at(i), r * (0.4 + 0.6 * rolls.next()))).map(|(a, r)| Coord::new(x + r * a.cos(), y + r * a.sin())).collect())
    }

    /// Two triangles meeting at a point, wound opposite ways, the left one larger when `lean` is above 1.
    fn bow_tie(x: f64, y: f64, s: f64, lean: f64) -> Vec<Coord> {
        let w = s * lean;
        ring([(-w, -w), (s, s), (s, -s), (-w, w)].map(|(dx, dy)| Coord::new(x + dx, y + dy)).to_vec())
    }

    fn zone_shape(rolls: &mut Rolls) -> Geometry {
        let at @ (x, y, r) = (rolls.next(), rolls.next(), 0.1 + 0.4 * rolls.next());
        let n = 5 + rolls.to(60);
        Geometry::Polygon(match rolls.to(8) {
            0 => vec![vec![star(rolls, at, n, 1), star(rolls, (x, y, r * 0.5), 12, 1)]],
            1 => vec![vec![star(rolls, at, 2 * n + 1, 2)]],
            2 => vec![vec![bow_tie(x, y, r, 1.0 + rolls.next())]],
            3 => vec![vec![star(rolls, at, n, 1)], vec![star(rolls, (x + r, y, r), n, 1)]],
            4 => vec![vec![square(x, y, 0.05)]],
            _ => vec![vec![star(rolls, at, n, 1)]],
        })
    }

    /// A feature about the zones: many share a zone's vertices or edges, or miss them by less or more
    /// than the overlay's grid.
    fn feature(rolls: &mut Rolls, zones: &[Geometry]) -> Geometry {
        let mut c = Coord::new(rolls.next() * 1.2 - 0.1, rolls.next() * 1.2 - 0.1);
        let s = 0.001 + 0.03 * rolls.next();
        let mut side = Coord::new(c.x + s, c.y);
        if let Geometry::Polygon(polys) = &zones[rolls.to(zones.len())]
            && rolls.to(3) == 0
        {
            let edge = &polys[0][0][rolls.to(polys[0][0].len() - 1)..];
            let off = [0.0, 1e-10, 1e-9, 1e-8, 1e-7][rolls.to(5)];
            (c, side) = (Coord::new(edge[0].x + off, edge[0].y), Coord::new(edge[1].x + off, edge[1].y));
        }
        let (x, y) = (c.x, c.y);
        let tip = Coord::new((x + side.x) / 2.0 + rolls.next() * s, (y + side.y) / 2.0 + s);
        match rolls.to(12) {
            0 => Geometry::Polygon(vec![vec![bow_tie(x, y, s, 1.0)]]),
            1 => Geometry::Polygon(vec![vec![square(x, y, s), square(x + s / 4.0, y + s / 4.0, s / 2.0)]]),
            2 => Geometry::Polygon(vec![vec![square(x, y, s)], vec![square(x + s / 2.0, y, s)]]),
            3 => Geometry::Polygon(vec![vec![square(x, y, s)], vec![square(rolls.next(), y, s)]]),
            4 => Geometry::Polygon(vec![vec![ring(vec![c, side, tip, side])]]),
            5 => Geometry::Polygon(vec![vec![star(rolls, (x, y, s), 15, 2)]]),
            6 => Geometry::Line(vec![vec![c, tip, side]]),
            7 => Geometry::Line(vec![vec![c, side, tip, c], vec![tip, Coord::new(x, y + s)]]),
            8 => Geometry::Line(vec![vec![c, tip], vec![side]]),
            9 => Geometry::Point(c),
            _ => Geometry::Polygon(vec![vec![ring(vec![c, side, tip])]]),
        }
    }

    /// With the edges, every feature comes out as it does without them, to the bit, cut by the same
    /// zones: layouts of one zone and of many, apart and overlapping, valid or not.
    #[test]
    fn the_shortcut_gives_what_the_overlay_gives() {
        let mut rolls = Rolls(6);
        // Features dropped at once, kept at once, and left to the overlay.
        let mut ways = [0; 3];
        for layout in 0..240 {
            let n = [1, 1, 2, 3, 5, 40][layout % 6];
            let mut shapes: Vec<Geometry> = (0..n).map(|_| zone_shape(&mut rolls)).collect();
            if layout.is_multiple_of(7) {
                shapes.push(Geometry::Polygon(vec![vec![square(150.0, -60.0, 1.0)]]));
            }
            let mut layer = Dataset::new("zones", GeometryType::Polygon, vec![]);
            shapes.iter().for_each(|g| layer.push(Some(g.clone()), vec![]));
            let zones: Vec<Zone> =
                shapes.iter().enumerate().map(|(row, g)| Zone::new(row, g.extent(), zone_of(polygon_of(g).unwrap()))).collect();
            let index = ExtentIndex::new(zones.iter().map(|z| z.ext));
            let at_poles = AtPoles::new(zones.iter().map(|z| poles(&z.ext)));
            let edges = ZoneEdges::new(&zones).unwrap();
            for i in 0..60 {
                let g = feature(&mut rolls, &shapes);
                let written = (i % 2 == 0).then_some(&layer);
                let rest = |edges| {
                    let rest = outside(&g, &zones, (&index, &at_poles), written, edges).unwrap();
                    rest.map(|r| format!("{:?} {} {:?}", r.geometry, r.overlaid, r.hit.iter().map(|z| z.row).collect::<Vec<_>>()))
                };
                assert_eq!(rest(Some(&edges)), rest(None), "layout {layout}: {g:?} by {shapes:?}");
                let near = meeting(&g, &g.extent(), &zones, (&index, &at_poles));
                if !near.is_empty() {
                    ways[edges.left_of(&g, near).map_or(0, |left| if left.is_empty() { 1 } else { 2 })] += 1;
                }
            }
        }
        assert!(ways.iter().all(|&n| n > 300), "{ways:?}");
    }

    /// A feature within the padding of an edge, which its own box misses, is left to the overlay.
    #[test]
    fn a_feature_within_the_padding_is_left_to_the_overlay() {
        let g = Geometry::Polygon(vec![vec![square(0.0, 0.0, 1.0)]]);
        let zones = [Zone::new(0, g.extent(), polygon_of(&g).unwrap())];
        let edges = ZoneEdges::new(&zones).unwrap();
        // The padding is about 7e-9 degrees here.
        let left = |x: f64| edges.left_of(&Geometry::Polygon(vec![vec![square(x, 0.4, 0.1)]]), vec![0]);
        assert_eq!([left(1e-9), left(1e-7)], [Some(vec![0]), None]);
    }

    /// The indexes and their table stop at the memory they are given, past which a zone is left to
    /// the overlay, and Cancel stops them between zones.
    #[test]
    fn the_edge_indexes_keep_within_their_memory() {
        let mut rolls = Rolls(1);
        let zones: Vec<Zone> = (0..4)
            .map(|i| Geometry::Polygon(vec![vec![star(&mut rolls, (f64::from(i) * 3.0, 0.0, 1.0), 1000, 1)]]))
            .map(|g| Zone::new(0, g.extent(), zone_of(polygon_of(&g).unwrap())))
            .collect();
        let within = |most| ZoneEdges::within(&zones, most).unwrap();
        let all = within(usize::MAX).bytes;
        let some = within(all * 3 / 4);
        let square = |zone: usize| Geometry::Polygon(vec![vec![square(zone as f64 * 3.0, 0.0, 0.1)]]);
        let left = [0, 1, 2, 3].map(|zone| some.left_of(&square(zone), vec![zone]));
        assert_eq!(left, [None, None, Some(vec![2]), Some(vec![3])]);
        let held: usize = some.kept.iter().filter_map(|k| if let Kept::Index(c) = k { c.get() } else { None }).map(|e| e.bytes).sum();
        assert!(held > 0 && held + size_of_val(&some.kept[..]) <= some.bytes && some.bytes <= all * 3 / 4);
        // No room for the table: nothing is held.
        let none = within(size_of_val(&some.kept[..]) - 1);
        assert_eq!((none.bytes, none.kept.capacity(), none.left_of(&square(0), vec![0])), (0, 0, Some(vec![0])));
        let _run = crate::control::install(Some(crate::control::Control::cancelled_at_look(3)));
        assert!(ZoneEdges::new(&zones).is_err());
    }
}
