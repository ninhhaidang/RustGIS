//! `stac.download`: one asset of each of several STAC items, saved to a folder (#4543). It runs as
//! an export: off the window, with progress by file and Cancel between files. A file already being
//! received runs to its end, and only one is held in memory at a time. With `list` it also writes a
//! STAC ItemCollection of what it saved beside the files, which `stac.addMosaic` reads as one layer.

use serde_json::Value;

use super::exports::Work;
use crate::{CommandSpec as C, Session};

pub fn commands() -> Vec<C> {
    vec![
        C::new("stac.download", "Download STAC Assets", "Home › Add › Web Data › STAC Search", |s, p| super::exports::write_here(s, p, "stac.download"))
            .roles(&[])
            .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network).with(crate::policy::Effect::Files))
            .export("Download STAC Assets", download_work)
            .view()
            .params(
                r#"{"items": [STAC items as stac.search returns them, or {"url": an item's address}, each with its own "asset"?: key], "asset"?: key for those without one (default: each item's, as stac.addAsset picks it), "folder": where the files are saved (made when missing; a file already downloaded there from the same address is kept and not fetched again), "list"?: a .json file name in the folder (a STAC ItemCollection of the items saved, naming their files, for stac.addMosaic; replaces an earlier list of that name, and is refused if the name holds anything else), "anonymous"?: bool (read without any saved login or implicit credentials)}"#,
            ),
    ]
}

#[cfg(target_arch = "wasm32")]
fn download_work(_: &Session, _: &Value) -> Result<Work, String> {
    Err("the web app can't save to a folder; download STAC assets in the desktop app".into())
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use desktop::download_work;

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

    /// The most items one download takes.
    const MAX_ITEMS: usize = 500;
    /// How long one file may take.
    const FILE_WAIT: Duration = Duration::from_secs(1800);
    /// The failed files a notice names, the rest counted.
    const NAMED: usize = 3;
    /// The most bytes of a file name before its digest and extension: file systems limit bytes.
    const MAX_NAME: usize = 150;

    pub(crate) fn download_work(s: &Session, p: &Value) -> Result<Work, String> {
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
        let items = items.clone();
        Ok(Box::new(move || download(&items, asset.as_deref(), &folder, anonymous, list.as_deref())))
    }

    /// The file name a list is saved as: a plain `.json` name, which can't climb out of the folder.
    fn list_name(name: &str) -> Result<String, String> {
        let plain = !name.contains(['/', '\\', ':']) && name != "." && name != ".." && name.len() <= MAX_NAME;
        if plain && name.to_ascii_lowercase().ends_with(".json") && name.len() > ".json".len() {
            Ok(name.to_string())
        } else {
            Err("list is a file name ending in .json, such as mosaic.json: it is saved in the folder".into())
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

    fn download(items: &[Value], asset: Option<&str>, folder: &Path, anonymous: bool, list: Option<&str>) -> Result<Wrote, String> {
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
        let (mut reused, mut shortened) = (0usize, 0usize);
        for (n, given) in items.iter().enumerate() {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            match one(given, asset, folder, anonymous) {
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
                        entries.push(entry);
                        shortened += usize::from(cut);
                    }
                }
                Err((name, why)) => failed.push(format!("{}: {why}", name.unwrap_or_else(|| format!("item {}", n + 1)))),
            }
            rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
        }
        if files.is_empty() {
            return Err(format!("nothing was downloaded: {}", named(&failed)));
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
            refused_notes: Vec::new(),
            written_path: Some(folder.display().to_string()),
            download: None,
            then: None,
            owner: None,
            crs_used: Vec::new(),
            crs_converted: Vec::new(),
        })
    }

    fn named(failed: &[String]) -> String {
        let mut text = failed.iter().take(NAMED).cloned().collect::<Vec<_>>().join("; ");
        if failed.len() > NAMED {
            text.push_str(&format!("; and {} more", failed.len() - NAMED));
        }
        text
    }

    /// Saves one item's asset, saying where it is, whether it was there already and whether its
    /// name was cut short; a failure gives the item's id when it was read.
    fn one(
        given: &Value,
        asset: Option<&str>,
        folder: &Path,
        anonymous: bool,
    ) -> Result<(PathBuf, bool, bool, Value), (Option<String>, String)> {
        // An item given whole is read as `stac.addAsset` reads one: its assets may only be public.
        let wrapped = if given.get("url").is_some() && given.get("assets").is_none() { given.clone() } else { json!({"item": given}) };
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
        let url = crate::service_logins::fetch_url(anonymous, &signed);
        let ceiling = if item.origin_reach == Reach::Public { Reach::Public } else { cache::ceiling_for(&url) };
        let bytes = cache::download_blocking_with_origin_within(&url, cache::MAX_DOWNLOAD, FILE_WAIT, &[], ceiling).map_err(fail)?.bytes;
        // Kept, an empty file would count as downloaded on every later run.
        if bytes.is_empty() {
            return Err(fail(format!("the server sent no bytes for its {key} asset")));
        }
        rustgis_data::open_guard::check(folder).map_err(|e| fail(e.to_string()))?;
        rustgis_data::io::write_atomic(&path, &bytes).map_err(|e| fail(e.to_string()))?;
        Ok((path, false, cut, entry))
    }

    /// The item as a list gives it: a STAC item whose one asset is the file saved, by its name in
    /// the folder (the list is saved there), so the folder can be moved.
    fn list_entry(item: &stac::Item, key: &str, media: &str, file: &str) -> Value {
        let mut asset = json!({"href": file});
        if !media.is_empty() {
            asset["type"] = json!(media);
        }
        let mut entry = json!({
            "type": "Feature",
            "stac_version": "1.0.0",
            "id": item.id,
            "geometry": item.geometry,
            "properties": {"datetime": (item.own_datetime && !item.datetime.is_empty()).then_some(&item.datetime)},
            "links": [],
            "assets": {key: asset},
        });
        if let Some(bbox) = item.bbox {
            entry["bbox"] = json!(bbox);
        }
        if !item.collection.is_empty() {
            entry["collection"] = json!(item.collection);
        }
        entry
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
        let text = serde_json::to_vec_pretty(&json!({"type": "FeatureCollection", "features": entries})).map_err(|e| e.to_string())?;
        rustgis_data::io::write_atomic(&path, &text).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok((path.display().to_string(), replaced))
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
        let extension = match last.rsplit_once('.') {
            Some((_, e)) if !e.is_empty() && e.len() <= 8 => e.to_string(),
            _ if media.contains("tiff") => "tif".into(),
            _ if media.contains("las") => "laz".into(),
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

        #[test]
        fn web_href_accepts_upper_case_and_login_bound_schemes() {
            assert!(is_web_href("https://example.org/a.tif"));
            assert!(is_web_href("HTTP://example.org/a.tif"));
            let bound = rustgis_data::login_address::bind("0123456789abcdef", "https://example.org", "HTTPS://example.org/a.tif").unwrap();
            assert!(is_web_href(&bound));
            assert!(!is_web_href("s3://bucket/a.tif"));
            assert!(!is_web_href("rustgis-login:0123456789abcdef:19:https://example.org:s3://bucket/a.tif"));
        }
    }
}
