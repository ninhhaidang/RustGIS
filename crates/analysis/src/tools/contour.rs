//! Contour (#4089): contour lines, contour polygons (the bands between two levels), or contour
//! shells (everything at or above each level), of a band of a raster, from one marching squares on
//! the cell centres, optionally clipped to a polygon mask layer.
//!
//! The values at the centres of four neighbouring cells make a square; a level cuts the square where
//! its corners lie on both sides of it ("above" is `value >= level`, so a cell exactly at a level is
//! above it), at the point along each cut edge that linear interpolation gives. The same edge
//! crossing, the same interpolation and the same choice at a saddle (four corners alternately above
//! and below: the average of the four tells whether the centre is above) serve the lines, the
//! polygons and the shells, so a band's or shell's edges are the contour lines, vertex for vertex. A
//! square with a corner that has no value takes no part: nothing is drawn through it, and the bands
//! and shells stop at the squares that have four values, which is the area between the first and
//! last valid cell centres (half a cell inside the raster's edge) and around the holes of no-data.
//!
//! Lines: each segment goes from the edge where the square's border leaves the values above the
//! level to the edge where it comes back, so the higher side is on its left; each edge of the grid
//! is an end of at most one segment going out and one coming in, and segments are joined through
//! them into polylines (open ones first, from where they begin, then closed ones). A ridge one cell
//! wide, which the squares on its two sides cut one each way along the same cells, is written once.
//!
//! Polygons: the band `[lo, hi)` is what lies above `lo` and not above `hi`: its boundary is the
//! segments at `lo`, those at `hi` the other way round, and the pieces of the border of the squares
//! with four values (a border with the squares on its left) that lie inside the band, which meet the
//! segments at the very edge crossings they end at. Shells: everything at or above each level `lo`
//! (a band with no upper level), built from the segments at `lo` and the pieces of the border at or
//! above `lo`. The pieces are followed into closed rings (where several leave one vertex, a cell
//! exactly at a level, the one that turns most to the left, by the pieces' real directions, goes
//! on, so two interiors that meet there stay two rings), which are cut where they pass a point
//! twice, so every ring is simple (a hole touching its outer ring at a point is a hole and a ring,
//! never one ring through the point twice), told apart as outer rings and holes by their direction
//! and nested by what contains what. When a polygon mask is given, it is reprojected to the
//! raster's coordinate system and the contoured lines, bands or shells are clipped to it; any part
//! of the mask past the squares that have four values is reported with
//! [`LossCode::DroppedMaskCoverage`].
use super::*;
use rustgis_data::loss::{LossCode, LossMessage};
use rustgis_data::raster::Raster;

/// The most levels one run may make, from an interval or a list.
const MAX_LEVELS: usize = 10_000;
/// The bits of a crossing's key that hold its level's number (below [`MAX_LEVELS`]).
const LEVEL_BITS: u32 = 14;
/// What a record (a segment) of a Lines run holds, in bytes, for the memory plan: the segment (two
/// edges, 16) and the point it makes in the line written (16).
const LINE_RECORD_BYTES: u64 = 32;

/// What one line feature pushed into the output holds besides its coordinates, in bytes: its row
/// id (`u64`), geometry slot (`Option<Geometry>`), `ELEV` value (`Value`), and single-part line
/// header (`Vec<Coord>`).
const LINE_FEATURE_BYTES: u64 = (size_of::<u64>() + size_of::<Option<Geometry>>() + size_of::<Value>() + size_of::<Vec<Coord>>()) as u64;

/// The bytes one written line feature with `coords` coordinate slots holds in the output dataset.
fn line_feature_bytes(coords: usize) -> u64 {
    LINE_FEATURE_BYTES.saturating_add((coords as u64).saturating_mul(size_of::<Coord>() as u64))
}

/// The bytes of a hash table of entries of `entry` bytes, at most: a control byte each, and a number
/// of slots that is a power of two, which is up to twice what the entries need.
const fn table_bytes(entry: usize) -> usize {
    2 * (entry + 1)
}

/// What joining one segment into a line holds in [`polylines`] at most, in bytes, beyond the segment
/// itself: its place in the table of where segments start (an edge and an index, 34) and in the set
/// of where they end (an edge, 18), its flag that it is used (1), its edge in the line being
/// followed (8), and its entry in the list of the ridges that may be there twice (two edges and an
/// index, 24, up to twice that in a list that grows): 109. Only the biggest level's segments are joined
/// at a time. About 3.4 times a Lines record, so a run is charged for them before they are built.
const LINE_ASSEMBLY_BYTES: u64 = (table_bytes(size_of::<(u64, usize)>())
    + table_bytes(size_of::<u64>())
    + size_of::<bool>()
    + size_of::<u64>()
    + 2 * size_of::<(u64, u64, usize)>()) as u64;

/// What a record of a Polygons run holds at most, in bytes, worked out from the types.
///
/// A record is a segment (16), a border side ([`Border`], 24) or a piece of a band's border
/// ([`Piece`], 16): it is held from the march on (at most 24), and its piece is in the list of the
/// band being traced. A band is traced one at a time, and the most any step of it holds for each
/// piece of the band, besides the 24 held, is the largest of:
/// - pairing ([`cancel_pairs`]): the piece (16) and two hash tables over the pieces (50 each, the
///   table of how many go each way and the one of how many pair off): 116;
/// - following ([`trace`]): the piece (16), the order of the pieces (4), the flag that it is used
///   (1) and its key in a ring, a list that grows by pushing (8, up to twice that): 37;
/// - making a ring of coordinates ([`band_polygons`]): the piece (16) and its key in a ring (16, as
///   above), and in [`simple_rings`] a ring and a stack of coordinates (16 each), the table that
///   finds a point seen before (50) and the rings it makes (16): 130;
/// - writing the band: the piece (16), the ring of the band (16) and the ring written (16): 48.
///
/// So 24 + 130 = 154, about 5 times a Lines record. The floor and the ceiling of the limit hold the
/// same bytes as those of a Lines run.
const POLYGON_RECORD_BYTES: u64 = {
    let (segment, border, piece, coord, key) =
        (size_of::<(u64, u64)>(), size_of::<Border>(), size_of::<Piece>(), size_of::<Coord>(), size_of::<u64>());
    let held = if border > segment { border } else { segment };
    let table = table_bytes(size_of::<((u64, u64), usize)>());
    let pairing = piece + 2 * table;
    let following = piece + size_of::<u32>() + size_of::<bool>() + 2 * key;
    let rings = piece + 2 * key + 3 * coord + table;
    let writing = piece + 2 * coord;
    let mut peak = pairing;
    if following > peak {
        peak = following;
    }
    if rings > peak {
        peak = rings;
    }
    if writing > peak {
        peak = writing;
    }
    (held + peak) as u64
};
/// The bytes a run may hold when the memory is not known (`floor`) and at most (`ceiling`), the
/// same for Lines and Polygons (8 million and 200 million records of 32 bytes).
const RECORD_FLOOR_BYTES: u64 = 256_000_000;
const RECORD_CEILING_BYTES: u64 = 6_400_000_000;

/// The bytes one written polygon feature (multipolygon with `ELEV_MIN` and `ELEV_MAX`) holds in
/// the output dataset.
fn poly_feature_bytes(polys: &[Vec<Vec<Coord>>]) -> u64 {
    let coords: usize = polys.iter().flat_map(|p| p.iter()).map(Vec::capacity).fold(0usize, usize::saturating_add);
    let rings: usize = polys.iter().map(Vec::capacity).fold(0usize, usize::saturating_add);
    let header = (size_of::<u64>() + size_of::<Option<Geometry>>() + 2 * size_of::<Value>() + size_of::<Vec<Vec<Vec<Coord>>>>()) as u64;
    header
        .saturating_add((polys.len() as u64).saturating_mul(size_of::<Vec<Vec<Coord>>>() as u64))
        .saturating_add((rings as u64).saturating_mul(size_of::<Vec<Coord>>() as u64))
        .saturating_add((coords as u64).saturating_mul(size_of::<Coord>() as u64))
}

/// The most records a run of `kind` may hold, for the memory there is.
fn record_limit(kind: Kind) -> usize {
    let record = match kind {
        Kind::Lines => LINE_RECORD_BYTES,
        Kind::Polygons | Kind::Shells => POLYGON_RECORD_BYTES,
    };
    let records = |bytes: u64| usize::try_from(bytes / record).unwrap_or(usize::MAX);
    rustgis_data::memory::planned(records(RECORD_FLOOR_BYTES), records(RECORD_CEILING_BYTES), record)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Lines,
    Polygons,
    Shells,
}

/// Where the levels come from.
enum Spacing {
    Every { interval: f64, base: f64 },
    List(Vec<f64>),
}

/// A number from the parameters; `None` when left out or empty.
fn optional(p: &Json, key: &str) -> Result<Option<f64>, String> {
    match p.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::String(t)) if t.trim().is_empty() => Ok(None),
        Some(_) => num(p, key).map(Some).ok_or_else(|| format!("{key} must be a number")),
    }
}

/// The levels listed: numbers in a list, or in text separated by commas or semicolons.
fn level_list(v: &Json) -> Result<Vec<f64>, String> {
    let bad = || "levels must be numbers: a list such as [100, 200] or text such as \"100, 200\"".to_string();
    let number = |x: &Json| x.as_f64().or_else(|| x.as_str().and_then(|t| t.trim().parse().ok())).filter(|n: &f64| n.is_finite());
    let mut out: Vec<f64> = Vec::new();
    let mut push = |n: Option<f64>| -> Result<(), String> {
        if out.len() >= 4 * MAX_LEVELS {
            return Err(format!("levels lists more than {} numbers: give at most {MAX_LEVELS}", 4 * MAX_LEVELS));
        }
        out.push(n.ok_or_else(bad)?);
        Ok(())
    };
    match v {
        Json::Null => {}
        Json::Array(items) => items.iter().try_for_each(|x| push(number(x)))?,
        Json::String(text) => {
            // The form sends what was typed as text: "[100, 250]" is a list written as in JSON.
            let text = text.trim();
            let text = text.strip_prefix('[').and_then(|t| t.strip_suffix(']')).unwrap_or(text);
            for part in text.split([',', ';']).map(str::trim).filter(|t| !t.is_empty()) {
                push(part.parse().ok().filter(|n: &f64| n.is_finite()))?;
            }
        }
        other => push(number(other))?,
    }
    out.sort_by(f64::total_cmp);
    out.dedup();
    Ok(out)
}

/// What the parameters ask for.
struct Plan {
    band: usize,
    z_factor: f64,
    kind: Kind,
    spacing: Spacing,
}

fn plan(p: &Json, bands: usize) -> Result<Plan, String> {
    let bands = zonal_bands(p.get("band").unwrap_or(&Json::Null), bands)?;
    let [band] = bands.as_slice() else { return Err("choose one band to contour".into()) };
    let z_factor = optional(p, "zFactor")?.unwrap_or(1.0);
    if z_factor == 0.0 {
        return Err("zFactor must be a number other than 0".into());
    }
    let kind = match s(p, "outputType").trim().to_ascii_lowercase().as_str() {
        "" | "lines" => Kind::Lines,
        "polygons" => Kind::Polygons,
        "shells" => Kind::Shells,
        other => return Err(format!("outputType must be Lines, Polygons or Shells (not '{other}')")),
    };
    let interval = optional(p, "interval")?;
    let levels = level_list(p.get("levels").unwrap_or(&Json::Null))?;
    let spacing = match (interval, levels.is_empty()) {
        (Some(_), false) => return Err("give either an interval or a list of levels, not both".into()),
        (None, true) => return Err("give an interval (with a base to count from, 0 by default) or a list of levels".into()),
        (Some(interval), true) => {
            if interval <= 0.0 {
                return Err("interval must be more than 0".into());
            }
            Spacing::Every { interval, base: optional(p, "base")?.unwrap_or(0.0) }
        }
        (None, false) => {
            // The form always sends the default base, 0: only another base is one that was asked for.
            if optional(p, "base")?.is_some_and(|base| base != 0.0) {
                return Err("base counts the levels of an interval from a starting level, and a list of levels has none: give an interval, or leave the base out".into());
            }
            Spacing::List(levels)
        }
    };
    Ok(Plan { band: *band, z_factor, kind, spacing })
}

/// The levels that cut a surface whose values run from `lowest` to `highest`: those above the
/// lowest value and at most the highest, ascending, and how many listed fall outside that.
fn levels_within(spacing: &Spacing, lowest: f64, highest: f64) -> Result<(Vec<f64>, usize), String> {
    match spacing {
        Spacing::List(listed) => {
            let kept: Vec<f64> = listed.iter().copied().filter(|l| *l > lowest && *l <= highest).collect();
            if kept.len() > MAX_LEVELS {
                return Err(format!(
                    "levels lists {} levels between {lowest} and {highest}, more than the {MAX_LEVELS} allowed: give fewer levels",
                    kept.len()
                ));
            }
            let outside = listed.len() - kept.len();
            Ok((kept, outside))
        }
        Spacing::Every { interval, base } => {
            let (interval, base) = (*interval, *base);
            // How many intervals from the base: by halves where the difference of two finite numbers
            // is too big for a number.
            let steps = |x: f64| {
                let d = x - base;
                if d.is_finite() { d / interval } else { (x / 2.0 - base / 2.0) / (interval / 2.0) }
            };
            let (first, last) = (steps(lowest).floor(), steps(highest).floor());
            if !(first.abs() < 1e15 && last.abs() < 1e15) {
                return Err(format!(
                    "an interval of {interval} is too small for values from {lowest} to {highest}, counted from {base}: its levels would not be distinct numbers"
                ));
            }
            // The first level above the lowest value, and the last at most the highest (a step or
            // two off the division, where it rounds).
            let at = |k: f64| {
                // Fused, so the product is not rounded before the base is added to it.
                let level = k.mul_add(interval, base);
                // By halves where the sum passes through a number too big for one.
                if level.is_finite() { level } else { k.mul_add(interval / 2.0, base / 2.0) * 2.0 }
            };
            let (mut k0, mut k1) = (first, last);
            for _ in 0..3 {
                if at(k0) <= lowest {
                    k0 += 1.0;
                } else if at(k0 - 1.0) > lowest {
                    k0 -= 1.0;
                }
                if at(k1) > highest {
                    k1 -= 1.0;
                } else if at(k1 + 1.0) <= highest {
                    k1 += 1.0;
                }
            }
            let count = k1 - k0 + 1.0;
            if count > MAX_LEVELS as f64 {
                return Err(format!(
                    "an interval of {interval} would make {count:.0} contour levels between {lowest} and {highest}, more than the {MAX_LEVELS} allowed: use a larger interval"
                ));
            }
            let levels: Vec<f64> =
                (0..count.max(0.0) as usize).map(|i| at(k0 + i as f64)).filter(|l| *l > lowest && *l <= highest).collect();
            if levels.windows(2).any(|w| w[0] >= w[1]) || levels.iter().any(|l| !l.is_finite()) {
                return Err(format!(
                    "an interval of {interval} is too small for values from {lowest} to {highest}, counted from {base}: its levels would not be distinct numbers"
                ));
            }
            Ok((levels, 0))
        }
    }
}

/// One band of a raster, its values multiplied by the z factor: `None` where a cell has no value.
struct Surface<'a> {
    r: &'a Raster,
    data: &'a [f32],
    w: usize,
    h: usize,
    z_factor: f64,
}

impl Surface<'_> {
    /// The value of cell `i` as stored, `None` where it has none.
    fn raw(&self, i: usize) -> Option<f64> {
        let v = *self.data.get(i)?;
        self.r.is_valid(v).then(|| f64::from(v))
    }

    /// The value times the z factor; [`range`] has refused a z factor that makes a value overflow.
    fn z(&self, i: usize) -> Option<f64> {
        self.raw(i).map(|v| v * self.z_factor).filter(|z| z.is_finite())
    }

    /// Row `row`'s values in `buf`, NaN where a cell has none.
    fn fill_row(&self, row: usize, buf: &mut Vec<f64>) {
        buf.clear();
        buf.extend((0..self.w).map(|c| self.z(row * self.w + c).unwrap_or(f64::NAN)));
    }

    /// Where the contour at `level` cuts the grid edge `edge` (see [`h_edge`]), in cells from the
    /// first cell's centre. The edge is walked from its lower-numbered corner, so both squares
    /// that share it find the same point.
    fn crossing(&self, edge: u64, level: f64) -> Option<(f64, f64)> {
        let i = usize::try_from(edge >> 1).ok()?;
        let (c, r) = (i % self.w, i / self.w);
        let horizontal = edge & 1 == 0;
        let j = if horizontal { i + 1 } else { i + self.w };
        let (a, b) = (self.z(i)?, self.z(j)?);
        // Halves, when a difference of two finite values is too big for a number.
        let (up, span) = (level - a, b - a);
        let t = if up.is_finite() && span.is_finite() { up / span } else { (level / 2.0 - a / 2.0) / (b / 2.0 - a / 2.0) };
        let t = t.clamp(0.0, 1.0);
        if !t.is_finite() {
            return None;
        }
        Some(if horizontal { (c as f64 + t, r as f64) } else { (c as f64, r as f64 + t) })
    }

    /// The vertex where the contour at `levels[level]` cuts the grid edge `edge`: the cell itself
    /// when its value is exactly the level, so that pieces meeting there share one vertex.
    fn vertex(&self, edge: u64, level: usize, levels: &[f64]) -> u64 {
        let i = usize::try_from(edge >> 1).unwrap_or(0);
        let j = if edge & 1 == 0 { i + 1 } else { i + self.w };
        let at = levels.get(level).copied();
        if at.is_some() && self.z(i) == at {
            cell_key(i)
        } else if at.is_some() && self.z(j) == at {
            cell_key(j)
        } else {
            crossing_key(edge, level)
        }
    }

    /// Where the vertex `key` of a band's boundary is, in cells from the first cell's centre.
    fn place(&self, key: u64, levels: &[f64]) -> Option<(f64, f64)> {
        if key & 1 == 0 {
            let i = usize::try_from(key >> 1).ok()?;
            Some(((i % self.w) as f64, (i / self.w) as f64))
        } else {
            let (edge, level) = (key >> (1 + LEVEL_BITS), (key >> 1) & ((1 << LEVEL_BITS) - 1));
            self.crossing(edge, *levels.get(level as usize)?)
        }
    }

    /// A place counted in cells from the first cell's centre, in the raster's own system.
    fn world(&self, at: (f64, f64)) -> Coord {
        self.r.transform.to_world(at.0 + 0.5, at.1 + 0.5)
    }
}

/// The grid edge from cell (`c`, `r`) to the one to its right, as a number (twice the first cell's
/// index) and the edge from it to the one below (that plus one).
fn h_edge(w: usize, c: usize, r: usize) -> u64 {
    2 * (r * w + c) as u64
}

fn v_edge(w: usize, c: usize, r: usize) -> u64 {
    2 * (r * w + c) as u64 + 1
}

/// The segments (at most two), as (edge it starts at, edge it ends at), that `level` makes in one
/// square whose corners, listed anticlockwise (top left, bottom left, bottom right, top right),
/// have the values `z`; the square's edges are `edges`, in the same order (left, bottom, right,
/// top).
///
/// Walking the square's border anticlockwise, the higher side is on the left of the segment that
/// goes from where the border leaves the values at or above the level to where it comes back.
fn square_segments(z: [f64; 4], edges: [u64; 4], level: f64) -> ([(u64, u64); 2], usize) {
    let above = [z[0] >= level, z[1] >= level, z[2] >= level, z[3] >= level];
    // The edges cut, in order, each with whether the walk leaves the higher side there.
    let mut cuts = [(0u64, false); 4];
    let mut n = 0;
    for i in 0..4 {
        let next = (i + 1) % 4;
        if above[i] != above[next] {
            cuts[n] = (edges[i], above[i]);
            n += 1;
        }
    }
    let mut out = [(0u64, 0u64); 2];
    let mut made = 0;
    match n {
        2 => {
            let ((a, leaves), (b, _)) = (cuts[0], cuts[1]);
            out[0] = if leaves { (a, b) } else { (b, a) };
            made = 1;
        }
        4 => {
            // A saddle: the average says whether the higher corners are joined through the centre,
            // each lower corner then being cut off alone, or the other way round.
            // (Quarters, not the sum over four, which can be too big for a number.)
            let joined = z.iter().map(|v| v / 4.0).sum::<f64>() >= level;
            for j in 0..4 {
                let (edge, leaves) = cuts[j];
                if leaves {
                    let partner = if joined { cuts[(j + 1) % 4].0 } else { cuts[(j + 3) % 4].0 };
                    // Four cut edges alternate between leaving and entering the higher side, so
                    // exactly two of them leave it: the slot is always there.
                    if let Some(slot) = out.get_mut(made) {
                        *slot = (edge, partner);
                        made += 1;
                    }
                }
            }
        }
        _ => {}
    }
    (out, made)
}

/// A side of a square with four values that no other such square shares, going with the squares on
/// its left: the grid edge it lies on and the cells at its two ends (the first is where it starts).
#[derive(Clone, Copy)]
struct Border {
    edge: u64,
    from: usize,
    to: usize,
}

/// What [`march_within`] found.
struct Marched {
    /// By level, the segments of its contour line.
    segs: Vec<Vec<(u64, u64)>>,
    borders: Vec<Border>,
    /// Squares that have a corner with no value.
    unusable: u64,
    squares: u64,
}

impl Marched {
    /// Record slots allocated across the marched segments and border sides (capacity, not length,
    /// so a growing `Vec`'s spare slots are charged against the cap).
    fn held_slots(&self) -> usize {
        self.segs.iter().map(Vec::capacity).sum::<usize>().saturating_add(self.borders.capacity())
    }
}

/// The work units (see [`crate::control::Pace`]) a segment made by [`march_within`] counts.
const SEGMENT_WORK: usize = 16;

/// The error for a run whose work would hold more than `cap` records of `what`.
fn too_much(name: &str, cap: usize, what: &str) -> String {
    rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(format!(
        "the contours of '{name}' at these levels would hold more than {cap} {what}, more than fit in memory: use a larger interval or fewer levels, or clip the raster to the area you need first"
    ))
}

/// Appends `item` to `list`, charging the allocated capacity across all marched lists (`held`)
/// against `cap` before growing: when doubling would pass `cap`, reserves only what fits, and
/// refuses when no slot is left or the allocation fails (with its own message, as no cap was
/// passed then).
fn push_within<T>(list: &mut Vec<T>, item: T, held: &mut usize, cap: usize, name: &str, what: &str) -> Result<(), String> {
    if list.len() == list.capacity() {
        let room = cap.saturating_sub(*held);
        if room == 0 {
            return Err(too_much(name, cap, what));
        }
        let before = list.capacity();
        let grow = before.max(1).min(room);
        list.try_reserve_exact(grow).map_err(|_| {
            format!(
                "the contours of '{name}' at these levels could not get the memory for more {what}: use a larger interval or fewer levels, or clip the raster to the area you need first"
            )
        })?;
        *held = held.saturating_sub(before).saturating_add(list.capacity());
        if *held > cap {
            return Err(too_much(name, cap, what));
        }
    }
    list.push(item);
    Ok(())
}

/// Cuts every square of the surface with each level that crosses it (looking at Cancel between rows
/// and every few thousand segments within one), holding at most `cap` allocated record slots
/// (segments and border sides together, including spare `Vec` capacity).
/// With `borders`, also lists the sides of the squares that have four values and no neighbour that has.
fn march_within(s: &Surface<'_>, levels: &[f64], borders: bool, name: &str, cap: usize) -> Result<Marched, String> {
    let (w, h) = (s.w, s.h);
    let mut found = Marched { segs: vec![Vec::new(); levels.len()], borders: Vec::new(), unusable: 0, squares: 0 };
    let (mut total, mut held) = (0usize, 0usize);
    let what = if borders { "segments and border sides" } else { "segments" };
    let (mut top, mut bottom) = (Vec::with_capacity(w), Vec::with_capacity(w));
    s.fill_row(0, &mut top);
    let (mut before, mut here) = (vec![false; w - 1], vec![false; w - 1]);
    let mut pace = crate::control::Pace::default();
    crate::control::begin(h - 1);
    for r in 0..h - 1 {
        crate::control::check()?;
        crate::control::reached(r);
        s.fill_row(r + 1, &mut bottom);
        for c in 0..w - 1 {
            let z = [top[c], bottom[c], bottom[c + 1], top[c + 1]];
            found.squares += 1;
            here[c] = z.iter().all(|v| !v.is_nan());
            if !here[c] {
                found.unusable += 1;
                continue;
            }
            let (low, high) = z.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
            let (first, end) = (levels.partition_point(|l| *l <= low), levels.partition_point(|l| *l <= high));
            let before_square = total;
            if first < end {
                let edges = [v_edge(w, c, r), h_edge(w, c, r + 1), v_edge(w, c + 1, r), h_edge(w, c, r)];
                for (at, level) in levels.iter().enumerate().take(end).skip(first) {
                    let (made, n) = square_segments(z, edges, *level);
                    for &seg in made.iter().take(n) {
                        push_within(&mut found.segs[at], seg, &mut held, cap, name, what)?;
                    }
                    total += n;
                }
            }
            if pace.stop(4 + SEGMENT_WORK * (total - before_square)) {
                return Err(crate::control::Cancelled.into());
            }
        }
        if borders {
            for c in 0..w - 1 {
                let i = r * w + c;
                let side = |edge: u64, from: usize, to: usize| Border { edge, from, to };
                if here[c] {
                    if c == 0 || !here[c - 1] {
                        push_within(&mut found.borders, side(v_edge(w, c, r), i, i + w), &mut held, cap, name, what)?;
                    }
                    if c == w - 2 || !here[c + 1] {
                        push_within(&mut found.borders, side(v_edge(w, c + 1, r), i + w + 1, i + 1), &mut held, cap, name, what)?;
                    }
                    if !before[c] {
                        push_within(&mut found.borders, side(h_edge(w, c, r), i + 1, i), &mut held, cap, name, what)?;
                    }
                } else if before[c] {
                    let i = (r - 1) * w + c;
                    push_within(&mut found.borders, side(h_edge(w, c, r), i + w, i + w + 1), &mut held, cap, name, what)?;
                }
            }
        }
        std::mem::swap(&mut top, &mut bottom);
        std::mem::swap(&mut before, &mut here);
    }
    if borders {
        let r = h - 2;
        for (c, _) in before.iter().enumerate().take(w - 1).filter(|(_, on)| **on) {
            let i = r * w + c;
            push_within(&mut found.borders, Border { edge: h_edge(w, c, r + 1), from: i + w, to: i + w + 1 }, &mut held, cap, name, what)?;
        }
    }
    crate::control::finish();
    Ok(found)
}

/// The lowest and highest values of the band, and how many cells have one.
fn range(s: &Surface<'_>) -> Result<Option<(f64, f64, u64)>, String> {
    let mut found: Option<(f64, f64, u64)> = None;
    crate::control::begin(s.h);
    for row in 0..s.h {
        crate::control::check()?;
        crate::control::reached(row);
        for c in 0..s.w {
            if let Some(v) = s.raw(row * s.w + c) {
                let z = v * s.z_factor;
                if !z.is_finite() {
                    return Err(format!("zFactor is too large: {v} times {} is not a number", s.z_factor));
                }
                found = Some(found.map_or((z, z, 1), |(lo, hi, n)| (lo.min(z), hi.max(z), n + 1)));
            }
        }
    }
    crate::control::finish();
    Ok(found)
}

/// A line's coordinates in the raster's system, with a point repeated in a row once, and nothing
/// when fewer than two points (three for a closed one) are left.
fn line_points(s: &Surface<'_>, keys: &[u64], level: f64) -> Option<Vec<Coord>> {
    let mut pts: Vec<Coord> = Vec::with_capacity(keys.len());
    for key in keys {
        let c = s.world(s.crossing(*key, level)?);
        if pts.last() != Some(&c) {
            pts.push(c);
        }
    }
    let closed = keys.len() > 1 && keys.first() == keys.last();
    let distinct = if closed { pts.len().saturating_sub(1) } else { pts.len() };
    (distinct >= if closed { 3 } else { 2 }).then_some(pts)
}

/// Refuses a Lines run whose allocated segment slots (at their own size, as
/// [`write_lines_with_mask`] charges them), any prepared mask storage (`extra_bytes`), and the
/// index that joins the biggest level's segments into lines ([`LINE_ASSEMBLY_BYTES`] for each),
/// would hold more than the bytes of `cap` records: before the index is built, with the same way
/// out as the march gives. A run of many levels that each fit is fine.
fn lines_within_budget(segs: &[Vec<(u64, u64)>], cap: usize, record_bytes: u64, extra_bytes: u64, name: &str) -> Result<(), String> {
    let held = segs.iter().map(|v| (v.capacity() as u64).saturating_mul(size_of::<(u64, u64)>() as u64)).fold(0u64, u64::saturating_add);
    let biggest = segs.iter().map(Vec::len).max().unwrap_or(0);
    let index = (biggest as u64).saturating_mul(LINE_ASSEMBLY_BYTES);
    if held.saturating_add(index).saturating_add(extra_bytes) > (cap as u64).saturating_mul(record_bytes) {
        return Err(too_much(
            name,
            cap,
            "segments and the index that joins them into lines (about 3.4 records for each segment of the level with most)",
        ));
    }
    Ok(())
}

/// Where a level's segments lie twice: the segments that run between two cells exactly at the level
/// the other way round from one that comes before them in the list, as the two sides of a ridge one
/// cell wide do, each from the square on its side. They are one line on the ground, so only the
/// first is kept. Distinct contours on the two sides of a ridge have other ends, and stay.
///
/// Cancel is looked at while collecting, before and after the sort, and every few hundred thousand
/// candidates while matching; the sort itself (one call of the standard library) has no look.
fn repeated_ridges(s: &Surface<'_>, segs: &[(u64, u64)], at: usize, levels: &[f64]) -> Result<Vec<usize>, String> {
    // (from, to, index) with the ends as vertices: a cell's key has no low bit, a crossing's has it.
    let mut ridge: Vec<(u64, u64, usize)> = Vec::new();
    let mut pace = crate::control::Pace::default();
    for (i, (a, b)) in segs.iter().enumerate() {
        if pace.stop(8) {
            return Err(crate::control::Cancelled.into());
        }
        let (from, to) = (s.vertex(*a, at, levels), s.vertex(*b, at, levels));
        if from & 1 == 0 && to & 1 == 0 && from != to {
            ridge.push((from, to, i));
        }
    }
    if ridge.is_empty() {
        return Ok(Vec::new());
    }
    crate::control::check()?;
    ridge.sort_unstable();
    crate::control::check()?;
    let mut out = Vec::new();
    for &(from, to, i) in &ridge {
        if pace.stop(16) {
            return Err(crate::control::Cancelled.into());
        }
        let back = ridge.partition_point(|e| (e.0, e.1) < (to, from));
        if ridge.get(back).is_some_and(|e| (e.0, e.1) == (to, from) && e.2 < i) {
            out.push(i);
        }
    }
    Ok(out)
}

/// The polylines of one level's segments (number `at` of `levels`): open ones from where they
/// begin, then closed ones. How many were left out for having no length (a loop that shrank to a
/// point at a cell exactly at the level) or for an end that couldn't be placed.
///
/// It holds an index of where the segments start and end ([`LINE_ASSEMBLY_BYTES`] each): [`run`]
/// checks the memory for it before it joins a level. The lines it makes are charged as they are
/// made, while that index is still held: past `room` bytes, it refuses with `refuse`.
fn polylines(
    s: &Surface<'_>,
    segs: &[(u64, u64)],
    at: usize,
    levels: &[f64],
    room: u64,
    refuse: &dyn Fn() -> String,
) -> Result<(Vec<Vec<Coord>>, usize), String> {
    let level = levels.get(at).copied().unwrap_or(f64::NAN);
    let mut seen = vec![false; segs.len()];
    for twice in repeated_ridges(s, segs, at, levels)? {
        seen[twice] = true;
    }
    let mut starts: HashMap<u64, usize> = HashMap::with_capacity(segs.len());
    let mut ends: HashSet<u64> = HashSet::with_capacity(segs.len());
    for (i, (a, b)) in segs.iter().enumerate().filter(|(i, _)| !seen[*i]) {
        starts.entry(*a).or_insert(i);
        ends.insert(*b);
    }
    let (mut lines, mut left_out, mut pending) = (Vec::new(), 0usize, 0u64);
    let mut pace = crate::control::Pace::default();
    for open in [true, false] {
        for first in 0..segs.len() {
            if seen[first] || (open && ends.contains(&segs[first].0)) {
                continue;
            }
            let mut keys = vec![segs[first].0];
            let mut at = first;
            loop {
                if pace.stop(8) {
                    return Err(crate::control::Cancelled.into());
                }
                seen[at] = true;
                keys.push(segs[at].1);
                match starts.get(&segs[at].1) {
                    Some(next) if !seen[*next] => at = *next,
                    _ => break,
                }
            }
            match line_points(s, &keys, level) {
                Some(pts) => {
                    pending = pending.saturating_add(line_feature_bytes(pts.capacity()));
                    if pending > room {
                        return Err(refuse());
                    }
                    lines.push(pts);
                }
                None => left_out += 1,
            }
        }
    }
    Ok((lines, left_out))
}

