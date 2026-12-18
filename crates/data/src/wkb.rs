//! Well-known binary (WKB) geometry: the encoding GeoParquet and GeoPackage store geometry in.
//!
//! Reads ISO WKB (2D, Z, M, ZM) and PostGIS extended WKB (Z/M/SRID flags); Z and M are dropped.
//! The input is hostile: every count is checked against the bytes left, nesting is bounded and a
//! malformed geometry is `None`, never a panic.

use crate::{Geometry, GeometryType};
use rustgis_geom::{Coord, Extent};

/// Deepest nesting accepted (a collection of collections of …).
const MAX_DEPTH: usize = 8;

/// Decodes a WKB geometry. `None` when it is malformed, empty or of an unsupported type.
pub fn decode(bytes: &[u8]) -> Option<Geometry> {
    decode_with_empty(bytes).flatten()
}

/// Tells an empty geometry from unreadable WKB: `Some(None)` only for a well-formed geometry
/// with no coordinates at all (an empty point, line, polygon or collection, which has no
/// location), and `None` for malformed WKB and for a degenerate shape that has coordinates but
/// can't be used (a one-vertex line, a ring of fewer than three points, a non-finite coordinate,
/// a collection with no usable member).
pub(crate) fn decode_with_empty(bytes: &[u8]) -> Option<Option<Geometry>> {
    match (Reader { b: bytes, pos: 0 }).geometry(0)? {
        Some(g) => Some(Some(g)),
        None => Reader { b: bytes, pos: 0 }.empty(0).filter(|empty| *empty).map(|_| None),
    }
}

/// Upper bound on a decode's buffers, obtained from the same counts as the decoder without
/// allocating coordinates. Includes the compound geometry's members and their merge workspace.
/// A malformed record may allocate the containers it reached before being rejected.
pub(crate) fn decode_workspace(bytes: &[u8]) -> usize {
    let mut reader = Reader { b: bytes, pos: 0 };
    let mut allocated = 0;
    let _ = reader.measure(0, &mut allocated);
    allocated
}

/// Encodes a geometry as ISO WKB (2D, little-endian).
pub fn encode(g: &Geometry) -> Vec<u8> {
    let mut out = Vec::with_capacity(wkb_size(g));
    let head = |out: &mut Vec<u8>, ty: u32| {
        out.push(1);
        out.extend_from_slice(&ty.to_le_bytes());
    };
    let count = |out: &mut Vec<u8>, n: usize| out.extend_from_slice(&(u32::try_from(n).unwrap_or(u32::MAX)).to_le_bytes());
    let coord = |out: &mut Vec<u8>, c: &Coord| {
        out.extend_from_slice(&c.x.to_le_bytes());
        out.extend_from_slice(&c.y.to_le_bytes());
    };
    let ring = |out: &mut Vec<u8>, r: &[Coord]| {
        count(out, r.len());
        r.iter().for_each(|c| coord(out, c));
    };
    match g {
        Geometry::Point(c) => {
            head(&mut out, 1);
            coord(&mut out, c);
        }
        Geometry::MultiPoint(v) => {
            head(&mut out, 4);
            count(&mut out, v.len());
            for c in v {
                head(&mut out, 1);
                coord(&mut out, c);
            }
        }
        Geometry::Line(parts) => {
            head(&mut out, 5);
            count(&mut out, parts.len());
            for p in parts {
                head(&mut out, 2);
                ring(&mut out, p);
            }
        }
        Geometry::Polygon(polys) => {
            head(&mut out, 6);
            count(&mut out, polys.len());
            for rings in polys {
                head(&mut out, 3);
                count(&mut out, rings.len());
                rings.iter().for_each(|r| ring(&mut out, r));
            }
        }
    }
    out
}

/// Encodes a geometry only when it fits a single-type ISO WKB column.
pub fn encode_single(g: &Geometry) -> Option<Vec<u8>> {
    let (ty, count) = match g {
        Geometry::Point(_) => return Some(encode(g)),
        Geometry::MultiPoint(v) if v.len() == 1 => return v.first().map(|c| encode(&Geometry::Point(*c))),
        Geometry::Line(p) if p.len() == 1 => (2_u32, p.first()?.len()),
        Geometry::Polygon(p) if p.len() == 1 => (3_u32, p.first()?.len()),
        _ => return None,
    };
    let mut out = Vec::with_capacity(wkb_size(g).checked_sub(9)?);
    out.push(1);
    out.extend_from_slice(&ty.to_le_bytes());
    out.extend_from_slice(&u32::try_from(count).ok()?.to_le_bytes());
    match g {
        Geometry::Line(p) => {
            for c in p.first()? {
                out.extend_from_slice(&c.x.to_le_bytes());
                out.extend_from_slice(&c.y.to_le_bytes());
            }
        }
        Geometry::Polygon(p) => {
            for r in p.first()? {
                out.extend_from_slice(&u32::try_from(r.len()).ok()?.to_le_bytes());
                for c in r {
                    out.extend_from_slice(&c.x.to_le_bytes());
                    out.extend_from_slice(&c.y.to_le_bytes());
                }
            }
        }
        _ => return None,
    }
    Some(out)
}

