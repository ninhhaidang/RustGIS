//! Reading and changing a layer's rows through [`Features`] without depending on how they are
//! stored (#2431). Today the rows are one shared `Vec<Feature>`, and any change copies all of them
//! for Undo. The plan is to keep attribute values in columns split into shared chunks, so that an
//! edit copies one chunk. Code that goes through these accessors keeps working when that happens;
//! code that reads a [`Feature`]'s fields or the row vector directly has to change with it, and
//! `cargo xtask rows` counts it outside this crate.
//!
//! Row positions stay dense: removing a row moves the rows after it up, as today.

use crate::{Feature, Features, Geometry, Value};
use std::sync::Arc;

/// One row of a layer, read where it is stored: its id, geometry and values. A view rather than
/// a `&Feature`, which a layer stored as columns won't have to lend.
#[derive(Clone, Copy, Debug)]
pub struct RowRef<'a> {
    row: &'a Feature,
}

impl Feature {
    /// A standalone row of id `id`, `geometry` and the values `attrs` in field order: a row a
    /// tool builds for its output, before [`Features::push_row`] stores it.
    pub fn new(id: u64, geometry: Option<Geometry>, attrs: Vec<Value>) -> Feature {
        Feature { id, geometry, attrs }
    }

    /// Borrows a standalone feature as a row, for callers reading a source batch.
    pub fn as_row(&self) -> RowRef<'_> {
        RowRef { row: self }
    }

    /// Gives this standalone row exactly `width` values, padding with Null or cutting the last.
    pub fn fit_values(&mut self, width: usize) {
        self.attrs.resize(width, Value::Null);
    }

    /// The row's id, geometry and values, moved out rather than cloned: for code that hands a
    /// batch's geometry or values on (a paste, an import, a streamed draw).
    pub fn into_parts(self) -> (u64, Option<Geometry>, Vec<Value>) {
        (self.id, self.geometry, self.attrs)
    }
}

impl<'a> RowRef<'a> {
    /// The row's id.
    pub fn id(self) -> u64 {
        self.row.id
    }

    /// The row's geometry, if it has one.
    pub fn geometry(self) -> Option<&'a Geometry> {
        self.row.geometry.as_ref()
    }

    /// The value of field `field`, or Null where the row has none.
    pub fn value(self, field: usize) -> &'a Value {
        self.row.attrs.get(field).unwrap_or(&Value::Null)
    }

    /// The row's values in field order.
    pub fn values(self) -> impl ExactSizeIterator<Item = &'a Value> + DoubleEndedIterator + Clone + 'a {
        self.row.attrs.iter()
    }

    /// A copy of the row, for code that keeps or hands on whole rows (a clipboard, a writer, an
    /// output layer).
    pub fn to_feature(self) -> Feature {
        self.row.clone()
    }
}

impl Features {
    /// How many rows there are.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether there are no rows.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The memory the rows hold, their geometry, attribute text and spare capacity included.
    pub fn held_bytes(&self) -> usize {
        crate::source::chunk_memory::features_bytes(&self.rows)
    }

