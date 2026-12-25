//! `data.explore`: histograms and correlations honor the layer's definition query (#4518).
use super::*;
use rustgis_data::{Dataset, Field, FieldType, Geometry, Value as V};

/// The four points of #4518: `v` = 1, 2, 3, 4.
fn pontos() -> Session {
    let mut s = Session::new(Project::default());
    let fc = json!({
        "type": "FeatureCollection",
        "features": (1..=4).map(|v| json!({
            "type": "Feature",
            "properties": {"v": v},
            "geometry": {"type": "Point", "coordinates": [-45.0 + v as f64 * 0.1, -20.0]}
        })).collect::<Vec<_>>()
    });
    s.run("layer.addDataText", &json!({"fileName": "pontos.geojson", "text": fc.to_string()})).unwrap();
    s
}

fn explore(s: &mut Session, p: Value) -> Value {
    s.run("data.explore", &p).unwrap()
}

#[test]
fn definition_query_filters_histograms_and_clearing_restores_all_rows() {
    let mut s = pontos();
    s.run("layer.definitionQuery", &json!({"layer": "pontos", "where": "v > 2"})).unwrap();
    let mark = s.notice_mark();
    let v = explore(&mut s, json!({"layer": "pontos", "fields": ["v"], "bins": 2}));
    assert_eq!(v["rows"], 2, "{v}");
    assert!(v.get("selected").is_none(), "{v}");
    assert_eq!((v["definitionQuery"].clone(), v["hiddenByQuery"].clone()), (json!(true), json!(2)));
    assert_eq!(v["histograms"][0]["min"], 3.0);
    assert_eq!(v["histograms"][0]["max"], 4.0);
    assert_eq!(v["histograms"][0]["counts"], json!([1, 1]));
    let notices = s.notices_since(mark);
    let said: Vec<&str> = notices.iter().map(|n| n.text.as_str()).collect();
    assert_eq!(said, ["pontos: the exploration of 'v' leaves out the 2 feature(s) its definition query hides"]);
    assert!(notices.iter().all(|n| n.loss().is_none() && !n.error), "the layer's data is intact");
    assert!(matches!(
        &notices[0].localized,
        Some(crate::notice_text::NoticeText::Format {
            key: "{layer}: the exploration of {fields} leaves out the {count} feature(s) its definition query hides",
            args,
        }) if args
            == &[
                ("layer", crate::notice_text::NoticeText::Plain("pontos".into())),
                ("fields", crate::notice_text::NoticeText::Plain("'v'".into())),
                ("count", crate::notice_text::NoticeText::Plain("2".into())),
            ]
    ));

    // Matches `table.statistics` on the same filtered layer (not windowed, so both count rows alike).
    let stats = s.run("table.statistics", &json!({"layer": "pontos", "field": "v"})).unwrap();
    assert_eq!((v["rows"].clone(), v["hiddenByQuery"].clone()), (stats["rows"].clone(), stats["hiddenByQuery"].clone()));
    assert_eq!((v["histograms"][0]["min"].clone(), v["histograms"][0]["max"].clone()), (stats["min"].clone(), stats["max"].clone()));

    // Clearing the definition query restores all 4 rows with no notice.
    s.run("layer.definitionQuery", &json!({"layer": "pontos", "where": ""})).unwrap();
    let mark = s.notice_mark();
    let all = explore(&mut s, json!({"layer": "pontos", "fields": ["v"], "bins": 2}));
    assert_eq!(all["rows"], 4, "{all}");
    assert_eq!((all["definitionQuery"].clone(), all["hiddenByQuery"].clone()), (json!(false), json!(0)));
    assert_eq!(all["histograms"][0]["min"], 1.0);
    assert_eq!(all["histograms"][0]["max"], 4.0);
    assert_eq!(all["histograms"][0]["counts"], json!([2, 2]));
    assert!(s.notices_since(mark).is_empty(), "clean unfiltered exploration gives no notice");
}

