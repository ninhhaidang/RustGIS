//! Map navigation, basemaps, and terrain display.

use crate::common::raster_fixture::dem_b64;
use crate::common::scaled_raster_fixture::draw_until;
use crate::common::{isolate, new_session, world};
use crate::range_server_fixture::{serve_file, serve_gated, serve_limited, serve_ranges};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

#[test]
fn terrain_block_is_checked_kept_and_taken_off() {
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).map(|l| l.name.clone()).unwrap();
    // The DEM covers 10–10.04° E, 45–45.04° N: about x 1113195–1117648, y 5621521–5627821.
    let inside = json!([1114000, 5622000, 1116000, 5625000]);
    // Wrong settings are refused before anything changes: a box in degrees, off the Web
    // Mercator world, or off the DEM among them.
    for bad in [
        json!("box"),
        json!({"extent": [10, 0, 0, 10]}),
        json!({"extent": [0, 0, 10]}),
        json!({"extent": "view"}),
        json!({"extent": [10.0, 45.0, 10.04, 45.04]}),
        json!({"extent": [0, 0, 1000, 3e7]}),
        json!({"extent": [0, 0, 1000, 500]}),
        json!({"depth": -5}),
        json!({"walls": "#C8B89A80"}),
        json!({"walls": {"layer": "Nowhere"}}),
        json!({"base": 3}),
        json!({"shape": "hexagon"}),
        json!({"shape": "circle", "radius": 2}),
        json!({"radius": 500}),
    ] {
        assert!(s.run("map.terrain", &json!({"layer": dem, "block": bad})).is_err(), "{bad}");
    }
    let e = s.run("map.terrain", &json!({"layer": dem, "block": {"extent": [10.0, 45.0, 10.04, 45.04]}})).unwrap_err();
    assert!(e.contains("degrees"), "{e}");
    assert!(s.map().view.terrain.is_none());
    // The DEM's extent by default, reported as the box it is cut to, and the default walls.
    let v = s.run("map.terrain", &json!({"layer": dem, "block": {}})).unwrap();
    assert_eq!((v["block"]["extent_from"].as_str(), v["block"]["walls"].as_str()), (Some("layer"), Some("#C8B89A")));
    let cut: Vec<f64> = v["block"]["extent"].as_array().unwrap().iter().filter_map(Value::as_f64).collect();
    let want = [1_113_195.0, 5_621_521.0, 1_117_648.0, 5_627_821.0];
    assert!(cut.len() == 4 && cut.iter().zip(want).all(|(c, w)| (c - w).abs() < 2.0), "{cut:?}");
    // Kept when only the exaggeration changes, and saved with the project.
    let v = s.run("map.terrain", &json!({"exaggeration": 2, "block": {"extent": inside, "depth": 300, "walls": "#806040"}})).unwrap();
    assert_eq!(
        (&v["block"]["extent"], v["block"]["extent_from"].as_str()),
        (&json!([1114000.0, 5622000.0, 1116000.0, 5625000.0]), Some("box"))
    );
    let v = s.run("map.terrain", &json!({"exaggeration": 3})).unwrap();
    assert_eq!(v["block"]["depth"], 300.0);
    let saved = serde_json::to_string(&s.map().view).unwrap_or_default();
    let back: rustgis_map::view::ViewSettings = serde_json::from_str(&saved).unwrap_or_default();
    assert_eq!(back.terrain, s.map().view.terrain);
    // false takes it off; a terrain saved without one reads back with none.
    // A round block (#2318), reported, and a box again.
    let v = s.run("map.terrain", &json!({"block": {"shape": "circle", "radius": 800}})).unwrap();
    assert_eq!((v["block"]["shape"].as_str(), v["block"]["radius"].as_f64()), (Some("circle"), Some(800.0)));
    assert_eq!(v["block"]["radius_capped"], false);
    // One larger than the circle in the DEM's box (about 4453 m across) is drawn as that circle,
    // and the result says so; with none, that circle's too.
    let v = s.run("map.terrain", &json!({"block": {"extent": null, "shape": "circle", "radius": 5000}})).unwrap();
    assert_eq!(v["block"]["radius_capped"], true);
    assert!(v["block"]["radius"].as_f64().is_some_and(|r| (r - 2226.5).abs() < 2.0), "{v}");
    let v = s.run("map.terrain", &json!({"block": {"shape": "circle", "radius": null}})).unwrap();
    assert!(v["block"]["radius"].as_f64().is_some_and(|r| (r - 2226.5).abs() < 2.0), "{v}");
    let v = s.run("map.terrain", &json!({"block": {"shape": "box"}})).unwrap();
    assert_eq!(v["block"]["shape"].as_str(), Some("box"));
    let v = s.run("map.terrain", &json!({"block": false})).unwrap();
    assert!(v["block"].is_null());
    assert!(!serde_json::to_string(&s.map().view).unwrap_or_default().contains("block"));
    // A block kept from before that a DEM off its box can't take is refused, and the refusal says
    // it was kept and that "block": false takes it off (a block given in the call isn't said so).
    s.map_mut().view.terrain = Some(rustgis_map::view::Terrain {
        source: rustgis_map::view::TerrainSource::Layer(dem.clone()),
        exaggeration: 1.0,
        block: Some(rustgis_map::view::TerrainBlock {
            extent: Some([0.0, 0.0, 1000.0, 1000.0]),
            depth: None,
            walls: rustgis_map::view::BLOCK_WALLS,
            walls_layer: None,
            walls_top: None,
            water: None,
            shape: rustgis_map::view::BlockShape::Box,
        }),
        water: None,
    });
    let e = s.run("map.terrain", &json!({"exaggeration": 2})).unwrap_err();
    assert!(e.contains("the block is the one kept from before"), "{e}");
    assert!(s.map().view.terrain.as_ref().is_some_and(|t| t.block.is_some()), "the terrain stays as it was");
    let e = s.run("map.terrain", &json!({"exaggeration": 2, "block": {"extent": [0, 0, 1000, 1000]}})).unwrap_err();
    assert!(!e.contains("kept from before"), "{e}");
    s.run("map.terrain", &json!({"block": false})).unwrap();
    // Over elevation tiles there's no layer extent: a box is needed, and the terrain stays.
    let e = s.run("map.terrain", &json!({"tiles": "https://e.com/{z}/{x}/{y}.png", "block": {}})).unwrap_err();
    assert!(e.contains("needs an extent box"), "{e}");
    assert!(matches!(&s.map().view.terrain, Some(t) if matches!(t.source, rustgis_map::view::TerrainSource::Layer(_))));
    // A box in whole degrees over tiles (no DEM to miss) is refused as degrees too.
    let e =
        s.run("map.terrain", &json!({"tiles": "https://e.com/{z}/{x}/{y}.png", "block": {"extent": [-50, -25, -40, -15]}})).unwrap_err();
    assert!(e.contains("degrees"), "{e}");
    s.run("map.terrain", &json!({"tiles": "https://e.com/{z}/{x}/{y}.png", "block": {"extent": [0, 0, 1000, 1000]}})).unwrap();
    // A block on the DEM's extent left behind on a switch to tiles; one with a box kept.
    s.run("map.terrain", &json!({"layer": dem, "block": {"extent": null}})).unwrap();
    let v = s.run("map.terrain", &json!({"tiles": "https://e.com/{z}/{x}/{y}.png"})).unwrap();
    assert!(v["block"].is_null(), "{v}");
    s.run("map.terrain", &json!({"layer": dem, "block": {"extent": inside}})).unwrap();
    let v = s.run("map.terrain", &json!({"tiles": "https://e.com/{z}/{x}/{y}.png"})).unwrap();
    assert_eq!(v["block"]["extent"], json!([1114000.0, 5622000.0, 1116000.0, 5625000.0]));
}

