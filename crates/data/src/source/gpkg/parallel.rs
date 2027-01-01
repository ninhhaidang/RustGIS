//! A whole read of a GeoPackage table on several threads, each building its rows into columns
//! ([`GpkgSource::visit_whole_in_parts`]).
//!
//! The table's rows are cut, in key order, into ranges of a whole number of column parts
//! ([`crate::columns::PART`] rows). Each worker reads every `n`-th range on a read-only connection
//! of its own with the read a single connection makes ([`GpkgSource::visit_rows_in`]), and builds
//! its rows with the same column builder, so its parts are the parts that read would build there.
//! The reading thread takes the finished ranges in key order and joins their parts to the layer's
//! without copying them, so the rows, their order, ids, values and counted notices are the same.
//! A worker that can't finish a range (an error, the memory budget, Cancel, a thread the system
//! refused) stops; the reading thread reads the rows after the last range it took on a connection
//! of its own, as a read on one connection would, and fails as that read fails.

use super::{GpkgSource, PAGE_CACHE_KIB, err, quote};
use crate::columns::{BuiltRows, ReadBuilder};
use crate::source::Batch;
use crate::source::chunk_memory::ReadRows;
use crate::{DataError, Feature, Field, Result};
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc;

/// The rows a table needs before its whole read is split; a smaller one is read on one connection.
const SPLIT_ROWS: u64 = 65_536;
/// The column parts in a range.
const RANGE_PARTS: usize = 4;
/// A connection's page cache when it reads a range, or only the keys: it reads its pages once, in
/// order, so it needs few of them.
const SMALL_CACHE_KIB: usize = 2048;
/// What a worker takes beside the rows it builds: its page cache, a row's decoding and a column's
/// encoding ([`ReadBuilder::encode_bound`]), with room to spare. Workers are kept within
/// [`crate::memory::thread_scratch`] by it.
const WORKER_SCRATCH: usize = 32 << 20;
/// The least a worker takes from the budget at a time.
const RESERVE_STEP: usize = 16 << 20;

/// Which rows a read on one connection reads, and how.
#[derive(Clone, Copy)]
pub(super) struct Scope<'a> {
    pub(super) keys: Keys,
    /// The connection to read on, already in its read transaction; a connection of its own when
    /// `None`.
    pub(super) conn: Option<&'a rusqlite::Connection>,
    /// The page cache's most, in KiB.
    pub(super) cache_kib: usize,
    /// Whether the read's progress was begun before it, so it only counts.
    pub(super) begun: bool,
}

impl Scope<'static> {
    /// Every row, as a read on its own.
    pub(super) const WHOLE: Scope<'static> = Scope { keys: Keys::All, conn: None, cache_kib: PAGE_CACHE_KIB, begun: false };
}

/// Rows by their key, the table's integer primary key.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Keys {
    All,
    /// From the first key to the last, both in.
    Between(i64, i64),
    /// After this key.
    After(i64),
}

impl Keys {
    /// The `WHERE` clause that reads them by `key`, and its parameters. Only a table with an
    /// integer key is read by range.
    pub(super) fn filter(self, key: Option<&str>) -> Result<(String, Vec<i64>)> {
        let no_key = || DataError::Format("GeoPackage: a range of rows of a table without an integer key".into());
        Ok(match self {
            Keys::All => (String::new(), Vec::new()),
            Keys::Between(a, b) => (format!(" WHERE {} BETWEEN ?1 AND ?2", key.ok_or_else(no_key)?), vec![a, b]),
            Keys::After(a) => (format!(" WHERE {} > ?1", key.ok_or_else(no_key)?), vec![a]),
        })
    }
}

/// How a whole read is split.
#[derive(Clone, Copy)]
pub(super) struct Split {
    /// Worker threads; fewer than two reads on one connection.
    pub(super) threads: usize,
    /// The rows in a range, a whole number of column parts.
    pub(super) range_rows: u64,
    /// A key at which a worker stops as one that can't go on does (for tests).
    #[cfg(test)]
    pub(super) stop_at: Option<i64>,
}

#[cfg(test)]
thread_local! {
    /// The split a test asks for in place of [`Split::auto`].
    pub(super) static SPLIT: Cell<Option<Split>> = const { Cell::new(None) };
    /// Rows this thread joined from workers.
    pub(super) static JOINED: Cell<u64> = const { Cell::new(0) };
}

impl Split {
    /// From the threads setting ([`crate::threads::max`]), for a table of `rows`: one connection
    /// below [`SPLIT_ROWS`]. The browser reads GeoPackages with a reader of its own.
    pub(super) fn auto(rows: Option<u64>) -> Split {
        #[cfg(test)]
        if let Some(split) = SPLIT.with(Cell::get) {
            return split;
        }
        let threads = if rows.unwrap_or(0) < SPLIT_ROWS { 1 } else { crate::threads::max() };
        Split {
            threads,
            range_rows: (RANGE_PARTS * crate::columns::PART) as u64,
            #[cfg(test)]
            stop_at: None,
        }
    }
}

