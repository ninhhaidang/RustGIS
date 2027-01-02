//! Whole-table editing of an existing GeoPackage, with optimistic row versions and atomic saves.

use super::{CHUNK, GpkgSource, err, header_blob, is_empty_blob, quote, split_blob, sql_value, value};
use crate::raster::Crs;
use crate::raster::heights::{HEIGHTS_UNTOLD, HeightFault, TableHeights};
use crate::source::edits::{Conflict, Edits, HeldIn, Saved};
use crate::source::{GeometryLost, SourceInfo};
use crate::{DataError, Feature, Field, Geometry, Result, Shape, Value, Zm, wkb};
use rusqlite::config::DbConfig;
use rusqlite::functions::FunctionFlags;
use rusqlite::types::{Value as Sql, ValueRef};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params, params_from_iter};
use rustgis_geom::Extent;
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::Duration;

/// A whole-table editing session is bounded, unlike a streamed map source.
pub const MAX_EDITABLE: usize = 100_000;

/// Rows loaded for editing, including geometry-less rows but excluding unreadable geometries.
pub struct Editable {
    pub features: Vec<Feature>,
    pub versions: Vec<(u64, i64)>,
    /// The keys of the rows that hold more than their features do ([`Saved::not_whole`]).
    pub not_whole: BTreeSet<u64>,
    /// The durable table marker from the same read transaction as the rows.
    pub revision: String,
    pub matched: u64,
    pub skipped: u64,
    /// Values in date fields that weren't dates and are read as null, by field
    /// ([`crate::source::Batch::unread_dates`]).
    pub unread_dates: Vec<usize>,
    /// Date-times rounded to the microsecond, by field ([`crate::source::Batch::rounded_dates`]).
    pub rounded_dates: Vec<usize>,
    /// Text values that aren't valid UTF-8, by field ([`crate::source::Batch::not_utf8`]).
    pub not_utf8: Vec<usize>,
    /// Rows whose geometry kept only some of its parts ([`crate::source::part_kept_note`]).
    pub part_kept: usize,
    /// What else the read lost, each kind counted.
    pub notes: crate::loss::Notes,
    pub writable: bool,
}

/// Stored row versions and snapshots, read in the write transaction before it commits.
#[derive(Debug)]
pub struct SavedRows {
    pub changes: Saved,
    /// Rows the table gained and lost in the transaction, those a trigger wrote included.
    pub rows_added: u64,
    pub rows_removed: u64,
    /// Requested snapshots, followed by final snapshots of trigger-affected resident keys.
    /// Attributes follow supplied fields; absent columns retain submitted values when available.
    pub features: Vec<Feature>,
    /// Affected known resident keys absent after triggers, in unsigned key order.
    pub removed: Vec<u64>,
    /// Known resident keys replaced by a trigger (via INSERT, DELETE+INSERT, INSERT OR REPLACE,
    /// or a key-changing UPDATE) and still present after triggers, in unsigned key order.
    pub replaced: Vec<u64>,
    /// Supplied field positions that have no stored column.
    pub unstored_fields: Vec<usize>,
    pub revision: String,
    /// Per supplied field, date-times written in UTC that had another offset
    /// ([`crate::io::offset_dates`]): only values the save wrote.
    pub utc_dates: Vec<usize>,
    /// For each of the layer's fields with a time zone set, the date-times without one of their own
    /// that were written: the clock time is kept, the field's zone isn't.
    pub zone_left_out: Vec<usize>,
    /// Per supplied field, date-times written rounded to the millisecond
    /// ([`crate::io::fine_dates`]): only values the save wrote.
    pub fine_dates: Vec<usize>,
    /// Per supplied field, stored values read back as null because they aren't dates
    /// ([`crate::source::unread_dates_note`]), counted as [`SavedRows::rounded_dates`] is.
    pub unread_dates: Vec<usize>,
    /// Per supplied field, date-times read back rounded to the microsecond
    /// ([`crate::source::rounded_dates_note`]), except a stored value an updated row held before
    /// the save: the load said those. A row only a trigger touched wasn't read before the save, so
    /// its rounded values are counted even when unchanged, and may be said again.
    pub rounded_dates: Vec<usize>,
    /// Per supplied field, text read back that isn't valid UTF-8 ([`crate::source::not_utf8_note`]),
    /// counted as [`SavedRows::rounded_dates`] is.
    pub not_utf8: Vec<usize>,
    /// Rows read back whose geometry kept only some of its parts
    /// ([`crate::source::part_kept_note`]), except updated rows whose stored geometry the save left
    /// as it was: the load said those.
    pub part_kept: usize,
    /// What else the rows read back lost, counted as [`SavedRows::part_kept`] is.
    pub notes: crate::loss::Notes,
    /// Rows written, by key, whose heights (the first) or measures (the second) were left out: the
    /// table is declared without them.
    pub zm_left_out: HashMap<u64, (bool, bool)>,
    /// Rows in `features` whose stored geometry isn't the one the save wrote or left: a trigger
    /// wrote another.
    pub geometry_by_trigger: HashSet<u64>,
    /// Rows a trigger gave heights or measures while the save wrote another row, which the save
    /// then wrote its own geometry over.
    pub zm_written_over: usize,
    /// False when a row that can't be read kept the save from working out the table's bounds.
    pub bounds_exact: bool,
}

/// An existing feature table; its read connection is never reused for writes.
pub struct EditTable {
    src: GpkgSource,
    path: PathBuf,
    columns: Vec<String>,
    geometry_type: String,
    srs_id: i64,
    z: i64,
    m: i64,
}

