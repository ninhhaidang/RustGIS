//! Select By Attributes and Definition Queries on standalone tables (#4075): the output of
//! Summary Statistics can be selected in and filtered with a definition query, and the tools and
//! exports that read it honour them.
use rustgis_engine::data::Value as V;
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// The issue's points: four stations in three groups, `v` averaging 3, 8 and 20 by `name`.
fn stations() -> Result<Session, String> {
    let mut s = Session::new(Project::default());
    let text = "name,lon,lat,v,days\nA,-43.94,-19.92,2,300\nA,-42.54,-19.47,4,250\nB,-46.87,-17.22,8,197\nC,-43.62,-19.71,20,40\n";
    s.run("layer.addDataText", &json!({"fileName": "pts.csv", "text": text}))?;
    s.run(
        "gp.run",
        &json!({"tool": "summaryStatistics", "params": {
            "input": "pts", "statistics": [{"field": "v", "statistic": "MEAN"}], "case": ["name"]}}),
    )?;
    Ok(s)
}

/// The names of the rows of table `name` that are selected, in row order.
fn selected_names(s: &Session, name: &str) -> Result<Vec<String>, String> {
    let t = s.project.tables.iter().find(|t| t.name == name).ok_or("no such table")?;
    let col = t.field_index("name").ok_or("no name field")?;
    Ok(t.selection
        .iter()
        .map(|&r| match t.value(r, col) {
            rustgis_data::ValueRef::Text(text) => text.to_string(),
            other => format!("{other:?}"),
        })
        .collect())
}

/// The sum `Summary Statistics` made of `MEAN_v`, in the newest table.
fn latest_sum(s: &Session) -> Result<V, String> {
    let t = s.project.tables.last().ok_or("no table")?;
    let col = t.field_index("SUM_MEAN_v").ok_or("no SUM_MEAN_v field")?;
    Ok(t.value(0, col).to_value())
}

#[test]
fn the_issue_flow_selects_rows_of_the_statistics_table_and_tools_read_only_them() -> Result<(), String> {
    let mut s = stations()?;
    // As the issue wrote it: the table's name as "layer".
    let r = s.run("select.byAttributes", &json!({"layer": "pts_Statistics", "where": "MEAN_v > 5"}))?;
    assert_eq!((r["selected"].clone(), r["matched"].clone()), (json!(2), json!(2)), "{r}");
    assert_eq!(selected_names(&s, "pts_Statistics")?, ["B", "C"]);
    // The layer's own features aren't selected by it.
    assert_eq!(s.map().selection_count(), 0);

    // Summary Statistics reads the selected rows only: 8 + 20, not 3 + 8 + 20.
    s.run(
        "gp.run",
        &json!({"tool": "summaryStatistics", "params": {
        "input": "pts_Statistics", "statistics": [{"field": "MEAN_v", "statistic": "SUM"}]}}),
    )?;
    assert_eq!(latest_sum(&s)?, V::Float(28.0));

    // Without a selection, all rows.
    s.run("select.clear", &Value::Null)?;
    assert!(s.project.tables.iter().all(|t| t.selection.is_empty()));
    s.run(
        "gp.run",
        &json!({"tool": "summaryStatistics", "params": {
        "input": "pts_Statistics", "statistics": [{"field": "MEAN_v", "statistic": "SUM"}], "output": "all_rows"}}),
    )?;
    assert_eq!(latest_sum(&s)?, V::Float(31.0));
    Ok(())
}

#[test]
fn a_table_is_given_by_name_or_id_and_the_modes_apply() -> Result<(), String> {
    let mut s = stations()?;
    let id = s.project.tables.iter().find(|t| t.name == "pts_Statistics").map(|t| t.id).ok_or("no table")?;
    s.run("select.byAttributes", &json!({"table": id, "where": "MEAN_v > 5"}))?;
    assert_eq!(selected_names(&s, "pts_Statistics")?, ["B", "C"]);
    s.run("select.byAttributes", &json!({"table": "pts_statistics", "where": "name = 'A'", "mode": "add"}))?;
    assert_eq!(selected_names(&s, "pts_Statistics")?, ["A", "B", "C"]);
    s.run("select.byAttributes", &json!({"table": "pts_Statistics", "where": "MEAN_v > 10", "mode": "remove"}))?;
    assert_eq!(selected_names(&s, "pts_Statistics")?, ["A", "B"]);
    s.run("select.byAttributes", &json!({"table": "pts_Statistics", "where": "MEAN_v < 5", "mode": "subset"}))?;
    assert_eq!(selected_names(&s, "pts_Statistics")?, ["A"]);
    s.run("select.byAttributes", &json!({"table": "pts_Statistics", "where": "MEAN_v > 100"}))?;
    assert!(selected_names(&s, "pts_Statistics")?.is_empty(), "a new selection replaces the old one");
    // A bad clause changes nothing and says why.
    s.run("select.byAttributes", &json!({"table": "pts_Statistics", "where": "name = 'B'"}))?;
    assert!(s.run("select.byAttributes", &json!({"table": "pts_Statistics", "where": "nope > 1"})).is_err());
    assert_eq!(selected_names(&s, "pts_Statistics")?, ["B"]);
    Ok(())
}

