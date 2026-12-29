//! Map themes (#4887): `map.theme.*` and `map.themes`, and themes saved with their map.

use serde_json::{Value, json};

use crate::{Project, Session};

/// The sample world, whose map has layers, with a group and two web tile layers.
fn stacked() -> Session {
    let mut s = super::world();
    s.run("group.add", &json!({"name": "Base", "layers": ["Countries"]})).unwrap();
    for name in ["Relief", "Satellite"] {
        let url = format!("https://{}.example.com/{{z}}/{{x}}/{{y}}.png", name.to_lowercase());
        s.run("map.addTiles", &json!({"url": url, "name": name, "overlay": true})).unwrap();
    }
    s
}

/// The names of the layers, groups and tile layers the active map shows.
fn shown(s: &Session) -> Vec<String> {
    let m = s.map();
    (m.layers.iter().filter(|l| l.visible).map(|l| l.name.clone()))
        .chain(m.groups.iter().filter(|g| g.visible).map(|g| g.name.clone()))
        .chain(m.tiles.iter().filter(|t| t.visible).map(|t| t.name.clone()))
        .collect()
}

fn show(s: &mut Session, layer: &str, visible: bool) {
    s.run("layer.visibility", &json!({"layer": layer, "visible": visible})).unwrap();
}

fn show_tiles(s: &mut Session, name: &str, visible: bool) {
    s.run("map.setTiles", &json!({"name": name, "visible": visible})).unwrap();
}

fn said(s: &mut Session, id: &str, params: Value) -> (Value, Vec<String>) {
    let mark = s.notice_mark();
    let r = s.run(id, &params).unwrap();
    (r, s.notices_since(mark).iter().map(|n| n.text.clone()).collect())
}

#[test]
fn applying_a_theme_shows_what_it_recorded_in_one_undo_step() {
    let mut s = stacked();
    show(&mut s, "Cities", false);
    s.run("group.set", &json!({"group": "Base", "visible": false})).unwrap();
    show_tiles(&mut s, "Satellite", false);
    let recorded = shown(&s);
    assert_eq!(s.run("map.theme.add", &json!({"name": "With relief"})).unwrap(), json!({"name": "With relief"}));
    show(&mut s, "Cities", true);
    show(&mut s, "Rivers", false);
    s.run("group.set", &json!({"group": "Base", "visible": true})).unwrap();
    show_tiles(&mut s, "Satellite", true);
    show_tiles(&mut s, "Relief", false);
    let before = shown(&s);
    let steps = s.undo_labels().count();

    let (r, notices) = said(&mut s, "map.theme.apply", json!({"name": "with RELIEF"}));
    assert_eq!(r, json!({"name": "With relief", "changed": 5, "uncovered": 0, "shared": 0, "missing": 0}));
    assert_eq!(shown(&s), recorded);
    assert_eq!(notices, Vec::<String>::new(), "it covers everything");
    assert_eq!(s.undo_labels().count(), steps + 1, "one step");
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(shown(&s), before);
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(shown(&s), recorded);

    // Nothing to show or hide is no undo step.
    let steps = s.undo_labels().count();
    assert_eq!(s.run("map.theme.apply", &json!({"name": "With relief"})).unwrap()["changed"], 0);
    assert_eq!(s.undo_labels().count(), steps);
}

#[test]
fn applying_a_theme_leaves_what_it_does_not_record_and_says_so() {
    let mut s = stacked();
    s.run("map.theme.add", &json!({"name": "Old"})).unwrap();
    // Added after the theme: a layer, a group and a tile layer.
    s.run("group.add", &json!({"name": "Later", "layers": ["Lakes"]})).unwrap();
    s.run("map.addTiles", &json!({"url": "https://new.example.com/{z}/{x}/{y}.png", "name": "New", "overlay": true})).unwrap();
    show_tiles(&mut s, "New", false);
    let (r, notices) = said(&mut s, "map.theme.apply", json!({"name": "Old"}));
    assert_eq!(r, json!({"name": "Old", "changed": 0, "uncovered": 2, "shared": 0, "missing": 0}));
    assert_eq!(notices, ["Theme 'Old' doesn't cover 2 layer(s) or group(s) of this map: their visibility is left as it was"]);
    assert!(!s.map().tiles.iter().any(|t| t.name == "New" && t.visible), "left hidden");

    // Removed since: a layer and a tile layer.
    s.run("layer.remove", &json!({"layer": "Rivers"})).unwrap();
    let (r, notices) = said(&mut s, "map.theme.apply", json!({"name": "Old"}));
    assert_eq!(r["missing"], 1);
    assert_eq!(
        notices,
        [
            "Theme 'Old' doesn't cover 2 layer(s) or group(s) of this map: their visibility is left as it was. It also records 1 layer(s) or group(s) that are no longer in this map"
        ]
    );
    s.run("map.theme.update", &json!({"name": "Old"})).unwrap();
    let (r, notices) = said(&mut s, "map.theme.apply", json!({"name": "Old"}));
    assert_eq!((r["uncovered"].clone(), r["missing"].clone(), notices), (json!(0), json!(0), Vec::new()));
    s.run("map.removeTiles", &json!({"name": "New"})).unwrap();
    let (_, notices) = said(&mut s, "map.theme.apply", json!({"name": "Old"}));
    assert_eq!(notices, ["Theme 'Old' records 1 layer(s) or group(s) that are no longer in this map"]);
}

