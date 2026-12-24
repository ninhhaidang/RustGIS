//! Places along a Hilbert curve, which keeps features near each other on the map near each other
//! in a list: the order a GeoPackage's spatial index is loaded in, and a GeoParquet's rows when an
//! export writes them by location, so each row group covers a small area.

use crate::{DataError, Features, Result};
use rustgis_geom::Extent;

/// The distance along a Hilbert curve of 2^16 by 2^16 cells at which the cell `(x, y)` lies.
pub(crate) fn hilbert(mut x: u32, mut y: u32) -> u64 {
    const SIDE: u32 = 1 << 16;
    let mut d = 0u64;
    let mut s = SIDE >> 1;
    while s > 0 {
        let (rx, ry) = (u32::from(x & s != 0), u32::from(y & s != 0));
        d += u64::from(s) * u64::from(s) * u64::from((3 * rx) ^ ry);
        if ry == 0 {
            if rx == 1 {
                x = SIDE - 1 - x;
                y = SIDE - 1 - y;
            }
            std::mem::swap(&mut x, &mut y);
        }
        s >>= 1;
    }
    d
}

/// The curve's grid laid over the box of a set of centres: each centre's place along the curve.
#[derive(Clone, Copy)]
pub(crate) struct Grid {
    lo: [f64; 2],
    hi: [f64; 2],
}

impl Grid {
    /// A grid over no centres yet.
    pub(crate) const EMPTY: Grid = Grid { lo: [f64::INFINITY; 2], hi: [f64::NEG_INFINITY; 2] };

    /// Takes in the centre `(x, y)`; one not finite on an axis is left out on that axis.
    pub(crate) fn add(&mut self, x: f64, y: f64) {
        for (axis, v) in [x, y].into_iter().enumerate() {
            if v.is_finite() {
                self.lo[axis] = self.lo[axis].min(v);
                self.hi[axis] = self.hi[axis].max(v);
            }
        }
    }

    /// The grid over both sets of centres.
    pub(crate) fn join(self, other: Grid) -> Grid {
        let mut g = self;
        for axis in 0..2 {
            g.lo[axis] = g.lo[axis].min(other.lo[axis]);
            g.hi[axis] = g.hi[axis].max(other.hi[axis]);
        }
        g
    }

    /// The place along the curve of the centre `(x, y)`.
    pub(crate) fn key(&self, x: f64, y: f64) -> u64 {
        let cell = |v: f64, axis: usize| {
            let span = self.hi[axis] - self.lo[axis];
            // A NaN or an empty span lands in the first cell.
            if span > 0.0 { (((v - self.lo[axis]) / span) * 65535.0).clamp(0.0, 65535.0) as u32 } else { 0 }
        };
        hilbert(cell(x, 0), cell(y, 1))
    }
}

/// The centre of a box, `None` when it is empty.
fn centre(e: &Extent) -> Option<(f64, f64)> {
    (!e.is_empty()).then_some(((e.min_x + e.max_x) / 2.0, (e.min_y + e.max_y) / 2.0))
}

/// Rows a job takes: a thread looks at Cancel between jobs.
const PIECE: usize = 8192;

/// A slot per row: its place along the curve and its index.
type Slot = (u64, usize);

/// The rows of `features` in Hilbert order of the centres of their boxes, as indexes: ties, and
/// rows without a place (no geometry or an empty one), which come last, keep their order, so the
/// same layer gives the same order each time. Holds 16 bytes a row while it sorts, 24 for a moment
/// as the indexes are taken out, and 8 a row after, each reserved first: when it can't be had the
/// export is refused, saying `"spatialOrder": false` leaves the order out. The boxes are found
/// twice, once for the grid and once for the places, on up to [`crate::threads::max`] threads
/// from [`crate::io::conversion_threads`] rows on, each looking at Cancel between pieces of rows;
/// the sort is one step without a check.
pub(crate) fn order(features: &Features) -> Result<Vec<usize>> {
    let n = features.len();
    let threads = crate::io::conversion_threads(n);
    let centre_of = |i: usize| features.geometry(i).and_then(|g| centre(&g.extent()));
    let mut keys: Vec<Slot> = Vec::new();
    keys.try_reserve_exact(n).map_err(|_| no_memory())?;
    keys.extend((0..n).map(|i| (u64::MAX, i)));
    // The grid over every centre, then each row's place on it.
    let grids = on_pieces(&mut keys, threads, &|slots| {
        let mut grid = Grid::EMPTY;
        for (x, y) in slots.iter().filter_map(|&(_, i)| centre_of(i)) {
            grid.add(x, y);
        }
        Ok(grid)
    })?;
    let grid = grids.into_iter().fold(Grid::EMPTY, Grid::join);
    on_pieces(&mut keys, threads, &|slots| {
        for slot in slots.iter_mut() {
            if let Some((x, y)) = centre_of(slot.1) {
                slot.0 = grid.key(x, y);
            }
        }
        Ok(())
    })?;
    crate::progress::check()?;
    keys.sort_unstable();
    crate::progress::check()?;
    let mut rows = Vec::new();
    rows.try_reserve_exact(n).map_err(|_| no_memory())?;
    rows.extend(keys.into_iter().map(|(_, i)| i));
    Ok(rows)
}

