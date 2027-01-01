use super::common::new_session;
use rustgis_engine::{Project, Session};
use rustgis_map::Renderer;
use serde_json::{Value, json};

const REGIONS: &[(&str, &str, i64)] =
    &[("Alpha", "a", 12_345), ("Côte Nord", "b", 6_789), ("Gamma Republic", "g", 1_234_567), ("Delta", "d", 900), ("Epsilon", "e", 3_000)];

const POPULATIONS: &str = "id,pop\na,1000000\nb,2000000\ng,500000\nd,250000\ne,4000000\n";
const POPULATIONS_WITH_ZERO_AND_MISSING: &str = "id,pop\na,0\ng,500000\nd,250000\ne,4000000\n";
const NORMALIZATION_CAPABILITY: &str = "graduated-normalization";

fn session_with_regions(populations: Option<&str>) -> Session {
    let features: Vec<Value> = REGIONS
        .iter()
        .enumerate()
        .map(|(i, (name, id, affected))| {
            let x = i as f64 * 2.0;
            json!({
                "type": "Feature",
                "properties": {"name": name, "id": id, "affected": affected},
                "geometry": {"type": "Polygon", "coordinates": [[[x, 0.0], [x + 1.0, 0.0], [x + 1.0, 1.0], [x, 1.0], [x, 0.0]]]},
            })
        })
        .collect();
    let geojson = json!({"type": "FeatureCollection", "features": features}).to_string();
    let (regions, _) = rustgis_data::io::read_geojson(&geojson, "regions").unwrap();

    let mut session = new_session(Project::default());
    session.map_mut().add_dataset(regions);
    if let Some(populations) = populations {
        let (table, _) = rustgis_data::io::read_csv(populations, "population").unwrap();
        session.project.add_table(table);
    }
    session
}

fn join_population(session: &mut Session) {
    session.run("layer.addJoin", &json!({"layer": "regions", "field": "id", "joinTable": "population"})).unwrap();
}

fn graduated(session: &Session) -> (&rustgis_map::Layer, &[f64]) {
    let layer = session.map().layer_by_name("regions").unwrap();
    let Renderer::Graduated { breaks, .. } = &layer.renderer else { panic!("graduated renderer expected") };
    (layer, breaks)
}

fn equal_interval(values: &[f64], classes: usize) -> Vec<f64> {
    let lo = values.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    (1..=classes).map(|i| lo + (hi - lo) * i as f64 / classes as f64).collect()
}

fn assert_numbers(actual: &[f64], expected: &[f64]) {
    assert_eq!(actual.len(), expected.len());
    for (actual, expected) in actual.iter().zip(expected) {
        assert!((actual - expected).abs() < 1e-11, "{actual} != {expected}");
    }
}

fn class_keys(layer: &rustgis_map::Layer) -> Vec<Option<usize>> {
    let classer = layer.renderer.classer(&layer.dataset, None);
    (0..layer.dataset.features.len()).map(|row| layer.renderer.class_key(&layer.dataset, row, &classer)).collect()
}

