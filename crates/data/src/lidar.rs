//! LiDAR point clouds: LAS 1.0–1.4 (point formats 0–10) and LAZ (COPC included), read as a
//! point layer with each point's elevation, intensity, classification, return number and colour.
//! Oversized clouds are sampled only for display; whole reads are refused.

use std::io::{Read, Seek, SeekFrom};

use crate::lidar_filter::{PointFacts, PointFilter};
use crate::raster::Crs;
use crate::{DataError, Dataset, Feature, Field, FieldType, Geometry, GeometryType, ReadReport, Result, Value};
use rustgis_geom::{Coord, Extent};

/// Most points read whole; larger files are sampled only for display.
pub const MAX_POINTS: usize = if cfg!(target_arch = "wasm32") { 500_000 } else { 2_000_000 };

/// Most points decompressed from a LAZ file (each is read to reach the next sampled one).
const MAX_DECOMPRESSED: u64 = if cfg!(target_arch = "wasm32") { 40_000_000 } else { 400_000_000 };

/// The smallest record of each point format.
const RECORD_LEN: [u16; 11] = [20, 28, 26, 34, 57, 63, 30, 36, 38, 59, 67];

/// Variable length records read for the coordinate system (and LAZ's), and the most bytes one
/// may take.
const MAX_VLRS: u32 = 1000;
const MAX_VLR_BYTES: u64 = 1 << 20;

/// The extensions read.
pub fn is_lidar_name(name: &str) -> bool {
    // Compared in place: a name can be as long as a hostile file makes it.
    let tail = name.len().checked_sub(4).and_then(|at| name.as_bytes().get(at..));
    tail.is_some_and(|t| t.eq_ignore_ascii_case(b".las") || t.eq_ignore_ascii_case(b".laz"))
}

/// Whether a point format's records hold colours.
pub(crate) fn has_colour(format: u8) -> bool {
    matches!(format, 2 | 3 | 5 | 7 | 8 | 10)
}

/// Whether bytes start a LAS or LAZ file.
pub fn looks_like_las(bytes: &[u8]) -> bool {
    bytes.starts_with(b"LASF")
}

/// What a LAS header says.
#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    pub version: (u8, u8),
    pub format: u8,
    pub compressed: bool,
    pub record_len: u16,
    pub header_size: u16,
    pub point_offset: u32,
    pub count: u64,
    pub scale: [f64; 3],
    pub offset: [f64; 3],
    /// min x, min y, min z, max x, max y, max z.
    pub bounds: [f64; 6],
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    b.get(at..at + 2).and_then(|s| s.try_into().ok()).map(u16::from_le_bytes)
}
fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4).and_then(|s| s.try_into().ok()).map(u32::from_le_bytes)
}
fn i32_at(b: &[u8], at: usize) -> Option<i32> {
    b.get(at..at + 4).and_then(|s| s.try_into().ok()).map(i32::from_le_bytes)
}
fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    b.get(at..at + 8).and_then(|s| s.try_into().ok()).map(u64::from_le_bytes)
}
fn f64_at(b: &[u8], at: usize) -> Option<f64> {
    b.get(at..at + 8).and_then(|s| s.try_into().ok()).map(f64::from_le_bytes)
}

fn bad(what: &str) -> DataError {
    DataError::Format(format!("not a readable LAS file ({what})"))
}

/// Reads the header (the first 375 bytes at most).
pub fn header(b: &[u8]) -> Result<Header> {
    if !looks_like_las(b) {
        return Err(bad("no LASF signature"));
    }
    let version = (*b.get(24).ok_or_else(|| bad("version"))?, *b.get(25).ok_or_else(|| bad("version"))?);
    if version.0 != 1 || version.1 > 4 {
        return Err(DataError::Unsupported(format!("LAS {}.{}", version.0, version.1)));
    }
    let header_size = u16_at(b, 94).ok_or_else(|| bad("header size"))?;
    let point_offset = u32_at(b, 96).ok_or_else(|| bad("point offset"))?;
    let raw_format = *b.get(104).ok_or_else(|| bad("point format"))?;
    // LAZ marks its formats with the top bits.
    let compressed = raw_format & 0xC0 != 0;
    let format = raw_format & 0x3F;
    let min_len = *RECORD_LEN.get(usize::from(format)).ok_or_else(|| DataError::Unsupported(format!("LAS point format {format}")))?;
    let record_len = u16_at(b, 105).ok_or_else(|| bad("record length"))?;
    if record_len < min_len {
        return Err(bad("records shorter than their format"));
    }
    let legacy = u64::from(u32_at(b, 107).ok_or_else(|| bad("point count"))?);
    let count = if version.1 >= 4 && header_size >= 375 { u64_at(b, 247).filter(|n| *n > 0).unwrap_or(legacy) } else { legacy };
    let f = |at| f64_at(b, at).filter(|x| x.is_finite()).ok_or_else(|| bad("scale, offset or bounds"));
    let scale = [f(131)?, f(139)?, f(147)?];
    if scale.contains(&0.0) {
        return Err(bad("a zero scale"));
    }
    let offset = [f(155)?, f(163)?, f(171)?];
    // max x, min x, max y, min y, max z, min z.
    let bounds = [f(187)?, f(203)?, f(219)?, f(179)?, f(195)?, f(211)?];
    if u32::from(header_size) > point_offset || header_size < 227 {
        return Err(bad("header size"));
    }
    Ok(Header { version, format, compressed, record_len, header_size, point_offset, count, scale, offset, bounds })
}

/// A variable length record: its user id, record id and data.
struct Vlr {
    user: String,
    record: u16,
    data: Vec<u8>,
}

fn read_vlrs<R: Read + Seek>(r: &mut R, at: u64, n: u32, extended: bool, end: Option<u64>) -> Result<Vec<Vlr>> {
    let mut out = Vec::new();
    let mut pos = at;
    let head = if extended { 60 } else { 54 };
    for _ in 0..n.min(MAX_VLRS) {
        let mut h = vec![0u8; head];
        r.seek(SeekFrom::Start(pos))?;
        if r.read_exact(&mut h).is_err() {
            break;
        }
        let user = String::from_utf8_lossy(h.get(2..18).unwrap_or(&[])).trim_end_matches('\0').to_string();
        let record = u16_at(&h, 18).unwrap_or(0);
        let len = if extended { u64_at(&h, 20).unwrap_or(0) } else { u64::from(u16_at(&h, 20).unwrap_or(0)) };
        let data_at = pos + head as u64;
        if end.is_some_and(|e| data_at.saturating_add(len) > e) {
            break;
        }
        // Only the records RustGIS reads are kept, and only when small.
        // A WKT record is 2112 whoever wrote it (libLAS wrote its own user id).
        let wanted = record == 2112 || (user == "LASF_Projection" && record == 34735) || (user == "laszip encoded" && record == 22204);
        if wanted && len <= MAX_VLR_BYTES {
            let mut data = vec![0u8; len as usize];
            r.read_exact(&mut data)?;
            // A read takes the first WKT, key directory and compression record. Still
            // read later copies to catch a short payload, but don't retain them per worker.
            if !out.iter().any(|v: &Vlr| v.record == record) {
                out.push(Vlr { user, record, data });
            }
        }
        pos = data_at.saturating_add(len);
    }
    Ok(out)
}

/// Borrows the list's one unrestricted reader slot while a LAS worker parses WKT.
type WktSlot<'a> = &'a dyn Fn() -> std::sync::MutexGuard<'a, ()>;

/// The coordinate system the records say, with what its WKT's reading says
/// ([`crate::raster::wkt::read_wkt_noted`]): WKT, else GeoTIFF keys' EPSG code. One that can't be
/// read gives why, and the declaration as the file gives it.
fn crs_of(vlrs: &[Vlr], wkt_slot: Option<WktSlot<'_>>) -> Option<std::result::Result<(Crs, Vec<crate::loss::Note>), (String, String)>> {
    if let Some(v) = vlrs.iter().find(|v| v.record == 2112) {
        // Even on an empty tile the parse tree can far exceed the record size.
        // Release the slot before reading points so plain LAS reads can still overlap.
        let _slot = wkt_slot.map(|borrow| borrow());
        let wkt = String::from_utf8_lossy(&v.data).trim_end_matches('\0').trim().to_string();
        if !wkt.is_empty() {
            let read = if wkt.contains('[') { crate::raster::wkt::read_wkt_noted(&wkt) } else { Crs::parse(&wkt).map(|c| (c, Vec::new())) };
            return Some(read.map_err(|e| (e, wkt)));
        }
    }
    let keys = vlrs.iter().find(|v| v.user == "LASF_Projection" && v.record == 34735)?;
    let n = usize::from(u16_at(&keys.data, 6)?).min(256);
    let mut code = None;
    for k in 0..n {
        let at = 8 + k * 8;
        // A cut-off entry ends the keys; a code found before it stands.
        let (Some(id), Some(loc), Some(val)) = (u16_at(&keys.data, at), u16_at(&keys.data, at + 2), u16_at(&keys.data, at + 6)) else {
            break;
        };
        // ProjectedCSTypeGeoKey first, else GeographicTypeGeoKey; 32767 is "user defined".
        if loc == 0 && val != 32767 && val != 0 && (id == 3072 || (id == 2048 && code.is_none())) {
            code = Some(val);
        }
    }
    let code = code?;
    Some(
        Crs::from_epsg(u32::from(code))
            .map(|c| (c, Vec::new()))
            .ok_or_else(|| (format!("EPSG:{code} isn't a coordinate system RustGIS converts"), format!("EPSG:{code}"))),
    )
}

/// One point's fields, from its record.
pub(crate) struct Point {
    x: f64,
    y: f64,
    z: f64,
    intensity: u16,
    class: u8,
    ret: u8,
    rgb: Option<[u16; 3]>,
}

impl Point {
    /// The point's row, or none for one whose place isn't a number. With `colours` the row has
    /// the colour fields: the point's own (shifted to 8 bits when `wide`), or nulls for a point
    /// without colours in a list whose other tiles have them.
    fn row(self, id: u64, colours: bool, wide: bool) -> Option<Feature> {
        let c = Coord::new(self.x, self.y);
        if !c.is_finite() {
            return None;
        }
        let mut attrs = vec![
            Value::Float(self.z),
            Value::Int(i64::from(self.intensity)),
            Value::Int(i64::from(self.class)),
            Value::Int(i64::from(self.ret)),
        ];
        if colours {
            match self.rgb {
                Some(rgb) => attrs.extend(rgb.map(|v| Value::Int(i64::from(if wide { v >> 8 } else { v })))),
                None => attrs.extend([Value::Null, Value::Null, Value::Null]),
            }
        }
        Some(Feature::new(id, Some(Geometry::Point(c)), attrs))
    }
}

fn point(h: &Header, rec: &[u8]) -> Option<Point> {
    let c = |i: usize| -> Option<f64> { Some(f64::from(i32_at(rec, i * 4)?) * h.scale[i] + h.offset[i]) };
    let (x, y, z) = (c(0)?, c(1)?, c(2)?);
    let intensity = u16_at(rec, 12)?;
    let extended = h.format >= 6;
    let (ret, class) = if extended { (rec.get(14)? & 0x0F, *rec.get(16)?) } else { (rec.get(14)? & 0x07, rec.get(15)? & 0x1F) };
    let rgb = if has_colour(h.format) { Some(colour(h, rec)?) } else { None };
    Some(Point { x, y, z, intensity, class, ret, rgb })
}

/// A record's colour, or none for a format without one.
fn colour(h: &Header, rec: &[u8]) -> Option<[u16; 3]> {
    let at = match h.format {
        2 => 20,
        3 | 5 => 28,
        7 | 8 | 10 => 30,
        _ => return None,
    };
    Some([u16_at(rec, at)?, u16_at(rec, at + 2)?, u16_at(rec, at + 4)?])
}

/// The facts of a record a [`PointFilter`] asks (class, return bits, overlap flag), or none for a
/// record too short to hold them.
fn point_facts(h: &Header, rec: &[u8]) -> Option<PointFacts> {
    let returns = *rec.get(14)?;
    let flags = *rec.get(15)?;
    let class = if h.format >= 6 { *rec.get(16)? } else { flags & 0x1F };
    Some(PointFacts::of_record(h.format, class, returns, flags))
}

