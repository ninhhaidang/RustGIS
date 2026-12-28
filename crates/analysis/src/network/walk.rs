//! The walking network: junctions joined by the stretches of street between them, and searches
//! over it.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use rustgis_data::osm::streets::{Streets, WALK};
use rustgis_data::{DataError, Result};
use rustgis_geom::{Coord, Extent, wgs84_distance_m};

/// No node or edge.
const NONE: u32 = u32::MAX;
/// The side of a cell of the index streets are found in, in degrees (about 80 m north to south).
const CELL_DEG: f64 = 0.0007;
/// The most cells the index holds: an extract larger than a state gets larger cells.
const MAX_CELLS: f64 = 4e6;

/// A stretch of street between two junctions.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Edge {
    from: u32,
    to: u32,
    metres: f32,
    /// Its vertices in [`Walk::shape`], both ends included.
    first: u32,
    count: u32,
    /// Bit 0: open from `from` to `to`; bit 1: open back.
    open: u8,
    steps: bool,
    /// Its direction as it leaves its start and as it arrives at its end, in 256ths of a turn.
    leaves: u8,
    arrives: u8,
    /// The piece of private drives it belongs to, for those who start or end there, or [`NONE`].
    private: u32,
}

/// An edge as seen from one of its ends.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Arc {
    to: u32,
    edge: u32,
}

/// A place moved onto the network.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Link {
    edge: u32,
    /// Metres along the edge from its start.
    along: f32,
    /// Metres from the place to the edge.
    pub off: f32,
}

/// How fast people walk.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pace {
    pub metres_per_second: f32,
    /// How many times longer a flight of steps takes than level ground.
    pub steps: f32,
    /// How much of the way from a place to its nearest street counts: 1 for all of it, 0 for none.
    pub off_street: f32,
    /// Seconds waited at a crossing with signals.
    pub signals: f32,
    /// Seconds lost for each degree turned where streets meet.
    pub turns: f32,
}

impl Pace {
    /// The seconds from a place to its street.
    fn off(&self, link: &Link) -> f32 {
        link.off * self.off_street / self.metres_per_second
    }

    /// The seconds it takes to pass a junction, arriving in one direction and leaving in another.
    fn junction(&self, signals: bool, arrive: Option<u8>, leave: u8) -> f32 {
        let Some(arrive) = arrive else { return 0.0 };
        let degrees = f32::from(arrive.wrapping_sub(leave).cast_signed().unsigned_abs()) * (360.0 / 256.0);
        degrees * self.turns + if signals { self.signals } else { 0.0 }
    }

    fn seconds(&self, edge: &Edge, metres: f32) -> f32 {
        metres / self.metres_per_second * if edge.steps { self.steps } else { 1.0 }
    }
}

/// The walking network.
#[derive(Clone, Debug, Default)]
pub struct Walk {
    /// Whether walkers wait for signals at each node.
    signals: Vec<bool>,
    /// Only junctions touching private drives need a second search label.
    /// Keep them in node order so ties in the priority queue stay unchanged.
    private_nodes: Vec<u32>,
    first: Vec<u32>,
    arcs: Vec<Arc>,
    edges: Vec<Edge>,
    shape: Vec<(i32, i32)>,
    index: Index,
    /// Stretches left out as part of a piece of network cut off from the rest.
    pub islands: u64,
}

/// Which edges pass through each cell of a grid.
#[derive(Clone, Debug, Default)]
struct Index {
    x0: f64,
    y0: f64,
    cell: f64,
    columns: usize,
    rows: usize,
    first: Vec<u32>,
    edges: Vec<u32>,
}

fn degrees(p: (i32, i32)) -> Coord {
    Coord::new(f64::from(p.0) * 1e-7, f64::from(p.1) * 1e-7)
}

/// Metres in a degree of longitude and of latitude near a place, on the WGS 84 ellipsoid: exact
/// enough over a street's length, and many times faster than a geodesic.
fn scale(latitude: f64) -> (f64, f64) {
    const E2: f64 = 0.006_694_379_990_14;
    const A: f64 = 6_378_137.0;
    let s2 = latitude.to_radians().sin().powi(2);
    let w = (1.0 - E2 * s2).sqrt();
    let per = std::f64::consts::PI / 180.0;
    (A * latitude.to_radians().cos() / w * per, A * (1.0 - E2) / (w * w * w) * per)
}

impl Walk {
    /// Builds the walking network from streets, leaving out pieces of fewer than `min_piece`
    /// junctions that nothing joins to the rest: a place moved onto one would reach nowhere.
    pub fn new(streets: &Streets, min_piece: usize) -> Result<Walk> {
        Self::split(streets)?.finish(min_piece)
    }

    /// Releases the source streets before allocating components, adjacency and the spatial index.
    pub fn from_streets(streets: Streets, min_piece: usize) -> Result<Walk> {
        let walk = Self::split(&streets)?;
        drop(streets);
        walk.finish(min_piece)
    }

    fn split(streets: &Streets) -> Result<Walk> {
        let mut node_of = vec![NONE; streets.nodes.len()];
        let mut walk = Walk::default();
        for (i, way) in streets.ways.iter().enumerate() {
            if i.is_multiple_of(4096) {
                crate::control::check()?;
            }
            let open = u8::from(way.forward & WALK != 0) | u8::from(way.backward & WALK != 0) << 1;
            if open == 0 {
                continue;
            }
            let refs = streets.refs(way);
            let mut start = 0;
            for k in 1..refs.len() {
                let Some(&at) = refs.get(k) else { break };
                if k + 1 < refs.len() && !streets.is_junction(at) {
                    continue;
                }
                let first = u32::try_from(walk.shape.len()).map_err(|_| too_large())?;
                let mut metres = 0.0;
                let mut last: Option<Coord> = None;
                for &r in refs.get(start..=k).unwrap_or(&[]) {
                    let Some(&place) = streets.nodes.get(r as usize) else { continue };
                    let c = degrees(place);
                    metres += last.map_or(0.0, |l| wgs84_distance_m(l, c));
                    last = Some(c);
                    walk.shape.push(place);
                }
                let count = u32::try_from(walk.shape.len()).map_err(|_| too_large())? - first;
                let mut node = |r: Option<&u32>| -> Option<u32> {
                    let r = *r? as usize;
                    let slot = node_of.get_mut(r)?;
                    if *slot == NONE {
                        streets.nodes.get(r)?;
                        *slot = walk.signals.len() as u32;
                        walk.signals.push(streets.has_signals(r as u32));
                    }
                    Some(*slot)
                };
                if let (Some(from), Some(to)) = (node(refs.get(start)), node(Some(&at))) {
                    let shape = walk.shape.get(first as usize..).unwrap_or(&[]);
                    let (leaves, arrives) = (direction(shape.first(), shape.get(1)), direction(shape.iter().nth_back(1), shape.last()));
                    let private = if way.private & WALK != 0 { 0 } else { NONE };
                    let metres = metres as f32;
                    walk.edges.push(Edge { from, to, metres, first, count, open, steps: way.steps, leaves, arrives, private });
                }
                start = k;
            }
        }
        Ok(walk)
    }

