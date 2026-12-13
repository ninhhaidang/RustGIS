//! `info.chart`: a chart of one layer for the Infographics pane, its scope given (#3678).

use super::*;
use rustgis_data::loss::LossCode;
use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Data};

/// The sample world with the points layer "Shops": `region`, `n` and `note`. Three shops stand
/// near longitude 0 (E 5, E 3, N 2) and three near longitude 100 (S 7, S with no number, and one
/// with no region, 1).
fn shops() -> Session {
    let mut s = world();
    let mut ds = Dataset::new(
        "Shops",
        GeometryType::Point,
        vec![Field::new("region", FieldType::Text), Field::new("n", FieldType::Double), Field::new("note", FieldType::Text)],
    );
    let text = |t: &str| Data::Text(t.into());
    for (lon, region, n) in [
        (0.0, text("E"), Data::Float(5.0)),
        (0.1, text("E"), Data::Float(3.0)),
        (0.2, text("N"), Data::Float(2.0)),
        (100.0, text("S"), Data::Float(7.0)),
        (100.1, text("S"), Data::Null),
        (100.2, Data::Null, Data::Float(1.0)),
    ] {
        ds.push(Some(Geometry::Point(rustgis_data::Coord::new(lon, 0.0))), vec![region, n, text("x")]);
    }
    s.map_mut().add_dataset(ds);
    s
}

/// The bars of an answer, each as its label and value.
fn bars(answer: &Value) -> Vec<(String, f64)> {
    answer["bars"].as_array().unwrap().iter().map(|b| (b["label"].as_str().unwrap().to_string(), b["value"].as_f64().unwrap())).collect()
}

fn bar(label: &str, value: f64) -> (String, f64) {
    (label.to_string(), value)
}

/// What running `info.chart` with `p` says: each notice's text and loss code.
fn said(s: &mut Session, p: Value) -> Vec<(String, Option<LossCode>)> {
    let mark = s.notice_mark();
    s.run("info.chart", &p).unwrap();
    s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect()
}

#[test]
fn a_chart_counts_the_whole_layer_by_group_unless_told_otherwise() {
    let mut s = shops();
    let answer = s.run("info.chart", &json!({"layer": "Shops", "group": "region"})).unwrap();
    assert_eq!(bars(&answer), [bar("E", 2.0), bar("S", 2.0), bar("N", 1.0), bar("(blank)", 1.0)]);
    assert_eq!(answer["statistic"], "count");
    assert_eq!((answer["scope"].as_str(), &answer["extent"]), (Some("layer"), &Value::Null));
    assert_eq!(answer["features"], 6);
    assert_eq!(answer["field"], Value::Null);
}

#[test]
fn a_chart_groups_by_the_field_named_as_given_beside_one_named_without_its_spaces() {
    let mut s = world();
    let mut ds =
        Dataset::new("Pads", GeometryType::Point, vec![Field::new("region", FieldType::Text), Field::new(" region ", FieldType::Text)]);
    ds.push(Some(Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))), vec![Data::Text("plain".into()), Data::Text("spaced".into())]);
    s.map_mut().add_dataset(ds);
    let answer = s.run("info.chart", &json!({"layer": "Pads", "group": " region "})).unwrap();
    assert_eq!((answer["group"].as_str(), bars(&answer)), (Some(" region "), vec![bar("spaced", 1.0)]));
    // A name with spaces no field has still finds the field without them.
    let answer = s.run("info.chart", &json!({"layer": "Pads", "group": " REGION"})).unwrap();
    assert_eq!(answer["group"], "region");
}

#[test]
fn a_chart_says_the_field_it_read_of_two_whose_names_differ_only_by_case() {
    let mut s = world();
    let mut ds =
        Dataset::new("Pads", GeometryType::Point, vec![Field::new("Region", FieldType::Text), Field::new("region", FieldType::Text)]);
    ds.push(Some(Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))), vec![Data::Text("first".into()), Data::Text("second".into())]);
    s.map_mut().add_dataset(ds);
    let answer = s.run("info.chart", &json!({"layer": "Pads", "group": "region"})).unwrap();
    assert_eq!((answer["group"].as_str(), bars(&answer)), (Some("Region"), vec![bar("first", 1.0)]));
}

