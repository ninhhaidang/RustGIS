//! A point layer drawn displaced (#882 piece 8c): `layer.aggregation`'s `displacement` shape, how
//! it is saved, and what requires `point-displacement`.

use super::*;
use rustgis_map::Rgba;
use rustgis_map::effects::{Displacement, Placement};

fn displacement(s: &Session, name: &str) -> Option<Displacement> {
    s.map().layer_by_name(name).and_then(|l| l.aggregation.as_ref()).and_then(|a| a.displacement.clone())
}

fn requires(s: &Session) -> Option<serde_json::Value> {
    serde_json::to_value(&s.project).unwrap().get("requires").cloned()
}

#[test]
fn a_point_layer_draws_displaced() {
    let mut s = world();
    // QGIS's defaults: 3 mm apart, on a ring 0.4 mm wide in grey, a red centre circle of 2 mm.
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "displacement"})).unwrap();
    assert_eq!(displacement(&s, "Cities"), Some(Displacement::default()));
    assert_eq!(requires(&s), Some(json!(["point-displacement"])));
    // Each key changes only itself.
    s.run(
        "layer.aggregation",
        &json!({"layer": "Cities", "shape": "displacement", "distance": 20, "placement": "grid", "ring": "#2850C8"}),
    )
    .unwrap();
    s.run(
        "layer.aggregation",
        &json!({"layer": "Cities", "shape": "displacement", "ringWidth": 2, "gap": 4, "center": "#000000", "centerSize": 8}),
    )
    .unwrap();
    let d = displacement(&s, "Cities").unwrap();
    assert_eq!((d.distance, d.placement, d.ring_width, d.gap, d.centre_size), (20.0, Placement::Grid, 2.0, 4.0, 8.0));
    assert_eq!((d.ring, d.centre), (Some(Rgba::rgb(0x28, 0x50, 0xC8)), Some(Rgba::rgb(0, 0, 0))));
    // No ring or centre symbol, then the defaults' again.
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "displacement", "ring": false, "center": null})).unwrap();
    let d = displacement(&s, "Cities").unwrap();
    assert_eq!((d.ring, d.centre), (None, None));
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "displacement", "ring": true, "center": true})).unwrap();
    let d = displacement(&s, "Cities").unwrap();
    assert_eq!((d.ring, d.centre), (Displacement::default().ring, Displacement::default().centre));
    // Refused, changing nothing.
    let before = displacement(&s, "Cities");
    for (bad, says) in [
        (json!({"distance": 0}), "distance is 1 to 200 points"),
        (json!({"ringWidth": 30}), "ringWidth is 0 to 20 points"),
        (json!({"gap": -1}), "gap is 0 to 100 points"),
        (json!({"centerSize": 500}), "centerSize is 0 to 100 points"),
        (json!({"gap": "wide"}), "gap is a number"),
        (json!({"placement": "spiral"}), "placement is \"ring\", \"rings\" or \"grid\""),
        (json!({"ring": "green"}), "ring is a colour"),
        (json!({"symbolSize": 20}), "symbolSize is for another shape: displacement doesn't take it"),
        (json!({"size": 20}), "size is for another shape: displacement doesn't take it"),
    ] {
        let mut p = bad.clone();
        p["layer"] = json!("Cities");
        p["shape"] = json!("displacement");
        let err = s.run("layer.aggregation", &p).unwrap_err().to_string();
        assert!(err.contains(says), "{bad}: {err}");
        assert_eq!(displacement(&s, "Cities"), before, "{bad}");
    }
    // Other shapes don't take its keys; clusters take the distance, not the rest.
    for shape in ["hexagon", "heatmap", "none", "cluster"] {
        let err = s.run("layer.aggregation", &json!({"layer": "Cities", "shape": shape, "gap": 9})).unwrap_err().to_string();
        assert!(err.contains("gap is for another shape"), "{shape}: {err}");
    }
    // Saved, it reads back.
    let saved = serde_json::to_value(&s.project).unwrap();
    let read = Project::from_json(&saved.to_string()).unwrap();
    let layer = read.maps[0].layers.iter().find(|l| l.name == "Cities").unwrap();
    assert_eq!(layer.aggregation.as_ref().and_then(|a| a.displacement.clone()), displacement(&s, "Cities"));
    // Clusters in its place keep no displacement, nor require it; undo brings it back.
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "cluster"})).unwrap();
    assert!(displacement(&s, "Cities").is_none());
    assert_eq!(requires(&s), Some(json!(["point-clusters"])));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(displacement(&s, "Cities"), before, "undoes");
}

#[test]
fn switched_from_clusters_it_keeps_their_distance() {
    let mut s = world();
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "cluster", "distance": 30})).unwrap();
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "displacement"})).unwrap();
    assert_eq!(displacement(&s, "Cities").unwrap().distance, 30.0);
}

