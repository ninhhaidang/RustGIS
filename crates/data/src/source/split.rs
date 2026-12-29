//! A whole read that gives each geometry type a layer of its own when a feature mixes them (#4837).
//! A feature here has one geometry type, so any other read keeps only the parts of a collection's
//! first type, and says so ([`super::part_kept_note`]).

use super::FeatureSource;
use super::chunk_memory::ReadRows;
use crate::columns::CellBytes;
use crate::loss::{LossCode, Note};
use crate::memory::allocation_block as block;
use crate::{DataError, Dataset, Feature, GeometryType, ReadReport, Result, Value};
use std::cell::Cell;

/// The geometry types a source is split by, in the order their layers are given.
pub(crate) const KINDS: [GeometryType; 3] = [GeometryType::Point, GeometryType::Polyline, GeometryType::Polygon];

/// Shared progress of one read by type ([`FeatureSource::visit_every_kind`]): how many features
/// mixed geometry types, whether the read budget itself refused space, and whether that refusal
/// happened while paying for a feature's other geometry types. A server read also records
/// whether stopping the statement failed.
#[doc(hidden)]
#[derive(Default)]
pub struct SplitProgress {
    mixed: Cell<usize>,
    budget_refused: Cell<bool>,
    split_refused: Cell<bool>,
    stop_failed: Cell<bool>,
    need: Cell<Option<super::Need>>,
}

impl SplitProgress {
    /// Adds `count` features that produced rows for additional geometry types.
    #[doc(hidden)]
    pub fn add_mixed(&self, count: usize) {
        self.mixed.set(self.mixed.get().saturating_add(count));
    }

    /// How many features have produced rows for additional geometry types so far.
    pub(crate) fn mixed(&self) -> usize {
        self.mixed.get()
    }

    /// Records that the read budget itself refused space.
    pub(crate) fn note_budget_refusal(&self) {
        self.budget_refused.set(true);
    }

    /// What the read refused for its budget would need, kept for the refusal said in its stead.
    pub(crate) fn note_need(&self, need: super::Need) {
        self.need.set(Some(need));
    }

    /// Whether the read budget refused space during this read.
    pub(crate) fn budget_refused(&self) -> bool {
        self.budget_refused.get()
    }

    /// Records a budget refusal caused by the extra cost of splitting a feature's other types.
    /// Cancellation and non-budget errors (such as allocation failures) are left untouched so
    /// [`read_split`] reports them directly instead of falling back to another read.
    pub(crate) fn note_split_refusal(&self, error: &DataError) {
        if !matches!(error, DataError::Cancelled) && self.budget_refused.get() {
            self.split_refused.set(true);
        }
    }

    /// Whether a budget refusal occurred while paying for a feature's other geometry types.
    pub(crate) fn split_refused(&self) -> bool {
        self.split_refused.get()
    }

    /// The server statement could not be stopped, so the reader drained its result.
    #[cfg(any(test, not(target_arch = "wasm32")))]
    pub(crate) fn note_stop_failed(&self) {
        self.stop_failed.set(true);
    }

    fn stop_failed(&self) -> bool {
        self.stop_failed.get()
    }
}

/// The name of the layer of `name`'s features of type `kind` ("parcels polygons").
pub fn layer_name(name: &str, kind: GeometryType) -> String {
    match kind {
        GeometryType::Point => format!("{name} points"),
        GeometryType::Polyline => format!("{name} lines"),
        GeometryType::Polygon => format!("{name} polygons"),
        GeometryType::None => name.to_string(),
    }
}

/// [`super::materialize`], but when a feature's geometry mixes types (a collection of a point and a
/// polygon) the dataset holds the features of one type, the commonest, and [`ReadReport::split`]
/// those of each other type, all named by [`layer_name`]. Such a feature is in each of its types'
/// datasets, with its id and attributes; each dataset is in source order. A feature without geometry
/// stays in the dataset given. A layer whose features each have one type is given whole, though the
/// types differ, as is one the source can't split ([`FeatureSource::visit_every_kind`]) or whose
/// split would pass the read budget: those keep the notice of the parts lost.
///
/// A source whose read loses no parts is read once, as [`super::materialize`] reads it. One that
/// does is read again, and the layers all come from that one read, so from the same state of the
/// source; a third read, as before, when the split doesn't fit. A database table
/// ([`FeatureSource::splits_in_one_read`]) is read by type at once, so it is read once with or
/// without collections, and again only when that read doesn't fit. If the server couldn't stop
/// the statement after a budget refusal, the refusal stands. Beside the dataset the split holds
/// only the rows that go to the other types.
pub fn materialize(src: &dyn FeatureSource) -> Result<(Dataset, ReadReport)> {
    if let Some(read) = src.materialize_collections()? {
        return Ok(read);
    }
    if src.splits_kinds() && src.splits_in_one_read() {
        // Only copies that don't fit leave the table to the ordinary read; its other errors are its own.
        return match read_split(src, true)? {
            Some(read) => Ok(read),
            None => super::materialize(src),
        };
    }
    let read = super::materialize(src)?;
    if !src.splits_kinds() || !read.1.messages.iter().any(|n| n.loss == Some(LossCode::DroppedGeometry)) {
        return Ok(read);
    }
    drop(read);
    match read_split(src, false) {
        Err(DataError::Cancelled) => Err(DataError::Cancelled),
        Ok(Some(read)) => Ok(read),
        // The ordinary read just succeeded: what the read by type refuses, it reads as before.
        Ok(None) | Err(_) => super::materialize(src),
    }
}

