//! Zarr stores: what they hold, and a variable's 2D slice added as a raster layer — from a folder
//! (read again when the project opens) or a web address (its chunks fetched; the slice is kept in
//! the project).

#[cfg(not(target_arch = "wasm32"))]
use std::collections::HashMap;
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

#[cfg(not(target_arch = "wasm32"))]
use rustgis_data::loss::{LossCode, Note};
use rustgis_data::raster::{self, Crs, zarr};
use rustgis_map::raster::RasterLayer;
#[cfg(not(target_arch = "wasm32"))]
use rustgis_map::raster::ZarrTime;
use serde_json::Value;

use super::{b, ps};
use crate::{CmdResult, CommandSpec as C, Session};

pub fn commands() -> Vec<C> {
    vec![
        C::new("raster.zarrInfo", "Zarr Variables", "Home › Add › Add Data › Zarr", info).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network).with(crate::policy::Effect::Files))
            .view()
            .params(r#"{"path": "a Zarr store's folder" | "url": "https://… a store (one with no consolidated metadata needs variable)", "bbox"?: [west, south, east, north] (in the grid's coordinates: the window of cells it is in a variable's grid, for layer.addZarr's cells), "variable"?: (its path in the store: with bbox, or for a store with no consolidated metadata; default the first), "anonymous"?: bool (read without any saved login, S3 connection or implicit credentials)} → variables with their dimensions, chunks and shards' chunks (innerChunks)"#),
        C::new("zarr.series", "Time Series at a Point", "View › Time Series", series).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network).with(crate::policy::Effect::Files)).view().params(
            r#"{"lon", "lat", "layer"? (a Zarr layer: its store, variable and steps; default the active layer) | "path": folder | "url": "https://…", "variable"?, "index"?: {"level": 0} (the other dimensions' steps), "start"?, "end"?: dates (default: the layer's period, else the whole axis), "crs"?: for a projected store that doesn't say, "anonymous"?: bool (read without any saved login, S3 connection or implicit credentials)} → dates, values (null for no data) and labels along the variable's time dimension at the cell holding the point (desktop)"#,
        ),
        C::new("zarr.reduce", "Summarise Zarr Over Time", "View › Time Series", reduce).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network).with(crate::policy::Effect::Files)).params(
            r#"{"layer"? (a Zarr layer: its store, variable and steps; default the active layer) | "path": folder | "url": "https://…", "variable"?, "index"?, "stat": "mean"|"min"|"max"|"sum"|"std" (the population standard deviation, n)|"count"|"countAbove", "above"?: number (countAbove's threshold), "start"?, "end"?: dates (default: the layer's period, else the whole axis), "months"?: [1–12] (a season across years: [12, 1, 2]), "minValid"?: 0–1 (a cell with a smaller share of values is left empty; default 0), "name"?: text, "crs"?, "anonymous"?: bool (read without any saved login, S3 connection or implicit credentials)} → a raster layer of the statistic (desktop)"#,
        )
        .read_ahead(REDUCING, true, |s, p, _| Ok(reduce_ahead(s, p).into())),
        C::new("layer.addZarr", "Add Zarr Variable", "Home › Add › Add Data", add).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network).with(crate::policy::Effect::Files)).params(
            r#"{"path": folder | "url": "https://…", "variable"?: "its path in the store (default: the first)", "index"?: {"time": 3, "level": 0} (other dimensions' steps, default 0), "cells"?: [first column, first row, end column, end row] (a window of the map's cells as stored, the ends not included, at least 2 × 2: only the chunks it touches are read, and in shards only their chunks it needs, by range) | "bbox"?: [west, south, east, north] (a window by the grid's coordinates: degrees for a longitude/latitude grid; its coordinates are read to place it), "crs"?: "EPSG:… for a store that doesn't say", "name"?: text, "time"?: bool (follow the time slider: the layer shows the step the slider is at, and turns the slider on over the variable's dates when it is off; with cells or bbox, each step reads only that window; desktop), "start"?, "end"?: dates (with time: the period to take, for an axis longer than the slider's 20,000 steps), "ran"?: (internal: a slice the app has read), "summary"?: bool (internal: with ran, a summary over time rather than a slice), "anonymous"?: bool (read without any saved login, S3 connection or implicit credentials)}"#,
        )
        .read_ahead(ADDING, true, add_ahead),
    ]
}

/// Where a store is: a folder, or a web address.
enum Source {
    Dir(String),
    Url(String),
}

fn source(p: &Value) -> Result<Source, String> {
    let s = ps(p, "url").or_else(|| ps(p, "path")).map(str::trim).filter(|s| !s.is_empty()).ok_or("path (a folder) or url is required")?;
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        Ok(Source::Url(s.trim_end_matches('/').to_string()))
    } else {
        Ok(Source::Dir(s.to_string()))
    }
}

/// The selection a command names: `variable` and `index` ({dim: step}).
pub fn selection(p: &Value) -> zarr::Selection {
    let index = match p.get("index") {
        Some(Value::Object(m)) => m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_u64()?))).take(32).collect(),
        _ => Vec::new(),
    };
    zarr::Selection { variable: ps(p, "variable").map(str::trim).unwrap_or("").to_string(), index, window: None }
}

/// A store's root as a layer's first name: its folder or address's last part, without `.zarr`.
pub fn store_name(root: &str) -> String {
    let last = root.trim_end_matches('/').rsplit(['/', '\\']).next().unwrap_or("zarr");
    last.strip_suffix(".zarr").unwrap_or(last).to_string()
}

/// A slice's layer name: the store's name when it is a `.zarr` folder or address (not a version
/// folder such as CMIP6's `v20190308`), then the variable and its steps (`label` for each, when
/// given, as `tas 1850-01-15`).
pub fn layer_name(root: &str, sel: &zarr::Selection, labels: &[String]) -> String {
    let what = if labels.is_empty() { sel.label() } else { format!("{} {}", sel.variable, labels.join(" ")) };
    if root.trim_end_matches('/').to_ascii_lowercase().ends_with(".zarr") { format!("{} {what}", store_name(root)) } else { what }
}

/// Whether a fetch's error means the file isn't there: a 404, or a 403 as S3 answers for a key
/// that doesn't exist when listing isn't allowed. Decided by the HTTP status, never by digits
/// found in the message.
pub fn is_absent(error: &str) -> bool {
    matches!(crate::render::rustgis_tiles::cache::http_status(error), Some(404 | 403))
}

/// Fetches files of a store by web address, several at a time; a missing one (see [`is_absent`])
/// is left out. Also says how many were refused with 403, so a store that refuses everything
/// (access denied) isn't taken for an empty one.
#[cfg(not(target_arch = "wasm32"))]
fn fetch(root: &str, keys: &[String], anonymous: bool) -> Result<(HashMap<String, Vec<u8>>, usize), String> {
    fetch_items(root, &keys.iter().map(|k| (k.clone(), k.clone())).collect::<Vec<_>>(), anonymous)
}

/// Fetches bytes of a store's files ([`zarr::Part`]s, by range), each kept by its id, as [`fetch`].
#[cfg(not(target_arch = "wasm32"))]
fn fetch_parts(root: &str, parts: &[zarr::Part], anonymous: bool) -> Result<(HashMap<String, Vec<u8>>, usize), String> {
    use crate::render::rustgis_tiles::cache::{RANGE, TAIL};
    let items: Vec<(String, String)> = parts
        .iter()
        .map(|p| {
            let at = match p.span {
                zarr::Span::Bytes(a, b) => format!("{RANGE}{a}-{b}"),
                zarr::Span::Tail(n) => format!("{TAIL}{n}"),
            };
            (p.id.clone(), format!("{}{at}", p.key))
        })
        .collect();
    fetch_items(root, &items, anonymous)
}

/// Fetches what a slice's plan reads: its whole files, its bytes of files, then (a window of a
/// sharded variable) the shards' chunks their indexes give. A file refused (HTTP 403) is counted.
#[cfg(not(target_arch = "wasm32"))]
fn fetch_plan(root: &str, store: &zarr::Store, plan: &zarr::Plan, anonymous: bool) -> Result<(HashMap<String, Vec<u8>>, usize), String> {
    let (mut got, mut forbidden) = (HashMap::new(), 0);
    let mut total = 0u64;
    // In batches, Cancel looked at before each, all within what one fetch may take.
    let mut add = |(files, refused): (HashMap<String, Vec<u8>>, usize), got: &mut HashMap<String, Vec<u8>>| {
        total = files.values().fold(total, |n, b| n.saturating_add(b.len() as u64));
        if total > zarr::MAX_READ {
            let why = format!("more than {} GB to read: take a smaller part", zarr::MAX_READ >> 30);
            return Err(crate::sources::message_with_address(root, &why));
        }
        got.extend(files);
        forbidden += refused;
        Ok(())
    };
    let check = || rustgis_data::progress::check().map_err(|e| e.to_string());
    for keys in plan.keys.chunks(SERIES_BATCH) {
        check()?;
        add(fetch(root, keys, anonymous)?, &mut got)?;
    }
    for parts in plan.parts.chunks(SERIES_BATCH) {
        check()?;
        add(fetch_parts(root, parts, anonymous)?, &mut got)?;
    }
    let inner = zarr::inner_parts(store, plan, &got).map_err(|e| crate::sources::message_with_address(root, &e.to_string()))?;
    for parts in inner.chunks(SERIES_BATCH) {
        check()?;
        add(fetch_parts(root, parts, anonymous)?, &mut got)?;
    }
    Ok((got, forbidden))
}

