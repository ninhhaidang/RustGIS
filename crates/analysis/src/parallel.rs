//! Work spread over the machine's cores (#1252): a tool's independent items (features, raster
//! rows) made on several threads, in their order, as one thread would make them.
//!
//! The browser has no threads, so there everything runs on the calling thread, as it does below
//! a tool's threshold, where starting threads costs more than they save.

use crate::control::{self, Cancelled};

/// The items a thread takes at a time: few enough that expensive items lying together are shared
/// out, enough that taking them costs nothing.
pub(crate) const BATCH: usize = 16;
/// Each worker's stack, as large as the main thread's usually is.
const STACK_BYTES: usize = 8 << 20;

/// The work below which a raster tool's rows are made on one thread, in the tool's own units:
/// cell-point pairs for IDW (about 30 ns each, so some 5 ms of it), the same plus each cell's
/// system for kriging, ray steps for a viewshed. Starting a thread costs tens of microseconds.
pub(crate) const MIN_ROW_WORK: usize = 200_000;
/// The scratch memory a tool's threads may take together beyond one thread's
/// ([`rustgis_data::memory::thread_scratch`], #1291 step 2).
pub fn scratch_budget() -> usize {
    rustgis_data::memory::thread_scratch()
}

/// How many threads to make `items` items on: one below `min_items`, always one in the browser,
/// and no more than there are batches.
pub(crate) fn threads_for(items: usize, min_items: usize) -> usize {
    if cfg!(target_arch = "wasm32") || items < min_items {
        return 1;
    }
    cores().min(items.div_ceil(BATCH)).max(1)
}

/// The vertices past which features too few for their tool's count threshold are still made on
/// several threads, one for each this many, up to one a feature: below it, starting a thread costs
/// more than it saves. Measured on Clip, Buffer and Feature To Point (#4678).
pub(crate) const THREAD_VERTICES: usize = 50_000;

/// [`threads_for`] for `items` features. Below `min_items`, by their vertices, `vertices()`, asked
/// only then: one thread for each [`THREAD_VERTICES`], up to one a feature, so a few large features
/// still share the work. Always one in the browser.
pub(crate) fn threads_for_features(items: usize, min_items: usize, vertices: impl FnOnce() -> usize) -> usize {
    if cfg!(target_arch = "wasm32") || items < 2 {
        return 1;
    }
    if items >= min_items {
        return threads_for(items, min_items);
    }
    cores().min(items).min(vertices() / THREAD_VERTICES).max(1)
}

/// A few features' vertices: all of them, and the largest feature's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Vertices {
    pub(crate) total: usize,
    pub(crate) largest: usize,
}

impl Vertices {
    /// The vertices of features with `counts` vertices each.
    pub(crate) fn of(counts: impl IntoIterator<Item = usize>) -> Self {
        counts.into_iter().fold(Self::default(), |v, n| Self { total: v.total.saturating_add(n), largest: v.largest.max(n) })
    }
}

/// The working memory a thread may hold for each vertex of the feature it is making, where the
/// tool has no estimate of its own. Buffer, the heaviest, needs more a vertex the larger the
/// feature and the distance: on one thread about 500 bytes for a polygon of 150,000 vertices at
/// 2 km, 700 for 500,000, and some 2,000 for 2 million, or for 150,000 at 50 km (#4678).
pub(crate) const VERTEX_SCRATCH: usize = 2 << 10;

/// [`threads_for_features`] for tools without an estimate of their own scratch: below `min_items`,
/// beyond one thread's, no more threads than [`scratch_budget`] holds of the largest feature at
/// [`VERTEX_SCRATCH`] a vertex, so a few huge features don't take a huge feature's work on every
/// thread. At or above `min_items`, as [`threads_for`].
pub(crate) fn threads_for_features_held(items: usize, min_items: usize, vertices: impl FnOnce() -> Vertices) -> usize {
    let mut largest = 0;
    let threads = threads_for_features(items, min_items, || {
        let v = vertices();
        largest = v.largest;
        v.total
    });
    threads.min(1 + scratch_budget() / largest.saturating_mul(VERTEX_SCRATCH).max(1))
}

/// [`threads_for_features`], each thread holding up to `scratch_bytes` at its peak: beyond one
/// thread's, no more than [`scratch_budget`] holds.
pub(crate) fn threads_for_features_scratch(
    items: usize,
    min_items: usize,
    scratch_bytes: usize,
    vertices: impl FnOnce() -> usize,
) -> usize {
    threads_for_features(items, min_items, vertices).min(1 + scratch_budget() / scratch_bytes.max(1))
}

/// How many threads to make `items` long items on, one at a time ([`try_map_each_on`]): one below
/// `min_items` and in the browser, no more than there are items, and, beyond one thread's
/// `scratch_bytes`, no more than [`scratch_budget`] holds.
pub(crate) fn threads_for_each(items: usize, min_items: usize, scratch_bytes: usize) -> usize {
    if cfg!(target_arch = "wasm32") || items < min_items {
        return 1;
    }
    cores().min(items).min(1 + scratch_budget() / scratch_bytes.max(1)).max(1)
}