#[test]
fn a_renamed_tile_layer_stays_in_its_themes() {
    let mut s = stacked();
    s.run("map.theme.add", &json!({"name": "Both"})).unwrap();
    s.run("map.setTiles", &json!({"name": "Relief", "rename": "Hillshade"})).unwrap();
    show_tiles(&mut s, "Hillshade", false);
    let r = s.run("map.theme.apply", &json!({"name": "Both"})).unwrap();
    assert_eq!((r["changed"].clone(), r["uncovered"].clone(), r["missing"].clone()), (json!(1), json!(0), json!(0)));
    assert!(s.map().tiles.iter().all(|t| t.visible));
}

#[test]
fn themes_are_updated_renamed_listed_and_removed() {
    let mut s = stacked();
    s.run("map.theme.add", &json!({"name": " Day "})).unwrap();
    assert_eq!(s.run("map.theme.add", &json!({"name": "day"})).unwrap()["name"], "day 2", "a taken name is numbered");
    show(&mut s, "Cities", false);
    s.run("map.theme.update", &json!({"name": "day 2"})).unwrap();
    let steps = s.undo_labels().count();
    s.run("map.theme.update", &json!({"name": "day 2"})).unwrap();
    assert_eq!(s.undo_labels().count(), steps, "nothing changed, no step");
    assert_eq!(s.run("map.theme.rename", &json!({"name": "day 2", "newName": "Day"})).unwrap()["name"], "Day 2");
    assert_eq!(s.run("map.theme.rename", &json!({"name": "Day 2", "newName": "Night"})).unwrap()["name"], "Night");

    s.run("map.addTiles", &json!({"url": "https://new.example.com/{z}/{x}/{y}.png", "name": "New", "overlay": true})).unwrap();
    s.run("layer.remove", &json!({"layer": "Rivers"})).unwrap();
    let listed = s.run("map.themes", &Value::Null).unwrap();
    let night = &listed[1];
    assert_eq!((night["name"].clone(), night["hidden"].clone()), (json!("Night"), json!(["Cities"])), "{listed}");
    assert_eq!((night["uncovered"].clone(), night["missing"].clone()), (json!(1), json!(1)), "{listed}");
    let visible = night["visible"].as_array().unwrap();
    assert!(["Lakes", "Base", "Relief", "Satellite"].iter().all(|n| visible.contains(&json!(n))), "{listed}");

    s.run("map.theme.remove", &json!({"name": "DAY"})).unwrap();
    assert_eq!(s.map().themes.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Night"]);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.map().themes.len(), 2);
}

#[test]
fn theme_commands_refuse_what_they_cannot_do() {
    let mut s = stacked();
    let long = "n".repeat(121);
    for (id, params, want) in [
        ("map.theme.add", json!({}), "name is required"),
        ("map.theme.add", json!({"name": "  "}), "name is required"),
        ("map.theme.add", json!({"name": 7}), "name is required"),
        ("map.theme.add", json!({"name": long}), "name is 121 characters: a map theme's name takes at most 120"),
        ("map.theme.add", json!({"name": "a", "map": "Nowhere"}), "no map 'Nowhere'"),
        ("map.theme.apply", json!({"name": "a"}), "no map theme 'a'"),
        ("map.theme.apply", json!({}), "name is required"),
        ("map.theme.update", json!({"name": "a"}), "no map theme 'a'"),
        ("map.theme.rename", json!({"name": "a"}), "newName is required"),
        ("map.theme.remove", json!({"name": "a"}), "no map theme 'a'"),
    ] {
        let error = s.run(id, &params).unwrap_err();
        assert!(error.contains(want), "{id} {params}: {error}");
    }
    let theme = s.map().record_theme("t".into()).unwrap();
    s.map_mut().themes = (0..200).map(|i| rustgis_map::MapTheme { name: format!("t{i}"), ..theme.clone() }).collect();
    assert_eq!(s.run("map.theme.add", &json!({"name": "more"})).unwrap_err(), "a map keeps at most 200 themes");
}

#[test]
fn themes_belong_to_their_map() {
    let mut s = stacked();
    let home = s.map().name.clone();
    s.run("map.theme.add", &json!({"name": "All"})).unwrap();
    s.run("map.duplicate", &json!({"name": "Copy"})).unwrap();
    show(&mut s, "Cities", false);
    // Another map's theme changes that map, not the one in view.
    s.run("map.theme.apply", &json!({"name": "All", "map": home})).unwrap();
    assert!(!shown(&s).contains(&"Cities".to_string()), "the copy stays as it was");
    assert_eq!(s.run("map.theme.apply", &json!({"name": "All"})).unwrap()["changed"], 1, "the copy has the theme");
    s.run("map.remove", &json!({"name": "Copy"})).unwrap();
    assert_eq!(s.map().themes.len(), 1);
}

#[test]
fn a_session_script_and_a_script_run_apply_themes_again() {
    let mut s = stacked();
    s.run("map.theme.add", &json!({"name": "All"})).unwrap();
    s.run("script.run", &json!({"script": "layer.visibility {\"layer\": \"Cities\", \"visible\": false}\nmap.theme.add {\"name\": \"No cities\"}\nmap.theme.apply {\"name\": \"All\"}"}))
        .unwrap();
    assert!(shown(&s).contains(&"Cities".to_string()));
    let text = s.run("project.sessionScript", &json!({"format": "command"})).unwrap()["text"].as_str().unwrap().to_string();
    assert!(text.lines().any(|l| l.starts_with("map.theme.apply") && l.contains("All")), "{text}");
    let mut again = super::world();
    again.run("script.run", &json!({"script": text})).unwrap();
    assert_eq!(again.map().themes, s.map().themes, "{text}");
    assert_eq!(shown(&again), shown(&s), "{text}");
}

#[test]
fn themes_are_saved_with_their_map_and_required_to_read_it() {
    let mut s = stacked();
    let plain = serde_json::to_value(&s.project).unwrap();
    assert!(plain["maps"][0].get("themes").is_none() && plain.get("requires").is_none(), "no themes, no new key");
    show(&mut s, "Cities", false);
    s.run("map.theme.add", &json!({"name": "No cities"})).unwrap();
    let saved = serde_json::to_string(&s.project).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&saved).unwrap()["requires"], json!(["map-themes"]));
    let mut read = Project::from_json(&saved).unwrap();
    assert_eq!(read.maps[0].themes, s.map().themes);
    assert!(!read.take_read_notices(&crate::project::ALL_PARTS).iter().any(|n| n.text.english().contains("theme")));

    let requires = |p: &Project| serde_json::to_value(p).unwrap()["requires"].clone();
    for step in ["map.theme.add", "script.run"] {
        let mut p = Project::default();
        let params = match step {
            "script.run" => json!({"script": "map.theme.apply {\"name\": \"a\"}"}),
            _ => json!({"name": "a"}),
        };
        p.tasks.push(serde_json::from_value(json!({"name": "t", "steps": [{"title": "s", "command": step, "params": params}]})).unwrap());
        assert_eq!(requires(&p), json!(["map-themes"]), "{step}");
    }
}

