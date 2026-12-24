//! Publish › Share As › To GeoLens (#3262): one feature layer published to a GeoLens server as a
//! private dataset with its publish manifest (version 2), and published again to the same dataset.
//!
//! `share.analyzeGeoLens` reads the server's capabilities and exports the layer to a temporary
//! FlatGeobuf (a GeoPackage when the server takes no FlatGeobuf) to say what would go: nothing of
//! the layer is sent. It records the layer's shared item, with the dataset key every publish of it
//! sends. `share.publishGeoLens` exports and uploads the layer, sends the manifest as a dry run and
//! stops at a warning it wasn't told to accept, then applies the manifest and follows the server's
//! job. The temporary file is removed however the run ends.
//!
//! Both go through a saved OGC API connection to the server's `/api` with its API key in a header,
//! and run on the export's thread with progress and Cancel ([`super::exports`]). The browser can't
//! write the file they upload, so they are refused there.

use serde_json::Value;

use super::exports::Work;
use super::ps;
use crate::{CmdResult, CommandSpec as C, Session};
#[cfg(not(target_arch = "wasm32"))]
use desktop::{analyze_work, publish_work};

const DESKTOP: &str =
    "publishing to GeoLens runs in the desktop app, the command line and Python; the browser can't write the file it uploads";
const ANALYZE: &str = r#"{"layer"?: name|id (default: the active layer), "connection": "a saved GeoLens connection's id or name: an OGC API connection to the server's /api address, its API key in the X-Api-Key header", "item"?: "a GeoLens shared item's id (default: the layer's one on that server; needed when two layers or two of its items share the name)", "asNew"?: "true: record a new item with a new dataset key, leaving the earlier one; while both exist, publishes name the item"} → what would be published: features, those the definition query leaves out, fields, format, crs, bytes against the server's limit. Reads the server's capabilities and exports the layer to a temporary file; nothing of the layer is sent. Records the layer's shared item and the dataset key its publishes send"#;
const PUBLISH: &str = r#"{"layer"?: name|id (default: the active layer), "connection": "as share.analyzeGeoLens", "item"?: "as share.analyzeGeoLens", "update"?: "true: update the dataset published from another project file (default: refused)", "accept"?: ["warning codes, such as A053, that the dry run may give and the publish goes ahead with"]} → uploads the layer, dry-runs the manifest and stops at a warning not accepted, else publishes it as a private dataset (a republish keeps its sharing) and follows the server's job. Needs a saved project and the item share.analyzeGeoLens recorded"#;

/// Publish to GeoLens: commands that read the network, write a temporary file and the project's
/// shared items, without an undo step (Undo doesn't take a dataset back off the server).
pub fn commands() -> Vec<C> {
    use crate::policy::{Effect, Effects};
    let effects = Effects::NONE.with(Effect::Reserved).with(Effect::Network).with(Effect::Files).with(Effect::Edits);
    vec![
        C::new("share.analyzeGeoLens", "Analyze for GeoLens", "Publish › Share As", |s, p| run(s, p, "share.analyzeGeoLens"))
            .roles(&[])
            .effects(effects)
            .export("Analyze for GeoLens", analyze_work)
            .view()
            .params(ANALYZE),
        C::new("share.publishGeoLens", "Publish to GeoLens", "Publish › Share As", |s, p| run(s, p, "share.publishGeoLens"))
            .roles(&[])
            .effects(effects)
            .export("Publish to GeoLens", publish_work)
            .view()
            .params(PUBLISH),
    ]
}

/// Opens the connection's login as a request to it would (reading one saved on this computer),
/// then runs the export where it is called. The app opens it before starting the export.
fn run(s: &mut Session, p: &Value, command: &str) -> CmdResult {
    if let Some(c) = ps(p, "connection").and_then(|key| s.connections.find(key)).cloned()
        && crate::service_logins::is_service(&c)
        && !c.auth.is_empty()
        && !s.downloads_files()
    {
        crate::service_logins::request(s, Some(&c.id), &c.address)?;
    }
    super::exports::write_here(s, p, command)
}

#[cfg(target_arch = "wasm32")]
fn analyze_work(_: &Session, _: &Value) -> Result<Work, String> {
    Err(DESKTOP.into())
}

#[cfg(target_arch = "wasm32")]
fn publish_work(_: &Session, _: &Value) -> Result<Work, String> {
    Err(DESKTOP.into())
}

#[cfg(not(target_arch = "wasm32"))]
mod desktop {
    use std::path::{Path, PathBuf};

    use rustgis_data::loss::{Note, Notes};
    use serde_json::json;

    use super::*;
    use crate::cmd::exports::{Then, Wrote};
    use crate::cmd::sharing::{RemoteItem, SharedItem};
    use crate::render::rustgis_tiles::{cache, logins};

    /// The kind of a shared item published to GeoLens. Not one of [`crate::cmd::sharing::KINDS`]:
    /// no file of it is written, so the Manage commands leave it alone.
    const KIND: &str = "geolens";
    /// The publish contract this RustGIS speaks: the server's `publish_contract` must be the same.
    const CONTRACT: u64 = 2;
    /// How long one request may take.
    const WAIT: std::time::Duration = std::time::Duration::from_secs(60);
    /// How long an upload may take.
    const UPLOAD_WAIT: std::time::Duration = std::time::Duration::from_secs(3600);
    /// How long the server's job is followed before Publish leaves it running.
    const FOLLOW_FOR: std::time::Duration = std::time::Duration::from_secs(1800);
    /// Between two asks how the server's job is going.
    #[cfg(not(test))]
    const POLL: std::time::Duration = std::time::Duration::from_secs(2);
    #[cfg(test)]
    const POLL: std::time::Duration = std::time::Duration::from_millis(20);
    /// The most warning codes `accept` takes.
    const MAX_ACCEPT: usize = 64;
    const UNSAVED: &str = "save the project first: the dataset's key is kept in the project, and a key in a project that is closed without being saved is lost, so the next publish would make a second dataset";

    /// What both commands read of the session.
    struct Plan {
        layer: rustgis_map::Layer,
        /// The server's `/api` address, as the connection has it.
        api: String,
        /// An address at the server bound to the connection's login: the others inherit it.
        bound: String,
        connection: String,
        /// The layer's item on that server, if it has one.
        item: Option<SharedItem>,
        /// The project's file, if it was saved.
        project: Option<String>,
        project_crs: Option<rustgis_data::raster::Crs>,
        catalog: String,
        /// For a layer read from that server: the dataset's id (empty when only its connection says so).
        on_server: Option<String>,
        /// The servers the layer was published to before, other than this one.
        elsewhere: Vec<String>,
        /// Shared items on this server whose layer name no layer has now, with that name.
        unmatched: Vec<(u32, String)>,
    }