impl EditTable {
    pub fn open(path: &Path, table: &str) -> Result<Self> {
        let src = GpkgSource::open(path, Some(table))?;
        // Only a feature table is edited as a layer.
        if src.info.format == crate::source::GPKG_TABLE_FORMAT {
            let features = super::layers(path)?.join(", ");
            return Err(DataError::Format(format!("no feature table '{table}' (tables: {features})")));
        }
        let (columns, geometry_type, srs_id, z, m) = {
            let guard = src.conn.lock().map_err(|_| DataError::Format("GeoPackage connection poisoned".into()))?;
            let conn = guard.as_ref().ok_or_else(|| DataError::Format("GeoPackage connection closed".into()))?;
            let cols = table_columns(conn, &src.table)?;
            let mut keys = cols.iter().filter(|c| c.pk > 0);
            let key = keys.next();
            if keys.next().is_some()
                || !key.is_some_and(|c| c.ty.trim().eq_ignore_ascii_case("INTEGER") && src.pk.as_deref() == Some(c.name.as_str()))
            {
                return Err(DataError::Format(format!("{table}: no INTEGER PRIMARY KEY, so its rows can't be told apart to save")));
            }
            let (ty, srs, z, m) = conn
                .query_row("SELECT geometry_type_name, srs_id, z, m FROM gpkg_geometry_columns WHERE table_name = ?1", [&src.table], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?))
                })
                .map_err(err)?;
            (cols.into_iter().map(|c| c.name).collect(), ty.to_ascii_uppercase(), srs, z, m)
        };
        Ok(Self { src, path: path.to_path_buf(), columns, geometry_type, srs_id, z, m })
    }

    pub fn info(&self) -> &SourceInfo {
        &self.src.info
    }

    pub fn crs(&self) -> Option<Crs> {
        (!self.src.reproject.is_lonlat()).then_some(self.src.reproject.crs)
    }

    /// The system its rows are read in and written back from: the table's own (its `srs_id`), as
    /// a file's coordinates are kept.
    pub fn coord_crs(&self) -> Crs {
        self.src.reproject.crs
    }

    pub fn table(&self) -> &str {
        &self.src.table
    }

    pub fn key(&self) -> &str {
        self.src.pk.as_deref().unwrap_or("")
    }

    pub fn geometry_column(&self) -> &str {
        self.src.geom.as_deref().unwrap_or_default()
    }

    pub fn srs_id(&self) -> i64 {
        self.srs_id
    }

    /// The declared geometry type (uppercase), Z and M flags as read when opened.
    pub fn declaration(&self) -> (&str, i64, i64) {
        (&self.geometry_type, self.z, self.m)
    }

    /// Reads up to `limit` rows for editing, with their versions, in one snapshot; rows with a
    /// geometry that can't be read are counted, and dates that aren't ones read as null and counted.
    pub fn read_editable(&self, limit: usize) -> Result<Editable> {
        let guard = self.src.conn.lock().map_err(|_| DataError::Format("GeoPackage connection poisoned".into()))?;
        let conn = guard.as_ref().ok_or_else(|| DataError::Format("GeoPackage connection closed".into()))?;
        // Count and baseline come from the same snapshot, even if another process is writing.
        let tx = conn.unchecked_transaction().map_err(err)?;
        let matched = tx.query_row(&format!("SELECT COUNT(*) FROM {}", quote(self.table())), [], |r| r.get::<_, i64>(0)).map_err(err)?;
        let matched = u64::try_from(matched).map_err(|_| DataError::Format("GeoPackage: negative row count".into()))?;
        let (key, geom) = self.positions(&self.columns)?;
        let attrs = self
            .info()
            .fields
            .iter()
            .map(|f| self.columns.iter().position(|c| c.eq_ignore_ascii_case(&f.name)).ok_or_else(|| self.shape_error()))
            .collect::<Result<Vec<_>>>()?;
        let mut out = Editable {
            features: Vec::new(),
            versions: Vec::new(),
            not_whole: BTreeSet::new(),
            revision: self.revision(&tx)?,
            matched,
            skipped: 0,
            unread_dates: Vec::new(),
            rounded_dates: Vec::new(),
            not_utf8: Vec::new(),
            part_kept: 0,
            notes: crate::loss::Notes::new(),
            writable: std::fs::metadata(&self.path).is_ok_and(|m| !m.permissions().readonly()),
        };
        // Curves grow up to 64 times as segments, which the limit on rows doesn't bound.
        let budget = super::super::read_budget::reserve();
        let mut segments = 0u64;
        {
            let mut st = tx
                .prepare(&format!(
                    "SELECT {} FROM {} ORDER BY {} LIMIT ?1",
                    select_list(&self.columns),
                    quote(self.table()),
                    quote(self.key())
                ))
                .map_err(err)?;
            let mut rows = st.query([limit.clamp(1, MAX_EDITABLE) as i64]).map_err(err)?;
            while let Some(row) = rows.next().map_err(err)? {
                crate::progress::check()?;
                let id = row.get::<_, i64>(key).map_err(err)?.cast_unsigned();
                let stored = row.get_ref(geom).map_err(err)?;
                let (geometry, lost) = match self.geometry(stored, &Held { crs: self.coord_crs(), way: Way::Own, heights: None }) {
                    Ok(read) => read,
                    Err(Unread::NoMemory(e)) => return Err(super::super::gpkg_blob::at_row(id.cast_signed(), e)),
                    Err(Unread::Unreadable | Unread::Unconverted | Unread::Height) => {
                        out.skipped += 1;
                        continue;
                    }
                };
                out.part_kept += usize::from(lost.part);
                out.notes.count_infinite_zm(lost.infinite.into());
                out.notes.count_curves(lost.curved.into());
                let mut hash = FNV_OFFSET;
                for i in 0..self.columns.len() {
                    hash_value(&mut hash, row.get_ref(i).map_err(err)?);
                }
                let mut values = Vec::with_capacity(attrs.len());
                for (k, (f, &i)) in self.info().fields.iter().zip(&attrs).enumerate() {
                    values.push(value(
                        row.get_ref(i).map_err(err)?,
                        f.ty,
                        &mut out.unread_dates,
                        Some(&mut out.rounded_dates),
                        &mut out.not_utf8,
                        k,
                    ));
                }
                let feature = Feature::with_shape(id, geometry, values);
                if lost.curved {
                    segments = segments.saturating_add(super::super::chunk_memory::feature_bytes(&feature) as u64);
                    if segments > budget.bytes() {
                        let why = super::super::whole_read_refusal_of(self.table(), budget.bytes(), budget.cap());
                        return Err(DataError::Format(format!(
                            "{why} Its curves take more than that as straight segments. Lower Most rows (\"limit\" in a command) to load fewer."
                        )));
                    }
                }
                if lost.part || lost.curve_type {
                    out.not_whole.insert(id);
                }
                out.versions.push((id, hash.cast_signed()));
                out.features.push(feature);
            }
        }
        tx.commit().map_err(err)?;
        Ok(out)
    }

    /// Returns conflicts without changing anything; every other failure also rolls back the save.
    /// `reserved` must include every loaded baseline key, including rows not changed by this save.
    /// Pending inserts also require `expected_revision` to match the durable loaded table marker.
    /// New positive keys exceed those keys, the table's current maximum and its AUTOINCREMENT
    /// history. Stored snapshots and their versions are decoded together before commit; an
    /// unreadable or trigger-removed row aborts the whole transaction.
    ///
    /// `held` is the system the edits' geometry is in, which the rows returned are given in too:
    /// the table's own ([`Self::coord_crs`]); longitude/latitude, as a layer a project saved
    /// before RustGIS kept a table's own coordinates holds it; or another, converted straight to
    /// and from the table's. A geometry is written only when it differs from the stored one in
    /// `held`, so an attribute edit leaves it as stored. Its heights are converted with it when the
    /// layer and the table say they are in two vertical systems, or above the ellipsoids of two
    /// datums; otherwise they keep their numbers.
    pub fn save<'h>(
        &self,
        edits: &Edits,
        fields: &[Field],
        reserved: impl Iterator<Item = u64>,
        expected_revision: &str,
        held: impl Into<HeldIn<'h>>,
    ) -> Result<std::result::Result<SavedRows, Vec<Conflict>>> {
        let how = &self.held(held.into())?;
        // Under the run's guard and the one the table was opened under, as it and its journal are
        // opened to write (#4005).
        crate::open_guard::check_sqlite(&self.path)?;
        self.src.guard.check_sqlite(&self.path)?;
        super::refuse_super_journal(&self.path)?;
        let mut conn =
            Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(err)?;
        conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true).map_err(err)?;
        conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false).map_err(err)?;
        conn.busy_timeout(Duration::from_secs(5)).map_err(err)?;
        register_functions(&conn)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(err)?;
        let revision = self.revision(&tx)?;
        if !edits.inserts.is_empty() && revision != expected_revision {
            return Err(DataError::Format(format!(
                "{}: the source table changed since it was loaded; refusing stale inserts, so nothing was saved. Discard Edits loads it again",
                self.table()
            )));
        }
        let (geometry_type, srs_id, z, m) = tx
            .query_row(
                "SELECT geometry_type_name, srs_id, z, m FROM gpkg_geometry_columns WHERE lower(table_name) = lower(?1)",
                [self.table()],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?)),
            )
            .map_err(err)?;
        if srs_id != self.srs_id {
            return Err(DataError::Format(format!(
                "{}: its SRS changed since it was loaded, so nothing was saved. Discard Edits loads it again",
                self.table()
            )));
        }
        if !geometry_type.eq_ignore_ascii_case(&self.geometry_type) || z != self.z || m != self.m {
            return Err(self.shape_error());
        }
        let columns: Vec<String> = table_columns(&tx, self.table())?.into_iter().map(|c| c.name).collect();
        let (key, geom) = self.positions(&columns)?;
        let residents: HashMap<i64, ResidentWrite> = reserved
            .map(u64::cast_signed)
            .chain(edits.updates.iter().map(|(f, _)| f.id.cast_signed()))
            .chain(edits.deletes.iter().map(|(k, _)| k.cast_signed()))
            .map(|k| (k, ResidentWrite::default()))
            .collect();
        let reserved_high_water = if edits.inserts.is_empty() { 0 } else { residents.keys().copied().max().unwrap_or(0).max(0) };
        // Residents already gone (deleted elsewhere since loading) aren't evicted by this save.
        let absent_before = self.missing_keys(&tx, &residents.keys().copied().collect::<Vec<_>>())?;
        let feature_writes = watch_feature_writes(&tx, self.table(), self.key(), self.geometry_column(), residents)?;
        let mut direct_changes = 0_u64;
        let mut saved = Saved::default();
        let mut targets = Vec::new();
        let mut snapshot_columns = Vec::new();
        let mut unstored_fields = Vec::new();
        for (i, f) in fields.iter().enumerate() {
            if let Some(c) = columns.iter().position(|c| c.eq_ignore_ascii_case(&f.name)) {
                snapshot_columns.push((i, c));
                if c != key && c != geom {
                    targets.push((i, c));
                } else {
                    saved.skipped_fields.push(f.name.clone());
                }
            } else {
                saved.skipped_fields.push(f.name.clone());
                unstored_fields.push(i);
            }
        }
        let keys: Vec<i64> =
            edits.updates.iter().map(|(f, _)| f.id.cast_signed()).chain(edits.deletes.iter().map(|(k, _)| k.cast_signed())).collect();
        let current = self.fetch_rows(&tx, &columns, key, &keys)?;
        let mut conflicts = Vec::new();
        for (k, version) in edits.updates.iter().map(|(f, v)| (f.id, *v)).chain(edits.deletes.iter().copied()) {
            match current.get(&k.cast_signed()) {
                None => conflicts.push(Conflict::Deleted(k)),
                Some(row) if fingerprint(row.iter().map(ValueRef::from)) != version => conflicts.push(Conflict::Changed(k)),
                Some(_) => {}
            }
        }
        if !conflicts.is_empty() {
            return Ok(Err(conflicts));
        }

        let table = quote(self.table());
        let pk = quote(self.key());
        let mut spatial_changed = !edits.inserts.is_empty() || !edits.deletes.is_empty();
        let mut utc_dates = vec![0usize; fields.len()];
        let mut zone_left_out = vec![0usize; fields.len()];
        let mut fine_dates = vec![0usize; fields.len()];
        let (mut unread_dates, mut rounded_dates, mut not_utf8) = (Vec::new(), Vec::new(), Vec::new());
        let mut ignored_updates = 0usize;
        // Reuse one row of field indices. Count date losses only after SQLite applies the update.
        let mut changed_fields = Vec::new();
        // The geometry, hashed, the save wrote in each row it gave one, or none to a new row.
        let mut own_geometry = HashMap::with_capacity(edits.inserts.len());
        // The heights a trigger gave a row that the save's own write replaced.
        let mut written_over: HashMap<i64, Zm> = HashMap::new();
        let mut zm_left_out = HashMap::new();
        let mut curved = Vec::new();
        for (f, _) in &edits.updates {
            let row = current.get(&f.id.cast_signed()).ok_or_else(|| self.shape_error())?;
            let mut sets = Vec::new();
            let mut args = Vec::new();
            changed_fields.clear();
            for &(i, c) in &targets {
                let field = fields.get(i).ok_or_else(|| self.shape_error())?;
                let old = row.get(c).ok_or_else(|| self.shape_error())?;
                let attr = f.attrs.get(i).unwrap_or(&Value::Null);
                // A stored date that isn't one reads as null and is kept unless edited; one with
                // digits past the microsecond reads rounded, as the load showed it, so it is kept too.
                let previous = value(ValueRef::from(old), field.ty, &mut Vec::new(), Some(&mut Vec::new()), &mut Vec::new(), 0);
                let same_nan = matches!((&previous, attr), (Value::Float(a), Value::Float(b)) if a.is_nan() && b.is_nan());
                if previous != *attr && !same_nan {
                    sets.push(format!("{} = ?", quote(columns.get(c).ok_or_else(|| self.shape_error())?)));
                    args.push(sql_value(attr.view(), field.ty));
                    changed_fields.push(i);
                }
            }
            let old = ValueRef::from(row.get(geom).ok_or_else(|| self.shape_error())?);
            let (stored, lost) = self.geometry(old, how).map_err(|why| self.unread(f.id, how, why))?;
            let (stored, held) = stored.map(Shape::into_parts).unzip();
            let held = held.flatten();
            let given = f.zm();
            let zm = self.storable(given, held.as_ref())?;
            // Another computer can work out a curve's segments with other last digits, which isn't an edit.
            let as_stored = |stored: Option<&Geometry>| {
                stored == f.geometry.as_ref() || lost.curved && stored.zip(f.geometry.as_ref()).is_some_and(|(a, b)| wkb::alike(a, b))
            };
            // Without any, as a layer saved by a RustGIS that read none has them, the row's own stay
            // as they are while its places do.
            let mut geometry_changed = !as_stored(stored.as_ref()) || zm.is_some() && zm.as_deref() != held.as_ref();
            // Placed by a RustGIS that converted x and y without the height, centimetres off: not an edit.
            // Only where a height has one number in both, or one edited to the table's would pass for it.
            if geometry_changed
                && how.heights.as_ref().is_some_and(|heights| !heights.moves_heights())
                && let Ok((Some(flat), ..)) = self.geometry_by(old, how, false)
            {
                geometry_changed = !as_stored(Some(flat.geometry())) || zm.is_some() && flat.zm() != zm.as_deref();
            }
            spatial_changed |= geometry_changed;
            if let Some(kinds) = crate::source::edits::left_out(given, zm.as_deref()) {
                zm_left_out.insert(f.id, kinds);
            }
            let mut over = None;
            if geometry_changed {
                // Refused after the loop, so that one error covers all such rows.
                if lost.curve_type {
                    curved.push(f.id);
                    continue;
                }
                // Both checks are of the row as it was before the save: a trigger lifts neither.
                let blob = self.geometry_blob(f.geometry.as_ref(), zm.as_deref(), Some((f.id, held.as_ref(), lost.part)), how)?;
                // The write of an earlier row can have set off a trigger that gave this one heights,
                // which this write goes over.
                if feature_writes.geometry_before(f.id.cast_signed())?.is_some()
                    && let Some(now) = self.stored_geometry(&tx, f.id.cast_signed())?
                    && let Ok((Some(now), ..)) = self.geometry(ValueRef::from(&now), how)
                    && let Some(now) = now.into_parts().1
                    && Some(&now) != held.as_ref()
                {
                    over = now.replaced_by(zm.as_deref());
                }
                own_geometry.insert(f.id.cast_signed(), fingerprint(std::iter::once(ValueRef::from(&blob))));
                // Of one the load said a loss of, whether a trigger puts it back matters.
                if lost == GeometryLost::default() {
                    feature_writes.writes_geometry(f.id.cast_signed())?;
                }
                sets.push(format!("{} = ?", quote(self.geometry_column())));
                args.push(blob);
            }
            if sets.is_empty() {
                saved.unchanged += 1;
                continue;
            }
            args.push(Sql::Integer(f.id.cast_signed()));
            let wrote =
                tx.execute(&format!("UPDATE {table} SET {} WHERE {pk} = ?", sets.join(", ")), params_from_iter(args)).map_err(err)?;
            if let Some(heights) = &how.heights {
                heights.settle(wrote > 0);
            }
            if wrote == 0 {
                // The submitted geometry was never written. Use the observer to tell whether a
                // trigger changed the stored one, so layer-only Z/M can stay at unchanged vertices.
                own_geometry.remove(&f.id.cast_signed());
                ignored_updates += 1;
                continue;
            }
            if let Some(over) = over {
                written_over.insert(f.id.cast_signed(), over);
            }
            direct_changes += wrote as u64;
            saved.updated += 1;
            for &i in &changed_fields {
                let field = fields.get(i).ok_or_else(|| self.shape_error())?;
                let attr = f.attrs.get(i).unwrap_or(&Value::Null);
                count_utc(&mut utc_dates, &mut fine_dates, i, attr, field.ty);
                count_unzoned(&mut zone_left_out, i, attr, field);
            }
        }
        if !curved.is_empty() {
            return Err(DataError::Format(crate::source::edits::curves_refused(&curved)));
        }
        // What the updated rows held before the save, to tell a value the save changed from one the
        // load already said. Only a value a read can say something of is kept (see `said`); the
        // deleted rows and the rest of each row aren't.
        let updated: std::collections::HashSet<i64> = edits.updates.iter().map(|(f, _)| f.id.cast_signed()).collect();
        let decimal: std::collections::HashSet<usize> = snapshot_columns
            .iter()
            .filter(|(i, _)| fields.get(*i).is_some_and(|f| f.ty == crate::FieldType::Double))
            .map(|&(_, c)| c)
            .collect();
        let dated: std::collections::HashSet<usize> = snapshot_columns
            .iter()
            .filter(|(i, _)| fields.get(*i).is_some_and(|f| matches!(f.ty, crate::FieldType::Date | crate::FieldType::DateTime)))
            .map(|&(_, c)| c)
            .collect();
        let text: std::collections::HashSet<usize> = snapshot_columns
            .iter()
            .filter(|(i, _)| fields.get(*i).is_some_and(|f| f.ty == crate::FieldType::Text))
            .map(|&(_, c)| c)
            .collect();
        // A date column's every cell, as before (a number there isn't a date either); text in a
        // number or yes/no column; a blob anywhere (in a text column, its bytes may not be UTF-8);
        // a whole number in a decimal column. Text in a text column was read as UTF-8 here
        // already, so nothing is said of it and it isn't kept.
        let said = |c: usize, v: &Sql| {
            dated.contains(&c)
                || matches!(v, Sql::Blob(_))
                || matches!(v, Sql::Text(_)) && !text.contains(&c)
                || matches!(v, Sql::Integer(_)) && decimal.contains(&c)
        };
        let columns_kept: std::collections::HashSet<usize> = snapshot_columns.iter().map(|&(_, c)| c).collect();
        // Moved out of the rows read, which aren't needed past here: no second copy.
        let before: std::collections::HashMap<(i64, usize), Sql> = current
            .into_iter()
            .filter(|(k, _)| updated.contains(k))
            .flat_map(|(k, row)| {
                row.into_iter().enumerate().filter(|(c, v)| columns_kept.contains(c) && said(*c, v)).map(move |(c, v)| ((k, c), v))
            })
            .collect();
        // Reserve the loaded baseline as well as live and historical keys. A deleted source row
        // can still be present in the layer, so SQLite's ordinary rowid allocation is not enough.
        let mut high_water = 0;
        if !edits.inserts.is_empty() {
            high_water = reserved_high_water;
            let current_max: Option<i64> = tx.query_row(&format!("SELECT max({pk}) FROM {table}"), [], |r| r.get(0)).map_err(err)?;
            high_water = high_water.max(current_max.unwrap_or(0));
            let has_sequence: bool = tx
                .query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'sqlite_sequence')", [], |r| r.get(0))
                .map_err(err)?;
            if has_sequence {
                let sequence: Option<i64> = tx
                    .query_row("SELECT max(seq) FROM sqlite_sequence WHERE lower(name) = lower(?1)", [self.table()], |r| r.get(0))
                    .map_err(err)?;
                high_water = high_water.max(sequence.unwrap_or(0));
            }
        }
        for f in &edits.inserts {
            let new_key = high_water.checked_add(1).ok_or_else(|| {
                DataError::Format(format!("{}: no positive INTEGER PRIMARY KEY remains above the reserved keys", self.table()))
            })?;
            high_water = new_key;
            let mut names = vec![pk.clone()];
            let mut args = vec![Sql::Integer(new_key)];
            let mut geometry = fingerprint(std::iter::once(ValueRef::Null));
            if let Some(g) = &f.geometry {
                let given = f.zm();
                let zm = self.storable(given, None)?;
                if let Some(kinds) = crate::source::edits::left_out(given, zm.as_deref()) {
                    zm_left_out.insert(new_key.cast_unsigned(), kinds);
                }
                let blob = self.geometry_blob(Some(g), zm.as_deref(), None, how)?;
                geometry = fingerprint(std::iter::once(ValueRef::from(&blob)));
                names.push(quote(self.geometry_column()));
                args.push(blob);
            }
            own_geometry.insert(new_key, geometry);
            for &(i, c) in &targets {
                let attr = f.attrs.get(i).unwrap_or(&Value::Null);
                if *attr != Value::Null {
                    let field = fields.get(i).ok_or_else(|| self.shape_error())?;
                    names.push(quote(columns.get(c).ok_or_else(|| self.shape_error())?));
                    args.push(sql_value(attr.view(), field.ty));
                    count_utc(&mut utc_dates, &mut fine_dates, i, attr, field.ty);
                    count_unzoned(&mut zone_left_out, i, attr, field);
                }
            }
            feature_writes.expect_insert(new_key)?;
            let sql = format!("INSERT INTO {table} ({}) VALUES ({})", names.join(", "), vec!["?"; names.len()].join(", "));
            let inserted = tx.execute(&sql, params_from_iter(args)).map_err(err)?;
            if inserted == 0 {
                feature_writes.insert_ignored(new_key)?;
            }
            if let Some(heights) = &how.heights {
                heights.settle(inserted > 0);
            }
            direct_changes += inserted as u64;
            let key = new_key;
            saved.inserted.push((f.id, key.cast_unsigned()));
        }
        for (k, _) in &edits.deletes {
            let deleted = tx.execute(&format!("DELETE FROM {table} WHERE {pk} = ?1"), [k.cast_signed()]).map_err(err)?;
            direct_changes += deleted as u64;
        }
        // Spatial/metadata repair must not itself trigger more feature writes after the snapshot.
        feature_writes.allowed.store(false, Ordering::Relaxed);
        let affected = feature_writes.affected()?;
        // A conflict-REPLACE delete fires no delete trigger (recursive_triggers is off), so a
        // resident row it evicted is found only by checking each unmarked resident still exists.
        let unmarked: Vec<i64> = feature_writes.unmarked()?.into_iter().filter(|k| absent_before.binary_search(k).is_err()).collect();
        let evicted = self.missing_keys(&tx, &unmarked)?;
        let mut keys: Vec<i64> = edits
            .updates
            .iter()
            .map(|(f, _)| f.id.cast_signed())
            .chain(saved.inserted.iter().map(|(_, k)| k.cast_signed()))
            .chain(edits.deletes.iter().map(|(k, _)| k.cast_signed()))
            .collect();
        keys.sort_unstable();
        keys.dedup();
        let additional: Vec<i64> = affected.iter().copied().filter(|k| keys.binary_search(k).is_err()).collect();
        keys.extend(&additional);
        let rows = self.fetch_rows(&tx, &columns, key, &keys)?;
        let mut removed: Vec<u64> = affected.iter().filter(|k| !rows.contains_key(*k)).chain(&evicted).map(|k| k.cast_unsigned()).collect();
        removed.sort_unstable();
        removed.dedup();
        let mut replaced: Vec<u64> =
            feature_writes.replaced()?.into_iter().filter(|k| rows.contains_key(k)).map(|k| k.cast_unsigned()).collect();
        replaced.sort_unstable();
        replaced.dedup();
        saved.deleted = edits.deletes.iter().filter(|(k, _)| !rows.contains_key(&k.cast_signed())).count();
        let mut features = Vec::with_capacity(keys.len());
        let mut geometry_by_trigger = HashSet::new();
        let (mut part_kept, mut zm_written_over) = (0usize, 0usize);
        let mut notes = crate::loss::Notes::new();
        if ignored_updates > 0 {
            let count = ignored_updates;
            let what = if count == 1 { "update" } else { "updates" };
            notes.push(crate::loss::Note::loss(
                crate::loss::LossCode::ChangedDatabase,
                format!("the layer shows the stored values for {count} GeoPackage {what} skipped by a trigger"),
            ));
        }
        let originals = edits
            .updates
            .iter()
            .map(|(f, _)| (Some(f), f.id.cast_signed()))
            .chain(edits.inserts.iter().zip(&saved.inserted).map(|(f, (_, k))| (Some(f), k.cast_signed())))
            .chain(edits.deletes.iter().filter(|(k, _)| rows.contains_key(&k.cast_signed())).map(|(k, _)| (None, k.cast_signed())))
            .chain(additional.iter().filter(|k| rows.contains_key(*k)).map(|k| (None, *k)));
        for (original, k) in originals {
            let row = rows.get(&k).ok_or_else(|| DataError::Format(format!("row {k}: it was removed while saving")))?;
            let read_back = ValueRef::from(row.get(geom).ok_or_else(|| self.shape_error())?);
            let (geometry, lost) = self.geometry(read_back, how).map_err(|why| match (&how.way, why) {
                (_, Unread::Height) => DataError::Format(format!("row {k}: {}, so nothing was saved", how.height_unread())),
                (Way::Other { .. }, Unread::Unconverted) => DataError::Format(format!(
                    "row {k}: its stored geometry can't be converted to {}, so nothing was saved",
                    how.crs.label()
                )),
                (_, Unread::NoMemory(e)) => super::super::gpkg_blob::at_row(k, e),
                _ => DataError::Format(format!("row {k}: its stored geometry can't be read, so nothing was saved")),
            })?;
            // Unless a trigger put them back after the save's write.
            let zm = geometry.as_ref().and_then(Shape::zm);
            zm_written_over += usize::from(written_over.get(&k).is_some_and(|given| given.lost_in(zm)));
            let now = || fingerprint(std::iter::once(read_back));
            // Nobody wrote it another, or a trigger put the first one back.
            let first = feature_writes.geometry_before(k)?.is_none_or(|before| before.is_some_and(|before| before == now()));
            if own_geometry.get(&k).map_or(!first, |own| *own != now()) {
                geometry_by_trigger.insert(k.cast_unsigned());
            }
            // Said at the load, for an updated row whose geometry is still the one read then.
            let as_loaded = original.is_some() && first;
            if lost != GeometryLost::default() && !as_loaded {
                part_kept += usize::from(lost.part);
                notes.count_infinite_zm(lost.infinite.into());
                notes.count_curves(lost.curved.into());
            }
            let mut feature = Feature::with_shape(k.cast_unsigned(), geometry, vec![Value::Null; fields.len()]);
            if let Some(original) = original {
                for &i in &unstored_fields {
                    if let (Some(target), Some(submitted)) = (feature.attrs.get_mut(i), original.attrs.get(i)) {
                        target.clone_from(submitted);
                    }
                }
            }
            for &(i, c) in &snapshot_columns {
                let field = fields.get(i).ok_or_else(|| self.shape_error())?;
                let attr = feature.attrs.get_mut(i).ok_or_else(|| self.shape_error())?;
                // Read as the load reads it: rounded past the microsecond, and null for a stored
                // value that isn't a date. Counted unless the stored value is the one this row held
                // before the save, which the load already said; an inserted row, or one only a
                // trigger touched, wasn't read before, so it is said.
                let stored = row.get(c).ok_or_else(|| self.shape_error())?;
                let (mut unread, mut rounded, mut bad_text) = (Vec::new(), Vec::new(), Vec::new());
                let read = value(ValueRef::from(stored), field.ty, &mut unread, Some(&mut rounded), &mut bad_text, i);
                if before.get(&(k, c)) != Some(stored) {
                    crate::source::add_unread_dates(&mut unread_dates, &unread);
                    crate::source::add_unread_dates(&mut rounded_dates, &rounded);
                    crate::source::add_unread_dates(&mut not_utf8, &bad_text);
                }
                *attr = read;
            }
            saved.not_whole.push((k.cast_unsigned(), lost.part || lost.curve_type));
            saved.versions.push((k.cast_unsigned(), fingerprint(row.iter().map(ValueRef::from))));
            features.push(feature);
        }
        // Standard spatial triggers only write the R-tree. A trigger that writes feature rows
        // can affect keys outside this edit batch, so those saves need a complete spatial scan.
        let rebuild = feature_writes.count.load(Ordering::Relaxed) != direct_changes || !evicted.is_empty();
        let mut written_extent = Extent::EMPTY;
        if rebuild {
            written_extent = rebuild_spatial(&tx, self.table(), self.key(), self.geometry_column(), self.src.rtree.as_deref())?;
        } else {
            for k in keys {
                let extent = rows
                    .get(&k)
                    .map(|row| stored_extent(ValueRef::from(row.get(geom).ok_or_else(|| self.shape_error())?), k, false))
                    .transpose()?
                    .unwrap_or(Extent::EMPTY);
                maintain_rtree(&tx, self.src.rtree.as_deref(), k, &extent)?;
            }
        }
        let unknown_bounds: bool = tx
            .query_row(
                "SELECT min_x IS NULL OR min_y IS NULL OR max_x IS NULL OR max_y IS NULL
             FROM gpkg_contents WHERE lower(table_name) = lower(?1)",
                [self.table()],
                |r| r.get(0),
            )
            .map_err(err)?;
        let mut bounds_exact = true;
        if rebuild || spatial_changed || unknown_bounds {
            // Ordinary saves keep unreadable rows and index entries untouched, while bounds
            // fold every readable native extent once (including untouched rows). A row that can't be
            // read lies somewhere in the stored bounds, so beside one they only grow, and unknown ones
            // stay unknown.
            let (extent, all) = if rebuild { (written_extent, true) } else { readable_bounds(&tx, self.table(), self.geometry_column())? };
            bounds_exact = all;
            let extent = (!extent.is_empty()).then_some(extent);
            let set = |column: &str, new: &str, outer: &str| {
                if all { format!("{column} = {new}") } else { format!("{column} = {outer}({column}, coalesce({new}, {column}))") }
            };
            tx.execute(
                &format!(
                    "UPDATE gpkg_contents SET {}, {}, {}, {} WHERE lower(table_name) = lower(?1)",
                    set("min_x", "?2", "min"),
                    set("min_y", "?3", "min"),
                    set("max_x", "?4", "max"),
                    set("max_y", "?5", "max"),
                ),
                params![self.table(), extent.map(|e| e.min_x), extent.map(|e| e.min_y), extent.map(|e| e.max_x), extent.map(|e| e.max_y)],
            )
            .map_err(err)?;
        }
        tx.execute(
            "UPDATE gpkg_contents SET last_change = strftime('%Y-%m-%dT%H:%M:%fZ',
             CASE WHEN julianday(last_change) >= julianday('now') THEN last_change ELSE 'now' END, '+0.001 seconds')
             WHERE lower(table_name) = lower(?1)",
            [self.table()],
        )
        .map_err(err)?;
        let revision = self.revision(&tx)?;
        // Cancel can have stopped the measuring of a curve, also within a trigger, which leaves it out.
        crate::progress::check()?;
        tx.commit().map_err(err)?;
        if let Some(heights) = &how.heights {
            heights.note(self.table());
        }
        let rows_added = feature_writes.added.load(Ordering::Relaxed);
        // A conflict-REPLACE delete fires no delete trigger: those are the evicted.
        let rows_removed = feature_writes.deleted.load(Ordering::Relaxed).saturating_add(evicted.len() as u64);
        Ok(Ok(SavedRows {
            changes: saved,
            rows_added,
            rows_removed,
            features,
            removed,
            replaced,
            unstored_fields,
            revision,
            utc_dates,
            zone_left_out,
            fine_dates,
            unread_dates,
            rounded_dates,
            not_utf8,
            part_kept,
            notes,
            zm_left_out,
            zm_written_over,
            bounds_exact,
            geometry_by_trigger,
        }))
    }

    fn revision(&self, conn: &Connection) -> Result<String> {
        conn.query_row(
            "SELECT last_change FROM gpkg_contents
             WHERE lower(table_name) = lower(?1) AND julianday(last_change) IS NOT NULL",
            [self.table()],
            |r| r.get(0),
        )
        .map_err(|e| DataError::Format(format!("{}: missing or invalid GeoPackage last_change: {e}", self.table())))
    }

    fn shape_error(&self) -> DataError {
        DataError::Format(format!("{} changed shape since it was loaded; Discard Edits loads it again", self.table()))
    }

    fn positions(&self, columns: &[String]) -> Result<(usize, usize)> {
        let key = columns.iter().position(|c| c.eq_ignore_ascii_case(self.key()));
        let geom = columns.iter().position(|c| c.eq_ignore_ascii_case(self.geometry_column()));
        key.zip(geom).ok_or_else(|| self.shape_error())
    }

    /// How edits held in `held` meet the table's coordinates.
    fn held(&self, given: HeldIn<'_>) -> Result<Held> {
        let (own, held) = (self.coord_crs(), given.crs);
        // Edits held in longitude/latitude of a table now read as a local engineering drawing (one
        // in the undefined Cartesian system an older version took for longitude/latitude, #1971)
        // would be written as Web Mercator metres: refused, the table left as it was.
        if let Some(why) = held.engineering_mismatch(own) {
            return Err(DataError::Format(format!(
                "{}: {why}; add the table again with Add Data to edit it in its own metres",
                self.table()
            )));
        }
        let failed = |e: String| {
            DataError::Format(format!(
                "{}: the edits are in {}, which can't be converted to {}: {e}",
                self.table(),
                held.label(),
                own.label()
            ))
        };
        let way = if held == own {
            Way::Own
        } else if held == Crs::LonLat {
            Way::LonLat
        } else {
            Way::Other { to_held: own.to(held).map_err(failed)?, to_table: held.to(own).map_err(failed)? }
        };
        let heights = TableHeights::between(given, own, self.info().crs_block.as_ref());
        Ok(Held { crs: held, way, heights })
    }

    /// A stored geometry that can't be read, or (in another system) given in `how`'s system.
    fn unread(&self, id: u64, how: &Held, why: Unread) -> DataError {
        match (&how.way, why) {
            (_, Unread::Height) => DataError::Format(format!("row {}: {}", id.cast_signed(), how.height_unread())),
            (Way::Other { .. }, Unread::Unconverted) => {
                DataError::Format(format!("row {}: its stored geometry can't be converted to {}", id.cast_signed(), how.crs.label()))
            }
            (_, Unread::NoMemory(e)) => super::super::gpkg_blob::at_row(id.cast_signed(), e),
            _ => self.shape_error(),
        }
    }

    // `Err` says why a geometry isn't there: unreadable, or (in another system) not converted;
    // `Ok(None)` is a valid NULL or empty geometry. As the table holds it, in longitude/latitude
    // (for a layer a project saved before RustGIS kept a table's own coordinates), or in another
    // system. It comes with what reading it lost.
    fn geometry(&self, v: ValueRef<'_>, how: &Held) -> std::result::Result<(Option<Shape>, GeometryLost), Unread> {
        self.geometry_by(v, how, true)
    }

    /// [`Self::geometry`], its places taken at their heights or (not `at_heights`) by x and y alone,
    /// the heights then the table's.
    fn geometry_by(&self, v: ValueRef<'_>, how: &Held, at_heights: bool) -> std::result::Result<(Option<Shape>, GeometryLost), Unread> {
        match v {
            ValueRef::Null => Ok((None, GeometryLost::default())),
            ValueRef::Blob(b) if is_empty_blob(b) => Ok((None, GeometryLost::default())),
            ValueRef::Blob(b) => {
                let (_, body) = split_blob(b).ok_or(Unread::Unreadable)?;
                let (shape, lost) = wkb::read(body).map_err(Unread::NoMemory)?.ok_or(Unread::Unreadable)?;
                let (g, zm) = shape.into_parts();
                if let Some(both) = how.heights.as_ref().filter(|_| at_heights).and_then(|heights| heights.to_held(&g, zm.as_ref())) {
                    let (g, zm) = both.map_err(|fault| match fault {
                        HeightFault::Place => Unread::Unconverted,
                        HeightFault::Height | HeightFault::Untold => Unread::Height,
                    })?;
                    return Shape::with_zm(g, zm).map(|shape| (Some(shape), lost)).map_err(|_| Unread::Unconverted);
                }
                let placed = match &how.way {
                    Way::Own => Some(g),
                    Way::LonLat => self.src.reproject.to_lonlat_geometry(g),
                    Way::Other { to_held, .. } => to_held.whole_geometry(&g),
                };
                // Converted vertex by vertex, so each still has its own height and measure.
                let shape = placed.and_then(|g| match zm {
                    Some(zm) => Shape::with_zm(g, zm).ok(),
                    None => Some(Shape::flat(g)),
                });
                shape.map(|shape| (Some(shape), lost)).ok_or(Unread::Unconverted)
            }
            _ => Err(Unread::Unreadable),
        }
    }

    /// The heights and measures of `given` that a row holding `held` can: those the table is declared
    /// with, or that the row has all the same. A list with no value (each NaN) is kept, so a row
    /// whose heights were all taken out is saved as the layer has it; a table that needs heights
    /// refuses it ([`Self::geometry_blob`]).
    fn storable<'z>(&self, given: Option<&'z Zm>, held: Option<&Zm>) -> Result<Option<Cow<'z, Zm>>> {
        let Some(given) = given else { return Ok(None) };
        let z = self.z != 0 || held.is_some_and(|h| h.z().is_some());
        let m = self.m != 0 || held.is_some_and(|h| h.m().is_some());
        given.only(z, m).map_err(|_| wkb::no_memory_for_zm())
    }

    /// `g`, with the heights and measures `zm` of its vertices, as the table stores it. For an
    /// update, `row` is the row's key, the heights and measures it has stored and whether its
    /// geometry was read with only some of its parts.
    fn geometry_blob(&self, g: Option<&Geometry>, zm: Option<&Zm>, row: Option<(u64, Option<&Zm>, bool)>, how: &Held) -> Result<Sql> {
        // Check before returning NULL: removing geometry must not silently drop existing Z/M.
        let held = row.and_then(|(_, held, _)| held);
        let lacks = |declared: i64, of: fn(&Zm) -> Option<&[f64]>| {
            let list = zm.and_then(of);
            // A list with no value reads back as none, which isn't what the table needs.
            let valued = list.is_some_and(|v| v.iter().any(|v| !v.is_nan()));
            declared == 1 && !valued || list.is_none() && held.is_some_and(|h| of(h).is_some())
        };
        if lacks(self.z, Zm::z) || lacks(self.m, Zm::m) {
            let message = match row {
                Some((k, ..)) => format!(
                    "row {}: its stored geometry has Z or M values, or its table needs them, and the edited one lacks them, so its geometry can't be saved (its attributes can)",
                    k.cast_signed()
                ),
                None => format!(
                    "{} needs Z or M values, which a new feature lacks, so new features with a geometry can't be saved without them",
                    self.table()
                ),
            };
            return Err(DataError::Format(message));
        }
        // Checked before returning NULL too: the stored parts that weren't read would go with it.
        if let Some((k, _, true)) = row {
            return Err(DataError::Format(crate::source::edits::parts_refused(&format!("row {}", k.cast_signed()))));
        }
        let Some(g) = g else {
            return Ok(Sql::Null);
        };
        // An update's row by its key; an insert is a new feature, which has none yet.
        let subject = || row.map(|(k, ..)| format!("row {}", k.cast_signed())).unwrap_or_else(|| "a new feature".into());
        let unconverted = || DataError::Format(format!("{}: its geometry can't be converted to {}", subject(), self.src.reproject.label()));
        // A coordinate that isn't a number can't be stored (it reads back as an empty or
        // unreadable geometry), nor converted: an infinite one could convert to a finite pole.
        let mut finite = true;
        g.for_each_coord(|c| finite &= c.is_finite());
        if !finite {
            return Err(DataError::Format(format!(
                "{}: its geometry has a coordinate that isn't a number, so it can't be saved",
                subject()
            )));
        }
        // By what the table keeps: a place without a height is read back, and converted, without one, so
        // one the table has no place for isn't used, or each save would move the place by its shift.
        let at_heights = how.heights.as_ref().and_then(|heights| heights.wrote(g, zm)).transpose().map_err(|fault| match fault {
            HeightFault::Place => unconverted(),
            HeightFault::Untold => DataError::Format(format!("{}: {HEIGHTS_UNTOLD}", subject())),
            HeightFault::Height => DataError::Format(format!(
                "{}: it has a height that can't be converted to those of {}: no transformation or geoid model RustGIS has applies there",
                subject(),
                self.table()
            )),
        })?;
        let (native, moved) = match (at_heights, &how.way) {
            (Some((g, zm)), _) => (g, Some(zm)),
            (None, Way::LonLat) => (self.src.reproject.to_native(g).ok_or_else(unconverted)?, None),
            (None, Way::Other { to_table, .. }) => (to_table.whole_geometry(g).ok_or_else(unconverted)?, None),
            (None, Way::Own) => (g.clone(), None),
        };
        let zm = moved.as_ref().or(zm);
        // Converted vertex by vertex: its heights and measures are still one for each.
        if zm.is_some_and(|zm| zm.vertices() != native.coord_count()) {
            return Err(unconverted());
        }
        let body = match (self.geometry_type.as_str(), &native) {
            ("POINT", Geometry::Point(_) | Geometry::MultiPoint(_))
            | ("LINESTRING", Geometry::Line(_))
            | ("POLYGON", Geometry::Polygon(_)) => wkb::encode_single_with(&native, zm).ok_or_else(|| {
                DataError::Format(format!("{}'s {} column holds one part; a feature has several", self.table(), self.geometry_type))
            })?,
            ("MULTIPOINT", Geometry::Point(c)) => wkb::encode_with(&Geometry::MultiPoint(vec![*c]), zm),
            ("MULTIPOINT", Geometry::MultiPoint(_)) | ("MULTILINESTRING", Geometry::Line(_)) | ("MULTIPOLYGON", Geometry::Polygon(_)) => {
                wkb::encode_with(&native, zm)
            }
            ("GEOMETRY", _) => wkb::encode_single_with(&native, zm).unwrap_or_else(|| wkb::encode_with(&native, zm)),
            ("POINT" | "LINESTRING" | "POLYGON" | "MULTIPOINT" | "MULTILINESTRING" | "MULTIPOLYGON", _) => {
                return Err(DataError::Format(format!(
                    "{}'s {} column can't hold this {:?} geometry",
                    self.table(),
                    self.geometry_type,
                    native.kind()
                )));
            }
            // The model has no collection, curve or surface variant to preserve these types.
            _ => return Err(DataError::Format(format!("{}'s {} geometry can't be written by RustGIS", self.table(), self.geometry_type))),
        };
        let srs = i32::try_from(self.srs_id)
            .map_err(|_| DataError::Format(format!("{}: srs_id {} doesn't fit a GeoPackage geometry header", self.table(), self.srs_id)))?;
        let extent = native.extent();
        Ok(Sql::Blob(header_blob(&body, &extent, srs)))
    }

    /// Keys among `keys` with no row now, read through the key column only.
    fn missing_keys(&self, conn: &Connection, keys: &[i64]) -> Result<Vec<i64>> {
        let mut present = std::collections::HashSet::with_capacity(keys.len());
        for chunk in keys.chunks(CHUNK) {
            let pk = quote(self.key());
            let mut st = conn
                .prepare(&format!("SELECT {pk} FROM {} WHERE {pk} IN ({})", quote(self.table()), vec!["?"; chunk.len()].join(",")))
                .map_err(err)?;
            let mut rows = st.query(params_from_iter(chunk.iter())).map_err(err)?;
            while let Some(row) = rows.next().map_err(err)? {
                present.insert(row.get::<_, i64>(0).map_err(err)?);
            }
        }
        let mut missing: Vec<i64> = keys.iter().copied().filter(|k| !present.contains(k)).collect();
        missing.sort_unstable();
        Ok(missing)
    }

    /// The geometry the row `key` holds now, as stored; `None` without the row.
    fn stored_geometry(&self, conn: &Connection, key: i64) -> Result<Option<Sql>> {
        let sql = format!("SELECT {} FROM {} WHERE {} = ?1", quote(self.geometry_column()), quote(self.table()), quote(self.key()));
        conn.query_row(&sql, [key], |r| r.get(0)).optional().map_err(err)
    }

    fn fetch_rows(&self, conn: &Connection, columns: &[String], key: usize, keys: &[i64]) -> Result<HashMap<i64, Vec<Sql>>> {
        let mut out = HashMap::new();
        for chunk in keys.chunks(CHUNK) {
            let mut st = conn
                .prepare(&format!(
                    "SELECT {} FROM {} WHERE {} IN ({})",
                    select_list(columns),
                    quote(self.table()),
                    quote(self.key()),
                    vec!["?"; chunk.len()].join(",")
                ))
                .map_err(err)?;
            let mut rows = st.query(params_from_iter(chunk.iter())).map_err(err)?;
            while let Some(row) = rows.next().map_err(err)? {
                let k = row.get::<_, i64>(key).map_err(err)?;
                let vals = (0..columns.len()).map(|i| row.get(i)).collect::<rusqlite::Result<Vec<Sql>>>().map_err(err)?;
                out.insert(k, vals);
            }
        }
        Ok(out)
    }
}

