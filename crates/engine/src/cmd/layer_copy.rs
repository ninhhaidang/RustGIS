//! Layers › Copy and Paste (#491): whole layers, with their groups, from one map to another (or
//! the same one, as a duplicate).
//!
//! A copy keeps everything that belongs to the layer (source, symbology, labels, transparency,
//! blend, scale range, definition query, display filters, mask) but not its selection. The
//! features aren't copied in memory until one side edits them (they are shared copy-on-write).

use std::collections::HashMap;

use rustgis_data::GeometryType;
use rustgis_map::{Layer, LayerGroup, MAX_GROUP_DEPTH, MAX_GROUPS, Map};
use serde_json::{Value, json};

use super::{copy_name, uint};
use crate::{CmdResult, CommandSpec as C, Session};

/// Most layer names or ids one copy takes (parameters are hostile).
const MAX_COPIED: usize = 10_000;

/// Layers on the clipboard: copies in drawing order (top first), with the groups that were copied
/// whole, their subgroups included (their children are ids of `layers`; a subgroup's `parent` is
/// one of `groups`, a copied group's own is left as it was).
#[derive(Clone, Debug)]
pub struct LayerClip {
    pub layers: Vec<Layer>,
    pub groups: Vec<LayerGroup>,
}

pub fn commands() -> Vec<C> {
    vec![
        C::new("layer.copy", "Copy Layers", "Layers", copy).inputs(copy_inputs).roles(&[]).effects(crate::policy::Effects::NONE).view().params(
            r#"{"layer"?: name|id | [name|id, …] (default: the active layer, unless a group is given), "group"?: name|id | [name|id, …] (the group with all its layers and subgroups)}"#,
        ),
        C::new("layer.paste", "Paste Layers", "Layers", paste).inputs(paste_inputs).roles(&[]).effects(crate::policy::Effects::NONE).when(need_copied).params(
            r#"{"map"?: name (default: the map in view), "group"?: name|id (into that group, at its top; copied groups go in it too), "to"?: position (0 = top, the default; never inside a group: above it)}"#,
        ),
    ]
}

fn need_copied(s: &Session) -> Option<&'static str> {
    if s.layer_clipboard.is_some() { None } else { Some("copy a layer first (Layers › Copy)") }
}

/// One name or id, or a list of them.
fn list(v: &Value) -> Result<Vec<&Value>, String> {
    match v {
        Value::Array(a) if a.len() > MAX_COPIED => Err(format!("at most {MAX_COPIED} at once")),
        Value::Array(a) => Ok(a.iter().collect()),
        other => Ok(vec![other]),
    }
}

fn copy(s: &mut Session, p: &Value) -> CmdResult {
    let (ids, groups) = copy_selection(s, p)?;
    let m = s.map();
    let layers: Vec<Layer> = ids
        .iter()
        .filter_map(|id| m.layer(*id))
        .map(|l| {
            let mut l = l.clone();
            l.selection.clear();
            // A copy isn't the layer read from its file: it can't say whether the file has its
            // edits, nor write them back.
            l.synced = None;
            l
        })
        .collect();
    // Nothing named (an empty list) leaves the clipboard as it was.
    if layers.is_empty() && groups.is_empty() {
        return Err("nothing to copy".into());
    }
    let names: Vec<String> = layers.iter().map(|l| l.name.clone()).collect();
    s.layer_clipboard = Some(LayerClip { layers, groups });
    let n = names.len();
    s.notify(if n == 1 { format!("Copied {}", names.join("")) } else { format!("Copied {n} layers") }, false);
    Ok(json!({"copied": n, "layers": names}))
}

/// A name no layer of the map has (case aside): the name itself, else `<name> copy`, numbered;
/// and whether that cut the name to fit (#2639).
fn unique_layer_name(m: &Map, name: &str) -> (String, bool) {
    let taken = |n: &str| m.layers.iter().any(|l| l.name.eq_ignore_ascii_case(n));
    if taken(name) {
        let (name, cut) = copy_name("Paste Layers", None, name, taken);
        (name, cut.is_some())
    } else {
        (name.to_string(), false)
    }
}

