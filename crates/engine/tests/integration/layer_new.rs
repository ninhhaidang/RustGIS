use super::common::{credit_fixture::Dir, new_session};
use rustgis_engine::{
    Project, Session,
    data::{FieldType, GeometryType, raster::Crs},
    policy::{Call, Effects, Outcome, Revocation, Scope},
};
use rustgis_map::Rgba;
use serde_json::{Value, json};
use std::sync::Arc;

struct Live;
impl Revocation for Live {
    fn allows(&self, _: Effects) -> bool {
        true
    }
}

#[test]
fn layer_new_creates_empty_editable_geometry_with_typed_fields_and_crs() -> Result<(), String> {
    let mut s = new_session(Project::new("New Layer"));
    s.run("project.coordinateSystem", &json!({"crs": "EPSG:3857"}))?;

    for (geometry, name, expected) in [("point", "Points", GeometryType::Point), ("polygon", "Polygons", GeometryType::Polygon)] {
        let result = s.run("layer.new", &json!({"geometry": geometry}))?;
        let id = result["layer"].as_u64().ok_or("layer.new didn't return a layer id")? as u32;
        let layer = s.map().layer(id).ok_or("new layer is missing")?;
        assert_eq!(layer.name, name);
        assert_eq!(layer.geometry_type(), expected);
        assert_eq!(layer.dataset.features.len(), 0);
        assert!(layer.dataset.source.is_none());
        assert_eq!(layer.dataset.coord_crs().epsg(), 3857);
        assert!(layer.dataset.fields.is_empty());
    }

    let result = s.run(
        "layer.new",
        &json!({
            "geometry": "line",
            "name": "Roads",
            "crs": "EPSG:32632",
            "fields": [
                {"name": "road_name", "type": "text"},
                {"name": "lanes", "type": "long"},
                {"name": "surveyed", "type": "date"},
                {"name": "open", "type": "boolean"},
                {"name": "speed", "type": "double"},
                {"name": "seen_at", "type": "datetime"}
            ]
        }),
    )?;
    let id = result["layer"].as_u64().ok_or("layer.new didn't return a layer id")? as u32;
    let layer = s.map().layer(id).ok_or("new layer is missing")?;
    assert_eq!(result["name"], "Roads");
    assert_eq!(layer.geometry_type(), GeometryType::Polyline);
    assert_eq!(layer.dataset.features.len(), 0);
    assert_eq!(layer.dataset.coord_crs().epsg(), 32632);
    assert_eq!(layer.dataset.crs.map(Crs::epsg), Some(32632));
    assert_eq!(
        layer.dataset.fields.iter().map(|field| (field.name.as_str(), field.ty)).collect::<Vec<_>>(),
        [
            ("road_name", FieldType::Text),
            ("lanes", FieldType::Integer),
            ("surveyed", FieldType::Date),
            ("open", FieldType::Boolean),
            ("speed", FieldType::Double),
            ("seen_at", FieldType::DateTime),
        ]
    );

    s.run("edit.undo", &Value::Null)?;
    assert!(s.map().layer(id).is_none(), "Undo removes the new layer");
    s.run("edit.redo", &Value::Null)?;
    let layer = s.map().layer(id).ok_or("Redo didn't restore the new layer")?;
    assert_eq!(layer.dataset.coord_crs().epsg(), 32632);
    assert_eq!(layer.dataset.fields.len(), 6);

    let text = serde_json::to_string(&s.project).map_err(|e| e.to_string())?;
    let mut loaded = new_session(Project::default());
    loaded.run("project.openText", &json!({"text":text}))?;
    let reopened = loaded.map().layer_by_name("Roads").ok_or("saved layer is missing")?;
    assert_eq!(reopened.geometry_type(), GeometryType::Polyline);
    assert_eq!(reopened.dataset.coord_crs().epsg(), 32632);
    assert_eq!(reopened.dataset.fields, layer.dataset.fields);
    let add = json!({"layer":"Roads", "geometry":{"type":"LineString", "coordinates":[[9,45],[9.01,45]]}, "attributes":{"lanes":2}});
    loaded.run("edit.addFeature", &add)?;
    let edited = loaded.map().layer_by_name("Roads").ok_or("edited layer is missing")?;
    assert_eq!(edited.dataset.features.len(), 1);
    assert_eq!(edited.dataset.value(0, 1).as_f64(), Some(2.0));
    Ok(())
}