/// #2447: a `"block"` object changes only the keys it gives. A key left out stays as the block had
/// it, `null` puts one back to its default, `true` keeps the block as it is, `false` takes it off.
#[test]
fn a_terrain_block_object_changes_only_the_keys_it_gives() {
    use base64::Engine;
    let mut s = new_session(Project::default());
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).map(|l| l.name.clone()).unwrap();
    let add = |s: &mut Session, file: &str, gj: Value| {
        let data = base64::engine::general_purpose::STANDARD.encode(gj.to_string().as_bytes());
        s.run("layer.addDataBytes", &json!({"fileName": file, "data": data})).unwrap();
        s.map().layers.iter().rev().find(|l| !l.is_raster()).map(|l| l.name.clone()).unwrap()
    };
    let ring = |x0: f64, x1: f64| json!([[[x0, 45.0], [x1, 45.0], [x1, 45.04], [x0, 45.04], [x0, 45.0]]]);
    let one = |props: Value, ring: Value| {
        json!({"type": "FeatureCollection", "features": [
            {"type": "Feature", "properties": props, "geometry": {"type": "Polygon", "coordinates": ring}}]})
    };
    let geo = add(&mut s, "geologia.geojson", one(json!({"unidade": "granito"}), ring(10.0, 10.02)));
    let lagos = add(&mut s, "lagos.geojson", one(json!({"prof": 12.0}), ring(10.02, 10.03)));
    let inside = json!([1114000.0, 5622000.0, 1116000.0, 5625000.0]);
    let block = |v: Value| v["block"].clone();
    let v = s
        .run(
            "map.terrain",
            &json!({"layer": dem, "water": {"layer": lagos},
                "block": {"extent": inside, "depth": 300, "walls": {"color": "#E0D0B0", "layer": geo}}}),
        )
        .unwrap();
    let walls = json!({"color": "#E0D0B0", "layer": geo});
    assert_eq!(block(v)["water"], json!(null));
    let first = s.map().view.terrain.clone();
    // The water set alone leaves the box, the depth and the walls as they were.
    let v = s.run("map.terrain", &json!({"block": {"water": {"depth": 5}}})).unwrap();
    let b = block(v);
    assert_eq!((&b["extent"], b["extent_from"].as_str(), &b["depth"], &b["walls"]), (&inside, Some("box"), &json!(300.0), &walls), "{b}");
    assert_eq!(b["water"], json!({"depth": 5.0}));
    // Undo puts the whole old block back.
    s.run("edit.undo", &json!(null)).unwrap();
    assert_eq!(s.map().view.terrain, first, "the whole old block (box, depth, walls, water) comes back");
    let back = s.map().view.terrain.as_ref().and_then(|t| t.block.clone()).unwrap();
    assert!(back.water.is_none() && back.depth == Some(300.0) && back.extent.is_some(), "{back:?}");
    s.run("edit.redo", &json!(null)).unwrap();
    // The terrain's water can't go under the block's water, and the refusal says how to take that off.
    let before = s.map().view.terrain.clone();
    let e = s.run("map.terrain", &json!({"water": false})).unwrap_err();
    assert!(e.contains(r#"take the block's water off with "block": {"water": false}"#), "{e}");
    assert_eq!(s.map().view.terrain, before);
    // null puts a key back to its default, the rest stays.
    let b = block(s.run("map.terrain", &json!({"block": {"depth": null}})).unwrap());
    assert_eq!((&b["depth"], &b["extent"], &b["walls"], &b["water"]), (&json!(null), &inside, &walls, &json!({"depth": 5.0})), "{b}");
    let b = block(s.run("map.terrain", &json!({"block": {"water": false}})).unwrap());
    assert_eq!((&b["water"], &b["extent"]), (&json!(null), &inside));
    // Inside the walls: a layer given keeps the colour, a colour given keeps the layer.
    let b = block(s.run("map.terrain", &json!({"block": {"walls": {"layer": null}}})).unwrap());
    assert_eq!(b["walls"], json!("#E0D0B0"));
    let b = block(s.run("map.terrain", &json!({"block": {"walls": {"layer": geo}}})).unwrap());
    assert_eq!(b["walls"], walls);
    let b = block(s.run("map.terrain", &json!({"block": {"walls": {"color": "#806040"}}})).unwrap());
    assert_eq!(b["walls"], json!({"color": "#806040", "layer": geo}));
    let b = block(s.run("map.terrain", &json!({"block": {"walls": "#806040"}})).unwrap());
    assert_eq!(b["walls"], json!("#806040"), "a plain colour takes the layer off");
    let b = block(s.run("map.terrain", &json!({"block": {"walls": null}})).unwrap());
    assert_eq!(b["walls"], json!("#C8B89A"));
    // true and {} keep the block as it is.
    let before = s.map().view.terrain.clone();
    for keep in [json!(true), json!({})] {
        s.run("map.terrain", &json!({"block": keep})).unwrap();
        assert_eq!(s.map().view.terrain, before, "{keep}");
    }
    // A round block stays round, with its radius, while other keys change; a box drops the radius.
    let b = block(s.run("map.terrain", &json!({"block": {"shape": "circle", "radius": 400}})).unwrap());
    assert_eq!((b["shape"].as_str(), b["radius"].as_f64()), (Some("circle"), Some(400.0)));
    let b = block(s.run("map.terrain", &json!({"block": {"depth": 200}})).unwrap());
    assert_eq!((b["shape"].as_str(), b["radius"].as_f64(), b["depth"].as_f64()), (Some("circle"), Some(400.0), Some(200.0)));
    let b = block(s.run("map.terrain", &json!({"block": {"radius": 300}})).unwrap());
    assert_eq!(b["radius"].as_f64(), Some(300.0));
    let b = block(s.run("map.terrain", &json!({"block": {"shape": "box"}})).unwrap());
    assert_eq!((b["shape"].as_str(), b["radius"].is_null()), (Some("box"), true));
    let e = s.run("map.terrain", &json!({"block": {"radius": 300}})).unwrap_err();
    assert!(e.contains("radius is a circle's"), "{e}");
    // The DEM's box again.
    let b = block(s.run("map.terrain", &json!({"block": {"extent": null}})).unwrap());
    assert_eq!(b["extent_from"].as_str(), Some("layer"));
    // Cut to polygons: the box kept from before is dropped, the polygons kept by the keys that follow.
    s.run("map.terrain", &json!({"block": {"extent": inside}})).unwrap();
    let b = block(s.run("map.terrain", &json!({"block": {"shape": {"layer": geo}}})).unwrap());
    assert_eq!(b["extent_from"].as_str(), Some("shape"), "{b}");
    let b = block(s.run("map.terrain", &json!({"block": {"depth": 250}})).unwrap());
    assert_eq!((&b["shape"], b["extent_from"].as_str()), (&json!({"layer": geo, "where": null}), Some("shape")), "{b}");
    let e = s.run("map.terrain", &json!({"block": {"extent": inside}})).unwrap_err();
    assert!(e.contains("give no extent") && e.contains("the block's shape is the one kept from before"), "{e}");
    // A box kept from before that the DEM can't take is refused, and the refusal says it was kept.
    s.run("map.terrain", &json!({"block": {"shape": "box"}})).unwrap();
    if let Some(b) = s.map_mut().view.terrain.as_mut().and_then(|t| t.block.as_mut()) {
        b.extent = Some([0.0, 0.0, 1000.0, 1000.0]);
    }
    let before = s.map().view.terrain.clone();
    let e = s.run("map.terrain", &json!({"block": {"depth": 200}})).unwrap_err();
    assert!(e.contains("the block's extent is the one kept from before"), "{e}");
    assert_eq!(s.map().view.terrain, before);
    s.run("map.terrain", &json!({"block": {"depth": 200, "extent": null}})).unwrap();
    // Taken off, a block object is a new block with the defaults.
    s.run("map.terrain", &json!({"block": false})).unwrap();
    let b = block(s.run("map.terrain", &json!({"block": {"depth": 200}})).unwrap());
    assert_eq!((b["extent_from"].as_str(), &b["walls"], b["depth"].as_f64()), (Some("layer"), &json!("#C8B89A"), Some(200.0)));
    // On a switch to elevation tiles, a block given in the call isn't merged onto one cut to the
    // DEM's extent, which the switch drops: none of its settings carry over. (One cut to polygons
    // has a box of its own, so it carries over, settings and shape, as without a block given.)
    let tiles = "https://e.com/{z}/{x}/{y}.png";
    s.run("map.terrain", &json!({"layer": dem, "block": {"extent": null, "depth": 50, "walls": "#806040"}})).unwrap();
    let b = block(s.run("map.terrain", &json!({"tiles": tiles, "block": {"extent": inside}})).unwrap());
    assert_eq!((&b["walls"], b["depth"].as_f64()), (&json!("#C8B89A"), None), "{b}");
}

#[test]
fn terrain_exaggeration_clamp_gives_a_notice() {
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).unwrap().name.clone();
    let max = rustgis_map::view::MAX_EXAGGERATION;

    // Turning terrain on with an exaggeration above the limit clamps it and says what was given,
    // the range and what is drawn (#4507).
    let mark = s.notice_mark();
    let v = s.run("map.terrain", &json!({"layer": dem, "exaggeration": 45})).unwrap();
    assert_eq!(v["exaggeration"], max);
    let clamped: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("exaggeration")).collect();
    assert_eq!(clamped.len(), 1, "{:?}", s.notices_since(mark));
    assert!(
        clamped[0].text.contains("45")
            && clamped[0].text.contains(&format!("0 to {max}"))
            && clamped[0].text.contains(&format!("drawn at {max}")),
        "{}",
        clamped[0].text
    );

    // Clean cases within 0..=MAX_EXAGGERATION (including both bounds and -0.0) give no notice.
    for (params, expected) in [
        (json!({"exaggeration": max}), max),
        (json!({"exaggeration": 1.5}), 1.5),
        (json!({"exaggeration": 0}), 0.0),
        (json!({"exaggeration": -0.0}), 0.0),
    ] {
        let mark = s.notice_mark();
        let v = s.run("map.terrain", &params).unwrap();
        assert_eq!(v["exaggeration"], expected, "params={params}");
        assert!(s.notices_since(mark).is_empty(), "params={params}: {:?}", s.notices_since(mark));
    }

    // Null or omitted exaggeration keeps whatever was set and gives no notice.
    for params in [json!({"exaggeration": null}), json!({})] {
        s.run("map.terrain", &json!({"exaggeration": 2.5})).unwrap();
        let mark = s.notice_mark();
        let v = s.run("map.terrain", &params).unwrap();
        assert_eq!(v["exaggeration"], 2.5, "params={params}");
        assert!(s.notices_since(mark).is_empty(), "params={params}: {:?}", s.notices_since(mark));
    }

    // Above the limit on an already-on terrain gives one translatable notice.
    let mark = s.notice_mark();
    let v = s.run("map.terrain", &json!({"exaggeration": 45})).unwrap();
    assert_eq!(v["exaggeration"], max);
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1, "{notices:?}");
    // A parameter the command was given is no file's value repaired: information, with no loss code.
    assert_eq!(notices[0].loss(), None);
    assert!(
        notices[0].text.contains("45")
            && notices[0].text.contains(&format!("0 to {max}"))
            && notices[0].text.contains(&format!("drawn at {max}")),
        "{}",
        notices[0].text
    );
    let translated = notices[0].translated(|key, args| {
        assert!(key.contains("above the most") && key.contains("{asked}") && key.contains("{max}") && key.contains("{drawn}"), "{key}");
        args.iter().fold(key.to_string(), |text, (name, value)| text.replace(&format!("{{{name}}}"), value))
    });
    assert_eq!(translated.as_deref(), Some(notices[0].text.as_str()));

    // Below 0 clamps to 0 and gives one translatable notice naming the given value, the range and 0.
    let mark = s.notice_mark();
    let v = s.run("map.terrain", &json!({"exaggeration": -3})).unwrap();
    assert_eq!(v["exaggeration"], 0.0);
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(
        notices[0].text.contains("-3") && notices[0].text.contains(&format!("0 to {max}")) && notices[0].text.contains("drawn at 0"),
        "{}",
        notices[0].text
    );
    let translated = notices[0].translated(|key, args| {
        assert!(key.contains("below the least") && key.contains("{asked}") && key.contains("{max}") && key.contains("{drawn}"), "{key}");
        args.iter().fold(key.to_string(), |text, (name, value)| text.replace(&format!("{{{name}}}"), value))
    });
    assert_eq!(translated.as_deref(), Some(notices[0].text.as_str()));

    // A refused call does not emit a clamp notice.
    let mark = s.notice_mark();
    assert!(s.run("map.terrain", &json!({"layer": "Nowhere", "exaggeration": 45})).is_err());
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("exaggeration")), "{:?}", s.notices_since(mark));

    s.run("map.terrain", &json!({"off": true})).unwrap();
    s.active_layer = s.map().layer_by_name("Countries").map(|l| l.id);
    let mark = s.notice_mark();
    assert!(s.run("map.terrain", &json!({"exaggeration": 45})).is_err());
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("exaggeration")), "{:?}", s.notices_since(mark));
}

