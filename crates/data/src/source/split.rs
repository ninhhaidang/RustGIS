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
/// source; a third read, as before, when the split doesn't fit. Beside the dataset the split holds
/// only the rows that go to the other types.
pub fn materialize(src: &dyn FeatureSource) -> Result<(Dataset, ReadReport)> {
    if let Some(read) = src.materialize_collections()? {
        return Ok(read);
    }
    let read = super::materialize(src)?;
    if !src.splits_kinds() || !read.1.messages.iter().any(|n| n.loss == Some(LossCode::DroppedGeometry)) {
        return Ok(read);
    }
    drop(read);
    match read_split(src) {
        Err(DataError::Cancelled) => Err(DataError::Cancelled),
        Ok(Some(read)) => Ok(read),
        // What the ordinary read refuses too, it says in its own words.
        Ok(None) | Err(_) => super::materialize(src),
    }
}

/// [`materialize`]'s read by type; `None`, as an error, leaves the source to the ordinary read.
fn read_split(src: &dyn FeatureSource) -> Result<Option<(Dataset, ReadReport)>> {
    // Held until the rows are moved, so a read starting meanwhile plans for what is left.
    let reserved = super::read_budget::reserve();
    let budget = usize::try_from(reserved.bytes()).unwrap_or(usize::MAX);
    let info = src.info();
    if info.count.is_some_and(|n| n.saturating_mul(size_of::<Feature>() as u64) > reserved.bytes()) {
        return Ok(None);
    }
    let mixed = Cell::new(0);
    let too_large = || DataError::Format(format!("{}: past the read budget", info.name));
    let builder = crate::columns::ReadBuilder::new(&info.fields);
    let Some(read) = super::read_whole_rows(src, builder, budget, too_large, Some(&mixed)) else { return Ok(None) };
    let (mut batch, held) = read?;
    // The rows with their copies for the other types, within a whole read's cap.
    super::check_read_at_once_summary(info, &batch, held.len())?;
    if mixed.get() == 0 {
        return super::materialize_batch(src, batch, Some(held)).map(Some);
    }
    let mut ds = super::batch_dataset(src, Vec::new(), Some(held))?;
    let Some(split) = split(&mut ds, budget)? else { return Ok(None) };
    batch.notes.push(mixed_note(mixed.get()));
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
/// names them all by type. `None`, with `ds` as it was, when their copies would take more than
/// `budget` with the rows held.
pub(crate) fn split(ds: &mut Dataset, budget: usize) -> Result<Option<Vec<Dataset>>> {
    let width = ds.fields.len();
    let keep = crate::io::dominant_type(ds);
    // What keeping the other rows may take: which are kept, and their values, which a column held
    // compactly may hold one by one in the parts rebuilt.
    let mut held = ds.features.held_bytes().saturating_add(ds.features.len());
    let mut listed: [(GeometryType, Vec<usize>); 3] = KINDS.map(|kind| (kind, Vec::new()));
    for (i, row) in ds.features.rows().enumerate() {
        crate::progress::check()?;
        // A partly kept encoded column decodes its part's values before retaining only `keep`.
        held = held.saturating_add(value_bytes(row, width));
        let other = row.geometry().map(crate::Geometry::kind).filter(|kind| *kind != keep);
        if other.is_some() {
            // The copy, and its place in a list that may grow to twice its length.
            held = held.saturating_add(row_bytes(row, width)).saturating_add(2 * size_of::<usize>());
        }
        if held > budget {
            return Ok(None);
        }
        if let Some(kind) = other
            && let Some((_, rows)) = listed.iter_mut().find(|(k, _)| *k == kind)
        {
            rows.push(i);
        }
    }
    // Each other type's dataset has a copy of the fields, beside the original's.
    let fields = ds.fields.iter().fold(block(width.saturating_mul(size_of::<crate::Field>())), |n, f| {
        n.saturating_add(block(f.name.len())).saturating_add(block(f.alias.as_ref().map_or(0, String::len)))
    });
    let copies = listed.iter().filter(|(_, rows)| !rows.is_empty()).count();
    if held.saturating_add(fields.saturating_mul(copies.saturating_add(1))) > budget {
        return Ok(None);
    }
    let mut moved = Vec::new();
    for (kind, rows) in listed.into_iter().filter(|(_, rows)| !rows.is_empty()) {
        let mut features = ds.features.subset(&rows, |_| crate::progress::check())?;
        for (at, id) in rows.iter().filter_map(|&r| ds.features.row(r)).map(|r| r.id()).enumerate() {
            features.set_id(at, id);
        }
        moved.push((kind, features));
    }
    ds.features.retain_rows(|r| r.geometry().is_none_or(|g| g.kind() == keep));
    // Each dataset's rows replace these: the fields and what is known of the source are copied.
    let kept = std::mem::take(&mut ds.features);
    let name = std::mem::take(&mut ds.name);
    let split = moved
        .into_iter()
        .map(|(kind, features)| Dataset { name: layer_name(&name, kind), geometry_type: kind, features, ..ds.clone() })
        .collect();
    ds.features = kept;
    ds.name = layer_name(&name, keep);
    ds.geometry_type = keep;
    Ok(Some(split))
}

/// The most one row's `width` values hold when an encoded column is unpacked into dense storage.
fn value_bytes(row: crate::RowRef<'_>, width: usize) -> usize {
    (0..row.values().len())
        .filter_map(|i| row.stored_value(i))
        .fold(width.saturating_mul(size_of::<Value>()), |n, v| n.saturating_add(v.heap_bytes(&block)))
}

/// The most a copy of `row`, of `width` values, holds in columns.
fn row_bytes(row: crate::RowRef<'_>, width: usize) -> usize {
    value_bytes(row, width)
        .saturating_add(size_of::<u64>() + size_of::<Option<crate::Geometry>>())
        .saturating_add(row.geometry().map_or(0, |g| g.heap_bytes(&block)))
}

/// What is said of the `features` whose geometry mixed types, each now in several layers: nothing
/// is lost.
pub(crate) fn mixed_note(features: usize) -> Note {
    Note::plain(if features == 1 {
        "1 feature mixes points, lines or polygons, so each type has a layer of its own, with the feature's attributes in each".to_string()
    } else {
        format!(
            "{features} features mix points, lines or polygons, so each type has a layer of its own, with the features' attributes in each"
        )
    })
}

/// What the values of the feature `row` hold on the heap.
fn attr_bytes(row: &Feature) -> usize {
    row.attrs.iter().fold(block(row.attrs.capacity().saturating_mul(size_of::<Value>())), |n, v| n.saturating_add(v.heap_bytes(&block)))
}

/// What the feature `row` holds on the heap: its values and its geometry.
pub(crate) fn feature_bytes(row: &Feature) -> usize {
    attr_bytes(row).saturating_add(row.geometry.heap_bytes(&block))
}

/// Gives `rows` the feature `row`, read from the WKB `body` with only some of its parts kept when
/// `part` is set; a sink that takes every type ([`FeatureSource::visit_every_kind`]) gets a row for
/// each other type first. `decoder` is what the reader holds beside the row. Returns whether the
/// feature lost parts no row has.
pub(crate) fn push(rows: &mut ReadRows<'_>, row: Feature, part: bool, body: Option<&[u8]>, decoder: usize) -> Result<bool> {
    let mut lost = part;
    if part && let (Some(mixed), Some(body), Some(kept)) = (rows.mixed(), body, row.geometry.as_ref()) {
        let (attrs, held) = (attr_bytes(&row), decoder.saturating_add(feature_bytes(&row)));
        // Its members decoded again, then gathered by type.
        rows.check_workspace(held.saturating_add(crate::wkb::decode_workspace(body).saturating_mul(2)))?;
        if let Some((others, left_out)) = crate::wkb::other_kinds(body, kept) {
            lost = left_out;
            mixed.set(mixed.get() + usize::from(!others.is_empty()));
            let held = others.iter().fold(held, |n, g| n.saturating_add(g.heap_bytes(&block)));
            for geometry in others {
                rows.check_workspace(held.saturating_add(attrs))?;
                rows.push(Feature { id: row.id, geometry: Some(geometry), attrs: row.attrs.clone() }, || held)?;
            }
        }
    }
    rows.push(row, || decoder)?;
    Ok(lost)
}

/// What a traversal into `rows` says of the `features` that lost parts: [`super::part_kept_note`],
/// or, when the other types were given too, only those with parts that can't be read.
pub(crate) fn lost_note(rows: &ReadRows<'_>, features: usize) -> Option<Note> {
    if rows.mixed().is_none_or(|mixed| mixed.get() == 0) {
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

    /// Rows whose copies don't fit the budget stay where they are.
    #[test]
    fn a_split_past_the_budget_leaves_the_dataset_as_it_was() {
        let at = |x: f64| Coord::new(x, 0.0);
        let mut ds = Dataset::new("c", GeometryType::Point, Vec::new());
        for g in [Geometry::Point(at(1.0)), Geometry::Line(vec![vec![at(0.0), at(1.0)]]), Geometry::Point(at(2.0))] {
            ds.push(Some(g), Vec::new());
        }
        let held = ds.features.held_bytes();
        assert!(split(&mut ds, held).unwrap().is_none());
        assert_eq!((ds.name.as_str(), ds.features.len()), ("c", 3));
        let lines = split(&mut ds, usize::MAX).unwrap().unwrap();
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
                .push(i as u64 + 1, Some(g), vec![Value::Text(text.clone())], usize::MAX, || DataError::Format("too large".into()))
                .unwrap();
        }
        let mut ds = Dataset::new("c", GeometryType::Point, fields);
        ds.features = builder.finish();
        let held = ds.features.held_bytes();
        assert!(held < 32 * 1024, "expected encoded storage, got {held}");
        let budget = held + 16 * 1024;
        assert!(split(&mut ds, budget).unwrap().is_none());
        assert_eq!((ds.name.as_str(), ds.features.len()), ("c", 64));
        let lines = split(&mut ds, usize::MAX).unwrap().unwrap();
        assert_eq!((ds.name.as_str(), ds.features.len(), lines.len()), ("c points", 63, 1));
        assert_eq!((lines[0].name.as_str(), lines[0].features.len()), ("c lines", 1));
    }
}