#[test]
fn layer_new_returns_the_unique_name_of_each_layer() -> Result<(), String> {
    let mut s = new_session(Project::new("New Layer"));
    let params = json!({"geometry": "line", "name": "Roads"});
    let first = s.run("layer.new", &params)?;
    let second = s.run("layer.new", &params)?;
    assert_eq!(first["name"], "Roads");
    assert_eq!(second["name"], "Roads (2)");
    assert_ne!(first["layer"], second["layer"]);
    Ok(())
}

#[test]
fn layer_new_checks_the_final_name_before_adding_a_duplicate() -> Result<(), String> {
    let mut s = new_session(Project::new("New Layer"));
    let base = "界".repeat(196);
    let params = json!({"geometry": "point", "name": base});
    s.run("layer.new", &params)?;
    assert_eq!(s.run("layer.new", &params)?["name"], format!("{base} (2)"));

    let full = "界".repeat(200);
    let params = json!({"geometry": "point", "name": full});
    assert_eq!(s.run("layer.new", &params)?["name"], full);
    let before = serde_json::to_value(&s.project).map_err(|e| e.to_string())?;
    let depth = s.undo_depth();
    let error = s.run("layer.new", &params).unwrap_err();
    assert!(error.contains("suffix") && error.contains("200"), "{error}");
    assert_eq!(serde_json::to_value(&s.project).map_err(|e| e.to_string())?, before);
    assert_eq!(s.undo_depth(), depth);

    let scope = Scope::assistant(654604, Arc::new(Live));
    let script = format!("layer.new {params}\nlayer.color {}", json!({"layer":format!("{full} (2)"),"color":"#A01020"}));
    let call = Call::command("script.run", json!({"script":script}));
    let Outcome::Refused(reason) = s.review(&scope, &call) else {
        return Err("the planner accepted a name that would exceed the limit after suffixing".into());
    };
    assert!(reason.contains("suffix") && reason.contains("200"), "{reason}");

    // An engineering drawing gets its own map, so the original name still fits.
    assert_eq!(s.run("layer.new", &json!({"geometry":"point", "name":full, "crs":"ENGINEERING"}))?["name"], full);
    Ok(())
}

#[test]
fn layer_new_refuses_invalid_and_unsupported_parameters_without_changing_the_project() -> Result<(), String> {
    let mut s = new_session(Project::new("New Layer"));
    let invalid = [
        (json!({"geometry": "multipoint"}), Some("point, line or polygon")),
        (json!({"geometry": "triangle"}), Some("point, line or polygon")),
        (json!({"geometry": "point", "fields": vec![Value::Null; 4097]}), Some("4096")),
        (json!({"geometry": "point", "crs": "not a coordinate system"}), None),
        (json!({"geometry": "point", "fields": [{"name": "bad name", "type": "text"}]}), Some("field names use letters")),
        (json!({"geometry": "point", "fields": [{"name": "", "type": "text"}]}), Some("field names use letters")),
        (json!({"geometry": "point", "fields": [{"name": "bad", "type": "blob"}]}), Some("unknown field type")),
        (
            json!({"geometry": "point", "fields": [{"name": "same", "type": "text"}, {"name": "SAME", "type": "long"}]}),
            Some("already exists"),
        ),
        (json!({"geometry": "point", "path": "new.gpkg"}), Some("unsupported option 'path'")),
        (json!({"geometry": "point", "z": true}), Some("unsupported option 'z'")),
        (
            json!({"geometry": "point", "fields": [{"name": "label", "type": "text", "length": 20}]}),
            Some("only name and type are supported"),
        ),
    ];
    for (params, message) in invalid {
        let before = serde_json::to_value(&s.project).map_err(|error| error.to_string())?;
        let depth = s.undo_depth();
        let error = s.run("layer.new", &params).unwrap_err();
        if let Some(message) = message {
            assert!(error.contains(message), "unexpected error for {params}: {error}");
        }
        assert_eq!(serde_json::to_value(&s.project).map_err(|error| error.to_string())?, before, "changed the project for {params}");
        assert_eq!(s.undo_depth(), depth, "added an Undo step for {params}");
    }
    Ok(())
}

