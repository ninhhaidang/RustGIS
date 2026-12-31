use crate::common::{four_layer_world, new_session, raster_fixture::utm_tiff_b64, world};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// The drawing order of all the active map's layers, top first: map layers by name, tile layers
/// as `~name`.
fn stack_names(s: &Session) -> Vec<String> {
    let m = s.map();
    m.stack()
        .into_iter()
        .map(|d| match d {
            rustgis_map::Drawn::Layer(i) => m.layers[i].name.clone(),
            rustgis_map::Drawn::Tile(i) => format!("~{}", m.tiles[i].name),
        })
        .collect()
}

const SQUARE: &str = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,0]]]}}]}"#;
const POINT: &str =
    r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[0,0]}}]}"#;

/// Every new layer goes on top of the drawing order, whatever its kind, as GeoLibre adds them
/// (#808): polygons over points, rasters over vectors, a web overlay (a WMS layer, Add Tile
/// Layer's Overlay) over the map's layers, and a later layer over it. A basemap stays under them.
#[test]
fn new_layers_go_on_top_whatever_their_kind() {
    let mut s = four_layer_world();
    assert_eq!(stack_names(&s), ["Cities", "Rivers", "Lakes", "Countries"]);
    s.run("layer.addDataText", &json!({"fileName": "p.geojson", "text": SQUARE, "name": "Square"})).unwrap();
    assert_eq!(stack_names(&s)[0], "Square", "a polygon layer over the points");
    s.run("layer.addDataBytes", &json!({"fileName": "scene.tif", "data": utm_tiff_b64()})).unwrap();
    assert_eq!(stack_names(&s)[..2], ["scene", "Square"], "a raster over the vectors");
    s.run("map.addTiles", &json!({"url": "https://wms.example.org/{z}/{x}/{y}.png", "name": "Depths", "overlay": true})).unwrap();
    assert_eq!(stack_names(&s)[..2], ["~Depths", "scene"], "an overlay over the map's layers");
    s.run("layer.addDataText", &json!({"fileName": "q.geojson", "text": POINT, "name": "Pin"})).unwrap();
    assert_eq!(stack_names(&s)[..3], ["Pin", "~Depths", "scene"], "a later layer over the overlay");
    assert_eq!(s.map().layer_by_name("Pin").map(|l| l.id), s.active_layer, "and active");
    s.run("map.addTiles", &json!({"url": "https://base.example.org/{z}/{x}/{y}.png", "name": "Streets"})).unwrap();
    assert_eq!(stack_names(&s).last().map(String::as_str), Some("~Streets"), "a basemap under them all");
    // The layers already there kept their order.
    assert_eq!(stack_names(&s)[3..], ["Square", "Cities", "Rivers", "Lakes", "Countries", "~Streets"]);
}

