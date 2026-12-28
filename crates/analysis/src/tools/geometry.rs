//! Geometry walks in stored coordinates: no projection, snapping or topology repair.
use super::*;
use crate::heights::{self, Taken};
use std::borrow::Cow;

/// The supported per-feature walks, kept exhaustive at their internal dispatch boundary.
#[derive(Clone, Copy)]
pub(super) enum Conversion {
    PolygonToLine,
    FeatureEnvelopeToPolygon,
}

/// Runs the boundary and envelope conversions; skipped empty or degenerate pieces are counted.
pub(super) fn convert(inp: &dyn Inputs, p: &Json, mode: Conversion) -> Result<ToolResult, String> {
    let ds = input(inp, p, "input")?;
    let (tool, expected, kind, suffix) = match mode {
        Conversion::PolygonToLine => ("Polygon To Line", Some(GeometryType::Polygon), GeometryType::Polyline, "Lines"),
        Conversion::FeatureEnvelopeToPolygon => ("Feature Envelope To Polygon", None, GeometryType::Polygon, "Envelopes"),
    };
    if expected.is_some_and(|t| ds.geometry_type != t) || ds.geometry_type == GeometryType::None {
        return Err(format!("{tool}: incompatible input geometry type"));
    }
    let mut out = converted_dataset(ds, p, suffix, kind);
    let mut skipped = 0;
    let row_ids = rows(inp, p, "input", ds);
    crate::control::begin(row_ids.len());
    crate::control::check()?;
    let mut pace = crate::control::Pace::default();
    for row in row_ids {
        crate::control::check()?;
        convert_row(ds, row, mode, tool, &mut out, &mut skipped, &mut pace)?;
        crate::control::advance(1);
    }
    finish(out, skipped, tool)
}

use crate::control::COORD_PACE_CHUNK;

const PART_PACE_WORK: usize = crate::control::PACE_WORK / 65_536;

/// Copies `ring` (closing it if needed) in [`COORD_PACE_CHUNK`]-vertex slices with fallible
/// reservation so a single huge ring checks Cancel via `pace` mid-copy.
fn copy_ring_paced(ring: &[Coord], tool: &str, pace: &mut crate::control::Pace) -> Result<Vec<Coord>, String> {
    let closed = ring.first() == ring.last();
    let needed = ring.len().checked_add(usize::from(!closed)).ok_or_else(|| format!("{tool}: ring has too many vertices"))?;
    let mut line = Vec::new();
    line.try_reserve_exact(needed).map_err(|e| format!("{tool}: not enough memory for {needed} vertices: {e}"))?;
    for chunk in ring.chunks(COORD_PACE_CHUNK) {
        if pace.stop(chunk.len()) {
            return Err(crate::control::Cancelled.into());
        }
        line.extend_from_slice(chunk);
    }
    if !closed && let Some(first) = line.first().copied() {
        line.push(first);
    }
    Ok(line)
}

fn convert_row(
    ds: &Dataset,
    row: usize,
    mode: Conversion,
    tool: &str,
    out: &mut Dataset,
    skipped: &mut usize,
    pace: &mut crate::control::Pace,
) -> Result<(), String> {
    let Some(f) = ds.features.row(row) else { return Ok(()) };
    require_schema(f, ds.fields.len())?;
    let Some(g) = f.geometry() else {
        *skipped += 1;
        return Ok(());
    };
    match (mode, &*g) {
        (Conversion::PolygonToLine, Geometry::Polygon(polys)) => {
            require_finite_paced(&g, pace)?;
            let mut parts = Vec::new();
            // The rings' vertices keep their heights and measures; `at` is where a ring's start.
            let (mut taken, mut at) = (f.zm().map(|zm| Taken::like(&zm)), 0usize);

            if polys.is_empty() {
                *skipped += 1;
            }
            for rings in polys {
                if rings.is_empty() {
                    *skipped += 1;
                }
                for ring in rings {
                    if pace.stop(crate::control::PACE_WORK / 1024) {
                        return Err(crate::control::Cancelled.into());
                    }
                    let own = at..at.saturating_add(ring.len());
                    at = own.end;
                    if ring.len() < 2 {
                        *skipped += 1;
                        continue;
                    }
                    let line = copy_ring_paced(ring, tool, pace)?;
                    if let Some(taken) = &mut taken {
                        let first = own.start..own.start.saturating_add(1);
                        taken.take(f.zm().as_deref(), own, false, tool)?;
                        // Closed here: the first vertex again.
                        if line.len() > ring.len() {
                            taken.take(f.zm().as_deref(), first, false, tool)?;
                        }
                    }
                    parts.push(line);
                }
            }
            if !parts.is_empty() {
                let lines = Geometry::Line(parts);
                let shape = match taken {
                    Some(taken) => taken.shape(lines, tool)?,
                    None => rustgis_data::Shape::flat(lines),
                };
                out.push_next_shape(Some(shape), f.values().map(|v| v.to_value()).collect());
            }
        }
        (Conversion::PolygonToLine, _) => {
            require_finite_paced(&g, pace)?;
            return Err(format!("{tool}: feature {} has an incompatible geometry", f.id()));
        }
        _ => {
            let e = finite_extent_paced(&g, pace)?;
            if e.is_empty() || e.width() == 0.0 || e.height() == 0.0 {
                *skipped += 1;
                return Ok(());
            }
            let a = Coord::new(e.min_x, e.min_y);
            let ring = vec![a, Coord::new(e.max_x, e.min_y), Coord::new(e.max_x, e.max_y), Coord::new(e.min_x, e.max_y), a];
            out.push_next(Some(Geometry::Polygon(vec![vec![ring]])), f.values().map(|v| v.to_value()).collect());
        }
    }
    Ok(())
}