/// Whether a WKB header carries Z or M dimensions.
pub fn has_zm(bytes: &[u8]) -> bool {
    let Some(raw) = bytes.get(1..5).and_then(|b| <[u8; 4]>::try_from(b).ok()) else { return false };
    let ty = match bytes.first() {
        Some(0) => u32::from_be_bytes(raw),
        Some(1) => u32::from_le_bytes(raw),
        _ => return false,
    };
    ty & 0xC000_0000 != 0 || (ty & 0x0FFF_FFFF) / 1000 > 0
}

/// Whether [`decode`] kept in `kept` only some members of a multipart geometry or a collection: it
/// keeps those of the first usable one's kind (points, lines or polygons), and none that is unusable
/// (a line of one vertex). A polygon that lost an unusable hole counts too.
pub(crate) fn drops_members(bytes: &[u8], kept: &Geometry) -> bool {
    let parts = match kept {
        Geometry::Point(_) => 1,
        Geometry::MultiPoint(v) => v.len(),
        Geometry::Line(v) => v.len(),
        Geometry::Polygon(v) => v.len(),
    };
    let read = || Reader { b: bytes, pos: 0 };
    let mut root = read();
    let Some(h) = root.head() else { return false };
    // A geometry that kept them all, as nearly every one does, isn't decoded again.
    let some = match (h.ty, kept) {
        (7, _) => true,
        (3 | 6, Geometry::Polygon(polygons)) => read().filled_rings(0) != Some(polygons.iter().map(Vec::len).sum::<usize>()),
        (4..=6, _) => root.count(h, 5) != Some(parts),
        _ => false,
    };
    some && read().kinds(0).is_some_and(|kinds| kinds.count_ones() > 1 || kinds & UNUSABLE != 0)
}

/// [`decode`], with whether it kept only some of the geometry's parts ([`drops_members`]).
pub(crate) fn decode_parts(bytes: &[u8]) -> Option<(Geometry, bool)> {
    decode(bytes).map(|g| {
        let part = drops_members(bytes, &g);
        (g, part)
    })
}

/// The members of a geometry that [`decode`] leaves out as they aren't of the kind it kept (`kept`
/// is what it kept), as one geometry of each other kind (points, lines, polygons), and whether any
/// part is still left out: one that can't be used ([`UNUSABLE`]), or one a multipart geometry of
/// another kind holds, counted by its parts. `None` when malformed.
pub(crate) fn other_kinds(bytes: &[u8], kept: &Geometry) -> Option<(Vec<Geometry>, bool)> {
    let mut members = Vec::new();
    Reader { b: bytes, pos: 0 }.members(0, &mut members)?;
    let mut others = Vec::new();
    for kind in [GeometryType::Point, GeometryType::Polyline, GeometryType::Polygon] {
        let (of_kind, rest) = members.into_iter().partition(|g| g.kind() == kind);
        members = rest;
        if kind != kept.kind() {
            others.extend(merge(of_kind));
        }
    }
    let given = others.iter().chain([kept]).map(part_count).sum::<usize>();
    let unusable = Reader { b: bytes, pos: 0 }.kinds(0)? & UNUSABLE != 0;
    Some((others, unusable || given < Reader { b: bytes, pos: 0 }.parts(0)?))
}

/// How many points, lines or polygons `g` holds.
fn part_count(g: &Geometry) -> usize {
    match g {
        Geometry::Point(_) => 1,
        Geometry::MultiPoint(v) => v.len(),
        Geometry::Line(v) => v.len(),
        Geometry::Polygon(v) => v.len(),
    }
}

/// The box around every coordinate stored for a geometry [`decode`] reads, with those of the parts
/// it doesn't keep ([`drops_members`]), as a spatial index of the stored geometry holds it.
pub(crate) fn stored_extent(bytes: &[u8]) -> Option<Extent> {
    let (kept, part) = decode_parts(bytes)?;
    if !part {
        return Some(kept.extent());
    }
    let mut all = Extent::EMPTY;
    Reader { b: bytes, pos: 0 }.expand(0, &mut all)?;
    Some(all)
}

