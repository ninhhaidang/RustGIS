//! `layer.shadow`: a vector layer's drop shadow (#3734).

use rustgis_data::loss::LossCode;
use rustgis_map::effects::DropShadow;
use serde_json::json;

use crate::{Project, Session};

fn shadow(s: &Session, layer: &str) -> Option<DropShadow> {
    s.map().layer_by_name(layer).unwrap().shadow
}

#[test]
fn layer_shadow_sets_changes_and_removes_a_shadow() {
    let mut s = super::world();
    let r = s.run("layer.shadow", &json!({"layer": "Countries"})).unwrap();
    assert_eq!(shadow(&s, "Countries"), Some(DropShadow::default()), "the defaults when none is given");
    assert_eq!(r["shadow"], json!({"dx": 1.0, "dy": 1.5, "blur": 2.0, "color": "#000000", "opacity": 0.5}));
    // Saved, it is named for a reader that would draw the layer without it.
    assert_eq!(serde_json::to_value(&s.project).unwrap()["requires"], json!(["layer-shadow"]));
    // A key left out, or null, keeps the shadow's value.
    s.run("layer.shadow", &json!({"layer": "Countries", "dx": -3, "blur": "4", "color": "#204060", "opacity": null})).unwrap();
    let want = DropShadow { dx: -3.0, blur: 4.0, color: rustgis_map::Rgba::rgb(0x20, 0x40, 0x60), ..DropShadow::default() };
    assert_eq!(shadow(&s, "Countries"), Some(want));
    s.run("layer.shadow", &json!({"layer": "Countries", "off": true})).unwrap();
    assert_eq!(shadow(&s, "Countries"), None);
    // Left out when off: the project is saved as before.
    assert!(serde_json::to_value(&s.project).unwrap().get("requires").is_none_or(|r| r == &json!([])));
    let layer = serde_json::to_value(s.map().layer_by_name("Countries").unwrap()).unwrap();
    assert!(layer.get("shadow").is_none(), "{layer}");
    // An undo step each.
    s.run("edit.undo", &serde_json::Value::Null).unwrap();
    assert_eq!(shadow(&s, "Countries"), Some(want));
}

#[test]
fn a_shadow_that_cant_be_drawn_is_refused_and_changes_nothing() {
    let mut s = super::world();
    s.run("layer.shadow", &json!({"layer": "Countries", "dx": 2})).unwrap();
    let (before, depth) = (shadow(&s, "Countries"), s.undo_depth());
    for (bad, says) in [
        (json!({"dx": 101}), "dx and dy are -100 to 100 points"),
        (json!({"dy": 1e20}), "dx and dy are -100 to 100 points"),
        (json!({"dy": -100.5}), "dx and dy are -100 to 100 points"),
        (json!({"blur": -1}), "blur is 0 to 50 points"),
        (json!({"blur": 51}), "blur is 0 to 50 points"),
        (json!({"opacity": 50}), "opacity is 0 to 1"),
        (json!({"dx": "far"}), "dx is a number"),
        (json!({"blur": false}), "blur is a number"),
        (json!({"opacity": [1]}), "opacity is a number"),
        (json!({"color": "#00000080"}), "color must be \"#RRGGBB\""),
        (json!({"color": 3}), "color must be \"#RRGGBB\" or null"),
        (json!({"off": "yes"}), "off is true or false"),
        (json!({"off": true, "blur": 3}), "blur can't be given with \"off\": true"),
    ] {
        let mut p = bad.clone();
        p["layer"] = json!("Countries");
        let err = s.run("layer.shadow", &p).expect_err(&bad.to_string());
        assert!(err.contains(says), "{bad}: {err}");
    }
    assert_eq!((shadow(&s, "Countries"), s.undo_depth()), (before, depth), "nothing changed");
    // A raster casts none, but "off" clears one saved with it.
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": super::dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).unwrap().id;
    let err = s.run("layer.shadow", &json!({"layer": dem, "dx": 2})).unwrap_err();
    assert!(err.contains("a drop shadow is cast by feature layers, not rasters"), "{err}");
    assert_eq!(s.map().layer(dem).unwrap().shadow, None);
    s.map_mut().layer_mut(dem).unwrap().shadow = Some(DropShadow::default());
    s.run("layer.shadow", &json!({"layer": dem, "off": true})).unwrap();
    assert_eq!(s.map().layer(dem).unwrap().shadow, None);
}

