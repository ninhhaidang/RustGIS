//! `layer.tone`: a raster or tile layer's own saturation, brightness and contrast (#5200).

use rustgis_data::loss::LossCode;
use rustgis_map::effects::Tone;
use rustgis_map::tiles::{TileKind, TileLayer};
use serde_json::{Value, json};

use crate::Session;
use crate::project::Project;

const TILES: &str = "https://tiles.example/{z}/{x}/{y}.png";

/// The sample world with the hill DEM and a tile layer, `OSM`: the session and the DEM's id.
fn with_layers() -> (Session, u32) {
    let mut s = super::world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": super::dem_b64()})).unwrap();
    s.map_mut().tiles.push(TileLayer::new("OSM", TileKind::Raster, TILES));
    let dem = s.map().layers.iter().find(|l| l.is_raster()).unwrap().id;
    (s, dem)
}

fn tone(saturation: f64, brightness: f64, contrast: f64) -> Option<Tone> {
    Some(Tone { saturation, brightness, contrast })
}

/// It sets, changes and removes a raster's tone, one undo step each, and leaves nothing in the
/// file once it is off.
#[test]
fn layer_tone_sets_changes_and_removes_a_rasters_tone() {
    let (mut s, dem) = with_layers();
    let of = |s: &Session| s.map().layer(dem).unwrap().tone;
    let r = s.run("layer.tone", &json!({"layer": dem, "saturation": -100})).unwrap();
    assert_eq!(r["tone"], json!({"saturation": -100.0, "brightness": 0.0, "contrast": 0.0}));
    assert_eq!(serde_json::to_value(&s.project).unwrap()["requires"], json!(["layer-tone"]));
    // A key left out, or null, keeps its value; the active layer is the default.
    s.active_layer = Some(dem);
    s.run("layer.tone", &json!({"brightness": "25", "saturation": null})).unwrap();
    assert_eq!(of(&s), tone(-100.0, 25.0, 0.0));
    assert!(s.map().layers.iter().filter(|l| l.id != dem).all(|l| l.tone.is_none()) && s.map().tiles[0].tone.is_none());
    let info = s.run("info.project", &Value::Null).unwrap().to_string();
    assert!(info.contains(r#""tone":{"#), "{info}");
    // All back at 0, it is off.
    let r = s.run("layer.tone", &json!({"layer": "dem", "saturation": 0, "brightness": 0})).unwrap();
    assert_eq!((of(&s), &r["tone"]), (None, &Value::Null));
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(saved.get("requires").is_none() && !saved.to_string().contains(r#""tone""#));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(of(&s), tone(-100.0, 25.0, 0.0));
    s.run("layer.tone", &json!({"layer": dem, "reset": true})).unwrap();
    assert_eq!(of(&s), None);
}

/// A tile layer is named as a raster is, or by its index; picked in the Layers pane, it is the
/// default. `map.tiles` lists its tone.
#[test]
fn layer_tone_takes_a_tile_layer_by_its_name_or_index() {
    let (mut s, dem) = with_layers();
    s.run("layer.tone", &json!({"layer": "osm", "saturation": -100})).unwrap();
    assert_eq!(s.map().tiles[0].tone, tone(-100.0, 0.0, 0.0));
    assert_eq!(serde_json::to_value(&s.project).unwrap()["requires"], json!(["layer-tone"]));
    assert_eq!(s.run("map.tiles", &Value::Null).unwrap()[0]["tone"]["saturation"], json!(-100.0));
    s.run("layer.tone", &json!({"index": 0, "contrast": 10})).unwrap();
    s.run("map.selectTiles", &json!({"index": 0})).unwrap();
    s.run("layer.tone", &json!({"brightness": 5})).unwrap();
    assert_eq!(s.map().tiles[0].tone, tone(-100.0, 5.0, 10.0));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.map().tiles[0].tone, tone(-100.0, 0.0, 10.0));
    // A name more than one of them has is refused, not guessed.
    s.map_mut().layer_mut(dem).unwrap().name = "OSM".into();
    let err = s.run("layer.tone", &json!({"layer": "OSM", "contrast": 1})).unwrap_err();
    assert!(err.contains("more than one raster or tile layer is named 'OSM'"), "{err}");
    s.run("layer.tone", &json!({"layer": dem, "contrast": 1})).unwrap();
    assert_eq!((s.map().layer(dem).unwrap().tone, s.map().tiles[0].tone), (tone(0.0, 0.0, 1.0), tone(-100.0, 0.0, 10.0)));
    // So is one two rasters have.
    s.map_mut().tiles.clear();
    s.run("layer.addDataBytes", &json!({"fileName": "other.tif", "data": super::dem_b64()})).unwrap();
    s.map_mut().layers.iter_mut().filter(|l| l.name == "other").for_each(|l| l.name = "osm".into());
    let err = s.run("layer.tone", &json!({"layer": "OSM", "contrast": 3})).unwrap_err();
    assert!(err.contains("more than one raster or tile layer is named 'OSM'"), "{err}");
    // A map of tile layers alone takes it too; one with neither says so.
    let mut s = Session::new(Project::default());
    assert!(s.run("layer.tone", &json!({"saturation": 1})).unwrap_err().contains("and the map has none"));
    s.map_mut().tiles.push(TileLayer::new("OSM", TileKind::Raster, TILES));
    s.run("layer.tone", &json!({"layer": "OSM", "saturation": 1})).unwrap();
}

/// The layer a plan binds is the one changed: the raster of a name a feature layer has too.
#[test]
fn a_plan_binds_the_raster_the_tone_changes() {
    let (mut s, dem) = with_layers();
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    s.map_mut().layer_mut(cities).unwrap().name = "dem".into();
    let first = s.map().layer_by_name("dem").unwrap().id;
    if first == dem {
        s.map_mut().layers.reverse();
    }
    assert_eq!(s.map().layer_by_name("dem").unwrap().id, cities, "the feature layer comes first");
    let params = json!({"layer": "dem", "contrast": 5});
    let bound = crate::cmd::effects::tone_inputs(&crate::cmd::InputSource::input_context(&s), &params).unwrap().layers;
    assert_eq!(bound, [(s.map().instance_id(), dem)]);
    s.run("layer.tone", &params).unwrap();
    assert_eq!(s.map().layer(dem).unwrap().tone, tone(0.0, 0.0, 5.0));
}

#[test]
fn a_tone_that_cant_be_drawn_is_refused_and_changes_nothing() {
    let (mut s, dem) = with_layers();
    s.run("layer.tone", &json!({"layer": dem, "contrast": 2})).unwrap();
    let depth = s.undo_depth();
    for (bad, says) in [
        (json!({"layer": dem, "saturation": -101}), "saturation is -100 to 100"),
        (json!({"layer": dem, "brightness": 1e20}), "brightness is -100 to 100"),
        (json!({"layer": "OSM", "contrast": 100.5}), "contrast is -100 to 100"),
        (json!({"layer": dem, "contrast": "more"}), "contrast is a number"),
        (json!({"layer": dem, "contrast": false}), "contrast is a number"),
        (json!({"layer": dem, "contrast": [1]}), "contrast is a number"),
        (json!({"layer": dem, "reset": 1}), "reset is true or false"),
        (json!({"layer": dem, "reset": true, "contrast": 1}), "contrast can't be given with \"reset\": true"),
        (json!({"layer": dem}), "give saturation, brightness or contrast"),
        (json!({"layer": dem, "index": 0, "contrast": 1}), "give layer or index, not both"),
        (json!({"index": 1, "contrast": 1}), "no tile layer at that index"),
        (json!({"index": -1, "contrast": 1}), "no tile layer at that index"),
        (json!({"layer": "Nowhere", "contrast": 1}), "no layer named 'Nowhere'"),
        (json!({"layer": "Countries", "contrast": 1}), "'Countries' is a feature layer: a tone is for raster layers and tile layers"),
    ] {
        let err = s.run("layer.tone", &bad).expect_err(&bad.to_string());
        assert!(err.contains(says), "{bad}: {err}");
    }
    assert_eq!((s.map().layer(dem).unwrap().tone, s.undo_depth()), (tone(0.0, 0.0, 2.0), depth), "nothing changed");
}

/// Copy Symbology takes the tone with a raster's blend, and a copy of the layer keeps it.
#[test]
fn a_pasted_symbology_and_a_copied_layer_keep_the_tone() {
    let (mut s, dem) = with_layers();
    s.run("layer.addDataBytes", &json!({"fileName": "other.tif", "data": super::dem_b64()})).unwrap();
    let other = s.map().layers.iter().find(|l| l.name == "other").unwrap().id;
    s.run("layer.tone", &json!({"layer": dem, "saturation": -60})).unwrap();
    s.run("layer.copySymbology", &json!({"layer": dem})).unwrap();
    s.run("layer.pasteSymbology", &json!({"layer": other})).unwrap();
    assert_eq!(s.map().layer(other).unwrap().tone, tone(-60.0, 0.0, 0.0));
    s.run("layer.copy", &json!({"layer": other})).unwrap();
    s.run("layer.paste", &Value::Null).unwrap();
    assert_eq!(s.map().layers.iter().filter(|l| l.tone == tone(-60.0, 0.0, 0.0)).count(), 3);
}

/// The fixture opens with its tile layer's tone, saying nothing, and saves as it was. One edited
/// by hand out of range is held to it, on a tile layer and on a raster, and one saved with a
/// feature layer isn't drawn: each is said.
#[test]
fn a_saved_tone_opens_and_one_not_drawn_as_saved_is_said() {
    let text = include_str!("../../../../schema/fixtures/layer_tone.rgis");
    let mut p = Project::from_json(text).unwrap();
    assert_eq!(p.maps[0].tiles[0].tone, tone(-100.0, 25.0, 0.0));
    let said = |p: &mut Project| -> Vec<(Option<LossCode>, String)> {
        p.take_read_notices(&crate::project::ALL_PARTS).into_iter().map(|n| (n.loss, n.text.english())).collect()
    };
    assert_eq!(said(&mut p), []);
    let saved = serde_json::to_value(&p).unwrap();
    assert_eq!(saved["requires"], json!(["layer-tone"]));
    assert_eq!(saved["maps"][0]["tiles"][0]["tone"], json!({"saturation": -100.0, "brightness": 25.0}), "a 0 is left out");

    let mut text: Value = serde_json::from_str(text).unwrap();
    text["maps"][0]["tiles"][0]["tone"] = json!({"saturation": -250});
    let mut p = Project::from_json(&text.to_string()).unwrap();
    assert_eq!(p.maps[0].tiles[0].tone, tone(-100.0, 0.0, 0.0));
    let held = "Layer tone: 1 tile coverage or numeric setting(s) removed or brought into range while opening the project (\"Imagery\")";
    assert_eq!(said(&mut p), [(Some(LossCode::ChangedRepaired), held.to_string())]);
    // An opacity out of range is said with its code too.
    text["maps"][0]["tiles"][0]["tone"] = json!({"saturation": -100});
    text["maps"][0]["tiles"][0]["opacity"] = json!(7);
    let mut p = Project::from_json(&text.to_string()).unwrap();
    assert_eq!(said(&mut p), [(Some(LossCode::ChangedRepaired), held.to_string())]);

    let (mut s, dem) = with_layers();
    s.map_mut().layer_mut(dem).unwrap().tone = tone(0.0, 300.0, 0.0);
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    s.map_mut().layer_mut(cities).unwrap().tone = tone(-10.0, 0.0, 0.0);
    let said: Vec<_> =
        crate::project::label_losses::effect_notices(s.map().layers.iter()).into_iter().map(|(code, t)| (code, t.english())).collect();
    let held = "1 layer(s) ('dem'): the tone's saturation, brightness or contrast is out of range, so it is drawn held to its range (the next change to the tone keeps that)";
    let features = "1 layer(s) ('Cities'): a feature layer takes no tone, so the one saved with it isn't drawn (layer.tone with \"reset\": true clears it)";
    assert_eq!(said, [held, features].map(|t| (LossCode::ChangedRepaired, t.to_string())));
    s.run("layer.tone", &json!({"layer": dem, "contrast": 5})).unwrap();
    assert_eq!(s.map().layer(dem).unwrap().tone, tone(0.0, 100.0, 5.0));
    s.run("layer.tone", &json!({"layer": "Cities", "reset": true})).unwrap();
    assert_eq!(s.map().layer(cities).unwrap().tone, None);
    // On a map of feature layers alone too, where the command is offered only for that.
    let mut s = super::world();
    assert!(s.run("layer.tone", &json!({"layer": "Cities", "reset": true})).unwrap_err().contains("the map has none"));
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    s.map_mut().layer_mut(cities).unwrap().tone = tone(-10.0, 0.0, 0.0);
    s.run("layer.tone", &json!({"layer": "Cities", "reset": true})).unwrap();
    assert_eq!(s.map().layer(cities).unwrap().tone, None);
}

/// A COG tile layer read into a raster keeps its tone, but not one that changes nothing.
#[test]
fn a_cog_layer_read_as_a_raster_keeps_a_tone_that_shows() {
    let read = |t: Option<Tone>| {
        let mut m = rustgis_map::Map::new("Map");
        let mut cog = TileLayer::new("Cog", TileKind::Cog, "https://tiles.example/a.tif");
        cog.tone = t;
        m.tiles.push(cog);
        crate::cmd::tiles::cog_tiles_to_rasters(&mut m, |_| {});
        m.layers.iter().find(|l| l.name == "Cog").expect("a raster layer").tone
    };
    assert_eq!(read(tone(-40.0, 0.0, 0.0)), tone(-40.0, 0.0, 0.0));
    assert_eq!(read(tone(0.0, 300.0, 0.0)), tone(0.0, 300.0, 0.0), "kept as saved, drawn held, and said");
    assert_eq!(read(tone(0.0, 0.0, 0.0)), None);
}

/// The archive Raster To PMTiles writes is in the layer's tone, as in its style and opacity.
#[test]
fn raster_tiles_are_written_in_the_layers_tone() {
    let (s, dem) = with_layers();
    let raster = s.map().layer(dem).unwrap().raster.as_ref().unwrap();
    let write = |t: Option<Tone>| {
        crate::render::raster_export::export_within(raster, false, t, 14, 14, 1.0, &rustgis_data::capped::Limit::none()).unwrap()
    };
    assert_eq!(write(None), write(Some(Tone::default())));
    assert_ne!(write(None), write(tone(0.0, 60.0, 0.0)));
}