/// Encoded width: 16 bytes per coordinate, 4 per count and 5 per geometry head.
pub(crate) fn wkb_size(g: &Geometry) -> usize {
    let ring = |r: &[Coord]| 4 + 16 * r.len();
    match g {
        Geometry::Point(_) => 5 + 16,
        Geometry::MultiPoint(v) => 5 + 4 + v.len() * (5 + 16),
        Geometry::Line(parts) => 5 + 4 + parts.iter().map(|p| 5 + ring(p)).sum::<usize>(),
        Geometry::Polygon(polys) => 5 + 4 + polys.iter().map(|p| 5 + 4 + p.iter().map(|r| ring(r)).sum::<usize>()).sum::<usize>(),
    }
}

/// One field of a coordinate chunk; `None` when the chunk is too short.
#[inline]
fn f64_at(ch: &[u8], off: usize, little: bool) -> Option<f64> {
    let a: [u8; 8] = ch.get(off..off + 8)?.try_into().ok()?;
    Some(if little { f64::from_le_bytes(a) } else { f64::from_be_bytes(a) })
}

/// The bit [`Reader::kinds`] gives for a member, or a polygon's hole, that holds coordinates and is
/// left out.
const UNUSABLE: u8 = 8;

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}

#[derive(Clone, Copy)]
struct Head {
    little: bool,
    ty: u32,
    dims: usize,
}