/// A range a worker read whole.
struct Done {
    builder: ReadBuilder,
    batch: Batch,
    /// Heap bytes held by `batch` counter buffers until `add` consumes them.
    batch_bytes: usize,
    /// The features that kept only some of their parts.
    part_kept: usize,
    /// What it took from the budget, its rows and `batch` buffers included.
    allowance: usize,
    /// The rows it stepped through, for the progress.
    rows: u64,
}

/// A worker's progress: it counts the rows read for the reading thread to report, and stops as
/// the run's probe does, or once the read ends.
struct Counting {
    probe: Option<Arc<dyn crate::progress::Probe>>,
    stop: Arc<AtomicBool>,
    rows: AtomicU64,
}

impl crate::progress::Probe for Counting {
    fn cancelled(&self) -> bool {
        self.stop.load(Relaxed) || self.probe.as_ref().is_some_and(|p| p.cancelled())
    }
    fn begin(&self, _total: u64) {}
    fn advance(&self, n: u64) {
        self.rows.fetch_add(n, Relaxed);
    }
}

impl GpkgSource {
    /// A whole read of the table ([`GpkgSource::visit_rows`]) on `split`'s threads where it can:
    /// a table with an integer key and rows enough, in a database not in WAL mode, encoded in
    /// UTF-8. Workers build ranges of rows into columns and hand them to `parts`, in order; the rest
    /// of the read, or all of it, goes to `visit` row by row on one connection.
    ///
    /// The workers see the database as the reading thread does: its read transaction is open
    /// before they start, and outside WAL mode that keeps any writer from committing until the
    /// read ends, so every connection reads the same rows. A database in WAL mode lets a writer
    /// commit between the connections' reads, so it is read on one connection.
    ///
    /// Each worker takes what it holds from the budget left (`workspace_left`) as it goes, a step
    /// at a time, and keeps a column's encoding within it as the read on one connection does; one
    /// that can't take more stops, and the rows from its range on are read on one connection,
    /// which refuses them as it would have.
    ///
    /// With `only`, every connection reads just those fields and no geometry, as
    /// [`GpkgSource::visit_rows`] does with them.
    pub(super) fn visit_whole_in_parts(
        &self,
        check_workspace: &dyn Fn(usize) -> Result<()>,
        workspace_left: &dyn Fn() -> usize,
        visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
        parts: &mut dyn FnMut(BuiltRows, usize) -> Result<()>,
        only: Option<&[Field]>,
        split: Split,
    ) -> Result<Batch> {
        let mut sink = ReadRows::Whole { check_workspace, workspace_left: None, visit, split: None };
        let scratch = crate::memory::thread_scratch();
        let threads = split.threads.min(scratch / WORKER_SCRATCH);
        let key = self.split_key();
        let range_rows = split.range_rows.max(1).next_multiple_of(crate::columns::PART as u64);
        let mut planned = None;
        if threads >= 2 && key.is_some() {
            planned = self.plan(range_rows, check_workspace)?;
        }
        let Some((snapshot, ranges, fixed)) = planned.filter(|(_, ranges, _)| ranges.len() >= 2) else {
            let (mut out, part_kept) = self.visit_rows_in(None, &mut sink, Some(workspace_left), only, Scope::WHOLE)?;
            out.notes.extend(super::super::split::lost_note(&sink, part_kept));
            return Ok(out);
        };
        let threads = threads.min(ranges.len());
        let width = only.unwrap_or(&self.info.fields).len();
        let mut out = Batch { complete: true, ..Batch::default() };
        let counts = sink.reserve_counts(width, [&mut out.unread_dates, &mut out.rounded_dates, &mut out.not_utf8], fixed)?;
        let fixed = fixed.saturating_add(counts);
        crate::progress::begin(self.progress_total());
        let room = AtomicUsize::new(workspace_left().saturating_sub(fixed));
        let stop = Arc::new(AtomicBool::new(false));
        let probe = crate::progress::current();
        // Each worker opens the database again, so the run's guard goes with it.
        let guard = crate::open_guard::current();
        let mut part_kept = 0usize;
        let ended = std::thread::scope(|scope| {
            let mut taken = Vec::with_capacity(threads);
            for first in 0..threads {
                let (tx, rx) = mpsc::sync_channel::<Done>(1);
                taken.push(rx);
                let (ranges, room, stop, probe, guard) = (&ranges, &room, stop.clone(), probe.clone(), guard.clone());
                // A thread the system refuses drops its sender: its first range ends the split.
                let _ = std::thread::Builder::new().spawn_scoped(scope, move || {
                    crate::open_guard::with_guard(guard, || {
                        self.work(
                            ranges,
                            first,
                            threads,
                            room,
                            stop,
                            probe,
                            only,
                            #[cfg(test)]
                            split.stop_at,
                            &tx,
                        );
                    });
                });
            }
            let ended = self.join(&taken, &ranges, &room, fixed, workspace_left, parts, &mut out, &mut part_kept);
            // The workers stop at their next row, or when they would hand over a range.
            stop.store(true, Relaxed);
            ended
        });
        drop(ranges);
        if let Some(keys) = ended? {
            // On the reading thread's connection, in the snapshot the workers read.
            let scope = Scope { keys, conn: Some(&snapshot.0), cache_kib: PAGE_CACHE_KIB, begun: true };
            let (rest, kept) = self.visit_rows_in(None, &mut sink, Some(workspace_left), only, scope)?;
            add(&mut out, rest);
            part_kept = part_kept.saturating_add(kept);
        }
        out.notes.extend(super::super::split::lost_note(&sink, part_kept));
        Ok(out)
    }