/// [`unique_layer_name`] for a group.
fn unique_group_name(m: &Map, name: &str) -> (String, bool) {
    let taken = |n: &str| m.groups.iter().any(|g| g.name.eq_ignore_ascii_case(n));
    if taken(name) {
        let (name, cut) = copy_name("Paste Layers", None, name, taken);
        (name, cut.is_some())
    } else {
        (name.to_string(), false)
    }
}

/// What a paste added, as its notice says it: "2 layers", "1 group and 3 layers", "1 group" (an
/// empty group copied).
pub(crate) fn pasted_what(layers: usize, groups: usize) -> String {
    let count = |n: usize, one: &str, many: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {many}") };
    match (groups, layers) {
        (0, n) => count(n, "layer", "layers"),
        (g, 0) => count(g, "group", "groups"),
        (g, n) => format!("{} and {}", count(g, "group", "groups"), count(n, "layer", "layers")),
    }
}

fn paste(s: &mut Session, p: &Value) -> CmdResult {
    let clip = s.layer_clipboard.clone().ok_or("no layers have been copied")?;
    let mi = super::navigate::map_at(s, p)?;
    let placed = place(s, mi, clip, p)?;
    // Said, as a paste from the Browser can go to a map out of view.
    s.notify(format!("Pasted {} into {}", pasted_what(placed.layers.len(), placed.groups.len()), placed.map), false);
    placed.say(s, "Paste Layers");
    Ok(json!({"map": placed.map, "layers": placed.layers, "groups": placed.groups, "unmasked": placed.cleared()}))
}

/// What [`place`] added: to which map, the layers' ids in drawing order, the groups' ids
/// (outermost first), the layers whose masks were cleared, and how many names were cut.
pub(crate) struct Placed {
    pub map: String,
    pub layers: Vec<u32>,
    pub groups: Vec<u32>,
    pub unmasked: Vec<String>,
    names_cut: usize,
    /// How many of `unmasked`, at its end, lost a raster mask (#3147) rather than a polygon one.
    raster_unmasked: usize,
    /// The layers whose tone (#5200) lost its mask.
    tones_unmasked: Vec<String>,
}

impl Placed {
    /// The layers whose masks, their own or their tone's, were cleared.
    pub(crate) fn cleared(&self) -> Vec<&String> {
        let tones = self.tones_unmasked.iter().filter(|l| !self.unmasked.contains(l));
        self.unmasked.iter().chain(tones).collect()
    }

    /// Says the names cut and the masks lost, after the notice of what was added (`what`: the
    /// command).
    pub(crate) fn say(&self, s: &mut Session, what: &str) {
        use rustgis_data::loss::LossCode;
        let (map, names_cut) = (&self.map, self.names_cut);
        if names_cut > 0 {
            s.notify_loss(
                LossCode::ChangedCut,
                format!("{what}: {names_cut} copied name(s) cut so \" copy\" and a number fit in {} characters", super::MAX_NAME).into(),
            );
        }
        let (polygons, rasters) = self.unmasked.split_at(self.unmasked.len().saturating_sub(self.raster_unmasked));
        // One notice for the kind, polygon and raster masks together.
        let tones = match self.tones_unmasked.as_slice() {
            [] => None,
            [one] => Some(format!("{one}'s tone lost its mask and covers the whole layer: {map} has no polygon layer by that name")),
            many => Some(format!(
                "the tones of {} lost their masks and cover the whole layers: {map} has no polygon layers by those names",
                many.join(", ")
            )),
        };
        let lost: Vec<String> = [("polygon", polygons), ("raster", rasters)]
            .into_iter()
            .filter_map(|(kind, layers)| match layers {
                [] => None,
                [one] => Some(format!("{one} lost its mask: {map} has no {kind} layer by that name")),
                many => Some(format!("{} lost their masks: {map} has no {kind} layers by those names", many.join(", "))),
            })
            .chain(tones)
            .collect();
        if !lost.is_empty() {
            s.notify_loss(LossCode::DroppedMask, lost.join("; ").into());
        }
    }
}

