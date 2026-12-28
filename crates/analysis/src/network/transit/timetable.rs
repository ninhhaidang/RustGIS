//! What runs around one day, laid out for searching: trips that call at the same stops lie together
//! in the order they run, so the next one after a time is found by halving.

use std::collections::HashMap;

use rustgis_data::Result;
use rustgis_geom::wgs84_distance_m;

use crate::network::transit::date::Date;
use crate::network::transit::gtfs::{Call, Feed, NONE};

/// How far apart a trip may end and the vehicle's next one start for riders to stay aboard.
const STAY_ABOARD_M: f64 = 200.0;
/// The most trips a headway is spelled out into.
const MAX_REPEATS: i32 = 5000;

/// Trips that call at the same stops, none overtaking another.
#[derive(Clone, Debug)]
pub(crate) struct Pattern {
    /// The stops, in [`Timetable::stops`].
    first_stop: u32,
    pub(crate) len: u32,
    /// The first of its trips, in [`Timetable::trips`], and how many.
    pub(crate) first_trip: u32,
    pub(crate) trips: u32,
    /// Its calls, in [`Timetable::times`]: trip by trip.
    first_time: u32,
    /// For trips repeated at a headway: seconds between them, and the first and last times the
    /// first stop is left. Its one trip's times count from the first stop.
    pub(crate) headway: Option<(i32, i32, i32)>,
}

/// One running of a trip.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Run {
    /// The trip, in [`Feed::trips`].
    pub(crate) trip: u32,
    pub(crate) pattern: u32,
    /// The run the same vehicle goes on as, with riders aboard, or [`NONE`].
    pub(crate) next: u32,
}

/// A stop as patterns see it: which call at it, and where along them.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Passing {
    pub(crate) pattern: u32,
    pub(crate) position: u32,
}

/// The trips running around a day, in seconds from that day's start (twelve hours before noon).
#[derive(Clone, Debug)]
pub struct Timetable {
    pub date: Date,
    pub(crate) patterns: Vec<Pattern>,
    pub(crate) trips: Vec<Run>,
    /// Arrival and departure of each call.
    times: Vec<(i32, i32)>,
    /// Each pattern's stops, and whether riders may board (bit 0) and alight (bit 1) there.
    stops: Vec<(u32, u8)>,
    first_passing: Vec<u32>,
    passing: Vec<Passing>,
    /// Trips running on the day itself.
    pub running: usize,
}

struct Draft {
    route: u32,
    trips: Vec<(u32, u32, i32)>,
    headway: Option<(i32, i32, i32)>,
}

