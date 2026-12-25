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
use geo::{LineString, MapCoords, MapCoordsInPlace, MultiLineString, MultiPolygon, Orient, Polygon};
pub use i_overlay9::core::fill_rule::FillRule;
use i_overlay9::core::overlay::ShapeType;
use i_overlay9::core::overlay_rule::OverlayRule;
use i_overlay9::float::overlay::{FloatOverlay, OverlayOptions};
use i_overlay9::float::string_overlay::FloatStringOverlay;
use i_overlay9::i_float::adapter::FloatPointAdapter;
use i_overlay9::mesh::float::outline::offset::OutlineOffset as _;
use i_overlay9::mesh::float::style::{LineJoin, OutlineStyle};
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

fn grid_step_bits(pts: impl Iterator<Item = (f64, f64)>, bits: f64) -> Option<f64> {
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
    let e = bits - half.log2().round();
    let (scale, step) = (e.exp2(), (-e).exp2());
    (scale.is_normal() && step.is_normal()).then_some(step)
}

/// The step of the grid the points are rounded to: half the larger side of their extent, `h`, is
/// about 2^29 steps (2^(29 - round(log2 h)) steps a unit of the coordinates). `None` when there is no
/// such grid: an extent that is empty, not finite, or so large or so small that the scale or the step
/// isn't a finite number.
pub fn grid_step(pts: impl Iterator<Item = (f64, f64)>) -> Option<f64> {
    grid_step_bits(pts, 29.0)
}

/// The grid for `pts`, at [`grid_step`]'s step: coordinates up to 2^29.5 steps from its middle, within
/// the 2^30 the engine's 32-bit arithmetic takes (the 30 bits asked for, which it checks). Points with
/// no such step (all one point, or an extent near the limits of a float) get the engine's own grid.
fn adapter<'a>(pts: impl Iterator<Item = &'a Point> + Clone) -> Adapter {
    grid_step(pts.clone().map(|&[x, y]| (x, y)))
        .and_then(|step| Adapter::try_with_iter_and_scale_and_coordinate_bits(pts.clone(), step.recip(), 30).ok())
        .unwrap_or_else(|| Adapter::with_iter_conservative(pts))
}

/// Runs `rule` on paths of finite coordinates, using `i64` (about 2^59 steps from the middle to
/// either side) when `fine` is true and the extent fits its coordinate budget, otherwise `i32`.
fn overlay_with(
    mut subject: Vec<Vec<Point>>,
    mut clip: Vec<Vec<Point>>,
    rule: OverlayRule,
    fill: FillRule,
    fine: bool,
) -> MultiPolygon<f64> {
    let near = Near::of(points(&subject, &clip).copied());
    near.bring(&mut subject);
    near.bring(&mut clip);
    let room = count(&subject).saturating_add(count(&clip));
    if fine
        && let Some(grid) = grid_step_bits(points(&subject, &clip).map(|&[x, y]| (x, y)), 59.0).and_then(|step| {
            FloatPointAdapter::<Point, i64>::try_with_iter_and_scale_and_coordinate_bits(points(&subject, &clip), step.recip(), 60).ok()
        })
    {
        let shapes = FloatOverlay::new_custom(grid, OverlayOptions::<f64, i64>::ogc(), Default::default(), room)
            .unsafe_add_source(&subject, ShapeType::Subject)
            .unsafe_add_source(&clip, ShapeType::Clip)
            .overlay(rule, fill);
        return multipolygon(shapes, near);
    }
    let grid = adapter(points(&subject, &clip));
    let shapes = FloatOverlay::new_custom(grid, OverlayOptions::<f64, i32>::ogc(), Default::default(), room)
        .unsafe_add_source(&subject, ShapeType::Subject)
        .unsafe_add_source(&clip, ShapeType::Clip)
        .overlay(rule, fill);
    multipolygon(shapes, near)
}

/// Runs `rule` on paths of finite coordinates.
fn overlay(subject: Vec<Vec<Point>>, clip: Vec<Vec<Point>>, rule: OverlayRule, fill: FillRule) -> MultiPolygon<f64> {
    overlay_with(subject, clip, rule, fill, false)
}

