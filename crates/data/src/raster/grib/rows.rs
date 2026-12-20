//! The rows of a box of one GRIB record, read from its headers and one run of its data section
//! (opengeos/RustGIS#3055): with simple packing, value `k` starts at bit `k × bits` of the data
//! section, so each row of the grid is one run of octets. With a bitmap, the values of a row
//! start after those of the points its bits keep before it, so the headers are read with the
//! bitmap whole (it comes just before the data section in both editions) and its bits counted.
//!
//! Read by rows: a single field on a regular latitude/longitude grid, GRIB1 grid point data with
//! simple packing or GRIB2 template 5.0, its rows stored one after another (alternating rows
//! too), with or without a bitmap. Headers longer than the octets read first give [`Plan::More`],
//! for the caller to read up to where the section lengths say and plan again. Any other record
//! gives [`Plan::Whole`] with the reason, for the caller to read it whole
//! ([`super::read_bytes`]) and [`cut`] it to the same box, and to say so.
//!
//! Not looked at when rows are read: the record's last four octets ("7777"), which reading them
//! would take another request.

use super::{
    Field, Grid, MAX_BITS, PAST, Packing, SCAN_ALTERNATE, SCAN_J_CONSECUTIVE, Skip, bad, be, date, grib1_grid, grib1_name, grib2_grid,
    grib2_packing, grib2_product, ibm, past_note, signed, to_raster, unpack_from,
};
use crate::Result;
use crate::raster::{GeoTransform, Raster, Uncounted, max_samples};

/// The octets of a record read first, for [`plan`]: its sections before the values. Longer
/// headers, or a bitmap, are read on to where [`Plan::More`] says.
pub const HEAD: u64 = 4096;

/// The most reads of a record's headers ([`HEAD`] and each [`Plan::More`]) before it is read
/// whole: GRIB1 has four sections before its values, a GRIB2 field six.
pub const HEAD_READS: usize = 8;

/// What reading a box's rows from a record needs.
pub enum Plan {
    /// One run of the record's octets holds the rows.
    Rows(Box<Rows>),
    /// The record can't be read by rows, and why (a phrase that starts a notice).
    Whole(String),
    /// The headers (or the bitmap) go on past the octets given: the record's first this many
    /// (more than given, at most the record's length) are needed to plan.
    More(u64),
}

/// The rows of a box in a record: the octets to fetch, and how to read them.
pub struct Rows {
    /// The first and last octets of the record that hold the rows (counted from the record's
    /// first, both included).
    pub run: (u64, u64),
    /// The rows read, and the rows of the record's grid.
    pub rows: (usize, usize),
    /// The rows' own grid: the record's, of fewer rows.
    grid: Grid,
    /// The record's grid.
    full: Grid,
    /// The first of the rows, counted north up in the record's grid.
    row0: usize,
    /// The bits of the run's first octet before the first value.
    skip: u32,
    /// The values the run holds (fewer than the rows' points where a bitmap masks some).
    count: usize,
    /// The bitmap's bits of the rows' points, from the first; `None` without a bitmap.
    mask: Option<Vec<u8>>,
    bits: u32,
    scale: (f64, i64, i64),
    name: String,
    bbox: [f64; 4],
}

/// What the headers of a record that can be read by rows say.
struct Found {
    name: String,
    grid: Grid,
    bits: u32,
    scale: (f64, i64, i64),
    /// Where the packed values start in the record, and the octets its data section gives them.
    data: (u64, u64),
    /// Where the bitmap's bits start in the record, and how many octets of them; `None` without
    /// a bitmap.
    mask: Option<(usize, usize)>,
}

/// Why headers aren't [`Found`]: the record can't be read by rows, or more of it is needed.
enum Stop {
    Whole(String),
    /// The record's first this many octets (perhaps more than it has, which is said as damaged).
    Need(u64),
}

impl From<&str> for Stop {
    fn from(why: &str) -> Stop {
        Stop::Whole(why.to_string())
    }
}

impl From<String> for Stop {
    fn from(why: String) -> Stop {
        Stop::Whole(why)
    }
}

/// The octets needed when the section at `at`, of `size` octets (0 while its length isn't given
/// yet), goes on past those given: up to its end, and [`HEAD`] more for the next sections' starts.
fn need(at: usize, size: usize) -> Stop {
    Stop::Need((at as u64).saturating_add(size as u64).saturating_add(HEAD))
}