#[test]
fn undo_and_redo_bring_back_a_table_selection() -> Result<(), String> {
    let mut s = stations()?;
    s.run("select.byAttributes", &json!({"layer": "pts_Statistics", "where": "MEAN_v > 5"}))?;
    s.run("select.byAttributes", &json!({"layer": "pts_Statistics", "where": "MEAN_v > 10", "mode": "subset"}))?;
    assert_eq!(selected_names(&s, "pts_Statistics")?, ["C"]);
    s.run("edit.undo", &Value::Null)?;
    assert_eq!(selected_names(&s, "pts_Statistics")?, ["B", "C"]);
    s.run("edit.undo", &Value::Null)?;
    assert!(selected_names(&s, "pts_Statistics")?.is_empty());
    s.run("edit.redo", &Value::Null)?;
    s.run("edit.redo", &Value::Null)?;
    assert_eq!(selected_names(&s, "pts_Statistics")?, ["C"]);
    Ok(())
}

#[test]
fn an_unknown_name_is_refused_and_layer_wins_over_table() -> Result<(), String> {
    let mut s = stations()?;
    let e = s.run("select.byAttributes", &json!({"layer": "nope", "where": "v > 1"})).err().ok_or("accepted")?;
    assert!(e.contains("no layer or table named 'nope'"), "{e}");
    let e = s.run("select.byAttributes", &json!({"table": "nope", "where": "v > 1"})).err().ok_or("accepted")?;
    assert!(e.contains("nope"), "{e}");
    // A layer of the name wins over a table of it, and still selects its features.
    let r = s.run("select.byAttributes", &json!({"layer": "pts", "where": "v > 5"}))?;
    assert_eq!(r["selected"], 2);
    assert!(s.project.tables.iter().all(|t| t.selection.is_empty()));
    // A standalone table now accepts a definition query by name; an unknown name is still refused.
    s.run("layer.definitionQuery", &json!({"layer": "pts_Statistics", "where": "MEAN_v > 5"}))?;
    let t = s.project.tables.iter().find(|t| t.name == "pts_Statistics").ok_or("no table")?;
    assert_eq!(t.definition_query.as_deref(), Some("MEAN_v > 5"));
    // A layer of the same name still wins over a table of that name for layer.definitionQuery.
    s.run("layer.addDataText", &json!({"fileName": "same.csv", "text": "a\n1\n2\n"}))?;
    s.run("layer.addDataText", &json!({"fileName": "same_pts.csv", "text": "a,lon,lat\n1,0,0\n2,1,1\n"}))?;
    s.run("layer.rename", &json!({"layer": "same_pts", "name": "same"}))?;
    s.run("layer.definitionQuery", &json!({"layer": "same", "where": "a > 1"}))?;
    assert_eq!(s.map().layer_by_name("same").ok_or("no layer")?.definition_query.as_deref(), Some("a > 1"));
    assert_eq!(s.project.tables.iter().find(|t| t.name == "same").ok_or("no table")?.definition_query, None);
    let e = s.run("layer.definitionQuery", &json!({"layer": "nope", "where": "v > 5"})).err().ok_or("accepted")?;
    assert!(e.contains("no layer named 'nope'"), "{e}");
    let e = s.run("layer.definitionQuery", &json!({"table": "nope", "where": "v > 5"})).err().ok_or("accepted")?;
    assert!(e.contains("nope"), "{e}");
    Ok(())
}

#[test]
fn a_table_selection_is_not_saved_with_the_project() -> Result<(), String> {
    let mut s = stations()?;
    s.run("select.byAttributes", &json!({"table": "pts_Statistics", "where": "MEAN_v > 5"}))?;
    let saved = serde_json::to_value(&s.project).map_err(|e| e.to_string())?;
    let tables = saved["tables"].as_array().ok_or("no tables")?;
    assert!(tables.iter().all(|t| t.get("selection").is_none()), "{tables:?}");
    let back: Project = serde_json::from_value(saved).map_err(|e| e.to_string())?;
    assert!(back.tables.iter().all(|t| t.selection.is_empty()));
    Ok(())
}