/// Intersection of `a` and `b` on an `i64` grid (about `2^59` steps from the middle to either
/// side), avoiding `i32` grid-rounding slivers across continent-scale polygons.
pub fn intersection_fine(a: &MultiPolygon<f64>, b: &MultiPolygon<f64>) -> MultiPolygon<f64> {
    overlay_with(paths(&a.0), paths(&b.0), OverlayRule::Intersect, FillRule::EvenOdd, true)
}

/// Clips `lines` against `mask` on an `i64` grid (about `2^59` steps from the middle to either
/// side), matching [`union_all_fine`] and [`intersection_fine`] so thin mask parts do not collapse
/// when distant parts widen the extent. Falls back to the `i32` grid when the extent cannot fit
/// the 64-bit coordinate budget.
pub fn clip_fine(mask: &MultiPolygon<f64>, lines: &MultiLineString<f64>, invert: bool) -> MultiLineString<f64> {
    let mut shape = paths(&mask.0);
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
    let room = count(&shape).saturating_add(count(&strings));
    let cut = if let Some(grid) = grid_step_bits(points(&shape, &strings).map(|&[x, y]| (x, y)), 59.0).and_then(|step| {
        FloatPointAdapter::<Point, i64>::try_with_iter_and_scale_and_coordinate_bits(points(&shape, &strings), step.recip(), 60).ok()
    }) {
        FloatStringOverlay::with_adapter(grid, room)
            .unsafe_add_shapes(&shape)
            .unsafe_add_string_lines(&strings)
            .clip_string_lines_with_solver(FillRule::EvenOdd, ClipRule { invert, boundary_included: true }, Default::default())
    } else {
        let grid = adapter(points(&shape, &strings));
        FloatStringOverlay::with_adapter(grid, room)
            .unsafe_add_shapes(&shape)
            .unsafe_add_string_lines(&strings)
            .clip_string_lines_with_solver(FillRule::EvenOdd, ClipRule { invert, boundary_included: true }, Default::default())
    };
    let line = |path: Vec<Point>| LineString::from(path.into_iter().map(|p| near.back(p)).collect::<Vec<_>>());
    MultiLineString::new(cut.into_iter().map(line).collect())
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

fn offset_scale(pts: impl Iterator<Item = Point>, delta: f64) -> Option<f64> {
    let (mut lo_x, mut lo_y, mut hi_x, mut hi_y) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for [x, y] in pts {
        if !(x.is_finite() && y.is_finite()) {
            return None;
        }
        (lo_x, lo_y, hi_x, hi_y) = (lo_x.min(x), lo_y.min(y), hi_x.max(x), hi_y.max(y));
    }
    let half = (hi_x - lo_x).max(hi_y - lo_y) * 0.5;
    if !(half.is_finite() && half > 0.0) {
        return None;
    }
    // Use the finest grid inside the existing coordinate budget. A fixed number of cells per
    // radius can round a band just above `2 * delta` down to the erosion diameter and erase it.
    // The offset bounds stay well inside `i64`'s 61-bit coordinate budget; fall back if even this
    // grid cannot express `delta`.
    let scale = (2.0_f64.powi(56)) / (half + 2.0 * delta);
    (scale.is_normal() && (delta * scale) >= 1.0).then_some(scale)
}

/// Removes parts narrower than `2 * half_width` from `mp` by eroding `-half_width` and dilating
/// the surviving cores back by `+half_width`. Drops polygons with non-finite coordinates or
/// exteriors of fewer than three vertices; runs two outline passes without a Cancel check inside
/// and returns `mp` unopened if the scale cannot resolve `half_width` or an outline step fails.
pub fn open(mp: &MultiPolygon<f64>, half_width: f64) -> MultiPolygon<f64> {
    if mp.0.is_empty() || !half_width.is_finite() || half_width <= 0.0 {
        return mp.clone();
    }
    let mut shapes: Vec<Vec<Vec<Point>>> =
        mp.0.iter()
            .filter(|p| finite(p))
            .filter_map(|p| {
                let mut rings = Vec::with_capacity(1 + p.interiors().len());
                for (hole, ring) in std::iter::once((false, p.exterior())).chain(p.interiors().iter().map(|r| (true, r))) {
                    let pts = path(ring);
                    if pts.len() < 3 {
                        if hole {
                            continue;
                        }
                        return None;
                    }
                    rings.push(pts);
                }
                Some(rings)
            })
            .collect();
    if shapes.is_empty() {
        return MultiPolygon::new(Vec::new());
    }
    let near = Near::of(shapes.iter().flatten().flatten().copied());
    for shape in &mut shapes {
        near.bring(shape);
        // Orient rings after `Near::bring` scales tiny coordinates into ordinary range so
        // sub-underflow rings receive the right winding.
        for (idx, pts) in shape.iter_mut().enumerate() {
            let area = double_area(pts);
            let wrong_winding = if idx > 0 { area > 0.0 } else { area < 0.0 };
            if wrong_winding {
                pts.reverse();
            }
        }
    }
    let delta = half_width * near.by;
    if !delta.is_finite() || delta <= 0.0 {
        return mp.clone();
    }
    let Some(scale) = offset_scale(shapes.iter().flatten().flatten().copied(), delta) else {
        return mp.clone();
    };
    let Ok(eroded) = shapes.outline_custom_fixed_scale_as::<i64>(&OutlineStyle::new(-delta), OverlayOptions::<f64, i64>::ogc(), scale)
    else {
        return mp.clone();
    };
    if eroded.is_empty() {
        return MultiPolygon::new(Vec::new());
    }
    let Ok(dilated) = eroded.outline_custom_fixed_scale_as::<i64>(&OutlineStyle::new(delta), OverlayOptions::<f64, i64>::ogc(), scale)
    else {
        return mp.clone();
    };
    multipolygon(dilated, near)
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
    if some {
        return false;
    }
    match &on.adapter {
        GridAdapter::I32(adapter) => {
            FloatOverlay::new_custom(adapter.clone(), OverlayOptions::<f64, i32>::ogc(), Default::default(), path.len())
                .unsafe_add_source(path, ShapeType::Subject)
                .overlay(OverlayRule::Subject, FillRule::NonZero)
                .is_empty()
        }
        GridAdapter::I64(adapter) => {
            FloatOverlay::new_custom(adapter.clone(), OverlayOptions::<f64, i64>::ogc(), Default::default(), path.len())
                .unsafe_add_source(path, ShapeType::Subject)
                .overlay(OverlayRule::Subject, FillRule::NonZero)
                .is_empty()
        }
    }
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
    union_all_with(polys, false)
}

/// [`union_all`] on an `i64` grid (about `2^59` steps from the middle to either side), avoiding
/// `i32` grid-rounding pinholes across large polygons.
pub fn union_all_fine<'a, P>(polys: P) -> MultiPolygon<f64>
where
    P: IntoIterator<Item = &'a Polygon<f64>>,
    P::IntoIter: Clone,
{
    union_all_with(polys, true)
}

fn union_all_with<'a, P>(polys: P, fine: bool) -> MultiPolygon<f64>
where
    P: IntoIterator<Item = &'a Polygon<f64>>,
    P::IntoIter: Clone,
{
    let polys = polys.into_iter().filter(|p| finite(p));
    // Brought near first, so that orienting and measuring a ring are the same at any size.
    let all = || polys.clone().flat_map(|p| std::iter::once(p.exterior()).chain(p.interiors())).flat_map(|r| &r.0);
    if all().all(|c| ordinary(c.x) && ordinary(c.y)) {
        return union_near(polys, fine);
    }
    let near = Near::of(all().map(|c| [c.x, c.y]));
    // A stray tiny coordinate among ordinary ones needs nothing, and no copy.
    if near == Near::AS_IS {
        return union_near(polys, fine);
    }
    let moved: Vec<Polygon<f64>> = polys.map(|p| p.map_coords(|c| near.to([c.x, c.y]).into())).collect();
    union_near(moved.iter(), fine).map_coords(|c| near.back([c.x, c.y]).into())
}

/// [`union_all`] of polygons made for it alone: the same union, which lets go of them once their
/// rings are read, before the overlay runs, so they aren't held beside it. For a union of a whole
/// layer's polygons (Dissolve), what the overlay needs is then held once, not with its input too.
/// Like [`union_all`], it performs one uninterrupted union with no internal Cancel check; callers
/// check for cancellation before calling it and between groups.
pub fn union_all_owned(mut polys: Vec<Polygon<f64>>) -> MultiPolygon<f64> {
    polys.retain(finite);
    // Brought near first, as [`union_all`] brings them, moved where they are rather than copied.
    let near = {
        let all = || polys.iter().flat_map(|p| std::iter::once(p.exterior()).chain(p.interiors())).flat_map(|r| &r.0);
        if all().all(|c| ordinary(c.x) && ordinary(c.y)) { Near::AS_IS } else { Near::of(all().map(|c| [c.x, c.y])) }
    };
    if near != Near::AS_IS {
        for p in &mut polys {
            p.map_coords_in_place(|c| near.to([c.x, c.y]).into());
        }
    }
    let subject = union_rings(polys.iter(), false);
    drop(polys);
    let union = overlay_with(subject, Vec::new(), OverlayRule::Subject, FillRule::Positive, false);
    if near == Near::AS_IS { union } else { union.map_coords(|c| near.back([c.x, c.y]).into()) }
}

/// Whether a coordinate is of a size the engine takes as it is.
fn ordinary(v: f64) -> bool {
    v == 0.0 || (TOO_SMALL..=TOO_FAR).contains(&v.abs())
}

/// [`union_all`] of polygons within range.
fn union_near<'a>(polys: impl Iterator<Item = &'a Polygon<f64>> + Clone, fine: bool) -> MultiPolygon<f64> {
    let subject = union_rings(polys, fine);
    // Exteriors run counterclockwise and holes clockwise, by area, except rings of zero area. The
    // fill is positive whichever ring comes first.
    overlay_with(subject, Vec::new(), OverlayRule::Subject, FillRule::Positive, fine)
}

