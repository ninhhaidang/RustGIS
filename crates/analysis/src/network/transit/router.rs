//! The earliest arrival by walking and transit: the round-based search of Delling, Pajor and
//! Werneck ("Round-Based Public Transit Routing", 2012) over a [`Timetable`], with walks along the
//! streets at both ends and between stops.
//!
//! Times are seconds from the start of the timetable's day. A walk to the first stop starts at the
//! departure asked for: waiting there counts, as it does for someone who leaves then.

mod pathways;
use pathways::{Access, Paths};
use rustgis_data::loss::{LossCode, LossMessage};
use rustgis_data::{DataError, Result};
use rustgis_geom::Coord;

use crate::network::transit::gtfs::{Feed, NONE};
use crate::network::transit::timetable::Timetable;
use crate::network::walk::{Link, Pace, Search, Seed, Walk};

/// A time never reached.
pub const NEVER: i32 = i32::MAX;
/// The most rides a search takes, whatever is asked.
const MAX_RIDES: usize = 16;

/// The conventions a travel time is measured by. Two programs agree only when these do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rules {
    pub pace: Pace,
    /// Seconds to spare before boarding the first vehicle.
    pub board_slack: i32,
    /// Seconds to spare between leaving one vehicle and boarding the next, walks aside.
    pub transfer_slack: i32,
    /// The longest walk to the first stop, from the last one, between two, and all the way, in seconds.
    pub access: i32,
    pub egress: i32,
    pub transfer: i32,
    pub direct: i32,
    pub rides: usize,
    /// The part of a headway waited for a vehicle that runs at a headway with no set times: 1 for
    /// the longest wait, 0.5 for the average.
    pub headway_wait: f32,
    /// How far a place or a stop may be from the nearest street, in metres.
    pub snap_m: f64,
}

impl Default for Rules {
    /// Walking times include the distance to the nearest street and waits at crossings.
    fn default() -> Self {
        Rules {
            pace: Pace { metres_per_second: 1.33, steps: 3.0, off_street: 1.0, signals: 15.0, turns: 0.05 },
            board_slack: 0,
            transfer_slack: 120,
            access: 45 * 60,
            egress: 45 * 60,
            transfer: 30 * 60,
            direct: 4 * 3600,
            rides: 8,
            headway_wait: 1.0,
            snap_m: 1000.0,
        }
    }
}

/// The streets and stops of a region, joined: what stays the same whatever the day and time.
pub struct Network {
    pub walk: Walk,
    pub feed: Feed,
    pub rules: Rules,
    /// Where each stop meets the streets.
    links: Vec<Box<[Access]>>,
    station_walks: StationWalks,
    /// The walks between stops, in seconds, by the stop they start from.
    first: Vec<u32>,
    transfers: Vec<(u32, i32)>,
    /// Stops that trips call at but no street comes near.
    pub unlinked: u64,
}

#[derive(Default)]
struct StationWalks {
    missing_doors: usize,
    inferred: usize,
    skipped: usize,
}

const ENTRANCE_SNAP_M: f64 = 40.0;
const STATION_WALK_M: f64 = 500.0;
const PLATFORM_WALK_M: f64 = 100.0;

struct StationPoint {
    index: usize,
    place: Coord,
    link: Option<Link>,
    entrance: bool,
}

/// A platform can meet several disconnected streets. Only use entrances declared by
/// its own station, and never infer two-way paths over explicit GTFS pathways.
fn stop_links(walk: &Walk, feed: &Feed, called: &[bool], rules: Rules, paths: &mut Paths) -> Result<(Vec<Box<[Access]>>, StationWalks)> {
    let mut stations = std::collections::HashMap::<u32, Vec<_>>::new();
    for (i, stop) in feed.stops.iter().enumerate() {
        if i % 1024 == 0 {
            crate::control::check()?;
        }
        if stop.kind == 2 && feed.stops.get(stop.parent as usize).is_some_and(|s| s.kind == 1 && !s.has_pathways) {
            stations.entry(stop.parent).or_default().push(StationPoint {
                index: i,
                place: stop.place,
                link: walk.link(stop.place, rules.snap_m.min(ENTRANCE_SNAP_M)),
                entrance: true,
            });
        }
    }
    // A rider arriving on one platform may need the opposite platform's mapped path.
    // Keep these short walks within stations that actually declare entrances.
    for (i, (stop, &used)) in feed.stops.iter().zip(called).enumerate() {
        if i % 1024 == 0 {
            crate::control::check()?;
        }
        if used
            && stop.kind == 0
            && let Some(group) = stations.get_mut(&stop.parent)
        {
            group.push(StationPoint {
                index: i,
                place: stop.place,
                link: walk.link(stop.place, rules.snap_m.min(ENTRANCE_SNAP_M)),
                entrance: false,
            });
        }
    }
    let mut links = Vec::with_capacity(called.len());
    let mut counts = StationWalks { missing_doors: paths.missing_doors, ..StationWalks::default() };
    let limit = rustgis_data::memory::planned(100_000, 2_000_000, 128);
    for (i, (stop, &used)) in feed.stops.iter().zip(called).enumerate() {
        if i % 1024 == 0 {
            crate::control::check()?;
        }
        if used && stop.has_pathways {
            links.push(paths.entrances.remove(&(i as u32)).unwrap_or_default().into_boxed_slice());
            continue;
        }
        let mut points = Vec::new();
        if used {
            if let Some(link) = walk.link(stop.place, rules.snap_m) {
                points.push(Access::from(link));
            }
            if stop.kind == 0
                && let Some(group) = stations.get(&stop.parent)
            {
                if group.len() > limit.saturating_sub(counts.inferred + counts.skipped) {
                    return Err(DataError::Format(format!("more than {limit} station links; use a smaller GTFS feed")));
                }
                for (j, point) in group.iter().enumerate() {
                    if j.is_multiple_of(1024) {
                        crate::control::check()?;
                    }
                    if i == point.index {
                        continue;
                    }
                    let distance = rustgis_geom::wgs84_distance_m(point.place, stop.place);
                    if !point.entrance && distance > PLATFORM_WALK_M {
                        counts.skipped += 1;
                        continue;
                    }
                    if let Some(mut link) = point.link
                        && distance <= STATION_WALK_M
                    {
                        link.off += distance as f32;
                        points.push(Access::from(link));
                        counts.inferred += 1;
                    } else {
                        counts.skipped += 1;
                    }
                }
            }
        }
        links.push(points.into_boxed_slice());
    }
    Ok((links, counts))
}

fn walk_time(search: &Search, walk: &Walk, links: &[Access], pace: Pace, enter: bool) -> f32 {
    links.iter().map(|l| search.at(walk, &l.link, pace) + if enter { l.enter } else { l.exit }).fold(f32::INFINITY, f32::min)
}

/// Stops on each junction's incident streets. A short linked list per node
/// avoids a vector allocation for every junction. Discarded after setup.
struct Targets {
    first: Vec<u32>,
    entries: Vec<(u32, u32)>,
}

impl Targets {
    fn new(walk: &Walk, links: &[Box<[Access]>]) -> Result<Self> {
        let mut first = vec![NONE; walk.node_count()];
        let mut entries = Vec::new();
        for (stop, points) in links.iter().enumerate() {
            if stop.is_multiple_of(1024) {
                crate::control::check()?;
            }
            for node in points.iter().filter_map(|p| walk.endpoints(&p.link)).flatten() {
                if let Some(head) = first.get_mut(node as usize) {
                    let next = entries.len() as u32;
                    entries.push((stop as u32, *head));
                    *head = next;
                }
            }
        }
        Ok(Self { first, entries })
    }

    fn mark(&self, node: u32, candidates: &mut [u64]) {
        let mut at = self.first.get(node as usize).copied().unwrap_or(NONE);
        while let Some(&(stop, next)) = self.entries.get(at as usize) {
            if let Some(word) = candidates.get_mut(stop as usize / 64) {
                *word |= 1u64 << (stop % 64);
            }
            at = next;
        }
    }
}