/// Keeps every `stride`-th point offered and, when more than `cap` are kept, every other one of
/// those with the stride doubled: one pass over points whose number isn't known yet. Once more
/// than `cap` have been kept it leaves between `cap / 2` and `cap` of them, spread evenly from the
/// first, the same on every run; fewer than that are all kept.
struct Thinner {
    cap: usize,
    stride: u64,
    offered: u64,
}

impl Thinner {
    fn new(cap: usize) -> Thinner {
        Thinner { cap: cap.max(1), stride: 1, offered: 0 }
    }

    fn offer(&mut self, out: &mut Vec<Point>, p: Point) {
        if self.offered.is_multiple_of(self.stride) {
            out.push(p);
            if out.len() > self.cap {
                let mut i = 0usize;
                out.retain(|_| {
                    i += 1;
                    i % 2 == 1
                });
                self.stride = self.stride.saturating_mul(2);
            }
        }
        self.offered = self.offered.saturating_add(1);
    }
}

/// A filtered read's state: each record is offered in order, and the points the filter keeps are
/// thinned to the cap ([`Thinner`]).
struct Sieve<'a> {
    filter: &'a PointFilter,
    thinner: Thinner,
    /// How many points the filter kept, before the thinning.
    passed: u64,
    /// The brightest colour value of every point offered, kept or not, so that which points a
    /// filter keeps doesn't change how the file's colours are read ([`Points::brightest`]).
    brightest: u16,
}

impl Sieve<'_> {
    fn offer(&mut self, h: &Header, rec: &[u8], out: &mut Vec<Point>) {
        if let Some(c) = colour(h, rec) {
            self.brightest = self.brightest.max(c.into_iter().max().unwrap_or(0));
        }
        if !point_facts(h, rec).is_some_and(|f| self.filter.keeps(f)) {
            return;
        }
        self.passed += 1;
        if let Some(p) = point(h, rec) {
            self.thinner.offer(out, p);
        }
    }
}

/// The fields of a cloud's layer, with the colour fields when it has colours.
pub(crate) fn fields(colours: bool) -> Vec<Field> {
    let mut fields = vec![
        Field::new("z", FieldType::Double),
        Field::new("intensity", FieldType::Integer),
        Field::new("classification", FieldType::Integer),
        Field::new("return", FieldType::Integer),
    ];
    if colours {
        for c in ["red", "green", "blue"] {
            fields.push(Field::new(c, FieldType::Integer));
        }
    }
    fields
}

/// Reads a LAS or LAZ file, its points kept as the file holds them, held in the coordinate system
/// it says (or `crs` gives) when RustGIS converts it ([`Dataset::held_in`]). Points with no place
/// in longitude/latitude are kept too, and said. Refuses files over [`MAX_POINTS`] or missing
/// records; points with a coordinate that isn't a number are counted skips.
pub fn read<R: Read + Seek + Send + Sync>(r: R, name: &str, crs: Option<Crs>) -> Result<(Dataset, ReadReport)> {
    let cloud = read_points(r, name, crs, false, MAX_POINTS, &PointFilter::keep_all())?;
    ensure_whole(name, &cloud)?;
    Ok((cloud.ds, cloud.report))
}

/// Refuses a cloud that did not read every point it stands for, or left points unread past a
/// cut-off or decompression limit.
fn ensure_whole(name: &str, cloud: &Cloud) -> Result<()> {
    let read = (cloud.ds.features.len() as u64).saturating_add(cloud.report.skipped as u64);
    let (count, unread) = (cloud.count, cloud.unread);
    let detail = match (read < count, unread > 0) {
        (false, false) => return Ok(()),
        (true, false) => format!("{read} of {count} points"),
        (false, true) => format!("{read} kept, {unread} couldn't be read"),
        (true, true) => format!("{read} of {count} kept, {unread} couldn't be read"),
    };
    Err(DataError::Format(format!("{name}: could not read the whole cloud ({detail}; a damaged or cut-off file)")))
}

/// A cloud [`read_points`] read.
pub(crate) struct Cloud {
    pub(crate) ds: Dataset,
    pub(crate) report: ReadReport,
    /// How many points the layer stands for ([`Points::count`]): the header's count for an
    /// unfiltered read (which already includes any it couldn't read), or the points the filter kept
    /// for a filtered one.
    pub(crate) count: u64,
    /// Of a filtered read, the points the filter couldn't be asked of ([`Points::unread`]); 0 for
    /// an unfiltered read, whose `count` already includes them.
    pub(crate) unread: u64,
    /// For a display sample of points held in a system other than longitude/latitude: each
    /// point's place there, in the order of the features (NaN for one with none).
    pub(crate) places: Option<Vec<Coord>>,
}

/// Reads a display sample, retaining the header's original point count for whole-read checks.
pub(crate) fn read_sample<R: Read + Seek + Send + Sync>(r: R, name: &str, crs: Option<Crs>) -> Result<Cloud> {
    read_points(r, name, crs, true, MAX_POINTS, &PointFilter::keep_all())
}

/// Reads a display sample of the points `filter` keeps. The filter acts while the file is read, so
/// the sample is spread evenly over the points kept, not over the file: hiding a class from a
/// sample taken first would leave a few of its points. The whole file is read (a LAZ file up to
/// [`MAX_DECOMPRESSED`] points) on one thread: a LAZ file only decompresses in order, and going
/// through 20 million LAS records took under half a second once they were in memory (measured in a
/// dev build, not a release one). A LAS file has
/// no such limit: it is read to its end, however large, with progress and Cancel. What the
/// filter kept is said. A filter no point can pass, or none of the file's does, is an error; a file
/// with no points is an empty layer, as without one.
pub(crate) fn read_sample_filtered<R: Read + Seek + Send + Sync>(
    r: R,
    name: &str,
    crs: Option<Crs>,
    filter: &PointFilter,
) -> Result<Cloud> {
    read_points(r, name, crs, true, MAX_POINTS, filter)
}

/// A tile's part of its list's read: how many of its points it shows, and how many of a LAZ
/// tile's are decompressed (a list shares one budget, [`MAX_DECOMPRESSED`], among its tiles).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Share {
    pub(crate) points: u64,
    /// None for an uncompressed tile, whose worker has no allowance for a LAZ decoder.
    pub(crate) decompress: Option<u64>,
}

/// Scratch planned for one extra LAS reader. Each of the two VLR lists keeps at most
/// three records plus one being read. Allow the same space again for decoded text, plus
/// one point record. The WKT parse tree shares the list's single unrestricted reader slot.
/// Point vector growth can briefly hold both the old and doubled capacity. Projected
/// samples also keep a coordinate per point.
pub(crate) fn las_scratch(points: u64) -> usize {
    let vlrs = 2 * 4 * MAX_VLR_BYTES as usize;
    let decoded_text = vlrs;
    let per_point = 3 * std::mem::size_of::<Point>() + std::mem::size_of::<Coord>();
    let count = usize::try_from(points).unwrap_or(usize::MAX);
    count.saturating_mul(per_point).saturating_add(vlrs + decoded_text + usize::from(u16::MAX))
}

/// The most points a list's LAZ tiles decompress together.
pub(crate) const LIST_DECOMPRESSED: u64 = MAX_DECOMPRESSED;

/// The coordinate systems a tile may take, in order: an override for every tile, its own records'
/// system, then the one its list gives for it.
#[derive(Clone, Copy, Default)]
pub(crate) struct Given<'a> {
    pub(crate) over: Option<Crs>,
    pub(crate) listed: Option<Crs>,
    /// What reading the list's system dropped or approximated, said when the tile takes it.
    pub(crate) listed_notes: &'a [crate::loss::Note],
    /// Extra readers borrow the list's one unrestricted slot to parse WKT.
    pub(crate) wkt_slot: Option<WktSlot<'a>>,
}

/// A display sample of one tile of a list ([`Share`]), as points not yet rows: the list puts them
/// in its layer ([`push_rows`]) once it has decided how its colours are read. The sampling isn't
/// said (the list says it once for all its tiles), nor the decompression budget.
pub(crate) fn read_tile<R: Read + Seek + Send + Sync>(r: R, name: &str, given: Given<'_>, share: Share) -> Result<Points> {
    points_of(r, name, given, Plan::Tile(share), &PointFilter::keep_all())
}

/// How a read picks the points it keeps.
#[derive(Clone, Copy)]
enum Plan {
    /// One file: every `stride`-th point, at most `cap`; a LAZ file is decompressed up to
    /// [`MAX_DECOMPRESSED`] points, and only until the sample is full.
    File { cap: usize, sample: bool },
    /// A tile of a list: its share of the points picked evenly from its count, and a LAZ tile
    /// decompressed to the end of its part of the budget, so its colours and any damage are seen
    /// past its last kept point.
    Tile(Share),
}

/// Which points a read keeps: `n` of the first `readable`, the `k`-th at [`Picks::at`].
struct Picks {
    readable: u64,
    n: u64,
    stride: Option<u64>,
}

impl Picks {
    fn new(plan: Plan, total: u64, compressed: bool) -> Picks {
        match plan {
            Plan::File { cap, .. } => {
                let readable = if compressed { total.min(MAX_DECOMPRESSED) } else { total };
                let stride = readable.div_ceil(cap.max(1) as u64).max(1);
                Picks { readable, n: readable.div_ceil(stride), stride: Some(stride) }
            }
            Plan::Tile(share) => {
                let readable = share.decompress.map_or(total, |n| total.min(n.min(MAX_DECOMPRESSED)));
                Picks { readable, n: share.points.min(readable), stride: None }
            }
        }
    }

    /// The index of the `k`-th point kept (`k < n`), spread evenly from the first.
    fn at(&self, k: u64) -> u64 {
        match self.stride {
            Some(stride) => k.saturating_mul(stride),
            None => u64::try_from(u128::from(k) * u128::from(self.readable) / u128::from(self.n.max(1))).unwrap_or(u64::MAX),
        }
    }

    /// Whether fewer points are kept than the file has, as a sample.
    fn sampled(&self, total: u64) -> bool {
        match self.stride {
            Some(stride) => stride > 1,
            None => self.n < total,
        }
    }
}

/// What a read keeps of a file, before its points become rows.
pub(crate) struct Points {
    pub(crate) points: Vec<Point>,
    /// For points held in a system other than longitude/latitude: each kept point's place there
    /// (NaN for one with none), in the order of the rows, which leave out a point whose own place
    /// isn't a number.
    pub(crate) places: Option<Vec<Coord>>,
    pub(crate) report: ReadReport,
    /// How many points the read stands for: the header's count for an unfiltered read (which
    /// already includes any it couldn't read), or the points the filter kept for a filtered one.
    pub(crate) count: u64,
    /// Of a filtered read, the points the filter couldn't be asked of (past a cut-off or the
    /// decompression budget); 0 for an unfiltered read, whose `count` already includes them.
    pub(crate) unread: u64,
    /// The coordinate system taken (the override, the file's, or the list's for it).
    pub(crate) stated: Option<Crs>,
    /// A declaration the file gives that can't be read, as it gives it.
    pub(crate) declared: Option<String>,
    /// The layer's system and the one its points are held in, when they aren't the defaults.
    pub(crate) held: Option<(Option<Crs>, Crs)>,
    pub(crate) colours: bool,
    /// The brightest colour value read (0 without colours): over the points kept of a LAS file,
    /// over every point decompressed of a LAZ file, and over every point looked at, kept or not,
    /// of a filtered read. Past the cap an unfiltered read only sees its sample, so a 16-bit file
    /// dark in all of it is taken as 8-bit there, where a filtered read finds its bright points.
    pub(crate) brightest: u16,
}

/// How [`push_rows`] numbers its rows.
#[derive(Clone, Copy)]
pub(crate) enum Ids {
    /// By each point's place among those read, so one left out leaves a gap (one file).
    ByPoint,
    /// One after the other, from the given id (a list's tiles, one after another).
    From(u64),
}