    /// What both commands read; `as_new` is Analyze's "asNew", which lets an unclear item go.
    fn plan(s: &Session, p: &Value, as_new: bool) -> Result<Plan, String> {
        if s.downloads_files() {
            return Err(DESKTOP.into());
        }
        let id = s.layer_id(p)?;
        let layer = s.map().layer(id).ok_or("no such layer")?;
        if layer.is_raster() || layer.graphics {
            return Err(format!("{}: only feature layers are published to GeoLens for now", layer.name));
        }
        let key = ps(p, "connection")
            .ok_or("connection is required: the id or name of a saved connection to the GeoLens server's /api address")?;
        let c = s.connections.find(key).ok_or_else(|| format!("no saved connection '{key}'"))?;
        if c.kind != "ogcapi" {
            return Err(format!(
                "{}: a GeoLens connection is an OGC API connection to the server's /api address, not a {} connection",
                c.name, c.kind
            ));
        }
        let api = c.address.trim().trim_end_matches('/').to_string();
        let path = server_path(&api);
        if logins::origin(&api).is_none() || !path.eq_ignore_ascii_case("/api") || api.contains(['?', '#']) {
            return Err(format!("{}: {api} isn't a GeoLens server's /api address, such as https://gis.example.org/api", c.name));
        }
        if !c.auth.is_empty() && !crate::service_logins::logged_in(s, c) {
            return Err(format!("{}: log in first (connection.login)", c.name));
        }
        let bound = crate::service_logins::bind_logged_in(s, &c.id, &format!("{api}/capabilities/"))?;
        let on_server: Vec<&SharedItem> =
            s.project.shared.iter().filter(|i| i.kind == KIND && i.remote.as_ref().is_some_and(|r| same_server(&r.server, &api))).collect();
        // Items on this server for no layer of the project: a renamed layer's, for one.
        let unmatched: Vec<(u32, String)> = on_server
            .iter()
            .filter(|i| !s.project.maps.iter().flat_map(|m| &m.layers).any(|l| l.name == i.source))
            .map(|i| (i.id, i.source.clone()))
            .collect();
        let map = s.map().name.as_str();
        let item = match p.get("item") {
            None | Some(Value::Null) => {
                // A shared item names its layer, as every shared item does. With two layers of this
                // name, or two items for it (one may be a removed layer's), the item could be another's.
                let items: Vec<&SharedItem> = on_server.iter().copied().filter(|i| i.source == layer.name).collect();
                let named = s.project.maps.iter().flat_map(|m| &m.layers).filter(|l| l.name == layer.name).count();
                if (named > 1 && !items.is_empty() || items.len() > 1) && !as_new {
                    let ids: Vec<String> = items.iter().map(|i| i.id.to_string()).collect();
                    return Err(format!(
                        "which dataset {} goes to is unclear: {} for that name on this server ({}){}; name the item (\"item\": {}) to publish to its dataset, or publish this layer as new (\"asNew\": true), then name its item",
                        layer.name,
                        if items.len() > 1 { "the project lists shared items" } else { "the project lists shared item" },
                        ids.join(", "),
                        if named > 1 { format!(", and {named} layers have the name") } else { String::new() },
                        ids.last().map_or("", String::as_str),
                    ));
                }
                let found = items.last().map(|i| (*i).clone());
                // Recorded for another layer that had the name: one renamed, or removed and its name
                // given to this one, or one in a map renamed since.
                if let Some((i, r)) = found.as_ref().and_then(|i| Some((i, i.remote.as_ref()?))).filter(|_| !as_new)
                    && r.layer_id.is_some_and(|l| (r.map.as_str(), l) != (map, layer.id))
                {
                    return Err(format!(
                        "{}: shared item {} has its name but was recorded for another layer, one renamed or removed since, or in a map renamed since; to publish this layer to that dataset, run share.analyzeGeoLens with \"item\": {} first, or publish it as new (share.analyzeGeoLens with \"asNew\": true, then share.publishGeoLens with the \"item\" it answers)",
                        layer.name, i.id, i.id
                    ));
                }
                found
            }
            Some(v) => {
                let n = v.as_u64().or_else(|| v.as_str().and_then(|t| t.trim().parse().ok())).ok_or("item must be a shared item's id")?;
                let i = s.project.shared.iter().find(|i| u64::from(i.id) == n).ok_or_else(|| format!("no shared item {n}"))?;
                let r =
                    i.remote.as_ref().filter(|_| i.kind == KIND).ok_or_else(|| format!("shared item {n} wasn't published to GeoLens"))?;
                if !same_server(&r.server, &api) {
                    return Err(format!("shared item {n} was published to {}; name a connection to that server", r.server));
                }
                // Taken, this layer's publishes would overwrite that layer's dataset.
                // An item recorded without its layer's id is matched by its name.
                let owner = match r.layer_id {
                    Some(l) => s
                        .project
                        .maps
                        .iter()
                        .find(|m| m.name == r.map)
                        .and_then(|m| m.layer(l))
                        .filter(|_| (r.map.as_str(), l) != (map, layer.id)),
                    None => s.project.maps.iter().flat_map(|m| &m.layers).find(|l| l.name == i.source).filter(|_| i.source != layer.name),
                };
                if let Some(owner) = owner {
                    return Err(format!(
                        "shared item {n} is {}'s, a layer still in the project: name {}'s own item, or publish it as new (share.analyzeGeoLens with \"asNew\": true, then share.publishGeoLens with the \"item\" it answers)",
                        owner.name, layer.name
                    ));
                }
                Some(i.clone())
            }
        };
        let mut elsewhere: Vec<String> = s
            .project
            .shared
            .iter()
            .filter(|i| i.kind == KIND && i.source == layer.name)
            .filter_map(|i| i.remote.as_ref().map(|r| r.server.clone()))
            .filter(|server| !same_server(server, &api))
            .collect();
        elsewhere.sort();
        elsewhere.dedup();
        let sources = [layer.dataset.source.as_deref(), layer.source.as_ref().and_then(|src| src.path.as_deref())];
        let on_server = sources
            .into_iter()
            .flatten()
            .find_map(|src| dataset_on(logins::inner(src), &api))
            .or_else(|| (layer.connection == c.id).then(String::new));
        Ok(Plan {
            layer: layer.clone(),
            api,
            bound,
            connection: c.id.clone(),
            item,
            project: s.path.as_ref().map(|p| p.display().to_string()),
            project_crs: s.project.coordinate_system,
            catalog: s.title(),
            on_server,
            elsewhere,
            unmatched,
        })
    }

