//! Publish › Share As, Manage and Status: web maps, layers, styles, scenes and link charts as
//! self-contained open-format files (HTML pages that need no server or library, OGC API Features
//! static collections, MapLibre style JSON, glTF), locators for place search, geodata services,
//! and web tools. Each share is recorded as a shared item (Status › Jobs) that the Manage
//! commands update in place, written to a path or a registered data store.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use base64::Engine;
use rustgis_data::{Dataset, Geometry, GeometryType};
use rustgis_geom::Coord;
use rustgis_map::symbology::{MAX_LABEL_CLASSES, Renderer};
use rustgis_map::{Layer, Map, Rgba};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::exports::{Output, Parts};
use super::{InputSource, ps};
use crate::{CmdResult, CommandSpec as C, Session};

/// The kinds of share: (kind, extension, label).
pub const KINDS: &[(&str, &str, &str)] = &[
    ("webMap", "html", "Web map"),
    ("webLayer", "zip", "Web layer"),
    ("webStyle", "json", "Web style"),
    ("locator", "rgisloc", "Locator"),
    ("geodataService", "zip", "Geodata service"),
    ("webTool", "rgistool", "Web tool"),
    ("webScene", "gltf", "Web scene"),
    ("linkChart", "html", "Web link chart"),
];

/// Most features a shared web map, scene or link chart carries.
const MAX_FEATURES: usize = 200_000;
/// Largest total size of the raster pictures embedded in a web map page.
const MAX_PAGE_PICTURES: usize = 64 << 20;
/// Largest glTF geometry buffer of a web scene.
const MAX_SCENE_BYTES: usize = 128 << 20;
/// Highest an extrusion reaches in a web scene (metres): its base and height together stay within it.
const SCENE_TOP: f64 = 1e6;
/// Most nodes in a link chart.
const MAX_NODES: usize = 3000;
/// Most links in a link chart (its page lays them all out every frame).
const MAX_LINKS: usize = 20_000;
/// Most links a link chart draws from one feature.
const MAX_FEATURE_LINKS: usize = 200;
/// Most shared items and data stores kept.
pub(crate) const MAX_ITEMS: usize = 1000;
/// Largest file an upload copies.
const MAX_UPLOAD: u64 = 256 << 20;

/// A finished share: what it was, from what, where it went.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SharedItem {
    pub id: u32,
    pub kind: String,
    pub name: String,
    /// The map, layer, model or relationship it was made from.
    pub source: String,
    pub path: String,
    pub created: f64,
    pub updated: f64,
    pub bytes: usize,
    /// Written in this session. Items listed by an opened project carry paths from its file,
    /// so the Manage commands don't write to them until they're shared again.
    #[serde(skip)]
    pub this_session: bool,
    /// Where a share went on a server, for an item published to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<RemoteItem>,
}

impl SharedItem {
    /// Whether it was shared: an item of a server holds its keys from the Analyze before its first
    /// publish.
    pub fn published(&self) -> bool {
        self.remote.as_ref().is_none_or(|r| !r.project.is_empty() || r.dataset_id.is_some())
    }

    /// Whether `other` is this item, in another state of the project.
    pub(crate) fn is_same(&self, other: &SharedItem) -> bool {
        let key = |i: &SharedItem| i.remote.as_ref().map(|r| r.dataset_key.clone());
        self.id == other.id && key(self) == key(other)
    }

    /// Takes what the server has from `last`, a later state of this item, and keeps its name, map
    /// and layer.
    pub(crate) fn keep_published(&mut self, last: &SharedItem) {
        let was = std::mem::replace(self, last.clone());
        (self.name, self.source) = (was.name, was.source);
        if let Some((r, was)) = self.remote.as_mut().zip(was.remote) {
            (r.map, r.layer_id) = (was.map, was.layer_id);
        }
    }

    /// Binds a published map's item to the map named `map`; empty: to none, keeping its name.
    pub(crate) fn bind_map(&mut self, map: &str) {
        if let Some(r) = self.remote.as_mut() {
            r.map = map.to_string();
        }
        if !map.is_empty() {
            (self.source, self.name) = (map.to_string(), map.to_string());
        }
    }
}

/// A shared item's dataset, or a map, on a server. It never holds a key or a token.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RemoteItem {
    /// The server's address, without credentials.
    pub server: String,
    /// The saved connection last used. A hint only: connection ids belong to one computer.
    pub connection: String,
    /// `rustgis-<uuid4>`, made once.
    pub dataset_key: String,
    /// Set once the server's job has made the dataset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dataset_id: Option<String>,
    /// The project file it was last published from (empty until its first publish).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project: String,
    /// The map, and the layer's id in it, that Analyze recorded the item for: a layer given the
    /// item's name later has another id, so its publish doesn't go to this dataset unasked.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub map: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_id: Option<u32>,
    /// A map's datasets: the key each uploaded layer is sent to, set by Analyze, those a later
    /// publish left off the map included, as they stay on the server. A layer read from the server
    /// has no key, only its dataset's id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub datasets: Vec<MapDataset>,
    /// A digest of the layers, fields and definition queries a map's last Analyze listed: Publish
    /// sends only what was listed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub analyzed: String,
}

/// One layer's dataset a map's publish sent ([`RemoteItem::datasets`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MapDataset {
    pub key: String,
    /// Set once the server has said it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The layer's id in the map.
    pub layer_id: u32,
    /// What it reads (its kind and file), which a rename leaves alone: another layer that takes
    /// the same id has another.
    pub reads: String,
    /// The layer's name when it was last sent, or listed for its first publish.
    pub layer: String,
    /// Whether the server may hold it: a publish got as far as sending its manifest.
    #[serde(default)]
    pub sent: bool,
    /// The project that sent this dataset, when different from the map's last publish.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project: String,
    /// Whether the last map published shows it.
    #[serde(default)]
    pub shown: bool,
}

/// Error returned when the project already holds `MAX_ITEMS` shared items and all are remote. An
/// analyzed one counts: its key may be on the server, sent by a copy of the project or before the
/// project was closed without saving.
fn shared_room_error() -> String {
    format!(
        "the project already lists {MAX_ITEMS} shared items, each published to a server or analyzed for one; the key of each is what its next publish updates by, so none is removed for this one: take one out with share.removeItem. share.jobs lists them all with their ids, also those not published yet (\"published\": false), which the Shared Items pane doesn't show"
    )
}

/// Checks whether a new shared item can be recorded (without removing anything yet).
#[cfg(not(target_arch = "wasm32"))]
fn check_shared_room(s: &Session) -> Result<(), String> {
    if s.project.shared.len() >= MAX_ITEMS && s.project.shared.iter().all(|i| i.remote.is_some()) {
        return Err(shared_room_error());
    }
    Ok(())
}

/// Makes room in the project's shared items for one more: at [`MAX_ITEMS`] the oldest item that
/// isn't on a server goes, and that is said. An item on a server holds the key its next publish
/// updates by, so when every item is one, the new share is refused instead.
pub(crate) fn make_room(s: &mut Session) -> Result<(), String> {
    let shared = &mut s.project.shared;
    if shared.len() < MAX_ITEMS {
        return Ok(());
    }
    let oldest = shared.iter().position(|i| i.remote.is_none()).ok_or_else(shared_room_error)?;
    let gone = shared.remove(oldest);
    s.notify(
        format!(
            "The project lists at most {MAX_ITEMS} shared items, so the oldest file share, {} ({}), was taken off the list to make room; its file stays",
            gone.name, gone.path
        ),
        false,
    );
    Ok(())
}

/// Keeps shared items within [`MAX_ITEMS`] (a project opening, or Undo bringing back items made
/// room for since), taking out the oldest items that aren't on a server. Items on a server all
/// stay, even past the limit: each holds the key its next publish updates by, and
/// [`make_room`] refuses new shares until `share.removeItem` takes some out.
pub(crate) fn keep_within_limit(shared: &mut Vec<SharedItem>) {
    let mut over = shared.len().saturating_sub(MAX_ITEMS);
    shared.retain(|i| {
        let goes = over > 0 && i.remote.is_none();
        over -= usize::from(goes);
        !goes
    });
}

/// A folder shares are written to when no path is given.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DataStore {
    pub name: String,
    pub path: String,
    /// Registered in this session. A store listed by an opened project names a folder chosen by
    /// its file, so nothing is written there until it's registered again.
    #[serde(skip)]
    pub this_session: bool,
}

/// A data store shares may be written to: one registered in this session.
fn usable(store: &DataStore) -> Result<(), String> {
    if store.this_session {
        Ok(())
    } else {
        Err(format!(
            "the data store '{}' came with the opened project; register it again (Publish › Manage › Data Stores) to write to {}",
            store.name, store.path
        ))
    }
}

pub(crate) fn now() -> f64 {
    web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub(crate) fn safe(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' }).take(100).collect();
    if s.is_empty() { "shared".into() } else { s }
}

fn need_items(s: &Session) -> Option<&'static str> {
    if s.project.shared.is_empty() { Some("share something first (Publish › Share As)") } else { None }
}

fn web_map(s: &mut Session, p: &Value) -> CmdResult {
    share(s, p, "webMap")
}
fn web_layer(s: &mut Session, p: &Value) -> CmdResult {
    share(s, p, "webLayer")
}
fn web_style_cmd(s: &mut Session, p: &Value) -> CmdResult {
    share(s, p, "webStyle")
}
fn locator_cmd(s: &mut Session, p: &Value) -> CmdResult {
    share(s, p, "locator")
}
fn geodata(s: &mut Session, p: &Value) -> CmdResult {
    share(s, p, "geodataService")
}
fn web_tool(s: &mut Session, p: &Value) -> CmdResult {
    share(s, p, "webTool")
}
fn web_scene(s: &mut Session, p: &Value) -> CmdResult {
    share(s, p, "webScene")
}
fn web_link_chart(s: &mut Session, p: &Value) -> CmdResult {
    share(s, p, "linkChart")
}
const MANAGE: &str = r#"{"item"?: id|name (default: the last of its kind), "map"?: re-share from another map}"#;

