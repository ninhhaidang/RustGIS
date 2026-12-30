//! Layer files holding a group (#2870): the group, its subgroups and their layers, saved by
//! `layer.save` with `"group"` (the group's Save Group File…) and added back whole by Add Layer
//! File, Add Data and a drop, as Paste Layers places a copied group.
//!
//! The file has a layer file's header and lists in place of the one layer:
//! `{"format": 2, "requires": ["layer-group", …], "groups": [LayerGroup, …], "layers": [Layer, …]}`.
//! The layers are in drawing order (top first); a group's `children` are ids of `layers`, and a
//! subgroup's `parent` is one of `groups`.

use std::collections::{HashMap, HashSet};

use rustgis_data::loss::Note;
use rustgis_map::{Layer, LayerGroup, MAX_GROUP_DEPTH, MAX_GROUPS};
use serde::Deserialize;
use serde_json::{Value, json};

use super::exports::Output;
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
    for notice in crate::project::label_losses::group_file_notices(text, &file.layers, outermost(&file), false, true) {
        s.say_read(notice);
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
    let names_columns = crate::project::requires(text, "layer file", crate::project::PARQUET_GEOMETRY_COLUMN)?;
    let mut file = read(text)?;
    if !names_columns {
        crate::project::clear_legacy_parquet_tables(&mut file.layers);
    }
    let label_notices = crate::project::label_losses::group_file_notices(text, &file.layers, outermost(&file), true, false);
    let effect_notices = crate::project::label_losses::effect_notices(file.layers.iter());
    let picture_notices = crate::project::picture_notices(&file.layers, []);
    // A binding in a file is no authority to use a login here.
    for l in &mut file.layers {
        crate::s3_connections::clear_bindings(l.addresses_mut());
        crate::project::clear_login_bindings(l.addresses_mut());
    }
    // Before anything they name is read (the repair after placing them reads it).
    let named = crate::received::hold(file.layers.iter_mut().flat_map(Layer::addresses_mut), reach);
    let what = format!("the layer file of '{}'", outermost(&file));
    let group_name = outermost(&file).to_string();
    let dropped_anchors = tidy_group_file_anchors(&mut file.groups, &file.layers);
    let mi = s.project.active_map;
    let placed = super::layer_copy::place(s, mi, LayerClip { layers: file.layers, groups: file.groups }, p)?;
    for notice in label_notices {
        s.say_read(notice);
    }
    if dropped_anchors > 0 {
        s.notify_loss(
            rustgis_data::loss::LossCode::DroppedReference,
            format!("{group_name}: {dropped_anchors} empty group(s) with an invalid position anchor moved to the end of their level")
                .into(),
        );
    }
    for (code, text) in effect_notices {
        s.notify_loss(code, text);
    }
    for notice in picture_notices {
        s.notify_text(notice, false);
    }
    // Named as placed (a name taken is changed), then said once.
    if let Some(m) = s.project.maps.get_mut(mi) {
        let added = |l: &Layer| placed.layers.contains(&l.id);
        let notices = crate::style_read_notices(m.layers.iter().filter(|l| added(l)), []);
        let vertical = crate::vertical_unread_notice(m.layers.iter().filter(|l| added(l)).map(|l| (l.name.as_str(), &l.dataset)));
        let exclusions = crate::attention::exclusions::read_notices(m.layers.iter().filter(|l| added(l)));
        m.layers.iter_mut().filter(|l| added(l)).for_each(rustgis_map::Layer::clear_read_counts);
        for (code, text) in notices {
            s.notify_loss(code, text);
        }
        if let Some((code, text)) = vertical {
            s.notify_loss(code, text);
        }
        if let Some((code, text)) = exclusions {
            s.notify_loss(code, text);
        }
    }
    named.say(s, &what);
    // Guides are followed along the map's layers, so they are audited where they went.
    let guides = s.project.maps.get(mi).map(|m| crate::project::label_losses::added_guide_notices(m, &placed.layers));
    for notice in guides.unwrap_or_default() {
        s.notify(notice, false);
    }
    s.notify(format!("Added {}", pasted_what(placed.layers.len(), placed.groups.len())), false);
    placed.say(s, "Add Layer File");
    super::layer::settle_added(s, &placed.layers)?;
    Ok(json!({"layers": placed.layers, "groups": placed.groups, "unmasked": placed.cleared()}))
}

