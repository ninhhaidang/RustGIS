//! Well-known binary (WKB) geometry: the encoding GeoParquet and GeoPackage store geometry in.
//!
//! Reads ISO WKB (2D, Z, M, ZM) and PostGIS extended WKB (Z/M/SRID flags): [`decode`] in x and y
//! alone, [`shape`] with the heights and measures of the vertices kept.
//! The input is hostile: every count is checked against the bytes left, nesting is bounded and a
//! malformed geometry is `None`, never a panic.

use crate::source::GeometryLost;
use crate::{Geometry, GeometryType, Shape, Zm};
use rustgis_geom::{Coord, Extent};

mod curves;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use curves::alike;
pub(crate) use curves::{Straight, Vertex, arc, has_curve, straight};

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
    match Reader::new(bytes).geometry(0)? {
        Some(g) => Some(Some(g)),
        None => Reader::new(bytes).empty(0).filter(|empty| *empty).map(|_| None),
    }
}

/// Whether a geometry is well formed and has no coordinates, a curve type included.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn is_empty(bytes: &[u8]) -> bool {
    Reader::new(bytes).empty(0) == Some(true)
}

/// A stored geometry with its heights and measures, its curves as straight segments, and what it
/// lost. `None` when it can't be read, and an error when there is no memory for it or the run is
/// cancelled.
pub(crate) fn read(bytes: &[u8]) -> crate::Result<Option<(Shape, GeometryLost)>> {
    let Some(plain) = straight(bytes)? else { return Ok(None) };
    let Some((geometry, part)) = decode_parts(&plain.bytes) else { return Ok(None) };
    let (shape, infinite) = shape(geometry, &plain.bytes)?;
    Ok(Some((shape, GeometryLost { part, infinite, curved: plain.curved, curve_type: plain.curve_type })))
}

/// `geometry`, which [`decode`] read from `bytes`, with the heights and measures `bytes` gives its
/// vertices, and whether `bytes` has an infinite one, for the caller to say
/// ([`crate::loss::Notes::count_infinite_zm`]). One that isn't a number (NaN or infinite) is none,
/// and a geometry whose every height is none has no heights, likewise measures. An error when there
/// is no memory for them.
pub(crate) fn shape(geometry: Geometry, bytes: &[u8]) -> crate::Result<(Shape, bool)> {
    if !has_zm(bytes) {
        return Ok((Shape::flat(geometry), false));
    }
    let mut reader = Reader::of_values(bytes);
    // It reads as it did for `geometry`, so only the lists can fail.
    let shape = reader.geometry(0).flatten().and_then(|values| shape_of(geometry, values)).ok_or_else(no_memory_for_zm)?;
    Ok((shape, reader.infinite))
}

/// Why a feature can't be read or written: there is no memory for its heights and measures.
pub(crate) fn no_memory_for_zm() -> crate::DataError {
    crate::DataError::Format("not enough memory for the heights and measures of a feature".into())
}

/// `geometry` with the heights and measures in `values`: the geometry read again by
/// [`Reader::of_values`], so of the same vertices, each holding its height as x and measure as y.
fn shape_of(geometry: Geometry, values: Geometry) -> Option<Shape> {
    let (mut has_z, mut has_m) = (false, false);
    values.for_each_coord(|v| {
        has_z |= !v.x.is_nan();
        has_m |= !v.y.is_nan();
    });
    if !has_z && !has_m {
        return Some(Shape::flat(geometry));
    }
    // One list of both, as [`Zm`] holds them: [`shape_workspace`] counts no more.
    let mut list = Vec::new();
    list.try_reserve_exact(values.coord_count().saturating_mul(usize::from(has_z) + usize::from(has_m))).ok()?;
    if has_z {
        values.for_each_coord(|v| list.push(v.x));
    }
    if has_m {
        values.for_each_coord(|v| list.push(v.y));
    }
    drop(values);
    Shape::try_with_zm(geometry, Zm::of_list(list, has_z, has_m)?).ok().flatten()
}

/// [`decode_workspace`] of a decode and of the heights and measures [`shape`] then reads: the
/// geometry again, and a list of each.
pub(crate) fn shape_workspace(bytes: &[u8]) -> usize {
    let decoded = decode_workspace(bytes);
    if has_zm(bytes) { decoded.saturating_mul(3).saturating_add(crate::memory::allocation_block(64)) } else { decoded }
}

/// Fast O(1) upper bound on [`shape_workspace`] from the WKB header and slice length alone.
#[cfg(any(not(target_arch = "wasm32"), test))]
pub(crate) fn shape_workspace_bound(bytes: &[u8]) -> usize {
    let decoded = decode_workspace_bound(bytes);
    if has_zm(bytes) { decoded.saturating_mul(3).saturating_add(crate::memory::allocation_block(64)) } else { decoded }
}

