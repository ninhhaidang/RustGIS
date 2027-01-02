//! Parameter validation and the limits on command inputs and results.

use crate::common::numbered_points;
use crate::common::raster_fixture::dem_b64;
use crate::common::{new_session, world};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// A calculation rule and Calculate Field refuse quoted text past the expression language's length
/// limit, as the language refuses any other expression that long (#2783): no rule is kept and no
/// value changes.
#[test]
fn a_calculation_past_the_length_limit_is_refused_by_rules_and_calculate_field() {
    let mut s = numbered_points(&[1]);
    let long = format!("'{}'", "a".repeat(rustgis_data::query::MAX_LEN - 1));
    let rule = json!({"layer": "Herds", "name": "Long", "kind": "calculation", "field": "name", "expression": long});
    let refused = s.run("data.attributeRule", &rule).err();
    assert_eq!(refused.as_deref(), Some("the expression is too long"), "the rule");
    assert!(s.map().layer_by_name("Herds").unwrap().design.rules.is_empty(), "no rule kept");
    let refused = s.run("edit.calculateField", &json!({"layer": "Herds", "field": "name", "expression": long})).err();
    assert_eq!(refused.as_deref(), Some("the expression is too long"), "Calculate Field");
    let ds = &s.map().layer_by_name("Herds").unwrap().dataset;
    assert_eq!(ds.value(0, ds.field_index("name").unwrap()).to_string(), "h1");
    // One already in a project (an earlier version, a hand-edited file) is a rule that doesn't
    // read, skipped as such: an edit goes through and the rule writes nothing.
    let id = s.map().layer_by_name("Herds").unwrap().id;
    let kept = rustgis_map::design::AttributeRule {
        name: "Long".into(),
        kind: rustgis_map::design::RuleKind::Calculation,
        field: "name".into(),
        expression: long,
    };
    s.map_mut().layer_mut(id).unwrap().design.rules.push(kept);
    // A rule that reads beside it: it computes, and isn't named as skipped.
    let clean = json!({"layer": "Herds", "name": "Code", "kind": "calculation", "field": "code", "expression": "n * 10"});
    s.run("data.attributeRule", &clean).unwrap();
    let mark = s.notice_mark();
    s.run("edit.setValue", &json!({"layer": "Herds", "row": 0, "field": "n", "value": 2})).unwrap();
    let ds = &s.map().layer_by_name("Herds").unwrap().dataset;
    assert_eq!(ds.value(0, ds.field_index("name").unwrap()).to_string(), "h1", "the rule wrote nothing");
    assert_eq!(ds.value(0, ds.field_index("code").unwrap()).to_string(), "20", "the clean rule computed");
    // Said, not silent: the layer, how many, and which.
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).filter(|t| t.contains("no longer read")).collect();
    assert_eq!(said, ["Herds: 1 calculation rule(s) skipped because they no longer read, so their fields weren't computed: Long"]);
    // Without one that doesn't read, nothing is said.
    s.map_mut().layer_mut(id).unwrap().design.rules.retain(|r| r.name != "Long");
    let mark = s.notice_mark();
    s.run("edit.setValue", &json!({"layer": "Herds", "row": 0, "field": "n", "value": 3})).unwrap();
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("no longer read")), "{:?}", s.notices_since(mark));
    // Deleting a field drops the rules that no longer read, and says so: here the long rule,
    // put back, on a field other than the one deleted.
    let rules_before = s.map().layer_by_name("Herds").unwrap().design.rules.len();
    let kept = rustgis_map::design::AttributeRule {
        name: "Long".into(),
        kind: rustgis_map::design::RuleKind::Calculation,
        field: "name".into(),
        expression: format!("'{}'", "a".repeat(rustgis_data::query::MAX_LEN - 1)),
    };
    s.map_mut().layer_mut(id).unwrap().design.rules.push(kept);
    let mark = s.notice_mark();
    let r = s.run("edit.deleteField", &json!({"layer": "Herds", "field": "code"})).unwrap();
    assert_eq!(r["rulesRemoved"], 2, "the long rule and Code, whose field went");
    assert_eq!(s.map().layer_by_name("Herds").unwrap().design.rules.len(), rules_before - 1);
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).filter(|t| t.contains("rule(s)")).collect();
    assert_eq!(said, ["Herds: deleting field code removed 2 attribute rule(s) that used it or no longer read: Code, Long"]);
    // A field no rule depends on: the rule that reads another stays, and nothing is said.
    let twice = json!({"layer": "Herds", "name": "Twice", "kind": "calculation", "field": "n", "expression": "n * 2"});
    s.run("data.attributeRule", &twice).unwrap();
    let mark = s.notice_mark();
    let r = s.run("edit.deleteField", &json!({"layer": "Herds", "field": "name"})).unwrap();
    assert_eq!(r["rulesRemoved"], 0);
    assert_eq!(s.map().layer_by_name("Herds").unwrap().design.rules.len(), 1, "Twice kept");
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("rule(s)")), "{:?}", s.notices_since(mark));
}

/// A constraint rule that no longer reads (one past the length limit, from an earlier version or a
/// hand-edited file) is skipped by an edit and said once; a constraint that reads says nothing.
#[test]
fn a_constraint_rule_that_no_longer_reads_is_said_when_an_edit_skips_it() {
    let mut s = numbered_points(&[1]);
    let id = s.map().layer_by_name("Herds").unwrap().id;
    let rule = |expression: String| rustgis_map::design::AttributeRule {
        name: "Long".into(),
        kind: rustgis_map::design::RuleKind::Constraint,
        field: String::new(),
        expression,
    };
    s.map_mut().layer_mut(id).unwrap().design.rules.push(rule(format!("'{}'", "a".repeat(rustgis_data::query::MAX_LEN - 1))));
    let mark = s.notice_mark();
    s.run("edit.setValue", &json!({"layer": "Herds", "row": 0, "field": "n", "value": 2})).unwrap();
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).filter(|t| t.contains("no longer read")).collect();
    assert_eq!(said, ["Herds: 1 constraint rule(s) skipped because they no longer read, so edits weren't checked against them: Long"]);
    // A constraint that reads, and holds: nothing said.
    s.map_mut().layer_mut(id).unwrap().design.rules = vec![rule("n > 0".into())];
    let mark = s.notice_mark();
    s.run("edit.setValue", &json!({"layer": "Herds", "row": 0, "field": "n", "value": 3})).unwrap();
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("no longer read")), "{:?}", s.notices_since(mark));
}

