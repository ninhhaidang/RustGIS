//! A map published to GeoLens (`"target": "webMap"`): its feature and raster layers as datasets
//! and the map that shows them with their styles, published again to the same map.
//!
//! `share.analyzeGeoLens` reads the server's capabilities and lists what a publish sends, creates,
//! updates and takes off the map ([`super::map`]); nothing of the map is sent. It records the map's
//! shared item with the map's key and each uploaded layer's dataset key, so the project holds
//! every key before a publish sends one. `share.publishGeoLens` sends only what Analyze listed: it
//! exports and uploads each layer, dry-runs the datasets and the map together and stops at a
//! warning it wasn't told to accept, then publishes both. GeoLens writes the map with them when no
//! dataset waits for an import; else it follows the jobs and sends the map again once they are in.
//! From the first request that can change the server on, the item is marked as sent however the run
//! ends.

use std::path::Path;

use rustgis_data::GeometryType;
use rustgis_data::loss::{LossCode, Note, Notes};
use serde_json::{Value, json};
use sha2::Digest;

use super::desktop::{
    Capabilities, Ended, Exported, Message, Scratch, UNSAVED, UPLOAD_WAIT, WAIT, accepted, at_most, capabilities, catalog_title, connect,
    dataset_id, dataset_landed, date_fields, dates_note, export, flag, follow, mark_dataset_sent, new_key, next_publish, on_server_dataset,
    one_line, page, reconcile_newer_dataset, refusal, refused_request, refused_status, refused_why, same_server, saved_with, sent_item,
    server_key, to_go_ahead, unique_map, valid_key, wrote,
};
use super::map::{self, Shows};
use super::style::{Loss, LossKind};
use super::{DESKTOP, MAP_KIND};
use crate::Session;
use crate::cmd::exports::{Then, Work, Wrote};
use crate::cmd::sharing::{MapDataset, RemoteItem, SharedItem};
use crate::render::rustgis_tiles::{cache, logins};

/// The oldest GeoLens that takes a map with its bookmarks and groups, as `(major, minor)`.
const MAPS_FROM: (u64, u64) = (1, 36);
/// Most datasets one manifest takes.
const MAX_DATASETS: usize = 100;
/// Longest map description, in characters.
const MAX_DESCRIPTION: usize = 2000;
/// Most groups an entry takes.
const MAX_GROUPS: usize = 100;

/// Whether the command publishes a map (`"target": "webMap"`) rather than a layer.
pub(super) fn is_map(p: &Value) -> Result<bool, String> {
    match p.get("target") {
        None | Some(Value::Null) => Ok(false),
        Some(v) => match v.as_str() {
            Some("webMap") => Ok(true),
            Some("webLayer") => Ok(false),
            _ => Err("target must be \"webMap\" or \"webLayer\"".into()),
        },
    }
}

/// What both commands read of the session.
struct Target {
    m: rustgis_map::Map,
    api: String,
    bound: String,
    connection: String,
    /// The map's item on that server, if it has one.
    item: Option<SharedItem>,
    /// Items on that server that belong to no map now and were made from one of this name.
    detached: Vec<u32>,
}

fn target(s: &Session, p: &Value, as_new: bool) -> Result<Target, String> {
    if s.downloads_files() {
        return Err(DESKTOP.into());
    }
    let name = match p.get("map") {
        None | Some(Value::Null) => s.map().name.as_str(),
        Some(v) => v.as_str().ok_or("map must be a map's name")?,
    };
    let m = unique_map(&s.project.maps, name)?.ok_or_else(|| format!("no map '{name}'"))?;
    let (c, api, bound) = connect(s, p)?;
    let ours = |i: &&SharedItem| i.kind == MAP_KIND && i.remote.as_ref().is_some_and(|r| same_server(&r.server, &api));
    let item = match p.get("item") {
        None | Some(Value::Null) => {
            let of_map: Vec<&SharedItem> =
                s.project.shared.iter().filter(ours).filter(|i| i.remote.as_ref().is_some_and(|r| r.map == m.name)).collect();
            if of_map.len() > 1 && !as_new {
                let ids: Vec<String> = of_map.iter().map(|i| i.id.to_string()).collect();
                return Err(format!(
                    "which GeoLens map {} goes to is unclear: the project lists shared items for it on this server ({}); name the item (\"item\": {}) to publish to its map",
                    m.name,
                    ids.join(", "),
                    ids.last().map_or("", String::as_str)
                ));
            }
            of_map.last().map(|i| (*i).clone())
        }
        Some(v) => {
            let n = v.as_u64().or_else(|| v.as_str().and_then(|t| t.trim().parse().ok())).ok_or("item must be a shared item's id")?;
            let i = s.project.shared.iter().find(|i| u64::from(i.id) == n).ok_or_else(|| format!("no shared item {n}"))?;
            check_owner(&s.project.maps, i, &api, &m.name)?;
            Some(i.clone())
        }
    };
    let detached = s
        .project
        .shared
        .iter()
        .filter(ours)
        .filter(|i| i.source == m.name && i.remote.as_ref().is_some_and(|r| r.map.is_empty()))
        .map(|i| i.id)
        .collect();
    if let Some(r) = item.as_ref().and_then(|i| i.remote.as_ref())
        && !(valid_key(&r.dataset_key) && r.datasets.iter().all(|d| d.key.is_empty() || valid_key(&d.key)))
    {
        return Err(format!("the map's shared item has a key that can't be sent: the project file may be damaged; {AS_NEW}"));
    }
    Ok(Target { m: m.clone(), api, bound, connection: c.id.clone(), item, detached })
}

const AS_NEW: &str =
    "publish the map as new (share.analyzeGeoLens with \"asNew\": true, then share.publishGeoLens with the \"item\" it answers)";

/// Refuses `item` for map `name` when it isn't a map's on `server`, or is another map's.
fn check_owner(maps: &[rustgis_map::Map], item: &SharedItem, server: &str, name: &str) -> Result<(), String> {
    let n = item.id;
    let r = item
        .remote
        .as_ref()
        .filter(|_| item.kind == MAP_KIND)
        .ok_or_else(|| format!("shared item {n} isn't a map published to GeoLens"))?;
    if !same_server(&r.server, server) {
        return Err(format!("shared item {n} was published to {}; name a connection to that server", r.server));
    }
    if r.map != name && maps.iter().any(|m| m.name == r.map) {
        return Err(format!("shared item {n} is the map {}'s: name {name}'s own item, or {AS_NEW}", r.map));
    }
    Ok(())
}

/// What each layer's map layer shows: the dataset it was read from on the server, else an upload
/// to its own dataset key. `recorded` are the keys the map's item holds; a layer without one takes
/// the key of its own item (published on its own to this server), when `own` allows and one item
/// is its, else one made from the map's key and the layer's id.
fn shows_of(s: &Session, t: &Target, map_key: &str, recorded: &[MapDataset], own: bool) -> Vec<(u32, Shows)> {
    let items: Vec<(&str, &RemoteItem)> = s
        .project
        .shared
        .iter()
        .filter(|i| i.kind == super::desktop::KIND)
        .filter_map(|i| i.remote.as_ref().filter(|r| same_server(&r.server, &t.api)).map(|r| (r.dataset_key.as_str(), r)))
        .collect();
    let of_layer = |r: &RemoteItem, id: u32| r.map == t.m.name && r.layer_id == Some(id);
    t.m.layers
        .iter()
        .map(|l| {
            let shows = match on_server_dataset(l, &t.api, &t.connection) {
                Some(id) if is_uuid(&id) => Shows::Dataset(id.to_ascii_lowercase()),
                Some(_) => Shows::Unknown,
                None => {
                    let reads = layer_reads(l);
                    // Its dataset may have been given to another layer since, by that layer's item.
                    let taken = |key: &str| items.iter().any(|(k, r)| *k == key && !r.map.is_empty() && !of_layer(r, l.id));
                    let kept = recorded.iter().find(|d| d.layer_id == l.id && d.reads == reads && !d.key.is_empty() && !taken(&d.key));
                    let mut its = items.iter().filter(|(k, r)| own && of_layer(r, l.id) && valid_key(k));
                    let single = its.next().filter(|_| its.next().is_none()).map(|(k, _)| (*k).to_string());
                    Shows::Upload(kept.map(|d| d.key.clone()).or(single).unwrap_or_else(|| made_key(map_key, l.id, &reads, recorded)))
                }
            };
            (l.id, shows)
        })
        .collect()
}

/// Refuses a layer that goes for the first time and has more than one item of its own on the
/// server: which of their datasets the map should show isn't known.
fn one_item_each(s: &Session, t: &Target, shows: &[(u32, Shows)], recorded: &[MapDataset]) -> Result<(), String> {
    for (id, _) in shows.iter().filter(|(id, w)| matches!(w, Shows::Upload(_)) && recorded_as(recorded, *id, w).is_none()) {
        let its: Vec<&SharedItem> = s
            .project
            .shared
            .iter()
            .filter(|i| {
                i.kind == super::desktop::KIND
                    && i.remote.as_ref().is_some_and(|r| same_server(&r.server, &t.api) && r.map == t.m.name && r.layer_id == Some(*id))
            })
            .collect();
        if its.len() > 1 {
            let listed: Vec<String> = its.iter().map(|i| format!("{} ({})", i.id, i.source)).collect();
            return Err(format!(
                "which dataset {} goes to is unclear: shared items {} are both its on this server; take the one the map isn't to use off the list (share.removeItem), or {AS_NEW}",
                t.m.layer(*id).map_or("", |l| l.name.as_str()),
                listed.join(", "),
            ));
        }
    }
    Ok(())
}

/// Whether layer `l`, or a group it is in, is switched off.
fn hidden(m: &rustgis_map::Map, l: &rustgis_map::Layer) -> bool {
    !l.visible || m.groups_of(l.id).iter().any(|g| !g.visible)
}

/// The dataset `recorded` holds for layer `id` as `shows` has it: a layer read from the server has
/// no key of its own there.
fn recorded_as<'a>(recorded: &'a [MapDataset], id: u32, shows: &Shows) -> Option<&'a MapDataset> {
    recorded.iter().find(|d| match shows {
        Shows::Upload(key) => d.key == *key,
        Shows::Dataset(dataset) => d.key.is_empty() && d.layer_id == id && d.id.as_ref() == Some(dataset),
        _ => false,
    })
}

/// Leaves the map's hidden layers out of `shows`, but those `keep` takes.
fn leave_out_hidden(m: &rustgis_map::Map, shows: &mut [(u32, Shows)], keep: impl Fn(u32, &Shows) -> bool) {
    for (id, s) in shows {
        if m.layer(*id).is_some_and(|l| hidden(m, l)) && !keep(*id, s) {
            *s = Shows::Hidden;
        }
    }
}

/// The ids of the layers `includeHidden` names, each one of the map's.
fn named_layers(p: &Value, m: &rustgis_map::Map) -> Result<Vec<u32>, String> {
    let Some(v) = p.get("includeHidden").filter(|v| !v.is_null()) else { return Ok(Vec::new()) };
    let list = v.as_array().ok_or("includeHidden must be a list of layer names or ids")?;
    list.iter()
        .map(|v| {
            let found: Vec<u32> = match (v.as_u64(), v.as_str()) {
                (Some(n), _) => m.layers.iter().filter(|l| u64::from(l.id) == n).map(|l| l.id).collect(),
                (None, Some(name)) => m.layers.iter().filter(|l| l.name == name).map(|l| l.id).collect(),
                _ => return Err("includeHidden must be a list of layer names or ids".into()),
            };
            match found.as_slice() {
                [id] => Ok(*id),
                [] => Err(format!("includeHidden: {} has no layer {v}", m.name)),
                _ => Err(format!("includeHidden: {} has more than one layer {v}: give the layer's id", m.name)),
            }
        })
        .collect()
}