/// A band along the top of a block's walls from a second polygon layer (#2607): the layer and
/// its thickness checked before anything changes, reported and saved with the walls, following
/// its layer's renames, and said when it is removed or a saved project's is missing.
#[test]
fn imported_map_says_its_blocks_walls_and_top_band_have_no_layer() {
    // #2173, #2607: a map whose block's walls and top band come from "solos", imported without
    // that layer: both said as the map is imported, as when a project opens without it.
    use base64::Engine;
    let soils = json!({"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {"classe": "latossolo"}, "geometry": {"type": "Polygon", "coordinates": [[[10.0, 45.0], [10.02, 45.0], [10.02, 45.04], [10.0, 45.04], [10.0, 45.0]]]}},
    ]});
    let soils = base64::engine::general_purpose::STANDARD.encode(soils.to_string().as_bytes());
    let mut s = new_session(Project::default());
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).map(|l| l.name.clone()).unwrap();
    s.run("layer.addDataBytes", &json!({"fileName": "solos.geojson", "data": soils})).unwrap();
    let name = s.map().layers.iter().find(|l| !l.is_raster()).map(|l| l.name.clone()).unwrap();
    s.run("map.terrain", &json!({"layer": dem, "block": {"walls": {"layer": name, "top": {"layer": name, "thickness": 150}}}})).unwrap();
    let mut map = s.map().clone();
    map.name = "Importado".into();
    map.layers.retain(|l| l.name != name);
    assert!(map.view.terrain.as_ref().and_then(|t| t.block.as_ref()).is_some_and(|b| b.walls_top.is_some()));
    let mark = s.notice_mark();
    s.run("map.import", &json!({"text": serde_json::to_string(&map).unwrap()})).unwrap();
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("the block diagram's walls' top layer is missing")), "{said:?}");
    assert!(said.iter().any(|t| t.contains("the block diagram's walls layer is missing")), "{said:?}");
}

#[test]
fn terrain_block_says_a_removal_that_leaves_no_layer_to_colour_its_walls() {
    // #2173, #2607: the walls and their top band both from "solos". Removing it while a raster of
    // that name stays, or while two polygon layers of that name stay, leaves no layer they can
    // be drawn from (`walls_layer`): both say so, as when no layer of that name is left.
    use base64::Engine;
    let soils = json!({"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {"classe": "latossolo"}, "geometry": {"type": "Polygon", "coordinates": [[[10.0, 45.0], [10.02, 45.0], [10.02, 45.04], [10.0, 45.04], [10.0, 45.0]]]}},
    ]});
    let soils = base64::engine::general_purpose::STANDARD.encode(soils.to_string().as_bytes());
    for left in ["a raster", "two polygon layers"] {
        let mut s = new_session(Project::default());
        s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
        let dem = s.map().layers.iter().find(|l| l.is_raster()).map(|l| l.name.clone()).unwrap();
        s.run("layer.addDataBytes", &json!({"fileName": "solos.geojson", "data": soils})).unwrap();
        let (id, name) = s.map().layers.iter().find(|l| !l.is_raster()).map(|l| (l.id, l.name.clone())).unwrap();
        s.run("map.terrain", &json!({"layer": dem, "block": {"walls": {"layer": name, "top": {"layer": name, "thickness": 150}}}}))
            .unwrap();
        // The layers of that name that stay, added and renamed to it.
        let files: &[&str] = if left == "a raster" { &["outro.tif"] } else { &["b.geojson", "c.geojson"] };
        for file in files {
            let data = if file.ends_with(".tif") { dem_b64() } else { soils.clone() };
            let before: Vec<u32> = s.map().layers.iter().map(|l| l.id).collect();
            s.run("layer.addDataBytes", &json!({"fileName": file, "data": data})).unwrap();
            let added = s.map().layers.iter().map(|l| l.id).find(|i| !before.contains(i)).unwrap();
            s.run("layer.rename", &json!({"layer": added, "name": name})).unwrap();
        }
        assert_eq!(s.map().layers.iter().filter(|l| l.name.eq_ignore_ascii_case(&name)).count(), 1 + files.len(), "{left}");
        let mark = s.notice_mark();
        s.run("layer.remove", &json!({"layer": id})).unwrap();
        assert!(s.map().layers.iter().all(|l| l.id != id), "{left}: the first polygon layer is gone");
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(said.iter().any(|t| t.contains(&format!("walls layer '{name}' was removed"))), "{left}: {said:?}");
        assert!(said.iter().any(|t| t.contains(&format!("walls' top layer '{name}' was removed"))), "{left}: {said:?}");
    }
}

#[test]
fn terrain_block_water_needs_the_terrains_water_and_a_depth() {
    // #2317: the water a block's walls cut through, deep by a number or a numeric field.
    use base64::Engine;
    let mut s = new_session(Project::default());
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).map(|l| l.name.clone()).unwrap();
    let square = |x: f64| json!([[[x, 45.0], [x + 0.01, 45.0], [x + 0.01, 45.01], [x, 45.01], [x, 45.0]]]);
    let lakes = json!({"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {"prof": 12.0, "fundo": 3.0, "nome": "a"}, "geometry": {"type": "Polygon", "coordinates": square(10.0)}},
        {"type": "Feature", "properties": {"prof": null, "nome": "b"}, "geometry": {"type": "Polygon", "coordinates": square(10.02)}},
    ]});
    let data = base64::engine::general_purpose::STANDARD.encode(lakes.to_string().as_bytes());
    s.run("layer.addDataBytes", &json!({"fileName": "lagos.geojson", "data": data})).unwrap();
    let lagos = s.map().layers.iter().find(|l| !l.is_raster()).map(|l| l.name.clone()).unwrap();
    for (water, terrain_water, said) in [
        (json!({}), json!({"layer": lagos}), "needs a depth"),
        (json!({"depth": -1}), json!({"layer": lagos}), "0 to 20000"),
        (json!({"depth": 5, "floor": "x"}), json!({"layer": lagos}), "has no 'floor'"),
        (json!({"field": "nome"}), json!({"layer": lagos}), "isn't numeric"),
        (json!({"field": "x"}), json!({"layer": lagos}), "has no field 'x'"),
        (json!({"depth": 5}), json!(null), "give the terrain a water layer"),
        (json!(3), json!({"layer": lagos}), "or false"),
    ] {
        let e = s.run("map.terrain", &json!({"layer": dem, "water": terrain_water, "block": {"water": water}})).unwrap_err();
        assert!(e.contains(said), "{water}: {e}");
        assert!(s.map().view.terrain.is_none(), "{water}: refused whole");
    }
    // By a field: the lake with no value is said; reported and saved with the project.
    let mark = s.notice_mark();
    let v = s.run("map.terrain", &json!({"layer": dem, "water": {"layer": lagos}, "block": {"water": {"field": "prof"}}})).unwrap();
    assert_eq!(v["block"]["water"], json!({"field": "prof"}));
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("1 polygon of") && t.contains("no depth in 'prof'")), "{said:?}");
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(saved["requires"].as_array().unwrap().contains(&json!("terrain-block-water")), "{}", saved["requires"]);
    // With a depth for those, nothing is said; `false` takes the water out of the walls.
    let mark = s.notice_mark();
    s.run("map.terrain", &json!({"block": {"water": {"field": "prof", "depth": 5}}})).unwrap();
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("no depth")));
    // Nor when the layer's definition query leaves the lake without a value out: it draws no water.
    if let Some(l) = s.map_mut().layers.iter_mut().find(|l| l.name == lagos) {
        l.definition_query = Some("nome = 'a'".into());
    }
    let mark = s.notice_mark();
    s.run("map.terrain", &json!({"block": {"water": {"field": "prof"}}})).unwrap();
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("no depth")));
    // The terrain's water can't go, or become a layer without the field, under the block's water:
    // refused, the terrain as it was.
    let sea = json!({"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {"nome": "c"}, "geometry": {"type": "Polygon", "coordinates": square(10.03)}},
    ]});
    let data = base64::engine::general_purpose::STANDARD.encode(sea.to_string().as_bytes());
    s.run("layer.addDataBytes", &json!({"fileName": "mar.geojson", "data": data})).unwrap();
    let before = s.map().view.terrain.clone();
    for (water, said) in [(json!(false), "take the block's water off"), (json!({"layer": "mar"}), "has no field 'prof'")] {
        let e = s.run("map.terrain", &json!({"water": water})).unwrap_err();
        assert!(e.contains(said), "{water}: {e}");
        assert_eq!(s.map().view.terrain, before, "{water}");
    }
    let v = s.run("map.terrain", &json!({"block": {"water": false}})).unwrap();
    assert_eq!(v["block"]["water"], json!(null));
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(!saved["requires"].as_array().unwrap().contains(&json!("terrain-block-water")));
    // Deleting the field the depths came from keeps the block's depth for all the water, else takes
    // the water out of the walls, said both ways.
    for (water, field, left, said) in [
        (json!({"field": "fundo", "depth": 5}), "fundo", json!({"depth": 5.0}), "all of it 5 m deep"),
        (json!({"field": "prof"}), "prof", json!(null), "show no water"),
    ] {
        s.run("map.terrain", &json!({"block": {"water": water}})).unwrap();
        let mark = s.notice_mark();
        s.run("edit.deleteField", &json!({"layer": lagos, "field": field})).unwrap();
        let b = s.map().view.terrain.as_ref().and_then(|t| t.block.as_ref()).unwrap();
        assert_eq!(serde_json::to_value(&b.water).unwrap(), left, "{field}");
        let notes: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(notes.iter().any(|t| t.contains(field) && t.contains(said)), "{notes:?}");
    }
}