/// Whether `layer.save` is given a group to save in place of a layer.
pub(crate) fn saves_group(p: &Value) -> bool {
    p.get("group").is_some_and(|v| !v.is_null())
}

/// The name of the group a layer file of `p` is of.
pub(crate) fn saved_name(s: &Session, p: &Value) -> Result<String, String> {
    Ok(named_groups(s, p)?.1.first().map(|g| g.name.clone()).unwrap_or_default())
}

/// The layers and groups a layer file of the group `p` names holds, by id.
pub(crate) fn saved_ids(s: &Session, p: &Value) -> Result<(Vec<u32>, Vec<u32>), String> {
    let (layers, groups) = named_groups(s, p)?;
    Ok((layers, groups.iter().map(|g| g.id).collect()))
}

/// The groups `p` names with their subgroups, and the ids of their layers ([`saved_group`]).
fn named_groups(s: &Session, p: &Value) -> Result<(Vec<u32>, Vec<LayerGroup>), String> {
    if p.get("layer").is_some_and(|v| !v.is_null()) {
        return Err("give a layer or a group to save, not both".into());
    }
    // Copy Group takes the active layer when no group is named: a save names one.
    if p.get("group").and_then(Value::as_array).is_some_and(Vec::is_empty) {
        return Err("name the group to save".into());
    }
    super::layer_copy::copy_selection(s, &json!({"group": p["group"]}))
}

/// The groups `p` names with their subgroups, outermost first, and their layers in drawing
/// order, as Copy Group takes them: copied without their selection, the outermost groups at the
/// top level. An outermost saved group drops both its external `parent` and any `before` anchor
/// naming a sibling outside the saved file, since those describe its place in the source map
/// rather than the saved group subtree itself.
fn saved_group(s: &Session, p: &Value) -> Result<(Vec<LayerGroup>, Vec<Layer>), String> {
    let (ids, mut groups) = named_groups(s, p)?;
    let m = s.map();
    let layers = ids
        .iter()
        .filter_map(|id| m.layer(*id))
        .map(|l| {
            let mut l = l.clone();
            l.selection.clear();
            l.synced = None;
            l
        })
        .collect();
    let saved: HashSet<u32> = groups.iter().map(|g| g.id).collect();
    let saved_layers: HashSet<u32> = ids.iter().copied().collect();
    for g in &mut groups {
        g.parent = g.parent.filter(|p| saved.contains(p));
    }
    let saved_parents: HashMap<u32, Option<u32>> = groups.iter().map(|g| (g.id, g.parent)).collect();
    let mut layer_parents: HashMap<u32, Option<u32>> = HashMap::new();
    for g in &groups {
        for c in &g.children {
            layer_parents.insert(*c, Some(g.id));
        }
    }
    for g in &mut groups {
        if m.group_layers(g.id).is_empty() {
            g.before = g.before.filter(|b| {
                *b != g.id
                    && ((saved_layers.contains(b) && layer_parents.get(b).copied().flatten() == g.parent)
                        || saved_parents.get(b).copied() == Some(g.parent))
            });
        } else {
            g.before = None;
        }
    }
    Ok((groups, layers))
}

/// What saving the group `p` names says of its layers under construction.
pub(crate) fn construction_notes(s: &Session, p: &Value) -> Result<Vec<rustgis_data::loss::Note>, String> {
    let (_, layers) = saved_group(s, p)?;
    let m = s.map();
    s.constructions.output_notes(layers.iter().filter_map(|l| m.layer(l.id)).map(|l| (m.instance_id(), l)))
}