/// The dataset key made for layer `id`: `<map key>-l<id>`, with a suffix of its own when another
/// layer that had the id was sent to that one.
fn made_key(map_key: &str, id: u32, reads: &str, recorded: &[MapDataset]) -> String {
    let base = format!("{map_key}-l{id}");
    if !recorded.iter().any(|d| d.key == base) {
        return base;
    }
    // FNV-1a: a short, stable name for the layer, the same on every computer and run.
    let hash = reads.bytes().fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    format!("{base}-{hash:08x}")
}

/// Refuses layer `at` (its map's name and its id there) the dataset of layer item `item` when a map's
/// item has it for another layer still in the project: the layer's data would replace what the
/// GeoLens map shows of the other. An item that is the layer's already is refused only while a
/// published map shows the dataset, as after an Undo that brings back a map whose copy took an item.
pub(super) fn check_not_shown(project: &crate::project::Project, item: &SharedItem, at: (&str, u32)) -> Result<(), String> {
    let Some(r) = item.remote.as_ref() else { return Ok(()) };
    let its_own = (r.map.as_str(), r.layer_id) == (at.0, Some(at.1));
    for of in project.shared.iter().filter(|i| i.kind == MAP_KIND).filter_map(|i| i.remote.as_ref()) {
        if !same_server(&of.server, &r.server) {
            continue;
        }
        // A deleted map's layers can live on in its copies.
        let deleted = !project.maps.iter().any(|m| m.name == of.map);
        for d in of.datasets.iter().filter(|d| d.key == r.dataset_key && (d.shown || !its_own)) {
            let layers: Vec<(&str, &rustgis_map::Layer)> = project
                .maps
                .iter()
                .filter(|m| deleted || m.name == of.map)
                .filter_map(|m| Some((m.name.as_str(), m.layer(d.layer_id).filter(|l| layer_reads(l) == d.reads)?)))
                .collect();
            if layers.iter().any(|(map, l)| (*map, l.id) == at) {
                continue;
            }
            let Some((map, l)) = layers.first() else { continue };
            let first = if its_own { "" } else { "name this layer's own item, or " };
            let or = if its_own && !deleted {
                format!(", or give {} a dataset of its own by analyzing and publishing the map {map} again", l.name)
            } else {
                String::new()
            };
            return Err(format!(
                "a GeoLens map shows {} (map {map}) from the dataset of shared item {}: {first}publish this layer as new (share.analyzeGeoLens with \"asNew\": true, then share.publishGeoLens with the \"item\" it answers){or}",
                l.name, item.id
            ));
        }
    }
    Ok(())
}

/// What tells a map's layer from another that later takes its id, which a rename leaves alone:
/// its kind and the name of the file it reads.
pub(super) fn layer_reads(l: &rustgis_map::Layer) -> String {
    // An address can hold a login or a token, which the project file must not keep and which change
    // while the layer stays the same.
    let file = |path: &str| {
        use crate::durable::Kept;
        let public = match crate::durable::public_address(path) {
            Kept::Unchanged => path.to_string(),
            Kept::Changed(public) => public,
            Kept::Withheld(_) => String::new(),
        };
        let web = public.contains("://");
        let public = if web { public.split(['?', '#']).next().unwrap_or("") } else { &public };
        let name = public.rsplit(['/', '\\']).next().unwrap_or("");
        if web { name.rsplit('@').next().unwrap_or("") } else { name }.to_string()
    };
    if l.is_raster() {
        let path = l
            .raster
            .as_ref()
            .and_then(|r| r.path.clone().or_else(|| r.preview_ok("reading where the raster came from").and_then(|d| d.source.clone())));
        return format!("raster:{}", path.as_deref().map(file).unwrap_or_default());
    }
    // Saved in the project file, so these names stay as they are.
    let kind = match l.geometry_type() {
        GeometryType::Point => "Point",
        GeometryType::Polyline => "Polyline",
        GeometryType::Polygon => "Polygon",
        GeometryType::None => "None",
    };
    format!("{kind}:{}", l.dataset.source.as_deref().map(file).unwrap_or_default())
}

/// The datasets the map's item holds once Analyze has listed `shows`: those already sent, as they
/// are, and one for each layer that goes for the first time.
fn assigned(m: &rustgis_map::Map, shows: &[(u32, Shows)], recorded: &[MapDataset]) -> Vec<MapDataset> {
    let mut out: Vec<MapDataset> = recorded.iter().filter(|d| d.sent).cloned().collect();
    for (id, s) in shows {
        let Some(l) = m.layer(*id) else { continue };
        let (key, dataset) = match s {
            Shows::Upload(key) if uploads(l) => (key.clone(), None),
            Shows::Dataset(dataset) => (String::new(), Some(dataset.clone())),
            _ => continue,
        };
        if recorded_as(&out, *id, s).is_none() {
            out.push(MapDataset {
                key,
                id: dataset,
                layer_id: *id,
                reads: layer_reads(l),
                layer: l.name.clone(),
                sent: false,
                project: String::new(),
                shown: false,
            });
        }
    }
    out
}

/// What a publish sends of each layer, top first, as Analyze lists it and Publish checks it: its
/// name, what its map layer shows, whether it is hidden, its fields and its definition query, or
/// a raster's size. Its feature count and what the publish does to its dataset are added by
/// [`listed_with_counts`], as they change without a new Analyze.
fn listing(m: &rustgis_map::Map, shows: &[(u32, Shows)]) -> Vec<Value> {
    let query = |l: &rustgis_map::Layer| json!(l.definition_query.as_deref().map(str::trim).filter(|q| !q.is_empty()));
    m.layers
        .iter()
        .map(|l| {
            let mut row = json!({"layerId": l.id, "name": l.name, "visible": !hidden(m, l)});
            let shown = shows.iter().find(|(id, _)| *id == l.id).map(|(_, s)| s);
            match shown {
                Some(Shows::Upload(key)) if uploads(l) => {
                    row["shows"] = json!("upload");
                    row["datasetKey"] = json!(key);
                    if let Some(r) = l.raster.as_ref().and_then(|r| r.preview_ok("listing the raster a publish sends")) {
                        row["raster"] = json!({"width": r.width, "height": r.height, "bands": r.bands.len()});
                    } else {
                        row["fields"] =
                            l.dataset.fields.iter().map(|f| json!({"name": f.name, "type": f.ty.label(), "alias": f.alias})).collect();
                        row["definitionQuery"] = query(l);
                    }
                }
                Some(Shows::Dataset(id)) => {
                    row["shows"] = json!("dataset");
                    row["datasetId"] = json!(id);
                    row["definitionQuery"] = query(l);
                }
                _ => row["shows"] = json!("leftOut"),
            }
            row
        })
        .collect()
}

/// `rows` with each uploaded layer's feature count (as its source says it for a layer read in
/// place, "not counted" when it doesn't, since counting would read the whole source), whether
/// the publish makes its dataset or updates the one sent before, and why a layer is left out.
fn listed_with_counts(m: &rustgis_map::Map, mut rows: Vec<Value>, shows: &[(u32, Shows)], on_server: &[MapDataset]) -> Vec<Value> {
    for row in rows.iter_mut().filter(|r| r["shows"] == "leftOut") {
        let is_hidden = shows.iter().any(|(id, s)| row["layerId"] == *id && matches!(s, Shows::Hidden));
        row["why"] = json!(if is_hidden { "hidden" } else { "notShown" });
    }
    for row in rows.iter_mut().filter(|r| r["shows"] == "upload") {
        let sent = on_server.iter().find(|d| row["datasetKey"] == d.key.as_str());
        row["action"] = json!(if sent.is_some() { "update" } else { "create" });
        if let Some(d) = sent.filter(|d| row["name"] != d.layer.as_str()) {
            row["lastSentAs"] = json!(d.layer);
        }
        if row.get("fields").is_some()
            && let Some(l) = row["layerId"].as_u64().and_then(|id| m.layer(u32::try_from(id).ok()?))
        {
            row["features"] = l.feature_count().map_or_else(|| json!("not counted"), |n| json!(n));
        }
    }
    rows
}

/// The layers of the map's last publish that this one takes off it.
fn taken_off(m: &rustgis_map::Map, shows: &[(u32, Shows)], recorded: &[MapDataset]) -> Vec<MapDataset> {
    let stays = |d: &MapDataset| {
        shows.iter().any(|(id, s)| match s {
            Shows::Upload(key) => *key == d.key && m.layer(*id).is_some_and(uploads),
            Shows::Dataset(dataset) => d.key.is_empty() && d.layer_id == *id && d.id.as_ref() == Some(dataset),
            _ => false,
        })
    };
    recorded.iter().filter(|d| d.shown && !stays(d)).cloned().collect()
}

/// A digest of what Analyze listed, kept in the map's item.
fn digest(rows: &[Value]) -> String {
    // The layers' order isn't a part of what goes out.
    let mut rows: Vec<&Value> = rows.iter().collect();
    rows.sort_by_key(|r| r["layerId"].as_u64());
    let text = json!(rows).to_string();
    sha2::Sha256::digest(text.as_bytes()).iter().take(16).map(|b| format!("{b:02x}")).collect()
}

fn is_uuid(s: &str) -> bool {
    s.len() == 36 && s.chars().enumerate().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == '-' } else { c.is_ascii_hexdigit() })
}

/// The server's version checked: maps publish from [`MAPS_FROM`].
fn publishes_maps(caps: &Capabilities) -> Result<(), String> {
    match caps.version {
        Some(v) if v >= MAPS_FROM => Ok(()),
        _ => Err(format!(
            "the server is too old to publish maps to: GeoLens {}.{} or later publishes them (publish.version)",
            MAPS_FROM.0, MAPS_FROM.1
        )),
    }
}

/// Why the server can't take the map's uploads, before one is made.
fn too_many(m: &rustgis_map::Map, shows: &[(u32, Shows)]) -> Option<String> {
    let n = shows.iter().filter(|(id, s)| matches!(s, Shows::Upload(_)) && m.layer(*id).is_some_and(uploads)).count();
    (n > MAX_DATASETS).then(|| format!("{} has {n} layers to upload, more than the {MAX_DATASETS} a publish takes", m.name))
}

/// The code RustGIS reports for each loss. A layer read from the server is published as it is there.
fn code_of(kind: LossKind) -> Option<LossCode> {
    match kind {
        LossKind::ExternalLayer | LossKind::UnsupportedLayer | LossKind::LocalRaster | LossKind::Basemap | LossKind::NoFeatures => {
            Some(LossCode::DroppedLayer)
        }
        LossKind::ServerDataset => None,
        LossKind::OverLimit => Some(LossCode::DroppedOverLimit),
        LossKind::SymbolStyle
        | LossKind::RuleStyle
        | LossKind::LabelStyle
        | LossKind::ScaleRangeClamped
        | LossKind::NestedGroup
        | LossKind::RasterStyle => Some(LossCode::ApproximatedStyle),
    }
}

/// What a FlatGeobuf upload does to the date fields of the layers map `m` uploads, as one note.
fn map_dates(m: &rustgis_map::Map, shows: &dyn Fn(&rustgis_map::Layer) -> Shows) -> Option<Note> {
    let uploaded = m.layers.iter().filter(|l| uploads(l) && matches!(shows(l), Shows::Upload(_)));
    dates_note(&m.name, uploaded.flat_map(|l| date_fields(l).into_iter().map(|f| format!("{f} of {}", l.name))).collect())
}

/// The loss items as notes, one per loss code with how many items it has.
fn loss_notes(map: &str, loss: &[Loss]) -> Vec<Note> {
    let mut notes = Vec::new();
    for code in [Some(LossCode::DroppedLayer), Some(LossCode::DroppedOverLimit), Some(LossCode::ApproximatedStyle), None] {
        let items: Vec<String> = loss
            .iter()
            .filter(|l| code_of(l.kind) == code)
            .map(|l| {
                if l.layer.is_empty() {
                    format!("{}: {}", l.kind.name(), l.detail)
                } else {
                    format!("{}: {} ({})", l.layer, l.detail, l.kind.name())
                }
            })
            .collect();
        if items.is_empty() {
            continue;
        }
        let what = match code {
            Some(LossCode::DroppedLayer) => "leaves out",
            Some(LossCode::DroppedOverLimit) => "cuts or leaves out",
            Some(_) => "draws differently",
            None => "shows as the server has them",
        };
        let text = format!("{map} on GeoLens {what} {} part(s) of the map: {}", items.len(), at_most(items, 10, "part(s)").join("; "));
        notes.push(code.map_or_else(|| Note::plain(text.clone()), |c| Note::loss(c, text.clone())));
    }
    notes
}