#[test]
fn malformed_number_codes_reach_command_results() {
    use rustgis_data::error::ErrorCode;
    let mut s = world();
    for literal in ["1.2.3", "."] {
        let undo = s.undo_depth();
        let before = s.project.saved_text(None).unwrap().0;
        let error = s.run("select.byAttributes", &json!({"layer": "Cities", "where": format!("pop_max > {literal}")})).unwrap_err();
        assert_eq!(
            error,
            ErrorCode::InvalidExpression.message(format!(
                "A number in the expression is not written correctly. Use digits with at most one decimal point.\n\nbad number '{literal}'"
            ))
        );
        assert_eq!(s.undo_depth(), undo);
        assert_eq!(s.project.saved_text(None).unwrap().0, before);
    }
    let error = s.run("select.byAttributes", &json!({"layer": "Cities", "where": "pop_max > 9007199254740993.0"})).unwrap_err();
    assert_eq!(ErrorCode::from_message(&error), None);
    assert!(error.contains("would be rounded"), "{error}");
    s.run("select.byAttributes", &json!({"layer": "Cities", "where": "name = 'Paris' AND pop_max > .5"})).unwrap();
    assert_eq!(s.map().layer_by_name("Cities").unwrap().selection.len(), 1);
}

#[test]
fn expression_syntax_codes_reach_command_results() {
    use rustgis_data::error::ErrorCode;
    let mut s = new_session(rustgis_engine::sample::world_project());
    s.map_mut().editing.settings.enabled = true;
    for expression in ["'unfinished", "!name", "@", "`", "", "area(", "pop_max >", "(name = 'Paris'"] {
        let plain = rustgis_data::query::parse(expression, &s.map().layer_by_name("Cities").unwrap().dataset).unwrap_err();
        assert_eq!(ErrorCode::from_message(&plain), None, "unadopted parser API stays plain: {plain}");
        let undo = s.undo_depth();
        let before = s.project.saved_text(None).unwrap().0;
        let error = s.run("select.byAttributes", &json!({"layer": "Cities", "where": expression})).unwrap_err();
        assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::InvalidExpression), "{expression}: {error}");
        assert!(error.ends_with(&plain), "original parser detail retained: {error}");
        assert_eq!(s.undo_depth(), undo);
        assert_eq!(s.project.saved_text(None).unwrap().0, before);
    }
    for command in ["select.byAttributes", "layer.definitionQuery", "edit.calculateField"] {
        let params = json!({"layer": "Cities", "field": "name", "where": "'unfinished", "expression": "'unfinished"});
        let error = s.run(command, &params).unwrap_err();
        assert_eq!(
            error,
            ErrorCode::InvalidExpression.message("The expression is missing a closing quote.\n\nunterminated quote"),
            "{command}"
        );
        // Target resolution precedes expression parsing.
        let mut missing = params.clone();
        missing["layer"] = json!("absent expression target");
        let error = s.run(command, &missing).unwrap_err();
        assert_ne!(ErrorCode::from_message(&error), Some(ErrorCode::InvalidExpression), "{command}: {error}");
        assert!(error.contains("absent expression target"), "{error}");
    }
    for (command, params, context) in [
        ("layer.symbolBy", json!({"layer": "Cities", "size": "'unfinished"}), "size"),
        ("labels.by", json!({"layer": "Cities", "text": "'unfinished"}), "text"),
        ("labels.class.update", json!({"layer": "Cities", "where": "'unfinished"}), "the class's clause doesn't read"),
    ] {
        let error = s.run(command, &params).unwrap_err();
        assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::InvalidExpression), "{command}: {error}");
        assert!(error.contains(context), "{error}");
    }
    assert!(s.run("select.byAttributes", &json!({"layer": "Cities", "where": "name = 'Paris'"})).is_ok());
    assert!(s.run("layer.definitionQuery", &json!({"layer": "Cities", "where": "name = 'Paris'"})).is_ok());
    for params in [json!({"layer": "Cities"}), json!({"layer": "Cities", "where": 7})] {
        let error = s.run("select.byAttributes", &params).unwrap_err();
        assert_eq!(error, "where is required");
        assert_eq!(ErrorCode::from_message(&error), None);
    }
    s.run("edit.calculateField", &json!({"layer": "Cities", "field": "name", "expression": "'kept'"})).unwrap();
    // The lexer length bound remains a separate refusal, even with invalid syntax.
    let error =
        s.run("select.byAttributes", &json!({"layer": "Cities", "where": "'".repeat(rustgis_data::query::MAX_LEN + 1)})).unwrap_err();
    assert_eq!(error, "the expression is too long");
}

#[test]
fn unsupported_document_version_is_coded_before_changing_the_project() {
    use rustgis_data::error::ErrorCode;
    let supported = serde_json::to_value(Project::default()).unwrap();
    let mut future = supported.clone();
    let version = u64::from(rustgis_engine::project::READ_FORMAT) + 1;
    future["format"] = json!(version);
    let future = future.to_string();
    let error = Project::from_json(&future).unwrap_err();
    assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::UnsupportedDocumentVersion));
    assert!(error.contains(&format!("format {version}")), "{error}");
    Project::from_json(&supported.to_string()).unwrap();

    for (command, package) in [("project.openText", false), ("project.openText", true), ("project.fromTemplate", false)] {
        let mut session = new_session(Project::default());
        session.project.name = "Keep this project".into();
        let before = serde_json::to_value(&session.project).unwrap();
        let error = session.run(command, &json!({"text": future, "package": package})).unwrap_err();
        assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::UnsupportedDocumentVersion), "{command}: {error}");
        assert_eq!(serde_json::to_value(&session.project).unwrap(), before);
        session.run(command, &json!({"text": supported.to_string(), "package": package})).unwrap();
    }
    for command in ["map.import", "style.import", "task.import"] {
        let mut session = new_session(Project::default());
        let before = serde_json::to_value(&session.project).unwrap();
        let error = session.run(command, &json!({"text": future})).unwrap_err();
        assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::UnsupportedDocumentVersion), "{command}: {error}");
        assert_eq!(serde_json::to_value(&session.project).unwrap(), before);
    }
    let mut peer = new_session(Project::default());
    let before = serde_json::to_value(&peer.project).unwrap();
    let error = peer.open_peer_text(rustgis_engine::Peer::Embedder, &future).unwrap_err();
    assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::UnsupportedDocumentVersion));
    assert_eq!(serde_json::to_value(&peer.project).unwrap(), before);
    peer.open_peer_text(rustgis_engine::Peer::Embedder, &supported.to_string()).unwrap();
    for text in ["not JSON", r#"{"format":"future"}"#, r#"{"format":2,"requires":["future-capability"]}"#] {
        let error = Project::from_json(text).unwrap_err();
        assert_eq!(ErrorCode::from_message(&error), None, "{error}");
    }
}