/// [`materialize`]'s read by type; `None` leaves the source to the ordinary read. A source read
/// this way first (`first`) has the rules of the ordinary chunked read it replaces
/// ([`super::read_chunks`]): no row cap, and a read past the budget is refused in the same words,
/// unless the copies for the other types are what passed it.
fn read_split(src: &dyn FeatureSource, first: bool) -> Result<Option<(Dataset, ReadReport)>> {
    // Held until the rows are moved, so a read starting meanwhile plans for what is left.
    let reserved = super::read_budget::reserve();
    let budget = usize::try_from(reserved.bytes()).unwrap_or(usize::MAX);
    let info = src.info();
    let progress = SplitProgress::default();
    // In the ordinary read's words, with what it needs when that is known.
    let refusal = || {
        let e = DataError::Format(super::whole_read_refusal(info, reserved.bytes(), reserved.cap()));
        match progress.need.get() {
            Some(need) => super::needing(e, need),
            None => e,
        }
    };
    // The split passed the budget: the ordinary read follows.
    let no_room = || {
        super::read_budget::note_split_refused(progress.need.get().and_then(super::Need::bytes));
        Ok(None)
    };
    if let Some(rows) = info.count.map(|n| n.saturating_mul(size_of::<Feature>() as u64)).filter(|&rows| rows > reserved.bytes()) {
        progress.note_need(super::Need::AtLeast(rows));
        return if first { Err(refusal()) } else { no_room() };
    }
    let too_large = || {
        progress.note_budget_refusal();
        DataError::Format(format!("{}: past the read budget", info.name))
    };
    let builder = crate::columns::ReadBuilder::new(&info.fields);
    let Some(read) = super::read_whole_rows(src, builder, budget, too_large, Some(&progress)) else { return Ok(None) };
    let (mut batch, held) = match read {
        Err(DataError::Cancelled) => return Err(DataError::Cancelled),
        // If the stop failed, the statement already drained. Never repeat it for a budget refusal.
        Err(_) if progress.stop_failed() && progress.budget_refused() => {
            return if first { Err(refusal()) } else { no_room() };
        }
        // Retry even for the first mixed feature's extra cost.
        Err(_) if progress.split_refused() => return no_room(),
        // Without copies held, the ordinary read holds as much and is refused too.
        Err(_) if progress.budget_refused() && first && progress.mixed() == 0 => return Err(refusal()),
        Err(_) if progress.budget_refused() => return no_room(),
        read => read?,
    };
    // The rows with their copies for the other types, within a whole read's cap.
    if !first && super::check_read_at_once_summary(info, &batch, held.len()).is_err() {
        return Ok(None);
    }
    if progress.mixed() == 0 {
        return super::materialize_batch(src, batch, Some(held), None).map(Some);
    }
    let mut ds = super::batch_dataset(src, Vec::new(), Some(held), None)?;
    let split = match split(&mut ds, budget)? {
        Ok(split) => split,
        Err(need) => {
            progress.note_need(super::Need::AtLeast(need));
            return no_room();
        }
    };
    batch.notes.push(mixed_note(progress.mixed()));
    let mut report = super::finish_batch(src, &ds, batch)?;
    if !src.says_unplaced_at_open() {
        for other in &split {
            let notes = other.kept_unplaced_notes().map_err(DataError::of_conversion)?;
            report.messages.extend(notes.into_iter().map(|n| n.prefixed(&other.name)));
        }
    }
    report.split = split;
    Ok(Some((ds, report)))
}

