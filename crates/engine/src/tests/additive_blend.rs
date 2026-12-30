//! The additive blend of layers and tile layers (#2521): the commands, the saved project, and what
//! a PDF says of it.

use rustgis_data::loss::LossCode;
use rustgis_map::effects::Blend;
use serde_json::{Value, json};

use crate::Session;
use crate::project::Project;

const TILES: &str = "https://tiles.example/{z}/{x}/{y}.png";

fn requires(s: &Session) -> Value {
    serde_json::to_value(&s.project).unwrap().get("requires").cloned().unwrap_or(json!([]))
}

/// `layer.blend` takes it on a feature layer and a raster, `map.addTiles` and `map.setTiles` on a
/// tile layer; each undoes, and the project saved names it only while something uses it.
#[test]
fn the_commands_set_the_additive_blend() {
    let mut s = super::world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": super::dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).unwrap().id;
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    for id in [cities, dem] {
        s.run("layer.blend", &json!({"layer": id, "mode": "add"})).unwrap();
        assert_eq!((s.map().layer(id).unwrap().blend, requires(&s)), (Blend::Add, json!(["blend-add"])));
        for (mode, why) in [(json!(null), "mode is required"), (json!(4), "mode is required"), (json!("plus"), "unknown blend mode 'plus'")]
        {
            assert_eq!(s.run("layer.blend", &json!({"layer": id, "mode": mode})).unwrap_err(), why);
        }
        assert_eq!(s.map().layer(id).unwrap().blend, Blend::Add, "a refused mode changes nothing");
        s.run("edit.undo", &Value::Null).unwrap();
        assert_eq!((s.map().layer(id).unwrap().blend, requires(&s)), (Blend::Normal, json!([])));
    }
    s.run("map.addTiles", &json!({"url": TILES, "name": "Lights", "kind": "raster", "blend": " Add "})).unwrap();
    assert_eq!((s.map().tiles[0].blend, requires(&s)), (Blend::Add, json!(["blend-add"])));
    assert_eq!(s.run("map.tiles", &Value::Null).unwrap()[0]["blend"], "add");
    s.run("map.setTiles", &json!({"index": 0, "blend": "screen"})).unwrap();
    assert_eq!(requires(&s), json!([]), "the other modes need nothing new");
    s.run("map.setTiles", &json!({"index": 0, "blend": "add"})).unwrap();
    assert_eq!(s.map().tiles[0].blend, Blend::Add);
}

/// The fixture opens with its additive feature layer and tile layer and saves as it was; either
/// alone names `blend-add`, and a layer file of the one does too.
#[test]
fn a_saved_additive_blend_opens() {
    let p = Project::from_json(include_str!("../../../../schema/fixtures/blend_add.rgis")).unwrap();
    assert_eq!((p.maps[0].layers[0].blend, p.maps[0].tiles[0].blend), (Blend::Add, Blend::Add));
    let saved = serde_json::to_value(&p).unwrap();
    assert_eq!(saved["requires"], json!(["blend-add"]));
    let again = Project::from_json(&saved.to_string()).unwrap();
    assert_eq!((again.maps[0].layers[0].blend, again.maps[0].tiles[0].blend), (Blend::Add, Blend::Add));
    let file: Value = serde_json::from_slice(&crate::project::layer_file_bytes(&p.maps[0].layers[0]).unwrap()).unwrap();
    assert_eq!(file["requires"], json!(["blend-add"]));
    let mut s = Session::new(p);
    s.map_mut().layers[0].blend = Blend::Normal;
    assert_eq!(requires(&s), json!(["blend-add"]), "the tile layer's");
    s.map_mut().tiles[0].blend = Blend::Normal;
    s.map_mut().layers[0].blend = Blend::Add;
    assert_eq!(requires(&s), json!(["blend-add"]), "the layer's");
}