/// [`threads_for`], each thread holding up to `scratch_bytes` at its peak (a feature's raster
/// masks, say): beyond one thread's, no more than [`scratch_budget`] holds.
pub(crate) fn threads_for_scratch(items: usize, min_items: usize, scratch_bytes: usize) -> usize {
    threads_for(items, min_items).min(1 + scratch_budget() / scratch_bytes.max(1))
}

/// How many threads to make `rows` raster rows on, `work` in all, each thread taking
/// `scratch_bytes` of scratch: one below [`MIN_ROW_WORK`] and in the browser, no more than there
/// are rows, and, beyond one thread's scratch, no more than [`scratch_budget`] holds (a scratch per point, for millions of
/// points, is large).
pub(crate) fn threads_for_rows(rows: usize, work: usize, scratch_bytes: usize) -> usize {
    if cfg!(target_arch = "wasm32") || work < MIN_ROW_WORK {
        return 1;
    }
    let affordable = 1 + scratch_budget() / scratch_bytes.max(1);
    cores().min(rows).min(affordable).max(1)
}

/// A work cap tuned for one thread (a second or two of its work) for a run on `threads` threads:
/// as many times larger, since the threads share the work and the run takes about as long
/// (#1291 step 2). On one thread, and so in the browser, the cap as it is. None for a run that
/// can be stopped while it goes ([`crate::control::uncapped`]): its progress shows, and Cancel
/// stops it.
pub(crate) fn work_cap(one_thread: usize, threads: usize) -> usize {
    if crate::control::uncapped() { usize::MAX } else { one_thread.saturating_mul(threads.max(1)) }
}

/// What a refusal past [`work_cap`] adds: where the work isn't capped. Nothing in the browser.
pub(crate) const UNCAPPED_HINT: &str = if cfg!(target_arch = "wasm32") {
    ""
} else {
    " (or run it from its pane in the desktop app, which takes any amount of work and can be cancelled)"
};

/// The cores to use: the shared count ([`rustgis_data::threads::max`]), which follows the setting.
fn cores() -> usize {
    rustgis_data::threads::max()
}

/// `f` on each of a raster's `rows` (its output rows, `chunks_mut` of the bands it writes) with
/// the row's number, on `threads` threads ([`threads_for_rows`]), this one among them. Each row
/// is written where it lies, so the output is held once, as on one thread. Rows are taken a few
/// at a time, by the rows still left: one each when there are few per thread (and so at the
/// end), so rows that cost more than others are shared out, up to [`BATCH`] when there are many,
/// so cheap rows don't wait on the lock.
/// Each thread makes its own `scratch()` once; one that panics stops the others after the rows
/// they are making, and its panic is raised again here. Each row made counts toward the run's
/// progress; a cancelled run stops after the rows being made, and the rest are left unwritten.
pub(crate) fn for_each_row<T: Send, S>(
    rows: impl ExactSizeIterator<Item = T> + Send,
    threads: usize,
    scratch: impl Fn() -> S + Sync,
    f: impl Fn(&mut S, usize, T) + Sync,
) -> Result<(), Cancelled> {
    use std::sync::atomic::{AtomicBool, Ordering};
    if threads <= 1 {
        let mut s = scratch();
        for (i, row) in rows.enumerate() {
            control::check()?;
            f(&mut s, i, row);
            control::advance(1);
        }
        // A cancel raised during the last row left its cell unwritten: as after the threads join below.
        return control::check();
    }
    let run = control::current();
    let plane = crate::convert::run_plane();
    let still = rustgis_data::source::remote::current_still();
    let rows = std::sync::Mutex::new(rows.enumerate());
    let failed = AtomicBool::new(false);
    let work = || {
        rustgis_data::source::remote::with_optional_still(still.clone(), || {
            let _stop = StopOnPanic(&failed);
            let _run = control::install(run.clone());
            let _plane = crate::convert::install(plane);
            let mut s = scratch();
            let mut taken = Vec::with_capacity(BATCH);
            while !failed.load(Ordering::Relaxed) && !control::cancelled() {
                // The lock is held only to take rows; a poisoned one means a thread panicked.
                if let Ok(mut r) = rows.lock() {
                    let take = shared_take(r.len(), threads);
                    taken.extend(r.by_ref().take(take));
                }
                if taken.is_empty() {
                    break;
                }
                let n = taken.len();
                for (i, row) in taken.drain(..) {
                    f(&mut s, i, row);
                }
                control::advance(n);
            }
        })
    };
    let worker = rustgis_data::raster::crs::worker_scope();
    std::thread::scope(|scope| {
        let others: Vec<_> = (1..threads)
            .filter_map(|_| {
                let worker = worker.clone();
                std::thread::Builder::new()
                    .stack_size(STACK_BYTES)
                    .spawn_scoped(scope, move || rustgis_data::raster::crs::with_worker_scope(&worker, work))
                    .ok()
            })
            .collect();
        work();
        for h in others {
            if let Err(e) = h.join() {
                std::panic::resume_unwind(e);
            }
        }
    });
    control::check()
}

