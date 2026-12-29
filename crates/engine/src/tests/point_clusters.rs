//! A point layer drawn as clusters (#882 piece 8c): `layer.aggregation`'s `cluster` shape, how it
//! is saved, and what requires `point-clusters`.

use super::*;
use rustgis_map::Rgba;
use rustgis_map::effects::Cluster;

fn cluster(s: &Session, name: &str) -> Option<Cluster> {
    s.map().layer_by_name(name).and_then(|l| l.aggregation.as_ref()).and_then(|a| a.cluster.clone())
}

fn requires(s: &Session) -> Option<serde_json::Value> {
    serde_json::to_value(&s.project).unwrap().get("requires").cloned()
}

#[test]
fn a_point_layer_draws_as_clusters() {
    let mut s = world();
    // QGIS's defaults: 3 mm apart, a 4 mm circle in its points' colour, the number in white.
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "cluster"})).unwrap();
    assert_eq!(cluster(&s, "Cities"), Some(Cluster::default()));
    assert_eq!(requires(&s), Some(json!(["point-clusters"])));
    // Each key changes only itself.
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "cluster", "distance": 20, "fill": "#2850C8"})).unwrap();
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "cluster", "symbolSize": 16, "outline": "#FFFFFF", "count": "#000000"}))
        .unwrap();
    let c = cluster(&s, "Cities").unwrap();
    assert_eq!((c.distance, c.size), (20.0, 16.0));
    assert_eq!((c.fill, c.outline, c.count), (Some(Rgba::rgb(0x28, 0x50, 0xC8)), Rgba::rgb(255, 255, 255), Some(Rgba::rgb(0, 0, 0))));
    // No number, then the default one again; a null fill is the points' own colour again.
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "cluster", "count": false, "fill": null})).unwrap();
    assert_eq!((cluster(&s, "Cities").unwrap().count, cluster(&s, "Cities").unwrap().fill), (None, None));
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "cluster", "count": true})).unwrap();
    assert_eq!(cluster(&s, "Cities").unwrap().count, Cluster::default().count);
    // Refused, changing nothing.
    let before = cluster(&s, "Cities");
    for (bad, says) in [
        (json!({"distance": 0}), "distance is 1 to 200 points"),
        (json!({"distance": 500}), "distance is 1 to 200 points"),
        (json!({"distance": "near"}), "distance is a number"),
        (json!({"symbolSize": 2}), "symbolSize is 4 to 100 points"),
        (json!({"fill": "blue"}), "fill must be #RRGGBB"),
        (json!({"outline": 3}), "outline must be #RRGGBB"),
        (json!({"count": "yes"}), "count is a colour"),
        (json!({"radius": 20}), "radius is for another shape: clusters don't take it"),
        (json!({"size": 20}), "size is for another shape: clusters don't take it"),
    ] {
        let mut p = bad.clone();
        p["layer"] = json!("Cities");
        p["shape"] = json!("cluster");
        let err = s.run("layer.aggregation", &p).unwrap_err().to_string();
        assert!(err.contains(says), "{bad}: {err}");
        assert_eq!(cluster(&s, "Cities"), before, "{bad}");
    }
    // Other shapes don't take its keys.
    for shape in ["hexagon", "heatmap", "none"] {
        let err = s.run("layer.aggregation", &json!({"layer": "Cities", "shape": shape, "distance": 9})).unwrap_err().to_string();
        assert!(err.contains("distance is for another shape"), "{shape}: {err}");
    }
    // Only point layers.
    let err = s.run("layer.aggregation", &json!({"layer": "Countries", "shape": "cluster"})).unwrap_err().to_string();
    assert!(err.contains("point layers"), "{err}");
    // Saved, it reads back.
    let saved = serde_json::to_value(&s.project).unwrap();
    let read = Project::from_json(&saved.to_string()).unwrap();
    let layer = read.maps[0].layers.iter().find(|l| l.name == "Cities").unwrap();
    assert_eq!(layer.aggregation.as_ref().and_then(|a| a.cluster.clone()), cluster(&s, "Cities"));
    // A heat map or bins in its place keep no cluster, nor require it; undo brings it back.
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "heatmap"})).unwrap();
    assert!(cluster(&s, "Cities").is_none());
    assert_eq!(requires(&s), Some(json!(["heat-map"])));
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "square", "size": 30})).unwrap();
    assert!(cluster(&s, "Cities").is_none() && requires(&s).is_none());
    s.run("edit.undo", &json!({})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(cluster(&s, "Cities"), before, "undoes");
}

