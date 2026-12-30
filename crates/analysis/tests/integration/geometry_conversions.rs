//! Public tool dispatch covers multipart boundaries, selections and endpoint graph semantics.
use rustgis_analysis::{Inputs, Output, ToolResult};
use rustgis_data::crs_block::CrsBlock;
use rustgis_data::loss::LossCode;
use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Shape, Value, Zm};
use serde_json::json;

struct Layer {
    ds: Dataset,
    selected: Vec<usize>,
}
impl Inputs for Layer {
    fn dataset(&self, name: &str) -> Option<&Dataset> {
        (name == "input").then_some(&self.ds)
    }
    fn selection(&self, _: &str) -> &[usize] {
        &self.selected
    }
    fn work_crs(&self) -> rustgis_data::raster::Crs {
        self.ds.held_in
    }
}
/// A layer with a named attribute so joins cannot silently choose among conflicting values.
fn layer(ty: GeometryType) -> Layer {
    Layer { ds: Dataset::new("input", ty, vec![Field::new("name", FieldType::Text)]), selected: vec![] }
}
/// Coordinates stay unprojected even above the Web Mercator latitude limit.
fn coords(xs: &[f64]) -> Vec<Coord> {
    xs.iter().map(|x| Coord::new(*x, 89.0)).collect()
}
/// Inserts one multipart line with the given shared attribute.
fn line(l: &mut Layer, parts: &[&[f64]], attr: &str) {
    l.ds.push_next(Some(Geometry::Line(parts.iter().map(|xs| coords(xs)).collect())), vec![Value::Text(attr.into())]);
}
/// Uses the same parameter resolution and dispatch as gp.run.
fn run(tool: &str, l: &Layer) -> ToolResult {
    rustgis_analysis::run(tool, l, &json!({"input":"input", "output":"converted"})).unwrap()
}
/// Requires a vector layer, including an intentionally empty result.
fn dataset(r: ToolResult) -> Dataset {
    let Output::Layer(ds) = r.output else { panic!("expected a layer") };
    ds
}

#[test]
fn polygon_boundaries_keep_holes_parts_attributes_and_close_open_rings() {
    let mut l = layer(GeometryType::Polygon);
    let outer = vec![Coord::new(0., 0.), Coord::new(4., 0.), Coord::new(4., 4.), Coord::new(0., 0.)];
    let hole = vec![Coord::new(1., 1.), Coord::new(2., 1.), Coord::new(2., 2.)];
    l.ds.crs = Some(rustgis_data::raster::Crs::Epsg(26915));
    l.ds.crs_incomplete = true;
    l.ds.zm_dropped = true;
    l.ds.push_next(Some(Geometry::Polygon(vec![vec![outer.clone(), hole.clone()], vec![outer.clone()]])), vec![Value::Text("keep".into())]);
    let r = run("polygonToLine", &l);
    assert!(r.messages.is_empty() && r.losses.is_empty());
    let ds = dataset(r);
    let mut closed = hole;
    closed.push(Coord::new(1., 1.));
    assert_eq!(ds.features[0].geometry, Some(Geometry::Line(vec![outer.clone(), closed, outer])));
    assert_eq!(ds.features[0].attrs, l.ds.features[0].attrs);
    assert_eq!(ds.fields, l.ds.fields);
    assert_eq!(ds.crs, l.ds.crs);
    assert!(ds.crs_incomplete);
    assert!(ds.zm_dropped);
    assert_eq!(ds.name, "converted");
}

#[test]
fn split_honors_selection_parts_repeated_vertices_and_original_coordinates() {
    let mut l = layer(GeometryType::Polyline);
    line(&mut l, &[&[0., 1.]], "unselected");
    line(&mut l, &[&[2., 3., 3.], &[8., 9.]], "selected");
    l.selected = vec![1, usize::MAX];
    let r = run("splitLineAtVertices", &l);
    assert!(r.messages.is_empty() && r.losses.is_empty());
    let ds = dataset(r);
    assert_eq!(ds.features.len(), 3);
    for (f, xs) in ds.features.iter().zip([[2., 3.], [3., 3.], [8., 9.]]) {
        assert_eq!(f.geometry, Some(Geometry::Line(vec![coords(&xs)])));
        assert_eq!(f.attrs, vec![Value::Text("selected".into())]);
    }
    assert_eq!(ds.features.iter().map(|f| f.id).collect::<Vec<_>>(), [1, 2, 3]);
}

#[test]
fn conversions_pad_sparse_attributes_and_reject_values_without_fields() {
    for tool in ["polygonToLine", "splitLineAtVertices", "featureEnvelopeToPolygon", "unsplitLine"] {
        let polygon = tool == "polygonToLine";
        let mut l = layer(if polygon { GeometryType::Polygon } else { GeometryType::Polyline });
        let vertices = vec![Coord::new(0., 0.), Coord::new(2., 1.), Coord::new(0., 2.), Coord::new(0., 0.)];
        let geometry = if polygon { Geometry::Polygon(vec![vec![vertices]]) } else { Geometry::Line(vec![vertices]) };
        l.ds.push_next(Some(geometry), vec![]);
        l.ds.features.edit_rows(|rows| {
            rows[0].attrs.clear();
        });
        let r = run(tool, &l);
        assert!(r.messages.is_empty() && r.losses.is_empty());
        let ds = dataset(r);
        assert!(!ds.features.is_empty());
        assert!(ds.features.iter().all(|f| f.attrs == vec![Value::Null]));
        assert_eq!(ds.fields, l.ds.fields);
        l.ds.features.edit_rows(|rows| {
            rows[0].attrs = vec![Value::Text("retained".into()), Value::Text("extra".into())];
        });
        let error = rustgis_analysis::run(tool, &l, &json!({"input":"input"})).unwrap_err();
        assert!(error.contains("feature 1 has attribute count 2 exceeding schema width 1"), "{tool}: {error}");
    }
}

#[test]
fn envelopes_bound_all_parts_and_report_zero_area_and_missing_geometries() {
    let mut l = layer(GeometryType::Point);
    l.ds.push_next(Some(Geometry::MultiPoint(vec![Coord::new(-3., 86.), Coord::new(7., 89.)])), vec![]);
    let r = run("featureEnvelopeToPolygon", &l);
    assert!(r.messages.is_empty() && r.losses.is_empty());
    let ds = dataset(r);
    assert_eq!(
        ds.features[0].geometry,
        Some(Geometry::Polygon(vec![vec![vec![
            Coord::new(-3., 86.),
            Coord::new(7., 86.),
            Coord::new(7., 89.),
            Coord::new(-3., 89.),
            Coord::new(-3., 86.)
        ]]]))
    );
    l.ds.push_next(Some(Geometry::Point(Coord::new(1., 2.))), vec![]);
    l.ds.push_next(None, vec![]);
    let r = run("featureEnvelopeToPolygon", &l);
    assert!(r.messages.is_empty());
    assert_eq!(r.losses.len(), 1);
    assert_eq!(r.losses[0].code, rustgis_data::loss::LossCode::DroppedGeometry);
    assert!(r.losses[0].text.contains("skipped 2"));
    l.selected = vec![1, 2];
    assert!(rustgis_analysis::run("featureEnvelopeToPolygon", &l, &json!({"input":"input"})).is_err());
}

#[test]
fn unsplit_walks_reversed_out_of_order_chains_and_cycles_once() {
    let mut l = layer(GeometryType::Polyline);
    line(&mut l, &[&[2., 1.], &[3., 4.]], "road");
    line(&mut l, &[&[3., 2.]], "road");
    line(&mut l, &[&[10., 11.], &[12., 11.], &[12., 10.]], "loop");
    let r = run("unsplitLine", &l);
    assert!(r.messages.is_empty() && r.losses.is_empty());
    let ds = dataset(r);
    assert_eq!(ds.features.len(), 2);
    assert_eq!(ds.features[0].geometry, Some(Geometry::Line(vec![coords(&[1., 2., 3., 4.])])));
    assert_eq!(ds.features[1].geometry, Some(Geometry::Line(vec![coords(&[10., 11., 12., 10.])])));
    assert_eq!(ds.features[0].attrs, vec![Value::Text("road".into())]);
}

/// Missing trailing values and explicit nulls have the same schema meaning at a join.
/// Disconnected parts still copy the common text into each output chain.
#[test]
fn unsplit_joins_sparse_and_explicit_null_attributes_and_keeps_disjoint_text() {
    let mut l = layer(GeometryType::Polyline);
    l.ds.fields.push(Field::new("optional", FieldType::Integer));
    let text = "road".repeat(1024);
    line(&mut l, &[&[0., 1.], &[10., 11.]], &text);
    line(&mut l, &[&[1., 2.]], &text);
    l.ds.features.edit_rows(|rows| {
        rows[0].attrs.pop();
    });
    let r = run("unsplitLine", &l);
    assert!(r.messages.is_empty() && r.losses.is_empty());
    let ds = dataset(r);
    assert_eq!(ds.features.len(), 2);
    assert_eq!(ds.features[0].geometry, Some(Geometry::Line(vec![coords(&[0., 1., 2.])])));
    assert_eq!(ds.features[1].geometry, Some(Geometry::Line(vec![coords(&[10., 11.])])));
    for f in ds.features.iter() {
        assert_eq!(f.attrs, vec![Value::Text(text.clone()), Value::Null]);
    }
}