/// `f` on each of `items` with its index, the results in their order: on several threads when
/// there are at least `min_items` of them (one in the browser). Each thread makes its own
/// `scratch()` once and passes it to every `f` it runs, for buffers to reuse; the index lets a
/// raster tool map over its rows' numbers. The first error stops the threads after the items
/// they are making, and comes back instead of the results: on one thread the first in input
/// order, on several the earliest of those found before they stopped. Each item made counts toward
/// the run's progress; a cancelled run stops likewise, with [`Cancelled`] as its error.
pub(crate) fn try_map<T: Sync, S, R: Send, E: Send + From<Cancelled>>(
    items: &[T],
    min_items: usize,
    scratch: impl Fn() -> S + Sync,
    f: impl Fn(&mut S, usize, &T) -> Result<R, E> + Sync,
) -> Result<Vec<R>, E> {
    try_map_on(items, threads_for(items.len(), min_items), scratch, f)
}

/// [`try_map`] of features, `vertices` giving each one's: fewer than `min_items` of them are made on
/// several threads too when they are large, as many as the scratch memory holds
/// ([`threads_for_features_held`]).
pub(crate) fn try_map_features<T: Sync, S, R: Send, E: Send + From<Cancelled>>(
    items: &[T],
    min_items: usize,
    vertices: impl Fn(&T) -> usize,
    scratch: impl Fn() -> S + Sync,
    f: impl Fn(&mut S, usize, &T) -> Result<R, E> + Sync,
) -> Result<Vec<R>, E> {
    let threads = threads_for_features_held(items.len(), min_items, || Vertices::of(items.iter().map(&vertices)));
    try_map_shared_on(items, threads, scratch, f)
}

/// [`try_map`] on `threads` threads, this one among them. Each takes the next [`BATCH`] of items
/// until none are left or one has failed, so the work is shared however it is spread, and the
/// results go back in their places. A thread that can't start (a limit on threads, say) leaves
/// its share to the others; one that panics passes its panic on, as an item made here would.
pub(crate) fn try_map_on<T: Sync, S, R: Send, E: Send + From<Cancelled>>(
    items: &[T],
    threads: usize,
    scratch: impl Fn() -> S + Sync,
    f: impl Fn(&mut S, usize, &T) -> Result<R, E> + Sync,
) -> Result<Vec<R>, E> {
    try_map_by(items.len(), threads, BATCH, true, scratch, |state, i| f(state, i, &items[i]))
}

/// The items each of `threads` threads takes at a time from `left` items: one each when there are
/// few per thread, so long items lying together are shared out, up to [`BATCH`] when there are
/// many, so cheap items don't wait on taking them.
pub(crate) fn shared_take(left: usize, threads: usize) -> usize {
    (left / threads.max(1).saturating_mul(BATCH)).clamp(1, BATCH)
}

/// [`try_map_on`], each thread taking [`shared_take`] items at a time: every thread gets work from
/// a short run of long items, which batches of [`BATCH`] would leave to a few.
pub(crate) fn try_map_shared_on<T: Sync, S, R: Send, E: Send + From<Cancelled>>(
    items: &[T],
    threads: usize,
    scratch: impl Fn() -> S + Sync,
    f: impl Fn(&mut S, usize, &T) -> Result<R, E> + Sync,
) -> Result<Vec<R>, E> {
    try_map_by(items.len(), threads, shared_take(items.len(), threads), true, scratch, |state, i| f(state, i, &items[i]))
}

/// The items each thread makes per run of [`try_map_runs_on`]: enough that starting the threads
/// costs nothing beside them, few enough that what a run holds is small beside a large layer.
/// Small in tests, so they cross from one run to the next.
const RUN_PER_THREAD: usize = if cfg!(test) { 2 } else { 4096 };

/// [`try_map_shared_on`] a run of items at a time, each run's results handed to `sink` in order, with
/// their item, before the next run is made: the same calls of `sink` in the same order as after
/// one [`try_map_on`] of them all, without holding every item's result at once. A tool whose
/// results become its output's rows thus holds its output once and a run of results beside it,
/// not the whole output twice (#4678 B5). `sink`'s error stops the work, as `f`'s does.
pub(crate) fn try_map_runs_on<T: Sync, S, R: Send, E: Send + From<Cancelled>>(
    items: &[T],
    threads: usize,
    scratch: impl Fn() -> S + Sync,
    f: impl Fn(&mut S, usize, &T) -> Result<R, E> + Sync,
    mut sink: impl FnMut(&T, R) -> Result<(), E>,
) -> Result<(), E> {
    let run = threads.max(1).saturating_mul(RUN_PER_THREAD);
    for (k, chunk) in items.chunks(run).enumerate() {
        let start = k.saturating_mul(run);
        let made = try_map_shared_on(chunk, threads, &scratch, |s, i, t| f(s, start.saturating_add(i), t))?;
        for (t, r) in chunk.iter().zip(made) {
            sink(t, r)?;
        }
    }
    Ok(())
}

/// [`try_map_on`] with each thread taking one item at a time: for a few long items (a union of
/// many polygons each, say), which batches of [`BATCH`] would leave on one thread.
pub(crate) fn try_map_each_on<T: Sync, S, R: Send, E: Send + From<Cancelled>>(
    items: &[T],
    threads: usize,
    scratch: impl Fn() -> S + Sync,
    f: impl Fn(&mut S, usize, &T) -> Result<R, E> + Sync,
) -> Result<Vec<R>, E> {
    try_map_by(items.len(), threads, 1, true, scratch, |state, i| f(state, i, &items[i]))
}