const NOT_ONE: &str = "a range that isn't one whole message of one field can't be read row by row";
const PAST_END: &str = "a record whose sections run past its end can't be read row by row";
const PREDEFINED: &str = "a predefined bitmap can't be read row by row";

fn why(s: Skip) -> String {
    match s {
        Skip::Other(w) | Skip::Damaged(w) => format!("{w} can't be read row by row"),
        Skip::TooLarge | Skip::OtherGrid => "this record can't be read row by row".to_string(),
        Skip::Cancelled => "a cancelled read".to_string(),
    }
}

/// How to read the rows of `bbox` (`[west, south, east, north]` in degrees) from a record of
/// `len` octets whose first ones (first [`HEAD`], then as many as [`Plan::More`] says) are
/// `head`. An error for a box outside the grid's latitudes, or rows of more values than memory
/// allows.
pub fn plan(head: &[u8], len: u64, bbox: [f64; 4]) -> Result<Plan> {
    let found = match head.get(7) {
        Some(1) if u64::from(be(head, 4, 3)) == len => grib1_head(head, len),
        Some(2) if head.get(8..16).is_some_and(|l| l.iter().fold(0u64, |v, &b| (v << 8) | u64::from(b)) == len) => grib2_head(head, len),
        _ => Err(NOT_ONE.into()),
    };
    let Found { name, grid, bits, scale, data, mask } = match found {
        Ok(f) => f,
        Err(Stop::Whole(why)) => return Ok(Plan::Whole(why)),
        Err(Stop::Need(n)) if n.min(len) > head.len() as u64 => return Ok(Plan::More(n.min(len))),
        Err(Stop::Need(_)) => return Ok(Plan::Whole(PAST_END.to_string())),
    };
    let whole = |why: &str| Ok(Plan::Whole(why.to_string()));
    if grid.scan & SCAN_J_CONSECUTIVE != 0 {
        return whole("columns stored one after another (j-consecutive scanning) can't be read row by row");
    }
    if bits == 0 {
        return whole("a constant field has no rows to read");
    }
    if bits > MAX_BITS {
        return Ok(Plan::Whole(format!("values of {bits} bits can't be read row by row")));
    }
    let Some(points) = grid.ni.checked_mul(grid.nj) else {
        return whole("this record can't be read row by row");
    };
    let mask = match mask.map(|(at, n)| head.get(at..at.saturating_add(n))) {
        None => None,
        Some(Some(m)) if (m.len() as u64) * 8 >= points as u64 => Some(m),
        Some(_) => return whole("a bitmap shorter than its grid can't be read row by row"),
    };
    // The values before point `k`: one a point, or one for each a bitmap keeps.
    let before = |k: usize| mask.map_or(k, |m| ones(m, k));
    if data.1 < (before(points) as u64).saturating_mul(u64::from(bits)).div_ceil(8) {
        return whole("a data section that doesn't hold its grid's values can't be read row by row");
    }
    let top = grid.north() + grid.dy / 2.0;
    let Some((r0, r1)) = span(-top, grid.dy, grid.nj, -bbox[3], -bbox[1]) else {
        return Err(bad(format!(
            "the box's latitudes ({}° to {}°) are outside the record's grid ({}° to {}°)",
            bbox[1],
            bbox[3],
            top - grid.nj as f64 * grid.dy,
            top
        )));
    };
    // The rows in the order the record stores them; alternating rows start on an even one, so each
    // keeps the direction it is stored in.
    let (mut j0, j1) = if grid.goes_north() { (grid.nj - 1 - r1, grid.nj - 1 - r0) } else { (r0, r1) };
    if grid.scan & SCAN_ALTERNATE != 0 {
        j0 -= j0 % 2;
    }
    let n = j1 - j0 + 1;
    if n.saturating_mul(grid.ni) > max_samples() {
        return Err(bad(format!("the box's {n} rows of {} values are more than memory allows: give a smaller box", grid.ni)));
    }
    let (k0, k1) = (before(j0 * grid.ni), before((j1 + 1) * grid.ni));
    let (from, to) = (k0 as u64 * u64::from(bits), k1 as u64 * u64::from(bits));
    // Rows a bitmap masks whole hold no values: one octet of the data section is read for them.
    let last = data.0 + to.div_ceil(8).max(from / 8 + 1) - 1;
    let mask = match mask {
        Some(m) => Some(bits_from(m, j0 * grid.ni, n * grid.ni)?),
        None => None,
    };
    Ok(Plan::Rows(Box::new(Rows {
        run: (data.0 + from / 8, last),
        rows: (n, grid.nj),
        grid: Grid { nj: n, ..grid },
        full: grid,
        row0: if grid.goes_north() { grid.nj - 1 - j1 } else { j0 },
        skip: (from % 8) as u32,
        count: k1 - k0,
        mask,
        bits,
        scale,
        name,
        bbox,
    })))
}