impl Network {
    /// Links every stop to the streets and measures the walks between stops, on several threads.
    pub fn new(walk: Walk, feed: Feed, rules: Rules) -> Result<Network> {
        let mut called = vec![false; feed.stops.len()];
        for call in feed.trips.iter().flat_map(|t| feed.calls(t)) {
            if let Some(c) = called.get_mut(call.stop as usize) {
                *c = true;
            }
        }
        let mut paths = Paths::new(&feed, &walk, &called, rules)?;
        let (links, station_walks) = stop_links(&walk, &feed, &called, rules, &mut paths)?;
        let unlinked = links.iter().zip(&called).filter(|(l, c)| **c && l.is_empty()).count() as u64;
        let targets = Targets::new(&walk, &links)?;
        let words = links.len().div_ceil(64);
        let stops: Vec<u32> = (0..links.len() as u32).collect();
        let limit = rules.transfer as f32;
        // Keep the per-stop lists and the packed copy within the same allowance.
        // A worker cannot query physical RAM. Reserve at most 32 MiB for the
        // transient lists and packed transfers together at 24 bytes per pair.
        let limit_pairs =
            if cfg!(target_arch = "wasm32") { (32 << 20) / 24 } else { rustgis_data::memory::planned(100_000, 100_000_000, 24) };
        let pairs = std::sync::atomic::AtomicUsize::new(0);
        crate::control::begin(stops.len());
        let found = crate::parallel::try_map_each_on(
            &stops,
            crate::parallel::threads_for_scratch(stops.len(), 2, Search::bytes(&walk).saturating_add(words.saturating_mul(8))),
            || (Search::new(&walk), vec![0u64; words]),
            |(search, candidates), _, &from| {
                let mut out: Vec<(u32, i32)> = Vec::new();
                let Some(points) = links.get(from as usize) else { return Ok(out) };
                let seeds: Vec<_> =
                    points.iter().filter(|p| p.exit <= limit).map(|p| Seed { link: p.link, time: p.exit, until: limit }).collect();
                if seeds.is_empty() && !feed.stops.get(from as usize).is_some_and(|s| s.has_pathways && s.kind == 0) {
                    return Ok(out);
                }
                search.run(&walk, &seeds, rules.pace, limit, false)?;
                // Only evaluate stops on reached streets or connected indoors.
                // Enumerate set bits in stop order to preserve tie breaking.
                for node in search.candidate_nodes(&walk) {
                    targets.mark(node, candidates);
                }
                let inside = paths.transfers.get(&from);
                if let Some(paths) = inside {
                    for &(to, _) in paths {
                        if let Some(word) = candidates.get_mut(to as usize / 64) {
                            *word |= 1u64 << (to % 64);
                        }
                    }
                }
                for (i, word) in candidates.iter_mut().enumerate() {
                    if i.is_multiple_of(64) {
                        crate::control::check()?;
                    }
                    while *word != 0 {
                        let to = i * 64 + word.trailing_zeros() as usize;
                        *word &= *word - 1;
                        if to as u32 == from {
                            continue;
                        }
                        let Some(l) = links.get(to) else { continue };
                        let mut t = walk_time(search, &walk, l, rules.pace, true);
                        if let Some(paths) = inside
                            && let Ok(j) = paths.binary_search_by_key(&(to as u32), |&(stop, _)| stop)
                            && let Some(&(_, seconds)) = paths.get(j)
                        {
                            t = t.min(seconds);
                        }
                        if t <= limit {
                            if pairs.fetch_add(1, std::sync::atomic::Ordering::Relaxed) >= limit_pairs {
                                return Err(DataError::Format(format!(
                                    "more than {limit_pairs} walking transfers; use a smaller GTFS feed"
                                )));
                            }
                            out.push((to as u32, t.round() as i32));
                        }
                    }
                }
                out.shrink_to_fit();
                Ok(out)
            },
        )?;
        let mut first = Vec::with_capacity(found.len() + 1);
        first.push(0);
        let mut transfers = Vec::with_capacity(found.iter().map(Vec::len).sum());
        for f in found {
            transfers.extend(f);
            first.push(transfers.len() as u32);
        }
        Ok(Network { walk, feed, rules, links, first, transfers, unlinked, station_walks })
    }

    fn walks_from(&self, stop: u32) -> &[(u32, i32)] {
        let s = stop as usize;
        match (self.first.get(s), self.first.get(s + 1)) {
            (Some(&a), Some(&b)) => self.transfers.get(a as usize..b as usize).unwrap_or(&[]),
            _ => &[],
        }
    }

    /// A place's link to the streets, or `None` when none is near enough.
    pub fn link(&self, at: Coord) -> Option<Link> {
        self.walk.link(at, self.rules.snap_m)
    }

    /// Heap bytes held.
    pub fn bytes(&self) -> usize {
        self.walk.bytes()
            + self.feed.bytes()
            + self.links.capacity() * size_of::<Box<[Access]>>()
            + self.links.iter().map(|v| v.len() * size_of::<Access>()).sum::<usize>()
            + (self.first.capacity() + 2 * self.transfers.capacity()) * 4
    }

    pub fn transfer_count(&self) -> usize {
        self.transfers.len()
    }

    /// What was left out of the network, to be said.
    pub fn losses(&self) -> Vec<LossMessage> {
        let mut out = self.feed.losses();
        if self.walk.islands > 0 {
            let text = format!("{} street segment(s) in small disconnected groups were left out of the walking network", self.walk.islands);
            out.push(LossMessage { code: LossCode::DroppedFeature, text });
        }
        if self.station_walks.missing_doors > 0 {
            let text = format!(
                "{} GTFS pathway entrance(s) have no walkable street within {} m",
                self.station_walks.missing_doors,
                self.rules.snap_m.min(ENTRANCE_SNAP_M)
            );
            out.push(LossMessage { code: LossCode::DroppedFeature, text });
        }
        if self.station_walks.inferred > 0 {
            let text = format!(
                "{} platform and entrance walks estimated by straight-line distance within GTFS stations",
                self.station_walks.inferred
            );
            out.push(LossMessage { code: LossCode::ApproximatedTravelTime, text });
        }
        if self.station_walks.skipped > 0 {
            let text = format!(
                "{} station links omitted beyond {STATION_WALK_M} m to an entrance, {PLATFORM_WALK_M} m to another platform or {} m to the street",
                self.station_walks.skipped,
                self.rules.snap_m.min(ENTRANCE_SNAP_M)
            );
            out.push(LossMessage { code: LossCode::DroppedFeature, text });
        }
        if self.unlinked > 0 {
            let text = format!("{} called stop(s) have no usable street or station entrance connection", self.unlinked);
            out.push(LossMessage { code: LossCode::DroppedFeature, text });
        }
        out
    }
}

/// How a stop was last reached: aboard a vehicle.
#[derive(Clone, Copy, Debug)]
struct Ride {
    /// The run boarded, where, and the run left (another where the rider stayed aboard).
    boarded: u32,
    alighted: u32,
    board_stop: u32,
    board_time: i32,
    /// Seconds walked before boarding, the walk to the first stop and between stops together.
    walked: i32,
}

const NO_RIDE: Ride = Ride { boarded: NONE, alighted: NONE, board_stop: NONE, board_time: 0, walked: 0 };

/// A part of a journey.
#[derive(Clone, Debug, PartialEq)]
pub enum Leg {
    /// A walk, `from` and `to` stops ([`NONE`] for the journey's own ends).
    Walk { from: u32, to: u32, start: i32, end: i32 },
    /// A ride on a trip of the feed.
    Ride { trip: u32, continued: bool, from: u32, to: u32, start: i32, end: i32 },
}