/// Moves the features of other types than `ds`'s commonest out of it, into a dataset for each, and
/// names them all by type. When their copies would take more than `budget` with the rows held, what
/// they would take, with `ds` as it was.
pub(crate) fn split(ds: &mut Dataset, budget: usize) -> Result<std::result::Result<Vec<Dataset>, u64>> {
    let width = ds.fields.len();
    let keep = crate::io::dominant_type(ds);
    // What keeping the other rows may take: which are kept, and their values, which a column held
    // compactly may hold one by one in the parts rebuilt.
    let mut held = ds.features.held_bytes().saturating_add(ds.features.len());
    let mut listed: [(GeometryType, Vec<usize>); 3] = KINDS.map(|kind| (kind, Vec::new()));
    let mut seen: [(GeometryType, bool); 3] = KINDS.map(|kind| (kind, false));
    for (i, row) in ds.features.rows().enumerate() {
        crate::progress::check()?;
        // A partly kept encoded column decodes its part's values before retaining only `keep`.
        held = held.saturating_add(value_bytes(row, width));
        let other = row.kind().filter(|kind| *kind != keep);
        if other.is_some() {
            // The copy, and its place in a list that may grow to twice its length.
            held = held.saturating_add(row_bytes(row, width)).saturating_add(2 * size_of::<usize>());
        }
        if let Some((_, seen)) = seen.iter_mut().find(|(k, _)| Some(*k) == other) {
            *seen = true;
        }
        // Past the budget the rest is only counted.
        if held <= budget
            && let Some(kind) = other
            && let Some((_, rows)) = listed.iter_mut().find(|(k, _)| *k == kind)
        {
            rows.push(i);
        }
    }
    // Each other type's dataset has a copy of the fields, beside the original's.
    let fields = ds.fields.iter().fold(block(width.saturating_mul(size_of::<crate::Field>())), |n, f| {
        n.saturating_add(block(f.name.len())).saturating_add(block(f.alias.as_ref().map_or(0, String::len)))
    });
    let copies = seen.iter().filter(|(_, seen)| *seen).count();
    held = held.saturating_add(fields.saturating_mul(copies.saturating_add(1)));
    if held > budget {
        return Ok(Err(held as u64));
    }
    let mut moved = Vec::new();
    for (kind, rows) in listed.into_iter().filter(|(_, rows)| !rows.is_empty()) {
        let features = ds.features.subset_keeping_ids(&rows, |_| crate::progress::check()).map_err(DataError::from)?;
        moved.push((kind, features));
    }
    ds.features.retain_rows(|r| r.kind().is_none_or(|kind| kind == keep));
    // Each dataset's rows replace these: the fields and what is known of the source are copied.
    let kept = std::mem::take(&mut ds.features);
    let name = std::mem::take(&mut ds.name);
    let mut split: Vec<_> = moved
        .into_iter()
        .map(|(kind, features)| Dataset { name: layer_name(&name, kind), geometry_type: kind, features, ..ds.clone() })
        .collect();
    ds.features = kept;
    // The heights may all be another type's.
    for ds in std::iter::once(&mut *ds).chain(&mut split) {
        let vertical = ds.crs_block.take();
        ds.record_vertical(vertical);
    }
    ds.name = layer_name(&name, keep);
    ds.geometry_type = keep;
    Ok(Ok(split))
}

/// The most one row's `width` values hold when an encoded column is unpacked into dense storage.
fn value_bytes(row: crate::RowRef<'_>, width: usize) -> usize {
    (0..row.values().len()).fold(width.saturating_mul(size_of::<Value>()), |n, i| n.saturating_add(row.heap_bytes(i, &block)))
}

/// The most a copy of `row`, of `width` values, holds in columns.
fn row_bytes(row: crate::RowRef<'_>, width: usize) -> usize {
    value_bytes(row, width)
        .saturating_add(size_of::<u64>() + size_of::<Option<crate::Shape>>())
        .saturating_add(row.geometry().map_or(0, |g| g.heap_bytes(&block)))
        .saturating_add(row.zm().map_or(0, |zm| zm.stored_bytes(&block)))
}

/// What is said of the `features` whose geometry mixed types, each now in several layers: nothing
/// is lost.
pub(crate) fn mixed_note(features: usize) -> Note {
    Note::plain(if features == 1 {
        "1 feature has more than one geometry type, so each type has a layer of its own, with the feature's attributes in each".to_string()
    } else {
        format!(
            "{features} features have more than one geometry type, so each type has a layer of its own, with the features' attributes in each"
        )
    })
}

/// What the values of the feature `row` hold on the heap.
fn attr_bytes(row: &Feature) -> usize {
    row.attrs.iter().fold(block(row.attrs.capacity().saturating_mul(size_of::<Value>())), |n, v| n.saturating_add(v.heap_bytes(&block)))
}

