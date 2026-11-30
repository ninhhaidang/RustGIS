//! Boolean operations on polygons, for every crate: union, intersection, difference, and lines cut
//! by polygons.
//!
//! They run on i_overlay 9. Geo 0.33's own ([`geo::BooleanOps`], `geo::unary_union`) run on
//! i_overlay 4.5, which can loop forever on valid polygons while it extracts contours and drops
//! polygons whose first ring has no clear winding; `clippy.toml` refuses them.
//!
//! The arithmetic is on an integer grid fitted to each operation's extent ([`grid_step`]), about
//! 2^30 steps across. The grid is also the tolerance: corners nearer than a step meet, so neighbours
//! whose shared edges differ by rounding (each reprojected on its own) merge without pinholes. A finer grid
//! (the engine's 64-bit one) leaves those gaps open.
//!
//! An operation is one step on one thread, with no Cancel check inside it: a caller looks at Cancel
//! between operations.

use geo::orient::Direction;
use geo::{LineString, MapCoords, MultiLineString, MultiPolygon, Orient, Polygon};
pub use i_overlay9::core::fill_rule::FillRule;
use i_overlay9::core::overlay::ShapeType;
use i_overlay9::core::overlay_rule::OverlayRule;
use i_overlay9::float::overlay::{FloatOverlay, OverlayOptions};
use i_overlay9::float::string_overlay::FloatStringOverlay;
use i_overlay9::i_float::adapter::FloatPointAdapter;
use i_overlay9::string::clip::ClipRule;

/// What an operation keeps of two areas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpType {
    Intersection,
    Union,
    Difference,
}

impl From<OpType> for OverlayRule {
    fn from(op: OpType) -> Self {
        match op {
            OpType::Intersection => Self::Intersect,
            OpType::Union => Self::Union,
            OpType::Difference => Self::Difference,
        }
    }
}

type Point = [f64; 2];
type Adapter = FloatPointAdapter<Point, i32>;

/// A ring as the overlay takes it, its closing point left off.
fn path(ring: &LineString<f64>) -> Vec<Point> {
    ring.0.split_last().map_or(&[][..], |(_, open)| open).iter().map(|c| [c.x, c.y]).collect()
}

fn paths(polys: &[Polygon<f64>]) -> Vec<Vec<Point>> {
    polys.iter().filter(|p| finite(p)).flat_map(|p| std::iter::once(p.exterior()).chain(p.interiors())).map(path).collect()
}

/// Whether a polygon's coordinates are all finite. One that has others encloses no area that can be
/// told, so the operations leave it out; tools count such features before they come here.
fn finite(p: &Polygon<f64>) -> bool {
    std::iter::once(p.exterior()).chain(p.interiors()).flat_map(|r| &r.0).all(|c| c.x.is_finite() && c.y.is_finite())
}

/// The engine panics on coordinates past 2^500 (about 3.27e150), and can't scale an extent near the
/// smallest floats. Coordinates with any past it are taken from the first one, and brought within
/// range by a power of two if they are still past it; ones all that small are enlarged by a power of
/// two. Neither loses what the grid over them can hold: a difference is exact, or rounded by far less
/// than a step of the grid.
#[derive(Clone, Copy, PartialEq)]
struct Near {
    origin: Point,
    by: f64,
}

const TOO_FAR: f64 = 3.27e150;
/// 2^-500.
const TOO_SMALL: f64 = f64::from_bits(((1023 - 500) as u64) << 52);
/// 2^-525, which takes a difference of any two floats within 2^500, and its reciprocal.
const NEARER: f64 = f64::from_bits(((1023 - 525) as u64) << 52);
const LARGER: f64 = f64::from_bits(((1023 + 525) as u64) << 52);

impl Near {
    /// Nothing to do: every coordinate is within range.
    const AS_IS: Near = Near { origin: [0.0, 0.0], by: 1.0 };

