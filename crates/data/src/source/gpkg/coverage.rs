//! Whether a GeoPackage table's R-tree covers all of its rows, for a read that must not leave any
//! out ([`super::GpkgSource::read_clip_area`]): the rows are counted on several connections, and
//! what an open layer's read proved is kept until the file changes.
//!
//! All of it goes through SQLite. Opening and closing the file any other way would drop the locks
//! this process's other connections hold on it, as POSIX locks belong to the process.

use crate::progress;
use crate::{DataError, Result};
use rusqlite::Connection;
use std::sync::{Arc, Mutex};

/// The most ids of rows missing from the index that a proof keeps (128 KiB).
const MOST_KEPT: usize = 16_384;

/// Fewest keys between a table's first and last to count on several connections: below it one
/// counts as fast as the others open.
const PARALLEL_KEYS: u64 = 1 << 20;

/// What an open layer's last complete read proved, and a connection that tells whether it still
/// holds. Idle and outside any transaction, so it locks nothing; its `PRAGMA data_version` changes
/// with each commit another connection makes, in this process or another.
pub(super) struct Coverage {
    watch: Connection,
    version: i64,
    /// The rows missing from the index, by the column the read fetches by; `None` before a proof.
    unindexed: Option<Arc<[i64]>>,
}

fn data_version(conn: &Connection) -> Option<i64> {
    conn.query_row("PRAGMA data_version", [], |r| r.get(0)).ok()
}

impl Coverage {
    /// Ready for a read about to begin its snapshot: `kept` from an earlier read, without its
    /// proof if the file changed since, or a new one on `watch`'s connection. `None` when the
    /// file can't be watched.
    pub(super) fn before_snapshot(kept: Option<Coverage>, watch: impl FnOnce() -> Option<Connection>) -> Option<Coverage> {
        let (watch, proved) = match kept {
            Some(k) => (k.watch, k.unindexed.map(|ids| (k.version, ids))),
            None => (watch()?, None),
        };
        let version = data_version(&watch)?;
        let unindexed = proved.filter(|(at, _)| *at == version).map(|(_, ids)| ids);
        Some(Coverage { watch, version, unindexed })
    }

    /// Whether nothing was committed since [`Coverage::before_snapshot`]: a snapshot begun since
    /// then, and any other begun by now, read the same database.
    pub(super) fn unchanged(&self) -> bool {
        data_version(&self.watch) == Some(self.version)
    }

    /// The rows missing from the index, if proved for the snapshot begun since.
    pub(super) fn proved(&self) -> Option<Arc<[i64]>> {
        self.unindexed.clone().filter(|_| self.unchanged())
    }

    /// Keeps what the snapshot proved, if it was of the database as it still is.
    pub(super) fn prove(&mut self, unindexed: &[i64]) {
        self.unindexed = (unindexed.len() <= MOST_KEPT && self.unchanged()).then(|| Arc::from(unindexed));
    }
}

/// The rows of `table` (quoted, as `key` is) in `conn`'s snapshot: on one connection from `another`
/// per thread, each counting a range of the integer key, where the table is large and `unchanged`
/// says they read that snapshot; otherwise on `conn`.
pub(super) fn count_rows(
    conn: &Connection,
    table: &str,
    key: &str,
    budget: usize,
    another: &dyn Fn() -> Result<Connection>,
    unchanged: &dyn Fn() -> bool,
) -> Result<i64> {
    if let Some(rows) = count_together(conn, table, key, (PARALLEL_KEYS, budget), another, unchanged)? {
        return Ok(rows);
    }
    // A simple COUNT(*) visits pages in one SQLite opcode without progress callbacks.
    // SUM(1) lets a cancellable run interrupt the scan.
    let count = if progress::current().is_some() { "coalesce(sum(1), 0)" } else { "count(*)" };
    conn.query_row(&format!("SELECT {count} FROM {table}"), [], |row| row.get(0)).map_err(counting)
}

fn counting(e: rusqlite::Error) -> DataError {
    match e.sqlite_error_code() {
        Some(rusqlite::ErrorCode::OperationInterrupted) => DataError::Cancelled,
        _ => super::err(e),
    }
}

/// The connections to count on and each one's page cache in KiB, at most a quarter of the read's
/// `budget` together: each page is read once, so a small cache does.
fn readers_within(budget: usize, threads: usize) -> (usize, usize) {
    let kib = budget / (4 * 1024);
    let readers = threads.min(kib / 128);
    (readers, kib.checked_div(readers).unwrap_or(0).min(1024))
}