/// A tile layer moves past map layers (a group's at once), by a step or to a place, and keeps its
/// place when the layer under it moves or goes.
#[test]
fn tile_layers_move_among_the_map_layers() {
    let mut s = four_layer_world();
    s.run("map.addTiles", &json!({"url": "https://wms.example.org/{z}/{x}/{y}.png", "name": "Depths", "overlay": true})).unwrap();
    let mv = |s: &mut Session, to: Value| s.run("map.setTiles", &json!({"name": "Depths", "move": to})).map(|_| stack_names(s));
    assert!(mv(&mut s, json!("up")).is_err(), "already on top");
    assert_eq!(mv(&mut s, json!("down")).unwrap(), ["Cities", "~Depths", "Rivers", "Lakes", "Countries"]);
    s.run("group.add", &json!({"name": "Water", "layers": ["Rivers", "Lakes"]})).unwrap();
    assert_eq!(mv(&mut s, json!("down")).unwrap(), ["Cities", "Rivers", "Lakes", "~Depths", "Countries"], "past the group");
    assert_eq!(mv(&mut s, json!("up")).unwrap(), ["Cities", "~Depths", "Rivers", "Lakes", "Countries"]);
    assert_eq!(mv(&mut s, json!("bottom")).unwrap(), ["Cities", "Rivers", "Lakes", "Countries", "~Depths"]);
    assert!(mv(&mut s, json!("down")).is_err(), "already at the bottom");
    assert_eq!(mv(&mut s, json!("top")).unwrap(), ["~Depths", "Cities", "Rivers", "Lakes", "Countries"]);
    // To a place among the other layers.
    s.run("map.setTiles", &json!({"name": "Depths", "to": 3})).unwrap();
    assert_eq!(stack_names(&s), ["Cities", "Rivers", "Lakes", "~Depths", "Countries"]);
    // Into a group's run: above the group.
    s.run("map.setTiles", &json!({"name": "Depths", "to": 2})).unwrap();
    assert_eq!(stack_names(&s), ["Cities", "~Depths", "Rivers", "Lakes", "Countries"]);
    // The layer under it moves away, or goes: it stays where it was.
    s.run("map.setTiles", &json!({"name": "Depths", "to": 4})).unwrap();
    assert_eq!(stack_names(&s), ["Cities", "Rivers", "Lakes", "Countries", "~Depths"]);
    s.run("map.setTiles", &json!({"name": "Depths", "to": 3})).unwrap();
    s.run("layer.move", &json!({"layer": "Countries", "to": 0})).unwrap();
    assert_eq!(stack_names(&s), ["Countries", "Cities", "Rivers", "Lakes", "~Depths"]);
    s.run("map.setTiles", &json!({"name": "Depths", "to": 1})).unwrap();
    assert_eq!(stack_names(&s), ["Countries", "~Depths", "Cities", "Rivers", "Lakes"]);
    s.run("layer.remove", &json!({"layer": "Cities"})).unwrap();
    assert_eq!(stack_names(&s), ["Countries", "~Depths", "Rivers", "Lakes"]);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(stack_names(&s), ["Countries", "~Depths", "Cities", "Rivers", "Lakes"]);
    assert!(s.run("map.setTiles", &json!({"name": "Depths", "move": "sideways"})).is_err());
    for bad in [json!({"to": -1}), json!({"to": "3"}), json!({"to": 1, "move": "up"})] {
        let mut p = bad.clone();
        p["name"] = json!("Depths");
        assert!(s.run("map.setTiles", &p).is_err(), "{bad}");
    }
}

/// A tile layer put into a group's run sits above the group, and stays there when the group is
/// dissolved or a layer leaves it; the tile layers are listed in their drawing order (index 0
/// on top) whatever moves them.
#[test]
fn tile_layers_keep_their_place_when_groups_change() {
    let mut s = four_layer_world();
    s.run("map.addTiles", &json!({"url": "https://base.example.org/{z}/{x}/{y}.png", "name": "Streets"})).unwrap();
    s.run("map.addTiles", &json!({"url": "https://wms.example.org/{z}/{x}/{y}.png", "name": "Depths", "overlay": true})).unwrap();
    s.run("group.add", &json!({"name": "Water", "layers": ["Rivers", "Lakes"]})).unwrap();
    // Between Rivers and Lakes, inside the group's run.
    s.run("map.setTiles", &json!({"name": "Depths", "to": 2})).unwrap();
    assert_eq!(stack_names(&s), ["Cities", "~Depths", "Rivers", "Lakes", "Countries", "~Streets"]);
    let group = s.map().groups[0].id;
    s.run("group.ungroup", &json!({"group": group})).unwrap();
    assert_eq!(stack_names(&s), ["Cities", "~Depths", "Rivers", "Lakes", "Countries", "~Streets"]);
    s.run("edit.undo", &Value::Null).unwrap();
    s.run("layer.group", &json!({"layer": "Rivers", "group": null})).unwrap();
    assert_eq!(stack_names(&s)[..2], ["Cities", "~Depths"]);
    // The basemap goes under the overlay: the list follows the drawing order.
    s.run("map.setTiles", &json!({"name": "Streets", "move": "top"})).unwrap();
    let names: Vec<&str> = s.map().tiles.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["Streets", "Depths"]);
    s.run("map.setTiles", &json!({"index": 0, "move": "bottom"})).unwrap();
    let names: Vec<&str> = s.map().tiles.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["Depths", "Streets"]);
}

