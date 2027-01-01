//! Spatial Join's and Near's measures, and Spatial Join's merge rules: the ground distance between
//! two features and their nearest points, a test that rules out features too far away to matter,
//! the overlap a feature has with a polygon, and the rules that roll the values of several matches
//! up into one.
//!
//! In a run in longitude/latitude, distances are on the WGS 84 ellipsoid, as buffers' are. The
//! nearest points of two features are found in an azimuthal equidistant plane, centred first
//! between the features and then between the points found, and measured along the geodesic between
//! them. In a run in a projected system's own plane ([`crate::convert::Plane::Own`], #2032 C2e-3),
//! they are found there and measured straight, in the system's unit times its length.

use rustgis_data::{Coord, Dataset, FieldType, Geometry, Value, ValueRef};
use rustgis_geom::body::EARTH;
use rustgis_geom::{
    Aeqd, EARTH_RADIUS_M, Extent, WGS84_MIN_RADIUS_M, WGS84_POLAR_RADIUS_M, geodesic_interpolate, wgs84_distance_m,
    wgs84_ring_perimeter_area_m2, wgs84_step_m,
};
use serde_json::Value as Json;

/// Whether a coordinate is a place on the Earth in lon/lat: finite, with a latitude of ±90° at most
/// and a longitude within 540° of the meridian (a shape across the antimeridian goes past 180°).
/// Distances leave other coordinates out, as places they can't measure from.
fn on_earth(c: &Coord) -> bool {
    c.is_finite() && (crate::convert::plane() == crate::convert::Plane::Own || (c.x.abs() <= 540.0 && c.y.abs() <= 90.0))
}

/// The plane nearest points are found in: an azimuthal equidistant one, or a projected system's
/// own as it is.
enum Flat {
    Aeqd(Aeqd),
    Own,
}

impl Flat {
    fn forward(&self, c: Coord) -> Coord {
        match self {
            Flat::Aeqd(p) => p.forward(c),
            Flat::Own => c,
        }
    }
    fn inverse(&self, c: Coord) -> Coord {
        match self {
            Flat::Aeqd(p) => p.inverse(c),
            Flat::Own => c,
        }
    }
}

/// The first coordinate of a geometry that is a place on the Earth.
pub fn first_coord(g: &Geometry) -> Option<Coord> {
    let mut first = None;
    g.for_each_coord(|c| {
        if first.is_none() && on_earth(&c) {
            first = Some(c);
        }
    });
    first
}

/// The distance (metres) between two features that don't intersect, on the ground (flat in a
/// projected system's own plane, see the module's docs): between their nearest
/// points, edges and vertices alike. `None` for a geometry without a finite coordinate.
///
/// The nearest pair is found in a plane centred between the features' first vertices, then again
/// in one centred between the pair found, where the plane is true near the answer however large
/// the features are.
pub fn distance_m(a: &Geometry, b: &Geometry) -> Option<f64> {
    let (p, q) = nearest_points(a, b)?;
    let d = match crate::convert::own_unit_m() {
        Some(unit) => (p.x - q.x).hypot(p.y - q.y) * unit,
        None => wgs84_distance_m(p, q),
    };
    d.is_finite().then_some(d)
}

/// The nearest points (lon/lat) of two features that don't intersect, as [`distance_m`] finds
/// them: a point of `a`, then one of `b`. `None` for a geometry without a finite coordinate.
pub fn nearest_points(a: &Geometry, b: &Geometry) -> Option<(Coord, Coord)> {
    // The features' first vertices are a pair of their points: the search starts from them.
    let (fa, fb) = (first_coord(a)?, first_coord(b)?);
    if crate::convert::plane() == crate::convert::Plane::Own {
        return nearest_pair(a, b, &Flat::Own, Some((fa, fb)));
    }
    let (p, q) = nearest_pair(a, b, &Flat::Aeqd(Aeqd::new(geodesic_interpolate(fa, fb, 0.5))), Some((fa, fb)))?;
    Some(nearest_pair(a, b, &Flat::Aeqd(Aeqd::new(geodesic_interpolate(p, q, 0.5))), Some((p, q))).unwrap_or((p, q)))
}

/// The nearest points of two geometries (lon/lat) as found in `plane`: a point of `a`, one of `b`.
/// `seed`, a pair already found, starts the search, so pairs no nearer than it are skipped.
fn nearest_pair(a: &Geometry, b: &Geometry, plane: &Flat, seed: Option<(Coord, Coord)>) -> Option<(Coord, Coord)> {
    let boxed = |segs: Vec<(Coord, Coord)>| -> Vec<((Coord, Coord), [f64; 4])> {
        segs.into_iter().map(|(s, e)| ((s, e), [s.x.min(e.x), s.y.min(e.y), s.x.max(e.x), s.y.max(e.y)])).collect()
    };
    let sa = boxed(segments(a, plane));
    // `b`'s edges by their west end, so the edges past one of `a`'s by more than the best distance
    // so far end the search for it.
    let mut sb = boxed(segments(b, plane));
    sb.sort_by(|x, y| x.1[0].total_cmp(&y.1[0]));
    let mut best: Option<(f64, Coord, Coord)> = seed
        .map(|(p, q)| {
            let (p, q) = (plane.forward(p), plane.forward(q));
            ((p.x - q.x).hypot(p.y - q.y), p, q)
        })
        .filter(|(d, _, _)| d.is_finite());
    // Two segments that don't cross are nearest at an end of one of them. A pair whose boxes are
    // already farther apart than the best pair so far can't hold a nearer one.
    for &((a0, a1), ba) in &sa {
        for &((b0, b1), bb) in &sb {
            if best.is_some_and(|(d, _, _)| bb[0] - ba[2] >= d) {
                break;
            }
            let gap = (bb[0] - ba[2]).max(ba[0] - bb[2]).max(0.0).hypot((bb[1] - ba[3]).max(ba[1] - bb[3]).max(0.0));
            if best.is_some_and(|(d, _, _)| gap >= d) {
                continue;
            }
            for (p, q) in
                [(a0, closest_on(a0, b0, b1)), (a1, closest_on(a1, b0, b1)), (closest_on(b0, a0, a1), b0), (closest_on(b1, a0, a1), b1)]
            {
                let d = (p.x - q.x).hypot(p.y - q.y);
                // An absurd coordinate can project to nothing finite: it never stands as the best.
                if d.is_finite() && best.is_none_or(|(b, _, _)| d < b) {
                    best = Some((d, p, q));
                }
            }
        }
    }
    let (_, p, q) = best?;
    Some((plane.inverse(p), plane.inverse(q)))
}

