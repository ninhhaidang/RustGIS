//! Built-in network tools for local files and browser selections.
use std::sync::Arc;

use crate::network::transit::access::{self, Departures};
use crate::network::transit::date::Date;
use crate::network::transit::gtfs::{Feed, parse_time};
use crate::network::transit::router::{NEVER, Network, Rules};
use crate::network::transit::timetable::Timetable;
use crate::network::walk::{Link, Walk};
use crate::{Inputs, Output, ParamKind as K, ParamSpec as P, ToolResult, ToolSpec};
use rustgis_data::loss::{LossCode, LossMessage};
use rustgis_data::osm::streets::{self, Streets};
use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value, progress};
use rustgis_geom::{Coord, Extent};
use serde_json::Value as Json;

use crate::network::transit::cache::{self, Revision};
/// Reserve a quarter of the desktop share for input, a quarter for GTFS
/// tables and half for stop times.
/// Growing the input buffer can reserve twice the length of the file.
fn input_limit() -> u64 {
    if cfg!(target_arch = "wasm32") { 256 << 20 } else { rustgis_data::memory::planned(8 << 20, 1 << 30, 8) as u64 }
}
/// The most pairs a travel time table holds.
const MAX_PAIRS: usize = 10_000_000;
const TOOLBOX: &str = "Analysis › Network";

const fn p(name: &'static str, label: &'static str, kind: K, required: bool, default: &'static str, help: &'static str) -> P {
    P { name, label, kind, required, default, help }
}

const STREETS: P =
    p("streets", "OpenStreetMap Extract", K::Path, true, "", "An .osm.pbf file covering the area, such as a state's from Geofabrik.");
const TIMETABLE: P = p("timetable", "GTFS Timetable", K::Path, true, "", "The operator's GTFS feed, a .zip file.");
const DATE: P = p("date", "Date", K::Text, true, "", "The day to travel, such as 2025-02-18. It must lie within the timetable.");
const TIME: P = p("time", "Leave At", K::Text, false, "\"08:00\"", "The time of day to leave, in the timetable's time zone.");
const WALK_SPEED: P = p("walkSpeed", "Walking Speed (km/h)", K::Number, false, "4.8", "How fast people walk.");
const SLACK: P = p(
    "transferSlack",
    "Time to Change (min)",
    K::Number,
    false,
    "2",
    "Spare time needed between leaving one vehicle and boarding the next, walks aside.",
);
const WINDOW: P = p(
    "window",
    "Departures Over (min)",
    K::Number,
    false,
    "1",
    "Takes the median travel time of leaving every minute for this long, up to 360. 1 leaves once, at the time above.",
);
const OUTPUT: P = p("output", "Output Name", K::Text, false, "", "");

const STREETS_PARAMS: &[P] = &[
    STREETS,
    p("mode", "Travel By", K::Choice(&["Walking", "Cycling", "Driving"]), false, "\"Walking\"", ""),
    p("area", "Area", K::Layer, false, "", "Reads only the ways that enter this layer's extent. Empty reads the whole extract."),
    OUTPUT,
];
const ISOCHRONE_PARAMS: &[P] = &[
    STREETS,
    TIMETABLE,
    p("point", "Point", K::Text, true, "", "The place to leave from: longitude, latitude."),
    DATE,
    TIME,
    p("minutes", "Minutes", K::Text, false, "\"15, 30, 45\"", "Travel times, separated by commas, up to 180."),
    WALK_SPEED,
    SLACK,
    OUTPUT,
];
const TIMES_PARAMS: &[P] = &[
    STREETS,
    TIMETABLE,
    p("origins", "Origins", K::Layer, true, "", "Points, or polygons measured from a point inside each."),
    p("destinations", "Destinations", K::Layer, true, "", "Points, or polygons measured to a point inside each."),
    DATE,
    TIME,
    WINDOW,
    p("cutoff", "Cutoff (min)", K::Number, false, "120", "Leaves out pairs that take longer."),
    WALK_SPEED,
    SLACK,
    OUTPUT,
];
const ACCESS_PARAMS: &[P] = &[
    STREETS,
    TIMETABLE,
    p("origins", "Origins", K::Layer, true, "", "Points or polygons, such as block groups. The result copies them with the count added."),
    p("destinations", "Destinations", K::Layer, false, "", "The places to count. Leave empty to count jobs from the LODES files below."),
    p(
        "weightField",
        "Count Field",
        K::NumericField,
        false,
        "",
        "A field of the destinations to add up, such as jobs. Empty counts the destinations.",
    ),
    p(
        "workplaces",
        "LODES Workplaces",
        K::Path,
        false,
        "",
        "A state's workplace area characteristics from the Census Bureau, unzipped, such as tn_wac_S000_JT00_2022.csv.",
    ),
    p("crosswalk", "LODES Crosswalk", K::Path, false, "", "The same state's geography crosswalk, unzipped, such as tn_xwalk.csv."),
    DATE,
    TIME,
    WINDOW,
    p("minutes", "Within (min)", K::Number, false, "45", "The travel time to count within."),
    WALK_SPEED,
    SLACK,
    OUTPUT,
];

