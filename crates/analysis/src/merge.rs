//! Append vector layers without changing their geometry or losing attribute types.
use crate::heights::Taken;
use crate::{Inputs, Output, ToolResult};
use rustgis_data::{Coord, Dataset, Field, Geometry, GeometryType, Shape, Value, Zm};
use serde_json::Value as Json;
use std::collections::TryReserveError;

pub(crate) fn run(inputs: &dyn Inputs, params: &Json) -> Result<ToolResult, String> {
    let names = crate::layer_list(params.get("inputs").unwrap_or(&Json::Null))?;
    let layers = names
        .iter()
        .map(|name| {
            inputs.dataset(name).ok_or_else(|| rustgis_data::error::ErrorCode::LayerNotFound.message(format!("no layer named '{name}'")))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let first = layers.first().ok_or("Merge needs at least one vector layer")?;
    if first.geometry_type == GeometryType::None || layers.iter().any(|ds| ds.geometry_type != first.geometry_type) {
        return Err("Merge needs vector layers of the same geometry type".into());
    }
    let attributes = params.get("attributes").and_then(Json::as_bool).ok_or("attributes must be true or false")?;
    let name = params.get("output").and_then(Json::as_str).map(str::trim).filter(|n| !n.is_empty()).unwrap_or("Merged");
    let mut out = Dataset::new(name, first.geometry_type, vec![]);
    out.crs = first.crs;
    out.crs_incomplete = layers.iter().any(|ds| ds.crs_incomplete);
    // Polygons on the left of their rings where every input's source says so (#1354).
    out.polygon_on_left = layers.iter().all(|ds| ds.polygon_on_left);
    let mut pace = crate::control::Pace::default();
    let side_loss = if out.polygon_on_left { None } else { ring_side_loss(&names, &layers, inputs, &mut pace)? };
    let mut original_fields: Vec<Field> = Vec::new();
    let mut mappings = Vec::new();
    for ds in &layers {
        let mut mapping = Vec::new();
        if attributes {
            for field in &ds.fields {
                if pace.stop(original_fields.len().max(1)) {
                    return Err(crate::control::Cancelled.into());
                }
                let index = original_fields
                    .iter()
                    .enumerate()
                    .position(|(i, f)| f.name.eq_ignore_ascii_case(&field.name) && f.ty == field.ty && !mapping.contains(&i))
                    .unwrap_or_else(|| {
                        let mut output_field = field.clone();
                        output_field.name = crate::tools::unique_field(&out, &field.name);
                        out.fields.push(output_field);
                        original_fields.push(field.clone());
                        out.fields.len() - 1
                    });
                mapping.push(index);
            }
        }
        mappings.push(mapping);
    }
    let selected = |index: usize| {
        let name = names.get(index).copied().unwrap_or("");
        inputs.selection(name)
    };
    let n = layers.iter().enumerate().try_fold(0usize, |n, (i, ds)| {
        let selection = selected(i);
        let count = if selection.is_empty() { ds.features.len() } else { selection.iter().filter(|row| **row < ds.features.len()).count() };
        n.checked_add(count).ok_or("Merge has too many features")
    })?;
    let no_memory = |e: TryReserveError| format!("Merge: not enough memory for {n} features: {e}");
    // The merged layer has heights only where every layer it is made of has them, and likewise
    // measures (#726): a layer without a geometry to give takes nothing from the others.
    let (mut z, mut m) = (true, true);
    for (i, ds) in layers.iter().enumerate() {
        let selection = selected(i);
        let all = 0..if selection.is_empty() { ds.features.len() } else { 0 };
        let (mut shaped, mut has_z, mut has_m) = (false, false, false);
        for row in selection.iter().copied().chain(all).filter_map(|row| ds.features.row(row)) {
            if pace.stop(1) {
                return Err(crate::control::Cancelled.into());
            }
            shaped |= row.geometry().is_some();
            has_z |= row.zm().and_then(Zm::z).is_some();
            has_m |= row.zm().and_then(Zm::m).is_some();
            if has_z && has_m {
                break;
            }
        }
        z &= has_z || !shaped;
        m &= has_m || !shaped;
    }
    let mut zm_dropped = 0usize;
    crate::control::begin(n);
    crate::control::check()?;
    // No row has been written yet, so initialize the width from the mapped schema.
    out.features.add_columns(out.fields.len(), Value::Null);
    out.features.try_reserve_rows(n).map_err(no_memory)?;
    for (i, ds) in layers.iter().enumerate() {
        let mapping = mappings.get(i).ok_or("Merge field mapping is missing")?;
        let selection = selected(i);
        let all = 0..if selection.is_empty() { ds.features.len() } else { 0 };
        for row in selection.iter().copied().chain(all) {
            let Some(feature) = ds.features.row(row) else { continue };
            crate::control::check()?;
            if feature.geometry().is_some_and(|g| g.kind() != first.geometry_type) {
                return Err(format!("{}: a feature does not match the layer geometry type", ds.name));
            }
            let mut attrs = Vec::new();
            attrs.try_reserve_exact(out.fields.len()).map_err(no_memory)?;
            attrs.resize(out.fields.len(), Value::Null);
            for (source, target) in mapping.iter().enumerate() {
                if let Some(value) = attrs.get_mut(*target) {
                    *value = crate::tools::try_clone_value(ds.value(row, source)).map_err(no_memory)?;
                }
            }
            let geometry = match feature.geometry().map(|g| clone_geometry_paced(g, &mut pace)).transpose() {
                Ok(geometry) => geometry,
                Err(CloneGeometryError::Cancelled) => return Err(crate::control::Cancelled.into()),
                Err(CloneGeometryError::Reserve(e)) => return Err(no_memory(e)),
            };
            let shape = match (geometry, feature.zm()) {
                (Some(geometry), Some(zm)) => {
                    let (has_z, has_m) = (zm.z().is_some(), zm.m().is_some());
                    zm_dropped += usize::from((has_z && !z) || (has_m && !m));
                    let mut taken = Taken::new(has_z && z, has_m && m);
                    taken.take(Some(zm), 0..zm.vertices(), false, "Merge")?;
                    Some(taken.shape(geometry, "Merge")?)
                }
                (geometry, _) => geometry.map(Shape::flat),
            };
            out.push_next_shape(shape, attrs);
            crate::control::advance(1);
        }
    }
    Ok(ToolResult {
        findings: None,
        losses: side_loss.into_iter().chain(crate::heights::dropped("Merge", zm_dropped, "not every layer merged has them")).collect(),
        output: Output::Layer(out),
        messages: vec![format!("Merge: {n} features from {} layers", layers.len())],
    })
}

/// What Merge says when some of its inputs' sources say their polygons lie on the left of their
/// rings and others don't: the merged layer can't say so, and reads those inputs' rings that loop
/// around a pole as their smaller side. `None` where that changes no ring merged.
fn ring_side_loss(
    names: &[&str],
    layers: &[&Dataset],
    inputs: &dyn Inputs,
    pace: &mut crate::control::Pace,
) -> Result<Option<rustgis_data::loss::LossMessage>, String> {
    let (mut rings, mut left) = (0usize, Vec::new());
    for (name, ds) in names.iter().zip(layers).filter(|(_, ds)| ds.polygon_on_left) {
        // The rows Merge copies: the selected ones, or all where none is.
        let selection = inputs.selection(name);
        let all = 0..if selection.is_empty() { ds.features.len() } else { 0 };
        let mut changing = 0usize;
        for i in selection.iter().copied().chain(all) {
            let Some(Geometry::Polygon(polys)) = ds.features.geometry(i) else { continue };
            for (n, ring) in polys.iter().flat_map(|rings| rings.iter().enumerate()) {
                if pace.stop(ring.len().saturating_add(crate::control::PACE_WORK / 1024)) {
                    return Err(crate::control::Cancelled.into());
                }
                changing += usize::from(rustgis_geom::loop_changes_side(ring, n > 0));
            }
        }
        if changing > 0 {
            rings += changing;
            left.push(*name);
        }
    }
    Ok((rings > 0).then(|| rustgis_data::loss::LossMessage {
        code: rustgis_data::loss::LossCode::DroppedRingSide,
        text: format!(
            "Merge: the sources of {} say their polygons lie on the left of their rings and the other inputs' don't, so the merged layer reads their {rings} ring(s) going around a pole as their smaller side",
            left.join(", ")
        ),
    }))
}

enum CloneGeometryError {
    Cancelled,
    Reserve(TryReserveError),
}

impl From<TryReserveError> for CloneGeometryError {
    fn from(e: TryReserveError) -> Self {
        Self::Reserve(e)
    }
}

/// Fallible, cancel-aware geometry copy: reserves exact capacities and checks `pace` between
/// parts and every [`crate::control::COORD_PACE_CHUNK`] coordinates so a single huge feature still
/// observes Cancel.
fn clone_geometry_paced(g: &Geometry, pace: &mut crate::control::Pace) -> Result<Geometry, CloneGeometryError> {
    fn coords(source: &[Coord], pace: &mut crate::control::Pace) -> Result<Vec<Coord>, CloneGeometryError> {
        let mut out = Vec::new();
        out.try_reserve_exact(source.len())?;
        for chunk in source.chunks(crate::control::COORD_PACE_CHUNK) {
            if pace.stop(chunk.len()) {
                return Err(CloneGeometryError::Cancelled);
            }
            out.extend_from_slice(chunk);
        }
        Ok(out)
    }
    fn parts(source: &[Vec<Coord>], pace: &mut crate::control::Pace) -> Result<Vec<Vec<Coord>>, CloneGeometryError> {
        let mut out = Vec::new();
        out.try_reserve_exact(source.len())?;
        for part in source {
            if pace.stop(crate::control::PACE_WORK / 1024) {
                return Err(CloneGeometryError::Cancelled);
            }
            out.push(coords(part, pace)?);
        }
        Ok(out)
    }
    Ok(match g {
        Geometry::Point(c) => Geometry::Point(*c),
        Geometry::MultiPoint(points) => Geometry::MultiPoint(coords(points, pace)?),
        Geometry::Line(lines) => Geometry::Line(parts(lines, pace)?),
        Geometry::Polygon(polygons) => {
            let mut out = Vec::new();
            out.try_reserve_exact(polygons.len())?;
            for polygon in polygons {
                if polygon.is_empty() && pace.stop(crate::control::PACE_WORK / 1024) {
                    return Err(CloneGeometryError::Cancelled);
                }
                out.push(parts(polygon, pace)?);
            }
            Geometry::Polygon(out)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::Control;
    use rustgis_data::FieldType;
    use std::collections::HashMap;

    #[derive(Default)]
    struct MergeInputs {
        data: HashMap<String, Dataset>,
        selected: HashMap<String, Vec<usize>>,
    }

    impl Inputs for MergeInputs {
        fn dataset(&self, layer: &str) -> Option<&Dataset> {
            self.data.get(layer)
        }

        fn selection(&self, layer: &str) -> &[usize] {
            self.selected.get(layer).map(Vec::as_slice).unwrap_or(&[])
        }
    }

    fn point_layer(name: &str, count: usize) -> Dataset {
        let mut ds = Dataset::new(name, GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        for i in 0..count {
            ds.push_next(Some(Geometry::Point(Coord::new(i as f64, 0.0))), vec![Value::Int(i as i64)]);
        }
        ds
    }

    #[test]
    fn the_scan_for_the_side_on_the_left_looks_at_cancel() {
        // Enough small rings around a pole that the scan looks at Cancel.
        let mut ring: Vec<Coord> = [0.0, -90.0, 180.0, 90.0].iter().map(|x| Coord::new(*x, 80.0)).collect();
        ring.push(Coord::new(0.0, 80.0));
        let mut ds = Dataset::new("caps", GeometryType::Polygon, vec![]);
        for _ in 0..2000 {
            ds.push(Some(Geometry::Polygon(vec![vec![ring.clone()]])), vec![]);
        }
        ds.polygon_on_left = true;
        let inputs = MergeInputs::default();
        let scan = || ring_side_loss(&["caps"], &[&ds], &inputs, &mut crate::control::Pace::default());
        assert!(scan().unwrap().is_some_and(|l| l.text.contains("2000 ring(s)")));
        // The same ring eastward has its smaller side on its left, so the merge changes nothing.
        let mut eastward = Dataset::new("caps", GeometryType::Polygon, vec![]);
        eastward.polygon_on_left = true;
        eastward.push(Some(Geometry::Polygon(vec![vec![ring.iter().rev().copied().collect()]])), vec![]);
        let unchanged = ring_side_loss(&["caps"], &[&eastward], &inputs, &mut crate::control::Pace::default());
        assert!(unchanged.unwrap().is_none());
        let control = Control::new();
        control.cancel();
        let _installed = crate::control::install(Some(control));
        assert_eq!(scan().unwrap_err(), crate::control::CANCELLED);
    }

    #[test]
    fn merge_checks_cancel_and_reports_progress() {
        let mut inputs = MergeInputs {
            data: HashMap::from([("A".to_string(), point_layer("A", 3)), ("B".to_string(), point_layer("B", 4))]),
            ..Default::default()
        };
        let params = serde_json::json!({"inputs": ["A", "B"], "attributes": true});

        let counting = Control::cancelled_at_look(u64::MAX);
        let res = crate::run_with("merge", &inputs, &params, &counting).unwrap();
        let Output::Layer(out) = res.output else { panic!("expected layer") };
        assert_eq!(out.features.len(), 7);
        assert_eq!(counting.progress(), Some((7, 7)));
        assert_eq!(counting.looked(), 8);

        let cancel_pre_reserve = Control::cancelled_at_look(1);
        let err = crate::run_with("merge", &inputs, &params, &cancel_pre_reserve).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(cancel_pre_reserve.looked(), 1);
        assert_eq!(cancel_pre_reserve.progress(), Some((0, 7)));

        let cancel_mid = Control::cancelled_at_look(5);
        let err = crate::run_with("merge", &inputs, &params, &cancel_mid).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(cancel_mid.looked(), 5);
        assert_eq!(cancel_mid.progress(), Some((3, 7)));

        // Stale selection indices in A must not inflate progress past valid count n = 1 + 4 = 5.
        inputs.selected.insert("A".to_string(), vec![0, usize::MAX]);
        let counting_sel = Control::cancelled_at_look(u64::MAX);
        let res_sel = crate::run_with("merge", &inputs, &params, &counting_sel).unwrap();
        let Output::Layer(out_sel) = res_sel.output else { panic!("expected layer") };
        assert_eq!(out_sel.features.len(), 5);
        assert_eq!(counting_sel.progress(), Some((5, 5)));
    }

    #[test]
    fn clone_geometry_paced_cancels_mid_large_polygon_and_many_rings() {
        use crate::control::{PACE_WORK, Pace};

        let verts = crate::control::COORD_PACE_CHUNK + 2_048;
        let big_ring: Vec<Coord> = (0..verts).map(|i| Coord::new(i as f64, 0.0)).collect();
        let big_poly = Geometry::Polygon(vec![vec![big_ring]]);

        let map_clone_err = |e: CloneGeometryError| -> String {
            match e {
                CloneGeometryError::Cancelled => crate::control::Cancelled.into(),
                CloneGeometryError::Reserve(err) => err.to_string(),
            }
        };

        // Prime Pace so chunk 1 stays below PACE_WORK and chunk 2 cancels mid-ring.
        let cancel_chunk = Control::cancelled_at_look(1);
        let err = crate::run_under("clone_geometry_paced", &cancel_chunk, || {
            let mut pace = Pace::default();
            assert!(!pace.stop(PACE_WORK - (PACE_WORK / 1024) - verts));
            clone_geometry_paced(&big_poly, &mut pace).map_err(map_clone_err)
        })
        .unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(cancel_chunk.looked(), 1);

        let counting_chunk = Control::cancelled_at_look(u64::MAX);
        let cloned = crate::run_under("clone_geometry_paced", &counting_chunk, || {
            let mut pace = Pace::default();
            assert!(!pace.stop(PACE_WORK - (PACE_WORK / 1024) - verts));
            clone_geometry_paced(&big_poly, &mut pace).map_err(map_clone_err)
        })
        .unwrap();
        assert_eq!(counting_chunk.looked(), 1);
        assert_eq!(cloned, big_poly);

        // Single multipolygon feature with 1,500 rings cancels mid-feature during merge::run.
        let ring = vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(1.0, 1.0), Coord::new(0.0, 0.0)];
        let mut poly_ds = Dataset::new("P", GeometryType::Polygon, vec![]);
        poly_ds.push_next(Some(Geometry::Polygon(vec![vec![ring; 1500]])), vec![]);
        let inputs = MergeInputs { data: HashMap::from([("P".to_string(), poly_ds)]), ..Default::default() };
        let params = serde_json::json!({"inputs": ["P"], "attributes": false});

        let counting_rings = Control::cancelled_at_look(u64::MAX);
        crate::run_with("merge", &inputs, &params, &counting_rings).unwrap();
        assert_eq!(counting_rings.looked(), 3);

        let cancel_rings = Control::cancelled_at_look(3);
        let err = crate::run_with("merge", &inputs, &params, &cancel_rings).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(cancel_rings.looked(), 3);

        // Many distinct fields cancel during schema field-mapping preparation before feature work.
        let fields: Vec<Field> = (0..3_000).map(|i| Field::new(format!("f{i}"), FieldType::Integer)).collect();
        let wide_ds = Dataset::new("W", GeometryType::Point, fields);
        let wide_inputs = MergeInputs { data: HashMap::from([("W".to_string(), wide_ds)]), ..Default::default() };
        let wide_params = serde_json::json!({"inputs": ["W"], "attributes": true});
        let cancel_schema = Control::cancelled_at_look(1);
        let err = crate::run_with("merge", &wide_inputs, &wide_params, &cancel_schema).unwrap_err();
        assert!(err.contains("cancelled"), "{err}");
        assert_eq!(cancel_schema.looked(), 1);
        assert_eq!(cancel_schema.progress(), None);
    }
}