    /// The key a read is split by: the table's integer primary key, which is its rowid.
    pub(super) fn split_key(&self) -> Option<String> {
        match (self.row_order, &self.pk) {
            (super::RowOrder::Key, Some(pk)) => Some(quote(pk)),
            _ => None,
        }
    }

    /// The reading thread's connection, in its read transaction, the table's ranges of `range_rows`
    /// rows each by their first and last keys, and the bytes the reading thread holds for them;
    /// `None` for a table read on one connection.
    fn plan(&self, range_rows: u64, check_workspace: &dyn Fn(usize) -> Result<()>) -> Result<Option<(Snapshot, Vec<(i64, i64)>, usize)>> {
        let Some(key) = self.split_key() else { return Ok(None) };
        let conn = self.traversal_connection()?;
        conn.pragma_update(None, "cache_size", -(SMALL_CACHE_KIB as i64)).map_err(err)?;
        let fixed = (SMALL_CACHE_KIB << 11).saturating_add(64 << 10);
        if check_workspace(fixed).is_err() {
            return Ok(None);
        }
        // Held until the read ends; take the read lock before checking journal_mode so another
        // connection cannot switch to WAL before the keys and workers read.
        conn.execute_batch("BEGIN").map_err(err)?;
        let conn = Snapshot(conn);
        let _ = conn.0.prepare("SELECT 1 FROM sqlite_master LIMIT 1").map_err(err)?.exists([]).map_err(err)?;
        let wal =
            conn.0.pragma_query_value(None, "journal_mode", |r| r.get::<_, String>(0)).map_or(true, |m| m.eq_ignore_ascii_case("wal"));
        if wal || !super::statement_memory_holds(&conn.0, &self.table)? {
            return Ok(None);
        }
        let mut st = conn.0.prepare(&format!("SELECT {key} FROM {} ORDER BY {key}", quote(&self.table))).map_err(err)?;
        let mut rows = st.query([]).map_err(err)?;
        let mut ranges = Vec::new();
        let (mut n, mut first, mut last) = (0u64, 0i64, 0i64);
        while let Some(r) = rows.next().map_err(err)? {
            let k = r.get::<_, i64>(0).map_err(err)?;
            if n.is_multiple_of(range_rows) {
                first = k;
                // Asked between ranges, as a range takes a while.
                crate::progress::check()?;
            }
            last = k;
            n += 1;
            if n.is_multiple_of(range_rows) {
                ranges.push((first, last));
            }
        }
        if !n.is_multiple_of(range_rows) {
            ranges.push((first, last));
        }
        drop(rows);
        drop(st);
        let fixed = fixed.saturating_add(crate::memory::allocation_block(ranges.capacity().saturating_mul(size_of::<(i64, i64)>())));
        if check_workspace(fixed).is_err() {
            return Ok(None);
        }
        Ok(Some((conn, ranges, fixed)))
    }

