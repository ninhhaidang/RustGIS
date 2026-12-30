//! Line-layer Dissolve: groups lines by a field (or all into one feature), counts repeated
//! collinear stretches once via exact segment geometry, optionally unsplits touching parts at
//! degree-two endpoints, computes statistics over merged records, and adds geodesic `length_km`.
use std::cmp::Ordering;

use super::*;

/// How far from 0, how near it, and how close together coordinates may be for Shewchuk's adaptive
/// `orient2d` predicate to remain exact without overflow or underflow (matching
/// `crate::repair::straight_through`).
const EXACT_SPAN: f64 = 1e100;

/// Conservative per-unique-segment scratch allowance (segment metadata, dedup hash bucket,
/// union-find entry, component sweep buffers, and output coordinates) checked before holding
/// group-sized buffers.
const PER_SEG_SCRATCH: usize = std::mem::size_of::<UniqSeg>() + 192;

/// Work units charged to [`crate::control::Pace`] per segment or candidate check inside a group.
const SEG_PACE_WORK: usize = crate::control::PACE_WORK / 4096;

/// Most segment pairs one group's overlap search compares, counted as the extent index's
/// candidates. Past it (segments whose extents all meet) the group is refused rather than
/// compared pair by pair.
const MAX_PAIR_CHECKS: u64 = 1 << 28;

/// One unique canonical segment kept from a group's input lines.
struct UniqSeg {
    /// Index of the input line part this segment came from, so surviving consecutive pieces of one
    /// input part stay in one polyline when `unsplit` is false.
    part_idx: usize,
    /// Original directed endpoints (with `-0.0` normalized to `+0.0`).
    start: Coord,
    end: Coord,
    /// Canonical endpoints ordered by [`coord_cmp`] (`lo < hi`).
    lo: Coord,
    hi: Coord,
    /// Bounding box of `[lo, hi]`.
    extent: Extent,
}

/// Result of dissolving one group's line geometries.
struct GroupDissolve {
    parts: Vec<Vec<Coord>>,
    dropped_pieces: usize,
    dropped_m: f64,
    unplaced_dropped: usize,
    /// Slanted segment pairs too far from 0, too near it or too close together for the exact
    /// collinear test: kept apart, so any overlap between them is counted twice.
    untested_pairs: usize,
}

/// Dissolves a polyline dataset using the default retained-memory budget (`max_buffer_bytes`).
pub(super) fn run(inp: &dyn Inputs, p: &Json, ds: &Dataset) -> Result<ToolResult, String> {
    run_with_budget(inp, p, ds, max_buffer_bytes())
}