    /// Row `row`, if there is one.
    pub fn row(&self, row: usize) -> Option<RowRef<'_>> {
        self.rows.get(row).map(Feature::as_row)
    }

    /// Every row, in order.
    pub fn rows(&self) -> impl ExactSizeIterator<Item = RowRef<'_>> + DoubleEndedIterator + Clone + '_ {
        self.rows.iter().map(Feature::as_row)
    }

    /// The value of field `field` in row `row`, or Null where there is none: a cell read without
    /// going through the row, which stays one lookup when values are kept by column.
    pub fn value(&self, row: usize, field: usize) -> &Value {
        self.row(row).map_or(&Value::Null, |r| r.value(field))
    }

    /// The geometry of row `row`, if the row exists and has one.
    pub fn geometry(&self, row: usize) -> Option<&Geometry> {
        self.row(row).and_then(RowRef::geometry)
    }

    /// Field `field`'s value in every row, in order (Null where a row has none): what a whole-column
    /// read (a statistic, a renderer's classes) will get without visiting other fields.
    pub fn column(&self, field: usize) -> impl ExactSizeIterator<Item = &Value> + DoubleEndedIterator + Clone + '_ {
        self.rows().map(move |r| r.value(field))
    }

    /// Sets field `field` of row `row` to `value`, returning the value it replaced; `None`, and
    /// nothing changes, when the row or the field doesn't exist.
    pub fn set_value(&mut self, row: usize, field: usize, value: Value) -> Option<Value> {
        self.rows.get(row)?.attrs.get(field)?;
        let cell = self.rows_mut().get_mut(row)?.attrs.get_mut(field)?;
        Some(std::mem::replace(cell, value))
    }

    /// Sets row `row`'s geometry, returning the one it replaced; `None`, and nothing changes, when
    /// there is no row `row`.
    pub fn set_geometry(&mut self, row: usize, geometry: Option<Geometry>) -> Option<Option<Geometry>> {
        self.rows.get(row)?;
        let old = &mut self.rows_mut().get_mut(row)?.geometry;
        Some(std::mem::replace(old, geometry))
    }

    /// Sets row `row`'s id, returning the one it replaced; `None`, and nothing changes, when there
    /// is no row `row`: for a save that gives new rows the keys a table assigned them.
    pub fn set_id(&mut self, row: usize, id: u64) -> Option<u64> {
        self.rows.get(row)?;
        self.max_id = None;
        let old = &mut self.rows_mut().get_mut(row)?.id;
        Some(std::mem::replace(old, id))
    }

    /// Replaces row `row` (its id, geometry and values) with `feature`, returning the row it
    /// replaced; gives `feature` back, and nothing changes, when there is no row `row`. For an
    /// edit restoring a row it kept whole (Undo of a design edit).
    pub fn replace_row(&mut self, row: usize, feature: Feature) -> Result<Feature, Feature> {
        if row >= self.rows.len() {
            return Err(feature);
        }
        self.max_id = None;
        match self.rows_mut().get_mut(row) {
            Some(slot) => Ok(std::mem::replace(slot, feature)),
            None => Err(feature),
        }
    }

    /// Makes room for `n` more rows, or says there isn't the memory, before a tool pushes them:
    /// running out partway would be a crash. Rows another owner shares (an Undo step) are copied
    /// first, as for any change, so call it on a tool's fresh output.
    pub fn try_reserve_rows(&mut self, n: usize) -> Result<(), std::collections::TryReserveError> {
        self.rows_mut().try_reserve(n)
    }

    /// Gives every row exactly `width` values, padding with Null or cutting the last, and returns
    /// how many rows changed: a layer whose rows came from elsewhere fitted to its fields. With
    /// none to change, nothing is copied. When values are kept by column every row has the same
    /// width, so this adds or drops whole columns.
    pub fn fit_values(&mut self, width: usize) -> usize {
        let changed = self.rows.iter().filter(|f| f.attrs.len() != width).count();
        if changed > 0 {
            for f in self.rows_mut() {
                f.fit_values(width);
            }
        }
        changed
    }

    /// Pads row `row` with Null up to `width`, preserving any extra values.
    pub fn pad_row_values(&mut self, row: usize, width: usize) {
        if self.row(row).is_some_and(|f| f.values().len() < width)
            && let Some(f) = self.rows_mut().get_mut(row)
        {
            f.fit_values(width);
        }
    }

    /// Adds a column after the last, holding `value` in every row (Add Field): one new column
    /// when values are kept by column, not a change to every row.
    pub fn add_column(&mut self, value: Value) {
        self.add_columns(1, value);
    }

    /// Adds `n` columns after the last, each holding `value` in every row: several fields added at
    /// once, with each row changed once rather than once per field.
    pub fn add_columns(&mut self, n: usize, value: Value) {
        // A step that never fails: the change can't stop part way.
        let done: Result<(), std::convert::Infallible> = self.try_add_columns(n, value, || Ok(()));
        let Ok(()) = done;
    }

    /// [`Features::add_columns`], calling `step` before each row (for progress and Cancel); its
    /// error ends the change there, leaving shared rows as they were and rows of its own with the
    /// columns in the rows before. A caller that added the fields first drops the dataset on an
    /// error, as Add Field's table edit does with its copy.
    ///
    /// Rows another owner shares (an Undo snapshot) are copied once, each at its new length. Copied
    /// first and then grown, every row would take a second allocation and leave the first as a gap
    /// that rows of the same length can't fill: on a large layer, about one more copy of it held
    /// (#2431). Rows of its own grow in place by exactly `n`, even while a cache holds their
    /// [`Features::allocation_key`]: that key stops matching, and nothing is copied.
    pub fn try_add_columns<E>(&mut self, n: usize, value: Value, mut step: impl FnMut() -> Result<(), E>) -> Result<(), E> {
        if n == 0 {
            return Ok(());
        }
        let added = std::iter::repeat_n(value, n);
        // The strong count, not `Arc::get_mut`, which also refuses while a cache's weak key is
        // alive: with no other owner, `rows_mut` moves the rows out from under the key uncopied.
        if Arc::strong_count(&self.rows) == 1 {
            for f in self.rows_mut() {
                step()?;
                // Exactly `n` more slots: a doubled capacity in every row would cost more than the columns.
                f.attrs.reserve_exact(n);
                f.attrs.extend(added.clone());
            }
            return Ok(());
        }
        // The first row's check comes before the hook that frees older Undo steps, so a cancel
        // there leaves them, as an edit that fails before writing does; the loop skips it.
        if !self.rows.is_empty() {
            step()?;
        }
        self.before_copy();
        let mut copy = Vec::with_capacity(self.rows.len());
        for (i, f) in self.rows.iter().enumerate() {
            if i > 0 {
                step()?;
            }
            let mut attrs = Vec::with_capacity(f.attrs.len().saturating_add(n));
            attrs.extend_from_slice(&f.attrs);
            attrs.extend(added.clone());
            copy.push(Feature { id: f.id, geometry: f.geometry.clone(), attrs });
        }
        self.rows = Arc::new(copy);
        Ok(())
    }

    /// Removes column `field` from every row that has it (Delete Field).
    pub fn remove_column(&mut self, field: usize) {
        // A step that never fails: the change can't stop part way.
        let done: Result<(), std::convert::Infallible> = self.try_remove_column(field, || Ok(()));
        let Ok(()) = done;
    }

    /// [`Features::remove_column`], calling `step` before each row (for progress and Cancel); its
    /// error ends the change there, with the column gone from the rows before. A caller that
    /// removed the field first drops the dataset on an error, as Delete Field's table edit does
    /// with its copy. With no row holding the column, nothing is copied and `step` isn't called.
    pub fn try_remove_column<E>(&mut self, field: usize, mut step: impl FnMut() -> Result<(), E>) -> Result<(), E> {
        if self.rows.iter().all(|f| f.attrs.len() <= field) {
            return Ok(());
        }
        // The first check comes before the copy of shared rows, which calls the hook that frees
        // older Undo steps: a Cancel there leaves them and the rows as they were.
        step()?;
        for (i, f) in self.rows_mut().iter_mut().enumerate() {
            if i > 0 {
                step()?;
            }
            if field < f.attrs.len() {
                f.attrs.remove(field);
            }
        }
        Ok(())
    }

    /// Replaces column `field` with `values`, one per row in order, returning the old column
    /// (Calculate Field): the change a column-shaped edit records. Gives `values` back, and
    /// nothing changes, when there isn't one per row or a row has no field `field`.
    pub fn replace_column(&mut self, field: usize, values: Vec<Value>) -> Result<Vec<Value>, Vec<Value>> {
        if values.len() != self.rows.len() || self.rows.iter().any(|f| f.attrs.len() <= field) {
            return Err(values);
        }
        let rows = self.rows_mut();
        let old = rows.iter_mut().zip(values).filter_map(|(f, v)| f.attrs.get_mut(field).map(|c| std::mem::replace(c, v))).collect();
        Ok(old)
    }

    /// From now on, new rows ([`crate::Dataset::push`]) are given ids above `id`, even once the rows
    /// holding the highest ids are removed: for a layer whose ids up to `id` belong to rows given to
    /// it from elsewhere (a field package's), which a new row must never be taken for.
    pub fn keep_ids_above(&mut self, id: u64) {
        self.id_floor = self.id_floor.max(id);
    }

    /// The id new rows are kept above ([`Features::keep_ids_above`]), 0 for none.
    pub fn id_floor(&self) -> u64 {
        self.id_floor
    }

    /// The highest id a row has, or that new rows are kept above ([`Features::keep_ids_above`]):
    /// the next new row's id is one more.
    pub fn highest_id(&self) -> u64 {
        self.rows.iter().map(|f| f.id).max().unwrap_or(0).max(self.id_floor)
    }

    /// The id the first of `n` new rows takes, one above [`Features::highest_id`], when all `n`
    /// have one free above it below `i64::MAX`, the largest id a GeoPackage or PostGIS feature can
    /// have (so the last still leaves room for the next); `None` when they haven't, for a caller to
    /// refuse rather than give an id a table can't hold, or two rows one id. No rows always fit.
    pub fn free_ids(&self, n: usize) -> Option<u64> {
        if n == 0 {
            return Some(self.highest_id().saturating_add(1));
        }
        let first = self.highest_id().checked_add(1)?;
        let last = first.checked_add(u64::try_from(n).ok()?.saturating_sub(1))?;
        (last < i64::MAX.unsigned_abs()).then_some(first)
    }

    /// Appends `feature` as the last row, keeping its id.
    pub fn push_row(&mut self, feature: Feature) {
        let id = feature.id;
        self.rows_mut().push(feature);
        self.max_id = self.max_id.map(|m| m.max(id));
    }

    /// Appends a row of id `id`, `geometry` and the values `attrs`, in field order: a row made from
    /// its parts, such as one copied in from another layer's fields.
    pub fn push_parts(&mut self, id: u64, geometry: Option<Geometry>, attrs: Vec<Value>) {
        self.push_row(Feature { id, geometry, attrs });
    }

    /// The rows for a change, copied first when another owner (an Undo snapshot) shares them.
    /// Every change goes through it, or calls `before_copy` itself where it copies the rows its own
    /// way ([`Features::try_add_columns`]), so the hook [`crate::before_rows_copy`] sets runs before a
    /// copy, as it does through `DerefMut`.
    fn rows_mut(&mut self) -> &mut Vec<Feature> {
        self.before_copy();
        Arc::make_mut(&mut self.rows)
    }

    /// Removes row `row`, moving the rows after it up one, and returns it; `None`, and nothing
    /// changes, when there is no row `row`.
    pub fn remove_row(&mut self, row: usize) -> Option<Feature> {
        if row >= self.rows.len() {
            return None;
        }
        self.max_id = None;
        Some(self.rows_mut().remove(row))
    }

    /// Keeps the rows `keep` says yes to, in order, asking it once per row. When it keeps them
    /// all, nothing changes and the rows stay shared.
    pub fn retain_rows(&mut self, mut keep: impl FnMut(RowRef<'_>) -> bool) {
        let kept: Vec<bool> = self.rows.iter().map(|row| keep(RowRef { row })).collect();
        if kept.iter().all(|k| *k) {
            return;
        }
        self.max_id = None;
        // `Vec::retain` visits each row once, in order.
        let mut kept = kept.into_iter();
        self.rows_mut().retain(|_| kept.next().unwrap_or(true));
    }

    /// Keeps the first `len` rows.
    pub fn truncate_rows(&mut self, len: usize) {
        if len < self.rows.len() {
            self.max_id = None;
            self.rows_mut().truncate(len);
        }
    }

    /// Copies each row's id from the matching row of `other`, truncating to `other.len()` if
    /// `self` has more rows. Updates in place when these rows aren't shared.
    pub fn copy_ids_from(&mut self, other: &Features) {
        let keep = self.rows.len().min(other.rows.len());
        self.max_id = None;
        let rows = self.rows_mut();
        rows.truncate(keep);
        for (dst, src) in rows.iter_mut().zip(other.rows.iter()) {
            dst.id = src.id;
        }
    }

    /// A copy of every row as a [`Feature`]: for tests and for code that needs the rows as a list,
    /// at the cost of building it.
    pub fn to_rows(&self) -> Vec<Feature> {
        self.rows.to_vec()
    }
}