    /// What follows the origin of an address: its path, without a query or fragment.
    fn server_path(url: &str) -> &str {
        let rest = url.split_once("://").map_or(url, |(_, r)| r);
        let path = rest.find('/').map_or("", |i| rest.get(i..).unwrap_or(""));
        path.split(['?', '#']).next().unwrap_or("")
    }

    /// Whether two `/api` addresses are the same server's.
    fn same_server(a: &str, b: &str) -> bool {
        logins::origin(a).is_some() && logins::origin(a) == logins::origin(b) && server_path(a).eq_ignore_ascii_case(server_path(b))
    }

    /// The id of the dataset `url` reads features of on the server at `api`
    /// (`<api>/collections/<id>/items`, as Web Data's GeoLens entry adds one).
    fn dataset_on(url: &str, api: &str) -> Option<String> {
        if logins::origin(url)? != logins::origin(api)? {
            return None;
        }
        let path = server_path(url);
        let rest =
            path.get(server_path(api).len()..).filter(|_| path.to_ascii_lowercase().starts_with(&server_path(api).to_ascii_lowercase()))?;
        let id = rest.strip_prefix("/collections/")?.split('/').next()?;
        dataset_id(id).then(|| id.to_string())
    }

    /// A dataset id that goes into an address as it is: 1 to 100 ASCII letters, digits, `-` and `_`.
    fn dataset_id(id: &str) -> bool {
        !id.is_empty() && id.len() <= 100 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    }

    /// A dataset key GeoLens takes: 1 to 128 lowercase letters, digits, `.`, `_` and `-`, starting with
    /// a letter or digit.
    fn valid_key(key: &str) -> bool {
        key.len() <= 128
            && key.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
            && key.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
    }

    /// Refuses an item whose dataset key GeoLens wouldn't take, as a damaged project file could hold.
    fn sendable(item: Option<&SharedItem>) -> Result<(), String> {
        match item.and_then(|i| i.remote.as_ref()) {
            Some(r) if !valid_key(&r.dataset_key) => {
                Err("the shared item's dataset key can't be sent: the project file may be damaged; publish as new (share.analyzeGeoLens with \"asNew\": true, then share.publishGeoLens with the \"item\" it answers)".into())
            }
            _ => Ok(()),
        }
    }