/// [`fetch`] of `(id, file)` pairs: each file (a key, with a byte range's mark) kept by its id.
#[cfg(not(target_arch = "wasm32"))]
fn fetch_items(root: &str, keys: &[(String, String)], anonymous: bool) -> Result<(HashMap<String, Vec<u8>>, usize), String> {
    use std::sync::Mutex;
    let out = Mutex::new(HashMap::new());
    let forbidden = std::sync::atomic::AtomicUsize::new(0);
    // All the files fetched together, within what a folder's read takes, so many chunks each
    // within the download limit can't fill the memory.
    let total = std::sync::atomic::AtomicU64::new(0);
    let failure: Mutex<Option<String>> = Mutex::new(None);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let capture = rustgis_data::diagnostics::Capture::current();
    let still = crate::render::rustgis_tiles::cache::current_still();
    // Each file is fetched within the store's reach: a store a document read from the internet
    // named ([`crate::received::hold`]) is held there, and so are its files, whose own addresses
    // the hold never saw.
    let store = {
        use crate::render::rustgis_tiles::cache::ceiling_for;
        ceiling_for(root).narrow(ceiling_for(&format!("{root}/")))
    };
    let work = || {
        crate::render::rustgis_tiles::cache::with_optional_still(still.clone(), || {
            let _diagnostic_scope = capture.enter();
            loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some((id, k)) = keys.get(i) else { break };
                if failure.lock().is_ok_and(|f| f.is_some()) {
                    break;
                }
                // A missing file is an expected answer here (see `is_absent`), not a failure:
                // one omission note replaces its 404/403 diagnostics; real failures still say why.
                let target = crate::service_logins::fetch_url(anonymous, &format!("{root}/{k}"));
                let got = crate::render::rustgis_tiles::cache::download_blocking_omitting_at(&target, &[404, 403], store);
                match got {
                    Ok(b) => {
                        let len = b.len() as u64;
                        if total.fetch_add(len, std::sync::atomic::Ordering::Relaxed).saturating_add(len) > zarr::MAX_READ {
                            if let Ok(mut f) = failure.lock() {
                                f.get_or_insert(crate::sources::message_with_address(
                                    root,
                                    &format!("more than {} GB to read: take a smaller part", zarr::MAX_READ >> 30),
                                ));
                            }
                            break;
                        }
                        if let Ok(mut o) = out.lock() {
                            o.insert(id.clone(), b);
                        }
                    }
                    Err(e) if is_absent(&e) => {
                        if crate::render::rustgis_tiles::cache::http_status(&e) == Some(403) {
                            forbidden.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                    Err(e) => {
                        if let Ok(mut f) = failure.lock() {
                            // Said by the file's address, without a byte range's mark.
                            let file = k.split_once('#').map_or(k.as_str(), |(f, _)| f);
                            f.get_or_insert(crate::sources::message_with_address(&format!("{root}/{file}"), &e));
                        }
                    }
                }
            }
        })
    };
    std::thread::scope(|scope| {
        let started = (0..8.min(keys.len().max(1))).filter(|_| std::thread::Builder::new().spawn_scoped(scope, work).is_ok()).count();
        // A thread the system refuses costs speed: with none, the files are fetched here.
        if started == 0 {
            work();
        }
    });
    if let Some(e) = failure.into_inner().ok().flatten() {
        return Err(e);
    }
    let out = out.into_inner().map_err(|_| "a fetch failed".to_string())?;
    Ok((out, forbidden.into_inner()))
}

#[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
#[cfg(all(test, not(target_arch = "wasm32")))]
mod transport_tests {
    /// Drive the real chunk-fetch scoped thread and its blocking native sender. The listening
    /// socket spies on sends; no portal or remote endpoint is involved.
    #[test]
    fn permission_transport_zarr_chunk_thread_sends_nothing_after_revocation() {
        use crate::render::rustgis_tiles::cache;
        use std::{
            io::Write,
            sync::{
                Arc, Mutex,
                atomic::{AtomicBool, Ordering::SeqCst},
                mpsc::channel,
            },
            time::Duration,
        };
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let root = format!("http://{}/synthetic.zarr", listener.local_addr().unwrap());
        let live = Arc::new(AtomicBool::new(true));
        let (entered, entry) = channel();
        let (release, released) = channel();
        let released = Mutex::new(released);
        let first = AtomicBool::new(true);
        let flag = live.clone();
        let still: cache::Still = Arc::new(move || {
            if first.swap(false, SeqCst) {
                entered.send(()).unwrap();
                released.lock().unwrap().recv().unwrap();
            }
            flag.load(SeqCst)
        });
        let worker = std::thread::spawn(move || cache::with_still(still, || super::fetch(&root, &["a/0.0".into()], false)));
        let held = entry.recv_timeout(Duration::from_secs(10)).is_ok();
        live.store(false, SeqCst);
        let _ = release.send(());
        // On a broken propagation path, answer a mistakenly sent request before failing, so
        // the regression doesn't leave a blocking HTTP worker behind in the test suite.
        let sent = listener.accept();
        let mut sends = 0;
        if let Ok((mut stream, _)) = sent {
            sends += 1;
            let _ = stream.write_all(b"HTTP/1.1 500 Synthetic\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
        let result = worker.join().unwrap();
        assert!(held, "the real chunk worker must inherit the initiating predicate");
        assert!(result.unwrap_err().contains("cancelled"));
        assert_eq!(sends, 0);
        assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }

    /// The files of a store a document read from the internet named are fetched within the
    /// store's hold, though the hold never saw their own addresses: one on this computer isn't
    /// asked for.
    #[test]
    fn a_held_stores_files_are_held_too() {
        use crate::render::rustgis_tiles::cache;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let root = format!("http://{}/held.zarr", listener.local_addr().unwrap());
        cache::restrict_to_public(&root);
        let result = super::fetch(&root, &["zarr.json".into()], false);
        assert_eq!(listener.accept().map(|_| ()).unwrap_err().kind(), std::io::ErrorKind::WouldBlock, "a file of the store was asked for");
        assert!(result.is_err(), "{result:?}");
    }
}

/// Rounds of [`zarr::member_keys`] a store whose root lists no arrays is read in: the variable
/// and its groups, then its dimensions' coordinates, then theirs (none, in the stores seen).
#[cfg(not(target_arch = "wasm32"))]
const MEMBER_ROUNDS: usize = 3;

/// A store's metadata from its web address ([`read_store`]).
#[cfg(not(target_arch = "wasm32"))]
fn store_at(url: &str, variable: &str, anonymous: bool) -> Result<zarr::Store, String> {
    read_store(url, variable, anonymous).map(|(store, _)| store)
}

/// A store's metadata from its web address, and whether it holds only what was found from
/// `variable`. A root group that lists no arrays (no consolidated metadata,
/// [`zarr::lists_no_arrays`]) has them found by name from `variable` ([`zarr::member_keys`]), in up
/// to [`MEMBER_ROUNDS`] rounds; with no `variable`, that is refused.
#[cfg(not(target_arch = "wasm32"))]
fn read_store(url: &str, variable: &str, anonymous: bool) -> Result<(zarr::Store, bool), String> {
    let keys: Vec<String> = zarr::METADATA_KEYS.iter().map(|k| k.to_string()).collect();
    let (got, forbidden) = fetch(url, &keys, anonymous)?;
    // Every metadata file refused: access is denied, not a store without metadata.
    if got.is_empty() && forbidden > 0 {
        return Err(crate::sources::message_with_address(url, "access denied (HTTP 403)"));
    }
    let mut docs: Vec<(String, Vec<u8>)> = got.into_iter().collect();
    let partial = zarr::lists_no_arrays(&docs);
    if partial {
        if variable.trim().is_empty() {
            return Err(crate::sources::message_with_address(
                url,
                "the store's root has no consolidated metadata, so its arrays aren't listed: give the variable's name (\"variable\"), or the address of one array",
            ));
        }
        let mut tried = std::collections::HashSet::new();
        for round in 0..MEMBER_ROUNDS {
            let next: Vec<String> = zarr::member_keys(&docs, variable).into_iter().filter(|k| tried.insert(k.clone())).collect();
            if next.is_empty() {
                break;
            }
            let (found, refused) = fetch(url, &next, anonymous)?;
            // The variable's own files refused: access is denied. Later rounds' coordinates may
            // just not exist, which S3 answers with 403 too (`is_absent`).
            if round == 0 && refused > 0 && found.is_empty() {
                return Err(crate::sources::message_with_address(url, "access denied (HTTP 403)"));
            }
            docs.extend(found);
        }
    }
    // Found by name from the variable: one that isn't there is said, not read as an empty store.
    let name = variable.trim().trim_matches('/');
    let store = zarr::parse_store(&docs).ok().filter(|st| !partial || st.array(name).is_some());
    let store = match store {
        Some(st) => st,
        None if partial => {
            return Err(crate::sources::message_with_address(
                url,
                &format!("no array named {name} in the store, whose root has no consolidated metadata: check the variable's path"),
            ));
        }
        None => zarr::parse_store(&docs).map_err(|e| crate::sources::message_with_address(url, &e.to_string()))?,
    };
    Ok((store, partial))
}

/// `raster.zarrInfo`. It reads the store's metadata and coordinates on the UI thread, with no
/// Cancel, as it did before windows: the Add Data › Zarr dialog reads them off the frame, and none
/// of the background paths takes a command that answers with what a store holds yet. A `"bbox"`
/// adds the variable's two map coordinates, read whole (none for a grid its `spatial:transform`
/// places): at most `MAX_COORDS` values each (32 MB
/// as Float64), each file a download of at most 60 s. A store whose root lists no arrays is read
/// in up to [`MEMBER_ROUNDS`] more rounds of metadata files ([`store_at`]), each at most
/// `zarr::member_keys`' 163 names (one or two files each), fetched several at a time.
fn info(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, p);
        Err("in the web app, open Zarr stores with Home › Add › Add Data › Zarr…".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let anonymous = s.web_logins.is_anonymous() || b(p, "anonymous") == Some(true);
        let (root, store, mut v) = info_of(p, anonymous)?;
        // A bbox: the window of cells it is in a variable's grid, for layer.addZarr's cells.
        if let Some(asked) = asked_window(p)? {
            // Cells are given to layer.addZarr, which checks them against the grid; here only a
            // box is placed.
            if matches!(asked, Asked::Cells(_)) {
                return Err("raster.zarrInfo takes a bbox, which it gives as cells: give cells to layer.addZarr".into());
            }
            let mut sel = zarr::Selection { variable: ps(p, "variable").map(str::trim).unwrap_or("").to_string(), ..Default::default() };
            pick_variable(&store, &mut sel)?;
            let cut = place_window(&root, &store, &mut sel, Some(asked), anonymous)?;
            let w = sel.window.unwrap_or_default();
            v["window"] = serde_json::json!({"variable": sel.variable, "cells": [w.x0, w.y0, w.x1, w.y1], "notes": cut});
        }
        Ok(v)
    }
}

/// [`info`] of the store a command names: its root, metadata and what it holds.
#[cfg(not(target_arch = "wasm32"))]
fn info_of(p: &Value, anonymous: bool) -> Result<(String, zarr::Store, Value), String> {
    match source(p)? {
        Source::Dir(d) => {
            let store = zarr::read_metadata(Path::new(&d)).map_err(|e| format!("{d}: {e}"))?;
            let mut chunks = HashMap::new();
            // The coordinate chunks, read as read_dir reads a slice's: files only, bounded.
            let mut total = 0u64;
            for k in zarr::info_keys(&store) {
                let path = Path::new(&d).join(&k);
                let Ok(meta) = std::fs::metadata(&path) else { continue };
                if !meta.is_file() || meta.len() > zarr::MAX_CHUNK_FILE {
                    continue;
                }
                total = total.saturating_add(meta.len());
                if total > zarr::MAX_READ {
                    return Err(format!("{d}: the coordinates are too large to read"));
                }
                if let Ok(b) = rustgis_data::provenance::read(&path) {
                    chunks.insert(k, b);
                }
            }
            let v = zarr::info(&store, &chunks);
            Ok((d, store, v))
        }
        Source::Url(u) => {
            let store = store_at(&u, ps(p, "variable").unwrap_or(""), anonymous)?;
            let (chunks, _) = fetch(&u, &zarr::info_keys(&store), anonymous)?;
            let v = zarr::info(&store, &chunks);
            Ok((u, store, v))
        }
    }
}

/// The variable to read: the one named, else the store's first that can be read.
pub fn pick_variable(store: &zarr::Store, sel: &mut zarr::Selection) -> Result<(), String> {
    if sel.variable.is_empty() {
        sel.variable = store
            .variables()
            .iter()
            .find(|v| v.unsupported().is_none())
            .map(|v| v.path.clone())
            .ok_or("the store has no variable that can be read")?;
    }
    Ok(())
}

/// Keep a typed WKT's compatibility choice, or a shift it gives that isn't applied, with the decoded
/// raster's other read notices, when the raster is in the typed system ([`zarr::typed_crs_note`]):
/// a store that gives its own system, or a longitude/latitude grid, doesn't use it. For a web
/// read, which assembles the raster itself; a folder's read says it ([`zarr::read_dir_in`]).
#[cfg(not(target_arch = "wasm32"))]
fn crs_lost(r: &mut raster::Raster, text: Option<&str>, store: &zarr::Store, variable: &str) {
    if let Some(note) = text.and_then(|t| zarr::typed_crs_note(store, variable, r, t))
        && !r.lost.says(note.as_str())
    {
        r.lost.push(note);
    }
}

/// The window a command asks for: `"cells"`, or `"bbox"` in the grid's coordinates.
#[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "windowed reads are desktop only"))]
enum Asked {
    Cells(zarr::Window),
    Bbox([f64; 4]),
}

fn asked_window(p: &Value) -> Result<Option<Asked>, String> {
    let four = |k: &str| -> Result<Option<Vec<f64>>, String> {
        match p.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Array(v)) if v.len() == 4 && v.iter().all(Value::is_number) => {
                Ok(Some(v.iter().filter_map(Value::as_f64).collect()))
            }
            Some(_) => Err(format!("{k} is four numbers")),
        }
    };
    match (four("cells")?, four("bbox")?) {
        (Some(_), Some(_)) => Err("give cells or bbox, not both".into()),
        (Some(c), None) => {
            let whole = |v: f64| (v >= 0.0 && v.fract() == 0.0 && v < u64::MAX as f64).then_some(v as u64);
            match c.iter().map(|v| whole(*v)).collect::<Option<Vec<u64>>>().as_deref() {
                Some(&[x0, y0, x1, y1]) => Ok(Some(Asked::Cells(zarr::Window { x0, y0, x1, y1 }))),
                _ => Err("cells is [first column, first row, end column, end row], whole numbers from 0".into()),
            }
        }
        (None, Some(b)) => Ok(Some(Asked::Bbox([b[0], b[1], b[2], b[3]]))),
        (None, None) => Ok(None),
    }
}

/// Puts the window asked for on `sel`: a box placed by the variable's coordinates (read from the
/// store at `root`). What is said of it: a box reaching past the grid, read only within it; a box
/// within one cell along an axis, read as two there.
#[cfg(not(target_arch = "wasm32"))]
fn place_window(
    root: &str,
    store: &zarr::Store,
    sel: &mut zarr::Selection,
    asked: Option<Asked>,
    anonymous: bool,
) -> Result<Vec<String>, String> {
    let at = |e: rustgis_data::DataError| crate::sources::message_with_address(root, &e.to_string());
    match asked {
        None => Ok(Vec::new()),
        Some(Asked::Cells(w)) => {
            sel.window = Some(w);
            Ok(Vec::new())
        }
        Some(Asked::Bbox(bbox)) => {
            let coords = store_files(root, &zarr::window_keys(store, &sel.variable).map_err(at)?, anonymous)?;
            let (w, cut, widened) = zarr::window_of(store, &sel.variable, &coords, bbox).map_err(at)?;
            sel.window = Some(w);
            // A window's ends are exclusive; the text gives the last column and row read.
            let cells = format!("columns {}–{} and rows {}–{}", w.x0, w.x1.saturating_sub(1), w.y0, w.y1.saturating_sub(1));
            let mut said = Vec::new();
            if cut {
                said.push(format!("the bbox reaches past the grid: only {cells} within it are read"));
            }
            if widened {
                said.push(format!("the bbox is within one cell along an axis, and a window is 2 × 2 cells at least: {cells} are read"));
            }
            Ok(said)
        }
    }
}

/// What `layer.addZarr` is called while it reads on a thread of its own.
const ADDING: &str = "Add Zarr Variable";