#[cfg(test)]
mod tests {
    use crate::{Dataset, Feature, Features, Field, FieldType, Geometry, GeometryType, RowRef, Value};

    fn layer() -> Dataset {
        let fields = vec![Field::new("name", FieldType::Text), Field::new("n", FieldType::Integer)];
        let mut ds = Dataset::new("t", GeometryType::Point, fields);
        ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), vec![Value::Text("a".into()), Value::Int(1)]);
        ds.push(None, vec![Value::Text("b".into()), Value::Int(2)]);
        ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(3.0, 4.0))), vec![Value::Text("c".into())]);
        ds
    }

    #[test]
    fn a_feature_is_built_and_taken_apart_by_value() {
        let g = Some(Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0)));
        let f = Feature::new(7, g.clone(), vec![Value::Int(1)]);
        assert_eq!((f.as_row().id(), f.as_row().geometry()), (7, g.as_ref()));
        assert_eq!(f.into_parts(), (7, g, vec![Value::Int(1)]));
    }

    #[test]
    fn ids_and_whole_rows_change_only_where_there_is_a_row() {
        let ds = layer();
        let mut copy = ds.features.clone();
        assert_eq!(copy.set_id(3, 50), None);
        let spare = Feature::new(9, None, vec![]);
        assert_eq!(copy.replace_row(3, spare.clone()), Err(spare.clone()));
        assert!(copy.shares(&ds.features));

        assert_eq!(copy.set_id(1, 50), Some(2));
        assert_eq!(copy.row(1).map(|r| r.id()), Some(50));
        assert_eq!(ds.features.row(1).map(|r| r.id()), Some(2));
        // The next new row's id comes after the one just set.
        assert_eq!(copy.highest_id(), 50);

        let old = copy.replace_row(0, spare.clone());
        assert_eq!(old.map(|f| f.into_parts().0), Ok(1));
        assert_eq!(copy.row(0).map(RowRef::to_feature), Some(spare));
        assert_eq!(copy.len(), 3);
    }

    #[test]
    fn reserving_rows_changes_none() {
        let ds = layer();
        let mut copy = ds.features.clone();
        assert!(copy.try_reserve_rows(10).is_ok());
        assert_eq!(copy, ds.features);
        assert!(copy.try_reserve_rows(usize::MAX).is_err());
        assert_eq!(copy.len(), 3);
    }

    #[test]
    fn rows_fit_to_a_width_pad_or_cut_and_copy_only_when_one_changes() {
        let ds = layer();
        let mut copy = ds.features.clone();
        assert_eq!(copy.fit_values(2), 0);
        assert!(copy.shares(&ds.features));
        let mut short = Features::from(vec![Feature::new(1, None, vec![Value::Int(1)]), Feature::new(2, None, vec![])]);
        assert_eq!(short.fit_values(1), 1);
        assert_eq!(short.column(0).cloned().collect::<Vec<_>>(), [Value::Int(1), Value::Null]);
        assert_eq!(copy.fit_values(1), 3);
        assert_eq!(copy.row(0).map(|r| r.values().len()), Some(1));
        assert_eq!(copy.value(0, 0), &Value::Text("a".into()));
    }

    #[test]
    fn removing_a_column_checks_each_row_and_stops_where_told() {
        let ds = layer();
        let mut copy = ds.features.clone();
        let mut steps = 0;
        assert_eq!(copy.try_remove_column(5, || Err::<(), _>(())), Ok(()));
        assert!(copy.shares(&ds.features));
        assert_eq!(
            copy.try_remove_column(0, || {
                steps += 1;
                if steps == 2 { Err("stop") } else { Ok(()) }
            }),
            Err("stop")
        );
        // Gone from the first row only; the original is untouched.
        assert_eq!(copy.row(0).map(|r| r.values().len()), Some(1));
        assert_eq!(copy.value(1, 0), &Value::Text("b".into()));
        assert_eq!(ds.features.value(0, 0), &Value::Text("a".into()));
        let mut whole = ds.features.clone();
        assert_eq!(whole.try_remove_column(0, || Ok::<(), ()>(())), Ok(()));
        assert_eq!(whole.column(0).cloned().collect::<Vec<_>>(), [Value::Int(1), Value::Int(2), Value::Null]);
    }

    #[test]
    fn no_new_rows_always_fit_below_the_largest_id() {
        let mut ds = layer();
        ds.features.keep_ids_above(i64::MAX.unsigned_abs() - 1);
        assert_eq!(ds.features.free_ids(1), None);
        assert!(ds.features.free_ids(0).is_some());
        ds.features.keep_ids_above(u64::MAX);
        assert!(ds.features.free_ids(0).is_some());
    }

    #[test]
    fn reads_match_the_rows() {
        let ds = layer();
        let f = &ds.features;
        assert_eq!((f.len(), f.is_empty()), (3, false));
        for (r, row) in f.rows().enumerate() {
            assert_eq!(row.to_feature(), ds.features[r]);
            assert_eq!(row.id(), ds.features[r].id);
            assert_eq!(row.geometry(), f.geometry(r));
            assert_eq!(row.values().cloned().collect::<Vec<_>>(), ds.features[r].attrs);
        }
        assert_eq!(f.value(1, 1), &Value::Int(2));
        // Padded by `push`, so the short row reads Null; past the end is Null too.
        assert_eq!(f.value(2, 1), &Value::Null);
        assert_eq!((f.value(9, 0), f.value(0, 9)), (&Value::Null, &Value::Null));
        assert!(f.row(3).is_none() && f.geometry(1).is_none());
        assert_eq!(f.column(0).map(Value::to_string).collect::<Vec<_>>(), ["a", "b", "c"]);
        assert_eq!(f.rows().rev().map(|r| r.id()).collect::<Vec<_>>(), [3, 2, 1]);
        assert_eq!(f.to_rows(), ds.features.to_vec());
    }

    #[test]
    fn a_change_copies_the_rows_only_when_it_changes_something() {
        let ds = layer();
        let mut copy = ds.features.clone();
        assert_eq!(copy.set_value(0, 5, Value::Null), None);
        assert_eq!(copy.set_value(7, 0, Value::Null), None);
        assert_eq!(copy.set_geometry(7, None), None);
        assert_eq!(copy.replace_column(0, vec![Value::Null]), Err(vec![Value::Null]));
        copy.remove_column(5);
        copy.truncate_rows(3);
        assert_eq!(copy.remove_row(3), None);
        copy.retain_rows(|_| true);
        assert!(copy.shares(&ds.features));

        assert_eq!(copy.set_value(0, 1, Value::Int(10)), Some(Value::Int(1)));
        assert!(!copy.shares(&ds.features));
        assert_eq!((ds.features.value(0, 1), copy.value(0, 1)), (&Value::Int(1), &Value::Int(10)));
        assert_eq!(copy.set_geometry(1, ds.features.geometry(0).cloned()), Some(None));
        assert_eq!(copy.geometry(1), ds.features.geometry(0));
    }

    #[test]
    fn a_change_that_copies_shared_rows_calls_the_copy_hook_first() {
        let ds = layer();
        let mut copy = ds.features.clone();
        let fired = |copy: &mut Features, change: &dyn Fn(&mut Features)| crate::before_rows_copy(Box::new(|| {}), || change(copy)).1;
        assert!(!fired(&mut copy, &|f| {
            f.set_value(9, 0, Value::Null);
        }));
        assert!(fired(&mut copy, &|f| f.add_column(Value::Null)));
        // The rows are its own now: nothing more to copy.
        assert!(!fired(&mut copy, &|f| {
            f.set_value(0, 0, Value::Null);
        }));
        let mut other = ds.features.clone();
        assert!(fired(&mut other, &|f| f.truncate_rows(1)));
    }

    #[test]
    fn columns_change_in_every_row() {
        let mut ds = layer();
        assert_eq!(ds.ensure_field("flag", FieldType::Boolean), 2);
        assert_eq!(ds.features.column(2).cloned().collect::<Vec<_>>(), [Value::Null, Value::Null, Value::Null]);
        let old = ds.features.replace_column(1, vec![Value::Int(7), Value::Int(8), Value::Int(9)]);
        assert_eq!(old, Ok(vec![Value::Int(1), Value::Int(2), Value::Null]));
        ds.features.remove_column(0);
        assert_eq!(ds.features.row(2).map(|r| r.values().cloned().collect::<Vec<_>>()), Some(vec![Value::Int(9), Value::Null]));
    }

    /// A cancel at the first check of shared rows leaves the hook unfired (older Undo steps
    /// kept) and the rows as they were; one at the second fires it, the copy under way.
    #[test]
    fn a_column_cancelled_at_once_keeps_older_undo_steps() {
        let ds = layer();
        for (cancel_at, fires) in [(1, false), (2, true)] {
            let mut copy = ds.features.clone();
            let mut asked = 0;
            let step = || {
                asked += 1;
                if asked == cancel_at { Err("cancelled") } else { Ok(()) }
            };
            let (done, fired) = crate::before_rows_copy(Box::new(|| {}), || copy.try_add_columns(1, Value::Int(0), step));
            assert_eq!(done, Err("cancelled"));
            assert_eq!(fired, fires, "cancelled at check {cancel_at}");
            assert!(copy.shares(&ds.features));
        }
    }

    #[test]
    fn a_column_removal_cancelled_at_once_keeps_older_undo_steps() {
        let ds = layer();
        for (cancel_at, fires) in [(1, false), (2, true)] {
            let mut copy = ds.features.clone();
            let mut asked = 0;
            let step = || {
                asked += 1;
                if asked == cancel_at { Err("cancelled") } else { Ok(()) }
            };
            let (done, fired) = crate::before_rows_copy(Box::new(|| {}), || copy.try_remove_column(0, step));
            assert_eq!(done, Err("cancelled"));
            assert_eq!(fired, fires, "cancelled at check {cancel_at}");
            if !fires {
                assert!(copy.shares(&ds.features));
            }
        }
    }

    #[test]
    fn a_column_stopped_part_way_leaves_shared_rows_as_they_were() {
        let ds = layer();
        let mut copy = ds.features.clone();
        // Cancelled at the second row.
        let mut asked = 0;
        let step = || {
            asked += 1;
            if asked == 2 { Err("cancelled") } else { Ok(()) }
        };
        assert_eq!(copy.try_add_columns(1, Value::Int(0), step), Err("cancelled"));
        assert!(copy.shares(&ds.features));
        // Rows of its own take the column in place.
        let mut own: Features = ds.features.to_rows().into();
        own.add_column(Value::Int(0));
        assert!(own.rows().all(|r| r.value(2) == &Value::Int(0)));
        // Shared rows are copied at their new length, with the same values.
        copy.add_column(Value::Int(0));
        assert!(!copy.shares(&ds.features));
        assert_eq!(copy.to_rows(), own.to_rows());
        assert!(copy.iter().all(|f| f.attrs.len() == f.attrs.capacity()));
        assert!(ds.features.rows().all(|r| r.values().len() == 2));
    }

    #[test]
    fn a_column_added_to_rows_of_its_own_under_a_cache_key_copies_nothing() {
        let mut ds = layer();
        let rows = ds.features.as_slice().as_ptr();
        let key = ds.features.allocation_key();
        ds.features.add_column(Value::Null);
        // The same rows, moved rather than copied, and the key no longer matches them.
        assert_eq!(ds.features.as_slice().as_ptr(), rows);
        assert!(!std::sync::Weak::ptr_eq(&key, &ds.features.allocation_key()));
        assert!(ds.features.rows().all(|r| r.values().len() == 3));
    }

    #[test]
    fn fields_added_together_change_each_row_once() {
        let mut ds = layer();
        let shared = ds.features.clone();
        // A name already there keeps its index; one given twice is added once.
        assert_eq!(
            ds.ensure_fields([("a", FieldType::Double), ("n", FieldType::Text), ("b", FieldType::Double), ("a", FieldType::Text)]),
            [2, 1, 3, 2]
        );
        assert_eq!(ds.fields.len(), 4);
        assert!(ds.features.rows().all(|r| r.values().len() == 4 && r.value(2).is_null() && r.value(3).is_null()));
        assert!(ds.features.iter().all(|f| f.attrs.len() == f.attrs.capacity()));
        assert!(shared.rows().all(|r| r.values().len() == 2));
        // Nothing missing: nothing changes, and the rows stay shared.
        let shared = ds.features.clone();
        assert_eq!(ds.ensure_fields([("b", FieldType::Double)]), [3]);
        assert!(ds.features.shares(&shared));
    }

    #[test]
    fn removing_rows_keeps_them_dense_and_ids_fresh() {
        let mut ds = layer();
        assert_eq!(ds.features.remove_row(1).map(|f| f.id), Some(2));
        assert_eq!(ds.features.rows().map(|r| r.id()).collect::<Vec<_>>(), [1, 3]);
        // As through the vector: the largest id is searched for again, so it can be reused.
        ds.features.retain_rows(|r| r.id() != 3);
        ds.push(None, vec![]);
        assert_eq!(ds.features.rows().map(|r| r.id()).collect::<Vec<_>>(), [1, 2]);
        ds.features.truncate_rows(1);
        ds.features.push_row(Feature { id: 40, geometry: None, attrs: vec![Value::Null, Value::Null] });
        ds.push(None, vec![]);
        assert_eq!(ds.features.rows().map(|r| r.id()).collect::<Vec<_>>(), [1, 40, 41]);
    }

    #[test]
    fn copy_ids_from_updates_in_place_when_unshared_and_truncates_to_source() {
        let mut src = layer();
        src.features.truncate_rows(2);
        src.features.push_row(Feature { id: 99, geometry: None, attrs: vec![Value::Text("z".into()), Value::Int(9)] });
        // `dst` is exclusively owned, so copying ids updates in place without firing the copy hook.
        let mut dst = layer();
        let (_, fired) = crate::before_rows_copy(Box::new(|| {}), || dst.features.copy_ids_from(&src.features));
        assert!(!fired);
        assert_eq!(dst.features.rows().map(|r| r.id()).collect::<Vec<_>>(), [1, 2, 99]);
        // `max_id` was cleared, so a new push takes an id above 99.
        dst.push(None, vec![Value::Text("d".into()), Value::Int(4)]);
        assert_eq!(dst.features.rows().map(|r| r.id()).collect::<Vec<_>>(), [1, 2, 99, 100]);
        // Shared `dst` copies on write and truncates when `src` has fewer rows.
        let shared = dst.features.clone();
        let (_, fired) = crate::before_rows_copy(Box::new(|| {}), || dst.features.copy_ids_from(&src.features));
        assert!(fired);
        assert_eq!(dst.features.len(), 3);
        assert_eq!(shared.len(), 4);
    }
}