#[test]
fn switched_to_clusters_they_keep_its_distance() {
    let mut s = world();
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "displacement", "distance": 20})).unwrap();
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "cluster"})).unwrap();
    let cluster = s.map().layer_by_name("Cities").and_then(|l| l.aggregation.as_ref()).and_then(|a| a.cluster.clone());
    assert_eq!(cluster.map(|c| c.distance), Some(20.0));
}

#[test]
fn a_hand_edited_displacement_out_of_range_is_a_coded_loss_on_open() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!("../../../../schema/fixtures/point_displacement.rgis")).unwrap();
    let mut text = fixture.clone();
    text["maps"][0]["layers"][0]["aggregation"]["displacement"]["distance"] = json!(5000.0);
    let mut p = Project::from_json(&text.to_string()).unwrap();
    let said: Vec<_> = p.take_read_notices(&crate::project::ALL_PARTS).into_iter().map(|n| (n.loss, n.text.english())).collect();
    assert!(
        said.iter().any(|(code, t)| *code == Some(rustgis_data::loss::LossCode::ChangedRepaired)
            && t.contains("the displacement's distance, ring width, gap or center size is out of range")),
        "{said:?}"
    );
    // Under clusters or a heat map, which draw in its place, nothing is held: nothing is said.
    for over in [serde_json::to_value(rustgis_map::effects::Cluster::default()).unwrap(), json!(null)] {
        let mut text = text.clone();
        let a = &mut text["maps"][0]["layers"][0]["aggregation"];
        if over.is_null() {
            a["heat"] = serde_json::to_value(rustgis_map::effects::HeatMap::default()).unwrap();
        } else {
            a["cluster"] = over;
        }
        let mut p = Project::from_json(&text.to_string()).unwrap();
        let said: Vec<_> = p.take_read_notices(&crate::project::ALL_PARTS).into_iter().map(|n| n.text.english()).collect();
        assert!(!said.iter().any(|t| t.contains("displacement's distance")), "{said:?}");
    }
}

#[test]
fn a_files_displacement_reads_back() {
    // The fixture (`point_displacement.rgis`) reads back as saved, saying nothing.
    let mut fixture = Project::from_json(include_str!("../../../../schema/fixtures/point_displacement.rgis")).unwrap();
    assert!(fixture.take_read_notices(&crate::project::ALL_PARTS).is_empty());
    let d = fixture.maps[0].layers[0].aggregation.as_ref().and_then(|a| a.displacement.clone()).unwrap();
    assert_eq!((d.distance, d.placement, d.gap, d.ring), (12.0, Placement::Grid, 2.0, Some(Rgba::rgb(40, 90, 200))));
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["point-displacement"]));
    // Saved by hand out of range, it draws within it.
    let wide = Displacement { distance: 1e9, gap: f64::NAN, ring_width: -3.0, ..d };
    assert_eq!(wide.drawn(), (200.0, 0.0, 0.0, 4.0));
}

#[test]
fn saved_displacement_is_required_by_name() {
    let s = world();
    let required = |command: &str, params: serde_json::Value| {
        let mut project = s.project.clone();
        project.tasks =
            vec![serde_json::from_value(json!({"name": "T", "steps": [{"title": "T", "command": command, "params": params}]})).unwrap()];
        serde_json::to_value(&project).unwrap().get("requires").cloned()
    };
    assert_eq!(required("layer.aggregation", json!({"layer": "Cities", "shape": "displacement"})), Some(json!(["point-displacement"])));
    let script = json!({"script": "layer.aggregation {\"layer\": \"Cities\", \"shape\": \"displacement\", \"gap\": 3}"});
    assert_eq!(required("script.run", script), Some(json!(["point-displacement"])));
    let mut displaced = world();
    displaced.run("layer.aggregation", &json!({"layer": "Cities", "shape": "displacement"})).unwrap();
    let text = serde_json::to_string(&displaced.project).unwrap();
    assert_eq!(required("map.import", json!({"text": text})), Some(json!(["point-displacement"])));
    // Its centre outline too, by script and by an imported map.
    let both = Some(json!(["point-displacement", "displacement-centre-outline"]));
    let script = json!({"script": "layer.aggregation {\"layer\": \"Cities\", \"shape\": \"displacement\", \"centerOutline\": false}"});
    assert_eq!(required("script.run", script), both);
    let shown = json!({"script": "layer.aggregation {\"layer\": \"Cities\", \"shape\": \"displacement\", \"centerOutline\": true}"});
    // True too: on a layer with no outline it gives one, which an older reader wouldn't.
    assert_eq!(required("script.run", shown), both);
    displaced.run("layer.aggregation", &json!({"layer": "Cities", "shape": "displacement", "centerOutline": false})).unwrap();
    let text = serde_json::to_string(&displaced.project).unwrap();
    assert_eq!(required("map.import", json!({"text": text})), both);
}