#[test]
fn correlation_matrix_uses_only_rows_kept_by_definition_query() {
    let mut s = Session::new(Project::default());
    let mut ds = Dataset::new(
        "pairs",
        rustgis_data::GeometryType::Point,
        vec![Field::new("x", FieldType::Double), Field::new("y", FieldType::Double), Field::new("keep", FieldType::Integer)],
    );
    // Kept rows have r = +1; hidden rows have r = -1 so all rows together have r = 0.
    let rows = [(1.0, 1.0, 1), (2.0, 2.0, 1), (3.0, 3.0, 1), (1.0, 3.0, 0), (2.0, 2.0, 0), (3.0, 1.0, 0)];
    for (i, (x, y, k)) in rows.into_iter().enumerate() {
        ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(i as f64, 0.0))), vec![V::Float(x), V::Float(y), V::Int(k)]);
    }
    crate::cmd::layer::add_dataset(&mut s, ds);

    let unfiltered = explore(&mut s, json!({"layer": "pairs", "fields": ["x", "y"]}));
    assert!(unfiltered["correlation"][0][1].as_f64().unwrap().abs() < 1e-12, "{unfiltered}");

    s.run("layer.definitionQuery", &json!({"layer": "pairs", "where": "keep = 1"})).unwrap();
    let mark = s.notice_mark();
    let filtered = explore(&mut s, json!({"layer": "pairs", "fields": ["x", "y"]}));
    assert_eq!(
        (filtered["rows"].clone(), filtered["definitionQuery"].clone(), filtered["hiddenByQuery"].clone()),
        (json!(3), json!(true), json!(3))
    );
    assert!((filtered["correlation"][0][1].as_f64().unwrap() - 1.0).abs() < 1e-12, "{filtered}");
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert_eq!(said, ["pairs: the exploration of 'x', 'y' leaves out the 3 feature(s) its definition query hides"]);
}

#[test]
fn selection_does_not_limit_explored_rows() {
    let mut s = pontos();
    let baseline = explore(&mut s, json!({"layer": "pontos", "fields": ["v"], "bins": 2}));
    s.run("select.rows", &json!({"layer": "pontos", "rows": [0], "mode": "new"})).unwrap();
    let mark = s.notice_mark();
    assert_eq!(explore(&mut s, json!({"layer": "pontos", "fields": ["v"], "bins": 2})), baseline);
    assert!(s.notices_since(mark).is_empty());

    s.run("layer.definitionQuery", &json!({"layer": "pontos", "where": "v > 2"})).unwrap();
    let mark = s.notice_mark();
    let filtered = explore(&mut s, json!({"layer": "pontos", "fields": ["v"], "bins": 2}));
    assert_eq!((filtered["rows"].clone(), filtered["hiddenByQuery"].clone()), (json!(2), json!(2)));
    assert_eq!(filtered["histograms"][0]["counts"], json!([1, 1]));
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert_eq!(said, ["pontos: the exploration of 'v' leaves out the 2 feature(s) its definition query hides"]);
}