#[test]
fn unsplit_stops_at_branches_attribute_changes_and_near_endpoints() {
    let mut l = layer(GeometryType::Polyline);
    line(&mut l, &[&[0., 1.], &[1., 2.], &[1., 3.]], "branch");
    line(&mut l, &[&[5., 6.]], "a");
    line(&mut l, &[&[6., 7.]], "b");
    line(&mut l, &[&[7.0000000001, 8.]], "b");
    assert_eq!(dataset(run("unsplitLine", &l)).features.len(), 6);
    l.selected = vec![0];
    assert_eq!(dataset(run("unsplitLine", &l)).features.len(), 3);
}

#[test]
fn empty_parts_are_counted_nonfinite_and_wrong_types_are_errors() {
    for tool in ["splitLineAtVertices", "unsplitLine"] {
        let mut l = layer(GeometryType::Polyline);
        line(&mut l, &[&[0., 1.], &[], &[3.]], "keep");
        l.ds.push_next(None, vec![]);
        let r = run(tool, &l);
        assert!(r.messages.is_empty());
        assert_eq!(r.losses.len(), 1);
        assert_eq!(r.losses[0].code, rustgis_data::loss::LossCode::DroppedGeometry);
        assert!(r.losses[0].text.contains("skipped 3"));
        line(&mut l, &[&[f64::NAN, 1.]], "bad");
        assert!(rustgis_analysis::run(tool, &l, &json!({"input":"input"})).is_err());
    }
    let l = layer(GeometryType::Point);
    for tool in ["polygonToLine", "splitLineAtVertices", "unsplitLine"] {
        assert!(rustgis_analysis::run(tool, &l, &json!({"input":"input"})).is_err());
    }
}

/// Empty polygons and discarded rings count once, without counting their parent a second time.
#[test]
fn polygon_boundary_loss_counts_only_discarded_pieces() {
    let mut l = layer(GeometryType::Polygon);
    l.ds.push_next(Some(Geometry::Polygon(vec![vec![coords(&[0., 1., 0.])]])), vec![]);
    l.ds.push_next(Some(Geometry::Polygon(vec![vec![vec![]]])), vec![]);
    let r = run("polygonToLine", &l);
    assert!(r.messages.is_empty());
    assert_eq!(r.losses.len(), 1);
    assert_eq!(r.losses[0].code, rustgis_data::loss::LossCode::DroppedGeometry);
    assert!(r.losses[0].text.contains("skipped 1"));
    assert_eq!(dataset(r).features.len(), 1);
    l.ds.push_next(Some(Geometry::Polygon(vec![vec![], vec![coords(&[2., 3., 2.])]])), vec![]);
    let r = run("polygonToLine", &l);
    assert!(r.losses[0].text.contains("skipped 2"));
    assert_eq!(dataset(r).features.len(), 2);
}

/// Inserts `geometry` with the heights `z`, and the measures `m` when given.
fn tall(l: &mut Layer, geometry: Geometry, z: &[f64], m: Option<&[f64]>) {
    let zm = Zm::new(Some(z.to_vec()), m.map(<[f64]>::to_vec)).unwrap();
    l.ds.push_next_shape(Some(Shape::with_zm(geometry, zm).unwrap()), vec![Value::Text("same".into())]);
}

/// The heights of each output feature, `None` for one without.
fn heights(ds: &Dataset) -> Vec<Option<Vec<f64>>> {
    ds.features.rows().map(|row| row.zm().as_deref().and_then(Zm::z).map(<[f64]>::to_vec)).collect()
}

/// The Z and M losses of a run, with their codes.
fn zm_losses(r: &ToolResult) -> Vec<(LossCode, String)> {
    let zm = |c| matches!(c, LossCode::DroppedZm | LossCode::ApproximatedZm);
    r.losses.iter().filter(|l| zm(l.code)).map(|l| (l.code, l.text.clone())).collect()
}

#[test]
fn boundaries_and_segments_keep_the_height_of_each_vertex() {
    let mut l = layer(GeometryType::Polygon);
    // A closed ring, one too short to be a line, and one left open.
    let closed = coords(&[0., 1., 2., 0.]);
    let polygon = Geometry::Polygon(vec![vec![closed, coords(&[9.])], vec![coords(&[5., 6., 7.])]]);
    tall(&mut l, polygon, &[1., 2., f64::NAN, 1., 99., 5., 6., 7.], Some(&[10., 20., 30., 40., 99., 50., 60., 70.]));
    let r = run("polygonToLine", &l);
    assert!(zm_losses(&r).is_empty(), "{:?}", r.losses);
    let ds = dataset(r);
    let zm = ds.features.zm(0).unwrap();
    // The height not given stays none, and the ring closed here ends at its first vertex's.
    assert_eq!(*zm, Zm::new(Some(vec![1., 2., f64::NAN, 1., 5., 6., 7., 5.]), Some(vec![10., 20., 30., 40., 50., 60., 70., 50.])).unwrap());

    let mut l = layer(GeometryType::Polyline);
    tall(&mut l, Geometry::Line(vec![coords(&[0., 1., 1.]), coords(&[4.]), coords(&[5., 6.])]), &[1., 2., 3., 4., 5., 6.], None);
    line(&mut l, &[&[7., 8.]], "flat");
    let r = run("splitLineAtVertices", &l);
    assert!(zm_losses(&r).is_empty(), "{:?}", r.losses);
    assert_eq!(heights(&dataset(r)), [Some(vec![1., 2.]), Some(vec![2., 3.]), Some(vec![5., 6.]), None]);
}

#[test]
fn unsplit_joins_heights_in_the_line_order_and_says_what_it_drops() {
    let mut l = layer(GeometryType::Polyline);
    // The second line runs the other way, so its heights are taken from its end.
    tall(&mut l, Geometry::Line(vec![coords(&[0., 1., 2.])]), &[10., 11., 12.], None);
    tall(&mut l, Geometry::Line(vec![coords(&[4., 3., 2.])]), &[14., 13., 12.], None);
    let r = run("unsplitLine", &l);
    assert!(zm_losses(&r).is_empty(), "{:?}", r.losses);
    let ds = dataset(r);
    assert_eq!(ds.features.geometry(0).as_deref(), Some(&Geometry::Line(vec![coords(&[0., 1., 2., 3., 4.])])));
    assert_eq!(heights(&ds), [Some(vec![10., 11., 12., 13., 14.])]);

    // Joined where their heights differ: the first line's is kept, and it is said.
    tall(&mut l, Geometry::Line(vec![coords(&[4., 5.])]), &[20., 21.], None);
    let r = run("unsplitLine", &l);
    let said = zm_losses(&r);
    assert!(matches!(&said[..], [(LossCode::DroppedZm, text)] if text.starts_with("Unsplit Line: 1 end(s)")), "{said:?}");
    assert_eq!(heights(&dataset(r)), [Some(vec![10., 11., 12., 13., 14., 21.])]);

    // The new end has no source height. The junction still has the preceding line's value.
    line(&mut l, &[&[5., 6.]], "same");
    let r = run("unsplitLine", &l);
    let said = zm_losses(&r);
    assert!(matches!(&said[..], [(LossCode::DroppedZm, text)] if text.starts_with("Unsplit Line: 1 end(s)")), "{said:?}");
    let out = dataset(r);
    let values = out.features.zm(0).unwrap();
    assert_eq!(values.z().unwrap().split_last().unwrap().1, [10., 11., 12., 13., 14., 21.]);
    assert!(values.z().unwrap().last().unwrap().is_nan());

    // Conflicts from two joined lines are reported together.
    tall(&mut l, Geometry::Line(vec![coords(&[20., 21.])]), &[1., 2.], None);
    tall(&mut l, Geometry::Line(vec![coords(&[21., 22.])]), &[3., 4.], None);
    let said = zm_losses(&run("unsplitLine", &l));
    assert!(matches!(&said[..], [(LossCode::DroppedZm, text)] if text.starts_with("Unsplit Line: 2 end(s)")), "{said:?}");

    // 0 and -0 are one height, and a missing one is missing however it is written.
    let mut l = layer(GeometryType::Polyline);
    tall(&mut l, Geometry::Line(vec![coords(&[0., 1.])]), &[5., 0.], Some(&[1., f64::NAN]));
    tall(&mut l, Geometry::Line(vec![coords(&[1., 2.])]), &[-0., 5.], Some(&[-f64::NAN, 1.]));
    assert!(zm_losses(&run("unsplitLine", &l)).is_empty());
}

