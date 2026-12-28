//! The streets of an OpenStreetMap extract, ready to route on: which ways may be walked, cycled or
//! driven, in which directions and how fast, with the vertices they share.
//!
//! [`super::read`] makes layers to look at and holds every node of the file. This reads the file two
//! or three times instead and holds only what the kept ways use, so a state's extract fits: first
//! (with a box) the nodes inside it, then the ways, then the places of the nodes those ways name.
//! Blocks are inflated and read on several threads, a batch at a time, and put together in the
//! file's order, so the result doesn't depend on the threads.
//!
//! Who may use a way follows the OSM wiki's access tags and its default access restrictions: a tag
//! for the mode (`foot=no`) beats `access`, which beats the highway class's default.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use rustgis_geom::{Coord, Extent};

use super::{MAX_BLOB, Pb, Wire, append_repeated, bad, zigzag};
use crate::loss::{LossCode, Note, Notes};
use crate::{DataError, Result};

/// The most node references the kept ways may hold in the browser, and the floor on the desktop
/// (about 32 bytes each at peak while reading: raw refs, unique ids, coordinates and output refs).
const STREET_REFS_FLOOR: usize = 12_000_000;
/// The most node references on a large desktop machine: past a large state's walkable ways many
/// times over.
const STREET_REFS_CEILING: usize = 400_000_000;
/// Distinct street name and class text bytes kept: floor (and browser cap) and desktop ceiling.
const STREET_TEXT_FLOOR: usize = 64 << 20;
const STREET_TEXT_CEILING: usize = 512 << 20;
/// Per-string overhead charged beside text bytes for a retained class or name and its intern map
/// entry.
const INTERNED_OVERHEAD: usize = size_of::<String>() * 2 + 32;
/// Bytes of compressed blocks read at a time, between looks at Cancel.
const BATCH_BYTES: usize = 24 << 20;

/// Maximum node references kept for this computer's planned memory (fixed floor in the browser).
fn max_street_refs() -> usize {
    if cfg!(target_arch = "wasm32") { STREET_REFS_FLOOR } else { crate::memory::planned(STREET_REFS_FLOOR, STREET_REFS_CEILING, 32) }
}

/// Maximum distinct street name and class text bytes kept for this computer's planned memory.
fn max_street_text() -> usize {
    if cfg!(target_arch = "wasm32") { STREET_TEXT_FLOOR } else { crate::memory::planned(STREET_TEXT_FLOOR, STREET_TEXT_CEILING, 1) }
}

/// A way of travelling, as a bit of [`StreetWay::forward`] and [`StreetWay::backward`].
pub const WALK: u8 = 1;
/// See [`WALK`].
pub const BIKE: u8 = 2;
/// See [`WALK`].
pub const DRIVE: u8 = 4;

/// One way of the network.
#[derive(Clone, Debug, PartialEq)]
pub struct StreetWay {
    /// The OSM id of the way. A way split at a missing vertex appears once per piece, all with
    /// this id.
    pub id: i64,
    /// Its vertices: `count` places in [`Streets::refs`] from `first`.
    first: u32,
    count: u32,
    /// The value of its `highway` tag (`platform` for a platform with none), as an index of
    /// [`Streets::classes`].
    class: u16,
    /// Its name, as an index of [`Streets::names`]; `u32::MAX` for none.
    name: u32,
    /// Who may travel along it ([`WALK`], [`BIKE`], [`DRIVE`]) in its own direction, and against it.
    pub forward: u8,
    pub backward: u8,
    /// Who of those only when they start or end there: a private drive, not a way through.
    pub private: u8,
    /// How fast it may be driven, in km/h: its `maxspeed`, or its class's usual speed.
    pub drive_kmh: f32,
    /// Whether that speed is its own `maxspeed`.
    pub speed_tagged: bool,
    /// A flight of steps.
    pub steps: bool,
    /// The outline of an area to walk on (a square), not a line along it.
    pub area: bool,
}

/// What was left out, and why.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreetsSkipped {
    /// Vertices whose node the extract doesn't hold (ways cut at its edge).
    pub missing_nodes: u64,
    /// Ways left with fewer than two vertices.
    pub short_ways: u64,
    /// Roads and paths closed to every mode asked for.
    pub closed_ways: u64,
    /// `maxspeed` values not understood; the class's usual speed was used.
    pub unread_speeds: u64,
    /// Walkable squares, of which only the outline can be walked.
    pub areas: u64,
    /// Way tag pairs that couldn't be decoded (bad string index, non-UTF-8 text, or mismatched key/value counts).
    pub dropped_tags: u64,
}

impl StreetsSkipped {
    /// Coded loss notices for what was dropped or approximated while reading.
    pub fn notes(&self) -> Notes {
        let mut out = Notes::new();
        if self.missing_nodes > 0 {
            let n = self.missing_nodes;
            let (what, whose) = if n == 1 { ("vertex", "its node") } else { ("vertices", "their nodes") };
            out.push(Note::loss(
                LossCode::DroppedGeometry,
                format!("{n} street {what} left out because the extract doesn't hold {whose}; affected ways were split at the gap"),
            ));
        }
        if self.short_ways > 0 {
            let n = self.short_ways;
            let what = if n == 1 { "way" } else { "ways" };
            out.push(Note::loss(LossCode::DroppedFeature, format!("{n} street {what} left out with fewer than two vertices")));
        }
        if self.unread_speeds > 0 {
            let n = self.unread_speeds;
            let what = if n == 1 { "value" } else { "values" };
            out.push(Note::loss(
                LossCode::DroppedValue,
                format!("{n} maxspeed {what} had no numeric speed limit; the road class's usual speed was used"),
            ));
        }
        if self.areas > 0 {
            let n = self.areas;
            let (what, pron) = if n == 1 { ("area", "its") } else { ("areas", "their") };
            out.push(Note::loss(LossCode::DroppedGeometry, format!("{n} walkable {what} can only be walked along {pron} outline")));
        }
        if self.dropped_tags > 0 {
            let n = self.dropped_tags;
            let (what, verb) = if n == 1 { ("tag", "was") } else { ("tags", "were") };
            out.push(Note::loss(LossCode::DroppedValue, format!("{n} OSM way {what} couldn't be decoded and {verb} left out")));
        }
        out
    }
}