impl Timetable {
    /// The trips of the services that run on `date`, the day before (which may still be running)
    /// and the day after (for journeys past midnight).
    pub fn new(feed: &Feed, date: Date) -> Result<Timetable> {
        let clocks = feed.clocks();
        // (trip, day, shift in seconds), by the stops called at.
        let mut by_stops: HashMap<Vec<(u32, u8)>, Vec<Draft>, foldhash::fast::FixedState> = HashMap::default();
        let mut order: Vec<Vec<(u32, u8)>> = Vec::new();
        let mut repeated: HashMap<u32, Vec<usize>> = HashMap::new();
        for (i, f) in feed.frequencies.iter().enumerate() {
            repeated.entry(f.trip).or_default().push(i);
        }
        let mut runs: Vec<(u32, u32, i32)> = Vec::new();
        let mut waits: Vec<(u32, i32, i32, i32)> = Vec::new();
        let mut running = 0;
        // Seven-day calls, plus a departure window of six hours and up to 24 hours of travel.
        // Frequencies can shift an entire week-long trip by up to a further week.
        let mut left = if cfg!(target_arch = "wasm32") { 12_000_000 } else { rustgis_data::memory::planned(100_000, 150_000_000, 64) };
        let mut reserve = |calls: usize, runs: usize| -> Result<()> {
            left = left
                .checked_sub((calls + 4).saturating_mul(runs))
                .ok_or_else(|| rustgis_data::DataError::Format("Expanded timetable is too large. Use a smaller feed.".into()))?;
            Ok(())
        };
        let first_day = if repeated.is_empty() { -7 } else { -14 };
        for ahead in first_day..=2 {
            let day = (ahead - first_day) as u32;
            let shift = clocks.seconds_to(date, ahead);
            let on: Vec<bool> = feed.services.iter().map(|s| s.runs(date.plus(ahead))).collect();
            for (i, trip) in feed.trips.iter().enumerate() {
                if i.is_multiple_of(4096) {
                    crate::control::check()?;
                }
                let calls = feed.calls(trip);
                let (Some(first), Some(last)) = (calls.first(), calls.last()) else { continue };
                if !on.get(trip.service as usize).copied().unwrap_or(false) {
                    continue;
                }
                running += usize::from(ahead == 0);
                let Some(frequencies) = repeated.get(&(i as u32)) else {
                    if last.arrive + shift >= 0 {
                        reserve(calls.len(), 1)?;
                        runs.push((i as u32, day, shift));
                    }
                    continue;
                };
                for f in frequencies.iter().filter_map(|k| feed.frequencies.get(*k)) {
                    if f.end + shift + last.arrive - first.depart() < 0 {
                        continue;
                    }
                    if f.exact {
                        let many = (f.end - f.start - 1) / f.headway + 1;
                        if many > MAX_REPEATS {
                            return Err(rustgis_data::DataError::Format(format!(
                                "GTFS frequency expands to {many} trips, above {MAX_REPEATS}. Split the interval."
                            )));
                        }
                        reserve(calls.len(), many as usize)?;
                        runs.extend((0..many).map(|k| (i as u32, day, shift + f.start + k * f.headway - first.depart())));
                    } else {
                        reserve(calls.len(), 1)?;
                        waits.push((i as u32, f.headway, f.start + shift, f.end + shift));
                    }
                }
            }
        }
        let calls_of = |trip: u32| feed.trips.get(trip as usize).map(|t| feed.calls(t)).unwrap_or(&[]);
        let key = |calls: &[Call]| calls.iter().map(|c| (c.stop, c.permissions())).collect::<Vec<_>>();
        // In the order they start, each joins the first group whose last trip it doesn't overtake.
        runs.sort_by_key(|&(trip, _, shift)| (calls_of(trip).first().map_or(0, |c| c.depart() + shift), trip));
        // Overtaking trips may each form their own group. Bound even a quadratic scan.
        let mut comparisons = 250_000_000usize;
        for (i, &(trip, day, shift)) in runs.iter().enumerate() {
            if i.is_multiple_of(4096) {
                crate::control::check()?;
            }
            let calls = calls_of(trip);
            let groups = by_stops.entry(key(calls)).or_insert_with_key(|k| {
                order.push(k.clone());
                Vec::new()
            });
            let route = feed.trips.get(trip as usize).map_or(0, |t| t.route);
            // A later vehicle may serve a different onward trip even if it never overtakes.
            if feed.trips.get(trip as usize).is_some_and(|t| t.block != NONE) {
                groups.push(Draft { route: NONE, trips: vec![(trip, day, shift)], headway: None });
                continue;
            }
            let mut found = false;
            for (index, g) in groups.iter_mut().enumerate() {
                if index != 0 && index.is_multiple_of(1024) {
                    crate::control::check()?;
                }
                let cost = if g.route == route { calls.len().max(1) } else { 1 };
                comparisons = comparisons.checked_sub(cost).ok_or_else(|| {
                    rustgis_data::DataError::Format("too many overlapping GTFS trip patterns to compare. Use a smaller timetable".into())
                })?;
                if g.route == route
                    && g.trips.last().is_some_and(|&(t, _, s)| {
                        calls_of(t).iter().zip(calls).all(|(a, b)| a.arrive + s <= b.arrive + shift && a.depart() + s <= b.depart() + shift)
                    })
                {
                    g.trips.push((trip, day, shift));
                    found = true;
                    break;
                }
            }
            if !found {
                groups.push(Draft { route, trips: vec![(trip, day, shift)], headway: None });
            }
        }
        for (trip, headway, start, end) in waits {
            let calls = calls_of(trip);
            let groups = by_stops.entry(key(calls)).or_insert_with_key(|k| {
                order.push(k.clone());
                Vec::new()
            });
            let shift = -calls.first().map_or(0, |c| c.depart());
            let route = feed.trips.get(trip as usize).map_or(0, |t| t.route);
            groups.push(Draft { route, trips: vec![(trip, NONE, shift)], headway: Some((headway, start, end)) });
        }
        let mut out = Timetable {
            date,
            patterns: Vec::new(),
            trips: Vec::new(),
            times: Vec::new(),
            stops: Vec::new(),
            first_passing: Vec::new(),
            passing: Vec::new(),
            running,
        };
        let mut days = Vec::new();
        for stops in order {
            for g in by_stops.remove(&stops).unwrap_or_default() {
                let pattern = out.patterns.len() as u32;
                if pattern.is_multiple_of(4096) {
                    crate::control::check()?;
                }
                out.patterns.push(Pattern {
                    first_stop: out.stops.len() as u32,
                    len: stops.len() as u32,
                    first_trip: out.trips.len() as u32,
                    trips: g.trips.len() as u32,
                    first_time: out.times.len() as u32,
                    headway: g.headway,
                });
                out.stops.extend_from_slice(&stops);
                for (trip, day, shift) in g.trips {
                    out.trips.push(Run { trip, pattern, next: NONE });
                    days.push(day);
                    out.times.extend(calls_of(trip).iter().map(|c| (c.arrive + shift, c.depart() + shift)));
                }
            }
        }
        out.follow_vehicles(feed, &days);
        crate::control::check()?;
        out.index(feed.stops.len());
        Ok(out)
    }

