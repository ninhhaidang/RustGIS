//! Vector workflows: shortest routes over a line network, random points, field profiles,
//! attribute similarity and neighbourhood summaries.

pub mod reach;
pub mod transit;
pub mod walk;

use std::collections::{BinaryHeap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

use rustgis_data::{Dataset, Geometry, ValueRef};
use rustgis_geom::{Coord, EARTH_RADIUS_M, WGS84_MIN_RADIUS_M, haversine_m, wgs84_distance_m};

/// A shortest route: its path, length in metres, cost, and the line rows it uses.
#[derive(Clone, Debug, PartialEq)]
pub struct Route {
    pub path: Vec<Coord>,
    pub length_m: f64,
    pub cost: f64,
    pub rows: Vec<usize>,
    /// Segments omitted because an endpoint has non-finite coordinates or an invalid latitude.
    pub skipped_segments: usize,
    /// Lines closed because their cost times a segment's length is past the largest number.
    pub overflowing: usize,
    /// Places where the network joined lines that pass over each other ([`Joins::notes`]).
    pub crossings: usize,
    /// Lines with no number in the level field, taken as level 0.
    pub unlevelled: usize,
}

/// Where the lines of a network join.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Joins {
    /// At any vertex they share.
    #[default]
    Vertices,
    /// Only where both end. A line's own vertices still join each other.
    Ends,
    /// Where both end, whatever their levels, and at any other shared vertex only when this field
    /// gives both the same level: a bridge joins the road that carries on from it, not the one
    /// beneath it. A line that ends there and joins both, such as a ramp, joins them to each other.
    /// A line with no number there is at level 0.
    Levels(usize),
}

/// The choices of the `connect` parameter: [`Joins::Vertices`] and [`Joins::Ends`].
pub const CONNECT: &[&str] = &["Any vertex", "Line ends"];

impl Joins {
    /// The `connect` and `levelField` of `params`, either of them blank or null when not given, over
    /// the lines of `ds`.
    pub fn read(ds: &Dataset, params: &serde_json::Value) -> Result<Self, String> {
        let text = |key: &str| match params.get(key) {
            None | Some(serde_json::Value::Null) => Ok(""),
            Some(serde_json::Value::String(text)) => Ok(text.trim()),
            Some(other) => Err(rustgis_data::error::ErrorCode::InvalidParameter.message(format!("{key} must be text, not {other}"))),
        };
        let ends = match text("connect")? {
            "" => false,
            t => match CONNECT.iter().position(|c| c.eq_ignore_ascii_case(t)) {
                Some(at) => at == 1,
                None => return Err(format!("connect must be one of: {}", CONNECT.join(", "))),
            },
        };
        let level = match text("levelField")? {
            "" => None,
            name => Some(ds.field_index(name).ok_or_else(|| {
                rustgis_data::error::ErrorCode::FieldNotFound.message(format!("'{}' has no field named '{name}'", ds.name))
            })?),
        };
        match (ends, level) {
            (true, Some(_)) => Err("a level field has no use when lines connect only at their ends: give one or the other".into()),
            (true, None) => Ok(Self::Ends),
            (false, Some(field)) => Ok(Self::Levels(field)),
            (false, None) => Ok(Self::Vertices),
        }
    }

    /// What to say of a network of `ds` joined this way: the `crossings` that may be bridges, and
    /// the `unlevelled` lines.
    pub fn notes(self, ds: &Dataset, crossings: usize, unlevelled: usize) -> Vec<String> {
        let mut notes = Vec::new();
        if crossings > 0 {
            notes.push(format!(
                "lines of '{}' were joined at {crossings} place(s) where they pass through the same vertex and none ends, so a bridge may be joined to the road beneath it; set Level Field, or Connect At to Line ends, to keep them apart",
                ds.name
            ));
        }
        if let (Self::Levels(field), 1..) = (self, unlevelled) {
            let field = ds.fields.get(field).map_or("", |f| f.name.as_str());
            notes.push(format!("{unlevelled} line(s) of '{}' have no number in {field}, and were taken as level 0", ds.name));
        }
        notes
    }

    /// The level of row `r`, comparable for equality, and whether the field holds a number there.
    fn level(self, ds: &Dataset, r: usize) -> (u64, bool) {
        let Self::Levels(field) = self else { return (0, true) };
        match ds.value(r, field).as_f64() {
            // Adding zero makes -0 the same level as 0.
            Some(level) => ((level + 0.0).to_bits(), true),
            None => (0.0f64.to_bits(), false),
        }
    }
}

/// What travelling along a line costs, and in which directions it may be travelled, by its fields.
/// With none of them, its length, both ways.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Travel {
    /// A field that multiplies each line's length; zero or less closes the line.
    pub cost: Option<usize>,
    /// Counts minutes instead of metres.
    pub time: Option<Speed>,
    /// A field saying which way a line may be travelled ([`way_of`]).
    pub oneway: Option<usize>,
}

/// How fast lines are travelled, in kilometres an hour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Speed {
    /// A field with each line's speed; zero or less closes the line.
    pub field: Option<usize>,
    /// The speed of a line that gives none.
    pub usual: f64,
}

impl From<Option<usize>> for Travel {
    fn from(cost: Option<usize>) -> Self {
        Self { cost, ..Self::default() }
    }
}

/// The ways a line may be travelled: bit 0 in the direction it is drawn, bit 1 against it.
const BOTH: u8 = 3;

/// Which ways a one-way field's value opens a line, or `None` for a value that says nothing known:
/// a number above zero opens it as drawn, below zero against that, zero both ways; the words are
/// OpenStreetMap's (`yes`, `-1`, `no`) and the usual ones of road data (`FT`, `TF`, `B`, `N`).
pub(crate) fn way_of(v: rustgis_data::ValueRef<'_>) -> Option<u8> {
    if let Some(n) = v.as_f64() {
        return Some(if n > 0.0 {
            1
        } else if n < 0.0 {
            2
        } else {
            BOTH
        });
    }
    // Only null and text can mean "no value" or a word code; non-finite floats and other types
    // (such as dates) are not understood and return None so callers report them.
    let text = match v {
        rustgis_data::ValueRef::Null => "",
        rustgis_data::ValueRef::Text(t) => t,
        _ => return None,
    };
    Some(match text.trim().to_ascii_lowercase().as_str() {
        "" | "no" | "false" | "b" | "both" => BOTH,
        "yes" | "true" | "ft" | "f" => 1,
        "reverse" | "tf" | "t" => 2,
        "n" | "none" => 0,
        _ => return None,
    })
}

impl Travel {
    /// What each metre of row `r` costs, or `None` when the line is closed.
    fn weight(&self, ds: &Dataset, r: usize) -> Option<f64> {
        if self.ways(ds, r) == 0 {
            return None;
        }
        // A cost multiplies each edge's length; no value means 1, and zero or less closes the
        // line (impassable).
        let cost = match self.cost.map(|fi| ds.value(r, fi).as_f64()) {
            Some(Some(w)) if w.is_finite() && w > 0.0 => w,
            Some(Some(_)) => return None,
            _ => 1.0,
        };
        let Some(speed) = self.time else { return Some(cost) };
        let kmh = match speed.field.map(|fi| ds.value(r, fi).as_f64()) {
            Some(Some(v)) if v.is_finite() && v > 0.0 => v,
            Some(Some(_)) => return None,
            _ => speed.usual,
        };
        if !kmh.is_finite() || kmh <= 0.0 {
            return None;
        }
        // Minutes for a metre.
        Some(cost * 0.06 / kmh)
    }

    /// The ways row `r` may be travelled; both for a value that isn't understood.
    fn ways(&self, ds: &Dataset, r: usize) -> u8 {
        self.oneway.and_then(|fi| way_of(ds.value(r, fi))).unwrap_or(BOTH)
    }
}

#[derive(PartialEq)]
struct State(f64, usize);
impl Eq for State {}
impl PartialOrd for State {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for State {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        o.0.total_cmp(&self.0)
    }
}

/// Nodes join where line vertices coincide (to about a centimetre).
fn key(c: Coord) -> (i64, i64) {
    ((c.x * 1e7).round() as i64, (c.y * 1e7).round() as i64)
}

type Edge = (usize, f64, f64, usize); // (to, cost, length, row) — used by ExtraGraph overlay

/// One directed edge in the flat CSR adjacency array (16 bytes).
#[derive(Clone, Copy, Debug)]
struct AdjEdge {
    to: u32,
    seg: u32,
    cost: f64,
}

/// One undirected segment of the network (24 bytes); row id and weight live in `Network::lines`.
#[derive(Clone, Copy, Debug)]
struct Segment {
    a: u32,
    b: u32,
    line: u32,
    len: f64,
}

/// Vertex ids by key, with a fast hash seeded at random for each build.
type NodeIds = HashMap<(i64, i64), u32, foldhash::fast::RandomState>;

/// Vertex ids by key and level, for vertices that join only within their level or line.
type LevelIds = HashMap<(i64, i64, u64), u32, foldhash::fast::RandomState>;

/// A segment ready for the graph: its ends, its length, and whether each end is an end of its part.
type PreparedSeg = (Coord, Coord, f64, [bool; 2]);

/// Adds a segment of a line, at a level, to the graph being built ([`Network::build`]).
type PushSeg<'a> =
    dyn FnMut(PreparedSeg, (u32, u64), usize, usize, &mut Vec<Coord>, &mut Vec<u32>, &mut Vec<Segment>) -> Result<(), String> + 'a;

/// Which ends of window `i` of a part of `len` vertices are the part's own ends.
fn part_ends(i: usize, len: usize) -> [bool; 2] {
    [i == 0, i + 2 == len]
}

/// Gives vertices their nodes as [`Joins`] says, in the order the lines are read.
struct Joiner {
    joins: Joins,
    /// The nodes every line shares: all of them for [`Joins::Vertices`], else those of line ends.
    shared: NodeIds,
    /// The nodes of vertices that aren't ends, and of ends for the vertices of their own level
    /// (or line, for [`Joins::Ends`], when it holds only the line being read).
    apart: LevelIds,
    /// Nodes found to be one: a line's end, and vertices of its level read before it.
    same: Vec<(u32, u32)>,
    /// For [`Joins::Vertices`], the line passing through each node ([`Joiner::crossings`]).
    through: Vec<u32>,
    line: Option<u32>,
}

/// A node no line passes through yet.
const NO_LINE: u32 = u32::MAX;
/// A node several lines pass through.
const SEVERAL: u32 = u32::MAX - 1;
/// A node where a line ends.
const ENDED: u32 = u32::MAX - 2;

impl Joiner {
    fn new(joins: Joins) -> Self {
        Self { joins, shared: NodeIds::default(), apart: LevelIds::default(), same: Vec::new(), through: Vec::new(), line: None }
    }

    /// The node of vertex `c` of `line`, at `level`, `end` when a part of the line ends there.
    fn node(&mut self, c: Coord, line: u32, level: u64, end: bool, nodes: &mut Vec<Coord>) -> u32 {
        let add = || {
            let id = nodes.len() as u32;
            nodes.push(c);
            id
        };
        let k = key(c);
        if self.joins == Joins::Vertices {
            return *self.shared.entry(k).or_insert_with(add);
        }
        if self.joins == Joins::Ends && self.line != Some(line) {
            // Clearing a map costs its size, which one long line can make large.
            if self.apart.capacity() > 1024 {
                self.apart = LevelIds::default();
            } else {
                self.apart.clear();
            }
            self.line = Some(line);
        }
        let k_apart = (k.0, k.1, level);
        if !end {
            return *self.apart.entry(k_apart).or_insert_with(add);
        }
        let id = *self.shared.entry(k).or_insert_with(add);
        let other = *self.apart.entry(k_apart).or_insert(id);
        if other != id {
            self.same.push((id, other));
            self.apart.insert(k_apart, id);
        }
        id
    }

    /// Notes that `line` passes through node `id`, or ends there.
    fn pass(&mut self, id: u32, line: u32, end: bool) {
        if self.joins != Joins::Vertices {
            return;
        }
        let at = id as usize;
        if at >= self.through.len() {
            self.through.resize(at + 1, NO_LINE);
        }
        if let Some(seen) = self.through.get_mut(at) {
            *seen = match *seen {
                _ if end => ENDED,
                ENDED => ENDED,
                NO_LINE => line,
                one if one == line => line,
                _ => SEVERAL,
            };
        }
    }

    /// Places where several lines pass through one vertex and none ends.
    fn crossings(&self) -> usize {
        self.through.iter().filter(|&&line| line == SEVERAL).count()
    }

    /// Points `segs` at one node for each set found to be the same, the first of them, and counts
    /// each node's segments again.
    fn merge(&self, segs: &mut [Segment], deg: &mut [u32], pace: &mut crate::control::Pace) -> Result<(), String> {
        if self.same.is_empty() {
            return Ok(());
        }
        let mut first: Vec<u32> = (0..deg.len() as u32).collect();
        let root = |first: &mut [u32], mut id: u32| {
            while let Some(&up) = first.get(id as usize)
                && up != id
            {
                // Halving the path keeps the next walks short.
                let above = first.get(up as usize).copied().unwrap_or(up);
                if let Some(slot) = first.get_mut(id as usize) {
                    *slot = above;
                }
                id = above;
            }
            id
        };
        for &(a, b) in &self.same {
            if pace.stop(4096) {
                return Err(crate::control::Cancelled.into());
            }
            let (a, b) = (root(&mut first, a), root(&mut first, b));
            if let Some(slot) = first.get_mut(a.max(b) as usize) {
                *slot = a.min(b);
            }
        }
        deg.fill(0);
        for seg in segs {
            if pace.stop(4096) {
                return Err(crate::control::Cancelled.into());
            }
            for end in [&mut seg.a, &mut seg.b] {
                *end = root(&mut first, *end);
                if let Some(d) = deg.get_mut(*end as usize) {
                    *d = d.saturating_add(1);
                }
            }
        }
        Ok(())
    }
}

/// The same geographic point can have distinct graph keys at the dateline or a pole.
pub(crate) fn collapsed(a: Coord, b: Coord) -> bool {
    a.y == b.y && (a.y.abs() == 90.0 || (a.x - b.x) % 360.0 == 0.0)
}

/// Static flat binary AABB tree over network segments, cached inside [`Network`] so snapping
/// queries only segments whose lon/lat boxes overlap the snap window (#2640).
struct SegIndex {
    /// Internal and leaf nodes; root is index 0 when non-empty.
    nodes: Vec<SegNode>,
    /// Segment indices grouped by leaf.
    order: Vec<u32>,
    /// Segments that cross ±180° or have endpoints outside ±180°; always checked alongside the tree.
    wrapped: Vec<u32>,
}

#[derive(Clone, Copy)]
struct SegNode {
    /// `[min_x, max_x, min_y, max_y]` rounded outward to `f32`.
    bbox: [f32; 4],
    /// Leaf (high bit of `right_or_count` clear): covers `order[first..first + right_or_count]`.
    /// Internal (high bit set): left child is `first`, right child is `right_or_count & !SEG_INTERNAL_BIT`.
    first: u32,
    right_or_count: u32,
}

const SEG_LEAF_MAX: usize = 16;
const SEG_INTERNAL_BIT: u32 = 1 << 31;

impl SegIndex {
    fn outward_down(v: f64) -> f32 {
        let f = v as f32;
        if f64::from(f) > v { f.next_down() } else { f }
    }

    fn outward_up(v: f64) -> f32 {
        let f = v as f32;
        if f64::from(f) < v { f.next_up() } else { f }
    }

    fn build(segs: &[Segment], nodes_coord: &[Coord]) -> Result<Self, String> {
        let mut items: Vec<(u32, [f32; 4])> = Vec::with_capacity(segs.len());
        let mut wrapped = Vec::new();
        let mut pace = crate::control::Pace::default();
        for (i, seg) in segs.iter().enumerate() {
            if pace.stop(4096) {
                return Err(crate::control::Cancelled.into());
            }
            let (Some(&a), Some(&b)) = (nodes_coord.get(seg.a as usize), nodes_coord.get(seg.b as usize)) else { continue };
            let si = i as u32;
            if (b.x - a.x).abs() > 180.0 || a.x.abs() > 180.0 || b.x.abs() > 180.0 {
                wrapped.push(si);
                continue;
            }
            let bbox = [
                Self::outward_down(a.x.min(b.x)),
                Self::outward_up(a.x.max(b.x)),
                Self::outward_down(a.y.min(b.y)),
                Self::outward_up(a.y.max(b.y)),
            ];
            items.push((si, bbox));
        }
        wrapped.shrink_to_fit();
        if items.is_empty() {
            return Ok(Self { nodes: Vec::new(), order: Vec::new(), wrapped });
        }
        let max_nodes = (items.len() / (SEG_LEAF_MAX / 2).max(1)).saturating_mul(2).saturating_add(4);
        let mut tree_nodes = Vec::with_capacity(max_nodes);
        // Iterative top-down build with median split on the widest axis (zero recursion).
        let mut order = Vec::with_capacity(items.len());
        struct Task {
            node_idx: usize,
            start: usize,
            end: usize,
        }
        tree_nodes.push(SegNode { bbox: [0.0; 4], first: 0, right_or_count: 0 });
        let mut stack = vec![Task { node_idx: 0, start: 0, end: items.len() }];
        while let Some(task) = stack.pop() {
            if pace.stop(256) {
                return Err(crate::control::Cancelled.into());
            }
            let slice = items.get_mut(task.start..task.end).unwrap_or(&mut []);
            let mut bbox = [f32::INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::NEG_INFINITY];
            for &(_, b) in slice.iter() {
                if pace.stop(4096) {
                    return Err(crate::control::Cancelled.into());
                }
                bbox[0] = bbox[0].min(b[0]);
                bbox[1] = bbox[1].max(b[1]);
                bbox[2] = bbox[2].min(b[2]);
                bbox[3] = bbox[3].max(b[3]);
            }
            if slice.len() <= SEG_LEAF_MAX {
                let first = order.len() as u32;
                let count = slice.len() as u32;
                for &(si, _) in slice.iter() {
                    order.push(si);
                }
                if let Some(node) = tree_nodes.get_mut(task.node_idx) {
                    *node = SegNode { bbox, first, right_or_count: count };
                }
                continue;
            }
            let mid = slice.len() / 2;
            let split_x = (bbox[1] - bbox[0]) >= (bbox[3] - bbox[2]);
            if split_x {
                slice.select_nth_unstable_by(mid, |a, b| (a.1[0] + a.1[1]).total_cmp(&(b.1[0] + b.1[1])));
            } else {
                slice.select_nth_unstable_by(mid, |a, b| (a.1[2] + a.1[3]).total_cmp(&(b.1[2] + b.1[3])));
            }
            let left_idx = tree_nodes.len();
            tree_nodes.push(SegNode { bbox: [0.0; 4], first: 0, right_or_count: 0 });
            let right_idx = tree_nodes.len();
            tree_nodes.push(SegNode { bbox: [0.0; 4], first: 0, right_or_count: 0 });
            if let Some(node) = tree_nodes.get_mut(task.node_idx) {
                *node = SegNode { bbox, first: left_idx as u32, right_or_count: (right_idx as u32) | SEG_INTERNAL_BIT };
            }
            let split = task.start + mid;
            stack.push(Task { node_idx: right_idx, start: split, end: task.end });
            stack.push(Task { node_idx: left_idx, start: task.start, end: split });
        }
        tree_nodes.shrink_to_fit();
        order.shrink_to_fit();
        Ok(Self { nodes: tree_nodes, order, wrapped })
    }

    fn bytes(&self) -> usize {
        self.nodes
            .capacity()
            .saturating_mul(size_of::<SegNode>())
            .saturating_add(self.order.capacity().saturating_mul(size_of::<u32>()))
            .saturating_add(self.wrapped.capacity().saturating_mul(size_of::<u32>()))
    }

    /// Visits every segment whose lon/lat box intersects `[x0, x1, y0, y1]`, plus all antimeridian-
    /// wrapped segments.
    fn query(&self, window: [f64; 4], mut visit: impl FnMut(usize) -> Result<(), String>) -> Result<(), String> {
        let q = [Self::outward_down(window[0]), Self::outward_up(window[1]), Self::outward_down(window[2]), Self::outward_up(window[3])];
        if !self.nodes.is_empty() {
            let mut stack = Vec::with_capacity(64);
            stack.push(0usize);
            let mut visited = 0usize;
            while let Some(idx) = stack.pop() {
                let Some(node) = self.nodes.get(idx) else { continue };
                if node.bbox[1] < q[0] || node.bbox[0] > q[1] || node.bbox[3] < q[2] || node.bbox[2] > q[3] {
                    continue;
                }
                if node.right_or_count & SEG_INTERNAL_BIT != 0 {
                    stack.push((node.right_or_count & !SEG_INTERNAL_BIT) as usize);
                    stack.push(node.first as usize);
                } else {
                    let start = node.first as usize;
                    let end = start.saturating_add(node.right_or_count as usize);
                    if let Some(slice) = self.order.get(start..end) {
                        for &si in slice {
                            visited = visited.saturating_add(1);
                            if visited.is_multiple_of(4096) {
                                crate::control::check()?;
                            }
                            visit(si as usize)?;
                        }
                    }
                }
            }
        }
        for (i, &si) in self.wrapped.iter().enumerate() {
            if i.is_multiple_of(4096) {
                crate::control::check()?;
            }
            visit(si as usize)?;
        }
        Ok(())
    }
}

/// Computes connected component labels for every node in `adj_offsets`/`adj_edges` in O(V + E).
fn compute_components(node_count: usize, adj_offsets: &[u32], adj_edges: &[AdjEdge]) -> Result<Vec<u32>, String> {
    let mut comp = vec![u32::MAX; node_count];
    let mut queue = Vec::with_capacity(node_count);
    let mut next_id = 0u32;
    let mut pace = crate::control::Pace::default();
    for start in 0..node_count {
        if comp.get(start).copied().unwrap_or(0) != u32::MAX {
            continue;
        }
        let id = next_id;
        next_id = next_id.saturating_add(1);
        if let Some(slot) = comp.get_mut(start) {
            *slot = id;
        }
        queue.clear();
        queue.push(start);
        while let Some(u) = queue.pop() {
            if pace.stop(4096) {
                return Err(crate::control::Cancelled.into());
            }
            let (Some(&s), Some(&e)) = (adj_offsets.get(u), adj_offsets.get(u + 1)) else { continue };
            for edge in adj_edges.get(s as usize..e as usize).unwrap_or(&[]) {
                if pace.stop(4096) {
                    return Err(crate::control::Cancelled.into());
                }
                let v = edge.to as usize;
                if let Some(slot) = comp.get_mut(v)
                    && *slot == u32::MAX
                {
                    *slot = id;
                    queue.push(v);
                }
            }
        }
    }
    Ok(comp)
}