/// The bits set among a bitmap's first `points`.
fn ones(m: &[u8], points: usize) -> usize {
    let whole: usize = m.get(..points / 8).unwrap_or(m).iter().map(|b| b.count_ones() as usize).sum();
    let part = m.get(points / 8).filter(|_| !points.is_multiple_of(8)).map_or(0, |b| (b >> (8 - points % 8)).count_ones() as usize);
    whole + part
}

/// The bits of a bitmap's points `from..from + n`, from the first octet's first bit.
fn bits_from(m: &[u8], from: usize, n: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    out.try_reserve_exact(n.div_ceil(8)).map_err(|_| bad("the box's rows are more than memory allows: give a smaller box"))?;
    if from.is_multiple_of(8) {
        out.extend_from_slice(m.get(from / 8..).unwrap_or_default().get(..n.div_ceil(8)).unwrap_or_default());
    } else {
        let bit = |k: usize| m.get(k / 8).is_some_and(|b| b & (0x80 >> (k % 8)) != 0);
        out.resize(n.div_ceil(8), 0);
        for (k, o) in out.iter_mut().enumerate() {
            *o = (0..8).fold(0u8, |acc, i| (acc << 1) | u8::from(8 * k + i < n && bit(from + 8 * k + i)));
        }
    }
    Ok(out)
}

/// A GRIB1 record's headers, when it can be read by rows; else why not.
fn grib1_head(b: &[u8], len: u64) -> std::result::Result<Found, Stop> {
    let section = |at: usize| {
        let size = (b.get(at..at + 3).ok_or_else(|| need(at, 0)).map(|_| be(b, at, 3))? as usize).max(3);
        b.get(at..at + size).ok_or_else(|| need(at, size))
    };
    let pds = section(8)?;
    let flags = pds.get(7).copied().unwrap_or(0);
    if pds.len() < 28 || flags & 0x80 == 0 {
        return Err("a record without its own grid can't be read row by row".into());
    }
    let gds = section(8 + pds.len())?;
    let grid = grib1_grid(gds).map_err(why)?;
    let mut at = 8 + pds.len() + gds.len();
    // Its length, unused bits and table reference come before the bits.
    let mask = if flags & 0x40 != 0 {
        let bms = section(at)?;
        if bms.len() < 6 {
            return Err("a damaged bitmap section can't be read row by row".into());
        }
        if be(bms, 4, 2) != 0 {
            return Err(PREDEFINED.into());
        }
        let bits = (at + 6, bms.len() - 6);
        at += bms.len();
        Some(bits)
    } else {
        None
    };
    let bds = b.get(at..at + 11).ok_or_else(|| need(at, 11))?;
    if bds[3] & 0xc0 != 0 {
        return Err("spherical harmonics and second-order packing can't be read row by row".into());
    }
    let size = u64::from(be(bds, 0, 3));
    if at as u64 + size + 4 != len {
        return Err(NOT_ONE.into());
    }
    Ok(Found {
        name: grib1_name(pds),
        grid,
        bits: u32::from(bds[10]),
        scale: (ibm(be(bds, 6, 4)), signed(bds, 4, 2), signed(pds, 26, 2)),
        data: (at as u64 + 11, size.saturating_sub(11)),
        mask,
    })
}

