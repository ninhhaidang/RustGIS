//! `layer.tone`: a raster or tile layer's own saturation, brightness and contrast (#5200).

use rustgis_data::loss::LossCode;
use rustgis_map::effects::{Tone, ToneMask};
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
    Some(Tone { saturation, brightness, contrast, mask: None })
}

/// It sets, changes and removes a raster's tone, one undo step each, and leaves nothing in the
/// file once it is off.
#[test]
fn layer_tone_sets_changes_and_removes_a_rasters_tone() {
    let (mut s, dem) = with_layers();
    let of = |s: &Session| s.map().layer(dem).unwrap().tone.clone();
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
    assert_eq!((&s.map().layer(dem).unwrap().tone, &s.map().tiles[0].tone), (&tone(0.0, 0.0, 1.0), &tone(-100.0, 0.0, 10.0)));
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
    // And its mask's polygon layer, by name or id.
    let countries = s.map().layer_by_name("Countries").unwrap().id;
    for by in [json!("Countries"), json!(countries)] {
        let params = json!({"layer": "dem", "mask": {"layer": by}});
        let bound = crate::cmd::effects::tone_inputs(&crate::cmd::InputSource::input_context(&s), &params).unwrap().layers;
        assert_eq!(bound, [dem, countries].map(|id| (s.map().instance_id(), id)));
    }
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
        (json!({"layer": dem, "mask": "Countries"}), "mask is {\"layer\": a polygon layer"),
        (json!({"layer": dem, "mask": {}}), "a tone's mask names its polygon layer"),
        (json!({"layer": dem, "mask": {"layer": "Cities"}}), "no polygon layer 'Cities'"),
        (json!({"layer": dem, "mask": {"layer": dem}}), "no polygon layer"),
        (json!({"layer": dem, "mask": {"layer": "Countries", "blur": 1}}), "a tone's mask has no 'blur'"),
        (json!({"layer": dem, "mask": {"layer": "Countries", "inside": "maybe"}}), "inside is true or false"),
        (json!({"layer": dem, "mask": {"layer": "Countries", "feather": -1}}), "feather is 0 to 50 mm"),
        (json!({"layer": dem, "mask": {"layer": "Countries", "feather": 51}}), "feather is 0 to 50 mm"),
        (json!({"layer": dem, "mask": {"layer": "Countries", "feather": "NaN"}}), "feather is "),
        (json!({"layer": dem, "mask": {"layer": "Countries", "feather": true}}), "feather is a number of millimetres"),
        (json!({"layer": "OSM", "mask": {"layer": "Countries"}}), "give saturation, brightness or contrast with it"),
        (json!({"layer": dem, "contrast": 0, "mask": {"layer": "Countries"}}), "give saturation, brightness or contrast with it"),
        (json!({"layer": dem, "reset": true, "mask": {"layer": "Countries"}}), "mask can't be given with \"reset\": true"),
        (json!({"layer": dem, "index": 0, "contrast": 1}), "give layer or index, not both"),
        (json!({"index": 1, "contrast": 1}), "no tile layer at that index"),
        (json!({"index": -1, "contrast": 1}), "no tile layer at that index"),
        (json!({"layer": "Nowhere", "contrast": 1}), "no layer named 'Nowhere'"),
        (json!({"layer": "Countries", "contrast": 1}), "'Countries' is a feature layer: a tone is for raster layers and tile layers"),
    ] {
        let err = s.run("layer.tone", &bad).expect_err(&bad.to_string());
        assert!(err.contains(says), "{bad}: {err}");
    }
    assert_eq!((&s.map().layer(dem).unwrap().tone, s.undo_depth()), (&tone(0.0, 0.0, 2.0), depth), "nothing changed");
}

fn mask(layer: &str, inside: bool, feather: f64) -> Option<ToneMask> {
    Some(ToneMask { layer: layer.into(), inside, feather })
}

/// Every tone's mask on the map in view: its layers', then its tile layers'.
fn masks(s: &Session) -> Vec<Option<ToneMask>> {
    let m = s.map();
    m.layers.iter().map(|l| &l.tone).chain(m.tiles.iter().map(|t| &t.tone)).flatten().map(|t| t.mask.clone()).collect()
}