/// `layer.addZarr`. The desktop app reads a slice, or a following layer's first steps, on a thread of
/// its own with Cancel ([`add_ahead`]); elsewhere they are read here, waited for. A web store's slice
/// the Add Data › Zarr dialog fetched itself is handed over (`"ran"`). A window bounds the read:
/// `"cells"` reads only the chunks it touches and its part of the coordinates; `"bbox"` first reads
/// the variable's two map coordinates whole (none for a grid its `spatial:transform` places), at
/// most `MAX_COORDS` values each (32 MB as Float64), each file a download of at most 60 s.
pub(crate) fn add(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(ahead) = super::reads::take::<Result<Added, String>>(s, ADDING) {
        return ahead?.land(s, p);
    }
    let asked = asked_window(p)?;
    if b(p, "time") == Some(true) {
        if p.get("ran").is_some_and(|r| !r.is_null()) {
            return Err("time and ran don't go together".into());
        }
        #[cfg(target_arch = "wasm32")]
        return Err("in the web app, a Zarr variable can't follow the time slider yet".into());
    }
    let src = source(p)?;
    let sel = selection(p);
    let crs = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty());
    let crs_parsed = crs.map(Crs::parse_coded).transpose()?;
    let root = match &src {
        Source::Dir(d) | Source::Url(d) => d.clone(),
    };
    // A slice the app read itself (the web app, or a store by address): its GeoTIFF, handed over.
    if p.get("ran").is_some_and(|v| !v.is_null()) && !s.policy_user() {
        return Err("internal read results are reserved for the app".into());
    }
    if let Some(id) = super::f(p, "ran").filter(|v| *v >= 0.0 && v.fract() == 0.0).map(|v| v as u64) {
        let i = s.work.downloaded.iter().position(|(d, _)| *d == id).ok_or("no such read (it was dropped when another project opened)")?;
        let (_, tif) = s.work.downloaded.remove(i);
        // What reading the store said, a typed system's notes among them, is said by the app that
        // read it, which has the store: its GeoTIFF doesn't carry it (`zarrui::poll`).
        let mut r = raster::read_bytes("zarr.tif", &tif).map_err(|e| e.to_string())?;
        r.source = Some(root.clone());
        let name = ps(p, "name").map(str::to_string).unwrap_or_else(|| layer_name(&root, &sel, &[]));
        let mut layer = RasterLayer::from_shared(r, format!("{}.tif", store_name(&root)), tif);
        // The layer is its GeoTIFF's bytes (`from_bytes`: no path), so it's never read again from
        // the store and `subdataset` only names it: a slice by its variable and steps, a summary
        // (said by the app that worked it out) by nothing, so it isn't taken for a slice.
        let summary = super::b(p, "summary") == Some(true);
        layer.subdataset = (!summary).then(|| sel.label());
        // The coordinate system given for a store that doesn't say (the app, which has the store,
        // gives none for one that does), kept for a slice's series and summaries, as a folder's
        // slice keeps it. A summary has neither, and its GeoTIFF names its own (#5540).
        layer.crs = crs.filter(|_| !summary).map(str::to_string);
        return super::raster::add_raster(s, &name, layer);
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (crs_parsed, src, asked);
        Err("in the web app, add Zarr variables with Home › Add › Add Data › Zarr…".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        // Checked above, and read again from `p` where the read is made.
        let _ = (crs_parsed, src, asked);
        AddAsked::of(s, p).read()?.land(s, p)
    }
}

/// A variable `layer.addZarr` read, to be added.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) enum Added {
    Slice(Box<Slice>),
    Following(Box<Following>),
}

/// A slice read, as the layer it adds.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct Slice {
    name: String,
    layer: RasterLayer,
    anonymous: bool,
}

/// A variable that is to follow the time slider: its first step read, and the one the slider is at.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct Following {
    root: String,
    zt: ZarrTime,
    first: std::sync::Arc<raster::Raster>,
    /// The step the slider was at when it was asked for, when that isn't the first.
    at: Option<(usize, std::sync::Arc<raster::Raster>)>,
    anonymous: bool,
    said: Vec<String>,
}

/// What `layer.addZarr` asks for, captured from the session.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct AddAsked {
    p: Value,
    anonymous: bool,
    /// The time slider's window, while it is on.
    slider: Option<(f64, f64)>,
}

/// Reads what `layer.addZarr` adds on a thread of its own: not a slice the app read itself (`ran`).
#[cfg(not(target_arch = "wasm32"))]
fn add_ahead(s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    if p.get("ran").is_some_and(|r| !r.is_null()) {
        return Ok(Default::default());
    }
    let asked = AddAsked::of(s, p);
    Ok(Some(super::reads::ahead(ADDING, ADDING.into(), move || asked.read())).into())
}

#[cfg(target_arch = "wasm32")]
use super::reads::no_read as add_ahead;

#[cfg(not(target_arch = "wasm32"))]
impl AddAsked {
    pub(crate) fn of(s: &Session, p: &Value) -> AddAsked {
        AddAsked {
            p: p.clone(),
            anonymous: s.web_logins.is_anonymous() || b(p, "anonymous") == Some(true),
            slider: s.map().time.as_ref().map(rustgis_map::time::TimeSlider::window),
        }
    }

    pub(crate) fn read(self) -> Result<Added, String> {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let asked = asked_window(&self.p)?;
        if b(&self.p, "time") == Some(true) {
            read_following(&self.p, asked, self.anonymous, self.slider).map(|f| Added::Following(Box::new(f)))
        } else {
            read_one(&self.p, asked, self.anonymous)
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Added {
    pub(crate) fn land(self, s: &mut Session, p: &Value) -> CmdResult {
        match self {
            Added::Slice(slice) => {
                let Slice { name, layer, anonymous } = *slice;
                let out = super::raster::add_raster(s, &name, layer)?;
                if anonymous {
                    keep_anonymous(s);
                }
                Ok(out)
            }
            Added::Following(following) => following.land(s, p),
        }
    }
}

/// The layer just added is read without any saved login from now on.
#[cfg(not(target_arch = "wasm32"))]
fn keep_anonymous(s: &mut Session) {
    if let Some(id) = s.active_layer
        && let Some(l) = s.map_mut().layer_mut(id)
    {
        l.anonymous = true;
        if let Some(rl) = l.raster.as_mut() {
            rl.anonymous = true;
        }
    }
}

/// Reads a slice from its store.
#[cfg(not(target_arch = "wasm32"))]
fn read_one(p: &Value, asked: Option<Asked>, anonymous: bool) -> Result<Added, String> {
    let mut sel = selection(p);
    let crs = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty());
    let crs_parsed = crs.map(Crs::parse_coded).transpose()?;
    match source(p)? {
        Source::Dir(d) => {
            let store = zarr::read_metadata(Path::new(&d)).map_err(|e| format!("{d}: {e}"))?;
            pick_variable(&store, &mut sel)?;
            let cut = place_window(&d, &store, &mut sel, asked, false)?;
            let mut r = zarr::read_dir_in(&store, Path::new(&d), &sel.label(), crs).map_err(|e| format!("{d}: {e}"))?;
            r.lost.extend(cut);
            let name = ps(p, "name").map(str::to_string).unwrap_or_else(|| r.name.clone());
            // Absolute, so the project finds the store again from anywhere.
            let full = std::path::absolute(&d).map(|p| p.display().to_string()).unwrap_or(d);
            // A window is kept in the project as a GeoTIFF, as a web store's slice is, and its
            // label only names it: an older RustGIS reading the folder again by the label would
            // read the whole slice and save it back without the window. The layer is read from
            // its GeoTIFF (embedded bytes come before a path, in older versions too); its path
            // only keeps where the store is, for a series or summary from the layer once the
            // project opens again.
            let mut layer = if sel.window.is_some() {
                r.source = Some(full.clone());
                let tif = zarr::write_project_slice(&r).map_err(|e| e.to_string())?;
                let mut layer = RasterLayer::from_written(r, format!("{}.tif", store_name(&full)), tif);
                layer.path = Some(full);
                layer
            } else {
                RasterLayer::from_path(r, full)
            };
            layer.subdataset = Some(sel.label());
            // A window's GeoTIFF is reopened without its store, so it keeps the typed system only
            // where the store gives none: the only case that used it (#5540).
            let unused = sel.window.is_some() && zarr::grid_crs(&store, &sel.variable).is_some();
            layer.crs = crs.filter(|_| !unused).map(str::to_string);
            Ok(Added::Slice(Box::new(Slice { name, layer, anonymous: false })))
        }
        Source::Url(u) => {
            let store = store_at(&u, &sel.variable, anonymous)?;
            pick_variable(&store, &mut sel)?;
            let cut = place_window(&u, &store, &mut sel, asked, anonymous)?;
            let plan = zarr::plan(&store, &sel).map_err(|e| crate::sources::message_with_address(&u, &e.to_string()))?;
            let (chunks, forbidden) = fetch_plan(&u, &store, &plan, anonymous)?;
            if forbidden > 0 {
                return Err(crate::sources::message_with_address(
                    &u,
                    &format!("access denied (HTTP 403) to {forbidden} of the slice's chunks"),
                ));
            }
            let name = ps(p, "name").map(str::to_string).unwrap_or_else(|| layer_name(&u, &sel, &[]));
            let mut r = zarr::assemble(&store, &plan, &chunks, &name, crs_parsed)
                .map_err(|e| crate::sources::message_with_address(&u, &e.to_string()))?;
            r.lost.extend(cut);
            crs_lost(&mut r, crs, &store, &sel.variable);
            r.source = Some(u.clone());
            // Kept in the project as a GeoTIFF: a web store isn't fetched again when it opens.
            // The writer refuses systems its keys cannot preserve, as for a directory window or
            // a slice handed over by the UI.
            let tif = zarr::write_project_slice(&r).map_err(|e| e.to_string())?;
            let mut layer = RasterLayer::from_written(r, format!("{}.tif", store_name(&u)), tif);
            layer.subdataset = Some(sel.label());
            // The coordinate system given for a store that doesn't say, kept as a folder's slice
            // keeps it, so a time series read from the layer finds it; only where the store gives
            // none, the only case that used it (#5540).
            layer.crs = crs.filter(|_| zarr::grid_crs(&store, &sel.variable).is_none()).map(str::to_string);
            Ok(Added::Slice(Box::new(Slice { name, layer, anonymous })))
        }
    }
}

// --- Following the time slider (opengeos/RustGIS#554) --------------------------------------------

/// Slices kept for layers that follow the time slider, by store and selection: the last few, so
/// stepping back and forth or looping doesn't read them again.
#[cfg(not(target_arch = "wasm32"))]
const SLICES_KEPT: usize = 8;

/// The slices kept (see [`SLICES_KEPT`]), newest last.
#[cfg(not(target_arch = "wasm32"))]
fn slices() -> &'static std::sync::Mutex<Vec<(String, std::sync::Arc<raster::Raster>)>> {
    static S: std::sync::OnceLock<std::sync::Mutex<Vec<(String, std::sync::Arc<raster::Raster>)>>> = std::sync::OnceLock::new();
    S.get_or_init(Default::default)
}

/// Web stores' metadata, read once per run (the last few stores).
#[cfg(not(target_arch = "wasm32"))]
fn stores() -> &'static std::sync::Mutex<Vec<CachedStore>> {
    static S: std::sync::OnceLock<std::sync::Mutex<Vec<CachedStore>>> = std::sync::OnceLock::new();
    S.get_or_init(Default::default)
}

#[cfg(not(target_arch = "wasm32"))]
fn is_web(store: &str) -> bool {
    let lower = store.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// A web store kept by [`cached_store`]: its address, the variable its arrays were found from (for
/// a store whose root lists no arrays; `None` for one that lists them all), whether it was read
/// anonymously, and its metadata.
#[cfg(not(target_arch = "wasm32"))]
type CachedStore = (String, Option<String>, bool, std::sync::Arc<zarr::Store>);

/// A web store's metadata, from the run's cache when it was read before. A store whose root lists
/// no arrays holds only those found from the variable it was read for, so it is taken from the
/// cache only for that same variable, and each variable read of it is kept beside the others
/// (among the last four kept): a nested `g/v` read first doesn't stand in for the root's `v`.
#[cfg(not(target_arch = "wasm32"))]
fn cached_store(url: &str, variable: &str, anonymous: bool) -> Result<std::sync::Arc<zarr::Store>, String> {
    let wanted = variable.trim().trim_matches('/');
    let fits =
        |(u, found_from, anon, _): &&CachedStore| u == url && *anon == anonymous && found_from.as_deref().is_none_or(|v| v == wanted);
    if let Some((_, _, _, st)) = stores().lock().ok().and_then(|c| c.iter().find(fits).cloned()) {
        return Ok(st);
    }
    let (st, partial) = read_store(url, variable, anonymous)?;
    let st = std::sync::Arc::new(st);
    if let Ok(mut c) = stores().lock() {
        c.push((url.to_string(), partial.then(|| wanted.to_string()), anonymous, st.clone()));
        let excess = c.len().saturating_sub(4);
        c.drain(..excess);
    }
    Ok(st)
}

/// The window of cells a following layer's steps read.
#[cfg(not(target_arch = "wasm32"))]
fn zt_window(zt: &ZarrTime) -> Option<zarr::Window> {
    zt.window.map(|[x0, y0, x1, y1]| zarr::Window { x0, y0, x1, y1 })
}

/// The key a slice is kept by: its store, selection (with its window) and coordinate system.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn slice_key(zt: &ZarrTime, i: usize) -> String {
    // A folder store rewritten on disk (a model run adding steps) is read again: its metadata's
    // time of change is part of the key.
    let changed = if is_web(&zt.store) {
        String::new()
    } else {
        [".zmetadata", "zarr.json", ".zgroup"]
            .iter()
            .find_map(|f| std::fs::metadata(Path::new(&zt.store).join(f)).and_then(|m| m.modified()).ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or_else(String::new, |d| d.as_millis().to_string())
    };
    format!("{}\u{0}{}\u{0}{}\u{0}{changed}\u{0}{}", zt.store, zt.selection(i), zt.crs.as_deref().unwrap_or(""), zt.read_generation)
}

/// The cache key of a slice, separating anonymous reads from authenticated ones.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn slice_key_for(zt: &ZarrTime, i: usize, anonymous: bool) -> String {
    let key = slice_key(zt, i);
    if anonymous { format!("{key}\u{0}anon") } else { key }
}