/// A tile layer takes a polygon layer as its mask (#2530), as a feature or raster layer does:
/// map.setTiles sets it under the layer's own name, lists it, saves it and takes it off with null
/// or ""; another kind of layer is refused, saying so; renaming the mask layer keeps it, and the
/// change is undone as any other.
#[test]
fn a_tile_layer_takes_a_polygon_layer_as_its_mask() {
    let mut s = world();
    let drought = json!({"url": "https://tiles.example.com/{z}/{x}/{y}.png", "name": "Drought", "overlay": true});
    s.run("map.addTiles", &drought).unwrap();
    let mask = |s: &Session| s.map().tiles[0].mask.clone();
    let listed = s.run("map.setTiles", &json!({"name": "Drought", "mask": "countries"})).unwrap();
    assert_eq!(mask(&s).as_deref(), Some("Countries"));
    assert_eq!(listed[0]["mask"], "Countries");
    let refused = s.run("map.setTiles", &json!({"name": "Drought", "mask": "Cities"})).unwrap_err().to_string();
    assert_eq!(refused, "no polygon layer 'Cities'");
    let refused = s.run("map.setTiles", &json!({"name": "Drought", "mask": {"raster": "Cities"}})).unwrap_err().to_string();
    assert_eq!(refused, "a tile layer's mask is a polygon layer's name, or null for none");
    s.run("map.setTiles", &json!({"name": "Drought", "opacity": 0.5})).unwrap();
    assert_eq!(mask(&s).as_deref(), Some("Countries"), "kept by a refusal and by another key");
    // Saved with the project, which an older reader is told it needs, and read back.
    let saved = serde_json::to_value(&s.project).unwrap();
    assert_eq!(saved["requires"], json!(["tile-mask"]));
    let reopened = Project::from_json(&saved.to_string()).unwrap();
    assert_eq!(reopened.map().tiles[0].mask.as_deref(), Some("Countries"));
    // The mask layer renamed: the tile layer follows it.
    s.run("layer.rename", &json!({"layer": "Countries", "name": "Nations"})).unwrap();
    assert_eq!(mask(&s).as_deref(), Some("Nations"));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(mask(&s).as_deref(), Some("Countries"));
    // Taken off, and back with undo.
    let listed = s.run("map.setTiles", &json!({"name": "Drought", "mask": null})).unwrap();
    assert_eq!(mask(&s), None);
    assert!(listed[0].get("mask").is_none(), "{listed}");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(mask(&s).as_deref(), Some("Countries"));
    s.run("map.setTiles", &json!({"name": "Drought", "mask": " "})).unwrap();
    assert_eq!(mask(&s), None);
    assert!(serde_json::to_value(&s.project).unwrap().get("requires").is_none());
}

/// Removing the polygon layer a tile layer is masked by (#2530) takes the mask off, so the tile
/// layer draws whole as it is shown and saved, and says so once; undo brings both back. Removing
/// a layer no tile layer is masked by says nothing of tile layers.
#[test]
fn removing_a_tile_layers_mask_layer_takes_its_mask_off_and_says_so() {
    let mut s = world();
    let drought = json!({"url": "https://tiles.example.com/{z}/{x}/{y}.png", "name": "Drought", "overlay": true});
    s.run("map.addTiles", &drought).unwrap();
    let said = |s: &mut Session, command: &str, params: Value| {
        let mark = s.notice_mark();
        s.run(command, &params).unwrap();
        s.notices_since(mark).iter().filter(|n| n.text.contains("tile layer(s)")).map(|n| (n.text.clone(), n.loss())).collect::<Vec<_>>()
    };
    assert_eq!(said(&mut s, "layer.remove", json!({"layer": "Cities"})), [], "no tile layer masked by it");
    s.run("map.setTiles", &json!({"name": "Drought", "mask": "Countries"})).unwrap();
    assert_eq!(
        said(&mut s, "layer.remove", json!({"layer": "Countries"})),
        [(
            "1 tile layer(s) were masked by the removed layer 'Countries': their mask is taken off, so they draw whole".to_string(),
            Some(rustgis_data::loss::LossCode::DroppedMask)
        )]
    );
    assert_eq!(s.map().tiles[0].mask, None);
    assert!(serde_json::to_value(&s.project).unwrap().get("requires").is_none());
    s.run("edit.undo", &json!({})).unwrap();
    assert!(s.map().layer_by_name("Countries").is_some());
    assert_eq!(s.map().tiles[0].mask.as_deref(), Some("Countries"));
}

