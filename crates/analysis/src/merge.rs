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
    out.zm_dropped = layers.iter().any(|ds| ds.zm_dropped);
    // Polygons on the left of their rings where the source of every input that adds rows says so (#1354).
    out.polygon_on_left = names.iter().zip(&layers).filter(|(name, _)| !inputs.is_empty_selection(name)).all(|(_, ds)| ds.polygon_on_left);
    let mut pace = crate::control::Pace::default();
    let side_loss = if out.polygon_on_left { None } else { ring_side_loss(&names, &layers, inputs, &mut pace)? };
    let mut original_fields: Vec<Field> = Vec::new();
    let mut mappings = Vec::new();
    let mut zones_differ: Vec<usize> = Vec::new();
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
                // One output field can't say two zones: it says none, and the notice below which.
                if let Some(out_field) = out.fields.get_mut(index)
                    && out_field.zone != field.zone
                    && !out_field.zone.zip(field.zone).is_some_and(|(a, b)| a.same_clock(b))
                {
                    out_field.zone = None;
                    if !zones_differ.contains(&index) {
                        zones_differ.push(index);
                    }
                }
                mapping.push(index);
            }
        }
        mappings.push(mapping);
    }
    let zone_loss = (!zones_differ.is_empty()).then(|| {
        let fields: Vec<String> =
            zones_differ.iter().filter_map(|&i| out.fields.get(i)).map(|f| format!("'{}'", rustgis_data::io::dbf_notice_name(&f.name))).collect();
        rustgis_data::loss::LossMessage {
            code: rustgis_data::loss::LossCode::AssumedClockTime,
            text: format!(
                "Merge: the inputs set different time zones on {}, so the merged field has none and its date-times without a zone are taken as UTC",
                fields.join(", ")
            ),
        }
    });
    let selected = |index: usize| {
        let name = names.get(index).copied().unwrap_or("");
        inputs.selection(name)
    };
    let n = layers.iter().enumerate().try_fold(0usize, |n, (i, ds)| {
        let name = names.get(i).copied().unwrap_or("");
        let selection = selected(i);
        let count = if inputs.is_empty_selection(name) {
            0
        } else if selection.is_empty() {
            ds.features.len()
        } else {
            selection.iter().filter(|row| **row < ds.features.len()).count()
        };
        n.checked_add(count).ok_or("Merge has too many features")
    })?;
    let no_memory = |e: TryReserveError| format!("Merge: not enough memory for {n} features: {e}");
    // The merged layer has heights only where every layer it is made of has them, and likewise
    // measures (#726): a layer without a geometry to give takes nothing from the others.
    let (mut z, mut m) = (true, true);
    for (i, ds) in layers.iter().enumerate() {
        let name = names.get(i).copied().unwrap_or("");
        if inputs.is_empty_selection(name) {
            continue;
        }
        let selection = selected(i);
        let all = 0..if selection.is_empty() { ds.features.len() } else { 0 };
        let (mut shaped, mut has_z, mut has_m) = (false, false, false);
        for row in selection.iter().copied().chain(all).filter_map(|row| ds.features.row(row)) {
            if pace.stop(1) {
                return Err(crate::control::Cancelled.into());
            }
            shaped |= row.has_geometry();
            has_z |= row.zm().as_deref().and_then(Zm::z).is_some();
            has_m |= row.zm().as_deref().and_then(Zm::m).is_some();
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
        let name = names.get(i).copied().unwrap_or("");
        if inputs.is_empty_selection(name) {
            continue;
        }
        let selection = selected(i);
        let all = 0..if selection.is_empty() { ds.features.len() } else { 0 };
        for row in selection.iter().copied().chain(all) {
            let Some(feature) = ds.features.row(row) else { continue };
            crate::control::check()?;
            if feature.kind().is_some_and(|k| k != first.geometry_type) {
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
            let geometry = match feature.geometry().map(|g| clone_geometry_paced(&g, &mut pace)).transpose() {
                Ok(geometry) => geometry,
                Err(CloneGeometryError::Cancelled) => return Err(crate::control::Cancelled.into()),
                Err(CloneGeometryError::Reserve(e)) => return Err(no_memory(e)),
            };
            let shape = match (geometry, feature.zm()) {
                (Some(geometry), Some(zm)) => {
                    let (has_z, has_m) = (zm.z().is_some(), zm.m().is_some());
                    zm_dropped += usize::from((has_z && !z) || (has_m && !m));
                    let mut taken = Taken::new(has_z && z, has_m && m);
                    taken.take(Some(&zm), 0..zm.vertices(), false, "Merge")?;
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
        losses: side_loss
            .into_iter()
            .chain(crate::heights::dropped("Merge", zm_dropped, "not every layer merged has them"))
            .chain(zone_loss)
            .collect(),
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
    let (mut rings, mut unchecked, mut left) = (0usize, 0usize, Vec::new());
    // Reused from ring to ring: one longitude/latitude copy of a ring, at most.
    let mut buf: Vec<Coord> = Vec::new();
    for (name, ds) in names.iter().zip(layers) {
        // A local engineering drawing has no poles to go around.
        if !ds.ring_side_scan_applies() || inputs.is_empty_selection(name) {
            continue;
        }
        // The rows Merge copies: the selected ones, or all where none is.
        let selection = inputs.selection(name);
        let all = 0..if selection.is_empty() { ds.features.len() } else { 0 };
        let scan =
            ds.ring_side_scan(selection.iter().copied().chain(all), rustgis_data::RingSideRule::PerRing, &mut buf, |work| pace.stop(work));
        match scan.stop {
            None => {}
            Some(rustgis_data::RingSideStop::Cancelled) => return Err(crate::control::Cancelled.into()),
            Some(rustgis_data::RingSideStop::OutOfMemory(e)) => {
                return Err(format!("Merge: not enough memory to check the rings of {name}: {e}"));
            }
            Some(rustgis_data::RingSideStop::Unconverted { held, why }) => {
                return Err(format!("{}: its system ({}) can't be converted: {why}", ds.name, held.label()));
            }
        }
        if scan.changing > 0 || scan.unchecked > 0 {
            rings += scan.changing;
            unchecked += scan.unchecked;
            left.push(*name);
        }
    }
    if rings == 0 && unchecked == 0 {
        return Ok(None);
    }
    let names = left.join(", ");
    let text = if rings > 0 {
        let least = if unchecked > 0 { "at least " } else { "" };
        let apart = if unchecked > 0 {
            format!("; {unchecked} ring(s) couldn't be checked: a place of theirs can't be converted to longitude/latitude")
        } else {
            String::new()
        };
        format!(
            "Merge: the sources of {names} say their polygons lie on the left of their rings and the other inputs' don't, so the merged layer reads their {least}{rings} ring(s) going around a pole as their smaller side{apart}"
        )
    } else {
        format!(
            "Merge: the sources of {names} say their polygons lie on the left of their rings and the other inputs' don't, so whether their rings read as their smaller side is unknown: {unchecked} ring(s) have a place that can't be converted to longitude/latitude"
        )
    };
    Ok(Some(rustgis_data::loss::LossMessage { code: rustgis_data::loss::LossCode::DroppedRingSide, text }))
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
    use rustgis_data::raster::Crs;
    use std::collections::HashMap;

    #[derive(Default)]
    struct MergeInputs {
        data: HashMap<String, Dataset>,
        selected: HashMap<String, Vec<usize>>,
        empty: std::collections::HashSet<String>,
    }

    impl Inputs for MergeInputs {
        fn dataset(&self, layer: &str) -> Option<&Dataset> {
            self.data.get(layer)
        }

        fn selection(&self, layer: &str) -> &[usize] {
            self.selected.get(layer).map(Vec::as_slice).unwrap_or(&[])
        }

        fn is_empty_selection(&self, layer: &str) -> bool {
            self.empty.contains(layer)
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

    /// A field's time zone is kept where every input agrees; where they don't, the merged field has
    /// none, said with a code.
    #[test]
    fn merge_keeps_a_zone_the_inputs_agree_on() {
        let layer = |name: &str, zone: Option<&str>| {
            let field = Field { zone: zone.and_then(rustgis_data::Zone::find), ..Field::new("seen", FieldType::DateTime) };
            Dataset::new(name, GeometryType::Point, vec![field])
        };
        let (chicago, tokyo) = (Some("America/Chicago"), Some("Asia/Tokyo"));
        for (a, b, kept, said) in [(chicago, chicago, chicago, 0), (chicago, tokyo, None, 1), (None, tokyo, None, 1), (None, None, None, 0)]
        {
            let data = [layer("A", a), layer("B", b)].map(|ds| (ds.name.clone(), ds));
            let inputs = MergeInputs { data: HashMap::from(data), ..Default::default() };
            let res = run(&inputs, &serde_json::json!({"inputs": ["A", "B"], "attributes": true})).unwrap();
            let Output::Layer(out) = &res.output else { panic!("expected layer") };
            assert_eq!(out.fields[0].zone, kept.and_then(rustgis_data::Zone::find), "{a:?} {b:?}");
            assert_eq!(res.losses.len(), said, "{a:?} {b:?}");
            assert!(res.losses.iter().all(|l| l.code == rustgis_data::loss::LossCode::AssumedClockTime && l.text.contains("'seen'")));
        }
    }

    /// A layer held in a projected system is looked at in longitude/latitude too: the ring around
    /// the pole held in a polar projection still reads back as its smaller side. A local
    /// engineering drawing has no poles to go around.
    #[test]
    fn the_scan_for_the_side_on_the_left_looks_at_projected_layers_in_lonlat() {
        let ring: Vec<Coord> = [0.0, -90.0, 180.0, 90.0, 0.0].iter().map(|x| Coord::new(*x, 80.0)).collect();
        let mut polar = Dataset::new("caps", GeometryType::Polygon, vec![]);
        polar.push(Some(Geometry::Polygon(vec![vec![ring.clone()]])), vec![]);
        polar.polygon_on_left = true;
        polar.hold_in(Crs::Epsg(3413)).unwrap();
        let inputs = MergeInputs::default();
        let loss = ring_side_loss(&["caps"], &[&polar], &inputs, &mut crate::control::Pace::default()).unwrap();
        assert!(loss.is_some_and(|l| l.text.contains("1 ring(s)")), "the ring around the pole loses its side");
        // A local engineering drawing has no poles.
        let mut drawing = Dataset::new("drawing", GeometryType::Polygon, vec![]);
        drawing.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        drawing.polygon_on_left = true;
        drawing.held_in = Crs::Engineering;
        let unchanged = ring_side_loss(&["drawing"], &[&drawing], &inputs, &mut crate::control::Pace::default()).unwrap();
        assert!(unchanged.is_none());
    }

    /// A layer held in a system that can't be converted is refused, not scanned as if its
    /// coordinates were longitude/latitude.
    #[test]
    fn the_scan_for_the_side_on_the_left_refuses_a_system_it_cant_convert() {
        let ring: Vec<Coord> = [0.0, -90.0, 180.0, 90.0, 0.0].iter().map(|x| Coord::new(*x, 80.0)).collect();
        let mut odd = Dataset::new("odd", GeometryType::Polygon, vec![]);
        odd.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        odd.polygon_on_left = true;
        odd.held_in = Crs::Epsg(65535);
        let inputs = MergeInputs::default();
        let err = ring_side_loss(&["odd"], &[&odd], &inputs, &mut crate::control::Pace::default()).unwrap_err();
        assert!(err.contains("its system (EPSG:65535) can't be converted"), "{err}");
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

    #[test]
    fn merge_zm_skips_empty_selection_input() {
        let mut a = Dataset::new("A", GeometryType::Point, vec![]);
        let zm = Zm::new(Some(vec![12.5]), Some(vec![3.25])).unwrap();
        a.push_next_shape(Some(Shape::with_zm(Geometry::Point(Coord::new(0.0, 0.0)), zm).unwrap()), vec![]);
        let mut b = Dataset::new("B", GeometryType::Point, vec![]);
        b.push_next(Some(Geometry::Point(Coord::new(30.0, 0.0))), vec![]);

        let mut inputs = MergeInputs {
            data: HashMap::from([("A".to_string(), a), ("B".to_string(), b)]),
            selected: HashMap::new(),
            empty: std::collections::HashSet::from(["B".to_string()]),
        };
        let params = serde_json::json!({"inputs": ["A", "B"], "attributes": false});
        let res = crate::run("merge", &inputs, &params).unwrap();
        let Output::Layer(out) = res.output else { panic!("expected layer") };
        assert_eq!(out.features.len(), 1);
        assert_eq!(out.features.zm(0).as_deref().and_then(Zm::z), Some(&[12.5][..]));
        assert_eq!(out.features.zm(0).as_deref().and_then(Zm::m), Some(&[3.25][..]));
        assert!(res.losses.iter().all(|l| l.code != rustgis_data::loss::LossCode::DroppedZm));

        inputs.empty.clear();
        let res_both = crate::run("merge", &inputs, &params).unwrap();
        let Output::Layer(out_both) = res_both.output else { panic!("expected layer") };
        assert_eq!(out_both.features.len(), 2);
        assert_eq!(out_both.features.zm(0), None);
        assert!(res_both.losses.iter().any(|l| l.code == rustgis_data::loss::LossCode::DroppedZm));
    }

    /// A ring with a place that can't be given in longitude/latitude is counted apart, and the
    /// note says the count is at least the rings that could be checked (#5990).
    #[test]
    fn a_ring_that_cant_be_checked_is_counted_apart() {
        let cap: Vec<Coord> = [0.0, -90.0, 180.0, 90.0, 0.0].iter().map(|x| Coord::new(*x, 80.0)).collect();
        let bad: Vec<Coord> =
            [(10.0, 10.0), (1000.0, 10.0), (1000.0, 1000.0), (10.0, 10.0)].iter().map(|(x, y)| Coord::new(*x, *y)).collect();
        let mut ds = Dataset::new("caps", GeometryType::Polygon, vec![]);
        ds.push(Some(Geometry::Polygon(vec![vec![cap, bad.clone()]])), vec![]);
        ds.polygon_on_left = true;
        ds.held_in = Crs::Epsg(4269);
        let inputs = MergeInputs::default();
        let loss = ring_side_loss(&["caps"], &[&ds], &inputs, &mut crate::control::Pace::default()).unwrap().unwrap();
        assert!(loss.text.contains("at least 1 ring(s)"), "{}", loss.text);
        assert!(loss.text.contains("1 ring(s) couldn't be checked"), "{}", loss.text);
        // No ring could be checked at all: the note still says so instead of staying silent.
        let mut only = Dataset::new("odd", GeometryType::Polygon, vec![]);
        only.push(Some(Geometry::Polygon(vec![vec![bad]])), vec![]);
        only.polygon_on_left = true;
        only.held_in = Crs::Epsg(4269);
        let loss = ring_side_loss(&["odd"], &[&only], &inputs, &mut crate::control::Pace::default()).unwrap().unwrap();
        assert!(loss.text.contains("whether their rings read as their smaller side is unknown: 1 ring(s)"), "{}", loss.text);
        // A layer with no rings (or a selection with none) in an unconvertible system has nothing
        // to report and does not fail the merge.
        let mut empty = Dataset::new("empty", GeometryType::Polygon, vec![]);
        empty.push(None, vec![]);
        empty.push(Some(Geometry::Polygon(vec![])), vec![]);
        empty.polygon_on_left = true;
        empty.held_in = Crs::Epsg(65535);
        assert!(ring_side_loss(&["empty"], &[&empty], &inputs, &mut crate::control::Pace::default()).unwrap().is_none());
    }
}