    /// What the points need.
    fn of(pts: impl Iterator<Item = Point> + Clone) -> Near {
        let largest = pts.clone().flatten().fold(0.0_f64, |m, v| m.max(v.abs()));
        if largest > 0.0 && largest < TOO_SMALL {
            return Near { by: LARGER, ..Near::AS_IS };
        }
        if largest <= TOO_FAR {
            return Near::AS_IS;
        }
        let origin = pts.clone().next().unwrap_or_default();
        // A difference past the largest float is infinite, so past it too.
        let spread = pts.into_iter().any(|p| (p[0] - origin[0]).abs() > TOO_FAR || (p[1] - origin[1]).abs() > TOO_FAR);
        Near { origin, by: if spread { NEARER } else { 1.0 } }
    }

    fn to(self, [x, y]: Point) -> Point {
        let one = |v: f64, o: f64| if self.by == 1.0 { v - o } else { v * self.by - o * self.by };
        [one(x, self.origin[0]), one(y, self.origin[1])]
    }

    fn bring(self, paths: &mut [Vec<Point>]) {
        if self != Near::AS_IS {
            for p in paths.iter_mut().flatten() {
                *p = self.to(*p);
            }
        }
    }

    /// A point of a result, taken back. One the grid rounds past the largest float stays there, and
    /// adding 0 takes the sign off a negative zero.
    fn back(self, [x, y]: Point) -> (f64, f64) {
        let one = |v: f64, o: f64| {
            let v = if self.by == 1.0 { v + o } else { (v + o * self.by) / self.by };
            v.clamp(f64::MIN, f64::MAX) + 0.0
        };
        (one(x, self.origin[0]), one(y, self.origin[1]))
    }
}

fn points<'a>(a: &'a [Vec<Point>], b: &'a [Vec<Point>]) -> impl Iterator<Item = &'a Point> + Clone {
    a.iter().flatten().chain(b.iter().flatten())
}

fn count(paths: &[Vec<Point>]) -> usize {
    paths.iter().map(Vec::len).sum()
}

fn multipolygon(shapes: Vec<Vec<Vec<Point>>>, near: Near) -> MultiPolygon<f64> {
    let polygon = |shape: Vec<Vec<Point>>| {
        // Polygon::new closes the rings.
        let mut rings = shape.into_iter().map(|path| path.into_iter().map(|p| near.back(p)).collect::<Vec<_>>()).map(LineString::from);
        Polygon::new(rings.next().unwrap_or_else(LineString::empty), rings.collect())
    };
    MultiPolygon::new(shapes.into_iter().map(polygon).collect())
}

/// The step of the grid the points are rounded to: half the larger side of their extent, `h`, is
/// about 2^29 steps (2^(29 - round(log2 h)) steps a unit of the coordinates). `None` when there is no
/// such grid: an extent that is empty, not finite, or so large or so small that the scale or the step
/// isn't a finite number.
pub fn grid_step(pts: impl Iterator<Item = (f64, f64)>) -> Option<f64> {
    let (mut lo_x, mut lo_y, mut hi_x, mut hi_y) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for (x, y) in pts {
        if !(x.is_finite() && y.is_finite()) {
            return None;
        }
        (lo_x, lo_y, hi_x, hi_y) = (lo_x.min(x), lo_y.min(y), hi_x.max(x), hi_y.max(y));
    }
    let half = (hi_x - lo_x).max(hi_y - lo_y) * 0.5;
    if !(half.is_finite() && half > 0.0) {
        return None;
    }
    let e = 29.0 - half.log2().round();
    let (scale, step) = (e.exp2(), (-e).exp2());
    (scale.is_normal() && step.is_normal()).then_some(step)
}