/// A geometry's edges in the plane; a point is an edge of no length.
fn segments(g: &Geometry, plane: &Flat) -> Vec<(Coord, Coord)> {
    let mut out = Vec::new();
    let mut path = |pts: &[Coord], closed: bool| {
        // A coordinate left out ends a run: no edge joins the runs on either side of it, and a
        // ring missing one isn't closed across the gap.
        let whole = pts.iter().all(on_earth);
        for run in pts.split(|c| !on_earth(c)).filter(|r| !r.is_empty()) {
            let v: Vec<Coord> = run.iter().map(|c| plane.forward(*c)).collect();
            match v.as_slice() {
                [] => {}
                [only] => out.push((*only, *only)),
                _ => {
                    out.extend(v.windows(2).filter_map(|w| Some((*w.first()?, *w.get(1)?))));
                    if let (true, Some(first), Some(last)) = (closed && whole, v.first(), v.last())
                        && first != last
                    {
                        out.push((*last, *first));
                    }
                }
            }
        }
    };
    match g {
        Geometry::Point(c) => path(std::slice::from_ref(c), false),
        Geometry::MultiPoint(v) => v.iter().for_each(|c| path(std::slice::from_ref(c), false)),
        Geometry::Line(parts) => parts.iter().for_each(|p| path(p, false)),
        Geometry::Polygon(polys) => polys.iter().flatten().for_each(|r| path(r, true)),
    }
    out
}

/// The point of the segment `a`–`b` nearest `p`.
fn closest_on(p: Coord, a: Coord, b: Coord) -> Coord {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 { ((p.x - a.x) * dx + (p.y - a.y) * dy) / len2 } else { 0.0 };
    let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
    Coord::new(a.x + t * dx, a.y + t * dy)
}

/// How far apart, in degrees of latitude and of longitude, two points within `metres` of each
/// other can be when one is no further than `lat` degrees from the equator. The longitude is
/// `None` when they can reach a pole, so any longitudes can be that close. Two points whose
/// longitudes differ by Δλ, both no further from the equator than φ, are at least
/// 2R·asin(cos φ·sin(Δλ/2)) apart, with R the ellipsoid's smallest radius of curvature, so the
/// ellipsoid's shorter distances near the equator are never ruled out.
fn spread(lat: f64, metres: f64) -> (f64, Option<f64>) {
    // A little slack, so a feature exactly at the distance isn't ruled out by rounding.
    let r = (metres.max(0.0) * (1.0 + 1e-9) + 1e-3) / WGS84_MIN_RADIUS_M;
    let dlat = r.to_degrees();
    let phi = (lat.abs() + dlat).to_radians();
    let reach = (r / 2.0).min(std::f64::consts::FRAC_PI_2).sin() / phi.cos();
    if phi >= std::f64::consts::FRAC_PI_2 || reach.is_nan() || reach >= 1.0 {
        return (dlat, None);
    }
    (dlat, Some((2.0 * reach.asin()).to_degrees()))
}

/// Whether a feature within the lon/lat extent `b` may lie within `metres` of one within `a`:
/// `false` only when every pair of points of the two extents is farther apart than that, at the
/// poles and across the antimeridian too.
pub fn may_be_within(a: &Extent, b: &Extent, metres: f64) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    // In a projected system's own plane, extents there: their gap measured straight.
    if let Some(d) = crate::convert::own_length(metres) {
        let gap = (b.min_x - a.max_x).max(a.min_x - b.max_x).max(0.0).hypot((b.min_y - a.max_y).max(a.min_y - b.max_y).max(0.0));
        return gap <= d.max(0.0) * (1.0 + 1e-9) + 1e-9;
    }
    let (dlat, dlon) = spread(a.min_y.abs().max(a.max_y.abs()), metres);
    let lat_gap = (b.min_y - a.max_y).max(a.min_y - b.max_y).max(0.0);
    if lat_gap > dlat {
        return false;
    }
    dlon.is_none_or(|dlon| lon_gap(a, b) <= dlon)
}

/// The widest and highest box (degrees) around two features [`farther_than`] judges, and how far
/// from the equator: a town, a state or a mid-sized country, nowhere near half the globe or a pole.
const JUDGED_BOX_DEG: f64 = 20.0;
const JUDGED_LAT_DEG: f64 = 85.0;

/// Whether every pair of features within `both` is one [`farther_than`] judges.
fn judged(both: &Extent) -> bool {
    both.width().max(both.height()) <= JUDGED_BOX_DEG
        && (both.min_x >= -180.0 && both.max_x <= 180.0)
        && (both.min_y >= -JUDGED_LAT_DEG && both.max_y <= JUDGED_LAT_DEG)
}

/// The allowance, in metres, for edges that bulge out of their extent (see [`farther_than`]).
fn bulge(e: &Extent) -> f64 {
    (e.width().to_radians().powi(2) + e.height().to_radians().powi(2)) * EARTH_RADIUS_M
}

/// [`bulge`] in longitude/latitude; nothing in a projected system's own plane, whose edges are straight.
pub fn allowance(e: &Extent) -> f64 {
    if crate::convert::plane() == crate::convert::Plane::Own { 0.0 } else { bulge(e) }
}

/// The gaps between two extents in latitude and longitude, in radians.
fn gaps(a: &Extent, b: &Extent) -> (f64, f64) {
    let dlat = (b.min_y - a.max_y).max(a.min_y - b.max_y).max(0.0).to_radians();
    (dlat, (b.min_x - a.max_x).max(a.min_x - b.max_x).max(0.0).to_radians())
}

/// The latitude of an extent nearest a pole, in radians from the equator.
fn poleward(e: &Extent) -> f64 {
    e.min_y.abs().max(e.max_y.abs()).to_radians()
}

/// The ellipsoid's radius of curvature along the meridian at `lat` (radians), and how many times
/// longer its radius along the parallel is.
fn curvature(lat: f64) -> (f64, f64) {
    let e2 = EARTH.e2();
    let w = 1.0 - e2 * lat.sin().powi(2);
    (EARTH.a * (1.0 - e2) / (w * w.sqrt()), w / (1.0 - e2))
}

/// Whether two features, every coordinate of theirs a number and within the lon/lat extents `a` and
/// `b`, are surely farther apart than `metres` as [`distance_m`] measures, by their gaps in
/// latitude and longitude taken together. ([`may_be_within`] takes each alone: a feature off to the
/// north-east is farther than either gap.) `false` when unsure.
///
/// Only pairs in one box of [`JUDGED_BOX_DEG`] a side are judged, between 180°W and 180°E and
/// within [`JUDGED_LAT_DEG`] of the equator, as written; any other is unsure, and so is one in a
/// projected system's own plane, where [`may_be_within`] takes the gaps together already.
///
/// Along a path on the ellipsoid the meridian's radius of curvature M(φ) and the parallel's N(φ)
/// both grow away from the equator. A path from `a` no longer than `metres` stays poleward of some
/// latitude φ₀, so it is at least M(φ₀) times as long as its image on a unit sphere whose
/// longitudes are stretched by N(φ₀)/M(φ₀), and that is at least the great circle between the
/// image's ends. The haversine of two extents' gaps, with the smaller cosine of each, is no more
/// than that of any two of their points.
///
/// Edges are measured straight in an azimuthal plane, where they bulge out of their extent. The
/// plane is centered midway between a point of each feature. No two points of the box are more than
/// 28.3° apart, so the center is within 30° of every vertex, a found point's own bulge included: a
/// cap that small holds the great circle between any two of its points. There the bulge is at most
/// about a ninth of R·(width² + height²), in radians, and nine times that is allowed.
pub fn farther_than(a: &Extent, b: &Extent, metres: f64) -> bool {
    let (dlat, dlon) = gaps(a, b);
    if (dlat <= 0.0 && dlon <= 0.0) || crate::convert::plane() == crate::convert::Plane::Own || !judged(&a.union(b)) {
        return false;
    }
    // With `spread`'s slack for rounding.
    let reach = metres.max(0.0) * (1.0 + 1e-9) + 1e-3 + bulge(a) + bulge(b);
    let equatorward = a.min_y.max(-a.max_y).max(0.0).to_radians();
    let (radius, stretch) = curvature((equatorward - reach / WGS84_MIN_RADIUS_M).max(0.0));
    let angle = reach / radius;
    if angle >= std::f64::consts::PI {
        return false;
    }
    let h = (dlat / 2.0).sin().powi(2) + poleward(a).cos() * poleward(b).cos() * (dlon * stretch / 2.0).sin().powi(2);
    h > (angle / 2.0).sin().powi(2)
}