/// A layer placed on its own spot, or a group moved to where it is, leaves the tile layers over
/// them in their places: only a move hands them to the layer below.
#[test]
fn tile_layers_stay_over_a_layer_or_group_that_stays() {
    let mut s = four_layer_world();
    s.run("map.addTiles", &json!({"url": "https://wms.example.org/{z}/{x}/{y}.png", "name": "Depths", "overlay": true})).unwrap();
    s.run("map.setTiles", &json!({"name": "Depths", "to": 2})).unwrap();
    let before = stack_names(&s);
    assert_eq!(before, ["Cities", "Rivers", "~Depths", "Lakes", "Countries"]);
    // Lakes placed just above Countries, where it is.
    s.run("layer.group", &json!({"layer": "Lakes", "group": null, "before": "Countries"})).unwrap();
    assert_eq!(stack_names(&s), before);
    // A group of Lakes and Countries moved to its own place.
    s.run("group.add", &json!({"name": "Water", "layers": ["Lakes", "Countries"]})).unwrap();
    let grouped = stack_names(&s);
    s.run("group.move", &json!({"group": "Water", "to": 2})).unwrap();
    assert_eq!(stack_names(&s), grouped);
    // Moved, the group hands the tile layer over its layers on to the next layer down that
    // stays: none here, so it goes under all.
    s.run("group.move", &json!({"group": "Water", "to": 0})).unwrap();
    assert_eq!(stack_names(&s), ["Lakes", "Countries", "Cities", "Rivers", "~Depths"]);
}

/// Two tile layers with no catalog id (and so the same one) keep their own places and order when
/// a move leaves the layers where they were.
#[test]
fn tile_layers_without_ids_keep_their_places_when_nothing_moves() {
    let mut s = four_layer_world();
    for name in ["Upper", "Lower"] {
        s.run("map.addTiles", &json!({"url": format!("https://{name}.example.org/{{z}}/{{x}}/{{y}}.png"), "name": name, "overlay": true}))
            .unwrap();
    }
    // Upper over Lakes (the layer placed next, on its own spot), Lower over Countries.
    s.run("map.setTiles", &json!({"name": "Upper", "to": 3})).unwrap();
    s.run("map.setTiles", &json!({"name": "Lower", "to": 4})).unwrap();
    for t in &mut s.map_mut().tiles {
        t.id.clear();
    }
    let before = stack_names(&s);
    assert_eq!(before, ["Cities", "Rivers", "~Upper", "Lakes", "~Lower", "Countries"]);
    s.run("layer.group", &json!({"layer": "Lakes", "group": null, "before": "Countries"})).unwrap();
    assert_eq!(stack_names(&s), before);
}

/// The tile layers' list follows the drawing order after a move that leaves the layers where
/// they were, as after any other (map.tiles, the pop-ups and the AI Assistant read it).
#[test]
fn tile_layers_are_listed_in_drawing_order_after_a_move_in_place() {
    let mut s = world();
    // (`to` is the place among the other layers: the tile layer goes above the one there.)
    for (i, (name, to)) in [("Over Countries", 3), ("Over Lakes", 2)].into_iter().enumerate() {
        let url = format!("https://tiles{i}.example.org/{{z}}/{{x}}/{{y}}.png");
        s.run("map.addTiles", &json!({"url": url, "name": name, "overlay": true})).unwrap();
        s.run("map.setTiles", &json!({"name": name, "to": to})).unwrap();
    }
    // The list out of the drawing order (as a change to the groups, which re-seats the tile
    // layers without sorting them, can leave it), then a layer placed where it is.
    s.map_mut().tiles.reverse();
    s.run("layer.group", &json!({"layer": "Countries", "group": null, "before": null})).unwrap();
    let in_stack: Vec<String> = stack_names(&s).into_iter().filter_map(|n| n.strip_prefix('~').map(String::from)).collect();
    let listed: Vec<String> = s.map().tiles.iter().map(|t| t.name.clone()).collect();
    assert_eq!(listed, in_stack);
}

