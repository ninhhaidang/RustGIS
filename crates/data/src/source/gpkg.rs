//! GeoPackage: an SQLite database of feature tables, read with SQLite (desktop only).
//!
//! Extent queries use the table's R-tree spatial index (`rtree_<table>_<column>`) when it has one,
//! and otherwise scan, testing the envelope in each geometry's header before decoding it.

use super::gpkg_blob::{field_type, is_empty_blob, is_whole_empty_blob, split_blob};
use super::{Batch, FeatureSource, GeometryLost, Lost, Reproject, Request, Sampler, SourceInfo, clamp_limit, stride};
use crate::file_crs::FileCrs;
use crate::raster::Crs;
use crate::{DataError, Feature, Field, FieldType, GeometryType, Result, Value, wkb};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params_from_iter};
use rustgis_geom::Extent;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

mod add;
mod coverage;
pub mod edit;
mod parallel;

use parallel::Scope;

pub use crate::io::{GpkgMode, GpkgTable, GpkgWritten};

/// Rows fetched by id per query.
const CHUNK: usize = 500;

const RTREE_OVERLAPS: &str = "maxx >= ?1 AND minx <= ?2 AND maxy >= ?3 AND miny <= ?4";

/// What a view read through the R-tree fetches a table's rows by, so they come in the order a
/// scan of the table gives them.
#[derive(Clone, Copy)]
enum RowOrder {
    /// The key, which is the rowid (a GeoPackage's `INTEGER PRIMARY KEY`).
    Key,
    /// The rowid, by this name, where the key is apart from it (declared `INT`, say).
    Rowid(&'static str),
    /// Neither: no rowid, or columns have taken all its names. A view is read by a scan.
    Scan,
}

/// A feature table in a GeoPackage, or an attribute table or view ([`super::GPKG_TABLE_FORMAT`]).
pub struct GpkgSource {
    info: SourceInfo,
    /// `None` only while the source is dropped.
    conn: Mutex<Option<Connection>>,
    table: String,
    /// `None` for an attribute table.
    geom: Option<String>,
    pk: Option<String>,
    row_order: RowOrder,
    rtree: Option<String>,
    /// Native bounds for an index on a single integer key, with a usable table order.
    complete_bounds: Option<Extent>,
    reproject: Reproject,
    /// A copy written for a file opened from memory, removed when the last source sharing it is
    /// dropped.
    temp: Option<std::sync::Arc<tempfile::NamedTempFile>>,
    /// The database file and its identity when opened ([`file_identity`]), for a traversal on a
    /// connection of its own to check it reads the same file.
    file: Option<(PathBuf, Option<(u64, u64)>)>,
    /// Whether `info.count` is the count GDAL keeps ([`kept_count`]) rather than the rows counted:
    /// it may be past them (an `INSERT OR REPLACE` leaves it high, a file may say any number), so
    /// a read doesn't start its sample's step from it.
    count_kept: bool,
    /// The guard it was opened under, checked again as a traversal opens the file
    /// ([`crate::open_guard::Kept`]).
    guard: crate::open_guard::Kept,
    /// What the last complete read proved of the index, kept until the file changes.
    coverage: Mutex<Option<coverage::Coverage>>,
}

impl Drop for GpkgSource {
    fn drop(&mut self) {
        // Closed first: Windows can't remove a file SQLite still holds open.
        if let Ok(c) = self.conn.get_mut() {
            drop(c.take());
        }
        if let Ok(c) = self.coverage.get_mut() {
            drop(c.take());
        }
    }
}

/// The feature tables of a GeoPackage.
pub fn layers(path: &Path) -> Result<Vec<String>> {
    let conn = open_db(path)?;
    feature_tables(&conn)
}

/// The attribute tables and views of a GeoPackage, which are standalone tables (#6072).
pub fn attribute_tables(path: &Path) -> Result<Vec<String>> {
    attribute_table_names(&open_db(path)?)
}

/// By name, with the entries the database holds nothing for last, so they take no table's room when
/// a file lists more than are added at once.
fn attribute_table_names(conn: &Connection) -> Result<Vec<String>> {
    if !has_table(conn, "gpkg_contents")? {
        return Ok(Vec::new());
    }
    // One registered with a geometry column is a feature table, whatever its type says.
    let without_geometry = if has_geometry_columns(conn)? {
        " AND lower(table_name) NOT IN (SELECT lower(table_name) FROM gpkg_geometry_columns WHERE table_name IS NOT NULL)"
    } else {
        ""
    };
    let sql = format!(
        "SELECT table_name FROM gpkg_contents WHERE typeof(table_name) = 'text' AND lower(data_type) = 'attributes'{without_geometry}
         ORDER BY lower(table_name) NOT IN (SELECT lower(name) FROM sqlite_master WHERE type IN ('table', 'view')), table_name"
    );
    let mut st = conn.prepare(&sql).map_err(not_gpkg)?;
    // A name that isn't UTF-8 is listed with U+FFFD, as the in-memory reader lists it: no table has
    // that name, so it is said when it can't be opened, and the file's other tables are still read.
    let name = |r: &rusqlite::Row<'_>| Ok(String::from_utf8_lossy(r.get_ref(0)?.as_bytes()?).into_owned());
    let rows = st.query_map([], name).map_err(err)?;
    rows.collect::<std::result::Result<Vec<String>, _>>().map_err(err)
}

/// Unsupported contents omitted when the GeoPackage is added whole, by type.
pub fn unsupported_table_counts(path: &Path) -> Result<Vec<(String, u64)>> {
    unsupported_counts(&open_db(path)?)
}

/// Counts on the same connection used to open an uploaded feature table.
fn unsupported_counts(conn: &Connection) -> Result<Vec<(String, u64)>> {
    let invalid: i64 = conn
        .query_row("SELECT count(*) FROM gpkg_contents WHERE typeof(table_name) <> 'text' OR typeof(data_type) <> 'text'", [], |row| {
            row.get(0)
        })
        .map_err(not_gpkg)?;
    if invalid > 0 {
        return Err(DataError::Format(format!(
            "GeoPackage: {invalid} invalid gpkg_contents entry/entries: table_name and data_type must be text"
        )));
    }
    let where_clause = if has_geometry_columns(conn)? {
        "WHERE lower(data_type) NOT IN ('attributes','tiles','2d-gridded-coverage') AND lower(table_name) NOT IN (SELECT lower(table_name) FROM gpkg_geometry_columns WHERE table_name IS NOT NULL)"
    } else {
        "WHERE lower(data_type) NOT IN ('attributes','tiles','2d-gridded-coverage')"
    };
    let query = format!(
        "SELECT CASE WHEN data_type COLLATE NOCASE = 'features' THEN 'features' ELSE 'other' END AS kind, count(*) FROM gpkg_contents {where_clause} GROUP BY 1 ORDER BY 1"
    );
    let mut st = conn.prepare(&query).map_err(not_gpkg)?;
    st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .map_err(err)?
        .map(|r| {
            let (kind, count) = r.map_err(err)?;
            Ok((kind, u64::try_from(count).map_err(|_| DataError::Format("GeoPackage: invalid table count".into()))?))
        })
        .collect()
}

/// Count a desktop upload with SQLite, matching the reader used to open its feature table.
pub fn unsupported_table_counts_bytes(bytes: &[u8]) -> Result<Vec<(String, u64)>> {
    GpkgUpload::new(bytes)?.unsupported_table_counts()
}

/// One private desktop copy and connection, shared by upload inspection and opening.
/// The connection closes before the temporary file is removed, including on Windows.
pub struct GpkgUpload {
    conn: Connection,
    copy: std::sync::Arc<tempfile::NamedTempFile>,
}

impl GpkgUpload {
    /// Writes the upload once; inspection and the eventual source use this same database. Cancel is
    /// looked at between the pieces written.
    pub fn new(bytes: &[u8]) -> Result<Self> {
        use std::io::Write;
        let mut copy = tempfile::Builder::new().prefix("rustgis-").suffix(".gpkg").tempfile()?;
        for piece in bytes.chunks(8 << 20) {
            crate::progress::check()?;
            copy.write_all(piece)?;
        }
        copy.flush()?;
        let conn = crate::provenance::without(|| open_db(copy.path()))?;
        Ok(Self { conn, copy: std::sync::Arc::new(copy) })
    }

    pub fn unsupported_table_counts(&self) -> Result<Vec<(String, u64)>> {
        unsupported_counts(&self.conn)
    }

    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }

    pub fn feature_tables(&self) -> Result<Vec<String>> {
        feature_tables(&self.conn)
    }

    /// As [`attribute_tables`].
    pub fn attribute_tables(&self) -> Result<Vec<String>> {
        attribute_table_names(&self.conn)
    }

    /// The table or view `name`, read whole from the private copy, or refused with `refusal` when
    /// its rows exceed `budget` bytes.
    pub fn read_table_up_to(&self, name: &str, budget: u64, refusal: &str) -> Result<(crate::Dataset, crate::ReadReport)> {
        crate::provenance::without(|| {
            let source = GpkgSource::open(self.copy.path(), Some(name))?;
            let (dataset, mut report) = super::materialize_up_to(&source, budget, refusal)?;
            super::say_skipped(&source, &mut report);
            Ok((dataset, report))
        })
    }

    /// The table or view `name`, read whole from the private copy within the whole-read budget.
    pub fn read_table(&self, name: &str) -> Result<(crate::Dataset, crate::ReadReport)> {
        let source = self.open_beside(Some(name))?;
        let (dataset, mut report) = super::materialize(&source)?;
        super::say_skipped(&source, &mut report);
        Ok((dataset, report))
    }

    /// [`GpkgUpload::open`] on a connection of its own, with the other tables still to be read.
    pub fn open_beside(&self, layer: Option<&str>) -> Result<GpkgSource> {
        crate::provenance::without(|| {
            let mut source = GpkgSource::open(self.copy.path(), layer)?;
            source.temp = Some(self.copy.clone());
            Ok(source)
        })
    }

    pub fn raster_tables(&self) -> Result<Vec<crate::raster::gpkg::RasterTableInfo>> {
        crate::raster::gpkg::list_tables_conn(&self.conn)
    }

    pub fn read_raster(&self, table: &str) -> Result<crate::raster::Raster> {
        crate::raster::gpkg::read_conn(&self.conn, Some(table))
    }

    /// Transfers the connection and its private copy to the selected feature source.
    pub fn open(self, layer: Option<&str>) -> Result<GpkgSource> {
        let Self { conn, copy } = self;
        let path = copy.path().to_path_buf();
        let mut source = GpkgSource::open_conn(conn, &path, layer, file_identity(&path))?;
        source.temp = Some(copy);
        Ok(source)
    }
}

const PAGE_CACHE_KIB: usize = 65_536;

/// How a rollback journal that names a super-journal ends: the name, its length, its checksum,
/// then these 8 bytes (SQLite's `aJournalMagic`, as its `readSuperJournal` reads them).
const JOURNAL_MAGIC: [u8; 8] = [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];

/// Refuses to write the GeoPackage at `path` while the journal beside it names a super-journal
/// (#4230). Opened to write, SQLite rolls such a journal back: it reads the super-journal it names,
/// wherever that is, and may delete it. RustGIS never writes a transaction over several databases,
/// so a journal it left behind never names one; any other journal is left for SQLite to roll back.
/// SQLite may name the journal after the file a link leads to (on Unix it does), so the journal
/// beside that file is read too, on every system.
fn refuse_super_journal(path: &Path) -> Result<()> {
    for db in std::iter::once(path.to_path_buf()).chain(std::fs::canonicalize(path).ok()) {
        let mut journal = db.into_os_string();
        journal.push("-journal");
        if names_super_journal(&journal) {
            let name = Path::new(&journal).file_name().unwrap_or_default().to_string_lossy().into_owned();
            return Err(DataError::Format(format!(
                "{name} names a super-journal, which RustGIS never writes, so nothing was written: rolling it back, SQLite would read the file it names, and could delete it. If no program that writes several databases at once left it there, move the journal away and write again; if one did, let it recover the GeoPackage first"
            )));
        }
    }
    Ok(())
}

/// Whether the file `journal` ends as SQLite's `readSuperJournal` reads a super-journal's name:
/// the name, its length (more than none, and no more than the bytes before it), its checksum (the
/// sum of its bytes, as SQLite's `char` sums them, signed or not) and [`JOURNAL_MAGIC`]. A journal
/// SQLite would read no name from is left for it to roll back, as is one whose name is empty as
/// SQLite reads it (its first byte 0). Only a file is rolled back: anything else (a pipe, which
/// would hold an open) is no journal, nor is one that can't be read to its end. It is opened
/// without waiting, then looked at, so a pipe put there after all can't hold the write.
fn names_super_journal(journal: &std::ffi::OsStr) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    let Ok(mut f) = options.open(journal) else { return false };
    let Ok(meta) = f.metadata() else { return false };
    if !meta.is_file() || meta.len() < 16 {
        return false;
    }
    let mut tail = [0u8; 16];
    if f.seek(SeekFrom::End(-16)).and_then(|_| f.read_exact(&mut tail)).is_err() {
        return false;
    }
    let [l0, l1, l2, l3, c0, c1, c2, c3, magic @ ..] = tail;
    let (len, sum) = (u32::from_be_bytes([l0, l1, l2, l3]), u32::from_be_bytes([c0, c1, c2, c3]));
    // SQLite drops a name longer than its path buffer (512 bytes on Unix), so a name of 513 to
    // 65,536 bytes is refused on the safe side; a longer one is read as no name, as SQLite reads it.
    if magic != JOURNAL_MAGIC || len == 0 || len > 65_536 || u64::from(len) > meta.len() - 16 {
        return false;
    }
    let mut name = vec![0u8; len as usize];
    if f.seek(SeekFrom::End(-16 - i64::from(len))).and_then(|_| f.read_exact(&mut name)).is_err() || name.first() == Some(&0) {
        return false;
    }
    let unsigned = name.iter().fold(0u32, |s, &b| s.wrapping_add(u32::from(b)));
    let signed = name.iter().fold(0u32, |s, &b| s.wrapping_add(i32::from(i8::from_ne_bytes([b])).cast_unsigned()));
    sum == unsigned || sum == signed
}

pub(crate) fn open_db(path: &Path) -> Result<Connection> {
    crate::open_guard::check_sqlite(path)?;
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(|e| {
        // SQLite says only that it couldn't open the file: one that isn't there is said as such.
        match std::fs::metadata(path) {
            Err(missing) if missing.kind() == std::io::ErrorKind::NotFound => DataError::Io(missing),
            _ => err(e),
        }
    })?;
    crate::provenance::sqlite(path);
    // A cap on SQLite's page cache, so a huge database can't take all the memory; and the file is
    // hostile: nothing it defines (views, triggers, generated columns) may call functions, and
    // nothing writes.
    let _ = conn.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false);
    let _ = conn.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true);
    let _ = conn.execute_batch(&format!("PRAGMA cache_size = -{PAGE_CACHE_KIB}; PRAGMA query_only = ON;"));
    Ok(conn)
}

/// Attribute-only and tile-only packages need not declare any geometry columns.
pub(crate) fn has_geometry_columns(conn: &Connection) -> Result<bool> {
    has_table(conn, "gpkg_geometry_columns")
}

pub(crate) fn has_table(conn: &Connection, name: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = ?1 COLLATE NOCASE AND type IN ('table','view'))",
        [name],
        |row| row.get(0),
    )
    .map_err(err)
}

/// The feature count GDAL keeps for `table` in `gpkg_ogr_contents`, used as the table's count
/// when the file also has the two triggers that keep it up to date
/// (`trigger_insert_feature_count_<table>` and `trigger_delete_feature_count_<table>`, which add or
/// take one per insert and delete); GDAL answers a table's count with it too, and it is as right
/// as GDAL's: a row an `INSERT OR REPLACE` puts out fires no delete trigger (SQLite's
/// `recursive_triggers` is off by default), so such writes leave it high. A read doesn't start
/// its sample's step from it (`GpkgSource::count_kept`), so a preview still gets the rows there
/// are. GDAL may drop the triggers while it writes and create them again when it saves the file,
/// so a file without them may hold an out-of-date count. `None` then, and when there is no such
/// table or row (a file GDAL didn't write), or when the count isn't a whole number from zero up
/// (NULL, text, a negative): the table is counted instead.
fn kept_count(conn: &Connection, table: &str) -> Option<i64> {
    conn.query_row(
        // The table's row (its own name first, then one differing in case), then whether its count holds.
        "SELECT feature_count FROM (SELECT feature_count FROM gpkg_ogr_contents WHERE lower(table_name) = lower(?1)
                                    ORDER BY table_name = ?1 DESC LIMIT 1)
         WHERE typeof(feature_count) = 'integer' AND feature_count >= 0
           AND (SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND lower(tbl_name) = lower(?1) AND lower(name) IN
                (lower('trigger_insert_feature_count_' || ?1), lower('trigger_delete_feature_count_' || ?1))) = 2",
        [table],
        |r| r.get(0),
    )
    .ok()
}

fn feature_tables(conn: &Connection) -> Result<Vec<String>> {
    if !has_geometry_columns(conn)? {
        if !has_table(conn, "gpkg_contents")? {
            return Err(DataError::Format("not a GeoPackage: no gpkg_contents table".into()));
        }
        return Ok(Vec::new());
    }
    let mut st = conn.prepare("SELECT table_name FROM gpkg_geometry_columns ORDER BY table_name").map_err(not_gpkg)?;
    let rows = st.query_map([], |r| r.get::<_, String>(0)).map_err(err)?;
    Ok(rows.filter_map(std::result::Result::ok).collect())
}

impl GpkgSource {
    /// The total a scan of the table counts its progress against: none (unknown) for a kept count
    /// (`count_kept`), which may be past the rows.
    fn progress_total(&self) -> usize {
        self.info.count.filter(|_| !self.count_kept).and_then(|n| usize::try_from(n).ok()).unwrap_or(0)
    }

    pub fn open(path: &Path, layer: Option<&str>) -> Result<Self> {
        // The identity is taken before the database is opened: a file put in its place after
        // this leaves it describing the file opened, which a traversal then refuses to swap.
        // Made absolute first, so the file opened and the path kept for a traversal are one even
        // if the working directory changes in between.
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let id = file_identity(&path);
        Self::open_conn(open_db(&path)?, &path, layer, id)
    }

    /// Opens a GeoPackage held in memory, through a temporary copy (SQLite reads files). The copy
    /// is a new file with a name no one can guess, so another user can't plant one in its place.
    pub fn open_bytes(bytes: &[u8], layer: Option<&str>) -> Result<Self> {
        GpkgUpload::new(bytes)?.open(layer)
    }

