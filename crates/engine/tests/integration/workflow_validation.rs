//! Workflow inputs and command error reporting.

use crate::common::{new_session, world};
use rustgis_engine::{Project, Session};
use serde_json::json;

/// `name` in the temporary folder, in full: an agent's relative path is refused while the
/// project isn't saved (#3390).
fn temp_path(name: &str) -> String {
    std::env::temp_dir().join(name).display().to_string()
}

/// A tool reads what its layers show (#1995): the features a definition query keeps, with a
/// selection cut to them, for the input and for an overlay layer. The Select tools leave out the
/// features it hides, a layer it hides entirely is refused, and a tool that reads a layer whole
/// says how many features the query hides.
#[test]
fn tools_read_the_features_a_definition_query_keeps() {
    let mut s = world();
    let shown = |s: &Session, layer: &str| s.map().layer_by_name(layer).unwrap().visible_rows().iter().filter(|v| **v).count();
    let rows = |s: &Session, layer: &str| s.map().layer_by_name(layer).unwrap().dataset.features.len();
    let said = |s: &Session, mark, what: &str| s.notices_since(mark).iter().any(|n| n.text.contains(what));
    let (cities, countries) = (rows(&s, "Cities"), rows(&s, "Countries"));
    // Each run's output has its own name, so one run's layer isn't mistaken for another's.
    let buffer = |out: &str| json!({"tool": "buffer", "params": {"input": "Cities", "distance": 10, "output": out}});
    let query = |s: &mut Session, layer: &str, text: &str| s.run("layer.definitionQuery", &json!({"layer": layer, "where": text})).unwrap();

    // The input: a Buffer of the features the query keeps, not of every city.
    query(&mut s, "Cities", "pop_max > 10000000");
    let big = shown(&s, "Cities");
    assert!(big > 1 && big < cities, "{big} of {cities}");
    s.run("gp.run", &buffer("Big")).unwrap();
    assert_eq!(rows(&s, "Big"), big);
    // A selection within them: its drawn features only.
    let drawn = s.map().layer_by_name("Cities").unwrap().visible_rows();
    let (Some(on), Some(off)) = (drawn.iter().position(|d| *d), drawn.iter().position(|d| !*d)) else { panic!("no drawn and hidden city") };
    let id = s.map().layer_by_name("Cities").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().selection = vec![off, on];
    s.run("gp.run", &buffer("One")).unwrap();
    assert_eq!(rows(&s, "One"), 1);
    // A selection of hidden features only, or a query that hides all of them, is refused: no
    // rows would mean every city.
    s.map_mut().layer_mut(id).unwrap().selection = vec![off];
    let e = s.run("gp.run", &buffer("None")).unwrap_err();
    assert!(e.contains("Cities: its definition query hides every feature the tool would read"), "{e}");
    s.map_mut().layer_mut(id).unwrap().selection.clear();
    query(&mut s, "Cities", "pop_max < 0");
    assert!(s.run("gp.run", &buffer("None")).is_err());
    // Without a query, or with one that doesn't read, every city is buffered, as the map draws them.
    for (i, text) in ["", "no_such_field > 1"].into_iter().enumerate() {
        // The command refuses a query that doesn't read; a saved project can hold one.
        s.map_mut().layer_mut(id).unwrap().definition_query = Some(text.to_string());
        let out = format!("All {i}");
        let mark = s.notice_mark();
        s.run("gp.run", &buffer(&out)).unwrap();
        assert_eq!(rows(&s, &out), cities, "{text:?}");
        let query_notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("definition query")).collect();
        assert_eq!(query_notices.len(), usize::from(!text.is_empty()), "{query_notices:?}");
        if !text.is_empty() {
            assert!(query_notices[0].text.contains("no_such_field"), "{query_notices:?}");
            // Read without the query: a loss, so --strict, Python and MCP see it.
            assert_eq!(query_notices[0].loss(), Some(rustgis_data::loss::LossCode::AssumedNoQuery), "{query_notices:?}");
        }
    }

    // An overlay layer: Clip by the countries the query keeps is Clip by those countries selected.
    let clip = json!({"tool": "clip", "params": {"input": "Cities", "clip": "Countries", "output": "Clipped"}});
    let populous = "pop_est > 100000000";
    s.run("select.byAttributes", &json!({"layer": "Countries", "where": populous})).unwrap();
    s.run("gp.run", &clip).unwrap();
    let selected = rows(&s, "Clipped");
    s.map_mut().clear_selection();
    query(&mut s, "Countries", populous);
    assert!(shown(&s, "Countries") < countries);
    s.run("gp.run", &clip).unwrap();
    assert_eq!(rows(&s, "Clipped"), selected);
    assert!(selected < cities);

    // The Select tools read the whole layer, and select only the features it draws.
    query(&mut s, "Cities", "pop_max > 10000000");
    let mark = s.notice_mark();
    s.run("gp.run", &json!({"tool": "selectByAttributes", "params": {"input": "Cities", "where": "pop_max > 0"}})).unwrap();
    assert_eq!(s.map().layer_by_name("Cities").unwrap().selection.len(), big);
    assert!(said(&s, mark, &format!("{} of the features selected in Cities aren't drawn", cities - big)));
    // And the Select By Attributes command.
    let mark = s.notice_mark();
    let r = s.run("select.byAttributes", &json!({"layer": "Cities", "where": "pop_max > 0"})).unwrap();
    assert_eq!(r["selected"], json!(big));
    assert!(said(&s, mark, &format!("{} more features match but aren't drawn", cities - big)));
    // Both notices are templates a translated interface says in its language; the CLI keeps English.
    let localized: Vec<String> = s.notices_since(mark).iter().filter_map(|n| n.translated(|key, _| format!("<{key}>"))).collect();
    assert!(localized.contains(&"<{n} features selected>".to_string()), "{localized:?}");
    assert!(localized.iter().any(|t| t.starts_with("<{n} more features match but aren't drawn")), "{localized:?}");
    // A query that hides every feature: a Select tool selects nothing, rather than being refused.
    query(&mut s, "Cities", "pop_max < 0");
    s.run("gp.run", &json!({"tool": "selectByAttributes", "params": {"input": "Cities", "where": "pop_max > 0"}})).unwrap();
    assert!(s.map().layer_by_name("Cities").unwrap().selection.is_empty());
    query(&mut s, "Cities", "");
    let mark = s.notice_mark();
    s.run("gp.run", &json!({"tool": "selectByAttributes", "params": {"input": "Cities", "where": "pop_max > 0"}})).unwrap();
    s.run("select.byAttributes", &json!({"layer": "Cities", "where": "pop_max > 0"})).unwrap();
    assert!(!said(&s, mark, "aren't drawn"));

    // Calculate Geometry Attributes updates every row, and says the query hides some.
    query(&mut s, "Countries", populous);
    let mark = s.notice_mark();
    s.run("gp.run", &json!({"tool": "calculateGeometry", "params": {"input": "Countries"}})).unwrap();
    assert_eq!(rows(&s, "Countries"), countries);
    assert!(said(
        &s,
        mark,
        &format!(
            "reads all {countries} features of Countries, including the {} its definition query hides",
            countries - shown(&s, "Countries")
        )
    ));
    // Every row has its area and perimeter, the hidden countries' as much as the drawn ones'.
    let layer = s.map().layer_by_name("Countries").unwrap();
    let ds = &layer.dataset;
    let (area, perimeter) = (ds.field_index("area_km2").unwrap(), ds.field_index("perimeter_km").unwrap());
    let hidden = layer.visible_rows().iter().position(|v| !*v).unwrap();
    for row in [hidden, layer.visible_rows().iter().position(|v| *v).unwrap()] {
        assert!(ds.value(row, area).as_f64().is_some_and(|a| a > 0.0), "row {row}");
        assert!(ds.value(row, perimeter).as_f64().is_some_and(|p| p > 0.0), "row {row}");
    }
    query(&mut s, "Countries", "");
    let mark = s.notice_mark();
    s.run("gp.run", &json!({"tool": "calculateGeometry", "params": {"input": "Countries"}})).unwrap();
    assert!(!said(&s, mark, "definition query"));
}