fn saved_text(session: &mut Session) -> Value {
    let (text, _) = session.project.saved_text(None).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn has_capability(saved: &Value, capability: &str) -> bool {
    saved["requires"].as_array().is_some_and(|required| required.contains(&json!(capability)))
}

#[test]
fn graduated_without_normalization_keeps_raw_values_and_saves_no_new_capability() {
    let mut session = session_with_regions(None);
    session
        .run(
            "layer.symbology",
            &json!({"layer": "regions", "type": "graduated", "field": "affected", "method": "equalInterval", "classes": 5}),
        )
        .unwrap();

    let (layer, breaks) = graduated(&session);
    let affected: Vec<f64> = REGIONS.iter().map(|(_, _, value)| *value as f64).collect();
    assert_numbers(breaks, &equal_interval(&affected, 5));
    assert!(serde_json::to_value(&layer.renderer).unwrap()["Graduated"].get("normalization").is_none());
    assert_eq!(class_keys(layer), [Some(0), Some(0), Some(4), Some(0), Some(0)]);

    let saved = saved_text(&mut session);
    assert!(!has_capability(&saved, NORMALIZATION_CAPABILITY), "{saved}");
}

#[test]
fn normalization_is_rejected_for_unique_values() {
    let mut session = session_with_regions(Some(POPULATIONS));
    join_population(&mut session);
    let layer = session.map().layer_by_name("regions").unwrap();
    let before = layer.renderer.clone();
    let undo_depth = session.undo_depth();

    for by in [json!("population.pop"), Value::Null] {
        let p = json!({"layer":"regions", "type":"unique", "field":"name", "normalization":by});
        assert!(session.run("layer.symbology", &p).is_err());
    }
    assert_eq!(session.map().layer_by_name("regions").unwrap().renderer, before);
    assert_eq!(session.undo_depth(), undo_depth);
}

#[test]
fn graduated_normalization_uses_ratio_for_breaks_drawing_and_legend_and_tracks_join_edits() {
    let mut session = session_with_regions(Some(POPULATIONS));
    session.run("edit.enable", &json!({"on": true})).unwrap();
    join_population(&mut session);
    let mark = session.notice_mark();
    session
        .run(
            "layer.symbology",
            &json!({
                "layer": "regions",
                "type": "graduated",
                "field": "affected",
                "normalization": "population.pop",
                "method": "equalInterval",
                "classes": 5,
            }),
        )
        .unwrap();
    assert!(session.notices_since(mark).is_empty(), "valid divisors need no notice");

    let ratios = [0.012345, 0.0033945, 2.469134, 0.0036, 0.00075];
    let (layer, breaks) = graduated(&session);
    assert_numbers(breaks, &equal_interval(&ratios, 5));
    // Streamed drawing and source repair both need the divisor as a numeric field.
    assert!(layer.named_fields().any(|field| matches!(field, rustgis_map::FieldRead::Number("population.pop"))));
    assert_eq!(class_keys(layer), [Some(0), Some(0), Some(4), Some(0), Some(0)]);

    // The published web style also classifies the ratio, guarding the division by zero.
    let style = rustgis_engine::cmd::sharing::web_style(layer).to_string();
    assert!(style.contains(r#"["/","#) && style.contains(r#"["get","population.pop"]"#) && style.contains(r#"["case","#), "{style}");
    let renderer = &layer.renderer;
    let classer = renderer.classer(&layer.dataset, None);
    let legend = renderer.legend();
    assert_eq!(legend.len(), 5);
    for row in 0..ratios.len() {
        let slot = class_keys(layer)[row].unwrap();
        let (label, is_range) = renderer.class_label(&layer.dataset, row, &classer).unwrap();
        assert!(is_range);
        assert_eq!(label, legend[slot].label);
        assert_eq!(renderer.symbol_for(&layer.dataset, row), legend[slot].symbol);
    }

    // The divisor is a joined field. Editing its source changes the feature's class immediately;
    // Undo restores the original ratio and class.
    session.run("edit.setValue", &json!({"table": "population", "row": 0, "field": "pop", "value": 1_000})).unwrap();
    assert_eq!(class_keys(graduated(&session).0)[0], Some(4));
    session.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(class_keys(graduated(&session).0)[0], Some(0));

    let saved = saved_text(&mut session);
    assert!(has_capability(&saved, NORMALIZATION_CAPABILITY), "{saved}");
    let saved_layer = saved["maps"][0]["layers"].as_array().unwrap().iter().find(|l| l["name"] == "regions").unwrap();
    assert_eq!(saved_layer["renderer"]["Graduated"]["normalization"], "population.pop");

    let reopened = new_session(Project::from_json(&saved.to_string()).unwrap());
    let (layer, reopened_breaks) = graduated(&reopened);
    assert_eq!(serde_json::to_value(&layer.renderer).unwrap()["Graduated"]["normalization"], "population.pop");
    assert_numbers(reopened_breaks, &equal_interval(&ratios, 5));
    assert_eq!(class_keys(layer), [Some(0), Some(0), Some(4), Some(0), Some(0)]);
}

#[test]
fn graduated_normalization_treats_zero_and_missing_join_values_as_no_data_once() {
    let mut session = session_with_regions(Some(POPULATIONS_WITH_ZERO_AND_MISSING));
    join_population(&mut session);
    let mark = session.notice_mark();
    session
        .run(
            "layer.symbology",
            &json!({
                "layer": "regions",
                "type": "graduated",
                "field": "affected",
                "normalization": "population.pop",
                "method": "equalInterval",
                "classes": 5,
            }),
        )
        .unwrap();

    let notices = session.notices_since(mark);
    assert_eq!(notices.len(), 1, "one counted notice for both invalid divisors: {notices:?}");
    assert!(notices[0].text.contains('2'), "the notice must count both rows: {}", notices[0].text);
    assert!(notices[0].text.to_ascii_lowercase().contains("no data"), "{}", notices[0].text);

    let layer = graduated(&session).0;
    assert_eq!(class_keys(layer), [None, None, Some(4), Some(0), Some(0)]);
    let (entries, _) = layer.counted_legend(1.0, &Default::default(), false, true);
    assert!(entries.iter().any(|e| e.label == "No data" && e.count == Some(2)));
    let web = rustgis_engine::cmd::sharing::web_style(layer);
    let fill = &web["layers"][0]["paint"]["fill-color"];
    let no_data = layer.renderer.no_data_legend(&layer.dataset, None).unwrap().symbol.fill.hex();
    assert_eq!(fill[0], "let", "{fill}");
    // Both a missing or zero denominator and an overflow take the no-data symbol.
    let branch = &fill[5];
    assert_eq!(branch[0], "case");
    assert_eq!(branch[2], no_data);
    assert_eq!(branch[3][3][2], no_data);
    assert_ne!(no_data, layer.renderer.legend()[0].symbol.fill.hex());
    let all_rows = [true; 5];
    assert_eq!(layer.renderer.no_data_legend(&layer.dataset, Some(&all_rows)).unwrap().label, "No data");
}

#[test]
fn manual_ratio_bounds_stay_in_ratio_units_until_the_divisor_is_cleared() {
    let mut s = session_with_regions(Some(POPULATIONS));
    join_population(&mut s);
    let set = |s: &mut Session, values: Value| {
        let mut params = json!({"layer":"regions", "type":"graduated", "method":"manual"});
        params.as_object_mut().unwrap().extend(values.as_object().unwrap().clone());
        s.run("layer.symbology", &params)
    };
    set(&mut s, json!({"field":"affected", "normalization":"population.pop", "breaks":[0.01]})).unwrap();
    assert_numbers(graduated(&s).1, &[0.01, 2.469134]);
    set(&mut s, json!({})).unwrap();
    assert_numbers(graduated(&s).1, &[0.01, 2.469134]);
    for invalid in [json!("name"), json!("unknown"), json!(5)] {
        assert!(set(&mut s, json!({"normalization":invalid})).is_err());
        assert_numbers(graduated(&s).1, &[0.01, 2.469134]);
    }
    set(&mut s, json!({"normalization":null, "breaks":[1000]})).unwrap();
    assert_numbers(graduated(&s).1, &[1000.0, 1_234_567.0]);
    assert_eq!(graduated(&s).0.renderer.normalization(), None);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn normalized_classes_land_from_the_read_queue_and_refuse_a_changed_query() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    let mut s = session_with_regions(Some(POPULATIONS));
    join_population(&mut s);
    s.statistics_need_read_ahead(true);
    let p = json!({"layer":"regions", "type":"graduated", "field":"affected", "normalization":"population.pop"});
    assert!(s.run("layer.symbology", &p).unwrap_err().contains("background read queue"));
    let ahead = read_ahead(&mut s, "layer.symbology", &p).unwrap();
    assert!(ahead.reads());
    let read = ahead.run(&Control::new()).unwrap();
    read_land(&mut s, read).unwrap();
    assert_eq!(graduated(&s).0.renderer.normalization(), Some("population.pop"));

    let p = json!({"layer":"regions","type":"graduated","method":"quantile","classes":3});
    let again = read_ahead(&mut s, "layer.symbology", &p).unwrap();
    assert!(again.reads(), "reusing the divisor also runs off the frame");
    let read = again.run(&Control::new()).unwrap();
    s.run("layer.definitionQuery", &json!({"layer":"regions","where":"affected > 1000"})).unwrap();
    let depth = s.undo_depth();
    assert!(read_land(&mut s, read).unwrap_err().contains("layer changed"));
    assert_eq!(s.undo_depth(), depth);
    let before = graduated(&s).0.renderer.clone();
    let ahead = read_ahead(&mut s, "layer.symbology", &p).unwrap();
    let control = Control::new();
    control.cancel();
    assert!(ahead.run(&control).is_err());
    assert_eq!(graduated(&s).0.renderer, before);
}