    /// Opens a feature table (`layer`, else the first), or the attribute table `layer` names, on an open database from its metadata,
    /// noting what reading changes: an unknown coordinate system, other tables. `id` identifies the
    /// file for later traversals. On-disk sources capture it before opening; an upload identifies
    /// its private copy.
    /// `path` is the file as the caller named it, made absolute. SQLite's own name for it resolves symbolic links
    /// (macOS's temporary folder `/var` is `/private/var`), so it isn't the path to record.
    fn open_conn(mut conn: Connection, path: &Path, layer: Option<&str>, id: Option<(u64, u64)>) -> Result<Self> {
        let tables = feature_tables(&conn)?;
        if let Some(name) = layer.filter(|l| !tables.iter().any(|t| t.eq_ignore_ascii_case(l)))
            && let Some(table) = attribute_table_names(&conn)?.into_iter().find(|t| t.eq_ignore_ascii_case(name))
        {
            return Self::open_attribute_table(conn, path, table, id);
        }
        let mut notes = crate::loss::Notes::new();
        let (table, view_key) = match layer {
            Some(l) => {
                let table = tables
                    .iter()
                    .find(|t| t.eq_ignore_ascii_case(l))
                    .cloned()
                    .ok_or_else(|| DataError::Format(format!("no feature table '{l}' (tables: {})", tables.join(", "))))?;
                let key = feature_view_key(&mut conn, &table)?;
                (table, key)
            }
            None => {
                // The first that can be read: a view without a usable key doesn't stop the others.
                let (mut found, mut first_error, mut skipped) = (None, None, Vec::new());
                for t in &tables {
                    match feature_view_key(&mut conn, t) {
                        Ok(key) => {
                            found = Some((t.clone(), key));
                            break;
                        }
                        Err(e @ DataError::Cancelled) => return Err(e),
                        Err(e) => {
                            skipped.push(format!("'{t}' ({e})"));
                            first_error.get_or_insert(e);
                        }
                    }
                }
                let Some(found) = found else {
                    return Err(first_error.unwrap_or_else(|| DataError::Format("the GeoPackage has no feature tables".into())));
                };
                if !skipped.is_empty() {
                    notes.push(crate::loss::Note::loss(
                        crate::loss::LossCode::DroppedFeature,
                        format!("{} feature view(s) not read: {}", skipped.len(), skipped.join("; ")),
                    ));
                }
                found
            }
        };
        if layer.is_none() && tables.len() > 1 {
            let which = if tables.first() == Some(&table) { "the first".to_string() } else { format!("'{table}', one") };
            notes.push(format!("{which} of {} feature tables ({})", tables.len(), tables.join(", ")));
        }
        let (geom, geom_type, srs_id): (String, String, i64) = conn
            .query_row("SELECT column_name, geometry_type_name, srs_id FROM gpkg_geometry_columns WHERE table_name = ?1", [&table], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(err)?;
        // Its row, read cell by cell as the browser reader reads it: a code stored as a whole REAL
        // (9377.0) is that code, and a column a writer left out (the definition) or a value of
        // another type is that cell missing, never the whole row.
        let row = read_srs_row(&conn, srs_id);
        let reproject = super::gpkg_reproject(srs_id, row, &mut notes)?;

        let Columns { pk, key_columns, fields, left_out, generated } = read_columns(&conn, &table, Some(&geom), view_key.as_deref())?;
        // A view keyed by its first column is read by a scan: nothing indexes that column; a view
        // with a `rowid` column reads it by that name.
        let row_order = if view_key.is_some() {
            RowOrder::Scan
        } else if is_view(&conn, &table)? {
            RowOrder::Key
        } else {
            row_order(&conn, &table, pk.is_some()).map_err(err)?
        };
        // Looked up without regard to case, as SQLite names are; the real name is kept.
        let rtree_name = format!("rtree_{table}_{geom}");
        let rtree: Option<String> = conn
            .query_row("SELECT name FROM sqlite_master WHERE lower(name) = lower(?1) AND type = 'table'", [&rtree_name], |r| r.get(0))
            .ok()
            .filter(|_| pk.is_some() && view_key.is_none());
        let declared: Option<Extent> = conn
            .query_row("SELECT min_x, min_y, max_x, max_y FROM gpkg_contents WHERE table_name = ?1", [&table], |r| {
                Ok((r.get::<_, Option<f64>>(0)?, r.get::<_, Option<f64>>(1)?, r.get::<_, Option<f64>>(2)?, r.get::<_, Option<f64>>(3)?))
            })
            .ok()
            .and_then(|e| match e {
                (Some(a), Some(b), Some(c), Some(d)) => Some(Extent::new(a, b, c, d)),
                _ => None,
            });
        let native = declared.filter(|e| !e.is_empty()).or_else(|| {
            let rt = rtree.as_ref()?;
            conn.query_row(&format!("SELECT min(minx), min(miny), max(maxx), max(maxy) FROM {}", quote(rt)), [], |r| {
                Ok(Extent::new(r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .ok()
        });
        let complete_bounds = native.filter(|e| {
            [e.min_x, e.min_y, e.max_x, e.max_y].into_iter().all(f64::is_finite)
                && !e.is_empty()
                && key_columns == 1
                && !matches!(row_order, RowOrder::Scan)
                && rtree.as_ref().is_some_and(|rt| has_rtree_keys(&conn, rt))
        });
        let extent = native.map(|e| reproject.extent_to_lonlat(&e)).unwrap_or(Extent::EMPTY);
        // Rows: the count GDAL keeps ([`kept_count`]), so a large table isn't scanned to count it
        // (#2849), else counted.
        let kept = kept_count(&conn, &table);
        let count = kept
            .or_else(|| conn.query_row(&format!("SELECT COUNT(*) FROM {}", quote(&table)), [], |r| r.get::<_, i64>(0)).ok())
            .and_then(|n| u64::try_from(n).ok());
        let geometry_type = match geom_type.to_ascii_uppercase().as_str() {
            "POINT" | "MULTIPOINT" => GeometryType::Point,
            "LINESTRING" | "MULTILINESTRING" | "CIRCULARSTRING" | "COMPOUNDCURVE" | "CURVE" | "MULTICURVE" => GeometryType::Polyline,
            "POLYGON" | "MULTIPOLYGON" | "CURVEPOLYGON" | "SURFACE" | "MULTISURFACE" => GeometryType::Polygon,
            _ => GeometryType::None,
        };
        let mut info = SourceInfo {
            name: table.clone(),
            format: "GeoPackage",
            geometry_type,
            fields,
            extent,
            count,
            // A system the definition gives, by its PROJ definition, so the layer keeps it
            // (`SourceInfo::coordinate_system`), as a Shapefile's .prj does (#1476).
            crs: reproject.info_crs(),
            indexed: rtree.is_some() && !matches!(row_order, RowOrder::Scan),
            notes,
            zm_dropped: false,
            crs_block: reproject.vertical(),
        };
        info.note_columns(&left_out, super::NO_FIELD_FOR);
        info.note_columns(&generated, super::GENERATED_LEFT_OUT);
        let file = Some((path.to_path_buf(), id));
        let mut src = GpkgSource {
            info,
            conn: Mutex::new(Some(conn)),
            table,
            geom: Some(geom),
            pk,
            row_order,
            rtree,
            complete_bounds,
            reproject,
            temp: None,
            file,
            count_kept: kept.is_some(),
            guard: crate::open_guard::Kept::now(),
            coverage: Mutex::new(None),
        };
        if src.info.geometry_type == GeometryType::None {
            src.info.geometry_type = src.peek_kind();
            // Cancel stops the conversion of a curve, which then gives no type.
            crate::progress::check()?;
        }
        Ok(src)
    }

    /// Opens the attribute table or view `table`: its rows have no geometry. Its key, which others
    /// join to, stays a field.
    fn open_attribute_table(mut conn: Connection, path: &Path, table: String, id: Option<(u64, u64)>) -> Result<Self> {
        if !has_table(&conn, &table)? {
            return Err(DataError::Format(format!("GeoPackage: table '{table}' is listed in gpkg_contents but isn't in the database")));
        }
        // A view without a key has its rows numbered as they are read. It is copied into the
        // project whole, so an order that changes from one read to the next moves no row's number
        // there.
        let view_key = attribute_view_key(&mut conn, &table)?;
        let view = !matches!(view_key, ViewKey::Table);
        let first = if let ViewKey::First(key) = &view_key { Some(key.as_str()) } else { None };
        let Columns { pk, fields, left_out, generated, .. } = read_columns(&conn, &table, None, first)?;
        let row_order = match view_key {
            ViewKey::First(_) | ViewKey::Missing(_) => RowOrder::Scan,
            ViewKey::Rowid => RowOrder::Key,
            ViewKey::Table => row_order(&conn, &table, pk.is_some()).map_err(err)?,
        };
        let kept = kept_count(&conn, &table);
        // A view isn't counted: that would compute all its rows once more.
        let count = kept
            .or_else(|| {
                let sql = format!("SELECT COUNT(*) FROM {}", quote(&table));
                (!view).then(|| conn.query_row(&sql, [], |r| r.get::<_, i64>(0)).ok()).flatten()
            })
            .and_then(|n| u64::try_from(n).ok());
        let mut notes = crate::loss::Notes::new();
        let reproject = Reproject::from_crs(Crs::LonLat, &mut notes);
        let mut info = SourceInfo {
            name: table.clone(),
            format: super::GPKG_TABLE_FORMAT,
            geometry_type: GeometryType::None,
            fields,
            extent: Extent::EMPTY,
            count,
            crs: reproject.info_crs(),
            indexed: false,
            notes,
            zm_dropped: false,
            crs_block: None,
        };
        info.note_columns(
            &left_out,
            ["of a type RustGIS has no field for was left out", "of types RustGIS has no field for were left out"],
        );
        info.note_columns(&generated, super::GENERATED_LEFT_OUT);
        Ok(GpkgSource {
            info,
            conn: Mutex::new(Some(conn)),
            table,
            geom: None,
            pk,
            row_order,
            rtree: None,
            complete_bounds: None,
            reproject,
            temp: None,
            file: Some((path.to_path_buf(), id)),
            count_kept: kept.is_some(),
            guard: crate::open_guard::Kept::now(),
            coverage: Mutex::new(None),
        })
    }

    /// The geometry type of a table declared as plain `GEOMETRY`, from its first few rows (a
    /// query that stops there, rather than a read of the table).
    fn peek_kind(&self) -> GeometryType {
        let Ok(guard) = self.conn.lock() else { return GeometryType::None };
        let Some(conn) = guard.as_ref() else { return GeometryType::None };
        let sql = format!("SELECT {g} FROM {t} WHERE {g} IS NOT NULL LIMIT 16", g = self.geometry_sql(), t = quote(&self.table));
        let Ok(mut st) = conn.prepare(&sql) else { return GeometryType::None };
        let Ok(mut rows) = st.query([]) else { return GeometryType::None };
        while let Ok(Some(r)) = rows.next() {
            if let Ok(ValueRef::Blob(b)) = r.get_ref(0)
                && let Some((_, body)) = split_blob(b)
                && let Ok(Some(plain)) = wkb::straight(body)
                && let Some(g) = wkb::decode(&plain.bytes)
            {
                return g.kind();
            }
        }
        GeometryType::None
    }

    fn traversal_connection(&self) -> Result<Connection> {
        let Some((path, id)) = &self.file else { return Err(DataError::Format("GeoPackage: no file to read".into())) };
        self.guard.check_sqlite(path)?;
        let same_file = || {
            // A missing file is an error of its own, not a replacement.
            std::fs::metadata(path)?;
            if id.is_some() && file_identity(path) != *id {
                return Err(DataError::Format(format!("{}: the file was replaced since it was added; add it again", path.display())));
            }
            Ok(())
        };
        same_file()?;
        // An upload's SQLite copy is generated; its bytes were supplied by the caller.
        let conn = if self.temp.is_some() { crate::provenance::without(|| open_db(path)) } else { open_db(path) }?;
        same_file()?;
        Ok(conn)
    }

    /// Reads indexed matches and rows missing from the index, in the same order as a whole
    /// read. The ids and fetches share a snapshot, on a connection separate from map reads.
    ///
    /// With `pieces`, the features kept are handed to its visitor before the next row is read
    /// once they hold its bytes, and at the end, and none are returned: the budget then bounds the
    /// ids and what one piece holds, not the whole area ([`FeatureSource::visit_complete_extent`]).
    /// The read snapshot stays open while pieces are visited so the coverage proof, picked ids and
    /// fetched rows stay consistent against concurrent edits: in rollback journal mode writers wait
    /// or see busy until traversal ends, and in WAL mode checkpointing pauses past this read mark
    /// (allowing WAL growth from concurrent writes) until the traversal exits, errors or cancels.
    fn read_clip_area(
        &self,
        req: &Request,
        budget: usize,
        mut pieces: Option<(usize, &mut dyn FnMut(Vec<Feature>) -> Result<()>)>,
    ) -> Result<Batch> {
        use crate::progress;
        use rusqlite::limits::Limit;

        let unsupported = || DataError::Unsupported("a complete read by extent from this GeoPackage".into());
        let rt = self.rtree.as_deref().filter(|_| self.complete_bounds.is_some()).ok_or_else(unsupported)?;
        let pk = quote(self.pk.as_deref().ok_or_else(unsupported)?);
        let by = match self.row_order {
            RowOrder::Key => pk.as_str(),
            RowOrder::Rowid(rowid) => rowid,
            RowOrder::Scan => return Err(unsupported()),
        };
        let limit = clamp_limit(req.limit);
        let e = self.reproject.request_box(req).filter(|_| req.extent.is_some() && limit != 0).ok_or_else(|| {
            DataError::Format("GeoPackage: a complete extent read needs source bounds and a positive feature limit".into())
        })?;
        let area_too_large = || DataError::Format(format!("GeoPackage: {}; use a smaller {}", super::AREA_OVER_BUDGET, super::CLIP_AREA));
        let too_many = |limit| {
            DataError::Format(format!(
                "GeoPackage: the requested area exceeds the {limit} {}; use a smaller {}",
                super::FEATURE_READ_LIMIT,
                super::CLIP_AREA
            ))
        };
        progress::check()?;
        progress::begin(0);
        let mut conn = self.traversal_connection()?;
        if let Some(probe) = progress::current() {
            // Counts and the query for missing keys can step over many rows inside SQLite.
            conn.progress_handler(4096, Some(move || probe.cancelled())).map_err(err)?;
        }
        let sql_error = |e: rusqlite::Error| match e.sqlite_error_code() {
            Some(rusqlite::ErrorCode::OperationInterrupted) => DataError::Cancelled,
            Some(rusqlite::ErrorCode::TooBig) => area_too_large(),
            _ => err(e),
        };
        let cache_kib = (budget / (8 * 1024)).clamp(1, PAGE_CACHE_KIB);
        conn.pragma_update(None, "cache_size", -(cache_kib as i64)).map_err(sql_error)?;
        // Taken for the read and put back once the index is proved: another read of this layer
        // meanwhile proves it for itself.
        let mut coverage = coverage::Coverage::before_snapshot(self.coverage.lock().ok().and_then(|mut kept| kept.take()), || {
            self.traversal_connection().ok()
        });
        let _snapshot = conn.unchecked_transaction().map_err(sql_error)?;
        let table = quote(&self.table);
        let keys = quote(&format!("{rt}_rowid"));
        let rt = quote(rt);

        let mut picked = Vec::new();
        // The list and its growth stay within a quarter of the budget. Candidate ids are
        // bounded even when rounded index envelopes give more hits than the shapes do.
        // Read in pieces, the features aren't all held at once: only the budget bounds the ids.
        let by_budget = budget / (4 * size_of::<i64>());
        let key_limit = if pieces.is_some() { by_budget } else { super::MAX_LIMIT.min(by_budget) };
        let past_budget = pieces.is_some() || key_limit < super::MAX_LIMIT;
        // Rows without a location aren't in the index: past the cap they are what fills it, so the
        // refusal says so instead of asking for a smaller area, which wouldn't help.
        // Which cap they reach: the read budget's (which a larger budget lifts) or the feature limit.
        let unlocated_too_many = |budget_cap: bool| {
            let cap = if budget_cap {
                super::AREA_OVER_BUDGET.to_string()
            } else {
                format!("reach the {} {}", super::MAX_LIMIT, super::FEATURE_READ_LIMIT)
            };
            DataError::Format(format!(
                "GeoPackage: with the rows without a location, which Clip keeps whatever its area, {cap}; filter the layer first"
            ))
        };
        let push_picked = |picked: &mut Vec<i64>, id: i64, unlocated: bool| -> Result<()> {
            if picked.len() == key_limit {
                return Err(match (unlocated, past_budget) {
                    (true, budget_cap) => unlocated_too_many(budget_cap),
                    (false, true) => area_too_large(),
                    (false, false) => too_many(super::MAX_LIMIT),
                });
            }
            if picked.len() == picked.capacity() {
                let next = picked.capacity().saturating_mul(2).max(CHUNK).min(key_limit);
                picked.try_reserve_exact(next - picked.len()).map_err(|_| area_too_large())?;
            }
            picked.push(id);
            Ok(())
        };
        let pick = |picked: &mut Vec<i64>, sql: &str, args: &[f64], unlocated: bool| -> Result<()> {
            let mut st = conn.prepare(sql).map_err(sql_error)?;
            let mut rows = st.query(params_from_iter(args)).map_err(sql_error)?;
            while let Some(row) = rows.next().map_err(sql_error)? {
                if picked.len().is_multiple_of(CHUNK) {
                    progress::check()?;
                }
                push_picked(picked, row.get::<_, i64>(0).map_err(sql_error)?, unlocated)?;
            }
            Ok(())
        };
        let args = [e.min_x, e.max_x, e.min_y, e.max_y];
        let hits = format!("SELECT id FROM {rt} WHERE {RTREE_OVERLAPS}");
        match self.row_order {
            RowOrder::Key => pick(&mut picked, &hits, &args, false)?,
            _ => pick(
                &mut picked,
                &format!("SELECT t.{by} FROM ({hits}) AS hits CROSS JOIN {table} AS t ON t.{pk} = hits.id"),
                &args,
                false,
            )?,
        }

        // A maintained R-tree has one key per indexed feature and leaves NULL and empty
        // geometries out. For dense table keys its count can prove all the rows indexed
        // without scanning feature pages. A wider key span may just have gaps, so compare with
        // the actual table count before probing for missing keys. The counts share the snapshot.
        if let Some(missing) = coverage.as_ref().and_then(coverage::Coverage::proved) {
            for &id in missing.iter() {
                push_picked(&mut picked, id, true)?;
            }
        } else {
            let count = |table: &str, key: &str| {
                coverage::count_rows(&conn, table, key, budget, &|| self.traversal_connection(), &|| {
                    coverage.as_ref().is_some_and(coverage::Coverage::unchanged)
                })
            };
            let indexed = count(&keys, "rowid")?;
            let (first, last): (Option<i64>, Option<i64>) = conn
                .query_row(&format!("SELECT (SELECT min({by}) FROM {table}), (SELECT max({by}) FROM {table})"), [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .map_err(sql_error)?;
            let dense = first.zip(last).is_some_and(|(first, last)| i128::from(last) - i128::from(first) + 1 == i128::from(indexed));
            let before = picked.len();
            if !dense && indexed != count(&table, by)? {
                // Only ids come through this scan, even in a table with large geometries.
                pick(
                    &mut picked,
                    &format!("SELECT t.{by} FROM {table} AS t WHERE NOT EXISTS (SELECT 1 FROM {keys} AS k WHERE k.rowid = t.{pk})"),
                    &[],
                    true,
                )?;
            }
            if let Some(coverage) = coverage.as_mut() {
                coverage.prove(picked.get(before..).unwrap_or_default());
            }
        }
        if let Ok(mut kept) = self.coverage.lock() {
            *kept = coverage;
        }
        progress::check()?;
        picked.sort_unstable();

        let fields = &self.info.fields;
        let select = self.select_list();
        let row_budget = SqliteRowBudget::install(&conn)?;
        let copies = sqlite_cell_copies(&conn)?;
        let length_check = self.row_length_check(fields, copies);
        // Include SQLite's overhead beside the page data, as in a whole read.
        let fixed = (cache_kib * 2048).saturating_add(picked.capacity().saturating_mul(size_of::<i64>())).saturating_add(64 << 10);
        let count_space = fields.len().saturating_mul(6 * size_of::<usize>());
        let room = budget.saturating_sub(fixed.saturating_add(count_space));
        // Half remains for the installed columns, including their row slots.
        let held_limit = room / 2;
        let mut held = 0usize;
        let mut out = Batch { complete: true, ..Batch::default() };
        let mut kept = 0u64;
        let mut part_kept = 0usize;
        let piecewise = pieces.is_some();
        progress::begin(if piecewise { picked.len().saturating_mul(2) } else { picked.len() });
        let mut pending_progress = 0usize;
        for chunk in picked.chunks(CHUNK) {
            progress::check()?;
            let marks = vec!["?"; chunk.len()].join(",");
            let sql = format!("SELECT {select} FROM {table} WHERE {by} IN ({marks}) AND ({length_check}) ORDER BY {by}");
            let mut st = conn.prepare(&sql).map_err(sql_error)?;
            let prepared = usize::try_from(st.get_status(rusqlite::StatementStatus::MemUsed)).unwrap_or(0);
            let mut rows = st.query(params_from_iter(chunk)).map_err(sql_error)?;
            loop {
                // A piece ends between rows, its features in the order they were read, at its
                // bytes or half what the features read may hold (`held_limit`), whichever is less. Row
                // slots count too, so a Point layer with no attributes still emits pieces.
                let held_bytes = held.saturating_add(out.features.capacity().saturating_mul(size_of::<Feature>()));
                if let Some((bytes, visit)) = pieces.as_mut()
                    && !out.features.is_empty()
                    && held_bytes >= (*bytes).min(held_limit / 2)
                {
                    visit(std::mem::take(&mut out.features))?;
                    held = 0;
                    if pending_progress > 0 {
                        progress::step(std::mem::take(&mut pending_progress))?;
                    }
                }
                let allocated = held.saturating_add(out.features.capacity().saturating_mul(size_of::<Feature>()));
                let left = room.saturating_sub(prepared.saturating_add(allocated));
                row_budget.limit.store(left, Relaxed);
                // Bound even a single value on a table where SQLite must evaluate its affinity
                // before the SQL length check can inspect it.
                conn.set_limit(Limit::SQLITE_LIMIT_LENGTH, cell_cap(left / copies)).map_err(sql_error)?;
                let r = match rows.next() {
                    Ok(Some(r)) => r,
                    Ok(None) => break,
                    Err(_) if row_budget.rejected.load(Relaxed) != 0 => return Err(area_too_large()),
                    Err(e) => return Err(sql_error(e)),
                };
                progress::step(1)?;
                if piecewise {
                    pending_progress = pending_progress.saturating_add(1);
                }
                let (cells, decoded) = feature_workspace(r, self.columns_of(fields), true);
                if cells.saturating_add(decoded) > left {
                    return Err(area_too_large());
                }
                match self.feature(r, fields, true, true, Some(&e), req, &mut out)? {
                    Row::Feature(f, GeometryLost { part, infinite, curved, .. }) => {
                        if out.features.len() == limit {
                            return Err(too_many(limit));
                        }
                        held = held.saturating_add(super::chunk_memory::feature_bytes(&f));
                        let len = out.features.len();
                        let capacity = out.features.capacity();
                        let slots =
                            if len < capacity { capacity } else { capacity.saturating_mul(2).max(CHUNK).min(picked.len()).min(limit) };
                        if held.saturating_add(slots.saturating_mul(size_of::<Feature>())) > held_limit {
                            return Err(area_too_large());
                        }
                        out.features.try_reserve_exact(slots - len).map_err(|_| area_too_large())?;
                        out.features.push(f);
                        kept += 1;
                        part_kept += usize::from(part);
                        out.notes.count_infinite_zm(infinite.into());
                        out.notes.count_curves(curved.into());
                    }
                    Row::Skip => {}
                    Row::Bad => out.skipped += 1,
                }
            }
            // The next statement's SQL and IN-list have their own bounds.
            conn.set_limit(Limit::SQLITE_LIMIT_LENGTH, SQLITE_LENGTH_MAX).map_err(sql_error)?;
        }
        progress::check()?;
        out.matched = kept;
        out.notes.extend(super::part_kept_note(part_kept));
        if let Some((_, visit)) = pieces {
            let last = std::mem::take(&mut out.features);
            if !last.is_empty() {
                visit(last)?;
            }
            if pending_progress > 0 {
                progress::step(std::mem::take(&mut pending_progress))?;
            }
        }
        Ok(out)
    }

    /// SQLite can check the sizes of stored cells before it loads them.
    fn row_length_check(&self, fields: &[Field], copies: usize) -> String {
        use std::fmt::Write;
        let width = fields.len();
        let cols = self
            .pk
            .as_deref()
            .filter(|_| !matches!(self.row_order, RowOrder::Key))
            .into_iter()
            .chain(self.geom.as_deref())
            .chain(fields.iter().map(|f| f.name.as_str()));
        // An attribute table of its `fid` alone has no cell to measure.
        if cols.clone().next().is_none() {
            return "1".into();
        }
        let mut sql = format!(
            "CASE WHEN rustgis_file_fits() THEN 1 WHEN rustgis_row_has_room({} + {copies} * (",
            32usize.saturating_mul(width.saturating_add(2))
        );
        for (i, name) in cols.clone().enumerate() {
            if i > 0 {
                sql.push_str(if i.is_multiple_of(32) { ") + (" } else { " + " });
            } else {
                sql.push('(');
            }
            let _ = write!(sql, "coalesce(octet_length({}), 0)", quote(name));
        }
        sql.push_str("))) THEN 1 ELSE rustgis_row_fits(");
        for (i, name) in cols.enumerate() {
            // Keep the depth below SQLite's expression depth limit for wide tables.
            if i > 0 {
                sql.push_str(if i.is_multiple_of(32) { ") + (" } else { " + " });
            } else {
                sql.push('(');
            }
            let col = quote(name);
            let _ = write!(
                sql,
                "CASE typeof({col}) WHEN 'text' THEN max(32, ({copies} * octet_length({col}) + 25) & -16) \
                 WHEN 'blob' THEN max(32, (octet_length({col}) + 25) & -16) ELSE 0 END"
            );
        }
        sql.push_str(")) END");
        sql
    }

    fn select_list(&self) -> String {
        self.select_list_of(&self.info.fields)
    }

    /// The geometry column as a statement names it; `NULL` for an attribute table, which has none.
    fn geometry_sql(&self) -> String {
        self.geom.as_deref().map_or_else(|| "NULL".into(), quote)
    }

    /// The table as a `FROM` names it. Rows numbered as they are read come in the order of the
    /// table itself (its primary key), as the in-memory reader numbers them, never in that of an
    /// index covering the columns.
    fn table_ref(&self) -> String {
        let numbered = self.pk.is_none() && matches!(self.row_order, RowOrder::Scan);
        let hint = if numbered { " NOT INDEXED" } else { "" };
        format!("{}{hint}", quote(&self.table))
    }

    /// The key, the geometry and `fields`.
    fn select_list_of(&self, fields: &[Field]) -> String {
        let id = match (&self.pk, self.row_order) {
            (Some(pk), _) => quote(pk),
            // A table without one key column: an unshadowed rowid, or, without rowids (or when
            // columns take all three rowid names), its rows numbered as they are read, as the
            // in-memory reader numbers them.
            (None, RowOrder::Rowid(rowid)) => rowid.into(),
            (None, RowOrder::Scan) => "row_number() OVER ()".into(),
            // A view read by its column named `rowid`.
            (None, RowOrder::Key) => "rowid".into(),
        };
        let mut cols = vec![id, self.geometry_sql()];
        cols.extend(self.columns_of(fields).filter(|(_, _, column)| *column > 0).map(|(_, f, _)| quote(&f.name)));
        cols.join(", ")
    }

    /// `fields` with the place of each and of its column in [`GpkgSource::select_list_of`]. An
    /// attribute table's key is read from the first, not selected again: a table of as many columns
    /// as SQLite allows leaves no room for another.
    fn columns_of<'a>(&'a self, fields: &'a [Field]) -> impl ExactSizeIterator<Item = (usize, &'a Field, usize)> {
        let key = self.pk.as_deref().filter(|_| self.geom.is_none());
        let mut next = 2;
        fields.iter().enumerate().map(move |(k, f)| {
            if key == Some(f.name.as_str()) {
                return (k, f, 0);
            }
            next += 1;
            (k, f, next - 1)
        })
    }

    /// The order a scan of the table gives, written out (` ORDER BY …`) by its key or rowid so
    /// that SQLite can't read it another way, such as down a covering index: the order a view read
    /// through the R-tree fetches in. A table read by a scan (no usable rowid, or no key) writes no
    /// ORDER BY, so it keeps SQLite's own scan order, the same for the whole read and a view read.
    fn order_by(&self) -> String {
        match (self.row_order, &self.pk) {
            // The key, which is the rowid: written out so SQLite reads the table in this order too.
            (RowOrder::Key, Some(pk)) => format!(" ORDER BY {}", quote(pk)),
            // The rowid itself, or a name of it no column has taken, where the key is apart.
            (RowOrder::Rowid(rowid), _) => format!(" ORDER BY {rowid}"),
            // Without a key no view is read through the R-tree, so there's no order to match.
            (RowOrder::Key, None) | (RowOrder::Scan, _) => String::new(),
        }
    }

    /// Turns a row (id, geometry, fields…) into a feature; `None` for an unreadable geometry.
    /// Without `keep_geometry` the geometry is still read, so the same rows are unreadable, but
    /// the feature is given without it.
    /// Complete extent reads keep unlocated rows for Clip's diagnostics. The counts in `out`
    /// report unreadable dates, rounding and replacement of invalid UTF-8; the caller counts what
    /// the geometry lost.
    fn feature(
        &self,
        r: &rusqlite::Row<'_>,
        fields: &[Field],
        keep_geometry: bool,
        keep_unlocated: bool,
        native: Option<&Extent>,
        req: &Request,
        out: &mut Batch,
    ) -> Result<Row> {
        // Integer keys, negative ones too, map to distinct ids.
        let Some(id) = r.get::<_, Option<i64>>(0).map_err(err)?.map(|i| i as u64) else { return Ok(Row::Bad) };
        let mut attrs = || -> Result<Vec<Value>> {
            let mut values = Vec::new();
            values.try_reserve_exact(fields.len()).map_err(|_| DataError::Format("not enough memory for the GeoPackage fields".into()))?;
            for (k, f, column) in self.columns_of(fields) {
                values.push(
                    match r
                        .get_ref(column)
                        .map(|v| value(v, f.ty, &mut out.unread_dates, Some(&mut out.rounded_dates), &mut out.not_utf8, k))
                    {
                        Ok(v) => v,
                        // The select list holds a column for every field, so there is no column to miss.
                        Err(_) => Value::Null,
                    },
                );
            }
            Ok(values)
        };
        let blob = match r.get_ref(1).map_err(err)? {
            ValueRef::Blob(b) if !is_whole_empty_blob(b) => b,
            // An unlocated row (NULL, or an empty geometry) matches no view extent.
            ValueRef::Null | ValueRef::Blob(_) if keep_unlocated || req.extent.is_none() => {
                return Ok(Row::Feature(Feature::new(id, None, attrs()?), GeometryLost::default()));
            }
            ValueRef::Null | ValueRef::Blob(_) => return Ok(Row::Skip),
            _ => return Ok(Row::Bad),
        };
        let Some((envelope, body)) = split_blob(blob) else { return Ok(Row::Bad) };
        if let (Some(q), Some(e)) = (native, envelope)
            && !e.intersects(q)
        {
            return Ok(Row::Skip);
        }
        let Some(plain) = wkb::straight(body).map_err(|e| super::gpkg_blob::at_row(id.cast_signed(), e))? else { return Ok(Row::Bad) };
        let body = &*plain.bytes;
        let Some(placed) = wkb::decode(body).and_then(|g| self.reproject.place(g, req)) else { return Ok(Row::Bad) };
        if !(placed.inside || keep_unlocated && placed.geometry.coord_count() == 0) {
            return Ok(Row::Skip);
        }
        let part = keep_geometry && wkb::drops_members(body, &placed.geometry);
        let (shape, infinite) = if keep_geometry {
            // Its places are kept as the file has them, so each vertex keeps its height and measure.
            let (shape, infinite) = wkb::shape(placed.geometry, body)?;
            (Some(shape), infinite)
        } else {
            (None, false)
        };
        let (curved, curve_type) = (keep_geometry && plain.curved, keep_geometry && plain.curve_type);
        Ok(Row::Feature(Feature::with_shape(id, shape, attrs()?), GeometryLost { part, infinite, curved, curve_type }))
    }
}

/// The envelope and WKB of a row's geometry, which is its second column: neither for a row without one.
fn stored_geometry<'a>(r: &'a rusqlite::Row<'_>) -> (Option<Extent>, &'a [u8]) {
    match r.get_ref(1) {
        Ok(ValueRef::Blob(b)) => split_blob(b).unwrap_or_default(),
        _ => Default::default(),
    }
}

/// What a feature lost: its geometry, and the values counted in `own` as it was read.
fn lost(own: Batch, geometry: GeometryLost) -> Lost {
    let Batch { unread_dates, rounded_dates, not_utf8, .. } = own;
    let mut lost = Lost { unread_dates, rounded_dates, not_utf8, ..Lost::default() };
    lost.geometry(geometry);
    lost
}

enum Row {
    /// The feature, and what its geometry lost.
    Feature(Feature, GeometryLost),
    /// Outside the request (a row without geometry is, when an extent is asked for).
    Skip,
    /// Unreadable.
    Bad,
}

impl GpkgSource {
    /// Whether the table has a row past the first `n`, as `conn` sees it: SQLite steps over `n` rows
    /// to answer. One that can't answer is taken to.
    fn has_rows_past(&self, conn: &Connection, n: u64) -> bool {
        let sql = format!("SELECT EXISTS(SELECT 1 FROM {} LIMIT 1 OFFSET ?1)", quote(&self.table));
        i64::try_from(n).ok().and_then(|n| conn.query_row(&sql, [n], |r| r.get(0)).ok()).unwrap_or(true)
    }
}

impl FeatureSource for GpkgSource {
    /// Text that isn't valid UTF-8 is said as GeoPackage text ([`super::not_utf8_note`]).
    fn text_encoding(&self) -> &'static str {
        super::GEOPACKAGE_TEXT
    }
    fn info(&self) -> &SourceInfo {
        &self.info
    }

    fn reads_own_box(&self) -> bool {
        true
    }

    /// Asked only of a count GDAL keeps (`count_kept`), which may be past the rows or short of
    /// them: whether the table has a row past the first `n`. SQLite steps over `n` rows to answer,
    /// without counting the rest. A file that can't answer is taken to hold more, so what depends
    /// on it says it may not have every feature rather than going by a count that may be wrong.
    fn holds_more_than(&self, n: u64) -> Option<bool> {
        if !self.count_kept {
            return None;
        }
        let guard = self.conn.lock().ok();
        Some(guard.and_then(|conn| Some(self.has_rows_past(conn.as_ref()?, n))).unwrap_or(true))
    }

    /// A read of an area gives its rows in a whole read's order ([`Self::order_by`]), so one that
    /// gave every row, as the read itself found ([`Batch::every_row`]), numbers them.
    fn window_row_order(&self, batch: &Batch) -> Option<super::WindowRowOrder> {
        (batch.complete && batch.every_row == Some(true)).then_some(super::WindowRowOrder::WholeLayer)
    }

    /// Its own system, in which it gives its features as the file holds them.
    fn coord_crs(&self) -> crate::raster::Crs {
        self.reproject.crs()
    }

    fn complete_extent_bounds(&self) -> Option<Extent> {
        self.complete_bounds
    }

    fn read_complete_extent(&self, req: &Request) -> Result<Batch> {
        let budget = super::read_budget::reserve();
        self.read_clip_area(req, usize::try_from(budget.bytes()).unwrap_or(usize::MAX), None)
    }

    /// Hands over the features kept, the rows fetched together at a time, once they hold `bytes`.
    fn visit_complete_extent(
        &self,
        req: &Request,
        bytes: usize,
        visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>,
    ) -> Option<Result<Batch>> {
        let budget = super::read_budget::reserve();
        Some(self.read_clip_area(req, usize::try_from(budget.bytes()).unwrap_or(usize::MAX), Some((bytes, visit))))
    }

    fn read(&self, req: &Request) -> Result<Batch> {
        self.read_to_fit(req, usize::MAX)
    }

    /// Samples native-envelope matches, or decoded view matches when the native box is refused.
    /// Scans count records and check Cancel between them.
    fn read_to_fit(&self, req: &Request, bytes: usize) -> Result<Batch> {
        if self.temp.is_none()
            && let Some((path, id)) = &self.file
            && file_identity(path) == *id
        {
            crate::provenance::sqlite(path);
        }
        let limit = clamp_limit(req.limit);
        let guard = self.conn.lock().map_err(|_| DataError::Format("GeoPackage connection poisoned".into()))?;
        let conn = guard.as_ref().ok_or_else(|| DataError::Format("GeoPackage connection closed".into()))?;
        let native = self.reproject.request_box(req);
        // Preserve ordinary candidate counts; a refused view needs a geometry scan to count.
        if limit == 0 && req.extent.is_some() && native.is_none() {
            return Err(super::unbounded_count());
        }
        // One read, so a write between picking the ids and fetching them (and, for a key apart from
        // the rowid, between looking up their rowids and fetching by them) can't hand back a row
        // that wasn't picked, and whether they are every row is asked of the table they came from.
        // A read rolls nothing back.
        let _read = req.extent.filter(|_| conn.is_autocommit()).map(|_| conn.unchecked_transaction().map_err(err)).transpose()?;
        let mut out = Batch::default();
        let sample = match (native, &self.rtree, &self.pk) {
            // A count alone (`limit` 0) fetches no rows, so it needs no order: the index counts it.
            (Some(e), Some(rt), Some(pk)) if limit == 0 || !matches!(self.row_order, RowOrder::Scan) => {
                // The index gives the matching ids; an evenly spread sample of them is fetched.
                // Counted first, then streamed keeping every `step`-th, so a huge match never sits
                // in memory as a list of ids.
                let filter = format!("FROM {} WHERE {RTREE_OVERLAPS}", quote(rt));
                let args = [e.min_x, e.max_x, e.min_y, e.max_y];
                let n: i64 = conn.query_row(&format!("SELECT COUNT(*) {filter}"), args, |r| r.get(0)).map_err(err)?;
                out.matched = u64::try_from(n).unwrap_or(0);
                let step = usize::try_from(stride(out.matched, limit)).unwrap_or(usize::MAX);
                let mut st = conn.prepare(&format!("SELECT id {filter}")).map_err(err)?;
                // A row error (a corrupt page) fails the read rather than truncating it quietly.
                let mut picked: Vec<i64> = st
                    .query_map(args, |r| r.get(0))
                    .map_err(err)?
                    .step_by(step.max(1))
                    .take(limit)
                    .collect::<rusqlite::Result<_>>()
                    .map_err(err)?;
                out.complete = step == 1;
                let table = quote(&self.table);
                // The index lists them in its own order. They are fetched in the table's, as a
                // whole read gives them: the order the map draws them in.
                let by = match self.row_order {
                    RowOrder::Rowid(rowid) => {
                        picked = rowids(conn, &table, rowid, &quote(pk), &picked).map_err(err)?;
                        rowid.to_string()
                    }
                    _ => quote(pk),
                };
                picked.sort_unstable();
                let mut sample = Sampler::new(limit).within(bytes);
                let mut read = 0;
                for chunk in picked.chunks(CHUNK) {
                    let marks = vec!["?"; chunk.len()].join(",");
                    let sql = format!("SELECT {} FROM {table} WHERE {by} IN ({marks}) ORDER BY {by}", self.select_list());
                    let mut st = conn.prepare(&sql).map_err(err)?;
                    let mut rows = st.query(params_from_iter(chunk.iter())).map_err(err)?;
                    // Rows that share a key can be more than the limit. The rest aren't read, so what
                    // they lose isn't counted.
                    while read < limit
                        && let Some(r) = rows.next().map_err(err)?
                    {
                        crate::progress::check()?;
                        if !(sample.wants() && sample.has_room(stored_geometry(r).1)) {
                            read += 1;
                            continue;
                        }
                        let mut own = Batch::default();
                        match self.feature(r, &self.info.fields, true, false, native.as_ref(), req, &mut own)? {
                            Row::Feature(f, geometry) => {
                                read += 1;
                                sample.keep_feature(f, lost(own, geometry))?;
                            }
                            Row::Skip => {}
                            Row::Bad => out.skipped += 1,
                        }
                    }
                    if read >= limit {
                        out.complete = false;
                        break;
                    }
                }
                out.complete &= sample.complete();
                sample
            }
            _ => {
                // A scan: the envelope in each geometry's header tests the extent before decoding.
                let sql = format!("SELECT {} FROM {}{}", self.select_list(), self.table_ref(), self.order_by());
                let mut st = conn.prepare(&sql).map_err(err)?;
                let mut rows = st.query([]).map_err(err)?;
                // A whole read knows its count, unless the file's own; an extent, bounded natively
                // or not, is matched as it goes.
                let mut sample = if req.extent.is_none() && !self.count_kept {
                    Sampler::with_total(limit, self.info.count.unwrap_or(0))
                } else {
                    Sampler::new(limit)
                }
                .within(bytes);
                crate::progress::begin(self.progress_total());
                while let Some(r) = rows.next().map_err(err)? {
                    crate::progress::step(1)?;
                    // With an extent, the envelope in the geometry's header says whether the row
                    // matches before anything is decoded; without an envelope, only the decoded
                    // geometry can, so the match is counted after it.
                    let (envelope, body) = stored_geometry(r);
                    if let (Some(q), Some(e)) = (&native, envelope)
                        && !e.intersects(q)
                    {
                        continue;
                    }
                    let known = req.extent.is_none() || (native.is_some() && envelope.is_some());
                    if known && !(sample.wants() && sample.has_room(body)) {
                        continue;
                    }
                    // Counted apart, as the sample may leave the feature out again.
                    let mut own = Batch::default();
                    match self.feature(r, &self.info.fields, true, false, native.as_ref(), req, &mut own)? {
                        Row::Feature(f, geometry) if known || sample.wants() => sample.keep_feature(f, lost(own, geometry))?,
                        Row::Feature(..) | Row::Skip => {}
                        Row::Bad => out.skipped += 1,
                    }
                }
                out.matched = sample.seen();
                out.complete = sample.complete();
                sample
            }
        };
        let (features, lost) = sample.features();
        out.features = features;
        lost.say(&mut out);
        if req.extent.is_some() && out.complete {
            out.every_row = Some(!self.has_rows_past(conn, out.features.len() as u64));
        }
        Ok(out)
    }

    /// Every table in a file is scanned in full, whatever its index.
    fn visits_chunks(&self) -> bool {
        self.file.is_some()
    }

    /// A scan in table order: the envelope in each geometry's header tests the extent before
    /// decoding, as a read without the spatial index does, with the same statement. It runs on a
    /// read-only connection of its own, one statement and so one snapshot of the database. The
    /// map's reads of the layer go on, and the source's connection isn't held while the visitor
    /// runs; another program writing to the file waits for the scan to end, as for any reader
    /// (outside WAL mode). A file put in place of the one opened is refused (where the system
    /// says files' identities); a file removed fails as missing. Counts scanned records and checks
    /// Cancel between them.
    fn visit_chunks(&self, extent: Option<Extent>, bytes: usize, visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>) -> Result<Batch> {
        let chunks = super::chunk_memory::Chunker::new(bytes, visit)?;
        self.visit_rows(extent, super::chunk_memory::ReadRows::Chunks(chunks), None, None)
    }

    fn splits_kinds(&self) -> bool {
        // A table opened for editing has no file to traverse.
        self.file.is_some()
    }

    fn visit_every_kind(
        &self,
        check_workspace: &dyn Fn(usize) -> Result<()>,
        workspace_left: &dyn Fn() -> usize,
        split: &super::split::SplitProgress,
        visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
    ) -> Option<Result<Batch>> {
        Some(self.visit_rows(
            None,
            super::chunk_memory::ReadRows::Whole { check_workspace, workspace_left: None, visit, split: Some(split) },
            Some(workspace_left),
            None,
        ))
    }

    fn visit_whole_rows(
        &self,
        check_workspace: &dyn Fn(usize) -> Result<()>,
        visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
    ) -> Option<Result<Batch>> {
        Some(self.visit_rows(
            None,
            super::chunk_memory::ReadRows::Whole { check_workspace, workspace_left: None, visit, split: None },
            None,
            None,
        ))
    }

    fn visit_whole_rows_with_workspace(
        &self,
        check_workspace: &dyn Fn(usize) -> Result<()>,
        workspace_left: &dyn Fn() -> usize,
        visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
    ) -> Option<Result<Batch>> {
        Some(self.visit_rows(
            None,
            super::chunk_memory::ReadRows::Whole { check_workspace, workspace_left: None, visit, split: None },
            Some(workspace_left),
            None,
        ))
    }

    /// On several threads where it can ([`GpkgSource::visit_whole_in_parts`]).
    fn visit_whole_rows_in_parts(
        &self,
        check_workspace: &dyn Fn(usize) -> Result<()>,
        workspace_left: &dyn Fn() -> usize,
        visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
        parts: &mut dyn FnMut(crate::columns::BuiltRows, usize) -> Result<()>,
    ) -> Option<Result<Batch>> {
        let split = parallel::Split::auto(self.info.count);
        Some(self.visit_whole_in_parts(check_workspace, workspace_left, visit, parts, None, split))
    }

    /// Only where the read names its order ([`GpkgSource::order_by`]): without an ORDER BY, SQLite
    /// may read fewer columns down an index that covers them, in that index's order, and the
    /// first and last rows a tool takes would change.
    fn reads_fields_alone(&self) -> bool {
        !self.order_by().is_empty()
    }

    /// Selects only the key, the geometry and the fields at `keep`: SQLite never decodes the
    /// columns left out of the select list. The geometry is decoded only to leave out the rows a
    /// whole read can't read, as it does, and isn't kept.
    fn visit_whole_fields_with_workspace(
        &self,
        keep: &[usize],
        check_workspace: &dyn Fn(usize) -> Result<()>,
        workspace_left: &dyn Fn() -> usize,
        visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
    ) -> Option<Result<Batch>> {
        if !self.reads_fields_alone() {
            return None;
        }
        let fields: Vec<Field> = keep.iter().filter_map(|&k| self.info.fields.get(k).cloned()).collect();
        Some(self.visit_rows(
            None,
            super::chunk_memory::ReadRows::Whole { check_workspace, workspace_left: None, visit, split: None },
            Some(workspace_left),
            Some(&fields),
        ))
    }

    /// On several threads where it can, as a whole read is ([`GpkgSource::visit_whole_in_parts`]).
    fn visit_whole_fields_in_parts(
        &self,
        keep: &[usize],
        check_workspace: &dyn Fn(usize) -> Result<()>,
        workspace_left: &dyn Fn() -> usize,
        visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
        parts: &mut dyn FnMut(crate::columns::BuiltRows, usize) -> Result<()>,
    ) -> Option<Result<Batch>> {
        if !self.reads_fields_alone() {
            return None;
        }
        let fields: Vec<Field> = keep.iter().filter_map(|&k| self.info.fields.get(k).cloned()).collect();
        let split = parallel::Split::auto(self.info.count);
        Some(self.visit_whole_in_parts(check_workspace, workspace_left, visit, parts, Some(&fields), split))
    }
}

impl GpkgSource {
    /// Reads every row (in `extent` when given) into `sink`. With `only`, the rows hold just those
    /// fields and no geometry ([`FeatureSource::visit_whole_fields_with_workspace`]); the same rows
    /// are read and left out.
    fn visit_rows(
        &self,
        extent: Option<Extent>,
        mut sink: super::chunk_memory::ReadRows<'_>,
        workspace_left: Option<&dyn Fn() -> usize>,
        only: Option<&[Field]>,
    ) -> Result<Batch> {
        let (mut out, part_kept) = self.visit_rows_in(extent, &mut sink, workspace_left, only, Scope::WHOLE)?;
        out.notes.extend(super::split::lost_note(&sink, part_kept));
        Ok(out)
    }

    /// [`GpkgSource::visit_rows`] of the rows `scope` names, with the features that kept only some
    /// of their parts counted rather than said.
    fn visit_rows_in(
        &self,
        extent: Option<Extent>,
        sink: &mut super::chunk_memory::ReadRows<'_>,
        workspace_left: Option<&dyn Fn() -> usize>,
        only: Option<&[Field]>,
        scope: Scope<'_>,
    ) -> Result<(Batch, usize)> {
        let keep_geometry = only.is_none();
        let fields = only.unwrap_or(&self.info.fields);
        let mut owned;
        let conn = match scope.conn {
            Some(conn) => conn,
            None => {
                owned = self.traversal_connection()?;
                // A view query can work hard inside SQLite before yielding a row: check Cancel
                // while SQLite evaluates the statement, not only between returned rows.
                if let Some(probe) = crate::progress::current() {
                    owned.progress_handler(4096, Some(move || probe.cancelled())).map_err(err)?;
                }
                &owned
            }
        };
        let workspace = sink.workspace_check();
        // Keep the logical page count, including committed WAL pages, and the feature scan
        // on one snapshot even while another connection writes. A connection given is in one.
        let _snapshot = workspace.filter(|_| conn.is_autocommit()).map(|_| conn.unchecked_transaction().map_err(err)).transpose()?;
        let mut page_bytes = 0;
        let cache_bytes = if let Some(check) = workspace {
            let pragma = |name| {
                conn.pragma_query_value(None, name, |row| row.get::<_, i64>(0))
                    .map(|n| usize::try_from(n).unwrap_or(usize::MAX))
                    .map_err(err)
            };
            let page_size = pragma("page_size")?;
            page_bytes = pragma("page_count")?.saturating_mul(page_size);
            let overhead = (64usize << 10).max(page_size.saturating_mul(4));
            let cache_bytes = |kib| {
                let cap = kib * 1024;
                page_bytes.min(cap).saturating_mul(2).saturating_add(overhead)
            };
            let page_kib = (page_size >> 10).max(1);
            let mut cache_kib = scope.cache_kib.max(page_kib);
            // A caller with a small budget can scan a layer in a large file with a smaller
            // page cache. Leave at least half the allowance for row decoding and columns
            // when that is possible with at least one cached page.
            while cache_kib > page_kib && check(cache_bytes(cache_kib).saturating_mul(2)).is_err() {
                cache_kib = (cache_kib / 2).max(page_kib);
            }
            let bytes = cache_bytes(cache_kib);
            check(bytes)?;
            if cache_kib < PAGE_CACHE_KIB || scope.conn.is_some() {
                conn.pragma_update(None, "cache_size", -(cache_kib as i64)).map_err(err)?;
            }
            bytes
        } else {
            0
        };
        use crate::memory::allocation_block as block;

        let req = Request { extent, limit: usize::MAX, own: None };
        let native = extent.and_then(|e| self.reproject.extent_from_lonlat(&e));
        let width = fields.len();
        let mut out = Batch { complete: true, ..Batch::default() };
        let counts = sink.reserve_counts(width, [&mut out.unread_dates, &mut out.rounded_dates, &mut out.not_utf8], cache_bytes)?;
        // An attribute table has no geometry column to check, and no column is named "".
        let guarded = workspace.is_some() && can_guard_row_lengths(conn, &self.table, self.geom.as_deref().unwrap_or_default())?;
        if let Some(check) = workspace {
            let names = fields
                .iter()
                .map(|f| f.name.as_str())
                .chain([self.table.as_str()])
                .chain(self.geom.as_deref())
                .chain(self.pk.as_deref())
                .fold(32usize, |n, name| n.saturating_add(name.len().saturating_mul(2)).saturating_add(4));
            // Quoted identifiers, the joined select list and the completed SQL overlap
            // during formatting. The list's slots may also be reallocated.
            let sql_bytes = 3usize
                .saturating_mul(block(names.saturating_mul(2)))
                .saturating_add(3usize.saturating_mul(block(width.saturating_add(2).saturating_mul(size_of::<String>()))));
            let guard_bytes =
                if guarded { block(names.saturating_mul(7).saturating_add(width.saturating_add(2).saturating_mul(320))) } else { 0 };
            check(cache_bytes.saturating_add(counts).saturating_add(sql_bytes).saturating_add(guard_bytes))?;
        }
        let mut sql = format!("SELECT {} FROM {}", self.select_list_of(fields), self.table_ref());
        let (keys, bounds) = scope.keys.filter(self.split_key().as_deref())?;
        sql.push_str(&keys);
        let mut row_bound = 0;
        let budget = if guarded {
            // A stored record fits in the database's logical pages. Account for SQLite's
            // per-field buffers, and for UTF-16 text and its UTF-8 conversion overlapping.
            let copies = sqlite_cell_copies(conn)?;
            row_bound = page_bytes.saturating_mul(copies).saturating_add(width.saturating_add(2).saturating_mul(64));
            sql.push_str(if keys.is_empty() { " WHERE " } else { " AND " });
            sql.push_str(&self.row_length_check(fields, copies));
            Some(SqliteRowBudget::install(conn)?)
        } else {
            None
        };
        sql.push_str(&self.order_by());
        let mut st = conn.prepare(&sql).map_err(err)?;
        drop(sql);
        let statement_bytes =
            |st: &rusqlite::Statement<'_>| usize::try_from(st.get_status(rusqlite::StatementStatus::MemUsed)).unwrap_or(0);
        // The guard uses a fixed stored-table statement in this read snapshot.
        // MEMUSED walks its prepared program. Row cell buffers are measured separately.
        let prepared_bytes = if guarded { statement_bytes(&st) } else { 0 };
        // The fast length check can format numeric arguments in SQLite's registers.
        // Bound that small workspace separately from actual column payloads.
        let lengths = if guarded { 128usize.saturating_mul(width.saturating_add(2)) } else { 0 };
        let fixed = cache_bytes.saturating_add(counts).saturating_add(prepared_bytes).saturating_add(lengths);
        let query_err = |error: rusqlite::Error| match error.sqlite_error_code() {
            Some(rusqlite::ErrorCode::OperationInterrupted) => DataError::Cancelled,
            _ => err(error),
        };
        let mut rows = st.query(rusqlite::params_from_iter(bounds)).map_err(query_err)?;
        // A whole read of a table the guard can't measure (a view, a generated geometry, a REAL
        // column) can't see a value's size before SQLite holds it, so SQLite is told the largest
        // value it may hold. It refuses a longer one (SQLITE_TOOBIG) before allocating it.
        let capped = (workspace.is_some() && !guarded).then(SqliteRowBudget::default);
        if !scope.begun {
            crate::progress::begin(self.progress_total());
        }
        let preflight = |bytes: usize| {
            if let Some(check) = workspace {
                check(fixed.saturating_add(bytes))?;
            }
            Ok(())
        };
        // What the next row may take: the allowance left less `fixed`, asked again for each row
        // because the column builder grows. Without `workspace_left` it is the most that
        // `check` accepts, up to `upper` (`usize::MAX` for all of it).
        let room_for_row = |state: &SqliteRowBudget, upper: usize| -> Result<usize> {
            if let Some(left) = workspace_left {
                let mut available = left();
                if available < fixed {
                    preflight(0)?;
                    available = left();
                }
                Ok(available.saturating_sub(fixed))
            } else {
                state.set_limit(upper, preflight)?;
                Ok(state.limit.load(Relaxed))
            }
        };
        // The statement's memory as SQLite last measured it, for an unguarded read whose
        // measure holds from row to row ([`statement_memory_holds`]).
        let holds = workspace.is_some() && !guarded && statement_memory_holds(conn, &self.table)?;
        let mut asked_statement: Option<usize> = None;
        let mut part_kept = 0usize;
        loop {
            if let Some(budget) = &budget {
                let room = room_for_row(budget, row_bound)?;
                budget.limit.store(if row_bound <= room { usize::MAX } else { room }, Relaxed);
            }
            if let Some(capped) = &capped {
                let room = room_for_row(capped, usize::try_from(SQLITE_LENGTH_MAX).unwrap_or(usize::MAX))?;
                // One value longer than all the room left for the row would fail the check after
                // the row, so it is refused before SQLite holds it. The cap is not divided among
                // the row's cells nor by the database's text encoding: a value that fits the
                // budget reads as it did before, and the check after the row still measures the
                // whole row (#4017). The cap is per value: a row of several unmeasured values,
                // each under it, can hold up to that many times the room before the check after
                // the row refuses it. Dividing the cap among them would refuse files that load
                // today, which the maintainers ruled out; before the cap, any single value of
                // any length was held.
                conn.set_limit(rusqlite::limits::Limit::SQLITE_LIMIT_LENGTH, cell_cap(room)).map_err(err)?;
            }
            let r = match rows.next() {
                Ok(Some(r)) => r,
                Ok(None) => break,
                Err(error) => {
                    if capped.is_some() && matches!(&error, rusqlite::Error::SqliteFailure(e, _) if e.code == rusqlite::ErrorCode::TooBig) {
                        // Asked with everything: SQLite refused a value the allowance can't hold.
                        preflight(usize::MAX)?;
                    }
                    if let Some(budget) = &budget {
                        let bytes = budget.rejected.load(Relaxed);
                        if bytes > 0 {
                            preflight(bytes)?;
                        }
                    }
                    return Err(query_err(error));
                }
            };
            crate::progress::step(1)?;
            let decoder = if let Some(check) = workspace {
                let st = r.as_ref();
                let (cells, decoded) = feature_workspace(r, self.columns_of(fields), keep_geometry);
                let rest = cache_bytes.saturating_add(cells).saturating_add(counts).saturating_add(lengths);
                let statement = if guarded {
                    prepared_bytes
                } else {
                    // MEMUSED walks the statement's program: asked for every row, it took a
                    // fourteenth of a whole read's time. Where it holds from row to row, the last
                    // answer stands while the row's total with it is at most half the room left,
                    // and is asked again nearer the limit.
                    let row = rest.saturating_add(decoded);
                    match (asked_statement, workspace_left) {
                        (Some(asked), Some(left)) if holds && asked.saturating_add(row).saturating_mul(2) <= left() => asked,
                        _ => {
                            let asked = statement_bytes(st);
                            asked_statement = Some(asked);
                            asked
                        }
                    }
                };
                let decoder = rest.saturating_add(statement);
                check(decoder.saturating_add(decoded))?;
                decoder
            } else {
                0
            };
            match self.feature(r, fields, keep_geometry, false, native.as_ref(), &req, &mut out)? {
                Row::Feature(f, GeometryLost { part, infinite, curved, .. }) => {
                    out.matched += 1;
                    out.notes.count_infinite_zm(infinite.into());
                    out.notes.count_curves(curved.into());
                    let plain = match r.get_ref(1) {
                        Ok(ValueRef::Blob(blob)) if part && sink.split().is_some() => {
                            split_blob(blob).map(|(_, body)| wkb::straight(body)).transpose()?.flatten()
                        }
                        _ => None,
                    };
                    let held = decoder.saturating_add(plain.as_ref().map_or(0, wkb::Straight::held));
                    let body = plain.as_ref().map(|plain| &*plain.bytes);
                    part_kept += usize::from(super::split::push(sink, f, part, body, held, true)?);
                }
                Row::Skip => {}
                Row::Bad => out.skipped += 1,
            }
        }
        sink.finish()?;
        Ok((out, part_kept))
    }
}

/// SQLite's row buffers and the Rust allocations needed to decode them, with the heights and
/// measures only when the geometry is kept.
fn feature_workspace<'a>(
    r: &rusqlite::Row<'_>,
    fields: impl ExactSizeIterator<Item = (usize, &'a Field, usize)>,
    keep_geometry: bool,
) -> (usize, usize) {
    use crate::memory::allocation_block as block;
    let st = r.as_ref();
    let cells = (0..st.column_count()).fold(0usize, |bytes, col| {
        let held = match r.get_ref(col) {
            Ok(ValueRef::Text(s) | ValueRef::Blob(s)) => block(s.len()),
            _ => 0,
        };
        bytes.saturating_add(held)
    });
    let geometry = match r.get_ref(1) {
        Ok(ValueRef::Blob(blob)) if !is_whole_empty_blob(blob) => {
            let workspace = if keep_geometry { wkb::shape_workspace } else { wkb::decode_workspace };
            split_blob(blob).map_or(0, |(_, body)| workspace(body))
        }
        _ => 0,
    };
    let count = fields.len();
    let text = fields.filter_map(|(_, f, column)| match r.get_ref(column) {
        Ok(ValueRef::Text(bytes)) => Some((bytes, f.ty == FieldType::Text)),
        Ok(ValueRef::Blob(bytes)) if f.ty == FieldType::Text => Some((bytes, true)),
        _ => None,
    });
    let attrs = super::gpkg_blob::attrs_workspace(count, text);
    (cells, geometry.saturating_add(attrs))
}

fn sqlite_cell_copies(conn: &Connection) -> Result<usize> {
    let encoding = conn.pragma_query_value(None, "encoding", |row| row.get::<_, String>(0)).map_err(err)?;
    Ok(if encoding.eq_ignore_ascii_case("utf-8") { 1 } else { 3 })
}

/// The key-to-node table SQLite maintains for a GeoPackage R-tree. Ordinary tables
/// named like an R-tree do not provide this complete-read path.
fn has_rtree_keys(conn: &Connection, rt: &str) -> bool {
    conn.query_row(
        "SELECT count(*) = 2 FROM pragma_table_list WHERE schema = 'main' AND
           ((name = ?1 COLLATE NOCASE AND type = 'virtual') OR
            (name = ?1 || '_rowid' COLLATE NOCASE AND type = 'shadow'))",
        [rt],
        |row| row.get(0),
    )
    .unwrap_or(false)
}

/// Whether SQLite's measure of a whole read's statement (MEMUSED) holds from row to row, so its
/// first answer can stand for the rest: for an ordinary table in a UTF-8 database. The select
/// names stored columns and holds no text to convert, and while it runs MEMUSED measures its
/// program and fixed blocks, not the values its registers hold, which the read counts per row
/// (`a_whole_reads_statement_measures_the_same_on_every_row`). A UTF-16 database converts text
/// as rows come and a view runs its own query, so their statements can grow after the first row:
/// they are asked on every row.
fn statement_memory_holds(conn: &Connection, table: &str) -> Result<bool> {
    let utf8 = conn.pragma_query_value(None, "encoding", |row| row.get::<_, String>(0)).map_err(err)?.eq_ignore_ascii_case("utf-8");
    let stored = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_list WHERE schema = 'main' AND name = ?1 COLLATE NOCASE AND type = 'table')",
            [table],
            |row| row.get(0),
        )
        .map_err(err)?;
    Ok(utf8 && stored)
}

/// Only guard ordinary tables whose selected columns can be sized from record
/// headers. A generated geometry uses the existing accounting after SQLite
/// returns the row. The attribute list already excludes generated columns.
fn can_guard_row_lengths(conn: &Connection, table: &str, geom: &str) -> Result<bool> {
    // SQLite adds a real-affinity conversion after reading the column. This
    // prevents typeof() and octet_length() from skipping its text/blob payload.
    // Match SQLite's declared-type rules, including the precedence of INT, the
    // text types and BLOB over REAL (sqlite.org/datatype3.html#determination_of_column_affinity).
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_list WHERE schema = 'main' AND name = ?1 COLLATE NOCASE AND type = 'table')
                AND NOT EXISTS(
                    SELECT 1 FROM (SELECT name, hidden, upper(type) AS decl FROM pragma_table_xinfo(?1, 'main'))
                    WHERE (name = ?2 COLLATE NOCASE AND hidden != 0)
                       OR (hidden = 0
                           AND (instr(decl, 'REAL') > 0 OR instr(decl, 'FLOA') > 0 OR instr(decl, 'DOUB') > 0)
                           AND instr(decl, 'INT') = 0 AND instr(decl, 'CHAR') = 0 AND instr(decl, 'CLOB') = 0
                           AND instr(decl, 'TEXT') = 0 AND instr(decl, 'BLOB') = 0)
                )",
        [table, geom],
        |row| row.get(0),
    )
    .map_err(err)
}