#[cfg(not(target_arch = "wasm32"))]
fn is_kept(key: &str) -> bool {
    slices().lock().is_ok_and(|c| c.iter().any(|(k, _)| k == key))
}

/// Slices being read ahead in the background, by key: each is read once, however often the
/// slider moves meanwhile.
#[cfg(not(target_arch = "wasm32"))]
fn reading_ahead() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static R: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = std::sync::OnceLock::new();
    R.get_or_init(Default::default)
}

/// The most threads reading ahead at once.
#[cfg(not(target_arch = "wasm32"))]
const MAX_READ_AHEAD: usize = 2;

#[cfg(not(target_arch = "wasm32"))]
static READ_AHEAD_THREADS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Reads the two steps after `i` in the background, those neither kept nor already being read,
/// on at most [`MAX_READ_AHEAD`] threads: a thread more is skipped (the next step starts one).
#[cfg(not(target_arch = "wasm32"))]
fn read_ahead(zt: ZarrTime, i: usize, anonymous: bool) {
    use std::sync::atomic::Ordering;
    let keys: Vec<(usize, String)> = (i + 1..zt.dates.len())
        .take(2)
        .map(|j| (j, slice_key_for(&zt, j, anonymous)))
        .filter(|(_, k)| !is_kept(k) && !ahead_failed(k) && reading_ahead().lock().is_ok_and(|mut r| r.insert(k.clone())))
        .collect();
    if keys.is_empty() {
        return;
    }
    let release = |keys: &[(usize, String)]| {
        if let Ok(mut r) = reading_ahead().lock() {
            for (_, k) in keys {
                r.remove(k);
            }
        }
    };
    if READ_AHEAD_THREADS.fetch_add(1, Ordering::SeqCst) >= MAX_READ_AHEAD {
        READ_AHEAD_THREADS.fetch_sub(1, Ordering::SeqCst);
        release(&keys);
        return;
    }
    // Whatever ends the thread, a panic on a hostile store included, its keys and its place
    // among the threads are given back.
    struct Done(Vec<String>);
    impl Drop for Done {
        fn drop(&mut self) {
            if let Ok(mut r) = reading_ahead().lock() {
                for k in &self.0 {
                    r.remove(k);
                }
            }
            READ_AHEAD_THREADS.fetch_sub(1, Ordering::SeqCst);
            // A step given back unread (a read before it failed, or panicked) is read off the
            // frame by the next follow, which this wakes.
            landed();
        }
    }
    let ids: Vec<String> = keys.iter().map(|(_, k)| k.clone()).collect();
    let capture = rustgis_data::diagnostics::Capture::current();
    let still = crate::render::rustgis_tiles::cache::current_still();
    let spawned = std::thread::Builder::new().name("zarr-read-ahead".into()).spawn(move || {
        crate::render::rustgis_tiles::cache::with_optional_still(still, || {
            let _diagnostic_scope = capture.enter();
            let _done = Done(keys.iter().map(|(_, k)| k.clone()).collect());
            for (n, (j, k)) in keys.iter().enumerate() {
                let ok = read_step_with(&zt, *j, k.clone(), anonymous).is_ok();
                // Not read ahead again (each follow would): the slider reaching it reads it off the
                // frame, and says why it fails.
                if !ok && let Ok(mut f) = failed_ahead().lock() {
                    f.retain(|x| x != k);
                    f.push(k.clone());
                    let excess = f.len().saturating_sub(FAILED_KEPT);
                    f.drain(..excess);
                }
                release(&keys[n..=n]);
                // A layer waiting for this step off the frame takes it now.
                landed();
                if !ok {
                    break;
                }
            }
        })
    });
    // No thread to be had: nothing is read ahead, and its keys and place are given back.
    if spawned.is_err() {
        drop(Done(ids));
    }
}

/// Steps whose read ahead failed, the last few: not read ahead again until one is read.
#[cfg(not(target_arch = "wasm32"))]
fn failed_ahead() -> &'static std::sync::Mutex<Vec<String>> {
    static F: std::sync::OnceLock<std::sync::Mutex<Vec<String>>> = std::sync::OnceLock::new();
    F.get_or_init(Default::default)
}

#[cfg(not(target_arch = "wasm32"))]
fn ahead_failed(key: &str) -> bool {
    failed_ahead().lock().is_ok_and(|f| f.iter().any(|k| k == key))
}