/// A generated dataset retains schema and loss provenance, without a reloadable source/window.
fn converted_dataset(ds: &Dataset, p: &Json, suffix: &str, kind: GeometryType) -> Dataset {
    let mut out = copy_schema(ds, out_name(p, format!("{}_{suffix}", ds.name)), kind);
    out.crs = ds.crs;
    out.crs_incomplete = ds.crs_incomplete;
    out.polygon_on_left = ds.polygon_on_left;
    out.zm_dropped = ds.zm_dropped;
    out
}

/// Extra heap storage over a point: one line part and two coordinates, in both the output
/// and its projected drawing cache, including both allocation headers in each copy.
const SEGMENT_EXTRA_BYTES: u64 = 2 * (size_of::<Vec<Coord>>() as u64 + 2 * size_of::<Coord>() as u64 + 2 * ALLOCATION_OVERHEAD);

/// Counts segments and skipped pieces before allocation. Text attributes are repeated for
/// every segment; the browser estimate includes that expansion, not just coordinate storage.
fn size_segments<'a>(
    features: impl IntoIterator<Item = rustgis_data::RowRef<'a>>,
    width: usize,
    estimate: bool,
) -> Result<(usize, Option<u64>, usize), String> {
    let (mut count, mut bytes, mut skipped) = (0usize, 0u64, 0usize);
    let mut pace = crate::control::Pace::default();
    for f in features {
        crate::control::check()?;
        require_schema(f, width)?;
        let Some(g) = f.geometry() else {
            skipped += 1;
            continue;
        };
        require_finite_paced(&g, &mut pace)?;
        let Geometry::Line(parts) = &*g else { return Err(format!("Split Line At Vertices: feature {} is not a line", f.id())) };
        if parts.is_empty() {
            skipped += 1;
        }
        let per_segment = if estimate {
            point_bytes(f.values().take(width), width)
                .saturating_add(SEGMENT_EXTRA_BYTES)
                .saturating_add(heights::bytes(f.zm().as_deref(), 2))
        } else {
            0
        };
        for part in parts {
            if pace.stop(crate::control::PACE_WORK / 1024) {
                return Err(crate::control::Cancelled.into());
            }
            if part.len() < 2 {
                skipped += 1;
            }
            let n = part.len().saturating_sub(1);
            count = count.checked_add(n).ok_or("Split Line At Vertices: too many segments")?;
            bytes = bytes.saturating_add(u64::try_from(n).unwrap_or(u64::MAX).saturating_mul(per_segment));
        }
    }
    Ok((count, estimate.then_some(bytes), skipped))
}

/// Refuses a browser output before cloning any segment attributes if its estimated memory
/// (plus the shared probe's safety margin) is unavailable.
fn check_segment_room(n: usize, need: u64, has_room: impl FnOnce(u64) -> bool) -> Result<(), String> {
    if has_room(need) {
        return Ok(());
    }
    Err(format!(
        "Split Line At Vertices: {n} segments would need about {} MiB, more than the browser can give now: select fewer features",
        need.div_ceil(1 << 20)
    ))
}

/// Allocates each segment and its attributes fallibly, including long text values.
fn segment_parts<'a>(
    pair: &[Coord],
    own: impl IntoIterator<Item = rustgis_data::ValueRef<'a>>,
    width: usize,
) -> Result<(Geometry, Vec<Value>), TryReserveError> {
    let mut coords = Vec::new();
    coords.try_reserve_exact(pair.len())?;
    coords.extend_from_slice(pair);
    let mut parts = Vec::new();
    parts.try_reserve_exact(1)?;
    parts.push(coords);
    Ok((Geometry::Line(parts), clone_attrs(own, width)?))
}

/// Copies schema-width attributes fallibly, including text, and pads missing values with null.
fn clone_attrs<'a>(own: impl IntoIterator<Item = rustgis_data::ValueRef<'a>>, width: usize) -> Result<Vec<Value>, TryReserveError> {
    let mut attrs = Vec::new();
    attrs.try_reserve_exact(width)?;
    for v in own.into_iter().take(width) {
        attrs.push(try_clone_value(v)?);
    }
    attrs.resize(width, Value::Null);
    Ok(attrs)
}

/// Splits without duplicating an unbounded attribute payload blindly: count once, probe the
/// browser's output memory, and stream each segment into the output layer fallibly. Native
/// overcommit remains OS-managed.
pub(super) fn split(inp: &dyn Inputs, p: &Json) -> Result<ToolResult, String> {
    let ds = input(inp, p, "input")?;
    if ds.geometry_type != GeometryType::Polyline {
        return Err("Split Line At Vertices needs a line layer".into());
    }
    let selected = inp.selection(s(p, "input"));
    let all = 0..if selected.is_empty() { ds.features.len() } else { 0 };
    let features = || selected.iter().copied().chain(all.clone()).filter_map(|r| ds.features.row(r));
    let (n, need, skipped) = size_segments(features(), ds.fields.len(), cfg!(target_arch = "wasm32"))?;
    if let Some(need) = need {
        check_segment_room(n, need, web_has_room)?;
    }
    let no_memory = |e: TryReserveError| format!("Split Line At Vertices: not enough memory for {n} segments: {e}");
    crate::control::begin(n);
    crate::control::check()?;
    // Each segment goes into the output layer as it is made, each part of the layer packed as it
    // fills (as a reader's are), so the segments are never held as rows whole.
    let mut segments = rustgis_data::Features::default();
    let mut pace = crate::control::Pace::default();
    for f in features() {
        crate::control::check()?;
        let Some(held) = f.geometry() else { continue };
        let Geometry::Line(parts) = &*held else { continue };
        // Each pair with where its first vertex is among the feature's, for its height and measure.
        let mut start = 0usize;
        let pairs = parts.iter().flat_map(|part| {
            let from = start;
            start = start.saturating_add(part.len());
            part.windows(2).enumerate().map(move |(i, pair)| (from.saturating_add(i), pair))
        });
        for (at, pair) in pairs {
            if pace.stop(crate::control::PACE_WORK / 1024) {
                return Err(crate::control::Cancelled.into());
            }
            let id =
                u64::try_from(segments.len()).ok().and_then(|n| n.checked_add(1)).ok_or("Split Line At Vertices: too many segments")?;
            let (line, attrs) = match segment_parts(pair, f.values(), ds.fields.len()) {
                Ok(segment) => segment,
                Err(e) => {
                    drop(segments);
                    return Err(no_memory(e));
                }
            };
            let shape = match f.zm() {
                Some(zm) => {
                    let mut taken = Taken::like(&zm);
                    taken.take(Some(&zm), at..at.saturating_add(2), false, "Split Line At Vertices")?;
                    taken.shape(line, "Split Line At Vertices")?
                }
                None => rustgis_data::Shape::flat(line),
            };
            match segments.try_push_shape(id, Some(shape), attrs) {
                Ok(()) => {
                    crate::control::advance(1);
                }
                Err(e) => {
                    drop(segments);
                    return Err(no_memory(e));
                }
            }
        }
    }
    let mut out = converted_dataset(ds, p, "Segments", GeometryType::Polyline);
    out.features = segments;
    finish(out, skipped, "Split Line At Vertices")
}