#[derive(Default)]
struct SqliteRowBudget {
    limit: AtomicUsize,
    rejected: AtomicUsize,
}

impl SqliteRowBudget {
    fn install(conn: &Connection) -> Result<Arc<Self>> {
        use rusqlite::functions::FunctionFlags;
        let state = Arc::new(Self::default());
        let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DIRECTONLY;
        let limit = Arc::clone(&state);
        conn.create_scalar_function("rustgis_file_fits", 0, flags, move |_| Ok(limit.limit.load(Relaxed) == usize::MAX)).map_err(err)?;
        let room = Arc::clone(&state);
        conn.create_scalar_function("rustgis_row_has_room", 1, flags, move |args| {
            Ok(usize::try_from(args.get::<i64>(0)?).is_ok_and(|bytes| bytes <= room.limit.load(Relaxed)))
        })
        .map_err(err)?;
        let row = Arc::clone(&state);
        conn.create_scalar_function("rustgis_row_fits", 1, flags, move |args| {
            let bytes = usize::try_from(args.get::<i64>(0)?).unwrap_or(usize::MAX);
            if bytes > row.limit.load(Relaxed) {
                row.rejected.store(bytes, Relaxed);
                return Err(rusqlite::Error::UserFunctionError(Box::new(std::io::Error::other("GeoPackage row exceeds memory budget"))));
            }
            Ok(true)
        })
        .map_err(err)?;
        Ok(state)
    }