#[test]
fn a_tool_given_a_table_by_id_reads_its_selected_rows() -> Result<(), String> {
    let mut s = stations()?;
    let id = s.project.tables.iter().find(|t| t.name == "pts_Statistics").map(|t| t.id).ok_or("no table")?;
    s.run("select.byAttributes", &json!({"table": id, "where": "MEAN_v > 5"}))?;
    // A number is the table's id: its selection applies as it does for the name.
    s.run(
        "gp.run",
        &json!({"tool": "summaryStatistics", "params": {"input": id, "statistics": [{"field": "MEAN_v", "statistic": "SUM"}]}}),
    )?;
    assert_eq!(latest_sum(&s)?, V::Float(28.0));
    Ok(())
}

#[test]
fn a_projects_only_table_takes_a_definition_query() -> Result<(), String> {
    let mut s = Session::new(Project::default());
    s.run("layer.addDataText", &json!({"fileName": "vals.csv", "text": "v\n1\n10\n"}))?;
    assert!(s.map().layers.is_empty());
    // No layer to be active: still accepts the table by "layer" or by "table" id.
    s.run("layer.definitionQuery", &json!({"layer": "vals", "where": "v > 1"}))?;
    assert_eq!(s.project.tables[0].definition_query.as_deref(), Some("v > 1"));
    let id = s.project.tables[0].id;
    s.run("layer.definitionQuery", &json!({"table": id, "where": ""}))?;
    assert_eq!(s.project.tables[0].definition_query, None);
    // A name that is no table reports the missing named layer.
    let e = s.run("layer.definitionQuery", &json!({"layer": "nope", "where": "v > 1"})).err().ok_or("accepted")?;
    assert_eq!(rustgis_engine::data::error::ErrorCode::from_message(&e), Some(rustgis_engine::data::error::ErrorCode::LayerNotFound));
    assert!(e.contains("no layer named 'nope'"), "{e}");
    Ok(())
}

#[test]
fn the_issue_flow_filters_the_statistics_table_with_a_definition_query() -> Result<(), String> {
    let mut s = stations()?;
    // As the issue wrote it: the table's name as "layer".
    s.run("layer.definitionQuery", &json!({"layer": "pts_Statistics", "where": "MEAN_v > 5"}))?;
    // info.project lists the table's definitionQuery when set.
    let info = s.run("info.project", &Value::Null)?;
    let tinfo = info["tables"]
        .as_array()
        .and_then(|ts| ts.iter().find(|t| t["name"] == "pts_Statistics"))
        .ok_or("pts_Statistics missing from project.info")?;
    assert_eq!(tinfo["definitionQuery"], "MEAN_v > 5");

    // Summary Statistics reads only the rows the query keeps: 8 + 20 = 28, not 3 + 8 + 20 = 31.
    s.run(
        "gp.run",
        &json!({"tool": "summaryStatistics", "params": {
            "input": "pts_Statistics", "statistics": [{"field": "MEAN_v", "statistic": "SUM"}]}}),
    )?;
    assert_eq!(latest_sum(&s)?, V::Float(28.0));

    // XY Table To Point also reads only the rows a table's definition query keeps.
    let res = s.run(
        "gp.run",
        &json!({"tool": "summaryStatistics", "params": {
            "input": "pts",
            "statistics": [
                {"field": "v", "statistic": "MEAN"},
                {"field": "lon", "statistic": "MEAN"},
                {"field": "lat", "statistic": "MEAN"}
            ],
            "case": ["name"]
        }}),
    )?;
    let table_name = res["table"].as_str().ok_or("missing table name")?;
    s.run("layer.definitionQuery", &json!({"table": table_name, "where": "MEAN_v > 5"}))?;
    s.run(
        "gp.run",
        &json!({"tool": "xyTableToPoint", "params": {
            "input": table_name, "x": "MEAN_lon", "y": "MEAN_lat", "output": "filtered_stations"}}),
    )?;
    let out = s.map().layer_by_name("filtered_stations").ok_or("no filtered_stations layer")?;
    assert_eq!(out.dataset.features.len(), 2);
    Ok(())
}