/// Removing a polygon layer that masks both a feature layer and a tile layer clears both masks
/// and publishes a single `DroppedMask` notice; undo brings the layer and both masks back.
#[test]
fn removing_a_mask_for_feature_and_tile_layers_emits_one_dropped_mask_notice() {
    let mut s = world();
    let drought = json!({"url": "https://tiles.example.com/{z}/{x}/{y}.png", "name": "Drought", "overlay": true});
    s.run("map.addTiles", &drought).unwrap();
    s.run("layer.mask", &json!({"layer": "Cities", "mask": "Countries"})).unwrap();
    s.run("map.setTiles", &json!({"name": "Drought", "mask": "Countries"})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.remove", &json!({"layer": "Countries"})).unwrap();
    let notices: Vec<_> = s
        .notices_since(mark)
        .iter()
        .filter(|notice| notice.loss() == Some(rustgis_data::loss::LossCode::DroppedMask))
        .map(|notice| notice.text.clone())
        .collect();
    assert_eq!(
        notices,
        [
            "1 feature or raster layer(s) lost their mask when layer 'Countries' was removed: 'Cities'; they draw whole; 1 tile layer(s) were masked by the removed layer 'Countries': their mask is taken off, so they draw whole"
        ]
    );
    assert_eq!(s.map().layer_by_name("Cities").unwrap().mask, None);
    assert_eq!(s.map().tiles[0].mask, None);
    s.run("edit.undo", &json!(null)).unwrap();
    assert!(s.map().layer_by_name("Countries").is_some());
    assert_eq!(s.map().layer_by_name("Cities").unwrap().mask.as_deref(), Some("Countries"));
    assert_eq!(s.map().tiles[0].mask.as_deref(), Some("Countries"));
}

/// `"zoom": false` keeps the view when a spreadsheet or a geotagged photo is added to an empty map;
/// without it the first content is framed, and a later photo, like any layer, leaves the view alone.
#[test]
fn zoom_false_keeps_the_view_of_sheets_and_photos() {
    use base64::Engine;
    let book = rustgis_data::sheets::xlsx(&[("Places", &[&["name", "longitude", "latitude"], &["A", "10", "20"]])]);
    let b64 = base64::engine::general_purpose::STANDARD.encode(&book);
    let mut s = new_session(Project::default());
    let start = s.map().camera;
    let r = s
        .run("layer.addDataBytes", &json!({"fileName": "places.xlsx", "data": b64, "x": "longitude", "y": "latitude", "zoom": false}))
        .unwrap();
    assert!(s.map().layer(r["layer"].as_u64().unwrap() as u32).is_some(), "{r}");
    assert_eq!(s.map().camera, start);
    let mut f = new_session(Project::default());
    f.run("layer.addDataBytes", &json!({"fileName": "places.xlsx", "data": b64, "x": "longitude", "y": "latitude"})).unwrap();
    let c = rustgis_geom::merc_to_lonlat(f.map().camera.center);
    assert!((c.x - 10.0).abs() < 0.01 && (c.y - 20.0).abs() < 0.01, "{c:?}");
    // A geotagged photo downloaded from an address: the same rule.
    let (base, _) = serve_file(rustgis_data::photo::example(true, (43.4674, "N"), (11.8851, "E")), false);
    let mut ph = new_session(Project::default());
    let start = ph.map().camera;
    let r = ph.run("layer.addUrl", &json!({"url": format!("{base}/pic.jpg"), "zoom": false})).unwrap();
    assert_eq!(r["photos"], 1, "{r}");
    assert_eq!(ph.map().camera, start);
    let mut ph2 = new_session(Project::default());
    ph2.run("layer.addUrl", &json!({"url": format!("{base}/pic.jpg")})).unwrap();
    let c = rustgis_geom::merc_to_lonlat(ph2.map().camera.center);
    assert!((c.x - 11.8851).abs() < 0.01 && (c.y - 43.4674).abs() < 0.01, "{c:?}");
    // A later photo leaves the view alone, as a later layer does; `"zoom": true` frames it.
    let far = r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [151.2, -33.9]}}]}"#;
    let mut ph3 = new_session(Project::default());
    ph3.run("layer.addDataText", &json!({"fileName": "far.geojson", "text": far})).unwrap();
    ph3.run("map.zoomToExtent", &json!({"extent": [0.0, 0.0, 10.0, 10.0]})).unwrap();
    let before = ph3.map().camera;
    ph3.run("layer.addUrl", &json!({"url": format!("{base}/pic.jpg")})).unwrap();
    assert_eq!(ph3.map().camera, before);
    ph3.run("layer.addUrl", &json!({"url": format!("{base}/pic.jpg"), "zoom": true})).unwrap();
    let c = rustgis_geom::merc_to_lonlat(ph3.map().camera.center);
    assert!((c.x - 11.8851).abs() < 0.01 && (c.y - 43.4674).abs() < 0.01, "{c:?}");
    // The app's download of a photo follows the same rule: `"zoom": false` keeps the view.
    let mut ph4 = new_session(Project::default());
    let start = ph4.map().camera;
    let id = ph4.download_started();
    assert!(ph4.download_landed(id, rustgis_data::photo::example(true, (43.4674, "N"), (11.8851, "E"))));
    let r = ph4.run("layer.addDownload", &json!({"id": id, "url": "https://x.org/pic.jpg", "zoom": false})).unwrap();
    assert_eq!(r["photos"], 1, "{r}");
    assert_eq!(ph4.map().camera, start);
    // `"zoom": true` frames only the photos the download added: the layer holds an earlier,
    // far-away photo too, which must not pull the view back to it.
    let mut ph5 = new_session(Project::default());
    let id = ph5.download_started();
    assert!(ph5.download_landed(id, rustgis_data::photo::example(true, (43.4674, "N"), (11.8851, "E"))));
    ph5.run("layer.addDownload", &json!({"id": id, "url": "https://x.org/pic.jpg"})).unwrap();
    ph5.run("map.zoomToExtent", &json!({"extent": [0.0, 0.0, 10.0, 10.0]})).unwrap();
    let id = ph5.download_started();
    assert!(ph5.download_landed(id, rustgis_data::photo::example(true, (48.8566, "N"), (2.3522, "E"))));
    let r = ph5.run("layer.addDownload", &json!({"id": id, "url": "https://x.org/pic2.jpg", "zoom": true})).unwrap();
    assert_eq!(r["zoomed"], true, "{r}");
    let c = rustgis_geom::merc_to_lonlat(ph5.map().camera.center);
    assert!((c.x - 2.3522).abs() < 0.05 && (c.y - 48.8566).abs() < 0.05, "{c:?}");
}

/// A layer its service draws on request (#1162): one picture of the view when added from its
/// service, tiles of 256, 512 or 1024 pixels when asked; a project saved before keeps its tiles;
/// tiles cut from a tile set refuse both.
#[test]
fn wms_layers_draw_as_one_picture_or_tiles_of_a_size() {
    const WMS: &str = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">
<Service><Title>Test WMS</Title></Service>
<Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://maps.example.com/wms?"/></Get></HTTP></DCPType></GetMap></Request>
<Layer><CRS>EPSG:3857</CRS><CRS>EPSG:4326</CRS><Layer><Name>roads</Name><Title>Roads</Title></Layer></Layer></Capability></WMS_Capabilities>"#;
    let mut s = new_session(Project::default());
    s.run("service.add", &json!({"url": "https://maps.example.com/wms", "layer": "roads", "text": WMS})).unwrap();
    let roads = |s: &Session| s.map().tiles.iter().find(|t| t.name == "Roads").cloned().unwrap();
    assert!(roads(&s).single_image, "one picture of the view, from its service");
    // Offered in another system too: drawn in Web Mercator as it comes, its other systems kept
    // for maps in them (as most services are).
    assert!(roads(&s).url.contains("#rustgis-warp=") && roads(&s).sized_tiles(), "{}", roads(&s).url);
    let listed = s.run("map.tiles", &json!({})).unwrap();
    assert_eq!((listed[0]["singleImage"].clone(), listed[0]["tileSize"].clone()), (json!(true), json!(256)));
    // Tiles of 1024 pixels: asked for that size.
    s.run("map.setTiles", &json!({"name": "Roads", "singleImage": false, "tileSize": 1024.0})).unwrap();
    let t = roads(&s);
    assert!(!t.single_image && t.tile_size == 1024);
    assert!(t.url.contains("&WIDTH=1024&HEIGHT=1024&") && t.url.contains("#rustgis-warp="), "{}", t.url);
    // Its pictures in another system take any size still.
    let base = t.url.split('#').next().unwrap();
    assert!(rustgis_data::ogc::warp::Warp::map_template(base).contains("BBOX={nbbox}&WIDTH={nw}&HEIGHT={nh}"));
    // Kept with the project, and undone.
    let saved: rustgis_map::TileLayer = serde_json::from_value(serde_json::to_value(&t).unwrap()).unwrap();
    assert_eq!((saved.single_image, saved.tile_size), (false, 1024));
    assert!(s.run("edit.undo", &json!(null)).is_ok());
    let t = roads(&s);
    assert!(t.single_image && t.tile_size == 256 && t.url.contains("&WIDTH=256&HEIGHT=256&"));
    // Junk refused, nothing changed.
    for bad in
        [json!({"name": "Roads", "tileSize": 300}), json!({"name": "Roads", "tileSize": "big"}), json!({"name": "Roads", "tileSize": 2048})]
    {
        assert!(s.run("map.setTiles", &bad).is_err(), "{bad}");
    }
    assert_eq!(roads(&s).tile_size, 256);
    // A project saved before: tiles, as then.
    let mut old = serde_json::to_value(roads(&s)).unwrap();
    old.as_object_mut().unwrap().remove("singleImage");
    let old: rustgis_map::TileLayer = serde_json::from_value(old).unwrap();
    assert!(!old.single_image);
    // Tiles cut from a tile set are neither.
    s.run("map.addTiles", &json!({"url": "https://tile.example.org/{z}/{x}/{y}.png", "name": "XYZ", "overlay": true})).unwrap();
    let e = s.run("map.setTiles", &json!({"name": "XYZ", "singleImage": true})).unwrap_err();
    assert!(e.contains("draws on request"), "{e}");
    assert!(s.run("map.setTiles", &json!({"name": "XYZ", "tileSize": 1024})).is_err());
    assert!(s.run("map.addTiles", &json!({"url": "https://tile.example.org/{z}/{x}/{y}.png", "singleImage": true})).is_err());
    // Nor is an address by its box with no size to write (a generic template): asked for at its
    // service's default size, it stays in its own tiles.
    let bare = "https://maps.example.org/render?bbox={bbox-epsg-3857}&format=png";
    assert!(!rustgis_map::tiles::drawn_on_request(bare));
    assert!(s.run("map.addTiles", &json!({"url": bare, "name": "Bare", "overlay": true, "singleImage": true})).is_err());
    s.run("map.addTiles", &json!({"url": bare, "name": "Bare", "overlay": true})).unwrap();
    assert!(s.run("map.setTiles", &json!({"name": "Bare", "tileSize": 1024})).is_err());
    assert!(rustgis_map::tiles::drawn_on_request("https://maps.example.org/wms?BBOX={nbbox}&width={nw}&HEIGHT={nh}&f=png"));
    assert!(rustgis_map::tiles::drawn_on_request("https://maps.example.org/wms?BBOX={bbox-epsg-3857}&WIDTH={width}&HEIGHT={height}"));
    assert!(!rustgis_map::tiles::drawn_on_request("https://maps.example.org/wms?BBOX={bbox-epsg-3857}&WIDTH={w}&HEIGHT=256"));
    // Added by its address, a layer drawn on request is one picture too, unless tiles are asked
    // for; a bare template, and tiles cut from a tile set, are tiles.
    let wms = "https://m.example.org/wms?SERVICE=WMS&REQUEST=GetMap&LAYERS=a&CRS=EPSG:3857&BBOX={bbox-epsg-3857}&WIDTH=256&HEIGHT=256&FORMAT=image%2Fpng";
    let single = |s: &Session, name: &str| s.map().tiles.iter().find(|t| t.name == name).unwrap().single_image;
    s.run("map.addTiles", &json!({"url": wms, "name": "ByAddress", "overlay": true})).unwrap();
    assert!(single(&s, "ByAddress"));
    s.run("map.addTiles", &json!({"url": wms, "name": "AsTiles", "overlay": true, "singleImage": false})).unwrap();
    assert!(!single(&s, "AsTiles"));
    s.run("map.addTiles", &json!({"url": wms.replace("LAYERS=a", "LAYERS=b"), "name": "Sized", "overlay": true, "tileSize": 512})).unwrap();
    assert!(!single(&s, "Sized"));
    assert!(!single(&s, "Bare") && !single(&s, "XYZ"));
    // A map service's export added with a tile size: its size asked for.
    let export = "https://s.example.org/arcgis/rest/services/x/MapServer/export?bbox={bbox-epsg-3857}&bboxSR=3857&imageSR=3857&size=256,256&format=png32&f=image";
    s.run("map.addTiles", &json!({"url": export, "name": "Export", "overlay": true, "tileSize": 512})).unwrap();
    let t = s.map().tiles.iter().find(|t| t.name == "Export").unwrap();
    assert!(t.url.contains("&size=512,512&") && t.tile_size == 512 && !t.single_image, "{}", t.url);
}