#[test]
fn query_matching_all_hiding_all_and_unreadable_query_behave_cleanly() {
    let mut s = pontos();
    // Query matching every row: definitionQuery is true, hiddenByQuery is 0, no notice.
    s.run("layer.definitionQuery", &json!({"layer": "pontos", "where": "v > 0"})).unwrap();
    let mark = s.notice_mark();
    let keep_all = explore(&mut s, json!({"layer": "pontos", "fields": ["v"], "bins": 2}));
    assert_eq!(
        (keep_all["rows"].clone(), keep_all["definitionQuery"].clone(), keep_all["hiddenByQuery"].clone()),
        (json!(4), json!(true), json!(0))
    );
    assert!(s.notices_since(mark).is_empty(), "query keeping all rows emits no notice");

    // Query hiding every row: 0 rows, null min/max, zero counts, plain notice.
    s.run("layer.definitionQuery", &json!({"layer": "pontos", "where": "v > 100"})).unwrap();
    let mark = s.notice_mark();
    let hide_all = explore(&mut s, json!({"layer": "pontos", "fields": ["v"], "bins": 2}));
    assert_eq!(
        (hide_all["rows"].clone(), hide_all["definitionQuery"].clone(), hide_all["hiddenByQuery"].clone()),
        (json!(0), json!(true), json!(4))
    );
    assert_eq!((hide_all["histograms"][0]["min"].clone(), hide_all["histograms"][0]["max"].clone()), (Value::Null, Value::Null));
    assert_eq!(hide_all["histograms"][0]["counts"], json!([0, 0]));
    assert_eq!(hide_all["correlation"], json!([[null]]));
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert_eq!(said, ["pontos: the exploration of 'v' leaves out the 4 feature(s) its definition query hides"]);

    // Unreadable definition query: falls back to all rows and reports AssumedNoQuery.
    let id = s.map().layer_by_name("pontos").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().definition_query = Some("nope > 2".into());
    let mark = s.notice_mark();
    let fallback = explore(&mut s, json!({"layer": "pontos", "fields": ["v"], "bins": 2}));
    assert_eq!(
        (fallback["rows"].clone(), fallback["definitionQuery"].clone(), fallback["hiddenByQuery"].clone()),
        (json!(4), json!(false), json!(0))
    );
    assert_eq!(fallback["histograms"][0]["counts"], json!([2, 2]));
    let why = rustgis_data::rows::Query::compile(Some("nope > 2"), &s.map().layer(id).unwrap().dataset).err().unwrap();
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert_eq!(said, [format!("1 layer with an unreadable definition query; reading without that query: pontos: {why}")]);
    let codes: Vec<_> = s.notices_since(mark).iter().map(|n| n.loss()).collect();
    assert_eq!(codes, [Some(rustgis_data::loss::LossCode::AssumedNoQuery)]);
}

#[test]
fn many_fields_notice_is_concise_and_command_is_read_only() {
    let mut s = Session::new(Project::default());
    let mut ds = Dataset::new(
        "wide",
        rustgis_data::GeometryType::Point,
        vec![
            Field::new("a", FieldType::Integer),
            Field::new("b", FieldType::Integer),
            Field::new("c", FieldType::Integer),
            Field::new("d", FieldType::Integer),
        ],
    );
    for v in 1..=3 {
        ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(v as f64, 0.0))), vec![V::Int(v), V::Int(v), V::Int(v), V::Int(v)]);
    }
    crate::cmd::layer::add_dataset(&mut s, ds);
    s.run("layer.definitionQuery", &json!({"layer": "wide", "where": "a > 1"})).unwrap();
    let (depth, dirty) = (s.undo_depth(), s.dirty());
    let mark = s.notice_mark();
    let res = explore(&mut s, json!({"layer": "wide"}));
    assert_eq!((res["rows"].clone(), res["hiddenByQuery"].clone()), (json!(2), json!(1)));
    assert_eq!((s.undo_depth(), s.dirty()), (depth, dirty), "read only: no undo step or dirty flag");
    let notices = s.notices_since(mark);
    let said: Vec<&str> = notices.iter().map(|n| n.text.as_str()).collect();
    assert_eq!(said, ["wide: the exploration of 4 fields leaves out the 1 feature(s) its definition query hides"]);
    assert!(notices.iter().all(|n| n.loss().is_none() && !n.error));
    assert!(matches!(
        &notices[0].localized,
        Some(crate::notice_text::NoticeText::Format {
            key: "{layer}: the exploration of {fields} fields leaves out the {count} feature(s) its definition query hides",
            args,
        }) if args
            == &[
                ("layer", crate::notice_text::NoticeText::Plain("wide".into())),
                ("fields", crate::notice_text::NoticeText::Plain("4".into())),
                ("count", crate::notice_text::NoticeText::Plain("1".into())),
            ]
    ));
}