/// A search's state, reused from one departure to the next.
pub struct Router<'n> {
    net: &'n Network,
    day: &'n Timetable,
    access: Search,
    /// When each stop is reached aboard a vehicle at the earliest, and how.
    arrive: Vec<i32>,
    rides: Vec<Ride>,
    /// From when each stop's vehicles can be boarded, and the stop walked from ([`NONE`] from the
    /// start itself).
    ready: Vec<i32>,
    walked: Vec<u32>,
    /// Seconds walked to get there.
    on_foot: Vec<i32>,
    /// Patterns to look along this round, from which position.
    queue: Vec<u32>,
    position: Vec<u32>,
    marked: Vec<bool>,
    depart: i32,
}

impl<'n> Router<'n> {
    pub fn new(net: &'n Network, day: &'n Timetable) -> Router<'n> {
        let n = net.feed.stops.len();
        Router {
            net,
            day,
            access: Search::new(&net.walk),
            arrive: vec![NEVER; n],
            rides: vec![NO_RIDE; n],
            ready: vec![NEVER; n],
            walked: vec![NONE; n],
            on_foot: vec![0; n],
            queue: Vec::new(),
            position: vec![NONE; day.patterns.len()],
            marked: vec![false; n],
            depart: 0,
        }
    }

    /// The bytes one holds, about.
    pub fn bytes(net: &Network, day: &Timetable) -> usize {
        Search::bytes(&net.walk)
            .saturating_add(net.feed.stops.len().saturating_mul(41))
            .saturating_add(day.patterns.len().saturating_mul(4))
    }

    /// Seconds from `from` to every stop near enough to walk to.
    pub fn walks_to_stops(&mut self, from: &Link) -> Result<Vec<(u32, i32)>> {
        let rules = &self.net.rules;
        let until = rules.access as f32;
        self.access.run(&self.net.walk, &[Seed { link: *from, time: 0.0, until }], rules.pace, until, false)?;
        Ok(self.near_stops(until))
    }

    fn near_stops(&self, until: f32) -> Vec<(u32, i32)> {
        let mut out = Vec::new();
        for (stop, link) in self.net.links.iter().enumerate() {
            let t = walk_time(&self.access, &self.net.walk, link, self.net.rules.pace, true);
            if t <= until {
                out.push((stop as u32, t.round() as i32));
            }
        }
        out
    }

    /// Finds when every stop is reached, leaving at `depart` with these walks to the first stops.
    /// Vehicles that arrive after `limit` are left out.
    pub fn ride(&mut self, stops: &[(u32, i32)], depart: i32, limit: i32) -> Result<()> {
        crate::control::check()?;
        let net = self.net;
        let rules = &net.rules;
        self.depart = depart;
        self.arrive.fill(NEVER);
        self.ready.fill(NEVER);
        self.rides.fill(NO_RIDE);
        self.walked.fill(NONE);
        self.queue.clear();
        self.position.fill(NONE);
        // A cancelled search leaves the stops of its last round marked.
        self.marked.fill(false);
        for &(stop, walk) in stops {
            self.board_from(stop, depart.saturating_add(walk).saturating_add(rules.board_slack), NONE, walk);
        }
        let rounds = rules.rides.min(MAX_RIDES);
        for round in 1..=rounds {
            let mut reached: Vec<u32> = Vec::new();
            for i in 0..self.queue.len() {
                let Some(&p) = self.queue.get(i) else { break };
                let from = self.position.get_mut(p as usize).map_or(0, |q| std::mem::replace(q, NONE));
                if i.is_multiple_of(128) {
                    crate::control::check()?;
                }
                self.along(p, from as usize, limit, &mut reached)?;
            }
            self.queue.clear();
            if reached.is_empty() {
                break;
            }
            reached.sort_unstable();
            for stop in reached {
                if let Some(m) = self.marked.get_mut(stop as usize) {
                    *m = false;
                }
                // After the last ride there is nothing to walk to another for.
                let Some(&at) = self.arrive.get(stop as usize).filter(|_| round < rounds) else { continue };
                let from = at.saturating_add(rules.transfer_slack);
                let walked = self.rides.get(stop as usize).map_or(0, |r| r.walked);
                self.board_from(stop, from, stop, walked);
                for &(to, walk) in net.walks_from(stop) {
                    self.board_from(to, from.saturating_add(walk), stop, walked.saturating_add(walk));
                }
            }
        }
        Ok(())
    }

    /// Vehicles can be boarded at `stop` from `time`: if that is news, its patterns are looked along.
    fn board_from(&mut self, stop: u32, time: i32, walked: u32, on_foot: i32) {
        let s = stop as usize;
        let (Some(ready), Some(by)) = (self.ready.get_mut(s), self.walked.get_mut(s)) else { return };
        if time >= *ready {
            return;
        }
        (*ready, *by) = (time, walked);
        if let Some(w) = self.on_foot.get_mut(s) {
            *w = on_foot;
        }
        for passing in self.day.passing(stop) {
            if let Some(at) = self.position.get_mut(passing.pattern as usize) {
                if *at == NONE {
                    self.queue.push(passing.pattern);
                }
                *at = (*at).min(passing.position);
            }
        }
    }

    /// Rides a pattern from one of its stops on, changing to an earlier trip wherever one can be
    /// caught, and noting every stop reached sooner than before.
    fn along(&mut self, pattern: u32, from: usize, limit: i32, reached: &mut Vec<u32>) -> Result<()> {
        let day = self.day;
        let Some(p) = day.patterns.get(pattern as usize) else { return Ok(()) };
        if let Some((headway, start, end)) = p.headway {
            return self.along_headway(pattern, from, limit, (headway, start, end), reached);
        }
        let stops = day.stops_of(p);
        let mut run: Option<(u32, Ride)> = None;
        for (i, &(stop, open)) in stops.iter().enumerate().skip(from) {
            if i.is_multiple_of(1024) {
                crate::control::check()?;
            }
            if let Some((r, ride)) = run
                && open & 2 != 0
                && let Some(&(at, _)) = day.times_of(r).get(i)
                // Too late to matter here, but an earlier trip may still be caught further along.
                && at <= limit
            {
                self.reach(stop, at, ride, reached);
            }
            let ready = self.ready.get(stop as usize).copied().unwrap_or(NEVER);
            if open & 1 == 0 || ready == NEVER {
                continue;
            }
            let walked = self.on_foot.get(stop as usize).copied().unwrap_or(0);
            // An earlier trip than the one aboard is worth changing to, and so is boarding the same
            // one here after a shorter walk.
            let before = match run {
                None => u32::MAX,
                Some((r, ride)) => r + u32::from(walked < ride.walked),
            };
            if let Some(r) = day.next_run(p, i, ready, before) {
                let time = day.times_of(r).get(i).map_or(0, |t| t.1);
                run = Some((r, Ride { boarded: r, alighted: r, board_stop: stop, board_time: time, walked }));
            }
        }
        // At the end, riders may stay aboard as the vehicle goes on as another trip.
        let mut aboard = run;
        for _ in 0..MAX_RIDES {
            let Some((r, ride)) = aboard else { return Ok(()) };
            let Some(next) = day.trips.get(r as usize).map(|t| t.next).filter(|n| *n != NONE) else { return Ok(()) };
            let Some(p) = day.trips.get(next as usize).and_then(|t| day.patterns.get(t.pattern as usize)) else { return Ok(()) };
            // A feed can say the next trip arrives before this one has ended: only its first
            // departure is known to be later. No one gets off before the vehicle is there.
            let ended = day.times_of(r).last().map_or(NEVER, |t| t.0);
            for (i, (&(stop, open), &(at, _))) in day.stops_of(p).iter().zip(day.times_of(next)).enumerate() {
                if i.is_multiple_of(1024) {
                    crate::control::check()?;
                }
                let at = at.max(ended);
                if at > limit {
                    return Ok(());
                }
                if open & 2 != 0 {
                    self.reach(stop, at, Ride { alighted: next, ..ride }, reached);
                }
            }
            // Staying aboard can still reach a later stop without a transfer.
            aboard = Some((next, ride));
        }
        Ok(())
    }

    /// [`Router::along`] a pattern that runs every `headway` seconds with no set times.
    fn along_headway(
        &mut self,
        pattern: u32,
        from: usize,
        limit: i32,
        (headway, start, end): (i32, i32, i32),
        reached: &mut Vec<u32>,
    ) -> Result<()> {
        let day = self.day;
        let Some(p) = day.patterns.get(pattern as usize) else { return Ok(()) };
        // A window shorter than its headway still has a vehicle in it.
        let wait = (headway.min(end.saturating_sub(start)) as f32 * self.net.rules.headway_wait).round() as i32;
        let times = day.times_of(p.first_trip);
        // When the vehicle aboard left the first stop.
        let mut aboard: Option<(i32, Ride)> = None;
        for (i, (&(stop, open), &(arrives, leaves))) in day.stops_of(p).iter().zip(times).enumerate().skip(from) {
            if i.is_multiple_of(1024) {
                crate::control::check()?;
            }
            if let Some((began, ride)) = aboard
                && open & 2 != 0
                && began + arrives <= limit
            {
                self.reach(stop, began + arrives, ride, reached);
            }
            let ready = self.ready.get(stop as usize).copied().unwrap_or(NEVER);
            if open & 1 == 0 || ready == NEVER || i + 1 == times.len() {
                continue;
            }
            let began = (ready - leaves).max(start) + wait;
            // The vehicle waited for must still leave within the window.
            if ready - leaves < end && began <= end && aboard.is_none_or(|(b, _)| began < b) {
                aboard = Some((
                    began,
                    Ride { boarded: p.first_trip, alighted: p.first_trip, board_stop: stop, board_time: began + leaves, walked: 0 },
                ));
            }
        }
        Ok(())
    }

    fn reach(&mut self, stop: u32, at: i32, ride: Ride, reached: &mut Vec<u32>) -> bool {
        let s = stop as usize;
        let (Some(best), Some(by), Some(marked)) = (self.arrive.get_mut(s), self.rides.get_mut(s), self.marked.get_mut(s)) else {
            return false;
        };
        if at >= *best {
            return false;
        }
        (*best, *by) = (at, ride);
        if !*marked {
            *marked = true;
            reached.push(stop);
        }
        true
    }

    /// When each stop was last reached aboard a vehicle ([`NEVER`] where it wasn't).
    pub fn arrivals(&self) -> &[i32] {
        &self.arrive
    }

    /// Walks on from every stop reached, and straight from `origin`, so `search` tells how many
    /// seconds after the departure any place is reached: until `limit` at the latest. The search
    /// takes no negative times, which a departure just after midnight has on a day the clocks go back.
    pub fn walk_on(&self, search: &mut Search, origin: Option<&Link>, limit: i32) -> Result<()> {
        let rules = &self.net.rules;
        let most = limit.saturating_sub(self.depart);
        let mut seeds: Vec<Seed> = Vec::new();
        if let Some(link) = origin {
            seeds.push(Seed { link: *link, time: 0.0, until: rules.direct.min(most) as f32 });
        }
        for (link, &at) in self.net.links.iter().zip(&self.arrive) {
            if at != NEVER && at <= limit {
                let at = at.saturating_sub(self.depart);
                let until = at.saturating_add(rules.egress).min(most) as f32;
                seeds.extend(link.iter().filter(|p| p.exit.is_finite()).map(|p| Seed { link: p.link, time: at as f32 + p.exit, until }));
            }
        }
        search.run(&self.net.walk, &seeds, rules.pace, most as f32, false)
    }

    /// The legs that reached `stop`, from the first walk on.
    pub fn legs_to(&self, stop: u32) -> Vec<Leg> {
        let mut out = Vec::new();
        let (mut at, mut end) = (stop, self.arrive.get(stop as usize).copied().unwrap_or(NEVER));
        for _ in 0..MAX_RIDES {
            if end == NEVER {
                break;
            }
            let Some(ride) = self.rides.get(at as usize).filter(|r| r.boarded != NONE) else { break };
            // Trace the block forward, then store these legs in reverse like the rest of the journey.
            let first = out.len();
            let (mut run, mut origin, mut start) = (ride.boarded, ride.board_stop, ride.board_time);
            for _ in 0..=MAX_RIDES {
                let Some(r) = self.day.trips.get(run as usize) else { break };
                let continued = run != ride.boarded;
                if run == ride.alighted {
                    out.push(Leg::Ride { trip: r.trip, continued, from: origin, to: at, start, end });
                    break;
                }
                let Some(pattern) = self.day.patterns.get(r.pattern as usize) else { break };
                let Some(&(to, _)) = self.day.stops_of(pattern).last() else { break };
                let Some(&(arrival, _)) = self.day.times_of(run).last() else { break };
                out.push(Leg::Ride { trip: r.trip, continued, from: origin, to, start, end: arrival });
                run = r.next;
                let Some(next) = self.day.trips.get(run as usize).and_then(|t| self.day.patterns.get(t.pattern as usize)) else { break };
                let Some(&(stop, _)) = self.day.stops_of(next).first() else { break };
                let Some(&(reached, departure)) = self.day.times_of(run).first() else { break };
                let arrival = reached.max(arrival);
                origin = stop;
                start = if run == ride.alighted && stop == at && arrival == end { arrival } else { departure };
            }
            if let Some(block) = out.get_mut(first..) {
                block.reverse();
            }
            let board = ride.board_stop as usize;
            let from = self.walked.get(board).copied().unwrap_or(NONE);
            let ready = self.ready.get(board).copied().unwrap_or(NEVER);
            if from == NONE {
                out.push(Leg::Walk {
                    from: NONE,
                    to: ride.board_stop,
                    start: self.depart,
                    end: ready.saturating_sub(self.net.rules.board_slack),
                });
                break;
            }
            let left = self.arrive.get(from as usize).copied().unwrap_or(NEVER);
            if from != ride.board_stop {
                out.push(Leg::Walk { from, to: ride.board_stop, start: left, end: ready.saturating_sub(self.net.rules.transfer_slack) });
            }
            (at, end) = (from, left);
        }
        out.reverse();
        out
    }
}

