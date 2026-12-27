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
pub use desktop::{MAX_DESCRIPTION, description, reusable_item, same_server, tags};
#[cfg(not(target_arch = "wasm32"))]
use desktop::{analyze_work, publish_work};

pub(super) const PUBLISH_COMMAND: &str = "share.publishGeoLens";
/// How the error of a publish stopped at the server's warnings begins. It asks the user to accept
/// them, so the app says it as a warning, not as a failure.
pub const STOPPED_AT_WARNINGS: &str = "Nothing was published: the server warns. ";
/// How the error of a login GeoLens doesn't take begins: the connection's API key is the way out.
pub const LOGIN: &str = "(publish.login) ";
const DESKTOP: &str =
    "publishing to GeoLens runs in the desktop app, the command line and Python; the browser can't write the file it uploads";
const ANALYZE: &str = r#"{"layer"?: name|id (default: the active layer), "connection": "a saved GeoLens connection's id or name: an OGC API connection to the server's /api address, its API key in the X-Api-Key header", "item"?: "a GeoLens shared item's id (default: the layer's one on that server; needed when two layers or two of its items share the name)", "asNew"?: "true: record a new item with a new dataset key, leaving the earlier one; while both exist, publishes name the item"} → what would be published: features, those the definition query leaves out, fields, format, crs, bytes against the server's limit. Reads the server's capabilities and exports the layer to a temporary file; nothing of the layer is sent. Records the layer's shared item and the dataset key its publishes send"#;
const PUBLISH: &str = r#"{"layer"?: name|id (default: the active layer), "connection": "as share.analyzeGeoLens", "item"?: "as share.analyzeGeoLens", "update"?: "true: update the dataset published from another project file (default: refused)", "accept"?: ["warning codes, such as A053, that the publish goes ahead despite"], "description"?: "the dataset's description, at most 5000 characters (default: a republish keeps the dataset's)", "tags"?: "comma-separated, or a list; at most 100 tags of at most 100 characters, added to the tags the dataset has"} → uploads the layer, has the server check it and stops at a warning not accepted, else publishes it as a private dataset (a republish keeps its sharing) and follows the server's job. Needs a saved project and the item share.analyzeGeoLens recorded"#;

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
        C::new("share.publishGeoLens", "Publish to GeoLens", "Publish › Share As", |s, p| run(s, p, PUBLISH_COMMAND))
            .roles(&[])
            .effects(effects)
            .export("Publish to GeoLens", publish_work)
            .view()
            .params(PUBLISH),
    ]
}

/// The error of a publish GeoLens may have applied: never one a caller can read as not published.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn unconfirmed(why: String) -> String {
    format!("(publish.unconfirmed) GeoLens may have accepted the publish. Check GeoLens before trying again. {why}")
}

/// Opens the connection's login as a request to it would (reading one saved on this computer),
/// then runs the export where it is called. The app opens it before starting the export.
fn run(s: &mut Session, p: &Value, command: &str) -> CmdResult {
    open_login(s, p)?;
    super::exports::write_here(s, p, command)
}

