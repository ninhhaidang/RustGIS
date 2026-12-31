//! `layer.mask` by a raster's values (#3147).

use rustgis_map::effects::ValueMask;
use serde_json::{Value, json};

use rustgis_engine::Session;

/// The sample world with the hill DEM (values 200 to 300, and a column of 400): its name.
fn with_dem() -> (Session, String) {
    let mut s = super::common::world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": super::symbology_dem::dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).unwrap().name.clone();
    (s, dem)
}

fn masks(s: &Session, layer: &str) -> (Option<String>, Option<ValueMask>) {
    let l = s.map().layer_by_name(layer).unwrap();
    (l.mask.clone(), l.raster_mask.clone())
}

#[test]
fn layer_mask_takes_a_rasters_values_in_place_of_polygons() {
    let (mut s, dem) = with_dem();
    s.run("layer.mask", &json!({"layer": "Cities", "mask": "Countries"})).unwrap();
    let range = json!({"raster": dem.to_uppercase(), "min": 250, "max": "280", "inside": false, "feather": 5});
    s.run("layer.mask", &json!({"layer": "Cities", "mask": range})).unwrap();
    let values = ValueMask { raster: dem.clone(), min: Some(250.0), max: Some(280.0), inside: false, feather: 5.0 };
    assert_eq!(masks(&s, "Cities"), (None, Some(values.clone())), "under the raster's own name, in place of the polygons");
    // Saved, it is named for a reader that would draw the layer whole.
    assert_eq!(serde_json::to_value(&s.project).unwrap()["requires"], json!(["layer-raster-mask"]));
    // It follows the raster's new name, as a polygon mask does.
    s.run("layer.rename", &json!({"layer": dem, "name": "Altitude"})).unwrap();
    assert_eq!(masks(&s, "Cities").1.map(|m| m.raster), Some("Altitude".to_string()));
    s.run("layer.mask", &json!({"layer": "Cities", "mask": "Countries"})).unwrap();
    assert_eq!(masks(&s, "Cities"), (Some("Countries".to_string()), None), "the polygons in place of the values");
    s.run("layer.mask", &json!({"layer": "Cities", "mask": {"raster": "Altitude"}})).unwrap();
    let open = ValueMask { raster: "Altitude".into(), min: None, max: None, inside: true, feather: 0.0 };
    assert_eq!(masks(&s, "Cities").1, Some(open), "both ends open, inside, with no feather");
    s.run("layer.mask", &json!({"layer": "Cities", "mask": null})).unwrap();
    assert_eq!(masks(&s, "Cities"), (None, None));
}

/// Removing the raster whose values mask a layer takes the mask off and says so once; undo brings
/// the raster and mask back.
#[test]
fn removing_a_layers_raster_mask_takes_its_mask_off_and_says_so() {
    let (mut s, dem) = with_dem();
    s.run("layer.mask", &json!({"layer": "Cities", "mask": {"raster": dem, "min": 250}})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.remove", &json!({"layer": dem})).unwrap();
    let notices: Vec<_> = s
        .notices_since(mark)
        .iter()
        .filter(|notice| notice.loss() == Some(rustgis_data::loss::LossCode::DroppedMask))
        .map(|notice| notice.text.clone())
        .collect();
    assert_eq!(notices, ["1 feature or raster layer(s) lost their mask when layer 'dem' was removed: 'Cities'; they draw whole"]);
    assert_eq!(masks(&s, "Cities"), (None, None));
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.map().layer_by_name("dem").is_some());
    assert_eq!(masks(&s, "Cities").1.map(|mask| (mask.raster, mask.min)), Some(("dem".to_string(), Some(250.0))));

    s.run("layer.mask", &json!({"layer": "dem", "mask": "Countries"})).unwrap();
    s.run("layer.remove", &json!({"layer": "Countries"})).unwrap();
    assert_eq!(masks(&s, "dem"), (None, None), "raster layers use the same polygon-mask field");
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(masks(&s, "dem").0.as_deref(), Some("Countries"));
}

/// A layer holding both a polygon mask and a raster mask (as a layer file can) keeps the other
/// mask when one source is removed, and the notice does not claim it draws whole until the last
/// mask is gone.
#[test]
fn removing_one_mask_from_a_dual_masked_layer_keeps_the_other_and_wording_matches() {
    let (mut s, dem) = with_dem();
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    {
        let layer = s.map_mut().layer_mut(cities).unwrap();
        layer.mask = Some("Lakes".to_string());
        layer.raster_mask = Some(ValueMask { raster: "dem".to_string(), min: Some(250.0), max: None, inside: true, feather: 0.0 });
    }
    let mark = s.notice_mark();
    s.run("layer.remove", &json!({"layer": "Lakes"})).unwrap();
    let notices: Vec<_> = s
        .notices_since(mark)
        .iter()
        .filter(|notice| notice.loss() == Some(rustgis_data::loss::LossCode::DroppedMask))
        .map(|notice| notice.text.clone())
        .collect();
    assert_eq!(
        notices,
        ["1 feature or raster layer(s) lost a mask when layer 'Lakes' was removed: 'Cities'; their remaining mask still applies"]
    );
    assert_eq!(masks(&s, "Cities").0, None);
    assert_eq!(masks(&s, "Cities").1.map(|mask| mask.raster), Some("dem".to_string()));

    let mark = s.notice_mark();
    s.run("layer.remove", &json!({"layer": dem})).unwrap();
    let notices: Vec<_> = s
        .notices_since(mark)
        .iter()
        .filter(|notice| notice.loss() == Some(rustgis_data::loss::LossCode::DroppedMask))
        .map(|notice| notice.text.clone())
        .collect();
    assert_eq!(notices, ["1 feature or raster layer(s) lost their mask when layer 'dem' was removed: 'Cities'; they draw whole"]);
    assert_eq!(masks(&s, "Cities"), (None, None));
}