/// Puts `points` into `ds` as rows numbered by `ids`, with the colour fields when `colours`
/// (shifted to 8 bits when `wide`), leaving out those whose place isn't a number; how many went
/// in. Counts its progress with `counting`, else only looks at Cancel.
pub(crate) fn push_rows(ds: &mut Dataset, points: Vec<Point>, ids: Ids, colours: bool, wide: bool, counting: bool) -> Result<u64> {
    let mut added = 0u64;
    for (i, p) in points.into_iter().enumerate() {
        if i.is_multiple_of(4096) {
            if counting {
                crate::progress::step(if i == 0 { 0 } else { 4096 })?;
            } else {
                crate::progress::check()?;
            }
        }
        let id = match ids {
            Ids::ByPoint => i as u64,
            Ids::From(first) => first + added,
        };
        if let Some(row) = p.row(id, colours, wide) {
            ds.features.push_row(row);
            added += 1;
        }
    }
    Ok(added)
}

/// Shared decoder; only a display read may sample an oversized cloud.
fn read_points<R: Read + Seek + Send + Sync>(
    r: R,
    name: &str,
    crs: Option<Crs>,
    sample: bool,
    cap: usize,
    filter: &PointFilter,
) -> Result<Cloud> {
    let Points { points, places, report, count, unread, held, colours, brightest, .. } =
        points_of(r, name, Given { over: crs, ..Given::default() }, Plan::File { cap, sample }, filter)?;
    let mut ds = Dataset::new(name, GeometryType::Point, fields(colours));
    if let Some((crs, held_in)) = held {
        ds.crs = crs;
        ds.held_in = held_in;
    }
    // LAS colours are 16-bit by the standard, but some writers store 8-bit values: a file whose
    // colours never pass 255 in the points read is taken as 8-bit. A 16-bit file that dark
    // throughout can't be told apart, and shows dark either way.
    crate::progress::begin(points.len());
    push_rows(&mut ds, points, Ids::ByPoint, colours, brightest > 255, true)?;
    Ok(Cloud { ds, report, count, unread, places })
}

/// What a filtered read counted: the points it looked at, those the filter kept, the file's
/// count, whether the sample thinned the kept ones, and how many it shows.
#[derive(Clone, Copy)]
struct Tally {
    looked: u64,
    passed: u64,
    total: u64,
    sampled: bool,
    shown: usize,
}

/// What a filtered read says when it ends, or why it can't: a file cut off before its first point
/// is the file's fault, a filter that keeps nothing is the filter's. The user's own choice is not
/// a loss; what the sample then leaves out of it is.
fn finish_filtered(name: &str, filter: &PointFilter, t: &Tally, report: &mut ReadReport) -> Result<()> {
    let Tally { looked, passed, total, sampled, shown } = *t;
    if looked == 0 {
        return Err(DataError::Format(format!("{name}: the file ends before its first point (a damaged or cut-off file)")));
    }
    if passed == 0 {
        let unread = total.saturating_sub(looked);
        let rest = if unread > 0 { format!(" ({unread} more couldn't be read)") } else { String::new() };
        return Err(DataError::Format(format!(
            "{name}: no point passes the filter ({}) among the {looked} points read{rest}: choose more classes or returns",
            filter.describe()
        )));
    }
    report
        .messages
        .push(crate::loss::Note::plain(format!("{name}: {passed} of {looked} points kept by the filter ({})", filter.describe())));
    if sampled {
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedOverLimit,
            format!("{name}: {shown} of the {passed} points the filter kept are shown, evenly spread"),
        ));
    }
    Ok(())
}

/// Reads a file's header, records and the points `plan` picks, with what is lost.
fn points_of<R: Read + Seek + Send + Sync>(mut r: R, name: &str, given: Given<'_>, plan: Plan, filter: &PointFilter) -> Result<Points> {
    // Known before anything is read, so no pass is spent on it.
    if filter.is_empty() {
        return Err(DataError::Format(format!(
            "{name}: no point passes the filter ({}): choose more classes or returns",
            filter.describe()
        )));
    }
    let of_a_list = matches!(plan, Plan::Tile(_));
    // A list's tiles are read with no filter yet: refused, not dropped without a word.
    let filtering = filter.is_active();
    if filtering && of_a_list {
        return Err(DataError::Unsupported(format!("{name}: a list's tiles can't be filtered")));
    }
    let mut head = vec![0u8; 375];
    r.seek(SeekFrom::Start(0))?;
    let got = read_up_to(&mut r, &mut head)?;
    head.truncate(got);
    let h = header(&head)?;
    // The list scheduled readers from the first header. An unexpected LAZ decoder on a
    // plain tile's worker would bypass its scratch budget, even for a zero-point sample.
    if let Plan::Tile(share) = plan
        && h.compressed != share.decompress.is_some()
    {
        return Err(DataError::Format(format!("{name}: compression changed while the list was read: open the list again")));
    }
    if matches!(plan, Plan::File { sample: false, .. }) && h.count > MAX_POINTS as u64 {
        return Err(DataError::Format(format!(
            "{name}: the file has {} points, more than the {MAX_POINTS} {}",
            h.count,
            crate::source::READ_AT_ONCE
        )));
    }
    let mut report = ReadReport::default();
    let n_vlrs = u32_at(&head, 100).unwrap_or(0);
    let mut vlrs = read_vlrs(&mut r, u64::from(h.header_size), n_vlrs, false, Some(u64::from(h.point_offset)))?;
    // LAS 1.4's extended records after the points (a WKT may be there).
    if h.version.1 >= 4
        && let (Some(at), Some(n)) = (u64_at(&head, 235), u32_at(&head, 243))
        && at > 0
        && n > 0
    {
        vlrs.extend(read_vlrs(&mut r, at, n, true, None).unwrap_or_default());
    }
    let mut said = false;
    let mut declared = None;
    let override_given = given.over.is_some();
    // The list's system, taken for a tile that gives none it can use: assumed, so said with a code
    // (#5300), with what reading it lost.
    let listed = |why: String, report: &mut ReadReport| {
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::AssumedCrs,
            format!("{name}: {why}; the coordinate system its list gives for it is taken"),
        ));
        for note in given.listed_notes.iter().cloned() {
            report.messages.push(note.prefixed(&format!("{name}: the coordinate system its list gives")));
        }
    };
    let crs = match given.over {
        Some(c) => Some(c),
        None => match crs_of(&vlrs, given.wkt_slot) {
            Some(Ok((c, notes))) => {
                for note in notes {
                    report.messages.push(note.prefixed(&format!("{name}: the coordinate system")));
                }
                Some(c)
            }
            Some(Err((e, raw))) => {
                declared = Some(raw);
                said = true;
                match given.listed {
                    Some(c) => {
                        listed(e, &mut report);
                        Some(c)
                    }
                    None => {
                        report.messages.push(crate::loss::Note::loss(
                            crate::loss::LossCode::AssumedCrs,
                            format!("{name}: {e}; coordinates are kept as they are"),
                        ));
                        None
                    }
                }
            }
            None => {
                if given.listed.is_some() {
                    listed("it declares no coordinate system".into(), &mut report);
                } else {
                    // Why the list's system can't be taken, when it gives one: the tile's one notice
                    // of its system.
                    for note in given.listed_notes.iter().cloned() {
                        report.messages.push(note.prefixed(name));
                        said = true;
                    }
                }
                given.listed
            }
        },
    };
    let lonlat_bounds = (-180.0..=180.0).contains(&h.bounds[0])
        && (-180.0..=180.0).contains(&h.bounds[3])
        && (-90.0..=90.0).contains(&h.bounds[1])
        && (-90.0..=90.0).contains(&h.bounds[4]);
    let transform = match crs {
        Some(Crs::LonLat) | None => None,
        Some(c) => match c.transformer() {
            Ok(t) => Some(t),
            Err(e) if override_given => return Err(DataError::Format(format!("{name}: the coordinate system: {e}"))),
            Err(e) => {
                report.messages.push(crate::loss::Note::loss(
                    crate::loss::LossCode::AssumedCrs,
                    format!("{name}: the coordinate system: {e}; coordinates are kept as they are"),
                ));
                None
            }
        },
    };
    if crs.is_none() && !lonlat_bounds && !said {
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::AssumedCrs,
            format!("{name}: the file doesn't say its coordinate system; coordinates are kept as they are"),
        ));
    }

    let colours = has_colour(h.format);
    let total = h.count;
    let held = (override_given || total > 0 && transform.is_some()).then(|| (crs, crs.unwrap_or(Crs::LonLat)));
    let mut kept =
        Points { points: Vec::new(), places: None, report, count: total, unread: 0, stated: crs, declared, held, colours, brightest: 0 };
    if total == 0 {
        return Ok(kept);
    }
    let cap = match plan {
        Plan::File { cap, .. } => cap,
        Plan::Tile(_) => MAX_POINTS,
    };
    let mut sieve = Sieve { filter, thinner: Thinner::new(cap), passed: 0, brightest: 0 };
    let mut looked = 0u64;
    let picks = Picks::new(plan, total, h.compressed);
    let Points { points, report, brightest, count, unread, .. } = &mut kept;
    // A filtered read goes through every record. A header may claim more than the browser's 32-bit
    // `usize` counts: the total stops there, not wraps.
    let steps = if h.compressed || filtering { picks.readable } else { picks.n };
    crate::progress::begin(usize::try_from(steps).unwrap_or(usize::MAX));
    crate::progress::check()?;
    let rec_len = usize::from(h.record_len);
    if h.compressed {
        let vlr = vlrs
            .iter()
            .find(|v| v.user == "laszip encoded" && v.record == 22204)
            .ok_or_else(|| bad("a LAZ file without its laszip record"))?;
        // A list says its decompression budget once, for all its tiles.
        if total > MAX_DECOMPRESSED && !of_a_list {
            report.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedOverLimit,
                format!("{name}: only its first {MAX_DECOMPRESSED} of {total} points are read (use a smaller extract for the rest)"),
            ));
        }
        let full = match plan {
            Plan::File { cap, .. } => Some(cap),
            Plan::Tile(_) => None,
        };
        let read = if filtering {
            laz_filtered(&mut r, &h, &vlr.data, picks.readable, &mut sieve, points)?
        } else {
            laz_points(&mut r, &h, &vlr.data, &picks, full, points, brightest)?
        };
        looked = read;
        if read < picks.readable {
            // A damaged or cut-off file: the points before the fault, or nothing to show.
            if read == 0 {
                return Err(bad(
                    "its compressed points couldn't be read (a damaged file, or one written with a LAZ variant RustGIS doesn't read)",
                ));
            }
            report.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedFeature,
                format!("{name}: decompression stopped after {read} of {} points (a damaged or cut-off file)", picks.readable),
            ));
        }
    } else {
        let mut rec = vec![0u8; rec_len];
        // Where the reader is, so records read one after the other aren't sought (a seek empties a
        // buffered reader).
        let mut pos = None;
        for k in 0..(if filtering { picks.readable } else { picks.n }) {
            if k.is_multiple_of(4096) {
                crate::progress::step(if k == 0 { 0 } else { 4096 })?;
            }
            let index = if filtering { k } else { picks.at(k) };
            let at = u64::from(h.point_offset).saturating_add(index.saturating_mul(rec_len as u64));
            if pos != Some(at) {
                r.seek(SeekFrom::Start(at))?;
            }
            pos = Some(at.saturating_add(rec_len as u64));
            if r.read_exact(&mut rec).is_err() {
                // A read of every record knows how many are missing; a sample that seeks doesn't.
                let missing =
                    if filtering { format!(" ({} of {total} couldn't be read)", total.saturating_sub(looked)) } else { String::new() };
                report.messages.push(crate::loss::Note::loss(
                    crate::loss::LossCode::DroppedFeature,
                    format!("{name}: the file ends before its last points{missing}"),
                ));
                break;
            }
            if filtering {
                looked += 1;
                sieve.offer(&h, &rec, points);
            } else if let Some(p) = point(&h, &rec) {
                *brightest = (*brightest).max(p.rgb.map_or(0, |c| c.into_iter().max().unwrap_or(0)));
                points.push(p);
            }
        }
    }
    let passed = sieve.passed;
    // Those whose place isn't a number are left out below, and said there.
    let shown = |points: &[Point]| points.iter().filter(|p| Coord::new(p.x, p.y).is_finite()).count();
    let sampled = if filtering { (points.len() as u64) < passed } else { picks.sampled(total) };
    if filtering {
        *unread = total.saturating_sub(looked);
        *brightest = sieve.brightest;
        *count = passed;
        finish_filtered(name, filter, &Tally { looked, passed, total, sampled, shown: shown(points) }, report)?;
    } else if sampled && !of_a_list {
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedOverLimit,
            format!("{name}: {} of its {total} points are shown, evenly spread", shown(points)),
        ));
    }
    // Kept as the file holds them, held in its system when RustGIS converts it (#2032 C2f-4b).
    // Each point is converted once to be checked: one with no place in longitude/latitude is
    // kept too and counted, and a sample keeps the places for its reads to test.
    let (mut not_numbers, mut unplaced, mut beyond) = (0usize, 0usize, 0usize);
    let sample = matches!(plan, Plan::File { sample: true, .. } | Plan::Tile(_));
    let mut places = (sample && transform.is_some()).then(|| Vec::with_capacity(points.len()));
    crate::progress::begin(points.len());
    for (i, p) in points.iter().enumerate() {
        if i.is_multiple_of(4096) {
            crate::progress::step(if i == 0 { 0 } else { 4096 })?;
        }
        let c = Coord::new(p.x, p.y);
        if !c.is_finite() {
            not_numbers += 1;
            continue;
        }
        if let Some(t) = &transform {
            // Counted, not kept: not a missing grid's loss.
            let place = t.to_lonlat_unnoted(c).filter(|l| l.is_finite());
            match place {
                None => unplaced += 1,
                Some(l) if Extent::new(l.x, l.y, l.x, l.y).beyond_lonlat() => beyond += 1,
                Some(_) => {}
            }
            if let Some(places) = &mut places {
                places.push(place.unwrap_or(Coord::new(f64::NAN, f64::NAN)));
            }
        }
    }
    if not_numbers > 0 {
        report.skipped += not_numbers;
        let n = if not_numbers == 1 {
            "one point has a coordinate that isn't a number (NaN or infinite) and was left out".to_string()
        } else {
            format!("{not_numbers} points have a coordinate that isn't a number (NaN or infinite) and were left out")
        };
        report.messages.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedFeature, format!("{name}: {n}")));
    }
    if let (Some(c), Some(_)) = (crs, &transform) {
        let rows = points.len() - not_numbers;
        // A sample counts the points it shows, which the notice above says are a sample.
        let what = if sampled { "points shown" } else { "points" };
        let notes = crate::io::kept_unplaced_note(what, unplaced, unplaced == rows, c).into_iter();
        report
            .messages
            .extend(notes.chain(crate::io::beyond_lonlat_note(what, beyond, c).map(crate::loss::Note::from)).map(|m| m.prefixed(name)));
    }
    kept.places = places;
    Ok(kept)
}