/// [`count_rows`] on several connections, or `None` where one is as fast (fewer than `least` keys
/// from first to last, one thread), `budget` has no room for two, or they can't be shown to read
/// `conn`'s snapshot.
fn count_together(
    conn: &Connection,
    table: &str,
    key: &str,
    (least, budget): (u64, usize),
    another: &dyn Fn() -> Result<Connection>,
    unchanged: &dyn Fn() -> bool,
) -> Result<Option<i64>> {
    let (threads, cache_kib) = readers_within(budget, crate::threads::max());
    if threads < 2 {
        return Ok(None);
    }
    let ends = conn
        .query_row(&format!("SELECT (SELECT min({key}) FROM {table}), (SELECT max({key}) FROM {table})"), [], |r| {
            Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, Option<i64>>(1)?))
        })
        .map_err(counting)?;
    let (Some(first), Some(last)) = ends else { return Ok(Some(0)) };
    let span = last.abs_diff(first);
    if span < least {
        return Ok(None);
    }
    let mut readers = Vec::with_capacity(threads);
    for _ in 0..threads {
        progress::check()?;
        let begun = another().and_then(|mut c| {
            if let Some(probe) = progress::current() {
                c.progress_handler(4096, Some(move || probe.cancelled())).map_err(super::err)?;
            }
            c.execute_batch(&format!("PRAGMA cache_size = -{cache_kib}; BEGIN")).map_err(super::err)?;
            // The snapshot begins at the first read.
            c.query_row("SELECT count(*) FROM (SELECT 1 FROM sqlite_master LIMIT 1)", [], |r| r.get::<_, i64>(0)).map_err(super::err)?;
            Ok(c)
        });
        let Ok(reader) = begun else { return Ok(None) };
        readers.push(Mutex::new(reader));
    }
    if !unchanged() {
        return Ok(None);
    }
    let step = span / threads as u64 + 1;
    let sql = format!("SELECT count(*) FROM {table} WHERE {key} BETWEEN ?1 AND ?2");
    let counts = super::super::parquet::on_threads(threads, threads, &|i| {
        // Past the last key, a range is empty.
        let Some(from) = step.checked_mul(i as u64).and_then(|by| first.checked_add_unsigned(by)) else { return Ok(Some(0)) };
        let to = from.saturating_add_unsigned(step - 1).min(last);
        let Some(Ok(reader)) = readers.get(i).map(Mutex::lock) else { return Ok(None) };
        match reader.query_row(&sql, [from, to], |r| r.get::<_, i64>(0)).map_err(counting) {
            Ok(rows) => Ok(Some(rows)),
            Err(DataError::Cancelled) => Err(DataError::Cancelled),
            Err(_) => Ok(None),
        }
    })?;
    Ok(counts.into_iter().sum())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_counting_connections_keep_within_a_quarter_of_the_read_budget() {
        assert_eq!(readers_within(1 << 30, 8), (8, 1024));
        assert_eq!(readers_within(1 << 20, 16), (2, 128));
        assert_eq!(readers_within(0, 8), (0, 0));
    }

    /// Counted on several connections, a table gives the rows one connection counts, with gaps
    /// and keys at both ends of the range; after a commit the others can't be known to read the
    /// same snapshot, so it isn't counted on them.
    #[test]
    fn rows_counted_on_several_connections_are_those_of_the_snapshot() {
        if crate::threads::max() < 2 {
            eprintln!("skipped: one thread counts on one connection");
            return;
        }
        for journal in ["DELETE", "WAL"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("count.db");
            let w = Connection::open(&path).unwrap();
            w.pragma_update(None, "journal_mode", journal).unwrap();
            w.execute_batch(
                "CREATE TABLE t (id INTEGER PRIMARY KEY, pad TEXT);
                 WITH RECURSIVE n(i) AS (SELECT -500 UNION ALL SELECT i + 1 FROM n WHERE i < 4499)
                 INSERT INTO t SELECT i, printf('%0200d', i) FROM n;
                 DELETE FROM t WHERE id BETWEEN 10 AND 700 OR id % 7 = 3;",
            )
            .unwrap();
            let rows: i64 = w.query_row("SELECT count(*) FROM t", [], |r| r.get(0)).unwrap();
            let another = || super::super::open_db(&path);
            let coverage = Coverage::before_snapshot(None, || another().ok()).unwrap();
            let conn = another().unwrap();
            conn.execute_batch("BEGIN").unwrap();
            assert_eq!(conn.query_row("SELECT count(*) FROM t", [], |r| r.get::<_, i64>(0)).unwrap(), rows);
            let together = |least| count_together(&conn, "t", "id", (least, 64 << 20), &another, &|| coverage.unchanged()).unwrap();
            assert_eq!(together(1), Some(rows), "{journal}");
            assert_eq!(together(PARALLEL_KEYS), None, "{journal}: too few keys");
            let little = count_together(&conn, "t", "id", (1, 512 << 10), &another, &|| coverage.unchanged()).unwrap();
            assert_eq!(little, None, "{journal}: no room in the read budget for two connections");
            // The whole range of keys, which no step overflows.
            conn.execute_batch("COMMIT").unwrap();
            w.execute_batch("INSERT INTO t (id) VALUES (-9223372036854775808), (9223372036854775807)").unwrap();
            assert!(!coverage.unchanged(), "{journal}: a commit shows");
            assert_eq!(together(1), None, "{journal}: another snapshot");
            let coverage = Coverage::before_snapshot(Some(coverage), || None).unwrap();
            assert_eq!(
                count_together(&conn, "t", "id", (1, 64 << 20), &another, &|| coverage.unchanged()).unwrap(),
                Some(rows + 2),
                "{journal}"
            );
        }
    }
}