#[test]
fn crs_identifier_error_codes_reach_command_results() {
    use rustgis_data::error::ErrorCode;
    use rustgis_data::raster::Crs;

    let mut session = new_session(Project::default());
    rustgis_engine::cmd::layer::add_dataset(
        &mut session,
        rustgis_data::Dataset::new("crs_target", rustgis_data::GeometryType::Point, Vec::new()),
    );
    for text in ["not a CRS", "ESRI:abc", "VN-2000"] {
        let legacy = Crs::parse(text).unwrap_err();
        assert_eq!(ErrorCode::from_message(&legacy), None);
        let error = session.run("layer.defineProjection", &json!({"layer": "crs_target", "crs": text})).unwrap_err();
        assert_eq!(error, ErrorCode::InvalidCrs.message(&legacy));
        assert_eq!(session.map().layer_by_name("crs_target").unwrap().dataset.held_in, Crs::LonLat);
    }
    for text in ["EPSG:4326", "4326", "urn:ogc:def:crs:EPSG::4326", "OGC:CRS84"] {
        assert!(session.run("layer.defineProjection", &json!({"layer": "crs_target", "crs": text})).is_ok(), "{text}");
        assert_eq!(session.map().layer_by_name("crs_target").unwrap().dataset.held_in, Crs::LonLat);
    }
    let missing = session.run("layer.defineProjection", &json!({"layer": "absent", "crs": "not a CRS"})).unwrap_err();
    assert_eq!(ErrorCode::from_message(&missing), Some(ErrorCode::LayerNotFound));
    let no_crs = session.run("layer.defineProjection", &json!({"layer": "crs_target"})).unwrap_err();
    assert_ne!(ErrorCode::from_message(&no_crs), Some(ErrorCode::InvalidCrs));
    // Catalog support and conversion failures are not proof of a malformed identifier.
    for text in ["EPSG:4294967295", "+proj=not_a_projection", "PROJCRS[broken"] {
        let legacy = Crs::parse(text).unwrap_err();
        let error = session.run("layer.defineProjection", &json!({"layer": "crs_target", "crs": text})).unwrap_err();
        assert_eq!(error, legacy);
        assert_eq!(ErrorCode::from_message(&error), None);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn missing_shapefile_with_crs_override_retains_io_code() {
    use rustgis_data::error::ErrorCode;
    let path = temp_path(&format!("rustgis-crs-override-{}-missing.shp", std::process::id()));
    assert!(!std::path::Path::new(&path).exists());
    let mut session = new_session(Project::default());
    let error = session.run("layer.addData", &json!({"path": path, "stream": false, "crs": "EPSG:4326"})).unwrap_err();
    assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::FileNotFound), "{error}");
    assert!(error.contains(&path), "{error}");
    assert!(session.map().layers.is_empty());
}