#[test]
fn points_at_vertices_have_their_heights() {
    let mut l = layer(GeometryType::Polygon);
    let polygon = Geometry::Polygon(vec![vec![coords(&[0., 1., 2., 0.]), vec![], coords(&[3., 4., 5.])]]);
    tall(&mut l, polygon.clone(), &[1., 2., 3., 1., 4., 5., 6.], None);
    let r = run("featureVerticesToPoints", &l);
    assert!(zm_losses(&r).is_empty(), "{:?}", r.losses);
    assert_eq!(heights(&dataset(r)), [1., 2., 3., 4., 5., 6.].map(|z| Some(vec![z])));
    // Closed at -0 and started at 0: one height.
    let mut level = layer(GeometryType::Polygon);
    tall(&mut level, polygon.clone(), &[0., 2., 3., -0., 4., 5., 6.], None);
    assert!(zm_losses(&run("featureVerticesToPoints", &level)).is_empty());
    // A ring that closes at another height than it starts at: that one has no point.
    tall(&mut l, polygon, &[1., 2., 3., 8., 4., 5., 6.], None);
    let said = zm_losses(&run("featureVerticesToPoints", &l));
    assert!(matches!(&said[..], [(LossCode::DroppedZm, text)] if text.contains("1 ring(s)")), "{said:?}");

    let mut l = layer(GeometryType::Point);
    tall(&mut l, Geometry::MultiPoint(coords(&[1., 2.])), &[7., 8.], Some(&[f64::NAN, 9.]));
    let ds = dataset(run("featureVerticesToPoints", &l));
    assert_eq!(heights(&ds), [Some(vec![7.]), Some(vec![8.])]);
    assert_eq!(ds.features.zm(1).as_deref().and_then(Zm::m), Some(&[9.][..]));
}

#[test]
fn points_along_a_line_have_the_height_between_its_vertices() {
    // Along a meridian, two vertices at one place where the height steps, then none given.
    let at = |lats: &[f64]| lats.iter().map(|y| Coord::new(10., *y)).collect::<Vec<_>>();
    let mut l = layer(GeometryType::Polyline);
    let parts = Geometry::Line(vec![at(&[50.]), at(&[0., 1., 1., 2., 3.])]);
    tall(&mut l, parts, &[77., 0., 100., 200., 300., f64::NAN], None);
    let length = rustgis_geom::wgs84_inverse(Coord::new(10., 0.), Coord::new(10., 1.)).0;
    let params = json!({"input": "input", "distance": length / 2., "units": "Meters"});
    let r = rustgis_analysis::run("pointsAlongLines", &l, &params).unwrap();
    let said = zm_losses(&r);
    // Those halfway along the first edge and the second, and the one a little short of the second's
    // end: a degree of latitude is longer the farther from the equator.
    let both = |text: &str| text.starts_with("Points Along Lines: 3 point(s)") && text.contains("; 2 point(s) have no Z or M value");
    assert!(matches!(&said[..], [(LossCode::ApproximatedZm, text)] if both(text)), "{said:?}");
    let got: Vec<f64> = heights(&dataset(r)).into_iter().map(|z| z.unwrap()[0]).collect();
    assert_eq!(got.len(), 7, "{got:?}");
    // At a vertex its own height, where two meet the one the line leaves with.
    for (got, want) in got.iter().zip([0., 50., 200., 250., 300., f64::NAN, f64::NAN]) {
        assert!((got - want).abs() < 0.1 || (got.is_nan() && want.is_nan()), "{got} {want}");
    }
    // Between a vertex with a height and one without, nothing is worked out: only the points left
    // without one are said.
    let mut part = layer(GeometryType::Polyline);
    tall(&mut part, Geometry::Line(vec![at(&[0., 1.])]), &[5., f64::NAN], None);
    let said = zm_losses(&rustgis_analysis::run("pointsAlongLines", &part, &params).unwrap());
    assert!(
        matches!(&said[..], [(LossCode::ApproximatedZm, text)] if text.contains("point(s) have no Z") && !text.contains("interpolated")),
        "{said:?}"
    );
    // A vertex a tenth of a millimetre or so from the one before is passed over, and so is its
    // height: the point there has that of the vertex kept.
    let mut near = layer(GeometryType::Polyline);
    tall(&mut near, Geometry::Line(vec![at(&[0., 1e-9, 1.])]), &[10., 20., 10.], None);
    let r = rustgis_analysis::run("pointsAlongLines", &near, &params).unwrap();
    assert!(zm_losses(&r).is_empty(), "{:?}", r.losses);
    assert!(heights(&dataset(r)).iter().all(|z| z.as_deref() == Some(&[10.][..])));
    // The same line in x and y alone says nothing.
    let mut flat = layer(GeometryType::Polyline);
    flat.ds.push_next(Some(Geometry::Line(vec![at(&[0., 1., 2., 3.])])), vec![]);
    let r = rustgis_analysis::run("pointsAlongLines", &flat, &params).unwrap();
    assert!(zm_losses(&r).is_empty(), "{:?}", r.losses);
    assert!(dataset(r).features.rows().all(|row| row.zm().is_none()));
}

/// The heights a tool keeps or works out are in the vertical system its input's are in; a result in
/// x and y has none to record it of.
#[test]
fn a_result_with_heights_records_their_vertical_system() {
    let mut l = layer(GeometryType::Polyline);
    let at = |lats: &[f64]| lats.iter().map(|y| Coord::new(10., *y)).collect::<Vec<_>>();
    tall(&mut l, Geometry::Line(vec![at(&[0., 1., 2.])]), &[1., 2., 3.], None);
    for block in [None, Some(CrsBlock::unknown()), Some(CrsBlock::vertical(NAVD88).unwrap())] {
        l.ds.crs_block.clone_from(&block);
        for (tool, params) in [
            ("splitLineAtVertices", json!({})),
            ("unsplitLine", json!({})),
            ("featureVerticesToPoints", json!({})),
            ("checkGeometry", json!({})),
            ("pointsAlongLines", json!({"distance": 50_000, "units": "Meters"})),
        ] {
            let r = run_with(tool, &l, params);
            assert!(r.losses.iter().all(|l| l.code == LossCode::ApproximatedZm), "{tool}: {:?}", r.losses);
            let ds = dataset(r);
            assert_eq!(ds.features.any_zm(), !ds.features.is_empty(), "{tool}");
            assert!(ds.features.is_empty() || ds.crs_block == block, "{tool}: {:?}", ds.crs_block);
        }
        let flat = dataset(run_with("buffer", &l, json!({"distance": 1})));
        assert!(!flat.features.any_zm() && flat.crs_block.is_none());
    }
}

/// A PROJJSON vertical system, as a project records one.
const NAVD88: &str = r#"{"type": "VerticalCRS", "name": "NAVD88 height",
    "datum": {"type": "VerticalReferenceFrame", "name": "North American Vertical Datum 1988"},
    "coordinate_system": {"subtype": "vertical", "axis": [
        {"name": "Gravity-related height", "abbreviation": "H", "direction": "up", "unit": "metre"}]},
    "id": {"authority": "EPSG", "code": 5703}}"#;

/// Runs `tool` over the layer `input` with `params` beside it.
fn run_with(tool: &str, l: &Layer, mut params: serde_json::Value) -> ToolResult {
    params["input"] = json!("input");
    rustgis_analysis::run(tool, l, &params).unwrap()
}

/// Every built-in tool that writes features made of its input's says what it does with heights;
/// one added without saying so fails here.
#[test]
fn every_tool_says_what_it_does_with_heights() {
    // Those that write a table, a selection, a raster or a file, or features not made of an input's.
    const NO_FEATURES: [&str; 22] = [
        "compareRepairs",
        "odCostMatrix",
        "transitTravelTimes",
        "transitIsochrone",
        "streetsFromOsm",
        "xyTableToPoint",
        "tissot",
        "selectByLocation",
        "selectByAttributes",
        "summaryStatistics",
        "pivotTable",
        "tabulateIntersection",
        "lidarGrid",
        "idwInterpolation",
        "kriging",
        "tabulateArea",
        "checkDem",
        "contour",
        "textureShading",
        "rasterToPmtiles",
        "vectorToPmtiles",
        "kernelDensity",
    ];
    for tool in rustgis_analysis::published_tools() {
        assert_ne!(tool.heights().is_some(), NO_FEATURES.contains(&tool.id), "{}: say in heights.rs what it does with heights", tool.id);
    }
}

/// What a run says of Z and M values.
fn drops(r: &ToolResult) -> Vec<String> {
    zm_losses(r).into_iter().map(|(_, text)| text).collect()
}

