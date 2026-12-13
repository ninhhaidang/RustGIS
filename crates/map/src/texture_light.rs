//! Texture shading as one more light on Shaded Relief (#3146): the elevation model's fractional
//! Laplacian ([`rustgis_data::raster::texture::texture`], Leland Brown's method), stretched to
//! 0–1 between two percentiles as the Texture Shading tool's defaults stretch it, and kept as a
//! light grid (0 in the deepest valleys, 255 on the highest ridges) that the relief multiplies
//! its direct light by, as it does the light its cast shadows leave.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use rustgis_data::memory::Holding;
use rustgis_data::raster::Raster;
use rustgis_data::raster::texture::{Passes, padded_cells, spread, texture};

use crate::shadow::Unlit;

/// The texture's exponent: the Texture Shading tool's default, the middle of Brown's range.
pub const ALPHA: f64 = 0.5;
/// The percentile of the texture's values drawn as the deepest valley (0): the tool's default.
pub const LOW_PERCENT: f64 = 0.5;
/// The percentile of the texture's values drawn as the highest ridge (255): the tool's default.
pub const HIGH_PERCENT: f64 = 99.5;

/// The padded cells of 16 bytes the texture plans for when the memory isn't known: 768 MiB, as a
/// generalisation's smoothing does (`generalize::SMOOTHED_FLOOR`).
const PLANNED_FLOOR: usize = (768 << 20) / 16;

/// Why the passes ended early, told apart from the texture's own errors.
const STOPPED: &str = "stopped";
/// A pass's thread failed (panicked).
const FAILED: &str = "a thread failed";

/// The map's [`Passes`]: `plan` padded cells of 16 bytes (see [`grid`]), and each pass on up to
/// `threads` threads, looking at `stop` (and at the run's Cancel, on a thread that has one)
/// before each block. Blocks are written where they lie, so the texture is the same on any number.
struct OnThreads<'a> {
    plan: usize,
    threads: usize,
    stop: &'a AtomicBool,
}

impl Passes for OnThreads<'_> {
    fn planned_cells(&self) -> usize {
        self.plan
    }

    fn each<T: Send, S>(
        &self,
        blocks: impl ExactSizeIterator<Item = T> + Send,
        _: usize,
        scratch_bytes: usize,
        scratch: impl Fn() -> S + Sync,
        f: impl Fn(&mut S, usize, T) + Sync,
    ) -> Result<(), String> {
        let threads = threads_for(self.threads, blocks.len(), scratch_bytes, rustgis_data::memory::thread_scratch());
        let queue = Mutex::new(blocks.enumerate());
        let (stopped, failed) = (AtomicBool::new(false), AtomicBool::new(false));
        let work = || {
            let mut s = scratch();
            loop {
                if self.stop.load(Ordering::Relaxed) || rustgis_data::progress::check().is_err() {
                    stopped.store(true, Ordering::Relaxed);
                    return;
                }
                if stopped.load(Ordering::Relaxed) || failed.load(Ordering::Relaxed) {
                    return;
                }
                // A poisoned lock means another thread failed: this one stops too.
                let Some((i, block)) = queue.lock().ok().and_then(|mut q| q.next()) else { return };
                f(&mut s, i, block);
            }
        };
        if threads <= 1 {
            work();
        } else {
            // Each thread holds the calling thread's progress probe, so it sees the run's Cancel.
            let probe = rustgis_data::progress::current();
            let probe = &probe;
            let work = &work;
            std::thread::scope(|scope| {
                // A thread the system refuses leaves its blocks to the others: it costs speed.
                let others: Vec<_> = (1..threads)
                    .filter_map(|_| {
                        let part = move || {
                            let _probe = rustgis_data::progress::install(probe.clone());
                            work();
                        };
                        std::thread::Builder::new().spawn_scoped(scope, part).ok()
                    })
                    .collect();
                work();
                for h in others {
                    if h.join().is_err() {
                        failed.store(true, Ordering::Relaxed);
                    }
                }
            });
        }
        if failed.load(Ordering::Relaxed) {
            Err(FAILED.into())
        } else if stopped.load(Ordering::Relaxed) {
            Err(STOPPED.into())
        } else {
            Ok(())
        }
    }
}