    /// Takes the ranges in order from the workers (range `i` from worker `i % n`), counting each
    /// in `out` and its progress and joining its parts to the layer's, until a worker stops: the
    /// keys left for one connection, or `None` once every range was taken.
    #[expect(clippy::too_many_arguments, reason = "the read's state, shared with its workers")]
    fn join(
        &self,
        taken: &[mpsc::Receiver<Done>],
        ranges: &[(i64, i64)],
        room: &AtomicUsize,
        fixed: usize,
        workspace_left: &dyn Fn() -> usize,
        parts: &mut dyn FnMut(BuiltRows, usize) -> Result<()>,
        out: &mut Batch,
        part_kept: &mut usize,
    ) -> Result<Option<Keys>> {
        let mut after = Keys::All;
        let mut joined_parts = 0usize;
        let mut prev_encode = 0usize;
        for (i, &(_, last)) in ranges.iter().enumerate() {
            let Some(Ok(done)) = taken.get(i % taken.len().max(1)).map(mpsc::Receiver::recv) else { return Ok(Some(after)) };
            let before = workspace_left();
            let done_parts = done.builder.part_count();
            let next_encode = done.builder.tail_encode_bound();
            // Exclude `done.batch`'s retained buffers from join-time scratch headroom until `add`
            // consumes them.
            let parts_allowance = done.allowance.saturating_sub(done.batch_bytes);
            let slack = parts_allowance.saturating_sub(done.builder.held_bytes());
            let want = prev_encode.saturating_add(ReadBuilder::append_index_bound(joined_parts, done_parts)).saturating_sub(slack);
            let extra = take_up_to(room, want);
            let reserved = parts_allowance.saturating_add(extra);
            let beside = before.saturating_sub(reserved).max(fixed);
            // Parts the layer can't take are read again on one connection, which refuses them
            // as it would have.
            if parts(BuiltRows(done.builder), beside).is_err() {
                let grew = before.saturating_sub(workspace_left());
                let returned = reserved.saturating_add(done.batch_bytes);
                drop(done.batch);
                if returned >= grew {
                    room.fetch_add(returned - grew, Relaxed);
                } else {
                    let _ = take_up_to(room, grew - returned);
                }
                return Ok(Some(after));
            }
            let grew = before.saturating_sub(workspace_left());
            add(out, done.batch);
            // Publish the net allowance change atomically once `done.batch` is consumed so
            // retained bytes are never exposed as free.
            let settled = reserved.saturating_add(done.batch_bytes);
            if settled >= grew {
                room.fetch_add(settled - grew, Relaxed);
            } else {
                let _ = take_up_to(room, grew - settled);
            }
            if done_parts > 0 {
                joined_parts = joined_parts.saturating_add(done_parts);
                prev_encode = next_encode;
            }
            #[cfg(test)]
            JOINED.with(|n| n.set(n.get() + done.rows));
            *part_kept = part_kept.saturating_add(done.part_kept);
            after = Keys::After(last);
            crate::progress::step(usize::try_from(done.rows).unwrap_or(usize::MAX))?;
        }
        Ok(None)
    }

    /// Reads ranges `first`, `first + step`, … and sends each as it is read whole. Returns at the
    /// first it can't, or when the read ends, which drops the sender and tells the reading thread.
    #[expect(clippy::too_many_arguments, reason = "the read's state, shared with the reading thread")]
    fn work(
        &self,
        ranges: &[(i64, i64)],
        first: usize,
        step: usize,
        room: &AtomicUsize,
        stop: Arc<AtomicBool>,
        probe: Option<Arc<dyn crate::progress::Probe>>,
        only: Option<&[Field]>,
        #[cfg(test)] stop_at: Option<i64>,
        tx: &mpsc::SyncSender<Done>,
    ) {
        let counting = Arc::new(Counting { probe, stop: stop.clone(), rows: AtomicU64::new(0) });
        let _probe = crate::progress::install(Some(counting.clone() as Arc<dyn crate::progress::Probe>));
        for &(a, b) in ranges.iter().skip(first).step_by(step.max(1)) {
            if stop.load(Relaxed) {
                return;
            }
            let Some(done) = self.read_range(
                a,
                b,
                room,
                only,
                #[cfg(test)]
                stop_at,
                &counting,
            ) else {
                return;
            };
            if let Err(mpsc::SendError(done)) = tx.send(done) {
                let returned = done.allowance;
                drop(done);
                room.fetch_add(returned, Relaxed);
                return;
            }
        }
    }

