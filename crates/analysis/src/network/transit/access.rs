//! Travel times from many places to many others, and what they add up to: a matrix, or the jobs
//! that can be reached.

use crate::network::reach::Surface;
use rustgis_data::{DataError, Result};
use rustgis_geom::Extent;

use crate::network::transit::router::{NEVER, Network, Router};
use crate::network::transit::timetable::Timetable;
use crate::network::walk::{Link, Search};

/// The most departures one travel time is taken over (every minute of six hours).
pub const MAX_DEPARTURES: usize = 360;

/// When journeys start, and how the travel times of several departures make one.
#[derive(Clone, Debug, PartialEq)]
pub struct Departures {
    /// Seconds from the start of the timetable's day.
    pub times: Vec<i32>,
    /// The share of departures (0 to 1) that travel at least this fast: 0.5 is the median.
    pub percentile: f64,
}

impl Departures {
    pub fn at(time: i32) -> Departures {
        Departures { times: vec![time], percentile: 0.5 }
    }

    /// Every minute from `time` for `minutes`.
    pub fn window(time: i32, minutes: usize, percentile: f64) -> Departures {
        Departures { times: (0..minutes.clamp(1, MAX_DEPARTURES) as i32).map(|m| time + m * 60).collect(), percentile }
    }
}

/// For each origin, `fold` given its place in the list and the seconds to every destination
/// ([`NEVER`] where it takes more than `most`, or either isn't on a street). The origins run on
/// several threads; the results keep their order and don't depend on them.
pub fn from_each<R: Send>(
    net: &Network,
    day: &Timetable,
    origins: &[Option<Link>],
    destinations: &[Option<Link>],
    departures: &Departures,
    most: i32,
    fold: impl Fn(usize, &[i32]) -> R + Sync,
) -> Result<Vec<R>> {
    if departures.times.is_empty() || departures.times.len() > MAX_DEPARTURES {
        return Err(DataError::Format(format!("give 1 to {MAX_DEPARTURES} departures")));
    }
    let runs = departures.times.len();
    // One worker must fit even when parallelism is already down to one.
    let bytes = (runs + 1) * size_of::<i32>();
    let budget = if cfg!(target_arch = "wasm32") { 128 << 20 } else { rustgis_data::memory::planned(16 << 20, 1 << 30, 1) };
    if destinations.len() > budget / bytes {
        return Err(DataError::Format("too many destinations per departure window. Use fewer destinations or a shorter window".into()));
    }
    let scratch = Router::bytes(net, day).saturating_add(Search::bytes(&net.walk)).saturating_add(destinations.len() * bytes);
    crate::control::begin(origins.len());
    // Of `runs` sorted times, the one that share of them don't exceed.
    let pick = ((departures.percentile.clamp(0.0, 1.0) * runs as f64).ceil() as usize).clamp(1, runs) - 1;
    crate::parallel::try_map_each_on(
        origins,
        crate::parallel::threads_for_scratch(origins.len(), 2, scratch),
        || {
            (
                Router::new(net, day),
                Search::new(&net.walk),
                Vec::<i32>::with_capacity(destinations.len() * runs),
                vec![NEVER; destinations.len()],
                Vec::<i32>::new(),
            )
        },
        |(router, search, all, times, one), i, origin| {
            times.fill(NEVER);
            let Some(origin) = origin else { return Ok(fold(i, times)) };
            let stops = router.walks_to_stops(origin)?;
            all.clear();
            for &depart in &departures.times {
                let limit = depart.saturating_add(most);
                router.ride(&stops, depart, limit)?;
                router.walk_on(search, Some(origin), limit)?;
                all.extend(destinations.iter().map(|to| {
                    let at = to.map_or(f32::INFINITY, |to| search.at(&net.walk, &to, net.rules.pace));
                    if at <= most as f32 { at.round() as i32 } else { NEVER }
                }));
            }
            for (d, t) in times.iter_mut().enumerate() {
                if runs == 1 {
                    *t = all.get(d).copied().unwrap_or(NEVER);
                    continue;
                }
                one.clear();
                one.extend((0..runs).filter_map(|r| all.get(r * destinations.len() + d)));
                one.sort_unstable();
                *t = one.get(pick).copied().unwrap_or(NEVER);
            }
            Ok(fold(i, times))
        },
    )
}

/// What each origin can reach within each of `cutoffs` seconds: the sum of the destinations'
/// `weights` (jobs), by origin and then cutoff.
pub fn reachable(
    net: &Network,
    day: &Timetable,
    origins: &[Option<Link>],
    destinations: &[Option<Link>],
    weights: &[f64],
    departures: &Departures,
    cutoffs: &[i32],
) -> Result<Vec<Vec<f64>>> {
    if weights.len() != destinations.len() || weights.iter().any(|w| !w.is_finite()) {
        return Err(DataError::Format("supply one finite weight per destination".into()));
    }
    let most = cutoffs.iter().copied().max().unwrap_or(0);
    from_each(net, day, origins, destinations, departures, most, |_, times| {
        cutoffs.iter().map(|c| times.iter().zip(weights).filter(|(t, _)| **t != NEVER && *t <= c).map(|(_, w)| w).sum()).collect()
    })
}

/// How soon every place can be reached from one, leaving at `depart`: a surface of seconds of
/// travel, `most` at the latest, drawn on a grid of nodes `cell_m` metres apart. Isochrones are its
/// [`Surface::within`].
pub fn surface(net: &Network, day: &Timetable, origin: &Link, depart: i32, most: i32, cell_m: f64) -> Result<Surface> {
    /// How far from a street its surroundings count as reached.
    const OFF_M: f64 = 150.0;
    let mut router = Router::new(net, day);
    let mut search = Search::new(&net.walk);
    let limit = depart.saturating_add(most);
    let stops = router.walks_to_stops(origin)?;
    router.ride(&stops, depart, limit)?;
    router.walk_on(&mut search, Some(origin), limit)?;
    let mut lines = Vec::new();
    let mut area = Extent::EMPTY;
    net.walk.reached(&search, net.rules.pace, |a, from, b, to| {
        if from.min(to) <= most as f32 {
            area.expand(a);
            area.expand(b);
            lines.push((a, from, b, to));
        }
    });
    if lines.is_empty() {
        return Err(DataError::Format("nothing can be reached from there in that time".into()));
    }
    let mut out = Surface::new(area, cell_m, 1.0 / f64::from(net.rules.pace.metres_per_second), OFF_M)?;
    for (a, from, b, to) in lines {
        out.line(a, f64::from(from), b, f64::from(to));
    }
    Ok(out)
}
