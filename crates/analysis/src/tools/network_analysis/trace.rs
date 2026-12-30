//! Split the network at barriers once. Each start seeds the search without cutting other paths.
use super::*;
use crate::control::{Cancelled, Pace, begin, check, reached};
use rustgis_data::error::ErrorCode;
use rustgis_geom::wgs84_distance_m as distance;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

struct Edge {
    a: usize,
    b: usize,
    row: usize,
    length: f64,
    both: bool,
}

#[derive(Default)]
struct Node {
    edges: Vec<usize>,
    stop: bool,
}

#[derive(Clone, Copy)]
enum Origin {
    Vertex(usize),
    Inside { edge: usize, at: Coord, fraction: f64 },
}

struct Span {
    edge: usize,
    lo: f64,
    hi: f64,
}

struct Trace {
    points: Vec<Coord>,
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    sources: HashMap<usize, ([usize; 2], [f64; 2])>,
    starts: Vec<Origin>,
    blocked_rows: HashSet<usize>,
}

/// Reused across start groups. Only endpoints of fully reached edges participate.
#[derive(Default)]
struct CycleScratch {
    full: Vec<bool>,
    roots: Vec<usize>,
    group: Vec<usize>,
    arcs: Vec<Vec<usize>>,
    state: Vec<u8>,
}

// Neighbouring node keys can be less than a micrometre apart. Prefer the nearer
// vertex inside the snap tolerance, breaking an exact tie in digitizing order.
fn endpoint(at: Coord, points: &[Coord], a: usize, b: usize) -> Option<usize> {
    if a == b {
        return Some(a);
    }
    let (da, db) = (distance(at, points[a]), distance(at, points[b]));
    (da.min(db) < 1e-6).then_some(if da <= db { a } else { b })
}

impl Trace {
    fn build(graph: &Graph, starts: &[(u64, Placed)], barriers: &[(u64, Placed)], p: &Json) -> Result<Self, String> {
        check()?;
        let mut pace = Pace::default();
        let direction = s(p, "direction");
        let mut cuts = BTreeMap::<usize, Vec<(Placed, Option<usize>)>>::new();
        for (id, &(_, p)) in starts.iter().enumerate() {
            if pace.stop(4096) {
                return Err(Cancelled.into());
            }
            cuts.entry(p.seg).or_default().push((p, Some(id)));
        }
        for &(_, p) in barriers {
            if pace.stop(4096) {
                return Err(Cancelled.into());
            }
            cuts.entry(p.seg).or_default().push((p, None));
        }
        let mut trace = Self {
            points: vec![Coord::new(0., 0.); graph.nodes()],
            nodes: (0..graph.nodes()).map(|_| Node::default()).collect(),
            edges: Vec::new(),
            sources: HashMap::new(),
            starts: vec![Origin::Vertex(0); starts.len()],
            blocked_rows: HashSet::new(),
        };
        for i in 0..graph.segments() {
            if pace.stop(4096) {
                return Err(Cancelled.into());
            }
            let seg = graph.segment(i).ok_or("Trace Network: missing segment")?;
            if crate::network::collapsed(seg.from, seg.to) {
                continue;
            }
            trace.points[seg.a] = seg.from;
            trace.points[seg.b] = seg.to;
            let mut left = seg.a;
            let mut split = cuts.remove(&i).unwrap_or_default();
            // Geodesic distance from the first vertex can decrease along a long segment.
            split.sort_by(|a, b| a.0.fraction.total_cmp(&b.0.fraction));
            // Only barriers change the topology. For every interval between two
            // barriers, locate its starts without cutting each other's paths.
            let mut first = 0;
            let mut from = 0.;
            let stops = split.iter().enumerate().filter_map(|(k, (p, id))| id.is_none().then_some((k, p.at, p.fraction)));
            for (end, at, to) in stops.chain(std::iter::once((split.len(), seg.to, 1.))) {
                if pace.stop(4096) {
                    return Err(Cancelled.into());
                }
                let next = if end == split.len() {
                    seg.b
                } else if let Some(n) = endpoint(at, &trace.points, left, seg.b) {
                    n
                } else {
                    trace.points.push(at);
                    trace.nodes.push(Node::default());
                    trace.nodes.len() - 1
                };
                for (start, id) in &split[first..end] {
                    if pace.stop(4096) {
                        return Err(Cancelled.into());
                    }
                    let index = id.ok_or("Trace Network: missing start")?;
                    trace.starts[index] = if let Some(n) = endpoint(start.at, &trace.points, left, next) {
                        Origin::Vertex(n)
                    } else {
                        Origin::Inside { edge: trace.edges.len(), at: start.at, fraction: (start.fraction - from) / (to - from) }
                    };
                }
                let edge = trace.edges.len();
                trace.link(left, next, seg.row, direction);
                if edge < trace.edges.len()
                    && let Some(vertices) = graph.source_vertices(i)
                {
                    trace.sources.try_reserve(1).map_err(|e| crate::heights::no_memory("Trace Network", &e))?;
                    let lo = if left == seg.a { 0.0 } else { from };
                    let hi = if next == seg.b { 1.0 } else { to };
                    trace.sources.insert(edge, (vertices, [lo, hi]));
                }
                if end < split.len() {
                    trace.nodes[next].stop = true;
                    trace.blocked_rows.insert(seg.row);
                }
                left = next;
                first = end + 1;
                from = to;
            }
        }
        Ok(trace)
    }