pub(crate) const STREETS_TOOL: ToolSpec = ToolSpec {
    id: "streetsFromOsm",
    name: "Streets From OpenStreetMap",
    toolbox: TOOLBOX,
    summary: "Makes a line layer to route on from an OpenStreetMap extract: the ways open to walking, cycling or driving, with their one-way direction and speed for Service Area and OD Cost Matrix.",
    params: STREETS_PARAMS,
    run: streets_layer,
};
pub(crate) const ISOCHRONE_TOOL: ToolSpec = ToolSpec {
    id: "transitIsochrone",
    name: "Transit Isochrones",
    toolbox: TOOLBOX,
    summary: "Draws the areas reached from a place by walking and transit within given travel times, leaving at a date and time.",
    params: ISOCHRONE_PARAMS,
    run: isochrone,
};
pub(crate) const TIMES_TOOL: ToolSpec = ToolSpec {
    id: "transitTravelTimes",
    name: "Transit Travel Times",
    toolbox: TOOLBOX,
    summary: "Measures the door-to-door travel time by walking and transit from each origin to each destination.",
    params: TIMES_PARAMS,
    run: travel_times,
};
pub(crate) const ACCESS_TOOL: ToolSpec = ToolSpec {
    id: "transitAccess",
    name: "Transit Access",
    toolbox: TOOLBOX,
    summary: "Counts what can be reached from each place by walking and transit within a travel time, such as the jobs within 45 minutes of each block group.",
    params: ACCESS_PARAMS,
    run: access_map,
};

fn text<'p>(p: &'p Json, key: &str) -> &'p str {
    p.get(key).and_then(Json::as_str).unwrap_or("").trim()
}

/// A number given as one or as text, `default` when there is none, within `range`.
fn number(p: &Json, key: &str, label: &str, default: f64, range: std::ops::RangeInclusive<f64>) -> Result<f64, String> {
    let given = match p.get(key) {
        None | Some(Json::Null) => return Ok(default),
        Some(Json::String(t)) if t.trim().is_empty() => return Ok(default),
        Some(Json::String(t)) => t.trim().parse().ok(),
        Some(v) => v.as_f64(),
    };
    given.filter(|v| range.contains(v)).ok_or_else(|| format!("{label} must be a number from {} to {}", range.start(), range.end()))
}

fn layer<'i>(inp: &'i dyn Inputs, p: &Json, key: &str) -> Result<&'i Dataset, String> {
    let name = text(p, key);
    inp.dataset(name).ok_or_else(|| format!("there is no layer '{name}' for {key}"))
}

/// Only immutable file selections can be reused. A path can point to new
/// contents even when the file length and modification time are unchanged.
struct Input {
    reader: Box<dyn crate::FileReader>,
    selection: Option<u64>,
}

fn input(inp: &dyn Inputs, p: &Json, key: &str, what: &str) -> Result<Input, String> {
    let name = text(p, key);
    if let Some((id, reader)) = inp.file_reader(key, name) {
        return Ok(Input { reader, selection: Some(id) });
    }
    #[cfg(target_arch = "wasm32")]
    {
        Err(format!("Choose {what} with Browse before running the tool"))
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        Ok(Input { reader: inp.open_input(name, what)?, selection: None })
    }
}