/// The project's tables, which no map shows, so none is published with one: their names, and the note
/// that says so. They aren't a loss of the map's, so its notes on GeoLens don't name them.
fn tables_left(project: &crate::Project, map: &str) -> (Vec<String>, Option<String>) {
    let names: Vec<String> = project.tables.iter().map(|t| rustgis_data::loss::shown(&t.name)).collect();
    let shown = at_most(names.iter().map(|n| format!("'{n}'")).collect(), 10, "table(s)").join(", ");
    let note = (!names.is_empty()).then(|| format!("{map}: the project's tables have no geometry, so they aren't published: {shown}"));
    (names, note)
}

/// A loss item as JSON.
fn loss_json(loss: &[Loss]) -> Vec<Value> {
    loss.iter().map(|l| json!({"layer": l.layer, "path": l.path, "kind": l.kind.name(), "detail": l.detail})).collect()
}

pub(super) fn analyze_work(s: &Session, p: &Value) -> Result<Work, String> {
    let as_new = flag(p, "asNew")?;
    let mut t = target(s, p, as_new)?;
    let earlier = if as_new { t.item.take().map(|i| i.id) } else { None };
    let remote = t.item.as_ref().and_then(|i| i.remote.clone());
    let key = remote.as_ref().map_or_else(new_key, |r| Ok(r.dataset_key.clone()))?;
    let recorded = remote.as_ref().map(|r| r.datasets.clone()).unwrap_or_default();
    let named = named_layers(p, &t.m)?;
    let mut shows = shows_of(s, &t, &key, &recorded, !as_new);
    // The datasets layers were published to on their own, by key: with the id each has.
    let own: Vec<(String, Option<String>)> = s
        .project
        .shared
        .iter()
        .filter_map(|i| i.remote.as_ref().filter(|r| i.kind == super::desktop::KIND && !r.project.is_empty()))
        .map(|r| (r.dataset_key.clone(), r.dataset_id.clone()))
        .collect();
    let own_of = |key: &str| own.iter().find(|(k, _)| k == key);
    // A hidden layer goes when it is named, or when this map's item has sent it before. One only
    // published on its own was never on the GeoLens map.
    leave_out_hidden(&t.m, &mut shows, |id, s| named.contains(&id) || recorded_as(&recorded, id, s).is_some_and(|d| d.sent));
    let shows = shows;
    if !as_new {
        one_item_each(s, &t, &shows, &recorded)?;
    }
    let mut datasets = assigned(&t.m, &shows, &recorded);
    for d in datasets.iter_mut().filter(|d| !d.sent) {
        if let Some((_, dataset)) = own_of(&d.key) {
            d.id.clone_from(dataset);
        }
    }
    // Those the server has: sent by this map, or by their layers on their own.
    let on_server: Vec<MapDataset> = datasets.iter().filter(|d| d.sent || own_of(&d.key).is_some()).cloned().collect();
    let project = s.path.as_ref().map(|p| p.display().to_string());
    let other_project = remote.as_ref().map(|r| r.project.clone()).filter(|r| !r.is_empty() && Some(r) != project.as_ref());
    let republish = remote.as_ref().is_some_and(|r| !r.project.is_empty());
    let layouts = s.project.layouts.len();
    let catalog_cut = catalog_title(&s.title()).1;
    let (tables, tables_note) = tables_left(&s.project, &t.m.name);
    let hidden_tiles: Vec<String> = t.m.tiles.iter().filter(|t| !t.visible).map(|t| t.name.clone()).collect();
    Ok(Box::new(move || {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let caps = capabilities(&t.bound)?;
        publishes_maps(&caps)?;
        let m = &t.m;
        if sends_features(m, &shows) {
            caps.vector_ext()?;
        }
        let by_id = |l: &rustgis_map::Layer| shows.iter().find(|(id, _)| *id == l.id).map_or(Shows::Unknown, |(_, s)| s.clone());
        let plan = map::plan(m, &key, &by_id, &caps.basemaps)?;
        let rows = listing(m, &shows);
        let listed = digest(&rows);
        let rows = listed_with_counts(m, rows, &shows, &on_server);
        let removed = taken_off(m, &shows, &recorded);
        let mut notes = Notes::new();
        notes.extend(catalog_cut);
        let named = |keep: &dyn Fn(&Value) -> bool| -> Option<String> {
            let names: Vec<String> = rows.iter().filter(|r| keep(r)).filter_map(|r| r["name"].as_str().map(str::to_string)).collect();
            (!names.is_empty()).then(|| at_most(names, 10, "layer(s)").join(", "))
        };
        if rows.iter().any(|r| r.get("fields").is_some()) {
            notes.push(format!("{}: fields hidden in the attribute table are published too", m.name));
        }
        if caps.ext == Some("fgb") {
            notes.extend(map_dates(m, &by_id));
        }
        if let Some(names) = named(&|r| r["shows"] == "upload" && r["visible"] == false) {
            notes.push(format!("{}: {names} are hidden on the map, and their data is uploaded too; the GeoLens map hides them", m.name));
        }
        if let Some(names) = named(&|r| r["why"] == "hidden") {
            notes.push(format!(
                "{}: {names} are hidden on the map and left out. Name the ones to publish in \"includeHidden\", or show them",
                m.name
            ));
        }
        if !hidden_tiles.is_empty() {
            let names = at_most(hidden_tiles, 10, "layer(s)").join(", ");
            notes.push(format!("{}: {names} are web tile layers switched off on the map, and left out", m.name));
        }
        if let Some(names) = named(&|r| r["shows"] == "upload" && r.get("definitionQuery").is_some_and(|q| !q.is_null())) {
            notes.push(format!(
                "{}: the definition queries of {names} leave rows out, and only the rows they keep are uploaded; the feature counts include the rest, and the styles sent name every class",
                m.name
            ));
        }
        if !removed.is_empty() {
            let names = at_most(removed.iter().map(|d| d.layer.clone()).collect(), 10, "layer(s)").join(", ");
            notes.push(format!(
                "{}: {names} were on the map at its last publish and aren't now: Publish takes them off the GeoLens map once \"accept\" lists \"{LAYER_REMOVED}\", and their datasets stay on the server",
                m.name
            ));
        }
        if republish {
            notes.push(format!(
                "{}: what was edited in GeoLens since the last publish is read by Publish before it changes anything: it stops at edited data (A053), and keeps edited styling ({STYLING_KEPT}) unless \"styling\" is \"replace\"",
                m.name
            ));
        }
        if m.thumbnail.as_deref().is_some_and(|t| !t.trim().is_empty()) && !(republish && caps.publish_only) {
            notes.push(format!("{}: its own thumbnail is sent, with whatever layers it shows", m.name));
        }
        let zooms = ["/min_zoom", "/max_zoom", "/label_config/minZoom", "/label_config/maxZoom"];
        if plan.entry["layers"]
            .as_array()
            .is_some_and(|l| l.iter().any(|l| zooms.iter().any(|z| l.pointer(z).is_some_and(Value::is_number))))
        {
            notes.push(format!(
                "{}: scale limits are published as web map zooms, which stand for those scales at the equator and for closer ones away from it: at 60 degrees north or south, a limit of 1:100,000 takes effect at 1:50,000",
                m.name
            ));
        }
        if !plan.loss.is_empty() {
            notes.push(format!(
                "{}: the parts listed as left out or drawn differently are sent with their layers' names, and GeoLens writes them in the map's notes",
                m.name
            ));
        }
        for n in loss_notes(&m.name, &plan.loss) {
            notes.push(n);
        }
        if let Some(left) = tables_note {
            notes.push(left);
        }
        let mut messages = map::analyze_messages(&plan, layouts, caps.tif, republish);
        if let Some(why) = too_many(m, &shows) {
            messages.push(json!({"code": "A013", "severity": "error", "message": why}));
        }
        for e in messages.iter().filter(|r| r["severity"] == "error") {
            let at = e.get("layer").and_then(Value::as_str).unwrap_or(&m.name);
            notes.push(Note::plain(format!(
                "{at}: {} ({}): Publish would refuse it",
                e["message"].as_str().unwrap_or(""),
                e["code"].as_str().unwrap_or("")
            )));
        }
        if let Some(other) = &other_project {
            notes.push(format!(
                "{} was last published to this GeoLens map from {other}: publishing it from this project needs \"update\": true, or publish it as new (\"asNew\": true, then name its item)",
                m.name
            ));
        }
        if let Some(first) = t.detached.first().filter(|_| t.item.is_none() && !as_new) {
            notes.push(format!(
                "{} has no shared item on this server, so its publish makes a new GeoLens map. Shared item {first} is of a map with this name that was deleted; name it (\"item\": {first}) to publish to that one",
                m.name
            ));
        }
        let answer = json!({
            "target": "webMap",
            "map": m.name,
            "action": if republish { "update" } else { "create" },
            "messages": messages,
            "server": t.api,
            "layers": rows,
            "removedLayers": removed.iter().map(|d| json!({"name": d.layer, "datasetId": d.id})).collect::<Vec<_>>(),
            "manifest": plan.entry,
            "loss": loss_json(&plan.loss),
            "tablesLeftOut": tables,
            "otherProject": other_project,
            "earlierItem": earlier,
        });
        let original = m.instance_id();
        let then: Then = Box::new(move |s: &mut Session, out: &mut Value| {
            if unique_map(&s.project.maps, &t.m.name)?.map(rustgis_map::Map::instance_id) != Some(original) {
                return Err(format!("{} was renamed or removed while Analyze ran. Run share.analyzeGeoLens again.", t.m.name));
            }
            let id = record_item(s, &t, &key, datasets, listed)?;
            out["item"] = json!(id);
            out["mapKey"] = json!(key);
            Ok(())
        });
        Ok(wrote(answer, notes, Some(then)))
    }))
}

/// Uploaded layers have a key. A layer read from the server can change datasets without changing its layer id.
fn same_dataset(a: &MapDataset, b: &MapDataset) -> bool {
    a.key == b.key && (!a.key.is_empty() || (a.layer_id, &a.id) == (b.layer_id, &b.id))
}

/// Records map `t`'s item on its server with `key`, the `datasets` its layers are sent to and the
/// digest of what Analyze `listed`: the item it had, now bound to the map, or a new one. Its id.
fn record_item(s: &mut Session, t: &Target, key: &str, datasets: Vec<MapDataset>, listed: String) -> Result<u32, String> {
    let name = &t.m.name;
    if let Some(id) = t.item.as_ref().map(|i| i.id) {
        let Some(i) = s.project.shared.iter_mut().find(|i| i.id == id && i.remote.as_ref().is_some_and(|r| r.dataset_key == key)) else {
            return Err(format!("{name}: its shared item {id} was taken out while Analyze ran; run share.analyzeGeoLens again"));
        };
        check_owner(&s.project.maps, i, &t.api, name)?;
        let before = i.clone();
        i.bind_map(name);
        if let Some(r) = i.remote.as_mut() {
            r.connection.clone_from(&t.connection);
            r.analyzed = listed;
            r.datasets.retain(|d| d.sent);
            let has = |d: &MapDataset| r.datasets.iter().any(|o| same_dataset(o, d));
            let new: Vec<MapDataset> = datasets.into_iter().filter(|d| !has(d)).collect();
            r.datasets.extend(new);
        }
        if *i != before {
            s.mark_unsaved();
        }
        return Ok(id);
    }
    crate::cmd::sharing::make_room(s)?;
    // Above every id Undo and Redo can bring back: this item has no undo step of its own.
    let id = s.highest_shared_id().saturating_add(1);
    let now = crate::cmd::sharing::now();
    s.project.shared.push(SharedItem {
        id,
        kind: MAP_KIND.into(),
        name: name.clone(),
        source: name.clone(),
        path: String::new(),
        created: now,
        updated: now,
        bytes: 0,
        this_session: true,
        remote: Some(RemoteItem {
            server: t.api.clone(),
            connection: t.connection.clone(),
            dataset_key: key.to_string(),
            dataset_id: None,
            project: String::new(),
            map: name.clone(),
            layer_id: None,
            datasets,
            analyzed: listed,
        }),
    });
    s.mark_unsaved();
    Ok(id)
}

