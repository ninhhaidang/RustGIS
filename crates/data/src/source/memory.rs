//! Allocation accounting and bounded sampling for disposable view windows. Full reads are unchanged.
use crate::{Feature, Geometry, Value};
use std::mem::size_of;

/// Allocated vector storage owned by a geometry, excluding the enum in its containing array.
pub fn geometry_bytes(g: &Geometry) -> usize {
    let ring = |r: &Vec<crate::Coord>| r.capacity().saturating_mul(size_of::<crate::Coord>());
    let parts = |p: &Vec<Vec<crate::Coord>>| {
        p.iter().fold(p.capacity().saturating_mul(size_of::<Vec<crate::Coord>>()), |n, r| n.saturating_add(ring(r)))
    };
    match g {
        Geometry::Point(_) => 0,
        Geometry::MultiPoint(p) => ring(p),
        Geometry::Line(p) => parts(p),
        Geometry::Polygon(p) => {
            p.iter().fold(p.capacity().saturating_mul(size_of::<Vec<Vec<crate::Coord>>>()), |n, r| n.saturating_add(parts(r)))
        }
    }
}

/// The allocation held by a projected geometry array and its nested buffers.
pub fn geometry_column_bytes(geometries: &Vec<Option<Geometry>>) -> usize {
    crate::columns::measured(geometries, &crate::memory::allocation_block)
}

/// Heap storage owned by a row, including unused capacity and attribute strings.
pub fn feature_bytes(f: &Feature) -> usize {
    let attrs = f.attrs.iter().fold(f.attrs.capacity().saturating_mul(size_of::<Value>()), |n, v| {
        n.saturating_add(match v {
            Value::Text(s) => s.capacity(),
            _ => 0,
        })
    });
    attrs.saturating_add(super::chunk_memory::shape_bytes(f))
}

/// Actual allocated window storage; shared owners count the allocation once.
pub fn features_bytes(features: &Vec<Feature>) -> usize {
    features.iter().fold(features.capacity().saturating_mul(size_of::<Feature>()), |n, f| n.saturating_add(feature_bytes(f)))
}

/// Keep every other candidate, in file order. The source remains authoritative: this changes
/// only a disposable display sample, never coordinates, attributes, or full/edit/export reads.
pub(crate) fn halve(features: &mut Vec<Feature>) {
    let mut i = 0usize;
    features.retain(|_| {
        let keep = i.is_multiple_of(2);
        i += 1;
        keep
    });
    features.shrink_to_fit();
}