/// Dissolves a polyline dataset with an explicit memory budget in bytes (for deterministic
/// memory-refusal tests without allocating gigabytes).
pub(super) fn run_with_budget(inp: &dyn Inputs, p: &Json, ds: &Dataset, budget: usize) -> Result<ToolResult, String> {
    let (fi, mut fields) = dissolve_fields(ds, p)?;
    let unsplit = p.get("unsplit").and_then(Json::as_bool).unwrap_or(false);
    let (requests, separator) = summary_requests(ds, p)?;
    let added = statistic_fields(ds, &requests, false, &fields)?;
    let first_added = fields.len();
    fields.extend(added);

    // Convert the layer's own coordinates to longitude/latitude for WGS 84 geodesic length
    // measurement, as Calculate Geometry Attributes does; a local engineering drawing is measured
    // on its own plane instead (`geodesic_line_length_m`).
    let to = ds.drawn_conversion()?;

    // Group row indices by dissolve field value without copying input geometries.
    let mut groups: Vec<(Value, Vec<usize>)> = Vec::new();
    let mut index: HashMap<crate::stats::KeyPart<'_>, usize> = HashMap::new();
    let mut not_lines = 0usize;
    // Each group's key is kept for its output row: charged to the budget as it is copied.
    let mut retained_bytes = 0usize;
    let input_rows = each_once(rows(inp, p, "input", ds));
    crate::control::begin(input_rows.len());
    let mut pace = crate::control::Pace::default();
    let mut lines = Vec::new();
    let mut has_values = false;
    for (done, r) in input_rows.into_iter().enumerate() {
        crate::control::check()?;
        crate::control::reached(done);
        let valid = match ds.features.geometry(r) {
            Some(g) => valid_line_paced(&g, &mut pace)?,
            None => false,
        };
        if !valid {
            not_lines += 1;
            continue;
        }
        has_values |= ds.features.row(r).is_some_and(|f| f.has_zm());
        lines.push(r);
    }
    // Of the lines alone: a feature left out doesn't change how their values compare.
    let zone = match fi {
        Some(fi) => crate::stats::checked_mixed_zone(ds, fi, lines.iter().copied(), |_| true)?,
        None => None,
    };
    for r in lines {
        crate::control::check()?;
        let value = fi.map_or(rustgis_data::ValueRef::Null, |fi| ds.value(r, fi));
        // A NaN equals no value, so each one stays a group of its own; −0 is 0, as it compares.
        let part = crate::stats::equal_key(value, zone);
        match part.as_ref().and_then(|k| index.get(k)).and_then(|&g| groups.get_mut(g)) {
            Some(g) => g.1.push(r),
            None => {
                let key_bytes =
                    std::mem::size_of::<(Value, Vec<usize>)>() + if let rustgis_data::ValueRef::Text(t) = value { t.len() } else { 0 };
                retained_bytes = retained_bytes.saturating_add(key_bytes);
                if retained_bytes > budget {
                    return Err(memory_budget_error(retained_bytes, budget));
                }
                if let Some(k) = part {
                    index.insert(k, groups.len());
                }
                groups.push((value.to_value(), vec![r]));
            }
        }
    }

    let mut out = Dataset::new(out_name(p, format!("{}_Dissolve", ds.name)), GeometryType::Polyline, fields);
    (out.crs, out.crs_incomplete, out.zm_dropped) = (ds.crs, ds.crs_incomplete, ds.zm_dropped);
    out.held_in = ds.coord_crs();

    let mut heights = crate::source_values::Notices::with_conflicts();
    let mut rounded = Rounded::new(requests.len());
    let mut no_shape = 0usize;
    let mut unplaced = 0usize;
    let mut dropped_pieces = 0usize;
    let mut dropped_m = 0.0f64;
    let mut unplaced_dropped = 0usize;
    let mut untested_pairs = 0usize;

    crate::control::begin(groups.len());
    for (done, (key, mut records)) in groups.into_iter().enumerate() {
        crate::control::check()?;
        crate::control::reached(done);
        let n = records.len() as i64;
        let remaining = budget.saturating_sub(retained_bytes);
        let dissolved = dissolve_group(ds, &records, unsplit, &to, remaining, budget, &mut pace)?;
        dropped_pieces = dropped_pieces.saturating_add(dissolved.dropped_pieces);
        dropped_m += dissolved.dropped_m;
        unplaced_dropped = unplaced_dropped.saturating_add(dissolved.unplaced_dropped);
        untested_pairs = untested_pairs.saturating_add(dissolved.untested_pairs);

        let geom_bytes = line_parts_bytes(&dissolved.parts);
        retained_bytes = retained_bytes.saturating_add(geom_bytes);
        if retained_bytes > budget {
            return Err(memory_budget_error(retained_bytes, budget));
        }

        let (shape, length_val) = if dissolved.parts.is_empty() {
            no_shape += 1;
            (None, Value::Float(0.0))
        } else {
            let g = Geometry::Line(dissolved.parts);
            let len = match geodesic_line_length_m(&to, &g, &mut pace)? {
                Some(m) => Value::Float(m / 1e3),
                None => {
                    unplaced += 1;
                    Value::Null
                }
            };
            (Some(g), len)
        };

        let mut attrs = if fi.is_some() { vec![key, Value::Int(n), length_val] } else { vec![Value::Int(n), length_val] };
        if !requests.is_empty() {
            record_order(&mut records);
            rounded.count_texts(ds, &records, &requests, false)?;
            attrs.extend(statistic_values(ds, &records, &requests, false, separator, &mut rounded)?);
        }
        if let Some(geometry) = shape {
            let zm = if has_values {
                let mut dimensions = [false; 2];
                let mut source_count = 0usize;
                for &row in &records {
                    if pace.stop(1) {
                        return Err(crate::control::Cancelled.into());
                    }
                    if let Some(row) = ds.features.row(row)
                        && let Some(zm) = row.zm()
                    {
                        dimensions[0] |= zm.z().is_some();
                        dimensions[1] |= zm.m().is_some();
                        source_count = source_count.saturating_add(row.coord_count());
                    }
                }
                let lists = dimensions.into_iter().filter(|active| *active).count();
                let storage = crate::heights::bytes_for_dimensions(lists, geometry.coord_count());
                let bytes = retained_bytes.saturating_add(usize::try_from(storage).unwrap_or(usize::MAX));
                if bytes > budget {
                    heights.oversized();
                    None
                } else {
                    records.sort_unstable();
                    let values =
                        heights.restore_dissolve(&geometry, records.iter().filter_map(|&r| ds.features.row(r)), None, source_count)?;
                    if values.is_some() {
                        retained_bytes = bytes;
                    }
                    values
                }
            } else {
                None
            };
            out.try_push_next_shape(crate::heights::shape(geometry, zm, "Dissolve")?, attrs)
                .map_err(|e| crate::heights::no_memory("Dissolve", &e))?;
        } else {
            out.push(None, attrs);
        }
    }

    let n = out.features.len();
    if n == 0 && not_lines > 0 {
        return Err(format!(
            "Dissolve: none of the {not_lines} feature(s) has a line: no geometry, an empty line, a coordinate that isn't a number, or a point or polygon"
        ));
    }

    let mut messages = vec![format!("Dissolve: {n} features")];
    if dropped_pieces > 0 {
        let dropped_km = dropped_m / 1e3;
        let len_text = if dropped_km >= 0.001 { format!("{dropped_km:.3} km") } else { format!("{dropped_km:.6} km") };
        let suffix = if unplaced_dropped > 0 {
            format!(", not counting {unplaced_dropped} repeated piece(s) with no longitude/latitude")
        } else {
            String::new()
        };
        messages.push(format!("Dissolve: dropped {len_text} of repeated segments ({dropped_pieces} repeated piece(s)){suffix}"));
    }
    if !requests.is_empty() {
        messages.push(
            "Dissolve: statistics run over all merged records (SUM of a length field still counts repeated segments); use length_km for dissolved length"
                .into(),
        );
    }

    let mut losses: Vec<rustgis_data::loss::LossMessage> = Vec::new();
    if not_lines > 0 {
        losses.push(rustgis_data::loss::LossMessage {
            code: rustgis_data::loss::LossCode::DroppedFeature,
            text: format!(
                "Dissolve: {not_lines} feature(s) left out, with their values: no geometry, an empty line, a coordinate that isn't a number, or a point or polygon rather than a line"
            ),
        });
    }
    if no_shape > 0 {
        losses.push(rustgis_data::loss::LossMessage {
            code: rustgis_data::loss::LossCode::DroppedGeometry,
            text: format!("Dissolve: {no_shape} feature(s) written without geometry: dissolving their lines left no length"),
        });
    }
    // One notice for both lengths missing for want of longitude/latitude (one per kind).
    let mut missing = Vec::new();
    if unplaced > 0 {
        missing.push(format!(
            "{unplaced} feature(s) of {} have a place with no longitude/latitude (beyond the poles, or not convertible from {}), so length_km was left empty",
            ds.name,
            to.source().label()
        ));
    }
    if unplaced_dropped > 0 {
        // The dropped length reported above leaves these out: a figure short by an unknown amount.
        missing.push(format!(
            "{unplaced_dropped} repeated piece(s) had no longitude/latitude, so their length isn't in the reported dropped length"
        ));
    }
    if !missing.is_empty() {
        losses.push(rustgis_data::loss::LossMessage {
            code: rustgis_data::loss::LossCode::DroppedCalculationResult,
            text: format!("Dissolve: {}", missing.join("; ")),
        });
    }
    if untested_pairs > 0 {
        losses.push(rustgis_data::loss::LossMessage {
            code: rustgis_data::loss::LossCode::ApproximatedLineOverlap,
            text: format!(
                "Dissolve: {untested_pairs} pair(s) of slanted segments have coordinates too large, too small or too close together to test exactly for overlap, so they were kept apart and any length they share is counted twice"
            ),
        });
    }
    let (said, rounded) = rounded_notice(&rounded, out.fields.get(first_added..).unwrap_or_default());
    messages.extend(said);
    losses.extend(rounded);
    losses.extend(heights.losses("Dissolve"));
    Ok(ToolResult { findings: None, losses, output: Output::Layer(out), messages })
}