/// Rejects values without field definitions before output schema normalization could drop them.
fn require_schema(f: rustgis_data::RowRef<'_>, width: usize) -> Result<(), String> {
    if f.values().len() > width {
        return Err(format!(
            "Geometry conversion: feature {} has attribute count {} exceeding schema width {width}",
            f.id(),
            f.values().len()
        ));
    }
    Ok(())
}

/// Walks `g` in [`COORD_PACE_CHUNK`]-coordinate slices, rejecting non-finite coordinates while
/// checking Cancel via `pace` and forwarding each finite coordinate to `visit`.
fn visit_finite_coords_paced(g: &Geometry, pace: &mut crate::control::Pace, mut visit: impl FnMut(Coord)) -> Result<(), String> {
    fn visit_slice(coords: &[Coord], pace: &mut crate::control::Pace, visit: &mut impl FnMut(Coord)) -> Result<(), String> {
        if pace.stop(PART_PACE_WORK) {
            return Err(crate::control::Cancelled.into());
        }
        for chunk in coords.chunks(COORD_PACE_CHUNK) {
            if pace.stop(chunk.len()) {
                return Err(crate::control::Cancelled.into());
            }
            for &c in chunk {
                if !c.is_finite() {
                    return Err("Geometry conversion requires finite coordinates".into());
                }
                visit(c);
            }
        }
        Ok(())
    }
    match g {
        Geometry::Point(c) => {
            if !c.is_finite() {
                return Err("Geometry conversion requires finite coordinates".into());
            }
            visit(*c);
        }
        Geometry::MultiPoint(pts) => visit_slice(pts, pace, &mut visit)?,
        Geometry::Line(parts) => {
            for part in parts {
                visit_slice(part, pace, &mut visit)?;
            }
        }
        Geometry::Polygon(polys) => {
            for rings in polys {
                if rings.is_empty() && pace.stop(PART_PACE_WORK) {
                    return Err(crate::control::Cancelled.into());
                }
                for ring in rings {
                    visit_slice(ring, pace, &mut visit)?;
                }
            }
        }
    }
    Ok(())
}

/// Walks `g` in [`COORD_PACE_CHUNK`]-coordinate slices, rejecting non-finite coordinates and
/// computing its bounding [`Extent`] while checking Cancel via `pace`.
fn finite_extent_paced(g: &Geometry, pace: &mut crate::control::Pace) -> Result<Extent, String> {
    let mut extent = Extent::EMPTY;
    visit_finite_coords_paced(g, pace, |c| extent.expand(c))?;
    Ok(extent)
}

/// Rejects invalid coordinates before extent calculation or endpoint hashing can hide them,
/// checking Cancel via `pace` inside large geometries without computing an unused extent.
fn require_finite_paced(g: &Geometry, pace: &mut crate::control::Pace) -> Result<(), String> {
    visit_finite_coords_paced(g, pace, |_| {})
}

/// Returns counted loss notices, refusing a result in which every usable geometry was lost.
fn finish(out: Dataset, skipped: usize, tool: &str) -> Result<ToolResult, String> {
    if skipped > 0 && out.features.is_empty() {
        return Err(format!("{tool}: no usable output; skipped {skipped} empty or degenerate features/parts"));
    }
    // A loss with its code, so --strict, Python and MCP see it.
    let losses = if skipped == 0 {
        Vec::new()
    } else {
        vec![rustgis_data::loss::LossMessage {
            code: rustgis_data::loss::LossCode::DroppedGeometry,
            text: format!("{tool}: skipped {skipped} empty or degenerate features/parts"),
        }]
    };
    Ok(ToolResult { findings: None, losses, output: Output::Layer(out), messages: Vec::new() })
}

/// Hashes exact coordinates, normalizing signed zero to match coordinate equality.
pub(super) fn endpoint(c: &Coord) -> (u64, u64) {
    let bits = |x: f64| if x == 0.0 { 0 } else { x.to_bits() };
    (bits(c.x), bits(c.y))
}