    fn link(&mut self, a: usize, b: usize, row: usize, direction: &str) {
        if a == b {
            return;
        }
        let edge = self.edges.len();
        let forward = direction != "upstream";
        let reverse = direction != "downstream";
        if forward {
            self.nodes[a].edges.push(edge);
        }
        if reverse {
            self.nodes[b].edges.push(edge);
        }
        self.edges.push(Edge { a, b, row, both: forward && reverse, length: distance(self.points[a], self.points[b]) });
    }

    /// Checks Cancel during traversal and immediately before and after sorting the
    /// spans. The sort and the subsequent interval merge each finish before the
    /// next check, which for the merge is at the start of cycle counting.
    fn walk(&self, starts: &[Origin], limit: f64, direction: &str) -> Result<Vec<Span>, String> {
        check()?;
        let mut pace = Pace::default();
        let mut spans = Vec::new();
        let mut queue = BinaryHeap::new();
        let mut seen = HashSet::new();
        // A virtual start reaches each allowed endpoint at its own cost. Endpoint
        // searches share the queue, but never pay for another start's split.
        let mut travel = |edge: usize, at: Coord, fraction: f64, back: bool, d: f64, queue: &mut BinaryHeap<_>| {
            let e = &self.edges[edge];
            let to = if back { e.a } else { e.b };
            let end = if back { 0. } else { 1. };
            let length = if fraction == 0. || fraction == 1. { e.length } else { distance(at, self.points[to]) };
            let reached = if length <= limit - d {
                if d + length < limit && !self.nodes[to].stop {
                    queue.push(Reverse(((d + length).to_bits(), to)));
                }
                end
            } else {
                fraction + (end - fraction) * cut_fraction(at, self.points[to], limit - d)
            };
            spans.push(Span { edge, lo: fraction.min(reached), hi: fraction.max(reached) });
        };
        for &start in starts {
            if pace.stop(4096) {
                return Err(Cancelled.into());
            }
            match start {
                Origin::Vertex(n) => queue.push(Reverse((0u64, n))),
                Origin::Inside { edge, at, fraction } => {
                    if direction != "upstream" {
                        travel(edge, at, fraction, false, 0., &mut queue);
                    }
                    if direction != "downstream" {
                        travel(edge, at, fraction, true, 0., &mut queue);
                    }
                }
            }
        }
        while let Some(Reverse((bits, n))) = queue.pop() {
            if pace.stop(4096) {
                return Err(Cancelled.into());
            }
            let d = f64::from_bits(bits);
            if self.nodes[n].stop || d >= limit || !seen.insert(n) {
                continue;
            }
            for &i in &self.nodes[n].edges {
                if pace.stop(4096) {
                    return Err(Cancelled.into());
                }
                let back = self.edges[i].b == n;
                travel(i, self.points[n], if back { 1. } else { 0. }, back, d, &mut queue);
            }
        }
        // Merge only touching or overlapping intervals, preserving gaps and segment order.
        check()?;
        spans.sort_unstable_by(|a, b| a.edge.cmp(&b.edge).then_with(|| a.lo.total_cmp(&b.lo)));
        check()?;
        spans.dedup_by(|next, prev| {
            // Opposing cuts can round to adjacent fractions at a common endpoint.
            if prev.edge != next.edge || next.lo - prev.hi > 2. * f64::EPSILON {
                return false;
            }
            prev.hi = prev.hi.max(next.hi);
            true
        });
        Ok(spans)
    }

