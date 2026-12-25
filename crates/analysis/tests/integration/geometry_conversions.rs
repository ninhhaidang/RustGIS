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
    ds.features.rows().map(|row| row.zm().and_then(Zm::z).map(<[f64]>::to_vec)).collect()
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
    assert_eq!(ds.features.geometry(0), Some(&Geometry::Line(vec![coords(&[0., 1., 2., 3., 4.])])));
    assert_eq!(heights(&ds), [Some(vec![10., 11., 12., 13., 14.])]);

    // Joined where their heights differ: the first line's is kept, and it is said.
    tall(&mut l, Geometry::Line(vec![coords(&[4., 5.])]), &[20., 21.], None);
    let r = run("unsplitLine", &l);
    let said = zm_losses(&r);
    assert!(matches!(&said[..], [(LossCode::DroppedZm, text)] if text.starts_with("Unsplit Line: 1 end(s)")), "{said:?}");
    assert_eq!(heights(&dataset(r)), [Some(vec![10., 11., 12., 13., 14., 21.])]);

    // Joined to a line without heights: none is made up for it, so the line has none.
    line(&mut l, &[&[5., 6.]], "same");
    let r = run("unsplitLine", &l);
    let said = zm_losses(&r);
    assert!(matches!(&said[..], [(LossCode::DroppedZm, text)] if text.starts_with("Unsplit Line: 3 line part(s)")), "{said:?}");
    assert_eq!(heights(&dataset(r)), [None]);
}

#[test]
fn points_at_vertices_have_their_heights() {
    let mut l = layer(GeometryType::Polygon);
    let polygon = Geometry::Polygon(vec![vec![coords(&[0., 1., 2., 0.]), vec![], coords(&[3., 4., 5.])]]);
    tall(&mut l, polygon.clone(), &[1., 2., 3., 1., 4., 5., 6.], None);
    let r = run("featureVerticesToPoints", &l);
    assert!(zm_losses(&r).is_empty(), "{:?}", r.losses);
    assert_eq!(heights(&dataset(r)), [1., 2., 3., 4., 5., 6.].map(|z| Some(vec![z])));
    // A ring that closes at another height than it starts at: that one has no point.
    tall(&mut l, polygon, &[1., 2., 3., 8., 4., 5., 6.], None);
    let said = zm_losses(&run("featureVerticesToPoints", &l));
    assert!(matches!(&said[..], [(LossCode::DroppedZm, text)] if text.contains("1 ring(s)")), "{said:?}");

    let mut l = layer(GeometryType::Point);
    tall(&mut l, Geometry::MultiPoint(coords(&[1., 2.])), &[7., 8.], Some(&[f64::NAN, 9.]));
    let ds = dataset(run("featureVerticesToPoints", &l));
    assert_eq!(heights(&ds), [Some(vec![7.]), Some(vec![8.])]);
    assert_eq!(ds.features.zm(1).and_then(Zm::m), Some(&[9.][..]));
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
    const NO_FEATURES: [&str; 19] = [
        "compareRepairs",
        "odCostMatrix",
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