#[test]
fn table_definition_query_by_id_and_selection_within_it() -> Result<(), String> {
    let mut s = stations()?;
    let id = s.project.tables.iter().find(|t| t.name == "pts_Statistics").map(|t| t.id).ok_or("no table")?;
    s.run("layer.definitionQuery", &json!({"table": id, "where": "MEAN_v > 5"}))?;
    s.run(
        "gp.run",
        &json!({"tool": "summaryStatistics", "params": {"input": id, "statistics": [{"field": "MEAN_v", "statistic": "SUM"}]}}),
    )?;
    assert_eq!(latest_sum(&s)?, V::Float(28.0));

    // Selecting while a definition query is active leaves hidden rows out and notifies.
    let mark = s.notice_mark();
    let r = s.run("select.byAttributes", &json!({"table": id, "where": "MEAN_v < 10"}))?;
    assert_eq!((r["selected"].clone(), r["matched"].clone()), (json!(1), json!(1)), "{r}");
    assert_eq!(selected_names(&s, "pts_Statistics")?, ["B"]);
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("hidden by the table's definition query")));
    s.run(
        "gp.run",
        &json!({"tool": "summaryStatistics", "params": {
            "input": id, "statistics": [{"field": "MEAN_v", "statistic": "SUM"}], "output": "in_query"}}),
    )?;
    assert_eq!(latest_sum(&s)?, V::Float(8.0));

    // A selection made before the query is intersected with the query when a tool runs.
    s.run("layer.definitionQuery", &json!({"table": id, "where": ""}))?;
    s.run("select.byAttributes", &json!({"table": id, "where": "name = 'A' OR name = 'C'"}))?;
    assert_eq!(selected_names(&s, "pts_Statistics")?, ["A", "C"]);
    s.run("layer.definitionQuery", &json!({"table": id, "where": "MEAN_v > 5"}))?;
    s.run(
        "gp.run",
        &json!({"tool": "summaryStatistics", "params": {
            "input": id, "statistics": [{"field": "MEAN_v", "statistic": "SUM"}], "output": "intersected"}}),
    )?;
    assert_eq!(latest_sum(&s)?, V::Float(20.0));

    // A selection whose rows are all hidden by the query is refused in the layer wording.
    s.run("layer.definitionQuery", &json!({"table": id, "where": ""}))?;
    s.run("select.byAttributes", &json!({"table": id, "where": "name = 'A'"}))?;
    s.run("layer.definitionQuery", &json!({"table": id, "where": "MEAN_v > 5"}))?;
    let e = s
        .run(
            "gp.run",
            &json!({"tool": "summaryStatistics", "params": {
                "input": id, "statistics": [{"field": "MEAN_v", "statistic": "SUM"}], "output": "none_selected"}}),
        )
        .err()
        .ok_or("accepted")?;
    assert!(e.contains("pts_Statistics: its definition query hides every feature the tool would read"), "{e}");
    Ok(())
}

#[test]
fn table_definition_query_hiding_all_rows_is_refused_and_clearing_restores_all() -> Result<(), String> {
    let mut s = stations()?;
    s.run("layer.definitionQuery", &json!({"table": "pts_Statistics", "where": "MEAN_v > 100"}))?;
    let e = s
        .run(
            "gp.run",
            &json!({"tool": "summaryStatistics", "params": {
                "input": "pts_Statistics", "statistics": [{"field": "MEAN_v", "statistic": "SUM"}]}}),
        )
        .err()
        .ok_or("accepted")?;
    assert!(e.contains("pts_Statistics: its definition query hides every feature the tool would read"), "{e}");

    // Clearing with empty string restores all rows and removes definitionQuery from info.project.
    s.run("layer.definitionQuery", &json!({"table": "pts_Statistics", "where": ""}))?;
    let info = s.run("info.project", &Value::Null)?;
    let tinfo =
        info["tables"].as_array().and_then(|ts| ts.iter().find(|t| t["name"] == "pts_Statistics")).ok_or("pts_Statistics missing")?;
    assert!(tinfo.get("definitionQuery").is_none(), "{tinfo}");
    s.run(
        "gp.run",
        &json!({"tool": "summaryStatistics", "params": {
            "input": "pts_Statistics", "statistics": [{"field": "MEAN_v", "statistic": "SUM"}], "output": "after_empty"}}),
    )?;
    assert_eq!(latest_sum(&s)?, V::Float(31.0));

    // Clearing with null restores all rows too.
    s.run("layer.definitionQuery", &json!({"table": "pts_Statistics", "where": "MEAN_v > 5"}))?;
    s.run("layer.definitionQuery", &json!({"table": "pts_Statistics", "where": null}))?;
    s.run(
        "gp.run",
        &json!({"tool": "summaryStatistics", "params": {
            "input": "pts_Statistics", "statistics": [{"field": "MEAN_v", "statistic": "SUM"}], "output": "after_null"}}),
    )?;
    assert_eq!(latest_sum(&s)?, V::Float(31.0));
    Ok(())
}