    fn finish(mut self, min_piece: usize) -> Result<Walk> {
        self.drop_islands(min_piece)?;
        if self.edges.is_empty() {
            return Err(DataError::Format("the extract has no streets to walk on".into()));
        }
        self.shape.shrink_to_fit();
        self.edges.shrink_to_fit();
        self.join();
        self.index = Index::new(&self)?;
        Ok(self)
    }

    /// For each node, one node that stands for the piece it is joined to by the edges `along` keeps.
    fn pieces(&self, along: impl Fn(&Edge) -> bool) -> Vec<u32> {
        let mut parent: Vec<u32> = (0..self.signals.len() as u32).collect();
        fn root(parent: &mut [u32], mut n: u32) -> u32 {
            while let Some(&p) = parent.get(n as usize) {
                if p == n {
                    break;
                }
                let up = parent.get(p as usize).copied().unwrap_or(p);
                if let Some(slot) = parent.get_mut(n as usize) {
                    *slot = up;
                }
                n = up;
            }
            n
        }
        for e in self.edges.iter().filter(|e| along(e)) {
            let (a, b) = (root(&mut parent, e.from), root(&mut parent, e.to));
            if let Some(slot) = parent.get_mut(a.max(b) as usize) {
                *slot = a.min(b);
            }
        }
        (0..self.signals.len() as u32).map(|n| root(&mut parent, n)).collect()
    }

    /// Leaves out the edges of pieces with fewer than `min` junctions, the largest piece aside, and
    /// numbers the pieces of private drives.
    fn drop_islands(&mut self, min: usize) -> Result<()> {
        let pieces = self.pieces(|_| true);
        crate::control::check()?;
        // How many junctions each piece has, and the largest.
        let sizes = |pieces: &[u32]| {
            let mut size = vec![0usize; pieces.len()];
            for &n in pieces {
                if let Some(s) = size.get_mut(n as usize) {
                    *s += 1;
                }
            }
            let largest = (0..size.len()).max_by_key(|n| (size.get(*n), std::cmp::Reverse(*n)));
            (size, largest)
        };
        let (size, largest) = sizes(&pieces);
        let before = self.edges.len();
        self.edges.retain(|e| {
            let piece = pieces.get(e.from as usize).map(|p| *p as usize);
            piece == largest || piece.and_then(|p| size.get(p)).is_some_and(|s| *s >= min)
        });
        self.islands = (before - self.edges.len()) as u64;
        crate::control::check()?;
        drop((pieces, size));
        // Open streets joined to the rest only through private ones (a gated neighbourhood's) are
        // as private as those: people leave from there and come there, and no one passes through.
        let open = self.pieces(|e| e.private == NONE);
        let (_, main) = sizes(&open);
        let mut gated = vec![false; self.signals.len()];
        for n in self.edges.iter().filter(|e| e.private != NONE).flat_map(|e| [e.from, e.to]) {
            if let Some(g) = open.get(n as usize).and_then(|piece| gated.get_mut(*piece as usize)) {
                *g = true;
            }
        }
        for e in self.edges.iter_mut().filter(|e| e.private == NONE) {
            let piece = open.get(e.from as usize).map(|p| *p as usize);
            if piece != main && piece.is_some_and(|p| gated.get(p).copied().unwrap_or(false)) {
                e.private = 0;
            }
        }
        crate::control::check()?;
        drop((open, gated));
        let private = self.pieces(|e| e.private != NONE);
        for e in self.edges.iter_mut().filter(|e| e.private != NONE) {
            e.private = private.get(e.from as usize).copied().unwrap_or(NONE);
            self.private_nodes.extend([e.from, e.to]);
        }
        self.private_nodes.sort_unstable();
        self.private_nodes.dedup();
        self.private_nodes.shrink_to_fit();
        Ok(())
    }

    fn private_slot(&self, node: u32) -> Option<u32> {
        self.private_nodes.binary_search(&node).ok().map(|i| (self.node_count() + i) as u32)
    }

    /// Lists each node's edges.
    fn join(&mut self) {
        let mut first = vec![0u32; self.signals.len() + 1];
        for n in self.edges.iter().flat_map(|e| [e.from, e.to]) {
            if let Some(c) = first.get_mut(n as usize + 1) {
                *c += 1;
            }
        }
        let mut sum = 0;
        for c in &mut first {
            sum += *c;
            *c = sum;
        }
        let mut next = first.clone();
        let mut arcs = vec![Arc { to: NONE, edge: NONE }; self.edges.len() * 2];
        for (i, e) in self.edges.iter().enumerate() {
            for (at, to) in [(e.from, e.to), (e.to, e.from)] {
                if let Some(n) = next.get_mut(at as usize) {
                    if let Some(a) = arcs.get_mut(*n as usize) {
                        *a = Arc { to, edge: i as u32 };
                    }
                    *n += 1;
                }
            }
        }
        (self.first, self.arcs) = (first, arcs);
    }

    pub(super) fn endpoints(&self, link: &Link) -> Option<[u32; 2]> {
        self.edges.get(link.edge as usize).map(|e| [e.from, e.to])
    }

    fn arcs_of(&self, node: u32) -> &[Arc] {
        let n = node as usize;
        match (self.first.get(n), self.first.get(n + 1)) {
            (Some(&a), Some(&b)) => self.arcs.get(a as usize..b as usize).unwrap_or(&[]),
            _ => &[],
        }
    }

    fn shape_of(&self, e: &Edge) -> &[(i32, i32)] {
        self.shape.get(e.first as usize..(e.first + e.count) as usize).unwrap_or(&[])
    }