/// Simplify keeps the height and measure of each vertex it keeps, those of a ring's closing vertex
/// too, and of a ring left open its first's; with Preserve Topology that ring stays open.
#[test]
fn simplify_keeps_the_height_of_each_vertex_it_keeps() {
    let c = Coord::new;
    let mut lines = layer(GeometryType::Polyline);
    let bent = vec![c(0.0, 0.0), c(1.0, 0.0), c(2.0, 0.0), c(2.0, 1.0)];
    // A part of one vertex is left out, and its height with it.
    let parts = Geometry::Line(vec![bent.clone(), vec![c(9.0, 9.0)], bent]);
    tall(&mut lines, parts, &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, f64::NAN, 9.0], Some(&[0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]));
    let r = run_with("simplify", &lines, json!({"tolerance": 1}));
    assert!(drops(&r).is_empty(), "{:?}", r.losses);
    let ds = dataset(r);
    let zm = ds.features.zm(0).unwrap();
    assert_eq!(zm.m(), Some(&[0.0, 2.0, 3.0, 5.0, 7.0, 8.0][..]));
    let z = zm.z().unwrap();
    assert!(z[..4] == [1.0, 3.0, 4.0, 6.0] && z[4].is_nan() && z[5] == 9.0, "{z:?}");

    let mut polygons = layer(GeometryType::Polygon);
    let square = [c(0.0, 0.0), c(1.0, 0.0), c(2.0, 0.0), c(2.0, 2.0), c(0.0, 2.0)];
    let closed: Vec<Coord> = square.iter().chain(square.first()).copied().collect();
    tall(
        &mut polygons,
        Geometry::Polygon(vec![vec![closed], vec![], vec![square.iter().map(|p| c(p.x + 10.0, p.y)).collect()]]),
        &[1.0, 2.0, 3.0, 4.0, 5.0, 9.0, 1.0, 2.0, 3.0, 4.0, 5.0],
        None,
    );
    for preserve in [false, true] {
        let r = run_with("simplify", &polygons, json!({"tolerance": 1, "preserveTopology": preserve}));
        assert!(drops(&r).is_empty(), "{preserve}: {:?}", r.losses);
        let ds = dataset(r);
        let z = heights(&ds).remove(0).unwrap();
        assert_eq!(z[..5], [1.0, 3.0, 4.0, 5.0, 9.0], "{preserve}");
        let open = [1.0, 3.0, 4.0, 5.0, 1.0];
        assert_eq!(z[5..], open[..if preserve { 4 } else { 5 }], "{preserve}");
    }
    // Two vertices at one place: the height is the one kept's, with Preserve Topology too.
    let mut upright = layer(GeometryType::Polygon);
    let ring = vec![c(0.0, 0.0), c(2.0, 0.0), c(2.0, 0.0), c(2.0, 2.0), c(0.0, 2.0), c(0.0, 0.0)];
    tall(&mut upright, Geometry::Polygon(vec![vec![ring]]), &[10.0, 20.0, 30.0, 40.0, 50.0, 60.0], None);
    let [plain, preserved] = [false, true].map(|preserve| {
        let r = run_with("simplify", &upright, json!({"tolerance": 1, "preserveTopology": preserve}));
        heights(&dataset(r))
    });
    assert_eq!(plain, [Some(vec![10.0, 30.0, 40.0, 50.0, 60.0])]);
    assert_eq!(preserved, plain);
}

#[test]
fn unrounded_geographic_line_centroids_keep_working_plane_values() {
    let c = Coord::new;
    let mut source = layer(GeometryType::Polyline);
    for end_y in [0.0, 1.0] {
        tall(&mut source, Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, end_y)]]), &[0.0, 10.0], Some(&[20.0, 10.0]));
    }
    let result = run_with("featureToPoint", &source, json!({"location": "centroid"}));
    let losses = zm_losses(&result);
    assert!(matches!(&losses[..], [(LossCode::ApproximatedZm, text)] if text.contains("2 point(s)")), "{losses:?}");
    let out = dataset(result);
    for row in out.features.rows() {
        let values = row.zm().unwrap();
        assert!((values.z().unwrap()[0] - 5.0).abs() < 1e-9, "{values:?}");
        assert!((values.m().unwrap()[0] - 15.0).abs() < 1e-9, "{values:?}");
    }
}

#[test]
fn unrounded_line_centroid_near_origin_keeps_values_from_distant_endpoints() {
    let c = Coord::new;
    let mut source = layer(GeometryType::Polyline);
    source.ds.held_in = rustgis_data::raster::Crs::Epsg(3857);
    let line = Geometry::Line(vec![vec![c(-10_000_000.0, -10_000_000.0), c(10_000_000.002, 10_000_000.001)]]);
    tall(&mut source, line, &[0.0, 10.0], Some(&[20.0, 10.0]));
    let result = run_with("featureToPoint", &source, json!({"location": "centroid"}));
    let losses = zm_losses(&result);
    assert!(matches!(&losses[..], [(LossCode::ApproximatedZm, text)] if text.contains("1 point(s)")), "{losses:?}");
    let out = dataset(result);
    let values = out.features.zm(0).unwrap();
    assert!((values.z().unwrap()[0] - 5.0).abs() < 1e-9, "{values:?}");
    assert!((values.m().unwrap()[0] - 15.0).abs() < 1e-9, "{values:?}");
}

#[test]
fn unsplit_reconciles_ordinates_at_a_closed_chain_join() {
    let c = Coord::new;
    for seed in [f64::NAN, 3.0] {
        let mut source = layer(GeometryType::Polyline);
        for (from, to, z, m) in [
            (c(0.0, 0.0), c(1.0, 0.0), [seed, 1.0], [30.0, 20.0]),
            (c(1.0, 0.0), c(1.0, 1.0), [1.0, 2.0], [20.0, 10.0]),
            (c(1.0, 1.0), c(0.0, 0.0), [2.0, 6.0], [10.0, 30.0]),
        ] {
            tall(&mut source, Geometry::Line(vec![vec![from, to]]), &z, Some(&m));
        }
        let result = run("unsplitLine", &source);
        let losses = zm_losses(&result);
        if seed.is_nan() {
            assert!(losses.is_empty(), "{losses:?}");
        } else {
            assert!(matches!(&losses[..], [(LossCode::DroppedZm, text)] if text.contains("1 end(s)")), "{losses:?}");
        }
        let out = dataset(result);
        let values = out.features.zm(0).unwrap();
        let end = if seed.is_nan() { 6.0 } else { seed };
        assert_eq!(values.z().unwrap(), [end, 1.0, 2.0, end]);
        assert_eq!(values.m().unwrap(), [30.0, 20.0, 10.0, 30.0]);
    }
}

#[test]
fn unrounded_envelope_leaves_nearby_corners_empty() {
    let c = Coord::new;
    let mut source = layer(GeometryType::Point);
    tall(&mut source, Geometry::MultiPoint(vec![c(0.0, 0.001), c(1e6, 0.0)]), &[0.0, -20.0], Some(&[10.0, 2.0]));
    let result = run("featureEnvelopeToPolygon", &source);
    let losses = zm_losses(&result);
    assert!(matches!(&losses[..], [(LossCode::DroppedZm, text)] if text.contains("3 point(s)")), "{losses:?}");
    let out = dataset(result);
    let values = out.features.zm(0).unwrap();
    let expected =
        Zm::new(Some(vec![f64::NAN, -20.0, f64::NAN, 0.0, f64::NAN]), Some(vec![f64::NAN, 2.0, f64::NAN, 10.0, f64::NAN])).unwrap();
    assert_eq!(*values, expected);
}

#[test]
fn unrounded_line_centroid_interpolates_between_nearby_vertices() {
    let c = Coord::new;
    let mut source = layer(GeometryType::Polyline);
    source.ds.held_in = rustgis_data::raster::Crs::Epsg(3857);
    tall(
        &mut source,
        Geometry::Line(vec![vec![c(-1e6, 0.0), c(-0.0001, 0.0), c(0.0001, 0.0), c(1e6, 0.0)]]),
        &[0.0, 10.0, 30.0, 40.0],
        Some(&[80.0, 60.0, 20.0, 0.0]),
    );
    let result = run_with("featureToPoint", &source, json!({"location": "centroid"}));
    let losses = zm_losses(&result);
    assert!(matches!(&losses[..], [(LossCode::ApproximatedZm, text)] if text.contains("1 point(s)")), "{losses:?}");
    let out = dataset(result);
    let values = out.features.zm(0).unwrap();
    assert!((values.z().unwrap()[0] - 20.0).abs() < 1e-6, "{values:?}");
    assert!((values.m().unwrap()[0] - 40.0).abs() < 1e-6, "{values:?}");
}

#[test]
fn dissolve_keeps_constant_ordinates_without_a_conflict() {
    let c = Coord::new;
    let mut source = layer(GeometryType::Polyline);
    for x in [0.0, 6.0] {
        tall(&mut source, Geometry::Line(vec![vec![c(x, 0.0), c(x + 100.0, 0.0)]]), &[10.0; 2], Some(&[-10.0; 2]));
    }
    let result = run("dissolve", &source);
    assert!(result.losses.iter().all(|l| l.code != LossCode::DroppedZm), "{:?}", result.losses);
    let out = dataset(result);
    let row = out.features.row(0).unwrap();
    let mut has_overlap_endpoint = false;
    row.for_each_coord(|point| has_overlap_endpoint |= point.x == 6.0);
    assert!(has_overlap_endpoint);
    let values = row.zm().unwrap();
    assert!(values.z().unwrap().iter().all(|&z| z == 10.0), "{values:?}");
    assert!(values.m().unwrap().iter().all(|&m| m == -10.0), "{values:?}");
}