/// Pre-counts valid line parts (`len >= 2`) across `row_ids` so [`unsplit`] reports one monotonic
/// progress total (`rows + edges`) across both edge collection and chain walking.
fn count_unsplit_edges(ds: &Dataset, row_ids: &[usize], pace: &mut crate::control::Pace) -> Result<usize, String> {
    let mut edges = 0usize;
    for &row in row_ids {
        if pace.stop(PART_PACE_WORK) {
            return Err(crate::control::Cancelled.into());
        }
        let Some(f) = ds.features.row(row) else { continue };
        let Some(shape) = f.geometry() else { continue };
        let Geometry::Line(parts) = &*shape else { continue };
        for part in parts {
            if pace.stop(PART_PACE_WORK) {
                return Err(crate::control::Cancelled.into());
            }
            if part.len() >= 2 {
                edges = edges.saturating_add(1);
            }
        }
    }
    Ok(edges)
}

/// Appends `part` (forward or reversed, optionally skipping the shared junction vertex) in
/// [`COORD_PACE_CHUNK`]-vertex slices with fallible reservation so a single huge edge checks
/// Cancel via `pace` mid-copy.
fn extend_part_paced(
    line: &mut Vec<Coord>,
    part: &[Coord],
    reverse: bool,
    skip_first: bool,
    pace: &mut crate::control::Pace,
) -> Result<(), String> {
    extend_part_for(line, part, reverse, skip_first, "Unsplit Line", pace)
}

fn extend_part_for(
    line: &mut Vec<Coord>,
    part: &[Coord],
    reverse: bool,
    skip_first: bool,
    tool: &str,
    pace: &mut crate::control::Pace,
) -> Result<(), String> {
    let slice = if !skip_first {
        part
    } else if reverse {
        part.get(..part.len().saturating_sub(1)).unwrap_or(&[])
    } else {
        part.get(1..).unwrap_or(&[])
    };
    line.try_reserve(slice.len()).map_err(|e| format!("{tool}: not enough memory for vertices: {e}"))?;
    if reverse {
        for chunk in slice.rchunks(COORD_PACE_CHUNK) {
            if pace.stop(chunk.len()) {
                return Err(crate::control::Cancelled.into());
            }
            line.extend(chunk.iter().rev().copied());
        }
    } else {
        for chunk in slice.chunks(COORD_PACE_CHUNK) {
            if pace.stop(chunk.len()) {
                return Err(crate::control::Cancelled.into());
            }
            line.extend_from_slice(chunk);
        }
    }
    Ok(())
}

/// Joins endpoint-connected parts of one dissolved group through degree-two nodes.
/// Branches (degree three or more) and crossings without endpoint vertices stay separate.
/// Two passes start open chains before pure cycles.
pub(super) fn unsplit_parts(parts: &[Vec<Coord>], tool: &str, pace: &mut crate::control::Pace) -> Result<Vec<Vec<Coord>>, String> {
    if parts.len() <= 1 {
        return Ok(parts.to_vec());
    }
    let mut nodes: HashMap<(u64, u64), Vec<(usize, bool)>> = HashMap::new();
    for (id, part) in parts.iter().enumerate() {
        if pace.stop(crate::control::PACE_WORK / 1024) {
            return Err(crate::control::Cancelled.into());
        }
        let (Some(first), Some(last)) = (part.first(), part.last()) else { continue };
        if part.len() < 2 {
            continue;
        }
        nodes.entry(endpoint(first)).or_default().push((id, false));
        nodes.entry(endpoint(last)).or_default().push((id, true));
    }
    // An end on another part's inner vertex meets that part's two edges there too: a branch.
    let mut branches: std::collections::HashSet<(u64, u64)> = std::collections::HashSet::new();
    for part in parts {
        for chunk in part.get(1..part.len().saturating_sub(1)).unwrap_or(&[]).chunks(COORD_PACE_CHUNK) {
            if pace.stop(chunk.len()) {
                return Err(crate::control::Cancelled.into());
            }
            branches.extend(chunk.iter().map(endpoint).filter(|k| nodes.contains_key(k)));
        }
    }
    let joins = |c: &Coord| -> Option<&Vec<(usize, bool)>> {
        let key = endpoint(c);
        nodes.get(&key).filter(|incident| incident.len() == 2 && !branches.contains(&key))
    };
    let mut used = vec![false; parts.len()];
    let mut out = Vec::new();
    for cycles in [false, true] {
        for (seed, part) in parts.iter().enumerate() {
            if pace.stop(crate::control::PACE_WORK / 1024) {
                return Err(crate::control::Cancelled.into());
            }
            if used.get(seed).copied().unwrap_or(true) {
                continue;
            }
            let (Some(first), Some(last)) = (part.first(), part.last()) else { continue };
            if part.len() < 2 {
                continue;
            }
            let reverse = if joins(first).is_none() {
                false
            } else if joins(last).is_none() {
                true
            } else if cycles {
                false
            } else {
                continue;
            };
            let mut line = Vec::new();
            let (mut id, mut reverse) = (seed, reverse);
            while let Some(part) = parts.get(id) {
                let Some(seen) = used.get_mut(id) else { break };
                if *seen {
                    break;
                }
                if pace.stop(crate::control::PACE_WORK / 1024) {
                    return Err(crate::control::Cancelled.into());
                }
                *seen = true;
                let skip_first = !line.is_empty();
                extend_part_for(&mut line, part, reverse, skip_first, tool, pace)?;
                let next = line.last().and_then(joins).and_then(|incident| incident.iter().find(|(other, _)| *other != id));
                let Some(&(other, at_end)) = next else { break };
                id = other;
                reverse = at_end;
            }
            if line.len() >= 2 {
                out.push(line);
            }
        }
    }
    Ok(out)
}

/// A line Unsplit Line may join to others: a part of a feature, and where its first vertex is
/// among the feature's, for its heights and measures.
struct Edge<'a> {
    part: &'a Vec<Coord>,
    row: rustgis_data::RowRef<'a>,
    at: usize,
}