    /// A new dataset key: `rustgis-` and a random (version 4) UUID.
    fn new_key() -> Result<String, String> {
        let mut b = [0u8; 16];
        getrandom::fill(&mut b).map_err(|e| format!("no random numbers for a dataset key: {e}"))?;
        b[6] = (b[6] & 0x0f) | 0x40;
        b[8] = (b[8] & 0x3f) | 0x80;
        let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
        Ok(format!("rustgis-{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]))
    }

    /// Whether the project file at `path` lists shared item `id` with dataset key `key`. A key only
    /// in memory is lost when the project closes unsaved, so Publish needs it in the file; other
    /// unsaved changes don't matter. Read a piece at a time, keeping only the shared items.
    fn saved_with(path: &Path, id: u32, key: &str) -> Result<bool, String> {
        #[derive(serde::Deserialize)]
        struct Saved {
            #[serde(default)]
            shared: Vec<Item>,
        }
        #[derive(serde::Deserialize)]
        struct Item {
            id: u32,
            #[serde(default)]
            remote: Option<Remote>,
        }
        #[derive(serde::Deserialize)]
        struct Remote {
            dataset_key: String,
        }
        let unread = |e: String| format!("{UNSAVED} ({}: {e})", path.display());
        let file = std::fs::File::open(path).map_err(|e| unread(e.to_string()))?;
        let saved: Saved = serde_json::from_reader(std::io::BufReader::new(file)).map_err(|e| unread(e.to_string()))?;
        Ok(saved.shared.iter().any(|i| i.id == id && i.remote.as_ref().is_some_and(|r| r.dataset_key == key)))
    }

    /// What the server's capabilities say a publish may send.
    struct Capabilities {
        max_bytes: Option<u64>,
        /// `fgb`, else `gpkg`.
        ext: &'static str,
        /// The publication status a dataset is published with.
        intent: String,
    }

    /// Reads the server's capabilities: refused when it speaks another publish contract, or the
    /// login can't upload.
    fn capabilities(bound: &str) -> Result<Capabilities, String> {
        let fetched = cache::download_blocking_with_origin(bound)?;
        let v: Value = serde_json::from_slice(&fetched.bytes)
            .map_err(|_| "the server's capabilities aren't JSON: is the connection's address a GeoLens server's /api?".to_string())?;
        match v.get("publish_contract").and_then(Value::as_u64) {
            Some(CONTRACT) => {}
            Some(n) if n > CONTRACT => {
                return Err(format!(
                    "the server publishes with contract {n}, which is newer than this RustGIS's ({CONTRACT}): update RustGIS to publish to it"
                ));
            }
            _ => {
                return Err(format!("the server is too old to publish to, or isn't GeoLens: it doesn't speak publish contract {CONTRACT}"));
            }
        }
        let me = v
            .get("me")
            .filter(|m| m.is_object())
            .ok_or("the server didn't recognise the connection's login: check its API key (publish.login)")?;
        if let Some(scope) = me.pointer("/key/scope").and_then(Value::as_str)
            && !matches!(scope, "publish" | "full")
        {
            return Err(format!("the connection's API key has the scope {scope}; publishing needs a publish or full key (publish.scope)"));
        }
        if !me.get("permissions").and_then(Value::as_array).is_some_and(|p| p.iter().any(|x| x == "upload")) {
            return Err("the account can't upload to the server: ask its admin for the upload permission (publish.permission)".into());
        }
        let upload = v.get("upload").filter(|u| u.is_object()).ok_or("the server gave no upload settings")?;
        let takes = |ext: &str| {
            upload
                .get("allowed_extensions")
                .and_then(Value::as_array)
                .is_some_and(|a| a.iter().filter_map(Value::as_str).any(|e| e.trim().trim_start_matches('.').eq_ignore_ascii_case(ext)))
        };
        let ext = if takes("fgb") {
            "fgb"
        } else if takes("gpkg") {
            "gpkg"
        } else {
            return Err("the server takes neither FlatGeobuf nor GeoPackage uploads (publish.format)".into());
        };
        let order: Vec<&str> =
            v.get("status_order").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let draft_first = v.pointer("/flags/require_metadata_for_publish").and_then(Value::as_bool) == Some(true);
        let intent = if draft_first { order.first() } else { order.last() }.copied().unwrap_or("published").chars().take(60).collect();
        Ok(Capabilities { max_bytes: upload.get("max_file_size_bytes").and_then(Value::as_u64).filter(|n| *n > 0), ext, intent })
    }

    /// A folder of its own in the system's temporary folder, removed with what it holds when dropped.
    /// Named for its process, so what a process leaves there can be told from another's.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Result<Self, String> {
            let mut b = [0u8; 8];
            getrandom::fill(&mut b).map_err(|e| format!("no random numbers for a temporary folder: {e}"))?;
            let random: String = b.iter().map(|x| format!("{x:02x}")).collect();
            let dir = std::env::temp_dir().join(format!("rustgis-geolens-{}-{random}", std::process::id()));
            #[cfg_attr(not(unix), expect(unused_mut, reason = "the folder's mode is set on Unix only"))]
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
            builder.create(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            Ok(Scratch(dir))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The layer as exported for the server.
    struct Exported {
        path: PathBuf,
        /// The file's name, as it is uploaded and said.
        name: String,
        bytes: u64,
        features: u64,
        filtered: u64,
        crs: String,
        notes: Notes,
        then: Option<Then>,
    }

    /// Exports `layer` into `dir` as `ext`, as Export Features does (its definition query applied, a
    /// streamed layer read from its whole source a chunk at a time), what it says naming the file by
    /// its name only.
    fn export(plan: &Plan, ext: &str, dir: &Scratch) -> Result<Exported, String> {
        let name = format!("{}.{ext}", crate::cmd::sharing::safe(&plan.layer.name));
        let path = dir.0.join(&name);
        let full = path.display().to_string();
        let gpkg = crate::cmd::share::gpkg_table(&Value::Null, ext)?;
        let wrote =
            crate::cmd::share::write_layer(&plan.layer, &full, &name, None, plan.project_crs, (gpkg, Default::default(), false), None)?;
        if let Some(error) = wrote.answer.get("queryError").and_then(Value::as_str) {
            return Err(format!(
                "{}: its definition query can't be read ({error}), so every feature would be published: correct or clear the query first (publish.query)",
                plan.layer.name
            ));
        }
        let exported = format!("Exported {full}");
        let notes: Notes =
            wrote.notes.into_iter().filter(|n| n.text != exported).map(|n| n.map_text(|t| t.replace(&full, &name))).collect();
        let count = |key: &str| wrote.answer.get(key).and_then(Value::as_u64).unwrap_or(0);
        Ok(Exported {
            bytes: std::fs::metadata(&path).map_err(|e| format!("{name}: {e}"))?.len(),
            features: count("features"),
            filtered: count("filtered"),
            crs: wrote.answer.get("crs").and_then(Value::as_str).unwrap_or("").to_string(),
            path,
            name,
            notes,
            then: wrote.then,
        })
    }

    /// A dataset's page on the server: the link the server gave when it is an http(s) address at the
    /// API's own origin with nothing a saved project leaves out (a login, a token), else the web
    /// app's place for it there when the id is one [`dataset_id`] takes.
    fn page(api: &str, dataset: &str, given: Option<&str>) -> Option<String> {
        let origin = logins::origin(api)?;
        match given {
            Some(link)
                if logins::origin(link).as_deref() == Some(origin.as_str())
                    && matches!(crate::durable::public_address(link), crate::durable::Kept::Unchanged) =>
            {
                Some(link.to_string())
            }
            _ => dataset_id(dataset).then(|| format!("{origin}/datasets/{dataset}")),
        }
    }

    pub(super) fn analyze_work(s: &Session, p: &Value) -> Result<Work, String> {
        let as_new = flag(p, "asNew")?;
        let mut plan = plan(s, p, as_new)?;
        let earlier = if as_new { plan.item.take().map(|i| i.id) } else { None };
        sendable(plan.item.as_ref())?;
        let map = s.map().name.clone();
        let other_project = plan
            .item
            .as_ref()
            .and_then(|i| i.remote.as_ref())
            .filter(|r| !r.project.is_empty() && Some(&r.project) != plan.project.as_ref())
            .map(|r| r.project.clone());
        Ok(Box::new(move || {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            let caps = capabilities(&plan.bound)?;
            let mut notes = Notes::new();
            let layer = plan.layer.name.clone();
            if let Some(dataset) = &plan.on_server {
                let link = page(&plan.api, dataset, None);
                notes.push(format!(
                    "{layer} was read from this GeoLens server, so it is already there{}: nothing is uploaded, and edits made to it here aren't sent (publish.onServer)",
                    link.as_ref().map(|l| format!(" ({l})")).unwrap_or_default()
                ));
                let answer = json!({"layer": layer, "server": plan.api, "onServer": true, "link": link});
                return Ok(wrote(answer, notes, None));
            }
            let dir = Scratch::new()?;
            let exported = export(&plan, caps.ext, &dir)?;
            drop(dir);
            notes.extend(exported.notes);
            let fields: Vec<Value> =
                plan.layer.dataset.fields.iter().map(|f| json!({"name": f.name, "type": f.ty.label(), "alias": f.alias})).collect();
            notes.push(format!("{layer}: fields hidden in the attribute table are published too"));
            if exported.features == 0 {
                notes.push(Note::plain(format!("{layer} has no features with a shape to publish (publish.empty)")));
            }
            let too_large = caps.max_bytes.is_some_and(|max| exported.bytes > max);
            if let Some(max) = caps.max_bytes.filter(|_| too_large) {
                notes.push(format!("{}: {} bytes, more than the {max} the server takes (publish.size)", exported.name, exported.bytes));
            }
            if let Some(other) = &other_project {
                notes.push(format!(
                    "{layer} was last published to this dataset from {other}: publishing it from this project needs \"update\": true, or publish it as new (\"asNew\": true, then name its item)"
                ));
            }
            for server in &plan.elsewhere {
                notes.push(format!("{layer} was also published to {server}, which this leaves as it is"));
            }
            if let Some((first, _)) = plan.unmatched.first().filter(|_| plan.item.is_none() && !as_new) {
                let listed: Vec<String> = plan.unmatched.iter().map(|(id, name)| format!("{id} ({name})")).collect();
                notes.push(format!(
                    "{layer} has no shared item on this server, so its publish makes a new dataset. If it was renamed, its item may be one of those whose layer no longer has its name: {}; name it (\"item\": {}) to publish to that dataset",
                    listed.join(", "),
                    first
                ));
            }
            let answer = json!({
                "layer": layer,
                "server": plan.api,
                "features": exported.features,
                "filtered": exported.filtered,
                "definitionQuery": plan.layer.definition_query,
                "fields": fields,
                "format": if caps.ext == "fgb" { "FlatGeobuf" } else { "GeoPackage" },
                "crs": exported.crs,
                "bytes": exported.bytes,
                "maxBytes": caps.max_bytes,
                "tooLarge": too_large,
                "otherProject": other_project,
                "earlierItem": earlier,
            });
            let item = plan.item.as_ref().and_then(|i| Some((i.id, i.remote.as_ref()?.dataset_key.clone())));
            let (server, connection) = (plan.api.clone(), plan.connection.clone());
            let at = (map, plan.layer.id);
            let inner = exported.then;
            let bytes = usize::try_from(exported.bytes).unwrap_or(usize::MAX);
            let then: Then = Box::new(move |s: &mut Session, out: &mut Value| {
                if let Some(inner) = inner {
                    inner(s, out)?;
                }
                let (id, key) = record_item(s, item.as_ref(), (&layer, &at), &server, &connection, bytes)?;
                out["item"] = json!(id);
                out["datasetKey"] = json!(key);
                Ok(())
            });
            Ok(wrote(answer, notes, Some(then)))
        }))
    }

    /// Records layer `layer`'s item on `server` once Analyze has run: the item `item` (its id and
    /// dataset key) it found, now named for the layer and recorded for it (`at`: its map's name and
    /// its id there), or a new one with a new dataset key. Its id and key.
    fn record_item(
        s: &mut Session,
        item: Option<&(u32, String)>,
        (layer, at): (&str, &(String, u32)),
        server: &str,
        connection: &str,
        bytes: usize,
    ) -> Result<(u32, String), String> {
        if let Some((id, key)) = item {
            let named = s.project.maps.iter().flat_map(|m| &m.layers).filter(|l| l.name == layer).count();
            let Some(i) = s.project.shared.iter_mut().find(|i| i.id == *id && i.remote.as_ref().is_some_and(|r| r.dataset_key == *key))
            else {
                return Err(format!(
                    "{layer}: its shared item {id} was taken out while Analyze ran, so no dataset key is recorded; run share.analyzeGeoLens again"
                ));
            };
            let renamed = i.source != layer;
            let moved =
                i.remote.as_ref().is_some_and(|r| r.connection != connection || (&r.map, r.layer_id) != (&at.0, Some(at.1))) || renamed;
            if let Some(r) = i.remote.as_mut() {
                r.connection = connection.to_string();
                (r.map, r.layer_id) = (at.0.clone(), Some(at.1));
            }
            // Named for its layer as it is now, so the next publish finds it after a rename.
            (i.source, i.name) = (layer.to_string(), layer.to_string());
            if renamed && named == 1 {
                // The renamed layer's Analyze without the item made one; kept, it would make the
                // name ambiguous. With another layer of the name, the item may be that layer's, so
                // it stays. Only one never published goes: a create's apply answers no dataset id,
                // so a pending one has a key on the server and only its project set.
                s.project.shared.retain(|o| {
                    o.id == *id
                        || !(o.kind == KIND
                            && o.source == layer
                            && o.remote
                                .as_ref()
                                .is_some_and(|r| r.project.is_empty() && r.dataset_id.is_none() && same_server(&r.server, server)))
                });
            }
            if moved {
                s.mark_unsaved();
            }
            return Ok((*id, key.clone()));
        }
        let key = new_key()?;
        crate::cmd::sharing::make_room(s)?;
        // Above every id Undo and Redo can bring back: this item has no undo step of its own.
        let id = s.highest_shared_id().saturating_add(1);
        let t = crate::cmd::sharing::now();
        s.project.shared.push(SharedItem {
            id,
            kind: KIND.into(),
            name: layer.to_string(),
            source: layer.to_string(),
            path: String::new(),
            created: t,
            updated: t,
            bytes,
            this_session: true,
            remote: Some(RemoteItem {
                server: server.to_string(),
                connection: connection.to_string(),
                dataset_key: key.clone(),
                dataset_id: None,
                project: String::new(),
                map: at.0.clone(),
                layer_id: Some(at.1),
            }),
        });
        s.mark_unsaved();
        Ok((id, key))
    }

    fn wrote(answer: Value, notes: Notes, then: Option<Then>) -> Wrote {
        Wrote {
            answer,
            notes,
            diagnostics: Vec::new(),
            refused_notes: Default::default(),
            written_path: None,
            download: None,
            then,
            #[cfg(not(target_arch = "wasm32"))]
            owner: None,
            #[cfg(not(target_arch = "wasm32"))]
            crs_used: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            crs_converted: Vec::new(),
        }
    }

    /// An optional true or false.
    fn flag(p: &Value, key: &str) -> Result<bool, String> {
        match p.get(key) {
            None | Some(Value::Null) => Ok(false),
            Some(v) => v.as_bool().ok_or_else(|| format!("{key} must be true or false")),
        }
    }

    /// The warning codes `accept` lists.
    fn accepted(p: &Value) -> Result<Vec<String>, String> {
        let Some(v) = p.get("accept").filter(|v| !v.is_null()) else { return Ok(Vec::new()) };
        let list = v.as_array().ok_or("accept must be a list of warning codes, such as [\"A053\"]")?;
        if list.len() > MAX_ACCEPT {
            return Err(format!("accept lists at most {MAX_ACCEPT} codes"));
        }
        list.iter()
            .map(|c| {
                c.as_str()
                    .map(str::trim)
                    .filter(|c| c.len() == 4 && c.starts_with('A') && c.chars().skip(1).all(|d| d.is_ascii_digit()))
                    .map(str::to_string)
                    .ok_or_else(|| "accept lists warning codes such as \"A053\"".to_string())
            })
            .collect()
    }

    /// A coded message on a manifest entry.
    struct Message {
        code: String,
        severity: String,
        text: String,
    }

    impl Message {
        fn all(entry: &Value) -> Vec<Message> {
            let text = |m: &Value, key: &str| m.get(key).and_then(Value::as_str).unwrap_or("").chars().take(1000).collect::<String>();
            entry
                .get("messages")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .map(|m| {
                            let fix = text(m, "fix");
                            let message = text(m, "message");
                            Message {
                                code: text(m, "code"),
                                severity: text(m, "severity"),
                                text: if fix.is_empty() { message } else { format!("{message} {fix}") },
                            }
                        })
                        .collect()
                })
                .unwrap_or_default()
        }

        fn said(&self, server: &str) -> String {
            if self.code.is_empty() { format!("{server}: {}", self.text) } else { format!("{server}: {} ({})", self.text, self.code) }
        }
    }

    /// The first `most` of `lines`, then how many more `what` there were.
    fn at_most(mut lines: Vec<String>, most: usize, what: &str) -> Vec<String> {
        if lines.len() > most {
            let more = lines.len() - most;
            lines.truncate(most);
            lines.push(format!("{more} more {what} not shown"));
        }
        lines
    }

    /// The result for dataset `key` in a manifest's answer.
    fn entry_for(answer: &[u8], key: &str) -> Result<Value, String> {
        let v: Value = serde_json::from_slice(answer).map_err(|_| "the server's answer to the manifest isn't JSON".to_string())?;
        v.get("results")
            .and_then(Value::as_array)
            .and_then(|r| r.iter().find(|e| e.get("dataset_key").and_then(Value::as_str) == Some(key)))
            .cloned()
            .ok_or_else(|| "the server's answer to the manifest has no result for the dataset".into())
    }

    /// Why the server refused an entry, with what to do about a key that isn't the caller's (A050,
    /// or before GeoLens 1.37 the message alone).
    fn refusal(server: &str, entry: &Value) -> String {
        let messages = Message::all(entry);
        let errors: Vec<String> = entry
            .get("errors")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(|e| e.chars().take(1000).collect()).collect())
            .unwrap_or_default();
        let mut said: Vec<String> = messages.iter().filter(|m| m.severity == "error").map(|m| m.said(server)).collect();
        said.extend(errors.iter().map(|e| format!("{server}: {e}")));
        said = at_most(said, 20, "refusal(s)");
        if said.is_empty() {
            said.push(format!(
                "{server}: {}",
                entry.get("message").and_then(Value::as_str).unwrap_or("refused").chars().take(1000).collect::<String>()
            ));
        }
        let key_refused = messages.iter().any(|m| m.code == "A050")
            || errors.iter().any(|e| e.contains("key belongs to a dataset or apply you don't own"));
        let mut text = format!("Nothing was published. {}", said.join("; "));
        if key_refused {
            text.push_str(
                ". The dataset key belongs to someone else's dataset: publish as new (share.analyzeGeoLens with \"asNew\": true, then share.publishGeoLens with the \"item\" it answers)",
            );
        }
        text
    }