/// The streets read from an extract.
#[derive(Clone, Debug, Default)]
pub struct Streets {
    /// Each vertex's longitude and latitude, in 1e-7 degrees, in the order of their OSM ids.
    pub nodes: Vec<(i32, i32)>,
    /// How many times the kept ways pass each vertex, ends counted twice, up to 255: more than 1
    /// is a place where the network branches or stops ([`Streets::is_junction`]).
    uses: Vec<u8>,
    refs: Vec<u32>,
    pub ways: Vec<StreetWay>,
    classes: Vec<String>,
    names: Vec<String>,
    /// The vertices where walkers cross at traffic signals, in order.
    signals: Vec<u32>,
    pub skipped: StreetsSkipped,
}

impl Streets {
    /// The vertices of a way, as indexes of [`Streets::nodes`].
    pub fn refs(&self, way: &StreetWay) -> &[u32] {
        let first = way.first as usize;
        self.refs.get(first..first.saturating_add(way.count as usize)).unwrap_or(&[])
    }

    /// The place of a vertex.
    pub fn place(&self, node: u32) -> Option<Coord> {
        self.nodes.get(node as usize).map(|&(x, y)| Coord::new(f64::from(x) * 1e-7, f64::from(y) * 1e-7))
    }

    /// Whether several ways meet at a vertex, or one ends there.
    pub fn is_junction(&self, node: u32) -> bool {
        self.uses.get(node as usize).is_some_and(|n| *n > 1)
    }

    /// Whether walkers wait at a vertex for traffic signals (`crossing=traffic_signals`).
    pub fn has_signals(&self, node: u32) -> bool {
        self.signals.binary_search(&node).is_ok()
    }

    pub fn class(&self, way: &StreetWay) -> &str {
        self.classes.get(way.class as usize).map_or("", String::as_str)
    }

    pub fn name(&self, way: &StreetWay) -> Option<&str> {
        self.names.get(way.name as usize).map(String::as_str)
    }

    /// Coded loss notices for what was dropped or approximated while reading these streets.
    pub fn notes(&self) -> Notes {
        self.skipped.notes()
    }

    /// Heap bytes held.
    pub fn bytes(&self) -> usize {
        self.nodes.capacity() * size_of::<(i32, i32)>()
            + self.uses.capacity()
            + (self.refs.capacity() + self.signals.capacity()) * size_of::<u32>()
            + self.ways.capacity() * size_of::<StreetWay>()
            + self.names.iter().chain(&self.classes).map(|s| s.capacity() + size_of::<String>()).sum::<usize>()
    }
}

/// The usual driving speed of a highway class, in km/h, where no `maxspeed` is given: round figures
/// for the United States, where OSM has no legal defaults to read.
fn usual_kmh(class: &str) -> f32 {
    match class {
        "motorway" => 105.0,
        "trunk" => 88.0,
        "motorway_link" | "primary" => 65.0,
        "trunk_link" | "secondary" => 56.0,
        "primary_link" | "tertiary" => 48.0,
        "secondary_link" | "tertiary_link" | "unclassified" | "residential" | "road" => 40.0,
        "living_street" | "service" | "track" => 16.0,
        _ => 0.0,
    }
}

/// The modes a highway class is open to where no tag says otherwise.
fn usual_modes(class: &str) -> u8 {
    match class {
        "motorway" | "motorway_link" => DRIVE,
        "trunk" | "trunk_link" | "primary" | "primary_link" | "secondary" | "secondary_link" | "tertiary" | "tertiary_link"
        | "unclassified" | "residential" | "road" | "living_street" | "service" | "track" => WALK | BIKE | DRIVE,
        "path" | "cycleway" | "bridleway" => WALK | BIKE,
        "footway" | "pedestrian" | "steps" | "corridor" | "platform" | "elevator" => WALK,
        // Being built, planned, raced on, or nothing that is used.
        _ => 0,
    }
}

/// Whether a way is open: to all, to those who start or end there, or to none.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Open {
    All,
    Private,
    Closed,
}

/// What an access value says; `None` for one that says nothing known.
fn opens(value: &str) -> Option<Open> {
    match value {
        "yes" | "designated" | "permissive" | "official" | "public" | "discouraged" => Some(Open::All),
        "private" | "permit" | "residents" | "employees" | "destination" | "customers" | "delivery" => Some(Open::Private),
        "no" | "use_sidepath" | "agricultural" | "forestry" | "military" | "emergency" => Some(Open::Closed),
        _ => None,
    }
}

/// A `maxspeed` in km/h: a number, or one in mph or knots.
fn read_speed(value: &str) -> Option<f32> {
    let value = value.trim();
    let digits = value.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(value.len());
    let (number, unit) = (value.get(..digits)?, value.get(digits..)?);
    let number = number.parse::<f32>().ok().filter(|v| *v > 0.0 && *v < 400.0)?;
    match unit.trim() {
        "" | "km/h" | "kmh" | "kph" => Some(number),
        "mph" => Some(number * 1.609_344),
        "knots" => Some(number * 1.852),
        _ => None,
    }
}

/// What a way's tags say of travelling along it.
struct Rules<'t> {
    class: &'t str,
    forward: u8,
    backward: u8,
    private: u8,
    drive_kmh: f32,
    speed_tagged: bool,
    speed_unread: bool,
    steps: bool,
    area: bool,
}