/// The grid for `pts`, at [`grid_step`]'s step: coordinates up to 2^29.5 steps from its middle, within
/// the 2^30 the engine's 32-bit arithmetic takes (the 30 bits asked for, which it checks). Points with
/// no such step (all one point, or an extent near the limits of a float) get the engine's own grid.
fn adapter<'a>(pts: impl Iterator<Item = &'a Point> + Clone) -> Adapter {
    grid_step(pts.clone().map(|&[x, y]| (x, y)))
        .and_then(|step| Adapter::try_with_iter_and_scale_and_coordinate_bits(pts.clone(), step.recip(), 30).ok())
        .unwrap_or_else(|| Adapter::with_iter_conservative(pts))
}

/// Runs `rule` on paths of finite coordinates.
fn overlay(mut subject: Vec<Vec<Point>>, mut clip: Vec<Vec<Point>>, rule: OverlayRule, fill: FillRule) -> MultiPolygon<f64> {
    let near = Near::of(points(&subject, &clip).copied());
    near.bring(&mut subject);
    near.bring(&mut clip);
    let grid = adapter(points(&subject, &clip));
    let room = count(&subject).saturating_add(count(&clip));
    let shapes = FloatOverlay::new_custom(grid, OverlayOptions::<f64, i32>::ogc(), Default::default(), room)
        .unsafe_add_source(&subject, ShapeType::Subject)
        .unsafe_add_source(&clip, ShapeType::Clip)
        .overlay(rule, fill);
    multipolygon(shapes, near)
}

/// Polygons the overlay operations take: one, or several.
pub trait Overlay {
    /// The polygons.
    fn polygons(&self) -> &[Polygon<f64>];

    /// `op` of the two areas, each filled by `fill`. A polygon with a coordinate that isn't finite is
    /// left out.
    fn boolean_op_with_fill_rule(&self, other: &impl Overlay, op: OpType, fill: FillRule) -> MultiPolygon<f64> {
        overlay(paths(self.polygons()), paths(other.polygons()), op.into(), fill)
    }

    /// What both cover. Each side's polygons mustn't overlap each other.
    fn intersection(&self, other: &impl Overlay) -> MultiPolygon<f64> {
        self.boolean_op_with_fill_rule(other, OpType::Intersection, FillRule::EvenOdd)
    }

    /// What either covers. Each side's polygons mustn't overlap each other.
    fn union(&self, other: &impl Overlay) -> MultiPolygon<f64> {
        self.boolean_op_with_fill_rule(other, OpType::Union, FillRule::EvenOdd)
    }

    /// What `self` covers and `other` doesn't. Each side's polygons mustn't overlap each other.
    fn difference(&self, other: &impl Overlay) -> MultiPolygon<f64> {
        self.boolean_op_with_fill_rule(other, OpType::Difference, FillRule::EvenOdd)
    }

    /// The stretches of `lines` inside the polygons or on their edges; those outside when `invert`.
    /// A polygon with a coordinate that isn't finite is left out, and a line breaks at one.
    fn clip(&self, lines: &MultiLineString<f64>, invert: bool) -> MultiLineString<f64> {
        let mut shape = paths(self.polygons());
        let mut strings: Vec<Vec<Point>> = lines
            .0
            .iter()
            .flat_map(|l| l.0.split(|c| !(c.x.is_finite() && c.y.is_finite())))
            .filter(|run| run.len() > 1)
            .map(|run| run.iter().map(|c| [c.x, c.y]).collect())
            .collect();
        let near = Near::of(points(&shape, &strings).copied());
        near.bring(&mut shape);
        near.bring(&mut strings);
        let grid = adapter(points(&shape, &strings));
        let cut = FloatStringOverlay::with_adapter(grid, count(&shape).saturating_add(count(&strings)))
            .unsafe_add_shapes(&shape)
            .unsafe_add_string_lines(&strings)
            .clip_string_lines_with_solver(FillRule::EvenOdd, ClipRule { invert, boundary_included: true }, Default::default());
        let line = |path: Vec<Point>| LineString::from(path.into_iter().map(|p| near.back(p)).collect::<Vec<_>>());
        MultiLineString::new(cut.into_iter().map(line).collect())
    }
}

impl Overlay for Polygon<f64> {
    fn polygons(&self) -> &[Polygon<f64>] {
        std::slice::from_ref(self)
    }
}

