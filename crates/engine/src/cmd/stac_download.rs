//! `stac.download`: one asset of each of several STAC items, saved to a folder (#4543). It runs as
//! an export: off the window, with progress by file and Cancel between files and between the chunks
//! of one. Each file is written to disk as it arrives, so none is held in memory and one may be as
//! large as `MAX_FILE`. With `list` it also writes a STAC ItemCollection of what it saved beside the
//! files: a `.json` one, which `stac.addMosaic` reads as one raster layer, or a `.vpc` (a virtual
//! point cloud, each tile's file its `data` asset), which `layer.addData` reads as one LiDAR layer.

use serde_json::Value;

use super::exports::Work;
use crate::{CommandSpec as C, Session};

pub fn commands() -> Vec<C> {
    vec![
        C::new("stac.download", "Download STAC Assets", "Home › Add › Web Data › STAC Search", |s, p| super::exports::write_here(s, p, "stac.download"))
            .roles(&[])
            .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network).with(crate::policy::Effect::Files))
            .export("Download STAC Assets", download_work)
            .opens(open_login)
            .view()
            .params(
                r#"{"items": [STAC items as stac.search returns them, or {"url": an item's address}, each with its own "asset"?: key], "asset"?: key for those without one (default: each item's, as stac.addAsset picks it), "folder": where the files are saved (made when missing; a file already downloaded there from the same address is kept and not fetched again), "list"?: a .json or .vpc file name in the folder (a STAC ItemCollection of the items saved, naming their files: a .json one for stac.addMosaic, a .vpc one, a virtual point cloud of LAS, LAZ or COPC files, for layer.addData; replaces an earlier list of that name, and is refused if the name holds anything else), "connection"?: "as service.add: the saved web-service connection whose login the items and files at its own address are read with (others are read without it; none is sent when it is left out)", "anonymous"?: bool (read without any saved login or implicit credentials)}"#,
            ),
    ]
}

#[cfg(target_arch = "wasm32")]
fn download_work(_: &Session, _: &Value) -> Result<Work, String> {
    Err("the web app can't save to a folder; download STAC assets in the desktop app".into())
}