/// A QGIS style with a renderer of its own, or a heat map, takes a displaced layer's
/// displacement away, as in QGIS, where the displacement renderer is the layer's renderer: said.
#[test]
fn a_qgis_renderer_replaces_the_displacement_said() {
    let mut s = world();
    let qml = |name: &str| {
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated/qml").join(name))
            .unwrap()
    };
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "displacement"})).unwrap();
    let r = s.run("style.importQgis", &json!({"layer": "Cities", "text": qml("renderer-singleSymbol.qml")})).unwrap();
    assert_eq!(s.map().layer_by_name("Cities").unwrap().aggregation, None, "{r}");
    assert!(r["notes"].to_string().contains("the layer's point displacement, which its renderer takes the place of"), "{r}");
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "displacement"})).unwrap();
    let r = s.run("style.importQgis", &json!({"layer": "Cities", "text": qml("renderer-heatmapRenderer-weight-field-faded.qml")})).unwrap();
    let a = s.map().layer_by_name("Cities").unwrap().aggregation.clone().unwrap();
    assert!(a.heat.is_some() && a.displacement.is_none(), "{r}");
    assert!(r["notes"].to_string().contains("point displacement, which the style's heat map takes the place of"), "{r}");
}

/// A rectangle over a displaced group's points selects them, where they are drawn around the
/// group's middle.
#[test]
fn a_rectangle_selects_displaced_points() {
    let mut s = world();
    let geojson = r#"{"type":"FeatureCollection","features":[
        {"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[10.0,0.0]}},
        {"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[10.0,0.0]}},
        {"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[40.0,0.0]}}]}"#;
    s.run("layer.addDataText", &json!({"fileName": "wells.geojson", "text": geojson})).unwrap();
    s.run("layer.aggregation", &json!({"layer": "wells", "shape": "displacement"})).unwrap();
    // 10 km a pixel at the two wells: their symbols are drawn far from where they are.
    let res = 10_000.0;
    s.map_mut().camera = rustgis_map::camera::Camera::new(rustgis_geom::lonlat_to_merc(rustgis_geom::Coord::new(10.0, 0.0)), res);
    let size = f64::from(s.map().layer_by_name("wells").unwrap().symbol(0).size);
    let d = Displacement::default();
    let layout = rustgis_map::effects::displaced_layout(2, size, d.drawn_centre(), 0.0, Placement::Ring);
    // A box (degrees) around a place `(dx, dy)` page pixels from the wells, `half` pixels a side.
    let around = |(dx, dy): (f64, f64), half: f64| {
        let middle = rustgis_geom::lonlat_to_merc(rustgis_geom::Coord::new(10.0, 0.0));
        let a = rustgis_geom::merc_to_lonlat(rustgis_geom::Coord::new(middle.x + (dx - half) * res, middle.y - (dy + half) * res));
        let b = rustgis_geom::merc_to_lonlat(rustgis_geom::Coord::new(middle.x + (dx + half) * res, middle.y - (dy - half) * res));
        json!({"minLon": a.x, "minLat": a.y, "maxLon": b.x, "maxLat": b.y})
    };
    let selected = |s: &mut Session, rect: serde_json::Value| {
        s.run("select.byRect", &rect).unwrap();
        s.map().layer_by_name("wells").unwrap().selection.clone()
    };
    // Over the second well's symbol: that well alone.
    assert_eq!(selected(&mut s, around(layout.offsets[1], 1.0)), vec![1], "{layout:?}");
    // Over where both wells are, between their symbols: neither.
    assert_eq!(selected(&mut s, around((0.0, 0.0), 0.5)), Vec::<usize>::new());
}

/// Displacement edited by hand out of range opens drawing, held to its ranges, and says so.
#[test]
fn hand_edited_displacement_out_of_range_is_said_on_open() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!("../../../../schema/fixtures/point_displacement.rgis")).unwrap();
    let said = |text: &serde_json::Value| -> Vec<String> {
        let mut p = Project::from_json(&text.to_string()).unwrap();
        p.take_read_notices(&crate::project::ALL_PARTS).into_iter().map(|n| n.text.english()).collect()
    };
    assert!(!said(&fixture).iter().any(|t| t.contains("displacement's distance")));
    let mut text = fixture.clone();
    text["maps"][0]["layers"][0]["aggregation"]["displacement"]["gap"] = json!(5000.0);
    let said = said(&text);
    assert!(said.iter().any(|t| t.contains("displacement's distance, ring width, gap or center size is out of range")), "{said:?}");
}

/// A QGIS point cluster or displacement style imported onto a point layer draws it so (#882
/// piece 8c), one of the other kind taking the place of the layer's, its own settings replacing
/// the layer's: each said. On a layer of other features, the renderer inside draws it, said.
#[test]
fn a_qgis_cluster_or_displacement_style_is_imported() {
    let mut s = world();
    let qml = |name: &str| {
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated/qml").join(name))
            .unwrap()
    };
    let aggregation = |s: &Session| s.map().layer_by_name("Cities").unwrap().aggregation.clone();
    let r = s.run("style.importQgis", &json!({"layer": "Cities", "text": qml("renderer-pointCluster-symbol-mm.qml")})).unwrap();
    let c = aggregation(&s).and_then(|a| a.cluster).unwrap();
    assert_eq!(c.fill, Some(rustgis_map::Rgba::rgb(30, 100, 200)), "{r}");
    // Displacement in place of the clusters, said.
    let r = s.run("style.importQgis", &json!({"layer": "Cities", "text": qml("renderer-pointDisplacement-rings-labels.qml")})).unwrap();
    let a = aggregation(&s).unwrap();
    assert!(a.cluster.is_none() && a.displacement.is_some(), "{r}");
    assert!(
        r["notes"]
            .to_string()
            .contains("the layer's point clusters, which the style's point displacement takes the place of (their settings aren't kept)"),
        "{r}"
    );
    assert!(r["notes"].to_string().contains("labels of `name` beside each displaced point"), "{r}");
    // Its own displacement, other settings: said.
    let r = s.run("style.importQgis", &json!({"layer": "Cities", "text": qml("renderer-pointDisplacement.qml")})).unwrap();
    assert!(
        r["notes"].to_string().contains("the layer's own point displacement settings, which the style's point displacement replaces"),
        "{r}"
    );
    // Not on a layer of lines: the renderer inside draws it, and what the displacement would draw
    // otherwise isn't said.
    s.map_mut().add_dataset(rustgis_data::Dataset::new("Roads", rustgis_data::GeometryType::Polyline, vec![]));
    let r = s.run("style.importQgis", &json!({"layer": "Roads", "text": qml("renderer-pointDisplacement-rings-labels.qml")})).unwrap();
    assert!(r["notes"].to_string().contains("its point displacement renderer, which groups only points"), "{r}");
    assert!(!r["notes"].to_string().contains("beside each displaced point"), "{r}");
    assert!(s.map().layer_by_name("Roads").unwrap().aggregation.is_none(), "{r}");
}

/// A displacement's centre outline (#882 piece 8c): set, taken away or back to dark grey by
/// `centerOutline`; one other than dark grey is saved and required by name, so an older reader
/// refuses the project rather than drawing it dark grey and saving it so. The fixture (a clear
/// centre with no outline, as QGIS's clear centre symbol) reads back as saved.
#[test]
fn a_displacements_centre_outline_is_set_and_required() {
    let mut s = world();
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "displacement", "centerOutline": "#0000FF"})).unwrap();
    assert_eq!(displacement(&s, "Cities").unwrap().centre_outline, Some(Rgba::rgb(0, 0, 255)));
    assert_eq!(requires(&s), Some(json!(["point-displacement", "displacement-centre-outline"])));
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "displacement", "centerOutline": false})).unwrap();
    assert_eq!(displacement(&s, "Cities").unwrap().centre_outline, None);
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "displacement", "centerOutline": true})).unwrap();
    assert_eq!(displacement(&s, "Cities").unwrap().centre_outline, Displacement::default().centre_outline);
    assert_eq!(requires(&s), Some(json!(["point-displacement"])));
    let err = s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "displacement", "centerOutline": 3})).unwrap_err();
    assert!(err.to_string().contains("centerOutline is a colour"), "{err}");
    let err = s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "cluster", "centerOutline": "#000000"})).unwrap_err();
    assert!(err.to_string().contains("centerOutline"), "{err}");

    let mut fixture = Project::from_json(include_str!("../../../../schema/fixtures/displacement_centre_outline.rgis")).unwrap();
    assert!(fixture.take_read_notices(&crate::project::ALL_PARTS).is_empty());
    let d = fixture.maps[0].layers[0].aggregation.as_ref().and_then(|a| a.displacement.clone()).unwrap();
    assert_eq!((d.centre.map(|c| c.a()), d.centre_outline), (Some(0), None));
    let saved = serde_json::to_value(&fixture).unwrap();
    assert_eq!(saved["requires"], json!(["point-displacement", "displacement-centre-outline"]));
    assert!(saved["maps"][0]["layers"][0]["aggregation"]["displacement"]["centre_outline"].is_null());
    // The default isn't written: a file saved by an older RustGIS reads the same.
    let plain = serde_json::to_value(Displacement::default()).unwrap();
    assert!(plain.get("centre_outline").is_none(), "{plain}");
}