impl Input {
    fn streets(mut self, mode: u8, within: Option<Extent>) -> rustgis_data::Result<Streets> {
        streets::read_streets(&mut self.reader, mode, within)
    }
    fn bytes(self, what: &str) -> Result<Vec<u8>, String> {
        read_within(self.reader, what, input_limit())
    }
}

fn read_within(file: impl std::io::Read, what: &str, most: u64) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    let mut out = Vec::new();
    let mut reader = file.take(most + 1);
    loop {
        progress::check().map_err(|e| e.to_string())?;
        let n = reader.by_ref().take(1 << 20).read_to_end(&mut out).map_err(|e| format!("{what} can't be read: {e}"))?;
        if n == 0 {
            break;
        }
    }
    if out.len() as u64 > most {
        return Err(format!("{what} is larger than {} MiB. Use a smaller extract", most >> 20));
    }
    Ok(out)
}

/// What the streets reader left out, to be said.
fn street_losses(s: &Streets, tool: &str) -> Vec<LossMessage> {
    s.notes().into_iter().filter_map(|n| Some(LossMessage { code: n.loss?, text: format!("{tool}: {}", n.text) })).collect()
}

/// Refuses a street layer that wouldn't fit beside the streets it is made from, before any of it is
/// made: 16 bytes a vertex, about 400 a way for its line, values and row, and its name's `text`.
fn check_streets_fit(vertices: usize, ways: usize, text: usize, budget_kib: usize) -> Result<(), String> {
    if vertices.saturating_mul(16).saturating_add(ways.saturating_mul(400)).saturating_add(text).div_ceil(1 << 10) > budget_kib {
        return Err("the extract holds more streets than fit in a layer: choose an Area, or use a smaller extract".into());
    }
    Ok(())
}

fn streets_layer(inp: &dyn Inputs, p: &Json) -> Result<ToolResult, String> {
    const TOOL: &str = "Streets From OpenStreetMap";
    let path = text(p, "streets");
    let mode = match text(p, "mode") {
        "" | "Walking" => streets::WALK,
        "Cycling" => streets::BIKE,
        "Driving" => streets::DRIVE,
        other => return Err(format!("Travel By must be Walking, Cycling or Driving, not '{other}'")),
    };
    let within = match text(p, "area") {
        "" => None,
        _ => Some(layer(inp, p, "area")?.extent()).filter(|e| !e.is_empty()),
    };
    if within.is_none() && !text(p, "area").is_empty() {
        return Err("the Area layer has no features to read streets around".into());
    }
    let file = input(inp, p, "streets", "OpenStreetMap Extract")?;
    let read = file.streets(mode, within).map_err(|e| format!("{TOOL}: {e}"))?;
    let name = path.rsplit(['/', '\\']).next().unwrap_or("osm").trim_end_matches(".osm.pbf");
    let name = if text(p, "output").is_empty() { format!("{name} streets") } else { text(p, "output").to_string() };
    let field = |(name, ty)| Field::new(name, ty);
    let mut out = Dataset::new(
        name,
        GeometryType::Polyline,
        [
            ("osm_id", FieldType::Integer),
            ("name", FieldType::Text),
            ("highway", FieldType::Text),
            ("oneway", FieldType::Integer),
            ("speed_kmh", FieldType::Double),
        ]
        .map(field)
        .into(),
    );
    let speed = |w: &streets::StreetWay| match mode {
        streets::WALK => f64::from(Rules::default().pace.metres_per_second * 3.6) / if w.steps { 3.0 } else { 1.0 },
        streets::BIKE => 16.0,
        _ => f64::from(w.drive_kmh),
    };
    let kept = || read.ways.iter().filter(|w| w.private & mode == 0);
    let vertices = kept().map(|w| read.refs(w).len()).sum();
    let text_bytes = kept().map(|w| read.name(w).map_or(0, str::len)).fold(0, usize::saturating_add);
    // What is left now, with the streets read still held, in KiB (32 GiB of bytes don't fit a
    // browser's `usize`).
    let budget = if cfg!(target_arch = "wasm32") { 512 << 10 } else { rustgis_data::memory::planned(512 << 10, 32 << 20, 1 << 10) };
    check_streets_fit(vertices, kept().count(), text_bytes, budget).map_err(|e| format!("{TOOL}: {e}"))?;
    let mut private = 0usize;
    for w in &read.ways {
        if w.private & mode != 0 {
            private += 1;
            continue;
        }
        progress::check().map_err(|e| e.to_string())?;
        let line: Vec<Coord> = read.refs(w).iter().filter_map(|n| read.place(*n)).collect();
        let way = i64::from(w.forward & mode != 0) - i64::from(w.backward & mode != 0);
        let name = read.name(w).map_or(Value::Null, |n| Value::Text(n.into()));
        let speed = (speed(w) * 10.0).round() / 10.0;
        let values = vec![Value::Int(w.id), name, Value::Text(read.class(w).into()), Value::Int(way), Value::Float(speed)];
        out.push(Some(Geometry::Line(vec![line])), values);
    }
    if out.features.is_empty() {
        return Err(format!("{TOOL}: the extract has no such streets there"));
    }
    let message = format!(
        "{TOOL}: {} way(s); {} closed to it were left out. For travel times, use Units: Minutes, Speed Field: speed_kmh, One-Way Field: oneway",
        out.features.len(),
        read.skipped.closed_ways
    );
    let mut losses = street_losses(&read, TOOL);
    if private > 0 {
        let text = format!("{TOOL}: {private} way(s) with private access only, such as driveways, were left out");
        losses.push(LossMessage { code: LossCode::DroppedFeature, text });
    }
    Ok(ToolResult { findings: None, losses, output: Output::Layer(out), messages: vec![message] })
}