/// Like [`try_map_each_on`], for callers whose chunks report their own finer-grained progress via
/// [`control::advance`] instead of advancing once per chunk.
pub(crate) fn try_map_chunks_on<T: Sync, S, R: Send, E: Send + From<Cancelled>>(
    items: &[T],
    threads: usize,
    scratch: impl Fn() -> S + Sync,
    f: impl Fn(&mut S, usize, &T) -> Result<R, E> + Sync,
) -> Result<Vec<R>, E> {
    try_map_by(items.len(), threads, 1, false, scratch, |state, i| f(state, i, &items[i]))
}

/// [`try_map`] over positions, for callers whose items are read by index rather than held in a slice.
pub(crate) fn try_map_indices<S, R: Send, E: Send + From<Cancelled>>(
    len: usize,
    min_items: usize,
    scratch: impl Fn() -> S + Sync,
    f: impl Fn(&mut S, usize) -> Result<R, E> + Sync,
) -> Result<Vec<R>, E> {
    try_map_by(len, threads_for(len, min_items), BATCH, true, scratch, f)
}

/// [`try_map_indices`] of a layer's rows, `vertices` giving each one's: fewer than `min_items` of
/// them are made on several threads too when they are large, as many as the scratch memory holds
/// ([`threads_for_features_held`]).
pub(crate) fn try_map_rows<S, R: Send, E: Send + From<Cancelled>>(
    len: usize,
    min_items: usize,
    vertices: impl Fn(usize) -> usize,
    scratch: impl Fn() -> S + Sync,
    f: impl Fn(&mut S, usize) -> Result<R, E> + Sync,
) -> Result<Vec<R>, E> {
    let threads = threads_for_features_held(len, min_items, || Vertices::of((0..len).map(&vertices)));
    try_map_by(len, threads, shared_take(len, threads), true, scratch, f)
}

/// Maps by position, each thread taking `take` items at a time.
pub(crate) fn try_map_by<S, R: Send, E: Send + From<Cancelled>>(
    len: usize,
    threads: usize,
    take: usize,
    report_progress: bool,
    scratch: impl Fn() -> S + Sync,
    f: impl Fn(&mut S, usize) -> Result<R, E> + Sync,
) -> Result<Vec<R>, E> {
    let take = take.max(1);
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    if threads <= 1 || len <= 1 {
        let mut s = scratch();
        return (0..len)
            .map(|i| {
                control::check()?;
                let r = f(&mut s, i);
                if report_progress {
                    control::advance(1);
                }
                r
            })
            .collect();
    }
    let run = control::current();
    let plane = crate::convert::run_plane();
    let still = rustgis_data::source::remote::current_still();
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let work = || {
        rustgis_data::source::remote::with_optional_still(still.clone(), || {
            let _stop = StopOnPanic(&failed);
            let _run = control::install(run.clone());
            let _plane = crate::convert::install(plane);
            let mut s = scratch();
            let mut made = Vec::new();
            while !failed.load(Ordering::Relaxed) {
                let from = next.fetch_add(take, Ordering::Relaxed);
                if from >= len {
                    break;
                }
                // Cancel is looked at, and progress counted, item by item, as on one thread: an item
                // can take long (a large zone, say), so a batch of them would hold both back.
                for i in from..len.min(from.saturating_add(take)) {
                    if control::cancelled() {
                        failed.store(true, Ordering::Relaxed);
                        return Err((i, Cancelled.into()));
                    }
                    match f(&mut s, i) {
                        Ok(r) => made.push((i, r)),
                        Err(e) => {
                            failed.store(true, Ordering::Relaxed);
                            return Err((i, e));
                        }
                    }
                    if report_progress {
                        control::advance(1);
                    }
                }
            }
            Ok(made)
        })
    };

    let mut parts = Vec::with_capacity(threads);
    let worker = rustgis_data::raster::crs::worker_scope();
    std::thread::scope(|scope| {
        let others: Vec<_> = (1..threads)
            .filter_map(|_| {
                let worker = worker.clone();
                std::thread::Builder::new()
                    .stack_size(STACK_BYTES)
                    .spawn_scoped(scope, move || rustgis_data::raster::crs::with_worker_scope(&worker, work))
                    .ok()
            })
            .collect();
        parts.push(work());
        for h in others {
            // The worker's panic, raised again here as a serial run would raise it, for
            // `analysis::run` to catch.
            parts.push(h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)));
        }
    });
    let mut made: Vec<(usize, R)> = Vec::with_capacity(len);
    let mut first: Option<(usize, E)> = None;
    for part in parts {
        match part {
            Ok(m) => made.extend(m),
            Err((i, e)) => {
                if first.as_ref().is_none_or(|(j, _)| i < *j) {
                    first = Some((i, e));
                }
            }
        }
    }
    if let Some((_, e)) = first {
        return Err(e);
    }
    made.sort_unstable_by_key(|(i, _)| *i);
    Ok(made.into_iter().map(|(_, r)| r).collect())
}