    /// Contract two-way portions before counting directed back edges. Visiting a
    /// two-way shortcut first can otherwise hide a return through a directed path.
    /// The initial buffer allocations and the sort of touched nodes each run to
    /// completion between Cancel checks.
    fn cycles(&self, reach: &[Span], scratch: &mut CycleScratch) -> Result<usize, String> {
        check()?;
        let mut pace = Pace::default();
        let CycleScratch { full, roots, group, arcs, state } = scratch;
        roots.clear();
        for span in reach {
            if pace.stop(4096) {
                return Err(Cancelled.into());
            }
            if span.lo == 0. && span.hi == 1. {
                if full.is_empty() {
                    full.resize(self.edges.len(), false);
                    group.resize(self.nodes.len(), usize::MAX);
                    arcs.resize_with(self.nodes.len(), Vec::new);
                    state.resize(self.nodes.len(), 0);
                }
                full[span.edge] = true;
                let e = &self.edges[span.edge];
                for n in [e.a, e.b] {
                    if state[n] == 0 {
                        state[n] = 1;
                        roots.push(n);
                    }
                }
            }
        }
        if roots.is_empty() {
            return Ok(0);
        }
        // Keep the original node order: the directed DFS back-edge count depends on it.
        check()?;
        roots.sort_unstable();
        check()?;
        let mut count = 0;
        let mut pending = Vec::new();
        for &root in roots.iter() {
            if pace.stop(4096) {
                return Err(Cancelled.into());
            }
            state[root] = 0;
            if group[root] != usize::MAX || self.nodes[root].stop {
                continue;
            }
            group[root] = root;
            pending.push((root, usize::MAX));
            while let Some((n, parent)) = pending.pop() {
                for &i in &self.nodes[n].edges {
                    if pace.stop(4096) {
                        return Err(Cancelled.into());
                    }
                    let e = &self.edges[i];
                    let to = if e.a == n { e.b } else { e.a };
                    if i == parent || !full[i] || self.nodes[to].stop {
                        continue;
                    }
                    if !e.both {
                        arcs[root].push(to);
                    } else if group[to] == usize::MAX {
                        group[to] = root;
                        pending.push((to, i));
                    } else if n < to {
                        // Count each surplus edge once.
                        count += 1;
                    }
                }
            }
        }
        let mut stack = Vec::new();
        for &root in roots.iter() {
            if pace.stop(4096) {
                return Err(Cancelled.into());
            }
            if state[root] != 0 || arcs[root].is_empty() {
                continue;
            }
            stack.push((root, 0));
            state[root] = 1;
            while let Some((n, k)) = stack.pop() {
                if pace.stop(4096) {
                    return Err(Cancelled.into());
                }
                let Some(&target) = arcs[n].get(k) else {
                    state[n] = 2;
                    continue;
                };
                stack.push((n, k + 1));
                let to = group[target];
                match state[to] {
                    0 => {
                        state[to] = 1;
                        stack.push((to, 0));
                    }
                    1 => count += 1,
                    _ => {}
                }
            }
        }
        for &n in roots.iter() {
            if pace.stop(4096) {
                return Err(Cancelled.into());
            }
            group[n] = usize::MAX;
            arcs[n].clear();
            state[n] = 0;
        }
        for span in reach {
            if pace.stop(4096) {
                return Err(Cancelled.into());
            }
            full[span.edge] = false;
        }
        Ok(count)
    }
}

#[test]
fn cycles_keep_node_order_and_clear_only_the_reached_subgraph_between_starts() {
    let mut trace = Trace {
        points: (0..1000).map(|i| Coord::new(i as f64 / 1000., 0.)).collect(),
        nodes: (0..1000).map(|_| Node::default()).collect(),
        edges: Vec::new(),
        sources: HashMap::new(),
        starts: Vec::new(),
        blocked_rows: HashSet::new(),
    };
    // DFS from 0 finds one back edge. Starting at the first edge's source (1) finds two.
    for (a, b) in [(1, 0), (0, 1), (0, 2), (2, 1)] {
        trace.link(a, b, 0, "downstream");
    }
    trace.link(3, 4, 1, "connected");
    let reach: Vec<_> = (0..5).map(|edge| Span { edge, lo: 0., hi: 1. }).collect();
    let mut scratch = CycleScratch::default();
    for _ in 0..2 {
        assert_eq!(trace.cycles(&reach[..4], &mut scratch).unwrap(), 1);
        assert_eq!(scratch.roots, [0, 1, 2]);
        assert_eq!(trace.cycles(&reach[..1], &mut scratch).unwrap(), 0);
        assert_eq!(scratch.roots, [0, 1]);
        assert_eq!(trace.cycles(&reach[4..], &mut scratch).unwrap(), 0);
        assert_eq!(scratch.roots, [3, 4]);
    }
    trace.nodes[1].stop = true;
    assert_eq!(trace.cycles(&reach, &mut scratch).unwrap(), 0);
}