/// Joins each level's segments into polylines, optionally clips them to `mask`, and pushes them
/// into `out`, charging the retained line features (their records and coordinates) together with
/// the remaining segments, any mask storage and the active level's assembly index against `cap`
/// (in `record_bytes` records). Returns how many lines were written and how many were left out.
#[expect(clippy::too_many_arguments, reason = "keeps the line-writing loop and budget accounting together")]
fn write_lines_with_mask(
    s: &Surface<'_>,
    levels: &[f64],
    segs_by_level: Vec<Vec<(u64, u64)>>,
    mirrored: bool,
    mask: Option<&PreparedMask<'_>>,
    cap: usize,
    record_bytes: u64,
    name: &str,
    out: &mut Dataset,
) -> Result<(usize, usize), String> {
    let budget = (cap as u64).saturating_mul(record_bytes);
    let mask_bytes = mask.map_or(0, |m| m.bytes);
    let mut remaining_segs_bytes: u64 =
        segs_by_level.iter().map(|v| (v.capacity() as u64).saturating_mul(size_of::<(u64, u64)>() as u64)).fold(0u64, u64::saturating_add);
    let mut written_bytes = 0u64;
    let (mut count, mut left_out) = (0usize, 0usize);
    crate::control::begin(levels.len());
    for (at, (level, segs)) in levels.iter().zip(segs_by_level).enumerate() {
        crate::control::check()?;
        crate::control::reached(at);
        let assembly_bytes = (segs.len() as u64).saturating_mul(LINE_ASSEMBLY_BYTES);
        let refuse = || too_much(name, cap, "segments, written lines and the index that joins them into lines");
        let held = remaining_segs_bytes.saturating_add(assembly_bytes).saturating_add(written_bytes).saturating_add(mask_bytes);
        if held > budget {
            return Err(refuse());
        }
        let (mut lines, gone) = polylines(s, &segs, at, levels, budget - held, &refuse)?;
        let seg_bytes = (segs.capacity() as u64).saturating_mul(size_of::<(u64, u64)>() as u64);
        drop(segs);
        remaining_segs_bytes = remaining_segs_bytes.saturating_sub(seg_bytes);
        left_out += gone;
        if mirrored {
            for line in &mut lines {
                line.reverse();
            }
        }
        let (lines, clip_dropped) = match mask {
            Some(m) => {
                let live_held = remaining_segs_bytes.saturating_add(written_bytes).saturating_add(mask_bytes);
                clip_lines_to_mask(&lines, m, live_held, budget, name, cap)?
            }
            None => (lines, 0),
        };
        left_out += clip_dropped;
        for line in lines {
            written_bytes = written_bytes.saturating_add(line_feature_bytes(line.capacity()));
            if remaining_segs_bytes.saturating_add(written_bytes).saturating_add(mask_bytes) > budget {
                return Err(too_much(name, cap, "segments and written lines"));
            }
            out.push_next(Some(Geometry::Line(vec![line])), vec![Value::Float(*level)]);
            count += 1;
        }
    }
    crate::control::finish();
    Ok((count, left_out))
}

/// A piece of a band's boundary, from one vertex to another: a vertex is a cell (`index << 1`) or
/// a crossing of a level with an edge (`((edge << LEVEL_BITS | level number) << 1) | 1`). The band
/// is on its left, as the pieces really go ([`Surface::place`]).
#[derive(Clone, Copy)]
struct Piece {
    from: u64,
    to: u64,
}

fn cell_key(i: usize) -> u64 {
    (i as u64) << 1
}

fn crossing_key(edge: u64, level: usize) -> u64 {
    (((edge << LEVEL_BITS) | level as u64) << 1) | 1
}

/// The pieces of each band's boundary that lie along the border of the squares with four values.
///
/// Band `b` is what is at or above level `b - 1` and below level `b` (the first has no lower level,
/// the last no upper one). A cell's band is the number of levels at or below its value; along a
/// border side the value changes steadily, so the side is cut at each level between its two ends,
/// and the part in band `b` is one piece: from the cell (when its value is in the band) or the
/// crossing of the band's lower or upper level.
///
/// Holds at most `room` pieces in all: a side that spans many levels makes a piece for each band.
/// `cap` is the run's whole limit, which a refusal names (`room` is what the march left of it).
fn border_pieces(
    s: &Surface<'_>,
    borders: &[Border],
    levels: &[f64],
    room: usize,
    cap: usize,
    name: &str,
) -> Result<Vec<Vec<Piece>>, String> {
    let mut by_band: Vec<Vec<Piece>> = vec![Vec::new(); levels.len() + 1];
    let (mut pace, mut held) = (crate::control::Pace::default(), 0usize);
    for side in borders {
        if pace.stop(16) {
            return Err(crate::control::Cancelled.into());
        }
        let (Some(a), Some(b)) = (s.z(side.from), s.z(side.to)) else { continue };
        let (band_a, band_b) = (levels.partition_point(|l| *l <= a), levels.partition_point(|l| *l <= b));
        for band in band_a.min(band_b)..=band_a.max(band_b) {
            held += 1;
            if held > room {
                return Err(too_much(name, cap, "segments, border sides and pieces of band borders"));
            }
            if pace.stop(1) {
                return Err(crate::control::Cancelled.into());
            }
            // 0 below the band, 1 in it, 2 above it.
            let class = |of: usize| match of.cmp(&band) {
                std::cmp::Ordering::Less => 0,
                std::cmp::Ordering::Equal => 1,
                std::cmp::Ordering::Greater => 2,
            };
            let (from, to) = (cell_key(side.from), cell_key(side.to));
            let low = || s.vertex(side.edge, band.wrapping_sub(1), levels);
            let high = || s.vertex(side.edge, band, levels);
            let ends = match (class(band_a), class(band_b)) {
                (1, 1) => Some((from, to)),
                (1, 0) => Some((from, low())),
                (1, 2) => Some((from, high())),
                (0, 1) => Some((low(), to)),
                (2, 1) => Some((high(), to)),
                (0, 2) => Some((low(), high())),
                (2, 0) => Some((high(), low())),
                _ => None,
            };
            if let (Some((from, to)), Some(list)) = (ends, by_band.get_mut(band)) {
                list.push(Piece { from, to });
            }
        }
    }
    Ok(by_band)
}

/// Drops pieces that start where they end, and pairs of pieces that run opposite ways between the
/// same two vertices (the band lies on both sides of them, so they are not part of its boundary).
///
/// Cancel is looked at every few thousand pieces while the tables are filled and the pieces
/// dropped (a stop leaves the list as it is, and is an error).
fn cancel_pairs(pieces: &mut Vec<Piece>) -> Result<(), String> {
    let mut pace = crate::control::Pace::default();
    let stopped = || String::from(crate::control::Cancelled);
    crate::control::check()?;
    pieces.retain(|p| p.from != p.to);
    let mut count: HashMap<(u64, u64), usize> = HashMap::with_capacity(pieces.len());
    for p in pieces.iter() {
        if pace.stop(8) {
            return Err(stopped());
        }
        *count.entry((p.from, p.to)).or_default() += 1;
    }
    let mut budget: HashMap<(u64, u64), usize> = HashMap::new();
    for (&(a, b), &n) in &count {
        if pace.stop(8) {
            return Err(stopped());
        }
        let back = count.get(&(b, a)).copied().unwrap_or(0);
        if back > 0 {
            budget.insert((a, b), n.min(back));
        }
    }
    if budget.is_empty() {
        return Ok(());
    }
    drop(count);
    let mut looked = false;
    pieces.retain(|p| {
        if looked || pace.stop(8) {
            looked = true;
            return true;
        }
        match budget.get_mut(&(p.from, p.to)) {
            Some(n) if *n > 0 => {
                *n -= 1;
                false
            }
            _ => true,
        }
    });
    if looked { Err(stopped()) } else { Ok(()) }
}

/// The way a piece goes, north up (the grid's rows go down): `None` where an end can't be placed.
fn heading(spot: &dyn Fn(u64) -> Option<(f64, f64)>, piece: Piece) -> Option<(f64, f64)> {
    let (a, b) = (spot(piece.from)?, spot(piece.to)?);
    Some((b.0 - a.0, a.1 - b.1))
}

/// How far to the right of a piece that arrived going `came` another that goes `goes` lies: the
/// least is the sharpest turn to the left, then straight on, then right, and the way back last.
fn right_of(came: Option<(f64, f64)>, goes: Option<(f64, f64)>) -> f64 {
    let (Some(c), Some(g)) = (came, goes) else { return f64::INFINITY };
    let (cross, dot) = (c.0 * g.1 - c.1 * g.0, c.0 * g.0 + c.1 * g.1);
    if cross == 0.0 && dot < 0.0 { f64::INFINITY } else { -cross.atan2(dot) }
}

/// Follows `pieces` into closed rings of vertices, each piece once, and how many pieces ended
/// where nothing goes on (none in a consistent grid). Where several pieces leave a vertex (squares
/// that meet at a cell exactly at a level), the one that turns most to the left, by the way the
/// pieces really go (`spot` places a vertex), goes on: it follows the band's own wedge there, so
/// two interiors that meet at the vertex are two rings.
///
/// Cancel is looked at before and after the sort of the band's pieces and every few thousand pieces
/// while following them; the sort itself (one call of the standard library) has no look.
fn trace(pieces: &[Piece], spot: &dyn Fn(u64) -> Option<(f64, f64)>) -> Result<(Vec<Vec<u64>>, usize), String> {
    crate::control::check()?;
    let mut order: Vec<u32> = (0..pieces.len() as u32).collect();
    order.sort_unstable_by_key(|i| (pieces[*i as usize].from, *i));
    crate::control::check()?;
    let leaving = |key: u64| {
        let start = order.partition_point(|i| pieces[*i as usize].from < key);
        let len = order[start..].partition_point(|i| pieces[*i as usize].from == key);
        &order[start..start + len]
    };
    let mut used = vec![false; pieces.len()];
    let (mut rings, mut broken) = (Vec::new(), 0usize);
    let mut pace = crate::control::Pace::default();
    for first in 0..pieces.len() {
        if used[first] {
            continue;
        }
        let (mut ring, mut at) = (Vec::new(), first);
        loop {
            if pace.stop(16) {
                return Err(crate::control::Cancelled.into());
            }
            used[at] = true;
            let piece = pieces[at];
            ring.push(piece.from);
            let mut open = leaving(piece.to).iter().map(|i| *i as usize).filter(|i| !used[*i]);
            let next = match (open.next(), open.next()) {
                (Some(only), None) => Some(only),
                (Some(a), Some(b)) => {
                    let came = heading(spot, piece);
                    let key = |i: usize| right_of(came, pieces.get(i).and_then(|p| heading(spot, *p)));
                    [a, b].into_iter().chain(open).min_by(|x, y| key(*x).total_cmp(&key(*y)).then(x.cmp(y)))
                }
                _ => None,
            };
            match next {
                Some(i) => at = i,
                None => {
                    if piece.to == pieces[first].from {
                        rings.push(ring);
                    } else {
                        broken += 1;
                    }
                    break;
                }
            }
        }
    }
    Ok((rings, broken))
}

/// A ring in cells (columns and rows from the first cell's centre, the rows going down), open (its
/// end joins its start), simple, and what it encloses.
struct Loop {
    pts: Vec<Coord>,
    /// The signed area in cells, negative for a ring that goes anticlockwise as the grid is drawn.
    area: f64,
    bounds: [f64; 4],
}

/// The signed area of a ring (positive anticlockwise), measured from its first point.
fn signed_area(pts: &[Coord]) -> f64 {
    let Some(o) = pts.first() else { return 0.0 };
    let mut sum = 0.0;
    for (a, b) in pts.iter().zip(pts.iter().cycle().skip(1)) {
        sum += (a.x - o.x) * (b.y - o.y) - (b.x - o.x) * (a.y - o.y);
    }
    sum / 2.0
}

/// Cuts a ring where it passes the same point twice: each piece between two visits of a point is a
/// ring of its own (a pinched ring becomes an outer ring and a hole that touches it, or two rings
/// that touch). Consecutive repeats are dropped first.
fn simple_rings(pts: Vec<Coord>) -> Vec<Vec<Coord>> {
    let key = |c: &Coord| ((c.x + 0.0).to_bits(), (c.y + 0.0).to_bits());
    let mut ring: Vec<Coord> = Vec::with_capacity(pts.len());
    for c in pts {
        if ring.last() != Some(&c) {
            ring.push(c);
        }
    }
    while ring.len() > 1 && ring.first() == ring.last() {
        ring.pop();
    }
    let (mut out, mut stack) = (Vec::new(), Vec::with_capacity(ring.len()));
    let mut at: HashMap<(u64, u64), usize> = HashMap::with_capacity(ring.len());
    let first = ring.first().copied();
    for c in ring.iter().copied().chain(first) {
        match at.get(&key(&c)).copied() {
            Some(i) => {
                let cut: Vec<Coord> = stack.drain(i + 1..).collect();
                for gone in &cut {
                    at.remove(&key(gone));
                }
                let mut lp = Vec::with_capacity(cut.len() + 1);
                lp.extend(stack.get(i).copied());
                lp.extend(cut);
                out.push(lp);
            }
            None => {
                at.insert(key(&c), stack.len());
                stack.push(c);
            }
        }
    }
    out
}

/// Whether `p` is inside the ring (by crossings of a ray to the right: a point on the ring is not
/// asked about).
fn inside(ring: &[Coord], p: Coord) -> bool {
    let mut inside = false;
    for (a, b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            inside = !inside;
        }
    }
    inside
}

/// What one band came to.
struct Band {
    polygons: Vec<Vec<Vec<Coord>>>,
    /// Rings with no area, left out.
    flat: usize,
    /// Pieces that led nowhere, and holes with no outer ring: left out.
    broken: usize,
}

/// A ring of cells placed on the ground, open, with a place that comes twice in a row once (rings
/// closer than the coordinates can tell collapse to fewer places).
fn world_ring(s: &Surface<'_>, ring: &[Coord]) -> Vec<Coord> {
    let mut pts: Vec<Coord> = Vec::with_capacity(ring.len());
    for c in ring {
        let c = s.world((c.x, c.y));
        if pts.last() != Some(&c) {
            pts.push(c);
        }
    }
    while pts.len() > 1 && pts.first() == pts.last() {
        pts.pop();
    }
    pts
}

/// The area, in cells, that a ring within `bounds` can't be told from none by: what the rounding of
/// its coordinates (each good to a few units in the last place of its distance from the first
/// cell's centre) amounts to along the ring's own length. A ring with more area than that is a
/// shape, however small.
fn rounding_area(bounds: [f64; 4]) -> f64 {
    let extent = (bounds[2] - bounds[0]).max(bounds[3] - bounds[1]);
    let reach = bounds.iter().fold(0.0_f64, |m, v| m.max(v.abs()));
    8.0 * f64::EPSILON * (reach + extent) * extent
}

/// Scales `(v - o)` along one axis into `[-2, 2]` by an exact power of two so signed-area cross
/// products neither overflow nor underflow across the full finite `f64` range; `None` when the
/// axis has no span (all coordinates equal or non-finite).
#[derive(Clone, Copy)]
struct AxisScale {
    origin: f64,
    scale: f64,
    /// Multiply the difference by `2^512` before dividing (for subnormal spans).
    boost: bool,
    /// Halve coordinates before subtracting (when `max - min` overflows `f64`).
    halved: bool,
}

impl AxisScale {
    /// `2^512`: turns any positive subnormal `f64` (down to `2^-1074`) into a normal float.
    const SUBNORMAL_BOOST: f64 = f64::from_bits((1023 + 512) << 52);

    fn new(origin: f64, min: f64, max: f64) -> Option<Self> {
        if !min.is_finite() || !max.is_finite() || !origin.is_finite() || min >= max {
            return None;
        }
        let diff = max - min;
        let (span, halved) = if diff.is_finite() { (diff, false) } else { (max * 0.5 - min * 0.5, true) };
        if !span.is_finite() || span <= 0.0 {
            return None;
        }
        let boost = !halved && span < f64::MIN_POSITIVE;
        let normal = if boost { span * Self::SUBNORMAL_BOOST } else { span };
        // Exact largest power of two `<= normal`, so dividing by it adds no rounding error.
        let scale = f64::from_bits(normal.to_bits() & 0x7ff0_0000_0000_0000);
        (scale.is_finite() && scale > 0.0).then_some(Self { origin, scale, boost, halved })
    }

    fn map(self, v: f64) -> f64 {
        let d = if self.halved {
            v * 0.5 - self.origin * 0.5
        } else if self.boost {
            (v - self.origin) * Self::SUBNORMAL_BOOST
        } else {
            v - self.origin
        };
        d / self.scale
    }
}

/// Whether an open world-coordinate ring (consecutive repeats already removed by [`world_ring`])
/// has collapsed to fewer than three vertices or zero area, tested with per-axis power-of-two
/// scaling so extreme origins (near `2^53`) and extreme pixel sizes (`1e-300` to `1e300`) neither
/// overflow nor underflow.
fn world_ring_collapses(pts: &[Coord]) -> bool {
    if pts.len() < 3 {
        return true;
    }
    let Some(&o) = pts.first() else { return true };
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (o.x, o.x, o.y, o.y);
    for c in pts {
        if !c.is_finite() {
            return true;
        }
        min_x = min_x.min(c.x);
        max_x = max_x.max(c.x);
        min_y = min_y.min(c.y);
        max_y = max_y.max(c.y);
    }
    let (Some(sx), Some(sy)) = (AxisScale::new(o.x, min_x, max_x), AxisScale::new(o.y, min_y, max_y)) else {
        return true;
    };
    let mut sum = 0.0;
    for (a, b) in pts.iter().zip(pts.iter().cycle().skip(1)) {
        let (ax, ay) = (sx.map(a.x), sy.map(a.y));
        let (bx, by) = (sx.map(b.x), sy.map(b.y));
        sum += ax * by - bx * ay;
    }
    let norm_area = (sum * 0.5).abs();
    !norm_area.is_finite() || norm_area <= f64::EPSILON
}

/// The most cells of a [`ShellGrid`] one outer ring is listed in: a bigger one is placed in its
/// bounding-box tree (`big`) instead.
const GRID_CELLS_A_RING: usize = 16;

/// Leaf size of [`BigIndex`].
const BIG_LEAF_SIZE: usize = 8;

/// Whether bounding box `outer` contains bounding box `inner` (`[min_x, min_y, max_x, max_y]`).
fn bounds_contains(outer: [f64; 4], inner: [f64; 4]) -> bool {
    outer[0] <= inner[0] && outer[1] <= inner[1] && inner[2] <= outer[2] && inner[3] <= outer[3]
}

fn bounds_union(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

#[derive(Clone, Copy)]
struct BigEntry {
    bounds: [f64; 4],
    rank: u32,
}

struct BigNode {
    bounds: [f64; 4],
    /// Smallest rank of any entry in this subtree, for pruning once a smaller holder is found.
    min_rank: u32,
    /// Leaf (`count > 0`): `entries[left..left + count]`, sorted by `rank`.
    /// Branch (`count == 0`): children `nodes[left]` and `nodes[right]`.
    left: u32,
    right: u32,
    count: u32,
}

/// A bounding-box tree over the outer rings too big for the grid's cells, so a hole only considers
/// big rings whose bounds contain it.
#[derive(Default)]
struct BigIndex {
    entries: Vec<BigEntry>,
    nodes: Vec<BigNode>,
}

impl BigIndex {
    /// The tree over `entries`. Building it (a partition at each level, O(n log n) in the number of
    /// big rings) has no look at Cancel: it is one step, on rings already traced, and short next to
    /// the hole search that follows, which looks.
    fn build(mut entries: Vec<BigEntry>) -> Self {
        if entries.is_empty() {
            return Self::default();
        }
        let len = entries.len();
        let mut nodes = Vec::new();
        Self::build_node(&mut entries, &mut nodes, 0, len);
        Self { entries, nodes }
    }

    /// Builds a subtree for `entries[start..end]`, returning its node index in `nodes`.
    /// Splitting at the midpoint bounds recursion depth to `ceil(log2(len))` (at most 32).
    fn build_node(entries: &mut [BigEntry], nodes: &mut Vec<BigNode>, start: usize, end: usize) -> u32 {
        let len = end - start;
        let Some(slice) = entries.get_mut(start..end) else {
            // Can't happen (the range lies inside `entries`); if it did, a node that holds nothing
            // and that every search passes over, rather than an index that points at the root.
            let idx = nodes.len() as u32;
            let empty = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
            nodes.push(BigNode { bounds: empty, min_rank: u32::MAX, left: 0, right: 0, count: 0 });
            return idx;
        };
        let (bounds, min_rank) =
            slice.iter().fold(([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], u32::MAX), |(b, r), e| {
                (bounds_union(b, e.bounds), r.min(e.rank))
            });
        let idx = nodes.len() as u32;
        if len <= BIG_LEAF_SIZE {
            slice.sort_unstable_by_key(|e| e.rank);
            nodes.push(BigNode { bounds, min_rank, left: start as u32, right: 0, count: len as u32 });
            return idx;
        }
        // Split along the axis whose box centres spread widest, so long narrow rasters split along
        // their long axis even when every shell spans the narrow one.
        let center = |e: &BigEntry, axis: usize| e.bounds[axis] * 0.5 + e.bounds[axis + 2] * 0.5;
        let (cx0, cx1, cy0, cy1) =
            slice.iter().fold((f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY), |(x0, x1, y0, y1), e| {
                let (cx, cy) = (center(e, 0), center(e, 1));
                (x0.min(cx), x1.max(cx), y0.min(cy), y1.max(cy))
            });
        let axis = usize::from((cy1 * 0.5 - cy0 * 0.5) > (cx1 * 0.5 - cx0 * 0.5));
        let mid = len / 2;
        slice.select_nth_unstable_by(mid, |a, b| {
            center(a, axis)
                .total_cmp(&center(b, axis))
                .then_with(|| a.bounds[axis].total_cmp(&b.bounds[axis]))
                .then_with(|| a.rank.cmp(&b.rank))
        });
        nodes.push(BigNode { bounds, min_rank, left: 0, right: 0, count: 0 });
        let left = Self::build_node(entries, nodes, start, start + mid);
        let right = Self::build_node(entries, nodes, start + mid, end);
        if let Some(node) = nodes.get_mut(idx as usize) {
            node.left = left;
            node.right = right;
        }
        idx
    }

    /// Finds the smallest rank `< limit` among the big rings whose bounds contain `target` and
    /// for which `accept(rank)` is true, pruning subtrees whose bounds cannot contain `target` or
    /// whose smallest rank is already `>= best`.
    fn find_first(
        &self,
        target: [f64; 4],
        limit: u32,
        stack: &mut Vec<u32>,
        pace: &mut crate::control::Pace,
        mut accept: impl FnMut(u32, &mut crate::control::Pace) -> Result<bool, String>,
    ) -> Result<Option<u32>, String> {
        if self.nodes.is_empty() {
            return Ok(None);
        }
        stack.clear();
        stack.push(0);
        let mut best = limit;
        let mut found = None;
        while let Some(ni) = stack.pop() {
            let Some(node) = self.nodes.get(ni as usize) else { continue };
            if node.min_rank >= best || !bounds_contains(node.bounds, target) {
                continue;
            }
            if pace.stop(1) {
                return Err(crate::control::Cancelled.into());
            }
            if node.count > 0 {
                let start = node.left as usize;
                let end = start.saturating_add(node.count as usize);
                if let Some(slice) = self.entries.get(start..end) {
                    for e in slice {
                        if e.rank >= best {
                            break;
                        }
                        if bounds_contains(e.bounds, target) && accept(e.rank, pace)? {
                            best = e.rank;
                            found = Some(e.rank);
                            break;
                        }
                    }
                }
            } else {
                let (l, r) = (node.left, node.right);
                let l_ok = self.nodes.get(l as usize).filter(|n| n.min_rank < best && bounds_contains(n.bounds, target));
                let r_ok = self.nodes.get(r as usize).filter(|n| n.min_rank < best && bounds_contains(n.bounds, target));
                // Push the larger `min_rank` first so LIFO explores the smaller-rank branch first.
                match (l_ok, r_ok) {
                    (Some(ln), Some(rn)) => {
                        if ln.min_rank <= rn.min_rank {
                            stack.push(r);
                            stack.push(l);
                        } else {
                            stack.push(l);
                            stack.push(r);
                        }
                    }
                    (Some(_), None) => stack.push(l),
                    (None, Some(_)) => stack.push(r),
                    (None, None) => {}
                }
            }
        }
        Ok(found)
    }
}

/// Which outer rings may hold a place: a grid over their bounds, each ring listed in the cells its
/// bounds reach (by its rank, the order of its area), so a hole is tested against the few outer
/// rings near it and not against all of them.
struct ShellGrid {
    low: [f64; 2],
    cell: [f64; 2],
    n: usize,
    cells: Vec<Vec<u32>>,
    /// The rings listed in no cell, being too big for it, indexed by bounds.
    big: BigIndex,
}

impl ShellGrid {
    /// The grid over `shells`, `by_size` being their numbers from the smallest area.
    fn new(shells: &[Loop], by_size: &[usize]) -> Self {
        let n = (shells.len() as f64).sqrt().ceil().clamp(1.0, 1024.0) as usize;
        let all = shells.iter().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |b, l| {
            [b[0].min(l.bounds[0]), b[1].min(l.bounds[1]), b[2].max(l.bounds[2]), b[3].max(l.bounds[3])]
        });
        let side = |axis: usize| ((all[axis + 2] - all[axis]) / n as f64).max(f64::MIN_POSITIVE);
        let mut grid =
            ShellGrid { low: [all[0], all[1]], cell: [side(0), side(1)], n, cells: vec![Vec::new(); n * n], big: BigIndex::default() };
        let mut big = Vec::new();
        for (rank, si) in by_size.iter().enumerate() {
            let b = shells[*si].bounds;
            let ((x0, x1), (y0, y1)) = ((grid.index(b[0], 0), grid.index(b[2], 0)), (grid.index(b[1], 1), grid.index(b[3], 1)));
            let rank = rank as u32;
            if (x1 - x0 + 1) * (y1 - y0 + 1) > GRID_CELLS_A_RING {
                big.push(BigEntry { bounds: b, rank });
            } else {
                for y in y0..=y1 {
                    for x in x0..=x1 {
                        grid.cells[y * n + x].push(rank);
                    }
                }
            }
        }
        grid.big = BigIndex::build(big);
        grid
    }

    /// The column (`axis` 0) or row (1) of the grid that the coordinate `v` is in.
    fn index(&self, v: f64, axis: usize) -> usize {
        (((v - self.low[axis]) / self.cell[axis]) as usize).min(self.n - 1)
    }

    /// The ranks of the rings listed where `p` is: all that can hold it, besides the big ones.
    fn near(&self, p: Coord) -> &[u32] {
        self.cells.get(self.index(p.y, 1) * self.n + self.index(p.x, 0)).map_or(&[], Vec::as_slice)
    }
}

/// The outer rings' holes: for each outer ring the numbers of the holes it holds, and how many holes
/// no outer ring holds. A hole goes to the smallest outer ring that contains it (the middle of its
/// first side is inside the ring, or outside, never on it), looked for among the rings near it by
/// a [`ShellGrid`], and in the order of their area, so the result is that of looking through all of
/// them. Cancel is looked at by the points of the outlines that are scanned.
fn assign_holes(shells: &[Loop], holes: &[Loop], pace: &mut crate::control::Pace) -> Result<(Vec<Vec<usize>>, usize), String> {
    if holes.is_empty() {
        return Ok((vec![Vec::new(); shells.len()], 0));
    }
    let mut by_size: Vec<usize> = (0..shells.len()).collect();
    by_size.sort_by(|a, b| shells[*a].area.abs().total_cmp(&shells[*b].area.abs()));
    let grid = ShellGrid::new(shells, &by_size);
    let mut members: Vec<Vec<usize>> = vec![Vec::new(); shells.len()];
    let mut unplaced = 0usize;
    let mut stack = Vec::new();
    for (n, hole) in holes.iter().enumerate() {
        let probe = match (hole.pts.first(), hole.pts.get(1)) {
            (Some(a), Some(b)) => Coord::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0),
            _ => continue,
        };
        let mut best_rank = u32::MAX;
        let mut holder = None;
        for &rank in grid.near(probe) {
            let Some(&si) = by_size.get(rank as usize) else { continue };
            let shell = &shells[si];
            let fits = bounds_contains(shell.bounds, hole.bounds);
            // A look at the outline scans all of it: that is the work to count.
            if pace.stop(1 + if fits { shell.pts.len() } else { 0 }) {
                return Err(crate::control::Cancelled.into());
            }
            if fits && inside(&shell.pts, probe) {
                best_rank = rank;
                holder = Some(si);
                break;
            }
        }
        if let Some(rank) = grid.big.find_first(hole.bounds, best_rank, &mut stack, pace, |rank, pace| {
            let Some(&si) = by_size.get(rank as usize) else { return Ok(false) };
            let shell = &shells[si];
            if pace.stop(1 + shell.pts.len()) {
                return Err(crate::control::Cancelled.into());
            }
            Ok(inside(&shell.pts, probe))
        })? && let Some(&si) = by_size.get(rank as usize)
        {
            holder = Some(si);
        }
        match holder {
            Some(si) => members[si].push(n),
            None => unplaced += 1,
        }
    }
    Ok((members, unplaced))
}

/// The polygons of a band, from the pieces of its boundary.
///
/// The rings are told apart (outer ring or hole, what contains what) in cells, from the first
/// cell's centre, where the numbers stay small whatever the pixel size, and are placed on the
/// ground, with the raster's own direction, only to be written.
fn band_polygons(s: &Surface<'_>, pieces: &[Piece], levels: &[f64]) -> Result<Band, String> {
    let (rings, mut broken) = trace(pieces, &|key| s.place(key, levels))?;
    let (mut shells, mut holes): (Vec<Loop>, Vec<Loop>) = (Vec::new(), Vec::new());
    let mut flat = 0usize;
    let mut pace = crate::control::Pace::default();
    for keys in rings {
        let mut pts = Vec::with_capacity(keys.len());
        for key in &keys {
            if pace.stop(8) {
                return Err(crate::control::Cancelled.into());
            }
            match s.place(*key, levels) {
                Some(at) => pts.push(Coord::new(at.0, at.1)),
                None => {
                    broken += 1;
                    pts.clear();
                    break;
                }
            }
        }
        for lp in simple_rings(pts) {
            let area = signed_area(&lp);
            let bounds = lp.iter().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |b, c| {
                [b[0].min(c.x), b[1].min(c.y), b[2].max(c.x), b[3].max(c.y)]
            });
            // Left out: a ring with no area, or one that the coordinates can't tell from none, or
            // one that collapses to fewer than three places or zero area once it is on the ground.
            if lp.len() < 3 || area.abs() <= rounding_area(bounds) || world_ring_collapses(&world_ring(s, &lp)) {
                flat += 1;
                continue;
            }
            // With the rows going down, an outer ring (the band on its left, anticlockwise as the
            // grid is drawn north up) has a negative area, and a hole a positive one.
            let lp = Loop { pts: lp, area, bounds };
            if area < 0.0 { shells.push(lp) } else { holes.push(lp) }
        }
    }
    let (members, unplaced) = assign_holes(&shells, &holes, &mut pace)?;
    broken += unplaced;
    // On the ground the area is the grid's times the pixel's (negative north up): a ring goes
    // anticlockwise there when the two have the same sign.
    // By the signs, not the product, which a tiny pixel size rounds to zero.
    let ground = if (s.r.transform.pixel_width < 0.0) != (s.r.transform.pixel_height < 0.0) { -1.0 } else { 1.0 };
    let ring = |lp: &Loop, outer: bool| {
        let mut pts = world_ring(s, &lp.pts);
        // Outer rings anticlockwise on the ground, holes clockwise.
        if ((lp.area < 0.0) == (ground < 0.0)) != outer {
            pts.reverse();
        }
        pts.extend(pts.first().copied());
        pts
    };
    let polygons = shells
        .iter()
        .zip(&members)
        .map(|(shell, held)| {
            let mut rings = vec![ring(shell, true)];
            rings.extend(held.iter().filter_map(|n| holes.get(*n)).map(|h| ring(h, false)));
            rings
        })
        .collect();
    Ok(Band { polygons, flat, broken })
}