#[test]
fn crs_parameter_batch_preserves_state_and_accepts_retry() {
    use rustgis_data::error::ErrorCode;
    use rustgis_data::raster::Crs;
    let mut s = new_session(Project::default());
    for (command, extra) in [("project.coordinateSystem", json!({})), ("map.graticule", json!({"type": "measured"}))] {
        for (value, code) in [(json!("EPSG:abc"), ErrorCode::InvalidCrs), (json!(false), ErrorCode::InvalidParameter)] {
            let mut p = extra.clone();
            p["crs"] = value;
            let before = s.project.coordinate_system;
            let grid = s.map().graticule_crs.clone();
            let e = s.run(command, &p).unwrap_err();
            assert_eq!(ErrorCode::from_message(&e), Some(code), "{command}: {e}");
            assert_eq!(s.project.coordinate_system, before);
            assert_eq!(s.map().graticule_crs, grid);
        }
        let mut p = extra;
        p["crs"] = json!("EPSG:3857");
        s.run(command, &p).unwrap();
    }
    assert_eq!(s.project.coordinate_system, Some(Crs::WebMercator));
    let e = s
        .run("layer.addDataText", &json!({"fileName": "coords.csv", "text": "x,y\n1,2", "x": "x", "y": "y", "crs": "EPSG:abc"}))
        .unwrap_err();
    assert_eq!(ErrorCode::from_message(&e), Some(ErrorCode::InvalidCrs), "{e}");
    assert!(s.map().layer_by_name("coords").is_none());
    s.run("layer.addDataText", &json!({"fileName": "coords.csv", "text": "x,y\n1,2", "x": "x", "y": "y", "crs": "EPSG:4326"})).unwrap();
    assert!(s.map().layer_by_name("coords").is_some());
}