/// What the feature `row` holds on the heap: its values and its geometry, with its heights and
/// measures.
pub(crate) fn feature_bytes(row: &Feature) -> usize {
    attr_bytes(row).saturating_add(row.geometry.heap_bytes(&block)).saturating_add(row.zm().map_or(0, |zm| zm.stored_bytes(&block)))
}

/// Checks the retained WKB of a server row and its first decode before reading its geometry,
/// bounding the decode from the WKB header and slice length when plenty of workspace remains and
/// falling back to the exact [`crate::wkb::decode_workspace`] scan near the budget.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn check_server_wkb(rows: &ReadRows<'_>, body: Option<&[u8]>) -> Result<usize> {
    if let Some(body) = body.filter(|_| rows.is_whole()) {
        let held = block(body.len());
        let workspace = match rows.workspace_left() {
            // Read a second time for its heights and measures.
            _ if crate::wkb::has_zm(body) => crate::wkb::shape_workspace(body),
            Some(left) => {
                if held > left {
                    rows.check_workspace(held)?;
                }
                crate::wkb::decode_workspace_within(body, left.saturating_sub(held))
            }
            None => crate::wkb::decode_workspace(body),
        };
        rows.check_workspace(held.saturating_add(workspace))?;
        return Ok(held);
    }
    Ok(0)
}

/// Gives `rows` the feature `row`, read from the WKB `body` with only some of its parts kept when
/// `part` is set; a sink that takes every type ([`FeatureSource::visit_every_kind`]) gets a row for
/// each other type first. `decoder` is what the reader holds beside the row. With `zm`, those rows
/// have the heights and measures `body` gives them, as `row` does. Returns whether the feature lost
/// parts no row has.
pub(crate) fn push(rows: &mut ReadRows<'_>, row: Feature, part: bool, body: Option<&[u8]>, decoder: usize, zm: bool) -> Result<bool> {
    let mut lost = part;
    if part && let (Some(progress), Some(body), Some(kept)) = (rows.split(), body, row.geometry.as_ref()) {
        let (attrs, held) = (attr_bytes(&row), decoder.saturating_add(feature_bytes(&row)));
        // Its members decoded again, then gathered by type.
        let workspace = if zm { crate::wkb::shape_workspace(body) } else { crate::wkb::decode_workspace(body) };
        if let Err(error) = rows.check_workspace(held.saturating_add(workspace.saturating_mul(2))) {
            progress.note_split_refusal(&error);
            return Err(error);
        }
        if let Some((others, left_out)) = crate::wkb::other_kinds(body, kept, zm)? {
            lost = left_out;
            progress.add_mixed(usize::from(!others.is_empty()));
            let held = others.iter().fold(held, |n, g| n.saturating_add(g.heap_bytes(&block)));
            for shape in others {
                if let Err(error) = rows.check_workspace(held.saturating_add(attrs)) {
                    progress.note_split_refusal(&error);
                    return Err(error);
                }
                if let Err(error) = rows.push(Feature::with_shape(row.id, Some(shape), row.attrs.clone()), || held) {
                    progress.note_split_refusal(&error);
                    return Err(error);
                }
            }
        }
    }
    rows.push(row, || decoder)?;
    Ok(lost)
}