/// A GRIB2 record's headers, when it can be read by rows; else why not. Each of sections 1 and
/// 3 to 6 once, as the whole reader asks of a field.
fn grib2_head(b: &[u8], len: u64) -> std::result::Result<Found, Stop> {
    const DAMAGED: &str = "a record with damaged sections can't be read row by row";
    let (mut reference, mut grid, mut product, mut packing, mut bitmap) = (None, None::<Grid>, None, None, None);
    let (mut at, mut template) = (16usize, 0);
    loop {
        let start = b.get(at..at + 5).ok_or_else(|| need(at, 0))?;
        let size = be(start, 0, 4) as usize;
        if start[4] == 7 {
            let (Some(reference), Some(grid), Some(product), Some(packing), Some(bitmap)) = (reference, grid, product, packing, bitmap)
            else {
                return Err(DAMAGED.into());
            };
            // Section 6's indicator: 255 no bitmap, 0 its bits follow, 254 a previous field's
            // (none in a message of one field), else a predefined one.
            let mask: Option<(usize, usize)> = match bitmap {
                (255, _, _) => None,
                (0, from, n) => Some((from, n)),
                (254, _, _) => return Err("a bitmap that refers to none before it can't be read row by row".into()),
                _ => return Err(PREDEFINED.into()),
            };
            let (count, r, e, d, Packing::Simple(bits)) = packing else {
                let kind = if template == 42 { "CCSDS packing" } else { "complex packing" };
                return Err(format!("{kind} (template 5.{template}) can't be read row by row").into());
            };
            if at as u64 + size as u64 + 4 != len || size < 5 {
                return Err(NOT_ONE.into());
            }
            // Section 5 counts the values: one a point, or one for each a bitmap keeps.
            let points = grid.ni.checked_mul(grid.nj);
            let values = match mask {
                None => points,
                Some((_, n)) if points.is_some_and(|p| (n as u64) * 8 < p as u64) => {
                    return Err("a bitmap shorter than its grid can't be read row by row".into());
                }
                Some((from, n)) => points.zip(b.get(from..from.saturating_add(n))).map(|(p, m)| ones(m, p)),
            };
            if values != Some(count) {
                return Err(DAMAGED.into());
            }
            let name = format!("{reference}:discipline={}:{product}", b.get(6).copied().unwrap_or(255));
            return Ok(Found { name, grid, bits, scale: (r, e, d), data: (at as u64 + 5, size as u64 - 5), mask });
        }
        if size < 5 {
            return Err(DAMAGED.into());
        }
        let s = b.get(at..at.saturating_add(size)).ok_or_else(|| need(at, size))?;
        let again = match start[4] {
            1 => reference.replace(date(i64::from(be(s, 12, 2)), be(s, 14, 1), be(s, 15, 1), be(s, 16, 1))).is_some(),
            3 => grid.replace(grib2_grid(s).map_err(why)?).is_some(),
            4 => product.replace(grib2_product(s)).is_some(),
            5 => {
                template = be(s, 9, 2);
                packing.replace(grib2_packing(s).map_err(why)?).is_some()
            }
            6 => bitmap.replace((s.get(5).copied().unwrap_or(0), at + 6, size.saturating_sub(6))).is_some(),
            _ => false,
        };
        if again {
            return Err(NOT_ONE.into());
        }
        at += size;
    }
}

impl Rows {
    /// The rows' raster, cut to the box's columns, from the octets of [`Rows::run`]: laid out as
    /// the whole record is (north up, a whole turn from −180°), with its band name and notices.
    pub fn read(&self, run: &[u8], name: &str) -> Result<Raster> {
        let points = self.grid.ni * self.grid.nj;
        let at = (points, &self.grid);
        let mask = self.mask.as_deref();
        let (values, rounded, past) =
            unpack_from(run, self.skip, (self.count, self.bits), self.scale, mask, at, Uncounted::new(None, None))
                .map_err(|s| bad(why(s)))?;
        let mut r = to_raster(vec![Field { name: self.name.clone(), grid: self.grid, values, rounded, past }], name)?;
        r.lost.extend(self.full.notes());
        // Without a bitmap, a cell without a value is one past `f32`'s range, counted in the box.
        let counted = if mask.is_some() { Some("in the rows read") } else { None };
        cut_rows(r, self.full.north() + self.full.dy / 2.0, (self.row0, self.full.nj), self.bbox, counted)
    }
}

/// A record read whole, cut to the cells a box touches (`[west, south, east, north]` in degrees):
/// what [`Rows::read`] gives of it. An error for a box outside it.
pub fn cut(r: Raster, bbox: [f64; 4]) -> Result<Raster> {
    let (top, rows) = (r.transform.origin_y, r.height as usize);
    cut_rows(r, top, (0, rows), bbox, Some("in the whole record"))
}

