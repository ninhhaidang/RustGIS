//! The ground a layout's map frame shows (#4495): the frame's box at its centre, scale, size and
//! rotation, as a ring around it, so its legend lists only the features the frame shows.

use rustgis_data::geometry::{polygon_contains, ring_contains, segment_intersects_extent};
use rustgis_data::{Dataset, Geometry};
use rustgis_geom::{Coord, Extent};

/// The ground a map frame shows, as a closed ring of places in longitude/latitude along its edges
/// (several along each, so a projection that bends them is followed closely).
#[derive(Clone, Debug, PartialEq)]
pub struct Ground {
    ring: Vec<Coord>,
    lonlat: Extent,
}

impl Ground {
    /// The ground inside `ring`, the outline of a frame in longitude/latitude, a place a sample.
    /// `None`, so a legend lists what it did before, when the outline can't stand for what the
    /// frame shows on a flat plane in longitude/latitude: a gap in it (a frame on the globe that
    /// shows the edge of the Earth), a place that isn't a number or lies past ±180° (a frame
    /// beyond the edge of the world), an outline that jumps across the antimeridian, or one with
    /// fewer than three places.
    pub fn from_lonlat(ring: &[Option<Coord>]) -> Option<Ground> {
        let ring: Vec<Coord> = ring.iter().copied().collect::<Option<_>>()?;
        if ring.len() < 3 || ring.iter().any(|c| !c.is_finite() || c.x.abs() > 180.0 || c.y.abs() > 90.0) {
            return None;
        }
        if ring.windows(2).any(|w| matches!(w, [a, b] if (a.x - b.x).abs() > 180.0)) {
            return None;
        }
        let mut lonlat = Extent::EMPTY;
        for c in &ring {
            lonlat.expand(*c);
        }
        Some(Ground { ring, lonlat })
    }

    /// The box around the ground in longitude/latitude.
    pub fn lonlat_extent(&self) -> Extent {
        self.lonlat
    }

    /// The ground in the coordinates `data` holds its geometry in, as its features are drawn
    /// ([`Dataset::shown_from_lonlat`]). `None` when a place of the outline has none there: the
    /// features are then all taken as shown, as before.
    pub fn in_own(&self, data: &Dataset) -> Option<OwnGround> {
        let to = data.shown_from_lonlat().ok()?;
        let ring: Vec<Coord> = self.ring.iter().map(|c| to.point(*c).filter(|p| p.is_finite())).collect::<Option<_>>()?;
        Some(OwnGround::new(ring))
    }

    /// Whether the box `e`, in longitude/latitude, lies wholly on the ground, so every feature in
    /// it is (a layer's extent, [`crate::Layer::extent`]): its corners inside the outline and no
    /// edge of the outline crossing it. An empty box lies nowhere.
    pub fn holds_lonlat(&self, e: &Extent) -> bool {
        OwnGround::new(self.ring.clone()).holds(e)
    }
}

/// [`Ground`] in a layer's own coordinates ([`Ground::in_own`]).
#[derive(Clone, Debug)]
pub struct OwnGround {
    ring: Vec<Coord>,
    extent: Extent,
    upright: bool,
}

impl OwnGround {
    /// The ground inside `ring`, closed, in some system's coordinates.
    fn new(ring: Vec<Coord>) -> OwnGround {
        let mut extent = Extent::EMPTY;
        for c in &ring {
            extent.expand(*c);
        }
        // An outline running along its box's edges (a frame upright in the layer's own system) is
        // that box, whose test is cheaper: each of its edges lies on one side of the box.
        let tol = 1e-9 * extent.width().max(extent.height()).max(1.0);
        let near = |a: f64, b: f64| (a - b).abs() <= tol;
        let on_side = |a: &Coord, b: &Coord| {
            (near(a.x, b.x) && (near(a.x, extent.min_x) || near(a.x, extent.max_x)))
                || (near(a.y, b.y) && (near(a.y, extent.min_y) || near(a.y, extent.max_y)))
        };
        let upright = ring.windows(2).all(|w| matches!(w, [a, b] if on_side(a, b)));
        OwnGround { ring, extent, upright }
    }

    /// Whether the box `e` lies wholly on the ground ([`Ground::holds_lonlat`]).
    pub fn holds(&self, e: &Extent) -> bool {
        if e.is_empty() || self.extent.is_empty() {
            return false;
        }
        let within_box =
            e.min_x >= self.extent.min_x && e.max_x <= self.extent.max_x && e.min_y >= self.extent.min_y && e.max_y <= self.extent.max_y;
        if self.upright || !within_box {
            return within_box;
        }
        let corners =
            [Coord::new(e.min_x, e.min_y), Coord::new(e.max_x, e.min_y), Coord::new(e.max_x, e.max_y), Coord::new(e.min_x, e.max_y)];
        let inside = |c: &Coord| ring_contains(&self.ring, *c) || self.on_outline(*c);
        // Corners inside and no edge of the outline meeting a side: the box is inside, as the
        // outline is one closed ring.
        corners.iter().all(inside)
            && !self.ring.windows(2).any(|w| match w {
                [a, b] => (0..4).any(|i| segments_cross(*a, *b, corners[i], corners[(i + 1) % 4])),
                _ => false,
            })
    }

