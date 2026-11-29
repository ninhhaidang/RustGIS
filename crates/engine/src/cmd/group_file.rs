//! Layer files holding a group (#2870): the group, its subgroups and their layers, added back
//! whole by Add Layer File, Add Data and a drop, as Paste Layers places a copied group.
//!
//! The file has a layer file's header and lists in place of the one layer:
//! `{"format": 2, "requires": ["layer-group", …], "groups": [LayerGroup, …], "layers": [Layer, …]}`.
//! The layers are in drawing order (top first); a group's `children` are ids of `layers`, and a
//! subgroup's `parent` is one of `groups`.

use std::collections::{HashMap, HashSet};

use rustgis_map::{Layer, LayerGroup, MAX_GROUP_DEPTH, MAX_GROUPS};
use serde::Deserialize;
use serde_json::{Value, json};

use super::layer_copy::{LayerClip, pasted_what};
use crate::render::rustgis_tiles::address::Reach;
use crate::{CmdResult, Session};

/// The capability a layer file holding a group requires, so a release that reads only one layer
/// refuses it by that name.
pub(crate) const LAYER_GROUP: &str = "layer-group";

/// Only whether the file lists groups and requires [`LAYER_GROUP`], read without keeping them.
#[derive(Deserialize)]
struct Shape {
    #[serde(default)]
    groups: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    requires: Vec<String>,
}

/// A layer file holding a group.
#[derive(Deserialize)]
struct GroupFile {
    groups: Vec<LayerGroup>,
    #[serde(default)]
    layers: Vec<Layer>,
}

/// Whether `text`, a layer file, holds a group (lists `groups` and requires [`LAYER_GROUP`])
/// rather than one layer. A map file lists its groups too, but never requires it.
pub(crate) fn holds_group(text: &str) -> bool {
    !text.trim_start().starts_with('[')
        && serde_json::from_str::<Shape>(text).is_ok_and(|h| h.groups.is_some() && h.requires.iter().any(|r| r == LAYER_GROUP))
}

/// The layers of a group file, as Import Styles takes them, with what reading their labels and
/// pictures changed said.
pub(crate) fn layers_for_styles(s: &mut Session, text: &str) -> Result<Vec<Layer>, String> {
    let file = read(text)?;
    for notice in crate::project::label_losses::group_file_notices(text, &file.layers, outermost(&file), false) {
        s.notify(notice, false);
    }
    for notice in crate::project::picture_notices(&file.layers, []) {
        s.notify_text(notice, false);
    }
    Ok(file.layers)
}

/// Adds a layer file holding a group to the map in view, all of it or none: into `p`'s
/// `"group"`, or at its position `"to"` (the top by default), with the addresses it names held
/// within `reach` ([`Session::file_reach`]).
pub(crate) fn add_within(s: &mut Session, text: &str, reach: Reach, p: &Value) -> CmdResult {
    crate::project::check_format(text, "layer file")?;
    let mut file = read(text)?;
    let label_notices = crate::project::label_losses::group_file_notices(text, &file.layers, outermost(&file), true);
    let picture_notices = crate::project::picture_notices(&file.layers, []);
    // A binding in a file is no authority to use a login here.
    for l in &mut file.layers {
        crate::s3_connections::clear_bindings(l.addresses_mut());
        crate::project::clear_login_bindings(l.addresses_mut());
    }
    // Before anything they name is read (the repair after placing them reads it).
    let named = crate::received::hold(file.layers.iter_mut().flat_map(Layer::addresses_mut), reach);
    let what = format!("the layer file of '{}'", outermost(&file));
    let mi = s.project.active_map;
    let placed = super::layer_copy::place(s, mi, LayerClip { layers: file.layers, groups: file.groups }, p)?;
    for notice in label_notices {
        s.notify(notice, false);
    }
    for notice in picture_notices {
        s.notify_text(notice, false);
    }
    named.say(s, &what);
    // Guides are followed along the map's layers, so they are audited where they went.
    let guides = s.project.maps.get(mi).map(|m| crate::project::label_losses::added_guide_notices(m, &placed.layers));
    for notice in guides.unwrap_or_default() {
        s.notify(notice, false);
    }
    s.notify(format!("Added {}", pasted_what(placed.layers.len(), placed.groups.len())), false);
    placed.say(s, "Add Layer File");
    super::layer::settle_added(s, &placed.layers);
    Ok(json!({"layers": placed.layers, "groups": placed.groups, "unmasked": placed.unmasked}))
}