/// GeoLens's code for an item more visible than now, which `accept` lets go: also what a publish
/// stops with when an item it makes would be shared past its owner.
const WIDER_SHARING: &str = "A057";
/// The code of a layer a republish takes off the map, which `accept` lets go: GeoLens answers it
/// as information, so a publish would otherwise go ahead without asking.
const LAYER_REMOVED: &str = "A059";
/// GeoLens's code for a republish that kept the map's styling, edited there.
const STYLING_KEPT: &str = "A070";
/// GeoLens's code for a map layer whose dataset isn't in yet: the map is sent again once it is.
const NOT_READY: &str = "A052";
/// The code of a map whose sharing was lowered before its datasets', and that wasn't written after.
const LOWERED_FIRST: &str = "A077";
/// GeoLens's code for a layer whose dataset some of the map's readers can't read.
const SHARED_NARROWER: &str = "A056";

/// Whether the publish uploads layer `l`'s data: a raster with its data, or features with shapes.
fn uploads(l: &rustgis_map::Layer) -> bool {
    let raster = l.raster.as_ref().is_some_and(|r| r.data.is_some());
    !l.graphics && (if l.is_raster() { raster } else { l.geometry_type() != GeometryType::None })
}

/// Whether the publish uploads features, not only rasters.
fn sends_features(m: &rustgis_map::Map, shows: &[(u32, Shows)]) -> bool {
    let upload = |l: &rustgis_map::Layer| shows.iter().any(|(id, s)| *id == l.id && matches!(s, Shows::Upload(_)));
    m.layers.iter().any(|l| !l.is_raster() && uploads(l) && upload(l))
}

/// One layer as uploaded.
struct Sent {
    layer: String,
    key: String,
    job: String,
    checksum: String,
    bytes: u64,
    /// Features sent, and those the layer's definition query left out.
    features: u64,
    filtered: u64,
}

/// Posts manifest `body` to `url`: the server's answer.
fn apply(url: &str, body: &Value) -> Result<Value, String> {
    let posted = cache::post_named_blocking(url, cache::Body::Json(&body.to_string()), WAIT)?;
    serde_json::from_slice(&posted.bytes).map_err(|_| "the server's answer to the manifest isn't JSON".to_string())
}

/// The layers a map's dry run says the publish takes off the map, as warnings: GeoLens says each
/// as information (A059), with its name, and lists them in `removed_layers`.
fn removed_layers(dry_map: &Value) -> Vec<Message> {
    let removed: Vec<&str> =
        dry_map.get("removed_layers").and_then(Value::as_array).into_iter().flatten().filter_map(|r| r.get("key")?.as_str()).collect();
    if removed.is_empty() {
        return Vec::new();
    }
    let said: Vec<Message> = Message::all(dry_map).into_iter().filter(|m| m.code == LAYER_REMOVED).collect();
    if !said.is_empty() {
        return said.into_iter().map(|m| Message { severity: "warning".into(), ..m }).collect();
    }
    removed
        .into_iter()
        .map(|k| Message {
            code: LAYER_REMOVED.into(),
            severity: "warning".into(),
            text: format!("the map's layer {k} is no longer in the map; its dataset stays on the server"),
            layer: k.to_string(),
        })
        .collect()
}

/// A server message with the name of the layer it is about, if it is about one.
#[derive(Clone)]
struct Said {
    layer: Option<String>,
    message: Message,
}

/// `messages` with the layer each is about: the map layer its key names (`names` holds each
/// key's layer name), else the one its text begins with ("Layer 'X': …"), else `on`, the layer a
/// dataset's entry was sent from.
fn about(messages: Vec<Message>, names: &[(String, String)], on: Option<&str>) -> Vec<Said> {
    messages
        .into_iter()
        .map(|m| {
            let by_key = names.iter().find(|(k, _)| !m.layer.is_empty() && *k == m.layer).map(|(_, n)| n.clone());
            let by_text = || named_in(&m.text).map(str::to_string);
            let layer =
                by_key.or_else(by_text).or_else(|| on.map(str::to_string)).or_else(|| (!m.layer.is_empty()).then(|| m.layer.clone()));
            Said { layer, message: m }
        })
        .collect()
}

/// The layer a GeoLens message begins by naming, as Python quotes it: `Layer 'X'`, or
/// `Layer "X's"` when the name holds an apostrophe.
fn named_in(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("Layer ")?;
    let quote = rest.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    rest[1..].split_once(quote).map(|(name, _)| name)
}

/// The map's layers' names by key, from its manifest entry.
fn layer_names(entry: &Value) -> Vec<(String, String)> {
    entry["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| Some((l["key"].as_str()?.to_string(), l["display_name"].as_str()?.to_string())))
        .collect()
}

/// What the server said, as lines: the codes that take a layer off the map (A059) or share a
/// dataset more widely (A057) first, and a code said of several layers as one line naming them.
fn grouped(said: &[Said], server: &str) -> Vec<String> {
    const NAMED: usize = 5;
    let rank = |code: &str| match code {
        LAYER_REMOVED => 0,
        WIDER_SHARING => 1,
        _ => 2,
    };
    let mut order: Vec<&str> = Vec::new();
    for s in said {
        if !order.contains(&s.message.code.as_str()) {
            order.push(&s.message.code);
        }
    }
    order.sort_by_key(|c| rank(c));
    let mut lines = Vec::new();
    for code in order {
        let of: Vec<&Said> = said.iter().filter(|s| s.message.code == code).collect();
        let layers: Vec<&str> = of.iter().filter_map(|s| s.layer.as_deref()).collect();
        if code.is_empty() || layers.len() < 2 {
            lines.extend(of.iter().map(|s| one(s, server)));
            continue;
        }
        let mut names: Vec<String> = layers.iter().take(NAMED).map(|n| format!("'{n}'")).collect();
        let list = match layers.len().saturating_sub(NAMED) {
            0 => {
                let last = names.pop().unwrap_or_default();
                format!("{} and {last}", names.join(", "))
            }
            more => format!("{} and {more} more", names.join(", ")),
        };
        lines.push(match code {
            LAYER_REMOVED => format!("{server}: layers {list} are no longer in the map, so this publish takes them off it; their datasets stay on the server ({code})"),
            SHARED_NARROWER => format!(
                "{server}: the datasets of layers {list} aren't shared with everyone who can see the map, so those readers won't see these layers. Share the datasets in GeoLens, or lower the Sharing level ({code})"
            ),
            _ => {
                let first = of.iter().find(|s| s.layer.is_some()).map_or("", |s| s.message.text.as_str());
                format!("{server}: layers {list}, each as for the first: {first} ({code})")
            }
        });
        lines.extend(of.iter().filter(|s| s.layer.is_none()).map(|s| one(s, server)));
    }
    lines
}

/// One message as said, with the layer it is about when its text doesn't name it.
fn one(s: &Said, server: &str) -> String {
    match &s.layer {
        Some(l) if named_in(&s.message.text).is_none() => match s.message.code.as_str() {
            "" => format!("{server}: {l}: {}", s.message.text),
            code => format!("{server}: {l}: {} ({code})", s.message.text),
        },
        _ => s.message.said(server),
    }
}

/// The messages for the answer, each with its layer, so a pane can show them by layer.
fn messages_json(said: &[Said]) -> Vec<Value> {
    said.iter().map(|s| json!({"layer": s.layer, "code": s.message.code, "severity": s.message.severity, "text": s.message.text})).collect()
}

/// Whether an entry is refused: its action or a message says so.
fn refused(entry: &Value) -> bool {
    entry.get("action").and_then(Value::as_str) == Some("error") || Message::all(entry).iter().any(|m| m.severity == "error")
}

/// Why GeoLens refused the map, apart from datasets that are still being imported (A052). None when
/// it only waits for those.
fn other_refusal(map: &Value, server: &str) -> Option<String> {
    let errors: Vec<Message> = Message::all(map).into_iter().filter(|m| m.severity == "error").collect();
    if !errors.is_empty() && errors.iter().all(|m| m.code == NOT_READY) {
        return None;
    }
    let mut map = map.clone();
    if let Some(messages) = map.get_mut("messages").and_then(Value::as_array_mut) {
        messages.retain(|m| m["code"] != NOT_READY);
    }
    Some(refused_why(server, &map))
}

/// `notes` with how a map that wasn't written changed all the same: its sharing was lowered before
/// its datasets' (A077). Its other messages are about the map as it would be, so they aren't said.
fn with_changes(mut notes: Notes, first: &[Message], server: &str) -> Notes {
    for m in first.iter().filter(|m| m.code == LOWERED_FIRST) {
        notes.push(m.said(server));
    }
    notes
}

/// The server's `value`, with every text in it on one line and cut.
fn clean(value: &Value) -> Value {
    match value {
        Value::String(t) => json!(one_line(t, 200)),
        Value::Array(list) => list.iter().take(MAX_GROUPS).map(clean).collect(),
        Value::Object(o) => o.iter().take(20).map(|(k, v)| (one_line(k, 60), clean(v))).collect(),
        other => other.clone(),
    }
}

fn level(v: &str) -> Option<&'static str> {
    ["private", "internal", "public"].into_iter().find(|l| *l == v)
}

/// How a republish treats the map's styling: replaced unless it was edited in GeoLens since the
/// last publish (the default), or replaced whatever was edited there.
fn styling_of(p: &Value) -> Result<&'static str, String> {
    match p.get("styling") {
        None | Some(Value::Null) => Ok(KEEP_EDITED),
        Some(v) => ["replace_if_unedited", "replace"]
            .into_iter()
            .find(|s| v.as_str().is_some_and(|v| v.trim() == *s))
            .ok_or_else(|| "styling is \"replace_if_unedited\" (the default: styling edited in GeoLens is kept) or \"replace\"".into()),
    }
}

/// The text `description` gives the map on GeoLens; none given leaves the one it has there.
fn description_of(p: &Value) -> Result<Option<String>, String> {
    let Some(v) = p.get("description").filter(|v| !v.is_null()) else { return Ok(None) };
    let text = super::description(v.as_str().ok_or("description must be text")?, MAX_DESCRIPTION)?;
    Ok((!text.is_empty()).then_some(text))
}

/// The styling a publish sends by default.
const KEEP_EDITED: &str = "replace_if_unedited";

/// Who the map and the datasets the publish writes are shared with (ArcGIS Pro's Owner,
/// Organization and Everyone), when given. The server decides what a key may widen (A020, A056).
fn sharing_of(p: &Value) -> Result<Option<&'static str>, String> {
    match p.get("sharing") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_str()
            .and_then(|v| level(v.trim()))
            .map(Some)
            .ok_or_else(|| "sharing is \"private\" (the owner), \"internal\" (the organization) or \"public\" (everyone)".into()),
    }
}

/// The groups `shareWithGroups` names, by name or id: none given keeps the server's, an empty list
/// leaves the map shared with no group.
fn groups_of(p: &Value) -> Result<Option<Vec<String>>, String> {
    let Some(v) = p.get("shareWithGroups").filter(|v| !v.is_null()) else { return Ok(None) };
    let list = v.as_array().ok_or("shareWithGroups must be a list of GeoLens group names or ids")?;
    if list.len() > MAX_GROUPS {
        return Err(format!("shareWithGroups lists at most {MAX_GROUPS} groups"));
    }
    let names: Option<Vec<String>> = list.iter().map(|g| g.as_str().map(str::trim).filter(|g| !g.is_empty()).map(str::to_string)).collect();
    names.map(Some).ok_or_else(|| "shareWithGroups must be a list of GeoLens group names or ids".into())
}