/// Waits (up to 15 s) for a step being read ahead, so it isn't fetched twice; after that it is
/// read here.
#[cfg(not(target_arch = "wasm32"))]
fn wait_for_read_ahead(key: &str) {
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_secs(15) && reading_ahead().lock().is_ok_and(|r| r.contains(key)) {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Step `i`, once a read ahead of it has finished, so it isn't fetched twice.
#[cfg(not(target_arch = "wasm32"))]
fn read_waiting(zt: &ZarrTime, i: usize, anonymous: bool) -> Result<std::sync::Arc<raster::Raster>, String> {
    // One key for the wait and the read: a store rewritten between them is read once.
    let key = slice_key_for(zt, i, anonymous);
    wait_for_read_ahead(&key);
    read_step_with(zt, i, key, anonymous)
}

/// Step `i` of a following layer's variable, kept as `key` (its [`slice_key`]), from the kept
/// slices or read now.
#[cfg(not(target_arch = "wasm32"))]
#[cfg_attr(not(test), expect(dead_code, reason = "unit tests call read_step directly"))]
pub(crate) fn read_step(zt: &ZarrTime, i: usize, key: String) -> Result<std::sync::Arc<raster::Raster>, String> {
    read_step_with(zt, i, key, false)
}

#[cfg(not(target_arch = "wasm32"))]
fn read_step_with(zt: &ZarrTime, i: usize, key: String, anonymous: bool) -> Result<std::sync::Arc<raster::Raster>, String> {
    use crate::render::rustgis_tiles::cache;
    let still = cache::current_still();
    cache::check_still(&still)?;
    if let Some(r) = kept_slice(&key) {
        cache::check_still(&still)?;
        return Ok(r);
    }
    let r = std::sync::Arc::new(
        read_slice_with(zt, i, anonymous)?
            .ok_or_else(|| crate::sources::message_with_address(&zt.store, &format!("step {i} has no data written")))?,
    );
    // Validate outside shared locks: a predicate may consult other runtime state.
    cache::check_still(&still)?;
    if let Ok(mut f) = failed_ahead().lock() {
        f.retain(|k| *k != key);
    }
    if let Ok(mut c) = slices().lock() {
        c.retain(|(k, _)| *k != key);
        c.push((key, r.clone()));
        let excess = c.len().saturating_sub(SLICES_KEPT);
        c.drain(..excess);
    }
    cache::check_still(&still)?;
    Ok(r)
}

/// A slice kept by [`read_step`], by its key.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn kept_slice(key: &str) -> Option<std::sync::Arc<raster::Raster>> {
    slices().lock().ok().and_then(|c| c.iter().find(|(k, _)| k == key).map(|(_, r)| r.clone()))
}

/// Step `i` of a following layer's variable, read from its store (no slice kept).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_slice_with(zt: &ZarrTime, i: usize, anonymous: bool) -> Result<Option<raster::Raster>, String> {
    if rustgis_map::paths::is_project_relative(&zt.store) {
        return Err(rustgis_map::paths::unknown_folder(&zt.store));
    }
    let sel = zt.selection(i);
    let crs = zt.crs.as_deref().map(str::trim).filter(|c| !c.is_empty());
    let (read, st) = if is_web(&zt.store) {
        let st = cached_store(&zt.store, &zt.variable, anonymous)?;
        let plan = zarr::plan(&st, &zarr::Selection::parse(&sel)).map_err(|e| e.to_string())?;
        // A window's coordinates and, in shards, only its chunks, by range.
        let (chunks, forbidden) = fetch_plan(&zt.store, &st, &plan, anonymous)?;
        // A chunk refused (HTTP 403) isn't one never written: it's said, not read as fill.
        if forbidden > 0 {
            return Err(crate::sources::message_with_address(
                &zt.store,
                &format!("access denied (HTTP 403) to {forbidden} of the slice's chunks"),
            ));
        }
        let crs = crs.map(Crs::parse).transpose()?;
        (zarr::assemble(&st, &plan, &chunks, &sel, crs), st)
    } else {
        let st = zarr::read_metadata(Path::new(&zt.store)).map_err(|e| e.to_string())?;
        (zarr::read_dir_in(&st, Path::new(&zt.store), &sel, crs), std::sync::Arc::new(st))
    };
    // A step none of whose chunks is there was never written (Zarr's fill value): `None`, told
    // apart by its error kind, not its message.
    match read {
        Ok(mut r) => {
            if is_web(&zt.store) {
                crs_lost(&mut r, crs, &st, &zt.variable);
            }
            Ok(Some(r))
        }
        Err(rustgis_data::DataError::NoChunks(_)) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// Reopens the same time-following variable from a replacement local store.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn relink_following(
    slider: Option<&rustgis_map::time::TimeSlider>,
    rl: &RasterLayer,
    full: &str,
) -> Result<RasterLayer, String> {
    let zt = rl.time_zarr.as_ref().ok_or("the raster has no time-following variable")?;
    let store = zarr::read_metadata(Path::new(full)).map_err(|e| format!("{full}: {e}"))?;
    if !store.variables().iter().any(|v| v.path == zt.variable) {
        return Err(format!("{full} has no variable '{}': choose the store the layer was added from", zt.variable));
    }
    let coords = store_files(full, &zarr::coordinate_keys(&store, &zt.variable), rl.anonymous)?;
    let (dim, dates) =
        zarr::time_axis(&store, &zt.variable, &coords).ok_or_else(|| format!("{full}: {} no longer has a time axis", zt.variable))?;
    if dim != zt.dim || !dates.iter().all(|d| d.is_finite()) || !dates.windows(2).all(|w| w[0] < w[1]) {
        return Err(format!("{full}: {}'s time axis is incompatible with the layer", zt.variable));
    }
    let missing_period =
        || format!("{full}: {} no longer contains the selected time period unchanged; existing layer retained", zt.variable);
    // Preserve the selected dates, not their old numeric positions: earlier steps may have
    // been inserted since the layer was opened.
    let first = zt.dates.first().ok_or_else(missing_period)?;
    let start = dates.binary_search_by(|date| date.total_cmp(first)).map_err(|_| missing_period())?;
    let dates = dates.get(start..start.saturating_add(zt.dates.len())).ok_or_else(missing_period)?;
    if dates != zt.dates {
        return Err(missing_period());
    }
    let offset = u64::try_from(start).map_err(|_| missing_period())?;
    let mut zt = ZarrTime {
        store: full.into(),
        offset,
        shown: None,
        read_generation: rustgis_map::raster::next_read_generation(),
        dates: dates.to_vec(),
        ..zt.clone()
    };
    zt.repair();
    if let Some(slider) = slider {
        // Binary search the sorted candidate axis for each window, not dates × steps.
        // Calendar windows can have gaps (a month after Feb 28 precedes a Mar 31 step).
        let intersects = |from: f64, to: f64| zt.dates.get(zt.dates.partition_point(|date| *date < from)).is_some_and(|date| *date < to);
        let reachable = if slider.dates.is_empty() {
            let k = i64::from(slider.interval.max(1));
            slider.steps().iter().any(|current| {
                let from = if slider.cumulative {
                    f64::NEG_INFINITY
                } else {
                    rustgis_data::time::add(*current, slider.unit, -i64::from(slider.before) * k)
                };
                let to = rustgis_data::time::add(*current, slider.unit, i64::from(slider.after) * k);
                intersects(from, to.max(from))
            })
        } else {
            // Irregular windows end at a listed date: consecutive windows cover the axis.
            let first = slider.dates.first().copied().unwrap_or(slider.start);
            let last = slider.dates.last().copied().unwrap_or(slider.start);
            intersects(if slider.cumulative { f64::NEG_INFINITY } else { first }, last + 1.0)
        };
        if !reachable {
            return Err(format!(
                "{full}: {}'s replacement dates are outside every time slider window; adjust the time slider's range or dates, then retry Reload Data or Repair Data Source",
                zt.variable
            ));
        }
    }
    let window = slider.map(rustgis_map::time::TimeSlider::window);
    let want = zt.step_for(window);
    let i = want.unwrap_or(0);
    // Read as the layer reads (anonymously when it was added so), cached apart from signed reads.
    let r = read_step_with(&zt, i, slice_key_for(&zt, i, rl.anonymous), rl.anonymous)?;
    rl.validate_replacement(&r, full)?;
    zt.shown = want;
    let mut new = rl.clone();
    new.path = Some(full.into());
    new.data = want.map(|_| rustgis_data::raster::LayerPixels::new(r));
    new.error = None;
    new.time_zarr = Some(zt);
    Ok(new)
}

/// Failed read-ahead keys retained to avoid repeatedly prefetching a missing slice.
#[cfg(not(target_arch = "wasm32"))]
const FAILED_KEPT: usize = 16;

/// Pending steps belong to the requesting session and live map/layer, outside shared caches.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
pub(crate) struct ReadWaits {
    layers: HashMap<(u64, u64), std::sync::Arc<PendingRead>>,
    shared: HashMap<(String, String, Option<String>, bool), std::sync::Weak<PendingRead>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl ReadWaits {
    /// Retains a move's owner while queued; layers on the same owned slice share its completion.
    fn for_layer(&mut self, owner: (u64, u64), zt: &ZarrTime, i: usize, anonymous: bool) -> std::sync::Arc<PendingRead> {
        use std::sync::Arc;
        if let Some(read) = self.layers.get(&owner)
            && read.step == i
            && read.anonymous == anonymous
            && read.zt.store == zt.store
            && read.zt.crs == zt.crs
            && read.zt.selection(i) == zt.selection(i)
            && read.zt.read_generation == zt.read_generation
        {
            return read.clone();
        }
        let selection = (zt.store.clone(), zt.selection(i), zt.crs.clone(), anonymous);
        let still = crate::render::rustgis_tiles::cache::current_still();
        let read = self
            .shared
            .get(&selection)
            .and_then(std::sync::Weak::upgrade)
            .filter(|read| match (&read.still, &still) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            })
            .unwrap_or_else(|| Arc::new(PendingRead::new(zt, i, still, anonymous)));
        self.shared.insert(selection, Arc::downgrade(&read));
        self.layers.insert(owner, read.clone());
        read
    }

    /// Drops only this session's obsolete requests; another session owns its results.
    fn retain(&mut self, waiting: &std::collections::HashSet<(u64, u64)>) {
        self.layers.retain(|owner, _| waiting.contains(owner));
        self.shared.retain(|_, read| read.strong_count() > 0);
    }

    /// Stops new requests joining reads begun before a reload (`Some(store)`) or a project
    /// replacement (`None`): those read what the store held then. Their own layers still poll them.
    pub(crate) fn forget_shared(&mut self, store: Option<&str>) {
        match store {
            Some(store) => self.shared.retain(|(s, ..), _| s != store),
            None => self.shared.clear(),
        }
    }
}

/// One requested slice, its initiating lifetime, and its terminal completion shared by its layers.
#[cfg(not(target_arch = "wasm32"))]
struct PendingRead {
    zt: ZarrTime,
    step: usize,
    key: String,
    anonymous: bool,
    still: Option<crate::render::rustgis_tiles::cache::Still>,
    capture: rustgis_data::diagnostics::Capture,
    started: std::sync::atomic::AtomicBool,
    result: std::sync::OnceLock<Result<std::sync::Arc<raster::Raster>, String>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl PendingRead {
    /// Captures at the initial move, even when all worker slots are occupied.
    fn new(zt: &ZarrTime, step: usize, still: Option<crate::render::rustgis_tiles::cache::Still>, anonymous: bool) -> Self {
        Self {
            zt: zt.clone(),
            step,
            key: slice_key_for(zt, step, anonymous),
            anonymous,
            still,
            capture: rustgis_data::diagnostics::Capture::current(),
            started: std::sync::atomic::AtomicBool::new(false),
            result: std::sync::OnceLock::new(),
        }
    }

    /// Polls only this request; a frame never replaces its completion with a newly admitted read.
    fn poll(self: &std::sync::Arc<Self>) -> Option<Result<std::sync::Arc<raster::Raster>, String>> {
        use crate::render::rustgis_tiles::cache;
        if let Err(e) = cache::check_still(&self.still) {
            return Some(Err(e));
        }
        if let Some(result) = self.result.get() {
            return Some(cache::check_still(&self.still).and(result.clone()));
        }
        if self.started.load(std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        if let Some(r) = kept_slice(&self.key) {
            return Some(cache::check_still(&self.still).map(|()| r));
        }
        self.start()
    }

    /// Reads and catches hostile-store failures under the original lifetime and diagnostic owner.
    fn read(&self) -> Result<std::sync::Arc<raster::Raster>, String> {
        crate::render::rustgis_tiles::cache::with_optional_still(self.still.clone(), || {
            let _diagnostic_scope = self.capture.enter();
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| read_step_with(&self.zt, self.step, self.key.clone(), self.anonymous)))
                .unwrap_or_else(|payload| Err(crate::bug(&format!("{}: reading step {}", self.zt.store, self.step), payload.as_ref())))
        })
    }

    /// Uses the existing bounded worker pool and shared slice coalescing, retaining queued owners.
    fn start(self: &std::sync::Arc<Self>) -> Option<Result<std::sync::Arc<raster::Raster>, String>> {
        use std::sync::atomic::Ordering;
        if OFF_FRAME_THREADS.fetch_add(1, Ordering::SeqCst) >= MAX_OFF_FRAME {
            OFF_FRAME_THREADS.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        let entered = match reading_ahead().lock() {
            Ok(mut r) => r.insert(self.key.clone()),
            Err(_) => {
                OFF_FRAME_THREADS.fetch_sub(1, Ordering::SeqCst);
                return Some(Err("Zarr read queue is unavailable".into()));
            }
        };
        if !entered {
            OFF_FRAME_THREADS.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        // Closure drop also returns the slot if spawning fails; every completion wakes the app.
        struct Done(String);
        impl Drop for Done {
            fn drop(&mut self) {
                if let Ok(mut r) = reading_ahead().lock() {
                    r.remove(&self.0);
                }
                OFF_FRAME_THREADS.fetch_sub(1, Ordering::SeqCst);
                landed();
            }
        }
        self.started.store(true, Ordering::SeqCst);
        let (read, done) = (self.clone(), Done(self.key.clone()));
        let spawned = std::thread::Builder::new().name("zarr-step".into()).spawn(move || {
            let _done = done;
            let _ = read.result.set(read.read());
        });
        if spawned.is_err() {
            // Native thread exhaustion retains the existing synchronous fallback, under its owner.
            let result = self.read();
            let _ = self.result.set(result.clone());
            Some(result)
        } else {
            None
        }
    }
}

/// The most threads reading steps off the frame at once: a step past them is started by the
/// next follow, which a read landing wakes.
#[cfg(not(target_arch = "wasm32"))]
const MAX_OFF_FRAME: usize = 2;

#[cfg(not(target_arch = "wasm32"))]
static OFF_FRAME_THREADS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Bumped each time a step read off the frame (or ahead) lands, so the app follows again.
#[cfg(not(target_arch = "wasm32"))]
static LANDED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A step read in the background has landed: the app looks again ([`landed_since`]) and draws it.
#[cfg(not(target_arch = "wasm32"))]
fn landed() {
    LANDED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    rustgis_map::source::wake();
}

/// Whether a layer of the active map that follows the time slider waits for its step to be read
/// off the frame: playing waits for it, as it waits for the step to be read where scripts run.
pub(crate) fn waiting(s: &Session) -> bool {
    let m = s.map();
    let window = m.time.as_ref().map(rustgis_map::time::TimeSlider::window);
    m.layers.iter().filter_map(|l| l.raster.as_ref()?.time_zarr.as_ref()).any(|zt| zt.step_for(window) != zt.shown)
}

/// Whether a step read in the background has landed since `seen`, which it moves on.
pub(crate) fn landed_since(seen: &mut u64) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let now = LANDED.load(std::sync::atomic::Ordering::SeqCst);
        std::mem::replace(seen, now) != now
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = seen;
        false
    }
}

/// Layers that follow the time slider read the step it shows, in every map: the last of their
/// steps in the slider's window, or none (the layer draws nothing) when no step falls in it. A
/// web store's next steps are then read ahead in the background, so playing doesn't wait for
/// each. A slice that can't be read leaves its layer empty, and says why.
///
/// In the app (`Session::zarr_off_frame`, #1291 step 3) a step not read yet is read on a thread
/// of its own, the layer showing the step before until it lands; the app then follows again
/// ([`Session::follow_time_landed`]). Scripts and the command line wait for it here.
pub(crate) fn follow_time(s: &mut Session) {
    // Only the user's own move, a command of its own: an agent, a model's or a task's step, a
    // notebook, a script's line and a plugin's call wait for the step, as their next command may
    // read it.
    let wait = !s.zarr_off_frame
        || !s.policy_user()
        || s.actor.is_some()
        || s.depth > 1
        || s.task_running
        || s.notebook_running
        || s.steps_running > 0;
    follow(s, wait);
}

/// [`follow_time`], waiting for each step here wherever it runs: for an animation's frames,
/// each of which draws its own step, and the step the slider comes back to after them.
pub(crate) fn follow_time_now(s: &mut Session) {
    follow(s, true);
}

#[cfg_attr(target_arch = "wasm32", expect(unused_variables, reason = "following a store is desktop only"))]
fn follow(s: &mut Session, wait: bool) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let anonymous = s.web_logins.is_anonymous();
        let mut errors = Vec::new();
        let mut ahead = Vec::new();
        let mut waiting = std::collections::HashSet::new();
        // Observe each shared completion once, even when it is still pending. A worker finishing
        // between two layers must not split one counted failure across successive frames.
        let mut observed = HashMap::new();
        for m in &mut s.project.maps {
            let map = m.instance_id();
            let window = m.time.as_ref().map(rustgis_map::time::TimeSlider::window);
            for l in &mut m.layers {
                let owner = (map, l.instance_id());
                let name = l.name.clone();
                let layer_anonymous = anonymous || l.anonymous;
                let Some(rl) = l.raster.as_mut() else { continue };
                let Some(zt) = rl.time_zarr.as_mut() else { continue };
                let want = zt.step_for(window);
                // The step shown, or one that couldn't be read: that one isn't read again (nor its
                // error said again) until the slider has moved to another step and back.
                if want == zt.shown {
                    continue;
                }
                match want {
                    None => {
                        rl.data = None;
                        zt.shown = None;
                    }
                    // Consume this layer's original completion, including its lifetime at landing.
                    Some(i) if !wait => {
                        let read = s.zarr_reads.for_layer(owner, zt, i, layer_anonymous);
                        let result = observed.entry(std::sync::Arc::as_ptr(&read)).or_insert_with(|| read.poll()).clone();
                        // The shared observation does not replace the lifetime check at delivery.
                        let result = result.map(|r| crate::render::rustgis_tiles::cache::check_still(&read.still).and(r));
                        match result {
                            Some(Ok(r)) => {
                                rl.data = Some(rustgis_data::raster::LayerPixels::new(r));
                                zt.shown = Some(i);
                                if is_web(&zt.store) {
                                    ahead.push((zt.clone(), i, read.still.clone(), layer_anonymous));
                                }
                            }
                            Some(Err(e)) => {
                                rl.data = None;
                                zt.shown = Some(i);
                                errors.push((name, e));
                            }
                            None => {
                                waiting.insert(owner);
                                if is_web(&zt.store) {
                                    ahead.push((zt.clone(), i, read.still.clone(), layer_anonymous));
                                }
                            }
                        }
                    }
                    Some(i) => match read_waiting(zt, i, layer_anonymous) {
                        Ok(r) => {
                            rl.data = Some(rustgis_data::raster::LayerPixels::new(r));
                            zt.shown = Some(i);
                            if is_web(&zt.store) {
                                ahead.push((zt.clone(), i, crate::render::rustgis_tiles::cache::current_still(), layer_anonymous));
                            }
                        }
                        Err(e) => {
                            rl.data = None;
                            zt.shown = Some(i);
                            errors.push((name, e));
                        }
                    },
                }
            }
        }
        // Only this session's obsolete requests are dropped; another session owns its results.
        s.zarr_reads.retain(&waiting);
        // One notice for each cause, naming the layers it emptied (with a count past one).
        let mut causes: Vec<(String, Vec<String>)> = Vec::new();
        for (name, e) in errors {
            match causes.iter_mut().find(|(c, _)| *c == e) {
                Some((_, names)) => names.push(name),
                None => causes.push((e, vec![name])),
            }
        }
        for (e, names) in causes {
            let text = match names.as_slice() {
                [one] => rustgis_data::error::ErrorCode::with_context(&e, one),
                [first, rest @ ..] => rustgis_data::error::ErrorCode::with_context(
                    &e,
                    format_args!("{first} and {} more layer{}", rest.len(), if rest.len() == 1 { "" } else { "s" }),
                ),
                [] => e,
            };
            s.notify(text, true);
        }
        for (zt, i, still, layer_anonymous) in ahead {
            crate::render::rustgis_tiles::cache::with_optional_still(still, || read_ahead(zt, i, layer_anonymous));
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = s;
}

/// `layer.addZarr` with `"time": true`: the variable's time axis read from its coordinate, a layer
/// that shows the step the slider is at, and the slider turned on over the axis when it is off.
/// The stretch is fixed at the first slice's, so a colour means one value at every step.
/// Reads the first step of a variable that is to follow the time slider, and the step it is at
/// (`slider`: its window, while it is on), before the map is touched.
#[cfg(not(target_arch = "wasm32"))]
fn read_following(p: &Value, asked: Option<Asked>, anonymous: bool, slider: Option<(f64, f64)>) -> Result<Following, String> {
    let src = source(p)?;
    let mut sel = selection(p);
    let crs = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty()).map(str::to_string);
    if let Some(c) = &crs {
        Crs::parse_coded(c)?;
    }
    let (root, store, chunks) = match src {
        Source::Dir(d) => {
            let store = zarr::read_metadata(Path::new(&d)).map_err(|e| format!("{d}: {e}"))?;
            // The variable first (the store's first when none is given), so its coordinates are read.
            pick_variable(&store, &mut sel)?;
            let mut chunks = HashMap::new();
            let mut total = 0u64;
            for k in zarr::coordinate_keys(&store, &sel.variable) {
                let path = Path::new(&d).join(&k);
                let Ok(meta) = std::fs::metadata(&path) else { continue };
                if !meta.is_file() || meta.len() > zarr::MAX_CHUNK_FILE {
                    continue;
                }
                total = total.saturating_add(meta.len());
                if total > zarr::MAX_READ {
                    return Err(format!("{d}: the coordinates are too large to read"));
                }
                if let Ok(b) = rustgis_data::provenance::read(&path) {
                    chunks.insert(k, b);
                }
            }
            let full = std::path::absolute(&d).map(|p| p.display().to_string()).unwrap_or(d);
            (full, std::sync::Arc::new(store), chunks)
        }
        Source::Url(u) => {
            let store = cached_store(&u, &sel.variable, anonymous)?;
            (u, store, HashMap::new())
        }
    };
    pick_variable(&store, &mut sel)?;
    // A window: every step reads only its cells (and in shards only their chunks it needs).
    let window_notes = place_window(&root, &store, &mut sel, asked, anonymous)?;
    let chunks =
        if chunks.is_empty() && is_web(&root) { fetch(&root, &zarr::coordinate_keys(&store, &sel.variable), anonymous)?.0 } else { chunks };
    let (dim, dates) = zarr::time_axis(&store, &sel.variable, &chunks).ok_or_else(|| {
        format!(
            "{} has no time dimension (a coordinate with CF units, such as \"days since 2001-01-01\", or of whole years, such as 2017)",
            sel.variable
        )
    })?;
    // A window is checked against the grid as a still window is (within it, 2 × 2 cells at
    // least), before the slider is touched: the same for every step, so step 0 stands for all.
    if sel.window.is_some() {
        let first = zarr::Selection { index: sel.index.iter().filter(|(d, _)| *d != dim).cloned().collect(), ..sel.clone() };
        zarr::plan(&store, &first).map_err(|e| crate::sources::message_with_address(&root, &e.to_string()))?;
    }
    // Each date is a step: an axis out of order or with a date twice (stores joined end to end)
    // can't be followed step by step.
    if !dates.iter().all(|d| d.is_finite()) || !dates.windows(2).all(|w| w[0] < w[1]) {
        return Err(format!("{}'s time axis isn't in increasing order without repeats, so it can't follow the slider", sel.variable));
    }
    // The period asked for, else the whole axis.
    let date = |k: &str| -> Result<Option<f64>, String> {
        match p.get(k).filter(|v| !v.is_null()) {
            None => Ok(None),
            Some(v) => rustgis_data::time::parse_input(v)
                .map(Some)
                .ok_or_else(|| format!("{k} is a date (2015-06-01, a year, or milliseconds since 1970)")),
        }
    };
    let (start, end) = (date("start")?, date("end")?);
    let inside = |d: &f64| start.is_none_or(|a| *d >= a) && end.is_none_or(|z| *d <= z);
    let (cut, dates_len) = (start.is_none() && end.is_none() && dates.len() > rustgis_map::raster::MAX_ZARR_STEPS, dates.len());
    let (first, picked): (usize, Vec<f64>) = if cut {
        // An axis longer than the slider takes, with no period given (the Zarr dialog gives
        // none): from the step picked on it, as many steps as the slider takes.
        let at = sel.index.iter().find(|(d, _)| *d == dim).map_or(0, |(_, i)| usize::try_from(*i).unwrap_or(usize::MAX));
        if at >= dates.len() {
            return Err(format!("the step picked on {dim} is past its {} steps", dates.len()));
        }
        (at, dates[at..].iter().copied().take(rustgis_map::raster::MAX_ZARR_STEPS).collect())
    } else {
        let first = dates.iter().position(inside).ok_or("no step of the variable falls between start and end")?;
        (first, dates[first..].iter().copied().take_while(inside).collect())
    };
    if picked.len() > rustgis_map::raster::MAX_ZARR_STEPS {
        return Err(format!(
            "{} has {} steps there; the time slider takes {} at most: give start and end",
            sel.variable,
            picked.len(),
            rustgis_map::raster::MAX_ZARR_STEPS
        ));
    }
    let mut zt = ZarrTime {
        store: root.clone(),
        variable: sel.variable.clone(),
        index: sel.index.iter().filter(|(d, _)| *d != dim).cloned().collect(),
        dim,
        offset: first as u64,
        dates: picked,
        crs,
        window: sel.window.map(|w| [w.x0, w.y0, w.x1, w.y1]),
        shown: None,
        read_generation: rustgis_map::raster::next_read_generation(),
    };
    zt.repair();
    // The first step read before the slider is touched, so a store that can't be read leaves
    // the map as it was.
    let first =
        read_step_with(&zt, 0, slice_key_for(&zt, 0, anonymous), anonymous).map_err(|e| crate::sources::message_with_address(&root, &e))?;
    rustgis_data::progress::check().map_err(|e| e.to_string())?;
    let at = match slider.and_then(|window| zt.step_for(Some(window))) {
        Some(i) if i != 0 => Some((
            i,
            read_step_with(&zt, i, slice_key_for(&zt, i, anonymous), anonymous)
                .map_err(|e| crate::sources::message_with_address(&root, &e))?,
        )),
        _ => None,
    };
    // A long axis taken in part (no period given): said, with the period taken.
    let part = cut.then(|| {
        let day = |d: Option<&f64>| d.map_or_else(String::new, |d| rustgis_data::time::format(*d, "YYYY-MM-DD HH:mm"));
        format!(
            "{} has {dates_len} steps: the layer takes {} of them, {} to {}; give start and end for another period",
            zt.variable,
            zt.dates.len(),
            day(zt.dates.first()),
            day(zt.dates.last())
        )
    });
    let said = window_notes.into_iter().chain(part).collect();
    Ok(Following { root, zt, first, at, anonymous, said })
}