    /// `check` compares the requested workspace with the allowance left after
    /// accounting for the column builder. Find that remainder only when the file
    /// itself no longer bounds the next row within the available memory.
    /// As the builder grows, that allowance can change even when SQLite's
    /// statement and page-cache sizes stay the same.
    fn set_limit(&self, upper: usize, check: impl Fn(usize) -> Result<()>) -> Result<()> {
        check(0)?;
        let limit = if check(upper).is_ok() {
            usize::MAX
        } else {
            let (mut low, mut high) = (0, upper);
            while high - low > 1 {
                let mid = low + (high - low) / 2;
                if check(mid).is_ok() {
                    low = mid;
                } else {
                    high = mid;
                }
            }
            low
        };
        self.limit.store(limit, Relaxed);
        Ok(())
    }
}

/// SQLite's own greatest `SQLITE_LIMIT_LENGTH`: no cell is capped above it.
const SQLITE_LENGTH_MAX: i32 = i32::MAX;

/// The longest value SQLite may hold when `room` bytes are left for the row: all of it, as one
/// value past it can't pass the check after the row. Never negative, as SQLite ignores a negative
/// limit.
fn cell_cap(room: usize) -> i32 {
    i32::try_from(room).unwrap_or(SQLITE_LENGTH_MAX)
}

/// A table's columns as they are read.
struct Columns {
    /// The column whose value is each row's id.
    pk: Option<String>,
    /// How many columns the primary key has.
    key_columns: usize,
    fields: Vec<Field>,
    /// The columns with no field type (BLOB), which reading leaves out.
    left_out: Vec<(String, String)>,
    /// The generated columns, which reading leaves out too.
    generated: Vec<(String, String)>,
}

/// The columns of `table` but its geometry column `geom` (`None` for an attribute table): the key,
/// which is also a field of an attribute table, and the attribute fields.
fn read_columns(conn: &Connection, table: &str, geom: Option<&str>, view_key: Option<&str>) -> Result<Columns> {
    let mut read = Columns { pk: None, key_columns: 0, fields: Vec::new(), left_out: Vec::new(), generated: Vec::new() };
    let mut st = conn.prepare(&format!("PRAGMA table_info({})", quote(table))).map_err(err)?;
    let cols: Vec<_> = st
        .query_map([], |r| Ok((r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?.unwrap_or_default(), r.get::<_, i64>(5)?)))
        .map_err(err)?
        .filter_map(std::result::Result::ok)
        .collect();
    read.key_columns = cols.iter().filter(|c| c.2 > 0).count();
    // A part of a longer key repeats, so it can't number an attribute table's rows.
    let single_key = geom.is_some() || read.key_columns == 1;
    for (name, decl, is_pk) in cols {
        if geom.is_some_and(|g| name.eq_ignore_ascii_case(g)) {
            continue;
        }
        let key =
            view_key == Some(name.as_str()) || single_key && is_pk == 1 && read.pk.is_none() && decl.to_ascii_uppercase().contains("INT");
        if key {
            read.pk = Some(name.clone());
            if geom.is_some() {
                continue;
            }
        }
        // A view's computed key declares no type; it was checked to hold integers.
        match if key { Some(FieldType::Integer) } else { field_type(&decl) } {
            Some(ty) => read.fields.push(Field::new(name, ty)),
            None => read.left_out.push((name, "binary".to_string())),
        }
    }
    // `table_info` doesn't list these.
    let mut st = conn.prepare("SELECT name FROM pragma_table_xinfo(?1) WHERE hidden IN (2, 3)").map_err(err)?;
    for name in st.query_map([table], |r| r.get::<_, String>(0)).map_err(err)? {
        let name = name.map_err(err)?;
        if !geom.is_some_and(|g| name.eq_ignore_ascii_case(g)) {
            read.generated.push((name, "generated".to_string()));
        }
    }
    Ok(read)
}

/// What a view's rows are told apart by.
enum ViewKey {
    /// It isn't a view: a table has a key or a rowid of its own.
    Table,
    /// Its column named `rowid`, whose values aren't looked at.
    Rowid,
    /// Its first column, which GeoPackage Requirement 150 makes an integer with a value of its own
    /// in every row, under any name.
    First(String),
    /// Nothing: the first column, named here, isn't such a key.
    Missing(String),
}

/// The key of `table` when it is a view.
fn view_key(conn: &mut Connection, table: &str) -> Result<ViewKey> {
    if !is_view(conn, table)? {
        return Ok(ViewKey::Table);
    }
    let columns = view_columns(conn, table)?;
    if columns.iter().any(|c| c.eq_ignore_ascii_case("rowid")) {
        return Ok(ViewKey::Rowid);
    }
    let Some(first) = columns.into_iter().next() else { return Ok(ViewKey::Missing(String::new())) };
    // The geometry can't be the key, also where no row is there to show it.
    let geometry = "SELECT 1 FROM gpkg_geometry_columns WHERE table_name = ?1 AND lower(column_name) = lower(?2)";
    // A file of attribute tables alone need not have the geometry catalog.
    if has_geometry_columns(conn)? && conn.query_row(geometry, [table, &first], |_| Ok(())).optional().map_err(err)?.is_some() {
        return Ok(ViewKey::Missing(first));
    }
    Ok(if tells_rows_apart(conn, table, &first)? { ViewKey::First(first) } else { ViewKey::Missing(first) })
}

/// As [`view_key`], for a feature view: `None` for a table or a `rowid` column. A view without a
/// key is refused, as its features, which are read in place, couldn't be told apart.
fn feature_view_key(conn: &mut Connection, table: &str) -> Result<Option<String>> {
    match view_key(conn, table)? {
        ViewKey::Table | ViewKey::Rowid => Ok(None),
        ViewKey::First(key) => Ok(Some(key)),
        ViewKey::Missing(first) => Err(DataError::Format(format!(
            "GeoPackage: view '{table}' can't be read: its first column, '{first}', isn't an integer with a value of its own in every row (GeoPackage Requirement 150)"
        ))),
    }
}

/// As [`view_key`], for an attribute view, whose `rowid` column is a key only when it tells the
/// rows apart too: a view can give any column that name. That reads the view once more and holds
/// its distinct integers meanwhile.
fn attribute_view_key(conn: &mut Connection, table: &str) -> Result<ViewKey> {
    let key = view_key(conn, table)?;
    if matches!(key, ViewKey::Rowid) && !tells_rows_apart(conn, table, "rowid")? {
        return Ok(ViewKey::Missing("rowid".into()));
    }
    Ok(key)
}

fn view_columns(conn: &Connection, table: &str) -> Result<Vec<String>> {
    conn.prepare(&format!("PRAGMA table_info({})", quote(table))).and_then(|mut st| st.query_map([], |r| r.get(1))?.collect()).map_err(err)
}

/// Whether `column` of a view holds an integer with a value of its own in every row. Judged by the
/// values, as a computed column declares no type. A view has no index to say its keys differ, so
/// every row is read, once an open; Cancel stops the statement as it runs.
fn tells_rows_apart(conn: &mut Connection, table: &str, column: &str) -> Result<bool> {
    let key = quote(column);
    let sql = format!("SELECT count(*) = count(DISTINCT CASE WHEN typeof({key}) = 'integer' THEN {key} END) FROM {}", quote(table));
    if let Some(probe) = crate::progress::current() {
        conn.progress_handler(4096, Some(move || probe.cancelled())).map_err(err)?;
    }
    let unique = conn.query_row(&sql, [], |r| r.get::<_, bool>(0));
    conn.progress_handler(0, None::<fn() -> bool>).map_err(err)?;
    unique.map_err(|e| match e.sqlite_error_code() {
        Some(rusqlite::ErrorCode::OperationInterrupted) => DataError::Cancelled,
        _ => err(e),
    })
}

fn is_view(conn: &Connection, table: &str) -> Result<bool> {
    conn.query_row("SELECT 1 FROM sqlite_master WHERE type = 'view' AND lower(name) = lower(?1)", [table], |_| Ok(()))
        .optional()
        .map_err(err)
        .map(|r| r.is_some())
}

/// How to fetch rows of `table` in a scan's order ([`RowOrder`]). Only "no such row" answers a
/// question here; a statement that fails fails the open, rather than picking an order unseen.
fn row_order(conn: &Connection, table: &str, has_pk: bool) -> rusqlite::Result<RowOrder> {
    // SQLite indexes a primary key that isn't the rowid itself; without a key, check for an
    // unshadowed rowid alias instead of assuming `rowid` is free.
    if has_pk && conn.query_row("SELECT 1 FROM pragma_index_list(?1) WHERE origin = 'pk'", [table], |_| Ok(())).optional()?.is_none() {
        return Ok(RowOrder::Key);
    }
    // A column takes a rowid's name from it; a table without rowids has none of them, and a query
    // naming one doesn't prepare (where it fails otherwise, the table is read by a scan: slower,
    // never out of order).
    for name in ["rowid", "_rowid_", "oid"] {
        let taken = "SELECT 1 FROM pragma_table_xinfo(?1) WHERE lower(name) = ?2";
        if conn.query_row(taken, [table, name], |_| Ok(())).optional()?.is_none()
            && conn.prepare(&format!("SELECT {name} FROM {}", quote(table))).is_ok()
        {
            return Ok(RowOrder::Rowid(name));
        }
    }
    Ok(RowOrder::Scan)
}

/// The rowids (named `rowid`) of the rows of `table` whose `key` is among `keys`.
fn rowids(conn: &Connection, table: &str, rowid: &str, key: &str, keys: &[i64]) -> rusqlite::Result<Vec<i64>> {
    let mut found = Vec::with_capacity(keys.len());
    for chunk in keys.chunks(CHUNK) {
        let marks = vec!["?"; chunk.len()].join(",");
        let mut st = conn.prepare(&format!("SELECT {rowid} FROM {table} WHERE {key} IN ({marks})"))?;
        for id in st.query_map(params_from_iter(chunk.iter()), |r| r.get(0))? {
            found.push(id?);
        }
    }
    Ok(found)
}

/// A file's device and inode, which tell it from another file put at its path since; `None`
/// where the system doesn't say them.
fn file_identity(path: &Path) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// WGS 84 as OGC WKT, the coordinate system GeoPackages are written in.
const WGS84_WKT: &str = "GEOGCS[\"WGS 84\",DATUM[\"WGS_1984\",SPHEROID[\"WGS 84\",6378137,298.257223563,AUTHORITY[\"EPSG\",\"7030\"]],AUTHORITY[\"EPSG\",\"6326\"]],PRIMEM[\"Greenwich\",0,AUTHORITY[\"EPSG\",\"8901\"]],UNIT[\"degree\",0.0174532925199433,AUTHORITY[\"EPSG\",\"9122\"]],AXIS[\"Latitude\",NORTH],AXIS[\"Longitude\",EAST],AUTHORITY[\"EPSG\",\"4326\"]]";

/// A geometry as a GeoPackage blob: the `GP` header (little-endian, WGS 84, an XY envelope) and
/// the WKB, with the heights and measures `zm` of its vertices. Points of a multipoint layer are
/// written as one-point multipoints. `extent` is the geometry's box.
fn blob(g: &crate::Geometry, zm: Option<&crate::Zm>, extent: &Extent, multi_points: bool, srs_id: i32) -> Vec<u8> {
    let g = match g {
        crate::Geometry::Point(c) if multi_points => &crate::Geometry::MultiPoint(vec![*c]),
        g => g,
    };
    header_blob(&wkb::encode_with(g, zm), extent, srs_id)
}