#[test]
fn a_chart_scoped_to_the_view_reads_only_the_features_in_view() {
    let mut s = shops();
    s.run("map.zoomToExtent", &json!({"extent": [-1, -1, 1, 1]})).unwrap();
    let asked = json!({"layer": "Shops", "group": "region", "statistic": "sum", "field": "n", "scope": "view"});
    let near = s.run("info.chart", &asked).unwrap();
    assert_eq!(bars(&near), [bar("E", 8.0), bar("N", 2.0)]);
    assert_eq!((near["scope"].as_str(), near["features"].as_u64()), (Some("view"), Some(3)));
    // The same request after the view moves reads the other shops; the whole layer reads them all.
    s.run("map.zoomToExtent", &json!({"extent": [99, -1, 101, 1]})).unwrap();
    assert_eq!(bars(&s.run("info.chart", &asked).unwrap()), [bar("S", 7.0), bar("(blank)", 1.0)]);
    let mut whole = asked.clone();
    whole["scope"] = json!("layer");
    assert_eq!(bars(&s.run("info.chart", &whole).unwrap()), [bar("E", 8.0), bar("S", 7.0), bar("N", 2.0), bar("(blank)", 1.0)]);
}

#[test]
fn a_chart_with_nothing_in_view_has_no_bars() {
    let mut s = shops();
    s.run("map.zoomToExtent", &json!({"extent": [-60, 40, -58, 42]})).unwrap();
    let answer = s.run("info.chart", &json!({"layer": "Shops", "group": "region", "scope": "view"})).unwrap();
    assert_eq!((answer["bars"].clone(), answer["features"].as_u64()), (json!([]), Some(0)));
}

#[test]
fn a_chart_reads_the_features_the_definition_query_keeps() {
    let mut s = shops();
    s.run("layer.definitionQuery", &json!({"layer": "Shops", "where": "n >= 3"})).unwrap();
    let answer = s.run("info.chart", &json!({"layer": "Shops", "group": "region"})).unwrap();
    assert_eq!(bars(&answer), [bar("E", 2.0), bar("S", 1.0)]);
    assert_eq!(answer["features"], 3);
}

#[test]
fn a_chart_says_a_definition_query_that_does_not_read_and_charts_every_feature() {
    let mut s = shops();
    let id = s.map().layers.iter().find(|l| l.name == "Shops").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().definition_query = Some("missing = 1".into());
    let mark = s.notice_mark();
    let answer = s.run("info.chart", &json!({"layer": "Shops", "group": "region"})).unwrap();
    assert_eq!(answer["features"], 6);
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1, "{:?}", notices.iter().map(|n| &n.text).collect::<Vec<_>>());
    assert!(notices[0].text.starts_with("1 layer with an unreadable definition query"), "{}", notices[0].text);
    assert!(notices[0].text.contains("Shops"), "{}", notices[0].text);
    assert_eq!(notices[0].loss(), Some(LossCode::AssumedNoQuery));
}

#[test]
fn a_chart_in_view_with_a_definition_query_that_does_not_read_still_reads_only_the_features_in_view() {
    let mut s = shops();
    let id = s.map().layers.iter().find(|l| l.name == "Shops").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().definition_query = Some("missing = 1".into());
    s.run("map.zoomToExtent", &json!({"extent": [-1, -1, 1, 1]})).unwrap();
    let mark = s.notice_mark();
    let answer = s.run("info.chart", &json!({"layer": "Shops", "group": "region", "scope": "view"})).unwrap();
    assert_eq!((bars(&answer), answer["features"].as_u64()), (vec![bar("E", 2.0), bar("N", 1.0)], Some(3)));
    let notices = s.notices_since(mark);
    assert_eq!(notices.iter().map(|n| n.loss()).collect::<Vec<_>>(), [Some(LossCode::AssumedNoQuery)]);
}