#[cfg(not(target_arch = "wasm32"))]
impl Following {
    /// Adds the layer, turning the slider on over the variable's dates when it is off.
    fn land(self, s: &mut Session, p: &Value) -> CmdResult {
        let Following { root, mut zt, first, at, anonymous, said } = self;
        // The slider, on over the variable's dates when it is off.
        if s.map().time.is_none() {
            let dates: Vec<Value> = zt.dates.iter().map(|d| serde_json::json!(d)).collect();
            super::time::set(s, &serde_json::json!({"dates": dates}))?;
        }
        let window = s.map().time.as_ref().map(rustgis_map::time::TimeSlider::window);
        let want = zt.step_for(window);
        // The first slice the layer shows sets its style; with no step in the window, the first step's.
        // The slider moved while they were read: a step read stands in until the slider's is (below).
        let (shown, r) = match (want, at) {
            (Some(i), Some((read, r))) if i != 0 => (Some(read), r),
            (want, _) => (want.map(|_| 0), first),
        };
        let mut layer = RasterLayer::from_path((*r).clone(), root.clone());
        if is_web(&root) {
            layer.path = None;
        }
        layer.data = shown.map(|_| rustgis_data::raster::LayerPixels::new(r.clone()));
        // One stretch for every step: the first slice's range, fixed.
        let band = layer.style.renderer.bands().first().copied().unwrap_or(0);
        if !matches!(layer.style.stretch, rustgis_map::raster::Stretch::Custom { .. })
            && let Some(stats) = r.bands.get(band).map(|b| &b.stats)
        {
            let n = rustgis_map::raster::Normalizer::new(layer.style.stretch, stats, &r.data_type);
            if n.lo.is_finite() && n.hi.is_finite() && n.lo < n.hi {
                layer.style.stretch = rustgis_map::raster::Stretch::custom(n.lo, n.hi);
            }
        }
        zt.shown = shown;
        let name = ps(p, "name").map(str::to_string).unwrap_or_else(|| {
            layer_name(&root, &zarr::Selection { variable: zt.variable.clone(), index: zt.index.clone(), window: None }, &[])
        });
        layer.time_zarr = Some(zt);
        let mut out = super::raster::add_raster(s, &name, layer)?;
        if anonymous {
            keep_anonymous(s);
        }
        if shown != want {
            follow_time(s);
        }
        for w in &said {
            s.warn(w.clone());
        }
        if !said.is_empty() {
            out["warning"] = serde_json::json!(said.join("; "));
        }
        Ok(out)
    }
}
// --- A point's time series (opengeos/RustGIS#555) -------------------------------------------------

/// The store a series reads, and what of it: from a Zarr layer (one that follows the time slider,
/// or a slice: its store, variable and steps), or from the parameters.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug)]
struct SeriesSource {
    root: String,
    sel: zarr::Selection,
    /// A layer's period of the axis (a following layer's offset and dates), else the whole axis.
    period: Option<(u64, usize)>,
    crs: Option<String>,
    read_generation: u64,
    anonymous: bool,
}

#[cfg(not(target_arch = "wasm32"))]
fn series_source(s: &Session, p: &Value) -> Result<SeriesSource, String> {
    let given = |k: &str| p.get(k).is_some_and(|v| !v.is_null());
    if !given("path") && !given("url") {
        let id = s.layer_id(p)?;
        let l = s.map().layer(id).ok_or("no such layer")?;
        let rl = l.raster.as_ref().ok_or_else(|| format!("{} isn't a Zarr layer", l.name))?;
        if let Some(zt) = &rl.time_zarr {
            return Ok(SeriesSource {
                root: zt.store.clone(),
                sel: zarr::Selection { variable: zt.variable.clone(), index: zt.index.clone(), window: zt_window(zt) },
                period: Some((zt.offset, zt.dates.len())),
                crs: zt.crs.clone(),
                read_generation: zt.read_generation,
                anonymous: l.anonymous,
            });
        }
        // A slice: its store is its folder, or the address it was read from.
        let label = rl.subdataset.clone().filter(|_| !rl.is_grads_pick()).ok_or_else(|| format!("{} isn't a Zarr layer", l.name))?;
        let root = rl
            .path
            .clone()
            .or_else(|| rl.preview_ok("finding the data source address").and_then(|d| d.source.clone()))
            .ok_or_else(|| format!("{}: its store isn't known", l.name))?;
        return Ok(SeriesSource {
            root,
            sel: zarr::Selection::parse(&label),
            period: None,
            crs: rl.crs.clone(),
            read_generation: rustgis_map::raster::next_read_generation(),
            anonymous: l.anonymous,
        });
    }
    let root = match source(p)? {
        Source::Dir(d) | Source::Url(d) => d,
    };
    let crs = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty()).map(str::to_string);
    crs.as_deref().map(super::count_typed_crs).transpose()?;
    Ok(SeriesSource {
        root,
        sel: selection(p),
        period: None,
        crs,
        read_generation: rustgis_map::raster::next_read_generation(),
        anonymous: false,
    })
}

/// A store's metadata, and its files `keys`: a folder's read (files only, bounded), a web
/// store's fetched.
#[cfg(not(target_arch = "wasm32"))]
fn store_files(root: &str, keys: &[String], anonymous: bool) -> Result<HashMap<String, Vec<u8>>, String> {
    store_files_by(root, keys, anonymous, &mut |_| Ok(()))
}