/// What the bands lost, as losses: rings with no area, and rings that could not be closed or placed.
fn ring_losses(flat: usize, broken: usize) -> Vec<LossMessage> {
    ring_losses_for(flat, broken, "bands")
}

fn ring_losses_for(flat: usize, broken: usize, what: &str) -> Vec<LossMessage> {
    let mut losses = Vec::new();
    if flat > 0 {
        losses.push(LossMessage {
            code: LossCode::DroppedGeometry,
            text: format!(
                "Contour: {flat} ring(s) of the {what} with no area (or too little to tell from rounding, or fewer than three places at the raster's precision), as around a cell exactly at a level, were not written"
            ),
        });
    }
    if broken > 0 {
        losses.push(LossMessage {
            code: LossCode::DroppedGeometry,
            text: format!("Contour: {broken} ring(s) of the {what} could not be closed or placed and were left out of them"),
        });
    }
    losses
}

/// A unioned, valid polygon mask in the raster's own coordinate system.
struct PreparedMask<'a> {
    name: &'a str,
    poly: geo::MultiPolygon<f64>,
    /// Slightly padded bounding box for fast rejection before overlay operations.
    extent: Extent,
    /// Total area of `poly` in the raster's coordinate units squared.
    area: f64,
    /// Approximate memory held by `poly`, charged against the run's budget.
    bytes: u64,
}

#[derive(Default)]
struct MaskReport {
    empty_features: usize,
    invalid_features: usize,
    failed_parts: usize,
    zero_area_parts: usize,
}

/// Projects a single ring into the raster's CRS using `to_grid`, returning `None` if any vertex
/// fails projection or is non-finite.
fn project_ring_to_world(ring: &[Coord], to_grid: &ToGrid) -> Option<Vec<Coord>> {
    if ring.len() < 3 {
        return None;
    }
    let mut pts = Vec::with_capacity(ring.len());
    for &c in ring {
        let p = to_grid.vertex(c)?;
        if !p.is_finite() {
            return None;
        }
        pts.push(p);
    }
    Some(pts)
}

/// Converts a projected ring in the raster's CRS into a `geo::LineString`, adding `(shift_x, shift_y)`.
fn shifted_line_string(ring: &[Coord], shift_x: f64, shift_y: f64) -> Option<geo::LineString<f64>> {
    let mut pts = Vec::with_capacity(ring.len());
    for &c in ring {
        let (x, y) = (c.x + shift_x, c.y + shift_y);
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        pts.push(geo::Coord { x, y });
    }
    Some(geo::LineString::new(pts))
}

/// Converts a `geo::MultiPolygon<f64>` in the raster's CRS back to closed, OGC-oriented
/// multipolygon rings (outer anticlockwise, holes clockwise), returning the polygons and how many
/// rings (exteriors or holes) were dropped for having a non-finite coordinate or fewer than four
/// closed points.
fn geo_to_polys(mp: &geo::MultiPolygon<f64>) -> (Vec<Vec<Vec<Coord>>>, usize) {
    use geo::orient::{Direction, Orient};
    let oriented = mp.orient(Direction::Default);
    let to_ring = |ls: &geo::LineString<f64>| -> Option<Vec<Coord>> {
        let mut pts: Vec<Coord> = Vec::with_capacity(ls.0.len());
        for c in &ls.0 {
            if !c.x.is_finite() || !c.y.is_finite() {
                return None;
            }
            let pt = Coord::new(c.x, c.y);
            if pts.last() != Some(&pt) {
                pts.push(pt);
            }
        }
        if pts.first() != pts.last()
            && let Some(&first) = pts.first()
        {
            pts.push(first);
        }
        (pts.len() >= 4).then_some(pts)
    };
    let mut out = Vec::with_capacity(oriented.0.len());
    let mut dropped = 0usize;
    for p in &oriented.0 {
        let Some(ext) = to_ring(p.exterior()) else {
            dropped += 1;
            continue;
        };
        let mut rings = Vec::with_capacity(1 + p.interiors().len());
        rings.push(ext);
        for hole in p.interiors() {
            match to_ring(hole) {
                Some(h) => rings.push(h),
                None => dropped += 1,
            }
        }
        out.push(rings);
    }
    (out, dropped)
}

/// Converts clipped `geo::MultiLineString<f64>` parts in the raster's CRS back to polylines,
/// deduplicating consecutive points and counting any part dropped for a non-finite coordinate or
/// collapsing below two distinct points (three for a closed loop).
fn geo_to_lines(mls: &geo::MultiLineString<f64>) -> (Vec<Vec<Coord>>, usize) {
    let mut out = Vec::with_capacity(mls.0.len());
    let mut dropped = 0usize;
    for ls in &mls.0 {
        let mut pts: Vec<Coord> = Vec::with_capacity(ls.0.len());
        let mut finite = true;
        for c in &ls.0 {
            if !c.x.is_finite() || !c.y.is_finite() {
                finite = false;
                break;
            }
            let pt = Coord::new(c.x, c.y);
            if pts.last() != Some(&pt) {
                pts.push(pt);
            }
        }
        if !finite {
            dropped += 1;
            continue;
        }
        let closed = pts.len() > 1 && pts.first() == pts.last();
        let distinct = if closed { pts.len().saturating_sub(1) } else { pts.len() };
        if distinct >= if closed { 3 } else { 2 } {
            out.push(pts);
        } else {
            dropped += 1;
        }
    }
    (out, dropped)
}

fn ring_extent(ring: &[Coord]) -> Extent {
    let mut ext = Extent::EMPTY;
    for &c in ring {
        ext.expand(c);
    }
    ext
}

/// Filters `polys` to parts (and holes within kept parts) whose extents intersect `target`,
/// converting only those into a `geo::MultiPolygon<f64>`. Any disjoint part or hole cannot affect
/// an intersection with a mask inside `target`.
fn polys_meeting_extent_to_geo(polys: &[Vec<Vec<Coord>>], target: &Extent) -> geo::MultiPolygon<f64> {
    let to_ring = |r: &[Coord]| geo::LineString::new(r.iter().map(|c| geo::Coord { x: c.x, y: c.y }).collect());
    geo::MultiPolygon::new(
        polys
            .iter()
            .filter_map(|rings| {
                let (first, rest) = rings.split_first()?;
                if !ring_extent(first).intersects(target) {
                    return None;
                }
                let holes = rest.iter().filter(|h| ring_extent(h).intersects(target)).map(|h| to_ring(h)).collect();
                Some(geo::Polygon::new(to_ring(first), holes))
            })
            .collect(),
    )
}

fn geo_poly_extent(p: &geo::Polygon<f64>) -> Extent {
    let mut ext = Extent::EMPTY;
    for c in &p.exterior().0 {
        ext.expand(Coord::new(c.x, c.y));
    }
    ext
}

fn geo_polys_extent(mp: &geo::MultiPolygon<f64>) -> Extent {
    let mut ext = Extent::EMPTY;
    for p in &mp.0 {
        for c in &p.exterior().0 {
            ext.expand(Coord::new(c.x, c.y));
        }
    }
    ext
}

fn mask_parts_meeting(mask: &PreparedMask<'_>, target: &Extent) -> geo::MultiPolygon<f64> {
    geo::MultiPolygon::new(mask.poly.0.iter().filter(|p| geo_poly_extent(p).intersects(target)).cloned().collect())
}

/// Clips polygon parts to `mask`, pre-filtering disjoint parts and holes against `mask.extent`,
/// charging the unclipped input and overlay working copies against `budget`, and bounding
/// cross-input edge crossings before calling `intersection_fine`.
///
/// The single `intersection_fine` call per level runs without a Cancel check inside it; callers
/// check Cancel before each level and during cross-input complexity bounding.
fn clip_polys_to_mask(
    polys: &[Vec<Vec<Coord>>],
    mask: &PreparedMask<'_>,
    held_bytes: u64,
    budget: u64,
    name: &str,
    cap: usize,
) -> Result<(Vec<Vec<Vec<Coord>>>, usize), String> {
    if polys.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let unclipped_bytes = poly_feature_bytes(polys);
    if held_bytes.saturating_add(unclipped_bytes.saturating_mul(2)) > budget {
        return Err(too_much(name, cap, "segments, border sides and clipped polygons"));
    }
    let geo_polys = polys_meeting_extent_to_geo(polys, &mask.extent);
    if geo_polys.0.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let subj_ext = geo_polys_extent(&geo_polys);
    let near_mask = mask_parts_meeting(mask, &subj_ext);
    if near_mask.0.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let geo_bytes = kept_union_bytes(&[], &geo_polys) as u64;
    let overlay_held = held_bytes.saturating_add(unclipped_bytes).saturating_add(geo_bytes.saturating_mul(2));
    if overlay_held > budget {
        return Err(too_much(name, cap, "segments, border sides and clipped polygons"));
    }
    check_cross_poly_complexity(&geo_polys.0, &near_mask.0, overlay_held, budget, name, cap)?;
    crate::control::check()?;
    let clipped = rustgis_data::overlay::intersection_fine(&geo_polys, &near_mask);
    Ok(geo_to_polys(&clipped))
}

/// Clips polylines to `mask` on an `i64` fine grid (`clip_fine`), pre-filtering lines against
/// `mask.extent` and mask parts against the lines' extent, charging working copies against
/// `budget`, and bounding cross-input edge crossings before calling `clip_fine`.
///
/// The single `clip_fine` call per level runs without a Cancel check inside it; callers check
/// Cancel before each level and during cross-input complexity bounding.
fn clip_lines_to_mask(
    lines: &[Vec<Coord>],
    mask: &PreparedMask<'_>,
    held_bytes: u64,
    budget: u64,
    name: &str,
    cap: usize,
) -> Result<(Vec<Vec<Coord>>, usize), String> {
    let lines_bytes: u64 = lines.iter().map(|pts| line_feature_bytes(pts.capacity())).fold(0u64, u64::saturating_add);
    if held_bytes.saturating_add(lines_bytes.saturating_mul(2)) > budget {
        return Err(too_much(name, cap, "segments and clipped lines"));
    }
    let mut mls_ext = Extent::EMPTY;
    let mut mls_vec = Vec::new();
    let mut mls_bytes = 0u64;
    for pts in lines {
        let ext = ring_extent(pts);
        if !ext.intersects(&mask.extent) {
            continue;
        }
        mls_ext.expand(Coord::new(ext.min_x, ext.min_y));
        mls_ext.expand(Coord::new(ext.max_x, ext.max_y));
        mls_bytes = mls_bytes.saturating_add((pts.len() as u64).saturating_mul(size_of::<geo::Coord<f64>>() as u64));
        mls_vec.push(geo::LineString::new(pts.iter().map(|c| geo::Coord { x: c.x, y: c.y }).collect()));
    }
    if mls_vec.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let near_mask = mask_parts_meeting(mask, &mls_ext);
    if near_mask.0.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let overlay_held = held_bytes.saturating_add(lines_bytes).saturating_add(mls_bytes.saturating_mul(2));
    if overlay_held > budget {
        return Err(too_much(name, cap, "segments and clipped lines"));
    }
    let mls = geo::MultiLineString::new(mls_vec);
    check_cross_line_complexity(&mls.0, &near_mask.0, overlay_held, budget, name, cap)?;
    crate::control::check()?;
    let cut = rustgis_data::overlay::clip_fine(&near_mask, &mls, false);
    Ok(geo_to_lines(&cut))
}

fn format_pct(pct: f64) -> String {
    if pct < 0.01 {
        "<0.01%".to_string()
    } else if pct < 0.1 {
        format!("{pct:.2}%")
    } else {
        format!("{pct:.1}%")
    }
}

fn format_area(area: f64) -> String {
    let trim = |s: String| {
        if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s }
    };
    if area >= 100.0 {
        format!("{area:.0}")
    } else if area >= 10.0 {
        trim(format!("{area:.1}"))
    } else if area >= 1.0 {
        trim(format!("{area:.2}"))
    } else if area >= 1e-4 {
        let precision = (2.0 - area.log10().floor()).max(0.0) as usize;
        trim(format!("{area:.precision$}"))
    } else {
        format!("{area:.2e}")
    }
}

/// The squared coordinate unit of `crs`, for reporting planar areas measured in `crs`.
fn crs_area_unit(crs: Crs) -> &'static str {
    if crs.is_geographic() {
        return if (crs.degrees_per_unit() - 0.9).abs() < 1e-9 { "square grads" } else { "square degrees" };
    }
    let metres = crs.metres_per_unit();
    if (metres - 1.0).abs() < 1e-9 {
        "m²"
    } else if (metres - 0.3048).abs() < 1e-9 {
        "ft²"
    } else if (metres - 1200.0 / 3937.0).abs() < 1e-9 {
        "square US survey feet"
    } else if (metres - 1000.0).abs() < 1e-9 {
        "km²"
    } else {
        "square units"
    }
}

/// Validates and extracts the optional `mask` layer name parameter so presence checks stay in sync.
fn mask_name(p: &Json) -> Result<Option<&str>, String> {
    match p.get("mask") {
        None | Some(Json::Null) => Ok(None),
        Some(Json::String(text)) => {
            let trimmed = text.trim();
            Ok((!trimmed.is_empty()).then_some(trimmed))
        }
        Some(_) => Err("mask must be the name of a polygon layer".into()),
    }
}

/// Conservative working + output bytes charged per edge crossing in a mask union.
/// Four crossings can create a 5-vertex hole (104 bytes kept in `geo::MultiPolygon` plus overlay
/// planar-graph working storage), matching [`POLYGON_RECORD_BYTES`].
const MASK_CROSSING_BYTES: u64 = POLYGON_RECORD_BYTES;

/// One ring or polyline edge extracted for pre-overlay complexity bounding.
#[derive(Clone, Copy)]
struct MaskEdge {
    a: Coord,
    b: Coord,
    x0: f64,
    x1: f64,
    y0: f64,
    y1: f64,
    ring: usize,
    idx: usize,
    ring_len: usize,
    /// `0` for subject (or mask self-union), `1` for mask in cross-input overlay checks.
    group: u8,
}

impl MaskEdge {
    fn lo(&self, by_y: bool) -> f64 {
        if by_y { self.y0 } else { self.x0 }
    }
    fn hi(&self, by_y: bool) -> f64 {
        if by_y { self.y1 } else { self.x1 }
    }
    fn perp_lo(&self, by_y: bool) -> f64 {
        if by_y { self.x0 } else { self.y0 }
    }
    fn perp_hi(&self, by_y: bool) -> f64 {
        if by_y { self.x1 } else { self.y1 }
    }
    fn adjacent_in_ring(&self, other: &Self) -> bool {
        if self.ring != other.ring {
            return false;
        }
        let (lo, hi) = (self.idx.min(other.idx), self.idx.max(other.idx));
        hi == lo + 1 || (lo == 0 && hi + 1 == self.ring_len)
    }
}

fn orient2d(a: Coord, b: Coord, c: Coord) -> f64 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

fn on_segment_bbox(a: Coord, b: Coord, p: Coord) -> bool {
    p.x >= a.x.min(b.x) && p.x <= a.x.max(b.x) && p.y >= a.y.min(b.y) && p.y <= a.y.max(b.y)
}

/// Whether two segments intersect at a point other than merely sharing an endpoint or being
/// identical/opposite (coincident edges cancel in a union rather than creating new vertices).
fn segments_cross(a1: Coord, b1: Coord, a2: Coord, b2: Coord) -> bool {
    if (a1 == a2 && b1 == b2) || (a1 == b2 && b1 == a2) {
        return false;
    }
    let o1 = orient2d(a1, b1, a2);
    let o2 = orient2d(a1, b1, b2);
    let o3 = orient2d(a2, b2, a1);
    let o4 = orient2d(a2, b2, b1);
    if !(o1.is_finite() && o2.is_finite() && o3.is_finite() && o4.is_finite()) {
        return true;
    }
    if ((o1 > 0.0 && o2 < 0.0) || (o1 < 0.0 && o2 > 0.0)) && ((o3 > 0.0 && o4 < 0.0) || (o3 < 0.0 && o4 > 0.0)) {
        return true;
    }
    let shared_end = a1 == a2 || a1 == b2 || b1 == a2 || b1 == b2;
    if shared_end {
        if o1 == 0.0 && o2 == 0.0 {
            let (other1, other2, shared) = if a1 == a2 {
                (b1, b2, a1)
            } else if a1 == b2 {
                (b1, a2, a1)
            } else if b1 == a2 {
                (a1, b2, b1)
            } else {
                (a1, a2, b1)
            };
            let dot = (other1.x - shared.x) * (other2.x - shared.x) + (other1.y - shared.y) * (other2.y - shared.y);
            return dot > 0.0;
        }
        return false;
    }
    (o1 == 0.0 && on_segment_bbox(a1, b1, a2))
        || (o2 == 0.0 && on_segment_bbox(a1, b1, b2))
        || (o3 == 0.0 && on_segment_bbox(a2, b2, a1))
        || (o4 == 0.0 && on_segment_bbox(a2, b2, b1))
}

/// Normalizes a projected ring's vertex sequence so rotated or reversed copies produce the same
/// sequence of bit-encoded coordinates (`-0.0` normalized to `+0.0`, closing duplicate removed).
fn canonical_ring_bits(ring: &geo::LineString<f64>) -> Vec<(u64, u64)> {
    let norm = |v: f64| if v == 0.0 { 0.0_f64.to_bits() } else { v.to_bits() };
    let mut pts: Vec<(u64, u64)> = ring.0.iter().map(|c| (norm(c.x), norm(c.y))).collect();
    if pts.len() > 1 && pts.first() == pts.last() {
        pts.pop();
    }
    let n = pts.len();
    if n <= 1 {
        return pts;
    }
    let mut min_i = 0usize;
    for i in 1..n {
        if pts.get(i) < pts.get(min_i) {
            min_i = i;
        }
    }
    let mut fwd = Vec::with_capacity(n);
    let mut rev = Vec::with_capacity(n);
    for step in 0..n {
        if let Some(&p) = pts.get((min_i + step) % n) {
            fwd.push(p);
        }
        if let Some(&p) = pts.get((min_i + n - step) % n) {
            rev.push(p);
        }
    }
    if rev < fwd { rev } else { fwd }
}

fn canonical_poly_bits(poly: &geo::Polygon<f64>) -> (Vec<(u64, u64)>, Vec<Vec<(u64, u64)>>) {
    let ext = canonical_ring_bits(poly.exterior());
    let mut holes: Vec<Vec<(u64, u64)>> = poly.interiors().iter().map(canonical_ring_bits).collect();
    holes.sort_unstable();
    (ext, holes)
}

fn hash_canonical_poly(poly: &geo::Polygon<f64>) -> u64 {
    use std::hash::{Hash, Hasher};
    let (ext, holes) = canonical_poly_bits(poly);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    ext.hash(&mut hasher);
    holes.hash(&mut hasher);
    hasher.finish()
}

/// Deduplicates identical projected mask polygons (modulo ring start vertex and winding direction)
/// so repeated mask rows do not cause quadratic preflight or union work while preserving the exact
/// union area.
fn dedup_projected_polys(polys: Vec<geo::Polygon<f64>>) -> Result<Vec<geo::Polygon<f64>>, String> {
    if polys.len() <= 1 {
        return Ok(polys);
    }
    let mut unique: Vec<geo::Polygon<f64>> = Vec::with_capacity(polys.len());
    let mut seen: HashMap<u64, Vec<usize>> = HashMap::with_capacity(polys.len());
    let mut pace = crate::control::Pace::default();
    for poly in polys {
        if pace.stop(16) {
            return Err(crate::control::Cancelled.into());
        }
        let h = hash_canonical_poly(&poly);
        let bucket = seen.entry(h).or_default();
        let mut dup = false;
        if !bucket.is_empty() {
            let key = canonical_poly_bits(&poly);
            for &idx in bucket.iter() {
                if let Some(existing) = unique.get(idx)
                    && canonical_poly_bits(existing) == key
                {
                    dup = true;
                    break;
                }
            }
        }
        if !dup {
            let idx = unique.len();
            unique.push(poly);
            bucket.push(idx);
        }
    }
    Ok(unique)
}

fn append_poly_edges(
    polys: &[geo::Polygon<f64>],
    group: u8,
    ring_id: &mut usize,
    edges: &mut Vec<MaskEdge>,
    pace: &mut crate::control::Pace,
) -> Result<(), String> {
    for poly in polys {
        for ring in std::iter::once(poly.exterior()).chain(poly.interiors()) {
            let n = ring.0.len().saturating_sub(1);
            for (idx, w) in ring.0.windows(2).enumerate() {
                if pace.stop(16) {
                    return Err(crate::control::Cancelled.into());
                }
                let (Some(a), Some(b)) = (w.first(), w.get(1)) else { continue };
                let (a, b) = (Coord::new(a.x, a.y), Coord::new(b.x, b.y));
                if a == b {
                    continue;
                }
                edges.push(MaskEdge {
                    a,
                    b,
                    x0: a.x.min(b.x),
                    x1: a.x.max(b.x),
                    y0: a.y.min(b.y),
                    y1: a.y.max(b.y),
                    ring: *ring_id,
                    idx,
                    ring_len: n,
                    group,
                });
            }
            *ring_id += 1;
        }
    }
    Ok(())
}

fn append_line_edges(
    lines: &[geo::LineString<f64>],
    group: u8,
    ring_id: &mut usize,
    edges: &mut Vec<MaskEdge>,
    pace: &mut crate::control::Pace,
) -> Result<(), String> {
    for ls in lines {
        let n = ls.0.len().saturating_sub(1);
        for (idx, w) in ls.0.windows(2).enumerate() {
            if pace.stop(16) {
                return Err(crate::control::Cancelled.into());
            }
            let (Some(a), Some(b)) = (w.first(), w.get(1)) else { continue };
            let (a, b) = (Coord::new(a.x, a.y), Coord::new(b.x, b.y));
            if a == b {
                continue;
            }
            edges.push(MaskEdge {
                a,
                b,
                x0: a.x.min(b.x),
                x1: a.x.max(b.x),
                y0: a.y.min(b.y),
                y1: a.y.max(b.y),
                ring: *ring_id,
                idx,
                ring_len: n,
                group,
            });
        }
        *ring_id += 1;
    }
    Ok(())
}

/// Active edge buckets for one side of the 2D complexity sweep, charging live capacity growth
/// against `budget`.
struct SweepBuckets {
    buckets: Vec<Vec<(usize, usize)>>,
    pruned: Vec<f64>,
    tall: Vec<usize>,
    tall_pruned: f64,
    bytes: u64,
}

impl SweepBuckets {
    const COUNT: usize = 256;
    const TALL_SPAN: usize = 16;

    fn new() -> Self {
        let base = (Self::COUNT as u64).saturating_mul((size_of::<Vec<(usize, usize)>>() + size_of::<f64>()) as u64);
        Self {
            buckets: vec![Vec::new(); Self::COUNT],
            pruned: vec![f64::NEG_INFINITY; Self::COUNT],
            tall: Vec::new(),
            tall_pruned: f64::NEG_INFINITY,
            bytes: base,
        }
    }

    fn insert(
        &mut self,
        ei: usize,
        b0: usize,
        b1: usize,
        other_bytes: u64,
        budget: u64,
        name: &str,
        cap: usize,
        what: &str,
    ) -> Result<(), String> {
        if b1 - b0 >= Self::TALL_SPAN {
            let before = self.tall.capacity();
            if self.tall.len() == before {
                let next_cap = before.max(4).saturating_mul(2);
                let delta = (next_cap.saturating_sub(before) as u64).saturating_mul(size_of::<usize>() as u64);
                if other_bytes.saturating_add(self.bytes).saturating_add(delta) > budget {
                    return Err(too_much(name, cap, what));
                }
            }
            self.tall.push(ei);
            let after = self.tall.capacity();
            if after > before {
                self.bytes = self.bytes.saturating_add(((after - before) as u64).saturating_mul(size_of::<usize>() as u64));
            }
        } else {
            for b in b0..=b1 {
                if let Some(slot) = self.buckets.get_mut(b) {
                    let before = slot.capacity();
                    if slot.len() == before {
                        let next_cap = before.max(4).saturating_mul(2);
                        let delta = (next_cap.saturating_sub(before) as u64).saturating_mul(size_of::<(usize, usize)>() as u64);
                        if other_bytes.saturating_add(self.bytes).saturating_add(delta) > budget {
                            return Err(too_much(name, cap, what));
                        }
                    }
                    slot.push((ei, b0));
                    let after = slot.capacity();
                    if after > before {
                        self.bytes =
                            self.bytes.saturating_add(((after - before) as u64).saturating_mul(size_of::<(usize, usize)>() as u64));
                    }
                }
            }
        }
        Ok(())
    }

    #[expect(clippy::too_many_arguments, reason = "hot inner check over active buckets and tall edges")]
    fn count_against(
        &mut self,
        e: &MaskEdge,
        by_y: bool,
        b0: usize,
        b1: usize,
        edges: &[MaskEdge],
        skip_adjacent: bool,
        crossings: &mut u64,
        max_crossings: u64,
        pace: &mut crate::control::Pace,
        name: &str,
        cap: usize,
        what: &str,
    ) -> Result<(), String> {
        let e_lo = e.lo(by_y);
        let e_perp_lo = e.perp_lo(by_y);
        let e_perp_hi = e.perp_hi(by_y);
        for b in b0..=b1 {
            if let Some(last) = self.pruned.get_mut(b)
                && e_lo > *last
            {
                if let Some(slot) = self.buckets.get_mut(b) {
                    slot.retain(|&(ai, _)| edges.get(ai).is_some_and(|a| a.hi(by_y) >= e_lo));
                }
                *last = e_lo;
            }
            if let Some(slot) = self.buckets.get(b) {
                for &(ai, a_b0) in slot {
                    if pace.stop(1) {
                        return Err(crate::control::Cancelled.into());
                    }
                    // Visit each (active, incoming) pair once, in the first bucket they share.
                    if b != a_b0.max(b0) {
                        continue;
                    }
                    let Some(&a) = edges.get(ai) else { continue };
                    if a.perp_lo(by_y) > e_perp_hi || e_perp_lo > a.perp_hi(by_y) || (skip_adjacent && a.adjacent_in_ring(e)) {
                        continue;
                    }
                    if segments_cross(a.a, a.b, e.a, e.b) {
                        *crossings += 1;
                        if *crossings > max_crossings {
                            return Err(too_much(name, cap, what));
                        }
                    }
                }
            }
        }
        if e_lo > self.tall_pruned {
            self.tall.retain(|&ai| edges.get(ai).is_some_and(|a| a.hi(by_y) >= e_lo));
            self.tall_pruned = e_lo;
        }
        for &ai in &self.tall {
            if pace.stop(1) {
                return Err(crate::control::Cancelled.into());
            }
            let Some(&a) = edges.get(ai) else { continue };
            if a.perp_lo(by_y) > e_perp_hi || e_perp_lo > a.perp_hi(by_y) || (skip_adjacent && a.adjacent_in_ring(e)) {
                continue;
            }
            if segments_cross(a.a, a.b, e.a, e.b) {
                *crossings += 1;
                if *crossings > max_crossings {
                    return Err(too_much(name, cap, what));
                }
            }
        }
        Ok(())
    }
}

/// Bounds the crossing complexity of `polys` before calling `union_all_fine`, refusing masks whose
/// edge crossings would blow up union output past `budget` (such as dense crossing strips) while
/// accepting ordinary low-crossing masks (including disjoint grids and adjacent or nested bands).
///
/// Cancel is checked between edges and during sweep comparisons; the sort calls (standard library)
/// have no Cancel check inside them.
fn check_mask_union_complexity(polys: &[geo::Polygon<f64>], held_bytes: u64, budget: u64, name: &str, cap: usize) -> Result<(), String> {
    let room = budget.saturating_sub(held_bytes);
    let max_crossings = room / MASK_CROSSING_BYTES;
    let total_edges: usize = polys
        .iter()
        .flat_map(|p| std::iter::once(p.exterior()).chain(p.interiors()))
        .map(|r| r.0.len().saturating_sub(1))
        .fold(0usize, usize::saturating_add);
    let max_possible = (total_edges as u64).saturating_mul((total_edges as u64).saturating_sub(1)) / 2;
    if max_possible <= max_crossings {
        return Ok(());
    }
    let edges_bytes = (total_edges as u64).saturating_mul(size_of::<MaskEdge>() as u64);
    let sort_bytes = (total_edges as u64).saturating_mul((size_of::<usize>() + size_of::<f64>()) as u64);
    if held_bytes.saturating_add(edges_bytes).saturating_add(sort_bytes) > budget {
        return Err(too_much(name, cap, "mask union edges"));
    }
    let mut edges = Vec::with_capacity(total_edges);
    let mut pace = crate::control::Pace::default();
    let mut ring_id = 0usize;
    append_poly_edges(polys, 0, &mut ring_id, &mut edges, &mut pace)?;
    let count_1d = |by_y: bool, pace: &mut crate::control::Pace| -> Result<u64, String> {
        let mut order: Vec<usize> = (0..edges.len()).collect();
        let lo = |i: &usize| edges.get(*i).map_or(0.0, |e| e.lo(by_y));
        crate::control::check()?;
        order.sort_unstable_by(|a, b| lo(a).total_cmp(&lo(b)));
        crate::control::check()?;
        let los: Vec<f64> = order.iter().map(lo).collect();
        let mut pairs = 0u64;
        for (k, i) in order.iter().enumerate() {
            if pace.stop(16) {
                return Err(crate::control::Cancelled.into());
            }
            let hi = edges.get(*i).map_or(0.0, |e| e.hi(by_y));
            let rest = los.get(k + 1..).unwrap_or(&[]);
            pairs = pairs.saturating_add(rest.partition_point(|l| *l <= hi) as u64);
        }
        Ok(pairs)
    };
    let x_pairs = count_1d(false, &mut pace)?;
    if x_pairs <= max_crossings {
        return Ok(());
    }
    let y_pairs = count_1d(true, &mut pace)?;
    if y_pairs <= max_crossings {
        return Ok(());
    }
    let by_y = y_pairs < x_pairs;
    let mut order: Vec<usize> = (0..edges.len()).collect();
    crate::control::check()?;
    order.sort_unstable_by(|a, b| {
        let la = edges.get(*a).map_or(0.0, |e| e.lo(by_y));
        let lb = edges.get(*b).map_or(0.0, |e| e.lo(by_y));
        la.total_cmp(&lb)
    });
    let base_bytes = held_bytes
        .saturating_add((edges.capacity() as u64).saturating_mul(size_of::<MaskEdge>() as u64))
        .saturating_add((order.capacity() as u64).saturating_mul(size_of::<usize>() as u64));
    let (mut perp_min, mut perp_max) = (f64::INFINITY, f64::NEG_INFINITY);
    for e in &edges {
        perp_min = perp_min.min(e.perp_lo(by_y));
        perp_max = perp_max.max(e.perp_hi(by_y));
    }
    let perp_span = perp_max - perp_min;
    let bucket_of = |v: f64| -> usize {
        if !perp_span.is_finite() || perp_span <= 0.0 {
            return 0;
        }
        let frac = ((v - perp_min) / perp_span).clamp(0.0, 1.0);
        ((frac * (SweepBuckets::COUNT as f64)).floor() as usize).min(SweepBuckets::COUNT - 1)
    };
    let mut active = SweepBuckets::new();
    let mut crossings = 0u64;
    for &ei in &order {
        let Some(&e) = edges.get(ei) else { continue };
        let b0 = bucket_of(e.perp_lo(by_y));
        let b1 = bucket_of(e.perp_hi(by_y));
        active.count_against(
            &e,
            by_y,
            b0,
            b1,
            &edges,
            true,
            &mut crossings,
            max_crossings,
            &mut pace,
            name,
            cap,
            "mask union intersections",
        )?;
        active.insert(ei, b0, b1, base_bytes, budget, name, cap, "mask union intersections")?;
    }
    Ok(())
}