/// `asked` as the server's groups, `(id, name)`, among those the login may share with.
fn known_groups(asked: &[String], known: &[(String, String)]) -> Result<Vec<(String, String)>, String> {
    let mut out: Vec<(String, String)> = Vec::new();
    for g in asked {
        let by_id = known.iter().find(|(id, _)| id.eq_ignore_ascii_case(g));
        let mut by_name = known.iter().filter(|(_, name)| name == g);
        let found = match (by_id, by_name.next(), by_name.next()) {
            (Some(k), ..) | (None, Some(k), None) => k,
            (None, Some(_), Some(_)) => return Err(format!("the server has more than one group named '{g}': give the group's id")),
            (None, None, _) => {
                let names = at_most(known.iter().map(|(_, n)| n.clone()).collect(), 20, "group(s)");
                let can =
                    if names.is_empty() { "it can share with no group".into() } else { format!("it can share with {}", names.join(", ")) };
                return Err(format!("the connection's login has no group '{g}' to share with: {can}"));
            }
        };
        if !out.contains(found) {
            out.push(found.clone());
        }
    }
    Ok(out)
}

/// Who a map and its datasets are shared with, when the publish says.
struct Audience {
    level: Option<&'static str>,
    groups: Option<Vec<(String, String)>>,
}

impl Audience {
    /// Adds the level and the groups the publish names to `entry`. An entry without them keeps
    /// what the item has on the server, and makes a new one private.
    fn set(&self, entry: &mut Value) {
        if let Some(level) = self.level {
            entry["visibility"] = json!(level);
        }
        if let Some(groups) = &self.groups {
            entry["groups"] = groups.iter().map(|(id, _)| json!(id)).collect();
        }
    }

    /// Who reads a new item shared so, besides its owner; none for a private one.
    fn readers(&self) -> Option<String> {
        match self.level {
            Some("public") => Some("everyone".into()),
            Some("internal") => Some("everyone in the organization".into()),
            _ => {
                let groups = self.groups.as_ref().filter(|g| !g.is_empty())?;
                Some(format!("the groups {}", groups.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>().join(", ")))
            }
        }
    }

    /// The warnings for what a publish makes that others will read: GeoLens gives its own
    /// (A057) only for an item it already has.
    fn wider(&self, new: Vec<Option<String>>) -> Vec<Said> {
        let Some(readers) = self.readers() else { return Vec::new() };
        new.into_iter()
            .map(|layer| {
                let what = if layer.is_some() { "its new dataset" } else { "the new map" };
                let message = Message {
                    code: WIDER_SHARING.into(),
                    severity: "warning".into(),
                    text: format!("{what} will be visible to {readers}"),
                    layer: String::new(),
                };
                Said { layer, message }
            })
            .collect()
    }
}

/// The results of a manifest answer: one for each of dataset `keys`, in their order, and the
/// map's when `map` was sent. An answer that leaves one out, doubles one, answers a dry run for an
/// apply (or the other way round), or did something other than asked is refused.
fn checked(answer: &Value, dry_run: bool, keys: &[&str], map: Option<&str>) -> Result<(Vec<Value>, Value), String> {
    let listed = |list: &str| answer.get(list).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let one = |list: &str, name: &str, key: &str, actions: &[&str]| -> Result<Value, String> {
        let entry = listed(list)
            .iter()
            .find(|e| e.get(name).and_then(Value::as_str) == Some(key))
            .ok_or("GeoLens did not return exactly one result for each entry")?;
        entry
            .get("action")
            .and_then(Value::as_str)
            .filter(|a| actions.contains(a))
            .map(|_| entry.clone())
            .ok_or_else(|| "the server's answer to the manifest has no recognized action for an entry".into())
    };
    if listed("results").len() != keys.len() || listed("maps").len() != usize::from(map.is_some()) {
        return Err("GeoLens did not return exactly one result for each entry".into());
    }
    let datasets = keys
        .iter()
        .map(|k| one("results", "dataset_key", k, &["error", "create", "update", "skip", "blocked"]))
        .collect::<Result<Vec<_>, _>>()?;
    let map = map.map_or(Ok(Value::Null), |k| one("maps", "map_key", k, &["error", "create", "update", "skip"]))?;
    let took = datasets.iter().chain([&map]).any(|e| e.get("action").is_some_and(|a| a != "error"));
    // A refusal isn't accepted, but it still says which request it answers.
    let answers = answer.get("dry_run").and_then(Value::as_bool) == Some(dry_run);
    let accepted = answer.get("accepted").and_then(Value::as_bool) == Some(true);
    if !answers || (took && !accepted) {
        return Err("GeoLens did not confirm the requested manifest operation.".into());
    }
    Ok((datasets, map))
}

/// A dataset GeoLens took, or may have taken.
struct Taken {
    key: String,
    /// The layer's name.
    layer: String,
    /// Its id and page, once known.
    dataset: Option<String>,
    link: Option<String>,
    /// Whether GeoLens made it: one the key had before is gone, and its id and page go with it.
    created: bool,
}

/// What a publish leaves on the map's item, and on the items of its layers whose datasets it
/// sends, once the server may have taken it.
struct Record {
    id: u32,
    key: String,
    project: String,
    server: String,
    connection: String,
    map: String,
    /// The session's project when the publish began.
    opened: u64,
    /// Its place among the publishes begun ([`next_publish`]).
    seq: u64,
    /// The map's dataset records when this publish began.
    listed: Vec<MapDataset>,
    datasets: Vec<Taken>,
    /// The layers read from the server that the map shows, once the map is sent.
    refs: Vec<MapDataset>,
    /// What the exports have to say to the session.
    exported: Vec<Then>,
}

impl Taken {
    /// The id to keep for the dataset, which was `before`.
    fn id_after(&self, before: Option<String>) -> Option<String> {
        self.dataset.clone().or(before.filter(|_| !self.created))
    }

    fn mark_layer(&self, item: &mut SharedItem) {
        if self.created {
            item.path.clear();
        }
        if let Some(link) = &self.link {
            item.path.clone_from(link);
        }
        if let Some(r) = item.remote.as_mut() {
            r.dataset_id = self.id_after(r.dataset_id.take());
        }
    }
}

impl Record {
    /// Marks the items as sent, whichever project they are in: their keys say they are the ones.
    /// None when the map's item is gone. When a newer map publish has already landed (`stale`),
    /// sent dataset keys are still preserved without overwriting newer map metadata or `shown`.
    /// What a newer publish sent, of a map or of the layer alone, keeps its record too, whether or
    /// not that one wrote the map. Its publisher stays as well, unless this one `wrote` the map from
    /// another project: the map's publisher is who an update is confirmed against.
    fn mark<'a>(&self, s: &'a mut Session, stale: bool, wrote: bool) -> Option<&'a mut SharedItem> {
        // The map's own record, kept apart from its datasets, since a publish may send none at all.
        let newest = s.geolens_map_sent.entry(self.key.clone()).or_insert(self.seq);
        let publisher_stale = stale || *newest > self.seq;
        *newest = self.seq.max(*newest);
        let mut newer = Vec::new();
        for d in &self.datasets {
            if let Some(landed) = dataset_landed(s, &self.server, &d.key, self.seq, (&self.project, &self.connection)) {
                reconcile_newer_dataset(s, &self.server, &d.key, &landed, d.dataset.as_deref(), d.link.as_deref());
                newer.push((d.key.as_str(), landed.project));
                continue;
            }
            mark_dataset_sent(s, &self.server, &d.key, &self.project, &self.connection, |i| d.mark_layer(i));
        }
        let item = sent_item(s, self.id, MAP_KIND, &self.server, &self.key)?;
        let r = item.remote.as_mut()?;
        if !publisher_stale || (wrote && !stale && r.project != self.project) {
            // A partial publish from a copy can leave some datasets with their previous publisher.
            if r.project != self.project {
                for d in r.datasets.iter_mut().filter(|d| d.sent && !d.key.is_empty() && d.project.is_empty()) {
                    d.project.clone_from(&r.project);
                }
            }
            r.project.clone_from(&self.project);
            r.connection.clone_from(&self.connection);
        }
        for taken in &self.datasets {
            // A script can analyze the map again and drop a key before its first upload lands.
            let at = r.datasets.iter().position(|d| d.key == taken.key).unwrap_or(r.datasets.len());
            if at == r.datasets.len()
                && let Some(original) = self.listed.iter().find(|d| d.key == taken.key)
            {
                r.datasets.push(MapDataset { shown: false, ..original.clone() });
            }
            if let Some(d) = r.datasets.get_mut(at) {
                d.sent = true;
                let newer_project = newer.iter().find(|(key, _)| *key == taken.key).map(|(_, project)| project);
                if stale || newer_project.is_some() {
                    // The newer one may have landed before the map listed the dataset as sent.
                    if let Some(project) = newer_project {
                        d.project = if r.project == *project { String::new() } else { project.clone() };
                    }
                    if d.id.is_none() {
                        d.id.clone_from(&taken.dataset);
                    }
                } else {
                    d.project = if r.project == self.project { String::new() } else { self.project.clone() };
                    d.id = taken.id_after(d.id.take());
                    d.layer.clone_from(&taken.layer);
                }
            }
        }
        for original in &self.refs {
            if let Some(d) = r.datasets.iter_mut().find(|d| same_dataset(d, original)) {
                d.sent = true;
            } else if !stale {
                r.datasets.push(MapDataset { sent: true, shown: false, ..original.clone() });
            }
        }
        Some(item)
    }

    fn say_missing(&self, s: &mut Session) {
        let map = &self.map;
        if s.opened != self.opened {
            s.warn(format!("{map} was sent, but {} was closed meanwhile, so its shared item doesn't say so. Publish it from there again to update the same map", self.project));
        } else {
            s.warn(format!("{map} was sent, but its shared item was removed meanwhile; its keys are gone with it"));
        }
    }

    /// Only accepted uploads contribute field cuts. The other losses belong to the map itself.
    fn report_losses(&self, notes: &mut Notes, losses: &mut Vec<Loss>, map_written: bool) {
        losses.retain(|l| match &l.dataset_key {
            Some(key) => self.datasets.iter().any(|d| d.key == *key),
            None => map_written,
        });
        notes.extend(loss_notes(&self.map, losses));
    }

    /// A publish that stopped after the server may have taken a part of it: `why`, said once its
    /// items are marked. Given as the run's end, so that a late Cancel can't hide it.
    fn stopped(mut self, mut notes: Notes, mut losses: Vec<Loss>, why: String) -> Wrote {
        self.report_losses(&mut notes, &mut losses, false);
        let then: Then = Box::new(move |s: &mut Session, _: &mut Value| {
            for said in std::mem::take(&mut self.exported) {
                said(s, &mut Value::Null)?;
            }
            let stale = s.geolens_map_published.get(&self.key).is_some_and(|&n| n > self.seq);
            if self.mark(s, stale, false).is_none() {
                self.say_missing(s);
            }
            Err(why)
        });
        wrote(Value::Null, notes, Some(then))
    }
}

/// The datasets of `rows` GeoLens took and how each one's import ended, as a sentence of the error
/// of a publish that stopped part way; empty when it took none.
fn what_went(rows: &[Value]) -> String {
    let ended = |r: &Value| match r["status"].as_str() {
        Some("pending") => "still importing",
        Some("held") => "held for review",
        Some("failed") => "import failed",
        Some("unread") => "import not known",
        Some("unconfirmed") => "import not confirmed",
        Some("created") => "created",
        Some("unchanged") => "unchanged",
        _ => "updated",
    };
    if rows.is_empty() {
        return String::new();
    }
    let datasets: Vec<String> = rows.iter().map(|r| format!("{} ({})", r["layer"].as_str().unwrap_or(""), ended(r))).collect();
    format!("Sent: {}. ", datasets.join(", "))
}

/// Longest thumbnail the server takes, as a data URI.
const MAX_THUMBNAIL: usize = 100_000;