/// How a layer's features blend with each other (#2521) is set beside the layer's own blend, each
/// leaving the other as it is; a raster has none. It is saved, copied with the symbology and undone.
#[test]
fn the_command_blends_a_layers_features() {
    let mut s = super::world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": super::dem_b64()})).unwrap();
    let blends = |s: &Session, name: &str| s.map().layer_by_name(name).map(|l| (l.blend, l.feature_blend)).unwrap();
    s.run("layer.blend", &json!({"layer": "Cities", "features": "screen"})).unwrap();
    assert_eq!((blends(&s, "Cities"), requires(&s)), ((Blend::Normal, Blend::Screen), json!(["feature-blend"])));
    s.run("layer.blend", &json!({"layer": "Cities", "mode": "multiply", "features": null})).unwrap();
    assert_eq!(blends(&s, "Cities"), (Blend::Multiply, Blend::Screen));
    s.run("layer.blend", &json!({"layer": "Cities", "mode": "normal", "features": "add"})).unwrap();
    assert_eq!((blends(&s, "Cities"), requires(&s)), ((Blend::Normal, Blend::Add), json!(["blend-add", "feature-blend"])));
    for (params, why) in [
        (json!({"layer": "Cities"}), "mode is required"),
        (json!({"layer": "Cities", "mode": 4, "features": "add"}), "mode is required"),
        (json!({"layer": "Cities", "mode": "screen", "features": true}), "features takes a blend mode's name"),
        (json!({"layer": "Cities", "features": true}), "features takes a blend mode's name"),
        (json!({"layer": "Cities", "mode": "screen", "features": "plus"}), "unknown blend mode 'plus'"),
        (json!({"layer": "dem", "mode": "screen", "features": "add"}), "a raster layer has no features to blend with each other"),
    ] {
        assert_eq!(s.run("layer.blend", &params).unwrap_err(), why, "{params}");
    }
    // Nor from a QGIS style: it would ask for what the raster can't use, and no command would undo it.
    let style = "<qgis><blendMode>6</blendMode><featureBlendMode>4</featureBlendMode></qgis>";
    let mark = s.notice_mark();
    let out = s.run("style.importQgis", &json!({"layer": "dem", "text": style})).unwrap();
    let notes = out["notes"].as_array().unwrap();
    assert!(
        notes
            .iter()
            .any(|n| n["loss"] == "approximated.qgis-import"
                && n["text"].as_str().is_some_and(|t| t.contains("its features' blending mode"))),
        "{out}"
    );
    assert!(s.notices_since(mark).iter().any(|n| n.loss() == Some(LossCode::ApproximatedQgisImport)));
    let normal_style = "<qgis><blendMode>6</blendMode><featureBlendMode>0</featureBlendMode></qgis>";
    let mark = s.notice_mark();
    let out = s.run("style.importQgis", &json!({"layer": "dem", "text": normal_style})).unwrap();
    assert!(out["notes"].as_array().is_none_or(|a| a.is_empty()), "{out}");
    assert!(s.notices_since(mark).iter().all(|n| n.loss().is_none()));
    assert_eq!((blends(&s, "Cities"), blends(&s, "dem")), ((Blend::Normal, Blend::Add), (Blend::Multiply, Blend::Normal)));
    s.run("layer.copySymbology", &json!({"layer": "Cities"})).unwrap();
    s.run("layer.blend", &json!({"layer": "Cities", "features": "normal"})).unwrap();
    assert_eq!(requires(&s), json!([]));
    s.run("layer.pasteSymbology", &json!({"layer": "Cities"})).unwrap();
    assert_eq!(blends(&s, "Cities"), (Blend::Normal, Blend::Add));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(blends(&s, "Cities"), (Blend::Normal, Blend::Normal));
}

/// A QGIS annotation layer comes in with the features' blend its project gives it, as with its own.
#[test]
fn a_qgis_annotation_layer_keeps_its_features_blend() {
    let mut s = super::world();
    let qgs = r#"<qgis version="3.42.0"><projectlayers><maplayer type="annotation"><id>a</id><layername>Notes</layername>
      <blendMode>6</blendMode><featureBlendMode>4</featureBlendMode></maplayer></projectlayers></qgis>"#;
    s.run("project.importQgis", &json!({"text": qgs})).unwrap();
    let l = s.map().layer_by_name("Notes").unwrap();
    assert_eq!((l.blend, l.feature_blend), (Blend::Multiply, Blend::Add));
}

/// A QGIS web layer added as features takes its features' blend; one added as a raster or as tiles
/// has none, and says so when the project gives it one that isn't Normal.
#[test]
fn a_qgis_web_layer_takes_its_features_blend_or_says_it_is_left_out() {
    use rustgis_map::qgis;
    let import = |s: &mut Session, added: &Value, mode: u8| {
        let qgs = format!(
            r#"<qgis version="3.42.0"><projectlayers><maplayer type="vector"><id>w</id><layername>Web</layername>
              <featureBlendMode>{mode}</featureBlendMode></maplayer></projectlayers></qgis>"#
        );
        let mut report = qgis::Report::default();
        let project = qgis::read_project(&qgs, "", &mut |_, _| Err((qgis::IMAGE_UNOPENED, false)), &mut report).unwrap();
        crate::cmd::qgis::web_settings(s, added, None, &project.layers[0], &mut report);
        report.notes.iter().any(|n| n.loss == Some(LossCode::ApproximatedQgisImport) && n.text.contains("its features' blending mode"))
    };
    let mut s = super::world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": super::dem_b64()})).unwrap();
    let id = |s: &Session, name: &str| s.map().layer_by_name(name).map(|l| l.id);
    let blend = |s: &Session| s.active_layer.and_then(|id| s.map().layer(id)).unwrap().feature_blend;
    let layer = json!({"name": "Web"});
    s.active_layer = id(&s, "Cities");
    assert_eq!((import(&mut s, &layer, 4), blend(&s)), (false, Blend::Add), "as features");
    s.active_layer = id(&s, "dem");
    assert_eq!((import(&mut s, &layer, 4), blend(&s)), (true, Blend::Normal), "as a raster");
    s.run("map.addTiles", &json!({"url": TILES, "name": "Tiles"})).unwrap();
    assert!(import(&mut s, &json!({"index": 0}), 4), "as tiles");
    assert!(!import(&mut s, &json!({"index": 0}), 0), "Normal, as tiles draw");
    assert!(import(&mut s, &json!({"index": 99}), 4), "not found");
}