/// The layer file of the group `p` names, for the file `out` describes: its name (the outermost
/// group's), its bytes, and what it says of the layers left linked to files outside it. Local
/// rasters are embedded within one budget for the whole file, as a map file's are.
pub(crate) fn output_within(s: &mut Session, p: &Value, out: Output<'_>) -> Result<(String, Vec<u8>, Vec<Note>), String> {
    let (groups, layers) = saved_group(s, p)?;
    if layers.iter().any(|l| l.dataset.source.as_deref().is_some_and(|source| source.starts_with("geolibre-pending:"))) {
        return Err("a layer of the group is still downloading; wait for it to finish before saving".into());
    }
    let mut budget = super::items::MAX_EMBED;
    let layers: Vec<Layer> = layers.into_iter().map(|l| super::items::embed_layer(l, &mut budget)).collect();
    let linked: Vec<&str> = layers.iter().filter(|l| l.linked_file().is_some()).map(|l| l.name.as_str()).collect();
    let edited: Vec<&str> = layers.iter().filter(|l| l.edits_saved_outside()).map(|l| l.name.as_str()).collect();
    let linked = super::items::linked_said("Save Layer File", "the layer file", &linked, &edited);
    let m = s.map();
    let unsaved = super::items::unsaved_joins(layers.iter(), |l, join| {
        super::join::reads_from(&m.layers, &s.project.tables, l, join).flatten().is_some_and(|id| layers.iter().any(|x| x.id == id))
    });
    let linked: Vec<Note> = linked.into_iter().map(Note::plain).chain(unsaved).collect();
    let name = groups.first().map(|g| g.name.clone()).unwrap_or_default();
    let bytes = super::items::durable_bytes_with(s, layers, |layers| crate::project::group_file_within(&groups, layers, out))?;
    Ok((name, bytes, linked))
}

/// The group file in `text`, refused whole when it is damaged.
fn read(text: &str) -> Result<GroupFile, String> {
    let file: GroupFile = crate::project::parsed(text, "layer file")?.map_err(|e| format!("not a RustGIS layer file: {e}"))?;
    check(&file).map_err(|e| format!("the layer file is damaged: {e}"))?;
    Ok(file)
}