/// The map's thumbnail as a data URI: its own (Map Thumbnail), else one drawn of the map's view at
/// 240 × 160 points, as Create Thumbnail draws it, of the `published` layers alone: without its
/// web tile layers, so publishing fetches no tiles, and without what the map leaves out.
pub(super) fn thumbnail(m: &rustgis_map::Map, published: &[u32], view_size: (f64, f64)) -> Result<String, String> {
    use base64::Engine;
    let b64 = match m.thumbnail.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(own) => own.to_string(),
        None => {
            let mut drawn = m.clone();
            drawn.tiles.clear();
            drawn.layers.retain(|l| published.contains(&l.id));
            let png = crate::cmd::share::png_of(
                &mut drawn,
                view_size,
                Some(240.0),
                Some(160.0),
                Some(96.0),
                &rustgis_data::capped::Limit::none(),
            )?;
            base64::engine::general_purpose::STANDARD.encode(png)
        }
    };
    let kind = if b64.starts_with("iVBOR") {
        "png"
    } else if b64.starts_with("/9j/") {
        "jpeg"
    } else {
        return Err("its thumbnail is neither a PNG nor a JPEG".into());
    };
    let uri = format!("data:image/{kind};base64,{b64}");
    if uri.len() > MAX_THUMBNAIL {
        return Err(format!("its thumbnail is {} characters, more than the {MAX_THUMBNAIL} the server takes", uri.len()));
    }
    Ok(uri)
}

/// A raster layer's data as a cloud-optimised GeoTIFF in `dir`: the raster as RustGIS holds it
/// (an overview of a large file, and edits made here, are what is sent, and said).
pub(super) fn export_raster(
    l: &rustgis_map::Layer,
    r: &rustgis_data::raster::Raster,
    dir: &Scratch,
) -> Result<super::desktop::Exported, String> {
    let name = format!("{}.tif", crate::cmd::sharing::safe(&l.name));
    let path = dir.0.join(&name);
    let full = path.display().to_string();
    let wrote = match super::style::rgb_bands(l, r) {
        // An RGB renderer's own bands, in its order, as a colour raster of their own.
        Some(bands) => crate::cmd::raster::write_rgb_geotiff(r, &bands, &full, "the bands the layer draws are published")?,
        None => crate::cmd::raster::write_geotiff_with_guidance(
            r,
            super::style::drawn_band(l, r),
            true,
            &full,
            "the band the layer draws is published",
        )?,
    };
    let exported = format!("Exported {full}");
    let notes = wrote.notes.into_iter().filter(|n| n.text != exported).map(|n| n.map_text(|t| t.replace(&full, &name))).collect();
    Ok(super::desktop::Exported {
        bytes: std::fs::metadata(&path).map_err(|e| format!("{name}: {e}"))?.len(),
        features: 1,
        filtered: 0,
        crs: String::new(),
        path,
        name,
        notes,
        then: None,
    })
}

