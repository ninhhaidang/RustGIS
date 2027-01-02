//! Layers made from others keep their credits (#5081): a vector tool's outputs, and those of
//! `cube.reduce`. Each credit is kept as it was given, whatever its text.

use rustgis_data::loss::LossCode;
use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

use crate::common::new_session;

/// A session with polygon layers `Zones` and `Parcels`, which overlap, and a point layer `Wells`.
fn vectors() -> Session {
    use base64::Engine;
    let mut s = new_session(Project::default());
    let square = |x: f64| json!({"type": "Polygon", "coordinates": [[[x, 40.0], [x + 2.0, 40.0], [x + 2.0, 42.0], [x, 42.0], [x, 40.0]]]});
    for (name, geometry) in
        [("Zones", square(10.0)), ("Parcels", square(11.0)), ("Wells", json!({"type": "Point", "coordinates": [11.5, 41.0]}))]
    {
        let text = json!({"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry": geometry}]});
        let data = base64::engine::general_purpose::STANDARD.encode(text.to_string());
        s.run("layer.addDataBytes", &json!({"fileName": format!("{name}.geojson"), "data": data})).unwrap();
    }
    s
}

fn credit(s: &mut Session, layer: &str, credit: &str) {
    s.run("layer.credit", &json!({"layer": layer, "credit": credit})).unwrap();
}

/// The credit shown for the layer `name`.
fn shown(s: &Session, name: &str) -> Option<String> {
    s.map().layer_by_name(name).unwrap_or_else(|| panic!("no {name}")).credit_shown().map(str::to_string)
}

/// The credits of the layer `name`, each as it was given.
fn each(s: &Session, name: &str) -> Vec<String> {
    let l = s.map().layer_by_name(name).unwrap_or_else(|| panic!("no {name}"));
    l.credits_shown().into_iter().map(str::to_string).collect()
}

fn intersect(s: &mut Session, input: &str, overlay: &str, output: &str) {
    let params = json!({"input": input, "overlay": overlay, "output": output});
    s.run("gp.run", &json!({"tool": "intersect", "params": params})).unwrap();
}

#[test]
fn a_tools_output_keeps_the_credits_of_its_inputs() {
    let mut s = vectors();
    intersect(&mut s, "Zones", "Parcels", "None");
    assert_eq!(s.map().layer_by_name("None").unwrap().credit, None);
    credit(&mut s, "Zones", "Survey Office");
    credit(&mut s, "Wells", "Water Board");
    // One input's, the other having none; a layer that isn't an input gives nothing.
    intersect(&mut s, "Zones", "Parcels", "One");
    assert_eq!(shown(&s, "One").as_deref(), Some("Survey Office"));
    // Both, in the parameters' order, then each once in what is made from that.
    credit(&mut s, "Parcels", "Land Registry");
    intersect(&mut s, "Zones", "Parcels", "Both");
    assert_eq!(shown(&s, "Both").as_deref(), Some("Survey Office | Land Registry"));
    intersect(&mut s, "Both", "Parcels", "Again");
    assert_eq!(each(&s, "Again"), ["Survey Office", "Land Registry"]);
    assert_eq!(shown(&s, "Again").as_deref(), Some("Survey Office | Land Registry"));
    // The inputs keep their own, one set to show none gives none, and Undo takes both away.
    assert_eq!(shown(&s, "Zones").as_deref(), Some("Survey Office"));
    credit(&mut s, "Zones", "");
    intersect(&mut s, "Wells", "Zones", "Shut");
    assert_eq!(shown(&s, "Shut").as_deref(), Some("Water Board"));
    s.run("edit.undo", &json!({})).unwrap();
    assert!(s.map().layer_by_name("Shut").is_none());
}

/// Generate Tessellation reads its input over that layer's area only: over the world or the map's
/// extent, the layer named gives no credit.
#[test]
fn a_tessellation_has_the_credit_of_the_layer_it_covers_only() {
    let mut s = vectors();
    credit(&mut s, "Zones", "Survey Office");
    for (area, credited) in
        [(Some("World"), None), (None, None), (Some("Input Layer"), Some("Survey Office")), (Some(" input layer "), Some("Survey Office"))]
    {
        let output = format!("Cells{}", s.map().layers.len());
        let mut params = json!({"input": "Zones", "resolution": 2, "output": output});
        if let Some(area) = area {
            params["area"] = json!(area);
        }
        s.run("gp.run", &json!({"tool": "a5Grid", "params": params})).unwrap();
        assert_eq!(shown(&s, &output).as_deref(), credited, "{area:?}");
    }
}