/// The widest projected coordinate [`LeastDistance`] takes: rounding stays well under its slack.
const OWN_LARGEST: f64 = 1e9;

/// How far extents are from a target, to order a search by: [`farther_than`]'s bound as a length.
/// Less the two [`allowance`]s, no feature within an extent is nearer than that, as [`distance_m`]
/// measures. Every feature must have only numbers for coordinates.
pub struct LeastDistance {
    from: Extent,
    /// Metres per unit in a projected system's own plane, whose gaps are straight.
    own: Option<f64>,
    /// The [`curvature`] as near the equator as a shortest path to any of the features gets.
    radius: f64,
    stretch: f64,
}

impl LeastDistance {
    /// For features within `to`; `None` where there is no sure bound: in longitude/latitude, where
    /// [`farther_than`] doesn't judge the target and `to` together.
    pub fn new(from: &Extent, to: &Extent) -> Option<Self> {
        if from.is_empty() || to.is_empty() {
            return None;
        }
        let both = from.union(to);
        if let Some(unit) = crate::convert::own_unit_m() {
            let small = [both.min_x, both.min_y, both.max_x, both.max_y].iter().all(|v| v.abs() <= OWN_LARGEST);
            return small.then_some(Self { from: *from, own: Some(unit), radius: 0.0, stretch: 0.0 });
        }
        if !judged(&both) {
            return None;
        }
        // No two points of the box, or of edges bulging out of it, are farther apart than this: up
        // one meridian and along a parallel. So no shortest path gets nearer the equator than
        // `lat0`, and the radius there, which is `farther_than`'s or less, serves every extent in it.
        let most = (both.width() + both.height()).to_radians() * WGS84_POLAR_RADIUS_M + 2.0 * bulge(&both);
        let equatorward = from.min_y.max(-from.max_y).max(0.0).to_radians();
        let (radius, stretch) = curvature((equatorward - most / WGS84_MIN_RADIUS_M).max(0.0));
        Some(Self { from: *from, own: None, radius, stretch })
    }

    /// How far (metres) the target's extent is from `b`: at least, were there no bulging edges. A
    /// feature within `b` may be nearer by the two extents' [`allowance`]s.
    pub fn gap(&self, b: &Extent) -> f64 {
        if let Some(unit) = self.own {
            let gap = |lo: f64, hi: f64| lo.max(hi).max(0.0);
            return gap(b.min_x - self.from.max_x, self.from.min_x - b.max_x)
                .hypot(gap(b.min_y - self.from.max_y, self.from.min_y - b.max_y))
                * unit;
        }
        let (dlat, dlon) = gaps(&self.from, b);
        let h = (dlat / 2.0).sin().powi(2) + poleward(&self.from).cos() * poleward(b).cos() * (dlon * self.stretch / 2.0).sin().powi(2);
        2.0 * h.sqrt().min(1.0).asin() * self.radius
    }

    /// [`Self::gap`] for one feature far from the rest, as a record at 0,0 is. Two points are judged
    /// anywhere on the globe, having no edges: on the sphere of the ellipsoid's smallest radius.
    pub fn to_stray(from: &Extent, b: &Extent) -> Option<f64> {
        if let Some(least) = Self::new(from, b) {
            return Some(least.gap(b));
        }
        let point = |e: &Extent| e.width() == 0.0 && e.height() == 0.0 && e.min_x.abs() <= 180.0 && e.min_y.abs() <= 90.0;
        (point(from) && point(b) && crate::convert::plane() != crate::convert::Plane::Own).then(|| {
            let (dlat, dlon) = gaps(from, b);
            let h = (dlat / 2.0).sin().powi(2) + poleward(from).cos() * poleward(b).cos() * (dlon / 2.0).sin().powi(2);
            2.0 * h.sqrt().min(1.0).asin() * WGS84_MIN_RADIUS_M
        })
    }

    /// The least distance past which a feature is surely farther than `metres`, with `spread`'s
    /// slack for rounding.
    pub fn reaching(metres: f64) -> f64 {
        metres * (1.0 + 1e-9) + 1e-3
    }
}

/// The lon/lat extent that holds every point within `metres` of `ext`, for looking features up in
/// an index. `None` when that reaches a pole or crosses the antimeridian, where only looking at
/// every feature is sure to find them.
pub fn search_box(ext: &Extent, metres: f64) -> Option<Extent> {
    if ext.is_empty() || !metres.is_finite() {
        return None;
    }
    // In a projected system's own plane, the extent there widened by the distance in its unit.
    if let Some(d) = crate::convert::own_length(metres) {
        let d = d.max(0.0) * (1.0 + 1e-9) + 1e-9;
        return Some(Extent::new(ext.min_x - d, ext.min_y - d, ext.max_x + d, ext.max_y + d));
    }
    let (dlat, dlon) = spread(ext.min_y.abs().max(ext.max_y.abs()), metres);
    let dlon = dlon?;
    let (x0, x1) = (ext.min_x - dlon, ext.max_x + dlon);
    (x0 >= -180.0 && x1 <= 180.0).then(|| Extent::new(x0, ext.min_y - dlat, x1, ext.max_y + dlat))
}

/// The gap in longitude between two extents (degrees), the short way round.
fn lon_gap(a: &Extent, b: &Extent) -> f64 {
    if a.width() >= 360.0 || b.width() >= 360.0 {
        return 0.0;
    }
    [-360.0, 0.0, 360.0].iter().map(|k| (b.min_x + k - a.max_x).max(a.min_x - (b.max_x + k)).max(0.0)).fold(f64::INFINITY, f64::min)
}

/// The ground area (square metres) of a lon/lat polygon geometry on the WGS 84 ellipsoid, holes
/// taken out, as the Measure tool gives it. NaN for a ring whose winding is ambiguous.
pub fn area_m2(g: &Geometry) -> f64 {
    let Geometry::Polygon(polys) = g else { return 0.0 };
    polys
        .iter()
        .flat_map(|rings| rings.iter().enumerate())
        .map(|(i, r)| {
            let (_, area) = wgs84_ring_perimeter_area_m2(r);
            if i == 0 { area } else { -area }
        })
        .sum()
}

/// The ground length (metres) of a lon/lat line geometry on the WGS 84 ellipsoid, each step
/// measured with [`wgs84_step_m`]: within a millionth of
/// [`wgs84_length_m`](rustgis_geom::wgs84_length_m), without a geodesic solve for each of a dense
/// line's many short steps.
pub fn length_m(g: &Geometry) -> f64 {
    let Geometry::Line(parts) = g else { return 0.0 };
    parts
        .iter()
        .flat_map(|p| p.windows(2))
        .map(|w| match w {
            [a, b] => wgs84_step_m(*a, *b),
            _ => 0.0,
        })
        .sum()
}