/// The fixture opens with its shadow; one edited by hand out of range is said on open and kept as
/// saved until the shadow is next changed.
#[test]
fn a_saved_shadow_opens_and_one_out_of_range_is_said() {
    let text = include_str!("../../../../schema/fixtures/layer_shadow.rgis");
    let mut p = Project::from_json(text).unwrap();
    assert_eq!(p.maps[0].layers[0].shadow, Some(DropShadow::default()));
    let said: Vec<String> = p.take_read_notices(&crate::project::ALL_PARTS).into_iter().map(|n| n.text.english()).collect();
    assert!(!said.iter().any(|t| t.contains("shadow")), "{said:?}");

    let mut text: serde_json::Value = serde_json::from_str(text).unwrap();
    text["maps"][0]["layers"][0]["shadow"]["blur"] = json!(80.0);
    let mut p = Project::from_json(&text.to_string()).unwrap();
    let said: Vec<_> = p.take_read_notices(&crate::project::ALL_PARTS).into_iter().map(|n| (n.loss, n.text.english())).collect();
    let want = "1 layer(s) ('Huts'): the drop shadow's offset, blur or opacity is out of range, so it is drawn held to its range (the next change to the shadow keeps that)";
    let shadows: Vec<_> = said.iter().filter(|(_, t)| t.contains("shadow")).collect();
    assert_eq!(shadows, [&(Some(LossCode::ChangedRepaired), want.to_string())], "{said:?}");
    let saved = p.maps[0].layers[0].shadow.unwrap();
    assert_eq!((saved.blur, saved.drawn().blur), (80.0, 50.0));
    // The next change keeps what it draws with.
    let mut s = Session::new(p);
    s.run("layer.shadow", &json!({"layer": "Huts", "dx": 3})).unwrap();
    assert_eq!(shadow(&s, "Huts").map(|d| (d.dx, d.blur)), Some((3.0, 50.0)));
}

/// A shadow saved with a raster layer isn't drawn, and that is said once, with the layer's name;
/// a feature layer's shadow in range says nothing.
#[test]
fn a_raster_layers_saved_shadow_is_said() {
    let mut s = super::world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": super::dem_b64()})).unwrap();
    s.run("layer.shadow", &json!({"layer": "Countries"})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).unwrap().id;
    s.map_mut().layer_mut(dem).unwrap().shadow = Some(DropShadow::default());
    let name = s.map().layer(dem).unwrap().name.clone();
    let said: Vec<_> =
        crate::project::label_losses::effect_notices(s.map().layers.iter()).into_iter().map(|(code, t)| (code, t.english())).collect();
    let want = format!(
        "1 layer(s) ('{name}'): a raster layer casts no drop shadow, so the one saved with it isn't drawn (layer.shadow with \"off\": true clears it)"
    );
    assert_eq!(said, [(LossCode::ChangedRepaired, want)]);
}

/// A shadow out of range in an offline snapshot is said when the project opens, as its labels are.
#[test]
fn an_offline_snapshots_shadow_out_of_range_is_said_on_open() {
    let text = include_str!("../../../../schema/fixtures/layer_shadow.rgis");
    let mut file: serde_json::Value = serde_json::from_str(text).unwrap();
    let mut data = file["maps"][0].clone();
    data["layers"][0]["shadow"]["opacity"] = json!(3.0);
    let extent = json!({"min_x": 0.0, "min_y": 0.0, "max_x": 1.0, "max_y": 1.0});
    file["offline_areas"] = json!([{"name": "Field", "map": "Map", "extent": extent, "created": 0.0, "data": data}]);
    let mut p = Project::from_json(&file.to_string()).unwrap();
    let said: Vec<_> =
        p.take_read_notices(&crate::project::ALL_PARTS).into_iter().filter(|n| n.text.english().contains("shadow")).collect();
    assert_eq!(said.len(), 1, "{:?}", said.iter().map(|n| n.text.english()).collect::<Vec<_>>());
    assert_eq!(said[0].loss, Some(LossCode::ChangedRepaired));
    // Importing only the maps leaves the snapshots behind, and says nothing of their shadows.
    let mut maps = Project::from_import_maps_json(&file.to_string(), None, 1).unwrap();
    let said: Vec<String> = maps.take_read_notices(&crate::project::ALL_PARTS).into_iter().map(|n| n.text.english()).collect();
    assert!(!said.iter().any(|t| t.contains("shadow")), "{said:?}");
}

/// What a session said of drop shadows since `mark`: each notice's loss code and text.
fn shadows_said(s: &Session, mark: u64) -> Vec<(Option<LossCode>, String)> {
    s.notices_since(mark).iter().filter(|n| n.text.contains("drop shadow")).map(|n| (n.loss, n.text.clone())).collect()
}