fn header_blob(wkb: &[u8], e: &Extent, srs_id: i32) -> Vec<u8> {
    let mut out = Vec::with_capacity(40 + wkb.len());
    out.extend_from_slice(b"GP");
    out.push(0);
    if e.is_empty() {
        // No coordinates: flagged empty, without an envelope.
        out.push(0b1_0001);
        out.extend_from_slice(&srs_id.to_le_bytes());
    } else {
        out.push(0b0000_0011);
        out.extend_from_slice(&srs_id.to_le_bytes());
        for v in [e.min_x, e.max_x, e.min_y, e.max_y] {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    out.extend_from_slice(wkb);
    out
}

/// Writes a dataset as a GeoPackage with one table (WGS 84, with an R-tree spatial index), or an
/// attributes table for a dataset without geometry. The destination must be new: an existing
/// GeoPackage may contain other tables. The file is built beside `path` and installed without
/// replacing anything, so a failed write leaves existing data untouched.
pub fn write(ds: &crate::Dataset, path: &Path) -> Result<()> {
    write_in(ds, path, Crs::LonLat)
}

/// Writes a dataset whose geometry is in `crs`'s coordinates as a new GeoPackage in that system.
/// Existing destinations are refused, as with [`write`].
pub fn write_in(ds: &crate::Dataset, path: &Path, crs: Crs) -> Result<()> {
    write_table_in(ds, path, crs, &GpkgTable::default()).map(|_| ())
}

/// As [`write_in`], the table placed as `target` says: in a new file, or added to (or replacing
/// a table of) the GeoPackage at `path` when it exists, its other tables left as they were.
pub fn write_table_in(ds: &crate::Dataset, path: &Path, crs: Crs, target: &GpkgTable) -> Result<GpkgWritten> {
    let name = target.name.as_deref().unwrap_or(&ds.name);
    let pinned = pinned_time()?;
    let crs = &FileCrs::of(ds, crs);
    if let Some(replace) = into_existing(path, target)? {
        return add::write_features(path, name, table_kind(ds), &ds.fields, crs, replace, pinned, &mut |put| {
            ds.features.visit_row_chunks(put)
        });
    }
    check_new_destination(path)?;
    let tmp = temp_database_beside(path)?;
    let conn = Connection::open(&tmp).map_err(err)?;
    let table = build(&conn, ds, name, crs, pinned)?;
    install(conn, tmp, path)?;
    Ok(GpkgWritten { table, replaced: false, dependents: Vec::new(), declaration_changes: Default::default(), dropped: Default::default() })
}

/// The kind of geometry a GeoPackage table of `ds` is made for: its type or, for a layer that
/// declares none but carries geometry, its first geometry's (as a streamed export takes it), so
/// that geometry isn't dropped for want of a column. A layer holding other kinds as well gets a
/// GEOMETRY column, which holds any kind ([`Redo::Mixed`]).
fn table_kind(ds: &crate::Dataset) -> GeometryType {
    match ds.geometry_type {
        GeometryType::None => ds.features.rows().find_map(crate::RowRef::kind).unwrap_or(GeometryType::None),
        t => t,
    }
}

/// Whether a table made for geometry of `kind` can't hold `f`'s in a column of that type, so it
/// needs a GEOMETRY column: a feature of another kind (a mixed layer's, as a GeoJSON of points
/// and polygons is). One without geometry fits any table.
fn other_kind(f: crate::RowRef<'_>, kind: GeometryType) -> bool {
    kind != GeometryType::None && f.kind().is_some_and(|k| k != kind)
}

/// Whether an export goes into the existing GeoPackage at `path` (anything there, which opening
/// it as one then checks) and, if so, whether it replaces a table: `None` for a new file. A
/// table is added to a new file when there is none; one can't be replaced in a file not there.
fn into_existing(path: &Path, target: &GpkgTable) -> Result<Option<bool>> {
    let exists = std::fs::symlink_metadata(path).is_ok();
    match target.mode {
        GpkgMode::NewFile => Ok(None),
        GpkgMode::AddTable => Ok(exists.then_some(false)),
        GpkgMode::ReplaceTable if exists => Ok(Some(true)),
        GpkgMode::ReplaceTable => Err(DataError::Format(format!("{}: no GeoPackage there to replace a table in", path.display()))),
    }
}

/// As [`write_table_in`], for a layer `name` of `geometry_type` with `fields`: the features `feed`
/// hands to the function it is given, a run at a time, already in `crs`'s coordinates, so a
/// whole layer needn't be held. A point layer's table type, whether the column holds any kind
/// (a feature of another kind than `geometry_type`) and whether ids are kept are chosen from the
/// features so far; should a later one contradict that choice, the export starts again with it
/// settled (feeding the features again), giving the file [`write_in`] would.
pub(crate) fn write_features_in(
    name: &str,
    geometry_type: GeometryType,
    fields: &[Field],
    path: &Path,
    crs: &FileCrs,
    target: &GpkgTable,
    feed: &mut dyn FnMut(&mut dyn FnMut(&[crate::Feature]) -> Result<()>) -> Result<()>,
) -> Result<GpkgWritten> {
    let name = target.name.as_deref().unwrap_or(name);
    let pinned = pinned_time()?;
    if let Some(replace) = into_existing(path, target)? {
        return add::write_features(path, name, geometry_type, fields, crs, replace, pinned, feed);
    }
    check_new_destination(path)?;
    let (mut multi_points, mut mixed, mut keep_ids) = (None, false, true);
    let mut keys = key_fields(geometry_type, fields);
    // Each choice changes at most once, and each field is tried as the key once.
    for _ in 0..4 + MAX_KEY_FIELDS {
        let tmp = temp_database_beside(path)?;
        let conn = Connection::open(&tmp).map_err(err)?;
        let mut make = |multi, mixed, first: &[crate::Feature]| {
            let first: Vec<crate::RowRef<'_>> = first.iter().take(PAGE_SAMPLE).map(crate::Feature::as_row).collect();
            create(&conn, name, geometry_type, fields, keys.first().copied(), crs, multi, mixed, &first)
        };
        match fill(&conn, multi_points, mixed, keep_ids, &mut make, feed)? {
            Err(Redo::MultiPoints) => multi_points = Some(true),
            Err(Redo::Mixed) => mixed = true,
            Err(Redo::Renumber) => keep_ids = false,
            Err(Redo::OwnKey) => drop(keys.drain(..1)),
            Ok((layout, held)) => {
                finish(&conn, &layout, &held, pinned)?;
                install(conn, tmp, path)?;
                return Ok(GpkgWritten {
                    table: layout.table,
                    replaced: false,
                    dependents: Vec::new(),
                    declaration_changes: Default::default(),
                    dropped: Default::default(),
                });
            }
        }
    }
    Err(DataError::Format("GeoPackage: the export didn't settle on a table".into()))
}

/// Feeds the features into the table `make` creates on `conn`, made once the first run shows
/// whether a point layer holds multipoints (unless `multi_points` already says), its column one
/// for any kind of geometry when `mixed`: the table and what went in, or what the
/// export must start again for. With `keep_ids` each feature keeps its id.
fn fill(
    conn: &Connection,
    multi_points: Option<bool>,
    mixed: bool,
    keep_ids: bool,
    make: &mut dyn FnMut(bool, bool, &[crate::Feature]) -> Result<Layout>,
    feed: &mut dyn FnMut(&mut dyn FnMut(&[crate::Feature]) -> Result<()>) -> Result<()>,
) -> Result<std::result::Result<(Layout, Held), Redo>> {
    let (mut layout, mut held, mut redo) = (None, Held::default(), None);
    let mut boxes = Vec::new();
    let fed = feed(&mut |features| {
        // An empty run (a chunk a definition query emptied) says nothing about the rows to come:
        // the table, its page size and whether it holds multipoints wait for the first run with
        // rows. Without any, the end of the feed makes it.
        if layout.is_none() && features.is_empty() {
            return Ok(());
        }
        if layout.is_none() {
            let multi = multi_points.unwrap_or_else(|| features.iter().any(|f| f.as_row().is_multi_point()));
            layout = Some(make(multi, mixed, features)?);
        }
        let Some(l) = layout.as_ref() else { return Err(DataError::Format("GeoPackage: no table to write".into())) };
        redo = insert(conn, l, features.iter().map(crate::Feature::as_row), keep_ids, &mut boxes, &mut held)?;
        match redo {
            // Stops the traversal; the export starts again.
            Some(_) => Err(DataError::Format("GeoPackage: starting again".into())),
            None => Ok(()),
        }
    });
    match (fed, redo) {
        (_, Some(r)) => Ok(Err(r)),
        (Err(e), None) => Err(e),
        (Ok(()), None) => {
            let layout = match layout {
                Some(l) => l,
                None => make(multi_points.unwrap_or(false), mixed, &[])?,
            };
            fill_index(conn, &layout, &mut boxes)?;
            Ok(Ok((layout, held)))
        }
    }
}

/// A new temporary file beside `path`, removed unless [`install`]ed.
fn temp_database_beside(path: &Path) -> Result<tempfile::TempPath> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    // Drop the file handle before SQLite opens it, including on Windows. TempPath cleans up on
    // every error, and persist_noclobber refuses files created after the check above as well.
    let mut builder = tempfile::Builder::new();
    builder.prefix(".rustgis-gpkg-").suffix(".tmp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Match ordinary exports: request 0666 and let the user's umask restrict it.
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    Ok(builder.tempfile_in(parent)?.into_temp_path())
}

/// Closes a built database and moves it to `path`, which must still be new.
fn install(conn: Connection, tmp: tempfile::TempPath, path: &Path) -> Result<()> {
    conn.close().map_err(|(_, e)| err(e))?;
    // Built without syncing (fast); synced once before installation. Windows needs a write handle.
    std::fs::OpenOptions::new().write(true).open(&tmp)?.sync_all()?;
    // A cancel that came while it was built leaves no file (the temporary one is removed). This
    // is the last look: persisting commits the file, and a Cancel after it finds it written.
    crate::progress::check()?;
    // Refuse journals that appeared during the build; persistence also closes the file race.
    check_new_destination(path)?;
    tmp.persist_noclobber(path).map_err(|e| destination_error(path, e.error))?;
    Ok(())
}

/// Refuses existing files, including dangling symlinks and journals left without their database.
fn check_new_destination(path: &Path) -> Result<()> {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut entry = path.as_os_str().to_owned();
        entry.push(suffix);
        match std::fs::symlink_metadata(Path::new(&entry)) {
            Ok(_) => return Err(destination_error(path, std::io::ErrorKind::AlreadyExists.into())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

fn destination_error(path: &Path, error: std::io::Error) -> DataError {
    if error.kind() == std::io::ErrorKind::AlreadyExists {
        std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!(
                "GeoPackage export cannot replace {} or its SQLite journals. Choose a new filename to preserve existing data.",
                path.display()
            ),
        )
        .into()
    } else {
        error.into()
    }
}

/// Builds a whole layer's GeoPackage on `conn`, its table `name` chosen from all its features;
/// returns the table's name as written.
fn build(conn: &Connection, ds: &crate::Dataset, name: &str, crs: &FileCrs, pinned: Option<i64>) -> Result<String> {
    let multi_points = ds.features.rows().any(crate::RowRef::is_multi_point);
    let kind = table_kind(ds);
    let mixed = ds.features.rows().any(|f| other_kind(f, kind));
    let first: Vec<crate::RowRef<'_>> = ds.features.rows().take(PAGE_SAMPLE).collect();
    let own = |k: usize| -> Result<bool> {
        let mut seen = std::collections::HashSet::new();
        for (n, f) in ds.features.rows().enumerate() {
            if n % KEY_CHECK_EVERY == 0 {
                crate::progress::check()?;
            }
            if !key_value(f, k).is_some_and(|v| seen.insert(v)) {
                return Ok(false);
            }
        }
        Ok(true)
    };
    let mut key = None;
    for k in key_fields(kind, &ds.fields) {
        if own(k)? {
            key = Some(k);
            break;
        }
    }
    let layout = create(conn, name, kind, &ds.fields, key, crs, multi_points, mixed, &first)?;
    // Feature ids are kept when they are unique and fit; otherwise SQLite numbers the rows.
    let mut seen = std::collections::HashSet::new();
    let keep_ids = key.is_some() || ds.features.rows().all(|f| i64::try_from(f.id()).is_ok() && seen.insert(f.id()));
    // The table is made for the whole layer, so nothing should need doing again; should a
    // feature not fit after all, the export fails rather than leave it out.
    let (mut boxes, mut held) = (Vec::new(), Held::default());
    if insert(conn, &layout, ds.features.rows(), keep_ids, &mut boxes, &mut held)?.is_some() {
        return Err(DataError::Format("GeoPackage: a feature doesn't fit the table chosen for the layer".into()));
    }
    fill_index(conn, &layout, &mut boxes)?;
    finish(conn, &layout, &held, pinned)?;
    Ok(layout.table)
}

/// What the rows written to a feature table hold: what its records say of it.
#[derive(Default)]
struct Held {
    extent: Extent,
    /// Rows with a geometry, and how many of those have heights and measures.
    geometries: u64,
    z: u64,
    m: u64,
}

impl Held {
    fn add(&mut self, f: crate::RowRef<'_>, zm: Option<&crate::Zm>, extent: &Extent) {
        self.extent = self.extent.union(extent);
        self.geometries += u64::from(f.has_geometry());
        self.z += u64::from(zm.is_some_and(|zm| zm.z().is_some()));
        self.m += u64::from(zm.is_some_and(|zm| zm.m().is_some()));
    }

    /// The `z` and `m` of `gpkg_geometry_columns`: 0 when no geometry has them, 1 when every one
    /// does, 2 when some do.
    fn declared(&self) -> [i64; 2] {
        [self.z, self.m].map(|n| match n {
            0 => 0,
            n if n == self.geometries => 1,
            _ => 2,
        })
    }
}

/// A feature table being written: its names, and what its rows hold.
struct Layout {
    table: String,
    geom: String,
    columns: Vec<String>,
    fields: Vec<Field>,
    /// The field that is the table's key ([`key_fields`]); without one the key is a column of its own.
    key: Option<usize>,
    has_geom: bool,
    multi_points: bool,
    /// The kind of geometry the table is made for, and whether its column holds any kind.
    kind: GeometryType,
    mixed: bool,
    geom_type: &'static str,
    srs_id: i32,
    /// The table, geometry and id column, and spatial index, quoted for SQL.
    table_q: String,
    geom_q: String,
    fid_q: String,
    rtree_q: String,
}

/// The GeoPackage's own tables, as a new file has them.
const METADATA: &str = "CREATE TABLE gpkg_spatial_ref_sys (srs_name TEXT NOT NULL, srs_id INTEGER PRIMARY KEY, organization TEXT NOT NULL,
        organization_coordsys_id INTEGER NOT NULL, definition TEXT NOT NULL, description TEXT);
    CREATE TABLE gpkg_contents (table_name TEXT NOT NULL PRIMARY KEY, data_type TEXT NOT NULL, identifier TEXT UNIQUE,
        description TEXT DEFAULT '', last_change DATETIME NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
        min_x DOUBLE, min_y DOUBLE, max_x DOUBLE, max_y DOUBLE, srs_id INTEGER,
        CONSTRAINT fk_gc_r_srs_id FOREIGN KEY (srs_id) REFERENCES gpkg_spatial_ref_sys(srs_id));";

/// The tables a GeoPackage holding a feature table with a spatial index needs beyond
/// [`METADATA`], made where missing (an existing GeoPackage may have only attribute tables).
const FEATURE_METADATA: &str = "CREATE TABLE IF NOT EXISTS gpkg_geometry_columns (table_name TEXT NOT NULL, column_name TEXT NOT NULL,
        geometry_type_name TEXT NOT NULL, srs_id INTEGER NOT NULL, z TINYINT NOT NULL, m TINYINT NOT NULL,
        CONSTRAINT pk_geom_cols PRIMARY KEY (table_name, column_name),
        CONSTRAINT uk_gc_table_name UNIQUE (table_name),
        CONSTRAINT fk_gc_tn FOREIGN KEY (table_name) REFERENCES gpkg_contents(table_name),
        CONSTRAINT fk_gc_srs FOREIGN KEY (srs_id) REFERENCES gpkg_spatial_ref_sys (srs_id));
    CREATE TABLE IF NOT EXISTS gpkg_extensions (table_name TEXT, column_name TEXT, extension_name TEXT NOT NULL,
        definition TEXT NOT NULL, scope TEXT NOT NULL, CONSTRAINT ge_tce UNIQUE (table_name, column_name, extension_name));";

/// SQLite's own page size.
const PAGE: usize = 4096;
/// The page size a new file gets instead when its rows fill such pages much better.
const WIDE_PAGE: usize = 16 * 1024;
/// How many of a layer's first features [`page_size`] looks at.
const PAGE_SAMPLE: usize = 1000;
/// About how many pages a new file holds besides its feature table's, nearly empty at any size.
const OTHER_PAGES: usize = 16;

/// The page size for a new file whose first features are `first`, `None` for SQLite's own
/// [`PAGE`]: [`WIDE_PAGE`] when such pages would hold the rows of the first [`PAGE_SAMPLE`]
/// features, counting what the other tables' pages grow by, in less than nine tenths of the
/// space. A row of about 2 KiB (a polygon of 130 places) takes a 4 KiB page to itself and leaves
/// half of it empty. A streamed export looks at its first run, so it chooses as a whole one does
/// unless that run holds only some of those features.
fn page_size(fields: &[Field], first: &[crate::RowRef<'_>]) -> Option<usize> {
    let rows: Vec<usize> = first
        .iter()
        .take(PAGE_SAMPLE)
        .map(|f| {
            // The geometry with its blob header, and about what each value takes.
            let geometry = f.geometry().map_or(0, |g| 40 + wkb::wkb_size(&g, f.zm().as_deref()));
            let values = f.values().take(fields.len()).map(|v| match v {
                crate::ValueRef::Null => 1,
                crate::ValueRef::Text(s) => 2 + s.len(),
                _ => 9,
            });
            geometry.saturating_add(values.sum())
        })
        .collect();
    let wide = table_bytes(&rows, WIDE_PAGE).saturating_add(OTHER_PAGES * (WIDE_PAGE - PAGE));
    (wide.saturating_mul(10) < table_bytes(&rows, PAGE).saturating_mul(9)).then_some(WIDE_PAGE)
}

/// The bytes a table takes in pages of `page` bytes for rows of these sizes, added in order, as
/// SQLite's file format lays them out: a row goes on the last leaf page or starts the next, and
/// one too big for a page keeps its start there and the rest on overflow pages of its own.
fn table_bytes(rows: &[usize], page: usize) -> usize {
    // The most of a row a leaf page holds, and the least it keeps of one that overflows.
    let (most, least) = (page - 35, (page - 12) * 32 / 255 - 23);
    let (mut pages, mut used) = (1usize, 0usize);
    for &row in rows {
        let mut here = row;
        if row > most {
            let rest = least + (row - least) % (page - 4);
            here = if rest <= most { rest } else { least };
            pages = pages.saturating_add((row - here).div_ceil(page - 4));
        }
        // With it, its place in the page's list, its length, its id and where it overflows to.
        let cell = here + 12;
        if used + cell > page - 8 {
            pages = pages.saturating_add(1);
            used = 0;
        }
        used += cell;
    }
    pages.saturating_mul(page)
}

/// Creates the GeoPackage's tables and the empty feature table (and its spatial index) for a
/// layer, in a transaction [`finish`] commits, in pages sized for its `first` features
/// ([`page_size`]). A point layer holding any multipoint is a MULTIPOINT table, whose single
/// points [`insert`] writes as one-point multipoints; a `mixed` layer's is a GEOMETRY table.
fn create(
    conn: &Connection,
    name: &str,
    geometry_type: GeometryType,
    fields: &[Field],
    key: Option<usize>,
    crs: &FileCrs,
    multi_points: bool,
    mixed: bool,
    first: &[crate::RowRef<'_>],
) -> Result<Layout> {
    // An EPSG system by its code; a custom one numbered as GDAL numbers them.
    let srs_id = match crs.epsg() {
        0 => 100_000,
        c => i32::from(c),
    };
    let layout = plan(name, geometry_type, fields, key, multi_points, mixed, srs_id);
    // The page size goes first: it can't change once anything is written.
    let page = page_size(fields, first).map_or_else(String::new, |p| format!("PRAGMA page_size = {p};"));
    // The page cache a read takes, not SQLite's 2 MB: with less, filling the spatial index
    // ([`fill_index`]) writes its nodes out to the file and reads them back again and again.
    // It changes no byte of the file.
    conn.execute_batch(&format!(
        "{page} PRAGMA cache_size = -{PAGE_CACHE_KIB}; PRAGMA journal_mode = OFF; PRAGMA synchronous = OFF;
        PRAGMA application_id = 1196444487; PRAGMA user_version = 10400;
        {METADATA} {FEATURE_METADATA} BEGIN;"
    ))
    .map_err(err)?;
    create_table(conn, &layout)?;
    conn.execute(
        "INSERT INTO gpkg_spatial_ref_sys VALUES
            ('Undefined cartesian SRS', -1, 'NONE', -1, 'undefined', 'undefined cartesian coordinate reference system'),
            ('Undefined geographic SRS', 0, 'NONE', 0, 'undefined', 'undefined geographic coordinate reference system'),
            ('WGS 84 geodetic', 4326, 'EPSG', 4326, ?1, 'longitude/latitude coordinates in decimal degrees on the WGS 84 spheroid')",
        [WGS84_WKT],
    )
    .map_err(err)?;
    if srs_id != 4326 {
        // GeoPackage readers take an EPSG system by its code; a custom one has only its WKT
        // (`undefined` when it has none).
        let org = if crs.epsg() > 0 { "EPSG" } else { "NONE" };
        let wkt = crs.wkt();
        conn.execute(
            "INSERT INTO gpkg_spatial_ref_sys VALUES (?1, ?2, ?3, ?2, ?4, '')",
            rusqlite::params![crs.label(), srs_id, org, wkt.as_deref().unwrap_or("undefined")],
        )
        .map_err(err)?;
    }
    Ok(layout)
}

/// The names a layer's feature table is written with, in spatial reference system `srs_id`: the
/// table named for the layer (not a reserved name, never empty), its id and geometry columns
/// clear of its fields, and its fields' columns unique without regard to case. A `mixed` layer's
/// geometry column is GEOMETRY, which holds every kind, its features written as they are. The field
/// `key`, when given, is the id column.
fn plan(
    name: &str,
    geometry_type: GeometryType,
    fields: &[Field],
    key: Option<usize>,
    multi_points: bool,
    mixed: bool,
    srs_id: i32,
) -> Layout {
    let mut table: String = name.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_string();
    if table.is_empty() {
        table = "layer".into();
    }
    if table.to_ascii_lowercase().starts_with("gpkg_")
        || table.to_ascii_lowercase().starts_with("sqlite_")
        || table.to_ascii_lowercase().starts_with("rtree_")
    {
        table = format!("layer_{table}");
    }
    let has_geom = geometry_type != GeometryType::None;
    let (fid, geom) = (crate::io::free_column_name(fields, "fid"), crate::io::free_column_name(fields, "geom"));
    let columns = crate::io::geopackage_columns(fields);
    let fid = key.and_then(|k| columns.get(k)).cloned().unwrap_or(fid);
    let mixed = mixed && has_geom;
    // A GEOMETRY column holds single points as they are.
    let multi_points = multi_points && !mixed;
    let geom_type = match geometry_type {
        _ if mixed => "GEOMETRY",
        GeometryType::Point if multi_points => "MULTIPOINT",
        GeometryType::Point => "POINT",
        GeometryType::Polyline => "MULTILINESTRING",
        GeometryType::Polygon => "MULTIPOLYGON",
        GeometryType::None => "",
    };
    let (t, g, i) = (quote(&table), quote(&geom), quote(&fid));
    let rt = quote(&format!("rtree_{table}_{geom}"));
    Layout {
        table,
        geom,
        columns,
        fields: fields.to_vec(),
        key,
        has_geom,
        multi_points,
        kind: geometry_type,
        mixed,
        geom_type,
        srs_id,
        table_q: t,
        geom_q: g,
        fid_q: i,
        rtree_q: rt,
    }
}

/// How many rows are checked for a key of their own between looks at Cancel.
const KEY_CHECK_EVERY: usize = 8192;

/// The most fields tried as a table's key ([`key_fields`]), as each may start an export again.
const MAX_KEY_FIELDS: usize = 3;

/// The fields a standalone table's key can be written from, in the order they are tried: a whole-number
/// field named `fid`, the name GDAL gives a key, as GDAL writes it, then those named `fid_1`,
/// `fid_2` and so on, the key (the first such name free) an earlier export wrote beside a `fid` that couldn't be it, so that exporting such a
/// table again adds no other. Each row must hold a value of its own in it ([`Redo::OwnKey`]);
/// otherwise it is a column like any other, beside a new key. A feature table's key isn't read back
/// as a field, so a layer's `fid` field stays a column.
fn key_fields(geometry_type: GeometryType, fields: &[Field]) -> Vec<usize> {
    if geometry_type != GeometryType::None {
        return Vec::new();
    }
    let whole = || fields.iter().enumerate().filter(|(_, f)| f.ty == FieldType::Integer);
    let fid = whole().filter(|(_, f)| f.name.eq_ignore_ascii_case("fid"));
    let later = whole().filter(|(_, f)| {
        let number = f.name.get(..4).filter(|start| start.eq_ignore_ascii_case("fid_")).and_then(|_| f.name.get(4..));
        number.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    });
    fid.chain(later).map(|(k, _)| k).take(MAX_KEY_FIELDS).collect()
}

/// 2^63, past the largest key.
const TWO_TO_63: f64 = 9_223_372_036_854_775_808.0;

/// The key the field `k` gives row `f`; `None` when it holds no whole number.
fn key_value(f: crate::RowRef<'_>, k: usize) -> Option<i64> {
    match sql_value(f.value(k), FieldType::Integer) {
        rusqlite::types::Value::Integer(id) => Some(id),
        // A whole number held as a float, within what a key holds.
        rusqlite::types::Value::Real(x) if x.fract() == 0.0 && (-TWO_TO_63..TWO_TO_63).contains(&x) => Some(x as i64),
        _ => None,
    }
}

/// Creates the empty feature table [`plan`] named, and its spatial index.
fn create_table(conn: &Connection, layout: &Layout) -> Result<()> {
    let Layout { columns, fields, has_geom, geom_type, table_q: t, geom_q: g, fid_q: i, rtree_q: rt, key, .. } = layout;
    let id_column = format!("{i} INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL");
    let mut cols = if key.is_none() { vec![id_column.clone()] } else { Vec::new() };
    if *has_geom {
        cols.push(format!("{g} {geom_type}"));
    }
    for (k, (f, col)) in fields.iter().zip(columns).enumerate() {
        if *key == Some(k) {
            cols.push(id_column.clone());
            continue;
        }
        let ty = match f.ty {
            FieldType::Integer => "INTEGER",
            FieldType::Double => "REAL",
            FieldType::Boolean => "BOOLEAN",
            FieldType::Text => "TEXT",
            FieldType::Date => "DATE",
            FieldType::DateTime => "DATETIME",
        };
        cols.push(format!("{} {ty}", quote(col)));
    }
    let mut sql = format!("CREATE TABLE {t} ({});", cols.join(", "));
    if *has_geom {
        sql.push_str(&format!("CREATE VIRTUAL TABLE {rt} USING rtree(id, minx, maxx, miny, maxy);"));
    }
    conn.execute_batch(&sql).map_err(err)
}

/// What a streamed export found it must start again for, having chosen from the features so far.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Redo {
    /// A multipoint in a POINT table: the table is MULTIPOINT.
    MultiPoints,
    /// Geometry of another kind than the table's: its column is GEOMETRY, holding every kind.
    Mixed,
    /// An id that doesn't fit or is taken: SQLite numbers every row.
    Renumber,
    /// A row whose key field has no whole number, or one that is taken: the key is a new column.
    OwnKey,
}

/// Inserts features into the table [`create`] made, adds them to `held`, and
/// puts the box of each one with a place in `boxes` for [`fill_index`] to load, loading them
/// whenever [`INDEX_BATCH`] are waiting; the caller loads the rest at the end. With `keep_ids`
/// each keeps its id; otherwise SQLite numbers it. A table with a key field takes the id from it.
/// Stops at the first feature the table as made
/// can't hold as the whole layer would have it (a multipoint in a POINT table, geometry of
/// another kind, an id that doesn't fit or is taken), saying what to [`Redo`].
fn insert<'a>(
    conn: &Connection,
    layout: &Layout,
    features: impl IntoIterator<Item = crate::RowRef<'a>>,
    keep_ids: bool,
    boxes: &mut Vec<IndexBox>,
    held: &mut Held,
) -> Result<Option<Redo>> {
    use rusqlite::types::Value as Sql;
    let Layout { columns, fields, key, has_geom, multi_points, srs_id, table_q: t, geom_q: g, fid_q: i, .. } = layout;
    let key = *key;
    let (has_geom, multi_points, srs_id) = (*has_geom, *multi_points, *srs_id);
    let names: Vec<String> = std::iter::once(i.clone())
        .chain(has_geom.then(|| g.clone()))
        .chain(columns.iter().enumerate().filter(|(k, _)| key != Some(*k)).map(|(_, c)| quote(c)))
        .collect();
    let marks = vec!["?"; names.len()].join(", ");
    let mut st = conn.prepare_cached(&format!("INSERT INTO {t} ({}) VALUES ({marks})", names.join(", "))).map_err(err)?;
    // The spatial index is filled after the rows ([`fill_index`]); its triggers (which call
    // functions only GeoPackage software defines) are created after that.
    for f in features {
        crate::progress::step(1)?;
        if has_geom && !layout.mixed && other_kind(f, layout.kind) {
            return Ok(Some(Redo::Mixed));
        }
        if has_geom && !multi_points && f.is_multi_point() && layout.geom_type == "POINT" {
            return Ok(Some(Redo::MultiPoints));
        }
        let id = if let Some(k) = key {
            match key_value(f, k) {
                Some(id) => Sql::Integer(id),
                None => return Ok(Some(Redo::OwnKey)),
            }
        } else if keep_ids {
            match i64::try_from(f.id()) {
                Ok(id) => Sql::Integer(id),
                Err(_) => return Ok(Some(Redo::Renumber)),
            }
        } else {
            Sql::Null
        };
        let mut row: Vec<Sql> = Vec::with_capacity(names.len());
        row.push(id);
        // The geometry's box, for its blob, the table's extent and the index.
        let (geometry, e) = (f.geometry(), f.extent());
        // A list with no value in it isn't written: read back as none, it would leave the table
        // needing what the row lacks.
        let zm = f.zm();
        let zm = zm.as_deref().map(crate::Zm::valued).transpose().map_err(|_| wkb::no_memory_for_zm())?.flatten();
        held.add(f, zm.as_deref(), &e);
        if has_geom {
            row.push(geometry.as_deref().map(|x| Sql::Blob(blob(x, zm.as_deref(), &e, multi_points, srs_id))).unwrap_or(Sql::Null));
        }
        for (k, fd) in fields.iter().enumerate().filter(|(k, _)| key != Some(*k)) {
            row.push(sql_value(f.value(k), fd.ty));
        }
        match st.execute(params_from_iter(row)) {
            Ok(_) => {}
            // The id is taken: the table's only key.
            Err(rusqlite::Error::SqliteFailure(e, _))
                if (keep_ids || key.is_some()) && e.extended_code.get() == rusqlite::ffi::SQLITE_CONSTRAINT_PRIMARYKEY =>
            {
                return Ok(Some(if key.is_some() { Redo::OwnKey } else { Redo::Renumber }));
            }
            Err(e) => return Err(err(e)),
        }
        if has_geom && !e.is_empty() {
            boxes.push(IndexBox { key: 0, id: conn.last_insert_rowid(), bounds: [e.min_x, e.max_x, e.min_y, e.max_y] });
            // Loaded the moment a batch fills, so `boxes` never grows past one batch and a
            // streamed export batches exactly as a whole-layer one does.
            if boxes.len() == INDEX_BATCH {
                fill_index(conn, layout, boxes)?;
            }
        }
    }
    Ok(None)
}

/// A feature's box waiting to go into the spatial index, with its place along the Hilbert curve
/// (`key`, 0 until [`fill_index`] works it out from the whole batch's extent).
/// It holds 48 bytes per feature that has a place, until [`fill_index`] loads it.
struct IndexBox {
    key: u64,
    id: i64,
    /// `[min_x, max_x, min_y, max_y]`, the order of the index's columns.
    bounds: [f64; 4],
}

/// How many boxes [`fill_index`] loads between looks at Cancel.
const INDEX_CHECK_EVERY: usize = 8192;

/// How many boxes an export keeps before it loads them (96 MB at 48 bytes each), so a layer of
/// any size needs no more; a layer of fewer features is loaded in one go at the end.
/// Each load is in Hilbert order within itself.
/// (1,000 in this crate's tests, so they reach a second load.)
const INDEX_BATCH: usize = if cfg!(test) { 1000 } else { 1 << 21 };

/// Fills the table's spatial index with `boxes`, one entry for each, in Hilbert order of their
/// centres. SQLite's R-tree picks a leaf for each entry by walking down from the root, which costs
/// far more when consecutive entries lie all over the map than when neighbours arrive together.
/// Ties fall back to the row id, so the same layer gives the same file each time. Empties `boxes`.
/// Looks at Cancel as it goes, but not within one SQLite insert, nor while it works out the
/// Hilbert places and sorts them (one pass and one sort over at most [`INDEX_BATCH`] boxes).
fn fill_index(conn: &Connection, layout: &Layout, boxes: &mut Vec<IndexBox>) -> Result<()> {
    if !layout.has_geom || boxes.is_empty() {
        return Ok(());
    }
    let mut grid = crate::hilbert::Grid::EMPTY;
    for b in boxes.iter() {
        let [x0, x1, y0, y1] = b.bounds;
        grid.add((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    }
    for b in boxes.iter_mut() {
        let [x0, x1, y0, y1] = b.bounds;
        b.key = grid.key((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    }
    crate::progress::check()?;
    boxes.sort_unstable_by_key(|b| (b.key, b.id));
    let mut index = conn.prepare_cached(&format!("INSERT INTO {} VALUES (?1, ?2, ?3, ?4, ?5)", layout.rtree_q)).map_err(err)?;
    for (n, b) in boxes.iter().enumerate() {
        if n % INDEX_CHECK_EVERY == 0 {
            crate::progress::check()?;
        }
        let [min_x, max_x, min_y, max_y] = b.bounds;
        index.execute(rusqlite::params![b.id, min_x, max_x, min_y, max_y]).map_err(err)?;
    }
    boxes.clear();
    Ok(())
}

/// [`register`]s the table, in a new file, and commits.
fn finish(conn: &Connection, layout: &Layout, held: &Held, pinned: Option<i64>) -> Result<()> {
    register(conn, layout, held, pinned, None)?;
    conn.execute_batch("COMMIT;").map_err(err)
}

/// Records the table in the GeoPackage's contents with what it `held` (identified by its table
/// name, numbered if another table already has that identifier) and adds the triggers that keep its
/// spatial index in step with edits. Its `last_change` is the `pinned` time ([`pinned_time`]) or
/// now, and past the `last_change` of the table it `replaced`, if any.
fn register(conn: &Connection, layout: &Layout, held: &Held, pinned: Option<i64>, replaced: Option<&str>) -> Result<()> {
    let Layout { table, geom, has_geom, geom_type, srs_id, table_q: t, geom_q: g, fid_q: i, rtree_q: rt, .. } = layout;
    let (has_geom, srs_id) = (*has_geom, *srs_id);
    let e = held.extent;
    let bounds: [Option<f64>; 4] = if e.is_empty() { [None; 4] } else { [Some(e.min_x), Some(e.min_y), Some(e.max_x), Some(e.max_y)] };
    let srs: Option<i64> = has_geom.then_some(i64::from(srs_id));
    // The table's name, numbered when another table of an existing GeoPackage has it as its
    // (unique) identifier.
    let mut identifier = table.clone();
    for i in 2.. {
        let taken: bool = conn
            .query_row("SELECT EXISTS (SELECT 1 FROM gpkg_contents WHERE identifier = ?1)", [&identifier], |r| r.get(0))
            .map_err(err)?;
        if !taken {
            break;
        }
        identifier = format!("{table}_{i}");
    }
    // The time of the export, or the pinned one; a replaced table's always moves past the one it
    // replaces, since saving edits takes an unchanged `last_change` for an unchanged table.
    let last_change: String = conn
        .query_row(
            "SELECT CASE WHEN julianday(?2) >= julianday(t) THEN strftime('%Y-%m-%dT%H:%M:%fZ', ?2, '+0.001 seconds') ELSE t END
             FROM (SELECT COALESCE(strftime('%Y-%m-%dT%H:%M:%fZ', ?1, 'unixepoch'), strftime('%Y-%m-%dT%H:%M:%fZ', 'now')) AS t)",
            rusqlite::params![pinned, replaced],
            |r| r.get(0),
        )
        .map_err(err)?;
    conn.execute(
        "INSERT INTO gpkg_contents (table_name, data_type, identifier, last_change, min_x, min_y, max_x, max_y, srs_id)
            VALUES (?1, ?2, ?3, ?9, ?4, ?5, ?6, ?7, ?8)",
        rusqlite::params![
            table,
            if has_geom { "features" } else { "attributes" },
            identifier,
            bounds[0],
            bounds[1],
            bounds[2],
            bounds[3],
            srs,
            last_change
        ],
    )
    .map_err(err)?;
    if has_geom {
        let [z, m] = held.declared();
        conn.execute(
            "INSERT INTO gpkg_geometry_columns (table_name, column_name, geometry_type_name, srs_id, z, m) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![table, geom, geom_type, srs_id, z, m],
        )
        .map_err(err)?;
        // The GeoPackage 1.4 triggers that keep the index in step with edits.
        let trig = |s: &str| quote(&format!("rtree_{table}_{geom}_{s}"));
        conn.execute_batch(&format!(
            "CREATE TRIGGER {ins} AFTER INSERT ON {t} WHEN (new.{g} NOT NULL AND NOT ST_IsEmpty(NEW.{g}))
            BEGIN INSERT OR REPLACE INTO {rt} VALUES (NEW.{i}, ST_MinX(NEW.{g}), ST_MaxX(NEW.{g}), ST_MinY(NEW.{g}), ST_MaxY(NEW.{g})); END;
            CREATE TRIGGER {u6} AFTER UPDATE OF {g} ON {t} WHEN OLD.{i} = NEW.{i}
                AND (NEW.{g} NOTNULL AND NOT ST_IsEmpty(NEW.{g})) AND (OLD.{g} NOTNULL AND NOT ST_IsEmpty(OLD.{g}))
            BEGIN UPDATE {rt} SET minx = ST_MinX(NEW.{g}), maxx = ST_MaxX(NEW.{g}), miny = ST_MinY(NEW.{g}), maxy = ST_MaxY(NEW.{g})
                WHERE id = NEW.{i}; END;
            CREATE TRIGGER {u7} AFTER UPDATE OF {g} ON {t} WHEN OLD.{i} = NEW.{i}
                AND (NEW.{g} NOTNULL AND NOT ST_IsEmpty(NEW.{g})) AND (OLD.{g} ISNULL OR ST_IsEmpty(OLD.{g}))
            BEGIN INSERT INTO {rt} VALUES (NEW.{i}, ST_MinX(NEW.{g}), ST_MaxX(NEW.{g}), ST_MinY(NEW.{g}), ST_MaxY(NEW.{g})); END;
            CREATE TRIGGER {u2} AFTER UPDATE OF {g} ON {t} WHEN OLD.{i} = NEW.{i} AND (NEW.{g} ISNULL OR ST_IsEmpty(NEW.{g}))
            BEGIN DELETE FROM {rt} WHERE id = OLD.{i}; END;
            CREATE TRIGGER {u5} AFTER UPDATE ON {t} WHEN OLD.{i} != NEW.{i} AND (NEW.{g} NOTNULL AND NOT ST_IsEmpty(NEW.{g}))
            BEGIN DELETE FROM {rt} WHERE id = OLD.{i};
                INSERT INTO {rt} VALUES (NEW.{i}, ST_MinX(NEW.{g}), ST_MaxX(NEW.{g}), ST_MinY(NEW.{g}), ST_MaxY(NEW.{g})); END;
            CREATE TRIGGER {u4} AFTER UPDATE ON {t} WHEN OLD.{i} != NEW.{i} AND (NEW.{g} ISNULL OR ST_IsEmpty(NEW.{g}))
            BEGIN DELETE FROM {rt} WHERE id IN (OLD.{i}, NEW.{i}); END;
            CREATE TRIGGER {del} AFTER DELETE ON {t} WHEN old.{g} NOT NULL
            BEGIN DELETE FROM {rt} WHERE id = OLD.{i}; END;",
            ins = trig("insert"),
            u2 = trig("update2"),
            u4 = trig("update4"),
            u5 = trig("update5"),
            u6 = trig("update6"),
            u7 = trig("update7"),
            del = trig("delete"),
        ))
        .map_err(err)?;
        conn.execute(
            "INSERT INTO gpkg_extensions (table_name, column_name, extension_name, definition, scope)
                VALUES (?1, ?2, 'gpkg_rtree_index', 'http://www.geopackage.org/spec120/#extension_rtree', 'write-only')",
            rusqlite::params![table, geom],
        )
        .map_err(err)?;
    }
    Ok(())
}

/// The SQLite value written for `v` in a column of a `ty` field: numbers and yes/no as numbers,
/// dates as GeoPackage's ISO 8601 text ([`gpkg_datetime`]), text kept as it is.
fn sql_value(v: crate::ValueRef<'_>, ty: FieldType) -> rusqlite::types::Value {
    use rusqlite::types::Value as Sql;
    match (v, ty) {
        (crate::ValueRef::Null, _) => Sql::Null,
        // A yes/no field holds a yes/no value, read as a yes/no field reads one; other values are
        // null, as `io::unheld_yes_no` counts them.
        (v, FieldType::Boolean) => v.as_yes_no().map_or(Sql::Null, |b| Sql::Integer(i64::from(b))),
        (crate::ValueRef::Int(x), _) => Sql::Integer(x),
        (crate::ValueRef::Float(x), _) if x.is_finite() => Sql::Real(x),
        (crate::ValueRef::Float(_), _) => Sql::Null,
        (crate::ValueRef::Bool(b), _) => Sql::Integer(i64::from(b)),
        (crate::ValueRef::Text(s), FieldType::Text) => Sql::Text(s.to_owned()),
        (crate::ValueRef::Date(d), FieldType::DateTime) => Sql::Text(gpkg_datetime(crate::date::DateTime::from_date(d))),
        (crate::ValueRef::Date(d), _) => Sql::Text(d.to_string()),
        (crate::ValueRef::DateTime(t), FieldType::Date) if t.is_date() => Sql::Text(t.date().to_string()),
        // A moment in a date field isn't a day: written as it is, not rounded into a midnight a
        // read would take as one; it reads as null, as `io::text_in_dates` counts it.
        (crate::ValueRef::DateTime(t), FieldType::Date) => Sql::Text(t.to_string()),
        (crate::ValueRef::DateTime(t), _) => Sql::Text(gpkg_datetime(t)),
        // Text that reads as a date is written as that date, as a read takes it (digits past the
        // microsecond rounded); other text is kept as it is, though a read finds it isn't a date
        // and gives null.
        (crate::ValueRef::Text(s), FieldType::Date | FieldType::DateTime) => match Value::parse_stored_counted(s, ty).0 {
            Value::Null => Sql::Text(s.to_owned()),
            date => sql_value(date.view(), ty),
        },
        (v, ty) => match Value::parse_source(&v.to_string(), ty) {
            Value::Int(x) => Sql::Integer(x),
            Value::Float(x) if x.is_finite() => Sql::Real(x),
            Value::Bool(b) => Sql::Integer(i64::from(b)),
            _ => Sql::Null,
        },
    }
}

/// A date-time as a GeoPackage DATETIME holds it, `YYYY-MM-DDTHH:MM:SS.SSSZ`: one with a zone in
/// UTC, so another offset isn't kept ([`crate::io::offset_dates`] counts them), and one without a
/// zone without the `Z`, rather than relabelled as UTC. Milliseconds are always written, as the
/// specification has them, rounded to the nearest (cut at the end of year 9999);
/// [`crate::io::fine_dates`] counts the values that lose digits.
fn gpkg_datetime(t: crate::date::DateTime) -> String {
    let t = to_millisecond(t);
    let t = match t.offset() {
        Some(o) if o != 0 => crate::date::DateTime::with_offset(t.micros(), 0).unwrap_or(t),
        _ => t,
    };
    let mut text = t.to_string();
    // `YYYY-MM-DDTHH:MM:SS` is 19 bytes, then the fraction if any, then the zone.
    if text.get(19..20) != Some(".") && text.len() >= 19 {
        text.insert_str(19, ".000");
    }
    text
}

/// A date-time at the nearest millisecond (halves up), cut instead where that would leave years 1
/// to 9999.
fn to_millisecond(t: crate::date::DateTime) -> crate::date::DateTime {
    use crate::date::DateTime;
    let rest = t.micros().rem_euclid(1000);
    if rest == 0 {
        return t;
    }
    let cut = t.micros() - rest;
    let at = |micros: i64| match t.offset() {
        Some(o) => DateTime::with_offset(micros, o),
        None => DateTime::local(micros),
    };
    let up = (rest >= 500).then(|| at(cut + 1000)).flatten();
    up.or_else(|| at(cut)).unwrap_or(t)
}

/// An attribute value of a field's type, for the field `k`. One a date field can't hold is null,
/// and counted in `unread` ([`Batch::unread_dates`]): text that isn't a number in a number field,
/// a blob. With `rounded`, a date-time with digits past the microsecond, or a whole number past 2^53
/// in a Double field, is rounded and counted there ([`Batch::rounded_dates`]), else the date-time isn't a date.
fn value(
    v: ValueRef<'_>,
    ty: FieldType,
    unread: &mut Vec<usize>,
    rounded: Option<&mut Vec<usize>>,
    not_utf8: &mut Vec<usize>,
    k: usize,
) -> Value {
    match (v, ty) {
        (ValueRef::Null, _) => Value::Null,
        (v, FieldType::Date | FieldType::DateTime) => {
            let text = if let ValueRef::Text(t) = v { Some(String::from_utf8_lossy(t)) } else { None };
            super::gpkg_blob::temporal(text.as_deref(), ty, unread, rounded, k)
        }
        (ValueRef::Integer(i), FieldType::Boolean) => Value::Bool(i != 0),
        (ValueRef::Integer(i), FieldType::Double) => super::int_as_double(i, rounded, k),
        (ValueRef::Integer(i), _) => Value::Int(i),
        (ValueRef::Real(f), FieldType::Integer) if f.fract() == 0.0 && f.abs() < 9e15 => Value::Int(f as i64),
        (ValueRef::Real(f), _) => Value::Float(f),
        (ValueRef::Text(t), FieldType::Text) => super::utf8_text(t, not_utf8, k),
        (ValueRef::Text(t), FieldType::Boolean) => super::yes_no_text(&String::from_utf8_lossy(t), unread, k),
        (ValueRef::Text(t), ty) => super::number_text(&String::from_utf8_lossy(t), ty, unread, rounded, k),
        // A blob in a text column is its text, as SQLite stores text either way.
        (ValueRef::Blob(b), FieldType::Text) => super::utf8_text(b, not_utf8, k),
        // A blob isn't a value another attribute column holds.
        (ValueRef::Blob(_), _) => {
            super::unread_date(unread, k);
            Value::Null
        }
    }
}

/// The time a new table's `last_change` records, when `SOURCE_DATE_EPOCH` sets one
/// ([`source_date_epoch`]). Read before an export writes anything, so a bad value refuses it at once.
fn pinned_time() -> Result<Option<i64>> {
    source_date_epoch(std::env::var_os("SOURCE_DATE_EPOCH").as_deref())
}

/// `SOURCE_DATE_EPOCH` read: seconds since 1970 as a whole number, as reproducible builds use it,
/// so the same export run twice writes the same bytes. Unset or empty, the table records the time
/// it is written. A value that isn't such a number (text that isn't Unicode included), or lies
/// past year 9999, refuses the export rather than being ignored.
fn source_date_epoch(raw: Option<&std::ffi::OsStr>) -> Result<Option<i64>> {
    let raw = raw.map(|r| r.to_string_lossy());
    let Some(raw) = raw.as_deref().map(str::trim).filter(|r| !r.is_empty()) else { return Ok(None) };
    match raw.parse::<i64>() {
        Ok(secs) if (0..=253_402_300_799).contains(&secs) => Ok(Some(secs)),
        _ => Err(DataError::Format(format!(
            "SOURCE_DATE_EPOCH is {raw:?}: it must be a whole number of seconds since 1970, up to the end of year 9999"
        ))),
    }
}

/// Reads a `gpkg_spatial_ref_sys` row cell by cell for both vector and raster GeoPackage tables.
pub(crate) fn read_srs_row(conn: &Connection, srs_id: i64) -> Option<super::GpkgSrs> {
    conn.query_row("SELECT * FROM gpkg_spatial_ref_sys WHERE srs_id = ?1", [srs_id], |r| {
        let text = |col: &str| match r.get_ref(col) {
            Ok(ValueRef::Text(t)) => Some(String::from_utf8_lossy(t).into_owned()),
            _ => None,
        };
        let code = match r.get_ref("organization_coordsys_id") {
            Ok(ValueRef::Integer(i)) => Some(i),
            Ok(ValueRef::Real(x)) if x.fract() == 0.0 && x.abs() < 9e15 => Some(x as i64),
            _ => None,
        };
        // Any value but null, as it is written: a number, or text or bytes that may not be one.
        let epoch = match r.get_ref("epoch") {
            Ok(ValueRef::Real(x)) => Some(x.to_string()),
            Ok(ValueRef::Integer(i)) => Some(i.to_string()),
            Ok(ValueRef::Text(t) | ValueRef::Blob(t)) => Some(String::from_utf8_lossy(t).into_owned()),
            Ok(ValueRef::Null) | Err(_) => None,
        };
        Ok(super::GpkgSrs {
            organization: text("organization"),
            code,
            definition: text("definition"),
            definition_12_063: text("definition_12_063"),
            epoch,
        })
    })
    .ok()
}

/// An SQL identifier, quoted.
pub(crate) fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

fn err(e: rusqlite::Error) -> DataError {
    DataError::Format(format!("GeoPackage: {e}"))
}

fn not_gpkg(e: rusqlite::Error) -> DataError {
    DataError::Format(format!("not a GeoPackage: {e}"))
}

#[cfg(test)]
mod zm_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn attribute_tables_open_by_name_as_tables_from_a_file_and_from_memory() {
        use super::*;
        use crate::source::gpkg_mem::{self, GpkgMemSource};
        use crate::source::{GPKG_TABLE_FORMAT, Shared, materialize};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tables.gpkg");
        let mut ds = crate::Dataset::new("ours", GeometryType::None, vec![Field::new("name", FieldType::Text)]);
        ds.push_next(None, vec![Value::Text("a".into())]);
        write(&ds, &path).unwrap();
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE keyless (name TEXT);
             INSERT INTO keyless VALUES ('k'), (NULL);
             CREATE TABLE owners (owner_id INTEGER PRIMARY KEY, name TEXT);
             INSERT INTO owners VALUES (-3, 'Ann'), (9, 'Bo');
             INSERT INTO gpkg_contents (table_name, data_type) VALUES ('keyless', 'attributes'), ('owners', 'Attributes'), ('gone', 'attributes');",
        )
        .unwrap();
        drop(db);
        let shared = || Shared(std::sync::Arc::new(std::fs::read(&path).unwrap()));

        assert_eq!(attribute_tables(&path).unwrap(), ["keyless", "ours", "owners", "gone"]);
        assert_eq!(gpkg_mem::attribute_tables(shared()).unwrap(), ["keyless", "ours", "owners", "gone"]);
        {
            let _cancel = crate::progress::install(Some(crate::progress::tests::Counted::cancelling_after(0)));
            assert!(matches!(gpkg_mem::attribute_tables(shared()), Err(DataError::Cancelled)));
        }
        // None of them is a feature table, nor counted as something left out.
        assert!(crate::source::layers(&path).unwrap().is_empty());
        assert!(unsupported_table_counts(&path).unwrap().is_empty());
        assert!(gpkg_mem::unsupported_table_counts(shared()).unwrap().is_empty());
        assert!(GpkgSource::open(&path, None).is_err());
        let gone = GpkgSource::open(&path, Some("gone")).err().unwrap().to_string();
        assert!(gone.contains("table 'gone' is listed in gpkg_contents but isn't in the database"), "{gone}");

        type Expected<'a> = (&'a str, &'a [&'a str], &'a [u64]);
        let tables: [Expected; 3] =
            [("ours", &["fid", "name"], &[1]), ("keyless", &["name"], &[1, 2]), ("OWNERS", &["owner_id", "name"], &[-3i64 as u64, 9])];
        for (name, fields, ids) in tables {
            let desktop = GpkgSource::open(&path, Some(name)).unwrap();
            let memory = GpkgMemSource::open_shared(shared(), Some(name)).unwrap();
            let sources: [&dyn FeatureSource; 2] = [&desktop, &memory];
            let mut rows = Vec::new();
            for source in sources {
                let info = source.info();
                assert_eq!((info.format, info.geometry_type), (GPKG_TABLE_FORMAT, GeometryType::None), "{name}");
                assert_eq!(info.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), fields, "{name}");
                assert!(info.extent.is_empty(), "{name}");
                let (table, _) = materialize(source).unwrap();
                assert_eq!(table.features.iter().map(|f| f.id).collect::<Vec<_>>(), ids, "{name}");
                rows.push(format!("{:?}", (0..table.features.len()).map(|r| table.value(r, 0)).collect::<Vec<_>>()));
            }
            assert_eq!(rows[0], rows[1], "{name}");
        }
        // Only a feature table is edited as a layer.
        let refused = edit::EditTable::open(&path, "owners").err().unwrap().to_string();
        assert!(refused.contains("no feature table 'owners'"), "{refused}");
    }

    #[test]
    fn attribute_tables_keyed_by_several_columns_give_each_row_its_own_id() {
        use super::*;
        use crate::source::gpkg_mem::GpkgMemSource;
        use crate::source::{Shared, materialize};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("keys.gpkg");
        let ds = crate::Dataset::new("ours", GeometryType::None, vec![Field::new("name", FieldType::Text)]);
        write(&ds, &path).unwrap();
        let db = Connection::open(&path).unwrap();
        // `fid` as part of a longer key is data, not the rows' numbers.
        db.execute_batch(
            "CREATE TABLE pairs (fid INTEGER, b TEXT, PRIMARY KEY (fid, b));
             INSERT INTO pairs VALUES (1, 'x'), (1, 'y'), (2, 'x');
             CREATE TABLE tight (a INTEGER, b INTEGER, PRIMARY KEY (a, b)) WITHOUT ROWID;
             INSERT INTO tight VALUES (1, 1), (1, 2), (2, 1);
             CREATE TABLE words (word TEXT PRIMARY KEY, n INTEGER) WITHOUT ROWID;
             INSERT INTO words VALUES ('a', 1), ('b', 2), ('c', 3);
             -- An index covering every column gives another order than the key's.
             CREATE TABLE indexed (k TEXT PRIMARY KEY, n INTEGER) WITHOUT ROWID;
             CREATE INDEX indexed_n ON indexed (n);
             INSERT INTO indexed VALUES ('a', 3), ('b', 2), ('c', 1);
             INSERT INTO gpkg_contents (table_name, data_type) VALUES
                 ('pairs', 'attributes'), ('tight', 'attributes'), ('words', 'attributes'), ('indexed', 'attributes');",
        )
        .unwrap();
        drop(db);
        let shared = || Shared(std::sync::Arc::new(std::fs::read(&path).unwrap()));
        for (name, fields) in [("pairs", ["fid", "b"]), ("tight", ["a", "b"]), ("words", ["word", "n"]), ("indexed", ["k", "n"])] {
            let desktop = GpkgSource::open(&path, Some(name)).unwrap();
            let memory = GpkgMemSource::open_shared(shared(), Some(name)).unwrap();
            let sources: [&dyn FeatureSource; 2] = [&desktop, &memory];
            let mut rows = Vec::new();
            for source in sources {
                assert_eq!(source.info().fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), fields, "{name}");
                let (table, _) = materialize(source).unwrap();
                let mut ids = table.features.iter().map(|f| f.id).collect::<Vec<_>>();
                let numbered = ids.clone();
                assert_eq!(ids.len(), 3, "{name}");
                ids.sort_unstable();
                ids.dedup();
                assert_eq!(ids.len(), 3, "{name}: each row its own id");
                let cells = (0..3).map(|r| (table.value(r, 0), table.value(r, 1))).collect::<Vec<_>>();
                rows.push(format!("{numbered:?} {cells:?}"));
            }
            assert_eq!(rows[0], rows[1], "{name}");
        }
    }

    /// A table's `fid` field is written as its key when each row has a whole number of its own
    /// there, so exporting and adding it again and again changes nothing; otherwise it is a column
    /// beside a new key, as a feature layer's always is (#6293). A file written whole, one written
    /// in runs and a table added to a file agree.
    #[test]
    fn a_tables_fid_field_is_exported_as_its_key() {
        use super::*;
        use crate::Dataset;
        use crate::source::{Shared, gpkg_mem::GpkgMemSource, materialize};

        let dir = tempfile::tempdir().unwrap();
        let table = |fid: &str, ty: FieldType, keys: &[Value]| {
            let mut ds = Dataset::new("owners", GeometryType::None, vec![Field::new("name", FieldType::Text), Field::new(fid, ty)]);
            for (i, key) in keys.iter().enumerate() {
                ds.push_next(None, vec![Value::Text(format!("n{i}")), key.clone()]);
            }
            ds
        };
        let columns = |path: &Path| -> Vec<(String, bool)> {
            let db = Connection::open(path).unwrap();
            let mut st = db.prepare("SELECT name, pk FROM pragma_table_info('owners')").unwrap();
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(std::result::Result::unwrap).collect()
        };
        let mut n = 0;
        let mut export = |ds: &Dataset| -> [PathBuf; 3] {
            n += 1;
            let paths = ["whole", "runs", "added"].map(|way| dir.path().join(format!("{way}-{n}.gpkg")));
            write(ds, &paths[0]).unwrap();
            let mut feed = |put: &mut dyn FnMut(&[crate::Feature]) -> Result<()>| ds.features.chunks(1).try_for_each(&mut *put);
            let crs = FileCrs::from(Crs::LonLat);
            write_features_in(&ds.name, ds.geometry_type, &ds.fields, &paths[1], &crs, &GpkgTable::default(), &mut feed).unwrap();
            write(&Dataset::new("first", GeometryType::None, vec![]), &paths[2]).unwrap();
            let into = GpkgTable { mode: GpkgMode::AddTable, name: None };
            write_table_in(ds, &paths[2], Crs::LonLat, &into).unwrap();
            paths
        };
        let is = |names: &[(&str, bool)]| names.iter().map(|(n, k)| (n.to_string(), *k)).collect::<Vec<_>>();
        let read = |path: &Path| {
            let read = materialize(&GpkgSource::open(path, Some("owners")).unwrap()).unwrap().0;
            let bytes = Shared(Arc::new(std::fs::read(path).unwrap()));
            let memory = materialize(&GpkgMemSource::open_shared(bytes, Some("owners")).unwrap()).unwrap().0;
            assert_eq!((&read.fields, &read.features), (&memory.fields, &memory.features));
            read
        };

        // Kept under the case it has, with keys below zero, through three exports.
        for name in ["fid", "FID"] {
            let ds = table(name, FieldType::Integer, &[Value::Int(9), Value::Int(-2), Value::Int(5)]);
            let mut now = ds.clone();
            for _ in 0..3 {
                let paths = export(&now);
                for path in &paths {
                    assert_eq!(columns(path), is(&[("name", false), (name, true)]), "{path:?}");
                    let back = read(path);
                    assert_eq!(back.fields, ds.fields);
                    let mut rows: Vec<_> = (0..3).map(|r| (back.value(r, 1).to_string(), back.value(r, 0).to_string())).collect();
                    rows.sort();
                    assert_eq!(rows, [("-2".into(), "n1".into()), ("5".into(), "n2".into()), ("9".into(), "n0".into())]);
                }
                now = read(&paths[0]);
            }
        }
        // Not a key: a row without one, one that repeats, and a field of another type.
        let whole = [Value::Int(1), Value::Int(2)];
        for ds in [
            table("fid", FieldType::Integer, &[Value::Int(1), Value::Null]),
            table("fid", FieldType::Integer, &[Value::Int(1), Value::Int(1)]),
            table("fid", FieldType::Double, &whole.clone().map(|v| Value::Float(v.as_f64().unwrap()))),
            table("fid", FieldType::Text, &whole.clone().map(|v| Value::Text(v.to_string()))),
        ] {
            for path in export(&ds) {
                assert_eq!(columns(&path), is(&[("fid_1", true), ("name", false), ("fid", false)]), "{path:?}");
                let back = read(&path);
                assert_eq!((back.value(0, 2), back.value(1, 2)), (ds.value(0, 1), ds.value(1, 1)));
            }
        }
        // Read and exported again, the key made then stays the key: no column is added each time.
        for ds in [
            table("fid", FieldType::Integer, &[Value::Int(1), Value::Int(1)]),
            table("fid", FieldType::Text, &whole.clone().map(|v| Value::Text(v.to_string()))),
        ] {
            let mut now = ds;
            for _ in 0..3 {
                let paths = export(&now);
                for path in &paths {
                    assert_eq!(columns(path), is(&[("fid_1", true), ("name", false), ("fid", false)]), "{path:?}");
                }
                now = read(&paths[0]);
            }
        }
        // Even past the most fields tried: the key made is the first column, so it is tried before
        // the other `fid_N` fields.
        let mut now = table("fid", FieldType::Integer, &[Value::Int(1), Value::Int(1)]);
        now.fields.extend(["fid_1", "fid_2", "fid_3"].map(|name| Field::new(name, FieldType::Integer)));
        now.features.edit_rows(|rows| rows.iter_mut().for_each(|row| row.attrs.extend([const { Value::Int(1) }; 3])));
        let made = is(&[("fid_4", true), ("name", false), ("fid", false), ("fid_1", false), ("fid_2", false), ("fid_3", false)]);
        for _ in 0..3 {
            let paths = export(&now);
            for path in &paths {
                assert_eq!(columns(path), made, "{path:?}");
            }
            now = read(&paths[0]);
        }
        // Whole numbers held as floats are keys; a fraction isn't.
        let floats = |last: f64| table("fid", FieldType::Integer, &[Value::Float(1.0), Value::Float(last)]);
        for path in export(&floats(2.0)) {
            assert_eq!(columns(&path), is(&[("name", false), ("fid", true)]), "{path:?}");
        }
        for path in export(&floats(2.5)) {
            assert_eq!(columns(&path), is(&[("fid_1", true), ("name", false), ("fid", false)]), "{path:?}");
        }
        // A table of as many columns as SQLite allows is read with its key as a field.
        let path = dir.path().join("wide.gpkg");
        write(&table("fid", FieldType::Integer, &[Value::Int(4)]), &path).unwrap();
        let more: String = (0..1_997).map(|i| format!("ALTER TABLE owners ADD COLUMN c{i} INTEGER;")).collect();
        Connection::open(&path).unwrap().execute_batch(&format!("BEGIN;{more}UPDATE owners SET c1996 = 8;COMMIT")).unwrap();
        let wide = materialize(&GpkgSource::open(&path, Some("owners")).unwrap()).unwrap().0;
        assert_eq!((wide.fields.len(), wide.value(0, 1), wide.value(0, 1_998)), (1_999, crate::ValueRef::Int(4), crate::ValueRef::Int(8)));
        // A feature table's key isn't read as a field, so writing the field there would lose it.
        let mut points = Dataset::new("owners", GeometryType::Point, vec![Field::new("fid", FieldType::Integer)]);
        points.push_next(Some(crate::Geometry::Point(crate::Coord::new(1.0, 2.0))), vec![Value::Int(7)]);
        for path in export(&points) {
            assert_eq!(columns(&path), is(&[("fid_1", true), ("geom", false), ("fid", false)]), "{path:?}");
            assert_eq!(read(&path).value(0, 0), Value::Int(7));
        }
    }

    #[test]
    fn keyless_tables_with_rowid_columns_and_integer_key_variants_match_desktop_and_memory() {
        use super::*;
        use crate::source::gpkg_mem::GpkgMemSource;
        use crate::source::{Shared, materialize};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("variants.gpkg");
        let ds = crate::Dataset::new("ours", GeometryType::None, vec![Field::new("name", FieldType::Text)]);
        write(&ds, &path).unwrap();
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE shadow_int (rowid INTEGER, n TEXT);
             INSERT INTO shadow_int VALUES (5, 'a'), (5, 'b');
             CREATE TABLE shadow_text (rowid TEXT, n TEXT);
             INSERT INTO shadow_text VALUES ('x', 'a'), ('y', 'b');
             CREATE TABLE shadow_all (rowid TEXT, _rowid_ TEXT, oid TEXT, n TEXT);
             INSERT INTO shadow_all VALUES ('r1', 'u1', 'o1', 'a'), ('r2', 'u2', 'o2', 'drop'), ('r3', 'u3', 'o3', 'b');
             DELETE FROM shadow_all WHERE rowid = 'r2';
             CREATE TABLE wor_fid (fid INTEGER PRIMARY KEY, n TEXT) WITHOUT ROWID;
             INSERT INTO wor_fid VALUES (7, 'a'), (9, 'b');
             CREATE TABLE int_fid (fid INT PRIMARY KEY, n TEXT);
             INSERT INTO int_fid VALUES (7, 'a'), (9, 'b');
             CREATE TABLE int_owner (owner_id INT PRIMARY KEY, n TEXT);
             INSERT INTO int_owner VALUES (7, 'a'), (9, 'b');
             INSERT INTO gpkg_contents (table_name, data_type) VALUES
                 ('shadow_int', 'attributes'), ('shadow_text', 'attributes'), ('shadow_all', 'attributes'),
                 ('wor_fid', 'attributes'), ('int_fid', 'attributes'), ('int_owner', 'attributes');",
        )
        .unwrap();
        drop(db);
        let shared = || Shared(std::sync::Arc::new(std::fs::read(&path).unwrap()));
        let cases: [(&str, &[&str], &[u64]); 6] = [
            ("shadow_int", &["rowid", "n"], &[1, 2]),
            ("shadow_text", &["rowid", "n"], &[1, 2]),
            ("shadow_all", &["rowid", "_rowid_", "oid", "n"], &[1, 2]),
            ("wor_fid", &["fid", "n"], &[7, 9]),
            ("int_fid", &["fid", "n"], &[7, 9]),
            ("int_owner", &["owner_id", "n"], &[7, 9]),
        ];
        for (name, fields, ids) in cases {
            let desktop = GpkgSource::open(&path, Some(name)).unwrap();
            let memory = GpkgMemSource::open_shared(shared(), Some(name)).unwrap();
            for (kind, source) in [("desktop", &desktop as &dyn FeatureSource), ("memory", &memory as &dyn FeatureSource)] {
                assert_eq!(source.info().fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), fields, "{name} ({kind})");
                let (table, _) = materialize(source).unwrap();
                assert_eq!(table.features.iter().map(|f| f.id).collect::<Vec<_>>(), ids, "{name} ({kind})");
            }
        }
    }

    /// A feature table without a key, whose columns take all three rowid names, has its rows
    /// numbered in both readers: its `rowid` column is data.
    #[test]
    fn a_keyless_feature_table_with_columns_named_as_its_rowid_numbers_its_rows() {
        use super::*;
        use crate::source::gpkg_mem::GpkgMemSource;
        use crate::source::{Shared, materialize};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("keyless.gpkg");
        let mut ds = crate::Dataset::new("pts", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        for i in 0..3 {
            ds.push_next(Some(crate::Geometry::Point(crate::Coord::new(f64::from(i), 1.0))), vec![Value::Int(i64::from(i))]);
        }
        write(&ds, &path).unwrap();
        let db = Connection::open(&path).unwrap();
        for (table, decl, value) in [("ints", "INTEGER", "5"), ("texts", "TEXT", "'x'")] {
            db.execute_batch(&format!(
                "CREATE TABLE {table} (rowid {decl}, _rowid_ {decl}, oid {decl}, geom BLOB, n INTEGER);
                 INSERT INTO {table} SELECT {value}, {value}, {value}, geom, n FROM pts;
                 INSERT INTO {table} VALUES ({value}, {value}, {value}, NULL, 3);
                 DELETE FROM {table} WHERE n = 1;
                 INSERT INTO gpkg_contents (table_name, data_type, srs_id) VALUES ('{table}', 'features', 4326);
                 INSERT INTO gpkg_geometry_columns VALUES ('{table}', 'geom', 'POINT', 4326, 0, 0);"
            ))
            .unwrap();
        }
        drop(db);
        let bytes = Shared(std::sync::Arc::new(std::fs::read(&path).unwrap()));
        for table in ["ints", "texts"] {
            let desktop = GpkgSource::open(&path, Some(table)).unwrap();
            let memory = GpkgMemSource::open_shared(bytes.clone(), Some(table)).unwrap();
            for (kind, source) in [("desktop", &desktop as &dyn FeatureSource), ("memory", &memory as &dyn FeatureSource)] {
                let (read, _) = materialize(source).unwrap();
                let rows: Vec<_> = read.features.iter().enumerate().map(|(r, f)| (f.id, read.value(r, 3).to_string())).collect();
                assert_eq!(rows, [(1, "0".to_string()), (2, "2".to_string()), (3, "3".to_string())], "{table} ({kind})");
                let sample = source.read(&Request { extent: None, limit: 10, own: None }).unwrap();
                assert_eq!(sample.features.iter().map(|f| f.id).collect::<Vec<_>>(), [1, 2, 3], "{table} ({kind})");
            }
        }
    }

    /// A feature table's integer key gives the ids and isn't a field in either reader, also where
    /// its type isn't the `INTEGER` that SQLite makes the rowid (#6298).
    #[test]
    fn a_feature_tables_integer_key_gives_the_ids_in_both_readers() {
        use super::*;
        use crate::source::gpkg_mem::GpkgMemSource;
        use crate::source::{Shared, materialize};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("keys.gpkg");
        let mut ds = crate::Dataset::new("pts", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        for i in 0..3 {
            ds.push_next(Some(crate::Geometry::Point(crate::Coord::new(f64::from(i), 1.0))), vec![Value::Int(i64::from(i))]);
        }
        write(&ds, &path).unwrap();
        let db = Connection::open(&path).unwrap();
        let tables = [("alias", "INTEGER", ""), ("apart", "INT", ""), ("big", "BIGINT", ""), ("unrowed", "INTEGER", " WITHOUT ROWID")];
        for (table, decl, without) in tables {
            db.execute_batch(&format!(
                "CREATE TABLE {table} (fid {decl} PRIMARY KEY, geom BLOB, n INTEGER){without};
                 INSERT INTO {table} SELECT 7 + 2 * n, CASE WHEN n = 1 THEN NULL ELSE geom END, n FROM pts;
                 INSERT INTO gpkg_contents (table_name, data_type, srs_id) VALUES ('{table}', 'features', 4326);
                 INSERT INTO gpkg_geometry_columns VALUES ('{table}', 'geom', 'POINT', 4326, 0, 0);"
            ))
            .unwrap();
        }
        // SQLite allows a key that isn't the rowid to be empty: such a row has no id.
        db.execute_batch("INSERT INTO apart SELECT NULL, geom, n FROM pts WHERE n = 2").unwrap();
        drop(db);
        let bytes = Shared(std::sync::Arc::new(std::fs::read(&path).unwrap()));
        for (table, ..) in tables {
            let desktop = GpkgSource::open(&path, Some(table)).unwrap();
            let memory = GpkgMemSource::open_shared(bytes.clone(), Some(table)).unwrap();
            for (kind, source) in [("desktop", &desktop as &dyn FeatureSource), ("memory", &memory as &dyn FeatureSource)] {
                assert_eq!(source.info().fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["n"], "{table} ({kind})");
                let (read, report) = materialize(source).unwrap();
                assert_eq!(report.skipped, usize::from(table == "apart"), "{table} ({kind})");
                let rows: Vec<_> = read.features.iter().enumerate().map(|(r, f)| (f.id, read.value(r, 0).to_string())).collect();
                assert_eq!(rows, [(7, "0".to_string()), (9, "1".to_string()), (11, "2".to_string())], "{table} ({kind})");
                let ids = |extent| {
                    let batch = source.read(&Request { extent, limit: 10, own: None }).unwrap();
                    batch.features.iter().map(|f| f.id).collect::<Vec<_>>()
                };
                assert_eq!(ids(None), [7, 9, 11], "{table} ({kind})");
                assert_eq!(ids(Some(Extent::new(1.5, 0.0, 3.0, 2.0))), [11], "{table} ({kind})");
            }
        }
    }

    /// The count GDAL keeps can be past a table's rows: a table that fits the budget is read, and
    /// one whose rows don't is still refused.
    #[test]
    fn a_kept_count_past_the_rows_refuses_no_table_that_fits() {
        use super::*;
        use crate::source::materialize_up_to;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kept.gpkg");
        let mut ds = crate::Dataset::new("owners", GeometryType::None, vec![Field::new("n", FieldType::Integer)]);
        ds.push_next(None, vec![Value::Int(7)]);
        write(&ds, &path).unwrap();
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "DROP TABLE IF EXISTS gpkg_ogr_contents;
             CREATE TABLE gpkg_ogr_contents (table_name TEXT NOT NULL PRIMARY KEY, feature_count INTEGER DEFAULT NULL);
             CREATE TRIGGER trigger_insert_feature_count_owners AFTER INSERT ON owners BEGIN UPDATE gpkg_ogr_contents SET feature_count = feature_count + 1 WHERE lower(table_name) = lower('owners'); END;
             CREATE TRIGGER trigger_delete_feature_count_owners AFTER DELETE ON owners BEGIN UPDATE gpkg_ogr_contents SET feature_count = feature_count - 1 WHERE lower(table_name) = lower('owners'); END;
             INSERT INTO gpkg_ogr_contents VALUES ('owners', 1000000000);",
        )
        .unwrap();
        let budget = 32 << 20;
        let read = || materialize_up_to(&GpkgSource::open(&path, Some("owners")).unwrap(), budget, "too large");
        assert_eq!(GpkgSource::open(&path, Some("owners")).unwrap().info().count, Some(1_000_000_000));
        assert_eq!(read().unwrap().0.features.len(), 1);
        db.execute_batch(
            "WITH RECURSIVE i(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM i WHERE n < 1000000) INSERT INTO owners (n) SELECT n FROM i;",
        )
        .unwrap();
        let error = read().unwrap_err().to_string();
        assert!(error.contains("too large"), "{error}");
    }

    /// A generated column is left out of both readers and said, never read as empty cells.
    #[test]
    fn a_generated_column_is_said_left_out_by_both_readers() {
        use super::*;
        use crate::source::gpkg_mem::GpkgMemSource;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("generated.gpkg");
        write(&crate::Dataset::new("ours", GeometryType::None, vec![Field::new("n", FieldType::Integer)]), &path).unwrap();
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "CREATE TABLE t (id INTEGER PRIMARY KEY, n INTEGER, twice INTEGER AS (n * 2) VIRTUAL);
                 INSERT INTO t (n) VALUES (7);
                 INSERT INTO gpkg_contents (table_name, data_type) VALUES ('t', 'attributes');",
            )
            .unwrap();
        let shared = crate::source::Shared(std::sync::Arc::new(std::fs::read(&path).unwrap()));
        let desktop = |table| GpkgSource::open(&path, Some(table)).unwrap().info().clone();
        let memory = |table| GpkgMemSource::open_shared(shared.clone(), Some(table)).unwrap().info().clone();
        for (kind, info) in [("desktop", desktop("t")), ("memory", memory("t"))] {
            assert_eq!(info.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["id", "n"], "{kind}");
            let said: Vec<_> = info.notes.iter().filter(|n| n.contains("twice (generated)")).collect();
            assert_eq!(said.len(), 1, "{kind}: {:?}", info.notes);
        }
        for info in [desktop("ours"), memory("ours")] {
            assert!(info.notes.iter().all(|n| !n.contains("generated")), "{:?}", info.notes);
        }
    }

    /// A virtual column computed from a column named `stored` is still virtual: the values after
    /// it stay in their own fields.
    #[test]
    fn a_column_named_stored_doesnt_make_a_virtual_column_stored() {
        use super::*;
        use crate::source::gpkg_mem::GpkgMemSource;
        use crate::source::materialize;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stored.gpkg");
        write(&crate::Dataset::new("ours", GeometryType::None, vec![]), &path).unwrap();
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "CREATE TABLE t (id INTEGER PRIMARY KEY, stored INTEGER, twice INTEGER AS (stored * 2) VIRTUAL, label TEXT);
                 INSERT INTO t (stored, label) VALUES (7, 'kept');
                 INSERT INTO gpkg_contents (table_name, data_type) VALUES ('t', 'attributes');",
            )
            .unwrap();
        let shared = crate::source::Shared(std::sync::Arc::new(std::fs::read(&path).unwrap()));
        let desktop = GpkgSource::open(&path, Some("t")).unwrap();
        let memory = GpkgMemSource::open_shared(shared, Some("t")).unwrap();
        for (kind, source) in [("desktop", &desktop as &dyn FeatureSource), ("memory", &memory as &dyn FeatureSource)] {
            let (read, _) = materialize(source).unwrap();
            assert_eq!(read.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["id", "stored", "label"], "{kind}");
            assert_eq!(read.value(0, 2).to_string(), "kept", "{kind}");
        }
    }

    /// A catalog name that isn't UTF-8 names no table: it is listed, so its loss is said, and
    /// doesn't stop the file's other tables being read.
    #[test]
    fn a_catalog_name_that_is_not_utf8_leaves_the_other_tables() {
        use super::*;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("names.gpkg");
        let mut ds = crate::Dataset::new("owners", GeometryType::None, vec![Field::new("n", FieldType::Integer)]);
        ds.push_next(None, vec![Value::Int(7)]);
        write(&ds, &path).unwrap();
        Connection::open(&path)
            .unwrap()
            .execute_batch("INSERT INTO gpkg_contents (table_name, data_type) VALUES (CAST(x'7AFF' AS TEXT), 'attributes');")
            .unwrap();
        assert_eq!(attribute_tables(&path).unwrap(), ["owners", "z\u{FFFD}"]);
        let shared = crate::source::Shared(std::sync::Arc::new(std::fs::read(&path).unwrap()));
        assert_eq!(crate::source::gpkg_mem::attribute_tables(shared).unwrap(), ["owners", "z\u{FFFD}"]);
        assert!(GpkgSource::open(&path, Some("owners")).is_ok());
        assert!(GpkgSource::open(&path, Some("z\u{FFFD}")).is_err());
    }

    #[test]
    fn gpkg_clip_area_keeps_unlocated_rows_and_row_diagnostics() {
        use super::*;
        use rustgis_geom::Coord;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("points.gpkg");
        let mut ds = crate::Dataset::new(
            "points",
            GeometryType::Point,
            vec![Field::new("day", FieldType::Date), Field::new("stamp", FieldType::DateTime), Field::new("label", FieldType::Text)],
        );
        for xy in [Some(0.0), None, Some(10.0), None, Some(0.5), None] {
            ds.push_next(xy.map(|v| crate::Geometry::Point(Coord::new(v, v))), vec![Value::Null; 3]);
        }
        write(&ds, &path).unwrap();
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "DROP TRIGGER rtree_points_geom_update2;
             DROP TRIGGER rtree_points_geom_update4;
             DROP TRIGGER rtree_points_geom_update5;
             DROP TRIGGER rtree_points_geom_update6;
             DROP TRIGGER rtree_points_geom_update7;
             UPDATE points SET day = 'bad date' WHERE fid = 2;
             UPDATE points SET stamp = '2026-01-01T12:00:00.1234567Z' WHERE fid = 4;
             UPDATE points SET geom = x'47500011E61000000101000000000000000000F87F000000000000F87F' WHERE fid = 4;
             UPDATE points SET label = CAST(x'FF' AS TEXT) WHERE fid = 5;
             UPDATE points SET geom = x'475000' WHERE fid = 6;",
        )
        .unwrap();
        let points = [0.5, 0.5, 0.6, 0.6, 0.7, 0.5_f64].map(f64::to_le_bytes).concat();
        let arc = header_blob(&[&[1, 8, 0, 0, 0, 3, 0, 0, 0][..], &points].concat(), &Extent::new(0.5, 0.5, 0.7, 0.6), 4326);
        db.execute("UPDATE points SET geom = ?1 WHERE fid = 5", [arc]).unwrap();

        let src = GpkgSource::open(&path, None).unwrap();
        assert_eq!(src.complete_extent_bounds(), Some(Extent::new(0.0, 0.0, 10.0, 10.0)));
        let req = Request { extent: Some(Extent::new(-1.0, -1.0, 1.0, 1.0)), ..Request::all() };
        let whole = src.read(&Request::all()).unwrap();
        let area = src.read_complete_extent(&req).unwrap();
        assert!(area.complete);
        assert_eq!(area.matched, 4);
        assert_eq!(area.features.iter().map(|f| f.id).collect::<Vec<_>>(), [1, 2, 4, 5]);
        assert_eq!(area.features, whole.features.into_iter().filter(|f| f.id != 3).collect::<Vec<_>>());
        assert_eq!((area.skipped, area.unread_dates, area.rounded_dates, area.not_utf8), (1, vec![1], vec![0, 1], vec![0, 0, 1]));
        assert!(area.notes.iter().any(|n| n.contains("1 feature had curves")), "{:?}", area.notes);

        {
            let cancel = crate::progress::tests::Counted::cancelling_after(1);
            let _probe = crate::progress::install(Some(cancel));
            assert!(matches!(src.read_complete_extent(&req), Err(DataError::Cancelled)));
        }
        let limited = Request { limit: 3, ..req };
        let err = src.read_complete_extent(&limited).unwrap_err().to_string();
        assert!(err.contains("3 feature read limit") && err.contains("use a smaller clip area"), "{err}");

        db.execute("UPDATE points SET label = CAST(zeroblob(2000000) AS TEXT) WHERE fid = 1", []).unwrap();
        let err = src.read_clip_area(&req, 1 << 20, None).unwrap_err().to_string();
        assert!(err.contains("read budget") && err.contains("use a smaller clip area"), "{err}");
    }

    /// An area holding every row numbers them as a whole read does; one missing a row can't (#1998).
    #[test]
    fn an_area_of_every_row_numbers_them() {
        use super::*;
        use crate::{Dataset, Geometry};
        use rustgis_geom::Coord;
        let mut ds = Dataset::new("sites", GeometryType::Point, vec![]);
        for x in [20.0, 0.0, 10.0] {
            ds.push_next(Some(Geometry::Point(Coord::new(x, 0.0))), vec![]);
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sites.gpkg");
        write(&ds, &path).unwrap();
        let src = GpkgSource::open(&path, None).unwrap();
        let read = |max_x| src.read(&Request { extent: Some(Extent::new(-1.0, -1.0, max_x, 1.0)), ..Request::all() }).unwrap();
        let all = read(21.0);
        assert_eq!(all.features, src.read(&Request::all()).unwrap().features);
        assert!(matches!(src.window_row_order(&all), Some(crate::source::WindowRowOrder::WholeLayer)));
        assert!(src.window_row_order(&read(11.0)).is_none());
        // Another program adds a row outside the view: the three read are no longer every row.
        let sql = "DROP TRIGGER rtree_sites_geom_insert; INSERT INTO sites (fid) VALUES (100);";
        rusqlite::Connection::open(&path).unwrap().execute_batch(sql).unwrap();
        let then = read(21.0);
        assert!(src.window_row_order(&then).is_none());
        // Then deletes it again: the table now holds just the rows read, but when they were read it
        // held more, so their places then stay unknown.
        rusqlite::Connection::open(&path).unwrap().execute("DELETE FROM sites WHERE fid = 100", []).unwrap();
        assert!(src.window_row_order(&then).is_none());
    }

    /// Rows fetched together that hold more than the budget leaves for features: read whole they
    /// are refused, and in pieces each piece ends before they reach it.
    #[test]
    fn rows_fetched_together_past_the_budget_are_read_in_pieces() {
        use super::*;
        use crate::{Dataset, Geometry};
        use rustgis_geom::Coord;
        let mut ds = Dataset::new("wide", GeometryType::Point, vec![Field::new("note", FieldType::Text)]);
        for i in 0..200u32 {
            ds.push_next(Some(Geometry::Point(Coord::new(f64::from(i % 20), f64::from(i / 20)))), vec![Value::Text("x".repeat(20_000))]);
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wide.gpkg");
        write(&ds, &path).unwrap();
        let src = GpkgSource::open(&path, None).unwrap();
        let req = Request { extent: Some(Extent::new(-1.0, -1.0, 21.0, 11.0)), ..Request::all() };
        let budget = 2 << 20;
        let err = src.read_clip_area(&req, budget, None).unwrap_err().to_string();
        assert!(err.contains("read budget"), "{err}");
        let (mut pieces, mut ids) = (0, Vec::new());
        let batch = src
            .read_clip_area(
                &req,
                budget,
                Some((usize::MAX, &mut |piece| {
                    pieces += 1;
                    ids.extend(piece.iter().map(|f| f.id));
                    Ok(())
                })),
            )
            .unwrap();
        assert!(pieces > 1, "{pieces}");
        assert_eq!(batch.matched, 200);
        assert_eq!(ids, ds.features.rows().map(|r| r.id()).collect::<Vec<_>>());
    }

    /// A whole read's statement on an ordinary table of a UTF-8 database, with a REAL column, as
    /// the reader selects it, measures the same on every row however long the row's text, so its
    /// first answer can stand ([`statement_memory_holds`]). A UTF-16 database and a view are
    /// asked on every row.
    #[test]
    fn a_whole_reads_statement_measures_the_same_on_every_row() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE t (fid INTEGER PRIMARY KEY, geom BLOB, name TEXT, v REAL); CREATE VIEW w AS SELECT * FROM t;")
            .unwrap();
        for i in 0..3000i64 {
            let name = "x".repeat(usize::try_from(i % 997).unwrap() * 50);
            conn.execute(
                "INSERT INTO t VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![i, vec![1u8; usize::try_from(i % 300).unwrap()], name, i as f64 / 3.0],
            )
            .unwrap();
        }
        assert!(super::statement_memory_holds(&conn, "t").unwrap());
        assert!(!super::statement_memory_holds(&conn, "w").unwrap());
        let mut st = conn.prepare("SELECT \"fid\", \"geom\", \"name\", \"v\" FROM \"t\" ORDER BY \"fid\"").unwrap();
        let mut first = None;
        let mut rows = st.query([]).unwrap();
        while let Some(r) = rows.next().unwrap() {
            for col in 0..4 {
                r.get_ref(col).unwrap();
            }
            let used = r.as_ref().get_status(rusqlite::StatementStatus::MemUsed);
            assert_eq!(used, *first.get_or_insert(used));
        }
        assert!(first.is_some());
        let utf16 = rusqlite::Connection::open_in_memory().unwrap();
        utf16.execute_batch("PRAGMA encoding = 'UTF-16le'; CREATE TABLE t (fid INTEGER PRIMARY KEY, v REAL);").unwrap();
        assert!(!super::statement_memory_holds(&utf16, "t").unwrap());
    }
    use super::source_date_epoch;
    use std::ffi::OsStr;

    /// A GeoPackage an agent's step was let through for, now in RustGIS's own folders, is refused
    /// before SQLite opens it (#4005).
    #[test]
    fn a_guarded_geopackage_in_a_protected_folder_is_refused_before_it_is_opened() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("points.gpkg");
        let mut points = crate::Dataset::new("points", crate::GeometryType::Point, Vec::new());
        points.push_next(Some(crate::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), Vec::new());
        super::write(&points, &path).unwrap();
        let guard = crate::open_guard::Guard::new(vec![dir.path().to_path_buf()], std::slice::from_ref(&path), "run it yourself");
        let opened = crate::open_guard::with_guard(Some(guard), || super::GpkgSource::open(&path, Some("points")));
        let error = opened.err().expect("a guarded GeoPackage in a protected folder is refused").to_string();
        assert!(error.contains(&crate::open_guard::protected(&path, false, "run it yourself")), "{error}");
    }

    #[test]
    fn a_small_layer_fits_beside_an_unrelated_large_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("points.gpkg");
        let mut points = crate::Dataset::new("points", crate::GeometryType::Point, Vec::new());
        points.push_next(Some(crate::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), Vec::new());
        super::write(&points, &path).unwrap();
        let writer = rusqlite::Connection::open(&path).unwrap();
        writer.execute_batch("CREATE TABLE attachment(data BLOB); INSERT INTO attachment VALUES (zeroblob(2097152));").unwrap();
        drop(writer);

        let source = super::GpkgSource::open(&path, Some("points")).unwrap();
        let (loaded, _) = super::super::materialize_up_to(&source, 1 << 20, "small read budget").unwrap();
        assert_eq!(loaded.features.len(), 1);
    }

    #[test]
    fn stored_row_is_refused_from_its_field_lengths() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("points.gpkg");
        let mut points = crate::Dataset::new(
            "points",
            crate::GeometryType::Point,
            vec![crate::Field::new("first", crate::FieldType::Text), crate::Field::new("second", crate::FieldType::Text)],
        );
        points.push_next(
            Some(crate::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))),
            vec![crate::Value::Text("a".repeat(262144)), crate::Value::Text("b".repeat(262144))],
        );
        super::write(&points, &path).unwrap();
        drop(points);

        let source = super::GpkgSource::open(&path, Some("points")).unwrap();
        use super::FeatureSource;
        let refused = std::cell::Cell::new(None);
        let check = |bytes| {
            if bytes > 512 << 10 {
                refused.set(Some(bytes));
                return Err(crate::DataError::Format("row budget".into()));
            }
            Ok(())
        };
        let error = source
            .visit_whole_rows_with_workspace(&check, &|| 512 << 10, &mut |_, _| panic!("oversized row was returned"))
            .unwrap()
            .unwrap_err();
        assert_eq!(error.to_string(), crate::DataError::Format("row budget".into()).to_string());
        // The rejection includes the two SQLite text cells, before RustGIS
        // counts a second allocation per cell for the converted attributes.
        assert!(refused.get().unwrap() < 1 << 20, "{:?}", refused.get());
        let (layer, _) = super::super::materialize_up_to(&source, 4 << 20, "row budget").unwrap();
        assert_eq!(layer.features.len(), 1);
    }

    /// Feature views with no column named `rowid` are keyed by their first column (#6021).
    #[test]
    fn a_feature_view_is_keyed_by_its_first_column() {
        use super::FeatureSource;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("views.gpkg");
        let mut cities = crate::Dataset::new("cities", crate::GeometryType::Point, vec![crate::Field::new("name", crate::FieldType::Text)]);
        for (i, name) in ["a", "b"].into_iter().enumerate() {
            let at = rustgis_geom::Coord::new(i as f64, 2.0);
            cities.push_next(Some(crate::Geometry::Point(at)), vec![crate::Value::Text(name.into())]);
        }
        super::write(&cities, &path).unwrap();
        let writer = rusqlite::Connection::open(&path).unwrap();
        // `a_bad` sorts first: its first column repeats, so it can't key the features.
        for (view, select) in [
            ("a_bad", "1 AS fid, geom, name"),
            ("view_fid", "fid, geom, name"),
            ("view_ogc_fid", "fid AS OGC_FID, geom, name"),
            ("view_computed", "fid + 10 AS id, geom, name"),
        ] {
            writer
                .execute_batch(&format!(
                    "CREATE VIEW {view} AS SELECT {select} FROM cities;
                     INSERT INTO gpkg_contents (table_name, data_type, identifier, srs_id) VALUES ('{view}', 'features', '{view}', 4326);
                     INSERT INTO gpkg_geometry_columns VALUES ('{view}', 'geom', 'POINT', 4326, 0, 0);"
                ))
                .unwrap();
        }
        drop(writer);

        for (view, ids) in [("view_fid", [1, 2]), ("view_ogc_fid", [1, 2]), ("view_computed", [11, 12])] {
            let source = super::GpkgSource::open(&path, Some(view)).unwrap();
            assert_eq!(source.info().fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["name"], "{view}");
            let (layer, report) = crate::source::materialize(&source).unwrap();
            assert_eq!(layer.features.iter().map(|f| f.id).collect::<Vec<_>>(), ids, "{view}");
            assert!(report.messages.iter().all(|m| m.loss.is_none()), "{view}: {:?}", report.messages);
        }
        let error = super::GpkgSource::open(&path, Some("a_bad")).err().unwrap().to_string();
        assert!(error.contains("view 'a_bad'") && error.contains("Requirement 150"), "{error}");

        // An empty view starting with its geometry has no key either.
        let writer = rusqlite::Connection::open(&path).unwrap();
        writer
            .execute_batch(
                "CREATE VIEW geom_first AS SELECT geom, fid FROM cities WHERE 0;
                 INSERT INTO gpkg_contents (table_name, data_type, identifier, srs_id) VALUES ('geom_first', 'features', 'geom_first', 4326);
                 INSERT INTO gpkg_geometry_columns VALUES ('geom_first', 'geom', 'POINT', 4326, 0, 0);",
            )
            .unwrap();
        drop(writer);
        let error = super::GpkgSource::open(&path, Some("geom_first")).err().unwrap().to_string();
        assert!(error.contains("view 'geom_first'") && error.contains("Requirement 150"), "{error}");

        // With no table named, the first that can be read is taken and the refused one said.
        let source = super::GpkgSource::open(&path, None).unwrap();
        assert_eq!(source.info().name, "cities");
        let skipped: Vec<_> = source.info().notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedFeature)).collect();
        assert_eq!(skipped.len(), 1, "{:?}", source.info().notes.iter().collect::<Vec<_>>());

        // The browser reader lists a view, and refuses to open it by name.
        let bytes = super::super::Shared(std::sync::Arc::new(std::fs::read(&path).unwrap()));
        assert!(super::super::gpkg_mem::layers(bytes.clone()).unwrap().iter().any(|t| t == "view_fid"));
        let error = super::super::gpkg_mem::GpkgMemSource::open_shared(bytes, Some("view_fid")).err().unwrap().to_string();
        assert!(error.contains("views aren't read in the browser"), "{error}");

        // Cancel stops the pass over a view's keys.
        let writer = rusqlite::Connection::open(&path).unwrap();
        writer
            .execute_batch(
                "CREATE VIEW many AS WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 100000)
                     SELECT i AS fid, NULL AS geom FROM n;
                 INSERT INTO gpkg_contents (table_name, data_type, identifier, srs_id) VALUES ('many', 'features', 'many', 4326);
                 INSERT INTO gpkg_geometry_columns VALUES ('many', 'geom', 'POINT', 4326, 0, 0);",
            )
            .unwrap();
        drop(writer);
        let _stop = crate::progress::also_stop_when(std::sync::Arc::new(true.into()));
        let cancelled = super::GpkgSource::open(&path, Some("many"));
        assert!(matches!(cancelled, Err(crate::DataError::Cancelled)), "{:?}", cancelled.err());
    }

    #[test]
    fn stored_row_guard_does_not_measure_computed_geometry() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE stored(id INTEGER PRIMARY KEY, geom BLOB);
             CREATE TABLE generated(id INTEGER PRIMARY KEY, raw BLOB, geom BLOB GENERATED ALWAYS AS (raw) VIRTUAL);
             CREATE VIEW computed AS SELECT id AS rowid, geom FROM stored;",
        )
        .unwrap();
        assert!(super::can_guard_row_lengths(&conn, "stored", "geom").unwrap());
        assert!(!super::can_guard_row_lengths(&conn, "generated", "geom").unwrap());
        assert!(!super::can_guard_row_lengths(&conn, "computed", "geom").unwrap());
    }

    /// A one-point GeoPackage with a layer SQLite can't measure before it holds a value: a view and
    /// a generated geometry (computed), or a REAL-affinity column holding a blob (stored). `cell`
    /// is the oversized value's size in bytes; `None` keeps ordinary values. Returns the folder
    /// (kept alive), the file and the layer.
    fn unmeasured_fixture(kind: &str, cell: Option<usize>) -> (tempfile::TempDir, std::path::PathBuf, &'static str) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("points.gpkg");
        let mut points = crate::Dataset::new("points", crate::GeometryType::Point, Vec::new());
        points.push_next(Some(crate::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), Vec::new());
        super::write(&points, &path).unwrap();
        let writer = rusqlite::Connection::open(&path).unwrap();
        // The fixture changes tables only. The external writer has no spatial trigger functions.
        writer.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false).unwrap();
        let computed = cell.map_or_else(|| "geom".to_string(), |n| format!("zeroblob({n})"));
        let point: Vec<u8> = writer.query_row("SELECT geom FROM points", [], |row| row.get(0)).unwrap();
        let literal = point.iter().fold(String::from("x'"), |hex, byte| hex + &format!("{byte:02x}")) + "'";
        let register = |name: &str| {
            format!(
                "INSERT INTO gpkg_contents(table_name, data_type, identifier, srs_id) VALUES ('{name}', 'features', '{name}', 4326);
                 INSERT INTO gpkg_geometry_columns VALUES ('{name}', 'geom', 'POINT', 4326, 0, 0);"
            )
        };
        let layer = match kind {
            "view" => {
                writer
                    .execute_batch(&format!(
                        "CREATE VIEW computed AS SELECT fid AS rowid, {computed} AS geom FROM points; {}",
                        register("computed")
                    ))
                    .unwrap();
                "computed"
            }
            "generated" => {
                writer
                    .execute_batch(&format!(
                        "CREATE TABLE generated(id INTEGER PRIMARY KEY, geom BLOB GENERATED ALWAYS AS ({}) VIRTUAL);
                         INSERT INTO generated DEFAULT VALUES; {}",
                        if cell.is_some() { computed.as_str() } else { literal.as_str() },
                        register("generated")
                    ))
                    .unwrap();
                "generated"
            }
            _ => {
                writer
                    .execute_batch(&format!(
                        "ALTER TABLE points ADD COLUMN measure double precision; UPDATE points SET measure = {};",
                        cell.map_or_else(|| "1.5".to_string(), |n| format!("zeroblob({n})"))
                    ))
                    .unwrap();
                "points"
            }
        };
        drop(writer);
        (dir, path, layer)
    }

    /// SQLite can't measure these values before it holds them, so the read gives it the largest
    /// value the allowance left can hold: a value past it is refused before it is allocated, and
    /// no workspace that held it is ever put to the budget.
    #[test]
    fn an_unmeasured_value_is_refused_before_sqlite_holds_it() {
        use super::FeatureSource;
        // (kind, the budget, the value's size)
        let mut late = Vec::new();
        for (kind, budget, cell) in [("view", 4usize << 20, 64usize << 20), ("generated", 4 << 20, 64 << 20), ("real", 40 << 20, 64 << 20)]
        {
            let (_dir, path, layer) = unmeasured_fixture(kind, Some(cell));
            let source = super::GpkgSource::open(&path, Some(layer)).unwrap();
            let last = std::cell::Cell::new(0usize);
            let asked_all = std::cell::Cell::new(false);
            let check = |bytes: usize| {
                // The refusal of a value SQLite wouldn't hold asks with everything.
                if bytes == usize::MAX {
                    asked_all.set(true);
                } else {
                    last.set(bytes);
                }
                if bytes > budget { Err(crate::DataError::Format("row budget".into())) } else { Ok(()) }
            };
            let error = source
                .visit_whole_rows_with_workspace(&check, &|| budget, &mut |_, _| panic!("{kind}: an oversized row was returned"))
                .unwrap()
                .unwrap_err();
            assert_eq!(error.to_string(), crate::DataError::Format("row budget".into()).to_string(), "{kind}");
            assert!(asked_all.get(), "{kind}: refused without SQLite's own TooBig");
            // Before the value is held the budget is asked about the page cache and the statement
            // (the planning of the read asks about more than it keeps, so only the last ask counts);
            // a workspace that held the cell is asked about after it.
            if last.get() >= cell {
                late.push(format!("{kind}: the last ask of the budget was {} bytes, after SQLite held the {cell}-byte value", last.get()));
            }
        }
        assert!(late.is_empty(), "{late:?}");
    }

    /// Without the allowance left (`visit_whole_rows`), the cap comes from what the check accepts.
    #[test]
    fn an_unmeasured_value_is_refused_when_the_allowance_left_is_not_given() {
        use super::FeatureSource;
        let (_dir, path, layer) = unmeasured_fixture("view", Some(64 << 20));
        let source = super::GpkgSource::open(&path, Some(layer)).unwrap();
        let asked_all = std::cell::Cell::new(false);
        let check = |bytes: usize| {
            asked_all.set(asked_all.get() || bytes == usize::MAX);
            if bytes > 4 << 20 { Err(crate::DataError::Format("row budget".into())) } else { Ok(()) }
        };
        let error = source.visit_whole_rows(&check, &mut |_, _| panic!("an oversized row was returned")).unwrap().unwrap_err();
        assert_eq!(error.to_string(), crate::DataError::Format("row budget".into()).to_string());
        assert!(asked_all.get());
    }

    /// SQLite refuses a value longer than the cap and holds one of its length, so `cell_cap` is
    /// the longest value a cell may have.
    #[test]
    fn a_value_of_the_cap_s_length_is_held() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let cap = super::cell_cap(3 << 20);
        conn.set_limit(rusqlite::limits::Limit::SQLITE_LIMIT_LENGTH, cap).unwrap();
        let length = |n: i32| conn.query_row(&format!("SELECT length(zeroblob({n}))"), [], |row| row.get::<_, i64>(0));
        assert_eq!(length(cap).unwrap(), i64::from(cap));
        assert!(length(cap + 1).is_err());
    }

    /// A GeoPackage copied into a UTF-16 database, which SQLite converts to UTF-8 as it reads.
    fn as_utf16(source: &std::path::Path) -> std::path::PathBuf {
        use rusqlite::types::Value as Cell;
        let path = source.with_file_name("utf16.gpkg");
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.pragma_update(None, "encoding", "UTF-16le").unwrap();
        // An attached database must share the encoding, so the rows are carried across by hand.
        let from = rusqlite::Connection::open(source).unwrap();
        let tables: Vec<(String, String)> = from
            .prepare(
                "SELECT name, sql FROM sqlite_master WHERE type IN ('table', 'view') AND sql NOT LIKE 'CREATE VIRTUAL%'
                 AND name NOT LIKE 'sqlite_%' AND name NOT LIKE 'rtree_%' ORDER BY type DESC",
            )
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        for (name, sql) in &tables {
            conn.execute_batch(sql).unwrap();
            if sql.starts_with("CREATE VIEW") {
                continue;
            }
            let mut select = from.prepare(&format!("SELECT * FROM \"{name}\"")).unwrap();
            let marks = vec!["?"; select.column_count()].join(",");
            let mut insert = conn.prepare(&format!("INSERT INTO \"{name}\" VALUES ({marks})")).unwrap();
            let mut rows = select.query([]).unwrap();
            while let Some(row) = rows.next().unwrap() {
                let values: Vec<Cell> = (0..row.as_ref().column_count()).map(|k| row.get(k).unwrap()).collect();
                insert.execute(rusqlite::params_from_iter(values)).unwrap();
            }
        }
        assert_eq!(conn.pragma_query_value(None, "encoding", |row| row.get::<_, String>(0)).unwrap(), "UTF-16le");
        path
    }

    /// A GDAL-style layer: one line of about 30 MiB and 30 REAL columns, which keep it off the
    /// guarded path. With a 256 MiB budget it loads as it did before the cap, in a UTF-8 database
    /// and in a UTF-16 one alike: the cap is the room left for the row, not a share of it per
    /// cell or per text copy (#4017).
    #[test]
    fn a_large_geometry_beside_real_columns_loads_in_utf8_and_utf16() {
        use super::FeatureSource;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wide.gpkg");
        let line: Vec<rustgis_geom::Coord> = (0..2_000_000).map(|i| rustgis_geom::Coord::new(f64::from(i) * 1e-6, 1.0)).collect();
        let mut lines = crate::Dataset::new("wide", crate::GeometryType::Polyline, Vec::new());
        lines.push_next(Some(crate::Geometry::Line(vec![line])), Vec::new());
        super::write(&lines, &path).unwrap();
        let writer = rusqlite::Connection::open(&path).unwrap();
        writer.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false).unwrap();
        let geometry_bytes: i64 = writer.query_row("SELECT length(geom) FROM wide", [], |row| row.get(0)).unwrap();
        assert!(geometry_bytes > 30 << 20, "{geometry_bytes}");
        let mut sql = String::new();
        for k in 0..30 {
            sql.push_str(&format!("ALTER TABLE wide ADD COLUMN r{k} REAL; UPDATE wide SET r{k} = {k}.5;"));
        }
        writer.execute_batch(&sql).unwrap();
        drop(writer);
        let utf16 = as_utf16(&path);
        let budget = 256usize << 20;
        let check = |bytes: usize| if bytes > budget { Err(crate::DataError::Format("row budget".into())) } else { Ok(()) };
        for file in [&path, &utf16] {
            let source = super::GpkgSource::open(file, Some("wide")).unwrap();
            assert_eq!(source.info().fields.len(), 30);
            let mut rows = 0;
            source
                .visit_whole_rows_with_workspace(&check, &|| budget, &mut |_, _| {
                    rows += 1;
                    Ok(())
                })
                .unwrap()
                .unwrap();
            assert_eq!(rows, 1, "{}", file.display());
        }
    }

    /// Ordinary values on those layers read as they do without a budget, with nothing said.
    #[test]
    fn unmeasured_layers_within_the_budget_read_the_same() {
        use super::FeatureSource;
        for kind in ["view", "generated", "real"] {
            let (_dir, path, layer) = unmeasured_fixture(kind, None);
            let source = super::GpkgSource::open(&path, Some(layer)).unwrap();
            let (loaded, report) = super::super::materialize_up_to(&source, 4 << 20, "row budget").unwrap();
            let read = source.read(&super::Request::all()).unwrap();
            assert_eq!(loaded.features.len(), 1, "{kind}");
            assert_eq!(loaded.features.len(), read.features.len(), "{kind}");
            assert!(report.messages.is_empty(), "{kind}: {:?}", report.messages);
        }
    }

    /// Several values under the cap in one row are each held, and the row is then refused by the
    /// check after it, with the whole-read error: the cap bounds one value, not the row.
    #[test]
    fn a_row_of_several_values_under_the_cap_is_refused_after_the_row() {
        use super::FeatureSource;
        let (_dir, path, _) = unmeasured_fixture("view", None);
        let writer = rusqlite::Connection::open(&path).unwrap();
        writer.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false).unwrap();
        let cell = 3usize << 20;
        writer
            .execute_batch(&format!(
                "CREATE VIEW several AS SELECT fid AS rowid, geom, zeroblob({cell}) AS a, zeroblob({cell}) AS b, zeroblob({cell}) AS c FROM points;
                 INSERT INTO gpkg_contents(table_name, data_type, identifier, srs_id) VALUES ('several', 'features', 'several', 4326);
                 INSERT INTO gpkg_geometry_columns VALUES ('several', 'geom', 'POINT', 4326, 0, 0);"
            ))
            .unwrap();
        drop(writer);
        let budget = 8usize << 20;
        let asked_all = std::cell::Cell::new(false);
        let check = |bytes: usize| {
            asked_all.set(asked_all.get() || bytes == usize::MAX);
            if bytes > budget { Err(crate::DataError::Format("row budget".into())) } else { Ok(()) }
        };
        let source = super::GpkgSource::open(&path, Some("several")).unwrap();
        let error = source
            .visit_whole_rows_with_workspace(&check, &|| budget, &mut |_, _| panic!("a row past the budget was returned"))
            .unwrap()
            .unwrap_err();
        assert_eq!(error.to_string(), crate::DataError::Format("row budget".into()).to_string());
        assert!(!asked_all.get(), "each value is under the cap, so SQLite holds them and the check after the row refuses");
    }

    #[test]
    fn cell_cap_follows_the_allowance_left() {
        assert_eq!(super::cell_cap(0), 0);
        assert_eq!(super::cell_cap(1 << 20), 1 << 20);
        assert_eq!(super::cell_cap(usize::MAX), i32::MAX);
    }

    #[test]
    fn real_affinity_table_uses_existing_row_budget_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("points.gpkg");
        let mut points = crate::Dataset::new("points", crate::GeometryType::Point, Vec::new());
        points.push_next(Some(crate::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), Vec::new());
        super::write(&points, &path).unwrap();
        let writer = rusqlite::Connection::open(&path).unwrap();
        // The fixture changes attributes only. The external writer has no spatial trigger functions.
        writer.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false).unwrap();
        // `FLOATING POINT` holds `INT` (in "POINT"), which SQLite ranks over REAL: an integer
        // column, guardable for that reason. The REAL-affinity case is `double precision` below.
        writer.execute_batch("ALTER TABLE points ADD COLUMN amount FLOATING POINT;").unwrap();
        assert!(super::can_guard_row_lengths(&writer, "points", "geom").unwrap());
        writer
            .execute_batch("ALTER TABLE points ADD COLUMN measure double precision; UPDATE points SET measure = zeroblob(262144);")
            .unwrap();
        assert!(!super::can_guard_row_lengths(&writer, "points", "geom").unwrap());
        drop(writer);

        let source = super::GpkgSource::open(&path, Some("points")).unwrap();
        let (loaded, _) = super::super::materialize_up_to(&source, 4 << 20, "row budget").unwrap();
        assert_eq!(loaded.features.len(), 1);
        // The REAL column's 256 KiB value is what a smaller budget refuses: one that leaves the
        // SQLite workspace room, as a small value in its place shows.
        let budget = 160 << 10;
        let refused = super::super::materialize_up_to(&source, budget, "row budget").err().map(|e| e.to_string());
        assert!(refused.is_some(), "the 256 KiB value fits {budget} bytes");
        let writer = rusqlite::Connection::open(&path).unwrap();
        writer.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false).unwrap();
        writer.execute_batch("UPDATE points SET measure = 1.5;").unwrap();
        drop(writer);
        let source = super::GpkgSource::open(&path, Some("points")).unwrap();
        let small = super::super::materialize_up_to(&source, budget, "row budget").map(|(ds, _)| ds.features.len());
        assert_eq!(small.map_err(|e| e.to_string()), Ok(1), "a small value refused where the large one was: {refused:?}");
    }

    /// A wide table whose values pack small is read whole within a budget its values alone would
    /// pass: a full part counts what it keeps, not each value at its size as a value. A budget
    /// below what it keeps still refuses it.
    #[test]
    fn a_wide_packed_table_is_read_within_what_it_keeps() {
        use crate::{Field, FieldType, Value};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wide.gpkg");
        let (width, rows) = (24, 12 * crate::columns::PART);
        let fields = (0..width).map(|i| Field::new(format!("f{i}"), if i % 2 == 0 { FieldType::Integer } else { FieldType::Text }));
        let mut wide = crate::Dataset::new("wide", crate::GeometryType::Point, fields.collect());
        for r in 0..rows {
            let attrs = (0..width).map(|i| if i % 2 == 0 { Value::Int((r % 7) as i64) } else { Value::Text(format!("kind {}", r % 5)) });
            wide.push_next(Some(crate::Geometry::Point(rustgis_geom::Coord::new(r as f64, 0.0))), attrs.collect());
        }
        super::write(&wide, &path).unwrap();
        drop(wide);

        let source = super::GpkgSource::open(&path, Some("wide")).unwrap();
        // Half of what the values take as values, before their text.
        let budget = (rows * width * size_of::<Value>() / 2) as u64;
        let (loaded, _) = super::super::materialize_up_to(&source, budget, "wide budget").unwrap();
        assert_eq!(loaded.features.len(), rows);
        let kept = loaded.features.held_bytes() as u64;
        assert!(kept < budget / 2, "the layer keeps {kept} bytes");
        let refused = super::super::materialize_up_to(&source, kept - 1, "wide budget").map(|_| ()).map_err(|e| e.to_string());
        // Its own refusal, then what reading it whole needs (#4678 B7).
        let said = crate::DataError::Format("wide budget Read whole, it needs ".into()).to_string();
        assert!(refused.as_ref().is_err_and(|e| e.starts_with(&said)), "{refused:?}");
    }

    /// Inspection, opening and later traversal all retain the one uploaded database.
    #[test]
    fn upload_reuses_one_copy_and_removes_it_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("input.gpkg");
        super::super::tests::write_gpkg(&original, true);
        let upload = super::GpkgUpload::new(&std::fs::read(original).unwrap()).unwrap();
        let path = upload.copy.path().to_path_buf();
        assert!(upload.unsupported_table_counts().unwrap().is_empty());
        let source = upload.open(None).unwrap();
        assert_eq!(source.temp.as_ref().unwrap().path(), path);
        assert!(path.is_file());
        drop(source);
        assert!(!path.exists());
    }

    /// Whole seconds from 1970 to the end of year 9999 pin the time; unset or blank leaves it the
    /// export's; anything else, text that isn't Unicode included, refuses the export.
    #[test]
    fn source_date_epoch_takes_whole_seconds_and_refuses_the_rest() {
        let read = |raw: Option<&OsStr>| source_date_epoch(raw).map_err(|e| e.to_string());
        assert_eq!(read(None), Ok(None));
        for (raw, secs) in
            [("", None), ("  ", None), ("0", Some(0)), (" 1000000000 ", Some(1_000_000_000)), ("253402300799", Some(253_402_300_799))]
        {
            assert_eq!(read(Some(OsStr::new(raw))), Ok(secs), "{raw:?}");
        }
        for raw in ["-1", "253402300800", "1.5", "yesterday"] {
            assert!(read(Some(OsStr::new(raw))).is_err_and(|e| e.contains("SOURCE_DATE_EPOCH")), "{raw:?}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            assert!(read(Some(OsStr::from_bytes(b"10\xff"))).is_err(), "not Unicode");
        }
    }

    /// Plants beside the GeoPackage `db` a hot journal that names a super-journal, and that
    /// super-journal: named as SQLite names one, and listing `db`'s journal, so rolling the journal
    /// back would read it and delete it (#4230).
    fn plant_super_journal(db: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
        let journal = std::path::PathBuf::from(format!("{}-journal", db.display()));
        let super_journal = db.with_file_name("planted-mj012345967");
        std::fs::write(&super_journal, format!("{}\0", journal.display())).unwrap();
        let name = super_journal.to_str().unwrap().as_bytes();
        // Summed as this system's `char` sums it, so SQLite reads the name whatever the path holds.
        let unsigned = name.iter().fold(0u32, |s, &b| s.wrapping_add(u32::from(b)));
        let signed = name.iter().fold(0u32, |s, &b| s.wrapping_add(i32::from(i8::from_ne_bytes([b])).cast_unsigned()));
        let off = if std::ffi::c_char::MIN == 0 { 0 } else { signed.wrapping_sub(unsigned) };
        std::fs::write(&journal, super_journal_tail(name, off)).unwrap();
        (journal, super_journal)
    }

    /// A journal's end naming the super-journal `name`, its checksum off by `off`.
    fn super_journal_tail(name: &[u8], off: u32) -> Vec<u8> {
        let mut bytes = name.to_vec();
        bytes.extend(u32::try_from(name.len()).unwrap().to_be_bytes());
        bytes.extend(name.iter().fold(off, |sum, &b| sum.wrapping_add(u32::from(b))).to_be_bytes());
        bytes.extend([0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7]);
        bytes
    }

    /// A folder for a test's GeoPackage, named as SQLite names it: on Unix by where its links
    /// lead (macOS's temporary folder is one), so a planted super-journal lists the journal as
    /// SQLite does.
    fn real_dir(dir: &tempfile::TempDir) -> std::path::PathBuf {
        if cfg!(unix) { std::fs::canonicalize(dir.path()).unwrap() } else { dir.path().to_path_buf() }
    }

    /// Neither a table's edits nor a table added are written into a GeoPackage beside which a
    /// journal names a super-journal (RustGIS never writes one): SQLite would roll the journal
    /// back, reading and deleting the super-journal it names. Both are left as they were (#4230).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_write_refuses_a_journal_that_names_a_super_journal() {
        use crate::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
        let dir = tempfile::tempdir().unwrap();
        let db = real_dir(&dir).join("points.gpkg");
        let mut points = Dataset::new("points", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        points.push_next(Some(Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), vec![Value::Int(1)]);
        super::write(&points, &db).unwrap();
        let table = super::edit::EditTable::open(&db, "points").unwrap();
        let read = table.read_editable(super::edit::MAX_EDITABLE).unwrap();
        let (journal, super_journal) = plant_super_journal(&db);
        let mut changed = read.features[0].clone();
        changed.attrs[0] = Value::Int(2);
        let edits = crate::source::edits::Edits { updates: vec![(changed, read.versions[0].1)], ..Default::default() };
        let saved = table.save(&edits, &table.info().fields, std::iter::empty(), &read.revision, table.coord_crs());
        assert!(super_journal.exists(), "SQLite deleted the super-journal the planted journal names");
        let error = saved.expect_err("the edits are refused").to_string();
        assert!(error.contains("names a super-journal"), "{error}");
        let more = crate::io::GpkgTable { mode: crate::io::GpkgMode::AddTable, name: Some("more".into()) };
        let added = super::write_table_in(&points, &db, crate::raster::Crs::LonLat, &more);
        assert!(super_journal.exists(), "SQLite deleted the super-journal the planted journal names");
        let error = added.expect_err("the table is refused").to_string();
        assert!(error.contains("names a super-journal"), "{error}");
        assert!(journal.exists(), "the journal is left for the user");
        // Moved away, the file is as it was: one point, still numbered 1.
        std::fs::remove_file(&journal).unwrap();
        let conn = rusqlite::Connection::open(&db).unwrap();
        let rows: (i64, i64) = conn.query_row("SELECT count(*), max(n) FROM points", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(rows, (1, 1));
        let tables: i64 = conn.query_row("SELECT count(*) FROM sqlite_master WHERE name = 'more'", [], |r| r.get(0)).unwrap();
        assert_eq!(tables, 0);
    }

    /// A journal that names no super-journal (one too short to, one that doesn't end as one, one
    /// whose name's checksum doesn't add up, and ones whose name is of no length or empty) is left for SQLite to roll back, and the write
    /// goes ahead (#4230).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_write_rolls_back_a_journal_that_names_no_super_journal() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("points.gpkg");
        let mut points = crate::Dataset::new("points", crate::GeometryType::Point, Vec::new());
        points.push_next(Some(crate::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), Vec::new());
        super::write(&points, &db).unwrap();
        let journal = std::path::PathBuf::from(format!("{}-journal", db.display()));
        // Ending as one names a super-journal, but for a checksum that doesn't add up: SQLite
        // reads no name from it either.
        let mut miscounted = vec![1u8; 600];
        miscounted.extend(super_journal_tail(b"planted-mj012345967", 1));
        // Ending as one does, with a name of no length.
        let mut nameless = vec![1u8; 600];
        nameless.extend(super_journal_tail(b"", 0));
        // And with a name SQLite reads as empty, its first byte 0.
        let mut empty = vec![1u8; 600];
        empty.extend(super_journal_tail(b"\0", 0));
        for (i, planted) in [vec![1u8; 4], vec![1u8; 600], miscounted, nameless, empty].into_iter().enumerate() {
            std::fs::write(&journal, planted).unwrap();
            let more = crate::io::GpkgTable { mode: crate::io::GpkgMode::AddTable, name: Some(format!("more{i}")) };
            super::write_table_in(&points, &db, crate::raster::Crs::LonLat, &more).unwrap();
        }
        let conn = rusqlite::Connection::open(&db).unwrap();
        let tables: i64 = conn.query_row("SELECT count(*) FROM gpkg_contents", [], |r| r.get(0)).unwrap();
        assert_eq!(tables, 6);
    }

    /// A super-journal's name is read whether its checksum sums its bytes as signed or unsigned,
    /// as SQLite's `char` is one or the other by system (#4230).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_journal_names_a_super_journal_however_char_sums() {
        let dir = tempfile::tempdir().unwrap();
        let journal = dir.path().join("points.gpkg-journal");
        let name = "/données/planted-mj012345967".as_bytes();
        let unsigned = name.iter().fold(0u32, |s, &b| s.wrapping_add(u32::from(b)));
        let signed = name.iter().fold(0u32, |s, &b| s.wrapping_add(i32::from(i8::from_ne_bytes([b])).cast_unsigned()));
        assert_ne!(signed, unsigned);
        for (sum, names) in [(unsigned, true), (signed, true), (unsigned ^ 1, false)] {
            let mut bytes = vec![1u8; 600];
            bytes.extend(super_journal_tail(name, sum.wrapping_sub(unsigned)));
            std::fs::write(&journal, bytes).unwrap();
            assert_eq!(super::names_super_journal(journal.as_os_str()), names, "{sum}");
        }
    }

    /// What a complete read proved of the index is used again while the file is unchanged, and
    /// proved anew after an edit in either journal mode, checkpointed or not, so a row added
    /// without a location is never left out.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_index_proved_complete_is_proved_again_after_an_edit() {
        use super::{Extent, FeatureSource, GpkgSource};
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("cov.gpkg");
        let mut ds = crate::Dataset::new("polys", crate::GeometryType::Polygon, vec![crate::Field::new("pad", crate::FieldType::Text)]);
        let pad = "p".repeat(16);
        for i in 0..400i64 {
            let x = (i % 40) as f64;
            let y = (i / 40) as f64;
            let ring = vec![
                rustgis_geom::Coord::new(x, y),
                rustgis_geom::Coord::new(x + 0.4, y),
                rustgis_geom::Coord::new(x + 0.4, y + 0.4),
                rustgis_geom::Coord::new(x, y + 0.4),
                rustgis_geom::Coord::new(x, y),
            ];
            ds.push_next(Some(crate::Geometry::Polygon(vec![vec![ring]])), vec![crate::Value::Text(pad.clone())]);
        }
        super::write(&ds, &db).unwrap();

        let req = crate::source::Request { extent: Some(Extent::new(0.0, 0.0, 5.0, 5.0)), ..crate::source::Request::all() };
        let src = GpkgSource::open(&db, None).unwrap();
        let first = src.read_complete_extent(&req).unwrap();
        assert!(first.features.len() >= 25);
        assert!(first.features.iter().all(|f| f.geometry.is_some()));
        // A second read uses what the first proved.
        let second = src.read_complete_extent(&req).unwrap();
        assert_eq!(first.features, second.features);
        assert!(src.coverage.lock().unwrap().as_ref().unwrap().proved().is_some());

        // Without the R-tree's triggers, whose functions plain SQLite lacks, to edit the table here.
        let w = rusqlite::Connection::open(&db).unwrap();
        let triggers: Vec<String> = w
            .prepare("SELECT name FROM sqlite_master WHERE type = 'trigger' AND tbl_name = 'polys'")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        for t in triggers {
            w.execute(&format!("DROP TRIGGER \"{t}\""), []).unwrap();
        }
        // Gaps in the keys, every row still in the index.
        w.execute("DELETE FROM polys WHERE fid BETWEEN 100 AND 200", []).unwrap();
        w.execute("DELETE FROM rtree_polys_geom WHERE id BETWEEN 100 AND 200", []).unwrap();
        let after_gap = src.read_complete_extent(&req).unwrap();
        assert_eq!(after_gap.features.iter().filter(|f| f.geometry.is_none()).count(), 0);

        // A row without a location, for this source and for one opened after it.
        w.execute("INSERT INTO polys (fid, geom, pad) VALUES (9000, NULL, 'u1')", []).unwrap();
        let with_u1 = src.read_complete_extent(&req).unwrap();
        assert_eq!(with_u1.features.iter().filter(|f| f.geometry.is_none()).count(), 1);
        let fresh = GpkgSource::open(&db, None).unwrap();
        let fresh_u1 = fresh.read_complete_extent(&req).unwrap();
        assert_eq!(fresh_u1.features.iter().filter(|f| f.geometry.is_none()).count(), 1);
        drop(fresh);

        // Another that only the write-ahead log holds.
        w.pragma_update(None, "journal_mode", "WAL").unwrap();
        w.execute("INSERT INTO polys (fid, geom, pad) VALUES (9001, NULL, 'u2')", []).unwrap();
        let with_u2 = src.read_complete_extent(&req).unwrap();
        assert_eq!(with_u2.features.iter().filter(|f| f.geometry.is_none()).count(), 2);
        // Read again with nothing changed, from the rows kept.
        assert_eq!(src.coverage.lock().unwrap().as_ref().unwrap().proved().unwrap().len(), 2);
        let with_u2_again = src.read_complete_extent(&req).unwrap();
        assert_eq!(with_u2_again.features.iter().filter(|f| f.geometry.is_none()).count(), 2);

        // Another, checkpointed at once.
        w.execute("INSERT INTO polys (fid, geom, pad) VALUES (9002, NULL, 'u3')", []).unwrap();
        let _: (i64, i64, i64) = w.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        let with_u3 = src.read_complete_extent(&req).unwrap();
        assert_eq!(with_u3.features.iter().filter(|f| f.geometry.is_none()).count(), 3);
    }
}