/// Immutable topology in compact CSR layout: snapped route ends belong only to each query's
/// working overlay.
struct Network {
    nodes: Vec<Coord>,
    /// CSR row offsets into `adj_edges`, length `nodes.len() + 1`.
    adj_offsets: Vec<u32>,
    /// Flat directed edges grouped by source node in source segment order.
    adj_edges: Vec<AdjEdge>,
    segs: Vec<Segment>,
    /// Original first vertex of segments with Z or M, in ascending segment order.
    source_vertices: Vec<(u32, u32)>,
    /// `(dataset_row, weight)` for each line that contributed at least one segment.
    lines: Vec<(usize, f64)>,
    /// The ways each of [`Network::lines`] may be travelled; empty when all may be both ways.
    ways: Vec<u8>,
    /// Connected component id for each node, used by OD Cost Matrix to skip unreachable
    /// destinations and stop searches early (#2640).
    components: Vec<u32>,
    /// Cached spatial index of segments for bounded point snapping (#2640).
    seg_index: SegIndex,
    /// True when the sum of every segment's cost is finite, which guarantees every simple path
    /// within a connected component has finite cost (used by OD Cost Matrix count early-stop).
    finite_total_cost: bool,
    skipped_segments: usize,
    /// Lines whose cost times a segment's length is past the largest number: closed, as a
    /// search would never take an edge of infinite cost.
    overflowing: usize,
    /// As [`Route::crossings`] and [`Route::unlevelled`].
    crossings: usize,
    unlevelled: usize,
}

const MAX_SEGMENTS: usize = 10_000_000;
const MAX_NODES: usize = 5_000_000;
const BUILD_CHUNK_ROWS: usize = 4096;
const BUILD_BATCH_ROWS: usize = 64;
const BUILD_PARALLEL_MIN_ROWS: usize = 256;
const PREPARED_SEG_FLUSH: usize = 1024;
const PREPARED_ROW_INIT_CAP: usize = 4096;

/// One row's validated, lon/lat-converted segments with WGS 84 geodesic lengths, built on a worker
/// thread and folded into the graph in exact source order.
struct PreparedRow {
    row: usize,
    weight: f64,
    skipped: usize,
    overflowed: bool,
    segs: Vec<PreparedSeg>,
    vertices: Vec<u32>,
}

/// Estimates how many segments `row` can contribute before coordinate conversion, checking Cancel
/// across multi-part geometries so planning stops promptly on hostile inputs.
fn row_segment_estimate(ds: &Dataset, row: usize, pace: &mut crate::control::Pace) -> Result<usize, String> {
    let Some(g) = ds.features.geometry(row) else { return Ok(0) };
    let Geometry::Line(parts) = &*g else { return Ok(0) };
    let mut total = 0usize;
    for part in parts {
        if pace.stop(4096) {
            return Err(crate::control::Cancelled.into());
        }
        total = total.saturating_add(part.len().saturating_sub(1));
    }
    Ok(total)
}

/// Maximum prepared segments held in flight for one parallel chunk, bounded by thread scratch.
fn chunk_segment_budget() -> usize {
    let seg_bytes = size_of::<PreparedSeg>().max(1);
    (rustgis_data::memory::thread_scratch() / 4 / seg_bytes).clamp(65_536, 262_144)
}

/// Converts and measures one batch of rows without touching shared graph state. Stops early once
/// the shared running segment count across the chunk passes `max_segments` so hostile polylines
/// cannot retain unbounded prepared memory before the fold cap runs.
fn prepare_batch(
    ds: &Dataset,
    to: &rustgis_data::raster::Reprojection,
    batch: &[usize],
    travel: Travel,
    shared_segs: &AtomicUsize,
    max_segments: usize,
) -> Result<Vec<PreparedRow>, String> {
    let mut out = Vec::with_capacity(batch.len());
    let mut pace = crate::control::Pace::default();
    let mut unflushed = 0usize;
    for &r in batch {
        crate::control::check()?;
        if shared_segs.load(Ordering::Relaxed) > max_segments {
            break;
        }
        let Some(g) = ds.features.geometry(r) else { continue };
        let line @ Geometry::Line(held) = &*g else { continue };
        let Some(weight) = travel.weight(ds, r) else { continue };
        let Some(line) = Dataset::converted_to_lonlat(to, line) else {
            let skipped = held.iter().map(|part| part.len().saturating_sub(1)).sum::<usize>();
            if skipped > 0 {
                out.push(PreparedRow { row: r, weight, skipped, overflowed: false, segs: Vec::new(), vertices: Vec::new() });
            }
            continue;
        };
        let Geometry::Line(parts) = &*line else { continue };
        if cost_overflows(parts, weight, &mut pace)? {
            out.push(PreparedRow { row: r, weight, skipped: 0, overflowed: true, segs: Vec::new(), vertices: Vec::new() });
            continue;
        }
        let approx: usize = parts.iter().map(|p| p.len().saturating_sub(1)).sum();
        let remaining = max_segments.saturating_sub(shared_segs.load(Ordering::Relaxed)).saturating_add(1);
        let mut segs = Vec::with_capacity(approx.min(remaining).min(PREPARED_ROW_INIT_CAP));
        let mut skipped = 0usize;
        let mut hit_cap = false;
        let mut vertices = Vec::new();
        let mut start = 0usize;
        let has_zm = ds.features.row(r).is_some_and(|f| f.has_zm());
        'parts: for part in parts {
            let at = start;
            start = start.saturating_add(part.len());
            for (i, w) in part.windows(2).enumerate() {
                if pace.stop(4096) {
                    return Err(crate::control::Cancelled.into());
                }
                let (Some(a), Some(b)) = (w.first(), w.get(1)) else { continue };
                if !a.is_finite() || !b.is_finite() || a.y.abs() > 90.0 || b.y.abs() > 90.0 {
                    skipped += 1;
                    continue;
                }
                let len = wgs84_distance_m(*a, *b);
                segs.push((*a, *b, len, part_ends(i, part.len())));
                if has_zm {
                    vertices.try_reserve(1).map_err(|e| crate::heights::no_memory("Network", &e))?;
                    vertices.push(u32::try_from(at + i).map_err(|_| "Network: too many vertices in a line with heights or measures")?);
                }
                unflushed += 1;
                if unflushed >= PREPARED_SEG_FLUSH {
                    let total = shared_segs.fetch_add(unflushed, Ordering::Relaxed).saturating_add(unflushed);
                    unflushed = 0;
                    if total > max_segments {
                        hit_cap = true;
                        break 'parts;
                    }
                }
            }
        }
        if unflushed > 0 {
            let total = shared_segs.fetch_add(unflushed, Ordering::Relaxed).saturating_add(unflushed);
            unflushed = 0;
            if total > max_segments {
                hit_cap = true;
            }
        }
        if !segs.is_empty() || skipped > 0 {
            out.push(PreparedRow { row: r, weight, skipped, overflowed: false, segs, vertices });
        }
        if hit_cap {
            break;
        }
    }
    Ok(out)
}