#[derive(Clone, Copy, Default)]
struct ResidentWrite {
    /// A key the save gives a new row, not written yet: its first insert replaces nothing.
    awaited: bool,
    changed: bool,
    replaced: bool,
    /// The save writes its geometry itself.
    by_save: bool,
    /// Once its geometry was written, by the save or a trigger, to other than it was: the hash of the
    /// one before the first such write, or none when the row was made anew or once the save writes it.
    geometry_before: Option<Option<i64>>,
}

struct FeatureWrites {
    count: AtomicU64,
    added: AtomicU64,
    deleted: AtomicU64,
    allowed: AtomicBool,
    residents: Mutex<HashMap<i64, ResidentWrite>>,
}

impl FeatureWrites {
    fn affected(&self) -> Result<Vec<i64>> {
        let residents = self.residents.lock().map_err(|_| DataError::Format("GeoPackage write observer poisoned".into()))?;
        let mut keys: Vec<i64> = residents.iter().filter_map(|(&k, w)| w.changed.then_some(k)).collect();
        keys.sort_unstable();
        Ok(keys)
    }

    /// Watches `key`, which the save is about to insert, so a trigger that replaces the new row is
    /// seen as one that replaces a resident is.
    fn expect_insert(&self, key: i64) -> Result<()> {
        let mut residents = self.residents.lock().map_err(|_| DataError::Format("GeoPackage write observer poisoned".into()))?;
        residents.insert(key, ResidentWrite { awaited: true, ..Default::default() });
        Ok(())
    }

    /// Residents, and rows the save inserted, replaced by an INSERT or key-changing UPDATE trigger.
    fn replaced(&self) -> Result<Vec<i64>> {
        let residents = self.residents.lock().map_err(|_| DataError::Format("GeoPackage write observer poisoned".into()))?;
        let mut keys: Vec<i64> = residents.iter().filter_map(|(&k, w)| w.replaced.then_some(k)).collect();
        keys.sort_unstable();
        Ok(keys)
    }

    /// When a write gave the resident `key` another geometry or made its row anew, the hash of the
    /// one it had first ([`ResidentWrite::geometry_before`]).
    fn geometry_before(&self, key: i64) -> Result<Option<Option<i64>>> {
        let residents = self.residents.lock().map_err(|_| DataError::Format("GeoPackage write observer poisoned".into()))?;
        Ok(residents.get(&key).and_then(|w| w.geometry_before))
    }

    /// The save is about to write the geometry of `key`: what it was before isn't needed, so the
    /// observer doesn't hash it from here on.
    fn writes_geometry(&self, key: i64) -> Result<()> {
        let mut residents = self.residents.lock().map_err(|_| DataError::Format("GeoPackage write observer poisoned".into()))?;
        if let Some(write) = residents.get_mut(&key) {
            write.by_save = true;
        }
        Ok(())
    }

    /// The save's insert of `key` wrote no row (`RAISE(IGNORE)`), so a row under it is a trigger's.
    fn insert_ignored(&self, key: i64) -> Result<()> {
        let mut residents = self.residents.lock().map_err(|_| DataError::Format("GeoPackage write observer poisoned".into()))?;
        if let Some(write) = residents.get_mut(&key) {
            write.replaced = true;
        }
        Ok(())
    }

    /// Residents no write was observed on.
    fn unmarked(&self) -> Result<Vec<i64>> {
        let residents = self.residents.lock().map_err(|_| DataError::Format("GeoPackage write observer poisoned".into()))?;
        Ok(residents.iter().filter_map(|(&k, w)| (!w.changed).then_some(k)).collect())
    }
}

/// Counts `attr` in field `i` when it is a date-time at an offset other than UTC's, which the
/// save writes in UTC, and when it has digits past the millisecond, which it writes rounded.
fn count_utc(counts: &mut [usize], fine: &mut [usize], i: usize, attr: &Value, ty: crate::FieldType) {
    if crate::io::past_millisecond(attr.view(), ty)
        && let Some(n) = fine.get_mut(i)
    {
        *n += 1;
    }
    let offset = |v: &Value| matches!(v, Value::DateTime(t) if t.offset().is_some_and(|o| o != 0));
    // Text in a date field that reads as a date is written as that date.
    let text = matches!(attr, Value::Text(t) if ty.is_temporal() && offset(&Value::parse_stored_counted(t, ty).0));
    if (offset(attr) || text)
        && let Some(n) = counts.get_mut(i)
    {
        *n += 1;
    }
}

/// Counts `attr` in field `i` when it is a date-time without a zone and the field has one set.
fn count_unzoned(counts: &mut [usize], i: usize, attr: &Value, field: &crate::Field) {
    if field.zone.is_some()
        && matches!(attr, Value::DateTime(t) if t.offset().is_none())
        && let Some(n) = counts.get_mut(i)
    {
        *n += 1;
    }
}

fn watch_feature_writes(
    conn: &Connection,
    table: &str,
    key: &str,
    geometry: &str,
    residents: HashMap<i64, ResidentWrite>,
) -> Result<Arc<FeatureWrites>> {
    let state = Arc::new(FeatureWrites {
        count: AtomicU64::new(0),
        added: AtomicU64::new(0),
        deleted: AtomicU64::new(0),
        allowed: AtomicBool::new(true),
        residents: Mutex::new(residents),
    });
    let observed = state.clone();
    conn.create_scalar_function("rustgis_feature_write", 4, FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_INNOCUOUS, move |ctx| {
        if !observed.allowed.load(Ordering::Relaxed) {
            return Err(rusqlite::Error::UserFunctionError(Box::new(std::io::Error::other(
                "metadata or spatial-index triggers cannot change feature rows after the saved snapshot",
            ))));
        }
        observed.count.fetch_add(1, Ordering::Relaxed);
        let old = ctx.get::<Option<i64>>(0)?;
        let new = ctx.get::<Option<i64>>(1)?;
        let geometry = ctx.get::<bool>(2)?;
        match (old, new) {
            (None, Some(_)) => observed.added.fetch_add(1, Ordering::Relaxed),
            (Some(_), None) => observed.deleted.fetch_add(1, Ordering::Relaxed),
            _ => 0,
        };
        let mut residents = observed
            .residents
            .lock()
            .map_err(|_| rusqlite::Error::UserFunctionError(Box::new(std::io::Error::other("GeoPackage write observer poisoned"))))?;
        for key in old.into_iter().chain(new) {
            if let Some(write) = residents.get_mut(&key) {
                write.changed = true;
                if geometry && write.geometry_before.is_none() {
                    let had = old == Some(key) && !write.by_save;
                    write.geometry_before = Some(had.then(|| fingerprint(std::iter::once(ctx.get_raw(3)))));
                }
            }
        }
        if let Some(key) = new
            && old != Some(key)
            && let Some(write) = residents.get_mut(&key)
        {
            write.replaced |= !std::mem::take(&mut write.awaited);
        }
        Ok(0_i64)
    })
    .map_err(err)?;
    // Connection-local observers see file-owned triggers without growing beyond resident keys.
    let table = quote(table);
    let key = quote(key);
    let geometry = quote(geometry);
    // A row under another key than it had is another row there, whatever its geometry.
    let moved = format!("OLD.{key} IS NOT NEW.{key} OR OLD.{geometry} IS NOT NEW.{geometry}");
    let before = format!("OLD.{geometry}");
    for (event, old, new, geometry, before) in [
        ("INSERT", "NULL".to_string(), format!("NEW.{key}"), "1", "NULL"),
        ("UPDATE", format!("OLD.{key}"), format!("NEW.{key}"), moved.as_str(), before.as_str()),
        ("DELETE", format!("OLD.{key}"), "NULL".to_string(), "1", before.as_str()),
    ] {
        conn.execute_batch(&format!(
            "CREATE TEMP TRIGGER rustgis_observe_{event} AFTER {event} ON main.{table}
             BEGIN SELECT rustgis_feature_write({old}, {new}, {geometry}, {before}); END;"
        ))
        .map_err(err)?;
    }
    Ok(state)
}

fn stored_extent(value: ValueRef<'_>, key: i64, strict: bool) -> Result<Extent> {
    match value {
        ValueRef::Null => Ok(Extent::EMPTY),
        ValueRef::Blob(bytes) if is_empty_blob(bytes) => Ok(Extent::EMPTY),
        value => {
            let extent = if strict {
                match value {
                    ValueRef::Blob(bytes) => {
                        split_blob(bytes).and_then(|(envelope, body)| wkb::stored_extent(body).map(|extent| envelope.unwrap_or(extent)))
                    }
                    _ => None,
                }
            } else {
                native_extent(value)
            };
            crate::progress::check()?;
            extent.ok_or_else(|| DataError::Format(format!("row {key}: its stored geometry can't be read, so nothing was saved")))
        }
    }
}

/// The box around the geometries of `table` whose place can be read, and whether every one's can.
fn readable_bounds(conn: &Connection, table: &str, geometry: &str) -> Result<(Extent, bool)> {
    let mut statement = conn.prepare(&format!("SELECT {} FROM {}", quote(geometry), quote(table))).map_err(err)?;
    let mut rows = statement.query([]).map_err(err)?;
    let (mut bounds, mut all) = (Extent::EMPTY, true);
    while let Some(row) = rows.next().map_err(err)? {
        crate::progress::check()?;
        match row.get_ref(0).map_err(err)? {
            ValueRef::Null => {}
            ValueRef::Blob(b) if is_empty_blob(b) => {}
            value => match native_extent(value) {
                Some(extent) => bounds = bounds.union(&extent),
                // An empty shape has no place, also where its header doesn't say it is empty.
                None => all &= matches!(value, ValueRef::Blob(b) if split_blob(b).is_some_and(|(_, body)| wkb::is_empty(body))),
            },
        }
    }
    Ok((bounds, all))
}

fn rebuild_spatial(conn: &Connection, table: &str, key: &str, geometry: &str, rtree: Option<&str>) -> Result<Extent> {
    let mut index = if let Some(rtree) = rtree {
        conn.execute(&format!("DELETE FROM {}", quote(rtree)), []).map_err(err)?;
        Some(conn.prepare(&format!("INSERT INTO {} VALUES (?1, ?2, ?3, ?4, ?5)", quote(rtree))).map_err(err)?)
    } else {
        None
    };
    let mut statement = conn.prepare(&format!("SELECT {}, {} FROM {}", quote(key), quote(geometry), quote(table))).map_err(err)?;
    let mut rows = statement.query([]).map_err(err)?;
    let mut bounds = Extent::EMPTY;
    while let Some(row) = rows.next().map_err(err)? {
        let key = row.get::<_, i64>(0).map_err(err)?;
        let extent = stored_extent(row.get_ref(1).map_err(err)?, key, true)?;
        if !extent.is_empty() {
            if let Some(index) = &mut index {
                index.execute(params![key, extent.min_x, extent.max_x, extent.min_y, extent.max_y]).map_err(err)?;
            }
            bounds = bounds.union(&extent);
        }
    }
    Ok(bounds)
}

struct Column {
    name: String,
    ty: String,
    pk: i64,
}

fn table_columns(conn: &Connection, table: &str) -> Result<Vec<Column>> {
    let mut st = conn.prepare(&format!("PRAGMA table_info({})", quote(table))).map_err(err)?;
    st.query_map([], |r| Ok(Column { name: r.get(1)?, ty: r.get::<_, Option<String>>(2)?.unwrap_or_default(), pk: r.get(5)? }))
        .map_err(err)?
        .collect::<rusqlite::Result<_>>()
        .map_err(err)
}

fn select_list(columns: &[String]) -> String {
    columns.iter().map(|c| quote(c)).collect::<Vec<_>>().join(", ")
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x100_0000_01b3;

fn fingerprint<'a>(vals: impl Iterator<Item = ValueRef<'a>>) -> i64 {
    let mut hash = FNV_OFFSET;
    for v in vals {
        hash_value(&mut hash, v);
    }
    hash.cast_signed()
}

fn hash_value(hash: &mut u64, v: ValueRef<'_>) {
    let mut bytes = |b: &[u8]| {
        for x in b {
            *hash = (*hash ^ u64::from(*x)).wrapping_mul(FNV_PRIME);
        }
    };
    match v {
        ValueRef::Null => bytes(&[0]),
        ValueRef::Integer(v) => {
            bytes(&[1]);
            bytes(&v.to_le_bytes());
        }
        ValueRef::Real(v) => {
            bytes(&[2]);
            bytes(&v.to_bits().to_le_bytes());
        }
        ValueRef::Text(v) => {
            bytes(&[3]);
            bytes(&(v.len() as u64).to_le_bytes());
            bytes(v);
        }
        ValueRef::Blob(v) => {
            bytes(&[4]);
            bytes(&(v.len() as u64).to_le_bytes());
            bytes(v);
        }
    }
}

fn native_extent(v: ValueRef<'_>) -> Option<Extent> {
    let ValueRef::Blob(b) = v else {
        return None;
    };
    if is_empty_blob(b) {
        return None;
    }
    let (envelope, body) = split_blob(b)?;
    envelope.or_else(|| wkb::stored_extent(body)).filter(|e| !e.is_empty())
}

fn register_functions(conn: &Connection) -> Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC | FunctionFlags::SQLITE_INNOCUOUS;
    conn.create_scalar_function("ST_IsEmpty", 1, flags, |ctx| {
        Ok(match ctx.get_raw(0) {
            ValueRef::Blob(b) => Some(i64::from(is_empty_blob(b))),
            _ => None,
        })
    })
    .map_err(err)?;
    for (name, index) in [("ST_MinX", 0), ("ST_MaxX", 1), ("ST_MinY", 2), ("ST_MaxY", 3)] {
        conn.create_scalar_function(name, 1, flags, move |ctx| {
            Ok(native_extent(ctx.get_raw(0)).map(|e| match index {
                0 => e.min_x,
                1 => e.max_x,
                2 => e.min_y,
                _ => e.max_y,
            }))
        })
        .map_err(err)?;
    }
    Ok(())
}

fn maintain_rtree(conn: &Connection, rtree: Option<&str>, key: i64, extent: &Extent) -> Result<()> {
    let Some(rt) = rtree else {
        return Ok(());
    };
    if extent.is_empty() {
        conn.execute(&format!("DELETE FROM {} WHERE id = ?1", quote(rt)), [key]).map_err(err)?;
    } else {
        conn.execute(
            &format!("INSERT OR REPLACE INTO {} VALUES (?1, ?2, ?3, ?4, ?5)", quote(rt)),
            params![key, extent.min_x, extent.max_x, extent.min_y, extent.max_y],
        )
        .map_err(err)?;
    }
    Ok(())
}

/// Why a stored geometry isn't there to compare or keep.
#[derive(Debug)]
enum Unread {
    /// Its blob can't be read as a geometry.
    Unreadable,
    /// It reads, but can't be given in the system the layer holds.
    Unconverted,
    /// It has a height that can't be given in the vertical system the layer holds.
    Height,
    /// There is no memory for its heights and measures, or for the segments of its curves, or the run
    /// is cancelled.
    NoMemory(DataError),
}

/// The system the edits are in, and how they meet the table's ([`EditTable::save`]).
struct Held {
    crs: Crs,
    way: Way,
    /// What converts a geometry with heights, in place of `way`.
    heights: Option<TableHeights>,
}

impl Held {
    fn height_unread(&self) -> &'static str {
        "its stored geometry has a height that can't be converted to those of the layer: no transformation or geoid model RustGIS has applies there"
    }
}

/// How the edits' x and y meet the table's.
enum Way {
    /// The table's own.
    Own,
    /// Longitude/latitude, through the table's reprojection.
    LonLat,
    /// Another system, converted straight to and from the table's.
    Other { to_held: crate::raster::Reprojection, to_table: crate::raster::Reprojection },
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_geom::Coord;

    const REVISION: &str = "2026-01-01T00:00:00.000Z";