/// Every route that reads layers says a shadow out of range, with its loss code, and says nothing
/// of one in range: a layer file, a layer file holding a group, a map file, a project's maps
/// imported, and an offline map opened.
#[test]
fn each_route_that_reads_layers_says_a_shadow_out_of_range() {
    let held = |name: &str| {
        format!(
            "1 layer(s) ('{name}'): the drop shadow's offset, blur or opacity is out of range, so it is drawn held to its range (the next change to the shadow keeps that)"
        )
    };
    let mut layer = super::world().map().layer_by_name("Countries").unwrap().clone();
    for out_of_range in [false, true] {
        layer.shadow = Some(DropShadow { blur: if out_of_range { 80.0 } else { 4.0 }, ..DropShadow::default() });
        let want: Vec<_> = if out_of_range { vec![(Some(LossCode::ChangedRepaired), held("Countries"))] } else { Vec::new() };
        let mut map = super::world().map().clone();
        map.layers = vec![layer.clone()];
        map.groups.clear();
        let mut project = Project::default();
        project.maps = vec![map.clone()];
        let group = json!({"format": 2, "requires": ["layer-group", "layer-shadow"],
            "groups": [{"id": 1, "name": "G", "children": [layer.id]}], "layers": [layer]});
        for (route, command, text) in [
            ("layer file", "layer.addLayerFile", String::from_utf8(crate::project::layer_file_bytes(&layer).unwrap()).unwrap()),
            ("group file", "layer.addLayerFile", group.to_string()),
            ("map file", "map.import", String::from_utf8(crate::project::map_file_bytes(&map).unwrap()).unwrap()),
            ("project's maps", "map.import", project.saved_text(None).unwrap().0),
        ] {
            let mut s = Session::new(Project::default());
            let mark = s.notices_given();
            s.run(command, &json!({"text": text})).unwrap();
            assert_eq!(shadows_said(&s, mark), want, "{route}");
        }
        // An offline map opened.
        let mut s = super::world();
        s.run("offline.download", &json!({"name": "Paris", "extent": [1.0, 48.0, 4.0, 50.0]})).unwrap();
        let snapshot = s.project.offline_areas[0].data.layers.iter_mut().find(|l| l.name == "Countries").unwrap();
        snapshot.shadow = layer.shadow;
        let mark = s.notices_given();
        s.run("offline.open", &json!({"name": "Paris"})).unwrap();
        assert_eq!(shadows_said(&s, mark), want, "offline map");
    }
}

/// A shadow edited by hand with keys left out opens with the defaults for them, as the other
/// effects do, rather than failing the read.
#[test]
fn a_saved_shadow_with_keys_left_out_takes_the_defaults() {
    let text = include_str!("../../../../schema/fixtures/layer_shadow.rgis");
    let mut text: serde_json::Value = serde_json::from_str(text).unwrap();
    text["maps"][0]["layers"][0]["shadow"] = json!({"dx": 2.0});
    let p = Project::from_json(&text.to_string()).unwrap();
    assert_eq!(p.maps[0].layers[0].shadow, Some(DropShadow { dx: 2.0, ..DropShadow::default() }));
}

/// Past three layers, a shadow notice counts the rest with a phrase that is translated, the layer
/// names left as they are.
#[test]
fn a_shadow_notice_of_many_layers_translates_how_many_more() {
    use crate::notice_text::NoticeText;
    let base = super::world().map().layer_by_name("Countries").unwrap().clone();
    let layers: Vec<_> = ["A", "B", "C", "D"]
        .iter()
        .map(|name| {
            let mut l = base.clone();
            l.name = name.to_string();
            l.shadow = Some(DropShadow { blur: 80.0, ..DropShadow::default() });
            l
        })
        .collect();
    let said = crate::project::label_losses::effect_notices(layers.iter());
    let [(code, text)] = said.as_slice() else { panic!("one notice: {said:?}") };
    assert_eq!(*code, LossCode::ChangedRepaired);
    let want = "4 layer(s) ('A', 'B', 'C' and 1 more): the drop shadow's offset, blur or opacity is out of range, so it is drawn held to its range (the next change to the shadow keeps that)";
    assert_eq!(text.english(), want);
    let NoticeText::Format { args, .. } = text else { panic!("a sentence to translate") };
    let names = args.iter().find(|(k, _)| *k == "names").map(|(_, v)| v);
    assert!(
        matches!(names, Some(NoticeText::Format { key: "{names} and {n} more", args }) if args.first().is_some_and(|(_, v)| matches!(v, NoticeText::Plain(p) if p == "'A', 'B', 'C'"))),
        "{names:?}"
    );
}