/// Whether a segment of a line in `parts` costs no finite number at `weight` a metre. Segments
/// left out for their coordinates don't count. It looks at Cancel as `build` does, every 4096
/// segments measured.
fn cost_overflows(parts: &[Vec<Coord>], weight: f64, pace: &mut crate::control::Pace) -> Result<bool, String> {
    // No segment is longer than half the Earth's circumference: a weight finite at that length
    // is finite on every segment, so the segments are measured only past it.
    if (weight * 2.1e7).is_finite() {
        return Ok(false);
    }
    for w in parts.iter().flat_map(|part| part.windows(2)) {
        if pace.stop(4096) {
            return Err(crate::control::Cancelled.into());
        }
        if let (Some(a), Some(b)) = (w.first(), w.get(1))
            && a.is_finite()
            && b.is_finite()
            && a.y.abs() <= 90.0
            && b.y.abs() <= 90.0
            && !(wgs84_distance_m(*a, *b) * weight).is_finite()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

impl Network {
    #[inline]
    fn adj_of(&self, u: usize) -> &[AdjEdge] {
        let (Some(&start), Some(&end)) = (self.adj_offsets.get(u), self.adj_offsets.get(u + 1)) else {
            return &[];
        };
        self.adj_edges.get(start as usize..end as usize).unwrap_or(&[])
    }

    /// The ways a segment may be travelled (bit 0 from its first end to its second, bit 1 back).
    fn ways_of(&self, seg: &Segment) -> u8 {
        self.ways.get(seg.line as usize).copied().unwrap_or(BOTH)
    }

    #[inline]
    fn line_info(&self, seg: &Segment) -> (usize, f64) {
        self.lines.get(seg.line as usize).copied().unwrap_or((0, 1.0))
    }

    /// Builds edges in source order, preserving shortest-path tie breaking and arithmetic. In
    /// longitude/latitude: a layer held in another system has each line given there as it is read
    /// (no copy of the layer); the segments of one with a place that has none there are left out,
    /// counted as segments with invalid coordinates.
    ///
    /// Above [`BUILD_PARALLEL_MIN_ROWS`], coordinate conversion and WGS 84 geodesic lengths run
    /// in bounded row chunks across `rustgis_data::threads` workers and fold in exact source order
    /// into a flat CSR adjacency array (bit-identical to single-threaded construction).
    fn build(ds: &Dataset, rows: &[usize], travel: impl Into<Travel>, joins: Joins) -> Result<Self, String> {
        let threads = crate::parallel::threads_for(rows.len(), BUILD_PARALLEL_MIN_ROWS);
        Self::build_on(ds, rows, travel, joins, threads)
    }

    fn build_on(ds: &Dataset, rows: &[usize], travel: impl Into<Travel>, joins: Joins, threads: usize) -> Result<Self, String> {
        Self::build_with_limits(ds, rows, travel, joins, threads, MAX_SEGMENTS, chunk_segment_budget())
    }

    fn build_with_limits(
        ds: &Dataset,
        rows: &[usize],
        travel: impl Into<Travel>,
        joins: Joins,
        threads: usize,
        max_segments: usize,
        chunk_seg_budget: usize,
    ) -> Result<Self, String> {
        let travel = travel.into();
        let to = ds.lonlat_conversion()?;
        let route_error = |reason, skipped, overflowing| route_error(ds, reason, skipped, overflowing);
        let mut skipped_segments = 0usize;
        let mut overflowing = 0usize;
        let mut unlevelled = 0usize;
        let mut joiner = Joiner::new(joins);
        let mut nodes: Vec<Coord> = Vec::new();
        let mut deg: Vec<u32> = Vec::new();
        let mut segs: Vec<Segment> = Vec::new();
        let mut source_vertices = Vec::new();
        let mut lines: Vec<(usize, f64)> = Vec::new();

        // The last vertex read, which is the next segment's first along a line.
        let mut prev_node: Option<((i64, i64), u32, u32)> = None;

        let mut push_seg = |(a, b, len, ends): PreparedSeg,
                            (line, level): (u32, u64),
                            skipped: usize,
                            over: usize,
                            nodes: &mut Vec<Coord>,
                            deg: &mut Vec<u32>,
                            segs: &mut Vec<Segment>|
         -> Result<(), String> {
            let ia = match prev_node {
                Some((pk, pline, id)) if !ends[0] && pline == line && pk == key(a) => id,
                _ => joiner.node(a, line, level, ends[0], nodes),
            };
            let ib = joiner.node(b, line, level, ends[1], nodes);
            prev_node = Some((key(b), line, ib));
            joiner.pass(ia, line, ends[0]);
            joiner.pass(ib, line, ends[1]);
            deg.resize(nodes.len(), 0);
            for end in [ia, ib] {
                if let Some(d) = deg.get_mut(end as usize) {
                    *d = d.saturating_add(1);
                }
            }
            segs.push(Segment { a: ia, b: ib, line, len });
            if segs.len() > max_segments || nodes.len() > MAX_NODES {
                return Err(route_error("the network is too large".into(), skipped, over));
            }
            Ok(())
        };

        let keep_source = |entries: &mut Vec<(u32, u32)>, segment: usize, vertex: u32| -> Result<(), String> {
            entries.try_reserve(1).map_err(|e| crate::heights::no_memory("Network", &e))?;
            let segment = u32::try_from(segment).map_err(|_| "Network: too many segments")?;
            entries.push((segment, vertex));
            Ok(())
        };

        let mut pace = crate::control::Pace::default();
        let fold_row_serial = |r: usize,
                               push: &mut PushSeg<'_>,
                               skipped_segments: &mut usize,
                               overflowing: &mut usize,
                               unlevelled: &mut usize,
                               nodes: &mut Vec<Coord>,
                               deg: &mut Vec<u32>,
                               segs: &mut Vec<Segment>,
                               lines: &mut Vec<(usize, f64)>,
                               source_vertices: &mut Vec<(u32, u32)>,
                               pace: &mut crate::control::Pace|
         -> Result<(), String> {
            let Some(g) = ds.features.geometry(r) else { return Ok(()) };
            let line @ Geometry::Line(held) = &*g else { return Ok(()) };
            let Some(weight) = travel.weight(ds, r) else { return Ok(()) };
            let Some(line) = Dataset::converted_to_lonlat(&to, line) else {
                *skipped_segments += held.iter().map(|part| part.len().saturating_sub(1)).sum::<usize>();
                return Ok(());
            };
            let Geometry::Line(parts) = &*line else { return Ok(()) };
            if cost_overflows(parts, weight, pace)? {
                *overflowing += 1;
                return Ok(());
            }
            let (level, levelled) = joins.level(ds, r);
            let mut line_idx: Option<u32> = None;
            let has_zm = ds.features.row(r).is_some_and(|f| f.has_zm());
            let mut start = 0usize;
            for part in parts {
                let at = start;
                start = start.saturating_add(part.len());
                for (i, w) in part.windows(2).enumerate() {
                    if pace.stop(4096) {
                        return Err(crate::control::Cancelled.into());
                    }
                    let (Some(a), Some(b)) = (w.first(), w.get(1)) else { continue };
                    // Non-finite coordinates cast to ordinary integer keys (NaN becomes zero).
                    // Keep unroutable segments out before they can corrupt a valid shared node.
                    if !a.is_finite() || !b.is_finite() || a.y.abs() > 90.0 || b.y.abs() > 90.0 {
                        *skipped_segments += 1;
                        continue;
                    }
                    let idx = match line_idx {
                        Some(idx) => idx,
                        None => {
                            let idx = u32::try_from(lines.len())
                                .map_err(|_| route_error("the network is too large".into(), *skipped_segments, *overflowing))?;
                            lines.push((r, weight));
                            line_idx = Some(idx);
                            *unlevelled += usize::from(!levelled);
                            idx
                        }
                    };
                    let len = wgs84_distance_m(*a, *b);
                    let seg = (*a, *b, len, part_ends(i, part.len()));
                    let segment = segs.len();
                    push(seg, (idx, level), *skipped_segments, *overflowing, nodes, deg, segs)?;
                    if has_zm && segment < segs.len() {
                        let vertex = u32::try_from(at + i).map_err(|_| "Network: too many vertices in a line with heights or measures")?;
                        keep_source(source_vertices, segment, vertex)?;
                    }
                }
            }
            Ok(())
        };

        // Reserve the final quarter of build progress for CSR construction so progress never hits
        // 100% before interning and CSR edge layout finish.
        let (csr_base, csr_steps) = if threads <= 1 {
            let csr_steps = (rows.len() / 4).max(1);
            crate::control::begin(rows.len().saturating_add(csr_steps));
            for (i, &r) in rows.iter().enumerate() {
                crate::control::check()?;
                crate::control::reached(i);
                fold_row_serial(
                    r,
                    &mut push_seg,
                    &mut skipped_segments,
                    &mut overflowing,
                    &mut unlevelled,
                    &mut nodes,
                    &mut deg,
                    &mut segs,
                    &mut lines,
                    &mut source_vertices,
                    &mut pace,
                )?;
            }
            crate::control::reached(rows.len());
            (rows.len(), csr_steps)
        } else {
            // Parallel chunked build: each chunk is bounded by both row count and estimated
            // segment bytes (within thread scratch), converts and measures on worker threads, and
            // folds in exact source order. Any single row larger than the chunk budget folds
            // directly without buffering prepared segments.
            let budget = chunk_seg_budget.max(1);
            let mut chunks: Vec<(usize, usize, bool)> = Vec::new();
            let mut total_batches = 0usize;
            let mut pos = 0usize;
            while pos < rows.len() {
                if pace.stop(4096) {
                    return Err(crate::control::Cancelled.into());
                }
                let first_segs = match rows.get(pos) {
                    Some(&r) => row_segment_estimate(ds, r, &mut pace)?,
                    None => 0,
                };
                if first_segs > budget {
                    chunks.push((pos, pos + 1, false));
                    total_batches += 1;
                    pos += 1;
                    continue;
                }
                let start = pos;
                let mut est = first_segs;
                pos += 1;
                while pos < rows.len() && pos - start < BUILD_CHUNK_ROWS {
                    if pace.stop(4096) {
                        return Err(crate::control::Cancelled.into());
                    }
                    let next_segs = match rows.get(pos) {
                        Some(&r) => row_segment_estimate(ds, r, &mut pace)?,
                        None => 0,
                    };
                    if est.saturating_add(next_segs) > budget {
                        break;
                    }
                    est = est.saturating_add(next_segs);
                    pos += 1;
                }
                let batches = (pos - start).div_ceil(BUILD_BATCH_ROWS);
                chunks.push((start, pos, true));
                total_batches += batches;
            }
            let fold_total = total_batches.saturating_mul(2);
            let csr_steps = (total_batches / 4).max(1);
            crate::control::begin(fold_total.saturating_add(csr_steps));
            for (start, end, parallel) in chunks {
                crate::control::check()?;
                let Some(chunk) = rows.get(start..end) else { continue };
                if !parallel {
                    if let Some(&r) = chunk.first() {
                        fold_row_serial(
                            r,
                            &mut push_seg,
                            &mut skipped_segments,
                            &mut overflowing,
                            &mut unlevelled,
                            &mut nodes,
                            &mut deg,
                            &mut segs,
                            &mut lines,
                            &mut source_vertices,
                            &mut pace,
                        )?;
                    }
                    crate::control::advance(2);
                    continue;
                }
                let batches: Vec<&[usize]> = chunk.chunks(BUILD_BATCH_ROWS).collect();
                let shared_segs = AtomicUsize::new(segs.len());
                let workers = threads.min(batches.len());
                let prepared = crate::parallel::try_map_each_on(
                    &batches,
                    workers,
                    || (),
                    |_, _, batch| prepare_batch(ds, &to, batch, travel, &shared_segs, max_segments),
                )?;
                for batch_rows in prepared {
                    for pr in batch_rows {
                        skipped_segments += pr.skipped;
                        if pr.overflowed {
                            overflowing += 1;
                            continue;
                        }
                        if pr.segs.is_empty() {
                            continue;
                        }
                        let idx = u32::try_from(lines.len())
                            .map_err(|_| route_error("the network is too large".into(), skipped_segments, overflowing))?;
                        lines.push((pr.row, pr.weight));
                        let (level, levelled) = joins.level(ds, pr.row);
                        unlevelled += usize::from(!levelled);
                        for (i, seg) in pr.segs.into_iter().enumerate() {
                            if pace.stop(4096) {
                                return Err(crate::control::Cancelled.into());
                            }
                            let segment = segs.len();
                            push_seg(seg, (idx, level), skipped_segments, overflowing, &mut nodes, &mut deg, &mut segs)?;
                            if let Some(&vertex) = pr.vertices.get(i).filter(|_| segment < segs.len()) {
                                keep_source(&mut source_vertices, segment, vertex)?;
                            }
                        }
                    }
                    crate::control::advance(1);
                }
            }
            (fold_total, csr_steps)
        };

        if segs.is_empty() && skipped_segments > 0 {
            return Err(route_error("no usable network remains".into(), skipped_segments, overflowing));
        }

        joiner.merge(&mut segs, &mut deg, &mut pace)?;
        let crossings = joiner.crossings();
        // Release the vertex hash map before allocating the flat CSR edge array to keep peak RAM low.
        drop(joiner);
        nodes.shrink_to_fit();
        segs.shrink_to_fit();
        lines.shrink_to_fit();

        let mut adj_offsets: Vec<u32> = Vec::with_capacity(nodes.len().saturating_add(1));
        let mut cursor: Vec<u32> = Vec::with_capacity(nodes.len());
        let mut total_edges: u32 = 0;
        for &d in &deg {
            adj_offsets.push(total_edges);
            cursor.push(total_edges);
            total_edges =
                total_edges.checked_add(d).ok_or_else(|| route_error("the network is too large".into(), skipped_segments, overflowing))?;
        }
        adj_offsets.push(total_edges);
        drop(deg);

        let mut ways: Vec<u8> = Vec::new();
        if travel.oneway.is_some() {
            for &(row, _) in &lines {
                if pace.stop(1) {
                    return Err(crate::control::Cancelled.into());
                }
                ways.push(travel.ways(ds, row));
            }
            if ways.iter().all(|w| *w == BOTH) {
                ways = Vec::new();
            }
        }
        let one_way = !ways.is_empty();
        // The wrong way along a line costs more than any number: a search never takes it.
        let way = |seg: &Segment, bit: u8, cost: f64| {
            if ways.get(seg.line as usize).is_none_or(|w| w & bit != 0) { cost } else { f64::INFINITY }
        };
        let mut adj_edges = vec![AdjEdge { to: 0, seg: 0, cost: 0.0 }; total_edges as usize];
        let seg_total = segs.len().max(1);
        let mut total_edge_cost = 0.0f64;
        let mut max_edge_cost = 0.0f64;
        for (si, seg) in segs.iter().enumerate() {
            if pace.stop(4096) {
                return Err(crate::control::Cancelled.into());
            }
            if si & 4095 == 0 {
                let csr_done = si.saturating_mul(csr_steps) / seg_total;
                crate::control::reached(csr_base.saturating_add(csr_done));
            }
            let si_u32 = si as u32;
            let weight = lines.get(seg.line as usize).map_or(1.0, |&(_, w)| w);
            let cost = seg.len * weight;
            total_edge_cost += cost;
            max_edge_cost = max_edge_cost.max(cost);
            if let Some(pos) = cursor.get_mut(seg.a as usize) {
                let idx = *pos as usize;
                *pos = pos.saturating_add(1);
                if let Some(slot) = adj_edges.get_mut(idx) {
                    *slot = AdjEdge { to: seg.b, seg: si_u32, cost: way(seg, 1, cost) };
                }
            }
            if let Some(pos) = cursor.get_mut(seg.b as usize) {
                let idx = *pos as usize;
                *pos = pos.saturating_add(1);
                if let Some(slot) = adj_edges.get_mut(idx) {
                    *slot = AdjEdge { to: seg.a, seg: si_u32, cost: way(seg, 2, cost) };
                }
            }
        }
        drop(cursor);
        // Budget the component traversal and spatial index buffers while the CSR remains allocated
        // so a very large network refuses cleanly instead of exhausting memory mid-build.
        let csr_bytes = nodes
            .capacity()
            .saturating_mul(size_of::<Coord>())
            .saturating_add(adj_offsets.capacity().saturating_mul(size_of::<u32>()))
            .saturating_add(adj_edges.capacity().saturating_mul(size_of::<AdjEdge>()))
            .saturating_add(segs.capacity().saturating_mul(size_of::<Segment>()))
            .saturating_add(source_vertices.capacity().saturating_mul(size_of::<(u32, u32)>()))
            .saturating_add(lines.capacity().saturating_mul(size_of::<(usize, f64)>()));
        let comp_retained = nodes.len().saturating_mul(size_of::<u32>());
        // `compute_components` pre-reserves `queue` to `nodes.len()`, so no growth slack occurs.
        let comp_peak = comp_retained.saturating_add(nodes.len().saturating_mul(size_of::<usize>()));
        // Median splits produce leaves of at least `SEG_LEAF_MAX / 2` items; reserve the exact
        // upper bound and budget 2x for worst-case Vec growth slack if unbalanced.
        let index_nodes_cap = (segs.len() / (SEG_LEAF_MAX / 2).max(1)).saturating_mul(2).saturating_add(4);
        let index_peak = segs
            .len()
            .saturating_mul(size_of::<(u32, [f32; 4])>())
            .saturating_add(index_nodes_cap.saturating_mul(2).saturating_mul(size_of::<SegNode>()))
            .saturating_add(segs.len().saturating_mul(size_of::<u32>()));
        let build_peak = csr_bytes.saturating_add(comp_peak.max(comp_retained.saturating_add(index_peak)));
        let budget = rustgis_data::memory::planned(256 << 20, usize::MAX, 1);
        if build_peak > budget {
            return Err(route_error(
                "the network exceeds the memory budget while building its routing index; filter or clip the network first".into(),
                skipped_segments,
                overflowing,
            ));
        }
        let components = compute_components(nodes.len(), &adj_offsets, &adj_edges)?;
        let seg_index = SegIndex::build(&segs, &nodes)?;
        crate::control::finish();
        Ok(Self {
            nodes,
            adj_offsets,
            adj_edges,
            segs,
            source_vertices,
            lines,
            ways,
            components,
            seg_index,
            // Require headroom well below `f64::MAX` after accounting for both placed-end pieces
            // so neither off-geodesic placement pieces nor path-order floating-point rounding can
            // overflow `f64::MAX` while OD early-stop assumes every same-component path is finite.
            // `components` are undirected, so with one-way edges a same-component destination may
            // be unreachable and never settle; disable that early-stop assumption when directed.
            finite_total_cost: !one_way
                && total_edge_cost.is_finite()
                && max_edge_cost.is_finite()
                && (total_edge_cost + 2.0 * max_edge_cost) < f64::MAX / 2.0,
            skipped_segments,
            overflowing,
            crossings,
            unlevelled,
        })
    }

    /// Heap storage retained by the cache.
    fn bytes(&self) -> usize {
        size_of::<Network>()
            .saturating_add(2 * size_of::<usize>())
            .saturating_add(self.nodes.capacity().saturating_mul(size_of::<Coord>()))
            .saturating_add(self.adj_offsets.capacity().saturating_mul(size_of::<u32>()))
            .saturating_add(self.adj_edges.capacity().saturating_mul(size_of::<AdjEdge>()))
            .saturating_add(self.segs.capacity().saturating_mul(size_of::<Segment>()))
            .saturating_add(self.source_vertices.capacity().saturating_mul(size_of::<(u32, u32)>()))
            .saturating_add(self.lines.capacity().saturating_mul(size_of::<(usize, f64)>()))
            .saturating_add(self.ways.capacity())
            .saturating_add(self.components.capacity().saturating_mul(size_of::<u32>()))
            .saturating_add(self.seg_index.bytes())
    }
}

/// The most bytes of layer graphs kept for reuse.
const GRAPH_CACHE_BYTES: usize = 256 << 20;

struct CachedNetwork {
    features: Weak<rustgis_data::Table>,
    /// The system the rows held their coordinates in, and the datum grids there were, when the
    /// graph was built: a relabel (Define Projection keeps the rows) or a grid downloaded since
    /// gives another graph from the same rows.
    held: (rustgis_data::raster::Crs, u64),
    rows: Vec<usize>,
    /// What travelling costs, and where the lines join.
    by: (Travel, Joins),
    graph: Arc<Network>,
}

static NETWORK: Mutex<Option<CachedNetwork>> = Mutex::new(None);

/// Clears the file-based network and drops the cached layer graph if its owning layer's table has already been dropped (e.g.
/// after a project closes or is replaced), without disturbing any graph whose layer is still live.
pub fn purge_dead_cache() {
    purge_dead_cache_in(&NETWORK);
    transit::cache::purge_cache();
}

fn purge_dead_cache_in(cache: &Mutex<Option<CachedNetwork>>) {
    let mut cached = cache.lock().unwrap_or_else(|e| e.into_inner());
    if cached.as_ref().is_some_and(|c| c.features.strong_count() == 0) {
        *cached = None;
    }
}

/// Reuses one bounded graph across calls and workers, without retaining the source features.
/// Mutable feature access invalidates the weak allocation identity, including in-place edits.
/// The graph is in longitude/latitude, each line given there as it is built when `ds` holds its
/// coordinates in another system ([`Network::build`]), and kept under `ds` as it holds them, so a
/// layer in a projected system isn't converted again while its graph is kept (#2032 C2e-5).
fn network_for(
    cache: &Mutex<Option<CachedNetwork>>,
    ds: &Dataset,
    rows: &[usize],
    by: (impl Into<Travel>, Joins),
) -> Result<Arc<Network>, String> {
    let by = (by.0.into(), by.1);
    network_keyed(cache, ds, rows, by, || Network::build(ds, rows, by.0, by.1))
}

/// [`network_for`] kept under `ds`'s rows as it holds them (its system, and the datum grids
/// there are), the rows the graph stands for, and built by `build` only when the one kept isn't
/// theirs.
fn network_keyed(
    cache: &Mutex<Option<CachedNetwork>>,
    ds: &Dataset,
    rows: &[usize],
    by: (impl Into<Travel>, Joins),
    build: impl FnOnce() -> Result<Network, String>,
) -> Result<Arc<Network>, String> {
    network_keyed_with_cap(cache, ds, rows, by, GRAPH_CACHE_BYTES, build)
}

fn network_keyed_with_cap(
    cache: &Mutex<Option<CachedNetwork>>,
    ds: &Dataset,
    rows: &[usize],
    by: (impl Into<Travel>, Joins),
    max_cache_bytes: usize,
    build: impl FnOnce() -> Result<Network, String>,
) -> Result<Arc<Network>, String> {
    let by = (by.0.into(), by.1);
    crate::control::check()?;
    let features = ds.features.allocation_key();
    let held = (ds.coord_crs(), rustgis_data::raster::crs::grid_generation());
    {
        let cached = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = cached.as_ref().filter(|c| c.features.ptr_eq(&features) && c.held == held && c.rows == rows && c.by == by) {
            return Ok(cached.graph.clone());
        }
    }
    // Build outside the lock: another run can check Cancel while this one builds its graph.
    let graph = Arc::new(build()?);
    let bytes = graph.bytes().saturating_add(rows.len().saturating_mul(size_of::<usize>()));
    crate::control::check()?;
    let mut cached = cache.lock().unwrap_or_else(|e| e.into_inner());
    *cached = (bytes <= max_cache_bytes).then(|| CachedNetwork { features, held, rows: rows.to_vec(), by, graph: graph.clone() });
    Ok(graph)
}

/// Preserve clean-network errors; failed partial routes must still disclose omissions: segments
/// with invalid coordinates and lines closed for a cost past the largest number.
fn route_error(ds: &Dataset, reason: String, skipped_segments: usize, overflowing: usize) -> String {
    let mut said = reason;
    if skipped_segments > 0 {
        said.push_str(&format!("; {skipped_segments} segments with invalid coordinates were omitted from '{}'", ds.name));
    }
    if overflowing > 0 {
        said.push_str(&format!(
            "; {overflowing} line(s) of '{}' cost so much that a segment's cost is past the largest number, and were closed",
            ds.name
        ));
    }
    said
}

/// The shortest route between two points over the lines of `rows`, joining where vertices
/// coincide. Each edge costs its length (on the WGS 84 ellipsoid) times the row's `cost_field`
/// value (1 when empty; lines costing zero or less are closed). Each
/// end snaps to the nearest point on a line (within `snap_m`), where the route starts or stops.
/// Repeated calls share one graph up to 256 MiB; edits, row order/visibility and cost field changes
/// rebuild it. Snapping and endpoint attachments remain specific to each call.
pub fn shortest_route(
    ds: &Dataset,
    rows: &[usize],
    from: Coord,
    to: Coord,
    cost_field: Option<usize>,
    snap_m: f64,
) -> Result<Route, String> {
    shortest_route_with(&NETWORK, ds, rows, from, to, cost_field, snap_m)
}

/// [`shortest_route`] over `held`, a layer held in another system than longitude/latitude. The
/// graph is built from `held`'s lines, each converted to longitude/latitude as it is read (no
/// converted copy of the layer is made), only when the one kept isn't for `held`'s rows as they
/// are, and is kept under them. Later routes over the same layer then reuse it. The lines join as
/// `joins` says.
pub fn shortest_route_held(
    held: &Dataset,
    rows: &[usize],
    from: Coord,
    to: Coord,
    travel: impl Into<Travel>,
    joins: Joins,
    snap_m: f64,
) -> Result<Route, String> {
    check_route_ends(from, to, snap_m)?;
    let graph = network_for(&NETWORK, held, rows, (travel, joins))?;
    route_on(&graph, held, from, to, snap_m)
}

/// Refuses a snap distance or route end a route can't be found from.
fn check_route_ends(from: Coord, to: Coord, snap_m: f64) -> Result<(), String> {
    if !snap_m.is_finite() {
        return Err("the snap distance must be finite".into());
    }
    if [from, to].iter().any(|c| !c.is_finite() || c.y.abs() > 90.0) {
        return Err("a route end has invalid coordinates".into());
    }
    Ok(())
}

/// Keeps endpoint validation, graph reuse and search on the same path for any cache owner.
fn shortest_route_with(
    cache: &Mutex<Option<CachedNetwork>>,
    ds: &Dataset,
    rows: &[usize],
    from: Coord,
    to: Coord,
    cost_field: Option<usize>,
    snap_m: f64,
) -> Result<Route, String> {
    check_route_ends(from, to, snap_m)?;
    let graph = network_for(cache, ds, rows, (cost_field, Joins::Vertices))?;
    route_on(&graph, ds, from, to, snap_m)
}

/// The closest point on any segment of `graph` to `p`: (segment, fraction along it, the point,
/// metres away). With `within`, uses the cached spatial index [`SegIndex`] to visit only segments
/// whose box comes within about that many metres of `p`, falling back to a full scan near the
/// poles or antimeridian; ties break deterministically by lowest segment index.
#[expect(
    clippy::disallowed_methods,
    reason = "a lower bound that skips candidates, scaled to the ellipsoid's smallest radius; the distance kept is the ellipsoid's"
)]
fn nearest_segment(
    graph: &Network,
    p: Coord,
    within: Option<f64>,
    skip_collapsed: bool,
) -> Result<Option<(usize, f64, Coord, f64)>, String> {
    crate::control::check()?;
    let segs = &graph.segs;
    let nodes = &graph.nodes;
    let window = within.and_then(|m| snap_window(p, m));
    let k = p.y.to_radians().cos().max(0.01);
    let mut best: Option<(usize, f64, Coord, f64)> = None;
    let mut consider = |seg_idx: usize| {
        let Some(seg) = segs.get(seg_idx) else { return };
        let (Some(&a), Some(&b)) = (nodes.get(seg.a as usize), nodes.get(seg.b as usize)) else { return };
        // Latitude never wraps around ±180°, so testing y first skips almost every segment
        // before computing longitude wrapping or rounding.
        if let Some([_, _, y0, y1]) = window
            && (a.y.max(b.y) < y0 || a.y.min(b.y) > y1)
        {
            return;
        }
        if skip_collapsed && collapsed(a, b) {
            return;
        }
        // A segment runs the short way, as it is measured: an end stored across ±180° from the
        // other is moved by a whole turn beside it. Unchanged within 180° of each other.
        let gap = b.x - a.x;
        let b = if gap.abs() > 180.0 { Coord::new(a.x + (gap + 180.0).rem_euclid(360.0) - 180.0, b.y) } else { b };
        // The whole turns between the point and the segment's middle: none within 180° of it,
        // so only a segment near the antimeridian (or stored past ±180°) sees the point moved
        // to its side, for the window test as for the projection.
        let mid_diff = 0.5 * (a.x + b.x) - p.x;
        let turn = if mid_diff.abs() < 180.0 { 0.0 } else { 360.0 * (mid_diff / 360.0).round() };
        if let Some([x0, x1, _, _]) = window
            && (a.x.max(b.x) - turn < x0 || a.x.min(b.x) - turn > x1)
        {
            return;
        }
        let px = p.x + turn;
        let (dx, dy) = ((b.x - a.x) * k, b.y - a.y);
        let len2 = dx * dx + dy * dy;
        let t = if len2 > 0.0 { (((px - a.x) * k * dx + (p.y - a.y) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
        let x = a.x + t * (b.x - a.x);
        // Written within −180° to 180°, as a line's vertices are; unchanged when it is.
        let x = if (-180.0..=180.0).contains(&x) { x } else { (x + 180.0).rem_euclid(360.0) - 180.0 };
        let q = Coord::new(x, a.y + t * (b.y - a.y));
        let sphere = haversine_m(q, p);
        // The minimum WGS 84 radius gives a lower bound, so a farther spherical
        // candidate cannot be discarded merely because the two metrics rank it differently.
        let lower = if (-90.0..=90.0).contains(&p.y) && (-90.0..=90.0).contains(&q.y) {
            sphere * WGS84_MIN_RADIUS_M / EARTH_RADIUS_M
        } else {
            0.0 // The inverse solver clamps latitudes; the spherical bound would not apply.
        };
        if best.as_ref().is_some_and(|cur| lower > cur.3) {
            return;
        }
        let distance = wgs84_distance_m(q, p);
        if distance.is_finite() && best.as_ref().is_none_or(|cur| distance < cur.3 || (distance == cur.3 && seg_idx < cur.0)) {
            best = Some((seg_idx, t, q, distance));
        }
    };
    if let Some(w) = window {
        graph.seg_index.query(w, |seg_idx| {
            consider(seg_idx);
            Ok(())
        })?;
    } else {
        for (chunk_idx, chunk) in segs.chunks(4096).enumerate() {
            if chunk_idx > 0 {
                crate::control::check()?;
            }
            let base = chunk_idx * 4096;
            for offset in 0..chunk.len() {
                consider(base + offset);
            }
        }
    }
    Ok(best)
}

/// The longitudes and latitudes `[west, east, south, north]` holding every place within `m`
/// metres of `p`, with room to spare: a degree of latitude is at least 110.5 km long, and a degree
/// of longitude at least that times the cosine of the latitude. None near a pole or ±180°, where a
/// box doesn't hold them; then every segment is measured.
fn snap_window(p: Coord, m: f64) -> Option<[f64; 4]> {
    let dlat = m / 110_000.0 * 1.5;
    let top = p.y.abs() + dlat;
    if !dlat.is_finite() || top.is_nan() || top >= 80.0 {
        return None;
    }
    let dlon = dlat / top.to_radians().cos();
    (p.x - dlon > -180.0 && p.x + dlon < 180.0).then_some([p.x - dlon, p.x + dlon, p.y - dlat, p.y + dlat])
}

/// Per-query endpoint attachments layered over the shared [`Network`] without cloning its node or
/// adjacency vectors: at most two virtual snapped nodes (`base_n`, `base_n + 1`) and at most ten
/// extra directed edges (four per interior snap, plus two for a direct same-segment link).
struct ExtraGraph {
    base_n: usize,
    nodes: [Coord; 2],
    node_len: usize,
    edges: [(usize, Edge); 10],
    edge_len: usize,
    /// Base nodes (`< base_n`) that have at least one outgoing edge in `edges`.
    base_sources: [usize; 6],
    base_source_len: usize,
}

impl ExtraGraph {
    fn new(base_n: usize) -> Self {
        Self {
            base_n,
            nodes: [Coord::new(0.0, 0.0); 2],
            node_len: 0,
            edges: [(0, (0, 0.0, 0.0, 0)); 10],
            edge_len: 0,
            base_sources: [0; 6],
            base_source_len: 0,
        }
    }

    fn total_nodes(&self) -> usize {
        self.base_n + self.node_len
    }

    fn push_node(&mut self, c: Coord) -> Option<usize> {
        let slot = self.nodes.get_mut(self.node_len)?;
        *slot = c;
        let id = self.base_n + self.node_len;
        self.node_len += 1;
        Some(id)
    }

    fn push_edge(&mut self, from: usize, edge: Edge) {
        if let Some(slot) = self.edges.get_mut(self.edge_len) {
            *slot = (from, edge);
            self.edge_len += 1;
        }
        if from < self.base_n
            && let Some(seen) = self.base_sources.get(..self.base_source_len)
            && !seen.contains(&from)
            && let Some(slot) = self.base_sources.get_mut(self.base_source_len)
        {
            *slot = from;
            self.base_source_len += 1;
        }
    }

    fn coord(&self, graph: &Network, id: usize) -> Option<Coord> {
        if id < self.base_n {
            graph.nodes.get(id).copied()
        } else {
            let idx = id - self.base_n;
            (idx < self.node_len).then(|| self.nodes.get(idx).copied()).flatten()
        }
    }

    fn has_edges(&self, u: usize) -> bool {
        u >= self.base_n || self.base_sources.get(..self.base_source_len).is_some_and(|s| s.contains(&u))
    }

    fn edges(&self) -> &[(usize, Edge)] {
        self.edges.get(..self.edge_len).unwrap_or(&[])
    }
}

/// Paged per-node search state (4,096 nodes per page), allocated on first touch so a short route
/// over a state-scale network does not allocate or zero tens of megabytes of unused nodes.
const PAGE_BITS: usize = 12;
const PAGE_SIZE: usize = 1 << PAGE_BITS;
const PAGE_MASK: usize = PAGE_SIZE - 1;
const NO_PARENT: u32 = u32::MAX;

struct PagedSearchState {
    dist: Vec<Option<Box<[f64; PAGE_SIZE]>>>,
    prev: Vec<Option<Box<[(u32, u32); PAGE_SIZE]>>>,
}

impl PagedSearchState {
    fn new(n: usize) -> Self {
        let pages = n.div_ceil(PAGE_SIZE);
        Self { dist: vec![None; pages], prev: vec![None; pages] }
    }

    #[inline]
    fn dist(&self, node: usize) -> f64 {
        self.dist
            .get(node >> PAGE_BITS)
            .and_then(Option::as_deref)
            .and_then(|page| page.get(node & PAGE_MASK))
            .copied()
            .unwrap_or(f64::INFINITY)
    }

    #[inline]
    fn set_dist(&mut self, node: usize, value: f64) {
        if let Some(slot) = self.dist.get_mut(node >> PAGE_BITS) {
            let page = slot.get_or_insert_with(|| Box::new([f64::INFINITY; PAGE_SIZE]));
            if let Some(cell) = page.get_mut(node & PAGE_MASK) {
                *cell = value;
            }
        }
    }

    #[inline]
    fn set_prev(&mut self, node: usize, parent: u32, edge_ref: u32) {
        if let Some(slot) = self.prev.get_mut(node >> PAGE_BITS) {
            let page = slot.get_or_insert_with(|| Box::new([(NO_PARENT, 0); PAGE_SIZE]));
            if let Some(cell) = page.get_mut(node & PAGE_MASK) {
                *cell = (parent, edge_ref);
            }
        }
    }

    #[inline]
    fn prev(&self, node: usize) -> Option<(u32, u32)> {
        self.prev
            .get(node >> PAGE_BITS)
            .and_then(Option::as_deref)
            .and_then(|page| page.get(node & PAGE_MASK))
            .copied()
            .filter(|&(parent, _)| parent != NO_PARENT)
    }
}

/// Searches the shared graph directly with a tiny overlay for snapped endpoints, so endpoint
/// attachments never leak across calls and the node and adjacency vectors are never cloned.
fn route_on(graph: &Network, ds: &Dataset, from: Coord, to: Coord, snap_m: f64) -> Result<Route, String> {
    crate::control::check()?;
    let segs = &graph.segs;
    let skipped_segments = graph.skipped_segments;
    let route_error = |reason, skipped| route_error(ds, reason, skipped, graph.overflowing);
    if segs.is_empty() {
        return Err(route_error("the layer has no lines".into(), skipped_segments));
    }
    let too_far =
        || route_error(format!("a route end is more than {} from the network", rustgis_geom::format_distance(snap_m)), skipped_segments);
    let mut extra = ExtraGraph::new(graph.nodes.len());
    // Each end becomes a node on its segment, joined to the segment's two ends.
    let mut attach = |p: Coord| -> Result<(usize, usize, f64), String> {
        let (si, t, q, d) = nearest_segment(graph, p, Some(snap_m), false)?.ok_or_else(too_far)?;
        if d > snap_m {
            return Err(too_far());
        }
        let seg = segs.get(si).ok_or_else(|| route_error("the layer has no lines".into(), skipped_segments))?;
        let (row, weight) = graph.line_info(seg);
        let (a, b) = (seg.a as usize, seg.b as usize);
        if t <= 0.0 {
            return Ok((a, si, t));
        }
        if t >= 1.0 {
            return Ok((b, si, t));
        }
        let n = extra.push_node(q).ok_or_else(|| route_error("the layer has no lines".into(), skipped_segments))?;
        let ways = graph.ways_of(seg);
        for (end, out, back) in [(a, 2, 1), (b, 1, 2)] {
            let len = wgs84_distance_m(q, graph.nodes.get(end).copied().unwrap_or(q));
            if ways & out != 0 {
                extra.push_edge(n, (end, len * weight, len, row));
            }
            if ways & back != 0 {
                extra.push_edge(end, (n, len * weight, len, row));
            }
        }
        Ok((n, si, t))
    };
    let (s, s_seg, s_t) = attach(from)?;
    let (t, t_seg, t_t) = attach(to)?;
    // Both ends on one segment: they're joined directly along it.
    if s_seg == t_seg && s != t && (0.0..=1.0).contains(&s_t) && (0.0..=1.0).contains(&t_t) {
        let (Some(seg), Some(a), Some(b)) = (segs.get(s_seg), extra.coord(graph, s), extra.coord(graph, t)) else {
            return Err(route_error("the layer has no lines".into(), skipped_segments));
        };
        let (row, weight) = graph.line_info(seg);
        let len = wgs84_distance_m(a, b);
        let ways = graph.ways_of(seg);
        if t_t == s_t || ways & (if t_t > s_t { 1 } else { 2 }) != 0 {
            extra.push_edge(s, (t, len * weight, len, row));
        }
        if t_t == s_t || ways & (if t_t > s_t { 2 } else { 1 }) != 0 {
            extra.push_edge(t, (s, len * weight, len, row));
        }
    }
    let n = extra.total_nodes();
    let base_segs = segs.len() as u32;
    let mut state = PagedSearchState::new(n);
    // The same heap, pushed in the same order, as before the graph was flattened: equal-cost
    // routes break their ties exactly as they did.
    let mut heap = BinaryHeap::new();
    let mut summed_past = false;
    state.set_dist(s, 0.0);
    heap.push(State(0.0, s));
    crate::control::begin(n);
    crate::control::check()?;
    let mut visited = 0usize;
    let mut pace = crate::control::Pace::default();
    while let Some(State(d, u)) = heap.pop() {
        visited += 1;
        if visited & 1023 == 0 {
            crate::control::check()?;
            crate::control::reached(visited);
        }
        if u == t {
            break;
        }
        if d > state.dist(u) {
            continue;
        }
        let mut relax = |v: usize, c: f64, edge_ref: u32| -> Result<(), String> {
            if pace.stop(4096) {
                return Err(crate::control::Cancelled.into());
            }
            let nd = d + c;
            // Each edge's cost is finite, but a path's sum of them can pass the largest number:
            // never taken, and said if the route then has none.
            summed_past |= c.is_finite() && !nd.is_finite();
            if nd < state.dist(v) {
                state.set_dist(v, nd);
                state.set_prev(v, u as u32, edge_ref);
                heap.push(State(nd, v));
            }
            Ok(())
        };
        for edge in graph.adj_of(u) {
            relax(edge.to as usize, edge.cost, edge.seg)?;
        }
        if extra.has_edges(u) {
            for (ei, &(src, (v, c, _, _))) in extra.edges().iter().enumerate() {
                if src == u {
                    relax(v, c, base_segs.saturating_add(ei as u32))?;
                }
            }
        }
    }
    let cost = state.dist(t);
    if !cost.is_finite() {
        // A sum past the largest number seen anywhere in the search may or may not be on the
        // way to the target: both are said.
        let why = if summed_past {
            "the two points aren't joined by a route whose costs stay within the largest number: the costs along the network add up past it, or they aren't connected (give the lines smaller costs)"
        } else {
            "the two points aren't connected by the network"
        };
        return Err(route_error(why.into(), skipped_segments));
    }
    let mut path = Vec::new();
    let mut length = 0.0;
    let mut used = Vec::new();
    let mut at = t;
    path.push(extra.coord(graph, t).unwrap_or(to));
    let mut step_pace = crate::control::Pace::default();
    while let Some((p_u32, edge_ref)) = state.prev(at) {
        if step_pace.stop(4096) {
            return Err(crate::control::Cancelled.into());
        }
        let p = p_u32 as usize;
        let (len, row) = if edge_ref < base_segs {
            if let Some(seg) = segs.get(edge_ref as usize) { (seg.len, graph.line_info(seg).0) } else { (0.0, 0) }
        } else if let Some(&(_, (_, _, len, row))) = extra.edges().get((edge_ref - base_segs) as usize) {
            (len, row)
        } else {
            (0.0, 0)
        };
        path.push(extra.coord(graph, p).unwrap_or(from));
        length += len;
        if used.last() != Some(&row) {
            used.push(row);
        }
        at = p;
    }
    path.reverse();
    used.reverse();
    used.dedup();
    crate::control::finish();
    Ok(Route {
        path,
        length_m: length,
        cost,
        rows: used,
        skipped_segments,
        overflowing: graph.overflowing,
        crossings: graph.crossings,
        unlevelled: graph.unlevelled,
    })
}

// ---------------------------------------------------------------------------------------------
// Searches from several places at once, for service areas and cost matrices (#2344)

/// A line network for searches from many places: the route's graph, shared through the same
/// cache, so a route, a service area and a cost matrix over unchanged lines build it once.
pub(crate) struct Graph(Arc<Network>);

/// A point moved onto the network: onto segment `seg`, at `at`, `to_a` and `to_b` metres along
/// the segment from its two ends.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Placed {
    pub(crate) seg: usize,
    pub(crate) fraction: f64,
    pub(crate) at: Coord,
    pub(crate) to_a: f64,
    to_b: f64,
}

/// One segment of the network: its two ends (nodes), their places, the weight its length is
/// multiplied by, and the row of the line it belongs to.
pub(crate) struct SegmentInfo {
    pub(crate) a: usize,
    pub(crate) b: usize,
    pub(crate) from: Coord,
    pub(crate) to: Coord,
    pub(crate) weight: f64,
    pub(crate) row: usize,
    /// Whether it may be travelled from `a` to `b`, and back.
    pub(crate) ahead: bool,
    pub(crate) back: bool,
}

impl Graph {
    /// The network over `rows` of `ds` (in that order), each line's length multiplied by its
    /// `cost_field` value as for [`shortest_route`], joined as `joins` says. Reused while the
    /// lines don't change.
    pub(crate) fn of(ds: &Dataset, rows: &[usize], travel: impl Into<Travel>, joins: Joins) -> Result<Self, String> {
        network_for(&NETWORK, ds, rows, (travel, joins)).map(Self)
    }

    /// What to say of how the lines of `ds` were joined ([`Joins::notes`]).
    pub(crate) fn join_notes(&self, ds: &Dataset, joins: Joins) -> Vec<String> {
        joins.notes(ds, self.0.crossings, self.0.unlevelled)
    }

    pub(crate) fn nodes(&self) -> usize {
        self.0.nodes.len()
    }

    pub(crate) fn segments(&self) -> usize {
        self.0.segs.len()
    }

    /// Connected component id of `node`, used to skip searches for unreachable destinations.
    pub(crate) fn component(&self, node: usize) -> u32 {
        self.0.components.get(node).copied().unwrap_or(u32::MAX)
    }

    /// Heap bytes retained by the underlying graph.
    pub(crate) fn bytes(&self) -> usize {
        self.0.bytes()
    }

    /// Segments left out of the network for invalid coordinates.
    pub(crate) fn skipped_segments(&self) -> usize {
        self.0.skipped_segments
    }

    /// Lines left out of the network as their cost times a segment's length is past the largest
    /// number.
    pub(crate) fn overflowing(&self) -> usize {
        self.0.overflowing
    }

    /// True when the sum of every segment's cost is finite, so every simple path within a
    /// connected component is guaranteed to have finite cost.
    pub(crate) fn paths_always_finite(&self) -> bool {
        self.0.finite_total_cost
    }

    /// Segment `i`, in the order the lines and their vertices were read; None past the last.
    pub(crate) fn segment(&self, i: usize) -> Option<SegmentInfo> {
        let seg = self.0.segs.get(i)?;
        let (a, b) = (seg.a as usize, seg.b as usize);
        let (row, weight) = self.0.line_info(seg);
        let ways = self.0.ways_of(seg);
        let (ahead, back) = (ways & 1 != 0, ways & 2 != 0);
        Some(SegmentInfo { a, b, from: *self.0.nodes.get(a)?, to: *self.0.nodes.get(b)?, weight, row, ahead, back })
    }

    pub(crate) fn source_vertices(&self, segment: usize) -> Option<[usize; 2]> {
        let segment = u32::try_from(segment).ok()?;
        let entries = &self.0.source_vertices;
        let entry = entries.binary_search_by_key(&segment, |&(id, _)| id).ok()?;
        let first = usize::try_from(entries.get(entry)?.1).ok()?;
        Some([first, first.checked_add(1)?])
    }

    /// `p` moved onto the nearest segment, or None when none is within `snap_m` metres (or there
    /// are no segments). Measured as a route's ends are.
    pub(crate) fn place(&self, p: Coord, snap_m: f64, skip_collapsed: bool) -> Result<Option<Placed>, String> {
        if !p.is_finite() || p.y.abs() > 90.0 {
            return Ok(None);
        }
        let Some((seg, fraction, at, moved_m)) = nearest_segment(&self.0, p, Some(snap_m), skip_collapsed)? else {
            return Ok(None);
        };
        if moved_m > snap_m {
            return Ok(None);
        }
        let Some(s) = self.segment(seg) else { return Ok(None) };
        Ok(Some(Placed { seg, fraction, at, to_a: wgs84_distance_m(at, s.from), to_b: wgs84_distance_m(at, s.to) }))
    }

    /// Where a search from `p` starts: both ends of its segment, at the cost and length of the
    /// way along it, labelled `source`. None for a place not on this graph, so it reaches nothing.
    pub(crate) fn starts(&self, p: &Placed, source: usize) -> Vec<Start> {
        let Some(seg) = self.0.segs.get(p.seg) else { return Vec::new() };
        let (_, w) = self.0.line_info(seg);
        let ways = self.0.ways_of(seg);
        let to = [(2, seg.a, p.to_a), (1, seg.b, p.to_b)];
        to.into_iter()
            .filter(|&(bit, _, length)| length == 0.0 || ways & bit != 0)
            .map(|(_, node, length)| Start { node: node as usize, cost: length * w, length, source })
            .collect()
    }

    /// The cheapest way to `to` found by `search`, as (cost, length): through either end of its
    /// segment, or straight along it from `from` when both lie on the same segment. Infinite when
    /// the search didn't reach it.
    pub(crate) fn reach(&self, search: &Search, from: &Placed, to: &Placed) -> (f64, f64) {
        let Some(seg) = self.0.segs.get(to.seg) else { return (f64::INFINITY, f64::INFINITY) };
        let (_, w) = self.0.line_info(seg);
        let (a, b) = (seg.a as usize, seg.b as usize);
        let mut best = (f64::INFINITY, f64::INFINITY);
        let ways = self.0.ways_of(seg);
        for (bit, node, along) in [(1, a, to.to_a), (2, b, to.to_b)] {
            if along > 0.0 && ways & bit == 0 {
                continue;
            }
            let cost = search.cost(node) + along * w;
            if cost < best.0 {
                best = (cost, search.length(node) + along);
            }
        }
        if from.seg == to.seg && (to.fraction == from.fraction || ways & (if to.fraction > from.fraction { 1 } else { 2 }) != 0) {
            let along = wgs84_distance_m(from.at, to.at);
            if along * w <= best.0 {
                best = (along * w, along);
            }
        }
        best
    }
}

/// Where a search starts: a node, the cost and length of reaching it from the start's own place,
/// and the start's label (a facility's or an origin's number).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Start {
    pub(crate) node: usize,
    pub(crate) cost: f64,
    pub(crate) length: f64,
    pub(crate) source: usize,
}

/// A search's working state, made once per thread and reused: each search resets only the nodes
/// the last one reached, so many short searches over a large network don't each clear it all.
pub(crate) struct Search {
    cost: Vec<f64>,
    length: Vec<f64>,
    source: Vec<usize>,
    settled: Vec<bool>,
    touched: Vec<usize>,
    heap: BinaryHeap<State>,
}

impl Search {
    /// The most bytes a search over `graph` holds, for sharing memory between threads: its arrays
    /// by node, and its queue, which may take an entry for each way along each segment and for
    /// each start, kept between searches at up to twice that as it grows.
    pub(crate) fn bytes(graph: &Graph) -> usize {
        let per_node = graph.nodes().saturating_mul(3 * size_of::<f64>() + 1 + 2 * size_of::<usize>());
        let queue = graph.segments().saturating_mul(2).saturating_add(2).saturating_mul(2 * size_of::<State>());
        per_node.saturating_add(queue)
    }

    pub(crate) fn new(graph: &Graph) -> Self {
        let n = graph.nodes();
        Self {
            cost: vec![f64::INFINITY; n],
            length: vec![f64::INFINITY; n],
            source: vec![usize::MAX; n],
            settled: vec![false; n],
            touched: Vec::new(),
            heap: BinaryHeap::new(),
        }
    }

    /// The least cost of reaching `node` in the last search: exact for every node it settled. When
    /// `settled` ended the search early, the others keep tentative costs; otherwise they are above
    /// `limit` (or infinite).
    pub(crate) fn cost(&self, node: usize) -> f64 {
        self.cost.get(node).copied().unwrap_or(f64::INFINITY)
    }

    /// The length of the way to `node` that [`Search::cost`] costs.
    pub(crate) fn length(&self, node: usize) -> f64 {
        self.length.get(node).copied().unwrap_or(f64::INFINITY)
    }

    /// The nodes the last search gave a cost: every node it settled, and some beyond `limit`.
    pub(crate) fn reached(&self) -> impl Iterator<Item = usize> + '_ {
        self.touched.iter().copied()
    }

    /// The start `node` is reached from most cheaply: of equally cheap ones, the first to reach it,
    /// which depends on the network, and for starts at one node on the order they were given.
    pub(crate) fn source(&self, node: usize) -> Option<usize> {
        self.source.get(node).copied().filter(|s| *s != usize::MAX)
    }

    /// Settles nodes in order of their cost from the nearest of `starts`, every node costing up to
    /// `limit`, and calls `settled` with each; the search ends early when it returns true. With
    /// `progress`, counts the nodes settled for the run's progress (a search on its own, not one
    /// of many made on several threads, which count theirs).
    pub(crate) fn run(
        &mut self,
        graph: &Graph,
        starts: &[Start],
        limit: f64,
        progress: bool,
        mut settled: impl FnMut(usize, f64) -> bool,
    ) -> Result<(), String> {
        for &n in &self.touched {
            if let Some(c) = self.cost.get_mut(n) {
                *c = f64::INFINITY;
            }
            if let Some(l) = self.length.get_mut(n) {
                *l = f64::INFINITY;
            }
            if let Some(s) = self.source.get_mut(n) {
                *s = usize::MAX;
            }
            if let Some(s) = self.settled.get_mut(n) {
                *s = false;
            }
        }
        self.touched.clear();
        self.heap.clear();
        crate::control::check()?;
        for s in starts {
            self.improve(s.node, s.cost, s.length, s.source);
        }
        if progress {
            crate::control::begin(graph.0.nodes.len());
        }
        let mut visited = 0;
        let mut pace = crate::control::Pace::default();
        while let Some(State(d, u)) = self.heap.pop() {
            if pace.stop(1) {
                return Err(crate::control::Cancelled.into());
            }
            if d > self.cost(u) || self.settled.get(u).copied().unwrap_or(true) {
                continue;
            }
            if d > limit {
                break;
            }
            if let Some(s) = self.settled.get_mut(u) {
                *s = true;
            }
            visited += 1;
            if progress {
                crate::control::reached(visited);
            }
            if settled(u, d) {
                break;
            }
            let (length, source) = (self.length(u), self.source.get(u).copied().unwrap_or(usize::MAX));
            for edge in graph.0.adj_of(u) {
                let len = graph.0.segs.get(edge.seg as usize).map_or(0.0, |s| s.len);
                self.improve(edge.to as usize, d + edge.cost, length + len, source);
            }
        }
        if progress {
            crate::control::finish();
        }
        Ok(())
    }

    /// Records a cheaper way to `node`, if this is one.
    fn improve(&mut self, node: usize, cost: f64, length: f64, source: usize) {
        let Some(old) = self.cost.get_mut(node) else { return };
        if cost.is_nan() || cost >= *old {
            return;
        }
        if old.is_infinite() {
            self.touched.push(node);
        }
        *old = cost;
        if let Some(l) = self.length.get_mut(node) {
            *l = length;
        }
        if let Some(s) = self.source.get_mut(node) {
            *s = source;
        }
        self.heap.push(State(cost, node));
    }
}