#[test]
fn dissolve_counts_differing_values_within_one_input_row() {
    let c = Coord::new;
    let ab = vec![c(0.0, 0.0), c(10.0, 0.0)];
    for (parts, values, expected, count) in [
        (vec![vec![ab[0], ab[1], ab[0]]], vec![0.0, 10.0, 20.0], [0.0, 10.0], 1),
        (vec![ab.clone(), ab.clone()], vec![1.0, 1.0, 50.0, 50.0], [1.0, 1.0], 2),
        (vec![ab.clone(), ab.clone()], vec![1.0; 4], [1.0, 1.0], 0),
    ] {
        let mut source = layer(GeometryType::Polyline);
        tall(&mut source, Geometry::Line(parts), &values, None);
        let result = run("dissolve", &source);
        let drops = result.losses.iter().filter(|loss| loss.code == LossCode::DroppedZm).collect::<Vec<_>>();
        if count > 0 {
            assert!(matches!(&drops[..], [drop] if drop.text.contains(&format!("{count} point(s) lost"))), "{drops:?}");
        } else {
            assert!(drops.is_empty(), "{drops:?}");
        }
        let out = dataset(result);
        assert_eq!(out.features.zm(0).unwrap().z().unwrap(), expected);
    }
}

#[test]
fn envelope_counts_a_differing_value_at_one_corner() {
    let c = Coord::new;
    let corner = c(0.0, 0.0);
    let mut source = layer(GeometryType::Polyline);
    tall(&mut source, Geometry::Line(vec![vec![corner, c(2.0, 2.0), corner]]), &[1.0, 2.0, 50.0], None);
    let result = run("featureEnvelopeToPolygon", &source);
    let losses = zm_losses(&result);
    assert!(matches!(&losses[..], [(LossCode::DroppedZm, notice)] if notice.contains("1 point(s) lost")), "{losses:?}");
    let out = dataset(result);
    let row = out.features.row(0).unwrap();
    let mut ordinal = 0;
    row.for_each_coord(|at| {
        if at == corner {
            assert_eq!(row.zm().unwrap().z().unwrap()[ordinal], 1.0);
        }
        ordinal += 1;
    });
}

#[test]
fn point_counts_differing_values_across_parts_and_coincident_multipoints() {
    let c = Coord::new;
    for (kind, geometry, values) in [
        (
            GeometryType::Polyline,
            Geometry::Line(vec![vec![c(-1.0, 0.0), c(1.0, 0.0)], vec![c(0.0, -1.0), c(0.0, 1.0)]]),
            vec![0.0, 0.0, 50.0, 50.0],
        ),
        (GeometryType::Point, Geometry::MultiPoint(vec![c(0.0, 0.0), c(0.0, 0.0)]), vec![0.0, 50.0]),
    ] {
        let mut source = layer(kind);
        source.ds.held_in = rustgis_data::raster::Crs::Epsg(3857);
        tall(&mut source, geometry, &values, None);
        let result = run_with("featureToPoint", &source, json!({"location": "centroid"}));
        let drops = result.losses.iter().filter(|loss| loss.code == LossCode::DroppedZm).collect::<Vec<_>>();
        assert!(matches!(&drops[..], [drop] if drop.text.contains("1 point(s) lost")), "{drops:?}");
        let out = dataset(result);
        assert_eq!(out.features.zm(0).unwrap().z().unwrap(), [0.0]);
    }
}

#[test]
fn unrounded_dissolve_keeps_very_close_parallel_lines_separate() {
    let c = Coord::new;
    let mut source = layer(GeometryType::Polyline);
    tall(&mut source, Geometry::Line(vec![vec![c(0.0, 0.0), c(1e6, 0.0)]]), &[0.0, -10.0], Some(&[11.0, 9.0]));
    tall(&mut source, Geometry::Line(vec![vec![c(0.0, 0.0005), c(1e6, 0.0005)]]), &[90.0, 80.0], Some(&[8.0, 7.0]));
    let result = run("dissolve", &source);
    let losses = zm_losses(&result);
    assert!(losses.is_empty(), "{losses:?}");
    let out = dataset(result);
    let row = out.features.row(0).unwrap();
    let mut values = Vec::new();
    row.for_each_coord(|coord| {
        values.push(match (coord.y == 0.0, coord.x == 0.0) {
            (true, true) => (0.0, 11.0),
            (true, false) => (-10.0, 9.0),
            (false, true) => (90.0, 8.0),
            (false, false) => (80.0, 7.0),
        })
    });
    assert_eq!(values.len(), 4);
    let zm = row.zm().unwrap();
    assert_eq!(zm.z().unwrap(), values.iter().map(|v| v.0).collect::<Vec<_>>());
    assert_eq!(zm.m().unwrap(), values.iter().map(|v| v.1).collect::<Vec<_>>());
}

#[test]
fn overlay_features_keep_values_in_their_own_vertical_systems() {
    struct Two(Layer, Layer);
    impl Inputs for Two {
        fn dataset(&self, name: &str) -> Option<&Dataset> {
            match name {
                "input" => Some(&self.0.ds),
                "overlay" => Some(&self.1.ds),
                _ => None,
            }
        }

        fn selection(&self, _: &str) -> &[usize] {
            &[]
        }
    }

    let make = |x, z, m, system| {
        let mut source = layer(GeometryType::Polygon);
        source.ds.record_vertical(Some(system));
        let c = Coord::new;
        let ring = vec![c(x, 0.0), c(x + 1.0, 0.0), c(x + 1.0, 1.0), c(x, 1.0), c(x, 0.0)];
        tall(&mut source, Geometry::Polygon(vec![vec![ring]]), &[z; 5], Some(&[m; 5]));
        source
    };
    let sources = Two(make(0.0, -5.0, 8.0, CrsBlock::of_epsg(5703).unwrap()), make(4.0, 20.0, 3.0, CrsBlock::ellipsoidal()));
    for (id, parameter) in [("union", "overlay"), ("symmetricalDifference", "overlay"), ("update", "update")] {
        let mut params = json!({"input":"input"});
        params[parameter] = json!("overlay");
        let result = rustgis_analysis::run(id, &sources, &params).unwrap();
        assert_eq!(result.losses.iter().filter(|l| l.code == LossCode::DroppedVerticalCrs).count(), 1, "{id}: {:?}", result.losses);
        assert!(zm_losses(&result).is_empty(), "{id}: {:?}", result.losses);
        let made = dataset(result);
        assert_eq!(made.crs_block, Some(CrsBlock::unknown()), "{id}");
        assert_eq!(made.features.len(), 2, "{id}");
        for row in made.features.rows() {
            let extent = row.geometry().unwrap().extent();
            let (z, m) = if extent.min_x < 2.0 { (-5.0, 8.0) } else { (20.0, 3.0) };
            let values = row.zm().unwrap();
            assert_eq!(values.z().unwrap(), [z; 5], "{id}");
            assert_eq!(values.m().unwrap(), [m; 5], "{id}");
        }
    }
}