#[test]
fn a_files_clusters_read_back() {
    // The fixture (`point_clusters.rgis`) reads back as saved, saying nothing.
    let mut fixture = Project::from_json(include_str!("../../../../schema/fixtures/point_clusters.rgis")).unwrap();
    assert!(fixture.take_read_notices(&crate::project::ALL_PARTS).is_empty());
    let c = fixture.maps[0].layers[0].aggregation.as_ref().and_then(|a| a.cluster.clone()).unwrap();
    assert_eq!((c.distance, c.size, c.fill), (12.0, 14.0, Some(Rgba::rgb(40, 90, 200))));
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["point-clusters"]));
    // A cluster saved by hand out of range draws within it.
    let wide = Cluster { distance: 1e9, size: f64::NAN, ..c };
    assert_eq!(wide.drawn(), (200.0, Cluster::default().size));
}

#[test]
fn saved_clusters_are_required_by_name() {
    let s = world();
    let required = |command: &str, params: serde_json::Value| {
        let mut project = s.project.clone();
        project.tasks =
            vec![serde_json::from_value(json!({"name": "T", "steps": [{"title": "T", "command": command, "params": params}]})).unwrap()];
        serde_json::to_value(&project).unwrap().get("requires").cloned()
    };
    assert_eq!(required("layer.aggregation", json!({"layer": "Cities", "shape": "cluster"})), Some(json!(["point-clusters"])));
    let script = json!({"script": "layer.aggregation {\"layer\": \"Cities\", \"shape\": \"cluster\", \"distance\": 30}"});
    assert_eq!(required("script.run", script), Some(json!(["point-clusters"])));
    let mut clustered = world();
    clustered.run("layer.aggregation", &json!({"layer": "Cities", "shape": "cluster"})).unwrap();
    let text = serde_json::to_string(&clustered.project).unwrap();
    assert_eq!(required("map.import", json!({"text": text})), Some(json!(["point-clusters"])));
}

/// Clusters draw the points alone with what they carry: a diagram or sizes by a field don't say
/// they are hidden, as they do under bins.
#[test]
fn clusters_say_nothing_of_diagrams_or_sizes() {
    let mut s = world();
    s.run("layer.diagram", &json!({"layer": "Cities", "kind": "pie", "fields": ["pop_max"]})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "cluster"})).unwrap();
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(!said.iter().any(|t| t.contains("doesn't show")), "{said:?}");
    let mark = s.notice_mark();
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "hexagon"})).unwrap();
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("diagram doesn't show")), "{said:?}");
}

/// A QGIS style with a renderer of its own takes a clustered layer's clusters away, as in QGIS,
/// where the cluster renderer is the layer's renderer: said.
#[test]
fn a_qgis_renderer_replaces_the_clusters_said() {
    let mut s = world();
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "cluster"})).unwrap();
    let qml = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated/qml/renderer-singleSymbol.qml"),
    )
    .unwrap();
    let r = s.run("style.importQgis", &json!({"layer": "Cities", "text": qml})).unwrap();
    assert_eq!(s.map().layer_by_name("Cities").unwrap().aggregation, None, "{r}");
    assert!(r["notes"].to_string().contains("the layer's point clusters, which its renderer takes the place of"), "{r}");
    // A heat map style takes their place too, keeping none of their settings: said.
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "cluster"})).unwrap();
    let heat = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../map/testdata/qgis/generated/qml/renderer-heatmapRenderer-weight-field-faded.qml"),
    )
    .unwrap();
    let r = s.run("style.importQgis", &json!({"layer": "Cities", "text": heat})).unwrap();
    let a = s.map().layer_by_name("Cities").unwrap().aggregation.clone().unwrap();
    assert!(a.heat.is_some() && a.cluster.is_none(), "{r}");
    assert!(r["notes"].to_string().contains("which the style's heat map takes the place of"), "{r}");
}