/// The refusal when the order's memory can't be had.
fn no_memory() -> DataError {
    DataError::Format("not enough memory to order the rows by location: export with \"spatialOrder\": false".into())
}

/// Runs `work` on each piece of [`PIECE`] of `slots`, looking at Cancel before each, on up to
/// `threads` threads, this one among them, each taking the next piece until none are left or one
/// has failed (the run's probe installed on each); a thread the OS refuses leaves its share to the
/// others. Returns the pieces' results, in no particular order; a poisoned lock fails the run.
fn on_pieces<T: Send>(slots: &mut [Slot], threads: usize, work: &(dyn Fn(&mut [Slot]) -> Result<T> + Sync)) -> Result<Vec<T>> {
    let jobs = std::sync::Mutex::new(slots.chunks_mut(PIECE));
    let next = || jobs.lock().map(|mut j| j.next()).map_err(|_| DataError::Format("the rows couldn't be ordered by location".into()));
    let run = || -> Result<Vec<T>> {
        let mut out = Vec::new();
        while let Some(piece) = next()? {
            crate::progress::check()?;
            out.push(work(piece)?);
        }
        Ok(out)
    };
    if threads <= 1 || cfg!(target_arch = "wasm32") {
        return run();
    }
    let probe = crate::progress::current();
    let worker = || -> Result<Vec<T>> {
        let _probe = crate::progress::install(probe.clone());
        let done = run();
        if done.is_err() {
            // The other threads take no more pieces.
            if let Ok(mut j) = jobs.lock() {
                for _ in j.by_ref() {}
            }
        }
        done
    };
    std::thread::scope(|scope| {
        let others: Vec<_> = (1..threads).filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, worker).ok()).collect();
        let mut all = worker()?;
        for h in others {
            match h.join() {
                Ok(r) => all.extend(r?),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        Ok(all)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Coord, Dataset, Geometry, GeometryType};

    /// Points in four corners of the map, dealt to them in turn, after a row without geometry: in
    /// Hilbert order each corner's rows come together and the row without a place comes last; the
    /// pieces worked on several threads give the order one sort of every row's place gives.
    #[test]
    fn order_gathers_neighbours() {
        let corners = [(0.0, 0.0), (100.0, 0.0), (0.0, 100.0), (100.0, 100.0)];
        let mut ds = Dataset::new("p", GeometryType::Point, Vec::new());
        ds.push(None, Vec::new());
        for i in 0..20_000usize {
            let ((x, y), off) = (corners[i % 4], (i / 4) as f64 * 1e-3);
            ds.push(Some(Geometry::Point(Coord::new(x + off, y + off))), Vec::new());
        }
        let order = order(&ds.features).unwrap();
        assert_eq!(order.len(), 20_001);
        assert_eq!(order.last(), Some(&0), "the row without a place comes last");
        let corner = |row: usize| (row - 1) % 4;
        let changes = order[..20_000].windows(2).filter(|w| corner(w[0]) != corner(w[1])).count();
        assert_eq!(changes, 3, "each corner's rows come together");
        let centres: Vec<_> = (0..ds.features.len()).map(|i| ds.features.geometry(i).and_then(|g| centre(&g.extent()))).collect();
        let mut grid = Grid::EMPTY;
        for &(x, y) in centres.iter().flatten() {
            grid.add(x, y);
        }
        let mut keys: Vec<Slot> = centres.iter().enumerate().map(|(i, c)| (c.map_or(u64::MAX, |(x, y)| grid.key(x, y)), i)).collect();
        keys.sort_unstable();
        assert!(order.iter().eq(keys.iter().map(|(_, i)| i)), "the same order as one sort gives");
    }
}