/// A hull corner keeps its source vertex's height. A flat point only affects Z if it becomes a
/// corner, so a flat point inside a hull changes none of its values.
#[test]
fn a_hull_has_the_heights_of_the_vertices_it_is_made_of() {
    let c = Coord::new;
    let z_at = |c: Coord| 10.0 * c.x.round() + c.y.round();
    let check = |ds: &Dataset| {
        for row in ds.features.rows() {
            let mut want = Vec::new();
            row.geometry().unwrap().for_each_coord(|c| want.push(z_at(c)));
            assert_eq!(row.zm().as_deref().and_then(Zm::z), Some(want.as_slice()));
        }
    };
    let mut l = layer(GeometryType::Point);
    // A square with a point inside; two points on one line with a third; points in one place.
    for points in [
        vec![c(0.0, 0.0), c(1.0, 1.0), c(2.0, 0.0), c(2.0, 2.0), c(0.0, 2.0)],
        vec![c(5.0, 0.0), c(6.0, 0.0), c(8.0, 0.0)],
        vec![c(3.0, 4.0), c(3.0, 4.0)],
    ] {
        let z: Vec<f64> = points.iter().map(|&c| z_at(c)).collect();
        tall(&mut l, Geometry::MultiPoint(points), &z, None);
    }
    let r = run_with("convexHull", &l, json!({"group": "None"}));
    assert!(drops(&r).is_empty(), "{:?}", r.losses);
    let ds = dataset(r);
    assert_eq!(ds.features.len(), 3);
    check(&ds);
    let r = run_with("convexHull", &l, json!({"group": "All"}));
    assert!(drops(&r).is_empty(), "{:?}", r.losses);
    let ds = dataset(r);
    assert_eq!(ds.features.len(), 1);
    check(&ds);
    // A flat point inside the hull leaves the corners' heights alone.
    l.ds.push_next(Some(Geometry::MultiPoint(vec![c(1.0, 1.0)])), vec![Value::Null]);
    let r = run_with("convexHull", &l, json!({"group": "All"}));
    assert!(drops(&r).is_empty(), "{:?}", r.losses);
    check(&dataset(r));

    // A flat corner remains empty while the other corners still have heights.
    l.ds.push_next(Some(Geometry::MultiPoint(vec![c(12.0, 3.0)])), vec![Value::Null]);
    let r = run_with("convexHull", &l, json!({"group": "All"}));
    let said = drops(&r);
    assert!(matches!(&said[..], [text] if text.contains("hull corner(s) have a missing value")), "{said:?}");
    assert!(!said[0].contains("0 feature(s)") && !said[0].contains("0 corner(s) keep"), "{said:?}");
    let out = dataset(r);
    let geometry = out.features.geometry(0).unwrap();
    let zm = out.features.zm(0).unwrap();
    let mut values = zm.z().unwrap().iter();
    geometry.for_each_coord(|c| {
        let z = *values.next().unwrap();
        if (c.x - 12.0).abs() < 0.0001 {
            assert!(z.is_nan());
        } else {
            assert_eq!(z, z_at(c));
        }
    });
}

struct OverlayLayers(Dataset, Dataset);

impl Inputs for OverlayLayers {
    fn dataset(&self, name: &str) -> Option<&Dataset> {
        match name {
            "input" => Some(&self.0),
            "mask" => Some(&self.1),
            _ => None,
        }
    }

    fn selection(&self, _: &str) -> &[usize] {
        &[]
    }
}

#[test]
fn overlay_counts_mask_values_blocked_by_a_different_vertical_system() {
    use rustgis_data::loss::LossCode;

    let square = |x, y, d| {
        let c = Coord::new;
        Geometry::Polygon(vec![vec![vec![c(x, y), c(x + d, y), c(x + d, y + d), c(x, y + d), c(x, y)]]])
    };
    for with_values in [true, false] {
        let mut input = layer(GeometryType::Polygon);
        input.ds.push_next(Some(square(0.0, 0.0, 4.0)), vec![Value::Null]);
        let mut mask = layer(GeometryType::Polygon);
        let other = square(2.0, 1.0, 4.0);
        if with_values {
            tall(&mut input, square(10.0, 10.0, 1.0), &[5.0; 5], Some(&[12.0; 5]));
            tall(&mut mask, other, &[23.0; 5], Some(&[9.0; 5]));
        } else {
            input.ds.push_next(Some(square(10.0, 10.0, 1.0)), vec![Value::Null]);
            mask.ds.push_next(Some(other), vec![Value::Null]);
        }
        input.ds.crs_block = Some(CrsBlock::vertical(NAVD88).unwrap());
        mask.ds.crs_block = Some(CrsBlock::of_epsg(5702).unwrap());
        let inputs = OverlayLayers(input.ds, mask.ds);
        let r = rustgis_analysis::run("union", &inputs, &json!({"input": "input", "overlay": "mask"})).unwrap();
        let losses = r.losses.iter().filter(|l| l.code == LossCode::DroppedZm).collect::<Vec<_>>();
        let Output::Layer(out) = &r.output else { panic!("expected a layer") };
        let overlap = out.features.row(0).unwrap();
        assert!(!overlap.has_zm(), "the overlap belongs to the flat input");
        let mut points = 0;
        overlap.for_each_coord(|c| {
            if (c.x - 2.0).abs() < 1e-5 || (c.y - 1.0).abs() < 1e-5 {
                points += 1;
            }
        });
        assert!((3..=4).contains(&points), "{points} vertices on valued overlay edges");
        assert_eq!(out.features.rows().filter(|f| f.has_zm()).count(), if with_values { 2 } else { 0 });
        if with_values {
            assert!(
                matches!(&losses[..], [notice] if notice.text.contains(&format!("{points} point(s)")) && notice.text.contains("vertical systems")),
                "{losses:?}"
            );
        } else {
            assert!(losses.is_empty(), "{losses:?}");
        }
    }
}

#[test]
fn union_counts_unrecorded_overlay_values_and_keeps_compatible_ones() {
    use rustgis_data::loss::LossCode;

    let square = |x, y, d| {
        let c = Coord::new;
        Geometry::Polygon(vec![vec![vec![c(x, y), c(x + d, y), c(x + d, y + d), c(x, y + d), c(x, y)]]])
    };
    let mut input = layer(GeometryType::Polygon);
    input.ds.push_next(Some(square(0.0, 0.0, 10.0)), vec![Value::Null]);
    let mut mask = layer(GeometryType::Polygon);
    tall(&mut mask, square(2.0, 2.0, 1.0), &[23.0; 5], Some(&[9.0; 5]));
    tall(&mut mask, square(20.0, 20.0, 1.0), &[45.0; 5], Some(&[7.0; 5]));
    let mut inputs = OverlayLayers(input.ds, mask.ds);
    let changed_vertical =
        |notice: &rustgis_data::loss::LossMessage| notice.code == LossCode::DroppedZm && notice.text.contains("vertical systems");
    for (tool, parameter, kept) in [("symmetricalDifference", "overlay", 1), ("update", "update", 2), ("identity", "overlay", 0)] {
        let result = rustgis_analysis::run(tool, &inputs, &json!({"input":"input", (parameter):"mask"})).unwrap();
        assert!(result.losses.iter().all(|l| l.code != LossCode::DroppedZm), "{tool}: {:?}", result.losses);
        let out = dataset(result);
        assert_eq!(out.features.rows().filter(|row| row.has_zm()).count(), kept, "{tool}");
    }
    let p = json!({"input":"input","overlay":"mask"});
    let result = rustgis_analysis::run("union", &inputs, &p).unwrap();
    let losses = result.losses.iter().filter(|l| changed_vertical(l)).collect::<Vec<_>>();
    assert!(matches!(&losses[..], [notice] if notice.text.contains("5 point(s)")), "{:?}", result.losses);
    let out = dataset(result);
    assert_eq!(out.features.rows().filter(|row| row.has_zm()).count(), 1);
    assert!(out.features.rows().any(|row| row.zm().is_some_and(|zm| zm.z() == Some(&[45.0; 5]))));

    let vertical = CrsBlock::vertical(NAVD88).unwrap();
    inputs.0.crs_block = Some(vertical.clone());
    inputs.1.crs_block = Some(vertical);
    let result = rustgis_analysis::run("union", &inputs, &p).unwrap();
    assert!(!result.losses.iter().any(changed_vertical), "{:?}", result.losses);
    let out = dataset(result);
    let inside = out.features.rows().find(|row| row.geometry().is_some_and(|g| (g.extent().min_x - 2.0).abs() < 1e-5)).unwrap();
    let values = inside.zm().unwrap();
    assert_eq!(values.z().unwrap(), [23.0; 5]);
    assert_eq!(values.m().unwrap(), [9.0; 5]);
}

fn overlay_square(x: f64, y: f64, values: [Option<f64>; 2], crs: Option<CrsBlock>) -> Dataset {
    let c = Coord::new;
    let g = Geometry::Polygon(vec![vec![vec![c(x, y), c(x + 4.0, y), c(x + 4.0, y + 4.0), c(x, y + 4.0), c(x, y)]]]);
    let [z, m] = values.map(|v| v.map(|v| vec![v; 5]));
    let shape = if z.is_some() || m.is_some() { Shape::with_zm(g, Zm::new(z, m).unwrap()).unwrap() } else { Shape::flat(g) };
    let mut ds = Dataset::new("square", GeometryType::Polygon, vec![]);
    ds.crs_block = crs;
    ds.push_next_shape(Some(shape), vec![]);
    ds
}