/// Upper bound on a decode's buffers, obtained from the same counts as the decoder without
/// allocating coordinates. Includes the compound geometry's members and their merge workspace, and
/// for one with curves its copy without them ([`straight`]).
/// A malformed record may allocate the containers it reached before being rejected.
pub(crate) fn decode_workspace(bytes: &[u8]) -> usize {
    let mut reader = Reader::new(bytes);
    let mut allocated = 0;
    let _ = reader.measure(0, &mut allocated);
    if curves::has_curve(bytes) { allocated.saturating_add(copy_room(bytes.len())) } else { allocated }
}

/// The room to copy `bytes` into a buffer that grows: its old and new allocations at once.
fn copy_room(bytes: usize) -> usize {
    crate::memory::allocation_block(bytes.saturating_mul(3))
}

/// Fast O(1) upper bound on [`decode_workspace`] from the WKB header and slice length alone, so
/// callers with ample workspace skip a full pre-scan of every row. It doesn't hold for WKB with
/// curves, as the length doesn't tell how many segments they take.
#[cfg(any(not(target_arch = "wasm32"), test))]
pub(crate) fn decode_workspace_bound(bytes: &[u8]) -> usize {
    use crate::memory::allocation_block as block;

    const BLOCK_PAD: usize = 32;
    let mut reader = Reader::new(bytes);
    let Some(h) = reader.head() else { return 0 };
    match h.ty {
        1 => 0,
        2 => {
            let Some(n) = reader.count(h, h.dims * 8) else { return 0 };
            block(n.saturating_mul(size_of::<Coord>())).saturating_add(block(size_of::<Vec<Coord>>()))
        }
        3 => {
            let Some(rings) = reader.count(h, 4) else { return 0 };
            let rem = reader.left();
            let ring_vec = block(rings.saturating_mul(size_of::<Vec<Coord>>()));
            // Each non-empty ring consumes 4 + n * stride bytes (stride >= size_of::<Coord>()),
            // so total coord payload is <= rem and each non-empty ring adds <= BLOCK_PAD overhead.
            let coords = rem.saturating_add((rem / (4 + h.dims * 8)).saturating_mul(BLOCK_PAD));
            ring_vec.saturating_add(coords).saturating_add(block(size_of::<Vec<Vec<Coord>>>()))
        }
        4..=7 => {
            let Some(n0) = reader.count(h, 5) else { return 0 };
            let rem = reader.left();
            let root_cap = if n0 > 1 << 16 { n0.checked_next_power_of_two().unwrap_or(usize::MAX).saturating_mul(2) } else { n0 };
            let root_parts = block(root_cap.saturating_mul(size_of::<Geometry>()));
            if n0 == 0 {
                return root_parts;
            }
            // At each nested depth 1..=MAX_DEPTH, completed children (>= 9 B each) and at most one
            // aborted node (n * 5 <= bytes left) satisfy sum(n) <= rem / 5. When rem / 5 <= 2^16,
            // no container crosses the 2^16 growth threshold.
            let max_members = rem / 5;
            let growth = if max_members > 1 << 16 { 4 } else { 1 };
            let nested_parts = MAX_DEPTH
                .saturating_mul(3)
                .saturating_mul(growth)
                .saturating_mul(max_members)
                .saturating_mul(size_of::<Geometry>())
                .saturating_add((rem / 9).saturating_mul(BLOCK_PAD));
            // Completed leaves consume >= 9 bytes each; at each depth 0..MAX_DEPTH, total merge
            // slots across disjoint containers is <= rem / 9.
            let leaves = rem / 9;
            let merge_slots = MAX_DEPTH
                .saturating_mul(leaves)
                .saturating_mul(size_of::<Vec<Coord>>().saturating_mul(3))
                .saturating_add(leaves.saturating_add(1).saturating_mul(BLOCK_PAD));
            // Leaf allocations across the whole buffer: polygon ring vectors (sum(rings) <= rem / 4),
            // coord buffers (<= rem plus BLOCK_PAD per >= 20 B non-empty run), and outer Vecs.
            let leaf_rings = (rem / 4).saturating_mul(size_of::<Vec<Coord>>()).saturating_add(leaves.saturating_mul(BLOCK_PAD));
            let leaf_coords = rem.saturating_add((rem / 20).saturating_mul(BLOCK_PAD));
            let leaf_outer = leaves.saturating_mul(block(size_of::<Vec<Coord>>()));
            root_parts
                .saturating_add(nested_parts)
                .saturating_add(merge_slots)
                .saturating_add(leaf_rings)
                .saturating_add(leaf_coords)
                .saturating_add(leaf_outer)
        }
        _ => 0,
    }
}

/// [`decode_workspace_bound`] when it already fits in `available`, otherwise the exact
/// [`decode_workspace`] scan so rows near the budget are never refused on an overestimate.
#[cfg(any(not(target_arch = "wasm32"), test))]
pub(crate) fn decode_workspace_within(bytes: &[u8], available: usize) -> usize {
    let bound = decode_workspace_bound(bytes);
    if bound <= available { bound } else { decode_workspace(bytes) }
}

