//! Service areas and origin–destination cost matrices over a line layer (#2344), searched on the
//! network a route uses ([`crate::network::Graph`]): lines join where their vertices coincide,
//! or at fewer of those places when asked ([`crate::network::Joins`]), and each line's length, on the
//! WGS 84 ellipsoid, is multiplied by its cost field's value.
use super::*;
use crate::network::{Graph, Joins, Placed, Search, Start};
pub(super) mod trace;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The most breaks a service area takes.
const MAX_BREAKS: usize = 32;
/// The most rows a cost matrix may hold.
const MAX_PAIRS: usize = 10_000_000;
/// Estimated retained bytes per OD Cost Matrix output row across the intermediate `(usize, f64, f64)`
/// vector, final five-column table, and `Vec` growth margin.
const OD_PAIR_BYTES: usize = (std::mem::size_of::<(usize, f64, f64)>()
    + std::mem::size_of::<u64>()
    + std::mem::size_of::<Option<rustgis_data::Geometry>>()
    + 5 * std::mem::size_of::<rustgis_data::Value>())
    * 5
    / 4;
/// Fewest network segments before Service Area splits its segment pass across worker threads.
const SERVICE_AREA_PARALLEL_MIN_SEGMENTS: usize = 4096;
/// How far a point may be moved onto the network when no snap distance is given, in metres.
const SNAP_M: f64 = 1000.0;

/// Maximum OD Cost Matrix rows allowed within `budget` after `fixed` graph and search scratch.
fn od_max_pairs(budget: usize, fixed: usize) -> usize {
    (budget.saturating_sub(fixed) / OD_PAIR_BYTES).min(MAX_PAIRS)
}

/// What both tools read first: the network's layer and graph, the unit costs are given and
/// written in, how far points may be moved onto the network, and the notices about the network.
struct Network<'a> {
    ds: &'a Dataset,
    graph: Graph,
    unit_m: f64,
    snap_m: f64,
    notes: Vec<String>,
    /// Features and segments left out of the network or point placement.
    losses: Vec<rustgis_data::loss::LossMessage>,
}

/// Reads the `network`, `costField`, `connect`, `levelField`, `units` and `snapDistance` parameters and builds (or reuses)
/// the graph over the network's selected lines, counting lines with no cost or closed by it, and
/// segments with invalid coordinates, in notices. An error when no line is left to search.
fn network<'a>(inp: &'a dyn Inputs, p: &Json, tool: &str) -> Result<Network<'a>, String> {
    let ds = input(inp, p, "network")?;
    if ds.geometry_type != GeometryType::Polyline {
        return Err(format!("{tool} searches a line layer; '{}' holds no lines", ds.name));
    }
    let cost_field =
        match s(p, "costField").trim() {
            "" => None,
            name => Some(ds.field_index(name).ok_or_else(|| {
                rustgis_data::error::ErrorCode::FieldNotFound.message(format!("'{}' has no field named '{name}'", ds.name))
            })?),
        };
    let joins = Joins::read(ds, p)?;
    let unit_m = to_metres(1.0, s(p, "units"))?;
    let snap_m = match p.get("snapDistance").filter(|v| !v.is_null() && v.as_str().is_none_or(|t| !t.trim().is_empty())) {
        None => SNAP_M,
        Some(_) => num(p, "snapDistance").filter(|d| *d >= 0.0).ok_or("Snap Distance must be a number of metres, 0 or more")?,
    };
    let mut rows = rows(inp, p, "network", ds);
    rows.sort_unstable();
    rows.dedup();
    let mut notes = Vec::new();
    // A line joins the network through its segments: one with no part of two vertices has none.
    let has_segment = |r: usize| match ds.features.geometry(r) {
        Some(Geometry::Line(parts)) => parts.iter().any(|part| part.len() >= 2),
        _ => false,
    };
    let no_line = rows.iter().filter(|&&r| !has_segment(r)).count();
    let mut losses = Vec::new();
    if no_line > 0 {
        let text = format!("{tool}: {no_line} feature(s) of '{}' have no line, and were left out of the network", ds.name);
        losses.push(rustgis_data::loss::LossMessage { code: rustgis_data::loss::LossCode::DroppedFeature, text });
    }
    if let Some(fi) = cost_field {
        // As a route reads them: no number costs the length alone, zero or less closes the line.
        let (mut missing, mut closed) = (0usize, 0usize);
        for &r in &rows {
            crate::control::check()?;
            // Only lines join the network; what has no line is counted once, above.
            if !has_segment(r) {
                continue;
            }
            match ds.value(r, fi).as_f64() {
                Some(w) if w.is_finite() && w > 0.0 => {}
                Some(_) => closed += 1,
                None => missing += 1,
            }
        }
        let field = ds.fields.get(fi).map_or("", |f| f.name.as_str());
        if missing > 0 {
            notes.push(format!("{tool}: {missing} line(s) of '{}' have no number in {field}, and cost their length", ds.name));
        }
        if closed > 0 {
            notes.push(format!("{tool}: {closed} line(s) of '{}' cost zero or less in {field}, and are closed", ds.name));
        }
    }
    let graph = Graph::of(ds, &rows, cost_field, joins)?;
    notes.extend(graph.join_notes(ds, joins).into_iter().map(|note| format!("{tool}: {note}")));
    if graph.overflowing() > 0 {
        let field = cost_field.and_then(|fi| ds.fields.get(fi)).map_or("", |f| f.name.as_str());
        losses.push(rustgis_data::loss::LossMessage {
            code: rustgis_data::loss::LossCode::DroppedFeature,
            text: format!(
                "{tool}: {} line(s) of '{}' cost so much in {field} that a segment's cost is past the largest number, and are closed",
                graph.overflowing(),
                ds.name
            ),
        });
    }
    // Left out of the network, as the route command leaves them out of its own.
    if graph.skipped_segments() > 0 {
        losses.push(rustgis_data::loss::LossMessage {
            code: rustgis_data::loss::LossCode::DroppedGeometry,
            text: format!(
                "{tool}: {} segment(s) of '{}' with invalid coordinates were left out of the network",
                graph.skipped_segments(),
                ds.name
            ),
        });
    }
    if graph.segments() == 0 {
        // What left no lines is said with it: the notes would be lost with the run.
        let said: Vec<&str> = notes.iter().map(String::as_str).chain(losses.iter().map(|l| l.text.as_str())).collect();
        let why = if said.is_empty() { String::new() } else { format!(" ({})", said.join("; ")) };
        return Err(format!("'{}' has no lines to search{why}", ds.name));
    }
    Ok(Network { ds, graph, unit_m, snap_m, notes, losses })
}

fn point_rows(inp: &dyn Inputs, p: &Json, key: &str, ds: &Dataset) -> Vec<usize> {
    let mut rows = rows(inp, p, key, ds);
    rows.sort_unstable();
    rows.dedup();
    rows
}

type Places = Vec<(u64, Placed)>;

/// Place each selected row once per dataset so each omission is counted once.
/// Identical roles share the first result. Distinct layers can have the same name.
fn place_roles(
    inp: &dyn Inputs,
    p: &Json,
    first: &str,
    second: &str,
    net: &mut Network<'_>,
    tool: &str,
) -> Result<(Places, Option<Places>), String> {
    let ds = input(inp, p, first)?;
    if !std::ptr::eq(ds, input(inp, p, second)?) {
        return Ok((place(inp, p, first, None, net, tool)?.0, Some(place(inp, p, second, None, net, tool)?.0)));
    }
    place(inp, p, first, Some(second), net, tool)
}

/// The features of a point layer moved onto the network, in layer order, as (feature id, place),
/// with a notice for each kind left out: no point, several points, or too far from the network.
/// An error when no required point is left. Barriers are optional.
/// Sorting and deduplicating each selection and their union runs to completion between checks.
fn place(
    inp: &dyn Inputs,
    p: &Json,
    key: &str,
    second: Option<&str>,
    net: &mut Network<'_>,
    tool: &str,
) -> Result<(Places, Option<Places>), String> {
    let ds = input(inp, p, key)?;
    if ds.geometry_type != GeometryType::Point {
        return Err(format!("{tool} places points; '{}' holds no points", ds.name));
    }
    let first = point_rows(inp, p, key, ds);
    let other =
        second.filter(|k| selection_of(inp, p, k) != selection_of(inp, p, key)).map(|k| point_rows(inp, p, k, ds)).filter(|r| *r != first);
    let mut union;
    let rows = if let Some(other) = &other {
        crate::control::check()?;
        union = first.clone();
        union.extend_from_slice(other);
        union.sort_unstable();
        union.dedup();
        crate::control::check()?;
        &union
    } else {
        &first
    };
    enum Got {
        Placed(u64, Placed),
        NoPoint,
        Several,
        Far,
    }
    let (graph, snap_m) = (&net.graph, net.snap_m);
    // The graph is in longitude/latitude: each point is given there from the system its layer
    // holds it in (the one the run works in, [`Inputs::work_crs`]); one that can't be has no
    // usable point.
    let to = ds.lonlat_conversion()?;
    crate::control::begin(rows.len());
    let got = crate::parallel::try_map(
        rows,
        64,
        || (),
        |_, _, &r| {
            let Some(f) = ds.features.row(r) else { return Ok(Got::NoPoint) };
            let at = match f.geometry() {
                Some(Geometry::Point(c)) => *c,
                Some(Geometry::MultiPoint(v)) => match v.as_slice() {
                    [] => return Ok(Got::NoPoint),
                    [c] => *c,
                    _ => return Ok(Got::Several),
                },
                _ => return Ok(Got::NoPoint),
            };
            let Some(at) = to.point(at).filter(|c| c.is_finite() && c.y.abs() <= 90.0) else { return Ok(Got::NoPoint) };
            Ok::<_, String>(graph.place(at, snap_m, tool == "Trace Network")?.map_or(Got::Far, |placed| Got::Placed(f.id(), placed)))
        },
    )?;
    let (mut placed, mut no_point, mut several, mut far) = (Vec::new(), 0usize, 0usize, 0usize);
    let mut extra = other.as_ref().map(|_| Vec::new());
    let mut far_first = false;
    let mut far_second = false;
    let mut pace = crate::control::Pace::default();
    for (&row, g) in rows.iter().zip(got) {
        if pace.stop(4096) {
            return Err(crate::control::Cancelled.into());
        }
        let in_first = other.is_none() || first.binary_search(&row).is_ok();
        let in_second = other.as_ref().is_some_and(|v| v.binary_search(&row).is_ok());
        match g {
            Got::Placed(id, at) => {
                if in_first {
                    placed.push((id, at));
                }
                if in_second && let Some(v) = &mut extra {
                    v.push((id, at));
                }
            }
            Got::NoPoint => no_point += 1,
            Got::Several => several += 1,
            Got::Far => {
                far += 1;
                far_first |= in_first;
                far_second |= in_second;
            }
        }
    }
    let name = &ds.name;
    let mut dropped = |text| net.losses.push(rustgis_data::loss::LossMessage { code: rustgis_data::loss::LossCode::DroppedFeature, text });
    if no_point > 0 {
        dropped(format!("{tool}: {no_point} feature(s) of '{name}' have no usable point, and were left out"));
    }
    if several > 0 {
        dropped(format!("{tool}: {several} feature(s) of '{name}' hold several points, and were left out"));
    }
    if far > 0 {
        let snap = rustgis_geom::format_distance(snap_m);
        dropped(format!("{tool}: {far} feature(s) of '{name}' lie more than {snap} from '{}', and were left out", net.ds.name));
    }
    let missing = |count: usize, too_far: bool| {
        let mut why = format!("none of the {count} feature(s) of '{name}' could be placed on '{}'", net.ds.name);
        if too_far {
            why.push_str("; a larger Snap Distance may reach them");
        }
        why
    };
    if placed.is_empty() && key != "barriers" {
        return Err(missing(first.len(), far_first));
    }
    if second != Some("barriers")
        && let (Some(rows), Some(v)) = (&other, &extra)
        && v.is_empty()
    {
        return Err(missing(rows.len(), far_second));
    }
    Ok((placed, extra))
}

/// The service area's breaks, ascending, in the tool's units: numbers separated by commas or
/// spaces, a number, or a list of them.
fn breaks(p: &Json) -> Result<Vec<f64>, String> {
    let bad = || "Breaks must be numbers above 0, such as 5, 10, 15".to_string();
    let mut out = match p.get("breaks") {
        Some(Json::Number(n)) => vec![n.as_f64().ok_or_else(bad)?],
        Some(Json::String(t)) => t
            .split([',', ' ', ';'])
            .filter(|v| !v.trim().is_empty())
            .map(|v| v.trim().parse::<f64>().map_err(|_| bad()))
            .collect::<Result<_, _>>()?,
        Some(Json::Array(a)) => a.iter().map(|v| v.as_f64().ok_or_else(bad)).collect::<Result<_, _>>()?,
        _ => return Err("Breaks are required, such as 5, 10, 15".into()),
    };
    if out.is_empty() || out.iter().any(|b| !b.is_finite() || *b <= 0.0) {
        return Err(bad());
    }
    out.sort_by(f64::total_cmp);
    out.dedup();
    if out.len() > MAX_BREAKS {
        return Err(format!("Service Area takes at most {MAX_BREAKS} breaks"));
    }
    Ok(out)
}

