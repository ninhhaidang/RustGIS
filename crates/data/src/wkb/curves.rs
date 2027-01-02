//! Curved WKB geometry as straight segments.
//!
//! [`crate::Geometry`] holds no curves, so WKB types 8 to 12 (GeoPackage standard, Annex F.1) are
//! rewritten as the WKB of a line, polygon or multipart geometry, which the rest of [`super`] reads.

use super::{Head, MAX_DEPTH, Reader};
use rustgis_geom::Coord;
use std::borrow::Cow;
use std::f64::consts::{FRAC_PI_2, PI};

/// Segments in a quarter of a circle, the default of PostGIS's `ST_CurveToLine`.
const QUARTER: f64 = 32.0;

/// How far apart rounding can set two equal points, as a share of their coordinates: a few
/// micrometres in a projected system.
const ROUNDING: f64 = 1e-12;

/// The most bytes the segments of one feature can take: the floor however little memory is free, and
/// more as memory allows, up to the ceiling. A whole circle grows 64 times, so a small file can ask
/// for more memory than there is.
const SEGMENTS_FLOOR: usize = 16 << 20;
const SEGMENTS_CEILING: usize = 512 << 20;

/// WKB without curves ([`straight`]).
pub(crate) struct Straight<'a> {
    pub(crate) bytes: Cow<'a, [u8]>,
    /// Whether an arc became segments. One whose points are in a line keeps its shape.
    pub(crate) curved: bool,
    /// Whether the geometry is a curve type or holds one, with an arc or without.
    pub(crate) curve_type: bool,
}

impl Straight<'_> {
    /// The memory it holds beside the bytes it was read from.
    pub(crate) fn held(&self) -> usize {
        match &self.bytes {
            Cow::Borrowed(_) => 0,
            Cow::Owned(bytes) => bytes.capacity(),
        }
    }
}

/// `bytes` with every curve as straight segments, borrowed when it has none. Each arc keeps its
/// three points, and heights and measures are interpolated between them. `None` when a curve is
/// malformed, and an error when its segments take too much memory or the run is cancelled.
pub(crate) fn straight(bytes: &[u8]) -> crate::Result<Option<Straight<'_>>> {
    if !has_curve(bytes) {
        return Ok(Some(Straight { bytes: Cow::Borrowed(bytes), curved: false, curve_type: false }));
    }
    let mut writer = Writer { from: Reader::new(bytes), to: Vec::new(), curved: false, parts: 0, stopped: None, limit: None };
    let read = writer.geometry(0);
    if let Some(why) = writer.stopped {
        return Err(why);
    }
    Ok(read.map(|()| Straight { bytes: Cow::Owned(writer.to), curved: writer.curved, curve_type: true }))
}