/// The texture of `band` of `r` with exponent `alpha` as a light grid, row by row as the raster's
/// pixels are: 0 at or below `low` percent of its cells' values, 255 at or above `high` percent
/// (the light's are [`ALPHA`], [`LOW_PERCENT`] and [`HIGH_PERCENT`]), 128 throughout
/// when the model is flat, and 255 (it leaves the light whole) where the band has no value. The
/// texture takes a cell with no value at the model's mean height, as the tool does.
///
/// Beside the model, it holds the texture's padded grids while they are worked out (16 bytes a
/// padded cell at the peak, planned for with [`rustgis_data::memory::planned`]; past the plan it
/// is refused with a way out, [`Unlit::Refused`]), then the texture and a copy of its values
/// (4 bytes a cell each), and keeps the grid (1 byte a cell). It looks at `stop` before each block
/// of about 65,536 cells of each of its three passes, not within a block's FFTs ([`Unlit::Stopped`]).
pub fn grid(r: &Raster, band: usize, (alpha, low, high): (f64, f64, f64), threads: usize, stop: &AtomicBool) -> Result<Vec<u8>, Unlit> {
    let plan = rustgis_data::memory::planned(PLANNED_FLOOR, usize::MAX, 16);
    // Held while it works, once planned: a smoothing or another grid planned meanwhile plans for
    // what is left, rather than for the same memory.
    let _held = holding_for(r, plan);
    let passes = OnThreads { plan, threads, stop };
    let said = |e: String| match e.as_str() {
        STOPPED => Unlit::Stopped,
        FAILED => Unlit::Failed,
        _ => Unlit::Refused(e),
    };
    let cells = texture(r, band, alpha, f32::NAN, &passes).map_err(said)?;
    let is_value = |v: f32| !v.is_nan();
    let Some(spread) = spread(&cells, is_value, low, high).map_err(Unlit::Refused)? else {
        return Err(Unlit::Refused(format!("band {} of {} has no values", band + 1, r.name)));
    };
    if !spread.flat && spread.high <= spread.low {
        return Err(Unlit::Refused(format!("its texture is the same at {low}% and {high}% of its cells, so it has no spread to stretch")));
    }
    let mut out = Vec::new();
    out.try_reserve_exact(cells.len()).map_err(|_| Unlit::NoMemory)?;
    out.extend(cells.iter().map(|v| if is_value(*v) { (spread.stretched(*v) * 255.0).round() as u8 } else { 255 }));
    Ok(out)
}

/// The threads a pass of `blocks` runs on: up to `threads`, no more than there are blocks, and,
/// beyond one thread's, no more than `budget` bytes of scratch at `scratch_bytes` each (the budget
/// is [`rustgis_data::memory::thread_scratch`]); one in the browser.
fn threads_for(threads: usize, blocks: usize, scratch_bytes: usize, budget: usize) -> usize {
    if cfg!(target_arch = "wasm32") {
        return 1;
    }
    threads.min(blocks).min(1 + budget / scratch_bytes.max(1)).max(1)
}