/// The parts of a stretch of network from `p` (reached at cost `cp`, from start `lp`) to `q`
/// (`cq`, `lq`), costing `c` from end to end, that each band of `limits` reaches: (band, start,
/// from, to), `from` and `to` being fractions of the way from `p` to `q`. A place on it costs the
/// lesser of reaching it from either end, so the cost rises from each end to a peak between them;
/// a part is reached from the end it lies on the side of.
fn bands(cp: f64, cq: f64, c: f64, lp: Option<usize>, lq: Option<usize>, limits: &[f64]) -> Vec<(usize, usize, f64, f64)> {
    let peak = match (cp.is_finite(), cq.is_finite()) {
        (false, false) => return Vec::new(),
        (true, false) => 1.0,
        (false, true) => 0.0,
        (true, true) => ((cq - cp + c) / (2.0 * c)).clamp(0.0, 1.0),
    };
    let mut out = Vec::new();
    let mut lo = 0.0;
    for (k, &hi) in limits.iter().enumerate() {
        if let Some(lp) = lp.filter(|_| cp.is_finite()) {
            let (from, to) = (((lo - cp) / c).max(0.0), ((hi - cp) / c).min(peak));
            if to > from {
                out.push((k, lp, from, to));
            }
        }
        if let Some(lq) = lq.filter(|_| cq.is_finite()) {
            let (from, to) = ((1.0 - (hi - cq) / c).max(peak), (1.0 - (lo - cq) / c).min(1.0));
            if to > from {
                out.push((k, lq, from, to));
            }
        }
        lo = hi;
    }
    out.sort_by(|a, b| a.2.total_cmp(&b.2));
    out
}

/// The place a fraction `t` of the way from `a` to `b`, exactly `a` and `b` at the ends. A segment
/// across ±180° is followed the short way, as it is measured, and each place written within
/// −180° to 180°, as the line's own vertices are.
fn along(a: Coord, b: Coord, t: f64) -> Coord {
    if t <= 0.0 {
        a
    } else if t >= 1.0 {
        b
    } else {
        let dx = b.x - a.x;
        let dx = if dx.abs() > 180.0 { (dx + 180.0).rem_euclid(360.0) - 180.0 } else { dx };
        let x = a.x + t * dx;
        let x = if (-180.0..=180.0).contains(&x) { x } else { (x + 180.0).rem_euclid(360.0) - 180.0 };
        Coord::new(x, a.y + t * (b.y - a.y))
    }
}

/// Service Area: the lines reached within each break from the nearest facility, each line cut
/// where a break or the facility it is nearest changes. One search from every facility at once,
/// then a parallel pass over the network's segments whose chunks merge in source order.
pub(super) fn service_area(inp: &dyn Inputs, p: &Json) -> Result<ToolResult, String> {
    service_area_on(inp, p, None)
}

/// [`service_area`] with the segment pass run on `threads` threads (none: sized from
/// `rustgis_data::threads` above [`SERVICE_AREA_PARALLEL_MIN_SEGMENTS`]).
pub(super) fn service_area_on(inp: &dyn Inputs, p: &Json, threads: Option<usize>) -> Result<ToolResult, String> {
    const TOOL: &str = "Service Area";
    let mut net = network(inp, p, TOOL)?;
    let breaks = breaks(p)?;
    let limits: Vec<f64> = breaks.iter().map(|b| b * net.unit_m).collect();
    let (facilities, _) = place(inp, p, "facilities", None, &mut net, TOOL)?;
    let graph = &net.graph;
    let starts: Vec<Start> = facilities.iter().enumerate().flat_map(|(i, (_, at))| graph.starts(at, i)).collect();
    let mut search = Search::new(graph);
    search.run(graph, &starts, limits.last().copied().unwrap_or(0.0), true, |_, _| false)?;

    // A facility's own segment is reached from the facility itself, at no cost, as well as from
    // its ends: the segment is cut there.
    let mut on: HashMap<usize, Vec<(f64, Coord, usize)>> = HashMap::new();
    for (i, (_, at)) in facilities.iter().enumerate() {
        on.entry(at.seg).or_default().push((at.to_a, at.at, i));
    }
    for v in on.values_mut() {
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
    }
    // Each line's parts in each band, from each facility, joined where they meet.
    let seg_count = graph.segments();
    // Each worker may hold one segment's stop list (its facilities plus both segment ends) with
    // `Vec` growth headroom alongside per-chunk output scratch.
    let largest_stops = on.values().map(|v| v.len()).max().unwrap_or(0).saturating_add(2);
    let per_thread_scratch =
        (256usize << 10).saturating_add(largest_stops.saturating_mul(std::mem::size_of::<(Coord, f64, Option<usize>)>()).saturating_mul(2));
    let threads = threads
        .unwrap_or_else(|| crate::parallel::threads_for_scratch(seg_count, SERVICE_AREA_PARALLEL_MIN_SEGMENTS, per_thread_scratch))
        .max(1);
    // Partition segments at feature (`sg.row`) boundaries so chunks own disjoint `(row, band,
    // facility)` keys in ascending row order and stream directly into `out` without building a
    // second merged `BTreeMap` copy of the output.
    let chunk_size = seg_count.div_ceil(threads).max(1);
    let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
    let mut start = 0usize;
    let mut pace = crate::control::Pace::default();
    while start < seg_count {
        if pace.stop(4096) {
            return Err(crate::control::Cancelled.into());
        }
        let mut end = (start + chunk_size).min(seg_count);
        if end < seg_count
            && let Some(prev_row) = graph.segment(end - 1).map(|s| s.row)
        {
            while end < seg_count && graph.segment(end).is_some_and(|s| s.row == prev_row) {
                if pace.stop(4096) {
                    return Err(crate::control::Cancelled.into());
                }
                end += 1;
            }
        }
        ranges.push(start..end);
        start = end;
    }
    crate::control::begin(seg_count);
    let chunk_maps = crate::parallel::try_map_chunks_on(
        &ranges,
        threads,
        || (),
        |_, _, range| -> Result<BTreeMap<(usize, usize, usize), Vec<Vec<Coord>>>, String> {
            let mut local: BTreeMap<(usize, usize, usize), Vec<Vec<Coord>>> = BTreeMap::new();
            for i in range.clone() {
                crate::control::check()?;
                if let Some(sg) = graph.segment(i) {
                    let mut stops = vec![(sg.from, search.cost(sg.a), search.source(sg.a))];
                    stops.extend(on.get(&i).into_iter().flatten().map(|&(_, at, f)| (at, 0.0, Some(f))));
                    // Facilities at one place: the first of them (in layer order, which the sort keeps) has it.
                    stops.dedup_by(|later, kept| {
                        later.0 == kept.0 && later.2.is_some() && kept.2.is_some() && later.1 == 0.0 && kept.1 == 0.0
                    });
                    stops.push((sg.to, search.cost(sg.b), search.source(sg.b)));
                    for w in stops.windows(2) {
                        let &[(a, ca, la), (b, cb, lb)] = w else { continue };
                        let c = rustgis_geom::wgs84_distance_m(a, b) * sg.weight;
                        if c.is_nan() || c <= 0.0 {
                            continue;
                        }
                        for (band, facility, from, to) in bands(ca, cb, c, la, lb, &limits) {
                            let (start, end) = (along(a, b, from), along(a, b, to));
                            let lines = local.entry((sg.row, band, facility)).or_default();
                            match lines.last_mut() {
                                Some(line) if line.last() == Some(&start) => line.push(end),
                                _ => lines.push(vec![start, end]),
                            }
                        }
                    }
                }
                crate::control::advance(1);
            }
            Ok(local)
        },
    )?;
    crate::control::finish();

    let ds = net.ds;
    let mut out = copy_schema(ds, out_name(p, format!("{}_ServiceArea", ds.name)), GeometryType::Polyline);
    for (name, ty) in [("facility_fid", FieldType::Integer), ("from_break", FieldType::Double), ("to_break", FieldType::Double)] {
        let name = unique_field(&out, name);
        out.fields.push(Field::new(name, ty));
    }
    let mut reached = HashSet::new();
    // Made in longitude/latitude, on the graph; each line held as the network is, in the system
    // the run works in, as it is added (the output is never made twice).
    let to_own = Crs::LonLat.to(ds.coord_crs())?;
    let held = |lines: Vec<Vec<Coord>>| -> Result<Vec<Vec<Coord>>, String> {
        if to_own.is_identity() {
            return Ok(lines);
        }
        lines
            .into_iter()
            .map(|part| {
                part.into_iter()
                    .map(|c| {
                        to_own.point(c).filter(|c| c.is_finite()).ok_or_else(|| {
                            format!("{TOOL}: a place it reached can't be held in {}, the system of '{}'", ds.coord_crs().label(), ds.name)
                        })
                    })
                    .collect()
            })
            .collect()
    };
    for local in chunk_maps {
        for ((row, band, facility), lines) in local {
            crate::control::check()?;
            let Some(f) = ds.features.row(row) else { continue };
            reached.insert(facility);
            let mut attrs: Vec<Value> = (0..ds.fields.len()).map(|i| f.value(i).to_value()).collect();
            let fid = facilities.get(facility).map_or(Value::Null, |(id, _)| Value::Int(id.cast_signed()));
            let from = if band == 0 { 0.0 } else { breaks.get(band - 1).copied().unwrap_or(0.0) };
            attrs.extend([fid, Value::Float(from), Value::Float(breaks.get(band).copied().unwrap_or(0.0))]);
            out.push(Some(Geometry::Line(held(lines)?)), attrs);
        }
    }
    out.held_in = ds.coord_crs();
    out.crs = ds.crs;
    let units = if s(p, "units").is_empty() { "Kilometers" } else { s(p, "units") };
    let mut messages = vec![format!(
        "{TOOL}: {} line part(s) reached from {} of {} facilities, in {units}",
        out.features.len(),
        reached.len(),
        facilities.len()
    )];
    messages.append(&mut net.notes);
    Ok(ToolResult { findings: None, losses: std::mem::take(&mut net.losses), output: Output::Layer(out), messages })
}

/// OD Cost Matrix: the cost and length of the cheapest way from each origin to each destination,
/// one search per origin, the origins on several threads. A search ends once it has settled both
/// ends of every destination's segment, or passed the cutoff.
pub(super) fn od_cost_matrix(inp: &dyn Inputs, p: &Json) -> Result<ToolResult, String> {
    od_cost_matrix_on(inp, p, None)
}