/// What an exploration of the layer below says of the part of it that was read for the view (#4940).
#[cfg(not(target_arch = "wasm32"))]
const PART_READ: &str = "sites: only 2 of its 102 features read for the view were considered: Load All Features (layer.loadAll) to analyze all features the definition query keeps";

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn windowed_layer_row_number_matches_map_visibility() {
    struct Remove(std::path::PathBuf);
    impl Drop for Remove {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    let mut ds = Dataset::new("sites", rustgis_data::GeometryType::Point, vec![Field::new("v", FieldType::Integer)]);
    for v in 1..=100 {
        ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(-40.0, 0.0))), vec![V::Int(v)]);
    }
    ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(20.0, 0.0))), vec![V::Int(101)]);
    ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(20.5, 0.0))), vec![V::Int(102)]);

    let path = std::env::temp_dir().join(format!("rustgis-engine-explore-row-number-{}.geojson", std::process::id()));
    let _remove = Remove(path.clone());
    std::fs::write(&path, rustgis_data::io::to_geojson(&ds).to_string()).unwrap();

    let source = rustgis_data::source::geojson::GeoJsonSource::open_path(&path, "sites").unwrap();
    let reader = rustgis_map::source::SourceLayer::from_path(path.to_string_lossy(), None, Box::new(source));
    let mut s = Session::new(Project::default());
    let id = s.map().layers.iter().map(|l| l.id).max().unwrap_or(0) + 1;
    let mut layer = rustgis_map::Layer::new_streamed(id, reader);
    let view = rustgis_geom::Extent::new(19.0, -1.0, 22.0, 1.0);
    layer.sync_source(&view, true);
    assert!(layer.dataset.windowed);
    assert_eq!(layer.dataset.features.len(), 2);
    s.map_mut().layers.push(layer);

    // Source records 101 and 102 sit at resident rows 0 and 1: both pass `@row_number > 100`.
    s.run("layer.definitionQuery", &json!({"layer": id, "where": "@row_number > 100"})).unwrap();
    s.map_mut().layer_mut(id).unwrap().sync_source(&view, true);
    assert_eq!(s.map().layer(id).unwrap().visible_rows(), [true, true]);
    let mark = s.notice_mark();
    let kept_both = explore(&mut s, json!({"layer": id, "fields": ["v"], "bins": 2}));
    assert_eq!(
        (kept_both["rows"].clone(), kept_both["definitionQuery"].clone(), kept_both["hiddenByQuery"].clone()),
        (json!(2), json!(true), json!(0))
    );
    assert_eq!((kept_both["histograms"][0]["min"].clone(), kept_both["histograms"][0]["max"].clone()), (json!(101.0), json!(102.0)));
    // Nothing hidden by the query, so only the part read for the view is said (#4940).
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert_eq!(said, [PART_READ], "all resident rows pass the query");

    // Only source record 102 passes `@row_number > 101`.
    s.run("layer.definitionQuery", &json!({"layer": id, "where": "@row_number > 101"})).unwrap();
    s.map_mut().layer_mut(id).unwrap().sync_source(&view, true);
    assert_eq!(s.map().layer(id).unwrap().visible_rows(), [false, true]);
    let mark = s.notice_mark();
    let kept_one = explore(&mut s, json!({"layer": id, "fields": ["v"], "bins": 2}));
    assert_eq!(
        (kept_one["rows"].clone(), kept_one["definitionQuery"].clone(), kept_one["hiddenByQuery"].clone()),
        (json!(1), json!(true), json!(1))
    );
    assert_eq!((kept_one["histograms"][0]["min"].clone(), kept_one["histograms"][0]["max"].clone()), (json!(102.0), json!(102.0)));
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert_eq!(said, ["sites: the exploration of 'v' leaves out the 1 feature(s) its definition query hides", PART_READ]);

    // Neither resident row passes `@row_number <= 100`.
    s.run("layer.definitionQuery", &json!({"layer": id, "where": "@row_number <= 100"})).unwrap();
    s.map_mut().layer_mut(id).unwrap().sync_source(&view, true);
    assert_eq!(s.map().layer(id).unwrap().visible_rows(), [false, false]);
    let mark = s.notice_mark();
    let kept_none = explore(&mut s, json!({"layer": id, "fields": ["v"], "bins": 2}));
    assert_eq!(
        (kept_none["rows"].clone(), kept_none["definitionQuery"].clone(), kept_none["hiddenByQuery"].clone()),
        (json!(0), json!(true), json!(2))
    );
    assert_eq!((kept_none["histograms"][0]["min"].clone(), kept_none["histograms"][0]["max"].clone()), (Value::Null, Value::Null));
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert_eq!(said, ["sites: the exploration of 'v' leaves out the 2 feature(s) its definition query hides", PART_READ]);
}