/// Normalizes `-0.0` to `+0.0` so coordinate equality and bit-keys agree.
fn norm_coord(c: Coord) -> Coord {
    Coord::new(if c.x == 0.0 { 0.0 } else { c.x }, if c.y == 0.0 { 0.0 } else { c.y })
}

/// Lexicographical `(x, y)` ordering on normalized finite coordinates.
fn coord_cmp(a: Coord, b: Coord) -> Ordering {
    a.x.total_cmp(&b.x).then_with(|| a.y.total_cmp(&b.y))
}

/// Whether `g` is a `Geometry::Line` with at least one part of 2+ vertices and all coordinates
/// finite. Checks Cancel via `pace` inside large geometries.
fn valid_line_paced(g: &Geometry, pace: &mut crate::control::Pace) -> Result<bool, String> {
    let Geometry::Line(parts) = g else { return Ok(false) };
    let mut has_part = false;
    for part in parts {
        if part.len() >= 2 {
            has_part = true;
        }
        for chunk in part.chunks(crate::control::COORD_PACE_CHUNK) {
            if pace.stop(chunk.len()) {
                return Err(crate::control::Cancelled.into());
            }
            if chunk.iter().any(|c| !c.is_finite()) {
                return Ok(false);
            }
        }
    }
    Ok(has_part)
}

/// Whether three points `a`, `b`, `c` (with `a != b`) are exactly collinear under Shewchuk's
/// adaptive orientation predicate (`RobustKernel::orient2d`: J. R. Shewchuk, "Adaptive precision
/// floating-point arithmetic and fast robust geometric predicates", Discrete & Computational
/// Geometry 18(3), 1997, 305–363), guarded against overflow and underflow by [`EXACT_SPAN`].
/// `None` when the coordinates are outside that guard, so the test can't be made.
fn exact_collinear(a: Coord, b: Coord, c: Coord) -> Option<bool> {
    if c == a || c == b {
        return Some(true);
    }
    if (a.x == b.x && b.x == c.x) || (a.y == b.y && b.y == c.y) {
        return Some(true);
    }
    let sized = |v: f64| v == 0.0 || (1.0 / EXACT_SPAN..=EXACT_SPAN).contains(&v.abs());
    let small = |p: Coord| sized(p.x) && sized(p.y);
    let apart = |u: f64, v: f64| u == v || (u - v).abs() >= 1.0 / EXACT_SPAN;
    let exact = small(a)
        && small(b)
        && small(c)
        && [(a.x, b.x), (a.x, c.x), (b.x, c.x), (a.y, b.y), (a.y, c.y), (b.y, c.y)].iter().all(|&(u, v)| apart(u, v));
    if !exact {
        return None;
    }
    use geo::kernels::{Kernel, Orientation, RobustKernel};
    let g = |p: Coord| geo::Coord { x: p.x, y: p.y };
    Some(RobustKernel::orient2d(g(a), g(b), g(c)) == Orientation::Collinear)
}

/// Exact, tolerance-free collinear overlap test on two canonicalized segments (`a0 < a1`,
/// `b0 < b1` under [`coord_cmp`], signed zero normalized to `+0.0`).
///
/// Two segments overlap collinearly iff:
/// 1. Their projections overlap on a stretch of strictly positive length (touching at a single
///    endpoint has zero overlap length and returns `false`).
/// 2. Both endpoints of `b` lie on the exact infinite line through `(a0, a1)` — checked directly
///    by coordinate equality for vertical/horizontal segments (exact at any coordinate size), and
///    by [`exact_collinear`] (Shewchuk's exact adaptive `orient2d` within [`EXACT_SPAN`]) for
///    slanted segments; `None` when that test can't be made.
fn segments_collinear_overlap(a0: Coord, a1: Coord, b0: Coord, b1: Coord) -> Option<bool> {
    if a0 == b0 && a1 == b1 {
        return Some(true);
    }
    let a_vert = a0.x == a1.x;
    let b_vert = b0.x == b1.x;
    if a_vert || b_vert {
        return Some(a_vert && b_vert && a0.x == b0.x && a0.y.max(b0.y) < a1.y.min(b1.y));
    }
    let a_horiz = a0.y == a1.y;
    let b_horiz = b0.y == b1.y;
    if a_horiz || b_horiz {
        return Some(a_horiz && b_horiz && a0.y == b0.y && a0.x.max(b0.x) < a1.x.min(b1.x));
    }
    // Slanted segments must slope in the same vertical direction and strictly overlap in both axes.
    if (a1.y > a0.y) != (b1.y > b0.y) {
        return Some(false);
    }
    if a0.x.max(b0.x) >= a1.x.min(b1.x) {
        return Some(false);
    }
    let ay_lo = a0.y.min(a1.y);
    let ay_hi = a0.y.max(a1.y);
    let by_lo = b0.y.min(b1.y);
    let by_hi = b0.y.max(b1.y);
    if ay_lo.max(by_lo) >= ay_hi.min(by_hi) {
        return Some(false);
    }
    match exact_collinear(a0, a1, b0)? {
        false => Some(false),
        true => exact_collinear(a0, a1, b1),
    }
}