/// Encodes a geometry as ISO WKB (2D, little-endian).
pub fn encode(g: &Geometry) -> Vec<u8> {
    encode_with(g, None)
}

/// Encodes a geometry as ISO WKB (little-endian) with the heights and measures `zm` of its
/// vertices: Z, M or ZM as `zm` has them, NaN for a vertex without one, and 2D without `zm`.
pub(crate) fn encode_with(g: &Geometry, zm: Option<&Zm>) -> Vec<u8> {
    let mut out = Vec::with_capacity(wkb_size(g, zm));
    encode_into(g, zm, &mut out, false);
    out
}

/// Appends [`encode_with`]'s ISO WKB bytes directly onto `out`.
pub(crate) fn encode_with_into(g: &Geometry, zm: Option<&Zm>, out: &mut Vec<u8>) {
    out.reserve(wkb_size(g, zm));
    encode_into(g, zm, out, false);
}

/// The geometry's fingerprint ([`crate::subject::Fingerprint`]): XXH3-128 over its ISO WKB (2D,
/// little-endian) with every zero written as +0.0 and every NaN as one quiet NaN, so equal shapes
/// have equal fingerprints however their coordinates were computed. A missing geometry hashes as
/// an empty geometry collection. The bytes are streamed into the hasher through a small buffer on
/// the stack, never written out whole: hashing allocates nothing, whatever the geometry's size.
pub fn fingerprint(g: Option<&Geometry>) -> u128 {
    let mut sink = Hashing {
        hasher: twox_hash::xxhash3_128::RawHasher::new(twox_hash::xxhash3_128::SecretBuffer::default()),
        buffer: [0; 512],
        len: 0,
    };
    match g {
        Some(g) => encode_into(g, None, &mut sink, true),
        // ISO WKB for an empty GeometryCollection, little-endian.
        None => sink.put(&[1, 7, 0, 0, 0, 0, 0, 0, 0]),
    }
    sink.flush();
    sink.hasher.finish_128()
}

/// Where [`encode_into`] writes its bytes.
trait Sink {
    fn put(&mut self, bytes: &[u8]);
}

impl Sink for Vec<u8> {
    fn put(&mut self, bytes: &[u8]) {
        self.extend_from_slice(bytes);
    }
}

/// Bytes streamed into XXH3-128 a buffer at a time: the same digest as hashing them all at once.
struct Hashing {
    hasher: twox_hash::xxhash3_128::RawHasher<&'static [u8; twox_hash::xxhash3_128::DEFAULT_SECRET_LENGTH]>,
    buffer: [u8; 512],
    len: usize,
}

impl Hashing {
    fn flush(&mut self) {
        if let Some(full) = self.buffer.get(..self.len) {
            self.hasher.write(full);
        }
        self.len = 0;
    }
}

impl Sink for Hashing {
    fn put(&mut self, bytes: &[u8]) {
        if self.len + bytes.len() > self.buffer.len() {
            self.flush();
        }
        match self.buffer.get_mut(self.len..self.len + bytes.len()) {
            Some(room) => {
                room.copy_from_slice(bytes);
                self.len += bytes.len();
            }
            None => self.hasher.write(bytes),
        }
    }
}

/// [`encode_with`] into `out`; `canonical` writes -0.0 as 0.0 and every NaN as one ([`fingerprint`]).
fn encode_into(g: &Geometry, zm: Option<&Zm>, out: &mut impl Sink, canonical: bool) {
    let mut to = Encoder { out, canonical, z: zm.and_then(Zm::z), m: zm.and_then(Zm::m), at: 0 };
    match g {
        Geometry::Point(c) => {
            to.head(1);
            to.coord(c);
        }
        Geometry::MultiPoint(v) => {
            to.head(4);
            to.count(v.len());
            for c in v {
                to.head(1);
                to.coord(c);
            }
        }
        Geometry::Line(parts) => {
            to.head(5);
            to.count(parts.len());
            for p in parts {
                to.head(2);
                to.ring(p);
            }
        }
        Geometry::Polygon(polys) => {
            to.head(6);
            to.count(polys.len());
            for rings in polys {
                to.head(3);
                to.count(rings.len());
                rings.iter().for_each(|r| to.ring(r));
            }
        }
    }
}

/// Writes a geometry's parts, each vertex with its height and measure when there are any.
struct Encoder<'a, S> {
    out: &'a mut S,
    canonical: bool,
    z: Option<&'a [f64]>,
    m: Option<&'a [f64]>,
    /// The vertex next written, by its place in the geometry.
    at: usize,
}