    /// Finds the trip each vehicle goes on as: the next of its block that day, from about where the
    /// last one ended.
    fn follow_vehicles(&mut self, feed: &Feed, days: &[u32]) {
        let mut blocks: Vec<(u32, u32, i32, i32, u32)> = Vec::new();
        for (i, (run, &day)) in self.trips.iter().zip(days).enumerate() {
            let block = feed.trips.get(run.trip as usize).map_or(NONE, |t| t.block);
            let times = self.times_of(i as u32);
            if let (true, Some(first), Some(last)) = (block != NONE && day != NONE, times.first(), times.last()) {
                blocks.push((day, block, first.1, last.0, i as u32));
            }
        }
        blocks.sort_unstable();
        for w in blocks.windows(2) {
            let &[a, b] = w else { continue };
            if (a.0, a.1) != (b.0, b.1) || b.2 < a.3 {
                continue;
            }
            let end = |run: u32, last: bool| {
                let pattern = self.trips.get(run as usize).and_then(|r| self.patterns.get(r.pattern as usize))?;
                let stops = self.stops_of(pattern);
                let stop = if last { stops.last() } else { stops.first() }?.0;
                feed.stops.get(stop as usize).map(|s| s.place)
            };
            if let (Some(from), Some(to)) = (end(a.4, true), end(b.4, false))
                && wgs84_distance_m(from, to) <= STAY_ABOARD_M
                && let Some(run) = self.trips.get_mut(a.4 as usize)
            {
                run.next = b.4;
            }
        }
    }

    /// Lists the patterns that call at each stop.
    fn index(&mut self, stops: usize) {
        let mut found: Vec<(u32, u32, u32)> = Vec::with_capacity(self.stops.len());
        for (p, pattern) in self.patterns.iter().enumerate() {
            found.extend(self.stops_of(pattern).iter().enumerate().map(|(i, s)| (s.0, p as u32, i as u32)));
        }
        found.sort_unstable();
        self.first_passing = vec![0; stops + 1];
        for f in &found {
            if let Some(n) = self.first_passing.get_mut(f.0 as usize + 1) {
                *n += 1;
            }
        }
        let mut sum = 0;
        for n in &mut self.first_passing {
            sum += *n;
            *n = sum;
        }
        self.passing = found.into_iter().map(|(_, pattern, position)| Passing { pattern, position }).collect();
    }

    pub(crate) fn stops_of(&self, p: &Pattern) -> &[(u32, u8)] {
        self.stops.get(p.first_stop as usize..(p.first_stop + p.len) as usize).unwrap_or(&[])
    }