/// The web app saves nothing: its work says so.
#[cfg(target_arch = "wasm32")]
fn open_login(_: &mut Session, _: &Value) -> Result<(), String> {
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use desktop::{download_work, open_login};

#[cfg(not(target_arch = "wasm32"))]
mod desktop {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use rustgis_data::loss::{LossCode, Note, Notes};
    use serde_json::json;
    use sha2::{Digest, Sha256};

    use super::super::exports::Wrote;
    use super::*;
    use crate::cmd::{b, ps};
    use crate::render::rustgis_tiles::address::Reach;
    use crate::render::rustgis_tiles::{cache, logins, stac};
    use crate::service_logins::Carried;

    /// The most bytes one file may have. It goes to disk as it arrives, so the limit is not memory's.
    const MAX_FILE: u64 = 16 << 30;
    const _: () = assert!(MAX_FILE > cache::MAX_DOWNLOAD as u64);
    /// The most items one download takes.
    const MAX_ITEMS: usize = 500;
    /// How long one file may take.
    const FILE_WAIT: Duration = Duration::from_secs(1800);
    /// The failed files a notice names, the rest counted.
    const NAMED: usize = 3;
    /// The most bytes of a file name before its digest and extension: file systems limit bytes.
    const MAX_NAME: usize = 150;

    /// The saved connection `connection` names, by its id: none when it is left out, null or blank.
    fn connection_key(p: &Value) -> Result<Option<&str>, String> {
        match p.get("connection") {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(id)) if id.trim().is_empty() => Ok(None),
            Some(Value::String(id)) => Ok(Some(id.as_str())),
            Some(_) => Err(crate::service_logins::CONNECTION_TEXT.into()),
        }
    }

    const NOT_BOTH: &str =
        "connection and an anonymous read can't both be given: an anonymous read (`anonymous`, or a plugin's) sends no login";

    /// Validated `stac.download` parameters shared by `open_login` and `download_work` so an
    /// invalid start is refused before any remembered login is opened.
    struct Parsed<'a> {
        items: &'a [Value],
        folder: PathBuf,
        asset: Option<String>,
        list: Option<String>,
        anonymous: bool,
        connection: Option<&'a str>,
    }

    fn parse_params<'a>(s: &Session, p: &'a Value) -> Result<Parsed<'a>, String> {
        if s.downloads_files() {
            return Err("the web app can't save to a folder; download STAC assets in the desktop app".into());
        }
        let items =
            p.get("items").and_then(Value::as_array).filter(|a| !a.is_empty()).ok_or("give items (STAC items, or their addresses)")?;
        if items.len() > MAX_ITEMS {
            return Err(format!("{} items are more than one download takes ({MAX_ITEMS}): narrow the choice", items.len()));
        }
        let folder = ps(p, "folder").map(str::trim).filter(|f| !f.is_empty()).ok_or("give folder (where the files are saved)")?;
        let folder = PathBuf::from(folder);
        let asset = parse_asset_key(p)?.map(str::to_string);
        // Not text is refused, rather than read as no list asked for.
        let list = match p.get("list").filter(|v| !v.is_null()) {
            None => None,
            Some(v) => match v.as_str().map(str::trim) {
                Some("") => None,
                name => Some(list_name(name.unwrap_or_default())?),
            },
        };
        let anonymous = s.web_logins.is_anonymous() || b(p, "anonymous") == Some(true);
        let connection = connection_key(p)?;
        if connection.is_some() && p.get("anonymous").is_some_and(|v| !v.is_null() && crate::cmd::bool_value(v).is_none()) {
            return Err("anonymous must be true or false when a connection's login is to be sent".into());
        }
        if connection.is_some() && anonymous {
            return Err(NOT_BOTH.into());
        }
        Ok(Parsed { items, folder, asset, list, anonymous, connection })
    }

    /// Opens the login of `connection` where the export starts, as a request to it would (a saved
    /// login is read): the work has no session to do it with. Validates every parameter first so a
    /// refused start never opens a login, and nothing is fetched if opening fails.
    pub(crate) fn open_login(s: &mut Session, p: &Value) -> Result<(), String> {
        let parsed = parse_params(s, p)?;
        let Some(id) = parsed.connection else { return Ok(()) };
        let c = s.connections.connections.iter().find(|c| c.id == id && crate::service_logins::is_service(c)).cloned();
        let c = c.ok_or(crate::service_logins::NO_SUCH_CONNECTION)?;
        if !c.auth.is_empty() {
            crate::service_logins::request(s, Some(&c.id), &c.address)?;
        }
        Ok(())
    }

    pub(crate) fn download_work(s: &Session, p: &Value) -> Result<Work, String> {
        let Parsed { items, folder, asset, list, anonymous, connection } = parse_params(s, p)?;
        let login = match connection {
            None => None,
            Some(id) => crate::service_logins::carried(s, id)?,
        };
        let items = items.to_vec();
        Ok(Box::new(move || download(&items, asset.as_deref(), &folder, anonymous, login.as_ref(), list.as_deref())))
    }

    /// The file name a list is saved as: a plain `.json` or `.vpc` name, which can't climb out of
    /// the folder.
    fn list_name(name: &str) -> Result<String, String> {
        let plain = !name.contains(['/', '\\', ':']) && name != "." && name != ".." && name.len() <= MAX_NAME;
        let lower = name.to_ascii_lowercase();
        let named = [".json", ".vpc"].iter().any(|end| lower.ends_with(end) && name.len() > end.len());
        if plain && named {
            Ok(name.to_string())
        } else {
            Err("list is a file name ending in .json or .vpc, such as mosaic.json or points.vpc: it is saved in the folder".into())
        }
    }

    /// The files and folders one run made, taken away again unless it finishes: a cancelled export
    /// leaves nothing behind.
    #[derive(Default)]
    struct Made {
        files: Vec<PathBuf>,
        /// Deepest first.
        folders: Vec<PathBuf>,
    }

    impl Drop for Made {
        fn drop(&mut self) {
            for file in &self.files {
                let _ = std::fs::remove_file(file);
            }
            // Only an empty folder is removed.
            for folder in &self.folders {
                let _ = std::fs::remove_dir(folder);
            }
        }
    }

    fn download(
        items: &[Value],
        asset: Option<&str>,
        folder: &Path,
        anonymous: bool,
        login: Option<&Carried>,
        list: Option<&str>,
    ) -> Result<Wrote, String> {
        rustgis_data::progress::begin(items.len());
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        rustgis_data::open_guard::check(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        // Before anything is fetched: a name that will be refused costs no download.
        if let Some(name) = list {
            replaces_a_list(&folder.join(name))?;
        }
        let mut made = Made::default();
        made.folders = folder.ancestors().take_while(|a| !a.as_os_str().is_empty() && !a.exists()).map(Path::to_path_buf).collect();
        std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        let (mut files, mut failed, mut entries) = (Vec::new(), Vec::new(), Vec::new());
        let (mut codes, mut bare) = (Vec::new(), Vec::new());
        let (mut reused, mut shortened, mut collection_omitted) = (0usize, 0usize, 0usize);
        for (n, given) in items.iter().enumerate() {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            match one(given, asset, folder, anonymous, login) {
                Ok((path, had, cut, entry)) => {
                    let saved = path.display().to_string();
                    // Two ticked items may name one address: one file, counted once.
                    if !files.contains(&saved) {
                        if had {
                            reused += 1;
                        } else {
                            made.files.push(path);
                        }
                        files.push(saved);
                        collection_omitted += usize::from(entry.collection_omitted);
                        entries.push(entry.value);
                        shortened += usize::from(cut);
                    }
                }
                Err((name, why)) => {
                    let name = name.unwrap_or_else(|| format!("item {}", n + 1));
                    let code = rustgis_data::error::ErrorCode::from_message(&why);
                    // The item's words without its code, for a code every item shares to lead once.
                    let body = code.and_then(|code| why.strip_prefix(&code.message(""))).unwrap_or(&why);
                    bare.push(format!("{name}: {body}"));
                    codes.push(code);
                    failed.push(format!("{name}: {why}"));
                }
            }
            rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
        }
        if files.is_empty() {
            // One cause for every item (the server can't be reached) leads, once (#4972).
            let shared = codes.first().copied().flatten().filter(|code| codes.iter().all(|c| *c == Some(*code)));
            return Err(match shared {
                Some(code) => code.message(format!("nothing was downloaded: {}", named(&bare))),
                None => format!("nothing was downloaded: {}", named(&failed)),
            });
        }
        let downloaded = files.len() - reused;
        // Written while the run can still take its files away: a list that can't be saved fails it.
        let listed = list.map(|name| write_list(folder, name, &files, entries)).transpose()?;
        // Finished: what it made stays.
        made.files.clear();
        made.folders.clear();
        let mut notes = Notes::new();
        if reused > 0 {
            notes.push(Note::plain(format!(
                "{reused} file(s) had already been downloaded to {}: kept, not fetched again",
                folder.display()
            )));
        }
        if shortened > 0 {
            notes.push(Note::loss(
                LossCode::ChangedCut,
                format!("{shortened} file name(s) were too long and were cut short in {}", folder.display()),
            ));
        }
        if !failed.is_empty() {
            notes.push(Note::loss(
                LossCode::DroppedFeature,
                format!("{} of {} items were not downloaded: {}", failed.len(), items.len(), named(&failed)),
            ));
        }
        notes.push(Note::plain(format!("{downloaded} file(s) downloaded to {}", folder.display())));
        let mut answer = json!({"folder": folder.display().to_string(), "files": files, "downloaded": downloaded, "reused": reused, "failed": failed.len()});
        if let Some((path, replaced)) = listed {
            if collection_omitted > 0 {
                notes.push(Note::loss(
                    LossCode::DroppedReference,
                    format!(
                        "{collection_omitted} item(s) had their collection left out of {path}: no matching collection address was available to link"
                    ),
                ));
            }
            let said = if replaced {
                "list of {n} item(s) written to {path}, replacing the earlier one"
            } else {
                "list of {n} item(s) written to {path}"
            };
            notes.push(Note::plain(said.replace("{n}", &files.len().to_string()).replace("{path}", &path)));
            answer["list"] = json!(path);
        }
        Ok(Wrote {
            answer,
            notes,
            diagnostics: Vec::new(),
            refused_notes: Default::default(),
            written_path: Some(folder.display().to_string()),
            download: None,
            then: None,
            owner: None,
            crs_used: Vec::new(),
            crs_converted: Vec::new(),
        })
    }

    /// Why a file wasn't kept, or the error of writing it.
    struct Refused(String);

    impl From<std::io::Error> for Refused {
        fn from(e: std::io::Error) -> Self {
            Self(e.to_string())
        }
    }

    fn named(failed: &[String]) -> String {
        let mut text = failed.iter().take(NAMED).cloned().collect::<Vec<_>>().join("; ");
        if failed.len() > NAMED {
            text.push_str(&format!("; and {} more", failed.len() - NAMED));
        }
        text
    }

    /// Combines an item's origin reach with the URL's recorded ceiling without ever widening
    /// `Reach::Forbidden` or `Reach::Public` (#5022).
    fn asset_ceiling(origin_reach: Reach, url: &str) -> Reach {
        origin_reach.narrow(cache::ceiling_for(url))
    }

    /// One STAC item entry written to a saved list, and whether its `collection` field had to be
    /// left out because no matching collection link address was available.
    struct ListEntry {
        value: Value,
        collection_omitted: bool,
    }

    /// Saves one item's asset, saying where it is, whether it was there already and whether its
    /// name was cut short; a failure gives the item's id when it was read.
    fn one(
        given: &Value,
        asset: Option<&str>,
        folder: &Path,
        anonymous: bool,
        login: Option<&Carried>,
    ) -> Result<(PathBuf, bool, bool, ListEntry), (Option<String>, String)> {
        // An item given whole is read as `stac.addAsset` reads one: its assets may only be public.
        let mut wrapped = if given.get("url").is_some() && given.get("assets").is_none() { given.clone() } else { json!({"item": given}) };
        // An item's address at the connection's own origin is read with its login, normalized as `stac::item` trims it.
        if let Some(login) = login
            && let Some(slot) = wrapped.get_mut("url")
            && let Some(url) = slot.as_str().map(str::trim).filter(|u| !u.is_empty())
        {
            let bound = login.bind(url).map_err(|e| (None, e))?;
            *slot = json!(bound);
        }
        let item = crate::cmd::stac::item(&wrapped, anonymous).map_err(|e| (None, e))?;
        let fail = |e: String| (Some(item.id.clone()), e);
        // An item may name its own asset, as the STAC Search pane's choice on each card does.
        let item_asset = parse_asset_key(given).map_err(fail)?.or(asset);
        let (key, href) = item.asset_href(item_asset).map_err(fail)?;
        if !is_web_href(&href) {
            return Err(fail(format!("its {key} asset is not at a web address")));
        }
        let media = item.pick(Some(&key)).map(|a| a.media_type.clone()).unwrap_or_default();
        let (name, cut) = file_name(&item.id, &href, &media);
        let path = folder.join(&name);
        let entry = list_entry(&item, &key, &media, &name);
        if path.is_file() {
            return Ok((path, true, cut, entry));
        }
        // Refuse a dangling symlink or directory rather than writing through or removing it on cancel.
        if path.symlink_metadata().is_ok() {
            return Err(fail(format!("{} already exists and is not a regular file", path.display())));
        }
        rustgis_data::open_guard::check(folder).map_err(|e| fail(e.to_string()))?;
        let signed = stac::sign_blocking(&href, item.signs_with_planetary_computer()).map_err(fail)?;
        let signed = match login {
            Some(login) => login.bind(&signed).map_err(fail)?,
            None => signed,
        };
        let url = crate::service_logins::fetch_url(anonymous, &signed);
        let ceiling = asset_ceiling(item.origin_reach, &url);
        // Written through an owner-only temporary file, renamed into place when whole: a failure or a Cancel leaves none.
        rustgis_data::io::write_atomic_private_with(&path, |out| {
            match cache::download_blocking_into(&url, MAX_FILE, FILE_WAIT, ceiling, out) {
                // Kept, an empty file would count as downloaded on every later run.
                Ok(0) => Err(Refused(format!("the server sent no bytes for its {key} asset"))),
                Ok(_) => Ok(()),
                // The cache's own refusal, word for word (a server's answer comes with its address or status).
                Err(e) if e == format!("larger than {MAX_FILE} bytes") => {
                    Err(Refused(format!("its {key} asset is larger than {} GiB, the most one file takes", MAX_FILE >> 30)))
                }
                Err(e) => Err(Refused(e)),
            }
        })
        .map_err(|e| fail(e.0))?;
        Ok((path, false, cut, entry))
    }

    /// Canonical origin (`scheme://host[:port]`) of `addr`'s path-only prefix (after unwrapping
    /// any saved login wrapper and dropping query/fragment), or `None` if not a clean http(s) URL.
    fn addr_origin(addr: &str) -> Option<String> {
        let plain = logins::inner(addr);
        let base = plain.split(['?', '#']).next().unwrap_or_default();
        logins::origin(base)
    }

    /// Derives the collection's web address when `addr` has the STAC API item shape
    /// (`/collections/<collection>/items/<item id>`), rejecting userinfo, query, and fragment.
    fn collection_href_from(addr: &str, item: &stac::Item) -> Option<String> {
        let plain = logins::inner(addr);
        let base = plain.split(['?', '#']).next().unwrap_or_default();
        if !is_web_href(base) || logins::origin(base).is_none() {
            return None;
        }
        let (scheme, rest) = base.split_once("://")?;
        let path_start = rest.find('/')?;
        let (authority, path) = (rest.get(..path_start)?, rest.get(path_start..)?);
        if authority.is_empty() || authority.contains('@') {
            return None;
        }
        let (before_id, item_seg) = path.rsplit_once('/')?;
        if item_seg != item.id && rustgis_data::address::percent_decode(item_seg) != item.id {
            return None;
        }
        let collection_path = before_id.strip_suffix("/items")?;
        let (before_coll, coll_seg) = collection_path.rsplit_once('/')?;
        if !before_coll.ends_with("/collections") {
            return None;
        }
        if coll_seg != item.collection && rustgis_data::address::percent_decode(coll_seg) != item.collection {
            return None;
        }
        Some(format!("{scheme}://{authority}{collection_path}"))
    }

    /// The collection's web address when `item` sits at a STAC API item path
    /// (`/collections/<collection>/items/<item id>`), without query, fragment, or userinfo:
    /// STAC 1.0.0 requires a `collection` link whenever an item names its `collection`, so without
    /// a known collection address both are left out. Prefers `item.origin` (the fetch address) and
    /// falls back to the item's `self` link (`item.url`) only when `origin` is absent or shares
    /// the same origin (e.g. an item returned from `/search`), so an untrusted `self` link cannot
    /// point the saved list at another host.
    fn collection_href(item: &stac::Item) -> Option<String> {
        if item.collection.is_empty() || item.id.is_empty() {
            return None;
        }
        let url = item.url.as_deref().filter(|u| !u.is_empty());
        match item.origin.as_deref().filter(|u| !u.is_empty()) {
            Some(origin) => collection_href_from(origin, item).or_else(|| {
                let u = url?;
                let same_origin = addr_origin(origin).is_some_and(|o| addr_origin(u).as_deref() == Some(o.as_str()));
                same_origin.then(|| collection_href_from(u, item)).flatten()
            }),
            None => url.and_then(|u| collection_href_from(u, item)),
        }
    }

    /// The item as a list gives it: a STAC item whose one asset is the file saved, by its name in
    /// the folder (the list is saved there), so the folder can be moved.
    fn list_entry(item: &stac::Item, key: &str, media: &str, file: &str) -> ListEntry {
        let mut asset = json!({"href": file});
        if !media.is_empty() {
            asset["type"] = json!(media);
        }
        let datetime = (item.own_datetime && !item.datetime.is_empty()).then_some(item.datetime.as_str());
        let collection = collection_href(item);
        let links: Vec<Value> = collection.as_ref().map(|href| json!({"rel": "collection", "href": href})).into_iter().collect();
        let mut entry = json!({
            "type": "Feature",
            "stac_version": "1.0.0",
            "id": item.id,
            "geometry": item.geometry,
            "properties": {"datetime": datetime},
            "links": links,
            "assets": {key: asset},
        });
        // STAC 1.0.0 requires a range (`start_datetime` and `end_datetime`) when `datetime` is null.
        // When `own_datetime` is false, `item.datetime` carries `start_datetime`, and
        // `item.end_datetime` carries `end_datetime`, both parsed outside `item.properties`'s cap.
        if datetime.is_none() {
            let prop = |k: &str| item.properties.as_ref().and_then(|p| p.get(k)).and_then(Value::as_str).filter(|s| !s.is_empty());
            if let Some(start) = prop("start_datetime").or_else(|| (!item.datetime.is_empty()).then_some(item.datetime.as_str())) {
                entry["properties"]["start_datetime"] = json!(start);
            }
            if let Some(end) = prop("end_datetime").or_else(|| item.end_datetime.as_deref().filter(|s| !s.is_empty())) {
                entry["properties"]["end_datetime"] = json!(end);
            }
        }
        if let Some(bbox) = item.bbox {
            entry["bbox"] = json!(bbox);
        }
        // A point cloud's count, which a virtual point cloud's readers share their points by.
        if let Some(count) = item.properties.as_ref().and_then(|p| p.get("pc:count")).and_then(Value::as_u64) {
            entry["properties"]["pc:count"] = json!(count);
        }
        if collection.is_some() {
            entry["collection"] = json!(item.collection);
        }
        ListEntry { value: entry, collection_omitted: !item.collection.is_empty() && collection.is_none() }
    }

    /// Whether `v` is a list of this kind: a FeatureCollection whose every feature carries `assets`, as each
    /// entry written here does. A user's own vector file of that name has features without them.
    fn is_a_list(v: &Value) -> bool {
        v.get("type").and_then(Value::as_str) == Some("FeatureCollection")
            && v.get("features")
                .and_then(Value::as_array)
                .is_some_and(|f| !f.is_empty() && f.iter().all(|i| i.get("assets").is_some_and(Value::is_object)))
    }

    /// Whether a list saved at `path` replaces an earlier one, refusing anything else already there.
    fn replaces_a_list(path: &Path) -> Result<bool, String> {
        match std::fs::metadata(path) {
            Ok(m) if m.is_file() => {
                let earlier = (m.len() <= 64 << 20).then(|| std::fs::read(path).ok()).flatten();
                let ours = earlier.and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()).is_some_and(|v| is_a_list(&v));
                if !ours {
                    return Err(format!("{} already exists and isn't a list: give list another name", path.display()));
                }
                Ok(true)
            }
            Ok(_) => Err(format!("{} already exists and isn't a file: give list another name", path.display())),
            Err(_) => Ok(false),
        }
    }

    /// Saves the list of `entries` as `name` in `folder`, and says whether it replaced one. A file of that
    /// name that is not a list (a STAC item, a notes file) is never replaced, nor is one named as a tile.
    fn write_list(folder: &Path, name: &str, files: &[String], entries: Vec<Value>) -> Result<(String, bool), String> {
        let path = folder.join(name);
        if files.iter().any(|f| Path::new(f).file_name().is_some_and(|n| n == name)) {
            return Err(format!("{name} is the name of a downloaded file: give list another name"));
        }
        // Looked at again: the folder may have changed while the files were fetched.
        rustgis_data::open_guard::check(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        let replaced = replaces_a_list(&path)?;
        // A virtual point cloud names each tile's file as its `data` asset, as PDAL writes it and
        // the readers of one look for it.
        let entries = if rustgis_data::vpc::is_vpc_name(name) { entries.into_iter().map(as_data_asset).collect() } else { entries };
        let text = serde_json::to_vec_pretty(&json!({"type": "FeatureCollection", "features": entries})).map_err(|e| e.to_string())?;
        rustgis_data::io::write_atomic(&path, &text).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok((path.display().to_string(), replaced))
    }

    /// An entry whose one asset is under its own key, as the item named it, with that asset under
    /// `data` instead and the `data` role set.
    fn as_data_asset(mut entry: Value) -> Value {
        if let Some(assets) = entry.get_mut("assets").and_then(Value::as_object_mut)
            && let Some(key) = assets.keys().next().cloned()
            && let Some(mut asset) = assets.remove(&key)
        {
            asset["roles"] = json!(["data"]);
            assets.insert("data".into(), asset);
        }
        entry
    }

    /// Reads an optional `"asset"` key name, refusing non-string, non-null values rather than
    /// falling back silently.
    fn parse_asset_key(v: &Value) -> Result<Option<&str>, String> {
        match v.get("asset") {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.as_str())),
            Some(_) => Err("asset must be a key name".into()),
        }
    }

    /// Whether `href` (or its unwrapped `rustgis-login:` address) is an http(s) web address
    /// (`Item::check_asset_scheme` also allows `s3://`, which is #4694).
    pub(super) fn is_web_href(href: &str) -> bool {
        let lower = logins::inner(href).to_ascii_lowercase();
        lower.starts_with("https://") || lower.starts_with("http://")
    }

    /// A file name for an item's asset, from text that is hostile: the address's last part, with
    /// the item's id in front unless it starts with it, then a short digest of the whole address.
    /// Different addresses never share a name, in this run or a later one, so a file already there
    /// is the one asked for (ids repeat between collections and catalogs). Also says whether the
    /// name was too long and lost its end, which keeps the id in front.
    pub(super) fn file_name(id: &str, href: &str, media: &str) -> (String, bool) {
        let unwrapped = logins::inner(href);
        let address = unwrapped.split(['?', '#']).next().unwrap_or_default();
        let last = clean(address.rsplit('/').next().unwrap_or_default());
        let id = clean(id);
        let stem = last.rsplit_once('.').map_or(last.as_str(), |(s, _)| s);
        // A point cloud keeps an extension the readers of a virtual point cloud know it by, even
        // when its address ends in another (`.bin`).
        let media_lower = media.to_ascii_lowercase();
        let cloud = if media_lower.contains("laszip") || media_lower.contains("copc") {
            Some("laz")
        } else if media_lower.contains("vnd.las") {
            Some("las")
        } else {
            None
        };
        let extension = match (last.rsplit_once('.'), cloud) {
            (Some((_, e)), _) if matches!(e.to_ascii_lowercase().as_str(), "las" | "laz") => e.to_string(),
            (_, Some(cloud)) => cloud.to_string(),
            (Some((_, e)), None) if !e.is_empty() && e.len() <= 8 => e.to_string(),
            _ if media.contains("tiff") => "tif".into(),
            _ => "dat".into(),
        };
        let named = id.is_empty() || stem == id || stem.starts_with(&format!("{id}_"));
        let whole = if named { stem.to_string() } else { format!("{id}_{stem}") };
        let mut end = whole.len().min(MAX_NAME);
        while !whole.is_char_boundary(end) {
            end -= 1;
        }
        let cut = end < whole.len();
        let whole = whole.get(..end).unwrap_or_default().trim_matches(['.', '_']);
        let whole = if whole.is_empty() { "asset" } else { whole };
        let device = whole.split('.').next().unwrap_or_default().to_ascii_uppercase();
        let reserved = matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (device.len() == 4
                && (device.starts_with("COM") || device.starts_with("LPT"))
                && device.ends_with(|c: char| c.is_ascii_digit()));
        let digest: String = Sha256::digest(unwrapped.as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect();
        (format!("{}{whole}_{digest}.{extension}", if reserved { "_" } else { "" }), cut)
    }

    /// Letters, digits, `.`, `-` and `_`; anything else (a separator, a drive's colon) is `_`.
    fn clean(text: &str) -> String {
        text.chars().map(|c| if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, mpsc};

        /// A probe whose Cancel the test sets.
        #[derive(Default)]
        struct Stop(AtomicBool);

        impl rustgis_data::progress::Probe for Stop {
            fn cancelled(&self) -> bool {
                self.0.load(Ordering::Relaxed)
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }

        /// The address of a test server, which stops its thread when dropped.
        struct Server {
            base: String,
            addr: std::net::SocketAddr,
            done: Arc<AtomicBool>,
        }

        impl Drop for Server {
            fn drop(&mut self) {
                self.done.store(true, Ordering::Relaxed);
                // Wakes the thread out of `accept`, to see it.
                let _ = std::net::TcpStream::connect(self.addr);
            }
        }

        /// How long a wait for the other thread may take before the test fails instead of hanging.
        const PATIENCE: std::time::Duration = std::time::Duration::from_secs(20);

        /// Serves STAC items `<id>.json` whose `data` asset `<id>.tif` is 1 KiB, except that of `slow`: 64
        /// MiB, of which it sends the first MiB, says so on `reached`, waits on `go`, then sends the rest in
        /// chunks until the reader goes away. What it sent in all is said on `sent`.
        fn serve(ids: &[&str], slow: &str, reached: mpsc::Sender<()>, go: mpsc::Receiver<()>, sent: mpsc::Sender<usize>) -> Server {
            const BIG: usize = 64 << 20;
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let done = Arc::new(AtomicBool::new(false));
            let stopped = done.clone();
            let ids: Vec<String> = ids.iter().map(|i| i.to_string()).collect();
            let slow = slow.to_string();
            std::thread::Builder::new()
                .spawn(move || {
                    for stream in listener.incoming() {
                        let Ok(mut s) = stream else { continue };
                        if stopped.load(Ordering::Relaxed) {
                            return;
                        }
                        let mut buf = [0u8; 4096];
                        let read = s.read(&mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..read]).to_string();
                        let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                        let id = path.trim_start_matches('/').split('.').next().unwrap_or_default().to_string();
                        if !ids.contains(&id) {
                            let _ = write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        } else if path.ends_with(".json") {
                            let item = json!({"type": "Feature", "stac_version": "1.0.0", "id": id, "geometry": null,
                            "properties": {"datetime": "2025-01-01T00:00:00Z"}, "links": [],
                            "assets": {"data": {"href": format!("./{id}.tif"), "type": "image/tiff"}}});
                            let body = item.to_string();
                            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                        } else if id == "huge" {
                            // Says it has a byte past the most one file takes, and sends none.
                            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: 17179869185\r\nConnection: close\r\n\r\n");
                        } else if id != slow {
                            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: 1024\r\nConnection: close\r\n\r\n");
                            let _ = s.write_all(&[7u8; 1024]);
                        } else {
                            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {BIG}\r\nConnection: close\r\n\r\n");
                            let chunk = vec![7u8; 64 << 10];
                            let mut total = 0;
                            while total < BIG && s.write_all(&chunk).is_ok() {
                                total += chunk.len();
                                if total == 1 << 20 {
                                    let _ = reached.send(());
                                    let _ = go.recv_timeout(PATIENCE); // test-wait: the test releases it; the timeout only ends a failed test
                                }
                            }
                            let _ = sent.send(total);
                        }
                    }
                })
                .unwrap();
            Server { base: format!("http://{addr}"), addr, done }
        }

        /// What a folder holds, so a leftover temporary file shows.
        fn left(folder: &Path) -> Vec<String> {
            std::fs::read_dir(folder)
                .map(|d| d.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
                .unwrap_or_default()
        }

        /// Runs `ids` as one download, cancelling once `slow` has sent its first MiB; says how much of
        /// `slow` the server got to send.
        fn download_cancelled_in(ids: &[&str], slow: &str, folder: &Path) -> (Result<Wrote, String>, usize) {
            let (reached, seen) = mpsc::channel();
            let (release, go) = mpsc::channel();
            let (sent, sent_in_all) = mpsc::channel();
            let server = serve(ids, slow, reached, go, sent);
            let base = &server.base;
            let stop = Arc::new(Stop::default());
            let flag = stop.clone();
            let helper = std::thread::Builder::new()
                .spawn(move || {
                    // test-wait: the server says when its first MiB is out; the timeout only ends a failed test
                    if seen.recv_timeout(PATIENCE).is_ok() {
                        flag.0.store(true, Ordering::Relaxed);
                    }
                    let _ = release.send(());
                })
                .unwrap();
            let items: Vec<Value> = ids.iter().map(|id| json!({"url": format!("{base}/{id}.json")})).collect();
            let s = Session::new(crate::Project::default());
            let work = download_work(&s, &json!({"items": items, "folder": folder})).unwrap();
            let installed = rustgis_data::progress::install(Some(stop));
            let done = work();
            drop(installed);
            let _ = helper.join();
            // test-wait: the server says what it sent once the reader is gone; the timeout only ends a failed test
            (done, sent_in_all.recv_timeout(PATIENCE).unwrap_or(usize::MAX))
        }

        /// Cancel acts while a file is arriving, not after it: the run stops as cancelled, and neither
        /// the file nor a temporary one is left.
        #[test]
        fn cancel_stops_a_file_between_chunks_and_leaves_nothing() {
            let folder = std::env::temp_dir().join(format!("rustgis-stac-cancel-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            let (done, sent) = download_cancelled_in(&["big"], "big", &folder);
            assert_eq!(done.err().as_deref(), Some("cancelled"));
            // The rest of the file was never read: the reader went away with most of it unsent.
            assert!(sent < 32 << 20, "{sent} bytes were sent");
            assert!(left(&folder).is_empty(), "{:?}", left(&folder));
            let _ = std::fs::remove_dir_all(&folder);
        }

        /// A cancel during the last file ends the run as cancelled and keeps nothing (a regression check: the
        /// run's next step looked at Cancel before this change too).
        #[test]
        fn cancel_in_the_last_file_cancels_the_run() {
            let folder = std::env::temp_dir().join(format!("rustgis-stac-cancel-last-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            let (done, sent) = download_cancelled_in(&["first", "last"], "last", &folder);
            assert_eq!(done.err().as_deref(), Some("cancelled"));
            assert!(sent < 32 << 20, "{sent} bytes were sent");
            assert!(left(&folder).is_empty(), "{:?}", left(&folder));
            let _ = std::fs::remove_dir_all(&folder);
        }

        /// On Unix, a file is created owner-only while it arrives (without a post-open chmod race)
        /// and keeps that owner-only mode once renamed into place.
        #[cfg(unix)]
        #[test]
        fn a_file_is_private_while_it_arrives_and_once_kept() {
            use std::os::unix::fs::PermissionsExt;
            let folder = std::env::temp_dir().join(format!("rustgis-stac-private-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            let (reached, seen) = mpsc::channel();
            let (release, go) = mpsc::channel();
            let (sent, _) = mpsc::channel();
            let server = serve(&["big"], "big", reached, go, sent);
            let looked = folder.clone();
            let modes = std::thread::Builder::new()
                .spawn(move || {
                    // test-wait: the server says when its first MiB is out; the timeout only ends a failed test
                    let _ = seen.recv_timeout(PATIENCE);
                    let modes: Vec<u32> = std::fs::read_dir(&looked)
                        .map(|d| {
                            d.filter_map(|e| e.ok()).filter_map(|e| e.metadata().ok()).map(|m| m.permissions().mode() & 0o777).collect()
                        })
                        .unwrap_or_default();
                    let _ = release.send(());
                    modes
                })
                .unwrap();
            let s = Session::new(crate::Project::default());
            let items = json!([{"url": format!("{}/big.json", server.base)}]);
            let done = download_work(&s, &json!({"items": items, "folder": folder})).unwrap()().unwrap();
            let modes = modes.join().unwrap();
            assert_eq!(modes.len(), 1, "{modes:?}");
            assert_eq!(modes[0] & 0o077, 0, "the file was open to others while it arrived: {:o}", modes[0]);
            let kept = done.answer["files"][0].as_str().unwrap().to_string();
            let kept_mode = std::fs::metadata(&kept).unwrap().permissions().mode() & 0o777;
            assert_eq!(kept_mode & 0o077, 0, "the kept file was open to others: {kept_mode:o}");
            let _ = std::fs::remove_dir_all(&folder);
        }

        /// A file past the most one takes is refused, saying so and which item it is, before any of it is
        /// written; the item with a small file is saved.
        #[test]
        fn a_file_past_the_most_one_takes_is_named_and_refused() {
            let folder = std::env::temp_dir().join(format!("rustgis-stac-huge-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            let (reached, _) = mpsc::channel();
            let (_, go) = mpsc::channel();
            let (sent, _) = mpsc::channel();
            let server = serve(&["huge", "small"], "", reached, go, sent);
            let s = Session::new(crate::Project::default());
            let run = |ids: &[&str]| {
                let items: Vec<Value> = ids.iter().map(|id| json!({"url": format!("{}/{id}.json", server.base)})).collect();
                download_work(&s, &json!({"items": items, "folder": folder})).unwrap()()
            };
            let why = run(&["huge"]).err().expect("a file past the cap was kept");
            assert!(why.contains("huge: its data asset is larger than 16 GiB, the most one file takes"), "{why}");
            assert!(left(&folder).is_empty(), "{:?}", left(&folder));
            // With another item the run goes on and says which one it left.
            let done = run(&["huge", "small"]).unwrap();
            assert_eq!(done.answer["downloaded"], 1, "{:?}", done.answer);
            assert_eq!(done.answer["failed"], 1, "{:?}", done.answer);
            assert!(done.notes.iter().any(|n| n.text.contains("huge: its data asset is larger than 16 GiB")));
            let _ = std::fs::remove_dir_all(&folder);
        }

        #[test]
        fn names_stay_inside_the_folder_and_tell_items_apart() {
            // The readable part, and the sixteen hex digits of the address between it and the extension.
            let parts = |id: &str, href: &str, media: &str| {
                let (name, cut) = file_name(id, href, media);
                assert!(!cut, "{name}");
                let (stem, extension) = name.rsplit_once('.').unwrap();
                let (stem, digest) = stem.rsplit_once('_').unwrap();
                assert!(digest.len() == 16 && digest.chars().all(|c| c.is_ascii_hexdigit()), "{name}");
                format!("{stem}.{extension}")
            };
            assert_eq!(parts("T1", "https://x.org/a/B04.tif?sig=1", ""), "T1_B04.tif");
            assert_eq!(parts("N123E456", "https://x.org/N123E456_dem.tif", ""), "N123E456_dem.tif");
            assert_eq!(parts("1", "https://x.org/10m.tif", ""), "1_10m.tif");
            assert_eq!(parts("../..", "https://x.org/..", "image/tiff; application=geotiff"), "asset.tif");
            assert_eq!(parts("con", "https://x.org/con", ""), "_con.dat");
            // One id and file name from two places (two collections) are two files.
            assert_ne!(file_name("T1", "https://x.org/a/B04.tif", "").0, file_name("T1", "https://x.org/b/B04.tif", "").0);
            // A login-bound address keeps the same file name across activations and matches plain.
            let b1 = rustgis_data::login_address::bind("0123456789abcdef", "https://x.org", "https://x.org/a/B04.tif").unwrap();
            let b2 = rustgis_data::login_address::bind("fedcba9876543210", "https://x.org", "https://x.org/a/B04.tif").unwrap();
            assert_eq!(file_name("T1", &b1, "").0, file_name("T1", "https://x.org/a/B04.tif", "").0);
            assert_eq!(file_name("T1", &b1, "").0, file_name("T1", &b2, "").0);
            // A long stem is cut, the id before it kept whole.
            let stem = "s".repeat(300);
            let (long, cut) = file_name("item-7", &format!("https://x.org/{stem}.tif"), "");
            assert!(cut && long.starts_with("item-7_sss") && long.len() == MAX_NAME + 21, "{long}");
            // The limit is in bytes, and falls between characters.
            let (wide, cut) = file_name(&"é".repeat(200), "https://x.org/b.tif", "");
            assert!(cut && wide.len() <= MAX_NAME + 21, "{wide}");
            for (name, _) in [file_name("a\\b:c", "https://x.org/%2e%2e%5cq.tif", ""), file_name("", "", "")] {
                assert!(!name.contains(['/', '\\', ':']), "{name}");
            }
        }

        /// An anonymous read, however it is written, can't be given a connection: the work refuses it as
        /// `open_login` does, before it looks for the connection.
        #[test]
        fn a_connection_with_an_anonymous_read_is_refused_by_the_work_too() {
            let s = Session::new(crate::Project::default());
            for anonymous in [json!(true), json!("true"), json!("yes"), json!(1)] {
                let p = json!({"items": [{"url": "http://127.0.0.1:9/a.json"}], "folder": "unused", "connection": "c1", "anonymous": anonymous});
                let why = download_work(&s, &p).err().expect("an anonymous read took a connection");
                assert!(why.contains("can't both be given"), "{anonymous}: {why}");
            }
            for unreadable in [json!(2), json!("maybe")] {
                let p = json!({"items": [{"url": "http://127.0.0.1:9/a.json"}], "folder": "unused", "connection": "c1", "anonymous": unreadable});
                let why = download_work(&s, &p).err().expect("an unreadable anonymous flag took a connection");
                assert!(why.contains("anonymous must be true or false"), "{unreadable}: {why}");
            }
        }

        #[test]
        fn a_point_cloud_is_named_by_its_type_when_its_address_isnt() {
            let ext = |href: &str, media: &str| super::file_name("t", href, media).0.rsplit_once('.').map(|(_, e)| e.to_string());
            assert_eq!(ext("https://x.org/t.bin", "application/vnd.las").as_deref(), Some("las"));
            assert_eq!(ext("https://x.org/t.bin", "application/vnd.laszip+copc").as_deref(), Some("laz"));
            assert_eq!(ext("https://x.org/t", "application/vnd.las").as_deref(), Some("las"));
            assert_eq!(ext("https://x.org/t.LAZ", "application/vnd.las").as_deref(), Some("LAZ"));
            assert_eq!(ext("https://x.org/t.copc.laz", "application/vnd.laszip+copc").as_deref(), Some("laz"));
            assert_eq!(ext("https://x.org/t.bin", "application/octet-stream").as_deref(), Some("bin"));
            assert_eq!(ext("https://x.org/t", "image/tiff").as_deref(), Some("tif"));
        }

        #[test]
        fn web_href_accepts_upper_case_and_login_bound_schemes() {
            assert!(is_web_href("https://example.org/a.tif"));
            assert!(is_web_href("HTTP://example.org/a.tif"));
            let bound = rustgis_data::login_address::bind("0123456789abcdef", "https://example.org", "HTTPS://example.org/a.tif").unwrap();
            assert!(is_web_href(&bound));
            assert!(!is_web_href("s3://bucket/a.tif"));
            assert!(!is_web_href("rustgis-login:0123456789abcdef:19:https://example.org:s3://bucket/a.tif"));
        }

        #[test]
        fn asset_ceiling_never_widens_forbidden_origin_reach() {
            let local_url = "http://127.0.0.1/asset.tif";
            assert_eq!(asset_ceiling(Reach::Forbidden, local_url), Reach::Forbidden);
            assert_eq!(asset_ceiling(Reach::Public, local_url), Reach::Public);
            assert_eq!(asset_ceiling(Reach::Local, local_url), Reach::Local);
        }

        /// Direct `list_entry` coverage for cases an HTTP fixture cannot produce: an item with no
        /// address at all, range dates falling back to `Item::datetime` / `Item::end_datetime`
        /// (including past `item.properties`'s 100-entry cap and an end-only range), `origin`
        /// precedence over a cross-host `self` link, same-origin `self` fallback from `/search`,
        /// userinfo rejection, and a login-wrapped STAC API address.
        #[test]
        fn list_entry_handles_missing_address_origin_fallback_and_start_fallback() {
            let mut base = stac::item_from_json(
                &json!({
                    "type": "Feature", "id": "tile1", "collection": "s2",
                    "properties": {"datetime": null},
                    "assets": {"data": {"href": "https://example.org/tile1.tif"}},
                }),
                None,
            )
            .unwrap();
            // No url and no origin: collection is omitted, links are empty, and omission is flagged.
            let entry = list_entry(&base, "data", "image/tiff", "tile1.tif");
            assert!(entry.collection_omitted);
            assert!(entry.value.get("collection").is_none(), "{}", entry.value);
            assert_eq!(entry.value["links"], json!([]), "{}", entry.value);
            // Range item whose start_datetime is only in `item.datetime` (properties absent).
            base.datetime = "2025-06-01T00:00:00Z".into();
            base.properties = None;
            let entry = list_entry(&base, "data", "image/tiff", "tile1.tif");
            assert_eq!(entry.value["properties"].get("datetime"), Some(&Value::Null), "{}", entry.value);
            assert_eq!(entry.value["properties"]["start_datetime"], "2025-06-01T00:00:00Z", "{}", entry.value);
            assert!(entry.value["properties"].get("end_datetime").is_none(), "{}", entry.value);
            // Range item with more than 100 alphabetically smaller plain properties keeps both
            // `start_datetime` and `end_datetime` despite `item.properties`'s cap.
            let mut many_props = serde_json::Map::new();
            for i in 0..110 {
                many_props.insert(format!("a{i:03}"), json!(i));
            }
            many_props.insert("datetime".into(), Value::Null);
            many_props.insert("start_datetime".into(), json!("2025-06-01T00:00:00Z"));
            many_props.insert("end_datetime".into(), json!("2025-06-30T23:59:59Z"));
            let capped = stac::item_from_json(
                &json!({
                    "type": "Feature", "id": "capped",
                    "properties": many_props,
                    "assets": {"data": {"href": "https://example.org/capped.tif"}},
                }),
                None,
            )
            .unwrap();
            assert!(capped.properties.as_ref().and_then(|p| p.get("end_datetime")).is_none());
            let entry = list_entry(&capped, "data", "image/tiff", "capped.tif");
            assert!(!entry.collection_omitted);
            assert_eq!(entry.value["properties"].get("datetime"), Some(&Value::Null), "{}", entry.value);
            assert_eq!(entry.value["properties"]["start_datetime"], "2025-06-01T00:00:00Z", "{}", entry.value);
            assert_eq!(entry.value["properties"]["end_datetime"], "2025-06-30T23:59:59Z", "{}", entry.value);
            // End-only range keeps `end_datetime` without inventing a `start_datetime`.
            let end_only = stac::item_from_json(
                &json!({
                    "type": "Feature", "id": "end-only",
                    "properties": {"datetime": null, "end_datetime": "2025-07-01T00:00:00Z"},
                    "assets": {"data": {"href": "https://example.org/end-only.tif"}},
                }),
                None,
            )
            .unwrap();
            let entry = list_entry(&end_only, "data", "image/tiff", "end-only.tif");
            assert_eq!(entry.value["properties"].get("datetime"), Some(&Value::Null), "{}", entry.value);
            assert!(entry.value["properties"].get("start_datetime").is_none(), "{}", entry.value);
            assert_eq!(entry.value["properties"]["end_datetime"], "2025-07-01T00:00:00Z", "{}", entry.value);
            // Derived from `origin` when `url` is absent.
            base.origin = Some("https://api.example.org/v1/collections/s2/items/tile1?token=1#frag".into());
            let entry = list_entry(&base, "data", "image/tiff", "tile1.tif");
            assert!(!entry.collection_omitted);
            assert_eq!(entry.value["collection"], "s2", "{}", entry.value);
            assert_eq!(
                entry.value["links"],
                json!([{"rel": "collection", "href": "https://api.example.org/v1/collections/s2"}]),
                "{}",
                entry.value
            );
            // `origin` takes precedence over a cross-host `self` link.
            base.url = Some("https://other.example.net/v1/collections/s2/items/tile1".into());
            let entry = list_entry(&base, "data", "image/tiff", "tile1.tif");
            assert!(!entry.collection_omitted);
            assert_eq!(
                entry.value["links"],
                json!([{"rel": "collection", "href": "https://api.example.org/v1/collections/s2"}]),
                "{}",
                entry.value
            );
            // From a `/search` origin, a same-origin `self` link is accepted, while a cross-host one is rejected.
            base.origin = Some("https://api.example.org/v1/search".into());
            base.url = Some("https://api.example.org/v1/collections/s2/items/tile1".into());
            let entry = list_entry(&base, "data", "image/tiff", "tile1.tif");
            assert!(!entry.collection_omitted);
            assert_eq!(entry.value["collection"], "s2", "{}", entry.value);
            assert_eq!(
                entry.value["links"],
                json!([{"rel": "collection", "href": "https://api.example.org/v1/collections/s2"}]),
                "{}",
                entry.value
            );
            base.url = Some("https://other.example.net/v1/collections/s2/items/tile1".into());
            let entry = list_entry(&base, "data", "image/tiff", "tile1.tif");
            assert!(entry.collection_omitted);
            assert!(entry.value.get("collection").is_none(), "{}", entry.value);
            assert_eq!(entry.value["links"], json!([]), "{}", entry.value);
            // Login-bound address is unwrapped so the wrapper never enters the saved list.
            let bound = rustgis_data::login_address::bind(
                "0123456789abcdef",
                "https://api.example.org",
                "https://api.example.org/collections/s2/items/tile1",
            )
            .unwrap();
            base.url = Some(bound);
            base.origin = None;
            let entry = list_entry(&base, "data", "image/tiff", "tile1.tif");
            assert!(!entry.collection_omitted);
            assert_eq!(entry.value["collection"], "s2", "{}", entry.value);
            assert_eq!(
                entry.value["links"],
                json!([{"rel": "collection", "href": "https://api.example.org/collections/s2"}]),
                "{}",
                entry.value
            );
            // Userinfo in authority is rejected rather than written or stripped.
            base.url = Some("https://user:pw@api.example.org/collections/s2/items/tile1".into());
            let entry = list_entry(&base, "data", "image/tiff", "tile1.tif");
            assert!(entry.collection_omitted);
            assert!(entry.value.get("collection").is_none(), "{}", entry.value);
            assert_eq!(entry.value["links"], json!([]), "{}", entry.value);
            // Path segment ending in `collections` without a slash boundary does not match.
            base.url = Some("https://api.example.org/notcollections/s2/items/tile1".into());
            let entry = list_entry(&base, "data", "image/tiff", "tile1.tif");
            assert!(entry.collection_omitted);
            assert!(entry.value.get("collection").is_none(), "{}", entry.value);
            assert_eq!(entry.value["links"], json!([]), "{}", entry.value);
        }
    }
}