/// Whether a WKB geometry is a curve type or a collection holding one.
pub(crate) fn has_curve(bytes: &[u8]) -> bool {
    match super::header_type(bytes).map(|ty| (ty & 0x0FFF_FFFF) % 1000) {
        Some(8..=12) => true,
        Some(7) => Reader::new(bytes).any_head(0, &|h| matches!(h.ty, 8..=12)) == Some(true),
        _ => false,
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Vertex {
    pub(crate) at: Coord,
    pub(crate) z: Option<f64>,
    pub(crate) m: Option<f64>,
}

impl Vertex {
    /// Whether a part needs its first vertex written, or fails to meet the preceding part.
    pub(crate) fn starts_part(self, last: Option<Self>) -> Option<bool> {
        let Some(last) = last else { return Some(true) };
        // A missing height or measure can be NaN, which doesn't equal itself.
        let bits = |v: Vertex| (v.at, v.z.map(f64::to_bits), v.m.map(f64::to_bits));
        meet(last.at, self.at).then(|| bits(last) != bits(self))
    }
}

pub(crate) fn arc(from: Vertex, through: Vertex, to: Vertex) -> Option<[Part; 2]> {
    let (first, second) = sweeps(from.at, through.at, to.at)?;
    Some([Part::new(from, through, first), Part::new(through, to, second)])
}

/// The stretch of a line or curve between two neighbouring stored vertices.
pub(crate) struct Part {
    from: Vertex,
    to: Vertex,
    /// The angle it turns by, in radians: positive anticlockwise, 0 for a straight one.
    pub(crate) sweep: f64,
    /// How many segments it is drawn with. The last one ends at `to`.
    steps: u32,
}

impl Part {
    fn new(from: Vertex, to: Vertex, sweep: f64) -> Self {
        // Rounding in the angle must not add a segment.
        let steps = (sweep.abs() / (FRAC_PI_2 / QUARTER) - 1e-9).ceil();
        Self { from, to, sweep, steps: steps.clamp(1.0, 4.0 * QUARTER) as u32 }
    }

    /// The vertex `i` segments along.
    fn vertex(&self, i: u32) -> Vertex {
        let along = f64::from(i) / f64::from(self.steps);
        let value = |from: Option<f64>, to: Option<f64>| from.zip(to).map(|(from, to)| from + (to - from) * along);
        // Always worked out from the same end, so that two polygons sharing an arc get the same
        // vertices whichever way each stores it.
        let forward = (self.from.at.x, self.from.at.y) <= (self.to.at.x, self.to.at.y);
        let at = if forward {
            on_arc(self.from.at, self.to.at, self.sweep, i, self.steps)
        } else {
            on_arc(self.to.at, self.from.at, -self.sweep, self.steps - i, self.steps)
        };
        Vertex { at, z: value(self.from.z, self.to.z), m: value(self.from.m, self.to.m) }
    }

    /// The vertices its segments end at.
    pub(crate) fn vertices(&self) -> impl Iterator<Item = Vertex> {
        (1..self.steps).map(|i| self.vertex(i)).chain([self.to])
    }
}

/// The point `i` of `steps` equal angles along the arc from `p` to `q`, which turns by `sweep`.
///
/// A chord from `p` has a length proportional to the sine of half the angle it spans, and turns by
/// that half. So each point comes from turning and scaling the whole chord, without the centre, which
/// is far away for a shallow arc.
fn on_arc(p: Coord, q: Coord, sweep: f64, i: u32, steps: u32) -> Coord {
    let whole = sweep / 2.0;
    let half = whole * f64::from(i) / f64::from(steps);
    let (sin, cos) = (half - whole).sin_cos();
    let scale = half.sin() / whole.sin();
    let (dx, dy) = (q.x - p.x, q.y - p.y);
    Coord::new(p.x + (dx * cos - dy * sin) * scale, p.y + (dx * sin + dy * cos) * scale)
}

/// How far apart rounding can set points with coordinates as large as those of `points`.
fn rounding(points: &[Coord]) -> f64 {
    ROUNDING * points.iter().fold(1.0, |most: f64, p| most.max(p.x.abs()).max(p.y.abs()))
}

/// Whether `p` and `q` are one point, but for rounding.
fn meet(p: Coord, q: Coord) -> bool {
    let apart = rounding(&[p, q]);
    (p.x - q.x).abs() <= apart && (p.y - q.y).abs() <= apart
}

/// Whether two lines or polygons have the same vertices, but for rounding: two computers can work
/// out the segments of one stored curve with different last digits.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn alike(a: &crate::Geometry, b: &crate::Geometry) -> bool {
    use crate::Geometry::{Line, Polygon};
    let run = |(a, b): (&Vec<Coord>, &Vec<Coord>)| a.len() == b.len() && a.iter().zip(b).all(|(p, q)| meet(*p, *q));
    let runs = |a: &[Vec<Coord>], b: &[Vec<Coord>]| a.len() == b.len() && a.iter().zip(b).all(run);
    match (a, b) {
        (Line(a), Line(b)) => runs(a, b),
        (Polygon(a), Polygon(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| runs(a, b)),
        _ => false,
    }
}

/// The angles the arc from `a` through `b` to `c` turns by, up to `b` and from there. Points in a
/// line make a straight line, with angles of 0 (ISO/IEC 13249-3:2016, 4.2.6), and an arc that ends
/// where it starts is a whole circle with `b` opposite, as in PostGIS. Both allow for rounding.
/// `None` for coordinates that are too large to work out or aren't numbers.
fn sweeps(a: Coord, b: Coord, c: Coord) -> Option<(f64, f64)> {
    let cross = |p: Coord, q: Coord, r: Coord| (q.x - p.x) * (r.y - p.y) - (q.y - p.y) * (r.x - p.x);
    let dot = |p: Coord, q: Coord, r: Coord| (q.x - p.x) * (r.x - p.x) + (q.y - p.y) * (r.y - p.y);
    if meet(a, c) {
        return Some(if meet(a, b) { (0.0, 0.0) } else { (PI, PI) });
    }
    let turn = cross(b, c, a);
    let length = |p: Coord, q: Coord| (q.x - p.x).hypot(q.y - p.y);
    let long = length(a, b).max(length(b, c)).max(length(c, a));
    if !turn.is_finite() || !(2.0 * long * long).is_finite() {
        return None;
    }
    // `turn` is twice the area of the points' triangle, so dividing it by the longest side gives how
    // far the points are from lying in a line.
    if turn.abs() <= rounding(&[a, b, c]) * long {
        return Some((0.0, 0.0));
    }
    // An angle at a point of a circle is half the angle of the arc it faces (Euclid III.20).
    let facing = |p: Coord, q: Coord, r: Coord| (2.0 * cross(p, q, r).abs().atan2(dot(p, q, r))).copysign(turn);
    Some((facing(c, a, b), facing(a, b, c)))
}

impl Reader<'_> {
    fn vertex(&mut self, h: Head) -> Option<Vertex> {
        let at = Coord::new(self.f64(h.little)?, self.f64(h.little)?);
        let z = if h.z { Some(self.f64(h.little)?) } else { None };
        let m = if h.m { Some(self.f64(h.little)?) } else { None };
        Some(Vertex { at, z, m })
    }

    /// Calls `each` with every part of the line or curve whose head `h` was read. The first part goes
    /// from the first vertex to itself, so that each part ends at a vertex to write. In a compound
    /// curve, `last` is where the part before ended, and the next one must start there (ISO/IEC
    /// 13249-3:2016, 4.2.13): that vertex is given once, or twice when the two differ by rounding or
    /// in height or measure. `None` when malformed, or when `each` gives it.
    fn each_part(&mut self, h: Head, last: &mut Option<Vertex>, each: &mut impl FnMut(Part) -> Option<()>) -> Option<()> {
        match h.ty {
            2 | 8 => {
                let n = self.count(h, h.dims * 8)?;
                if n == 0 {
                    return Some(());
                }
                // A line has at least two vertices. An arc has three, and each further one adds two.
                if n == 1 || h.ty == 8 && n % 2 == 0 {
                    return None;
                }
                let mut from = self.vertex(h)?;
                if from.starts_part(*last)? {
                    each(Part::new(from, from, 0.0))?;
                }
                if h.ty == 2 {
                    for _ in 1..n {
                        let to = self.vertex(h)?;
                        each(Part::new(from, to, 0.0))?;
                        from = to;
                    }
                } else {
                    for _ in 0..n / 2 {
                        let (through, to) = (self.vertex(h)?, self.vertex(h)?);
                        for part in arc(from, through, to)? {
                            each(part)?;
                        }
                        from = to;
                    }
                }
                *last = Some(from);
            }
            9 => {
                for _ in 0..self.count(h, 5)? {
                    let part = self.head()?;
                    if !matches!(part.ty, 2 | 8) || (part.z, part.m) != (h.z, h.m) {
                        return None;
                    }
                    self.each_part(part, last, each)?;
                }
            }
            _ => return None,
        }
        Some(())
    }

    /// Passes over a line or curve whose head `h` was read, and gives how many vertices it has as
    /// segments. Stops at Cancel, which [`straight`] then reports.
    pub(super) fn vertices(&mut self, h: Head) -> Option<usize> {
        let (mut n, mut parts) = (0usize, 0usize);
        self.each_part(h, &mut None, &mut |part| {
            n = n.saturating_add(part.steps as usize);
            parts += 1;
            (!parts.is_multiple_of(4096) || crate::progress::check().is_ok()).then_some(())
        })?;
        Some(n)
    }

    /// Calls `each` with every vertex that the line or curve whose head `h` was read has as segments.
    /// Stops at Cancel, which the caller tells from a malformed curve by looking at it again.
    pub(super) fn each_vertex(&mut self, h: Head, each: &mut impl FnMut(Coord)) -> Option<()> {
        let mut parts = 0usize;
        self.each_part(h, &mut None, &mut |part| {
            part.vertices().for_each(|v| each(v.at));
            parts += 1;
            (!parts.is_multiple_of(4096) || crate::progress::check().is_ok()).then_some(())
        })
    }

    /// Looks at the head of the next member of a geometry of type `ty`. `None` when malformed, or when
    /// `ty` can't hold one of its type.
    pub(super) fn member(&mut self, ty: u32) -> Option<()> {
        let start = self.pos;
        let member = self.head()?.ty;
        self.pos = start;
        match ty {
            4..=6 => !matches!(member, 8..=12),
            11 => matches!(member, 2 | 8 | 9),
            12 => matches!(member, 3 | 10),
            _ => true,
        }
        .then_some(())
    }
}

/// Writes a geometry's WKB with its curves as segments.
struct Writer<'a> {
    from: Reader<'a>,
    to: Vec<u8>,
    curved: bool,
    /// The parts gone through, in sizing and writing, to look at Cancel every so many.
    parts: usize,
    /// Why the rest isn't written: no memory for it, or Cancel.
    stopped: Option<crate::DataError>,
    /// The most bytes to write, worked out past [`SEGMENTS_FLOOR`].
    limit: Option<usize>,
}