    /// What the server's job did, once it ended or was followed long enough.
    enum Ended {
        /// The job failed: why.
        Failed(String),
        Complete {
            dataset: Option<String>,
            warnings: Vec<String>,
        },
        Held {
            dataset: Option<String>,
        },
        Running,
    }

    /// Follows job `job` until it ends. The manifest is applied by then, so Cancel stops following
    /// it, not the publish; an error is the following's own, not the job's.
    fn follow(bound: &str, api: &str, job: &str) -> Result<Ended, String> {
        let url = logins::inherit(bound, &format!("{api}/jobs/status/"));
        let body = json!({"job_ids": [job]}).to_string();
        let start = web_time::Instant::now();
        let stopped = || rustgis_data::progress::check().is_err();
        loop {
            if stopped() {
                return Ok(Ended::Running);
            }
            let posted = cache::post_named_blocking(&url, cache::Body::Json(&body), WAIT)?;
            let v: Value = serde_json::from_slice(&posted.bytes).map_err(|_| "the server's job status isn't JSON".to_string())?;
            let entry = v
                .get("jobs")
                .and_then(Value::as_array)
                .and_then(|j| j.iter().find(|e| e.get("id").and_then(Value::as_str) == Some(job)))
                .ok_or("the server's job status doesn't list the job")?;
            let dataset = entry.get("dataset_id").and_then(Value::as_str).map(str::to_string);
            if entry.pointer("/refresh_run/status").and_then(Value::as_str) == Some("blocked") {
                return Ok(Ended::Held { dataset });
            }
            match entry.get("status").and_then(Value::as_str).unwrap_or("running") {
                "complete" => {
                    let listed = entry.get("warnings").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
                    let warnings: Vec<String> = listed
                        .iter()
                        .filter_map(|w| w.get("message").or_else(|| w.get("kind")).and_then(Value::as_str))
                        .map(|t| t.chars().take(1000).collect())
                        .collect();
                    let untold = listed.len() - warnings.len();
                    let mut warnings = at_most(warnings, 50, "warning(s)");
                    if untold > 0 {
                        warnings.push(format!("{untold} more warning(s) without a message"));
                    }
                    return Ok(Ended::Complete { dataset, warnings });
                }
                // GeoLens's ended statuses: a job split into one per layer goes on in those, and
                // `not_found` is a job the login can't read, or no longer can.
                "fanned_out" => return Ok(Ended::Running),
                ended @ ("failed" | "cancelled" | "not_found") => {
                    let code = entry.get("error_code").and_then(Value::as_str).map(|c| format!(" ({c})")).unwrap_or_default();
                    return Ok(Ended::Failed(format!("{ended}{code}")));
                }
                // `pending`, `running`, or one a later GeoLens adds: followed until it ends.
                _ => {}
            }
            if start.elapsed() >= FOLLOW_FOR {
                return Ok(Ended::Running);
            }
            let until = web_time::Instant::now() + POLL;
            while web_time::Instant::now() < until && !stopped() {
                std::thread::sleep(POLL.min(std::time::Duration::from_millis(100)));
            }
        }
    }