#[test]
fn a_raster_mask_that_cant_mask_is_refused_and_changes_nothing() {
    let (mut s, dem) = with_dem();
    s.run("layer.mask", &json!({"layer": "Cities", "mask": {"raster": dem, "min": 250}})).unwrap();
    let (before, depth) = (masks(&s, "Cities"), s.undo_depth());
    for (bad, says) in [
        (json!({"raster": "Countries", "min": 1}), "no raster layer 'Countries'"),
        (json!({"min": 1}), "names its raster"),
        (json!({"raster": dem, "min": 5, "max": 1}), "min 5 is above max 1"),
        (json!({"raster": dem, "min": "steep"}), "min is a number"),
        (json!({"raster": dem, "feather": -1}), "feather is 0 or more"),
        (json!({"raster": dem, "inside": "maybe"}), "inside is true or false"),
        (json!(7), "mask is a polygon layer's name"),
    ] {
        let err = s.run("layer.mask", &json!({"layer": "Cities", "mask": bad})).expect_err(&bad.to_string());
        assert!(err.contains(says), "{bad}: {err}");
    }
    let err = s.run("layer.mask", &json!({"layer": dem, "mask": {"raster": dem}})).unwrap_err();
    assert!(err.contains("can't mask itself"), "{err}");
    assert_eq!((masks(&s, "Cities"), s.undo_depth()), (before, depth));
}

#[test]
fn a_layer_shows_only_where_the_rasters_values_are_in_its_range() {
    use rustgis_engine::render::View;
    let (mut s, dem) = with_dem();
    // Over the DEM only, and only the countries drawn.
    s.run("map.goToXY", &json!({"lon": 10.02, "lat": 45.02, "scale": 20_000})).unwrap();
    let others: Vec<String> = s.map().layers.iter().map(|l| l.name.clone()).filter(|n| n != "Countries").collect();
    for l in others {
        s.run("layer.visibility", &json!({"layer": l, "visible": false})).unwrap();
    }
    let frame = |s: &mut Session| {
        let v = View { width: 200.0, height: 150.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
        rustgis_engine::render::render(s.map_mut(), &v).unwrap().pixmap.data().to_vec()
    };
    let shown = frame(&mut s);
    s.run("layer.visibility", &json!({"layer": "Countries", "visible": false})).unwrap();
    let hidden = frame(&mut s);
    s.run("layer.visibility", &json!({"layer": "Countries", "visible": true})).unwrap();
    assert_ne!(shown, hidden, "the countries are drawn here");
    let mut masked = |range: Value| {
        s.run("layer.mask", &json!({"layer": "Countries", "mask": range})).unwrap();
        frame(&mut s)
    };
    assert!(masked(json!({"raster": dem, "min": 1000})) == hidden, "no value in the range: hidden");
    assert!(masked(json!({"raster": dem, "max": 1000})) == shown, "every value in it: shown whole");
    assert!(masked(json!({"raster": dem, "min": 1000, "inside": false})) == shown, "outside a range nothing is in");
    let hill = masked(json!({"raster": dem, "min": 250}));
    assert!(hill != shown && hill != hidden, "only on the hill");
    let soft = masked(json!({"raster": dem, "min": 250, "feather": 40}));
    assert!(soft != hill, "a feather fades it in below the hill's top");
    // A mask raster with no pixels (a read that failed) has no value anywhere: hidden.
    let id = s.map().layer_by_name(&dem).unwrap().id;
    s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().data = None;
    s.run("layer.mask", &json!({"layer": "Countries", "mask": {"raster": dem, "max": 1000}})).unwrap();
    assert!(frame(&mut s) == hidden, "no pixels: hidden, as no value is");
}

/// A pasted layer's raster mask follows its raster when that was pasted too, else the destination's
/// raster of that name; with none, it is cleared and said, as a polygon mask is.
#[test]
fn a_pasted_layer_takes_its_raster_mask_to_the_raster_of_that_name() {
    let (mut s, dem) = with_dem();
    let range = json!({"raster": dem, "min": 250, "feather": 5});
    s.run("layer.mask", &json!({"layer": "Countries", "mask": range})).unwrap();
    let mask_of =
        |s: &Session, layer: &str| s.map().layer_by_name(layer).unwrap().raster_mask.clone().map(|m| (m.raster, m.min, m.feather));
    let lost = |s: &Session, mark| s.notices_since(mark).iter().filter(|n| n.text.contains("lost its mask")).count();
    // With its raster, into the same map: the copy is masked by the copied raster.
    let clean = s.notice_mark();
    s.run("group.add", &json!({"name": "Relief", "layers": ["Countries", dem]})).unwrap();
    s.run("layer.copy", &json!({"group": "Relief"})).unwrap();
    s.run("layer.paste", &Value::Null).unwrap();
    assert_eq!(mask_of(&s, "Countries copy"), Some((format!("{dem} copy"), Some(250.0), 5.0)));
    // Alone, into the same map: still the map's raster of that name.
    s.run("layer.copy", &json!({"layer": "Countries"})).unwrap();
    s.run("layer.paste", &Value::Null).unwrap();
    assert_eq!(mask_of(&s, "Countries copy 2"), Some((dem.clone(), Some(250.0), 5.0)));
    assert_eq!(lost(&s, clean), 0, "a mask that found its raster is said lost nowhere");
    // Into a map with no raster of that name: cleared, and said.
    s.run("map.new", &json!({"name": "Second"})).unwrap();
    let mark = s.notice_mark();
    let r = s.run("layer.paste", &Value::Null).unwrap();
    assert_eq!((r["unmasked"].clone(), mask_of(&s, "Countries")), (json!(["Countries"]), None));
    let said = s.notices_since(mark);
    assert!(
        said.iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedMask)
            && n.text == "Countries lost its mask: Second has no raster layer by that name"),
        "{said:?}"
    );
}