/// Reuse a prepared network only for the same file selections, walking speed and transfer time.
fn network(inp: &dyn Inputs, p: &Json) -> Result<Arc<(Network, Vec<LossMessage>)>, String> {
    let mut rules = Rules::default();
    rules.pace.metres_per_second = (number(p, "walkSpeed", "Walking Speed", 4.8, 0.5..=30.0)? / 3.6) as f32;
    rules.transfer_slack = (number(p, "transferSlack", "Time to Change", 2.0, 0.0..=60.0)? * 60.0) as i32;
    let file = input(inp, p, "streets", "OpenStreetMap Extract")?;
    let feed_file = input(inp, p, "timetable", "GTFS Timetable")?;
    let from = file.selection.zip(feed_file.selection).map(|(a, b)| Revision {
        streets: text(p, "streets").to_string(),
        feed: text(p, "timetable").to_string(),
        selections: [a, b],
        speed: rules.pace.metres_per_second,
        slack: rules.transfer_slack,
    });
    if let Some(kept) = from.as_ref().and_then(cache::get) {
        return Ok(kept);
    }
    cache::purge_cache();
    let feed = Feed::read_zip(&feed_file.bytes("GTFS Timetable")?).map_err(|e| e.to_string())?;
    // A walk-only journey need not come anywhere near a stop.
    let read = file.streets(streets::WALK, None).map_err(|e| e.to_string())?;
    let mut losses = street_losses(&read, "Streets");
    let walk = Walk::from_streets(read, 40).map_err(|e| e.to_string())?;
    let network = Network::new(walk, feed, rules).map_err(|e| e.to_string())?;
    losses.extend(network.losses());
    let network = Arc::new((network, losses));
    cache::store(from, &network);
    Ok(network)
}

/// The day's trips and the departure, in seconds from its start.
fn day(p: &Json, net: &Network) -> Result<(Timetable, i32), String> {
    let given = text(p, "date");
    let date = Date::parse(given).ok_or_else(|| format!("Date must be a day such as 2025-02-18, not '{given}'"))?;
    let time = match text(p, "time") {
        "" => 8 * 3600,
        t => parse_time(t).filter(|t| *t < 86_400).ok_or_else(|| format!("Leave At must be a time of day such as 08:00, not '{t}'"))?,
    };
    if let Some((first, last)) = net.feed.span()
        && !(first..=last).contains(&date)
        && !net.feed.runs_into(date)
    {
        return Err(format!("the timetable runs from {first} to {last}; {date} is outside it"));
    }
    let timetable = Timetable::new(&net.feed, date).map_err(|e| e.to_string())?;
    Ok((timetable, net.feed.clocks().at(date, time)))
}