/// A mask is given with a tone or after it, by the polygon layer's name or id, kept by a change of
/// the other settings, and taken off by null, `reset` or all of them at 0, which says so.
#[test]
fn layer_tone_is_masked_by_a_polygon_layer() {
    let (mut s, dem) = with_layers();
    let countries = s.map().layer_by_name("Countries").unwrap().id;
    let outside = json!({"layer": "countries", "inside": false, "feather": "3"});
    let r = s.run("layer.tone", &json!({"layer": dem, "saturation": -100, "mask": outside})).unwrap();
    assert_eq!(r["tone"]["mask"], json!({"layer": "Countries", "inside": false, "feather": 3.0}));
    s.run("layer.tone", &json!({"layer": dem, "brightness": 20})).unwrap();
    assert_eq!(s.map().layer(dem).unwrap().tone, Some(Tone { mask: mask("Countries", false, 3.0), ..tone(-100.0, 20.0, 0.0).unwrap() }));
    s.run("layer.tone", &json!({"layer": "OSM", "saturation": -100})).unwrap();
    s.run("layer.tone", &json!({"layer": "OSM", "mask": {"layer": countries}})).unwrap();
    assert_eq!(masks(&s), [mask("Countries", false, 3.0), mask("Countries", true, 0.0)]);
    let saved = serde_json::to_value(&s.project).unwrap();
    assert_eq!(saved["requires"], json!(["layer-tone", "layer-tone-mask"]));
    let opened = Project::from_json(&saved.to_string()).unwrap();
    assert_eq!(opened.maps[0].layer(dem).unwrap().tone, s.map().layer(dem).unwrap().tone);
    s.run("layer.tone", &json!({"layer": dem, "mask": null})).unwrap();
    s.run("layer.tone", &json!({"layer": "OSM", "reset": true})).unwrap();
    assert_eq!(masks(&s), [None]);
    s.run("layer.tone", &json!({"layer": dem, "mask": {"layer": "Countries"}})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.tone", &json!({"layer": dem, "saturation": 0, "brightness": 0})).unwrap();
    assert_eq!(s.map().layer(dem).unwrap().tone, None);
    let off = "dem: the tone is taken off, and its mask with it";
    assert!(s.notices_since(mark).iter().any(|n| n.loss == Some(LossCode::DroppedMask) && n.text == off));
    // By its id, only the layer its name finds.
    let twin = s.map().layer(countries).unwrap().clone();
    s.map_mut().add_layer(twin);
    let ids: Vec<u32> = s.map().layers.iter().filter(|l| l.name == "Countries").map(|l| l.id).collect();
    let mut by = |id: u32| s.run("layer.tone", &json!({"layer": dem, "contrast": 5, "mask": {"layer": id}}));
    assert!(by(ids[1]).unwrap_err().contains("another polygon layer is named 'Countries'"));
    by(ids[0]).unwrap();
}

/// The mask follows its polygon layer's name, and goes with the layer: said, and undone with it.
#[test]
fn a_tones_mask_follows_its_polygon_layers_rename_and_removal() {
    let (mut s, dem) = with_layers();
    for layer in [json!(dem), json!("OSM")] {
        s.run("layer.tone", &json!({"layer": layer, "saturation": -100, "mask": {"layer": "Countries", "inside": false}})).unwrap();
    }
    s.run("layer.rename", &json!({"layer": "Countries", "name": "Study area"})).unwrap();
    let both = [mask("Study area", false, 0.0), mask("Study area", false, 0.0)];
    assert_eq!(masks(&s), both);
    // The tile layer is masked by it too: one notice says both.
    s.map_mut().tiles[0].mask = Some("Study area".into());
    let mark = s.notice_mark();
    s.run("layer.remove", &json!({"layer": "Study area"})).unwrap();
    assert_eq!(masks(&s), [None, None]);
    let text = "2 layer(s) had their tone masked by the removed layer 'Study area': the mask is taken off, so the tone covers them whole";
    let said: Vec<String> =
        s.notices_since(mark).iter().filter(|n| n.loss == Some(LossCode::DroppedMask)).map(|n| n.text.clone()).collect();
    assert!(said.len() == 1 && said[0].ends_with(&format!("; {text}")), "{said:?}");
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(masks(&s), both);
}

/// A copy, a pasted symbology and a layer file keep the mask where the map has its polygon layer,
/// under the name it has there; elsewhere it is taken off, and said.
#[test]
fn a_tones_mask_goes_where_its_polygon_layer_does() {
    let (mut s, dem) = with_layers();
    s.run("layer.tone", &json!({"layer": dem, "saturation": -100, "mask": {"layer": "Countries"}})).unwrap();
    let file = serde_json::to_string(s.map().layer(dem).unwrap()).unwrap();
    s.run("layer.copySymbology", &json!({"layer": dem})).unwrap();
    // Copied with its mask layer, by the copy's name.
    s.run("layer.copy", &json!({"layer": [dem, "Countries"]})).unwrap();
    s.run("layer.paste", &Value::Null).unwrap();
    let copy = s.map().layers.iter().map(|l| &l.name).find(|n| n.starts_with("Countries ")).unwrap().clone();
    assert_eq!(masks(&s).iter().filter(|m| **m == mask(&copy, true, 0.0)).count(), 1);
    crate::cmd::layer::add_layer_text(&mut s, &file).unwrap();
    assert_eq!(masks(&s).iter().filter(|m| **m == mask("Countries", true, 0.0)).count(), 2);
    s.run("layer.copy", &json!({"layer": dem})).unwrap();
    s.run("map.new", &json!({"name": "Second"})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.paste", &Value::Null).unwrap();
    let pasted = s.map().layers.iter().find(|l| l.is_raster()).unwrap().id;
    assert_eq!(s.map().layer(pasted).unwrap().tone, tone(-100.0, 0.0, 0.0));
    s.run("layer.pasteSymbology", &json!({"layer": pasted})).unwrap();
    crate::cmd::layer::add_layer_text(&mut s, &file).unwrap();
    assert_eq!(masks(&s), [None, None]);
    let said: Vec<String> =
        s.notices_since(mark).iter().filter(|n| n.loss == Some(LossCode::DroppedMask)).map(|n| n.text.to_string()).collect();
    assert_eq!(
        said,
        [
            "dem's tone lost its mask and covers the whole layer: Second has no polygon layer by that name",
            "Paste Symbology: this map has no polygon layer 'Countries', which its tone is masked by, so the tone covers the whole layer",
            "dem (2): this map has no polygon layer 'Countries', which its tone is masked by, so the tone covers the whole layer",
        ]
    );
}

/// A layer that loses its own mask and its tone's hears of both, and is returned once.
#[test]
fn a_paste_says_apart_which_mask_was_lost() {
    let (mut s, dem) = with_layers();
    s.run("layer.tone", &json!({"layer": dem, "saturation": -100, "mask": {"layer": "Countries"}})).unwrap();
    s.map_mut().layer_mut(dem).unwrap().mask = Some("Countries".into());
    s.run("layer.copy", &json!({"layer": dem})).unwrap();
    s.run("map.new", &json!({"name": "Second"})).unwrap();
    let mark = s.notice_mark();
    assert_eq!(s.run("layer.paste", &Value::Null).unwrap()["unmasked"], json!(["dem"]));
    let said = s.notices_since(mark).iter().find(|n| n.loss == Some(LossCode::DroppedMask)).unwrap().text.to_string();
    assert_eq!(
        said,
        "dem lost its mask: Second has no polygon layer by that name; dem's tone lost its mask and covers the whole layer: Second has no polygon layer by that name"
    );
}

/// A mobile package keeps a hidden polygon layer, still hidden, for what it masks: a tone, a layer
/// or a tile layer. The other hidden layers stay out.
#[test]
fn a_mobile_package_keeps_the_hidden_layer_a_mask_names() {
    let packed = |mask_it: &dyn Fn(&mut Session, u32)| {
        let (mut s, dem) = with_layers();
        s.map_mut().layers.iter_mut().filter(|l| !l.is_raster()).for_each(|l| l.visible = false);
        mask_it(&mut s, dem);
        let (_, bytes) = crate::cmd::items::item_bytes(&mut s, "mobilePackage", &json!({})).unwrap();
        let map = rustgis_data::zip::read_matching(&bytes, |n| n.ends_with(".rgismap")).unwrap().remove(0).1;
        let map: Value = serde_json::from_slice(&map).unwrap();
        let layers = map["layers"].as_array().unwrap();
        layers.iter().map(|l| (l["name"].as_str().unwrap().to_string(), l["visible"] != json!(false))).collect::<Vec<_>>()
    };
    let toned = Some(Tone { mask: mask("countries", false, 2.0), ..tone(-100.0, 0.0, 0.0).unwrap() });
    let alone = [("dem".to_string(), true)];
    let with = [alone[0].clone(), ("Countries".to_string(), false)];
    assert_eq!(packed(&|_, _| ()), alone);
    assert_eq!(packed(&|s, dem| s.map_mut().layer_mut(dem).unwrap().tone = toned.clone()), with);
    assert_eq!(packed(&|s, dem| s.map_mut().layer_mut(dem).unwrap().mask = Some("Countries".into())), with);
    assert_eq!(packed(&|s, _| s.map_mut().tiles[0].tone = toned.clone()), with);
    // A hidden tile layer is packed too, and may be shown there.
    let hidden = |s: &mut Session, _| {
        s.map_mut().tiles[0].tone = toned.clone();
        s.map_mut().tiles[0].visible = false;
    };
    assert_eq!(packed(&hidden), with);
}

/// Hosted imagery refuses a masked tone, as Raster To PMTiles does, and a web map draws a masked
/// raster, or its tone, whole and says so.
#[test]
fn a_raster_shared_alone_says_its_mask_is_lost() {
    let shared = |mask_it: &dyn Fn(&mut rustgis_map::Layer)| {
        let (mut s, dem) = with_layers();
        mask_it(s.map_mut().layer_mut(dem).unwrap());
        let tiles = crate::cmd::deeplearning::hosted_bytes(&mut s, &json!({"layer": "dem", "maxZoom": 10}));
        let mark = s.notice_mark();
        let page = crate::cmd::sharing::share_bytes(&mut s, "webMap", &json!({})).unwrap().1;
        let lost: Vec<String> =
            s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedMask)).map(|n| n.text.clone()).collect();
        (tiles.map(drop), page, lost)
    };
    let bright = |mask| Some(Tone { mask, ..tone(0.0, 60.0, 0.0).unwrap() });
    let whole = shared(&|l| l.tone = bright(None));
    assert_eq!((whole.0, whole.2), (Ok(()), vec![]));
    let said = ["dem: drawn or toned whole in the web map, which takes no masks"];
    let toned = shared(&|l| l.tone = bright(mask("Countries", true, 0.0)));
    assert!(toned.0.unwrap_err().contains("the layer's tone is masked by the polygons of 'Countries'"));
    assert_eq!(toned.2, said);
    assert!(toned.1 == whole.1, "toned whole");
    assert_eq!(shared(&|l| l.mask = Some("Countries".into())).2, said);
}