    #[test]
    fn gpkg_editing_another_field_preserves_an_unchanged_nan() {
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        conn.execute("UPDATE roads SET lanes = 'NaN'", []).unwrap();
        let table = EditTable::open(&path, "roads").unwrap();
        let read = table.read_editable(MAX_EDITABLE).unwrap();
        let lane = table.info().fields.iter().position(|f| f.name == "lanes").unwrap();
        let name = table.info().fields.iter().position(|f| f.name == "name").unwrap();
        assert!(matches!(read.features[0].attrs[lane], Value::Float(v) if v.is_nan()));
        let mut changed = read.features[0].clone();
        changed.attrs[name] = Value::Text("edited".into());
        let edits = Edits { updates: vec![(changed, read.versions[0].1)], ..Default::default() };
        let saved = table.save(&edits, &table.info().fields, std::iter::empty(), &read.revision, table.coord_crs()).unwrap().unwrap();
        assert_eq!(saved.changes.updated, 1);
        let stored: (String, String) = conn.query_row("SELECT name, lanes FROM roads", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(stored, ("edited".into(), "NaN".into()));
        // An explicit clear still writes SQL NULL.
        let read = table.read_editable(MAX_EDITABLE).unwrap();
        let mut cleared = read.features[0].clone();
        cleared.attrs[lane] = Value::Null;
        let edits = Edits { updates: vec![(cleared, read.versions[0].1)], ..Default::default() };
        table.save(&edits, &table.info().fields, std::iter::empty(), &saved.revision, table.coord_crs()).unwrap().unwrap();
        assert!(conn.query_row("SELECT lanes IS NULL FROM roads", [], |r| r.get::<_, bool>(0)).unwrap());
    }

    #[test]
    fn gpkg_insert_revision_is_durable_and_strictly_advances() {
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        // A future timestamp forces the strictly-monotonic branch even on rapid saves.
        conn.execute("UPDATE gpkg_contents SET last_change = '2099-01-01T00:00:00.000Z'", []).unwrap();
        let table = EditTable::open(&path, "roads").unwrap();
        let loaded = table.read_editable(MAX_EDITABLE).unwrap();
        let edits = Edits { inserts: vec![Feature::new(100, Some(line(4.0)), vec![])], ..Default::default() };
        let saved = table.save(&edits, &table.info().fields, [1].into_iter(), &loaded.revision, table.coord_crs()).unwrap().unwrap();
        assert!(saved.revision > loaded.revision);
        drop(table);
        // An older serialized project cannot repeat an insert, even in a new editing session.
        let table = EditTable::open(&path, "roads").unwrap();
        let error = table.save(&edits, &table.info().fields, [1].into_iter(), &loaded.revision, table.coord_crs()).unwrap_err();
        assert!(error.to_string().contains("refusing stale inserts"), "{error}");
        assert_eq!(conn.query_row("SELECT count(*) FROM roads", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
        assert_eq!(table.read_editable(MAX_EDITABLE).unwrap().revision, saved.revision);
        let mut revision = saved.revision;
        for _ in 0..8 {
            // Identical geometries/attributes are legitimate new features, not duplicate rows.
            let saved = table.save(&edits, &table.info().fields, [1].into_iter(), &revision, table.coord_crs()).unwrap().unwrap();
            assert!(saved.revision > revision);
            assert_eq!(table.read_editable(MAX_EDITABLE).unwrap().revision, saved.revision);
            revision = saved.revision;
        }
        assert_eq!(conn.query_row("SELECT count(*) FROM roads", [], |r| r.get::<_, i64>(0)).unwrap(), 10);
        conn.execute_batch(
            "CREATE TRIGGER reject_marker BEFORE UPDATE OF last_change ON gpkg_contents
             BEGIN SELECT RAISE(ABORT, 'marker refused'); END;",
        )
        .unwrap();
        let before = table.read_editable(MAX_EDITABLE).unwrap();
        let error = table.save(&edits, &table.info().fields, [1].into_iter(), &revision, table.coord_crs()).unwrap_err();
        assert!(error.to_string().contains("marker refused"), "{error}");
        let after = table.read_editable(MAX_EDITABLE).unwrap();
        assert_eq!(after.revision, before.revision);
        assert_eq!(after.features, before.features);
        assert_eq!(after.versions, before.versions);
    }

    #[test]
    fn gpkg_requires_valid_revision_metadata() {
        for mutation in
            ["UPDATE gpkg_contents SET last_change = NULL", "UPDATE gpkg_contents SET last_change = 'invalid'", "DELETE FROM gpkg_contents"]
        {
            let (_dir, path) = fixture();
            let table = EditTable::open(&path, "roads").unwrap();
            let loaded = table.read_editable(MAX_EDITABLE).unwrap();
            Connection::open(&path).unwrap().execute(mutation, []).unwrap();
            assert!(table.read_editable(MAX_EDITABLE).is_err(), "{mutation}");
            let edits = Edits { inserts: vec![Feature::new(100, None, vec![])], ..Default::default() };
            let error = table.save(&edits, &table.info().fields, [1].into_iter(), &loaded.revision, table.coord_crs()).unwrap_err();
            assert!(error.to_string().contains("missing or invalid"), "{mutation}: {error}");
            assert_eq!(Connection::open(&path).unwrap().query_row("SELECT count(*) FROM roads", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        }
    }

    #[test]
    fn gpkg_rechecks_geometry_declaration_inside_write_transaction() {
        for (declaration, message) in [
            ("srs_id = 3857", "SRS changed"),
            ("geometry_type_name = 'POINT'", "changed shape"),
            ("z = 1", "changed shape"),
            ("m = 1", "changed shape"),
        ] {
            for spatial in [false, true] {
                let (_dir, path) = fixture();
                let table = EditTable::open(&path, "roads").unwrap();
                let before = table.read_editable(MAX_EDITABLE).unwrap();
                let mut changed = before.features[0].clone();
                changed.attrs[0] = Value::Text("must not save".into());
                if spatial {
                    changed.geometry = Some(line(8.0));
                }
                let edits = Edits { updates: vec![(changed, before.versions[0].1)], ..Default::default() };
                Connection::open(&path).unwrap().execute(&format!("UPDATE gpkg_geometry_columns SET {declaration}"), []).unwrap();
                let error = table.save(&edits, &table.info().fields, [1].into_iter(), &before.revision, table.coord_crs()).unwrap_err();
                assert!(error.to_string().contains(message), "{declaration}: {error}");
                let after = table.read_editable(MAX_EDITABLE).unwrap();
                assert_eq!(after.features, before.features);
                assert_eq!(after.versions, before.versions);
                assert_eq!(after.revision, before.revision);
            }
        }
    }

    #[test]
    fn gpkg_unknown_bounds_include_untouched_native_geometries() {
        for untouched in [false, true] {
            for bounds in ["NULL, NULL, NULL, NULL", "NULL, 0, 2, 3"] {
                let (_dir, path) = fixture();
                let conn = Connection::open(&path).unwrap();
                conn.execute("UPDATE roads SET geom = NULL", []).unwrap();
                conn.execute(&format!("UPDATE gpkg_contents SET (min_x, min_y, max_x, max_y) = ({bounds})"), []).unwrap();
                if untouched {
                    let g = line(-30.0);
                    conn.execute(
                        "INSERT INTO roads (fid, geom) VALUES (2, ?1)",
                        [header_blob(&wkb::encode_single(&g).unwrap(), &g.extent(), 4326)],
                    )
                    .unwrap();
                }
                let table = EditTable::open(&path, "roads").unwrap();
                let read = table.read_editable(MAX_EDITABLE).unwrap();
                let edits = Edits { inserts: vec![Feature::new(100, Some(line(10.0)), vec![])], ..Default::default() };
                table
                    .save(&edits, &table.info().fields, read.versions.iter().map(|(k, _)| *k), &read.revision, table.coord_crs())
                    .unwrap()
                    .unwrap();
                let bounds: (f64, f64, f64, f64) = conn
                    .query_row("SELECT min_x, min_y, max_x, max_y FROM gpkg_contents", [], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                    })
                    .unwrap();
                assert_eq!(bounds, (if untouched { -30.0 } else { 10.0 }, 2.0, 11.0, 3.0));
            }
        }
    }

    #[test]
    fn gpkg_final_trigger_geometries_repair_all_rtree_coverage() {
        for coverage in ["none", "partial", "full"] {
            let (_dir, path) = fixture();
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE VIRTUAL TABLE rtree_roads_geom USING rtree(id, minx, maxx, miny, maxy);
                 INSERT INTO rtree_roads_geom VALUES (1, 1, 2, 2, 3);
                 CREATE TABLE moves (kind TEXT, geom BLOB);",
            )
            .unwrap();
            for (kind, x) in [("insert", 60.0), ("update", 90.0), ("delete", 40.0)] {
                let g = line(x);
                conn.execute(
                    "INSERT INTO moves VALUES (?1, ?2)",
                    params![kind, header_blob(&wkb::encode_single(&g).unwrap(), &g.extent(), 4326)],
                )
                .unwrap();
            }
            if coverage == "full" {
                conn.execute_batch(
                    "CREATE TRIGGER spatial_update AFTER UPDATE OF geom ON roads BEGIN
                       DELETE FROM rtree_roads_geom WHERE id = OLD.fid;
                       INSERT INTO rtree_roads_geom SELECT NEW.fid, ST_MinX(NEW.geom), ST_MaxX(NEW.geom), ST_MinY(NEW.geom), ST_MaxY(NEW.geom)
                         WHERE NEW.geom IS NOT NULL AND NOT ST_IsEmpty(NEW.geom);
                     END;
                     CREATE TRIGGER spatial_insert AFTER INSERT ON roads BEGIN
                       INSERT OR REPLACE INTO rtree_roads_geom SELECT NEW.fid, ST_MinX(NEW.geom), ST_MaxX(NEW.geom), ST_MinY(NEW.geom), ST_MaxY(NEW.geom)
                         WHERE NEW.geom IS NOT NULL AND NOT ST_IsEmpty(NEW.geom);
                     END;"
                ).unwrap();
            }
            if coverage != "none" {
                conn.execute_batch(
                    "CREATE TRIGGER spatial_delete AFTER DELETE ON roads BEGIN
                       DELETE FROM rtree_roads_geom WHERE id = OLD.fid;
                     END;",
                )
                .unwrap();
            }
            conn.execute_batch(
                "CREATE TRIGGER move_insert AFTER INSERT ON roads WHEN NEW.name = 'move' BEGIN
                   UPDATE roads SET geom = (SELECT geom FROM moves WHERE kind = 'insert') WHERE fid = NEW.fid;
                 END;
                 CREATE TRIGGER move_update AFTER UPDATE OF name ON roads WHEN NEW.name = 'move' BEGIN
                   UPDATE roads SET geom = (SELECT geom FROM moves WHERE kind = 'update') WHERE fid = NEW.fid;
                 END;",
            )
            .unwrap();
            let table = EditTable::open(&path, "roads").unwrap();
            let read = table.read_editable(MAX_EDITABLE).unwrap();
            let mut changed = read.features[0].clone();
            // Attribute-only submitted update; its trigger moves the stored geometry.
            changed.attrs[0] = Value::Text("move".into());
            let edits = Edits {
                updates: vec![(changed, read.versions[0].1)],
                inserts: vec![Feature::new(100, Some(line(4.0)), vec![Value::Text("move".into()), Value::Null])],
                ..Default::default()
            };
            let saved = table.save(&edits, &table.info().fields, [1].into_iter(), &read.revision, table.coord_crs()).unwrap().unwrap();
            assert_eq!(saved.features[0].geometry, Some(line(90.0)), "{coverage}");
            assert_eq!(saved.features[1].geometry, Some(line(60.0)), "{coverage}");
            for (x, expected) in [(90.5, vec![1_i64]), (60.5, vec![2]), (4.5, vec![]), (1.5, vec![])] {
                let mut st = conn.prepare("SELECT id FROM rtree_roads_geom WHERE minx <= ?1 AND maxx >= ?1 ORDER BY id").unwrap();
                let keys = st.query_map([x], |r| r.get::<_, i64>(0)).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
                assert_eq!(keys, expected, "{coverage}: {x}");
            }
            let bounds: (f64, f64, f64, f64) = conn
                .query_row("SELECT min_x, min_y, max_x, max_y FROM gpkg_contents", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .unwrap();
            assert_eq!(bounds, (60.0, 2.0, 91.0, 3.0), "{coverage}");
            conn.execute_batch(
                "CREATE TRIGGER keep_deleted AFTER DELETE ON roads WHEN OLD.fid = 1 BEGIN
                   INSERT INTO roads (fid, geom, name) SELECT OLD.fid, geom, 'kept' FROM moves WHERE kind = 'delete';
                 END;",
            )
            .unwrap();
            let edits = Edits { deletes: saved.changes.versions, ..Default::default() };
            let restored =
                table.save(&edits, &table.info().fields, [1, 2].into_iter(), &saved.revision, table.coord_crs()).unwrap().unwrap();
            assert_eq!(restored.changes.deleted, 1);
            assert_eq!(restored.features[0].id, 1);
            assert_eq!(restored.features[0].geometry, Some(line(40.0)));
            assert_eq!(restored.features[0].attrs[0], Value::Text("kept".into()));
            assert_eq!(restored.changes.versions, table.read_editable(MAX_EDITABLE).unwrap().versions);
            let index: (i64, f64, f64) =
                conn.query_row("SELECT id, minx, maxx FROM rtree_roads_geom", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
            assert_eq!(index, (1, 40.0, 41.0), "{coverage}");
            assert_eq!(conn.query_row("SELECT count(*) FROM rtree_roads_geom", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
            let bounds: (f64, f64, f64, f64) = conn
                .query_row("SELECT min_x, min_y, max_x, max_y FROM gpkg_contents", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .unwrap();
            assert_eq!(bounds, (40.0, 2.0, 41.0, 3.0), "{coverage}");
        }
    }

    #[test]
    fn gpkg_cross_row_triggers_rebuild_spatial_state_transactionally() {
        use crate::source::{FeatureSource, Request};
        for indexed in [false, true] {
            let (_dir, path) = fixture();
            let conn = Connection::open(&path).unwrap();
            let other = line(4.0);
            conn.execute(
                "INSERT INTO roads (fid, geom, name) VALUES (2, ?1, 'other'), (3, ?1, 'deleted')",
                [header_blob(&wkb::encode_single(&other).unwrap(), &other.extent(), 4326)],
            )
            .unwrap();
            if indexed {
                conn.execute_batch(
                    "CREATE VIRTUAL TABLE rtree_roads_geom USING rtree(id,minx,maxx,miny,maxy);
                    INSERT INTO rtree_roads_geom VALUES(1,1,2,2,3),(2,4,5,2,3),(3,4,5,2,3);",
                )
                .unwrap();
            }
            let moved = line(30.0);
            let inserted = line(60.0);
            conn.execute_batch(&format!(
                "CREATE TRIGGER move_other AFTER UPDATE OF name ON roads WHEN NEW.fid = 1 BEGIN
                UPDATE roads SET geom = x'{}' WHERE fid = 2;
                INSERT INTO roads (fid,geom,name) VALUES (7,x'{}','trigger inserted');
                DELETE FROM roads WHERE fid = 3;
                END;",
                header_blob(&wkb::encode_single(&moved).unwrap(), &moved.extent(), 4326)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>(),
                header_blob(&wkb::encode_single(&inserted).unwrap(), &inserted.extent(), 4326)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            ))
            .unwrap();
            let table = EditTable::open(&path, "roads").unwrap();
            let loaded = table.read_editable(MAX_EDITABLE).unwrap();
            let mut feature = loaded.features[0].clone();
            feature.attrs[0] = Value::Text("move other rows".into());
            let edits = Edits { updates: vec![(feature, loaded.versions[0].1)], ..Default::default() };
            let saved =
                table.save(&edits, &table.info().fields, [1, 2, 3].into_iter(), &loaded.revision, table.coord_crs()).unwrap().unwrap();
            assert_eq!(saved.features.iter().map(|f| f.id).collect::<Vec<_>>(), vec![1, 2]);
            assert_eq!(saved.features[1].geometry, Some(moved.clone()));
            assert_eq!(saved.changes.versions.iter().map(|(k, _)| *k).collect::<Vec<_>>(), vec![1, 2]);
            assert_eq!(saved.removed, vec![3]);
            assert_eq!(saved.changes.deleted, 0, "trigger-only deletion is not a submitted deletion");
            let source = GpkgSource::open(&path, Some("roads")).unwrap();
            for (x, expected) in [(30.5, vec![2]), (60.5, vec![7]), (4.5, vec![])] {
                let batch = source.read(&Request { extent: Some(Extent::new(x, 1.0, x + 0.1, 4.0)), limit: 100, own: None }).unwrap();
                assert_eq!(batch.features.iter().map(|f| f.id).collect::<Vec<_>>(), expected, "indexed={indexed}");
            }
            let bounds: (f64, f64, f64, f64) = conn
                .query_row("SELECT min_x, min_y, max_x, max_y FROM gpkg_contents", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .unwrap();
            assert_eq!(bounds, (1.0, 2.0, 61.0, 3.0), "indexed={indexed}");
            if indexed {
                let keys = conn
                    .prepare("SELECT id FROM rtree_roads_geom ORDER BY id")
                    .unwrap()
                    .query_map([], |r| r.get::<_, i64>(0))
                    .unwrap()
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .unwrap();
                assert_eq!(keys, vec![1, 2, 7]);
            }
        }
    }

    #[test]
    fn gpkg_observes_both_primary_keys_without_duplicate_resident_snapshots() {
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "INSERT INTO roads(fid,name) VALUES(-2,'negative'),(2,'positive');
             CREATE TRIGGER replace_resident_key AFTER UPDATE OF name ON roads WHEN NEW.fid=1 BEGIN
             DELETE FROM roads WHERE fid=-2;
             UPDATE roads SET fid=-2,name='trigger result',lanes=9 WHERE fid=2;
             UPDATE roads SET lanes=10 WHERE fid=-2;
             INSERT INTO roads(fid,name) VALUES(-3,'outside scope');
             END;",
        )
        .unwrap();
        let table = EditTable::open(&path, "roads").unwrap();
        let loaded = table.read_editable(MAX_EDITABLE).unwrap();
        let mut feature = loaded.features.iter().find(|f| f.id == 1).unwrap().clone();
        feature.attrs[0] = Value::Text("change residents".into());
        let version = loaded.versions.iter().find(|(k, _)| *k == 1).unwrap().1;
        let edits = Edits { updates: vec![(feature, version)], ..Default::default() };
        let saved = table
            .save(&edits, &table.info().fields, [(-2_i64).cast_unsigned(), 2].into_iter(), &loaded.revision, table.coord_crs())
            .unwrap()
            .unwrap();
        assert_eq!(saved.features.iter().map(|f| f.id.cast_signed()).collect::<Vec<_>>(), vec![1, -2]);
        assert_eq!(saved.changes.versions.iter().map(|(k, _)| k.cast_signed()).collect::<Vec<_>>(), vec![1, -2]);
        assert_eq!(saved.removed, vec![2]);
        let negative = saved.features[1].clone();
        let lanes = table.info().fields.iter().position(|f| f.name == "lanes").unwrap();
        assert_eq!(negative.attrs[lanes], Value::Int(10));
        let mut next = negative;
        next.attrs[0] = Value::Text("next".into());
        let edits = Edits { updates: vec![(next, saved.changes.versions[1].1)], ..Default::default() };
        let saved = table
            .save(&edits, &table.info().fields, [1, (-2_i64).cast_unsigned()].into_iter(), &saved.revision, table.coord_crs())
            .unwrap()
            .unwrap();
        assert_eq!(saved.changes.updated, 1);
        let stored: (String, i64) =
            conn.query_row("SELECT name,lanes FROM roads WHERE fid=-2", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(stored, ("next".into(), 10));
    }

    #[test]
    fn gpkg_bounds_shrink_on_geometry_edits_and_deletes_and_clear_when_empty() {
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        let g = line(30.0);
        conn.execute("INSERT INTO roads (fid, geom) VALUES (2, ?1)", [header_blob(&wkb::encode_single(&g).unwrap(), &g.extent(), 4326)])
            .unwrap();
        conn.execute("UPDATE gpkg_contents SET min_x=-100, min_y=-100, max_x=100, max_y=100", []).unwrap();
        let bounds = || {
            conn.query_row("SELECT min_x,min_y,max_x,max_y FROM gpkg_contents", [], |r| {
                Ok((r.get::<_, Option<f64>>(0)?, r.get::<_, Option<f64>>(1)?, r.get::<_, Option<f64>>(2)?, r.get::<_, Option<f64>>(3)?))
            })
            .unwrap()
        };
        let table = EditTable::open(&path, "roads").unwrap();
        let read = table.read_editable(MAX_EDITABLE).unwrap();
        let mut moved = read.features[1].clone();
        moved.geometry = Some(line(-10.0));
        let edits = Edits { updates: vec![(moved, read.versions[1].1)], ..Default::default() };
        table.save(&edits, &table.info().fields, [1, 2].into_iter(), &read.revision, table.coord_crs()).unwrap().unwrap();
        assert_eq!(bounds(), (Some(-10.0), Some(2.0), Some(2.0), Some(3.0)));
        for (key, expected) in [(2, (Some(1.0), Some(2.0), Some(2.0), Some(3.0))), (1, (None, None, None, None))] {
            let read = table.read_editable(MAX_EDITABLE).unwrap();
            let version = read.versions.iter().find(|(id, _)| *id == key).unwrap().1;
            let edits = Edits { deletes: vec![(key, version)], ..Default::default() };
            let saved = table.save(&edits, &table.info().fields, [1, 2].into_iter(), &read.revision, table.coord_crs()).unwrap().unwrap();
            assert_eq!(saved.changes.deleted, 1);
            assert_eq!(bounds(), expected);
        }
        assert_eq!(conn.query_row("SELECT count(*) FROM roads", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }

    /// Beside a row that can't be read, the bounds only grow, since it lies somewhere in them, and
    /// unknown ones stay unknown. An empty row has no place, so they are exact.
    #[test]
    fn gpkg_bounds_keep_the_place_of_an_unreadable_row() {
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        conn.execute("INSERT INTO roads (fid, geom) VALUES (2, x'00')", []).unwrap();
        conn.execute("UPDATE gpkg_contents SET min_x=-100, min_y=-100, max_x=100, max_y=100", []).unwrap();
        let table = EditTable::open(&path, "roads").unwrap();
        let move_to = |x: f64| {
            let edits = update(&table, Some(line(x)));
            let revision = table.read_editable(1).unwrap().revision;
            let saved = table.save(&edits, &table.info().fields, [1].into_iter(), &revision, table.coord_crs()).unwrap().unwrap();
            saved.bounds_exact
        };
        for (x, max_x) in [(-10.0, 100.0), (200.0, 201.0)] {
            assert!(!move_to(x));
            assert_eq!(contents_bounds(&conn), Extent::new(-100.0, -100.0, max_x, 100.0));
        }
        conn.execute("UPDATE gpkg_contents SET min_x=NULL, min_y=NULL, max_x=NULL, max_y=NULL", []).unwrap();
        assert!(!move_to(-10.0));
        let known = "SELECT count(coalesce(min_x, min_y, max_x, max_y)) FROM gpkg_contents";
        assert_eq!(conn.query_row(known, [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        // An empty polygon and an empty curve polygon, neither flagged as empty.
        for (ty, x) in [(3, 5.0), (10, 7.0)] {
            let empty = [&b"GP\0\x01"[..], &4326i32.to_le_bytes(), &[1, ty, 0, 0, 0, 0, 0, 0, 0]].concat();
            conn.execute("UPDATE roads SET geom = ?1 WHERE fid = 2", [empty]).unwrap();
            assert!(move_to(x));
            assert_eq!(contents_bounds(&conn), line(x).extent());
        }
    }

    #[test]
    fn gpkg_unreadable_untouched_geometry_refuses_trigger_rebuild_without_partial_writes() {
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "INSERT INTO roads (fid, geom, name, lanes) VALUES (2,x'00','unreadable',2);
             CREATE VIRTUAL TABLE rtree_roads_geom USING rtree(id,minx,maxx,miny,maxy);
             INSERT INTO rtree_roads_geom VALUES(1,1,2,2,3),(2,5,6,2,3);
             CREATE TRIGGER modify_other AFTER UPDATE OF name ON roads WHEN NEW.fid=1
             BEGIN UPDATE roads SET lanes=7 WHERE fid=2; END;",
        )
        .unwrap();
        // A valid XY envelope must not hide an unreadable WKB body during a strict rebuild.
        let unreadable = header_blob(&[0], &Extent::new(5.0, 2.0, 6.0, 3.0), 4326);
        conn.execute("UPDATE roads SET geom = ?1 WHERE fid = 2", [&unreadable]).unwrap();
        let index = || {
            conn.prepare("SELECT id,minx,maxx,miny,maxy FROM rtree_roads_geom ORDER BY id")
                .unwrap()
                .query_map([], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?, r.get::<_, f64>(2)?, r.get::<_, f64>(3)?, r.get::<_, f64>(4)?))
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        let before_index = index();
        let table = EditTable::open(&path, "roads").unwrap();
        let read = table.read_editable(MAX_EDITABLE).unwrap();
        assert_eq!(read.skipped, 1);
        let mut feature = read.features[0].clone();
        feature.attrs[0] = Value::Text("must roll back".into());
        let edits = Edits { updates: vec![(feature, read.versions[0].1)], ..Default::default() };
        let error = table.save(&edits, &table.info().fields, [1].into_iter(), &read.revision, table.coord_crs()).unwrap_err();
        assert!(error.to_string().contains("stored geometry can't be read"), "{error}");
        let after = table.read_editable(MAX_EDITABLE).unwrap();
        assert_eq!(after.features, read.features);
        assert_eq!(after.versions, read.versions);
        assert_eq!(after.revision, read.revision);
        assert_eq!(index(), before_index);
        let bad: (Vec<u8>, i64) = conn.query_row("SELECT geom, lanes FROM roads WHERE fid=2", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(bad, (unreadable, 2));
        let bounds: (f64, f64, f64, f64) = conn
            .query_row("SELECT min_x,min_y,max_x,max_y FROM gpkg_contents", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap();
        assert_eq!(bounds, (0.0, 0.0, 2.0, 3.0));
    }

    /// A table of one point with a height, in `crs`, its heights in `heights`.
    fn high(crs: Crs, heights: crate::crs_block::CrsBlock, at: (f64, f64), z: f64) -> (tempfile::TempDir, PathBuf, EditTable) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("roads.gpkg");
        let mut ds = crate::Dataset::new("roads", crate::GeometryType::Point, vec![Field::new("name", crate::FieldType::Text)]);
        ds.held_in = crs;
        ds.crs_block = (!heights.is_ellipsoidal()).then(|| heights.clone());
        let point = Geometry::Point(Coord::new(at.0, at.1));
        ds.push(Some(point.clone()), vec![Value::Text("one".into())]);
        let shape = Shape::with_zm(point, Zm::new(Some(vec![z]), None).unwrap()).unwrap();
        ds.features.set_shape(0, Some(shape), &mut crate::ZmDrops::default());
        super::super::write_in(&ds, &path, crs).unwrap();
        let mut table = EditTable::open(&path, "roads").unwrap();
        // Its system in x and y alone doesn't say heights are above the ellipsoid.
        if heights.is_ellipsoidal() {
            table.src.info.crs_block = Some(heights);
        }
        (dir, path, table)
    }

    fn height(f: &Feature) -> f64 {
        f.as_row().zm().unwrap().z().unwrap()[0]
    }

    /// Heights the layer holds in another system than the table's are saved in the table's, and the
    /// rows come back in the layer's; an attribute edit leaves the stored geometry, byte for byte.
    /// The heights are those of PROJ 9.9.1 (`heights::tests`): 3000 m in NAVD88 are 9842.5 US survey
    /// feet, and 550.377863 m above LV95's ellipsoid at Bern are 600 m above WGS 84's.
    #[test]
    fn gpkg_heights_held_in_another_system_are_saved_in_the_tables() {
        use crate::crs_block::CrsBlock;
        let of = |code| CrsBlock::of_epsg(code).unwrap();
        let (nad83, lv95) = (Crs::Epsg(4269), Crs::Epsg(2056));
        for (table_crs, theirs, at, stored_z, held_crs, own, held_z, unit) in [
            (nad83, of(5703), (-120.0, 38.0), 3000.0, nad83, of(6360), 9842.5, 3937.0 / 1200.0),
            (lv95, CrsBlock::ellipsoidal(), (2_600_000.0, 1_200_000.0), 550.377863, Crs::Epsg(32632), CrsBlock::ellipsoidal(), 600.0, 1.0),
            (lv95, CrsBlock::ellipsoidal(), (2_600_000.0, 1_200_000.0), 550.377863, Crs::LonLat, CrsBlock::ellipsoidal(), 600.0, 1.0),
        ] {
            let (_dir, path, table) = high(table_crs, theirs.clone(), at, stored_z);
            assert_eq!(table.info().crs_block, Some(theirs), "{held_crs:?}");
            let read = table.read_editable(MAX_EDITABLE).unwrap();
            let mut layer = crate::Dataset::new("roads", crate::GeometryType::Point, table.info().fields.clone());
            (layer.held_in, layer.crs_block) = (table_crs, table.info().crs_block.clone());
            layer.features = read.features.clone().into();
            if held_crs == table_crs {
                layer.convert_heights(&own).unwrap();
            } else {
                layer.hold_in(held_crs).unwrap();
            }
            let row = layer.features.iter().next().unwrap().clone();
            assert!((height(&row) - held_z).abs() < 1e-5, "{}", height(&row));
            let before = blob_at(&path, 1);
            let save = |table: &EditTable, row: &Feature| {
                let read = table.read_editable(MAX_EDITABLE).unwrap();
                let edits = Edits { updates: vec![(row.clone(), read.versions[0].1)], ..Default::default() };
                table.save(&edits, &table.info().fields, [1].into_iter(), &read.revision, HeldIn::of(&layer)).unwrap().unwrap()
            };
            let mut named = row.clone();
            named.attrs[0] = Value::Text("two".into());
            let saved = save(&table, &named);
            assert_eq!(blob_at(&path, 1), before, "an attribute edit leaves the geometry");
            assert_eq!((&saved.features[0].geometry, height(&saved.features[0])), (&row.geometry, height(&row)));
            // Raised by ten of the layer's units.
            let raised = Zm::new(Some(vec![height(&row) + 10.0]), None).unwrap();
            named.set_shape(Some(Shape::with_zm(row.geometry.clone().unwrap(), raised).unwrap()));
            let saved = save(&table, &named);
            assert!((height(&saved.features[0]) - held_z - 10.0).abs() < 1e-5, "{}", height(&saved.features[0]));
            let stored = height(&table.read_editable(MAX_EDITABLE).unwrap().features[0]);
            assert!((stored - stored_z - 10.0 / unit).abs() < 1e-3, "{stored}");
            // Edited to the number the table held, which is another height there.
            let first = stored_z + 10.0 / unit;
            named.set_shape(Some(Shape::with_zm(row.geometry.clone().unwrap(), Zm::new(Some(vec![first]), None).unwrap()).unwrap()));
            save(&table, &named);
            let stored = height(&table.read_editable(MAX_EDITABLE).unwrap().features[0]);
            assert!((stored - stored_z - (first - held_z) / unit).abs() < 1e-3, "{stored}");
            // A new feature's too.
            let read = table.read_editable(MAX_EDITABLE).unwrap();
            let edits = Edits { inserts: vec![row.clone()], ..Default::default() };
            table.save(&edits, &table.info().fields, [1].into_iter(), &read.revision, HeldIn::of(&layer)).unwrap().unwrap();
            let stored = height(&table.read_editable(MAX_EDITABLE).unwrap().features[1]);
            assert!((stored - stored_z).abs() < 1e-5, "{stored}");
        }
    }

    /// A row an older RustGIS placed by x and y alone, centimetres from where its height puts it, isn't
    /// taken as moved: an attribute edit leaves the stored geometry, byte for byte.
    #[test]
    fn gpkg_a_row_placed_without_its_height_isnt_an_edit() {
        let navd = crate::crs_block::CrsBlock::of_epsg(5703).unwrap();
        let (_dir, path, table) = high(Crs::Epsg(4267), navd.clone(), (-120.0, 38.0), 3000.0);
        let read = table.read_editable(MAX_EDITABLE).unwrap();
        let before = blob_at(&path, 1);
        let mut row = read.features[0].clone();
        let nad83 = Crs::Epsg(4269);
        row.geometry = row.geometry.as_ref().and_then(|g| Crs::Epsg(4267).to(nad83).unwrap().whole_geometry(g));
        row.attrs[0] = Value::Text("two".into());
        let edits = Edits { updates: vec![(row.clone(), read.versions[0].1)], ..Default::default() };
        let held = HeldIn { crs: nad83, heights: Some(&navd) };
        let saved = table.save(&edits, &table.info().fields, [1].into_iter(), &read.revision, held).unwrap().unwrap();
        assert_eq!(saved.changes.updated, 1);
        assert_eq!(blob_at(&path, 1), before);
        // Submitting that legacy flat x/y geometry without Z/M preserves the stored Z/M too.
        let read = table.read_editable(MAX_EDITABLE).unwrap();
        let mut without_zm = row;
        without_zm.zm = None;
        without_zm.attrs[0] = Value::Text("three".into());
        let edits = Edits { updates: vec![(without_zm, read.versions[0].1)], ..Default::default() };
        let saved = table.save(&edits, &table.info().fields, [1].into_iter(), &read.revision, held).unwrap().unwrap();
        assert_eq!(saved.changes.updated, 1);
        assert_eq!(blob_at(&path, 1), before);
    }

    /// Heights that can't be given in the table's system refuse the save, which names the row and
    /// writes nothing; those of a layer or a table that doesn't say its system keep their numbers.
    #[test]
    fn gpkg_heights_without_a_transformation_are_refused() {
        use crate::crs_block::CrsBlock;
        let navd = CrsBlock::of_epsg(5703).unwrap();
        let (_dir, path, table) = high(Crs::Epsg(4269), navd, (-120.0, 38.0), 3000.0);
        let read = table.read_editable(MAX_EDITABLE).unwrap();
        let before = blob_at(&path, 1);
        let mut row = read.features[0].clone();
        row.attrs[0] = Value::Text("two".into());
        let edits = Edits { updates: vec![(row, read.versions[0].1)], ..Default::default() };
        let egm2008 = CrsBlock::of_epsg(3855).unwrap();
        let held = |heights| HeldIn { crs: Crs::Epsg(4269), heights };
        let e = table.save(&edits, &table.info().fields, [1].into_iter(), &read.revision, held(Some(&egm2008))).unwrap_err().to_string();
        assert!(e.contains("row 1") && e.contains("a height that can't be converted") && !e.contains("changed shape"), "{e}");
        let added = Edits { inserts: vec![read.features[0].clone()], ..Default::default() };
        let e = table.save(&added, &table.info().fields, [1].into_iter(), &read.revision, held(Some(&egm2008))).unwrap_err().to_string();
        assert!(e.contains("a new feature: it has a height that can't be converted"), "{e}");
        let after = table.read_editable(MAX_EDITABLE).unwrap();
        assert_eq!((after.features, after.revision.as_str()), (read.features.clone(), read.revision.as_str()));
        table.save(&edits, &table.info().fields, [1].into_iter(), &read.revision, held(Some(&CrsBlock::unknown()))).unwrap().unwrap();
        assert_eq!(blob_at(&path, 1), before);
        // A table whose datum pair has no ellipsoidal height conversion still saves edits to flat
        // rows without heights, and refuses only rows that carry a height, naming the row.
        let moon = Crs::parse("+proj=longlat +R=1737400 +no_defs").unwrap();
        let ellipsoid = CrsBlock::ellipsoidal();
        let dir2 = tempfile::tempdir().unwrap();
        let path2 = dir2.path().join("mixed.gpkg");
        let mut mixed = crate::Dataset::new("roads", crate::GeometryType::Point, vec![Field::new("name", crate::FieldType::Text)]);
        let pt = Geometry::Point(Coord::new(1.0, 2.0));
        mixed.push(Some(pt.clone()), vec![Value::Text("flat".into())]);
        mixed.push(Some(pt.clone()), vec![Value::Text("raised".into())]);
        let shape = Shape::with_zm(pt, Zm::new(Some(vec![10.0]), None).unwrap()).unwrap();
        mixed.features.set_shape(1, Some(shape), &mut crate::ZmDrops::default());
        super::super::write_in(&mixed, &path2, Crs::LonLat).unwrap();
        let mut flat_table = EditTable::open(&path2, "roads").unwrap();
        flat_table.src.info.crs_block = Some(ellipsoid.clone());
        let read = flat_table.read_editable(MAX_EDITABLE).unwrap();
        let mut flat_row = read.features[0].clone();
        flat_row.attrs[0] = Value::Text("edited".into());
        let moon_held = HeldIn { crs: moon, heights: Some(&ellipsoid) };
        let edits = Edits { updates: vec![(flat_row, read.versions[0].1)], ..Default::default() };
        let saved = flat_table.save(&edits, &flat_table.info().fields, [1].into_iter(), &read.revision, moon_held).unwrap().unwrap();
        assert_eq!(saved.changes.updated, 1);
        // Editing the row with a height is refused, naming row 2.
        let read = flat_table.read_editable(MAX_EDITABLE).unwrap();
        let mut raised = read.features[1].clone();
        raised.attrs[0] = Value::Text("edited".into());
        let edits = Edits { updates: vec![(raised, read.versions[1].1)], ..Default::default() };
        let e = flat_table.save(&edits, &flat_table.info().fields, [2].into_iter(), &read.revision, moon_held).unwrap_err().to_string();
        assert!(e.contains("row 2") && e.contains("a height that can't be converted"), "{e}");
    }

    /// Held in a third system, a stored geometry that can't be read is said to be unreadable, not
    /// unconvertible, which would send the user to the coordinate system.
    #[test]
    fn gpkg_an_unreadable_geometry_held_in_a_third_system_is_said_unreadable() {
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "INSERT INTO roads (fid, geom, name, lanes) VALUES (2,x'00','unreadable',2);
             CREATE TRIGGER modify_other AFTER UPDATE OF name ON roads WHEN NEW.fid=1
             BEGIN UPDATE roads SET lanes=7 WHERE fid=2; END;",
        )
        .unwrap();
        let table = EditTable::open(&path, "roads").unwrap();
        let read = table.read_editable(MAX_EDITABLE).unwrap();
        let mercator = Crs::WebMercator;
        let to = table.coord_crs().to(mercator).unwrap();
        let mut feature = read.features[0].clone();
        feature.geometry = feature.geometry.as_ref().and_then(|g| to.whole_geometry(g));
        feature.attrs[0] = Value::Text("edited".into());
        let edits = Edits { updates: vec![(feature, read.versions[0].1)], ..Default::default() };
        let error = table.save(&edits, &table.info().fields, [2].into_iter(), &read.revision, mercator).unwrap_err().to_string();
        assert!(error.contains("stored geometry can't be read") && !error.contains("converted"), "{error}");
    }

    #[test]
    fn gpkg_conflict_replace_evictions_are_removed_but_earlier_external_deletes_are_not() {
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        // INSERT OR REPLACE on a unique column deletes row 2 without firing a delete trigger.
        conn.execute_batch(
            "INSERT INTO roads (fid, name) VALUES (2, 'two'), (3, 'three');
             CREATE UNIQUE INDEX roads_name ON roads(name);
             CREATE TRIGGER evict AFTER UPDATE OF name ON roads WHEN NEW.fid = 1
             BEGIN INSERT OR REPLACE INTO roads (fid, name) VALUES (9, 'two'); END;",
        )
        .unwrap();
        let table = EditTable::open(&path, "roads").unwrap();
        let read = table.read_editable(MAX_EDITABLE).unwrap();
        assert_eq!(read.features.iter().map(|f| f.id).collect::<Vec<_>>(), vec![1, 2, 3]);
        // Deleted by someone else before this save: not this save's eviction.
        conn.execute("DELETE FROM roads WHERE fid = 3", []).unwrap();
        let mut changed = read.features[0].clone();
        changed.attrs[0] = Value::Text("changed".into());
        let edits = Edits { updates: vec![(changed, read.versions[0].1)], ..Default::default() };
        let saved = table
            .save(&edits, &table.info().fields, read.versions.iter().map(|(k, _)| *k), &read.revision, table.coord_crs())
            .unwrap()
            .unwrap();
        assert_eq!(conn.query_row("SELECT count(*) FROM roads WHERE fid = 2", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        assert_eq!(saved.removed, vec![2], "the evicted resident row is reported; the earlier external delete isn't");
        assert!(saved.features.iter().all(|f| f.id != 9), "an unknown trigger-inserted row must not join the loaded scope");
    }

    #[test]
    fn gpkg_metadata_triggers_cannot_change_features_after_spatial_repair() {
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER alter_after_snapshot AFTER UPDATE OF last_change ON gpkg_contents
            BEGIN UPDATE roads SET name = 'late mutation'; END;",
        )
        .unwrap();
        let table = EditTable::open(&path, "roads").unwrap();
        let loaded = table.read_editable(MAX_EDITABLE).unwrap();
        let mut feature = loaded.features[0].clone();
        feature.attrs[0] = Value::Text("must roll back".into());
        let edits = Edits { updates: vec![(feature, loaded.versions[0].1)], ..Default::default() };
        assert!(table.save(&edits, &table.info().fields, [1].into_iter(), &loaded.revision, table.coord_crs()).is_err());
        let after = table.read_editable(MAX_EDITABLE).unwrap();
        assert_eq!(after.features, loaded.features);
        assert_eq!(after.versions, loaded.versions);
        assert_eq!(after.revision, loaded.revision);
    }

    fn line(x: f64) -> Geometry {
        Geometry::Line(vec![vec![Coord::new(x, 2.0), Coord::new(x + 1.0, 3.0)]])
    }

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("roads.gpkg");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE gpkg_spatial_ref_sys (srs_id INTEGER PRIMARY KEY, organization TEXT, organization_coordsys_id INTEGER);
             INSERT INTO gpkg_spatial_ref_sys VALUES (4326, 'EPSG', 4326);
             CREATE TABLE gpkg_contents (table_name TEXT PRIMARY KEY, last_change TEXT, min_x DOUBLE, min_y DOUBLE, max_x DOUBLE, max_y DOUBLE);
             INSERT INTO gpkg_contents VALUES ('roads', '2026-01-01T00:00:00.000Z', 0, 0, 2, 3);
             CREATE TABLE gpkg_geometry_columns (table_name TEXT, column_name TEXT, geometry_type_name TEXT, srs_id INTEGER, z INTEGER, m INTEGER);
             INSERT INTO gpkg_geometry_columns VALUES ('roads', 'geom', 'LINESTRING', 4326, 0, 0);
             CREATE TABLE roads (fid INTEGER PRIMARY KEY, geom LINESTRING, name TEXT DEFAULT 'default', lanes INTEGER DEFAULT 2, photo BLOB);
             CREATE TABLE other (v TEXT);
             INSERT INTO other VALUES ('keep');",
        ).unwrap();
        let g = line(1.0);
        conn.execute(
            "INSERT INTO roads VALUES (1, ?1, 'old', 2, x'00ff')",
            [header_blob(&wkb::encode_single(&g).unwrap(), &g.extent(), 4326)],
        )
        .unwrap();
        (dir, path)
    }

    fn blob_at(path: &Path, id: i64) -> Vec<u8> {
        Connection::open(path).unwrap().query_row("SELECT geom FROM roads WHERE fid = ?1", [id], |r| r.get(0)).unwrap()
    }

    fn update(table: &EditTable, geometry: Option<Geometry>) -> Edits {
        let read = table.read_editable(MAX_EDITABLE).unwrap();
        let mut f = read.features[0].clone();
        f.set_shape(geometry.map(Shape::flat));
        Edits { updates: vec![(f, read.versions[0].1)], ..Default::default() }
    }

    #[test]
    fn gpkg_single_lines_and_transaction_rollback() {
        let (_dir, path) = fixture();
        let table = EditTable::open(&path, "ROADS").unwrap();
        let saved = table
            .save(&update(&table, Some(line(4.0))), &table.info().fields, std::iter::empty(), REVISION, table.coord_crs())
            .unwrap()
            .unwrap();
        assert_eq!(saved.changes.updated, 1);
        let bytes = blob_at(&path, 1);
        let (_, body) = split_blob(&bytes).unwrap();
        assert_eq!(body.get(1..5), Some(2u32.to_le_bytes().as_slice()));
        assert_eq!(wkb::decode(body), Some(line(4.0)));
        assert_eq!(saved.changes.versions, table.read_editable(MAX_EDITABLE).unwrap().versions);
        let part = vec![Coord::new(5.0, 2.0), Coord::new(6.0, 3.0)];
        let multipart = Geometry::Line(vec![part.clone(), part]);
        assert!(
            table
                .save(&update(&table, Some(multipart)), &table.info().fields, std::iter::empty(), &saved.revision, table.coord_crs())
                .unwrap_err()
                .to_string()
                .contains("holds one part")
        );
        assert_eq!(blob_at(&path, 1), bytes);

        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER no_bad BEFORE INSERT ON roads WHEN NEW.name = 'bad' BEGIN SELECT RAISE(ABORT, 'bad name'); END;",
        )
        .unwrap();
        let read = table.read_editable(MAX_EDITABLE).unwrap();
        let mut changed = read.features[0].clone();
        changed.attrs[0] = Value::Text("partial".into());
        let new = Feature::new(100, Some(line(7.0)), vec![Value::Text("bad".into()), Value::Null]);
        let edits = Edits { updates: vec![(changed, read.versions[0].1)], inserts: vec![new], ..Default::default() };
        let before: String = conn.query_row("SELECT last_change FROM gpkg_contents", [], |r| r.get(0)).unwrap();
        assert!(
            table
                .save(&edits, &table.info().fields, std::iter::empty(), &read.revision, table.coord_crs())
                .unwrap_err()
                .to_string()
                .contains("bad name")
        );
        assert_eq!(conn.query_row("SELECT name FROM roads WHERE fid = 1", [], |r| r.get::<_, String>(0)).unwrap(), "old");
        assert_eq!(conn.query_row("SELECT count(*) FROM roads", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        assert_eq!(conn.query_row("SELECT last_change FROM gpkg_contents", [], |r| r.get::<_, String>(0)).unwrap(), before);
        assert_eq!(blob_at(&path, 1), bytes);
    }

    #[test]
    fn gpkg_conflicts_fingerprint_unexposed_columns() {
        let (_dir, path) = fixture();
        let table = EditTable::open(&path, "roads").unwrap();
        let edits = update(&table, Some(line(4.0)));
        let conn = Connection::open(&path).unwrap();
        conn.execute("UPDATE roads SET photo = x'01ff' WHERE fid = 1", []).unwrap();
        assert_eq!(
            table.save(&edits, &table.info().fields, std::iter::empty(), REVISION, table.coord_crs()).unwrap().unwrap_err(),
            vec![Conflict::Changed(1)]
        );
        assert_eq!(conn.query_row("SELECT last_change FROM gpkg_contents", [], |r| r.get::<_, String>(0)).unwrap(), REVISION);
        conn.execute("DELETE FROM roads WHERE fid = 1", []).unwrap();
        assert_eq!(
            table.save(&edits, &table.info().fields, std::iter::empty(), REVISION, table.coord_crs()).unwrap().unwrap_err(),
            vec![Conflict::Deleted(1)]
        );
        assert_ne!(
            fingerprint([ValueRef::Text(b"a"), ValueRef::Text(b"bc")].into_iter()),
            fingerprint([ValueRef::Text(b"ab"), ValueRef::Text(b"c")].into_iter())
        );
        assert_ne!(fingerprint([ValueRef::Text(b"1")].into_iter()), fingerprint([ValueRef::Blob(b"1")].into_iter()));
        assert_ne!(fingerprint([ValueRef::Integer(1)].into_iter()), fingerprint([ValueRef::Real(1.0)].into_iter()));
    }

    #[test]
    fn gpkg_editable_keeps_null_and_empty_but_skips_bad_rows() {
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        conn.execute(
            "INSERT INTO roads (fid, geom) VALUES (2, NULL), (3, ?1), (4, x'47500003'), (5, 'not geometry')",
            [header_blob(&[], &Extent::EMPTY, 4326)],
        )
        .unwrap();
        let table = EditTable::open(&path, "roads").unwrap();
        let read = table.read_editable(MAX_EDITABLE).unwrap();
        assert_eq!((read.matched, read.skipped, read.features.len()), (5, 2, 3));
        assert_eq!(read.versions.iter().map(|(k, _)| *k).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert!(read.features[1..].iter().all(|f| f.geometry.is_none()));
        assert_eq!(table.read_editable(0).unwrap().features.len(), 1);
        let edits = Edits { deletes: read.versions, ..Default::default() };
        assert_eq!(
            table
                .save(&edits, &table.info().fields, std::iter::empty(), &read.revision, table.coord_crs())
                .unwrap()
                .unwrap()
                .changes
                .deleted,
            3
        );
        assert_eq!(conn.query_row("SELECT count(*) FROM roads", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
        assert_eq!(conn.query_row("SELECT geom FROM roads WHERE fid = 4", [], |r| r.get::<_, Vec<u8>>(0)).unwrap(), b"GP\0\x03");
    }

    /// A collection of a point and a polygon loads as its point, which every read says with the
    /// count; a save refuses to write that row's shape (the polygon would go) or to remove it, but
    /// writes its attributes. A collection of two points loads whole: nothing is said, and it saves.
    #[test]
    fn gpkg_collection_parts_are_said_and_never_overwritten() {
        use super::super::super::{FeatureSource, Request, gpkg_mem::GpkgMemSource, materialize};
        use crate::loss::LossCode;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.gpkg");
        let point = Geometry::Point(Coord::new(1.0, 2.0));
        let mut ds = crate::Dataset::new("c", crate::GeometryType::Point, vec![Field::new("name", crate::FieldType::Text)]);
        ds.push(Some(point.clone()), vec![Value::Text("old".into())]);
        super::super::write(&ds, &path).unwrap();
        let conn = Connection::open(&path).unwrap();
        register_functions(&conn).unwrap();
        conn.execute("UPDATE gpkg_geometry_columns SET geometry_type_name = 'GEOMETRY'", []).unwrap();
        let ring = vec![Coord::new(3.0, 3.0), Coord::new(4.0, 3.0), Coord::new(4.0, 4.0), Coord::new(3.0, 3.0)];
        let polygon = Geometry::Polygon(vec![vec![ring]]);
        let stored = || conn.query_row("SELECT geom FROM c", [], |r| r.get::<_, Vec<u8>>(0)).unwrap();
        for (second, lossy) in [(&polygon, true), (&point, false)] {
            let mut body = vec![1, 7, 0, 0, 0, 2, 0, 0, 0];
            body.extend(wkb::encode(&point));
            body.extend(wkb::encode(second));
            let original = header_blob(&body, &point.extent().union(&second.extent()), 4326);
            conn.execute("UPDATE c SET geom = ?1", [&original]).unwrap();

            let lost = |notes: &crate::loss::Notes| {
                let said = notes.iter().filter(|n| n.loss == Some(LossCode::DroppedGeometry)).count();
                assert!(
                    notes.iter().all(|n| n.loss != Some(LossCode::DroppedGeometry) || n.contains("1 feature lost parts of its geometry")),
                    "{notes:?}"
                );
                said
            };
            let want = usize::from(lossy);
            let file = GpkgSource::open(&path, None).unwrap();
            let upload = GpkgMemSource::open_shared(super::super::super::Shared(Arc::new(std::fs::read(&path).unwrap())), None).unwrap();
            let all = Request { extent: None, limit: 1000, own: None };
            let view = Request { extent: Some(Extent::new(0.0, 0.0, 5.0, 5.0)), ..all };
            for source in [&file as &dyn FeatureSource, &upload] {
                assert_eq!(lost(&materialize(source).unwrap().1.messages), want);
                assert_eq!(lost(&source.read(&all).unwrap().notes), want);
                assert_eq!(lost(&source.read(&view).unwrap().notes), want);
                assert_eq!(lost(&source.visit_chunks(None, 1 << 20, &mut |_| Ok(())).unwrap().notes), want);
            }
            assert_eq!(lost(&file.read_complete_extent(&view).unwrap().notes), want);

            let table = EditTable::open(&path, "c").unwrap();
            let read = table.read_editable(MAX_EDITABLE).unwrap();
            assert_eq!((read.part_kept, read.not_whole.len()), (want, want));
            let save = |edits: &Edits| {
                let revision = table.read_editable(1).unwrap().revision;
                table.save(edits, &table.info().fields, std::iter::empty(), &revision, table.coord_crs())
            };
            let mut attributes = update(&table, read.features[0].geometry.clone());
            attributes.updates[0].0.attrs[0] = Value::Text(format!("new {lossy}"));
            let saved = save(&attributes).unwrap().unwrap();
            // The load said its parts already.
            assert_eq!((saved.changes.updated, saved.part_kept), (1, 0));
            assert_eq!(stored(), original);
            for shape in [None, Some(Geometry::Point(Coord::new(9.0, 9.0)))] {
                let saved = save(&update(&table, shape));
                if lossy {
                    let error = saved.unwrap_err().to_string();
                    assert!(error.contains("row 1 has an edited shape") && error.contains("Nothing was saved"), "{error}");
                    assert_eq!(stored(), original);
                } else {
                    assert_eq!(saved.unwrap().unwrap().changes.updated, 1);
                }
            }
        }
    }

    /// A read that splits by type gives a collection's every part, nested ones too, in the layer of
    /// its type with the feature's id and attributes, beside the features of that type alone. It
    /// says only what can't be read as lost. A table whose features each have one type isn't split.
    #[test]
    fn gpkg_collections_split_into_a_layer_for_each_type() {
        use super::super::super::{FeatureSource, gpkg_mem::GpkgMemSource, split::materialize};
        use crate::{GeometryType, loss::LossCode};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.gpkg");
        let c = Coord::new;
        let point = |x: f64| Geometry::Point(c(x, 1.0));
        let line = |n: usize| Geometry::Line(vec![(0..n).map(|i| c(i as f64, 5.0)).collect()]);
        let polygon = Geometry::Polygon(vec![vec![vec![c(3.0, 3.0), c(4.0, 3.0), c(4.0, 4.0), c(3.0, 3.0)]]]);
        let collection = |members: &[Vec<u8>]| {
            let mut body = vec![1, 7, 0, 0, 0, members.len() as u8, 0, 0, 0];
            body.extend(members.concat());
            body
        };
        let mut ds = crate::Dataset::new("c", GeometryType::Point, vec![Field::new("name", crate::FieldType::Text)]);
        for name in ["point", "mixed", "polygon", "none"] {
            ds.push(Some(point(0.0)), vec![Value::Text(name.into())]);
        }
        super::super::write(&ds, &path).unwrap();
        let conn = Connection::open(&path).unwrap();
        register_functions(&conn).unwrap();
        conn.execute("UPDATE gpkg_geometry_columns SET geometry_type_name = 'GEOMETRY'", []).unwrap();
        let whole = Extent::new(0.0, 0.0, 9.0, 9.0);
        let store = |row: i64, body: &[u8]| {
            let sql = "UPDATE c SET geom = ?1 WHERE rowid = ?2";
            conn.execute(sql, rusqlite::params![header_blob(body, &whole, 4326), row]).unwrap();
        };
        store(3, &wkb::encode(&polygon));
        conn.execute("UPDATE c SET geom = NULL WHERE rowid = 4", []).unwrap();
        let read = || {
            let file = GpkgSource::open(&path, None).unwrap();
            let upload = GpkgMemSource::open_shared(super::super::super::Shared(Arc::new(std::fs::read(&path).unwrap())), None).unwrap();
            [&file as &dyn FeatureSource, &upload].map(|source| {
                let (ds, mut report) = materialize(source).unwrap();
                let mut layers = std::mem::take(&mut report.split);
                layers.insert(0, ds);
                let rows = |l: &crate::Dataset| {
                    l.features
                        .rows()
                        .map(|r| (r.id(), r.geometry().map(std::borrow::Cow::into_owned), r.value(0).to_string()))
                        .collect::<Vec<_>>()
                };
                let layers: Vec<_> = layers.iter().map(|l| (l.name.clone(), l.geometry_type, rows(l))).collect();
                let lost = report.messages.iter().filter(|n| n.loss == Some(LossCode::DroppedGeometry)).count();
                (layers, lost, report.messages.texts().any(|t| t.contains("1 feature has more than one geometry type")))
            })
        };
        let row = |id: u64, geometry: Option<Geometry>, name: &str| (id, geometry, name.to_string());
        // One type in each feature: one layer, of several types.
        for (layers, lost, said) in read() {
            assert_eq!((layers.len(), layers[0].0.as_str(), layers[0].2.len(), lost, said), (1, "c", 4, 0, false));
        }
        for unusable in [false, true] {
            // Its second point is in a collection that starts with another type.
            let nested = collection(&[wkb::encode(&polygon), wkb::encode(&point(2.0))]);
            let mut members = vec![wkb::encode(&point(1.0)), nested, wkb::encode(&line(2))];
            if unusable {
                members.push(wkb::encode(&line(1)));
            }
            store(2, &collection(&members));
            for (layers, lost, said) in read() {
                let points = Geometry::MultiPoint(vec![c(1.0, 1.0), c(2.0, 1.0)]);
                assert_eq!(
                    layers,
                    // As many polygons as points: the rows without geometry stay with the polygons.
                    [
                        (
                            "c polygons".to_string(),
                            GeometryType::Polygon,
                            vec![row(2, Some(polygon.clone()), "mixed"), row(3, Some(polygon.clone()), "polygon"), row(4, None, "none")]
                        ),
                        (
                            "c points".to_string(),
                            GeometryType::Point,
                            vec![row(1, Some(point(0.0)), "point"), row(2, Some(points), "mixed")]
                        ),
                        ("c lines".to_string(), GeometryType::Polyline, vec![row(2, Some(line(2)), "mixed")]),
                    ]
                );
                assert_eq!((lost, said), (usize::from(unusable), true));
            }
        }
    }

    /// A sample that leaves out the collection says nothing of its parts, saving another attribute
    /// of one stored without an envelope keeps all of its parts in the spatial index, and a row the
    /// save reads back with only some of its parts (the column's default) is counted.
    #[test]
    fn gpkg_collection_parts_are_counted_and_indexed_as_stored() {
        use super::super::super::{FeatureSource, Request, gpkg_mem::GpkgMemSource};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.gpkg");
        let point = Geometry::Point(Coord::new(1.0, 2.0));
        let mut ds = crate::Dataset::new("c", crate::GeometryType::Point, vec![Field::new("name", crate::FieldType::Text)]);
        ds.push(Some(point.clone()), vec![Value::Text("clean".into())]);
        ds.push(Some(point.clone()), vec![Value::Text("parts".into())]);
        super::super::write(&ds, &path).unwrap();
        let conn = Connection::open(&path).unwrap();
        register_functions(&conn).unwrap();
        conn.execute("UPDATE gpkg_geometry_columns SET geometry_type_name = 'GEOMETRY'", []).unwrap();
        let ring = vec![Coord::new(30.0, 30.0), Coord::new(40.0, 30.0), Coord::new(40.0, 40.0), Coord::new(30.0, 30.0)];
        let mut body = vec![1, 7, 0, 0, 0, 2, 0, 0, 0];
        body.extend(wkb::encode(&point));
        body.extend(wkb::encode(&Geometry::Polygon(vec![vec![ring]])));
        // No envelope: flags of a little-endian header alone.
        let collection = [b"GP\0\x01".as_slice(), &4326i32.to_le_bytes(), &body].concat();
        conn.execute("UPDATE c SET geom = ?1 WHERE fid = 2", [&collection]).unwrap();

        // Once by the index, then by a scan, as an upload always is.
        let indexed = |path: &Path| GpkgSource::open(path, None).unwrap();
        let plain = dir.path().join("plain.gpkg");
        std::fs::copy(&path, &plain).unwrap();
        let no_extent = "DROP TABLE rtree_c_geom; UPDATE gpkg_contents SET min_x = NULL";
        Connection::open(&plain).unwrap().execute_batch(no_extent).unwrap();
        let upload = GpkgMemSource::open_shared(super::super::super::Shared(Arc::new(std::fs::read(&plain).unwrap())), None).unwrap();
        // Measured from the geometries, with the parts left out, as no extent is declared.
        assert_eq!(upload.info().extent, Extent::new(1.0, 2.0, 40.0, 40.0));
        let view = |limit| Request { extent: Some(Extent::new(0.0, 0.0, 50.0, 50.0)), limit, own: None };
        for source in [&indexed(&path) as &dyn FeatureSource, &indexed(&plain), &upload] {
            for (limit, said) in [(1, 0), (2, 1)] {
                let read = source.read(&view(limit)).unwrap();
                assert_eq!(read.features.iter().map(|f| f.id).collect::<Vec<_>>(), [1, 2][..limit]);
                let lost = read.notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedGeometry)).count();
                assert_eq!(lost, said, "{limit}: {:?}", read.notes);
            }
        }

        let table = EditTable::open(&path, "c").unwrap();
        let read = table.read_editable(MAX_EDITABLE).unwrap();
        let mut edited = read.features[1].clone();
        edited.attrs[0] = Value::Text("new".into());
        let edits = Edits { updates: vec![(edited, read.versions[1].1)], ..Default::default() };
        let save = |edits: &Edits, revision: &str| {
            table.save(edits, &table.info().fields, [1, 2].into_iter(), revision, table.coord_crs()).unwrap().unwrap()
        };
        let saved = save(&edits, &read.revision);
        assert_eq!((saved.changes.updated, saved.part_kept), (1, 0));
        let within = "SELECT count(*) FROM rtree_c_geom WHERE id = 2 AND minx <= 1 AND maxx >= 40 AND miny <= 2 AND maxy >= 40";
        assert_eq!(conn.query_row(within, [], |r| r.get::<_, i64>(0)).unwrap(), 1);

        // A trigger stands in for a default: the row inserted without a shape is given one.
        conn.execute_batch(
            "CREATE TRIGGER shaped AFTER INSERT ON c BEGIN UPDATE c SET geom = (SELECT geom FROM c WHERE fid = 2) WHERE fid = NEW.fid; END",
        )
        .unwrap();
        let table = EditTable::open(&path, "c").unwrap();
        let edits = Edits { inserts: vec![Feature::new(9, None, vec![Value::Null])], ..Default::default() };
        let saved = table.save(&edits, &table.info().fields, [1, 2].into_iter(), &saved.revision, table.coord_crs()).unwrap().unwrap();
        assert_eq!((saved.features[0].geometry.as_ref(), saved.part_kept), (Some(&point), 1));
        assert_eq!(saved.changes.not_whole, [(3, true)]);

        // An edited attribute whose trigger replaces a collection read in part with another: new.
        let replaced = "CREATE TRIGGER moved AFTER UPDATE OF name ON c BEGIN
            UPDATE c SET geom = (SELECT geom FROM c WHERE fid = 2) WHERE fid = NEW.fid; END";
        let mut other = collection.clone();
        // The low byte of the point's x, after the 8-byte header, the collection's 9 and the point's 5.
        other[8 + 9 + 5] ^= 1;
        conn.execute("UPDATE c SET geom = ?1 WHERE fid = 1", [&other]).unwrap();
        conn.execute_batch(replaced).unwrap();
        let table = EditTable::open(&path, "c").unwrap();
        let read = table.read_editable(MAX_EDITABLE).unwrap();
        assert_eq!(read.part_kept, 3);
        let mut edited = read.features[0].clone();
        edited.attrs[0] = Value::Text("moved".into());
        let edits = Edits { updates: vec![(edited, read.versions[0].1)], ..Default::default() };
        let saved = table.save(&edits, &table.info().fields, [1, 2, 3].into_iter(), &read.revision, table.coord_crs()).unwrap().unwrap();
        assert_eq!((saved.changes.updated, saved.part_kept), (1, 1));
    }

    /// The blob of a half circle from (0, 0) to (10, 0), given by three points, with or without heights.
    fn arc(heights: bool) -> Vec<u8> {
        let (ty, numbers) = if heights { (1008u32, 3) } else { (8, 2) };
        let points = [[0.0, 0.0, 1.0], [5.0, 5.0, 2.0], [10.0, 0.0, 3.0_f64]];
        let points: Vec<u8> = points.iter().flat_map(|p| &p[..numbers]).flat_map(|v| v.to_le_bytes()).collect();
        let body = [&[1][..], &ty.to_le_bytes(), &3u32.to_le_bytes(), &points].concat();
        header_blob(&body, &Extent::new(0.0, 0.0, 10.0, 5.0), 4326)
    }

    /// The blob of `n` circles of diameter 1 from (`x`, 0), one after the other in one curve.
    fn circles(x: f64, n: usize) -> Vec<u8> {
        let [start, opposite] = [x, x + 1.0].map(|x| [x, 0.0].map(f64::to_le_bytes).concat());
        let points = [[&start[..], &opposite].concat().repeat(n), start].concat();
        let body = [&[1, 8, 0, 0, 0][..], &(2 * n as u32 + 1).to_le_bytes(), &points].concat();
        header_blob(&body, &Extent::new(x, -0.5, x + 1.0, 0.5), 4326)
    }

    /// Cancel stops the measuring of a curve without an envelope, also within it: a save beside one then
    /// saves nothing, and the browser's reader doesn't open the table with a smaller extent.
    #[test]
    fn cancel_stops_the_measuring_of_a_curve() {
        use crate::progress::{install, tests::Counted};
        let stopping = |stop| install(Some(Arc::new(Counted { after_checks: Some(stop), ..Default::default() })));
        // How often a save beside `n` circles, and an opening, look at Cancel. A trigger that writes
        // rows makes the save measure every one again.
        let looks = |n: usize, trigger: &str| {
            let (_dir, path) = fixture();
            let conn = Connection::open(&path).unwrap();
            let blob = [&b"GP\0\x01"[..], &4326i32.to_le_bytes(), &circles(0.0, n)[40..]].concat();
            conn.execute("INSERT INTO roads (fid, geom) VALUES (2, ?1)", [blob]).unwrap();
            conn.execute_batch(trigger).unwrap();
            let table = EditTable::open(&path, "roads").unwrap();
            let (edits, before) = (update(&table, Some(line(5.0))), table.read_editable(MAX_EDITABLE).unwrap());
            let mut saving = 0;
            loop {
                let run = stopping(saving);
                let saved = table.save(&edits, &table.info().fields, [1, 2].into_iter(), &before.revision, table.coord_crs());
                drop(run);
                let Err(e) = saved else { break };
                assert!(matches!(e, DataError::Cancelled), "look {saving}: {e}");
                assert_eq!(table.read_editable(MAX_EDITABLE).unwrap().features, before.features);
                saving += 1;
            }
            let whole = contents_bounds(&conn);
            assert!(whole.min_y < -0.49, "{whole:?}");
            conn.execute("UPDATE gpkg_contents SET min_x = NULL", []).unwrap();
            let bytes = Arc::new(std::fs::read(&path).unwrap());
            let mut opening = 0;
            loop {
                let _run = stopping(opening);
                match crate::source::gpkg_mem::GpkgMemSource::open_shared(crate::source::Shared(bytes.clone()), None) {
                    Ok(source) => break assert_eq!(crate::source::FeatureSource::info(&source).extent, whole),
                    Err(e) => assert!(matches!(e, DataError::Cancelled), "look {opening}: {e}"),
                }
                opening += 1;
            }
            (saving, opening)
        };
        for trigger in ["", "CREATE TRIGGER t AFTER UPDATE ON roads WHEN NEW.fid = 1 BEGIN UPDATE roads SET lanes = 7 WHERE fid = 2; END"] {
            let (long, short) = (looks(3_000, trigger), looks(1, trigger));
            assert!(long.0 > short.0 && long.1 > short.1, "{long:?} {short:?}");
            // Each of the two rows, and before the save commits.
            assert!(short.0 >= 3, "{short:?}");
        }
    }

    /// Cancel stops the browser's scan for an extent at the row it comes at, whatever rows follow.
    #[test]
    fn cancel_ends_the_scan_for_an_extent() {
        use crate::progress::{install, tests::Counted};
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        let blob = [&b"GP\0\x01"[..], &4326i32.to_le_bytes(), &circles(0.0, 3_000)[40..]].concat();
        for _ in 0..20 {
            conn.execute("INSERT INTO roads (geom) VALUES (?1)", [&blob]).unwrap();
        }
        conn.execute("UPDATE gpkg_contents SET min_x = NULL", []).unwrap();
        let bytes = Arc::new(std::fs::read(&path).unwrap());
        // How often an opening looks at Cancel, which comes at its look `stop`.
        let open = |stop| {
            let probe = Arc::new(Counted { after_checks: stop, ..Default::default() });
            let run = install(Some(probe.clone()));
            let opened = crate::source::gpkg_mem::GpkgMemSource::open_shared(crate::source::Shared(bytes.clone()), None).map(|_| ());
            drop(run);
            (opened, probe.checks.load(Ordering::Relaxed))
        };
        let (opened, whole) = open(None);
        opened.unwrap();
        // Each of the 20 curves, and each of the 21 rows.
        assert!(whole >= 41, "{whole}");
        for stop in 0..whole {
            let (opened, looks) = open(Some(stop));
            assert!(matches!(opened, Err(DataError::Cancelled)), "look {stop}");
            // Within a curve it is seen once more, at the next row.
            assert!(looks <= stop + 2, "look {stop}: {looks}");
        }
    }

    /// An opening that Cancel reaches while it looks for the type of a table declared as plain `GEOMETRY`
    /// says so, rather than giving a source without one.
    #[test]
    fn cancel_ends_an_opening_that_looks_for_the_type() {
        use crate::progress::{install, tests::Counted};
        use crate::source::{FeatureSource, Shared, gpkg::GpkgSource, gpkg_mem::GpkgMemSource};
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        conn.execute("UPDATE gpkg_geometry_columns SET geometry_type_name = 'GEOMETRY'", []).unwrap();
        conn.execute("UPDATE roads SET geom = ?1", [circles(0.0, 3_000)]).unwrap();
        let bytes = Arc::new(std::fs::read(&path).unwrap());
        let desktop = || GpkgSource::open(&path, None).map(|s| s.info().geometry_type);
        let browser = || GpkgMemSource::open_shared(Shared(bytes.clone()), None).map(|s| s.info().geometry_type);
        for (reader, open) in [("desktop", &desktop as &dyn Fn() -> Result<crate::GeometryType>), ("browser", &browser)] {
            let mut stop = 0;
            let kind = loop {
                let _run = install(Some(Arc::new(Counted { after_checks: Some(stop), ..Default::default() })));
                match open() {
                    Ok(kind) => break kind,
                    Err(e) => assert!(matches!(e, DataError::Cancelled), "{reader}, look {stop}: {e}"),
                }
                stop += 1;
            };
            assert_eq!(kind, crate::GeometryType::Polyline, "{reader}, look {stop}");
            assert!(stop >= 2, "{reader}: {stop}");
        }
    }

    /// The bounds the file gives the table.
    fn contents_bounds(conn: &Connection) -> Extent {
        conn.query_row("SELECT min_x, min_y, max_x, max_y FROM gpkg_contents", [], |r| {
            Ok(Extent::new(r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .unwrap()
    }

    /// The table read by the desktop's reader and by the browser's.
    fn both_readers(path: &Path) -> [Box<dyn crate::source::FeatureSource>; 2] {
        let bytes = crate::source::Shared(Arc::new(std::fs::read(path).unwrap()));
        let upload = crate::source::gpkg_mem::GpkgMemSource::open_shared(bytes, None).unwrap();
        [Box::new(GpkgSource::open(path, None).unwrap()), Box::new(upload)]
    }

    /// Every read gives curves as segments and says how many features it gives had them. A malformed
    /// curve is left out and counted.
    #[test]
    fn a_curve_is_read_as_segments_and_said() {
        use crate::source::{Request, materialize};
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        conn.execute("UPDATE roads SET geom = ?1", [arc(true)]).unwrap();
        let mut even = arc(true);
        let count = even.len() - 3 * 24 - 4;
        even[count] = 2;
        conn.execute("INSERT INTO roads (geom) VALUES (?1), (?2)", [arc(true), even]).unwrap();
        for declared in ["COMPOUNDCURVE", "GEOMETRY"] {
            conn.execute("UPDATE gpkg_geometry_columns SET geometry_type_name = ?1", [declared]).unwrap();
            assert!(both_readers(&path).iter().all(|s| s.info().geometry_type == crate::GeometryType::Polyline), "{declared}");
        }
        let said = |notes: &crate::loss::Notes, count: &str| {
            let said: Vec<_> = notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::ApproximatedCurve)).collect();
            assert!(matches!(said[..], [one] if one.contains(count)), "{notes:?}");
        };
        let whole = Some(Extent::new(0.0, 0.0, 10.0, 5.0));
        for source in both_readers(&path) {
            let read = |extent, limit| source.read(&Request { extent, limit, own: None }).unwrap();
            let (all, near, (ds, report)) = (read(None, 10), read(whole, 10), materialize(source.as_ref()).unwrap());
            for (features, skipped, notes) in [
                (all.features, all.skipped, &all.notes),
                (near.features, near.skipped, &near.notes),
                (ds.features.to_vec(), report.skipped, &report.messages),
            ] {
                assert_eq!((features.len(), skipped), (2, 1));
                assert!(matches!(&features[0].geometry, Some(Geometry::Line(l)) if l[0].len() == 65));
                assert_eq!(features[0].zm().and_then(Zm::z).map(|z| z[16]), Some(1.5));
                said(notes, "2 features had curves");
            }
            said(&read(whole, 1).notes, "1 feature had curves");
        }
    }

    /// A view of curves is kept within its budget through the index, by a scan and in the browser.
    #[test]
    fn a_view_keeps_curves_within_its_budget() {
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        conn.execute("DELETE FROM roads", []).unwrap();
        for i in 0..20 {
            let mut blob = circles(0.0, 20);
            if i == 1 {
                // The point count, after the header, the envelope, the byte order and the type: an arc cut short.
                blob[8 + 32 + 5] -= 1;
            }
            conn.execute("INSERT INTO roads (geom) VALUES (?1)", [blob]).unwrap();
        }
        conn.execute_batch(
            "CREATE VIRTUAL TABLE rtree_roads_geom USING rtree(id, minx, maxx, miny, maxy);
             INSERT INTO rtree_roads_geom SELECT fid, 0, 1, -0.5, 0.5 FROM roads;",
        )
        .unwrap();
        for source in both_readers(&path).map(Arc::from) {
            for extent in [None, Some(Extent::new(0.0, -1.0, 1.0, 1.0))] {
                crate::source::memory::assert_curves_kept_within_budget(&source, extent);
            }
        }
    }

    /// An edited or removed shape stops the whole save when the stored one is a curve, even one whose
    /// points lie in a line, which no notice counts. Other edits and deletions are saved, and leave stored
    /// curves as they are.
    #[test]
    fn a_save_keeps_a_stored_curve() {
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        conn.execute("UPDATE gpkg_geometry_columns SET geometry_type_name = 'GEOMETRY'", []).unwrap();
        let mut in_line = arc(false);
        // The middle point's y, after the 40-byte header, the curve's 9, a point's 16 and the x.
        in_line[73..81].fill(0);
        conn.execute("INSERT INTO roads (fid, geom) VALUES (2, ?1), (3, ?1), (4, ?2)", [arc(false), in_line]).unwrap();
        let table = EditTable::open(&path, "roads").unwrap();
        let read = table.read_editable(MAX_EDITABLE).unwrap();
        assert!(read.notes.iter().any(|n| n.contains("2 features had curves")), "{:?}", read.notes);
        assert_eq!(read.not_whole, [2, 3, 4].into());
        let edited = |row: usize, shape: Option<Geometry>, name: &str| {
            let mut feature = read.features[row].clone();
            feature.geometry = shape;
            feature.attrs[0] = Value::Text(name.into());
            (feature, read.versions[row].1)
        };
        let save = |updates, deletes| {
            let edits = Edits { updates, deletes, ..Default::default() };
            table.save(&edits, &table.info().fields, [1, 2, 3, 4].into_iter(), &read.revision, table.coord_crs())
        };
        // The curve's segments with one vertex moved in x.
        let moved = |to: fn(f64) -> f64| {
            let Some(Geometry::Line(mut lines)) = read.features[1].geometry.clone() else { panic!() };
            lines[0][20].x = to(lines[0][20].x);
            Some(Geometry::Line(lines))
        };
        let first = blob_at(&path, 1);
        for shape in [moved(|x| x + 0.001), None] {
            let curves = (1..4).map(|row| edited(row, shape.clone(), "curve"));
            let edits = [edited(0, Some(line(4.0)), "road")].into_iter().chain(curves).collect();
            let error = save(edits, vec![]).unwrap_err().to_string();
            assert!(error.contains("3 edited shapes are stored with curves") && error.contains("rows 2, 3, 4 to save"), "{error}");
        }
        assert_eq!(blob_at(&path, 1), first);
        let one = crate::source::edits::curves_refused(&[1]);
        assert!(one.starts_with("1 edited shape is stored") && one.contains("of row 1 to save"), "{one}");
        let many = crate::source::edits::curves_refused(&(1..=22).collect::<Vec<_>>());
        assert!(many.starts_with("22 edited shapes") && many.contains(", 20 and 2 more to save"), "{many}");
        // Another last digit, as another computer can give, isn't an edit.
        let edits = vec![edited(0, Some(line(4.0)), "road"), edited(1, moved(f64::next_up), "curve")];
        assert_eq!(save(edits, vec![read.versions[2]]).unwrap().unwrap().changes.not_whole, [(1, false), (2, true)]);
        assert_ne!(blob_at(&path, 1), first);
        assert_eq!(blob_at(&path, 2), arc(false));
        let names: String = conn.query_row("SELECT group_concat(name) FROM roads", [], |r| r.get(0)).unwrap();
        assert_eq!(names, "road,curve,default");
    }

    /// A collection of a point and a curve polygon, split, gives the polygon a layer of its own.
    #[test]
    fn a_curve_beside_a_point_is_split_from_it() {
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        conn.execute("UPDATE gpkg_geometry_columns SET geometry_type_name = 'GEOMETRY'", []).unwrap();
        let head = |ty: u8, n: u8| [1, ty, 0, 0, 0, n, 0, 0, 0];
        let circle = [5.0, 0.0, -5.0, 0.0, 5.0, 0.0_f64].map(f64::to_le_bytes).concat();
        let point = wkb::encode(&Geometry::Point(Coord::new(1.0, 2.0)));
        let collection = [&head(7, 2)[..], &point, &head(10, 1), &head(8, 3), &circle].concat();
        conn.execute("UPDATE roads SET geom = ?1", [header_blob(&collection, &Extent::new(-5.0, -5.0, 5.0, 5.0), 4326)]).unwrap();
        for source in both_readers(&path) {
            let (ds, report) = crate::source::split::materialize(source.as_ref()).unwrap();
            // Which of the two is the layer and which the split one differs with the reader.
            let mut layers = report.split.iter().chain([&ds]).filter_map(|layer| layer.features[0].geometry.clone());
            assert!(layers.any(|g| matches!(g, Geometry::Polygon(p) if p[0][0].len() == 129)), "{:?}", report.messages);
        }
    }

    /// One feature's curves past the limit are an error that names the row, and so are the curves of
    /// all rows loaded for editing past what a whole read may hold.
    #[test]
    fn curves_too_large_to_hold_are_an_error() {
        use crate::source::{Request, read_budget};
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        for _ in 0..20 {
            conn.execute("INSERT INTO roads (geom) VALUES (?1)", [arc(false)]).unwrap();
        }
        let table = EditTable::open(&path, "roads").unwrap();
        let read = |bytes| read_budget::with_bytes_for_test(bytes, || table.read_editable(MAX_EDITABLE).map(|read| read.features.len()));
        assert_eq!(read(40_000).unwrap(), 21);
        let error = read(20_000).unwrap_err().to_string();
        assert!(error.contains("the whole-read budget is 20000 bytes") && error.contains("Its curves take more"), "{error}");
        // Whole circles of 32 bytes each, whose segments take 2,048: 513 MiB in all.
        let blob = circles(100.0, 513 << 9);
        conn.execute("UPDATE roads SET geom = ?1 WHERE fid = 7", [&blob]).unwrap();
        let reads = both_readers(&path).map(|source| source.read(&Request { extent: None, limit: 100, own: None }).map(|_| ()));
        for read in reads.into_iter().chain([table.read_editable(MAX_EDITABLE).map(|_| ())]) {
            let error = read.unwrap_err().to_string();
            assert!(error.starts_with("row 7: a feature with curves takes more than"), "{error}");
        }
        // The table's bounds hold it all the same, when neither they nor its blob say where it is.
        let bare = [b"GP\0\x01", &blob[4..8], &blob[40..]].concat();
        conn.execute("UPDATE roads SET geom = ?1 WHERE fid = 7", [bare]).unwrap();
        conn.execute("UPDATE gpkg_contents SET (min_x, min_y, max_x, max_y) = (NULL, NULL, NULL, NULL)", []).unwrap();
        let holds = |e: Extent| (e.min_x, e.max_y) == (0.0, 5.0) && (e.min_y + 0.5).abs() < 1e-9 && (e.max_x - 101.0).abs() < 1e-9;
        let bytes = crate::source::Shared(Arc::new(std::fs::read(&path).unwrap()));
        let upload = crate::source::gpkg_mem::GpkgMemSource::open_shared(bytes, None).unwrap();
        assert!(holds(crate::source::FeatureSource::info(&upload).extent), "{:?}", crate::source::FeatureSource::info(&upload).extent);
        let first = table.read_editable(1).unwrap();
        let mut moved = first.features[0].clone();
        moved.geometry = Some(line(4.0));
        let edits = Edits { updates: vec![(moved, first.versions[0].1)], ..Default::default() };
        table.save(&edits, &table.info().fields, [1].into_iter(), &first.revision, table.coord_crs()).unwrap().unwrap();
        assert!(holds(contents_bounds(&conn)), "{:?}", contents_bounds(&conn));
    }

    /// Cancel stops a read within one feature's curve, while its segments are counted and while they are
    /// written, and in a whole read while its memory is estimated too.
    #[test]
    fn cancel_stops_a_read_within_a_curve() {
        use crate::progress::{install, tests::Counted};
        use crate::source::Request;
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        // Each read, with how often it looked at Cancel.
        let reads = |stop: Option<u64>| {
            let ([desktop, browser], table) = (both_readers(&path), EditTable::open(&path, "roads").unwrap());
            let request = Request { extent: None, limit: 10, own: None };
            let counted = |read: &dyn Fn() -> Result<()>| {
                let probe = Arc::new(Counted { after_checks: stop, ..Default::default() });
                let _run = install(Some(probe.clone()));
                (read(), probe.checks.load(Ordering::Relaxed))
            };
            [
                counted(&|| desktop.read(&request).map(|_| ())),
                counted(&|| browser.read(&request).map(|_| ())),
                counted(&|| table.read_editable(MAX_EDITABLE).map(|_| ())),
                counted(&|| desktop.visit_whole_rows(&|_| Ok(()), &mut |_, _| Ok(())).unwrap().map(|_| ())),
            ]
        };
        let short = reads(None);
        conn.execute("UPDATE roads SET geom = ?1", [circles(0.0, 3_000)]).unwrap();
        for (i, ((_, before), (whole, checks))) in short.into_iter().zip(reads(None)).enumerate() {
            whole.unwrap();
            assert!(checks >= before + if i == 3 { 3 } else { 2 }, "read {i}: {checks} looks, {before} for a line");
            for stop in 0..checks {
                assert!(matches!(reads(Some(stop))[i].0, Err(DataError::Cancelled)), "read {i}, look {stop}");
            }
        }
    }

    #[test]
    fn gpkg_zm_refuses_to_lose_it_but_allows_attributes() {
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        // Optional Z with an actual ISO XYZ line.
        conn.execute("UPDATE gpkg_geometry_columns SET z = 2", []).unwrap();
        let mut body = vec![1];
        body.extend_from_slice(&1002u32.to_le_bytes());
        body.extend_from_slice(&2u32.to_le_bytes());
        for v in [1.0_f64, 2.0, 9.0, 2.0, 3.0, 10.0] {
            body.extend_from_slice(&v.to_le_bytes());
        }
        let original = header_blob(&body, &line(1.0).extent(), 4326);
        conn.execute("UPDATE roads SET geom = ?1 WHERE fid = 1", [&original]).unwrap();
        let table = EditTable::open(&path, "roads").unwrap();
        assert!(!table.info().zm_dropped);
        // Without a geometry, or with one redrawn in x and y.
        for g in [None, Some(line(6.0))] {
            assert!(
                table
                    .save(&update(&table, g), &table.info().fields, std::iter::empty(), REVISION, table.coord_crs())
                    .unwrap_err()
                    .to_string()
                    .contains("Z or M")
            );
            assert_eq!(blob_at(&path, 1), original);
        }
        // As a project saved by a RustGIS that read no heights holds the row: they are kept.
        let mut edits = update(&table, None);
        let (id, _, mut attrs) = edits.updates[0].0.clone().into_parts();
        attrs[0] = Value::Text("attributes only".into());
        edits.updates[0].0 = Feature::new(id, Some(line(1.0)), attrs);
        let saved = table.save(&edits, &table.info().fields, std::iter::empty(), REVISION, table.coord_crs()).unwrap().unwrap();
        assert_eq!(saved.changes.updated, 1);
        assert_eq!(blob_at(&path, 1), original);
        conn.execute("UPDATE gpkg_geometry_columns SET z = 1", []).unwrap();
        let table = EditTable::open(&path, "roads").unwrap();
        let edits = Edits { inserts: vec![Feature::new(100, Some(line(4.0)), vec![])], ..Default::default() };
        assert!(
            table
                .save(&edits, &table.info().fields, std::iter::empty(), &saved.revision, table.coord_crs())
                .unwrap_err()
                .to_string()
                .contains("needs Z or M")
        );
        let edits = Edits { inserts: vec![Feature::new(100, None, vec![])], ..Default::default() };
        assert_eq!(
            table
                .save(&edits, &table.info().fields, std::iter::empty(), &saved.revision, table.coord_crs())
                .unwrap()
                .unwrap()
                .changes
                .inserted,
            vec![(100, 2)]
        );
    }

    /// The heights and measures of a table declared with them are saved: a height alone changed, a
    /// line moved with its heights, a new feature with its own. A dimension the table is declared
    /// without is left out and counted. In longitude/latitude, a table in another system gets them
    /// as they are.
    #[test]
    fn gpkg_heights_and_measures_are_saved() {
        let raised = |x: f64, z: Option<[f64; 2]>, m: Option<[f64; 2]>| {
            Shape::with_zm(line(x), Zm::new(z.map(Vec::from), m.map(Vec::from)).unwrap()).unwrap()
        };
        for srs in [4326, 3857] {
            let (_dir, path) = fixture();
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "INSERT INTO gpkg_spatial_ref_sys VALUES (3857, 'EPSG', 3857);
                 UPDATE gpkg_geometry_columns SET z = 1;",
            )
            .unwrap();
            conn.execute("UPDATE gpkg_geometry_columns SET srs_id = ?1", [srs]).unwrap();
            let zm = Zm::new(Some(vec![5.0, 6.0]), None).unwrap();
            let native = Geometry::Line(vec![vec![Coord::new(100_000.0, 200_000.0), Coord::new(200_000.0, 300_000.0)]]);
            let stored = if srs == 4326 { line(1.0) } else { native };
            let blob = header_blob(&wkb::encode_single_with(&stored, Some(&zm)).unwrap(), &stored.extent(), srs);
            conn.execute("UPDATE roads SET geom = ?1 WHERE fid = 1", [&blob]).unwrap();
            let table = EditTable::open(&path, "roads").unwrap();
            let held = crate::raster::Crs::LonLat;
            let heights = |f: &Feature| f.zm().and_then(Zm::z).map(<[f64]>::to_vec);
            let mut revision = REVISION.to_string();
            let mut save = |edits: &Edits| {
                let saved = table.save(edits, &table.info().fields, std::iter::empty(), &revision, held).unwrap().unwrap();
                revision.clone_from(&saved.revision);
                saved
            };
            // A name alone, given without heights in the system the edits are held in: the blob stays.
            let read = table.read_editable(MAX_EDITABLE).unwrap();
            assert_eq!(heights(&read.features[0]), Some(vec![5.0, 6.0]));
            let own = table.geometry(ValueRef::Blob(&blob), &table.held(held.into()).unwrap()).ok().unwrap().0.unwrap();
            let (id, _, mut attrs) = read.features[0].clone().into_parts();
            attrs[0] = Value::Text("named".into());
            let edit = Feature::with_shape(id, Some(own.clone()), attrs.clone());
            let saved = save(&Edits { updates: vec![(edit, read.versions[0].1)], ..Default::default() });
            assert_eq!((saved.changes.updated, saved.zm_left_out.len()), (1, 0));
            assert_eq!(blob_at(&path, 1), blob, "{srs}");
            // One height corrected to 0, the places as they were.
            let corrected = Shape::with_zm(own.geometry().clone(), Zm::new(Some(vec![0.0, 6.0]), None).unwrap()).unwrap();
            let edit = Feature::with_shape(id, Some(corrected), attrs.clone());
            let saved = save(&Edits { updates: vec![(edit, saved.changes.versions[0].1)], ..Default::default() });
            assert_eq!(heights(&saved.features[0]), Some(vec![0.0, 6.0]));
            // Moved with its heights, given measures the table has no place for, and a new line.
            let moved = Feature::with_shape(id, Some(raised(1.5, Some([7.0, f64::NAN]), Some([1.0, 2.0]))), attrs);
            let new = Feature::with_shape(9, Some(raised(1.6, Some([1.0, 2.0]), None)), vec![]);
            let saved = save(&Edits { updates: vec![(moved, saved.changes.versions[0].1)], inserts: vec![new], ..Default::default() });
            assert_eq!(saved.zm_left_out.into_iter().collect::<Vec<_>>(), [(id, (false, true))]);
            let read = table.read_editable(MAX_EDITABLE).unwrap();
            let zm: Vec<_> = read.features.iter().map(|f| f.zm().cloned()).collect();
            let wanted = [vec![7.0, f64::NAN], vec![1.0, 2.0]].map(|z| Some(Zm::new(Some(z), None).unwrap()));
            assert_eq!(zm, wanted, "{srs}");
            // No height left at all: refused where the table needs them; where it takes them, saved
            // as the layer has it, NaN at each vertex, which reads back as none.
            let emptied = Feature::with_shape(id, Some(raised(1.7, Some([f64::NAN; 2]), None)), vec![Value::Null; 2]);
            let emptied = Edits { updates: vec![(emptied, read.versions[0].1)], ..Default::default() };
            let refused = table.save(&emptied, &table.info().fields, std::iter::empty(), &read.revision, held).unwrap_err();
            assert!(refused.to_string().contains("its table needs them"), "{refused}");
            conn.execute("UPDATE gpkg_geometry_columns SET z = 2", []).unwrap();
            let table = EditTable::open(&path, "roads").unwrap();
            let saved = table.save(&emptied, &table.info().fields, std::iter::empty(), &read.revision, held).unwrap().unwrap();
            assert_eq!((heights(&saved.features[0]), saved.zm_left_out.len()), (None, 0));
            let stored = blob_at(&path, 1);
            assert!(wkb::has_zm(split_blob(&stored).unwrap().1));
        }
    }

    #[test]
    fn gpkg_untriggered_rtree_metadata_and_generated_keys() {
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE VIRTUAL TABLE rtree_roads_geom USING rtree(id, minx, maxx, miny, maxy);
            INSERT INTO rtree_roads_geom VALUES (1, 1, 2, 2, 3);",
        )
        .unwrap();
        let table = EditTable::open(&path, "roads").unwrap();
        let saved = table
            .save(&update(&table, Some(line(10.0))), &table.info().fields, std::iter::empty(), REVISION, table.coord_crs())
            .unwrap()
            .unwrap();
        let envelope: (f64, f64, f64, f64) = conn
            .query_row("SELECT minx, maxx, miny, maxy FROM rtree_roads_geom WHERE id = 1", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .unwrap();
        assert_eq!(envelope, (10.0, 11.0, 2.0, 3.0));
        assert_eq!(conn.query_row("SELECT max_x FROM gpkg_contents", [], |r| r.get::<_, f64>(0)).unwrap(), 11.0);
        assert_ne!(conn.query_row("SELECT last_change FROM gpkg_contents", [], |r| r.get::<_, String>(0)).unwrap(), REVISION);
        table.save(&update(&table, None), &table.info().fields, std::iter::empty(), &saved.revision, table.coord_crs()).unwrap().unwrap();
        assert_eq!(conn.query_row("SELECT count(*) FROM rtree_roads_geom", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        let read = table.read_editable(MAX_EDITABLE).unwrap();
        let edits = Edits { deletes: read.versions, inserts: vec![Feature::new(100, Some(line(20.0)), vec![])], ..Default::default() };
        let saved = table.save(&edits, &table.info().fields, std::iter::empty(), &read.revision, table.coord_crs()).unwrap().unwrap();
        assert_eq!(saved.changes.inserted, vec![(100, 2)]);
        assert_eq!(saved.changes.deleted, 1);
        assert_eq!(conn.query_row("SELECT id FROM rtree_roads_geom", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
        assert_eq!(conn.query_row("SELECT name FROM roads", [], |r| r.get::<_, String>(0)).unwrap(), "default");
        assert_eq!(conn.query_row("SELECT v FROM other", [], |r| r.get::<_, String>(0)).unwrap(), "keep");
    }

    /// A stored date-time with digits past the microsecond loads rounded. Saving an edit to another
    /// field of the feature leaves it as stored, says nothing of it, and the saved feature shows
    /// what the load showed.
    #[test]
    fn gpkg_an_untouched_fine_date_time_is_kept_when_another_field_is_saved() {
        let (_dir, path) = fixture();
        let stored = "2026-03-05T14:30:00.123456789Z";
        Connection::open(&path)
            .unwrap()
            .execute_batch(&format!("ALTER TABLE roads ADD COLUMN seen DATETIME; UPDATE roads SET seen = '{stored}';"))
            .unwrap();
        let table = EditTable::open(&path, "roads").unwrap();
        let fields = table.info().fields.clone();
        let (name, seen) = (fields.iter().position(|f| f.name == "name").unwrap(), fields.iter().position(|f| f.name == "seen").unwrap());
        let loaded = table.read_editable(MAX_EDITABLE).unwrap();
        assert_eq!(loaded.features[0].attrs[seen].to_string(), "2026-03-05T14:30:00.123457Z");
        assert_eq!(loaded.rounded_dates.get(seen), Some(&1));
        let mut feature = loaded.features[0].clone();
        feature.attrs[name] = Value::Text("renamed".into());
        let edits = Edits { updates: vec![(feature, loaded.versions[0].1)], ..Default::default() };
        let saved = table.save(&edits, &fields, std::iter::empty(), &loaded.revision, table.coord_crs()).unwrap().unwrap();
        let conn = Connection::open(&path).unwrap();
        assert_eq!(conn.query_row("SELECT seen FROM roads", [], |r| r.get::<_, String>(0)).unwrap(), stored);
        assert_eq!(conn.query_row("SELECT name FROM roads", [], |r| r.get::<_, String>(0)).unwrap(), "renamed");
        assert!(saved.fine_dates.iter().all(|&n| n == 0), "nothing was rounded to the millisecond: {:?}", saved.fine_dates);
        assert_eq!(saved.features[0].attrs[seen], loaded.features[0].attrs[seen]);
        // Said once, when it loaded: reading it back isn't counted again.
        assert!(saved.rounded_dates.iter().all(|&n| n == 0), "{:?}", saved.rounded_dates);
    }

    /// A trigger can ignore one update without affecting another. Only the row SQLite applied
    /// contributes to the write count and losses describing values the save would leave out.
    #[test]
    fn gpkg_ignored_update_does_not_count_write_only_losses() {
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "ALTER TABLE roads ADD COLUMN offset_seen DATETIME;
             ALTER TABLE roads ADD COLUMN fine_seen DATETIME;
             ALTER TABLE roads ADD COLUMN local_seen DATETIME;
             UPDATE roads SET offset_seen = '2026-01-01T00:00:00Z',
               fine_seen = '2026-01-01T00:00:00Z', local_seen = '2026-01-01T00:00:00Z';
             INSERT INTO roads (fid, geom, name, lanes, photo, offset_seen, fine_seen, local_seen)
               SELECT 2, geom, 'other', lanes, photo, offset_seen, fine_seen, local_seen FROM roads WHERE fid = 1;
             CREATE TRIGGER ignore_first_update BEFORE UPDATE ON roads WHEN OLD.fid = 1
               BEGIN SELECT RAISE(IGNORE); END;",
        )
        .unwrap();
        let table = EditTable::open(&path, "roads").unwrap();
        let mut fields = table.info().fields.clone();
        let (name, offset_seen, fine_seen, local_seen) = (
            fields.iter().position(|f| f.name == "name").unwrap(),
            fields.iter().position(|f| f.name == "offset_seen").unwrap(),
            fields.iter().position(|f| f.name == "fine_seen").unwrap(),
            fields.iter().position(|f| f.name == "local_seen").unwrap(),
        );
        fields[local_seen].zone = crate::Zone::find("America/Chicago");
        let loaded = table.read_editable(MAX_EDITABLE).unwrap();
        let replacements = [
            Value::DateTime(crate::DateTime::parse("2026-03-05T14:30:00.123-05:00").unwrap()),
            Value::DateTime(crate::DateTime::parse("2026-03-05T14:30:00.123456Z").unwrap()),
            Value::DateTime(crate::DateTime::parse("2026-03-05T14:30:00.123").unwrap()),
        ];
        let updates = loaded
            .features
            .iter()
            .zip(&loaded.versions)
            .map(|(loaded_feature, (_, version))| {
                let mut feature = loaded_feature.clone();
                feature.attrs[name] = Value::Text("changed".into());
                feature.attrs[offset_seen] = replacements[0].clone();
                feature.attrs[fine_seen] = replacements[1].clone();
                feature.attrs[local_seen] = replacements[2].clone();
                (feature, *version)
            })
            .collect();
        let edits = Edits { updates, ..Default::default() };
        let saved = table.save(&edits, &fields, std::iter::empty(), &loaded.revision, table.coord_crs()).unwrap().unwrap();

        assert_eq!((saved.changes.updated, saved.changes.unchanged), (1, 0));
        assert_eq!(saved.features.iter().map(|f| f.id).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(saved.features[0].attrs[name], loaded.features[0].attrs[name]);
        assert_eq!(saved.features[1].attrs[name], Value::Text("changed".into()));
        assert_eq!(saved.features[0].attrs[offset_seen], loaded.features[0].attrs[offset_seen]);
        assert_eq!(saved.features[1].attrs[offset_seen], Value::DateTime(crate::DateTime::parse("2026-03-05T19:30:00.123Z").unwrap()));
        assert_eq!(saved.features[0].attrs[fine_seen], loaded.features[0].attrs[fine_seen]);
        assert_eq!(saved.features[1].attrs[fine_seen], Value::DateTime(crate::DateTime::parse("2026-03-05T14:30:00.123Z").unwrap()));
        assert_eq!(saved.features[0].attrs[local_seen], loaded.features[0].attrs[local_seen]);
        assert_eq!(saved.features[1].attrs[local_seen], replacements[2]);
        assert_eq!(saved.utc_dates.get(offset_seen), Some(&1), "{:?}", saved.utc_dates);
        assert_eq!(saved.fine_dates.get(fine_seen), Some(&1), "{:?}", saved.fine_dates);
        assert_eq!(saved.zone_left_out.get(local_seen), Some(&1), "{:?}", saved.zone_left_out);
        let ignored: Vec<_> = saved.notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::ChangedDatabase)).collect();
        assert_eq!(ignored.len(), 1, "{:?}", saved.notes);
        assert!(ignored[0].contains("1 GeoPackage update") && ignored[0].contains("trigger"), "{:?}", ignored[0]);
    }

    /// A trigger that rewrites the edited row's own date-time with digits past the microsecond, to
    /// one that rounds to what the row held: the value changed in the save, so its rounding is said.
    #[test]
    fn gpkg_a_trigger_rounding_the_edited_row_to_its_own_value_is_counted() {
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "ALTER TABLE roads ADD COLUMN seen DATETIME; UPDATE roads SET seen = '2026-03-05T14:30:00.123457Z';
             CREATE TRIGGER stamp AFTER UPDATE OF name ON roads
             BEGIN UPDATE roads SET seen = '2026-03-05T14:30:00.123456789Z' WHERE fid = NEW.fid; END;",
        )
        .unwrap();
        let table = EditTable::open(&path, "roads").unwrap();
        let fields = table.info().fields.clone();
        let (name, seen) = (fields.iter().position(|f| f.name == "name").unwrap(), fields.iter().position(|f| f.name == "seen").unwrap());
        let loaded = table.read_editable(MAX_EDITABLE).unwrap();
        assert!(loaded.rounded_dates.iter().all(|&n| n == 0), "nothing to round at load");
        let mut feature = loaded.features[0].clone();
        feature.attrs[name] = Value::Text("renamed".into());
        let edits = Edits { updates: vec![(feature, loaded.versions[0].1)], ..Default::default() };
        let saved = table.save(&edits, &fields, [1].into_iter(), &loaded.revision, table.coord_crs()).unwrap().unwrap();
        assert_eq!(saved.features[0].attrs[seen], loaded.features[0].attrs[seen], "it reads back as it was shown");
        assert_eq!(saved.rounded_dates.get(seen), Some(&1), "{:?}", saved.rounded_dates);
    }

    /// A trigger that writes a date-time with digits past the microsecond into another loaded row:
    /// the row reads back rounded, and the save counts it.
    #[test]
    fn gpkg_a_fine_date_time_a_trigger_writes_is_counted_when_read_back() {
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        let g = line(3.0);
        conn.execute_batch("ALTER TABLE roads ADD COLUMN seen DATETIME; UPDATE roads SET seen = '2026-01-01T00:00:00Z';").unwrap();
        conn.execute(
            "INSERT INTO roads VALUES (2, ?1, 'other', 2, NULL, '2026-01-01T00:00:00Z')",
            [header_blob(&wkb::encode_single(&g).unwrap(), &g.extent(), 4326)],
        )
        .unwrap();
        conn.execute_batch(
            "CREATE TRIGGER stamp AFTER UPDATE OF name ON roads WHEN NEW.fid = 1
             BEGIN UPDATE roads SET seen = '2026-03-05T14:30:00.123456789Z' WHERE fid = 2; END;",
        )
        .unwrap();
        let table = EditTable::open(&path, "roads").unwrap();
        let fields = table.info().fields.clone();
        let (name, seen) = (fields.iter().position(|f| f.name == "name").unwrap(), fields.iter().position(|f| f.name == "seen").unwrap());
        let loaded = table.read_editable(MAX_EDITABLE).unwrap();
        let k = loaded.features.iter().position(|f| f.id == 1).unwrap();
        let mut feature = loaded.features[k].clone();
        feature.attrs[name] = Value::Text("renamed".into());
        let edits = Edits { updates: vec![(feature, loaded.versions[k].1)], ..Default::default() };
        let saved = table.save(&edits, &fields, [1, 2].into_iter(), &loaded.revision, table.coord_crs()).unwrap().unwrap();
        let other = saved.features.iter().find(|f| f.id == 2).expect("the trigger's row is read back");
        assert_eq!(other.attrs[seen].to_string(), "2026-03-05T14:30:00.123457Z");
        assert_eq!(saved.rounded_dates.get(seen), Some(&1), "{:?}", saved.rounded_dates);
        assert_eq!(saved.rounded_dates.iter().sum::<usize>(), 1);
        assert!(saved.unread_dates.iter().all(|&n| n == 0), "{:?}", saved.unread_dates);
        // A trigger that writes text that isn't a date: it reads back null, and that is said too.
        conn.execute_batch(
            "DROP TRIGGER stamp; CREATE TRIGGER stamp AFTER UPDATE OF name ON roads WHEN NEW.fid = 1
             BEGIN UPDATE roads SET seen = '2026-02-30' WHERE fid = 2; END;",
        )
        .unwrap();
        let loaded = table.read_editable(MAX_EDITABLE).unwrap();
        let k = loaded.features.iter().position(|f| f.id == 1).unwrap();
        let mut feature = loaded.features[k].clone();
        feature.attrs[name] = Value::Text("renamed again".into());
        let edits = Edits { updates: vec![(feature, loaded.versions[k].1)], ..Default::default() };
        let saved = table.save(&edits, &fields, [1, 2].into_iter(), &loaded.revision, table.coord_crs()).unwrap().unwrap();
        assert!(saved.features.iter().find(|f| f.id == 2).unwrap().attrs[seen].is_null());
        assert_eq!(saved.unread_dates.get(seen), Some(&1), "{:?}", saved.unread_dates);
    }

    #[test]
    fn gpkg_innocuous_functions_work_from_untrusted_triggers() {
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE VIRTUAL TABLE rtree_roads_geom USING rtree(id, minx, maxx, miny, maxy);
             INSERT INTO rtree_roads_geom VALUES (1, 1, 2, 2, 3);
             CREATE TRIGGER spatial_update AFTER UPDATE OF geom ON roads
             BEGIN DELETE FROM rtree_roads_geom WHERE id = OLD.fid;
               INSERT INTO rtree_roads_geom SELECT NEW.fid, ST_MinX(NEW.geom), ST_MaxX(NEW.geom), ST_MinY(NEW.geom), ST_MaxY(NEW.geom)
               WHERE NEW.geom IS NOT NULL AND NOT ST_IsEmpty(NEW.geom);
             END;",
        )
        .unwrap();
        let table = EditTable::open(&path, "roads").unwrap();
        let saved = table
            .save(&update(&table, Some(line(8.0))), &table.info().fields, std::iter::empty(), REVISION, table.coord_crs())
            .unwrap()
            .unwrap();
        assert_eq!(conn.query_row("SELECT maxx FROM rtree_roads_geom", [], |r| r.get::<_, f64>(0)).unwrap(), 9.0);
        table.save(&update(&table, None), &table.info().fields, std::iter::empty(), &saved.revision, table.coord_crs()).unwrap().unwrap();
        assert_eq!(conn.query_row("SELECT count(*) FROM rtree_roads_geom", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        register_functions(&conn).unwrap();
        for sql in ["SELECT ST_IsEmpty(NULL)", "SELECT ST_MinX('text')", "SELECT ST_MaxY(x'00')"] {
            assert_eq!(conn.query_row(sql, [], |r| r.get::<_, Option<f64>>(0)).unwrap(), None);
        }
        let raw = wkb::encode_single(&line(5.0)).unwrap();
        assert_eq!(conn.query_row("SELECT ST_MaxX(?1)", [raw], |r| r.get::<_, f64>(0)).unwrap(), 6.0);
    }

    #[test]
    fn gpkg_native_reprojection_writes_native_envelopes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mercator.gpkg");
        let crs = Crs::from_epsg(3857).unwrap();
        let mut ds = crate::Dataset::new("roads", crate::GeometryType::Polyline, vec![]);
        ds.push(Some(line(1_000_000.0)), vec![]);
        super::super::write_in(&ds, &path, crs).unwrap();
        let table = EditTable::open(&path, "roads").unwrap();
        assert_eq!(table.crs(), Some(crs));
        assert_eq!(table.coord_crs(), crs);
        // Read as the table holds it, and written back so: moved a metre, exactly.
        let mut edits = update(&table, None);
        let original = table.read_editable(MAX_EDITABLE).unwrap().features[0].geometry.clone().unwrap();
        assert_eq!(original, line(1_000_000.0));
        let expected = original.map_coords(&|c| Coord::new(c.x + 1.0, c.y + 1.0));
        edits.updates[0].0.geometry = Some(expected.clone());
        let revision = table.read_editable(MAX_EDITABLE).unwrap().revision;
        let saved = table.save(&edits, &[], std::iter::empty(), &revision, table.coord_crs()).unwrap().unwrap();
        assert_eq!(saved.features[0].geometry, Some(expected.clone()));
        let stored = blob_at(&path, 1);
        let (envelope, body) = split_blob(&stored).unwrap();
        assert_eq!(envelope, Some(expected.extent()));
        assert_eq!(wkb::decode(body), Some(expected.clone()));
        // A layer held in longitude/latitude (saved by an older release) is converted, and
        // given back so; one held in another system is refused.
        let lonlat = table.src.reproject.to_lonlat_geometry(expected.clone()).unwrap();
        let back = lonlat.map_coords(&|c| Coord::new(c.x + 0.001, c.y));
        let mut edits = update(&table, None);
        edits.updates[0].0.geometry = Some(back.clone());
        let revision = table.read_editable(MAX_EDITABLE).unwrap().revision;
        let saved = table.save(&edits, &[], std::iter::empty(), &revision, Crs::LonLat).unwrap().unwrap();
        let given = saved.features[0].geometry.clone().unwrap();
        let mut close = true;
        given.for_each_coord(|c| close &= c.x.abs() <= 180.0);
        assert!(close, "{given:?}");
        assert_eq!(wkb::decode(split_blob(&blob_at(&path, 1)).unwrap().1), table.src.reproject.to_native(&back));
        // Held in another system: written straight from it, and given back in it.
        let utm = Crs::from_epsg(32632).unwrap();
        let mut edits = update(&table, None);
        let there = Crs::LonLat.to(utm).unwrap().geometry(&back);
        edits.updates[0].0.geometry = Some(there.clone());
        let revision = table.read_editable(MAX_EDITABLE).unwrap().revision;
        let saved = table.save(&edits, &[], std::iter::empty(), &revision, utm).unwrap().unwrap();
        let stored = blob_at(&path, 1);
        let want = utm.to(crs).unwrap().whole_geometry(&there).unwrap();
        assert_eq!(wkb::decode(split_blob(&stored).unwrap().1), Some(want.clone()));
        assert_eq!(saved.features[0].geometry, crs.to(utm).unwrap().whole_geometry(&want));
        // A row held there whose geometry wasn't edited leaves the stored one as it is, bit for bit.
        let mut edits = update(&table, None);
        edits.updates[0].0.geometry = saved.features[0].geometry.clone();
        let revision = table.read_editable(MAX_EDITABLE).unwrap().revision;
        let again = table.save(&edits, &[], std::iter::empty(), &revision, utm).unwrap().unwrap();
        assert_eq!(blob_at(&path, 1), stored, "unchanged");
        assert_eq!(again.changes.unchanged, 1);
        // In the table's own system, a coordinate that isn't a number is refused, as conversion
        // refuses it.
        let mut edits = update(&table, None);
        edits.updates[0].0.geometry = Some(line(f64::NAN));
        let revision = table.read_editable(MAX_EDITABLE).unwrap().revision;
        let e = table.save(&edits, &[], std::iter::empty(), &revision, crs).unwrap_err().to_string();
        assert!(e.contains("row 1") && e.contains("isn't a number"), "{e}");
        assert_eq!(blob_at(&path, 1), stored, "nothing written");
        // In another system too, before converting: an infinite coordinate could convert to a pole.
        let mut edits = update(&table, None);
        edits.updates[0].0.geometry = Some(Geometry::Point(Coord::new(0.0, f64::INFINITY)));
        let e = table.save(&edits, &[], std::iter::empty(), &revision, utm).unwrap_err().to_string();
        assert!(e.contains("row 1") && e.contains("isn't a number"), "{e}");
        assert_eq!(blob_at(&path, 1), stored, "nothing written");
        let edits = update(&table, None);
        let revision = table.read_editable(MAX_EDITABLE).unwrap().revision;
        let mut edits = edits;
        edits.updates[0].0.geometry = Some(back.clone());
        table.save(&edits, &[], std::iter::empty(), &revision, Crs::LonLat).unwrap().unwrap();
        let conn = Connection::open(&path).unwrap();
        let minx: f64 = conn.query_row("SELECT minx FROM rtree_roads_geom WHERE id = 1", [], |r| r.get(0)).unwrap();
        let written = table.src.reproject.to_native(&back).unwrap();
        assert!((minx - written.extent().min_x).abs() < 1.0);
        let reloaded = table.read_editable(MAX_EDITABLE).unwrap().features[0].geometry.clone().unwrap();
        assert_eq!(reloaded, written);
    }

    /// A table an older release held in longitude/latitude that now reads as a local engineering
    /// drawing (the undefined Cartesian system, srs_id -1, #1971) refuses edits held so, which
    /// would be written as Web Mercator metres: nothing is written. Held in its own system, they
    /// are saved.
    #[test]
    fn gpkg_edits_held_in_lonlat_of_an_engineering_table_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drawing.gpkg");
        let mut ds = crate::Dataset::new("roads", crate::GeometryType::Polyline, vec![]);
        ds.push(Some(line(10.0)), vec![]);
        super::super::write_in(&ds, &path, Crs::LonLat).unwrap();
        Connection::open(&path)
            .unwrap()
            .execute_batch("UPDATE gpkg_contents SET srs_id = -1; UPDATE gpkg_geometry_columns SET srs_id = -1;")
            .unwrap();
        let table = EditTable::open(&path, "roads").unwrap();
        assert_eq!(table.coord_crs(), Crs::Engineering);
        let stored = blob_at(&path, 1);
        let mut edits = update(&table, None);
        edits.updates[0].0.geometry = Some(line(11.0));
        let revision = table.read_editable(MAX_EDITABLE).unwrap().revision;
        let e = table.save(&edits, &[], std::iter::empty(), &revision, Crs::LonLat).unwrap_err().to_string();
        assert!(e.contains("local engineering system") && e.contains("Add Data"), "{e}");
        assert_eq!(blob_at(&path, 1), stored, "nothing written");
        let saved = table.save(&edits, &[], std::iter::empty(), &revision, Crs::Engineering).unwrap().unwrap();
        assert_eq!(saved.features[0].geometry, Some(line(11.0)));
    }

    #[test]
    fn gpkg_fields_match_by_name_and_unstored_edits_are_unchanged() {
        let (_dir, path) = fixture();
        let table = EditTable::open(&path, "roads").unwrap();
        let read = table.read_editable(MAX_EDITABLE).unwrap();
        let fields = vec![
            Field::new("missing", crate::FieldType::Text),
            Field::new("NAME", crate::FieldType::Text),
            Field::new("fid", crate::FieldType::Integer),
        ];
        let mut f = read.features[0].clone();
        f.attrs = vec![Value::Text("not saved".into()), Value::Text("old".into()), Value::Int(999)];
        let mut edits = Edits { updates: vec![(f, read.versions[0].1)], ..Default::default() };
        let saved = table.save(&edits, &fields, std::iter::empty(), &read.revision, table.coord_crs()).unwrap().unwrap();
        assert_eq!((saved.changes.unchanged, saved.changes.updated), (1, 0));
        assert_eq!(saved.changes.skipped_fields, vec!["missing", "fid"]);
        let mut expected = edits.updates[0].0.clone();
        expected.attrs[2] = Value::Int(1);
        assert_eq!(saved.features, vec![expected]);
        edits.updates[0].0.attrs[1] = Value::Text("new".into());
        assert_eq!(
            table.save(&edits, &fields, std::iter::empty(), &saved.revision, table.coord_crs()).unwrap().unwrap().changes.updated,
            1
        );
        let conn = Connection::open(&path).unwrap();
        let stored: (i64, String, i64, Vec<u8>) =
            conn.query_row("SELECT fid, name, lanes, photo FROM roads", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap();
        assert_eq!(stored, (1, "new".into(), 2, vec![0, 255]));
        conn.execute("ALTER TABLE roads RENAME COLUMN geom TO shape", []).unwrap();
        assert!(
            table
                .save(&Edits::default(), &fields, std::iter::empty(), REVISION, table.coord_crs())
                .unwrap_err()
                .to_string()
                .contains("changed shape")
        );
    }

    #[test]
    fn gpkg_saved_snapshots_include_defaults_triggers_and_supplied_field_order() {
        let (_dir, path) = fixture();
        let table = EditTable::open(&path, "roads").unwrap();
        let conn = Connection::open(&path).unwrap();
        // This column appears after open: snapshots must use the transaction's column list.
        conn.execute_batch(
            "ALTER TABLE roads ADD COLUMN added TEXT DEFAULT 'added-default';
             CREATE TRIGGER stored_insert AFTER INSERT ON roads BEGIN
               UPDATE roads SET name = upper(NEW.name), lanes = NEW.lanes + 5,
                 geom = (SELECT geom FROM roads WHERE fid = 1) WHERE fid = NEW.fid;
             END;
             CREATE TRIGGER stored_update AFTER UPDATE OF name ON roads
             WHEN NEW.name != upper(NEW.name) BEGIN
               UPDATE roads SET name = upper(NEW.name), lanes = NEW.lanes + 1, geom = NULL WHERE fid = NEW.fid;
             END;",
        )
        .unwrap();
        let fields = vec![
            Field::new("lanes", crate::FieldType::Integer),
            Field::new("local", crate::FieldType::Text),
            Field::new("NAME", crate::FieldType::Text),
            Field::new("added", crate::FieldType::Text),
            Field::new("fid", crate::FieldType::Integer),
        ];
        let version = EditTable::open(&path, "roads").unwrap().read_editable(MAX_EDITABLE).unwrap().versions[0].1;
        let unchanged = Feature::new(
            1,
            Some(line(1.0)),
            vec![
                Value::Int(2),
                Value::Text("kept".into()),
                Value::Text("old".into()),
                Value::Text("added-default".into()),
                Value::Int(999),
            ],
        );
        let inserted =
            Feature::new(100, None, vec![Value::Null, Value::Text("insert-only".into()), Value::Null, Value::Null, Value::Int(999)]);
        let edits = Edits { updates: vec![(unchanged, version)], inserts: vec![inserted], ..Default::default() };
        let saved = table.save(&edits, &fields, [1].into_iter(), REVISION, table.coord_crs()).unwrap().unwrap();
        assert_eq!((saved.changes.unchanged, saved.changes.updated), (1, 0));
        assert_eq!(saved.changes.inserted, vec![(100, 2)]);
        assert_eq!(saved.features.len(), 2);
        assert_eq!(saved.unstored_fields, vec![1]);
        assert_eq!(saved.features[0].attrs[1], Value::Text("kept".into()));
        assert_eq!(saved.features[0].attrs[4], Value::Int(1));
        assert_eq!(
            saved.features[1],
            Feature::new(
                2,
                Some(line(1.0)),
                vec![
                    Value::Int(7),
                    Value::Text("insert-only".into()),
                    Value::Text("DEFAULT".into()),
                    Value::Text("added-default".into()),
                    Value::Int(2),
                ]
            )
        );
        let reopened = EditTable::open(&path, "roads").unwrap();
        assert_eq!(saved.changes.versions, reopened.read_editable(MAX_EDITABLE).unwrap().versions);

        let mut changed = saved.features[1].clone();
        changed.attrs[2] = Value::Text("edited".into());
        changed.geometry = Some(line(8.0));
        let edits = Edits { updates: vec![(changed, saved.changes.versions[1].1)], ..Default::default() };
        let saved = table.save(&edits, &fields, [1, 2].into_iter(), &saved.revision, table.coord_crs()).unwrap().unwrap();
        assert_eq!(saved.changes.updated, 1);
        assert_eq!(saved.features[0].geometry, None);
        assert_eq!(saved.features[0].attrs[0], Value::Int(8));
        assert_eq!(saved.features[0].attrs[1], Value::Text("insert-only".into()));
        assert_eq!(saved.features[0].attrs[2], Value::Text("EDITED".into()));
        let read = reopened.read_editable(MAX_EDITABLE).unwrap();
        assert_eq!(saved.changes.versions, vec![read.versions[1]]);
        // Reusing the returned snapshot and version must not reset trigger-produced values.
        let edits = Edits { updates: vec![(saved.features[0].clone(), saved.changes.versions[0].1)], ..Default::default() };
        let saved_again = table.save(&edits, &fields, [1, 2].into_iter(), &saved.revision, table.coord_crs()).unwrap().unwrap();
        assert_eq!((saved_again.changes.unchanged, saved_again.changes.updated), (1, 0));
        assert_eq!(saved_again.features, saved.features);
    }

    #[test]
    fn gpkg_unreadable_or_removed_stored_rows_roll_back() {
        for operation in ["INSERT", "UPDATE"] {
            for (action, message) in [
                ("UPDATE roads SET geom = x'00' WHERE fid = NEW.fid", "stored geometry can't be read"),
                ("DELETE FROM roads WHERE fid = NEW.fid", "removed while saving"),
            ] {
                let (_dir, path) = fixture();
                let conn = Connection::open(&path).unwrap();
                conn.execute_batch(&format!(
                    "CREATE TRIGGER break_stored AFTER {operation} ON roads WHEN NEW.name = 'broken'
                     BEGIN {action}; END;"
                ))
                .unwrap();
                let table = EditTable::open(&path, "roads").unwrap();
                let read = table.read_editable(MAX_EDITABLE).unwrap();
                let mut changed = read.features[0].clone();
                changed.attrs[0] = Value::Text(if operation == "UPDATE" { "broken" } else { "partial" }.into());
                let mut edits = Edits { updates: vec![(changed, read.versions[0].1)], ..Default::default() };
                if operation == "INSERT" {
                    edits.inserts.push(Feature::new(100, Some(line(4.0)), vec![Value::Text("broken".into()), Value::Null]));
                }
                let error = table.save(&edits, &table.info().fields, [1].into_iter(), &read.revision, table.coord_crs()).unwrap_err();
                assert!(error.to_string().contains(message), "{operation}: {error}");
                let after = table.read_editable(MAX_EDITABLE).unwrap();
                assert_eq!(after.features, read.features);
                assert_eq!(after.versions, read.versions);
                assert_eq!(after.matched, 1);
                assert_eq!(conn.query_row("SELECT last_change FROM gpkg_contents", [], |r| r.get::<_, String>(0)).unwrap(), read.revision);
            }
        }
    }

    #[test]
    fn gpkg_reserves_loaded_keys_after_external_highest_key_deletion() {
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("INSERT INTO roads (fid) VALUES (-1), (2), (3)").unwrap();
        let table = EditTable::open(&path, "roads").unwrap();
        let read = table.read_editable(MAX_EDITABLE).unwrap();
        conn.execute("DELETE FROM roads WHERE fid = 3", []).unwrap();
        let edits = Edits { inserts: vec![Feature::new(999, None, vec![Value::Text("new".into()), Value::Null])], ..Default::default() };
        let saved = table
            .save(&edits, &table.info().fields, read.versions.iter().map(|(k, _)| *k), &read.revision, table.coord_crs())
            .unwrap()
            .unwrap();
        assert_eq!(saved.changes.inserted, vec![(999, 4)]);
        assert_eq!(saved.features[0].id, 4);
        assert_eq!(conn.query_row("SELECT count(*) FROM roads WHERE fid IN (3, 999)", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        assert_eq!(saved.changes.versions, vec![table.read_editable(MAX_EDITABLE).unwrap().versions[3]]);
    }

    #[test]
    fn gpkg_generated_keys_respect_autoincrement_history() {
        let (_dir, path) = fixture();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "ALTER TABLE roads RENAME TO old_roads;
             CREATE TABLE roads (fid INTEGER PRIMARY KEY AUTOINCREMENT, geom LINESTRING, name TEXT DEFAULT 'default', lanes INTEGER DEFAULT 2, photo BLOB);
             INSERT INTO roads SELECT * FROM old_roads;
             DROP TABLE old_roads;
             INSERT INTO roads (fid) VALUES (100);
             DELETE FROM roads WHERE fid = 100;",
        )
        .unwrap();
        let table = EditTable::open(&path, "roads").unwrap();
        let edits = Edits { inserts: vec![Feature::new(999, None, vec![])], ..Default::default() };
        let saved = table.save(&edits, &table.info().fields, [70].into_iter(), REVISION, table.coord_crs()).unwrap().unwrap();
        assert_eq!(saved.changes.inserted, vec![(999, 101)]);
        assert_eq!(saved.features[0].id, 101);
        assert_eq!(conn.query_row("SELECT seq FROM sqlite_sequence WHERE name = 'roads'", [], |r| r.get::<_, i64>(0)).unwrap(), 101);
    }

    #[test]
    fn gpkg_key_exhaustion_rolls_back_updates_and_earlier_inserts() {
        for high_water_source in ["table", "reserved", "sequence"] {
            let (_dir, path) = fixture();
            let conn = Connection::open(&path).unwrap();
            if high_water_source == "sequence" {
                conn.execute_batch(
                    "ALTER TABLE roads RENAME TO old_roads;
                     CREATE TABLE roads (fid INTEGER PRIMARY KEY AUTOINCREMENT, geom LINESTRING, name TEXT DEFAULT 'default', lanes INTEGER DEFAULT 2, photo BLOB);
                     INSERT INTO roads SELECT * FROM old_roads;
                     DROP TABLE old_roads;",
                )
                .unwrap();
            }
            if high_water_source != "reserved" {
                conn.execute("INSERT INTO roads (fid) VALUES (?1)", [i64::MAX - 1]).unwrap();
                if high_water_source == "sequence" {
                    conn.execute("DELETE FROM roads WHERE fid = ?1", [i64::MAX - 1]).unwrap();
                }
            }
            let table = EditTable::open(&path, "roads").unwrap();
            let before = table.read_editable(MAX_EDITABLE).unwrap();
            let mut changed = before.features[0].clone();
            changed.attrs[0] = Value::Text("partial".into());
            let edits = Edits {
                updates: vec![(changed, before.versions[0].1)],
                inserts: vec![Feature::new(100, None, vec![]), Feature::new(101, None, vec![])],
                ..Default::default()
            };
            let reserved = if high_water_source == "reserved" { (i64::MAX - 1).cast_unsigned() } else { 1 };
            let error = table.save(&edits, &table.info().fields, [reserved].into_iter(), &before.revision, table.coord_crs()).unwrap_err();
            assert!(error.to_string().contains("no positive INTEGER PRIMARY KEY"), "{high_water_source}: {error}");
            let after = table.read_editable(MAX_EDITABLE).unwrap();
            assert_eq!(after.features, before.features, "{high_water_source}");
            assert_eq!(after.versions, before.versions, "{high_water_source}");
            assert_eq!(after.matched, before.matched, "{high_water_source}");
            assert_eq!(conn.query_row("SELECT last_change FROM gpkg_contents", [], |r| r.get::<_, String>(0)).unwrap(), before.revision);
            if high_water_source == "sequence" {
                assert_eq!(
                    conn.query_row("SELECT seq FROM sqlite_sequence WHERE name = 'roads'", [], |r| r.get::<_, i64>(0)).unwrap(),
                    i64::MAX - 1
                );
            }
        }
    }

    #[test]
    fn gpkg_declared_geometry_mismatches_roll_back_updates_and_inserts() {
        for (ty, geometry) in [
            ("POINT", line(4.0)),
            ("LINESTRING", Geometry::Point(Coord::new(4.0, 5.0))),
            ("POLYGON", line(4.0)),
            ("MULTIPOINT", line(4.0)),
            ("MULTILINESTRING", Geometry::Point(Coord::new(4.0, 5.0))),
            ("MULTIPOLYGON", line(4.0)),
            ("GEOMETRYCOLLECTION", Geometry::Point(Coord::new(4.0, 5.0))),
        ] {
            let (_dir, path) = fixture();
            let conn = Connection::open(&path).unwrap();
            conn.execute("UPDATE gpkg_geometry_columns SET geometry_type_name = ?1", [ty]).unwrap();
            let table = EditTable::open(&path, "roads").unwrap();
            let original = blob_at(&path, 1);
            assert!(
                table
                    .save(&update(&table, Some(geometry.clone())), &table.info().fields, std::iter::empty(), REVISION, table.coord_crs())
                    .is_err(),
                "{ty}"
            );
            assert_eq!(blob_at(&path, 1), original, "{ty}");
            let read = table.read_editable(MAX_EDITABLE).unwrap();
            let mut changed = read.features[0].clone();
            changed.attrs[0] = Value::Text("must roll back".into());
            let inserted = Feature::new(99, Some(geometry), vec![Value::Text("new".into()), Value::Null]);
            let edits = Edits { updates: vec![(changed, read.versions[0].1)], inserts: vec![inserted], ..Default::default() };
            assert!(table.save(&edits, &table.info().fields, std::iter::empty(), &read.revision, table.coord_crs()).is_err(), "{ty}");
            let stored: (i64, String) = conn.query_row("SELECT count(*), name FROM roads", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
            assert_eq!(stored, (1, "old".into()), "{ty}");
            assert_eq!(blob_at(&path, 1), original, "{ty}");
        }
    }

    #[test]
    fn gpkg_geometry_writes_keep_the_declared_single_or_multi_type() {
        let point = Coord::new(4.0, 5.0);
        let polygon = Geometry::Polygon(vec![vec![vec![point, Coord::new(5.0, 5.0), Coord::new(5.0, 6.0), point]]]);
        for (ty, geometry, wkb_type) in [
            ("POINT", Geometry::MultiPoint(vec![point]), 1_u32),
            ("LINESTRING", line(4.0), 2),
            ("POLYGON", polygon.clone(), 3),
            ("MULTIPOINT", Geometry::Point(point), 4),
            ("MULTILINESTRING", line(4.0), 5),
            ("MULTIPOLYGON", polygon, 6),
            ("GEOMETRY", Geometry::Point(point), 1),
        ] {
            let (_dir, path) = fixture();
            Connection::open(&path).unwrap().execute("UPDATE gpkg_geometry_columns SET geometry_type_name = ?1", [ty]).unwrap();
            let table = EditTable::open(&path, "roads").unwrap();
            table
                .save(&update(&table, Some(geometry)), &table.info().fields, std::iter::empty(), REVISION, table.coord_crs())
                .unwrap()
                .unwrap();
            let bytes = blob_at(&path, 1);
            let (_, body) = split_blob(&bytes).unwrap();
            assert_eq!(body.get(1..5), Some(wkb_type.to_le_bytes().as_slice()), "{ty}");
        }
    }

    #[test]
    fn gpkg_rejects_non_integer_and_composite_primary_keys() {
        for schema in [
            "CREATE TABLE roads (fid INT PRIMARY KEY, geom BLOB, name TEXT)",
            "CREATE TABLE roads (fid INTEGER, geom BLOB, name TEXT, PRIMARY KEY (fid, name))",
            "CREATE TABLE roads (fid INTEGER, geom BLOB, name TEXT)",
        ] {
            let (_dir, path) = fixture();
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch("DROP TABLE roads").unwrap();
            conn.execute_batch(schema).unwrap();
            let result = EditTable::open(&path, "roads");
            assert!(matches!(result, Err(DataError::Format(e)) if e.contains("no INTEGER PRIMARY KEY")));
        }
    }
}