fn read_up_to<R: Read>(r: &mut R, buf: &mut [u8]) -> Result<usize> {
    let mut got = 0;
    while got < buf.len() {
        match r.read(buf.get_mut(got..).unwrap_or_default())? {
            0 => break,
            n => got += n,
        }
    }
    Ok(got)
}

/// Decompresses a LAZ file's first `picks.readable` points in order, keeping those `picks` names;
/// how many were decompressed (fewer when the file is damaged or cut off). With `full`, it stops
/// once that many are kept, and the rest count as read.
fn laz_points<R: Read + Seek + Send + Sync>(
    r: &mut R,
    h: &Header,
    vlr: &[u8],
    picks: &Picks,
    full: Option<usize>,
    out: &mut Vec<Point>,
    brightest: &mut u16,
) -> Result<u64> {
    let vlr = laz::LazVlr::from_buffer(vlr).map_err(|e| DataError::Format(format!("LAZ: {e}")))?;
    r.seek(SeekFrom::Start(u64::from(h.point_offset)))?;
    let mut dec = laz::LasZipDecompressor::new(&mut *r, vlr).map_err(|e| DataError::Format(format!("LAZ: {e}")))?;
    let mut rec = vec![0u8; usize::from(h.record_len)];
    let mut read = 0u64;
    let (mut k, mut next) = (0u64, if picks.n > 0 { picks.at(0) } else { u64::MAX });
    for i in 0..picks.readable {
        if i.is_multiple_of(4096) {
            crate::progress::step(if i == 0 { 0 } else { 4096 })?;
        }
        if dec.decompress_one(&mut rec).is_err() {
            // A cut-off file: the points read so far.
            break;
        }
        read += 1;
        let p = point(h, &rec);
        if let Some(c) = p.as_ref().and_then(|p| p.rgb) {
            *brightest = (*brightest).max(c.into_iter().max().unwrap_or(0));
        }
        if i == next {
            k += 1;
            next = if k < picks.n { picks.at(k) } else { u64::MAX };
            if let Some(p) = p {
                out.push(p);
                if full.is_some_and(|cap| out.len() >= cap) {
                    // The sample is full: the rest of the points count as read.
                    return Ok(picks.readable);
                }
            }
        }
    }
    Ok(read)
}

/// Decompresses a LAZ file's first `readable` points in order, offering each to `sieve`, which puts
/// those it keeps in `out`; how many were decompressed (fewer when the file is damaged or cut off).
fn laz_filtered<R: Read + Seek + Send + Sync>(
    r: &mut R,
    h: &Header,
    vlr: &[u8],
    readable: u64,
    sieve: &mut Sieve<'_>,
    out: &mut Vec<Point>,
) -> Result<u64> {
    let vlr = laz::LazVlr::from_buffer(vlr).map_err(|e| DataError::Format(format!("LAZ: {e}")))?;
    r.seek(SeekFrom::Start(u64::from(h.point_offset)))?;
    let mut dec = laz::LasZipDecompressor::new(&mut *r, vlr).map_err(|e| DataError::Format(format!("LAZ: {e}")))?;
    let mut rec = vec![0u8; usize::from(h.record_len)];
    let mut read = 0u64;
    for i in 0..readable {
        if i.is_multiple_of(4096) {
            crate::progress::step(if i == 0 { 0 } else { 4096 })?;
        }
        if dec.decompress_one(&mut rec).is_err() {
            // A cut-off file: the points read so far.
            break;
        }
        read += 1;
        sieve.offer(h, &rec, out);
    }
    Ok(read)
}