/// Places `clip`'s layers and groups in map `mi` as Paste Layers does (#2870 shares it): into
/// `p`'s `"group"` at its top, or at its position `"to"` (the top by default); a name the map
/// has gets " copy", and a mask follows its layer when that came too ([`Placed::say`] says
/// what that changed).
pub(crate) fn place(s: &mut Session, mi: usize, clip: LayerClip, p: &Value) -> Result<Placed, String> {
    let m = s.project.maps.get(mi).ok_or("no such map")?;
    let into = match p.get("group") {
        None | Some(Value::Null) => None,
        Some(_) => Some(super::group::group_id(m, p)?),
    };
    let to = match p.get("to") {
        None | Some(Value::Null) => None,
        Some(_) => Some(uint(p, "to").ok_or("to must be a position: 0 at the top")?),
    };
    if into.is_some() && to.is_some() {
        return Err("give a group or a position, not both".into());
    }
    if into.is_some() && clip.layers.is_empty() && clip.groups.is_empty() {
        return Err("nothing copied to paste into a group".into());
    }
    // A local engineering drawing and a layer with a place on the globe never share a map
    // (#1971): a map with no layer with a place takes the copies' kind.
    let kinds =
        || clip.layers.iter().filter_map(|l| super::navigate::placed_system(l).map(|c| (c == rustgis_data::raster::Crs::Engineering, l)));
    let mut ready = None;
    if let Some((engineering, first)) = kinds().next() {
        if let Some((_, other)) = kinds().find(|(e, _)| *e != engineering) {
            return Err(format!(
                "{} and {} can't be pasted together: a local engineering drawing has no place on the globe, and a map shows one kind or the other",
                first.name, other.name
            ));
        }
        if !m.layers.iter().any(|l| super::navigate::placed_system(l).is_some()) && !super::holds_tile_data(m) {
            ready = (engineering != (m.projection == rustgis_map::Projection::Engineering)).then_some(engineering);
        } else if let Some(why) = super::navigate::kind_refused(m, engineering, &first.name) {
            return Err(why);
        }
    }
    let groups = clip.groups;
    if m.groups.len().saturating_add(groups.len()) > MAX_GROUPS {
        return Err(format!("a map holds at most {MAX_GROUPS} groups"));
    }
    // Each copied group's level among the copied ones (1: copied without the group holding it).
    let copied = |id: u32| groups.iter().any(|g| g.id == id);
    let depths: HashMap<u32, usize> = groups
        .iter()
        .map(|g| {
            let mut depth = 1;
            let mut up = g.parent.filter(|p| copied(*p));
            while let Some(p) = up.filter(|_| depth <= MAX_GROUP_DEPTH) {
                depth += 1;
                up = groups.iter().find(|x| x.id == p).and_then(|x| x.parent).filter(|p| copied(*p));
            }
            (g.id, depth)
        })
        .collect();
    let deepest = depths.values().copied().max().unwrap_or(0);
    if into.is_some_and(|g| m.group_depth(g).saturating_add(deepest) > MAX_GROUP_DEPTH) {
        return Err(format!("groups nest at most {MAX_GROUP_DEPTH} levels deep"));
    }
    // Where the copies go: above this layer (`None`: the bottom, as on an empty map).
    let before = match into {
        Some(g) => m.group_layers(g).first().copied(),
        None => m.layers.get(usize::try_from(to.unwrap_or(0)).unwrap_or(usize::MAX)).map(|l| l.id),
    };
    let look = super::navigate::new_look(s);
    let m = s.project.maps.get_mut(mi).ok_or("no such map")?;
    let removed = ready.map_or(0, |engineering| super::navigate::ready_map(m, engineering, look));
    let name = m.name.clone();
    super::navigate::say_tiles_removed(s, &name, removed);
    let m = s.project.maps.get_mut(mi).ok_or("no such map")?;
    let mut new_ids: HashMap<u32, u32> = HashMap::new();
    // Each pasted layer's name as copied, in drawing order, to find masks by.
    let mut copied: Vec<(String, u32)> = Vec::new();
    // Each pasted layer's name and identity as copied, for the joins that read it.
    let mut read_as: Vec<(String, u64, u32)> = Vec::new();
    let mut pasted: Vec<u32> = Vec::new();
    // Copies' names cut so " copy" and a number fit, counted to be said.
    let mut names_cut = 0usize;
    for mut l in clip.layers {
        let (old, instance) = (l.id, l.instance_id());
        let (name, cut) = unique_layer_name(m, &l.name);
        names_cut += usize::from(cut);
        let was = std::mem::replace(&mut l.name, name.clone());
        l.dataset.name = name.clone();
        let id = m.add_layer(l);
        m.place_layer(id, into, before)?;
        new_ids.insert(old, id);
        read_as.push((was.clone(), instance, id));
        copied.push((was, id));
        pasted.push(id);
    }
    // A join whose layer was pasted too reads that copy (#4161).
    super::join::follow_copies(m, &read_as);
    // A mask follows its layer when that was pasted too; one the map lacks is cleared. Masks are
    // found as the renderer finds them: the first polygon layer of that name, case aside (ASCII).
    // A raster mask (#3147) follows its raster the same way, found as a raster layer.
    let (mut unmasked, mut raster_unmasked): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    for id in &pasted {
        let Some((mask, raster)) = m.layer(*id).and_then(mask_name).map(|(n, r)| (n.clone(), r)) else { continue };
        let pasted_layers = copied.iter().filter_map(|(name, id)| m.layer(*id).map(|l| (name.as_str(), l)));
        let found = mask_target(&mask, raster, pasted_layers, m, &pasted).map(|l| l.id);
        let target = found.and_then(|c| m.layer(c)).map(|l| l.name.clone());
        if let Some(l) = m.layer_mut(*id) {
            if target.is_none() {
                if raster { &mut raster_unmasked } else { &mut unmasked }.push(l.name.clone());
            }
            match (raster, target) {
                (false, target) => l.mask = target,
                (true, Some(target)) => l.raster_mask.iter_mut().for_each(|r| r.raster = target.clone()),
                (true, None) => l.raster_mask = None,
            }
        }
    }
    // A tone's mask (#5200) as a layer's own.
    let mut tones_unmasked = Vec::new();
    for id in &pasted {
        let Some(mask) = m.layer(*id).and_then(tone_mask_name).cloned() else { continue };
        let pasted_layers = copied.iter().filter_map(|(name, id)| m.layer(*id).map(|l| (name.as_str(), l)));
        let target = mask_target(&mask, false, pasted_layers, m, &pasted).map(|l| l.name.clone());
        let Some(l) = m.layer_mut(*id) else { continue };
        if target.is_none() {
            tones_unmasked.push(l.name.clone());
        }
        if let Some(tone) = &mut l.tone {
            tone.mask = tone.mask.take().zip(target).map(|(mask, layer)| rustgis_map::effects::ToneMask { layer, ..mask });
        }
    }
    let mut group_ids = Vec::new();
    // Outermost first, so each subgroup's parent is pasted before it.
    let mut groups = groups;
    groups.sort_by_key(|g| depths.get(&g.id).copied().unwrap_or(0));
    let mut new_groups: HashMap<u32, u32> = HashMap::new();
    let mut old_befores: Vec<(u32, Option<u32>)> = Vec::new();
    for mut g in groups {
        let old = g.id;
        let old_before = g.before.take();
        g.children = g.children.iter().filter_map(|c| new_ids.get(c).copied()).collect();
        let (name, cut) = unique_group_name(m, &g.name);
        g.name = name;
        names_cut += usize::from(cut);
        g.parent = match g.parent.and_then(|p| new_groups.get(&p)) {
            Some(p) => Some(*p),
            None => into,
        };
        let gid = m.add_group(g);
        new_groups.insert(old, gid);
        group_ids.push(gid);
        old_befores.push((gid, old_before));
    }
    // Adding a group gathers its layers before its subgroups exist, which can reorder them: the
    // copied order is put back, then each group (outermost first) gathered again, as a clipboard or
    // layer file that splits a group with another layer would leave it split. A no-op otherwise.
    m.restore_order(&pasted);
    for g in &group_ids {
        m.gather_group(*g);
    }
    // Remap empty groups' `before` anchors once every pasted layer and group has its new id; drop
    // any anchor that wasn't copied, isn't uniquely a sibling at the same level, or forms a cycle (#4065).
    let mut remapped_anchors: Vec<(u32, u32)> = Vec::new();
    for (gid, old_before) in old_befores {
        let Some(old_target) = old_before else { continue };
        if !m.group_layers(gid).is_empty() {
            continue;
        }
        let parent = m.group(gid).and_then(|g| g.parent);
        let layer_target = new_ids.get(&old_target).copied().filter(|&id| m.group_of(id).map(|g| g.id) == parent);
        let group_target =
            new_groups.get(&old_target).copied().filter(|&id| id != gid && m.group(id).is_some_and(|tg| tg.parent == parent));
        match (layer_target, group_target) {
            (Some(target), None) | (None, Some(target)) => remapped_anchors.push((gid, target)),
            _ => {}
        }
    }
    for (gid, target) in remapped_anchors {
        if let Some(g) = m.groups.iter_mut().find(|g| g.id == gid) {
            g.before = Some(target);
        }
    }
    // Group files already reported cycles via `tidy_group_file_anchors`, and live maps stay
    // acyclic, so this break is defensive.
    let _ = rustgis_map::break_group_anchor_cycles(&mut m.groups);
    let map = m.name.clone();
    if mi == s.project.active_map
        && let Some(first) = pasted.first()
    {
        s.active_layer = Some(*first);
    }
    let rasters = raster_unmasked.len();
    unmasked.extend(raster_unmasked);
    Ok(Placed { map, layers: pasted, groups: group_ids, unmasked, names_cut, raster_unmasked: rasters, tones_unmasked })
}