/// An input of one layer whose name has a `;` is that layer, not those its parts name.
#[test]
fn a_layer_named_with_a_semicolon_gives_its_own_credit() {
    let mut s = vectors();
    for (name, renamed, credited) in
        [("Zones", "Zones;Wells", "Survey Office"), ("Wells", "Zones", "Water Board"), ("Parcels", "Wells", "Registry")]
    {
        credit(&mut s, name, credited);
        let id = s.map().layer_by_name(name).unwrap().id;
        s.map_mut().layer_mut(id).unwrap().name = renamed.into();
    }
    s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "Zones;Wells", "distance": 10, "output": "Near"}})).unwrap();
    assert_eq!(shown(&s, "Near").as_deref(), Some("Survey Office"));
}

/// One run off the window, as the desktop app runs it, lands with the credits too.
#[test]
fn a_tool_finished_in_the_background_keeps_them_too() {
    let mut s = vectors();
    credit(&mut s, "Zones", "Survey Office");
    let p = json!({"input": "Zones", "overlay": "Parcels", "output": "Both"});
    let run = rustgis_engine::cmd::gp::tool_start(&mut s, "intersect", &p).unwrap();
    let id = run.id;
    // Those it started with: an input can be gone by the time it lands.
    s.run("layer.remove", &json!({"layer": "Zones"})).unwrap();
    let done = run.run(&Default::default());
    rustgis_engine::cmd::gp::tool_complete(&mut s, id, done).unwrap();
    s.run("gp.finish", &json!({"id": id})).unwrap();
    assert_eq!(shown(&s, "Both").as_deref(), Some("Survey Office"));
}

/// Runs `command` as the assistant does once the user has allowed the plan it was shown.
fn allowed(s: &mut Session, command: &str, p: Value) {
    use rustgis_engine::policy::{Call, Effects, Outcome, Revocation, Scope};
    struct Live;
    impl Revocation for Live {
        fn allows(&self, _: Effects) -> bool {
            true
        }
    }
    let scope = Scope::assistant(5081, std::sync::Arc::new(Live));
    let call = Call::command(command, p);
    let Outcome::NeedsApproval(plan) = s.review(&scope, &call) else { panic!("{command} should ask") };
    s.run_permitted(scope, plan.allow(), &call).unwrap();
}

/// A model's and a script's steps read what earlier ones made, whoever runs them.
#[test]
fn a_models_and_a_scripts_last_output_keeps_the_first_inputs_credit() {
    let graph = json!({"nodes": [
        {"id": "in", "kind": "input", "layer": "Zones"},
        {"id": "buf", "kind": "tool", "tool": "buffer", "params": {"distance": 1}},
        {"id": "one", "kind": "tool", "tool": "dissolve"},
        {"id": "out", "kind": "output", "name": "Made"}
    ], "edges": [
        {"from": "in", "fromPort": "out", "to": "buf", "toPort": "input"},
        {"from": "buf", "fromPort": "out", "to": "one", "toPort": "input"},
        {"from": "one", "fromPort": "out", "to": "out", "toPort": "in"}
    ]});
    let script = "gp.run {\"tool\": \"buffer\", \"params\": {\"input\": \"Zones\", \"distance\": 1, \"output\": \"Step\"}}\n\
        gp.run {\"tool\": \"dissolve\", \"params\": {\"input\": \"Step\", \"output\": \"Made\"}}";
    for (command, p) in [("model.run", json!({"name": "Pipe"})), ("script.run", json!({"script": script}))] {
        for asks in [false, true] {
            let mut s = vectors();
            credit(&mut s, "Zones", "Survey Office");
            credit(&mut s, "Parcels", "Land Registry");
            s.run("model.new", &json!({"name": "Pipe", "graph": graph})).unwrap();
            if asks {
                allowed(&mut s, command, p.clone());
            } else {
                s.run(command, &p).unwrap();
            }
            assert_eq!(shown(&s, "Made").as_deref(), Some("Survey Office"), "{command}, asking: {asks}");
        }
    }
}

/// Inputs and output shown together name each source once in the map's credits.
#[test]
fn the_credit_line_doesnt_repeat_what_an_output_joins() {
    let mut s = vectors();
    credit(&mut s, "Zones", "Survey Office");
    credit(&mut s, "Parcels", "Land Registry");
    intersect(&mut s, "Zones", "Parcels", "Both");
    let on_the_map = |s: &Session| {
        let mut credits = rustgis_engine::render::map_credits(s.map(), None).credits;
        credits.sort();
        credits
    };
    assert_eq!(on_the_map(&s), ["Land Registry", "Survey Office"]);
    // From the output alone, too.
    for l in s.map_mut().layers.iter_mut().filter(|l| l.name != "Both") {
        l.visible = false;
    }
    assert_eq!(on_the_map(&s), ["Land Registry", "Survey Office"]);
}