fn isochrone(inp: &dyn Inputs, p: &Json) -> Result<ToolResult, String> {
    const TOOL: &str = "Transit Isochrones";
    let bad = || "Point must be a longitude and a latitude, such as -90.05, 35.15".to_string();
    let at: Vec<f64> = text(p, "point").split(',').map(|v| v.trim().parse().map_err(|_| bad())).collect::<Result<_, _>>()?;
    let &[x, y] = at.as_slice() else { return Err(bad()) };
    if !(-180.0..=180.0).contains(&x) || !(-90.0..=90.0).contains(&y) {
        return Err(bad());
    }
    let minutes = match text(p, "minutes") {
        "" => "15, 30, 45",
        t => t,
    };
    let mut minutes: Vec<f64> = minutes
        .split([',', ' ', ';'])
        .filter(|v| !v.is_empty())
        .map(|v| {
            v.parse::<f64>().ok().filter(|m| *m >= 1.0 && *m <= 180.0).ok_or("Minutes must be numbers from 1 to 180, such as 15, 30, 45")
        })
        .collect::<Result<_, _>>()?;
    minutes.sort_by(f64::total_cmp);
    minutes.dedup();
    let most = minutes.last().copied().filter(|_| minutes.len() <= 32).ok_or("give 1 to 32 travel times")?;
    let net = network(inp, p)?;
    let (net, losses) = &*net;
    let (timetable, depart) = day(p, net)?;
    let link = net.link(Coord::new(x, y)).ok_or("the point lies too far from any street in the extract")?;
    const CELL_M: f64 = 40.0;
    let surface = access::surface(net, &timetable, &link, depart, (most * 60.0) as i32, CELL_M).map_err(|e| e.to_string())?;
    let mut losses = losses.clone();
    losses.extend(surface.grid_loss(TOOL, CELL_M));
    let name = if text(p, "output").is_empty() { "Transit isochrones" } else { text(p, "output") };
    let mut out = Dataset::new(name, GeometryType::Polygon, vec![Field::new("minutes", FieldType::Double)]);
    // The largest first, so the others draw over it.
    for m in minutes.iter().rev() {
        let area = surface.within(m * 60.0).map_err(|e| e.to_string())?;
        if !area.is_empty() {
            out.push(Some(Geometry::Polygon(area)), vec![Value::Float(*m)]);
        }
    }
    let message = format!("{TOOL}: {} trips run on {}; drawn on a {:.0} m grid", timetable.running, timetable.date, surface.cell_m());
    Ok(ToolResult { findings: None, losses, output: Output::Layer(out), messages: vec![message] })
}

/// Where a feature is measured from: its point, or one inside it.
fn place_of(g: &Geometry) -> Option<Coord> {
    match g {
        Geometry::Point(c) => Some(*c),
        other => crate::point_inside(other),
    }
}

/// The rows of a layer (its selection, when it has one), each on its nearest street, and a loss for
/// those that can't be.
fn places(
    inp: &dyn Inputs,
    p: &Json,
    key: &str,
    net: &Network,
    losses: &mut Vec<LossMessage>,
) -> Result<Vec<(usize, Option<Link>)>, String> {
    let ds = layer(inp, p, key)?;
    let chosen = inp.selection(text(p, key));
    let rows: Vec<usize> = if chosen.is_empty() { (0..ds.features.len()).collect() } else { chosen.to_vec() };
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        progress::check().map_err(|e| e.to_string())?;
        out.push((r, ds.features.geometry(r).and_then(|g| place_of(&g)).and_then(|c| net.link(c))));
    }
    let off = out.iter().filter(|(_, l)| l.is_none()).count();
    // An empty layer or selection has nothing far from a street: its result is empty too.
    if off > 0 && off == out.len() {
        return Err(format!("none of the features of '{}' lies near a street in the extract", ds.name));
    }
    if off > 0 {
        let text = format!(
            "{off} feature(s) of '{}' have no usable location or lie more than {} m from any street, and can't be reached",
            ds.name, net.rules.snap_m
        );
        losses.push(LossMessage { code: LossCode::DroppedFeature, text });
    }
    Ok(out)
}