/// Resolves explicit layer lists and expanded groups with copy's precise active-layer fallback.
pub(crate) fn copy_selection(input: &impl super::InputSource, p: &Value) -> Result<(Vec<u32>, Vec<LayerGroup>), String> {
    let context = input.input_context();
    let s = &context;
    let mut ids: Vec<u32> = Vec::new();
    let mut groups: Vec<LayerGroup> = Vec::new();
    if let Some(v) = p.get("group").filter(|v| !v.is_null()) {
        for g in list(v)? {
            let id = super::group::group_id(s.map(), &json!({"group": g}))?;
            let m = s.map();
            // The group and its subgroups, outermost first, each once.
            let mut tree = vec![id];
            tree.extend(m.subgroups(id));
            tree.sort_by_key(|g| m.group_depth(*g));
            for gid in tree {
                let Some(group) = m.group(gid) else { continue };
                if groups.iter().all(|x| x.id != gid) {
                    ids.extend(&group.children);
                    groups.push(group.clone());
                }
            }
        }
    }
    match p.get("layer") {
        Some(v @ Value::Array(_)) => {
            for v in list(v)? {
                ids.push(s.layer_id(&json!({"layer": v}))?);
            }
        }
        Some(v) if !v.is_null() => ids.push(s.layer_id(p)?),
        // The active layer by default, unless only groups are copied.
        _ if groups.is_empty() => ids.push(s.layer_id(p)?),
        _ => {}
    }
    let m = s.map();
    ids.sort_by_key(|id| m.layer_index(*id));
    ids.dedup();
    // Preserve source outline order among equal-depth groups so pasted siblings sharing a `before`
    // anchor keep their source order regardless of selection order (#4065).
    let mut outline_pos: HashMap<(Option<u32>, u32), usize> = HashMap::new();
    for g in &groups {
        if !outline_pos.contains_key(&(g.parent, g.id)) {
            for (pos, item) in m.outline(g.parent).into_iter().enumerate() {
                if let rustgis_map::Outline::Group(id) = item {
                    outline_pos.insert((g.parent, id), pos);
                }
            }
        }
    }
    groups.sort_by_key(|g| (m.group_depth(g.id), outline_pos.get(&(g.parent, g.id)).copied().unwrap_or(usize::MAX)));
    Ok((ids, groups))
}