/// The rings [`union_near`] overlays: each oriented by its area on the union's grid, an exterior
/// that encloses nothing without its holes.
fn union_rings<'a>(polys: impl Iterator<Item = &'a Polygon<f64>> + Clone, fine: bool) -> Vec<Vec<Point>> {
    let mut holed = false;
    let mut on =
        Grid::of(polys.clone().inspect(|p| holed |= !p.interiors().is_empty()).flat_map(|p| &p.exterior().0).map(|c| [c.x, c.y]), fine);
    let mut subject = rings(polys.clone(), &on);
    // A hole outside every exterior can make the grid coarser, one that holds fewer exteriors. Each
    // time round it is at least twice as coarse.
    let coarser = |subject: &[Vec<Point>], on: &Grid| {
        holed.then(|| Grid::of(subject.iter().flatten().copied(), fine)).filter(|all| all.step > on.step)
    };
    while let Some(all) = coarser(&subject, &on) {
        on = all;
        // Not two copies at a time.
        drop(subject);
        subject = rings(polys.clone(), &on);
    }
    subject
}

#[derive(Clone)]
enum GridAdapter {
    I32(Adapter),
    I64(FloatPointAdapter<Point, i64>),
}

/// The grid of points, and its step.
struct Grid {
    step: Option<f64>,
    adapter: GridAdapter,
}