/// Reads a way's tags, or `None` when it is no road, path or platform.
fn rules<'t>(tag: impl Fn(&str) -> Option<&'t str>) -> Option<Rules<'t>> {
    let class = match tag("highway") {
        Some(class) => class,
        None if tag("public_transport") == Some("platform") || tag("railway") == Some("platform") => "platform",
        None => return None,
    };
    let area = tag("area") == Some("yes");
    let usual = usual_modes(class);
    let general = tag("access").and_then(opens);
    let vehicles = tag("vehicle").and_then(opens).or(general);
    let motor_own = tag("motorcar").and_then(opens).or_else(|| tag("motor_vehicle").and_then(opens));
    // `access=yes` on a footway doesn't open it to cars: only a mode's own tag widens a class.
    let built = usual != 0;
    let mode = |bit: u8, own: Option<Open>, inherited: Option<Open>| match own.filter(|_| built) {
        Some(own) => own,
        None if usual & bit == 0 => Open::Closed,
        None => inherited.unwrap_or(Open::All),
    };
    let modes = [
        (WALK, mode(WALK, tag("foot").and_then(opens), general)),
        (BIKE, mode(BIKE, tag("bicycle").and_then(opens), vehicles)),
        (DRIVE, mode(DRIVE, motor_own, vehicles)),
    ];
    let bits = |which: fn(Open) -> bool| modes.iter().filter(|(_, o)| which(*o)).fold(0, |b, (bit, _)| b | bit);
    let private = bits(|o| o == Open::Private);
    let open = bits(|o| o != Open::Closed);
    let (foot, bike, drive) = (open & WALK, open & BIKE, open & DRIVE);
    // One-way rules are for vehicles; walkers follow only their own.
    let round = matches!(tag("junction"), Some("roundabout" | "circular"));
    let direction = |value: Option<&str>| match value {
        Some("yes" | "true" | "1") => Some(1),
        Some("-1" | "reverse") => Some(-1),
        Some("no" | "false" | "0") => Some(0),
        _ => None,
    };
    let vehicle_way = direction(tag("oneway")).unwrap_or(i32::from(round || class == "motorway"));
    let contraflow = tag("cycleway").is_some_and(|v| v.starts_with("opposite"));
    let bike_way = direction(tag("oneway:bicycle")).unwrap_or(if contraflow { 0 } else { vehicle_way });
    let foot_way = direction(tag("oneway:foot")).unwrap_or(0);
    let (mut forward, mut backward) = (0, 0);
    for (bit, way) in [(foot, foot_way), (bike, bike_way), (drive, vehicle_way)] {
        if way >= 0 {
            forward |= bit;
        }
        if way <= 0 {
            backward |= bit;
        }
    }
    let tagged = tag("maxspeed");
    let speed = tagged.and_then(read_speed);
    Some(Rules {
        class,
        forward,
        backward,
        private,
        drive_kmh: speed.unwrap_or_else(|| if drive != 0 { usual_kmh(class).max(16.0) } else { usual_kmh(class) }),
        speed_tagged: speed.is_some(),
        speed_unread: drive != 0 && tagged.is_some() && speed.is_none(),
        steps: class == "steps",
        area,
    })
}

/// A block's strings and entity groups, without copying them.
struct Block<'a> {
    strings: Vec<&'a [u8]>,
    groups: Vec<&'a [u8]>,
    granularity: i64,
    lat_offset: i64,
    lon_offset: i64,
}

fn open(data: &[u8]) -> Result<Block<'_>> {
    let mut b = Block { strings: Vec::new(), groups: Vec::new(), granularity: 100, lat_offset: 0, lon_offset: 0 };
    let mut p = Pb::new(data);
    while let Some((f, v)) = p.next()? {
        match (f, v) {
            (1, Wire::Bytes(table)) => {
                let mut s = Pb::new(table);
                while let Some((f, v)) = s.next()? {
                    if let (1, Wire::Bytes(s)) = (f, v) {
                        b.strings.push(s);
                    }
                }
            }
            (2, Wire::Bytes(g)) => b.groups.push(g),
            (17, Wire::Varint(v)) => b.granularity = i64::try_from(v).unwrap_or(100).max(1),
            (19, Wire::Varint(v)) => b.lat_offset = v as i64,
            (20, Wire::Varint(v)) => b.lon_offset = v as i64,
            _ => {}
        }
    }
    Ok(b)
}

/// Calls `each` with the id, longitude and latitude (1e-7 degrees) of every node of a block, and
/// returns whether the block also holds ways or relations.
fn each_node(data: &[u8], mut each: impl FnMut(i64, i32, i32)) -> Result<bool> {
    let block = open(data)?;
    nodes_in(&block, &mut each)
}

