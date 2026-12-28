//! Reads a GTFS timetable: a zip of comma-separated tables, or the tables themselves
//! (<https://gtfs.org/documentation/schedule/reference/>).
//!
//! The feed is hostile: a row that can't be read is left out and counted in [`Skipped`], a table
//! that must be there and isn't is an error.

use std::collections::HashMap;

use crate::loss::{LossCode, LossMessage};
use crate::{DataError, Result};
use rustgis_geom::Coord;

pub mod date;
use date::{Clocks, Date};

/// The latest time of day read: a trip that runs for a week.
const MAX_TIME: i32 = 7 * 86_400;
const UNTIMED: i32 = -1;
/// No index (a stop without a station, a trip without a block).
pub const NONE: u32 = u32::MAX;

/// The tables read, of those a feed may hold.
const TABLES: &[&str] = &[
    "agency.txt",
    "stops.txt",
    "routes.txt",
    "trips.txt",
    "stop_times.txt",
    "calendar.txt",
    "calendar_dates.txt",
    "frequencies.txt",
    "pathways.txt",
];

#[derive(Clone, Debug, PartialEq)]
pub struct Stop {
    pub id: String,
    pub name: String,
    pub place: Coord,
    /// The station it belongs to, or [`NONE`].
    pub parent: u32,
    /// GTFS's `location_type`: 0 for a stop or platform, 1 for a station.
    pub kind: u8,
    /// The station has explicit internal paths, possibly one-way.
    pub has_pathways: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    pub id: String,
    /// What riders call it: its short name, or its long one.
    pub name: String,
    /// GTFS's `route_type` (3 is a bus).
    pub kind: Option<u16>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trip {
    pub id: String,
    pub route: u32,
    pub service: u32,
    /// The vehicle's run, which riders may stay aboard from one trip to the next, or [`NONE`].
    pub block: u32,
    first: u32,
    count: u32,
}

/// A vehicle's call at a stop, in seconds from the start of the service day.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Call {
    pub stop: u32,
    pub arrive: i32,
    // Keep each call to three words. Times through MAX_TIME fit in 30 signed
    // bits. Arithmetic right shift also recovers UNTIMED (-1) unchanged.
    departure: i32,
}

impl Call {
    fn new(stop: u32, arrive: i32, depart: i32, board: bool, alight: bool) -> Self {
        Self { stop, arrive, departure: (depart << 2) | i32::from(board) | (i32::from(alight) << 1) }
    }

    pub fn depart(&self) -> i32 {
        self.departure >> 2
    }

    /// Bit zero permits boarding and bit one permits alighting.
    pub fn permissions(&self) -> u8 {
        (self.departure & 3) as u8
    }

    fn set_depart(&mut self, seconds: i32) {
        self.departure = (seconds << 2) | i32::from(self.permissions());
    }
}

/// Trips repeated at a headway instead of listed one by one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frequency {
    pub trip: u32,
    pub start: i32,
    pub end: i32,
    pub headway: i32,
    /// Whether the departures are exactly at `start` and every `headway` after it.
    pub exact: bool,
}

/// The days a set of trips runs on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Service {
    pub id: String,
    /// Its days of the week, Monday the lowest bit, between `first` and `last`.
    weekdays: u8,
    range: Option<(Date, Date)>,
    /// Days added and taken away, in order.
    added: Vec<Date>,
    removed: Vec<Date>,
}

impl Service {
    pub fn runs(&self, day: Date) -> bool {
        if self.removed.binary_search(&day).is_ok() {
            return false;
        }
        self.added.binary_search(&day).is_ok()
            || self.range.is_some_and(|(first, last)| day >= first && day <= last) && self.weekdays >> day.weekday() & 1 == 1
    }
}

/// What was left out of a feed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Skipped {
    /// Stops with no usable place.
    pub stops: u64,
    /// Trips of an unknown route or service, or with fewer than two usable calls.
    pub trips: u64,
    /// Calls of unknown trips or stops, or with times that can't be read or run backwards.
    pub calls: u64,
    /// Calendar rows and exceptions that can't be read.
    pub calendars: u64,
    /// Frequencies that can't be read or name an unknown trip.
    pub frequencies: u64,
    /// Unusable station pathways.
    pub pathways: u64,
    pub estimated_paths: u64,
    /// Calls with no time of their own, given one between those around them.
    pub interpolated: u64,
}

#[derive(Clone, Debug)]
pub struct Pathway {
    pub from: u32,
    pub to: u32,
    pub both: bool,
    pub seconds: Option<u32>,
    pub metres: f32,
    pub stairs: bool,
    /// Signed rise, used only when neither time nor length was supplied.
    pub step_count: i32,
}

/// A timetable.
#[derive(Clone, Debug, Default)]
pub struct Feed {
    pub agency: String,
    pub timezone: String,
    pub stops: Vec<Stop>,
    pub routes: Vec<Route>,
    pub trips: Vec<Trip>,
    calls: Vec<Call>,
    pub services: Vec<Service>,
    pub frequencies: Vec<Frequency>,
    pub skipped: Skipped,
    pub pathways: Vec<Pathway>,
}

/// A table's rows, read by column name.
struct Table<'a> {
    // All tables except stop_times draw on the same budget, including ID maps.
    budget: Option<std::rc::Rc<std::cell::Cell<usize>>>,
    rows: csv::Reader<Box<dyn std::io::Read + 'a>>,
    columns: HashMap<String, usize>,
}