// Invert the geodesic length along the coordinate segment, including at the antimeridian.
fn cut_fraction(a: Coord, b: Coord, meters: f64) -> f64 {
    let (mut lo, mut hi) = (0., 1.);
    for _ in 0..54 {
        let mid = (lo + hi) * 0.5;
        match distance(a, along(a, b, mid)).total_cmp(&meters) {
            std::cmp::Ordering::Equal => return mid,
            std::cmp::Ordering::Less => lo = mid,
            std::cmp::Ordering::Greater => hi = mid,
        }
    }
    (lo + hi) * 0.5
}

// Bound both the row list and the graph before allocating either. Check original
// endpoints here because another row may supply the graph's rounded node.
pub(super) fn check_size(ds: &Dataset, sel: &[usize], points: usize, snaps: usize, budget: usize) -> Result<bool, String> {
    let mut pace = Pace::default();
    let mut size = 0usize;
    let to = ds.lonlat_conversion()?;
    let mut ambiguous = false;
    let mut work_exceeded = false;
    for row in selected_rows(sel, ds.features.len()) {
        if pace.stop(4096) {
            return Err(Cancelled.into());
        }
        let mut count = 0usize;
        let mut scratch = 0usize;
        if let Some(Geometry::Line(parts)) = ds.features.geometry(row).as_deref() {
            for part in parts {
                if pace.stop(4096) {
                    return Err(Cancelled.into());
                }
                count = count.saturating_add(part.len().saturating_sub(1));
                // Reprojection copies a row at a time, including parts with no edges.
                if !to.is_identity() {
                    scratch = scratch.saturating_add(1).saturating_add(part.len());
                    if scratch > budget {
                        return Err(ErrorCode::MemoryBudgetExceeded
                            .message("Trace Network: too many parts or vertices to reproject. Split the line into smaller features"));
                    }
                }
                if !work_exceeded {
                    let mut previous = None;
                    for &c in part {
                        if pace.stop(4096) {
                            return Err(Cancelled.into());
                        }
                        let current = to.point(c).filter(|p| p.is_finite() && p.y.abs() <= 90.);
                        if let (Some(a), Some(b)) = (previous, current)
                            && a != b
                            && crate::network::collapsed(a, b)
                        {
                            ambiguous = true;
                        }
                        previous = current;
                    }
                }
            }
        }
        size = size.saturating_add(count.max(1));
        if points.saturating_add(size) > budget {
            return Err(ErrorCode::MemoryBudgetExceeded
                .message("Trace Network: too many segments or points. Select a smaller network or fewer points"));
        }
        if !crate::control::uncapped() && snaps.saturating_mul(size) > 50_000_000 {
            work_exceeded = true;
        }
    }
    if work_exceeded {
        return Err("Trace Network: too many segments or points. Select a smaller network or fewer points".into());
    }
    Ok(ambiguous)
}