/// Opens the login of the connection `p` names, saying how to give a key it hasn't got.
pub fn open_login(s: &mut Session, p: &Value) -> Result<(), String> {
    use crate::service_logins::{LOGGED_OUT, REQUIRED, is_service, request};
    if let Some(c) = ps(p, "connection").and_then(|key| s.connections.find(key)).cloned()
        && is_service(&c)
        && !c.auth.is_empty()
        && !s.downloads_files()
    {
        request(s, Some(&c.id), &c.address).map_err(|e| match e.as_str() {
            REQUIRED | LOGGED_OUT => format!(
                "{LOGIN}The connection {} has no API key to send. Edit the connection, enter a GeoLens API key and save it (connection.login).",
                c.name
            ),
            _ => e,
        })?;
    }
    Ok(())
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
    use rustgis_map::Map;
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

    /// Layer ids are local to a map. Even an empty namesake can reuse the id after the
    /// original layer is removed, so the saved map name must identify one map on its own.
    fn unique_map<'a>(maps: &'a [Map], name: &str) -> Result<Option<&'a Map>, String> {
        let mut matches = maps.iter().filter(|m| m.name == name);
        let found = matches.next();
        if matches.next().is_some() {
            return Err(format!(
                "which dataset to publish to is unclear: more than one map is named '{name}'. Give the maps distinct names and run share.analyzeGeoLens again."
            ));
        }
        Ok(found)
    }

    /// Undo can restore an item's owner while Analyze runs without changing the target layer.
    fn check_item_owner(maps: &[Map], item: &SharedItem, server: &str, layer: &str, at: (&str, u32)) -> Result<(), String> {
        let n = item.id;
        let r = item.remote.as_ref().filter(|_| item.kind == KIND).ok_or_else(|| format!("shared item {n} wasn't published to GeoLens"))?;
        if !same_server(&r.server, server) {
            return Err(format!("shared item {n} was published to {}; name a connection to that server", r.server));
        }
        let recorded = match r.layer_id {
            Some(id) => unique_map(maps, &r.map)?.and_then(|m| Some((m, m.layer(id)?))),
            None => None,
        };
        let owner = match recorded {
            Some((m, l)) => ((m.name.as_str(), l.id) != at).then_some((m, l)),
            // Its map may only have been renamed, or copied before it was removed, so the layer is
            // looked for by the item's name. A layer of that name may take the item itself, unless
            // another one has the recorded id too: ids are per map, so either could be the layer.
            None => maps.iter().flat_map(|m| m.layers.iter().map(move |l| (m, l))).find(|(m, l)| {
                (m.name.as_str(), l.id) != at && l.name == item.source && (item.source != layer || r.layer_id == Some(l.id))
            }),
        };
        if let Some((map, _)) = owner.filter(|_| recorded.is_none() && item.source == layer) {
            return Err(format!(
                "shared item {n} matches two layers named {layer}: this one (map {}) and a layer still in the project (map {}). Rename or remove the one it isn't for, or publish this one as new (share.analyzeGeoLens with \"asNew\": true, then share.publishGeoLens with the \"item\" it answers)",
                at.0, map.name
            ));
        }
        if let Some((map, owner)) = owner {
            return Err(format!(
                "shared item {n} is {}'s, a layer still in the project (map {}): name {layer}'s own item, or publish it as new (share.analyzeGeoLens with \"asNew\": true, then share.publishGeoLens with the \"item\" it answers)",
                owner.name, map.name
            ));
        }
        Ok(())
    }

    /// The one item on `server` recorded for a layer named as layer `id` of the map in view whose own
    /// layer or map was renamed or removed since: Analyze takes it for this layer when it is named.
    pub fn reusable_item(s: &Session, server: &str, id: u32) -> Option<u32> {
        let map = s.map();
        let layer = map.layer(id)?;
        let mut free = s.project.shared.iter().filter(|i| {
            i.source == layer.name
                && i.remote.as_ref().is_some_and(|r| r.layer_id.is_some())
                && check_item_owner(&s.project.maps, i, server, &layer.name, (&map.name, id)).is_ok()
        });
        let found = free.next()?.id;
        free.next().is_none().then_some(found)
    }

    /// What both commands read; `as_new` is Analyze's "asNew", which lets an unclear item go.
    fn plan(s: &Session, p: &Value, as_new: bool) -> Result<Plan, String> {
        if s.downloads_files() {
            return Err(DESKTOP.into());
        }
        let id = s.layer_id(p)?;
        let map = s.map().name.as_str();
        let layer = unique_map(&s.project.maps, map)?.and_then(|m| m.layer(id)).ok_or("no such layer")?;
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
                    && r.layer_id.is_some_and(|l| r.map.is_empty() || (r.map.as_str(), l) != (map, layer.id))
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
                check_item_owner(&s.project.maps, i, &api, &layer.name, (map, layer.id))?;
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
    pub fn same_server(a: &str, b: &str) -> bool {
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
        let fetched = cache::download_blocking_with_origin(bound).map_err(refused_request)?;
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
        let me = v.get("me").filter(|m| m.is_object()).ok_or_else(bad_key)?;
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

    /// The server doesn't know the connection's login.
    fn bad_key() -> String {
        format!(
            "{}GeoLens didn't accept the connection's API key: it may be missing, mistyped, expired or revoked. Edit the connection, enter a working key and save it (connection.login).",
            super::LOGIN
        )
    }

    /// The error `e` of a request as the user is told it: a refused login as [`bad_key`], another
    /// refusal by the reason in the server's answer instead of the answer itself.
    fn refused_request(e: String) -> String {
        let Some(status) = cache::http_status(&e) else { return e };
        if status == 401 {
            return bad_key();
        }
        // The answer comes without its braces and brackets, so a list's first word looks like a text.
        let reason = e.split_once("\"detail\":").and_then(|(_, rest)| {
            let mut read = serde_json::Deserializer::from_str(rest).into_iter::<String>();
            let reason = read.next()?.ok()?;
            let after = rest.get(read.byte_offset()..)?.trim_start();
            (after.is_empty() || after.starts_with(',')).then_some(reason)
        });
        match reason {
            Some(reason) => format!("GeoLens refused the request: {} (http status {status})", one_line(&reason, 1000)),
            None => e,
        }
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
        let mut notes: Notes =
            wrote.notes.into_iter().filter(|n| n.text != exported).map(|n| n.map_text(|t| t.replace(&full, &name))).collect();
        if ext == "fgb" {
            notes.extend(dates_note(&plan.layer.name, &plan.layer.dataset.fields));
        }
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

    /// What a FlatGeobuf upload does to date fields. None without any.
    pub(super) fn dates_note(layer: &str, fields: &[rustgis_data::Field]) -> Option<Note> {
        let dates = fields.iter().filter(|f| f.ty == rustgis_data::FieldType::Date);
        let dates: Vec<String> = dates.map(|f| format!("'{}'", rustgis_data::loss::shown(&f.name))).collect();
        let what = if dates.len() == 1 { "1 date field arrives".to_string() } else { format!("{} date fields arrive", dates.len()) };
        (!dates.is_empty()).then(|| {
            let listed = at_most(dates, 20, "field(s)").join(", ");
            Note::loss(
                rustgis_data::loss::LossCode::ChangedDateType,
                format!("{layer}: {what} as a date and time at midnight UTC, as FlatGeobuf has no date type: {listed}"),
            )
        })
    }

    /// The most fields of a dataset GeoLens takes titles for.
    const MAX_TITLED: usize = 500;
    /// The most characters of a title GeoLens takes.
    const MAX_TITLE: usize = 500;

    /// The aliases of `fields` as the manifest's `attributes`, the titles GeoLens shows for them, and
    /// what to say when it doesn't take them all.
    pub(super) fn titles(fields: &[rustgis_data::Field]) -> (Vec<Value>, Option<String>) {
        let mut titles: Vec<Value> = fields
            .iter()
            .filter_map(|f| {
                let alias: String = f.alias.as_deref()?.trim().chars().map(on_one_line).take(MAX_TITLE).collect();
                (!alias.is_empty() && alias != f.name).then(|| json!({"source_name": f.name, "title": alias}))
            })
            .collect();
        let past = titles.len().saturating_sub(MAX_TITLED);
        titles.truncate(MAX_TITLED);
        let left = (past > 0).then(|| {
            format!("{past} field alias(es) aren't published, so GeoLens shows those fields' names: it takes {MAX_TITLED} for a dataset")
        });
        (titles, left)
    }

    pub(super) fn analyze_work(s: &Session, p: &Value) -> Result<Work, String> {
        let as_new = flag(p, "asNew")?;
        let mut plan = plan(s, p, as_new)?;
        let earlier = if as_new { plan.item.take().map(|i| i.id) } else { None };
        sendable(plan.item.as_ref())?;
        let map = s.map().name.clone();
        let original = crate::policy::LayerKey::of(s.map(), &plan.layer);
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
            let fields: Vec<Value> = plan
                .layer
                .dataset
                .fields
                .iter()
                .map(|f| json!({"name": f.name, "type": f.ty.label(), "alias": f.alias, "timeZone": f.zone}))
                .collect();
            notes.push(format!("{layer}: fields hidden in the attribute table are published too"));
            notes.extend(titles(&plan.layer.dataset.fields).1.map(|left| Note::plain(format!("{layer}: {left}"))));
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
                // A map switch is harmless, but the saved name must still identify the original map.
                let current = unique_map(&s.project.maps, &at.0)?.and_then(|m| {
                    let l = m.layer(at.1).filter(|l| l.name == layer)?;
                    Some(crate::policy::LayerKey::of(m, l))
                });
                if current != Some(original) {
                    return Err(format!("{layer} or its map was renamed or removed while Analyze ran. Run share.analyzeGeoLens again."));
                }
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
            check_item_owner(&s.project.maps, i, server, layer, (&at.0, at.1))?;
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

    /// Marks item `id` as sent to the server from `project`, once the server may have applied it.
    /// The key, not the project it is in, says it is the item: the project may have been reopened.
    fn mark_sent<'a>(s: &'a mut Session, id: u32, key: &str, project: &str, connection: &str) -> Option<&'a mut SharedItem> {
        let at = s.project.shared.iter().position(|i| i.id == id && i.remote.as_ref().is_some_and(|r| r.dataset_key == key))?;
        s.mark_unsaved();
        let item = s.project.shared.get_mut(at)?;
        if let Some(r) = item.remote.as_mut() {
            (r.project, r.connection) = (project.to_string(), connection.to_string());
        }
        Some(item)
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
                    .filter(|c| acceptable(c))
                    .map(str::to_string)
                    .ok_or_else(|| "accept lists warning codes such as \"A053\"".to_string())
            })
            .collect()
    }

    /// The most characters of a dataset's description GeoLens takes.
    pub const MAX_DESCRIPTION: usize = 5000;
    /// The most characters of a tag GeoLens takes.
    const MAX_TAG: usize = 100;
    /// The most tags sent. GeoLens sets no limit of its own.
    const MAX_TAGS: usize = 100;

    /// `text` as GeoLens takes it: its lines kept and other control characters made spaces.
    fn cleaned(text: &str) -> String {
        let clean: String = text.replace("\r\n", "\n").chars().map(|c| if c == '\n' { c } else { on_one_line(c) }).collect();
        clean.trim().to_string()
    }

    /// The description to send for `text`, empty when there is none, or why it is refused: it has
    /// more than `most` characters.
    pub fn description(text: &str, most: usize) -> Result<String, String> {
        let clean = cleaned(text);
        match clean.chars().count() {
            n if n > most => Err(format!("The description has {n} characters. The limit is {most}.")),
            _ => Ok(clean),
        }
    }

    /// The comma-separated tags of `text`, each once, or why they are refused.
    pub fn tags(text: &str) -> Result<Vec<String>, String> {
        each_tag(text.split(','))
    }

    /// The tags of a list, each once, or why they are refused: a tag can't hold a comma.
    fn listed_tags(list: &[&str]) -> Result<Vec<String>, String> {
        if let Some((i, tag)) = list.iter().enumerate().find(|(_, tag)| tag.contains(',')) {
            return Err(format!("Tag {} (\"{}\") has a comma. Give each tag as an entry of its own.", i + 1, one_line(tag, MAX_TAG)));
        }
        each_tag(list.iter().copied())
    }

    /// `tags` as they are sent. GeoLens keeps tags in lower case, so two that differ only in case
    /// are one.
    fn each_tag<'a>(tags: impl Iterator<Item = &'a str>) -> Result<Vec<String>, String> {
        let mut seen = std::collections::HashSet::new();
        let tags: Vec<String> =
            tags.map(|tag| cleaned(&tag.replace('\n', " "))).filter(|tag| !tag.is_empty() && seen.insert(tag.to_lowercase())).collect();
        if tags.len() > MAX_TAGS {
            return Err(format!("There are {} tags. The limit is {MAX_TAGS}.", tags.len()));
        }
        if let Some((i, n)) = tags.iter().map(|tag| tag.chars().count()).enumerate().find(|(_, n)| *n > MAX_TAG) {
            return Err(format!("Tag {} has {n} characters. The limit for a tag is {MAX_TAG}.", i + 1));
        }
        Ok(tags)
    }

    /// The description and tags a publish sends.
    fn details(p: &Value) -> Result<(String, Vec<String>), String> {
        let about = match p.get("description") {
            None | Some(Value::Null) => String::new(),
            Some(v) => description(v.as_str().ok_or("description must be text")?, MAX_DESCRIPTION)?,
        };
        const TAGS: &str = "tags must be comma-separated text or a list of text";
        let tagged = match p.get("tags") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(list)) => listed_tags(&list.iter().map(Value::as_str).collect::<Option<Vec<_>>>().ok_or(TAGS)?)?,
            Some(v) => tags(v.as_str().ok_or(TAGS)?)?,
        };
        Ok((about, tagged))
    }

    /// Whether `code` is one `accept` takes: `A` and three digits.
    fn acceptable(code: &str) -> bool {
        code.len() == 4 && code.starts_with('A') && code.chars().skip(1).all(|d| d.is_ascii_digit())
    }

    /// A coded message on a manifest entry.
    struct Message {
        code: String,
        severity: String,
        text: String,
    }

    impl Message {
        fn all(entry: &Value) -> Vec<Message> {
            let text = |m: &Value, key: &str| one_line(m.get(key).and_then(Value::as_str).unwrap_or(""), 1000);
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

    /// A publish sends one dataset, so only one result can answer it.
    fn entry_for(answer: &[u8], key: &str, dry_run: bool) -> Result<Value, String> {
        let v: Value = serde_json::from_slice(answer).map_err(|_| "the server's answer to the manifest isn't JSON".to_string())?;
        let entry = v
            .get("results")
            .and_then(Value::as_array)
            .filter(|r| r.len() == 1)
            .and_then(|r| r.first())
            .filter(|e| e.get("dataset_key").and_then(Value::as_str) == Some(key))
            .ok_or("GeoLens did not return exactly one result for this dataset")?;
        match entry.get("action").and_then(Value::as_str) {
            // A real refusal isn't accepted, so only what it answers is checked.
            Some("error") if v.get("dry_run").and_then(Value::as_bool) != Some(dry_run) => {
                Err("GeoLens answered with an error, but not to the request sent: its dry_run doesn't match.".into())
            }
            Some("error") => Ok(entry.clone()),
            Some("create" | "update" | "skip" | "blocked") => {
                if v.get("dry_run").and_then(Value::as_bool) != Some(dry_run) || v.get("accepted").and_then(Value::as_bool) != Some(true) {
                    return Err("GeoLens did not confirm the requested manifest operation.".into());
                }
                Ok(entry.clone())
            }
            _ => Err("the server's answer to the manifest has no recognized action for the dataset".into()),
        }
    }

    /// Why the server refused an entry, with what to do about a key that isn't the caller's (A050,
    /// or before GeoLens 1.37 the message alone).
    fn refusal(server: &str, entry: &Value) -> String {
        let messages = Message::all(entry);
        let errors: Vec<String> = entry
            .get("errors")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(|e| one_line(e, 1000)).collect())
            .unwrap_or_default();
        let mut said: Vec<String> = messages.iter().filter(|m| m.severity == "error").map(|m| m.said(server)).collect();
        said.extend(errors.iter().map(|e| format!("{server}: {e}")));
        said = at_most(said, 20, "refusal(s)");
        if said.is_empty() {
            said.push(format!("{server}: {}", one_line(entry.get("message").and_then(Value::as_str).unwrap_or("refused"), 1000)));
        }
        const LEGACY_KEY_REFUSAL: &str = "This manifest key belongs to a dataset or apply you don't own. \
            Use a different key, or have the dataset transferred to you first.";
        let key_refused = messages.iter().any(|m| m.code == "A050" && m.severity == "error")
            || (messages.is_empty() && errors.iter().any(|e| e == LEGACY_KEY_REFUSAL));
        // The pane can trust a leading code before the server's text, never a phrase within it.
        let code = if key_refused { "(publish.keytaken) " } else { "" };
        let mut text = format!("Nothing was published. {code}{}", said.join("; "));
        if key_refused {
            text.push_str(
                ". The dataset key belongs to someone else's dataset: publish as new (share.analyzeGeoLens with \"asNew\": true, then share.publishGeoLens with the \"item\" it answers)",
            );
        }
        text
    }

    /// At most `most` characters of the server's `text`, on one line, so it can't pass for a line of
    /// its own. Redacted first: redaction reads a field at the start of a line more strictly.
    fn one_line(text: &str, most: usize) -> String {
        let cut: String = text.chars().take(most).collect();
        rustgis_data::diagnostics::redact(&cut).chars().map(on_one_line).collect()
    }

    /// `c`, or a space for a control character or a line separator.
    fn on_one_line(c: char) -> char {
        if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') { ' ' } else { c }
    }

    /// One warning of a completed import job.
    enum Told {
        Said(String),
        /// It says nothing was lost.
        Nothing,
        /// It has neither a message nor a kind.
        Unknown,
    }

    /// What the import job's warning `w` says: its message, or a sentence for each kind GeoLens
    /// sends. Notices leave JSON out, so another kind is only named.
    fn import_warning(w: &Value) -> Told {
        let text = |key: &str| w.get(key).and_then(Value::as_str).filter(|t| !t.is_empty());
        let said = match (text("message"), text("kind")) {
            (Some(message), _) => one_line(message, 1000),
            (None, Some("mercator_clip")) if lost_nothing(&w["details"]) => return Told::Nothing,
            (None, Some(kind)) => match known_warning(kind, &w["details"]) {
                Some(said) => format!("{said} ({kind})"),
                None => format!("GeoLens gave no readable text for its import warning {}", one_line(kind, 100)),
            },
            (None, None) => return Told::Unknown,
        };
        Told::Said(said.chars().take(1000).collect())
    }

    /// Whether a `mercator_clip` with these `details` checked the shapes and changed none.
    fn lost_nothing(details: &Value) -> bool {
        details["dropped_features"] == 0
            && details["clipped_features"] == 0
            && matches!(details.get("clip_skipped"), None | Some(Value::Bool(false)))
    }

    /// GeoLens's import warning `kind` as a sentence; none for a kind or details not known here.
    fn known_warning(kind: &str, details: &Value) -> Option<String> {
        let count = |key: &str| details[key].as_u64();
        let name = |v: &Value| v.as_str().filter(|n| !n.is_empty()).map(|n| format!("\"{}\"", one_line(n, 63)));
        // The first `most`, and how many more.
        let list = |mut names: Vec<String>, most: usize| {
            let more = names.len().saturating_sub(most);
            names.truncate(most);
            let and = if more > 0 { format!(" and {more} more") } else { String::new() };
            (!names.is_empty()).then(|| format!("{}{and}", names.join(", ")))
        };
        match kind {
            "mercator_clip" => {
                let (dropped, clipped) = (count("dropped_features")?, count("clipped_features")?);
                if (dropped, clipped) == (0, 0) && !details["clip_skipped"].is_boolean() {
                    return None;
                }
                Some(if details["clip_skipped"] == true {
                    "GeoLens didn't check the shapes against Web Mercator's limits (longitude ±180°, latitude ±85.06°), so any outside them may not show on its maps".into()
                } else {
                    format!(
                        "GeoLens keeps shapes within Web Mercator's limits (longitude ±180°, latitude ±85.06°): {dropped} feature(s) outside them lost their shape, and {clipped} crossing them were cut"
                    )
                })
            }
            "zm_dropped" => {
                Some(format!("GeoLens didn't keep the Z or M values of {} feature(s); their X and Y are unchanged", count("features")?))
            }
            "reserved_rename" => {
                let renamed = details.as_array()?.iter();
                let renamed = renamed.filter_map(|d| Some(format!("{} is now {}", name(&d["original"])?, name(&d["renamed"])?))).collect();
                Some(format!("GeoLens renamed fields whose names it can't use: {}", list(renamed, 5)?))
            }
            "dbf_truncation_collision" => {
                let merged = details.as_array()?.iter().filter_map(|d| {
                    let originals = d["originals"].as_array()?.iter().filter_map(name).collect();
                    Some(format!("{} became {}", list(originals, 3)?, name(&d["truncated"])?))
                });
                let merged = list(merged.collect(), 5)?;
                Some(format!("Field names cut to 10 characters came out the same, so fields may have been merged: {merged}"))
            }
            _ => None,
        }
    }

    /// What the server's job did, once it ended or was followed long enough.
    enum Ended {
        /// The job failed: why.
        Failed(String),
        Unconfirmed(&'static str),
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
    fn follow(bound: &str, api: &str, job: &str, expected: Option<&str>) -> Result<Ended, String> {
        let url = logins::inherit(bound, &format!("{api}/jobs/status/"));
        let body = json!({"job_ids": [job]}).to_string();
        let start = web_time::Instant::now();
        rustgis_data::progress::wait("GeoLens is importing it…");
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
            let status = entry.get("status").and_then(Value::as_str).unwrap_or("running");
            if status == "not_found" {
                return Ok(Ended::Unconfirmed("The import job is missing or this login cannot read it."));
            }
            let dataset = entry.get("dataset_id").and_then(Value::as_str).map(str::to_string);
            let held = entry.pointer("/refresh_run/status").and_then(Value::as_str) == Some("blocked");
            if (held || status == "complete") && expected.zip(dataset.as_deref()).is_some_and(|(a, b)| a != b) {
                return Ok(Ended::Unconfirmed("GeoLens named different datasets for the publish and its import job."));
            }
            if held {
                return Ok(Ended::Held { dataset });
            }
            match status {
                "complete" => {
                    let listed = entry.get("warnings").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
                    let told: Vec<Told> = listed.iter().map(import_warning).collect();
                    let untold = told.iter().filter(|t| matches!(t, Told::Unknown)).count();
                    let warnings = told.into_iter().filter_map(|t| if let Told::Said(text) = t { Some(text) } else { None }).collect();
                    let mut warnings = at_most(warnings, 50, "warning(s)");
                    if untold > 0 {
                        warnings.push(format!("{untold} more warning(s) without a message"));
                    }
                    return Ok(Ended::Complete { dataset, warnings });
                }
                // A job split into one per layer goes on in those.
                "fanned_out" => return Ok(Ended::Running),
                ended @ ("failed" | "cancelled") => {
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
        let (about, tagged) = details(p)?;
        let update = flag(p, "update")?;
        let project = plan.project.clone().ok_or(UNSAVED)?;
        let opened = s.opened;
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
        if remote.layer_id.is_some() && remote.map.is_empty() {
            return Err(format!(
                "shared item {} was recorded for a renamed or removed map. To publish {layer} to its dataset, run share.analyzeGeoLens with \"item\": {} first",
                item.id, item.id
            ));
        }
        if !remote.project.is_empty() && remote.project != project && !update {
            return Err(format!(
                "(publish.update) {layer} was last published to this dataset from {}, and this project is {project}: publish with \"update\": true to update that dataset from here, or publish it as new (share.analyzeGeoLens with \"asNew\": true, then share.publishGeoLens with the \"item\" it answers)",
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
            )
            .map_err(refused_request)?;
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
            let mut entry = json!({
                "key": remote.dataset_key,
                "title": layer.chars().take(500).collect::<String>(),
                "sources": [{"type": "vector", "uri": format!("upload:{job}"), "checksum": checksum}],
                "publication": {"intent": caps.intent},
            });
            // On a republish GeoLens keeps what the dataset has for a key left out.
            if !about.is_empty() {
                entry["description"] = json!(about);
            }
            if !tagged.is_empty() {
                entry["metadata"] = json!({"tags": tagged});
            }
            let (titled, untitled) = titles(&plan.layer.dataset.fields);
            if !titled.is_empty() {
                entry["attributes"] = json!(titled);
            }
            let manifest = |dry_run: bool| {
                json!({
                    "manifest_version": "2",
                    "catalog": {"title": plan.catalog.chars().take(200).collect::<String>()},
                    "client": {"id": "rustgis", "version": env!("CARGO_PKG_VERSION"), "app": concat!("RustGIS ", env!("CARGO_PKG_VERSION")), "project": file_name},
                    "dry_run": dry_run,
                    "datasets": [entry],
                })
                .to_string()
            };
            let apply_url = logins::inherit(&plan.bound, &format!("{server}/ingest/manifest/apply"));
            let mut notes = exported.notes;
            notes.extend(untitled.map(|left| Note::plain(format!("{layer}: {left}"))));
            let dry = match cache::post_named_blocking(&apply_url, cache::Body::Json(&manifest(true)), WAIT)
                .map_err(refused_request)
                .and_then(|a| entry_for(&a.bytes, &remote.dataset_key, true))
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
                let then = if unaccepted.iter().any(|m| !acceptable(&m.code)) {
                    "A warning without a code such as A053 can't be accepted: change what it names and publish again".to_string()
                } else if accept.iter().chain(unaccepted.iter().map(|m| &m.code)).collect::<std::collections::HashSet<_>>().len()
                    > MAX_ACCEPT
                {
                    format!(
                        "A publish can accept at most {MAX_ACCEPT} different warning codes: change what the warnings name and publish again"
                    )
                } else {
                    format!("Publish again with \"accept\": [{}] to go ahead", codes.join(", "))
                };
                return Err(format!(
                    "{}{}. {then}, or publish it as new (share.analyzeGeoLens with \"asNew\": true, then share.publishGeoLens with the \"item\" it answers)",
                    super::STOPPED_AT_WARNINGS,
                    said.join("; "),
                ));
            }
            if let Err(e) = rustgis_data::progress::check() {
                cancel();
                return Err(e.to_string());
            }
            // Apply may have committed. Report an uncertain result at completion, where a late
            // Cancel can't replace it with a cancellation of the export.
            let unconfirmed = |why: String| {
                let (id, key, project, connection) = (item.id, remote.dataset_key.clone(), project.clone(), plan.connection.clone());
                let then: Then = Box::new(move |s: &mut Session, _: &mut Value| {
                    mark_sent(s, id, &key, &project, &connection);
                    Err(super::unconfirmed(why))
                });
                wrote(Value::Null, Notes::new(), Some(then))
            };
            let applied = match cache::post_named_blocking(&apply_url, cache::Body::Json(&manifest(false)), WAIT) {
                Ok(a) => match entry_for(&a.bytes, &remote.dataset_key, false) {
                    Ok(entry) => entry,
                    Err(e) => return Ok(unconfirmed(e)),
                },
                Err(e) if matches!(cache::http_status(&e), Some(400 | 401 | 403 | 404 | 405 | 409 | 413 | 415 | 422 | 429)) => {
                    cancel();
                    return Err(refused_request(e));
                }
                // A gateway error or a lost answer can follow a successful apply. The job may own the upload.
                Err(e) => return Ok(unconfirmed(e)),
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
                notes
                    .push(format!("{server}: the dataset {layer} was published to before ({before}) is gone, so GeoLens queued a new one"));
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
                match followed.map_or(Ok(Ended::Running), |f| follow(&plan.bound, &server, f, dataset.as_deref())).unwrap_or_else(|e| {
                    notes.push(format!(
                        "{server}: the publish was sent, but how its import is going couldn't be read ({e}); see the dataset's page"
                    ));
                    Ended::Running
                }) {
                    Ended::Unconfirmed(why) => {
                        dataset = None;
                        failed =
                            Some(format!("(publish.unconfirmed) GeoLens accepted the publish. {why} Check GeoLens before trying again."));
                    }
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
            let mut answer = json!({"layer": layer, "server": server, "status": status, "datasetId": dataset, "link": link, "bytes": exported.bytes, "features": exported.features});
            if !about.is_empty() {
                answer["description"] = json!(about);
            }
            if !tagged.is_empty() {
                answer["tags"] = json!(tagged);
            }
            let inner = exported.then;
            let (id, key, connection) = (item.id, remote.dataset_key.clone(), plan.connection.clone());
            let created = action == "create";
            let project = project.clone();
            let bytes = usize::try_from(exported.bytes).unwrap_or(usize::MAX);
            let then: Then = Box::new(move |s: &mut Session, out: &mut Value| {
                if let Some(inner) = inner {
                    inner(s, out)?;
                }
                let replaced = s.opened != opened;
                match mark_sent(s, id, &key, &project, &connection) {
                    Some(i) => {
                        if let Some(r) = i.remote.as_mut() {
                            // A create replaces a dataset that is gone: its id and page go with it.
                            r.dataset_id = if created { dataset.clone() } else { dataset.clone().or(r.dataset_id.take()) };
                        }
                        if created {
                            i.path = link.clone().unwrap_or_default();
                        }
                        // The server took the apply, and a failed job can be retried there with this
                        // key, so even then the item stays marked as sent.
                        if failed.is_none() {
                            i.path = link.clone().unwrap_or_else(|| i.path.clone());
                            (i.updated, i.bytes, i.this_session) = (crate::cmd::sharing::now(), bytes, true);
                        }
                    }
                    None if replaced => s.warn(format!(
                        "{layer} was sent, but {project} was closed meanwhile, so its shared item doesn't say so. Publish it from there again to update the same dataset"
                    )),
                    None => s.warn(format!("{layer} was sent, but its shared item was removed meanwhile; its dataset key is gone with it")),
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
        fn import_warnings_say_what_and_how_much() {
            let said = |w: Value| match import_warning(&w) {
                Told::Said(text) => text,
                Told::Nothing => "nothing".into(),
                Told::Unknown => "unknown".into(),
            };
            let clip = |dropped: u64, clipped: u64| {
                said(json!({"kind": "mercator_clip", "details": {"dropped_features": dropped, "clipped_features": clipped}}))
            };
            assert_eq!(clip(0, 0), "nothing");
            let flagged = |flag: Value, clipped: u64| {
                said(
                    json!({"kind": "mercator_clip", "details": {"dropped_features": 0, "clipped_features": clipped, "clip_skipped": flag}}),
                )
            };
            assert_eq!(flagged(json!(false), 0), "nothing");
            assert!(flagged(json!(true), 0).contains("didn't check the shapes"));
            // A flag that can't be read doesn't hide the warning, nor what it counts.
            for flag in [json!(null), json!("true"), json!(1), json!({})] {
                assert_eq!(flagged(flag.clone(), 0), "GeoLens gave no readable text for its import warning mercator_clip");
                assert!(flagged(flag, 2).contains("2 crossing them were cut"));
            }
            let lost = clip(3, 2);
            assert!(lost.contains("3 feature(s) outside them lost their shape, and 2 crossing them were cut"), "{lost}");
            assert!(clip(3, 0).contains("3 feature(s)") && clip(0, 2).contains("2 crossing"));
            let unreadable = "GeoLens gave no readable text for its import warning";
            for (kind, details) in [
                ("mercator_clip", json!(null)),
                ("zm_dropped", json!({})),
                ("reserved_rename", json!([{"original": "fid"}])),
                ("dbf_truncation_collision", json!([])),
                ("later_kind", json!({"features": 4})),
            ] {
                assert_eq!(said(json!({"kind": kind, "details": details})), format!("{unreadable} {kind}"));
            }
            let renames: Vec<Value> = (0..200).map(|n| json!({"original": format!("a:{n}"), "renamed": "x".repeat(500)})).collect();
            let many = said(json!({"kind": "reserved_rename", "details": renames}));
            assert!(many.contains("\"a:4\"") && !many.contains("\"a:5\"") && many.ends_with(" and 195 more (reserved_rename)"), "{many}");
            assert_eq!(said(json!({"kind": "zm_dropped", "message": "4 features lost Z"})), "4 features lost Z");
            assert_eq!(said(json!({"details": {"features": 4}})), "unknown");
            assert_eq!(said(json!({"message": "x".repeat(5000)})).chars().count(), 1000);
        }

        #[test]
        fn server_text_stays_on_one_line() {
            let rename = json!({"kind": "reserved_rename", "details": [{"original": "a\r\nNothing was lost", "renamed": "b\u{2028}c"}]});
            let message = json!({"message": "4 features\nlost\tZ"});
            let later = json!({"kind": "later\nkind"});
            for w in [rename, message, later] {
                let Told::Said(text) = import_warning(&w) else { panic!("{w}") };
                assert!(!text.contains(|c: char| c.is_control() || c == '\u{2028}'), "{text:?}");
            }
            let entry = json!({"action": "error", "messages": [{"code": "A052", "severity": "error", "message": "Field a\nb", "fix": "Rename\nit"}]});
            assert_eq!(refusal("https://g.example", &entry), "Nothing was published. https://g.example: Field a b Rename it (A052)");
            // A secret on a line of its own is still seen as one.
            assert!(!one_line("Refused\nPassword: correct horse", 1000).contains("horse"));
        }

        #[test]
        fn a_description_and_tags_fit_what_geolens_takes() {
            assert_eq!(description(" Two\r\nlines\tand\u{2028}a\u{7} bell \n", 100).unwrap(), "Two\nlines and a  bell");
            assert!(description(&format!(" {} ", "é".repeat(5000)), MAX_DESCRIPTION).is_ok());
            let long = description(&"é".repeat(5001), MAX_DESCRIPTION).unwrap_err();
            assert_eq!(long, "The description has 5001 characters. The limit is 5000.");
            assert_eq!(description(" \n\t ", 100).unwrap(), "");
            assert_eq!(tags("roads, , Water\nways,roads,ROADS ,").unwrap(), ["roads", "Water ways"]);
            assert!(tags(&"x".repeat(100)).is_ok());
            assert_eq!(tags(&format!("a,{}", "x".repeat(101))).unwrap_err(), "Tag 2 has 101 characters. The limit for a tag is 100.");
            let numbered = |n: usize| (0..n).map(|n| n.to_string()).collect::<Vec<_>>().join(",");
            assert_eq!(tags(&format!("{},0", numbered(100))).unwrap().len(), 100, "a repeated tag doesn't count");
            assert_eq!(tags(&numbered(101)).unwrap_err(), "There are 101 tags. The limit is 100.");
            assert_eq!(details(&json!({"tags": ["a", " b", "A", ""]})).unwrap().1, ["a", "b"]);
            assert_eq!(details(&json!({"tags": "a, b,a"})).unwrap().1, ["a", "b"]);
            assert_eq!(
                details(&json!({"tags": ["a", "Roads, minor"]})).unwrap_err(),
                "Tag 2 (\"Roads, minor\") has a comma. Give each tag as an entry of its own."
            );
            assert_eq!(details(&json!({"description": null})).unwrap(), (String::new(), Vec::new()));
            assert!(details(&json!({"description": 4})).is_err() && details(&json!({"tags": [4]})).is_err());
        }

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