/// Sets the stop flag when the thread it lives on panics, so the others stop after the items
/// they are making rather than make the rest for nothing.
struct StopOnPanic<'a>(&'a std::sync::atomic::AtomicBool);

impl Drop for StopOnPanic<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A few features share the threads by their vertices, a thread for each [`THREAD_VERTICES`]
    /// up to one a feature; few small ones stay on one, sized without starting any; many are
    /// counted as before, without a sizing pass; and one feature is never split.
    #[test]
    fn few_large_features_share_the_threads_and_few_small_ones_dont() {
        let cores = cores();
        assert_eq!(threads_for_features(10, 256, || 10 * 100), 1);
        assert_eq!(threads_for_features(200, 256, || 200 * 100), 1);
        assert_eq!(threads_for_features(10, 256, || 10 * 150_000), cores.min(10));
        assert_eq!(threads_for_features(4, 256, || 3 * THREAD_VERTICES), cores.min(3));
        assert_eq!(threads_for_features(1, 256, || panic!("one feature was sized")), 1);
        assert_eq!(threads_for_features(300, 256, || panic!("many features were sized")), threads_for(300, 256));
        assert_eq!(threads_for_features_scratch(10, 256, usize::MAX, || 10 * 150_000), 1);
        // On any number of threads, the results come back in their order.
        let items: Vec<usize> = (0..10).collect();
        let made = try_map_features(&items, 256, |_| THREAD_VERTICES, || (), |_, i, &n| Ok::<_, Cancelled>((i, n))).unwrap();
        assert_eq!(made, items.iter().map(|&n| (n, n)).collect::<Vec<_>>());
        let rows = try_map_rows(10, 256, |_| THREAD_VERTICES, || (), |_, i| Ok::<_, Cancelled>(i * 3)).unwrap();
        assert_eq!(rows, (0..10).map(|i| i * 3).collect::<Vec<_>>());
    }

    /// Below the count threshold, tools without their own estimate take no more threads than the
    /// scratch memory holds of the largest feature's work: when it holds only one thread's, the
    /// features are made on this one. At or above the threshold, the count decides as before.
    #[test]
    fn few_huge_features_take_only_the_threads_the_scratch_memory_holds() {
        let few_large = Vertices::of([THREAD_VERTICES; 4]);
        assert_eq!(few_large, Vertices { total: 4 * THREAD_VERTICES, largest: THREAD_VERTICES });
        // Room for one more thread's work, and for none.
        let one_more = THREAD_VERTICES * VERTEX_SCRATCH;
        let (two, one) = rustgis_data::threads::within_share(usize::MAX, one_more, || {
            (threads_for_features_held(4, 256, || few_large), threads_for_features_held(4, 256, || Vertices::of([THREAD_VERTICES * 2; 4])))
        });
        assert_eq!((two, one), (cores().min(2), 1));
        assert_eq!(threads_for_features_held(300, 256, || panic!("many features were sized")), threads_for(300, 256));
        assert_eq!(threads_for_features_held(1, 256, || panic!("one feature was sized")), 1);
        let caller = std::thread::current().id();
        let items: Vec<usize> = (0..4).collect();
        let on = rustgis_data::threads::within_share(usize::MAX, one_more, || {
            try_map_features(&items, 256, |_| 2 * THREAD_VERTICES, || (), |_, _, _| Ok::<_, Cancelled>(std::thread::current().id()))
        })
        .unwrap();
        assert!(on.iter().all(|&id| id == caller), "a huge feature's work went to another thread");
        let rows = rustgis_data::threads::within_share(usize::MAX, one_more, || {
            try_map_rows(4, 256, |_| 2 * THREAD_VERTICES, || (), |_, _| Ok::<_, Cancelled>(std::thread::current().id()))
        })
        .unwrap();
        assert!(rows.iter().all(|&id| id == caller), "a huge row's work went to another thread");
    }

    /// A short run of long items is taken an item at a time, so every thread gets some; a long
    /// run [`BATCH`] at a time. The results are in their order either way.
    #[test]
    fn a_short_run_is_shared_an_item_at_a_time() {
        assert_eq!(shared_take(8, 8), 1);
        assert_eq!(shared_take(8 * BATCH * 2 - 1, 8), 1);
        assert_eq!(shared_take(8 * BATCH * 4, 8), 4);
        assert_eq!(shared_take(1 << 20, 8), BATCH);
        assert_eq!(shared_take(0, 0), 1);
        let items: Vec<usize> = (0..40).collect();
        let made = try_map_shared_on(&items, 4, || (), |_, i, &n| Ok::<_, Cancelled>((i, n * 2))).unwrap();
        assert_eq!(made, items.iter().map(|&n| (n, n * 2)).collect::<Vec<_>>());
    }

    /// Runs hand their results on in order, with each item's own index, on any number of threads,
    /// and each run's results go to the sink before the next run is made: the results never all
    /// wait at once (#4678 B5).
    #[test]
    fn runs_hand_results_on_in_order_before_the_next_run() {
        let items: Vec<usize> = (0..101).collect();
        for threads in [1, 2, 3, 8] {
            let made = std::sync::atomic::AtomicUsize::new(0);
            let (mut seen, mut most_waiting) = (Vec::new(), 0);
            try_map_runs_on::<_, _, _, Cancelled>(
                &items,
                threads,
                || (),
                |_, i, &item| {
                    made.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Ok((i, item * 3))
                },
                |&item, (i, r)| {
                    assert_eq!((i, r), (item, item * 3), "{threads} threads");
                    seen.push(item);
                    // Results produced so far that had not yet been consumed when this item arrived.
                    most_waiting = most_waiting.max(made.load(std::sync::atomic::Ordering::SeqCst) - seen.len() + 1);
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(seen, items, "{threads} threads");
            assert!(most_waiting <= threads * RUN_PER_THREAD, "{most_waiting} results waited on {threads} threads");
        }
    }

    /// The sink's error stops the work: no item after the run it failed in is made.
    #[test]
    fn a_sinks_error_stops_the_runs() {
        let items: Vec<usize> = (0..50).collect();
        let made = std::sync::atomic::AtomicUsize::new(0);
        let r = try_map_runs_on::<_, _, _, String>(
            &items,
            2,
            || (),
            |_, _, _| {
                made.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            },
            |&item, ()| if item == 5 { Err("stop".to_string()) } else { Ok(()) },
        );
        assert_eq!(r, Err("stop".to_string()));
        assert_eq!(made.load(std::sync::atomic::Ordering::SeqCst), 2 * 2 * RUN_PER_THREAD);
    }

    /// The raster row workers inherit the initiating predicate, rather than creating a root
    /// request context on a new thread.
    #[test]
    fn raster_rows_keep_their_request_context() {
        let mut rows = vec![0u8; 256];
        rustgis_data::source::remote::with_still(std::sync::Arc::new(|| true), || {
            assert_eq!(
                for_each_row(
                    rows.chunks_mut(1),
                    4,
                    || (),
                    |_, _, row| {
                        assert!(rustgis_data::source::remote::current_still().is_some());
                        row[0] = 1;
                    }
                ),
                Ok(())
            );
            let items = try_map_on(
                &rows,
                4,
                || (),
                |_, _, value| {
                    assert!(rustgis_data::source::remote::current_still().is_some());
                    Ok::<_, Cancelled>(*value)
                },
            );
            assert_eq!(items, Ok(vec![1; 256]));
        });
        assert!(rustgis_data::source::remote::current_still().is_none());
    }

    #[test]
    fn a_work_cap_grows_with_the_threads_a_run_takes() {
        assert_eq!(work_cap(400, 1), 400);
        assert_eq!(work_cap(400, 16), 6400);
        assert_eq!(work_cap(400, 0), 400, "no threads counts as one");
        assert_eq!(work_cap(usize::MAX, 2), usize::MAX, "no overflow");
    }

    /// The infallible case, for the tests.
    fn map_on<T: Sync, S, R: Send>(
        items: &[T],
        threads: usize,
        scratch: impl Fn() -> S + Sync,
        f: impl Fn(&mut S, usize, &T) -> R + Sync,
    ) -> Vec<R> {
        try_map_on(items, threads, scratch, |s, i, item| Ok::<R, Cancelled>(f(s, i, item))).unwrap_or_default()
    }

    fn map<T: Sync, S, R: Send>(
        items: &[T],
        min_items: usize,
        scratch: impl Fn() -> S + Sync,
        f: impl Fn(&mut S, usize, &T) -> R + Sync,
    ) -> Vec<R> {
        try_map(items, min_items, scratch, |s, i, item| Ok::<R, Cancelled>(f(s, i, item))).unwrap_or_default()
    }

    #[test]
    fn items_made_on_several_threads_come_back_in_their_order() {
        let items: Vec<u64> = (0..1_000).collect();
        let alone: Vec<u64> = items.iter().map(|x| x * x + 1).collect();
        // Each item comes with its index, here equal to its value.
        let square = |_: &mut (), i: usize, x: &u64| {
            assert_eq!(i as u64, *x);
            x * x + 1
        };
        for threads in [1, 2, 3, 16, 64] {
            assert_eq!(map_on(&items, threads, || (), square), alone, "{threads} threads");
            assert_eq!(map_on(&items[..3], threads, || (), square), alone[..3], "{threads} threads, 3 items");
            assert!(map_on(&items[..0], threads, || (), square).is_empty());
        }
        // Below the threshold, and in the browser, one thread.
        assert_eq!(threads_for(10, 256), 1);
        assert_eq!(map(&items, 256, || (), square), alone);
    }

    #[test]
    fn each_thread_makes_its_scratch_once() {
        let made = std::sync::atomic::AtomicUsize::new(0);
        let items: Vec<usize> = (0..1_000).collect();
        // Each item records how many it saw before it on its thread, from that thread's scratch.
        let seen = map_on(
            &items,
            4,
            || {
                made.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                0usize
            },
            |count, _, _| {
                *count += 1;
                *count
            },
        );
        let scratches = made.load(std::sync::atomic::Ordering::Relaxed);
        assert!((1..=4).contains(&scratches), "{scratches}");
        // A thread's first item sees 1; a thread that found nothing left has no first item.
        let firsts = seen.iter().filter(|c| **c == 1).count();
        assert!((1..=scratches).contains(&firsts), "{firsts} of {scratches}");
    }

    #[test]
    fn a_workers_panic_reaches_the_caller() {
        // Only the workers panic, not this thread. Each item takes a moment, so workers get some,
        // unless none could start: then nothing panics, which is right too.
        let items: Vec<u32> = (0..200).collect();
        let caller = std::thread::current().id();
        let on_worker = std::sync::atomic::AtomicBool::new(false);
        let r = std::panic::catch_unwind(|| {
            map_on(
                &items,
                4,
                || (),
                |_, _, x| {
                    std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: pace items so worker threads can enter the panic fixture
                    if std::thread::current().id() != caller {
                        on_worker.store(true, std::sync::atomic::Ordering::Relaxed);
                        panic!("a worker's panic");
                    }
                    *x
                },
            )
        });
        assert_eq!(r.is_err(), on_worker.load(std::sync::atomic::Ordering::Relaxed));
    }

    #[test]
    fn a_failing_item_stops_the_threads_and_its_error_comes_back() {
        let items: Vec<u32> = (0..1_000).collect();
        let f = |_: &mut (), _: usize, x: &u32| if *x == 500 || *x == 700 { Err(x.to_string()) } else { Ok(*x) };
        // On one thread, the first in input order.
        assert_eq!(try_map_on(&items, 1, || (), f), Err("500".to_string()));
        for threads in [2, 3, 16] {
            let e = try_map_on(&items, threads, || (), f).err();
            assert!(matches!(e.as_deref(), Some("500" | "700")), "{threads} threads");
            assert_eq!(try_map_on(&items, threads, || (), |_, _, x| Ok::<_, Cancelled>(*x)), Ok(items.clone()), "{threads} threads");
        }
        // Items still waiting when one fails are left: far fewer than all of them run.
        let ran = std::sync::atomic::AtomicUsize::new(0);
        let r = try_map_on(
            &items,
            4,
            || (),
            |_, _, x| {
                ran.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if *x == 0 { Err(Cancelled) } else { Ok(()) }
            },
        );
        assert!(r.is_err());
        assert!(ran.load(std::sync::atomic::Ordering::Relaxed) < items.len());
    }

    #[test]
    fn each_row_is_written_in_its_place() {
        let alone: Vec<usize> = (0..37 * 5).map(|i| i / 5 * 3 + i % 5).collect();
        for threads in [1, 2, 5, 16, 64] {
            let mut out = vec![0usize; 37 * 5];
            let made = for_each_row(
                out.chunks_mut(5),
                threads,
                || (),
                |_, r, row: &mut [usize]| {
                    row.iter_mut().enumerate().for_each(|(c, o)| *o = r * 3 + c);
                },
            );
            assert_eq!(made, Ok(()));
            assert_eq!(out, alone, "{threads} threads");
        }
        // Many cheap rows per thread, taken several at a time.
        let tall: Vec<usize> = (0..5_000).collect();
        for threads in [2, 16] {
            let mut out = vec![0usize; 5_000];
            assert_eq!(for_each_row(out.chunks_mut(1), threads, || (), |_, r, row: &mut [usize]| row[0] = r), Ok(()));
            assert_eq!(out, tall, "{threads} threads");
        }
        let mut none: Vec<u8> = Vec::new();
        assert_eq!(for_each_row(none.chunks_mut(5), 4, || (), |_, _, _: &mut [u8]| panic!("no rows")), Ok(()));
        // Small work, and the browser: one thread; never more threads than rows.
        assert_eq!(threads_for_rows(100, MIN_ROW_WORK - 1, 0), 1);
        assert!(threads_for_rows(3, usize::MAX, 0) <= 3);
        // Scratch larger than the budget: one thread more than it holds, none beyond.
        assert!(threads_for_rows(100, usize::MAX, scratch_budget()) <= 2);
        assert_eq!(threads_for_rows(100, usize::MAX, usize::MAX), 1);
    }

    #[test]
    fn a_workers_panic_stops_the_other_threads() {
        // A worker panics on its first item; the others stop after the items they are making,
        // far short of all of them.
        let items: Vec<u32> = (0..2_000).collect();
        let caller = std::thread::current().id();
        let ran = std::sync::atomic::AtomicUsize::new(0);
        let r = std::panic::catch_unwind(|| {
            map_on(
                &items,
                4,
                || (),
                |_, _, x| {
                    ran.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if std::thread::current().id() != caller {
                        panic!("a worker's panic");
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: pace items so worker threads can enter the panic fixture
                    *x
                },
            )
        });
        assert!(r.is_err(), "no worker ran an item");
        assert!(ran.load(std::sync::atomic::Ordering::Relaxed) < items.len() / 2, "{}", ran.load(std::sync::atomic::Ordering::Relaxed));
    }

    /// The threads a run starts work in its plane (#2032 C2e-2): a run in a projected system's own
    /// plane isn't worked on in the analysis plane on the threads it hands rows or items to.
    #[test]
    fn the_threads_work_in_the_runs_plane() {
        use crate::convert::{Plane, RunPlane, install, run_plane};
        // A plane in US survey feet with x west and y south (`+axis=wsu`): its unit and axes go to
        // the threads with it, into their scratch set-up too (#2032 C2e-3).
        let run = RunPlane { plane: Plane::Own, unit_m: 0.304_800_609_601_219, axes: [(-1.0, 0.0), (0.0, -1.0)] };
        let _own = install(run);
        let items: Vec<u32> = (0..5_000).collect();
        let set_up = std::sync::Mutex::new(Vec::new());
        let planes = try_map_on(&items, 4, || set_up.lock().unwrap().push(run_plane()), |_, _, _| Ok::<_, Cancelled>(run_plane())).unwrap();
        assert!(planes.iter().all(|p| *p == run));
        let seen = std::sync::Mutex::new(Vec::new());
        let mut rows = vec![0u8; 5_000];
        for_each_row(rows.chunks_mut(1), 4, || set_up.lock().unwrap().push(run_plane()), |_, _, _| seen.lock().unwrap().push(run_plane()))
            .unwrap();
        assert!(seen.lock().unwrap().iter().all(|p| *p == run));
        let set_up = set_up.into_inner().unwrap();
        assert!(!set_up.is_empty() && set_up.iter().all(|p| *p == run), "{set_up:?}");
    }

    #[test]
    fn a_cancelled_run_stops_its_threads_and_counts_what_they_made() {
        for threads in [1, 4] {
            let control = crate::control::Control::new();
            let _run = crate::control::install(Some(control.clone()));
            // Rows: the run is cancelled on the 100th; the threads stop after the rows they hold.
            let made = std::sync::atomic::AtomicUsize::new(0);
            let mut out = vec![0u8; 5_000];
            crate::control::begin(out.len());
            let r = for_each_row(
                out.chunks_mut(1),
                threads,
                || (),
                |_, _, row: &mut [u8]| {
                    if made.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 99 {
                        control.cancel();
                    }
                    row[0] = 1;
                },
            );
            assert_eq!(r, Err(Cancelled), "{threads} threads");
            let made = made.load(std::sync::atomic::Ordering::Relaxed);
            assert!(made < 1_000, "{threads} threads made {made}");
            let (done, total) = control.progress().unwrap_or_default();
            assert!(total == 5_000 && done >= 100 && done <= made as u64, "{threads} threads: {done} of {total}");
            // Items, likewise.
            let control2 = crate::control::Control::new();
            let _inner = crate::control::install(Some(control2.clone()));
            let items: Vec<u32> = (0..5_000).collect();
            let r = try_map_on(
                &items,
                threads,
                || (),
                |_, i, x| {
                    if i == 99 {
                        control2.cancel();
                    }
                    Ok::<_, String>(*x)
                },
            );
            assert_eq!(r.err().as_deref(), Some(crate::control::CANCELLED), "{threads} threads");
        }
    }

    #[test]
    fn a_workers_panic_on_a_row_reaches_the_caller_and_stops_the_others() {
        let caller = std::thread::current().id();
        let ran = std::sync::atomic::AtomicUsize::new(0);
        let mut out = vec![0u8; 2_000];
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            for_each_row(
                out.chunks_mut(1),
                4,
                || (),
                |_, _, _: &mut [u8]| {
                    ran.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if std::thread::current().id() != caller {
                        panic!("a worker's panic");
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: pace items so worker threads can enter the panic fixture
                },
            )
        }));
        assert!(r.is_err(), "no worker took a row");
        assert!(ran.load(std::sync::atomic::Ordering::Relaxed) < 1_000, "{}", ran.load(std::sync::atomic::Ordering::Relaxed));
    }

    /// A few long items each get a thread of their own, as many as there are (below the cores),
    /// and come back in their places.
    #[test]
    fn long_items_are_taken_one_at_a_time() {
        assert_eq!(threads_for_each(1, 2, 1), 1);
        assert_eq!(threads_for_each(3, 2, 1), cores().min(3));
        assert_eq!(threads_for_each(3, 2, usize::MAX), 1);
        let items: Vec<usize> = (0..5).collect();
        let seen = std::sync::Mutex::new(std::collections::HashSet::new());
        let made = try_map_each_on(
            &items,
            5,
            || (),
            |_, i, &x| {
                if let Ok(mut s) = seen.lock() {
                    s.insert(std::thread::current().id());
                }
                // Long enough that the other threads start and take the rest.
                std::thread::sleep(std::time::Duration::from_millis(50)); // test-wait: simulate long items so workers share the queue
                Ok::<_, Cancelled>((i, x * 10))
            },
        )
        .unwrap();
        assert_eq!(made, vec![(0, 0), (1, 10), (2, 20), (3, 30), (4, 40)]);
        if cores() > 1 {
            assert!(seen.lock().unwrap().len() > 1, "five long items stayed on one thread");
        }
    }

    #[test]
    fn no_more_threads_than_batches() {
        assert_eq!(threads_for(10, 256), 1);
        assert!(threads_for(20, 1) <= 2);
        assert!(threads_for(300, 1) <= 300usize.div_ceil(BATCH));
    }
}