/// Reads a LAS or LAZ file held in memory.
pub fn read_bytes(bytes: &[u8], name: &str, crs: Option<Crs>) -> Result<(Dataset, ReadReport)> {
    read(std::io::Cursor::new(bytes), name, crs)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::lidar_filter::ReturnGroups;

    /// A LAS file built in code: `format`, the points (x, y, z, class) and an optional WKT.
    pub(crate) fn las(minor: u8, format: u8, points: &[(f64, f64, f64, u8)], wkt: Option<&str>) -> Vec<u8> {
        let header_size: u16 = if minor >= 4 { 375 } else { 227 };
        let rec_len = RECORD_LEN[usize::from(format)];
        let vlr = wkt.map(|w| {
            let mut v = vec![0u8; 54];
            v[2..17].copy_from_slice(b"LASF_Projection");
            v[18..20].copy_from_slice(&2112u16.to_le_bytes());
            v[20..22].copy_from_slice(&(w.len() as u16).to_le_bytes());
            v.extend_from_slice(w.as_bytes());
            v
        });
        let vlr_len = vlr.as_ref().map_or(0, Vec::len);
        let point_offset = u32::from(header_size) + vlr_len as u32;
        let mut b = vec![0u8; usize::from(header_size)];
        b[0..4].copy_from_slice(b"LASF");
        b[24] = 1;
        b[25] = minor;
        b[94..96].copy_from_slice(&header_size.to_le_bytes());
        b[96..100].copy_from_slice(&point_offset.to_le_bytes());
        b[100..104].copy_from_slice(&u32::from(vlr.is_some()).to_le_bytes());
        b[104] = format;
        b[105..107].copy_from_slice(&rec_len.to_le_bytes());
        b[107..111].copy_from_slice(&(points.len() as u32).to_le_bytes());
        for (i, s) in [0.01f64, 0.01, 0.01].iter().enumerate() {
            b[131 + i * 8..139 + i * 8].copy_from_slice(&s.to_le_bytes());
        }
        let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
        for p in points {
            for (k, v) in [p.0, p.1, p.2].iter().enumerate() {
                lo[k] = lo[k].min(*v);
                hi[k] = hi[k].max(*v);
            }
        }
        for k in 0..3 {
            b[179 + k * 16..187 + k * 16].copy_from_slice(&hi[k].to_le_bytes());
            b[187 + k * 16..195 + k * 16].copy_from_slice(&lo[k].to_le_bytes());
        }
        if minor >= 4 {
            b[247..255].copy_from_slice(&(points.len() as u64).to_le_bytes());
        }
        if let Some(v) = vlr {
            b.extend_from_slice(&v);
        }
        for p in points {
            let mut r = vec![0u8; usize::from(rec_len)];
            for (k, v) in [p.0, p.1, p.2].iter().enumerate() {
                r[k * 4..k * 4 + 4].copy_from_slice(&((v / 0.01).round() as i32).to_le_bytes());
            }
            r[12..14].copy_from_slice(&100u16.to_le_bytes());
            if format >= 6 {
                r[14] = 0x11;
                r[16] = p.3;
            } else {
                r[14] = 0x09;
                r[15] = p.3;
            }
            if format == 2 {
                r[20..26].copy_from_slice(&[0, 0xFF, 0, 0x80, 0, 0]);
            }
            b.extend_from_slice(&r);
        }
        b
    }

    /// Gives point `i` of a format 2 file from [`las`] these colours.
    pub(crate) fn colour(bytes: &mut [u8], i: usize, rgb: [u16; 3]) {
        let h = header(bytes).unwrap();
        let at = h.point_offset as usize + i * usize::from(h.record_len) + 20;
        for (k, v) in rgb.into_iter().enumerate() {
            bytes[at + k * 2..at + k * 2 + 2].copy_from_slice(&v.to_le_bytes());
        }
    }

    /// A file from [`las`] with its points compressed as LAZ, in chunks of `chunk` points.
    pub(crate) fn laz(plain: &[u8], chunk: u32) -> Vec<u8> {
        let h = header(plain).unwrap();
        let start = h.point_offset as usize;
        let items = laz::LazItemRecordBuilder::default_for_point_format_id(h.format, 0).unwrap();
        let vlr = laz::LazVlrBuilder::new(items).with_fixed_chunk_size(chunk).build();
        let mut data = Vec::new();
        vlr.write_to(&mut data).unwrap();
        let mut record = vec![0u8; 54];
        record[2..16].copy_from_slice(b"laszip encoded");
        record[18..20].copy_from_slice(&22204u16.to_le_bytes());
        record[20..22].copy_from_slice(&(data.len() as u16).to_le_bytes());
        let mut out = plain[..start].to_vec();
        out.extend_from_slice(&record);
        out.extend_from_slice(&data);
        let offset = out.len() as u32;
        out[96..100].copy_from_slice(&offset.to_le_bytes());
        let vlrs = u32::from_le_bytes(out[100..104].try_into().unwrap()) + 1;
        out[100..104].copy_from_slice(&vlrs.to_le_bytes());
        out[104] |= 0x80;
        // Compressed after the header, so the chunk table's place is the file's.
        let mut file = std::io::Cursor::new(out);
        file.set_position(u64::from(offset));
        let mut compressor = laz::LasZipCompressor::new(&mut file, vlr).unwrap();
        for rec in plain[start..].chunks(usize::from(h.record_len)) {
            compressor.compress_one(rec).unwrap();
        }
        compressor.done().unwrap();
        drop(compressor);
        file.into_inner()
    }

    /// A LAZ file reads as the LAS file it was made from (the helper the lists' tests use).
    #[test]
    fn a_laz_file_reads_as_its_las() {
        let points: Vec<_> = (0..10).map(|i| (f64::from(i), 2.0 * f64::from(i), 1.0, 2)).collect();
        let plain = las(2, 2, &points, None);
        let (from_las, _) = read_bytes(&plain, "a", None).unwrap();
        let (from_laz, _) = read_bytes(&laz(&plain, 4), "a", None).unwrap();
        assert_eq!(from_laz.features, from_las.features);
    }

    /// Sets point `i`'s return number and count (and, for an extended format, its overlap flag).
    fn set_returns(bytes: &mut [u8], i: usize, number: u8, count: u8, overlap: bool) {
        let h = header(bytes).unwrap();
        let at = h.point_offset as usize + i * usize::from(h.record_len);
        if h.format >= 6 {
            bytes[at + 14] = number | (count << 4);
            bytes[at + 15] = if overlap { 0x08 } else { 0 };
        } else {
            bytes[at + 14] = number | (count << 3);
        }
    }

    fn filtered(bytes: &[u8], filter: &PointFilter, cap: usize) -> Result<Cloud> {
        read_points(std::io::Cursor::new(bytes), "t", None, true, cap, filter)
    }

    fn classes_of(c: &Cloud) -> Vec<i64> {
        c.ds.features.rows().map(|f| if let crate::value::ValueRef::Int(v) = f.value(2) { v } else { -1 }).collect()
    }

    /// The filter acts on the points as the file holds them: classes, return groups, the overlap
    /// flag; the user's choice is said without a loss code, and no filter says nothing.
    #[test]
    fn a_filter_keeps_the_points_it_names_and_says_how_many() {
        let classes = [2u8, 1, 2, 6, 2, 7, 2, 1];
        let pts: Vec<_> = classes.iter().enumerate().map(|(i, c)| (i as f64, 0.0, 1.0, *c)).collect();
        for (minor, format) in [(2, 1), (4, 6)] {
            let mut bytes = las(minor, format, &pts, None);
            // Point 2 is the first of two returns, point 4 the last of two, point 6 flagged overlap.
            set_returns(&mut bytes, 2, 1, 2, false);
            set_returns(&mut bytes, 4, 2, 2, false);
            set_returns(&mut bytes, 6, 1, 1, format >= 6);
            let ground = filtered(&bytes, &PointFilter::classes([2]), 100).unwrap();
            assert_eq!(classes_of(&ground), [2, 2, 2, 2], "format {format}");
            let note = ground.report.messages.iter().find(|m| m.contains("kept by the filter")).unwrap();
            assert!(note.text.contains("4 of 8") && note.text.contains("Ground"), "{}", note.text);
            assert!(ground.report.messages.iter().all(|m| m.loss.is_none()), "a choice is not a loss: {:?}", ground.report.messages);
            let last = PointFilter::new(0..=255, ReturnGroups::SINGLE.with(ReturnGroups::LAST), false);
            let kept = filtered(&bytes, &last, 100).unwrap();
            assert_eq!(kept.ds.features.len(), 7, "all but the first of two");
            if format >= 6 {
                let no_overlap = PointFilter::new(0..=255, ReturnGroups::ALL, true);
                assert_eq!(filtered(&bytes, &no_overlap, 100).unwrap().ds.features.len(), 7);
            }
            // No filter: the sample reads as before and says nothing of one.
            let all = filtered(&bytes, &PointFilter::keep_all(), 100).unwrap();
            assert_eq!(all.ds.features.len(), 8);
            assert!(all.report.messages.is_empty(), "{:?}", all.report.messages);
        }
    }

    /// Without overlap points, a file of a format with no overlap flag loses its class 12; one with
    /// the flag keeps that class, reserved there.
    #[test]
    fn overlap_is_class_12_in_a_format_without_the_flag() {
        let pts = [(0.0, 0.0, 1.0, 2), (1.0, 0.0, 1.0, 12), (2.0, 0.0, 1.0, 2)];
        let no_overlap = PointFilter::new(0..=255, ReturnGroups::ALL, true);
        for (minor, format, classes) in [(2, 1, &[2, 2][..]), (4, 6, &[2, 12, 2])] {
            let plain = las(minor, format, &pts, None);
            for file in [laz(&plain, 5), plain] {
                assert_eq!(classes_of(&filtered(&file, &no_overlap, 100).unwrap()), classes, "format {format}");
            }
        }
    }

    #[test]
    fn a_filter_that_keeps_nothing_is_an_error_that_says_why() {
        let bytes = las(2, 1, &[(0.0, 0.0, 1.0, 2), (1.0, 0.0, 1.0, 2)], None);
        let err = filtered(&bytes, &PointFilter::classes([6]), 100).err().unwrap().to_string();
        assert!(err.contains("no point passes the filter") && err.contains("Building") && err.contains("2 points"), "{err}");
    }

    /// The sample is spread over the points the filter kept, not over the file: a thin class of a
    /// large file still shows up to the cap, evenly, and the same on every run.
    #[test]
    fn the_sample_is_spread_over_the_kept_points_and_is_the_same_each_time() {
        let pts: Vec<_> = (0..1000).map(|i| (f64::from(i), 0.0, 1.0, if i % 4 == 0 { 2 } else { 1 })).collect();
        let bytes = las(2, 1, &pts, None);
        let first = filtered(&bytes, &PointFilter::classes([2]), 20).unwrap();
        let again = filtered(&bytes, &PointFilter::classes([2]), 20).unwrap();
        assert_eq!(first.ds.features, again.ds.features);
        let xs: Vec<f64> =
            first.ds.features.rows().map(|f| if let Some(Geometry::Point(c)) = f.geometry().as_deref() { c.x } else { f64::NAN }).collect();
        // 250 points kept, 20 allowed: between 10 and 20 shown, every one of class 2, the first
        // kept point among them, at an even step.
        assert!((10..=20).contains(&xs.len()), "{}", xs.len());
        assert_eq!(xs[0], 0.0);
        let step = xs[1] - xs[0];
        assert!(xs.windows(2).all(|w| (w[1] - w[0] - step).abs() < 1e-9), "{xs:?}");
        assert!(classes_of(&first).iter().all(|c| *c == 2));
        let said = &first.report.messages;
        assert!(said.iter().any(|m| m.loss.is_none() && m.contains("250 of 1000 points kept")), "{said:?}");
        assert!(
            said.iter().any(|m| m.loss == Some(crate::loss::LossCode::DroppedOverLimit) && m.contains("of the 250 points the filter kept")),
            "{said:?}"
        );
    }

    /// A LAZ file reads, through the filter, as the LAS file it was made from.
    #[test]
    fn a_laz_file_filters_as_its_las_does() {
        let pts: Vec<_> = (0..40).map(|i| (f64::from(i), 0.0, 1.0, (i % 3) as u8)).collect();
        let plain = las(2, 1, &pts, None);
        let filter = PointFilter::classes([1, 2]);
        let from_las = filtered(&plain, &filter, 15).unwrap();
        let from_laz = filtered(&laz(&plain, 7), &filter, 15).unwrap();
        assert_eq!(from_laz.ds.features, from_las.ds.features);
        assert_eq!(from_laz.report.messages, from_las.report.messages);
    }

    #[test]
    fn a_filtered_read_of_a_cut_off_or_hostile_file_never_panics() {
        let pts: Vec<_> = (0..20).map(|i| (f64::from(i), 0.0, 1.0, 2)).collect();
        let bytes = las(4, 6, &pts, None);
        let packed = laz(&bytes, 5);
        for cut in [bytes.len(), bytes.len() - 7, bytes.len() / 2, 400, 376, 10, 0] {
            let _ = filtered(&bytes[..cut], &PointFilter::classes([2]), 8);
            let _ = filtered(&packed[..cut.min(packed.len())], &PointFilter::without_noise(), 8);
        }
        let cut = filtered(&bytes[..bytes.len() - 7], &PointFilter::classes([2]), 100).unwrap();
        let said = &cut.report.messages;
        assert!(said.iter().any(|m| m.contains("ends before its last points (1 of 20 couldn't be read)")), "{said:?}");
    }

    /// A filter no point can pass is refused before the points are read, even of a file without any
    /// after its header; a file that says it has none is an empty layer, as without a filter.
    #[test]
    fn an_empty_filter_is_refused_and_an_empty_file_is_not() {
        let bytes = las(2, 1, &[(0.0, 0.0, 1.0, 2)], None);
        for empty in [PointFilter::classes([]), PointFilter::new(0..=255, ReturnGroups::NONE, false)] {
            for file in [&bytes[..], &bytes[..227]] {
                let err = filtered(file, &empty, 100).err().unwrap().to_string();
                assert!(err.contains("no point passes the filter") && !err.contains("points read"), "{err}");
            }
        }
        let none = filtered(&las(2, 1, &[], None), &PointFilter::classes([2]), 100).unwrap();
        assert_eq!((none.ds.features.len(), none.count), (0, 0));
    }

    /// A file cut off before its first point is said to be damaged; one cut off later, with nothing
    /// kept before, says how many points weren't read.
    #[test]
    fn a_cut_off_file_is_not_blamed_on_the_filter() {
        let bytes = las(2, 1, &[(0.0, 0.0, 1.0, 1), (1.0, 0.0, 1.0, 2), (2.0, 0.0, 1.0, 2)], None);
        let err = |cut: usize| filtered(&bytes[..cut], &PointFilter::classes([2]), 100).err().unwrap().to_string();
        assert!(err(227).contains("cut-off file") && !err(227).contains("filter"), "{}", err(227));
        let late = err(227 + usize::from(RECORD_LEN[1]));
        assert!(late.contains("among the 1 points read") && late.contains("2 more couldn't be read"), "{late}");
    }

    /// The count is of the points the filter kept; those that couldn't be read are counted
    /// separately rather than added to it.
    #[test]
    fn a_filtered_count_is_the_filters() {
        let pts: Vec<_> = (0..100).map(|i| (f64::from(i), 0.0, 1.0, if i % 4 == 0 { 2 } else { 1 })).collect();
        let bytes = las(2, 1, &pts, None);
        let ground = PointFilter::classes([2]);
        for file in [bytes.clone(), laz(&bytes, 9)] {
            let whole = filtered(&file, &ground, 1000).unwrap();
            assert_eq!((whole.count, whole.unread), (25, 0));
            let sampled = filtered(&file, &ground, 10).unwrap();
            assert_eq!((sampled.count, sampled.unread), (25, 0), "a sample of them stands for them all");
        }
        // Forty of the hundred are cut off: 15 of ground read, and 40 no one can ask.
        let cut = bytes.len() - 40 * usize::from(RECORD_LEN[1]);
        let partial = filtered(&bytes[..cut], &ground, 1000).unwrap();
        assert_eq!((partial.count, partial.unread), (15, 40));
        // A LAZ file whose stream ends after 60 of the 100 points its header claims: 15 kept, 40 unread.
        let mut cut_laz = laz(&las(2, 1, &pts[..60], None), 20);
        cut_laz[107..111].copy_from_slice(&100u32.to_le_bytes());
        let partial_laz = filtered(&cut_laz, &ground, 1000).unwrap();
        assert_eq!((partial_laz.count, partial_laz.unread), (15, 40));
        assert_eq!(partial_laz.ds.features.len(), 15);
        // Unfiltered cut-off keeps its meaning: header count includes unread points, unread is 0.
        let plain = filtered(&bytes[..cut], &PointFilter::keep_all(), 1000).unwrap();
        assert_eq!((plain.count, plain.unread), (100, 0));
    }

    /// The source a filtered read opens says the filtered layer's size, as its count and as what a
    /// view of it all matches, and is whole only when all of that is held and nothing went unread.
    #[test]
    fn a_filtered_source_says_the_size_of_what_the_filter_kept() {
        use crate::source::{FeatureSource, Request, WindowRowOrder, lidar::LidarSource};
        let pts: Vec<_> = (0..100).map(|i| (f64::from(i), 0.0, 1.0, if i % 4 == 0 { 2 } else { 1 })).collect();
        let bytes = las(2, 1, &pts, None);
        let ground = PointFilter::classes([2]);
        let req = Request { extent: None, limit: 1000, own: None };
        let source = LidarSource::open_bytes_filtered(&bytes, "t", None, &ground).unwrap();
        assert_eq!(source.info().count, Some(25));
        let all = source.read(&req).unwrap();
        assert_eq!((all.matched, all.features.len(), all.complete), (25, 25, true));
        assert!(matches!(source.window_row_order(&all), Some(WindowRowOrder::IdsStartingAt(0))));
        assert_eq!(source.holds_more_than(25), None);
        assert!(crate::source::materialize(&source).is_ok());
        // Cut off: count and matched are the 15 kept, not whole, no row order.
        let cut = &bytes[..bytes.len() - 40 * usize::from(RECORD_LEN[1])];
        let source = LidarSource::open_bytes_filtered(cut, "t", None, &ground).unwrap();
        assert_eq!(source.info().count, Some(15));
        let all = source.read(&req).unwrap();
        assert_eq!((all.matched, all.features.len(), all.complete), (15, 15, false));
        assert!(source.window_row_order(&all).is_none());
        assert_eq!(source.holds_more_than(15), Some(true));
        assert!(crate::source::materialize(&source).is_err());
        let box_req = Request { extent: Some(Extent::new(-1.0, -1.0, 100.0, 1.0)), limit: 1000, own: None };
        assert!(!source.read(&box_req).unwrap().complete);
        // A LAZ file whose stream ends after 60 of 100 points: kept count only, not whole.
        let mut cut_laz = laz(&las(2, 1, &pts[..60], None), 20);
        cut_laz[107..111].copy_from_slice(&100u32.to_le_bytes());
        let source = LidarSource::open_bytes_filtered(&cut_laz, "t", None, &ground).unwrap();
        assert_eq!(source.info().count, Some(15));
        let all = source.read(&req).unwrap();
        assert_eq!((all.matched, all.features.len(), all.complete), (15, 15, false));
        assert!(source.window_row_order(&all).is_none());
        assert_eq!(source.holds_more_than(15), Some(true));
        assert!(crate::source::materialize(&source).is_err());
        // An unfiltered cut-off file is still not complete.
        let plain_cut = LidarSource::open_bytes(cut, "t").unwrap();
        let all = plain_cut.read(&req).unwrap();
        assert_eq!((plain_cut.info().count, all.matched, all.features.len(), all.complete), (Some(100), 100, 60, false));
        assert!(plain_cut.window_row_order(&all).is_none());
        assert!(crate::source::materialize(&plain_cut).is_err());
    }

    /// A whole-cloud check refuses unread points with true numbers in its message, as well as a
    /// cloud holding fewer points than its count.
    #[test]
    fn a_whole_read_refuses_unread_points() {
        let pts: Vec<_> = (0..100).map(|i| (f64::from(i), 0.0, 1.0, if i % 4 == 0 { 2 } else { 1 })).collect();
        let bytes = las(2, 1, &pts, None);
        let ground = PointFilter::classes([2]);
        let whole = filtered(&bytes, &ground, 1000).unwrap();
        assert!(ensure_whole("t", &whole).is_ok());
        let cut = &bytes[..bytes.len() - 40 * usize::from(RECORD_LEN[1])];
        let cut_filtered = filtered(cut, &ground, 1000).unwrap();
        let err = ensure_whole("t", &cut_filtered).unwrap_err().to_string();
        assert!(err.contains("could not read the whole cloud") && err.contains("15 kept, 40 couldn't be read"), "{err}");
        let thinned_cut = filtered(cut, &ground, 8).unwrap();
        let err = ensure_whole("t", &thinned_cut).unwrap_err().to_string();
        assert!(err.contains("of 15 kept, 40 couldn't be read"), "{err}");
        let plain_err = read_bytes(cut, "t", None).unwrap_err().to_string();
        assert!(plain_err.contains("could not read the whole cloud (60 of 100 points;"), "{plain_err}");
    }

    #[test]
    fn a_plain_tile_worker_cannot_start_a_laz_decoder() {
        let bytes = las(2, 1, &[(0.0, 0.0, 1.0, 2)], None);
        let compressed = laz(&bytes, 8);
        let share = Share { points: 1, decompress: None };
        let read = read_tile(std::io::Cursor::new(&compressed), "tile", Given::default(), share);
        assert!(matches!(read, Err(DataError::Format(message)) if message.contains("compression changed")));
    }

    #[test]
    fn an_empty_tile_borrows_the_serial_slot_for_extended_wkt_only() {
        let mut bytes = las(4, 6, &[], None);
        let slot = std::sync::Mutex::new(());
        let calls = std::cell::Cell::new(0);
        let borrow = || {
            calls.set(calls.get() + 1);
            slot.try_lock().unwrap()
        };
        let given = Given { wkt_slot: Some(&borrow), ..Given::default() };
        let share = Share { points: 0, decompress: None };
        let read = |data: &[u8], given| read_tile(std::io::Cursor::new(data), "tile", given, share).unwrap();
        assert_eq!(read(&bytes, given).count, 0);
        assert_eq!(calls.get(), 0);

        // An extended record can hold half a million numbers in less than one MiB.
        let wkt = format!("A[{}0]", "0,".repeat(499_999));
        let at = bytes.len() as u64;
        bytes[235..243].copy_from_slice(&at.to_le_bytes());
        bytes[243..247].copy_from_slice(&1u32.to_le_bytes());
        let mut record = [0; 60];
        record[18..20].copy_from_slice(&2112u16.to_le_bytes());
        record[20..28].copy_from_slice(&(wkt.len() as u64).to_le_bytes());
        bytes.extend_from_slice(&record);
        bytes.extend_from_slice(wkt.as_bytes());
        assert_eq!(read(&bytes, Given { over: Some(Crs::LonLat), ..given }).count, 0);
        assert_eq!(calls.get(), 0);
        let tile = read(&bytes, given);
        assert_eq!(calls.get(), 1);
        assert!(slot.try_lock().is_ok());
        assert_eq!(tile.declared.as_deref(), Some(wkt.as_str()));
    }

    #[test]
    fn duplicate_projection_records_keep_the_first_and_still_check_the_last() {
        let mut record = vec![0; 54];
        record[18..20].copy_from_slice(&2112u16.to_le_bytes());
        record[20..22].copy_from_slice(&1u16.to_le_bytes());
        let mut bytes = Vec::new();
        for value in 1..=3 {
            bytes.extend_from_slice(&record);
            bytes.push(value);
        }
        let read = |b: &[u8]| read_vlrs(&mut std::io::Cursor::new(b), 0, 3, false, None);
        let kept = read(&bytes).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].data, [1]);
        bytes.pop();
        assert!(read(&bytes).is_err());
    }

    /// A list's tiles have no filter yet: one asked for is refused, not left out unsaid.
    #[test]
    fn a_filter_on_a_lists_tile_is_refused() {
        let bytes = las(2, 1, &[(0.0, 0.0, 1.0, 2)], None);
        let plan = Plan::Tile(Share { points: 1, decompress: None });
        let read = |f: &PointFilter| points_of(std::io::Cursor::new(&bytes), "t", Given::default(), plan, f);
        assert!(read(&PointFilter::keep_all()).is_ok());
        assert!(read(&PointFilter::classes([2])).err().unwrap().to_string().contains("can't be filtered"));
    }

    /// Whether a file's colours are 8-bit or 16-bit is told from every point looked at, so dim
    /// points kept beside bright ones left out show as they do without the filter.
    #[test]
    fn a_filter_doesnt_change_how_colours_are_read() {
        let mut b = las(2, 2, &[(0.0, 0.0, 1.0, 2), (1.0, 0.0, 1.0, 1)], None);
        for (k, value) in [200u16, 0xFF00].into_iter().enumerate() {
            let at = 227 + k * usize::from(RECORD_LEN[2]) + 20;
            for c in 0..3 {
                b[at + c * 2..at + c * 2 + 2].copy_from_slice(&value.to_le_bytes());
            }
        }
        for file in [b.clone(), laz(&b, 5)] {
            let all = filtered(&file, &PointFilter::keep_all(), 10).unwrap();
            let kept = filtered(&file, &PointFilter::classes([2]), 10).unwrap();
            assert_eq!(kept.ds.features.len(), 1);
            assert_eq!(kept.ds.features[0].attrs, all.ds.features[0].attrs);
            assert_eq!(kept.ds.features[0].attrs[4], Value::Int(0), "200 of 65,535 is dark");
        }
    }

    /// Past the cap an unfiltered read tells the colours from its sample alone: a bright point
    /// between two of its picks goes unseen there, and is seen by a filtered read, which looks at
    /// every point.
    #[test]
    fn past_the_cap_only_a_filtered_read_sees_every_colour() {
        let pts: Vec<_> = (0..4).map(|i| (f64::from(i), 0.0, 1.0, if i == 1 { 1 } else { 2 })).collect();
        let mut b = las(2, 2, &pts, None);
        for (k, value) in [200u16, 0xFF00, 200, 200].into_iter().enumerate() {
            let at = 227 + k * usize::from(RECORD_LEN[2]) + 20;
            for c in 0..3 {
                b[at + c * 2..at + c * 2 + 2].copy_from_slice(&value.to_le_bytes());
            }
        }
        // Points 0 and 2 are the sample.
        let all = filtered(&b, &PointFilter::keep_all(), 2).unwrap();
        assert_eq!(all.ds.features[0].attrs[4], Value::Int(200));
        let kept = filtered(&b, &PointFilter::classes([2]), 2).unwrap();
        assert_eq!(kept.ds.features[0].attrs[4], Value::Int(0));
    }

    /// The points said to be shown are those in the layer, without the ones left out because their
    /// place isn't a number.
    #[test]
    fn a_sample_counts_only_the_points_it_shows() {
        let pts: Vec<_> = (0..8).map(|i| (f64::from(i), 0.0, 1.0, 2)).collect();
        let mut b = las(2, 1, &pts, None);
        // Stored as 100 for each unit: from the second unit on, x is past the largest number.
        b[131..139].copy_from_slice(&1e306f64.to_le_bytes());
        for (filter, said) in [(PointFilter::classes([2]), "1 of the 8 points"), (PointFilter::keep_all(), "1 of its 8 points")] {
            let read = filtered(&b, &filter, 4).unwrap();
            assert_eq!(read.ds.features.len(), 1);
            assert!(read.report.messages.iter().any(|m| m.contains(said)), "{:?}", read.report.messages);
        }
    }

    /// A filtered read counts its progress against every record it goes through.
    #[test]
    fn a_filtered_reads_progress_stays_within_its_total() {
        use std::sync::{Arc, Mutex};
        /// Each step's total, and how far it came.
        #[derive(Default)]
        struct Steps(Mutex<Vec<(u64, u64)>>);
        impl crate::progress::Probe for Steps {
            fn cancelled(&self) -> bool {
                false
            }
            fn begin(&self, total: u64) {
                self.0.lock().unwrap().push((total, 0));
            }
            fn advance(&self, n: u64) {
                if let Some(step) = self.0.lock().unwrap().last_mut() {
                    step.1 += n;
                }
            }
        }
        let pts: Vec<_> = (0..10_000).map(|i| (f64::from(i), 0.0, 1.0, 2)).collect();
        let bytes = las(2, 1, &pts, None);
        for file in [bytes.clone(), laz(&bytes, 5000)] {
            let steps = Arc::new(Steps::default());
            let installed = crate::progress::install(Some(steps.clone()));
            filtered(&file, &PointFilter::classes([2]), 20).unwrap();
            drop(installed);
            let steps = steps.0.lock().unwrap();
            assert_eq!(steps[0], (10_000, 8192), "{steps:?}");
            assert!(steps.iter().all(|(total, done)| done <= total), "{steps:?}");
        }
    }

    #[test]
    fn colours_and_cut_off_geokeys() {
        // Colours that never pass 255 are 8-bit values, kept as they are.
        let mut b = las(2, 2, &[(10.0, 50.0, 1.0, 2), (10.5, 50.5, 2.0, 2)], None);
        for k in 0..2 {
            let at = 227 + k * usize::from(RECORD_LEN[2]) + 20;
            b[at..at + 6].copy_from_slice(&[200, 0, 100, 0, 50, 0]);
        }
        let (ds, _) = read_bytes(&b, "t", None).unwrap();
        assert_eq!(&ds.features[0].attrs[4..], &[Value::Int(200), Value::Int(100), Value::Int(50)]);
        // GeoTIFF keys claiming three entries but cut off after the first: its code stands.
        let mut data = Vec::new();
        for v in [1u16, 1, 0, 3, 3072, 0, 1, 32633] {
            data.extend_from_slice(&v.to_le_bytes());
        }
        data.extend_from_slice(&2048u16.to_le_bytes());
        let keys = Vlr { user: "LASF_Projection".into(), record: 34735, data };
        assert!(matches!(crs_of(&[keys], None), Some(Ok((c, notes))) if c == Crs::from_epsg(32633).unwrap() && notes.is_empty()));
    }

    #[test]
    fn reads_formats_and_versions() {
        let pts = [(10.0, 50.0, 300.5, 2), (10.5, 50.5, 310.25, 6)];
        for (minor, format) in [(0, 0), (2, 1), (2, 2), (3, 3), (4, 6), (4, 7), (4, 10)] {
            let (ds, report) = read_bytes(&las(minor, format, &pts, None), "t", None).unwrap();
            assert_eq!(ds.features.len(), 2, "1.{minor} format {format}");
            assert!(report.messages.is_empty(), "{:?}", report.messages);
            let f = &ds.features[1];
            assert_eq!(f.geometry, Some(Geometry::Point(Coord::new(10.5, 50.5))));
            assert_eq!(f.attrs[0], Value::Float(310.25));
            assert_eq!(f.attrs[2], Value::Int(6));
            assert_eq!(f.attrs[3], Value::Int(1));
            assert_eq!(ds.fields.len(), if matches!(format, 2 | 3 | 7 | 10) { 7 } else { 4 });
        }
        // 16-bit colours come out in 8 bits.
        let (ds, _) = read_bytes(&las(2, 2, &pts, None), "t", None).unwrap();
        assert_eq!(&ds.features[0].attrs[4..], &[Value::Int(255), Value::Int(128), Value::Int(0)]);
    }

    #[test]
    fn reprojects_and_samples() {
        // UTM 32N metres, with a WKT record.
        let wkt = r#"PROJCS["WGS 84 / UTM zone 32N",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",9],PARAMETER["scale_factor",0.9996],PARAMETER["false_easting",500000],PARAMETER["false_northing",0],UNIT["metre",1],AUTHORITY["EPSG","32632"]]"#;
        let (ds, _) = read_bytes(&las(2, 0, &[(500000.0, 5_000_000.0, 1.0, 1)], Some(wkt)), "t", None).unwrap();
        // Kept as the file holds it, held in its system, and placed at 9°E through it.
        assert_eq!(ds.held_in, Crs::Epsg(32632));
        assert_eq!(ds.crs, Some(Crs::Epsg(32632)));
        assert_eq!(ds.features[0].geometry, Some(Geometry::Point(Coord::new(500000.0, 5_000_000.0))));
        let Geometry::Point(c) = ds.geometry_to_lonlat(ds.features[0].geometry.as_ref().unwrap()).unwrap().into_owned() else { panic!() };
        assert!((c.x - 9.0).abs() < 1e-6 && (c.y - 45.1535).abs() < 0.001, "{c:?}");
        // Projected coordinates with no system: kept, and said.
        let (ds, report) = read_bytes(&las(2, 0, &[(500000.0, 5_000_000.0, 1.0, 1)], None), "t", None).unwrap();
        assert_eq!(ds.features.len(), 1);
        assert!(report.messages.iter().any(|m| m.contains("doesn't say its coordinate system")));
        let (ds, report) = read_bytes(&las(2, 0, &[(500000.0, 5_000_000.0, 1.0, 1)], None), "t", Some(Crs::Epsg(32632))).unwrap();
        assert!(report.messages.is_empty());
        assert_eq!(ds.held_in, Crs::Epsg(32632));
        assert!(matches!(ds.features[0].geometry, Some(Geometry::Point(c)) if c.x == 500000.0));
    }

    /// What reading a WKT record finds is said: UTM zone 17N on NAD 27 bound to WGS 84 by an NTv2
    /// grid, as PROJ 9.8.1 writes it, is read without the grid, which is said. The WGS 84 zone of
    /// `reprojects_and_samples` says nothing (#1678).
    #[test]
    fn a_wkt_records_notes_are_said() {
        let bound = crate::raster::wkt::tests::BOUND_BY_A_GRID;
        let (ds, report) = read_bytes(&las(2, 0, &[(500000.0, 4_800_000.0, 1.0, 1)], Some(bound)), "t", None).unwrap();
        // On UTM zone 17N's central meridian, 81°W.
        let lonlat = ds.geometry_to_lonlat(ds.features[0].geometry.as_ref().unwrap()).unwrap().into_owned();
        assert!(matches!(lonlat, Geometry::Point(c) if (c.x + 81.0).abs() < 1e-3), "{lonlat:?}");
        let said = "t: the coordinate system: the file's NTv2 transformation to WGS 84 (conus) isn't applied, so positions may be off by as much as that shift";
        assert_eq!(report.messages, [crate::loss::Note::loss(crate::loss::LossCode::ApproximatedTransformation, said)]);
        let utm32 = r#"PROJCS["WGS 84 / UTM zone 32N",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",9],PARAMETER["scale_factor",0.9996],PARAMETER["false_easting",500000],PARAMETER["false_northing",0],UNIT["metre",1],AUTHORITY["EPSG","32632"]]"#;
        let (_, report) = read_bytes(&las(2, 0, &[(500000.0, 5_000_000.0, 1.0, 1)], Some(utm32)), "t", None).unwrap();
        assert!(report.messages.is_empty(), "{:?}", report.messages);
    }

    /// A WKT record with a vertical system after its own (`PROJCS[...],VERTCS[...]`, #4827) or
    /// wrapped in a compound system (`COMPD_CS[...]` / `COMPOUNDCRS[...]`, #4859) reads its
    /// horizontal system and says `dropped.vertical-crs` with its own loss code, while the
    /// horizontal form alone says nothing. Trailing vertical systems after another body's system
    /// are still refused; compound systems on another body report the dropped vertical system.
    #[test]
    fn a_wkt_record_with_a_vertical_system_after_its_own_says_it_is_not_kept() {
        let utm32 = r#"PROJCS["WGS 84 / UTM zone 32N",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",9],PARAMETER["scale_factor",0.9996],PARAMETER["false_easting",500000],PARAMETER["false_northing",0],UNIT["metre",1],AUTHORITY["EPSG","32632"]]"#;
        let utm2 = r#"PROJCRS["WGS 84 / UTM zone 32N",BASEGEOGCRS["WGS 84",DATUM["World Geodetic System 1984",ELLIPSOID["WGS 84",6378137,298.257223563,LENGTHUNIT["metre",1]]],PRIMEM["Greenwich",0,ANGLEUNIT["degree",0.0174532925199433]],ID["EPSG",4326]],CONVERSION["UTM zone 32N",METHOD["Transverse Mercator",ID["EPSG",9807]],PARAMETER["Latitude of natural origin",0,ANGLEUNIT["degree",0.0174532925199433],ID["EPSG",8801]],PARAMETER["Longitude of natural origin",9,ANGLEUNIT["degree",0.0174532925199433],ID["EPSG",8802]],PARAMETER["Scale factor at natural origin",0.9996,SCALEUNIT["unity",1],ID["EPSG",8805]],PARAMETER["False easting",500000,LENGTHUNIT["metre",1],ID["EPSG",8806]],PARAMETER["False northing",0,LENGTHUNIT["metre",1],ID["EPSG",8807]]],CS[Cartesian,2],AXIS["(E)",east,ORDER[1],LENGTHUNIT["metre",1]],AXIS["(N)",north,ORDER[2],LENGTHUNIT["metre",1]],ID["EPSG",32632]]"#;
        let heights = r#",VERTCS["NAVD_1988",VDATUM["North_American_Vertical_Datum_1988"],PARAMETER["Vertical_Shift",0.0],PARAMETER["Direction",1.0],UNIT["Meter",1.0]]"#;
        let vert_cs = r#"VERT_CS["NAVD88 height",VERT_DATUM["North American Vertical Datum 1988",2005],UNIT["metre",1]]"#;
        let vertcrs = r#"VERTCRS["EGM2008 height",VDATUM["EGM2008 geoid"],CS[vertical,1],AXIS["gravity-related height (H)",up,LENGTHUNIT["metre",1]]]"#;
        let with_heights = format!("{utm32}{heights}");
        let compd_cs = format!(r#"COMPD_CS["UTM 32N + NAVD88 height",{utm32},{vert_cs}]"#);
        let compound_crs = format!(r#"COMPOUNDCRS["UTM 32N + EGM2008 height",{utm2},{vertcrs}]"#);
        for (wkt, expected_name) in [
            (with_heights.as_str(), Some("'NAVD_1988'")),
            (utm32, None),
            (compd_cs.as_str(), Some("'NAVD88 height'")),
            (compound_crs.as_str(), Some("'EGM2008 height'")),
            (utm2, None),
        ] {
            let expected_dropped = usize::from(expected_name.is_some());
            let bytes = las(2, 0, &[(500000.0, 5_000_000.0, 1.0, 1)], Some(wkt));
            let (ds, report) = read_bytes(&bytes, "t", None).unwrap();
            assert_eq!(ds.crs, Some(Crs::Epsg(32632)));
            assert_eq!(ds.held_in, Crs::Epsg(32632));
            let lonlat = ds.geometry_to_lonlat(ds.features[0].geometry.as_ref().unwrap()).unwrap().into_owned();
            assert!(matches!(lonlat, Geometry::Point(c) if (c.x - 9.0).abs() < 1e-6 && (c.y - 45.1535).abs() < 0.001), "{lonlat:?}");
            let dropped: Vec<_> = report.messages.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedVerticalCrs)).collect();
            assert_eq!(dropped.len(), expected_dropped, "{:?}", report.messages);
            if let Some(name) = expected_name {
                assert!(dropped.iter().all(|n| n.text.contains(name)), "{dropped:?}");
            }
            assert!(report.messages.iter().all(|n| n.loss != Some(crate::loss::LossCode::AssumedCrs)), "{:?}", report.messages);
            let src = crate::source::open_bytes("t.las", bytes, None).unwrap();
            assert_eq!(
                src.info().notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedVerticalCrs)).count(),
                expected_dropped,
                "{:?}",
                src.info().notes
            );
        }
        // Beside another loss, each keeps its own loss code.
        let both_wkt = format!("{}{heights}", crate::raster::wkt::tests::BOUND_BY_A_GRID);
        let (_, report) = read_bytes(&las(2, 0, &[(500000.0, 4_800_000.0, 1.0, 1)], Some(&both_wkt)), "t", None).unwrap();
        assert_eq!(report.messages.len(), 2, "{:?}", report.messages);
        assert!(report.messages.iter().any(|n| n.loss == Some(crate::loss::LossCode::ApproximatedTransformation)), "{:?}", report.messages);
        assert!(report.messages.iter().any(|n| n.loss == Some(crate::loss::LossCode::DroppedVerticalCrs)), "{:?}", report.messages);
        // After another body's system, trailing VERTCS is still refused; a compound system reports
        // its dropped vertical system beside the body's note.
        let mars = r#"GEOGCS["Mars_2015_Ocentric",DATUM["D_Mars_2015",SPHEROID["Mars_2015",3396190.0,0]],PRIMEM["Reference_Meridian",0.0],UNIT["Degree",0.0174532925199433]]"#;
        let (_, report) = read_bytes(&las(2, 0, &[(10.0, 20.0, 1.0, 1)], Some(&format!("{mars}{heights}"))), "t", None).unwrap();
        assert!(report.messages.iter().all(|n| n.loss != Some(crate::loss::LossCode::DroppedVerticalCrs)), "{:?}", report.messages);
        assert!(report.messages.iter().any(|n| n.loss == Some(crate::loss::LossCode::AssumedCrs)), "{:?}", report.messages);
        let (ds, report) =
            read_bytes(&las(2, 0, &[(10.0, 20.0, 1.0, 1)], Some(&format!(r#"COMPD_CS["m",{mars},{vert_cs}]"#))), "t", None).unwrap();
        assert!(ds.crs.is_some_and(Crs::is_planetary), "{:?}", ds.crs);
        assert!(report.messages.iter().any(|n| n.loss == Some(crate::loss::LossCode::DroppedVerticalCrs)), "{:?}", report.messages);
        assert!(report.messages.iter().all(|n| n.loss != Some(crate::loss::LossCode::AssumedCrs)), "{:?}", report.messages);
        // Real-world KyFromAbove Phase 3 LAS 1.4 record: numeric EPSG authorities, ESRI VERTCS with
        // VDATUM/PARAMETERs, and the LAS standard's trailing NUL byte.
        let ky = concat!(
            r#"PROJCS["NAD_1983_StatePlane_Kentucky_FIPS_1600_Feet",GEOGCS["GCS_North_American_1983",DATUM["D_North_American_1983",SPHEROID["GRS_1980",6378137.0,298.257222101]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Lambert_Conformal_Conic"],PARAMETER["False_Easting",4921250.0],PARAMETER["False_Northing",3280833.333333333],PARAMETER["Central_Meridian",-85.75],PARAMETER["Standard_Parallel_1",37.08333333333334],PARAMETER["Standard_Parallel_2",38.66666666666666],PARAMETER["Latitude_Of_Origin",36.33333333333334],UNIT["Foot_US",0.3048006096012192],AUTHORITY["EPSG",3089]],"#,
            r#"VERTCS["NAVD88_height_(ftUS)",VDATUM["North_American_Vertical_Datum_1988"],PARAMETER["Vertical_Shift",0.0],PARAMETER["Direction",1.0],UNIT["Foot_US",0.3048006096012192],AUTHORITY["EPSG",6360]]"#,
            "\0"
        );
        let (ds, report) = read_bytes(&las(4, 8, &[(4_921_250.0, 3_280_833.33, 800.0, 2)], Some(ky)), "ky", None).unwrap();
        assert_eq!(ds.crs, Some(Crs::Epsg(3089)));
        assert_eq!(ds.held_in, Crs::Epsg(3089));
        let lonlat = ds.geometry_to_lonlat(ds.features[0].geometry.as_ref().unwrap()).unwrap().into_owned();
        assert!(matches!(lonlat, Geometry::Point(c) if (c.x + 85.75).abs() < 1e-4 && (c.y - 36.3333).abs() < 1e-4), "{lonlat:?}");
        assert_eq!(report.messages.len(), 1, "{:?}", report.messages);
        assert_eq!(report.messages[0].loss, Some(crate::loss::LossCode::DroppedVerticalCrs));
        assert!(report.messages[0].text.contains("'NAVD88_height_(ftUS)'"), "{:?}", report.messages);
    }

    /// Oversized legacy and LAS 1.4 counts are refused before records or LAZ metadata are needed.
    #[test]
    fn oversized_whole_reads_are_refused() {
        let count = MAX_POINTS as u64 + 1;
        for minor in [2, 4] {
            let mut bytes = las(minor, 0, &[(1.0, 2.0, 3.0, 2)], None);
            bytes[107..111].copy_from_slice(&(count as u32).to_le_bytes());
            if minor == 4 {
                bytes[247..255].copy_from_slice(&count.to_le_bytes());
            }
            for compressed in [false, true] {
                bytes[104] = if compressed { 0x80 } else { 0 };
                let err = read_bytes(&bytes, "oversized", None).unwrap_err().to_string();
                assert!(err.contains(&count.to_string()) && err.contains(&MAX_POINTS.to_string()), "{err}");
            }
        }
    }

    #[test]
    fn sampled_source_keeps_original_count_and_refuses_materialization() {
        let count = MAX_POINTS as u64 + 1;
        let mut bytes = las(4, 0, &[(1.0, 2.0, 3.0, 2), (1.5, 2.5, 4.0, 2)], None);
        let clean = crate::source::open_bytes("clean.las", bytes.clone(), None).unwrap();
        let (ds, report) = crate::source::materialize(clean.as_ref()).unwrap();
        assert_eq!(ds.features.len(), 2);
        assert!(report.messages.is_empty());
        bytes[247..255].copy_from_slice(&count.to_le_bytes());
        let src = crate::source::open_bytes("oversized.las", bytes.clone(), None).unwrap();
        assert_eq!(src.info().count, Some(count));
        let batch = src.read(&crate::source::Request::all()).unwrap();
        assert!(!batch.complete);
        assert_eq!(batch.matched, count);
        assert!(!batch.features.is_empty());
        assert!(src.info().notes.iter().any(|m| m.contains("points") && m.contains(&count.to_string())));
        assert!(crate::source::materialize(src.as_ref()).is_err());
        assert!(crate::io::read_bytes("oversized.las", &bytes).is_err());
        assert!(crate::io::read_owned("oversized.las", bytes).is_err());
    }

    /// A point with a coordinate that isn't a number is a disclosed skip, read whole or through
    /// the source, while missing records still prevent a whole read.
    #[test]
    fn source_materializes_with_counted_losses() {
        let mut bytes = las(2, 0, &[(0.0, 0.0, 3.0, 2), (1.0, 0.0, 4.0, 2), (0.0, 0.0, 5.0, 2)], Some("EPSG:32632"));
        // A finite scale overflows only the second point's X during coordinate decoding: the one in
        // the middle.
        bytes[131..139].copy_from_slice(&f64::MAX.to_le_bytes());
        let (direct, report) = read_bytes(&bytes, "lossy", None).unwrap();
        assert_eq!(direct.features.len(), 2);
        assert!(!direct.crs_incomplete);
        assert_eq!(report.skipped, 1);
        assert_eq!(
            report.messages.texts().collect::<Vec<_>>(),
            ["lossy: one point has a coordinate that isn't a number (NaN or infinite) and was left out"]
        );
        let src = crate::source::open_bytes("lossy.las", bytes.clone(), None).unwrap();
        assert_eq!(src.info().count, Some(3));
        let (ds, report) = crate::source::materialize(src.as_ref()).unwrap();
        assert_eq!(ds.features, direct.features);
        assert!(!ds.crs_incomplete);
        assert_eq!(report.skipped, 1);
        assert_eq!(report.messages.len(), 1, "{:?}", report.messages);
        // The sample's places stay in step with its points past the one left out: the point after
        // it is found by its own place.
        let around = Extent::new(4.0, -1.0, 5.0, 1.0);
        let batch = src.read(&crate::source::Request { extent: Some(around), limit: 10, own: None }).unwrap();
        assert_eq!(batch.features.iter().map(|f| f.id).collect::<Vec<_>>(), [0, 2]);
        bytes.truncate(bytes.len() - usize::from(RECORD_LEN[0]));
        assert!(crate::io::read_bytes("truncated.las", &bytes).is_err());
        let truncated = crate::source::open_bytes("truncated.las", bytes, None).unwrap();
        assert!(crate::source::materialize(truncated.as_ref()).is_err());
    }

    /// A point with no place in longitude/latitude is kept as the file holds it and said once,
    /// read whole or through the source (#2032 C2f-4b), as a `dropped.geometry` loss: the point is
    /// unchanged, so Define Projection may give the cloud another system. A cloud whose points
    /// all place says nothing of it.
    #[test]
    fn a_point_with_no_place_is_kept_and_said() {
        let bytes = las(2, 0, &[(500_000.0, 5_000_000.0, 3.0, 2), (20_000_000.0, 0.0, 4.0, 2)], Some("EPSG:32632"));
        let direct = crate::io::read_bytes("far.las", &bytes).unwrap();
        let src = crate::source::open_bytes("far.las", bytes, None).unwrap();
        let materialized = crate::source::materialize(src.as_ref()).unwrap();
        let said = "one of the points has a place in EPSG:32632 that can't be given in longitude/latitude: it is kept as the file holds it, but doesn't draw";
        for (ds, report) in [direct, materialized] {
            assert_eq!(ds.features.len(), 2);
            assert_eq!(ds.held_in, Crs::Epsg(32632));
            assert_eq!(report.skipped, 0);
            assert!(!ds.crs_incomplete);
            assert_eq!(report.messages.iter().filter(|m| m.ends_with(said)).count(), 1, "{:?}", report.messages);
            let coded =
                |r: &crate::ReadReport| r.messages.iter().filter(|m| m.loss == Some(crate::loss::LossCode::DroppedGeometry)).count();
            assert_eq!(coded(&report), 1, "{:?}", report.messages);
            assert!(crate::io::define_projection(&ds, Crs::WebMercator).is_ok());
        }
        // Both points place: no such notice, read either way.
        let clean = las(2, 0, &[(500_000.0, 5_000_000.0, 3.0, 2), (500_100.0, 5_000_100.0, 4.0, 2)], Some("EPSG:32632"));
        let direct = crate::io::read_bytes("near.las", &clean).unwrap();
        let src = crate::source::open_bytes("near.las", clean, None).unwrap();
        for (_, report) in [direct, crate::source::materialize(src.as_ref()).unwrap()] {
            assert!(report.messages.iter().all(|m| m.loss != Some(crate::loss::LossCode::DroppedGeometry)), "{:?}", report.messages);
        }
    }

    /// The source reads a box in longitude/latitude by the points' places there, which a point
    /// with none is outside of, and a box in the file's own system by the points as they are.
    #[test]
    fn a_point_with_no_place_is_outside_a_box_in_longitude_latitude() {
        let bytes = las(2, 0, &[(500_000.0, 5_000_000.0, 3.0, 2), (20_000_000.0, 0.0, 4.0, 2)], Some("EPSG:32632"));
        let src = crate::source::open_bytes("far.las", bytes, None).unwrap();
        let ids = |req: &crate::source::Request| src.read(req).unwrap().features.iter().map(|f| f.id).collect::<Vec<_>>();
        assert_eq!(ids(&crate::source::Request::all()), [0, 1]);
        let around = Extent::new(8.0, 44.0, 10.0, 46.0);
        assert_eq!(ids(&crate::source::Request { extent: Some(around), limit: 10, own: None }), [0]);
        let world = Extent::new(-180.0, -90.0, 180.0, 90.0);
        assert_eq!(ids(&crate::source::Request { extent: Some(world), limit: 10, own: None }), [0]);
        let east = Extent::new(19_000_000.0, -1.0, 21_000_000.0, 1.0);
        let own = crate::source::Request { extent: Some(world), limit: 10, own: Some((Crs::Epsg(32632), east)) };
        assert_eq!(ids(&own), [1]);
        // The extent is the place that has one.
        let e = src.info().extent;
        assert!((e.min_x - 9.0).abs() < 1e-6 && (e.max_y - 45.1535).abs() < 0.001, "{e:?}");
    }

    /// A cloud none of whose points has a place in the system it says is said so, and Define
    /// Projection can give it the one they are in.
    #[test]
    fn a_cloud_with_no_place_can_be_given_its_system() {
        let bytes = las(2, 0, &[(20_000_000.0, 0.0, 3.0, 2), (19_000_000.0, 100.0, 4.0, 2)], Some("EPSG:32632"));
        let (ds, report) = crate::io::read_bytes("mercator.las", &bytes).unwrap();
        assert_eq!(ds.features.len(), 2);
        assert_eq!(report.skipped, 0);
        assert!(report.messages.iter().any(|m| m.contains("none of the points has a place")), "{:?}", report.messages);
        let fixed = crate::io::define_projection(&ds, Crs::WebMercator).unwrap();
        assert!(matches!(fixed.features[0].geometry, Some(Geometry::Point(c)) if c == Coord::new(20_000_000.0, 0.0)));
    }

    #[test]
    fn hostile_files_never_panic() {
        let b = las(4, 7, &[(1.0, 2.0, 3.0, 2), (1.5, 2.5, 3.5, 5), (1.2, 2.2, 3.2, 9)], Some("GEOGCS[\"x\"]"));
        for n in 0..b.len() {
            let _ = read_bytes(&b[..n], "t", None);
        }
        // Lies in the header: a huge count, a zero scale, a short record.
        let mut lie = b.clone();
        lie[247..255].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(read_bytes(&lie, "t", None).is_err());
        let shown = crate::source::open_bytes("lie.las", lie, None).unwrap();
        assert_eq!(shown.info().count, Some(u64::MAX));
        assert!(crate::source::materialize(shown.as_ref()).is_err());
        let mut zero = b.clone();
        zero[131..139].copy_from_slice(&0f64.to_le_bytes());
        assert!(read_bytes(&zero, "t", None).is_err());
        let mut short = b.clone();
        short[105..107].copy_from_slice(&10u16.to_le_bytes());
        assert!(read_bytes(&short, "t", None).is_err());
        assert!(read_bytes(b"LASF", "t", None).is_err() && read_bytes(b"", "t", None).is_err());
    }
}