impl<S: Sink> Encoder<'_, S> {
    /// The byte order and the type `ty`, its thousands the dimensions.
    fn head(&mut self, ty: u32) {
        let dims = 1000 * u32::from(self.z.is_some()) + 2000 * u32::from(self.m.is_some());
        self.out.put(&[1]);
        self.out.put(&(ty + dims).to_le_bytes());
    }

    fn count(&mut self, n: usize) {
        self.out.put(&(u32::try_from(n).unwrap_or(u32::MAX)).to_le_bytes());
    }

    fn number(&mut self, n: f64) {
        let bits = match () {
            _ if self.canonical && n == 0.0 => 0,
            _ if self.canonical && n.is_nan() => f64::NAN.to_bits(),
            _ => n.to_bits(),
        };
        self.out.put(&bits.to_le_bytes());
    }

    fn coord(&mut self, c: &Coord) {
        self.number(c.x);
        self.number(c.y);
        for values in [self.z, self.m].into_iter().flatten() {
            self.number(values.get(self.at).copied().unwrap_or(f64::NAN));
        }
        self.at += 1;
    }

    fn ring(&mut self, r: &[Coord]) {
        self.count(r.len());
        r.iter().for_each(|c| self.coord(c));
    }
}

/// Encodes a geometry only when it fits a single-type ISO WKB column.
pub fn encode_single(g: &Geometry) -> Option<Vec<u8>> {
    encode_single_with(g, None)
}

/// [`encode_single`] with the heights and measures of its vertices, as [`encode_with`] writes them.
pub(crate) fn encode_single_with(g: &Geometry, zm: Option<&Zm>) -> Option<Vec<u8>> {
    let parts = match g {
        Geometry::Point(_) => return Some(encode_with(g, zm)),
        Geometry::MultiPoint(v) => v.len(),
        Geometry::Line(p) => p.len(),
        Geometry::Polygon(p) => p.len(),
    };
    if parts != 1 {
        return None;
    }
    // A multipart geometry is its header (byte order, type, number of parts), then each part whole.
    let mut out = encode_with(g, zm);
    out.drain(..9);
    Some(out)
}

/// The type a WKB header gives, its flags and dimensions included.
fn header_type(bytes: &[u8]) -> Option<u32> {
    let raw = <[u8; 4]>::try_from(bytes.get(1..5)?).ok()?;
    match bytes.first() {
        Some(0) => Some(u32::from_be_bytes(raw)),
        Some(1) => Some(u32::from_le_bytes(raw)),
        _ => None,
    }
}

/// Whether a WKB geometry carries Z or M dimensions: by its header, or by a member's when it is a
/// multipart geometry or a collection whose own header says x and y alone.
pub fn has_zm(bytes: &[u8]) -> bool {
    header_type(bytes).is_some_and(|ty| {
        ty & 0xC000_0000 != 0
            || (ty & 0x0FFF_FFFF) / 1000 > 0
            || matches!(ty & 0x0FFF_FFFF, 4..=7 | 11 | 12 | 15 | 16) && Reader::new(bytes).any_head(0, &|h| h.z || h.m) == Some(true)
    })
}

/// The type a WKB header gives, without its dimensions: 1 a point to 7 a collection.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn type_code(bytes: &[u8]) -> Option<u32> {
    header_type(bytes).map(|ty| (ty & 0x0FFF_FFFF) % 1000)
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
    let read = || Reader::new(bytes);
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
/// another kind holds, counted by its parts. With `zm`, each with the heights and measures of its
/// vertices, an infinite one none ([`shape`] tells of those of every member). `None` when
/// malformed.
pub(crate) fn other_kinds(bytes: &[u8], kept: &Geometry, zm: bool) -> crate::Result<Option<(Vec<Shape>, bool)>> {
    let of_kind = |mut reader: Reader<'_>| {
        let mut members = Vec::new();
        reader.members(0, &mut members)?;
        let mut others = Vec::new();
        for kind in [GeometryType::Point, GeometryType::Polyline, GeometryType::Polygon] {
            let (of_kind, rest) = members.into_iter().partition(|g: &Geometry| g.kind() == kind);
            members = rest;
            if kind != kept.kind() {
                others.extend(merge(of_kind));
            }
        }
        Some(others)
    };
    let Some(others) = of_kind(Reader::new(bytes)) else { return Ok(None) };
    let (Some(kinds), Some(parts)) = (Reader::new(bytes).kinds(0), Reader::new(bytes).parts(0)) else { return Ok(None) };
    let given = others.iter().chain([kept]).map(part_count).sum::<usize>();
    let unusable = kinds & UNUSABLE != 0;
    let others = if zm && has_zm(bytes) {
        // It reads as it did for `others`, so only the lists can fail, as in [`shape`].
        let values = of_kind(Reader::of_values(bytes)).filter(|values| values.len() == others.len()).ok_or_else(no_memory_for_zm)?;
        others.into_iter().zip(values).map(|(g, values)| shape_of(g, values)).collect::<Option<_>>().ok_or_else(no_memory_for_zm)?
    } else {
        others.into_iter().map(Shape::flat).collect()
    };
    Ok(Some((others, unusable || given < parts)))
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
/// it doesn't keep ([`drops_members`]), as a spatial index of the stored geometry holds it. A curve's
/// is that of its segments, measured without holding them, so that a curve too large to read has one.
/// `None` when it can't be read.
pub(crate) fn stored_extent(bytes: &[u8]) -> Option<Extent> {
    let mut all = Extent::EMPTY;
    Reader::new(bytes).expand(0, &mut all)?.then_some(all)
}