/// A journey from door to door.
#[derive(Clone, Debug, PartialEq)]
pub struct Journey {
    pub depart: i32,
    pub arrive: i32,
    pub legs: Vec<Leg>,
}

impl Journey {
    pub fn seconds(&self) -> i32 {
        self.arrive - self.depart
    }

    pub fn rides(&self) -> usize {
        self.legs.iter().filter(|l| matches!(l, Leg::Ride { continued: false, .. })).count()
    }
}

/// The earliest arrival at `to`, leaving `from` at `depart`, within `most` seconds: `None` when
/// there is none.
pub fn journey(router: &mut Router<'_>, egress: &mut Search, from: &Link, to: &Link, depart: i32, most: i32) -> Result<Option<Journey>> {
    let net = router.net;
    let rules = net.rules;
    let limit = depart.saturating_add(most);
    // One walk outwards finds both the first stops and the way there on foot.
    let direct = rules.direct.min(most).max(rules.access) as f32;
    router.access.run(&net.walk, &[Seed { link: *from, time: 0.0, until: direct }], rules.pace, direct, false)?;
    let on_foot = router.access.at(&net.walk, to, rules.pace);
    let mut best = (on_foot <= rules.direct.min(most) as f32).then(|| (depart + on_foot.round() as i32, NONE, 0));
    let stops = router.near_stops(rules.access as f32);
    router.ride(&stops, depart, best.map_or(limit, |b| b.0))?;
    let until = rules.egress as f32;
    egress.run(&net.walk, &[Seed { link: *to, time: 0.0, until }], rules.pace, until, true)?;
    for (stop, (link, &at)) in net.links.iter().zip(&router.arrive).enumerate() {
        if at == NEVER {
            continue;
        }
        let walk = walk_time(egress, &net.walk, link, rules.pace, false);
        if walk > until {
            continue;
        }
        let walk = walk.round() as i32;
        let arrive = at.saturating_add(walk);
        if arrive <= limit && best.is_none_or(|b| arrive < b.0) {
            best = Some((arrive, stop as u32, walk));
        }
    }
    let Some((arrive, stop, walk)) = best else { return Ok(None) };
    let legs = if stop == NONE {
        vec![Leg::Walk { from: NONE, to: NONE, start: depart, end: arrive }]
    } else {
        let mut legs = router.legs_to(stop);
        legs.push(Leg::Walk { from: stop, to: NONE, start: arrive - walk, end: arrive });
        legs
    };
    Ok(Some(Journey { depart, arrive, legs }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::transit::date::Date;

    use rustgis_data::osm::streets::{WALK, streets_of};

    const ROUTES: &str = "route_id,route_short_name,route_type\nR,1,3\nQ,2,3\n";
    const CALENDAR: &str =
        "service_id,monday,tuesday,wednesday,thursday,friday,saturday,sunday,start_date,end_date\nW,1,1,1,1,1,0,0,20250201,20250331\n";
    /// About 910 m apart along one straight street, except D, about 100 m past C.
    const STOPS: &str =
        "stop_id,stop_name,stop_lat,stop_lon\nA,A,35.0,-90.0\nB,B,35.0,-89.99\nC,C,35.0,-89.98\nD,D,35.0,-89.979\nE,E,35.0,-89.95\n";

    #[test]
    fn a_nearby_platform_needs_a_path_to_the_street() {
        let nodes = [
            (1, Coord::new(-90.0, 35.0)),
            (2, Coord::new(-89.999, 35.0)),
            (3, Coord::new(-89.998, 35.0)),
            (4, Coord::new(-90.0, 35.00004)),
            (5, Coord::new(-89.999, 35.00004)),
        ];
        let streets = streets_of(
            &nodes,
            &[(1, &[1, 2], &[("highway", "footway")]), (2, &[2, 3], &[("highway", "footway")]), (3, &[4, 5], &[("highway", "platform")])],
            WALK,
        )
        .unwrap();
        let make = |min| Network::new(Walk::new(&streets, min).unwrap(), Feed::default(), Rules::default()).unwrap();
        let net = make(1);
        assert!(net.losses().is_empty());
        let links = [net.link(nodes[0].1), net.link(nodes[3].1)];
        assert!(links.iter().all(Option::is_some));
        let costs = crate::network::transit::access::from_each(
            &net,
            &day(&net, "20250218"),
            &links,
            &links,
            &crate::network::transit::access::Departures::at(0),
            600,
            |_, row| row.to_vec(),
        )
        .unwrap();
        assert_eq!(costs, [[0, NEVER], [NEVER, 0]]);
        let losses = make(3).losses();
        assert_eq!(losses.len(), 1);
        assert_eq!(losses[0].code, LossCode::DroppedFeature);
        assert!(losses[0].text.starts_with("1 street segment"));
    }

    fn station_network(extra: &str, paths: &str) -> Network {
        // A platform on an isolated trackside path and streets on both sides.
        let nodes = [35.0, 35.001, 34.999, 35.002, 35.0005]
            .into_iter()
            .enumerate()
            .flat_map(|(i, y)| {
                let n = 2 * i as i64;
                [(n + 1, Coord::new(-90.0, y)), (n + 2, Coord::new(-89.99, y))]
            })
            .collect::<Vec<_>>();
        let road = &[("highway", "footway")][..];
        let streets = streets_of(
            &nodes,
            &[(1, &[1, 2], road), (2, &[3, 4], road), (3, &[5, 6], road), (4, &[7, 8], road), (5, &[9, 10], road)],
            WALK,
        )
        .unwrap();
        let stops = format!(
            "stop_id,stop_name,stop_lat,stop_lon,location_type,parent_station\n\
            A,A,35,-90,0,S\nB,B,35.002,-90,0,\nS,S,35,-90,1,\n{extra}"
        );
        let tables = [
            ("agency.txt", "agency_name,agency_timezone\nT,America/Chicago\n"),
            ("stops.txt", stops.as_str()),
            ("routes.txt", ROUTES),
            ("calendar.txt", CALENDAR),
            ("trips.txt", "route_id,service_id,trip_id\nR,W,t\nR,W,u\n"),
            (
                "stop_times.txt",
                "trip_id,arrival_time,departure_time,stop_id,stop_sequence\n\
            t,8:05:00,8:05:00,A,1\nt,8:10:00,8:10:00,B,2\nu,8:05:00,8:05:00,B,1\nu,8:10:00,8:10:00,A,2\n",
            ),
            ("pathways.txt", paths),
        ];
        let feed = Feed::read(&tables.iter().map(|(n, t)| (n.to_string(), t.as_bytes())).collect()).unwrap();
        Network::new(Walk::new(&streets, 1).unwrap(), feed, Rules::default()).unwrap()
    }

    #[test]
    fn station_entrances_work_both_ways_and_charge_for_the_walk_inside() {
        let net = station_network("N,N,35.001,-90,2,S\nX,X,34.999,-90,2,S\n", "");
        assert_eq!(net.losses().len(), 1);
        assert_eq!(net.losses()[0].code, LossCode::ApproximatedTravelTime);
        let day = day(&net, "20250218");
        let links = [35.001, 34.999, 35.002].map(|y| net.link(Coord::new(-90.0, y)));
        let t = 8 * 3600;
        let times = crate::network::transit::access::from_each(
            &net,
            &day,
            &links,
            &links,
            &crate::network::transit::access::Departures::at(t),
            1200,
            |_, row| row.to_vec(),
        )
        .unwrap();
        assert_eq!(times[0][1], NEVER, "no street shortcut through the station");
        for i in 0..2 {
            assert_eq!(times[i][2], 600);
            assert!((682..=685).contains(&times[2][i]));
            let trip = journey(
                &mut Router::new(&net, &day),
                &mut Search::new(&net.walk),
                links[2].as_ref().unwrap(),
                links[i].as_ref().unwrap(),
                t,
                1200,
            )
            .unwrap()
            .unwrap();
            assert_eq!(trip.seconds(), times[2][i]);
            let walks = Router::new(&net, &day).walks_to_stops(links[i].as_ref().unwrap()).unwrap();
            assert_eq!(walks, [(0, 83)]);
        }
    }

    #[test]
    fn opposite_platform_is_reachable_from_the_arriving_train() {
        let net = station_network("N,N,34.999,-90,2,S\n", "");
        let mut feed = net.feed;
        feed.stops[1].parent = feed.stops[0].parent;
        feed.stops[1].place = Coord::new(-90.0, 35.0005);
        let net = Network::new(net.walk, feed, Rules::default()).unwrap();
        assert_eq!(net.walks_from(0), &[(1, 42)]);
        assert_eq!(net.walks_from(1), &[(0, 42)]);
    }

    #[test]
    fn no_inferred_walk_through_other_stations_or_explicit_pathways() {
        let entrance = "N,N,35.001,-90,2,S\n";
        let other = station_network("N,N,35.001,-90,2,Q\nQ,Q,35.001,-90,1,\nX,X,35.001,-90,2,A\n", "");
        assert!(other.losses().is_empty());
        let explicit = station_network(entrance, "from_stop_id,to_stop_id,is_bidirectional\nA,N,0\n");
        assert_eq!(explicit.losses()[0].code, LossCode::DroppedFeature);
        let far = station_network("N,N,35.001,-89.99,2,S\nX,X,35.003,-90,2,S\n", "");
        assert!(far.losses()[0].text.starts_with("2 station links"));
        assert!(explicit.links[0].is_empty());
        for net in [other, far] {
            assert_eq!(net.links[0].len(), 1);
            assert!(net.walks_from(0).is_empty());
        }
    }

    const PATHS: &str = "from_stop_id,to_stop_id,pathway_mode,is_bidirectional,traversal_time,length\n";
    const DOORS: &str = "N,N,35.001,-90,2,S\nX,X,34.999,-90,2,S\nG,G,,,3,S\n";

    #[test]
    fn directed_station_paths_keep_entry_and_exit_separate() {
        let net = station_network(DOORS, &format!("{PATHS}N,G,6,0,12,\nG,A,5,1,28,\nG,X,7,0,3,\nN,A,2,0,75,\n"));
        assert!(net.losses().is_empty());
        let d = day(&net, "20250218");
        let links = [35.001, 34.999, 35.002, 35.0].map(|y| net.link(Coord::new(-90.0, y)));
        let mut router = Router::new(&net, &d);
        assert_eq!(router.walks_to_stops(links[0].as_ref().unwrap()).unwrap(), [(0, 40)]);
        let t = 8 * 3600;
        let times = crate::network::transit::access::from_each(
            &net,
            &d,
            &links,
            &links,
            &crate::network::transit::access::Departures::at(t),
            1200,
            |_, row| row.to_vec(),
        )
        .unwrap();
        assert_eq!(times[0][2], 600);
        assert_eq!(times[1][2], NEVER);
        assert_eq!(times[2][0], NEVER);
        assert_eq!(times[2][1], 631);
        assert_eq!(times[3][2], NEVER, "no direct platform snap behind a gate");
        for (i, link) in links.iter().enumerate() {
            let trip =
                journey(&mut router, &mut Search::new(&net.walk), links[2].as_ref().unwrap(), link.as_ref().unwrap(), t, 1200).unwrap();
            assert_eq!(trip.map_or(NEVER, |j| j.seconds()), times[2][i]);
        }
    }

    #[test]
    fn indoor_transfers_use_boarding_areas_and_can_be_one_way() {
        let net = station_network("Z,Z,,,4,A\nG,G,,,3,S\n", &format!("{PATHS}Z,G,1,0,10,\nG,B,4,0,25,\n"));
        assert_eq!(net.walks_from(0), [(1, 35)]);
        assert!(net.walks_from(1).is_empty());
    }

    #[test]
    fn counted_stairs_reverse_direction_and_respect_published_times() {
        let header = "from_stop_id,to_stop_id,pathway_mode,is_bidirectional,traversal_time,stair_count\n";
        for (steps, time, enter, exit) in [(40, "", 22, 18), (-40, "", 18, 22), (40, "35", 35, 35)] {
            let net = station_network(DOORS, &format!("{header}N,A,2,1,{time},{steps}\n"));
            let d = day(&net, "20250218");
            let mut router = Router::new(&net, &d);
            let door = net.link(Coord::new(-90.0, 35.001)).unwrap();
            assert_eq!(router.walks_to_stops(&door).unwrap(), [(0, enter)]);
            let b = net.link(Coord::new(-90.0, 35.002)).unwrap();
            let trip = journey(&mut router, &mut Search::new(&net.walk), &b, &door, 8 * 3600, 1200).unwrap().unwrap();
            assert_eq!(trip.seconds(), 600 + exit);
        }
    }

    #[test]
    fn stairs_use_walking_speed_and_report_estimates() {
        let net = station_network(DOORS, &format!("{PATHS}N,A,2,1,,13.3\nX,A,1,0,,-5\n"));
        let d = day(&net, "20250218");
        let walks = Router::new(&net, &d).walks_to_stops(&net.link(Coord::new(-90.0, 35.001)).unwrap()).unwrap();
        assert_eq!(walks, [(0, 30)]);
        assert_eq!(net.feed.skipped.pathways, 1);
        assert_eq!(net.feed.skipped.estimated_paths, 1);
        assert!(net.losses().iter().any(|l| l.code == LossCode::ApproximatedTravelTime));
    }

    fn walk() -> Walk {
        let c = |x: f64| Coord::new(x, 35.0);
        let nodes = [(1, c(-90.01)), (2, c(-90.0)), (3, c(-89.98)), (4, c(-89.94))];
        Walk::new(&streets_of(&nodes, &[(1, &[1, 2, 3, 4], &[("highway", "residential")])], WALK).unwrap(), 1).unwrap()
    }

    pub(crate) fn network(trips: &str, times: &str, more: &[(&str, &str)], rules: Rules) -> Network {
        let mut tables = vec![
            ("agency.txt", "agency_name,agency_timezone\nT,America/Chicago\n"),
            ("stops.txt", STOPS),
            ("routes.txt", ROUTES),
            ("calendar.txt", CALENDAR),
            ("trips.txt", trips),
            ("stop_times.txt", times),
        ];
        tables.extend_from_slice(more);
        Network::new(walk(), Feed::read(&tables.iter().map(|(n, t)| (n.to_string(), t.as_bytes())).collect()).unwrap(), rules).unwrap()
    }

    fn day(net: &Network, date: &str) -> Timetable {
        Timetable::new(&net.feed, Date::parse(date).unwrap()).unwrap()
    }

    /// The journey between two longitudes on the street, leaving at `H:MM`, on Tuesday 18 February.
    fn go(net: &Network, day: &Timetable, from: f64, to: f64, at: &str) -> Option<Journey> {
        let link = |x: f64| net.link(Coord::new(x, 35.0)).unwrap();
        let (mut r, mut e) = (Router::new(net, day), Search::new(&net.walk));
        journey(&mut r, &mut e, &link(from), &link(to), crate::network::transit::gtfs::parse_time(at).unwrap(), 8 * 3600).unwrap()
    }

    const TRIPS: &str = "route_id,service_id,trip_id\nR,W,t1\nR,W,t2\nQ,W,u1\nQ,W,u2\n";
    /// Route 1 from A to C at 8:10 and 8:40; route 2 from D to E at 8:22 and 8:30.
    const TIMES: &str = "trip_id,arrival_time,departure_time,stop_id,stop_sequence\n\
        t1,8:10:00,8:10:00,A,1\nt1,8:15:00,8:15:00,B,2\nt1,8:20:00,8:20:00,C,3\n\
        t2,8:40:00,8:40:00,A,1\nt2,8:45:00,8:45:00,B,2\nt2,8:50:00,8:50:00,C,3\n\
        u1,8:22:00,8:22:00,D,1\nu1,8:26:00,8:26:00,E,2\n\
        u2,8:30:00,8:30:00,D,1\nu2,8:34:00,8:34:00,E,2\n";

    #[test]
    fn transfers_include_same_edge_walks_without_a_reachable_junction() {
        // C and D are about 91 metres apart, both well inside a long edge.
        let net = network(TRIPS, TIMES, &[], Rules { transfer: 90, ..Rules::default() });
        assert_eq!(net.walks_from(2), [(3, 69)]);
        assert_eq!(net.walks_from(3), [(2, 69)]);
    }

    #[test]
    fn a_ride_waits_for_its_vehicle_and_a_missed_one_waits_for_the_next() {
        let net = network(TRIPS, TIMES, &[], Rules::default());
        let d = day(&net, "20250218");
        assert_eq!((d.running, d.pattern_count()), (4, 2));
        let j = go(&net, &d, -90.0, -89.98, "8:00").unwrap();
        assert_eq!((j.arrive, j.rides()), (8 * 3600 + 20 * 60, 1));
        // A minute's walk short of the stop, leaving as the bus does.
        let j = go(&net, &d, -90.0, -89.98, "8:10:01").unwrap();
        assert_eq!(j.arrive, 8 * 3600 + 601 + 1373, "walking beats the next bus");
        assert_eq!(j.legs.len(), 1);
    }

    #[test]
    fn a_change_needs_its_walk_and_its_slack() {
        // 91 m on foot is 69 s; with two minutes to spare the 8:22 is missed.
        let net = network(TRIPS, TIMES, &[], Rules::default());
        let d = day(&net, "20250218");
        let j = go(&net, &d, -90.0, -89.95, "8:00").unwrap();
        assert_eq!((j.arrive, j.rides()), (8 * 3600 + 34 * 60, 2));
        assert!(
            matches!(j.legs.as_slice(), [Leg::Walk { .. }, Leg::Ride { .. }, Leg::Walk { start, end, .. }, Leg::Ride { .. }, Leg::Walk { .. }] if end - start == 69),
            "{:?}",
            j.legs
        );
        let net = network(TRIPS, TIMES, &[], Rules { transfer_slack: 50, ..Rules::default() });
        assert_eq!(go(&net, &day(&net, "20250218"), -90.0, -89.95, "8:00").unwrap().arrive, 8 * 3600 + 26 * 60);
        let one = network(TRIPS, TIMES, &[], Rules { rides: 1, direct: 60, ..Rules::default() });
        let j = go(&one, &day(&one, "20250218"), -90.0, -89.95, "8:00").unwrap();
        assert_eq!(j.rides(), 1);
    }

    #[test]
    fn trips_run_only_on_their_days_and_past_midnight() {
        let times = "trip_id,arrival_time,departure_time,stop_id,stop_sequence\nt1,24:10:00,24:10:00,A,1\nt1,24:20:00,24:20:00,E,2\n";
        let net = network("route_id,service_id,trip_id\nR,W,t1\n", times, &[], Rules::default());
        // Tuesday's last trip leaves on Wednesday; Friday's on Saturday; Sunday's doesn't run.
        for (date, runs) in [("20250219", true), ("20250222", true), ("20250224", false)] {
            let j = go(&net, &day(&net, date), -90.0, -89.95, "0:05").unwrap();
            assert_eq!(j.rides(), usize::from(runs), "{date}");
        }
        let late = network("route_id,service_id,trip_id\nR,W,t1\n", &times.replace("24:", "48:"), &[], Rules::default());
        assert_eq!(go(&late, &day(&late, "20250223"), -90.0, -89.95, "0:05").unwrap().rides(), 1);
        // And late in the evening the same trip is reached as the day's own.
        let j = go(&net, &day(&net, "20250218"), -90.0, -89.95, "23:50").unwrap();
        assert_eq!(j.arrive, 24 * 3600 + 20 * 60);
    }

    #[test]
    fn walks_just_after_midnight_when_the_clocks_go_back() {
        // 00:30 on 2 November 2025 is half an hour before that day's times start.
        let agency = "agency_name,agency_timezone\nTown,America/Chicago\n";
        let net = network(TRIPS, TIMES, &[("agency.txt", agency)], Rules::default());
        let date = Date::parse("20251102").unwrap();
        let d = Timetable::new(&net.feed, date).unwrap();
        let depart = net.feed.clocks().at(date, 1800);
        assert_eq!(depart, -1800);
        let links = [net.link(Coord::new(-90.0, 35.0)), net.link(Coord::new(-89.999, 35.0))];
        let departures = crate::network::transit::access::Departures::at(depart);
        let times = crate::network::transit::access::from_each(&net, &d, &links[..1], &links, &departures, 600, |_, t| t.to_vec()).unwrap();
        assert_eq!(times, [[0, 69]]);
    }

    #[test]
    fn a_day_taken_away_by_an_exception_has_no_trips() {
        let net = network(
            TRIPS,
            TIMES,
            &[("calendar_dates.txt", "service_id,date,exception_type\nW,20250217,2\nW,20250222,1\n")],
            Rules::default(),
        );
        assert_eq!(day(&net, "20250217").running, 0);
        assert_eq!(day(&net, "20250222").running, 4);
        assert_eq!(day(&net, "20250223").running, 0);
    }

    #[test]
    fn faster_trips_that_overtake_are_still_found() {
        // The 8:05 is slow; the 8:10 passes it.
        let times = "trip_id,arrival_time,departure_time,stop_id,stop_sequence\n\
            t1,8:05:00,8:05:00,A,1\nt1,8:50:00,8:50:00,E,2\nt2,8:10:00,8:10:00,A,1\nt2,8:20:00,8:20:00,E,2\n";
        let net = network("route_id,service_id,trip_id\nR,W,t1\nR,W,t2\n", times, &[], Rules::default());
        let d = day(&net, "20250218");
        assert_eq!(d.pattern_count(), 2);
        assert_eq!(go(&net, &d, -90.0, -89.95, "8:00").unwrap().arrive, 8 * 3600 + 20 * 60);
    }

    #[test]
    fn later_vehicle_can_continue_even_if_another_reached_its_intermediate_stops_first() {
        let times = "trip_id,arrival_time,departure_time,stop_id,stop_sequence
early,8:01,8:01,A,1
early,8:05,8:05,B,2
fast,8:01,8:01,A,1
fast,8:08,8:08,C,2
start,8:02,8:02,A,1
start,8:06,8:06,B,2
mid,8:06,8:06,B,1
mid,8:09,8:09,C,2
end,8:09,8:09,C,1
end,8:15,8:15,E,2";
        let trips = "route_id,service_id,trip_id,block_id
R,W,early,
R,W,fast,
R,W,start,7
R,W,mid,7
R,W,end,7";
        let net = network(trips, times, &[], Rules { rides: 1, ..Rules::default() });
        assert_eq!(go(&net, &day(&net, "20250218"), -90.0, -89.95, "8:00").unwrap().arrive, 8 * 3600 + 900);
    }

    #[test]
    fn a_continuation_can_drop_riders_at_its_first_stop() {
        let trips = "route_id,service_id,trip_id,block_id\nR,W,t1,7\nQ,W,t2,7";
        let times = "trip_id,arrival_time,departure_time,stop_id,stop_sequence\nt1,8:05,8:05,A,1\nt1,8:15,8:15,C,2\nt2,8:16,8:16,D,1\nt2,8:20,8:20,E,2";
        let net = network(trips, times, &[], Rules { rides: 1, ..Rules::default() });
        let d = day(&net, "20250218");
        let mut router = Router::new(&net, &d);
        router.ride(&[(0, 0)], 8 * 3600, 9 * 3600).unwrap();
        assert_eq!(router.arrivals()[3], 8 * 3600 + 16 * 60);
    }

    #[test]
    fn a_continuation_never_arrives_before_the_trip_it_follows() {
        // The second trip is said to reach D at 8:00, fifteen minutes before the first one ends.
        let trips = "route_id,service_id,trip_id,block_id\nR,W,t1,7\nQ,W,t2,7";
        let times = "trip_id,arrival_time,departure_time,stop_id,stop_sequence\nt1,8:05,8:05,A,1\nt1,8:15,8:15,C,2\nt2,8:00,8:16,D,1\nt2,8:20,8:20,E,2";
        let net = network(trips, times, &[], Rules { rides: 1, ..Rules::default() });
        let d = day(&net, "20250218");
        let mut router = Router::new(&net, &d);
        let depart = 8 * 3600 + 4 * 60;
        router.ride(&[(0, 0)], depart, 9 * 3600).unwrap();
        let at = 8 * 3600 + 15 * 60;
        assert_eq!(router.arrivals()[3], at);
        assert_eq!(router.arrivals()[4], 8 * 3600 + 20 * 60);
        let legs = router.legs_to(3);
        assert!(matches!(legs.last(), Some(Leg::Ride { continued: true, start, end, .. }) if (*start, *end) == (at, at)), "{legs:?}");
    }

    #[test]
    fn arriving_exactly_at_the_limit_counts() {
        let net = network(TRIPS, TIMES, &[], Rules::default());
        let d = day(&net, "20250218");
        let mut router = Router::new(&net, &d);
        // The first bus reaches C at 8:20.
        let at = 8 * 3600 + 20 * 60;
        for (limit, reached) in [(at, at), (at - 1, NEVER)] {
            router.ride(&[(0, 0)], 8 * 3600, limit).unwrap();
            assert_eq!(router.arrivals()[2], reached);
        }
        // From door to door, and in what is reached within a time.
        let links = [net.link(Coord::new(-90.0, 35.0)), net.link(Coord::new(-89.98, 35.0))];
        let departures = crate::network::transit::access::Departures::at(8 * 3600);
        for (most, count) in [(1200, 2.0), (1199, 1.0)] {
            let sums = crate::network::transit::access::reachable(&net, &d, &links[..1], &links, &[1.0; 2], &departures, &[most]).unwrap();
            assert_eq!(sums, [[count]], "{most}");
        }
    }

    #[test]
    fn a_router_searches_afresh_after_a_cancelled_search() {
        let net = network(TRIPS, TIMES, &[], Rules::default());
        let d = day(&net, "20250218");
        let mut fresh = Router::new(&net, &d);
        fresh.ride(&[(0, 0)], 8 * 3600, 9 * 3600).unwrap();
        let mut stopped = 0;
        for look in 1..=8 {
            let mut router = Router::new(&net, &d);
            {
                let _on = crate::control::install(Some(crate::control::Control::cancelled_at_look(look)));
                stopped += usize::from(router.ride(&[(0, 0), (3, 0)], 8 * 3600, 9 * 3600).is_err());
            }
            router.ride(&[(0, 0)], 8 * 3600, 9 * 3600).unwrap();
            assert_eq!(router.arrivals(), fresh.arrivals(), "stopped at look {look}");
        }
        assert!(stopped >= 4, "{stopped}");
    }

    #[test]
    fn riders_stay_aboard_as_the_vehicle_goes_on() {
        let times = "trip_id,arrival_time,departure_time,stop_id,stop_sequence\n\
            t1,8:05:00,8:05:00,A,1\nt1,8:15:00,8:15:00,C,2\nt2,8:16:00,8:16:00,C,1\nt2,8:20:00,8:20:00,E,2\n";
        let with = |block: &str| {
            let trips = format!("route_id,service_id,trip_id,block_id\nR,W,t1,7\nQ,W,t2,{block}\n");
            let net = network(&trips, times, &[], Rules::default());
            let d = day(&net, "20250218");
            go(&net, &d, -90.0, -89.95, "8:00").unwrap()
        };
        let through = with("7");
        assert_eq!(through.arrive, 8 * 3600 + 20 * 60);
        assert_eq!(through.rides(), 1);
        assert!(matches!(
            through.legs.as_slice(),
            [Leg::Walk { .. }, Leg::Ride { trip: 0, continued: false, .. }, Leg::Ride { trip: 1, continued: true, .. }, Leg::Walk { .. }]
        ));
        let net = network("route_id,service_id,trip_id,block_id\nR,W,t1,7\nQ,W,t2,7", times, &[], Rules::default());
        let d = day(&net, "20250218");
        let mut router = Router::new(&net, &d);
        router.ride(&[(0, 0)], 8 * 3600, through.arrive).unwrap();
        let mut search = Search::new(&net.walk);
        router.walk_on(&mut search, None, through.arrive).unwrap();
        let target = net.link(Coord::new(-89.95, 35.0)).unwrap();
        assert_eq!(search.at(&net.walk, &target, net.rules.pace).round() as i32, through.arrive - 8 * 3600);
        assert!(with("8").arrive > 8 * 3600 + 20 * 60, "a minute isn't enough to change");
    }

    #[test]
    fn headways_with_and_without_set_times() {
        let times = "trip_id,arrival_time,departure_time,stop_id,stop_sequence\nt1,6:00:00,6:00:00,A,1\nt1,6:10:00,6:10:00,E,2\n";
        let trips = "route_id,service_id,trip_id\nR,W,t1\n";
        let run = |exact: &str, wait: f32, at: &str| {
            let f = format!("trip_id,start_time,end_time,headway_secs,exact_times\nt1,8:00:00,9:00:00,1200,{exact}\n");
            let net = network(trips, times, &[("frequencies.txt", &f)], Rules { headway_wait: wait, ..Rules::default() });
            let d = day(&net, "20250218");
            go(&net, &d, -90.0, -89.95, at).unwrap()
        };
        let h = |m: i32| 8 * 3600 + m * 60;
        let dense = network(
            trips,
            times,
            &[("frequencies.txt", "trip_id,start_time,end_time,headway_secs,exact_times\nt1,00:00:00,24:00:00,10,1\n")],
            Rules::default(),
        );
        assert!(Timetable::new(&dense.feed, Date::parse("20250218").unwrap()).is_err());
        // Exactly at 8:00, 8:20 and 8:40.
        assert_eq!(run("1", 1.0, "8:05").arrive, h(30));
        assert_eq!(run("1", 1.0, "8:41").rides(), 0);
        // Somewhere within twenty minutes.
        assert_eq!(run("0", 1.0, "8:05").arrive, h(35));
        assert_eq!(run("0", 0.5, "8:05").arrive, h(25));
        assert_eq!(run("0", 0.5, "7:30").arrive, h(20));
        assert_eq!(run("0", 1.0, "9:01").rides(), 0);
        // Twenty minutes on, the service has ended.
        assert_eq!(run("0", 1.0, "8:40").arrive, h(70));
        assert_eq!(run("0", 1.0, "8:41").rides(), 0);
        // Ten minutes of service every twenty still have a vehicle.
        let f = "trip_id,start_time,end_time,headway_secs,exact_times\nt1,8:00:00,8:10:00,1200,0\n";
        let short = network(trips, times, &[("frequencies.txt", f)], Rules::default());
        assert_eq!(go(&short, &day(&short, "20250218"), -90.0, -89.95, "8:00").unwrap().arrive, h(20));
    }

    #[test]
    fn everywhere_at_once_agrees_with_one_pair_at_a_time() {
        let net = network(TRIPS, TIMES, &[], Rules::default());
        let d = day(&net, "20250218");
        let places: Vec<Option<Link>> = (0..30).map(|i| net.link(Coord::new(-90.009 + f64::from(i) * 0.0022, 35.0004))).collect();
        let at = 8 * 3600 + 300;
        let all = crate::network::transit::access::from_each(
            &net,
            &d,
            &places,
            &places,
            &crate::network::transit::access::Departures::at(at),
            7200,
            |_, t| t.to_vec(),
        )
        .unwrap();
        let (mut r, mut e) = (Router::new(&net, &d), Search::new(&net.walk));
        for (i, from) in places.iter().enumerate() {
            for (k, to) in places.iter().enumerate() {
                let one = journey(&mut r, &mut e, &from.unwrap(), &to.unwrap(), at, 7200).unwrap().map_or(NEVER, |j| j.seconds());
                assert!((all[i][k] - one).abs() <= 1, "{i} {k}: {} {one}", all[i][k]);
            }
        }
        // The sum of what is within a time, and the median of a window.
        assert!(
            crate::network::transit::access::reachable(
                &net,
                &d,
                &places,
                &places,
                &[1.0],
                &crate::network::transit::access::Departures::at(at),
                &[600]
            )
            .is_err()
        );
        let sums = crate::network::transit::access::reachable(
            &net,
            &d,
            &places,
            &places,
            &[2.0; 30],
            &crate::network::transit::access::Departures::at(at),
            &[600, 1800],
        )
        .unwrap();
        assert_eq!(sums[4][1], all[4].iter().filter(|t| **t <= 1800).count() as f64 * 2.0);
        assert!(sums[4][0] < sums[4][1]);
        let window = crate::network::transit::access::Departures::window(at, 5, 0.5);
        let median = crate::network::transit::access::from_each(&net, &d, &places, &places, &window, 7200, |_, t| t.to_vec()).unwrap();
        let mut five: Vec<i32> = (0..5)
            .map(|m| journey(&mut r, &mut e, &places[4].unwrap(), &places[25].unwrap(), at + m * 60, 7200).unwrap().unwrap().seconds())
            .collect();
        five.sort();
        assert!((median[4][25] - five[2]).abs() <= 1);
    }
}