/// Most random points made in one call, and point-in-polygon tries spent making them.
pub const MAX_POINTS: usize = 1_000_000;
const MAX_TRIES: usize = 50_000_000;

/// Whether `e` is a finite, positive-area bounding box that [`random_points`] can sample inside.
pub fn usable_polygon_extent(e: rustgis_geom::Extent) -> bool {
    !e.is_empty()
        && e.min_x.is_finite()
        && e.max_x.is_finite()
        && e.min_y.is_finite()
        && e.max_y.is_finite()
        && e.width().is_finite()
        && e.height().is_finite()
        && e.width() > 0.0
        && e.height() > 0.0
}

/// Points spread at random (but reproducibly, from `seed`) inside polygons: `per` in each, up to
/// [`MAX_POINTS`] in all; thin polygons may get fewer (tries are bounded too).
pub fn random_points(ds: &Dataset, rows: &[usize], per: usize, seed: u64) -> Vec<(usize, Coord)> {
    crate::control::begin(rows.len());
    spread(ds, rows, per, seed, crate::control::reached)
}

/// [`random_points`], saying each row it comes to by `reached` alone.
fn spread(ds: &Dataset, rows: &[usize], per: usize, seed: u64, reached: impl Fn(usize)) -> Vec<(usize, Coord)> {
    let mut budget = MAX_TRIES;
    let mut state = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407) | 1;
    let mut rnd = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 11) as f64 / (1u64 << 53) as f64
    };
    let mut out = Vec::new();
    'rows: for (i, r) in rows.iter().enumerate() {
        if crate::control::cancelled() {
            break;
        }
        reached(i);
        let Some(shape) = ds.features.geometry(*r) else { continue };
        let Geometry::Polygon(polys) = &*shape else { continue };
        let e = ds.features.row(*r).map(rustgis_data::RowRef::extent).unwrap_or_default();
        if !usable_polygon_extent(e) {
            continue;
        }
        let mut placed = 0;
        let mut tries = 0usize;
        while placed < per && tries < per.saturating_mul(200) && budget > 0 && out.len() < MAX_POINTS {
            tries += 1;
            if tries & 1023 == 0 && crate::control::cancelled() {
                break 'rows;
            }
            budget -= 1;
            let c = Coord::new(e.min_x + rnd() * e.width(), e.min_y + rnd() * e.height());
            if polys.iter().any(|rings| rustgis_data::geometry::polygon_contains(rings, c)) {
                out.push((*r, c));
                placed += 1;
            }
        }
    }
    out
}

/// The points below which [`random_points_each`] uses one thread: about a millisecond of them in
/// polygons of a few corners.
const MIN_SPREAD: usize = 20_000;

/// [`random_points`] in each polygon by itself: for every `(row, points)` of `wanted` that many,
/// from the row's own seed and with its own tries, in the order of `wanted`. The polygons don't
/// depend on each other, so many points are made on several threads, the same as on one. `None`
/// when they come to more than `most`: the threads stop there, so little is made past it. Each
/// polygon counts toward the run's progress, whose step the caller begins.
pub fn random_points_each(
    ds: &Dataset,
    wanted: &[(usize, usize)],
    most: usize,
    seed: u64,
) -> Result<Option<Vec<Vec<(usize, Coord)>>>, crate::control::Cancelled> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let asked = wanted.iter().fold(0usize, |sum, (_, n)| sum.saturating_add(*n));
    let threads = if asked < MIN_SPREAD { 1 } else { crate::parallel::threads_for_each(wanted.len(), 2, 0) };
    let total = AtomicUsize::new(0);
    // An error of `None` is too many points.
    let made: Result<_, Option<crate::control::Cancelled>> = crate::parallel::try_map_each_on(
        wanted,
        threads,
        || (),
        |(), _, &(r, n)| {
            let made = spread(ds, &[r], n, seed.wrapping_add(r as u64), |_| ());
            if total.fetch_add(made.len(), Ordering::Relaxed) + made.len() > most { Err(None) } else { Ok(made) }
        },
    );
    // A cancel stops `spread` with the points made so far, the last polygon's too.
    crate::control::check()?;
    match made {
        Ok(made) => Ok(Some(made)),
        Err(None) => Ok(None),
        Err(Some(cancelled)) => Err(cancelled),
    }
}

/// A summary of one field: (name, type, count, nulls, distinct, min, max, mean, top values).
#[derive(Clone, Debug, PartialEq)]
pub struct FieldProfile {
    pub name: String,
    pub ty: String,
    pub count: usize,
    pub nulls: usize,
    /// In a numeric field, the values `min`, `max` and `mean` leave out: NaN, infinity or text that
    /// isn't a number. Blank text is empty, as null is. 0 in other fields, which have none of them.
    pub left_out: usize,
    /// Distinct values, counted until 100,000 are seen (`truncated` says counting stopped there,
    /// so `distinct` and `top` cover only the rows before).
    pub distinct: usize,
    pub truncated: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub mean: Option<f64>,
    pub top: Vec<(String, usize)>,
}

/// Profiles every field of a dataset, or `Err` when the run was cancelled. A profile's `left_out`
/// counts the values its `min`, `max` and `mean` leave out.
pub fn profile_fields(ds: &Dataset) -> Result<Vec<FieldProfile>, crate::control::Cancelled> {
    use crate::control;
    const CHUNK: usize = 1024;
    let rows = ds.features.len();
    control::begin(rows.saturating_mul(ds.fields.len()));
    ds.fields
        .iter()
        .enumerate()
        .map(|(fi, f)| {
            let numeric = f.ty.is_numeric();
            let mut counts: HashMap<String, usize> = HashMap::new();
            let (mut nulls, mut left_out, mut sum, mut n_num) = (0usize, 0usize, 0.0, 0usize);
            let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
            let mut truncated = false;
            for r in 0..rows {
                if r % CHUNK == 0 {
                    control::check()?;
                    control::advance((rows - r).min(CHUNK));
                }
                let v = ds.value(r, fi);
                if v.is_null() {
                    nulls += 1;
                    continue;
                }
                if numeric {
                    match v.as_f64() {
                        Some(x) => {
                            sum += x;
                            n_num += 1;
                            min = min.min(x);
                            max = max.max(x);
                        }
                        // Blank text is empty, as null is: the rule of the engine's
                        // `table_stats::is_empty_text`, which its exploration counts by.
                        None if matches!(v, ValueRef::Text(t) if t.trim().is_empty()) => {}
                        None => left_out += 1,
                    }
                }
                // Past the cap, counting stops (no text is made for the remaining rows).
                if truncated {
                    continue;
                }
                if counts.len() >= 100_000 {
                    truncated = true;
                    continue;
                }
                *counts.entry(v.to_string()).or_insert(0) += 1;
            }
            let mut top: Vec<(String, usize)> = counts.iter().map(|(k, v)| (k.clone(), *v)).collect();
            top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            top.truncate(5);
            Ok(FieldProfile {
                name: f.name.clone(),
                ty: f.ty.label().to_string(),
                count: rows,
                nulls,
                left_out,
                distinct: counts.len(),
                truncated,
                min: (n_num > 0).then_some(min),
                max: (n_num > 0).then_some(max),
                mean: (n_num > 0).then_some(sum / n_num as f64),
                top,
            })
        })
        .collect()
}

/// Ranked rows and the count of other resident rows lacking a finite value in at least one
/// compared field. Per-field standardization still uses every finite value in that field.
#[derive(Debug)]
pub struct Similarity {
    pub matches: Vec<(usize, f64)>,
    pub skipped: usize,
}