/// How the values of a join field's matches become one value in a one-to-one join.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    First,
    Last,
    Sum,
    Mean,
    Min,
    Max,
    Count,
    Join,
}

/// The rules' names, as the `merge` parameter spells them.
pub const RULES: &[(&str, Rule)] = &[
    ("first", Rule::First),
    ("last", Rule::Last),
    ("sum", Rule::Sum),
    ("mean", Rule::Mean),
    ("min", Rule::Min),
    ("max", Rule::Max),
    ("count", Rule::Count),
    ("join", Rule::Join),
];

impl Rule {
    /// Whether this rule can combine values of the given field type.
    pub fn fits(self, ty: FieldType) -> bool {
        match self {
            Self::Sum | Self::Mean => ty.is_numeric(),
            Self::Min | Self::Max => ty.is_numeric() || ty == FieldType::Text,
            _ => true,
        }
    }
}

/// A merge rule for one join field.
#[derive(Clone, Debug, PartialEq)]
pub struct Merge {
    /// The field's index in the join layer.
    pub field: usize,
    pub rule: Rule,
    /// What `join` puts between values, shared by every target's [`MergeAcc`].
    pub delimiter: std::sync::Arc<str>,
}

impl Merge {
    /// The type of the merged field, given the join field's.
    pub fn field_type(&self, ty: FieldType) -> FieldType {
        match self.rule {
            Rule::Mean => FieldType::Double,
            Rule::Count => FieldType::Integer,
            Rule::Join => FieldType::Text,
            _ => ty,
        }
    }
}

/// What merging one target's matches with a rule lost, for Spatial Join's notices.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lost {
    /// An integer field's sum went past the 64-bit range, and is null.
    pub overflowed: bool,
    /// How many numbers the rule left out: for an integer field's sum, decimals with a fraction and
    /// numbers past the 64-bit range, which no whole number of the field holds; for the other
    /// numeric rules, numbers too large for a decimal.
    pub left_out: usize,
    /// A mean of whole numbers is a whole number past 2^53, which its decimal rounds.
    pub rounded: bool,
}

/// One target's matches merged as they come, a value at a time, in match order. Every
/// rule but `first` and `last` skips nulls; with nothing left a numeric rule gives null,
/// `count` zero and `join` "". An integer field's sum adds its whole numbers exactly: a total
/// too large for 64 bits is null, and said so, as is each number it leaves out (a decimal with
/// a fraction, or one past the range). The other numeric rules leave out, and count, a number
/// too large for a decimal (text such as "1e309", or an infinite decimal). `min` and `max`
/// compare whole numbers exactly, past 2^53 too, where their decimals can be equal, and keep the
/// first of equal values; a `mean` of whole numbers is worked out from their exact sum, and said
/// to be rounded when it is a whole number a decimal can't hold. What it holds doesn't grow with
/// the matches, but for `join`'s text.
#[derive(Clone, Debug)]
pub struct MergeAcc {
    rule: Rule,
    ty: FieldType,
    delimiter: std::sync::Arc<str>,
    state: MergeAccState,
}

#[derive(Clone, Debug)]
enum MergeAccState {
    First { seen: bool, value: Value },
    Last { value: Value },
    Count { count: usize },
    Join { text: String, any: bool },
    IntSum { sum: Option<i128>, count: usize, left_out: usize },
    FloatSum { sum: f64, count: usize, left_out: usize },
    Mean { float_sum: f64, int_sum: Option<i128>, all_whole: bool, count: usize, left_out: usize },
    MinMax { best: Option<Value>, left_out: usize },
}

impl MergeAcc {
    /// Nothing merged yet by `merge`, on a join field of type `ty`. A decimal sum starts at -0.0,
    /// as `Iterator::sum` does, so a sum of only -0.0 stays -0.0.
    pub fn new(merge: &Merge, ty: FieldType) -> Self {
        let state = match merge.rule {
            Rule::First => MergeAccState::First { seen: false, value: Value::Null },
            Rule::Last => MergeAccState::Last { value: Value::Null },
            Rule::Count => MergeAccState::Count { count: 0 },
            Rule::Join => MergeAccState::Join { text: String::new(), any: false },
            Rule::Sum if ty == FieldType::Integer => MergeAccState::IntSum { sum: Some(0), count: 0, left_out: 0 },
            Rule::Sum => MergeAccState::FloatSum { sum: -0.0, count: 0, left_out: 0 },
            Rule::Mean => {
                MergeAccState::Mean { float_sum: -0.0, int_sum: Some(0), all_whole: ty == FieldType::Integer, count: 0, left_out: 0 }
            }
            Rule::Min | Rule::Max => MergeAccState::MinMax { best: None, left_out: 0 },
        };
        Self { rule: merge.rule, ty, delimiter: merge.delimiter.clone(), state }
    }

    /// Merges the next match's value, in match order.
    /// The heap bytes it holds: a held value's text, or `join`'s text by its capacity. The
    /// delimiter is the merge's, shared.
    pub fn held_bytes(&self) -> usize {
        let text = |v: &Value| if let Value::Text(t) = v { t.capacity() } else { 0 };
        match &self.state {
            MergeAccState::First { value, .. } | MergeAccState::Last { value } => text(value),
            MergeAccState::MinMax { best, .. } => best.as_ref().map_or(0, text),
            MergeAccState::Join { text, .. } => text.capacity(),
            _ => 0,
        }
    }

    /// [`MergeAcc::push`], with what it grows by charged to `kept` before it is allocated, and
    /// what a replaced value held released: refused with `way_out` past its limit.
    pub fn push_kept(&mut self, v: ValueRef<'_>, kept: &rustgis_data::memory::Kept, way_out: &str) -> Result<(), String> {
        if let MergeAccState::Join { text, any } = &mut self.state {
            if !v.is_null() {
                // Text is appended from where it is, after its length is charged; only another
                // value is written out first, a number or date's few bytes.
                let other;
                let value = match v {
                    ValueRef::Text(t) => t,
                    _ => {
                        other = v.to_string();
                        other.as_str()
                    }
                };
                let delimiter = if *any { self.delimiter.len() } else { 0 };
                kept.reserve_str(text, delimiter.saturating_add(value.len()), way_out)?;
                if *any {
                    text.push_str(&self.delimiter);
                }
                text.push_str(value);
                *any = true;
            }
            return Ok(());
        }
        // The rest hold one value at most: text they will copy is charged first, and what they
        // changed by settled after. A rule that won't copy it (a count, a first value already
        // seen, a minimum it doesn't beat) charges nothing.
        let before = self.held_bytes();
        let incoming = match v {
            ValueRef::Text(t) if self.keeps(v) => t.len(),
            _ => 0,
        };
        kept.charge(incoming, way_out)?;
        self.push(v);
        let after = self.held_bytes();
        match after.cmp(&before.saturating_add(incoming)) {
            std::cmp::Ordering::Less => kept.release(before.saturating_add(incoming) - after),
            std::cmp::Ordering::Greater => kept.charge(after - before.saturating_add(incoming), way_out)?,
            std::cmp::Ordering::Equal => {}
        }
        Ok(())
    }