#[test]
fn a_chart_gathers_the_bars_past_its_limit_in_an_other_bar() {
    let mut s = shops();
    let answer = s.run("info.chart", &json!({"layer": "Shops", "group": "region", "bars": 2})).unwrap();
    assert_eq!(bars(&answer), [bar("E", 2.0), bar("Other", 4.0)]);
}

#[test]
fn a_chart_says_the_features_with_no_number_it_leaves_out() {
    let mut s = shops();
    let sum = json!({"layer": "Shops", "group": "region", "statistic": "sum", "field": "n"});
    assert_eq!(
        said(&mut s, sum.clone()),
        [("Shops: 1 feature(s) with no number in 'n' left out of the chart".to_string(), Some(LossCode::DroppedValue))]
    );
    assert_eq!(s.run("info.chart", &sum).unwrap()["noNumber"], 1);
    // A count reads no number, so it leaves none out and says nothing.
    assert_eq!(said(&mut s, json!({"layer": "Shops", "group": "region"})), []);
}

#[test]
fn a_chart_says_the_bars_whose_statistic_is_past_a_numbers_range() {
    let mut s = shops();
    let id = s.map().layer_by_name("Shops").unwrap().id;
    for _ in 0..2 {
        s.run(
            "edit.addFeature",
            &json!({"layer": id, "geometry": {"type": "Point", "coordinates": [0.3, 0]}, "attributes": {"region": "W", "n": 1.7e308}}),
        )
        .unwrap();
    }
    let sum = json!({"layer": "Shops", "group": "region", "statistic": "sum", "field": "n"});
    let said = said(&mut s, sum.clone());
    assert!(
        said.contains(&(
            "Shops: 1 bar(s) left out of the chart: the sum of 'n' is past a number's range (about 1.8e308)".to_string(),
            Some(LossCode::DroppedCalculationResult)
        )),
        "{said:?}"
    );
    let answer = s.run("info.chart", &sum).unwrap();
    assert_eq!(answer["outOfRange"], 1);
    assert!(bars(&answer).iter().all(|(label, _)| label != "W"));
    // Each of them is within range: the greatest has a bar, and nothing is left out.
    let max = json!({"layer": "Shops", "group": "region", "statistic": "max", "field": "n"});
    assert_eq!(s.run("info.chart", &max).unwrap()["outOfRange"], 0);
}

#[test]
fn a_chart_refuses_a_request_it_cannot_read() {
    let mut s = shops();
    for (p, why) in [
        (json!({"layer": "Shops"}), "give the field to group by"),
        (json!({"layer": "Shops", "group": "nowhere"}), "no field named 'nowhere'"),
        (json!({"layer": "Shops", "group": "region", "statistic": "sum"}), "give the numeric field to take the sum of"),
        (json!({"layer": "Shops", "group": "region", "statistic": "mean", "field": "note"}), "'note' isn't a numeric field"),
        (json!({"layer": "Shops", "group": "region", "statistic": "median", "field": "n"}), "statistic is count, sum, mean, min or max"),
        (json!({"layer": "Shops", "group": "region", "scope": "selection"}), "scope is \"layer\""),
        (json!({"layer": "Shops", "group": "region", "bars": 0}), "bars is a whole number from 1 to 100"),
        (json!({"layer": "Shops", "group": "region", "bars": 101}), "bars is a whole number from 1 to 100"),
    ] {
        let error = s.run("info.chart", &p).unwrap_err();
        assert!(error.contains(why), "{p}: {error}");
    }
}

/// The read `info.chart` with `p` makes ahead, run as the desktop app runs it on its thread.
fn read_ahead(s: &mut Session, p: &Value) -> crate::cmd::reads::Read {
    let read = crate::cmd::reads::read_ahead(s, "info.chart", p).unwrap();
    read.run(&rustgis_analysis::control::Control::new()).unwrap()
}