#[test]
fn undo_and_redo_bring_back_a_table_definition_query() -> Result<(), String> {
    let mut s = stations()?;
    s.run("layer.definitionQuery", &json!({"table": "pts_Statistics", "where": "MEAN_v > 5"}))?;
    s.run("layer.definitionQuery", &json!({"table": "pts_Statistics", "where": "MEAN_v > 10"}))?;
    let query_of = |s: &Session| s.project.tables.iter().find(|t| t.name == "pts_Statistics").and_then(|t| t.definition_query.clone());
    assert_eq!(query_of(&s).as_deref(), Some("MEAN_v > 10"));
    s.run("edit.undo", &Value::Null)?;
    assert_eq!(query_of(&s).as_deref(), Some("MEAN_v > 5"));
    s.run("edit.undo", &Value::Null)?;
    assert_eq!(query_of(&s), None);
    s.run("edit.redo", &Value::Null)?;
    assert_eq!(query_of(&s).as_deref(), Some("MEAN_v > 5"));
    s.run("edit.redo", &Value::Null)?;
    assert_eq!(query_of(&s).as_deref(), Some("MEAN_v > 10"));
    Ok(())
}

#[test]
fn table_definition_query_saves_with_capability_and_round_trips() -> Result<(), String> {
    let mut s = stations()?;
    // Without a table definition query, the project omits the field and doesn't list the capability.
    let (plain_text, _) = s.project.saved_text(None)?;
    let plain_json: Value = serde_json::from_str(&plain_text).map_err(|e| e.to_string())?;
    let plain_requires = plain_json.get("requires").and_then(Value::as_array);
    assert!(
        plain_requires.is_none_or(|r| !r.contains(&json!("table-definition-query"))),
        "plain project should not require table-definition-query: {plain_requires:?}"
    );
    let plain_tables = plain_json["tables"].as_array().ok_or("no tables")?;
    assert!(plain_tables.iter().all(|t| t.get("definition_query").is_none()), "{plain_tables:?}");

    // With a table definition query, the file carries it and lists the capability.
    s.run("layer.definitionQuery", &json!({"table": "pts_Statistics", "where": "MEAN_v > 5"}))?;
    let (filtered_text, _) = s.project.saved_text(None)?;
    let filtered_json: Value = serde_json::from_str(&filtered_text).map_err(|e| e.to_string())?;
    let requires = filtered_json["requires"].as_array().ok_or("missing requires")?;
    assert!(requires.contains(&json!("table-definition-query")), "{requires:?}");
    let saved_table = filtered_json["tables"]
        .as_array()
        .and_then(|ts| ts.iter().find(|t| t["name"] == "pts_Statistics"))
        .ok_or("missing pts_Statistics")?;
    assert_eq!(saved_table["definition_query"], "MEAN_v > 5");

    // Reopening keeps the query and tools honour it.
    let reopened_project = Project::from_json(&filtered_text)?;
    let mut reopened = Session::new(reopened_project);
    let t = reopened.project.tables.iter().find(|t| t.name == "pts_Statistics").ok_or("no table")?;
    assert_eq!(t.definition_query.as_deref(), Some("MEAN_v > 5"));
    reopened.run(
        "gp.run",
        &json!({"tool": "summaryStatistics", "params": {
            "input": "pts_Statistics", "statistics": [{"field": "MEAN_v", "statistic": "SUM"}]}}),
    )?;
    assert_eq!(latest_sum(&reopened)?, V::Float(28.0));

    // Clearing the query removes the field and capability again.
    s.run("layer.definitionQuery", &json!({"table": "pts_Statistics", "where": ""}))?;
    let (cleared_text, _) = s.project.saved_text(None)?;
    assert_eq!(cleared_text, plain_text);
    Ok(())
}

#[test]
fn export_table_writes_only_rows_kept_by_its_definition_query() -> Result<(), String> {
    let mut s = stations()?;
    let dir = std::env::temp_dir().join(format!("rustgis-table-dq-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let filtered_path = dir.join("filtered.csv");
    let full_path = dir.join("full.csv");
    let _ = std::fs::remove_file(&filtered_path);
    let _ = std::fs::remove_file(&full_path);

    // Without a query, all 3 rows are written and no definition query notice is emitted.
    let mark = s.notice_mark();
    let res = s.run("share.exportTable", &json!({"table": "pts_Statistics", "path": full_path}))?;
    assert_eq!(res["filtered"], 0);
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("definition query")));
    let (written_full, _) = rustgis_engine::data::io::read_path(&full_path).map_err(|e| e.to_string())?;
    assert_eq!(written_full.features.len(), 3);

    // With a definition query (and a narrower selection, which exportTable must NOT apply),
    // exportTable writes only the 2 rows the query keeps and reports 1 left out.
    s.run("layer.definitionQuery", &json!({"table": "pts_Statistics", "where": "MEAN_v > 5"}))?;
    s.run("select.byAttributes", &json!({"table": "pts_Statistics", "where": "name = 'C'"}))?;
    let mark = s.notice_mark();
    let res = s.run("share.exportTable", &json!({"table": "pts_Statistics", "path": filtered_path}))?;
    assert_eq!(res["filtered"], 1);
    let notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("definition query")).collect();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].text.contains("pts_Statistics") && notices[0].text.contains("left out 1"), "{notices:?}");
    let (written, _) = rustgis_engine::data::io::read_path(&filtered_path).map_err(|e| e.to_string())?;
    assert_eq!(written.features.len(), 2);

    let _ = std::fs::remove_file(&filtered_path);
    let _ = std::fs::remove_file(&full_path);
    let _ = std::fs::remove_dir(&dir);
    Ok(())
}