/// A session with a small raster layer a year from 2020, each whose file has its credit of `credits`.
fn years(credits: &[Option<&str>]) -> (Session, Vec<String>) {
    let mut s = new_session(Project::default());
    let gt = GeoTransform { origin_x: 10.0, origin_y: 42.0, pixel_width: 1.0, pixel_height: -1.0 };
    let names: Vec<String> = (0..credits.len()).map(|i| format!("ndvi_{}-01-01", 2020 + i)).collect();
    for (i, (name, credit)) in names.iter().zip(credits).enumerate() {
        let mut r = Raster::new(name.as_str(), 2, 2, vec![vec![i as f32; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        r.copyright = credit.map(str::to_string);
        let bytes = geotiff::write(&r, 0).unwrap();
        rustgis_engine::cmd::raster::add_raster(&mut s, name, rustgis_map::RasterLayer::from_bytes(r, format!("{name}.tif"), bytes))
            .unwrap();
    }
    (s, names)
}

#[test]
fn a_cubes_outputs_keep_the_credits_of_the_layers_read() {
    let (mut s, names) = years(&[Some("Agency A"), None, Some("Agency B"), Some("Agency A")]);
    // Its own credit counts over its file's.
    credit(&mut s, &names[3], "Agency C");
    let made = |s: &mut Session, command: &str, p: Value| -> Vec<Option<String>> {
        let out = s.run(command, &p).unwrap_or_else(|e| panic!("{p}: {e}"));
        let ids = out["layers"].as_array().unwrap().iter().map(|id| id.as_u64().unwrap() as u32);
        ids.map(|id| {
            let l = s.map().layer(id).unwrap();
            // In the GeoTIFF the project keeps, not only on the layer.
            let bytes = l.raster.as_ref().unwrap().embedded.clone().unwrap();
            let kept = geotiff::read(std::io::Cursor::new(bytes.to_vec()), "kept").unwrap().copyright;
            assert_eq!(kept.as_deref(), l.credit_shown());
            assert_eq!(kept.as_deref().map(|k| k.split(" | ").collect::<Vec<_>>()).unwrap_or_default(), l.credits_shown());
            kept
        })
        .collect()
    };
    let all = Some("Agency A | Agency B | Agency C".to_string());
    assert_eq!(made(&mut s, "cube.reduce", json!({"layers": names, "stat": "mean"})), [all]);
    // Set back to the file's, they are still three.
    let id = s.map().layers.iter().find(|l| l.credits_shown().len() == 3).unwrap().id;
    s.run("layer.credit", &json!({"layer": id, "credit": null})).unwrap();
    assert_eq!(s.map().layer(id).unwrap().credits_shown(), ["Agency A", "Agency B", "Agency C"]);
    // Only the layers of the period asked for.
    let early = json!({"layers": names, "stat": "mean", "start": "2020", "end": "2021"});
    assert_eq!(made(&mut s, "cube.reduce", early), [Some("Agency A".to_string())]);
    // Each year's names those of its own dates.
    let yearly = [Some("Agency A".to_string()), None, Some("Agency B".to_string()), Some("Agency C".to_string())];
    assert_eq!(made(&mut s, "cube.reduce", json!({"layers": names, "stat": "mean", "by": "year"})), yearly);
    let backwards: Vec<&String> = names.iter().rev().collect();
    assert_eq!(made(&mut s, "cube.reduce", json!({"layers": backwards, "stat": "mean", "by": "year"})), yearly);
    // One a TIFF tag can't hold whole is on the layer too, so the project opens again with it.
    let (mut s, names) = years(&[None, None]);
    credit(&mut s, &names[1], "© Fundação IBGE");
    let mark = s.notice_mark();
    let out = s.run("cube.reduce", &json!({"layers": names, "stat": "mean"})).unwrap();
    // Which is said, once a run however many outputs it has.
    let said = |s: &Session, mark| {
        let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.to_string()).filter(|t| t.contains("Copyright")).collect();
        notices
    };
    let [notice] = &said(&s, mark)[..] else { panic!("{:?}", said(&s, mark)) };
    assert_eq!(s.losses_given(), &[(LossCode::ChangedEncoding, 1)]);
    assert!(notice.contains("1 © or ® as (c) or (R), 2 characters as ?"), "{notice}");
    let mark = s.notice_mark();
    credit(&mut s, &names[0], "Fundação");
    s.run("cube.reduce", &json!({"layers": names, "stat": "mean", "by": "year"})).unwrap();
    assert!(matches!(&said(&s, mark)[..], [one] if one.contains(" and 1 more: ")), "{:?}", said(&s, mark));
    credit(&mut s, &names[0], "Agency A");
    credit(&mut s, &names[1], "Agency B");
    let mark = s.notice_mark();
    s.run("cube.reduce", &json!({"layers": names, "stat": "mean"})).unwrap();
    assert_eq!(said(&s, mark), [""; 0]);
    // One for each of the two runs said, and none for this one.
    assert_eq!(s.losses_given(), &[(LossCode::ChangedEncoding, 2)]);
    let id = out["layers"][0].as_u64().unwrap() as u32;
    let saved = serde_json::to_string(&s.project).unwrap();
    let mut again = new_session(Project::default());
    again.run("project.openText", &json!({"text": saved})).unwrap();
    assert_eq!(again.map().layer(id).unwrap().credit_shown(), Some("© Fundação IBGE"));
    let (mut s, names) = years(&[None, None]);
    assert_eq!(made(&mut s, "cube.reduce", json!({"layers": names, "stat": "mean"})), [None]);
}

/// A credit is its text, a bar in it or at its end too: `layer.credit` gives it back as typed, the
/// map and a publication's Sources show it whole, and a layer made from it has it as one credit.
#[test]
fn a_credit_with_a_bar_is_one_credit_everywhere() {
    use rustgis_map::layout::ElementKind;
    let mut s = vectors();
    for typed in ["Survey | Registry", "Survey |"] {
        let out = s.run("layer.credit", &json!({"layer": "Zones", "credit": typed})).unwrap();
        assert_eq!(out["credit"], typed);
        assert_eq!(shown(&s, "Zones").as_deref(), Some(typed));
        assert_eq!(each(&s, "Zones"), [typed]);
    }
    credit(&mut s, "Zones", "Survey | Registry");
    credit(&mut s, "Parcels", "Registry");
    credit(&mut s, "Wells", "|");
    for attribution in ["Survey |", "Registry | Atlas"] {
        let url = "https://example.com/{z}/{x}/{y}.png";
        let mut tiles = rustgis_map::tiles::TileLayer::new(attribution, rustgis_map::tiles::TileKind::Raster, url);
        tiles.attribution = attribution.into();
        s.map_mut().tiles.push(tiles);
    }
    let expected = ["Registry", "Registry | Atlas", "Survey |", "Survey | Registry", "|"];
    let on_the_map = |s: &Session| {
        let said = rustgis_engine::render::map_credits(s.map(), None);
        assert!(said.uncredited_layers.is_empty(), "{:?}", said.uncredited_layers);
        let mut credits = said.credits;
        credits.sort();
        credits
    };
    assert_eq!(on_the_map(&s), expected);
    // What is made of the two names each as it is, and adds nothing to the line beside them.
    intersect(&mut s, "Zones", "Parcels", "Both");
    assert_eq!(shown(&s, "Both").as_deref(), Some("Survey | Registry | Registry"));
    assert_eq!(each(&s, "Both"), ["Survey | Registry", "Registry"]);
    assert_eq!(on_the_map(&s), expected);
    s.run("layout.publication", &json!({"profile": "a4-portrait", "extent": [10.0, 40.0, 13.0, 42.0]})).unwrap();
    let layout = s.project.layouts.last().unwrap();
    let sources = layout.elements.iter().find(|e| e.name == "Sources").map(|e| &e.kind);
    let Some(ElementKind::Text { text, .. }) = sources else { panic!("no Sources") };
    let mut lines: Vec<&str> = text.lines().collect();
    lines.sort_unstable();
    assert_eq!(lines, expected);
}

/// Which credits a layer's text joins is saved beside it. One set later, or changed where that isn't
/// known, is one credit, the same text included.
#[test]
fn the_credits_joined_are_saved_and_end_with_another_credit() {
    let mut s = vectors();
    credit(&mut s, "Zones", "Survey | Registry");
    credit(&mut s, "Parcels", "Atlas");
    intersect(&mut s, "Zones", "Parcels", "Both");
    let joined = "Survey | Registry | Atlas";
    let saved = serde_json::to_string(&s.project).unwrap();
    let mut again = new_session(Project::from_json(&saved).unwrap());
    assert_eq!(each(&again, "Both"), ["Survey | Registry", "Atlas"]);
    assert_eq!(shown(&again, "Both").as_deref(), Some(joined));
    // An older RustGIS drops the list as it saves, and keeps the text.
    let mut older: Value = serde_json::from_str(&saved).unwrap();
    for l in older["maps"][0]["layers"].as_array_mut().unwrap() {
        l.as_object_mut().unwrap().remove("credit_sources");
    }
    assert_eq!(each(&new_session(Project::from_json(&older.to_string()).unwrap()), "Both"), [joined]);
    let id = again.map().layer_by_name("Both").unwrap().id;
    again.map_mut().layer_mut(id).unwrap().credit = Some("Changed".into());
    assert_eq!(each(&again, "Both"), ["Changed"]);
    credit(&mut s, "Both", joined);
    assert_eq!(each(&s, "Both"), [joined]);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(each(&s, "Both"), ["Survey | Registry", "Atlas"]);
    // Nor does a layer file's list outlive the credit it is added with.
    let path = std::env::temp_dir().join(format!("rustgis-5081-{}.rgislyr", std::process::id()));
    let path = path.to_str().unwrap();
    s.run("layer.save", &json!({"layer": "Both", "path": path})).unwrap();
    let added = s.run("layer.addData", &json!({"path": path, "credit": joined}));
    let _ = std::fs::remove_file(path);
    added.unwrap();
    let last = s.map().layers.iter().max_by_key(|l| l.id).unwrap();
    assert_eq!((last.name.as_str(), last.credits_shown()), ("Both (2)", vec![joined]));
}

/// Set back to its file's credit, a summary shows what the Copyright tag holds at once, not only once
/// the project is opened again.
#[test]
fn a_summary_set_back_to_its_files_credit_shows_the_tags_text() {
    let (mut s, names) = years(&[None, None]);
    credit(&mut s, &names[0], "© Fundação IBGE");
    credit(&mut s, &names[1], "Agency B");
    let out = s.run("cube.reduce", &json!({"layers": names, "stat": "mean"})).unwrap();
    let id = out["layers"][0].as_u64().unwrap() as u32;
    let credits = |s: &Session| s.map().layer(id).unwrap().credits_shown().into_iter().map(str::to_string).collect::<Vec<_>>();
    assert_eq!(credits(&s), ["© Fundação IBGE", "Agency B"]);
    let tag = "(c) Funda??o IBGE | Agency B";
    assert_eq!(s.run("layer.credit", &json!({"layer": id, "credit": null})).unwrap()["credit"], tag);
    assert_eq!(credits(&s), [tag]);
    let saved = serde_json::to_string(&s.project).unwrap();
    let mut again = new_session(Project::default());
    again.run("project.openText", &json!({"text": saved})).unwrap();
    assert_eq!(credits(&again), [tag]);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(credits(&s), ["© Fundação IBGE", "Agency B"]);
}

/// Set back to its file's credit, a tool's output, whose layer has none, holds no list of those it was
/// made from: the project no longer asks for what reads one.
#[test]
fn an_output_set_back_to_its_files_credit_holds_no_list() {
    let mut s = vectors();
    credit(&mut s, "Zones", "Survey");
    credit(&mut s, "Parcels", "Atlas");
    intersect(&mut s, "Zones", "Parcels", "Both");
    let asks = |s: &Session| {
        let saved = serde_json::to_value(&s.project).unwrap();
        saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layer-credit-sources")))
    };
    assert!(asks(&s));
    s.run("layer.credit", &json!({"layer": "Both", "credit": null})).unwrap();
    assert_eq!((shown(&s, "Both"), asks(&s)), (None, false));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!((each(&s, "Both"), asks(&s)), (vec!["Survey".to_string(), "Atlas".to_string()], true));
    // Nor does a raster whose pixels, and so its file's credit, aren't in memory.
    let (mut s, names) = years(&[None, None]);
    credit(&mut s, &names[0], "Survey");
    credit(&mut s, &names[1], "Atlas");
    let out = s.run("cube.reduce", &json!({"layers": names, "stat": "mean"})).unwrap();
    let id = out["layers"][0].as_u64().unwrap() as u32;
    s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().data = None;
    s.run("layer.credit", &json!({"layer": id, "credit": null})).unwrap();
    assert!(s.map().layer(id).unwrap().credit_sources.is_empty());
}

/// Outside what #5081 names: a trend's rasters have no credit yet, rather than one not followed
/// through every route.
#[test]
fn a_trend_gives_no_credit() {
    let (mut s, names) = years(&[Some("Agency A"), Some("Agency B"), Some("Agency A"), None]);
    let out = s.run("cube.trend", &json!({"layers": names})).unwrap();
    for id in out["layers"].as_array().unwrap() {
        assert_eq!(s.map().layer(id.as_u64().unwrap() as u32).unwrap().credit_shown(), None);
    }
}
