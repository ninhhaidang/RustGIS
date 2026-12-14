//! Select By Attributes on a standalone table (#4075): the output of Summary Statistics can be
//! selected in, and the tools that read it use only the selected rows.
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
            V::Text(text) => text.to_string(),
            other => format!("{other:?}"),
        })
        .collect())
}

/// The sum `Summary Statistics` made of `MEAN_v`, in the newest table.
fn latest_sum(s: &Session) -> Result<V, String> {
    let t = s.project.tables.last().ok_or("no table")?;
    let col = t.field_index("SUM_MEAN_v").ok_or("no SUM_MEAN_v field")?;
    Ok(t.value(0, col).clone())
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
fn an_unknown_name_is_refused_and_a_table_takes_no_definition_query() -> Result<(), String> {
    let mut s = stations()?;
    let e = s.run("select.byAttributes", &json!({"layer": "nope", "where": "v > 1"})).err().ok_or("accepted")?;
    assert!(e.contains("no layer or table named 'nope'"), "{e}");
    let e = s.run("select.byAttributes", &json!({"table": "nope", "where": "v > 1"})).err().ok_or("accepted")?;
    assert!(e.contains("nope"), "{e}");
    // A layer of the name wins over a table of it, and still selects its features.
    let r = s.run("select.byAttributes", &json!({"layer": "pts", "where": "v > 5"}))?;
    assert_eq!(r["selected"], 2);
    assert!(s.project.tables.iter().all(|t| t.selection.is_empty()));
    // Said, not "no such layer": the table can't keep a query in the project file.
    let e = s.run("layer.definitionQuery", &json!({"layer": "pts_Statistics", "where": "MEAN_v > 5"})).err().ok_or("accepted")?;
    assert!(e.contains("standalone table can't take a definition query") && e.contains("select.byAttributes"), "{e}");
    let e = s.run("layer.definitionQuery", &json!({"layer": "nope", "where": "v > 5"})).err().ok_or("accepted")?;
    assert!(e.contains("no layer named 'nope'"), "{e}");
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
fn a_projects_only_table_refuses_a_definition_query_in_its_own_words() -> Result<(), String> {
    let mut s = Session::new(Project::default());
    s.run("layer.addDataText", &json!({"fileName": "vals.csv", "text": "v\n1\n10\n"}))?;
    assert!(s.map().layers.is_empty());
    // No layer to be active: still the table's refusal, not "select a layer first".
    let e = s.run("layer.definitionQuery", &json!({"layer": "vals", "where": "v > 1"})).err().ok_or("accepted")?;
    assert!(e.contains("standalone table can't take a definition query") && e.contains("select.byAttributes"), "{e}");
    // A name that is no table reports the missing named layer.
    let e = s.run("layer.definitionQuery", &json!({"layer": "nope", "where": "v > 1"})).err().ok_or("accepted")?;
    assert_eq!(rustgis_engine::data::error::ErrorCode::from_message(&e), Some(rustgis_engine::data::error::ErrorCode::LayerNotFound));
    assert!(e.contains("no layer named 'nope'"), "{e}");
    Ok(())
}
