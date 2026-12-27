//! The rows a layer's definition query keeps, kept until anything they were found from changes, so
//! the Layers pane, hit tests and each drawing don't compile or run the query over every row each
//! time they ask. Kept without the rows themselves: a byte a row, shared across hits via `Arc`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use rustgis_data::query::Env;
use rustgis_data::raster::{Crs, Reprojection};
use rustgis_data::{Dataset, Field, GeometryType};

/// Bounded entries per layer so callers alternating two drawing contexts (for example the Layers
/// pane's default environment and a scaled map or layout page) do not evict each other for a query
/// that reads `@map_scale` or a series page. Queries that do not read drawing context use one slot.
const MAX_ENTRIES: usize = 2;

/// Everything a query's matches are found from, as it was: compared by value, but for the rows,
/// compared by identity, which any change to a row's value or geometry, or to which rows there
/// are, replaces ([`rustgis_data::Features::allocation_key`]): an edit, a reload, a streamed
/// layer's rows read again.
#[derive(Debug)]
struct Found {
    rows: Weak<rustgis_data::Table>,
    query: String,
    fields: Vec<Field>,
    /// A query reads these too (the units of `$area`, the place of a row).
    crs: Option<Crs>,
    held_in: Crs,
    geometry_type: GeometryType,
    windowed: bool,
    /// The datum grid generation read before evaluation: a grid that arrives changes measured
    /// values (`$area`, `$perimeter`, `$length`) on projected layers.
    grids: u64,
    /// The scale, page and row offset, kept only for a query that reads them
    /// ([`rustgis_data::query::reads_drawing_context`]).
    env: Option<Env>,
    /// One entry a row: whether the query keeps it, shared across callers without copying.
    keeps: Arc<[bool]>,
    /// The conversion to longitude/latitude a query that measures rows (`$length`, `$area`)
    /// measured them through, noted again each time the rows are kept
    /// ([`Reprojection::note_converted`]): which rows it keeps went through any datum shift it
    /// approximated, and the command or export that asks says so as the run did.
    measured: Option<Reprojection>,
}

impl Found {
    /// Whether `other` was found for the same layer data, query text, schema, coordinate system
    /// and datum grids, differing at most in `env`.
    fn same_layer(&self, other: &Found) -> bool {
        self.rows.ptr_eq(&other.rows)
            && self.query == other.query
            && self.fields == other.fields
            && self.crs == other.crs
            && self.held_in == other.held_in
            && self.geometry_type == other.geometry_type
            && self.windowed == other.windowed
            && self.grids == other.grids
    }

    fn of(&self, query: &str, ds: &Dataset, rows: &Weak<rustgis_data::Table>, env: &Env, grids: u64) -> bool {
        self.rows.ptr_eq(rows)
            && self.query == query
            && self.fields == ds.fields
            && self.crs == ds.crs
            && self.held_in == ds.held_in
            && self.geometry_type == ds.geometry_type
            && self.windowed == ds.windowed
            && self.grids == grids
            && self.env.as_ref().is_none_or(|kept| kept == env)
    }
}

#[derive(Debug, Default)]
struct State {
    entries: Mutex<Vec<Found>>,
    populated: AtomicBool,
}

/// Shared by a layer's copies (the Layers pane's of each frame, a drawing's, an Undo step's), which
/// hold the same rows until one of them changes: one mask for all of them, found by whichever asks
/// first.
#[derive(Clone, Debug, Default)]
pub(super) struct Cache(Arc<State>);

impl Cache {
    /// Drops any retained masks when the layer no longer evaluates a definition query, so an old
    /// mask does not outlive the query that needed it.
    pub(super) fn clear(&self) {
        if !self.0.populated.load(Ordering::Acquire) {
            return;
        }
        // The memo is disposable; a poisoned lock leaves the rows as they were.
        let mut entries = self.0.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.clear();
        entries.shrink_to_fit();
        self.0.populated.store(false, Ordering::Release);
    }