/// [`cut`] of `r`, rows `row0..` of a grid of `of` rows whose north edge is at `top`. `counted`:
/// `None` where `r` is of simple packing without a bitmap ([`Rows::read`]'s), where a cell without
/// a value is one past `f32`'s range, so those are counted over the cells kept; else where the
/// count of values past it was made (`"in the whole record"`, `"in the rows read"`), said with it.
fn cut_rows(r: Raster, top: f64, (row0, of): (usize, usize), bbox: [f64; 4], counted: Option<&str>) -> Result<Raster> {
    let (t, w, h) = (r.transform, r.width as usize, r.height as usize);
    let dy = -t.pixel_height;
    let (runs, left_out) = column_runs(t.origin_x, t.pixel_width, w, bbox[0], bbox[2]);
    let rows = span(-top, dy, of, -bbox[3], -bbox[1]).filter(|(a, b)| *a >= row0 && *b < row0 + h);
    let (Some(&(_, _, x0)), Some((r0, r1))) = (runs.first(), rows) else {
        return Err(bad(format!(
            "the box ({}, {}, {}, {}) is outside the record's grid ({}, {}, {}, {})",
            bbox[0],
            bbox[1],
            bbox[2],
            bbox[3],
            t.origin_x,
            top - of as f64 * dy,
            t.origin_x + w as f64 * t.pixel_width,
            top
        )));
    };
    let width: usize = runs.iter().map(|(c0, c1, _)| c1 - c0 + 1).sum();
    let mut bands = Vec::with_capacity(r.bands.len());
    for b in &r.bands {
        let mut band = crate::raster::grid::<f32>(width, r1 - r0 + 1)?;
        for row in r0 - row0..=r1 - row0 {
            for (c0, c1, _) in &runs {
                band.extend_from_slice(b.data.get(row * w + c0..=row * w + c1).unwrap_or_default());
            }
        }
        bands.push(band);
    }
    let size = |n: usize| u32::try_from(n).map_err(|_| bad("the grid is too large"));
    let transform = GeoTransform { origin_x: x0, origin_y: top - r0 as f64 * dy, ..t };
    let mut out =
        Raster::new(r.name.clone(), size(width)?, size(r1 - r0 + 1)?, bands, transform, r.crs, r.nodata, Default::default(), "Float32")?;
    for (b, from) in out.bands.iter_mut().zip(&r.bands) {
        b.copy_identity_from(from);
    }
    // Counted over more cells than are kept: a mark, not a count.
    if r.rounded.iter().any(|n| *n > 0) {
        out.rounded_some = r.rounded.iter().map(|n| *n > 0).collect();
    }
    out.lost = r.lost;
    let said: Vec<String> = out.lost.texts().filter(|t| t.contains(PAST)).map(String::from).collect();
    if !said.is_empty() {
        out.lost.retain(|n| !n.as_str().contains(PAST));
        let past = out.bands.iter().flat_map(|b| &b.data).filter(|v| v.is_nan()).count();
        if let Some(counted) = counted {
            // The count made over more cells than the box keeps, said as theirs.
            for text in said {
                let text = format!("{}: any among the box's cells are empty", text.replacen(PAST, &format!("{PAST} {counted}"), 1));
                out.lost.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedValue, text));
            }
        } else if past > 0 {
            out.lost.push(past_note(past as u64));
        }
    }
    // A box that reaches more than a cell past the grid (a global grid's edges fall within one of
    // the world's): the layer is smaller than the box, and says so.
    let (west, east) = as_one_run(bbox[0], bbox[2]);
    let (end, south) = (x0 + width as f64 * t.pixel_width, top - of as f64 * dy);
    if west < x0 - t.pixel_width || east > end + t.pixel_width || bbox[1] < south - dy || bbox[3] > top + dy {
        out.lost.push("the box reaches past the record's grid: the layer ends where the grid does".to_string());
    }
    // Columns of the grid inside the box that don't meet the others across the antimeridian.
    if let Some(gone) = left_out {
        // Longitudes from −180° (not included) to 180°, so an edge at the antimeridian reads 180°.
        let lon = |x: f64| super::round6(x - 360.0 * ((x - 180.0) / 360.0).ceil());
        let n = gone.cells;
        let what = if n == 1 { "1 column".to_string() } else { format!("{n} columns") };
        let how = if gone.on_a_side {
            "ask for a box on each side of it"
        } else {
            "a box on their side doesn't reach them where the grid lies, so read the whole record (without a box) to have them"
        };
        let said = format!(
            "{what} of the record's grid inside the box ({}° to {}°) left out: they don't meet the box's other columns across the antimeridian in one grid; {how}",
            lon(gone.from),
            lon(gone.to)
        );
        out.lost.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedCells, said));
    }
    Ok(out)
}