#[test]
fn invalid_sql_on_a_table_is_refused_with_the_layers_message() -> Result<(), String> {
    let mut s = stations()?;
    s.run("layer.definitionQuery", &json!({"table": "pts_Statistics", "where": "MEAN_v > 5"}))?;
    // Syntax error matches the layer's parser message identically.
    let layer_syntax = s.run("layer.definitionQuery", &json!({"layer": "pts", "where": "name >"})).err().ok_or("accepted")?;
    let table_syntax = s.run("layer.definitionQuery", &json!({"table": "pts_Statistics", "where": "name >"})).err().ok_or("accepted")?;
    assert_eq!(table_syntax, layer_syntax);
    // Unknown field diagnostic matches the layer's message and leaves the existing query untouched.
    let layer_field = s.run("layer.definitionQuery", &json!({"layer": "pts", "where": "nope > 1"})).err().ok_or("accepted")?;
    let table_field = s.run("layer.definitionQuery", &json!({"table": "pts_Statistics", "where": "nope > 1"})).err().ok_or("accepted")?;
    assert_eq!(table_field, layer_field);
    assert!(table_field.contains("nope"), "{table_field}");
    assert_eq!(
        s.project.tables.iter().find(|t| t.name == "pts_Statistics").and_then(|t| t.definition_query.as_deref()),
        Some("MEAN_v > 5")
    );
    // Giving both "layer" and "table" is refused.
    let both = s
        .run("layer.definitionQuery", &json!({"layer": "pts", "table": "pts_Statistics", "where": "MEAN_v > 5"}))
        .err()
        .ok_or("accepted")?;
    assert!(both.contains("not both"), "{both}");
    Ok(())
}

#[test]
fn unreadable_table_definition_query_reports_assumed_no_query_everywhere() -> Result<(), String> {
    use rustgis_engine::data::loss::LossCode;

    let mut s = stations()?;
    let dir = std::env::temp_dir().join(format!("rustgis-table-dq-unreadable-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let clean_path = dir.join("clean.csv");
    let broken_path = dir.join("broken.csv");
    let _ = std::fs::remove_file(&clean_path);
    let _ = std::fs::remove_file(&broken_path);

    // Clean query: no AssumedNoQuery loss on select, gp.run, or exportTable.
    s.run("layer.definitionQuery", &json!({"table": "pts_Statistics", "where": "MEAN_v > 5"}))?;
    let mark = s.notice_mark();
    s.run("select.byAttributes", &json!({"table": "pts_Statistics", "where": "MEAN_v > 0"}))?;
    s.run(
        "gp.run",
        &json!({"tool": "summaryStatistics", "params": {
            "input": "pts_Statistics", "statistics": [{"field": "MEAN_v", "statistic": "SUM"}], "output": "clean_out"}}),
    )?;
    s.run("share.exportTable", &json!({"table": "pts_Statistics", "path": clean_path}))?;
    assert!(s.notices_since(mark).iter().all(|n| n.loss() != Some(LossCode::AssumedNoQuery)));

    // Simulate a broken query (e.g. from a hand-edited project file).
    let table = s.project.tables.iter_mut().find(|t| t.name == "pts_Statistics").ok_or("no table")?;
    table.definition_query = Some("missing_col > 5".into());

    // select.byAttributes falls back to all rows and reports AssumedNoQuery.
    let mark = s.notice_mark();
    let r = s.run("select.byAttributes", &json!({"table": "pts_Statistics", "where": "MEAN_v > 0"}))?;
    assert_eq!(r["selected"], 3);
    let losses: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::AssumedNoQuery)).collect();
    assert_eq!(losses.len(), 1, "{losses:?}");
    assert!(losses[0].text.contains("pts_Statistics"), "{losses:?}");

    // gp.run falls back to all rows and reports AssumedNoQuery with table wording.
    let mark = s.notice_mark();
    s.run(
        "gp.run",
        &json!({"tool": "summaryStatistics", "params": {
            "input": "pts_Statistics", "statistics": [{"field": "MEAN_v", "statistic": "SUM"}], "output": "broken_out"}}),
    )?;
    assert_eq!(latest_sum(&s)?, V::Float(31.0));
    let losses: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::AssumedNoQuery)).collect();
    assert_eq!(losses.len(), 1, "{losses:?}");
    assert!(losses[0].text.starts_with("1 table with an unreadable definition query"), "{losses:?}");

    // share.exportTable writes all rows and reports AssumedNoQuery.
    let mark = s.notice_mark();
    let res = s.run("share.exportTable", &json!({"table": "pts_Statistics", "path": broken_path}))?;
    assert!(res.get("queryError").and_then(Value::as_str).is_some(), "{res}");
    let losses: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::AssumedNoQuery)).collect();
    assert_eq!(losses.len(), 1, "{losses:?}");
    let (written, _) = rustgis_engine::data::io::read_path(&broken_path).map_err(|e| e.to_string())?;
    assert_eq!(written.features.len(), 3);

    let _ = std::fs::remove_file(&clean_path);
    let _ = std::fs::remove_file(&broken_path);
    let _ = std::fs::remove_dir(&dir);
    Ok(())
}