/// A click on a cluster's circle selects all its points, a rectangle reaching it too; a click on
/// a point alone selects it alone.
#[test]
fn a_click_on_a_cluster_selects_its_points() {
    let mut s = world();
    let geojson = r#"{"type":"FeatureCollection","features":[
        {"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[10.0,0.0]}},
        {"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[10.05,0.0]}},
        {"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[40.0,0.0]}}]}"#;
    s.run("layer.addDataText", &json!({"fileName": "wells.geojson", "text": geojson})).unwrap();
    s.run("layer.aggregation", &json!({"layer": "wells", "shape": "cluster"})).unwrap();
    let selected = |s: &Session| s.map().layer_by_name("wells").unwrap().selection.clone();
    let r = s.run("select.atPoint", &json!({"lon": 10.025, "lat": 0.0})).unwrap();
    assert_eq!(r["rows"], json!([0, 1]), "{r}");
    assert_eq!(selected(&s), vec![0, 1]);
    let r = s.run("select.atPoint", &json!({"lon": 40.0, "lat": 0.0})).unwrap();
    assert_eq!((r["row"].clone(), r.get("rows")), (json!(2), None), "{r}");
    assert_eq!(selected(&s), vec![2]);
    s.run("select.byRect", &json!({"minLon": 9.9, "minLat": -0.5, "maxLon": 10.2, "maxLat": 0.5})).unwrap();
    assert_eq!(selected(&s), vec![0, 1]);
}

/// Clusters edited by hand out of range open drawing, their distance and size held to their
/// ranges, and say so; in range, nothing is said.
#[test]
fn hand_edited_clusters_out_of_range_are_said_on_open() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!("../../../../schema/fixtures/point_clusters.rgis")).unwrap();
    let said = |text: &serde_json::Value| -> Vec<String> {
        let mut p = Project::from_json(&text.to_string()).unwrap();
        p.take_read_notices(&crate::project::ALL_PARTS).into_iter().map(|n| format!("{:?}: {}", n.loss, n.text.english())).collect()
    };
    assert!(!said(&fixture).iter().any(|t| t.contains("clusters' distance")));
    let mut text = fixture.clone();
    let layer = text["maps"][0]["layers"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|l| l["aggregation"]["cluster"].is_object())
        .expect("a clustered layer in the fixture");
    layer["aggregation"]["cluster"]["distance"] = json!(5000.0);
    let said = said(&text);
    // A loss, coded as one, for --strict, Python and MCP.
    assert!(
        said.iter().any(|t| t.starts_with("Some(ChangedRepaired)") && t.contains("clusters' distance or symbol size is out of range")),
        "{said:?}"
    );
}

/// Classes kept switched off (#882 piece 8c, a QGIS style's unticked classes under its cluster
/// renderer) read back as saved and are required by name, so an older reader refuses the project
/// rather than grouping them and saving it without them. A layer with none requires nothing more.
#[test]
fn classes_switched_off_read_back_and_are_required() {
    let text = include_str!("../../../../schema/fixtures/classes_switched_off.rgis");
    let mut fixture = Project::from_json(text).unwrap();
    assert!(fixture.take_read_notices(&crate::project::ALL_PARTS).is_empty());
    let layer = &fixture.maps[0].layers[0];
    let styler = layer.styler(None);
    assert_eq!((0..3).map(|r| styler.switched_off(r)).collect::<Vec<_>>(), [false, true, false]);
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["point-clusters", "classes-switched-off"]));
    // A saved style keeping them requires it too: an older reader would apply it with them grouped.
    let renderer = fixture.maps[0].layers[0].renderer.clone();
    fixture.maps[0].layers[0].renderer.clear_off();
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["point-clusters"]));
    let labels = fixture.maps[0].layers[0].labels.clone();
    let style = crate::project::StyleItem {
        name: "Off".into(),
        geometry: rustgis_data::GeometryType::Point,
        renderer,
        labels,
        transparency: 0.0,
        stroke_repairs: Default::default(),
        levels_unread: Default::default(),
    };
    fixture.styles.push(style);
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["point-clusters", "classes-switched-off"]));
}