fn glow(s: &Session, layer: &str) -> Option<rustgis_map::effects::OuterGlow> {
    s.map().layer_by_name(layer).unwrap().glow
}

/// `layer.glow` sets, changes and removes an outer glow, one undo step each, beside the layer's
/// drop shadow, and the glow is left out of the file when off.
#[test]
fn layer_glow_sets_changes_and_removes_a_glow() {
    use rustgis_map::effects::OuterGlow;
    let mut s = super::world();
    let r = s.run("layer.glow", &json!({"layer": "Countries"})).unwrap();
    assert_eq!(glow(&s, "Countries"), Some(OuterGlow::default()), "the defaults when none is given");
    assert_eq!(r["glow"], json!({"spread": 1.0, "blur": 3.0, "color": "#FFFFFF", "opacity": 0.9}));
    assert_eq!(serde_json::to_value(&s.project).unwrap()["requires"], json!(["layer-glow"]));
    // A key left out, or null, keeps the glow's value.
    s.run("layer.glow", &json!({"layer": "Countries", "spread": "4", "color": "#204060", "blur": null})).unwrap();
    let want = OuterGlow { spread: 4.0, color: rustgis_map::Rgba::rgb(0x20, 0x40, 0x60), ..OuterGlow::default() };
    assert_eq!(glow(&s, "Countries"), Some(want));
    // A shadow beside it is its own.
    s.run("layer.shadow", &json!({"layer": "Countries"})).unwrap();
    s.run("layer.glow", &json!({"layer": "Countries", "off": true})).unwrap();
    assert_eq!((glow(&s, "Countries"), shadow(&s, "Countries")), (None, Some(DropShadow::default())));
    assert_eq!(serde_json::to_value(&s.project).unwrap()["requires"], json!(["layer-shadow"]));
    let layer = serde_json::to_value(s.map().layer_by_name("Countries").unwrap()).unwrap();
    assert!(layer.get("glow").is_none(), "{layer}");
    s.run("edit.undo", &serde_json::Value::Null).unwrap();
    assert_eq!(glow(&s, "Countries"), Some(want));
}

#[test]
fn a_glow_that_cant_be_drawn_is_refused_and_changes_nothing() {
    let mut s = super::world();
    s.run("layer.glow", &json!({"layer": "Countries", "spread": 2})).unwrap();
    let (before, depth) = (glow(&s, "Countries"), s.undo_depth());
    for (bad, says) in [
        (json!({"spread": 51}), "spread is 0 to 50 points"),
        (json!({"spread": -0.5}), "spread is 0 to 50 points"),
        (json!({"spread": 1e20}), "spread is 0 to 50 points"),
        (json!({"blur": 51}), "blur is 0 to 50 points"),
        (json!({"opacity": -0.1}), "opacity is 0 to 1"),
        (json!({"spread": "far"}), "spread is a number"),
        (json!({"spread": false}), "spread is a number"),
        (json!({"blur": [1]}), "blur is a number"),
        (json!({"color": "#FFFFFF80"}), "color must be \"#RRGGBB\""),
        (json!({"off": 1}), "off is true or false"),
        (json!({"off": true, "spread": 3, "color": "#FFFFFF"}), "spread, color can't be given with \"off\": true"),
    ] {
        let mut p = bad.clone();
        p["layer"] = json!("Countries");
        let err = s.run("layer.glow", &p).expect_err(&bad.to_string());
        assert!(err.contains(says), "{bad}: {err}");
    }
    assert_eq!((glow(&s, "Countries"), s.undo_depth()), (before, depth), "nothing changed");
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": super::dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).unwrap().id;
    let err = s.run("layer.glow", &json!({"layer": dem})).unwrap_err();
    assert!(err.contains("an outer glow is cast by feature layers, not rasters"), "{err}");
    s.map_mut().layer_mut(dem).unwrap().glow = Some(Default::default());
    s.run("layer.glow", &json!({"layer": dem, "off": true})).unwrap();
    assert_eq!(s.map().layer(dem).unwrap().glow, None);
}