    /// Whether any part of `g` lies on the ground: a place of it inside, an edge of it crossing the
    /// ground's outline, or a polygon of it around the whole ground.
    pub fn meets(&self, g: &Geometry) -> bool {
        let e = g.extent();
        if self.extent.is_empty() || !e.intersects(&self.extent) {
            return false;
        }
        if self.upright {
            // A shape whose box is in the ground's is on it, without walking it again.
            let within = e.min_x >= self.extent.min_x
                && e.max_x <= self.extent.max_x
                && e.min_y >= self.extent.min_y
                && e.max_y <= self.extent.max_y;
            return within || g.intersects_extent(&self.extent);
        }
        // On the outline counts as on the ground: the even-odd test leaves some of those places out.
        let inside = |c: &Coord| self.extent.contains(*c) && (ring_contains(&self.ring, *c) || self.on_outline(*c));
        match g {
            Geometry::Point(c) => inside(c),
            Geometry::MultiPoint(v) => v.iter().any(inside),
            Geometry::Line(parts) => parts.iter().any(|part| part.iter().any(inside) || self.crosses(part, false)),
            Geometry::Polygon(polys) => {
                polys.iter().any(|rings| {
                    rings.iter().any(|ring| ring.iter().any(inside) || self.crosses(ring, true))
                        // A polygon around the whole ground: one of its places is inside it.
                        || self.ring.first().is_some_and(|c| polygon_contains(rings, *c))
                })
            }
        }
    }

    /// Whether `c` lies on an edge of the ground's outline.
    fn on_outline(&self, c: Coord) -> bool {
        self.ring.windows(2).any(|w| matches!(w, [a, b] if segments_cross(*a, *b, c, c)))
    }

    /// Whether an edge of `path` (closed, for a ring) crosses an edge of the ground's outline.
    fn crosses(&self, path: &[Coord], closed: bool) -> bool {
        let closing = if closed { path.last().zip(path.first()).map(|(a, b)| (*a, *b)) } else { None };
        let edges = path.windows(2).filter_map(|w| match w {
            [a, b] => Some((*a, *b)),
            _ => None,
        });
        edges.chain(closing).any(|(a, b)| {
            // Only an edge that reaches the ground's box can cross its outline.
            segment_intersects_extent(a, b, &self.extent)
                && self.ring.windows(2).any(|w| matches!(w, [c, d] if segments_cross(a, b, *c, *d)))
        })
    }
}