/// Checks how a source reads a view of curves, all of one size but the second, which can't be read.
#[cfg(test)]
pub(crate) fn assert_curves_kept_within_budget(source: &std::sync::Arc<dyn super::FeatureSource>, extent: Option<crate::Extent>) {
    // As many as the rows: one that can't be read leaves the view complete all the same.
    let request = super::Request { extent, limit: 20, own: None };
    let all = super::read_blocking(source, &request).unwrap();
    let (total, held) = (all.features.len(), features_bytes(&all.features));
    assert!(all.complete && all.skipped == 1 && held.is_multiple_of(total));
    let read = |bytes| source.read_to_fit(&request, bytes);
    let thinned = read(held / 4).unwrap();
    let kept = thinned.features.len();
    assert!(features_bytes(&thinned.features) <= held / 4 && (2..total).contains(&kept), "{kept} of {total}");
    assert_eq!((thinned.complete, thinned.matched), (false, all.matched));
    assert!(thinned.notes.iter().any(|n| n.contains(&format!("{kept} features had curves"))), "{:?}", thinned.notes);
    // No room beside the first: the second is left out unconverted, so it isn't found unreadable.
    let one = source.read_budgeted(&request, held / total + 1).unwrap();
    assert_eq!((one.features.len(), one.skipped), (1, 0));
    let refused = read(held / total - 1).map(|_| ()).unwrap_err().to_string();
    assert!(refused.contains("one feature exceeds the view memory budget"), "{refused}");
    let counted = source.read_budgeted(&super::Request { limit: 0, ..request }, held / total - 1).unwrap();
    assert_eq!(counted.matched, all.matched);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Room is made for a curve by the segments it will have. One larger than the whole budget is
    /// refused after a smaller one too.
    #[test]
    fn a_sample_makes_room_for_a_curve_before_it_is_converted() {
        use crate::source::{Lost, Sampler};
        let row = |n| Feature::new(1, Some(Geometry::Line(vec![vec![crate::Coord::new(0.0, 0.0); n]])), vec![]);
        // A half circle, of 65 vertices as segments.
        let points: Vec<u8> = [0.0f64, 0.0, 5.0, 5.0, 10.0, 0.0].iter().flat_map(|v| v.to_le_bytes()).collect();
        let arc = [&[1, 8, 0, 0, 0, 3, 0, 0, 0][..], &points].concat();
        let mut sample = Sampler::new(10).within(2 * (size_of::<Feature>() + feature_bytes(&row(100))) + 500);
        for _ in 0..2 {
            assert!(sample.wants() && sample.has_room(&[]));
            sample.keep_feature(row(100), Lost::default()).unwrap();
        }
        assert_eq!(sample.items.len(), 2);
        assert!(sample.wants() && sample.has_room(&arc));
        assert_eq!(sample.items.len(), 1);

        let mut sample = Sampler::new(10).within(500);
        assert!(sample.wants());
        sample.keep_feature(row(2), Lost::default()).unwrap();
        assert!(sample.wants() && sample.has_room(&arc));
        assert!(sample.keep_feature(row(65), Lost::default()).is_err());
    }

    #[test]
    fn allocation_accounting_includes_spare_capacity_nested_parts_and_text() {
        let mut ring = Vec::with_capacity(100);
        ring.push(crate::Coord::new(0.0, 0.0));
        let g = Geometry::Polygon(vec![vec![ring]]);
        let mut text = String::with_capacity(1024);
        text.push('x');
        let mut rows = Vec::with_capacity(8);
        rows.push(Feature::new(1, Some(g), vec![Value::Text(text)]));
        let expected = rows.capacity() * size_of::<Feature>()
            + 100 * size_of::<crate::Coord>()
            + size_of::<Vec<Vec<crate::Coord>>>()
            + size_of::<Vec<crate::Coord>>()
            + size_of::<Value>()
            + 1024;
        assert_eq!(features_bytes(&rows), expected);
    }
    fn source() -> Box<dyn crate::source::FeatureSource> {
        let mut ds = crate::Dataset::new("budget", crate::GeometryType::Polyline, vec![crate::Field::new("text", crate::FieldType::Text)]);
        for i in 0..300 {
            ds.push(
                Some(Geometry::Line(vec![(0..50).map(|n| crate::Coord::new(i as f64 * 0.001, n as f64 * 0.001)).collect()])),
                vec![Value::Text("x".repeat(400))],
            );
        }
        let (bytes, _) = crate::io::write_bytes(&ds, "fgb").unwrap();
        crate::source::open_bytes("budget.fgb", bytes, None).unwrap()
    }

    #[test]
    fn budgeted_windows_preserve_ids_attributes_order_and_full_materialization() {
        let src = source();
        let request = crate::source::Request::all();
        let full = src.read(&request).unwrap();
        let bytes = 32 * 1024;
        let sample = src.read_budgeted(&request, bytes).unwrap();
        assert!(features_bytes(&sample.features) <= bytes);
        assert!(!sample.complete);
        assert_eq!(sample.matched, full.matched);
        assert_eq!(sample.skipped, full.skipped);
        let mut previous = None;
        for feature in &sample.features {
            let position = full.features.iter().position(|f| f == feature).unwrap();
            assert!(previous.is_none_or(|old| old < position));
            previous = Some(position);
        }
        assert_eq!(src.read(&request).unwrap().features, full.features);
        assert_eq!(crate::source::materialize(src.as_ref()).unwrap().0.features.len(), 300);
        assert!(src.read_budgeted(&request, 0).is_err());
        let empty = src.read_budgeted(&crate::source::Request { limit: 0, ..request }, bytes).unwrap();
        assert!(empty.features.is_empty());
    }
}