    pub(super) fn publish_work(s: &Session, p: &Value) -> Result<Work, String> {
        if flag(p, "asNew")? {
            return Err("asNew is share.analyzeGeoLens's: run it with \"asNew\": true, then publish with the \"item\" it answers".into());
        }
        let plan = plan(s, p, false)?;
        let accept = accepted(p)?;
        let update = flag(p, "update")?;
        let project = plan.project.clone().ok_or(UNSAVED)?;
        let layer = plan.layer.name.clone();
        if plan.on_server.is_some() {
            return Err(format!(
                "{layer} was read from this GeoLens server, so it is already there: nothing is uploaded (publish.onServer)"
            ));
        }
        let item = plan.item.clone().ok_or_else(|| {
            format!("run share.analyzeGeoLens for {layer} first: it records the shared item and the dataset key every publish of it sends")
        })?;
        if item.source != layer {
            return Err(format!(
                "shared item {} is {}'s: to publish {layer} to its dataset, run share.analyzeGeoLens for {layer} with \"item\": {} first",
                item.id, item.source, item.id
            ));
        }
        sendable(Some(&item))?;
        let remote = item.remote.clone().ok_or("the shared item wasn't published to GeoLens")?;
        if !remote.project.is_empty() && remote.project != project && !update {
            return Err(format!(
                "{layer} was last published to this dataset from {}, and this project is {project}: publish with \"update\": true to update that dataset from here, or publish it as new (share.analyzeGeoLens with \"asNew\": true, then share.publishGeoLens with the \"item\" it answers)",
                remote.project
            ));
        }
        let file_name = Path::new(&project).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(Box::new(move || {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            if !saved_with(Path::new(&project), item.id, &remote.dataset_key)? {
                return Err(UNSAVED.into());
            }
            let caps = capabilities(&plan.bound)?;
            let server = plan.api.clone();
            let dir = Scratch::new()?;
            let exported = export(&plan, caps.ext, &dir)?;
            if exported.features == 0 {
                return Err(format!("{layer} has no features with a shape to publish (publish.empty)"));
            }
            if let Some(max) = caps.max_bytes.filter(|max| exported.bytes > *max) {
                return Err(format!("{}: {} bytes, more than the {max} the server takes (publish.size)", exported.name, exported.bytes));
            }
            let posted = cache::post_named_blocking(
                &logins::inherit(&plan.bound, &format!("{server}/ingest/upload")),
                cache::Body::File { field: "file", name: &exported.name, path: &exported.path },
                UPLOAD_WAIT,
            )?;
            drop(dir);
            let job = serde_json::from_slice::<Value>(&posted.bytes)
                .ok()
                .and_then(|v| v.get("job_id").and_then(Value::as_str).map(str::to_string))
                .filter(|j| !j.is_empty() && j.len() <= 64 && j.chars().all(|c| c.is_ascii_hexdigit() || c == '-'))
                .ok_or("the server's answer to the upload has no job id")?;
            let digest = posted.sha256.ok_or("the upload's digest is missing")?;
            let checksum = format!("sha256:{}", digest.iter().map(|b| format!("{b:02x}")).collect::<String>());
            // The upload, cancelled when nothing will use it; best effort, as the server drops an
            // unclaimed upload itself in time.
            let cancel = || {
                let url = logins::inherit(&plan.bound, &format!("{server}/jobs/{job}/cancel"));
                let _ = cache::post_named_blocking(&url, cache::Body::Json("{}"), WAIT);
            };
            let manifest = |dry_run: bool| {
                json!({
                    "manifest_version": "2",
                    "catalog": {"title": plan.catalog.chars().take(200).collect::<String>()},
                    "client": {"id": "rustgis", "version": env!("CARGO_PKG_VERSION"), "app": concat!("RustGIS ", env!("CARGO_PKG_VERSION")), "project": file_name},
                    "dry_run": dry_run,
                    "datasets": [{
                        "key": remote.dataset_key,
                        "title": layer.chars().take(500).collect::<String>(),
                        "sources": [{"type": "vector", "uri": format!("upload:{job}"), "checksum": checksum}],
                        "publication": {"intent": caps.intent},
                    }],
                })
                .to_string()
            };
            let apply_url = logins::inherit(&plan.bound, &format!("{server}/ingest/manifest/apply"));
            let mut notes = exported.notes;
            let dry = match cache::post_named_blocking(&apply_url, cache::Body::Json(&manifest(true)), WAIT)
                .and_then(|a| entry_for(&a.bytes, &remote.dataset_key))
            {
                Ok(entry) => entry,
                Err(e) => {
                    cancel();
                    return Err(e);
                }
            };
            let messages = Message::all(&dry);
            if dry.get("action").and_then(Value::as_str) == Some("error") || messages.iter().any(|m| m.severity == "error") {
                cancel();
                return Err(refusal(&server, &dry));
            }
            let unaccepted: Vec<&Message> = messages.iter().filter(|m| m.severity == "warning" && !accept.contains(&m.code)).collect();
            if !unaccepted.is_empty() {
                cancel();
                let mut codes: Vec<String> = unaccepted.iter().filter(|m| !m.code.is_empty()).map(|m| format!("\"{}\"", m.code)).collect();
                codes.sort();
                codes.dedup();
                let said = at_most(unaccepted.iter().map(|m| m.said(&server)).collect(), 20, "warning(s)");
                let then = if unaccepted.iter().any(|m| m.code.is_empty()) {
                    "A warning without a code can't be accepted: change what it names and publish again".to_string()
                } else {
                    format!("Publish again with \"accept\": [{}] to go ahead", codes.join(", "))
                };
                return Err(format!(
                    "Nothing was published: the dry run warns. {}. {then}, or publish it as new (share.analyzeGeoLens with \"asNew\": true, then share.publishGeoLens with the \"item\" it answers)",
                    said.join("; "),
                ));
            }
            if let Err(e) = rustgis_data::progress::check() {
                cancel();
                return Err(e.to_string());
            }
            let applied = match cache::post_named_blocking(&apply_url, cache::Body::Json(&manifest(false)), WAIT) {
                Ok(a) => entry_for(&a.bytes, &remote.dataset_key)?,
                Err(e) => {
                    // Refused by the server: nothing claimed the upload. With no answer at all, it may have.
                    if e.starts_with("http status:") {
                        cancel();
                    }
                    return Err(e);
                }
            };
            let action = applied.get("action").and_then(Value::as_str).unwrap_or("").to_string();
            if action == "error" || Message::all(&applied).iter().any(|m| m.severity == "error") {
                cancel();
                return Err(refusal(&server, &applied));
            }
            for said in at_most(Message::all(&applied).iter().map(|m| m.said(&server)).collect(), 50, "message(s)") {
                notes.push(said);
            }
            let given_link = applied.pointer("/links/page").and_then(Value::as_str).map(str::to_string);
            let mut dataset = applied.get("dataset_id").and_then(Value::as_str).map(str::to_string);
            let their_job = applied.get("job_id").and_then(Value::as_str).map(str::to_string);
            // Answered by an earlier job, or unchanged: this upload isn't used. A create or update
            // naming no job used it.
            let followed = their_job.as_deref().or((action != "skip").then_some(job.as_str()));
            if followed != Some(job.as_str()) {
                cancel();
            }
            if action == "create"
                && let Some(before) = &remote.dataset_id
            {
                notes.push(format!(
                    "{server}: the dataset {layer} was published to before ({before}) is gone, so this publish made a new one"
                ));
            }
            let mut status = match action.as_str() {
                "skip" if applied.get("job_pending").and_then(Value::as_bool) == Some(true) => "pending",
                "skip" => "unchanged",
                "blocked" => "held",
                "create" => "created",
                _ => "updated",
            };
            let mut failed = None;
            if matches!(action.as_str(), "create" | "update") || status == "pending" {
                match followed.map_or(Ok(Ended::Running), |f| follow(&plan.bound, &server, f)).unwrap_or_else(|e| {
                    notes.push(format!(
                        "{server}: the publish was sent, but how its import is going couldn't be read ({e}); see the dataset's page"
                    ));
                    Ended::Running
                }) {
                    Ended::Failed(why) => {
                        failed = Some(format!("{server}: the publish was sent, but the server's import job ended {why}"));
                    }
                    Ended::Complete { dataset: d, warnings } => {
                        dataset = d.or(dataset);
                        notes.extend(warnings.into_iter().map(|w| Note::plain(format!("{server}: {w}"))));
                        if status == "pending" {
                            status = "updated";
                        }
                    }
                    Ended::Held { dataset: d } => {
                        dataset = d.or(dataset);
                        status = "held";
                    }
                    Ended::Running => status = "pending",
                }
            }
            if status == "held" {
                notes.push(format!(
                    "{server}: the replacement changes the dataset's columns, so it is held for review; accept it on the dataset's page"
                ));
            }
            let link = dataset.as_deref().and_then(|d| page(&server, d, given_link.as_deref()));
            let answer = json!({"layer": layer, "server": server, "status": status, "datasetId": dataset, "link": link, "bytes": exported.bytes, "features": exported.features});
            let inner = exported.then;
            let (id, key, connection) = (item.id, remote.dataset_key.clone(), plan.connection.clone());
            let created = action == "create";
            let bytes = usize::try_from(exported.bytes).unwrap_or(usize::MAX);
            let then: Then = Box::new(move |s: &mut Session, out: &mut Value| {
                if let Some(inner) = inner {
                    inner(s, out)?;
                }
                let live = s.project.shared.iter_mut().find(|i| i.id == id && i.remote.as_ref().is_some_and(|r| r.dataset_key == key));
                match live {
                    Some(i) => {
                        if let Some(r) = i.remote.as_mut() {
                            // A create replaces a dataset that is gone: its id and page go with it.
                            r.dataset_id = if created { dataset.clone() } else { dataset.clone().or(r.dataset_id.take()) };
                            r.project = project.clone();
                            r.connection = connection;
                        }
                        if created {
                            i.path = link.clone().unwrap_or_default();
                        }
                        // The server took the apply, and a failed job can be retried there with this
                        // key, so even then the item stays marked as sent.
                        if failed.is_none() {
                            i.path = link.clone().unwrap_or_else(|| i.path.clone());
                            (i.source, i.name) = (layer.clone(), layer.clone());
                            (i.updated, i.bytes, i.this_session) = (crate::cmd::sharing::now(), bytes, true);
                        }
                        s.mark_unsaved();
                    }
                    None => {
                        s.warn(format!("{layer} was published, but its shared item was removed meanwhile; its dataset key is gone with it"))
                    }
                }
                if let Some(why) = failed {
                    return Err(why);
                }
                let to = link.clone().unwrap_or_else(|| server.clone());
                s.notify_written(match status {
                    "unchanged" => format!("{layer} is unchanged on GeoLens: {to}"),
                    "pending" => format!("{layer} was sent to GeoLens, which is still importing it: {to}"),
                    "held" => format!("{layer} was sent to GeoLens and is held for review: {to}"),
                    _ => format!("Published {layer} to GeoLens: {to}"),
                });
                out["item"] = json!(id);
                Ok(())
            });
            Ok(wrote(answer, notes, Some(then)))
        }))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn keys_and_addresses() {
            let key = new_key().unwrap();
            assert!(valid_key(&key) && key.starts_with("rustgis-") && key.len() == 44, "{key}");
            assert_ne!(key, new_key().unwrap());
            assert!(!valid_key("") && !valid_key("-a") && !valid_key("A") && !valid_key(&"a".repeat(129)));
            assert!(same_server("https://GIS.example.org/api", "https://gis.example.org/api"));
            assert!(!same_server("https://gis.example.org/api", "https://gis.example.org:8443/api"));
            assert!(!same_server("https://gis.example.org/api", "https://gis.example.org/other/api"));
            assert_eq!(
                dataset_on("https://gis.example.org/api/collections/3f6c-2a/items?limit=1000", "https://gis.example.org/api").as_deref(),
                Some("3f6c-2a")
            );
            assert_eq!(dataset_on("https://other.example.org/api/collections/3f6c/items", "https://gis.example.org/api"), None);
            assert_eq!(dataset_on("https://gis.example.org/apix/collections/3f6c/items", "https://gis.example.org/api"), None);
            let api = "https://gis.example.org/api";
            assert_eq!(
                page(api, "d1", Some("https://gis.example.org/datasets/d1?tab=map")).as_deref(),
                Some("https://gis.example.org/datasets/d1?tab=map")
            );
            for id in ["", "../admin", "d1?x=1", "d 1", &"a".repeat(101)] {
                assert_eq!(page(api, id, None), None, "{id:?}");
            }
            for given in [
                None,
                Some("https://elsewhere.example.org/datasets/d1"),
                Some("javascript:alert(1)"),
                Some("http://gis.example.org/datasets/d1"),
            ] {
                assert_eq!(page(api, "d1", given).as_deref(), Some("https://gis.example.org/datasets/d1"), "{given:?}");
            }
        }
    }
}