/// Whether the segments `a`–`b` and `c`–`d` share a place, touching included.
fn segments_cross(a: Coord, b: Coord, c: Coord, d: Coord) -> bool {
    // The side of `p`–`q` that `r` is on: 1, -1, or 0 on its line (and for a number that isn't one).
    let side = |p: Coord, q: Coord, r: Coord| {
        let turn = (q.x - p.x) * (r.y - p.y) - (q.y - p.y) * (r.x - p.x);
        if turn > 0.0 {
            1.0
        } else if turn < 0.0 {
            -1.0
        } else {
            0.0
        }
    };
    let within = |p: Coord, q: Coord, r: Coord| r.x >= p.x.min(q.x) && r.x <= p.x.max(q.x) && r.y >= p.y.min(q.y) && r.y <= p.y.max(q.y);
    let (d1, d2, d3, d4) = (side(c, d, a), side(c, d, b), side(a, b, c), side(a, b, d));
    if d1 * d2 < 0.0 && d3 * d4 < 0.0 {
        return true;
    }
    (d1 == 0.0 && within(c, d, a)) || (d2 == 0.0 && within(c, d, b)) || (d3 == 0.0 && within(a, b, c)) || (d4 == 0.0 && within(a, b, d))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A layer's data in longitude/latitude.
    fn lonlat() -> Dataset {
        Dataset::new("", rustgis_data::GeometryType::Polygon, Vec::new())
    }

    fn square(x0: f64, y0: f64, w: f64) -> Geometry {
        Geometry::Polygon(vec![vec![vec![
            Coord::new(x0, y0),
            Coord::new(x0 + w, y0),
            Coord::new(x0 + w, y0 + w),
            Coord::new(x0, y0 + w),
            Coord::new(x0, y0),
        ]]])
    }

    /// A diamond (a frame turned 45°) around the origin, reaching 1° along each axis.
    fn diamond() -> OwnGround {
        let ring = [(1.0, 0.0), (0.0, 1.0), (-1.0, 0.0), (0.0, -1.0), (1.0, 0.0)].map(|(x, y)| Some(Coord::new(x, y)));
        Ground::from_lonlat(&ring).and_then(|g| g.in_own(&lonlat())).unwrap()
    }

    #[test]
    fn a_turned_frame_meets_what_lies_on_it_only() {
        let g = diamond();
        assert!(!g.upright);
        assert!(g.meets(&Geometry::Point(Coord::new(0.1, 0.1))));
        // In the diamond's box, off the diamond.
        assert!(!g.meets(&Geometry::Point(Coord::new(0.9, 0.9))));
        assert!(!g.meets(&square(0.7, 0.7, 0.2)));
        // A polygon around the whole diamond, and one crossing its edge with no place in it.
        assert!(g.meets(&square(-5.0, -5.0, 10.0)));
        assert!(g.meets(&Geometry::Line(vec![vec![Coord::new(-2.0, 0.2), Coord::new(2.0, 0.2)]])));
        assert!(!g.meets(&Geometry::Line(vec![vec![Coord::new(0.6, 0.9), Coord::new(0.9, 0.6)]])));
    }

    /// A box lies wholly on the ground when its corners are inside and no edge of the outline
    /// meets its sides: in the diamond's box but past its edge, it doesn't.
    #[test]
    fn a_ground_holds_a_box_inside_it_alone() {
        let ring = [(1.0, 0.0), (0.0, 1.0), (-1.0, 0.0), (0.0, -1.0), (1.0, 0.0)].map(|(x, y)| Some(Coord::new(x, y)));
        let g = Ground::from_lonlat(&ring).unwrap();
        assert!(g.holds_lonlat(&Extent::new(-0.3, -0.3, 0.3, 0.3)));
        assert!(!g.holds_lonlat(&Extent::new(-0.3, -0.3, 0.8, 0.8)));
        assert!(!g.holds_lonlat(&Extent::new(-2.0, -2.0, 2.0, 2.0)));
        assert!(!g.holds_lonlat(&Extent::EMPTY));
        let upright = [(0.0, 0.0), (2.0, 0.0), (2.0, 1.0), (0.0, 1.0), (0.0, 0.0)].map(|(x, y)| Some(Coord::new(x, y)));
        let g = Ground::from_lonlat(&upright).unwrap();
        assert!(g.holds_lonlat(&Extent::new(0.0, 0.0, 2.0, 1.0)));
        assert!(!g.holds_lonlat(&Extent::new(0.5, 0.5, 2.5, 0.9)));
    }

    /// A place on the outline, a corner or along an edge, is on the ground; one just past it isn't.
    #[test]
    fn a_place_on_the_outline_is_on_the_ground() {
        let g = diamond();
        for c in [Coord::new(1.0, 0.0), Coord::new(0.5, 0.5), Coord::new(-0.25, -0.75)] {
            assert!(g.meets(&Geometry::Point(c)), "{c:?}");
            assert!(g.meets(&Geometry::MultiPoint(vec![Coord::new(5.0, 5.0), c])), "{c:?}");
            assert!(g.meets(&Geometry::Line(vec![vec![c]])), "{c:?}");
        }
        for c in [Coord::new(1.0001, 0.0), Coord::new(0.5001, 0.5001)] {
            assert!(!g.meets(&Geometry::Point(c)), "{c:?}");
            assert!(!g.meets(&Geometry::Line(vec![vec![c]])), "{c:?}");
        }
    }

    #[test]
    fn an_upright_frame_is_its_box() {
        let ring = [(0.0, 0.0), (2.0, 0.0), (2.0, 1.0), (0.0, 1.0), (0.0, 0.0)].map(|(x, y)| Some(Coord::new(x, y)));
        let g = Ground::from_lonlat(&ring).and_then(|g| g.in_own(&lonlat())).unwrap();
        assert!(g.upright);
        assert!(g.meets(&square(1.5, 0.5, 1.0)));
        assert!(!g.meets(&square(3.0, 0.0, 1.0)));
    }

    #[test]
    fn an_outline_that_cant_stand_for_the_ground_gives_none() {
        let gap = [Some(Coord::new(0.0, 0.0)), None, Some(Coord::new(1.0, 1.0)), Some(Coord::new(0.0, 1.0))];
        assert_eq!(Ground::from_lonlat(&gap), None);
        let across = [(170.0, 0.0), (-170.0, 0.0), (-170.0, 10.0), (170.0, 10.0), (170.0, 0.0)].map(|(x, y)| Some(Coord::new(x, y)));
        assert_eq!(Ground::from_lonlat(&across), None);
        let beyond = [(170.0, 0.0), (190.0, 0.0), (190.0, 10.0), (170.0, 10.0)].map(|(x, y)| Some(Coord::new(x, y)));
        assert_eq!(Ground::from_lonlat(&beyond), None);
        assert_eq!(Ground::from_lonlat(&[Some(Coord::new(f64::NAN, 0.0)); 4]), None);
    }
}