/// Geodesic length in metres of a `Geometry::Line` on the WGS 84 ellipsoid, matching Calculate
/// Geometry Attributes (each part's segments summed in order); a local engineering drawing's
/// (#1971) on its own plane, in its metres. `Ok(None)` if any vertex has no valid
/// longitude/latitude (or isn't finite, on the plane). Converts a vertex at a time, so no copy of
/// the geometry is made, and looks at Cancel between chunks of segments.
fn geodesic_line_length_m(
    to: &rustgis_data::raster::Reprojection,
    g: &Geometry,
    pace: &mut crate::control::Pace,
) -> Result<Option<f64>, String> {
    use geo::{Geodesic, Length};
    let Geometry::Line(parts) = g else { return Ok(Some(0.0)) };
    let engineering = to.source() == rustgis_data::raster::Crs::Engineering;
    let place = |c: Coord| {
        if engineering {
            c.is_finite().then_some(c)
        } else {
            if to.is_identity() { Some(c) } else { to.point(c) }.filter(|c| c.is_finite() && c.y.abs() <= 90.0)
        }
    };
    let mut total = 0.0f64;
    for part in parts {
        let mut length = 0.0f64;
        let mut prev: Option<Coord> = None;
        for (k, &c) in part.iter().enumerate() {
            if k % crate::control::COORD_PACE_CHUNK == 0 && pace.stop(crate::control::COORD_PACE_CHUNK) {
                return Err(crate::control::Cancelled.into());
            }
            let Some(here) = place(c) else { return Ok(None) };
            if let Some(a) = prev {
                length += if engineering {
                    (here.x - a.x).hypot(here.y - a.y)
                } else {
                    Geodesic.length(&geo::Line::new(geo::Coord { x: a.x, y: a.y }, geo::Coord { x: here.x, y: here.y }))
                };
            }
            prev = Some(here);
        }
        total += length;
    }
    Ok(Some(total))
}

/// Geodesic length in metres of one segment `(a, b)` on the WGS 84 ellipsoid, matching Calculate
/// Geometry Attributes; a local engineering drawing's (#1971) on its own plane. Returns `None` if
/// either endpoint has no valid longitude/latitude (or isn't finite, on the plane).
fn geodesic_segment_length_m(to: &rustgis_data::raster::Reprojection, a: Coord, b: Coord) -> Option<f64> {
    use geo::{Geodesic, Length};
    if to.source() == rustgis_data::raster::Crs::Engineering {
        return (a.is_finite() && b.is_finite()).then(|| (b.x - a.x).hypot(b.y - a.y));
    }
    let la = if to.is_identity() { Some(a) } else { to.point(a) }.filter(|c| c.is_finite() && c.y.abs() <= 90.0)?;
    let lb = if to.is_identity() { Some(b) } else { to.point(b) }.filter(|c| c.is_finite() && c.y.abs() <= 90.0)?;
    Some(Geodesic.length(&lonlat_line(&[la, lb])))
}

/// Retained heap bytes for a line geometry's coordinate parts.
fn line_parts_bytes(parts: &[Vec<Coord>]) -> usize {
    parts.iter().fold(parts.len().saturating_mul(std::mem::size_of::<Vec<Coord>>()), |acc, p| {
        acc.saturating_add(p.capacity().saturating_mul(std::mem::size_of::<Coord>()))
    })
}

fn memory_budget_error(needed: usize, budget: usize) -> String {
    rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(format!(
        "Dissolve: line group needs about {} MiB, more than this computer's memory budget of {} MiB; filter or select fewer features first",
        needed.div_ceil(1 << 20),
        budget >> 20
    ))
}

/// Iterative disjoint-set forest (no recursion, no panics) for grouping collinear overlapping
/// segments on the same exact mathematical line.
struct UnionFind {
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl UnionFind {
    fn try_new(len: usize) -> Result<Self, TryReserveError> {
        let mut parent = Vec::new();
        parent.try_reserve_exact(len)?;
        parent.extend(0..len);
        let mut rank = Vec::new();
        rank.try_reserve_exact(len)?;
        rank.resize(len, 0);
        Ok(Self { parent, rank })
    }

    fn find(&mut self, mut x: usize) -> usize {
        let mut root = x;
        while let Some(&p) = self.parent.get(root) {
            if p == root {
                break;
            }
            root = p;
        }
        while let Some(slot) = self.parent.get_mut(x) {
            let next = *slot;
            if next == root {
                break;
            }
            *slot = root;
            x = next;
        }
        root
    }

    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return;
        }
        let rank_a = self.rank.get(ra).copied().unwrap_or(0);
        let rank_b = self.rank.get(rb).copied().unwrap_or(0);
        if rank_a < rank_b {
            if let Some(slot) = self.parent.get_mut(ra) {
                *slot = rb;
            }
        } else if rank_a > rank_b {
            if let Some(slot) = self.parent.get_mut(rb) {
                *slot = ra;
            }
        } else {
            if let Some(slot) = self.parent.get_mut(rb) {
                *slot = ra;
            }
            if let Some(slot) = self.rank.get_mut(ra) {
                *slot = slot.saturating_add(1);
            }
        }
    }
}