/// What a traversal into `rows` says of the `features` that lost parts: [`super::part_kept_note`],
/// or, when the other types were given too, only those with parts that can't be read.
pub(crate) fn lost_note(rows: &ReadRows<'_>, features: usize) -> Option<Note> {
    if rows.split().is_none_or(|progress| progress.mixed() == 0) {
        return super::part_kept_note(features);
    }
    let what = match features {
        0 => return None,
        1 => "1 feature lost parts of its geometry".to_string(),
        n => format!("{n} features lost parts of their geometry"),
    };
    Some(Note::loss(LossCode::DroppedGeometry, format!("{what}: only the parts and holes that can be read are kept")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Coord, Geometry};

    /// A row copied out of a mixed part is charged for the heights copied with it.
    #[test]
    fn a_copied_rows_estimate_counts_its_heights() {
        use crate::{Shape, Zm};
        let point = Geometry::Point(Coord::new(1.0, 2.0));
        let tall = Shape::with_zm(point.clone(), Zm::new(Some(vec![3.0]), None).unwrap()).ok();
        let (tall, flat) = (Feature::with_shape(1, tall, Vec::new()), Feature::new(1, Some(point), Vec::new()));
        // One allocation for the entry: the geometry and its values.
        let entry = block(size_of::<Geometry>() + size_of::<Zm>());
        assert_eq!(super::row_bytes(tall.as_row(), 0), super::row_bytes(flat.as_row(), 0) + entry);
    }

    /// A database row holding a collection gives a whole read a row of each type, with its id and
    /// attributes, and says no loss; a read a view at a time keeps its first type and says the loss.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_server_collection_row_gives_a_whole_read_each_type() {
        use super::super::chunk_memory::Chunker;
        let at = |x: f64| Coord::new(x, 0.0);
        let mut body = vec![1u8];
        body.extend(7u32.to_le_bytes());
        body.extend(2u32.to_le_bytes());
        body.extend(crate::wkb::encode(&Geometry::Point(at(1.0))));
        body.extend(crate::wkb::encode(&Geometry::Line(vec![vec![at(0.0), at(1.0)]])));
        let (geometry, part) = crate::wkb::decode_parts(&body).unwrap();
        assert!(part);
        let row = Feature::new(7, Some(geometry), vec![Value::Int(3)]);

        let (progress, mut whole) = (SplitProgress::default(), Vec::new());
        let check = |_: usize| -> Result<()> { Ok(()) };
        let left = || usize::MAX;
        let mut visit = |f: Feature, _: usize| -> Result<()> {
            whole.push(f);
            Ok(())
        };
        let mut sink = ReadRows::Whole { check_workspace: &check, workspace_left: Some(&left), visit: &mut visit, split: Some(&progress) };
        let held = check_server_wkb(&sink, Some(&body)).unwrap();
        assert!(!push(&mut sink, row.clone(), part, Some(&body), held, true).unwrap());
        assert!(lost_note(&sink, 0).is_none());
        drop(sink);
        assert_eq!(progress.mixed(), 1);
        let mut kinds: Vec<_> = whole.iter().map(|f| f.geometry.as_ref().map(Geometry::kind)).collect();
        kinds.sort_by_key(|k| format!("{k:?}"));
        assert_eq!(kinds, [Some(GeometryType::Point), Some(GeometryType::Polyline)]);
        assert!(whole.iter().all(|f| f.id == 7 && f.attrs == [Value::Int(3)]));

        let mut chunked = Vec::new();
        let mut take = |rows: Vec<Feature>| -> Result<()> {
            chunked.extend(rows);
            Ok(())
        };
        let mut sink = ReadRows::Chunks(Chunker::new(1 << 20, &mut take).unwrap());
        assert!(push(&mut sink, row, part, Some(&body), 0, true).unwrap());
        sink.finish().unwrap();
        assert_eq!(lost_note(&sink, 1).and_then(|n| n.loss), Some(LossCode::DroppedGeometry));
        drop(sink);
        assert_eq!(chunked.len(), 1);
    }

    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    /// How [`Failing::visit_every_kind`] fails: a driver error, a redacted split-budget refusal,
    /// or a non-budget allocation error while pushing a feature's other geometry types.
    #[derive(Clone, Copy)]
    enum FailureMode {
        DriverError,
        SplitBudgetRefusedRedacted { mixed: usize, stop_failed: bool },
        SplitAllocFailed,
        BudgetRefused,
    }

    /// A source that loses parts in its ordinary read and fails its read by type: `one_read` reads
    /// by type first, as a database table does. Counts both reads.
    struct Failing {
        info: super::super::SourceInfo,
        one_read: bool,
        reads: AtomicUsize,
        by_type: AtomicUsize,
        mode: FailureMode,
    }

    impl Failing {
        fn new(one_read: bool) -> Failing {
            let info = super::super::SourceInfo {
                name: "t".into(),
                format: "test",
                geometry_type: GeometryType::Point,
                fields: Vec::new(),
                extent: rustgis_geom::Extent::EMPTY,
                count: Some(1),
                crs: "EPSG:4326".into(),
                indexed: false,
                notes: Default::default(),
                zm_dropped: false,
                crs_block: None,
            };
            Failing { info, one_read, reads: AtomicUsize::new(0), by_type: AtomicUsize::new(0), mode: FailureMode::DriverError }
        }
    }

    impl FeatureSource for Failing {
        fn info(&self) -> &super::super::SourceInfo {
            &self.info
        }

        fn read(&self, _: &super::super::Request) -> Result<super::super::Batch> {
            self.reads.fetch_add(1, Relaxed);
            let mut batch = super::super::Batch { complete: true, matched: 1, ..Default::default() };
            batch.features.push(Feature::new(1, Some(Geometry::Point(Coord::new(1.0, 2.0))), Vec::new()));
            batch.notes.extend(super::super::part_kept_note(1));
            Ok(batch)
        }

        fn splits_kinds(&self) -> bool {
            true
        }

        fn splits_in_one_read(&self) -> bool {
            self.one_read
        }

        fn visit_every_kind(
            &self,
            check_workspace: &dyn Fn(usize) -> Result<()>,
            _workspace_left: &dyn Fn() -> usize,
            split: &SplitProgress,
            _visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
        ) -> Option<Result<super::super::Batch>> {
            self.by_type.fetch_add(1, Relaxed);
            match self.mode {
                FailureMode::DriverError => Some(Err(DataError::Format("t: the connection dropped".into()))),
                FailureMode::SplitBudgetRefusedRedacted { mixed, stop_failed } => {
                    // Simulate a budget refusal during split followed by driver credential redaction
                    // that completely alters the error text.
                    split.add_mixed(mixed);
                    let _ = check_workspace(usize::MAX);
                    let err = DataError::Format("t: [redacted]".into());
                    split.note_split_refusal(&err);
                    if stop_failed {
                        split.note_stop_failed();
                    }
                    Some(Err(err))
                }
                FailureMode::BudgetRefused => Some(check_workspace(1 << 40).map(|()| super::super::Batch::default())),
                FailureMode::SplitAllocFailed => {
                    let at = |x: f64| Coord::new(x, 0.0);
                    let mut body = vec![1u8];
                    body.extend(7u32.to_le_bytes());
                    body.extend(2u32.to_le_bytes());
                    body.extend(crate::wkb::encode(&Geometry::Point(at(1.0))));
                    body.extend(crate::wkb::encode(&Geometry::Line(vec![vec![at(0.0), at(1.0)]])));
                    let (geometry, part) = crate::wkb::decode_parts(&body).unwrap();
                    let row = Feature::new(1, Some(geometry), Vec::new());
                    let mut failing_visit =
                        |_f: Feature, _d: usize| -> Result<()> { Err(DataError::Format("not enough memory to grow column".into())) };
                    let mut sink = ReadRows::Whole { check_workspace, workspace_left: None, visit: &mut failing_visit, split: Some(split) };
                    Some(push(&mut sink, row, part, Some(&body), 0, true).map(|_| super::super::Batch::default()))
                }
            }
        }
    }

    /// A file whose read by type fails after its ordinary read worked still loads, with the notice
    /// of the parts lost. A database table is read by type only, so its error is said, not retried.
    #[test]
    fn a_failed_read_by_type_falls_back_for_a_file_and_is_said_for_a_table() {
        let file = Failing::new(false);
        let (ds, report) = materialize(&file).unwrap();
        assert_eq!(ds.features.len(), 1);
        assert!(report.messages.iter().any(|n| n.loss == Some(LossCode::DroppedGeometry)));
        assert!(file.reads.load(Relaxed) >= 2, "read again after the read by type failed");
        assert_eq!(file.by_type.load(Relaxed), 1);

        let table = Failing::new(true);
        let error = materialize(&table).unwrap_err().to_string();
        assert!(error.contains("the connection dropped"), "{error}");
        assert_eq!((table.reads.load(Relaxed), table.by_type.load(Relaxed)), (0, 1));
    }

    /// A table whose first collection's other types don't fit is read the ordinary way, with the
    /// notice of the parts lost, rather than refused: only the read by type pays for them, and the
    /// fallback survives driver redaction or decoration of callback error text.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_table_whose_first_collection_does_not_fit_by_type_loads_its_first_type() {
        let at = |x: f64| Coord::new(x, 0.0);
        let mut body = vec![1u8];
        body.extend(7u32.to_le_bytes());
        body.extend(2u32.to_le_bytes());
        body.extend(crate::wkb::encode(&Geometry::Point(at(1.0))));
        body.extend(crate::wkb::encode(&Geometry::Line(vec![vec![at(0.0), at(1.0)]])));
        let (geometry, part) = crate::wkb::decode_parts(&body).unwrap();
        let row = Feature::new(1, Some(geometry), Vec::new());
        let (progress, first) = (SplitProgress::default(), crate::wkb::decode_workspace(&body) + block(body.len()));
        // Room for the row's own decode, not for its other types.
        let check = |n: usize| -> Result<()> {
            if n > first {
                progress.note_budget_refusal();
                Err(DataError::Format("t: past the read budget".into()))
            } else {
                Ok(())
            }
        };
        let left = || first;
        let mut visit = |_: Feature, _: usize| -> Result<()> { Ok(()) };
        let mut sink = ReadRows::Whole { check_workspace: &check, workspace_left: Some(&left), visit: &mut visit, split: Some(&progress) };
        let held = check_server_wkb(&sink, Some(&body)).unwrap();
        assert!(push(&mut sink, row, part, Some(&body), held, true).is_err());
        assert!(progress.split_refused());
        assert_eq!(progress.mixed(), 0);

        let mut table = Failing::new(true);
        table.mode = FailureMode::SplitBudgetRefusedRedacted { mixed: 0, stop_failed: false };
        let (ds, report) = materialize(&table).unwrap();
        assert_eq!(ds.features.len(), 1);
        assert!(report.messages.iter().any(|n| n.loss == Some(LossCode::DroppedGeometry)));
        assert_eq!((table.reads.load(Relaxed), table.by_type.load(Relaxed)), (1, 1));
        // Beside other layers of an add, that the split was refused is told apart (#6242).
        let beside = |table: &Failing| {
            crate::source::read_budget::with_bytes_for_test(1 << 30, || {
                crate::source::read_budget::Allowance::now().read(1, || materialize(table).unwrap()).1
            })
        };
        assert!(beside(&table).split);
        // So it is after an ordinary read, when the server couldn't stop the statement; not when the
        // read by type fails for another reason.
        let mut file = Failing::new(false);
        file.mode = FailureMode::SplitBudgetRefusedRedacted { mixed: 1, stop_failed: true };
        assert!(beside(&file).split);
        file.mode = FailureMode::DriverError;
        assert!(!beside(&file).split);
    }

    /// A refusal before the first mixed feature is counted must not repeat a drained statement.
    #[test]
    fn a_failed_stop_on_the_first_split_refusal_does_not_repeat_the_query() {
        let mut table = Failing::new(true);
        table.mode = FailureMode::SplitBudgetRefusedRedacted { mixed: 0, stop_failed: true };
        let error = materialize(&table).unwrap_err().to_string();
        assert!(error.contains("the whole-read budget"), "{error}");
        assert_eq!((table.reads.load(Relaxed), table.by_type.load(Relaxed)), (0, 1));
    }

    /// A table read by type first and refused for the budget says what it needs, as the ordinary
    /// read would: by its count before it is read, or by what the refused read asked for.
    #[test]
    fn a_table_refused_by_type_says_what_it_needs() {
        let mut table = Failing::new(true);
        table.mode = FailureMode::BudgetRefused;
        let error = materialize(&table).unwrap_err().to_string();
        assert!(error.contains("the whole-read budget") && error.contains(" Read whole, it needs at least 1048"), "{error}");
        let mut many = Failing::new(true);
        many.info.count = Some(u64::MAX);
        let error = materialize(&many).unwrap_err().to_string();
        assert!(error.contains(" Read whole, it needs at least "), "{error}");
        assert_eq!(many.by_type.load(Relaxed), 0);
    }

    /// Once a mixed feature has been counted, a retry still requires a successful stop.
    #[test]
    fn a_failed_stop_after_a_mixed_feature_does_not_repeat_the_query() {
        let mut table = Failing::new(true);
        table.mode = FailureMode::SplitBudgetRefusedRedacted { mixed: 1, stop_failed: true };
        let result = materialize(&table);
        assert_eq!((table.reads.load(Relaxed), table.by_type.load(Relaxed)), (0, 1));
        let error = result.unwrap_err().to_string();
        assert!(error.contains("the whole-read budget"), "{error}");

        let mut stopped = Failing::new(true);
        stopped.mode = FailureMode::SplitBudgetRefusedRedacted { mixed: 1, stop_failed: false };
        let (_, report) = materialize(&stopped).unwrap();
        assert!(report.messages.iter().any(|n| n.loss == Some(LossCode::DroppedGeometry)));
        assert_eq!((stopped.reads.load(Relaxed), stopped.by_type.load(Relaxed)), (1, 1));
    }

    /// A non-budget allocation failure while pushing a collection's other types is reported
    /// directly for a database table rather than being treated as a split budget refusal and
    /// triggering a second full read.
    #[test]
    fn a_non_budget_allocation_error_in_split_is_not_retried_for_a_table() {
        let mut table = Failing::new(true);
        table.mode = FailureMode::SplitAllocFailed;
        let error = materialize(&table).unwrap_err().to_string();
        assert!(error.contains("not enough memory to grow column"), "{error}");
        assert_eq!((table.reads.load(Relaxed), table.by_type.load(Relaxed)), (0, 1));
    }

    /// Server WKB admission fast-paths via the header-and-length bound when workspace is ample,
    /// falls back to the exact scan near the budget so fitting rows are never falsely refused, and
    /// refuses rows whose exact workspace exceeds the budget.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn check_server_wkb_fast_paths_and_uses_exact_scan_near_budget() {
        let at = |x: f64| Coord::new(x, 0.0);
        let body = crate::wkb::encode(&Geometry::Polygon(vec![vec![vec![at(0.0), at(1.0), at(1.0), at(0.0)]]]));
        let held = block(body.len());
        let exact = crate::wkb::decode_workspace(&body);
        let bound = crate::wkb::decode_workspace_bound(&body);
        assert!(bound > exact);

        let run = |budget: usize| -> Result<(usize, usize)> {
            let checked = Cell::new(0);
            let check = |n: usize| -> Result<()> {
                checked.set(n);
                if n > budget { Err(DataError::Format("past budget".into())) } else { Ok(()) }
            };
            let left = || budget;
            let mut visit = |_: Feature, _: usize| -> Result<()> { Ok(()) };
            let sink = ReadRows::Whole { check_workspace: &check, workspace_left: Some(&left), visit: &mut visit, split: None };
            let row_held = check_server_wkb(&sink, Some(&body))?;
            Ok((row_held, checked.get()))
        };

        // Ample budget uses the O(1) bound without scanning.
        assert_eq!(run(held + bound).unwrap(), (held, held + bound));
        // Tight budget between exact and bound falls back to exact and still admits the row.
        assert_eq!(run(held + exact).unwrap(), (held, held + exact));
        // Below exact refuses cleanly.
        assert!(run(held + exact - 1).is_err());
    }

    /// Rows whose copies don't fit the budget stay where they are.
    #[test]
    fn a_split_past_the_budget_leaves_the_dataset_as_it_was() {
        let at = |x: f64| Coord::new(x, 0.0);
        let mut ds = Dataset::new("c", GeometryType::Point, vec![crate::Field::new("a", crate::FieldType::Text)]);
        for g in [Geometry::Point(at(1.0)), Geometry::Line(vec![vec![at(0.0), at(1.0)]]), Geometry::Point(at(2.0))] {
            ds.push(Some(g), Vec::new());
        }
        let held = ds.features.held_bytes();
        let need = split(&mut ds, held).unwrap().unwrap_err();
        assert_eq!((ds.name.as_str(), ds.features.len()), ("c", 3));
        // All it takes is counted, however soon the budget is passed.
        assert_eq!(split(&mut ds, 0).unwrap().unwrap_err(), need);
        assert_eq!(split(&mut ds, need as usize - 1).unwrap().unwrap_err(), need);
        let lines = split(&mut ds, need as usize).unwrap().unwrap();
        assert_eq!((ds.name.as_str(), ds.features.len(), lines.len()), ("c points", 2, 1));
        assert_eq!((lines[0].name.as_str(), lines[0].features.rows().map(|r| r.id()).collect::<Vec<_>>()), ("c lines", vec![2]));
    }

    /// Unpacking a partly kept dictionary-encoded column into dense text is counted against the
    /// budget before splitting, so repeated long text falls back cleanly instead of overrunning it.
    #[test]
    fn a_split_counts_decoded_text_of_encoded_kept_rows() {
        let fields = vec![crate::Field::new("note", crate::FieldType::Text)];
        let mut builder = crate::columns::ReadBuilder::new(&fields);
        let at = |x: f64| Coord::new(x, 0.0);
        let text = "x".repeat(1024);
        for i in 0..64 {
            let g = if i == 0 { Geometry::Line(vec![vec![at(0.0), at(1.0)]]) } else { Geometry::Point(at(i as f64)) };
            builder
                .push(i as u64 + 1, Some(crate::Shape::flat(g)), vec![Value::Text(text.clone())], usize::MAX, || {
                    DataError::Format("too large".into())
                })
                .unwrap();
        }
        let mut ds = Dataset::new("c", GeometryType::Point, fields);
        ds.features = builder.finish();
        let held = ds.features.held_bytes();
        assert!(held < 32 * 1024, "expected encoded storage, got {held}");
        let budget = held + 16 * 1024;
        assert!(split(&mut ds, budget).unwrap().is_err());
        assert_eq!((ds.name.as_str(), ds.features.len()), ("c", 64));
        let lines = split(&mut ds, usize::MAX).unwrap().unwrap();
        assert_eq!((ds.name.as_str(), ds.features.len(), lines.len()), ("c points", 63, 1));
        assert_eq!((lines[0].name.as_str(), lines[0].features.len()), ("c lines", 1));
    }
}