/// The files of a store read in batches of up to [`SERIES_BATCH`] files, as [`store_files`] reads
/// them; `before` is called with each batch's size before it is read, and its error (a Cancel)
/// stops the read there: requests already sent finish, none more is made.
#[cfg(not(target_arch = "wasm32"))]
fn store_files_by(
    root: &str,
    keys: &[String],
    anonymous: bool,
    before: &mut dyn FnMut(usize) -> Result<(), String>,
) -> Result<HashMap<String, Vec<u8>>, String> {
    if is_web(root) {
        // In batches, within the same total a folder's read takes: a store chunked a map a step
        // (one chunk per step) can't fill the memory.
        let mut out = HashMap::new();
        let mut total = 0u64;
        for batch in keys.chunks(SERIES_BATCH) {
            before(batch.len())?;
            let (got, forbidden) = fetch(root, batch, anonymous)?;
            // A file refused (HTTP 403) isn't one never written: said, not read as missing.
            if forbidden > 0 {
                return Err(crate::sources::message_with_address(root, &format!("access denied (HTTP 403) to {forbidden} of its files")));
            }
            for (k, b) in got {
                total = total.saturating_add(b.len() as u64);
                if total > zarr::MAX_READ {
                    return Err(crate::sources::message_with_address(root, "the series is too large to read: take a shorter period"));
                }
                out.insert(k, b);
            }
        }
        return Ok(out);
    }
    let mut out = HashMap::new();
    let mut total = 0u64;
    for (i, k) in keys.iter().enumerate() {
        if i % SERIES_BATCH == 0 {
            before((keys.len() - i).min(SERIES_BATCH))?;
        }
        let path = Path::new(root).join(k);
        // A file that isn't there is a chunk never written (Zarr's fill value); one that is but
        // can't be taken is said, so a value isn't silently missing.
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        if !meta.is_file() || meta.len() > zarr::MAX_CHUNK_FILE {
            return Err(format!("{root}: {k} isn't a chunk file that can be read (too large, or not a file)"));
        }
        total = total.saturating_add(meta.len());
        if total > zarr::MAX_READ {
            return Err(format!("{root}: the series is too large to read"));
        }
        let b = rustgis_data::provenance::read(&path).map_err(|e| format!("{root}: {k}: {e}"))?;
        out.insert(k.clone(), b);
    }
    Ok(out)
}

/// Bytes of a store's files ([`zarr::Part`]s), each kept by its id, as [`store_files`] reads
/// whole files: a web store's fetched by range, a folder's read in place.
/// In batches of up to [`SERIES_BATCH`] parts, `before` called with each batch's size before it
/// is read, as [`store_files_by`] reads whole files.
#[cfg(not(target_arch = "wasm32"))]
fn store_parts(
    root: &str,
    parts: &[zarr::Part],
    anonymous: bool,
    before: &mut dyn FnMut(usize) -> Result<(), String>,
) -> Result<HashMap<String, Vec<u8>>, String> {
    let mut out = HashMap::new();
    let mut total = 0u64;
    for batch in parts.chunks(SERIES_BATCH) {
        before(batch.len())?;
        if is_web(root) {
            let (got, forbidden) = fetch_parts(root, batch, anonymous)?;
            if forbidden > 0 {
                return Err(crate::sources::message_with_address(root, &format!("access denied (HTTP 403) to {forbidden} of its files")));
            }
            // Within one total over all batches, as a folder's parts and `store_files_by` are.
            for (k, b) in got {
                total = total.saturating_add(b.len() as u64);
                if total > zarr::MAX_READ {
                    return Err(crate::sources::message_with_address(root, "the series is too large to read: take a shorter period"));
                }
                out.insert(k, b);
            }
        } else {
            zarr::read_parts(Path::new(root), batch, &mut out, &mut total).map_err(|e| format!("{root}: {e}"))?;
        }
    }
    Ok(out)
}

/// The files or parts a series reads in one go: a batch of requests in flight together, between
/// two looks at Cancel (opengeos/RustGIS#2282).
#[cfg(not(target_arch = "wasm32"))]
const SERIES_BATCH: usize = 64;

/// `zarr.series`: a variable's values along its time dimension at the cell holding a point,
/// reading only the chunks that hold that cell. A script or the assistant waits for it here; the
/// desktop app reads it on a thread of its own with [`series_start`] (opengeos/RustGIS#2282).
fn series(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, p);
        Err("in the web app, a Zarr time series can't be read yet".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        // What reading it said is said though the read then fails, as it was before #2282.
        let mut notes = Vec::new();
        let series = series_start(s, p)?.read(&mut notes);
        for n in notes {
            s.say_warning(n);
        }
        series
    }
}

/// A point's series, prepared on the session (the point and period checked, the store and its
/// variable chosen) and read anywhere with [`SeriesRun::run`]: the desktop app reads it on a
/// thread of its own, with the steps read and Cancel, so a long series doesn't hold the window
/// (opengeos/RustGIS#2282).
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug)]
pub struct SeriesRun {
    lon: f64,
    lat: f64,
    src: SeriesSource,
    start: Option<f64>,
    end: Option<f64>,
    anonymous: bool,
}

/// The steps a series has read, for its progress: the reads made of those it plans (the chunks,
/// or each shard's index and then its chunk), as steps of the series. It looks at Cancel before
/// each batch of reads.
#[cfg(not(target_arch = "wasm32"))]
struct SeriesTally {
    steps: usize,
    reads: usize,
    /// The reads of the batches done, and of the one in flight.
    done: usize,
    flight: usize,
    /// The steps counted so far.
    shown: usize,
}