/// A layer of points with one `Double` field per name, filled from the columns given.
fn floats(name: &str, columns: &[(&str, Vec<V>)]) -> Session {
    let mut s = Session::new(Project::default());
    let mut ds =
        Dataset::new(name, rustgis_data::GeometryType::Point, columns.iter().map(|(n, _)| Field::new(*n, FieldType::Double)).collect());
    for r in 0..columns.first().map_or(0, |(_, c)| c.len()) {
        let values = columns.iter().map(|(_, c)| c[r].clone()).collect();
        ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(r as f64, 0.0))), values);
    }
    crate::cmd::layer::add_dataset(&mut s, ds);
    s
}

fn broken() -> Vec<V> {
    [1.0, f64::NAN, 3.0, f64::INFINITY, 5.0].map(V::Float).to_vec()
}

fn clean() -> Vec<V> {
    [1.0, 2.0, 3.0, 4.0, 5.0].map(V::Float).to_vec()
}

fn said(s: &Session, mark: u64) -> Vec<(String, Option<rustgis_data::loss::LossCode>)> {
    s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect()
}

fn dropped(text: &str) -> (String, Option<rustgis_data::loss::LossCode>) {
    (text.into(), Some(rustgis_data::loss::LossCode::DroppedValue))
}

#[test]
fn values_that_are_not_finite_are_counted_in_one_notice() {
    let mut s = floats("odd", &[("v", broken())]);
    let mark = s.notice_mark();
    let res = explore(&mut s, json!({"layer": "odd", "bins": 2}));
    assert_eq!(res["rows"], 5, "{res}");
    assert_eq!(res["histograms"][0]["counts"], json!([1, 2]));
    assert_eq!((res["histograms"][0]["min"].clone(), res["histograms"][0]["max"].clone()), (json!(1.0), json!(5.0)));
    assert_eq!(
        said(&s, mark),
        [dropped("odd: 2 value(s) in 'v' that aren't finite numbers (NaN, infinity or other text) left out of the exploration")]
    );
    assert!(matches!(
        &s.notices_since(mark)[0].localized,
        Some(crate::notice_text::NoticeText::Format {
            key: "{layer}: {count} value(s) in {fields} that aren't finite numbers (NaN, infinity or other text) left out of the exploration",
            args,
        }) if args
            == &[
                ("layer", crate::notice_text::NoticeText::Plain("odd".into())),
                ("count", crate::notice_text::NoticeText::Plain("2".into())),
                ("fields", crate::notice_text::NoticeText::Plain("'v'".into())),
            ]
    ));
    let stats = s.run("table.statistics", &json!({"layer": "odd", "field": "v"})).unwrap();
    assert_eq!(stats["skipped"], 2, "the same rule as table.statistics");
}

#[test]
fn only_the_affected_fields_are_named_each_once() {
    let mut text = clean();
    text[0] = V::Text("abc".into());
    text[1] = V::Text(" ".into()); // blank text is empty, as in `table.statistics`
    let mut s = floats("mix", &[("a", broken()), ("ok", clean()), ("b", text.clone())]);
    let mark = s.notice_mark();
    explore(&mut s, json!({"layer": "mix"}));
    assert_eq!(
        said(&s, mark),
        [dropped("mix: 3 value(s) in 'a', 'b' that aren't finite numbers (NaN, infinity or other text) left out of the exploration")]
    );
    let stats = s.run("table.statistics", &json!({"layer": "mix", "field": "b"})).unwrap();
    assert_eq!(stats["skipped"], 1);

    let mut s = floats("wide", &[("a", broken()), ("b", broken()), ("c", broken()), ("d", text), ("ok", clean())]);
    let mark = s.notice_mark();
    explore(&mut s, json!({"layer": "wide"}));
    assert_eq!(
        said(&s, mark),
        [dropped(
            "wide: 7 value(s) in 'a', 'b', 'c', 'd' that aren't finite numbers (NaN, infinity or other text) left out of the exploration"
        )]
    );

    let mark = s.notice_mark();
    explore(&mut s, json!({"layer": "wide", "fields": ["a", "A"]}));
    assert_eq!(
        said(&s, mark),
        [dropped("wide: 2 value(s) in 'a' that aren't finite numbers (NaN, infinity or other text) left out of the exploration")]
    );
}