/// The heights and measures of the lines Unsplit Line makes, and what it couldn't keep of them.
#[derive(Default)]
struct Joined {
    /// Parts of lines that had some, joined to one without.
    dropped: usize,
    /// Ends joined whose heights or measures differ: the vertex there has the first line's.
    differ: usize,
}

impl Joined {
    /// `line`, made of the lines of `chain` in order, each backwards with `true`: with heights when
    /// every one of them has them, and likewise measures.
    fn shape(&mut self, line: Geometry, chain: &[(&Edge<'_>, bool)]) -> Result<rustgis_data::Shape, String> {
        const TOOL: &str = "Unsplit Line";
        let all = |has: fn(&rustgis_data::Zm) -> Option<&[f64]>| {
            !chain.is_empty() && chain.iter().all(|(edge, _)| edge.row.zm().as_deref().and_then(has).is_some())
        };
        let (z, m) = (all(rustgis_data::Zm::z), all(rustgis_data::Zm::m));
        let mut taken = Taken::new(z, m);
        // The vertex the line so far ends at.
        let mut end: Option<(Cow<'_, rustgis_data::Zm>, usize)> = None;
        for (edge, reverse) in chain {
            let Some(zm) = edge.row.zm() else { continue };
            self.dropped += usize::from((zm.z().is_some() && !z) || (zm.m().is_some() && !m));
            if !z && !m {
                continue;
            }
            let (first, past) = (edge.at, edge.at.saturating_add(edge.part.len()));
            let last = past.saturating_sub(1);
            // The end that meets the line so far is its vertex already.
            let own = match (end.is_some(), reverse) {
                (false, _) => first..past,
                (true, false) => first.saturating_add(1)..past,
                (true, true) => first..last,
            };
            let (start, stop) = if *reverse { (last, first) } else { (first, last) };
            if let Some((before, at)) = &end {
                let same = |kept: bool, has: fn(&rustgis_data::Zm) -> Option<&[f64]>| {
                    let value = |zm: &rustgis_data::Zm, at: usize| has(zm).and_then(|v| v.get(at)).copied();
                    !kept || crate::heights::same(value(before, *at), value(&zm, start))
                };
                self.differ += usize::from(!same(z, rustgis_data::Zm::z) || !same(m, rustgis_data::Zm::m));
            }
            taken.take(Some(&zm), own, *reverse, TOOL)?;
            end = Some((zm, stop));
        }
        taken.shape(line, TOOL)
    }

    /// What the run says, both counts in one notice; `None` when it lost nothing.
    fn loss(&self) -> Option<rustgis_data::loss::LossMessage> {
        let dropped = (self.dropped > 0).then(|| {
            format!(
                "{} line part(s) had Z or M values (heights or measures), which were dropped: they were joined to lines without them",
                self.dropped
            )
        });
        let differ = (self.differ > 0).then(|| {
            format!(
                "{} end(s) were joined to one with another Z or M value (height or measure): the vertex there keeps the first line's",
                self.differ
            )
        });
        let said: Vec<String> = dropped.into_iter().chain(differ).collect();
        (!said.is_empty()).then(|| rustgis_data::loss::LossMessage {
            code: rustgis_data::loss::LossCode::DroppedZm,
            text: format!("Unsplit Line: {}", said.join("; ")),
        })
    }
}

/// Joins endpoint-connected parts only through degree-two nodes with identical attributes.
/// Crossings without endpoint vertices are untouched. Two passes start open chains before cycles.
pub(super) fn unsplit(inp: &dyn Inputs, p: &Json) -> Result<ToolResult, String> {
    let ds = input(inp, p, "input")?;
    if ds.geometry_type != GeometryType::Polyline {
        return Err("Unsplit Line needs a line layer".into());
    }
    let mut out = converted_dataset(ds, p, "Unsplit", GeometryType::Polyline);
    out.features.add_columns(out.fields.len(), Value::Null);
    let row_ids = rows(inp, p, "input", ds);
    // The rows' lines, which the edges borrow their parts from: borrowed where they are kept.
    let mut shapes = Vec::with_capacity(row_ids.len());
    for (i, &row) in row_ids.iter().enumerate() {
        if i > 0 && i % 4096 == 0 {
            crate::control::check()?;
        }
        shapes.push(ds.features.geometry(row));
    }
    let mut edges: Vec<Edge<'_>> = Vec::new();
    let mut nodes: HashMap<_, Vec<(usize, bool)>> = HashMap::new();
    let mut skipped = 0;
    let mut pace = crate::control::Pace::default();
    let edge_count = count_unsplit_edges(ds, &row_ids, &mut pace)?;
    crate::control::begin(row_ids.len().saturating_add(edge_count));
    crate::control::check()?;
    for (&row, g) in row_ids.iter().zip(&shapes) {
        crate::control::check()?;
        unsplit_collect_row(ds, row, g.as_deref(), &mut edges, &mut nodes, &mut skipped, &mut pace)?;
        crate::control::advance(1);
    }
    // An endpoint is traversable only when both incident edges have the same attributes.
    let joins = |c: &Coord| -> Option<&Vec<(usize, bool)>> {
        let incident = nodes.get(&endpoint(c))?;
        let [(a, _), (b, _)] = incident.as_slice() else { return None };
        let (a, b) = (edges.get(*a)?.row, edges.get(*b)?.row);
        (0..ds.fields.len()).all(|i| a.value(i) == b.value(i)).then_some(incident)
    };
    let mut used = vec![false; edges.len()];
    // The lines of the one being joined, in order, and which run backwards.
    let mut chain: Vec<(&Edge<'_>, bool)> = Vec::new();
    let mut joined = Joined::default();
    for cycles in [false, true] {
        for (seed, Edge { part, row, .. }) in edges.iter().enumerate() {
            if pace.stop(crate::control::PACE_WORK / 1024) {
                return Err(crate::control::Cancelled.into());
            }
            if used.get(seed).copied().unwrap_or(true) {
                continue;
            }
            let (Some(first), Some(last)) = (part.first(), part.last()) else { continue };
            let reverse = if joins(first).is_none() {
                false
            } else if joins(last).is_none() {
                true
            } else if cycles {
                false
            } else {
                continue;
            };
            let mut line = Vec::new();
            let (mut id, mut reverse) = (seed, reverse);
            chain.clear();
            while let Some(edge) = edges.get(id) {
                let Some(seen) = used.get_mut(id) else { break };
                if *seen {
                    break;
                }
                crate::control::check()?;
                *seen = true;
                let skip_first = !line.is_empty();
                extend_part_paced(&mut line, edge.part, reverse, skip_first, &mut pace)?;
                chain.push((edge, reverse));
                crate::control::advance(1);
                let next = line.last().and_then(joins).and_then(|incident| incident.iter().find(|(other, _)| *other != id));
                let Some(&(other, at_end)) = next else { break };
                id = other;
                reverse = at_end;
            }
            let attrs =
                clone_attrs(row.values(), ds.fields.len()).map_err(|e| format!("Unsplit Line: not enough memory for attributes: {e}"))?;
            out.features.try_reserve_rows(1).map_err(|e| format!("Unsplit Line: not enough memory for output rows: {e}"))?;
            let shape = joined.shape(Geometry::Line(vec![line]), &chain)?;
            out.push_next_shape(Some(shape), attrs);
        }
    }
    let mut result = finish(out, skipped, "Unsplit Line")?;
    result.losses.extend(joined.loss());
    Ok(result)
}

fn unsplit_collect_row<'a>(
    ds: &'a Dataset,
    row: usize,
    g: Option<&'a Geometry>,
    edges: &mut Vec<Edge<'a>>,
    nodes: &mut HashMap<(u64, u64), Vec<(usize, bool)>>,
    skipped: &mut usize,
    pace: &mut crate::control::Pace,
) -> Result<(), String> {
    let Some(f) = ds.features.row(row) else { return Ok(()) };
    require_schema(f, ds.fields.len())?;
    let Some(g) = g else {
        *skipped += 1;
        return Ok(());
    };
    require_finite_paced(g, pace)?;
    let Geometry::Line(parts) = g else {
        return Err(format!("Unsplit Line: feature {} is not a line", f.id()));
    };
    if parts.is_empty() {
        *skipped += 1;
    }
    let mut start = 0usize;
    for part in parts {
        if pace.stop(crate::control::PACE_WORK / 1024) {
            return Err(crate::control::Cancelled.into());
        }
        let at = start;
        start = start.saturating_add(part.len());
        let (Some(first), Some(last)) = (part.first(), part.last()) else {
            *skipped += 1;
            continue;
        };
        if part.len() < 2 {
            *skipped += 1;
            continue;
        }
        let id = edges.len();
        nodes.entry(endpoint(first)).or_default().push((id, false));
        nodes.entry(endpoint(last)).or_default().push((id, true));
        edges.push(Edge { part, row: f, at });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A short input's text must be charged for every output segment; capacity refusal is
    /// tested without allocating a huge output or relying on a real browser OOM.
    #[test]
    fn split_estimates_repeated_text_and_refuses_unavailable_memory() {
        let features: rustgis_data::Features = vec![Feature::new(
            1,
            Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(2.0, 0.0), Coord::new(3.0, 0.0)]])),
            vec![Value::Text("x".repeat(4096))],
        )]
        .into();
        let (n, need, skipped) = size_segments(features.rows(), 1, true).unwrap();
        assert_eq!((n, skipped), (3, 0));
        let need = need.unwrap();
        assert!(need >= 3 * (4096 + SEGMENT_EXTRA_BYTES));
        assert!(
            check_segment_room(n, need, |asked| {
                assert_eq!(asked, need);
                true
            })
            .is_ok()
        );
        assert!(check_segment_room(n, need, |_| false).unwrap_err().contains("3 segments"));
        assert_eq!(size_segments(features.rows(), 1, false).unwrap(), (3, None, 0));
    }