impl Writer<'_> {
    /// Makes room for `bytes` more, or says why there is none.
    fn room(&mut self, bytes: usize) -> Option<()> {
        let total = self.to.len().saturating_add(bytes);
        if total > SEGMENTS_FLOOR {
            // Four times the bytes: the buffer can grow to twice what is written, and the geometry
            // read from it, with heights and measures, takes up to twice as much too.
            let limit = *self.limit.get_or_insert_with(|| crate::memory::planned(SEGMENTS_FLOOR, SEGMENTS_CEILING, 4));
            if total > limit {
                let limit = limit >> 20;
                self.stopped = Some(crate::DataError::Format(format!(
                    "a feature with curves takes more than {limit} MiB as straight segments; split it, or store it without curves"
                )));
                return None;
            }
        }
        if self.to.try_reserve(bytes).is_err() {
            self.stopped = Some(crate::DataError::Format("not enough memory for the curves of a feature".into()));
        }
        self.stopped.is_none().then_some(())
    }

    /// The head of a geometry of type `ty` with the dimensions of `h`, little-endian.
    fn head(&mut self, ty: u32, h: Head) -> Option<()> {
        self.room(5)?;
        self.to.push(1);
        self.to.extend((ty + 1000 * u32::from(h.z) + 2000 * u32::from(h.m)).to_le_bytes());
        Some(())
    }

    fn count(&mut self, n: usize) -> Option<()> {
        self.room(4)?;
        self.to.extend(u32::try_from(n).ok()?.to_le_bytes());
        Some(())
    }

    /// [`Reader::each_part`], stopped by Cancel.
    fn each_part(&mut self, h: Head, each: &mut impl FnMut(&mut Vec<u8>, Part)) -> Option<()> {
        let Self { from, to, parts, stopped, .. } = self;
        from.each_part(h, &mut None, &mut |part| {
            *parts += 1;
            if parts.is_multiple_of(4096)
                && let Err(why) = crate::progress::check()
            {
                *stopped = Some(why);
                return None;
            }
            each(to, part);
            Some(())
        })
    }

    /// The vertices of the line or curve whose head `h` was read, after their count.
    fn run(&mut self, h: Head) -> Option<()> {
        let start = self.from.pos;
        let mut n = 0usize;
        self.each_part(h, &mut |_, part| n = n.saturating_add(part.steps as usize))?;
        self.room(n.saturating_mul(h.dims * 8).saturating_add(4))?;
        self.count(n)?;
        self.from.pos = start;
        let mut curved = false;
        self.each_part(h, &mut |to, part| {
            curved |= part.sweep != 0.0;
            for v in part.vertices() {
                let values = [Some(v.at.x), Some(v.at.y), v.z, v.m];
                values.into_iter().flatten().for_each(|value| to.extend(value.to_le_bytes()));
            }
        })?;
        self.curved |= curved;
        Some(())
    }

    fn geometry(&mut self, depth: usize) -> Option<()> {
        if depth > MAX_DEPTH {
            return None;
        }
        let start = self.from.pos;
        let h = self.from.head()?;
        match h.ty {
            8 | 9 => {
                self.head(2, h)?;
                self.run(h)
            }
            10 => {
                let rings = self.from.count(h, 5)?;
                self.head(3, h)?;
                self.count(rings)?;
                for _ in 0..rings {
                    let ring = self.from.head()?;
                    if (ring.z, ring.m) != (h.z, h.m) {
                        return None;
                    }
                    self.run(ring)?;
                }
                Some(())
            }
            7 | 11 | 12 => {
                let members = self.from.count(h, 5)?;
                // A multicurve becomes a multilinestring, and a multisurface a multipolygon.
                self.head(if h.ty == 7 { 7 } else { h.ty - 6 }, h)?;
                self.count(members)?;
                for _ in 0..members {
                    self.from.member(h.ty)?;
                    self.geometry(depth + 1)?;
                }
                Some(())
            }
            _ => {
                // Without curves: copied as it is.
                self.from.pos = start;
                self.from.empty(depth)?;
                let whole = self.from.b.get(start..self.from.pos)?;
                self.room(whole.len())?;
                self.to.extend_from_slice(whole);
                Some(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wkb::{decode, decode_workspace, has_zm, shape, shape_workspace, stored_extent};
    use crate::{Geometry, Shape};

    /// WKB of the type `ty` holding `body`, in the byte order `little`.
    fn of(ty: u32, count: usize, body: &[u8], little: bool) -> Vec<u8> {
        let n = count as u32;
        let [ty, n] = if little { [ty.to_le_bytes(), n.to_le_bytes()] } else { [ty.to_be_bytes(), n.to_be_bytes()] };
        [&[u8::from(little)][..], &ty, &n, body].concat()
    }

    /// A line (2) or circular string (8), with `N` numbers a vertex.
    fn run<const N: usize>(ty: u32, vertices: &[[f64; N]], little: bool) -> Vec<u8> {
        let number = |v: &f64| if little { v.to_le_bytes() } else { v.to_be_bytes() };
        of(ty, vertices.len(), &vertices.as_flattened().iter().flat_map(number).collect::<Vec<_>>(), little)
    }

    fn group(ty: u32, members: &[Vec<u8>]) -> Vec<u8> {
        of(ty, members.len(), &members.concat(), true)
    }

    fn read(bytes: &[u8]) -> (Shape, bool) {
        let Straight { bytes, curved, .. } = straight(bytes).unwrap().unwrap();
        (shape(decode(&bytes).unwrap(), &bytes).unwrap().0, curved)
    }

    fn line(bytes: &[u8]) -> Vec<Coord> {
        match read(bytes).0.geometry() {
            Geometry::Line(parts) if parts.len() == 1 => parts[0].clone(),
            g => panic!("{g:?}"),
        }
    }

    const HALF: [[f64; 2]; 3] = [[0.0, 0.0], [5.0, 5.0], [10.0, 0.0]];

    #[test]
    fn an_arc_is_drawn_with_32_segments_a_quarter() {
        let (x, y) = (500_000.0, 4_100_000.0);
        for (points, centre, radius, vertices) in [
            (HALF, [5.0, 0.0], 5.0, 65),
            ([[1.0, 0.0], [0.0, 1.0], [0.0, -1.0]], [0.0, 0.0], 1.0, 97),
            // Shallow: 2 m of rise over 100 m.
            ([[x, y], [x + 50.0, y + 2.0], [x + 100.0, y]], [x + 50.0, y - 624.0], 626.0, 5),
            // Whole circles, closed exactly and but for rounding.
            ([[x, y], [x + 10.0, y], [x, y]], [x + 5.0, y], 5.0, 129),
            ([[x, y], [x + 10.0, y], [x - 1e-9, y + 1e-9]], [x + 5.0, y], 5.0, 129),
        ] {
            for little in [true, false] {
                let arc = line(&run(8, &points, little));
                assert_eq!(arc.len(), vertices, "{points:?}");
                assert!(arc.iter().all(|c| ((c.x - centre[0]).hypot(c.y - centre[1]) - radius).abs() < 1e-8), "{arc:?}");
                assert!(points.iter().all(|&[x, y]| arc.contains(&Coord::new(x, y))), "its own points are kept: {arc:?}");
                assert!(vertices < 129 || (arc[32].y > y) != (arc[96].y > y), "a circle has two sides: {arc:?}");
            }
        }
    }

    #[test]
    fn points_in_a_line_are_read_as_they_are() {
        for points in [
            [[0.0, 0.0], [5.0, 5.0], [3.0, 3.0]],
            // In a line but for rounding, then three points closer together than rounding.
            [[500_000.1, 4_100_000.7], [500_010.1, 4_100_010.700_000_001], [500_005.1, 4_100_005.7]],
            [[2.0, 2.0], [2.0, 2.000_000_000_000_000_4], [2.000_000_000_000_000_4, 2.0]],
        ] {
            let bytes = run(8, &points, true);
            assert_eq!(line(&bytes), points.map(|[x, y]| Coord::new(x, y)));
            assert!(!read(&bytes).1, "nothing is lost: {points:?}");
        }
        // A millimetre off a line of 100 m is an arc.
        assert!(read(&run(8, &[[500_000.0, 4_100_000.0], [500_050.0, 4_100_000.001], [500_100.0, 4_100_000.0]], true)).1);
    }

    #[test]
    fn an_arc_read_backwards_has_the_same_vertices() {
        for i in 0..100 {
            let i = f64::from(i);
            let mut arc = [[500_000.1 + i, 4_100_000.7], [500_013.3 + i / 7.0, 4_100_020.9 - i / 3.0], [500_040.2, 4_100_001.3 + i / 13.0]];
            let mut there = line(&run(8, &arc, true));
            arc.reverse();
            there.reverse();
            assert_eq!(line(&run(8, &arc, true)), there, "{arc:?}");
        }
    }

    /// The vertex where two parts meet is given once, unless they differ in it by rounding or height.
    #[test]
    fn a_compound_curve_joins_its_parts() {
        let around = |start: [f64; 2]| group(9, &[run(2, &[[-5.0, 0.0], start], true), run(8, &HALF, false)]);
        for (start, vertices) in [([0.0, 0.0], 66), ([6e-17, -1e-16], 67)] {
            assert_eq!(line(&around(start)).len(), vertices, "{start:?}");
        }
        for (end, start, vertices) in [(1.0, 1.0, 3), (1.0, 2.0, 4), (f64::NAN, f64::NAN, 3)] {
            let parts = [run(1002, &[[0.0, 0.0, 1.0], [5.0, 0.0, end]], true), run(1002, &[[5.0, 0.0, start], [9.0, 0.0, 3.0]], true)];
            assert_eq!(line(&of(1009, 2, &parts.concat(), true)).len(), vertices, "{end}, {start}");
        }
    }

    #[test]
    fn curve_polygons_and_multipart_curves_are_read() {
        let sizes = |bytes: &[u8]| match read(bytes).0.geometry() {
            Geometry::Line(lines) => vec![lines.iter().map(Vec::len).collect::<Vec<_>>()],
            Geometry::Polygon(polygons) => polygons.iter().map(|p| p.iter().map(Vec::len).collect()).collect(),
            g => panic!("{g:?}"),
        };
        let two_arcs = [[0.0, 0.0], [5.0, 5.0], [10.0, 0.0], [15.0, -5.0], [20.0, 0.0]];
        assert_eq!(sizes(&group(11, &[run(8, &two_arcs, true), run(2, &HALF, true)])), [[129, 3]]);
        let square = run(2, &[[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, -1.0]], true);
        let ringed = group(10, &[run(8, &[[5.0, 0.0], [-5.0, 0.0], [5.0, 0.0]], true), square.clone()]);
        let plain = of(3, 1, &square[5..], true);
        assert_eq!(sizes(&group(12, &[ringed.clone(), plain.clone()])), [vec![129, 4], vec![4]]);
        assert_eq!(sizes(&group(7, &[plain, group(7, &[ringed])])), [vec![4], vec![129, 4]], "in nested collections");
    }

    #[test]
    fn heights_and_measures_are_interpolated_along_an_arc() {
        let arc = [[0.0, 0.0, 100.0, 1.0], [5.0, 5.0, 132.0, 2.0], [10.0, 0.0, 132.0, f64::NAN]];
        let (_, zm) = read(&run(3008, &arc, true)).0.into_parts();
        let zm = zm.unwrap();
        let (z, m) = (zm.z().unwrap(), zm.m().unwrap());
        assert_eq!((z[0], z[1], z[32], z[64], m[16], m[32]), (100.0, 101.0, 132.0, 132.0, 1.5, 2.0));
        assert!(m[33].is_nan() && m[64].is_nan());
    }

    /// Heights given by the flags of extended WKB beside a coordinate system's number, and by a
    /// member alone, at any depth.
    #[test]
    fn curves_of_extended_wkb_and_of_members_keep_their_heights() {
        let iso = run(1008, &[[0.0, 0.0, 1.0], [5.0, 5.0, 2.0], [10.0, 0.0, 3.0]], true);
        let head = [&[1][..], &(0x8000_0000u32 | 0x2000_0000 | 8).to_le_bytes(), &4326u32.to_le_bytes()].concat();
        for bytes in [&[&head, &iso[5..]].concat(), &group(11, std::slice::from_ref(&iso))] {
            assert!(has_zm(bytes));
            let (_, zm) = read(bytes).0.into_parts();
            assert_eq!(zm.unwrap().z().map(|z| (z.len(), z[32])), Some((65, 2.0)));
        }
        assert!(!has_zm(&group(11, &[run(8, &HALF, true)])));
        // A curve polygon's ring is two levels deeper than a decode counts.
        let ring = group(9, &[run(8, &HALF, true), run(2, &[[10.0, 0.0], [0.0, 0.0]], true)]);
        let deep = (1..MAX_DEPTH).fold(group(7, &[group(10, &[ring]), iso]), |g, _| group(7, &[g]));
        assert!(straight(&deep).unwrap().is_some() && has_zm(&deep));
    }

    #[test]
    fn the_box_of_a_curve_holds_its_segments() {
        // Three quarters of a circle reach farther left than any of the points they are given by.
        let arc = run(8, &[[1.0, 0.0], [0.0, 1.0], [0.0, -1.0]], true);
        let e = stored_extent(&arc).unwrap();
        assert!((e.min_x + 1.0).abs() < 1e-12 && (e.max_x, e.min_y, e.max_y) == (1.0, -1.0, 1.0), "{e:?}");
        let far = run(2, &[[50.0, 3.0], [60.0, 90.0]], false);
        let ring = group(9, &[arc.clone(), run(2, &[[0.0, -1.0], [1.0, 0.0]], true)]);
        let surface = group(12, &[group(10, &[ring])]);
        for bytes in [group(11, &[arc, far]), group(7, std::slice::from_ref(&surface)), surface] {
            assert_eq!(stored_extent(&bytes), Some(read(&bytes).0.geometry().extent()), "{bytes:?}");
        }
    }

    #[test]
    fn polygons_are_alike_but_for_rounding_alone() {
        let ring = |x: f64| [[500_000.0, 0.0], [500_010.0, 0.0], [x, 10.0]].map(|[x, y]| Coord::new(x, y)).to_vec();
        let polygon = |ring| Geometry::Polygon(vec![vec![ring]]);
        let one = polygon(ring(500_005.0));
        assert!(alike(&one, &polygon(ring(500_005.000_000_001))));
        assert!(!alike(&one, &polygon(ring(500_005.001))), "a millimetre");
        assert!(!alike(&one, &polygon(ring(500_005.0)[..2].to_vec())), "a vertex fewer");
    }

    #[test]
    fn malformed_curves_are_refused() {
        let half = run(8, &HALF, true);
        // Heads alone, each a collection of one: read without a limit, they overflow the stack.
        let nested = [1, 7, 0, 0, 0, 1, 0, 0, 0].repeat(100_000);
        for (what, bytes) in [
            ("a huge count", [&half[..5], &u32::MAX.to_le_bytes(), &half[9..]].concat()),
            ("an even number of points", [run(8, &HALF[..2], true), vec![0; 16]].concat()),
            ("an arc of one point", group(9, &[run(8, &HALF[..1], true), run(2, &HALF[..2], true)])),
            ("a line of one point", group(9, &[run(2, &HALF[..1], true), run(2, &HALF[..2], true)])),
            ("a coordinate that isn't a number", run(8, &[[0.0, 0.0], [f64::NAN, 1.0], [2.0, 0.0]], true)),
            ("coordinates too large", run(8, &[[0.0, 0.0], [1e154, 1e150], [2e154, 0.0]], true)),
            ("a polygon in a compound curve", group(9, &[group(10, std::slice::from_ref(&half))])),
            ("a polygon in a multicurve", group(11, &[group(10, std::slice::from_ref(&half))])),
            ("a line in a multisurface", group(12, std::slice::from_ref(&half))),
            ("a curve in a multilinestring", group(5, std::slice::from_ref(&half))),
            ("a gap", group(9, &[half.clone(), run(2, &[[10.0, 0.001], [20.0, 0.0]], true)])),
            ("a part with other dimensions", group(9, &[run(3008, &[[0.0; 4]; 3], true)])),
            ("a ring with other dimensions", group(10, &[run(1008, &[[0.0; 3]; 3], true)])),
            ("a hole of one point", group(10, &[half.clone(), run(2, &HALF[..1], true)])),
            ("a member cut short", group(11, &[half.clone(), vec![1, 8]])),
            ("nested collections", nested.clone()),
            ("nested collections after a curve", group(7, &[half.clone(), nested])),
        ] {
            assert!(straight(&bytes).unwrap().is_none_or(|s| decode(&s.bytes).is_none()), "{what}");
            assert_eq!(stored_extent(&bytes), None, "{what}");
        }
    }

    /// The limit is for all the parts of a feature together.
    #[test]
    fn segments_past_the_limit_are_an_error() {
        // Circles whose segments take 9 MiB.
        let part = run(8, &[&[[0.0, 0.0], [1.0, 0.0]].repeat((9 << 20) / (128 * 16))[..], &[[0.0, 0.0]]].concat(), true);
        for (parts, fits) in [(1, true), (2, false)] {
            let bytes = group(11, &vec![part.clone(); parts]);
            let mut writer =
                Writer { from: Reader::new(&bytes), to: Vec::new(), curved: false, parts: 0, stopped: None, limit: Some(17 << 20) };
            assert_eq!(writer.geometry(0).is_some(), fits);
            assert_eq!(writer.stopped.is_some_and(|why| why.to_string().contains("more than 17 MiB")), !fits);
        }
    }

    /// A read plans for the segments, which take far more than the bytes they are given by. Without
    /// curves, there is no copy.
    #[test]
    fn the_workspace_counts_the_segments() {
        let half = run(8, &HALF, true);
        assert_eq!(straight(&run(2, &HALF, true)).unwrap().unwrap().held(), 0);
        let tall = run(3008, &[[0.0, 0.0, 1.0, 1.0], [5.0, 5.0, 2.0, 2.0], [10.0, 0.0, 3.0, 3.0]], true);
        for bytes in [group(10, std::slice::from_ref(&half)), group(7, &[tall, group(11, &[half])])] {
            let copy = straight(&bytes).unwrap().unwrap().bytes.into_owned();
            assert!(decode_workspace(&bytes) >= copy.len() + decode_workspace(&copy), "{bytes:?}");
            assert!(shape_workspace(&bytes) >= copy.len() + shape_workspace(&copy), "{bytes:?}");
        }
    }
}