/// Web tiles are refused for a raster that shapes or another raster's values mask, by Hosted Imagery
/// and by Raster To PMTiles; a mask that names no layer of the map hides nothing.
#[test]
fn web_tiles_are_refused_for_a_masked_raster() {
    let tiled = |by: &str, mask: Value| {
        let (mut s, dem) = with_layers();
        let mut slope = s.map().layer(dem).unwrap().clone();
        slope.name = "slope".into();
        s.map_mut().add_layer(slope);
        s.run("layer.mask", &json!({"layer": dem, "mask": mask})).unwrap();
        let hosted = |s: &mut Session| crate::cmd::deeplearning::hosted_bytes(s, &json!({"layer": "dem", "maxZoom": 10})).map(drop);
        let want = format!("'dem' is masked by '{by}', which web tiles can't take");
        assert!(hosted(&mut s).unwrap_err().contains(&want), "{by}");
        s.queue_gp_files = true;
        let tool = json!({"tool": "rasterToPmtiles", "params": {"input": "dem", "minZoom": 0, "maxZoom": 0}});
        assert!(s.run("gp.run", &tool).unwrap_err().contains(&want), "{by}");
        s.map_mut().layers.retain(|l| l.name != by);
        hosted(&mut s).unwrap();
    };
    tiled("Countries", json!("Countries"));
    tiled("slope", json!({"raster": "slope", "min": 0}));
}