/// The web app's `?blank&projection=EPSG:3010` (discussion #81): an empty project starts in a
/// national grid, and that start is neither an edit to undo nor unsaved work.
#[test]
fn blank_project_starts_in_a_projected_crs() {
    isolate();
    let mut s = new_session(Project::default());
    assert!(s.map().layers.is_empty());
    let r = s.run("map.projection", &json!({"type": "EPSG:3010"})).unwrap();
    assert_eq!(r["projection"], "EPSG:3010");
    assert!(s.dirty() && s.can_undo());
    s.clear_history();
    assert!(!s.dirty() && !s.can_undo());
    assert_eq!(s.map().projection.code(), "EPSG:3010");
    // It opens on the country, and reports that view back.
    s.run("map.zoomToExtent", &json!({"extent": [10.5, 55.0, 24.5, 69.5]})).unwrap();
    let e = s.run("map.extent", &Value::Null).unwrap()["extent"].clone();
    let n: Vec<f64> = e.as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect();
    assert!(n[0] < 11.0 && n[2] > 24.0 && n[1] < 55.5 && n[3] > 69.0 && n[3] - n[1] < 25.0, "{n:?}");
    for bad in [json!(null), json!([1, 2, 3]), json!([20, 50, 10, 60]), json!([0, 0, 200, 10]), json!(["a", 0, 1, 1])] {
        assert!(s.run("map.zoomToExtent", &json!({"extent": bad})).is_err(), "{bad}");
    }
    assert!(rustgis_engine::cmd::share::map_png(&mut s, Some(400.0), Some(300.0), None).unwrap().len() > 1000);
}

/// Directions through a routing server of one's own (a local Valhalla answer here): the route
/// and its steps as layers; the app's answer can be passed in instead, and nothing is fetched.
#[test]
fn directions_between_places() {
    const ANSWER: &str = r#"{"code":"Ok","routes":[{"duration":302.776,"distance":1921.553,"legs":[{"summary":"Pariser Platz","steps":[
        {"geometry":"g~idcBwjpoXl@InGo@","name":"Pariser Platz","distance":17.553,"duration":6.327,"maneuver":{"instruction":"Drive south on Pariser Platz.","type":"depart","location":[13.378236,52.51634]}},
        {"geometry":"itidcBqlpoXiD}mAYsKe@cS","name":"Pariser Platz","distance":1904.0,"duration":296.448,"maneuver":{"modifier":"left","instruction":"Turn left to stay on Pariser Platz.","type":"continue","location":[13.378265,52.516181]}},
        {"geometry":"ycqdcBurdqX??","name":"","distance":0.0,"duration":0.0,"maneuver":{"instruction":"You have arrived at your destination.","type":"arrive","location":[13.404987,52.520013]}}]}]}]}"#;
    let base = serve_limited(ANSWER.as_bytes(), 1);
    let mut s = new_session(Project::default());
    let r = s
        .run("map.route", &json!({"from": "52.5163, 13.3777", "to": [13.405, 52.52], "via": [{"lon": 13.39, "lat": 52.517}], "mode": "drive", "avoid": ["tolls"], "url": base}))
        .unwrap();
    assert_eq!(r["duration"], "5 min");
    assert_eq!(r["steps"].as_array().map(Vec::len), Some(3));
    assert_eq!(r["steps"][1]["modifier"], "left");
    let line = s.map().layer_by_name("Route (1.9 km)").unwrap();
    assert_eq!(line.dataset.geometry_type, rustgis_data::GeometryType::Polyline);
    let steps = s.map().layer_by_name("Route steps").unwrap();
    assert_eq!(steps.dataset.features.len(), 3);
    // The camera went to the route.
    let c = s.map().to_lonlat(s.map().camera.center).unwrap();
    assert!((c.x - 13.39).abs() < 0.05 && (c.y - 52.518).abs() < 0.05, "{c:?}");
    // The app's answer: nothing is fetched (the server above answered once only).
    let r = s.run("map.route", &json!({"answer": ANSWER, "mode": "walk", "zoom": false})).unwrap();
    assert!(r["layer"].is_u64());
    assert!(s.map().layer_by_name("Route (1.9 km) (2)").is_some());
    for bad in [
        json!({}),
        json!({"from": [13.0, 52.0]}),
        json!({"from": [200, 0], "to": [0, 0], "url": base}),
        json!({"from": [0, 0], "to": [1, 1], "mode": "teleport"}),
        json!({"from": [0, 0], "to": [1, 1], "avoid": ["mountains"]}),
        json!({"from": [0, 0], "to": [1, 1], "via": 7}),
        json!({"from": [0, 0], "to": [1, 1], "url": "file:///etc/passwd"}),
        json!({"answer": "<html>"}),
        json!({"answer": ANSWER, "route": 3}),
        json!({"answer": ANSWER, "route": u64::MAX}),
        // More names than one call looks up (refused before any is).
        json!({"from": "a", "to": "b", "via": ["c", "d", "e", "f"]}),
    ] {
        assert!(s.run("map.route", &bad).is_err(), "{bad}");
    }
}

/// A dated series of cloud-optimised GeoTIFFs says what each date's file leaves out of its header,
/// named by the file, each date's once its header lands, the first included, not only the first
/// date's (#1331); a date shown again, or after an undo or a redo, isn't said again; a clean series
/// says nothing.
#[test]
fn a_dated_cog_series_says_each_dates_header_losses_once() {
    use rustgis_data::raster::cog::{Example, example_with};
    let lossy = example_with(&Example { size: 64, tile: 16, classes: true, lossy: true, ..Example::default() });
    let clean = example_with(&Example { size: 64, tile: 16, ..Example::default() });
    // A lossy file's lines: its short colour table, its CLASS_ item, its class names not drawn.
    for (file, per_file) in [(lossy, 3), (clean, 0)] {
        let (base, _) = serve_ranges(file);
        let mut s = new_session(Project::default());
        let mark = s.notice_mark();
        // A token in the address stays out of what is said: the file is named by its path alone.
        let url = format!("{base}/{{YYYY}}.tif?token=hidden-1331");
        let p = json!({"url": url, "kind": "cog", "name": "Series", "start": 2000, "end": 2001});
        s.run("map.addTiles", &p).unwrap();
        // Said with the date's file: the layer's name says which series, the file which date.
        let said = |s: &Session| s.notices_since(mark).iter().filter(|n| n.text.starts_with("Series (")).count();
        let said_of =
            |s: &Session, file: &str| s.notices_since(mark).iter().filter(|n| n.text.starts_with(&format!("Series ({file}): "))).count();
        let files = |n: usize| move |s: &Session| s.map().tiles.first().is_some_and(|t| t.headers_said.len() >= n);
        draw_until(&mut s, files(1));
        assert!(files(1)(&s), "the first date's header never landed");
        assert_eq!((said(&s), said_of(&s, "2000.tif")), (per_file, per_file), "{:?}", s.notices_since(mark));
        assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("hidden-1331")), "{:?}", s.notices_since(mark));
        // An edit made, then the next date shown and said: undoing and redoing the edit (whose
        // copy of the project predates that date) says nothing again.
        s.run("map.setTiles", &json!({"index": 0, "opacity": 0.5})).unwrap();
        s.run("time.goTo", &json!({"date": 2001})).unwrap();
        draw_until(&mut s, files(2));
        assert!(files(2)(&s), "the second date's header never landed");
        assert_eq!((said(&s), said_of(&s, "2001.tif")), (2 * per_file, per_file), "{:?}", s.notices_since(mark));
        for step in ["undo", "redo"] {
            assert!(s.run(&format!("edit.{step}"), &Value::Null).is_ok(), "{step}");
            s.notice_landed_rasters();
            assert_eq!(said(&s), 2 * per_file, "said again after {step}: {:?}", s.notices_since(mark));
        }
        s.run("time.goTo", &json!({"date": 2000})).unwrap();
        s.notice_landed_rasters();
        assert_eq!(s.map().tiles[0].headers_said.len(), 2);
        assert_eq!(said(&s), 2 * per_file, "said again for a date shown before: {:?}", s.notices_since(mark));
        assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("hidden-1331")), "{:?}", s.notices_since(mark));
    }
}