/// The rows a chart read still holds are counted in Undo's memory budget while an edit replaces
/// them and the history is cleared (#4191): the budget would otherwise not see them.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_chart_read_ahead_counts_its_rows_while_an_edit_replaces_them() {
    let mut s = shops();
    s.undo_memory.memory = None;
    let read = read_ahead(&mut s, &json!({"layer": "Shops", "group": "region"}));
    s.run("edit.setValue", &json!({"layer": "Shops", "row": 0, "field": "note", "value": "y".repeat(4096)})).unwrap();
    s.clear_history();
    let with_read = s.undo_memory.held(&s.project, &[], &[]);
    drop(read);
    let without = s.undo_memory.held(&s.project, &[], &[]);
    assert!(with_read > without, "the read's rows were counted: {with_read} with it, {without} without");
}

#[test]
fn a_chart_read_ahead_lands_what_reading_it_here_answers() {
    let mut s = shops();
    let asked = json!({"layer": "Shops", "group": "region", "statistic": "sum", "field": "n"});
    let here = s.run("info.chart", &asked).unwrap();
    let mark = s.notice_mark();
    let read = read_ahead(&mut s, &asked);
    assert_eq!(crate::cmd::reads::read_land(&mut s, read).unwrap(), here);
    // What it left out is said as it lands, once.
    assert_eq!(s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedValue)).count(), 1);
}

/// A view that moves while its chart is read doesn't lose the read: it lands as the chart of the
/// view it was asked in, which its extent gives, so the pane can tell and ask again.
#[test]
fn a_chart_read_ahead_lands_as_the_view_it_was_asked_in() {
    let mut s = shops();
    s.run("map.zoomToExtent", &json!({"extent": [-1, -1, 1, 1]})).unwrap();
    let in_view = json!({"layer": "Shops", "group": "region", "scope": "view"});
    let asked_in = s.run("info.chart", &in_view).unwrap();
    let read = read_ahead(&mut s, &in_view);
    s.run("map.zoomToExtent", &json!({"extent": [99, -1, 101, 1]})).unwrap();
    assert_eq!(crate::cmd::reads::read_land(&mut s, read).unwrap(), asked_in);
    let now = s.run("info.chart", &in_view).unwrap();
    assert_ne!(now["extent"], asked_in["extent"]);
    assert_eq!(bars(&now), [bar("S", 2.0), bar("(blank)", 1.0)]);
}

/// An edit while its chart is read copies the rows it read: reading again as it lands would hold
/// the window, so it is asked again.
#[test]
fn a_chart_read_ahead_is_asked_again_when_the_layer_changed_meanwhile() {
    let mut s = shops();
    let whole = json!({"layer": "Shops", "group": "region"});
    let read = read_ahead(&mut s, &whole);
    s.run("edit.addFeature", &json!({"layer": "Shops", "geometry": {"type": "Point", "coordinates": [10, 5]}, "attributes": {}})).unwrap();
    let error = crate::cmd::reads::read_land(&mut s, read).unwrap_err();
    assert!(error.contains("Shops: the layer changed while the chart was read: ask again"), "{error}");
    // So is one whose definition query changed.
    let read = read_ahead(&mut s, &whole);
    s.run("layer.definitionQuery", &json!({"layer": "Shops", "where": "n >= 3"})).unwrap();
    let error = crate::cmd::reads::read_land(&mut s, read).unwrap_err();
    assert!(error.contains("ask again"), "{error}");
}

#[test]
fn a_chart_scoped_to_the_view_reads_only_what_the_definition_query_keeps_there() {
    let mut s = shops();
    s.run("layer.definitionQuery", &json!({"layer": "Shops", "where": "n >= 3"})).unwrap();
    s.run("map.zoomToExtent", &json!({"extent": [-1, -1, 1, 1]})).unwrap();
    let answer = s.run("info.chart", &json!({"layer": "Shops", "group": "region", "scope": "view"})).unwrap();
    assert_eq!((bars(&answer), answer["features"].as_u64()), (vec![bar("E", 2.0)], Some(2)));
}

#[test]
fn a_chart_keeps_the_sign_of_a_sum_below_zero_and_orders_it_last() {
    let mut s = shops();
    let id = s.map().layer_by_name("Shops").unwrap().id;
    s.run(
        "edit.addFeature",
        &json!({"layer": id, "geometry": {"type": "Point", "coordinates": [0.3, 0]}, "attributes": {"region": "W", "n": -9}}),
    )
    .unwrap();
    let answer = s.run("info.chart", &json!({"layer": "Shops", "group": "region", "statistic": "sum", "field": "n"})).unwrap();
    assert_eq!(bars(&answer).last(), Some(&bar("W", -9.0)));
}