/// Binds the copied layer subtree and copied group membership without changing the clipboard.
fn copy_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let s = input;
    let (ids, groups) = copy_selection(input, p)?;
    let mut inputs = super::Inputs::layers(ids.iter().filter_map(|id| s.map().layer(*id)).map(|l| (s.map(), l)));
    inputs.state = json!(groups.iter().map(|g| (g.id, g.parent, &g.children, g.before)).collect::<Vec<_>>());
    Ok(inputs)
}
/// Binds detached clipboard incarnations, destination and existing mask dependencies without rebinding ids.
fn paste_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let s = input;
    let clip = s.layer_clipboard.as_ref().ok_or("no layers have been copied")?;
    let map = s.project.maps.get(super::navigate::map_at(input, p)?).ok_or("no map")?;
    let group = p.get("group").filter(|v| !v.is_null()).map(|_| super::group::group_id(map, p)).transpose()?;
    let tones = clip.layers.iter().filter_map(tone_mask_name).map(|name| (name, false));
    let masks = clip.layers.iter().filter_map(mask_name).chain(tones).filter_map(|(name, raster)| {
        let found = mask_target(name, raster, clip.layers.iter().map(|l| (l.name.as_str(), l)), map, &[])?;
        map.layers.iter().find(|l| std::ptr::eq(*l, found))
    });
    let mut inputs = super::Inputs::layers(masks.map(|l| (map, l)));
    inputs.maps.push(map.instance_id());
    inputs.state = json!({"group":group,"clipboard":clip.layers.iter().map(|l|(l.instance_id(),&l.name,&l.mask,&l.raster_mask,&l.tone,crate::policy::input_source(l))).collect::<Vec<_>>(),"groups":clip.groups.iter().map(|g|(g.id,g.parent,&g.children,g.before)).collect::<Vec<_>>()});
    Ok(inputs)
}