/// A dated series' date whose header lands after the slider moved on says what it leaves out
/// then, named by its file, once; the date shown when it lands says its own once too (#1331). A
/// clean series says nothing.
#[test]
fn a_dated_cog_series_says_a_date_whose_header_lands_after_the_slider_moved_on() {
    use rustgis_data::raster::cog::{Example, example_with};
    use std::sync::atomic::{AtomicBool, Ordering};
    let lossy = example_with(&Example { size: 64, tile: 16, classes: true, lossy: true, ..Example::default() });
    let clean = example_with(&Example { size: 64, tile: 16, ..Example::default() });
    for (file, per_file) in [(lossy, 3), (clean, 0)] {
        let gate = std::sync::Arc::new(AtomicBool::new(false));
        let (base, _) = serve_gated(file, true, Some(gate.clone()));
        let mut s = new_session(Project::default());
        let mark = s.notice_mark();
        let p = json!({"url": format!("{base}/{{YYYY}}.tif"), "kind": "cog", "name": "Series", "start": 2000, "end": 2001});
        s.run("map.addTiles", &p).unwrap();
        // Named by their files, alone or together (dates landing in one frame share a notice).
        let said_of =
            |s: &Session, file: &str| s.notices_since(mark).iter().filter(|n| n.text.contains(&format!("Series ({file})"))).count();
        // 2000's header is asked for (as drawing it does), and the slider moves on before any
        // landing check and before the header is in.
        let url = s.map().tiles[0].url.clone();
        assert!(matches!(rustgis_engine::render::rustgis_tiles::cog::info(&url), Ok(None)), "2000's header is in already");
        s.run("time.goTo", &json!({"date": 2001})).unwrap();
        gate.store(true, Ordering::Relaxed);
        let files = |s: &Session| s.map().tiles.first().is_some_and(|t| t.headers_said.len() >= 2);
        draw_until(&mut s, files);
        assert!(files(&s), "a header never landed: {:?}", s.map().tiles[0].headers_said);
        assert_eq!((said_of(&s, "2000.tif"), said_of(&s, "2001.tif")), (per_file, per_file), "{:?}", s.notices_since(mark));
        // Both said, nothing is kept waiting for them.
        assert!(s.map().tiles[0].headers_shown.is_empty(), "{:?}", s.map().tiles[0].headers_shown);
    }
}

/// An export of a dated series' time steps draws each date's file, and says what each one's header
/// leaves out, naming its file, once for each loss (#1331); a clean series says nothing.
#[test]
fn exporting_a_dated_cog_series_says_each_dates_header_losses() {
    use rustgis_data::raster::cog::{Example, example_with};
    let lossy = example_with(&Example { size: 64, tile: 16, classes: true, lossy: true, ..Example::default() });
    let clean = example_with(&Example { size: 64, tile: 16, ..Example::default() });
    // A lossy file's lines: its short colour table, its CLASS_ item, its class names not drawn.
    for (n, (file, per_file)) in [(lossy, 3), (clean, 0)].into_iter().enumerate() {
        let (base, _) = serve_ranges(file);
        let mut s = new_session(Project::default());
        let p = json!({"url": format!("{base}/{{YYYY}}.tif"), "kind": "cog", "name": "Series", "start": 2000, "end": 2002});
        let mark = s.notice_mark();
        s.run("map.addTiles", &p).unwrap();
        let zip = std::env::temp_dir().join(format!("rustgis-cog-series-{}-{n}.zip", std::process::id()));
        let r = s.run("time.export", &json!({"path": zip.display().to_string(), "width": 64, "height": 64})).unwrap();
        let _ = std::fs::remove_file(&zip);
        assert_eq!(r["frames"], 3, "{r}");
        s.notice_landed_rasters();
        let named = |s: &Session, file: &str| s.notices_since(mark).iter().filter(|n| n.text.contains(&format!("Series ({file})"))).count();
        for file in ["2000.tif", "2001.tif", "2002.tif"] {
            assert_eq!(named(&s, file), per_file, "{file}: {:?}", s.notices_since(mark));
        }
        if per_file == 0 {
            assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("Series")), "{:?}", s.notices_since(mark));
        }
    }
}

/// A map on Mars (#223): the body switcher puts a Mars basemap under it, its measurements and
/// scale are Mars', and the project keeps the body; back on the Earth the Mars basemap goes.
#[test]
#[expect(clippy::disallowed_methods, reason = "another body measures on its sphere")]
fn celestial_bodies_set_the_basemap_and_the_measurements() {
    let mut s = new_session(Project::default());
    let earth = |s: &mut Session| {
        s.run("raster.measure", &json!({"kind": "distance", "points": [[0, 0], [90, 0]]})).unwrap()["metres"].as_f64().unwrap()
    };
    let on_earth = earth(&mut s);
    let earth_scale = s.map().scale();
    s.run("map.addTiles", &json!({"url": "https://tile.openstreetmap.org/{z}/{x}/{y}.png", "id": "osm"})).unwrap();
    let v = s.run("map.body", &json!({"name": "Mars"})).unwrap();
    assert_eq!(v["body"], "mars");
    assert_eq!(s.map().body().id, "mars");
    // Mars' basemap replaces the Earth's.
    let tiles = s.run("map.tiles", &Value::Null).unwrap();
    let ids: Vec<&str> = tiles.as_array().unwrap().iter().filter_map(|t| t["id"].as_str()).collect();
    assert_eq!(ids, ["planet-mars-viking-mdim21"]);
    assert!(s.map().tiles.first().is_some_and(|t| t.tms));
    // The built-in basemap's Earth land isn't drawn on Mars: a plain background under its tiles.
    let (background, land, ..) = s.map().palette();
    assert_eq!(background, land);
    // A quarter of Mars' equator, on its sphere (the Earth's is on the ellipsoid, #2568), and the
    // scale of a smaller world.
    let on_mars = earth(&mut s);
    let k = rustgis_geom::Body::get("mars").ratio();
    assert!((on_earth - std::f64::consts::FRAC_PI_2 * 6_378_137.0).abs() < 1.0, "{on_earth}");
    assert!((on_mars - std::f64::consts::FRAC_PI_2 * 3_389_526.7).abs() < 1.0, "{on_mars}");
    assert!((s.map().scale() / earth_scale - k).abs() < 1e-9);
    let area = s.run("raster.measure", &json!({"kind": "area", "points": [[0, 0], [1, 0], [1, 1]]})).unwrap();
    // Leaving Mars without a new basemap still takes Mars' off.
    s.run("map.body", &json!({"name": "earth", "basemap": false})).unwrap();
    assert!(s.map().tiles.is_empty());
    let triangle = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 0.0]].map(|[x, y]| rustgis_geom::Coord::new(x, y));
    let ratio = area["squareMetres"].as_f64().unwrap() / rustgis_geom::geodesic_ring_area_m2(&triangle);
    assert!((ratio - k * k).abs() < 1e-9, "{ratio}");
    // Another of Mars' basemaps, named alone; saved and opened again, the map is still on Mars.
    s.run("map.body", &json!({"basemap": "mars-hillshade"})).unwrap();
    assert_eq!(s.map().body().id, "mars");
    assert_eq!(s.map().tiles.len(), 1);
    let text = serde_json::to_string(&s.project).unwrap();
    let p = Project::from_json(&text).unwrap();
    assert_eq!(p.maps.first().map(|m| m.body().id), Some("mars"));
    s.run("map.addTiles", &json!({"url": rustgis_map::planets::EARTH_BASEMAP.url, "id": "overlay", "overlay": true, "opacity": 0.5}))
        .unwrap();
    // Back on the Earth the planetary basemap becomes USGS Imagery, keeping overlays;
    // an Earth map saves no body.
    let earth_view = s.run("map.body", &json!({"name": "earth"})).unwrap();
    assert_eq!(earth_view["basemap"], "usgs-imagery");
    assert!(s.map().body().is_earth());
    let tiles = &s.map().tiles;
    assert_eq!(tiles.len(), 2);
    assert!(tiles.iter().any(|t| t.id == "overlay" && t.overlay && t.opacity == 0.5));
    let imagery = tiles.iter().find(|t| !t.overlay).unwrap();
    assert_eq!(imagery.id, rustgis_map::planets::EARTH_BASEMAP.id);
    assert_eq!(imagery.url, rustgis_map::planets::EARTH_BASEMAP.url);
    assert!(imagery.visible && !imagery.overlay && !imagery.tms);
    assert_eq!(imagery.max_zoom, 16);
    assert!(!serde_json::to_string(&s.project).unwrap().contains("\"body\""));
    // Undo goes back to Mars.
    assert!(s.run("edit.undo", &json!(null)).is_ok());
    assert_eq!(s.map().body().id, "mars");
    assert!(s.map().tiles.iter().any(|t| t.id == "planet-mars-hillshade"));
    assert!(s.map().tiles.iter().all(|t| t.id != "usgs-imagery"));
    // Bad names and mismatches are refused, and nothing changes.
    assert!(s.run("map.body", &json!({"name": "vulcan"})).is_err());
    assert!(s.run("map.body", &json!({"name": "moon", "basemap": "mars-hillshade"})).is_err());
    assert!(s.run("map.body", &json!({})).is_err());
    assert_eq!(s.map().body().id, "mars");
    let bodies = s.run("map.bodies", &Value::Null).unwrap();
    assert_eq!(bodies["body"], "mars");
    assert_eq!(bodies["bodies"].as_array().map(Vec::len), Some(rustgis_geom::BODIES.len()));
    // A basemap the map has no room for (overlays fill it) fails, and the map stays as it was:
    // on its body, with its tile layers.
    let mut full = new_session(Project::default());
    for i in 0..rustgis_map::tiles::MAX_TILE_LAYERS {
        full.run("map.addTiles", &json!({"url": format!("https://o{i}.example.com/{{z}}/{{x}}/{{y}}.png"), "overlay": true})).unwrap();
    }
    assert!(full.run("map.body", &json!({"name": "mars"})).is_err());
    assert!(full.map().body().is_earth());
    assert_eq!(full.map().tiles.len(), rustgis_map::tiles::MAX_TILE_LAYERS);
    // The Earth's new default is also atomic when there is no room for its imagery.
    full.run("map.body", &json!({"name": "moon", "basemap": false})).unwrap();
    assert!(full.run("map.body", &json!({"name": "earth"})).is_err());
    assert_eq!(full.map().body().id, "moon");
    assert_eq!(full.map().tiles.len(), rustgis_map::tiles::MAX_TILE_LAYERS);
    // A project naming an unknown body is on the Earth.
    let odd = text.replace("\"body\":\"mars\"", "\"body\":\"vulcan\"");
    assert_ne!(odd, text);
    let p = Project::from_json(&odd).unwrap();
    assert!(p.maps.first().is_some_and(|m| m.body().is_earth()));
    // Saved again, it keeps the body's id (a newer version's, say).
    assert!(serde_json::to_string(&p).unwrap().contains("\"body\":\"vulcan\""));
}