    /// The rows `query` keeps of `ds` in `env`, as `find` compiles and evaluates them, run again
    /// only when something they are found from has changed since they were last found. Propagates
    /// an error (such as Cancel) from `find` without clearing or replacing any cached mask.
    pub(super) fn try_keeps<E>(
        &self,
        query: &str,
        ds: &Dataset,
        env: &Env,
        find: impl FnOnce() -> Result<Option<Arc<[bool]>>, E>,
    ) -> Result<Option<Arc<[bool]>>, E> {
        // Read before evaluation so a datum grid arriving mid-run forces a miss on the next call.
        let grids = rustgis_data::raster::crs::grid_generation();
        let rows = ds.features.allocation_key();
        // The memo is disposable; a poisoned lock leaves the rows as they were.
        {
            let mut entries = self.0.entries.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((pos, keeps)) =
                entries.iter().enumerate().find_map(|(i, f)| f.of(query, ds, &rows, env, grids).then(|| (i, Arc::clone(&f.keeps))))
            {
                if let Some(measured) = entries.get(pos).and_then(|f| f.measured.as_ref()) {
                    measured.note_converted();
                }
                if pos > 0 && pos < entries.len() {
                    entries.swap(0, pos);
                }
                return Ok(Some(keeps));
            }
        }
        #[cfg(test)]
        RUNS.with(|r| r.set(r.get() + 1));
        // Compiled and run without the lock, which a copy of the layer drawing on another thread
        // may want.
        let (result, converted) = rustgis_data::raster::crs::converted_during(find);
        let Some(keeps) = result? else {
            self.clear();
            return Ok(None);
        };
        let found = Found {
            rows: rows.clone(),
            query: query.to_owned(),
            fields: ds.fields.clone(),
            crs: ds.crs,
            held_in: ds.held_in,
            geometry_type: ds.geometry_type,
            windowed: ds.windowed,
            grids,
            env: rustgis_data::query::reads_drawing_context(query).then(|| env.clone()),
            keeps: Arc::clone(&keeps),
            // Kept only when evaluation actually converted a coordinate (not for short-circuited
            // branches, empty/null geometries, longitude/latitude, or local drawings).
            measured: if converted { ds.lonlat_conversion().ok().filter(|r| !r.is_identity()) } else { None },
        };
        let mut entries = self.0.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|f| f.same_layer(&found));
        if let Some(pos) = entries.iter().position(|f| f.of(query, ds, &rows, env, grids)) {
            if let Some(slot) = entries.get_mut(pos) {
                *slot = found;
            }
            if pos > 0 && pos < entries.len() {
                entries.swap(0, pos);
            }
        } else {
            if entries.len() >= MAX_ENTRIES {
                entries.pop();
            }
            entries.insert(0, found);
        }
        self.0.populated.store(true, Ordering::Release);
        Ok(Some(keeps))
    }

    #[cfg(test)]
    pub(crate) fn is_populated(&self) -> bool {
        !self.0.entries.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }
}

#[cfg(test)]
thread_local! {
    /// How many times this thread ran a layer's definition query over its rows, for the tests.
    pub(crate) static RUNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::{FieldType, Geometry, Value};
    use rustgis_geom::Coord;

    #[test]
    fn found_misses_when_datum_grid_generation_changes() {
        let mut ds = Dataset::new("p", GeometryType::Polyline, vec![Field::new("n", FieldType::Integer)]);
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0)]])), vec![Value::Int(1)]);
        let env = Env::default();
        let rows = ds.features.allocation_key();
        let found = Found {
            rows: rows.clone(),
            query: "$length > 0".into(),
            fields: ds.fields.clone(),
            crs: ds.crs,
            held_in: ds.held_in,
            geometry_type: ds.geometry_type,
            windowed: ds.windowed,
            grids: 1,
            env: None,
            keeps: Arc::from([true]),
            measured: None,
        };
        assert!(found.of("$length > 0", &ds, &rows, &env, 1));
        assert!(!found.of("$length > 0", &ds, &rows, &env, 2));
    }
}