    /// Range `a..=b` built into columns, taking from `room` what it holds; `None` when it can't be
    /// read whole.
    fn read_range(
        &self,
        a: i64,
        b: i64,
        room: &AtomicUsize,
        only: Option<&[Field]>,
        #[cfg(test)] stop_at: Option<i64>,
        counting: &Counting,
    ) -> Option<Done> {
        let fields = only.unwrap_or(&self.info.fields);
        let builder = RefCell::new(ReadBuilder::new(fields));
        let held = Cell::new(ReadBuilder::empty_bytes());
        let allowance = Cell::new(0usize);
        // Takes from the room left what holding `bytes` in all needs.
        let take = |bytes: usize| -> bool {
            let have = allowance.get();
            if bytes <= have {
                return true;
            }
            let need = bytes - have;
            for ask in [need.max(RESERVE_STEP), need] {
                if room.try_update(Relaxed, Relaxed, |r| r.checked_sub(ask)).is_ok() {
                    allowance.set(have.saturating_add(ask));
                    return true;
                }
            }
            false
        };
        // Any error stops the worker; the read on one connection then meets it, or not.
        let stopped = || DataError::Format("GeoPackage: parallel worker stopped".into());
        let check = |bytes: usize| if take(held.get().saturating_add(bytes)) { Ok(()) } else { Err(stopped()) };
        // Expose only bytes already reserved for this worker, never unclaimed global room.
        let left = || {
            let have = allowance.get().saturating_sub(held.get());
            if have < RESERVE_STEP / 2 {
                let extra = take_up_to(room, RESERVE_STEP);
                allowance.set(allowance.get().saturating_add(extra));
            }
            allowance.get().saturating_sub(held.get())
        };
        let mut push = |row: Feature, decoder: usize| -> Result<()> {
            #[cfg(test)]
            if stop_at.is_some_and(|k| row.id == k as u64) {
                return Err(stopped());
            }
            let mut builder = builder.borrow_mut();
            let Feature { id, geometry, attrs, zm } = row;
            let shape = crate::Shape::try_of_feature(geometry, zm).map_err(|_| stopped())?;
            let (cost, encode) = builder.push_cost(&shape, &attrs);
            if !take(cost.saturating_add(decoder).saturating_add(encode)) {
                return Err(stopped());
            }
            builder.push(id, shape, attrs, allowance.get().saturating_sub(decoder), stopped)?;
            held.set(builder.held_bytes());
            Ok(())
        };
        let mut sink = ReadRows::Whole { check_workspace: &check, workspace_left: None, visit: &mut push, split: None };
        let scope = Scope { keys: Keys::Between(a, b), conn: None, cache_kib: SMALL_CACHE_KIB, begun: true };
        counting.rows.store(0, Relaxed);
        let read = self.visit_rows_in(None, &mut sink, Some(&left), only, scope);
        drop(sink);
        let Ok((batch, part_kept)) = read else {
            drop(builder);
            room.fetch_add(allowance.get(), Relaxed);
            return None;
        };
        let builder = builder.into_inner();
        let batch_kept = batch_bytes(&batch);
        let kept = builder.held_bytes().saturating_add(batch_kept).min(allowance.get());
        let excess = allowance.get() - kept;
        if excess > 0 {
            room.fetch_add(excess, Relaxed);
        }
        Some(Done { builder, batch, batch_bytes: batch_kept.min(kept), part_kept, allowance: kept, rows: counting.rows.load(Relaxed) })
    }
}

/// Heap bytes held by a range's `Batch` counter buffers while it waits to be joined.
fn batch_bytes(batch: &Batch) -> usize {
    use crate::memory::allocation_block as block;
    [&batch.unread_dates, &batch.rounded_dates, &batch.not_utf8, &batch.null_text]
        .into_iter()
        .fold(0usize, |n, v| n.saturating_add(block(v.capacity().saturating_mul(size_of::<usize>()))))
}

/// Takes up to `want` bytes from `room`, returning how many it took.
fn take_up_to(room: &AtomicUsize, want: usize) -> usize {
    if want == 0 {
        return 0;
    }
    let mut taken = 0;
    let _ = room.try_update(Relaxed, Relaxed, |r| {
        taken = r.min(want);
        (taken > 0).then(|| r - taken)
    });
    taken
}

/// A connection in a read transaction, ended when dropped.
struct Snapshot(rusqlite::Connection);

impl Drop for Snapshot {
    fn drop(&mut self) {
        let _ = self.0.execute_batch("ROLLBACK");
    }
}