/// Two tile layers whose places merge in a move that leaves the layers where they are (a layer
/// put in the group below it) keep the order they were drawn in, even with the list out of order
/// before (as a change to the groups can leave it).
#[test]
fn tile_layers_keep_their_drawing_order_when_their_places_merge_in_place() {
    let mut s = four_layer_world();
    for (i, (name, to)) in [("Over Rivers", 1), ("Over Lakes", 3)].into_iter().enumerate() {
        let url = format!("https://tiles{i}.example.org/{{z}}/{{x}}/{{y}}.png");
        s.run("map.addTiles", &json!({"url": url, "name": name, "overlay": true})).unwrap();
        s.run("map.setTiles", &json!({"name": name, "to": to})).unwrap();
    }
    assert_eq!(stack_names(&s), ["Cities", "~Over Rivers", "Rivers", "~Over Lakes", "Lakes", "Countries"]);
    s.run("group.add", &json!({"name": "Water", "layers": ["Lakes"]})).unwrap();
    s.map_mut().tiles.reverse();
    // Rivers joins the group, above Lakes, where it is: both tile layers now sit over it.
    s.run("layer.group", &json!({"layer": "Rivers", "group": "Water", "before": "Lakes"})).unwrap();
    assert_eq!(stack_names(&s), ["Cities", "~Over Rivers", "~Over Lakes", "Rivers", "Lakes", "Countries"]);
}

/// Layers sharing an id (a project may repeat one) are told apart by their places: a real move of
/// one of them hands the tile layer over it on, as any move does.
#[test]
fn a_move_among_layers_sharing_an_id_still_hands_tile_layers_on() {
    let mut s = four_layer_world();
    s.run("map.addTiles", &json!({"url": "https://wms.example.org/{z}/{x}/{y}.png", "name": "Depths", "overlay": true})).unwrap();
    s.run("map.setTiles", &json!({"name": "Depths", "to": 0})).unwrap();
    assert_eq!(stack_names(&s), ["~Depths", "Cities", "Rivers", "Lakes", "Countries"]);
    let m = s.map_mut();
    let (x, lakes) = (m.layers[0].id, m.layers[2].id);
    m.layers[1].id = x;
    // Cities (the first with the id) goes above Lakes: the tile layer over it goes on to Lakes.
    m.place_layer(x, None, Some(lakes)).unwrap();
    assert_eq!(stack_names(&s), ["Rivers", "Cities", "~Depths", "Lakes", "Countries"]);
}

/// A tile layer over a group, after a move inside the group, stays over it when the group's
/// bottom layer is taken out in place: its place is the group's top as it is, not the layer
/// that was the top before the move.
#[test]
fn a_tile_layer_over_a_group_stays_when_its_bottom_layer_leaves_in_place() {
    let mut s = four_layer_world();
    s.run("group.add", &json!({"name": "Water", "layers": ["Rivers", "Lakes"]})).unwrap();
    s.run("map.addTiles", &json!({"url": "https://wms.example.org/{z}/{x}/{y}.png", "name": "Depths", "overlay": true})).unwrap();
    s.run("map.setTiles", &json!({"name": "Depths", "to": 1})).unwrap();
    assert_eq!(stack_names(&s), ["Cities", "~Depths", "Rivers", "Lakes", "Countries"]);
    s.run("layer.move", &json!({"layer": "Lakes", "to": 1})).unwrap();
    assert_eq!(stack_names(&s), ["Cities", "~Depths", "Lakes", "Rivers", "Countries"]);
    s.run("layer.group", &json!({"layer": "Rivers", "group": null, "before": "Countries"})).unwrap();
    assert_eq!(stack_names(&s), ["Cities", "~Depths", "Lakes", "Rivers", "Countries"]);
}