/// [`od_cost_matrix`] on `threads` threads (none: as many as the memory and origins allow).
pub(super) fn od_cost_matrix_on(inp: &dyn Inputs, p: &Json, threads: Option<usize>) -> Result<ToolResult, String> {
    const TOOL: &str = "OD Cost Matrix";
    let mut net = network(inp, p, TOOL)?;
    let given = |k: &str| p.get(k).filter(|v| !v.is_null() && v.as_str().is_none_or(|t| !t.trim().is_empty())).is_some();
    let cutoff = match given("cutoff") {
        false => None,
        true => Some(num(p, "cutoff").filter(|c| *c >= 0.0).ok_or("Cutoff must be a number, 0 or more")?),
    };
    let count = match given("count") {
        false => None,
        true => Some(
            num(p, "count")
                .filter(|n| *n >= 1.0 && n.fract() == 0.0)
                .map(|n| n.min(MAX_PAIRS as f64) as usize)
                .ok_or("Destinations to Find must be a whole number, 1 or more")?,
        ),
    };
    let (origins, other) = place_roles(inp, p, "origins", "destinations", &mut net, TOOL)?;
    let destinations = other.as_ref().unwrap_or(&origins);
    let per_origin = count.map_or(destinations.len(), |n| n.min(destinations.len()));
    let (graph, unit_m) = (&net.graph, net.unit_m);
    let limit = cutoff.map_or(f64::INFINITY, |c| c * unit_m);
    let budget = rustgis_data::memory::planned(256 << 20, usize::MAX, 1);
    // Conservative pre-allocation + running budget check for the destination index (`at_node`,
    // `on_segment`, and component maps) so millions of destinations refuse before allocating past
    // `budget`, accounting for minimum 4-element `Vec` allocations and 2x `HashMap` resize peaks.
    let per_dest_worst = 2 * (2 * (size_of::<(usize, Vec<(usize, f64)>)>() + 8) + 4 * size_of::<(usize, f64)>())
        + (2 * (size_of::<(usize, Vec<usize>)>() + 8) + 4 * size_of::<usize>())
        + 2 * (2 * (size_of::<(u32, usize)>() + 8));
    let dest_index_est = destinations.len().saturating_mul(per_dest_worst);
    if graph.bytes().saturating_add(dest_index_est) >= budget {
        return Err(format!(
            "{TOOL}: the destinations exceed the memory budget for the OD matrix; filter destinations or clip the network first"
        ));
    }
    // The destinations at each end of their segments, on each segment, and grouped by connected
    // component: a search skips disconnected components outright, stops as soon as every target
    // node in the origin's component is settled, and stops early for `count` once `per_origin`
    // destinations are provably cheaper than the current search frontier.
    let mut at_node: HashMap<usize, Vec<(usize, f64)>> = HashMap::new();
    let mut on_segment: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut comp_dest_count: HashMap<u32, usize> = HashMap::new();
    let mut comp_target_nodes: HashMap<u32, usize> = HashMap::new();
    let mut at_node_vec_cap = 0usize;
    let mut on_seg_vec_cap = 0usize;
    for (j, (_, d)) in destinations.iter().enumerate() {
        crate::control::check()?;
        let Some(sg) = graph.segment(d.seg) else { continue };
        let comp = graph.component(sg.a);
        *comp_dest_count.entry(comp).or_insert(0) += 1;
        let to_a_cost = d.to_a * sg.weight;
        let to_b_cost = rustgis_geom::wgs84_distance_m(d.at, sg.to) * sg.weight;
        let first_a = !at_node.contains_key(&sg.a);
        let va = at_node.entry(sg.a).or_default();
        let before_cap = va.capacity();
        va.push((j, to_a_cost));
        at_node_vec_cap = at_node_vec_cap.saturating_add(va.capacity().saturating_sub(before_cap));
        if first_a {
            *comp_target_nodes.entry(comp).or_insert(0) += 1;
        }
        if sg.b != sg.a {
            let first_b = !at_node.contains_key(&sg.b);
            let vb = at_node.entry(sg.b).or_default();
            let before_cap = vb.capacity();
            vb.push((j, to_b_cost));
            at_node_vec_cap = at_node_vec_cap.saturating_add(vb.capacity().saturating_sub(before_cap));
            if first_b {
                *comp_target_nodes.entry(comp).or_insert(0) += 1;
            }
        }
        let vs = on_segment.entry(d.seg).or_default();
        let before_cap = vs.capacity();
        vs.push(j);
        on_seg_vec_cap = on_seg_vec_cap.saturating_add(vs.capacity().saturating_sub(before_cap));
        if (j & 63) == 63 {
            let running = at_node
                .capacity()
                .saturating_mul(2 * (size_of::<(usize, Vec<(usize, f64)>)>() + 8))
                .saturating_add(at_node_vec_cap.saturating_mul(size_of::<(usize, f64)>()))
                .saturating_add(on_segment.capacity().saturating_mul(2 * (size_of::<(usize, Vec<usize>)>() + 8)))
                .saturating_add(on_seg_vec_cap.saturating_mul(size_of::<usize>()))
                .saturating_add(comp_dest_count.capacity().saturating_mul(2 * (size_of::<(u32, usize)>() + 8)))
                .saturating_add(comp_target_nodes.capacity().saturating_mul(2 * (size_of::<(u32, usize)>() + 8)));
            if graph.bytes().saturating_add(running) >= budget {
                return Err(format!(
                    "{TOOL}: the destinations exceed the memory budget for the OD matrix; filter destinations or clip the network first"
                ));
            }
        }
    }
    let dest_index_bytes = at_node
        .capacity()
        .saturating_mul(size_of::<(usize, Vec<(usize, f64)>)>() + 8)
        .saturating_add(at_node.values().map(|v| v.capacity().saturating_mul(size_of::<(usize, f64)>())).sum::<usize>())
        .saturating_add(on_segment.capacity().saturating_mul(size_of::<(usize, Vec<usize>)>() + 8))
        .saturating_add(on_segment.values().map(|v| v.capacity().saturating_mul(size_of::<usize>())).sum::<usize>())
        .saturating_add(comp_dest_count.capacity().saturating_mul(size_of::<(u32, usize)>() + 8))
        .saturating_add(comp_target_nodes.capacity().saturating_mul(size_of::<(u32, usize)>() + 8));
    let rows = AtomicUsize::new(0);
    // Each thread's search, and at most its rows, candidates and marks over every destination:
    // twice the rows and candidates for the room a growing vector takes, and half the rows again
    // for the sort's scratch.
    let per_destination = 5 * size_of::<(usize, f64, f64)>() / 2
        + 2 * size_of::<usize>()
        + 1
        // `count` without `cutoff` adds per-origin `best_known` HashMap and `top_k` BTreeSet state.
        + if cutoff.is_none() && count.is_some() { 64 } else { 0 };
    let scratch = Search::bytes(graph).saturating_add(destinations.len().saturating_mul(per_destination));
    let fixed = graph.bytes().saturating_add(dest_index_bytes);
    let room = budget.saturating_sub(fixed);
    // Admit extra worker threads only while room for the output rows (or at least one row when
    // single-threaded fits) remains, so multi-threading never fails a request that fits on 1 thread.
    let single_pairs = od_max_pairs(budget, fixed.saturating_add(scratch));
    let reserve_rows = origins.len().saturating_mul(per_origin).min(single_pairs).saturating_mul(OD_PAIR_BYTES);
    let thread_room = room.saturating_sub(reserve_rows);
    let fits = (thread_room / scratch.max(1)).max(1);
    let threads = threads.unwrap_or_else(|| crate::parallel::threads_for_each(origins.len(), 2, scratch)).min(fits).max(1);
    let max_pairs = od_max_pairs(budget, fixed.saturating_add(scratch.saturating_mul(threads)));
    if max_pairs == 0 {
        return Err(format!("{TOOL}: the network graph leaves no memory budget for the OD matrix; filter or clip the network first"));
    }
    crate::control::begin(origins.len());
    let found = crate::parallel::try_map_each_on(
        &origins,
        threads,
        || (Search::new(graph), vec![false; destinations.len()]),
        |(search, seen), _, (_, o)| {
            let orig_comp = graph.segment(o.seg).map_or(u32::MAX, |sg| graph.component(sg.a));
            let comp_dests = comp_dest_count.get(&orig_comp).copied().unwrap_or(0);
            if comp_dests == 0 {
                return Ok((Vec::new(), destinations.len()));
            }
            let targets = comp_target_nodes.get(&orig_comp).copied().unwrap_or(0);
            let mut settled = 0usize;
            let mut stopped_for_count = false;
            // Track best known upper bounds for destinations when `count` can stop Dijkstra early.
            #[derive(Clone, Copy)]
            struct MaxCost(f64, usize);
            impl PartialEq for MaxCost {
                fn eq(&self, other: &Self) -> bool {
                    self.0.to_bits() == other.0.to_bits() && self.1 == other.1
                }
            }
            impl Eq for MaxCost {}
            impl PartialOrd for MaxCost {
                fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
                    Some(self.cmp(other))
                }
            }
            impl Ord for MaxCost {
                fn cmp(&self, other: &Self) -> std::cmp::Ordering {
                    self.0.total_cmp(&other.0).then(self.1.cmp(&other.1))
                }
            }
            // Early-stop by destination count only when no cutoff is set and `paths_always_finite()`
            // guarantees every path plus placed-end pieces stays well below `f64::MAX` in any
            // summation order; otherwise run to completion so overflowed same-component
            // destinations are counted in `unreached`.
            let want_early_count = cutoff.is_none() && count.is_some() && per_origin > 0 && graph.paths_always_finite();
            let mut best_known: HashMap<usize, f64> = HashMap::new();
            // Maintains the `per_origin` smallest destination cost bounds in O(log k) with zero
            // stale entries, so `top_k.last()` gives the exact k-th bound in O(1).
            let mut top_k: std::collections::BTreeSet<MaxCost> = std::collections::BTreeSet::new();
            let record_bound = |best_known: &mut HashMap<usize, f64>, top_k: &mut std::collections::BTreeSet<MaxCost>, j: usize, c: f64| {
                if !c.is_finite() || c > limit {
                    return;
                }
                let prev = match best_known.get_mut(&j) {
                    Some(existing) if c < *existing => {
                        let old = *existing;
                        *existing = c;
                        Some(old)
                    }
                    Some(_) => return,
                    None => {
                        best_known.insert(j, c);
                        None
                    }
                };
                if let Some(old) = prev {
                    top_k.remove(&MaxCost(old, j));
                }
                let item = MaxCost(c, j);
                if top_k.len() < per_origin || top_k.last().is_some_and(|worst| item < *worst) {
                    top_k.insert(item);
                    while top_k.len() > per_origin {
                        top_k.pop_last();
                    }
                }
            };
            if want_early_count
                && let Some(same_seg) = on_segment.get(&o.seg)
                && let Some(sg) = graph.segment(o.seg)
            {
                for &j in same_seg {
                    crate::control::check()?;
                    if let Some((_, d)) = destinations.get(j) {
                        let c = rustgis_geom::wgs84_distance_m(o.at, d.at) * sg.weight;
                        record_bound(&mut best_known, &mut top_k, j, c);
                    }
                }
            }
            let kth_bound = |top_k: &std::collections::BTreeSet<MaxCost>| -> Option<f64> {
                (top_k.len() >= per_origin).then(|| top_k.last().map(|m| m.0)).flatten()
            };
            let mut kth_cached: Option<f64> = if want_early_count { kth_bound(&top_k) } else { None };
            let mut cancelled = false;
            let starts = graph.starts(o, 0);
            search.run(graph, &starts, limit, false, |u, d_u| {
                if let Some(kth) = kth_cached
                    && d_u > kth
                {
                    stopped_for_count = true;
                    return true;
                }
                if let Some(dests) = at_node.get(&u) {
                    settled += 1;
                    if want_early_count {
                        let mut changed = false;
                        for &(j, along_cost) in dests {
                            if crate::control::check().is_err() {
                                cancelled = true;
                                return true;
                            }
                            let c = d_u + along_cost;
                            if c <= limit && best_known.get(&j).is_none_or(|&prev| c < prev) {
                                record_bound(&mut best_known, &mut top_k, j, c);
                                changed = true;
                            }
                        }
                        if changed {
                            kth_cached = kth_bound(&top_k);
                            if let Some(kth) = kth_cached
                                && d_u > kth
                            {
                                stopped_for_count = true;
                                return true;
                            }
                        }
                    }
                }
                settled == targets
            })?;
            if cancelled {
                return Err(crate::control::Cancelled.into());
            }
            // A destination within the limit is reached through an end of its segment that costs
            // no more, or lies on the origin's own segment.
            let near = search.reached().filter(|&n| search.cost(n) <= limit).filter_map(|n| at_node.get(&n));
            let mut candidates = Vec::new();
            for j in near.flat_map(|list| list.iter().map(|&(j, _)| j)).chain(on_segment.get(&o.seg).into_iter().flatten().copied()) {
                if let Some(s) = seen.get_mut(j).filter(|s| !**s) {
                    *s = true;
                    candidates.push(j);
                }
            }
            for &j in &candidates {
                if let Some(s) = seen.get_mut(j) {
                    *s = false;
                }
            }
            // Millions of destinations may be reached: Cancel is looked at between them.
            let mut row: Vec<(usize, f64, f64)> = Vec::new();
            for j in candidates {
                crate::control::check()?;
                let Some((_, d)) = destinations.get(j) else { continue };
                let (cost, length) = graph.reach(search, o, d);
                if cost.is_finite() && cost <= limit {
                    row.push((j, cost, length));
                }
            }
            // Counted before the cheapest few are kept: those beyond them are reached. When
            // early-stop halted before settling the whole component, count only destinations in
            // disconnected components (unvisited/tentative costs in this component are not proven
            // unreachable); when the search ran to completion, every finite reachable destination
            // within `limit` is already in `row`, so `destinations.len() - row.len()` is exact.
            let unreached = if stopped_for_count {
                destinations.len().saturating_sub(comp_dests)
            } else {
                destinations.len().saturating_sub(row.len())
            };
            row.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
            row.truncate(per_origin);
            // Kept until the table is made: only the rows, not the room every destination took.
            row.shrink_to_fit();
            if rows.fetch_add(row.len(), Ordering::Relaxed).saturating_add(row.len()) > max_pairs {
                return Err(if max_pairs < MAX_PAIRS {
                    format!(
                        "{TOOL}: the matrix would exceed the memory budget (at most {max_pairs} rows); set a lower Cutoff or Destinations to Find"
                    )
                } else {
                    format!("{TOOL}: the matrix would hold more than {MAX_PAIRS} rows; set a lower Cutoff or Destinations to Find")
                });
            }
            Ok((row, unreached))
        },
    )?;
    crate::control::finish();

    let fields = ["origin_fid", "destination_fid", "rank"].map(|n| Field::new(n, FieldType::Integer));
    let mut out = Dataset::new(
        out_name(p, format!("{}_ODCostMatrix", net.ds.name)),
        GeometryType::None,
        fields.into_iter().chain(["cost", "length"].map(|n| Field::new(n, FieldType::Double))).collect(),
    );
    // Ids stored wrapped (a GeoPackage's negative ones) read back as they were written.
    let id = |v: u64| Value::Int(v.cast_signed());
    // Summed wide: origins by destinations can pass a 32-bit count in the browser.
    let mut unreached = 0u64;
    // One origin may have millions of rows: Cancel is looked at between them too.
    for ((oid, _), (row, missed)) in origins.iter().zip(&found) {
        crate::control::check()?;
        unreached = unreached.saturating_add(u64::try_from(*missed).unwrap_or(u64::MAX));
        for (rank, &(j, cost, length)) in row.iter().enumerate() {
            crate::control::check()?;
            let did = destinations.get(j).map_or(Value::Null, |(d, _)| id(*d));
            out.push(None, vec![id(*oid), did, Value::Int(rank as i64 + 1), Value::Float(cost / unit_m), Value::Float(length / unit_m)]);
        }
    }
    let units = if s(p, "units").is_empty() { "Kilometers" } else { s(p, "units") };
    let mut messages = vec![format!(
        "{TOOL}: {} pair(s) from {} origin(s) to {} destination(s), in {units}",
        out.features.len(),
        origins.len(),
        destinations.len()
    )];
    if unreached > 0 {
        messages.push(match cutoff {
            None => format!("{TOOL}: {unreached} origin–destination pair(s) aren't connected by '{}', and have no row", net.ds.name),
            Some(c) => {
                format!("{TOOL}: {unreached} origin–destination pair(s) cost more than {c} {units} or aren't connected, and have no row")
            }
        });
    }
    messages.append(&mut net.notes);
    Ok(ToolResult { findings: None, losses: std::mem::take(&mut net.losses), output: Output::Table(out), messages })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_geom::wgs84_distance_m as dist;
    use serde_json::json;

    struct Map(HashMap<String, Dataset>);
    impl Inputs for Map {
        fn dataset(&self, layer: &str) -> Option<&Dataset> {
            self.0.get(layer)
        }
        fn selection(&self, _: &str) -> &[usize] {
            &[]
        }
    }

    /// The tools take a network's joins alike: all of the crossing's four arms are reached by
    /// default, with a notice, and two when the lines are kept apart.
    #[test]
    fn every_network_tool_keeps_crossing_lines_apart_when_asked() {
        let mut ds = Dataset::new("streets", GeometryType::Polyline, vec![Field::new("level", FieldType::Integer)]);
        for (line, level) in [([c(-0.01, 0.), c(0., 0.), c(0.01, 0.)], 0), ([c(0., -0.01), c(0., 0.), c(0., 0.01)], 1)] {
            ds.push(Some(Geometry::Line(vec![line.to_vec()])), vec![Value::Int(level)]);
        }
        let inputs = map(vec![ds, points("west", &[Some(c(-0.01, 0.))]), points("ends", &[Some(c(0.01, 0.)), Some(c(0., 0.01))])]);
        for (tool, params) in [
            ("traceNetwork", json!({"network": "streets", "starts": "west", "direction": "connected"})),
            ("serviceArea", json!({"network": "streets", "facilities": "west", "breaks": "10"})),
            ("odCostMatrix", json!({"network": "streets", "origins": "west", "destinations": "ends"})),
        ] {
            let run = |extra: Option<(&str, &str)>| {
                let mut params = params.clone();
                if let Some((key, value)) = extra {
                    params[key] = json!(value);
                }
                let r = crate::run(tool, &inputs, &params).unwrap();
                let said = r.messages.iter().any(|m| m.contains("joined at 1 place(s)"));
                // Pairs for the matrix; the metres reached, in arms, for the others.
                let reached = match tool {
                    "odCostMatrix" => dataset(&r).features.len() * 2,
                    _ => (dataset(&r).features.iter().map(length).sum::<f64>() / 1110.0).round() as usize,
                };
                (reached, said)
            };
            assert_eq!(run(None), (4, true), "{tool}");
            for extra in [("connect", "Line ends"), ("levelField", "level")] {
                assert_eq!(run(Some(extra)), (2, false), "{tool} {extra:?}");
            }
        }
    }

    #[test]
    fn trace_network_distinguishes_excluded_barrier_lines_from_empty_starts() {
        let at = |x| Some(c(x, 0.));
        let inputs = map(vec![
            roads(),
            points("stop", &[at(0.005)]),
            points("before", &[at(0.), at(0.001)]),
            points("mixed", &[at(0.), at(0.005), at(0.025)]),
        ]);
        let mut p = json!({"network":"roads","starts":"before","barriers":"stop","includeBarriers":false});
        for separate in [false, true] {
            p["perStart"] = json!(separate);
            let r = crate::run("traceNetwork", &inputs, &p).unwrap();
            assert!(dataset(&r).features.is_empty());
            assert!(r.losses.is_empty());
            let count = if separate { 2 } else { 1 };
            assert!(r.messages.iter().any(|m| m.contains(&format!("{count} trace(s) reached only lines excluded by includeBarriers"))));
            assert!(!r.messages.iter().any(|m| m.contains("reached no lines")));
        }
        p["starts"] = json!("mixed");
        let r = crate::run("traceNetwork", &inputs, &p).unwrap();
        assert_eq!(dataset(&r).features.len(), 1);
        assert_eq!(r.losses.len(), 1);
        assert!(r.losses[0].text.contains("1 start(s) of 'mixed' reached no lines"));
        assert!(r.messages.iter().any(|m| m.contains("1 trace(s) reached only lines excluded by includeBarriers")));
    }

    #[test]
    fn trace_network_empty_starts_give_one_count_and_a_bounded_sample() {
        use rustgis_data::loss::LossCode;
        let mut at = vec![Some(c(0.03, 0.)); 5];
        at.push(Some(c(0.025, 0.)));
        let mut starts = points("wells", &at);
        for (row, id) in [-7_i64, 21, 42, 53, 64].into_iter().enumerate() {
            starts.features.set_id(row, id.cast_unsigned());
        }
        let inputs = map(vec![roads(), starts]);
        let p = json!({"network":"roads","starts":"wells","perStart":true});
        let r = crate::run("traceNetwork", &inputs, &p).unwrap();
        assert_eq!(dataset(&r).features.len(), 1);
        assert_eq!(r.losses.len(), 1);
        assert_eq!(r.losses[0].code, LossCode::DroppedFeature);
        assert_eq!(
            r.losses[0].text,
            "Trace Network: 5 start(s) of 'wells' reached no lines and produced no feature (IDs: -7, 21, 42, 53, …)"
        );
        assert!(!r.messages.iter().any(|m| m.contains("reached no lines")));
    }

    #[test]
    fn trace_network_combined_cannot_lose_a_reach_when_an_interior_start_is_added() {
        let (a, b, middle) = (c(0., 0.), c(160., 80.), c(128., 64.));
        let limit = 11_050_871.065;
        assert!(dist(a, b) < limit && dist(a, middle) > limit);
        for (direction, line) in [("downstream", vec![a, b]), ("upstream", vec![b, a]), ("connected", vec![a, b])] {
            let mut lines = Dataset::new("lines", GeometryType::Polyline, vec![]);
            lines.push(Some(Geometry::Line(vec![line.clone()])), vec![]);
            let run = |at: &[Option<Coord>]| {
                let inputs = map(vec![lines.clone(), points("wells", at)]);
                let p = json!({"network":"lines","starts":"wells","direction":direction,"limit":limit});
                let r = crate::run("traceNetwork", &inputs, &p).unwrap();
                dataset(&r).features[0].geometry.clone()
            };
            let whole = run(&[Some(a)]);
            assert_eq!(whole, Some(Geometry::Line(vec![line])));
            assert_eq!(run(&[Some(a), Some(middle)]), whole, "{direction}");
        }
    }

    #[test]
    fn trace_network_separate_intervals_do_not_fill_the_gap() {
        let inputs = map(vec![roads(), points("start", &[Some(c(0.001, 0.)), Some(c(0.008, 0.))])]);
        for (direction, expected) in [("upstream", 200.), ("downstream", 200.), ("connected", 400.)] {
            let p = json!({"network":"roads","starts":"start","direction":direction,"limit":100});
            let r = crate::run("traceNetwork", &inputs, &p).unwrap();
            let f = &dataset(&r).features[0];
            assert!((length(f) - expected).abs() < 0.001, "{direction}");
            assert_eq!(field(dataset(&r), f, "line_count"), 1.);
        }
    }

    #[test]
    fn trace_network_shared_barriers_match_independent_runs() {
        for direction in ["connected", "upstream", "downstream"] {
            let starts = [0.008, 0.002, 0.005, 0.002];
            let run = |xs: &[f64]| {
                let at = xs.iter().map(|&x| Some(c(x, 0.))).collect::<Vec<_>>();
                let inputs = map(vec![roads(), points("wells", &at), points("stop", &[Some(c(0.005, 0.))])]);
                let p = json!({"network":"roads","starts":"wells","barriers":"stop","direction":direction,"perStart":true,"limit":400});
                crate::run("traceNetwork", &inputs, &p).unwrap()
            };
            let all = run(&starts);
            assert_eq!(dataset(&all).features.len(), 3);
            for (i, x) in [0.008, 0.002, 0.002].into_iter().enumerate() {
                let single = run(&[x]);
                assert_eq!(dataset(&all).features[i].geometry, dataset(&single).features[0].geometry);
            }
        }
    }

    #[test]
    fn trace_network_orders_cuts_along_the_segment_even_when_distance_decreases() {
        let (a, start, stop) = (c(0., 0.), c(128., 64.), c(152., 76.));
        assert!(dist(a, start) > dist(a, stop));
        let mut lines = Dataset::new("lines", GeometryType::Polyline, vec![]);
        lines.push(Some(Geometry::Line(vec![vec![a, c(160., 80.)]])), vec![]);
        let inputs = map(vec![lines, points("start", &[Some(start)]), points("stop", &[Some(stop)])]);
        let params = json!({"network":"lines","starts":"start","barriers":"stop"});
        let r = crate::run("traceNetwork", &inputs, &params).unwrap();
        assert!((length(&dataset(&r).features[0]) - dist(start, stop)).abs() < 0.001);
    }

    #[test]
    fn trace_network_stops_at_the_start_barrier_and_distance_not_the_nearest_vertex() {
        // #4260 in UTM 18N. Omit the intermediate vertices at the start and barrier.
        let at = |x: f64, y: f64| c(680000. + x, 4650000. + y);
        let mut streams = Dataset::new("streams", GeometryType::Polyline, vec![]);
        for (x, y, end) in [
            (0., 1500., 1000.),
            (0., 1000., 600.),
            (-400., 600., 600.),
            (0., 600., 300.),
            (400., 300., 300.),
            (0., 300., 0.),
            (0., 0., -400.),
        ] {
            streams.push(Some(Geometry::Line(vec![vec![at(x, y), at(0., end)]])), vec![]);
        }
        let mut start = points("start", &[Some(at(0., 850.))]);
        let mut barrier = points("barrier", &[Some(at(0., 1200.))]);
        for ds in [&mut streams, &mut start, &mut barrier] {
            ds.held_in = Crs::Epsg(32618);
            ds.crs = Some(ds.held_in);
        }
        let inputs = map(vec![streams, start, barrier]);
        for (direction, limit, stop, expected, count) in [
            ("downstream", Some(500.), "", 500., 2.),
            ("upstream", None, "", 650., 2.),
            ("upstream", None, "barrier", 350., 2.),
            ("connected", Some(500.), "", 1250., 4.),
        ] {
            let mut p = json!({"network":"streams","starts":"start","direction":direction,"barriers":stop,"limit":limit});
            let r = crate::run("traceNetwork", &inputs, &p).unwrap();
            let ds = dataset(&r);
            assert_eq!(ds.features.len(), 1);
            let f = &ds.features[0];
            let len = field(ds, f, "length");
            assert!((len - expected).abs() < 0.1, "{direction}: {len}");
            assert_eq!(field(ds, f, "line_count"), count);
            assert_eq!(ds.coord_crs(), Crs::Epsg(32618));
            if stop == "barrier" {
                p["includeBarriers"] = json!(false);
                let r = crate::run("traceNetwork", &inputs, &p).unwrap();
                let ds = dataset(&r);
                assert!((field(ds, &ds.features[0], "length") - 150.).abs() < 0.1);
            }
            if direction == "downstream" {
                p["result"] = json!("selection");
                let r = crate::run("traceNetwork", &inputs, &p).unwrap();
                let Output::Selection { rows, .. } = r.output else { panic!("expected selection") };
                assert_eq!(rows, vec![1, 3]);
            }
        }
    }

    #[test]
    fn trace_network_combines_overlaps_but_can_keep_each_start() {
        let inputs = map(vec![roads(), points("wells", &[Some(c(0.002, 0.)), Some(c(0.004, 0.)), Some(c(30., 30.))])]);
        let mut p = json!({"network":"roads","starts":"wells","limit":500});
        let r = crate::run("traceNetwork", &inputs, &p).unwrap();
        assert!(r.losses.iter().any(|m| m.text.contains("1 feature(s)") && m.text.contains("left out")));
        let merged = length(&dataset(&r).features[0]);
        assert!((merged - 500. - dist(c(0.002, 0.), c(0.004, 0.))).abs() < 0.001);
        p["perStart"] = json!(true);
        let r = crate::run("traceNetwork", &inputs, &p).unwrap();
        assert_eq!(dataset(&r).features.len(), 2);
        for f in dataset(&r).features.iter() {
            assert!((length(f) - 500.).abs() < 0.001);
        }
        p["limit"] = json!(-1);
        assert!(crate::run("traceNetwork", &inputs, &p).is_err());
    }

    #[test]
    fn trace_network_counts_a_cycle_without_repeating_the_loop() {
        let mut lines = Dataset::new("loop", GeometryType::Polyline, vec![]);
        lines.push(Some(Geometry::Line(vec![vec![c(0., 0.), c(0.01, 0.), c(0.01, 0.01), c(0., 0.)]])), vec![]);
        let inputs = map(vec![lines, points("start", &[Some(c(0., 0.))])]);
        let r = crate::run("traceNetwork", &inputs, &json!({"network":"loop","starts":"start"})).unwrap();
        assert!(r.messages.iter().any(|v| v == "Trace Network: detected 1 cycle back edge(s) across traces"));
        let len = length(&dataset(&r).features[0]);
        assert!((3700.0..3900.0).contains(&len));
    }

    #[test]
    fn trace_network_exact_meeting_closes_the_cycle_but_a_real_gap_does_not() {
        let (a, b, tip, mid) = (c(0., 0.), c(1., 0.), c(0.5, 0.1), c(0.5, 0.));
        let mut lines = Dataset::new("loop", GeometryType::Polyline, vec![]);
        lines.push(Some(Geometry::Line(vec![vec![a, b, tip, a]])), vec![]);
        let inputs = map(vec![lines, points("start", &[Some(a), Some(b), Some(tip)])]);
        let perimeter = dist(a, b) + dist(b, tip) + dist(tip, a);
        for short in [1., 0.] {
            let p = json!({"network":"loop","starts":"start","direction":"connected","limit":dist(a,mid)-short});
            let r = crate::run("traceNetwork", &inputs, &p).unwrap();
            let f = &dataset(&r).features[0];
            let Some(Geometry::Line(parts)) = &f.geometry else { panic!("expected a line") };
            assert_eq!(parts.len(), if short > 0. { 4 } else { 3 });
            assert!((length(f) - (perimeter - 2. * short)).abs() < 0.001);
            assert_eq!(r.messages.iter().any(|m| m == "Trace Network: detected 1 cycle back edge(s) across traces"), short == 0.);
        }
    }

    #[test]
    fn trace_network_interior_start_closes_a_directed_cycle_only_when_it_returns() {
        let (a, b, c, mid) = (c(0., 0.), c(0.01, 0.), c(0.01, 0.01), c(0.005, 0.));
        let mut lines = Dataset::new("loop", GeometryType::Polyline, vec![]);
        lines.push(Some(Geometry::Line(vec![vec![a, b, c, a]])), vec![]);
        let inputs = map(vec![lines, points("start", &[Some(mid)])]);
        let perimeter = dist(a, b) + dist(b, c) + dist(c, a);
        for direction in ["upstream", "downstream"] {
            for delta in [-1., 1.] {
                let p = json!({"network":"loop","starts":"start","direction":direction,"limit":perimeter+delta});
                let r = crate::run("traceNetwork", &inputs, &p).unwrap();
                assert!((length(&dataset(&r).features[0]) - (perimeter + delta.min(0.))).abs() < 0.001);
                assert_eq!(r.messages.iter().any(|m| m == "Trace Network: detected 1 cycle back edge(s) across traces"), delta > 0.);
            }
        }
    }

    #[test]
    fn trace_network_connected_cycle_closes_when_the_two_fronts_meet_inside_an_edge() {
        let (a, b, c) = (c(0., 0.), c(0.01, 0.), c(0.01, 0.01));
        let mut lines = Dataset::new("loop", GeometryType::Polyline, vec![]);
        lines.push(Some(Geometry::Line(vec![vec![a, b, c, a]])), vec![]);
        let inputs = map(vec![lines, points("start", &[Some(a)])]);
        let perimeter = dist(a, b) + dist(b, c) + dist(c, a);
        // Neither front alone can cross BC. Together they cover it only at the larger limit.
        for (limit, closed) in [(1800., false), (2000., true)] {
            let p = json!({"network":"loop","starts":"start","direction":"connected","limit":limit});
            let r = crate::run("traceNetwork", &inputs, &p).unwrap();
            let expected = if closed { perimeter } else { 2. * limit };
            assert!((length(&dataset(&r).features[0]) - expected).abs() < 0.001);
            assert_eq!(r.messages.iter().any(|v| v == "Trace Network: detected 1 cycle back edge(s) across traces"), closed);
        }
    }

    #[test]
    fn trace_network_accepts_decimal_limits_and_rejects_text_null() {
        let inputs = map(vec![roads(), points("start", &[Some(c(0., 0.))])]);
        let run = |limit: Json| crate::run("traceNetwork", &inputs, &json!({"network":"roads","starts":"start","limit":limit}));
        for v in ["null", "NaN", "1e400", "-1", "0"] {
            assert!(run(json!(v)).is_err(), "{v}");
        }
        assert!((length(&dataset(&run(json!("500.")).unwrap()).features[0]) - 500.).abs() < 0.001);
        for v in [Json::Null, json!("  ")] {
            assert!(length(&dataset(&run(v).unwrap()).features[0]) > 1000.);
        }
    }

    #[test]
    fn trace_network_null_choices_keep_the_downstream_metre_defaults() {
        let inputs = map(vec![roads(), points("start", &[Some(c(0.005, 0.))])]);
        for key in ["direction", "units"] {
            let mut p = json!({"network":"roads","starts":"start","limit":100});
            p[key] = Json::Null;
            let r = crate::run("traceNetwork", &inputs, &p).unwrap();
            assert!(r.losses.is_empty());
            assert!((length(&dataset(&r).features[0]) - 100.).abs() < 0.001, "{key}");
            let Some(Geometry::Line(parts)) = &dataset(&r).features[0].geometry else { panic!("expected a line") };
            assert!(parts[0][1].x > 0.005, "{key}");
        }
    }

    #[test]
    fn trace_network_separate_starts_do_not_split_each_others_long_edges() {
        let (a, b) = (c(0., 60.), c(10., 60.));
        let mut lines = Dataset::new("lines", GeometryType::Polyline, vec![]);
        for edge in [[a, b], [b, c(11., 60.)]] {
            lines.push(Some(Geometry::Line(vec![edge.to_vec()])), vec![]);
        }
        let inputs = map(vec![lines, points("start", &[Some(a), Some(c(5., 60.))])]);
        let p = json!({"network":"lines","starts":"start","perStart":true,"limit":dist(a,b)+1.});
        let r = crate::run("traceNetwork", &inputs, &p).unwrap();
        let ds = dataset(&r);
        assert_eq!(ds.features.len(), 2);
        assert_eq!(field(ds, &ds.features[0], "line_count"), 2.);
    }

    #[test]
    fn trace_network_prefers_the_nearer_vertex_when_both_are_within_a_micrometre() {
        for gap in [1e-12, 1e-9] {
            let (a, b, entry) = (c(5e-8 - gap, 0.), c(5e-8 + gap, 0.), c(-0.01, 0.));
            let mut lines = Dataset::new("lines", GeometryType::Polyline, vec![]);
            for pair in [[a, b], [a, c(0., 0.01)], [b, c(0.01, 0.)], [entry, a]] {
                lines.push(Some(Geometry::Line(vec![pair.to_vec()])), vec![]);
            }
            let inputs = map(vec![lines, points("b", &[Some(b)]), points("a", &[Some(a)]), points("entry", &[Some(entry)])]);
            for (start, stop, expected) in [("b", "", 2), ("entry", "a", 3)] {
                let p = json!({"network":"lines","starts":start,"barriers":stop,"result":"selection"});
                let Output::Selection { rows, .. } = crate::run("traceNetwork", &inputs, &p).unwrap().output else { panic!("selection") };
                assert_eq!(rows, [expected], "{gap} {start}");
            }
        }
    }

    #[test]
    fn trace_network_checks_polar_segments_before_node_rounding() {
        let near = vec![c(0., 89.99999998), c(0., 89.9)];
        let pole = vec![c(0., 90.), c(1., 90.)];
        for order in [[&near, &pole], [&pole, &near]] {
            let mut lines = Dataset::new("lines", GeometryType::Polyline, vec![]);
            for part in order {
                lines.push(Some(Geometry::Line(vec![part.clone()])), vec![]);
            }
            let normal = usize::from(order[0] == &pole);
            assert!(!trace::check_size(&lines, &[normal], 1, 1, 5).unwrap());
            let inputs = map(vec![lines, points("start", &[Some(near[0])])]);
            let p = json!({"network":"lines","starts":"start"});
            assert!(crate::run("traceNetwork", &inputs, &p).unwrap_err().contains("different longitudes"));
        }
    }

    #[test]
    fn trace_network_charges_shared_placements_once_but_keeps_both_roles() {
        let mut lines = Dataset::new("lines", GeometryType::Polyline, vec![]);
        let chain = (0..=30_000).map(|i| c(i as f64 * 0.0001, 0.)).collect();
        lines.push(Some(Geometry::Line(vec![chain])), vec![]);
        let starts = points("wells", &vec![Some(c(0., 0.)); 1000]);
        let inputs = map(vec![lines, starts]);
        let p = json!({"network":"lines","starts":"wells","barriers":"wells","snapDistance":0});
        let ds = &inputs.0["lines"];
        let work = trace::check_size(ds, &[], 2000, 2000, 32_000).unwrap_err();
        assert_eq!(rustgis_data::error::ErrorCode::from_message(&work), None);
        assert_eq!(work, "Trace Network: too many segments or points. Select a smaller network or fewer points");
        let memory = trace::check_size(ds, &[], 2000, 1000, 31_999).unwrap_err();
        let code = rustgis_data::error::ErrorCode::MemoryBudgetExceeded;
        assert_eq!(memory, code.message(&work));
        assert_eq!(trace::check_size(ds, &[], 2000, 2000, 31_999).unwrap_err(), memory, "memory takes precedence");
        let mut split = Dataset::new("split", GeometryType::Polyline, vec![]);
        split.push(Some(Geometry::Line(vec![(0..=25_001).map(|i| c(i as f64 * 0.0001, 0.)).collect()])), vec![]);
        split.push(Some(Geometry::Line(vec![(0..=4_999).map(|i| c(i as f64 * 0.0001, 0.01)).collect()])), vec![]);
        assert_eq!(trace::check_size(&split, &[], 2000, 2000, 32_000).unwrap_err(), work);
        assert_eq!(trace::check_size(&split, &[], 2000, 2000, 31_999).unwrap_err(), memory, "memory takes precedence across rows");
        let _guard = crate::control::install(Some(crate::control::Control::stoppable()));
        assert!(trace::check_size(ds, &[], 2000, 2000, 32_000).is_ok());
        assert_eq!(trace::check_size(ds, &[], 2000, 2000, 31_999).unwrap_err(), memory);
        drop(_guard);
        let r = crate::run("traceNetwork", &inputs, &p).unwrap();
        assert!(dataset(&r).features.is_empty());
    }

    #[test]
    fn trace_network_alternates_projected_rows_across_separate_starts() {
        let mut lines = Dataset::new("lines", GeometryType::Polyline, vec![]);
        for sign in [-1., 1.] {
            let line = (0..=1000).map(|i| c(sign * i as f64 * 10., 0.)).collect();
            lines.push(Some(Geometry::Line(vec![line])), vec![]);
        }
        lines.held_in = Crs::WebMercator;
        lines.crs = Some(lines.held_in);
        let inputs = map(vec![lines, points("start", &[Some(c(0., 0.)); 4])]);
        let p = json!({"network":"lines","starts":"start","perStart":true,"limit":1});
        let r = crate::run("traceNetwork", &inputs, &p).unwrap();
        let out = dataset(&r);
        assert_eq!(out.features.len(), 4);
        for f in out.features.iter() {
            assert_eq!(field(out, f, "line_count"), 2.);
            assert!((field(out, f, "length") - 2.).abs() < 0.001);
        }
    }

    #[test]
    fn trace_network_budget_counts_vertices_before_building_the_graph() {
        let lines = roads();
        let code = rustgis_data::error::ErrorCode::MemoryBudgetExceeded;
        let expected = code.message("Trace Network: too many segments or points. Select a smaller network or fewer points");
        assert_eq!(trace::check_size(&lines, &[], 1, 1, 5).unwrap_err(), expected);
        assert!(trace::check_size(&lines, &[], 1, 1, 6).is_ok());
        assert_eq!(trace::check_size(&lines, &[0], 1, 1, 2).unwrap_err(), expected);
        assert!(trace::check_size(&lines, &[1], 1, 1, 2).is_ok());
    }

    #[test]
    fn trace_network_budgets_reprojected_parts_that_make_no_edges() {
        let mut lines = Dataset::new("lines", GeometryType::Polyline, vec![]);
        lines.held_in = Crs::WebMercator;
        lines.crs = Some(lines.held_in);
        let mut parts = vec![vec![c(0., 0.), c(1., 0.)]];
        parts.extend(vec![vec![c(2., 0.)]; 32]);
        lines.push(Some(Geometry::Line(parts)), vec![]);
        let expected = rustgis_data::error::ErrorCode::MemoryBudgetExceeded
            .message("Trace Network: too many parts or vertices to reproject. Split the line into smaller features");
        assert_eq!(trace::check_size(&lines, &[], 1, 1, 8).unwrap_err(), expected);
        assert_eq!(trace::check_size(&lines, &[], 1, 1, 66).unwrap_err(), expected);
        assert!(trace::check_size(&lines, &[], 1, 1, 67).is_ok());
    }

    #[test]
    fn trace_network_selects_geographic_spans_even_when_feature_output_would_be_clipped() {
        for (a, b, limit, direction) in [
            (20_040_000., 20_048_000., None, "downstream"),
            (20_030_000., 20_048_000., None, "downstream"),
            (0., 1000., Some(1e-11), "downstream"),
            (1000., 0., Some(1e-11), "upstream"),
        ] {
            let mut lines = Dataset::new("lines", GeometryType::Polyline, vec![]);
            lines.push(Some(Geometry::Line(vec![vec![c(0., a), c(0., b)]])), vec![]);
            let mut start = points("start", &[Some(c(0., if direction == "upstream" { b } else { a }))]);
            for ds in [&mut lines, &mut start] {
                ds.held_in = Crs::WebMercator;
                ds.crs = Some(ds.held_in);
            }
            let inputs = map(vec![lines, start]);
            let mut p = json!({"network":"lines","starts":"start","direction":direction,"limit":limit,"result":"selection"});
            let Output::Selection { rows, .. } = crate::run("traceNetwork", &inputs, &p).unwrap().output else {
                panic!("expected selection")
            };
            assert_eq!(rows, [0], "{a}");
            p["result"] = json!("features");
            if limit.is_none() {
                let result = crate::run("traceNetwork", &inputs, &p).unwrap();
                let Some(Geometry::Line(parts)) = &dataset(&result).features[0].geometry else { panic!("expected lines") };
                assert_eq!(parts[0], [c(0., a), c(0., b)]);
                let again = map(vec![dataset(&result).clone(), inputs.0["start"].clone()]);
                let repeat = crate::run("traceNetwork", &again, &json!({"network":dataset(&result).name,"starts":"start"})).unwrap();
                assert_eq!(dataset(&repeat).features[0].geometry, dataset(&result).features[0].geometry);
                p["limit"] = json!(field(dataset(&result), &dataset(&result).features[0], "length") * 0.9);
            }
            assert!(crate::run("traceNetwork", &inputs, &p).unwrap_err().contains("selection"), "{a}");
        }
    }

    #[test]
    fn trace_network_counts_only_representable_parts_at_a_limit() {
        let start = c(-74., 0.);
        let join = c(-73.99550842357941, 0.);
        let mut lines = Dataset::new("lines", GeometryType::Polyline, vec![]);
        for pair in [[start, join], [join, c(-73.9855084235794, 0.)]] {
            lines.push(Some(Geometry::Line(vec![pair.to_vec()])), vec![]);
        }
        let inputs = map(vec![lines, points("start", &[Some(start)])]);
        for (limit, count) in [(499, 1), (500, 1), (501, 2)] {
            let mut p = json!({"network":"lines","starts":"start","direction":"downstream","limit":limit});
            let r = crate::run("traceNetwork", &inputs, &p).unwrap();
            let ds = dataset(&r);
            let f = &ds.features[0];
            let Some(Geometry::Line(parts)) = &f.geometry else { panic!("expected lines") };
            assert_eq!(parts.len(), count, "{limit} m: {parts:?}");
            assert!(parts.iter().all(|line| dist(line[0], line[1]) > 0.));
            assert_eq!(field(ds, f, "line_count"), count as f64);
            p["result"] = json!("selection");
            let Output::Selection { rows, .. } = crate::run("traceNetwork", &inputs, &p).unwrap().output else {
                panic!("expected selection")
            };
            assert_eq!(rows, (0..count).collect::<Vec<_>>());
        }
    }

    #[test]
    fn trace_network_refuses_a_world_spanning_display_but_can_select_the_crossing() {
        let mut lines = Dataset::new("lines", GeometryType::Polyline, vec![]);
        lines.push(Some(Geometry::Line(vec![vec![c(179.9, 0.), c(-179.9, 0.)]])), vec![]);
        let inputs = map(vec![lines, points("start", &[Some(c(179.9, 0.))])]);
        let mut p = json!({"network":"lines","starts":"start"});
        let err = crate::run("traceNetwork", &inputs, &p).unwrap_err();
        assert!(err.contains("No feature was created") && err.contains("selection") && err.contains("may still span the map"));
        p["result"] = json!("selection");
        let Output::Selection { rows, .. } = crate::run("traceNetwork", &inputs, &p).unwrap().output else { panic!("expected selection") };
        assert_eq!(rows, [0]);
    }

    #[test]
    fn trace_network_rejects_dateline_jumps_and_ambiguous_vertices() {
        for middle in [vec![180.], vec![180., 180.], vec![180., -180.], vec![180., -180., 180., -180.]] {
            let ambiguous = middle.contains(&-180.);
            let mut lines = Dataset::new("lines", GeometryType::Polyline, vec![]);
            let first = [179.9].into_iter().chain(middle).chain([-179.9]).map(|x| c(x, 0.)).collect();
            lines.push(Some(Geometry::Line(vec![first])), vec![]);
            lines.push(Some(Geometry::Line(vec![vec![c(-179.9, 0.), c(-179.8, 0.)]])), vec![]);
            let mut inputs = map(vec![
                lines,
                points("a", &[Some(c(179.9, 0.))]),
                points("b", &[Some(c(-179.8, 0.))]),
                points("east", &[Some(c(180., 0.))]),
                points("west", &[Some(c(-180., 0.))]),
            ]);
            for (direction, start) in [("downstream", "a"), ("upstream", "b"), ("connected", "a")] {
                let mut p = json!({"network":"lines","starts":start,"direction":direction});
                let before = if start == "a" { 1 } else { 2 };
                let unit = dist(c(179.9, 0.), c(180., 0.));
                let at = before as f64 * unit;
                for (barrier, limit, expected) in [
                    ("", 4. * unit, 3),
                    ("", at - 1., before),
                    ("", at + 1., before + 1),
                    ("east", at + 1., before),
                    ("west", at + 1., before),
                ] {
                    p["barriers"] = json!(barrier);
                    p["limit"] = json!(limit);
                    let result = crate::run("traceNetwork", &inputs, &p);
                    if ambiguous {
                        assert!(result.unwrap_err().contains("different longitudes"));
                        continue;
                    }
                    if (start == "a" && expected > 1) || (start == "b" && limit >= at) {
                        assert!(result.unwrap_err().contains("selection"), "{direction} {barrier} {limit}");
                        continue;
                    }
                    let r = result.unwrap();
                    let ds = dataset(&r);
                    let Some(Geometry::Line(parts)) = &ds.features[0].geometry else { panic!("expected lines") };
                    assert_eq!(parts.len(), expected, "{direction} {barrier} {limit}");
                    assert!(parts.iter().all(|line| dist(line[0], line[1]) > 0.));
                    assert!(!r.messages.iter().any(|m| m.contains("cycle")));
                    if barrier.is_empty() {
                        inputs.0.insert("again".into(), ds.clone());
                        let second = json!({"network":"again","starts":start,"direction":direction});
                        let again = crate::run("traceNetwork", &inputs, &second).unwrap();
                        for output in [ds, dataset(&again)] {
                            assert!((length(&output.features[0]) - limit).abs() < 1e-5);
                        }
                    }
                }
                let selection = json!({"network":"lines","starts":start,"direction":direction,"result":"selection"});
                let result = crate::run("traceNetwork", &inputs, &selection);
                if ambiguous {
                    assert!(result.unwrap_err().contains("different longitudes"));
                } else {
                    let Output::Selection { rows, .. } = result.unwrap().output else { panic!("expected selection") };
                    assert_eq!(rows, vec![0, 1]);
                }
            }
        }
    }

    #[test]
    fn trace_network_rejects_ambiguous_connections_before_searching() {
        let (a, b, start, d) = (c(180., 0.), c(-180., 0.), c(179.9, 0.), c(179.9, 0.1));
        for link in [
            vec![a, b],
            vec![b, a],
            vec![a, b, a, start, d, b, a],
            vec![a, start, d, b, a, b, a],
            vec![c(0., 90.), c(1., 90.)],
            vec![c(0., -90.), c(1., -90.)],
        ] {
            let mut lines = Dataset::new("lines", GeometryType::Polyline, vec![]);
            if link.len() == 2 {
                lines.push(Some(Geometry::Line(vec![vec![start, a]])), vec![]);
                lines.push(Some(Geometry::Line(vec![vec![b, c(-179.9, 0.)]])), vec![]);
            }
            lines.push(Some(Geometry::Line(vec![link])), vec![]);
            let inputs = map(vec![lines, points("start", &[Some(start)])]);
            for result in ["features", "selection"] {
                let p = json!({"network":"lines","starts":"start","direction":"downstream","result":result});
                let err = crate::run("traceNetwork", &inputs, &p).unwrap_err();
                assert!(err.contains("'lines'") && err.contains("different longitudes") && err.contains("Use one longitude"), "{err}");
            }
        }
    }

    #[test]
    fn trace_network_does_not_snap_to_a_collapsed_line() {
        use rustgis_data::loss::LossCode;
        let b = c(1., 0.);
        for (a, end, mixed) in [(c(0., 0.), c(0., 0.), true), (c(180., 0.), c(-180., 0.), false), (c(0., 90.), c(1., 90.), false)] {
            let mut lines = Dataset::new("lines", GeometryType::Polyline, vec![]);
            lines.push(Some(Geometry::Line(vec![vec![a, end]])), vec![]);
            if mixed {
                lines.push(Some(Geometry::Line(vec![vec![b, c(2., 0.)]])), vec![]);
            }
            let inputs = map(vec![lines, points("start", &[Some(a), Some(b)])]);
            let result = crate::run("traceNetwork", &inputs, &json!({"network":"lines","starts":"start"}));
            if mixed {
                let r = result.unwrap();
                assert_eq!(dataset(&r).features.len(), 1);
                assert!(r.losses.iter().any(|m| m.code == LossCode::DroppedGeometry && m.text.contains("'lines'")));
                assert!(r.losses.iter().any(|m| m.code == LossCode::DroppedFeature && m.text.contains("'start'")));
            } else {
                assert!(result.err().is_some_and(|e| e.contains("only collapsed segments")));
            }
        }
    }

    #[test]
    fn trace_network_reports_an_unusable_line_as_a_loss() {
        let mut lines = roads();
        lines.push(None, vec![Value::Float(1.)]);
        let inputs = map(vec![lines, points("start", &[Some(c(0., 0.))])]);
        let r = crate::run("traceNetwork", &inputs, &json!({"network":"roads","starts":"start"})).unwrap();
        assert!(r.losses.iter().any(|m| m.code == rustgis_data::loss::LossCode::DroppedFeature && m.text.contains("1 feature(s)")));
    }

    #[test]
    fn trace_network_ignores_a_distant_barrier_with_a_notice() {
        let inputs = map(vec![roads(), points("start", &[Some(c(0.01, 0.))]), points("stop", &[Some(c(30., 30.))])]);
        let p = json!({"network":"roads","starts":"start","barriers":"stop","result":"selection"});
        let r = crate::run("traceNetwork", &inputs, &p).unwrap();
        assert!(r.losses.iter().any(|m| m.code == rustgis_data::loss::LossCode::DroppedFeature && m.text.contains("'stop'")));
        let Output::Selection { rows, .. } = r.output else { panic!("expected selection") };
        assert_eq!(rows, vec![0, 1, 2]);
    }

    fn c(x: f64, y: f64) -> Coord {
        Coord::new(x, y)
    }

    /// Roads near the equator, about 1.1 km a hundredth of a degree: a line east from (0, 0) to
    /// (0.02, 0) with a vertex at 0.01, a line north from that vertex, a line on east to 0.03
    /// costing twice its length, and a line far away that touches none of them.
    fn roads() -> Dataset {
        let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![Field::new("cost", FieldType::Double)]);
        for (line, cost) in [
            (vec![c(0.0, 0.0), c(0.01, 0.0), c(0.02, 0.0)], 1.0),
            (vec![c(0.01, 0.0), c(0.01, 0.01)], 1.0),
            (vec![c(0.02, 0.0), c(0.03, 0.0)], 2.0),
            (vec![c(1.0, 1.0), c(1.01, 1.0)], 1.0),
        ] {
            ds.push(Some(Geometry::Line(vec![line])), vec![Value::Float(cost)]);
        }
        ds
    }

    /// A point layer with a feature for each place, one with no geometry for each `None`.
    fn points(name: &str, at: &[Option<Coord>]) -> Dataset {
        let mut ds = Dataset::new(name, GeometryType::Point, vec![]);
        for p in at {
            ds.push(p.map(Geometry::Point), vec![]);
        }
        ds
    }

    fn map(layers: Vec<Dataset>) -> Map {
        Map(layers.into_iter().map(|d| (d.name.clone(), d)).collect())
    }

    /// The layer or table a tool made.
    fn dataset(r: &ToolResult) -> &Dataset {
        match &r.output {
            Output::Layer(d) | Output::Table(d) => d,
            _ => panic!("expected a layer or table"),
        }
    }

    /// Metres along every part of a feature's lines.
    fn length(f: &Feature) -> f64 {
        let Some(Geometry::Line(parts)) = &f.geometry else { return 0.0 };
        parts.iter().flat_map(|p| p.windows(2)).map(|w| dist(w[0], w[1])).sum()
    }

    fn field(ds: &Dataset, f: &Feature, name: &str) -> f64 {
        ds.value(ds.features.iter().position(|g| std::ptr::eq(g, f)).unwrap(), ds.field_index(name).unwrap()).as_f64().unwrap()
    }

    /// A facility in the middle of a line reaches both ways along it from where it stands, not
    /// from the line's ends (the fault opengeos/whitebox-wasm#41 found elsewhere), and each break's
    /// band holds the length expected of it, the far line none.
    #[test]
    fn service_area_measures_each_band_from_the_facility_itself() {
        let shops = points("shops", &[Some(c(0.005, 0.0001))]);
        let shop = shops.features[0].id as f64;
        let inputs = map(vec![roads(), shops]);
        let r = service_area(&inputs, &json!({"network": "roads", "facilities": "shops", "breaks": "0.3, 0.8"})).unwrap();
        assert_eq!(r.messages.len(), 1, "clean input, no notices: {:?}", r.messages);
        let out = dataset(&r);
        let band = |to: f64| -> f64 { out.features.iter().filter(|f| field(out, f, "to_break") == to).map(length).sum() };
        // Half the first segment lies on each side of the shop; 300 m each way, then 800 m: west
        // to the dead end, east to the vertex and on along both lines that leave it.
        let half = dist(c(0.005, 0.0), c(0.0, 0.0));
        assert!((band(0.3) - 600.0).abs() < 0.5, "{}", band(0.3));
        let second = 2.0 * (half - 300.0) + 2.0 * (800.0 - half);
        assert!((band(0.8) - second).abs() < 0.5, "{} vs {second}", band(0.8));
        // West of the shop, on its own segment, within the first band.
        let west = out.features.iter().any(|f| {
            field(out, f, "to_break") == 0.3 && matches!(&f.geometry, Some(Geometry::Line(p)) if p.iter().flatten().any(|q| q.x < 0.004))
        });
        assert!(west, "the facility's own segment is reached westward");
        assert!(
            out.features.iter().all(|f| field(out, f, "facility_fid") == shop && field(out, f, "from_break") < field(out, f, "to_break"))
        );
        assert!(out.features.iter().all(|f| matches!(&f.geometry, Some(Geometry::Line(p)) if p.iter().flatten().all(|q| q.x < 0.5))));
        assert!(out.fields.iter().any(|f| f.name == "cost"), "the network's own fields are kept");
    }

    /// Each part of a line goes to the facility nearest along the network, cut where they are
    /// equally near.
    #[test]
    fn service_area_gives_each_part_to_the_nearest_facility() {
        let shops = points("shops", &[Some(c(0.0, 0.0)), Some(c(0.016, 0.0))]);
        let (first, second) = (shops.features[0].id as f64, shops.features[1].id as f64);
        let inputs = map(vec![roads(), shops]);
        let r = service_area(&inputs, &json!({"network": "roads", "facilities": "shops", "breaks": 5})).unwrap();
        let out = dataset(&r);
        let east_end = |fid: f64| -> f64 {
            out.features
                .iter()
                .filter(|f| field(out, f, "facility_fid") == fid)
                .filter_map(|f| match &f.geometry {
                    Some(Geometry::Line(p)) => p.iter().flatten().filter(|q| q.y == 0.0).map(|q| q.x).reduce(f64::max),
                    _ => None,
                })
                .fold(f64::MIN, f64::max)
        };
        assert!((east_end(first) - 0.008).abs() < 1e-6, "{}", east_end(first));
        assert!(east_end(second) > 0.029, "the second shop reaches the end of the costly line: {}", east_end(second));
    }

    /// A part of a segment across ±180° runs the short way, near the antimeridian, not round the
    /// world; segments elsewhere are interpolated as before.
    #[test]
    fn a_segment_across_the_antimeridian_is_cut_the_short_way() {
        let mid = along(c(179.99, 0.0), c(-179.99, 0.0), 0.25);
        assert!((mid.x - 179.995).abs() < 1e-9, "{mid:?}");
        let over = along(c(179.99, 0.0), c(-179.99, 0.0), 0.75);
        assert!((over.x + 179.995).abs() < 1e-9, "{over:?}");
        assert_eq!(along(c(1.0, 2.0), c(3.0, 4.0), 0.5), c(2.0, 3.0));
        let mut lines = Dataset::new("roads", GeometryType::Polyline, vec![]);
        lines.push(Some(Geometry::Line(vec![vec![c(179.99, 0.0), c(-179.99, 0.0)]])), vec![]);
        let inputs = map(vec![lines, points("shops", &[Some(c(179.99, 0.0))])]);
        let r = service_area(&inputs, &json!({"network": "roads", "facilities": "shops", "breaks": "0.5"})).unwrap();
        let xs: Vec<f64> = dataset(&r)
            .features
            .iter()
            .flat_map(|f| match &f.geometry {
                Some(Geometry::Line(p)) => p.iter().flatten().map(|q| q.x).collect(),
                _ => Vec::new(),
            })
            .collect();
        assert!(!xs.is_empty() && xs.iter().all(|x| x.abs() > 179.98), "{xs:?}");
    }

    /// Two facilities at one place in the middle of a line: the first has every part reached from
    /// there, on both sides, not one side each.
    #[test]
    fn coincident_facilities_go_to_the_first() {
        let shops = points("shops", &[Some(c(0.005, 0.0)), Some(c(0.005, 0.0))]);
        let first = shops.features[0].id as f64;
        let inputs = map(vec![roads(), shops]);
        let r = service_area(&inputs, &json!({"network": "roads", "facilities": "shops", "breaks": "5"})).unwrap();
        let out = dataset(&r);
        assert!(
            out.features.iter().all(|f| field(out, f, "facility_fid") == first),
            "{:?}",
            out.features.iter().map(|f| field(out, f, "facility_fid")).collect::<Vec<_>>()
        );
    }

    /// Costs and lengths through the network, with the cost field doubling one line; along one
    /// segment directly; nothing to a separate network, said with a count; the nearest only, and
    /// within a cutoff.
    #[test]
    fn od_cost_matrix_measures_the_cheapest_way() {
        let origins = points("from", &[Some(c(0.0, 0.0)), Some(c(1.005, 1.0)), Some(c(0.002, 0.0))]);
        let destinations = points("to", &[Some(c(0.03, 0.0)), Some(c(0.01, 0.01)), Some(c(0.004, 0.0))]);
        let o: Vec<f64> = origins.features.iter().map(|f| f.id as f64).collect();
        let d: Vec<f64> = destinations.features.iter().map(|f| f.id as f64).collect();
        let inputs = map(vec![roads(), origins, destinations]);
        let run = |extra: Json| {
            let mut p = json!({"network": "roads", "origins": "from", "destinations": "to", "costField": "cost", "units": "Meters"});
            p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            od_cost_matrix(&inputs, &p).unwrap()
        };
        let r = run(json!({}));
        let out = dataset(&r);
        let row = |i: usize, j: usize| {
            out.features
                .iter()
                .find(|f| field(out, f, "origin_fid") == o[i] && field(out, f, "destination_fid") == d[j])
                .map(|f| (field(out, f, "cost"), field(out, f, "length")))
        };
        let (a, b, cc) = (dist(c(0.0, 0.0), c(0.01, 0.0)), dist(c(0.01, 0.0), c(0.02, 0.0)), dist(c(0.02, 0.0), c(0.03, 0.0)));
        let (cost, len) = row(0, 0).unwrap();
        assert!((cost - (a + b + 2.0 * cc)).abs() < 1e-6 && (len - (a + b + cc)).abs() < 1e-6, "{cost} {len}");
        let (cost, _) = row(0, 1).unwrap();
        assert!((cost - (a + dist(c(0.01, 0.0), c(0.01, 0.01)))).abs() < 1e-6);
        let (cost, _) = row(2, 2).unwrap();
        assert!((cost - dist(c(0.002, 0.0), c(0.004, 0.0))).abs() < 1e-6, "straight along the segment: {cost}");
        assert!(row(1, 0).is_none());
        assert_eq!(out.features.len(), 6);
        assert!(r.messages.iter().any(|m| m.contains("3 origin–destination pair(s) aren't connected")), "{:?}", r.messages);

        let nearest = run(json!({"count": 1}));
        let out = dataset(&nearest);
        assert_eq!(out.features.len(), 2);
        assert!(out.features.iter().all(|f| field(out, f, "rank") == 1.0));
        let within = run(json!({"cutoff": 1500}));
        assert!(dataset(&within).features.iter().all(|f| field(dataset(&within), f, "cost") <= 1500.0));
        assert_eq!(dataset(&within).features.len(), 2, "each of the two connected origins to its nearest destination");
    }

    #[test]
    fn placement_losses_follow_the_input_layer_not_its_roles_or_display_name() {
        struct Layers(Map);
        impl Inputs for Layers {
            fn dataset(&self, name: &str) -> Option<&Dataset> {
                self.0.dataset(match name {
                    "all" | "far" | "left" | "right" => "shops",
                    _ => name,
                })
            }
            fn selection(&self, name: &str) -> &[usize] {
                match name {
                    "all" => &[1, 0, 1, 99],
                    "far" => &[1],
                    "left" => &[0, 1, 2],
                    "right" => &[0, 1, 3],
                    _ => &[],
                }
            }
        }
        let shops = points("shops", &[Some(c(0.005, 0.)), Some(c(0.5, 0.5))]);
        let mut inputs = map(vec![roads(), shops.clone()]);
        inputs.0.insert("second".into(), shops);
        let inputs = Layers(inputs);
        let p = json!({"network":"roads","starts":"shops","barriers":"far"});
        let unblocked = crate::run("traceNetwork", &inputs, &p).unwrap();
        assert_eq!(dataset(&unblocked).features.len(), 1);
        assert_eq!(unblocked.losses.len(), 1, "the distant row is shared by both selections");
        for loss in &unblocked.losses {
            assert_eq!(loss.code, rustgis_data::loss::LossCode::DroppedFeature);
            assert!(loss.text.contains("1 feature(s) of 'shops' lie more than"));
        }
        let omitted = Some(c(0.5, 0.5));
        let overlap = Layers(map(vec![roads(), points("shops", &[Some(c(0.005, 0.)), omitted, omitted, omitted])]));
        let od = od_cost_matrix(&overlap, &json!({"network":"roads","origins":"left","destinations":"right"})).unwrap();
        let trace = crate::run("traceNetwork", &overlap, &json!({"network":"roads","starts":"left","barriers":"right"})).unwrap();
        assert_eq!(field(dataset(&od), &dataset(&od).features[0], "cost"), 0.);
        assert!(dataset(&trace).features.is_empty());
        for r in [od, trace] {
            assert_eq!(r.losses.len(), 1);
            assert!(r.losses[0].text.contains("3 feature(s) of 'shops' lie more than"));
        }
        for (other, count) in [("second", 2), ("shops", 1), ("all", 1)] {
            let od = od_cost_matrix(&inputs, &json!({"network":"roads","origins":"shops","destinations":other})).unwrap();
            let table = dataset(&od);
            assert_eq!(table.features.len(), 1);
            assert_eq!(field(table, &table.features[0], "cost"), 0.);
            let mut p = json!({"network":"roads","starts":"shops","barriers":other});
            let trace = crate::run("traceNetwork", &inputs, &p).unwrap();
            assert!(dataset(&trace).features.is_empty(), "the barrier still stops the start");
            assert_eq!((od.losses.len(), trace.losses.len()), (count, count), "{other}");
            for result in [&od, &trace] {
                for loss in &result.losses {
                    assert_eq!(loss.code, rustgis_data::loss::LossCode::DroppedFeature);
                    assert!(loss.text.contains("1 feature(s) of 'shops' lie more than"));
                    assert!(!result.messages.contains(&loss.text));
                }
            }
            p["perStart"] = json!(true);
            let separate = crate::run("traceNetwork", &inputs, &p).unwrap();
            assert_eq!(separate.losses.len(), count + 1);
            assert!(separate.losses[count].text.contains("1 start(s) of 'shops' reached no lines"));
        }
    }

    /// What's left out is said, one notice per kind with a count; when nothing is left, an error.
    #[test]
    fn points_left_out_are_counted() {
        let shops = points("shops", &[Some(c(0.005, 0.0)), None, Some(c(0.5, 0.5))]);
        let inputs = map(vec![roads(), shops, points("nowhere", &[Some(c(0.5, 0.5))]), points("depot", &[Some(c(0., 0.))])]);
        let r = service_area(&inputs, &json!({"network": "roads", "facilities": "shops", "breaks": "1"})).unwrap();
        let check = |r: &ToolResult, tool: &str| {
            assert_eq!(r.losses.len(), 2);
            for (loss, reason) in r.losses.iter().zip(["have no usable point", "lie more than 1.0 km from 'roads'"]) {
                assert_eq!(loss.code, rustgis_data::loss::LossCode::DroppedFeature);
                assert_eq!(loss.text, format!("{tool}: 1 feature(s) of 'shops' {reason}, and were left out"));
                assert!(!r.messages.contains(&loss.text));
            }
        };
        check(&r, "Service Area");
        for (from, to) in [("shops", "depot"), ("depot", "shops")] {
            let od = od_cost_matrix(&inputs, &json!({"network":"roads","origins":from,"destinations":to})).unwrap();
            check(&od, "OD Cost Matrix");
            assert_eq!(dataset(&od).features.len(), 1);
            assert!((field(dataset(&od), &dataset(&od).features[0], "length") * 1000. - dist(c(0., 0.), c(0.005, 0.))).abs() < 0.001);
        }
        let clean = od_cost_matrix(&inputs, &json!({"network":"roads","origins":"depot","destinations":"depot"})).unwrap();
        assert!(clean.losses.is_empty());
        let e = service_area(&inputs, &json!({"network": "roads", "facilities": "nowhere", "breaks": "1"})).unwrap_err();
        assert!(e.contains("Snap Distance"), "{e}");
        for bad in [json!("0"), json!("-1, 2"), json!("a"), json!([])] {
            assert!(service_area(&inputs, &json!({"network": "roads", "facilities": "shops", "breaks": bad})).is_err(), "{bad}");
        }
        let mut gaps = roads();
        gaps.push(None, vec![Value::Float(1.0)]);
        gaps.push(Some(Geometry::Point(c(0.0, 0.0))), vec![Value::Null]);
        gaps.push(Some(Geometry::Line(vec![vec![c(0.5, 0.5)]])), vec![Value::Null]);
        let inputs = map(vec![gaps, points("shops", &[Some(c(0.005, 0.0))])]);
        let r = service_area(&inputs, &json!({"network": "roads", "facilities": "shops", "breaks": "1", "costField": "cost"})).unwrap();
        assert_eq!(r.losses.len(), 1);
        assert_eq!(r.losses[0].code, rustgis_data::loss::LossCode::DroppedFeature);
        assert_eq!(r.losses[0].text, "Service Area: 3 feature(s) of 'roads' have no line, and were left out of the network");
        assert!(!r.messages.iter().any(|m| m.contains("no number in cost")), "a feature with no line is counted once: {:?}", r.messages);
        let mut costs = roads();
        costs.features.set_value(3, 0, Value::Null);
        costs.features.set_value(2, 0, Value::Float(0.0));
        costs.features.set_value(1, 0, Value::Float(f64::NAN));
        let inputs = map(vec![costs, points("shops", &[Some(c(0.005, 0.0))])]);
        let r = service_area(&inputs, &json!({"network": "roads", "facilities": "shops", "breaks": "5", "costField": "cost"})).unwrap();
        assert!(r.losses.is_empty());
        assert!(r.messages.iter().any(|m| m.contains("2 line(s) of 'roads' have no number in cost")), "{:?}", r.messages);
        assert!(
            r.messages.iter().any(|m| m.contains("1 line(s) of 'roads' cost zero or less in cost, and are closed")),
            "{:?}",
            r.messages
        );
        assert!(!r.messages.iter().any(|m| m.contains("past the largest number")), "{:?}", r.messages);
        // A cost so large its segments' costs overflow closes the line too, counted apart.
        let mut huge = roads();
        huge.features.set_value(3, 0, Value::Float(1e306));
        huge.push(None, vec![Value::Float(1e306)]);
        let inputs = map(vec![huge, points("shops", &[Some(c(0.005, 0.0))])]);
        let r = service_area(&inputs, &json!({"network": "roads", "facilities": "shops", "breaks": "5", "costField": "cost"})).unwrap();
        let od = od_cost_matrix(&inputs, &json!({"network":"roads","origins":"shops","destinations":"shops","costField":"cost"})).unwrap();
        for result in [r, od] {
            assert_eq!(result.losses.len(), 2);
            assert!(result.losses.iter().all(|l| l.code == rustgis_data::loss::LossCode::DroppedFeature));
            assert!(result.losses[0].text.contains("1 feature(s) of 'roads' have no line"));
            assert!(
                result.losses[1]
                    .text
                    .contains("1 line(s) of 'roads' cost so much in cost that a segment's cost is past the largest number")
            );
            assert!(!result.messages.iter().any(|m| m.contains("past the largest number")));
        }
        // Every line closed so: the refusal says why.
        let mut all = roads();
        all.features.edit_rows(|rows| {
            for f in rows.iter_mut() {
                f.attrs[0] = Value::Float(1e306);
            }
        });
        let inputs = map(vec![all, points("shops", &[Some(c(0.005, 0.0))])]);
        let e = service_area(&inputs, &json!({"network": "roads", "facilities": "shops", "breaks": "5", "costField": "cost"})).unwrap_err();
        assert!(e.contains("has no lines to search") && e.contains("4 line(s) of 'roads' cost so much"), "{e}");
    }

    /// A point just across ±180° from a line is moved onto it, about 110 m away, not left out as
    /// if it were the whole Earth's width away.
    #[test]
    fn a_point_across_the_antimeridian_snaps_to_the_line_beside_it() {
        let mut lines = Dataset::new("roads", GeometryType::Polyline, vec![]);
        lines.push(Some(Geometry::Line(vec![vec![c(-180.0, 0.0), c(-179.99, 0.0)]])), vec![]);
        let inputs = map(vec![lines, points("shops", &[Some(c(179.999, 0.0))])]);
        let r = service_area(&inputs, &json!({"network": "roads", "facilities": "shops", "breaks": "0.5"})).unwrap();
        assert_eq!(r.messages.len(), 1, "{:?}", r.messages);
        assert!(!dataset(&r).features.is_empty());
    }

    /// Ids stored wrapped, as a GeoPackage's negative ones are, are written back as they were;
    /// and an origin that reaches one destination but not another says so even when only the
    /// nearest is kept.
    #[test]
    fn od_rows_keep_negative_ids_and_count_pairs_past_the_kept_ones() {
        let mut from = points("from", &[Some(c(0.0, 0.0))]);
        from.features.set_id(0, (-2i64).cast_unsigned());
        let to = points("to", &[Some(c(0.01, 0.0)), Some(c(1.005, 1.0))]);
        let inputs = map(vec![roads(), from, to]);
        let r = od_cost_matrix(&inputs, &json!({"network": "roads", "origins": "from", "destinations": "to", "count": 1})).unwrap();
        let out = dataset(&r);
        assert_eq!(out.features.len(), 1);
        assert_eq!(field(out, &out.features[0], "origin_fid"), -2.0);
        assert!(r.messages.iter().any(|m| m.contains("1 origin–destination pair(s) aren't connected")), "{:?}", r.messages);
        let r = service_area(
            &map(vec![roads(), {
                let mut shops = points("shops", &[Some(c(0.005, 0.0))]);
                shops.features.set_id(0, (-7i64).cast_unsigned());
                shops
            }]),
            &json!({"network": "roads", "facilities": "shops", "breaks": "1"}),
        )
        .unwrap();
        assert!(dataset(&r).features.iter().all(|f| field(dataset(&r), f, "facility_fid") == -7.0));
    }

    /// Every origin's row the same, bit for bit, on one thread or several.
    #[test]
    fn od_cost_matrix_is_the_same_on_any_thread_count() {
        let at: Vec<Option<Coord>> = (0..40).map(|i| Some(c(f64::from(i) * 0.00075, if i % 3 == 0 { 0.0 } else { 0.001 }))).collect();
        let inputs = map(vec![roads(), points("pts", &at)]);
        let p = json!({"network": "roads", "origins": "pts", "destinations": "pts", "snapDistance": 200});
        let rows = |threads| {
            let r = od_cost_matrix_on(&inputs, &p, Some(threads)).unwrap();
            dataset(&r).features.iter().map(|f| f.attrs.iter().map(|v| format!("{v:?}")).collect::<Vec<_>>()).collect::<Vec<_>>()
        };
        let one = rows(1);
        assert!(one.len() > 100);
        assert_eq!(one, rows(4));
    }

    #[test]
    fn service_area_is_the_same_on_any_thread_count() {
        let mut net = Dataset::new("roads", GeometryType::Polyline, vec![]);
        // Varying segment counts (17 per feature -> 680 segments total) ensure 4-thread chunk
        // boundaries (170 segments) split features mid-row so boundary extension runs.
        for i in 0..40usize {
            let y = (i as f64) * 0.002;
            let pts: Vec<Coord> = (0..=17).map(|k| c((k as f64) * 0.002, y)).collect();
            net.push(Some(Geometry::Line(vec![pts])), vec![]);
        }
        let shops = points("shops", &[Some(c(0.0, 0.0)), Some(c(0.02, 0.04))]);
        let inputs = map(vec![net, shops]);
        let p = json!({"network": "roads", "facilities": "shops", "breaks": "0.5, 1.5, 3.0"});
        let run = |threads| {
            let r = service_area_on(&inputs, &p, Some(threads)).unwrap();
            dataset(&r)
                .features
                .iter()
                .map(|f| (format!("{:?}", f.geometry), f.attrs.iter().map(|v| format!("{v:?}")).collect::<Vec<_>>()))
                .collect::<Vec<_>>()
        };
        let one = run(1);
        assert!(!one.is_empty());
        assert_eq!(one, run(3));
        assert_eq!(one, run(4));
    }

    #[test]
    fn od_early_stop_with_count_and_memory_cap_matches_full_search() {
        let at: Vec<Option<Coord>> =
            vec![Some(c(0.0, 0.0)), Some(c(0.004, 0.0)), Some(c(0.01, 0.0)), Some(c(0.02, 0.0)), Some(c(1.005, 1.0))];
        let inputs = map(vec![roads(), points("pts", &at)]);
        let limited = od_cost_matrix(&inputs, &json!({"network": "roads", "origins": "pts", "destinations": "pts", "count": 2})).unwrap();
        let full = od_cost_matrix(&inputs, &json!({"network": "roads", "origins": "pts", "destinations": "pts"})).unwrap();
        // Top 2 per origin must match full search truncated to rank <= 2.
        let kept: Vec<_> =
            dataset(&full).features.iter().filter(|f| field(dataset(&full), f, "rank") <= 2.0).map(|f| f.attrs.clone()).collect();
        let got: Vec<_> = dataset(&limited).features.iter().map(|f| f.attrs.clone()).collect();
        assert_eq!(got, kept);
        // When both cutoff and count are given, `unreached` must still count destinations beyond
        // the cutoff in the same connected component.
        let both_limited =
            od_cost_matrix(&inputs, &json!({"network": "roads", "origins": "pts", "destinations": "pts", "count": 1, "cutoff": 0.6}))
                .unwrap();
        let cutoff_only =
            od_cost_matrix(&inputs, &json!({"network": "roads", "origins": "pts", "destinations": "pts", "cutoff": 0.6})).unwrap();
        let unreached_msg = |r: &ToolResult| r.messages.iter().find(|m| m.contains("cost more than")).cloned();
        assert!(unreached_msg(&both_limited).is_some(), "expected cutoff unreached notice: {:?}", both_limited.messages);
        assert_eq!(unreached_msg(&both_limited), unreached_msg(&cutoff_only), "{:?} vs {:?}", both_limited.messages, cutoff_only.messages);
        // Memory-based cap scales down below MAX_PAIRS on constrained memory budgets.
        assert_eq!(od_max_pairs(1024 * OD_PAIR_BYTES, 0), 1024);
        assert_eq!(od_max_pairs(512, 1024), 0);
        assert_eq!(od_max_pairs(usize::MAX, 0), MAX_PAIRS);

        // Extreme weights whose cumulative path cost overflows f64::MAX must still report
        // unreached same-component destinations when `count` is set.
        let mut heavy = Dataset::new("heavy", GeometryType::Polyline, vec![Field::new("w", FieldType::Double)]);
        for (x0, x1) in [(0.0, 0.01), (0.01, 0.02), (0.02, 0.03)] {
            heavy.push(Some(Geometry::Line(vec![vec![c(x0, 0.0), c(x1, 0.0)]])), vec![Value::Float(1e305)]);
        }
        let orig = points("orig", &[Some(c(0.0, 0.0))]);
        let dest = points("dest", &[Some(c(0.005, 0.0)), Some(c(0.03, 0.0))]);
        let heavy_inputs = map(vec![heavy, orig, dest]);
        let heavy_res = od_cost_matrix(
            &heavy_inputs,
            &json!({"network": "heavy", "origins": "orig", "destinations": "dest", "costField": "w", "count": 1}),
        )
        .unwrap();
        let heavy_full =
            od_cost_matrix(&heavy_inputs, &json!({"network": "heavy", "origins": "orig", "destinations": "dest", "costField": "w"}))
                .unwrap();
        assert_eq!(dataset(&heavy_res).features.len(), 1);
        let heavy_unreached = |r: &ToolResult| r.messages.iter().find(|m| m.contains("aren't connected")).cloned();
        assert!(
            heavy_unreached(&heavy_res).is_some(),
            "overflowed same-component destination must be reported as unreached: {:?}",
            heavy_res.messages
        );
        assert_eq!(heavy_unreached(&heavy_res), heavy_unreached(&heavy_full));

        // Even when the sum of full segment costs stays finite (~1.67e308 < f64::MAX), a route
        // near the overflow boundary disables early-stop (`paths_always_finite() == false`) so
        // placed-end pieces or path-order rounding can never drop an unreached count.
        let mut boundary = Dataset::new("boundary", GeometryType::Polyline, vec![Field::new("w", FieldType::Double)]);
        for (x0, x1) in [(0.0, 0.01), (0.01, 0.02), (0.02, 0.03)] {
            boundary.push(Some(Geometry::Line(vec![vec![c(x0, 0.0), c(x1, 0.0)]])), vec![Value::Float(5e304)]);
        }
        let boundary_graph = Graph::of(&boundary, &[0, 1, 2], Some(0), Joins::Vertices).unwrap();
        assert!(!boundary_graph.paths_always_finite());
        let boundary_inputs =
            map(vec![boundary, points("orig", &[Some(c(0.0, 0.0))]), points("dest", &[Some(c(0.005, 0.0)), Some(c(0.03, 0.0))])]);
        let b_count = od_cost_matrix(
            &boundary_inputs,
            &json!({"network": "boundary", "origins": "orig", "destinations": "dest", "costField": "w", "count": 1}),
        )
        .unwrap();
        let b_full =
            od_cost_matrix(&boundary_inputs, &json!({"network": "boundary", "origins": "orig", "destinations": "dest", "costField": "w"}))
                .unwrap();
        assert_eq!(heavy_unreached(&b_count), heavy_unreached(&b_full));
    }
}