/// Bounds cross-input edge-crossing complexity between subject edges (`group == 0`) and mask
/// edges (`group == 1`) before calling `intersection_fine` or `clip_fine`, preventing
/// multiplicative output blowups (such as orthogonal strips) before allocation.
///
/// Cancel is checked between edges and during sweep comparisons; the sort calls (standard library)
/// have no Cancel check inside them.
#[expect(clippy::too_many_arguments, reason = "keeps cross-input complexity bounding together with budget parameters")]
fn check_cross_edges_complexity(
    edges: Vec<MaskEdge>,
    subj_count: usize,
    mask_count: usize,
    held_bytes: u64,
    budget: u64,
    name: &str,
    cap: usize,
    what: &str,
) -> Result<(), String> {
    let room = budget.saturating_sub(held_bytes);
    let max_crossings = room / MASK_CROSSING_BYTES;
    if (subj_count as u64).saturating_mul(mask_count as u64) <= max_crossings {
        return Ok(());
    }
    let mut pace = crate::control::Pace::default();
    let count_cross_1d = |by_y: bool, pace: &mut crate::control::Pace| -> Result<u64, String> {
        let mut s_los: Vec<f64> = Vec::with_capacity(subj_count);
        let mut m_los: Vec<f64> = Vec::with_capacity(mask_count);
        for e in &edges {
            if e.group == 0 {
                s_los.push(e.lo(by_y));
            } else {
                m_los.push(e.lo(by_y));
            }
        }
        crate::control::check()?;
        s_los.sort_unstable_by(f64::total_cmp);
        m_los.sort_unstable_by(f64::total_cmp);
        crate::control::check()?;
        let mut pairs = 0u64;
        for e in &edges {
            if pace.stop(16) {
                return Err(crate::control::Cancelled.into());
            }
            let (lo, hi) = (e.lo(by_y), e.hi(by_y));
            let hit = if e.group == 0 {
                m_los.partition_point(|&l| l <= hi).saturating_sub(m_los.partition_point(|&l| l < lo))
            } else {
                s_los.partition_point(|&l| l <= hi).saturating_sub(s_los.partition_point(|&l| l <= lo))
            };
            pairs = pairs.saturating_add(hit as u64);
        }
        Ok(pairs)
    };
    let x_pairs = count_cross_1d(false, &mut pace)?;
    if x_pairs <= max_crossings {
        return Ok(());
    }
    let y_pairs = count_cross_1d(true, &mut pace)?;
    if y_pairs <= max_crossings {
        return Ok(());
    }
    let by_y = y_pairs < x_pairs;
    let mut order: Vec<usize> = (0..edges.len()).collect();
    crate::control::check()?;
    order.sort_unstable_by(|a, b| {
        let la = edges.get(*a).map_or(0.0, |e| e.lo(by_y));
        let lb = edges.get(*b).map_or(0.0, |e| e.lo(by_y));
        la.total_cmp(&lb)
    });
    let base_bytes = held_bytes
        .saturating_add((edges.capacity() as u64).saturating_mul(size_of::<MaskEdge>() as u64))
        .saturating_add((order.capacity() as u64).saturating_mul(size_of::<usize>() as u64));
    let (mut perp_min, mut perp_max) = (f64::INFINITY, f64::NEG_INFINITY);
    for e in &edges {
        perp_min = perp_min.min(e.perp_lo(by_y));
        perp_max = perp_max.max(e.perp_hi(by_y));
    }
    let perp_span = perp_max - perp_min;
    let bucket_of = |v: f64| -> usize {
        if !perp_span.is_finite() || perp_span <= 0.0 {
            return 0;
        }
        let frac = ((v - perp_min) / perp_span).clamp(0.0, 1.0);
        ((frac * (SweepBuckets::COUNT as f64)).floor() as usize).min(SweepBuckets::COUNT - 1)
    };
    let mut active_subj = SweepBuckets::new();
    let mut active_mask = SweepBuckets::new();
    let mut crossings = 0u64;
    for &ei in &order {
        let Some(&e) = edges.get(ei) else { continue };
        let b0 = bucket_of(e.perp_lo(by_y));
        let b1 = bucket_of(e.perp_hi(by_y));
        if e.group == 0 {
            active_mask.count_against(&e, by_y, b0, b1, &edges, false, &mut crossings, max_crossings, &mut pace, name, cap, what)?;
            active_subj.insert(ei, b0, b1, base_bytes.saturating_add(active_mask.bytes), budget, name, cap, what)?;
        } else {
            active_subj.count_against(&e, by_y, b0, b1, &edges, false, &mut crossings, max_crossings, &mut pace, name, cap, what)?;
            active_mask.insert(ei, b0, b1, base_bytes.saturating_add(active_subj.bytes), budget, name, cap, what)?;
        }
    }
    Ok(())
}

fn check_cross_poly_complexity(
    subject: &[geo::Polygon<f64>],
    mask: &[geo::Polygon<f64>],
    held_bytes: u64,
    budget: u64,
    name: &str,
    cap: usize,
) -> Result<(), String> {
    let room = budget.saturating_sub(held_bytes);
    let max_crossings = room / MASK_CROSSING_BYTES;
    let count_edges = |polys: &[geo::Polygon<f64>]| -> usize {
        polys
            .iter()
            .flat_map(|p| std::iter::once(p.exterior()).chain(p.interiors()))
            .map(|r| r.0.len().saturating_sub(1))
            .fold(0usize, usize::saturating_add)
    };
    let subj_count = count_edges(subject);
    let mask_count = count_edges(mask);
    if (subj_count as u64).saturating_mul(mask_count as u64) <= max_crossings {
        return Ok(());
    }
    let total = subj_count.saturating_add(mask_count);
    let sweep_mem = (total as u64).saturating_mul((size_of::<MaskEdge>() + size_of::<usize>() + size_of::<f64>()) as u64);
    if held_bytes.saturating_add(sweep_mem) > budget {
        return Err(too_much(name, cap, "clipped polygon intersections"));
    }
    let mut edges = Vec::with_capacity(total);
    let mut pace = crate::control::Pace::default();
    let mut ring_id = 0usize;
    append_poly_edges(subject, 0, &mut ring_id, &mut edges, &mut pace)?;
    let s_actual = edges.len();
    append_poly_edges(mask, 1, &mut ring_id, &mut edges, &mut pace)?;
    let m_actual = edges.len().saturating_sub(s_actual);
    check_cross_edges_complexity(edges, s_actual, m_actual, held_bytes, budget, name, cap, "clipped polygon intersections")
}

fn check_cross_line_complexity(
    lines: &[geo::LineString<f64>],
    mask: &[geo::Polygon<f64>],
    held_bytes: u64,
    budget: u64,
    name: &str,
    cap: usize,
) -> Result<(), String> {
    let room = budget.saturating_sub(held_bytes);
    let max_crossings = room / MASK_CROSSING_BYTES;
    let subj_count: usize = lines.iter().map(|l| l.0.len().saturating_sub(1)).fold(0usize, usize::saturating_add);
    let mask_count: usize = mask
        .iter()
        .flat_map(|p| std::iter::once(p.exterior()).chain(p.interiors()))
        .map(|r| r.0.len().saturating_sub(1))
        .fold(0usize, usize::saturating_add);
    if (subj_count as u64).saturating_mul(mask_count as u64) <= max_crossings {
        return Ok(());
    }
    let total = subj_count.saturating_add(mask_count);
    let sweep_mem = (total as u64).saturating_mul((size_of::<MaskEdge>() + size_of::<usize>() + size_of::<f64>()) as u64);
    if held_bytes.saturating_add(sweep_mem) > budget {
        return Err(too_much(name, cap, "clipped line intersections"));
    }
    let mut edges = Vec::with_capacity(total);
    let mut pace = crate::control::Pace::default();
    let mut ring_id = 0usize;
    append_line_edges(lines, 0, &mut ring_id, &mut edges, &mut pace)?;
    let s_actual = edges.len();
    append_poly_edges(mask, 1, &mut ring_id, &mut edges, &mut pace)?;
    let m_actual = edges.len().saturating_sub(s_actual);
    check_cross_edges_complexity(edges, s_actual, m_actual, held_bytes, budget, name, cap, "clipped line intersections")
}

/// Validates, reprojects and unions the optional `mask` polygon layer into the raster's CRS.
///
/// The single `union_all_fine` call runs without a Cancel check inside it; Cancel is checked
/// between mask features, during complexity bounding and before the union.
fn prepare_mask<'a>(
    inp: &'a dyn Inputs,
    p: &Json,
    r: &Raster,
    budget: u64,
    name: &str,
    cap: usize,
) -> Result<Option<(PreparedMask<'a>, MaskReport)>, String> {
    if mask_name(p)?.is_none() {
        return Ok(None);
    }
    let mask_ds = input(inp, p, "mask")?;
    if mask_ds.geometry_type != GeometryType::Polygon {
        return Err(format!("Mask layer '{}' is {} data; Contour needs polygon geometries", mask_ds.name, mask_ds.geometry_type.label()));
    }
    let mask_rows = each_once(rows(inp, p, "mask", mask_ds));
    if mask_rows.is_empty() {
        return Err(format!("Mask layer '{}' has no features to clip contours to", mask_ds.name));
    }
    let mut input_coords = 0u64;
    let mut pace = crate::control::Pace::default();
    for &row in &mask_rows {
        if pace.stop(16) {
            return Err(crate::control::Cancelled.into());
        }
        if let Some(g) = mask_ds.features.geometry(row) {
            input_coords = input_coords.saturating_add(g.coord_count() as u64);
        }
    }
    // Projected copy plus unioned copy: charge both before allocating.
    let est_mask_bytes = input_coords.saturating_mul((size_of::<Coord>() * 2) as u64);
    if est_mask_bytes > budget {
        return Err(too_much(name, cap, "mask vertices"));
    }
    let mask_crs = if inp.work_crs() != Crs::LonLat { inp.work_crs() } else { mask_ds.coord_crs() };
    let to_grid = ToGrid::new(mask_crs, r.crs)?;
    let geo_span = crate::rasterops::geographic_longitude_span(to_grid.geographic_longitude_turn(), &r.transform, (r.width, r.height));
    let mut projected_polys: Vec<geo::Polygon<f64>> = Vec::new();
    let mut first_copies: Vec<(usize, f64, f64)> = Vec::new();
    let mut single_copy_coords = 0u64;
    let mut any_multi_shift = false;
    let mut projected_coords = 0u64;
    let mut report = MaskReport::default();
    for &row in &mask_rows {
        crate::control::check()?;
        match mask_ds.features.geometry(row).as_deref() {
            Some(Geometry::Polygon(polys)) if !polys.is_empty() => match crate::rasterops::validated_polygon_parts(polys) {
                Ok(parts) => {
                    for rings in parts {
                        if rings.is_empty() {
                            report.failed_parts += 1;
                            continue;
                        }
                        let Some(world_rings) = rings.iter().map(|ring| project_ring_to_world(ring, &to_grid)).collect::<Option<Vec<_>>>()
                        else {
                            report.failed_parts += 1;
                            continue;
                        };
                        let shifts = crate::rasterops::geographic_longitude_shifts(geo_span, &world_rings);
                        let part_coords: u64 = world_rings.iter().map(|r| r.len() as u64).sum();
                        let added_coords = part_coords.saturating_mul(shifts.len() as u64);
                        projected_coords = projected_coords.saturating_add(added_coords);
                        if projected_coords.saturating_mul((size_of::<Coord>() * 2) as u64) > budget {
                            return Err(too_much(name, cap, "mask vertices"));
                        }
                        let first_shift = shifts.first().copied().unwrap_or((0.0, 0.0));
                        let mut shifted_polys = Vec::with_capacity(shifts.len());
                        let mut ok = true;
                        for (shift_x, shift_y) in shifts {
                            let Some((ext_world, hole_worlds)) = world_rings.split_first() else {
                                ok = false;
                                break;
                            };
                            let Some(ext) = shifted_line_string(ext_world, shift_x, shift_y) else {
                                ok = false;
                                break;
                            };
                            let mut holes = Vec::with_capacity(hole_worlds.len());
                            for hole in hole_worlds {
                                match shifted_line_string(hole, shift_x, shift_y) {
                                    Some(h) => holes.push(h),
                                    None => {
                                        ok = false;
                                        break;
                                    }
                                }
                            }
                            if !ok {
                                break;
                            }
                            shifted_polys.push(geo::Polygon::new(ext, holes));
                        }
                        if ok {
                            let part_area = shifted_polys.first().map_or(0.0, geo::Area::unsigned_area);
                            if !part_area.is_finite() || part_area <= 0.0 {
                                report.zero_area_parts += 1;
                            } else {
                                if shifted_polys.len() > 1 {
                                    any_multi_shift = true;
                                }
                                single_copy_coords = single_copy_coords.saturating_add(part_coords);
                                first_copies.push((projected_polys.len(), first_shift.0, first_shift.1));
                                projected_polys.extend(shifted_polys);
                            }
                        } else {
                            report.failed_parts += 1;
                        }
                    }
                }
                Err(_) => {
                    if crate::rasterops::has_a_ring(polys) {
                        report.invalid_features += 1;
                    } else {
                        report.empty_features += 1;
                    }
                }
            },
            _ => report.empty_features += 1,
        }
    }
    if projected_polys.is_empty() {
        if report.zero_area_parts > 0 && report.failed_parts == 0 && report.invalid_features == 0 && report.empty_features == 0 {
            return Err(format!("Mask layer '{}' covers no area in {}", mask_ds.name, r.crs.label()));
        }
        if report.failed_parts > 0 && report.invalid_features == 0 && report.empty_features == 0 && report.zero_area_parts == 0 {
            return Err(format!("Mask layer '{}' has no polygon that can be projected into {}", mask_ds.name, r.crs.label()));
        }
        return Err(format!("Mask layer '{}' has no valid polygon to clip contours to", mask_ds.name));
    }
    let est_mask_bytes = projected_coords.saturating_mul((size_of::<Coord>() * 2) as u64).max(est_mask_bytes);
    let single_copy_area = if any_multi_shift {
        // Charge the unshifted single-copy clone + union against the mask budget before cloning,
        // and shift every part back to the unshifted CRS frame so overlapping features keep their
        // overlaps when measuring total mask area.
        let single_bytes = single_copy_coords.saturating_mul((size_of::<Coord>() * 2) as u64);
        let held_with_single = est_mask_bytes.saturating_add(single_bytes);
        if held_with_single > budget {
            return Err(too_much(name, cap, "mask vertices"));
        }
        let unshift_ring = |ring: &geo::LineString<f64>, sx: f64, sy: f64| {
            geo::LineString::new(ring.0.iter().map(|c| geo::Coord { x: c.x - sx, y: c.y - sy }).collect())
        };
        let single_polys: Vec<geo::Polygon<f64>> = first_copies
            .iter()
            .filter_map(|&(i, sx, sy)| {
                let p = projected_polys.get(i)?;
                let ext = unshift_ring(p.exterior(), sx, sy);
                let holes = p.interiors().iter().map(|h| unshift_ring(h, sx, sy)).collect();
                Some(geo::Polygon::new(ext, holes))
            })
            .collect();
        let single_polys = dedup_projected_polys(single_polys)?;
        check_mask_union_complexity(&single_polys, held_with_single, budget, name, cap)?;
        crate::control::check()?;
        let single_union = rustgis_data::overlay::union_all_fine(&single_polys);
        Some(geo::Area::unsigned_area(&single_union))
    } else {
        None
    };
    let projected_polys = dedup_projected_polys(projected_polys)?;
    check_mask_union_complexity(&projected_polys, est_mask_bytes, budget, name, cap)?;
    crate::control::check()?;
    let poly = rustgis_data::overlay::union_all_fine(&projected_polys);
    drop(projected_polys);
    let area = single_copy_area.unwrap_or_else(|| geo::Area::unsigned_area(&poly));
    if poly.0.is_empty() || !area.is_finite() || area <= 0.0 {
        return Err(format!("Mask layer '{}' covers no area in {}", mask_ds.name, r.crs.label()));
    }
    let bytes = kept_union_bytes(&[], &poly) as u64;
    if bytes > budget {
        return Err(too_much(name, cap, "mask vertices"));
    }
    let mut extent = Extent::EMPTY;
    for p in &poly.0 {
        for c in &p.exterior().0 {
            extent.expand(Coord::new(c.x, c.y));
        }
    }
    let margin = extent.width().max(extent.height()) / f64::from(1_u32 << 27) + 1e-9;
    let extent = extent.padded(0.0, margin);
    Ok(Some((PreparedMask { name: &mask_ds.name, poly, extent, area, bytes }, report)))
}

/// Checks how much of `m` lies inside the raster's squares that have four valid values, enforcing
/// `budget` over any border tracing and returning a [`LossCode::DroppedMaskCoverage`] notice when
/// the uncovered portion exceeds rounding tolerance.
///
/// When the raster has no unusable (no-data) squares, the valued area is the exact axis-aligned
/// rectangle between the first and last cell centres, so a mask inside that rectangle needs no
/// border trace or overlay at all. Otherwise, border tracing and filtered valued polygons are
/// charged against `budget` before allocating; the single `intersection_fine` call runs without a
/// Cancel check inside it (Cancel is checked immediately before it).
#[expect(clippy::too_many_arguments, reason = "keeps mask coverage check and budget enforcement together")]
fn check_mask_coverage(
    surface: &Surface<'_>,
    first: Coord,
    last: Coord,
    marched: &Marched,
    m: &PreparedMask<'_>,
    kind: Kind,
    band: usize,
    name: &str,
    cap: usize,
    budget: u64,
) -> Result<Option<LossMessage>, String> {
    let r = surface.r;
    let covered_area = if marched.unusable == 0 {
        let (x0, x1) = (first.x.min(last.x), first.x.max(last.x));
        let (y0, y1) = (first.y.min(last.y), first.y.max(last.y));
        let rect_ext = Extent { min_x: x0, min_y: y0, max_x: x1, max_y: y1 };
        if !m.extent.intersects(&rect_ext) {
            return Err(format!(
                "Mask '{}' does not cover any of the squares of '{name}' that have four values: move the mask over the raster or choose another mask",
                m.name
            ));
        }
        if m.extent.min_x >= x0 && m.extent.max_x <= x1 && m.extent.min_y >= y0 && m.extent.max_y <= y1 {
            m.area
        } else {
            let rect_geo = geo::MultiPolygon::new(vec![geo::Polygon::new(
                geo::LineString::new(vec![
                    geo::Coord { x: x0, y: y0 },
                    geo::Coord { x: x1, y: y0 },
                    geo::Coord { x: x1, y: y1 },
                    geo::Coord { x: x0, y: y1 },
                    geo::Coord { x: x0, y: y0 },
                ]),
                Vec::new(),
            )]);
            crate::control::check()?;
            let covered_geo = rustgis_data::overlay::intersection_fine(&rect_geo, &m.poly);
            let area = geo::Area::unsigned_area(&covered_geo);
            if covered_geo.0.is_empty() || !area.is_finite() || area <= 0.0 {
                return Err(format!(
                    "Mask '{}' does not cover any of the squares of '{name}' that have four values: move the mask over the raster or choose another mask",
                    m.name
                ));
            }
            area
        }
    } else {
        let held_bytes = (marched.held_slots() as u64).saturating_mul(size_of::<Border>() as u64).saturating_add(m.bytes);
        let piece_work = (marched.borders.len() as u64).saturating_mul(POLYGON_RECORD_BYTES);
        if held_bytes.saturating_add(piece_work) > budget {
            return Err(too_much(name, cap, "segments, border sides and mask coverage"));
        }
        let mut all_borders = Vec::with_capacity(marched.borders.len());
        let mut pace = crate::control::Pace::default();
        for side in &marched.borders {
            if pace.stop(16) {
                return Err(crate::control::Cancelled.into());
            }
            all_borders.push(Piece { from: cell_key(side.from), to: cell_key(side.to) });
        }
        cancel_pairs(&mut all_borders)?;
        let valued = band_polygons(surface, &all_borders, &[])?;
        drop(all_borders);
        if valued.polygons.is_empty() {
            return Err(format!("band {} of '{name}' has no square of four values to contour", band + 1));
        }
        if held_bytes.saturating_add(poly_feature_bytes(&valued.polygons)) > budget {
            return Err(too_much(name, cap, "segments, border sides and mask coverage"));
        }
        let valued_geo = polys_meeting_extent_to_geo(&valued.polygons, &m.extent);
        drop(valued);
        if valued_geo.0.is_empty() {
            return Err(format!(
                "Mask '{}' does not cover any of the squares of '{name}' that have four values: move the mask over the raster or choose another mask",
                m.name
            ));
        }
        let valued_ext = geo_polys_extent(&valued_geo);
        let near_mask = mask_parts_meeting(m, &valued_ext);
        if near_mask.0.is_empty() {
            return Err(format!(
                "Mask '{}' does not cover any of the squares of '{name}' that have four values: move the mask over the raster or choose another mask",
                m.name
            ));
        }
        let valued_bytes = kept_union_bytes(&[], &valued_geo) as u64;
        let overlay_held = held_bytes.saturating_add(valued_bytes.saturating_mul(2));
        if overlay_held > budget {
            return Err(too_much(name, cap, "segments, border sides and mask coverage"));
        }
        check_cross_poly_complexity(&valued_geo.0, &near_mask.0, overlay_held, budget, name, cap)?;
        crate::control::check()?;
        let covered_geo = rustgis_data::overlay::intersection_fine(&valued_geo, &near_mask);
        let area = geo::Area::unsigned_area(&covered_geo);
        if covered_geo.0.is_empty() || !area.is_finite() || area <= 0.0 {
            return Err(format!(
                "Mask '{}' does not cover any of the squares of '{name}' that have four values: move the mask over the raster or choose another mask",
                m.name
            ));
        }
        area
    };
    let uncovered_area = (m.area - covered_area).max(0.0);
    let cell_area = (r.transform.pixel_width * r.transform.pixel_height).abs();
    let coverage_tol = if cell_area.is_finite() { (cell_area * 0.01).max(m.area * 1e-9) } else { m.area * 1e-9 };
    if uncovered_area > coverage_tol {
        let pct = (uncovered_area / m.area) * 100.0;
        let what = match kind {
            Kind::Lines => "lines",
            Kind::Polygons => "bands",
            Kind::Shells => "shells",
        };
        return Ok(Some(LossMessage {
            code: LossCode::DroppedMaskCoverage,
            text: format!(
                "Contour: {} of mask '{}' ({} of {} {} in {}) lies past the squares of '{name}' that have four values (outside the raster's edge or on no-data); the {what} stop short of the mask's boundary there",
                format_pct(pct),
                m.name,
                format_area(uncovered_area),
                format_area(m.area),
                crs_area_unit(r.crs),
                r.crs.label()
            ),
        }));
    }
    Ok(None)
}

/// Summary counts from writing contour shells.
#[derive(Debug)]
struct ShellStats {
    shells: usize,
    parts: usize,
    flat: usize,
    broken: usize,
    clip_dropped: usize,
}

/// Builds and writes contour shells (everything at or above each level up to `highest`), enforcing
/// `cap` (in [`POLYGON_RECORD_BYTES`] records) over marched storage, active shell pieces and
/// written polygon features.
#[expect(clippy::too_many_arguments, reason = "keeps shell tracing, clipping and budget enforcement together")]
fn write_shells(
    surface: &Surface<'_>,
    levels: &[f64],
    highest: f64,
    marched: &Marched,
    mask: Option<&PreparedMask<'_>>,
    cap: usize,
    name: &str,
    out: &mut Dataset,
) -> Result<ShellStats, String> {
    let budget = (cap as u64).saturating_mul(POLYGON_RECORD_BYTES);
    let held_bytes = (marched.held_slots() as u64).saturating_mul(size_of::<Border>() as u64).saturating_add(mask.map_or(0, |m| m.bytes));
    let mut written_bytes = 0u64;
    let mut active: Vec<usize> = marched
        .borders
        .iter()
        .enumerate()
        .filter_map(|(i, side)| (surface.z(side.from).is_some() && surface.z(side.to).is_some()).then_some(i))
        .collect();
    let count = levels.len();
    let mut stats = ShellStats { shells: 0, parts: 0, flat: 0, broken: 0, clip_dropped: 0 };
    let mut pace = crate::control::Pace::default();
    crate::control::begin(count);
    for (low, &level) in levels.iter().enumerate() {
        crate::control::check()?;
        crate::control::reached(low);
        let mut stopped = false;
        active.retain(|&idx| {
            if stopped || pace.stop(8) {
                stopped = true;
                return true;
            }
            marched
                .borders
                .get(idx)
                .and_then(|side| surface.z(side.from).zip(surface.z(side.to)))
                .is_some_and(|(a, b_val)| a >= level || b_val >= level)
        });
        if stopped {
            return Err(crate::control::Cancelled.into());
        }
        let segs = marched.segs.get(low).map_or(&[][..], Vec::as_slice);
        let needed = active.len().saturating_add(segs.len());
        let piece_work = (needed as u64).saturating_mul(POLYGON_RECORD_BYTES);
        if held_bytes.saturating_add(written_bytes).saturating_add(piece_work) > budget {
            return Err(too_much(name, cap, "segments, border sides, shell pieces and written polygons"));
        }
        let mut pieces = Vec::with_capacity(needed);
        for &idx in &active {
            if pace.stop(16) {
                return Err(crate::control::Cancelled.into());
            }
            let Some(side) = marched.borders.get(idx) else { continue };
            let (Some(a), Some(b_val)) = (surface.z(side.from), surface.z(side.to)) else { continue };
            let (from, to) = (cell_key(side.from), cell_key(side.to));
            let piece = match (a >= level, b_val >= level) {
                (true, true) => Some(Piece { from, to }),
                (true, false) => Some(Piece { from, to: surface.vertex(side.edge, low, levels) }),
                (false, true) => Some(Piece { from: surface.vertex(side.edge, low, levels), to }),
                (false, false) => None,
            };
            if let Some(piece) = piece {
                pieces.push(piece);
            }
        }
        pieces.extend(segs.iter().map(|(a, z)| Piece { from: surface.vertex(*a, low, levels), to: surface.vertex(*z, low, levels) }));
        cancel_pairs(&mut pieces)?;
        let band = band_polygons(surface, &pieces, levels)?;
        stats.flat += band.flat;
        stats.broken += band.broken;
        if band.polygons.is_empty() {
            continue;
        }
        let (polygons, clip_dropped) = match mask {
            Some(m) => clip_polys_to_mask(&band.polygons, m, held_bytes.saturating_add(written_bytes), budget, name, cap)?,
            None => (band.polygons, 0),
        };
        stats.clip_dropped += clip_dropped;
        if polygons.is_empty() {
            continue;
        }
        written_bytes = written_bytes.saturating_add(poly_feature_bytes(&polygons));
        if held_bytes.saturating_add(written_bytes) > budget {
            return Err(too_much(name, cap, "segments, border sides and written polygons"));
        }
        stats.shells += 1;
        stats.parts += polygons.len();
        out.push_next(Some(Geometry::Polygon(polygons)), vec![Value::Float(level), Value::Float(highest)]);
    }
    crate::control::finish();
    Ok(stats)
}