    pub fn node_count(&self) -> usize {
        self.signals.len()
    }

    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }

    /// Heap bytes held.
    pub fn bytes(&self) -> usize {
        self.signals.capacity()
            + self.private_nodes.capacity() * size_of::<u32>()
            + self.first.capacity() * 4
            + self.arcs.capacity() * size_of::<Arc>()
            + self.edges.capacity() * size_of::<Edge>()
            + self.shape.capacity() * 8
            + (self.index.first.capacity() + self.index.edges.capacity()) * 4
    }

    /// The box the network lies in.
    pub fn extent(&self) -> Extent {
        let mut e = Extent::EMPTY;
        for &p in &self.shape {
            e.expand(degrees(p));
        }
        e
    }

    /// The nearest place on the network to `at`, within `most` metres.
    pub fn link(&self, at: Coord, most: f64) -> Option<Link> {
        if !at.is_finite() || at.y.abs() >= 89.0 {
            return None;
        }
        let (kx, ky) = scale(at.y);
        let ix = &self.index;
        // Rings of cells around the place: a street in ring r + 1 is at least r cells further away than
        // the nearest side of the place's own cell.
        let ring_m = ix.cell * kx.min(ky);
        let (cx, cy) = (((at.x - ix.x0) / ix.cell).floor(), ((at.y - ix.y0) / ix.cell).floor());
        let mut best: Option<(f64, Link)> = None;
        let rings = (most / ring_m).ceil().min(ix.columns.max(ix.rows) as f64 + 1.0) as i64 + 1;
        // Too far outside the network for any ring to touch it.
        let far = rings as f64;
        if cx < -far || cy < -far || cx > ix.columns as f64 + far || cy > ix.rows as f64 + far {
            return None;
        }
        let side = |v: f64, c: f64| (v - c).min(c + 1.0 - v).max(0.0) * ring_m;
        let own = side((at.x - ix.x0) / ix.cell, cx).min(side((at.y - ix.y0) / ix.cell, cy));
        let (cx, cy) = (cx as i64, cy as i64);
        for r in 0..=rings {
            if r > 0 && best.as_ref().is_some_and(|(d, _)| *d <= (r - 1) as f64 * ring_m + own) {
                break;
            }
            for y in cy - r..=cy + r {
                let edge_row = y == cy - r || y == cy + r;
                let step = if edge_row || r == 0 { 1 } else { 2 * r };
                let mut x = cx - r;
                while x <= cx + r {
                    for &e in ix.at(x, y) {
                        let Some(edge) = self.edges.get(e as usize) else { continue };
                        let (d, along) = self.nearest_on(edge, at, kx, ky);
                        // Ties go to the edge read first, whatever order the cells list them in.
                        if d <= most && best.as_ref().is_none_or(|(b, l)| d < *b || (d == *b && e < l.edge)) {
                            best = Some((d, Link { edge: e, along: along as f32, off: d as f32 }));
                        }
                    }
                    x += step;
                }
            }
        }
        best.map(|(_, l)| l)
    }

    /// How far an edge passes from a place, in metres, and how far along the edge that is.
    fn nearest_on(&self, edge: &Edge, at: Coord, kx: f64, ky: f64) -> (f64, f64) {
        let mut best = (f64::INFINITY, 0.0);
        let mut along = 0.0;
        for w in self.shape_of(edge).windows(2) {
            let &[a, b] = w else { continue };
            let (a, b) = (degrees(a), degrees(b));
            let (ax, ay) = ((a.x - at.x) * kx, (a.y - at.y) * ky);
            let (dx, dy) = ((b.x - a.x) * kx, (b.y - a.y) * ky);
            let len2 = dx * dx + dy * dy;
            let t = if len2 > 0.0 { (-(ax * dx + ay * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
            let d = (ax + t * dx).hypot(ay + t * dy);
            if d < best.0 {
                best = (d, along + t * len2.sqrt());
            }
            along += len2.sqrt();
        }
        // Measured on the plane here and on the ellipsoid in `metres`: brought to one scale.
        if along > 0.0 {
            best.1 = (best.1 / along * f64::from(edge.metres)).min(f64::from(edge.metres));
        }
        best
    }

    /// Calls `each` with the ends of every piece of street the last search reached, and when each
    /// end is reached at the soonest.
    pub fn reached(&self, search: &Search, pace: Pace, mut each: impl FnMut(Coord, f32, Coord, f32)) {
        for (i, e) in self.edges.iter().enumerate() {
            let (a, b) = (search.soonest(self, e.from), search.soonest(self, e.to));
            let own = search.seeds_on(i as u32);
            if a.is_infinite() && b.is_infinite() && own.is_empty() {
                continue;
            }
            let shape = self.shape_of(e);
            let total: f64 = shape.windows(2).map(|w| if let &[p, q] = w { flat_m(p, q) } else { 0.0 }).sum();
            let ratio = if total > 0.0 { f64::from(e.metres) / total } else { 0.0 };
            // Emit each reachable interval independently. Surface takes their minimum,
            // so opposite fronts cannot bridge an unreachable gap.
            let mut emit = |start: f32, time: f32, until: f32, forward: bool| {
                let speed = 1.0 / pace.seconds(e, 1.0);
                if !time.is_finite() || until <= time || e.metres <= 0.0 {
                    return;
                }
                let length = (until - time) * speed;
                let (lo, hi) = if forward { (start, (start + length).min(e.metres)) } else { ((start - length).max(0.0), start) };
                let mut along = 0.0;
                for w in shape.windows(2) {
                    let &[p, q] = w else { continue };
                    let next = along + flat_m(p, q) * ratio;
                    let x = along.max(f64::from(lo));
                    let y = next.min(f64::from(hi));
                    if x < y {
                        let (p, q) = (degrees(p), degrees(q));
                        let point = |at: f64| {
                            let r = (at - along) / (next - along);
                            Coord::new(p.x + r * (q.x - p.x), p.y + r * (q.y - p.y))
                        };
                        let at = |d: f64| time + pace.seconds(e, (d as f32 - start).abs());
                        each(point(x), at(x), point(y), at(y));
                    }
                    along = next;
                }
            };
            for (forward, node, heading, start) in [(true, e.from, e.leaves, 0.0), (false, e.to, e.arrives.wrapping_add(128), e.metres)] {
                if e.open & (if forward != search.back { 1 } else { 2 }) == 0 {
                    continue;
                }
                let signals = self.signals.get(node as usize).copied().unwrap_or(false);
                let private = if e.private == NONE { None } else { self.private_slot(node) };
                for slot in [Some(node), private].into_iter().flatten() {
                    for l in search.arrivals(slot) {
                        emit(start, l.time + pace.junction(signals, l.heading, heading), l.until, forward);
                    }
                }
                for (_, seed) in own {
                    emit(seed.link.along, seed.time + pace.off(&seed.link), seed.until, forward)
                }
            }
        }
    }
}

/// The direction from one place to another, in 256ths of a turn.
fn direction(a: Option<&(i32, i32)>, b: Option<&(i32, i32)>) -> u8 {
    let (Some(a), Some(b)) = (a.map(|a| degrees(*a)), b.map(|b| degrees(*b))) else { return 0 };
    let (kx, ky) = scale(a.y);
    let turn = ((b.x - a.x) * kx).atan2((b.y - a.y) * ky) / std::f64::consts::TAU;
    (turn.rem_euclid(1.0) * 256.0) as u8
}

/// Metres between two places a street's length apart.
fn flat_m(a: (i32, i32), b: (i32, i32)) -> f64 {
    let (a, b) = (degrees(a), degrees(b));
    let (kx, ky) = scale((a.y + b.y) / 2.0);
    ((b.x - a.x) * kx).hypot((b.y - a.y) * ky)
}

fn too_large() -> DataError {
    DataError::Format("the extract holds more streets than fit: read an area of it, or a smaller extract".into())
}

impl Index {
    fn new(walk: &Walk) -> Result<Index> {
        let mut e = Extent::EMPTY;
        for edge in &walk.edges {
            for &p in walk.shape_of(edge) {
                e.expand(degrees(p));
            }
        }
        let cell = CELL_DEG.max((e.width() * e.height() / MAX_CELLS).sqrt()).max(e.width().max(e.height()) / MAX_CELLS);
        let mut ix = Index { x0: e.min_x, y0: e.min_y, cell, ..Default::default() };
        ix.columns = (e.width() / cell) as usize + 1;
        ix.rows = (e.height() / cell) as usize + 1;
        // Count each edge once per cell, keeping only one edge's cells in scratch.
        let mut cells = Vec::new();
        ix.first = vec![0; ix.columns * ix.rows + 1];
        for (i, edge) in walk.edges.iter().enumerate() {
            if i.is_multiple_of(4096) {
                crate::control::check()?;
            }
            ix.cells(walk.shape_of(edge), &mut cells)?;
            for &c in &cells {
                let count = ix.first.get_mut(c).ok_or_else(too_large)?;
                *count = count.checked_add(1).ok_or_else(too_large)?;
            }
        }
        // Prefix sums are end offsets. Fill backwards to turn them into start offsets
        // while preserving ascending edge order in every cell.
        let mut sum = 0u32;
        for end in &mut ix.first {
            sum = sum.checked_add(*end).ok_or_else(too_large)?;
            *end = sum;
        }
        let max_postings = if cfg!(target_arch = "wasm32") { 32_000_000 } else { rustgis_data::memory::planned(1_000_000, 250_000_000, 8) };
        if sum as usize > max_postings {
            return Err(too_large());
        }
        ix.edges = vec![0; sum as usize];
        for (i, edge) in walk.edges.iter().enumerate().rev() {
            if i.is_multiple_of(4096) {
                crate::control::check()?;
            }
            ix.cells(walk.shape_of(edge), &mut cells)?;
            for &c in &cells {
                let end = ix.first.get_mut(c).ok_or_else(too_large)?;
                *end = end.checked_sub(1).ok_or_else(too_large)?;
                *ix.edges.get_mut(*end as usize).ok_or_else(too_large)? = i as u32;
            }
        }
        Ok(ix)
    }

    fn cells(&self, shape: &[(i32, i32)], cells: &mut Vec<usize>) -> Result<()> {
        cells.clear();
        let column = |x: f64| (((x - self.x0) / self.cell) as usize).min(self.columns - 1);
        let row = |y: f64| (((y - self.y0) / self.cell) as usize).min(self.rows - 1);
        for w in shape.windows(2) {
            let &[a, b] = w else { continue };
            let (a, b) = (degrees(a), degrees(b));
            for y in row(a.y.min(b.y))..=row(a.y.max(b.y)) {
                for x in column(a.x.min(b.x))..=column(a.x.max(b.x)) {
                    if cells.len().is_multiple_of(65536) && !cells.is_empty() {
                        crate::control::check()?;
                        // A malformed way can cross the whole grid over and over.
                        // Bound scratch even if every segment covers the same cells.
                        if cells.len() > self.first.len().saturating_mul(2) {
                            cells.sort_unstable();
                            cells.dedup();
                        }
                    }
                    cells.push(y * self.columns + x);
                }
            }
        }
        cells.sort_unstable();
        cells.dedup();
        Ok(())
    }

    fn at(&self, x: i64, y: i64) -> &[u32] {
        if x < 0 || y < 0 || x >= self.columns as i64 || y >= self.rows as i64 {
            return &[];
        }
        let c = y as usize * self.columns + x as usize;
        match (self.first.get(c), self.first.get(c + 1)) {
            (Some(&a), Some(&b)) => self.edges.get(a as usize..b as usize).unwrap_or(&[]),
            _ => &[],
        }
    }
}

/// A place a search starts from.
#[derive(Clone, Copy, Debug)]
pub struct Seed {
    pub link: Link,
    /// When walking starts there, in seconds.
    pub time: f32,
    /// When walking from there must have ended.
    pub until: f32,
}

/// How a node is reached.
#[derive(Clone, Copy, Debug)]
struct Label {
    home: u32,
    /// When, and until when the walk may go on.
    time: f32,
    until: f32,
    /// In which direction, in 256ths of a turn; meaningless for a walk that starts there.
    heading: Option<u8>,
}

const UNREACHED: Label = Label { home: NONE, time: f32::INFINITY, until: 0.0, heading: None };

/// A search's state, reused from one to the next: each clears only what the last one reached.
pub struct Search {
    /// One label per node for walking freely, then one per junction on private drives,
    /// which can't be left again. The second kind come after all of the first.
    labels: Vec<Label>,
    nodes: u32,
    touched: Vec<u32>,
    heap: BinaryHeap<Reverse<u64>>,
    /// The seeds, by edge.
    seeds: Vec<(u32, Seed)>,
    // Only nodes with competing deadlines or private access need more than one label.
    extra: std::collections::HashMap<u32, Vec<Label>>,
    added: usize,
    /// Whether the last search walked against the network ([`Search::run`]).
    back: bool,
}

impl Search {
    pub fn new(walk: &Walk) -> Search {
        let nodes = walk.signals.len();
        Search {
            labels: vec![UNREACHED; nodes + walk.private_nodes.len()],
            nodes: nodes as u32,
            touched: Vec::new(),
            heap: BinaryHeap::new(),
            seeds: Vec::new(),
            extra: Default::default(),
            added: 0,
            back: false,
        }
    }

    fn extra_limit(slots: usize) -> usize {
        slots.saturating_mul(4).max(4096)
    }

    /// Include private slots, touched indices and heap entries. Extra labels can
    /// occupy a sparse hash table (one vector per slot). Allow for buckets and
    /// the initial four-label allocation per vector, then doubling on growth.
    pub fn bytes(walk: &Walk) -> usize {
        let slots = walk.node_count().saturating_add(walk.private_nodes.len());
        let base = slots.saturating_mul(size_of::<Label>() + 12 + 96 + 4 * size_of::<Label>());
        base.saturating_add(Self::extra_limit(slots).saturating_mul(2 * size_of::<Label>() + 16))
    }

    fn label(&self, slot: u32) -> Label {
        self.labels.get(slot as usize).copied().unwrap_or(UNREACHED)
    }

    /// When a node is reached either way; infinite when it isn't.
    fn soonest(&self, walk: &Walk, node: u32) -> f32 {
        let free = self.label(node).time;
        walk.private_slot(node).map_or(free, |slot| free.min(self.label(slot).time))
    }

    fn arrivals(&self, slot: u32) -> impl Iterator<Item = Label> + '_ {
        std::iter::once(self.label(slot)).chain(self.extra.get(&slot).into_iter().flatten().copied())
    }

    fn improve(&mut self, slot: u32, time: f32, until: f32, heading: Option<u8>, home: u32) -> Result<()> {
        if time > until {
            return Ok(());
        }
        let candidate = Label { time, until, heading, home };
        let dominates = |a: Label, b: Label| a.time <= b.time && a.until >= b.until && (a.home == b.home || b.home == NONE);
        let max_added = Self::extra_limit(self.labels.len());
        let Some(first) = self.labels.get_mut(slot as usize) else { return Ok(()) };
        if dominates(*first, candidate) {
            return Ok(());
        }
        if first.time.is_infinite() {
            self.touched.push(slot);
            *first = candidate;
        } else if dominates(candidate, *first) {
            *first = candidate;
        } else {
            let others = self.extra.entry(slot).or_default();
            if others.iter().any(|&l| dominates(l, candidate)) {
                return Ok(());
            }
            if self.added >= max_added {
                return Err(too_large());
            }
            self.added += 1;
            others.retain(|&l| !dominates(candidate, l));
            if time < first.time { others.push(std::mem::replace(first, candidate)) } else { others.push(candidate) }
        }
        self.heap.push(Reverse(u64::from(time.to_bits()) << 32 | u64::from(slot)));
        Ok(())
    }

    /// Walks from every seed at once until `limit`; `back` walks the network against its one-way
    /// paths, for the time *to* a place instead of from it.
    ///
    /// Later arrivals can walk on when their budget expires later. Turn penalties
    /// are evaluated along the chosen route, without optimizing over headings.
    pub fn run(&mut self, walk: &Walk, seeds: &[Seed], pace: Pace, limit: f32, back: bool) -> Result<()> {
        crate::control::check()?;
        self.back = back;
        for n in self.touched.drain(..) {
            if let Some(l) = self.labels.get_mut(n as usize) {
                *l = UNREACHED;
            }
        }
        self.heap.clear();
        self.seeds.clear();
        self.seeds.extend(seeds.iter().map(|s| (s.link.edge, Seed { time: s.time.max(0.0), ..*s })));
        self.seeds.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.time.total_cmp(&b.1.time)));
        self.extra.clear();
        self.added = 0;
        let (ahead, behind) = if back { (2, 1) } else { (1, 2) };
        for i in 0..self.seeds.len() {
            let Some(&(e, s)) = self.seeds.get(i) else { break };
            let Some(edge) = walk.edges.get(e as usize) else { continue };
            let start = s.time + pace.off(&s.link);
            // At the endpoint itself no part of the edge is traversed. Its
            // direction and heading must not prevent taking another street.
            let remaining = edge.metres - s.link.along;
            if remaining == 0.0 || edge.open & ahead != 0 {
                self.improve(
                    edge.to,
                    start + pace.seconds(edge, remaining),
                    s.until,
                    (remaining > 0.0).then_some(edge.arrives),
                    edge.private,
                )?;
            }
            if s.link.along == 0.0 || edge.open & behind != 0 {
                self.improve(
                    edge.from,
                    start + pace.seconds(edge, s.link.along),
                    s.until,
                    (s.link.along > 0.0).then_some(edge.leaves.wrapping_add(128)),
                    edge.private,
                )?;
            }
        }
        let mut popped = 0usize;
        while let Some(Reverse(next)) = self.heap.pop() {
            popped += 1;
            let (t, slot) = (f32::from_bits((next >> 32) as u32), next as u32);
            if popped.is_multiple_of(1024) {
                crate::control::check()?;
            }
            if t > limit {
                break;
            }
            let locked = slot >= self.nodes;
            let node = if locked {
                let Some(&node) = walk.private_nodes.get((slot - self.nodes) as usize) else {
                    continue;
                };
                node
            } else {
                slot
            };
            let signals = walk.signals.get(node as usize).copied().unwrap_or(false);
            for k in 0..=self.extra.get(&slot).map_or(0, Vec::len) {
                let label = if k == 0 {
                    self.label(slot)
                } else if let Some(&l) = self.extra.get(&slot).and_then(|v| v.get(k - 1)) {
                    l
                } else {
                    continue;
                };
                if label.time != t {
                    continue;
                }
                for arc in walk.arcs_of(node) {
                    let Some(e) = walk.edges.get(arc.edge as usize) else { continue };
                    // An edge from a node to itself leads nowhere.
                    if e.from == e.to || (locked && e.private == NONE) {
                        continue;
                    }
                    let along = e.from == node;
                    if e.open & (if along { ahead } else { behind }) == 0 {
                        continue;
                    }
                    let (leave, arrive) =
                        if along { (e.leaves, e.arrives) } else { (e.arrives.wrapping_add(128), e.leaves.wrapping_add(128)) };
                    let time = t + pace.junction(signals, label.heading, leave) + pace.seconds(e, e.metres);
                    let to = if locked || (e.private != NONE && e.private != label.home) {
                        let Some(slot) = walk.private_slot(arc.to) else {
                            continue;
                        };
                        slot
                    } else {
                        arc.to
                    };
                    self.improve(to, time, label.until, Some(arrive), if locked { NONE } else { label.home })?;
                }
            }
        }
        Ok(())
    }

    /// Any reachable place is on an edge touching one of these nodes. Include
    /// seed edges even when the budget runs out before either end is reached.
    pub(super) fn candidate_nodes<'a>(&'a self, walk: &'a Walk) -> impl Iterator<Item = u32> + 'a {
        let reached = self
            .touched
            .iter()
            .filter_map(|&slot| if slot < self.nodes { Some(slot) } else { walk.private_nodes.get((slot - self.nodes) as usize).copied() });
        reached.chain(self.seeds.iter().filter_map(|(_, s)| walk.endpoints(&s.link)).flatten())
    }

    fn seeds_on(&self, edge: u32) -> &[(u32, Seed)] {
        let a = self.seeds.partition_point(|s| s.0 < edge);
        let b = self.seeds.partition_point(|s| s.0 <= edge);
        self.seeds.get(a..b).unwrap_or(&[])
    }

    /// When a place along an edge is reached, from either end or a seed on the edge itself.
    fn on(&self, walk: &Walk, edge: &Edge, index: u32, along: f32, pace: Pace, off: f32) -> f32 {
        // Walked from the edge's start, and from its end.
        let (ahead, behind) = if self.back { (2, 1) } else { (1, 2) };
        let mut best = f32::INFINITY;
        for (bit, node, leave, metres) in
            [(ahead, edge.from, edge.leaves, along), (behind, edge.to, edge.arrives.wrapping_add(128), edge.metres - along)]
        {
            let private = if edge.private == NONE { None } else { walk.private_slot(node) };
            if metres != 0.0 && edge.open & bit == 0 {
                continue;
            }
            let signals = walk.signals.get(node as usize).copied().unwrap_or(false);
            for slot in [Some(node), private].into_iter().flatten() {
                for l in self.arrivals(slot) {
                    let street = if metres == 0.0 { 0.0 } else { pace.junction(signals, l.heading, leave) + pace.seconds(edge, metres) };
                    let t = l.time + street + off;
                    if t <= l.until {
                        best = best.min(t);
                    }
                }
            }
        }
        for (_, s) in self.seeds_on(index) {
            let way = along - s.link.along;
            if way == 0.0 || edge.open & (if way > 0.0 { ahead } else { behind }) != 0 {
                let t = s.time + pace.off(&s.link) + pace.seconds(edge, way.abs()) + off;
                if t <= s.until {
                    best = best.min(t);
                }
            }
        }
        best
    }

    /// When a place is reached; infinite when it isn't.
    pub fn at(&self, walk: &Walk, link: &Link, pace: Pace) -> f32 {
        let Some(edge) = walk.edges.get(link.edge as usize) else { return f32::INFINITY };
        self.on(walk, edge, link.edge, link.along, pace, pace.off(link))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::osm::streets::streets_of;

    /// A square of streets about 1 km a side around 35° N, with a path of steps across it and an
    /// island of its own.
    pub(crate) fn square() -> Walk {
        let at = |x: f64, y: f64| Coord::new(-90.0 + x * 0.01, 35.0 + y * 0.01);
        let nodes = [
            (1, at(0.0, 0.0)),
            (2, at(1.0, 0.0)),
            (3, at(1.0, 1.0)),
            (4, at(0.0, 1.0)),
            (5, at(0.5, 0.0)),
            (8, at(3.0, 3.0)),
            (9, at(3.0, 3.1)),
        ];
        let streets = streets_of(
            &nodes,
            &[
                (1, &[1, 5, 2, 3, 4, 1], &[("highway", "residential")]),
                (2, &[1, 3], &[("highway", "steps")]),
                (3, &[8, 9], &[("highway", "path")]),
            ],
            WALK,
        )
        .unwrap();
        Walk::from_streets(streets, 3).unwrap()
    }

    pub(crate) const LEVEL: Pace = Pace { metres_per_second: 1.0, steps: 1.0, off_street: 1.0, signals: 0.0, turns: 0.0 };

    fn from(walk: &Walk, x: f64, y: f64) -> Seed {
        Seed { link: walk.link(Coord::new(x, y), 1000.0).unwrap(), time: 0.0, until: f32::MAX }
    }

    #[test]
    fn streets_become_stretches_between_junctions() {
        let w = square();
        // 1–3 around either side, the steps between them; the island goes.
        assert_eq!((w.edge_count(), w.islands), (3, 1));
    }

    #[test]
    fn index_keeps_each_edge_once_in_input_order_even_when_it_revisits_a_cell() {
        let a = Coord::new(0.0, 0.0);
        let b = Coord::new(0.0015, 0.0);
        let nodes = [(1, a), (2, b), (3, Coord::new(0.0001, 0.0)), (4, Coord::new(0.0002, 0.0))];
        let ways: &[(i64, &[i64], &[(&str, &str)])] = &[(1, &[1, 2, 3], &[("highway", "path")]), (2, &[1, 4], &[("highway", "path")])];
        let streets = streets_of(&nodes, ways, WALK).unwrap();
        let walk = Walk::from_streets(streets, 1).unwrap();
        assert_eq!(walk.index.at(0, 0), &[0, 1]);
        assert_eq!(walk.index.at(1, 0), &[0]);
        assert_eq!(walk.index.at(2, 0), &[0]);
        assert_eq!(walk.link(a, 1.0).unwrap().edge, 0);
    }

    #[test]
    fn repeated_crossings_keep_scratch_bounded() {
        let ix = Index { columns: 2, rows: 1, cell: 1.0, first: vec![0; 3], ..Default::default() };
        let shape = [(0, 0), (10_000_000, 0)].repeat(100_000);
        let mut cells = Vec::new();
        ix.cells(&shape, &mut cells).unwrap();
        assert_eq!(cells, [0, 1]);
        assert!(cells.capacity() < shape.len());
    }

    #[test]
    fn times_follow_the_streets() {
        let w = square();
        let mut s = Search::new(&w);
        let side = wgs84_distance_m(Coord::new(-90.0, 35.0), Coord::new(-89.99, 35.0)) as f32;
        let up = wgs84_distance_m(Coord::new(-90.0, 35.0), Coord::new(-90.0, 35.01)) as f32;
        s.run(&w, &[from(&w, -90.0, 35.0)], LEVEL, f32::MAX, false).unwrap();
        let at = |s: &Search, x: f64, y: f64, pace| s.at(&w, &w.link(Coord::new(x, y), 1000.0).unwrap(), pace);
        assert!((at(&s, -89.99, 35.0, LEVEL) - side).abs() < 1.0);
        // Up the steps.
        assert!((at(&s, -89.99, 35.01, LEVEL) - side.hypot(up)).abs() < 1.0);
        // Slow steps: around by the streets.
        let slow = Pace { steps: 3.0, ..LEVEL };
        s.run(&w, &[from(&w, -90.0, 35.0)], slow, f32::MAX, false).unwrap();
        assert!((at(&s, -89.99, 35.01, slow) - (side + up)).abs() < 2.0);
        // Both on one stretch, and off it.
        s.run(&w, &[from(&w, -89.998, 35.0)], LEVEL, f32::MAX, false).unwrap();
        assert!((at(&s, -89.996, 35.0, LEVEL) - 0.2 * side).abs() < 1.0);
        assert!((at(&s, -89.996, 34.999, LEVEL) - 0.2 * side - 0.1 * up).abs() < 1.0);
    }

    #[test]
    fn a_stop_at_a_junction_does_not_require_traversing_its_one_way_edge() {
        let a = Coord::new(-90.0, 35.0);
        let b = Coord::new(-89.999, 35.0);
        let c = Coord::new(-90.0, 35.001);
        let streets = streets_of(
            &[(1, a), (2, b), (3, c)],
            &[(1, &[1, 2], &[("highway", "footway"), ("oneway:foot", "yes")]), (2, &[1, 3], &[("highway", "footway")])],
            WALK,
        )
        .unwrap();
        let mut w = Walk::new(&streets, 1).unwrap();
        w.signals.fill(true);
        let mut s = Search::new(&w);
        let pace = Pace { signals: 15.0, turns: 0.1, ..LEVEL };
        for (start, end, back) in [(a, c, false), (a, c, true), (c, a, false), (c, a, true)] {
            s.run(&w, &[from(&w, start.x, start.y)], pace, 200.0, back).unwrap();
            assert!((s.at(&w, &w.link(end, 1.0).unwrap(), pace) - wgs84_distance_m(a, c) as f32).abs() < 0.1);
        }
        s.run(&w, &[from(&w, b.x, b.y)], pace, 300.0, false).unwrap();
        assert!(s.at(&w, &w.link(c, 1.0).unwrap(), pace).is_infinite());
    }

    #[test]
    fn an_interior_seed_reaches_part_of_a_long_edge() {
        let w = square();
        let mut s = Search::new(&w);
        let seed = Seed { until: 60.0, ..from(&w, -89.9975, 35.0) };
        s.run(&w, &[seed], LEVEL, 60.0, false).unwrap();
        let mut length = 0.0;
        w.reached(&s, LEVEL, |a, _, b, _| length += wgs84_distance_m(a, b));
        assert!((length - 120.0).abs() < 1.0, "{length}");
        let early = Seed { until: 20.0, ..from(&w, -90.0, 35.0) };
        let late = Seed { time: 10.0, until: 1500.0, ..early };
        s.run(&w, &[early, late], LEVEL, 1500.0, false).unwrap();
        assert!(s.at(&w, &from(&w, -90.0, 35.009).link, LEVEL).is_finite());
    }

    #[test]
    fn the_last_off_street_walk_must_fit_the_seed_deadline() {
        let w = square();
        let mut seed = from(&w, -90.0, 35.0);
        seed.until = 10.0;
        let mut target = seed.link;
        target.off = 20.0;
        let mut search = Search::new(&w);
        search.run(&w, &[seed], LEVEL, 100.0, false).unwrap();
        assert!(search.at(&w, &target, LEVEL).is_infinite());
        let later = Seed { time: 5.0, until: 25.0, ..seed };
        search.run(&w, &[seed, later], LEVEL, 100.0, false).unwrap();
        assert_eq!(search.at(&w, &target, LEVEL), 25.0);
    }

    #[test]
    fn limits_stop_the_walk() {
        let w = square();
        let mut s = Search::new(&w);
        let seed = Seed { until: 500.0, ..from(&w, -89.998, 35.0) };
        s.run(&w, &[seed], LEVEL, f32::MAX, false).unwrap();
        assert!(s.at(&w, &w.link(Coord::new(-89.99, 35.01), 10.0).unwrap(), LEVEL).is_infinite());
        assert!(s.at(&w, &w.link(Coord::new(-89.9995, 35.0), 10.0).unwrap(), LEVEL) < 200.0);
    }

    #[test]
    fn one_way_paths_are_walked_one_way() {
        let nodes = [(1, Coord::new(-90.0, 35.0)), (2, Coord::new(-89.99, 35.0)), (3, Coord::new(-89.98, 35.0))];
        let ways: &[(i64, &[i64], &[(&str, &str)])] =
            &[(1, &[1, 2], &[("highway", "footway"), ("oneway:foot", "yes")]), (2, &[2, 3], &[("highway", "footway")])];
        let w = Walk::new(&streets_of(&nodes, ways, WALK).unwrap(), 1).unwrap();
        let link = |x: f64| w.link(Coord::new(x, 35.0), 10.0).unwrap();
        let mut s = Search::new(&w);
        let mut time = |a: f64, b: f64, back: bool| {
            s.run(&w, &[Seed { link: link(a), time: 0.0, until: f32::MAX }], LEVEL, f32::MAX, back).unwrap();
            s.at(&w, &link(b), LEVEL)
        };
        assert!(time(-89.997, -89.985, false).is_finite());
        assert!(time(-89.985, -89.997, false).is_infinite());
        assert!(time(-89.997, -89.993, false).is_finite());
        assert!(time(-89.993, -89.997, false).is_infinite());
    }

    #[test]
    fn compact_and_layer_graphs_agree_on_one_way_travel_between_midpoints() {
        use crate::network::{Graph, Joins, Speed, Travel};
        use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};

        let at = |x| Coord::new(x, 0.0);
        let nodes = [(1, at(0.0)), (2, at(0.01)), (3, at(0.02))];
        let ways: &[(i64, &[i64], &[(&str, &str)])] =
            &[(1, &[1, 2], &[("highway", "footway"), ("oneway:foot", "yes")]), (2, &[2, 3], &[("highway", "footway")])];
        let walk = Walk::from_streets(streets_of(&nodes, ways, WALK).unwrap(), 1).unwrap();
        let mut ds = Dataset::new("paths", GeometryType::Polyline, vec![Field::new("direction", FieldType::Integer)]);
        for (a, b, way) in [(0.0, 0.01, 1), (0.01, 0.02, 0)] {
            ds.push(Some(Geometry::Line(vec![vec![at(a), at(b)]])), vec![Value::Int(way)]);
        }
        // LEVEL walks one metre per second. The layer tool reports minutes.
        let by = Travel { cost: None, time: Some(Speed { field: None, usual: 3.6 }), oneway: Some(0) };
        let graph = Graph::of(&ds, &[0, 1], by, Joins::Vertices).unwrap();
        let mut layer = crate::network::Search::new(&graph);
        let mut compact = Search::new(&walk);
        let place = |x| graph.place(at(x), 1.0, false).unwrap().unwrap();
        let link = |x| walk.link(at(x), 1.0).unwrap();
        for (a, b, reachable) in [(0.002, 0.015, true), (0.015, 0.002, false), (0.008, 0.002, false), (0.018, 0.012, true)] {
            let start = place(a);
            layer.run(&graph, &graph.starts(&start, 0), f64::INFINITY, false, |_, _| false).unwrap();
            let seconds = graph.reach(&layer, &start, &place(b)).0 * 60.0;
            compact.run(&walk, &[Seed { link: link(a), time: 0.0, until: f32::MAX }], LEVEL, f32::MAX, false).unwrap();
            let walked = f64::from(compact.at(&walk, &link(b), LEVEL));
            assert_eq!(seconds.is_finite(), reachable);
            assert_eq!(walked.is_finite(), reachable);
            assert!(!reachable || (seconds - walked).abs() < 0.01, "{seconds} vs {walked}");
        }
    }

    #[test]
    fn private_drives_are_for_those_who_start_or_end_there() {
        // A long way round, and a private drive straight across with a cul-de-sac off it.
        let c = |x: f64, y: f64| Coord::new(-90.0 + x * 0.001, 35.0 + y * 0.001);
        let nodes = [
            (1, c(0.0, 0.0)),
            (2, c(10.0, 0.0)),
            (3, c(5.0, 9.0)),
            (4, c(5.0, 0.0)),
            (5, c(5.0, -1.0)),
            (6, c(-1.0, 0.0)),
            (7, c(11.0, 0.0)),
        ];
        let drive: &[(&str, &str)] = &[("highway", "service"), ("access", "private")];
        let road: &[(&str, &str)] = &[("highway", "residential")];
        let ways: &[(i64, &[i64], &[(&str, &str)])] = &[(1, &[6, 1, 3, 2, 7], road), (2, &[1, 4, 2], drive), (3, &[4, 5], drive)];
        let w = Walk::new(&streets_of(&nodes, ways, WALK).unwrap(), 1).unwrap();
        let link = |x: f64, y: f64| w.link(c(x, y), 10.0).unwrap();
        let mut s = Search::new(&w);
        let mut time = |a: Link, b: Link, back: bool| {
            s.run(&w, &[Seed { link: a, time: 0.0, until: f32::MAX }], LEVEL, f32::MAX, back).unwrap();
            s.at(&w, &b, LEVEL)
        };
        let across = wgs84_distance_m(c(0.0, 0.0), c(10.0, 0.0)) as f32;
        for back in [false, true] {
            assert!(time(link(-0.5, 0.0), link(10.5, 0.0), back) > 1.8 * across, "not cut through");
            assert!((time(link(-0.5, 0.0), link(8.0, 0.0), back) - 0.85 * across).abs() < 2.0, "to a door on it");
            assert!((time(link(5.0, -0.9), link(10.5, 0.0), back) - 0.55 * across - 100.0).abs() < 3.0, "from one, out by either end");
        }
    }

    #[test]
    fn a_gated_neighbourhood_can_be_left() {
        let c = |x: f64, y: f64| Coord::new(-90.0 + x * 0.001, 35.0 + y * 0.001);
        let nodes = [(1, c(0.0, 0.0)), (2, c(5.0, 0.0)), (3, c(9.0, 0.0)), (4, c(5.0, 3.0)), (5, c(5.0, 4.0)), (6, c(5.0, 5.0))];
        let ways: &[(i64, &[i64], &[(&str, &str)])] = &[
            (1, &[1, 2, 3], &[("highway", "residential")]),
            (2, &[2, 4, 5], &[("highway", "residential"), ("access", "private")]),
            (3, &[5, 6], &[("highway", "service")]),
        ];
        let w = Walk::new(&streets_of(&nodes, ways, WALK).unwrap(), 1).unwrap();
        let mut s = Search::new(&w);
        s.run(&w, &[Seed { link: w.link(c(5.0, 4.8), 10.0).unwrap(), time: 0.0, until: f32::MAX }], LEVEL, f32::MAX, false).unwrap();
        assert!(s.at(&w, &w.link(c(0.5, 0.0), 10.0).unwrap(), LEVEL).is_finite());
    }

    #[test]
    fn signals_and_turns_take_time() {
        let w = square();
        let mut s = Search::new(&w);
        let mut time = |pace: Pace, signal: bool| {
            let mut w = w.clone();
            w.signals.fill(signal);
            s.run(
                &w,
                &[Seed { link: w.link(Coord::new(-89.999, 35.0), 10.0).unwrap(), time: 0.0, until: f32::MAX }],
                pace,
                f32::MAX,
                false,
            )
            .unwrap();
            s.at(&w, &w.link(Coord::new(-90.0, 35.001), 10.0).unwrap(), pace)
        };
        // West along the south side, then north.
        let plain = time(LEVEL, true);
        assert!((time(Pace { signals: 15.0, ..LEVEL }, true) - plain - 15.0).abs() < 0.1);
        assert_eq!(time(Pace { signals: 15.0, ..LEVEL }, false), plain);
        assert!((time(Pace { turns: 0.1, ..LEVEL }, false) - plain - 9.0).abs() < 0.3);
    }

    #[test]
    fn a_place_is_linked_to_the_nearest_street_wherever_it_lies() {
        let w = square();
        // Compared with looking at every stretch.
        let (kx, ky) = scale(35.0);
        for i in 0..400 {
            let at = Coord::new(-90.01 + f64::from(i % 20) * 0.0017, 34.99 + f64::from(i / 20) * 0.0017);
            let nearest = w.edges.iter().map(|e| w.nearest_on(e, at, kx, ky).0).fold(f64::INFINITY, f64::min);
            let link = w.link(at, 5000.0).unwrap();
            assert!((f64::from(link.off) - nearest).abs() < 0.5, "{at:?}: {} {nearest}", link.off);
            assert_eq!(w.link(at, nearest * 0.9).is_some(), nearest == 0.0);
        }
        assert_eq!(w.link(Coord::new(10.0, 10.0), 1e4), None);
        assert_eq!(w.link(Coord::new(f64::NAN, 0.0), 1e9), None);
    }
}