impl Reader<'_> {
    fn left(&self) -> usize {
        self.b.len().saturating_sub(self.pos)
    }

    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let s = self.b.get(self.pos..self.pos.checked_add(N)?)?;
        self.pos += N;
        s.try_into().ok()
    }

    fn u32(&mut self, little: bool) -> Option<u32> {
        let a = self.take::<4>()?;
        Some(if little { u32::from_le_bytes(a) } else { u32::from_be_bytes(a) })
    }

    fn f64(&mut self, little: bool) -> Option<f64> {
        let a = self.take::<8>()?;
        Some(if little { f64::from_le_bytes(a) } else { f64::from_be_bytes(a) })
    }

    fn head(&mut self) -> Option<Head> {
        let little = match self.take::<1>()? {
            [0] => false,
            [1] => true,
            _ => return None,
        };
        let raw = self.u32(little)?;
        // Extended WKB: flags in the high bits, then an optional SRID.
        let (mut z, mut m) = (raw & 0x8000_0000 != 0, raw & 0x4000_0000 != 0);
        if raw & 0x2000_0000 != 0 {
            self.u32(little)?;
        }
        let mut ty = raw & 0x0FFF_FFFF;
        // ISO WKB: thousands carry the dimensions.
        match ty / 1000 {
            0 => {}
            1 => z = true,
            2 => m = true,
            3 => (z, m) = (true, true),
            _ => return None,
        }
        ty %= 1000;
        Some(Head { little, ty, dims: 2 + usize::from(z) + usize::from(m) })
    }

    /// A count of items each at least `min_bytes` long, rejected when it can't fit.
    fn count(&mut self, h: Head, min_bytes: usize) -> Option<usize> {
        let n = usize::try_from(self.u32(h.little)?).ok()?;
        (n.checked_mul(min_bytes)? <= self.left()).then_some(n)
    }

    fn measure(&mut self, depth: usize, allocated: &mut usize) -> Option<usize> {
        use crate::memory::allocation_block as block;

        if depth > MAX_DEPTH {
            return None;
        }
        let h = self.head()?;
        let mut add = |bytes| *allocated = allocated.saturating_add(block(bytes));
        match h.ty {
            1 => {
                self.pos = self.pos.checked_add(h.dims * 8)?;
                (self.pos <= self.b.len()).then_some(1)
            }
            2 => {
                self.measure_coords(h, &mut add)?;
                add(size_of::<Vec<Coord>>());
                Some(1)
            }
            3 => {
                let rings = self.count(h, 4)?;
                add(rings.saturating_mul(size_of::<Vec<Coord>>()));
                for _ in 0..rings {
                    self.measure_coords(h, &mut add)?;
                }
                add(size_of::<Vec<Vec<Coord>>>());
                Some(1)
            }
            4..=7 => {
                let n = self.count(h, 5)?;
                // Geometries that happen to be empty need no merge slots. Plan for all members
                // being usable and include both allocations if the parts array has to grow.
                let capacity = if n > 1 << 16 { n.next_power_of_two().saturating_mul(2) } else { n };
                // A collection in another has its members join the outer one's, in an array that
                // may hold its old and new allocations at once as it grows.
                let capacity = if h.ty == 7 && depth > 0 { capacity.saturating_mul(3) } else { capacity };
                add(capacity.saturating_mul(size_of::<Geometry>()));
                let mut slots = 0usize;
                for _ in 0..n {
                    slots = slots.saturating_add(self.measure(depth + 1, allocated)?);
                }
                // The largest possible slot is a polygon or line's Vec. A geometric resize
                // may hold the old and new vector at once while the parts are still live.
                *allocated = allocated.saturating_add(block(slots.saturating_mul(size_of::<Vec<Coord>>()).saturating_mul(3)));
                Some(slots)
            }
            _ => None,
        }
    }

    fn measure_coords(&mut self, h: Head, add: &mut impl FnMut(usize)) -> Option<()> {
        let stride = h.dims * 8;
        let n = self.count(h, stride)?;
        self.pos += n * stride;
        add(n.saturating_mul(size_of::<Coord>()));
        Some(())
    }

    fn coord(&mut self, h: Head) -> Option<Coord> {
        let x = self.f64(h.little)?;
        let y = self.f64(h.little)?;
        for _ in 2..h.dims {
            self.f64(h.little)?;
        }
        Some(Coord::new(x, y))
    }

    /// A coordinate sequence, and whether every coordinate is finite. `None` when malformed.
    fn coords(&mut self, h: Head) -> Option<(Vec<Coord>, bool)> {
        let stride = h.dims * 8;
        let n = self.count(h, stride)?;
        let end = self.pos + n * stride;
        let run = self.b.get(self.pos..end)?;
        self.pos = end;
        let mut v = Vec::with_capacity(n);
        let mut finite = true;
        // The run is bounds-checked once; each chunk is exactly one coordinate.
        for ch in run.chunks_exact(stride) {
            let c = Coord::new(f64_at(ch, 0, h.little)?, f64_at(ch, 8, h.little)?);
            finite &= c.is_finite();
            v.push(c);
        }
        Some((v, finite))
    }

    /// A polygon's rings: `Some(None)` when its exterior is unusable (fewer than three points or a
    /// non-finite one), so a hole is never taken for the exterior. Unusable holes are dropped.
    fn rings(&mut self, h: Head) -> Option<Option<Vec<Vec<Coord>>>> {
        let n = self.count(h, 4)?;
        let mut rings = Vec::with_capacity(n);
        let mut exterior_ok = true;
        // Every ring is read whatever it holds, so the reader ends up past the polygon.
        for i in 0..n {
            let (r, finite) = self.coords(h)?;
            let usable = finite && r.len() >= 3;
            if i == 0 {
                exterior_ok = usable;
            }
            if usable {
                rings.push(r);
            }
        }
        Some((exterior_ok && !rings.is_empty()).then_some(rings))
    }

    /// Whether the next geometry holds no coordinates: an empty point (NaN, NaN), a line or
    /// rings without points, or a collection whose members are all empty. `None` when malformed.
    fn empty(&mut self, depth: usize) -> Option<bool> {
        if depth > MAX_DEPTH {
            return None;
        }
        let h = self.head()?;
        match h.ty {
            1 => {
                let c = self.coord(h)?;
                Some(c.x.is_nan() && c.y.is_nan())
            }
            2 => Some(self.skip_coords(h)? == 0),
            3 => {
                let rings = self.count(h, 4)?;
                let mut points = 0usize;
                for _ in 0..rings {
                    points = points.saturating_add(self.skip_coords(h)?);
                }
                Some(points == 0)
            }
            4..=7 => {
                let n = self.count(h, 5)?;
                let mut all = true;
                // Every member is read, so a malformed one later still makes it malformed.
                for _ in 0..n {
                    all &= self.empty(depth + 1)?;
                }
                Some(all)
            }
            _ => None,
        }
    }

    /// The kinds of the next geometry's members, a bit each (points, lines, polygons, [`UNUSABLE`]),
    /// leaving out the empty ones. Nothing is allocated, as the geometry decoded is still held.
    /// `None` when malformed.
    fn kinds(&mut self, depth: usize) -> Option<u8> {
        if depth > MAX_DEPTH {
            return None;
        }
        let h = self.head()?;
        let mut kinds = 0;
        match h.ty {
            1 => {
                let c = self.coord(h)?;
                kinds = if c.is_finite() { 1 } else { UNUSABLE * u8::from(!(c.x.is_nan() && c.y.is_nan())) };
            }
            2 => {
                let (points, finite) = self.scan_coords(h)?;
                kinds = if finite && points >= 2 { 2 } else { UNUSABLE * u8::from(points > 0) };
            }
            3 => {
                let mut exterior = false;
                for i in 0..self.count(h, 4)? {
                    let (points, finite) = self.scan_coords(h)?;
                    let usable = finite && points >= 3;
                    exterior |= i == 0 && usable;
                    // Without its exterior, none of the polygon is kept.
                    kinds |= if usable && exterior { 4 } else { UNUSABLE * u8::from(points > 0) };
                }
            }
            4..=7 => {
                for _ in 0..self.count(h, 5)? {
                    kinds |= self.kinds(depth + 1)?;
                }
            }
            _ => return None,
        }
        Some(kinds)
    }

    /// How many usable points, lines and polygons the next geometry holds, in whatever it nests them.
    fn parts(&mut self, depth: usize) -> Option<usize> {
        if depth > MAX_DEPTH {
            return None;
        }
        let h = self.head()?;
        match h.ty {
            1 => Some(usize::from(self.coord(h)?.is_finite())),
            2 => {
                let (points, finite) = self.scan_coords(h)?;
                Some(usize::from(finite && points >= 2))
            }
            3 => {
                let mut exterior = false;
                for i in 0..self.count(h, 4)? {
                    let (points, finite) = self.scan_coords(h)?;
                    exterior |= i == 0 && finite && points >= 3;
                }
                Some(usize::from(exterior))
            }
            4..=7 => {
                let mut parts = 0usize;
                for _ in 0..self.count(h, 5)? {
                    parts = parts.saturating_add(self.parts(depth + 1)?);
                }
                Some(parts)
            }
            _ => None,
        }
    }

    /// Passes over a coordinate sequence, giving how many coordinates it held and whether every one
    /// is finite.
    fn scan_coords(&mut self, h: Head) -> Option<(usize, bool)> {
        let n = self.count(h, h.dims * 8)?;
        let mut finite = true;
        for _ in 0..n {
            finite &= self.coord(h)?.is_finite();
        }
        Some((n, finite))
    }

    /// Passes over a polygon or multipolygon, giving how many of its rings hold coordinates. `None`
    /// when malformed or of another type.
    fn filled_rings(&mut self, depth: usize) -> Option<usize> {
        if depth > MAX_DEPTH {
            return None;
        }
        let h = self.head()?;
        let mut filled = 0usize;
        match h.ty {
            3 => {
                for _ in 0..self.count(h, 4)? {
                    filled += usize::from(self.skip_coords(h)? > 0);
                }
            }
            6 => {
                for _ in 0..self.count(h, 5)? {
                    filled = filled.saturating_add(self.filled_rings(depth + 1)?);
                }
            }
            _ => return None,
        }
        Some(filled)
    }

    /// Grows `extent` by the next geometry's finite coordinates. `None` when malformed.
    fn expand(&mut self, depth: usize, extent: &mut Extent) -> Option<()> {
        if depth > MAX_DEPTH {
            return None;
        }
        let h = self.head()?;
        let runs = match h.ty {
            3 => self.count(h, 4)?,
            4..=7 => {
                for _ in 0..self.count(h, 5)? {
                    self.expand(depth + 1, extent)?;
                }
                0
            }
            1 | 2 => 1,
            _ => return None,
        };
        for _ in 0..runs {
            let n = if h.ty == 1 { 1 } else { self.count(h, h.dims * 8)? };
            for _ in 0..n {
                extent.expand(self.coord(h)?);
            }
        }
        Some(())
    }

    /// Passes over a coordinate sequence, giving how many coordinates it held.
    fn skip_coords(&mut self, h: Head) -> Option<usize> {
        let stride = h.dims * 8;
        let n = self.count(h, stride)?;
        self.pos = self.pos.checked_add(n.checked_mul(stride)?)?;
        (self.pos <= self.b.len()).then_some(n)
    }

    /// The next geometry: `None` when malformed (where the bytes after it start is unknown),
    /// `Some(None)` when it is well formed but empty or unusable.
    fn geometry(&mut self, depth: usize) -> Option<Option<Geometry>> {
        if depth > MAX_DEPTH {
            return None;
        }
        let h = self.head()?;
        match h.ty {
            1 => {
                let c = self.coord(h)?;
                // An empty point is NaN, NaN.
                Some(c.is_finite().then_some(Geometry::Point(c)))
            }
            2 => {
                let (line, finite) = self.coords(h)?;
                Some((finite && line.len() >= 2).then(|| Geometry::Line(vec![line])))
            }
            3 => Some(self.rings(h)?.map(|rings| Geometry::Polygon(vec![rings]))),
            4..=7 => {
                let n = self.count(h, 5)?;
                let mut parts = Vec::with_capacity(n.min(1 << 16));
                for _ in 0..n {
                    if h.ty == 7 {
                        self.members(depth + 1, &mut parts)?;
                    } else {
                        parts.extend(self.geometry(depth + 1)?);
                    }
                }
                Some(merge(parts))
            }
            _ => None,
        }
    }

    /// Adds the next geometry to `parts`, a collection's members one by one, so that a collection
    /// in another loses none of them to its own first kind. An empty or unusable one is skipped; a
    /// malformed one makes the whole geometry malformed (`None`), since where the next member starts
    /// is unknown.
    fn members(&mut self, depth: usize, parts: &mut Vec<Geometry>) -> Option<()> {
        if depth > MAX_DEPTH {
            return None;
        }
        let start = self.pos;
        let h = self.head()?;
        if h.ty == 7 {
            for _ in 0..self.count(h, 5)? {
                self.members(depth + 1, parts)?;
            }
        } else {
            self.pos = start;
            parts.extend(self.geometry(depth)?);
        }
        Some(())
    }
}