/// Iterative path-compressing lookup for the next unclaimed elementary interval on a line.
fn dsu_next(next_free: &mut [usize], mut x: usize) -> usize {
    let mut root = x;
    while let Some(&n) = next_free.get(root) {
        if n == root {
            break;
        }
        root = n;
    }
    while let Some(slot) = next_free.get_mut(x) {
        let next = *slot;
        if next == root {
            break;
        }
        *slot = root;
        x = next;
    }
    root
}

/// Dissolves all line features in one group:
/// 1. Deduplicates exact and reversed segment copies in O(N) using normalized endpoint keys.
/// 2. Finds collinear overlapping segment components with `ExtentIndex` + exact `orient2d`.
/// 3. Resolves each multi-segment collinear component along its sorted 1D endpoints in O(m log m)
///    time and O(m) memory so every covered stretch is kept once and excess coverage is counted.
/// 4. Reassembles surviving pieces per original input part, optionally joining degree-two
///    endpoints when `unsplit` is true.
fn dissolve_group(
    ds: &Dataset,
    records: &[usize],
    unsplit: bool,
    to: &rustgis_data::raster::Reprojection,
    remaining_budget: usize,
    total_budget: usize,
    pace: &mut crate::control::Pace,
) -> Result<GroupDissolve, String> {
    let mut seen_exact: HashMap<((u64, u64), (u64, u64)), ()> = HashMap::new();
    let mut uniq: Vec<UniqSeg> = Vec::new();
    let mut part_count = 0usize;
    let mut dropped_pieces = 0usize;
    let mut dropped_m = 0.0f64;
    let mut unplaced_dropped = 0usize;
    let mut untested_pairs = 0usize;

    // Pass 1: extract non-degenerate segments, dropping exact and reversed duplicates immediately.
    for &r in records {
        let Some(shape) = ds.features.geometry(r) else { continue };
        let Geometry::Line(parts) = &*shape else { continue };
        for part in parts {
            if part.len() < 2 {
                continue;
            }
            let part_idx = part_count;
            part_count = part_count.saturating_add(1);
            for w in part.windows(2) {
                if pace.stop(SEG_PACE_WORK) {
                    return Err(crate::control::Cancelled.into());
                }
                let (Some(&raw_a), Some(&raw_b)) = (w.first(), w.get(1)) else { continue };
                let (a, b) = (norm_coord(raw_a), norm_coord(raw_b));
                if a == b {
                    continue;
                }
                let (lo, hi) = if coord_cmp(a, b) == Ordering::Less { (a, b) } else { (b, a) };
                let key = (geometry::endpoint(&lo), geometry::endpoint(&hi));
                if seen_exact.insert(key, ()).is_some() {
                    dropped_pieces = dropped_pieces.saturating_add(1);
                    match geodesic_segment_length_m(to, lo, hi) {
                        Some(m) => dropped_m += m,
                        None => unplaced_dropped = unplaced_dropped.saturating_add(1),
                    }
                    continue;
                }
                let est = uniq.len().saturating_add(1).saturating_mul(PER_SEG_SCRATCH);
                if est > remaining_budget {
                    return Err(memory_budget_error(est, total_budget));
                }
                uniq.try_reserve(1).map_err(|e| format!("Dissolve: not enough memory for line segments: {e}"))?;
                let extent = Extent::from_points(lo, hi);
                uniq.push(UniqSeg { part_idx, start: a, end: b, lo, hi, extent });
            }
        }
    }
    drop(seen_exact);

    if uniq.is_empty() {
        return Ok(GroupDissolve { parts: Vec::new(), dropped_pieces, dropped_m, unplaced_dropped, untested_pairs });
    }

    // Pass 2: find collinear overlapping components among unique segments via ExtentIndex.
    // Owned pieces per segment when it belonged to a multi-segment collinear component; `None`
    // means the segment had no collinear overlap and survives whole.
    let mut owned: Vec<Option<Vec<(Coord, Coord)>>> = Vec::new();
    if uniq.len() > 1 {
        let mut extents = Vec::new();
        extents.try_reserve_exact(uniq.len()).map_err(|e| format!("Dissolve: not enough memory for segment extents: {e}"))?;
        let mut total = Extent::EMPTY;
        for seg in &uniq {
            if pace.stop(SEG_PACE_WORK) {
                return Err(crate::control::Cancelled.into());
            }
            total = total.union(&seg.extent);
            extents.push(seg.extent);
        }
        let uniq_bytes = uniq.len().saturating_mul(std::mem::size_of::<UniqSeg>());
        let grid_budget = remaining_budget.saturating_sub(uniq_bytes).min(16 << 20);
        let mut builder = ExtentIndexBuilder::new(total, extents.len(), grid_budget);
        while !builder.step(&extents) {
            crate::control::check()?;
        }
        let spatial = builder.finish();
        drop(extents);

        let mut uf = UnionFind::try_new(uniq.len()).map_err(|e| format!("Dissolve: not enough memory for overlap graph: {e}"))?;
        let mut candidates = Vec::new();
        let mut pair_checks = 0u64;
        for i in 0..uniq.len() {
            if pace.stop(SEG_PACE_WORK) {
                return Err(crate::control::Cancelled.into());
            }
            let Some(si) = uniq.get(i) else { break };
            spatial.candidates_into(&si.extent, &mut candidates);
            pair_checks = pair_checks.saturating_add(candidates.len() as u64);
            if pair_checks > MAX_PAIR_CHECKS {
                return Err(format!(
                    "Dissolve: a line group has {} segments whose extents overlap too widely to compare quickly; dissolve by a field or filter the features first",
                    uniq.len()
                ));
            }
            for &j in &candidates {
                if j <= i {
                    continue;
                }
                if pace.stop(SEG_PACE_WORK) {
                    return Err(crate::control::Cancelled.into());
                }
                if uf.find(i) == uf.find(j) {
                    continue;
                }
                let Some(sj) = uniq.get(j) else { continue };
                if si.extent.intersects(&sj.extent) {
                    match segments_collinear_overlap(si.lo, si.hi, sj.lo, sj.hi) {
                        Some(true) => uf.union(i, j),
                        Some(false) => {}
                        None => untested_pairs = untested_pairs.saturating_add(1),
                    }
                }
            }
        }
        drop(spatial);
        drop(candidates);

        // Pass 3: resolve only components with 2+ segments; singletons keep their original segment.
        let mut comp_sizes = vec![0usize; uniq.len()];
        for i in 0..uniq.len() {
            let root = uf.find(i);
            if let Some(slot) = comp_sizes.get_mut(root) {
                *slot = slot.saturating_add(1);
            }
        }
        // Ordered by root, so the dropped length is summed in the same order on every run.
        let mut multi_comps: std::collections::BTreeMap<usize, Vec<usize>> = std::collections::BTreeMap::new();
        for i in 0..uniq.len() {
            let root = uf.find(i);
            if comp_sizes.get(root).copied().unwrap_or(0) > 1 {
                multi_comps.entry(root).or_default().push(i);
            }
        }
        drop(comp_sizes);
        drop(uf);

        if !multi_comps.is_empty() {
            owned.try_reserve_exact(uniq.len()).map_err(|e| format!("Dissolve: not enough memory for split segments: {e}"))?;
            owned.resize_with(uniq.len(), || None);
            for members in multi_comps.into_values() {
                resolve_collinear_component(
                    &members,
                    &uniq,
                    to,
                    &mut owned,
                    &mut dropped_pieces,
                    &mut dropped_m,
                    &mut unplaced_dropped,
                    pace,
                )?;
            }
        }
    }

    // Pass 4: reassemble surviving directed pieces per original input part.
    let mut parts: Vec<Vec<Coord>> = Vec::new();
    let mut cur_part_idx: Option<usize> = None;
    let mut cur: Vec<Coord> = Vec::new();
    let mut push_piece = |part_idx: usize, u: Coord, v: Coord| {
        if cur_part_idx == Some(part_idx) && cur.last() == Some(&u) {
            cur.push(v);
        } else {
            if cur.len() >= 2 {
                parts.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
            cur_part_idx = Some(part_idx);
            cur.push(u);
            cur.push(v);
        }
    };

    for (i, seg) in uniq.iter().enumerate() {
        if pace.stop(SEG_PACE_WORK) {
            return Err(crate::control::Cancelled.into());
        }
        match owned.get(i).and_then(Option::as_ref) {
            None => push_piece(seg.part_idx, seg.start, seg.end),
            Some(pieces) => {
                for &(u, v) in pieces {
                    push_piece(seg.part_idx, u, v);
                }
            }
        }
    }
    if cur.len() >= 2 {
        parts.push(cur);
    }

    // Pass 5: optional unsplit at degree-two endpoints within the dissolved group.
    if unsplit && parts.len() > 1 {
        parts = geometry::unsplit_parts(&parts, "Dissolve", pace)?;
    }

    Ok(GroupDissolve { parts, dropped_pieces, dropped_m, unplaced_dropped, untested_pairs })
}

/// Resolves one connected component of collinear overlapping segments lying on one exact line:
/// sorts their distinct endpoints along `coord_cmp`, assigns each elementary interval to the
/// earliest covering segment (via path-compressing DSU), and counts excess coverage (`cov - 1`)
/// toward the dropped repeated length.
#[expect(clippy::too_many_arguments, reason = "component sweep updates group-wide ownership and dropped-length tallies")]
fn resolve_collinear_component(
    members: &[usize],
    uniq: &[UniqSeg],
    to: &rustgis_data::raster::Reprojection,
    owned: &mut [Option<Vec<(Coord, Coord)>>],
    dropped_pieces: &mut usize,
    dropped_m: &mut f64,
    unplaced_dropped: &mut usize,
    pace: &mut crate::control::Pace,
) -> Result<(), String> {
    let mut pts: Vec<Coord> = Vec::new();
    pts.try_reserve_exact(members.len().saturating_mul(2))
        .map_err(|e| format!("Dissolve: not enough memory for collinear endpoints: {e}"))?;
    for &idx in members {
        if let Some(seg) = uniq.get(idx) {
            pts.push(seg.lo);
            pts.push(seg.hi);
        }
    }
    pts.sort_unstable_by(|a, b| coord_cmp(*a, *b));
    pts.dedup();
    let intervals = pts.len().saturating_sub(1);
    if intervals == 0 {
        for &idx in members {
            if let Some(slot) = owned.get_mut(idx) {
                *slot = Some(Vec::new());
            }
        }
        return Ok(());
    }

    let mut diff = vec![0i64; pts.len()];
    let mut next_free: Vec<usize> = (0..=intervals).collect();

    for &idx in members {
        if pace.stop(SEG_PACE_WORK) {
            return Err(crate::control::Cancelled.into());
        }
        let Some(seg) = uniq.get(idx) else { continue };
        let (Ok(l), Ok(r)) = (pts.binary_search_by(|c| coord_cmp(*c, seg.lo)), pts.binary_search_by(|c| coord_cmp(*c, seg.hi))) else {
            continue;
        };
        if l >= r {
            if let Some(slot) = owned.get_mut(idx) {
                *slot = Some(Vec::new());
            }
            continue;
        }
        if let Some(slot) = diff.get_mut(l) {
            *slot = slot.saturating_add(1);
        }
        if let Some(slot) = diff.get_mut(r) {
            *slot = slot.saturating_sub(1);
        }

        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut e = dsu_next(&mut next_free, l);
        while e < r {
            if pace.stop(SEG_PACE_WORK) {
                return Err(crate::control::Cancelled.into());
            }
            if let Some(slot) = next_free.get_mut(e) {
                *slot = e + 1;
            }
            // Each stretch between the component's endpoints is its own piece, so a vertex where
            // another segment ends stays whichever segment holds the stretches: the measured
            // length doesn't depend on the order of the records.
            runs.push((e, e + 1));
            e = dsu_next(&mut next_free, e + 1);
        }

        let mut pieces = Vec::with_capacity(runs.len());
        if seg.start == seg.lo {
            for (a, b) in runs {
                if let (Some(&u), Some(&v)) = (pts.get(a), pts.get(b)) {
                    pieces.push((u, v));
                }
            }
        } else {
            for (a, b) in runs.into_iter().rev() {
                if let (Some(&u), Some(&v)) = (pts.get(b), pts.get(a)) {
                    pieces.push((u, v));
                }
            }
        }
        if let Some(slot) = owned.get_mut(idx) {
            *slot = Some(pieces);
        }
    }

    let mut cov = 0i64;
    for e in 0..intervals {
        if pace.stop(SEG_PACE_WORK) {
            return Err(crate::control::Cancelled.into());
        }
        cov = cov.saturating_add(diff.get(e).copied().unwrap_or(0));
        if cov > 1 {
            let extra = usize::try_from(cov - 1).unwrap_or(0);
            *dropped_pieces = dropped_pieces.saturating_add(extra);
            if let (Some(&a), Some(&b)) = (pts.get(e), pts.get(e + 1)) {
                match geodesic_segment_length_m(to, a, b) {
                    Some(m) => *dropped_m += m * (extra as f64),
                    None => *unplaced_dropped = unplaced_dropped.saturating_add(extra),
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Map(HashMap<String, Dataset>);
    impl Inputs for Map {
        fn dataset(&self, layer: &str) -> Option<&Dataset> {
            self.0.get(layer)
        }
        fn selection(&self, _: &str) -> &[usize] {
            &[]
        }
    }

    fn large_line_group(n: usize) -> Dataset {
        let mut ds = Dataset::new("big", GeometryType::Polyline, vec![Field::new("grp", FieldType::Text)]);
        for i in 0..n {
            let x = (i as f64) * 0.001;
            let y = ((i % 50) as f64) * 0.001;
            ds.push(Some(Geometry::Line(vec![vec![Coord::new(x, y), Coord::new(x + 0.002, y)]])), vec![Value::Text("A".into())]);
        }
        ds
    }

    /// A layer named `l` of lines (each a list of parts), all in group "A".
    fn lines(parts: &[Vec<Vec<(f64, f64)>>]) -> Map {
        let mut ds = Dataset::new("l", GeometryType::Polyline, vec![Field::new("grp", FieldType::Text)]);
        for line in parts {
            let g = Geometry::Line(line.iter().map(|p| p.iter().map(|&(x, y)| Coord::new(x, y)).collect()).collect());
            ds.push(Some(g), vec![Value::Text("A".into())]);
        }
        Map(HashMap::from([("l".to_string(), ds)]))
    }

    fn dissolved(m: &Map, params: serde_json::Value) -> (Dataset, Vec<String>) {
        let r = crate::run("dissolve", m, &params).unwrap();
        match r.output {
            Output::Layer(out) => (out, r.messages),
            _ => panic!("expected layer"),
        }
    }

    #[test]
    fn dissolve_lines_length_does_not_depend_on_record_order() {
        let long = vec![vec![(0.0, 60.0), (80.0, 60.0)]];
        let (west, east) = (vec![vec![(0.0, 60.0), (40.0, 60.0)]], vec![vec![(40.0, 60.0), (80.0, 60.0)]]);
        let km = |order: &[Vec<Vec<(f64, f64)>>]| {
            let (out, _) = dissolved(&lines(order), serde_json::json!({"input": "l", "field": "grp"}));
            out.value(0, 2).to_value()
        };
        let long_first = km(&[long.clone(), west.clone(), east.clone()]);
        assert!(matches!(long_first, Value::Float(v) if v > 4_000.0), "{long_first:?}");
        assert_eq!(long_first, km(&[west, east, long]));
    }

    #[test]
    fn dissolve_lines_unsplit_keeps_ends_on_another_part_s_vertex_apart() {
        let m = lines(&[
            vec![vec![(0.0, 0.0), (1.0, 0.0)]],
            vec![vec![(1.0, 0.0), (2.0, 0.0)]],
            vec![vec![(1.0, 1.0), (1.0, 0.0), (1.0, -1.0)]],
        ]);
        let (out, _) = dissolved(&m, serde_json::json!({"input": "l", "field": "grp", "unsplit": true}));
        assert!(
            matches!(out.features.geometry(0).as_deref(), Some(Geometry::Line(parts)) if parts.len() == 3),
            "{:?}",
            out.features.geometry(0)
        );
    }

    #[test]
    fn dissolve_lines_refuses_a_key_named_as_an_added_field_and_says_untested_pairs() {
        let mut ds = Dataset::new("l", GeometryType::Polyline, vec![Field::new("Length_km", FieldType::Text)]);
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0)]])), vec![Value::Text("A".into())]);
        let m = Map(HashMap::from([("l".to_string(), ds)]));
        let err = crate::run("dissolve", &m, &serde_json::json!({"input": "l", "field": "Length_km"})).unwrap_err();
        assert!(err.contains("two fields named 'length_km'"), "{err}");
        // Slanted overlapping segments past the exact test's range are kept apart, and said.
        let m = lines(&[vec![vec![(1e101, 1e101), (3e101, 3e101)]], vec![vec![(2e101, 2e101), (4e101, 4e101)]]]);
        let (_, messages) = dissolved(&m, serde_json::json!({"input": "l", "field": "grp"}));
        let r = crate::run("dissolve", &m, &serde_json::json!({"input": "l", "field": "grp"})).unwrap();
        assert!(
            r.losses.iter().any(
                |l| l.code == rustgis_data::loss::LossCode::ApproximatedLineOverlap && l.text.contains("1 pair(s) of slanted segments")
            ),
            "{:?}",
            r.losses
        );
        assert!(messages.iter().all(|t| !t.contains("slanted")), "{messages:?}");
        let err = crate::run("dissolve", &m, &serde_json::json!({"input": "l", "unsplit": "maybe"})).unwrap_err();
        assert!(err.contains("must be true or false"), "{err}");
    }

    #[test]
    fn dissolve_lines_codes_repeated_pieces_it_cannot_measure() {
        let unmeasured = |parts: &[Vec<Vec<(f64, f64)>>]| {
            let r = crate::run("dissolve", &lines(parts), &serde_json::json!({"input": "l", "field": "grp"})).unwrap();
            r.losses
                .iter()
                .filter(|l| l.code == rustgis_data::loss::LossCode::DroppedCalculationResult)
                .map(|l| l.text.clone())
                .collect::<Vec<_>>()
        };
        // Repeated pieces with longitude/latitude are measured: no notice.
        let placed = vec![vec![(0.0, 0.0), (1.0, 0.0)]];
        assert!(unmeasured(&[placed.clone(), placed]).is_empty());
        // A repeated piece with no longitude/latitude: its length is missing from the dropped length.
        let seg = vec![vec![(0.0, 95.0), (1.0, 95.0)]];
        let said = unmeasured(&[seg.clone(), seg.clone()]);
        assert!(said.iter().any(|t| t.contains("1 repeated piece(s)")), "{said:?}");
        // With a feature whose length is left empty too, both are said in one notice.
        let said = unmeasured(&[seg.clone(), seg, vec![vec![(0.0, 95.0), (0.0, 96.0)]]]);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("1 repeated piece(s)") && said[0].contains("length_km was left empty"), "{said:?}");
    }

    #[test]
    fn dissolve_lines_exact_collinear_overlap_predicate() {
        let c = Coord::new;
        // Identical segments
        assert_eq!(segments_collinear_overlap(c(0.0, 0.0), c(10.0, 0.0), c(0.0, 0.0), c(10.0, 0.0)), Some(true));
        // Horizontal partial overlap vs touch
        assert_eq!(segments_collinear_overlap(c(0.0, 0.0), c(10.0, 0.0), c(4.0, 0.0), c(14.0, 0.0)), Some(true));
        assert_eq!(segments_collinear_overlap(c(0.0, 0.0), c(4.0, 0.0), c(4.0, 0.0), c(10.0, 0.0)), Some(false));
        // Vertical partial overlap vs touch
        assert_eq!(segments_collinear_overlap(c(5.0, 0.0), c(5.0, 10.0), c(5.0, 4.0), c(5.0, 14.0)), Some(true));
        assert_eq!(segments_collinear_overlap(c(5.0, 0.0), c(5.0, 4.0), c(5.0, 4.0), c(5.0, 10.0)), Some(false));
        // Slanted partial overlap vs touch vs crossing vs parallel
        assert_eq!(segments_collinear_overlap(c(0.0, 0.0), c(10.0, 10.0), c(4.0, 4.0), c(14.0, 14.0)), Some(true));
        assert_eq!(segments_collinear_overlap(c(0.0, 0.0), c(4.0, 4.0), c(4.0, 4.0), c(10.0, 10.0)), Some(false));
        assert_eq!(segments_collinear_overlap(c(0.0, 0.0), c(10.0, 10.0), c(0.0, 10.0), c(10.0, 0.0)), Some(false));
        assert_eq!(segments_collinear_overlap(c(0.0, 0.0), c(10.0, 10.0), c(0.0, 1.0), c(10.0, 11.0)), Some(false));
    }

    #[test]
    fn dissolve_lines_cancels_on_large_group() {
        let ds = large_line_group(2_000);
        let m = Map(HashMap::from([("big".to_string(), ds)]));
        let params = serde_json::json!({"input": "big", "field": "grp", "unsplit": true});
        // Count looks on an uncancelled run, then cancel mid-run.
        let counting = crate::control::Control::cancelled_at_look(u64::MAX);
        let ok = crate::run_with("dissolve", &m, &params, &counting).unwrap();
        assert!(counting.looked() > 10, "expected repeated cancel checks, got {}", counting.looked());
        match ok.output {
            Output::Layer(out) => assert_eq!(out.features.len(), 1),
            _ => panic!("expected layer"),
        }
        let cancelled = crate::control::Control::cancelled_at_look(5);
        let err = crate::run_with("dissolve", &m, &params, &cancelled).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
    }

    #[test]
    fn dissolve_lines_refuses_group_past_memory_budget() {
        let ds = large_line_group(1_500);
        let m = Map(HashMap::from([("big".to_string(), ds.clone())]));
        let params = serde_json::json!({"input": "big", "field": "grp"});
        // Too tight to hold 1,500 unique segments.
        let err = run_with_budget(&m, &params, &ds, 4096).unwrap_err();
        assert_eq!(rustgis_data::error::ErrorCode::from_message(&err), Some(rustgis_data::error::ErrorCode::MemoryBudgetExceeded));
        assert!(err.contains("memory budget"), "{err}");
        assert!(err.contains("filter or select fewer features"), "{err}");
        // Generous budget succeeds.
        let ok = run_with_budget(&m, &params, &ds, 16 << 20).unwrap();
        match ok.output {
            Output::Layer(out) => assert_eq!(out.features.len(), 1),
            _ => panic!("expected layer"),
        }
    }
}