#[test]
fn union_counts_missing_overlay_dimensions_at_coincident_boundaries() {
    let input_crs = CrsBlock::vertical(NAVD88).unwrap();
    let mask_crs = CrsBlock::of_epsg(5702).unwrap();
    let params = json!({"input":"input","overlay":"mask"});
    for (input, mask, systems) in [([Some(10.0), None], [None, Some(40.0)], [None, None])].into_iter().chain(
        [[None, None], [None, Some(20.0)], [Some(10.0), None]].into_iter().flat_map(|input| {
            let systems = [Some(input_crs.clone()), Some(mask_crs.clone())];
            [[Some(30.0), None], [None, Some(40.0)], [Some(30.0), Some(40.0)], [None, None]]
                .into_iter()
                .map(move |mask| (input, mask, systems.clone()))
        }),
    ) {
        let [input_crs, mask_crs] = systems;
        let layers = OverlayLayers(overlay_square(0.0, 0.0, input, input_crs), overlay_square(0.0, 0.0, mask, mask_crs));
        let result = rustgis_analysis::run("union", &layers, &params).unwrap();
        let losses = result.losses.iter().filter(|l| l.code == LossCode::DroppedZm).collect::<Vec<_>>();
        let blocked = input.into_iter().zip(mask).any(|(kept, offered)| kept.is_none() && offered.is_some());
        if blocked {
            assert!(
                matches!(&losses[..], [notice] if notice.text.contains("5 point(s)") && notice.text.contains("vertical systems")),
                "input {input:?}, mask {mask:?}: {losses:?}"
            );
        } else {
            assert!(losses.is_empty(), "input {input:?}, mask {mask:?}: {losses:?}");
        }
        let out = dataset(result);
        assert_eq!(out.features.len(), 1);
        let values = out.features.row(0).unwrap().zm();
        let kept = [values.as_ref().and_then(|v| v.z()), values.as_ref().and_then(|v| v.m())];
        let expected = input.map(|v| v.map(|v| [v; 5]));
        assert_eq!(kept, expected.each_ref().map(|v| v.as_ref().map(|v| v.as_slice())));
    }
}

#[test]
fn overlay_tools_keep_ordinate_ownership_without_a_shared_vertical_system() {
    let input_crs = CrsBlock::vertical(NAVD88).unwrap();
    let mask_crs = CrsBlock::of_epsg(5702).unwrap();
    for (input, mask) in [([None, Some(20.0)], [Some(30.0), None]), ([Some(10.0), None], [None, Some(40.0)])] {
        let input_layer = overlay_square(0.0, 0.0, input, Some(input_crs.clone()));
        let mask_layer = overlay_square(2.0, 1.0, mask, Some(mask_crs.clone()));
        let layers = OverlayLayers(input_layer, mask_layer);
        for (tool, parameter) in [("identity", "overlay"), ("symmetricalDifference", "overlay"), ("update", "update")] {
            let r = rustgis_analysis::run(tool, &layers, &json!({"input":"input", (parameter):"mask"})).unwrap();
            assert!(
                r.losses.iter().all(|l| l.code != LossCode::DroppedZm || !l.text.contains("vertical systems")),
                "{tool}: {:?}",
                r.losses
            );
            let out = dataset(r);
            let mut seen = [false; 2];
            for row in out.features.rows() {
                let Some(values) = row.zm() else { continue };
                for (i, list) in [values.z(), values.m()].into_iter().enumerate() {
                    for &value in list.unwrap_or_default().iter().filter(|v| v.is_finite()) {
                        assert!(input[i] == Some(value) || (tool != "identity" && mask[i] == Some(value)), "{tool}: {value}");
                        seen[i] = true;
                    }
                }
            }
            let expected = if tool == "identity" { input.map(|v| v.is_some()) } else { [true; 2] };
            assert_eq!(seen, expected, "{tool}: {input:?}, {mask:?}");
        }
    }
}

#[test]
fn dissolve_finishes_when_ordinate_restoration_exceeds_scratch() {
    let c = Coord::new;
    let square = |x| Geometry::Polygon(vec![vec![vec![c(x, 0.0), c(x + 1.0, 0.0), c(x + 1.0, 1.0), c(x, 1.0), c(x, 0.0)]]]);
    for (kind, first, second) in [
        (GeometryType::Polygon, square(0.0), square(1.0)),
        (
            GeometryType::Polyline,
            Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 0.0)]]),
            Geometry::Line(vec![vec![c(1.0, 0.0), c(2.0, 0.0)]]),
        ),
    ] {
        let mut flat = layer(kind);
        let mut valued = layer(kind);
        for geometry in [first, second] {
            let n = geometry.coord_count();
            flat.ds.push_next(Some(geometry.clone()), vec![Value::Null]);
            tall(&mut valued, geometry, &vec![0.0; n], Some(&vec![-2.0; n]));
        }
        let reference = dataset(run("dissolve", &flat));
        let restored = rustgis_data::threads::within_share(1, 64 * 1024, || run("dissolve", &valued));
        assert!(restored.losses.iter().all(|l| l.code != LossCode::DroppedZm), "{:?}", restored.losses);
        let restored = dataset(restored);
        let ordinates = restored.features.zm(0).unwrap();
        assert!(ordinates.z().unwrap().iter().all(|z| *z == 0.0));
        assert!(ordinates.m().unwrap().iter().all(|m| *m == -2.0));
        let limited = rustgis_data::threads::within_share(1, 600, || run("dissolve", &valued));
        let losses = limited.losses.iter().filter(|l| l.code == LossCode::DroppedZm).collect::<Vec<_>>();
        assert!(
            matches!(&losses[..], [notice] if notice.text.contains("1 feature(s)") && notice.text.contains("memory planned")),
            "{losses:?}"
        );
        let limited = dataset(limited);
        assert_eq!(limited.features.geometry(0), reference.features.geometry(0));
        assert!(limited.features.zm(0).is_none());
    }
}

#[test]
fn dissolve_with_many_interior_edges_keeps_the_outer_values_in_small_scratch() {
    let c = Coord::new;
    let mut source = layer(GeometryType::Polygon);
    for row in 0..32 {
        for column in 0..32 {
            let (x, y) = (f64::from(column) * 0.01, f64::from(row) * 0.01);
            let (right, top) = (f64::from(column + 1) * 0.01, f64::from(row + 1) * 0.01);
            let ring = vec![c(x, y), c(right, y), c(right, top), c(x, top), c(x, y)];
            tall(&mut source, Geometry::Polygon(vec![vec![ring]]), &[7.0; 5], Some(&[-2.0; 5]));
        }
    }
    let full = run("dissolve", &source);
    let limited = rustgis_data::threads::within_share(1, 256 * 1024, || run("dissolve", &source));
    assert_eq!(zm_losses(&limited), zm_losses(&full));
    let (full, limited) = (dataset(full), dataset(limited));
    assert_eq!(limited.features.geometry(0), full.features.geometry(0));
    assert_eq!(limited.features.zm(0), full.features.zm(0));
    let values = limited.features.zm(0).unwrap();
    assert!(values.z().unwrap().iter().all(|&z| z == 7.0));
    assert!(values.m().unwrap().iter().all(|&m| m == -2.0));
}

#[test]
fn excessive_separate_boxes_finish_flat_and_mixed_boxes_keep_the_values_that_fit() {
    let c = Coord::new;
    let mut flat = layer(GeometryType::Polygon);
    let mut valued = layer(GeometryType::Polygon);
    let mut mixed = layer(GeometryType::Polygon);
    for i in 0..32 {
        let x = f64::from(i) * 0.02;
        let origin = c(x, 0.0);
        let ring = vec![origin, c(x + 0.01, 0.0), c(x + 0.01, 0.01), c(x, 0.01), origin];
        let shape = Geometry::Polygon(vec![vec![ring]]);
        flat.ds.push_next(Some(shape.clone()), vec![Value::Null]);
        tall(&mut valued, shape.clone(), &[1.0; 5], Some(&[2.0; 5]));
        if i == 0 {
            tall(&mut mixed, shape, &[1.0; 5], Some(&[2.0; 5]));
        } else {
            mixed.ds.push_next(Some(shape), vec![Value::Null]);
        }
    }
    let scratch = 40 * 1024;
    let expected = dataset(run("dissolve", &flat));
    let result = rustgis_data::threads::within_share(1, scratch, || run("dissolve", &valued));
    let drops = zm_losses(&result);
    assert!(
        matches!(&drops[..], [(LossCode::DroppedZm, line)] if line.contains("1 feature(s)") && line.contains("memory planned")),
        "{drops:?}"
    );
    let limited = dataset(result);
    assert_eq!(limited.features.geometry(0), expected.features.geometry(0));
    assert!(limited.features.zm(0).is_none());

    let result = rustgis_data::threads::within_share(1, scratch, || run("dissolve", &mixed));
    assert!(!zm_losses(&result).iter().any(|(_, line)| line.contains("memory planned")));
    let mixed = dataset(result);
    assert_eq!(mixed.features.geometry(0), expected.features.geometry(0));
    let values = mixed.features.zm(0).unwrap();
    assert_eq!(values.z().unwrap().iter().filter(|&&z| z == 1.0).count(), 5);
    assert_eq!(values.m().unwrap().iter().filter(|&&m| m == 2.0).count(), 5);
}