/// Rows ranked by how close their numeric attributes are to a row's (z-scored Euclidean
/// distance over `fields`), nearest first, excluding the row itself. Counts progress and checks
/// Cancel between rows and within wide vectors. Only the `n` nearest so far are kept (a heap of
/// `n` entries however many rows the layer has; `data.similar` takes `n` up to 1,000); sorting
/// those at the end is one indivisible step, checked immediately before and after. Equal-distance rows keep their original
/// order. Non-finite standardization statistics are refused before ranking any candidates.
pub fn similar(ds: &Dataset, row: usize, fields: &[usize], n: usize) -> Result<Similarity, String> {
    use crate::control;
    control::begin(ds.features.len().saturating_mul(fields.len().saturating_mul(3).saturating_add(1)));
    let mut stats = Vec::with_capacity(fields.len());
    for fi in fields {
        let mut vals = Vec::new();
        for r in 0..ds.features.len() {
            control::check()?;
            control::advance(1);
            if let Some(v) = ds.value(r, *fi).as_f64().filter(|v| v.is_finite()) {
                vals.push(v);
            }
        }
        // Result's sum delegates to the same f64 reduction as the original iterator sum;
        // cancellation changes neither its order nor its identity value.
        let m = vals
            .iter()
            .map(|v| {
                control::check()?;
                control::advance(1);
                Ok(*v)
            })
            .sum::<Result<f64, control::Cancelled>>()?
            / vals.len().max(1) as f64;
        let sd = (vals
            .iter()
            .map(|v| {
                control::check()?;
                control::advance(1);
                Ok((v - m).powi(2))
            })
            .sum::<Result<f64, control::Cancelled>>()?
            / vals.len().max(1) as f64)
            .sqrt();
        if !m.is_finite() || !sd.is_finite() {
            return Err("a compared field's values are too large to standardize (its mean or spread overflows)".into());
        }
        stats.push((m, if sd > 0.0 { sd } else { 1.0 }));
    }
    let mut vector_pace = control::Pace::default();
    let mut vec_of = |r: usize| -> Result<Option<Vec<f64>>, control::Cancelled> {
        fields
            .iter()
            .zip(&stats)
            .map(|(fi, (m, sd))| {
                if vector_pace.stop(1) {
                    return Err(control::Cancelled);
                }
                Ok(ds.value(r, *fi).as_f64().filter(|v| v.is_finite()).map(|v| (v - m) / sd))
            })
            .collect()
    };
    let Some(target) = vec_of(row)? else {
        return Err("the reference row needs a finite numeric value in every compared field".into());
    };
    let mut distance_pace = control::Pace::default();
    // The `n` nearest so far, the farthest of them on top: by distance (`total_cmp`), then row.
    let mut nearest = std::collections::BinaryHeap::<Ranked>::with_capacity(n.min(ds.features.len()).saturating_add(1));
    let mut skipped = 0;
    for r in 0..ds.features.len() {
        control::check()?;
        control::advance(1);
        if r != row {
            let Some(v) = vec_of(r)? else {
                skipped += 1;
                continue;
            };
            let distance = v
                .iter()
                .zip(&target)
                .map(|(a, b)| {
                    if distance_pace.stop(1) {
                        return Err(control::Cancelled);
                    }
                    Ok((a - b).powi(2))
                })
                .sum::<Result<f64, control::Cancelled>>()?
                .sqrt();
            let ranked = Ranked { distance, row: r };
            if nearest.len() < n {
                nearest.push(ranked);
            } else if let Some(mut top) = nearest.peek_mut()
                && ranked < *top
            {
                *top = ranked;
            }
        }
    }
    control::check()?;
    let out: Vec<(usize, f64)> = nearest.into_sorted_vec().into_iter().map(|r| (r.row, r.distance)).collect();
    control::check()?;
    control::finish();
    Ok(Similarity { matches: out, skipped })
}

/// A candidate of [`similar`], ordered by distance (`total_cmp`), then by row, as a stable sort by
/// distance of rows taken in order leaves them.
#[derive(Clone, Copy, Debug)]
struct Ranked {
    distance: f64,
    row: usize,
}

impl Ord for Ranked {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.distance.total_cmp(&other.distance).then(self.row.cmp(&other.row))
    }
}

impl PartialOrd for Ranked {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Ranked {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == std::cmp::Ordering::Equal
    }
}

impl Eq for Ranked {}

fn radius_scale(at: Coord) -> f64 {
    1.0 / at.y.to_radians().cos().max(0.01)
}

fn radius_coord_supported(point: Coord) -> bool {
    point.is_finite() && (-180.0..=180.0).contains(&point.x) && (-rustgis_geom::MAX_LAT..=rustgis_geom::MAX_LAT).contains(&point.y)
}

/// Local Mercator distance in metres, using the same centre-latitude correction as [`within`].
///
/// This is not a geodesic distance and does not include `within`'s legacy geographic
/// bounding-box prefilter. Inputs must be canonical lon/lat within the Mercator domain. ([`within`]
/// measures a shape reaching beyond 85.05° on the ground instead.)
pub fn radius_distance_m(at: Coord, point: Coord) -> Option<f64> {
    if !radius_coord_supported(at) || !radius_coord_supported(point) {
        return None;
    }
    let center = rustgis_geom::lonlat_to_merc(at);
    let point = rustgis_geom::lonlat_to_merc(point);
    let dx = point.x - center.x;
    let dy = point.y - center.y;
    let distance = (dx.powi(2) + dy.powi(2)).sqrt() / radius_scale(at);
    distance.is_finite().then_some(distance)
}

/// A point on the local distance-threshold outline, at an angle counterclockwise from east.
///
/// Radii must be positive and at most 5,000 km. Points outside the canonical Mercator
/// domain are unsupported rather than wrapped or clamped. The outline is approximate:
/// [`within`] additionally preserves its historical geographic bounding-box prefilter, and it
/// measures a shape reaching beyond 85.05° on the ground, which may then count outside the outline.
pub fn radius_boundary_point(at: Coord, radius_m: f64, angle_rad: f64) -> Option<Coord> {
    if !radius_coord_supported(at) || !radius_m.is_finite() || radius_m <= 0.0 || radius_m > 5_000_000.0 || !angle_rad.is_finite() {
        return None;
    }
    let center = rustgis_geom::lonlat_to_merc(at);
    let radius = radius_m * radius_scale(at);
    let (sin, cos) = angle_rad.sin_cos();
    let point = Coord::new(center.x + radius * cos, center.y + radius * sin);
    let point = rustgis_geom::merc_to_lonlat(point);
    radius_coord_supported(point).then_some(point)
}

/// Rows of `ds` whose geometry comes within `radius_m` of a point, with their distances. A shape
/// is measured in local Web Mercator about the point, as [`radius_distance_m`] is; where the point
/// lies beyond 85.05°, where Web Mercator stops, or the shape's box reaches beyond it, it's
/// measured on the ground instead (`polar_reach`) (#1033), to within its steps' sag (up to about
/// 125 m within 5,000 km; farther, more, but only ever nearer). Whether a shape is measured in Web
/// Mercator or on the ground doesn't depend on the radius, and a larger radius never loses a row,
/// to within that sag (though past the search's `REACH_STEPS_TOTAL` steps, which a larger radius
/// may spend sooner, a shape counts at its box's distance; [`within_counted`] says how many did).
/// A center that's no place (a latitude past ±90°, a coordinate missing or infinite), or a radius
/// missing or negative, reaches no row: callers check them first, to say why.
pub fn within(ds: &Dataset, rows: &[usize], at: Coord, radius_m: f64) -> Vec<(usize, f64)> {
    within_counted(ds, rows, at, radius_m).0
}

/// [`within`], and how many of its rows have a distance that's a bound rather than measured: a
/// point or edge as near as its box ([`least_distance_to_box`]), past the search's
/// `REACH_STEPS_TOTAL` steps or along an edge longer than [`REACH_STEPS_MAX`] steps, or a polygon
/// counted as holding the center (at 0) when its turns around the pole outrun the steps or are too
/// many to count. They may lie farther, even beyond the radius.
pub fn within_counted(ds: &Dataset, rows: &[usize], at: Coord, radius_m: f64) -> (Vec<(usize, f64)>, usize) {
    let report = within_report(ds, rows, at, radius_m);
    (report.rows, report.bounded)
}

/// Radius results and counts of approximations or invalid input, for callers to report.
#[derive(Default)]
pub struct WithinReport {
    pub rows: Vec<(usize, f64)>,
    pub bounded: usize,
    pub invalid_latitudes: usize,
    pub missing_coordinates: usize,
}

/// Searches like [`within_counted`], also counting shapes refused for invalid latitudes and
/// shapes measured without vertices whose coordinates are missing or infinite. Shapes are measured
/// in longitude/latitude, converted from the dataset's own coordinates ([`Dataset::coord_crs`]),
/// which they are already today; a place that doesn't convert counts as missing.
///
/// It looks at Cancel between shapes, not inside one (a single shape of millions of vertices is
/// measured without a check), and a cancelled search gives an empty report: a caller running under
/// a `Control` must check `rustgis_data::progress::check` after it, before it uses the report.
pub fn within_report(ds: &Dataset, rows: &[usize], at: Coord, radius_m: f64) -> WithinReport {
    use rustgis_geom::MAX_LAT;
    // A center that's no place (a latitude past ±90°, a coordinate missing) reaches nothing.
    if !(at.x.is_finite() && at.y.abs() <= 90.0 && radius_m >= 0.0) {
        return WithinReport::default();
    }
    // Nothing reached when its system can't be converted, which longitude/latitude never fails to
    // be (`Dataset::coord_crs`).
    // A search, its features kept as they are: not a missing grid's loss.
    let Ok(lonlat) = ds.lonlat_conversion().map(rustgis_data::raster::Reprojection::unnoted) else { return WithinReport::default() };
    let m = rustgis_geom::lonlat_to_merc(at);
    let k = radius_scale(at);
    let polar_point = at.y.abs() > MAX_LAT;
    // On the ground, its longitude within ±180° (to within a rounding, however far around it's
    // written), so every measure there sees the same place; Web Mercator takes it as written.
    let lon = at.x.rem_euclid(360.0);
    let center = Coord::new(if lon >= 180.0 { lon - 360.0 } else { lon }, at.y);
    let ground = rustgis_geom::Aeqd::new(center);
    // The steps along polar shapes' edges this search may take, shared by them all.
    let mut steps = Steps::new(REACH_STEPS_TOTAL);
    let mut bounded = 0;
    let (mut invalid_latitudes, mut missing_coordinates) = (0, 0);
    // Looks at Cancel before each shape, and counts them for the progress.
    let mut stopped = false;
    crate::control::begin(rows.len());
    let mut out: Vec<(usize, f64)> = rows
        .iter()
        .filter_map(|r| {
            if stopped || crate::control::check().is_err() {
                stopped = true;
                return None;
            }
            crate::control::advance(1);
            let own = ds.features.geometry(*r)?;
            let converted;
            let g: &Geometry = if lonlat.is_identity() {
                &own
            } else {
                converted = lonlat.geometry(&own);
                &converted
            };
            let (mut invalid, mut missing) = (false, false);
            g.for_each_coord(|c| {
                invalid |= c.y.is_finite() && c.y.abs() > 90.0;
                missing |= !c.is_finite();
            });
            if invalid {
                invalid_latitudes += 1;
                return None;
            }
            missing_coordinates += usize::from(missing);
            // Skip shapes whose box is farther than the radius before projecting them.
            let e = g.extent();
            if polar_point || e.min_y < -MAX_LAT || e.max_y > MAX_LAT {
                if least_distance_to_box(center, (e.min_x, e.max_x), (e.min_y, e.max_y)) > radius_m {
                    return None;
                }
                steps.bound = f64::INFINITY;
                let d = polar_reach(g, &e, center, &ground, radius_m, &mut steps);
                // A shape with nothing to measure is no distance away, however far the radius.
                let found = d <= radius_m && d.is_finite();
                // Its distance a bound: it may lie farther, even beyond the radius.
                bounded += usize::from(found && steps.bound <= d);
                return found.then_some((*r, d));
            }
            let dlat = radius_m / 111_320.0;
            let dlon = dlat * k;
            if at.x < e.min_x - dlon || at.x > e.max_x + dlon || at.y < e.min_y - dlat || at.y > e.max_y + dlat {
                return None;
            }
            // Keep missing vertices unmeasurable instead of projecting infinite latitudes onto
            // the Mercator edge. A broken ring cannot establish containment.
            let pg = g.map_coords(&|c| if c.is_finite() { rustgis_geom::lonlat_to_merc(c) } else { Coord::new(f64::NAN, f64::NAN) });
            let d = if !missing && pg.hit(m, 0.0) { 0.0 } else { pg_dist(&pg, m) / k };
            (d.is_finite() && d <= radius_m).then_some((*r, d))
        })
        .collect();
    if stopped {
        return WithinReport::default();
    }
    crate::control::finish();
    out.sort_by(|a, b| a.1.total_cmp(&b.1));
    WithinReport { rows: out, bounded, invalid_latitudes, missing_coordinates }
}

/// The steps a search ([`within`]) has left to take along its shapes; and, for the shape being
/// measured, the least distance it counted at a bound rather than measured: a point or edge as
/// near as its box, once the steps it needed weren't there or were more than one edge takes.
struct Steps {
    left: usize,
    bound: f64,
}

impl Steps {
    fn new(left: usize) -> Self {
        Self { left, bound: f64::INFINITY }
    }

    /// Notes a distance counted at a bound.
    fn bound(&mut self, d: f64) -> f64 {
        self.bound = self.bound.min(d);
        d
    }

    /// Takes `n` steps if that many are left.
    fn take(&mut self, n: usize) -> bool {
        let enough = n <= self.left;
        if enough {
            self.left -= n;
        }
        enough
    }
}

/// The longest step, in degrees of longitude or latitude, that [`polar_reach`] follows an edge by.
pub const REACH_STEP_DEG: f64 = 0.5;
/// The most steps it takes along one edge; one needing more (over 512° long, as only a hostile
/// edge is) counts as near as its box.
pub const REACH_STEPS_MAX: f64 = 1024.0;
/// The most steps one search ([`within`]) takes along all its shapes' edges, a point measured
/// counting as one; past them, a point or edge counts as near as its box
/// ([`least_distance_to_box`]), so a shape may be counted in that's farther than the radius, never
/// left out for want of steps.
pub const REACH_STEPS_TOTAL: usize = 250_000;
/// More than a degree of longitude or latitude is long anywhere on the ground (meters): a step's
/// length is at most this times the degrees it spans in each.
const DEGREE_M_MAX: f64 = 111_700.0;

/// The least distance on the ground (meters) from `p` to a point with longitude in `lon` (west,
/// then east) and latitude in `lat` (degrees; a longitude range 360° wide holds every longitude),
/// never more than the true one: the central angle (from its tangent, which rounds little at any
/// distance) on a sphere of WGS 84's least radius of curvature, less a centimeter. An edge
/// straight in the analysis plane stays within its ends' box, so this bounds it too.
fn least_distance_to_box(p: Coord, (lon0, lon1): (f64, f64), (lat0, lat1): (f64, f64)) -> f64 {
    if !(p.is_finite() && lon0.is_finite() && lon1.is_finite() && lat0.is_finite() && lat1.is_finite()) {
        return 0.0;
    }
    let (lat0, lat1) = (lat0.min(lat1).clamp(-90.0, 90.0), lat0.max(lat1).clamp(-90.0, 90.0));
    let phi = p.y.clamp(-90.0, 90.0);
    // How far `p`'s longitude is from the range, the short way around (none within it).
    let (width, past) = (lon1 - lon0, (p.x - lon0).rem_euclid(360.0));
    let dlon = if width >= 360.0 || past <= width { 0.0 } else { (past - width).min(360.0 - past) };
    let angle = if dlon <= 0.0 {
        // Along `p`'s own meridian, to the nearer latitude.
        (lat0 - phi).max(phi - lat1).max(0.0).to_radians()
    } else {
        // On the range's nearer edge meridian. Along it, from pole to pole, the distance from `p`
        // has one turn: while Δλ is under 90°, a least one at atan(tan φ / cos Δλ), so the nearest
        // in range is that latitude clamped; from 90° on, a greatest one, so the nearest in range
        // is one of its ends.
        let (s, c) = dlon.to_radians().sin_cos();
        let (sin, cos) = phi.to_radians().sin_cos();
        let angle_to = |q: f64| {
            let (q_sin, q_cos) = q.to_radians().sin_cos();
            (q_cos * s).hypot(cos * q_sin - sin * q_cos * c).atan2(sin * q_sin + cos * q_cos * c)
        };
        if c > 0.0 { angle_to((sin / cos / c).atan().to_degrees().clamp(lat0, lat1)) } else { angle_to(lat0).min(angle_to(lat1)) }
    };
    (angle * rustgis_geom::WGS84_MIN_RADIUS_M - 0.01).max(0.0)
}

/// How far `g` comes from `at` on the ground (meters), as [`within`] measures it near a pole: zero
/// when `at` (its longitude within ±180°, as [`within`] gives it, moved by whole turns into `g`'s
/// box `e`) lies in a polygon in the analysis plane, as the other tools see it; otherwise the
/// least distance to its points or edges, each edge followed as the plane draws it (straight in
/// the plane: in longitude and latitude beyond 85.05°) in steps of at most half a degree, in
/// `ground`, an azimuthal equidistant plane at `at`. Its vertices alone would draw a long edge as
/// a chord, or one along a parallel from −180° to 180° as a point. A point or edge whose box can't
/// come within `radius_m`, or nearer than one already measured, isn't measured; each point
/// measured and each step takes one of the search's `steps`, and once they run out, a point or
/// edge counts as near as its box ([`least_distance_to_box`]).
fn polar_reach(g: &Geometry, e: &rustgis_geom::Extent, at: Coord, ground: &rustgis_geom::Aeqd, radius_m: f64, steps: &mut Steps) -> f64 {
    use rustgis_geom::{lonlat_to_plane, plane_to_lonlat};
    let from = |c: Coord| {
        let p = ground.forward(c);
        (p, p.x.hypot(p.y))
    };
    if let Geometry::Polygon(_) = g {
        // Incomplete rings are measured only along their finite edges, without inferring
        // containment from a missing vertex or clamping an infinite latitude onto a pole.
        let mut finite = true;
        g.for_each_coord(|c| finite &= c.is_finite());
        // The center at its longitude moved by whole turns into the polygon's box: a polygon
        // written across ±180°, or from 0° to 360°, holds a center written a turn or more away; one
        // whose box holds none of them holds no center. Every turn the box spans is tried: the
        // first four (all an ordinary polygon has) freely, each further one taking as many steps as
        // the polygon has vertices. When, past the first four, the steps left can't pay for the
        // rest, or the turns are too many to count one by one (past 2⁵³), the polygon counts as
        // holding the center, a bound, at once, taking none (as an edge too long to step along
        // does), so one polygon written a billion degrees long doesn't spend the search's steps.
        if finite && e.min_y <= at.y && at.y <= e.max_y {
            let (first, last) = (((e.min_x - at.x) / 360.0).ceil(), ((e.max_x - at.x) / 360.0).floor());
            let mut plane = None;
            let mut tried = 0_u32;
            let mut turn = first;
            // The steps each turn past the first four takes.
            let mut cost = 1;
            while turn <= last {
                if tried == 4 {
                    let mut n = 0_usize;
                    g.for_each_coord(|_| n += 1);
                    cost = n.max(1);
                    // (Finite, or infinite for a box billions of turns wide: never missing.)
                    if (last - turn + 1.0) * cost as f64 > steps.left as f64 {
                        return steps.bound(0.0);
                    }
                }
                if tried >= 4 && !steps.take(cost) {
                    return steps.bound(0.0);
                }
                let c = Coord::new(at.x + 360.0 * turn, at.y);
                if plane.get_or_insert_with(|| g.map_coords(&lonlat_to_plane)).hit(lonlat_to_plane(c), 0.0) {
                    return 0.0;
                }
                tried = tried.saturating_add(1);
                let next = first + f64::from(tried);
                if next <= turn {
                    return steps.bound(0.0);
                }
                turn = next;
            }
        }
    }
    let mut best = f64::INFINITY;
    let mut point = |c: Coord, best: &mut f64| {
        let near = if c.is_finite() { least_distance_to_box(at, (c.x, c.x), (c.y, c.y)) } else { f64::INFINITY };
        if near <= radius_m && near < *best {
            *best = if steps.take(1) { best.min(from(c).1) } else { steps.bound(near) };
        }
    };
    // A line's part of one point, or a ring of one point (closed or not), has no edges: it's
    // measured as that point.
    match g {
        Geometry::Point(_) | Geometry::MultiPoint(_) => {
            g.for_each_coord(|c| point(c, &mut best));
            return best;
        }
        Geometry::Line(parts) => parts.iter().for_each(|p| {
            if let [c] = p.as_slice() {
                point(*c, &mut best);
            }
        }),
        Geometry::Polygon(polys) => polys.iter().flatten().for_each(|r| match r.as_slice() {
            [c] => point(*c, &mut best),
            [c, d] if c == d => point(*c, &mut best),
            _ => {}
        }),
    }
    let origin = Coord::new(0.0, 0.0);
    // The last vertex measured: the next edge starts there when they're joined.
    let mut joined: Option<(Coord, (Coord, f64))> = None;
    g.for_each_edge(|_, a, b| {
        // A coordinate missing can't be measured.
        if !(a.is_finite() && b.is_finite()) {
            return;
        }
        let near = least_distance_to_box(at, (a.x.min(b.x), a.x.max(b.x)), (a.y.min(b.y), a.y.max(b.y)));
        if near > radius_m || near >= best {
            return;
        }
        // Its start, measured already when the edge before ended there, or one more step.
        let measured = joined.filter(|(c, _)| *c == a).map(|(_, measured)| measured);
        // An edge of no length, or along a pole (as rings cut at ±180° are closed: both ends at the
        // North Pole, or both at the South), is one place on the ground, measured once, as a point
        // is.
        let tolerance = rustgis_geom::POLE_TOLERANCE;
        let along = a.y.min(b.y) >= 90.0 - tolerance || a.y.max(b.y) <= -90.0 + tolerance;
        if a == b || along {
            let start = measured.or_else(|| steps.take(1).then(|| from(a)));
            match start {
                Some(start) => {
                    best = best.min(start.1);
                    joined = Some((b, start));
                }
                None => best = best.min(steps.bound(near)),
            }
            return;
        }
        // Steps equal in the plane: at most half a degree of longitude, and of latitude where the
        // plane stretches latitude least along the edge (at its lowest latitude, or 85.05° beyond).
        let (pa, pb) = (lonlat_to_plane(a), lonlat_to_plane(b));
        let low = if a.y * b.y <= 0.0 { 0.0 } else { a.y.abs().min(b.y.abs()).min(rustgis_geom::MAX_LAT) };
        let dlat = ((pb.y - pa.y).abs() / rustgis_geom::MERCATOR_R * low.to_radians().cos()).to_degrees();
        let span = (b.x - a.x).abs().max(dlat) / REACH_STEP_DEG;
        let n = if span > 1.0 { span.ceil().min(REACH_STEPS_MAX) as usize } else { 1 };
        let cost = n + usize::from(measured.is_none());
        // An edge needing more steps than one edge takes (over 512° long), or more than are left,
        // counts as near as its box: longer steps' chords could pass farther than the edge does.
        if span > REACH_STEPS_MAX || !steps.take(cost) {
            best = best.min(steps.bound(near));
            return;
        }
        let start = measured.unwrap_or_else(|| from(a));
        let (mut last, (mut last_p, mut last_d)) = (a, start);
        for k in 1..=n {
            let t = k as f64 / n as f64;
            let q = if k == n { b } else { plane_to_lonlat(Coord::new(pa.x + (pb.x - pa.x) * t, pa.y + (pb.y - pa.y) * t)) };
            let (q_p, q_d) = from(q);
            // A step is no nearer than its nearer end less its length: near `at`'s antipode, where
            // the plane tears, its chord can pass close to `at` though the step is far.
            let chord = rustgis_data::geometry::seg_dist2(&[last_p, q_p], origin).sqrt();
            let length = ((q.x - last.x).abs() + (q.y - last.y).abs()) * DEGREE_M_MAX;
            best = best.min(chord.max(last_d.min(q_d) - length));
            (last, last_p, last_d) = (q, q_p, q_d);
        }
        joined = Some((b, (last_p, last_d)));
    });
    best
}