#[cfg(not(target_arch = "wasm32"))]
impl SeriesTally {
    /// Counts the batch before as read, then stops the series if it was cancelled; `n` is the size
    /// of the batch about to be read.
    fn before(&mut self, n: usize) -> Result<(), String> {
        self.done += std::mem::replace(&mut self.flight, n);
        let steps = self.steps * self.done.min(self.reads) / self.reads.max(1);
        rustgis_data::progress::step(steps.saturating_sub(self.shown)).map_err(|_| "cancelled".to_string())?;
        self.shown = self.shown.max(steps);
        Ok(())
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl SeriesRun {
    /// Reads the series under `control`: its count is the steps read of those asked, and Cancel
    /// stops it before its next batch of reads, with no series. Gives the series as `zarr.series`
    /// answers it, and what reading it said, which a read that fails said too.
    pub fn run(&self, control: &std::sync::Arc<rustgis_analysis::control::Control>) -> (Result<Value, String>, Vec<Note>) {
        let mut notes = Vec::new();
        let series = rustgis_analysis::run_under("Time Series at a Point", control, || self.read(&mut notes));
        (series, notes)
    }

    /// Reads the series on this thread, looking at the run's Cancel (if any) between batches;
    /// what reading it says goes in `notes` as it is found, so an error after it doesn't lose it.
    fn read(&self, notes: &mut Vec<Note>) -> Result<Value, String> {
        let (lon, lat) = (self.lon, self.lat);
        let mut src = self.src.clone();
        let check = &mut |_: usize| rustgis_data::progress::check().map_err(|_| "cancelled".to_string());
        check(0)?;
        let store = if is_web(&src.root) {
            cached_store(&src.root, &src.sel.variable, self.anonymous)?
        } else {
            std::sync::Arc::new(zarr::read_metadata(Path::new(&src.root)).map_err(|e| format!("{}: {e}", src.root))?)
        };
        pick_variable(&store, &mut src.sel)?;
        let var = src.sel.variable.clone();
        let mut keys = zarr::coordinate_keys(&store, &var);
        keys.extend(zarr::map_coordinate_keys(&store, &var));
        let coords = store_files_by(&src.root, &keys, self.anonymous, check)?;
        let (dim, dates) = zarr::time_axis(&store, &var, &coords)
            .ok_or_else(|| format!("{var} has no time dimension (a coordinate with CF units, such as \"days since 2001-01-01\", or of whole years, such as 2017)"))?;
        // A period is found along the axis in order, as following the slider takes it.
        if !dates.iter().all(|d| d.is_finite()) || !dates.windows(2).all(|w| w[0] < w[1]) {
            return Err(format!("{var}'s time axis isn't in increasing order without repeats, so its series can't be read by date"));
        }
        let (start, end) = (self.start, self.end);
        let (from, count) = if start.is_some() || end.is_some() {
            let inside = |d: &f64| start.is_none_or(|a| *d >= a) && end.is_none_or(|z| *d <= z);
            let first = dates.iter().position(inside).ok_or("no step of the variable falls between start and end")?;
            (first, dates[first..].iter().take_while(|d| inside(d)).count())
        } else {
            match src.period {
                Some((o, n)) => (usize::try_from(o).unwrap_or(usize::MAX).min(dates.len()), n),
                None => (0, dates.len()),
            }
        };
        let count = count.min(dates.len().saturating_sub(from));
        if count == 0 {
            return Err("no step to read".into());
        }
        // Use the same system as a slice: degree axes retain a declared geographic datum, while
        // contradictory projected definitions still fall back to WGS 84.
        let given = zarr::grid_crs(&store, &var);
        let lonlat = zarr::is_lonlat_grid(&store, &var);
        if lonlat {
            // A typed system is only a fallback. Invalid text wasn't used on degree axes either.
            let typed = if given.is_none() { src.crs.as_deref().and_then(|text| Crs::parse(text).ok()) } else { None };
            if let Some(note) = zarr::lonlat_assumption(given.as_ref().map(|(c, _)| *c), typed) {
                notes.push(Note::loss(LossCode::AssumedCrs, format!("{var}: {note}")));
            }
        }
        let crs = if lonlat {
            given.as_ref().map(|(c, _)| *c).filter(|c| c.is_geographic()).unwrap_or(Crs::LonLat)
        } else if let Some((c, _)) = &given {
            *c
        } else {
            let text = src.crs.as_deref().ok_or("the store doesn't say its coordinate system; give \"crs\" (such as EPSG:3035)")?;
            // Read as `parse_crs` reads it, its note said with the series'.
            let crs = Crs::parse(text)?;
            // With its code, as the raster read says it (`zarr::typed_crs_note`): a formula chosen for
            // compatibility joined to a shift not applied takes the shift's.
            if let Some(note) = raster::wkt::typed_crs_note(text, crs) {
                notes.push(note.prefixed("crs"));
            }
            crs
        };
        // Said only of the system the series reads in: a longitude/latitude grid declared in a
        // projected system reads in WGS 84, which the note above says.
        if let Some((c, said)) = given
            && (!lonlat || c.is_geographic())
        {
            for note in said {
                notes.push(note.prefixed(&var));
            }
        }
        let m = crs
            .transformer()?
            .from_lonlat(rustgis_geom::Coord::new(lon, lat))
            .ok_or("the point can't be placed in the store's coordinate system")?;
        let (x, y) = (m.x, m.y);
        let (row, col) =
            zarr::locate(&store, &var, &coords, x, y).map_err(|e| e.to_string())?.ok_or("the point is outside the variable's grid")?;
        let plan = zarr::plan_series(&store, &src.sel, &dim, from as u64, count as u64, row, col).map_err(|e| e.to_string())?;
        // The steps read: the chunks, or each shard's index then its chunk.
        rustgis_data::progress::begin(count);
        let mut tally = SeriesTally { steps: count, reads: plan.keys.len() + 2 * plan.parts.len(), done: 0, flight: 0, shown: 0 };
        let mut before = |n: usize| tally.before(n);
        let mut chunks = store_files_by(&src.root, &plan.keys, self.anonymous, &mut before)?;
        // A sharded variable: the shards' indexes, then the chunk holding the cell in each.
        if !plan.parts.is_empty() {
            chunks.extend(store_parts(&src.root, &plan.parts, self.anonymous, &mut before)?);
            let inner = zarr::series_inner_parts(&store, &plan, &chunks)
                .map_err(|e| crate::sources::message_with_address(&src.root, &e.to_string()))?;
            chunks.extend(store_parts(&src.root, &inner, self.anonymous, &mut before)?);
        }
        // The last batch counted as read once it is, before decoding; cancelled during it, nothing
        // is decoded, so no part of a series is given.
        before(0)?;
        let values = zarr::assemble_series(&store, &plan, &chunks).map_err(|e| e.to_string())?;
        let picked = &dates[from..from + count];
        let labels: Vec<String> = picked.iter().map(|d| rustgis_data::time::format(*d, "YYYY-MM-DD HH:mm")).collect();
        let values: Vec<Value> = values.iter().map(|v| if v.is_finite() { serde_json::json!(v) } else { Value::Null }).collect();
        let units = store.array(&var).and_then(|a| a.attrs.get("units")).and_then(Value::as_str).map(str::to_string);
        let series = serde_json::json!({
            "variable": var, "units": units, "dimension": dim, "lon": lon, "lat": lat, "row": row, "col": col,
            "dates": picked, "labels": labels, "values": values,
        });
        Ok(series)
    }
}

/// Prepares `zarr.series` with `p` on the session, to read on another thread with
/// [`SeriesRun::run`]: the parameters are checked and the store chosen here, so a wrong request
/// is said at once, before anything is read.
#[cfg(not(target_arch = "wasm32"))]
pub fn series_start(s: &Session, p: &Value) -> Result<SeriesRun, String> {
    let num = |k: &str| super::f(p, k).ok_or_else(|| format!("{k} is required (degrees)"));
    let (lon, lat) = (num("lon")?, num("lat")?);
    if !lon.is_finite() || !(-90.0..=90.0).contains(&lat) {
        return Err("lon is a longitude and lat a latitude from -90 to 90 (degrees)".into());
    }
    let src = series_source(s, p)?;
    // The period: the one asked for, else the layer's, else the whole axis.
    let date = |k: &str| -> Result<Option<f64>, String> {
        match p.get(k).filter(|v| !v.is_null()) {
            None => Ok(None),
            Some(v) => rustgis_data::time::parse_input(v)
                .map(Some)
                .ok_or_else(|| format!("{k} is a date (2015-06-01, a year, or milliseconds since 1970)")),
        }
    };
    let (start, end) = (date("start")?, date("end")?);
    let anonymous = s.web_logins.is_anonymous() || b(p, "anonymous") == Some(true) || src.anonymous;
    Ok(SeriesRun { lon, lat, src, start, end, anonymous })
}

// --- A summary over time (opengeos/RustGIS#556) ----------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
pub use super::cube::Stat;

/// A summary over time, prepared on the session (`zarr.reduce`'s parameters checked and the
/// steps chosen) and computed anywhere with [`ReduceRun::run`], which reads one slice at a time:
/// the desktop app runs it on a thread of its own, with progress and Cancel.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug)]
pub struct ReduceRun {
    zt: ZarrTime,
    /// The steps to read, as indexes into `zt.dates`.
    steps: Vec<usize>,
    stat: Stat,
    min_valid: f64,
    anonymous: bool,
    /// The layer's name, and the store and variable to hand the result over with.
    pub name: String,
    pub root: String,
    pub variable: String,
}

#[cfg(not(target_arch = "wasm32"))]
impl ReduceRun {
    /// How many slices it reads.
    pub fn total(&self) -> usize {
        self.steps.len()
    }

    /// Reads the steps one at a time and folds them into running totals (Welford's method for
    /// the standard deviation), so memory stays one slice and the totals whatever the period.
    /// `done` counts the slices read; `cancel` stops it between slices.
    pub fn run(&self, cancel: &std::sync::atomic::AtomicBool, done: &std::sync::atomic::AtomicUsize) -> Result<raster::Raster, String> {
        use std::sync::atomic::Ordering;
        // The first slice's grid (its size, place and coordinate system), all the run keeps of it.
        let mut first: Option<(u32, u32, raster::GeoTransform, Crs)> = None;
        let mut totals = super::cube::Totals::new(self.stat, 0, 0)?;
        // Steps never written (no chunk at all), read as having no value.
        let mut unwritten = 0usize;
        // What reading the slices said (a shift the store's system doesn't apply, …), once each:
        // the summary is in their grid, so it is said of it too.
        let mut lost: Vec<rustgis_data::loss::Note> = Vec::new();
        rustgis_data::progress::begin(self.steps.len());
        // Each slice counted, once read, for the pane and for the run it is part of.
        let count = || {
            done.fetch_add(1, Ordering::Relaxed);
            rustgis_data::progress::step(1).map_err(|e| e.to_string())
        };
        for &i in &self.steps {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            if cancel.load(Ordering::Relaxed) {
                return Err("cancelled".into());
            }
            // A slice already kept is used; the others are read without being kept, so a long
            // summary doesn't push out the slices a layer following the slider holds.
            let r = match kept_slice(&slice_key_for(&self.zt, i, self.anonymous)) {
                Some(r) => r,
                None => match rustgis_data::progress::without_counting(|| read_slice_with(&self.zt, i, self.anonymous))? {
                    Some(r) => std::sync::Arc::new(r),
                    // A step never written is its fill value: no value for any cell, so it only
                    // lowers the counts (and the step after it still sets the grid).
                    None => {
                        unwritten += 1;
                        count()?;
                        continue;
                    }
                },
            };
            for l in &r.lost {
                if !lost.contains(l) {
                    lost.push(l.clone());
                }
            }
            let vals = &r.bands.first().ok_or("the slice has no band")?.data;
            match &first {
                None => {
                    let len = vals.len();
                    // The running totals take 12 to 20 bytes a cell: bounded before they're made.
                    if len > MAX_REDUCE_CELLS {
                        return Err(format!("{len} cells, more than a summary takes ({MAX_REDUCE_CELLS})"));
                    }
                    totals = super::cube::Totals::new(self.stat, len, 0)?;
                    first = Some((r.width, r.height, r.transform, r.crs));
                }
                // One grid for every step: the same size and coordinate system, its place within a
                // thousandth of a pixel, as for a trend.
                Some(f)
                    if (f.0, f.1, f.3) != (r.width, r.height, r.crs)
                        || !super::cube::same_grid(&f.2, &r.transform)
                        || vals.len() != totals.cells() =>
                {
                    return Err(format!("step {} is {} × {}, unlike the first ({} × {})", i, r.width, r.height, f.0, f.1));
                }
                Some(_) => {}
            }
            // The totals are the first slice's length, which every slice is checked to have.
            for (c, v) in vals.iter().enumerate().take(totals.cells()) {
                if v.is_finite() {
                    totals.add(c, f64::from(*v));
                }
            }
            count()?;
        }
        let first = first.ok_or_else(|| {
            if unwritten > 0 {
                format!("none of the {unwritten} steps in the period has data written (only fill values)")
            } else {
                "no step to read".to_string()
            }
        })?;
        // Too few values: empty, unless the statistic is a count.
        let out = totals.finish(self.min_valid, self.steps.len());
        // One band: a project keeps the result as a GeoTIFF of one band (the count is a statistic of its own).
        let mut r =
            raster::Raster::new(&self.name, first.0, first.1, vec![out], first.2, first.3, None, raster::ColorHint::Gray, "Float32")
                .map_err(|e| e.to_string())?;
        r.source = Some(self.root.clone());
        r.lost = lost.into();
        Ok(r)
    }
}

/// Prepares `zarr.reduce`: the store, the statistic, and the steps of the period (and months)
/// asked for. At most the time slider's 20,000 steps.
#[cfg(not(target_arch = "wasm32"))]
pub fn reduce_start(s: &Session, p: &Value) -> Result<ReduceRun, String> {
    reduce_of(p, cube_source(s, p))
}

/// [`reduce_start`] from what it takes of the session, read before: the store's metadata and dates
/// are read here, which for a web store is requests.
#[cfg(not(target_arch = "wasm32"))]
fn reduce_of(p: &Value, source: Result<(SeriesSource, bool), String>) -> Result<ReduceRun, String> {
    let stat = Stat::parse(p)?;
    // A variable of classes is summarised by cube.reduce, which reads its dates in order; so is a
    // median, which holds every date's value, and first and firstDate, which rank them.
    if stat.categorical() || matches!(stat, Stat::Median | Stat::First | Stat::FirstDate) {
        return Err(format!(
            "zarr.reduce takes mean, min, max, sum, std, count or countAbove: {} is cube.reduce's (give it this layer or store)",
            stat.code()
        ));
    }
    let min_valid = super::cube::min_share(p)?;
    // The name given, checked before the store is read.
    let given = super::name_given(p, "the output's name", 200)?;
    let (src, anonymous) = source?;
    let ZarrCube { zt, period, anonymous } = cube_of(src, anonymous)?;
    let steps = super::cube::steps(&zt.dates, period, p)?;
    let months = super::cube::months(p)?;
    let (var, dates) = (zt.variable.clone(), &zt.dates);
    if steps.len() > rustgis_map::raster::MAX_ZARR_STEPS {
        return Err(format!(
            "{} steps; a summary reads {} at most: take a shorter period",
            steps.len(),
            rustgis_map::raster::MAX_ZARR_STEPS
        ));
    }
    let day = |i: usize| rustgis_data::time::format(dates.get(i).copied().unwrap_or(f64::NAN), "YYYY-MM-DD");
    let (a, z) = (steps.first().copied().unwrap_or(0), steps.last().copied().unwrap_or(0));
    let mut label = format!("{var} {} {}–{}", stat.code(), day(a), day(z));
    if !months.is_empty() {
        let m: Vec<String> = months.iter().map(u32::to_string).collect();
        label = format!("{label} (months {})", m.join(","));
    }
    let name = given.unwrap_or(label);
    let root = zt.store.clone();
    Ok(ReduceRun { zt, steps, stat, min_valid, anonymous, name, root, variable: var })
}

/// A Zarr variable's time axis as a data cube (#579): the store and variable to read, all its
/// dates, and the steps of a following layer's period (else the whole axis).
#[cfg(not(target_arch = "wasm32"))]
pub struct ZarrCube {
    pub zt: ZarrTime,
    pub period: (usize, usize),
    pub anonymous: bool,
}

/// The cube of a Zarr layer, or of the store and variable the parameters name, asked for: read
/// ([`CubeAsked::read`]) without the session.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct CubeAsked {
    src: SeriesSource,
    anonymous: bool,
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn cube_asked(s: &Session, p: &Value) -> Result<CubeAsked, String> {
    cube_source(s, p).map(|(src, anonymous)| CubeAsked { src, anonymous })
}

#[cfg(not(target_arch = "wasm32"))]
impl CubeAsked {
    pub(crate) fn read(self) -> Result<ZarrCube, String> {
        cube_of(self.src, self.anonymous)
    }
}

/// What a cube takes from the session: its store and variable, and whether to read it without a
/// login.
#[cfg(not(target_arch = "wasm32"))]
fn cube_source(s: &Session, p: &Value) -> Result<(SeriesSource, bool), String> {
    let src = series_source(s, p)?;
    let anonymous = s.web_logins.is_anonymous() || b(p, "anonymous") == Some(true) || src.anonymous;
    Ok((src, anonymous))
}

/// The cube of `src`, its store's metadata and dates read.
#[cfg(not(target_arch = "wasm32"))]
fn cube_of(mut src: SeriesSource, anonymous: bool) -> Result<ZarrCube, String> {
    // A layer that is a window of its variable: its steps over time would be read whole.
    if src.sel.window.is_some() {
        return Err(format!(
            "{} is a window of its variable: add the variable without a window to summarise it over time",
            src.sel.label()
        ));
    }
    let store = if is_web(&src.root) {
        cached_store(&src.root, &src.sel.variable, anonymous)?
    } else {
        std::sync::Arc::new(zarr::read_metadata(Path::new(&src.root)).map_err(|e| format!("{}: {e}", src.root))?)
    };
    pick_variable(&store, &mut src.sel)?;
    let var = src.sel.variable.clone();
    let coords = store_files(&src.root, &zarr::coordinate_keys(&store, &var), anonymous)?;
    let (dim, dates) = zarr::time_axis(&store, &var, &coords).ok_or_else(|| {
        format!(
            "{var} has no time dimension (a coordinate with CF units, such as \"days since 2001-01-01\", or of whole years, such as 2017)"
        )
    })?;
    // Every step a date, so a period and months pick the steps they say (a summary takes them
    // in any order; a trend asks for time order itself, in `cube_from`).
    if !dates.iter().all(|d| d.is_finite()) {
        return Err(format!("{var}'s time axis has a step that isn't a date"));
    }
    let period = match src.period {
        Some((o, n)) => {
            let o = usize::try_from(o).unwrap_or(usize::MAX).min(dates.len());
            (o, o.saturating_add(n).min(dates.len()))
        }
        None => (0, dates.len()),
    };
    let zt = ZarrTime {
        store: src.root.clone(),
        variable: var,
        index: src.sel.index.iter().filter(|(d, _)| *d != dim).cloned().collect(),
        dim,
        offset: 0,
        dates,
        crs: src.crs.clone(),
        window: None,
        shown: None,
        read_generation: src.read_generation,
    };
    Ok(ZarrCube { zt, period, anonymous })
}

/// The most cells a summary keeps running totals for (12 to 20 bytes each): 32 million, at most
/// 640 MB.
#[cfg(not(target_arch = "wasm32"))]
const MAX_REDUCE_CELLS: usize = 32_000_000;

/// What a summary over time is called while it runs.
const REDUCING: &str = "Summarise Zarr Over Time";

/// A summary worked out, and the GeoTIFF the project keeps of it.
#[cfg(not(target_arch = "wasm32"))]
struct Reduced {
    run: ReduceRun,
    raster: raster::Raster,
    tif: Vec<u8>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Reduced {
    fn of(run: ReduceRun) -> Result<Reduced, String> {
        let raster = run.run(&std::sync::atomic::AtomicBool::new(false), &std::sync::atomic::AtomicUsize::new(0))?;
        // The last look at Cancel: writing the GeoTIFF is one step, of one band of at most
        // MAX_REDUCE_CELLS cells.
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let tif = zarr::write_project_slice(&raster).map_err(|e| e.to_string())?;
        Ok(Reduced { run, raster, tif })
    }
}

/// The store read and the summary worked out on the thread that runs the read. The Time Series pane
/// has a run of its own, with the slices read in the pane.
#[cfg(not(target_arch = "wasm32"))]
fn reduce_ahead(s: &Session, p: &Value) -> Option<super::reads::ReadWork> {
    let source = cube_source(s, p);
    let p = p.clone();
    Some(super::reads::ahead(REDUCING, REDUCING.into(), move || reduce_of(&p, source).and_then(Reduced::of)))
}

#[cfg(target_arch = "wasm32")]
fn reduce_ahead(_: &Session, _: &Value) -> Option<super::reads::ReadWork> {
    None
}

/// `zarr.reduce`: the summary computed here (blocking) unless it was read ahead, and added as a raster layer kept in the
/// project as a GeoTIFF.
fn reduce(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, p);
        Err("in the web app, a Zarr variable can't be summarised over time yet".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let ahead = super::reads::take::<Result<Reduced, String>>(s, REDUCING);
        let Reduced { run, raster, tif } = ahead.unwrap_or_else(|| Reduced::of(reduce_start(s, p)?))?;
        let mut layer = RasterLayer::from_written(raster, format!("{}.tif", store_name(&run.root)), tif);
        layer.subdataset = None;
        let mut out = super::raster::add_raster(s, &run.name, layer)?;
        out["steps"] = serde_json::json!(run.total());
        Ok(out)
    }
}