/// The fixture opens with its features blended and saves as it was; a layer that has none is saved
/// without the key, as before it.
#[test]
fn a_saved_feature_blend_opens() {
    let p = Project::from_json(include_str!("../../../../schema/fixtures/feature_blend.rgis")).unwrap();
    assert_eq!((p.maps[0].layers[0].blend, p.maps[0].layers[0].feature_blend), (Blend::Normal, Blend::Add));
    let saved = serde_json::to_value(&p).unwrap();
    assert_eq!(
        (&saved["requires"], &saved["maps"][0]["layers"][0]["feature_blend"]),
        (&json!(["blend-add", "feature-blend"]), &json!("Add"))
    );
    assert_eq!(Project::from_json(&saved.to_string()).unwrap().maps[0].layers[0].feature_blend, Blend::Add);
    let file: Value = serde_json::from_slice(&crate::project::layer_file_bytes(&p.maps[0].layers[0]).unwrap()).unwrap();
    assert_eq!(file["requires"], json!(["blend-add", "feature-blend"]));
    let mut s = Session::new(p);
    s.map_mut().layers[0].feature_blend = Blend::Normal;
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(saved["maps"][0]["layers"][0].get("feature_blend").is_none() && requires(&s) == json!([]));
}

/// A web item draws each layer on its own: it says once which lose their blend, and an additive
/// raster's picture and tiles are the raster, not the white it was added to.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_web_item_says_the_blends_it_leaves_out() {
    let dir = std::env::temp_dir().join(format!("rustgis-web-blend-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = super::world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": super::dem_b64()})).unwrap();
    let made = |s: &mut Session, command: &str, layer: &str, file: &str| {
        let mark = s.notice_mark();
        s.run(command, &json!({"layer": layer, "path": dir.join(file)})).unwrap_or_else(|e| panic!("{command}: {e}"));
        let said = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedWebBlend)).map(|n| n.text.clone());
        (said.collect::<Vec<_>>(), std::fs::read(dir.join(file)).unwrap())
    };
    let routes = [
        ("share.webMap", "Countries", "map.html", "dem, Countries: drawn in the web map"),
        ("share.webLayer", "Countries", "layer.zip", "Countries: drawn in the web layer"),
        ("share.webStyle", "Countries", "style.json", "Countries: drawn in the web style"),
        // (It has no rasters.)
        ("share.webScene", "Countries", "scene.glb", "Countries: drawn in the web scene"),
        ("imagery.hostedImagery", "dem", "tiles.zip", "dem: drawn in the web tiles"),
    ];
    let plain = routes.map(|(command, layer, file, _)| {
        let (said, bytes) = made(&mut s, command, layer, file);
        assert!(said.is_empty(), "{command}: {said:?}");
        bytes
    });
    // The feature layer's features blended with each other are left out as its own blend is.
    s.run("layer.blend", &json!({"layer": "Countries", "features": "add"})).unwrap();
    s.run("layer.blend", &json!({"layer": "dem", "mode": "add"})).unwrap();
    for ((command, layer, file, what), plain) in routes.into_iter().zip(plain) {
        let (said, bytes) = made(&mut s, command, layer, file);
        assert_eq!(said, [format!("{what} without the blend mode set on the map")], "{command}");
        assert!(bytes == plain, "{command}: the item itself is as without the blend");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A web item draws each layer whole: it says once which a mask hides part of on the map, a feature
/// layer as a raster, by shapes or by a raster's values (#6362). A hidden layer isn't in it, and a
/// mask that names no layer of the map hides nothing.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_web_item_says_the_masks_it_leaves_out() {
    let dir = std::env::temp_dir().join(format!("rustgis-web-mask-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = super::world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": super::dem_b64()})).unwrap();
    s.run(
        "layer.addDataText",
        &json!({"fileName": "area.geojson", "name": "Area",
            "text": r#"{"type":"Polygon","coordinates":[[[0,0],[20,0],[20,20],[0,20],[0,0]]]}"#}),
    )
    .unwrap();
    let said = |s: &mut Session, command: &str, file: &str| {
        let mark = s.notice_mark();
        s.run(command, &json!({"layer": "Countries", "path": dir.join(file)})).unwrap_or_else(|e| panic!("{command}: {e}"));
        let said = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedMask)).map(|n| n.text.clone());
        said.collect::<Vec<_>>()
    };
    let routes = [
        ("share.webMap", "map.html", "the web map"),
        ("share.webLayer", "layer.zip", "the web layer"),
        ("share.webStyle", "style.json", "the web style"),
        ("share.webScene", "scene.glb", "the web scene"),
    ];
    let whole = |what: &str| vec![format!("Countries: drawn or toned whole in {what}, which takes no masks")];
    for (command, file, what) in routes {
        s.run("layer.mask", &json!({"layer": "Countries", "mask": null})).unwrap();
        assert!(said(&mut s, command, file).is_empty(), "{command}: no mask");
        for mask in [json!("Area"), json!({"raster": "dem", "min": 0})] {
            s.run("layer.mask", &json!({"layer": "Countries", "mask": mask})).unwrap();
            assert_eq!(said(&mut s, command, file), whole(what), "{command}: {mask}");
        }
        let id = s.map().layer_by_name("Countries").unwrap().id;
        let l = s.map_mut().layer_mut(id).unwrap();
        (l.mask, l.raster_mask) = (Some("Gone".into()), None);
        assert!(said(&mut s, command, file).is_empty(), "{command}: a mask of no layer");
    }
    s.run("layer.mask", &json!({"layer": "Countries", "mask": "Area"})).unwrap();
    s.run("layer.visibility", &json!({"layer": "Countries", "visible": false})).unwrap();
    for (command, file, _) in [routes[0], routes[3]] {
        assert!(said(&mut s, command, file).is_empty(), "{command}: a hidden layer");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every PDF says once which layer it blends with Screen instead, its code with it: the map's, a
/// layout's, a report's and a presentation's. A PNG or SVG, and a PDF of any other blend, don't.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn each_pdf_export_says_the_additive_layer_it_screens() {
    let dir = std::env::temp_dir().join(format!("rustgis-additive-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = super::world();
    let mut shops = rustgis_data::Dataset::new("Shops", rustgis_data::GeometryType::Point, Vec::new());
    shops.push(Some(rustgis_data::Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))), Vec::new());
    s.map_mut().add_dataset(shops);
    s.run("layout.new", &json!({"name": "Sheet", "template": "map", "width": 120, "height": 90})).unwrap();
    s.run("report.new", &json!({"layer": "Shops", "name": "R"})).unwrap();
    s.run("report.existingTemplate", &json!({"report": "R", "layout": "Sheet", "end": true})).unwrap();
    s.run("presentation.new", &json!({})).unwrap();
    s.run("presentation.mapPage", &json!({})).unwrap();
    let said = |s: &mut Session, command: &str, file: &str| -> Vec<String> {
        let mark = s.notice_mark();
        let mut p = json!({"path": dir.join(file), "dpi": 72});
        if command == "report.export" {
            p["report"] = json!("R");
        }
        s.run(command, &p).unwrap_or_else(|e| panic!("{command}: {e}"));
        s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::ApproximatedPdfBlend)).map(|n| n.text.clone()).collect()
    };
    let routes = ["share.exportMap", "layout.export", "report.export", "presentation.export"];
    for mode in ["screen", "add"] {
        s.run("layer.blend", &json!({"layer": "Countries", "mode": mode})).unwrap();
        for command in routes {
            let got = said(&mut s, command, "out.pdf");
            let want = usize::from(mode == "add");
            assert_eq!(got.len(), want, "{command}, {mode}: {got:?}");
            let text = "'Countries': a PDF has no additive blend mode, so what is blended so is drawn with Screen, which can be darker";
            assert!(got.iter().all(|t| t.ends_with(text)), "{command}: {got:?}");
        }
    }
    for (command, file) in [("share.exportMap", "out.png"), ("layout.export", "page.png"), ("layout.export", "page.svg")] {
        assert_eq!(said(&mut s, command, file), Vec::<String>::new(), "{file}");
    }
    assert!(std::fs::read_to_string(dir.join("page.svg")).unwrap().contains("mix-blend-mode:plus-lighter"));
    let _ = std::fs::remove_dir_all(&dir);
}