impl<'a> Table<'a> {
    fn new(reader: impl std::io::Read + 'a) -> Result<Self> {
        let input: Box<dyn std::io::Read + 'a> = Box::new(reader);
        let mut rows = csv::ReaderBuilder::new().flexible(true).trim(csv::Trim::All).from_reader(input);
        let headers = rows.byte_headers().map_err(|e| DataError::Format(format!("a GTFS table can't be read: {e}")))?;
        let columns = headers.iter().enumerate().map(|(i, h)| (String::from_utf8_lossy(h).to_ascii_lowercase(), i)).collect();
        Ok(Table { rows, columns, budget: None })
    }

    fn column(&self, name: &str) -> Column {
        Column(self.columns.get(name).copied())
    }

    /// Every row in turn, stopping at Cancel. A row the reader can't make sense of goes to `bad`.
    fn each(mut self, mut row: impl FnMut(&Row<'_>), mut bad: impl FnMut()) -> Result<()> {
        let mut record = csv::ByteRecord::new();
        let mut n = 0usize;
        loop {
            n += 1;
            if n.is_multiple_of(4096) {
                crate::progress::check()?;
            }
            match self.rows.read_byte_record(&mut record) {
                Ok(true) => {
                    if let Some(left) = &self.budget {
                        // Row structs, spare vector capacity and indexed IDs, plus
                        // owned copies of the fields in both tables and maps.
                        let cost = 384usize.saturating_add(record.as_slice().len().saturating_mul(2));
                        let remaining = left
                            .get()
                            .checked_sub(cost)
                            .ok_or_else(|| DataError::Format("GTFS tables exceed the memory budget. Use a smaller feed".into()))?;
                        left.set(remaining);
                    }
                    row(&Row(&record));
                }
                Ok(false) => return Ok(()),
                Err(e) if e.is_io_error() => return Err(DataError::Format(format!("a GTFS table can't be read: {e}"))),
                Err(_) => {
                    bad();
                    if self.rows.is_done() {
                        return Ok(());
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Column(Option<usize>);
struct Row<'r>(&'r csv::ByteRecord);

impl<'r> Row<'r> {
    /// A cell's text; empty where the row or the table has none.
    fn text(&self, column: Column) -> &'r str {
        column.0.and_then(|i| self.0.get(i)).and_then(|b| std::str::from_utf8(b).ok()).unwrap_or("")
    }

    fn owned(&self, column: Column) -> String {
        column.0.and_then(|i| self.0.get(i)).map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default()
    }
}

/// A time of day in seconds: `H:MM:SS`, past 24:00:00 for a trip that runs into the next day.
pub fn parse_time(text: &str) -> Option<i32> {
    // Parse once, including hours beyond midnight. Each part has 1–3 digits.
    let mut parts = text.trim().as_bytes().split(|&b| b == b':');
    let number = |part: &[u8]| {
        if part.is_empty() || part.len() > 3 {
            return None;
        }
        part.iter().try_fold(0i32, |n, b| b.is_ascii_digit().then(|| 10 * n + i32::from(*b - b'0')))
    };
    let h = number(parts.next()?)?;
    let m = number(parts.next()?)?;
    let s = match parts.next() {
        Some(seconds) => number(seconds)?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    let t = h * 3600 + m * 60 + s;
    (m < 60 && s < 60 && t <= MAX_TIME).then_some(t)
}

impl Feed {
    /// Reads a GTFS zip. The tables may lie in a folder inside it.
    pub fn read_zip(bytes: &[u8]) -> Result<Feed> {
        let base = |name: &str| name.rsplit(['/', '\\']).next().unwrap_or(name).to_ascii_lowercase();
        let files = crate::zip::streams(bytes, |name| TABLES.contains(&base(name).as_str()) && !name.starts_with("__MACOSX"))
            .map_err(|e| DataError::Format(format!("not a readable GTFS zip: {e}")))?;
        let mut tables = HashMap::new();
        for entry in files {
            let name = base(entry.name());
            if tables.insert(name.clone(), entry).is_some() {
                return Err(DataError::Format(format!("more than one GTFS {name} in the zip; supply one timetable")));
            }
        }
        Self::read_tables(|name| tables.get(name).map(|entry| Table::new(entry.open().map_err(DataError::Format)?)).transpose())
    }

    /// Reads a feed from its tables, by file name.
    pub fn read(files: &HashMap<String, &[u8]>) -> Result<Feed> {
        Self::read_tables(|name| files.get(name).map(|&b| Table::new(b)).transpose())
    }

    fn read_tables<'a>(open: impl Fn(&str) -> Result<Option<Table<'a>>>) -> Result<Feed> {
        let bytes = if cfg!(target_arch = "wasm32") { 256 << 20 } else { crate::memory::planned(16 << 20, 1 << 30, 4) };
        let budget = std::rc::Rc::new(std::cell::Cell::new(bytes));
        let table = |name: &str| -> Result<Option<Table<'a>>> {
            let mut t = open(name)?;
            if name != "stop_times.txt"
                && let Some(t) = &mut t
            {
                t.budget = Some(budget.clone());
            }
            Ok(t)
        };
        let needed = |name: &str| table(name)?.ok_or_else(|| DataError::Format(format!("the GTFS feed has no {name}")));
        let mut feed = Feed::default();
        let mut skipped = Skipped::default();
        if let Some(t) = table("agency.txt")? {
            let mut conflicting = false;
            let (name, zone) = (t.column("agency_name"), t.column("agency_timezone"));
            t.each(
                |r| {
                    if feed.agency.is_empty() {
                        feed.agency = r.owned(name);
                    }
                    if feed.timezone.is_empty() {
                        feed.timezone = r.owned(zone);
                    } else if !r.text(zone).is_empty() && r.text(zone) != feed.timezone {
                        conflicting = true;
                    }
                },
                || {},
            )?;
            if conflicting {
                return Err(DataError::Format("GTFS agencies in one timetable must share a time zone".into()));
            }
        }
        let stop_ids = feed.read_stops(needed("stops.txt")?, &mut skipped)?;
        if let Some(t) = table("pathways.txt")? {
            let [from, to, mode, both, length, seconds, stairs] =
                ["from_stop_id", "to_stop_id", "pathway_mode", "is_bidirectional", "length", "traversal_time", "stair_count"]
                    .map(|n| t.column(n));
            let bad = std::cell::Cell::new(0);
            let limit = crate::memory::planned(100_000, 2_000_000, 160);
            t.each(
                |r| {
                    let parse = || {
                        let a = *stop_ids.get(r.text(from))?;
                        let b = *stop_ids.get(r.text(to))?;
                        let mode = r.text(mode).parse::<u8>().ok()?;
                        let both = match r.text(both) {
                            "0" => false,
                            "1" if mode != 7 => true,
                            _ => return None,
                        };
                        if !(1..=7).contains(&mode) {
                            return None;
                        }
                        let seconds = match r.text(seconds) {
                            "" => None,
                            v => Some(v.parse::<u32>().ok()?),
                        };
                        let step_count = if mode == 2 && seconds.is_none() && r.text(length).is_empty() {
                            r.text(stairs).parse::<i32>().unwrap_or(0)
                        } else {
                            0
                        };
                        let metres = match r.text(length) {
                            "" if mode == 2 => 5.0,
                            "" if matches!(mode, 6 | 7) => 3.0,
                            "" => {
                                let x = feed.stops.get(a as usize)?.place;
                                let y = feed.stops.get(b as usize)?.place;
                                if x.is_finite() && y.is_finite() { rustgis_geom::wgs84_distance_m(x, y).max(1.0) as f32 } else { 5.0 }
                            }
                            v => v.parse::<f32>().ok()?,
                        };
                        if !metres.is_finite() || metres < 0.0 {
                            return None;
                        }
                        Some(Pathway { from: a, to: b, both, seconds, metres, stairs: mode == 2, step_count })
                    };
                    let path = parse();
                    for end in [from, to] {
                        if let Some(&index) = stop_ids.get(r.text(end)) {
                            let mut id = index;
                            for _ in 0..3 {
                                let Some(stop) = feed.stops.get_mut(id as usize) else { break };
                                stop.has_pathways = true;
                                id = stop.parent;
                            }
                        }
                    }
                    if let Some(path) = path {
                        if feed.pathways.len() <= limit {
                            skipped.estimated_paths += u64::from(path.seconds.is_none());
                            feed.pathways.push(path);
                        }
                    } else {
                        bad.set(bad.get() + 1);
                    }
                },
                || bad.set(bad.get() + 1),
            )?;
            if feed.pathways.len() > limit {
                return Err(DataError::Format(format!("more than {limit} pathways; use a smaller GTFS feed")));
            }
            skipped.pathways = bad.get();
        }
        let mut stop_ids = stop_ids;
        stop_ids.retain(|_, i| feed.stops.get(*i as usize).is_some_and(|s| s.kind == 0));
        let mut route_ids: HashMap<String, u32> = HashMap::new();
        {
            let t = needed("routes.txt")?;
            let (id, short, long, kind) =
                (t.column("route_id"), t.column("route_short_name"), t.column("route_long_name"), t.column("route_type"));
            t.each(
                |r| {
                    let name = if r.text(short).is_empty() { r.owned(long) } else { r.owned(short) };
                    route_ids.entry(r.owned(id)).or_insert_with(|| {
                        feed.routes.push(Route { id: r.owned(id), name, kind: r.text(kind).parse().ok() });
                        feed.routes.len() as u32 - 1
                    });
                },
                || {},
            )?;
        }
        let service_ids = feed.read_services(table("calendar.txt")?, table("calendar_dates.txt")?, &mut skipped)?;
        let mut trip_ids: HashMap<String, u32> = HashMap::new();
        {
            let t = needed("trips.txt")?;
            let (id, route, service, block) = (t.column("trip_id"), t.column("route_id"), t.column("service_id"), t.column("block_id"));
            let mut blocks: HashMap<String, u32> = HashMap::new();
            let bad = std::cell::Cell::new(0u64);
            t.each(
                |r| {
                    let (Some(&route), Some(&service)) = (route_ids.get(r.text(route)), service_ids.get(r.text(service))) else {
                        bad.set(bad.get() + 1);
                        return;
                    };
                    if trip_ids.contains_key(r.text(id)) {
                        bad.set(bad.get() + 1);
                        return;
                    }
                    let block = match r.text(block) {
                        "" => NONE,
                        b => {
                            let next = blocks.len() as u32;
                            *blocks.entry(b.to_string()).or_insert(next)
                        }
                    };
                    trip_ids.insert(r.owned(id), feed.trips.len() as u32);
                    feed.trips.push(Trip { id: r.owned(id), route, service, block, first: 0, count: 0 });
                },
                || bad.set(bad.get() + 1),
            )?;
            skipped.trips = bad.get();
        }
        // Most feeds group stop times by trip. Pack those one trip at a time.
        // If a finished trip appears again, retry with a stable sort of the full table.
        if !feed.read_calls(needed("stop_times.txt")?, &trip_ids, &stop_ids, &mut skipped, true)? {
            feed.calls = Vec::new();
            for trip in &mut feed.trips {
                trip.first = 0;
                trip.count = 0;
            }
            skipped.interpolated = 0;
            feed.read_calls(needed("stop_times.txt")?, &trip_ids, &stop_ids, &mut skipped, false)?;
        }
        feed.calls.shrink_to_fit();
        if let Some(t) = table("frequencies.txt")? {
            let c = ["trip_id", "start_time", "end_time", "headway_secs", "exact_times"].map(|n| t.column(n));
            let [id, start, end, headway, exact] = c;
            let bad = std::cell::Cell::new(0);
            t.each(
                |r| {
                    let trip = trip_ids.get(r.text(id)).copied();
                    let headway = r.text(headway).parse::<i32>().ok().filter(|h| (1..=86_400).contains(h));
                    match (trip, parse_time(r.text(start)), parse_time(r.text(end)), headway) {
                        (Some(trip), Some(start), Some(end), Some(headway)) if end > start => {
                            feed.frequencies.push(Frequency { trip, start, end, headway, exact: r.text(exact) == "1" });
                        }
                        _ => bad.set(bad.get() + 1),
                    }
                },
                || bad.set(bad.get() + 1),
            )?;
            skipped.frequencies = bad.get();
        }
        feed.skipped = skipped;
        if feed.stops.is_empty() {
            return Err(DataError::Format("the GTFS feed has no usable stops".into()));
        }
        if feed.trips.iter().all(|t| t.count < 2) {
            return Err(DataError::Format("the GTFS feed has no usable trips".into()));
        }
        Ok(feed)
    }

    fn read_stops(&mut self, t: Table<'_>, skipped: &mut Skipped) -> Result<HashMap<String, u32>> {
        let c = ["stop_id", "stop_name", "stop_lat", "stop_lon", "location_type", "parent_station"].map(|n| t.column(n));
        let [id, name, lat, lon, kind, parent] = c;
        let mut ids: HashMap<String, u32> = HashMap::new();
        let mut parents = Vec::new();
        let bad = std::cell::Cell::new(0u64);
        t.each(
            |r| {
                let place = r.text(lon).parse::<f64>().ok().zip(r.text(lat).parse::<f64>().ok()).map(|(x, y)| Coord::new(x, y));
                // A feed with no place for a stop often writes 0, 0.
                let place = place.filter(|c| c.is_finite() && c.x.abs() <= 180.0 && c.y.abs() <= 90.0 && (c.x != 0.0 || c.y != 0.0));
                let kind = match r.text(kind) {
                    "" => 0,
                    s => match s.parse::<u8>() {
                        Ok(k @ 0..=4) => k,
                        _ => {
                            bad.set(bad.get() + 1);
                            return;
                        }
                    },
                };
                let place = place.or_else(|| matches!(kind, 3 | 4).then_some(Coord::new(f64::NAN, f64::NAN)));
                let (Some(place), false) = (place, r.text(id).is_empty() || ids.contains_key(r.text(id))) else {
                    // Generic nodes and boarding areas (3, 4) needn't have a place, and no trip calls there.
                    if kind < 3 {
                        bad.set(bad.get() + 1);
                    }
                    return;
                };
                ids.insert(r.owned(id), self.stops.len() as u32);
                self.stops.push(Stop { id: r.owned(id), name: r.owned(name), place, parent: NONE, kind, has_pathways: false });
                parents.push(r.owned(parent));
            },
            || bad.set(bad.get() + 1),
        )?;
        skipped.stops = bad.get();
        for (stop, parent) in self.stops.iter_mut().zip(parents) {
            stop.parent = ids.get(&parent).copied().unwrap_or(NONE);
        }
        Ok(ids)
    }

    fn read_services(
        &mut self,
        calendar: Option<Table<'_>>,
        exceptions: Option<Table<'_>>,
        skipped: &mut Skipped,
    ) -> Result<HashMap<String, u32>> {
        if calendar.is_none() && exceptions.is_none() {
            return Err(DataError::Format("the GTFS feed has neither calendar.txt nor calendar_dates.txt".into()));
        }
        let mut ids: HashMap<String, u32> = HashMap::new();
        let mut of = |services: &mut Vec<Service>, id: &str| -> usize {
            if let Some(&i) = ids.get(id) {
                return i as usize;
            }
            ids.insert(id.to_string(), services.len() as u32);
            services.push(Service { id: id.to_string(), ..Default::default() });
            services.len() - 1
        };
        let bad = std::cell::Cell::new(0u64);
        if let Some(t) = calendar {
            let days = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"].map(|d| t.column(d));
            let (id, start, end) = (t.column("service_id"), t.column("start_date"), t.column("end_date"));
            t.each(
                |r| {
                    let i = of(&mut self.services, r.text(id));
                    let (Some(from), Some(to)) = (Date::parse(r.text(start)), Date::parse(r.text(end))) else {
                        bad.set(bad.get() + 1);
                        return;
                    };
                    if let Some(s) = self.services.get_mut(i) {
                        s.weekdays = days.iter().enumerate().fold(0, |b, (k, c)| b | u8::from(r.text(*c) == "1") << k);
                        s.range = Some((from, to));
                    }
                },
                || bad.set(bad.get() + 1),
            )?;
        }
        if let Some(t) = exceptions {
            let (id, date, kind) = (t.column("service_id"), t.column("date"), t.column("exception_type"));
            t.each(
                |r| {
                    let (Some(day), kind @ ("1" | "2")) = (Date::parse(r.text(date)), r.text(kind)) else {
                        bad.set(bad.get() + 1);
                        return;
                    };
                    let i = of(&mut self.services, r.text(id));
                    if let Some(s) = self.services.get_mut(i) {
                        if kind == "1" { s.added.push(day) } else { s.removed.push(day) }
                    }
                },
                || bad.set(bad.get() + 1),
            )?;
        }
        skipped.calendars = bad.get();
        for s in &mut self.services {
            s.added.sort_unstable();
            s.removed.sort_unstable();
        }
        Ok(ids)
    }

    /// Reads the calls and lays them out by trip, in order, filling in the times a feed leaves out
    /// between two timed calls.
    fn read_calls(
        &mut self,
        t: Table<'_>,
        trips: &HashMap<String, u32>,
        stops: &HashMap<String, u32>,
        skipped: &mut Skipped,
        grouped: bool,
    ) -> Result<bool> {
        let mut seen = vec![false; self.trips.len()];
        let mut interleaved = false;
        let mut total = 0;
        // Allow 48 bytes per stop time in half the desktop share. The other half covers the archive and other tables.
        let max_stop_times = if cfg!(target_arch = "wasm32") { 6_000_000 } else { crate::memory::planned(100_000, 200_000_000, 2 * 48) };
        let mut dropped = 0;
        let c =
            ["trip_id", "stop_id", "stop_sequence", "arrival_time", "departure_time", "pickup_type", "drop_off_type"].map(|n| t.column(n));
        let [trip, stop, sequence, arrive, depart, pickup, drop_off] = c;
        let mut rows: Vec<(u32, u32, Call)> = Vec::new();
        let bad = std::cell::Cell::new(0u64);
        let over = std::cell::Cell::new(false);
        // A trip's calls usually follow one another: its id is looked up once.
        let mut last: (String, Option<u32>) = (String::new(), None);
        t.each(
            |r| {
                if interleaved {
                    return;
                }
                if last.0 != r.text(trip) || last.1.is_none() {
                    last = (r.owned(trip), trips.get(r.text(trip)).copied());
                }
                let time = |text: &str| match text {
                    "" => Some(UNTIMED),
                    t => parse_time(t),
                };
                let arrival = r.text(arrive);
                let departure = r.text(depart);
                let a = time(arrival);
                let d = if arrival == departure { a } else { time(departure) };
                let sequence = r.text(sequence).parse::<u32>().ok();
                let (Some(trip), Some(&stop), Some(sequence), Some(a), Some(d)) = (last.1, stops.get(r.text(stop)), sequence, a, d) else {
                    bad.set(bad.get() + 1);
                    return;
                };
                if total >= max_stop_times {
                    over.set(true);
                    return;
                }
                // One of the two stands for both.
                let (a, d) = (if a == UNTIMED { d } else { a }, if d == UNTIMED { a } else { d });
                let call = Call::new(stop, a, d, r.text(pickup) != "1", r.text(drop_off) != "1");
                total += 1;
                if grouped
                    && let Some(&(previous, ..)) = rows.last()
                    && previous != trip
                {
                    if let Some(flag) = seen.get_mut(previous as usize) {
                        *flag = true;
                    }
                    if seen.get(trip as usize) == Some(&true) {
                        interleaved = true;
                        return;
                    }
                    self.pack_calls(&mut rows, skipped, &mut dropped);
                    rows.clear();
                }
                rows.push((trip, sequence, call));
            },
            || bad.set(bad.get() + 1),
        )?;
        if over.get() {
            return Err(DataError::Format(format!("the GTFS feed has more than {max_stop_times} stop times: use a smaller feed")));
        }
        if interleaved {
            return Ok(false);
        }
        self.pack_calls(&mut rows, skipped, &mut dropped);
        skipped.calls = dropped + bad.get();
        skipped.trips += self.trips.iter().filter(|t| t.count == 0).count() as u64;
        Ok(true)
    }

    fn pack_calls(&mut self, rows: &mut [(u32, u32, Call)], skipped: &mut Skipped, dropped: &mut u64) {
        rows.sort_by_key(|r| (r.0, r.1));
        for of_trip in rows.chunk_by(|a, b| a.0 == b.0) {
            let Some(&(trip, ..)) = of_trip.first() else { continue };
            let first = self.calls.len();
            let mut before = None;
            for &(_, _, call) in of_trip {
                // A vehicle that arrives before it left the last stop is a mistake in the feed.
                let backwards = call.arrive != UNTIMED && (before.is_some_and(|b| call.arrive < b) || call.depart() < call.arrive);
                if backwards || (call.arrive == UNTIMED && before.is_none()) {
                    *dropped += 1;
                } else {
                    if call.depart() != UNTIMED {
                        before = Some(call.depart());
                    }
                    self.calls.push(call);
                }
            }
            // Calls after the last timed one have no time to give.
            while self.calls.len() > first && self.calls.last().is_some_and(|c| c.arrive == UNTIMED) {
                self.calls.pop();
                *dropped += 1;
            }
            skipped.interpolated += self.calls.get_mut(first..).map_or(0, |calls| fill_times(calls, UNTIMED));
            let count = self.calls.len() - first;
            if let Some(t) = self.trips.get_mut(trip as usize)
                && count >= 2
            {
                (t.first, t.count) = (first as u32, count as u32);
            } else {
                self.calls.truncate(first);
            }
        }
    }

    pub fn calls(&self, trip: &Trip) -> &[Call] {
        self.calls.get(trip.first as usize..trip.first as usize + trip.count as usize).unwrap_or(&[])
    }

    pub fn clocks(&self) -> Clocks {
        Clocks::of(&self.timezone)
    }

    /// The first and last day any service runs.
    pub fn span(&self) -> Option<(Date, Date)> {
        let days = || {
            let ranges = self.services.iter().filter(|s| s.weekdays != 0).filter_map(|s| s.range);
            ranges.flat_map(|(a, b)| [a, b]).chain(self.services.iter().flat_map(|s| s.added.iter().copied()))
        };
        days().min().zip(days().max())
    }

    /// Whether a trip of an earlier day may still be running on `date`, as one that leaves at 24:30
    /// is on the day after.
    pub fn runs_into(&self, date: Date) -> bool {
        // When the last vehicle of a trip repeated at a headway ends.
        let mut repeated: HashMap<u32, i32> = HashMap::new();
        for f in &self.frequencies {
            let end = repeated.entry(f.trip).or_default();
            *end = (*end).max(f.end);
        }
        (0u32..).zip(&self.trips).any(|(i, trip)| {
            let calls = self.calls(trip);
            let (Some(first), Some(last)) = (calls.first(), calls.last()) else { return false };
            let ends = repeated.get(&i).map_or(last.arrive, |end| end.saturating_add(last.arrive - first.depart()));
            (1..=ends / 86_400).any(|days| self.services.get(trip.service as usize).is_some_and(|s| s.runs(date.plus(-days))))
        })
    }

    /// Heap bytes held by the feed, including owned text and calendar exceptions.
    pub fn bytes(&self) -> usize {
        self.calls.capacity() * size_of::<Call>()
            + self.pathways.capacity() * size_of::<Pathway>()
            + self.stops.capacity() * size_of::<Stop>()
            + self.trips.capacity() * size_of::<Trip>()
            + self.routes.capacity() * size_of::<Route>()
            + self.services.capacity() * size_of::<Service>()
            + self.frequencies.capacity() * size_of::<Frequency>()
            + self.agency.capacity()
            + self.timezone.capacity()
            + self.stops.iter().map(|s| s.id.capacity() + s.name.capacity()).sum::<usize>()
            + self.trips.iter().map(|t| t.id.capacity()).sum::<usize>()
            + self.routes.iter().map(|r| r.id.capacity() + r.name.capacity()).sum::<usize>()
            + self.services.iter().map(|s| s.id.capacity() + (s.added.capacity() + s.removed.capacity()) * size_of::<Date>()).sum::<usize>()
    }

    /// What was left out or approximated, to be said.
    pub fn losses(&self) -> Vec<LossMessage> {
        let s = &self.skipped;
        let mut out = Vec::new();
        let mut say = |n: u64, code: LossCode, text: &str| {
            if n > 0 {
                out.push(LossMessage { code, text: format!("GTFS: {n} {text}") });
            }
        };
        say(
            s.stops,
            LossCode::DroppedFeature,
            "stop(s) with an invalid location type, no usable place, a missing id or an id already used, were left out",
        );
        say(s.trips, LossCode::DroppedFeature, "trip(s) with no known route, service or two usable calls were left out");
        say(s.calls, LossCode::DroppedFeature, "stop time(s) of unknown trips or stops, or with unusable times, were left out");
        say(s.calendars, LossCode::DroppedFeature, "calendar row(s) that can't be read were left out");
        say(s.pathways, LossCode::DroppedFeature, "unusable station pathway(s) left out");
        say(
            s.estimated_paths,
            LossCode::ApproximatedTravelTime,
            "station pathway time(s) estimated from length, steps, coordinates or a default distance",
        );
        say(s.interpolated, LossCode::ApproximatedTravelTime, "stop time(s) interpolated between scheduled calls");
        say(s.frequencies, LossCode::DroppedFeature, "frequency row(s) that can't be read were left out");
        let clocks = self.clocks();
        let known = self.span().map_or(clocks != Clocks::Unknown, |(first, _)| clocks.known_from(first));
        if !known && self.calls.iter().any(|c| c.arrive >= 86_400) {
            let text = format!(
                "GTFS: clock changes in the time zone '{}' aren't known for all the timetable's days: trips past midnight may be an hour out on those days",
                self.timezone
            );
            out.push(LossMessage { code: LossCode::ApproximatedTravelTime, text });
        }
        out
    }
}

/// Gives untimed calls times between the timed ones around them, evenly by call, and returns how
/// many. The first and last are timed.
fn fill_times(calls: &mut [Call], untimed: i32) -> u64 {
    let timed: Vec<(usize, i32, i32)> =
        calls.iter().enumerate().filter(|(_, c)| c.arrive != untimed).map(|(i, c)| (i, c.arrive, c.depart())).collect();
    if timed.len() == calls.len() {
        return 0;
    }
    let mut filled = 0;
    for w in timed.windows(2) {
        let &[(i, _, from), (j, to, _)] = w else { continue };
        for (k, call) in calls.iter_mut().enumerate().take(j).skip(i + 1) {
            let t = i64::from(from) + (i64::from(to) - i64::from(from)) * (k - i) as i64 / (j - i) as i64;
            call.arrive = t as i32;
            call.set_depart(t as i32);
            filled += 1;
        }
    }
    filled
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(tables: &[(&str, &str)]) -> Result<Feed> {
        Feed::read(&tables.iter().map(|(n, t)| (n.to_string(), t.as_bytes())).collect())
    }

    const STOPS: &str = "stop_id,stop_name,stop_lat,stop_lon\nA,Alpha,35.0,-90.0\nB,Beta,35.0,-89.95\nC,Gamma,35.0,-89.90\n";
    const ROUTES: &str = "route_id,route_short_name,route_long_name,route_type\nR,50,Poplar,3\n";
    const CALENDAR: &str =
        "service_id,monday,tuesday,wednesday,thursday,friday,saturday,sunday,start_date,end_date\nW,1,1,1,1,1,0,0,20250201,20250331\n";

    #[test]
    fn cache_counts_frequencies_and_service_exceptions() {
        let mut f = Feed::default();
        f.services.push(Service::default());
        let before = f.bytes();
        f.services[0].added.push(Date::parse("20250218").unwrap());
        f.services[0].removed.push(Date::parse("20250219").unwrap());
        assert!(f.bytes() >= before + 2 * size_of::<Date>());
        let before = f.bytes();
        f.frequencies.push(Frequency { trip: 0, start: 0, end: 3600, headway: 600, exact: true });
        assert!(f.bytes() >= before + size_of::<Frequency>());
    }

    #[test]
    fn table_budget_is_shared_and_checked_before_insertion() {
        let left = std::rc::Rc::new(std::cell::Cell::new(500));
        let mut count = 0;
        for success in [true, false] {
            let mut table = Table::new("id\nabc\n".as_bytes()).unwrap();
            table.budget = Some(left.clone());
            assert_eq!(table.each(|_| count += 1, || {}).is_ok(), success);
        }
        assert_eq!(count, 1);
    }

    #[test]
    fn compact_calls_keep_flags_when_times_are_filled() {
        assert_eq!(size_of::<Call>(), 12);
        for flags in 0..4 {
            let mut call = Call::new(0, UNTIMED, UNTIMED, flags & 1 != 0, flags & 2 != 0);
            for t in [UNTIMED, 0, 86400, MAX_TIME] {
                assert_eq!(call.permissions(), flags);
                call.set_depart(t);
                assert_eq!((call.depart(), call.permissions()), (t, flags));
            }
        }
    }

    #[test]
    fn times_past_midnight_and_bad_ones() {
        assert_eq!(parse_time("7:05:00"), Some(25_500));
        assert_eq!(parse_time(" 25:10:30"), Some(90_630));
        assert_eq!(parse_time("08:15"), Some(29_700));
        for bad in [
            "",
            "8",
            "8:60:00",
            "a:00:00",
            "1:2:3:4",
            "-1:00:00",
            "999:00:00",
            "8:00:+1",
            "0:2:",
            "08::0",
            "8:0000",
            "8:0:0000",
            "8:00:00:",
        ] {
            assert_eq!(parse_time(bad), None, "{bad}");
        }
    }

    #[test]
    fn calendars_with_exceptions() {
        let f = feed(&[
            ("agency.txt", "agency_id,agency_name,agency_timezone\n1,MATA,America/Chicago\n"),
            ("stops.txt", STOPS),
            ("routes.txt", ROUTES),
            ("calendar.txt", CALENDAR),
            ("calendar_dates.txt", "service_id,date,exception_type\nW,20250217,2\nH,20250217,1\nW,20250222,1\nW,2025,1\nW,20250223,3\n"),
            ("trips.txt", "route_id,service_id,trip_id\nR,W,t1\nR,H,t2\nR,none,t3\n"),
            ("stop_times.txt", "trip_id,arrival_time,departure_time,stop_id,stop_sequence\nt1,8:00:00,8:00:00,A,1\nt1,8:10:00,8:10:00,B,2\nt2,9:00:00,9:00:00,A,1\nt2,9:10:00,9:10:00,B,2\n"),
        ])
        .unwrap();
        let runs = |service: usize, day: &str| f.services[service].runs(Date::parse(day).unwrap());
        assert!(runs(0, "20250218") && !runs(0, "20250217") && runs(0, "20250222") && !runs(0, "20250223") && !runs(0, "20250401"));
        assert!(runs(1, "20250217") && !runs(1, "20250218"));
        assert_eq!((f.skipped.calendars, f.skipped.trips), (2, 1));
        assert_eq!(f.losses().len(), 2);
        assert_eq!((f.agency.as_str(), f.clocks()), ("MATA", Clocks::NorthAmerica));
    }

    #[test]
    fn interleaved_calls_retry_without_counting_interpolation_twice() {
        let read = |extra: &str| {
            let times =
                format!("trip_id,arrival_time,departure_time,stop_id,stop_sequence\na,8:00:00,,A,1\na,,,B,2\na,8:10:00,,C,3\n{extra}");
            feed(&[
                ("stops.txt", STOPS),
                ("routes.txt", ROUTES),
                ("calendar.txt", CALENDAR),
                ("trips.txt", "route_id,service_id,trip_id\nR,W,a\nR,W,b\n"),
                ("stop_times.txt", &times),
            ])
            .unwrap()
        };
        let grouped = read("a,8:12:00,,C,4\nb,9:00:00,,B,1\nb,9:05:00,,A,2\n");
        let mixed = read("b,9:00:00,,B,1\na,8:12:00,,C,4\nb,9:05:00,,A,2\n");
        assert_eq!(mixed.skipped.interpolated, 1);
        assert!(
            mixed.losses().iter().any(|l| l.code == LossCode::ApproximatedTravelTime && l.text.contains("1 stop time(s) interpolated"))
        );
        assert_eq!(mixed.skipped, grouped.skipped);
        assert_eq!(mixed.calls, grouped.calls);
        assert_eq!(mixed.trips, grouped.trips);
    }

    #[test]
    fn calls_are_ordered_filled_in_and_checked() {
        let f = feed(&[
            ("stops.txt", STOPS),
            ("routes.txt", ROUTES),
            ("calendar.txt", CALENDAR),
            ("trips.txt", "route_id,service_id,trip_id,block_id\nR,W,t1,b\nR,W,t2,b\nR,W,t3,\n"),
            // Out of order, untimed in the middle, one running backwards, one at no stop.
            ("stop_times.txt", "trip_id,arrival_time,departure_time,stop_id,stop_sequence,pickup_type\nt1,8:10:00,8:10:00,C,30,1\nt1,,,B,20,0\nt1,8:00:00,,A,10,0\nt2,9:00:00,9:00:00,A,1,0\nt2,8:00:00,8:00:00,B,2,0\nt2,9:20:00,9:21:00,C,3,0\nt3,9:00:00,9:00:00,Z,1,0\nt3,9:05:00,9:05:00,A,2,0\n"),
        ])
        .unwrap();
        let calls = f.calls(&f.trips[0]);
        assert_eq!(calls.iter().map(|c| (c.stop, c.arrive)).collect::<Vec<_>>(), [(0, 28_800), (1, 29_100), (2, 29_400)]);
        assert_eq!(calls[2].permissions(), 2);
        assert_eq!(f.calls(&f.trips[1]).len(), 2);
        assert!(f.calls(&f.trips[2]).is_empty());
        assert_eq!(f.trips[0].block, f.trips[1].block);
        assert_eq!(f.skipped, Skipped { calls: 2, trips: 1, interpolated: 1, ..Default::default() });
    }

    #[test]
    fn streamed_stop_times_can_be_reopened_and_a_late_checksum_error_is_fatal() {
        let mut times = String::from(
            "trip_id,arrival_time,departure_time,stop_id,stop_sequence\na,8:00:00,,A,1\nb,9:00:00,,A,1\na,8:05:00,,B,2\nb,9:05:00,,B,2\n",
        );
        // Leave the checksum check beyond the CSV header and first read window.
        times.push_str(&"\n".repeat(150_000));
        let mut archive = crate::zip::write(&[
            ("stops.txt".into(), STOPS.as_bytes().to_vec()),
            ("routes.txt".into(), ROUTES.as_bytes().to_vec()),
            ("calendar.txt".into(), CALENDAR.as_bytes().to_vec()),
            ("trips.txt".into(), b"route_id,service_id,trip_id\nR,W,a\nR,W,b\n".to_vec()),
            ("stop_times.txt".into(), times.into_bytes()),
        ])
        .unwrap();
        let feed = Feed::read_zip(&archive).unwrap();
        assert_eq!(feed.calls.len(), 4);
        let directory = archive.windows(4).rposition(|s| s == b"PK\x01\x02").unwrap();
        archive[directory + 16] ^= 1;
        assert!(Feed::read_zip(&archive).unwrap_err().to_string().contains("checksum"));
    }

    #[test]
    fn days_before_the_clock_rule_began_are_reported() {
        let calendar = |year: &str| CALENDAR.replace("2025", year);
        for (year, said) in [("2006", 1), ("2025", 0)] {
            let f = feed(&[
                ("agency.txt", "agency_name,agency_timezone\nMATA,America/Chicago\n"),
                ("stops.txt", STOPS),
                ("routes.txt", ROUTES),
                ("calendar.txt", &calendar(year)),
                ("trips.txt", "route_id,service_id,trip_id\nR,W,t1\n"),
                (
                    "stop_times.txt",
                    "trip_id,arrival_time,departure_time,stop_id,stop_sequence\nt1,23:55:00,23:55:00,A,1\nt1,24:10:00,24:10:00,B,2\n",
                ),
            ])
            .unwrap();
            let clocks =
                f.losses().iter().filter(|l| l.code == LossCode::ApproximatedTravelTime && l.text.contains("clock changes")).count();
            assert_eq!(clocks, said, "{year}");
            // 31 March is the last service day, a weekday in both years, and its trip ends after midnight.
            let runs = |day: &str| f.runs_into(Date::parse(&format!("{year}{day}")).unwrap());
            assert_eq!((runs("0401"), runs("0402")), (true, false), "{year}");
        }
    }

    #[test]
    fn a_clean_feed_says_nothing_and_a_broken_one_is_refused() {
        let times = "trip_id,arrival_time,departure_time,stop_id,stop_sequence\nt1,8:00:00,8:00:00,A,1\nt1,8:10:00,8:10:00,B,2\n";
        let tables = [
            ("stops.txt", STOPS),
            ("routes.txt", ROUTES),
            ("calendar.txt", CALENDAR),
            ("trips.txt", "\u{feff}route_id,service_id,trip_id\nR,W,t1\n"),
            ("stop_times.txt", times),
        ];
        assert!(feed(&tables).unwrap().losses().is_empty());
        for missing in 0..tables.len() {
            let some: Vec<_> = tables.iter().enumerate().filter(|(i, _)| *i != missing).map(|(_, t)| *t).collect();
            let e = feed(&some).unwrap_err().to_string();
            assert!(e.contains("GTFS"), "{e}");
        }
        assert!(Feed::read_zip(b"not a zip").is_err());
        let zip = crate::zip::write(&tables.map(|(n, t)| (format!("google_transit/{n}"), t.as_bytes().to_vec()))).unwrap();
        assert_eq!(Feed::read_zip(&zip).unwrap().trips.len(), 1);
        let mut entries = tables.map(|(n, t)| (format!("first/{n}"), t.as_bytes().to_vec())).to_vec();
        entries.push(("second/STOPS.TXT".into(), STOPS.as_bytes().to_vec()));
        let mixed = crate::zip::write(&entries).unwrap();
        assert!(Feed::read_zip(&mixed).unwrap_err().to_string().contains("more than one GTFS stops.txt"));
        for cut in (0..zip.len()).step_by(7) {
            let _ = Feed::read_zip(&zip[..cut]);
        }
    }
}