/// With the `count-row-uses` feature, which only `cargo xtask rows` turns on, the row vector's
/// methods are reached through these deprecated copies (and [`Feature`]'s fields are deprecated),
/// so the compiler names every place that uses them. Each behaves exactly as the vector's own,
/// reached through `Deref` or `DerefMut` as before.
#[cfg(feature = "count-row-uses")]
mod counted {
    use crate::{Feature, Features};
    use std::ops::{Deref, DerefMut};
    use std::slice::SliceIndex;

    impl Features {
        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn get<I: SliceIndex<[Feature]>>(&self, i: I) -> Option<&I::Output> {
            self.deref().get(i)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn get_mut<I: SliceIndex<[Feature]>>(&mut self, i: I) -> Option<&mut I::Output> {
            self.deref_mut().get_mut(i)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn iter(&self) -> std::slice::Iter<'_, Feature> {
            self.deref().iter()
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn iter_mut(&mut self) -> std::slice::IterMut<'_, Feature> {
            self.deref_mut().iter_mut()
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn first(&self) -> Option<&Feature> {
            self.deref().first()
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn first_mut(&mut self) -> Option<&mut Feature> {
            self.deref_mut().first_mut()
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn last(&self) -> Option<&Feature> {
            self.deref().last()
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn push(&mut self, f: Feature) {
            self.deref_mut().push(f)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn pop(&mut self) -> Option<Feature> {
            self.deref_mut().pop()
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn remove(&mut self, i: usize) -> Feature {
            self.deref_mut().remove(i)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn retain<F: FnMut(&Feature) -> bool>(&mut self, f: F) {
            self.deref_mut().retain(f)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn truncate(&mut self, n: usize) {
            self.deref_mut().truncate(n)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn clear(&mut self) {
            self.deref_mut().clear()
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn extend<I: IntoIterator<Item = Feature>>(&mut self, it: I) {
            self.deref_mut().extend(it)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn reverse(&mut self) {
            self.deref_mut().reverse()
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn sort_by_key<K: Ord, F: FnMut(&Feature) -> K>(&mut self, f: F) {
            self.deref_mut().sort_by_key(f)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn to_vec(&self) -> Vec<Feature> {
            self.deref().to_vec()
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn as_slice(&self) -> &[Feature] {
            self.deref().as_slice()
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn chunks(&self, n: usize) -> std::slice::Chunks<'_, Feature> {
            self.deref().chunks(n)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn windows(&self, n: usize) -> std::slice::Windows<'_, Feature> {
            self.deref().windows(n)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn contains(&self, f: &Feature) -> bool {
            self.deref().contains(f)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn capacity(&self) -> usize {
            self.deref().capacity()
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn reserve(&mut self, n: usize) {
            self.deref_mut().reserve(n)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn try_reserve(&mut self, n: usize) -> Result<(), std::collections::TryReserveError> {
            self.deref_mut().try_reserve(n)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn try_reserve_exact(&mut self, n: usize) -> Result<(), std::collections::TryReserveError> {
            self.deref_mut().try_reserve_exact(n)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn shrink_to_fit(&mut self) {
            self.deref_mut().shrink_to_fit()
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn insert(&mut self, i: usize, f: Feature) {
            self.deref_mut().insert(i, f)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn drain<R: std::ops::RangeBounds<usize>>(&mut self, r: R) -> std::vec::Drain<'_, Feature> {
            self.deref_mut().drain(r)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn append(&mut self, other: &mut Vec<Feature>) {
            self.deref_mut().append(other)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn split_off(&mut self, at: usize) -> Vec<Feature> {
            self.deref_mut().split_off(at)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn swap(&mut self, a: usize, b: usize) {
            self.deref_mut().swap(a, b)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn swap_remove(&mut self, i: usize) -> Feature {
            self.deref_mut().swap_remove(i)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn resize(&mut self, n: usize, f: Feature) {
            self.deref_mut().resize(n, f)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn resize_with<F: FnMut() -> Feature>(&mut self, n: usize, f: F) {
            self.deref_mut().resize_with(n, f)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn retain_mut<F: FnMut(&mut Feature) -> bool>(&mut self, f: F) {
            self.deref_mut().retain_mut(f)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn dedup_by_key<K: PartialEq, F: FnMut(&mut Feature) -> K>(&mut self, f: F) {
            self.deref_mut().dedup_by_key(f)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn sort_by<F: FnMut(&Feature, &Feature) -> std::cmp::Ordering>(&mut self, f: F) {
            self.deref_mut().sort_by(f)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn sort_unstable_by<F: FnMut(&Feature, &Feature) -> std::cmp::Ordering>(&mut self, f: F) {
            self.deref_mut().sort_unstable_by(f)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn sort_unstable_by_key<K: Ord, F: FnMut(&Feature) -> K>(&mut self, f: F) {
            self.deref_mut().sort_unstable_by_key(f)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn binary_search_by<F: FnMut(&Feature) -> std::cmp::Ordering>(&self, f: F) -> Result<usize, usize> {
            self.deref().binary_search_by(f)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn binary_search_by_key<B: Ord, F: FnMut(&Feature) -> B>(&self, b: &B, f: F) -> Result<usize, usize> {
            self.deref().binary_search_by_key(b, f)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn last_mut(&mut self) -> Option<&mut Feature> {
            self.deref_mut().last_mut()
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn split_at(&self, mid: usize) -> (&[Feature], &[Feature]) {
            self.deref().split_at(mid)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn split_at_mut(&mut self, mid: usize) -> (&mut [Feature], &mut [Feature]) {
            self.deref_mut().split_at_mut(mid)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn as_mut_slice(&mut self) -> &mut [Feature] {
            self.deref_mut().as_mut_slice()
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn chunks_mut(&mut self, n: usize) -> std::slice::ChunksMut<'_, Feature> {
            self.deref_mut().chunks_mut(n)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn chunks_exact(&self, n: usize) -> std::slice::ChunksExact<'_, Feature> {
            self.deref().chunks_exact(n)
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn split_first(&self) -> Option<(&Feature, &[Feature])> {
            self.deref().split_first()
        }

        #[deprecated(note = "use the row accessors (`Features::row`, `rows`, `set_value`, ...); see cargo xtask rows")]
        pub fn split_last(&self) -> Option<(&Feature, &[Feature])> {
            self.deref().split_last()
        }
    }
}