/// A tile layer added as data (an archive, a GeoTIFF read in place) goes on top as an overlay
/// does, without being one.
#[test]
fn a_tile_layer_added_as_data_goes_on_top() {
    let mut s = world();
    s.run("map.addTiles", &json!({"url": "https://data.example.org/{z}/{x}/{y}.png", "name": "Archive", "top": true})).unwrap();
    assert_eq!(stack_names(&s)[0], "~Archive");
    assert!(!s.map().tiles[0].overlay);
}

/// A project saved before tile layers had places draws them under its layers, as then; a place
/// is saved and read back.
#[test]
fn a_saved_projects_tile_layers_keep_their_place() {
    let mut s = four_layer_world();
    s.run("map.addTiles", &json!({"url": "https://wms.example.org/{z}/{x}/{y}.png", "name": "Depths", "overlay": true})).unwrap();
    s.run("map.setTiles", &json!({"name": "Depths", "to": 2})).unwrap();
    let placed = stack_names(&s);
    let mut v = serde_json::to_value(&s.project).unwrap();
    let text = v.to_string();
    let read = new_session(Project::from_json(&text).unwrap());
    assert_eq!(stack_names(&read), placed);
    // Without `over`, as saved before: under every layer.
    for t in v["maps"][0]["tiles"].as_array_mut().unwrap() {
        t.as_object_mut().unwrap().remove("over");
    }
    let old = new_session(Project::from_json(&v.to_string()).unwrap());
    assert_eq!(stack_names(&old), ["Cities", "Rivers", "Lakes", "Countries", "~Depths"]);
}

/// Names of the map's layers in drawing order.
fn layer_names(s: &Session) -> Vec<String> {
    s.map().layers.iter().map(|l| l.name.clone()).collect()
}

fn group_named(s: &Session, name: &str) -> u32 {
    s.map().groups.iter().find(|g| g.name == name).map(|g| g.id).unwrap()
}

#[test]
fn nested_groups_apply_down_the_chain_and_move_whole() {
    use rustgis_map::Outline;
    let mut s = four_layer_world();
    s.run("group.add", &json!({"name": "Base", "layers": ["Rivers", "Lakes", "Countries"]})).unwrap();
    s.run("group.add", &json!({"name": "Water", "parent": "Base", "layers": ["Rivers", "Lakes"]})).unwrap();
    let (base, water) = (group_named(&s, "Base"), group_named(&s, "Water"));
    let id = |s: &Session, n: &str| s.map().layer_by_name(n).unwrap().id;
    let (rivers, countries, cities) = (id(&s, "Rivers"), id(&s, "Countries"), id(&s, "Cities"));
    assert_eq!(s.map().group(water).unwrap().parent, Some(base));
    assert_eq!(layer_names(&s), ["Cities", "Rivers", "Lakes", "Countries"]);
    assert_eq!(s.map().outline(None), [Outline::Layer(cities), Outline::Group(base)]);
    assert_eq!(s.map().outline(Some(base)), [Outline::Group(water), Outline::Layer(countries)]);
    // Hidden, the outer group hides the inner one's layers too; transparency multiplies.
    s.run("group.set", &json!({"group": "Base", "visible": false})).unwrap();
    let m = s.map();
    assert!(!m.shows(m.layer(rivers).unwrap()) && m.shows(m.layer(cities).unwrap()));
    assert_eq!(m.held_by_group(1e6).len(), 3);
    s.run("group.set", &json!({"group": "Base", "visible": true, "transparency": 50})).unwrap();
    s.run("group.set", &json!({"group": "Water", "transparency": 50})).unwrap();
    s.run("group.scaleRange", &json!({"group": "Base", "min": 1e6})).unwrap();
    let m = s.map();
    let (r, c) = (m.layer(rivers).unwrap(), m.layer(countries).unwrap());
    assert!((m.layer_opacity(r) - 0.25 * r.opacity()).abs() < 1e-6);
    assert!((m.layer_opacity(c) - 0.5 * c.opacity()).abs() < 1e-6);
    assert!(!m.draws_at(r, 2e6) && m.draws_at(r, 5e5));
    // Exports fold every level into the layers.
    let own = r.opacity();
    let mut baked = s.map().clone();
    baked.bake_groups();
    let r = baked.layer(rivers).unwrap();
    assert!((r.opacity() - 0.25 * own).abs() < 1e-4 && r.min_scale.is_some_and(|m| m <= 1e6));
    // A subgroup moves within its group only, whole.
    s.run("group.move", &json!({"group": "Water", "to": 0})).unwrap();
    assert_eq!(layer_names(&s), ["Cities", "Rivers", "Lakes", "Countries"]);
    s.run("group.move", &json!({"group": "Water", "to": 99})).unwrap();
    assert_eq!(layer_names(&s), ["Cities", "Countries", "Rivers", "Lakes"]);
    // A layer steps over a subgroup as one item, and stops at its group's edge.
    s.run("layer.moveDown", &json!({"layer": "Countries"})).unwrap();
    assert_eq!(layer_names(&s), ["Cities", "Rivers", "Lakes", "Countries"]);
    assert!(s.run("layer.moveDown", &json!({"layer": "Countries"})).is_err());
    // A layer outside steps over the whole outer group.
    s.run("layer.moveDown", &json!({"layer": "Cities"})).unwrap();
    assert_eq!(layer_names(&s), ["Rivers", "Lakes", "Countries", "Cities"]);
    // Ungrouped, the outer group's layers and subgroups go up one level.
    s.run("group.ungroup", &json!({"group": "Base"})).unwrap();
    assert_eq!(s.map().group(water).unwrap().parent, None);
    assert!(s.map().group_of(countries).is_none());
    // Removing a group takes its subgroups and all their layers.
    s.run("edit.undo", &Value::Null).unwrap();
    s.run("group.remove", &json!({"group": "Base"})).unwrap();
    assert_eq!(layer_names(&s), ["Cities"]);
    assert!(s.map().groups.is_empty());
}