/// A pasted layer is never its own mask: renamed on paste to its mask's name, it isn't found as
/// that raster in the destination, so with none other there its mask is cleared and said.
#[test]
fn a_pasted_layer_named_as_its_mask_isnt_masked_by_itself() {
    let (mut s, dem) = with_dem();
    let first = s.map().name.clone();
    // A second map with the DEM alone, and in the first a copy of it masking the DEM.
    s.run("layer.copy", &json!({"layer": dem})).unwrap();
    s.run("map.new", &json!({"name": "Second"})).unwrap();
    s.run("layer.paste", &Value::Null).unwrap();
    s.run("map.activate", &json!({"name": first})).unwrap();
    s.run("layer.paste", &Value::Null).unwrap();
    s.run("layer.mask", &json!({"layer": dem, "mask": {"raster": format!("{dem} copy"), "min": 250}})).unwrap();
    // The masked DEM pasted alone into the second map is renamed "<dem> copy", its mask's name.
    s.run("layer.copy", &json!({"layer": dem})).unwrap();
    s.run("map.activate", &json!({"name": "Second"})).unwrap();
    let r = s.run("layer.paste", &Value::Null).unwrap();
    let pasted = s.map().layer_by_name(&format!("{dem} copy")).unwrap();
    assert_eq!((pasted.raster_mask.clone(), r["unmasked"].clone()), (None, json!([format!("{dem} copy")])));
}

/// A raster mask names a raster even when a polygon layer of that name comes first: names can
/// collide after a rename, and the drawing finds the raster past it (#3360 review).
#[test]
fn layer_mask_finds_the_raster_past_a_polygon_of_that_name() {
    let (mut s, dem) = with_dem();
    let square = r#"{"type":"Polygon","coordinates":[[[10,45],[10.04,45],[10.04,45.04],[10,45.04],[10,45]]]}"#;
    s.run("layer.addDataText", &json!({"name": "Hill", "fileName": "hill.geojson", "text": square})).unwrap();
    s.run("layer.rename", &json!({"layer": "Hill", "name": dem})).unwrap();
    s.run("layer.mask", &json!({"layer": "Cities", "mask": {"raster": dem, "min": 250}})).unwrap();
    assert_eq!(masks(&s, "Cities").1.map(|m| m.raster), Some(dem));
}

/// A raster isn't refused as its own mask when another raster of that name follows it: the drawing
/// passes over the layer itself and takes that one (#3371 review).
#[test]
fn layer_mask_takes_another_raster_of_the_layers_own_name() {
    let (mut s, dem) = with_dem();
    s.run("layer.copy", &json!({"layer": dem})).unwrap();
    s.run("layer.paste", &Value::Null).unwrap();
    s.run("layer.rename", &json!({"layer": format!("{dem} copy"), "name": dem})).unwrap();
    // The pasted copy, on top, is the first raster of that name.
    let first = s.map().layers.iter().find(|l| l.is_raster()).unwrap().id;
    s.run("layer.mask", &json!({"layer": first, "mask": {"raster": dem, "min": 250}})).unwrap();
    let mask = s.map().layer(first).unwrap().raster_mask.clone().map(|m| m.raster);
    assert_eq!(mask, Some(dem));
}