#[test]
fn table_schema_edits_protect_definition_query() -> Result<(), String> {
    let mut s = Session::new(Project::default());
    s.run("layer.addDataText", &json!({"fileName": "events.csv", "text": "when,note,extra\n2024-01-01,a,1\n2024-06-01,b,2\n"}))?;
    s.run("layer.definitionQuery", &json!({"table": "events", "where": "when > '2024-02-01' AND note = 'b'"}))?;

    // Deleting a field read by the query is refused; deleting an unrelated field succeeds.
    let err = s.run("edit.deleteField", &json!({"table": "events", "field": "note"})).err().ok_or("deleted queried field")?;
    assert!(err.contains("definition query") && err.contains("note"), "{err}");
    s.run("edit.deleteField", &json!({"table": "events", "field": "extra"}))?;

    // Converting a text field to dates is refused when the query stops reading it as dates.
    s.run("layer.definitionQuery", &json!({"table": "events", "where": "when = 1"}))?;
    let err =
        s.run("edit.convertField", &json!({"table": "events", "field": "when", "type": "date"})).err().ok_or("converted queried field")?;
    assert!(err.contains("definition query") && err.contains("when"), "{err}");

    // Clearing the query allows both edits.
    s.run("layer.definitionQuery", &json!({"table": "events", "where": ""}))?;
    #[cfg(not(target_arch = "wasm32"))]
    {
        use rustgis_analysis::control::Control;
        use rustgis_engine::cmd::reads::{read_ahead, read_land};

        // Background deleteField prepared before a query is set refuses to land once the query uses the field.
        let prepared_del =
            read_ahead(&mut s, "edit.deleteField", &json!({"table": "events", "field": "note"}))?.run(&Control::stoppable())?;
        s.run("layer.definitionQuery", &json!({"table": "events", "where": "note = 'b'"}))?;
        let err = read_land(&mut s, prepared_del).err().ok_or("landed deleteField over query")?;
        assert!(err.contains("definition query") && err.contains("note"), "{err}");

        // Background convertField prepared before an incompatible query is set refuses to land too.
        s.run("layer.definitionQuery", &json!({"table": "events", "where": ""}))?;
        let prepared_conv = read_ahead(&mut s, "edit.convertField", &json!({"table": "events", "field": "when", "type": "date"}))?
            .run(&Control::stoppable())?;
        s.run("layer.definitionQuery", &json!({"table": "events", "where": "when = 1"}))?;
        let err = read_land(&mut s, prepared_conv).err().ok_or("landed convertField over query")?;
        assert!(err.contains("definition query") && err.contains("when"), "{err}");

        s.run("layer.definitionQuery", &json!({"table": "events", "where": ""}))?;
    }
    s.run("edit.convertField", &json!({"table": "events", "field": "when", "type": "date"}))?;
    s.run("edit.deleteField", &json!({"table": "events", "field": "note"}))?;
    Ok(())
}