#[test]
fn a_chart_of_a_layer_with_no_features_has_no_bars() {
    let mut s = shops();
    s.run("layer.definitionQuery", &json!({"layer": "Shops", "where": "n > 1000"})).unwrap();
    let answer = s.run("info.chart", &json!({"layer": "Shops", "group": "region", "statistic": "mean", "field": "n"})).unwrap();
    assert_eq!((answer["bars"].clone(), answer["features"].as_u64()), (json!([]), Some(0)));
}

#[test]
fn a_chart_is_refused_for_a_layer_that_has_no_fields_to_read() {
    let mut s = shops();
    let added = s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let error = s.run("info.chart", &json!({"layer": added["layer"], "group": "region"})).unwrap_err();
    assert!(error.contains("a chart is of the fields of a feature layer"), "{error}");
}

/// Define Projection while a chart of the view is read changes where the rows are, and so which
/// are in view, without changing a row: the read is of the view in the old system, so it is asked
/// again. A chart of the whole layer reads no coordinate, and lands.
#[test]
fn a_chart_of_the_view_read_ahead_is_asked_again_when_its_projection_was_defined_meanwhile() {
    let mut s = shops();
    s.run("map.zoomToExtent", &json!({"extent": [-1, -1, 1, 1]})).unwrap();
    let in_view = json!({"layer": "Shops", "group": "region", "scope": "view"});
    let read = read_ahead(&mut s, &in_view);
    s.run("layer.defineProjection", &json!({"layer": "Shops", "crs": "EPSG:3857"})).unwrap();
    let error = crate::cmd::reads::read_land(&mut s, read).unwrap_err();
    assert!(error.contains("Shops: the layer changed while the chart was read: ask again"), "{error}");
    // Read here, every shop is in view now: in metres they all stand within 101 m of the origin.
    assert_eq!(s.run("info.chart", &in_view).unwrap()["features"].as_u64(), Some(6));
    let whole = json!({"layer": "Shops", "group": "region"});
    let here = s.run("info.chart", &whole).unwrap();
    let read = read_ahead(&mut s, &whole);
    s.run("layer.defineProjection", &json!({"layer": "Shops", "crs": "EPSG:25832"})).unwrap();
    assert_eq!(crate::cmd::reads::read_land(&mut s, read).unwrap(), here);
}

/// A view that can't be given in the layer's coordinates is refused, not taken for an empty view
/// that would count no feature and say nothing of why.
#[test]
fn a_chart_in_view_is_refused_when_the_view_cannot_be_given_in_the_layers_coordinates() {
    let mut s = shops();
    let id = s.map().layer_by_name("Shops").unwrap().id;
    // A system with no conversion: no catalog has the code.
    s.map_mut().layer_mut(id).unwrap().dataset.held_in = rustgis_data::raster::Crs::Epsg(1);
    let asked = json!({"layer": "Shops", "group": "region", "scope": "view"});
    let e = s.run("info.chart", &asked).unwrap_err();
    assert!(e.starts_with("Shops: the view can't be given in the layer's coordinates"), "{e}");
    // The whole layer reads no coordinate, so it is still charted.
    let whole = s.run("info.chart", &json!({"layer": "Shops", "group": "region"})).unwrap();
    assert_eq!(whole["features"].as_u64(), Some(6));
}