pub(super) fn publish_work(s: &Session, p: &Value) -> Result<Work, String> {
    let accept = accepted(p)?;
    let update = flag(p, "update")?;
    let sharing = sharing_of(p)?;
    let groups = groups_of(p)?;
    let styling = styling_of(p)?;
    let description = description_of(p)?;
    let t = target(s, p, false)?;
    let name = t.m.name.clone();
    let project = s.path.as_ref().map(|p| p.display().to_string()).ok_or(UNSAVED)?;
    let item = t.item.clone().ok_or_else(|| {
        format!("run share.analyzeGeoLens for {name} with \"target\": \"webMap\" first: it lists what a publish sends and records the keys every publish of the map sends")
    })?;
    let remote = item.remote.ok_or("the shared item wasn't published to GeoLens")?;
    if remote.map != name {
        return Err(format!(
            "shared item {} was recorded for a map since deleted. To publish {name} to its GeoLens map, run share.analyzeGeoLens with \"item\": {} first",
            item.id, item.id
        ));
    }
    let elsewhere = |r: &RemoteItem| !r.project.is_empty() && r.project != project;
    if elsewhere(&remote) && !update {
        return Err(format!(
            "(publish.update) {name} was last published to this GeoLens map from {}, and this project is {project}: publish with \"update\": true to update that map from here, or {AS_NEW}",
            remote.project
        ));
    }
    let mut shows = shows_of(s, &t, &remote.dataset_key, &remote.datasets, false);
    // Analyze recorded the hidden layers to send with the others.
    leave_out_hidden(&t.m, &mut shows, |id, s| recorded_as(&remote.datasets, id, s).is_some());
    let shows = shows;
    let held = |key: &str| remote.datasets.iter().find(|d| d.key == key);
    let keyed = shows.iter().all(|(id, s)| match s {
        Shows::Upload(k) => held(k).is_some() || !t.m.layer(*id).is_some_and(uploads),
        _ => true,
    });
    if !keyed || remote.analyzed != digest(&listing(&t.m, &shows)) {
        return Err(format!(
            "(publish.changed) {name}'s layers, their fields or their definition queries aren't those share.analyzeGeoLens last listed: run it again to see what a publish sends, save the project, then publish"
        ));
    }
    if let Some(why) = too_many(&t.m, &shows) {
        return Err(format!("{why} (A013)"));
    }
    let confirm_dataset = |layer: &str, previous: &str| {
        format!(
            "(publish.update) {layer} was last published to its dataset from {previous}, and this project is {project}: publish with \"update\": true to update that dataset from here, or {AS_NEW}"
        )
    };
    // The items of layers published on their own: the map's publish updates their datasets.
    let mut own_sent: Vec<String> = Vec::new();
    for i in s.project.shared.iter().filter(|i| i.kind == super::desktop::KIND) {
        let Some(r) = i.remote.as_ref().filter(|r| same_server(&r.server, &t.api)) else { continue };
        if !shows.iter().any(|(_, s)| matches!(s, Shows::Upload(k) if *k == r.dataset_key)) {
            continue;
        }
        if elsewhere(r) && !update {
            return Err(confirm_dataset(&i.source, &r.project));
        }
        if !r.project.is_empty() {
            own_sent.push(r.dataset_key.clone());
        }
    }
    // A layer published on its own has a newer record than the map's.
    if !update
        && let Some(d) = remote.datasets.iter().find(|d| {
            d.sent
                && !d.project.is_empty()
                && d.project != project
                && !own_sent.contains(&d.key)
                && shows.iter().any(|(_, s)| matches!(s, Shows::Upload(k) if *k == d.key))
        })
    {
        return Err(confirm_dataset(&d.layer, &d.project));
    }
    let project_crs = s.project.coordinate_system;
    let view_size = s.view_size;
    let (tables, tables_note) = tables_left(&s.project, &name);
    let (catalog, catalog_cut) = catalog_title(&s.title());
    let opened = s.opened;
    let file_name = Path::new(&project).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let seq = next_publish();
    Ok(Box::new(move || {
        let Target { m, api: server, bound, connection, .. } = t;
        let key = remote.dataset_key.clone();
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        if !saved_with(Path::new(&project), item.id, &key, &remote.analyzed)? {
            return Err(UNSAVED.into());
        }
        let caps = capabilities(&bound)?;
        publishes_maps(&caps)?;
        let audience = Audience { level: sharing, groups: groups.map(|g| known_groups(&g, &caps.groups)).transpose()? };
        if !caps.tif
            && let Some(l) = m.layers.iter().find(|l| {
                l.raster.as_ref().is_some_and(|r| r.data.is_some())
                    && shows.iter().any(|(id, s)| *id == l.id && matches!(s, Shows::Upload(_)))
            })
        {
            return Err(format!("{}: the server takes no GeoTIFF uploads, which a raster is sent as (A011)", l.name));
        }
        if sends_features(&m, &shows) {
            caps.vector_ext()?;
        }
        let mut record = Record {
            id: item.id,
            key: key.clone(),
            project,
            server: server.clone(),
            connection,
            map: m.name.clone(),
            opened,
            seq,
            listed: remote.datasets,
            datasets: Vec::new(),
            refs: Vec::new(),
            exported: Vec::new(),
        };
        let dir = Scratch::new()?;
        let mut sent: Vec<Sent> = Vec::new();
        let mut notes = Notes::new();
        notes.extend(catalog_cut);
        // Each upload, cancelled when nothing will use it; best effort, as the server drops an
        // unclaimed upload itself in time.
        let cancel = |job: &str| {
            let url = logins::inherit(&bound, &format!("{server}/jobs/{job}/cancel"));
            let _ = cache::post_named_blocking(&url, cache::Body::Json("{}"), WAIT);
        };
        let cancel_all = |sent: &[Sent]| sent.iter().for_each(|u| cancel(&u.job));
        let mut empty: Vec<u32> = Vec::new();
        for (id, shows) in &shows {
            let (Shows::Upload(dataset_key), Some(l)) = (shows, m.layer(*id).filter(|l| uploads(l))) else { continue };
            let upload = || -> Result<Option<(Exported, String, String)>, String> {
                rustgis_data::progress::check().map_err(|e| e.to_string())?;
                let exported = match l.raster.as_ref().and_then(|r| r.preview_ok("sending the raster as held, which the export says")) {
                    Some(r) => export_raster(l, r, &dir)?,
                    None => export(l, project_crs, caps.vector_ext()?, &dir)?,
                };
                if exported.features == 0 {
                    return Ok(None);
                }
                if let Some(max) = caps.max_bytes.filter(|max| exported.bytes > *max) {
                    return Err(format!(
                        "{}: {} bytes, more than the {max} the server takes (publish.size)",
                        exported.name, exported.bytes
                    ));
                }
                let posted = cache::post_named_blocking(
                    &logins::inherit(&bound, &format!("{server}/ingest/upload")),
                    cache::Body::File { field: "file", name: &exported.name, path: &exported.path },
                    UPLOAD_WAIT,
                )
                .map_err(refused_request)?;
                let _ = std::fs::remove_file(&exported.path);
                let job = serde_json::from_slice::<Value>(&posted.bytes)
                    .ok()
                    .and_then(|v| v.get("job_id").and_then(Value::as_str).map(str::to_string))
                    .filter(|j| is_uuid(j))
                    .ok_or("the server's answer to the upload has no job id")?;
                let digest = posted.sha256.ok_or("the upload's digest is missing")?;
                let checksum = format!("sha256:{}", digest.iter().map(|b| format!("{b:02x}")).collect::<String>());
                Ok(Some((exported, job, checksum)))
            };
            match upload() {
                Ok(Some((exported, job, checksum))) => {
                    notes.extend(exported.notes);
                    record.exported.extend(exported.then);
                    sent.push(Sent {
                        layer: l.name.clone(),
                        key: dataset_key.clone(),
                        job,
                        checksum,
                        bytes: exported.bytes,
                        features: exported.features,
                        filtered: exported.filtered,
                    });
                }
                Ok(None) => empty.push(*id),
                Err(e) => {
                    cancel_all(&sent);
                    return Err(e);
                }
            }
        }
        drop(dir);
        let by_id = |l: &rustgis_map::Layer| {
            if empty.contains(&l.id) {
                return Shows::Empty;
            }
            shows.iter().find(|(id, _)| *id == l.id).map_or(Shows::Unknown, |(_, s)| s.clone())
        };
        if caps.ext == Some("fgb") {
            notes.extend(map_dates(&m, &by_id));
        }
        let mut plan = map::plan(&m, &key, &by_id, &caps.basemaps).inspect_err(|_| cancel_all(&sent))?;
        plan.entry["styling"] = json!(styling);
        if let Some(text) = &description {
            plan.entry["description"] = json!(text);
        }
        audience.set(&mut plan.entry);
        // A republish keeps the map's thumbnail, as an overwrite in ArcGIS Pro does, unless the
        // map has its own, or its layers changed: GeoLens shows a thumbnail only while the map
        // draws the datasets it was drawn of. A publish key can't replace one.
        let own_thumbnail = m.thumbnail.as_deref().is_some_and(|t| !t.trim().is_empty());
        let before = record.listed.iter().filter(|d| d.shown).count();
        let same_layers = before == plan.shown.len() && taken_off(&m, &shows, &record.listed).is_empty();
        if remote.dataset_id.is_some() && !same_layers && caps.publish_only {
            notes.push(Note::plain(format!(
                "{}: its layers changed, so GeoLens may show no thumbnail until someone who can edit the map opens it there; a publish key can't replace one",
                m.name
            )));
        }
        if remote.dataset_id.is_none() || ((own_thumbnail || !same_layers) && !caps.publish_only) {
            match thumbnail(&m, &plan.shown, view_size) {
                Ok(t) => plan.entry["thumbnail"] = json!(t),
                Err(e) => notes.push(Note::plain(format!("{}: no thumbnail is sent, so the server keeps its own: {e}", m.name))),
            }
        }
        let shown = plan.shown.len();
        if shown == 0 || shown > map::MAX_MAP_LAYERS {
            cancel_all(&sent);
            return Err(if shown == 0 {
                format!("{} has no layer GeoLens can show (A036)", m.name)
            } else {
                format!("{} has {shown} layers to show, more than the {} a GeoLens map takes (A013)", m.name, map::MAX_MAP_LAYERS)
            });
        }
        let datasets: Vec<Value> = plan
            .uploads
            .iter()
            .filter_map(|u| {
                let s = sent.iter().find(|s| s.key == u.key)?;
                let mut d = json!({
                    "key": u.key,
                    "title": u.title,
                    "sources": [{"type": if u.raster { "raster_cog" } else { "vector" }, "uri": format!("upload:{}", s.job), "checksum": s.checksum}],
                    "publication": {"intent": caps.intent},
                });
                audience.set(&mut d);
                if !u.attributes.is_empty() {
                    d["attributes"] = json!(u.attributes);
                }
                Some(d)
            })
            .collect();
        let manifest = |dry_run: bool, with_datasets: bool| {
            let mut body = json!({
                "manifest_version": "2",
                "catalog": {"title": catalog},
                "client": {"id": "rustgis", "version": env!("CARGO_PKG_VERSION"), "app": concat!("RustGIS ", env!("CARGO_PKG_VERSION")), "project": file_name},
                "dry_run": dry_run,
                "maps": [plan.entry],
            });
            if with_datasets && !datasets.is_empty() {
                body["datasets"] = json!(datasets);
            }
            body
        };
        let apply_url = logins::inherit(&bound, &format!("{server}/ingest/manifest/apply"));
        let keys: Vec<&str> = sent.iter().map(|u| u.key.as_str()).collect();
        // One dry run answers for the datasets and the map together. Nothing is published until
        // it is clean or its warnings are accepted, so every way out here cancels the uploads.
        let warned = apply(&apply_url, &manifest(true, true)).map_err(refused_request).and_then(|a| checked(&a, true, &keys, Some(&key))).and_then(
            |(entries, dry_map)| {
                if let Some((e, u)) = entries.iter().zip(&sent).find(|(e, _)| refused(e)) {
                    return Err(format!("{}: {}", u.layer, refusal(&server, e)));
                }
                if refused(&dry_map) {
                    return Err(refusal(&server, &dry_map));
                }
                let makes = |e: &Value| e["action"] == "create";
                let unknown = |key: &str| !own_sent.iter().any(|k| k == key) && !record.listed.iter().any(|d| d.key == key && d.sent);
                let mut there: Vec<&str> =
                    entries.iter().zip(&sent).filter(|(e, u)| !makes(e) && unknown(&u.key)).map(|(_, u)| u.layer.as_str()).collect();
                if remote.project.is_empty() && !makes(&dry_map) {
                    there.push("the map itself");
                }
                if !there.is_empty() && !update {
                    return Err(format!(
                        "(publish.update) Nothing was published: GeoLens already has {}, sent with this project's keys by a copy of it, or by this project before it was closed without saving: publish with \"update\": true to update what is there, or {AS_NEW}",
                        at_most(there.into_iter().map(str::to_string).collect(), 10, "layer(s)").join(", ")
                    ));
                }
                let names = layer_names(&plan.entry);
                let unaccepted = |m: &Message| m.severity == "warning";
                let mut warned: Vec<Said> = Vec::new();
                for (e, u) in entries.iter().zip(&sent) {
                    warned.extend(about(Message::all(e).into_iter().filter(unaccepted).collect(), &names, Some(&u.layer)));
                }
                warned.extend(about(Message::all(&dry_map).into_iter().filter(unaccepted).collect(), &names, None));
                warned.extend(about(removed_layers(&dry_map), &names, None));
                let new = entries.iter().zip(&sent).filter(|(e, _)| makes(e)).map(|(_, u)| Some(u.layer.clone()));
                warned.extend(audience.wider(new.chain(makes(&dry_map).then_some(None)).collect()));
                warned.retain(|s| !accept.contains(&s.message.code));
                Ok(warned)
            },
        );
        let warned = match warned {
            Ok(w) => w,
            Err(e) => {
                cancel_all(&sent);
                return Err(e);
            }
        };
        if !warned.is_empty() {
            cancel_all(&sent);
            let said = at_most(grouped(&warned, &server), 20, "warning(s)");
            let then = to_go_ahead(&accept, warned.iter().map(|s| &s.message.code));
            return Err(format!("{}{}. {then}, or {AS_NEW}", super::STOPPED_AT_WARNINGS, said.join("; ")));
        }
        if let Err(e) = rustgis_data::progress::check() {
            cancel_all(&sent);
            return Err(e.to_string());
        }
        // The map goes with its datasets, so that GeoLens can lower the sharing of both: it doesn't
        // lower a dataset's while a shared map shows it. A map on a dataset still to be imported is
        // refused (A052), and is sent again below. From here on the server may hold a part of the
        // publish, so every way out records that.
        const NO_MAP: &str = "The datasets were sent and the map wasn't. Publish again to finish: it updates the same datasets";
        let mut rows: Vec<Value> = Vec::new();
        let mut told: Vec<Said> = Vec::new();
        // The map's result once it is written, and what its first answer said when it wasn't.
        let mut written: Option<Value> = None;
        let mut first: Vec<Message> = Vec::new();
        // Why the run ends with an error though the map was written.
        let mut stop: Option<String> = None;
        let refs = || {
            shows
                .iter()
                .filter(|(_, s)| matches!(s, Shows::Dataset(_)))
                .filter_map(|(id, s)| recorded_as(&record.listed, *id, s).cloned())
                .collect()
        };
        if !datasets.is_empty() {
            let maybe = |u: &Sent| Taken { key: u.key.clone(), layer: u.layer.clone(), dataset: None, link: None, created: false };
            let (applied, first_map) = match apply(&apply_url, &manifest(false, true)) {
                Err(e) if refused_status(&e) => {
                    cancel_all(&sent);
                    return Err(refused_request(e));
                }
                answer => match answer.and_then(|a| checked(&a, false, &keys, Some(&key))) {
                    Ok(results) => results,
                    // The server may have taken it, so its uploads are left to it.
                    Err(e) => {
                        (record.datasets, record.refs) = (sent.iter().map(maybe).collect(), refs());
                        return Ok(record.stopped(notes, Vec::new(), super::unconfirmed(e)));
                    }
                },
            };
            let waits = refused(&first_map);
            let mut map_refused = None;
            if waits {
                map_refused = other_refusal(&first_map, &server);
                first = Message::all(&first_map);
            }
            let mut stops: Vec<String> = Vec::new();
            for (entry, u) in applied.iter().zip(&sent).filter(|(e, _)| refused(e)) {
                cancel(&u.job);
                stops.push(format!("{}: {}", u.layer, refused_why(&server, entry)));
            }
            let none_taken = stops.len() == sent.len();
            // First, as it can be why the datasets were refused.
            if let Some(why) = map_refused {
                stops.insert(0, format!("the map {}: {why}", m.name));
            }
            if waits && none_taken {
                let why = format!("Nothing was published. {}", at_most(stops, 20, "refusal(s)").join("; "));
                let then: Then = Box::new(move |_: &mut Session, _: &mut Value| Err(why));
                return Ok(wrote(Value::Null, with_changes(notes, &first, &server), Some(then)));
            }
            for (entry, u) in applied.iter().zip(&sent).filter(|(e, _)| !refused(e)) {
                told.extend(about(Message::all(entry), &[], Some(&u.layer)));
                let action = entry["action"].as_str().unwrap_or("").to_string();
                let their_job = entry.get("job_id").and_then(Value::as_str);
                let followed = their_job.or((action != "skip").then_some(u.job.as_str())).map(str::to_string);
                if followed.as_deref() != Some(u.job.as_str()) {
                    cancel(&u.job);
                }
                let mut dataset = entry.get("dataset_id").and_then(Value::as_str).filter(|id| dataset_id(id)).map(str::to_string);
                let pending = action == "skip" && entry.get("job_pending").and_then(Value::as_bool) == Some(true);
                let mut status = match action.as_str() {
                    "skip" if pending => "pending",
                    "skip" => "unchanged",
                    "blocked" => "held",
                    "create" => "created",
                    _ => "updated",
                };
                if matches!(action.as_str(), "create" | "update") || pending {
                    match followed.map_or(Ok(Ended::Running), |f| follow(&bound, &server, &f, dataset.as_deref())) {
                        Ok(Ended::Complete { dataset: d, warnings }) => {
                            dataset = d.or(dataset);
                            notes.extend(warnings.into_iter().map(|w| Note::plain(format!("{server}: {}: {w}", u.layer))));
                            if status == "pending" {
                                status = "updated";
                            }
                        }
                        Ok(Ended::Failed(why)) => {
                            status = "failed";
                            stops.push(format!("{}'s import job ended {why}", u.layer));
                        }
                        Ok(Ended::Unconfirmed(why)) => {
                            (status, dataset) = ("unconfirmed", None);
                            stops.push(format!("{}: {}", u.layer, why.trim_end_matches('.')));
                        }
                        Ok(Ended::Held { dataset: d }) => {
                            dataset = d.or(dataset);
                            status = "held";
                        }
                        Ok(Ended::Running) => status = "pending",
                        Err(e) => {
                            status = "unread";
                            stops.push(format!("how {}'s import is going couldn't be read ({e})", u.layer));
                        }
                    }
                }
                match status {
                    "held" => stops.push(format!(
                        "{}'s replacement changes its dataset's columns, so it is held for review: accept it on the dataset's page",
                        u.layer
                    )),
                    "pending" => stops.push(format!("{} is still importing", u.layer)),
                    _ => {}
                }
                if action == "create"
                    && let Some(before) = record.listed.iter().find(|d| d.key == u.key).and_then(|d| d.id.as_ref())
                {
                    notes.push(format!(
                        "{server}: the dataset {} was published to before ({before}) is gone, so GeoLens made a new one, private unless this publish shares it",
                        u.layer
                    ));
                }
                let link = dataset.as_deref().and_then(|d| page(&server, d, entry.pointer("/links/page").and_then(Value::as_str)));
                record.datasets.push(Taken {
                    key: u.key.clone(),
                    layer: u.layer.clone(),
                    dataset: dataset.clone(),
                    link: link.clone(),
                    created: action == "create",
                });
                rows.push(
                    json!({"layer": u.layer, "datasetKey": u.key, "status": status, "datasetId": dataset, "link": link, "bytes": u.bytes, "features": u.features, "filtered": u.filtered}),
                );
            }
            // Both ways to stop below start with it when how an import ended isn't known.
            let unconfirmed = if rows.iter().any(|r| matches!(r["status"].as_str(), Some("unconfirmed" | "unread"))) {
                format!("{} Check GeoLens before trying again. ", super::UNCONFIRMED)
            } else {
                String::new()
            };
            if waits && rustgis_data::progress::check().is_err() {
                let why = format!("{unconfirmed}{} was cancelled after its datasets were sent. {}{NO_MAP}", m.name, what_went(&rows));
                return Ok(record.stopped(with_changes(notes, &first, &server), plan.loss, why));
            }
            if !stops.is_empty() {
                let end =
                    if waits { NO_MAP } else { "The map was published. Publish again to finish: it updates the same map and datasets" };
                let why = format!("{unconfirmed}{server}: {}. {}{end}", at_most(stops, 20, "problem(s)").join("; "), what_went(&rows));
                if waits {
                    return Ok(record.stopped(with_changes(notes, &first, &server), plan.loss, why));
                }
                stop = Some(why);
            }
            if !waits {
                written = Some(first_map);
            }
        }
        let result = match written {
            Some(result) => result,
            None => {
                let answer = match apply(&apply_url, &manifest(false, false)) {
                    Err(e) if refused_status(&e) => {
                        let e = refused_request(e);
                        return if record.datasets.is_empty() {
                            Err(e)
                        } else {
                            Ok(record.stopped(
                                with_changes(notes, &first, &server),
                                plan.loss,
                                format!("{}. {}{NO_MAP}", e.trim_end_matches('.'), what_went(&rows)),
                            ))
                        };
                    }
                    answer => answer.and_then(|a| checked(&a, false, &[], Some(&key))),
                };
                let result = match answer {
                    Ok((_, r)) => r,
                    Err(e) => {
                        record.refs = refs();
                        let e = if rows.is_empty() { e } else { format!("{e}. {}", what_went(&rows).trim_end()) };
                        return Ok(record.stopped(with_changes(notes, &first, &server), plan.loss, super::unconfirmed(e)));
                    }
                };
                if refused(&result) {
                    return if record.datasets.is_empty() {
                        Err(refusal(&server, &result))
                    } else {
                        let why = format!("{}. {}{NO_MAP}", refused_why(&server, &result), what_went(&rows));
                        Ok(record.stopped(with_changes(notes, &first, &server), plan.loss, why))
                    };
                }
                result
            }
        };
        // A first answer that refused the map no longer holds: this one is about the map as written.
        told.extend(about(Message::all(&result), &layer_names(&plan.entry), None));
        let kept = result.get("styling").and_then(Value::as_str) == Some("kept");
        // A kept styling's A070 is said in the note below, which says what it means.
        let said: Vec<Said> = told.iter().filter(|t| !(kept && t.message.code == STYLING_KEPT)).cloned().collect();
        for said in at_most(grouped(&said, &server), 50, "message(s)") {
            notes.push(said);
        }
        if kept {
            let why =
                told.iter().find(|t| t.message.code == STYLING_KEPT).map(|t| format!(" {server}: {}", t.message.text)).unwrap_or_default();
            notes.push(format!(
                "{}: GeoLens kept the styling edited there since the last publish: the view, basemap, bookmarks, and each existing layer's style, labels, pop-up, filter, opacity, visibility and name. The data, the layers added and the layers removed were published, and so were the map's name, description and notes. The layers also kept their places in the map's order: a new layer takes a place a removed one left, else goes below the others, so it may not sit where it does here. Publish with \"styling\": \"replace\" to use this map's styling instead.{why}",
                m.name
            ));
        }
        record.report_losses(&mut notes, &mut plan.loss, true);
        if let Some(left) = tables_note {
            notes.push(left);
        }
        let map_id = result.get("map_id").and_then(Value::as_str).filter(|id| dataset_id(id)).map(str::to_string);
        let created = result["action"] == "create";
        if created && let Some(before) = &remote.dataset_id {
            notes.push(format!("{server}: the map {} was published to before ({before}) is gone, so GeoLens made a new one, private unless this publish shares it", m.name));
        }
        let origin = logins::origin(&server).unwrap_or_default();
        let link = result
            .pointer("/links/viewer")
            .and_then(Value::as_str)
            .filter(|l| {
                logins::origin(l).as_deref() == Some(origin.as_str())
                    && matches!(crate::durable::public_address(l), crate::durable::Kept::Unchanged)
            })
            .map(str::to_string)
            .or_else(|| map_id.as_deref().filter(|id| is_uuid(id)).map(|id| format!("{origin}/maps/{id}")));
        let status = match result["action"].as_str() {
            Some("create") => "created",
            Some("skip") => "unchanged",
            _ => "updated",
        };
        let bytes: u64 = sent.iter().map(|s| s.bytes).sum();
        let answer = json!({
            "target": "webMap",
            "map": m.name,
            "server": server,
            "status": status,
            "mapId": map_id,
            "link": link,
            "visibility": result.get("visibility").and_then(Value::as_str).map(|v| one_line(v, 60)),
            "groups": result.get("groups").map(clean),
            "styling": result.get("styling").and_then(Value::as_str).map(|v| one_line(v, 60)),
            "datasets": rows,
            "messages": messages_json(&told),
            "loss": loss_json(&plan.loss),
            "tablesLeftOut": tables,
        });
        // What the map shows now, for the next Analyze to say what a publish takes off it.
        let on_map: Vec<MapDataset> = plan
            .shown
            .iter()
            .filter_map(|id| {
                let l = m.layer(*id)?;
                let (key, dataset) = match by_id(l) {
                    Shows::Upload(key) => (key, None),
                    Shows::Dataset(dataset) => (String::new(), Some(dataset)),
                    _ => return None,
                };
                Some(MapDataset {
                    key,
                    id: dataset,
                    layer_id: *id,
                    reads: layer_reads(l),
                    layer: l.name.clone(),
                    sent: true,
                    project: String::new(),
                    shown: true,
                })
            })
            .collect();
        let then: Then = Box::new(move |s: &mut Session, out: &mut Value| {
            for said in std::mem::take(&mut record.exported) {
                said(s, &mut Value::Null)?;
            }
            let stale = s.geolens_map_published.get(&record.key).is_some_and(|&n| n > record.seq);
            if !stale {
                s.geolens_map_published.insert(record.key.clone(), record.seq);
                // An item Undo took out can come back, so its records stay.
                let kept = |key: &str| {
                    let mut items = s.project.shared.iter().chain(s.project.removed_shared.iter().map(AsRef::as_ref));
                    items.any(|i| i.remote.as_ref().is_some_and(|r| r.dataset_key == key))
                };
                s.geolens_map_published.retain(|k, _| kept(k));
                // By the items, not the maps written: a map only stopped publishes reached has none.
                s.geolens_map_sent.retain(|k, _| kept(k));
                let items = s.project.shared.iter().chain(s.project.removed_shared.iter().map(AsRef::as_ref));
                let used: std::collections::HashSet<(String, String)> = items
                    .filter_map(|i| i.remote.as_ref())
                    .flat_map(|r| {
                        let server = server_key(&r.server);
                        std::iter::once((server.clone(), r.dataset_key.clone()))
                            .chain(r.datasets.iter().map(move |d| (server.clone(), d.key.clone())))
                    })
                    .collect();
                s.geolens_datasets_published.retain(|k, _| used.contains(k));
            }
            match record.mark(s, stale, true) {
                Some(i) if !stale => {
                    if let Some(r) = i.remote.as_mut() {
                        r.dataset_id = if created { map_id.clone() } else { map_id.clone().or(r.dataset_id.take()) };
                        // Keep references a newer Analyze listed for the next publish.
                        let shown = |d: &MapDataset| on_map.iter().any(|n| same_dataset(n, d));
                        r.datasets.retain(|d| !d.key.is_empty() || (!d.sent && !shown(d)));
                        for d in &mut r.datasets {
                            d.shown = shown(d);
                        }
                        r.datasets.extend(on_map.into_iter().filter(|d| d.key.is_empty()));
                    }
                    i.path = link.clone().unwrap_or_else(|| if created { String::new() } else { i.path.clone() });
                    (i.updated, i.bytes, i.this_session) = (crate::cmd::sharing::now(), usize::try_from(bytes).unwrap_or(usize::MAX), true);
                }
                Some(_) => {}
                None => record.say_missing(s),
            }
            if let Some(why) = stop {
                return Err(why);
            }
            let to = link.clone().unwrap_or_else(|| server.clone());
            s.notify_written(format!("Published the map {} to GeoLens: {to}", record.map));
            out["item"] = json!(record.id);
            Ok(())
        });
        Ok(wrote(answer, notes, Some(then)))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_counts_only_with_one_known_result_for_each_entry() {
        let one = |key: &str, action: &str| json!({"dataset_key": key, "action": action});
        let answer = |results: Vec<Value>| json!({"dry_run": false, "accepted": true, "results": results, "maps": [{"map_key": "m", "action": "create"}]});
        let good = answer(vec![one("b", "update"), one("a", "create")]);
        let (entries, map) = checked(&good, false, &["a", "b"], Some("m")).unwrap();
        assert_eq!((&entries[0]["action"], &entries[1]["action"], &map["action"]), (&json!("create"), &json!("update"), &json!("create")));
        for bad in [
            answer(vec![one("a", "create")]),
            answer(vec![one("a", "create"), one("a", "create")]),
            answer(vec![one("a", "create"), one("c", "create")]),
            answer(vec![one("a", "create"), one("b", "renamed")]),
            answer(vec![one("a", "create"), one("b", "update"), one("c", "create")]),
            json!({}),
        ] {
            assert!(checked(&bad, false, &["a", "b"], Some("m")).is_err(), "{bad}");
        }
        // One that says it was a dry run, or that nothing was accepted, isn't what was asked.
        for (name, value) in [("dry_run", true), ("accepted", false)] {
            let mut odd = good.clone();
            odd[name] = json!(value);
            assert!(checked(&odd, false, &["a", "b"], Some("m")).is_err(), "{odd}");
        }
        // Refused in every part, nothing was done, so there is nothing to confirm.
        let refused = json!({"dry_run": false, "accepted": false, "results": [one("a", "error")], "maps": []});
        assert!(checked(&refused, false, &["a"], None).is_ok());
        // But a refusal of the other kind of request says nothing about this one.
        assert!(checked(&refused, true, &["a"], None).is_err());
    }

    #[test]
    fn a_group_is_found_by_its_id_or_by_a_name_only_one_has() {
        let known = [("1A", "Crew"), ("2b", "Office"), ("3c", "Office")].map(|(i, n)| (i.to_string(), n.to_string()));
        let find = |g: &str| known_groups(&[g.to_string()], &known).map(|f| f[0].0.clone());
        assert_eq!((find("Crew"), find("1a"), find("3c")), (Ok("1A".into()), Ok("1A".into()), Ok("3c".into())));
        assert!(find("Office").unwrap_err().contains("more than one group"));
        assert!(find("crew").unwrap_err().contains("no group 'crew'"));
        assert_eq!(known_groups(&["Crew".into(), "1A".into()], &known).unwrap().len(), 1);
        assert!(known_groups(&["x".into()], &[]).unwrap_err().contains("it can share with no group"));
    }

    #[test]
    fn a_bookmark_without_an_extent_is_separate_from_map_limits() {
        let mut p = crate::Project::new("t");
        let m = p.map_mut();
        m.name = "m".repeat(256);
        let at = |x| rustgis_map::Bookmark::new("b".repeat(121), rustgis_map::Camera::new(rustgis_geom::Coord::new(x, 0.0), 10.0));
        m.bookmarks = vec![at(0.0); 101];
        m.bookmarks.push(at(f64::NAN));
        let plan = map::plan(m, "k", &|_| Shows::Hidden, &[]).unwrap();
        let notes = loss_notes(&m.name, &plan.loss);
        let limits: Vec<_> = notes.iter().filter(|n| n.loss == Some(LossCode::DroppedOverLimit)).collect();
        assert_eq!(limits.len(), 1);
        assert!(limits[0].contains("takes 100") && limits[0].contains("cut to 120") && limits[0].contains("cut to 255"));
        assert!(notes.iter().any(|n| n.loss == Some(LossCode::ApproximatedStyle) && n.contains("no extent")));
    }

    #[test]
    fn a_map_of_more_layers_than_a_manifest_takes_is_refused() {
        let text = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[0,0]}}]}"#;
        let (ds, _) = rustgis_data::io::read_geojson(text, "p").unwrap();
        let mut p = crate::Project::new("t");
        let m = p.map_mut();
        for _ in 0..=MAX_DATASETS {
            m.add_dataset(ds.clone());
        }
        let shows: Vec<(u32, Shows)> = m.layers.iter().map(|l| (l.id, Shows::Upload(format!("k{}", l.id)))).collect();
        assert!(too_many(m, &shows).unwrap().contains("101 layers to upload"));
        assert_eq!(too_many(m, &shows[1..]), None);
    }
}
