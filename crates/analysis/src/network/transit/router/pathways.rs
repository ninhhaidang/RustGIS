//! Directed GTFS station walks. A street connects at an entrance, never at a
//! platform behind a gate. Transfers can stay inside the station.
use super::{ENTRANCE_SNAP_M, Feed, Link, Rules, Walk};
use rustgis_data::{DataError, Result};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

#[derive(Clone, Copy)]
pub(super) struct Access {
    pub link: Link,
    pub enter: f32,
    pub exit: f32,
}

impl From<Link> for Access {
    fn from(link: Link) -> Self {
        Self { link, enter: 0.0, exit: 0.0 }
    }
}

#[derive(Default)]
pub(super) struct Paths {
    pub missing_doors: usize,
    pub transfers: HashMap<u32, Vec<(u32, f32)>>,
    pub entrances: HashMap<u32, Vec<Access>>,
}

type Graph = HashMap<u32, Vec<(u32, u32)>>;

impl Paths {
    pub fn new(feed: &Feed, walk: &Walk, called: &[bool], rules: Rules) -> Result<Self> {
        let mut result = Self::default();
        if feed.pathways.is_empty() {
            return Ok(result);
        }
        let mut forward = Graph::new();
        let mut backward = Graph::new();
        let mut add = |a, b, t| {
            forward.entry(a).or_default().push((b, t));
            backward.entry(b).or_default().push((a, t));
        };
        for (i, p) in feed.pathways.iter().enumerate() {
            if i.is_multiple_of(1024) {
                crate::control::check()?;
            }
            let cost = |reverse: bool| {
                // GTFS stair_count is positive uphill. At the reference walking
                // speed estimate each step directly, without a second stair penalty.
                let seconds = if let Some(t) = p.seconds {
                    t as f32
                } else if p.step_count != 0 {
                    let uphill = (p.step_count > 0) != reverse;
                    let per_step = if uphill { 0.55 } else { 0.45 };
                    p.step_count.unsigned_abs() as f32 * per_step * 1.33 / rules.pace.metres_per_second
                } else {
                    let factor = if p.stairs { rules.pace.steps } else { 1.0 };
                    p.metres * factor / rules.pace.metres_per_second
                };
                (seconds * 1000.0).round() as u32
            };
            add(p.from, p.to, cost(false));
            if p.both {
                add(p.to, p.from, cost(true));
            }
        }
        let mut doors = HashMap::new();
        for (i, s) in feed.stops.iter().enumerate() {
            if i.is_multiple_of(1024) {
                crate::control::check()?;
            }
            if !s.has_pathways {
                continue;
            }
            if s.kind == 2 {
                if let Some(link) = walk.link(s.place, rules.snap_m.min(ENTRANCE_SNAP_M)) {
                    doors.insert(i as u32, link);
                } else {
                    result.missing_doors += 1;
                }
            }
            // Boarding areas are parts of their parent platform.
            if s.kind == 4 && feed.stops.get(s.parent as usize).is_some_and(|p| p.kind == 0) {
                add(i as u32, s.parent, 0);
                add(s.parent, i as u32, 0);
            }
        }
        // Repeated visits cost time, but only one search and the retained links
        // occupy memory. Bound both independently, including dense cyclic stations.
        let mut visits = 4_000_000usize;
        let mut allowance = rustgis_data::memory::planned(100_000, 4_000_000, 96);
        for (i, &used) in called.iter().enumerate() {
            if !used || !feed.stops.get(i).is_some_and(|s| s.has_pathways) {
                continue;
            }
            crate::control::check()?;
            let start = i as u32;
            for (graph, enter) in [(&forward, false), (&backward, true)] {
                let mut queue = BinaryHeap::from([Reverse((0u32, start))]);
                let mut best = HashMap::from([(start, 0u32)]);
                let mut n = 0usize;
                while let Some(Reverse((time, at))) = queue.pop() {
                    if best.get(&at) != Some(&time) {
                        continue;
                    }
                    let seconds = time as f32 / 1000.0;
                    let door = doors.get(&at);
                    let transfer = !enter && at != start && called.get(at as usize) == Some(&true);
                    if door.is_some() || transfer {
                        allowance = allowance
                            .checked_sub(1)
                            .ok_or_else(|| DataError::Format("too many station links; use a smaller GTFS feed".into()))?;
                    }
                    if let Some(&link) = door {
                        result.entrances.entry(start).or_default().push(Access {
                            link,
                            enter: if enter { seconds } else { f32::INFINITY },
                            exit: if enter { f32::INFINITY } else { seconds },
                        });
                    } else if transfer {
                        result.transfers.entry(start).or_default().push((at, seconds));
                    }
                    for &(to, cost) in graph.get(&at).into_iter().flatten() {
                        n += 1;
                        if n.is_multiple_of(1024) {
                            crate::control::check()?;
                        }
                        visits = visits
                            .checked_sub(1)
                            .ok_or_else(|| DataError::Format("too many connected station pathways; use a smaller GTFS feed".into()))?;
                        let next = time.saturating_add(cost);
                        if next < *best.get(&to).unwrap_or(&u32::MAX) {
                            if best.len().saturating_add(queue.len()) >= allowance {
                                return Err(DataError::Format("station search exceeds the memory budget; use a smaller GTFS feed".into()));
                            }
                            best.insert(to, next);
                            queue.push(Reverse((next, to)));
                        }
                    }
                }
            }
        }
        for paths in result.transfers.values_mut() {
            paths.sort_unstable_by_key(|&(to, _)| to);
        }
        Ok(result)
    }
}