/// The group file in `text`, refused whole when it is damaged.
fn read(text: &str) -> Result<GroupFile, String> {
    let file: GroupFile = serde_json::from_str(text).map_err(|e| format!("not a RustGIS layer file: {e}"))?;
    check(&file).map_err(|e| format!("the layer file is damaged: {e}"))?;
    Ok(file)
}

/// The name of the file's first outermost group, which notices name it by.
fn outermost(file: &GroupFile) -> &str {
    file.groups.iter().find(|g| g.parent.is_none()).map_or("group", |g| g.name.as_str())
}

/// Refuses a group file whose groups and layers don't make a tree a map can hold: an id twice, a
/// group holding a layer the file lacks or one another group holds, a parent that's missing or
/// in a loop, more than [`MAX_GROUPS`] groups or more than [`MAX_GROUP_DEPTH`] levels.
fn check(file: &GroupFile) -> Result<(), String> {
    if file.groups.len() > MAX_GROUPS {
        return Err(format!("it holds {} groups, and a map holds at most {MAX_GROUPS}", file.groups.len()));
    }
    if file.groups.is_empty() && file.layers.is_empty() {
        return Err("it holds no groups and no layers".into());
    }
    let mut layers = HashSet::new();
    for l in &file.layers {
        if !layers.insert(l.id) {
            return Err(format!("two layers have the id {}", l.id));
        }
        if l.dataset.source.as_deref().is_some_and(|source| source.starts_with("geolibre-pending:")) {
            return Err("a layer file cannot contain runtime GeoLibre download reservations".into());
        }
    }
    let mut parents: HashMap<u32, Option<u32>> = HashMap::new();
    for g in &file.groups {
        if parents.insert(g.id, g.parent).is_some() {
            return Err(format!("two groups have the id {}", g.id));
        }
    }
    let mut held = HashSet::new();
    for g in &file.groups {
        for c in &g.children {
            if !layers.contains(c) {
                return Err(format!("the group '{}' holds layer {c}, which isn't in the file", g.name));
            }
            if !held.insert(*c) {
                return Err(format!("layer {c} is in two groups"));
            }
        }
        // Up to the top, each group once, at most MAX_GROUP_DEPTH levels.
        let mut chain = vec![g.id];
        let mut up = g.parent;
        while let Some(p) = up {
            let Some(next) = parents.get(&p) else {
                return Err(format!("the group '{}' is in group {p}, which isn't in the file", g.name));
            };
            if chain.contains(&p) {
                return Err(format!("the group '{}' is inside itself", g.name));
            }
            chain.push(p);
            if chain.len() > MAX_GROUP_DEPTH {
                return Err(format!("its groups nest more than {MAX_GROUP_DEPTH} levels deep"));
            }
            up = *next;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Project;

    /// The sample project, with Cities and Countries in a group Places, Countries in a subgroup
    /// Borders, Cities masked by Countries.
    fn sample() -> Session {
        let mut s = Session::new(Project::default());
        s.run("project.sample", &Value::Null).unwrap();
        s.run("group.add", &json!({"name": "Places", "layers": ["Cities", "Countries"]})).unwrap();
        s.run("group.add", &json!({"name": "Borders", "layers": ["Countries"], "parent": "Places"})).unwrap();
        s.run("layer.mask", &json!({"layer": "Cities", "mask": "Countries"})).unwrap();
        s
    }

    /// The group file of `s`'s groups and their layers, as part 2 will write it.
    fn group_file(s: &Session) -> Value {
        let m = s.map();
        let ids: Vec<u32> = m.groups.iter().flat_map(|g| g.children.iter().copied()).collect();
        let layers: Vec<&Layer> = m.layers.iter().filter(|l| ids.contains(&l.id)).collect();
        json!({"format": 2, "requires": [LAYER_GROUP], "groups": m.groups, "layers": layers})
    }

    fn names(s: &Session) -> Vec<String> {
        s.map().layers.iter().map(|l| l.name.clone()).collect()
    }

    /// A group file comes back whole, nested as saved, at the top of the map, in one undo step;
    /// names the map has get " copy", and the mask follows its layer.
    #[test]
    fn a_group_file_is_added_whole() {
        let mut s = sample();
        let file = group_file(&s);
        s.map_mut().groups.iter_mut().for_each(|g| {
            g.transparency = 30.0;
            g.expanded = false;
        });
        let before = names(&s);
        let r = s.run("layer.addLayerFile", &json!({"text": file.to_string()})).unwrap();
        assert_eq!((r["layers"].as_array().map(Vec::len), r["groups"].as_array().map(Vec::len)), (Some(2), Some(2)));
        assert_eq!(
            s.notices.iter().rev().find(|n| n.text.starts_with("Added")).map(|n| n.text.as_str()),
            Some("Added 2 groups and 2 layers")
        );
        let m = s.map();
        assert_eq!(names(&s)[..2], ["Cities copy", "Countries copy"]);
        let cities = m.layer_by_name("Cities copy").unwrap();
        let countries = m.layer_by_name("Countries copy").unwrap();
        assert_eq!(cities.mask.as_deref(), Some("Countries copy"));
        let places = m.group_of(cities.id).unwrap();
        let borders = m.group_of(countries.id).unwrap();
        assert_eq!((places.name.as_str(), borders.name.as_str(), borders.parent), ("Places copy", "Borders copy", Some(places.id)));
        // As saved, not as the map's groups are now.
        assert_eq!((places.transparency, places.expanded), (0.0, true));
        assert_eq!(s.active_layer, Some(cities.id));
        s.run("edit.undo", &Value::Null).unwrap();
        assert_eq!((names(&s), s.map().groups.len()), (before, 2));
    }

    /// Add Data and a drop (`layer.addData` on the path) read it too, and `"group"` places it
    /// inside a group of the map.
    #[test]
    fn a_group_file_is_added_by_add_data_and_into_a_group() {
        let mut s = sample();
        let path = std::env::temp_dir().join(format!("rustgis-2870-{}.rgislyr", std::process::id()));
        std::fs::write(&path, group_file(&s).to_string()).unwrap();
        s.run("map.new", &json!({"name": "Second"})).unwrap();
        s.run("layer.addData", &json!({"path": path.to_string_lossy()})).unwrap();
        assert_eq!((names(&s), s.map().groups.len()), (vec!["Cities".to_string(), "Countries".into()], 2));
        s.run("group.add", &json!({"name": "Base"})).unwrap();
        let r = s.run("layer.addLayerFile", &json!({"path": path.to_string_lossy(), "group": "Base"})).unwrap();
        let m = s.map();
        let base = m.groups.iter().find(|g| g.name == "Base").unwrap().id;
        let outer = r["groups"][0].as_u64().and_then(|g| m.group(u32::try_from(g).ok()?)).unwrap();
        assert_eq!((outer.name.as_str(), outer.parent), ("Places copy", Some(base)));
        // A layer file of one layer takes no group or position.
        let one = serde_json::to_string(m.layers.first().unwrap()).unwrap();
        let e = s.run("layer.addLayerFile", &json!({"text": one, "to": 0})).unwrap_err();
        assert!(e.contains("holds a group"), "{e}");
        std::fs::remove_file(&path).ok();
    }

    /// A damaged file, or one past the map's limits, adds none of its layers.
    #[test]
    fn a_damaged_group_file_adds_nothing() {
        let mut s = sample();
        let file = group_file(&s);
        let id = |v: &Value| v.as_u64().unwrap();
        let (places, borders) = (id(&file["groups"][0]["id"]), id(&file["groups"][1]["id"]));
        let damage = |f: &dyn Fn(&mut Value)| {
            let mut v = file.clone();
            f(&mut v);
            v
        };
        let cases = [
            (damage(&|v| v["groups"][0]["children"] = json!([999_999])), "isn't in the file"),
            (damage(&|v| v["groups"][0]["children"] = v["groups"][1]["children"].clone()), "in two groups"),
            (damage(&|v| v["groups"][0]["parent"] = json!(borders)), "inside itself"),
            (damage(&|v| v["groups"][1]["parent"] = json!(999_999)), "isn't in the file"),
            (damage(&|v| v["groups"][1]["id"] = json!(places)), "two groups"),
            (damage(&|v| v["layers"][1]["id"] = v["layers"][0]["id"].clone()), "two layers"),
            (json!({"format": 2, "requires": [LAYER_GROUP], "groups": [], "layers": []}), "no groups and no layers"),
            (json!({"format": 2, "requires": [LAYER_GROUP, "a-later-thing"], "groups": []}), "a-later-thing"),
        ];
        let mut cases = cases.to_vec();
        // Nine groups, each in the one before.
        let deep: Vec<Value> =
            (1..=9).map(|i| json!({"id": i, "name": format!("G{i}"), "parent": if i > 1 { json!(i - 1) } else { Value::Null }})).collect();
        cases.push((json!({"format": 2, "requires": [LAYER_GROUP], "groups": deep}), "levels deep"));
        let before = (names(&s), s.map().groups.len());
        for (text, said) in cases {
            let e = s.run("layer.addLayerFile", &json!({"text": text.to_string()})).unwrap_err();
            assert!(e.contains(said), "{said}: {e}");
            assert_eq!((names(&s), s.map().groups.len()), before);
        }
        // Into a group eight levels deep, with the file's two: past the levels.
        for i in 0..6 {
            let parent = if i == 0 { "Borders".to_string() } else { format!("L{i}") };
            s.run("group.add", &json!({"name": format!("L{}", i + 1), "parent": parent})).unwrap();
        }
        let e = s.run("layer.addLayerFile", &json!({"text": file.to_string(), "group": "L6"})).unwrap_err();
        assert!(e.contains("levels deep"), "{e}");
    }

    /// A map file with a group is not a layer file: Add Layer File refuses it as before and the
    /// map stays as it was, and Import Styles reads it as a map file.
    #[test]
    fn a_map_file_with_groups_is_not_a_group_file() {
        let mut s = sample();
        let map = String::from_utf8(crate::project::map_file_bytes(s.map()).unwrap()).unwrap();
        let before = (names(&s), s.map().groups.len());
        assert!(s.run("layer.addLayerFile", &json!({"text": map})).is_err());
        assert_eq!((names(&s), s.map().groups.len()), before);
        assert!(s.run("style.import", &json!({"text": map})).is_ok());
    }

    /// What reading a group file's labels changes is said, counted and named by its group, when
    /// it is added and when its styles are imported; a clean file says nothing of it.
    #[test]
    fn a_group_file_says_what_reading_its_labels_changed() {
        let mut s = sample();
        let clean = group_file(&s);
        let mut lossy = clean.clone();
        lossy["layers"][0]["labels"]["weight"] = json!(99);
        lossy["layers"][1]["labels"]["weight"] = json!(2.5);
        let said = |s: &Session, from: usize| -> Vec<String> {
            s.notices[from..].iter().map(|n| n.text.clone()).filter(|t| t.contains("while opening the layer file")).collect()
        };
        for command in ["layer.addLayerFile", "style.import"] {
            let from = s.notices.len();
            s.run(command, &json!({"text": clean.to_string()})).unwrap();
            assert_eq!(said(&s, from), Vec::<String>::new(), "{command}");
            let from = s.notices.len();
            s.run(command, &json!({"text": lossy.to_string()})).unwrap();
            assert_eq!(
                said(&s, from),
                ["Places: 2 label weight(s) not a whole number from 0 to 10 adjusted while opening the layer file"],
                "{command}"
            );
        }
    }

    /// A label guide along a layer the map it goes to doesn't have is said, as for a map file;
    /// one along a line layer it has, nothing.
    #[test]
    fn a_guide_the_map_lacks_is_said() {
        let mut s = sample();
        let cities = s.map().layer_by_name("Cities").unwrap().id;
        let guide = |s: &mut Session, along: &str| {
            let along = rustgis_map::symbology::LabelGuide { layer: along.into(), field: None };
            s.map_mut().layer_mut(cities).unwrap().labels.default.guide = Some(along);
            group_file(s).to_string()
        };
        let said = |s: &Session, from: usize| -> Vec<String> {
            s.notices[from..].iter().map(|n| n.text.clone()).filter(|t| t.contains("label guide")).collect()
        };
        let missing = guide(&mut s, "Rivers");
        s.run("map.new", &json!({"name": "Second"})).unwrap();
        let from = s.notices.len();
        s.run("layer.addLayerFile", &json!({"text": missing})).unwrap();
        assert_eq!(said(&s, from), ["1 label guide(s) along 'Rivers', not a line layer of the map, are placed as without it"]);
        assert_eq!(
            s.map().layer_by_name("Cities").unwrap().labels.default.guide.as_ref().map(|g| g.layer.as_str()),
            Some("Rivers"),
            "kept"
        );
        // Along a line layer the map has, nothing is said.
        let line = rustgis_data::Dataset::new("Rivers", rustgis_data::GeometryType::Polyline, Vec::new());
        s.map_mut().add_layer(Layer::new(0, line));
        let from = s.notices.len();
        s.run("layer.addLayerFile", &json!({"text": missing})).unwrap();
        assert_eq!(said(&s, from), Vec::<String>::new());
    }

    /// Import Styles takes the styles of every feature layer in a group file.
    #[test]
    fn styles_are_imported_from_a_group_file() {
        let mut s = sample();
        let file = group_file(&s);
        let r = s.run("style.import", &json!({"text": file.to_string()})).unwrap();
        assert_eq!(r["imported"], json!(2));
        let styles: Vec<&str> = s.project.styles.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(styles, ["Cities", "Countries"]);
    }
}