#[test]
fn outline_commands_indent_and_outdent_one_level_in_one_step() {
    let mut s = four_layer_world();
    s.run("group.add", &json!({"name": "G", "layers": ["Rivers"]})).unwrap();
    let g = group_named(&s, "G");
    let group_of = |s: &Session, n: &str| s.map().group_of(s.map().layer_by_name(n).unwrap().id).map(|g| g.id);
    // Into the group above, as its last item; the drawing order stays.
    let undo = s.undo_depth();
    s.run("layer.indent", &json!({"layer": "Lakes"})).unwrap();
    assert_eq!((group_of(&s, "Lakes"), s.undo_depth()), (Some(g), undo + 1));
    s.run("layer.indent", &json!({"layer": "Countries"})).unwrap();
    assert_eq!(layer_names(&s), ["Cities", "Rivers", "Lakes", "Countries"]);
    assert_eq!(group_of(&s, "Countries"), Some(g));
    // Nothing above, or a layer above: refused, with the reason.
    assert!(s.run("layer.indent", &json!({"layer": "Cities"})).unwrap_err().contains("first"));
    assert!(s.run("layer.indent", &json!({"layer": "Lakes"})).unwrap_err().contains("not a group"));
    // Out, right below its group.
    s.run("layer.outdent", &json!({"layer": "Lakes"})).unwrap();
    assert_eq!(layer_names(&s), ["Cities", "Rivers", "Countries", "Lakes"]);
    assert_eq!(group_of(&s, "Lakes"), None);
    assert!(s.run("layer.outdent", &json!({"layer": "Lakes"})).is_err());
    // A group goes in the group above, and out again just below it.
    s.run("group.add", &json!({"name": "H", "layers": ["Lakes"]})).unwrap();
    let h = group_named(&s, "H");
    s.run("group.indent", &json!({"group": "H"})).unwrap();
    assert_eq!(s.map().group(h).unwrap().parent, Some(g));
    assert_eq!(layer_names(&s), ["Cities", "Rivers", "Countries", "Lakes"]);
    // A layer in the inner group goes out one level only: into G, just below H.
    s.run("layer.group", &json!({"layer": "Countries", "group": "H", "before": "Lakes"})).unwrap();
    s.run("layer.outdent", &json!({"layer": "Countries"})).unwrap();
    assert_eq!(layer_names(&s), ["Cities", "Rivers", "Lakes", "Countries"]);
    assert_eq!(group_of(&s, "Countries"), Some(g));
    s.run("group.outdent", &json!({"group": "H"})).unwrap();
    assert_eq!(s.map().group(h).unwrap().parent, None);
    assert_eq!(layer_names(&s), ["Cities", "Rivers", "Countries", "Lakes"]);
    // Undone, a step at a time.
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.map().group(h).unwrap().parent, Some(g));
    // No loops, and no deeper than eight levels.
    assert!(s.run("group.setParent", &json!({"group": "G", "parent": "H"})).is_err());
    let mut parent = Value::Null;
    for level in 1..=rustgis_map::MAX_GROUP_DEPTH {
        let made = s.run("group.add", &json!({"name": format!("L{level}"), "parent": parent})).unwrap();
        parent = made["group"].clone();
    }
    assert!(s.run("group.add", &json!({"name": "Too deep", "parent": parent})).unwrap_err().contains("levels"));
    assert!(s.run("group.setParent", &json!({"group": "G", "parent": "L7"})).unwrap_err().contains("levels"));
    s.run("group.setParent", &json!({"group": "G", "parent": "L5", "before": null})).unwrap();
    assert_eq!(s.map().group_depth(g), 6);
    // A group with no layers put at the end of a level goes after the others there.
    s.run("group.add", &json!({"name": "E1"})).unwrap();
    s.run("group.add", &json!({"name": "E2"})).unwrap();
    let (e1, e2) = (group_named(&s, "E1"), group_named(&s, "E2"));
    s.run("group.setParent", &json!({"group": "E1", "parent": null, "before": null})).unwrap();
    let top = s.map().outline(None);
    assert_eq!(top.iter().rev().take(2).collect::<Vec<_>>(), [&rustgis_map::Outline::Group(e1), &rustgis_map::Outline::Group(e2)]);
}