#[test]
fn missing_file_error_codes_reach_file_commands_and_their_diagnostic_records() {
    use rustgis_data::error::ErrorCode;
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-file-error-codes-{}-{nanos}", std::process::id())));
    std::fs::create_dir(&dir.0).unwrap();
    let mut session = new_session(Project::default());
    // No layer prerequisite: these refusals reach the required path at command ingress.
    for command in ["layer.addData", "info.fileLayers", "info.fileColumns"] {
        for (params, code, detail) in [
            (json!({}), ErrorCode::MissingParameter, "path is required"),
            (json!({"path": true}), ErrorCode::InvalidParameter, "path must be a string"),
            (json!({"path": null}), ErrorCode::InvalidParameter, "path must be a string"),
        ] {
            let error = session.run(command, &params).unwrap_err();
            assert_eq!(error, code.message(detail), "{command}");
        }
    }
    for (command, file, stream) in [
        ("layer.addData", "missing.geojson", false),
        ("layer.addData", "streamed-missing.geojson", true),
        ("info.fileLayers", "missing.gpx", false),
        ("info.fileColumns", "missing.csv", false),
    ] {
        let path = dir.0.join(file);
        session.diagnostics.clear();
        let mut params = json!({"path": path});
        if stream {
            params["stream"] = json!(true);
        }
        let error = session.run(command, &params).unwrap_err();
        assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::FileNotFound), "{command}: {error}");
        assert!(error.contains(file), "{error}");
        assert!(session.map().layers.is_empty());
        let records = session.diagnostics.records();
        let record = records.last().unwrap();
        assert_eq!(record.severity, rustgis_data::diagnostics::Severity::Error);
        assert_eq!(ErrorCode::from_message(&record.message), Some(ErrorCode::FileNotFound));
        assert!(record.message.contains(file));
    }
    let directory = session.run("info.fileColumns", &json!({"path": dir.0})).unwrap_err();
    assert!(directory.contains("not a regular file"), "{directory}");
    assert_eq!(ErrorCode::from_message(&directory), None);
}

#[test]
fn required_text_error_codes_keep_text_and_layer_failures_separate() {
    use rustgis_data::error::ErrorCode;
    let mut session = new_session(Project::default());
    for (params, code, detail) in [
        (json!({}), ErrorCode::MissingParameter, "fileName is required"),
        (json!({"fileName": false}), ErrorCode::InvalidParameter, "fileName must be a string"),
        (json!({"fileName": "data.geojson"}), ErrorCode::MissingParameter, "text is required"),
        (json!({"fileName": "data.geojson", "text": null}), ErrorCode::InvalidParameter, "text must be a string"),
    ] {
        let error = session.run("layer.addDataText", &params).unwrap_err();
        assert_eq!(error, code.message(detail));
    }
    // Empty text still passes s_req and reaches the format reader.
    let error = session.run("layer.addDataText", &json!({"fileName": "data.geojson", "text": ""})).unwrap_err();
    assert_ne!(ErrorCode::from_message(&error), Some(ErrorCode::MissingParameter));
    assert_ne!(ErrorCode::from_message(&error), Some(ErrorCode::InvalidParameter));
    assert!(error.contains("data.geojson"), "{error}");
    let error = session.run("layer.addSample", &json!({"name": ""})).unwrap_err();
    assert_eq!(error, "no sample ''");
    // This command resolves its layer before reading crs; preserve that order.
    let error = session.run("layer.defineProjection", &json!({"crs": null})).unwrap_err();
    assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::NoActiveLayer), "{error}");
    let error = session.run("layer.defineProjection", &json!({"layer": "missing", "crs": null})).unwrap_err();
    assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::LayerNotFound), "{error}");
    session.run("layer.addSample", &json!({"name": "cities"})).unwrap();
    for (params, code, detail) in [
        (json!({}), ErrorCode::MissingParameter, "crs is required"),
        (json!({"crs": null}), ErrorCode::InvalidParameter, "crs must be a string"),
    ] {
        let error = session.run("layer.defineProjection", &params).unwrap_err();
        assert_eq!(error, code.message(detail));
    }
}