/// Commands refuse a name, a text or a list over its limit rather than cutting it without a word
/// (#1888), as `layer.rename` refuses a long name (#1817): the error gives the length and the
/// limit, and nothing changes. A value at its limit is taken whole, and characters are counted, not
/// bytes (each `é` is two).
#[test]
fn names_texts_and_lists_over_their_limit_are_refused_not_cut() {
    let mut s = world();
    let at = |n: usize| "é".repeat(n);
    let refused = |r: Result<Value, String>, what: &str, n: usize, limit: usize| {
        let e = r.unwrap_err();
        assert!(e.contains(&format!("{n} characters")) && e.contains(&format!("at most {limit}")), "{what}: {e}");
    };
    let too_many = |r: Result<Value, String>, what: &str, n: usize, limit: usize| {
        let e = r.unwrap_err();
        assert!(e.contains(&format!("{n} entries")) && e.contains(&format!("at most {limit}")), "{what}: {e}");
    };
    // A graphics layer's name, and a graphic's text, added and restyled.
    let layers = s.map().layers.len();
    refused(s.run("graphics.newLayer", &json!({"name": at(201)})), "graphics layer", 201, 200);
    assert_eq!(s.map().layers.len(), layers, "no layer added");
    let graphics = s.run("graphics.newLayer", &json!({"name": at(200)})).unwrap()["layer"].clone();
    assert_eq!(s.map().layers.len(), layers + 1);
    let pt = json!([[0, 0]]);
    refused(s.run("graphics.add", &json!({"shape": "text", "points": pt, "text": at(2001)})), "graphic text", 2001, 2000);
    s.run("graphics.add", &json!({"shape": "text", "points": pt, "text": at(2000)})).unwrap();
    // Taken whole: the layer's name and the graphic's text are what was given.
    let g = s.map().layer(graphics.as_u64().unwrap() as u32).unwrap();
    assert_eq!((g.name.clone(), rustgis_map::graphics::label(&g.dataset, 0).map(str::to_string)), (at(200), Some(at(2000))));
    // Restyled by layer and row, as `graphics.style` restyles the selected ones (the same code).
    refused(s.run("graphics.edit", &json!({"layer": graphics, "row": 0, "text": at(2001)})), "graphic edited", 2001, 2000);
    // The same name again: the suffix that tells it apart fits within the 200, the name given
    // gives way to it, and that is said. A short name only gains the suffix, and nothing is said.
    let layer_cut = |s: &Session, mark: u64| {
        s.notices_since(mark)
            .iter()
            .filter(|n| n.text.contains("a layer has that name already"))
            .map(|n| n.text.clone())
            .collect::<Vec<_>>()
    };
    let mark = s.notice_mark();
    let again = s.run("graphics.newLayer", &json!({"name": at(200)})).unwrap()["layer"].as_u64().unwrap() as u32;
    let stored = s.map().layer(again).unwrap().name.clone();
    assert_eq!((stored.chars().count(), stored.ends_with(" (2)")), (200, true), "{stored}");
    assert_eq!(
        layer_cut(&s, mark),
        ["Add Graphics Layer: a layer has that name already, so the name given is cut to 196 characters to fit \" (2)\""]
    );
    s.run("graphics.newLayer", &json!({"name": "Doodles"})).unwrap();
    let mark = s.notice_mark();
    let short = s.run("graphics.newLayer", &json!({"name": "Doodles"})).unwrap()["layer"].as_u64().unwrap() as u32;
    assert_eq!(s.map().layer(short).unwrap().name, "Doodles (2)");
    assert!(layer_cut(&s, mark).is_empty());
    // A task's name, description and steps, and a step's title and instructions.
    refused(s.run("task.new", &json!({"name": at(201)})), "task name", 201, 200);
    refused(s.run("task.new", &json!({"name": "T", "description": at(2001)})), "task description", 2001, 2000);
    let step = json!({"title": "Zoom", "command": "map.goToXY", "params": {"lon": 0, "lat": 0, "scale": 1e6}});
    too_many(s.run("task.new", &json!({"name": "Long", "steps": vec![step.clone(); 201]})), "task steps", 201, 200);
    assert!(s.project.tasks.is_empty(), "no task added");
    s.run("task.new", &json!({"name": "Lesson", "description": at(2000), "steps": vec![step.clone(); 200]})).unwrap();
    // A name at the limit, given three times: each told apart by a suffix within the 200.
    let cut = |s: &Session, mark: u64| s.notices_since(mark).iter().filter(|n| n.text.contains("a task has that name already")).count();
    for k in 0..3 {
        let mark = s.notice_mark();
        s.run("task.new", &json!({"name": at(200), "steps": [step.clone()]})).unwrap();
        // The first is taken whole; the others give way to their suffix, and say so.
        assert_eq!(cut(&s, mark), usize::from(k > 0), "task {k}");
    }
    // A short name told apart by its suffix isn't cut, and nothing is said.
    let mark = s.notice_mark();
    s.run("task.new", &json!({"name": "Lesson", "steps": [step.clone()]})).unwrap();
    assert_eq!(cut(&s, mark), 0);
    let long: Vec<&str> = s.project.tasks.iter().map(|t| t.name.as_str()).filter(|n| n.starts_with('é')).collect();
    assert_eq!(long.len(), 3, "{long:?}");
    assert!(long.iter().all(|n| n.chars().count() <= 200), "{:?}", long.iter().map(|n| n.chars().count()).collect::<Vec<_>>());
    assert!(long[1].ends_with(" 2") && long[2].ends_with(" 3"), "{long:?}");
    assert_eq!((s.project.tasks[0].description.chars().count(), s.project.tasks[0].steps.len()), (2000, 200));
    refused(s.run("task.editStep", &json!({"task": "Lesson", "step": 0, "title": at(201)})), "step title", 201, 200);
    refused(s.run("task.editStep", &json!({"task": "Lesson", "step": 0, "instructions": at(4001)})), "step instructions", 4001, 4000);
    assert_eq!(s.project.tasks[0].steps[0].title, "Zoom", "unchanged");
    s.run("task.editStep", &json!({"task": "Lesson", "step": 0, "instructions": at(4000)})).unwrap();
    // A group's name.
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    refused(s.run("group.add", &json!({"name": at(201), "layers": [cities]})), "group", 201, 200);
    // A display filter's name, and more filters than a layer takes.
    let filter = |name: String| json!({"name": name, "where": "pop_max > 5000000"});
    refused(s.run("layer.displayFilters", &json!({"layer": "Cities", "filters": [filter(at(101))]})), "filter name", 101, 100);
    too_many(s.run("layer.displayFilters", &json!({"layer": "Cities", "filters": vec![filter("f".into()); 51]})), "filters", 51, 50);
    s.run("layer.displayFilters", &json!({"layer": "Cities", "filters": [filter(at(100))]})).unwrap();
    // A feature template's description.
    refused(s.run("edit.template", &json!({"layer": "Cities", "name": "T", "description": at(501)})), "template description", 501, 500);
    // Removing one doesn't read its description, so a long one there isn't refused.
    s.run("edit.template", &json!({"layer": "Cities", "name": "T", "description": at(500)})).unwrap();
    s.run("edit.template", &json!({"layer": "Cities", "name": "T", "remove": true, "description": at(501)})).unwrap();
    // A saved template's name, and the project opened from one.
    let dir = std::env::temp_dir().join(format!("rustgis-over-limit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.rgistemplate").display().to_string();
    refused(s.run("project.saveTemplate", &json!({"path": path, "name": at(201)})), "template name", 201, 200);
    s.run("project.saveTemplate", &json!({"path": path})).unwrap();
    let mut t = new_session(Project::default());
    refused(t.run("project.fromTemplate", &json!({"path": path, "name": at(201)})), "project name", 201, 200);
    t.run("project.fromTemplate", &json!({"path": path, "name": at(200)})).unwrap();
    assert_eq!(t.project.name.chars().count(), 200);
    // An imagery tool's output name.
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).unwrap().name.clone();
    let rasters = s.map().layers.iter().filter(|l| l.is_raster()).count();
    refused(s.run("raster.classify", &json!({"layer": dem, "classes": 3, "name": at(201)})), "output name", 201, 200);
    assert_eq!(s.map().layers.iter().filter(|l| l.is_raster()).count(), rasters, "no raster added");
    // A subtype's name, and more subtypes than a field takes.
    let mut h = numbered_points(&[0, 7]);
    let sub = |name: String| json!({"layer": "Herds", "field": "n", "subtypes": [{"code": 0, "name": name}]});
    refused(h.run("data.subtypes", &sub(at(201))), "subtype name", 201, 200);
    let many: Vec<Value> = (0..1001).map(|i| json!({"code": i, "name": "s"})).collect();
    too_many(h.run("data.subtypes", &json!({"layer": "Herds", "field": "n", "subtypes": many})), "subtypes", 1001, 1000);
    h.run("data.subtypes", &sub(at(200))).unwrap();
    // A task from a geoprocessing history of 250 runs, not steps given: it keeps the first 200, in
    // their order, and says so, the one cut this keeps; from 200 runs nothing is said.
    let run = |i: usize| rustgis_engine::GpRecord {
        tool: "Buffer".into(),
        id: "buffer".into(),
        params: json!({"input": "Cities", "distance": i}),
        command: None,
        at: 0,
        ok: true,
        messages: vec![format!("run {i}")],
        millis: 0,
        outputs: Vec::new(),
    };
    let history = |s: &Session, mark: u64| {
        s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("the history")).collect::<Vec<_>>()
    };
    let mut g = world();
    // 265 runs, ten of them failed and five with a tool that isn't available: a task replays
    // the 250 it can, and says both what it leaves out and where it cuts.
    let mystery = |i: usize| i % 53 == 7;
    g.project.gp_history = (0..265)
        .map(|i| {
            let r = rustgis_engine::GpRecord { ok: i % 26 != 25, ..run(i) };
            if mystery(i) { rustgis_engine::GpRecord { tool: "Mystery".into(), id: "mystery".into(), ..r } } else { r }
        })
        .collect();
    assert_eq!((g.project.gp_history.iter().filter(|r| r.ok).count(), (0..265).filter(|&i| mystery(i)).count()), (255, 5));
    let mark = g.notice_mark();
    g.run("task.new", &json!({"name": "Replay", "fromHistory": true})).unwrap();
    let replay = g.project.tasks.iter().find(|t| t.name == "Replay").unwrap();
    assert_eq!(replay.steps.len(), 200);
    // The first 200 it can replay, in their order: run 7 is left out, so the 8th step is run 8.
    assert_eq!(replay.steps[7].instructions, "run 8");
    assert_eq!(
        history(&g, mark),
        [
            "Replay: 5 successful runs in the history use a tool that isn't available, so they're left out",
            "Replay: the task takes the first 200 of the 250 successful runs it can replay from the history",
        ]
    );
    // One run it can't replay, within the limit: said in the singular, and nothing is cut.
    g.project.gp_history =
        (0..3).map(|i| if i == 1 { rustgis_engine::GpRecord { tool: "Mystery".into(), ..run(i) } } else { run(i) }).collect();
    let mark = g.notice_mark();
    g.run("task.new", &json!({"name": "Few", "fromHistory": true})).unwrap();
    assert_eq!(g.project.tasks.iter().find(|t| t.name == "Few").map(|t| t.steps.len()), Some(2));
    assert_eq!(history(&g, mark), ["Few: 1 successful run in the history uses a tool that isn't available, so it's left out"]);
    g.project.gp_history = (0..200).map(run).collect();
    let mark = g.notice_mark();
    g.run("task.new", &json!({"name": "Short", "fromHistory": true})).unwrap();
    assert_eq!(g.project.tasks.iter().find(|t| t.name == "Short").map(|t| t.steps.len()), Some(200));
    assert!(history(&g, mark).is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

/// Commands that take the first N of a list refuse a list given over its limit, and say what
/// they leave of one they work out or read (#1896): `raster.measure`'s points; the lines
/// `profile.alongSelected` profiles; the steps `map.route`'s answer lists; the fields
/// `report.autofill` fills in; what `bookmark.import` leaves of a file. Nothing is said within
/// the limits.
#[test]
fn lists_past_their_limit_are_refused_or_said() {
    let said = |s: &Session, mark: u64, what: &str| {
        s.notices_since(mark).iter().filter(|n| n.text.contains(what)).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    let mut s = world();
    // A measurement's points: refused past 10,000, taken at 10,000.
    let ring = |n: usize| -> Vec<Value> {
        (0..n)
            .map(|i| {
                let a = i as f64 / n as f64 * std::f64::consts::TAU;
                json!([10.0 + a.cos() * 0.01, 45.0 + a.sin() * 0.01])
            })
            .collect()
    };
    let e = s.run("raster.measure", &json!({"kind": "area", "points": ring(10_001)})).unwrap_err();
    assert!(e.contains("10001 entries") && e.contains("at most 10000"), "{e}");
    s.run("raster.measure", &json!({"kind": "area", "points": ring(10_000)})).unwrap();
    // Profiles along 51 lines: the first 50, and said; along 50, nothing said.
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).unwrap().name.clone();
    s.run("layer.template", &json!({"template": "lines", "name": "Trails"})).unwrap();
    for i in 0..51 {
        let y = 45.002 + i as f64 * 0.0005;
        s.run(
            "edit.addFeature",
            &json!({"layer": "Trails", "geometry": {"type": "LineString", "coordinates": [[10.002, y], [10.038, y]]}}),
        )
        .unwrap();
    }
    // Adding a feature selects it alone: every line is selected here.
    s.run("select.all", &json!({"layer": "Trails"})).unwrap();
    let mark = s.notice_mark();
    let out = s.run("profile.alongSelected", &json!({"layer": dem, "lines": "Trails"})).unwrap();
    assert_eq!(out.as_array().map(Vec::len), Some(50));
    assert_eq!(said(&s, mark, "Profile Along Selected Lines"), ["Profile Along Selected Lines: the first 50 of the 51 lines are profiled"]);
    assert!(s.notices_since(mark).iter().any(|n| {
        n.loss() == Some(rustgis_data::loss::LossCode::DroppedOverLimit)
            && n.text == "Profile Along Selected Lines: the first 50 of the 51 lines are profiled"
    }));
    s.run("layer.template", &json!({"template": "lines", "name": "Fifty"})).unwrap();
    for i in 0..50 {
        let y = 45.002 + i as f64 * 0.0005;
        s.run("edit.addFeature", &json!({"layer": "Fifty", "geometry": {"type": "LineString", "coordinates": [[10.002, y], [10.038, y]]}}))
            .unwrap();
    }
    s.run("select.all", &json!({"layer": "Fifty"})).unwrap();
    let mark = s.notice_mark();
    assert_eq!(s.run("profile.alongSelected", &json!({"layer": dem, "lines": "Fifty"})).unwrap().as_array().map(Vec::len), Some(50));
    assert!(said(&s, mark, "Profile Along").is_empty());
    assert!(s.notices_since(mark).iter().all(|n| n.loss() != Some(rustgis_data::loss::LossCode::DroppedOverLimit)));
    // A route of 201 steps: the answer lists 200 and says so; the steps layer has 201.
    let step = r#"{"geometry":"g~idcBwjpoXl@InGo@","name":"Main St","distance":10.0,"duration":2.0,"maneuver":{"instruction":"Go on.","type":"continue","location":[13.378236,52.51634]}}"#;
    let route = |n: usize| {
        format!(
            r#"{{"code":"Ok","routes":[{{"duration":402.0,"distance":2010.0,"legs":[{{"summary":"Main St","steps":[{}]}}]}}]}}"#,
            vec![step; n].join(",")
        )
    };
    let mut t = new_session(Project::default());
    let mark = t.notice_mark();
    let r = t.run("map.route", &json!({"answer": route(201), "zoom": false})).unwrap();
    assert_eq!(r["steps"].as_array().map(Vec::len), Some(200));
    assert_eq!(t.map().layer_by_name("Route steps").map(|l| l.dataset.features.len()), Some(201));
    assert_eq!(
        said(&t, mark, "Directions"),
        ["Directions: the answer lists the first 200 of the route's 201 steps; the Route steps layer has them all"]
    );
    let mark = t.notice_mark();
    t.run("map.route", &json!({"answer": route(201), "zoom": false, "addLayer": false})).unwrap();
    assert_eq!(said(&t, mark, "Directions"), ["Directions: the answer lists the first 200 of the route's 201 steps"]);
    let mark = t.notice_mark();
    t.run("map.route", &json!({"answer": route(200), "zoom": false, "addLayer": false})).unwrap();
    assert!(said(&t, mark, "Directions").is_empty());
    // A report on a layer of 65 fields: the first 64 filled in, and said.
    let header: Vec<String> = (0..65).map(|i| format!("f{i}")).collect();
    let csv = format!("lon,lat,{}\n10,45,{}\n", header.join(","), vec!["1"; 65].join(","));
    use base64::Engine as _;
    s.run("layer.addDataBytes", &json!({"fileName": "wide.csv", "data": base64::engine::general_purpose::STANDARD.encode(csv)})).unwrap();
    s.run("report.new", &json!({"layer": "wide", "name": "Wide", "fields": ["f0"]})).unwrap();
    let mark = s.notice_mark();
    let r = s.run("report.autofill", &json!({"report": "Wide"})).unwrap();
    assert_eq!(r["fields"].as_array().map(Vec::len), Some(64));
    let n = s.map().layer_by_name("wide").unwrap().dataset.fields.len();
    assert_eq!(said(&s, mark, "fields are filled in"), [format!("Wide: the first 64 of the layer's {n} fields are filled in")]);
    // A layer of exactly 64 fields: all filled in, by autofill or by default, and nothing said.
    let k = 64 - (n - 65);
    let header: Vec<String> = (0..k).map(|i| format!("g{i}")).collect();
    let csv = format!("lon,lat,{}\n10,45,{}\n", header.join(","), vec!["1"; k].join(","));
    s.run("layer.addDataBytes", &json!({"fileName": "narrow.csv", "data": base64::engine::general_purpose::STANDARD.encode(csv)})).unwrap();
    assert_eq!(s.map().layer_by_name("narrow").unwrap().dataset.fields.len(), 64);
    s.run("report.new", &json!({"layer": "narrow", "name": "Narrow", "fields": ["g0"]})).unwrap();
    let mark = s.notice_mark();
    assert_eq!(s.run("report.autofill", &json!({"report": "Narrow"})).unwrap()["fields"].as_array().map(Vec::len), Some(64));
    s.run("report.new", &json!({"layer": "narrow", "name": "Narrow default"})).unwrap();
    assert_eq!(s.project.reports.last().map(|r| r.fields.len()), Some(64));
    assert!(said(&s, mark, "64").is_empty(), "{:?}", said(&s, mark, "64"));
    // The rest of a report's lists: given ones refused past their limits, a layer's said.
    let reports = s.project.reports.len();
    let wide: Vec<String> = (0..65).map(|i| format!("f{i}")).collect();
    let e = s.run("report.new", &json!({"layer": "wide", "fields": wide})).unwrap_err();
    assert!(e.contains("fields has 65 entries") && e.contains("at most 64"), "{e}");
    let e = s.run("report.new", &json!({"layer": "wide", "groups": ["f0", "f1", "f2", "f3", "f4"]})).unwrap_err();
    assert!(e.contains("groups has 5 entries") && e.contains("at most 4"), "{e}");
    assert_eq!(s.project.reports.len(), reports, "nothing added");
    let e = s.run("report.field", &json!({"report": "Wide", "field": "f64"})).unwrap_err();
    assert!(e.contains("at most 64 fields"), "{e}");
    assert_eq!(s.project.reports.iter().find(|r| r.name == "Wide").map(|r| r.fields.len()), Some(64));
    let mark = s.notice_mark();
    let r = s.run("report.new", &json!({"layer": "wide", "name": "Default"})).unwrap();
    assert_eq!(s.project.reports.last().map(|r| r.fields.len()), Some(64), "{r}");
    assert_eq!(said(&s, mark, "the first 64"), [format!("Default: the report lists the first 64 of the layer's {n} fields")]);
    s.run("data.relate", &json!({"name": "Country of city", "origin": "Countries", "originKey": "name", "destination": "Cities", "destinationKey": "adm0name"}))
        .unwrap();
    s.run("report.new", &json!({"layer": "Countries", "name": "Nations", "fields": ["name"]})).unwrap();
    let e = s.run("report.subreport", &json!({"relationship": "Country of city", "fields": vec!["name"; 65]})).unwrap_err();
    assert!(e.contains("fields has 65 entries") && e.contains("at most 64"), "{e}");
    // A report moved to the wide layer, none of its columns there: the default columns, said.
    let mark = s.notice_mark();
    s.run("report.update", &json!({"report": "Nations", "layer": "wide"})).unwrap();
    assert_eq!(s.project.reports.iter().find(|r| r.name == "Nations").map(|r| r.fields.len()), Some(64));
    assert_eq!(
        said(&s, mark, "the first 64"),
        [format!("Nations: the report's columns are the first 64 of the layer's {n} fields while changing the report layer")]
    );
    // A bookmarks file: what isn't taken is said, one notice a kind with its count.
    let place = |name: String| json!({"name": name, "lon": 10.0, "lat": 45.0, "metresPerPixel": 10.0});
    let mut long_description = place("Described".into());
    long_description["description"] = json!("é".repeat(2001));
    let file = json!({"bookmarks": [
        place("Plain".into()),
        json!({"lon": 10.0, "lat": 45.0, "metresPerPixel": 10.0}),
        json!({"name": "Nowhere", "lon": 10.0, "lat": 95.0, "metresPerPixel": 10.0}),
        json!({"name": "Unplaced"}),
        place("é".repeat(121)),
        // A long name left out for its place: not counted as cut.
        json!({"name": "ê".repeat(121), "lon": 200.0, "lat": 45.0, "metresPerPixel": 10.0}),
        long_description,
    ]});
    let mark = s.notice_mark();
    let r = s.run("bookmark.import", &json!({"text": file.to_string()})).unwrap();
    assert_eq!(r["added"].as_array().map(Vec::len), Some(3), "{r}");
    let mut notes = said(&s, mark, "Import Bookmarks");
    notes.sort();
    assert_eq!(
        notes,
        [
            "Import Bookmarks: 1 bookmark(s) with a description cut to 2000 characters",
            "Import Bookmarks: 1 bookmark(s) with a name cut to 120 characters",
            "Import Bookmarks: 1 bookmark(s) without a name left out",
            "Import Bookmarks: 3 bookmark(s) without a place this map can show left out",
        ]
    );
    // A clean file says nothing.
    let mark = s.notice_mark();
    s.run("bookmark.import", &json!({"text": json!({"bookmarks": [place("Again".into())]}).to_string()})).unwrap();
    assert!(said(&s, mark, "Import Bookmarks").is_empty());
    // A file of nothing this map can show: refused, with what was left out and why.
    let e = s
        .run(
            "bookmark.import",
            &json!({"text": json!({"bookmarks": [{"name": "Unplaced"}, {"lon": 10.0, "lat": 45.0, "metresPerPixel": 10.0}]}).to_string()}),
        )
        .unwrap_err();
    assert_eq!(
        e,
        "the file has no bookmarks this map can show: 1 bookmark(s) without a name left out, 1 bookmark(s) without a place this map can show left out"
    );
    // The map's 10,000 bookmarks, on a new map: 10,001 keeps the first 10,000 in order and says
    // the one left; 10,000 are all taken, and nothing is said.
    let many = |n: usize| json!({"bookmarks": (0..n).map(|i| place(format!("B{i}"))).collect::<Vec<_>>()}).to_string();
    for (n, kept, note) in
        [(10_001, 10_000, vec!["Import Bookmarks: 1 bookmark(s) past the map's 10000 left out"]), (10_000, 10_000, vec![])]
    {
        s.run("map.new", &json!({"name": format!("Bookmarks {n}")})).unwrap();
        let mark = s.notice_mark();
        let r = s.run("bookmark.import", &json!({"text": many(n)})).unwrap();
        assert_eq!(r["added"].as_array().map(Vec::len), Some(kept));
        let names: Vec<&str> = s.map().bookmarks.iter().map(|b| b.name.as_str()).collect();
        // Each kept at its place in the file: the i-th is B{i}.
        assert_eq!(names.len(), kept);
        assert_eq!(names.iter().enumerate().find(|(i, n)| **n != format!("B{i}")), None);
        assert_eq!(said(&s, mark, "Import Bookmarks"), note);
    }
    // The limit counts bookmarks kept, not the file's entries: one without a name first, then
    // 10,000 good ones, are all taken, and only the one without a name is said.
    s.run("map.new", &json!({"name": "Bookmarks skipped first"})).unwrap();
    let mut file: Vec<Value> = vec![json!({"lon": 10.0, "lat": 45.0, "metresPerPixel": 10.0})];
    file.extend((0..10_000).map(|i| place(format!("B{i}"))));
    let mark = s.notice_mark();
    let r = s.run("bookmark.import", &json!({"text": json!({"bookmarks": file}).to_string()})).unwrap();
    assert_eq!((r["added"].as_array().map(Vec::len), s.map().bookmarks.len()), (Some(10_000), 10_000));
    assert_eq!(s.map().bookmarks.iter().enumerate().find(|(i, b)| b.name != format!("B{i}")).map(|(i, _)| i), None);
    assert_eq!(said(&s, mark, "Import Bookmarks"), ["Import Bookmarks: 1 bookmark(s) without a name left out"]);
    // The full map: a bookmark replacing one by its name is taken, a new one is left out and said.
    s.run("map.activate", &json!({"name": "Bookmarks 10000"})).unwrap();
    let mark = s.notice_mark();
    let mut again = place("b5".into());
    again["description"] = json!("Moved");
    let r = s.run("bookmark.import", &json!({"text": json!({"bookmarks": [again, place("Extra".into())]}).to_string()})).unwrap();
    assert_eq!(r["added"], json!(["b5"]));
    assert_eq!(s.map().bookmarks.iter().find(|b| b.name == "B5").map(|b| b.description.as_str()), Some("Moved"));
    assert_eq!(s.map().bookmarks.len(), 10_000);
    assert_eq!(said(&s, mark, "Import Bookmarks"), ["Import Bookmarks: 1 bookmark(s) past the map's 10000 left out"]);
}

/// What a downloaded answer leaves out is said with its code, and a whole one says nothing (#2008).
#[test]
fn web_answers_say_what_they_leave_out() {
    use rustgis_data::loss::LossCode;
    let losses = |command: &str, p: Value| {
        let mut s = world();
        let from = s.notices.len();
        s.run(command, &p).unwrap();
        s.notices[from..].iter().filter_map(|n| n.loss()).collect::<Vec<_>>()
    };
    let shape = json!({"type": "Feature", "geometry": {"type": "Point", "coordinates": [0, 0]}, "properties": {}});
    let bare = json!({"type": "Feature", "geometry": null, "properties": {}});
    let sites = |features: Value| json!({"comid": 1, "source": "wqp", "answer": json!({"type": "FeatureCollection", "features": features}).to_string()});
    assert_eq!(losses("nldi.navigate", sites(json!([shape, bare]))), [LossCode::DroppedFeature]);
    assert_eq!(losses("nldi.navigate", sites(json!([shape]))), []);
    let line = json!({"type": "Feature", "geometry": {"type": "LineString", "coordinates": [[0, 0], [1, 1]]}, "properties": {"comid": 1}});
    let flow =
        |features: Value| json!({"lon": 0, "lat": 0, "answer": json!({"type": "FeatureCollection", "features": features}).to_string()});
    assert_eq!(losses("nldi.flowline", flow(json!([line, bare]))), [LossCode::DroppedFeature]);
    assert_eq!(losses("nldi.flowline", flow(json!([line]))), []);
    // A route whose second step's line doesn't read.
    let step = |geometry: Value| json!({"geometry": geometry, "distance": 10, "duration": 2, "maneuver": {"type": "continue", "location": [13.378236, 52.51634]}});
    let read = "g~idcBwjpoXl@InGo@";
    let route = |second: Value| {
        let answer =
            json!({"code": "Ok", "routes": [{"distance": 20, "duration": 4, "legs": [{"steps": [step(json!(read)), step(second)]}]}]});
        json!({"answer": answer.to_string(), "zoom": false})
    };
    assert_eq!(losses("map.route", route(json!(7))), [LossCode::DroppedGeometry]);
    assert_eq!(losses("map.route", route(json!(read))), []);
    // A failed command takes its notices back, so its error says what was lost.
    let basin = |features: Value| {
        let answer = json!({"type": "FeatureCollection", "features": features}).to_string();
        world().run("nldi.basin", &json!({"comid": 1, "answer": answer})).unwrap_err()
    };
    assert_eq!(basin(json!([])), "the NLDI has no basin for COMID 1");
    let lost = basin(json!([bare]));
    assert!(lost.starts_with("the NLDI has no basin for COMID 1: ") && lost.contains("1 feature"), "{lost}");

    let ring = |x: f64, closed: bool| {
        let points = [[x, 0.0], [x + 1.0, 0.0], [x + 1.0, 1.0], [x, 0.0]];
        let points: Vec<_> = points.iter().take(if closed { 4 } else { 3 }).map(|[x, y]| json!({"lon": x, "lat": y})).collect();
        json!({"type": "way", "role": "outer", "geometry": points})
    };
    let area = |members: Value| {
        let relation = json!({"type": "relation", "id": 1, "tags": {"type": "multipolygon", "landuse": "forest"}, "members": members});
        json!({"bbox": [0, 0, 0.1, 0.1], "preset": "landuse", "answer": json!({"elements": [relation]}).to_string()})
    };
    assert_eq!(losses("osm.download", area(json!([ring(0.0, true), ring(5.0, false)]))), [LossCode::DroppedRing]);
    assert_eq!(losses("osm.download", area(json!([ring(0.0, true)]))), []);
    // Nor does one that adds no layer keep its notices: its error says what was left out.
    let empty = |elements: Value| {
        let p = json!({"bbox": [0, 0, 0.1, 0.1], "preset": "landuse", "answer": json!({"elements": elements}).to_string()});
        world().run("osm.download", &p).unwrap_err()
    };
    assert!(empty(json!([])).ends_with("nothing found in the area"));
    let open =
        empty(json!([{"type": "relation", "id": 1, "tags": {"type": "multipolygon", "landuse": "forest"}, "members": [ring(5.0, false)]}]));
    assert!(open.contains("nothing found in the area: 1 way(s) or relation(s) without a whole geometry"), "{open}");
}

/// Clause diagnostics cross real command dispatch without changing validation order or state.
#[test]
fn expression_clause_codes_reach_command_results() {
    use rustgis_data::error::ErrorCode;
    let mut s = world();
    let valid = "name = 'Paris'";
    s.run("layer.displayFilters", &json!({"layer": "Cities", "filters": [{"name": "Kept", "where": valid}]})).unwrap();
    s.run("report.new", &json!({"layer": "Cities", "name": "Kept", "where": valid})).unwrap();
    assert_eq!(s.project.reports[0].where_clause, valid);
    assert_eq!(s.map().layers.iter().find(|l| l.name == "Cities").unwrap().display_filters[0].where_, valid);
    for (command, params) in [
        ("layer.displayFilters", json!({"layer": "Cities", "filters": [{"where": valid}, {"where": "name = 'broken"}]})),
        ("report.new", json!({"layer": "Cities", "name": "Rejected", "where": "name = 'broken"})),
        ("report.update", json!({"report": "Kept", "name": "Rejected", "title": "Rejected", "where": "name = 'broken"})),
    ] {
        let before = s.project.saved_text(None).unwrap().0;
        let active = s.active_report;
        let error = s.run(command, &params).unwrap_err();
        assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::InvalidExpression), "{command}: {error}");
        assert!(error.contains("unterminated"), "{error}");
        assert_eq!(s.project.saved_text(None).unwrap().0, before, "{command} changed rejected state");
        assert_eq!(s.active_report, active);
    }
    s.run("report.update", &json!({"report": "Kept", "where": "name = 'London'"})).unwrap();
    assert_eq!(s.project.reports[0].where_clause, "name = 'London'");
    s.run("report.update", &json!({"report": "Kept", "title": "Accepted"})).unwrap();
    assert_eq!(s.project.reports[0].where_clause, "name = 'London'");
    s.run("report.update", &json!({"report": "Kept", "where": "  "})).unwrap();
    assert_eq!(s.project.reports[0].where_clause, "");
    s.run("report.new", &json!({"layer": "Cities", "name": "Blank", "where": "  "})).unwrap();
    assert_eq!(s.project.reports[1].where_clause, "");
    for params in [json!({"layer": "Cities"}), json!({"layer": "Cities", "filters": [{"where": "  "}]})] {
        let before = s.project.saved_text(None).unwrap().0;
        let error = s.run("layer.displayFilters", &params).unwrap_err();
        assert_ne!(ErrorCode::from_message(&error), Some(ErrorCode::InvalidExpression), "{error}");
        assert!(
            error.contains(if params.get("filters").is_none() { "filters is required" } else { "each filter has a where clause" }),
            "{error}"
        );
        assert_eq!(s.project.saved_text(None).unwrap().0, before);
    }
    s.run("layer.displayFilters", &json!({"layer": "Cities", "filters": []})).unwrap();
    let cities = s.map().layers.iter().find(|l| l.name == "Cities").unwrap();
    assert!(cities.display_filters.is_empty());
    for (command, params) in [
        ("layer.displayFilters", json!({"layer": "missing", "filters": [{"where": "name = 'broken"}]})),
        ("report.new", json!({"layer": "missing", "where": "name = 'broken"})),
        ("report.update", json!({"report": "missing", "where": "name = 'broken"})),
        ("report.update", json!({"report": "Kept", "layer": "missing", "where": "name = 'broken"})),
    ] {
        let before = s.project.saved_text(None).unwrap().0;
        let error = s.run(command, &params).unwrap_err();
        assert_ne!(ErrorCode::from_message(&error), Some(ErrorCode::InvalidExpression), "{command}: {error}");
        assert!(error.contains("missing"), "{command}: {error}");
        assert_eq!(s.project.saved_text(None).unwrap().0, before);
    }
    // A stale report can still clear its clause without resolving its absent layer.
    s.map_mut().layers.retain(|l| l.name != "Cities");
    let before = s.project.saved_text(None).unwrap().0;
    let error = s.run("report.update", &json!({"report": "Kept", "where": "name = 'broken"})).unwrap_err();
    assert_ne!(ErrorCode::from_message(&error), Some(ErrorCode::InvalidExpression), "{error}");
    assert!(error.contains("the report's layer") && error.contains("isn't in the project"), "{error}");
    assert_eq!(s.project.saved_text(None).unwrap().0, before);
    s.run("report.update", &json!({"report": "Kept", "where": " "})).unwrap();
    assert_eq!(s.project.reports[0].where_clause, "");
}