/// Fills in levels and an outline level (#882 piece 16b) read back as saved and are required by
/// name, so an older reader refuses the project rather than drawing them feature by feature and
/// saving it without them. Taken off, the project requires nothing more.
#[test]
fn fill_levels_read_back_and_are_required() {
    let text = include_str!("../../../../schema/fixtures/fill_levels.rgis");
    let mut fixture = Project::from_json(text).unwrap();
    assert!(fixture.take_read_notices(&crate::project::ALL_PARTS).is_empty());
    let layer = &fixture.maps[0].layers[0];
    assert!(layer.stroke_levels && layer.draws_fill_levels());
    assert_eq!(layer.fill_layers.iter().enumerate().map(|(i, f)| f.level_at(i)).collect::<Vec<_>>(), [0, 2]);
    assert_eq!(layer.fill_outline_level, Some(1));
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!([crate::project::FILL_LEVELS]));
    let layer = &mut fixture.maps[0].layers[0];
    layer.fill_outline_level = None;
    layer.fill_layers[1].level = None;
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(null));
    // A hand-edited level out of range keeps its fill, held within range, and is said once by
    // the command that read it, naming the layer; one in range says nothing. Taking the project's
    // styles keeps the renderers, not the layer's own fills: nothing said.
    let path = std::env::temp_dir().join(format!("rustgis-fill-levels-{}.rgis", std::process::id()));
    for (level, said) in [("300", true), ("2", false)] {
        std::fs::write(&path, text.replace(r#""level":2"#, &format!(r#""level":{level}"#))).unwrap();
        for (id, params, said) in [
            ("project.open", json!({"path": path.display().to_string()}), said),
            ("style.import", json!({"path": path.display().to_string()}), false),
        ] {
            let mut s = Session::new(Project::default());
            let mark = s.notice_mark();
            s.run(id, &params).unwrap();
            let levels: Vec<_> = s
                .notices_since(mark)
                .iter()
                .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedLevels))
                .map(|n| n.text.clone())
                .collect();
            assert_eq!(levels.len(), usize::from(said), "{id}: {levels:?}");
            assert!(levels.iter().all(|t| t.starts_with("1 fill or outline level(s) in 'parcels' ")), "{id}: {levels:?}");
            if id == "project.open" && said {
                assert_eq!(s.project.maps[0].layers[0].fill_layers[1].level, Some(255));
            }
        }
    }
    let _ = std::fs::remove_file(&path);
    // Read outside a command, by a peer or a recovery: said too, once; nothing for one in range.
    for (level, said) in [("300", true), ("2", false)] {
        let edited = text.replace(r#""level":2"#, &format!(r#""level":{level}"#));
        let levels = |s: &Session, mark| {
            s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedLevels)).count()
        };
        let mut s = Session::new(Project::default());
        let mark = s.notice_mark();
        s.open_peer_text(crate::peer::Peer::Embedder, &edited).unwrap();
        assert_eq!(levels(&s, mark), usize::from(said), "peer, level {level}");
        #[cfg(not(target_arch = "wasm32"))]
        {
            let s = crate::cmd::project::recovery_base(&edited, false).unwrap();
            assert_eq!(levels(&s, 0), usize::from(said), "recovery, level {level}");
        }
    }
    // A layer file with one: the layer added with it held within range, said once; one in range
    // says nothing.
    let mut layer = serde_json::to_value(&fixture.maps[0].layers[0]).unwrap();
    for (level, said) in [(json!(300), true), (json!(2), false)] {
        layer["fill_layers"][1]["level"] = level;
        let mut s = Session::new(Project::default());
        let mark = s.notice_mark();
        s.run("layer.addLayerFile", &json!({"text": layer.to_string()})).unwrap();
        let levels: Vec<_> = s
            .notices_since(mark)
            .iter()
            .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedLevels))
            .map(|n| n.text.clone())
            .collect();
        assert_eq!(levels.len(), usize::from(said), "{levels:?}");
        assert!(levels.iter().all(|t| t.starts_with("1 fill or outline level(s) in 'parcels' ")), "{levels:?}");
    }
}