/// Encoded width: 16 bytes per coordinate, 4 per count and 5 per geometry head.
pub(crate) fn wkb_size(g: &Geometry, zm: Option<&Zm>) -> usize {
    let ring = |r: &[Coord]| 4 + 16 * r.len();
    let flat = match g {
        Geometry::Point(_) => 5 + 16,
        Geometry::MultiPoint(v) => 5 + 4 + v.len() * (5 + 16),
        Geometry::Line(parts) => 5 + 4 + parts.iter().map(|p| 5 + ring(p)).sum::<usize>(),
        Geometry::Polygon(polys) => 5 + 4 + polys.iter().map(|p| 5 + 4 + p.iter().map(|r| ring(r)).sum::<usize>()).sum::<usize>(),
    };
    let values = |list: Option<&[f64]>| list.map_or(0, size_of_val::<[f64]>);
    zm.map_or(flat, |zm| flat + values(zm.z()) + values(zm.m()))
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
    /// Read each vertex's height and measure in place of its x and y ([`Reader::of_values`]).
    values: bool,
    /// Whether one of those heights and measures was infinite.
    infinite: bool,
}

#[derive(Clone, Copy)]
struct Head {
    little: bool,
    ty: u32,
    dims: usize,
    z: bool,
    m: bool,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { b: bytes, pos: 0, values: false, infinite: false }
    }

    /// A reader whose geometries hold, for each vertex they keep, its height as x and its measure
    /// as y, NaN for one it hasn't. What it keeps is chosen by the vertices' own places, as
    /// [`Reader::new`]'s is, so both give geometries laid out alike.
    fn of_values(bytes: &'a [u8]) -> Self {
        Self { b: bytes, pos: 0, values: true, infinite: false }
    }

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
        ty = match ty % 1000 {
            // A polyhedral surface or a TIN is laid out as a multipolygon, and a triangle as a polygon.
            15 | 16 => 6,
            17 => 3,
            ty => ty,
        };
        Some(Head { little, ty, dims: 2 + usize::from(z) + usize::from(m), z, m })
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
            8 | 9 => {
                self.measure_curve(h, &mut add)?;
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
            10 => {
                let rings = self.count(h, 5)?;
                add(rings.saturating_mul(size_of::<Vec<Coord>>()));
                for _ in 0..rings {
                    let ring = self.head()?;
                    self.measure_curve(ring, &mut add)?;
                }
                add(size_of::<Vec<Vec<Coord>>>());
                Some(1)
            }
            4..=7 | 11 | 12 => {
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

    /// [`Self::measure_coords`] of a curve as segments, and of their copy.
    fn measure_curve(&mut self, h: Head, add: &mut impl FnMut(usize)) -> Option<()> {
        let n = self.vertices(h)?;
        add(n.saturating_mul(size_of::<Coord>()));
        add(copy_room(n.saturating_mul(h.dims * 8)));
        Some(())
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

    /// The height and measure, as x and y, of the vertex in `ch`; NaN for one it hasn't or that
    /// isn't a number, noting an infinite one ([`Reader::infinite`]).
    fn values_at(&mut self, ch: &[u8], h: Head) -> Coord {
        let mut at = |has: bool, off: usize| {
            let value = has.then(|| f64_at(ch, off, h.little)).flatten();
            self.infinite |= value.is_some_and(f64::is_infinite);
            value.filter(|v| v.is_finite()).unwrap_or(f64::NAN)
        };
        Coord::new(at(h.z, 16), at(h.m, if h.z { 24 } else { 16 }))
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
            v.push(if self.values { self.values_at(ch, h) } else { c });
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
            2 | 8 => Some(self.skip_coords(h)? == 0),
            3 => {
                let rings = self.count(h, 4)?;
                let mut points = 0usize;
                for _ in 0..rings {
                    points = points.saturating_add(self.skip_coords(h)?);
                }
                Some(points == 0)
            }
            4..=7 | 9..=12 => {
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

    /// Whether `wanted` holds for the head of the next geometry or of any of its members. Members are
    /// read past by their counts, their coordinates unread. `None` when malformed before such a head.
    fn any_head(&mut self, depth: usize, wanted: &impl Fn(Head) -> bool) -> Option<bool> {
        // A curve polygon's rings and their parts are two levels a decode doesn't count.
        if depth > MAX_DEPTH + 2 {
            return None;
        }
        let h = self.head()?;
        if wanted(h) {
            return Some(true);
        }
        match h.ty {
            1 => {
                self.coord(h)?;
            }
            2 | 8 => {
                self.skip_coords(h)?;
            }
            3 => {
                for _ in 0..self.count(h, 4)? {
                    self.skip_coords(h)?;
                }
            }
            4..=7 | 9..=12 => {
                for _ in 0..self.count(h, 5)? {
                    if self.any_head(depth + 1, wanted)? {
                        return Some(true);
                    }
                }
            }
            _ => return None,
        }
        Some(false)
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

    /// Grows `extent` by the next geometry's finite coordinates, a curve's as segments, and gives whether
    /// [`decode`] keeps any of its parts. `None` when malformed.
    fn expand(&mut self, depth: usize, extent: &mut Extent) -> Option<bool> {
        if depth > MAX_DEPTH {
            return None;
        }
        let h = self.head()?;
        let mut kept = false;
        match h.ty {
            1 => {
                let c = self.coord(h)?;
                extent.expand(c);
                kept = c.is_finite();
            }
            2 | 8 | 9 => {
                let (points, finite) = self.expand_run(h, extent)?;
                kept = finite && points >= 2;
            }
            3 => {
                for i in 0..self.count(h, 4)? {
                    let (points, finite) = self.expand_run(Head { ty: 2, ..h }, extent)?;
                    kept |= i == 0 && finite && points >= 3;
                }
            }
            10 => {
                for i in 0..self.count(h, 5)? {
                    let ring = self.head()?;
                    let (points, finite) = self.expand_run(ring, extent)?;
                    // [`straight`] refuses both.
                    if (ring.z, ring.m) != (h.z, h.m) || points == 1 {
                        return None;
                    }
                    kept |= i == 0 && finite && points >= 3;
                }
            }
            4..=7 | 11 | 12 => {
                for _ in 0..self.count(h, 5)? {
                    self.member(h.ty)?;
                    kept |= self.expand(depth + 1, extent)?;
                }
            }
            _ => return None,
        }
        Some(kept)
    }

    /// [`Self::expand`] of a line or curve whose head `h` was read: how many vertices it has as segments,
    /// and whether every one is finite.
    fn expand_run(&mut self, h: Head, extent: &mut Extent) -> Option<(usize, bool)> {
        let (mut points, mut finite) = (0usize, true);
        let mut add = |c: Coord| {
            extent.expand(c);
            points += 1;
            finite &= c.is_finite();
        };
        // `each_vertex` refuses a line of one vertex, which [`Self::geometry`] only leaves out.
        if h.ty == 2 {
            for _ in 0..self.count(h, h.dims * 8)? {
                add(self.coord(h)?);
            }
        } else {
            self.each_vertex(h, &mut add)?;
        }
        Some((points, finite))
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
                let start = self.pos;
                let c = self.coord(h)?;
                let kept = if self.values { self.values_at(self.b.get(start..self.pos)?, h) } else { c };
                // An empty point is NaN, NaN.
                Some(c.is_finite().then_some(Geometry::Point(kept)))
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

    /// A TIN and a polyhedral surface read as a multipolygon, and a triangle as a polygon, with their
    /// heights and measures.
    #[test]
    fn surfaces_of_faces_are_polygons() {
        let face = |ty: u32| {
            let mut b = vec![1];
            b.extend((3000 + ty).to_le_bytes());
            b.extend([1u32, 4].map(u32::to_le_bytes).concat());
            for [x, y, z, m] in [[0.0, 0.0, 0.0, 9.0], [0.0, 1.0, -2.0, 8.0], [1.0, 1.0, 3.0, 7.0], [0.0, 0.0, 0.0, 9.0]] {
                b.extend([x, y, z, m].map(f64::to_le_bytes).concat());
            }
            b
        };
        let of_faces = |ty: u32, face: Vec<u8>| {
            let mut b = vec![1];
            b.extend((3000 + ty).to_le_bytes());
            b.extend(1u32.to_le_bytes());
            b.extend(face);
            b
        };
        // One whose own header says x and y alone, as a multipolygon's may.
        let mut flat_header = of_faces(16, face(17));
        flat_header[1..5].copy_from_slice(&16u32.to_le_bytes());
        // A TIN's faces are triangles, a polyhedral surface's polygons.
        for bytes in [face(17), of_faces(16, face(17)), of_faces(15, face(3)), flat_header] {
            let geometry = decode(&bytes).unwrap();
            assert_eq!(geometry, decode(&face(3)).unwrap());
            let (shape, infinite) = shape(geometry, &bytes).unwrap();
            let zm = shape.zm().unwrap();
            assert_eq!(zm.z(), Some(&[0.0, -2.0, 3.0, 0.0][..]));
            assert_eq!((zm.m(), infinite), (Some(&[9.0, 8.0, 7.0, 9.0][..]), false));
        }
    }

    /// A fingerprint streamed into the hasher is the digest of the canonical WKB hashed at once,
    /// for geometries smaller than the hasher's buffer and many times larger than the stream's.
    #[test]
    fn a_streamed_fingerprint_is_the_one_shot_digest() {
        let c = Coord::new;
        let ring = |n: usize| (0..n).map(|i| c(i as f64, -0.0)).chain([c(0.0, f64::NAN)]).collect::<Vec<_>>();
        for g in [
            Geometry::Point(c(-0.0, 1.0)),
            Geometry::Line(vec![ring(3)]),
            Geometry::Polygon(vec![vec![ring(14)], vec![ring(31), ring(1)]]),
            Geometry::Polygon(vec![vec![ring(5_000)]]),
            Geometry::MultiPoint(ring(700)),
        ] {
            let mut canonical = Vec::new();
            encode_into(&g, None, &mut canonical, true);
            assert_eq!(fingerprint(Some(&g)), twox_hash::xxhash3_128::Hasher::oneshot(&canonical), "{} bytes", canonical.len());
        }
        assert_eq!(fingerprint(None), twox_hash::xxhash3_128::Hasher::oneshot(&[1, 7, 0, 0, 0, 0, 0, 0, 0]));
    }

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
        // Coordinates that make no shape: unreadable, so without a box.
        let thin = vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)];
        let hole = vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(1.0, 1.0), Coord::new(0.0, 0.0)];
        for bytes in [
            line(&[(1.0, 1.0)]),
            line(&[(1.0, 1.0), (nan, 2.0)]),
            encode(&Geometry::Point(Coord::new(1.0, nan))),
            encode(&Geometry::Polygon(vec![vec![thin, hole]])),
        ] {
            assert_eq!((decode_with_empty(&bytes), stored_extent(&bytes)), (None, None), "{bytes:?}");
        }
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

    /// A collection or multipart geometry whose header says x and y alone keeps the heights its
    /// members have, however deep, and a member without any has none.
    #[test]
    fn members_with_heights_keep_them_under_a_flat_header() {
        let point = |ty: u32, numbers: &[f64]| {
            let mut out = vec![1];
            out.extend(ty.to_le_bytes());
            numbers.iter().for_each(|n| out.extend(n.to_le_bytes()));
            out
        };
        let holding = |ty: u32, members: &[Vec<u8>]| {
            let mut out = vec![1];
            out.extend(ty.to_le_bytes());
            out.extend((members.len() as u32).to_le_bytes());
            out.extend(members.concat());
            out
        };
        let (flat, tall) = (point(1, &[1.0, 2.0]), point(1001, &[3.0, 4.0, 5.0]));
        for bytes in [
            holding(7, &[flat.clone(), tall.clone()]),
            holding(4, &[flat.clone(), tall.clone()]),
            holding(7, &[holding(4, &[flat.clone(), tall])]),
        ] {
            assert!(has_zm(&bytes));
            let (shape, infinite) = shape(decode(&bytes).unwrap(), &bytes).unwrap();
            assert!(!infinite);
            let z = shape.zm().and_then(Zm::z).unwrap();
            assert!(z.len() == 2 && z[0].is_nan() && z[1] == 5.0, "{z:?}");
        }
        assert!(!has_zm(&holding(7, &[flat.clone(), flat])));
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
            assert_eq!(encode(&g).len(), wkb_size(&g, None));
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
        assert_eq!(other_kinds(&body, &kept, true).unwrap(), Some((Vec::new(), true)));
        // A point lost in a multipoint is said, though another point and the line are kept.
        let line_at = |y: f64| encode(&Geometry::Line(vec![vec![Coord::new(0.0, y), Coord::new(1.0, y)]]));
        let body = multi(7, &[point(1.0), multi(4, &[multi(7, &[line_at(0.0), point(2.0)])]), line_at(3.0)]);
        let (kept, part) = decode_parts(&body).unwrap();
        assert!(part);
        let (others, lost) = other_kinds(&body, &kept, true).unwrap().unwrap();
        assert_eq!((others.len(), lost), (1, true));
        // A collection whose parts are all given loses nothing.
        let body = multi(7, &[point(1.0), line_at(0.0), point(2.0)]);
        let (kept, _) = decode_parts(&body).unwrap();
        assert_eq!(other_kinds(&body, &kept, true).unwrap().map(|(o, lost)| (o.len(), lost)), Some((1, false)));
    }

    /// The O(1) header-and-length workspace bound never underestimates `decode_workspace` across
    /// valid, extended, nested and adversarial WKB, and `decode_workspace_within` falls back to the
    /// exact scan when the bound exceeds what is left.
    #[test]
    fn decode_workspace_bound_covers_every_geometry_and_falls_back_near_budget() {
        let c = Coord::new;
        let line = vec![c(0.0, 0.0), c(1.0, 1.0), c(2.0, 0.0)];
        let ring = vec![c(0.0, 0.0), c(9.0, 0.0), c(9.0, 9.0), c(0.0, 0.0)];
        let hole = vec![c(1.0, 1.0), c(2.0, 1.0), c(2.0, 2.0), c(1.0, 1.0)];
        let multi = |ty: u32, members: &[Vec<u8>]| {
            let mut b = vec![1u8];
            b.extend_from_slice(&ty.to_le_bytes());
            b.extend_from_slice(&(members.len() as u32).to_le_bytes());
            for m in members {
                b.extend_from_slice(m);
            }
            b
        };
        let point = encode(&Geometry::Point(c(1.0, 2.0)));
        let line_single = encode_single(&Geometry::Line(vec![line.clone()])).unwrap();
        let poly_single = encode_single(&Geometry::Polygon(vec![vec![ring.clone(), hole.clone()]])).unwrap();
        let multi_point = encode(&Geometry::MultiPoint(vec![c(0.0, 0.0), c(1.0, 1.0), c(2.0, 2.0)]));
        let multi_line = encode(&Geometry::Line(vec![line.clone(), line.clone()]));
        let multi_poly = encode(&Geometry::Polygon(vec![vec![ring.clone(), hole.clone()], vec![ring.clone()]]));
        let collection = multi(7, &[point.clone(), line_single.clone(), poly_single.clone()]);

        // Depth-8 nested collections.
        let mut nested = collection.clone();
        for _ in 0..7 {
            nested = multi(7, &[nested]);
        }

        // Big-endian EWKB: a line with Z and M, and an SRID (flags 0xE000_0000, SRID 4326).
        let mut ewkb_line_zm = vec![0u8];
        ewkb_line_zm.extend_from_slice(&(0xE000_0002_u32).to_be_bytes());
        ewkb_line_zm.extend_from_slice(&4326_u32.to_be_bytes());
        ewkb_line_zm.extend_from_slice(&2_u32.to_be_bytes());
        for _ in 0..8 {
            ewkb_line_zm.extend_from_slice(&1.0_f64.to_be_bytes());
        }

        // Adversarial: chain of depth-8 collections each claiming the maximum member count that fits
        // in remaining bytes before aborting on an invalid leaf.
        let mut adversarial_chain = Vec::new();
        let tail = vec![0xFFu8; 400];
        for depth in 0..=MAX_DEPTH {
            let rem = (MAX_DEPTH - depth) * 9 + tail.len();
            let claimed = (rem / 5) as u32;
            adversarial_chain.push(1);
            adversarial_chain.extend_from_slice(&7_u32.to_le_bytes());
            adversarial_chain.extend_from_slice(&claimed.to_le_bytes());
        }
        adversarial_chain.extend_from_slice(&tail);

        // Adversarial: polygon claiming maximum rings before failing on its first ring count.
        let mut adversarial_poly = vec![1u8];
        adversarial_poly.extend_from_slice(&3_u32.to_le_bytes());
        adversarial_poly.extend_from_slice(&100_u32.to_le_bytes());
        adversarial_poly.extend_from_slice(&[0xFFu8; 400]);

        let empty_collection = multi(7, &[]);
        let cases: &[(&str, &[u8])] = &[
            ("empty", &[]),
            ("bad endian", &[9, 1, 0, 0, 0]),
            ("point", &point),
            ("line", &line_single),
            ("polygon", &poly_single),
            ("multipoint", &multi_point),
            ("multiline", &multi_line),
            ("multipolygon", &multi_poly),
            ("collection", &collection),
            ("empty collection", &empty_collection),
            ("nested depth 8", &nested),
            ("ewkb be zm srid", &ewkb_line_zm),
            ("adversarial depth chain", &adversarial_chain),
            ("adversarial polygon", &adversarial_poly),
            ("truncated collection", &collection[..collection.len() - 3]),
        ];

        for (label, bytes) in cases {
            for end in 0..=bytes.len() {
                let prefix = &bytes[..end];
                let exact = decode_workspace(prefix);
                let bound = decode_workspace_bound(prefix);
                assert!(bound >= exact, "{label}[..{end}]: bound {bound} < exact {exact}");
            }
        }
        assert_eq!(decode_workspace_bound(&point), 0);
        assert_eq!(decode_workspace_bound(&line_single), decode_workspace(&line_single));

        let exact = decode_workspace(&collection);
        let bound = decode_workspace_bound(&collection);
        assert!(bound > exact);
        assert_eq!(decode_workspace_within(&collection, bound), bound);
        assert_eq!(decode_workspace_within(&collection, exact), exact);
    }
}