#[test]
fn join_field_same_named_layer_and_table_and_stray_alias() -> Result<(), String> {
    let mut s = Session::new(Project::default());
    let dir = std::env::temp_dir().join(format!("rustgis-table-dq-same-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let layer_path = dir.join("same.geojson");
    std::fs::write(
        &layer_path,
        r#"{"type":"FeatureCollection","features":[
            {"type":"Feature","geometry":{"type":"Point","coordinates":[0,0]},"properties":{"k":2}},
            {"type":"Feature","geometry":{"type":"Point","coordinates":[1,1]},"properties":{"k":1}}
        ]}"#,
    )
    .map_err(|e| e.to_string())?;

    // Streamed layer "same" puts its dataset into `full["same"]` with keys [2, 1];
    // standalone table "same" has keys [1, 2] and definition query `k > 1` (row 1 only).
    s.run("layer.addData", &json!({"path": layer_path, "stream": true, "name": "same"}))?;
    assert!(s.map().layer_by_name("same").ok_or("no layer")?.is_streamed());
    s.run("layer.addDataText", &json!({"fileName": "same.csv", "text": "k,tag\n1,from_one\n2,from_two\n"}))?;
    let table_id = s.project.tables.iter().find(|t| t.name == "same").map(|t| t.id).ok_or("no table")?;
    s.run("layer.definitionQuery", &json!({"table": table_id, "where": "k > 1"}))?;

    // A stray alias pointing to a table whose query hides every row must not refuse the join.
    s.run("layer.addDataText", &json!({"fileName": "unused.csv", "text": "x\n1\n"}))?;
    s.run("layer.definitionQuery", &json!({"table": "unused", "where": "x > 99"}))?;

    s.run(
        "gp.run",
        &json!({"tool": "joinField", "params": {
            "target": "same",
            "input": "unused",
            "joinTable": table_id,
            "targetField": "k",
            "joinField": "k",
            "output": "joined_same"
        }}),
    )?;
    let out = s.map().layer_by_name("joined_same").ok_or("no joined_same layer")?;
    let tag_idx = out.dataset.field_index("tag").ok_or("tag field not joined")?;
    // Row 0 of target has k=2 -> matched table's k=2 ("from_two"). Row 1 has k=1 -> hidden by table query -> Null.
    assert_eq!(out.dataset.features.value(0, tag_idx), &V::Text("from_two".into()));
    assert_eq!(out.dataset.features.value(1, tag_idx), &V::Null);

    let _ = std::fs::remove_file(&layer_path);
    let _ = std::fs::remove_dir(&dir);
    Ok(())
}

#[test]
fn saved_task_and_notebook_table_definition_query_require_capability() -> Result<(), String> {
    let mut s = stations()?;
    // A saved task using layer.definitionQuery on a layer needs no table-definition-query capability.
    s.run(
        "task.new",
        &json!({"name": "LayerQuery", "steps": [
            {"title": "Filter layer", "command": "layer.definitionQuery", "params": {"layer": "pts", "where": "v > 1"}}
        ]}),
    )?;
    let (layer_only_text, _) = s.project.saved_text(None)?;
    let layer_only_json: Value = serde_json::from_str(&layer_only_text).map_err(|e| e.to_string())?;
    assert!(
        layer_only_json.get("requires").and_then(Value::as_array).is_none_or(|r| !r.contains(&json!("table-definition-query"))),
        "{layer_only_json}"
    );

    // Adding a task step with layer.definitionQuery targeting a table requires table-definition-query,
    // even when no table currently has an active definition_query.
    s.run(
        "task.new",
        &json!({"name": "TableQuery", "steps": [
            {"title": "Filter table", "command": "layer.definitionQuery", "params": {"table": 1, "where": "MEAN_v > 5"}}
        ]}),
    )?;
    let (task_text, _) = s.project.saved_text(None)?;
    let task_json: Value = serde_json::from_str(&task_text).map_err(|e| e.to_string())?;
    assert!(
        task_json.get("requires").and_then(Value::as_array).is_some_and(|r| r.contains(&json!("table-definition-query"))),
        "{task_json}"
    );

    // A notebook code cell running layer.definitionQuery with "table" requires the capability too.
    let mut s_nb = stations()?;
    s_nb.run("notebook.new", &json!({"name": "FilterTable"}))?;
    s_nb.run(
        "notebook.addCell",
        &json!({"notebook": "FilterTable", "kind": "code", "source": r#"layer.definitionQuery {"table": 1, "where": "MEAN_v > 5"}"#}),
    )?;
    let (nb_text, _) = s_nb.project.saved_text(None)?;
    let nb_json: Value = serde_json::from_str(&nb_text).map_err(|e| e.to_string())?;
    assert!(nb_json.get("requires").and_then(Value::as_array).is_some_and(|r| r.contains(&json!("table-definition-query"))), "{nb_json}");

    // A hand-edited project with whitespace-only definition_query normalizes to None on open.
    let mut blank_val: Value = serde_json::from_str(&layer_only_text).map_err(|e| e.to_string())?;
    blank_val["tables"][0]["definition_query"] = json!("   ");
    let blank_project = Project::from_json(&blank_val.to_string())?;
    assert_eq!(blank_project.tables[0].definition_query, None);
    Ok(())
}