impl Grid {
    fn of(pts: impl Iterator<Item = Point>, fine: bool) -> Self {
        // The corners of their extent have the same grid.
        let start = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        let (lo, hi) = pts.fold(start, |(lo, hi), [x, y]| ([lo[0].min(x), lo[1].min(y)], [hi[0].max(x), hi[1].max(y)]));
        let corners = if lo[0] <= hi[0] { [lo, hi] } else { [[0.0; 2]; 2] };
        if fine
            && let Some(step) = grid_step_bits(corners.iter().map(|&[x, y]| (x, y)), 59.0)
            && let Ok(i64_adapter) =
                FloatPointAdapter::<Point, i64>::try_with_iter_and_scale_and_coordinate_bits(corners.iter(), step.recip(), 60)
        {
            return Grid { step: Some(step), adapter: GridAdapter::I64(i64_adapter) };
        }
        Grid { step: grid_step(corners.iter().map(|&[x, y]| (x, y))), adapter: GridAdapter::I32(adapter(corners.iter())) }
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

/// The area `rings` fill by the non-zero rule (outer rings one way round and holes the other, and
/// overlapping rings as one) grown by `by` all round, or shrunk when it is negative, with round
/// corners whose sides stray from the arc by about `tolerance` (#3457): its rings, outer ones
/// counterclockwise (positive area) and holes clockwise. Rings with fewer than three corners or a
/// coordinate that isn't finite are left out; nothing is left when the shrink takes it all. Zero
/// joins them as they are. However small `tolerance` is, i_overlay gives a full turn about 200 sides
/// at most. Runs a union and an outline pass, each without a Cancel check inside, whose time and
/// memory grow with how often the moved sides cross: a caller bounds the corners and the offset
/// ([`thinned_rings`]).
pub fn offset_rings(rings: &[Vec<(f64, f64)>], by: f64, tolerance: f64) -> Vec<Vec<(f64, f64)>> {
    let paths: Vec<Vec<Point>> = rings
        .iter()
        .filter(|r| r.len() > 2 && r.iter().all(|(x, y)| x.is_finite() && y.is_finite()))
        .map(|r| r.iter().map(|&(x, y)| [x, y]).collect())
        .collect();
    if paths.is_empty() {
        return Vec::new();
    }
    // The outline takes rings by their way round, so they are filled first.
    let filled = FloatOverlay::with_subj(&paths).overlay(OverlayRule::Subject, FillRule::NonZero);
    // An offset that isn't a number leaves them as they are: the outline would panic on it.
    let grown = if by.is_finite() && by != 0.0 {
        // The angle a side of a corner turns through: its middle is `tolerance` inside the arc.
        let turn = (2.0 * (1.0 - (tolerance / by.abs()).min(1.0)).acos()).min(std::f64::consts::FRAC_PI_4);
        filled.outline(&OutlineStyle::new(by).line_join(LineJoin::Round(turn)))
    } else {
        filled
    };
    grown.into_iter().flatten().map(|path| path.into_iter().map(|[x, y]| (x, y)).collect()).collect()
}

/// `rings` (closed, their first corner not repeated) without the corners that stray less than
/// `tolerance` from the line the others draw: Douglas-Peucker on each run of 256 corners on its own,
/// so a longer ring keeps every 256th corner, needed or not. A ring that would keep fewer than three
/// corners is left as it is. A thinned ring can cross itself: [`offset_rings`] fills it first.
pub fn thinned_rings(rings: Vec<Vec<(f64, f64)>>, tolerance: f64) -> Vec<Vec<(f64, f64)>> {
    use geo::Simplify;
    /// Corners thinned at once, so the work, which can grow with their square, and how deep the
    /// simplification calls itself stay bounded on a ring of any length.
    const RUN: usize = 256;
    let thin = |ring: Vec<(f64, f64)>| {
        let mut kept = Vec::new();
        for start in (0..ring.len()).step_by(RUN) {
            // Up to the corner the next run begins with, the ring's first after its last.
            let run: LineString<f64> = ring.iter().cycle().skip(start).take(RUN.min(ring.len() - start) + 1).copied().collect();
            let mut run = run.simplify(tolerance).0;
            run.pop();
            kept.extend(run.into_iter().map(|c| (c.x, c.y)));
        }
        if kept.len() < 3 { ring } else { kept }
    };
    rings.into_iter().map(thin).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use geo::Area;

    /// Twice the signed area of each ring.
    fn areas(rings: &[Vec<(f64, f64)>]) -> Vec<f64> {
        rings.iter().map(|r| double_area(&r.iter().map(|&(x, y)| [x, y]).collect::<Vec<_>>()) / 2.0).collect()
    }

    /// A square grown by 2 is 2 wider all round with round corners, shrunk by 2 is 2 narrower, and
    /// shrunk by more than half its side is gone; a hole narrows as the square grows, and either
    /// way round in, the rings come out the same.
    #[test]
    fn rings_are_offset_all_round_with_round_corners() {
        let square = vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
        let grown = areas(&offset_rings(std::slice::from_ref(&square), 2.0, 1e-4));
        // 14 × 14 less the four corners' squares, plus a circle of radius 2.
        let round = 10.0 * 10.0 + 4.0 * 10.0 * 2.0 + std::f64::consts::PI * 4.0;
        assert_eq!(grown.len(), 1);
        assert!((grown[0] - round).abs() < 0.01, "{grown:?}");
        let backwards: Vec<_> = square.iter().rev().copied().collect();
        assert_eq!(offset_rings(&[backwards], 2.0, 1e-4), offset_rings(std::slice::from_ref(&square), 2.0, 1e-4));
        let shrunk = areas(&offset_rings(std::slice::from_ref(&square), -2.0, 1e-4));
        assert_eq!(shrunk.len(), 1);
        assert!((shrunk[0] - 36.0).abs() < 1e-6, "{shrunk:?}");
        assert!(offset_rings(std::slice::from_ref(&square), -6.0, 1e-4).is_empty());
        let big = vec![(-10.0, -10.0), (20.0, -10.0), (20.0, 20.0), (-10.0, 20.0)];
        let holed = areas(&offset_rings(&[big, backwards_of(&square)], 2.0, 1e-4));
        assert_eq!(holed.len(), 2);
        assert!(holed.iter().any(|a| (a + 36.0).abs() < 1e-6), "the hole is 6 × 6 and clockwise: {holed:?}");
        assert_eq!(offset_rings(std::slice::from_ref(&square), 0.0, 1e-4).len(), 1, "no offset leaves the ring");
        assert_eq!(offset_rings(std::slice::from_ref(&square), f64::NAN, 1e-4).len(), 1, "nor does one that isn't a number");
        assert!(offset_rings(&[vec![(0.0, 0.0), (f64::NAN, 1.0), (1.0, 1.0)]], 2.0, 1e-4).is_empty());
    }

    /// Grown by nothing, rings are joined as they are: two squares that overlap are one ring of their
    /// own corners, with a hole only where neither lies.
    #[test]
    fn rings_offset_by_nothing_are_joined_as_they_are() {
        let square = |x: f64, y: f64, w: f64| vec![(x, y), (x + w, y), (x + w, y + w), (x, y + w)];
        let mut hole = square(1.0, 1.0, 2.0);
        hole.reverse();
        let joined = offset_rings(&[square(0.0, 0.0, 10.0), square(5.0, 5.0, 10.0), hole.clone()], 0.0, 1e-4);
        assert_eq!(joined.len(), 2, "{joined:?}");
        let mut areas = areas(&joined);
        areas.sort_by(f64::total_cmp);
        assert!((areas[0] + 4.0).abs() < 1e-6 && (areas[1] - 175.0).abs() < 1e-6, "{areas:?}");
        assert_eq!(joined.iter().map(Vec::len).max(), Some(8), "no corner is rounded: {joined:?}");
        let filled = offset_rings(&[square(0.0, 0.0, 10.0), square(0.5, 0.5, 5.0), hole], 0.0, 1e-4);
        assert_eq!(filled.len(), 1, "a ring over the hole fills it: {filled:?}");
    }

    /// The round corners of a map frame's widest buffer, 100 mm, stray from the arc by the tolerance
    /// at most, in no more sides than that takes.
    #[test]
    fn a_wide_offsets_round_corners_have_few_sides() {
        let square = vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
        let grown = offset_rings(&[square], 100.0, 0.02);
        assert_eq!(grown.len(), 1);
        let ring = &grown[0];
        assert!((140..200).contains(&ring.len()), "{}", ring.len());
        let off = |(x, y): (f64, f64)| ((x - x.clamp(0.0, 10.0)).hypot(y - y.clamp(0.0, 10.0)) - 100.0).abs();
        for (a, b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
            let worst = off(*a).max(off(((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0)));
            assert!(worst <= 0.0205, "{a:?} to {b:?} is {worst} off");
        }
    }

    #[test]
    fn thinned_rings_keep_their_shape_and_none_is_lost() {
        // A 10 mm square of 4,000 corners that stray 0.01 from its sides.
        let side = |i: u32| (f64::from(i % 1000) / 100.0, if i.is_multiple_of(2) { 0.01 } else { -0.01 });
        let ring: Vec<_> = (0..4000)
            .map(|i| match (i / 1000, side(i)) {
                (0, (t, w)) => (t, w),
                (1, (t, w)) => (10.0 + w, t),
                (2, (t, w)) => (10.0 - t, 10.0 + w),
                (_, (t, w)) => (w, 10.0 - t),
            })
            .collect();
        let thinned = thinned_rings(vec![ring.clone()], 0.1);
        assert!(thinned[0].len() < 40, "{}", thinned[0].len());
        assert!((areas(&thinned)[0] - 100.0).abs() < 0.5, "{:?}", areas(&thinned));
        // Nothing strays less than no tolerance.
        assert_eq!(thinned_rings(vec![ring.clone()], 0.0), [ring]);
        // Smaller than the tolerance whole, a ring stays as it is.
        let speck = vec![(5.0, 5.0), (5.05, 5.0), (5.05, 5.05), (5.0, 5.05)];
        assert_eq!(thinned_rings(vec![speck.clone()], 0.1), [speck]);
        assert!(thinned_rings(vec![Vec::new()], 0.1)[0].is_empty());
    }

    fn backwards_of(ring: &[(f64, f64)]) -> Vec<(f64, f64)> {
        ring.iter().rev().copied().collect()
    }

    /// The union of polygons it takes is the union of the same polygons lent, coordinate for
    /// coordinate: overlapping and holed ones, one with a coordinate that isn't finite, and ones far
    /// out or very small, which are brought near first.
    #[test]
    fn a_union_of_polygons_taken_is_the_union_of_them_lent() {
        let square = |x: f64, y: f64, w: f64| geo::Rect::new((x, y), (x + w, y + w)).to_polygon();
        let holed = Polygon::new(square(0.0, 0.0, 4.0).exterior().clone(), vec![square(1.0, 1.0, 2.0).exterior().clone()]);
        let broken = Polygon::new(LineString::from(vec![(0.0, 0.0), (f64::NAN, 1.0), (1.0, 1.0), (0.0, 0.0)]), vec![]);
        for polys in [
            vec![holed.clone(), square(3.0, 3.0, 2.0), square(1.5, 1.5, 0.5), broken.clone()],
            vec![square(1e151, 1e151, 1e150), square(1.05e151, 1e151, 1e150)],
            vec![square(1e-160, 1e-160, 1e-160), square(1.5e-160, 1e-160, 1e-160)],
            vec![],
        ] {
            let lent = union_all(&polys);
            assert_eq!(format!("{:?}", union_all_owned(polys.clone())), format!("{lent:?}"), "{polys:?}");
        }
    }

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

    #[test]
    fn open_strips_thin_slivers_and_keeps_connected_core() {
        // A 9 km × 0.3 mm strip vanishes under a 0.5 mm opening.
        let strip = geo::Rect::new((0.0, 0.0), (9_000.0, 0.0003)).to_polygon();
        assert!(open(&MultiPolygon::new(vec![strip.clone()]), 0.0005).0.is_empty());
        // A 2 m × 2 m square joined to the end of that strip keeps only the ~4 m² core.
        let core = geo::Rect::new((0.0, 0.0), (2.0, 2.0)).to_polygon();
        let joined = strip.union(&core);
        assert_eq!(joined.0.len(), 1);
        let opened = open(&joined, 0.0005);
        assert_eq!(opened.0.len(), 1);
        assert!((opened.unsigned_area() - 4.0).abs() < 1e-3, "{}", opened.unsigned_area());
        // An annulus 1000 m across with a 0.5 mm wall (area ≈ 3.14 m²) vanishes too.
        let ring = |r: f64| -> LineString<f64> {
            (0..64)
                .map(|i| {
                    let a = f64::from(i) * std::f64::consts::TAU / 64.0;
                    (r * a.cos(), r * a.sin())
                })
                .collect::<Vec<_>>()
                .into()
        };
        let annulus = Polygon::new(ring(1000.0005), vec![ring(1000.0)]);
        assert!(annulus.unsigned_area() > 1.0);
        assert!(open(&MultiPolygon::new(vec![annulus]), 0.0005).0.is_empty());
    }

    #[test]
    fn open_strips_slivers_far_from_origin() {
        // `FloatPointAdapter` centers around `(min + max) / 2` before multiplying by `scale`,
        // so slivers far from `(0, 0)` neither overflow `i64` nor fail `offset_scale`.
        let strip_1e11 = geo::Rect::new((1e11, 1e11), (1e11 + 10.0, 1e11 + 0.0003)).to_polygon();
        assert!(open(&MultiPolygon::new(vec![strip_1e11]), 0.0005).0.is_empty());
        let strip_4e13_y0 = geo::Rect::new((4e13, 0.0), (4e13 + 20.0, 0.0003)).to_polygon();
        assert!(open(&MultiPolygon::new(vec![strip_4e13_y0]), 0.0005).0.is_empty());
        // A 10 m × 10 m core far from the origin survives alongside a ~1 cm strip (above ULP at 4e13).
        let strip_4e13 = geo::Rect::new((4e13, 4e13), (4e13 + 100.0, 4e13 + 0.016)).to_polygon();
        let core_4e13 = geo::Rect::new((4e13, 4e13), (4e13 + 10.0, 4e13 + 10.0)).to_polygon();
        let opened = open(&strip_4e13.union(&core_4e13), 0.02);
        assert_eq!(opened.0.len(), 1);
        assert!((opened.unsigned_area() - 100.0).abs() < 1.0, "{}", opened.unsigned_area());
    }

    #[test]
    fn open_orients_tiny_clockwise_and_counterclockwise_squares_equivalently() {
        let s = 2.0_f64.powi(-600);
        let half_w = 2.0_f64.powi(-603);
        let ccw = Polygon::new(LineString::from(vec![(0.0, 0.0), (s, 0.0), (s, s), (0.0, s), (0.0, 0.0)]), vec![]);
        let cw = Polygon::new(LineString::from(vec![(0.0, 0.0), (0.0, s), (s, s), (s, 0.0), (0.0, 0.0)]), vec![]);
        let open_ccw = open(&MultiPolygon::new(vec![ccw]), half_w);
        let open_cw = open(&MultiPolygon::new(vec![cw]), half_w);
        assert_eq!(open_ccw.0.len(), 1);
        assert_eq!(open_cw.0.len(), 1);
    }

    #[test]
    fn union_all_fine_keeps_holes_of_exterior_thinner_than_i32_step() {
        // The i32 grid step for a 2e7 extent is 0.015625, so centering a 0.006-tall exterior
        // inside one grid cell (`y = 0.005..0.011`) collapses it to a line on the ordinary grid
        // (`union_all` produces no holes), whereas `union_all_fine` keeps its hole intact.
        let holed = Polygon::new(
            LineString::from(vec![(0.0, 0.005), (1000.0, 0.005), (1000.0, 0.011), (0.0, 0.011), (0.0, 0.005)]),
            vec![LineString::from(vec![(10.0, 0.006), (990.0, 0.006), (990.0, 0.010), (10.0, 0.010), (10.0, 0.006)])],
        );
        let far = geo::Rect::new((20_000_000.0, 0.0), (20_000_100.0, 100.0)).to_polygon();
        let ordinary = union_all([&holed, &far]);
        assert!(ordinary.0.iter().all(|p| p.interiors().is_empty()), "ordinary union should collapse thin exterior's hole");
        let fine = union_all_fine([&holed, &far]);
        assert!(fine.0.iter().any(|p| !p.interiors().is_empty()), "fine union must keep thin exterior's hole");
    }

    #[test]
    fn clip_fine_keeps_line_inside_thin_part_despite_distant_polygon() {
        // With a distant polygon at x = 9,000,000 m, the i32 grid step is ~7.8 mm, which collapses
        // a 1 mm tall mask rectangle; `clip_fine` keeps the line piece inside both rectangles.
        let big = geo::Rect::new((0.0, 0.0), (20.0, 1.0)).to_polygon();
        let thin = geo::Rect::new((0.0, 5.0), (20.0, 5.001)).to_polygon();
        let far = geo::Rect::new((9_000_000.0, 0.0), (9_000_010.0, 10.0)).to_polygon();
        let mask = MultiPolygon::new(vec![big, thin, far]);
        let lines = MultiLineString::new(vec![LineString::from(vec![(10.0, -1.0), (10.0, 10.0)])]);
        let cut = clip_fine(&mask, &lines, false);
        assert_eq!(cut.0.len(), 2, "clip_fine must keep both the 1 m and 1 mm pieces: {cut:?}");
    }
}