    /// Whether [`Self::push`] would copy `v` into what it holds.
    fn keeps(&self, v: ValueRef<'_>) -> bool {
        match &self.state {
            MergeAccState::First { seen, .. } => !*seen,
            MergeAccState::Last { .. } => true,
            MergeAccState::MinMax { best, .. } => {
                !v.is_null() && !(self.ty.is_numeric() && v.as_f64().is_none()) && Self::beats(self.ty, self.rule, v, best.as_ref())
            }
            _ => false,
        }
    }

    /// Whether `v` takes the place of `best` under a minimum or maximum rule.
    fn beats(ty: FieldType, rule: Rule, v: ValueRef<'_>, best: Option<&Value>) -> bool {
        match best {
            None => true,
            Some(cur) => {
                let cur_ref = ValueRef::from(cur);
                let ord = match (number(v), number(cur_ref)) {
                    (Some(x), Some(y)) if ty.is_numeric() => crate::stats::cmp_number(&x, &y),
                    _ => v.to_string().cmp(&cur_ref.to_string()),
                };
                if rule == Rule::Max { ord.is_gt() } else { ord.is_lt() }
            }
        }
    }

    pub fn push(&mut self, v: ValueRef<'_>) {
        match &mut self.state {
            MergeAccState::First { seen, value } => {
                if !*seen {
                    *seen = true;
                    *value = v.to_value();
                }
            }
            MergeAccState::Last { value } => {
                *value = v.to_value();
            }
            MergeAccState::Count { count } => {
                if !v.is_null() {
                    *count = count.saturating_add(1);
                }
            }
            MergeAccState::Join { text, any } => {
                if !v.is_null() {
                    if *any {
                        text.push_str(&self.delimiter);
                    }
                    text.push_str(&v.to_string());
                    *any = true;
                }
            }
            MergeAccState::IntSum { sum, count, left_out } => {
                if !v.is_null() && is_number(v) {
                    if let Some(i) = whole_number(v) {
                        *sum = sum.and_then(|s| s.checked_add(i128::from(i)));
                        *count += 1;
                    } else {
                        *left_out += 1;
                    }
                }
            }
            MergeAccState::FloatSum { sum, count, left_out } => {
                if !v.is_null() {
                    if let Some(f) = v.as_f64() {
                        *sum += f;
                        *count += 1;
                    } else if is_number(v) {
                        *left_out += 1;
                    }
                }
            }
            MergeAccState::Mean { float_sum, int_sum, all_whole, count, left_out } => {
                if !v.is_null() {
                    if let Some(f) = v.as_f64() {
                        *float_sum += f;
                        *count += 1;
                        if *all_whole {
                            if let Some(i) = whole_number(v) {
                                *int_sum = int_sum.and_then(|s| s.checked_add(i128::from(i)));
                                if int_sum.is_none() {
                                    *all_whole = false;
                                }
                            } else {
                                *all_whole = false;
                            }
                        }
                    } else if is_number(v) {
                        *left_out += 1;
                    }
                }
            }
            MergeAccState::MinMax { best, left_out } => {
                if v.is_null() {
                    return;
                }
                if self.ty.is_numeric() && v.as_f64().is_none() {
                    if is_number(v) {
                        *left_out += 1;
                    }
                    return;
                }
                if Self::beats(self.ty, self.rule, v, best.as_ref()) {
                    *best = Some(v.to_value());
                }
            }
        }
    }

    /// The merged value, and what merging lost.
    pub fn finish(self) -> (Value, Lost) {
        let mut lost = Lost::default();
        let value = match self.state {
            MergeAccState::First { value, .. } | MergeAccState::Last { value } => value,
            MergeAccState::Count { count } => Value::Int(i64::try_from(count).unwrap_or(i64::MAX)),
            MergeAccState::Join { text, .. } => Value::Text(text),
            MergeAccState::IntSum { sum, count, left_out } => {
                lost.left_out = left_out;
                if count == 0 {
                    Value::Null
                } else if let Some(Ok(s)) = sum.map(i64::try_from) {
                    Value::Int(s)
                } else {
                    lost.overflowed = true;
                    Value::Null
                }
            }
            MergeAccState::FloatSum { sum, count, left_out } => {
                lost.left_out = left_out;
                if count == 0 { Value::Null } else { Value::Float(sum) }
            }
            MergeAccState::Mean { float_sum, int_sum, all_whole, count, left_out } => {
                lost.left_out = left_out;
                if count == 0 {
                    Value::Null
                } else if all_whole && let Some(sum) = int_sum {
                    let n = count as i128;
                    let whole = sum % n == 0;
                    let mean = if whole { (sum / n) as f64 } else { sum as f64 / n as f64 };
                    lost.rounded = whole && mean as i128 != sum / n;
                    Value::Float(mean)
                } else {
                    Value::Float(float_sum / count as f64)
                }
            }
            MergeAccState::MinMax { best, left_out } => {
                lost.left_out = left_out;
                best.unwrap_or(Value::Null)
            }
        };
        (value, lost)
    }
}

/// A value as the whole number it holds exactly: an integer, true or false, a decimal with no
/// fraction within the i64 range, or text written as one in any form a number is ("12", "12.0",
/// "1.2e1"), read from its digits. A number past the i64 range isn't one.
fn whole_number(v: ValueRef<'_>) -> Option<i64> {
    // 2^63: i64::MIN is exactly a float; i64::MAX rounds up to 2^63, which is out of range.
    const TWO_63: f64 = 9_223_372_036_854_775_808.0;
    match v {
        ValueRef::Int(i) => Some(i),
        ValueRef::Text(t) => crate::stats::text_i64(t),
        _ => v.as_f64().filter(|f| f.fract() == 0.0 && (-TWO_63..TWO_63).contains(f)).map(|f| f as i64),
    }
}

/// Whether a value is a number: one a decimal holds, an infinite decimal, or text written as a
/// number too large for any ("1e309"). Not a number (NaN), and text that isn't one, "inf" included,
/// aren't.
fn is_number(v: ValueRef<'_>) -> bool {
    v.as_f64().is_some()
        || matches!(v, ValueRef::Float(f) if f.is_infinite())
        || matches!(v, ValueRef::Text(t) if t.bytes().any(|b| b.is_ascii_digit()) && t.trim().parse::<f64>().is_ok_and(f64::is_infinite))
}

/// A value as a number to compare exactly: a whole number as an integer (text written as one too,
/// read from its digits), any other number as a decimal. None for a value that isn't a number.
fn number(v: ValueRef<'_>) -> Option<Value> {
    match v {
        ValueRef::Int(_) | ValueRef::Float(_) => Some(v.to_value()),
        ValueRef::Bool(b) => Some(Value::Int(i64::from(b))),
        ValueRef::Text(t) => crate::stats::text_i64(t).map(Value::Int).or_else(|| v.as_f64().map(Value::Float)),
        ValueRef::Null | ValueRef::Date(_) | ValueRef::DateTime(_) => None,
    }
}