fn departures(p: &Json, depart: i32) -> Result<Departures, String> {
    let minutes = number(p, "window", "Departures Over", 1.0, 1.0..=360.0)?;
    if minutes.fract() != 0.0 {
        return Err("Departures Over must be a whole number of minutes".into());
    }
    Ok(Departures::window(depart, minutes as usize, 0.5))
}

fn travel_times(inp: &dyn Inputs, p: &Json) -> Result<ToolResult, String> {
    const TOOL: &str = "Transit Travel Times";
    let cutoff = number(p, "cutoff", "Cutoff", 120.0, 1.0..=1440.0)?;
    let net = network(inp, p)?;
    let (net, losses) = &*net;
    let mut losses = losses.clone();
    let (timetable, depart) = day(p, net)?;
    let (from, to) = (places(inp, p, "origins", net, &mut losses)?, places(inp, p, "destinations", net, &mut losses)?);
    let limit = rustgis_data::memory::planned(100_000, MAX_PAIRS, 96);
    if from.len().saturating_mul(to.len()) > limit {
        return Err(format!("{TOOL}: {} by {} places are more than {limit} pairs; select fewer", from.len(), to.len()));
    }
    let links = |v: &[(usize, Option<Link>)]| v.iter().map(|(_, l)| *l).collect::<Vec<_>>();
    let found =
        access::from_each(net, &timetable, &links(&from), &links(&to), &departures(p, depart)?, (cutoff * 60.0) as i32, |_, times| {
            times.iter().enumerate().filter(|(_, t)| **t != NEVER).map(|(i, t)| (i as u32, *t)).collect::<Vec<_>>()
        })
        .map_err(|e| e.to_string())?;
    let (origins, destinations) = (layer(inp, p, "origins")?, layer(inp, p, "destinations")?);
    let id = |ds: &Dataset, row: usize| ds.features.row(row).map_or(Value::Null, |f| Value::Int(f.id().cast_signed()));
    let name = if text(p, "output").is_empty() { "Transit travel times" } else { text(p, "output") };
    let fields = [("origin_fid", FieldType::Integer), ("destination_fid", FieldType::Integer), ("minutes", FieldType::Double)];
    let mut out = Dataset::new(name, GeometryType::None, fields.map(|(n, t)| Field::new(n, t)).into());
    for ((row, _), times) in from.iter().zip(&found) {
        progress::check().map_err(|e| e.to_string())?;
        for &(i, t) in times {
            let to = to.get(i as usize).map_or(Value::Null, |(r, _)| id(destinations, *r));
            out.push(None, vec![id(origins, *row), to, Value::Float((f64::from(t) / 6.0).round() / 10.0)]);
        }
    }
    let missed = from.len() * to.len() - out.features.len();
    let mut messages = vec![format!("{TOOL}: {} pair(s) on {}", out.features.len(), timetable.date)];
    if missed > 0 {
        messages.push(format!("{TOOL}: {missed} pair(s) take more than {cutoff} minutes or can't be travelled, and have no row"));
    }
    Ok(ToolResult { findings: None, losses, output: Output::Table(out), messages })
}