/// The layer a pasted layer is masked by, and whether it is a raster (#3147).
fn mask_name(l: &Layer) -> Option<(&String, bool)> {
    l.mask.as_ref().map(|n| (n, false)).or_else(|| l.raster_mask.as_ref().map(|r| (&r.raster, true)))
}

/// The polygon layer a pasted layer's tone (#5200) is masked by.
fn tone_mask_name(l: &Layer) -> Option<&String> {
    l.tone.as_ref()?.mask.as_ref().map(|m| &m.layer)
}

/// Copied polygons (or with `raster`, rasters) win over the destination's first matching one,
/// exactly as paste remaps masks. The destination's are those it had: not the `pasted` layers,
/// which a copy's new name could match.
fn mask_target<'a>(
    name: &str,
    raster: bool,
    copied: impl IntoIterator<Item = (&'a str, &'a Layer)>,
    destination: &'a Map,
    pasted: &[u32],
) -> Option<&'a Layer> {
    let masks = |l: &Layer| if raster { l.is_raster() } else { l.geometry_type() == GeometryType::Polygon };
    copied
        .into_iter()
        .find(|(was, l)| was.eq_ignore_ascii_case(name) && masks(l))
        .map(|(_, l)| l)
        .or_else(|| destination.layers.iter().find(|l| !pasted.contains(&l.id) && l.name.eq_ignore_ascii_case(name) && masks(l)))
}