fn pg_dist(g: &Geometry, p: Coord) -> f64 {
    let d2 = match g {
        Geometry::Point(c) => (c.x - p.x).powi(2) + (c.y - p.y).powi(2),
        Geometry::MultiPoint(v) => v.iter().map(|c| (c.x - p.x).powi(2) + (c.y - p.y).powi(2)).fold(f64::INFINITY, f64::min),
        Geometry::Line(parts) => parts.iter().map(|l| rustgis_data::geometry::seg_dist2(l, p)).fold(f64::INFINITY, f64::min),
        Geometry::Polygon(polys) => polys.iter().flatten().map(|r| rustgis_data::geometry::seg_dist2(r, p)).fold(f64::INFINITY, f64::min),
    };
    d2.sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::{Field, FieldType, GeometryType, Value};

    #[test]
    fn polar_reach_spends_its_budget_then_bounds_edges_by_their_boxes() {
        // A line around 89.95°N five times, 5.58 km from a center at 89.9°N: with room for two
        // edges' 718 steps and the first's start (the second starts where the first ended), it
        // follows two and counts the third as near as its box, 5.53 km, which is never more than
        // the line really is.
        let c = Coord::new;
        let line = Geometry::Line(vec![(0..=5).map(|i| c(if i % 2 == 0 { -179.5 } else { 179.5 }, 89.95)).collect()]);
        let at = c(0.0, 89.9);
        let mut steps = Steps::new(2 * 718 + 1);
        let d = polar_reach(&line, &line.extent(), at, &rustgis_geom::Aeqd::new(at), 10_000.0, &mut steps);
        assert!(steps.left == 0 && steps.bound == d);
        assert!((5_520.0..5_540.0).contains(&d), "{d}");
        // With room enough, every edge is followed: the line where it is.
        let mut steps = Steps::new(10 * 718);
        let d = polar_reach(&line, &line.extent(), at, &rustgis_geom::Aeqd::new(at), 10_000.0, &mut steps);
        assert!((5_560.0..5_600.0).contains(&d) && steps.left > 0 && steps.bound.is_infinite(), "{d}");
        // A box bound is never more than the distance: the box of an edge along a parallel.
        let bound = least_distance_to_box(at, (-179.5, 179.5), (89.95, 89.95));
        assert!(bound <= d && bound > 5_500.0, "{bound}");
    }

    #[test]
    fn a_box_is_never_farther_than_its_nearest_point() {
        // From 1°N, a box from 150°E to 160°E reaching the South Pole: its nearest point is the
        // pole, 91° away (past 90° of longitude away, distances along a meridian peak in between);
        // and one at 30°E from 10°N to 20°N, nearest at its corner at 10°N.
        let c = Coord::new;
        let p = c(0.0, 1.0);
        for (lon, lat, nearest) in [((150.0, 160.0), (-90.0, -80.0), c(150.0, -90.0)), ((30.0, 40.0), (10.0, 20.0), c(30.0, 10.0))] {
            let (bound, d) = (least_distance_to_box(p, lon, lat), rustgis_geom::wgs84_distance_m(p, nearest));
            assert!(bound <= d && bound > 0.99 * d, "{lon:?} {lat:?}: {bound} vs {d}");
        }
        // Micrometers away, where an arccosine would round to centimeters.
        let (p, q) = (c(-135.34187, -75.78973), c(-135.34187 + 4e-11, -75.78973));
        assert!(least_distance_to_box(p, (q.x, q.x), (q.y, q.y)) <= rustgis_geom::wgs84_distance_m(p, q));
    }

    #[test]
    fn a_center_is_where_its_longitude_falls_however_it_is_written() {
        // 1e300° is a whole number of turns: from 87°N there, as from 0°, a polygon from 175°E to
        // 185°E is 556 km away over the pole, not around the center.
        let c = Coord::new;
        let mut ds = Dataset::new("caps", GeometryType::Polygon, vec![]);
        ds.push(
            Some(Geometry::Polygon(vec![vec![vec![c(175.0, 86.0), c(185.0, 86.0), c(185.0, 88.0), c(175.0, 88.0), c(175.0, 86.0)]]])),
            vec![],
        );
        let (far, near) = (within(&ds, &[0], c(1e300, 87.0), 600_000.0), within(&ds, &[0], c(0.0, 87.0), 600_000.0));
        assert!(far.len() == 1 && far == near && (550_000.0..560_000.0).contains(&far[0].1), "{far:?} {near:?}");
        assert!(within(&ds, &[0], c(1e300, 87.0), 1.0).is_empty());
        // A center at 180.1° lies in a polygon written from 179.6° to 180.2°, as on the map.
        let mut across = Dataset::new("across", GeometryType::Polygon, vec![]);
        let ring = vec![c(179.6, 10.0), c(180.2, 10.0), c(180.2, 10.4), c(179.6, 10.4), c(179.6, 10.0)];
        across.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        assert_eq!(within(&across, &[0], c(180.1, 10.2), 1_000.0), vec![(0, 0.0)]);
        // Within ±85.05°, Web Mercator takes a center as written, as before: one at 180° finds a
        // point at 179.9°, and one at 190° a point written 190.1°.
        let mut pts = Dataset::new("pts", GeometryType::Point, vec![]);
        pts.push(Some(Geometry::Point(c(179.9, 0.0))), vec![]);
        pts.push(Some(Geometry::Point(c(190.1, 0.0))), vec![]);
        let found = |at: Coord| within(&pts, &[0, 1], at, 50_000.0).into_iter().map(|(r, _)| r).collect::<Vec<_>>();
        assert_eq!((found(c(180.0, 0.0)), found(c(190.0, 0.0))), (vec![0], vec![1]));
    }

    #[test]
    fn an_edge_along_a_pole_is_measured_once() {
        // From 180° to −180° along the South Pole, as rings cut at ±180° are closed: one place, one
        // step of the budget, 1° (111.7 km) from 89°S.
        let c = Coord::new;
        let (at, line) = (c(0.0, -89.0), Geometry::Line(vec![vec![c(180.0, -90.0), c(-180.0, -90.0)]]));
        let mut steps = Steps::new(10);
        let d = polar_reach(&line, &line.extent(), at, &rustgis_geom::Aeqd::new(at), 200_000.0, &mut steps);
        assert!(steps.left == 9 && (d - rustgis_geom::wgs84_distance_m(at, c(0.0, -90.0))).abs() < 1e-3, "{} {d}", steps.left);
        // Going on up 180°W from there, the next edge starts where that one ended: one step more.
        let line = Geometry::Line(vec![vec![c(180.0, -90.0), c(-180.0, -90.0), c(-180.0, -89.75)]]);
        let mut steps = Steps::new(10);
        polar_reach(&line, &line.extent(), at, &rustgis_geom::Aeqd::new(at), 200_000.0, &mut steps);
        assert_eq!(steps.left, 8);
        // A ring whose vertices are all one point is that point, once, as is a vertex repeated
        // beside a coordinate missing: 10 km off, it's found.
        let p = c(0.0, -89.09);
        let ring = Geometry::Polygon(vec![vec![vec![p, p, p, p]]]);
        let mut steps = Steps::new(10);
        let d = polar_reach(&ring, &ring.extent(), at, &rustgis_geom::Aeqd::new(at), 200_000.0, &mut steps);
        assert!(steps.left == 9 && (d - rustgis_geom::wgs84_distance_m(at, p)).abs() < 1e-3, "{} {d}", steps.left);
        let mut beside = Dataset::new("beside", GeometryType::Polyline, vec![]);
        beside.push(Some(Geometry::Line(vec![vec![p, p, c(f64::NAN, -89.5)]])), vec![]);
        let found = within(&beside, &[0], at, 20_000.0);
        assert!(found.len() == 1 && found.iter().all(|(_, d)| (d - rustgis_geom::wgs84_distance_m(at, p)).abs() < 1e-3), "{found:?}");
        // A shape with nothing to measure isn't found, however far the radius reaches.
        let mut empty = Dataset::new("empty", GeometryType::Polyline, vec![]);
        empty.push(Some(Geometry::Line(vec![])), vec![]);
        assert!(within(&empty, &[0], at, f64::INFINITY).is_empty());
    }

    #[test]
    fn polar_reach_counts_points_against_its_budget() {
        // Points at 89.95°N, 16.7, 12.5 and 5.6 km from a center at 89.9°N, nearest last: each
        // measured takes one of the budget; with none left, a point counts as near as its box,
        // never more than it is; and one out of reach takes none.
        let c = Coord::new;
        let at = c(0.0, 89.9);
        let (ground, pts) = (rustgis_geom::Aeqd::new(at), Geometry::MultiPoint(vec![c(180.0, 89.95), c(90.0, 89.95), c(0.0, 89.95)]));
        let mut steps = Steps::new(10);
        let d = polar_reach(&pts, &pts.extent(), at, &ground, 50_000.0, &mut steps);
        assert!(steps.left == 7 && steps.bound.is_infinite() && (5_570.0..5_600.0).contains(&d), "{} {d}", steps.left);
        let mut steps = Steps::new(1);
        let bound = polar_reach(&pts, &pts.extent(), at, &ground, 50_000.0, &mut steps);
        assert!(steps.left == 0 && steps.bound == bound && bound <= d && bound > 5_500.0, "{bound}");
        let mut steps = Steps::new(10);
        let out_of_reach = polar_reach(&pts, &pts.extent(), at, &ground, 1_000.0, &mut steps);
        assert!(out_of_reach.is_infinite() && steps.left == 10 && steps.bound.is_infinite());
    }

    #[test]
    fn within_report_stops_at_cancel() {
        let c = Coord::new;
        let mut ds = Dataset::new("points", GeometryType::Point, vec![]);
        for x in 0..8 {
            ds.push(Some(Geometry::Point(c(f64::from(x) * 0.001, 0.0))), vec![]);
        }
        let rows: Vec<usize> = (0..8).collect();
        let control = crate::control::Control::cancelled_once_started();
        let mut stopped = None;
        let res = crate::run_under("search", &control, || {
            stopped = Some(within_report(&ds, &rows, c(0.0, 0.0), 10_000.0));
            Ok(())
        });
        assert!(res.is_err_and(|e| e.contains("cancelled")));
        assert!(control.looked() > 0, "the search never looks at Cancel");
        assert!(stopped.is_some_and(|report| report.rows.is_empty()), "a cancelled search gave a partial list");
        // With no control installed it finds every row, as before.
        assert_eq!(within_report(&ds, &rows, c(0.0, 0.0), 10_000.0).rows.len(), 8);
    }

    #[test]
    fn a_center_is_tried_at_every_turn_a_polygon_spans() {
        // A strip along 86°N from 0° to 1441°, rising into a block from 1430° to 1441°: a center at
        // 86.5°N on 0° lies in the block, 1440° on, its fifth turn. A sliver a billion degrees long,
        // rising from 86°N to 87°N along it, reaches 86.5°N only some 1.4 million turns on: it isn't
        // tried at every turn for ever, but past the steps counts as holding the center, a bound,
        // and says so.
        let c = Coord::new;
        let mut ds = Dataset::new("strips", GeometryType::Polygon, vec![]);
        let block = vec![c(0.0, 86.0), c(1441.0, 86.0), c(1441.0, 87.0), c(1430.0, 87.0), c(1430.0, 86.1), c(0.0, 86.1), c(0.0, 86.0)];
        ds.push(Some(Geometry::Polygon(vec![vec![block]])), vec![]);
        let long = vec![c(0.0, 86.0), c(1e9, 86.0), c(1e9, 87.0), c(0.0, 86.0)];
        ds.push(Some(Geometry::Polygon(vec![vec![long]])), vec![]);
        assert_eq!(within_counted(&ds, &[0], c(0.0, 86.5), 1_000.0), (vec![(0, 0.0)], 0));
        assert_eq!(within_counted(&ds, &[1], c(0.0, 86.5), 50_000.0), (vec![(1, 0.0)], 1));
        // Past its first four turns, the sliver counts at its bound at once, taking no steps: a
        // line after it, about 160 km off, is still measured, and left out of 50 km.
        ds.push(Some(Geometry::Line(vec![vec![c(-170.0, 86.0), c(170.0, 89.9)]])), vec![]);
        assert_eq!(within_counted(&ds, &[1, 2], c(0.0, 86.5), 50_000.0), (vec![(1, 0.0)], 1));
        // A center on the sliver's corner is found there, at its first turn, exactly.
        assert_eq!(within_counted(&ds, &[1], c(0.0, 86.0), 50_000.0), (vec![(1, 0.0)], 0));
        // A wedge written 1e19° on, its turns some 2.8e16, past 2⁵³, where a turn and the next
        // round to one number: the center isn't in it at the first, which can't be counted on from,
        // so it's a bound, at once, taking no steps.
        let wedge = Geometry::Polygon(vec![vec![vec![c(1e19, 86.0), c(1e19 + 1e6, 86.0), c(1e19 + 1e6, 86.6), c(1e19, 86.0)]]]);
        let mut steps = Steps::new(REACH_STEPS_TOTAL);
        let at = c(0.0, 86.5);
        assert!((1e19 / 360.0f64).ceil() + 1.0 == (1e19 / 360.0f64).ceil());
        let d = polar_reach(&wedge, &wedge.extent(), at, &rustgis_geom::Aeqd::new(at), 50_000.0, &mut steps);
        assert!(d == 0.0 && steps.bound == 0.0 && steps.left == REACH_STEPS_TOTAL, "{d} {} {}", steps.bound, steps.left);
        // A center in the polygon at its first turn is found there, exactly, however many turns
        // its box spans after.
        let mut wide = Dataset::new("wide", GeometryType::Polygon, vec![]);
        let ring = vec![c(-10.0, 86.0), c(1e9, 86.0), c(1e9, 87.0), c(-10.0, 87.0), c(-10.0, 86.0)];
        wide.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        assert_eq!(within_counted(&wide, &[0], c(0.0, 86.5), 1_000.0), (vec![(0, 0.0)], 0));
    }

    #[test]
    fn a_distance_counted_at_a_bound_says_so() {
        // From 89.9°N, a line along 89.95°N: its first, short edge is measured 5.75 km away; its
        // next, 180° long, needs more steps than are left and counts at its box's distance, nearer:
        // the line's distance is that bound. With steps enough, it's measured, and no bound. An
        // edge 600° long, needing more steps than one edge takes, counts at its box, taking none
        // (in longer steps, chords could pass farther than the edge does).
        let c = Coord::new;
        let (at, ground) = (c(0.0, 89.9), rustgis_geom::Aeqd::new(c(0.0, 89.9)));
        let line = Geometry::Line(vec![vec![c(10.0, 89.95), c(10.1, 89.95), c(-170.0, 89.95)]]);
        let mut steps = Steps::new(5);
        let d = polar_reach(&line, &line.extent(), at, &ground, 10_000.0, &mut steps);
        assert!(steps.bound == d && d < 5_700.0, "{d}");
        let mut steps = Steps::new(REACH_STEPS_TOTAL);
        let d = polar_reach(&line, &line.extent(), at, &ground, 10_000.0, &mut steps);
        assert!(steps.bound.is_infinite() && d > 5_500.0, "{d}");
        let long = Geometry::Line(vec![vec![c(0.0, 89.95), c(600.0, 89.95)]]);
        let mut steps = Steps::new(REACH_STEPS_TOTAL);
        let d = polar_reach(&long, &long.extent(), at, &ground, 10_000.0, &mut steps);
        let bound = least_distance_to_box(at, (0.0, 600.0), (89.95, 89.95));
        assert!(steps.bound == d && d == bound && steps.left == REACH_STEPS_TOTAL, "{d} {}", steps.bound);
    }

    #[test]
    fn a_search_counts_the_rows_it_found_past_its_steps() {
        // 300 lines each going 348 times around 89.95°N, 5.6 km from a center at 89.9°N: more
        // steps than one search has, so the last rows count at their boxes' distance, and say so;
        // a search at 85°N, measured in Web Mercator, takes no steps.
        let c = Coord::new;
        let mut ds = Dataset::new("lines", GeometryType::Polyline, vec![]);
        for _ in 0..300 {
            ds.push(Some(Geometry::Line(vec![(0..=348).map(|i| c(if i % 2 == 0 { -179.5 } else { 179.5 }, 89.95)).collect()])), vec![]);
        }
        let rows: Vec<usize> = (0..300).collect();
        let (found, bounded) = within_counted(&ds, &rows, c(0.0, 89.9), 10_000.0);
        assert!(found.len() == 300 && bounded > 0 && bounded < 300, "{} {bounded}", found.len());
        let mut near = Dataset::new("near", GeometryType::Point, vec![]);
        near.push(Some(Geometry::Point(c(0.0, 85.0))), vec![]);
        let (found, bounded) = within_counted(&near, &[0], c(0.01, 85.0), 10_000.0);
        assert!(found.len() == 1 && bounded == 0, "{found:?} {bounded}");
    }

    /// A segment across ±180° runs the short way: a point on it is placed there, and a point on
    /// the far side of the world isn't placed on it at all.
    #[test]
    fn a_segment_across_the_antimeridian_is_measured_the_short_way() {
        let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![]);
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(179.99, 0.0), Coord::new(-179.99, 0.0)]])), vec![]);
        let graph = Graph(Arc::new(Network::build(&ds, &[0], None, Joins::Vertices).unwrap()));
        assert!(graph.place(Coord::new(0.0, 0.0), 1000.0, false).unwrap().is_none(), "nowhere near it");
        let on = graph.place(Coord::new(179.995, 0.0), 10.0, false).unwrap();
        assert!(on.is_some_and(|p| (p.at.x - 179.995).abs() < 1e-9), "{on:?}");
        let across = graph.place(Coord::new(-179.995, 0.0001), 50.0, false).unwrap();
        assert!(across.is_some_and(|p| (p.at.x + 179.995).abs() < 1e-9), "{across:?}");
        let middle = graph.place(Coord::new(180.0, 0.0), 1000.0, false).unwrap();
        assert!(middle.is_some_and(|p| p.at.x.abs() > 179.999 && p.at.y.abs() < 1e-9), "{middle:?}");
    }

    /// A point is placed on a segment stored past ±180° (at 370°, the same meridian as 10°), as a
    /// route's end is, not passed over by the snap window.
    #[test]
    fn a_segment_stored_past_180_degrees_is_found_by_the_window() {
        let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![]);
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(370.0, 0.0), Coord::new(370.01, 0.0)]])), vec![]);
        let graph = Graph(Arc::new(Network::build(&ds, &[0], None, Joins::Vertices).unwrap()));
        let placed = graph.place(Coord::new(10.005, 0.0001), 100.0, false).unwrap();
        assert!(placed.is_some_and(|p| p.seg == 0), "{placed:?}");
    }

    /// A network held in a projected system is searched in longitude/latitude, its graph built
    /// from it converted there and kept under it as it holds it: a later search over it reuses
    /// the graph without converting it again (#2032 C2e-5).
    #[test]
    fn a_held_networks_graph_is_kept_under_it() {
        let cache = Mutex::new(None);
        let utm = rustgis_data::raster::Crs::Epsg(32632);
        let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![]);
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(11.5, 48.7), Coord::new(11.51, 48.7), Coord::new(11.51, 48.71)]])), vec![]);
        let lonlat = ds.clone();
        ds.hold_in(utm).unwrap();
        let graph = network_for(&cache, &ds, &[0], (None, Joins::Vertices)).unwrap();
        let converted = ds.in_lonlat().unwrap();
        let Some(Geometry::Line(parts)) = &converted.features[0].geometry else { panic!("a line") };
        assert_eq!(graph.nodes, parts[0], "the graph is in longitude/latitude");
        let Some(Geometry::Line(given)) = &lonlat.features[0].geometry else { panic!("a line") };
        assert!(graph.nodes.iter().zip(&given[0]).all(|(a, b)| (a.x - b.x).abs() < 1e-9 && (a.y - b.y).abs() < 1e-9));
        assert!(Arc::ptr_eq(&graph, &network_for(&cache, &ds, &[0], (None, Joins::Vertices)).unwrap()), "kept under the held layer");
        assert_eq!(graph.skipped_segments, 0);
        // A line with a place that has no longitude/latitude (far beyond the Earth in UTM) is left
        // out, its segments counted as ones with invalid coordinates; the others are searched.
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(1e12, 0.0), Coord::new(1e12 + 1.0, 0.0), Coord::new(1e12 + 2.0, 0.0)]])), vec![]);
        let graph = network_for(&cache, &ds, &[0, 1], (None, Joins::Vertices)).unwrap();
        assert_eq!((graph.skipped_segments, graph.segs.len()), (2, 2));
    }

    /// Repeated pairs reuse topology without retaining endpoint edits; every graph input
    /// invalidates it, even an attribute/geometry mutation with no other strong feature owner.
    #[test]
    fn route_graph_reuse_preserves_results_and_follows_network_edits() {
        let cache = Mutex::new(None);
        let mut ds = Dataset::new(
            "roads",
            GeometryType::Polyline,
            vec![Field::new("cost", FieldType::Double), Field::new("other", FieldType::Double)],
        );
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(0.09, 0.0)]])), vec![Value::Float(1.0), Value::Float(2.0)]);
        let from = Coord::new(0.03, 0.0001);
        let to = Coord::new(0.06, -0.0001);
        let before = shortest_route_with(&cache, &ds, &[0], from, to, None, 50.0).unwrap();
        let graph = cache.lock().unwrap().as_ref().unwrap().graph.clone();
        assert_eq!(ds.features.allocation_key().strong_count(), 1, "the cache must not retain feature data");
        let shared = network_for(&cache, &ds.clone(), &[0], (None, Joins::Vertices)).unwrap();
        assert!(Arc::ptr_eq(&graph, &shared), "another pair must not rebuild unchanged topology");
        // A different pair attaches different interior nodes, then the original pair repeats.
        shortest_route_with(&cache, &ds, &[0], Coord::new(0.02, 0.0), Coord::new(0.08, 0.0), None, 1.0).unwrap();
        let after = shortest_route_with(&cache, &ds, &[0], from, to, None, 50.0).unwrap();
        assert!(Arc::ptr_eq(&graph, &cache.lock().unwrap().as_ref().unwrap().graph), "queries must keep the original graph");
        assert_eq!(before, after);
        assert_eq!(before.length_m.to_bits(), after.length_m.to_bits());
        assert_eq!(before.cost.to_bits(), after.cost.to_bits());
        assert!(before.path.iter().zip(&after.path).all(|(a, b)| a.x.to_bits() == b.x.to_bits() && a.y.to_bits() == b.y.to_bits()));
        assert!(shortest_route_with(&cache, &ds, &[0], from, to, None, 1.0).is_err(), "a cache hit still obeys this pair's snap distance");
        assert_eq!((shared.nodes.len(), shared.segs.len()), (2, 1), "query nodes stay out of the graph");
        let cost = network_for(&cache, &ds, &[0], (Some(0), Joins::Vertices)).unwrap();
        assert!(!Arc::ptr_eq(&shared, &cost));
        let other = network_for(&cache, &ds, &[0], (Some(1), Joins::Vertices)).unwrap();
        assert!(!Arc::ptr_eq(&cost, &other));
        assert_eq!(route_on(&other, &ds, from, to, 50.0).unwrap().cost.to_bits(), (before.cost * 2.0).to_bits());
        ds.features.set_value(0, 1, Value::Float(3.0));
        let edited = network_for(&cache, &ds, &[0], (Some(1), Joins::Vertices)).unwrap();
        assert!(!Arc::ptr_eq(&other, &edited));
        assert_eq!(edited.adj_of(0)[0].cost.to_bits(), (edited.segs[edited.adj_of(0)[0].seg as usize].len * 3.0).to_bits());
        ds.features.set_geometry(
            0,
            Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(0.18, 0.0)]])),
            &mut rustgis_data::ZmDrops::default(),
        );
        let moved = network_for(&cache, &ds, &[0], (Some(1), Joins::Vertices)).unwrap();
        assert!(!Arc::ptr_eq(&edited, &moved));
        assert_eq!(moved.nodes[1], Coord::new(0.18, 0.0));
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.18, 0.0), Coord::new(0.20, 0.0)]])), vec![Value::Float(1.0), Value::Float(1.0)]);
        let added = network_for(&cache, &ds, &[0, 1], (Some(1), Joins::Vertices)).unwrap();
        assert!(!Arc::ptr_eq(&moved, &added));
        let reversed = network_for(&cache, &ds, &[1, 0], (Some(1), Joins::Vertices)).unwrap();
        assert!(!Arc::ptr_eq(&added, &reversed), "row order participates in tie breaking");
        let filtered = network_for(&cache, &ds, &[1], (Some(1), Joins::Vertices)).unwrap();
        assert!(!Arc::ptr_eq(&reversed, &filtered));
        assert_eq!(filtered.segs.len(), 1);
        let replaced = Dataset::new("roads", GeometryType::Polyline, ds.fields.clone());
        let empty = network_for(&cache, &replaced, &[1], (Some(1), Joins::Vertices)).unwrap();
        assert!(!Arc::ptr_eq(&filtered, &empty), "a replacement with the same name is a different network");
        assert!(empty.segs.is_empty());
        // Cancellation reaches cold construction and cached queries, without publishing partial graphs.
        let control = crate::control::Control::cancelled_once_started();
        assert!(crate::run_under("Route", &control, || Network::build(&ds, &[0, 1], None, Joins::Vertices)).is_err());
        assert!(control.looked() > 0);
        let control = crate::control::Control::cancelled_once_started();
        assert!(crate::run_under("Route", &control, || route_on(&filtered, &ds, from, to, 50.0)).is_err());
        assert!(control.looked() > 0);
    }

    /// The bounded ranking keeps exactly what a full stable sort by distance, cut to `n`, keeps:
    /// the same rows, in the same order (ties by row), with the same distance bits.
    #[test]
    fn similar_keeps_the_n_nearest_as_a_full_sort_would() {
        let mut ds = Dataset::new("v", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        // Values 0..5 repeated: many candidates at each distance from row 0.
        for i in 0..40 {
            ds.push(Some(Geometry::Point(Coord::new(i as f64, 0.0))), vec![Value::Int(i % 5)]);
        }
        let all = similar(&ds, 0, &[0], usize::MAX).unwrap_or_else(|e| panic!("{e}")).matches;
        assert_eq!(all.len(), 39);
        let mut reference = all.clone();
        reference.sort_by_key(|(row, _)| *row);
        reference.sort_by(|a, b| a.1.total_cmp(&b.1));
        let bits = |v: &[(usize, f64)]| v.iter().map(|(r, d)| (*r, d.to_bits())).collect::<Vec<_>>();
        assert_eq!(bits(&all), bits(&reference));
        for n in [0, 1, 5, 8, 12, 39, 100] {
            let got = similar(&ds, 0, &[0], n).unwrap_or_else(|e| panic!("{e}")).matches;
            assert_eq!(bits(&got), bits(&reference[..n.min(reference.len())]), "n = {n}");
        }
    }

    #[test]
    fn routes_points_profiles_and_similarity() {
        // A square of roads with a slow diagonal.
        let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![Field::new("cost", FieldType::Double)]);
        let l = |a: (f64, f64), b: (f64, f64)| Some(Geometry::Line(vec![vec![Coord::new(a.0, a.1), Coord::new(b.0, b.1)]]));
        ds.push(l((0.0, 0.0), (1.0, 0.0)), vec![Value::Float(1.0)]);
        ds.push(l((1.0, 0.0), (1.0, 1.0)), vec![Value::Float(1.0)]);
        ds.push(l((0.0, 0.0), (1.0, 1.0)), vec![Value::Float(5.0)]);
        let rows = [0, 1, 2];
        let short = shortest_route(&ds, &rows, Coord::new(0.0, 0.0), Coord::new(1.0, 1.0), None, 1000.0).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(short.rows, vec![2], "by length the diagonal wins");
        let cheap =
            shortest_route(&ds, &rows, Coord::new(0.0, 0.0), Coord::new(1.0, 1.0), Some(0), 1000.0).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(cheap.rows, vec![0, 1], "by cost the two sides win");
        assert_eq!((short.overflowing, cheap.overflowing), (0, 0));
        // A cost whose segments' costs overflow closes its line, and the route says so.
        let mut huge = Dataset::new("roads", GeometryType::Polyline, vec![Field::new("cost", FieldType::Double)]);
        huge.push(l((0.0, 0.0), (1.0, 0.0)), vec![Value::Float(1.0)]);
        huge.push(l((1.0, 0.0), (1.0, 1.0)), vec![Value::Float(1.0)]);
        huge.push(l((0.0, 0.0), (1.0, 1.0)), vec![Value::Float(1e306)]);
        let around =
            shortest_route(&huge, &rows, Coord::new(0.0, 0.0), Coord::new(1.0, 1.0), Some(0), 1000.0).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((around.rows, around.overflowing), (vec![0, 1], 1));
        // Each edge finite, their sum past the largest number: said, not "not connected".
        let mut summed = Dataset::new("roads", GeometryType::Polyline, vec![Field::new("cost", FieldType::Double)]);
        let two = vec![Coord::new(0.0, 0.0), Coord::new(0.00001, 0.0), Coord::new(0.00002, 0.0)];
        summed.push(Some(Geometry::Line(vec![two])), vec![Value::Float(1e308)]);
        let e = shortest_route(&summed, &[0], Coord::new(0.0, 0.0), Coord::new(0.00002, 0.0), Some(0), 1000.0).unwrap_err();
        assert!(e.contains("add up past it"), "{e}");
        // The same beside a target on a line of its own: either may be why, so both are said.
        summed.push(Some(Geometry::Line(vec![vec![Coord::new(1.0, 1.0), Coord::new(1.001, 1.0)]])), vec![Value::Float(1.0)]);
        let e = shortest_route(&summed, &[0, 1], Coord::new(0.0, 0.0), Coord::new(1.001, 1.0), Some(0), 1000.0).unwrap_err();
        assert!(e.contains("add up past it, or they aren't connected"), "{e}");
        assert!(shortest_route(&ds, &rows, Coord::new(5.0, 5.0), Coord::new(1.0, 1.0), None, 1000.0).is_err());
        let mut poly = Dataset::new("p", GeometryType::Polygon, vec![]);
        poly.push(
            Some(Geometry::Polygon(vec![vec![vec![
                Coord::new(0.0, 0.0),
                Coord::new(1.0, 0.0),
                Coord::new(1.0, 1.0),
                Coord::new(0.0, 1.0),
                Coord::new(0.0, 0.0),
            ]]])),
            vec![],
        );
        let pts = random_points(&poly, &[0], 25, 7);
        assert_eq!(pts.len(), 25);
        assert!(pts.iter().all(|(_, c)| c.x > 0.0 && c.x < 1.0 && c.y > 0.0 && c.y < 1.0));
        assert_eq!(random_points(&poly, &[0], 25, 7), pts, "reproducible");
        let p = profile_fields(&ds).unwrap();
        assert_eq!((p[0].min, p[0].max, p[0].distinct), (Some(1.0), Some(5.0), 2));
        let sim = similar(&ds, 0, &[0], 2).unwrap();
        assert_eq!(sim.matches[0].0, 1);
        let near = within(&ds, &rows, Coord::new(0.5, 0.001), 500.0);
        assert_eq!(near.first().map(|x| x.0), Some(0));
    }

    #[test]
    fn route_ends_snap_onto_long_segments() {
        // One straight road 10 km long, with vertices only at its ends.
        let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![]);
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(0.09, 0.0)]])), vec![]);
        // Clicks beside its middle, far from both vertices but close to the road.
        let r = shortest_route(&ds, &[0], Coord::new(0.03, 0.0001), Coord::new(0.06, -0.0001), None, 50.0).unwrap();
        assert!((r.length_m - 3339.6).abs() < 1.0, "{}", r.length_m);
        assert!((r.path[0].x - 0.03).abs() < 1e-9 && (r.path.last().unwrap().x - 0.06).abs() < 1e-9);
        assert!(shortest_route(&ds, &[0], Coord::new(0.03, 0.01), Coord::new(0.06, 0.0), None, 50.0).is_err(), "1 km away");
        let error = shortest_route(&ds, &[0], Coord::new(f64::NAN, 0.0), Coord::new(0.06, 0.0), None, 50.0).unwrap_err();
        assert!(error.contains("route end"), "{error}");
        let error = shortest_route(&ds, &[0], Coord::new(0.0, 95.0), Coord::new(0.06, 0.0), None, 50.0).unwrap_err();
        assert!(error.contains("route end"), "{error}");
        assert!(shortest_route(&ds, &[0], Coord::new(0.0, 1.0), Coord::new(0.06, 1.0), None, f64::NAN).is_err());
    }

    #[test]
    fn a_broken_segment_listed_first_does_not_hide_a_valid_one() {
        // The invalid segment is excluded before graph construction and cannot hide the road.
        let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![]);
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.5, 0.5), Coord::new(f64::NAN, 0.5)]])), vec![]);
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(0.09, 0.0)]])), vec![]);
        let r = shortest_route(&ds, &[0, 1], Coord::new(0.03, 0.0001), Coord::new(0.06, -0.0001), None, 50.0).unwrap();
        assert!((r.length_m - 3339.6).abs() < 1.0, "{}", r.length_m);
    }

    #[test]
    fn nonfinite_vertices_do_not_alias_valid_network_nodes() {
        let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![]);
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(f64::NAN, 0.5), Coord::new(0.5, 0.5)]])), vec![]);
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.5), Coord::new(0.09, 0.5)]])), vec![]);
        let r = shortest_route(&ds, &[0, 1], Coord::new(0.0, 0.5), Coord::new(0.09, 0.5), None, 1.0).unwrap();
        assert!(r.path.iter().all(|c| c.is_finite()), "{:?}", r.path);
        assert_eq!(r.rows, vec![1]);
        assert!((r.length_m - 10_018.375).abs() < 1.0, "{}", r.length_m);
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "the test compares the sphere's ranking with the ellipsoid's")]
    fn snap_acceptance_uses_the_nearest_ellipsoidal_candidate() {
        let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![]);
        // At the equator, 0.001 degrees east is nearer on the sphere than 0.001003
        // degrees north. On WGS 84 only the northern segment is within 111 metres.
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.001, 0.0), Coord::new(0.002, 0.0)]])), vec![]);
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.001003), Coord::new(0.0, 0.003)]])), vec![]);
        let from = Coord::new(0.0, 0.0);
        assert!(haversine_m(from, Coord::new(0.001, 0.0)) < haversine_m(from, Coord::new(0.0, 0.001003)));
        let r = shortest_route(&ds, &[0, 1], from, Coord::new(0.0, 0.003), None, 111.0).unwrap();
        assert_eq!(r.rows, vec![1]);
        assert_eq!(r.path.first(), Some(&Coord::new(0.0, 0.001003)));
    }

    fn offset(at: Coord, x: f64, y: f64) -> Coord {
        let m = rustgis_geom::lonlat_to_merc(at);
        let scale = radius_scale(at);
        rustgis_geom::merc_to_lonlat(Coord::new(m.x + x * scale, m.y + y * scale))
    }

    #[test]
    fn radius_helpers_match_local_mercator_metric() {
        let at = Coord::new(0.0, 60.0);
        let m = rustgis_geom::lonlat_to_merc(at);
        let east = rustgis_geom::merc_to_lonlat(Coord::new(m.x + 2000.0, m.y));
        assert!((radius_distance_m(at, east).unwrap() - 1000.0).abs() < 1e-8);
        assert_eq!(radius_distance_m(at, at), Some(0.0));
        let boundary = radius_boundary_point(at, 1000.0, 0.0).unwrap();
        assert!((rustgis_geom::lonlat_to_merc(boundary).x - m.x - 2000.0).abs() < 1e-8);
        for (longitude, latitude) in [(3.0, 0.0), (3.0, 60.0), (-73.98, 40.75)] {
            let center = Coord::new(longitude, latitude);
            for angle in [0.0, 0.5, 1.0, 2.0, 3.0, 4.5] {
                let point = radius_boundary_point(center, 1000.0, angle).unwrap();
                assert!((radius_distance_m(center, point).unwrap() - 1000.0).abs() < 1e-7);
            }
            let diagonal = offset(center, 600.0, 800.0);
            let radius = radius_distance_m(center, diagonal).unwrap();
            assert!((radius - 1000.0).abs() < 1e-7);
            let mut ds = Dataset::new("boundary", GeometryType::Point, vec![]);
            ds.push(Some(Geometry::Point(diagonal)), vec![]);
            assert_eq!(within(&ds, &[0], center, radius), vec![(0, radius)]);
        }
    }

    #[test]
    fn radius_helpers_reject_unsupported_inputs_without_clamping() {
        let center = Coord::new(0.0, 0.0);
        for invalid in [
            Coord::new(f64::NAN, 0.0),
            Coord::new(0.0, f64::INFINITY),
            Coord::new(181.0, 0.0),
            Coord::new(-181.0, 0.0),
            Coord::new(0.0, 86.0),
            Coord::new(0.0, -86.0),
        ] {
            assert!(radius_distance_m(center, invalid).is_none());
            assert!(radius_distance_m(invalid, center).is_none());
            assert!(radius_boundary_point(invalid, 1000.0, 0.0).is_none());
        }
        for radius in [0.0, -1.0, 5_000_001.0, f64::NAN, f64::INFINITY] {
            assert!(radius_boundary_point(center, radius, 0.0).is_none());
        }
        for angle in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(radius_boundary_point(center, 1000.0, angle).is_none());
        }
        assert!(radius_boundary_point(Coord::new(179.999, 0.0), 1000.0, 0.0).is_none());
        assert!(radius_boundary_point(Coord::new(-179.999, 0.0), 1000.0, std::f64::consts::PI).is_none());
        assert!(radius_boundary_point(Coord::new(0.0, 85.05), 1000.0, std::f64::consts::FRAC_PI_2).is_none());
        assert!(radius_boundary_point(Coord::new(0.0, -85.05), 1000.0, -std::f64::consts::FRAC_PI_2).is_none());
        assert!(radius_boundary_point(center, 5_000_000.0, 0.0).is_some());
    }

    #[test]
    fn radius_geometry_distances_at_equator_and_high_latitude() {
        for latitude in [0.0, 60.0] {
            let center = Coord::new(0.0, latitude);
            let point = |x, y| offset(center, x, y);
            let square =
                |half: f64| vec![point(-half, -half), point(half, -half), point(half, half), point(-half, half), point(-half, -half)];
            let mut ds = Dataset::new("radius", GeometryType::Point, vec![]);
            for geometry in [
                Geometry::Point(center),
                Geometry::Point(point(300.0, 400.0)),
                Geometry::Point(point(660.0, 880.0)),
                Geometry::Line(vec![vec![point(-2000.0, 0.0), point(2000.0, 0.0)]]),
                Geometry::Polygon(vec![vec![square(2000.0)]]),
                Geometry::Polygon(vec![vec![square(2000.0), square(1500.0)]]),
                Geometry::MultiPoint(vec![point(4000.0, 4000.0), point(300.0, 400.0)]),
                Geometry::Line(vec![vec![point(-2000.0, 1500.0), point(2000.0, 1500.0)]]),
                Geometry::Polygon(vec![vec![vec![
                    point(600.0, 600.0),
                    point(800.0, 600.0),
                    point(800.0, 800.0),
                    point(600.0, 800.0),
                    point(600.0, 600.0),
                ]]]),
            ] {
                ds.push(Some(geometry), vec![]);
            }
            ds.push(None, vec![]);
            let rows: Vec<_> = (0..ds.features.len()).collect();
            let hits = within(&ds, &rows, center, 1000.0);
            let mut selected: Vec<_> = hits.iter().map(|hit| hit.0).collect();
            selected.sort_unstable();
            assert_eq!(selected, vec![0, 1, 3, 4, 6, 8]);
            for (row, distance) in hits {
                let expected = match row {
                    0 | 3 | 4 => 0.0,
                    1 | 6 => 500.0,
                    8 => (600.0_f64.powi(2) + 600.0_f64.powi(2)).sqrt(),
                    _ => panic!("unexpected radius hit"),
                };
                assert!((distance - expected).abs() < 1e-7, "{latitude}: {row}: {distance}");
            }
        }
    }

    #[test]
    fn radius_preserves_legacy_geographic_prefilter() {
        let center = Coord::new(0.0, 60.0);
        let point = Coord::new(0.0, 59.1);
        assert!(radius_distance_m(center, point).unwrap() < 100_000.0);
        let mut ds = Dataset::new("legacy prefilter", GeometryType::Point, vec![]);
        ds.push(Some(Geometry::Point(point)), vec![]);
        assert!(within(&ds, &[0], center, 100_000.0).is_empty());
    }

    /// Bounding-box culling in `route_on` matches unculled snapping bit for bit and preserves the
    /// distinct error messages for an empty network versus an endpoint beyond `snap_m`.
    #[test]
    fn route_on_culls_by_snap_window_with_identical_results_and_errors() {
        let n = 25usize;
        let step = 0.001;
        let (x0, y0) = (-84.0, 35.9);
        let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![]);
        for r in 0..n {
            for c in 0..(n - 1) {
                let a = Coord::new(x0 + c as f64 * step, y0 + r as f64 * step);
                let b = Coord::new(x0 + (c + 1) as f64 * step, y0 + r as f64 * step);
                ds.push(Some(Geometry::Line(vec![vec![a, b]])), vec![]);
            }
        }
        for r in 0..(n - 1) {
            for c in 0..n {
                let a = Coord::new(x0 + c as f64 * step, y0 + r as f64 * step);
                let b = Coord::new(x0 + c as f64 * step, y0 + (r + 1) as f64 * step);
                ds.push(Some(Geometry::Line(vec![vec![a, b]])), vec![]);
            }
        }
        let rows: Vec<usize> = (0..ds.features.len()).collect();
        let graph = Network::build(&ds, &rows, None, Joins::Vertices).unwrap();
        let stops: Vec<Coord> = (0..10)
            .map(|i| {
                let c = (i * 5 + 2) % (n - 1);
                let r = (i * 7 + 1) % (n - 1);
                Coord::new(x0 + (c as f64 + 0.5) * step, y0 + r as f64 * step + 0.0001)
            })
            .collect();
        for &p in &stops {
            let unculled = nearest_segment(&graph, p, None, false).unwrap().unwrap();
            let culled = nearest_segment(&graph, p, Some(50.0), false).unwrap().unwrap();
            assert_eq!(unculled.0, culled.0);
            assert_eq!(unculled.1.to_bits(), culled.1.to_bits());
            assert_eq!(unculled.2.x.to_bits(), culled.2.x.to_bits());
            assert_eq!(unculled.2.y.to_bits(), culled.2.y.to_bits());
            assert_eq!(unculled.3.to_bits(), culled.3.to_bits());
        }
        for w in stops.windows(2) {
            let r = route_on(&graph, &ds, w[0], w[1], 50.0).unwrap();
            assert!(!r.rows.is_empty() && r.length_m > 0.0);
        }
        // Culled to None on a non-empty network still reports a distance error, not an empty layer.
        let far = route_on(&graph, &ds, Coord::new(x0 - 1.0, y0), stops[0], 50.0).unwrap_err();
        assert!(far.contains("from the network"), "{far}");
        let neg = route_on(&graph, &ds, stops[0], stops[1], -1.0).unwrap_err();
        assert!(neg.contains("from the network"), "{neg}");
        // An actually empty network still reports having no lines.
        let empty_ds = Dataset::new("empty", GeometryType::Polyline, vec![]);
        let empty_graph = Network::build(&empty_ds, &[], None, Joins::Vertices).unwrap();
        let empty_err = route_on(&empty_graph, &empty_ds, stops[0], stops[1], 50.0).unwrap_err();
        assert!(empty_err.contains("the layer has no lines"), "{empty_err}");
    }

    #[test]
    fn random_points_skips_empty_extents_and_checks_cancel_inside_loop() {
        // 1,000 empty polygons (each would burn 250 * 200 = 50,000 tries = 50,000,000 total)
        // followed by one valid unit square: the empty polygons must not exhaust the try budget.
        let mut ds = Dataset::new("p", GeometryType::Polygon, vec![]);
        for _ in 0..1000 {
            ds.push(Some(Geometry::Polygon(vec![])), vec![]);
        }
        ds.push(
            Some(Geometry::Polygon(vec![vec![vec![
                Coord::new(0.0, 0.0),
                Coord::new(1.0, 0.0),
                Coord::new(1.0, 1.0),
                Coord::new(0.0, 1.0),
                Coord::new(0.0, 0.0),
            ]]])),
            vec![],
        );
        let rows: Vec<usize> = (0..ds.features.len()).collect();
        let pts = random_points(&ds, &rows, 250, 7);
        assert_eq!(pts.len(), 250);
        assert!(pts.iter().all(|(r, _)| *r == 1000));

        // A very thin diagonal sliver polygon forces many rejection tries; cancellation must be
        // observed inside the rejection loop rather than only between features.
        let mut sliver = Dataset::new("sliver", GeometryType::Polygon, vec![]);
        sliver.push(
            Some(Geometry::Polygon(vec![vec![vec![
                Coord::new(0.0, 0.0),
                Coord::new(1.0, 1.0),
                Coord::new(1.0, 1.0 - 1e-6),
                Coord::new(0.0, 0.0),
            ]]])),
            vec![],
        );
        let ctrl = crate::control::Control::cancelled_at_look(2);
        let _installed = crate::control::install(Some(ctrl.clone()));
        let got = random_points(&sliver, &[0], 10_000, 7);
        assert!(ctrl.looked() >= 2, "expected cancel check inside rejection loop, looked {}", ctrl.looked());
        assert!(got.len() < 10_000);
    }

    /// Points made for each polygon by itself are the same on several threads as on one, in the
    /// order asked, and stop past `most` or once cancelled (#5622).
    #[test]
    fn random_points_each_makes_the_same_on_several_threads_and_stops() {
        let mut ds = Dataset::new("squares", GeometryType::Polygon, vec![]);
        for i in 0..60 {
            let x = f64::from(i);
            let ring = [(x, 0.0), (x + 1.0, 0.0), (x + 1.0, 1.0), (x, 0.0)].map(|(x, y)| Coord::new(x, y)).to_vec();
            ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        }
        // Rows out of order, with different counts and one of none, enough together for several threads.
        let wanted: Vec<_> = (0..60).rev().map(|r| (r, r * 20)).collect();
        let asked: usize = wanted.iter().map(|(_, n)| n).sum();
        assert!(asked >= MIN_SPREAD, "{asked}");
        let one: Vec<_> = wanted.iter().map(|&(r, n)| random_points(&ds, &[r], n, 7 + r as u64)).collect();
        // Each polygon is counted, whichever thread makes its points.
        let counted = crate::control::Control::new();
        {
            let _installed = crate::control::install(Some(counted.clone()));
            crate::control::begin(wanted.len());
            assert!(random_points_each(&ds, &wanted, asked, 7) == Ok(Some(one)), "the points differ from one thread's");
        }
        assert_eq!(counted.progress(), Some((60, 60)));
        assert!(random_points_each(&ds, &wanted, asked - 1, 7) == Ok(None), "more points than the most were made");
        let ctrl = crate::control::Control::cancelled_at_look(30);
        let _installed = crate::control::install(Some(ctrl));
        assert!(random_points_each(&ds, &wanted, asked, 7) == Err(crate::control::Cancelled), "it ran on after a Cancel");
    }

    #[test]
    fn route_overlay_handles_empty_far_same_segment_and_endpoint_snaps() {
        let cache = Mutex::new(None);
        let empty = Dataset::new("empty", GeometryType::Polyline, vec![]);
        let err = shortest_route_with(&cache, &empty, &[], Coord::new(0.0, 0.0), Coord::new(0.1, 0.0), None, 100.0).unwrap_err();
        assert!(err.contains("the layer has no lines"), "{err}");

        let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![]);
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(0.1, 0.0)]])), vec![]);
        // Outside snap window: still reports the snap-distance error rather than "no lines".
        let far = shortest_route_with(&cache, &ds, &[0], Coord::new(5.0, 5.0), Coord::new(0.05, 0.0), None, 50.0).unwrap_err();
        assert!(far.contains("more than"), "{far}");

        // Reverse direction along the same segment (interior to interior) and vertex-to-interior.
        let rev = shortest_route_with(&cache, &ds, &[0], Coord::new(0.07, 0.0), Coord::new(0.02, 0.0), None, 50.0).unwrap();
        let expected_rev = wgs84_distance_m(Coord::new(0.07, 0.0), Coord::new(0.02, 0.0));
        assert!((rev.length_m - expected_rev).abs() < 1e-6 && rev.path.len() == 2, "{rev:?}");

        let v2i = shortest_route_with(&cache, &ds, &[0], Coord::new(0.0, 0.0), Coord::new(0.04, 0.0), None, 50.0).unwrap();
        let expected_v2i = wgs84_distance_m(Coord::new(0.0, 0.0), Coord::new(0.04, 0.0));
        assert!((v2i.length_m - expected_v2i).abs() < 1e-6 && v2i.path.len() == 2, "{v2i:?}");

        // Vertex to vertex on the same segment.
        let v2v = shortest_route_with(&cache, &ds, &[0], Coord::new(0.0, 0.0), Coord::new(0.1, 0.0), None, 50.0).unwrap();
        let expected_v2v = wgs84_distance_m(Coord::new(0.0, 0.0), Coord::new(0.1, 0.0));
        assert!((v2v.length_m - expected_v2v).abs() < 1e-6 && v2v.path.len() == 2, "{v2v:?}");
    }

    /// A layer of lines, each with its level, null when none.
    fn levelled(lines: &[(&[[f64; 2]], Option<i64>)]) -> Dataset {
        let mut ds = Dataset::new("Roads", GeometryType::Polyline, vec![Field::new("level", FieldType::Integer)]);
        for (line, level) in lines {
            let line = line.iter().map(|c| Coord::new(c[0], c[1])).collect();
            ds.push(Some(Geometry::Line(vec![line])), vec![level.map_or(Value::Null, Value::Int)]);
        }
        ds
    }

    fn joined(ds: &Dataset, joins: Joins, from: [f64; 2], to: [f64; 2]) -> Result<Route, String> {
        let rows: Vec<usize> = (0..ds.features.len()).collect();
        let graph = Network::build(ds, &rows, None, joins)?;
        route_on(&graph, ds, Coord::new(from[0], from[1]), Coord::new(to[0], to[1]), 1.0)
    }

    /// A road under a bridge, a vertex of each millimetres from the other's.
    #[test]
    fn a_bridge_joins_the_road_beneath_it_only_at_any_vertex_and_says_so() {
        let under: &[[f64; 2]] = &[[4.99, 52.0], [5.0, 52.0], [5.01, 52.0]];
        let over: &[[f64; 2]] = &[[5.0, 51.99], [5.0, 52.00000003], [5.0, 52.01]];
        let ds = levelled(&[(under, None), (over, Some(1))]);
        let (from, to) = ([4.99, 52.0], [5.0, 52.01]);
        let any = joined(&ds, Joins::Vertices, from, to).unwrap();
        assert_eq!((any.crossings, any.unlevelled), (1, 0));
        assert!(Joins::Vertices.notes(&ds, 1, 0)[0].contains("at 1 place(s)"));
        for joins in [Joins::Ends, Joins::Levels(0)] {
            assert!(joined(&ds, joins, from, to).unwrap_err().contains("aren't connected"), "{joins:?}");
            // Each line is still whole.
            let along = joined(&ds, joins, from, [5.01, 52.0]).unwrap();
            assert_eq!((along.crossings, along.unlevelled), (0, usize::from(joins != Joins::Ends)));
        }
        assert_eq!(Joins::Levels(0).notes(&ds, 0, 1), ["1 line(s) of 'Roads' have no number in level, and were taken as level 0"]);
        // The same level joins them.
        let same = levelled(&[(under, Some(1)), (over, Some(1))]);
        assert!(joined(&same, Joins::Levels(0), from, to).is_ok());
        // A junction, where a line ends, is no crossing to speak of.
        let junction = levelled(&[(under, None), (over, None), (&[[5.0, 52.0], [5.005, 52.005]], None)]);
        assert_eq!(joined(&junction, Joins::Vertices, from, to).unwrap().crossings, 0);
        assert!(Joins::Vertices.notes(&junction, 0, 0).is_empty());
    }

    /// The bridge's ends join the roads that carry on from it at another level, and a side road
    /// ending on a road joins it at its own level, whichever is read first.
    #[test]
    fn line_ends_join_across_levels_and_the_middle_of_a_line_at_its_own() {
        let approach: &[[f64; 2]] = &[[0.0, 0.0], [0.01, 0.0]];
        let bridge: &[[f64; 2]] = &[[0.01, 0.0], [0.02, 0.0], [0.03, 0.0]];
        let road: &[[f64; 2]] = &[[0.02, -0.01], [0.02, 0.0], [0.02, 0.01], [0.02, 0.02]];
        let side: &[[f64; 2]] = &[[0.02, 0.01], [0.03, 0.01]];
        let rows = [(approach, Some(0)), (bridge, Some(1)), (road, Some(0)), (side, Some(0))];
        for order in [[0, 1, 2, 3], [3, 2, 1, 0], [2, 3, 0, 1]] {
            let ds = levelled(&order.map(|i| rows[i]));
            let route = |joins, from, to| joined(&ds, joins, from, to);
            for joins in [Joins::Ends, Joins::Levels(0)] {
                assert_eq!(route(joins, [0.0, 0.0], [0.03, 0.0]).unwrap().rows.len(), 2, "over the bridge");
                assert!(route(joins, [0.0, 0.0], [0.02, 0.02]).is_err(), "not down from it");
            }
            assert_eq!(route(Joins::Levels(0), [0.03, 0.01], [0.02, 0.02]).unwrap().rows.len(), 2, "a T junction");
            assert!(route(Joins::Ends, [0.03, 0.01], [0.02, 0.02]).is_err(), "only ends join");
        }
        // A ramp from the bridge's vertex to a road that ends beneath it joins the two.
        let ground: &[[f64; 2]] = &[[0.02, 0.0], [0.02, -0.01]];
        let ramp: &[[f64; 2]] = &[[0.02, 0.0], [0.025, 0.005]];
        let rows = [(bridge, Some(1)), (ground, Some(0)), (ramp, Some(1))];
        for order in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
            let down = |ds: &Dataset| joined(ds, Joins::Levels(0), [0.01, 0.0], [0.02, -0.01]).is_ok();
            assert!(down(&levelled(&order.map(|i| rows[i]))), "{order:?}");
            let without: Vec<_> = order.into_iter().filter(|&i| i != 2).map(|i| rows[i]).collect();
            assert!(!down(&levelled(&without)), "{order:?}");
        }
        // A side road at another level doesn't join the road it ends on.
        let ds = levelled(&[(road, Some(0)), (side, Some(1))]);
        assert!(joined(&ds, Joins::Levels(0), [0.03, 0.01], [0.02, 0.02]).is_err());
    }

    /// A grid of streets whose vertices all meet, at mixed levels: every way of joining builds the
    /// same graph on several threads as on one, and the graph kept is for the way asked.
    #[test]
    fn every_way_of_joining_builds_the_same_graph_on_several_threads() {
        let mut lines = Vec::new();
        for i in 0..400i64 {
            let at = |j: i64| if i % 2 == 0 { [j as f64 * 1e-3, i as f64 * 5e-4] } else { [(i - 1) as f64 * 5e-4, j as f64 * 1e-3] };
            let from = i % 7;
            lines.push(((from..from + 40).map(at).collect::<Vec<_>>(), (i % 5 != 0).then_some(i % 3)));
        }
        let ds = levelled(&lines.iter().map(|(l, level)| (l.as_slice(), *level)).collect::<Vec<_>>());
        let rows: Vec<usize> = (0..lines.len()).collect();
        let cache = Mutex::new(None);
        let mut nodes = Vec::new();
        for joins in [Joins::Vertices, Joins::Ends, Joins::Levels(0)] {
            let [one, four] = [1, 4].map(|threads| Network::build_on(&ds, &rows, None, joins, threads).unwrap());
            assert_eq!(one.adj_offsets, four.adj_offsets);
            assert_eq!(one.components, four.components);
            let ends = |n: &Network| n.segs.iter().map(|s| (s.a, s.b, s.line, s.len.to_bits())).collect::<Vec<_>>();
            assert_eq!(ends(&one), ends(&four));
            assert_eq!((one.crossings, one.unlevelled), (four.crossings, four.unlevelled));
            assert_eq!(one.adj_edges.len(), 2 * one.segs.len());
            let kept = network_for(&cache, &ds, &rows, (None, joins)).unwrap();
            assert_eq!(kept.nodes.len(), one.nodes.len());
            nodes.push(one.nodes.len());
        }
        assert!(nodes[0] < nodes[2] && nodes[2] < nodes[1], "{nodes:?}");
    }

    #[test]
    fn the_join_parameters_are_read_or_refused() {
        use serde_json::Value as Json;
        let ds = levelled(&[]);
        let read = |connect, field| Joins::read(&ds, &serde_json::json!({"connect": connect, "levelField": field}));
        assert_eq!(Joins::read(&ds, &serde_json::json!({})), Ok(Joins::Vertices));
        assert_eq!(read(Json::Null, " ".into()), Ok(Joins::Vertices));
        assert_eq!(read("line ENDS".into(), "".into()), Ok(Joins::Ends));
        assert_eq!(read("Any vertex".into(), "level".into()), Ok(Joins::Levels(0)));
        let bad: [(Json, Json); 5] = [
            ("nowhere".into(), "".into()),
            ("".into(), "gone".into()),
            ("Line ends".into(), "level".into()),
            (true.into(), "".into()),
            ("".into(), 5.into()),
        ];
        for (connect, field) in bad {
            assert!(read(connect.clone(), field.clone()).is_err(), "{connect} {field}");
        }
    }

    #[test]
    fn parallel_network_build_matches_single_threaded_bit_for_bit() {
        // Above BUILD_PARALLEL_MIN_ROWS (256) so multi-threaded chunked build runs.
        let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![Field::new("cost", FieldType::Double)]);
        for i in 0..320usize {
            let x = -90.0 + (i % 20) as f64 * 0.005;
            let y = 35.0 + (i / 20) as f64 * 0.005;
            let geom = if i == 17 {
                // Invalid coordinate segment to verify skipped_segments parity.
                Geometry::Line(vec![vec![Coord::new(x, y), Coord::new(f64::NAN, y)]])
            } else {
                Geometry::Line(vec![vec![Coord::new(x, y), Coord::new(x + 0.005, y), Coord::new(x + 0.005, y + 0.005)]])
            };
            let weight = if i == 42 {
                1e306 // overflows segment cost
            } else if i % 3 == 0 {
                0.75
            } else {
                1.5
            };
            ds.push(Some(geom), vec![Value::Float(weight)]);
        }
        let rows: Vec<usize> = (0..ds.features.len()).collect();
        let one = Network::build_on(&ds, &rows, Some(0), Joins::Vertices, 1).unwrap();
        let four = Network::build_on(&ds, &rows, Some(0), Joins::Vertices, 4).unwrap();

        assert_eq!(one.nodes.len(), four.nodes.len());
        assert!(one.nodes.iter().zip(&four.nodes).all(|(a, b)| a.x.to_bits() == b.x.to_bits() && a.y.to_bits() == b.y.to_bits()));
        assert_eq!(one.adj_offsets, four.adj_offsets);
        assert_eq!(one.adj_edges.len(), four.adj_edges.len());
        assert!(
            one.adj_edges.iter().zip(&four.adj_edges).all(|(a, b)| a.to == b.to && a.seg == b.seg && a.cost.to_bits() == b.cost.to_bits())
        );
        assert_eq!(one.segs.len(), four.segs.len());
        assert!(
            one.segs
                .iter()
                .zip(&four.segs)
                .all(|(a, b)| a.a == b.a && a.b == b.b && a.line == b.line && a.len.to_bits() == b.len.to_bits())
        );
        assert_eq!(one.lines.len(), four.lines.len());
        assert_eq!((one.skipped_segments, one.overflowing), (four.skipped_segments, four.overflowing));
        assert_eq!(one.skipped_segments, 1);
        assert_eq!(one.overflowing, 1);
    }

    #[test]
    fn route_breaks_exact_ties_in_source_order_and_never_caches_cancelled_build() {
        let mut ds = Dataset::new("diamond", GeometryType::Polyline, vec![]);
        // Exact north/south symmetric diamond around the equator: row 0 north, row 1 south.
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(0.01, 0.01), Coord::new(0.02, 0.0)]])), vec![]);
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(0.01, -0.01), Coord::new(0.02, 0.0)]])), vec![]);

        let cache = Mutex::new(None);
        for look in 1..=3u64 {
            let control = crate::control::Control::cancelled_at_look(look);
            let res = crate::run_under("Route", &control, || {
                shortest_route_with(&cache, &ds, &[0, 1], Coord::new(0.0, 0.0), Coord::new(0.02, 0.0), None, 50.0)
            });
            assert!(res.is_err(), "look {look} should cancel: {res:?}");
            assert!(cache.lock().unwrap().is_none(), "cancelled build must never publish a cached graph (look {look})");
        }
        let r_forward = shortest_route_with(&cache, &ds, &[0, 1], Coord::new(0.0, 0.0), Coord::new(0.02, 0.0), None, 50.0).unwrap();
        assert_eq!(r_forward.rows, vec![0], "source-order tie break chooses row 0 first");
        assert!(cache.lock().unwrap().is_some(), "completed build populates cache");

        let r_reversed = shortest_route_with(&cache, &ds, &[1, 0], Coord::new(0.0, 0.0), Coord::new(0.02, 0.0), None, 50.0).unwrap();
        assert_eq!(r_reversed.rows, vec![1], "reversed source order chooses row 1 first");
        assert_eq!(r_forward.cost.to_bits(), r_reversed.cost.to_bits());
        assert_eq!(r_forward.length_m.to_bits(), r_reversed.length_m.to_bits());
    }

    #[test]
    fn parallel_build_bounds_chunk_memory_and_refuses_hostile_polylines_like_serial() {
        // 300 rows of 200-segment polylines (60,000 segments total), plus one 5,000-segment row
        // larger than a small chunk budget to exercise both bounded chunk splitting and direct
        // folding of single giant rows.
        let mut ds = Dataset::new("hostile", GeometryType::Polyline, vec![]);
        for i in 0..300usize {
            let y = 35.0 + (i as f64) * 0.001;
            let n_segs = if i == 100 { 5_000 } else { 200 };
            let pts: Vec<Coord> = (0..=n_segs).map(|k| Coord::new(-90.0 + (k as f64) * 0.0001, y)).collect();
            ds.push(Some(Geometry::Line(vec![pts])), vec![]);
        }
        let rows: Vec<usize> = (0..ds.features.len()).collect();

        // When the limit is below total segments, both serial and parallel refuse with the same error.
        let limit = 10_000;
        let serial_err = Network::build_with_limits(&ds, &rows, None, Joins::Vertices, 1, limit, 4_000).err().unwrap();
        let parallel_err = Network::build_with_limits(&ds, &rows, None, Joins::Vertices, 4, limit, 4_000).err().unwrap();
        assert!(serial_err.contains("too large"), "{serial_err}");
        assert!(parallel_err.contains("too large"), "{parallel_err}");

        // Shared segment counter stops batch preparation before preparing all 64 batches in a chunk.
        let to = ds.lonlat_conversion().unwrap();
        let shared = AtomicUsize::new(0);
        let prepared = prepare_batch(&ds, &to, &rows[..64], Travel::default(), &shared, limit).unwrap();
        let prepared_segs: usize = prepared.iter().map(|r| r.segs.len()).sum();
        assert!(prepared_segs <= limit + PREPARED_SEG_FLUSH, "prepared {prepared_segs} segments past limit {limit}");

        // Right at the exact segment total, multi-chunk parallel build matches serial bit-for-bit.
        let total_segs = 299 * 200 + 5_000;
        let one = Network::build_with_limits(&ds, &rows, None, Joins::Vertices, 1, total_segs, 4_000).unwrap();
        let four = Network::build_with_limits(&ds, &rows, None, Joins::Vertices, 4, total_segs, 4_000).unwrap();
        assert_eq!(one.segs.len(), total_segs);
        assert_eq!(one.adj_offsets, four.adj_offsets);
        assert_eq!(one.segs.len(), four.segs.len());
        assert!(
            one.adj_edges.iter().zip(&four.adj_edges).all(|(a, b)| a.to == b.to && a.seg == b.seg && a.cost.to_bits() == b.cost.to_bits())
        );
    }

    #[test]
    fn over_cap_graph_rebuilds_without_retaining_and_dead_cache_purges_with_dataset() {
        let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![]);
        for i in 0..40usize {
            let x = -90.0 + (i as f64) * 0.01;
            ds.push(Some(Geometry::Line(vec![vec![Coord::new(x, 35.0), Coord::new(x + 0.01, 35.0)]])), vec![]);
        }
        let rows: Vec<usize> = (0..ds.features.len()).collect();
        let cache = Mutex::new(None);
        let mut builds = 0usize;
        // Over-cap graph is not retained in the cache, so a second call rebuilds it cleanly.
        let first = network_keyed_with_cap(&cache, &ds, &rows, (None, Joins::Vertices), 1, || {
            builds += 1;
            Network::build(&ds, &rows, None, Joins::Vertices)
        })
        .unwrap();
        assert_eq!(builds, 1);
        assert!(cache.lock().unwrap().is_none(), "graph larger than cap must not stay cached");
        let second = network_keyed_with_cap(&cache, &ds, &rows, (None, Joins::Vertices), 1, || {
            builds += 1;
            Network::build(&ds, &rows, None, Joins::Vertices)
        })
        .unwrap();
        assert_eq!(builds, 2);
        assert!(!Arc::ptr_eq(&first, &second));

        // Within cap, the cached graph is dropped by purge_dead_cache_in once its owning dataset drops.
        let local_cache = Mutex::new(None);
        let weak_graph = {
            let mut owned = Dataset::new("owned", GeometryType::Polyline, vec![]);
            owned.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(0.01, 0.0)]])), vec![]);
            let g = network_for(&local_cache, &owned, &[0], (None, Joins::Vertices)).unwrap();
            let weak = Arc::downgrade(&g);
            drop(g);
            purge_dead_cache_in(&local_cache);
            assert!(weak.upgrade().is_some(), "cache stays live while dataset still exists");
            weak
        };
        purge_dead_cache_in(&local_cache);
        assert!(weak_graph.upgrade().is_none(), "cache must drop once its owning dataset drops");
    }

    #[test]
    fn segment_index_matches_full_scan_including_ties_and_antimeridian() {
        let mut ds = Dataset::new("grid", GeometryType::Polyline, vec![]);
        for i in 0..60usize {
            let y = -10.0 + (i as f64) * 0.2;
            ds.push(Some(Geometry::Line(vec![vec![Coord::new(-5.0, y), Coord::new(5.0, y)]])), vec![]);
        }
        // Symmetric tie around (0.0, 0.1), a near-edge non-wrapping segment (hits SegIndex::query),
        // and an antimeridian-crossing segment (hits wrapped fallback).
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(179.0, 1.0), Coord::new(179.5, 1.0)]])), vec![]);
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(179.9, 1.0), Coord::new(-179.9, 1.0)]])), vec![]);
        let rows: Vec<usize> = (0..ds.features.len()).collect();
        let net = Network::build(&ds, &rows, None, Joins::Vertices).unwrap();
        for probe in
            [Coord::new(0.0, 0.1), Coord::new(2.5, -4.3), Coord::new(178.9, 1.001), Coord::new(179.95, 1.001), Coord::new(-179.95, 1.001)]
        {
            let indexed = nearest_segment(&net, probe, Some(50_000.0), false).unwrap();
            let full = nearest_segment(&net, probe, None, false).unwrap();
            assert_eq!(indexed.map(|r| r.0), full.map(|r| r.0), "probe {probe:?}");
        }
    }
}
