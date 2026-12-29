//! The Unique Values classes a layer's legend found among its kept rows, kept until something
//! they were found from changes, so a legend shown on every frame (the Layers pane's) doesn't walk
//! every row on every frame. Kept without the rows themselves.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use rustgis_data::query::Env;
use rustgis_data::raster::Crs;
use rustgis_data::{Dataset, Field, GeometryType};

use crate::symbology::{Renderer, UsedClasses};

/// Bounded entries per layer so the Layers pane and a layout legend drawing the same rows with
/// different kept-row masks or pages do not evict each other.
const MAX_ENTRIES: usize = 2;

/// Kept-row mask packed one bit per row (empty when every row is kept: 0 bytes).
#[derive(Debug, Default)]
struct BitMask {
    len: usize,
    words: Vec<u64>,
}

impl BitMask {
    fn from_slice(bits: &[bool]) -> Self {
        let mut words = Vec::with_capacity(bits.len().div_ceil(64));
        for chunk in bits.chunks(64) {
            let mut word = 0u64;
            for (bit, &set) in chunk.iter().enumerate() {
                if set {
                    word |= 1u64 << bit;
                }
            }
            words.push(word);
        }
        Self { len: bits.len(), words }
    }

    fn matches(&self, bits: &[bool]) -> bool {
        if self.len != bits.len() {
            return false;
        }
        bits.chunks(64).zip(&self.words).all(|(chunk, &expected)| {
            let mut word = 0u64;
            for (bit, &set) in chunk.iter().enumerate() {
                if set {
                    word |= 1u64 << bit;
                }
            }
            word == expected
        })
    }
}

/// Everything [`Renderer::used_classes`] reads, as it was when they were found: compared by
/// value, but for the rows, compared by identity, which any change to a row's value or geometry,
/// or to which rows there are, replaces ([`rustgis_data::Features::allocation_key`]).
#[derive(Debug)]
struct Found {
    rows: Weak<rustgis_data::Table>,
    field: String,
    expression: Option<String>,
    /// The values the classes stand for, in order: the walk gives each row the first that matches.
    values: Vec<String>,
    fields: Vec<Field>,
    /// An expression reads these too (the units of `$area`, the place of a row).
    crs: Option<Crs>,
    held_in: Crs,
    geometry_type: GeometryType,
    windowed: bool,
    /// The datum grid generation read before the walk: a grid that arrives changes measured
    /// values (`$area`, `$perimeter`, `$length`) on projected layers.
    grids: Option<u64>,
    /// The kept rows, one bit a row (empty: every row).
    kept: BitMask,
    /// The scale and page, which only an expression reads.
    env: Option<Env>,
    used: UsedClasses,
}

impl Found {
    /// Whether `other` was found for the same layer data, schema, renderer classes, and datum
    /// grids, differing at most in `kept` or `env` (such as a layout legend beside the Layers
    /// pane).
    fn same_layer(&self, other: &Found) -> bool {
        self.rows.ptr_eq(&other.rows)
            && self.field == other.field
            && self.expression == other.expression
            && self.values == other.values
            && self.fields == other.fields
            && self.crs == other.crs
            && self.held_in == other.held_in
            && self.geometry_type == other.geometry_type
            && self.windowed == other.windowed
            && self.grids == other.grids
    }

    /// Its classes, if they were found from these inputs.
    fn of(
        &self,
        renderer: &Renderer,
        ds: &Dataset,
        rows: &Weak<rustgis_data::Table>,
        kept: &[bool],
        env: &Env,
        grids: Option<u64>,
    ) -> Option<&UsedClasses> {
        let Renderer::Unique { field, expression, classes, .. } = renderer else { return None };
        let same = self.rows.ptr_eq(rows)
            && self.field == *field
            && self.expression == *expression
            && self.values.len() == classes.len()
            && self.values.iter().zip(classes).all(|(a, (b, _))| a == b)
            && self.fields == ds.fields
            && self.crs == ds.crs
            && self.held_in == ds.held_in
            && self.geometry_type == ds.geometry_type
            && self.windowed == ds.windowed
            && self.grids == grids
            && self.kept.matches(kept)
            && self.env.as_ref() == expression.as_ref().map(|_| env);
        same.then_some(&self.used)
    }
}

#[cfg(test)]
thread_local! {
    /// How many times this thread walked a layer's rows for its classes, for the tests.
    pub(crate) static WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Debug, Default)]
struct State {
    entries: Mutex<Vec<Found>>,
    populated: AtomicBool,
}

/// Shared by a layer's copies, which hold the same rows until one of them changes.
#[derive(Clone, Debug, Default)]
pub(super) struct Cache(Arc<State>);