pub(super) fn run(inp: &dyn Inputs, p: &Json) -> Result<ToolResult, String> {
    let name = s(p, "input");
    let r = inp.raster(name).ok_or_else(|| format!("no raster layer named '{name}': choose the raster to contour"))?.raster;
    r.require_coordinates_coded()?;
    if !r.transform.is_valid() {
        return Err(format!("'{name}' has no usable placement on the ground"));
    }
    let plan = plan(p, r.band_count())?;
    let (w, h) = (r.width as usize, r.height as usize);
    if w < 2 || h < 2 {
        return Err(format!("'{name}' is {w} × {h} cells: contours need at least 2 × 2 cells, whose centres make a square"));
    }
    // Cells are placed in a line, so the first and last centres are the furthest places there are.
    let (first, last) = (r.transform.to_world(0.5, 0.5), r.transform.to_world(w as f64 - 0.5, h as f64 - 0.5));
    if ![first.x, first.y, last.x, last.y].iter().all(|v| v.is_finite()) {
        return Err(format!(
            "'{name}' has cells too large or too far out for coordinates: the centre of its last cell is not a finite number (its origin and pixel size multiplied by {w} × {h} cells are too big)"
        ));
    }
    let data = r.bands.get(plan.band).map(|b| b.data.as_slice()).filter(|d| d.len() == w * h).ok_or("the band holds no values")?;
    let has_mask = mask_name(p)?.is_some();
    let need_borders = plan.kind != Kind::Lines || has_mask;
    // Planned once, so the memory the mask and march take doesn't shrink the limit of later steps.
    let cap_kind = if need_borders { Kind::Polygons } else { Kind::Lines };
    let cap = record_limit(cap_kind);
    let record_bytes = if need_borders { POLYGON_RECORD_BYTES } else { LINE_RECORD_BYTES };
    let budget = (cap as u64).saturating_mul(record_bytes);
    let (mask, mask_report) = match prepare_mask(inp, p, r, budget, name, cap)? {
        Some((m, rep)) => (Some(m), rep),
        None => (None, MaskReport::default()),
    };
    let mask_records = usize::try_from(mask.as_ref().map_or(0, |m| m.bytes.div_ceil(record_bytes))).unwrap_or(usize::MAX);
    let surface = Surface { r, data, w, h, z_factor: plan.z_factor };
    let Some((lowest, highest, _)) = range(&surface)? else {
        return Err(format!("band {} of '{name}' has no values to contour", plan.band + 1));
    };
    let (levels, outside) = levels_within(&plan.spacing, lowest, highest)?;
    if levels.is_empty() && plan.kind != Kind::Polygons {
        return Err(format!(
            "no level falls between the lowest value, {lowest}, and the highest, {highest}, of band {} of '{name}' (values times zFactor {}): use a smaller interval or other levels",
            plan.band + 1,
            plan.z_factor
        ));
    }
    let marched = march_within(&surface, &levels, need_borders, name, cap.saturating_sub(mask_records))?;
    if plan.kind == Kind::Lines {
        lines_within_budget(&marched.segs, cap, record_bytes, mask.as_ref().map_or(0, |m| m.bytes), name)?;
    }
    let (mut messages, mut losses) = (Vec::new(), Vec::new());
    if let Some(m) = &mask {
        if mask_report.empty_features > 0 {
            losses.push(LossMessage {
                code: LossCode::DroppedFeature,
                text: format!(
                    "Contour: {} feature(s) of mask '{}' had no polygon with an area and were left out",
                    mask_report.empty_features, m.name
                ),
            });
        }
        if mask_report.invalid_features > 0 {
            losses.push(LossMessage {
                code: LossCode::DroppedFeature,
                text: format!(
                    "Contour: {} feature(s) of mask '{}' had invalid polygon geometry and were left out",
                    mask_report.invalid_features, m.name
                ),
            });
        }
        if mask_report.failed_parts > 0 {
            losses.push(LossMessage {
                code: LossCode::DroppedGeometry,
                text: format!(
                    "Contour: {} polygon part(s) of mask '{}' could not be projected into {} and were left out",
                    mask_report.failed_parts,
                    m.name,
                    r.crs.label()
                ),
            });
        }
        if mask_report.zero_area_parts > 0 {
            losses.push(LossMessage {
                code: LossCode::DroppedGeometry,
                text: format!(
                    "Contour: {} polygon part(s) of mask '{}' had no area in {} and were left out",
                    mask_report.zero_area_parts,
                    m.name,
                    r.crs.label()
                ),
            });
        }
    }
    if let Some(m) = &mask
        && let Some(loss) = check_mask_coverage(&surface, first, last, &marched, m, plan.kind, plan.band, name, cap, budget)?
    {
        losses.push(loss);
    }
    let how = match &plan.spacing {
        Spacing::Every { interval, base } => format!("every {interval} from {base}"),
        Spacing::List(_) => "at the levels given".to_string(),
    };
    let from_to = match (levels.first(), levels.last()) {
        (Some(a), Some(b)) => format!(", from {a} to {b}"),
        _ => String::new(),
    };
    let clipped_to = mask.as_ref().map_or_else(String::new, |m| format!(", clipped to '{}'", m.name));
    let mut out;
    match plan.kind {
        Kind::Lines => {
            out =
                Dataset::new(out_name(p, format!("{name}_Contours")), GeometryType::Polyline, vec![Field::new("ELEV", FieldType::Double)]);
            // The higher side is on the left of a line as the grid is drawn north up: on a raster
            // placed the other way round on one axis (rows going up, say) the line is turned back.
            // By the signs, not the product, which a tiny pixel size rounds to zero.
            let mirrored = (r.transform.pixel_width < 0.0) == (r.transform.pixel_height < 0.0);
            let (count, left_out) =
                write_lines_with_mask(&surface, &levels, marched.segs, mirrored, mask.as_ref(), cap, record_bytes, name, &mut out)?;
            if count == 0 {
                return Err(match &mask {
                    Some(m) => format!("the levels cut no line through the part of '{name}' inside mask '{}'", m.name),
                    None => format!("the levels cut no line through the squares of '{name}' that have four values"),
                });
            }
            messages.push(format!(
                "Contour: {count} line(s) at {} level(s) {how}{from_to}, from band {} of '{name}' (values times {}){clipped_to}",
                levels.len(),
                plan.band + 1,
                plan.z_factor
            ));
            if left_out > 0 {
                losses.push(LossMessage {
                    code: LossCode::DroppedFeature,
                    text: format!(
                        "Contour: {left_out} line(s) that shrank to a point, at a cell exactly at a level, or had an end that could not be placed, were not written"
                    ),
                });
            }
        }
        Kind::Polygons => {
            out = Dataset::new(
                out_name(p, format!("{name}_ContourPolygons")),
                GeometryType::Polygon,
                vec![Field::new("ELEV_MIN", FieldType::Double), Field::new("ELEV_MAX", FieldType::Double)],
            );
            // What the march holds (segments and border sides, including spare Vec capacity) and
            // the pieces of the borders share one limit: the pieces are charged as the records are.
            let held = marched.held_slots();
            let room = cap.saturating_sub(held).saturating_sub(mask_records);
            let by_band = border_pieces(&surface, &marched.borders, &levels, room, cap, name)?;
            let held_bytes = (held as u64).saturating_mul(size_of::<Border>() as u64).saturating_add(mask.as_ref().map_or(0, |m| m.bytes));
            let mut written_bytes = 0u64;
            let (mut bands, mut parts, mut flat, mut broken, mut clip_dropped_total) = (0usize, 0usize, 0usize, 0usize, 0usize);
            let (mut first_written, mut top_written) = (false, false);
            let count = by_band.len();
            crate::control::begin(count);
            for (b, mut pieces) in by_band.into_iter().enumerate() {
                crate::control::check()?;
                crate::control::reached(b);
                let below = b.checked_sub(1).and_then(|low| marched.segs.get(low).map(|segs| (low, segs)));
                let above = marched.segs.get(b);
                // The room for them at once, not by doubling: the band's list is counted as it is.
                pieces.reserve_exact(below.map_or(0, |(_, segs)| segs.len()) + above.map_or(0, Vec::len));
                if let Some((low, segs)) = below {
                    pieces.extend(
                        segs.iter().map(|(a, z)| Piece { from: surface.vertex(*a, low, &levels), to: surface.vertex(*z, low, &levels) }),
                    );
                }
                if let Some(high) = above {
                    pieces.extend(
                        high.iter().map(|(a, z)| Piece { from: surface.vertex(*z, b, &levels), to: surface.vertex(*a, b, &levels) }),
                    );
                }
                cancel_pairs(&mut pieces)?;
                let band = band_polygons(&surface, &pieces, &levels)?;
                (flat, broken) = (flat + band.flat, broken + band.broken);
                if band.polygons.is_empty() {
                    continue;
                }
                let (polygons, clip_dropped) = match &mask {
                    Some(m) => clip_polys_to_mask(&band.polygons, m, held_bytes.saturating_add(written_bytes), budget, name, cap)?,
                    None => (band.polygons, 0),
                };
                clip_dropped_total += clip_dropped;
                if polygons.is_empty() {
                    continue;
                }
                written_bytes = written_bytes.saturating_add(poly_feature_bytes(&polygons));
                if held_bytes.saturating_add(written_bytes) > budget {
                    return Err(too_much(name, cap, "segments, border sides and written polygons"));
                }
                let min = if b == 0 { lowest } else { levels.get(b - 1).copied().unwrap_or(lowest) };
                let max = levels.get(b).copied().unwrap_or(highest);
                bands += 1;
                (first_written, top_written) = (first_written || b == 0, top_written || b + 1 == count);
                parts += polygons.len();
                out.push_next(Some(Geometry::Polygon(polygons)), vec![Value::Float(min), Value::Float(max)]);
            }
            crate::control::finish();
            if bands == 0 {
                if flat > 0 || broken > 0 || clip_dropped_total > 0 {
                    return Err(format!(
                        "band {} of '{name}' made no polygon: its {} ring(s) had no area, collapsed at the raster's precision, could not be placed or could not be kept after clipping",
                        plan.band + 1,
                        flat + broken + clip_dropped_total
                    ));
                }
                return Err(format!("band {} of '{name}' has no square of four values to make a polygon of", plan.band + 1));
            }
            // The rules for the first and last bands only where those bands were written.
            let last = if top_written {
                format!(", except the last, which includes its ELEV_MAX, the highest value, {highest}")
            } else {
                String::new()
            };
            let first = if first_written { format!(" (the first band starts at the lowest value, {lowest})") } else { String::new() };
            messages.push(format!(
                "Contour: {bands} band(s) of {parts} polygon(s) at {} level(s) {how}{from_to}, from band {} of '{name}' (values times {}){clipped_to}: each band holds the values from ELEV_MIN up to, not including, ELEV_MAX{last}{first}",
                levels.len(),
                plan.band + 1,
                plan.z_factor
            ));
            messages.push(
                "The bands cover the squares between the centres of the cells that have a value: the area from the first cell centre to the last, half a cell inside the raster's edge, and around the cells with no value".into(),
            );
            losses.extend(ring_losses(flat, broken));
            if clip_dropped_total > 0
                && let Some(m) = &mask
            {
                losses.push(LossMessage {
                    code: LossCode::DroppedGeometry,
                    text: format!(
                        "Contour: {clip_dropped_total} ring(s) of the bands could not be kept after clipping to mask '{}' and were left out",
                        m.name
                    ),
                });
            }
        }
        Kind::Shells => {
            out = Dataset::new(
                out_name(p, format!("{name}_ContourShells")),
                GeometryType::Polygon,
                vec![Field::new("ELEV_MIN", FieldType::Double), Field::new("ELEV_MAX", FieldType::Double)],
            );
            let stats = write_shells(&surface, &levels, highest, &marched, mask.as_ref(), cap, name, &mut out)?;
            if stats.shells == 0 {
                if stats.flat > 0 || stats.broken > 0 || stats.clip_dropped > 0 {
                    return Err(format!(
                        "band {} of '{name}' made no shell: its {} ring(s) had no area, collapsed at the raster's precision, could not be placed or could not be kept after clipping",
                        plan.band + 1,
                        stats.flat + stats.broken + stats.clip_dropped
                    ));
                }
                return Err(match &mask {
                    Some(m) => format!("the levels cover no area in the part of '{name}' inside mask '{}'", m.name),
                    None => format!("band {} of '{name}' has no area at or above the levels given to make a shell of", plan.band + 1),
                });
            }
            messages.push(format!(
                "Contour: {} shell(s) of {} polygon(s) at {} level(s) {how}{from_to}, from band {} of '{name}' (values times {}){clipped_to}: each shell holds the values at or above ELEV_MIN up to ELEV_MAX, the highest value, {highest}",
                stats.shells,
                stats.parts,
                levels.len(),
                plan.band + 1,
                plan.z_factor
            ));
            messages.push(
                "The shells cover the squares between the centres of the cells that have a value: the area from the first cell centre to the last, half a cell inside the raster's edge, and around the cells with no value".into(),
            );
            losses.extend(ring_losses_for(stats.flat, stats.broken, "shells"));
            if stats.clip_dropped > 0
                && let Some(m) = &mask
            {
                losses.push(LossMessage {
                    code: LossCode::DroppedGeometry,
                    text: format!(
                        "Contour: {} ring(s) of the shells could not be kept after clipping to mask '{}' and were left out",
                        stats.clip_dropped, m.name
                    ),
                });
            }
        }
    }
    if marched.unusable > 0 {
        messages.push(format!(
            "{} of the {} squares of four neighbouring cell centres have a cell with no value: no contour passes through them",
            marched.unusable, marched.squares
        ));
    }
    if outside > 0 {
        messages.push(format!(
            "{outside} of the levels given lie outside the values of band {} ({lowest} to {highest}), or at its lowest value, and make nothing",
            plan.band + 1
        ));
    }
    if let Some((fw, fh)) = r.overview {
        losses.push(LossMessage {
            code: LossCode::ApproximatedOverview,
            text: format!(
                "Contour: '{name}' is held as an overview of its file ({w} × {h} of its {fw} × {fh} cells): the contours follow those cells, not the file's"
            ),
        });
    }
    if r.crs != Crs::LonLat {
        out.held_in = r.crs;
        out.crs = Some(r.crs);
    }
    Ok(ToolResult { findings: None, output: Output::Layer(out), messages, losses })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::raster::{ColorHint, GeoTransform};

    fn lines_within(segs: &[Vec<(u64, u64)>], cap: usize, name: &str) -> Result<(), String> {
        lines_within_budget(segs, cap, LINE_RECORD_BYTES, 0, name)
    }

    fn write_lines(
        s: &Surface<'_>,
        levels: &[f64],
        segs_by_level: Vec<Vec<(u64, u64)>>,
        mirrored: bool,
        cap: usize,
        name: &str,
        out: &mut Dataset,
    ) -> Result<(usize, usize), String> {
        write_lines_with_mask(s, levels, segs_by_level, mirrored, None, cap, LINE_RECORD_BYTES, name, out)
    }

    struct One<'a>(&'a Raster);

    impl Inputs for One<'_> {
        fn dataset(&self, _: &str) -> Option<&Dataset> {
            None
        }
        fn selection(&self, _: &str) -> &[usize] {
            &[]
        }
        fn raster(&self, layer: &str) -> Option<crate::RasterInput<'_>> {
            (layer == "dem").then_some(crate::RasterInput { raster: self.0, path: None, embedded: None, header_only: false })
        }
    }

    const NODATA: f32 = -9999.0;

    /// A grid of `width × height` cells of 10 × 10, its top left corner at (1000, 5000), each
    /// `z(col, row)`, -9999 its no-data, in UTM 23S.
    fn dem(width: u32, height: u32, z: impl Fn(f64, f64) -> f64) -> Raster {
        let values = (0..height).flat_map(|row| (0..width).map(move |col| (col, row))).map(|(c, r)| z(c.into(), r.into()) as f32).collect();
        let transform = GeoTransform { origin_x: 1000., origin_y: 5000., pixel_width: 10., pixel_height: -10. };
        Raster::new("dem", width, height, vec![values], transform, Crs::Epsg(32723), Some(f64::from(NODATA)), ColorHint::Gray, "Float32")
            .unwrap()
    }

    /// Where the centre of cell (`col`, `row`) is.
    fn centre(col: f64, row: f64) -> (f64, f64) {
        (1000. + (col + 0.5) * 10., 5000. - (row + 0.5) * 10.)
    }

    fn contour(r: &Raster, p: Json) -> Result<ToolResult, String> {
        let mut p = p;
        p["input"] = Json::from("dem");
        run(&One(r), &p)
    }

    fn layer(result: &ToolResult) -> &Dataset {
        let Output::Layer(ds) = &result.output else { panic!("a layer") };
        ds
    }

    fn number(ds: &Dataset, row: usize, field: &str) -> f64 {
        match ds.value(row, ds.field_index(field).unwrap()) {
            rustgis_data::ValueRef::Float(v) => v,
            v => panic!("{field}: {v:?}"),
        }
    }

    /// The lines of a layer as (level, points).
    fn lines(result: &ToolResult) -> Vec<(f64, Vec<Coord>)> {
        let ds = layer(result);
        (0..ds.features.len())
            .map(|i| {
                let Some(shape) = ds.features.geometry(i) else { panic!("a line") };
                let Geometry::Line(parts) = &*shape else { panic!("a line") };
                assert_eq!(parts.len(), 1);
                (number(ds, i, "ELEV"), parts[0].clone())
            })
            .collect()
    }

    /// The bands of a layer as (min, max, polygons).
    fn bands(result: &ToolResult) -> Vec<(f64, f64, Vec<Vec<Vec<Coord>>>)> {
        let ds = layer(result);
        (0..ds.features.len())
            .map(|i| {
                let Some(shape) = ds.features.geometry(i) else { panic!("a polygon") };
                let Geometry::Polygon(polys) = &*shape else { panic!("a polygon") };
                (number(ds, i, "ELEV_MIN"), number(ds, i, "ELEV_MAX"), polys.clone())
            })
            .collect()
    }

    /// The area of a polygon layer's feature: its outer rings less its holes.
    fn area(polys: &[Vec<Vec<Coord>>]) -> f64 {
        polys
            .iter()
            .map(|rings| {
                let a: Vec<f64> = rings.iter().map(|r| signed_area(&r[..r.len() - 1])).collect();
                a[0] - a[1..].iter().map(|h| h.abs()).sum::<f64>()
            })
            .sum()
    }

    /// Every feature of the layer is valid (OGC rules), written outer rings anticlockwise and holes
    /// clockwise.
    fn assert_valid(result: &ToolResult) {
        let ds = layer(result);
        for i in 0..ds.features.len() {
            let g = ds.features.geometry(i);
            let checked = crate::validity::check(g.as_deref(), crate::validity::MAX_WORK);
            assert!(checked.problems.is_empty(), "feature {i}: {:?}", checked.problems.iter().map(|p| p.describe()).collect::<Vec<_>>());
            if let Some(Geometry::Polygon(polys)) = g.as_deref() {
                for rings in polys {
                    for (n, ring) in rings.iter().enumerate() {
                        let a = signed_area(&ring[..ring.len() - 1]);
                        assert!((a > 0.0) == (n == 0), "feature {i}: ring {n} goes the wrong way");
                    }
                }
            }
        }
    }

    fn near(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9, "{a} is not {b}");
    }

    #[test]
    fn a_plane_has_straight_lines_at_the_levels() {
        // z = column × 10: the level 25 is at column 2.5, along a vertical line.
        let r = dem(6, 5, |c, _| c * 10.0);
        let result = contour(&r, serde_json::json!({"interval": 25})).unwrap();
        let got = lines(&result);
        // 25, and 50: the highest value, whose cells are at the level and so above it.
        assert_eq!(got.iter().map(|l| l.0).collect::<Vec<_>>(), [25.0, 50.0]);
        let pts = &got[0].1;
        assert_eq!(pts.len(), 5);
        for p in pts {
            near(p.x, centre(2.5, 0.0).0);
        }
        // From the first row to the last, or the other way round, at every row's centre.
        let ys: Vec<f64> = pts.iter().map(|p| p.y).collect();
        let want: Vec<f64> = (0..5).map(|row| centre(0.0, f64::from(row)).1).collect();
        assert!(ys == want || ys.iter().rev().copied().collect::<Vec<_>>() == want, "{ys:?}");
        // Levels 10, 20, ..., 50: five lines, at columns 1 to 5, each with its ELEV.
        let result = contour(&r, serde_json::json!({"interval": 10})).unwrap();
        let got = lines(&result);
        assert_eq!(got.iter().map(|l| l.0).collect::<Vec<_>>(), [10.0, 20.0, 30.0, 40.0, 50.0]);
        for (level, pts) in &got {
            for p in pts {
                near(p.x, centre(level / 10.0, 0.0).0);
            }
        }
        assert!(result.messages[0].starts_with("Contour: 5 line(s) at 5 level(s) every 10 from 0, from 10 to 50"), "{:?}", result.messages);
        assert_valid(&result);
        let ds = layer(&result);
        assert_eq!((ds.geometry_type, ds.crs, ds.held_in), (GeometryType::Polyline, Some(Crs::Epsg(32723)), Crs::Epsg(32723)));
    }

    #[test]
    fn a_cone_has_closed_circles_around_its_top() {
        // z = 100 - distance from (10, 10), in cells × 10.
        let r = dem(21, 21, |c, row| 100.0 - 10.0 * ((c - 10.0).powi(2) + (row - 10.0).powi(2)).sqrt());
        let result = contour(&r, serde_json::json!({"levels": [20, 40, 60, 80]})).unwrap();
        let got = lines(&result);
        assert_eq!(got.iter().map(|l| l.0).collect::<Vec<_>>(), [20.0, 40.0, 60.0, 80.0]);
        let (cx, cy) = centre(10.0, 10.0);
        for (level, pts) in &got {
            assert_eq!(pts.first(), pts.last(), "closed");
            let radius = (100.0 - level) / 10.0 * 10.0;
            for p in pts {
                let d = ((p.x - cx).powi(2) + (p.y - cy).powi(2)).sqrt();
                // Linear interpolation across a cell is exact along the axes and within a few percent elsewhere.
                assert!((d - radius).abs() < 0.04 * radius + 1e-9, "level {level}: {d} from the top, not {radius}");
            }
        }
        // On the axes the interpolation is exact: the circle of 80 crosses the row through the top at 2 cells.
        let p = got[3].1.iter().find(|p| (p.y - cy).abs() < 1e-9 && p.x > cx).unwrap();
        near(p.x - cx, 20.0);
        assert_valid(&result);
    }

    #[test]
    fn base_levels_and_the_z_factor_move_the_lines() {
        let r = dem(6, 3, |c, _| c * 10.0);
        let at = |p: Json| lines(&contour(&r, p).unwrap()).iter().map(|l| l.0).collect::<Vec<_>>();
        assert_eq!(at(serde_json::json!({"interval": 20, "base": 5})), [5.0, 25.0, 45.0]);
        assert_eq!(at(serde_json::json!({"interval": 20, "base": 12})), [12.0, 32.0]);
        assert_eq!(at(serde_json::json!({"levels": [45, 5, 25, 25]})), [5.0, 25.0, 45.0]);
        assert_eq!(at(serde_json::json!({"levels": "30; 10, 20"})), [10.0, 20.0, 30.0]);
        // Levels are in the values times the z factor: 3.28 turns metres to feet.
        let result = contour(&r, serde_json::json!({"interval": 100, "zFactor": 3.28084})).unwrap();
        let got = lines(&result);
        assert_eq!(got.iter().map(|l| l.0).collect::<Vec<_>>(), [100.0]);
        near(got[0].1[0].x, centre(100.0 / 3.28084 / 10.0, 0.0).0);
        // Levels outside the range make nothing, and it is said.
        let result = contour(&r, serde_json::json!({"levels": [-10, 25, 500]})).unwrap();
        assert!(result.messages.iter().any(|m| m.starts_with("2 of the levels given lie outside the values of band 1 (0 to 50)")));
        // A cell exactly at a level is above it: 0, the lowest value, makes no line, 50 does.
        assert_eq!(at(serde_json::json!({"interval": 50})), [50.0]);
    }

    #[test]
    fn a_saddle_is_cut_one_way_and_never_crosses_itself() {
        // High at two opposite corners, low at the others: the average, 5, is above 4.
        let r = dem(2, 2, |c, row| if (c + row) % 2.0 == 0.0 { 10.0 } else { 0.0 });
        for (level, segments) in [(4.0, 2), (6.0, 2)] {
            let result = contour(&r, serde_json::json!({"levels": [level]})).unwrap();
            let got = lines(&result);
            assert_eq!(got.len(), segments, "{level}: {got:?}");
            assert!(got.iter().all(|l| l.1.len() == 2));
            // The two segments don't meet.
            let (a, b) = (&got[0].1, &got[1].1);
            assert!(a.iter().all(|p| !b.contains(p)), "{got:?}");
            assert_valid(&result);
        }
        // Above the average the higher corners are joined: each lower corner is cut off, so the
        // segments are next to the lower corners (here top right and bottom left).
        let result = contour(&r, serde_json::json!({"levels": [4]})).unwrap();
        let near_corner = |l: &(f64, Vec<Coord>), corner: (f64, f64)| {
            l.1.iter().all(|p| (p.x - corner.0).abs() <= 5.0 + 1e-9 && (p.y - corner.1).abs() <= 5.0 + 1e-9)
        };
        let (tr, bl) = (centre(1.0, 0.0), centre(0.0, 1.0));
        let got = lines(&result);
        assert!(got.iter().any(|l| near_corner(l, tr)) && got.iter().any(|l| near_corner(l, bl)), "{got:?}");
        // A bigger grid of them is never a crossing line.
        let r = dem(9, 9, |c, row| if (c + row) % 2.0 == 0.0 { 10.0 } else { 0.0 });
        for level in [3.0, 5.0, 7.0] {
            assert_valid(&contour(&r, serde_json::json!({"levels": [level]})).unwrap());
            assert_valid(&contour(&r, serde_json::json!({"levels": [level], "outputType": "Polygons"})).unwrap());
        }
    }

    #[test]
    fn polygons_are_bands_between_the_levels() {
        let r = dem(6, 5, |c, _| c * 10.0);
        let result = contour(&r, serde_json::json!({"interval": 20, "outputType": "Polygons"})).unwrap();
        let got = bands(&result);
        // [0, 20), [20, 40), [40, 50]: the first from the lowest value, the last to the highest.
        assert_eq!(got.iter().map(|b| (b.0, b.1)).collect::<Vec<_>>(), [(0.0, 20.0), (20.0, 40.0), (40.0, 50.0)]);
        // The squares between the first and last cell centres: 5 × 4 cells of 10 × 10.
        let cell = 10.0 * 10.0;
        let covered = 5.0 * 4.0 * cell;
        near(got.iter().map(|b| area(&b.2)).sum::<f64>(), covered);
        near(area(&got[0].2), 2.0 * 4.0 * cell);
        near(area(&got[1].2), 2.0 * 4.0 * cell);
        near(area(&got[2].2), 1.0 * 4.0 * cell);
        assert!(got.iter().all(|b| b.2.len() == 1));
        assert_valid(&result);
        // The edges are the lines: the vertices of the band between 20 and 40 on its sides are those of the lines.
        let lines_at = lines(&contour(&r, serde_json::json!({"interval": 20})).unwrap());
        for (level, pts) in &lines_at {
            let band = got.iter().find(|b| b.0 == *level).unwrap();
            let ring = &band.2[0][0];
            for p in pts {
                assert!(ring.contains(p), "{p:?} of the line at {level} is not a vertex of its band");
            }
        }
        let ds = layer(&result);
        assert_eq!((ds.geometry_type, ds.crs), (GeometryType::Polygon, Some(Crs::Epsg(32723))));
        assert!(result.losses.is_empty(), "{:?}", result.losses);
    }

    #[test]
    fn bands_around_a_peak_have_holes_and_cover_all() {
        let r = dem(21, 21, |c, row| 99.0 - 10.0 * ((c - 10.0).powi(2) + (row - 10.0).powi(2)).sqrt());
        let result = contour(&r, serde_json::json!({"levels": [20, 40, 60, 80], "outputType": "Polygons"})).unwrap();
        let got = bands(&result);
        assert_eq!(got.len(), 5);
        // The first band starts at the lowest value, a corner's: 99 less 10 × the half diagonal.
        assert!((got[0].0 - (99.0 - 10.0 * 200f64.sqrt())).abs() < 1e-4, "{}", got[0].0);
        assert_eq!(got.iter().skip(1).map(|b| b.0).collect::<Vec<_>>(), [20.0, 40.0, 60.0, 80.0]);
        assert_eq!(got.iter().map(|b| b.1).collect::<Vec<_>>(), [20.0, 40.0, 60.0, 80.0, 99.0]);
        // Every band but the top one is a ring with a hole where the next one lies.
        for (n, b) in got.iter().enumerate().take(4) {
            assert!(b.2.len() == 1 && b.2[0].len() == 2, "band {n}: {:?}", b.2.iter().map(Vec::len).collect::<Vec<_>>());
        }
        assert_eq!(got[4].2[0].len(), 1);
        near(got.iter().map(|b| area(&b.2)).sum::<f64>(), 20.0 * 20.0 * 100.0);
        assert_valid(&result);
    }

    #[test]
    fn no_data_makes_holes_and_ends_at_the_border() {
        let nodata = f64::from(NODATA);
        // A hole of three cells inside, and a border of no-data on the left and the top.
        let r = dem(12, 10, |c, row| {
            if c == 0.0 || row == 0.0 || ((5.0..=6.0).contains(&c) && (4.0..=5.0).contains(&row)) { nodata } else { c * 10.0 + row }
        });
        // Two bands, the hole (values 50 to 66) inside the first.
        let result = contour(&r, serde_json::json!({"interval": 100, "outputType": "Polygons"})).unwrap();
        assert_valid(&result);
        let got = bands(&result);
        assert_eq!(got.iter().map(|b| (b.0, b.1)).collect::<Vec<_>>(), [(11.0, 100.0), (100.0, 119.0)]);
        // The squares with four values: columns 1-11, rows 1-9 are 10 × 8 squares, less those touching the hole (3 × 3).
        let squares = 10.0 * 8.0 - 9.0;
        near(got.iter().map(|b| area(&b.2)).sum::<f64>(), squares * 100.0);
        assert!(got[0].2.iter().any(|p| p.len() == 2), "the first band has a hole");
        assert!(got[1].2.iter().all(|p| p.len() == 1));
        // The same with the bands cut at 30, 60 and 90: the hole is on two of them.
        let cut = contour(&r, serde_json::json!({"interval": 30, "outputType": "Polygons"})).unwrap();
        assert_valid(&cut);
        near(bands(&cut).iter().map(|b| area(&b.2)).sum::<f64>(), squares * 100.0);
        assert!(
            result.messages.iter().any(|m| m.contains("squares of four neighbouring cell centres have a cell with no value")),
            "{:?}",
            result.messages
        );
        // Lines stop at the squares with no value: none has a vertex there.
        let result = contour(&r, serde_json::json!({"interval": 30})).unwrap();
        let (x0, y0) = centre(1.0, 1.0);
        for (_, pts) in lines(&result) {
            for p in pts {
                assert!(p.x >= x0 - 1e-9 && p.y <= y0 + 1e-9, "{p:?}");
                assert!(
                    !((p.x > centre(4.0, 0.0).0 && p.x < centre(7.0, 0.0).0) && (p.y < centre(0.0, 3.0).1 && p.y > centre(0.0, 6.0).1)),
                    "{p:?}"
                );
            }
        }
        assert_valid(&result);
    }

    #[test]
    fn values_at_the_levels_keep_the_bands_valid() {
        // Whole numbers, with the levels on them, and plateaus, pits and a diagonal ridge.
        let r = dem(24, 24, |c, row| ((c - 11.5).abs() + (row - 11.5).abs()).floor() + if (c + row) % 5.0 == 0.0 { 1.0 } else { 0.0 });
        for interval in [1, 2, 3] {
            let result = contour(&r, serde_json::json!({"interval": interval, "outputType": "Polygons"})).unwrap();
            assert_valid(&result);
            near(bands(&result).iter().map(|b| area(&b.2)).sum::<f64>(), 23.0 * 23.0 * 100.0);
            assert_valid(&contour(&r, serde_json::json!({"interval": interval})).unwrap());
        }
        // A cell alone at a level, in a flat: the loop around it has no length.
        let r = dem(5, 5, |c, row| if c == 2.0 && row == 2.0 { 10.0 } else { 0.0 });
        let result = contour(&r, serde_json::json!({"interval": 10, "outputType": "Polygons"})).unwrap();
        assert_valid(&result);
        near(bands(&result).iter().map(|b| area(&b.2)).sum::<f64>(), 4.0 * 4.0 * 100.0);
    }

    #[test]
    fn a_band_touched_at_two_opposite_places_is_two_polygons() {
        // A ridge across the middle row, at the level on its two ends: the lower band has two
        // separate interiors (above and below the ridge) that meet at the two end cells.
        let r = dem(3, 3, |c, row| if row == 1.0 { if c == 1.0 { 2.0 } else { 1.0 } } else { 0.0 });
        let result = contour(&r, serde_json::json!({"levels": [1], "outputType": "Polygons"})).unwrap();
        assert_valid(&result);
        let got = bands(&result);
        assert_eq!(got.iter().map(|b| (b.0, b.1, b.2.len())).collect::<Vec<_>>(), [(0.0, 1.0, 2), (1.0, 2.0, 1)]);
        assert!(got.iter().all(|b| b.2.iter().all(|p| p.len() == 1)), "no holes: {got:?}");
        near(area(&got[0].2), 3.0 * 100.0);
        near(area(&got[1].2), 100.0);
        assert!(result.losses.is_empty(), "{:?}", result.losses);
        // A hole that touches its shell at one place only is still a hole of one polygon.
        let r = dem(3, 3, |c, row| if row == 1.0 && c > 0.0 { if c == 1.0 { 2.0 } else { 1.0 } } else { 0.0 });
        let result = contour(&r, serde_json::json!({"levels": [1], "outputType": "Polygons"})).unwrap();
        assert_valid(&result);
        let got = bands(&result);
        assert_eq!(got[0].2.len(), 1, "{got:?}");
        assert_eq!(got[0].2[0].len(), 2, "a shell with a hole: {got:?}");
        near(got.iter().map(|b| area(&b.2)).sum::<f64>(), 4.0 * 100.0);
    }

    #[test]
    fn a_south_up_raster_gives_the_same_shapes() {
        let transform = GeoTransform { origin_x: 1000., origin_y: 4000., pixel_width: 10., pixel_height: 10. };
        let values = (0..5).flat_map(|_| (0..6).map(|c| c as f32 * 10.0)).collect();
        let r = Raster::new("dem", 6, 5, vec![values], transform, Crs::Epsg(32723), None, ColorHint::Gray, "Float32").unwrap();
        let result = contour(&r, serde_json::json!({"interval": 20, "outputType": "Polygons"})).unwrap();
        assert_valid(&result);
        near(bands(&result).iter().map(|b| area(&b.2)).sum::<f64>(), 5.0 * 4.0 * 100.0);
    }

    #[test]
    fn a_geographic_raster_is_held_in_longitude_and_latitude() {
        let transform = GeoTransform { origin_x: -44.0, origin_y: -20.0, pixel_width: 0.01, pixel_height: -0.01 };
        let values = (0..25).map(|i| (i % 5) as f32 * 10.0).collect();
        let r = Raster::new("dem", 5, 5, vec![values], transform, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let result = contour(&r, serde_json::json!({"interval": 15})).unwrap();
        let ds = layer(&result);
        assert_eq!((ds.crs, ds.held_in), (None, Crs::LonLat));
        near(lines(&result)[0].1[0].x, -44.0 + 1.5 * 0.01 + 0.005);
    }

    #[test]
    fn bad_parameters_are_refused() {
        let r = dem(6, 5, |c, _| c * 10.0);
        let said = |p: Json| contour(&r, p).err().unwrap_or_default();
        assert_eq!(said(serde_json::json!({})), "give an interval (with a base to count from, 0 by default) or a list of levels");
        assert_eq!(said(serde_json::json!({"interval": 5, "levels": [1]})), "give either an interval or a list of levels, not both");
        assert_eq!(said(serde_json::json!({"interval": 0})), "interval must be more than 0");
        assert_eq!(said(serde_json::json!({"interval": -3})), "interval must be more than 0");
        assert_eq!(said(serde_json::json!({"interval": "wide"})), "interval must be a number");
        assert_eq!(said(serde_json::json!({"interval": 5, "base": "x"})), "base must be a number");
        assert_eq!(said(serde_json::json!({"interval": 5, "zFactor": 0})), "zFactor must be a number other than 0");
        assert_eq!(
            said(serde_json::json!({"levels": ["a"]})),
            "levels must be numbers: a list such as [100, 200] or text such as \"100, 200\""
        );
        assert_eq!(
            said(serde_json::json!({"interval": 5, "outputType": "ribbons"})),
            "outputType must be Lines, Polygons or Shells (not 'ribbons')"
        );
        let e = said(serde_json::json!({"interval": 5, "band": 2}));
        assert!(e.contains("band"), "{e}");
        // An interval that would make too many levels is refused, saying how many.
        let e = said(serde_json::json!({"interval": 0.001}));
        assert!(
            e.starts_with("an interval of 0.001 would make 5")
                && e.ends_with(" contour levels between 0 and 50, more than the 10000 allowed: use a larger interval"),
            "{e}"
        );
        assert_eq!(
            said(serde_json::json!({"interval": 1e-300})),
            format!(
                "an interval of {} is too small for values from 0 to 50, counted from 0: its levels would not be distinct numbers",
                1e-300_f64
            )
        );
        // No level in the range.
        assert!(said(serde_json::json!({"levels": [900]})).starts_with("no level falls between the lowest value, 0, and the highest, 50"));
        // Not a raster, or no raster by that name.
        let mut p = serde_json::json!({"input": "roads", "interval": 5});
        assert_eq!(run(&One(&r), &p).err().as_deref(), Some("no raster layer named 'roads': choose the raster to contour"));
        p["input"] = Json::from("dem");
        // A raster with no values.
        let empty = dem(4, 4, |_, _| f64::from(NODATA));
        assert_eq!(contour(&empty, serde_json::json!({"interval": 5})).err().as_deref(), Some("band 1 of 'dem' has no values to contour"));
        // One cell wide.
        let thin = dem(1, 5, |_, row| row);
        assert!(contour(&thin, serde_json::json!({"interval": 1})).unwrap_err().contains("at least 2 × 2"));
    }

    #[test]
    fn a_run_looks_at_cancel_and_counts_rows() {
        use crate::control::Control;
        let r = dem(60, 50, |c, row| 100.0 + 40.0 * (c / 7.0).sin() * (row / 5.0).cos());
        for output in ["Lines", "Polygons", "Shells"] {
            let p = serde_json::json!({"interval": 10, "outputType": output});
            let counting = Control::cancelled_at_look(u64::MAX);
            crate::run_under("Contour", &counting, || contour(&r, p.clone())).unwrap();
            assert!(counting.looked() > 50, "{output}: looked {} times", counting.looked());
            let cancel = Control::cancelled_at_look(3);
            let err = crate::run_under("Contour", &cancel, || contour(&r, p.clone())).unwrap_err();
            assert!(err.contains("cancelled"), "{err}");
        }
    }

    fn surface(r: &Raster) -> Surface<'_> {
        Surface { r, data: r.bands[0].data.as_slice(), w: r.width as usize, h: r.height as usize, z_factor: 1.0 }
    }

    #[test]
    fn levels_may_be_typed_as_a_bracketed_list() {
        let r = dem(6, 3, |c, _| c * 10.0);
        let at = |p: Json| lines(&contour(&r, p).unwrap()).iter().map(|l| l.0).collect::<Vec<_>>();
        assert_eq!(at(serde_json::json!({"levels": "[10, 25,40]"})), [10.0, 25.0, 40.0]);
        assert_eq!(at(serde_json::json!({"levels": " [ 30 ] "})), [30.0]);
        assert!(contour(&r, serde_json::json!({"levels": "[10, x]"})).is_err());
    }

    #[test]
    fn more_listed_levels_than_allowed_are_refused() {
        let r = dem(2, 2, |c, _| c * 20000.0);
        let list = |n: u32| serde_json::json!({"levels": (1..=n).collect::<Vec<u32>>()});
        let err = contour(&r, list(10_001)).unwrap_err();
        assert!(err.starts_with("levels lists 10001 levels between 0 and 20000, more than the 10000 allowed"), "{err}");
        assert_eq!(lines(&contour(&r, list(10_000)).unwrap()).len(), 10_000);
        // Levels outside the values, and repeats, don't count.
        let mut many: Vec<u32> = (1..=10_000).collect();
        many.extend(30_000..40_000);
        many.extend(1..=500);
        assert_eq!(lines(&contour(&r, serde_json::json!({"levels": many})).unwrap()).len(), 10_000);
    }

    #[test]
    fn a_z_factor_that_overflows_a_value_is_refused() {
        let r = dem(3, 2, |c, _| if c == 2.0 { 2.0 } else { 1.0 });
        for output in ["Lines", "Polygons", "Shells"] {
            let err = contour(&r, serde_json::json!({"levels": [1.5], "zFactor": 1e308, "outputType": output})).unwrap_err();
            assert!(err.starts_with("zFactor is too large"), "{err}");
        }
        // A value that is no-data stays no-data and is not an overflow.
        let r = dem(3, 2, |c, _| if c == 2.0 { f64::from(NODATA) } else { 1.0 });
        assert!(contour(&r, serde_json::json!({"levels": [1e308], "zFactor": 1e308, "outputType": "Polygons"})).is_ok());
    }

    #[test]
    fn huge_values_are_cut_where_the_same_small_ones_are() {
        // Two columns of -1 and 1: the line at 0 is midway, also when the difference, 2e308, is no number.
        let r = dem(2, 2, |c, _| if c == 0.0 { -1.0 } else { 1.0 });
        let result = contour(&r, serde_json::json!({"levels": [0], "zFactor": 1e308})).unwrap();
        for p in &lines(&result)[0].1 {
            near(p.x, centre(0.5, 0.0).0);
        }
        // A saddle whose four corners add up to more than a number: pairs as it does at a factor of 1.
        let r = dem(2, 2, |c, row| if (c + row) % 2.0 == 0.0 { 1.0 } else { 0.5 });
        let small = lines(&contour(&r, serde_json::json!({"levels": [0.8]})).unwrap());
        let big = lines(&contour(&r, serde_json::json!({"levels": [8e307], "zFactor": 1e308})).unwrap());
        assert_eq!(small.len(), 2);
        assert_eq!(big.len(), 2);
        let key = |l: &(f64, Vec<Coord>)| l.1.iter().map(|p| ((p.x * 1e6).round() as i64, (p.y * 1e6).round() as i64)).collect::<Vec<_>>();
        let (mut a, mut b): (Vec<_>, Vec<_>) = (small.iter().map(key).collect(), big.iter().map(key).collect());
        a.iter_mut().chain(b.iter_mut()).for_each(|k| k.sort());
        a.sort();
        b.sort();
        assert_eq!(a, b);
    }

    #[test]
    fn border_sides_count_in_the_memory_cap() {
        // Two blocks of valid cells with no-data between: no contour crosses them, only borders.
        let r = dem(5, 2, |c, _| if c == 2.0 { f64::from(NODATA) } else { 1.0 });
        let s = surface(&r);
        let found = march_within(&s, &[], true, "dem", 1000).unwrap();
        assert_eq!(found.borders.len(), 8);
        let err = march_within(&s, &[], true, "dem", 7).err().unwrap();
        assert_eq!(rustgis_data::error::ErrorCode::from_message(&err), Some(rustgis_data::error::ErrorCode::MemoryBudgetExceeded));
        assert!(err.contains("more than 7 segments and border sides"), "{err}");
        assert!(march_within(&s, &[], true, "dem", 8).is_ok());
        // Without polygons there are no borders to count.
        assert!(march_within(&s, &[], false, "dem", 0).is_ok());
    }

    #[test]
    fn a_side_that_spans_many_levels_counts_its_pieces() {
        let r = dem(2, 2, |c, _| c * 100.0);
        let s = surface(&r);
        let levels = [10.0, 20.0, 30.0];
        let found = march_within(&s, &levels, true, "dem", 1000).unwrap();
        // The two sides along the rows run from 0 to 100: a piece in each of 4 bands, twice.
        let by_band = border_pieces(&s, &found.borders, &levels, 1000, 1000, "dem").unwrap();
        assert!(by_band.iter().all(|b| b.len() >= 2), "{:?}", by_band.iter().map(Vec::len).collect::<Vec<_>>());
        let total: usize = by_band.iter().map(Vec::len).sum();
        let err = border_pieces(&s, &found.borders, &levels, total - 1, 5000, "dem").err().unwrap();
        assert!(err.contains("more than 5000 segments, border sides and pieces of band borders"), "{err}");
        assert!(border_pieces(&s, &found.borders, &levels, total, 5000, "dem").is_ok());
    }

    #[test]
    fn what_is_left_out_is_a_loss_and_what_is_whole_is_not() {
        let lost = |r: &ToolResult| r.losses.iter().map(|l| l.code).collect::<Vec<_>>();
        // A cell alone at a level: its loop shrinks to a point, in the lines.
        let r = dem(5, 5, |c, row| if c == 2.0 && row == 2.0 { 10.0 } else { 0.0 });
        let result = contour(&r, serde_json::json!({"levels": [5, 10]})).unwrap();
        assert_eq!(lines(&result).iter().map(|l| l.0).collect::<Vec<_>>(), [5.0]);
        assert_eq!(lost(&result), [LossCode::DroppedFeature]);
        assert!(result.losses[0].text.starts_with("Contour: 1 line(s) that shrank to a point"), "{:?}", result.losses);
        // In the polygons the same cell makes no ring at all (its loop is cancelled out, not left
        // out), so nothing is lost and the bands cover the whole area.
        let result = contour(&r, serde_json::json!({"levels": [5, 10], "outputType": "Polygons"})).unwrap();
        assert!(result.losses.is_empty(), "{:?}", result.losses);
        assert_valid(&result);
        near(bands(&result).iter().map(|b| area(&b.2)).sum::<f64>(), 4.0 * 4.0 * 100.0);
        // A corner at a level that leaves a triangle of area is whole; one a unit in the last place
        // under it leaves a ring the coordinates can't tell from a point (see
        // `a_ring_that_the_coordinates_cannot_tell_apart_is_left_out_and_said`).
        let corner = dem(2, 2, |c, row| if c == 0.0 && row == 0.0 { 1.0 } else { 0.0 });
        let result = contour(&corner, serde_json::json!({"levels": [0.5], "outputType": "Polygons"})).unwrap();
        assert!(result.losses.is_empty(), "{:?}", result.losses);
        assert_valid(&result);
        // Whole results lose nothing.
        let ramp = dem(6, 5, |c, _| c * 10.0);
        for output in ["Lines", "Polygons", "Shells"] {
            let result = contour(&ramp, serde_json::json!({"interval": 20, "outputType": output})).unwrap();
            assert!(result.losses.is_empty(), "{output}: {:?}", result.losses);
        }
        // An overview of a file is said to be one.
        let mut coarse = dem(6, 5, |c, _| c * 10.0);
        coarse.overview = Some((600, 500));
        let result = contour(&coarse, serde_json::json!({"interval": 20})).unwrap();
        assert_eq!(lost(&result), [LossCode::ApproximatedOverview]);
        assert!(result.losses[0].text.contains("6 × 5 of its 600 × 500 cells"), "{:?}", result.losses);
    }

    #[test]
    fn levels_that_overflow_on_the_way_are_still_made() {
        // Two columns of -1 and 1 times 1e308, every 1e308 from -1e308: 0 and 1e308 are levels,
        // though the difference of the highest and the base, and 2 × 1e308 from it, are no numbers.
        let r = dem(2, 2, |c, _| if c == 0.0 { -1.0 } else { 1.0 });
        let result = contour(&r, serde_json::json!({"interval": 1e308, "base": -1e308, "zFactor": 1e308})).unwrap();
        assert_eq!(lines(&result).iter().map(|l| l.0).collect::<Vec<_>>(), [0.0, 1e308]);
        // The levels as numbers: those within the values, and none that overflowed.
        let (levels, outside) = levels_within(&Spacing::Every { interval: 1e308, base: -1e308 }, -1e308, 1e308).unwrap();
        assert_eq!((levels, outside), (vec![0.0, 1e308], 0));
        // An interval too small to tell the levels apart is still refused.
        let err = levels_within(&Spacing::Every { interval: 1e-300, base: -1e308 }, -1e308, 1e308).unwrap_err();
        assert!(err.contains("too small"), "{err}");
    }

    #[test]
    fn cancel_is_looked_at_inside_a_row_of_many_segments() {
        use crate::control::Control;
        // One row of squares, each cut by 1,000 levels: 2 million segments in all.
        let r = dem(2001, 2, |c, _| if c % 2.0 == 0.0 { 0.0 } else { 10_001.0 });
        let s = surface(&r);
        let levels: Vec<f64> = (1..=1000).map(f64::from).collect();
        let counting = Control::cancelled_at_look(u64::MAX);
        crate::run_under("Contour", &counting, || march_within(&s, &levels, false, "dem", usize::MAX).map(|m| m.squares)).unwrap();
        // The row's own look is one: the rest are inside it.
        assert!(counting.looked() > 4, "looked {} times", counting.looked());
        // Cancelled at the second look, which comes inside the only row.
        let cancel = Control::cancelled_at_look(2);
        let err =
            crate::run_under("Contour", &cancel, || march_within(&s, &levels, false, "dem", usize::MAX).map(|m| m.squares)).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
    }

    #[test]
    fn cells_that_cannot_be_placed_are_refused() {
        // The left edge is a number, the right end of the row, 1.5 pixels of 1.7e308 on, is not.
        let place = |width: f64| {
            let transform = GeoTransform { origin_x: 0., origin_y: 0., pixel_width: width, pixel_height: -1. };
            let r = Raster::new("dem", 2, 2, vec![vec![0.0, 0.0, 1.0, 1.0]], transform, Crs::Epsg(3857), None, ColorHint::Gray, "Float32")
                .unwrap();
            contour(&r, serde_json::json!({"levels": [0.5]}))
        };
        let err = place(1.7e308).unwrap_err();
        assert!(err.starts_with("'dem' has cells too large or too far out for coordinates"), "{err}");
        assert_eq!(lines(&place(1.0).unwrap()).len(), 1);
    }

    #[test]
    fn the_last_band_says_it_includes_its_top() {
        let r = dem(6, 5, |c, _| c * 10.0);
        let result = contour(&r, serde_json::json!({"interval": 20, "outputType": "Polygons"})).unwrap();
        assert!(
            result.messages[0].contains("except the last, which includes its ELEV_MAX, the highest value, 50"),
            "{:?}",
            result.messages
        );
    }
    #[test]
    fn a_base_goes_with_an_interval_not_a_list() {
        let r = dem(6, 5, |c, _| c * 10.0);
        let said = |p: Json| contour(&r, p).err().unwrap_or_default();
        let refused = "base counts the levels of an interval from a starting level, and a list of levels has none: give an interval, or leave the base out";
        assert_eq!(said(serde_json::json!({"levels": [20], "base": 5})), refused);
        assert_eq!(said(serde_json::json!({"levels": "20, 30", "base": "5"})), refused);
        // The default base, 0, the form always sends, and an empty one, are not a base asked for.
        for base in [serde_json::json!(0), serde_json::json!("0"), serde_json::json!(""), Json::Null] {
            assert_eq!(lines(&contour(&r, serde_json::json!({"levels": [20], "base": base})).unwrap()).len(), 1);
        }
        // With an interval it still counts from the base.
        assert!(contour(&r, serde_json::json!({"interval": 20, "base": 5})).is_ok());
    }

    #[test]
    fn a_ridge_one_cell_wide_is_one_line_not_two() {
        // A column of cells at the level between two columns below it: each square of the ridge
        // cuts it, one the way up and one the way down, along the same cells.
        let r = dem(3, 4, |c, _| if c == 1.0 { 10.0 } else { 0.0 });
        let got = lines(&contour(&r, serde_json::json!({"levels": [10]})).unwrap());
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].1.len(), 4);
        assert!(got[0].1.iter().all(|p| (p.x - centre(1.0, 0.0).0).abs() < 1e-9), "{got:?}");
        // Contours on the two sides of it, at another level, are two lines.
        let got = lines(&contour(&r, serde_json::json!({"levels": [5]})).unwrap());
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got.iter().all(|l| l.1.len() == 4));
        // The bands still cover the squares: the ridge has no width.
        let result = contour(&r, serde_json::json!({"levels": [10], "outputType": "Polygons"})).unwrap();
        near(bands(&result).iter().map(|b| area(&b.2)).sum::<f64>(), 2.0 * 3.0 * 100.0);
    }

    #[test]
    fn a_band_of_small_but_real_area_is_kept() {
        // A corner a millionth under the level: a triangle of 5e-13 cells, which is a shape.
        let corner = dem(2, 2, |c, row| if c == 0.0 && row == 0.0 { 1.0 } else { 0.0 });
        let result = contour(&corner, serde_json::json!({"levels": [0.999999], "outputType": "Polygons"})).unwrap();
        assert!(result.losses.is_empty(), "{:?}", result.losses);
        let got = bands(&result);
        assert_eq!(got.len(), 2, "{got:?}");
        // 5e-13 cells of 100 square metres.
        assert!((area(&got[1].2) - 5e-11).abs() < 1e-12, "{}", area(&got[1].2));
        // Together with the band below, the whole square: no gap.
        near(got.iter().map(|b| area(&b.2)).sum::<f64>(), 100.0);
    }

    #[test]
    fn a_ring_that_the_coordinates_cannot_tell_apart_is_left_out_and_said() {
        let lost = |r: &ToolResult| r.losses.iter().map(|l| l.code).collect::<Vec<_>>();
        // A corner a unit in the last place under the level: a triangle of 1e-16 cells on a side,
        // which the coordinates of the ground (10 metres a cell, at 1005) can't tell from a point.
        let corner = dem(2, 2, |c, row| if c == 0.0 && row == 0.0 { 1.0 } else { 0.0 });
        let level = 1.0 - f64::EPSILON / 2.0;
        let result = contour(&corner, serde_json::json!({"levels": [level], "outputType": "Polygons"})).unwrap();
        assert_eq!(lost(&result), [LossCode::DroppedGeometry]);
        assert!(result.losses[0].text.starts_with("Contour: 1 ring(s) of the bands with no area"), "{:?}", result.losses);
        // The band below still covers the square, with the corner gone from it.
        let got = bands(&result);
        assert_eq!(got.len(), 1);
        near(area(&got[0].2), 100.0);
        // A corner under a level that leaves a triangle of area loses nothing.
        let result = contour(&corner, serde_json::json!({"levels": [0.5], "outputType": "Polygons"})).unwrap();
        assert!(result.losses.is_empty(), "{:?}", result.losses);
        assert_eq!(bands(&result).len(), 2);
    }

    #[test]
    fn rings_that_do_not_close_or_cannot_be_placed_are_a_loss() {
        let r = dem(3, 3, |c, _| c);
        let s = surface(&r);
        // Pieces that go from one cell to the next and no further: nothing to close.
        let open = [Piece { from: cell_key(0), to: cell_key(1) }];
        let band = band_polygons(&s, &open, &[]).unwrap();
        assert_eq!((band.polygons.len(), band.broken, band.flat), (0, 1, 0));
        // A ring through a crossing of a level there is none of: it can't be placed.
        let lost = crossing_key(0, 7);
        let ring =
            [Piece { from: cell_key(0), to: cell_key(1) }, Piece { from: cell_key(1), to: lost }, Piece { from: lost, to: cell_key(0) }];
        let band = band_polygons(&s, &ring, &[]).unwrap();
        assert_eq!((band.polygons.len(), band.broken), (0, 1));
        // Said once, with its code; nothing is said when nothing was left out.
        let losses = ring_losses(0, 2);
        assert_eq!(losses.len(), 1);
        assert_eq!(losses[0].code, LossCode::DroppedGeometry);
        assert_eq!(losses[0].text, "Contour: 2 ring(s) of the bands could not be closed or placed and were left out of them");
        assert!(ring_losses(0, 0).is_empty());
        assert_eq!(ring_losses(3, 1).iter().map(|l| l.code).collect::<Vec<_>>(), [LossCode::DroppedGeometry; 2]);
    }

    #[test]
    fn an_overview_is_said_for_polygons_too() {
        let mut coarse = dem(6, 5, |c, _| c * 10.0);
        coarse.overview = Some((600, 500));
        let result = contour(&coarse, serde_json::json!({"interval": 20, "outputType": "Polygons"})).unwrap();
        assert_eq!(result.losses.iter().map(|l| l.code).collect::<Vec<_>>(), [LossCode::ApproximatedOverview]);
        assert_eq!(
            result.losses[0].text,
            "Contour: 'dem' is held as an overview of its file (6 × 5 of its 600 × 500 cells): the contours follow those cells, not the file's"
        );
    }

    #[test]
    fn interval_levels_are_not_rounded_before_the_base_is_added() {
        // From 1e16, 11 apart: 1, 12 and 23 are within 0 to 25, and 11 × the step is no number of
        // doubles at that size until the base is added.
        let (levels, outside) = levels_within(&Spacing::Every { interval: 11.0, base: 1e16 }, 0.0, 25.0).unwrap();
        assert_eq!((levels, outside), (vec![1.0, 12.0, 23.0], 0));
        let r = dem(2, 2, |c, _| c * 25.0);
        let result = contour(&r, serde_json::json!({"interval": 11, "base": 1e16})).unwrap();
        assert_eq!(lines(&result).iter().map(|l| l.0).collect::<Vec<_>>(), [1.0, 12.0, 23.0]);
    }

    #[test]
    fn lines_keep_the_higher_side_on_the_left_whatever_the_placement() {
        // A line along the rows with the high values to the north: east has the north on its left.
        let go = |pixel_width: f64, pixel_height: f64, rows: [f32; 4]| {
            let transform = GeoTransform { origin_x: 1000., origin_y: 5000., pixel_width, pixel_height };
            let r = Raster::new("dem", 2, 2, vec![rows.to_vec()], transform, Crs::Epsg(32723), None, ColorHint::Gray, "Float32").unwrap();
            let line = lines(&contour(&r, serde_json::json!({"levels": [5]})).unwrap()).remove(0).1;
            (line[0], line[line.len() - 1])
        };
        // North up: the first row is the north.
        let (from, to) = go(10., -10., [10., 10., 0., 0.]);
        assert!(from.x < to.x, "{from:?} {to:?}");
        // South up: the first row is the south, so the north is the second.
        let (from, to) = go(10., 10., [0., 0., 10., 10.]);
        assert!(from.x < to.x, "{from:?} {to:?}");
        // East to west (negative pixel width), north up: the first row is still the north.
        let (from, to) = go(-10., -10., [10., 10., 0., 0.]);
        assert!(from.x < to.x, "{from:?} {to:?}");
        // Columns going west and rows going up: a turn half way round, not a mirror.
        let (from, to) = go(-10., 10., [0., 0., 10., 10.]);
        assert!(from.x < to.x, "{from:?} {to:?}");
        // Cells so small that the product of their sides rounds to zero: the signs still decide.
        let tiny = |pixel_height: f64, rows: [f32; 4]| {
            let transform = GeoTransform { origin_x: 0., origin_y: 0., pixel_width: 1e-170, pixel_height };
            let r = Raster::new("dem", 2, 2, vec![rows.to_vec()], transform, Crs::Epsg(32723), None, ColorHint::Gray, "Float32").unwrap();
            let line = lines(&contour(&r, serde_json::json!({"levels": [5]})).unwrap()).remove(0).1;
            (line[0], line[line.len() - 1])
        };
        let (from, to) = tiny(-1e-170, [10., 10., 0., 0.]);
        assert!(from.x < to.x, "{from:?} {to:?}");
        let (from, to) = tiny(1e-170, [0., 0., 10., 10.]);
        assert!(from.x < to.x, "{from:?} {to:?}");
    }

    #[test]
    fn the_top_band_is_described_only_when_it_is_written() {
        let nodata = f64::from(NODATA);
        // The highest value, 10, has no square of four values: no band holds it.
        let r = dem(4, 2, |c, row| match (c as u32, row as u32) {
            (2, _) | (3, 1) => nodata,
            (3, _) => 10.0,
            (c, _) => f64::from(c),
        });
        let result = contour(&r, serde_json::json!({"levels": [0.5, 5], "outputType": "Polygons"})).unwrap();
        let got = bands(&result);
        assert_eq!(got.iter().map(|b| (b.0, b.1)).collect::<Vec<_>>(), [(0.0, 0.5), (0.5, 5.0)], "{got:?}");
        assert!(!result.messages[0].contains("except the last"), "{:?}", result.messages);
        assert!(!result.messages[0].contains("ELEV_MAX, the highest value"), "{:?}", result.messages);
        assert!(result.messages[0].contains("(the first band starts at the lowest value, 0)"), "{:?}", result.messages);
        // Written, it is described.
        let r = dem(6, 5, |c, _| c * 10.0);
        let result = contour(&r, serde_json::json!({"levels": [20], "outputType": "Polygons"})).unwrap();
        assert!(
            result.messages[0].contains("except the last, which includes its ELEV_MAX, the highest value, 50"),
            "{:?}",
            result.messages
        );
    }

    #[test]
    fn lines_left_out_say_what_may_have_left_them_out() {
        let r = dem(5, 5, |c, row| if c == 2.0 && row == 2.0 { 10.0 } else { 0.0 });
        let result = contour(&r, serde_json::json!({"levels": [5, 10]})).unwrap();
        assert_eq!(
            result.losses[0].text,
            "Contour: 1 line(s) that shrank to a point, at a cell exactly at a level, or had an end that could not be placed, were not written"
        );
    }

    #[test]
    fn rings_are_told_apart_in_cells_whatever_the_pixel_size() {
        // Pixels of 1e155: the area of a ring on the ground is no number, in cells it is 1.
        let place = |size: f64| {
            let transform = GeoTransform { origin_x: 0., origin_y: 0., pixel_width: size, pixel_height: -size };
            let r = Raster::new("dem", 2, 2, vec![vec![0.0, 1.0, 0.0, 1.0]], transform, Crs::Epsg(3857), None, ColorHint::Gray, "Float32")
                .unwrap();
            contour(&r, serde_json::json!({"levels": [2], "outputType": "Polygons"}))
        };
        for size in [1e155, 1.0, 1e-100] {
            let result = place(size).unwrap();
            assert!(result.losses.is_empty(), "{size}: {:?}", result.losses);
            let got = bands(&result);
            assert_eq!(got.len(), 1, "{size}");
            let ring = &got[0].2[0][0];
            assert_eq!((got[0].2.len(), got[0].2[0].len(), ring.len(), ring[0] == ring[4]), (1, 1, 5, true), "{size}: {got:?}");
        }
    }

    #[test]
    fn border_sides_count_in_the_cap_as_they_are_added() {
        // Two squares at the bottom, cut by the level once each, and the squares' eight outer sides.
        let r = dem(3, 3, |_, row| if row == 2.0 { 1.0 } else { 0.0 });
        let s = surface(&r);
        let found = march_within(&s, &[0.5], true, "dem", 10).unwrap();
        assert_eq!((found.segs[0].len(), found.borders.len()), (2, 8));
        for cap in 0..10 {
            let err = march_within(&s, &[0.5], true, "dem", cap).err().unwrap();
            assert!(err.contains(&format!("more than {cap} segments and border sides")), "{cap}: {err}");
        }
        // Lines have no border sides: only their segments count.
        assert!(march_within(&s, &[0.5], false, "dem", 2).is_ok());
        assert!(march_within(&s, &[0.5], false, "dem", 1).err().unwrap().contains("more than 1 segments,"));
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn what_a_record_holds_is_worked_out_from_the_types() {
        assert_eq!((size_of::<Piece>(), size_of::<Border>(), size_of::<Coord>()), (16, 24, 16));
        assert_eq!(LINE_ASSEMBLY_BYTES, 109);
        assert_eq!(POLYGON_RECORD_BYTES, 154);
        // The limits keep the bytes of the floor: 8 million records of 32 bytes, 1.66 million of 154.
        assert!(record_limit(Kind::Lines) >= 8_000_000 && record_limit(Kind::Polygons) >= 1_662_337);
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn the_index_that_joins_lines_is_charged_before_it_is_built() {
        let level = |n: usize| vec![(0u64, 1u64); n];
        // 100 segments of 16 bytes, and their index at 109 bytes each: 12,500 bytes, 391 records of 32.
        assert!(lines_within(&[level(100)], 391, "dem").is_ok());
        let err = lines_within(&[level(100)], 390, "dem").unwrap_err();
        assert!(err.contains("index that joins them into lines") && err.contains("more than 390"), "{err}");
        // The same segments in ten levels join one level at a time: 1,600 + 1,090 bytes, 85 records.
        let many = vec![level(10); 10];
        assert!(lines_within(&many, 85, "dem").is_ok());
        assert!(lines_within(&many, 84, "dem").is_err());
        assert!(lines_within(&[], 0, "dem").is_ok());
    }

    #[test]
    fn cancel_is_looked_at_around_the_steps_that_have_no_look_inside() {
        use crate::control::Control;
        // The look before the sort of `trace` and the one after it: cancelled at the second.
        let cancel = Control::cancelled_at_look(2);
        let err = crate::run_under("Contour", &cancel, || trace(&[Piece { from: 0, to: 2 }], &|_| None).map(|_| ())).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        let counting = Control::cancelled_at_look(u64::MAX);
        crate::run_under("Contour", &counting, || trace(&[Piece { from: 0, to: 2 }], &|_| None).map(|_| ())).unwrap();
        assert!(counting.looked() >= 2, "{}", counting.looked());
        // `cancel_pairs` looks before it builds its tables, and says so by stopping.
        let cancel = Control::cancelled_at_look(1);
        let mut pieces = vec![Piece { from: 0, to: 2 }, Piece { from: 2, to: 0 }];
        let err = crate::run_under("Contour", &cancel, || cancel_pairs(&mut pieces)).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        // Not cancelled, it drops the pair and keeps the rest.
        let mut pieces = vec![Piece { from: 0, to: 2 }, Piece { from: 2, to: 0 }, Piece { from: 2, to: 4 }, Piece { from: 6, to: 6 }];
        cancel_pairs(&mut pieces).unwrap();
        assert_eq!(pieces.iter().map(|p| (p.from, p.to)).collect::<Vec<_>>(), [(2, 4)]);
    }

    /// An outer ring that is the rectangle `b`.
    fn rect(b: [f64; 4]) -> Loop {
        let pts = vec![Coord::new(b[0], b[1]), Coord::new(b[2], b[1]), Coord::new(b[2], b[3]), Coord::new(b[0], b[3])];
        Loop { pts, area: -(b[2] - b[0]) * (b[3] - b[1]), bounds: b }
    }

    /// What `assign_holes` came to by looking through every outer ring from the smallest.
    fn by_scanning(shells: &[Loop], holes: &[Loop]) -> (Vec<Vec<usize>>, usize) {
        let mut by_size: Vec<usize> = (0..shells.len()).collect();
        by_size.sort_by(|a, b| shells[*a].area.abs().total_cmp(&shells[*b].area.abs()));
        let mut members = vec![Vec::new(); shells.len()];
        let mut unplaced = 0;
        for (n, hole) in holes.iter().enumerate() {
            let probe = Coord::new((hole.pts[0].x + hole.pts[1].x) / 2.0, (hole.pts[0].y + hole.pts[1].y) / 2.0);
            let fits = |shell: &Loop| {
                let (o, h) = (shell.bounds, hole.bounds);
                o[0] <= h[0] && o[1] <= h[1] && h[2] <= o[2] && h[3] <= o[3] && inside(&shell.pts, probe)
            };
            match by_size.iter().copied().find(|si| fits(&shells[*si])) {
                Some(si) => members[si].push(n),
                None => unplaced += 1,
            }
        }
        (members, unplaced)
    }

    #[test]
    fn holes_find_their_outer_ring_through_the_grid_as_by_scanning_all_of_them() {
        // 40 × 40 islands, each with an island inside it for some, and rings around many of them
        // (too big for the grid's cells), nested one in another.
        let mut shells = Vec::new();
        for i in 0..40 {
            for j in 0..40 {
                let (x, y) = (f64::from(i) * 10.0, f64::from(j) * 10.0);
                shells.push(rect([x, y, x + 8.0, y + 8.0]));
                if (i + j) % 4 == 0 {
                    shells.push(rect([x + 1.0, y + 1.0, x + 7.0, y + 7.0]));
                }
            }
        }
        shells.push(rect([-5.0, -5.0, 405.0, 405.0]));
        shells.push(rect([95.0, 95.0, 205.0, 205.0]));
        shells.push(rect([100.0, 100.0, 200.0, 150.0]));
        let mut holes = Vec::new();
        for i in 0..40 {
            for j in 0..40 {
                let (x, y) = (f64::from(i) * 10.0, f64::from(j) * 10.0);
                // In the island (and the one in it, where there is one), in the gap between islands
                // (in the big rings only), and with no ring at all around it.
                holes.push(rect([x + 2.0, y + 2.0, x + 4.0, y + 4.0]));
                holes.push(rect([x + 8.2, y + 8.2, x + 9.4, y + 9.4]));
                holes.push(rect([x + 2.0 - 1000.0, y + 2.0, x + 4.0 - 1000.0, y + 4.0]));
            }
        }
        let mut pace = crate::control::Pace::default();
        let (members, unplaced) = assign_holes(&shells, &holes, &mut pace).unwrap();
        assert_eq!((members.clone(), unplaced), by_scanning(&shells, &holes));
        assert_eq!(unplaced, 1600);
        assert_eq!(members.iter().map(Vec::len).sum::<usize>(), 3200);
    }

    #[test]
    fn many_islands_and_holes_come_out_whole() {
        // 64 plateaus of 5 × 5 cells at 10, each with a pit in the middle at 0, in a plain at 0:
        // at 5 the lower band is the plain with a hole for each plateau, and a pit of its own in
        // each, and the upper band is the plateaus, each with a hole where its pit is.
        let r = dem(49, 49, |c, row| {
            let (tc, tr) = ((c as u32 + 5) % 6, (row as u32 + 5) % 6);
            if c as u32 > 47 || row as u32 > 47 || tc > 4 || tr > 4 || (tc == 2 && tr == 2) { 0.0 } else { 10.0 }
        });
        let result = contour(&r, serde_json::json!({"levels": [5], "outputType": "Polygons"})).unwrap();
        assert_valid(&result);
        assert!(result.losses.is_empty(), "{:?}", result.losses);
        let got = bands(&result);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].2.len(), 1 + 64, "the plain and the 64 pits");
        assert_eq!(got[0].2.iter().map(|p| p.len() - 1).sum::<usize>(), 64, "a hole for each plateau");
        assert!(got[1].2.iter().all(|p| p.len() == 2), "a plateau with the hole of its pit");
        assert_eq!(got[1].2.len(), 64);
        near(got.iter().map(|b| area(&b.2)).sum::<f64>(), 48.0 * 48.0 * 100.0);
    }

    #[test]
    fn written_lines_are_charged_against_the_memory_cap() {
        // 10 × 10 isolated 2 × 2 squares (each with one corner at 101 and three at 0, separated by
        // no-data) cut by 100 levels: 10,000 two-point line features, only 100 segments per level.
        let nodata = f64::from(NODATA);
        let r = dem(30, 30, |c, row| {
            let (ci, ri) = (c as u32, row as u32);
            if ci % 3 == 2 || ri % 3 == 2 {
                nodata
            } else if ci % 3 == 0 && ri % 3 == 0 {
                101.0
            } else {
                0.0
            }
        });
        let s = surface(&r);
        let levels: Vec<f64> = (1..=100).map(f64::from).collect();
        // Fits the marched segments and biggest-level index, but not the 10,000 retained line features.
        let low_cap = 15_000;
        let marched = march_within(&s, &levels, false, "dem", low_cap).unwrap();
        assert_eq!(marched.segs.iter().map(Vec::len).sum::<usize>(), 10_000);
        lines_within(&marched.segs, low_cap, "dem").unwrap();
        let mut out = Dataset::new("out", GeometryType::Polyline, vec![Field::new("ELEV", FieldType::Double)]);
        let err = write_lines(&s, &levels, marched.segs, false, low_cap, "dem", &mut out).unwrap_err();
        assert!(err.contains("more than 15000") && err.contains("written lines"), "{err}");
        // The same input succeeds under a cap that fits the retained line features.
        let need_bytes = 10_000u64 * line_feature_bytes(2) + 12_800u64 * size_of::<(u64, u64)>() as u64;
        let fit_cap = need_bytes.div_ceil(LINE_RECORD_BYTES) as usize + 500;
        let marched = march_within(&s, &levels, false, "dem", fit_cap).unwrap();
        lines_within(&marched.segs, fit_cap, "dem").unwrap();
        let mut out = Dataset::new("out", GeometryType::Polyline, vec![Field::new("ELEV", FieldType::Double)]);
        let (count, left_out) = write_lines(&s, &levels, marched.segs, false, fit_cap, "dem", &mut out).unwrap();
        assert_eq!((count, left_out, out.features.len()), (10_000, 0, 10_000));

        // A level's lines are charged while its index is held: 100 two-point lines at one level.
        let one = [50.0];
        let marched = march_within(&s, &one, false, "dem", fit_cap).unwrap();
        let segs = marched.segs.first().cloned().unwrap_or_default();
        let lines_bytes = 100 * line_feature_bytes(2);
        let refuse = || "refused".to_string();
        let (lines, _) = polylines(&s, &segs, 0, &one, lines_bytes, &refuse).unwrap();
        assert_eq!(lines.len(), 100);
        assert_eq!(polylines(&s, &segs, 0, &one, lines_bytes - 1, &refuse).unwrap_err(), "refused");
    }

    #[test]
    fn cancel_is_looked_at_in_repeated_ridges() {
        use crate::control::Control;
        // A column of cells at the level between two columns below it: every square cuts it along
        // the same cells from opposite sides.
        let r = dem(3, 4, |c, _| if c == 1.0 { 10.0 } else { 0.0 });
        let s = surface(&r);
        let levels = [10.0];
        let segs = march_within(&s, &levels, false, "dem", 1000).unwrap().segs.remove(0);
        let counting = Control::cancelled_at_look(u64::MAX);
        let dupes = crate::run_under("Contour", &counting, || repeated_ridges(&s, &segs, 0, &levels)).unwrap();
        assert_eq!(dupes.len(), 3);
        assert!(counting.looked() >= 2, "looked {} times", counting.looked());
        // Cancelled before the sort (look 1) and after it (look 2).
        for look in [1, 2] {
            let cancel = Control::cancelled_at_look(look);
            let err = crate::run_under("Contour", &cancel, || repeated_ridges(&s, &segs, 0, &levels)).unwrap_err();
            assert!(err.contains("cancelled"), "look {look}: {err}");
        }
        // Enough ridge candidates to trigger the matching loop's paced cancel check.
        let many = vec![segs[0]; 300_000];
        let counting = Control::cancelled_at_look(u64::MAX);
        crate::run_under("Contour", &counting, || repeated_ridges(&s, &many, 0, &levels)).unwrap();
        assert!(counting.looked() >= 3, "expected matching loop look, got {}", counting.looked());
        let cancel = Control::cancelled_at_look(3);
        let err = crate::run_under("Contour", &cancel, || repeated_ridges(&s, &many, 0, &levels)).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        // Non-ridge segments take no sort-boundary checks on small levels.
        let non_ridge = [5.0];
        let segs5 = march_within(&s, &non_ridge, false, "dem", 1000).unwrap().segs.remove(0);
        let counting = Control::cancelled_at_look(u64::MAX);
        let dupes5 = crate::run_under("Contour", &counting, || repeated_ridges(&s, &segs5, 0, &non_ridge)).unwrap();
        assert!(dupes5.is_empty());
        assert_eq!(counting.looked(), 0);
    }

    #[test]
    fn a_long_narrow_raster_places_holes_through_the_big_index() {
        // 300 horizontal plateaus spanning the full width (5 cells), each with a pit inside:
        // every shell spans all grid columns (> GRID_CELLS_A_RING) and lands in `ShellGrid::big`.
        let height = 300 * 5;
        let r = dem(5, height, |c, row| {
            let (ci, ri) = (c as u32, row as u32);
            let local = ri % 5;
            if (1..=3).contains(&local) && !(local == 2 && ci == 2) { 10.0 } else { 0.0 }
        });
        let result = contour(&r, serde_json::json!({"levels": [5], "outputType": "Polygons"})).unwrap();
        assert_valid(&result);
        assert!(result.losses.is_empty(), "{:?}", result.losses);
        let got = bands(&result);
        assert_eq!(got.len(), 2);
        assert_eq!(got[1].2.len(), 300);
        assert!(got[1].2.iter().all(|p| p.len() == 2), "each plateau holds its pit");
        near(got.iter().map(|b| area(&b.2)).sum::<f64>(), 4.0 * f64::from(height - 1) * 100.0);
        // Verify directly on 300 full-width strips that every shell enters `big` and matches scan.
        let mut shells = Vec::new();
        let mut holes = Vec::new();
        for k in 0..300 {
            let y = f64::from(k) * 5.0;
            shells.push(rect([0.0, y, 4.0, y + 3.0]));
            holes.push(rect([1.5, y + 1.0, 2.5, y + 2.0]));
        }
        let by_size: Vec<usize> = (0..shells.len()).collect();
        let grid = ShellGrid::new(&shells, &by_size);
        assert_eq!(grid.big.entries.len(), 300);
        let mut pace = crate::control::Pace::default();
        assert_eq!(assign_holes(&shells, &holes, &mut pace).unwrap(), by_scanning(&shells, &holes));
    }

    #[test]
    fn big_index_matches_brute_force_on_generated_bounds() {
        let mut seed = 0x5EED_4355u64;
        let mut next = || -> f64 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 33) as f64) / ((1u64 << 31) as f64)
        };
        let mut entries = Vec::new();
        // Mix of wide horizontal strips, tall vertical strips, concentric boxes, and general boxes.
        for i in 0..240u32 {
            let bounds = match i % 4 {
                0 => {
                    let y = next() * 100.0;
                    [0.0, y, 100.0, y + 2.0 + next() * 6.0]
                }
                1 => {
                    let x = next() * 100.0;
                    [x, 0.0, x + 2.0 + next() * 6.0, 100.0]
                }
                2 => {
                    let d = 5.0 + next() * 45.0;
                    [50.0 - d, 50.0 - d, 50.0 + d, 50.0 + d]
                }
                _ => {
                    let (x, y) = (next() * 80.0, next() * 80.0);
                    [x, y, x + 5.0 + next() * 25.0, y + 5.0 + next() * 25.0]
                }
            };
            // Shuffle ranks relative to creation order.
            let rank = (i.wrapping_mul(73)) % 240;
            entries.push(BigEntry { bounds, rank });
        }
        let index = BigIndex::build(entries.clone());
        let mut stack = Vec::new();
        let mut pace = crate::control::Pace::default();
        for q in 0..200u32 {
            let (x, y) = (next() * 98.0, next() * 98.0);
            let target = [x, y, x + next() * 2.0, y + next() * 2.0];
            let limit = if q % 3 == 0 { 120 } else { u32::MAX };
            let mod_filter = (q % 5) + 1;
            let got = index.find_first(target, limit, &mut stack, &mut pace, |rank, _| Ok(rank % mod_filter == 0)).unwrap();
            let want = entries
                .iter()
                .filter(|e| e.rank < limit && bounds_contains(e.bounds, target) && e.rank % mod_filter == 0)
                .map(|e| e.rank)
                .min();
            assert_eq!(got, want, "query {q}: target={target:?}, limit={limit}");
        }
        // Pruning check: 200 disjoint horizontal strips only test the single matching strip.
        let strips: Vec<BigEntry> =
            (0..200u32).map(|k| BigEntry { bounds: [0.0, f64::from(k) * 10.0, 1000.0, f64::from(k) * 10.0 + 8.0], rank: k }).collect();
        let strip_index = BigIndex::build(strips);
        let mut tested = 0usize;
        let hit = strip_index
            .find_first([10.0, 732.0, 20.0, 735.0], u32::MAX, &mut stack, &mut pace, |_, _| {
                tested += 1;
                Ok(true)
            })
            .unwrap();
        assert_eq!(hit, Some(73));
        assert_eq!(tested, 1);
    }

    #[test]
    fn rings_that_collapse_in_world_coordinates_are_dropped_with_a_loss() {
        // Near 2^53 (ULP = 2), rows 1 and 2 have centres 2^53 + 1.5 and 2^53 + 2.5, which both
        // round to 2^53 + 2: band [10, 20] keeps 4 distinct X columns (>= 3 vertices) yet collapses
        // to zero area, while band [0, 10) spans 2^53 to 2^53 + 2 and stays valid.
        let origin_y = (1u64 << 53) as f64;
        let transform = GeoTransform { origin_x: 0.0, origin_y, pixel_width: 1.0, pixel_height: 1.0 };
        let values = vec![0.0, 0.0, 0.0, 0.0, 10.0, 10.0, 10.0, 10.0, 20.0, 20.0, 20.0, 20.0];
        let r = Raster::new("dem", 4, 3, vec![values], transform, Crs::Epsg(3857), None, ColorHint::Gray, "Float32").unwrap();
        let result = contour(&r, serde_json::json!({"levels": [10], "outputType": "Polygons"})).unwrap();
        assert_eq!(result.losses.iter().map(|l| l.code).collect::<Vec<_>>(), [LossCode::DroppedGeometry]);
        let got = bands(&result);
        assert_eq!(got.len(), 1, "collapsed band [10, 20] must not be written: {got:?}");
        assert_eq!((got[0].0, got[0].1), (0.0, 10.0));
        assert_valid(&result);
        // Huge origin on both axes with tiny cells: every cell centre rounds to (2^53, 2^53).
        let tiny = GeoTransform { origin_x: origin_y, origin_y, pixel_width: 0.01, pixel_height: -0.01 };
        let r2 = Raster::new(
            "dem",
            3,
            3,
            vec![vec![0.0, 1.0, 2.0, 0.0, 1.0, 2.0, 0.0, 1.0, 2.0]],
            tiny,
            Crs::Epsg(3857),
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        let err = contour(&r2, serde_json::json!({"levels": [1], "outputType": "Polygons"})).unwrap_err();
        assert!(err.contains("precision") && err.contains("collapsed"), "{err}");
        // Direct range-safe checks on `world_ring_collapses`.
        assert!(world_ring_collapses(&[
            Coord::new(0.5, origin_y),
            Coord::new(1.5, origin_y),
            Coord::new(2.5, origin_y),
            Coord::new(1.5, origin_y),
        ]));
        assert!(world_ring_collapses(&[Coord::new(0.0, 0.0), Coord::new(1.0, 3.0), Coord::new(2.0, 6.0)]));
        assert!(world_ring_collapses(&[Coord::new(0.0, 0.0), Coord::new(1.0, 1.0), Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)]));
        // Valid squares across extreme scales do not overflow or underflow.
        for scale in [1e155, 1e307, 1.0, 1e-170, 1e-320] {
            let sq = [Coord::new(-scale, -scale), Coord::new(scale, -scale), Coord::new(scale, scale), Coord::new(-scale, scale)];
            assert!(!world_ring_collapses(&sq), "scale {scale}");
        }
        assert!(!world_ring_collapses(&[
            Coord::new(origin_y, origin_y),
            Coord::new(origin_y + 2.0, origin_y),
            Coord::new(origin_y + 2.0, origin_y + 2.0),
            Coord::new(origin_y, origin_y + 2.0),
        ]));
    }

    #[test]
    fn march_cap_counts_vec_capacity_slack() {
        // Pre-allocated capacity counts even before items fill it.
        let mut pre: Vec<u64> = Vec::with_capacity(6);
        let mut held = pre.capacity();
        for i in 0..6 {
            push_within(&mut pre, i, &mut held, 6, "dem", "segments").unwrap();
        }
        assert_eq!(held, 6);
        assert!(push_within(&mut pre, 6, &mut held, 6, "dem", "segments").is_err());
        // Spare capacity left by doubling in one list counts against the shared cap.
        let (mut a, mut b): (Vec<u64>, Vec<u64>) = (Vec::new(), Vec::new());
        let mut held = 0;
        for i in 0..5 {
            push_within(&mut a, i, &mut held, 10, "dem", "segments").unwrap();
        }
        assert_eq!((a.len(), a.capacity(), held), (5, 8, 8));
        push_within(&mut b, 0, &mut held, 10, "dem", "segments").unwrap();
        push_within(&mut b, 1, &mut held, 10, "dem", "segments").unwrap();
        assert_eq!((b.len(), b.capacity(), held), (2, 2, 10));
        // Total len is 7 < 10, yet total capacity is 10 == cap, so the next push is refused.
        let err = push_within(&mut b, 2, &mut held, 10, "dem", "segments").unwrap_err();
        assert!(err.contains("more than 10 segments"), "{err}");
        // Growth near the cap reserves only the remaining room rather than overshooting by doubling.
        let mut c: Vec<u64> = Vec::new();
        let mut held = 0;
        for i in 0..6 {
            push_within(&mut c, i, &mut held, 6, "dem", "segments").unwrap();
        }
        assert_eq!((c.len(), c.capacity(), held), (6, 6, 6));
        assert!(push_within(&mut c, 6, &mut held, 6, "dem", "segments").is_err());
        // `lines_within` counts allocated capacity, not just length: 500 slots of 16 bytes and the
        // index of 10 segments (1,090) are 9,090 bytes, 285 records, where the length alone needs 40.
        let mut sparse: Vec<(u64, u64)> = Vec::with_capacity(500);
        sparse.extend((0..10).map(|i| (i, i + 1)));
        assert!(lines_within(std::slice::from_ref(&sparse), 284, "dem").is_err());
        assert!(lines_within(&[sparse], 285, "dem").is_ok());
    }

    struct WithMask<'a> {
        raster: &'a Raster,
        layer: &'a Dataset,
        sel: Vec<usize>,
    }

    impl Inputs for WithMask<'_> {
        fn dataset(&self, layer: &str) -> Option<&Dataset> {
            (layer == self.layer.name).then_some(self.layer)
        }
        fn selection(&self, layer: &str) -> &[usize] {
            if layer == self.layer.name { &self.sel } else { &[] }
        }
        fn raster(&self, layer: &str) -> Option<crate::RasterInput<'_>> {
            (layer == "dem").then_some(crate::RasterInput { raster: self.raster, path: None, embedded: None, header_only: false })
        }
    }

    fn rect_ring(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<Coord> {
        vec![Coord::new(x0, y0), Coord::new(x1, y0), Coord::new(x1, y1), Coord::new(x0, y1), Coord::new(x0, y0)]
    }

    fn mask_dataset(name: &str, crs: Crs, polys: Vec<Vec<Vec<Coord>>>) -> Dataset {
        let mut ds = Dataset::new(name, GeometryType::Polygon, vec![]);
        if crs != Crs::LonLat {
            ds.held_in = crs;
            ds.crs = Some(crs);
        }
        for poly in polys {
            ds.push_next(Some(Geometry::Polygon(vec![poly])), vec![]);
        }
        ds
    }

    fn contour_with_mask(r: &Raster, mask: &Dataset, sel: Vec<usize>, mut p: Json) -> Result<ToolResult, String> {
        p["input"] = Json::from("dem");
        p["mask"] = Json::from(mask.name.as_str());
        run(&WithMask { raster: r, layer: mask, sel }, &p)
    }

    #[test]
    fn shells_on_a_ramp_equal_sums_of_bands_and_share_line_vertices() {
        let r = dem(6, 5, |c, _| c * 10.0);
        let poly_res = contour(&r, serde_json::json!({"interval": 20, "outputType": "Polygons"})).unwrap();
        let shell_res = contour(&r, serde_json::json!({"interval": 20, "outputType": "Shells"})).unwrap();
        let line_res = contour(&r, serde_json::json!({"interval": 20})).unwrap();
        assert_valid(&shell_res);
        assert!(shell_res.losses.is_empty(), "{:?}", shell_res.losses);

        let ds = layer(&shell_res);
        assert_eq!((ds.name.as_str(), ds.geometry_type, ds.crs), ("dem_ContourShells", GeometryType::Polygon, Some(Crs::Epsg(32723))));
        assert!(shell_res.messages[0].contains("2 shell(s)"), "{:?}", shell_res.messages);
        assert!(!shell_res.messages[0].contains("lowest value"), "{:?}", shell_res.messages);

        let band_list = bands(&poly_res);
        let shell_list = bands(&shell_res);
        // Only levels in range: [20, 50], [40, 50] (no extra shell starting at lowest = 0).
        assert_eq!(shell_list.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(), [(20.0, 50.0), (40.0, 50.0)]);
        // The shell at the first level equals the sum of the bands from that level up, and so does each subsequent shell.
        for (i, sh) in shell_list.iter().enumerate() {
            let band_sum: f64 = band_list[i + 1..].iter().map(|b| area(&b.2)).sum();
            near(area(&sh.2), band_sum);
        }
        // Shell edges coincide with the line output's vertices at each level.
        for (level, pts) in lines(&line_res) {
            let sh = shell_list.iter().find(|s| s.0 == level).unwrap();
            let ring = &sh.2[0][0];
            for p in &pts {
                assert!(ring.contains(p), "{p:?} of line at {level} missing from shell");
            }
        }
        // A single level in range produces a single shell.
        let one_level = contour(&r, serde_json::json!({"levels": [25], "outputType": "Shells"})).unwrap();
        assert_eq!(bands(&one_level).iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(), [(25.0, 50.0)]);
        // A level at the maximum (50) with no square of four cells at 50 produces no feature, so
        // the number of shells equals the number of levels in range that have area.
        let top_only = contour(&r, serde_json::json!({"levels": [25, 50], "outputType": "Shells"})).unwrap();
        assert_eq!(bands(&top_only).iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(), [(25.0, 50.0)]);
        assert!(top_only.losses.is_empty(), "{:?}", top_only.losses);
        // No level in range is refused for Shells just as for Lines.
        let err = contour(&r, serde_json::json!({"levels": [900], "outputType": "Shells"})).unwrap_err();
        assert!(err.starts_with("no level falls between the lowest value, 0, and the highest, 50"), "{err}");
    }

    #[test]
    fn shells_on_a_cone_with_crater_nodata_and_z_factor() {
        // Cone with a crater in the middle: high ring at radius 5, low pit at centre.
        let r = dem(21, 21, |c, row| {
            let d = ((c - 10.0).powi(2) + (row - 10.0).powi(2)).sqrt();
            100.0 - 15.0 * (d - 5.0).abs()
        });
        let poly_res = contour(&r, serde_json::json!({"levels": [40, 60, 80], "outputType": "Polygons"})).unwrap();
        let shell_res = contour(&r, serde_json::json!({"levels": [40, 60, 80], "outputType": "Shells"})).unwrap();
        assert_valid(&shell_res);
        let band_list = bands(&poly_res);
        let shell_list = bands(&shell_res);
        // 3 levels in range -> 3 shells (Polygons has 4 bands including [lowest, 40)).
        assert_eq!(shell_list.len(), 3);
        assert_eq!(shell_list.len() + 1, band_list.len());
        for (i, sh) in shell_list.iter().enumerate() {
            let band_sum: f64 = band_list[i + 1..].iter().map(|b| area(&b.2)).sum();
            near(area(&sh.2), band_sum);
            assert_eq!(sh.0, band_list[i + 1].0);
            assert_eq!(sh.1, band_list.last().unwrap().1);
        }
        // The shell at 80 is a ring around the crater, so it has a hole in the middle.
        let ring80 = shell_list.iter().find(|s| s.0 == 80.0).unwrap();
        assert!(ring80.2.iter().any(|p| p.len() == 2), "shell at 80 should have crater hole");

        // zFactor scales ELEV_MIN and ELEV_MAX.
        let scaled = contour(&r, serde_json::json!({"levels": [120, 160], "zFactor": 2.0, "outputType": "Shells"})).unwrap();
        let scaled_shells = bands(&scaled);
        assert_eq!(scaled_shells.len(), 2);
        assert_eq!(scaled_shells[0].0, 120.0);
        assert_eq!(scaled_shells[1].0, 160.0);
        near(scaled_shells[0].1, band_list.last().unwrap().1 * 2.0);
        assert_valid(&scaled);

        // No-data hole is excluded from shells.
        let nodata = f64::from(NODATA);
        let holed = dem(10, 10, |c, row| if c == 5.0 && row == 5.0 { nodata } else { c * 10.0 });
        let holed_shells = contour(&holed, serde_json::json!({"levels": [30, 60], "outputType": "Shells"})).unwrap();
        assert_valid(&holed_shells);
        let holed_bands = contour(&holed, serde_json::json!({"levels": [30, 60], "outputType": "Polygons"})).unwrap();
        let hb = bands(&holed_bands);
        let hs = bands(&holed_shells);
        assert_eq!(hs.len(), 2);
        for (i, sh) in hs.iter().enumerate() {
            near(area(&sh.2), hb[i + 1..].iter().map(|b| area(&b.2)).sum::<f64>());
        }
    }

    #[test]
    fn shells_enforce_memory_cap() {
        let r = dem(12, 12, |c, _| c * 10.0);
        let s = surface(&r);
        let levels: Vec<f64> = (1..=100).map(f64::from).collect();
        let marched = march_within(&s, &levels, true, "dem", 100_000).unwrap();
        let mut out = Dataset::new(
            "out",
            GeometryType::Polygon,
            vec![Field::new("ELEV_MIN", FieldType::Double), Field::new("ELEV_MAX", FieldType::Double)],
        );
        // Tiny cap must refuse with MemoryBudgetExceeded rather than writing all 100 shells.
        let err = write_shells(&s, &levels, 110.0, &marched, None, 200, "dem", &mut out).unwrap_err();
        assert_eq!(rustgis_data::error::ErrorCode::from_message(&err), Some(rustgis_data::error::ErrorCode::MemoryBudgetExceeded));
    }

    #[test]
    fn mask_inside_valued_area_clips_bands_and_shells_without_notice() {
        // 10 × 10 ramp: cell centres x in [1005, 1095], y in [4905, 4995], z = col * 10 in [0, 90].
        let r = dem(10, 10, |c, _| c * 10.0);
        // Mask strictly inside valued area: x in [1020, 1070] (width 50), y in [4920, 4980] (height 60).
        // Mask area = 3000; z inside mask runs from 15 to 65.
        let mask = mask_dataset("study", Crs::Epsg(32723), vec![vec![rect_ring(1020.0, 4920.0, 1070.0, 4980.0)]]);
        let mask_area = 50.0 * 60.0;

        // Polygons (bands)
        let poly_res = contour_with_mask(&r, &mask, vec![], serde_json::json!({"interval": 20, "outputType": "Polygons"})).unwrap();
        assert_valid(&poly_res);
        assert!(poly_res.losses.is_empty(), "fully inside mask should emit no loss: {:?}", poly_res.losses);
        let got = bands(&poly_res);
        // Bands touching [15, 65]: [0, 20), [20, 40), [40, 60), [60, 80) -> 4 bands (band [80, 90] is outside mask).
        assert_eq!(got.iter().map(|b| (b.0, b.1)).collect::<Vec<_>>(), [(0.0, 20.0), (20.0, 40.0), (40.0, 60.0), (60.0, 80.0)]);
        let total_band_area: f64 = got.iter().map(|b| area(&b.2)).sum();
        assert!((total_band_area - mask_area).abs() < 1e-6, "band total {total_band_area} != mask {mask_area}");
        // Band [0, 20) covers x in [1020, 1025] (width 5 × height 60 = 300) and is closed along mask edge x = 1020.
        assert!((area(&got[0].2) - 5.0 * 60.0).abs() < 1e-6, "{}", area(&got[0].2));
        let ring0 = &got[0].2[0][0];
        assert_eq!(ring0.first(), ring0.last(), "clipped band ring must be closed");
        assert!(ring0.iter().any(|c| (c.x - 1020.0).abs() < 1e-6), "band must lie on mask left edge");
        assert!(ring0.iter().all(|c| c.x >= 1020.0 - 1e-6 && c.x <= 1070.0 + 1e-6 && c.y >= 4920.0 - 1e-6 && c.y <= 4980.0 + 1e-6));

        // Shells with same mask: one per level with area inside the mask (20, 40, 60; 80 is outside).
        let shell_res = contour_with_mask(&r, &mask, vec![], serde_json::json!({"interval": 20, "outputType": "Shells"})).unwrap();
        assert_valid(&shell_res);
        assert!(shell_res.losses.is_empty(), "{:?}", shell_res.losses);
        let sh = bands(&shell_res);
        assert_eq!(sh.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(), [(20.0, 90.0), (40.0, 90.0), (60.0, 90.0)]);
        // Each shell equals the sum of the clipped bands from its level up.
        for (i, s) in sh.iter().enumerate() {
            let expected: f64 = got[i + 1..].iter().map(|b| area(&b.2)).sum();
            assert!((area(&s.2) - expected).abs() < 1e-6, "shell {i}: {} != {expected}", area(&s.2));
        }
    }

    #[test]
    fn mask_equal_to_valued_area_gives_no_coverage_notice() {
        // LV95 (EPSG:2056) raster with 25 m cells (625 m² each) around (2_600_000, 1_200_000),
        // matching realistic projected coordinates where overlay / CRS round-trip introduces ~1 m²
        // rounding on a ~706,875 m² valued area.
        let transform = GeoTransform { origin_x: 2_600_000.0, origin_y: 1_200_000.0, pixel_width: 25.0, pixel_height: -25.0 };
        let values: Vec<f32> = (0..30).flat_map(|row| (0..40).map(move |col| 410.0 + (col as f32) * 5.0 + (row as f32) * 2.0)).collect();
        let r = Raster::new("dem", 40, 30, vec![values], transform, Crs::Epsg(2056), Some(f64::from(NODATA)), ColorHint::Gray, "Float32")
            .unwrap();

        // 1. Mask built from all bands of a Polygons run (union equals the whole valued area).
        let poly_res = contour(&r, serde_json::json!({"levels": [500, 560], "outputType": "Polygons"})).unwrap();
        let poly_mask = layer(&poly_res);
        for output in ["Lines", "Polygons", "Shells"] {
            let res = contour_with_mask(&r, poly_mask, vec![], serde_json::json!({"levels": [500], "outputType": output})).unwrap();
            assert_valid(&res);
            assert!(res.losses.is_empty(), "{output} with polygon-union mask emitted unexpected loss: {:?}", res.losses);
        }

        // 2. The same valued-area mask round-tripped through WGS 84 LonLat (introducing sub-cell
        // chord/projection rounding along the 975 m × 725 m boundary) still gives no notice.
        let to_ll = Crs::Epsg(2056).transformer().unwrap();
        let mut ll_mask = Dataset::new("valued_ll", GeometryType::Polygon, vec![]);
        for row in 0..poly_mask.features.len() {
            if let Some(Geometry::Polygon(parts)) = poly_mask.features.geometry(row).as_deref() {
                let ll_parts: Vec<Vec<Vec<Coord>>> = parts
                    .iter()
                    .map(|rings| rings.iter().map(|ring| ring.iter().map(|&c| to_ll.to_lonlat(c).unwrap()).collect()).collect())
                    .collect();
                ll_mask.push_next(Some(Geometry::Polygon(ll_parts)), vec![]);
            }
        }
        let ll_res = contour_with_mask(&r, &ll_mask, vec![], serde_json::json!({"levels": [500], "outputType": "Shells"})).unwrap();
        assert_valid(&ll_res);
        assert!(ll_res.losses.is_empty(), "round-tripped valued-area mask emitted unexpected loss: {:?}", ll_res.losses);

        // 3. A shell from a previous Shells run used directly as the mask gives no notice.
        let prev_shells = contour(&r, serde_json::json!({"levels": [450], "outputType": "Shells"})).unwrap();
        let sh_res =
            contour_with_mask(&r, layer(&prev_shells), vec![], serde_json::json!({"levels": [500], "outputType": "Shells"})).unwrap();
        assert_valid(&sh_res);
        assert!(sh_res.losses.is_empty(), "shell mask emitted unexpected loss: {:?}", sh_res.losses);

        // 4. Boundary check on a 6 × 5 ramp (10 × 10 m cells = 100 m², 1% tolerance = 1 m²):
        // 0.5 m² overhang (0.5% of a cell) emits no loss; 5 m² overhang (5% of a cell) does.
        let ramp = dem(6, 5, |c, _| c * 10.0);
        // Valued area: x in [1005, 1055], y in [4955, 4995] (height 40).
        // Overhang 0.0125 m on the right -> 0.0125 × 40 = 0.5 m² <= 1 m² -> no loss.
        let sliver = mask_dataset("sliver", Crs::Epsg(32723), vec![vec![rect_ring(1005.0, 4955.0, 1055.0125, 4995.0)]]);
        let sliver_res = contour_with_mask(&ramp, &sliver, vec![], serde_json::json!({"levels": [20], "outputType": "Polygons"})).unwrap();
        assert!(sliver_res.losses.is_empty(), "sub-tolerance sliver should emit no loss: {:?}", sliver_res.losses);
        // Overhang 0.125 m on the right -> 0.125 × 40 = 5 m² > 1 m² -> emits DroppedMaskCoverage.
        let real_gap = mask_dataset("gap", Crs::Epsg(32723), vec![vec![rect_ring(1005.0, 4955.0, 1055.125, 4995.0)]]);
        let gap_res = contour_with_mask(&ramp, &real_gap, vec![], serde_json::json!({"levels": [20], "outputType": "Polygons"})).unwrap();
        let cov: Vec<_> = gap_res.losses.iter().filter(|l| l.code == LossCode::DroppedMaskCoverage).collect();
        assert_eq!(cov.len(), 1, "real overhang > 1% of a cell must report loss: {:?}", gap_res.losses);
        assert!(cov[0].text.contains("5 of 2005 m² in EPSG:32723"), "{}", cov[0].text);
    }

    #[test]
    fn mask_reaching_past_valued_area_reports_dropped_mask_coverage() {
        // 6 × 5 ramp: valid cell-centre area is x in [1005, 1055] (width 50), y in [4955, 4995] (height 40) -> area 2000 m².
        let r = dem(6, 5, |c, _| c * 10.0);
        // Mask covers x in [1005, 1080] (width 75), y in [4955, 4995] (height 40) -> mask area 3000 m², uncovered 1000 m² (33.3%).
        let mask = mask_dataset("wide", Crs::Epsg(32723), vec![vec![rect_ring(1005.0, 4955.0, 1080.0, 4995.0)]]);
        let res = contour_with_mask(&r, &mask, vec![], serde_json::json!({"interval": 20, "outputType": "Polygons"})).unwrap();
        assert_valid(&res);
        assert!((bands(&res).iter().map(|b| area(&b.2)).sum::<f64>() - 2000.0).abs() < 1e-6);
        let cov: Vec<_> = res.losses.iter().filter(|l| l.code == LossCode::DroppedMaskCoverage).collect();
        assert_eq!(cov.len(), 1, "{:?}", res.losses);
        assert!(cov[0].text.contains("33.3%") && cov[0].text.contains("1000 of 3000 m² in EPSG:32723"), "{}", cov[0].text);

        // No-data hole inside a mask that stays inside the raster's outer edge also reports coverage loss.
        let nodata = f64::from(NODATA);
        // 10 × 10 grid with a single no-data cell at (5, 5): knocks out 4 squares = 400 m² area.
        let holed = dem(10, 10, |c, row| if c == 5.0 && row == 5.0 { nodata } else { c * 10.0 });
        // Mask x in [1025, 1075] (width 50), y in [4925, 4975] (height 50) -> area 2500 m², contains the 4 no-data squares (400 = 16.0%).
        let hole_mask = mask_dataset("over_hole", Crs::Epsg(32723), vec![vec![rect_ring(1025.0, 4925.0, 1075.0, 4975.0)]]);
        let hole_res = contour_with_mask(&holed, &hole_mask, vec![], serde_json::json!({"interval": 20, "outputType": "Shells"})).unwrap();
        assert_valid(&hole_res);
        let cov2: Vec<_> = hole_res.losses.iter().filter(|l| l.code == LossCode::DroppedMaskCoverage).collect();
        assert_eq!(cov2.len(), 1, "{:?}", hole_res.losses);
        assert!(cov2[0].text.contains("16.0%") && cov2[0].text.contains("400 of 2500 m² in EPSG:32723"), "{}", cov2[0].text);

        // Geographic raster (EPSG:4326) reports uncovered area in square degrees.
        let geo_tf = GeoTransform { origin_x: 10.0, origin_y: 47.0, pixel_width: 0.1, pixel_height: -0.1 };
        let geo_vals: Vec<f32> = (0..25).map(|i| (i % 5) as f32 * 10.0).collect();
        let geo_r = Raster::new("dem", 5, 5, vec![geo_vals], geo_tf, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        // Valued area: x in [10.05, 10.45] (0.4°), y in [46.55, 46.95] (0.4°) -> 0.16 sq deg.
        // Mask: x in [10.05, 10.55] (0.5°), y in [46.55, 46.95] (0.4°) -> 0.2 sq deg, uncovered 0.04 (20.0%).
        let geo_mask = mask_dataset("geo_wide", Crs::LonLat, vec![vec![rect_ring(10.05, 46.55, 10.55, 46.95)]]);
        let geo_res = contour_with_mask(&geo_r, &geo_mask, vec![], serde_json::json!({"levels": [20], "outputType": "Shells"})).unwrap();
        let geo_cov: Vec<_> = geo_res.losses.iter().filter(|l| l.code == LossCode::DroppedMaskCoverage).collect();
        assert_eq!(geo_cov.len(), 1, "{:?}", geo_res.losses);
        assert!(
            geo_cov[0].text.contains("20.0%") && geo_cov[0].text.contains("0.04 of 0.2 square degrees in EPSG:4326"),
            "{}",
            geo_cov[0].text
        );

        // US survey feet raster (EPSG:2263) reports square US survey feet; international feet (EPSG:2913) reports ft².
        for (epsg, unit_text) in [(2263u16, "square US survey feet"), (2913u16, "ft²")] {
            let ft_crs = Crs::Epsg(epsg);
            let ft_tf = GeoTransform { origin_x: 1_000_000.0, origin_y: 200_000.0, pixel_width: 10.0, pixel_height: -10.0 };
            let ft_vals: Vec<f32> = (0..30).map(|i| (i % 6) as f32 * 10.0).collect();
            let ft_r = Raster::new("dem", 6, 5, vec![ft_vals], ft_tf, ft_crs, None, ColorHint::Gray, "Float32").unwrap();
            let ft_mask = mask_dataset("ft_wide", ft_crs, vec![vec![rect_ring(1_000_005.0, 199_955.0, 1_000_080.0, 199_995.0)]]);
            let ft_res = contour_with_mask(&ft_r, &ft_mask, vec![], serde_json::json!({"levels": [20], "outputType": "Shells"})).unwrap();
            let ft_cov: Vec<_> = ft_res.losses.iter().filter(|l| l.code == LossCode::DroppedMaskCoverage).collect();
            assert_eq!(ft_cov.len(), 1, "{epsg}: {:?}", ft_res.losses);
            assert!(ft_cov[0].text.contains(&format!("1000 of 3000 {unit_text} in EPSG:{epsg}")), "{epsg}: {}", ft_cov[0].text);
        }
    }

    #[test]
    fn mask_clips_contour_lines_at_boundary() {
        // 10 × 10 ramp: z = col * 10, lines at 20, 40, 60 run vertically at x = 1025, 1045, 1065 from y = 4905 to 4995.
        let r = dem(10, 10, |c, _| c * 10.0);
        // Mask x in [1015, 1055], y in [4920, 4970]: includes lines 20 and 40 (clipped to y in [4920, 4970]), excludes line 60.
        let mask = mask_dataset("box", Crs::Epsg(32723), vec![vec![rect_ring(1015.0, 4920.0, 1055.0, 4970.0)]]);
        let res = contour_with_mask(&r, &mask, vec![], serde_json::json!({"levels": [20, 40, 60]})).unwrap();
        assert_valid(&res);
        assert!(res.losses.is_empty(), "{:?}", res.losses);
        let got = lines(&res);
        assert_eq!(got.iter().map(|l| l.0).collect::<Vec<_>>(), [20.0, 40.0]);
        for (level, pts) in &got {
            let expected_x = centre(level / 10.0, 0.0).0;
            for p in pts {
                assert!((p.x - expected_x).abs() < 1e-6, "{p:?}");
                assert!(p.y >= 4920.0 - 1e-6 && p.y <= 4970.0 + 1e-6, "{p:?}");
            }
            let min_y = pts.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
            let max_y = pts.iter().map(|p| p.y).fold(f64::NEG_INFINITY, f64::max);
            assert!((min_y - 4920.0).abs() < 1e-6 && (max_y - 4970.0).abs() < 1e-6, "line {level} not cut to mask: {min_y}..{max_y}");
        }
        // Closed contour loop partially cut by mask produces open arc(s) ending on the mask boundary.
        let cone = dem(21, 21, |c, row| 100.0 - 10.0 * ((c - 10.0).powi(2) + (row - 10.0).powi(2)).sqrt());
        let (cx, cy) = centre(10.0, 10.0);
        // Right half of the cone only: cuts closed circle of radius 40 (level 60) in half.
        let half = mask_dataset("half", Crs::Epsg(32723), vec![vec![rect_ring(cx, cy - 80.0, cx + 80.0, cy + 80.0)]]);
        let cut_cone = contour_with_mask(&cone, &half, vec![], serde_json::json!({"levels": [60]})).unwrap();
        assert_valid(&cut_cone);
        let arcs = lines(&cut_cone);
        assert!(!arcs.is_empty());
        for (_, pts) in &arcs {
            assert!(pts.iter().all(|p| p.x >= cx - 1e-5), "vertex outside mask: {pts:?}");
            // Cut arc is open and starts/ends on x == cx.
            assert!((pts.first().unwrap().x - cx).abs() < 1e-5 && (pts.last().unwrap().x - cx).abs() < 1e-5, "{pts:?}");
        }
    }

    #[test]
    fn mask_refuses_non_polygon_hostile_param_and_non_overlapping() {
        let r = dem(6, 5, |c, _| c * 10.0);
        // Point layer as mask -> refused.
        let mut pts = Dataset::new("pts", GeometryType::Point, vec![]);
        pts.push_next(Some(Geometry::Point(Coord::new(1020.0, 4970.0))), vec![]);
        let err = contour_with_mask(&r, &pts, vec![], serde_json::json!({"interval": 20})).unwrap_err();
        assert!(err.contains("Point") && err.contains("polygon"), "{err}");

        // Line layer as mask -> refused.
        let mut lns = Dataset::new("lns", GeometryType::Polyline, vec![]);
        lns.push_next(Some(Geometry::Line(vec![vec![Coord::new(1010.0, 4970.0), Coord::new(1040.0, 4970.0)]])), vec![]);
        let err = contour_with_mask(&r, &lns, vec![], serde_json::json!({"interval": 20})).unwrap_err();
        assert!(err.contains("Polyline") && err.contains("polygon"), "{err}");

        // Hostile non-string mask param -> refused.
        let err = contour(&r, serde_json::json!({"interval": 20, "mask": 42})).unwrap_err();
        assert!(err.contains("mask must be"), "{err}");

        // Mask completely outside the raster -> refused for Lines, Polygons, and Shells.
        let far = mask_dataset("far", Crs::Epsg(32723), vec![vec![rect_ring(5000.0, 5000.0, 5100.0, 5100.0)]]);
        for output in ["Lines", "Polygons", "Shells"] {
            let err = contour_with_mask(&r, &far, vec![], serde_json::json!({"interval": 20, "outputType": output})).unwrap_err();
            assert!(err.contains("does not cover"), "{output}: {err}");
        }

        // Mask inside raster where no contour line passes -> refused for Lines.
        let flat_zone = mask_dataset("between", Crs::Epsg(32723), vec![vec![rect_ring(1006.0, 4960.0, 1014.0, 4990.0)]]);
        let err = contour_with_mask(&r, &flat_zone, vec![], serde_json::json!({"levels": [30]})).unwrap_err();
        assert!(err.contains("cut no line") && err.contains("between"), "{err}");
    }

    #[test]
    fn mask_in_another_crs_is_reprojected_to_raster_crs() {
        // Raster in UTM 23S around (600_000, 7_750_000): valid area x in [600_015, 600_285], y in [7_749_715, 7_749_985].
        let transform = GeoTransform { origin_x: 600_000.0, origin_y: 7_750_000.0, pixel_width: 30.0, pixel_height: -30.0 };
        let values: Vec<f32> = (0..100).map(|i| (i % 10) as f32 * 10.0).collect();
        let r = Raster::new("dem", 10, 10, vec![values], transform, Crs::Epsg(32723), None, ColorHint::Gray, "Float32").unwrap();

        // Build the mask in WGS 84 LonLat by transforming UTM corners inside the raster's valued area.
        let utm_corners = rect_ring(600_060.0, 7_749_760.0, 600_240.0, 7_749_940.0);
        let to_ll = Crs::Epsg(32723).transformer().unwrap();
        let ll_ring: Vec<Coord> = utm_corners.iter().map(|&c| to_ll.to_lonlat(c).unwrap()).collect();
        let ll_mask = mask_dataset("study_ll", Crs::LonLat, vec![vec![ll_ring]]);

        let res = contour_with_mask(&r, &ll_mask, vec![], serde_json::json!({"interval": 25, "outputType": "Polygons"})).unwrap();
        assert_valid(&res);
        assert!(res.losses.is_empty(), "{:?}", res.losses);
        let ds = layer(&res);
        assert_eq!((ds.crs, ds.held_in), (Some(Crs::Epsg(32723)), Crs::Epsg(32723)));
        let total: f64 = bands(&res).iter().map(|b| area(&b.2)).sum();
        // 180 m × 180 m = 32,400 m² (tiny difference from straight-segment reprojection across 180 m is < 1 m²).
        assert!((total - 180.0 * 180.0).abs() < 1.0, "reprojected band area {total} != 32400");

        // Also test a mask held in another projected CRS (EPSG:3857 Web Mercator) clipping the UTM 23S raster.
        let to_wm = Crs::Epsg(32723).to(Crs::WebMercator).unwrap();
        let wm_ring: Vec<Coord> = utm_corners.iter().map(|&c| to_wm.point(c).unwrap()).collect();
        let wm_mask = mask_dataset("study_wm", Crs::WebMercator, vec![vec![wm_ring]]);
        let wm_res = contour_with_mask(&r, &wm_mask, vec![], serde_json::json!({"interval": 25, "outputType": "Shells"})).unwrap();
        assert_valid(&wm_res);
        assert!(wm_res.losses.is_empty(), "{:?}", wm_res.losses);
        let wm_shells = bands(&wm_res);
        // First level in range is 25 (x = 600_090): clipped to [600_060, 600_240] × [7_749_760, 7_749_940] -> 150 m × 180 m = 27,000 m².
        assert_eq!(wm_shells[0].0, 25.0);
        assert!((area(&wm_shells[0].2) - 150.0 * 180.0).abs() < 1.0, "{}", area(&wm_shells[0].2));
    }

    #[test]
    fn mask_honours_selection() {
        let r = dem(10, 10, |c, _| c * 10.0);
        // Two disjoint rectangles in the mask layer: feature 0 area 400, feature 1 area 900.
        let mask = mask_dataset(
            "two",
            Crs::Epsg(32723),
            vec![vec![rect_ring(1010.0, 4960.0, 1030.0, 4980.0)], vec![rect_ring(1050.0, 4920.0, 1080.0, 4950.0)]],
        );
        // Select only feature 0 -> total band area must be 400, not 1300.
        let res = contour_with_mask(&r, &mask, vec![0], serde_json::json!({"interval": 20, "outputType": "Polygons"})).unwrap();
        assert_valid(&res);
        assert!(res.losses.is_empty(), "{:?}", res.losses);
        assert!((bands(&res).iter().map(|b| area(&b.2)).sum::<f64>() - 400.0).abs() < 1e-6);
    }

    #[test]
    fn mask_empty_feature_emits_dropped_feature_loss_and_clean_mask_emits_none() {
        let r = dem(10, 10, |c, _| c * 10.0);
        let mut with_empty = mask_dataset("mixed", Crs::Epsg(32723), vec![vec![rect_ring(1020.0, 4920.0, 1070.0, 4980.0)]]);
        with_empty.push_next(None, vec![]);
        let res = contour_with_mask(&r, &with_empty, vec![], serde_json::json!({"interval": 20, "outputType": "Shells"})).unwrap();
        assert_valid(&res);
        let dropped: Vec<_> = res.losses.iter().filter(|l| l.code == LossCode::DroppedFeature).collect();
        assert_eq!(dropped.len(), 1, "{:?}", res.losses);
        assert!(dropped[0].text.contains("1 feature(s) of mask 'mixed'"), "{}", dropped[0].text);

        let clean = mask_dataset("clean", Crs::Epsg(32723), vec![vec![rect_ring(1020.0, 4920.0, 1070.0, 4980.0)]]);
        let clean_res = contour_with_mask(&r, &clean, vec![], serde_json::json!({"interval": 20, "outputType": "Shells"})).unwrap();
        assert!(clean_res.losses.is_empty(), "{:?}", clean_res.losses);
    }

    #[test]
    fn geo_converters_count_dropped_non_finite_and_degenerate_parts() {
        let good_ring = geo::LineString::new(vec![
            geo::Coord { x: 0.0, y: 0.0 },
            geo::Coord { x: 10.0, y: 0.0 },
            geo::Coord { x: 10.0, y: 10.0 },
            geo::Coord { x: 0.0, y: 0.0 },
        ]);
        let bad_ring = geo::LineString::new(vec![
            geo::Coord { x: f64::NAN, y: 0.0 },
            geo::Coord { x: 1.0, y: 0.0 },
            geo::Coord { x: 1.0, y: 1.0 },
            geo::Coord { x: f64::NAN, y: 0.0 },
        ]);
        let collapsed_hole = geo::LineString::new(vec![geo::Coord { x: 2.0, y: 2.0 }, geo::Coord { x: 2.0, y: 2.0 }]);
        let clean_mp = geo::MultiPolygon::new(vec![geo::Polygon::new(good_ring.clone(), Vec::new())]);
        let (clean_polys, clean_dropped) = geo_to_polys(&clean_mp);
        assert_eq!((clean_polys.len(), clean_dropped), (1, 0));

        let mixed_mp =
            geo::MultiPolygon::new(vec![geo::Polygon::new(good_ring, vec![collapsed_hole]), geo::Polygon::new(bad_ring, Vec::new())]);
        let (polys, dropped) = geo_to_polys(&mixed_mp);
        assert_eq!((polys.len(), dropped), (1, 2));

        let clean_mls =
            geo::MultiLineString::new(vec![geo::LineString::new(vec![geo::Coord { x: 0.0, y: 0.0 }, geo::Coord { x: 5.0, y: 5.0 }])]);
        let (clean_lines, clean_line_dropped) = geo_to_lines(&clean_mls);
        assert_eq!((clean_lines.len(), clean_line_dropped), (1, 0));

        let mixed_mls = geo::MultiLineString::new(vec![
            geo::LineString::new(vec![geo::Coord { x: 0.0, y: 0.0 }, geo::Coord { x: 5.0, y: 5.0 }]),
            geo::LineString::new(vec![geo::Coord { x: 1.0, y: 1.0 }, geo::Coord { x: 1.0, y: 1.0 }]),
            geo::LineString::new(vec![geo::Coord { x: 0.0, y: f64::INFINITY }, geo::Coord { x: 1.0, y: 1.0 }]),
        ]);
        let (lines_out, line_dropped) = geo_to_lines(&mixed_mls);
        assert_eq!((lines_out.len(), line_dropped), (1, 2));
    }

    #[test]
    fn mask_union_complexity_refuses_crossing_grid_and_accepts_disjoint_grid() {
        let strip = |x0: f64, y0: f64, x1: f64, y1: f64| {
            geo::Polygon::new(
                geo::LineString::new(vec![
                    geo::Coord { x: x0, y: y0 },
                    geo::Coord { x: x1, y: y0 },
                    geo::Coord { x: x1, y: y1 },
                    geo::Coord { x: x0, y: y1 },
                    geo::Coord { x: x0, y: y0 },
                ]),
                Vec::new(),
            )
        };
        // 40 horizontal + 40 vertical strips -> 80 × 80 = 6,400 crossings, 400 coords total.
        let mut crossing = Vec::with_capacity(80);
        for i in 0..40 {
            let p = f64::from(i) * 2.0;
            crossing.push(strip(0.0, p, 100.0, p + 1.0));
            crossing.push(strip(p, 0.0, p + 1.0, 100.0));
        }
        // Budget allows ~1,000 crossings (~200 KB) but refuses 6,400 crossings before union_all_fine.
        let budget = 200_000;
        let est = 400 * (size_of::<Coord>() * 2) as u64;
        let err = check_mask_union_complexity(&crossing, est, budget, "dem", 1_000).unwrap_err();
        assert_eq!(rustgis_data::error::ErrorCode::from_message(&err), Some(rustgis_data::error::ErrorCode::MemoryBudgetExceeded));

        // 80 disjoint squares in an 8 × 10 grid (same 400 coords, 0 crossings) pass under the same budget.
        let mut disjoint = Vec::with_capacity(80);
        for r in 0..8 {
            for c in 0..10 {
                let (x, y) = (f64::from(c) * 2.0, f64::from(r) * 2.0);
                disjoint.push(strip(x, y, x + 1.0, y + 1.0));
            }
        }
        assert!(check_mask_union_complexity(&disjoint, est, budget, "dem", 1_000).is_ok());
    }

    #[test]
    fn mask_coverage_check_enforces_budget_when_nodata_is_present() {
        let nodata = f64::from(NODATA);
        let r = dem(12, 12, |c, row| if c == 5.0 && row == 5.0 { nodata } else { c * 10.0 });
        let s = surface(&r);
        let levels = vec![20.0, 60.0];
        let marched = march_within(&s, &levels, true, "dem", 100_000).unwrap();
        assert!(marched.unusable > 0);
        let mask_ds = mask_dataset("study", Crs::Epsg(32723), vec![vec![rect_ring(1020.0, 4920.0, 1080.0, 4980.0)]]);
        let inp = WithMask { raster: &r, layer: &mask_ds, sel: vec![] };
        let (prepared, _) = prepare_mask(&inp, &serde_json::json!({"mask": "study"}), &r, 10_000_000, "dem", 100_000).unwrap().unwrap();
        let (first, last) = (r.transform.to_world(0.5, 0.5), r.transform.to_world(11.5, 11.5));
        // Tiny budget must refuse the border trace for coverage check rather than allocating past it.
        let err =
            check_mask_coverage(&s, first, last, &marched, &prepared, Kind::Shells, 0, "dem", 5, 5 * POLYGON_RECORD_BYTES).unwrap_err();
        assert_eq!(rustgis_data::error::ErrorCode::from_message(&err), Some(rustgis_data::error::ErrorCode::MemoryBudgetExceeded));
    }

    #[test]
    fn dedup_projected_polys_collapses_rotated_and_reversed_copies() {
        let base = geo::Polygon::new(
            geo::LineString::new(vec![
                geo::Coord { x: 0.0, y: 0.0 },
                geo::Coord { x: 10.0, y: 0.0 },
                geo::Coord { x: 10.0, y: 10.0 },
                geo::Coord { x: 0.0, y: 10.0 },
                geo::Coord { x: 0.0, y: 0.0 },
            ]),
            Vec::new(),
        );
        let rotated = geo::Polygon::new(
            geo::LineString::new(vec![
                geo::Coord { x: 10.0, y: 10.0 },
                geo::Coord { x: 0.0, y: 10.0 },
                geo::Coord { x: 0.0, y: 0.0 },
                geo::Coord { x: 10.0, y: 0.0 },
                geo::Coord { x: 10.0, y: 10.0 },
            ]),
            Vec::new(),
        );
        let reversed = geo::Polygon::new(
            geo::LineString::new(vec![
                geo::Coord { x: 0.0, y: 0.0 },
                geo::Coord { x: 0.0, y: 10.0 },
                geo::Coord { x: 10.0, y: 10.0 },
                geo::Coord { x: 10.0, y: 0.0 },
                geo::Coord { x: 0.0, y: 0.0 },
            ]),
            Vec::new(),
        );
        let other = geo::Polygon::new(
            geo::LineString::new(vec![
                geo::Coord { x: 20.0, y: 0.0 },
                geo::Coord { x: 30.0, y: 0.0 },
                geo::Coord { x: 30.0, y: 10.0 },
                geo::Coord { x: 20.0, y: 10.0 },
                geo::Coord { x: 20.0, y: 0.0 },
            ]),
            Vec::new(),
        );
        let deduped = dedup_projected_polys(vec![base.clone(), rotated, reversed, base, other]).unwrap();
        assert_eq!(deduped.len(), 2);
    }

    #[test]
    fn mask_zero_area_part_emits_dropped_geometry_while_keeping_valid_part() {
        let r = dem(10, 10, |c, _| c * 10.0);
        let collinear =
            vec![Coord::new(1020.0, 4920.0), Coord::new(1040.0, 4920.0), Coord::new(1060.0, 4920.0), Coord::new(1020.0, 4920.0)];
        let valid = rect_ring(1020.0, 4920.0, 1070.0, 4980.0);
        // Multipart feature containing one valid rectangle and one collinear zero-area ring.
        let mut mixed = Dataset::new("mixed_parts", GeometryType::Polygon, vec![]);
        mixed.held_in = Crs::Epsg(32723);
        mixed.crs = Some(Crs::Epsg(32723));
        mixed.push_next(Some(Geometry::Polygon(vec![vec![valid], vec![collinear.clone()]])), vec![]);
        let res = contour_with_mask(&r, &mixed, vec![], serde_json::json!({"interval": 20, "outputType": "Shells"})).unwrap();
        assert_valid(&res);
        let dropped: Vec<_> = res.losses.iter().filter(|l| l.code == LossCode::DroppedGeometry).collect();
        assert_eq!(dropped.len(), 1, "{:?}", res.losses);
        assert!(dropped[0].text.contains("1 polygon part(s) of mask 'mixed_parts' had no area"), "{}", dropped[0].text);

        // A mask whose only part is collinear still fails with "covers no area".
        let only_flat = mask_dataset("only_flat", Crs::Epsg(32723), vec![vec![collinear]]);
        let err = contour_with_mask(&r, &only_flat, vec![], serde_json::json!({"interval": 20, "outputType": "Shells"})).unwrap_err();
        assert!(err.contains("covers no area"), "{err}");
    }

    #[test]
    fn cross_input_overlay_complexity_refuses_orthogonal_strips_before_clip() {
        let strip = |x0: f64, y0: f64, x1: f64, y1: f64| {
            geo::Polygon::new(
                geo::LineString::new(vec![
                    geo::Coord { x: x0, y: y0 },
                    geo::Coord { x: x1, y: y0 },
                    geo::Coord { x: x1, y: y1 },
                    geo::Coord { x: x0, y: y1 },
                    geo::Coord { x: x0, y: y0 },
                ]),
                Vec::new(),
            )
        };
        // 40 disjoint horizontal mask strips (0 self-crossings) vs 40 disjoint vertical subject strips -> 6,400 cross-intersections.
        let mut mask_strips = Vec::with_capacity(40);
        let mut subj_strips = Vec::with_capacity(40);
        let mut subj_lines = Vec::with_capacity(40);
        for i in 0..40 {
            let p = f64::from(i) * 2.0;
            mask_strips.push(strip(0.0, p, 100.0, p + 1.0));
            subj_strips.push(strip(p, 0.0, p + 1.0, 100.0));
            subj_lines.push(geo::LineString::new(vec![geo::Coord { x: p + 0.5, y: 0.0 }, geo::Coord { x: p + 0.5, y: 100.0 }]));
        }
        // Budget allows ~500 crossings but refuses 6,400 polygon crossings and 3,200 line crossings before overlay.
        let budget = 150_000;
        let err = check_cross_poly_complexity(&subj_strips, &mask_strips, 20_000, budget, "dem", 1_000).unwrap_err();
        assert_eq!(rustgis_data::error::ErrorCode::from_message(&err), Some(rustgis_data::error::ErrorCode::MemoryBudgetExceeded));
        let err_l = check_cross_line_complexity(&subj_lines, &mask_strips, 20_000, budget, "dem", 1_000).unwrap_err();
        assert_eq!(rustgis_data::error::ErrorCode::from_message(&err_l), Some(rustgis_data::error::ErrorCode::MemoryBudgetExceeded));

        // Parallel disjoint horizontal strips (0 cross-intersections) pass under the same budget.
        let parallel: Vec<_> = (0..40).map(|i| strip(0.0, f64::from(i) * 2.0 + 1.2, 100.0, f64::from(i) * 2.0 + 1.8)).collect();
        assert!(check_cross_poly_complexity(&parallel, &mask_strips, 20_000, budget, "dem", 1_000).is_ok());
    }

    #[test]
    fn clip_lines_to_mask_keeps_thin_fragment_despite_distant_mask_part() {
        let big = geo::Polygon::new(
            geo::LineString::new(vec![
                geo::Coord { x: 0.0, y: 0.0 },
                geo::Coord { x: 20.0, y: 0.0 },
                geo::Coord { x: 20.0, y: 1.0 },
                geo::Coord { x: 0.0, y: 1.0 },
                geo::Coord { x: 0.0, y: 0.0 },
            ]),
            Vec::new(),
        );
        let thin = geo::Polygon::new(
            geo::LineString::new(vec![
                geo::Coord { x: 0.0, y: 5.0 },
                geo::Coord { x: 20.0, y: 5.0 },
                geo::Coord { x: 20.0, y: 5.001 },
                geo::Coord { x: 0.0, y: 5.001 },
                geo::Coord { x: 0.0, y: 5.0 },
            ]),
            Vec::new(),
        );
        let far = geo::Polygon::new(
            geo::LineString::new(vec![
                geo::Coord { x: 9_000_000.0, y: 0.0 },
                geo::Coord { x: 9_000_010.0, y: 0.0 },
                geo::Coord { x: 9_000_010.0, y: 10.0 },
                geo::Coord { x: 9_000_000.0, y: 10.0 },
                geo::Coord { x: 9_000_000.0, y: 0.0 },
            ]),
            Vec::new(),
        );
        let poly = geo::MultiPolygon::new(vec![big, thin, far]);
        let mask = PreparedMask {
            name: "wide",
            extent: Extent { min_x: -1.0, min_y: -1.0, max_x: 9_000_011.0, max_y: 11.0 },
            area: geo::Area::unsigned_area(&poly),
            bytes: kept_union_bytes(&[], &poly) as u64,
            poly,
        };
        let lines = vec![vec![Coord::new(10.0, -1.0), Coord::new(10.0, 10.0)]];
        let (cut, dropped) = clip_lines_to_mask(&lines, &mask, 0, 10_000_000, "dem", 100_000).unwrap();
        assert_eq!((cut.len(), dropped), (2, 0), "thin 1 mm fragment must survive line clipping: {cut:?}");
    }

    #[test]
    fn contour_mask_wraps_onto_0_360_geographic_raster() {
        let width = 360u32;
        let height = 20u32;
        let mut data = vec![0.0_f32; (width * height) as usize];
        for row in 0..height {
            for col in 0..width {
                data[(row * width + col) as usize] = col as f32;
            }
        }
        let gt = GeoTransform { origin_x: 0.0, origin_y: 50.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("dem", width, height, vec![data], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let mut mask = Dataset::new("study", GeometryType::Polygon, vec![]);
        mask.push(
            Some(Geometry::Polygon(vec![vec![vec![
                Coord::new(-105.0, 35.0),
                Coord::new(-95.0, 35.0),
                Coord::new(-95.0, 45.0),
                Coord::new(-105.0, 45.0),
                Coord::new(-105.0, 35.0),
            ]]])),
            vec![],
        );
        let out = contour_with_mask(&r, &mask, vec![], serde_json::json!({"interval": 2.0})).unwrap();
        assert!(!layer(&out).features.is_empty(), "wrapped mask must clip contours on 0..360 raster");
        assert!(out.losses.is_empty(), "fully covered wrapped mask must not emit losses: {:?}", out.losses);

        // Overlapping masks across the 0/360 seam must preserve overlaps in single-copy mask area.
        let mut seam_mask = Dataset::new("seam", GeometryType::Polygon, vec![]);
        seam_mask.push(
            Some(Geometry::Polygon(vec![vec![vec![
                Coord::new(-10.0, 35.0),
                Coord::new(10.0, 35.0),
                Coord::new(10.0, 45.0),
                Coord::new(-10.0, 45.0),
                Coord::new(-10.0, 35.0),
            ]]])),
            vec![],
        );
        seam_mask.push(
            Some(Geometry::Polygon(vec![vec![vec![
                Coord::new(-5.0, 36.0),
                Coord::new(-1.0, 36.0),
                Coord::new(-1.0, 44.0),
                Coord::new(-5.0, 44.0),
                Coord::new(-5.0, 36.0),
            ]]])),
            vec![],
        );
        let inp = WithMask { raster: &r, layer: &seam_mask, sel: vec![] };
        let (prepared, _) = prepare_mask(&inp, &serde_json::json!({"mask": "seam"}), &r, 10_000_000, "dem", 100_000).unwrap().unwrap();
        assert!((prepared.area - 200.0).abs() < 1e-6, "contained feature must not inflate mask area: {}", prepared.area);
    }
}