/// Strict script planning binds `group.indent` without rejecting a nesting depth that an earlier
/// step in the same script reduces, while `can_indent` still reports the current map's limit.
#[test]
fn assistant_script_outdent_then_indent_plans_and_runs_at_depth_limit() {
    use rustgis_engine::policy::{Call, Effects, Outcome, Revocation, Scope};
    struct Live;
    impl Revocation for Live {
        fn allows(&self, _: Effects) -> bool {
            true
        }
    }
    let mut s = world();
    s.run("group.add", &json!({"name": "Towns", "layers": ["Cities"]})).unwrap();
    s.run("group.add", &json!({"name": "Water", "layers": ["Rivers"]})).unwrap();
    let mut parent = "Water".to_string();
    for level in 2..=rustgis_map::MAX_GROUP_DEPTH {
        let name = format!("Level {level}");
        s.run("group.add", &json!({"name": name, "parent": parent})).unwrap();
        parent = name;
    }
    let towns = group_named(&s, "Towns");
    let water = group_named(&s, "Water");
    assert!(!rustgis_engine::cmd::group::can_indent(s.map(), rustgis_map::Outline::Group(water)));
    let deepest = format!("Level {}", rustgis_map::MAX_GROUP_DEPTH);
    let script = format!("group.outdent {{\"group\":\"{deepest}\"}}\ngroup.indent {{\"group\":\"Water\"}}");
    let scope = Scope::assistant(552401, std::sync::Arc::new(Live));
    let call = Call::command("script.run", json!({"script": script}));
    match s.review(&scope, &call) {
        Outcome::Allowed => s.run_scoped(scope, &call).unwrap(),
        Outcome::NeedsApproval(pending) => s.run_permitted(scope, pending.allow(), &call).unwrap(),
        Outcome::Refused(e) => panic!("script should plan and run, got refusal: {e}"),
    };
    assert_eq!(s.map().group(water).unwrap().parent, Some(towns));
}