/// Adds what a part of a read counted to `out`.
fn add(out: &mut Batch, from: Batch) {
    out.matched = out.matched.saturating_add(from.matched);
    out.skipped = out.skipped.saturating_add(from.skipped);
    for (into, from) in [
        (&mut out.unread_dates, &from.unread_dates),
        (&mut out.rounded_dates, &from.rounded_dates),
        (&mut out.not_utf8, &from.not_utf8),
        (&mut out.null_text, &from.null_text),
    ] {
        for (k, &n) in from.iter().enumerate() {
            crate::source::unread_dates_by(into, k, n);
        }
    }
    for note in from.notes.into_vec() {
        match note.tally.as_deref() {
            Some(crate::loss::Tally { counted: crate::loss::Counted::InfiniteZm, count, .. }) => {
                out.notes.count_infinite_zm(count.unwrap_or(0));
            }
            Some(crate::loss::Tally { counted: crate::loss::Counted::Curves, count, .. }) => {
                out.notes.count_curves(count.unwrap_or(0));
            }
            _ => out.notes.push(note),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{JOINED, SPLIT, Split};
    use crate::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
    use std::cell::Cell;

    /// A point table of about 17,000 rows whose keys have gaps (every seventh, and a run of 4,000)
    /// and one far past the rest. With `bad`, it holds values a read counts and rows it leaves
    /// out: unreadable and rounded dates, text that isn't UTF-8, yes/no text that is neither,
    /// geometry that can't be read, curves, and none at all.
    fn fixture(dir: &std::path::Path, bad: bool) -> std::path::PathBuf {
        let path = dir.join("split.gpkg");
        let fields = ["name", "n", "v", "day", "at", "ok"]
            .into_iter()
            .zip([FieldType::Text, FieldType::Integer, FieldType::Double, FieldType::Date, FieldType::DateTime, FieldType::Boolean])
            .map(|(name, ty)| Field::new(name, ty))
            .collect();
        let mut ds = Dataset::new("split", GeometryType::Point, fields);
        for i in 0..24_000i64 {
            let point = Geometry::Point(rustgis_geom::Coord::new(i as f64 / 100.0, 45.0 - i as f64 / 1000.0));
            let attrs = vec![
                Value::Text(format!("parcel {}", i % 37)),
                Value::Int(i * 3),
                Value::Float(i as f64 / 7.0),
                Value::Null,
                Value::Null,
                Value::Bool(i % 2 == 0),
            ];
            ds.push_next(Some(point), attrs);
        }
        super::super::write(&ds, &path).unwrap();
        let writer = rusqlite::Connection::open(&path).unwrap();
        // The writer has no spatial trigger functions.
        writer.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false).unwrap();
        writer
            .execute_batch(
                "DELETE FROM split WHERE fid % 7 = 3 OR fid BETWEEN 5000 AND 9000;
                 INSERT INTO split SELECT 50000, geom, name, n, v, day, at, ok FROM split WHERE fid = 1;",
            )
            .unwrap();
        if bad {
            let arc = [0.0, 0.0, 5.0, 5.0, 10.0, 0.0_f64].map(f64::to_le_bytes).concat();
            let arc = [&[1, 8, 0, 0, 0, 3, 0, 0, 0][..], &arc].concat();
            let arc = super::super::header_blob(&arc, &rustgis_geom::Extent::new(0.0, 0.0, 10.0, 5.0), 4326);
            writer.execute("UPDATE split SET geom = ?1 WHERE fid % 107 = 0", [arc]).unwrap();
            writer
                .execute_batch(
                    "UPDATE split SET day = 'not a day' WHERE fid % 97 = 0;
                     UPDATE split SET day = '2024-03-01' WHERE fid % 5 = 0 AND fid % 97 != 0;
                     UPDATE split SET at = '2020-01-01T00:00:00.1234567Z' WHERE fid % 89 = 0;
                     UPDATE split SET name = CAST(X'FF41' AS TEXT) WHERE fid % 83 = 0;
                     UPDATE split SET ok = 'maybe' WHERE fid % 79 = 0;
                     UPDATE split SET geom = X'00' WHERE fid % 101 = 0;
                     UPDATE split SET geom = NULL WHERE fid % 103 = 0;",
                )
                .unwrap();
        }
        path
    }

    /// What a whole read gave: its rows, and what it counted and said.
    struct Read {
        features: crate::Features,
        counts: Vec<String>,
        /// The rows taken from workers.
        joined: u64,
    }

    /// The whole read of `path` into columns, within `budget`, split as `split` says.
    fn read(path: &std::path::Path, split: Split, budget: u64) -> crate::Result<Read> {
        read_source(&super::GpkgSource::open(path, None).unwrap(), split, budget)
    }

    /// [`read`] of a source already open.
    fn read_source(source: &super::GpkgSource, split: Split, budget: u64) -> crate::Result<Read> {
        let before = JOINED.with(Cell::get);
        SPLIT.with(|s| s.set(Some(split)));
        let read = crate::source::read_chunks(source, budget, None);
        SPLIT.with(|s| s.set(None));
        let (batch, features) = read?;
        let counts = vec![
            format!("matched {} skipped {}", batch.matched, batch.skipped),
            format!("unread {:?}", batch.unread_dates),
            format!("rounded {:?}", batch.rounded_dates),
            format!("not UTF-8 {:?}", batch.not_utf8),
            format!("notes {:?}", batch.notes),
        ];
        Ok(Read { features, counts, joined: JOINED.with(Cell::get) - before })
    }

    fn threads(threads: usize) -> Split {
        Split { threads, range_rows: crate::columns::PART as u64, stop_at: None }
    }

    fn part_lengths(f: &crate::Features) -> Vec<usize> {
        f.table.parts().iter().map(crate::columns::Part::len).collect()
    }

    /// Split over threads, the whole read gives what it gives on one connection: the same rows in
    /// the same order, with the same ids, values and counts; and so when a worker stops part way
    /// and the rest is read on one connection.
    #[test]
    fn a_split_read_gives_what_one_connection_reads() {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture(dir.path(), true);
        let one = read(&path, threads(1), 1 << 40).unwrap();
        assert_eq!(one.joined, 0);
        assert!(one.features.len() > 16_000, "{}", one.features.len());
        for c in &one.counts[1..4] {
            assert!(c.contains(|ch: char| ch.is_ascii_digit() && ch != '0'), "the fixture counts nothing: {:?}", one.counts);
        }
        let skipped: u64 = one.counts[0].rsplit(' ').next().and_then(|n| n.parse().ok()).unwrap_or(0);
        assert!(skipped > 0);
        assert!(one.counts[4].contains("features had curves"), "{:?}", one.counts);
        for n in [2, 3, 4] {
            let split = read(&path, threads(n), 1 << 40).unwrap();
            assert_eq!(split.joined, one.features.len() as u64 + skipped, "{n} threads: every row from the workers");
            assert!(split.features == one.features, "{n} threads: other features");
            assert_eq!(split.counts, one.counts, "{n} threads");
        }
        // A worker stops at the row with key 12,000; the rows from its range on are read on one
        // connection.
        let split = read(&path, Split { stop_at: Some(12_000), ..threads(3) }, 1 << 40).unwrap();
        assert!(split.joined > 0 && split.joined < one.features.len() as u64, "{} of {}", split.joined, one.features.len());
        assert!(split.features == one.features, "a worker stopped: other features");
        assert_eq!(split.counts, one.counts, "a worker stopped");
    }

    /// A read of some fields alone ([`crate::source::materialize_fields`]) is split as a whole read
    /// is, and gives what it gives on one connection: the same rows, ids and values, the same
    /// counts and notes; and so when a worker stops part way. Asked for every field, too.
    #[test]
    fn a_split_read_of_some_fields_gives_what_one_connection_reads() {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture(dir.path(), true);
        let source = super::GpkgSource::open(&path, None).unwrap();
        let fields = |split: Split, keep: &[usize]| {
            let before = JOINED.with(Cell::get);
            SPLIT.with(|s| s.set(Some(split)));
            let read = crate::source::materialize_fields(&source, keep).unwrap();
            SPLIT.with(|s| s.set(None));
            let (ds, report) = read.unwrap();
            (ds, report, JOINED.with(Cell::get) - before)
        };
        for keep in [&[0usize, 3, 5][..], &[1], &[0, 1, 2, 3, 4, 5]] {
            let (one, report, joined) = fields(threads(1), keep);
            assert_eq!(joined, 0);
            assert!(one.features.len() > 16_000, "{}", one.features.len());
            assert!((0..one.features.len()).all(|r| one.features.geometry(r).is_none()));
            assert!(report.skipped > 0, "{report:?}");
            for n in [2, 3, 4] {
                let (split, split_report, joined) = fields(threads(n), keep);
                assert!(joined > 0, "{keep:?} on {n} threads: no rows from the workers");
                assert!(split == one, "{keep:?} on {n} threads: other rows");
                assert_eq!(split_report, report, "{keep:?} on {n} threads");
            }
            let (split, split_report, joined) = fields(Split { stop_at: Some(12_000), ..threads(3) }, keep);
            assert!(joined > 0 && joined < one.features.len() as u64, "{joined} of {}", one.features.len());
            assert!(split == one, "{keep:?}, a worker stopped: other rows");
            assert_eq!(split_report, report, "{keep:?}, a worker stopped");
        }
    }

    /// Where every row is read, the parts are those one connection builds, row for row.
    #[test]
    fn a_split_read_builds_the_parts_one_connection_builds() {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture(dir.path(), false);
        let one = read(&path, threads(1), 1 << 40).unwrap();
        let split = read(&path, threads(4), 1 << 40).unwrap();
        assert!(split.joined > 0);
        assert_eq!(part_lengths(&split.features), part_lengths(&one.features));
        assert!(split.features.table.is_uniform());
        assert!(split.features == one.features);
    }

    /// A database in WAL mode lets a writer commit between connections' reads, so it is read on
    /// one connection. And while `plan` holds its non-WAL snapshot lock, another connection cannot
    /// switch the database to WAL.
    #[test]
    fn a_wal_database_is_read_on_one_connection() {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture(dir.path(), true);
        let source = super::GpkgSource::open(&path, None).unwrap();
        let planned = source.plan(crate::columns::PART as u64, &|_| Ok(())).unwrap();
        assert!(planned.is_some());
        let writer = rusqlite::Connection::open(&path).unwrap();
        // While the snapshot read lock is held, switching to WAL must be refused.
        let switch = writer.query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0));
        assert!(switch.is_err(), "expected WAL switch to fail under snapshot lock, got {switch:?}");
        drop(planned);

        // Once the snapshot ends, switching to WAL between BEGIN and the first read is detected
        // once the read lock is taken, and subsequent reads stay on one connection.
        let one = read(&path, threads(1), 1 << 40).unwrap();
        let reader = rusqlite::Connection::open(&path).unwrap();
        reader.execute_batch("BEGIN").unwrap();
        let mode: String = writer.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0)).unwrap();
        assert_eq!(mode, "wal");
        let _ = reader.prepare("SELECT 1 FROM sqlite_master LIMIT 1").unwrap().exists([]).unwrap();
        let seen: String = reader.pragma_query_value(None, "journal_mode", |r| r.get(0)).unwrap();
        assert!(seen.eq_ignore_ascii_case("wal"), "journal_mode after read lock should see WAL, got {seen}");
        drop(reader);
        let split = read(&path, threads(4), 1 << 40).unwrap();
        drop(writer);
        assert_eq!(split.joined, 0);
        assert!(split.features == one.features);
        assert_eq!(split.counts, one.counts);
    }

    /// Cancel stops a split read part way, both inside workers and at join, and the read fails as
    /// cancelled.
    #[test]
    fn a_split_read_stops_when_cancelled() {
        use crate::progress::{self, tests::Counted};
        use std::sync::atomic::Ordering::Relaxed;
        let dir = tempfile::tempdir().unwrap();
        let path = fixture(dir.path(), true);

        // Cancel inside a worker's per-row progress check (`Counting::cancelled`).
        let probe = std::sync::Arc::new(Counted { after_checks: Some(2_000), ..Default::default() });
        let _probe = progress::install(Some(probe.clone()));
        let error = read(&path, threads(4), 1 << 40).map(|r| r.joined).unwrap_err();
        assert!(matches!(error, crate::DataError::Cancelled), "{error}");
        let done = probe.done.load(Relaxed);
        assert!(done < 17_000, "{done} rows counted");
        drop(_probe);

        // Cancel once the reader's join count crosses 3,000 rows.
        let probe = Counted::cancelling_after(3_000);
        let _probe = progress::install(Some(probe.clone()));
        let error = read(&path, threads(4), 1 << 40).map(|r| r.joined).unwrap_err();
        assert!(matches!(error, crate::DataError::Cancelled), "{error}");
        let done = probe.done.load(Relaxed);
        assert!(done < 17_000, "{done} rows counted");
    }

    /// A probe that makes a folder where the database's shared-memory index goes as the read
    /// begins to count: the reading thread's connection is open then, and no worker has started.
    struct Swapped(std::path::PathBuf);

    impl crate::progress::Probe for Swapped {
        fn cancelled(&self) -> bool {
            false
        }
        fn begin(&self, _total: u64) {
            std::fs::create_dir(&self.0).unwrap();
        }
        fn advance(&self, _n: u64) {}
    }

    /// The workers open the database under the guard of the run that reads it, not only the one it
    /// was opened under: a file beside it swapped after the reading thread's check stops them, and
    /// the rows are read on the connection that passed.
    #[test]
    fn a_split_reads_workers_open_under_the_runs_guard() {
        use crate::open_guard::{Guard, with_guard};
        let dir = tempfile::tempdir().unwrap();
        let path = fixture(dir.path(), true);
        let one = read(&path, threads(1), 1 << 40).unwrap();
        // Opened with no guard, so the source keeps none for its workers to check.
        let source = super::GpkgSource::open(&path, None).unwrap();
        let guard = Guard::new(Vec::new(), std::slice::from_ref(&path), "run it yourself").inside(dir.path().canonicalize().unwrap());

        let plain = with_guard(Some(guard.clone()), || read_source(&source, threads(4), 1 << 40)).unwrap();
        assert!(plain.joined > 0, "the guard lets workers open an unchanged database");

        let shm = dir.path().join("split.gpkg-shm");
        let _probe = crate::progress::install(Some(std::sync::Arc::new(Swapped(shm.clone()))));
        let swapped = with_guard(Some(guard), || read_source(&source, threads(4), 1 << 40)).unwrap();
        assert!(shm.is_dir());
        assert_eq!(swapped.joined, 0, "rows joined from workers the run's guard refuses");
        assert!(swapped.features == one.features);
        assert_eq!(swapped.counts, one.counts);
    }

    /// The memory budget: a split read takes what one connection takes, and past it refuses as
    /// that read refuses.
    #[test]
    fn a_split_read_keeps_to_the_budget() {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture(dir.path(), true);
        let one = read(&path, threads(1), 1 << 40).unwrap();
        // The least budget one connection reads the table in.
        let (mut low, mut high) = (0u64, 1u64 << 32);
        while high - low > 1 {
            let mid = low + (high - low) / 2;
            if read(&path, threads(1), mid).is_ok() { high = mid } else { low = mid }
        }
        let split = read(&path, threads(4), high + (1 << 20)).unwrap();
        assert!(split.features == one.features);
        assert_eq!(split.counts, one.counts);
        for budget in [high / 2, high * 3 / 4] {
            let refused = read(&path, threads(1), budget).map(|r| r.joined).unwrap_err().to_string();
            let split = read(&path, threads(4), budget).map(|r| r.joined).unwrap_err().to_string();
            assert_eq!(split, refused, "budget {budget}");
        }
    }
}