impl Overlay for MultiPolygon<f64> {
    fn polygons(&self) -> &[Polygon<f64>] {
        &self.0
    }
}

/// Twice a path's signed area, taken from its first vertex so that large coordinates don't cancel out.
fn double_area(path: &[Point]) -> f64 {
    let Some(&[ox, oy]) = path.first() else { return 0.0 };
    let next = path.iter().cycle().skip(1);
    path.iter().zip(next).map(|(&[ax, ay], &[bx, by])| (ax - ox) * (by - oy) - (bx - ox) * (ay - oy)).sum()
}

/// Whether a ring of this path encloses nothing `on` the union's grid. Rounding to it
/// moves each vertex by at most half a step on each axis, which changes its signed area by less than its length times a step and a
/// squared step a vertex: one with more has some. The overlay tells for the rest.
fn encloses_nothing(path: &[Point], double_area: f64, on: &Grid) -> bool {
    let length: f64 = path.iter().zip(path.iter().cycle().skip(1)).map(|(a, b)| (b[0] - a[0]).hypot(b[1] - a[1])).sum();
    let some = on.step.is_some_and(|step| double_area.abs() > 2.0 * (2.0 * length + path.len() as f64 * step) * step);
    let on_grid = || {
        FloatOverlay::new_custom(on.adapter.clone(), OverlayOptions::<f64, i32>::ogc(), Default::default(), path.len())
            .unsafe_add_source(path, ShapeType::Subject)
            .overlay(OverlayRule::Subject, FillRule::NonZero)
    };
    !some && on_grid().is_empty()
}

/// The union of `polys`, which may overlap and wind either way. Each ring is oriented by its signed
/// area: geo reads the turn at its least vertex, which a spike there leaves missing and nearly
/// coincident vertices there can leave wrong. At exactly zero (a collapsed ring, or lobes that
/// cancel out) it keeps geo's direction, and the positive fill keeps only what it goes around
/// counterclockwise. An exterior that encloses nothing is taken without its holes, which would cut
/// other polygons. A polygon with a coordinate that isn't finite is left out.
pub fn union_all<'a, P>(polys: P) -> MultiPolygon<f64>
where
    P: IntoIterator<Item = &'a Polygon<f64>>,
    P::IntoIter: Clone,
{
    let polys = polys.into_iter().filter(|p| finite(p));
    // Brought near first, so that orienting and measuring a ring are the same at any size.
    let all = || polys.clone().flat_map(|p| std::iter::once(p.exterior()).chain(p.interiors())).flat_map(|r| &r.0);
    if all().all(|c| ordinary(c.x) && ordinary(c.y)) {
        return union_near(polys);
    }
    let near = Near::of(all().map(|c| [c.x, c.y]));
    // A stray tiny coordinate among ordinary ones needs nothing, and no copy.
    if near == Near::AS_IS {
        return union_near(polys);
    }
    let moved: Vec<Polygon<f64>> = polys.map(|p| p.map_coords(|c| near.to([c.x, c.y]).into())).collect();
    union_near(moved.iter()).map_coords(|c| near.back([c.x, c.y]).into())
}

/// Whether a coordinate is of a size the engine takes as it is.
fn ordinary(v: f64) -> bool {
    v == 0.0 || (TOO_SMALL..=TOO_FAR).contains(&v.abs())
}