/// The fixture opens with its glow, saying nothing; one edited by hand out of range, or saved
/// with a raster, is said with its exact text and loss code, and the next change keeps the value
/// it is drawn with.
#[test]
fn a_saved_glow_opens_and_one_not_drawn_as_saved_is_said() {
    use rustgis_map::effects::OuterGlow;
    let text = include_str!("../../../../schema/fixtures/layer_glow.rgis");
    let mut p = Project::from_json(text).unwrap();
    let first = |p: &Project| p.maps.first().and_then(|m| m.layers.first()).and_then(|l| l.glow);
    assert_eq!(first(&p), Some(OuterGlow::default()));
    let said: Vec<String> = p.take_read_notices(&crate::project::ALL_PARTS).into_iter().map(|n| n.text.english()).collect();
    assert!(!said.iter().any(|t| t.contains("glow")), "{said:?}");

    let mut text: serde_json::Value = serde_json::from_str(text).unwrap();
    text["maps"][0]["layers"][0]["glow"] = json!({"spread": 80.0});
    let mut p = Project::from_json(&text.to_string()).unwrap();
    let said: Vec<_> = p.take_read_notices(&crate::project::ALL_PARTS).into_iter().map(|n| (n.loss, n.text.english())).collect();
    let want = "1 layer(s) ('Huts'): the outer glow's spread, blur or opacity is out of range, so it is drawn held to its range (the next change to the glow keeps that)";
    let glows: Vec<_> = said.iter().filter(|(_, t)| t.contains("glow")).collect();
    assert_eq!(glows, [&(Some(LossCode::ChangedRepaired), want.to_string())], "{said:?}");
    let saved = first(&p).unwrap();
    assert_eq!((saved.spread, saved.drawn().spread, saved.blur), (80.0, 50.0, 3.0), "the keys left out take their defaults");
    let mut s = Session::new(p);
    s.run("layer.glow", &json!({"layer": "Huts", "blur": 1})).unwrap();
    assert_eq!(glow(&s, "Huts").map(|g| (g.spread, g.blur)), Some((50.0, 1.0)));

    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": super::dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).unwrap().id;
    s.map_mut().layer_mut(dem).unwrap().glow = Some(OuterGlow::default());
    let name = s.map().layer(dem).unwrap().name.clone();
    let said: Vec<_> =
        crate::project::label_losses::effect_notices(s.map().layers.iter()).into_iter().map(|(code, t)| (code, t.english())).collect();
    let want = format!(
        "1 layer(s) ('{name}'): a raster layer casts no outer glow, so the one saved with it isn't drawn (layer.glow with \"off\": true clears it)"
    );
    assert_eq!(said, [(LossCode::ChangedRepaired, want)], "the 'Huts' glow in range says nothing");
}

/// A layer file, a map file and an offline map opened say a glow out of range, with its loss
/// code, and nothing of one in range (each route reads it with the shadow's notices).
#[test]
fn each_route_that_reads_layers_says_a_glow_out_of_range() {
    use rustgis_map::effects::OuterGlow;
    let held = "1 layer(s) ('Countries'): the outer glow's spread, blur or opacity is out of range, so it is drawn held to its range (the next change to the glow keeps that)";
    let glows_said = |s: &Session, mark: u64| -> Vec<(Option<LossCode>, String)> {
        s.notices_since(mark).iter().filter(|n| n.text.contains("outer glow")).map(|n| (n.loss, n.text.clone())).collect()
    };
    let mut layer = super::world().map().layer_by_name("Countries").unwrap().clone();
    for out_of_range in [false, true] {
        layer.glow = Some(OuterGlow { opacity: if out_of_range { 2.0 } else { 0.5 }, ..OuterGlow::default() });
        let want: Vec<_> = if out_of_range { vec![(Some(LossCode::ChangedRepaired), held.to_string())] } else { Vec::new() };
        let mut map = super::world().map().clone();
        map.layers = vec![layer.clone()];
        map.groups.clear();
        for (route, command, text) in [
            ("layer file", "layer.addLayerFile", String::from_utf8(crate::project::layer_file_bytes(&layer).unwrap()).unwrap()),
            ("map file", "map.import", String::from_utf8(crate::project::map_file_bytes(&map).unwrap()).unwrap()),
        ] {
            let mut s = Session::new(Project::default());
            let mark = s.notices_given();
            s.run(command, &json!({"text": text})).unwrap();
            assert_eq!(glows_said(&s, mark), want, "{route}");
        }
        let mut s = super::world();
        s.run("offline.download", &json!({"name": "Paris", "extent": [1.0, 48.0, 4.0, 50.0]})).unwrap();
        let area = s.project.offline_areas.first_mut().unwrap();
        area.data.layers.iter_mut().find(|l| l.name == "Countries").unwrap().glow = layer.glow;
        let mark = s.notices_given();
        s.run("offline.open", &json!({"name": "Paris"})).unwrap();
        assert_eq!(glows_said(&s, mark), want, "offline map");
    }
}