    struct One(Dataset);

    impl Inputs for One {
        fn dataset(&self, name: &str) -> Option<&Dataset> {
            (name == "input").then_some(&self.0)
        }
        fn selection(&self, _: &str) -> &[usize] {
            &[]
        }
    }

    fn poly_square(x: f64) -> Geometry {
        let ring = vec![Coord::new(x, 0.0), Coord::new(x + 1.0, 0.0), Coord::new(x + 1.0, 1.0), Coord::new(x, 0.0)];
        Geometry::Polygon(vec![vec![ring]])
    }

    #[test]
    fn convert_checks_cancel_and_reports_progress() {
        use crate::control::Control;

        let mut ds = Dataset::new("input", GeometryType::Polygon, vec![Field::new("id", FieldType::Integer)]);
        for i in 0..4 {
            ds.push_next(Some(poly_square(i as f64 * 2.0)), vec![Value::Int(i)]);
        }
        ds.push_next(None, vec![Value::Int(4)]);
        let inp = One(ds);
        let params = serde_json::json!({"input": "input"});

        for tool in ["polygonToLine", "featureEnvelopeToPolygon"] {
            let counting = Control::cancelled_at_look(u64::MAX);
            crate::run_with(tool, &inp, &params, &counting).unwrap();
            assert_eq!(counting.progress(), Some((5, 5)), "{tool}");
            assert_eq!(counting.looked(), 6, "{tool}");

            let cancelled = Control::cancelled_at_look(4);
            let err = crate::run_with(tool, &inp, &params, &cancelled).unwrap_err();
            assert!(err.contains("cancelled"), "{tool}: {err}");
            assert_eq!(cancelled.looked(), 4, "{tool}");
            assert_eq!(cancelled.progress(), Some((2, 5)), "{tool}");
        }

        // Single multipolygon with 1,500 rings cancels inside the ring loop via Pace.
        let ring = vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(1.0, 1.0), Coord::new(0.0, 0.0)];
        let mut rings = Vec::with_capacity(1500);
        for _ in 0..1500 {
            rings.push(ring.clone());
        }
        let mut poly_ds = Dataset::new("input", GeometryType::Polygon, vec![]);
        poly_ds.push_next(Some(Geometry::Polygon(vec![rings])), vec![]);
        let poly_inp = One(poly_ds);