/// What [`grid`] holds of the memory ([`rustgis_data::memory::held`]) while it works on `r` under a
/// `plan` of padded cells of 16 bytes: its two padded complex grids at their peak, then the texture,
/// the copy of its values and the grid (9 bytes a cell), and no more than the plan (past it, the
/// texture is refused before it holds more).
fn holding_for(r: &Raster, plan: usize) -> Holding {
    let (w, h) = (r.width as usize, r.height as usize);
    let padded = padded_cells(w, h).map_or(u64::MAX, |p| (p as u64).saturating_mul(16));
    let need = padded.saturating_add((w as u64).saturating_mul(h as u64).saturating_mul(9));
    Holding::of(need.min((plan as u64).saturating_mul(16)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform};

    /// The light's alpha and percentiles.
    const LIGHT: (f64, f64, f64) = (ALPHA, LOW_PERCENT, HIGH_PERCENT);

    /// A 30 m grid in UTM 23S of `width × height` cells, each `z(col, row)`, -9999 its no-data.
    fn dem(width: u32, height: u32, z: impl Fn(f64, f64) -> f64) -> Raster {
        let values = (0..height).flat_map(|row| (0..width).map(move |col| (col, row))).map(|(c, r)| z(c.into(), r.into()) as f32).collect();
        let transform = GeoTransform { origin_x: 600_000., origin_y: 7_750_000., pixel_width: 30., pixel_height: -30. };
        Raster::new("dem", width, height, vec![values], transform, Crs::Epsg(32723), Some(-9999.), ColorHint::Gray, "Float32").unwrap()
    }

    /// Two ridges and the valley between them, each running north to south.
    fn ridges(c: f64, _: f64) -> f64 {
        600.0 + 150.0 * (std::f64::consts::TAU * c / 40.0).cos()
    }

    /// Ridges light, valleys dark, holes left whole, and the grid is the tool's own stretch to
    /// 0–1 scaled to bytes.
    #[test]
    fn ridges_are_light_valleys_dark_and_holes_whole() {
        let r = dem(80, 30, |c, rr| if (c, rr) == (20.0, 15.0) { -9999.0 } else { ridges(c, rr) });
        let g = grid(&r, 0, LIGHT, 1, &AtomicBool::new(false)).unwrap();
        assert_eq!(g.len(), 80 * 30);
        let at = |c: usize| g[15 * 80 + c];
        assert!(at(40) > 240 && at(21) < 15, "ridge {}, valley {}", at(40), at(21));
        assert_eq!(at(20), 255, "a hole leaves the light whole");
        let flat = grid(&dem(20, 20, |_, _| 812.0), 0, LIGHT, 1, &AtomicBool::new(false)).unwrap();
        assert!(flat.iter().all(|v| *v == 128));
    }

    /// The same bytes on one thread or four (540 × 432 padded cells: blocks for each).
    #[test]
    fn the_same_on_one_thread_and_several() {
        let r = dem(400, 300, |c, rr| 700.0 + 80.0 * (c / 9.0).sin() * (rr / 6.0).cos() + c * 3.0);
        let stop = AtomicBool::new(false);
        assert_eq!(grid(&r, 0, LIGHT, 1, &stop).unwrap(), grid(&r, 0, LIGHT, 4, &stop).unwrap());
    }

    /// While it works it holds its padded grids, the texture, its copy and the grid, within its plan,
    /// and counts them in what the process holds.
    #[test]
    fn it_holds_what_it_works_with_within_its_plan() {
        let r = dem(100, 40, ridges);
        let padded = padded_cells(100, 40).unwrap() as u64;
        let held = holding_for(&r, usize::MAX);
        assert_eq!(held.bytes(), padded * 16 + 100 * 40 * 9);
        assert!(rustgis_data::memory::held() >= held.bytes(), "counted in what the process holds");
        assert_eq!(holding_for(&r, 10).bytes(), 160, "no more than the plan");
    }

    /// A pass runs on no more threads than it has blocks, nor than the scratch budget holds beyond
    /// one thread's, and on one at least.
    #[test]
    fn threads_keep_their_scratch_within_its_budget() {
        assert_eq!(threads_for(8, 100, 1 << 20, 64 << 20), 8);
        assert_eq!(threads_for(8, 3, 1 << 20, 64 << 20), 3, "no more than the blocks");
        assert_eq!(threads_for(8, 100, 30 << 20, 64 << 20), 3, "one, and two more within the budget");
        assert_eq!(threads_for(0, 0, 0, 0), 1);
    }

    /// Stopped before it starts, it holds nothing and says it was stopped; a model with no values
    /// is refused, saying so.
    #[test]
    fn stopped_and_empty_are_said() {
        assert_eq!(grid(&dem(30, 20, ridges), 0, LIGHT, 2, &AtomicBool::new(true)), Err(Unlit::Stopped));
        let empty = dem(4, 4, |_, _| -9999.0);
        assert_eq!(grid(&empty, 0, LIGHT, 1, &AtomicBool::new(false)), Err(Unlit::Refused("band 1 of dem has no values".into())));
    }
}