#[test]
fn intersect_finishes_when_ordinate_restoration_exceeds_scratch() {
    let layers = OverlayLayers(overlay_square(0.0, 0.0, [Some(0.0), Some(-2.0)], None), overlay_square(2.0, 1.0, [None; 2], None));
    let flat = OverlayLayers(overlay_square(0.0, 0.0, [None; 2], None), layers.1.clone());
    let params = json!({"input":"input","overlay":"mask"});
    let reference = dataset(rustgis_analysis::run("intersect", &flat, &params).unwrap());
    let ok = rustgis_analysis::run("intersect", &layers, &params).unwrap();
    assert!(ok.losses.iter().all(|l| !l.text.contains("memory planned")), "{:?}", ok.losses);
    let limited = rustgis_data::threads::within_share(1, 600, || rustgis_analysis::run("intersect", &layers, &params)).unwrap();
    let losses = limited.losses.iter().filter(|l| l.code == LossCode::DroppedZm).collect::<Vec<_>>();
    assert!(
        matches!(&losses[..], [notice] if notice.text.contains("1 feature(s)") && notice.text.contains("memory planned")),
        "{losses:?}"
    );
    let limited = dataset(limited);
    assert_eq!(limited.features.geometry(0), reference.features.geometry(0));
    assert!(limited.features.zm(0).is_none());
}

/// Clip and Erase keep the heights of a feature they leave whole, its ring wound the other way or
/// not, and say how many they cut, and how many they were given as the area around a pole, read whole
/// or a piece at a time.
#[test]
fn clip_and_erase_keep_the_heights_of_the_features_they_leave_whole() {
    struct Two(Dataset, Dataset, bool);
    impl Inputs for Two {
        fn dataset(&self, name: &str) -> Option<&Dataset> {
            match name {
                "input" => Some(&self.0),
                "mask" => Some(&self.1),
                _ => None,
            }
        }
        fn selection(&self, _: &str) -> &[usize] {
            &[]
        }
        fn pieces(&self, name: &str, visit: &mut dyn FnMut(&Dataset) -> Result<(), String>) -> Option<Result<(), String>> {
            (self.2 && name == "input").then(|| visit(&self.0))
        }
    }
    let square = |x: f64, y: f64, d: f64| {
        let c = Coord::new;
        vec![c(x, y), c(x + d, y), c(x + d, y + d), c(x, y + d), c(x, y)]
    };
    let dropped = |r: &ToolResult| r.losses.iter().filter(|l| l.code == LossCode::DroppedZm).map(|l| l.text.clone()).collect::<Vec<_>>();
    let interpolated =
        |r: &ToolResult| r.losses.iter().filter(|l| l.code == LossCode::ApproximatedZm).map(|l| l.text.clone()).collect::<Vec<_>>();
    let mut l = layer(GeometryType::Polygon);
    let z = [1.0, 2.0, 3.0, 4.0, 1.5];
    // Inside the mask, the second clockwise; across its edge; and outside it.
    tall(&mut l, Geometry::Polygon(vec![vec![square(1.0, 1.0, 1.0)]]), &z, None);
    let clockwise: Vec<Coord> = square(3.0, 3.0, 1.0).into_iter().rev().collect();
    tall(&mut l, Geometry::Polygon(vec![vec![clockwise]]), &z, None);
    // The cut isolates interpolation and polar loss. The whole rings above still have distinct end heights.
    let cut_z = [1.0, 2.0, 3.0, 4.0, 1.0];
    tall(&mut l, Geometry::Polygon(vec![vec![square(9.5, 1.0, 1.0)]]), &cut_z, None);
    tall(&mut l, Geometry::Polygon(vec![vec![square(20.0, 1.0, 1.0)]]), &z, None);
    let mut mask = Dataset::new("mask", GeometryType::Polygon, Vec::new());
    mask.push_next(Some(Geometry::Polygon(vec![vec![square(0.0, 0.0, 10.0)]])), Vec::new());
    // A parallel written all the way round, read as the cap it encloses.
    let parallel = [-150.0, -50.0, 50.0, 150.0, -150.0].map(|x| Coord::new(x, 80.0)).to_vec();
    let mut polar = Layer { ds: l.ds.clone(), selected: vec![] };
    tall(&mut polar, Geometry::Polygon(vec![vec![parallel]]), &z, None);
    for (tool, by, pieced) in [("clip", "clip", false), ("clip", "clip", true), ("erase", "erase", false)] {
        let inputs = Two(polar.ds.clone(), mask.clone(), pieced);
        let r = rustgis_analysis::run(tool, &inputs, &json!({"input": "input", by: "mask"})).unwrap();
        let said = dropped(&r);
        let Output::Layer(out) = &r.output else { panic!("a layer") };
        // A closed ring can start at a cut, so that position occupies two output vertices.
        let mut cuts = 0;
        for row in out.features.rows() {
            row.for_each_coord(|c| {
                if (c.x - 10.0).abs() < 1e-5 && (0.99..=2.01).contains(&c.y) {
                    cuts += 1;
                }
            });
        }
        assert!((2..=3).contains(&cuts), "{tool} {pieced}: {cuts} cut vertices");
        let prefix = format!("{cuts} point(s)");
        assert!(matches!(&interpolated(&r)[..], [text] if text.contains(&prefix)), "{tool} {pieced}: {:?}", r.losses);
        assert_eq!(said.len(), 1, "{tool} {pieced}: {said:?}");
        assert!(said[0].contains("1 feature(s) had Z or M values"), "{tool} {pieced}: {said:?}");
        assert!(said[0].contains("a pole"), "{tool} {pieced}: {said:?}");
    }
    let inputs = Two(l.ds, mask, false);
    let r = rustgis_analysis::run("clip", &inputs, &json!({"input": "input", "clip": "mask"})).unwrap();
    let said = dropped(&r);
    assert!(said.is_empty(), "{said:?}");
    let ds = dataset(r);
    let turned: Vec<f64> = z.iter().rev().copied().collect();
    let kept = heights(&ds);
    assert_eq!(&kept[..2], [Some(z.to_vec()), Some(turned)]);
    assert!(kept[2].as_ref().unwrap().iter().all(|z| z.is_finite()));
    let r = rustgis_analysis::run("erase", &inputs, &json!({"input": "input", "erase": "mask"})).unwrap();
    let said = dropped(&r);
    assert!(said.is_empty(), "{said:?}");
    let kept = heights(&dataset(r));
    assert!(kept[0].as_ref().unwrap().iter().all(|z| z.is_finite()));
    assert_eq!(kept[1], Some(z.to_vec()));

    // A mask wholly inside the input supplies its own ordinates only in a shared recorded
    // vertical system. No part of its boundary belongs to the input polygon.
    let mut input = layer(GeometryType::Polygon);
    tall(&mut input, Geometry::Polygon(vec![vec![square(1.0, 1.0, 4.0)]]), &[20.0; 5], Some(&[30.0; 5]));
    let mut mask = layer(GeometryType::Polygon);
    tall(&mut mask, Geometry::Polygon(vec![vec![square(2.0, 2.0, 1.0)]]), &[-2.0; 5], Some(&[7.0; 5]));
    let vertical = CrsBlock::vertical(NAVD88).unwrap();
    input.ds.crs_block = Some(vertical.clone());
    let params = json!({"input": "input", "clip": "mask"});
    for shared in [false, true] {
        mask.ds.crs_block = Some(if shared { vertical.clone() } else { CrsBlock::unknown() });
        let r = rustgis_analysis::run("clip", &Two(input.ds.clone(), mask.ds.clone(), false), &params).unwrap();
        if shared {
            assert!(dropped(&r).is_empty(), "{:?}", r.losses);
        } else {
            assert!(matches!(&dropped(&r)[..], [text] if text.contains("5 point(s)")), "{:?}", r.losses);
        }
        let out = dataset(r);
        let zm = out.features.zm(0).unwrap();
        if shared {
            assert_eq!(zm.z().unwrap(), [-2.0; 5]);
            assert_eq!(zm.m().unwrap(), [7.0; 5]);
            assert_eq!(out.crs_block.as_ref(), Some(&vertical));
        } else {
            assert!(zm.z().unwrap().iter().chain(zm.m().unwrap()).all(|v| v.is_nan()));
        }
    }
}

/// Hulls made on several threads each have the heights of their own feature (#5811).
#[test]
fn many_hulls_have_their_own_features_heights() {
    let mut l = layer(GeometryType::Polygon);
    for i in 0..600 {
        let (x, z) = (f64::from(i) * 0.1, f64::from(i));
        let ring = [(x, 0.0), (x + 0.05, 0.0), (x, 1.0), (x, 0.0)].map(|(x, y)| Coord::new(x, y)).to_vec();
        tall(&mut l, Geometry::Polygon(vec![vec![ring]]), &[z, z + 0.25, z + 0.5, z], None);
    }
    let r = rustgis_analysis::run("convexHull", &l, &json!({"input": "input", "group": "None"})).unwrap();
    assert!(drops(&r).is_empty(), "{:?}", drops(&r));
    let made = heights(&dataset(r));
    assert_eq!(made.len(), 600);
    for (i, z) in made.into_iter().enumerate() {
        let (z, own) = (z.unwrap(), i as f64);
        assert!(z.len() == 4 && [own, own + 0.25, own + 0.5].iter().all(|v| z.contains(v)), "{i}: {z:?}");
    }
}