/// A box's west and east as one run of longitudes, west to east: east as given, or 360° on when
/// the box crosses the antimeridian (west greater than east).
fn as_one_run(west: f64, east: f64) -> (f64, f64) {
    (west, if west > east { east + 360.0 } else { east })
}

/// The columns of a grid of `w` cells of `dx` from `x0` that a box's longitudes from `west` to
/// `east` reach into, west to east: each run's first and last column and the longitude of its west
/// edge. A box across the antimeridian (west greater than east) looks at the grid again 360° on
/// past its ends, and a run there is kept with the one before only where they meet, within the
/// rounding a grid round the globe is allowed ([`super::turn_tolerance`]): read across its seam.
/// Else the run of more columns is kept, and the columns left out are given too ([`LeftOut`]), for
/// the caller to say. Any other box is one run of the grid as laid out, as before.
pub(super) fn column_runs(x0: f64, dx: f64, w: usize, west: f64, east: f64) -> (Vec<(usize, usize, f64)>, Option<LeftOut>) {
    let across = west > east;
    let (west, east) = as_one_run(west, east);
    let end = x0 + w as f64 * dx;
    let mut runs: Vec<(usize, usize, f64)> = Vec::new();
    let mut left_out: Option<LeftOut> = None;
    let seam = super::turn_tolerance(w, dx);
    let cells = |runs: &[(usize, usize, f64)]| runs.iter().map(|(a, b, _)| b - a + 1).sum::<usize>();
    // The copy 360° west only when the box starts west of the grid, the one 360° east only when it
    // ends east of it: a box at the grid's own edge never reads a column from a copy.
    let copies = [(across && west < x0 - dx * 1e-9, -360.0), (true, 0.0), (across && east > end + dx * 1e-9, 360.0)];
    for (_, shift) in copies.into_iter().filter(|(look, _)| *look) {
        let x = x0 + shift;
        let Some((a, b)) = span(x, dx, w, west, east) else { continue };
        let start = x + a as f64 * dx;
        let meets = runs.last().is_some_and(|&(c0, c1, s)| (s + (c1 - c0 + 1) as f64 * dx - start).abs() <= seam);
        if meets || runs.is_empty() {
            runs.push((a, b, start));
            continue;
        }
        // The shorter of the two is left out. A box of the usual kind (west less than east, within
        // ±180°) reads the grid only as laid out: it can have the columns left out only where
        // they lie within ±180° there.
        let (n, kept) = (b - a + 1, cells(&runs));
        let as_laid = |(a, b): (usize, usize)| x0 + a as f64 * dx >= -180.0 - seam && x0 + (b + 1) as f64 * dx <= 180.0 + seam;
        let (gone, from, on_a_side) = if n > kept {
            let from = runs.first().map_or(start, |r| r.2);
            let on_a_side = runs.iter().all(|&(c0, c1, _)| as_laid((c0, c1)));
            runs = vec![(a, b, start)];
            (kept, from, on_a_side)
        } else {
            (n, start, as_laid((a, b)))
        };
        let was = left_out.unwrap_or(LeftOut { cells: 0, from, to: from, on_a_side: true });
        left_out = Some(LeftOut {
            cells: was.cells + gone,
            from: was.from.min(from),
            to: was.to.max(from + gone as f64 * dx),
            on_a_side: was.on_a_side && on_a_side,
        });
    }
    (runs, left_out)
}

/// The columns of a grid inside a box that [`column_runs`] leaves out: how many, the longitudes of
/// their west and east edges, and whether a box on their side of the antimeridian (of the usual
/// kind, west less than east) has them, or only the whole record does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct LeftOut {
    pub cells: usize,
    pub from: f64,
    pub to: f64,
    pub on_a_side: bool,
}

/// The cells `a..=b`, of `n` cells of `step` from `origin`, that the interval from `lo` to `hi`
/// reaches into; `None` when it reaches into none.
fn span(origin: f64, step: f64, n: usize, lo: f64, hi: f64) -> Option<(usize, usize)> {
    let a = ((lo - origin) / step).floor().max(0.0);
    let b = (((hi - origin) / step).ceil() - 1.0).min(n as f64 - 1.0);
    (a <= b).then_some((a as usize, b as usize))
}