/// [`union_all`] of polygons within range.
fn union_near<'a>(polys: impl Iterator<Item = &'a Polygon<f64>> + Clone) -> MultiPolygon<f64> {
    let mut holed = false;
    let mut on = Grid::of(polys.clone().inspect(|p| holed |= !p.interiors().is_empty()).flat_map(|p| &p.exterior().0).map(|c| [c.x, c.y]));
    let mut subject = rings(polys.clone(), &on);
    // A hole outside every exterior can make the grid coarser, one that holds fewer exteriors. Each
    // time round it is at least twice as coarse.
    let coarser =
        |subject: &[Vec<Point>], on: &Grid| holed.then(|| Grid::of(subject.iter().flatten().copied())).filter(|all| all.step > on.step);
    while let Some(all) = coarser(&subject, &on) {
        on = all;
        // Not two copies at a time.
        drop(subject);
        subject = rings(polys.clone(), &on);
    }
    // Exteriors run counterclockwise and holes clockwise, by area, except rings of zero area. The
    // fill is positive whichever ring comes first.
    overlay(subject, Vec::new(), OverlayRule::Subject, FillRule::Positive)
}

/// The grid of points, and its step.
struct Grid {
    step: Option<f64>,
    adapter: Adapter,
}

impl Grid {
    fn of(pts: impl Iterator<Item = Point>) -> Self {
        // The corners of their extent have the same grid.
        let start = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        let (lo, hi) = pts.fold(start, |(lo, hi), [x, y]| ([lo[0].min(x), lo[1].min(y)], [hi[0].max(x), hi[1].max(y)]));
        let corners = if lo[0] <= hi[0] { [lo, hi] } else { [[0.0; 2]; 2] };
        Grid { step: grid_step(corners.iter().map(|&[x, y]| (x, y))), adapter: adapter(corners.iter()) }
    }
}

/// The rings of `polys` as a union takes them, its holes left out of an exterior that encloses nothing
/// `on` the grid.
fn rings<'a>(polys: impl Iterator<Item = &'a Polygon<f64>>, on: &Grid) -> Vec<Vec<Point>> {
    let mut subject = Vec::new();
    for poly in polys {
        let (exterior, interiors) = poly.orient(Direction::Default).into_inner();
        let holed = !interiors.is_empty();
        for (hole, ring) in std::iter::once((false, exterior)).chain(interiors.into_iter().map(|r| (true, r))) {
            let mut path = path(&ring);
            let area = double_area(&path);
            let nothing = !hole && holed && encloses_nothing(&path, area, on);
            let backwards = if hole { area > 0.0 } else { area < 0.0 };
            if backwards {
                path.reverse();
            }
            subject.push(path);
            if nothing {
                break;
            }
        }
    }
    subject
}

#[cfg(test)]
mod tests {
    use super::*;
    use geo::Area;

    /// An exterior with area on a grid of its own but none on the union's is taken without its holes
    /// too, as it is on the union's that they would cut other polygons.
    #[test]
    fn the_holes_of_an_exterior_too_small_for_the_unions_grid_cut_nothing() {
        let square = geo::Rect::new((0.0, 0.0), (1.0, 1.0)).to_polygon();
        let tiny = geo::Triangle::new((0.125, 0.125).into(), (0.125 + 1e-10, 0.125).into(), (0.125, 0.125 + 1e-10).into()).to_polygon();
        let hole = geo::Rect::new((0.25, 0.25), (0.75, 0.75)).to_polygon();
        let holed = Polygon::new(tiny.exterior().clone(), vec![hole.exterior().clone()]);
        assert_eq!(union_all([&square, &holed]).unsigned_area(), 1.0);
        // Nor does one a hole outside every exterior makes the grid too coarse for.
        let far = geo::Rect::new((0.25, 0.25), (64.0, 0.75)).to_polygon();
        let small = geo::Triangle::new((0.125, 0.125).into(), (0.125 + 1e-8, 0.125).into(), (0.125, 0.125 + 1e-8).into()).to_polygon();
        let holed = Polygon::new(small.exterior().clone(), vec![far.exterior().clone()]);
        assert_eq!(union_all([&square, &holed]).unsigned_area(), 1.0);
        // An exterior the grid holds keeps its hole.
        let holed = Polygon::new(square.exterior().clone(), vec![hole.exterior().clone()]);
        assert_eq!(union_all([&holed, &tiny]).unsigned_area(), 0.75);
    }