/// The `merge` parameter: a list (or the text of one) such as
/// `[{"field": "units", "rule": "sum"}, {"field": "name", "rule": "join", "delimiter": "; "}]`,
/// naming fields of the join layer. Empty or absent is no rules.
pub fn parse_merge(join: &Dataset, v: Option<&Json>) -> Result<Vec<Merge>, String> {
    let parsed;
    let list = match v {
        None | Some(Json::Null) => return Ok(Vec::new()),
        Some(Json::String(t)) if t.trim().is_empty() => return Ok(Vec::new()),
        Some(Json::String(t)) => {
            parsed = serde_json::from_str::<Json>(t).map_err(|e| format!("Merge rules: {e}"))?;
            &parsed
        }
        Some(other) => other,
    };
    let items = list.as_array().ok_or("Merge rules must be a list such as [{\"field\": \"units\", \"rule\": \"sum\"}]")?;
    let mut out: Vec<Merge> = Vec::with_capacity(items.len());
    for item in items {
        let text = |k: &str| item.get(k).and_then(Json::as_str).map(str::trim);
        let name = text("field").filter(|n| !n.is_empty()).ok_or("each merge rule needs a \"field\"")?;
        let field = crate::find_field_case_insensitive(join, name)?;
        let rule_name = text("rule").unwrap_or("");
        let rule = RULES.iter().find(|(n, _)| n.eq_ignore_ascii_case(rule_name)).map(|(_, r)| *r).ok_or_else(|| {
            format!(
                "merge rule for '{name}' must be one of {} (not '{rule_name}')",
                RULES.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")
            )
        })?;
        let ty = join.fields.get(field).map(|f| f.ty).unwrap_or(FieldType::Text);
        if !rule.fits(ty) {
            let needs = if matches!(rule, Rule::Min | Rule::Max) { "a numeric or text field" } else { "a numeric field" };
            return Err(format!("merge rule '{rule_name}' needs {needs} ('{name}' is not)"));
        }
        if out.iter().any(|m| m.field == field) {
            return Err(format!("'{name}' has more than one merge rule"));
        }
        let delimiter = match item.get("delimiter") {
            None | Some(Json::Null) => ", ".into(),
            Some(Json::String(d)) => d.as_str().into(),
            Some(_) => return Err(format!("the delimiter for '{name}' must be text")),
        };
        out.push(Merge { field, rule, delimiter });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The values merged by `m`, in order, and what merging lost.
    fn apply<'v, V: Into<ValueRef<'v>> + Copy>(m: &Merge, ty: FieldType, values: &[V]) -> (Value, Lost) {
        let mut acc = MergeAcc::new(m, ty);
        for &v in values {
            acc.push(v.into());
        }
        acc.finish()
    }

    use rustgis_geom::{haversine_m, wgs84_length_m};

    /// The ground distance from `p` to a line, by sampling each edge finely along its great circle.
    /// Only the samples within 1.2% of the nearest on the sphere are measured on the ellipsoid,
    /// whose distances are within 0.6% of the sphere's.
    #[expect(clippy::disallowed_methods, reason = "the test ranks samples on the sphere and measures the nearest on the ellipsoid")]
    fn brute(p: Coord, line: &[Coord]) -> f64 {
        let samples: Vec<(Coord, f64)> = line
            .windows(2)
            .flat_map(|w| (0..=400).map(move |k| geodesic_interpolate(w[0], w[1], f64::from(k) / 400.0)))
            .map(|c| (c, haversine_m(p, c)))
            .collect();
        let nearest = samples.iter().map(|(_, d)| *d).fold(f64::INFINITY, f64::min);
        samples.iter().filter(|(_, d)| *d <= nearest * 1.012 + 1.0).map(|(c, _)| wgs84_distance_m(p, *c)).fold(f64::INFINITY, f64::min)
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "the test tells the ellipsoid's distance from the sphere's")]
    fn distances_are_on_the_wgs84_ellipsoid() {
        // 0.0904369° north of the equator is 10,000 m on WGS 84 (GeographicLib) but 10,056 m on the
        // mean sphere: within 10 km in the measure, and not ruled out before it (#888).
        let (a, b) = (Coord::new(0.0, 0.0), Coord::new(0.0, 0.090_436_9));
        assert!(haversine_m(a, b) > 10_050.0);
        let d = distance_m(&Geometry::Point(a), &Geometry::Point(b)).unwrap();
        assert!((d - 9_999.994_808).abs() < 1e-5, "{d}");
        let (ea, eb) = (Extent::new(a.x, a.y, a.x, a.y), Extent::new(b.x, b.y, b.x, b.y));
        assert!(may_be_within(&ea, &eb, 10_000.0));
        assert!(search_box(&ea, 10_000.0).is_some_and(|e| e.max_y >= b.y));
    }

    /// A feature is ruled out only when it is farther than the distance measured to it, wide edges
    /// that bulge out of their extents included, and never outside the box the test is sure in: past
    /// 20°, across the antimeridian as written, by a pole, or opposite on the globe. Points in it are
    /// ruled out within a thousandth of their distance, so the test is worth making.
    #[test]
    fn extents_ruled_out_together_are_farther_than_the_distance_measured() {
        let mut state = 11u64;
        let mut random = |lo: f64, hi: f64| {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            lo + (hi - lo) * ((state >> 11) as f64 / (1u64 << 53) as f64)
        };
        for (lon, lat) in [(0.0, 0.0), (-100.0, 40.0), (180.0, 65.0), (180.0, -17.0), (30.0, 84.0), (0.0, -89.5)] {
            for size in [0.0, 0.01, 1.0, 9.0, 18.0] {
                for _ in 0..60 {
                    let mut line = || {
                        let (x, y) = (lon + random(-15.0, 15.0), lat + random(-3.0, 3.0));
                        let mut end = || Coord::new(x + random(0.0, size), (y + random(0.0, size)).clamp(-90.0, 90.0));
                        let (p, q) = (end(), end());
                        // Half of them a turn away, as files hold either side of ±180°.
                        let turn = if x > 180.0 && random(0.0, 1.0) < 0.5 { 360.0 } else { 0.0 };
                        Geometry::Line(vec![vec![Coord::new(p.x - turn, p.y), Coord::new(q.x - turn, q.y)]])
                    };
                    let (a, b) = (line(), line());
                    let (ea, eb) = (a.extent(), b.extent());
                    let d = distance_m(&a, &b).unwrap();
                    assert!(!farther_than(&ea, &eb, d), "{d} m: {a:?}, {b:?}");
                    // As a length too, for `b` alone and for a layer and a part of it that hold it.
                    let around = Extent::new(eb.min_x - 1.0, eb.min_y - 0.5, eb.max_x + 0.5, eb.max_y + 1.0);
                    for to in [eb, around] {
                        if let Some(least) = LeastDistance::new(&ea, &to) {
                            let [near, far] = [to, eb].map(|e| least.gap(&e) - allowance(&ea) - allowance(&e));
                            assert!(near <= far && far <= LeastDistance::reaching(d), "{near}, {far}, {d} m: {a:?}, {b:?}");
                            assert!(size > 0.0 || d < 100.0 || far > d * 0.99, "{far}, {d} m: {a:?}, {b:?}");
                        }
                    }
                    let both = ea.union(&eb);
                    let judged = both.width().max(both.height()) <= 20.0
                        && (both.min_x >= -180.0 && both.max_x <= 180.0)
                        && (both.min_y >= -85.0 && both.max_y <= 85.0);
                    assert!(judged || !farther_than(&ea, &eb, 0.0), "{a:?}, {b:?}");
                    let near = 1e-4 * random(-1.0, 1.0);
                    let opposite = a.map_coords(&|c| Coord::new(c.x - 180.0 + near, near - c.y)).extent();
                    assert!(!farther_than(&ea, &opposite, 0.0), "{a:?}");
                    if size == 0.0 && judged && d > 100.0 && d < 100_000.0 {
                        assert!(farther_than(&ea, &eb, d * 0.999), "{d} m: {a:?}, {b:?}");
                    }
                }
            }
        }
    }

    /// Spatial Join's Largest overlap ranks overlaps by their area or length on the WGS 84
    /// ellipsoid, as the Measure tool measures them. A 1° square on the equator, listed first, and a
    /// band at 60°N that the ellipsoid makes 0.5% larger but the sphere 0.5% smaller: the band
    /// wins. Likewise for a line along a meridian through a 1° zone and a shorter one at 60°N.
    #[test]
    #[expect(clippy::disallowed_methods, reason = "the test sets the sphere's ranking against the ellipsoid's")]
    fn largest_overlap_ranks_overlaps_on_the_ellipsoid() {
        use crate::{Inputs, Output};
        use rustgis_data::{Field, GeometryType};
        use rustgis_geom::{geodesic_length_m, geodesic_ring_area_m2};
        use std::collections::HashMap;
        struct Layers(HashMap<String, Dataset>);
        impl Inputs for Layers {
            fn dataset(&self, layer: &str) -> Option<&Dataset> {
                self.0.get(layer)
            }
            fn selection(&self, _: &str) -> &[usize] {
                &[]
            }
        }
        let ring = |x0: f64, x1: f64, y0: f64, y1: f64| {
            vec![Coord::new(x0, y0), Coord::new(x1, y0), Coord::new(x1, y1), Coord::new(x0, y1), Coord::new(x0, y0)]
        };
        let zones = |band_top: f64| {
            let mut ds = Dataset::new("zones", GeometryType::Polygon, vec![Field::new("zone", FieldType::Text)]);
            for (name, r) in [("equator", ring(0.0, 1.0, 0.0, 1.0)), ("north", ring(0.0, 1.0, 60.0, band_top))] {
                ds.push(Some(Geometry::Polygon(vec![vec![r]])), vec![Value::Text(name.into())]);
            }
            ds
        };
        let joined = |target: Dataset, zones: Dataset| {
            let layers = Layers(HashMap::from([("t".to_string(), target), ("zones".to_string(), zones)]));
            let r = crate::run("spatialJoin", &layers, &serde_json::json!({"target": "t", "join": "zones", "match": "Largest overlap"}));
            let Ok(crate::ToolResult { output: Output::Layer(ds), .. }) = r else { panic!("a layer") };
            ds.field_index("join_zone").map(|i| ds.value(0, i).to_value())
        };
        let north = Some(Value::Text("north".into()));

        let (square, band) = (ring(0.0, 1.0, 0.0, 1.0), ring(0.0, 1.0, 60.0, 62.054));
        let area = |r: &Vec<Coord>| wgs84_ring_perimeter_area_m2(r).1;
        assert!(area(&band) > area(&square) * 1.004 && geodesic_ring_area_m2(&band) < geodesic_ring_area_m2(&square) * 0.996);
        let mut parcel = Dataset::new("t", GeometryType::Polygon, vec![]);
        parcel.push(Some(Geometry::Polygon(vec![vec![ring(0.0, 1.0, -1.0, 63.0)]])), vec![]);
        assert_eq!(joined(parcel, zones(62.054)), north);

        let (near_equator, near_pole) = ([Coord::new(0.5, 0.0), Coord::new(0.5, 1.0)], [Coord::new(0.5, 60.0), Coord::new(0.5, 60.995)]);
        assert!(wgs84_length_m(&near_pole) > wgs84_length_m(&near_equator) * 1.002);
        assert!(geodesic_length_m(&near_pole) < geodesic_length_m(&near_equator) * 0.996);
        let mut road = Dataset::new("t", GeometryType::Polyline, vec![]);
        road.push(Some(Geometry::Line(vec![vec![Coord::new(0.5, -1.0), Coord::new(0.5, 63.0)]])), vec![]);
        assert_eq!(joined(road, zones(60.995)), north);

        // A dense road, its steps short enough to be measured without a solve: the same zone wins,
        // and each overlap's length is within a millionth of the solve's.
        let dense: Vec<Coord> = (0..=6_400).map(|i| Coord::new(0.5, -1.0 + f64::from(i) * 0.01)).collect();
        for part in [&dense[100..=200], &dense[6_100..=6_199]] {
            let exact = wgs84_length_m(part);
            let stepped = length_m(&Geometry::Line(vec![part.to_vec()]));
            assert!((stepped / exact - 1.0).abs() < 1e-6, "{stepped} m, {exact} m on the ellipsoid");
        }
        let mut road = Dataset::new("t", GeometryType::Polyline, vec![]);
        road.push(Some(Geometry::Line(vec![dense])), vec![]);
        assert_eq!(joined(road, zones(60.995)), north);
    }

    #[test]
    fn an_integer_sum_takes_decimals_over_the_whole_i64_range() {
        let sum = Merge { field: 0, rule: Rule::Sum, delimiter: "".into() };
        let (min, past_max) = (Value::Float(i64::MIN as f64), Value::Float(9_223_372_036_854_775_808.0));
        assert_eq!(apply(&sum, FieldType::Integer, &[&min]).0, Value::Int(i64::MIN));
        // 2^63 is one past i64::MAX: not a whole number the field holds, so it's left out.
        assert_eq!(apply(&sum, FieldType::Integer, &[&past_max, &Value::Int(3)]).0, Value::Int(3));
        assert_eq!(apply(&sum, FieldType::Integer, &[&Value::Float(2.5)]).0, Value::Null);
        // What a sum leaves out is counted: 2^63 and 2.5, not text that isn't a number.
        let skipped = apply(&sum, FieldType::Integer, &[&past_max, &Value::Float(2.5), &Value::Text("n/a".into()), &Value::Int(3)]);
        assert_eq!(skipped, (Value::Int(3), Lost { left_out: 2, ..Lost::default() }));
        // Text written as a number too large for a decimal is a number left out too; "inf" isn't one.
        let huge = [Value::Text("1e309".into()), Value::Text("-1E400".into()), Value::Text("inf".into()), Value::Int(3)];
        let huge: Vec<&Value> = huge.iter().collect();
        assert_eq!(apply(&sum, FieldType::Integer, &huge), (Value::Int(3), Lost { left_out: 2, ..Lost::default() }));
        // The other numeric rules leave out what no decimal holds, and count it.
        let mean = Merge { field: 0, rule: Rule::Mean, delimiter: "".into() };
        let left_out = |n| Lost { left_out: n, ..Lost::default() };
        assert_eq!(apply(&mean, FieldType::Integer, &huge), (Value::Float(3.0), left_out(2)));
        assert_eq!(apply(&mean, FieldType::Double, &huge), (Value::Float(3.0), left_out(2)));
        assert_eq!(apply(&sum, FieldType::Double, &huge), (Value::Float(3.0), left_out(2)));
        assert_eq!(apply(&mean, FieldType::Integer, &huge[..1]), (Value::Null, left_out(1)));
        let infinite = Value::Float(f64::INFINITY);
        // What is left out doesn't stop the exact mean of the rest: 2^53 + 1 twice is rounded.
        let big = Value::Int((1 << 53) + 1);
        let rounded = Lost { left_out: 1, rounded: true, ..Lost::default() };
        assert_eq!(apply(&mean, FieldType::Integer, &[&infinite, &big, &big]), (Value::Float(9_007_199_254_740_992.0), rounded));
        assert_eq!(apply(&mean, FieldType::Integer, &[&big, huge[0], &big]), (Value::Float(9_007_199_254_740_992.0), rounded));
        assert_eq!(apply(&sum, FieldType::Integer, &[&infinite, &Value::Float(f64::NAN), &Value::Int(3)]), (Value::Int(3), left_out(1)));
        let max = Merge { field: 0, rule: Rule::Max, delimiter: "".into() };
        let min = Merge { field: 0, rule: Rule::Min, delimiter: "".into() };
        assert_eq!(apply(&max, FieldType::Integer, &huge), (Value::Int(3), left_out(2)));
        assert_eq!(apply(&min, FieldType::Integer, &huge), (Value::Int(3), left_out(2)));
        assert_eq!(apply(&max, FieldType::Double, &[&Value::Int(3), &infinite]), (Value::Int(3), left_out(1)));
        // A text field's min and max take every value, as text.
        assert_eq!(apply(&max, FieldType::Text, &huge), (Value::Text("inf".into()), Lost::default()));
        // The total is checked once: i64::MAX + 1 - 1 is i64::MAX; i64::MAX + 1 isn't a sum.
        let (max, one, minus) = (Value::Int(i64::MAX), Value::Int(1), Value::Int(-1));
        assert_eq!(apply(&sum, FieldType::Integer, &[&max, &one, &minus]), (max.clone(), Lost::default()));
        assert_eq!(apply(&sum, FieldType::Integer, &[&max, &one]), (Value::Null, Lost { overflowed: true, ..Lost::default() }));
        // A decimal sum or mean of only -0.0 stays -0.0, as `Iterator::sum` gives it.
        let zero = Value::Float(-0.0);
        for rule in [Rule::Sum, Rule::Mean] {
            let merged = apply(&Merge { field: 0, rule, delimiter: "".into() }, FieldType::Double, &[&zero]).0;
            assert!(matches!(merged, Value::Float(f) if f.to_bits() == (-0.0f64).to_bits()), "{rule:?} gave {merged:?}");
        }
    }

    #[test]
    fn a_left_out_coordinate_does_not_join_its_neighbours() {
        // The line goes north to a coordinate that is no place, and back: no edge runs straight
        // between the two real vertices, past the point between them.
        let line = Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(600.0, 80.0), Coord::new(10.0, 0.0)]]);
        let d = distance_m(&Geometry::Point(Coord::new(5.0, 0.0)), &line).unwrap();
        let truth = wgs84_distance_m(Coord::new(5.0, 0.0), Coord::new(0.0, 0.0));
        assert!((d - truth).abs() < 1e-6 * truth, "{d} vs {truth}");
        // Nor does a ring close across the gap.
        let ring = Geometry::Polygon(vec![vec![vec![
            Coord::new(0.0, 0.0),
            Coord::new(10.0, 0.0),
            Coord::new(f64::NAN, 5.0),
            Coord::new(0.0, 10.0),
            Coord::new(0.0, 0.0),
        ]]]);
        let d = distance_m(&Geometry::Point(Coord::new(5.0, 5.2)), &ring).unwrap();
        assert!(d > 400_000.0, "{d}");
    }

    #[test]
    fn an_absurd_coordinate_does_not_hide_a_real_one() {
        // A finite longitude far out of range projects to nothing finite; the real point beside it
        // is still measured, whichever comes first.
        // With the plane centred near f64::MAX, a longitude of -f64::MAX is infinitely far from it.
        let (origin, near) = (Coord::new(0.0, 0.0), Coord::new(0.001, 0.0));
        let a = Geometry::MultiPoint(vec![Coord::new(f64::MAX, 0.0), origin]);
        for pts in [vec![Coord::new(-f64::MAX, 0.0), near], vec![near, Coord::new(-f64::MAX, 0.0)]] {
            let d = distance_m(&a, &Geometry::MultiPoint(pts.clone()));
            let truth = wgs84_distance_m(origin, near);
            assert!(d.is_some_and(|d| (d - truth).abs() < 1e-6 * truth), "{pts:?}: {d:?} vs {truth}");
        }
    }

    #[test]
    fn distances_are_true_far_from_the_features_first_vertices() {
        // A line 90° of longitude long at 60°N, measured from beside its far end: the nearest
        // points are about 4,500 km from the line's first vertex.
        let line: Vec<Coord> = (0..=90).map(|x| Coord::new(f64::from(x), 60.0)).collect();
        for p in [Coord::new(89.5, 60.5), Coord::new(45.3, 59.2), Coord::new(91.0, 61.0)] {
            let d = distance_m(&Geometry::Point(p), &Geometry::Line(vec![line.clone()])).unwrap();
            let truth = brute(p, &line);
            assert!((d - truth).abs() < 1e-4 * truth, "{p:?}: {d} vs {truth}");
        }
        // Between two large features: lines 90° long, overlapping in longitude only at their far
        // ends, and a polygon's far side from a line beside it.
        let (a, b): (Vec<Coord>, Vec<Coord>) = (
            (0..=90).map(|x| Coord::new(f64::from(x), 60.0)).collect(),
            (80..=170).map(|x| Coord::new(f64::from(x) + 0.5, 61.0 + f64::from(x - 80) * 0.01)).collect(),
        );
        let d = distance_m(&Geometry::Line(vec![a.clone()]), &Geometry::Line(vec![b.clone()])).unwrap();
        let truth = a.iter().map(|p| brute(*p, &b)).chain(b.iter().map(|p| brute(*p, &a))).fold(f64::INFINITY, f64::min);
        assert!((d - truth).abs() < 1e-4 * truth, "lines: {d} vs {truth}");
        // A polygon's far side, from outside it.
        let mut ring: Vec<Coord> = (-80..=80).map(|x| Coord::new(f64::from(x), 50.0)).collect();
        ring.extend((-80..=80).rev().map(|x| Coord::new(f64::from(x), 70.0)));
        ring.push(Coord::new(-80.0, 50.0));
        let p = Coord::new(79.0, 49.0);
        let d = distance_m(&Geometry::Point(p), &Geometry::Polygon(vec![vec![ring.clone()]])).unwrap();
        let truth = brute(p, &ring);
        assert!((d - truth).abs() < 1e-4 * truth, "{d} vs {truth}");
        let road: Vec<Coord> = (40..=82).map(|x| Coord::new(f64::from(x), 48.5 + f64::from(x - 40) * 0.01)).collect();
        let d = distance_m(&Geometry::Line(vec![road.clone()]), &Geometry::Polygon(vec![vec![ring.clone()]])).unwrap();
        let truth = road.iter().map(|p| brute(*p, &ring)).chain(ring.iter().map(|p| brute(*p, &road))).fold(f64::INFINITY, f64::min);
        assert!((d - truth).abs() < 1e-4 * truth, "line to polygon: {d} vs {truth}");
    }
}