/// The levels said are those of what the command keeps: a layer's all (a class's fill and the
/// outline's), a style's its renderer's, a project's saved style's when the project is opened but
/// not when only its maps are imported.
#[test]
fn fill_levels_read_otherwise_are_said_where_kept() {
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
    let value = match &s.map().layer_by_name("Countries").unwrap().renderer {
        rustgis_map::Renderer::Unique { classes, .. } => classes[0].0.clone(),
        r => panic!("{r:?}"),
    };
    s.run("layer.fillLayers", &json!({"layer": "Countries", "value": value, "fills": [{"level": 2}]})).unwrap();
    s.run("layer.strokeLevels", &json!({"layer": "Countries", "on": true, "outlineLevel": 1})).unwrap();
    let mut layer = serde_json::to_value(s.map().layer_by_name("Countries").unwrap()).unwrap();
    layer["fill_outline_level"] = json!(1.5);
    let layer = layer.to_string();
    assert_eq!(layer.matches(r#""level":2"#).count(), 1, "the class's fill");
    let layer = layer.replace(r#""level":2"#, r#""level":300"#);
    let said = |s: &Session, mark| -> Vec<String> {
        s.notices_since(mark)
            .iter()
            .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedLevels))
            .map(|n| n.text.clone())
            .collect()
    };
    // Added as a layer: both, the outline's read as the nearest level.
    let mut s = world();
    let mark = s.notice_mark();
    s.run("layer.addLayerFile", &json!({"text": layer})).unwrap();
    let levels = said(&s, mark);
    // Named as added, beside the map's own Countries.
    assert!(levels.len() == 1 && levels[0].starts_with("2 fill or outline level(s) in 'Countries (2)'"), "{levels:?}");
    let added = s.map().layers.iter().rev().find(|l| l.fill_outline_level.is_some()).unwrap();
    assert_eq!(added.fill_outline_level, Some(2));
    // Fills No Fill hid count when they are kept, and not when what holds them doesn't read.
    let mut clean: Value = serde_json::from_str(&layer.replace(r#""level":300"#, r#""level":2"#)).unwrap();
    clean["fill_outline_level"] = json!(1);
    for (partial, expected) in [(json!(false), 1), (json!("x"), 0)] {
        clean["hidden_fills"] = json!({"fills": [{"level": 300}], "partial": partial});
        let mut s = world();
        let mark = s.notice_mark();
        s.run("layer.addLayerFile", &json!({"text": clean.to_string()})).unwrap();
        assert_eq!(said(&s, mark).len(), expected, "partial: {partial}");
    }
    // Taken as a style: the class's alone.
    let mark = s.notice_mark();
    s.run("style.import", &json!({"text": layer})).unwrap();
    let levels = said(&s, mark);
    assert!(levels.len() == 1 && levels[0].starts_with("1 fill or outline level(s) in 'Countries'"), "{levels:?}");
    // A project whose only such level is in a saved style: said when it is opened, naming the
    // style, and not when only its maps are imported.
    let layer: Value = serde_json::from_str(&layer).unwrap();
    let mut project = serde_json::to_value(&world().project).unwrap();
    project["styles"] = json!([{
        "name": "Saved",
        "geometry": rustgis_data::GeometryType::Polygon,
        "renderer": layer["renderer"],
        "labels": layer["labels"],
    }]);
    // A style file whose style with one is replaced by a later one of the same name: nothing.
    let style = |renderer: &Value| json!({"name": "A", "geometry": rustgis_data::GeometryType::Polygon, "renderer": renderer, "labels": layer["labels"]});
    let clean: Value = serde_json::from_str(&layer.to_string().replace(r#""level":300"#, r#""level":2"#)).unwrap();
    for (styles, expected) in [(json!([style(&layer["renderer"])]), 1), (json!([style(&layer["renderer"]), style(&clean["renderer"])]), 0)]
    {
        let mut s = world();
        let mark = s.notice_mark();
        s.run("style.add", &json!({"text": styles.to_string()})).unwrap();
        assert_eq!(said(&s, mark).len(), expected, "{styles}");
    }
    let path = std::env::temp_dir().join(format!("rustgis-style-levels-{}.rgis", std::process::id()));
    std::fs::write(&path, project.to_string()).unwrap();
    for (id, expected) in [("project.open", 1), ("map.import", 0)] {
        let mut s = world();
        let mark = s.notice_mark();
        s.run(id, &json!({"path": path.display().to_string()})).unwrap();
        let levels = said(&s, mark);
        assert_eq!(levels.len(), expected, "{id}: {levels:?}");
        assert!(levels.iter().all(|t| t.starts_with("1 fill or outline level(s) in 'Saved'")), "{id}: {levels:?}");
    }
    let _ = std::fs::remove_file(&path);
}