/// `map.effects` refuses brightness, contrast, saturation (-100 to 100) and sepia (0 to 100) past
/// their range or not a number, leaving the map's effects unchanged; values at the limits and in
/// range are taken with no notice, and `null` leaves the value as is (#4578).
#[test]
fn map_effects_refuses_out_of_range_or_non_number_values() {
    let mut s = new_session(Project::default());
    let post = |s: &Session| {
        let e = &s.map().view.effects;
        (e.brightness, e.contrast, e.saturation, e.sepia)
    };
    let mark = s.notice_mark();
    s.run("map.effects", &json!({"brightness": -100, "contrast": -100, "saturation": -100, "sepia": 0})).unwrap();
    assert_eq!(post(&s), (-100.0, -100.0, -100.0, 0.0));
    s.run("map.effects", &json!({"brightness": 100, "contrast": 100, "saturation": 100, "sepia": 100})).unwrap();
    assert_eq!(post(&s), (100.0, 100.0, 100.0, 100.0));
    s.run("map.effects", &json!({"brightness": 12.5, "contrast": "-30", "saturation": 45, "sepia": 25, "vignette": true})).unwrap();
    assert_eq!(post(&s), (12.5, -30.0, 45.0, 25.0));
    assert!(s.map().view.effects.vignette);
    s.run("map.effects", &json!({"brightness": null, "contrast": null, "saturation": null, "sepia": null})).unwrap();
    assert_eq!(post(&s), (12.5, -30.0, 45.0, 25.0));
    assert!(s.notices_since(mark).is_empty(), "in-range, limit and null values give no notice");

    let before = s.map().view.effects.clone();
    let depth = s.undo_depth();
    for (p, want) in [
        (json!({"brightness": -101}), "brightness -101: brightness takes -100 to 100"),
        (json!({"brightness": 150}), "brightness 150: brightness takes -100 to 100"),
        (json!({"brightness": "abc"}), r#"brightness "abc": brightness takes -100 to 100"#),
        (json!({"contrast": -100.5}), "contrast -100.5: contrast takes -100 to 100"),
        (json!({"contrast": 101}), "contrast 101: contrast takes -100 to 100"),
        (json!({"contrast": "abc"}), r#"contrast "abc": contrast takes -100 to 100"#),
        (json!({"saturation": -101}), "saturation -101: saturation takes -100 to 100"),
        (json!({"saturation": 101}), "saturation 101: saturation takes -100 to 100"),
        (json!({"saturation": "abc"}), r#"saturation "abc": saturation takes -100 to 100"#),
        (json!({"sepia": -20}), "sepia -20: sepia takes 0 to 100"),
        (json!({"sepia": 101}), "sepia 101: sepia takes 0 to 100"),
        (json!({"sepia": "abc"}), r#"sepia "abc": sepia takes 0 to 100"#),
        (json!({"sepia": true}), "sepia true: sepia takes 0 to 100"),
        (json!({"brightness": 5, "contrast": 5, "saturation": 5, "sepia": -1}), "sepia -1: sepia takes 0 to 100"),
        (json!({"reset": true, "vignette": false, "brightness": 150}), "brightness 150: brightness takes -100 to 100"),
    ] {
        assert_eq!(s.run("map.effects", &p).unwrap_err(), want, "{p}");
        assert_eq!(s.map().view.effects, before, "{p}: as it was");
        assert_eq!(s.undo_depth(), depth, "{p}: undo unchanged");
    }
}

/// An animation's frames fit the view at each keyframe into the frame, as a map export of the
/// same size does (#4225): with the view larger than the frames, a keyframe held still draws the
/// map export at the frames' size, pixel for pixel, not the middle of the view at the keyframe's
/// scale. So does a frame of another shape, one larger than the view, and one of its own size.
/// Its help lists each of its four parameters, the frame's limits in a note none of them drops.
#[test]
fn an_animation_frame_fits_the_view_at_its_keyframe() {
    let mut s = world();
    let help = s.registry.get("animation.export").map(|c| c.params).unwrap_or_default();
    let listed: Vec<_> = rustgis_engine::param_list(help).unwrap_or_default().iter().map(|p| (p.key, p.text)).collect();
    assert_eq!(
        listed,
        [
            ("path", r#""path": "*.zip""#),
            ("fps", r#""fps"?: 1..30"#),
            ("width", r#""width"?: px (64 to 1920, 640 by default)"#),
            ("height", r#""height"?: px (64 to 1080, 400 by default)"#)
        ]
    );
    assert!(help.ends_with("as share.exportMap does)"), "{help}");
    s.view_size = (1200.0, 720.0);
    s.run("map.goToXY", &json!({"lon": 10.0, "lat": 45.0, "scale": 20_000_000})).unwrap();
    s.run("animation.add", &Value::Null).unwrap();
    s.run("animation.add", &json!({"seconds": 1})).unwrap();
    let dir = std::env::temp_dir().join(format!("rustgis-animation-framing-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (w, h) in [(640u32, 400u32), (300, 300), (1600, 960), (1200, 720)] {
        let (zip, png) = (dir.join(format!("anim-{w}x{h}.zip")), dir.join(format!("map-{w}x{h}.png")));
        s.run("animation.export", &json!({"path": zip, "fps": 1, "width": w, "height": h})).unwrap();
        s.run("share.exportMap", &json!({"path": png, "width": w, "height": h})).unwrap();
        let frames = rustgis_data::zip::read(&std::fs::read(&zip).unwrap()).unwrap();
        let frame = rustgis_engine::render::decode_png(&frames.first().unwrap().1).unwrap();
        let map = rustgis_engine::render::decode_png(&std::fs::read(&png).unwrap()).unwrap();
        assert_eq!((frame.width(), frame.height()), (w, h));
        assert!(frame.data() == map.data(), "{w} × {h}: the first frame isn't the map export of that size");
    }
    // The view keeps its size: the frames are fitted, not drawn at a view of theirs.
    assert_eq!(s.view_size, (1200.0, 720.0));
    std::fs::remove_dir_all(dir).unwrap();
}

/// Frames that would need the map zoomed out past its farthest zoom to fit the view show only
/// its middle, and the animation says so once, with how much of the view they hold; frames that
/// fit say nothing (#4225).
#[test]
fn an_animation_says_when_its_frames_cant_fit_the_view() {
    let mut s = world();
    s.view_size = (1200.0, 720.0);
    let dir = std::env::temp_dir().join(format!("rustgis-animation-zoom-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    s.run("map.goToXY", &json!({"lon": 0.0, "lat": 0.0, "scale": 500_000_000})).unwrap();
    s.run("animation.add", &Value::Null).unwrap();
    s.run("animation.add", &json!({"seconds": 1})).unwrap();
    let said = |s: &mut Session, w: u32, h: u32| {
        let mark = s.notice_mark();
        s.run("animation.export", &json!({"path": dir.join(format!("a-{w}.zip")), "fps": 1, "width": w, "height": h})).unwrap();
        let said = s
            .notices_since(mark)
            .iter()
            .filter(|n| n.text.contains("can't zoom out"))
            .map(|n| (n.text.clone(), n.loss()))
            .collect::<Vec<_>>();
        // Each is the loss of the view's extent, which --strict, scripts and agents see.
        assert!(said.iter().all(|(_, code)| *code == Some(rustgis_data::loss::LossCode::DroppedViewExtent)), "{said:?}");
        said.into_iter().map(|(text, _)| text).collect::<Vec<_>>()
    };
    assert_eq!(
        said(&mut s, 640, 400),
        ["The animation: the map can't zoom out far enough to fit the view into 640 × 400 frames at every keyframe, so some frames show only the middle of the view, as little as 60% of its width and 63% of its height".to_string()]
    );
    // A frame of another shape is cut on the side that sets the fit only: 1920 × 64 frames hold
    // all of the view's width (more ground on both sides) and a part of its height.
    let wide = said(&mut s, 1920, 64);
    assert!(
        matches!(wide.as_slice(), [one] if one.contains("1920 × 64 frames") && one.ends_with("of its height") && !one.contains("width")),
        "{wide:?}"
    );
    // A frame the view's own size needs no zooming out.
    assert!(said(&mut s, 1200, 720).is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}