#[test]
fn hidden_rows_nulls_and_clean_values_are_not_reported_as_dropped() {
    let mut holes = clean();
    holes[1] = V::Null;
    let mut s = floats("quiet", &[("v", holes), ("ok", clean())]);
    let mark = s.notice_mark();
    explore(&mut s, json!({"layer": "quiet"}));
    assert!(said(&s, mark).is_empty(), "nulls and a clean field stay unsaid");

    let mut s = floats("hidden", &[("v", broken()), ("keep", clean())]);
    s.run("layer.definitionQuery", &json!({"layer": "hidden", "where": "keep <> 2 AND keep <> 4"})).unwrap();
    let mark = s.notice_mark();
    explore(&mut s, json!({"layer": "hidden", "fields": ["v"]}));
    assert_eq!(said(&s, mark), [("hidden: the exploration of 'v' leaves out the 2 feature(s) its definition query hides".into(), None)]);
}

#[test]
fn a_profile_counts_the_values_its_statistics_leave_out() {
    let odd =
        [V::Float(1.0), V::Float(f64::NAN), V::Float(f64::INFINITY), V::Text("abc".into()), V::Null, V::Text(" ".into()), V::Float(5.0)];
    let filled: Vec<V> = (1..=7).map(|n| V::Float(f64::from(n))).collect();
    let mut s = floats("odd", &[("v", odd.to_vec()), ("ok", filled)]);
    let mark = s.notice_mark();
    let res = s.run("data.profile", &json!({"layer": "odd"})).unwrap();
    let v = &res["fields"][0];
    assert_eq!((v["min"].clone(), v["max"].clone(), v["mean"].clone()), (json!(1.0), json!(5.0), json!(3.0)), "{res}");
    assert_eq!(
        said(&s, mark),
        [dropped("odd: 3 value(s) in 'v' that aren't finite numbers (NaN, infinity or other text) left out of the min, max and mean")]
    );
    let stats = s.run("table.statistics", &json!({"layer": "odd", "field": "v"})).unwrap();
    assert_eq!(stats["skipped"], 3, "the same rule as table.statistics");

    let mut s = floats("two", &[("a", broken()), ("ok", clean()), ("b", broken())]);
    let mark = s.notice_mark();
    s.run("data.profile", &json!({"layer": "two"})).unwrap();
    assert_eq!(
        said(&s, mark),
        [dropped("two: 4 value(s) in 'a', 'b' that aren't finite numbers (NaN, infinity or other text) left out of the min, max and mean")]
    );
}

#[test]
fn a_profile_of_clean_values_and_text_fields_says_nothing() {
    let mut ds = Dataset::new(
        "quiet",
        rustgis_data::GeometryType::Point,
        vec![Field::new("v", FieldType::Double), Field::new("name", FieldType::Text)],
    );
    for (r, v) in [V::Float(1.0), V::Null, V::Text("  ".into()), V::Float(3.0)].into_iter().enumerate() {
        ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(r as f64, 0.0))), vec![v, V::Text("abc".into())]);
    }
    let mut s = Session::new(Project::default());
    crate::cmd::layer::add_dataset(&mut s, ds);
    let mark = s.notice_mark();
    let res = s.run("data.profile", &json!({"layer": "quiet"})).unwrap();
    assert_eq!(res["fields"][0]["mean"], 2.0, "{res}");
    assert!(said(&s, mark).is_empty(), "{:?}", said(&s, mark));
}