/// Merges the members of a multi-geometry or collection into one geometry of the first member's
/// kind; members of other kinds are dropped.
pub(crate) fn merge(mut parts: Vec<Geometry>) -> Option<Geometry> {
    if parts.len() == 1 {
        // A lone member needs no regrouping; a one-point multipoint still collapses.
        return match parts.pop()? {
            Geometry::MultiPoint(v) if v.len() == 1 => v.first().copied().map(Geometry::Point),
            g => Some(g),
        };
    }
    let first = parts.first()?.kind();
    let mut points = Vec::new();
    let mut lines = Vec::new();
    let mut polys = Vec::new();
    for g in parts.into_iter().filter(|g| g.kind() == first) {
        match g {
            Geometry::Point(c) => points.push(c),
            Geometry::MultiPoint(v) => points.extend(v),
            Geometry::Line(p) => lines.extend(p),
            Geometry::Polygon(p) => polys.extend(p),
        }
    }
    match first {
        crate::GeometryType::Point if points.len() == 1 => points.first().copied().map(Geometry::Point),
        crate::GeometryType::Point => Some(Geometry::MultiPoint(points)),
        crate::GeometryType::Polyline => Some(Geometry::Line(lines)),
        crate::GeometryType::Polygon => Some(Geometry::Polygon(polys)),
        crate::GeometryType::None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hole that can't be used (one with a coordinate that isn't a number) is a part left out, of
    /// a polygon by itself or in a collection; an empty one holds nothing to lose. The stored box
    /// takes in the parts left out.
    #[test]
    fn an_unusable_hole_is_a_dropped_part() {
        let c = Coord::new;
        let ring = vec![c(0.0, 0.0), c(9.0, 0.0), c(9.0, 9.0), c(0.0, 0.0)];
        let polygon = |hole: Vec<Coord>| encode(&Geometry::Polygon(vec![vec![ring.clone(), hole]]));
        let in_collection = |body: Vec<u8>| [vec![1, 7, 0, 0, 0, 1, 0, 0, 0], body].concat();
        let hole = vec![c(5.0, 1.0), c(6.0, 1.0), c(6.0, 2.0), c(5.0, 1.0)];
        let broken = vec![c(5.0, 1.0), c(f64::NAN, 1.0), c(6.0, 20.0), c(5.0, 1.0)];
        for (hole, rings, dropped, top) in [(hole, 2, false, 9.0), (vec![], 1, false, 9.0), (broken, 1, true, 20.0)] {
            // The member polygon alone starts after the multipolygon's nine bytes.
            let multi = polygon(hole);
            for body in [multi[9..].to_vec(), in_collection(multi[9..].to_vec()), in_collection(multi.clone()), multi] {
                let (kept, part) = decode_parts(&body).unwrap();
                assert!(matches!(&kept, Geometry::Polygon(p) if p.len() == 1 && p[0].len() == rings), "{kept:?}");
                assert_eq!(part, dropped, "{body:?}");
                assert_eq!(stored_extent(&body), Some(Extent::new(0.0, 0.0, 9.0, top)));
            }
        }
    }

    fn square() -> Geometry {
        let r = vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(1.0, 1.0), Coord::new(0.0, 0.0)];
        Geometry::Polygon(vec![vec![r]])
    }

    #[test]
    fn empty_geometry_is_told_from_a_degenerate_one() {
        let line = |points: &[(f64, f64)]| encode(&Geometry::Line(vec![points.iter().map(|&(x, y)| Coord::new(x, y)).collect()]));
        let nan = f64::NAN;
        // No coordinates: no location.
        assert_eq!(decode_with_empty(&line(&[])), Some(None));
        assert_eq!(decode_with_empty(&encode(&Geometry::Point(Coord::new(nan, nan)))), Some(None));
        assert_eq!(decode_with_empty(&encode(&Geometry::Polygon(vec![]))), Some(None));
        assert_eq!(decode_with_empty(&encode(&Geometry::MultiPoint(vec![]))), Some(None));
        // Coordinates that make no shape: unreadable.
        assert_eq!(decode_with_empty(&line(&[(1.0, 1.0)])), None);
        assert_eq!(decode_with_empty(&line(&[(1.0, 1.0), (nan, 2.0)])), None);
        assert_eq!(decode_with_empty(&encode(&Geometry::Point(Coord::new(1.0, nan)))), None);
        let thin = vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)];
        assert_eq!(decode_with_empty(&encode(&Geometry::Polygon(vec![vec![thin]]))), None);
        assert!(decode_with_empty(&line(&[(1.0, 1.0), (2.0, 2.0)])).is_some_and(|g| g.is_some()));
    }

    #[test]
    fn single_columns_keep_their_type_and_reject_multiple_parts() {
        let line = vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)];
        for (g, ty) in [(Geometry::Point(Coord::new(2.0, 3.0)), 1_u32), (Geometry::Line(vec![line.clone()]), 2), (square(), 3)] {
            let bytes = encode_single(&g).unwrap();
            assert_eq!(bytes.get(1..5), Some(ty.to_le_bytes().as_slice()));
            assert_eq!(decode(&bytes), Some(g));
        }
        let point = Coord::new(2.0, 3.0);
        assert_eq!(encode_single(&Geometry::MultiPoint(vec![point])), Some(encode(&Geometry::Point(point))));
        assert_eq!(encode_single(&Geometry::MultiPoint(vec![point, point])), None);
        assert_eq!(encode_single(&Geometry::Line(vec![line.clone(), line])), None);
        assert_eq!(encode_single(&Geometry::Polygon(vec![vec![], vec![]])), None);
    }

    #[test]
    fn dimension_headers_detect_iso_and_ewkb_in_both_byte_orders() {
        for (ty, expected) in
            [(1_u32, false), (1002, true), (2003, true), (3001, true), (0x8000_0001, true), (0x4000_0001, true), (0x2000_0001, false)]
        {
            for little in [false, true] {
                let mut bytes = vec![u8::from(little)];
                bytes.extend_from_slice(&if little { ty.to_le_bytes() } else { ty.to_be_bytes() });
                assert_eq!(has_zm(&bytes), expected);
                for n in 0..5 {
                    assert!(!has_zm(&bytes[..n]));
                }
            }
        }
        assert!(!has_zm(&[7, 255, 255, 255, 255]));
    }

    #[test]
    fn round_trips() {
        for g in [
            Geometry::Point(Coord::new(1.5, -2.0)),
            Geometry::MultiPoint(vec![Coord::new(1.0, 2.0), Coord::new(3.0, 4.0)]),
            Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)]]),
            Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)], vec![Coord::new(2.0, 2.0), Coord::new(3.0, 3.0)]]),
            square(),
            Geometry::Polygon(vec![vec![
                vec![Coord::new(0.0, 0.0), Coord::new(9.0, 0.0), Coord::new(9.0, 9.0), Coord::new(0.0, 0.0)],
                vec![Coord::new(1.0, 1.0), Coord::new(2.0, 1.0), Coord::new(2.0, 2.0), Coord::new(1.0, 1.0)],
            ]]),
            Geometry::Polygon(vec![
                vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(1.0, 1.0), Coord::new(0.0, 0.0)]],
                vec![vec![Coord::new(5.0, 5.0), Coord::new(6.0, 5.0), Coord::new(6.0, 6.0), Coord::new(5.0, 5.0)]],
            ]),
        ] {
            assert_eq!(encode(&g).len(), wkb_size(&g));
            assert_eq!(decode(&encode(&g)), Some(g));
        }
    }

    #[test]
    fn reads_big_endian_z_and_ewkb() {
        // Big-endian ISO PointZ (1001).
        let mut b = vec![0u8];
        b.extend_from_slice(&1001u32.to_be_bytes());
        for v in [3.0f64, 4.0, 99.0] {
            b.extend_from_slice(&v.to_be_bytes());
        }
        assert_eq!(decode(&b), Some(Geometry::Point(Coord::new(3.0, 4.0))));
        // EWKB point with Z and an SRID.
        let mut e = vec![1u8];
        e.extend_from_slice(&(1u32 | 0x8000_0000 | 0x2000_0000).to_le_bytes());
        e.extend_from_slice(&4326u32.to_le_bytes());
        for v in [5.0f64, 6.0, 7.0] {
            e.extend_from_slice(&v.to_le_bytes());
        }
        assert_eq!(decode(&e), Some(Geometry::Point(Coord::new(5.0, 6.0))));
    }

    #[test]
    fn a_bad_exterior_ring_drops_the_polygon_not_promotes_a_hole() {
        let ring = |pts: &[(f64, f64)]| pts.iter().map(|&(x, y)| Coord::new(x, y)).collect::<Vec<_>>();
        let hole = ring(&[(1.0, 1.0), (2.0, 1.0), (2.0, 2.0), (1.0, 1.0)]);
        // An exterior of two points, then a hole.
        let g = Geometry::Polygon(vec![vec![ring(&[(0.0, 0.0), (9.0, 0.0)]), hole.clone()]]);
        assert_eq!(decode(&encode(&g)), None);
        // A NaN vertex in the exterior.
        let g = Geometry::Polygon(vec![vec![ring(&[(0.0, 0.0), (f64::NAN, 0.0), (9.0, 9.0), (0.0, 0.0)]), hole.clone()]]);
        assert_eq!(decode(&encode(&g)), None);
        // A short hole is dropped, the polygon kept.
        let outer = ring(&[(0.0, 0.0), (9.0, 0.0), (9.0, 9.0), (0.0, 0.0)]);
        let g = Geometry::Polygon(vec![vec![outer.clone(), ring(&[(1.0, 1.0)]), hole.clone()]]);
        assert_eq!(decode(&encode(&g)), Some(Geometry::Polygon(vec![vec![outer, hole]])));
    }

    #[test]
    fn hostile_input_is_none() {
        assert_eq!(decode(&[]), None);
        assert_eq!(decode(&[7]), None);
        // A line claiming four billion points.
        let mut b = vec![1u8];
        b.extend_from_slice(&2u32.to_le_bytes());
        b.extend_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(decode(&b), None);
        // Deep nesting of collections.
        let mut deep = Vec::new();
        for _ in 0..64 {
            deep.push(1u8);
            deep.extend_from_slice(&7u32.to_le_bytes());
            deep.extend_from_slice(&1u32.to_le_bytes());
        }
        assert_eq!(decode(&deep), None);
        // Every truncation of a valid polygon.
        let full = encode(&square());
        for n in 0..full.len() {
            let _ = decode(&full[..n]);
        }
        // A multipolygon whose second member is truncated mid-ring is malformed as a whole.
        let two = encode(&Geometry::Polygon(vec![
            vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(1.0, 1.0), Coord::new(0.0, 0.0)]],
            vec![vec![Coord::new(5.0, 5.0), Coord::new(6.0, 5.0), Coord::new(6.0, 6.0), Coord::new(5.0, 5.0)]],
        ]));
        assert!(decode(&two).is_some());
        assert_eq!(decode(&two[..two.len() - 20]), None);
        // An empty point.
        let mut p = vec![1u8];
        p.extend_from_slice(&1u32.to_le_bytes());
        p.extend_from_slice(&f64::NAN.to_le_bytes());
        p.extend_from_slice(&f64::NAN.to_le_bytes());
        assert_eq!(decode(&p), None);
    }

    /// A multipoint that wrongly holds collections keeps its first member and is said to lose the
    /// rest, by a read that takes every type too: the line inside is in none of its rows.
    #[test]
    fn a_multipoint_of_collections_says_what_it_loses() {
        let multi = |ty: u8, members: &[Vec<u8>]| {
            let mut body = vec![1, ty, 0, 0, 0, members.len() as u8, 0, 0, 0];
            body.extend(members.concat());
            body
        };
        let point = |x: f64| encode(&Geometry::Point(Coord::new(x, 1.0)));
        let line = encode(&Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)]]));
        let body = multi(4, &[multi(7, &[point(1.0)]), multi(7, &[line, point(2.0)]), point(f64::NAN)]);
        let (kept, part) = decode_parts(&body).unwrap();
        assert_eq!(kept.kind(), GeometryType::Point);
        assert!(part);
        assert_eq!(other_kinds(&body, &kept), Some((Vec::new(), true)));
        // A point lost in a multipoint is said, though another point and the line are kept.
        let line_at = |y: f64| encode(&Geometry::Line(vec![vec![Coord::new(0.0, y), Coord::new(1.0, y)]]));
        let body = multi(7, &[point(1.0), multi(4, &[multi(7, &[line_at(0.0), point(2.0)])]), line_at(3.0)]);
        let (kept, part) = decode_parts(&body).unwrap();
        assert!(part);
        let (others, lost) = other_kinds(&body, &kept).unwrap();
        assert_eq!((others.len(), lost), (1, true));
        // A collection whose parts are all given loses nothing.
        let body = multi(7, &[point(1.0), line_at(0.0), point(2.0)]);
        let (kept, _) = decode_parts(&body).unwrap();
        assert_eq!(other_kinds(&body, &kept).map(|(o, lost)| (o.len(), lost)), Some((1, false)));
    }
}