/// Analysis and rule creation retain syntax causes through their public command adapters.
#[test]
fn expression_codes_reach_analysis_and_design() {
    use rustgis_data::error::ErrorCode;
    let mut s = world();
    for (command, params) in [
        ("layer.aggregation", json!({"layer": "Cities", "shape": "heatmap", "weight": "name = 'broken"})),
        ("gp.run", json!({"tool": "selectByAttributes", "params": {"input": "Cities", "where": "name = 'broken"}})),
        ("gp.run", json!({"tool": "exportFeatures", "params": {"input": "Cities", "where": "name = 'broken"}})),
        ("data.attributeRule", json!({"layer": "Cities", "name": "Rejected", "kind": "constraint", "expression": "name = 'broken"})),
    ] {
        let before = s.project.saved_text(None).unwrap().0;
        let layers = s.map().layers.len();
        let undo = s.undo_depth();
        let error = s.run(command, &params).unwrap_err();
        assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::InvalidExpression), "{command}: {error}");
        assert!(error.contains("unterminated quote"), "{error}");
        assert_eq!(s.map().layers.len(), layers);
        assert_eq!(s.undo_depth(), undo);
        // Failed tools retain their normal geoprocessing history record.
        if command != "gp.run" {
            assert_eq!(s.project.saved_text(None).unwrap().0, before);
        }
    }
    s.run("data.attributeRule", &json!({"layer": "Cities", "name": "Accepted", "kind": "constraint", "expression": "name IS NOT NULL"}))
        .unwrap();
}