#[test]
fn layer_new_without_a_project_coordinate_system_uses_wgs84() -> Result<(), String> {
    let mut s = new_session(Project::new("No CRS"));
    let result = s.run("layer.new", &json!({"geometry": "point", "crs": null}))?;
    let id = result["layer"].as_u64().ok_or("layer.new didn't return a layer id")? as u32;
    let layer = s.map().layer(id).ok_or("new layer is missing")?;
    assert_eq!(layer.dataset.coord_crs(), Crs::LonLat);
    assert_eq!(layer.dataset.crs, None);
    Ok(())
}

#[test]
fn a_reviewed_script_colors_new_layers_by_their_assigned_names() -> Result<(), String> {
    let mut s = new_session(Project::new("Script New Layer"));
    s.run("layer.new", &json!({"geometry": "polygon", "name": "Existing"}))?;
    let existing = s.map().layer_by_name("Existing").ok_or("missing existing layer")?;
    let existing_fill = existing.renderer.base_symbol().fill;
    let numeric_name = existing.id.to_string();

    let steps = [
        format!("layer.new {}", json!({"geometry": "point", "name": " Explicit "})),
        format!("layer.color {}", json!({"layer": "explicit", "color": "#A01020FF"})),
        format!("layer.new {}", json!({"geometry": "line"})),
        format!("layer.color {}", json!({"layer": "Lines", "color": "#20A030FF"})),
        format!("layer.new {}", json!({"geometry": "polygon", "name": "Existing"})),
        format!("layer.color {}", json!({"layer": "Existing (2)", "color": "#3040B0FF"})),
        format!("layer.new {}", json!({"geometry": "line", "name": "Repeated"})),
        format!("layer.new {}", json!({"geometry": "line", "name": "Repeated"})),
        format!("layer.color {}", json!({"layer": "Repeated (2)", "color": "#D06010FF"})),
        format!("layer.new {}", json!({"geometry": "point", "name": numeric_name})),
        format!("layer.color {}", json!({"layer": numeric_name, "color": "#108030FF"})),
    ];
    let call = Call::command("script.run", json!({"script": steps.join("\n")}));
    let scope = Scope::assistant(654601, Arc::new(Live));
    let pending = match s.review(&scope, &call) {
        Outcome::NeedsApproval(pending) => pending,
        Outcome::Allowed => return Err("script.run should require approval".into()),
        Outcome::Refused(error) => return Err(format!("script.run was refused: {error}")),
    };
    s.run_permitted(scope, pending.allow(), &call)?;

    let fill = |name: &str| {
        s.map().layer_by_name(name).map(|layer| layer.renderer.base_symbol().fill).ok_or_else(|| format!("missing layer '{name}'"))
    };
    for (name, color) in [("Explicit", "#A01020FF"), ("Lines", "#20A030FF"), ("Existing (2)", "#3040B0FF"), ("Repeated (2)", "#D06010FF")] {
        assert_eq!(fill(name)?, Rgba::from_hex(color).ok_or_else(|| format!("invalid test color {color}"))?, "{name}");
    }
    assert_eq!(fill(&numeric_name)?, Rgba::from_hex("#108030FF").unwrap());
    assert_eq!(fill("Existing")?, existing_fill, "coloring the suffixed output leaves the existing layer alone");
    Ok(())
}

#[test]
fn a_reviewed_script_refuses_an_unknown_layer_after_layer_new() -> Result<(), String> {
    let s = new_session(Project::new("Missing Script Layer"));
    let before = serde_json::to_value(&s.project).map_err(|error| error.to_string())?;
    let depth = s.undo_depth();
    let steps = [
        format!("layer.new {}", json!({"geometry": "point", "name": "Made"})),
        format!("layer.color {}", json!({"layer": "Missing", "color": "#A01020FF"})),
    ];
    let call = Call::command("script.run", json!({"script": steps.join("\n")}));
    let scope = Scope::assistant(654602, Arc::new(Live));

    match s.review(&scope, &call) {
        Outcome::Refused(error) => assert!(error.contains("no layer named 'Missing'"), "{error}"),
        Outcome::Allowed => return Err("strict planning allowed a nonexistent output".into()),
        Outcome::NeedsApproval(_) => return Err("strict planning approved a nonexistent output".into()),
    }
    assert_eq!(serde_json::to_value(&s.project).map_err(|error| error.to_string())?, before);
    assert_eq!(s.undo_depth(), depth);
    Ok(())
}