#[test]
fn the_fixture_s_theme_opens_and_applies() {
    let mut p = Project::from_json(include_str!("../../../../schema/fixtures/map_themes.rgis")).unwrap();
    assert!(!p.take_read_notices(&crate::project::ALL_PARTS).iter().any(|n| n.text.english().contains("theme")));
    assert_eq!(serde_json::to_value(&p).unwrap()["requires"], json!(["map-themes"]));
    let mut s = Session::new(p);
    assert_eq!(shown(&s), ["Huts", "Paths"]);
    s.run("map.theme.apply", &json!({"name": "Huts only"})).unwrap();
    assert_eq!(shown(&s), ["Huts"]);
}

#[test]
fn a_file_s_themes_are_bounded_and_named_with_notices() {
    let mut s = stacked();
    s.run("map.theme.add", &json!({"name": "a"})).unwrap();
    let mut file = serde_json::to_value(&s.project).unwrap();
    let theme = file["maps"][0]["themes"][0].clone();
    let mut themes = vec![theme; 202];
    themes[1]["name"] = json!("");
    themes[2]["name"] = json!("A");
    themes[0]["layers"] = json!(vec![json!({"id": 1, "visible": true}); 10_003]);
    // A record of a tile layer since removed, its name past the limit, plus excess tile records.
    let mut tile_recs = vec![json!({"name": "n".repeat(121), "visible": true})];
    tile_recs.extend((0..34).map(|i| json!({"name": format!("t{i}"), "visible": true})));
    themes[0]["tiles"] = json!(tile_recs);
    file["maps"][0]["themes"] = json!(themes);
    let mut p = Project::from_json(&file.to_string()).unwrap();
    let kept = &p.maps[0].themes;
    assert_eq!((kept.len(), kept[0].layers.len(), kept[0].tiles.len()), (200, 10_000, rustgis_map::tiles::MAX_TILE_LAYERS));
    assert_eq!([&kept[0].name, &kept[1].name, &kept[2].name], ["a", "Theme", "A 2"]);
    use rustgis_data::loss::LossCode;
    let said: Vec<_> = p.take_read_notices(&crate::project::ALL_PARTS).into_iter().map(|n| (n.text.english(), n.loss)).collect();
    for (want, code) in [
        ("2 map theme(s) past the 200 a map keeps removed", LossCode::DroppedOverLimit),
        ("3 map theme record(s) past the 10000 a theme keeps of each kind removed", LossCode::DroppedOverLimit),
        ("3 web tile layer record(s) past the 32 a map theme keeps removed", LossCode::DroppedOverLimit),
        ("199 map theme name(s) cut to 120 characters, filled in or numbered", LossCode::ChangedRepaired),
        ("1 web tile layer name(s) in map themes cut to 120 characters", LossCode::ChangedTruncated),
    ] {
        let of: Vec<_> = said.iter().filter(|(t, _)| t.contains(want)).map(|(_, c)| *c).collect();
        assert_eq!(of, [Some(code)], "{want}: {said:?}");
    }
    let mut clean = Project::from_json(&serde_json::to_string(&p).unwrap()).unwrap();
    let again: Vec<_> = clean.take_read_notices(&crate::project::ALL_PARTS).into_iter().map(|n| n.text.english()).collect();
    assert!(!again.iter().any(|t| t.contains("theme")), "{again:?}");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn map_files_keep_themes_and_a_mobile_package_says_it_leaves_them_out() {
    let dir = std::env::temp_dir().join(format!("rustgis-map-files-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = |name: &str| dir.join(name).to_str().unwrap().to_string();
    let mut s = super::world();
    s.run("map.theme.add", &json!({"name": "All"})).unwrap();
    s.run("map.save", &json!({"path": file("m.rgismap")})).unwrap();
    let text = std::fs::read_to_string(file("m.rgismap")).unwrap();
    assert!(serde_json::from_str::<Value>(&text).unwrap()["requires"].as_array().unwrap().contains(&json!("map-themes")));
    s.run("map.import", &json!({"path": file("m.rgismap")})).unwrap();
    assert_eq!(s.map().themes.len(), 1);
    assert_eq!(s.run("map.theme.apply", &json!({"name": "All"})).unwrap()["uncovered"], 0);

    let want = "Mobile map package: 1 map theme(s) left out, as it drops the hidden layers they may show";
    let (_, notices) = said(&mut s, "map.package", json!({"path": file("full.rgismpk")}));
    assert!(!notices.iter().any(|t| t.contains("theme")), "{notices:?}");
    let (_, notices) = said(&mut s, "map.package", json!({"path": file("mobile.rgismpk"), "mobile": true}));
    assert_eq!(notices.iter().filter(|t| t.contains("theme")).collect::<Vec<_>>(), [want]);
    std::fs::remove_dir_all(&dir).ok();
}

/// What `map.theme.*` says of `n` web tile layers theme `name` can't tell apart.
fn shared(name: &str, n: usize) -> String {
    format!(
        "Map theme '{name}' leaves {n} web tile layer(s) as they are: their name alone doesn't say which of its records is theirs. Give web tile layers different names and update the theme"
    )
}

#[test]
fn tile_layers_a_theme_cannot_tell_apart_are_left_and_said() {
    let second = json!({"url": "https://other.example.com/{z}/{x}/{y}.png", "name": "Relief", "overlay": true});

    // Added after the theme, shown while the recorded one is hidden.
    let mut s = stacked();
    show_tiles(&mut s, "Relief", false);
    let (_, notices) = said(&mut s, "map.theme.add", json!({"name": "a"}));
    assert_eq!(notices, Vec::<String>::new());
    s.run("map.addTiles", &second).unwrap();
    let before = shown(&s);
    let (r, notices) = said(&mut s, "map.theme.apply", json!({"name": "a"}));
    assert_eq!(r, json!({"name": "a", "changed": 0, "uncovered": 0, "shared": 2, "missing": 0}));
    assert_eq!((shown(&s), notices), (before, vec![shared("a", 2)]));
    let listed = s.run("map.themes", &Value::Null).unwrap();
    assert_eq!((listed[0]["shared"].clone(), listed[0]["uncovered"].clone()), (json!(2), json!(0)), "{listed}");

    // Recorded both ways: said at once.
    let (_, notices) = said(&mut s, "map.theme.update", json!({"name": "a"}));
    assert_eq!(notices, [shared("a", 2)]);
    let (_, notices) = said(&mut s, "map.theme.add", json!({"name": "b"}));
    assert_eq!(notices, [shared("b", 2)]);

    // Renamed apart and recorded again: nothing to say.
    s.run("map.setTiles", &json!({"index": 0, "rename": "Other"})).unwrap();
    s.run("map.theme.update", &json!({"name": "a"})).unwrap();
    let (r, notices) = said(&mut s, "map.theme.apply", json!({"name": "a"}));
    assert_eq!((r["shared"].clone(), notices), (json!(0), Vec::new()));
}

#[test]
fn a_cog_tile_layer_opened_as_a_raster_layer_stays_in_its_themes() {
    let mut s = stacked();
    let mut image = rustgis_map::TileLayer::new("Image", rustgis_map::TileKind::Cog, "https://example.com/a.tif");
    image.visible = false;
    s.map_mut().tiles.push(image);
    s.run("map.theme.add", &json!({"name": "Hidden"})).unwrap();
    show_tiles(&mut s, "Image", true);
    let saved = serde_json::to_string(&s.project).unwrap();
    let mut read = Session::new(Project::from_json(&saved).unwrap());
    assert!(read.map().layer_by_name("Image").is_some_and(|l| l.visible), "opened as a raster layer");
    let r = read.run("map.theme.apply", &json!({"name": "Hidden"})).unwrap();
    assert_eq!((r["uncovered"].clone(), r["missing"].clone()), (json!(0), json!(0)), "{r}");
    assert!(read.map().layer_by_name("Image").is_some_and(|l| !l.visible), "hidden as recorded");
}

#[test]
fn a_theme_changed_after_a_review_needs_a_new_one() {
    use crate::policy::{Call, Effects, Outcome, Revocation, Scope};
    struct Live;
    impl Revocation for Live {
        fn allows(&self, _: Effects) -> bool {
            true
        }
    }
    for change in ["record", "group", "tile", "tile_url"] {
        let mut s = stacked();
        s.run("map.theme.add", &json!({"name": "a"})).unwrap();
        let call = Call::script("map.theme.apply {\"name\": \"a\"}\nproject.connections {}");
        let scope = Scope::assistant(4887, std::sync::Arc::new(Live));
        let Outcome::NeedsApproval(approved) = s.review(&scope, &call) else { panic!("needs review") };
        let remembered = approved.remember().unwrap();
        let Outcome::NeedsApproval(unchanged) = s.review(&scope, &call) else { panic!("needs review") };
        assert!(unchanged.covered_by(&remembered));
        match change {
            "record" => s.map_mut().themes[0].layers[0].visible ^= true,
            "group" => {
                s.map_mut().add_group(rustgis_map::LayerGroup::new("Later"));
            }
            "tile" => s.map_mut().tiles[0].name = "Renamed".into(),
            _ => s.map_mut().tiles[0].url = "https://replaced.example.com/{z}/{x}/{y}.png".into(),
        }
        let Outcome::NeedsApproval(changed) = s.review(&scope, &call) else { panic!("needs review") };
        assert!(!changed.covered_by(&remembered), "{change}");
    }
}

#[test]
fn theme_notices_can_be_translated() {
    fn keys(s: &mut Session, id: &str, params: Value) -> Vec<bool> {
        let mark = s.notice_mark();
        s.run(id, &params).unwrap();
        s.notices_since(mark).iter().filter(|n| n.text.contains("heme")).map(|n| n.translated(|t, _| t.to_string()).is_some()).collect()
    }
    let mut s = stacked();
    s.run("map.theme.add", &json!({"name": "a"})).unwrap();
    s.run("map.addTiles", &json!({"url": "https://other.example.com/{z}/{x}/{y}.png", "name": "Relief", "overlay": true})).unwrap();
    s.run("layer.remove", &json!({"layer": "Rivers"})).unwrap();
    assert_eq!(keys(&mut s, "map.theme.apply", json!({"name": "a"})), [true, true]);
    s.run("layout.new", &json!({"template": "blank"})).unwrap();
    s.run("group.add", &json!({"name": "New"})).unwrap();
    assert_eq!(keys(&mut s, "layout.addFrame", json!({"theme": "a"})), [true, true]);
    assert_eq!(keys(&mut s, "map.theme.remove", json!({"name": "a"})), [true]);
    s.run("map.theme.add", &json!({"name": "a"})).unwrap();
    #[cfg(not(target_arch = "wasm32"))]
    {
        let path = std::env::temp_dir().join(format!("rustgis-mobile-notice-{}.rgismpk", std::process::id()));
        assert_eq!(keys(&mut s, "map.package", json!({"path": path.to_str(), "mobile": true})), [true]);
        std::fs::remove_file(path).ok();
    }
}

#[test]
fn a_file_s_spaced_tile_name_still_matches_its_theme() {
    let mut s = stacked();
    s.run("map.theme.add", &json!({"name": "a"})).unwrap();
    let mut file = serde_json::to_value(&s.project).unwrap();
    for list in ["/maps/0/tiles", "/maps/0/themes/0/tiles"] {
        for t in file.pointer_mut(list).and_then(Value::as_array_mut).unwrap() {
            let spaced = format!(" {} ", t["name"].as_str().unwrap());
            t["name"] = json!(spaced);
        }
    }
    let mut read = Session::new(Project::from_json(&file.to_string()).unwrap());
    let r = read.run("map.theme.apply", &json!({"name": "a"})).unwrap();
    assert_eq!((r["uncovered"].clone(), r["missing"].clone()), (json!(0), json!(0)));
}

#[test]
fn two_same_named_cog_tiles_stay_ambiguous_through_conversion() {
    for recorded_first in [true, false] {
        let mut s = stacked();
        let mut recorded = rustgis_map::TileLayer::new("Image", rustgis_map::TileKind::Cog, "https://example.com/a.tif");
        recorded.visible = false;
        s.map_mut().tiles.push(recorded);
        s.run("map.theme.add", &json!({"name": "Hidden"})).unwrap();
        show_tiles(&mut s, "Image", true);
        let added = rustgis_map::TileLayer::new("Image", rustgis_map::TileKind::Cog, "https://example.com/b.tif");
        if recorded_first {
            s.map_mut().tiles.push(added);
        } else {
            let pos = s.map().tiles.iter().position(|t| t.name == "Image").unwrap();
            s.map_mut().tiles.insert(pos, added);
        }
        let saved = serde_json::to_string(&s.project).unwrap();
        let mut read = Session::new(Project::from_json(&saved).unwrap());
        let r = read.run("map.theme.apply", &json!({"name": "Hidden"})).unwrap();
        assert_eq!(r["changed"], 0, "recorded_first={recorded_first}: {r}");
        assert_eq!(r["missing"], 1, "recorded_first={recorded_first}: {r}");
        assert!(read.map().layer_by_name("Image").is_some_and(|l| l.visible));
        assert!(read.map().layer_by_name("Image (2)").is_some_and(|l| l.visible));
    }
}

#[test]
fn a_cog_tile_past_the_theme_layer_limit_reports_loss_on_open() {
    use rustgis_data::loss::LossCode;
    use rustgis_map::themes::{MAX_THEME_ENTRIES, ThemeItem};
    let mut s = stacked();
    let mut image = rustgis_map::TileLayer::new("Image", rustgis_map::TileKind::Cog, "https://example.com/a.tif");
    image.visible = false;
    s.map_mut().tiles.push(image);
    s.run("map.theme.add", &json!({"name": "Full"})).unwrap();
    s.map_mut().themes[0].layers = (100..100 + MAX_THEME_ENTRIES as u32).map(|id| ThemeItem { id, visible: true }).collect();
    let saved = serde_json::to_string(&s.project).unwrap();
    let mut read = Project::from_json(&saved).unwrap();
    assert_eq!(read.maps[0].themes[0].layers.len(), MAX_THEME_ENTRIES);
    let notices = read.take_read_notices(&crate::project::ALL_PARTS);
    assert!(
        notices.iter().any(|n| n.loss == Some(LossCode::DroppedOverLimit) && n.text.english().contains("1 map theme record(s)")),
        "{notices:?}"
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn importing_a_standalone_map_repairs_themes_before_converting_cog_tiles() {
    use rustgis_data::loss::LossCode;
    let dir = std::env::temp_dir().join(format!("rustgis-map-themes-import-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("cog.rgismap");
    let mut s = super::world();
    let mut image = rustgis_map::TileLayer::new("Image", rustgis_map::TileKind::Cog, "https://example.com/a.tif");
    image.visible = false;
    s.map_mut().tiles.push(image);
    s.run("map.theme.add", &json!({"name": "Hidden"})).unwrap();
    show_tiles(&mut s, "Image", true);
    s.run("map.save", &json!({"path": path.to_str().unwrap()})).unwrap();
    let mut file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    file["tiles"][0]["name"] = json!(" Image ");
    file["themes"][0]["tiles"][0]["name"] = json!(" Image ");
    file["themes"].as_array_mut().unwrap().push(json!({"name": ""}));
    std::fs::write(&path, file.to_string()).unwrap();

    let mut into = super::world();
    let mark = into.notice_mark();
    into.run("map.import", &json!({"path": path.to_str().unwrap()})).unwrap();
    let notices: Vec<_> = into.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss)).collect();
    assert!(notices.iter().any(|(t, c)| *c == Some(LossCode::ChangedRepaired) && t.contains("1 map theme name(s)")), "{notices:?}");
    let r = into.run("map.theme.apply", &json!({"name": "Hidden"})).unwrap();
    assert_eq!((r["uncovered"].clone(), r["missing"].clone()), (json!(0), json!(0)), "{r}");
    assert!(into.map().layer_by_name("Image").is_some_and(|l| !l.visible));

    // A spaced non-COG tile layer also matches its repaired theme record on standalone import, and
    // a spaced non-COG tile with the same name as a COG keeps the COG record ambiguous.
    let path2 = dir.join("spaced.rgismap");
    let mut s2 = super::world();
    let mut xyz = rustgis_map::TileLayer::new("Relief", rustgis_map::TileKind::Raster, "https://example.com/{z}/{x}/{y}.png");
    xyz.visible = false;
    s2.map_mut().tiles.push(xyz);
    s2.run("map.theme.add", &json!({"name": "No relief"})).unwrap();
    show_tiles(&mut s2, "Relief", true);
    s2.run("map.save", &json!({"path": path2.to_str().unwrap()})).unwrap();
    let mut file2: Value = serde_json::from_str(&std::fs::read_to_string(&path2).unwrap()).unwrap();
    file2["tiles"][0]["name"] = json!(" Relief ");
    file2["themes"][0]["tiles"][0]["name"] = json!(" Relief ");
    std::fs::write(&path2, file2.to_string()).unwrap();
    let mut into2 = super::world();
    into2.run("map.import", &json!({"path": path2.to_str().unwrap()})).unwrap();
    let r2 = into2.run("map.theme.apply", &json!({"name": "No relief"})).unwrap();
    assert_eq!((r2["changed"].clone(), r2["uncovered"].clone(), r2["missing"].clone()), (json!(1), json!(0), json!(0)), "{r2}");
    assert!(into2.map().tiles.iter().all(|t| !t.visible));

    let path3 = dir.join("ambig.rgismap");
    let mut s3 = super::world();
    let mut cog = rustgis_map::TileLayer::new("Image", rustgis_map::TileKind::Cog, "https://example.com/a.tif");
    cog.visible = false;
    s3.map_mut().tiles.push(cog);
    s3.run("map.theme.add", &json!({"name": "Hidden"})).unwrap();
    show_tiles(&mut s3, "Image", true);
    s3.map_mut().tiles.push(rustgis_map::TileLayer::new(" Image ", rustgis_map::TileKind::Raster, "https://example.com/{z}/{x}/{y}.png"));
    s3.run("map.save", &json!({"path": path3.to_str().unwrap()})).unwrap();
    let mut into3 = super::world();
    into3.run("map.import", &json!({"path": path3.to_str().unwrap()})).unwrap();
    assert!(into3.map().themes[0].layers.iter().all(|e| e.id != into3.map().layer_by_name("Image").unwrap().id));
    std::fs::remove_dir_all(&dir).ok();
}

/// Exporting a page lists a file once however many of its frames show the map that reads it, by
/// themes or not; a frame whose theme shows a tile archive read whole leaves the files unlisted.
#[test]
fn a_page_s_frames_of_one_map_list_its_files_once() {
    let dir = std::env::temp_dir().join(format!("rustgis-frame-theme-files-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dem = dir.join("dem.tif");
    std::fs::write(&dem, b"named, never read").unwrap();
    let mut s = super::world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": super::two_class_b64()})).unwrap();
    let id = s.map().layer_by_name("dem").unwrap().id;
    let raster = s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap();
    raster.tiled = true;
    raster.path = Some(dem.display().to_string());
    s.run("map.theme.add", &json!({"name": "Plain"})).unwrap();
    s.map_mut().tiles.push(rustgis_map::TileLayer::new("Archive", rustgis_map::TileKind::PmTiles, "archive.pmtiles"));
    s.run("map.theme.add", &json!({"name": "Archive"})).unwrap();
    show_tiles(&mut s, "Archive", false);
    s.run("layout.new", &json!({"name": "Page", "template": "blank"})).unwrap();
    let out = dir.join("page.pdf");
    let listed = |s: &Session| {
        let spec = crate::cmd::all().into_iter().find(|c| c.id == "layout.export").unwrap();
        let context = crate::cmd::InputSource::input_context(s);
        spec.inputs.unwrap()(&context, &json!({"path": out})).unwrap().file_places
    };
    let once = Some(vec![dem.clone(), out.clone()]);
    for theme in [None, None, Some("Plain")] {
        s.run("layout.addFrame", &json!({"theme": theme})).unwrap();
        assert_eq!(listed(&s), once, "{theme:?}");
    }
    s.run("layout.addFrame", &json!({"theme": "Archive"})).unwrap();
    assert_eq!(listed(&s), None);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A frame shows the web tile layers of its theme, told apart by name, and exporting its page needs
/// the network for one the map view hides.
#[test]
fn a_frame_s_theme_shows_its_web_tiles_and_their_reach_is_reviewed() {
    use crate::policy::{AgentAccess, Call, Effect, Effects, Outcome, Revocation, Scope};
    struct LocalOnly;
    impl Revocation for LocalOnly {
        fn allows(&self, effects: Effects) -> bool {
            !effects.contains(Effect::Network)
        }
    }
    let scope = Scope::agent(AgentAccess::Allow, false, "frame-theme-network", None, std::sync::Arc::new(LocalOnly));
    let export = Call::command("layout.export", json!({"path": std::env::temp_dir().join("rustgis-4887-never.png")}));
    let mut s = stacked();
    show_tiles(&mut s, "Satellite", false);
    s.run("map.theme.add", &json!({"name": "Relief"})).unwrap();
    show_tiles(&mut s, "Relief", false);
    s.run("layout.new", &json!({"name": "Page", "template": "blank"})).unwrap();
    s.run("layout.addFrame", &json!({})).unwrap();
    let tiles = |s: &Session| -> Vec<String> {
        let map = s.project.layouts[0].frame_shows(&s.project.maps, 1).unwrap();
        map.tiles.iter().filter(|t| t.visible).map(|t| t.name.clone()).collect()
    };
    assert!(tiles(&s).is_empty());
    assert!(!matches!(s.review(&scope, &export), Outcome::Refused(_)), "nothing of the web is drawn");
    s.run("layout.update", &json!({"element": 1, "theme": "Relief"})).unwrap();
    assert_eq!(tiles(&s), ["Relief"]);
    assert!(matches!(s.review(&scope, &export), Outcome::Refused(_)), "the theme's tiles are drawn");
    assert!(s.map().tiles.iter().all(|t| !t.visible));
    // The other way round: the map shows a web tile layer that the frame's theme hides.
    s.run("map.theme.add", &json!({"name": "Offline"})).unwrap();
    s.run("layout.update", &json!({"element": 1, "theme": "Offline"})).unwrap();
    show_tiles(&mut s, "Relief", true);
    assert!(tiles(&s).is_empty());
    assert!(!matches!(s.review(&scope, &export), Outcome::Refused(_)), "the frame draws nothing of the web");
    // A second frame of the same map, without the theme, draws it.
    s.run("layout.addFrame", &json!({})).unwrap();
    assert!(matches!(s.review(&scope, &export), Outcome::Refused(_)), "one frame draws the map's tiles");
}