/// Publish shared items and import models, checking file compatibility before creating a model.
///
/// `share.webStyle` and `share.webTool` stay on the UI thread because they only serialize one
/// layer's style JSON or one model's step list, with no loop over features or file chunks.
/// All data-growing Share As, Manage re-share, and Upload commands run off the desktop window
/// thread through `.export(...)` with progress and Cancel (#2922).
pub fn commands() -> Vec<C> {
    let share_as = |id: &'static str, label: &'static str, run: fn(&mut Session, &Value) -> CmdResult, params: &'static str| {
        let cmd = C::new(id, label, "Publish › Share As", run)
            .inputs(match id {
                "share.webMap" => web_map_inputs,
                "share.webScene" => web_scene_inputs,
                "share.geodataService" => geodata_inputs,
                "share.webTool" => web_tool_inputs,
                "share.linkChart" => link_inputs,
                "share.webStyle" => style_inputs,
                "share.locator" => locator_inputs,
                _ => layer_inputs,
            })
            .roles(&[])
            .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .params(params);
        #[cfg(not(target_arch = "wasm32"))]
        let cmd = match id {
            "share.webMap" => cmd.export("Share Web Map", web_map_work),
            "share.webLayer" => cmd.export("Share Web Layer", web_layer_work),
            "share.locator" => cmd.export("Share Locator", locator_work),
            "share.geodataService" => cmd.export("Share Geodata Service", geodata_work),
            "share.webScene" => cmd.export("Share Web Scene", web_scene_work),
            "share.linkChart" => cmd.export("Share Web Link Chart", link_chart_work),
            _ => cmd,
        };
        cmd
    };
    let save_web_map = C::new("share.saveWebMap", "Save Web Map", "Publish › Manage", |s, p| update_item(s, p, "webMap", ps(p, "map")))
        .inputs(update_web_map_inputs)
        .roles(&[])
        .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .when(need_items)
        .params(MANAGE);
    #[cfg(not(target_arch = "wasm32"))]
    let save_web_map = save_web_map.export("Save Web Map", save_web_map_work);
    let replace_web_layer = C::new("share.replaceWebLayer", "Replace Web Layer", "Publish › Manage", |s, p| {
        let layer = super::given_layer_name(s.map(), p, "layer")?.map(str::to_string);
        update_item(s, p, "webLayer", layer.as_deref())
    })
    .inputs(update_layer_inputs)
    .roles(&[])
    .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
    .when(need_items)
    .params(r#"{"item"?: id|name (default: the last web layer), "layer"?: name|id of the layer replacing it (default: the one it was made from)}"#);
    #[cfg(not(target_arch = "wasm32"))]
    let replace_web_layer = replace_web_layer.export("Replace Web Layer", replace_web_layer_work);
    let upload_cmd = C::new("share.upload", "Upload File", "Publish › Manage", upload)
        .inputs(upload_inputs)
        .roles(&[])
        .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .params(r#"{"path": file, "store"?: name (default: the first data store)}"#);
    #[cfg(not(target_arch = "wasm32"))]
    let upload_cmd = upload_cmd.export("Upload File", upload_work);
    let save_web_scene =
        C::new("share.saveWebScene", "Save Web Scene", "Publish › Manage", |s, p| update_item(s, p, "webScene", ps(p, "map")))
            .inputs(update_web_scene_inputs)
            .roles(&[])
            .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .when(need_items)
            .params(MANAGE);
    #[cfg(not(target_arch = "wasm32"))]
    let save_web_scene = save_web_scene.export("Save Web Scene", save_web_scene_work);
    let save_web_link_chart = C::new("share.saveWebLinkChart", "Save Web Link Chart", "Publish › Manage", |s, p| {
        update_item(s, p, "linkChart", ps(p, "relationship"))
    })
    .inputs(update_links_inputs)
    .roles(&[])
    .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
    .when(need_items)
    .params(r#"{"item"?: id|name (default: the last link chart), "relationship"?: re-share another relationship}"#);
    #[cfg(not(target_arch = "wasm32"))]
    let save_web_link_chart = save_web_link_chart.export("Save Web Link Chart", save_web_link_chart_work);
    vec![
        share_as("share.webMap", "Web Map", web_map, r#"{"map"?: name (default: the active map), "path"?: "*.html" (default: the first data store)}"#),
        share_as("share.webLayer", "Web Layer", web_layer, r#"{"layer"?: name, "path"?: "*.zip" (an OGC API Features collection with its style and a viewer)}"#),
        share_as("share.webStyle", "Web Style", web_style_cmd, r#"{"layer"?: name, "path"?: "*.json" (a MapLibre style)}"#),
        share_as("share.locator", "Locator", locator_cmd, r#"{"layer"?: name, "fields"?: [fields searched] (default: text fields), "path"?: "*.rgisloc"}"#),
        share_as("share.geodataService", "Geodata Service", geodata, r#"{"map"?: name, "path"?: "*.zip" (every layer and table as OGC API Features collections)}"#),
        share_as("share.webTool", "Web Tool", web_tool, r#"{"model"?: name (default: the last model), "path"?: "*.rgistool"}"#),
        share_as("share.webScene", "Web Scene", web_scene, r#"{"map"?: name, "path"?: "*.gltf" (polygons extruded by their layer's extrusion)}"#),
        share_as("share.linkChart", "Web Link Chart", web_link_chart, r#"{"relationship"?: name (default: every relationship), "path"?: "*.html"}"#),
        C::new("share.jobs", "Jobs", "Publish › Share As", |s, _| {
            let items: Vec<Value> = s
                .project
                .shared
                .iter()
                .rev()
                .map(|i| {
                    let mut v = serde_json::to_value(i).unwrap_or(Value::Null);
                    if i.remote.is_some() {
                        v["published"] = json!(i.published());
                    }
                    v
                })
                .collect();
            Ok(json!({"items": items, "stores": s.project.data_stores}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .view(),
        save_web_map,
        replace_web_layer,
        C::new("share.removeItem", "Remove Shared Item", "Publish › Manage", remove_item)
            .roles(&[])
            .effects(crate::policy::Effects::NONE)
            .when(need_items)
            .params(r#"{"item": id} → takes the item out of the project's list. Its file, or its dataset on a server, stays; a layer published to GeoLens again makes a new dataset, or goes on with the one its map was published with (share.analyzeGeoLens with "asNew": true makes a new one)"#),
        C::new("share.dataStore", "Data Stores", "Publish › Manage", data_store).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files)).params(r#"{"name"?, "path"?: folder, "remove"?: name (no parameters: list them)}"#),
        upload_cmd,
        save_web_scene,
        save_web_link_chart,
        C::new("locator.find", "Find Place", "Home › Inspect", find).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files)).params(r#"{"locator"?: shared item name or *.rgisloc path (default: the last locator), "text": search text, "limit"?: 1..100, "zoom"?: bool (go to the best match)}"#),
        C::new("model.import", "Import Model", "Analyze › Geoprocessing", |s, p| {
            let text = super::items::read_text(p)?;
            let v: Value = serde_json::from_str(&text).map_err(|e| format!("not a RustGIS web tool: {e}"))?;
            crate::model::check_file(&v)?;
            let name = v["name"].as_str().unwrap_or("Tool").chars().take(200).collect::<String>();
            // A model file (`*.model.json`) holds a graph; a web tool its steps.
            let imported = if let Some(graph) = v.get("graph") {
                s.run("model.new", &json!({"name": name, "graph": graph, "imported": true}))?
            } else {
                let steps = v.get("steps").cloned().ok_or(crate::model::NOT_A_MODEL)?;
                s.run("model.new", &json!({"name": name, "steps": steps, "imported": true}))?
            };
            // A name `model.new` cut to tell it apart is said once, by it (#1923), unless this cut
            // it first: `model.new` saw only the first 200 characters, so that cut is said here.
            let said = imported.get("cut").and_then(Value::as_bool).unwrap_or(false);
            let cut_here = v["name"].as_str().is_some_and(|n| n.chars().count() > 200);
            if (cut_here || !said) && v.get("name").map_or(Some("Tool"), Value::as_str) != imported.get("model").and_then(Value::as_str) {
                // A cut to the 200 says how much it cut.
                let text = match v["name"].as_str() {
                    Some(n) if cut_here => format!("1 model name was cut from {} to 200 characters, a model name's limit, during import.", n.chars().count()),
                    _ => "1 model name was trimmed, shortened, replaced or made unique during import.".to_string(),
                };
                s.notify(text, false);
            }
            Ok(imported)
        }).roles(&[crate::ParamRole { key: "text", role: crate::Role::Document(crate::Document::Model) }]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved).with(crate::policy::Effect::Files))
        .params(r#"{"path"?: "*.model.json" | "*.rgistool", "text"?: file JSON, "data"?: base64 file}"#),
    ]
}

/// The shared item bytes of a kind: its name, bytes and source. Rasters drawn into it without
/// their cast shadows are said (see [`super::share::saying_shadows`]).
pub fn share_bytes(s: &mut Session, kind: &str, p: &Value) -> Result<(String, Vec<u8>, String), String> {
    share_bytes_within(s, kind, p, Output::UNLIMITED)
}

/// [`share_bytes`] for the file `out` describes: a downloaded one is stopped as it passes its
/// room.
fn share_bytes_within(s: &mut Session, kind: &str, p: &Value, out: Output<'_>) -> Result<(String, Vec<u8>, String), String> {
    let (name, bytes, source, notes) = share_output(s, kind, p, out)?;
    for note in notes {
        s.say(note);
    }
    Ok((name, bytes, source))
}

/// Shared-item construction notes are deferred when a front end still needs to deliver bytes.
pub(crate) fn share_output(
    s: &mut Session,
    kind: &str,
    p: &Value,
    out: Output<'_>,
) -> Result<(String, Vec<u8>, String, Vec<rustgis_data::loss::Note>), String> {
    let what = match kind {
        "webMap" => "The web map",
        "webLayer" => "The web layer",
        _ => "The shared item",
    };
    let notes = match kind {
        "webMap" | "geodataService" | "webScene" if s.constructions.len > 0 => {
            let m = map_of(s, p)?;
            s.constructions.output_notes(m.layers.iter().filter(|l| shared_layer(kind, l)).map(|l| (m.instance_id(), l)))?
        }
        "webLayer" | "locator" => {
            let l = layer_of(s, p)?;
            s.constructions.export_notes(s.map().instance_id(), &l)?
        }
        _ => Vec::new(),
    };
    let (name, bytes, source) = super::share::saying_shadows(s, what, |s| share_bytes_inner(s, kind, p, out, MAX_FEATURES))?;
    Ok((name, bytes, source, notes))
}

/// Features shared without their geometry, as a place of each can't be given in
/// longitude/latitude: counted over the layers of one share, said once
/// ([`rustgis_data::unplaced_note`]).
#[derive(Default)]
struct Unplaced {
    n: usize,
    layers: Vec<String>,
}

impl Unplaced {
    fn add(&mut self, layer: &str, n: usize) {
        if n > 0 {
            self.n += n;
            if !self.layers.iter().any(|l| l == layer) {
                self.layers.push(layer.to_string());
            }
        }
    }

    fn say(self, s: &mut Session, what: &str) {
        if let Some(note) = rustgis_data::unplaced_note(what, &self.layers.join(", "), self.n) {
            s.say(note);
        }
    }
}

/// Says which of `layers` `what` (a web item) draws without the blend mode set on the map.
pub(super) fn say_unblended<'a>(s: &mut Session, what: &str, layers: impl IntoIterator<Item = &'a Layer>) {
    let blended = |l: &&Layer| !l.blend.is_normal() || !l.feature_blend.is_normal();
    let names: Vec<&str> = layers.into_iter().filter(blended).map(|l| l.name.as_str()).collect();
    if !names.is_empty() {
        let text = format!("{}: drawn in {what} without the blend mode set on the map", names.join(", "));
        s.notify_loss(rustgis_data::loss::LossCode::DroppedWebBlend, text.into());
    }
}

/// The names of those of `layers` that a mask hides part of on `m`, or whose tone one limits (#5200):
/// what draws the layer alone shows it, or tones it, whole.
fn masked_layers<'a>(m: &Map, layers: impl IntoIterator<Item = &'a Layer>) -> Vec<&'a str> {
    let masked = |l: &&Layer| super::effects::raster_masked_by(m, l).is_some() || !m.masks_named(l.mask_names()).is_empty();
    layers.into_iter().filter(masked).map(|l| l.name.as_str()).collect()
}

/// Says which layers ([`masked_layers`]) `what` (a web item) draws without their masks.
fn say_unmasked(s: &mut Session, what: &str, names: &[&str]) {
    if !names.is_empty() {
        let text = format!("{}: drawn or toned whole in {what}, which takes no masks", names.join(", "));
        s.notify_loss(rustgis_data::loss::LossCode::DroppedMask, text.into());
    }
}

/// Build the saved payload for each share kind; web tools carry capabilities of their steps.
fn share_bytes_inner(
    s: &mut Session,
    kind: &str,
    p: &Value,
    out: Output<'_>,
    feature_limit: usize,
) -> Result<(String, Vec<u8>, String), String> {
    use rustgis_data::loss::LossCode;
    // The features read whole so far, which a download's reads are held to together.
    let mut held = 0;
    match kind {
        "webMap" => {
            let mut m = map_of(s, p)?;
            m.layers.iter_mut().filter(|l| shared_layer("webMap", l)).try_for_each(|l| load_whole(s, l, out, &mut held))?;
            let mut unplaced = Unplaced::default();
            let mut limited = 0usize;
            let mut renames = rustgis_data::io::FieldRenames::default();
            let html = out.file(|w| write_web_map(w, &m, &m.name, &mut unplaced, &mut limited, feature_limit, &mut renames))?;
            unplaced.say(s, "The web map");
            say_unmasked(s, "the web map", &masked_layers(&m, m.layers.iter().filter(|l| l.visible)));
            say_unblended(s, "the web map", m.layers.iter().filter(|l| l.visible));
            if let Some(note) = renames.geojson_note("The web map") {
                s.say(note);
            }
            if limited > 0 {
                s.notify_loss(
                    LossCode::DroppedOverLimit,
                    format!("{limited} feature(s) left out of the web map: the {feature_limit} feature limit was reached").into(),
                );
            }
            Ok((m.name.clone(), html, m.name))
        }
        "webLayer" => {
            let mut l = layer_of(s, p)?;
            load_whole(s, &mut l, out, &mut held)?;
            let mut unplaced = Unplaced::default();
            let mut limited = 0usize;
            let zip = web_layer_zip(s, &l, &mut unplaced, &mut limited, out, feature_limit)?;
            unplaced.say(s, "The web layer");
            let masked = masked_layers(s.map(), [&l]);
            say_unmasked(s, "the web layer", &masked);
            say_unblended(s, "the web layer", [&l]);
            if let Some(note) = rustgis_data::io::geojson_names_note(&l.dataset, &l.name) {
                s.say(note);
            }
            if limited > 0 {
                s.notify_loss(
                    LossCode::DroppedOverLimit,
                    format!("{limited} feature(s) left out of the web layer's viewer page: the {feature_limit} feature limit was reached")
                        .into(),
                );
            }
            Ok((l.name.clone(), zip, l.name.clone()))
        }
        "webStyle" => {
            let l = layer_of(s, p)?;
            let style = web_style(&l);
            let masked = masked_layers(s.map(), [&l]);
            say_unmasked(s, "the web style", &masked);
            say_unblended(s, "the web style", [&l]);
            Ok((l.name.clone(), out.json_pretty(&style)?, l.name.clone()))
        }
        "locator" => {
            let l = layer_of(s, p)?;
            let fields: Option<Vec<String>> =
                p.get("fields").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect());
            let mut unplaced = Unplaced::default();
            let mut limited = 0usize;
            let loc = locator(&l, fields.as_deref(), &mut unplaced, &mut limited, out, feature_limit)?;
            unplaced.say(s, "The locator");
            if limited > 0 {
                s.notify_loss(
                    LossCode::DroppedOverLimit,
                    format!("{limited} feature(s) left out of the locator: the {feature_limit} feature limit was reached").into(),
                );
            }
            Ok((l.name.clone(), out.json(&loc)?, l.name.clone()))
        }
        "geodataService" => {
            let mut m = map_of(s, p)?;
            m.layers.iter_mut().filter(|l| shared_layer("geodataService", l)).try_for_each(|l| load_whole(s, l, out, &mut held))?;
            let mut layers: Vec<&Dataset> = m.layers.iter().filter(|l| shared_layer("geodataService", l)).map(|l| &l.dataset).collect();
            layers.extend(s.project.tables.iter().map(|t| &t.dataset));
            let mut unplaced = Unplaced::default();
            let mut parts = out.parts();
            ogc_entries(&mut parts, &m.name, &layers, &mut unplaced)?;
            let zip = parts.zip()?;
            let name = m.name.clone();
            let mut renames = rustgis_data::io::FieldRenames::default();
            for ds in layers {
                rustgis_data::progress::check().map_err(|e| e.to_string())?;
                renames.add_geojson(ds);
            }
            unplaced.say(s, "The geodata service");
            if let Some(note) = renames.geojson_note("The geodata service") {
                s.say(note);
            }
            Ok((name.clone(), zip, name))
        }
        "webTool" => {
            let i = shared_model(s, p)?;
            let m = s.project.models.get_mut(i).ok_or("make a model first (Model Designer)")?;
            if let Some(graph) = &m.graph {
                crate::model::check_web_tool_inputs(graph)?;
            }
            let name = m.name.clone();
            let (bytes, report) = crate::durable::output(m, None, |m| out.json_pretty(&crate::model::to_web_tool_file(&m.name, &m.steps)))?;
            crate::durable::notify(s, &report);
            Ok((name.clone(), bytes, name))
        }
        "webScene" => {
            let mut m = map_of(s, p)?;
            m.layers.iter_mut().filter(|l| shared_layer("webScene", l)).try_for_each(|l| load_whole(s, l, out, &mut held))?;
            let scene = gltf(&m, s.view_size, out)?;
            for note in scene.notes() {
                s.say(note);
            }
            say_unmasked(s, "the web scene", &masked_layers(&m, m.layers.iter().filter(|l| shared_layer("webScene", l))));
            say_unblended(s, "the web scene", m.layers.iter().filter(|l| shared_layer("webScene", l)));
            Ok((m.name.clone(), scene.bytes, m.name.clone()))
        }
        "linkChart" => {
            let (item, note) = link_chart_item(s, p, out)?;
            if let Some(note) = note {
                s.notify(note, false);
            }
            Ok(item)
        }
        k => Err(format!("unknown share '{k}'")),
    }
}

/// A link chart's shared item for the file `out` describes (a downloaded one is stopped as it
/// passes its room), and what its limits leave out when they do (#1947), for whoever shares it to
/// say: `share` says it last, after "Shared …", so the status bar keeps it.
fn link_chart_item(s: &Session, p: &Value, out: Output<'_>) -> Result<((String, Vec<u8>, String), Option<String>), String> {
    let rel = ps(p, "relationship").map(str::to_string);
    let mut left = None;
    let html = out.file(|page| {
        left = link_chart(s, rel.as_deref(), page)?;
        Ok(())
    })?;
    // Every relationship is recorded with an empty source (a relationship may be called
    // "Relationships").
    let name = rel.clone().unwrap_or_else(|| "Relationships".into());
    let note = left.map(|left| format!("{name}: {left}"));
    Ok(((name, html, rel.unwrap_or_default()), note))
}

/// A map to share, its layer groups folded into their layers (the shared formats have none).
fn map_of(s: &Session, p: &Value) -> Result<Map, String> {
    let mut m = shared_map(s, p)?.clone();
    m.bake_groups();
    Ok(m)
}

/// A streamed layer shares its whole source, not the features read for the current view; what
/// that read couldn't read as it is (rows left out, dates read as null or rounded) is said.
/// For a download with a limit, the layers read are held together to what the web app reads for one
/// ([`super::exports::read_for_download_after`]), `held` counting their bytes.
fn load_whole(s: &mut Session, l: &mut Layer, out: Output<'_>, held: &mut usize) -> Result<(), String> {
    if l.is_streamed() {
        let (ds, unread) = if out.limited() { super::exports::read_for_download_after(l, *held)? } else { l.load_all_counted()? };
        *held = held.saturating_add(ds.features.held_bytes());
        l.dataset = ds;
        super::whole::Unread::of(l.name.clone(), unread).say(s);
    }
    Ok(())
}

fn layer_of(input: &impl super::InputSource, p: &Value) -> Result<Layer, String> {
    let context = input.input_context();
    let s = &context;
    let id = s.layer_id(p)?;
    let l = s.map().layer(id).cloned().ok_or("no such layer")?;
    if l.is_raster() {
        return Err("this shares feature layers, not rasters".into());
    }
    Ok(l)
}

/// Where a share goes: `path`, else the named or first data store.
fn target(input: &impl super::InputSource, p: &Value, name: &str, ext: &str) -> Result<String, String> {
    let context = input.input_context();
    let s = &context;
    if let Some(path) = ps(p, "path") {
        return Ok(path.to_string());
    }
    // A data store is a folder, which the browser can't write to.
    if s.downloads_files() {
        return Err("the web app has no data stores; pass a path, and the file downloads under the name it ends in".into());
    }
    let store = match ps(p, "store") {
        Some(n) => s.project.data_stores.iter().find(|d| d.name.eq_ignore_ascii_case(n)).ok_or_else(|| format!("no data store '{n}'"))?,
        None => s.project.data_stores.first().ok_or("pass a path, or register a data store (Publish › Manage › Data Stores)")?,
    };
    usable(store)?;
    Ok(PathBuf::from(&store.path).join(format!("{}.{ext}", safe(name))).display().to_string())
}

/// Writes a share of `kind` to its path or data store and records the item the Manage commands
/// update; where files are downloaded, downloads it instead ([`download_share`]).
fn share(s: &mut Session, p: &Value, kind: &str) -> CmdResult {
    if s.downloads_files() {
        return download_share(s, p, kind);
    }
    let written = s.notice_mark();
    let ((name, bytes, source), chart_note) =
        if kind == "linkChart" { link_chart_item(s, p, Output::UNLIMITED)? } else { (share_bytes(s, kind, p)?, None) };
    let ext = KINDS.iter().find(|k| k.0 == kind).map_or("bin", |k| k.1);
    let path = target(s, p, &name, ext)?;
    #[cfg(not(target_arch = "wasm32"))]
    reject_if_upload_active_sync(&path)?;
    // A share of another kind (or an uploaded file) at that path isn't replaced.
    if let Some(other) = s.project.shared.iter().find(|i| i.path == path && i.kind != kind) {
        return Err(format!("{path} already holds the shared {} '{}'; choose another name or path", other.kind, other.name));
    }
    // Refused before the file is written when there is no room to record it.
    if !s.project.shared.iter().any(|i| i.path == path) {
        make_room(s)?;
    }
    rustgis_data::io::write_atomic(Path::new(&path), &bytes).map_err(|e| super::exports::io_error(&e, &path))?;
    s.retain_written_notices(written);
    let t = now();
    let shared = &mut s.project.shared;
    let id = match shared.iter_mut().find(|i| i.path == path) {
        Some(i) => {
            (i.kind, i.name, i.source, i.updated, i.bytes, i.this_session) = (kind.to_string(), name.clone(), source, t, bytes.len(), true);
            i.id
        }
        None => {
            let id = shared.iter().map(|i| i.id).max().unwrap_or(0).saturating_add(1);
            shared.push(SharedItem {
                id,
                kind: kind.to_string(),
                name: name.clone(),
                source,
                path: path.clone(),
                created: t,
                updated: t,
                bytes: bytes.len(),
                this_session: true,
                remote: None,
            });
            id
        }
    };
    let written = s.notice_mark();
    s.notify_written(format!("Shared {name} to {path}"));
    // After it, so the status bar, which shows the last notice, keeps saying it.
    note_label_classes(s, kind, p);
    note_export(s, kind, p, &path);
    // What a link chart's limits leave out, last of all, so the status bar shows it.
    if let Some(note) = chart_note {
        s.notify(note, false);
    }
    s.retain_written_notices(written);
    Ok(json!({"item": id, "path": path, "bytes": bytes.len()}))
}

/// [`share`] where files are downloaded. No shared item is recorded: the Manage commands
/// update an item's file in place, and a download can't be.
fn download_share(s: &mut Session, p: &Value, kind: &str) -> CmdResult {
    // Refused without a path before anything is made.
    target(s, p, "", "")?;
    super::exports::download_command(s, &format!("share.{kind}"), p, |s, out| {
        let path = out.path;
        let ((name, bytes, _), chart_note) =
            if kind == "linkChart" { link_chart_item(s, p, out)? } else { (share_bytes_within(s, kind, p, out)?, None) };
        note_label_classes(s, kind, p);
        note_export(s, kind, p, path);
        if let Some(note) = chart_note {
            s.notify(note, false);
        }
        let answer = json!({"path": path, "bytes": bytes.len()});
        let done = format!(
            "Shared {name} as the download {path}; it isn't listed under Jobs, as the web app can't update a downloaded file (share it again to replace it)"
        );
        Ok(super::exports::Made { done: Some(done), ..super::exports::Made::new(bytes, answer) })
    })
}

/// Re-shares an item in place, from its source or a new one.
fn update_item(s: &mut Session, p: &Value, kind: &str, new_source: Option<&str>) -> CmdResult {
    refuse_update(s, kind)?;
    let q = update_params(s, p, kind, new_source)?;
    share(s, &q, kind)
}

#[cfg(not(target_arch = "wasm32"))]
fn share_edit(s: &mut Session, label: &'static str, change: impl FnOnce(&mut Session) -> CmdResult) -> CmdResult {
    if s.restorable > 0 { change(s) } else { s.guarded(label, true, change) }
}

#[cfg(not(target_arch = "wasm32"))]
fn share_name(s: &Session, p: &Value, kind: &str) -> Result<String, String> {
    match kind {
        "webMap" | "geodataService" | "webScene" => Ok(shared_map(s, p)?.name.clone()),
        "webLayer" | "locator" => Ok(layer_of(s, p)?.name),
        "linkChart" => {
            let rel = ps(p, "relationship").map(str::to_string);
            let _ = link_relationships(s, rel.as_deref())?;
            Ok(rel.unwrap_or_else(|| "Relationships".into()))
        }
        k => Err(format!("unknown share '{k}'")),
    }
}

/// Resolves the registered data store selected by `p` (named `store` or first store) when no
/// explicit `path` is given, returning `(store_name, store_path)` so background landings can
/// revalidate registration before committing (#5016).
#[cfg(not(target_arch = "wasm32"))]
fn selected_store(s: &Session, p: &Value) -> Option<(String, String)> {
    if ps(p, "path").is_some() {
        return None;
    }
    let store = match ps(p, "store") {
        Some(n) => s.project.data_stores.iter().find(|d| d.name.eq_ignore_ascii_case(n))?,
        None => s.project.data_stores.first()?,
    };
    Some((store.name.clone(), store.path.clone()))
}

#[cfg(not(target_arch = "wasm32"))]
fn revalidate_store(s: &Session, expected: Option<&(String, String)>) -> Result<(), String> {
    let Some((name, path)) = expected else {
        return Ok(());
    };
    if s.project.data_stores.iter().any(|d| d.this_session && d.name.eq_ignore_ascii_case(name) && d.path == *path) {
        Ok(())
    } else {
        Err(format!("data store '{name}' was removed or changed before the operation finished"))
    }
}

/// Process-wide set of normalized destination paths (lexical and, when known, canonical parent)
/// with an active `share.upload`, guarded so concurrent uploads and shares to the same destination
/// (including `..` and symlinked folder aliases) are refused without blocking filesystem
/// resolution on the desktop window thread.
#[cfg(not(target_arch = "wasm32"))]
static ACTIVE_UPLOADS: std::sync::Mutex<Option<std::collections::HashSet<PathBuf>>> = std::sync::Mutex::new(None);

/// Canonical folder paths cached when `share.dataStore` registers a store, so background upload
/// preparation can reserve the canonical destination without probing the filesystem on the
/// desktop window thread.
#[cfg(not(target_arch = "wasm32"))]
static STORE_CANONICAL: std::sync::Mutex<Option<HashMap<String, PathBuf>>> = std::sync::Mutex::new(None);

#[cfg(not(target_arch = "wasm32"))]
fn cache_store_canonical(store_path: &str) {
    if let Ok(canon) = std::fs::canonicalize(store_path) {
        let mut guard = STORE_CANONICAL.lock().unwrap_or_else(|e| e.into_inner());
        let map = guard.get_or_insert_with(HashMap::new);
        if map.len() >= MAX_ITEMS && !map.contains_key(store_path) {
            map.clear();
        }
        map.insert(store_path.to_string(), canon);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn cached_store_canonical_key(store_path: &str, dest: &Path) -> Option<PathBuf> {
    let name = dest.file_name()?;
    let guard = STORE_CANONICAL.lock().unwrap_or_else(|e| e.into_inner());
    let canon = guard.as_ref()?.get(store_path)?;
    Some(upload_lock_key(&canon.join(name)))
}

#[cfg(not(target_arch = "wasm32"))]
fn canonical_parent_key(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?;
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let canon = std::fs::canonicalize(parent).ok()?;
    Some(upload_lock_key(&canon.join(name)))
}

#[cfg(not(target_arch = "wasm32"))]
fn upload_lock_key(path: &Path) -> PathBuf {
    use std::path::Component;
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut out = PathBuf::new();
    let mut has_root = false;
    let mut normal_depth = 0usize;
    for comp in abs.components() {
        match comp {
            Component::Prefix(p) => {
                #[cfg(windows)]
                out.push(p.as_os_str().to_string_lossy().to_lowercase());
                #[cfg(not(windows))]
                out.push(p.as_os_str());
            }
            Component::RootDir => {
                out.push(comp.as_os_str());
                has_root = true;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if normal_depth > 0 {
                    out.pop();
                    normal_depth -= 1;
                } else if !has_root {
                    out.push(comp.as_os_str());
                }
            }
            Component::Normal(c) => {
                #[cfg(windows)]
                out.push(c.to_string_lossy().to_lowercase());
                #[cfg(not(windows))]
                out.push(c);
                normal_depth += 1;
            }
        }
    }
    out
}

#[cfg(not(target_arch = "wasm32"))]
fn has_active_uploads() -> bool {
    ACTIVE_UPLOADS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|set| !set.is_empty())
}

#[cfg(not(target_arch = "wasm32"))]
fn reject_if_upload_active_sync(path: &str) -> Result<(), String> {
    if !has_active_uploads() {
        return Ok(());
    }
    reject_if_upload_active(path, canonical_parent_key(Path::new(path)))
}

#[cfg(not(target_arch = "wasm32"))]
fn reject_if_upload_active(path: &str, extra_key: Option<PathBuf>) -> Result<(), String> {
    let key = upload_lock_key(Path::new(path));
    let active = ACTIVE_UPLOADS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|set| set.contains(&key) || extra_key.as_ref().is_some_and(|k| set.contains(k)));
    if active {
        return Err(format!("{path} has an upload in progress; wait for it, or cancel it, before sharing there"));
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
struct UploadReservation(Vec<PathBuf>);

#[cfg(not(target_arch = "wasm32"))]
impl UploadReservation {
    fn reserve(path: &Path, extra_key: Option<PathBuf>, store: &str, file: &str) -> Result<Self, String> {
        let mut keys = vec![upload_lock_key(path)];
        if let Some(extra) = extra_key
            && !keys.contains(&extra)
        {
            keys.push(extra);
        }
        let mut guard = ACTIVE_UPLOADS.lock().unwrap_or_else(|e| e.into_inner());
        let set = guard.get_or_insert_with(std::collections::HashSet::new);
        if keys.iter().any(|k| set.contains(k)) {
            return Err(format!("{store} already has an upload in progress for {file}"));
        }
        for k in &keys {
            set.insert(k.clone());
        }
        Ok(Self(keys))
    }

    fn add_key(&mut self, key: PathBuf, store: &str, file: &str) -> Result<(), String> {
        if self.0.contains(&key) {
            return Ok(());
        }
        let mut guard = ACTIVE_UPLOADS.lock().unwrap_or_else(|e| e.into_inner());
        let set = guard.get_or_insert_with(std::collections::HashSet::new);
        if !set.insert(key.clone()) {
            return Err(format!("{store} already has an upload in progress for {file}"));
        }
        self.0.push(key);
        Ok(())
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for UploadReservation {
    fn drop(&mut self) {
        if !self.0.is_empty() {
            let mut guard = ACTIVE_UPLOADS.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(set) = guard.as_mut() {
                for key in self.0.drain(..) {
                    set.remove(&key);
                }
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn share_work(
    s: &Session,
    p: &Value,
    kind: &'static str,
    label: &'static str,
    expected_item: Option<(u32, f64)>,
) -> Result<super::exports::Work, String> {
    if s.downloads_files() {
        return Err("the browser downloads shares directly instead of running a background export".into());
    }
    let name_hint = share_name(s, p, kind)?;
    let ext = KINDS.iter().find(|k| k.0 == kind).map_or("bin", |k| k.1);
    let path = target(s, p, &name_hint, ext)?;
    let store_snapshot = selected_store(s, p);
    let cached_canon = store_snapshot.as_ref().and_then(|(_, sp)| cached_store_canonical_key(sp, Path::new(&path)));
    reject_if_upload_active(&path, cached_canon)?;
    if let Some(other) = s.project.shared.iter().find(|i| i.path == path && i.kind != kind) {
        return Err(format!("{path} already holds the shared {} '{}'; choose another name or path", other.kind, other.name));
    }
    if !s.project.shared.iter().any(|i| i.path == path) {
        check_shared_room(s)?;
    }
    let project = s.project.clone();
    let constructions = s.constructions.clone();
    let active_layer = s.active_layer;
    let view = s.view_size;
    let p = p.clone();
    Ok(Box::new(move || {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let mut copy = Session::new(project);
        copy.forget_said();
        copy.undo_memory.memory = None;
        copy.active_layer = active_layer;
        copy.view_size = view;
        let construction_notes = match kind {
            "webMap" | "geodataService" | "webScene" if constructions.len > 0 => {
                let m = map_of(&copy, &p)?;
                constructions.output_notes(m.layers.iter().filter(|l| shared_layer(kind, l)).map(|l| (m.instance_id(), l)))?
            }
            "webLayer" | "locator" => {
                let l = layer_of(&copy, &p)?;
                constructions.export_notes(copy.map().instance_id(), &l)?
            }
            _ => Vec::new(),
        };
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let ((name, bytes, source), chart_note) = if kind == "linkChart" {
            link_chart_item(&copy, &p, Output::UNLIMITED)?
        } else {
            let (name, bytes, source) = super::share::saying_shadows(
                &mut copy,
                match kind {
                    "webMap" => "The web map",
                    "webLayer" => "The web layer",
                    _ => "The shared item",
                },
                |s| share_bytes_inner(s, kind, &p, Output::UNLIMITED, MAX_FEATURES),
            )?;
            ((name, bytes, source), None)
        };
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let canonical_key = canonical_parent_key(Path::new(&path));
        reject_if_upload_active(&path, canonical_key.clone())?;
        let byte_len = bytes.len();
        let file = rustgis_data::io::stage_atomic(Path::new(&path), &bytes).map_err(|e| super::exports::io_error(&e, &path))?;
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let (errors, other): (Vec<_>, Vec<_>) = copy.take_said(path.clone().into()).into_iter().partition(|n| n.error);
        let diagnostics = errors.into_iter().map(|n| (n.severity, n.text)).collect();
        // Compute post-write export and label-class notices from the exported snapshot (`copy`)
        // so map/layer edits made while the background export runs cannot skew what is reported.
        note_label_classes(&mut copy, kind, &p);
        note_export(&mut copy, kind, &p, &path);
        let post_notes: Vec<_> = copy
            .take_said(path.clone().into())
            .into_iter()
            .map(|n| (n.severity, rustgis_data::loss::Note { loss: n.loss(), text: n.text, tally: None }))
            .collect();
        let control = rustgis_analysis::control::current();
        let then: super::exports::Then = Box::new(move |s, answer| {
            if let Some((expected_id, expected_created)) = expected_item
                && !s
                    .project
                    .shared
                    .iter()
                    .any(|i| i.id == expected_id && i.created.to_bits() == expected_created.to_bits() && i.kind == kind && i.path == path)
            {
                return Err(format!("shared item {expected_id} was removed or replaced before the update finished"));
            }
            revalidate_store(s, store_snapshot.as_ref())?;
            reject_if_upload_active(&path, canonical_key)?;
            if let Some(other_item) = s.project.shared.iter().find(|i| i.path == path && i.kind != kind) {
                return Err(format!(
                    "{path} already holds the shared {} '{}'; choose another name or path",
                    other_item.kind, other_item.name
                ));
            }
            if !s.project.shared.iter().any(|i| i.path == path) {
                check_shared_room(s)?;
            }
            {
                let _probe = rustgis_analysis::control::install_progress(control);
                file.commit().map_err(|e| super::exports::io_error(&e, &path))?;
            }
            let written_before = s.notice_mark();
            super::exports::say_coded(
                s,
                other.into_iter().map(|n| (n.severity, rustgis_data::loss::Note { loss: n.loss(), text: n.text, tally: None })).collect(),
            );
            for note in construction_notes {
                s.say(note);
            }
            s.retain_written_notices(written_before);
            let t = now();
            let mut recorded_id = 0u32;
            let name_for_edit = name.clone();
            let path_for_edit = path.clone();
            share_edit(s, label, |s| {
                if !s.project.shared.iter().any(|i| i.path == path_for_edit) {
                    make_room(s)?;
                }
                let shared = &mut s.project.shared;
                recorded_id = match shared.iter_mut().find(|i| i.path == path_for_edit) {
                    Some(i) => {
                        (i.kind, i.name, i.source, i.updated, i.bytes, i.this_session) =
                            (kind.to_string(), name_for_edit, source, t, byte_len, true);
                        i.id
                    }
                    None => {
                        let id = shared.iter().map(|i| i.id).max().unwrap_or(0).saturating_add(1);
                        shared.push(SharedItem {
                            id,
                            kind: kind.to_string(),
                            name: name_for_edit,
                            source,
                            path: path_for_edit,
                            created: t,
                            updated: t,
                            bytes: byte_len,
                            this_session: true,
                            remote: None,
                        });
                        id
                    }
                };
                Ok(Value::Null)
            })?;
            let written = s.notice_mark();
            s.notify_written(format!("Shared {name} to {path}"));
            super::exports::say_coded(s, post_notes);
            if let Some(note) = chart_note {
                s.notify(note, false);
            }
            s.retain_written_notices(written);
            *answer = json!({"item": recorded_id, "path": path, "bytes": byte_len});
            Ok(())
        });
        Ok(super::exports::Wrote {
            answer: Value::Null,
            notes: Default::default(),
            then: Some(then),
            written_path: None,
            download: None,
            diagnostics,
            refused_notes: Default::default(),
            owner: None,
            crs_used: Vec::new(),
            crs_converted: Vec::new(),
        })
    }))
}

#[cfg(not(target_arch = "wasm32"))]
fn web_map_work(s: &Session, p: &Value) -> Result<super::exports::Work, String> {
    share_work(s, p, "webMap", "Web Map", None)
}
#[cfg(not(target_arch = "wasm32"))]
fn web_layer_work(s: &Session, p: &Value) -> Result<super::exports::Work, String> {
    share_work(s, p, "webLayer", "Web Layer", None)
}
#[cfg(not(target_arch = "wasm32"))]
fn locator_work(s: &Session, p: &Value) -> Result<super::exports::Work, String> {
    share_work(s, p, "locator", "Locator", None)
}
#[cfg(not(target_arch = "wasm32"))]
fn geodata_work(s: &Session, p: &Value) -> Result<super::exports::Work, String> {
    share_work(s, p, "geodataService", "Geodata Service", None)
}
#[cfg(not(target_arch = "wasm32"))]
fn web_scene_work(s: &Session, p: &Value) -> Result<super::exports::Work, String> {
    share_work(s, p, "webScene", "Web Scene", None)
}
#[cfg(not(target_arch = "wasm32"))]
fn link_chart_work(s: &Session, p: &Value) -> Result<super::exports::Work, String> {
    share_work(s, p, "linkChart", "Web Link Chart", None)
}
#[cfg(not(target_arch = "wasm32"))]
fn save_web_map_work(s: &Session, p: &Value) -> Result<super::exports::Work, String> {
    refuse_update(s, "webMap")?;
    let (item_id, q) = update_item_params(s, p, "webMap", ps(p, "map"))?;
    share_work(s, &q, "webMap", "Save Web Map", Some(item_id))
}
#[cfg(not(target_arch = "wasm32"))]
fn replace_web_layer_work(s: &Session, p: &Value) -> Result<super::exports::Work, String> {
    refuse_update(s, "webLayer")?;
    let layer = super::given_layer_name(s.map(), p, "layer")?.map(str::to_string);
    let (item_id, q) = update_item_params(s, p, "webLayer", layer.as_deref())?;
    share_work(s, &q, "webLayer", "Replace Web Layer", Some(item_id))
}
#[cfg(not(target_arch = "wasm32"))]
fn save_web_scene_work(s: &Session, p: &Value) -> Result<super::exports::Work, String> {
    refuse_update(s, "webScene")?;
    let (item_id, q) = update_item_params(s, p, "webScene", ps(p, "map"))?;
    share_work(s, &q, "webScene", "Save Web Scene", Some(item_id))
}
#[cfg(not(target_arch = "wasm32"))]
fn save_web_link_chart_work(s: &Session, p: &Value) -> Result<super::exports::Work, String> {
    refuse_update(s, "linkChart")?;
    let (item_id, q) = update_item_params(s, p, "linkChart", ps(p, "relationship"))?;
    share_work(s, &q, "linkChart", "Save Web Link Chart", Some(item_id))
}

/// File created atomically with `create_new(true)` on the worker thread for `share.upload`:
/// works on every filesystem (including FAT/exFAT/SMB/FUSE mounts without hard-link support),
/// never overwrites an existing file or symbolic link, removes itself on drop if the worker fails,
/// is cancelled, or landing fails/refuses, and disarms with zero disk I/O on the window thread
/// once the `SharedItem` is recorded.
///
/// Ownership verification on drop:
/// - On Unix, records both the created file's `(dev, ino)` and its resolved parent directory's
///   `(dev, ino)`, and verifies ancestor safety (`open_guard::check`), parent `(dev, ino)`,
///   regular-file type, and file `(dev, ino)` before unlinking (skipping removal if metadata
///   cannot be read).
/// - On Windows, opens the staged file with `FILE_SHARE_READ` (allowing readers while blocking
///   external writes, deletes, and rename-overs) and retains the open handle across worker
///   completion and landing; on drop, releases the handle and verifies ancestor safety,
///   regular-file type, and post-sync `(file_size, creation_time, last_write_time)` before
///   unlinking (skipping removal if post-sync metadata could not be read so a foreign file is
///   never removed without ownership proof).
#[cfg(not(target_arch = "wasm32"))]
struct StagedUpload {
    path: Option<PathBuf>,
    #[cfg(unix)]
    id: Option<(u64, u64)>,
    #[cfg(unix)]
    parent_id: Option<(u64, u64)>,
    #[cfg(windows)]
    handle: Option<std::fs::File>,
    #[cfg(windows)]
    fingerprint: Option<(u64, u64, u64)>,
}

#[cfg(not(target_arch = "wasm32"))]
impl StagedUpload {
    fn create(dest: &Path, store: &str, file: &str) -> Result<(Self, std::fs::File), String> {
        rustgis_data::open_guard::check(dest).map_err(|e| super::exports::io_error(&e, dest.display()))?;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_SHARE_READ: u32 = 0x1;
            // Allow concurrent reads while preventing external writes, deletes, or rename-overs.
            opts.share_mode(FILE_SHARE_READ);
        }
        match opts.open(dest) {
            Ok(f) => {
                #[cfg(unix)]
                let (id, parent_id) = {
                    use std::os::unix::fs::MetadataExt;
                    let id = f.metadata().ok().map(|m| (m.dev(), m.ino()));
                    // Follow store-folder symlinks (`share.dataStore` accepts symlinked folders).
                    let parent_id = dest.parent().and_then(|p| std::fs::metadata(p).ok()).map(|m| (m.dev(), m.ino()));
                    (id, parent_id)
                };
                Ok((
                    Self {
                        path: Some(dest.to_path_buf()),
                        #[cfg(unix)]
                        id,
                        #[cfg(unix)]
                        parent_id,
                        #[cfg(windows)]
                        handle: None,
                        #[cfg(windows)]
                        fingerprint: None,
                    },
                    f,
                ))
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(format!("{store} already has a file named {file}")),
            Err(e) => Err(super::exports::io_error(&e, dest.display())),
        }
    }

    /// Captures final post-write metadata and retains the `FILE_SHARE_READ` handle on Windows
    /// (blocking external writes, deletes, and rename-overs) until [`Self::disarm`] or [`Drop`].
    fn seal(&mut self, file: std::fs::File) {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            self.fingerprint = file.metadata().ok().map(|m| (m.file_size(), m.creation_time(), m.last_write_time()));
            self.handle = Some(file);
        }
        #[cfg(not(windows))]
        drop(file);
    }

    /// Keeps the uploaded file once delivery succeeds, with zero disk I/O on the UI thread.
    fn disarm(mut self) {
        self.path = None;
        #[cfg(windows)]
        drop(self.handle.take());
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for StagedUpload {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            #[cfg(windows)]
            drop(self.handle.take());
            if rustgis_data::open_guard::check(&path).is_err() {
                return;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let (Some(expected), Some(expected_parent)) = (self.id, self.parent_id) else {
                    return;
                };
                if !path
                    .parent()
                    .and_then(|p| std::fs::metadata(p).ok())
                    .is_some_and(|m| m.is_dir() && (m.dev(), m.ino()) == expected_parent)
                {
                    return;
                }
                if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_file() && (m.dev(), m.ino()) == expected) {
                    return;
                }
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                let Some(expected) = self.fingerprint else {
                    return;
                };
                if !std::fs::symlink_metadata(&path)
                    .is_ok_and(|m| m.file_type().is_file() && (m.file_size(), m.creation_time(), m.last_write_time()) == expected)
                {
                    return;
                }
            }
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn upload_work(s: &Session, p: &Value) -> Result<super::exports::Work, String> {
    let UploadTarget { dest, store, store_path } = upload_target(&s.input_context(), p)?;
    let cached_canon = cached_store_canonical_key(&store_path, &dest);
    let store_snapshot = (store.clone(), store_path);
    let src = ps(p, "path").ok_or("path is required")?.to_string();
    let file = dest.file_name().ok_or("path must name a file")?.to_string_lossy().into_owned();
    check_shared_room(s)?;
    let mut reservation = UploadReservation::reserve(&dest, cached_canon, &store, &file)?;
    Ok(Box::new(move || {
        use std::io::{Read, Write};
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        if let Some(canon_key) = canonical_parent_key(&dest) {
            reservation.add_key(canon_key, &store, &file)?;
        }
        let from = rustgis_data::provenance::open(&src).map_err(|e| rustgis_data::DataError::Io(e).with_context(&src))?;
        let len = from.metadata().map_err(|e| rustgis_data::DataError::Io(e).with_context(&src))?.len();
        if len > MAX_UPLOAD {
            return Err(format!("{src}: uploads are at most {} MB", MAX_UPLOAD >> 20));
        }
        rustgis_data::progress::begin(usize::try_from(len).unwrap_or(usize::MAX));
        let mut from = Read::take(from, MAX_UPLOAD + 1);
        let (mut staged, mut to) = StagedUpload::create(&dest, &store, &file)?;
        let copied = (|| -> Result<u64, String> {
            let mut buf = [0u8; 64 * 1024];
            let mut bytes = 0u64;
            loop {
                rustgis_data::progress::check().map_err(|e| e.to_string())?;
                match from.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        bytes = bytes.saturating_add(n as u64);
                        if bytes > MAX_UPLOAD {
                            return Err(format!("{src}: uploads are at most {} MB", MAX_UPLOAD >> 20));
                        }
                        to.write_all(&buf[..n]).map_err(|e| {
                            super::exports::data_error(&rustgis_data::DataError::Io(e), format!("copying {src} to {}", dest.display()))
                        })?;
                        rustgis_data::progress::step(n).map_err(|e| e.to_string())?;
                    }
                    Err(e) => {
                        return Err(super::exports::data_error(
                            &rustgis_data::DataError::Io(e),
                            format!("copying {src} to {}", dest.display()),
                        ));
                    }
                }
            }
            to.sync_all().map_err(|e| super::exports::io_error(&e, dest.display()))?;
            Ok(bytes)
        })();
        staged.seal(to);
        let bytes = copied?;
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let path = dest.display().to_string();
        let control = rustgis_analysis::control::current();
        let then: super::exports::Then = Box::new(move |s, answer| {
            let _reservation = reservation;
            {
                let _probe = rustgis_analysis::control::install_progress(control);
                rustgis_data::progress::check().map_err(|e| e.to_string())?;
            }
            revalidate_store(s, Some(&store_snapshot))?;
            let t = now();
            let mut recorded_id = 0u32;
            let path_for_edit = path.clone();
            check_shared_room(s)?;
            share_edit(s, "Upload File", |s| {
                make_room(s)?;
                recorded_id = s.project.shared.iter().map(|i| i.id).max().unwrap_or(0).saturating_add(1);
                s.project.shared.push(SharedItem {
                    id: recorded_id,
                    kind: "file".into(),
                    name: file,
                    source: src,
                    path: path_for_edit,
                    created: t,
                    updated: t,
                    bytes: bytes as usize,
                    this_session: true,
                    remote: None,
                });
                Ok(Value::Null)
            })?;
            staged.disarm();
            *answer = json!({"item": recorded_id, "path": path, "bytes": bytes});
            Ok(())
        });
        Ok(super::exports::Wrote {
            answer: Value::Null,
            notes: Default::default(),
            then: Some(then),
            written_path: None,
            download: None,
            diagnostics: Vec::new(),
            refused_notes: Default::default(),
            owner: None,
            crs_used: Vec::new(),
            crs_converted: Vec::new(),
        })
    }))
}

/// Refuses, where files are downloaded, updating a shared item of `kind`: its file stays where
/// it was written, which the browser can't write to.
fn refuse_update(s: &Session, kind: &str) -> Result<(), String> {
    if !s.downloads_files() {
        return Ok(());
    }
    Err(format!("the web app can't update a shared file in place; run share.{kind} with a path, which downloads it again"))
}

/// `share.removeItem`: takes a shared item out of the project's list, leaving what it made.
fn remove_item(s: &mut Session, p: &Value) -> CmdResult {
    let v = p.get("item").ok_or("item: name the shared item's id")?;
    let n = v.as_u64().or_else(|| v.as_str().and_then(|t| t.trim().parse().ok())).ok_or("item must be a shared item's id")?;
    let at = s.project.shared.iter().position(|i| u64::from(i.id) == n).ok_or_else(|| format!("no shared item {n}"))?;
    let item = s.project.shared.remove(at);
    if item.remote.is_some() {
        s.project.removed_shared.push(item.clone());
    }
    Ok(json!({"removed": item.id, "name": item.name, "kind": item.kind, "server": item.remote.as_ref().map(|r| r.server.clone())}))
}

/// `share.dataStore`: registers or removes a folder shares are written to, or lists them.
/// Registering is refused where files are downloaded.
fn data_store(s: &mut Session, p: &Value) -> CmdResult {
    if let Some(n) = ps(p, "remove") {
        let before = s.project.data_stores.len();
        s.project.data_stores.retain(|d| !d.name.eq_ignore_ascii_case(n));
        if s.project.data_stores.len() == before {
            return Err(format!("no data store '{n}'"));
        }
    } else if let Some(path) = ps(p, "path") {
        if s.downloads_files() {
            return Err(format!(
                "{path}: the web app can't write to a folder, so it keeps no data stores; share with a path, and the file downloads under the name it ends in"
            ));
        }
        if !Path::new(path).is_dir() {
            return Err(format!("{path} isn't a folder"));
        }
        let name: String = ps(p, "name")
            .map(str::to_string)
            .unwrap_or_else(|| Path::new(path).file_name().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned()))
            .chars()
            .take(200)
            .collect();
        // Registering again a store that came with an opened project confirms it.
        s.project.data_stores.retain(|d| d.this_session || !d.name.eq_ignore_ascii_case(&name));
        if s.project.data_stores.iter().any(|d| d.name.eq_ignore_ascii_case(&name)) {
            return Err(format!("a data store is already called '{name}'"));
        }
        if s.project.data_stores.len() >= MAX_ITEMS {
            return Err("too many data stores".into());
        }
        #[cfg(not(target_arch = "wasm32"))]
        cache_store_canonical(path);
        s.project.data_stores.push(DataStore { name, path: path.to_string(), this_session: true });
    }
    Ok(json!({"stores": s.project.data_stores}))
}

struct UploadTarget {
    dest: PathBuf,
    store: String,
    #[cfg(not(target_arch = "wasm32"))]
    store_path: String,
}

/// Resolves the same destination for approval and the upload itself.
fn upload_target(input: &super::InputContext<'_>, p: &Value) -> Result<UploadTarget, String> {
    if input.downloads_files() {
        return Err("the web app can't copy files into a folder; upload files to a data store in the desktop app".into());
    }
    let src = ps(p, "path").ok_or("path is required")?;
    let file = Path::new(src).file_name().ok_or("path must name a file")?;
    let store = match ps(p, "store") {
        Some(n) => {
            input.project.data_stores.iter().find(|d| d.name.eq_ignore_ascii_case(n)).ok_or_else(|| format!("no data store '{n}'"))?
        }
        None => input.project.data_stores.first().ok_or("register a data store first (Publish › Manage › Data Stores)")?,
    };
    usable(store)?;
    Ok(UploadTarget {
        dest: Path::new(&store.path).join(file.to_string_lossy().as_ref()),
        store: store.name.clone(),
        #[cfg(not(target_arch = "wasm32"))]
        store_path: store.path.clone(),
    })
}

fn upload_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let UploadTarget { dest, store: name, .. } = upload_target(input, p)?;
    let mut inputs = super::Inputs::layers(std::iter::empty());
    inputs.review_places.push(dest.display().to_string());
    inputs.state = json!({"path": dest, "store": name});
    let src = ps(p, "path").ok_or("path is required")?;
    inputs.file_places = Some(vec![src.into(), dest]);
    Ok(inputs)
}

/// `share.upload`: copies a file into a data store, never over a file there.
fn upload(s: &mut Session, p: &Value) -> CmdResult {
    let target = upload_target(&s.input_context(), p)?;
    let (dest, store) = (target.dest, target.store);
    let src = ps(p, "path").ok_or("path is required")?;
    let file = dest.file_name().ok_or("path must name a file")?.to_string_lossy().into_owned();
    #[cfg(not(target_arch = "wasm32"))]
    let _reservation = {
        let extra = cached_store_canonical_key(&target.store_path, &dest)
            .or_else(|| has_active_uploads().then(|| canonical_parent_key(&dest)).flatten());
        UploadReservation::reserve(&dest, extra, &store, &file)?
    };
    rustgis_data::open_guard::check(&dest).map_err(|e| super::exports::io_error(&e, dest.display()))?;
    // A file of that name in the store (another upload, or a share) is never overwritten.
    if dest.exists() {
        return Err(format!("{store} already has a file named {file}"));
    }
    make_room(s)?;
    // create_new is the real guard (the check above only gives a clearer message): the file is
    // created new, never through an existing file or link. A copy that fails part way is removed,
    // so a retry can write it.
    let from = rustgis_data::provenance::open(src).map_err(|e| rustgis_data::DataError::Io(e).with_context(src))?;
    if !from.metadata().is_ok_and(|m| m.len() <= MAX_UPLOAD) {
        return Err(format!("{src}: uploads are at most {} MB", MAX_UPLOAD >> 20));
    }
    let mut from = std::io::Read::take(from, MAX_UPLOAD + 1);
    let mut to =
        std::fs::OpenOptions::new().write(true).create_new(true).open(&dest).map_err(|e| super::exports::io_error(&e, dest.display()))?;
    let bytes = match std::io::copy(&mut from, &mut to) {
        Ok(n) if n <= MAX_UPLOAD => n,
        Ok(_) => {
            drop(to);
            let _ = std::fs::remove_file(&dest);
            return Err(format!("{src}: uploads are at most {} MB", MAX_UPLOAD >> 20));
        }
        Err(e) => {
            drop(to);
            let _ = std::fs::remove_file(&dest);
            return Err(super::exports::data_error(&rustgis_data::DataError::Io(e), format!("copying {src} to {}", dest.display())));
        }
    };
    let t = now();
    let id = s.project.shared.iter().map(|i| i.id).max().unwrap_or(0).saturating_add(1);
    let path = dest.display().to_string();
    s.project.shared.push(SharedItem {
        id,
        kind: "file".into(),
        name: file,
        source: src.to_string(),
        path: path.clone(),
        created: t,
        updated: t,
        bytes: bytes as usize,
        this_session: true,
        remote: None,
    });
    Ok(json!({"item": id, "path": path, "bytes": bytes}))
}

fn html_escape(t: &str) -> String {
    t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// JSON for embedding in a `<script>`: `</` can't close the script.
fn script_json(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_default().replace("</", "<\\/").replace("<!--", "<\\!--")
}

/// `values` written to `page` as a script's array, as [`script_json`] writes one, a value at a
/// time, so a page held to a limit stops there.
fn write_script_array(page: &mut dyn std::io::Write, values: impl Iterator<Item = Value>) -> std::io::Result<()> {
    page.write_all(b"[")?;
    for (i, value) in values.enumerate() {
        if i > 0 {
            page.write_all(b",")?;
        }
        page.write_all(script_json(&value).as_bytes())?;
    }
    page.write_all(b"]")
}

fn css(c: Rgba) -> String {
    format!("rgba({},{},{},{:.3})", c.r(), c.g(), c.b(), f64::from(c.a()) / 255.0)
}

/// A layer's visible features as GeoJSON, each with its drawn style: in longitude/latitude,
/// whatever system the layer holds its coordinates in. One with a place that can't be given there
/// is left out, counted in `unplaced`; visible features past `budget` are counted in `limited`.
fn styled_features(
    l: &Layer,
    budget: &mut usize,
    unplaced: &mut Unplaced,
    limited: &mut usize,
    mut each: impl FnMut(Value) -> Result<(), String>,
) -> Result<(), String> {
    let rows = l.visible_rows();
    // Visible features with a geometry from `from` on: the ones the limit leaves out. Features past
    // the limit are never converted, so one that couldn't be placed is counted here too: it is left
    // out of the page either way. Looks at Cancel as it counts (#2922).
    let left_out = |from: usize, already_stepped: bool| -> Result<usize, String> {
        let mut count = 0usize;
        for (i, ft) in l.dataset.features.rows().enumerate().skip(from) {
            if !(already_stepped && i == from) {
                rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
            }
            if rows.get(i) == Some(&true) && ft.has_geometry() {
                count += 1;
            }
        }
        Ok(count)
    };
    // A layer that can't be given in longitude/latitude fails the page, budget left or not.
    let to = l.dataset.lonlat_conversion().map_err(|e| format!("{}: {e}", l.name))?;
    if *budget == 0 {
        *limited = limited.saturating_add(left_out(0, false)?);
        return Ok(());
    }
    let opacity = 1.0 - f64::from(l.transparency.clamp(0.0, 100.0)) / 100.0;
    // Its symbol by expression (no map scale: the page zooms on its own).
    let styler = l.styler(None);
    // Use the same property names as the web layer's GeoJSON and collection items.
    let names = rustgis_data::io::geojson_names(&l.dataset.fields);
    for (row, ft) in l.dataset.features.rows().enumerate() {
        rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
        if *budget == 0 {
            *limited = limited.saturating_add(left_out(row, true)?);
            break;
        }
        if rows.get(row) != Some(&true) {
            continue;
        }
        let Some(g) = ft.geometry() else { continue };
        let Ok(g) = rustgis_data::Dataset::geometry_to_lonlat_by(&to, &g) else {
            unplaced.add(&l.name, 1);
            continue;
        };
        let sym = styler.symbol(row);
        let props: serde_json::Map<String, Value> =
            names.iter().enumerate().map(|(i, name)| (name.to_string(), json!(l.dataset.value(row, i).to_string()))).collect();
        each(json!({
            "type": "Feature",
            "geometry": rustgis_data::io::geometry_to_geojson(&g),
            "properties": props,
            "style": {"fill": css(sym.fill), "stroke": css(sym.stroke), "width": sym.stroke_width, "size": sym.size, "opacity": opacity},
        }))?;
        *budget -= 1;
    }
    Ok(())
}

/// A self-contained web map page: the map's layers (rasters as images) drawn on a canvas in Web
/// Mercator, with pan, zoom, a layer list and pop-ups. No libraries or server. Its layers are
/// written to `page` as they are made, so a page held to a limit stops there.
/// Visible features past the page's feature limit are counted in `limited`.
fn write_web_map(
    page: &mut dyn std::io::Write,
    m: &Map,
    title: &str,
    unplaced: &mut Unplaced,
    limited: &mut usize,
    feature_limit: usize,
    renames: &mut rustgis_data::io::FieldRenames,
) -> Result<(), String> {
    let failed = |e: std::io::Error| e.to_string();
    let mut budget = feature_limit;
    let mut pictures = 0usize;
    let mut separator = "";
    write!(
        page,
        r#"<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>{title}</title>
<style>html,body{{margin:0;height:100%;overflow:hidden;font-family:system-ui,sans-serif}}canvas{{display:block;touch-action:none}}
#zoom{{position:fixed;left:10px;bottom:10px;display:flex;flex-direction:column;gap:6px}}#zoom button{{width:40px;height:40px;font-size:22px;border:0;border-radius:6px;background:#fffe;box-shadow:0 1px 4px #0003;cursor:pointer}}
#panel{{position:fixed;top:8px;right:8px;background:#fffe;border-radius:6px;padding:6px 10px;font-size:13px;max-height:60vh;overflow:auto;box-shadow:0 1px 4px #0003}}
#pop{{position:fixed;display:none;background:#fff;border-radius:6px;padding:6px 8px;font-size:12px;box-shadow:0 1px 6px #0004;max-width:320px;max-height:40vh;overflow:auto}}
h1{{position:fixed;left:10px;top:4px;margin:0;font-size:16px;background:#fffc;padding:2px 8px;border-radius:4px}}</style></head>
<body><h1>{title}</h1><canvas id="c"></canvas><div id="zoom"><button type="button" id="in" title="Zoom in" aria-label="Zoom in">+</button><button type="button" id="out" title="Zoom out" aria-label="Zoom out">−</button></div><div id="panel"></div><div id="pop"></div><script>
const L=["#,
        title = html_escape(title)
    )
    .map_err(failed)?;
    let total_rows: usize = m.layers.iter().filter(|l| l.visible && !l.is_raster()).map(|l| l.dataset.features.len()).sum();
    rustgis_data::progress::begin(total_rows);
    // Bottom-most first, as drawn.
    for l in m.layers.iter().rev().filter(|l| l.visible) {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        if l.is_raster() {
            let e = l.extent();
            if e.is_empty() {
                continue;
            }
            let mut only = Map::new("raster");
            only.basemap = rustgis_map::Basemap::Blank;
            only.graticule = false;
            // Of its own colours: a blend would mix them with the blank map's white.
            let mut own = l.clone();
            own.blend = rustgis_map::effects::Blend::Normal;
            only.layers = vec![own];
            let (a, b) = (
                rustgis_geom::lonlat_to_merc(Coord::new(e.min_x, e.min_y.max(-85.0))),
                rustgis_geom::lonlat_to_merc(Coord::new(e.max_x, e.max_y.min(85.0))),
            );
            let (w, h) = ((b.x - a.x).abs(), (b.y - a.y).abs());
            let px = 1600.0f64;
            let (vw, vh) = if w >= h { (px, (px * h / w.max(1e-9)).max(1.0)) } else { ((px * w / h.max(1e-9)).max(1.0), px) };
            let camera =
                rustgis_map::Camera { center: Coord::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0), res: w / vw, bearing: 0.0, pitch: 0.0 };
            let view = rustgis_render::View { width: vw, height: vh, pixels_per_point: 1.0, camera, sky: false };
            let png = rustgis_render::render_png(&mut only, &view)?;
            pictures += png.len();
            if pictures > MAX_PAGE_PICTURES {
                return Err("the map's rasters would make the page too large; hide some of them".into());
            }
            let layer =
                json!({"name": l.name, "image": base64::engine::general_purpose::STANDARD.encode(png), "bounds": [a.x, a.y, b.x, b.y]});
            write!(page, "{separator}{}", script_json(&layer)).map_err(failed)?;
        } else {
            // A feature at a time, its members in the order a whole layer's value has them.
            write!(page, r#"{separator}{{"features":["#).map_err(failed)?;
            let mut between = "";
            styled_features(l, &mut budget, unplaced, limited, |feature| {
                write!(page, "{between}{}", script_json(&feature)).map_err(failed)?;
                between = ",";
                Ok(())
            })?;
            if !between.is_empty() {
                renames.add_geojson(&l.dataset);
            }
            write!(page, r#"],"name":{}}}"#, script_json(&json!(l.name))).map_err(failed)?;
        }
        separator = ",";
    }
    let c = m.center_lonlat();
    let bg = css(m.palette().0);
    write!(
        page,
        r#"];const R=6378137,cv=document.getElementById('c'),g=cv.getContext('2d');
const merc=(lon,lat)=>{{lat=Math.max(-85,Math.min(85,lat));return [R*lon*Math.PI/180,R*Math.log(Math.tan(Math.PI/4+lat*Math.PI/360))]}};
let [cx,cy]=merc({lon},{lat}),res={res};const on=L.map(()=>true);const imgs=L.map(l=>{{if(!l.image)return null;const i=new Image();i.onload=draw;i.src='data:image/png;base64,'+l.image;return i}});
const esc=s=>String(s).replace(/&/g,'&amp;').replace(/</g,'&lt;');const P=document.getElementById('panel');L.slice().reverse().forEach((l,ri)=>{{const k=L.length-1-ri;const d=document.createElement('label');d.style.display='block';d.innerHTML='<input type=checkbox checked> '+esc(l.name);d.firstChild.onchange=e=>{{on[k]=e.target.checked;draw()}};P.appendChild(d)}});
const sx=x=>(x-cx)/res+cv.width/2,sy=y=>(cy-y)/res+cv.height/2;
function path(ring){{ring.forEach((p,i)=>{{const [x,y]=merc(p[0],p[1]);i?g.lineTo(sx(x),sy(y)):g.moveTo(sx(x),sy(y))}})}}
function geom(G,st){{const t=G.type,c=G.coordinates;g.globalAlpha=st.opacity;g.fillStyle=st.fill;g.strokeStyle=st.stroke;g.lineWidth=st.width;
if(t==='Polygon'||t==='MultiPolygon'){{g.beginPath();(t==='Polygon'?[c]:c).forEach(p=>p.forEach(r=>{{path(r);g.closePath()}}));g.fill('evenodd');if(st.width>0)g.stroke()}}
else if(t==='LineString'||t==='MultiLineString'){{g.beginPath();(t==='LineString'?[c]:c).forEach(path);g.strokeStyle=st.fill;g.lineWidth=Math.max(1,st.width||1.5);g.stroke()}}
else if(t==='Point'||t==='MultiPoint'){{(t==='Point'?[c]:c).forEach(p=>{{const [x,y]=merc(p[0],p[1]);g.beginPath();g.arc(sx(x),sy(y),Math.max(2,st.size/2),0,7);g.fill();if(st.width>0)g.stroke()}})}}}}
function draw(){{cv.width=innerWidth;cv.height=innerHeight;g.fillStyle='{bg}';g.fillRect(0,0,cv.width,cv.height);
L.forEach((l,k)=>{{if(!on[k])return;if(l.image){{const i=imgs[k];if(i&&i.complete){{const b=l.bounds;g.globalAlpha=1;g.drawImage(i,sx(b[0]),sy(b[3]),(b[2]-b[0])/res,(b[3]-b[1])/res)}}return}}l.features.forEach(f=>geom(f.geometry,f.style))}});g.globalAlpha=1}}
function zoom(k,x,y){{const mx=(x-cv.width/2)*res+cx,my=cy-(y-cv.height/2)*res;res*=k;cx=mx-(x-cv.width/2)*res;cy=my+(y-cv.height/2)*res;draw()}}
// The pointers down on the map, and where a press that may still be a click or tap began.
const at=new Map();let tap=null;
const mid=()=>{{const [a,b]=[...at.values()];return [(a[0]+b[0])/2,(a[1]+b[1])/2,Math.hypot(a[0]-b[0],a[1]-b[1])]}};
cv.onpointerdown=e=>{{if(e.button)return;cv.setPointerCapture(e.pointerId);at.set(e.pointerId,[e.clientX,e.clientY]);tap=at.size===1?[e.clientX,e.clientY]:null}};
cv.onpointermove=e=>{{if(!at.has(e.pointerId))return;const old=at.size>1?mid():at.get(e.pointerId);at.set(e.pointerId,[e.clientX,e.clientY]);const now=at.size>1?mid():at.get(e.pointerId);
if(tap&&Math.hypot(e.clientX-tap[0],e.clientY-tap[1])>(e.pointerType==='mouse'?2:8))tap=null;
cx-=(now[0]-old[0])*res;cy+=(now[1]-old[1])*res;if(old[2]&&now[2])zoom(old[2]/now[2],now[0],now[1]);else draw()}};
cv.onpointerup=e=>{{if(at.delete(e.pointerId)&&tap)pick(e);tap=null}};
cv.onpointercancel=e=>{{at.delete(e.pointerId);tap=null}};
cv.onwheel=e=>{{e.preventDefault();zoom(e.deltaY<0?0.8:1.25,e.clientX,e.clientY)}};
document.getElementById('in').onclick=()=>zoom(0.8,cv.width/2,cv.height/2);
document.getElementById('out').onclick=()=>zoom(1.25,cv.width/2,cv.height/2);
function inside(pt,r){{let c=false;for(let i=0,j=r.length-1;i<r.length;j=i++){{const a=merc(...r[i]),b=merc(...r[j]);if((a[1]>pt[1])!==(b[1]>pt[1])&&pt[0]<(b[0]-a[0])*(pt[1]-a[1])/(b[1]-a[1])+a[0])c=!c}}return c}}
// A geometry's rings, lines or points, as lists of positions.
const parts=G=>{{const t=G.type,c=G.coordinates;return t==='Point'?[[c]]:t==='MultiPoint'||t==='LineString'?[c]:t==='MultiPolygon'?c.flat():c}};
// A feature's box in Mercator [west, south, east, north], kept from its first use. Flat loops: a walk by recursion took 30 times as long.
function box(f){{if(!f.box){{let w=Infinity,s=Infinity,e=-Infinity,n=-Infinity;for(const part of parts(f.geometry))for(const p of part){{w=Math.min(w,p[0]);e=Math.max(e,p[0]);s=Math.min(s,p[1]);n=Math.max(n,p[1])}}
f.box=[...merc(w,s),...merc(e,n)]}}return f.box}}
// How far in pixels `pt` is from a feature as drawn: 0 inside a polygon (not in its holes), Infinity past the reach of a click.
function away(pt,f){{const t=f.geometry.type,area=t.endsWith('Polygon'),line=t.endsWith('LineString'),reach=area?0:Math.max(8,(line?f.style.width:f.style.size)/2),b=box(f),m=reach*res;
if(pt[0]<b[0]-m||pt[1]<b[1]-m||pt[0]>b[2]+m||pt[1]>b[3]+m)return Infinity;
if(area)return parts(f.geometry).filter(r=>inside(pt,r)).length%2?0:Infinity;
let d=Infinity;for(const part of parts(f.geometry)){{let a=null;for(const p of part){{const q=merc(p[0],p[1]),b=[(q[0]-pt[0])/res,(q[1]-pt[1])/res];if(!line)d=Math.min(d,Math.hypot(...b));
else if(a){{const u=b[0]-a[0],v=b[1]-a[1],n=u*u+v*v;if(n){{const k=Math.max(0,Math.min(1,-(a[0]*u+a[1]*v)/n));d=Math.min(d,Math.hypot(a[0]+k*u,a[1]+k*v))}}}}a=b}}}}
return d<reach?d:Infinity}}
// The top layer with a feature in reach answers: its nearest one, or the last drawn of several as near.
function pick(e){{const pt=[(e.clientX-cv.width/2)*res+cx,cy-(e.clientY-cv.height/2)*res],pop=document.getElementById('pop');
for(let k=L.length-1;k>=0;k--){{if(!on[k]||!L[k].features)continue;let f=null,best=Infinity;for(const o of L[k].features){{const d=away(pt,o);if(d<Infinity&&d<=best+1e-6){{f=o;best=d}}}}
if(f){{pop.innerHTML='<b>'+esc(L[k].name)+'</b><br>'+Object.entries(f.properties).map(([a,b])=>esc(a)+': '+esc(b)).join('<br>');pop.style.left=e.clientX+8+'px';pop.style.top=e.clientY+8+'px';pop.style.display='block';return}}}}pop.style.display='none'}}
onresize=draw;draw();
</script></body></html>
"#,
        lon = if c.x.is_finite() { c.x } else { 0.0 },
        lat = if c.y.is_finite() { c.y } else { 0.0 },
        res = if m.camera.res.is_finite() && m.camera.res > 0.0 { m.camera.res } else { 40_000.0 },
        bg = bg
    )
    .map_err(failed)
}

/// Says, when a shared web map, web layer or OGC API Features item has layers that lost Z or M
/// values on import, or whose positions are approximate or aren't longitude/latitude, what
/// `target` lacks: one notice per kind, counting them ([`rustgis_data::export_notes`]); and the
/// stacked strokes a web style, layer, map or scene leaves out ([`note_strokes`]). Run once the item
/// is made, as [`note_label_classes`] is.
pub(crate) fn note_export(s: &mut Session, kind: &str, p: &Value, target: &str) {
    // Shared items are GeoJSON, longitude/latitude.
    let notes = match kind {
        "webLayer" => s
            .layer_id(p)
            .ok()
            .and_then(|id| s.map().layer(id))
            .map(|l| {
                rustgis_data::export_notes_holding(
                    [(&l.dataset, l.extent())],
                    target,
                    rustgis_data::raster::Crs::LonLat,
                    rustgis_data::ZmHeld::Heights,
                )
            })
            .unwrap_or_default(),
        "webMap" | "geodataService" => map_of(s, p)
            .ok()
            .map(|m| {
                let shared = |l: &&Layer| if kind == "webMap" { l.visible } else { !l.is_raster() && !l.graphics };
                // The collections of a service are GeoJSON, with their heights; a web map draws its
                // features in x and y, and holds no more of them.
                let held = if kind == "webMap" { rustgis_data::ZmHeld::Neither } else { rustgis_data::ZmHeld::Heights };
                // A service holds the project's tables too.
                let tables = if kind == "geodataService" { s.project.tables.as_slice() } else { &[] };
                let layers = m.layers.iter().filter(shared).map(|l| (&l.dataset, l.extent()));
                rustgis_data::export_notes_holding(
                    layers.chain(tables.iter().map(|t| (&t.dataset, t.dataset.lonlat_extent()))),
                    target,
                    rustgis_data::raster::Crs::LonLat,
                    held,
                )
            })
            .unwrap_or_default(),
        _ => Default::default(),
    };
    for note in notes {
        s.say(note);
    }
    note_strokes(s, kind, p);
}

/// Says which line layers of a web style, layer, map or scene (`kind`) have stacked strokes, their
/// own or a class's: it draws each line as one stroke, in its symbol's colour.
fn note_strokes(s: &mut Session, kind: &str, p: &Value) {
    let item = match kind {
        "webStyle" => "web style",
        "webLayer" => "web layer",
        "webMap" => "web map",
        "webScene" => "web scene",
        _ => return,
    };
    let stacked = |l: &&Layer| l.geometry_type() == GeometryType::Polyline && l.has_strokes();
    let names: Vec<String> = if matches!(kind, "webMap" | "webScene") {
        let map = map_of(s, p).ok();
        let layers = map.iter().flat_map(|m| &m.layers);
        layers.filter(|l| shared_layer(kind, l)).filter(stacked).map(|l| l.name.clone()).collect()
    } else {
        s.layer_id(p).ok().and_then(|id| s.map().layer(id)).filter(stacked).map(|l| l.name.clone()).into_iter().collect()
    };
    if names.is_empty() {
        return;
    }
    use crate::notice_text::NoticeText;
    let layers = NoticeText::list_capped(names.into_iter().map(Into::into).collect());
    let text = NoticeText::format(
        "{layers}: stacked strokes aren't in the {item}, which draws each line as one stroke in its symbol's colour",
        [("layers", layers), ("item", NoticeText::term(item))],
    );
    s.notify_loss(rustgis_data::loss::LossCode::ApproximatedStyle, text);
}

/// Says what a web layer or style (`kind`) leaves out of the labels: it labels every feature with
/// the Default class's field and text symbol, since no SQL clause has a MapLibre filter written
/// for it, and has no labels when Default is hidden (though the layer's labels are on). Run once
/// the share is made, so its own notice comes after the one saying it's made.
pub(crate) fn note_label_classes(s: &mut Session, kind: &str, p: &Value) {
    if !matches!(kind, "webLayer" | "webStyle") {
        return;
    }
    // Unique Values by expression: the style draws every feature with the other values' symbol.
    let classes = s.layer_id(p).ok().and_then(|id| s.map().layer(id)).filter(|l| l.renderer.expression().is_some()).map(|l| {
        let which = match &l.renderer {
            Renderer::Unique { other, .. } if other.draws(l.geometry_type()) => "its other values'",
            _ => "its first class's",
        };
        format!("{}'s style draws every feature with one symbol ({which}): its classes by expression aren't in it.", l.name)
    });
    if let Some(text) = classes {
        s.notify(text, false);
    }
    // A size mapping has no MapLibre equivalent written for it: its points keep their classes'
    // sizes. A line layer's widths are written growing in a straight line (#3684): grown by area
    // on the map, that is an approximation.
    let mut widths = None;
    let sized = s.layer_id(p).ok().and_then(|id| s.map().layer(id)).and_then(|l| {
        let by = l.size_by.as_ref().filter(|_| rustgis_map::symbol_by::SizeBy::applies_to(l))?;
        if !rustgis_map::symbol_by::SizeBy::sets_widths(l) {
            return Some(format!("{}'s style draws its points at their classes' sizes: their sizes by {} aren't in it.", l.name, by.field));
        }
        // Only where the style draws them: a field the layer lacks draws no widths in either.
        l.dataset.field_index(&by.field)?;
        if width_expression(l) {
            widths = Some(format!(
                "{}'s style draws its lines at their symbol's width: on the map its Width expression sets them, over their widths by {}, and neither is in the style.",
                l.name, by.field
            ));
        } else if by.scaling != rustgis_map::symbol_by::SizeScaling::Radius && by.max > by.min {
            widths = Some(format!(
                "{}'s style draws its lines growing in a straight line from {} to {} points: their widths by {} grow by area on the map.",
                l.name, by.min_size, by.max_size, by.field
            ));
        }
        None
    });
    if let Some(text) = sized {
        s.notify(text, false);
    }
    if let Some(text) = widths {
        s.notify_loss(rustgis_data::loss::LossCode::ApproximatedStyle, text.into());
    }
    let Some(l) = s.layer_id(p).ok().and_then(|id| s.map().layer(id)).filter(|l| l.labels.enabled) else { return };
    let n = l.labels.classes.len().min(MAX_LABEL_CLASSES);
    let clause = l.labels.default.where_.as_deref().is_some_and(|w| !w.trim().is_empty());
    // A Default class without a field has no labels in the style: by a text expression alone, or
    // by nothing.
    let no_field = l.labels.default.field.is_empty();
    let text = if !l.labels.default.visible {
        Some(match n {
            0 => format!("{}'s style has no labels: its Default class is hidden.", l.name),
            _ => format!("{}'s style has no labels: its Default class is hidden, and its other label classes aren't in it.", l.name),
        })
    } else if no_field {
        Some(match l.labels.default.by.text {
            Some(_) => format!("{}'s style has no labels: its Default class's text is an expression, which isn't in it.", l.name),
            None => format!("{}'s style has no labels: its Default class has no label field.", l.name),
        })
    } else {
        (n > 0 || clause).then(|| {
            format!("{}'s style labels every feature with its Default class; its label classes' SQL clauses aren't in it.", l.name)
        })
    };
    // Its expressions and its priority (#4826) have no MapLibre equivalent written for them. The
    // priority of another class it draws is lost too.
    let ranked = l.labels.in_order().any(|c| c.visible && c.priority.is_some());
    let lost = match (l.labels.default.by.is_empty(), !ranked) {
        (true, true) => None,
        (false, true) => Some("its label expressions aren't in it"),
        (true, false) => Some("its label priority isn't in it"),
        (false, false) => Some("its label expressions and priority aren't in it"),
    };
    let by = lost.filter(|_| l.labels.default.visible && !no_field).map(|lost| {
        format!("{}'s style labels with the Default class's field and text symbol ({}); {lost}.", l.name, l.labels.default.field)
    });
    // A priority lost has its code, in the notice that says it: with no labels in the style, the first.
    let no_labels = !l.labels.default.visible || no_field;
    for (text, says_it) in [(text, no_labels), (by, true)] {
        match text {
            Some(text) if ranked && says_it => s.notify_loss(rustgis_data::loss::LossCode::ApproximatedStyle, text.into()),
            Some(text) => s.notify(text, false),
            None => {}
        }
    }
}

/// The one symbol a web style draws Unique Values by expression with: the rest's, or where that
/// draws nothing (a rule-based style without an else rule), the first class's. A line draws its
/// stroke; an area or point its fill, or an outline with a width.
fn one_symbol(r: &Renderer, g: GeometryType) -> rustgis_map::Symbol {
    match r {
        Renderer::Unique { other, .. } if other.draws(g) => *other,
        r => r.base_symbol(),
    }
}

/// A web style's stand-in for a value that is no number: the smallest float, no field's value.
const NO_NUMBER: f64 = f64::MIN;

/// A plain line's width (points) as a web style's `line-width` (pixels at one a point), as the
/// map draws it: half a pixel at least, the hairline it draws a thin or 0-wide line with
/// (`rustgis_render`'s `MIN_STROKE_PX`), not a point (#3730).
fn line_px(width: f64) -> f64 {
    if width.is_finite() { width.max(MIN_LINE_PX) } else { MIN_LINE_PX }
}

/// The map's thinnest line in a web style, in pixels at one a point: the map's own.
const MIN_LINE_PX: f64 = rustgis_render::MIN_STROKE_PX as f64;

/// Whether `l` has a Width expression (`layer.symbolBy` `strokeWidth`), which the map applies
/// over a width mapping.
fn width_expression(l: &Layer) -> bool {
    // One that draws: the map ignores one that doesn't parse, and draws the mapping's widths.
    l.symbol_by.draws_stroke_width(&l.dataset)
}

/// A MapLibre (version 8) style for a layer, its symbology as expressions over a GeoJSON source.
/// Its labels are the Default class's, none when it is hidden (see `note_label_classes`).
pub fn web_style(l: &Layer) -> Value {
    let src = safe(&l.name);
    let gt = l.geometry_type();
    let prop = |field: &str| json!(["get", field]);
    // A field's value as the map reads it as a number (`Value::as_f64`): booleans and text too,
    // finite ones only. NO_NUMBER where there is none (null, empty or other text, Infinity, NaN;
    // text of spaces alone reads as 0 in MapLibre), which no conversion error stops the style at.
    // NaN and infinities aren't below f64::MAX in size.
    let number = |field: &str| -> Value {
        let field = prop(field);
        let num = json!(["to-number", field, NO_NUMBER]);
        json!([
            "case",
            [
                "all",
                ["in", ["typeof", field], ["literal", ["number", "boolean", "string"]]],
                ["!=", field, ""],
                ["<", ["abs", num], f64::MAX]
            ],
            num,
            NO_NUMBER
        ])
    };
    // A value of the class symbols (a colour, a width) for the layer's renderer, as a constant or
    // an expression; `none` for Graduated Colors without symbols.
    let by_class = |pick: &dyn Fn(&rustgis_map::Symbol) -> Value, none: Value| -> Value {
        match &l.renderer {
            Renderer::Single(sym) => pick(sym),
            // Classes by expression have no MapLibre expression written for them: one symbol, the
            // rest's, or the first class's where the rest isn't drawn (noted by
            // `note_label_classes`).
            Renderer::Unique { expression: Some(_), .. } => pick(&one_symbol(&l.renderer, l.geometry_type())),
            Renderer::Unique { field, classes, other, .. } => {
                // MapLibre rejects repeated labels: the first class of a value wins.
                let mut e = vec![json!("match"), json!(["to-string", prop(field)])];
                let mut seen = std::collections::HashSet::new();
                for (v, sym) in classes {
                    if seen.insert(v.as_str()) {
                        e.push(json!(v));
                        e.push(pick(sym));
                    }
                }
                e.push(pick(other));
                if seen.is_empty() { pick(other) } else { Value::Array(e) }
            }
            Renderer::Graduated { field, normalization, breaks, symbols, .. } => {
                let first = symbols.first().map_or(none, pick);
                if let Some(by) = normalization {
                    // A step changes colour at the bound. Graduated classes include their
                    // upper bound, so use <= here and keep undefined ratios out of the classes.
                    let missing = l.renderer.no_data_legend(&l.dataset, None).map_or_else(|| first.clone(), |e| pick(&e.symbol));
                    let mut classes = vec![json!("case"), json!([">", ["abs", ["var", "rate"]], f64::MAX]), missing.clone()];
                    for (b, sym) in breaks.iter().zip(symbols.iter().take(symbols.len().saturating_sub(1))) {
                        if b.is_finite() {
                            classes.push(json!(["<=", ["var", "rate"], b]));
                            classes.push(pick(sym));
                        }
                    }
                    classes.push(symbols.last().map_or(first, pick));
                    // A ratio can use either finite extreme, including NO_NUMBER. Two
                    // conversions with distinct fallbacks agree only on numeric input.
                    // For the divisor, zero already means no data.
                    let valid = |name: &str, variable: &str| {
                        let raw = prop(name);
                        json!([
                            "all",
                            ["in", ["typeof", raw], ["literal", ["number", "boolean", "string"]]],
                            ["!=", raw, ""],
                            ["<=", ["abs", ["var", variable]], f64::MAX]
                        ])
                    };
                    let defined = json!([
                        "all",
                        valid(field, "v"),
                        ["==", ["var", "v"], ["to-number", prop(field), 1]],
                        valid(by, "d"),
                        ["!=", ["var", "d"], 0]
                    ]);
                    return json!([
                        "let",
                        "v",
                        ["to-number", prop(field), 0],
                        "d",
                        ["to-number", prop(by), 0],
                        ["case", ["!", defined], missing, ["let", "rate", ["/", ["var", "v"], ["var", "d"]], classes]]
                    ]);
                }
                let mut e = vec![json!("step"), number(field), first.clone()];
                // Stops must ascend strictly.
                let mut last = f64::NEG_INFINITY;
                for (b, sym) in breaks.iter().zip(symbols.iter().skip(1)) {
                    if b.is_finite() && *b > last {
                        last = *b;
                        e.push(json!(b));
                        e.push(pick(sym));
                    }
                }
                if e.len() == 3 { first } else { Value::Array(e) }
            }
            Renderer::Proportional { base, .. } => pick(base),
        }
    };
    let color = |pick: fn(&rustgis_map::Symbol) -> Rgba| by_class(&|s| json!(pick(s).hex()), json!("#888888"));
    let opacity = 1.0 - f64::from(l.transparency.clamp(0.0, 100.0)) / 100.0;
    let width = match &l.renderer {
        Renderer::Single(s) | Renderer::Proportional { base: s, .. } => f64::from(s.stroke_width),
        Renderer::Unique { expression: Some(_), .. } => f64::from(one_symbol(&l.renderer, l.geometry_type()).stroke_width),
        Renderer::Unique { other, .. } => f64::from(other.stroke_width),
        Renderer::Graduated { symbols, .. } => symbols.first().map_or(1.0, |s| f64::from(s.stroke_width)),
    };
    let mut layers = Vec::new();
    match gt {
        GeometryType::Polygon => {
            layers.push(json!({"id": format!("{src}-fill"), "type": "fill", "source": src, "paint": {"fill-color": color(|s| s.fill), "fill-opacity": opacity}}));
            layers.push(json!({"id": format!("{src}-outline"), "type": "line", "source": src, "paint": {"line-color": color(|s| s.stroke), "line-width": width}}));
        }
        GeometryType::Polyline => {
            // Widths by a field (#3684), from its smallest to its largest value in a straight line
            // (a map's widths by area are said when the style is made); a feature without a number
            // keeps its class's width, as on the map.
            let by = l
                .size_by
                .as_ref()
                .filter(|b| rustgis_map::symbol_by::SizeBy::applies_to(l) && b.max > b.min && l.dataset.field_index(&b.field).is_some())
                // A Width expression sets the widths on the map, over the mapping: the style has
                // neither (said when it is made).
                .filter(|_| !width_expression(l));
            // Each class at its own width, as the map draws it.
            let own = by_class(&|s| json!(line_px(f64::from(s.stroke_width))), json!(1.0));
            let line_width = match by {
                Some(b) => {
                    let n = number(&b.field);
                    // As the map draws them: between the ends as set, half a pixel at least, and
                    // none where the mapping makes it 0 wide; a feature without a number at its
                    // class's width.
                    let grows = json!([
                        "let",
                        "w",
                        ["interpolate", ["linear"], ["var", "n"], b.min, f64::from(b.min_size), b.max, f64::from(b.max_size)],
                        ["case", ["<=", ["var", "w"], 0.0], 0.0, ["max", MIN_LINE_PX, ["var", "w"]]]
                    ]);
                    json!(["let", "n", n, ["case", ["==", ["var", "n"], NO_NUMBER], own, grows]])
                }
                None => own,
            };
            layers.push(json!({"id": format!("{src}-line"), "type": "line", "source": src, "paint": {"line-color": color(|s| s.stroke), "line-width": line_width, "line-opacity": opacity}}))
        }
        _ => {
            let radius = match &l.renderer {
                // A constant field (no range to interpolate over) gets one size.
                Renderer::Proportional { field, min_size, max_size, min, max, .. } if min.is_finite() && max.is_finite() && min < max => {
                    json!([
                        "interpolate",
                        ["linear"],
                        ["to-number", prop(field)],
                        min,
                        f64::from(*min_size) / 2.0,
                        max,
                        f64::from(*max_size) / 2.0
                    ])
                }
                Renderer::Proportional { min_size, max_size, .. } => json!(f64::from(*min_size + *max_size) / 4.0),
                Renderer::Single(s) => json!(f64::from(s.size) / 2.0),
                Renderer::Unique { expression: Some(_), .. } => json!(f64::from(one_symbol(&l.renderer, l.geometry_type()).size) / 2.0),
                Renderer::Unique { other, .. } => json!(f64::from(other.size) / 2.0),
                Renderer::Graduated { symbols, .. } => json!(symbols.first().map_or(4.0, |s| f64::from(s.size) / 2.0)),
            };
            layers.push(json!({"id": format!("{src}-circle"), "type": "circle", "source": src, "paint": {
                "circle-color": color(|s| s.fill), "circle-radius": radius, "circle-stroke-color": color(|s| s.stroke), "circle-stroke-width": width, "circle-opacity": opacity}}));
        }
    }
    if l.labels.enabled && l.labels.default.visible && !l.labels.default.field.is_empty() {
        let c = &l.labels.default;
        // A halo of the class's own colour and width (points, as pixels: as the text's size), else
        // the one the map draws (light behind dark text, dark behind light) and thin.
        let halo_color = css(c.halo_color_for(c.color));
        let halo_width = if c.halo { c.halo_width.map_or(1.5, f64::from) } else { 0.0 };
        let mut layout = json!({"text-field": ["to-string", prop(&c.field)], "text-size": c.size});
        // Letter spacing in ems, as MapLibre has it.
        if c.spacing != 0.0 && c.size > 0.0 {
            layout["text-letter-spacing"] = json!(f64::from(c.spacing) / f64::from(c.size));
        }
        // Its offset in ems too, unless along a line, which the map doesn't move (a background
        // has no MapLibre equivalent: left out).
        if c.offset != [0.0; 2] && c.size > 0.0 && !(c.placement.along_line() && gt == GeometryType::Polyline) {
            layout["text-offset"] = json!(c.offset.map(|o| f64::from(o) / f64::from(c.size)));
        }
        layers.push(json!({"id": format!("{src}-labels"), "type": "symbol", "source": src, "layout": layout,
            "paint": {"text-color": c.color.hex(), "text-halo-color": halo_color, "text-halo-width": halo_width}}));
    }
    let (minzoom, maxzoom) = zoom_range(l);
    for layer in &mut layers {
        if let Some(z) = minzoom {
            layer["minzoom"] = json!(z);
        }
        if let Some(z) = maxzoom {
            layer["maxzoom"] = json!(z);
        }
    }
    json!({"version": 8, "name": l.name, "sources": {src.clone(): {"type": "geojson", "data": format!("{src}.geojson")}}, "layers": layers})
}

/// The MapLibre zooms (`minzoom`, `maxzoom`) matching a layer's scale limits. A scale is a ground
/// distance per pixel, so the zoom depends on latitude: the layer's centre is used.
fn zoom_range(l: &Layer) -> (Option<f32>, Option<f32>) {
    let e = l.extent();
    let lat = if e.is_empty() { 0.0 } else { e.center().y.clamp(-rustgis_geom::MAX_LAT, rustgis_geom::MAX_LAT) };
    let cos = lat.to_radians().cos().max(1e-6);
    let zoom = |scale: Option<f64>| {
        scale
            .filter(|s| s.is_finite() && *s > 0.0)
            .map(|s| crate::render::rustgis_tiles::template::style_zoom(s * rustgis_geom::PIXEL_M / cos))
    };
    (zoom(l.min_scale), zoom(l.max_scale))
}

/// Static OGC API – Features collections (landing page, conformance, collections and their
/// items), added to the archive's `parts`.
fn ogc_entries(parts: &mut Parts<'_>, title: &str, layers: &[&Dataset], unplaced: &mut Unplaced) -> Result<(), String> {
    let total_features: usize = layers.iter().map(|ds| ds.features.len()).sum();
    rustgis_data::progress::begin(total_features);
    let mut cols = Vec::new();
    let mut used: HashMap<String, usize> = HashMap::new();
    let mut taken = std::collections::HashSet::new();
    for ds in layers {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let base = safe(&ds.name).to_ascii_lowercase();
        // The first free id: "a", then "a_2", "a_3", … skipping ids another layer already took.
        let n = used.entry(base.clone()).or_insert(0);
        let mut id = base.clone();
        while taken.contains(&id) {
            *n += 1;
            id = format!("{base}_{}", *n + 1);
        }
        taken.insert(id.clone());
        let e = ds.lonlat_extent_checked().map_err(|e| e.to_string())?;
        let mut col = json!({
            "id": id, "title": ds.name, "itemType": "feature",
            "links": [{"href": format!("collections/{id}/items.json"), "rel": "items", "type": "application/geo+json"}],
        });
        if !e.is_empty() {
            col["extent"] =
                json!({"spatial": {"bbox": [[e.min_x, e.min_y, e.max_x, e.max_y]], "crs": "http://www.opengis.net/def/crs/OGC/1.3/CRS84"}});
        }
        parts.push(format!("collections/{id}.json"), serde_json::to_vec_pretty(&col).map_err(|e| e.to_string())?)?;
        // GeoJSON is longitude/latitude, whatever system the layer holds its coordinates in; a
        // feature with a place that can't be given there is written without its geometry. Each
        // is converted as it is written, with no converted copy of the layer.
        let mut lost = 0;
        parts.make(format!("collections/{id}/items.json"), |w| {
            lost = rustgis_data::io::write_geojson_items_in_lonlat(ds, w).map_err(|e| e.to_string())?;
            Ok(())
        })?;
        unplaced.add(&ds.name, lost);
        cols.push(col);
    }
    let landing = json!({"title": title, "links": [
        {"href": "conformance.json", "rel": "conformance"}, {"href": "collections.json", "rel": "data"}]});
    let conformance = json!({"conformsTo": ["http://www.opengis.net/spec/ogcapi-features-1/1.0/conf/core", "http://www.opengis.net/spec/ogcapi-features-1/1.0/conf/geojson"]});
    parts.push("index.json".into(), serde_json::to_vec_pretty(&landing).map_err(|e| e.to_string())?)?;
    parts.push("conformance.json".into(), serde_json::to_vec_pretty(&conformance).map_err(|e| e.to_string())?)?;
    parts.push("collections.json".into(), serde_json::to_vec_pretty(&json!({"collections": cols})).map_err(|e| e.to_string())?)
}

/// A web layer: the layer as an OGC API Features collection, its style, and a viewer page.
fn web_layer_zip(
    s: &Session,
    l: &Layer,
    unplaced: &mut Unplaced,
    limited: &mut usize,
    out: Output<'_>,
    feature_limit: usize,
) -> Result<Vec<u8>, String> {
    let mut parts = out.parts();
    ogc_entries(&mut parts, &l.name, &[&l.dataset], unplaced)?;
    parts.make("style.json".into(), |w| serde_json::to_writer_pretty(w, &web_style(l)).map_err(|e| e.to_string()))?;
    let src = safe(&l.name);
    // The same features as the collection's items, counted there (suppress progress counting so
    // the second GeoJSON pass does not overcount progress, #5016).
    parts.make(format!("{src}.geojson"), |w| {
        rustgis_data::progress::without_counting(|| {
            rustgis_data::io::write_geojson_in_lonlat(&l.dataset, w).map(drop).map_err(|e| e.to_string())
        })
    })?;
    let mut m = s.map().clone();
    m.layers = vec![l.clone()];
    let e = l.extent();
    if !e.is_empty() {
        // Centred on the layer, at the scale that shows all of it in a typical window.
        let (a, b) =
            (rustgis_geom::lonlat_to_merc(Coord::new(e.min_x, e.min_y)), rustgis_geom::lonlat_to_merc(Coord::new(e.max_x, e.max_y)));
        m.camera.center = Coord::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0);
        m.camera.res = ((b.x - a.x).abs() / 1000.0).max((b.y - a.y).abs() / 650.0).max(1.0) * 1.1;
        m.camera.clamp();
    }
    // The page's features are the same, already counted by the collection.
    parts.make("index.html".into(), |w| {
        write_web_map(w, &m, &l.name, &mut Unplaced::default(), limited, feature_limit, &mut Default::default())
    })?;
    parts.zip()
}

/// Where a row's locator entries point (see `locator`).
enum Place {
    /// No coordinates to point at.
    None,
    /// Coordinates its layer's system can't give in longitude/latitude.
    Unconverted,
    At(Coord),
}

/// A locator: searchable place names and where they are.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Locator {
    pub name: String,
    pub fields: Vec<String>,
    /// (text, longitude, latitude).
    pub entries: Vec<(String, f64, f64)>,
}

fn locator(
    l: &Layer,
    fields: Option<&[String]>,
    unplaced: &mut Unplaced,
    limited: &mut usize,
    out: Output<'_>,
    feature_limit: usize,
) -> Result<Locator, String> {
    let ds = &l.dataset;
    let fis: Vec<usize> = match fields {
        Some(fs) => {
            fs.iter().map(|f| ds.field_index(f).ok_or_else(|| format!("'{}' has no field '{f}'", l.name))).collect::<Result<_, _>>()?
        }
        None => ds.fields.iter().enumerate().filter(|(_, f)| !f.ty.is_numeric()).map(|(i, _)| i).take(4).collect(),
    };
    if fis.is_empty() {
        return Err("pick the fields to search (the layer has no text fields)".into());
    }
    let lonlat = ds.lonlat_conversion()?;
    // Where a row's entries point: a point's place, or the centre of a line's or polygon's extent,
    // in longitude/latitude, the entries' system. An empty extent (no coordinates, or a point with
    // a NaN one) has none. The identity keeps the place as it is; a place another system can't
    // convert is left out, and counted, as a NaN entry would make the locator unreadable.
    let place = |g: &Geometry| {
        let e = g.extent();
        if e.is_empty() {
            return Place::None;
        }
        let c = match g {
            Geometry::Point(p) => *p,
            _ => e.center(),
        };
        match if lonlat.is_identity() { Some(c) } else { lonlat.point(c) } {
            Some(c) => Place::At(c),
            None => Place::Unconverted,
        }
    };
    let mut entries = Vec::new();
    // The entries' text so far, less than the file they make comes to.
    let mut held = 0usize;
    let mut taken = 0usize;
    rustgis_data::progress::begin(ds.features.len());
    for (row, ft) in ds.features.rows().enumerate() {
        rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
        if taken >= feature_limit {
            // A row without a place (`place`, as below) or a search term has no locator entry to
            // omit. Each row is looked at as the rows before the limit were, so the count is what
            // the limit cut, checking Cancel as it goes (#2922).
            let mut unconverted = 0;
            let mut cut = 0usize;
            for (i, ft) in ds.features.rows().enumerate().skip(row) {
                if i > row {
                    rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
                }
                let kept = ft.geometry().is_some_and(|g| match place(&g) {
                    Place::At(_) => true,
                    // Counted as unplaced, as it is before the limit.
                    Place::Unconverted => {
                        unconverted += 1;
                        false
                    }
                    Place::None => false,
                }) && fis.iter().any(|&fi| match ds.value(i, fi) {
                    rustgis_data::ValueRef::Null => false,
                    rustgis_data::ValueRef::Text(text) => !text.trim().is_empty(),
                    _ => true,
                });
                if kept {
                    cut += 1;
                }
            }
            *limited = cut;
            if unconverted > 0 {
                unplaced.add(&l.name, unconverted);
            }
            break;
        }
        let Some(g) = ft.geometry() else { continue };
        let c = match place(&g) {
            Place::None => continue,
            Place::Unconverted => {
                unplaced.add(&l.name, 1);
                continue;
            }
            Place::At(c) => c,
        };
        taken += 1;
        for &fi in &fis {
            let t = match ds.value(row, fi) {
                rustgis_data::ValueRef::Null => continue,
                v => v.to_string(),
            };
            if !t.trim().is_empty() {
                let entry: String = t.trim().chars().take(500).collect();
                held = held.saturating_add(entry.len());
                out.check(held)?;
                entries.push((entry, c.x, c.y));
            }
        }
    }
    Ok(Locator { name: l.name.clone(), fields: fis.iter().filter_map(|i| ds.fields.get(*i)).map(|f| f.name.clone()).collect(), entries })
}

fn find(s: &mut Session, p: &Value) -> CmdResult {
    let text = ps(p, "text").map(str::trim).filter(|t| !t.is_empty()).ok_or("text is required")?.to_lowercase();
    let path = locator_path(s, p)?;
    let body = super::items::read_text(&json!({"path": path}))?;
    crate::project::check_format(&body, "locator")?;
    let loc: Locator = serde_json::from_str(&body).map_err(|e| format!("not a RustGIS locator: {e}"))?;
    let limit = p.get("limit").and_then(Value::as_u64).unwrap_or(10).clamp(1, 100) as usize;
    // Exact, then prefix, then word prefix, then anywhere.
    let mut hits: Vec<(u8, &(String, f64, f64))> = loc
        .entries
        .iter()
        .filter_map(|e| {
            let t = e.0.to_lowercase();
            let score = if t == text {
                0
            } else if t.starts_with(&text) {
                1
            } else if t.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(&text)) {
                2
            } else if t.contains(&text) {
                3
            } else {
                return None;
            };
            Some((score, e))
        })
        .collect();
    hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.0.len().cmp(&b.1.0.len())));
    hits.truncate(limit);
    let out: Vec<Value> =
        hits.iter().map(|(sc, e)| json!({"text": e.0, "lon": e.1, "lat": e.2, "score": 100 - u32::from(*sc) * 25})).collect();
    if super::b(p, "zoom").unwrap_or(false)
        && let Some((_, e)) = hits.first()
        && e.1.is_finite()
        && e.2.is_finite()
    {
        let (lon, lat) = (e.1, e.2);
        super::navigate::go_to_xy(s, &json!({"lon": lon, "lat": lat}))?;
    }
    Ok(json!({"matches": out}))
}

/// A glTF scene's bytes, and what it approximates or leaves out.
#[derive(Default)]
struct SceneBytes {
    bytes: Vec<u8>,
    fanned: usize,
    out_of_range: usize,
    limited: usize,
    skipped_outer: usize,
    holes_dropped: usize,
    single_vertex_lines: usize,
    /// Features left out because a place of theirs can't be given in longitude/latitude.
    unplaced: usize,
    /// Per layer, in scene order: its name and how many features had their base or height held
    /// to [`SCENE_TOP`].
    held: Vec<(String, usize)>,
}

impl SceneBytes {
    /// The same counted explanations accompany a usable scene and an empty-result error. Features
    /// and nonempty geometry parts left out are losses, with their codes.
    fn notes(&self) -> Vec<rustgis_data::loss::Note> {
        use rustgis_data::loss::{LossCode, Note};
        let mut notes = Vec::new();
        if self.fanned > 0 {
            notes.push(Note::plain(super::items::fanned_caps_note(self.fanned)));
        }
        if self.out_of_range > 0 {
            notes.push(Note::loss(
                LossCode::DroppedFeature,
                format!("{} feature(s) left out of the scene: a coordinate is too far from the map's centre", self.out_of_range),
            ));
        }
        if self.limited > 0 {
            notes.push(Note::loss(
                LossCode::DroppedOverLimit,
                format!("{} feature(s) left out of the scene: the {MAX_FEATURES} feature limit was reached", self.limited),
            ));
        }
        if self.unplaced > 0 {
            notes.push(Note::loss(
                LossCode::DroppedFeature,
                format!("{} feature(s) left out of the scene: a place can't be given in longitude/latitude", self.unplaced),
            ));
        }
        if self.skipped_outer > 0 {
            notes.push(Note::loss(
                LossCode::DroppedGeometry,
                format!("Skipped {} polygon(s) whose outer ring has fewer than 3 vertices", self.skipped_outer),
            ));
        }
        if self.holes_dropped > 0 {
            notes.push(Note::loss(LossCode::DroppedRing, format!("Dropped {} hole(s) with fewer than 3 vertices", self.holes_dropped)));
        }
        if self.single_vertex_lines > 0 {
            notes.push(Note::loss(
                LossCode::DroppedGeometry,
                format!("Skipped {} line part(s) with a single vertex", self.single_vertex_lines),
            ));
        }
        for (layer, n) in &self.held {
            notes.push(Note::plain(format!(
                "{n} feature(s) of '{layer}' had their extrusion base or height held to the web scene's limit: base plus height stays within 1,000 km"
            )));
        }
        notes
    }
}

/// A glTF 2.0 scene (embedded buffer): polygon layers extruded by their extrusion setting (flat
/// otherwise), lines and points, coloured by their symbology. Metres east (x), up (y) and south
/// (z) of the map's centre, with a camera where the map view (`view` points across) looks
/// from: its bearing and pitch, as far off as MapLibre's camera would be. Also the number of
/// polygon caps that are fans (the triangulator gave up, or fell back to one), and counted
/// explanations of features or parts left out.
fn gltf(m: &Map, view: (f64, f64), out: Output<'_>) -> Result<SceneBytes, String> {
    // A downloaded scene's geometry is written in base64, a third larger: held to what fits.
    let most = MAX_SCENE_BYTES.min(out.most() / 4 * 3);
    let too_large =
        || if most < MAX_SCENE_BYTES { out.refusal() } else { "the scene would be too large; share fewer features".to_string() };
    let engineering = m.projection == rustgis_map::Projection::Engineering;
    let to_plane = if engineering { rustgis_geom::lonlat_to_merc_unclamped } else { rustgis_geom::lonlat_to_merc };
    let c = m.center_lonlat();
    let origin = to_plane(c);
    // A local engineering drawing's map is drawn in its own metres (#1971).
    let k = if engineering { 1.0 } else { c.y.to_radians().cos().abs().max(0.01) };
    let xy = |p: Coord| {
        let q = to_plane(p);
        (((q.x - origin.x) * k) as f32, (-(q.y - origin.y) * k) as f32)
    };
    let mut buffer: Vec<u8> = Vec::new();
    let (mut views, mut accessors, mut meshes, mut nodes, mut materials) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut budget = MAX_FEATURES;
    let mut scene = SceneBytes::default();
    let total_rows: usize = m.layers.iter().filter(|l| l.visible && !l.is_raster()).map(|l| l.dataset.features.len()).sum();
    rustgis_data::progress::begin(total_rows);
    for l in m.layers.iter().rev().filter(|l| l.visible && !l.is_raster()) {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        // Per colour, its positions and (for triangles) indices.
        // Ordered, so the same scene always writes the same file.
        let mut tri: std::collections::BTreeMap<[u8; 4], (Vec<[f32; 3]>, Vec<u32>)> = Default::default();
        let mut lines: std::collections::BTreeMap<[u8; 4], Vec<[f32; 3]>> = Default::default();
        let ex = l.extrusion.as_ref();
        let columns = ex.map(|e| e.columns(&l.dataset)).unwrap_or_default();
        let rows = l.visible_rows();
        let styler = l.styler(Some(m.scale()));
        // The bytes built so far: a feature only adds to its own colour, so each step adds what
        // the last feature's colour grew by.
        let size = |tri: &std::collections::BTreeMap<[u8; 4], (Vec<[f32; 3]>, Vec<u32>)>,
                    lines: &std::collections::BTreeMap<[u8; 4], Vec<[f32; 3]>>,
                    k: &[u8; 4]| {
            tri.get(k).map_or(0, |(p, i)| p.len() * 12 + i.len() * 4) + lines.get(k).map_or(0, |v| v.len() * 12)
        };
        let (mut built, mut last): (usize, Option<([u8; 4], usize)>) = (0, None);
        let mut held = 0usize;
        // The layer's conversion to longitude/latitude, made once (none: a system that can't be
        // converted, whose features are all left out, and said); a local engineering drawing's as
        // its map draws it (#1971).
        let to_lonlat = l.dataset.drawn_conversion().ok();
        for (row, ft) in l.dataset.features.rows().enumerate() {
            rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
            if let Some((k, before)) = last.take() {
                built += size(&tri, &lines, &k).saturating_sub(before);
            }
            if rows.get(row) != Some(&true) {
                continue;
            }
            let Some(g) = ft.geometry() else { continue };
            if budget == 0 {
                scene.limited += 1;
                continue;
            }
            // Placed from longitude/latitude, whatever system the layer holds its coordinates in; a
            // feature with a place that can't be given there is left out, and said, as one too far.
            let Some(lonlat) = to_lonlat.as_ref().and_then(|to| rustgis_data::Dataset::converted_to_lonlat(to, &g)) else {
                scene.unplaced += 1;
                continue;
            };
            let g = &*lonlat;
            // A position too far for 32 bits would make the scene invalid: the feature is left out,
            // and said. Only what would be drawn counts (not a degenerate ring or a one-vertex line).
            let far = |c: &Coord| {
                let (x, z) = xy(*c);
                !x.is_finite() || !z.is_finite()
            };
            let drawn = |r: &&Vec<Coord>| r.len() - usize::from(r.len() > 1 && r.first() == r.last()) >= 3;
            let too_far = match g {
                Geometry::Polygon(polys) => polys
                    .iter()
                    .filter(|rings| rings.first().is_some_and(|r| drawn(&r)))
                    .flat_map(|rings| rings.iter().filter(drawn))
                    .flatten()
                    .any(far),
                Geometry::Line(parts) => parts.iter().filter(|p| p.len() >= 2).flatten().any(far),
                Geometry::Point(p) => far(p),
                Geometry::MultiPoint(ps_) => ps_.iter().any(far),
            };
            if too_far {
                scene.out_of_range += 1;
                continue;
            }
            budget -= 1;
            // The geometry built so far, with the buffer already written, stays under the cap
            // (checked as it grows, so a few huge polygons can't run away first).
            if buffer.len() + built > most {
                return Err(too_large());
            }
            let sym = styler.symbol(row);
            // A layer without an extrusion stands flat on the ground; the base and the height
            // together stay within SCENE_TOP (the base is never NaN, so the height's cap is a
            // number); a feature held to it is counted once it draws something.
            let (h, foot, clipped) = ex.map_or((0.0, 0.0, false), |e| {
                let (base, height) = (e.base_metres_at(&l.dataset, row, columns), e.metres_at(&l.dataset, row, columns));
                let foot = base.clamp(0.0, SCENE_TOP);
                let h = height.clamp(0.0, SCENE_TOP - foot);
                // Held when the sum passes the top: `SCENE_TOP - foot` can round below a height
                // that, added to the base, reaches the top exactly.
                (h as f32, foot as f32, base > foot || base + height > SCENE_TOP)
            });
            // The walls stand from the base, the cap sits on them.
            let top = foot + h;
            let key = [sym.fill.r(), sym.fill.g(), sym.fill.b(), sym.fill.a()];
            last = Some((key, size(&tri, &lines, &key)));
            match g {
                Geometry::Polygon(polys) => {
                    for rings in polys {
                        // Rings without their closing point (when they have one).
                        let open: Vec<Vec<(f64, f64)>> = rings
                            .iter()
                            .map(|r| {
                                let closed = r.len() > 1 && r.first() == r.last();
                                r.iter()
                                    .take(if closed { r.len() - 1 } else { r.len() })
                                    .map(|c| xy(*c))
                                    .map(|(x, z)| (f64::from(x), f64::from(z)))
                                    .collect::<Vec<_>>()
                            })
                            .collect();
                        // A polygon whose outer ring is degenerate is skipped (a hole never
                        // stands in for it); degenerate holes are dropped.
                        let Some(outer) = open.first().filter(|r| r.len() >= 3) else {
                            scene.skipped_outer += usize::from(open.iter().any(|r| !r.is_empty()));
                            continue;
                        };
                        scene.holes_dropped += open.iter().skip(1).filter(|r| !r.is_empty() && r.len() < 3).count();
                        let open: Vec<Vec<(f64, f64)>> =
                            std::iter::once(outer.clone()).chain(open.iter().skip(1).filter(|r| r.len() >= 3).cloned()).collect();
                        let Some(outer) = open.first() else { continue };
                        let flat: Vec<(f64, f64)> = open.iter().flatten().copied().collect();
                        // Past the triangulator's limits, the cap is a fan over the outer ring, as in
                        // OBJ and STL (the polygon's walls and the rest stay in the scene); its holes'
                        // positions aren't written for it.
                        let found = rustgis_geom::triangulate::triangulate_reporting(outer, open.get(1..).unwrap_or(&[]));
                        let (cap, triangles) = match &found {
                            Some((tris, _)) => (flat.len(), tris.len()),
                            None => (outer.len(), outer.len().saturating_sub(2)),
                        };
                        // What this polygon adds (its cap's positions and indices, and its walls),
                        // checked before it is built, so a fan over a huge ring can't run away.
                        let walls = if h > 0.0 { flat.len() * (4 * 12 + 6 * 4) } else { 0 };
                        let grown = size(&tri, &lines, &key).saturating_sub(last.map_or(0, |(_, before)| before));
                        if buffer.len() + built + grown + cap * 12 + triangles * 12 + walls > most {
                            return Err(too_large());
                        }
                        // The fallback fan follows the ring, which may run either way: it is wound
                        // counter-clockwise (in x, z) like the triangulator's answer, so it faces up too.
                        let (tris, fan) = found.unwrap_or_else(|| {
                            let ccw =
                                outer.iter().zip(outer.iter().cycle().skip(1)).map(|(a, b)| a.0 * b.1 - b.0 * a.1).sum::<f64>() >= 0.0;
                            let fan = (1..outer.len().saturating_sub(1)).map(|i| if ccw { [0, i, i + 1] } else { [0, i + 1, i] }).collect();
                            (fan, true)
                        });
                        scene.fanned += usize::from(fan);
                        let (pos, idx) = tri.entry(key).or_default();
                        let base = pos.len() as u32;
                        for (x, z) in flat.get(..cap).unwrap_or(&[]) {
                            pos.push([*x as f32, top, *z as f32]);
                        }
                        for t in &tris {
                            // Seen from above (+y), with z pointing south: reverse the winding.
                            idx.extend([base + t[0] as u32, base + t[2] as u32, base + t[1] as u32]);
                        }
                        if h > 0.0 {
                            let mut first = 0usize;
                            for r in &open {
                                let n = r.len();
                                for i in 0..n {
                                    let (a, b) = (flat.get(first + i).copied(), flat.get(first + (i + 1) % n).copied());
                                    let (Some(a), Some(b)) = (a, b) else { continue };
                                    let w = pos.len() as u32;
                                    for (p, y) in [(a, foot), (b, foot), (b, top), (a, top)] {
                                        pos.push([p.0 as f32, y, p.1 as f32]);
                                    }
                                    idx.extend([w, w + 1, w + 2, w, w + 2, w + 3]);
                                }
                                first += n;
                            }
                        }
                    }
                }
                Geometry::Line(parts) => {
                    let seg = lines.entry(key).or_default();
                    for part in parts {
                        scene.single_vertex_lines += usize::from(part.len() == 1);
                        for w in part.windows(2) {
                            let ((ax, az), (bx, bz)) = (xy(w[0]), xy(w[1]));
                            seg.push([ax, top, az]);
                            seg.push([bx, top, bz]);
                        }
                    }
                }
                Geometry::Point(p) => {
                    let (x, z) = xy(*p);
                    let seg = lines.entry(key).or_default();
                    // A vertical stick from the base, as tall as the feature (or 50 m).
                    seg.push([x, foot, z]);
                    seg.push([x, top.max(foot + 50.0), z]);
                }
                Geometry::MultiPoint(ps_) => {
                    let seg = lines.entry(key).or_default();
                    for p in ps_ {
                        let (x, z) = xy(*p);
                        seg.push([x, foot, z]);
                        seg.push([x, top.max(foot + 50.0), z]);
                    }
                }
            }
            // A feature adds only to its own colour: it drew something when that grew.
            held += usize::from(clipped && last.is_some_and(|(k, before)| size(&tri, &lines, &k) > before));
        }
        if held > 0 {
            scene.held.push((l.name.clone(), held));
        }
        let mut primitives = Vec::new();
        let material = |key: [u8; 4], materials: &mut Vec<Value>| -> usize {
            materials.push(json!({"pbrMetallicRoughness": {"baseColorFactor": key.map(|v| f64::from(v) / 255.0), "metallicFactor": 0.0, "roughnessFactor": 0.9}, "doubleSided": true}));
            materials.len() - 1
        };
        let push_positions = |pos: &[[f32; 3]], buffer: &mut Vec<u8>, views: &mut Vec<Value>, accessors: &mut Vec<Value>| -> usize {
            let off = buffer.len();
            let (mut mn, mut mx) = ([f32::MAX; 3], [f32::MIN; 3]);
            for p in pos {
                for i in 0..3 {
                    mn[i] = mn[i].min(p[i]);
                    mx[i] = mx[i].max(p[i]);
                    buffer.extend_from_slice(&p[i].to_le_bytes());
                }
            }
            views.push(json!({"buffer": 0, "byteOffset": off, "byteLength": pos.len() * 12, "target": 34962}));
            accessors.push(
                json!({"bufferView": views.len() - 1, "componentType": 5126, "count": pos.len(), "type": "VEC3", "min": mn, "max": mx}),
            );
            accessors.len() - 1
        };
        for (key, (pos, idx)) in tri {
            if pos.is_empty() || idx.is_empty() {
                continue;
            }
            let pa = push_positions(&pos, &mut buffer, &mut views, &mut accessors);
            let off = buffer.len();
            for i in &idx {
                buffer.extend_from_slice(&i.to_le_bytes());
            }
            views.push(json!({"buffer": 0, "byteOffset": off, "byteLength": idx.len() * 4, "target": 34963}));
            accessors.push(json!({"bufferView": views.len() - 1, "componentType": 5125, "count": idx.len(), "type": "SCALAR"}));
            let mat = material(key, &mut materials);
            primitives.push(json!({"attributes": {"POSITION": pa}, "indices": accessors.len() - 1, "material": mat, "mode": 4}));
        }
        for (key, seg) in lines {
            if seg.len() < 2 {
                continue;
            }
            let pa = push_positions(&seg, &mut buffer, &mut views, &mut accessors);
            let mat = material(key, &mut materials);
            primitives.push(json!({"attributes": {"POSITION": pa}, "material": mat, "mode": 1}));
        }
        if !primitives.is_empty() {
            meshes.push(json!({"name": l.name, "primitives": primitives}));
            nodes.push(json!({"name": l.name, "mesh": meshes.len() - 1}));
        }
        if buffer.len() > most {
            return Err(too_large());
        }
    }
    if nodes.is_empty() {
        let notes = scene.notes();
        let why =
            if notes.is_empty() { String::new() } else { format!(": {}", notes.iter().map(|n| n.as_str()).collect::<Vec<_>>().join("; ")) };
        return Err(format!("the map has no features to put in a scene{why}"));
    }
    // As drawn: a camera set from outside a command may not be clamped yet.
    let mut at = m.camera;
    at.clamp();
    let (camera, node) = viewpoint(&at, view, m.ground_res_at(&at), [0.0; 3]);
    nodes.push(node);
    let n = nodes.len();
    let doc = json!({
        "asset": {"version": "2.0", "generator": "RustGIS"},
        "scene": 0,
        "scenes": [{"name": m.name, "nodes": (0..n).collect::<Vec<_>>()}],
        "nodes": nodes,
        "meshes": meshes,
        "materials": materials,
        "accessors": accessors,
        "bufferViews": views,
        "buffers": [{"byteLength": buffer.len(), "uri": format!("data:application/octet-stream;base64,{}", base64::engine::general_purpose::STANDARD.encode(&buffer))}],
        "cameras": [camera],
        "extras": {"origin": [c.x, c.y], "units": "metres east, up and south of origin (longitude, latitude)",
            "bearing": at.bearing, "pitch": at.pitch},
    });
    scene.bytes = out.json(&doc)?;
    Ok(scene)
}

/// The glTF camera of a scene and the node placing it: looking at the map's centre, which is at
/// `centre` in the scene, from camera `at` (clamped), with MapLibre's field of view, at the
/// distance that shows `ground` metres of the scene a point across a view `view` points in size.
pub(super) fn viewpoint(at: &rustgis_map::Camera, view: (f64, f64), ground: f64, centre: [f64; 3]) -> (Value, Value) {
    let size = |v: f64| if v.is_finite() { v.clamp(1.0, 1e6) } else { 1.0 };
    let (w, h) = (size(view.0), size(view.1));
    let distance = h / 2.0 / rustgis_map::camera::TAN_HALF_FOV * ground;
    let distance = if distance.is_finite() { distance.clamp(1e-6, 1e9) } else { 1e6 };
    let (bearing, pitch) = (at.bearing.to_radians(), at.pitch.to_radians());
    // Backed off from the centre against the heading, and raised.
    let (heading_x, heading_z) = (bearing.sin(), -bearing.cos());
    let position = [
        centre[0] - heading_x * distance * pitch.sin(),
        centre[1] + distance * pitch.cos(),
        centre[2] - heading_z * distance * pitch.sin(),
    ];
    let camera = json!({"name": "View", "type": "perspective", "perspective": {
        "yfov": 2.0 * rustgis_map::camera::TAN_HALF_FOV.atan(),
        "aspectRatio": w / h,
        // Well before what it looks at, closer than a metre too.
        "znear": (distance / 1000.0).max(0.01).min(distance / 10.0),
    }});
    let node = json!({"name": "View", "camera": 0, "translation": position, "rotation": looking(bearing, pitch)});
    (camera, node)
}

/// The rotation (a quaternion) of a glTF node that looks, or shines, toward `bearing` at `pitch`
/// from straight down (radians): glTF's cameras and lights point down -z with +y up, so it is
/// tipped about x from level (looking north) to the pitch, then turned about y to the bearing.
pub(super) fn looking(bearing: f64, pitch: f64) -> [f64; 4] {
    let (tip, turn) = ((pitch - std::f64::consts::FRAC_PI_2) / 2.0, -bearing / 2.0);
    let (sx, cx, sy, cy) = (tip.sin(), tip.cos(), turn.sin(), turn.cos());
    [cy * sx, cx * sy, -sx * sy, cy * cx]
}

/// A link chart's node: a feature's layer and row, and the relationship it came into the chart
/// by.
type ChartNode<'a> = (&'a Layer, usize, usize);

/// A feature's node, made while the chart has room for one. `index` holds the nodes by map, layer
/// id and row.
fn chart_node<'a>(
    index: &mut HashMap<(usize, u32, usize), usize>,
    nodes: &mut Vec<ChartNode<'a>>,
    mi: usize,
    l: &'a Layer,
    row: usize,
    gi: usize,
) -> Option<usize> {
    if let Some(&i) = index.get(&(mi, l.id, row)) {
        return Some(i);
    }
    if nodes.len() >= MAX_NODES {
        return None;
    }
    nodes.push((l, row, gi));
    index.insert((mi, l.id, row), nodes.len() - 1);
    Some(nodes.len() - 1)
}

/// A link chart: the features joined by the map's relationships, as a node-link diagram (a
/// self-contained page with a force layout; drag nodes, hover for names).
/// The page is written to `page` as it is made, a feature or a link at a time. Gives what the
/// chart's limits leave out of it when they do: said by whoever shares it, and on the page
/// (#1947).
fn link_chart(s: &Session, rel: Option<&str>, page: &mut dyn std::io::Write) -> Result<Option<String>, String> {
    let rels = link_relationships(s, rel)?;
    let find = |name: &str| link_layer(s, name).and_then(|(m, l)| s.project.maps.iter().position(|p| std::ptr::eq(p, m)).map(|i| (i, l)));
    // Each node's layer, row and relationship; its name is read as the page is written.
    let mut nodes: Vec<ChartNode> = Vec::new();
    // Nodes by map, layer id and row (same-named layers in different maps stay apart).
    let mut index: HashMap<(usize, u32, usize), usize> = HashMap::new();
    // Each link's two nodes and its relationship's name.
    let mut links: Vec<(usize, usize, &str)> = Vec::new();
    let label = |l: &Layer, row: usize| -> String {
        let ds = &l.dataset;
        let fi = ds
            .fields
            .iter()
            .position(|f| f.name.eq_ignore_ascii_case("name"))
            .or_else(|| ds.fields.iter().position(|f| !f.ty.is_numeric()));
        fi.map(|i| ds.value(row, i).to_string()).unwrap_or_else(|| format!("{} {}", l.name, row + 1))
    };
    // What the chart would show without its limits, to say what they leave out: each related
    // feature once, and each relation.
    let mut related: HashSet<(usize, u32, usize)> = HashSet::new();
    let mut relations = 0u64;
    let total_rows: usize = rels
        .iter()
        .filter_map(|r| {
            let ((_, o), (_, d)) = (find(&r.origin)?, find(&r.destination)?);
            Some(o.dataset.features.len().saturating_add(d.dataset.features.len()))
        })
        .sum();
    rustgis_data::progress::begin(total_rows);
    for (gi, r) in rels.iter().enumerate() {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let (Some((om, o)), Some((dm, d))) = (find(&r.origin), find(&r.destination)) else { continue };
        let (Some(ok), Some(dk)) = (o.dataset.field_index(&r.origin_key), d.dataset.field_index(&r.destination_key)) else { continue };
        let mut by_key: HashMap<String, Vec<usize>> = HashMap::new();
        // Null or empty keys relate nothing.
        let key_of = |ds: &rustgis_data::Dataset, row: usize, f: usize| -> Option<String> {
            let v = ds.value(row, f);
            if matches!(v, rustgis_data::ValueRef::Null) {
                return None;
            }
            Some(v.to_string()).filter(|k| !k.is_empty())
        };
        for row in 0..d.dataset.features.len() {
            rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
            if let Some(v) = key_of(&d.dataset, row, dk) {
                by_key.entry(v).or_default().push(row);
            }
        }
        // The features a key relates to are counted once, however many features share it.
        let mut counted: HashSet<String> = HashSet::new();
        // Where a key's destinations already in the chart sit among its destinations, found when
        // the chart has no room for another one and kept while it stays that size: a full chart
        // then looks at these only, not at every destination of every feature.
        let mut in_chart: HashMap<String, (usize, Vec<usize>)> = HashMap::new();
        for orow in 0..o.dataset.features.len() {
            rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
            let Some(key) = key_of(&o.dataset, orow, ok) else { continue };
            let Some(drows) = by_key.get(&key) else { continue };
            related.insert((om, o.id, orow));
            // Counted in 64 bits: relations can pass `usize` in the browser (32 bits).
            relations += drows.len() as u64;
            if counted.insert(key.clone()) {
                related.extend(drows.iter().map(|&drow| (dm, d.id, drow)));
            }
            if links.len() >= MAX_LINKS {
                continue;
            }
            // The feature is drawn with its first link, never alone: each link needs room for
            // whichever of its ends the chart doesn't hold yet. A feature without room is left
            // out; one already in the chart may still be linked.
            // Up to 200 links drawn from it: destinations the chart has no room for don't count
            // toward them, so a later one it can draw still is.
            let mut a = index.get(&(om, o.id, orow)).copied();
            // A feature the chart has no room for can't be drawn, so none of its links can be.
            if a.is_none() && nodes.len() >= MAX_NODES {
                continue;
            }
            let mut drawn_here = 0;
            let mut i = 0;
            while i < drows.len() {
                if drawn_here >= MAX_FEATURE_LINKS || links.len() >= MAX_LINKS {
                    break;
                }
                let drow = drows[i];
                // A feature related to itself is one end, not two.
                let origin_new = a.is_none();
                let dest_new = !index.contains_key(&(dm, d.id, drow)) && !(origin_new && (om, o.id, orow) == (dm, d.id, drow));
                let new = usize::from(origin_new) + usize::from(dest_new);
                if nodes.len() + new > MAX_NODES {
                    // No room for a destination the chart doesn't hold: on to the next one it
                    // does, or to the feature itself.
                    let (at, rows) = in_chart.entry(key.clone()).or_insert((usize::MAX, Vec::new()));
                    if *at != nodes.len() {
                        *rows = (0..drows.len()).filter(|&j| index.contains_key(&(dm, d.id, drows[j]))).collect();
                        *at = nodes.len();
                    }
                    let next_held = rows.get(rows.partition_point(|&j| j <= i)).copied();
                    let next_self =
                        if origin_new && (om, o.id) == (dm, d.id) { drows.binary_search(&orow).ok().filter(|&j| j > i) } else { None };
                    match next_held.into_iter().chain(next_self).min() {
                        Some(j) => i = j,
                        None => break,
                    }
                    continue;
                }
                let (Some(from), Some(to)) = (
                    a.or_else(|| chart_node(&mut index, &mut nodes, om, o, orow, gi)),
                    chart_node(&mut index, &mut nodes, dm, d, drow, gi),
                ) else {
                    i += 1;
                    continue;
                };
                a = Some(from);
                links.push((from, to, r.name.as_str()));
                drawn_here += 1;
                i += 1;
            }
        }
    }
    if links.is_empty() {
        return Err("no features are related through those relationships".into());
    }
    let left = (nodes.len() < related.len() || (links.len() as u64) < relations)
        .then(|| format!("{} of the {} related features and {} of the {} links", nodes.len(), related.len(), links.len(), relations));
    let title = rel.unwrap_or("Relationships");
    let mut legend = String::new();
    let layers: Vec<String> = {
        let mut v: Vec<String> = nodes.iter().map(|(l, ..)| l.name.clone()).collect();
        v.sort();
        v.dedup();
        v
    };
    for (i, l) in layers.iter().enumerate() {
        let _ = write!(legend, "<span><i style=\"background:hsl({},60%,50%)\"></i>{}</span>", i * 137 % 360, html_escape(l));
    }
    // Whoever opens the page sees that it shows part of what's related.
    if let Some(left) = &left {
        let _ = write!(legend, "<br><small>Shows {}.</small>", html_escape(left));
    }
    let failed = |e: std::io::Error| e.to_string();
    write!(
        page,
        r#"<!doctype html><html><head><meta charset="utf-8"><title>{title}</title>
<style>html,body{{margin:0;height:100%;font-family:system-ui,sans-serif;background:#fafbfc}}svg{{width:100%;height:100%}}line{{stroke:#9aa5b1;stroke-opacity:.6}}circle{{stroke:#fff;stroke-width:1.5;cursor:grab}}
#k{{position:fixed;left:8px;top:8px;background:#fffe;padding:6px 10px;border-radius:6px;font-size:13px;box-shadow:0 1px 4px #0002}}#k span{{margin-right:10px}}#k i{{display:inline-block;width:10px;height:10px;border-radius:5px;margin-right:4px}}</style></head>
<body><div id="k"><b>{title}</b><br>{legend}</div><svg id="s"></svg><script>
const N="#,
        title = html_escape(title),
        legend = legend,
    )
    .map_err(failed)?;
    let nodes = nodes.iter().map(|&(l, row, gi)| json!({"name": label(l, row), "layer": l.name, "group": gi}));
    write_script_array(page, nodes).map_err(failed)?;
    page.write_all(b",E=").map_err(failed)?;
    let links = links.iter().map(|&(from, to, name)| json!({"source": from, "target": to, "relationship": name}));
    write_script_array(page, links).map_err(failed)?;
    write!(
        page,
        r#",LY={layers};const s=document.getElementById('s'),ns='http://www.w3.org/2000/svg';
N.forEach((n,i)=>{{const r=30+Math.sqrt(i)*12;n.x=innerWidth/2+Math.cos(i*2.4)*r;n.y=innerHeight/2+Math.sin(i*2.4)*r;n.vx=0;n.vy=0}});
const ln=E.map(e=>{{const l=document.createElementNS(ns,'line');s.appendChild(l);return l}});
const deg=N.map(()=>0);E.forEach(e=>{{deg[e.source]++;deg[e.target]++}});
const cs=N.map((n,i)=>{{const c=document.createElementNS(ns,'circle');c.setAttribute('r',4+Math.min(10,Math.sqrt(deg[i])*2));c.setAttribute('fill','hsl('+(LY.indexOf(n.layer)*137%360)+',60%,50%)');
const t=document.createElementNS(ns,'title');t.textContent=n.name+' ('+n.layer+')';c.appendChild(t);s.appendChild(c);c.onmousedown=()=>{{drag=i;wake()}};return c}});
let drag=null,running=false;function wake(){{if(!running){{running=true;requestAnimationFrame(tick)}}}}onmouseup=()=>drag=null;onmousemove=e=>{{if(drag!==null){{N[drag].x=e.clientX;N[drag].y=e.clientY;N[drag].vx=N[drag].vy=0}}}};
function tick(){{const n=N.length,cx=innerWidth/2,cy=innerHeight/2;const k=Math.min(1,600/n);
for(let i=0;i<n;i++)for(let j=i+1;j<Math.min(n,i+200);j++){{const a=N[i],b=N[j];let dx=a.x-b.x,dy=a.y-b.y,d2=dx*dx+dy*dy+.01;const f=400*k/d2;a.vx+=dx*f;a.vy+=dy*f;b.vx-=dx*f;b.vy-=dy*f}}
E.forEach(e=>{{const a=N[e.source],b=N[e.target];const dx=b.x-a.x,dy=b.y-a.y,d=Math.sqrt(dx*dx+dy*dy)+.01,f=(d-50)*.03;a.vx+=dx/d*f;a.vy+=dy/d*f;b.vx-=dx/d*f;b.vy-=dy/d*f}});
N.forEach((a,i)=>{{if(i===drag)return;a.vx+=(cx-a.x)*.002;a.vy+=(cy-a.y)*.002;a.vx=Math.max(-15,Math.min(15,a.vx*.8));a.vy=Math.max(-15,Math.min(15,a.vy*.8));a.x+=a.vx;a.y+=a.vy}});
E.forEach((e,i)=>{{const l=ln[i];l.setAttribute('x1',N[e.source].x);l.setAttribute('y1',N[e.source].y);l.setAttribute('x2',N[e.target].x);l.setAttribute('y2',N[e.target].y)}});
cs.forEach((c,i)=>{{c.setAttribute('cx',N[i].x);c.setAttribute('cy',N[i].y)}});
// Settled (and not dragged): stop until a node is dragged again.
const moving=N.reduce((m,a)=>Math.max(m,Math.abs(a.vx),Math.abs(a.vy)),0);if(moving>0.05||drag!==null)requestAnimationFrame(tick);else running=false}}wake();
</script></body></html>
"#,
        layers = script_json(&json!(layers)),
    )
    .map_err(failed)?;
    let said = left.map(|left| {
        format!(
            "the link chart shows {left}; a link chart takes at most {MAX_NODES} features, {MAX_LINKS} links and {MAX_FEATURE_LINKS} links from one feature in each relationship"
        )
    });
    Ok(said)
}

/// Resolves saved/default and literal locator paths without reading their contents.
pub(crate) fn locator_path(s: &Session, p: &Value) -> Result<String, String> {
    match ps(p, "locator") {
        Some(n) => Ok(s
            .project
            .shared
            .iter()
            .rev()
            .find(|i| i.kind == "locator" && i.name.eq_ignore_ascii_case(n))
            .map_or_else(|| n.to_string(), |i| i.path.clone())),
        None => s
            .project
            .shared
            .iter()
            .rev()
            .find(|i| i.kind == "locator")
            .map(|i| i.path.clone())
            .ok_or_else(|| "share a locator first (Share As › Locator)".to_string()),
    }
}

/// Sharing accepts a string map name; every other value selects the active map.
fn shared_map<'a>(input: &'a impl super::InputSource, p: &Value) -> Result<&'a Map, String> {
    let context = input.input_context();
    let s = &context;
    match ps(p, "map") {
        Some(n) => s.project.maps.iter().find(|m| m.name.eq_ignore_ascii_case(n)).ok_or_else(|| format!("no map '{n}'")),
        None => Ok(s.map()),
    }
}
/// Reconstructs a managed item's `(id, created)` identity and effective stored source and path.
fn update_item_params(
    input: &impl super::InputSource,
    p: &Value,
    kind: &str,
    new_source: Option<&str>,
) -> Result<((u32, f64), Value), String> {
    let context = input.input_context();
    let s = &context;
    let item = match p.get("item") {
        Some(Value::Number(n)) => s.project.shared.iter().find(|i| Some(u64::from(i.id)) == n.as_u64() && i.kind == kind),
        Some(Value::String(n)) => s.project.shared.iter().rev().find(|i| i.kind == kind && i.name.eq_ignore_ascii_case(n)),
        _ => s.project.shared.iter().rev().find(|i| i.kind == kind),
    }
    .cloned()
    .ok_or_else(|| format!("no shared {} to update", KINDS.iter().find(|k| k.0 == kind).map_or(kind, |k| k.2).to_ascii_lowercase()))?;
    if !item.this_session {
        return Err(format!(
            "'{}' came with the opened project; share it again with Share As (choosing where it goes) before updating it",
            item.name
        ));
    }
    let source = new_source.unwrap_or(&item.source).to_string();
    let q = match kind {
        "webLayer" => json!({"layer": source, "path": item.path}),
        "linkChart" => json!({"relationship": if source.is_empty() { Value::Null } else { json!(source) }, "path": item.path}),
        _ => json!({"map": source, "path": item.path}),
    };
    Ok(((item.id, item.created), q))
}

/// Reconstructs a managed item's effective stored source and path exactly as re-sharing uses them.
fn update_params(input: &impl super::InputSource, p: &Value, kind: &str, new_source: Option<&str>) -> Result<Value, String> {
    update_item_params(input, p, kind, new_source).map(|(_, q)| q)
}

/// Binds the managed web map's effective source and saved output path.
fn update_web_map_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    update_source_inputs(input, p, "webMap", ps(p, "map"))
}
/// Binds the managed scene's effective source and saved output path.
fn update_web_scene_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    update_source_inputs(input, p, "webScene", ps(p, "map"))
}
/// Binds a managed feature layer even when the request omits its source.
fn update_layer_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    update_source_inputs(input, p, "webLayer", super::given_layer_name(input.map(), p, "layer")?)
}
/// Binds the managed chart's stored relationship selection and saved path.
fn update_links_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    update_source_inputs(input, p, "linkChart", ps(p, "relationship"))
}
/// Uses the same effective parameter reconstruction as the actual managed update.
fn update_source_inputs(input: &impl super::InputSource, p: &Value, kind: &str, new_source: Option<&str>) -> Result<super::Inputs, String> {
    // Before the item is looked for, so the browser's refusal is the one said.
    refuse_update(&input.input_context(), kind)?;
    let q = update_params(input, p, kind, new_source)?;
    let mut inputs = share_kind_inputs(input, &q, kind)?;
    inputs.state = json!({"source":inputs.state,"effective":q});
    Ok(inputs)
}

/// Keeps every matching relationship in project order, or all relationships when omitted.
fn link_relationships<'a>(
    input: &'a impl super::InputSource,
    rel: Option<&str>,
) -> Result<Vec<&'a rustgis_map::design::Relationship>, String> {
    let context = input.input_context();
    let s = &context;
    let rels = s
        .project
        .maps
        .iter()
        .flat_map(|m| &m.editing.relationships)
        .filter(|r| rel.is_none_or(|n| r.name.eq_ignore_ascii_case(n)))
        .collect::<Vec<_>>();
    if rels.is_empty() {
        return Err(match rel {
            Some(n) => format!("no relationship '{n}'"),
            None => "the project has no relationships (Data Design › Relationships)".into(),
        });
    }
    Ok(rels)
}
/// Relationship endpoints resolve in the active map first, then the first project match.
fn link_layer<'a>(input: &'a impl super::InputSource, name: &str) -> Option<(&'a Map, &'a Layer)> {
    let context = input.input_context();
    let s = &context;
    let in_map = |m: &'a Map| m.layer_by_name(name).map(|l| (m, l));
    in_map(s.map()).or_else(|| s.project.maps.iter().find_map(in_map))
}
/// Collects the actual existing relationship endpoints without constructing the chart.
fn link_source_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let rels = link_relationships(input, ps(p, "relationship"))?;
    let mut inputs =
        super::Inputs::layers(rels.iter().flat_map(|r| [r.origin.as_str(), r.destination.as_str()]).filter_map(|n| link_layer(input, n)));
    inputs.state = json!({"relationships":rels});
    Ok(inputs)
}

/// Layer inclusion is shared by the serializer's whole-source preparation and its pure selector.
fn shared_layer(kind: &str, l: &Layer) -> bool {
    match kind {
        "geodataService" => !l.is_raster() && !l.graphics,
        "webScene" => l.visible && !l.is_raster(),
        _ => l.visible,
    }
}
/// Selects a named model case-insensitively, otherwise the last model, for web-tool serialization.
fn shared_model(input: &impl super::InputSource, p: &Value) -> Result<usize, String> {
    let context = input.input_context();
    let s = &context;
    match ps(p, "model") {
        Some(n) => s.project.models.iter().position(|m| m.name.eq_ignore_ascii_case(n)).ok_or_else(|| format!("no model '{n}'")),
        None => s.project.models.len().checked_sub(1).ok_or_else(|| "make a model first (Model Designer)".into()),
    }
}
/// Binds effective included datasets and the actual target path without producing export bytes.
fn share_kind_inputs(input: &impl super::InputSource, p: &Value, kind: &str) -> Result<super::Inputs, String> {
    let context = input.input_context();
    let s = &context;
    let (mut inputs, name) = match kind {
        "webMap" | "webScene" | "geodataService" => {
            let map = shared_map(input, p)?;
            let mut baked = map.clone();
            baked.bake_groups();
            let mut inputs = super::Inputs::layers(
                baked.layers.iter().filter(|l| shared_layer(kind, l)).filter_map(|l| map.layer(l.id)).map(|l| (map, l)),
            );
            inputs.maps.push(map.instance_id());
            if kind == "geodataService" {
                inputs.tables.extend(s.project.tables.iter().map(|t| t.id));
            }
            (inputs, map.name.clone())
        }
        "webTool" => {
            let i = shared_model(input, p)?;
            let model = s.project.models.get(i).ok_or("no model")?;
            let mut inputs = super::Inputs::layers(std::iter::empty());
            inputs.state = json!({"model":model});
            (inputs, model.name.clone())
        }
        "linkChart" => (link_source_inputs(s, p)?, ps(p, "relationship").unwrap_or("Relationships").to_string()),
        _ => {
            let l = layer_of(input, p)?;
            (super::Inputs::primary(s, p)?, l.name)
        }
    };
    let ext = KINDS.iter().find(|k| k.0 == kind).map_or("bin", |k| k.1);
    let path = target(input, p, &name, ext)?;
    inputs.review_places.push(path.clone());
    inputs.state = json!({"selection":inputs.state,"path":path});
    Ok(inputs)
}
/// Binds visible web-map sources after applying the same group visibility as export.
fn web_map_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    share_kind_inputs(input, p, "webMap")
}
/// Binds visible feature sources that the scene exporter materializes.
fn web_scene_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    share_kind_inputs(input, p, "webScene")
}
/// Binds the feature map and standalone tables consumed by geodata export.
fn geodata_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    share_kind_inputs(input, p, "geodataService")
}
/// Freezes the selected model's executable definition for this output operation.
fn web_tool_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    share_kind_inputs(input, p, "webTool")
}
/// Binds chart relationships together with the effective export destination.
fn link_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    share_kind_inputs(input, p, "linkChart")
}
/// Binds the shared feature layer and its effective destination.
fn layer_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    share_kind_inputs(input, p, "webLayer")
}
/// Binds the style's owning feature layer and effective JSON destination.
fn style_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    share_kind_inputs(input, p, "webStyle")
}
/// Binds the locator's feature layer and effective locator destination.
fn locator_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    share_kind_inputs(input, p, "locator")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::loss::LossCode;
    use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value as Attr};

    #[test]
    fn web_shares_and_locator_code_their_feature_limits() {
        let mut ds = Dataset::new("Places", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        for (i, text) in ["First", "Second", "Third", "  ", ""].into_iter().enumerate() {
            ds.push(Some(Geometry::Point(Coord::new(i as f64, 0.0))), vec![Attr::Text(text.into())]);
        }
        ds.push(Some(Geometry::Point(Coord::new(5.0, 0.0))), vec![Attr::Null]);
        let mut s = Session::new(crate::Project::default());
        s.map_mut().add_dataset(ds);
        for (kind, output, omitted) in [("webMap", "web map", 4), ("webLayer", "web layer's viewer page", 4), ("locator", "locator", 1)] {
            let params = json!({"layer": "Places"});
            let mark = s.notice_mark();
            share_bytes_inner(&mut s, kind, &params, Output::UNLIMITED, 6).unwrap();
            assert!(!s.notices_since(mark).iter().any(|n| n.loss() == Some(LossCode::DroppedOverLimit)), "{kind}");
            share_bytes_inner(&mut s, kind, &params, Output::UNLIMITED, 2).unwrap();
            let name = format!("{omitted} feature(s) left out of the {output}: the 2 feature limit was reached");
            let notices = s.notices_since(mark);
            assert_eq!(notices.iter().filter(|n| n.loss() == Some(LossCode::DroppedOverLimit) && n.text == name).count(), 1, "{notices:?}");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn share_web_layer_uses_active_layer_in_background() {
        let mut first = Dataset::new("First", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        first.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Attr::Text("A".into())]);
        let mut second = Dataset::new("Second", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        second.push(Some(Geometry::Point(Coord::new(1.0, 1.0))), vec![Attr::Text("B".into())]);
        let mut s = Session::new(crate::Project::default());
        let first_id = s.map_mut().add_dataset(first);
        let second_id = s.map_mut().add_dataset(second);
        assert_ne!(first_id, second_id);
        s.active_layer = Some(second_id);
        let dir = std::env::temp_dir().join(format!("rustgis-share-active-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("active.zip");
        let params = json!({"path": out.to_string_lossy().as_ref()});
        let run = crate::cmd::exports::export_start(&mut s, "share.webLayer", &params).unwrap();
        let started = run.started();
        let wrote = run.run(&rustgis_analysis::control::Control::stoppable());
        let res = crate::cmd::exports::export_land(&mut s, started, wrote).unwrap();
        assert!(res["item"].as_u64().is_some());
        assert_eq!(s.project.shared.last().unwrap().name, "Second");
        let loc_out = dir.join("active.rgisloc");
        let loc_params = json!({"path": loc_out.to_string_lossy().as_ref()});
        let run = crate::cmd::exports::export_start(&mut s, "share.locator", &loc_params).unwrap();
        let started = run.started();
        let wrote = run.run(&rustgis_analysis::control::Control::stoppable());
        crate::cmd::exports::export_land(&mut s, started, wrote).unwrap();
        assert_eq!(s.project.shared.last().unwrap().name, "Second");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn save_web_map_rejects_removed_item_before_committing() {
        let mut ds = Dataset::new("Places", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Attr::Text("A".into())]);
        let mut s = Session::new(crate::Project::default());
        s.map_mut().add_dataset(ds);
        let dir = std::env::temp_dir().join(format!("rustgis-share-removed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("map.html");
        let created = s.run("share.webMap", &json!({"path": out.to_string_lossy().as_ref()})).unwrap();
        let id = created["item"].as_u64().unwrap();
        std::fs::write(&out, b"original").unwrap();
        let run = crate::cmd::exports::export_start(&mut s, "share.saveWebMap", &json!({"item": id})).unwrap();
        let started = run.started();
        let wrote = run.run(&rustgis_analysis::control::Control::stoppable());
        s.run("share.removeItem", &json!({"item": id})).unwrap();
        let err = crate::cmd::exports::export_land(&mut s, started, wrote).unwrap_err();
        assert!(err.contains("removed or replaced"), "{err}");
        assert!(s.project.shared.is_empty());
        assert_eq!(std::fs::read(&out).unwrap(), b"original");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #6348: a finger pans and two pinch, which mouse events don't do, and buttons zoom.
    #[test]
    fn a_shared_web_map_pans_and_zooms_by_touch() {
        let mut ds = Dataset::new("Places", GeometryType::Point, vec![]);
        ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
        let mut s = Session::new(crate::Project::default());
        s.map_mut().add_dataset(ds);
        let dir = std::env::temp_dir().join(format!("rustgis-share-6348-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("map.html");
        s.run("share.webMap", &json!({"path": out.to_string_lossy().as_ref()})).unwrap();
        let page = std::fs::read_to_string(&out).unwrap();
        for part in
            ["canvas{display:block;touch-action:none}", "cv.onpointerdown", "cv.onpointermove", "cv.onpointerup", "cv.onpointercancel"]
        {
            assert!(page.contains(part), "{part}");
        }
        for part in ["id=\"in\"", "id=\"out\"", "aria-label=\"Zoom in\"", "aria-label=\"Zoom out\""] {
            assert!(page.contains(part), "{part}");
        }
        assert!(!page.contains("onmouse"), "mouse events would move the map a second time");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn upload_blocks_concurrent_sync_share_and_revalidates_store_before_commit() {
        let mut ds = Dataset::new("Places", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Attr::Text("A".into())]);
        let mut s = Session::new(crate::Project::default());
        s.map_mut().add_dataset(ds);
        let dir = std::env::temp_dir().join(format!("rustgis-share-5016-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store_dir = dir.join("store");
        std::fs::create_dir_all(&store_dir).unwrap();
        let src = dir.join("Places.json");
        std::fs::write(&src, b"payload").unwrap();
        s.run("share.dataStore", &json!({"name": "Local", "path": store_dir.to_string_lossy().as_ref()})).unwrap();

        // Start a background upload targeting store_dir/Places.json.
        let run =
            crate::cmd::exports::export_start(&mut s, "share.upload", &json!({"path": src.to_string_lossy().as_ref(), "store": "Local"}))
                .unwrap();
        let started = run.started();
        // While upload is active, synchronous share.webStyle to the same destination (directly or
        // via a non-normalized equivalent path) and synchronous share.upload must be refused.
        let dest = store_dir.join("Places.json");
        let conflict = s.run("share.webStyle", &json!({"layer": "Places", "path": dest.to_string_lossy().as_ref()})).unwrap_err();
        assert!(conflict.contains("upload in progress"), "{conflict}");
        let sub = store_dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let equiv_dest = sub.join("..").join("Places.json");
        let equiv_conflict =
            s.run("share.webStyle", &json!({"layer": "Places", "path": equiv_dest.to_string_lossy().as_ref()})).unwrap_err();
        assert!(equiv_conflict.contains("upload in progress"), "{equiv_conflict}");
        let sync_upload_conflict = s.run("share.upload", &json!({"path": src.to_string_lossy().as_ref(), "store": "Local"})).unwrap_err();
        assert!(sync_upload_conflict.contains("upload in progress"), "{sync_upload_conflict}");
        let _ = std::fs::remove_dir(&sub);
        #[cfg(unix)]
        {
            let alias = dir.join("store_alias");
            std::os::unix::fs::symlink(&store_dir, &alias).unwrap();
            let alias_dest = alias.join("Places.json");
            let alias_conflict =
                s.run("share.webStyle", &json!({"layer": "Places", "path": alias_dest.to_string_lossy().as_ref()})).unwrap_err();
            assert!(alias_conflict.contains("upload in progress"), "{alias_conflict}");
            let _ = std::fs::remove_file(&alias);
        }

        // Complete the worker, then unregister the data store before landing: commit must refuse
        // and clean up the staged file.
        let wrote = run.run(&rustgis_analysis::control::Control::stoppable());
        s.run("share.dataStore", &json!({"remove": "Local"})).unwrap();
        let err = crate::cmd::exports::export_land(&mut s, started, wrote).unwrap_err();
        assert!(err.contains("was removed or changed"), "{err}");
        assert!(!dest.exists(), "removed-store upload must not leave file behind");

        // Re-register store and verify an unconfirmed (project-loaded) store is also refused on
        // landing, even when its name and path match.
        s.run("share.dataStore", &json!({"name": "Local", "path": store_dir.to_string_lossy().as_ref()})).unwrap();
        let unconfirmed_run =
            crate::cmd::exports::export_start(&mut s, "share.upload", &json!({"path": src.to_string_lossy().as_ref(), "store": "Local"}))
                .unwrap();
        let unconfirmed_started = unconfirmed_run.started();
        let unconfirmed_wrote = unconfirmed_run.run(&rustgis_analysis::control::Control::stoppable());
        s.project.data_stores[0].this_session = false;
        let unconfirmed_err = crate::cmd::exports::export_land(&mut s, unconfirmed_started, unconfirmed_wrote).unwrap_err();
        assert!(unconfirmed_err.contains("was removed or changed"), "{unconfirmed_err}");
        assert!(!dest.exists(), "unconfirmed-store upload must not leave file behind");
        s.project.data_stores[0].this_session = true;

        // If another writer creates `dest` before the worker runs, the worker refuses without
        // overwriting that file.
        let race_run =
            crate::cmd::exports::export_start(&mut s, "share.upload", &json!({"path": src.to_string_lossy().as_ref(), "store": "Local"}))
                .unwrap();
        let race_started = race_run.started();
        std::fs::write(&dest, b"external-owner").unwrap();
        let race_wrote = race_run.run(&rustgis_analysis::control::Control::stoppable());
        let race_err = crate::cmd::exports::export_land(&mut s, race_started, race_wrote).unwrap_err();
        assert!(race_err.contains("already has a file named"), "{race_err}");
        assert_eq!(std::fs::read(&dest).unwrap(), b"external-owner");
        std::fs::remove_file(&dest).unwrap();

        // On Unix, if another process replaces `dest` with a different inode before a refused
        // landing drops `StagedUpload`, cleanup must leave the replacement file intact.
        #[cfg(unix)]
        {
            let replace_run = crate::cmd::exports::export_start(
                &mut s,
                "share.upload",
                &json!({"path": src.to_string_lossy().as_ref(), "store": "Local"}),
            )
            .unwrap();
            let replace_started = replace_run.started();
            let replace_wrote = replace_run.run(&rustgis_analysis::control::Control::stoppable());
            let replacement = store_dir.join("replacement.tmp");
            std::fs::write(&replacement, b"external-replacement").unwrap();
            std::fs::rename(&replacement, &dest).unwrap();
            s.project.data_stores[0].this_session = false;
            let replace_err = crate::cmd::exports::export_land(&mut s, replace_started, replace_wrote).unwrap_err();
            assert!(replace_err.contains("was removed or changed"), "{replace_err}");
            assert_eq!(std::fs::read(&dest).unwrap(), b"external-replacement");
            std::fs::remove_file(&dest).unwrap();
            s.project.data_stores[0].this_session = true;

            // A symlinked data store folder must still clean up its staged upload on refused landing.
            let real_store = dir.join("real_store");
            let link_store = dir.join("link_store");
            std::fs::create_dir_all(&real_store).unwrap();
            std::os::unix::fs::symlink(&real_store, &link_store).unwrap();
            s.run("share.dataStore", &json!({"name": "Linked", "path": link_store.to_string_lossy().as_ref()})).unwrap();
            let link_run = crate::cmd::exports::export_start(
                &mut s,
                "share.upload",
                &json!({"path": src.to_string_lossy().as_ref(), "store": "Linked"}),
            )
            .unwrap();
            let link_started = link_run.started();
            let link_wrote = link_run.run(&rustgis_analysis::control::Control::stoppable());
            let linked_dest = link_store.join("Places.json");
            assert!(linked_dest.exists());
            if let Some(ds) = s.project.data_stores.iter_mut().find(|d| d.name == "Linked") {
                ds.this_session = false;
            }
            assert!(crate::cmd::exports::export_land(&mut s, link_started, link_wrote).is_err());
            assert!(!linked_dest.exists(), "refused landing into a symlinked data store must remove staged file");
            assert!(std::fs::read_dir(&real_store).unwrap().next().is_none());
            s.project.data_stores.retain(|d| d.name != "Linked");
        }
        // On Windows, the staged file keeps a FILE_SHARE_READ handle until landing succeeds or
        // drops, so another process cannot delete, overwrite, or rename over `dest` before landing.
        #[cfg(windows)]
        {
            let lock_run = crate::cmd::exports::export_start(
                &mut s,
                "share.upload",
                &json!({"path": src.to_string_lossy().as_ref(), "store": "Local"}),
            )
            .unwrap();
            let lock_started = lock_run.started();
            let lock_wrote = lock_run.run(&rustgis_analysis::control::Control::stoppable());
            assert!(std::fs::OpenOptions::new().write(true).open(&dest).is_err(), "staged upload must block external writes");
            assert!(std::fs::remove_file(&dest).is_err(), "staged upload must block external deletion");
            s.project.data_stores[0].this_session = false;
            let lock_err = crate::cmd::exports::export_land(&mut s, lock_started, lock_wrote).unwrap_err();
            assert!(lock_err.contains("was removed or changed"), "{lock_err}");
            assert!(!dest.exists(), "refused landing must remove the staged upload once the handle drops");
            s.project.data_stores[0].this_session = true;
        }

        // If recording is refused at landing (all MAX_ITEMS slots held by remote items), the
        // store directory stays empty.
        let full_run =
            crate::cmd::exports::export_start(&mut s, "share.upload", &json!({"path": src.to_string_lossy().as_ref(), "store": "Local"}))
                .unwrap();
        let full_started = full_run.started();
        let full_wrote = full_run.run(&rustgis_analysis::control::Control::stoppable());
        s.project.shared = (1..=MAX_ITEMS as u32)
            .map(|id| SharedItem {
                id,
                kind: "webLayer".into(),
                name: format!("Remote {id}"),
                source: "Places".into(),
                path: String::new(),
                created: 0.0,
                updated: 0.0,
                bytes: 0,
                this_session: true,
                remote: Some(RemoteItem {
                    server: "https://example.test".into(),
                    connection: "c".into(),
                    dataset_key: format!("rustgis-{id}"),
                    dataset_id: None,
                    project: String::new(),
                    map: String::new(),
                    layer_id: None,
                    datasets: Vec::new(),
                    analyzed: String::new(),
                }),
            })
            .collect();
        let full_err = crate::cmd::exports::export_land(&mut s, full_started, full_wrote).unwrap_err();
        assert!(full_err.contains("already lists"), "{full_err}");
        assert!(std::fs::read_dir(&store_dir).unwrap().next().is_none(), "store dir must stay empty after refused record");
        s.project.shared.clear();

        // Verify store-selected background share.webMap also revalidates.
        let map_run = crate::cmd::exports::export_start(&mut s, "share.webMap", &json!({"store": "Local"})).unwrap();
        let map_started = map_run.started();
        let map_wrote = map_run.run(&rustgis_analysis::control::Control::stoppable());
        s.run("share.dataStore", &json!({"remove": "Local"})).unwrap();
        let map_err = crate::cmd::exports::export_land(&mut s, map_started, map_wrote).unwrap_err();
        assert!(map_err.contains("was removed or changed"), "{map_err}");
        assert!(std::fs::read_dir(&store_dir).unwrap().next().is_none(), "store dir must stay empty after refused commit");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