#[test]
fn a_reviewed_script_cannot_bind_a_new_drawing_to_the_old_map() -> Result<(), String> {
    let mut s = new_session(Project::new("Separate maps"));
    s.run("layer.new", &json!({"geometry": "point"}))?;
    let script = r##"layer.new {"geometry":"line","crs":"ENGINEERING"}
layer.color {"layer":"Lines","color":"#A01020FF"}"##;
    let call = Call::command("script.run", json!({"script":script}));
    let scope = Scope::assistant(654603, Arc::new(Live));
    let Outcome::Refused(reason) = s.review(&scope, &call) else {
        return Err("the drawing would be added on a map outside the reviewed plan".into());
    };
    assert!(reason.contains("a map change whose targets cannot be frozen"), "{reason}");
    assert_eq!(s.project.maps.len(), 1);
    assert!(s.map().layer_by_name("Lines").is_none());
    Ok(())
}

/// A direct script with only project edits can run without review. A save before the
/// edits requires approval and makes a late refusal observable on disk.
fn reviewed_calls(script: &str, path: &std::path::Path) -> [(&'static str, Call); 2] {
    let save = json!({"path": path});
    [
        ("script.run", Call::command("script.run", json!({"script": script}))),
        ("Call::script", Call::script(&format!("project.saveAs {save}\n{script}"))),
    ]
}

fn run_reviewed(s: &mut Session, scope: Scope, vehicle: &str, call: &Call) -> Result<(), String> {
    let pending = match s.review(&scope, call) {
        Outcome::NeedsApproval(pending) => pending,
        Outcome::Allowed => return Err(format!("{vehicle} should ask before running")),
        Outcome::Refused(reason) => return Err(format!("{vehicle} was refused: {reason}")),
    };
    s.run_permitted(scope, pending.allow(), call)?;
    Ok(())
}

#[test]
fn a_project_coordinate_system_change_cannot_hide_a_new_map_transition() -> Result<(), String> {
    let mut s = new_session(Project::new("Project CRS transition"));
    s.run("layer.new", &json!({"geometry": "point", "name": "Existing", "crs": "EPSG:3857"}))?;
    assert_eq!(s.project.coordinate_system, None);

    let script = r##"project.coordinateSystem {"crs":"ENGINEERING"}
layer.new {"geometry":"line","name":"B"}
layer.color {"layer":"B","color":"#A01020FF"}"##;
    let scope = Scope::assistant(654605, Arc::new(Live));
    refuse_unresolved_map_transition(&s, &scope, script)
}

#[test]
fn a_later_new_map_transition_is_refused_before_script_approval() -> Result<(), String> {
    let s = new_session(Project::new("Script map transition"));
    assert!(s.map().layers.is_empty());

    let script = r##"layer.new {"geometry":"point","name":"A","crs":"EPSG:3857"}
layer.new {"geometry":"line","name":"B","crs":"ENGINEERING"}
layer.color {"layer":"B","color":"#A01020FF"}"##;
    let scope = Scope::assistant(654606, Arc::new(Live));
    refuse_unresolved_map_transition(&s, &scope, script)
}

#[test]
fn adding_data_before_a_new_map_transition_is_refused_before_script_approval() -> Result<(), String> {
    let scripts = [
        (
            "sample data",
            r##"layer.addSample {"name":"countries"}
layer.new {"geometry":"line","name":"B","crs":"ENGINEERING"}
layer.color {"layer":"B","color":"#A01020FF"}"##,
        ),
        (
            "encoded polyline",
            r##"layer.addEncodedPolyline {"polyline":"_p~iF~ps|U_ulLnnqC","name":"Routes"}
layer.new {"geometry":"line","name":"B","crs":"ENGINEERING"}
layer.color {"layer":"B","color":"#A01020FF"}"##,
        ),
    ];
    for (index, (kind, script)) in scripts.into_iter().enumerate() {
        let s = new_session(Project::new("Script map transition after data"));
        assert!(s.map().layers.is_empty(), "{kind}: expected an initially empty map");
        let scope = Scope::assistant(654609 + index as u64, Arc::new(Live));
        refuse_unresolved_map_transition(&s, &scope, script)?;
    }
    Ok(())
}

#[test]
fn review_does_not_guess_the_map_or_names_after_a_file_read() -> Result<(), String> {
    let s = new_session(Project::new("Unknown imported layers"));
    let scope = Scope::assistant(654613, Arc::new(Live));
    let add = json!({"fileName":"roads.geojson","text":r#"{"type":"Point","coordinates":[0,0]}"#});
    let new = json!({"geometry":"line","name":"Roads"});
    let script = format!("layer.addDataText {add}\nlayer.new {new}");
    let call = Call::command("script.run", json!({"script":script}));
    let Outcome::Refused(reason) = s.review(&scope, &call) else {
        return Err("review guessed the imported layers before reading the file".into());
    };
    assert!(reason.contains("review it separately"), "{reason}");
    assert!(s.map().layers.is_empty());
    Ok(())
}

#[test]
fn review_stops_before_an_unpredictable_layer_destination() -> Result<(), String> {
    let mut s = new_session(Project::new("Unknown map contents"));
    s.run("layer.new", &json!({"geometry":"point","name":"Original"}))?;
    s.run("layer.copy", &json!({"layer":"Original"}))?;
    s.run("layer.remove", &json!({"layer":"Original"}))?;
    assert!(s.map().layers.is_empty());
    let dir = Dir::new("layer-new-unknown");
    let path = dir.0.join("before.rgis");
    let steps = [
        ("layer.paste", json!({})),
        ("service.add", json!({"url":"https://example.invalid/wfs","layer":"places"})),
        ("offline.open", json!({"name":"Downtown"})),
        ("project.open", json!({"path":dir.0.join("another.rgis")})),
    ];
    for (index, (id, params)) in steps.into_iter().enumerate() {
        let script = format!(
            r##"{id} {params}
layer.new {{"geometry":"line","name":"B","crs":"ENGINEERING"}}
layer.color {{"layer":"B","color":"#A01020FF"}}"##
        );
        let scope = Scope::assistant(654620 + index as u64, Arc::new(Live));
        for (vehicle, call) in reviewed_calls(&script, &path) {
            let Outcome::Refused(reason) = s.review(&scope, &call) else {
                return Err(format!("{vehicle} guessed the destination of layer.new after {id}"));
            };
            assert!(reason.contains("review it separately"), "{vehicle} after {id}: {reason}");
            assert!(!path.exists());
            assert!(s.map().layers.is_empty());
        }
    }
    let script = r##"layer.paste {}
layer.new {"geometry":"line","name":"Original"}
layer.color {"layer":"Original","color":"#A01020FF"}"##;
    let call = Call::command("script.run", json!({"script":script}));
    let Outcome::Refused(reason) = s.review(&Scope::assistant(654629, Arc::new(Live)), &call) else {
        return Err("the pasted layer could be colored in place of the new layer".into());
    };
    assert!(reason.contains("review it separately"), "{reason}");
    Ok(())
}

#[test]
fn review_uses_the_expanded_task_steps_before_layer_new() -> Result<(), String> {
    for notebook in [false, true] {
        let mut s = new_session(Project::new("Style then add"));
        s.run("layer.new", &json!({"geometry":"line","name":"Roads"}))?;
        let color = json!({"layer":"Roads","color":"#A01020FF"});
        let step = if notebook {
            s.run("notebook.new", &json!({"name":"Style"}))?;
            s.run("notebook.editCell", &json!({"notebook":"Style","cell":1,"source":format!("layer.color {color}")}))?;
            json!({"title":"Style","command":"notebook.run","params":{"notebook":"Style","cell":1}})
        } else {
            json!({"title":"Style","command":"layer.color","params":color})
        };
        s.run("task.new", &json!({"name":"T","steps":[step]}))?;
        let script = r#"task.run {"task":"T"}
layer.new {"geometry":"line","name":"Fresh"}"#;
        let call = Call::command("script.run", json!({"script":script}));
        run_reviewed(&mut s, Scope::assistant(654640, Arc::new(Live)), "script.run", &call)?;
        let roads = s.map().layer_by_name("Roads").ok_or("missing Roads")?;
        assert_eq!(roads.renderer.base_symbol().fill, Rgba::from_hex("#A01020FF").ok_or("invalid test color")?);
        assert!(s.map().layer_by_name("Fresh").is_some());
    }
    Ok(())
}

/// A cell whose last line fails still counts as run, so its layer may not be there to number the next.
#[test]
fn a_notebook_ending_in_layer_new_requires_separate_review_before_another() -> Result<(), String> {
    let mut s = new_session(Project::new("Notebook then add"));
    let new = json!({"geometry":"line","name":"Roads","fields":[{"name":"a","type":"nope"}]});
    s.run("notebook.new", &json!({"name":"N"}))?;
    s.run("notebook.editCell", &json!({"notebook":"N","cell":1,"source":format!("layer.new {new}")}))?;
    // A script runs a notebook only through a task.
    let step = json!({"title":"Add","command":"notebook.run","params":{"notebook":"N","cell":1}});
    s.run("task.new", &json!({"name":"T","steps":[step]}))?;
    let script = r##"task.run {"task":"T"}
layer.new {"geometry":"line","name":"Roads"}
layer.color {"layer":"Roads (2)","color":"#A01020FF"}"##;
    let call = Call::command("script.run", json!({"script":script}));
    let Outcome::Refused(reason) = s.review(&Scope::assistant(654642, Arc::new(Live)), &call) else {
        return Err("review predicted a name the notebook may not take".into());
    };
    assert!(reason.contains("review it separately"), "{reason}");
    Ok(())
}

#[test]
fn a_paste_inside_a_task_still_requires_separate_review_before_layer_new() -> Result<(), String> {
    let mut s = new_session(Project::new("Paste then add"));
    s.run("layer.new", &json!({"geometry":"line","name":"Roads"}))?;
    s.run("layer.copy", &json!({"layer":"Roads"}))?;
    s.run("task.new", &json!({"name":"T","steps":[{"title":"Paste","command":"layer.paste","params":{}}]}))?;
    let script = r#"task.run {"task":"T"}
layer.new {"geometry":"line","name":"Fresh"}"#;
    let call = Call::command("script.run", json!({"script":script}));
    let Outcome::Refused(reason) = s.review(&Scope::assistant(654641, Arc::new(Live)), &call) else {
        return Err("review lost the paste inside the task".into());
    };
    assert!(reason.contains("review it separately"), "{reason}");
    assert_eq!(s.map().layers.len(), 1);
    Ok(())
}

#[test]
fn reviewed_copy_leaves_the_next_layer_name_available() -> Result<(), String> {
    let mut s = new_session(Project::new("Copy before creating a layer"));
    s.run("layer.new", &json!({"geometry":"line","name":"Roads"}))?;
    let script = r##"layer.copy {"layer":"Roads"}
layer.new {"geometry":"line","name":"Fresh"}
layer.color {"layer":"Fresh","color":"#A01020FF"}"##;
    let scope = Scope::assistant(654630, Arc::new(Live));
    run_reviewed(&mut s, scope, "script.run", &Call::command("script.run", json!({"script":script})))?;
    assert_eq!(s.map().layers.len(), 2);
    let fresh = s.map().layer_by_name("Fresh").ok_or("Fresh is missing")?;
    assert_eq!(fresh.renderer.base_symbol().fill, Rgba::from_hex("#A01020FF").ok_or("invalid test color")?);
    Ok(())
}

#[test]
fn reviewed_implicit_rename_follows_the_just_created_layer() -> Result<(), String> {
    let script = r##"layer.new {"geometry":"line","name":"Fresh"}
layer.rename {"name":"Renamed"}
layer.new {"geometry":"line","name":"Roads"}
layer.color {"layer":"Roads (2)","color":"#A01020FF"}"##;
    let dir = Dir::new("layer-new-active");
    let path = dir.0.join("before.rgis");
    for (vehicle, call) in reviewed_calls(script, &path) {
        let mut s = new_session(Project::new("Rename the active layer"));
        s.run("layer.new", &json!({"geometry":"line","name":"Roads"}))?;
        let roads = s.map().layer_by_name("Roads").ok_or("missing original")?;
        let (id, fill) = (roads.id, roads.renderer.base_symbol().fill);
        run_reviewed(&mut s, Scope::assistant(654631, Arc::new(Live)), vehicle, &call)?;
        let original = s.map().layer_by_name("Roads").ok_or("Roads was renamed")?;
        assert_eq!((original.id, original.renderer.base_symbol().fill), (id, fill), "{vehicle}");
        assert!(s.map().layer_by_name("Fresh").is_none());
        assert!(s.map().layer_by_name("Renamed").is_some());
        let new = s.map().layer_by_name("Roads (2)").ok_or("missing suffixed layer")?;
        assert_eq!(new.renderer.base_symbol().fill, Rgba::from_hex("#A01020FF").ok_or("invalid test color")?);
    }
    Ok(())
}

#[test]
fn review_requires_a_rename_target_after_the_active_layer_may_have_changed() -> Result<(), String> {
    let mut s = new_session(Project::new("Change selection after adding a layer"));
    s.run("layer.new", &json!({"geometry":"line","name":"Roads"}))?;
    let script = r#"layer.new {"geometry":"line","name":"Fresh"}
layer.select {"layer":"Roads"}
layer.rename {"name":"Renamed"}
layer.new {"geometry":"line","name":"Roads"}"#;
    let call = Call::command("script.run", json!({"script":script}));
    let Outcome::Refused(reason) = s.review(&Scope::assistant(654632, Arc::new(Live)), &call) else {
        return Err("review guessed the active layer after a selection change".into());
    };
    assert!(reason.contains("name the layer in layer.rename"), "{reason}");
    assert_eq!(s.map().layers.len(), 1);
    Ok(())
}

#[test]
fn reviewed_script_can_reuse_a_layer_name_after_renaming_the_existing_layer() -> Result<(), String> {
    let script = r##"layer.rename {"layer":"Roads","name":"OldRoads"}
layer.new {"geometry":"line","name":"Roads"}
layer.color {"layer":"Roads","color":"#A01020FF"}"##;

    let dir = Dir::new("layer-new-reuse-renamed-name");
    let path = dir.0.join("before.rgis");
    for (vehicle, call) in reviewed_calls(script, &path) {
        let mut s = new_session(Project::new("Reuse renamed layer name"));
        let old = s.run("layer.new", &json!({"geometry":"line", "name":"Roads", "crs":"EPSG:3857"}))?;
        let old_id = old["layer"].as_u64().ok_or("initial Roads layer has no id")? as u32;
        let old_fill = s.map().layer(old_id).ok_or("initial Roads layer is missing")?.renderer.base_symbol().fill;
        let scope = Scope::assistant(654611, Arc::new(Live));
        run_reviewed(&mut s, scope, vehicle, &call)?;
        assert_eq!(path.exists(), vehicle == "Call::script");

        let renamed = s.map().layer_by_name("OldRoads").ok_or_else(|| format!("{vehicle} did not rename Roads"))?;
        assert_eq!(renamed.id, old_id);
        assert_eq!(renamed.renderer.base_symbol().fill, old_fill, "{vehicle} colored the renamed layer");
        let roads = s.map().layer_by_name("Roads").ok_or_else(|| format!("{vehicle} did not create Roads"))?;
        assert_ne!(roads.id, old_id);
        assert_eq!(roads.renderer.base_symbol().fill, Rgba::from_hex("#A01020FF").ok_or("invalid test color")?);
    }
    Ok(())
}

#[test]
fn reviewed_script_can_change_map_kind_after_removing_its_last_layer() -> Result<(), String> {
    let script = r##"layer.remove {"layer":"Roads"}
layer.new {"geometry":"line","name":"B","crs":"ENGINEERING"}
layer.color {"layer":"B","color":"#A01020FF"}"##;

    let dir = Dir::new("layer-new-empty-map-kind-change");
    let path = dir.0.join("before.rgis");
    for (vehicle, call) in reviewed_calls(script, &path) {
        let mut s = new_session(Project::new("Empty map kind change"));
        s.run("layer.new", &json!({"geometry":"line", "name":"Roads", "crs":"EPSG:3857"}))?;
        let scope = Scope::assistant(654612, Arc::new(Live));
        run_reviewed(&mut s, scope, vehicle, &call)?;
        assert_eq!(path.exists(), vehicle == "Call::script");

        assert_eq!(s.project.maps.len(), 1, "{vehicle} made a second map for an empty map");
        assert_eq!(s.map().projection, rustgis_map::Projection::Engineering);
        assert!(s.map().layer_by_name("Roads").is_none(), "{vehicle} kept the removed layer");
        let layer = s.map().layer_by_name("B").ok_or_else(|| format!("{vehicle} did not add B"))?;
        assert_eq!(layer.dataset.coord_crs(), Crs::Engineering);
        assert_eq!(layer.renderer.base_symbol().fill, Rgba::from_hex("#A01020FF").ok_or("invalid test color")?);
    }
    Ok(())
}

#[test]
fn removing_a_drawing_created_in_the_script_frees_only_an_otherwise_empty_map() -> Result<(), String> {
    let script = r##"layer.new {"geometry":"line","name":"A","crs":"ENGINEERING"}
layer.remove {"layer":"A"}
layer.new {"geometry":"point","name":"B","crs":"EPSG:3857"}
layer.color {"layer":"B","color":"#A01020FF"}"##;
    let mut s = new_session(Project::new("Remove the only drawing"));
    let scope = Scope::assistant(654614, Arc::new(Live));
    run_reviewed(&mut s, scope, "script.run", &Call::command("script.run", json!({"script":script})))?;
    assert_eq!(s.project.maps.len(), 1);
    assert_eq!(s.map().layers.len(), 1);
    assert!(s.map().layer_by_name("B").is_some());
    assert_eq!(s.map().projection, rustgis_map::Projection::WebMercator);

    let mut occupied = new_session(Project::new("Keep another drawing"));
    occupied.run("layer.new", &json!({"geometry":"line","name":"Other","crs":"ENGINEERING"}))?;
    refuse_unresolved_map_transition(&occupied, &Scope::assistant(654615, Arc::new(Live)), script)
}

#[test]
fn reviewed_scripts_keep_same_kind_engineering_layers_on_the_known_map() -> Result<(), String> {
    let script = r##"layer.new {"geometry":"line","name":"A","crs":"ENGINEERING"}
layer.new {"geometry":"line","name":"B","crs":"ENGINEERING"}
layer.color {"layer":"B","color":"#A01020FF"}"##;

    let dir = Dir::new("layer-new-engineering");
    let path = dir.0.join("before.rgis");
    for (vehicle, call) in reviewed_calls(script, &path) {
        let mut s = new_session(Project::new("Engineering layers"));
        let scope = Scope::assistant(654607, Arc::new(Live));
        run_reviewed(&mut s, scope, vehicle, &call)?;
        assert_eq!(path.exists(), vehicle == "Call::script");

        assert_eq!(s.project.maps.len(), 1, "{vehicle} created an unnecessary second map");
        assert_eq!(s.map().projection, rustgis_map::Projection::Engineering);
        assert!(s.map().layer_by_name("A").is_some(), "{vehicle} did not add A");
        let layer = s.map().layer_by_name("B").ok_or_else(|| format!("{vehicle} did not add B"))?;
        assert_eq!(layer.dataset.coord_crs(), Crs::Engineering);
        assert_eq!(layer.renderer.base_symbol().fill, Rgba::from_hex("#A01020FF").ok_or("invalid test color")?);
    }
    Ok(())
}

#[test]
fn a_new_layer_crs_can_override_the_project_system_in_a_reviewed_script() -> Result<(), String> {
    let script = r##"project.coordinateSystem {"crs":"ENGINEERING"}
layer.new {"geometry":"line","name":"B","crs":"EPSG:3857"}
layer.color {"layer":"B","color":"#A01020FF"}"##;

    let dir = Dir::new("layer-new-override");
    let path = dir.0.join("before.rgis");
    for (vehicle, call) in reviewed_calls(script, &path) {
        let mut s = new_session(Project::new("Layer CRS override"));
        let scope = Scope::assistant(654608, Arc::new(Live));
        run_reviewed(&mut s, scope, vehicle, &call)?;
        assert_eq!(path.exists(), vehicle == "Call::script");

        let layer = s.map().layer_by_name("B").ok_or_else(|| format!("{vehicle} did not add B"))?;
        assert_eq!(layer.dataset.coord_crs().epsg(), 3857);
        assert_eq!(s.map().projection, rustgis_map::Projection::WebMercator);
    }
    Ok(())
}

fn refuse_unresolved_map_transition(s: &Session, scope: &Scope, script: &str) -> Result<(), String> {
    let dir = Dir::new("layer-new-refused");
    let path = dir.0.join("before.rgis");
    for (vehicle, call) in reviewed_calls(script, &path) {
        match s.review(scope, &call) {
            Outcome::Refused(reason) => {
                assert!(reason.contains("map change whose targets cannot be frozen"), "{vehicle}: {reason}");
            }
            Outcome::Allowed => return Err(format!("{vehicle} allowed an unresolved map transition")),
            Outcome::NeedsApproval(_) => return Err(format!("{vehicle} asked before resolving the map transition")),
        }
    }
    assert!(!path.exists(), "review must stop the script before the save");
    Ok(())
}