/// The ids of a block's nodes where walkers cross at signals.
fn signals_in(block: &Block<'_>) -> Result<Vec<i64>> {
    let index = |s: &[u8]| block.strings.iter().position(|t| *t == s).map(|i| i as u64);
    let (Some(key), Some(value)) = (index(b"crossing"), index(b"traffic_signals")) else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for g in &block.groups {
        let mut p = Pb::new(g);
        while let Some((f, v)) = p.next()? {
            match (f, v) {
                (1, Wire::Bytes(node)) => {
                    let (mut id, mut keys, mut vals) = (0i64, Vec::new(), Vec::new());
                    let mut d = Pb::new(node);
                    while let Some((nf, nv)) = d.next()? {
                        match (nf, nv) {
                            (1, Wire::Varint(x)) => id = zigzag(x),
                            (2, value) => append_repeated(&mut keys, value)?,
                            (3, value) => append_repeated(&mut vals, value)?,
                            _ => {}
                        }
                    }
                    if keys.into_iter().zip(vals).any(|kv| kv == (key, value)) {
                        out.push(id);
                    }
                }
                (2, Wire::Bytes(dense)) => {
                    let (mut ids, mut kv) = (Vec::new(), Vec::new());
                    let mut d = Pb::new(dense);
                    while let Some((df, dv)) = d.next()? {
                        match (df, dv) {
                            (1, value) => append_repeated(&mut ids, value)?,
                            (10, value) => append_repeated(&mut kv, value)?,
                            _ => {}
                        }
                    }
                    // Dense nodes: each one's keys and values in turn, ended by a zero.
                    let mut id = 0i64;
                    let mut pos = 0usize;
                    for step in ids {
                        id = id.wrapping_add(zigzag(step));
                        let mut signalled = false;
                        while let Some(&k) = kv.get(pos) {
                            pos += 1;
                            if k == 0 {
                                break;
                            }
                            let Some(&val) = kv.get(pos) else { break };
                            pos += 1;
                            if (k, val) == (key, value) {
                                signalled = true;
                            }
                        }
                        if signalled {
                            out.push(id);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    Ok(out)
}

fn nodes_in(block: &Block<'_>, each: &mut impl FnMut(i64, i32, i32)) -> Result<bool> {
    let place = |offset: i64, v: i64| super::to_fixed(offset.saturating_add(block.granularity.saturating_mul(v)));
    let mut more = false;
    for g in &block.groups {
        let mut p = Pb::new(g);
        while let Some((f, v)) = p.next()? {
            match (f, v) {
                (1, Wire::Bytes(node)) => {
                    let (mut id, mut lat, mut lon) = (0, 0, 0);
                    let mut n = Pb::new(node);
                    while let Some((f, v)) = n.next()? {
                        match (f, v) {
                            (1, Wire::Varint(v)) => id = zigzag(v),
                            (8, Wire::Varint(v)) => lat = zigzag(v),
                            (9, Wire::Varint(v)) => lon = zigzag(v),
                            _ => {}
                        }
                    }
                    each(id, place(block.lon_offset, lon), place(block.lat_offset, lat));
                }
                (2, Wire::Bytes(dense)) => {
                    let (mut ids, mut lats, mut lons) = (Vec::new(), Vec::new(), Vec::new());
                    let mut d = Pb::new(dense);
                    while let Some((f, v)) = d.next()? {
                        match (f, v) {
                            (1, value) => append_repeated(&mut ids, value)?,
                            (8, value) => append_repeated(&mut lats, value)?,
                            (9, value) => append_repeated(&mut lons, value)?,
                            _ => {}
                        }
                    }
                    if lats.len() < ids.len() || lons.len() < ids.len() {
                        return Err(bad("nodes without places"));
                    }
                    let (mut id, mut lat, mut lon) = (0i64, 0i64, 0i64);
                    for ((d, la), lo) in ids.into_iter().zip(lats).zip(lons) {
                        id = id.wrapping_add(zigzag(d));
                        lat = lat.wrapping_add(zigzag(la));
                        lon = lon.wrapping_add(zigzag(lo));
                        each(id, place(block.lon_offset, lon), place(block.lat_offset, lat));
                    }
                }
                (3, Wire::Bytes(way)) => {
                    more = true;
                    // LocationsOnWays can supply the only coordinates for these node ids.
                    let mut w = Pb::new(way);
                    let (mut ids, mut lats, mut lons) = (Vec::new(), Vec::new(), Vec::new());
                    while let Some((field, value)) = w.next()? {
                        match field {
                            8 => append_repeated(&mut ids, value)?,
                            9 => append_repeated(&mut lats, value)?,
                            10 => append_repeated(&mut lons, value)?,
                            _ => {}
                        }
                    }
                    if lats.is_empty() && lons.is_empty() {
                        continue;
                    }
                    if ids.len() != lats.len() || ids.len() != lons.len() {
                        return Err(bad("way coordinates do not match its node references"));
                    }
                    let (mut id, mut lat, mut lon) = (0i64, 0i64, 0i64);
                    for ((d, la), lo) in ids.into_iter().zip(lats).zip(lons) {
                        id = id.wrapping_add(zigzag(d));
                        lat = lat.wrapping_add(zigzag(la));
                        lon = lon.wrapping_add(zigzag(lo));
                        each(id, place(block.lon_offset, lon), place(block.lat_offset, lat));
                    }
                }
                _ => more = true,
            }
        }
    }
    Ok(more)
}

/// A way's rules without borrowed strings, referencing a [`BlockWays::strings`] table.
struct WayRules {
    class: u32,
    forward: u8,
    backward: u8,
    private: u8,
    drive_kmh: f32,
    speed_tagged: bool,
    speed_unread: bool,
    steps: bool,
    area: bool,
}

/// A way as read from its block: its rules, interned name index and node ids.
struct RawWay {
    id: i64,
    rules: WayRules,
    name: Option<u32>,
    refs: Vec<i64>,
}

/// The ways decoded from one block, sharing deduplicated class and name strings so one PBF string
/// entry cannot be copied once per way.
struct BlockWays {
    ways: Vec<RawWay>,
    strings: Vec<String>,
    closed: u64,
    dropped_tags: u64,
    text_bytes: usize,
}

/// Interns a borrowed string into a per-block table, copying each distinct text at most once and
/// charging it against the shared in-flight batch text budget.
fn intern_local<'a>(
    text: &'a str,
    strings: &mut Vec<String>,
    seen: &mut HashMap<&'a str, u32>,
    in_flight_text: Option<(&AtomicUsize, usize)>,
    block_text_bytes: &mut usize,
) -> Result<u32> {
    if let Some(&i) = seen.get(text) {
        return Ok(i);
    }
    let cost = text.len().saturating_add(INTERNED_OVERHEAD);
    if let Some((used, limit)) = in_flight_text
        && used.fetch_add(cost, Ordering::Relaxed).saturating_add(cost) > limit
    {
        used.fetch_sub(cost, Ordering::Relaxed);
        return Err(too_large());
    }
    *block_text_bytes = block_text_bytes.saturating_add(cost);
    let i = u32::try_from(strings.len()).unwrap_or(u32::MAX);
    strings.push(text.to_string());
    seen.insert(text, i);
    Ok(i)
}

/// The ways of a block that are open to any of `modes`, those with none of `inside` left out, and
/// how many roads were closed to all of them. `used_refs` enforces the file-wide `ref_limit` and
/// `in_flight_text` bounds decoded strings across concurrent workers before batches land.
fn ways_of(
    data: &[u8],
    modes: u8,
    inside: Option<&[i64]>,
    used_refs: &AtomicUsize,
    ref_limit: usize,
    in_flight_text: &AtomicUsize,
    text_limit: usize,
) -> Result<BlockWays> {
    let block = open(data)?;
    let decoded_strings: Vec<Option<&str>> = block.strings.iter().map(|s| std::str::from_utf8(s).ok()).collect();
    let mut ways = Vec::new();
    let mut strings = Vec::new();
    let mut seen: HashMap<&str, u32> = HashMap::new();
    let mut closed = 0;
    let mut dropped_tags = 0u64;
    let mut text_bytes = 0usize;
    let decode = || -> Result<BlockWays> {
        for g in &block.groups {
            let mut p = Pb::new(g);
            while let Some((f, v)) = p.next()? {
                let (3, Wire::Bytes(way)) = (f, v) else { continue };
                let (mut id, mut keys, mut vals, mut raw_refs) = (0i64, Vec::new(), Vec::new(), Vec::new());
                let mut w = Pb::new(way);
                while let Some((f, v)) = w.next()? {
                    match (f, v) {
                        (1, Wire::Varint(v)) => id = v as i64,
                        (2, value) => append_repeated(&mut keys, value)?,
                        (3, value) => append_repeated(&mut vals, value)?,
                        (8, value) => append_repeated(&mut raw_refs, value)?,
                        _ => {}
                    }
                }
                let string = |i: u64| usize::try_from(i).ok().and_then(|i| decoded_strings.get(i).copied().flatten());
                dropped_tags = dropped_tags.saturating_add(keys.len().abs_diff(vals.len()) as u64);
                let mut tags: Vec<(&str, &str)> = Vec::with_capacity(keys.len().min(vals.len()));
                for (k, v) in keys.into_iter().zip(vals) {
                    match (string(k), string(v)) {
                        (Some(k), Some(v)) => tags.push((k, v)),
                        _ => dropped_tags = dropped_tags.saturating_add(1),
                    }
                }
                let tag = |key: &str| tags.iter().find(|(k, _)| *k == key).map(|(_, v)| *v);
                let Some(r) = rules(tag) else { continue };
                if (r.forward | r.backward) & modes == 0 {
                    closed += 1;
                    continue;
                }
                let mut acc = 0i64;
                let refs: Vec<i64> = raw_refs
                    .into_iter()
                    .map(|v| {
                        acc = acc.wrapping_add(zigzag(v));
                        acc
                    })
                    .collect();
                if inside.is_some_and(|ids| !refs.iter().any(|r| ids.binary_search(r).is_ok())) {
                    continue;
                }
                if refs.len() >= 2 && used_refs.fetch_add(refs.len(), Ordering::Relaxed).saturating_add(refs.len()) > ref_limit {
                    return Err(too_large());
                }
                let class = intern_local(r.class, &mut strings, &mut seen, Some((in_flight_text, text_limit)), &mut text_bytes)?;
                let name = match tag("name") {
                    Some(n) => Some(intern_local(n, &mut strings, &mut seen, Some((in_flight_text, text_limit)), &mut text_bytes)?),
                    None => None,
                };
                ways.push(RawWay {
                    id,
                    rules: WayRules {
                        class,
                        forward: r.forward,
                        backward: r.backward,
                        private: r.private,
                        drive_kmh: r.drive_kmh,
                        speed_tagged: r.speed_tagged,
                        speed_unread: r.speed_unread,
                        steps: r.steps,
                        area: r.area,
                    },
                    name,
                    refs,
                });
            }
        }
        Ok(BlockWays { ways, strings, closed, dropped_tags, text_bytes })
    };
    let result = decode();
    if result.is_err() && text_bytes > 0 {
        in_flight_text.fetch_sub(text_bytes, Ordering::Relaxed);
    }
    result
}

/// The compressed data blocks of a file, read in batches.
struct Blobs<'s, S> {
    source: &'s mut S,
    size: u64,
    at: u64,
    header: bool,
}

impl<'s, S: Read + Seek> Blobs<'s, S> {
    fn new(source: &'s mut S, expected_size: u64) -> Result<Self> {
        let size = source.seek(SeekFrom::End(0))?;
        if size != expected_size {
            return Err(bad("the file changed while reading"));
        }
        source.seek(SeekFrom::Start(0))?;
        Ok(Self { source, size, at: 0, header: false })
    }

    fn take(&mut self, len: usize) -> Result<Vec<u8>> {
        // A length past the file's end is refused before memory is set aside for it.
        if len as u64 > self.size.saturating_sub(self.at) {
            return Err(bad("a block past the end"));
        }
        let mut out = vec![0; len];
        self.source.read_exact(&mut out)?;
        self.at += len as u64;
        Ok(out)
    }

    /// Limit decoded results as well as compressed bytes. A small blob can contain
    /// thousands of ways. Queue a bounded number of blocks per worker to balance uneven work
    /// without letting one batch decode unbounded memory.
    fn batch(&mut self) -> Result<Vec<Vec<u8>>> {
        let mut out = Vec::new();
        let mut held = 0;
        let limit = crate::threads::max().saturating_mul(2).clamp(1, 32);
        while held < BATCH_BYTES && out.len() < limit && self.at < self.size {
            let len = self.take(4)?;
            let len = <[u8; 4]>::try_from(len.as_slice()).map(u32::from_be_bytes).map_err(|_| bad("a block length"))? as usize;
            if len > 64 * 1024 {
                return Err(bad("a block header too large"));
            }
            let header = self.take(len)?;
            let (mut kind, mut size) = (Vec::new(), 0);
            let mut h = Pb::new(&header);
            while let Some((f, v)) = h.next()? {
                match (f, v) {
                    (1, Wire::Bytes(b)) => kind = b.to_vec(),
                    (3, Wire::Varint(n)) => size = usize::try_from(n).map_err(|_| bad("a blob size"))?,
                    _ => {}
                }
            }
            // The format's own limit, compressed as well as not.
            if size > MAX_BLOB {
                return Err(bad("a block larger than the format allows"));
            }
            let blob = self.take(size)?;
            match kind.as_slice() {
                b"OSMHeader" => {
                    super::check_header(&super::inflate(&blob)?)?;
                    self.header = true;
                }
                b"OSMData" if self.header => {
                    held += size;
                    out.push(blob);
                }
                b"OSMData" => return Err(bad("no OSMHeader block")),
                _ => {}
            }
        }
        if out.is_empty() && !self.header {
            return Err(bad("no OSMHeader block"));
        }
        Ok(out)
    }
}

/// Runs `work` on every block of `source`, inflated, on several threads, and gives what it makes
/// to `land` in file order. Later passes can omit inflation of known irrelevant blocks.
fn pass<S: Read + Seek, T: Send>(
    source: &mut S,
    expected_size: u64,
    include: impl Fn(usize) -> bool,
    work: impl Fn(&[u8]) -> Result<T> + Sync,
    mut land: impl FnMut(T) -> Result<()>,
) -> Result<()> {
    let mut blobs = Blobs::new(source, expected_size)?;
    let mut index = 0usize;
    loop {
        crate::progress::check()?;
        let before = blobs.at;
        let mut batch = blobs.batch()?;
        if batch.is_empty() {
            return Ok(());
        }
        batch.retain(|_| {
            let take = include(index);
            index += 1;
            take
        });
        let made = on_threads(&batch, |blob| work(&super::inflate(blob)?))?;
        drop(batch);
        for m in made {
            land(m)?;
        }
        crate::progress::step(usize::try_from(blobs.at - before).unwrap_or(0))?;
    }
}

/// `work` on each item, on as many threads as the user allows, in the items' order. A thread the
/// system refuses leaves its items to the others. Carries the calling thread's cancellation probe
/// to each worker so Cancel stops decoding inside the current batch.
fn on_threads<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> Result<R> + Sync) -> Result<Vec<R>> {
    // Each extra worker holds an inflated PBF block (up to MAX_BLOB) plus its decoded items, so
    // keep concurrent workers within memory::thread_scratch().
    let by_scratch = 1usize.saturating_add(crate::memory::thread_scratch() / MAX_BLOB);
    let threads = crate::threads::for_items(items.len()).min(by_scratch);
    if threads <= 1 {
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            crate::progress::check()?;
            out.push(work(item)?);
        }
        return Ok(out);
    }
    let probe = crate::progress::current();
    let next = AtomicUsize::new(0);
    let stopped = AtomicBool::new(false);
    let run = || {
        let _guard = crate::progress::install(probe.clone());
        let mut made = Vec::new();
        loop {
            if stopped.load(Ordering::Relaxed) {
                return made;
            }
            if let Err(err) = crate::progress::check() {
                stopped.store(true, Ordering::Relaxed);
                made.push((usize::MAX, Err(err)));
                return made;
            }
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(i) else { return made };
            let res = work(item);
            if res.is_err() {
                stopped.store(true, Ordering::Relaxed);
            }
            made.push((i, res));
        }
    };
    let mut made = std::thread::scope(|scope| {
        let others: Vec<_> = (1..threads).filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, run).ok()).collect();
        let mut made = run();
        for other in others {
            match other.join() {
                Ok(more) => made.extend(more),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        made
    });
    made.sort_unstable_by_key(|(i, _)| *i);
    made.into_iter().map(|(_, r)| r).collect()
}

/// An index of a text, added if new within the retained text budget. Charges both the retained
/// vector copy and the lookup-map key copy while reading.
fn intern(text: &str, all: &mut Vec<String>, seen: &mut HashMap<String, u32>, used: &mut usize, limit: usize) -> Result<u32> {
    if let Some(&i) = seen.get(text) {
        return Ok(i);
    }
    let next = used.saturating_add(text.len().saturating_mul(2)).saturating_add(INTERNED_OVERHEAD);
    if next > limit {
        return Err(too_large());
    }
    *used = next;
    let i = u32::try_from(all.len()).map_err(|_| too_large())?;
    let owned = text.to_string();
    all.push(owned.clone());
    seen.insert(owned, i);
    Ok(i)
}

/// A vertex whose node wasn't found.
const NOWHERE: (i32, i32) = (i32::MIN, i32::MIN);

/// The ways kept so far, their vertices still named by OSM id.
struct Collected {
    out: Streets,
    refs: Vec<i64>,
    class_ids: HashMap<String, u32>,
    name_ids: HashMap<String, u32>,
    ref_limit: usize,
    text_bytes: usize,
    text_limit: usize,
}

impl Collected {
    fn new() -> Self {
        Self::with_limits(max_street_refs(), max_street_text())
    }

    fn with_limits(ref_limit: usize, text_limit: usize) -> Self {
        Self {
            out: Streets::default(),
            refs: Vec::new(),
            class_ids: HashMap::new(),
            name_ids: HashMap::new(),
            ref_limit,
            text_bytes: 0,
            text_limit,
        }
    }

    fn add(&mut self, batch: BlockWays, modes: u8) -> Result<()> {
        let out = &mut self.out;
        out.skipped.closed_ways += batch.closed;
        out.skipped.dropped_tags += batch.dropped_tags;
        for w in batch.ways {
            if w.refs.len() < 2 {
                out.skipped.short_ways += 1;
                continue;
            }
            if self.refs.len().saturating_add(w.refs.len()) > self.ref_limit {
                return Err(too_large());
            }
            out.skipped.unread_speeds += u64::from(w.rules.speed_unread && (modes & DRIVE) != 0);
            out.skipped.areas += u64::from(w.rules.area && (w.rules.forward | w.rules.backward) & WALK & modes != 0);
            let class_str = batch.strings.get(w.rules.class as usize).map_or("", String::as_str);
            let class = intern(class_str, &mut out.classes, &mut self.class_ids, &mut self.text_bytes, self.text_limit)?;
            let name = match w.name {
                Some(idx) => {
                    let s = batch.strings.get(idx as usize).map_or("", String::as_str);
                    intern(s, &mut out.names, &mut self.name_ids, &mut self.text_bytes, self.text_limit)?
                }
                None => u32::MAX,
            };
            out.ways.push(StreetWay {
                id: w.id,
                first: u32::try_from(self.refs.len()).map_err(|_| too_large())?,
                count: u32::try_from(w.refs.len()).map_err(|_| too_large())?,
                class: u16::try_from(class).map_err(|_| bad("too many kinds of road"))?,
                name,
                forward: w.rules.forward & modes,
                backward: w.rules.backward & modes,
                private: w.rules.private & modes,
                drive_kmh: w.rules.drive_kmh,
                speed_tagged: w.rules.speed_tagged,
                steps: w.rules.steps,
                area: w.rules.area,
            });
            self.refs.extend(w.refs);
        }
        Ok(())
    }

    /// The ids of the nodes the ways use, in order.
    fn node_ids(&mut self) -> Result<Vec<i64>> {
        // The ways have all been read. Their class and name indices are final.
        self.class_ids = HashMap::new();
        self.name_ids = HashMap::new();
        crate::progress::check()?;
        let mut ids = self.refs.clone();
        // Standard unstable sort has no per-item hook for Cancel; check Cancel immediately before
        // and after sorting.
        ids.sort_unstable();
        crate::progress::check()?;
        ids.dedup();
        ids.shrink_to_fit();
        Ok(ids)
    }

    /// The streets, given the places of the nodes `ids` ([`NOWHERE`] where there is none).
    fn placed(self, mut ids: Vec<i64>, mut places: Vec<(i32, i32)>, crossings: &[i64]) -> Result<Streets> {
        let Collected { mut out, refs: raw_refs, .. } = self;
        // Compact in lockstep. A binary search in the remaining ids now returns
        // the final vertex index directly, including after gaps in the extract.
        if places.contains(&NOWHERE) {
            let mut positions = places.iter();
            ids.retain(|_| positions.next().is_some_and(|p| *p != NOWHERE));
            places.retain(|p| *p != NOWHERE);
            places.shrink_to_fit();
        }
        out.nodes = places;
        out.signals = crossings.iter().filter_map(|id| ids.binary_search(id).ok().map(|i| i as u32)).collect();
        out.signals.sort_unstable();
        out.signals.dedup();
        out.uses = vec![0; out.nodes.len()];
        out.refs.reserve_exact(raw_refs.len());
        let old_ways = std::mem::take(&mut out.ways);
        let mut kept_ways = Vec::with_capacity(old_ways.len());
        let mut short = out.skipped.short_ways;
        let mut missing = 0u64;
        let mut checked = 0usize;
        let (refs, uses) = (&mut out.refs, &mut out.uses);
        for way in old_ways {
            let raw = raw_refs.get(way.first as usize..(way.first as usize).saturating_add(way.count as usize)).unwrap_or(&[]);
            let mut produced = 0usize;
            let mut run_start = refs.len();
            let finish_run = |kept_ways: &mut Vec<StreetWay>,
                              refs: &mut Vec<u32>,
                              uses: &mut [u8],
                              run_start: &mut usize,
                              produced: &mut usize|
             -> Result<()> {
                let len = refs.len().saturating_sub(*run_start);
                if len >= 2 {
                    let first = u32::try_from(*run_start).map_err(|_| too_large())?;
                    let count = u32::try_from(len).map_err(|_| too_large())?;
                    let own = refs.get(*run_start..).unwrap_or(&[]);
                    for (k, i) in own.iter().enumerate() {
                        if let Some(n) = uses.get_mut(*i as usize) {
                            *n = n.saturating_add(if k == 0 || k + 1 == own.len() { 2 } else { 1 });
                        }
                    }
                    kept_ways.push(StreetWay { first, count, ..way });
                    *produced += 1;
                } else {
                    refs.truncate(*run_start);
                }
                *run_start = refs.len();
                Ok(())
            };
            for id in raw {
                checked += 1;
                if checked.is_multiple_of(4096) {
                    crate::progress::check()?;
                }
                match ids.binary_search(id).ok().map(|i| i as u32) {
                    // A vertex named twice running is one place.
                    Some(i) if refs.len() == run_start || refs.last() != Some(&i) => refs.push(i),
                    Some(_) => {}
                    None => {
                        missing += 1;
                        // Split the way at each missing vertex instead of bridging the gap.
                        finish_run(&mut kept_ways, refs, uses, &mut run_start, &mut produced)?;
                    }
                }
            }
            if raw.is_empty() {
                checked += 1;
                if checked.is_multiple_of(4096) {
                    crate::progress::check()?;
                }
            }
            finish_run(&mut kept_ways, refs, uses, &mut run_start, &mut produced)?;
            if produced == 0 {
                short += 1;
            }
        }
        out.ways = kept_ways;
        out.skipped.short_ways = short;
        out.skipped.missing_nodes = missing;
        out.refs.shrink_to_fit();
        Ok(out)
    }
}

/// Streets from nodes and tagged ways already at hand (a test's, or another source's), read by the
/// same rules as a file's.
pub fn streets_of(nodes: &[(i64, Coord)], ways: &[(i64, &[i64], &[(&str, &str)])], modes: u8) -> Result<Streets> {
    let mut found = Collected::new();
    let mut raw_ways = Vec::new();
    let mut strings = Vec::new();
    let mut seen: HashMap<&str, u32> = HashMap::new();
    let mut closed = 0u64;
    let mut block_text_bytes = 0usize;
    for (id, refs, tags) in ways {
        let tag = |key: &str| tags.iter().find(|(k, _)| *k == key).map(|(_, v)| *v);
        let Some(r) = rules(tag) else { continue };
        if (r.forward | r.backward) & modes == 0 {
            closed += 1;
            continue;
        }
        let class = intern_local(r.class, &mut strings, &mut seen, None, &mut block_text_bytes)?;
        let name = match tag("name") {
            Some(n) => Some(intern_local(n, &mut strings, &mut seen, None, &mut block_text_bytes)?),
            None => None,
        };
        raw_ways.push(RawWay {
            id: *id,
            rules: WayRules {
                class,
                forward: r.forward,
                backward: r.backward,
                private: r.private,
                drive_kmh: r.drive_kmh,
                speed_tagged: r.speed_tagged,
                speed_unread: r.speed_unread,
                steps: r.steps,
                area: r.area,
            },
            name,
            refs: refs.to_vec(),
        });
    }
    found.add(BlockWays { ways: raw_ways, strings, closed, dropped_tags: 0, text_bytes: 0 }, modes)?;
    let ids = found.node_ids()?;
    let mut places = vec![NOWHERE; ids.len()];
    for (id, c) in nodes {
        if let Ok(at) = ids.binary_search(id)
            && let Some(p) = places.get_mut(at)
        {
            let fixed = |v: f64| super::to_fixed((v * 1e9).round() as i64);
            *p = (fixed(c.x), fixed(c.y));
        }
    }
    found.placed(ids, places, &[])
}

/// Reads the streets open to any of `modes` ([`WALK`], [`BIKE`], [`DRIVE`]) from a `.osm.pbf` file;
/// with `within`, only ways that have a vertex in that box (whole, so they may leave it).
///
/// `source` is read in two or three passes and must remain unchanged for the duration of the call.
pub fn read_streets<S: Read + Seek>(source: &mut S, modes: u8, within: Option<Extent>) -> Result<Streets> {
    read_streets_with_limits(source, modes, within, max_street_refs(), max_street_text())
}

fn read_streets_with_limits<S: Read + Seek>(
    source: &mut S,
    modes: u8,
    within: Option<Extent>,
    ref_limit: usize,
    text_limit: usize,
) -> Result<Streets> {
    let file_size = source.seek(SeekFrom::End(0))?;
    let size = usize::try_from(file_size).unwrap_or(usize::MAX);
    crate::progress::begin(size.saturating_mul(if within.is_some() { 3 } else { 2 }));
    // The extent pass already reads every primitive group. Remember which
    // blocks to inflate on the way and coordinate passes. Mixed blocks need
    // both. Bound the index and fall back to decoding any unindexed tail.
    let mut kinds = Vec::new();
    let inside = match within {
        None => None,
        Some(e) => {
            if !(e.min_x <= e.max_x && e.min_y <= e.max_y) {
                return Err(DataError::Format("the area to read streets in is empty".into()));
            }
            let mut ids: Vec<i64> = Vec::new();
            let used_inside = AtomicUsize::new(0);
            pass(
                source,
                file_size,
                |_| true,
                |data| {
                    let mut ids = Vec::new();
                    let mut nodes = false;
                    let mut overflow = false;
                    let other = each_node(data, |id, x, y| {
                        nodes = true;
                        if overflow {
                            return;
                        }
                        let (x, y) = (f64::from(x) * 1e-7, f64::from(y) * 1e-7);
                        if x >= e.min_x && x <= e.max_x && y >= e.min_y && y <= e.max_y {
                            if used_inside.fetch_add(1, Ordering::Relaxed) >= ref_limit {
                                overflow = true;
                            } else {
                                ids.push(id);
                            }
                        }
                    })?;
                    if overflow {
                        return Err(too_large());
                    }
                    Ok((ids, nodes, other))
                },
                |(found, nodes, other)| {
                    if kinds.len() < 1 << 20 {
                        kinds.push((nodes, other));
                    }
                    if ids.len().saturating_add(found.len()) > ref_limit {
                        return Err(too_large());
                    }
                    ids.extend(found);
                    Ok(())
                },
            )?;
            crate::progress::check()?;
            // Standard unstable sort has no per-item hook for Cancel; check Cancel immediately
            // before and after sorting.
            ids.sort_unstable();
            crate::progress::check()?;
            ids.dedup();
            Some(ids)
        }
    };
    let mut found = Collected::with_limits(ref_limit, text_limit);
    let used_refs = AtomicUsize::new(0);
    let in_flight_text = AtomicUsize::new(0);
    pass(
        source,
        file_size,
        |i| kinds.get(i).is_none_or(|&(_, other)| other),
        |data| ways_of(data, modes, inside.as_deref(), &used_refs, ref_limit, &in_flight_text, text_limit),
        |batch| {
            let text_bytes = batch.text_bytes;
            let res = found.add(batch, modes);
            if text_bytes > 0 {
                in_flight_text.fetch_sub(text_bytes, Ordering::Relaxed);
            }
            res
        },
    )?;
    drop(inside);
    let ids = found.node_ids()?;
    let mut places = vec![NOWHERE; ids.len()];
    let mut signalled = vec![0u8; ids.len().div_ceil(8)];
    pass(
        source,
        file_size,
        |i| kinds.get(i).is_none_or(|&(nodes, _)| nodes),
        |data| {
            let mut found = Vec::new();
            // Writers keep a block's nodes in order of id, so the next one asked for is near the last.
            let mut from = 0usize;
            let block = open(data)?;
            nodes_in(&block, &mut |id, x, y| {
                let near = ids.get(from..from.saturating_add(64).min(ids.len())).unwrap_or(&[]);
                let at = match near.binary_search(&id) {
                    Ok(i) => Some(from + i),
                    Err(i) if i > 0 && i < near.len() => None,
                    Err(_) => match ids.binary_search(&id) {
                        Ok(i) => Some(i),
                        Err(i) => {
                            from = i;
                            None
                        }
                    },
                };
                if let Some(at) = at {
                    from = at;
                    found.push((at, (x, y)));
                }
            })?;
            let mut signals: Vec<usize> = signals_in(&block)?.into_iter().filter_map(|id| ids.binary_search(&id).ok()).collect();
            signals.sort_unstable();
            signals.dedup();
            Ok((found, signals))
        },
        |(found, signals)| {
            for at in signals {
                if let Some(slot) = signalled.get_mut(at >> 3) {
                    *slot |= 1 << (at & 7);
                }
            }
            for (at, place) in found {
                if let Some(p) = places.get_mut(at) {
                    *p = place;
                }
            }
            Ok(())
        },
    )?;
    let crossings: Vec<i64> = ids
        .iter()
        .enumerate()
        .filter_map(|(i, &id)| ((signalled.get(i >> 3).copied().unwrap_or(0) & (1 << (i & 7))) != 0).then_some(id))
        .collect();
    found.placed(ids, places, &crossings)
}

fn too_large() -> DataError {
    DataError::Format("the extract holds more streets than fit: read an area of it, or a smaller extract".into())
}

#[cfg(test)]
pub(crate) mod tests;