#[test]
fn scatter_pairs_follow_query_and_scope_and_leave_invalid_coordinates_out() {
    let mut s = world();
    let mut ds = Dataset::new(
        "Stations",
        GeometryType::Point,
        vec![Field::new("x", FieldType::Double), Field::new("y", FieldType::Double), Field::new("keep", FieldType::Integer)],
    );
    for (lon, x, y, keep) in [
        (0., Some(10.), Some(20.), 1),
        (0., Some(10.), Some(35.), 1),
        (0., Some(0.), Some(0.), 1),
        (0., None, Some(22.), 1),
        (0., Some(5.), None, 1),
        (0., Some(f64::NAN), Some(1.), 1),
        (0., Some(5.), Some(f64::INFINITY), 1),
        (0., Some(800.), Some(900.), 0),
        (100., Some(30.), Some(55.), 1),
    ] {
        ds.push(
            Some(Geometry::Point(rustgis_data::Coord::new(lon, 0.))),
            vec![x.map_or(Data::Null, Data::Float), y.map_or(Data::Null, Data::Float), Data::Int(keep)],
        );
    }
    s.map_mut().add_dataset(ds);
    s.run("layer.definitionQuery", &json!({"layer":"Stations","where":"keep = 1"})).unwrap();
    s.run("map.zoomToExtent", &json!({"extent":[-1,-1,1,1]})).unwrap();
    let mut p = json!({"layer":"Stations","form":"scatter","x":"x","y":"y","scope":"view"});
    let mark = s.notice_mark();
    let view = s.run("info.chart", &p).unwrap();
    assert_eq!(view["points"], json!([[10., 20.], [10., 35.], [0., 0.]]));
    assert_eq!(view["skipped"], 4);
    assert_eq!(s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedValue)).count(), 1);
    p["scope"] = json!("layer");
    let whole = s.run("info.chart", &p).unwrap();
    assert_eq!(whole["points"], json!([[10., 20.], [10., 35.], [0., 0.], [30., 55.]]));
    s.run("layer.definitionQuery", &json!({"layer":"Stations","where":"x = 10"})).unwrap();
    assert!(said(&mut s, p).is_empty());
}

#[test]
fn scatter_rejects_bar_options_and_requires_numeric_axes() {
    let mut s = shops();
    let request = json!({"layer":"Shops","form":"scatter","x":"n","y":"n"});
    for (key, value) in [("group", json!("region")), ("statistic", json!("mean")), ("bars", json!(10)), ("field", json!("n"))] {
        let mut p = request.clone();
        p[key] = value;
        assert_eq!(s.run("info.chart", &p).unwrap_err(), format!("scatter takes x and y, not {key}"));
    }
    for key in ["x", "y"] {
        let mut p = request.clone();
        p[key] = json!("region");
        assert_eq!(s.run("info.chart", &p).unwrap_err(), "Shops: region is not numeric");
        p[key] = Value::Null;
        assert_eq!(s.run("info.chart", &p).unwrap_err(), format!("give a numeric {key} field"));
    }
}

#[test]
fn scatter_refuses_an_extra_point_but_accepts_the_limit() {
    let mut s = world();
    let mut ds = Dataset::new("Samples", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    for i in 0..=4096 {
        ds.push(Some(Geometry::Point(rustgis_data::Coord::new(0., 0.))), vec![Data::Int(i)]);
    }
    s.map_mut().add_dataset(ds);
    let p = json!({"layer":"Samples","form":"scatter","x":"n","y":"n"});
    assert!(s.run("info.chart", &p).unwrap_err().contains("In view"));
    let mut view = p.clone();
    view["scope"] = json!("view");
    s.run("map.zoomToExtent", &json!({"extent":[-1,-1,1,1]})).unwrap();
    assert!(s.run("info.chart", &view).unwrap_err().contains("zoom in"));
    s.run("layer.definitionQuery", &json!({"layer":"Samples","where":"n < 4096"})).unwrap();
    let result = s.run("info.chart", &p).unwrap();
    assert_eq!(result["form"], "scatter");
    assert_eq!(result["points"].as_array().unwrap().len(), 4096);
}

#[test]
fn bar_charts_reject_scatter_axes_even_when_form_is_omitted() {
    let mut s = shops();
    for key in ["x", "y"] {
        let mut p = json!({"layer":"Shops","group":"region"});
        p[key] = json!("n");
        assert_eq!(s.run("info.chart", &p).unwrap_err(), format!("{key} requires form \"scatter\""));
        p["form"] = json!("bar");
        assert_eq!(s.run("info.chart", &p).unwrap_err(), format!("{key} requires form \"scatter\""));
    }
}