    /// Neighbours whose shared corners differ by a nanometre, as each reprojected on its own does,
    /// merge into one polygon without pinholes: the grid's step is what joins them.
    #[test]
    fn neighbours_apart_by_rounding_merge_without_pinholes() {
        let mut seed = 7_u64;
        let mut noise = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed as f64 / u64::MAX as f64 - 0.5) * 2e-9
        };
        let (cos, sin) = (0.3_f64.cos(), 0.3_f64.sin());
        let mut parcels = Vec::new();
        for (i, j) in (0..20).flat_map(|i| (0..20).map(move |j| (i, j))) {
            let ring: Vec<(f64, f64)> = [(0, 0), (1, 0), (1, 1), (0, 1)]
                .iter()
                .map(|(a, b)| (f64::from(i + a) * 30.0, f64::from(j + b) * 30.0))
                .map(|(x, y)| (500_000.0 + cos * x - sin * y + noise(), 4_980_000.0 + sin * x + cos * y + noise()))
                .collect();
            parcels.push(Polygon::new(ring.into(), vec![]));
        }
        let whole = union_all(&parcels);
        assert_eq!(whole.0.iter().map(|p| p.interiors().len()).collect::<Vec<_>>(), [0], "one polygon, no pinholes");
        assert!((whole.unsigned_area() - 360_000.0).abs() < 1e-4, "{}", whole.unsigned_area());
    }

    /// Coordinates past the engine's range give the results the same shapes nearer by give.
    #[test]
    fn coordinates_past_the_engines_range_are_scaled() {
        let at = |x: f64, y: f64, w: f64, by: f64| geo::Rect::new((x * by, y * by), ((x + w) * by, (y + w) * by)).to_polygon();
        let shapes = |by: f64| {
            let (a, b) = (at(0.0, 0.0, 2.0, by), at(1.0, 1.0, 2.0, by));
            let line = MultiLineString::new(vec![vec![(-by, 0.5 * by), (3.0 * by, 0.5 * by)].into()]);
            (a.intersection(&b), a.union(&b), a.difference(&b), union_all([&a, &b]), a.clip(&line, false))
        };
        let near = shapes(1.0);
        assert_eq!((near.0.unsigned_area(), near.1.unsigned_area(), near.2.unsigned_area()), (1.0, 7.0, 3.0));
        assert_eq!(near.4.0, [LineString::from(vec![(0.0, 0.5), (2.0, 0.5)])]);
        let by = 2_f64.powi(900);
        let far = shapes(by);
        let nearer = |m: &MultiPolygon<f64>| m.map_coords(|c| geo::coord! { x: c.x / by, y: c.y / by });
        assert_eq!((nearer(&far.0), nearer(&far.1), nearer(&far.2), nearer(&far.3)), (near.0, near.1, near.2, near.3));
        assert_eq!(far.4.map_coords(|c| geo::coord! { x: c.x / by, y: c.y / by }), near.4);
    }

    /// A short span far out is kept: the grid is fitted to it, not to its distance from the origin.
    #[test]
    fn a_short_span_far_out_is_kept() {
        let none = MultiPolygon::new(vec![]);
        for (x, span) in [(1e151, 1e-200), (1e300, 1e-100), (1e308, 1.0)] {
            let line = MultiLineString::new(vec![vec![(x, 0.0), (x, span)].into()]);
            // To within the grid's step.
            let kept = none.clip(&line, true);
            let ys: Vec<f64> = kept.0.iter().flat_map(|l| &l.0).map(|c| c.y).collect();
            assert!(kept.0.iter().flat_map(|l| &l.0).all(|c| c.x == x), "{kept:?}");
            assert!(matches!(ys[..], [a, b] if a.abs() < span * 1e-8 && (b - span).abs() < span * 1e-8), "{kept:?}");
        }
        let widest = geo::Rect::new((f64::MIN, f64::MIN), (f64::MAX, f64::MAX)).to_polygon();
        let whole = union_all([&widest]);
        assert!(whole.0.iter().flat_map(|p| &p.exterior().0).all(|c| c.x.abs() > 1.79e308 && c.y.abs() > 1.79e308) && whole.0.len() == 1);
    }

    /// A shape gives the same union at any size and place, as far as floats hold it: a bow tie whose
    /// lobes cancel out, a ring both ways round, and a hole.
    #[test]
    fn a_union_is_the_same_at_any_size() {
        let tie = vec![(0.0, 0.0), (2.0, 2.0), (2.0, 0.0), (0.0, 2.0), (0.0, 0.0)];
        let ring = vec![(0.0, 0.0), (4.0, 0.0), (4.0, 4.0), (0.0, 4.0), (0.0, 0.0)];
        let hole: Vec<(f64, f64)> = ring.iter().map(|(x, y)| (x / 2.0 + 1.0, y / 2.0 + 1.0)).collect();
        let back: Vec<(f64, f64)> = ring.iter().rev().copied().collect();
        for (outer, inner) in [(&tie, None), (&ring, None), (&back, None), (&ring, Some(&hole)), (&back, Some(&hole))] {
            let at = |by: f64| {
                let line = |r: &Vec<(f64, f64)>| LineString::from(r.iter().map(|(x, y)| (x * by, y * by)).collect::<Vec<_>>());
                union_all([&Polygon::new(line(outer), inner.iter().map(|h| line(h)).collect())])
                    .map_coords(|c| geo::coord! { x: c.x / by, y: c.y / by })
            };
            let near = at(1.0);
            for power in [-1060, -1000, -700, -510, -400, 400, 498, 505, 900, 1020] {
                let by = 2_f64.powi(power / 2) * 2_f64.powi(power - power / 2);
                assert_eq!(at(by), near, "2^{power}");
            }
        }
        let none = MultiPolygon::new(vec![]);
        for x in [f64::from_bits(1 << 40), 1e-310, 1e-290] {
            let line = MultiLineString::new(vec![vec![(0.0, 0.0), (x, 0.0)].into()]);
            let kept = none.clip(&line, true);
            assert!(kept.0.iter().flat_map(|l| &l.0).any(|c| (c.x / x - 1.0).abs() < 1e-8), "{x:e}: {kept:?}");
        }
    }

    #[test]
    fn coordinates_that_are_not_finite_have_no_grid() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(grid_step([(0.0, 0.0), (1.0, 1.0), (bad, 0.5)].into_iter()), None);
        }
        assert!(grid_step([(0.0, 0.0), (1.0, 1.0)].into_iter()).is_some());
    }

    /// A polygon with a coordinate that isn't finite is left out, without a panic or a made-up result.
    #[test]
    fn polygons_that_are_not_finite_are_left_out() {
        let square = geo::Rect::new((0.0, 0.0), (1.0, 1.0)).to_polygon();
        let line = MultiLineString::new(vec![vec![(-1.0, 0.5), (2.0, 0.5)].into()]);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let broken = Polygon::new(vec![(0.0, 0.0), (1.0, 0.0), (bad, 0.5), (1.0, 1.0), (0.0, 1.0)].into(), vec![]);
            let holed = Polygon::new(square.exterior().clone(), vec![broken.exterior().clone()]);
            for poly in [&broken, &holed] {
                assert_eq!(union_all([poly, &square]), union_all([&square]));
                assert_eq!(poly.union(&square), union_all([&square]));
                assert_eq!(square.difference(poly), union_all([&square]));
                assert!(square.intersection(poly).0.is_empty() && poly.clip(&line, false).0.is_empty());
            }
            // The vertex left alone, far off, makes no segment, and doesn't widen the grid.
            let cut = MultiLineString::new(vec![vec![(0.25, 0.5), (0.5, 0.5), (bad, 0.5), (1e12, 0.5)].into()]);
            assert_eq!(square.clip(&cut, false).0, [LineString::from(vec![(0.25, 0.5), (0.5, 0.5)])]);
        }
    }
}
