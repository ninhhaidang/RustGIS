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
    assert!(notices[0].text.contains("2 rows drawn as no data"), "the notice must count both rows: {}", notices[0].text);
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
    // Neither finite extreme is a sentinel. A failed conversion differs under the two
    // fallbacks for the numerator, or becomes the already-invalid divisor zero.
    assert_eq!(fill[2], json!(["to-number", ["get", "affected"], 0]));
    assert_eq!(fill[4], json!(["to-number", ["get", "population.pop"], 0]));
    let defined = &branch[1][1];
    assert_eq!(defined[1][3], json!(["<=", ["abs", ["var", "v"]], f64::MAX]));
    assert_eq!(defined[2], json!(["==", ["var", "v"], ["to-number", ["get", "affected"], 1]]));
    assert_eq!(defined[3][3], json!(["<=", ["abs", ["var", "d"]], f64::MAX]));
    assert_eq!(defined[4], json!(["!=", ["var", "d"], 0]));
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
    for kept in [json!({}), json!({"normalization":"POPULATION.POP"})] {
        set(&mut s, kept).unwrap();
        assert_numbers(graduated(&s).1, &[0.01, 2.469134]);
    }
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

#[test]
fn refresh_checks_the_graduated_divisor_even_when_the_numerator_is_joined() {
    let url = "https://group-none757.example.org/collections";
    let document = json!({"collections":[{"id":"old","title":"old",
            "links":[{"rel":"items","type":"application/geo+json","href":format!("{url}/old/items")}]}]})
    .to_string();
    let answers = |s: &mut Session, params: &Value, text: &str| {
        let plan = s.run("service.layers", params).unwrap();
        json!([{"url":plan["layers"][0]["offer"]["url"],"text":text}])
    };
    let rows = |properties: Value, matched: usize| {
        json!({"type":"FeatureCollection", "numberMatched":matched, "numberReturned":1,
            "features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1,2]},"properties":properties}]})
        .to_string()
    };
    let full = rows(json!({"code":1,"population":100}), 1);
    for (answer, keep) in [
        (full.clone(), true),
        (rows(json!({"code":1}), 2), true),
        (rows(json!({"code":1}), 1), false),
        (rows(json!({"code":1,"population":"unknown"}), 1), false),
    ] {
        let mut s = new_session(Project::default());
        let mut p = json!({"url":url, "type":"ogcapi", "text":document});
        p["responses"] = answers(&mut s, &p, &full);
        let imported = s.run("service.import", &p).unwrap();
        let id = imported["layers"][0].as_u64().unwrap() as u32;
        s.run("layer.addDataText", &json!({"fileName":"cases.csv","name":"cases","text":"code,n\n1,7\n2,4\n"})).unwrap();
        s.run("layer.addJoin", &json!({"layer":id,"field":"code","joinTable":"cases"})).unwrap();
        s.run("layer.symbology", &json!({"layer":id,"type":"graduated","field":"cases.n","normalization":"population"})).unwrap();
        let mut q = json!({"url":url,"group":imported["group"],"text":document});
        q["responses"] = answers(&mut s, &q, &answer);
        let mark = s.notice_mark();
        s.run("service.refresh", &q).unwrap();
        let renderer = &s.map().layer(id).unwrap().renderer;
        assert_eq!(renderer.normalization(), keep.then_some("population"), "{answer}");
        assert_eq!(s.notices_since(mark).iter().any(|n| n.text.contains("drawn with a single symbol")), !keep, "{answer}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn scripts_and_tasks_prepare_normalized_classes_and_inherited_divisors() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    for command in ["script.run", "task.run"] {
        let mut s = session_with_regions(Some(POPULATIONS));
        join_population(&mut s);
        s.statistics_need_read_ahead(true);
        let first = json!({"layer":"regions","type":"graduated","field":"affected","normalization":"population.pop"});
        let second = json!({"layer":"regions","type":"graduated","classes":3,"method":"quantile"});
        let p = if command == "script.run" {
            json!({"script":format!("layer.symbology {first}\nlayer.symbology {second}")})
        } else {
            s.run(
                "task.new",
                &json!({"name":"Rates","steps":[
                    {"title":"Divide", "command":"layer.symbology","params":first},
                    {"title":"Classify", "command":"layer.symbology","params":second}
                ]}),
            )
            .unwrap();
            json!({"task":"Rates"})
        };
        let before = s.map().layer_by_name("regions").unwrap().renderer.clone();
        let depth = s.undo_depth();
        let ahead = read_ahead(&mut s, command, &p).unwrap();
        assert!(ahead.reads(), "{command}");
        let read = ahead.run(&Control::new()).unwrap();
        assert_eq!(s.map().layer_by_name("regions").unwrap().renderer, before);
        read_land(&mut s, read).unwrap();
        let (layer, breaks) = graduated(&s);
        assert_eq!(layer.renderer.normalization(), Some("population.pop"));
        assert_eq!(breaks.len(), 3);
        assert_eq!(s.undo_depth(), depth + 1);
        s.run("edit.undo", &Value::Null).unwrap();
        assert_eq!(s.map().layer_by_name("regions").unwrap().renderer, before);
    }
}

/// The layer is made once on the script's copy and again when the script lands.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_script_normalizes_a_layer_its_earlier_step_made() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    let mut s = session_with_regions(None);
    s.statistics_need_read_ahead(true);
    let buffer = json!({"tool":"buffer","params":{"input":"regions","distance":10,"output":"Near"}});
    let style = json!({"layer":"Near","type":"graduated","field":"affected","normalization":"affected"});
    let p = json!({"script":format!("gp.run {buffer}\nlayer.symbology {style}")});
    let read = read_ahead(&mut s, "script.run", &p).unwrap().run(&Control::new()).unwrap();
    read_land(&mut s, read).unwrap();
    assert_eq!(s.map().layer_by_name("Near").unwrap().renderer.normalization(), Some("affected"));
}

/// The join is refreshed once on the script's copy and again when the script lands.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_script_normalizes_by_a_joined_field_its_earlier_step_changed() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    let mut s = session_with_regions(Some(POPULATIONS));
    join_population(&mut s);
    s.statistics_need_read_ahead(true);
    let edit = json!({"table":"population","field":"pop","expression":"pop * 2"});
    let style = json!({"layer":"regions","type":"graduated","field":"affected","normalization":"population.pop","method":"equalInterval","classes":2});
    let p = json!({"script":format!("edit.calculateField {edit}\nlayer.symbology {style}")});
    let read = read_ahead(&mut s, "script.run", &p).unwrap().run(&Control::new()).unwrap();
    read_land(&mut s, read).unwrap();
    let doubled = [12_345.0 / 2e6, 6_789.0 / 4e6, 1_234_567.0 / 1e6, 900.0 / 5e5, 3_000.0 / 8e6];
    assert_numbers(graduated(&s).1, &equal_interval(&doubled, 2));

    // A table changed while the script was prepared gives other classes: refused.
    let read = read_ahead(&mut s, "script.run", &p).unwrap().run(&Control::new()).unwrap();
    s.run("edit.calculateField", &json!({"table":"population","field":"pop","expression":"pop + 1"})).unwrap();
    let before = graduated(&s).0.renderer.clone();
    assert!(read_land(&mut s, read).is_err());
    assert_eq!(graduated(&s).0.renderer, before);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn normalized_background_reads_reject_newer_styles_or_coordinate_metadata() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::{
        BackgroundCaller,
        cmd::reads::{read_ahead, read_land},
    };
    for change in ["renderer", "held_in", "crs"] {
        let mut s = session_with_regions(Some(POPULATIONS));
        join_population(&mut s);
        let id = s.map().layer_by_name("regions").unwrap().id;
        let p = json!({"layer":id,"type":"graduated","field":"affected","normalization":"population.pop"});
        s.run("layer.symbology", &p).unwrap();
        s.statistics_need_read_ahead(true);
        let inherited = json!({"layer":id,"type":"graduated","classes":3});
        let clear = json!({"layer":id,"type":"graduated","normalization":null});
        for caller in [BackgroundCaller::Assistant, BackgroundCaller::Mcp] {
            assert!(s.starts_in_background("layer.symbology", &p, caller));
            assert!(s.starts_in_background("layer.symbology", &inherited, caller));
            assert!(!s.starts_in_background("layer.symbology", &clear, caller));
        }
        let read = read_ahead(&mut s, "layer.symbology", &p).unwrap().run(&Control::new()).unwrap();
        match change {
            "renderer" => {
                s.run("layer.symbology", &clear).unwrap();
            }
            "held_in" => s.map_mut().layer_mut(id).unwrap().dataset.held_in = rustgis_data::raster::Crs::WebMercator,
            _ => s.map_mut().layer_mut(id).unwrap().dataset.crs = Some(rustgis_data::raster::Crs::WebMercator),
        }
        let before = graduated(&s).0.renderer.clone();
        let depth = s.undo_depth();
        assert!(read_land(&mut s, read).unwrap_err().contains("layer changed"), "{change}");
        assert_eq!(graduated(&s).0.renderer, before);
        assert_eq!(s.undo_depth(), depth);
    }
}