/// The sort and deduplication of selected point rows finish between Cancel checks.
pub(in crate::tools) fn run(inp: &dyn Inputs, p: &Json) -> Result<ToolResult, String> {
    const TOOL: &str = "Trace Network";
    check()?;
    let mut pace = Pace::default();
    let mut args = p.clone();
    // A trace never multiplies distance by the service area's cost field.
    if let Some(obj) = args.as_object_mut() {
        obj.remove("costField");
    }
    let no_barriers = p.get("barriers").is_none_or(|v| v.is_null() || v.as_str() == Some(""));
    // Snapping scans every segment per point, including points eventually rejected.
    let mut points = 0usize;
    for key in ["starts", "barriers"] {
        if key == "barriers" && no_barriers {
            continue;
        }
        let ds = input(inp, p, key)?;
        let sel = selection_of(inp, p, key);
        points = points.saturating_add(if sel.is_empty() { ds.features.len() } else { sel.len() });
    }
    let ds = input(inp, p, "network")?;
    let separate = p["perStart"] == true;
    let selection = s(p, "result") == "selection";
    let index_rows = separate && !selection && !ds.lonlat_conversion()?.is_identity();
    // A segment has at most two endpoints. Allow 256 extra bytes per segment
    // for the row index, bit keys and references into the original geometry.
    let budget = rustgis_data::memory::planned(4096, 20_000_000, if index_rows { 1280 } else { 1024 });
    if points > budget {
        return Err(ErrorCode::MemoryBudgetExceeded.message("Trace Network: too many points. Select fewer points"));
    }
    let starts_ds = input(inp, p, "starts")?;
    let snaps = if !no_barriers && std::ptr::eq(starts_ds, input(inp, p, "barriers")?) {
        let a = selection_of(inp, p, "starts");
        let b = selection_of(inp, p, "barriers");
        if a.is_empty() || b.is_empty() {
            starts_ds.features.len()
        } else {
            let mut union = point_rows(inp, p, "starts", starts_ds);
            union.extend(selected_rows(b, starts_ds.features.len()));
            union.sort_unstable();
            union.dedup();
            check()?;
            union.len()
        }
    } else {
        points
    };
    let mut ambiguous = check_size(ds, selection_of(inp, p, "network"), points, snaps, budget)?;
    let mut net = network(inp, &args, TOOL)?;
    let mut collapsed = 0;
    for i in 0..net.graph.segments() {
        if pace.stop(4096) {
            return Err(Cancelled.into());
        }
        if let Some(s) = net.graph.segment(i)
            && crate::network::collapsed(s.from, s.to)
        {
            ambiguous |= s.a != s.b;
            collapsed += 1;
        }
    }
    if collapsed == net.graph.segments() {
        return Err(format!("{TOOL}: '{}' has only collapsed segments", ds.name));
    }
    if ambiguous {
        return Err(format!(
            "Trace Network: '{}' has consecutive vertices at the same location with different longitudes. Use one longitude for each such vertex across the network and remove duplicate points",
            ds.name
        ));
    }
    if collapsed > 0 {
        net.losses.push(rustgis_data::loss::LossMessage {
            code: rustgis_data::loss::LossCode::DroppedGeometry,
            text: format!("{TOOL}: {collapsed} collapsed segment(s) of '{}' were left out", ds.name),
        });
    }
    let (starts, other) = if no_barriers {
        place(inp, p, "starts", None, &mut net, TOOL)?
    } else {
        place_roles(inp, p, "starts", "barriers", &mut net, TOOL)?
    };
    let barriers: &[_] = if no_barriers { &[] } else { other.as_ref().unwrap_or(&starts) };
    let limit = if p.get("limit").is_none_or(|v| v.is_null() || v.as_str().is_some_and(|s| s.trim().is_empty())) {
        f64::INFINITY
    } else {
        num(p, "limit")
            .map(|v| v * net.unit_m)
            .filter(|v| v.is_finite() && *v > 0.)
            .ok_or("Trace Network: limit must be a positive distance")?
    };
    if selection && separate {
        return Err("Trace Network: Separate Starts requires features".into());
    }
    let mut out = Dataset::new(
        out_name(p, format!("{}_Trace", net.ds.name)),
        GeometryType::Polyline,
        vec![
            Field::new("start_fid", FieldType::Integer),
            Field::new("length", FieldType::Double),
            Field::new("line_count", FieldType::Integer),
        ],
    );
    out.held_in = net.ds.coord_crs();
    out.crs = net.ds.crs;
    let convert = Crs::LonLat.to(if selection { Crs::LonLat } else { out.held_in })?;
    let to_lonlat = ds.lonlat_conversion()?;
    let mut indexed = HashMap::new();
    let mut slots = budget.saturating_mul(2);
    let key = |c: Coord| (c.x.to_bits(), c.y.to_bits());
    const UNREPRESENTABLE: &str =
        "Trace Network: cannot represent the reached line in the network coordinate system. Use selection instead";
    let include_barriers = p["includeBarriers"] != false;
    let mut selected = Vec::new();
    let mut total = 0usize;
    let mut cycles = 0usize;
    let start_name = &input(inp, p, "starts")?.name;
    let mut empty = 0usize;
    let mut excluded = 0usize;
    let mut examples = Vec::new();
    let dimensions = (!selection).then(|| ds.features.layer_zm());
    let z = dimensions.is_some_and(|d| d.z != rustgis_data::HowMany::None);
    let m = dimensions.is_some_and(|d| d.m != rustgis_data::HowMany::None);
    // Each retained part has two vertices. Allow both ordinate arrays' growth headroom.
    let value_bytes = 4 * size_of::<f64>() as u64 * (u64::from(z) + u64::from(m));
    let max_parts = rustgis_data::memory::planned(4096, 20_000_000, 256 + value_bytes);
    let groups = starts.chunks(if separate { 1 } else { starts.len().max(1) });
    let reuse_rows = groups.len() > 1;
    let visits = net.graph.nodes() + net.graph.segments() + 2 * points;
    // Non-stoppable runs must not scan an entire network once per start without a bound.
    if !crate::control::uncapped() && groups.len().saturating_mul(visits) > 50_000_000 {
        return Err("Trace Network: too many visits. Combine starts or select fewer features".into());
    }
    let trace = Trace::build(&net.graph, &starts, barriers, p)?;
    let mut scratch = CycleScratch::default();
    let mut said = crate::heights::Between::default();
    let mut sources = crate::heights::RowValues::new(ds);
    begin(groups.len());
    for (index, group) in groups.enumerate() {
        check()?;
        reached(index);
        let origins = if separate { &trace.starts[index..=index] } else { &trace.starts[..] };
        let reach = trace.walk(origins, limit, s(p, "direction"))?;
        cycles += trace.cycles(&reach, &mut scratch)?;
        let mut rows = HashSet::new();
        let mut filtered = false;
        let mut parts = Vec::new();
        let mut taken = crate::heights::Taken::new(z, m);
        let mut supplied = false;
        let mut empty_vertices = 0;
        let mut length = 0.;
        for span in reach {
            if pace.stop(4096) {
                return Err(Cancelled.into());
            }
            let edge = &trace.edges[span.edge];
            if selection && rows.contains(&edge.row) {
                continue;
            }
            // A positive fraction can round back to the vertex at a distance limit.
            let a = trace.points[edge.a];
            let b = trace.points[edge.b];
            let from = along(a, b, span.lo);
            let to = along(a, b, span.hi);
            if crate::network::collapsed(from, to) {
                continue;
            }
            if !include_barriers && trace.blocked_rows.contains(&edge.row) {
                filtered = true;
                continue;
            }
            rows.insert(edge.row);
            if selection {
                continue;
            }
            if (from.x - to.x).abs() > 180. {
                return Err("Trace Network: a reached line would span the map at the antimeridian. No feature was created. Use selection only to identify original lines, which may still span the map".into());
            }
            let part = if convert.is_identity() {
                [from, to]
            } else {
                // A single walk emits spans in row order. Only separate walks can
                // revisit a row. As in HeldPlaces, the first exact reading wins.
                if !reuse_rows && !indexed.contains_key(&edge.row) {
                    indexed.clear();
                    slots = budget.saturating_mul(2);
                }
                let held = match indexed.entry(edge.row) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        let mut by_place = HashMap::new();
                        if let Some(Geometry::Line(parts)) = ds.features.geometry(edge.row).as_deref() {
                            for part in parts {
                                if pace.stop(4096) {
                                    return Err(Cancelled.into());
                                }
                                for at in part {
                                    if pace.stop(4096) {
                                        return Err(Cancelled.into());
                                    }
                                    if at.is_finite()
                                        && let Some(read) = to_lonlat.point(*at)
                                        && let std::collections::hash_map::Entry::Vacant(slot) = by_place.entry(key(read))
                                    {
                                        slots = slots.checked_sub(1).ok_or_else(|| {
                                            ErrorCode::MemoryBudgetExceeded
                                                .message("Trace Network: too many projected vertices. Combine starts or use selection")
                                        })?;
                                        slot.insert(*at);
                                    }
                                }
                            }
                        }
                        entry.insert(by_place)
                    }
                };
                let own = |c: Coord| {
                    if let Some(&at) = held.get(&key(c)) {
                        return Ok(at);
                    }
                    if out.held_in == Crs::WebMercator && c.y.abs() > rustgis_geom::MAX_LAT {
                        return Err(UNREPRESENTABLE);
                    }
                    convert.point(c).filter(|c| c.is_finite()).ok_or(UNREPRESENTABLE)
                };
                let part = [own(from)?, own(to)?];
                // A cut can round to the projection of the original vertex, even
                // when that projection differs slightly from the stored vertex.
                if (!held.contains_key(&key(from)) && convert.point(to) == Some(part[0]))
                    || (!held.contains_key(&key(to)) && convert.point(from) == Some(part[1]))
                {
                    return Err(UNREPRESENTABLE.into());
                }
                part
            };
            if part[0] == part[1] {
                return Err(UNREPRESENTABLE.into());
            }
            total += 1;
            if total > max_parts {
                return Err(ErrorCode::MemoryBudgetExceeded.message("Trace Network: too many parts. Reduce the limit or combine starts"));
            }
            length += distance(from, to);
            if z || m {
                let source = trace
                    .sources
                    .get(&span.edge)
                    .map(|segment| Ok::<_, String>((segment, sources.of(edge.row, TOOL)?)))
                    .transpose()?
                    .filter(|(_, (z, m))| z.is_some() || m.is_some());
                for t in [span.lo, span.hi] {
                    if let Some((segment, lists)) = source {
                        let (vertices, [lo, hi]) = *segment;
                        let fraction = lo + t * (hi - lo);
                        let missing_before = said.missing;
                        sources.read(vertices, fraction);
                        let values = crate::heights::between_lists(lists, vertices, fraction, &mut said)
                            .ok_or_else(|| crate::heights::misplaced(TOOL))?;
                        let absent = (z && lists.0.is_none()) || (m && lists.1.is_none());
                        said.missing += usize::from(absent && said.missing == missing_before);
                        taken.take_values(values, TOOL)?;
                        supplied = true;
                    } else {
                        taken.take_none(TOOL)?;
                        empty_vertices += 1;
                    }
                }
            }
            parts.push(part.to_vec());
        }
        sources.finish();
        if rows.is_empty() {
            if filtered {
                excluded += 1;
            } else {
                empty += 1;
                if separate
                    && examples.len() < 4
                    && let [(id, _)] = group
                {
                    examples.push(id.cast_signed().to_string());
                }
            }
            continue;
        }
        if selection {
            selected.extend(rows);
            selected.sort_unstable();
        } else {
            let id = match group {
                [(id, _)] => Value::Int(id.cast_signed()),
                _ => Value::Null,
            };
            let geometry = Geometry::Line(parts);
            let shape = if supplied {
                said.missing += empty_vertices;
                taken.shape(geometry, TOOL)?
            } else {
                Shape::flat(geometry)
            };
            out.try_push_next_shape(Some(shape), vec![id, Value::Float(length / net.unit_m), Value::Int(rows.len() as i64)])
                .map_err(|e| crate::heights::no_memory(TOOL, &e))?;
        }
    }
    if excluded > 0 {
        net.notes.push(format!("{TOOL}: {excluded} trace(s) reached only lines excluded by includeBarriers=false"));
    }
    if empty > 0 && !separate {
        net.notes.push(format!("{TOOL}: {empty} trace(s) reached no lines"));
    } else if empty > 0 {
        if empty > examples.len() {
            examples.push("…".into());
        }
        let ids = examples.join(", ");
        net.losses.push(rustgis_data::loss::LossMessage {
            code: rustgis_data::loss::LossCode::DroppedFeature,
            text: format!("{TOOL}: {empty} start(s) of '{start_name}' reached no lines and produced no feature (IDs: {ids})"),
        });
    }
    if cycles > 0 {
        net.notes.push(format!("{TOOL}: detected {cycles} cycle back edge(s) across traces"));
    }
    net.losses.extend(crate::heights::Between { missing: 0, ..said }.loss(TOOL));
    let missing = (said.missing > 0).then(|| format!("{} point(s) lack a height or measure because an endpoint has none", said.missing));
    let details = missing.into_iter().chain(crate::heights::repeats_text(sources.lost())).collect::<Vec<_>>();
    if !details.is_empty() {
        net.losses.push(rustgis_data::loss::LossMessage {
            code: rustgis_data::loss::LossCode::DroppedZm,
            text: format!("{TOOL}: {}", details.join(", and ")),
        });
    }
    let output = if selection { Output::Selection { layer: net.ds.name.clone(), rows: selected } } else { Output::Layer(out) };
    net.notes.insert(0, format!("{TOOL}: traced from {} point(s)", starts.len()));
    Ok(ToolResult { findings: None, output, messages: net.notes, losses: net.losses })
}