/// The fixture opens with its tone's mask and saves as it was; a feather edited by hand out of
/// range is held to it.
#[test]
fn a_saved_tone_mask_opens_as_saved() {
    let text = include_str!("../../../../schema/fixtures/layer_tone_mask.rgis");
    let p = Project::from_json(text).unwrap();
    assert_eq!(p.maps[0].tiles[0].tone, Some(Tone { mask: mask("Study area", false, 3.0), ..tone(-100.0, 0.0, 0.0).unwrap() }));
    let (text, saved): (Value, _) = (serde_json::from_str(text).unwrap(), serde_json::to_value(&p).unwrap());
    assert_eq!(saved["requires"], text["requires"]);
    assert_eq!(saved["maps"][0]["tiles"][0]["tone"], text["maps"][0]["tiles"][0]["tone"]);
    let far = text.to_string().replace("3.0", "900.0");
    let p = Project::from_json(&far).unwrap();
    assert_eq!(p.maps[0].tiles[0].tone.as_ref().unwrap().mask, mask("Study area", false, 50.0));
}

/// A project or a map file whose tone is masked by no polygon layer of its map opens with the mask
/// kept, and the tone covering the whole layer is said.
#[test]
fn a_tone_saved_with_a_mask_its_map_lacks_is_said() {
    let text = include_str!("../../../../schema/fixtures/layer_tone_mask.rgis");
    let lost = |p: &mut Project| -> Vec<String> {
        let read = p.take_read_notices(&crate::project::ALL_PARTS).into_iter();
        read.filter(|n| n.loss == Some(LossCode::DroppedMask)).map(|n| n.text.english()).collect()
    };
    let mut whole = Project::from_json(text).unwrap();
    whole.maps[0].add_dataset(rustgis_data::Dataset::new("Study area", rustgis_data::GeometryType::Polygon, vec![]));
    assert_eq!(lost(&mut Project::from_json(&serde_json::to_string(&whole).unwrap()).unwrap()), [""; 0]);
    let mut text: Value = serde_json::from_str(text).unwrap();
    text["maps"][0]["tiles"][0]["tone"]["mask"]["layer"] = json!("Gone");
    let mut p = Project::from_json(&text.to_string()).unwrap();
    let name = p.maps[0].tiles[0].name.clone();
    let want = format!("1 layer(s) ('{name}'): the tone is masked by 'Gone', not a polygon layer of the map, so it covers the whole layer");
    assert_eq!(lost(&mut p), [want.as_str()]);
    assert_eq!(p.maps[0].tiles[0].tone.as_ref().unwrap().mask, mask("Gone", false, 3.0));

    let path = std::env::temp_dir().join(format!("rustgis-5200-mask-{}.rgismap", std::process::id()));
    let mut s = Session::new(p);
    s.run("map.save", &json!({"path": path})).unwrap();
    let file = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let mark = s.notice_mark();
    s.run("map.import", &json!({"text": file})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.loss() == Some(LossCode::DroppedMask) && n.text == want));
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
    let held = "Layer tone: 1 tile coverage, legend, hidden layer or numeric setting(s) left out or brought into range while opening the project (\"Imagery\")";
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
    let held = "1 layer(s) ('dem'): the tone's saturation, brightness, contrast or mask feather is out of range, so it is drawn held to its range (the next change to the tone keeps that)";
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
        m.layers.iter().find(|l| l.name == "Cog").expect("a raster layer").tone.clone()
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
        crate::render::raster_export::export_within(raster, false, t.as_ref(), 14..=14, 1.0, false, &rustgis_data::capped::Limit::none())
    };
    assert_eq!(write(None).unwrap(), write(Some(Tone::default())).unwrap());
    assert_ne!(write(None).unwrap(), write(tone(0.0, 60.0, 0.0)).unwrap());
    // Tiles have no page for a mask's edge to fade on.
    let err = write(Some(Tone { mask: mask("Area", true, 0.0), ..tone(0.0, 60.0, 0.0).unwrap() })).unwrap_err();
    assert!(err.contains("the layer's tone is masked by the polygons of 'Area'"), "{err}");
}