/// The groups and layers of the group file in `text`, with nothing said of what reading them
/// changed.
pub(crate) fn groups_and_layers_in(text: &str) -> Result<(Vec<LayerGroup>, Vec<Layer>), String> {
    read(text).map(|file| (file.groups, file.layers))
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

/// Clears `before` on non-empty groups and drops invalid (missing, self, wrong-level, ambiguous
/// between a sibling layer and sibling group, or cyclic) `before` anchors on empty groups in a
/// validated group file (#4065), returning how many invalid anchors were dropped so the caller can
/// report a `LossCode::DroppedReference` notice.
fn tidy_group_file_anchors(groups: &mut [LayerGroup], layers: &[Layer]) -> usize {
    let parent_of: HashMap<u32, Option<u32>> = groups.iter().map(|g| (g.id, g.parent)).collect();
    let mut non_empty: HashSet<u32> = HashSet::new();
    let mut layer_parent: HashMap<u32, u32> = HashMap::new();
    for g in groups.iter() {
        if !g.children.is_empty() {
            for &c in &g.children {
                layer_parent.insert(c, g.id);
            }
            let mut cur = Some(g.id);
            for _ in 0..=MAX_GROUP_DEPTH {
                let Some(id) = cur else { break };
                if !non_empty.insert(id) {
                    break;
                }
                cur = parent_of.get(&id).copied().flatten();
            }
        }
    }
    let mut layers_at: HashMap<Option<u32>, HashSet<u32>> = HashMap::new();
    for l in layers {
        layers_at.entry(layer_parent.get(&l.id).copied()).or_default().insert(l.id);
    }
    let mut groups_at: HashMap<Option<u32>, HashSet<u32>> = HashMap::new();
    for g in groups.iter() {
        groups_at.entry(g.parent).or_default().insert(g.id);
    }
    let mut dropped = 0;
    for g in groups.iter_mut() {
        if non_empty.contains(&g.id) {
            g.before = None;
        } else if let Some(target) = g.before {
            let is_layer = layers_at.get(&g.parent).is_some_and(|s| s.contains(&target));
            let is_group = target != g.id && groups_at.get(&g.parent).is_some_and(|s| s.contains(&target));
            // Must name exactly one sibling at this level (neither missing nor ambiguous).
            if is_layer == is_group {
                g.before = None;
                dropped += 1;
            }
        }
    }
    dropped + rustgis_map::break_group_anchor_cycles(groups)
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

    /// A file need not keep a group's layers together (a hand-edited one): its layers are added in
    /// the file's order and each group's gathered (by Add Layer File's repair of the map, as when a
    /// project opens), so the group's layers end up together (#3353).
    #[test]
    fn a_group_file_with_a_group_split_by_another_layer_adds_it_together() {
        let mut s = sample();
        let mut file = group_file(&s);
        let rivers = serde_json::to_value(s.map().layer_by_name("Rivers").unwrap()).unwrap();
        let layers = file["layers"].as_array().cloned().unwrap();
        assert_eq!(layers.len(), 2);
        file["layers"] = json!([layers[0].clone(), rivers, layers[1].clone()]);
        s.run("map.new", &json!({"name": "Second"})).unwrap();
        s.run("layer.addLayerFile", &json!({"text": file.to_string()})).unwrap();
        let m = s.map();
        let places = m.groups.iter().find(|g| g.name == "Places").map(|g| g.id).unwrap();
        let inside: Vec<usize> =
            m.layers.iter().enumerate().filter(|(_, l)| m.group_layers(places).contains(&l.id)).map(|(i, _)| i).collect();
        assert_eq!(inside.len(), 2, "{:?}", names(&s));
        assert_eq!(inside.last().copied(), inside.first().map(|i| i + 1), "the group's layers stay together: {:?}", names(&s));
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

    /// Save Group File writes the group, its subgroups and their layers, which add back whole;
    /// a subgroup saved alone is at the top level of its file.
    #[test]
    fn a_saved_group_adds_back_whole() {
        let mut s = sample();
        let path = std::env::temp_dir().join(format!("rustgis-2870-save-{}.rgislyr", std::process::id()));
        let at = path.to_string_lossy().to_string();
        let read = |path: &std::path::Path| -> Value { serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap() };
        let groups = |file: &Value| -> Vec<(String, bool)> {
            file["groups"].as_array().unwrap().iter().map(|g| (g["name"].as_str().unwrap().to_string(), g["parent"].is_null())).collect()
        };
        s.run("layer.save", &json!({"group": "Places", "path": at})).unwrap();
        let file = read(&path);
        assert_eq!((file["format"].clone(), file["requires"][0].clone()), (json!(2), json!(LAYER_GROUP)));
        assert_eq!(groups(&file), [("Places".to_string(), true), ("Borders".to_string(), false)]);
        let layers: Vec<&str> = file["layers"].as_array().unwrap().iter().map(|l| l["name"].as_str().unwrap()).collect();
        assert_eq!(layers, ["Cities", "Countries"]);
        // Back in another map, as it was.
        s.run("map.new", &json!({"name": "Second"})).unwrap();
        s.run("layer.addLayerFile", &json!({"path": at})).unwrap();
        assert_eq!(names(&s), ["Cities", "Countries"]);
        let m = s.map();
        let borders = m.group_of(m.layer_by_name("Countries").unwrap().id).unwrap();
        let places = borders.parent.and_then(|p| m.group(p)).map(|g| g.name.as_str());
        assert_eq!((borders.name.as_str(), places), ("Borders", Some("Places")));
        assert_eq!(m.layer_by_name("Cities").unwrap().mask.as_deref(), Some("Countries"));
        s.run("layer.save", &json!({"group": "Borders", "path": at})).unwrap();
        assert_eq!(groups(&read(&path)), [("Borders".to_string(), true)]);
        std::fs::remove_file(&path).ok();
        for bad in [json!({"group": "Borders", "layer": "Cities", "path": at}), json!({"group": "Nowhere", "path": at})] {
            assert!(s.run("layer.save", &bad).is_err(), "{bad}");
        }
        assert!(!path.exists(), "nothing written when refused");
    }

    /// A group is saved with no layer active, as scripts call it; an empty list of groups is
    /// refused, not taken for the active layer, and an empty group is saved.
    #[test]
    fn a_group_is_saved_without_an_active_layer_and_an_empty_list_is_refused() {
        let mut s = sample();
        let path = std::env::temp_dir().join(format!("rustgis-2870-active-{}.rgislyr", std::process::id()));
        let at = path.to_string_lossy().to_string();
        s.active_layer = None;
        s.run("layer.save", &json!({"group": "Places", "path": at})).unwrap();
        std::fs::remove_file(&path).unwrap();
        s.active_layer = s.map().layers.first().map(|l| l.id);
        assert!(s.run("layer.save", &json!({"group": [], "path": at})).is_err());
        assert!(!path.exists(), "nothing written");
        s.run("group.add", &json!({"name": "Empty"})).unwrap();
        s.run("layer.save", &json!({"group": "Empty", "path": at})).unwrap();
        let file: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!((file["groups"].as_array().map(Vec::len), file["layers"].clone()), (Some(1), json!([])));
        std::fs::remove_file(&path).ok();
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