fn access_map(inp: &dyn Inputs, p: &Json) -> Result<ToolResult, String> {
    const TOOL: &str = "Transit Access";
    let minutes = number(p, "minutes", "Within", 45.0, 1.0..=360.0)?;
    let net = network(inp, p)?;
    let (net, losses) = &*net;
    let mut losses = losses.clone();
    let (timetable, depart) = day(p, net)?;
    let from = places(inp, p, "origins", net, &mut losses)?;
    let mut excluded_jobs = 0.0;
    let (to, weights): (Vec<Option<Link>>, Vec<f64>) = if text(p, "destinations").is_empty() {
        let read = |key, what| input(inp, p, key, what)?.bytes(what);
        let jobs = rustgis_data::lodes::read(&read("workplaces", "LODES Workplaces")?, &read("crosswalk", "LODES Crosswalk")?, &[])
            .map_err(|e| e.to_string())?;
        if jobs.unplaced + jobs.unread > 0 {
            let text =
                format!("LODES: {} block(s) with no place and {} row(s) that can't be read were left out", jobs.unplaced, jobs.unread);
            losses.push(LossMessage { code: LossCode::DroppedFeature, text });
        }
        let here = net.walk.extent();
        let (mut to, mut weights) = (Vec::new(), Vec::new());
        let (mut outside, mut unlinked) = (0, 0);
        for block in jobs.blocks {
            progress::check().map_err(|e| e.to_string())?;
            if !here.contains(block.place) {
                outside += 1;
            } else if let Some(link) = net.link(block.place) {
                to.push(Some(link));
                weights.push(block.jobs);
                continue;
            } else {
                unlinked += 1;
            }
            excluded_jobs += block.jobs;
        }
        if outside + unlinked > 0 {
            let text = format!(
                "LODES: {excluded_jobs} jobs counted as unreachable. {outside} block(s) outside the street extent and {unlinked} inside with no street within {} m",
                net.rules.snap_m
            );
            losses.push(LossMessage { code: LossCode::DroppedFeature, text });
        }
        (to, weights)
    } else {
        let ds = layer(inp, p, "destinations")?;
        let field = match text(p, "weightField") {
            "" => None,
            name => Some(ds.field_index(name).ok_or_else(|| format!("'{}' has no field named '{name}'", ds.name))?),
        };
        let found = places(inp, p, "destinations", net, &mut losses)?;
        let empty =
            found.iter().filter(|(r, _)| field.is_some_and(|f| ds.value(*r, f).as_f64().filter(|n| n.is_finite()).is_none())).count();
        if empty > 0 {
            let text = format!("{empty} destination(s) of '{}' have no number in '{}', and count as 0", ds.name, text(p, "weightField"));
            losses.push(LossMessage { code: LossCode::DroppedValue, text });
        }
        found.into_iter().map(|(r, l)| (l, field.map_or(1.0, |f| ds.value(r, f).as_f64().filter(|v| v.is_finite()).unwrap_or(0.0)))).unzip()
    };
    let links: Vec<Option<Link>> = from.iter().map(|(_, l)| *l).collect();
    let cutoff = (minutes * 60.0) as i32;
    let sums = access::reachable(net, &timetable, &links, &to, &weights, &departures(p, depart)?, &[cutoff]).map_err(|e| e.to_string())?;
    let origins = layer(inp, p, "origins")?;
    let name = if text(p, "output").is_empty() { format!("{} access", origins.name) } else { text(p, "output").to_string() };
    let mut fields = origins.fields.clone();
    let mut reached = "reached".to_string();
    while fields.iter().any(|f| f.name.eq_ignore_ascii_case(&reached)) {
        reached.push('_');
    }
    fields.push(Field::new(reached, FieldType::Double));
    let mut out = Dataset::new(name, origins.geometry_type, fields);
    let mut largest = 0f64;
    for ((row, link), sum) in from.iter().zip(&sums) {
        progress::check().map_err(|e| e.to_string())?;
        let Some(f) = origins.features.row(*row) else { continue };
        let mut values: Vec<Value> = (0..origins.fields.len()).map(|i| f.value(i).to_value()).collect();
        let sum = sum.first().copied().unwrap_or(0.0);
        largest = largest.max(sum);
        values.push(if link.is_some() { Value::Float(sum) } else { Value::Null });
        out.features.try_push_shape(f.id(), f.try_shape().map_err(|e| e.to_string())?, values).map_err(|e| e.to_string())?;
    }
    let total = weights.iter().sum::<f64>() + excluded_jobs;
    let message = format!("{TOOL}: up to {largest} of {total} reached within {minutes} minutes on {}", timetable.date);
    Ok(ToolResult { findings: None, losses, output: Output::Layer(out), messages: vec![message] })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_street_layer_past_its_budget_is_refused() {
        // Four ways of seven vertices each: 448 bytes of places and 1,600 of rows, 2 KiB together.
        assert!(check_streets_fit(28, 4, 0, 2).is_ok());
        assert!(check_streets_fit(29, 4, 0, 2).unwrap_err().contains("Area"));
        assert!(check_streets_fit(28, 4, 1, 2).is_err());
        assert!(check_streets_fit(usize::MAX, usize::MAX, usize::MAX, 32 << 20).is_err());
    }
}