impl Cache {
    /// Drops retained entries when the layer no longer uses Unique Values, so a filtered row mask
    /// does not outlive the renderer that needed it.
    pub(super) fn clear(&self) {
        if !self.0.populated.load(Ordering::Acquire) {
            return;
        }
        // A poisoned lock is ignored: the memo is only a disposable cache.
        let mut entries = self.0.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.clear();
        entries.shrink_to_fit();
        self.0.populated.store(false, Ordering::Release);
    }

    /// [`Renderer::used_classes`] of `ds`'s `kept` rows, found again only when something it reads
    /// has changed since they were last found. On a miss, the walk runs synchronously on the
    /// caller's thread (the UI thread for the Layers pane) without a Cancel check.
    pub(super) fn used(&self, renderer: &Renderer, ds: &Dataset, kept: &[bool], env: &Env) -> UsedClasses {
        let Renderer::Unique { field, expression, classes, .. } = renderer else { return UsedClasses::default() };
        // Read before the walk so a datum grid arriving mid-walk forces a miss on the next call.
        let grids = expression.as_ref().map(|_| rustgis_data::raster::crs::grid_generation());
        let rows = ds.features.allocation_key();
        // A poisoned lock is ignored: the memo is only a disposable cache.
        {
            let mut entries = self.0.entries.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((pos, used)) =
                entries.iter().enumerate().find_map(|(i, f)| f.of(renderer, ds, &rows, kept, env, grids).map(|u| (i, u.clone())))
            {
                if pos > 0 && pos < entries.len() {
                    entries.swap(0, pos);
                }
                return used;
            }
        }
        #[cfg(test)]
        WALKS.with(|w| w.set(w.get() + 1));
        // Walked without the lock: a copy drawing on another thread (a layout's legend) never
        // waits for this one, nor this one for it.
        let used = renderer.used_classes(ds, kept, env.clone());
        let found = Found {
            rows: rows.clone(),
            field: field.clone(),
            expression: expression.clone(),
            values: classes.iter().map(|(v, _)| v.clone()).collect(),
            fields: ds.fields.clone(),
            crs: ds.crs,
            held_in: ds.held_in,
            geometry_type: ds.geometry_type,
            windowed: ds.windowed,
            grids,
            kept: BitMask::from_slice(kept),
            env: expression.as_ref().map(|_| env.clone()),
            used: used.clone(),
        };
        let mut entries = self.0.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|f| f.same_layer(&found));
        if let Some(pos) = entries.iter().position(|f| f.of(renderer, ds, &rows, kept, env, grids).is_some()) {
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
        used
    }

    #[cfg(test)]
    pub(crate) fn entry_count(&self) -> usize {
        self.0.entries.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Ramp;
    use crate::symbology::Symbol;
    use rustgis_data::{FieldType, Geometry, Value};
    use rustgis_geom::Coord;

    #[test]
    fn bit_mask_matches_across_word_boundaries() {
        for len in [0usize, 1, 63, 64, 65, 130] {
            let bits: Vec<bool> = (0..len).map(|i| i % 3 == 0 || i == len.saturating_sub(1)).collect();
            let mask = BitMask::from_slice(&bits);
            assert!(mask.matches(&bits), "len={len}");
            if len > 0 {
                let mut flipped = bits.clone();
                flipped[len - 1] = !flipped[len - 1];
                assert!(!mask.matches(&flipped), "flipped last bit len={len}");
                let mut shorter = bits.clone();
                shorter.pop();
                assert!(!mask.matches(&shorter), "shorter len={len}");
            }
        }
    }

    #[test]
    fn found_misses_when_datum_grid_generation_changes() {
        let mut ds = Dataset::new("p", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Int(1)]);
        let s = |c| Symbol::default_for(GeometryType::Point, c);
        let renderer = Renderer::Unique {
            field: "n".into(),
            classes: vec![("1".into(), s(0))],
            other: s(1),
            ramp: Ramp::Ember,
            class_labels: Default::default(),
            other_label: None,
            class_strokes: Default::default(),
            other_strokes: Vec::new(),
            class_fills: Default::default(),
            other_fills: Vec::new(),
            expression: Some("CASE WHEN $area > 0 THEN '1' ELSE '0' END".into()),
            keep_order: false,
            off: Default::default(),
            other_off: false,
            heading: None,
        };
        let env = Env::default();
        let rows = ds.features.allocation_key();
        let found = Found {
            rows: rows.clone(),
            field: "n".into(),
            expression: renderer.expression().map(str::to_string),
            values: vec!["1".into()],
            fields: ds.fields.clone(),
            crs: ds.crs,
            held_in: ds.held_in,
            geometry_type: ds.geometry_type,
            windowed: ds.windowed,
            grids: Some(1),
            kept: BitMask::from_slice(&[]),
            env: Some(env.clone()),
            used: UsedClasses { classes: vec![true], other: false },
        };
        assert!(found.of(&renderer, &ds, &rows, &[], &env, Some(1)).is_some());
        assert!(found.of(&renderer, &ds, &rows, &[], &env, Some(2)).is_none());
    }
}