        let counting_rings = Control::cancelled_at_look(u64::MAX);
        crate::run_with("polygonToLine", &poly_inp, &params, &counting_rings).unwrap();
        assert_eq!(counting_rings.looked(), 3);

        let cancel_ring = Control::cancelled_at_look(3);
        let err = crate::run_with("polygonToLine", &poly_inp, &params, &cancel_ring).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(cancel_ring.looked(), 3);

        // 800 rings of 1,200 vertices: per-ring and per-chunk units together cross PACE_WORK, so Cancel is looked at inside the ring loop.
        let make_heavy_rings = |verts: usize| {
            let mut ring = Vec::with_capacity(verts);
            for i in 0..verts {
                ring.push(Coord::new(i as f64, 0.0));
            }
            let rings = vec![ring; 800];
            let mut d = Dataset::new("input", GeometryType::Polygon, vec![]);
            d.push_next(Some(Geometry::Polygon(vec![rings])), vec![]);
            One(d)
        };
        let counting_small = Control::cancelled_at_look(u64::MAX);
        crate::run_with("polygonToLine", &make_heavy_rings(4), &params, &counting_small).unwrap();
        assert_eq!(counting_small.looked(), 2);

        let cancel_verts = Control::cancelled_at_look(3);
        let err = crate::run_with("polygonToLine", &make_heavy_rings(1_200), &params, &cancel_verts).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(cancel_verts.looked(), 3);
    }

    #[test]
    fn copy_ring_paced_cancels_mid_ring_across_chunks() {
        use crate::control::{Control, PACE_WORK, Pace};

        let verts = COORD_PACE_CHUNK + 4_464;
        let big_ring: Vec<Coord> = (0..verts).map(|i| Coord::new(i as f64, 0.0)).collect();

        // Prime Pace so chunk 1 (COORD_PACE_CHUNK) stays below PACE_WORK and chunk 2 crosses it mid-ring.
        let cancel_mid = Control::cancelled_at_look(1);
        let err = crate::run_under("copy_ring_paced", &cancel_mid, || {
            let mut pace = Pace::default();
            assert!(!pace.stop(PACE_WORK - verts));
            copy_ring_paced(&big_ring, "Polygon To Line", &mut pace)
        })
        .unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(cancel_mid.looked(), 1);

        let counting = Control::cancelled_at_look(u64::MAX);
        let copied = crate::run_under("copy_ring_paced", &counting, || {
            let mut pace = Pace::default();
            assert!(!pace.stop(PACE_WORK - verts));
            copy_ring_paced(&big_ring, "Polygon To Line", &mut pace)
        })
        .unwrap();
        assert_eq!(counting.looked(), 1);
        assert_eq!(copied.len(), verts + 1);
        assert_eq!(copied.first(), copied.last());
    }

    #[test]
    fn finite_extent_paced_cancels_mid_ring_and_rejects_non_finite() {
        use crate::control::{Control, PACE_WORK, Pace};

        let verts = COORD_PACE_CHUNK + 1_024;
        let big_ring: Vec<Coord> = (0..verts).map(|i| Coord::new(i as f64, -(i as f64))).collect();
        let geom = Geometry::Polygon(vec![vec![big_ring]]);

        // Prime Pace so chunk 1 stays below PACE_WORK and chunk 2 triggers Cancel mid-scan.
        let cancel_mid = Control::cancelled_at_look(1);
        let err = crate::run_under("finite_extent_paced", &cancel_mid, || {
            let mut pace = Pace::default();
            assert!(!pace.stop(PACE_WORK - PART_PACE_WORK - verts));
            finite_extent_paced(&geom, &mut pace)
        })
        .unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(cancel_mid.looked(), 1);

        let counting = Control::cancelled_at_look(u64::MAX);
        let ext = crate::run_under("finite_extent_paced", &counting, || {
            let mut pace = Pace::default();
            assert!(!pace.stop(PACE_WORK - PART_PACE_WORK - verts));
            finite_extent_paced(&geom, &mut pace)
        })
        .unwrap();
        assert_eq!(counting.looked(), 1);
        assert_eq!(ext, geom.extent());

        let bad = Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(f64::NAN, 1.0)]]);
        let mut pace = Pace::default();
        assert!(finite_extent_paced(&bad, &mut pace).unwrap_err().contains("finite"));
    }

    #[test]
    fn extend_part_paced_cancels_mid_part_forward_and_reversed() {
        use crate::control::{Control, PACE_WORK, Pace};

        let verts = COORD_PACE_CHUNK + 2_048;
        let part: Vec<Coord> = (0..verts).map(|i| Coord::new(i as f64, 0.0)).collect();

        for reverse in [false, true] {
            let cancel_mid = Control::cancelled_at_look(1);
            let err = crate::run_under("extend_part_paced", &cancel_mid, || {
                let mut pace = Pace::default();
                let copied = verts - 1;
                assert!(!pace.stop(PACE_WORK - copied));
                let mut line = vec![Coord::new(-1.0, 0.0)];
                extend_part_paced(&mut line, &part, reverse, true, &mut pace)
            })
            .unwrap_err();
            assert!(err.contains("cancelled"), "reverse={reverse}: {err}");
            assert_eq!(cancel_mid.looked(), 1);

            let counting = Control::cancelled_at_look(u64::MAX);
            let out = crate::run_under("extend_part_paced", &counting, || {
                let mut pace = Pace::default();
                let copied = verts - 1;
                assert!(!pace.stop(PACE_WORK - copied));
                let mut line = vec![Coord::new(-1.0, 0.0)];
                extend_part_paced(&mut line, &part, reverse, true, &mut pace)?;
                Ok::<_, String>(line)
            })
            .unwrap();
            assert_eq!(counting.looked(), 1);
            assert_eq!(out.len(), verts);
            assert_eq!(out[0], Coord::new(-1.0, 0.0));
            if reverse {
                assert_eq!(out[1], Coord::new((verts - 2) as f64, 0.0));
                assert_eq!(out[verts - 1], Coord::new(0.0, 0.0));
            } else {
                assert_eq!(out[1], Coord::new(1.0, 0.0));
                assert_eq!(out[verts - 1], Coord::new((verts - 1) as f64, 0.0));
            }
        }
    }

    #[test]
    fn split_checks_cancel_and_reports_progress() {
        use crate::control::Control;

        // 4 polyline features, 3 vertices each (2 segments each => n = 8).
        let mut ds = Dataset::new("input", GeometryType::Polyline, vec![Field::new("id", FieldType::Integer)]);
        for i in 0..4 {
            let x = i as f64 * 10.0;
            ds.push_next(
                Some(Geometry::Line(vec![vec![Coord::new(x, 0.0), Coord::new(x + 1.0, 0.0), Coord::new(x + 2.0, 0.0)]])),
                vec![Value::Int(i)],
            );
        }
        let inp = One(ds);
        let params = serde_json::json!({"input": "input"});

        let counting = Control::cancelled_at_look(u64::MAX);
        crate::run_with("splitLineAtVertices", &inp, &params, &counting).unwrap();
        assert_eq!(counting.progress(), Some((8, 8)));
        assert_eq!(counting.looked(), 9);

        let cancel_sizing = Control::cancelled_at_look(2);
        let err = crate::run_with("splitLineAtVertices", &inp, &params, &cancel_sizing).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(cancel_sizing.looked(), 2);
        assert_eq!(cancel_sizing.progress(), None);

        let cancel_reserve = Control::cancelled_at_look(5);
        let err = crate::run_with("splitLineAtVertices", &inp, &params, &cancel_reserve).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(cancel_reserve.looked(), 5);
        assert_eq!(cancel_reserve.progress(), Some((0, 8)));

        let cancel_emit = Control::cancelled_at_look(7);
        let err = crate::run_with("splitLineAtVertices", &inp, &params, &cancel_emit).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(cancel_emit.looked(), 7);
        assert_eq!(cancel_emit.progress(), Some((2, 8)));

        // Single long line with 2,500 vertices (2,499 segments) cancels mid-line via Pace.
        let mut long_ds = Dataset::new("input", GeometryType::Polyline, vec![]);
        let coords: Vec<Coord> = (0..2500).map(|i| Coord::new(i as f64, 0.0)).collect();
        long_ds.push_next(Some(Geometry::Line(vec![coords])), vec![]);
        let long_inp = One(long_ds);

        let counting_long = Control::cancelled_at_look(u64::MAX);
        crate::run_with("splitLineAtVertices", &long_inp, &params, &counting_long).unwrap();
        assert_eq!(counting_long.progress(), Some((2499, 2499)));
        assert_eq!(counting_long.looked(), 5);

        let cancel_long = Control::cancelled_at_look(4);
        let err = crate::run_with("splitLineAtVertices", &long_inp, &params, &cancel_long).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(cancel_long.looked(), 4);
        assert_eq!(cancel_long.progress(), Some((1023, 2499)));
    }

    #[test]
    fn unsplit_checks_cancel_and_reports_progress() {
        use crate::control::Control;

        // 4 connected 2-vertex line features forming a 4-edge chain with identical attribute.
        let mut ds = Dataset::new("input", GeometryType::Polyline, vec![Field::new("road", FieldType::Text)]);
        for i in 0..4 {
            let x = i as f64;
            ds.push_next(Some(Geometry::Line(vec![vec![Coord::new(x, 0.0), Coord::new(x + 1.0, 0.0)]])), vec![Value::Text("main".into())]);
        }
        let inp = One(ds);
        let params = serde_json::json!({"input": "input"});

        // Shared monotonic progress across 4 input rows + 4 collected edges = 8.
        let counting = Control::cancelled_at_look(u64::MAX);
        let res = crate::run_with("unsplitLine", &inp, &params, &counting).unwrap();
        let Output::Layer(out) = res.output else { panic!("expected layer") };
        assert_eq!(out.features.len(), 1);
        assert_eq!(counting.progress(), Some((8, 8)));
        assert_eq!(counting.looked(), 9);

        let cancel_input = Control::cancelled_at_look(3);
        let err = crate::run_with("unsplitLine", &inp, &params, &cancel_input).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(cancel_input.looked(), 3);
        assert_eq!(cancel_input.progress(), Some((1, 8)));

        let cancel_chain = Control::cancelled_at_look(7);
        let err = crate::run_with("unsplitLine", &inp, &params, &cancel_chain).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(cancel_chain.looked(), 7);
        assert_eq!(cancel_chain.progress(), Some((5, 8)));
    }
}