    /// The calls of a run, as (arrival, departure).
    pub(crate) fn times_of(&self, run: u32) -> &[(i32, i32)] {
        let Some(p) = self.trips.get(run as usize).and_then(|r| self.patterns.get(r.pattern as usize)) else { return &[] };
        let first = p.first_time as usize + (run - p.first_trip) as usize * p.len as usize;
        self.times.get(first..first + p.len as usize).unwrap_or(&[])
    }

    pub(crate) fn passing(&self, stop: u32) -> &[Passing] {
        let s = stop as usize;
        match (self.first_passing.get(s), self.first_passing.get(s + 1)) {
            (Some(&a), Some(&b)) => self.passing.get(a as usize..b as usize).unwrap_or(&[]),
            _ => &[],
        }
    }

    /// The first run of a pattern that leaves its `position`th stop at `time` or later, among those
    /// before `before`.
    pub(crate) fn next_run(&self, p: &Pattern, position: usize, time: i32, before: u32) -> Option<u32> {
        let leaves = |k: u32| self.times.get(p.first_time as usize + k as usize * p.len as usize + position).map_or(i32::MAX, |t| t.1);
        let (mut a, end) = (0, before.min(p.first_trip + p.trips) - p.first_trip);
        let mut b = end;
        while a < b {
            let mid = a + (b - a) / 2;
            if leaves(mid) < time { a = mid + 1 } else { b = mid }
        }
        (a < end).then_some(p.first_trip + a)
    }

    /// Heap bytes held.
    pub fn bytes(&self) -> usize {
        self.patterns.capacity() * size_of::<Pattern>()
            + self.trips.capacity() * size_of::<Run>()
            + self.times.capacity() * 8
            + self.stops.capacity() * 8
            + self.first_passing.capacity() * 4
            + self.passing.capacity() * 8
    }

    /// How many groups of trips that call at the same stops there are.
    pub fn pattern_count(&self) -> usize {
        self.patterns.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn feed(tables: &[(&str, &str)]) -> Result<Feed> {
        Feed::read(&tables.iter().map(|(n, t)| (n.to_string(), t.as_bytes())).collect())
    }

    const STOPS: &str = "stop_id,stop_name,stop_lat,stop_lon\nA,Alpha,35.0,-90.0\nB,Beta,35.0,-89.95\nC,Gamma,35.0,-89.90\n";
    const ROUTES: &str = "route_id,route_short_name,route_long_name,route_type\nR,50,Poplar,3\n";
    #[test]
    fn agencies_share_a_clock_and_service_can_run_on_listed_dates_alone() {
        let read = |agency| {
            feed(&[
                ("agency.txt", agency),
                ("stops.txt", STOPS),
                ("routes.txt", ROUTES),
                ("calendar_dates.txt", "service_id,date,exception_type\nH,20260926,1\nH,20270403,1\n"),
                ("trips.txt", "route_id,service_id,trip_id\nR,H,t1\n"),
                (
                    "stop_times.txt",
                    "trip_id,arrival_time,departure_time,stop_id,stop_sequence\nt1,23:30:00,23:30:00,A,1\nt1,25:15:00,25:15:00,B,2\n",
                ),
            ])
        };
        let f = read("agency_name,agency_timezone\nA,Pacific/Auckland\nB,Pacific/Auckland\n").unwrap();
        assert!(f.losses().is_empty());
        assert!(f.services[0].runs(Date::parse("20260926").unwrap()));
        assert!(!f.services[0].runs(Date::parse("20260927").unwrap()));
        // The previous service day's 25:15 is 01:15 local on either side of the change.
        for (date, arrival) in [("20260927", 8100), ("20270404", 900)] {
            let day = crate::network::transit::timetable::Timetable::new(&f, Date::parse(date).unwrap()).unwrap();
            assert_eq!(day.running, 0);
            assert_eq!(day.times_of(0).last().unwrap().0, arrival);
        }
        let err = read("agency_name,agency_timezone\nA,Pacific/Auckland\nB,America/Chicago\n").unwrap_err();
        assert!(err.to_string().contains("share a time zone"));
    }
}
